//! Caché local segura de miniaturas.
//!
//! Descarga miniaturas solo por HTTPS público (bloqueo SSRF reutilizando las
//! reglas de `providers::direct`), valida Content-Type y magic bytes de imagen,
//! limita cada archivo a 2 MiB y aplica una cuota total con expulsión LRU.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use futures_util::StreamExt;
use reqwest::header::{ACCEPT, CONTENT_LENGTH, CONTENT_TYPE, LOCATION};
use reqwest::redirect::Policy;
use sha2::{Digest, Sha256};
use url::Url;

use crate::core::queue::write_atomic;
use crate::models::{DownloadTask, PostProcess, TaskStatus};
use crate::providers::direct::is_safe_public_https_url;

/// Tamaño máximo permitido para una miniatura individual (2 MiB).
pub const THUMBNAIL_MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
/// Cuota total por defecto de la caché local de miniaturas (100 MiB).
pub const THUMBNAIL_QUOTA_BYTES: u64 = 100 * 1024 * 1024;
/// Tiempo máximo total para descargar una miniatura.
pub const THUMBNAIL_TIMEOUT: Duration = Duration::from_secs(10);
/// Número máximo de redirecciones seguidas al descargar una miniatura.
pub const THUMBNAIL_MAX_REDIRECTS: usize = 5;
const THUMBNAIL_USER_AGENT: &str = "MediaGlass/1.1 (Windows desktop downloader; thumbnail cache)";
/// Lado máximo de las miniaturas generadas localmente desde imágenes descargadas.
pub const LOCAL_THUMBNAIL_MAX_EDGE: u32 = 240;
/// Tamaño máximo del archivo de imagen origen procesado para una miniatura local.
pub const LOCAL_THUMBNAIL_MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;
const LOCAL_IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif"];

/// Directorio de caché por defecto: %LOCALAPPDATA%\MediaGlass\thumbnails.
pub fn default_cache_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        if !local_app_data.is_empty() {
            return PathBuf::from(local_app_data)
                .join("MediaGlass")
                .join("thumbnails");
        }
    }
    if let Some(cache_home) = std::env::var_os("XDG_CACHE_HOME") {
        if !cache_home.is_empty() {
            return PathBuf::from(cache_home)
                .join("mediaglass")
                .join("thumbnails");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home)
                .join(".cache")
                .join("mediaglass")
                .join("thumbnails");
        }
    }
    std::env::temp_dir().join("mediaglass").join("thumbnails")
}

/// Calcula la clave SHA-256 (hexadecimal) usada como nombre de archivo.
pub fn cache_key_for_url(url: &str) -> String {
    let digest = Sha256::digest(url.trim().as_bytes());
    let mut key = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut key, "{byte:02x}");
    }
    key
}

/// Imagen local validada y lista para generar/cachear su miniatura.
#[derive(Debug, Clone)]
pub struct ValidatedLocalImage {
    pub path: PathBuf,
    pub cache_key: String,
}

fn local_image_source_path(task: &DownloadTask) -> &str {
    match &task.post_process {
        Some(PostProcess::UgoiraToGif {
            output_gif_path, ..
        }) if !output_gif_path.trim().is_empty() => output_gif_path.trim(),
        _ => task.dest_path.trim(),
    }
}

fn is_local_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            let lower = extension.to_ascii_lowercase();
            LOCAL_IMAGE_EXTENSIONS.contains(&lower.as_str())
        })
        .unwrap_or(false)
}

/// Clave SHA-256 estable para la miniatura local de una tarea/archivo.
pub fn local_thumbnail_cache_key(
    task_id: &str,
    path: &Path,
    size_bytes: u64,
    modified: Option<SystemTime>,
) -> String {
    let modified_nanos = modified
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let fingerprint = format!(
        "local:{}:{}:{}:{}",
        task_id.trim(),
        path.to_string_lossy(),
        size_bytes,
        modified_nanos
    );
    cache_key_for_url(&fingerprint)
}

/// Valida que una tarea completada apunte a una imagen permitida dentro de
/// download_dir, sin symlinks, traversal ni tamaños fuera de límite.
pub fn validate_local_image_task(
    task: &DownloadTask,
    download_dir: &str,
) -> Result<ValidatedLocalImage, String> {
    validate_local_image_task_with_limit(task, download_dir, LOCAL_THUMBNAIL_MAX_SOURCE_BYTES)
}

