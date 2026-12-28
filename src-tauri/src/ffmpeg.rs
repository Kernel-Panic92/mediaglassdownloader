//! Gestor de ffmpeg.exe bajo demanda con verificación obligatoria SHA-256.
//!
//! Se instala en AppData\MediaGlass\bin (junto a yt-dlp.exe) solo cuando el
//! usuario utiliza Modo Audio con recodificación/metadatos. Si la descarga o la
//! verificación fallan, el descargador usa el fallback de audio nativo.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::Client;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};
use tokio::io::AsyncWriteExt;

use crate::core::downloader::emit_log;

const FFMPEG_FILENAME: &str = "ffmpeg.exe";
const FFPROBE_FILENAME: &str = "ffprobe.exe";
const FFMPEG_ARCHIVE_FILENAME: &str = "ffmpeg-master-latest-win64-gpl.zip";
const FFMPEG_DOWNLOAD_URL: &str =
    "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";
const FFMPEG_CHECKSUMS_URL: &str =
    "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/checksums.sha256";
const FFMPEG_DOWNLOAD_USER_AGENT: &str =
    "MediaGlass/1.1 (Windows desktop downloader; ffmpeg bootstrap)";

fn bin_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("No se pudo obtener la carpeta de datos: {error}"))?;
    Ok(app_data_dir.join("bin"))
}

fn sidecar_path(binary: &Path) -> PathBuf {
    let mut name = binary.as_os_str().to_os_string();
    name.push(".sha256");
    PathBuf::from(name)
}

/// Localiza una herramienta de ffmpeg en el directorio gestionado.
pub fn managed_binary(app: &AppHandle, filename: &str) -> Result<PathBuf, String> {
    Ok(bin_dir(app)?.join(filename))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

async fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut file = tokio::fs::File::open(path).await.map_err(|error| {
        format!(
            "No se pudo abrir '{}' para verificar su SHA-256: {error}",
            path.display()
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = tokio::io::AsyncReadExt::read(&mut file, &mut buffer)
            .await
            .map_err(|error| {
                format!(
                    "No se pudo leer '{}' para verificar su SHA-256: {error}",
                    path.display()
                )
            })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

/// Verifica el SHA-256 de un archivo contra un hash hexadecimal esperado.
pub(crate) async fn verify_sha256_file(path: &Path, expected_hex: &str) -> Result<(), String> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("El hash SHA-256 esperado no tiene un formato válido.".to_string());
    }
    let actual = sha256_file_hex(path).await?;
    if actual != expected {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("archivo");
        return Err(format!(
            "El SHA-256 de '{name}' no coincide (esperado {expected}, obtenido {actual})."
        ));
    }
    Ok(())
}

/// Extrae el hash de un archivo concreto desde un manifiesto checksums.sha256.
fn parse_sha256_for_file(checksums: &str, file_name: &str) -> Option<String> {
    for line in checksums.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        let name = name.trim_start_matches('*');
        let matches = name == file_name
            || Path::new(name).file_name().and_then(|value| value.to_str()) == Some(file_name);
        if matches && hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

async fn verify_sidecar(binary: &Path) -> Result<(), String> {
    let sidecar = sidecar_path(binary);
    let expected = tokio::fs::read_to_string(&sidecar).await.map_err(|error| {
        format!(
            "No se pudo leer el SHA-256 esperado de '{}': {error}",
            binary.display()
        )
    })?;
    verify_sha256_file(binary, &expected).await
}

async fn write_sidecar(binary: &Path, hash: &str) -> Result<(), String> {
    let sidecar = sidecar_path(binary);
    tokio::fs::write(&sidecar, format!("{hash}\n"))
        .await
        .map_err(|error| {
            format!(
                "No se pudo guardar el SHA-256 de '{}': {error}",
                binary.display()
            )
        })
}

fn cleanup_download_files(bin_dir: &Path) {
    let names = [
        "ffmpeg-download.zip",
        "ffmpeg.exe.new",
        "ffprobe.exe.new",
        "ffmpeg.exe.new.sha256",
        "ffprobe.exe.new.sha256",
    ];
    for name in names {
        let _ = std::fs::remove_file(bin_dir.join(name));
    }
}

fn extract_binaries_from_zip(archive_path: &Path, bin_dir: &Path) -> Result<(), String> {
    let file = std::fs::File::open(archive_path)
        .map_err(|error| format!("No se pudo abrir el archivo de ffmpeg: {error}"))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| format!("El archivo de ffmpeg no es un ZIP válido: {error}"))?;
    let mut found_ffmpeg = false;
    let mut found_ffprobe = false;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| format!("No se pudo leer el ZIP de ffmpeg: {error}"))?;
        if !entry.is_file() {
            continue;
        }
        let entry_name = entry.name().map_err(|error| {
            format!("No se pudo leer el nombre de una entrada del ZIP: {error}")
        })?;
        let name = entry_name.rsplit('/').next().unwrap_or("");
        let target_name = if name.eq_ignore_ascii_case(FFMPEG_FILENAME) && !found_ffmpeg {
            found_ffmpeg = true;
            FFMPEG_FILENAME
        } else if name.eq_ignore_ascii_case(FFPROBE_FILENAME) && !found_ffprobe {
            found_ffprobe = true;
            FFPROBE_FILENAME
        } else {
            continue;
        };
        let temp_path = bin_dir.join(format!("{target_name}.new"));
        let mut output = std::fs::File::create(&temp_path)
            .map_err(|error| format!("No se pudo crear '{target_name}': {error}"))?;
        std::io::copy(&mut entry, &mut output)
            .map_err(|error| format!("No se pudo extraer '{target_name}': {error}"))?;
        output
            .flush()
            .map_err(|error| format!("No se pudo finalizar '{target_name}': {error}"))?;
    }
    if !found_ffmpeg || !found_ffprobe {
        cleanup_download_files(bin_dir);
        return Err(
            "El archivo oficial de ffmpeg no contiene ffmpeg.exe y ffprobe.exe.".to_string(),
        );
    }
    Ok(())
}

