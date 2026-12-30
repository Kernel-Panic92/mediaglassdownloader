//! Proveedor de descarga directa HTTP/HTTPS.
//!
//! Acepta enlaces que apuntan a un archivo con extensión conocida y los
//! encola usando el motor HTTP reanudable existente (.part + Range). Además
//! ofrece un sondeo HTTP HEAD seguro para detectar descargas directas sin
//! extensión antes de recurrir a yt-dlp.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{HeaderMap, ACCEPT, CONTENT_DISPOSITION, CONTENT_TYPE, LOCATION};
use reqwest::redirect::Policy;
use url::{Host, Url};
use uuid::Uuid;

use crate::models::{now_unix_secs, DownloadTask, TaskStatus};
use crate::providers::pixiv::sanitize_component;
use crate::providers::PlatformProvider;

/// Extensiones de archivo aceptadas para descarga directa.
const DIRECT_EXTENSIONS: &[&str] = &[
    "zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "xz", "zst", "iso", "img", "dmg", "apk", "exe",
    "msi", "bin", "mp4", "mkv", "webm", "avi", "mov", "m4v", "wmv", "flv", "mp3", "m4a", "aac",
    "flac", "wav", "ogg", "opus", "pdf", "epub", "mobi", "doc", "docx", "xls", "xlsx", "ppt",
    "pptx", "txt", "csv", "json", "xml", "png", "jpg", "jpeg", "webp", "gif", "bmp", "svg", "avif",
    "tif", "tiff", "ico",
];

/// Tiempo máximo total para el sondeo HEAD (incluye redirecciones y DNS).
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// Número máximo de redirecciones seguidas por el sondeo HEAD.
pub const PROBE_MAX_REDIRECTS: usize = 5;
/// Error claro cuando un hoster devuelve HTML en lugar del binario esperado.
pub(crate) const UNEXPECTED_HTML_ERROR: &str =
    "El servidor devolvió una página web (text/html) en lugar del archivo; este hoster no está soportado como descarga directa.";
const PROBE_USER_AGENT: &str = "MediaGlass/1.1 (Windows desktop downloader; HEAD probe)";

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

fn header_str(headers: &HeaderMap, name: impl reqwest::header::AsHeaderName) -> Option<&str> {
    headers.get(name)?.to_str().ok()
}

fn split_header_params(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut escaped = false;
    for (index, ch) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                parts.push(value[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(value[start..].trim());
    parts
}

fn unquote_header_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut result = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    result.push(next);
                }
            } else {
                result.push(ch);
            }
        }
        result
    } else {
        trimmed.to_string()
    }
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                output.push((high << 4) | low);
                index += 3;
                continue;
            }
        }
        output.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn parse_content_disposition_file_name(value: &str) -> Option<String> {
    let mut plain = None;
    let mut extended = None;
    for part in split_header_params(value).into_iter().skip(1) {
        let Some((key, raw_value)) = part.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let unquoted = unquote_header_value(raw_value);
        if key == "filename*" {
            let decoded = if let Some((charset, encoded)) = unquoted.split_once("''") {
                let charset = charset.trim().to_ascii_lowercase();
                if charset == "utf-8" || charset == "utf8" {
                    percent_decode(encoded)
                } else {
                    encoded.to_string()
                }
            } else {
                percent_decode(&unquoted)
            };
            let decoded = decoded.trim().to_string();
            if !decoded.is_empty() {
                extended = Some(decoded);
            }
        } else if key == "filename" {
            let name = unquoted.trim().to_string();
            if !name.is_empty() {
                plain = Some(name);
            }
        }
    }
    extended.or(plain)
}

fn is_content_disposition_attachment(value: &str) -> bool {
    value
        .split(';')
        .next()
        .unwrap_or(value)
        .trim()
        .eq_ignore_ascii_case("attachment")
}

fn normalized_content_type(value: &str) -> String {
    value
        .split(';')
        .next()
        .unwrap_or(value)
        .trim()
        .to_ascii_lowercase()
}

