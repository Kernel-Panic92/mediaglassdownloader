//! Proveedores para servidores de descarga (File Hosters).
//!
//! Resuelven la URL de la página/lista a enlaces directos reanudables y
//! generan DownloadTask para el motor HTTP existente.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_DISPOSITION, COOKIE, RANGE, USER_AGENT};
use reqwest::Client;
use serde_json::Value;
use url::Url;
use uuid::Uuid;

use crate::models::{now_unix_secs, DownloadTask, TaskStatus};
use crate::providers::pixiv::sanitize_component;
use crate::providers::PlatformProvider;

const HOSTER_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 MediaGlass/0.6";
const HOSTER_TIMEOUT: Duration = Duration::from_secs(25);
const HOSTER_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const PIXELDRAIN_API: &str = "https://pixeldrain.com/api";
const GOFILE_API: &str = "https://api.gofile.io";
const GDRIVE_DOWNLOAD_BASE: &str = "https://drive.usercontent.google.com/download";

fn hoster_client() -> Client {
    Client::builder()
        .connect_timeout(HOSTER_CONNECT_TIMEOUT)
        .timeout(HOSTER_TIMEOUT)
        .redirect(reqwest::redirect::Policy::limited(10))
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
    let key = match segments.first().copied() {
        Some("file") | Some("file_premium") => segments.get(1).copied()?,
        _ => return None,
    };
    if !valid_id(key) {
        return None;
    }
    Some(MediaFireTarget {
        key: key.to_string(),
        page_url: parsed.to_string(),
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

pub struct MediaFireProvider {
    client: Client,
}

impl MediaFireProvider {
    pub fn new() -> Self {
        Self {
            client: hoster_client(),
        }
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
        let dest_dir = dest_dir.trim();
        if dest_dir.is_empty() {
            return Err(
                "Selecciona una carpeta de destino antes de agregar descargas.".to_string(),
            );
        }
        let target = parse_mediafire_url(url)
            .ok_or_else(|| "La URL no corresponde a un archivo de MediaFire.".to_string())?;
        let response = self
            .client
            .get(&target.page_url)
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
        let html = response.text().await.map_err(|error| {
            format!(
                "No se pudo leer la página de MediaFire: {}",
                error.without_url()
            )
        })?;
        let download_url = parse_mediafire_download_url(&html).ok_or_else(|| {
            "No se encontró el enlace de descarga de MediaFire en la página.".to_string()
        })?;
        let file_name = parse_mediafire_file_name(&html, &download_url, &target.key);
        let title = stem_of(&file_name);
        let created_at = now_unix_secs();
        let headers = with_user_agent(&[("Referer", target.page_url.as_str())]);
        Ok(vec![build_host_task(
            "MediaFire",
            download_url,
            title.clone(),
            file_name.clone(),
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
}
