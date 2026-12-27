//! Proveedor de descarga directa HTTP/HTTPS.
//!
//! Acepta enlaces que apuntan a un archivo con extensión conocida y los
//! encola usando el motor HTTP reanudable existente (.part + Range).

use std::collections::HashMap;
use std::path::Path;

use async_trait::async_trait;
use url::Url;
use uuid::Uuid;

use crate::models::{now_unix_secs, DownloadTask, TaskStatus};
use crate::providers::pixiv::sanitize_component;
use crate::providers::PlatformProvider;

/// Extensiones de archivo aceptadas para descarga directa.
const DIRECT_EXTENSIONS: &[&str] = &[
    "zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "xz", "zst", "iso", "img", "dmg", "apk", "exe",
    "msi", "mp4", "mkv", "webm", "avi", "mov", "m4v", "wmv", "flv", "mp3", "m4a", "aac", "flac",
    "wav", "ogg", "opus", "pdf", "epub", "mobi", "doc", "docx", "xls", "xlsx", "ppt", "pptx",
    "txt", "csv", "json", "xml", "png", "jpg", "jpeg", "webp", "gif", "bmp", "svg", "avif", "tif",
    "tiff", "ico",
];

/// Enlace directo validado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectTarget {
    pub url: String,
    pub file_name: String,
    pub title: String,
}

/// Comprueba si una extensión está permitida para descarga directa.
pub fn is_direct_extension(extension: &str) -> bool {
    let normalized = extension.trim_start_matches('.').to_ascii_lowercase();
    DIRECT_EXTENSIONS.contains(&normalized.as_str())
}

/// Sanitiza el nombre de archivo de un enlace directo conservando su extensión.
pub fn sanitize_direct_file_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (_, extension) = trimmed.rsplit_once('.')?;
    let lower_extension = extension.to_ascii_lowercase();
    if !is_direct_extension(&lower_extension) {
        return None;
    }

    let sanitized = sanitize_component(trimmed, "archivo");
    let valid_sanitized = sanitized
        .rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case(&lower_extension));
    if valid_sanitized {
        Some(sanitized)
    } else {
        Some(format!(
            "{}.{}",
            sanitize_component(
                trimmed
                    .rsplit_once('.')
                    .map(|(stem, _)| stem)
                    .unwrap_or("archivo"),
                "archivo"
            ),
            lower_extension
        ))
    }
}

/// Interpreta una URL HTTP/HTTPS de descarga directa.
pub fn parse_direct_url(url: &str) -> Option<DirectTarget> {
    let parsed = Url::parse(url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    parsed.host_str()?;

    let segment = parsed
        .path_segments()?
        .rfind(|part| !part.trim().is_empty())?;
    let file_name = sanitize_direct_file_name(segment)?;
    let title = file_name
        .rsplit_once('.')
        .map(|(stem, _)| stem.to_string())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| file_name.clone());

    Some(DirectTarget {
        url: parsed.to_string(),
        file_name,
        title,
    })
}

/// Proveedor de respaldo para archivos directos HTTP/HTTPS.
pub struct DirectHttpProvider;

impl DirectHttpProvider {
    pub fn new() -> Self {
        Self
    }
}

impl Default for DirectHttpProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlatformProvider for DirectHttpProvider {
    fn name(&self) -> &'static str {
        "Directo"
    }

    fn can_handle(&self, url: &str) -> bool {
        parse_direct_url(url).is_some()
    }

    async fn resolve_tasks(
        &self,
        url: &str,
        dest_dir: &str,
        _auth_token: Option<&str>,
    ) -> Result<Vec<DownloadTask>, String> {
        let dest_dir = dest_dir.trim();
        if dest_dir.is_empty() {
            return Err(
                "Selecciona una carpeta de destino antes de agregar descargas.".to_string(),
            );
        }
        let target = parse_direct_url(url).ok_or_else(|| {
            "La URL no apunta a un archivo descargable directo compatible.".to_string()
        })?;

        let folder = Path::new(dest_dir);
        let dest_path = folder.join(&target.file_name);
        let mut headers = HashMap::new();
        headers.insert(
            "User-Agent".to_string(),
            "MediaGlass/0.2 (Windows desktop downloader)".to_string(),
        );
        headers.insert("Accept".to_string(), "*/*".to_string());

        Ok(vec![DownloadTask {
            id: Uuid::new_v4().to_string(),
            provider: "Directo".to_string(),
            url: target.url,
            title: target.title,
            page: 1,
            page_count: 1,
            file_name: target.file_name.clone(),
            dest_path: dest_path.to_string_lossy().into_owned(),
            headers,
            status: TaskStatus::Queued,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
            attempts: 0,
            courtesy_delay_ms: 0,
            created_at: now_unix_secs(),
            group_id: format!("direct-{}", Uuid::new_v4()),
            group_title: target.file_name,
            group_dir: dest_dir.to_string(),
            post_process: None,
            youtube_quality: None,

            youtube_cookies_browser: None,
        }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_direct_file_urls_and_rejects_pages() {
        let provider = DirectHttpProvider::new();
        assert_eq!(provider.name(), "Directo");

        for url in [
            "https://example.com/descargas/archivo.zip",
            "http://example.com/videos/pelicula.mp4?token=abc",
            "https://cdn.example.com/imagen.JPG",
            "https://example.com/docs/manual.pdf#pagina=2",
            "https://example.com/paquete.7z",
        ] {
            assert!(provider.can_handle(url), "debería aceptar {url}");
        }

        for url in [
            "https://example.com/",
            "https://example.com/pagina",
            "https://example.com/noticias/index.html",
            "ftp://example.com/archivo.zip",
            "https://example.com/archivo",
            "not-a-url",
        ] {
            assert!(!provider.can_handle(url), "no debería aceptar {url}");
        }
    }

    #[test]
    fn sanitizes_direct_file_names_and_keeps_extension() {
        assert_eq!(
            sanitize_direct_file_name("Informe final (2026).pdf").as_deref(),
            Some("Informe final (2026).pdf")
        );
        let unsafe_name = sanitize_direct_file_name("mi:archivo*malo?.zip").unwrap();
        assert!(unsafe_name.ends_with(".zip"));
        assert!(!unsafe_name.contains([':', '*', '?', '/', '\\']));
        assert!(sanitize_direct_file_name("archivo.exe").is_some());
        assert!(sanitize_direct_file_name("pagina.html").is_none());
        assert!(
            sanitize_direct_file_name(".zip").is_none()
                || sanitize_direct_file_name(".zip").unwrap().ends_with(".zip")
        );

        let target = parse_direct_url("https://example.com/files/paquete%20final.tar.gz").unwrap();
        assert_eq!(target.file_name, "paquete%20final.tar.gz");
        assert_eq!(target.title, "paquete%20final.tar");
    }

    #[test]
    fn direct_provider_builds_task_in_destination_folder() {
        let provider = DirectHttpProvider::new();
        let tasks = futures_lite_block_on(provider.resolve_tasks(
            "https://example.com/archivos/foto.png",
            "C:/Descargas",
            None,
        ));
        let tasks = tasks.unwrap();
        assert_eq!(tasks.len(), 1);
        let task = &tasks[0];
        assert_eq!(task.provider, "Directo");
        assert_eq!(task.file_name, "foto.png");
        assert!(Path::new(&task.dest_path).ends_with(Path::new("C:/Descargas").join("foto.png")));
        assert_eq!(task.group_title, "foto.png");
        assert!(task.youtube_quality.is_none());
    }

    fn futures_lite_block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }
}