/// Detecta respuestas HTML inesperadas para un destino que no es HTML/web.
pub fn is_unexpected_html_response(content_type: Option<&str>, dest_path: &Path) -> bool {
    let Some(content_type) = content_type else {
        return false;
    };
    let mime = normalized_content_type(content_type);
    if !matches!(mime.as_str(), "text/html" | "application/xhtml+xml") {
        return false;
    }
    let extension = dest_path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    !matches!(extension.as_deref(), Some("html" | "htm" | "xhtml"))
}

fn is_downloadable_content_type(content_type: &str) -> bool {
    let mime = normalized_content_type(content_type);
    if mime.is_empty() {
        return false;
    }
    !matches!(mime.as_str(), "text/html" | "application/xhtml+xml")
}

fn extension_for_content_type(content_type: &str) -> &'static str {
    match normalized_content_type(content_type).as_str() {
        "application/pdf" => "pdf",
        "application/zip" | "application/x-zip-compressed" => "zip",
        "application/x-rar-compressed" | "application/vnd.rar" => "rar",
        "application/x-7z-compressed" => "7z",
        "application/gzip" | "application/x-gzip" => "gz",
        "application/x-tar" => "tar",
        "application/x-bzip2" => "bz2",
        "application/x-xz" => "xz",
        "application/epub+zip" | "application/epub" => "epub",
        "application/msword" => "doc",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/vnd.ms-excel" => "xls",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        "application/vnd.ms-powerpoint" => "ppt",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
        "application/json" => "json",
        "application/xml" | "text/xml" => "xml",
        "text/plain" => "txt",
        "text/csv" => "csv",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "video/x-matroska" => "mkv",
        "video/x-msvideo" => "avi",
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/aac" => "aac",
        "audio/flac" | "audio/x-flac" => "flac",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/ogg" => "ogg",
        "audio/opus" => "opus",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/bmp" => "bmp",
        "image/svg+xml" => "svg",
        "image/avif" => "avif",
        "image/tiff" => "tiff",
        "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
        _ => "bin",
    }
}

fn file_name_from_url(url: &Url) -> Option<String> {
    let segment = url
        .path_segments()?
        .rev()
        .find(|part| !part.trim().is_empty())?;
    let decoded = percent_decode(segment);
    (!decoded.trim().is_empty()).then_some(decoded)
}

fn build_probed_target(final_url: &Url, headers: &HeaderMap) -> Option<DirectTarget> {
    let disposition = header_str(headers, CONTENT_DISPOSITION);
    let content_type = header_str(headers, CONTENT_TYPE).unwrap_or("");
    let is_attachment = disposition.is_some_and(is_content_disposition_attachment);
    if !is_attachment && !is_downloadable_content_type(content_type) {
        return None;
    }

    let mut candidates: Vec<String> = Vec::new();
    if let Some(name) = disposition.and_then(parse_content_disposition_file_name) {
        candidates.push(name);
    }
    if let Some(name) = file_name_from_url(final_url) {
        candidates.push(name);
    }

    let mut file_name = None;
    for candidate in &candidates {
        if let Some(valid) = sanitize_direct_file_name(candidate) {
            file_name = Some(valid);
            break;
        }
    }
    let file_name = file_name.unwrap_or_else(|| {
        let extension = extension_for_content_type(content_type);
        let raw_name = candidates.first().map(String::as_str).unwrap_or("");
        if raw_name.trim().is_empty() {
            format!("archivo.{extension}")
        } else {
            let cleaned = sanitize_component(raw_name.trim(), "archivo");
            if cleaned.contains('.') {
                cleaned
            } else {
                format!("{cleaned}.{extension}")
            }
        }
    });

    let title = file_name
        .rsplit_once('.')
        .map(|(stem, _)| stem.to_string())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| file_name.clone());
    Some(DirectTarget {
        url: final_url.to_string(),
        file_name,
        title,
    })
}

fn is_forbidden_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 0
        || octets[0] == 10
        || octets[0] == 127
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
        || (octets[0] == 169 && octets[1] == 254)
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 2)
        || (octets[0] == 192 && octets[1] == 168)
        || (octets[0] == 198 && (octets[1] == 18 || octets[1] == 19))
        || (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
        || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113)
        || octets[0] >= 224
}

