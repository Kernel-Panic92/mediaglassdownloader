//! Proveedores para servidores de descarga (File Hosters).
//!
//! Resuelven la URL de la página/lista a enlaces directos reanudables y
//! generan DownloadTask para el motor HTTP existente.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{
    ACCEPT, AUTHORIZATION, CONTENT_DISPOSITION, CONTENT_TYPE, COOKIE, RANGE, USER_AGENT,
};
use reqwest::Client;
use serde_json::Value;
use url::Url;
use uuid::Uuid;

use crate::models::{now_unix_secs, DownloadTask, TaskStatus};
use crate::providers::pixiv::sanitize_component;
use crate::providers::{PlatformProvider, ResolveContext};

const HOSTER_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 MediaGlass/0.6";
const HOSTER_TIMEOUT: Duration = Duration::from_secs(25);
const HOSTER_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const PIXELDRAIN_API: &str = "https://pixeldrain.com/api";
const GOFILE_API: &str = "https://api.gofile.io";
const GDRIVE_DOWNLOAD_BASE: &str = "https://drive.usercontent.google.com/download";
const MEDIAFIRE_FOLDER_API: &str = "https://www.mediafire.com/api/1.5/folder/get_content.php";
const MEDIAFIRE_MAX_CHUNKS: u32 = 100;
const MEDIAFIRE_MAX_FOLDERS: usize = 100;
const MEDIAFIRE_MAX_ITEMS: usize = 500;
const BUNKR_MAX_ITEMS: usize = 200;
const BUNKR_DOMAINS: &[&str] = &[
    "bunkr.cr",
    "bunkr.si",
    "bunkr.sk",
    "bunkr.ph",
    "bunkr.black",
    "bunkr.ac",
    "bunkr.red",
    "bunkr.site",
];
const BUZZHEAVIER_DOMAINS: &[&str] = &["buzzheavier.com", "bzzhr.co"];
const FUCKINGFAST_DOMAINS: &[&str] = &["fuckingfast.co", "fuckingfast.net"];
const FUCKINGFAST_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/139.0.0.0 Safari/537.36";
const FUCKINGFAST_ACCEPT: &str =
    "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8";
const FUCKINGFAST_CLOUDFLARE_403_ERROR: &str =
    "FuckingFast bloqueó la solicitud con protección anti-bot (Cloudflare HTTP 403).";
const FUCKINGFAST_RETRY_DELAYS_MS: [u64; 2] = [400, 1000];
const RESOLVE_CANCELLED_MESSAGE: &str = "Resolución cancelada.";

fn hoster_client() -> Client {
    Client::builder()
        .connect_timeout(HOSTER_CONNECT_TIMEOUT)
        .timeout(HOSTER_TIMEOUT)
        .redirect(reqwest::redirect::Policy::limited(10))
        .cookie_store(true)
        .https_only(true)
        .build()
        .unwrap_or_else(|_| Client::new())
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
}

fn host_matches(host: &str, domains: &[&str]) -> bool {
    domains.iter().any(|domain| {
        host == *domain
            || host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (
                (bytes[index + 1] as char).to_digit(16),
                (bytes[index + 2] as char).to_digit(16),
            ) {
                out.push((high * 16 + low) as u8);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn html_unescape(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .trim()
        .to_string()
}

fn is_blocked_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let octets = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || octets[0] == 0
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
}

fn is_blocked_ipv6(ip: std::net::Ipv6Addr) -> bool {
    if ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_unique_local()
        || ip.is_unicast_link_local()
        || ip.is_multicast()
    {
        return true;
    }
    ip.to_ipv4_mapped().is_some_and(is_blocked_ipv4)
}

/// Valida URLs extraídas de HTML/JSON: solo HTTPS y sin destinos SSRF locales.
pub fn validate_extracted_https_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
    {
        return false;
    }
    match parsed.host() {
        Some(url::Host::Ipv4(ip)) => !is_blocked_ipv4(ip),
        Some(url::Host::Ipv6(ip)) => !is_blocked_ipv6(ip),
        Some(url::Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            !domain.is_empty()
                && domain != "localhost"
                && !domain.ends_with(".localhost")
                && !domain.ends_with(".local")
        }
        None => false,
    }
}

fn html_tags(html: &str) -> Vec<&str> {
    let mut tags = Vec::new();
    let mut cursor = 0usize;
    while let Some(relative) = html[cursor..].find('<') {
        let start = cursor + relative;
        let Some(end_relative) = html[start..].find('>') else {
            break;
        };
        let end = start + end_relative + 1;
        tags.push(&html[start..end]);
        cursor = end;
    }
    tags
}

fn extract_attribute_values(html: &str, attributes: &[&str]) -> Vec<String> {
    let mut values = Vec::new();
    for tag in html_tags(html) {
        for attribute in attributes {
            if let Some(value) = extract_html_attr(tag, attribute) {
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    values.push(trimmed.to_string());
                }
            }
        }
    }
    values
}

fn find_https_urls_in_text(text: &str) -> Vec<String> {
    let normalized = text.replace("\\/", "/").replace("\\u0026", "&");
    let lower = normalized.to_ascii_lowercase();
    let bytes = normalized.as_bytes();
    let mut urls = Vec::new();
    let mut cursor = 0usize;
    while let Some(relative) = lower[cursor..].find("https://") {
        let start = cursor + relative;
        let mut end = start + "https://".len();
        while end < bytes.len() {
            let byte = bytes[end];
            if byte.is_ascii_whitespace()
                || matches!(
                    byte,
                    b'"' | b'\'' | b'<' | b'>' | b')' | b']' | b'}' | b'\\' | b';' | b','
                )
            {
                break;
            }
            end += 1;
        }
        let candidate = html_unescape(&normalized[start..end])
            .trim_end_matches(['.', ',', ';'])
            .to_string();
        if !candidate.is_empty() && !urls.contains(&candidate) {
            urls.push(candidate);
        }
        cursor = end.max(start + 1);
    }
    urls
}

fn html_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let content_start = lower[start..].find('>').map(|offset| start + offset + 1)?;
    let content_end = lower[content_start..]
        .find("</title>")
        .map(|offset| content_start + offset)?;
    let title = html_unescape(&html[content_start..content_end]);
    if title.is_empty() {
        None
    } else {
        Some(title)
    }
}

fn extract_download_filename_from_html(html: &str) -> Option<String> {
    for tag in html_tags(html) {
        if let Some(value) = extract_html_attr(tag, "download") {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(html_unescape(trimmed));
            }
        }
    }
    None
}

fn sanitize_download_filename(raw: &str, fallback: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let decoded = percent_decode(base);
    let cleaned = sanitize_component(&decoded, fallback);
    if cleaned.is_empty() || cleaned == "sin_titulo" {
        sanitize_component(fallback, "archivo")
    } else {
        cleaned
    }
}

fn filename_from_url(url: &str, fallback: &str) -> String {
    let Ok(parsed) = Url::parse(url) else {
        return sanitize_component(fallback, "archivo");
    };
    let last = parsed
        .path()
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("");
    let decoded = percent_decode(last);
    if decoded.contains('.') && !decoded.trim_start_matches('.').is_empty() {
        let cleaned = sanitize_download_filename(&decoded, fallback);
        if !cleaned.is_empty() && cleaned != "sin_titulo" {
            return cleaned;
        }
    }
    sanitize_component(fallback, "archivo")
}

fn is_probable_media_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let lower = parsed.path().to_ascii_lowercase();
    let last = lower.rsplit('/').next().unwrap_or("");
    if last.is_empty() || !last.contains('.') {
        return false;
    }
    !matches!(
        last.rsplit_once('.').map(|(_, ext)| ext).unwrap_or(""),
        "html" | "htm" | "css" | "js" | "mjs" | "svg" | "ico" | "woff" | "woff2" | "ttf"
    )
}

fn resolve_url_against(base_url: &str, raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.starts_with('#') || raw.to_ascii_lowercase().starts_with("javascript:")
    {
        return None;
    }
    if raw.to_ascii_lowercase().starts_with("https://") {
        return Some(raw.to_string());
    }
    if raw.to_ascii_lowercase().starts_with("http://") {
        return None;
    }
    let base = Url::parse(base_url).ok()?;
    let joined = base.join(raw).ok()?;
    (joined.scheme() == "https").then(|| joined.to_string())
}

fn pick_media_url(candidates: &[String], page_url: &str) -> Option<String> {
    let page_without_query = page_url.split(['?', '#']).next().unwrap_or(page_url);
    let valid: Vec<&String> = candidates
        .iter()
        .filter(|candidate| validate_extracted_https_url(candidate))
        .filter(|candidate| {
            candidate.split(['?', '#']).next().unwrap_or(candidate) != page_without_query
        })
        .collect();
    valid
        .iter()
        .copied()
        .find(|candidate| is_probable_media_url(candidate))
        .or_else(|| valid.first().copied())
        .cloned()
}

fn stem_of(file_name: &str) -> String {
    file_name
        .rsplit_once('.')
        .map(|(stem, _)| stem.to_string())
        .filter(|stem| !stem.trim().is_empty())
        .unwrap_or_else(|| file_name.to_string())
}