async fn fetch_expected_archive_sha256(client: &Client) -> Result<String, String> {
    let response = client
        .get(FFMPEG_CHECKSUMS_URL)
        .header(reqwest::header::USER_AGENT, FFMPEG_DOWNLOAD_USER_AGENT)
        .send()
        .await
        .map_err(|error| {
            format!(
                "No se pudo descargar checksums.sha256 de ffmpeg: {}",
                error.without_url()
            )
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "No se pudo descargar checksums.sha256 de ffmpeg (HTTP {}).",
            status.as_u16()
        ));
    }
    let body = response.text().await.map_err(|error| {
        format!(
            "No se pudo leer checksums.sha256 de ffmpeg: {}",
            error.without_url()
        )
    })?;
    parse_sha256_for_file(&body, FFMPEG_ARCHIVE_FILENAME).ok_or_else(|| {
        "checksums.sha256 no contiene un hash SHA-256 válido para el archivo de ffmpeg.".to_string()
    })
}

async fn download_ffmpeg_archive(app: &AppHandle, bin_dir: &Path) -> Result<(), String> {
    tokio::fs::create_dir_all(bin_dir)
        .await
        .map_err(|error| format!("No se pudo crear la carpeta para ffmpeg: {error}"))?;
    let archive_path = bin_dir.join("ffmpeg-download.zip");
    cleanup_download_files(bin_dir);

    let client = Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|error| format!("No se pudo preparar la descarga de ffmpeg: {error}"))?;
    let expected_archive_hash = fetch_expected_archive_sha256(&client).await?;

    emit_log(
        app,
        "info",
        "ffmpeg no está instalado. Descargando el build oficial de FFmpeg para Modo Audio...",
        None,
    );
    let response = client
        .get(FFMPEG_DOWNLOAD_URL)
        .header(reqwest::header::USER_AGENT, FFMPEG_DOWNLOAD_USER_AGENT)
        .send()
        .await
        .map_err(|error| format!("No se pudo descargar ffmpeg: {}", error.without_url()))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "No se pudo descargar ffmpeg (HTTP {}).",
            status.as_u16()
        ));
    }
    let mut file = tokio::fs::File::create(&archive_path)
        .await
        .map_err(|error| format!("No se pudo crear el archivo temporal de ffmpeg: {error}"))?;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| {
            cleanup_download_files(bin_dir);
            format!("Corte al descargar ffmpeg: {}", error.without_url())
        })?;
        file.write_all(&chunk)
            .await
            .map_err(|error| format!("No se pudo escribir el archivo de ffmpeg: {error}"))?;
    }
    file.flush()
        .await
        .map_err(|error| format!("No se pudo finalizar la descarga de ffmpeg: {error}"))?;
    drop(file);

    if let Err(error) = verify_sha256_file(&archive_path, &expected_archive_hash).await {
        cleanup_download_files(bin_dir);
        return Err(format!(
            "No se pudo verificar la integridad del paquete oficial de ffmpeg: {error} Se eliminó el temporal y no se instaló."
        ));
    }
    emit_log(
        app,
        "info",
        "SHA-256 del paquete oficial de ffmpeg verificado correctamente.",
        None,
    );

    let archive_for_extract = archive_path.clone();
    let bin_for_extract = bin_dir.to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        extract_binaries_from_zip(&archive_for_extract, &bin_for_extract)
    })
    .await
    .map_err(|error| format!("No se pudo extraer ffmpeg: {error}"))??;

    let new_ffmpeg = bin_dir.join("ffmpeg.exe.new");
    let new_ffprobe = bin_dir.join("ffprobe.exe.new");
    let ffmpeg_hash = sha256_file_hex(&new_ffmpeg).await?;
    let ffprobe_hash = sha256_file_hex(&new_ffprobe).await?;
    // Verificación explícita antes de la primera ejecución.
    verify_sha256_file(&new_ffmpeg, &ffmpeg_hash).await?;
    verify_sha256_file(&new_ffprobe, &ffprobe_hash).await?;

    let target_ffmpeg = bin_dir.join(FFMPEG_FILENAME);
    let target_ffprobe = bin_dir.join(FFPROBE_FILENAME);
    for target in [&target_ffmpeg, &target_ffprobe] {
        if target.exists() {
            let _ = tokio::fs::remove_file(target).await;
        }
    }
    if let Err(error) = tokio::fs::rename(&new_ffmpeg, &target_ffmpeg).await {
        cleanup_download_files(bin_dir);
        return Err(format!(
            "No se pudo instalar ffmpeg.exe en '{}': {error}",
            target_ffmpeg.display()
        ));
    }
    if let Err(error) = tokio::fs::rename(&new_ffprobe, &target_ffprobe).await {
        cleanup_download_files(bin_dir);
        return Err(format!(
            "No se pudo instalar ffprobe.exe en '{}': {error}",
            target_ffprobe.display()
        ));
    }
    write_sidecar(&target_ffmpeg, &ffmpeg_hash).await?;
    write_sidecar(&target_ffprobe, &ffprobe_hash).await?;
    cleanup_download_files(bin_dir);
    emit_log(
        app,
        "info",
        "ffmpeg.exe instalado y verificado correctamente.",
        None,
    );
    Ok(())
}