fn ipv4_from_segments(segments: [u16; 8]) -> Ipv4Addr {
    Ipv4Addr::new(
        (segments[6] >> 8) as u8,
        segments[6] as u8,
        (segments[7] >> 8) as u8,
        segments[7] as u8,
    )
}

fn is_forbidden_ipv6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    if segments == [0, 0, 0, 0, 0, 0, 0, 1] || segments == [0; 8] {
        return true;
    }
    if (segments[0] & 0xff00) == 0xff00 {
        return true;
    }
    if (segments[0] & 0xfe00) == 0xfc00 {
        return true;
    }
    if (segments[0] & 0xffc0) == 0xfe80 || (segments[0] & 0xffc0) == 0xfec0 {
        return true;
    }
    if segments[0..5] == [0, 0, 0, 0, 0] && segments[5] == 0xffff {
        return is_forbidden_ipv4(ipv4_from_segments(segments));
    }
    if segments[0..6] == [0, 0, 0, 0, 0, 0] {
        return is_forbidden_ipv4(ipv4_from_segments(segments));
    }
    if segments[0] == 0x0064
        && segments[1] == 0xff9b
        && segments[2..6] == [0, 0, 0, 0]
        && is_forbidden_ipv4(ipv4_from_segments(segments))
    {
        return true;
    }
    false
}

fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ipv4) => is_forbidden_ipv4(ipv4),
        IpAddr::V6(ipv6) => is_forbidden_ipv6(ipv6),
    }
}

fn is_forbidden_host_name(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host == "local"
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".home.arpa")
        || host.ends_with(".lan")
}

async fn validate_probe_url(url: &Url) -> Option<()> {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    match url.host()? {
        Host::Ipv4(ip) => {
            if is_forbidden_ipv4(ip) {
                return None;
            }
        }
        Host::Ipv6(ip) => {
            if is_forbidden_ipv6(ip) {
                return None;
            }
        }
        Host::Domain(domain) => {
            if is_forbidden_host_name(domain) {
                return None;
            }
            let port = url.port_or_known_default()?;
            let resolved: Vec<_> = tokio::net::lookup_host((domain, port))
                .await
                .ok()?
                .collect();
            if resolved.is_empty() || resolved.iter().any(|address| is_forbidden_ip(address.ip())) {
                return None;
            }
        }
    }
    Some(())
}

/// Comprueba si una URL es HTTPS pública y segura frente a SSRF.
pub(crate) async fn is_safe_public_https_url(url: &Url) -> bool {
    validate_probe_url(url).await.is_some()
}

fn is_direct_image_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let Some(segment) = parsed
        .path_segments()
        .and_then(|mut parts| parts.next_back())
        .filter(|part| !part.trim().is_empty())
    else {
        return false;
    };
    let Some((_, extension)) = segment.rsplit_once('.') else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "gif"
    )
}

async fn probe_direct_download_inner(mut current: Url) -> Result<Option<DirectTarget>, String> {
    let Ok(client) = reqwest::Client::builder()
        .https_only(true)
        .redirect(Policy::none())
        .timeout(PROBE_TIMEOUT)
        .user_agent(PROBE_USER_AGENT)
        .build()
    else {
        return Ok(None);
    };

    for redirect_count in 0..=PROBE_MAX_REDIRECTS {
        if validate_probe_url(&current).await.is_none() || current.scheme() != "https" {
            return Ok(None);
        }
        let Ok(response) = client
            .head(current.clone())
            .header(ACCEPT, "*/*")
            .send()
            .await
        else {
            return Ok(None);
        };
        let status = response.status();
        if status.is_redirection() {
            if redirect_count >= PROBE_MAX_REDIRECTS {
                return Ok(None);
            }
            let Some(location) = header_str(response.headers(), LOCATION).map(str::trim) else {
                return Ok(None);
            };
            let Ok(next) = current.join(location) else {
                return Ok(None);
            };
            current = next;
            continue;
        }
        if !status.is_success() {
            return Ok(None);
        }
        let content_type = header_str(response.headers(), CONTENT_TYPE);
        let disposition = header_str(response.headers(), CONTENT_DISPOSITION);
        let candidate_name = disposition
            .and_then(parse_content_disposition_file_name)
            .and_then(|name| sanitize_direct_file_name(&name))
            .or_else(|| {
                file_name_from_url(&current).and_then(|name| sanitize_direct_file_name(&name))
            })
            .unwrap_or_else(|| "archivo".to_string());
        if is_unexpected_html_response(content_type, Path::new(&candidate_name)) {
            return Err(UNEXPECTED_HTML_ERROR.to_string());
        }
        return Ok(build_probed_target(&current, response.headers()));
    }
    Ok(None)
}