/// Valida una ruta absoluta de imagen local dentro de download_dir y calcula su clave.
pub fn validate_local_image_path(
    path: &Path,
    download_dir: &str,
    key_hint: &str,
) -> Result<ValidatedLocalImage, String> {
    validate_local_image_path_with_limit(
        path,
        download_dir,
        key_hint,
        LOCAL_THUMBNAIL_MAX_SOURCE_BYTES,
    )
}

pub fn validate_local_image_path_with_limit(
    path: &Path,
    download_dir: &str,
    key_hint: &str,
    max_source_bytes: u64,
) -> Result<ValidatedLocalImage, String> {
    if !path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err("La ruta de la imagen no es válida.".to_string());
    }
    if !is_local_image_extension(path) {
        return Err("Formato de imagen no permitido.".to_string());
    }
    let link_metadata = fs::symlink_metadata(path)
        .map_err(|_| "La imagen local ya no está disponible.".to_string())?;
    if link_metadata.file_type().is_symlink() {
        return Err("No se permiten enlaces simbólicos para miniaturas locales.".to_string());
    }
    if !link_metadata.is_file() {
        return Err("La ruta indicada no corresponde a una imagen.".to_string());
    }
    let base_raw = download_dir.trim();
    if base_raw.is_empty() {
        return Err("La carpeta de descargas no está configurada.".to_string());
    }
    let base = fs::canonicalize(base_raw)
        .map_err(|_| "La carpeta de descargas permitida no está disponible.".to_string())?;
    let canonical =
        fs::canonicalize(path).map_err(|_| "La imagen local ya no está disponible.".to_string())?;
    if !canonical.starts_with(&base) {
        return Err("La imagen está fuera de la carpeta de descargas permitida.".to_string());
    }
    if !is_local_image_extension(&canonical) {
        return Err("Formato de imagen no permitido.".to_string());
    }
    let metadata =
        fs::metadata(&canonical).map_err(|_| "No se pudo leer la imagen local.".to_string())?;
    if !metadata.is_file() {
        return Err("La ruta indicada no corresponde a una imagen.".to_string());
    }
    if metadata.len() == 0 || metadata.len() > max_source_bytes {
        return Err("La imagen local excede el tamaño permitido.".to_string());
    }
    let cache_key = local_thumbnail_cache_key(
        key_hint.trim(),
        &canonical,
        metadata.len(),
        metadata.modified().ok(),
    );
    Ok(ValidatedLocalImage {
        path: canonical,
        cache_key,
    })
}

pub fn validate_local_image_task_with_limit(
    task: &DownloadTask,
    download_dir: &str,
    max_source_bytes: u64,
) -> Result<ValidatedLocalImage, String> {
    if !matches!(task.status, TaskStatus::Completed) {
        return Err("Solo se pueden generar miniaturas de tareas completadas.".to_string());
    }
    let base_raw = download_dir.trim();
    if base_raw.is_empty() {
        return Err("La carpeta de descargas no está configurada.".to_string());
    }
    let target_raw = local_image_source_path(task);
    if target_raw.is_empty() {
        return Err("La tarea no tiene una ruta de imagen válida.".to_string());
    }
    validate_local_image_path_with_limit(
        Path::new(target_raw),
        base_raw,
        &task.id,
        max_source_bytes,
    )
}
fn generate_local_thumbnail_jpeg(path: &Path, max_edge: u32) -> Option<Vec<u8>> {
    let image = image::open(path).ok()?;
    if image.width() == 0 || image.height() == 0 {
        return None;
    }
    let resized = if image.width() > max_edge || image.height() > max_edge {
        image.thumbnail(max_edge, max_edge)
    } else {
        image
    };
    let rgb = resized.to_rgb8();
    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 82);
    encoder
        .encode_image(&image::DynamicImage::ImageRgb8(rgb))
        .ok()?;
    if bytes.is_empty() {
        None
    } else {
        Some(bytes)
    }
}

/// Devuelve los campos de miniatura normalizados para tareas/paquetes.
/// Solo acepta URLs HTTPS; el resto se descarta para fallback seguro.
pub fn thumbnail_fields(url: Option<String>) -> (Option<String>, Option<String>) {
    let Some(trimmed) = url.map(|value| value.trim().to_string()) else {
        return (None, None);
    };
    if trimmed.is_empty() || !trimmed.to_ascii_lowercase().starts_with("https://") {
        return (None, None);
    }
    let key = cache_key_for_url(&trimmed);
    (Some(trimmed), Some(key))
}