/// Asegura que ffmpeg.exe (y ffprobe.exe) existan y superen la verificación
/// SHA-256 antes de ejecutarse por primera vez. Si faltan, se descargan.
pub async fn ensure_ffmpeg(app: &AppHandle) -> Result<PathBuf, String> {
    let bin_dir = bin_dir(app)?;
    let target = bin_dir.join(FFMPEG_FILENAME);
    let probe = bin_dir.join(FFPROBE_FILENAME);
    if target.is_file() && probe.is_file() {
        if verify_sidecar(&target).await.is_ok() && verify_sidecar(&probe).await.is_ok() {
            return Ok(target);
        }
        let _ = tokio::fs::remove_file(&target).await;
        let _ = tokio::fs::remove_file(&probe).await;
        let _ = tokio::fs::remove_file(sidecar_path(&target)).await;
        let _ = tokio::fs::remove_file(sidecar_path(&probe)).await;
        emit_log(
            app,
            "warn",
            "La verificación SHA-256 de ffmpeg falló; se descartará el binario y se intentará reinstalar.",
            None,
        );
    }
    download_ffmpeg_archive(app, &bin_dir).await?;
    verify_sidecar(&target).await?;
    Ok(target)
}

fn ffmpeg_process(executable: &Path) -> tokio::process::Command {
    #[cfg(target_os = "windows")]
    let mut command = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut std_command = std::process::Command::new(executable);
        std_command.creation_flags(CREATE_NO_WINDOW);
        tokio::process::Command::from(std_command)
    };
    #[cfg(not(target_os = "windows"))]
    let mut command = tokio::process::Command::new(executable);
    command.kill_on_drop(true);
    command
}

/// Devuelve la versión instalada de ffmpeg, o None si aún no se ha descargado.
pub async fn ffmpeg_version(app: &AppHandle) -> Result<Option<String>, String> {
    let target = managed_binary(app, FFMPEG_FILENAME)?;
    if !target.is_file() {
        return Ok(None);
    }
    verify_sidecar(&target).await?;
    let mut command = ffmpeg_process(&target);
    command.arg("-version");
    let output = tokio::time::timeout(Duration::from_secs(15), command.output())
        .await
        .map_err(|_| "ffmpeg tardó demasiado en responder a -version.".to_string())?
        .map_err(|error| format!("No se pudo ejecutar ffmpeg -version: {error}"))?;
    if !output.status.success() {
        return Err("ffmpeg no pudo informar su versión.".to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let first_line = stdout.lines().next().unwrap_or("").trim();
    let version = first_line
        .strip_prefix("ffmpeg version ")
        .and_then(|rest| rest.split_whitespace().next())
        .map(str::to_string)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| first_line.to_string());
    Ok((!version.is_empty()).then_some(version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_ffmpeg_sha256_verification_rejects_tampered_binary() {
        let dir =
            std::env::temp_dir().join(format!("mediaglass-ffmpeg-verify-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("ffmpeg.exe");
        std::fs::write(&binary, b"ffmpeg-binario-original").unwrap();
        let expected = sha256_file_hex(&binary).await.unwrap();
        verify_sha256_file(&binary, &expected).await.unwrap();

        std::fs::write(&binary, b"ffmpeg-binario-manipulado").unwrap();
        let error = verify_sha256_file(&binary, &expected).await.unwrap_err();
        assert!(error.contains("SHA-256"));
        assert!(error.contains("no coincide"));

        let checksums = format!("{expected}  *{FFMPEG_ARCHIVE_FILENAME}\n");
        assert_eq!(
            parse_sha256_for_file(&checksums, FFMPEG_ARCHIVE_FILENAME).as_deref(),
            Some(expected.as_str())
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