/// Realiza un sondeo HTTP HEAD seguro y devuelve el destino directo cuando la
/// respuesta declara una descarga (Content-Disposition attachment o un
/// Content-Type que no sea HTML). Aplica timeout total <= 5 s, máximo 5
/// redirecciones y bloqueo estricto de hosts locales, loopback, IPs privadas
/// y link-local antes y después de cada redirección.
pub async fn probe_direct_download(raw_url: &str) -> Result<Option<DirectTarget>, String> {
    let Ok(url) = Url::parse(raw_url.trim()) else {
        return Ok(None);
    };
    match tokio::time::timeout(PROBE_TIMEOUT, probe_direct_download_inner(url)).await {
        Ok(result) => result,
        Err(_) => Ok(None),
    }
}

/// Construye las tareas de cola para un destino directo validado.
pub fn build_direct_tasks(
    target: &DirectTarget,
    dest_dir: &str,
) -> Result<Vec<DownloadTask>, String> {
    let dest_dir = dest_dir.trim();
    if dest_dir.is_empty() {
        return Err("Selecciona una carpeta de destino antes de agregar descargas.".to_string());
    }

    let folder = Path::new(dest_dir);
    let dest_path = folder.join(&target.file_name);
    let mut headers = HashMap::new();
    headers.insert(
        "User-Agent".to_string(),
        "MediaGlass/0.2 (Windows desktop downloader)".to_string(),
    );
    headers.insert("Accept".to_string(), "*/*".to_string());
    let thumbnail = is_direct_image_url(&target.url).then(|| target.url.clone());
    let (thumbnail_url, thumbnail_cache_key) = crate::core::thumbnails::thumbnail_fields(thumbnail);

    Ok(vec![DownloadTask {
        id: Uuid::new_v4().to_string(),
        provider: "Directo".to_string(),
        url: target.url.clone(),
        title: target.title.clone(),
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
        group_title: target.file_name.clone(),
        group_dir: dest_dir.to_string(),
        thumbnail_url,
        thumbnail_cache_key,
        audio_only: false,
        audio_format: None,
        audio_quality: None,
        embed_metadata: true,
        embed_thumbnail: true,
        post_process: None,
        youtube_quality: None,
        youtube_cookies_browser: None,
        mega_key: None,
        mega_iv: None,
        priority: crate::models::TaskPriority::Normal,
        queue_order: 0,
    }])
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
        let target = parse_direct_url(url).ok_or_else(|| {
            "La URL no apunta a un archivo descargable directo compatible.".to_string()
        })?;
        match probe_direct_download(url).await {
            Err(error) => Err(error),
            Ok(Some(probed)) => build_direct_tasks(&probed, dest_dir),
            Ok(None) => build_direct_tasks(&target, dest_dir),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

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
        assert_eq!(
            task.thumbnail_url.as_deref(),
            Some("https://example.com/archivos/foto.png")
        );
        assert!(task.thumbnail_cache_key.is_some());
        assert!(task.youtube_quality.is_none());
    }

    #[test]
    fn test_probe_direct_routes_content_disposition_attachment_to_direct() {
        let url = Url::parse("https://cdn.example.com/download?id=42").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment; filename=\"informe final.pdf\""),
        );
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        let target = build_probed_target(&url, &headers).expect("attachment debe ir a Directo");
        assert_eq!(target.url, "https://cdn.example.com/download?id=42");
        assert_eq!(target.file_name, "informe final.pdf");
        assert_eq!(target.title, "informe final");

        // RFC 5987 filename* y redirección final conservada en el destino.
        let mut extended = HeaderMap::new();
        extended.insert(
            CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment; filename*=UTF-8''paquete%20final.tar.gz"),
        );
        let redirected = Url::parse("https://files.example.com/final").unwrap();
        let target = build_probed_target(&redirected, &extended).unwrap();
        assert_eq!(target.url, "https://files.example.com/final");
        assert_eq!(target.file_name, "paquete final.tar.gz");

        // Content-Type descargable sin extensión en la URL.
        let mut binary_headers = HeaderMap::new();
        binary_headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/zip"));
        let binary_url = Url::parse("https://cdn.example.com/blob/abc123").unwrap();
        let target = build_probed_target(&binary_url, &binary_headers).unwrap();
        assert_eq!(target.file_name, "abc123.zip");
    }

    #[tokio::test]
    async fn test_probe_direct_rejects_html_and_private_ips_ssrf() {
        let html_url = Url::parse("https://www.icloud.com/iclouddrive/abc").unwrap();
        let mut html_headers = HeaderMap::new();
        html_headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        assert!(build_probed_target(&html_url, &html_headers).is_none());

        let xhtml_url = Url::parse("https://example.com/share").unwrap();
        let mut xhtml_headers = HeaderMap::new();
        xhtml_headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/xhtml+xml"),
        );
        assert!(build_probed_target(&xhtml_url, &xhtml_headers).is_none());

        for url in [
            "https://localhost/file",
            "https://127.0.0.1/file",
            "https://10.0.0.5/file",
            "https://192.168.1.10/file",
            "https://169.254.169.254/latest/meta-data",
            "https://[::1]/file",
            "https://[fe80::1]/file",
            "https://printer.local/file",
        ] {
            assert!(
                probe_direct_download(url).await.unwrap().is_none(),
                "el sondeo debe rechazar {url}"
            );
        }

        let non_https_url = format!("{}://example.com/file", "http");
        let parsed_non_https = Url::parse(&non_https_url).unwrap();
        assert!(validate_probe_url(&parsed_non_https).await.is_none());
        assert!(probe_direct_download(&non_https_url)
            .await
            .unwrap()
            .is_none());

        assert!(is_forbidden_host_name("localhost"));
        assert!(is_forbidden_host_name("foo.local"));
        assert!(is_forbidden_ip("10.1.2.3".parse().unwrap()));
        assert!(is_forbidden_ip("127.0.0.1".parse().unwrap()));
        assert!(is_forbidden_ip("169.254.169.254".parse().unwrap()));
        assert!(is_forbidden_ip("192.168.0.1".parse().unwrap()));
        assert!(is_forbidden_ip("fe80::1".parse().unwrap()));
        assert!(!is_forbidden_ip("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn test_rejects_unexpected_html_content_type_for_binary_files() {
        for path in [
            Path::new("C:/Descargas/archivo.rar"),
            Path::new("C:/Descargas/archivo.zip"),
            Path::new("C:/Descargas/video.mp4"),
            Path::new("C:/Descargas/paquete.7z"),
        ] {
            assert!(
                is_unexpected_html_response(Some("text/html; charset=utf-8"), path),
                "debería rechazar HTML para {}",
                path.display()
            );
            assert!(
                is_unexpected_html_response(Some("application/xhtml+xml"), path),
                "debería rechazar XHTML para {}",
                path.display()
            );
            assert!(
                !is_unexpected_html_response(Some("application/octet-stream"), path),
                "debería permitir binario para {}",
                path.display()
            );
            assert!(!is_unexpected_html_response(None, path));
        }
        for html_path in [
            Path::new("C:/Descargas/pagina.html"),
            Path::new("C:/Descargas/pagina.htm"),
            Path::new("C:/Descargas/pagina.xhtml"),
        ] {
            assert!(
                !is_unexpected_html_response(Some("text/html; charset=utf-8"), html_path),
                "debería permitir HTML legítimo para {}",
                html_path.display()
            );
        }
    }

    fn futures_lite_block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }
}