fn is_valid_cache_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Detecta el MIME real de una imagen por sus magic bytes (PNG/JPEG/WebP/GIF).
pub fn detect_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF] {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

fn expected_mime_from_content_type(value: &str) -> Option<&'static str> {
    let mime = value
        .split(';')
        .next()
        .unwrap_or(value)
        .trim()
        .to_ascii_lowercase();
    match mime.as_str() {
        "image/png" => Some("image/png"),
        "image/jpeg" | "image/jpg" => Some("image/jpeg"),
        "image/webp" => Some("image/webp"),
        "image/gif" => Some("image/gif"),
        _ => None,
    }
}

/// Valida un payload de imagen: límite de tamaño, Content-Type permitido y
/// coincidencia exacta entre Content-Type y magic bytes.
pub fn validate_image_payload(
    content_type: &str,
    bytes: &[u8],
    max_bytes: usize,
) -> Option<&'static str> {
    if bytes.is_empty() || bytes.len() > max_bytes {
        return None;
    }
    let expected = expected_mime_from_content_type(content_type)?;
    let detected = detect_image_mime(bytes)?;
    (detected == expected).then_some(detected)
}

/// Valida que la URL use HTTPS y no resuelva a hosts/IPs locales o privadas.
pub async fn validate_thumbnail_url(url: &str) -> Option<Url> {
    let parsed = Url::parse(url.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    is_safe_public_https_url(&parsed).await.then_some(parsed)
}

/// Caché local en disco con cuota LRU.
#[derive(Debug, Clone)]
pub struct ThumbnailCache {
    dir: PathBuf,
    quota_bytes: u64,
    max_file_bytes: usize,
}

impl ThumbnailCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self::with_limits(dir, THUMBNAIL_QUOTA_BYTES, THUMBNAIL_MAX_FILE_BYTES)
    }

    pub fn default_cache() -> Self {
        Self::new(default_cache_dir())
    }

    pub fn with_limits(dir: impl Into<PathBuf>, quota_bytes: u64, max_file_bytes: usize) -> Self {
        Self {
            dir: dir.into(),
            quota_bytes,
            max_file_bytes,
        }
    }

    pub fn path_for_key(&self, key: &str) -> Option<PathBuf> {
        is_valid_cache_key(key).then(|| self.dir.join(key))
    }

    fn touch(path: &Path) {
        if let Ok(file) = fs::OpenOptions::new().write(true).open(path) {
            let _ = file.set_modified(SystemTime::now());
        }
    }

    pub fn read_cached_bytes(&self, key: &str) -> Option<Vec<u8>> {
        let path = self.path_for_key(key)?;
        let metadata = fs::metadata(&path).ok()?;
        if !metadata.is_file() || metadata.len() > self.max_file_bytes as u64 {
            return None;
        }
        let bytes = fs::read(&path).ok()?;
        if bytes.is_empty()
            || bytes.len() > self.max_file_bytes
            || detect_image_mime(&bytes).is_none()
        {
            let _ = fs::remove_file(&path);
            return None;
        }
        Self::touch(&path);
        Some(bytes)
    }

    pub fn read_cached_data_uri(&self, key: &str) -> Option<String> {
        let bytes = self.read_cached_bytes(key)?;
        let mime = detect_image_mime(&bytes)?;
        Some(format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
    }

    pub fn store_bytes(&self, key: &str, bytes: &[u8]) -> Result<(), String> {
        let path = self
            .path_for_key(key)
            .ok_or_else(|| "Clave de caché de miniatura inválida.".to_string())?;
        if bytes.is_empty() || bytes.len() > self.max_file_bytes {
            return Err("La miniatura excede el tamaño máximo permitido.".to_string());
        }
        if detect_image_mime(bytes).is_none() {
            return Err("El archivo no es una imagen compatible.".to_string());
        }
        write_atomic(&path, bytes)?;
        self.enforce_quota()?;
        Ok(())
    }

    /// Elimina los archivos más antiguos (menor mtime) hasta respetar la cuota.
    pub fn enforce_quota(&self) -> Result<(), String> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(format!(
                    "No se pudo leer la caché de miniaturas '{}': {error}",
                    self.dir.display()
                ))
            }
        };
        let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
        let mut total = 0u64;
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let size = metadata.len();
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            total = total.saturating_add(size);
            files.push((path, size, modified));
        }
        if total <= self.quota_bytes {
            return Ok(());
        }
        files.sort_by_key(|(_, _, modified)| *modified);
        for (path, size, _) in files {
            if total <= self.quota_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(size);
            }
        }
        Ok(())
    }

    /// Vacía la caché local y devuelve cuántos archivos eliminó.
    pub fn clear(&self) -> Result<usize, String> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(0),
            Err(error) => {
                return Err(format!(
                    "No se pudo abrir la caché de miniaturas '{}': {error}",
                    self.dir.display()
                ))
            }
        };
        let mut removed = 0usize;
        for entry in entries.flatten() {
            let path = entry.path();
            if entry
                .file_type()
                .map(|kind| kind.is_file())
                .unwrap_or(false)
                && fs::remove_file(&path).is_ok()
            {
                removed += 1;
            }
        }
        Ok(removed)
    }

    async fn fetch_image_bytes(&self, initial: Url) -> Option<Vec<u8>> {
        let client = reqwest::Client::builder()
            .redirect(Policy::none())
            .timeout(THUMBNAIL_TIMEOUT)
            .user_agent(THUMBNAIL_USER_AGENT)
            .build()
            .ok()?;
        let fetch_future = async {
            let mut current = initial;
            for redirect_count in 0..=THUMBNAIL_MAX_REDIRECTS {
                if !is_safe_public_https_url(&current).await {
                    return None;
                }
                let response = client
                    .get(current.clone())
                    .header(ACCEPT, "image/png,image/jpeg,image/webp,image/gif")
                    .send()
                    .await
                    .ok()?;
                let status = response.status();
                if status.is_redirection() {
                    if redirect_count >= THUMBNAIL_MAX_REDIRECTS {
                        return None;
                    }
                    let location = response.headers().get(LOCATION)?.to_str().ok()?.trim();
                    current = current.join(location).ok()?;
                    continue;
                }
                if !status.is_success() {
                    return None;
                }
                let content_type = response
                    .headers()
                    .get(CONTENT_TYPE)?
                    .to_str()
                    .ok()?
                    .to_string();
                expected_mime_from_content_type(&content_type)?;
                if let Some(content_length) = response
                    .headers()
                    .get(CONTENT_LENGTH)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.trim().parse::<usize>().ok())
                {
                    if content_length > self.max_file_bytes {
                        return None;
                    }
                }
                let mut bytes = Vec::new();
                let mut stream = response.bytes_stream();
                while let Some(chunk) = stream.next().await {
                    let chunk = chunk.ok()?;
                    if bytes.len().saturating_add(chunk.len()) > self.max_file_bytes {
                        return None;
                    }
                    bytes.extend_from_slice(&chunk);
                }
                validate_image_payload(&content_type, &bytes, self.max_file_bytes)?;
                return Some(bytes);
            }
            None
        };
        tokio::time::timeout(THUMBNAIL_TIMEOUT, fetch_future)
            .await
            .ok()
            .flatten()
    }

    /// Devuelve una Data URI validada desde la caché o la descarga y guarda.
    pub async fn get_or_fetch_data_uri(&self, url: &str) -> Option<String> {
        let parsed = validate_thumbnail_url(url).await?;
        let normalized = parsed.to_string();
        let key = cache_key_for_url(&normalized);
        if let Some(data_uri) = self.read_cached_data_uri(&key) {
            return Some(data_uri);
        }
        let bytes = self.fetch_image_bytes(parsed).await?;
        self.store_bytes(&key, &bytes).ok()?;
        self.read_cached_data_uri(&key)
    }

    /// Devuelve la Data URI de la miniatura local generada (o cacheada).
    /// Genera un JPEG ligero <= 240x240 en la misma caché LRU.
    pub fn get_or_generate_local_data_uri(&self, source: &ValidatedLocalImage) -> Option<String> {
        if let Some(data_uri) = self.read_cached_data_uri(&source.cache_key) {
            return Some(data_uri);
        }
        let bytes = generate_local_thumbnail_jpeg(&source.path, LOCAL_THUMBNAIL_MAX_EDGE)?;
        if bytes.len() > self.max_file_bytes {
            return None;
        }
        self.store_bytes(&source.cache_key, &bytes).ok()?;
        self.read_cached_data_uri(&source.cache_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_cache_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "mediaglass-thumb-test-{label}-{}",
            uuid::Uuid::new_v4()
        ))
    }

    fn png_bytes(extra: usize) -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        bytes.resize(8 + extra, 0);
        bytes
    }

    #[tokio::test]
    async fn test_thumbnail_rejects_non_https_and_private_ips() {
        let cache = ThumbnailCache::with_limits(temp_cache_dir("ssrf"), 1024, 1024);
        for url in [
            "http://example.com/thumb.png",
            "https://localhost/thumb.png",
            "https://127.0.0.1/thumb.png",
            "https://10.0.0.5/thumb.png",
            "https://192.168.1.10/thumb.png",
            "https://169.254.169.254/latest/meta-data",
            "https://[::1]/thumb.png",
            "https://[fe80::1]/thumb.png",
            "https://printer.local/thumb.png",
            "ftp://example.com/thumb.png",
            "not-a-url",
        ] {
            assert!(
                validate_thumbnail_url(url).await.is_none(),
                "debe rechazar {url}"
            );
            assert!(
                cache.get_or_fetch_data_uri(url).await.is_none(),
                "no debe descargar {url}"
            );
        }
        let _ = fs::remove_dir_all(&cache.dir);
    }

    #[test]
    fn test_thumbnail_rejects_oversized_or_non_image_payload() {
        let max_bytes = 64;
        let png = png_bytes(16);
        assert_eq!(
            validate_image_payload("image/png; charset=binary", &png, max_bytes),
            Some("image/png")
        );
        assert!(validate_image_payload("text/plain", &png, max_bytes).is_none());
        assert!(validate_image_payload("image/png", b"esto no es una imagen", max_bytes).is_none());
        let oversized = png_bytes(max_bytes + 10);
        assert!(validate_image_payload("image/png", &oversized, max_bytes).is_none());

        let dir = temp_cache_dir("payload");
        let cache = ThumbnailCache::with_limits(&dir, 1024, max_bytes);
        let key = cache_key_for_url("https://example.com/imagen.png");
        assert!(cache.store_bytes(&key, &oversized).is_err());
        assert!(cache.store_bytes(&key, b"texto plano").is_err());
        assert!(cache.store_bytes("clave-invalida", &png).is_err());
        assert!(cache.store_bytes(&key, &png).is_ok());
        assert!(cache.read_cached_bytes(&key).is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_thumbnail_lru_eviction_respects_quota() {
        let dir = temp_cache_dir("lru");
        let image = png_bytes(4);
        let cache = ThumbnailCache::with_limits(&dir, (image.len() * 2) as u64, 1024);
        let first = cache_key_for_url("https://example.com/1.png");
        let second = cache_key_for_url("https://example.com/2.png");
        let third = cache_key_for_url("https://example.com/3.png");

        cache.store_bytes(&first, &image).unwrap();
        std::thread::sleep(Duration::from_millis(25));
        cache.store_bytes(&second, &image).unwrap();
        std::thread::sleep(Duration::from_millis(25));
        // Leer la primera actualiza su mtime y la vuelve la más reciente.
        assert!(cache.read_cached_bytes(&first).is_some());
        std::thread::sleep(Duration::from_millis(25));
        cache.store_bytes(&third, &image).unwrap();

        assert!(cache.read_cached_bytes(&first).is_some());
        assert!(cache.read_cached_bytes(&second).is_none());
        assert!(cache.read_cached_bytes(&third).is_some());
        let removed = cache.clear().unwrap();
        assert_eq!(removed, 2);
        let _ = fs::remove_dir_all(dir);
    }

    fn make_local_image_task(id: &str, path: &Path, status: TaskStatus) -> DownloadTask {
        DownloadTask {
            id: id.to_string(),
            provider: "Pixiv".to_string(),
            url: "https://example.test/image".to_string(),
            title: format!("Imagen {id}"),
            page: 1,
            page_count: 1,
            file_name: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            dest_path: path.to_string_lossy().into_owned(),
            headers: std::collections::HashMap::new(),
            status,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
            attempts: 0,
            courtesy_delay_ms: 0,
            created_at: 0,
            group_id: "group-test".to_string(),
            group_title: "Lote".to_string(),
            group_dir: String::new(),
            post_process: None,
            thumbnail_url: None,
            thumbnail_cache_key: None,
            audio_only: false,
            audio_format: None,
            audio_quality: None,
            embed_metadata: true,
            embed_thumbnail: true,
            youtube_quality: None,
            youtube_cookies_browser: None,
            mega_key: None,
            mega_iv: None,
            priority: crate::models::TaskPriority::Normal,
            queue_order: 0,
        }
    }

    fn save_test_png(path: &Path, width: u32, height: u32, seed: u8) {
        let mut image = image::RgbaImage::new(width, height);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            let value = seed
                .wrapping_add((x % 251) as u8)
                .wrapping_add((y % 241) as u8);
            *pixel = image::Rgba([value, value.wrapping_mul(3), value.wrapping_mul(7), 255]);
        }
        image.save(path).unwrap();
    }

    #[test]
    fn test_local_thumbnail_rejects_paths_outside_download_dir() {
        let root = temp_cache_dir("local-security");
        let downloads = root.join("downloads");
        let outside = root.join("outside");
        fs::create_dir_all(&downloads).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let outside_image = outside.join("secret.png");
        save_test_png(&outside_image, 12, 12, 1);
        let inside_image = downloads.join("inside.png");
        save_test_png(&inside_image, 12, 12, 2);
        let dir_text = downloads.to_string_lossy().into_owned();

        let outside_task = make_local_image_task("outside", &outside_image, TaskStatus::Completed);
        assert!(validate_local_image_task(&outside_task, &dir_text).is_err());

        let traversal = downloads.join("..").join("outside").join("secret.png");
        let traversal_task = make_local_image_task("traversal", &traversal, TaskStatus::Completed);
        assert!(validate_local_image_task(&traversal_task, &dir_text).is_err());

        let queued_task = make_local_image_task("queued", &inside_image, TaskStatus::Queued);
        assert!(validate_local_image_task(&queued_task, &dir_text).is_err());

        let not_image = downloads.join("file.exe");
        fs::write(&not_image, b"not an image").unwrap();
        let exe_task = make_local_image_task("exe", &not_image, TaskStatus::Completed);
        assert!(validate_local_image_task(&exe_task, &dir_text).is_err());

        let valid_task = make_local_image_task("inside", &inside_image, TaskStatus::Completed);
        let validated = validate_local_image_task(&valid_task, &dir_text).unwrap();
        assert!(validated
            .path
            .starts_with(fs::canonicalize(&downloads).unwrap()));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn test_local_thumbnail_caches_resized_image_within_lru_quota() {
        let root = temp_cache_dir("local-cache");
        let downloads = root.join("downloads");
        fs::create_dir_all(&downloads).unwrap();
        let first_source = downloads.join("first.png");
        let second_source = downloads.join("second.png");
        save_test_png(&first_source, 800, 600, 17);
        fs::copy(&first_source, &second_source).unwrap();
        let dir_text = downloads.to_string_lossy().into_owned();
        let first_task = make_local_image_task("first", &first_source, TaskStatus::Completed);
        let second_task = make_local_image_task("second", &second_source, TaskStatus::Completed);
        let first_validated = validate_local_image_task(&first_task, &dir_text).unwrap();
        let second_validated = validate_local_image_task(&second_task, &dir_text).unwrap();

        let probe_dir = root.join("probe-cache");
        let probe_cache =
            ThumbnailCache::with_limits(&probe_dir, 8 * 1024 * 1024, THUMBNAIL_MAX_FILE_BYTES);
        let data_uri = probe_cache
            .get_or_generate_local_data_uri(&first_validated)
            .expect("debe generar miniatura local");
        assert!(data_uri.starts_with("data:image/jpeg;base64,"));
        let generated = probe_cache
            .read_cached_bytes(&first_validated.cache_key)
            .unwrap();
        let decoded = image::load_from_memory(&generated).unwrap();
        assert!(decoded.width() <= LOCAL_THUMBNAIL_MAX_EDGE);
        assert!(decoded.height() <= LOCAL_THUMBNAIL_MAX_EDGE);
        assert_eq!(
            probe_cache
                .get_or_generate_local_data_uri(&first_validated)
                .unwrap(),
            data_uri
        );
        let _ = fs::remove_dir_all(&probe_dir);

        let quota = generated.len() as u64 + (generated.len() as u64 / 2).max(1);
        let cache_dir = root.join("cache");
        let cache = ThumbnailCache::with_limits(&cache_dir, quota, THUMBNAIL_MAX_FILE_BYTES);
        assert!(cache
            .get_or_generate_local_data_uri(&first_validated)
            .is_some());
        std::thread::sleep(Duration::from_millis(30));
        assert!(cache
            .get_or_generate_local_data_uri(&second_validated)
            .is_some());
        let total: u64 = fs::read_dir(&cache_dir)
            .unwrap()
            .flatten()
            .filter_map(|entry| entry.metadata().ok())
            .filter(|metadata| metadata.is_file())
            .map(|metadata| metadata.len())
            .sum();
        assert!(total <= quota, "la caché local debe respetar la cuota LRU");
        assert!(cache
            .read_cached_bytes(&second_validated.cache_key)
            .is_some());
        let _ = fs::remove_dir_all(root);
    }
}