fn unique_file_name(raw: &str, used: &mut HashSet<String>, fallback: &str) -> String {
    let mut cleaned = sanitize_component(raw, fallback);
    if cleaned == "sin_titulo" {
        cleaned = sanitize_component(fallback, "archivo");
    }
    if used.insert(cleaned.clone()) {
        return cleaned;
    }
    let (stem, extension) = match cleaned.rsplit_once('.') {
        Some((stem, extension)) => (stem.to_string(), Some(extension.to_string())),
        None => (cleaned.clone(), None),
    };
    for counter in 2..10_000usize {
        let candidate = match &extension {
            Some(extension) => format!("{stem}_{counter}.{extension}"),
            None => format!("{stem}_{counter}"),
        };
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    format!(
        "{stem}_{}.{}",
        Uuid::new_v4().simple(),
        extension.unwrap_or_else(|| "bin".to_string())
    )
}

#[allow(clippy::too_many_arguments)]
fn build_host_task(
    provider: &str,
    url: String,
    title: String,
    file_name: String,
    dest_dir: &Path,
    headers: HashMap<String, String>,
    group_id: String,
    group_title: String,
    page: u32,
    page_count: u32,
    created_at: u64,
) -> DownloadTask {
    let dest_path = dest_dir.join(&file_name);
    DownloadTask {
        id: Uuid::new_v4().to_string(),
        provider: provider.to_string(),
        url,
        title,
        page,
        page_count,
        file_name,
        dest_path: dest_path.to_string_lossy().into_owned(),
        headers,
        status: TaskStatus::Queued,
        downloaded_bytes: 0,
        total_bytes: None,
        error: None,
        attempts: 0,
        courtesy_delay_ms: 0,
        created_at,
        group_id,
        group_title,
        group_dir: dest_dir.to_string_lossy().into_owned(),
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

fn with_user_agent(extra: &[(&str, &str)]) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    headers.insert("User-Agent".to_string(), HOSTER_USER_AGENT.to_string());
    for (key, value) in extra {
        headers.insert((*key).to_string(), (*value).to_string());
    }
    headers
}

/* ------------------------------- MediaFire ------------------------------ */

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFireTarget {
    pub key: String,
    pub page_url: String,
    pub is_folder: bool,
}

fn parse_mediafire_url(url: &str) -> Option<MediaFireTarget> {
    let parsed = Url::parse(url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !host_matches(&host, &["mediafire.com"]) {
        return None;
    }
    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect();
    let (key, is_folder) = match segments.first().copied() {
        Some("file") | Some("file_premium") => (segments.get(1).copied()?, false),
        Some("folder") => (segments.get(1).copied()?, true),
        _ => return None,
    };
    if !valid_id(key) {
        return None;
    }
    Some(MediaFireTarget {
        key: key.to_string(),
        page_url: parsed.to_string(),
        is_folder,
    })
}

fn extract_html_attr(tag: &str, attribute: &str) -> Option<String> {
    let lower_tag = tag.to_ascii_lowercase();
    let needle = format!("{}=", attribute.to_ascii_lowercase());
    let mut search_from = 0usize;
    while let Some(relative) = lower_tag[search_from..].find(&needle) {
        let value_start = search_from + relative + needle.len();
        let rest = tag[value_start..].trim_start();
        if rest.is_empty() {
            return None;
        }
        let first = rest.chars().next()?;
        if first == '"' || first == '\'' {
            let remainder = &rest[1..];
            let end = remainder.find(first)?;
            return Some(html_unescape(&remainder[..end]));
        }
        let end = rest
            .find(|ch: char| ch.is_whitespace() || ch == '>' || ch == '/')
            .unwrap_or(rest.len());
        if end > 0 {
            return Some(html_unescape(&rest[..end]));
        }
        search_from = value_start;
    }
    None
}

/// Solo acepta enlaces directos HTTPS alojados en MediaFire (incluidos sus
/// subdominios de descarga como download123.mediafire.com).
fn is_direct_download_href(href: &str) -> bool {
    let Ok(parsed) = Url::parse(href.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host_matches(&host, &["mediafire.com"])
}

/// Extrae el href del botón #downloadButton del HTML de MediaFire.
pub fn parse_mediafire_download_url(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(relative) = lower[search_from..].find("downloadbutton") {
        let index = search_from + relative;
        let tag_start = lower[..index].rfind('<').unwrap_or(0);
        let tag_end = lower[index..]
            .find('>')
            .map(|offset| index + offset + 1)
            .unwrap_or(html.len());
        let tag = &html[tag_start..tag_end];
        if let Some(href) = extract_html_attr(tag, "href") {
            if is_direct_download_href(&href) {
                return Some(href);
            }
        }
        search_from = index + "downloadbutton".len();
    }

    // Respaldo: cualquier href de descarga directa presente en la página.
    let mut search_from = 0usize;
    while let Some(relative) = lower[search_from..].find("href=") {
        let index = search_from + relative;
        let tag_start = lower[..index].rfind('<').unwrap_or(index);
        let tag_end = lower[index..]
            .find('>')
            .map(|offset| index + offset + 1)
            .unwrap_or(html.len());
        let tag = &html[tag_start..tag_end];
        if let Some(href) = extract_html_attr(tag, "href") {
            if is_direct_download_href(&href) {
                return Some(href);
            }
        }
        search_from = index + "href=".len();
    }
    None
}

/// Extrae el nombre real del archivo desde el HTML o la URL directa.
pub fn parse_mediafire_file_name(html: &str, download_url: &str, key: &str) -> String {
    let lower = html.to_ascii_lowercase();
    for marker in ["class=\"filename\"", "class='filename'"] {
        if let Some(index) = lower.find(&marker.to_ascii_lowercase()) {
            if let Some(close) = lower[index..].find('>') {
                let content_start = index + close + 1;
                if let Some(end) = lower[content_start..].find('<') {
                    let candidate = html_unescape(&html[content_start..content_start + end]);
                    let cleaned = sanitize_component(&candidate, "");
                    if !cleaned.is_empty() && cleaned != "sin_titulo" {
                        return cleaned;
                    }
                }
            }
        }
    }
    let without_query = download_url
        .split(['?', '#'])
        .next()
        .unwrap_or(download_url);
    if let Some(last) = without_query
        .rsplit('/')
        .next()
        .filter(|part| !part.is_empty())
    {
        let decoded = percent_decode(last);
        let cleaned = sanitize_component(&decoded, "");
        if !cleaned.is_empty() && cleaned != "sin_titulo" {
            return cleaned;
        }
    }
    format!("mediafire_{}", sanitize_component(key, "archivo"))
}

/// URL de la API pública de contenido de carpetas de MediaFire.
pub fn mediafire_folder_api_url(folder_key: &str, chunk: u32) -> String {
    format!(
        "{MEDIAFIRE_FOLDER_API}?content_type=files&folder_key={folder_key}&response_format=json&chunk={chunk}"
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFireFolderFile {
    pub key: String,
    pub name: String,
    pub page_url: String,
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFireFolderRef {
    pub key: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MediaFireFolderPage {
    pub files: Vec<MediaFireFolderFile>,
    pub folders: Vec<MediaFireFolderRef>,
    pub more_chunks: bool,
}

fn json_optional_size(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::String(text) => text.trim().parse::<u64>().ok(),
        Value::Number(number) => number.as_u64(),
        _ => None,
    }
}

/// Parsea una página JSON de folder/get_content de MediaFire.
pub fn parse_mediafire_folder_page(json: &str) -> Result<MediaFireFolderPage, String> {
    let value: Value = serde_json::from_str(json)
        .map_err(|error| format!("MediaFire devolvió un JSON inválido: {error}"))?;
    let response = value
        .get("response")
        .ok_or_else(|| "La respuesta de MediaFire no contiene 'response'.".to_string())?;
    if let Some(result) = response.get("result").and_then(Value::as_str) {
        if !result.eq_ignore_ascii_case("success") {
            let message = response
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("error desconocido");
            return Err(format!("MediaFire devolvió un error: {message}"));
        }
    }
    let content = response
        .get("folder_content")
        .ok_or_else(|| "La respuesta de MediaFire no contiene la carpeta.".to_string())?;

    let mut files = Vec::new();
    if let Some(items) = content.get("files").and_then(Value::as_array) {
        for file in items {
            let Some(key) = file
                .get("quickkey")
                .and_then(value_as_string)
                .filter(|key| valid_id(key))
            else {
                continue;
            };
            let name = file
                .get("filename")
                .and_then(value_as_string)
                .or_else(|| file.get("name").and_then(value_as_string))
                .unwrap_or_else(|| format!("mediafire_{key}"));
            let Some(page_url) = file
                .pointer("/links/normal_download")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|url| validate_extracted_https_url(url))
                .map(str::to_string)
            else {
                continue;
            };
            let Some(host) = Url::parse(&page_url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
            else {
                continue;
            };
            if !host_matches(&host, &["mediafire.com"]) {
                continue;
            }
            files.push(MediaFireFolderFile {
                key,
                name,
                page_url,
                size: json_optional_size(file.get("size")),
            });
        }
    }

    let mut folders = Vec::new();
    if let Some(items) = content.get("folders").and_then(Value::as_array) {
        for folder in items {
            let Some(key) = folder
                .get("folderkey")
                .and_then(value_as_string)
                .filter(|key| valid_id(key))
            else {
                continue;
            };
            let name = folder
                .get("name")
                .and_then(value_as_string)
                .unwrap_or_else(|| key.clone());
            folders.push(MediaFireFolderRef { key, name });
        }
    }

    let more_chunks = match content.get("more_chunks") {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => text.trim().eq_ignore_ascii_case("yes"),
        Some(Value::Number(number)) => number.as_u64().is_some_and(|value| value > 0),
        _ => false,
    };

    Ok(MediaFireFolderPage {
        files,
        folders,
        more_chunks,
    })
}

struct ResolvedMediaFireFile {
    key: String,
    name: String,
    direct_url: String,
    referer: String,
    size: Option<u64>,
}

fn is_mediafire_direct_download_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host_matches(&host, &["mediafire.com"])
        && (host != "mediafire.com" && host != "www.mediafire.com"
            || parsed.path().to_ascii_lowercase().starts_with("/download/"))
}

pub struct MediaFireProvider {
    client: Client,
}

impl MediaFireProvider {
    pub fn new() -> Self {
        Self {
            client: hoster_client(),
        }
    }

    async fn fetch_mediafire_page(&self, page_url: &str) -> Result<String, String> {
        let response = self
            .client
            .get(page_url)
            .header(USER_AGENT, HOSTER_USER_AGENT)
            .send()
            .await
            .map_err(|error| {
                format!("No se pudo conectar con MediaFire: {}", error.without_url())
            })?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("MediaFire respondió HTTP {}.", status.as_u16()));
        }
        response.text().await.map_err(|error| {
            format!(
                "No se pudo leer la página de MediaFire: {}",
                error.without_url()
            )
        })
    }

    async fn resolve_folder_file(
        &self,
        file: &MediaFireFolderFile,
    ) -> Result<ResolvedMediaFireFile, String> {
        if !validate_extracted_https_url(&file.page_url) {
            return Err("MediaFire devolvió un enlace de archivo no HTTPS.".to_string());
        }
        if is_mediafire_direct_download_url(&file.page_url) {
            return Ok(ResolvedMediaFireFile {
                key: file.key.clone(),
                name: file.name.clone(),
                direct_url: file.page_url.clone(),
                referer: "https://www.mediafire.com/".to_string(),
                size: file.size,
            });
        }
        let html = self.fetch_mediafire_page(&file.page_url).await?;
        let direct_url = parse_mediafire_download_url(&html).ok_or_else(|| {
            "No se encontró el enlace de descarga de MediaFire en la página.".to_string()
        })?;
        if !validate_extracted_https_url(&direct_url) {
            return Err("MediaFire devolvió un enlace de descarga no HTTPS.".to_string());
        }
        let name = if file.name.trim().is_empty() {
            parse_mediafire_file_name(&html, &direct_url, &file.key)
        } else {
            file.name.clone()
        };
        Ok(ResolvedMediaFireFile {
            key: file.key.clone(),
            name,
            direct_url,
            referer: file.page_url.clone(),
            size: file.size,
        })
    }

    async fn resolve_folder(
        &self,
        target: &MediaFireTarget,
        dest_dir: &str,
        context: Option<&ResolveContext>,
    ) -> Result<Vec<DownloadTask>, String> {
        let root_title = Url::parse(&target.page_url)
            .ok()
            .and_then(|url| {
                let segments: Vec<&str> = url
                    .path_segments()?
                    .filter(|segment| !segment.is_empty())
                    .collect();
                segments
                    .get(2)
                    .map(|name| percent_decode(name))
                    .filter(|name| !name.trim().is_empty())
            })
            .unwrap_or_else(|| format!("MediaFire {}", target.key));

        let mut pending_folders = vec![(target.key.clone(), 0usize)];
        let mut visited_folders = HashSet::new();
        let mut pages_fetched = 0usize;
        let mut resolved = Vec::new();
        let mut last_error: Option<String> = None;

        while let Some((folder_key, depth)) = pending_folders.pop() {
            if resolved.len() >= MEDIAFIRE_MAX_ITEMS {
                break;
            }
            if !visited_folders.insert(folder_key.clone()) {
                continue;
            }
            if visited_folders.len() > MEDIAFIRE_MAX_FOLDERS {
                break;
            }
            let mut chunk = 1u32;
            loop {
                if pages_fetched >= MEDIAFIRE_MAX_CHUNKS as usize {
                    break;
                }
                if let Some(ctx) = context {
                    if ctx.is_cancelled() {
                        return Err(RESOLVE_CANCELLED_MESSAGE.to_string());
                    }
                    ctx.report_progress(
                        Some(&format!(
                            "MediaFire: leyendo carpeta {folder_key} (página {chunk})..."
                        )),
                        Some(resolved.len()),
                    );
                }
                pages_fetched += 1;
                let api_url = mediafire_folder_api_url(&folder_key, chunk);
                let response = self
                    .client
                    .get(&api_url)
                    .header(USER_AGENT, HOSTER_USER_AGENT)
                    .header(ACCEPT, "application/json")
                    .send()
                    .await
                    .map_err(|error| {
                        format!("No se pudo conectar con MediaFire: {}", error.without_url())
                    })?;
                let status = response.status();
                if !status.is_success() {
                    return Err(format!(
                        "MediaFire respondió HTTP {} al consultar la carpeta.",
                        status.as_u16()
                    ));
                }
                let text = response.text().await.map_err(|error| {
                    format!(
                        "No se pudo leer la respuesta de MediaFire: {}",
                        error.without_url()
                    )
                })?;
                let page = parse_mediafire_folder_page(&text)?;

                for file in page.files {
                    if resolved.len() >= MEDIAFIRE_MAX_ITEMS {
                        break;
                    }
                    if let Some(ctx) = context {
                        if ctx.is_cancelled() {
                            return Err(RESOLVE_CANCELLED_MESSAGE.to_string());
                        }
                    }
                    match self.resolve_folder_file(&file).await {
                        Ok(item) => {
                            resolved.push(item);
                            if let Some(ctx) = context {
                                ctx.report_progress(
                                    Some(&format!(
                                        "MediaFire: {} archivos encontrados...",
                                        resolved.len()
                                    )),
                                    Some(resolved.len()),
                                );
                            }
                        }
                        Err(error) => {
                            last_error = Some(error);
                        }
                    }
                }

                if depth == 0 {
                    for subfolder in page.folders {
                        if visited_folders.len() + pending_folders.len() >= MEDIAFIRE_MAX_FOLDERS {
                            break;
                        }
                        pending_folders.push((subfolder.key, 1));
                    }
                }

                if page.more_chunks && chunk < MEDIAFIRE_MAX_CHUNKS {
                    chunk += 1;
                } else {
                    break;
                }
                if let Some(ctx) = context {
                    if ctx.is_cancelled() {
                        return Err(RESOLVE_CANCELLED_MESSAGE.to_string());
                    }
                }
            }
        }

        if resolved.is_empty() {
            return Err(last_error.unwrap_or_else(|| {
                "No se encontraron archivos descargables en la carpeta de MediaFire.".to_string()
            }));
        }

        let total = resolved.len();
        let created_at = now_unix_secs();
        let mut used_names = HashSet::new();
        let mut tasks = Vec::with_capacity(total);
        for (index, item) in resolved.into_iter().enumerate() {
            let file_name = unique_file_name(
                &item.name,
                &mut used_names,
                &format!("mediafire_{}", item.key),
            );
            let mut task = build_host_task(
                "MediaFire",
                item.direct_url,
                stem_of(&file_name),
                file_name,
                Path::new(dest_dir),
                with_user_agent(&[("Referer", item.referer.as_str())]),
                format!("mediafire-folder-{}", target.key),
                root_title.clone(),
                (index + 1) as u32,
                total as u32,
                created_at,
            );
            task.total_bytes = item.size;
            tasks.push(task);
        }
        Ok(tasks)
    }

    async fn resolve_url(
        &self,
        url: &str,
        dest_dir: &str,
        context: Option<&ResolveContext>,
    ) -> Result<Vec<DownloadTask>, String> {
        let dest_dir = dest_dir.trim();
        if dest_dir.is_empty() {
            return Err(
                "Selecciona una carpeta de destino antes de agregar descargas.".to_string(),
            );
        }
        if context.is_some_and(ResolveContext::is_cancelled) {
            return Err(RESOLVE_CANCELLED_MESSAGE.to_string());
        }
        let target = parse_mediafire_url(url).ok_or_else(|| {
            "La URL no corresponde a un archivo o carpeta de MediaFire.".to_string()
        })?;
        if target.is_folder {
            return self.resolve_folder(&target, dest_dir, context).await;
        }
        let html = self.fetch_mediafire_page(&target.page_url).await?;
        if context.is_some_and(ResolveContext::is_cancelled) {
            return Err(RESOLVE_CANCELLED_MESSAGE.to_string());
        }
        let download_url = parse_mediafire_download_url(&html).ok_or_else(|| {
            "No se encontró el enlace de descarga de MediaFire en la página.".to_string()
        })?;
        if !validate_extracted_https_url(&download_url) {
            return Err("MediaFire devolvió un enlace de descarga no HTTPS.".to_string());
        }
        let file_name = parse_mediafire_file_name(&html, &download_url, &target.key);
        let title = stem_of(&file_name);
        let created_at = now_unix_secs();
        let headers = with_user_agent(&[("Referer", target.page_url.as_str())]);
        Ok(vec![build_host_task(
            "MediaFire",
            download_url,
            title.clone(),
            file_name,
            Path::new(dest_dir),
            headers,
            format!("mediafire-{}", target.key),
            title,
            1,
            1,
            created_at,
        )])
    }
}

impl Default for MediaFireProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlatformProvider for MediaFireProvider {
    fn name(&self) -> &'static str {
        "MediaFire"
    }

    fn can_handle(&self, url: &str) -> bool {
        parse_mediafire_url(url).is_some()
    }

    async fn resolve_tasks(
        &self,
        url: &str,
        dest_dir: &str,
        _auth_token: Option<&str>,
    ) -> Result<Vec<DownloadTask>, String> {
        self.resolve_url(url, dest_dir, None).await
    }

    async fn resolve_tasks_with_context(
        &self,
        url: &str,
        dest_dir: &str,
        _auth_token: Option<&str>,
        _x_session: Option<&crate::models::XSession>,
        context: &ResolveContext,
    ) -> Result<Vec<DownloadTask>, String> {
        self.resolve_url(url, dest_dir, Some(context)).await
    }
}

/* ------------------------------- Pixeldrain ----------------------------- */

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PixeldrainTarget {
    File(String),
    List(String),
}

fn parse_pixeldrain_url(url: &str) -> Option<PixeldrainTarget> {
    let parsed = Url::parse(url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !host_matches(&host, &["pixeldrain.com"]) {
        return None;
    }
    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect();
    let id = segments.get(1).copied()?;
    if !valid_id(id) {
        return None;
    }
    match segments.first().copied()? {
        "u" => Some(PixeldrainTarget::File(id.to_string())),
        "l" => Some(PixeldrainTarget::List(id.to_string())),
        _ => None,
    }
}

pub fn pixeldrain_file_url(id: &str) -> String {
    format!("{PIXELDRAIN_API}/file/{id}?download")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PixeldrainFile {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PixeldrainList {
    pub title: Option<String>,
    pub files: Vec<PixeldrainFile>,
}

fn value_as_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.trim().to_string()).filter(|text| !text.is_empty()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

pub fn parse_pixeldrain_list(json: &str) -> Result<PixeldrainList, String> {
    let value: Value = serde_json::from_str(json)
        .map_err(|error| format!("Pixeldrain devolvió un JSON inválido: {error}"))?;
    let files = value
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(|| "La lista de Pixeldrain no contiene archivos.".to_string())?;
    let mut parsed_files = Vec::new();
    for file in files {
        let Some(id) = file.get("id").and_then(value_as_string) else {
            continue;
        };
        let name = file
            .get("name")
            .and_then(value_as_string)
            .unwrap_or_else(|| format!("pixeldrain_{id}"));
        parsed_files.push(PixeldrainFile { id, name });
    }
    if parsed_files.is_empty() {
        return Err("La lista de Pixeldrain no contiene archivos descargables.".to_string());
    }
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string);
    Ok(PixeldrainList {
        title,
        files: parsed_files,
    })
}

pub struct PixeldrainProvider {
    client: Client,
}

impl PixeldrainProvider {
    pub fn new() -> Self {
        Self {
            client: hoster_client(),
        }
    }
}

impl Default for PixeldrainProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlatformProvider for PixeldrainProvider {
    fn name(&self) -> &'static str {
        "Pixeldrain"
    }

    fn can_handle(&self, url: &str) -> bool {
        parse_pixeldrain_url(url).is_some()
    }

    async fn resolve_tasks(
        &self,
        url: &str,
        dest_dir: &str,
        _auth_token: Option<&str>,
    ) -> Result<Vec<DownloadTask>, String> {
        let dest_dir_text = dest_dir.trim();
        if dest_dir_text.is_empty() {
            return Err(
                "Selecciona una carpeta de destino antes de agregar descargas.".to_string(),
            );
        }
        let dest_dir = Path::new(dest_dir_text);
        let target = parse_pixeldrain_url(url).ok_or_else(|| {
            "La URL no corresponde a un archivo o lista de Pixeldrain.".to_string()
        })?;
        let created_at = now_unix_secs();
        let headers = with_user_agent(&[]);

        match target {
            PixeldrainTarget::File(id) => {
                let info_url = format!("{PIXELDRAIN_API}/file/{id}/info");
                let mut file_name = format!("pixeldrain_{id}");
                if let Ok(response) = self
                    .client
                    .get(&info_url)
                    .header(USER_AGENT, HOSTER_USER_AGENT)
                    .send()
                    .await
                {
                    if response.status().is_success() {
                        if let Ok(value) = response.json::<Value>().await {
                            if let Some(name) = value
                                .get("name")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|name| !name.is_empty())
                            {
                                file_name = sanitize_component(name, &file_name);
                            }
                        }
                    }
                }
                let title = stem_of(&file_name);
                Ok(vec![build_host_task(
                    "Pixeldrain",
                    pixeldrain_file_url(&id),
                    title.clone(),
                    file_name,
                    dest_dir,
                    headers,
                    format!("pixeldrain-{id}"),
                    title,
                    1,
                    1,
                    created_at,
                )])
            }
            PixeldrainTarget::List(list_id) => {
                let list_url = format!("{PIXELDRAIN_API}/list/{list_id}");
                let response = self
                    .client
                    .get(&list_url)
                    .header(USER_AGENT, HOSTER_USER_AGENT)
                    .header(ACCEPT, "application/json")
                    .send()
                    .await
                    .map_err(|error| {
                        format!(
                            "No se pudo conectar con Pixeldrain: {}",
                            error.without_url()
                        )
                    })?;
                let status = response.status();
                if !status.is_success() {
                    return Err(format!("Pixeldrain respondió HTTP {}.", status.as_u16()));
                }
                let text = response.text().await.map_err(|error| {
                    format!(
                        "No se pudo leer la lista de Pixeldrain: {}",
                        error.without_url()
                    )
                })?;
                let parsed = parse_pixeldrain_list(&text)?;
                let group_title = parsed
                    .title
                    .unwrap_or_else(|| "Lista de Pixeldrain".to_string());
                let total = parsed.files.len();
                let mut used_names = HashSet::new();
                let mut tasks = Vec::with_capacity(total);
                for (index, file) in parsed.files.into_iter().enumerate() {
                    let file_name = unique_file_name(
                        &file.name,
                        &mut used_names,
                        &format!("pixeldrain_{}", file.id),
                    );
                    tasks.push(build_host_task(
                        "Pixeldrain",
                        pixeldrain_file_url(&file.id),
                        stem_of(&file_name),
                        file_name,
                        dest_dir,
                        headers.clone(),
                        format!("pixeldrain-list-{list_id}"),
                        group_title.clone(),
                        (index + 1) as u32,
                        total as u32,
                        created_at,
                    ));
                }
                Ok(tasks)
            }
        }
    }
}

/* --------------------------------- Gofile ------------------------------- */

/// Límite de anidamiento para evitar stack overflow con JSON malformados.
const GOFILE_MAX_DEPTH: usize = 16;

/// Los enlaces de descarga de Gofile solo son confiables si usan HTTPS y
/// pertenecen a gofile.io (el dominio que recibe la cookie accountToken).
fn is_trusted_gofile_link(link: &str) -> bool {
    let Ok(parsed) = Url::parse(link.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host_matches(&host, &["gofile.io"])
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GofileFile {
    pub id: String,
    pub name: String,
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GofileFolder {
    pub name: Option<String>,
    pub files: Vec<GofileFile>,
}

fn parse_gofile_url(url: &str) -> Option<String> {
    let parsed = Url::parse(url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !host_matches(&host, &["gofile.io"]) {
        return None;
    }
    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.first().copied()? != "d" {
        return None;
    }
    let id = segments.get(1).copied()?;
    valid_id(id).then(|| id.to_string())
}

pub fn parse_gofile_account_token(json: &str) -> Result<String, String> {
    let value: Value = serde_json::from_str(json)
        .map_err(|error| format!("Gofile devolvió un JSON de cuenta inválido: {error}"))?;
    if let Some(status) = value.get("status").and_then(Value::as_str) {
        if !status.eq_ignore_ascii_case("ok") {
            return Err("Gofile no pudo crear una sesión de invitado.".to_string());
        }
    }
    value
        .pointer("/data/token")
        .or_else(|| value.get("token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "Gofile no devolvió un token temporal.".to_string())
}

fn collect_gofile_node(
    node: &Value,
    fallback_id: Option<&str>,
    out: &mut Vec<GofileFile>,
    depth: usize,
) {
    if depth > GOFILE_MAX_DEPTH {
        return;
    }
    let Some(object) = node.as_object() else {
        return;
    };
    let node_type = object
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("file")
        .to_ascii_lowercase();
    if node_type == "folder" || object.get("children").is_some() {
        if let Some(children) = object.get("children") {
            collect_gofile_children(Some(children), out, depth + 1);
        }
        return;
    }
    let id = object
        .get("id")
        .and_then(value_as_string)
        .or_else(|| fallback_id.map(str::to_string));
    let Some(id) = id else {
        return;
    };
    let name = object
        .get("name")
        .and_then(value_as_string)
        .unwrap_or_else(|| format!("gofile_{id}"));
    // Un enlace ajeno o sin HTTPS se descarta: la tarea usará el espejo oficial
    // de Gofile y nunca enviará la cookie accountToken a otro dominio.
    let link = object
        .get("link")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|link| is_trusted_gofile_link(link))
        .map(str::to_string);
    out.push(GofileFile { id, name, link });
}

fn collect_gofile_children(children: Option<&Value>, out: &mut Vec<GofileFile>, depth: usize) {
    if depth > GOFILE_MAX_DEPTH {
        return;
    }
    match children {
        Some(Value::Object(map)) => {
            for (key, child) in map {
                collect_gofile_node(child, Some(key.as_str()), out, depth);
            }
        }
        Some(Value::Array(items)) => {
            for child in items {
                collect_gofile_node(child, None, out, depth);
            }
        }
        _ => {}
    }
}

pub fn parse_gofile_contents(json: &str) -> Result<GofileFolder, String> {
    let value: Value = serde_json::from_str(json)
        .map_err(|error| format!("Gofile devolvió un JSON inválido: {error}"))?;
    if let Some(status) = value.get("status").and_then(Value::as_str) {
        if !status.eq_ignore_ascii_case("ok") {
            return Err("Gofile no pudo devolver el contenido de la carpeta.".to_string());
        }
    }
    let data = value.get("data").unwrap_or(&value);
    let name = data
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string);
    let mut files = Vec::new();
    collect_gofile_children(data.get("children"), &mut files, 0);
    if files.is_empty() {
        return Err("La carpeta de Gofile no contiene archivos descargables.".to_string());
    }
    Ok(GofileFolder { name, files })
}

fn gofile_direct_url(file: &GofileFile) -> String {
    if let Some(link) = file
        .link
        .as_deref()
        .filter(|link| is_trusted_gofile_link(link))
    {
        return link.to_string();
    }
    format!(
        "https://store.gofile.io/download/{}/{}",
        file.id,
        file.name.replace(' ', "%20")
    )
}

pub struct GofileProvider {
    client: Client,
}

impl GofileProvider {
    pub fn new() -> Self {
        Self {
            client: hoster_client(),
        }
    }
}

impl Default for GofileProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlatformProvider for GofileProvider {
    fn name(&self) -> &'static str {
        "Gofile"
    }

    fn can_handle(&self, url: &str) -> bool {
        parse_gofile_url(url).is_some()
    }

    async fn resolve_tasks(
        &self,
        url: &str,
        dest_dir: &str,
        _auth_token: Option<&str>,
    ) -> Result<Vec<DownloadTask>, String> {
        let dest_dir_text = dest_dir.trim();
        if dest_dir_text.is_empty() {
            return Err(
                "Selecciona una carpeta de destino antes de agregar descargas.".to_string(),
            );
        }
        let folder_id = parse_gofile_url(url)
            .ok_or_else(|| "La URL no corresponde a una carpeta de Gofile.".to_string())?;
        let account_response = self
            .client
            .post(format!("{GOFILE_API}/accounts"))
            .header(USER_AGENT, HOSTER_USER_AGENT)
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(|error| format!("No se pudo conectar con Gofile: {}", error.without_url()))?;
        let account_status = account_response.status();
        if !account_status.is_success() {
            return Err(format!(
                "Gofile respondió HTTP {} al crear la sesión de invitado.",
                account_status.as_u16()
            ));
        }
        let account_json = account_response.text().await.map_err(|error| {
            format!(
                "No se pudo leer la respuesta de Gofile: {}",
                error.without_url()
            )
        })?;
        let token = parse_gofile_account_token(&account_json)?;
        let cookie = format!("accountToken={token}");
        let contents_url = format!("{GOFILE_API}/contents/{folder_id}");
        let response = self
            .client
            .get(&contents_url)
            .header(USER_AGENT, HOSTER_USER_AGENT)
            .header(ACCEPT, "application/json")
            .header(COOKIE, cookie.as_str())
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .await
            .map_err(|error| format!("No se pudo conectar con Gofile: {}", error.without_url()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("Gofile respondió HTTP {}.", status.as_u16()));
        }
        let text = response.text().await.map_err(|error| {
            format!(
                "No se pudo leer la carpeta de Gofile: {}",
                error.without_url()
            )
        })?;
        let folder = parse_gofile_contents(&text)?;
        let group_title = folder.name.unwrap_or_else(|| format!("Gofile {folder_id}"));
        let dest_dir = Path::new(dest_dir_text);
        let total = folder.files.len();
        let created_at = now_unix_secs();
        let mut headers = with_user_agent(&[]);
        headers.insert("Cookie".to_string(), cookie);
        let mut used_names = HashSet::new();
        let mut tasks = Vec::with_capacity(total);
        for (index, file) in folder.files.into_iter().enumerate() {
            let file_name =
                unique_file_name(&file.name, &mut used_names, &format!("gofile_{}", file.id));
            tasks.push(build_host_task(
                "Gofile",
                gofile_direct_url(&file),
                stem_of(&file_name),
                file_name,
                dest_dir,
                headers.clone(),
                format!("gofile-{folder_id}"),
                group_title.clone(),
                (index + 1) as u32,
                total as u32,
                created_at,
            ));
        }
        Ok(tasks)
    }
}

/* ------------------------------ Google Drive ---------------------------- */

fn parse_gdrive_id(url: &str) -> Option<String> {
    let parsed = Url::parse(url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !host_matches(&host, &["drive.google.com"]) {
        return None;
    }
    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.first().copied() == Some("file") && segments.get(1).copied() == Some("d") {
        let id = segments.get(2).copied()?;
        if valid_id(id) {
            return Some(id.to_string());
        }
    }
    if segments.first().copied() == Some("open") || parsed.path() == "/open" {
        if let Some(id) = parsed
            .query_pairs()
            .find(|(key, _)| key == "id")
            .map(|(_, value)| value.trim().to_string())
            .filter(|id| valid_id(id))
        {
            return Some(id);
        }
    }
    None
}

pub fn gdrive_download_url(id: &str) -> String {
    format!("{GDRIVE_DOWNLOAD_BASE}?id={id}&export=download&confirm=t")
}

/// Extrae filename / filename* de una cabecera Content-Disposition.
pub fn content_disposition_filename(header: &str) -> Option<String> {
    let mut plain = None;
    for part in header.split(';') {
        let trimmed = part.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("filename*=") {
            let value = trimmed["filename*=".len()..].trim().trim_matches('"');
            let encoded = value
                .split_once("''")
                .map(|(_, encoded)| encoded)
                .unwrap_or(value);
            let decoded = percent_decode(encoded);
            let decoded = decoded.trim();
            if !decoded.is_empty() {
                return Some(decoded.to_string());
            }
        } else if lower.starts_with("filename=") {
            let value = trimmed["filename=".len()..].trim().trim_matches('"').trim();
            if !value.is_empty() {
                plain = Some(html_unescape(value));
            }
        }
    }
    plain
}

pub struct GDriveProvider {
    client: Client,
}

impl GDriveProvider {
    pub fn new() -> Self {
        Self {
            client: hoster_client(),
        }
    }
}

impl Default for GDriveProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlatformProvider for GDriveProvider {
    fn name(&self) -> &'static str {
        "Google Drive"
    }

    fn can_handle(&self, url: &str) -> bool {
        parse_gdrive_id(url).is_some()
    }

    async fn resolve_tasks(
        &self,
        url: &str,
        dest_dir: &str,
        _auth_token: Option<&str>,
    ) -> Result<Vec<DownloadTask>, String> {
        let dest_dir_text = dest_dir.trim();
        if dest_dir_text.is_empty() {
            return Err(
                "Selecciona una carpeta de destino antes de agregar descargas.".to_string(),
            );
        }
        let id = parse_gdrive_id(url)
            .ok_or_else(|| "La URL no corresponde a un archivo de Google Drive.".to_string())?;
        let download_url = gdrive_download_url(&id);
        let mut file_name = None;

        if let Ok(response) = self
            .client
            .head(&download_url)
            .header(USER_AGENT, HOSTER_USER_AGENT)
            .send()
            .await
        {
            if let Some(header) = response
                .headers()
                .get(CONTENT_DISPOSITION)
                .and_then(|value| value.to_str().ok())
            {
                file_name = content_disposition_filename(header);
            }
        }
        if file_name.is_none() {
            if let Ok(response) = self
                .client
                .get(&download_url)
                .header(USER_AGENT, HOSTER_USER_AGENT)
                .header(RANGE, "bytes=0-0")
                .send()
                .await
            {
                if let Some(header) = response
                    .headers()
                    .get(CONTENT_DISPOSITION)
                    .and_then(|value| value.to_str().ok())
                {
                    file_name = content_disposition_filename(header);
                }
            }
        }

        let fallback_name = format!("gdrive_{id}");
        let file_name = file_name
            .map(|name| sanitize_component(&name, &fallback_name))
            .filter(|name| !name.is_empty() && name != "sin_titulo")
            .unwrap_or_else(|| fallback_name.clone());
        let title = stem_of(&file_name);
        let headers = with_user_agent(&[]);
        Ok(vec![build_host_task(
            "Google Drive",
            download_url,
            title.clone(),
            file_name,
            Path::new(dest_dir_text),
            headers,
            format!("gdrive-{id}"),
            title,
            1,
            1,
            now_unix_secs(),
        )])
    }
}

/* -------------------------------- Dropbox ------------------------------- */

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropboxTarget {
    pub id: String,
    pub file_name: String,
    pub direct_url: String,
}

fn parse_dropbox_url(url: &str) -> Option<DropboxTarget> {
    let mut parsed = Url::parse(url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !host_matches(&host, &["dropbox.com"]) {
        return None;
    }
    let segments: Vec<String> = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .map(str::to_string)
        .collect();
    let (id, name_index) = match segments.first().map(String::as_str) {
        Some("s") => {
            let id = segments.get(1)?;
            (id.clone(), 2usize)
        }
        Some("scl") if segments.get(1).map(String::as_str) == Some("fi") => {
            let id = segments.get(2)?;
            (id.clone(), 3usize)
        }
        _ => return None,
    };
    if !valid_id(&id) {
        return None;
    }
    let raw_name = segments
        .get(name_index..)
        .and_then(|remaining| remaining.last())
        .map(|segment| percent_decode(segment))
        .filter(|segment| !segment.trim().is_empty());
    let fallback_name = format!("dropbox_{id}");
    let file_name = raw_name
        .map(|name| sanitize_component(&name, &fallback_name))
        .filter(|name| !name.is_empty() && name != "sin_titulo")
        .unwrap_or_else(|| fallback_name.clone());

    let query_pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(key, _)| key != "dl")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    parsed.set_query(None);
    {
        let mut query = parsed.query_pairs_mut();
        for (key, value) in query_pairs {
            query.append_pair(&key, &value);
        }
        query.append_pair("dl", "1");
    }
    Some(DropboxTarget {
        id,
        file_name,
        direct_url: parsed.to_string(),
    })
}

pub struct DropboxProvider;

impl DropboxProvider {
    pub fn new() -> Self {
        Self
    }
}

impl Default for DropboxProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlatformProvider for DropboxProvider {
    fn name(&self) -> &'static str {
        "Dropbox"
    }

    fn can_handle(&self, url: &str) -> bool {
        parse_dropbox_url(url).is_some()
    }

    async fn resolve_tasks(
        &self,
        url: &str,
        dest_dir: &str,
        _auth_token: Option<&str>,
    ) -> Result<Vec<DownloadTask>, String> {
        let dest_dir_text = dest_dir.trim();
        if dest_dir_text.is_empty() {
            return Err(
                "Selecciona una carpeta de destino antes de agregar descargas.".to_string(),
            );
        }
        let target = parse_dropbox_url(url)
            .ok_or_else(|| "La URL no corresponde a un archivo de Dropbox.".to_string())?;
        let title = stem_of(&target.file_name);
        Ok(vec![build_host_task(
            "Dropbox",
            target.direct_url,
            title.clone(),
            target.file_name,
            Path::new(dest_dir_text),
            with_user_agent(&[]),
            format!("dropbox-{}", target.id),
            title,
            1,
            1,
            now_unix_secs(),
        )])
    }
}

/* ------------------------------ Buzzheavier ----------------------------- */

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuzzheavierTarget {
    pub id: String,
    pub page_url: String,
    pub download_url: String,
}

fn parse_buzzheavier_url(url: &str) -> Option<BuzzheavierTarget> {
    let parsed = Url::parse(url.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !host_matches(&host, BUZZHEAVIER_DOMAINS) {
        return None;
    }
    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect();
    let id = if segments.first().copied() == Some("dl") {
        segments.get(1).copied()?
    } else {
        segments.first().copied()?
    };
    if !valid_id(id) {
        return None;
    }
    let page_url = parsed.to_string();
    let download_url = format!("{}/download", page_url.trim_end_matches('/'));
    Some(BuzzheavierTarget {
        id: id.to_string(),
        page_url,
        download_url,
    })
}

/// Extrae la URL final desde el header HX-Redirect o el HTML de Buzzheavier.
pub fn parse_buzzheavier_download_url(hx_redirect: Option<&str>, html: &str) -> Option<String> {
    if let Some(value) = hx_redirect
        .map(str::trim)
        .filter(|value| validate_extracted_https_url(value))
    {
        return Some(value.to_string());
    }
    let mut candidates = extract_attribute_values(html, &["href", "src", "data-url"]);
    candidates.extend(find_https_urls_in_text(html));
    pick_media_url(&candidates, "")
}

pub struct BuzzheavierProvider {
    client: Client,
}

impl BuzzheavierProvider {
    pub fn new() -> Self {
        Self {
            client: hoster_client(),
        }
    }
}

impl Default for BuzzheavierProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlatformProvider for BuzzheavierProvider {
    fn name(&self) -> &'static str {
        "Buzzheavier"
    }

    fn can_handle(&self, url: &str) -> bool {
        parse_buzzheavier_url(url).is_some()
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
        let target = parse_buzzheavier_url(url)
            .ok_or_else(|| "La URL no corresponde a un archivo de Buzzheavier.".to_string())?;
        let response = self
            .client
            .get(&target.download_url)
            .header(USER_AGENT, HOSTER_USER_AGENT)
            .header("HX-Request", "true")
            .header("Referer", target.page_url.as_str())
            .header(ACCEPT, "*/*")
            .send()
            .await
            .map_err(|error| {
                format!(
                    "No se pudo conectar con Buzzheavier: {}",
                    error.without_url()
                )
            })?;
        let status = response.status();
        let hx_redirect = response
            .headers()
            .get("hx-redirect")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let location = response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let content_disposition = response
            .headers()
            .get(CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let content_length = response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok());
        let html = response.text().await.unwrap_or_default();
        if !status.is_success() && hx_redirect.is_none() && location.is_none() {
            return Err(format!("Buzzheavier respondió HTTP {}.", status.as_u16()));
        }
        let direct =
            parse_buzzheavier_download_url(hx_redirect.as_deref().or(location.as_deref()), &html)
                .ok_or_else(|| "No se encontró el enlace de descarga de Buzzheavier.".to_string())?;
        let fallback = format!("buzzheavier_{}", target.id);
        let raw_name = content_disposition
            .as_deref()
            .and_then(content_disposition_filename)
            .or_else(|| extract_download_filename_from_html(&html))
            .unwrap_or_default();
        let file_name = if raw_name.trim().is_empty() {
            filename_from_url(&direct, &fallback)
        } else {
            sanitize_download_filename(&raw_name, &fallback)
        };
        let title = stem_of(&file_name);
        let mut task = build_host_task(
            "Buzzheavier",
            direct,
            title.clone(),
            file_name,
            Path::new(dest_dir),
            with_user_agent(&[("Referer", target.page_url.as_str())]),
            format!("buzzheavier-{}", target.id),
            title,
            1,
            1,
            now_unix_secs(),
        );
        task.total_bytes = content_length.filter(|value| *value > 0);
        Ok(vec![task])
    }
}

/* ------------------------------ FuckingFast ----------------------------- */

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuckingFastTarget {
    pub id: String,
    pub page_url: String,
    pub fragment_filename: Option<String>,
    pub is_direct_dl: bool,
}

fn parse_fuckingfast_url(url: &str) -> Option<FuckingFastTarget> {
    let parsed = Url::parse(url.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !host_matches(&host, FUCKINGFAST_DOMAINS) {
        return None;
    }
    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect();
    let (id, is_direct_dl) = if segments.first().copied() == Some("dl") {
        (segments.get(1).copied()?, true)
    } else {
        (segments.first().copied()?, false)
    };
    if !valid_id(id) {
        return None;
    }
    let raw_fragment = parsed.fragment().unwrap_or("").trim();
    let fragment_filename = if raw_fragment.is_empty() {
        None
    } else {
        let decoded = percent_decode(raw_fragment);
        let cleaned = sanitize_download_filename(&decoded, &format!("fuckingfast_{id}"));
        (!cleaned.is_empty()).then_some(cleaned)
    };
    let mut page = parsed.clone();
    page.set_fragment(None);
    Some(FuckingFastTarget {
        id: id.to_string(),
        page_url: page.to_string(),
        fragment_filename,
        is_direct_dl,
    })
}

fn extract_fuckingfast_window_open_url(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0usize;
    while let Some(relative) = lower[cursor..].find("window.open") {
        let call_start = cursor + relative + "window.open".len();
        cursor = call_start;
        let trimmed = html[call_start..].trim_start();
        let Some(after_paren) = trimmed.strip_prefix('(') else {
            continue;
        };
        let value_part = after_paren.trim_start();
        let Some(first) = value_part.chars().next() else {
            continue;
        };
        if first != '"' && first != '\'' {
            continue;
        }
        let remainder = &value_part[1..];
        let Some(end) = remainder.find(first) else {
            continue;
        };
        let candidate = html_unescape(&remainder[..end]);
        let candidate = candidate.trim();
        if candidate.to_ascii_lowercase().contains("/dl/")
            && validate_extracted_https_url(candidate)
        {
            return Some(candidate.to_string());
        }
    }
    None
}

/// Extrae la URL directa de descarga desde window.open o enlaces /dl/ del HTML.
pub fn parse_fuckingfast_download_url(html: &str) -> Option<String> {
    if let Some(url) = extract_fuckingfast_window_open_url(html) {
        return Some(url);
    }
    find_https_urls_in_text(html)
        .into_iter()
        .find(|url| url.to_ascii_lowercase().contains("/dl/") && validate_extracted_https_url(url))
}

fn extract_fuckingfast_meta_title(html: &str) -> Option<String> {
    for tag in html_tags(html) {
        let is_title_meta = extract_html_attr(tag, "name")
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("title"));
        if is_title_meta {
            if let Some(content) = extract_html_attr(tag, "content") {
                let trimmed = content.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    html_title(html)
}

fn strip_fuckingfast_title_suffix(title: &str) -> String {
    let trimmed = title.trim();
    let lower = trimmed.to_ascii_lowercase();
    let suffix = " - fuckingfast";
    if lower.ends_with(suffix) {
        trimmed[..trimmed.len() - suffix.len()].trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn fuckingfast_request_headers(_page_url: &str) -> HashMap<String, String> {
    HashMap::from([
        ("User-Agent".to_string(), FUCKINGFAST_USER_AGENT.to_string()),
        ("Accept".to_string(), FUCKINGFAST_ACCEPT.to_string()),
        ("Accept-Language".to_string(), "en-US,en;q=0.9".to_string()),
        ("Referer".to_string(), "https://fuckingfast.co/".to_string()),
        ("Upgrade-Insecure-Requests".to_string(), "1".to_string()),
        ("Sec-Fetch-Dest".to_string(), "document".to_string()),
        ("Sec-Fetch-Mode".to_string(), "navigate".to_string()),
        ("Sec-Fetch-Site".to_string(), "none".to_string()),
        ("Sec-Fetch-User".to_string(), "?1".to_string()),
    ])
}

fn is_fuckingfast_cloudflare_challenge(
    status: u16,
    cf_mitigated: Option<&str>,
    body: &str,
) -> bool {
    if status != 403 {
        return false;
    }
    if cf_mitigated.is_some_and(|value| value.to_ascii_lowercase().contains("challenge")) {
        return true;
    }
    let lower = body.to_ascii_lowercase();
    lower.contains("just a moment")
        || lower.contains("cf-chl")
        || lower.contains("challenge-platform")
        || lower.contains("cloudflare")
}

pub struct FuckingFastProvider {
    client: Client,
}

impl FuckingFastProvider {
    pub fn new() -> Self {
        Self {
            client: hoster_client(),
        }
    }

    async fn fetch_page(&self, page_url: &str) -> Result<String, String> {
        let headers = fuckingfast_request_headers(page_url);
        let mut retry_index = 0usize;
        loop {
            let mut request = self.client.get(page_url);
            for (key, value) in &headers {
                request = request.header(key.as_str(), value.as_str());
            }
            let response = request.send().await.map_err(|error| {
                format!(
                    "No se pudo conectar con FuckingFast: {}",
                    error.without_url()
                )
            })?;
            let status = response.status();
            if matches!(status.as_u16(), 429 | 503)
                && retry_index < FUCKINGFAST_RETRY_DELAYS_MS.len()
            {
                tokio::time::sleep(Duration::from_millis(
                    FUCKINGFAST_RETRY_DELAYS_MS[retry_index],
                ))
                .await;
                retry_index += 1;
                continue;
            }
            let cf_mitigated = response
                .headers()
                .get("cf-mitigated")
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            let body = response.text().await.map_err(|error| {
                format!(
                    "No se pudo leer la página de FuckingFast: {}",
                    error.without_url()
                )
            })?;
            if is_fuckingfast_cloudflare_challenge(status.as_u16(), cf_mitigated.as_deref(), &body)
            {
                return Err(FUCKINGFAST_CLOUDFLARE_403_ERROR.to_string());
            }
            if !status.is_success() {
                return Err(format!("FuckingFast respondió HTTP {}.", status.as_u16()));
            }
            return Ok(body);
        }
    }
}

impl Default for FuckingFastProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlatformProvider for FuckingFastProvider {
    fn name(&self) -> &'static str {
        "FuckingFast"
    }

    fn can_handle(&self, url: &str) -> bool {
        parse_fuckingfast_url(url).is_some()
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
        let target = parse_fuckingfast_url(url)
            .ok_or_else(|| "La URL no corresponde a un archivo de FuckingFast.".to_string())?;
        let html = if target.is_direct_dl {
            None
        } else {
            Some(self.fetch_page(&target.page_url).await?)
        };
        let direct_url = if target.is_direct_dl {
            target.page_url.clone()
        } else {
            html.as_deref()
                .and_then(parse_fuckingfast_download_url)
                .ok_or_else(|| "No se encontró el enlace de descarga de FuckingFast.".to_string())?
        };
        if !validate_extracted_https_url(&direct_url) {
            return Err("FuckingFast devolvió un enlace de descarga no HTTPS.".to_string());
        }
        let fallback = format!("fuckingfast_{}", target.id);
        let fragment_name = target
            .fragment_filename
            .as_deref()
            .map(|name| sanitize_download_filename(name, &fallback))
            .filter(|name| name.contains('.') && !name.trim().is_empty());
        let file_name = if let Some(name) = fragment_name {
            name
        } else {
            let title_name = html
                .as_deref()
                .and_then(extract_fuckingfast_meta_title)
                .map(|raw| strip_fuckingfast_title_suffix(&raw))
                .filter(|stripped| !stripped.is_empty())
                .map(|stripped| sanitize_download_filename(&stripped, &fallback));
            title_name.unwrap_or_else(|| filename_from_url(&direct_url, &fallback))
        };
        let title = stem_of(&file_name);
        let mut task_headers = fuckingfast_request_headers(&target.page_url);
        task_headers.insert("Referer".to_string(), target.page_url.clone());
        Ok(vec![build_host_task(
            "FuckingFast",
            direct_url,
            title.clone(),
            file_name,
            Path::new(dest_dir),
            task_headers,
            format!("fuckingfast-{}", target.id),
            title,
            1,
            1,
            now_unix_secs(),
        )])
    }
}

/* --------------------------------- Bunkr -------------------------------- */

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BunkrTarget {
    Album { slug: String, page_url: String },
    File { slug: String, page_url: String },
}

fn parse_bunkr_url(url: &str) -> Option<BunkrTarget> {
    let parsed = Url::parse(url.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !host_matches(&host, BUNKR_DOMAINS) {
        return None;
    }
    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect();
    let slug = segments.get(1)?;
    if !valid_id(slug) {
        return None;
    }
    let page_url = parsed.to_string();
    match segments.first().copied()? {
        "a" => Some(BunkrTarget::Album {
            slug: (*slug).to_string(),
            page_url,
        }),
        "f" | "v" | "i" | "d" => Some(BunkrTarget::File {
            slug: (*slug).to_string(),
            page_url,
        }),
        _ => None,
    }
}

/// Extrae las URLs de elementos individuales de un álbum de Bunkr.
pub fn parse_bunkr_album_html(html: &str, base_url: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for raw in extract_attribute_values(html, &["href"]) {
        let Some(resolved) = resolve_url_against(base_url, &raw) else {
            continue;
        };
        if !validate_extracted_https_url(&resolved) {
            continue;
        }
        let Ok(mut parsed) = Url::parse(&resolved) else {
            continue;
        };
        let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
            continue;
        };
        if !host_matches(&host, BUNKR_DOMAINS) {
            continue;
        }
        let segments: Vec<String> = parsed
            .path_segments()
            .map(|segments| {
                segments
                    .filter(|segment| !segment.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let Some(kind) = segments.first().map(String::as_str) else {
            continue;
        };
        let Some(slug) = segments.get(1) else {
            continue;
        };
        if !matches!(kind, "f" | "v" | "i" | "d") || !valid_id(slug) {
            continue;
        }
        parsed.set_query(None);
        parsed.set_fragment(None);
        let url = parsed.to_string();
        if seen.insert(url.clone()) {
            items.push(url);
        }
    }
    items
}

/// Extrae la URL CDN final desde el HTML de un archivo individual de Bunkr.
pub fn parse_bunkr_file_html(html: &str, page_url: &str) -> Option<String> {
    let mut candidates = Vec::new();
    for raw in extract_attribute_values(html, &["src", "href", "data-src", "data-url"]) {
        if let Some(resolved) = resolve_url_against(page_url, &raw) {
            candidates.push(resolved);
        }
    }
    candidates.extend(find_https_urls_in_text(html));
    pick_media_url(&candidates, page_url)
}

pub struct BunkrProvider {
    client: Client,
}

impl BunkrProvider {
    pub fn new() -> Self {
        Self {
            client: hoster_client(),
        }
    }

    async fn fetch_page(&self, page_url: &str) -> Result<String, String> {
        let response = self
            .client
            .get(page_url)
            .header(USER_AGENT, HOSTER_USER_AGENT)
            .send()
            .await
            .map_err(|error| format!("No se pudo conectar con Bunkr: {}", error.without_url()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("Bunkr respondió HTTP {}.", status.as_u16()));
        }
        response.text().await.map_err(|error| {
            format!(
                "No se pudo leer la página de Bunkr: {}",
                error.without_url()
            )
        })
    }

    async fn resolve_item(&self, page_url: &str) -> Result<(String, String), String> {
        let html = self.fetch_page(page_url).await?;
        let direct = parse_bunkr_file_html(&html, page_url)
            .ok_or_else(|| "No se encontró el enlace de descarga de Bunkr.".to_string())?;
        if !validate_extracted_https_url(&direct) {
            return Err("Bunkr devolvió un enlace de descarga no HTTPS.".to_string());
        }
        let slug = Url::parse(page_url)
            .ok()
            .and_then(|parsed| {
                let segments: Vec<String> = parsed
                    .path_segments()?
                    .filter(|segment| !segment.is_empty())
                    .map(str::to_string)
                    .collect();
                segments.get(1).cloned()
            })
            .unwrap_or_else(|| "archivo".to_string());
        let fallback = format!("bunkr_{}", sanitize_component(&slug, "archivo"));
        let raw_name = extract_download_filename_from_html(&html);
        let file_name = match raw_name {
            Some(raw) if !raw.trim().is_empty() => sanitize_download_filename(&raw, &fallback),
            _ => filename_from_url(&direct, &fallback),
        };
        Ok((direct, file_name))
    }
}

impl Default for BunkrProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlatformProvider for BunkrProvider {
    fn name(&self) -> &'static str {
        "Bunkr"
    }

    fn can_handle(&self, url: &str) -> bool {
        parse_bunkr_url(url).is_some()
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
        let target = parse_bunkr_url(url)
            .ok_or_else(|| "La URL no corresponde a un álbum o archivo de Bunkr.".to_string())?;
        match target {
            BunkrTarget::File { slug, page_url } => {
                let (direct, file_name) = self.resolve_item(&page_url).await?;
                let title = stem_of(&file_name);
                Ok(vec![build_host_task(
                    "Bunkr",
                    direct,
                    title.clone(),
                    file_name,
                    Path::new(dest_dir),
                    with_user_agent(&[("Referer", page_url.as_str())]),
                    format!("bunkr-{slug}"),
                    title,
                    1,
                    1,
                    now_unix_secs(),
                )])
            }
            BunkrTarget::Album { slug, page_url } => {
                let html = self.fetch_page(&page_url).await?;
                let item_urls = parse_bunkr_album_html(&html, &page_url);
                if item_urls.is_empty() {
                    return Err("No se encontraron archivos en el álbum de Bunkr.".to_string());
                }
                let album_title = html_title(&html).unwrap_or_else(|| format!("Bunkr {slug}"));
                let mut resolved = Vec::new();
                let mut last_error = None;
                for item_url in item_urls.into_iter().take(BUNKR_MAX_ITEMS) {
                    match self.resolve_item(&item_url).await {
                        Ok((direct, file_name)) => {
                            resolved.push((item_url, direct, file_name));
                        }
                        Err(error) => last_error = Some(error),
                    }
                }
                if resolved.is_empty() {
                    return Err(last_error.unwrap_or_else(|| {
                        "No se pudieron resolver los archivos del álbum de Bunkr.".to_string()
                    }));
                }
                let total = resolved.len();
                let created_at = now_unix_secs();
                let mut used_names = HashSet::new();
                let mut tasks = Vec::with_capacity(total);
                for (index, (item_page, direct, raw_name)) in resolved.into_iter().enumerate() {
                    let file_name = unique_file_name(
                        &raw_name,
                        &mut used_names,
                        &format!("bunkr_{}", index + 1),
                    );
                    tasks.push(build_host_task(
                        "Bunkr",
                        direct,
                        stem_of(&file_name),
                        file_name,
                        Path::new(dest_dir),
                        with_user_agent(&[("Referer", item_page.as_str())]),
                        format!("bunkr-album-{slug}"),
                        album_title.clone(),
                        (index + 1) as u32,
                        total as u32,
                        created_at,
                    ));
                }
                Ok(tasks)
            }
        }
    }
}

/* ------------------------------ Krakenfiles ----------------------------- */

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KrakenfilesTarget {
    pub id: String,
    pub page_url: String,
}

fn parse_krakenfiles_url(url: &str) -> Option<KrakenfilesTarget> {
    let parsed = Url::parse(url.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !host_matches(&host, &["krakenfiles.com"]) {
        return None;
    }
    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.first().copied() != Some("view") || segments.get(2).copied() != Some("file.html") {
        return None;
    }
    let id = segments.get(1).copied()?;
    if !valid_id(id) {
        return None;
    }
    Some(KrakenfilesTarget {
        id: id.to_string(),
        page_url: format!("https://krakenfiles.com/view/{id}/file.html"),
    })
}

fn extract_named_scalar(html: &str, key: &str) -> Option<String> {
    let key_lower = key.to_ascii_lowercase();
    for tag in html_tags(html) {
        let name = extract_html_attr(tag, "name")
            .or_else(|| extract_html_attr(tag, "id"))
            .map(|value| value.to_ascii_lowercase());
        if name.as_deref() == Some(key_lower.as_str()) {
            if let Some(value) = extract_html_attr(tag, "value") {
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0usize;
    while let Some(relative) = lower[cursor..].find(&key_lower) {
        let index = cursor + relative;
        let before_ok = index == 0
            || (!lower.as_bytes()[index - 1].is_ascii_alphanumeric()
                && lower.as_bytes()[index - 1] != b'_');
        let after_index = index + key_lower.len();
        let after_ok = after_index >= lower.len()
            || (!lower.as_bytes()[after_index].is_ascii_alphanumeric()
                && lower.as_bytes()[after_index] != b'_');
        if before_ok && after_ok {
            let rest = &html[after_index..];
            let trimmed = rest.trim_start();
            if let Some(after_sep) = trimmed
                .strip_prefix('=')
                .or_else(|| trimmed.strip_prefix(':'))
            {
                let value_part = after_sep.trim_start();
                if let Some(first) = value_part.chars().next() {
                    if first == '"' || first == '\'' {
                        let remainder = &value_part[1..];
                        if let Some(end) = remainder.find(first) {
                            let value = html_unescape(&remainder[..end]);
                            if !value.trim().is_empty() {
                                return Some(value.trim().to_string());
                            }
                        }
                    } else {
                        let end = value_part
                            .find(|ch: char| {
                                ch.is_whitespace() || matches!(ch, ';' | ',' | '}' | ')')
                            })
                            .unwrap_or(value_part.len());
                        let value = html_unescape(&value_part[..end]);
                        if !value.trim().is_empty() {
                            return Some(value.trim().to_string());
                        }
                    }
                }
            }
        }
        cursor = index + key_lower.len();
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KrakenfilesPage {
    pub token: String,
    pub hash: Option<String>,
    pub file_name: Option<String>,
}

/// Extrae token, hash y nombre de archivo del HTML de Krakenfiles.
pub fn parse_krakenfiles_page(html: &str) -> Option<KrakenfilesPage> {
    let token = extract_named_scalar(html, "token")?;
    let hash = extract_named_scalar(html, "hash");
    let file_name = extract_download_filename_from_html(html).or_else(|| {
        html_title(html).and_then(|raw| {
            let candidate = raw.split(" - ").next().unwrap_or(&raw).trim().to_string();
            if candidate.contains('.') && !candidate.starts_with('.') {
                Some(candidate)
            } else {
                None
            }
        })
    });
    Some(KrakenfilesPage {
        token,
        hash,
        file_name,
    })
}

/// Extrae la URL directa del JSON de descarga de Krakenfiles.
pub fn parse_krakenfiles_download_json(json: &str) -> Option<String> {
    let value: Value = serde_json::from_str(json).ok()?;
    let status = value.get("status").and_then(Value::as_str)?.trim();
    if !status.eq_ignore_ascii_case("ok") {
        return None;
    }
    let url = value.get("url").and_then(Value::as_str)?.trim();
    validate_extracted_https_url(url).then(|| url.to_string())
}

fn append_multipart_field(body: &mut String, boundary: &str, name: &str, value: &str) {
    body.push_str(&format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
    ));
}

pub struct KrakenfilesProvider {
    client: Client,
}

impl KrakenfilesProvider {
    pub fn new() -> Self {
        Self {
            client: hoster_client(),
        }
    }
}

impl Default for KrakenfilesProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlatformProvider for KrakenfilesProvider {
    fn name(&self) -> &'static str {
        "Krakenfiles"
    }

    fn can_handle(&self, url: &str) -> bool {
        parse_krakenfiles_url(url).is_some()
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
        let target = parse_krakenfiles_url(url)
            .ok_or_else(|| "La URL no corresponde a un archivo de Krakenfiles.".to_string())?;
        let response = self
            .client
            .get(&target.page_url)
            .header(USER_AGENT, HOSTER_USER_AGENT)
            .send()
            .await
            .map_err(|error| {
                format!(
                    "No se pudo conectar con Krakenfiles: {}",
                    error.without_url()
                )
            })?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("Krakenfiles respondió HTTP {}.", status.as_u16()));
        }
        let html = response.text().await.map_err(|error| {
            format!(
                "No se pudo leer la página de Krakenfiles: {}",
                error.without_url()
            )
        })?;
        let page = parse_krakenfiles_page(&html).ok_or_else(|| {
            "No se encontraron los tokens de descarga de Krakenfiles.".to_string()
        })?;
        let boundary = format!("----MediaGlass{}", Uuid::new_v4().simple());
        let mut body = String::new();
        append_multipart_field(&mut body, &boundary, "token", &page.token);
        if let Some(hash) = page
            .hash
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            append_multipart_field(&mut body, &boundary, "hash", hash);
        }
        body.push_str(&format!("--{boundary}--\r\n"));
        let download_response = self
            .client
            .post(format!("https://krakenfiles.com/download/{}", target.id))
            .header(USER_AGENT, HOSTER_USER_AGENT)
            .header("Referer", target.page_url.as_str())
            .header(
                CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body)
            .send()
            .await
            .map_err(|error| {
                format!(
                    "No se pudo conectar con Krakenfiles: {}",
                    error.without_url()
                )
            })?;
        let status = download_response.status();
        if !status.is_success() {
            return Err(format!("Krakenfiles respondió HTTP {}.", status.as_u16()));
        }
        let json = download_response.text().await.map_err(|error| {
            format!(
                "No se pudo leer la respuesta de Krakenfiles: {}",
                error.without_url()
            )
        })?;
        let direct = parse_krakenfiles_download_json(&json)
            .ok_or_else(|| "Krakenfiles no devolvió un enlace de descarga válido.".to_string())?;
        let fallback = format!("krakenfiles_{}", target.id);
        let raw_name = page.file_name.unwrap_or_default();
        let file_name = if raw_name.trim().is_empty() {
            filename_from_url(&direct, &fallback)
        } else {
            sanitize_download_filename(&raw_name, &fallback)
        };
        let title = stem_of(&file_name);
        Ok(vec![build_host_task(
            "Krakenfiles",
            direct,
            title.clone(),
            file_name,
            Path::new(dest_dir),
            with_user_agent(&[("Referer", target.page_url.as_str())]),
            format!("krakenfiles-{}", target.id),
            title,
            1,
            1,
            now_unix_secs(),
        )])
    }
}

/* ---------------------------------- Qiwi --------------------------------- */

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QiwiTarget {
    pub id: String,
    pub page_url: String,
}

fn parse_qiwi_url(url: &str) -> Option<QiwiTarget> {
    let parsed = Url::parse(url.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !host_matches(&host, &["qiwi.gg"]) {
        return None;
    }
    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.first().copied() != Some("file") {
        return None;
    }
    let id = segments.get(1).copied()?;
    if !valid_id(id) {
        return None;
    }
    Some(QiwiTarget {
        id: id.to_string(),
        page_url: format!("https://qiwi.gg/file/{id}"),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QiwiPage {
    pub direct_url: String,
    pub file_name: Option<String>,
}

/// Extrae el enlace CDN y el nombre desde el HTML/API pública de Qiwi.
pub fn parse_qiwi_page(html: &str, page_url: &str) -> Option<QiwiPage> {
    let page_without_query = page_url.split(['?', '#']).next().unwrap_or(page_url);
    let mut candidates =
        extract_attribute_values(html, &["href", "src", "data-src", "data-url", "data-href"]);
    candidates.extend(find_https_urls_in_text(html));
    let mut valid: Vec<String> = candidates
        .into_iter()
        .filter(|candidate| validate_extracted_https_url(candidate))
        .filter(|candidate| {
            candidate.split(['?', '#']).next().unwrap_or(candidate) != page_without_query
        })
        .filter(|candidate| {
            Url::parse(candidate)
                .ok()
                .and_then(|parsed| parsed.host_str().map(str::to_ascii_lowercase))
                .is_some_and(|host| host_matches(&host, &["spyderrock.com", "qiwi.gg"]))
        })
        .collect();
    valid.sort_by_key(|candidate| {
        let host_is_qiwi = Url::parse(candidate)
            .ok()
            .and_then(|parsed| parsed.host_str().map(str::to_ascii_lowercase))
            .is_some_and(|host| host_matches(&host, &["qiwi.gg"]));
        let media_rank = if is_probable_media_url(candidate) {
            0
        } else {
            1
        };
        let host_rank = if host_is_qiwi { 1 } else { 0 };
        (media_rank, host_rank)
    });
    let direct_url = valid.into_iter().next()?;
    Some(QiwiPage {
        direct_url,
        file_name: extract_download_filename_from_html(html),
    })
}

pub struct QiwiProvider {
    client: Client,
}

impl QiwiProvider {
    pub fn new() -> Self {
        Self {
            client: hoster_client(),
        }
    }
}

impl Default for QiwiProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlatformProvider for QiwiProvider {
    fn name(&self) -> &'static str {
        "Qiwi"
    }

    fn can_handle(&self, url: &str) -> bool {
        parse_qiwi_url(url).is_some()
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
        let target = parse_qiwi_url(url)
            .ok_or_else(|| "La URL no corresponde a un archivo de Qiwi.".to_string())?;
        let response = self
            .client
            .get(&target.page_url)
            .header(USER_AGENT, HOSTER_USER_AGENT)
            .send()
            .await
            .map_err(|error| format!("No se pudo conectar con Qiwi: {}", error.without_url()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("Qiwi respondió HTTP {}.", status.as_u16()));
        }
        let html = response.text().await.map_err(|error| {
            format!("No se pudo leer la página de Qiwi: {}", error.without_url())
        })?;
        let page = parse_qiwi_page(&html, &target.page_url)
            .ok_or_else(|| "No se encontró el enlace de descarga de Qiwi.".to_string())?;
        let fallback = format!("qiwi_{}", target.id);
        let raw_name = page.file_name.unwrap_or_default();
        let file_name = if raw_name.trim().is_empty() {
            filename_from_url(&page.direct_url, &fallback)
        } else {
            sanitize_download_filename(&raw_name, &fallback)
        };
        let title = stem_of(&file_name);
        Ok(vec![build_host_task(
            "Qiwi",
            page.direct_url,
            title.clone(),
            file_name,
            Path::new(dest_dir),
            with_user_agent(&[("Referer", target.page_url.as_str())]),
            format!("qiwi-{}", target.id),
            title,
            1,
            1,
            now_unix_secs(),
        )])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_all_hoster_urls() {
        let mediafire = MediaFireProvider::new();
        assert!(mediafire.can_handle("https://www.mediafire.com/file/abc123/archivo.zip/file"));
        assert!(mediafire.can_handle("https://www.mediafire.com/file_premium/xyz789/foto.jpg/file"));
        assert!(!mediafire.can_handle("https://www.mediafire.com/"));

        let pixeldrain = PixeldrainProvider::new();
        assert!(pixeldrain.can_handle("https://pixeldrain.com/u/Abc123"));
        assert!(pixeldrain.can_handle("https://pixeldrain.com/l/Lista_01"));
        assert!(!pixeldrain.can_handle("https://pixeldrain.com/api/file/Abc123"));

        let gofile = GofileProvider::new();
        assert!(gofile.can_handle("https://gofile.io/d/AbC123"));
        assert!(!gofile.can_handle("https://gofile.io/"));

        let gdrive = GDriveProvider::new();
        assert!(gdrive.can_handle("https://drive.google.com/file/d/1AbC_dEf-123/view?usp=sharing"));
        assert!(gdrive.can_handle("https://drive.google.com/open?id=1AbC_dEf-123"));
        assert!(!gdrive.can_handle("https://drive.google.com/drive/folders/abc"));

        let dropbox = DropboxProvider::new();
        assert!(dropbox.can_handle("https://www.dropbox.com/s/abc123/archivo.zip?dl=0"));
        assert!(dropbox
            .can_handle("https://www.dropbox.com/scl/fi/xyz789/carpeta/foto.jpg?rlkey=key&dl=0"));
        assert!(!dropbox.can_handle("https://www.dropbox.com/home"));
    }

    #[test]
    fn extracts_mediafire_download_button_and_file_name() {
        let html = r#"
            <html><body>
              <div class="filename">Archivo Real 2026.zip</div>
              <a class="input popsok" id="downloadButton"
                 href="https://download123.mediafire.com/abc/Archivo%20Real%202026.zip?token=1&amp;x=2" rel="nofollow">Descargar</a>
            </body></html>
        "#;
        let url = parse_mediafire_download_url(html).expect("enlace directo");
        assert_eq!(
            url,
            "https://download123.mediafire.com/abc/Archivo%20Real%202026.zip?token=1&x=2"
        );
        assert_eq!(
            parse_mediafire_file_name(html, &url, "abc"),
            "Archivo Real 2026.zip"
        );

        let html_href_first = r#"<a href="https://download9.mediafire.com/f/foto.png" id="downloadButton">Descargar</a>"#;
        assert_eq!(
            parse_mediafire_download_url(html_href_first).as_deref(),
            Some("https://download9.mediafire.com/f/foto.png")
        );
        assert_eq!(
            parse_mediafire_file_name(
                html_href_first,
                "https://download9.mediafire.com/f/foto.png",
                "key"
            ),
            "foto.png"
        );
        assert!(parse_mediafire_download_url("<html><body>sin botón</body></html>").is_none());
    }

    #[test]
    fn parses_pixeldrain_list_and_builds_direct_urls() {
        let json = r#"{
            "title": "Mi álbum",
            "files": [
                { "id": "file1", "name": "foto uno.jpg" },
                { "id": "file2", "name": "video.mp4" }
            ]
        }"#;
        let list = parse_pixeldrain_list(json).unwrap();
        assert_eq!(list.title.as_deref(), Some("Mi álbum"));
        assert_eq!(list.files.len(), 2);
        assert_eq!(list.files[0].id, "file1");
        assert_eq!(list.files[0].name, "foto uno.jpg");
        assert_eq!(
            pixeldrain_file_url("file1"),
            "https://pixeldrain.com/api/file/file1?download"
        );
        assert!(parse_pixeldrain_list(r#"{"files":[]}"#).is_err());
        assert!(parse_pixeldrain_list("no-json").is_err());
    }

    #[test]
    fn parses_gofile_account_and_folder_json() {
        let token =
            parse_gofile_account_token(r#"{"status":"ok","data":{"token":"guest-token-123"}}"#)
                .unwrap();
        assert_eq!(token, "guest-token-123");
        assert!(parse_gofile_account_token(r#"{"status":"error"}"#).is_err());

        let json = r#"{
            "status": "ok",
            "data": {
                "id": "folder1",
                "name": "Carpeta de prueba",
                "type": "folder",
                "children": {
                    "fileA": {
                        "id": "fileA",
                        "name": "documento.pdf",
                        "type": "file",
                        "link": "https://store.gofile.io/download/web/fileA/documento.pdf"
                    },
                    "sub": {
                        "id": "sub",
                        "name": "Subcarpeta",
                        "type": "folder",
                        "children": {
                            "fileB": {
                                "id": "fileB",
                                "name": "foto.png",
                                "type": "file",
                                "link": "https://store.gofile.io/download/web/fileB/foto.png"
                            }
                        }
                    }
                }
            }
        }"#;
        let folder = parse_gofile_contents(json).unwrap();
        assert_eq!(folder.name.as_deref(), Some("Carpeta de prueba"));
        assert_eq!(folder.files.len(), 2);
        let names: Vec<&str> = folder.files.iter().map(|file| file.name.as_str()).collect();
        assert!(names.contains(&"documento.pdf"));
        assert!(names.contains(&"foto.png"));
        assert_eq!(
            gofile_direct_url(&folder.files[0]),
            folder.files[0].link.clone().unwrap()
        );
        assert!(parse_gofile_contents(r#"{"status":"ok","data":{"children":{}}}"#).is_err());
    }

    #[test]
    fn transforms_gdrive_and_parses_content_disposition() {
        let id = parse_gdrive_id("https://drive.google.com/file/d/1AbC_dEf-123/view?usp=sharing")
            .unwrap();
        assert_eq!(id, "1AbC_dEf-123");
        assert_eq!(
            gdrive_download_url(&id),
            "https://drive.usercontent.google.com/download?id=1AbC_dEf-123&export=download&confirm=t"
        );
        assert_eq!(
            parse_gdrive_id("https://drive.google.com/open?id=1AbC_dEf-123").as_deref(),
            Some("1AbC_dEf-123")
        );

        assert_eq!(
            content_disposition_filename("attachment; filename=\"informe final.pdf\"").as_deref(),
            Some("informe final.pdf")
        );
        assert_eq!(
            content_disposition_filename(
                "attachment; filename=\"fallback.zip\"; filename*=UTF-8''archivo%20real%20%E2%9C%93.zip"
            )
            .as_deref(),
            Some("archivo real ✓.zip")
        );
        assert_eq!(content_disposition_filename("inline"), None);
    }

    #[test]
    fn transforms_dropbox_urls_with_dl_one() {
        let target =
            parse_dropbox_url("https://www.dropbox.com/s/abc123/archivo.zip?dl=0&st=token")
                .unwrap();
        assert_eq!(target.id, "abc123");
        assert_eq!(target.file_name, "archivo.zip");
        assert!(target.direct_url.contains("dl=1"));
        assert!(!target.direct_url.contains("dl=0"));
        assert!(target.direct_url.contains("st=token"));

        let scl = parse_dropbox_url(
            "https://www.dropbox.com/scl/fi/xyz789/carpeta/foto%20final.jpg?rlkey=key123&dl=0",
        )
        .unwrap();
        assert_eq!(scl.id, "xyz789");
        assert_eq!(scl.file_name, "foto final.jpg");
        assert!(scl.direct_url.contains("rlkey=key123"));
        assert!(scl.direct_url.contains("dl=1"));
        assert!(!scl.direct_url.contains("dl=0"));

        let without_dl = parse_dropbox_url("https://www.dropbox.com/s/abc123/video.mp4").unwrap();
        assert!(without_dl.direct_url.contains("dl=1"));
    }

    #[test]
    fn rejects_non_https_and_foreign_hosts_in_mediafire_and_gofile() {
        assert!(is_direct_download_href(
            "https://download123.mediafire.com/abc/file.zip?token=1"
        ));
        assert!(is_direct_download_href(
            "https://mediafire.com/download/abc"
        ));
        for href in [
            "http://download123.mediafire.com/abc/file.zip",
            "https://download123.mediafire.com.evil.example/file.zip",
            "https://evil.example/download123.mediafire.com/file.zip",
            "https://notmediafire.com/file.zip",
            "javascript:alert(1)",
            "file:///C:/Windows/win.ini",
        ] {
            assert!(!is_direct_download_href(href), "no debería aceptar: {href}");
        }
        let html =
            r#"<a id="downloadButton" href="https://evil.example/archivo.exe">Descargar</a>"#;
        assert!(parse_mediafire_download_url(html).is_none());

        assert!(is_trusted_gofile_link(
            "https://store.gofile.io/download/web/file/foto.png"
        ));
        assert!(is_trusted_gofile_link("https://gofile.io/d/abc123"));
        for link in [
            "http://store.gofile.io/download/web/file/foto.png",
            "https://store.gofile.io.evil.example/download/web/file/foto.png",
            "https://evil.example/gofile.io/foto.png",
            "https://evilgofile.io/foto.png",
            "javascript:alert(1)",
        ] {
            assert!(!is_trusted_gofile_link(link), "no debería aceptar: {link}");
        }

        let json = r#"{
            "status": "ok",
            "data": {
                "name": "Carpeta mixta",
                "children": {
                    "foreign": { "id": "f1", "name": "payload.exe", "type": "file", "link": "https://evil.example/payload.exe" },
                    "insecure": { "id": "f2", "name": "foto.png", "type": "file", "link": "http://store.gofile.io/download/web/f2/foto.png" },
                    "ok": { "id": "f3", "name": "video.mp4", "type": "file", "link": "https://store.gofile.io/download/web/f3/video.mp4" }
                }
            }
        }"#;
        let folder = parse_gofile_contents(json).unwrap();
        let foreign = folder.files.iter().find(|file| file.id == "f1").unwrap();
        let insecure = folder.files.iter().find(|file| file.id == "f2").unwrap();
        let trusted = folder.files.iter().find(|file| file.id == "f3").unwrap();
        assert_eq!(foreign.link, None);
        assert_eq!(insecure.link, None);
        assert_eq!(
            gofile_direct_url(foreign),
            "https://store.gofile.io/download/f1/payload.exe"
        );
        assert_eq!(
            gofile_direct_url(insecure),
            "https://store.gofile.io/download/f2/foto.png"
        );
        assert_eq!(
            gofile_direct_url(trusted),
            "https://store.gofile.io/download/web/f3/video.mp4"
        );
    }

    #[test]
    fn caps_gofile_folder_depth() {
        let levels = 40;
        let mut json = String::from(
            r#"{"status":"ok","data":{"name":"Raíz","type":"folder","children":{"shallow":{"id":"s1","name":"ok.txt","type":"file","link":"https://store.gofile.io/download/web/s1/ok.txt"},"deep":"#,
        );
        for level in 0..levels {
            json.push_str(&format!(
                r#"{{"id":"deep{level}","name":"deep","type":"folder","children":{{"next":"#
            ));
        }
        json.push_str(
            r#"{"id":"leaf","name":"leaf.txt","type":"file","link":"https://store.gofile.io/download/web/leaf/leaf.txt"}"#,
        );
        for _ in 0..levels {
            json.push_str("}}");
        }
        json.push_str("}}}");
        let folder = parse_gofile_contents(&json).unwrap();
        assert_eq!(folder.files.len(), 1);
        assert_eq!(folder.files[0].name, "ok.txt");
    }

    #[test]
    fn test_parses_mediafire_folder_and_new_hoster_urls() {
        let folder =
            parse_mediafire_url("https://www.mediafire.com/folder/abcFolder123/Mi_Carpeta")
                .expect("carpeta MediaFire");
        assert_eq!(folder.key, "abcFolder123");
        assert!(folder.is_folder);
        let file = parse_mediafire_url("https://www.mediafire.com/file/abc123/archivo.zip/file")
            .expect("archivo MediaFire");
        assert!(!file.is_folder);
        assert!(MediaFireProvider::new()
            .can_handle("https://www.mediafire.com/folder/abcFolder123/Mi_Carpeta"));

        let buzzheavier = BuzzheavierProvider::new();
        assert!(buzzheavier.can_handle("https://buzzheavier.com/abc123"));
        assert!(buzzheavier.can_handle("https://bzzhr.co/def456"));
        assert!(!buzzheavier.can_handle("http://buzzheavier.com/abc123"));
        assert!(!buzzheavier.can_handle("https://buzzheavier.com/"));

        let bunkr = BunkrProvider::new();
        for url in [
            "https://bunkr.cr/a/albumSlug",
            "https://bunkr.si/a/albumSlug",
            "https://bunkr.sk/f/fileSlug",
            "https://bunkr.ph/v/fileSlug",
            "https://bunkr.black/i/fileSlug",
            "https://bunkr.ac/d/fileSlug",
            "https://bunkr.red/f/fileSlug",
            "https://bunkr.site/f/fileSlug",
        ] {
            assert!(bunkr.can_handle(url), "debería aceptar Bunkr: {url}");
        }
        assert!(matches!(
            parse_bunkr_url("https://bunkr.cr/a/albumSlug"),
            Some(BunkrTarget::Album { .. })
        ));
        assert!(matches!(
            parse_bunkr_url("https://bunkr.cr/v/fileSlug"),
            Some(BunkrTarget::File { .. })
        ));
        assert!(!bunkr.can_handle("https://bunkr.cr.evil.example/a/albumSlug"));
        assert!(!bunkr.can_handle("http://bunkr.cr/a/albumSlug"));

        let kraken = KrakenfilesProvider::new();
        assert!(kraken.can_handle("https://krakenfiles.com/view/abc123/file.html"));
        assert!(!kraken.can_handle("https://krakenfiles.com/view/abc123"));

        let qiwi = QiwiProvider::new();
        assert!(qiwi.can_handle("https://qiwi.gg/file/xyz789"));
        assert!(!qiwi.can_handle("https://qiwi.gg/"));
        assert!(!qiwi.can_handle("https://qiwi.gg.evil.example/file/xyz789"));
    }

    #[test]
    fn test_rejects_non_https_and_ssrf_extracted_urls() {
        for valid in [
            "https://cdn.example.com/file.zip",
            "https://download123.mediafire.com/abc/file.zip?token=1",
            "https://spyderrock.com/abc/video.mp4",
        ] {
            assert!(
                validate_extracted_https_url(valid),
                "debería aceptar: {valid}"
            );
        }
        for blocked in [
            "http://cdn.example.com/file.zip",
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "https://127.0.0.1/file.zip",
            "https://10.0.0.5/file.zip",
            "https://172.16.0.5/file.zip",
            "https://192.168.1.5/file.zip",
            "https://169.254.169.254/latest/meta-data",
            "https://localhost/file.zip",
            "https://sub.localhost/file.zip",
            "https://[::1]/file.zip",
            "https://0.0.0.0/file.zip",
            "ftp://cdn.example.com/file.zip",
        ] {
            assert!(
                !validate_extracted_https_url(blocked),
                "debería rechazar: {blocked}"
            );
        }
        assert!(!validate_extracted_https_url(
            "https://[::ffff:127.0.0.1]/file.zip"
        ));
    }

    #[test]
    fn test_extracts_download_urls_from_mock_html_and_json_fixtures() {
        // MediaFire folder JSON + HTML de un archivo de la carpeta.
        let folder_json = r#"{
            "response": {
                "result": "Success",
                "folder_content": {
                    "more_chunks": "yes",
                    "files": [
                        {
                            "quickkey": "abc123",
                            "filename": "archivo.zip",
                            "size": "4096",
                            "links": {
                                "normal_download": "https://www.mediafire.com/file/abc123/archivo.zip/file"
                            }
                        },
                        {
                            "quickkey": "badhttp",
                            "filename": "inseguro.zip",
                            "links": { "normal_download": "http://www.mediafire.com/file/badhttp/inseguro.zip/file" }
                        }
                    ],
                    "folders": [
                        { "folderkey": "subFolder1", "name": "Subcarpeta" }
                    ]
                }
            }
        }"#;
        let folder_page = parse_mediafire_folder_page(folder_json).unwrap();
        assert_eq!(folder_page.files.len(), 1);
        assert_eq!(folder_page.files[0].key, "abc123");
        assert_eq!(folder_page.files[0].name, "archivo.zip");
        assert_eq!(folder_page.files[0].size, Some(4096));
        assert_eq!(
            folder_page.files[0].page_url,
            "https://www.mediafire.com/file/abc123/archivo.zip/file"
        );
        assert_eq!(folder_page.folders.len(), 1);
        assert_eq!(folder_page.folders[0].key, "subFolder1");
        assert!(folder_page.more_chunks);
        assert_eq!(
            mediafire_folder_api_url("abc123", 2),
            "https://www.mediafire.com/api/1.5/folder/get_content.php?content_type=files&folder_key=abc123&response_format=json&chunk=2"
        );
        let mediafire_html = r#"<div class="filename">archivo.zip</div><a id="downloadButton" href="https://download123.mediafire.com/abc/archivo.zip">Descargar</a>"#;
        assert_eq!(
            parse_mediafire_download_url(mediafire_html).as_deref(),
            Some("https://download123.mediafire.com/abc/archivo.zip")
        );
        assert_eq!(
            parse_mediafire_file_name(
                mediafire_html,
                "https://download123.mediafire.com/abc/archivo.zip",
                "abc123"
            ),
            "archivo.zip"
        );

        // Buzzheavier: header HX-Redirect y fallback HTML.
        assert_eq!(
            parse_buzzheavier_download_url(Some("https://buzzheavier.com/dl/archivo.zip"), "")
                .as_deref(),
            Some("https://buzzheavier.com/dl/archivo.zip")
        );
        assert_eq!(
            parse_buzzheavier_download_url(
                None,
                r#"<a href="https://cdn.buzzheavier.com/id/archivo.zip">Download</a>"#
            )
            .as_deref(),
            Some("https://cdn.buzzheavier.com/id/archivo.zip")
        );
        assert!(
            parse_buzzheavier_download_url(Some("http://buzzheavier.com/dl/archivo.zip"), "")
                .is_none()
        );

        // Bunkr: álbum y archivo individual.
        let album_html = r#"
            <a href="/f/itemOne">Uno</a>
            <a href="https://bunkr.si/f/itemTwo">Dos</a>
            <a href="/f/itemOne">Duplicado</a>
            <a href="/f/..">Travieso</a>
        "#;
        let album_items = parse_bunkr_album_html(album_html, "https://bunkr.cr/a/albumSlug");
        assert_eq!(
            album_items,
            vec![
                "https://bunkr.cr/f/itemOne".to_string(),
                "https://bunkr.si/f/itemTwo".to_string()
            ]
        );
        let bunkr_file_html = r#"
            <html><head><title>video.mp4 - Bunkr</title></head>
            <body><video><source src="https://cdn.bunkr.cr/itemOne/video.mp4"></video></body></html>
        "#;
        assert_eq!(
            parse_bunkr_file_html(bunkr_file_html, "https://bunkr.cr/f/itemOne").as_deref(),
            Some("https://cdn.bunkr.cr/itemOne/video.mp4")
        );

        // Krakenfiles: HTML con token/hash y JSON de descarga.
        let kraken_html = r##"
            <html><head><title>archivo.zip - KrakenFiles</title></head>
            <body>
              <input type="hidden" name="token" value="tok123">
              <input type="hidden" name="hash" value="hash456">
              <a download="archivo.zip" href="#">Descargar</a>
            </body></html>
        "##;
        let kraken_page = parse_krakenfiles_page(kraken_html).unwrap();
        assert_eq!(kraken_page.token, "tok123");
        assert_eq!(kraken_page.hash.as_deref(), Some("hash456"));
        assert_eq!(kraken_page.file_name.as_deref(), Some("archivo.zip"));
        assert_eq!(
            parse_krakenfiles_download_json(
                r#"{"status":"ok","url":"https://cdn.krakenfiles.com/abc/archivo.zip"}"#
            )
            .as_deref(),
            Some("https://cdn.krakenfiles.com/abc/archivo.zip")
        );
        assert!(parse_krakenfiles_download_json(
            r#"{"status":"error","url":"https://cdn.krakenfiles.com/abc/archivo.zip"}"#
        )
        .is_none());
        assert!(parse_krakenfiles_download_json(
            r#"{"status":"ok","url":"http://cdn.krakenfiles.com/abc/archivo.zip"}"#
        )
        .is_none());

        // Qiwi: HTML con enlace CDN en spyderrock.
        let qiwi_html = r#"
            <html><body>
              <a download="video.mp4" href="https://spyderrock.com/abcd/video.mp4?token=1">Descargar</a>
              <a href="https://qiwi.gg/file/xyz789">Volver</a>
            </body></html>
        "#;
        let qiwi_page = parse_qiwi_page(qiwi_html, "https://qiwi.gg/file/xyz789").unwrap();
        assert_eq!(
            qiwi_page.direct_url,
            "https://spyderrock.com/abcd/video.mp4?token=1"
        );
        assert_eq!(qiwi_page.file_name.as_deref(), Some("video.mp4"));
        assert!(parse_qiwi_page(
            r#"<a href="http://spyderrock.com/abcd/video.mp4">Descargar</a>"#,
            "https://qiwi.gg/file/xyz789"
        )
        .is_none());
        assert!(parse_qiwi_page(
            r#"<a href="https://127.0.0.1/abcd/video.mp4">Descargar</a>"#,
            "https://qiwi.gg/file/xyz789"
        )
        .is_none());
    }

    #[test]
    fn test_parses_fuckingfast_urls_and_fragment_filenames() {
        let target =
            parse_fuckingfast_url("https://fuckingfast.co/abc12345#MiJuego.part01.rar").unwrap();
        assert_eq!(target.id, "abc12345");
        assert_eq!(target.page_url, "https://fuckingfast.co/abc12345");
        assert_eq!(
            target.fragment_filename.as_deref(),
            Some("MiJuego.part01.rar")
        );
        assert!(!target.is_direct_dl);

        let direct = parse_fuckingfast_url("https://fuckingfast.net/dl/xyz123").unwrap();
        assert_eq!(direct.id, "xyz123");
        assert_eq!(direct.page_url, "https://fuckingfast.net/dl/xyz123");
        assert_eq!(direct.fragment_filename, None);
        assert!(direct.is_direct_dl);

        let unsafe_fragment =
            parse_fuckingfast_url("https://fuckingfast.co/abc12345#..%2F..%2Fevil.rar").unwrap();
        let fragment_name = unsafe_fragment.fragment_filename.unwrap();
        assert!(!fragment_name.contains(".."));
        assert!(!fragment_name.contains('/'));
        assert!(!fragment_name.contains('\\'));
        assert!(fragment_name.ends_with(".rar"));

        for url in [
            "http://fuckingfast.co/abc12345",
            "https://fuckingfast.co.evil.example/abc12345",
            "https://evilfuckingfast.co/abc12345",
            "https://fuckingfast.co/",
            "https://fuckingfast.co/dl/",
        ] {
            assert!(
                parse_fuckingfast_url(url).is_none(),
                "debería rechazar: {url}"
            );
        }

        let provider = FuckingFastProvider::new();
        assert!(provider.can_handle("https://fuckingfast.co/abc12345#MiJuego.part01.rar"));
        assert!(provider.can_handle("https://fuckingfast.net/dl/xyz123"));
        assert!(!provider.can_handle("https://fuckingfast.co.evil.example/abc12345"));
        assert!(!provider.can_handle("http://fuckingfast.co/abc12345"));
    }

    #[test]
    fn test_extracts_fuckingfast_window_open_download_url() {
        let html_double = r#"<script>window.open("https://fuckingfast.co/dl/xyz123")</script>"#;
        assert_eq!(
            parse_fuckingfast_download_url(html_double).as_deref(),
            Some("https://fuckingfast.co/dl/xyz123")
        );
        let html_single = r#"<script>window.open('https://fuckingfast.net/dl/abc456')</script>"#;
        assert_eq!(
            parse_fuckingfast_download_url(html_single).as_deref(),
            Some("https://fuckingfast.net/dl/abc456")
        );
        let html_fallback = r#"<a href="https://fuckingfast.co/dl/fallback789">Descargar</a>"#;
        assert_eq!(
            parse_fuckingfast_download_url(html_fallback).as_deref(),
            Some("https://fuckingfast.co/dl/fallback789")
        );
        let html_window_priority = r#"
            <a href="https://fuckingfast.co/dl/fallback111">Descargar</a>
            <script>window.open("https://fuckingfast.co/dl/window222")</script>
        "#;
        assert_eq!(
            parse_fuckingfast_download_url(html_window_priority).as_deref(),
            Some("https://fuckingfast.co/dl/window222")
        );

        for blocked in [
            r#"<script>window.open("http://fuckingfast.co/dl/xyz123")</script>"#,
            r#"<script>window.open("https://127.0.0.1/dl/xyz123")</script>"#,
            r#"<script>window.open("https://localhost/dl/xyz123")</script>"#,
            r#"<a href="http://fuckingfast.co/dl/xyz123">Descargar</a>"#,
            r#"<a href="https://169.254.169.254/dl/xyz123">Descargar</a>"#,
        ] {
            assert!(
                parse_fuckingfast_download_url(blocked).is_none(),
                "debería rechazar: {blocked}"
            );
        }
    }

    #[test]
    fn test_fuckingfast_headers_include_browser_navigation_set() {
        let headers = fuckingfast_request_headers("https://fuckingfast.co/abc12345");
        assert_eq!(
            headers.get("User-Agent").map(String::as_str),
            Some(FUCKINGFAST_USER_AGENT)
        );
        assert!(headers["User-Agent"].contains("Chrome/"));
        assert_eq!(
            headers.get("Accept").map(String::as_str),
            Some(FUCKINGFAST_ACCEPT)
        );
        assert_eq!(
            headers.get("Accept-Language").map(String::as_str),
            Some("en-US,en;q=0.9")
        );
        assert_eq!(
            headers.get("Referer").map(String::as_str),
            Some("https://fuckingfast.co/")
        );
        assert_eq!(
            headers.get("Upgrade-Insecure-Requests").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            headers.get("Sec-Fetch-Dest").map(String::as_str),
            Some("document")
        );
        assert_eq!(
            headers.get("Sec-Fetch-Mode").map(String::as_str),
            Some("navigate")
        );
        assert_eq!(
            headers.get("Sec-Fetch-Site").map(String::as_str),
            Some("none")
        );
        assert_eq!(
            headers.get("Sec-Fetch-User").map(String::as_str),
            Some("?1")
        );
    }

    #[test]
    fn test_detects_cloudflare_challenge_on_fuckingfast_403() {
        assert!(is_fuckingfast_cloudflare_challenge(
            403,
            Some("challenge"),
            ""
        ));
        assert!(is_fuckingfast_cloudflare_challenge(
            403,
            None,
            "<html><title>Just a moment...</title></html>"
        ));
        assert!(is_fuckingfast_cloudflare_challenge(
            403,
            None,
            "<script src=\"/cdn-cgi/challenge-platform/scripts/jsd/main.js\"></script>"
        ));
        assert!(!is_fuckingfast_cloudflare_challenge(
            403,
            None,
            "<html><body>Forbidden</body></html>"
        ));
        assert!(!is_fuckingfast_cloudflare_challenge(
            200,
            Some("challenge"),
            "ok"
        ));
        assert!(!is_fuckingfast_cloudflare_challenge(
            404,
            None,
            "Just a moment..."
        ));
    }
}
