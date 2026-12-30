//! Proveedor nativo de MEGA (archivos y carpetas públicos).
//!
//! Resuelve enlaces modernos y legacy mediante la API JSON-RPC de MEGA,
//! descifra nombres con AES-128-CBC y prepara tareas cuyo contenido binario
//! se descifra en streaming con AES-128-CTR en el motor de descargas.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use aes::cipher::{BlockDecrypt, KeyInit};
use async_trait::async_trait;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use base64::Engine;
use cbc::cipher::{block_padding::NoPadding, BlockDecryptMut, KeyIvInit};
use ctr::cipher::{StreamCipher, StreamCipherSeek};
use reqwest::header::{ACCEPT, CONTENT_TYPE, USER_AGENT};
use reqwest::Client;
use serde_json::{json, Value};
use url::Url;
use uuid::Uuid;

use crate::models::{now_unix_secs, DownloadTask, TaskStatus};
use crate::providers::hosters::validate_extracted_https_url;
use crate::providers::PlatformProvider;

const MEGA_API_BASE: &str = "https://g.api.mega.co.nz/cs";
const MEGA_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 MediaGlass/1.3";
const MEGA_TIMEOUT: Duration = Duration::from_secs(25);
const MEGA_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MEGA_MAX_FOLDER_DEPTH: usize = 64;
const MEGA_API_RETRY_DELAYS_MS: [u64; 3] = [300, 800, 1500];

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;
type Aes128Ctr = ctr::Ctr128BE<aes::Aes128>;

static MEGA_SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// Código de error localizable: URL de MEGA sin clave válida.
pub const ERROR_CODE_MEGA_KEY_REQUIRED: &str = "ERR_MEGA_KEY_REQUIRED";
/// Código de error localizable: recurso no encontrado (-9).
pub const ERROR_CODE_MEGA_NOT_FOUND: &str = "ERR_MEGA_NOT_FOUND";
/// Código de error localizable: recurso bloqueado/abuso (-16).
pub const ERROR_CODE_MEGA_BLOCKED: &str = "ERR_MEGA_BLOCKED";
/// Código de error localizable: cuota de transferencia excedida (-17 / HTTP 509).
pub const ERROR_CODE_MEGA_QUOTA: &str = "ERR_MEGA_QUOTA";
/// Código de error localizable: error genérico de la API MEGA.
pub const ERROR_CODE_MEGA_API: &str = "ERR_MEGA_API";

/// Recurso público de MEGA identificado a partir de una URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MegaTarget {
    File {
        id: String,
        key: String,
    },
    Folder {
        id: String,
        key: String,
        node_id: Option<String>,
        node_is_folder: bool,
    },
}

/// Clave AES-128 y nonce de 64 bits para AES-128-CTR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MegaCrypto {
    pub key: [u8; 16],
    pub nonce: [u8; 8],
}

impl MegaCrypto {
    /// Deriva la clave y el nonce desde la clave base64url de un enlace de archivo.
    pub fn from_file_key(raw: &str) -> Option<Self> {
        let bytes = decode_mega_base64(raw)?;
        if bytes.len() != 32 {
            return None;
        }
        let mut key = [0u8; 16];
        for (index, byte) in key.iter_mut().enumerate() {
            *byte = bytes[index] ^ bytes[index + 16];
        }
        let mut nonce = [0u8; 8];
        nonce.copy_from_slice(&bytes[16..24]);
        Some(Self { key, nonce })
    }

    pub fn key_encoded(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.key)
    }

    pub fn nonce_encoded(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.nonce)
    }

    pub fn from_stored(key_b64: &str, nonce_b64: &str) -> Option<Self> {
        let key = decode_mega_base64(key_b64)?;
        let nonce = decode_mega_base64(nonce_b64)?;
        if key.len() != 16 || nonce.len() != 8 {
            return None;
        }
        let mut key_bytes = [0u8; 16];
        key_bytes.copy_from_slice(&key);
        let mut nonce_bytes = [0u8; 8];
        nonce_bytes.copy_from_slice(&nonce);
        Some(Self {
            key: key_bytes,
            nonce: nonce_bytes,
        })
    }
}

/// Metadatos descifrados de un nodo/archivo MEGA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MegaAttributes {
    pub name: String,
}

fn decode_mega_base64(input: &str) -> Option<Vec<u8>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let unpadded = trimmed.trim_end_matches('=');
    URL_SAFE_NO_PAD
        .decode(unpadded)
        .ok()
        .or_else(|| STANDARD_NO_PAD.decode(unpadded).ok())
        .or_else(|| STANDARD.decode(trimmed).ok())
}

fn valid_mega_id(value: &str) -> bool {
    (3..=128).contains(&value.len())
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
}

fn valid_file_key(raw: &str) -> bool {
    decode_mega_base64(raw).is_some_and(|bytes| bytes.len() == 32)
}

fn valid_folder_key(raw: &str) -> bool {
    decode_mega_base64(raw).is_some_and(|bytes| bytes.len() == 16 || bytes.len() == 32)
}

fn mega_host_matches(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "mega.nz"
        || host.ends_with(".mega.nz")
        || host == "mega.co.nz"
        || host.ends_with(".mega.co.nz")
}

/// Elimina/enmascara el fragmento #<key> de una URL de MEGA para logs y errores.
pub fn redact_mega_url(url: &str) -> String {
    match url.split_once('#') {
        Some((base, _)) => format!("{base}#***"),
        None => url.to_string(),
    }
}

/// Parsea enlaces modernos y legacy de archivos/carpetas públicas de MEGA.
pub fn parse_mega_url(url: &str) -> Option<MegaTarget> {
    let parsed = Url::parse(url.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !mega_host_matches(&host) {
        return None;
    }
    let fragment = parsed.fragment().unwrap_or("");
    let path = parsed.path();

    if path == "/" || path.is_empty() {
        if let Some(rest) = fragment.strip_prefix("F!") {
            let parts: Vec<&str> = rest.split('!').collect();
            if parts.len() < 2 {
                return None;
            }
            let id = parts[0];
            let key = parts[1];
            if !valid_mega_id(id) || !valid_folder_key(key) {
                return None;
            }
            return Some(MegaTarget::Folder {
                id: id.to_string(),
                key: key.to_string(),
                node_id: None,
                node_is_folder: false,
            });
        }
        if let Some(rest) = fragment.strip_prefix('!') {
            let parts: Vec<&str> = rest.split('!').collect();
            if parts.len() < 2 {
                return None;
            }
            let id = parts[0];
            let key = parts[1];
            if !valid_mega_id(id) || !valid_file_key(key) {
                return None;
            }
            return Some(MegaTarget::File {
                id: id.to_string(),
                key: key.to_string(),
            });
        }
        return None;
    }

    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect();
    let kind = segments.first().copied()?;
    let id = segments.get(1).copied()?;
    if !valid_mega_id(id) {
        return None;
    }
    match kind {
        "file" => {
            if !valid_file_key(fragment) {
                return None;
            }
            Some(MegaTarget::File {
                id: id.to_string(),
                key: fragment.to_string(),
            })
        }
        "folder" => {
            if fragment.is_empty() {
                return None;
            }
            let (key_part, rest) = match fragment.split_once('/') {
                Some((key_part, rest)) => (key_part, Some(rest)),
                None => (fragment, None),
            };
            if !valid_folder_key(key_part) {
                return None;
            }
            let (node_id, node_is_folder) = match rest {
                None => (None, false),
                Some(rest) => {
                    let parts: Vec<&str> = rest.split('/').collect();
                    if parts.len() != 2 || !matches!(parts[0], "file" | "folder") {
                        return None;
                    }
                    if !valid_mega_id(parts[1]) {
                        return None;
                    }
                    (Some(parts[1].to_string()), parts[0] == "folder")
                }
            };
            Some(MegaTarget::Folder {
                id: id.to_string(),
                key: key_part.to_string(),
                node_id,
                node_is_folder,
            })
        }
        _ => None,
    }
}

fn looks_like_mega_content_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    if !mega_host_matches(host) {
        return false;
    }
    let fragment = parsed.fragment().unwrap_or("");
    if (parsed.path() == "/" || parsed.path().is_empty())
        && (fragment.starts_with("!") || fragment.starts_with("F!"))
    {
        return true;
    }
    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|segments| segments.filter(|segment| !segment.is_empty()).collect())
        .unwrap_or_default();
    matches!(segments.first().copied(), Some("file") | Some("folder"))
        && segments.get(1).is_some_and(|id| valid_mega_id(id))
}

fn derive_folder_key(raw: &str) -> Option<[u8; 16]> {
    let bytes = decode_mega_base64(raw)?;
    match bytes.len() {
        16 => {
            let mut key = [0u8; 16];
            key.copy_from_slice(&bytes);
            Some(key)
        }
        32 => {
            let mut key = [0u8; 16];
            for (index, byte) in key.iter_mut().enumerate() {
                *byte = bytes[index] ^ bytes[index + 16];
            }
            Some(key)
        }
        _ => None,
    }
}

/// Descifra los atributos MEGA (AES-128-CBC, IV cero, prefijo MEGA{...}).
pub fn decrypt_mega_attributes(at_base64: &str, key: &[u8; 16]) -> Option<MegaAttributes> {
    let mut buffer = decode_mega_base64(at_base64)?;
    if buffer.is_empty() || buffer.len() % 16 != 0 {
        return None;
    }
    let cipher = Aes128CbcDec::new_from_slices(key, &[0u8; 16]).ok()?;
    let decrypted = cipher.decrypt_padded_mut::<NoPadding>(&mut buffer).ok()?;
    let end = decrypted
        .iter()
        .rposition(|byte| *byte != 0)
        .map(|index| index + 1)
        .unwrap_or(0);
    let plaintext = &decrypted[..end];
    let json_bytes = plaintext.strip_prefix(b"MEGA")?;
    let value: Value = serde_json::from_slice(json_bytes).ok()?;
    let name = value.get("n").and_then(Value::as_str)?.trim().to_string();
    if name.is_empty() {
        None
    } else {
        Some(MegaAttributes { name })
    }
}

/// Extrae candidatos de clave desde entradas "handle:base64key" separadas por '/'.
fn node_key_candidates(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    let mut candidates = Vec::new();
    if !trimmed.is_empty() {
        candidates.push(trimmed.to_string());
    }
    for entry in trimmed.split('/') {
        let candidate = entry
            .split_once(':')
            .map(|(_, key)| key)
            .unwrap_or(entry)
            .trim();
        if !candidate.is_empty() && !candidates.iter().any(|existing| existing == candidate) {
            candidates.push(candidate.to_string());
        }
    }
    candidates
}

/// Descifra la clave de un nodo con AES-128-ECB usando la clave de carpeta.
///
/// Acepta el formato real de la API ("handle:base64key" y múltiples entradas
/// separadas por '/'), así como base64 plano por compatibilidad. Si el
/// descifrado produce 32 bytes (nodo archivo), aplica el XOR de mitades de
/// MEGA; si produce 16 bytes (nodo carpeta), usa la clave directa con nonce 0.
pub fn decrypt_mega_node_key(encrypted_key: &str, folder_key: &[u8; 16]) -> Option<MegaCrypto> {
    let cipher = aes::Aes128::new_from_slice(folder_key).ok()?;
    for candidate in node_key_candidates(encrypted_key) {
        let Some(bytes) = decode_mega_base64(&candidate) else {
            continue;
        };
        if bytes.len() != 16 && bytes.len() != 32 {
            continue;
        }
        let mut decrypted = Vec::with_capacity(bytes.len());
        for chunk in bytes.chunks_exact(16) {
            let mut block = aes::cipher::Block::<aes::Aes128>::clone_from_slice(chunk);
            cipher.decrypt_block(&mut block);
            decrypted.extend_from_slice(&block);
        }
        match decrypted.len() {
            16 => {
                let mut key = [0u8; 16];
                key.copy_from_slice(&decrypted);
                return Some(MegaCrypto {
                    key,
                    nonce: [0u8; 8],
                });
            }
            32 => {
                let mut key = [0u8; 16];
                for (index, byte) in key.iter_mut().enumerate() {
                    *byte = decrypted[index] ^ decrypted[index + 16];
                }
                let mut nonce = [0u8; 8];
                nonce.copy_from_slice(&decrypted[16..24]);
                return Some(MegaCrypto { key, nonce });
            }
            _ => continue,
        }
    }
    None
}

/// Flujo AES-128-CTR reanudable por offset de byte alineado a bloques de 16 bytes.
pub struct MegaCtrStream {
    cipher: Aes128Ctr,
}

impl MegaCtrStream {
    pub fn new(key: &[u8; 16], nonce: &[u8; 8]) -> Option<Self> {
        let mut iv = [0u8; 16];
        iv[..8].copy_from_slice(nonce);
        let cipher = Aes128Ctr::new_from_slices(key, &iv).ok()?;
        Some(Self { cipher })
    }

    pub fn seek_byte_offset(&mut self, offset: u64) {
        self.cipher.seek(offset);
    }

    pub fn apply_keystream(&mut self, data: &mut [u8]) {
        self.cipher.apply_keystream(data);
    }
}

/// Alinea un offset de reanudación al bloque CTR de 16 bytes inferior.
pub fn align_mega_resume_offset(offset: u64) -> u64 {
    offset & !15
}

fn mega_api_subcode(subcode: &str) -> String {
    format!("{ERROR_CODE_MEGA_API}:{subcode}")
}

fn map_mega_error(code: i64) -> String {
    match code {
        -9 => ERROR_CODE_MEGA_NOT_FOUND.to_string(),
        -16 => ERROR_CODE_MEGA_BLOCKED.to_string(),
        -17 => ERROR_CODE_MEGA_QUOTA.to_string(),
        other => format!("{ERROR_CODE_MEGA_API}:{other}"),
    }
}

fn mega_response_error_code(value: &Value) -> Option<i64> {
    if let Some(code) = value.as_i64() {
        return Some(code);
    }
    if let Some(code) = value.get("e").and_then(Value::as_i64) {
        return Some(code);
    }
    let first = value.as_array()?.first()?;
    first
        .as_i64()
        .or_else(|| first.get("e").and_then(Value::as_i64))
}

fn parse_mega_api_response(value: Value) -> Result<Value, String> {
    if let Some(code) = value.as_i64() {
        return Err(map_mega_error(code));
    }
    if let Some(code) = value.get("e").and_then(Value::as_i64) {
        return Err(map_mega_error(code));
    }
    let items = value
        .as_array()
        .ok_or_else(|| mega_api_subcode("invalid_json"))?;
    let first = items
        .first()
        .ok_or_else(|| mega_api_subcode("empty_response"))?;
    if let Some(code) = first.as_i64() {
        return Err(map_mega_error(code));
    }
    if let Some(code) = first.get("e").and_then(Value::as_i64) {
        return Err(map_mega_error(code));
    }
    Ok(first.clone())
}

fn build_file_download_payload(id: &str) -> Value {
    json!([{"a": "g", "g": 1, "ssl": 2, "p": id}])
}

fn build_folder_node_download_payload(handle: &str) -> Value {
    json!([{"a": "g", "g": 1, "ssl": 2, "n": handle}])
}

fn extract_mega_download_url(response: &Value) -> Result<String, String> {
    let raw = response
        .get("g")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .ok_or_else(|| mega_api_subcode("missing_download_url"))?;
    if !validate_extracted_https_url(raw) {
        return Err(mega_api_subcode("non_https_download_url"));
    }
    Ok(raw.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MegaFolderFile {
    pub handle: String,
    pub relative_path: String,
    pub name: String,
    pub size: Option<u64>,
    pub key: MegaCrypto,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MegaFolderContent {
    pub title: Option<String>,
    pub files: Vec<MegaFolderFile>,
}

fn folder_relative_path(
    folder_handle: &str,
    root_id: &str,
    nodes: &HashMap<String, Value>,
    names: &HashMap<String, String>,
) -> String {
    if folder_handle.is_empty() || folder_handle == root_id {
        return String::new();
    }
    let mut segments = Vec::new();
    let mut current = folder_handle.to_string();
    let mut visited = HashSet::new();
    let mut depth = 0usize;
    while current != root_id && depth < MEGA_MAX_FOLDER_DEPTH && visited.insert(current.clone()) {
        let Some(node) = nodes.get(&current) else {
            break;
        };
        if let Some(name) = names.get(&current) {
            segments.push(sanitize_component(name, "carpeta"));
        }
        let Some(parent) = node.get("p").and_then(Value::as_str) else {
            break;
        };
        current = parent.to_string();
        depth += 1;
    }
    segments.reverse();
    segments.join("/")
}

fn parse_mega_folder_value(
    value: &Value,
    folder_key_raw: &str,
    root_id: &str,
    selected_node: Option<(&str, bool)>,
) -> Result<MegaFolderContent, String> {
    let folder_key = derive_folder_key(folder_key_raw)
        .ok_or_else(|| ERROR_CODE_MEGA_KEY_REQUIRED.to_string())?;
    let response = parse_mega_api_response(value.clone())?;
    let raw_nodes = response
        .get("f")
        .and_then(Value::as_array)
        .ok_or_else(|| mega_api_subcode("missing_nodes"))?;

    let mut node_values: HashMap<String, Value> = HashMap::new();
    for node in raw_nodes {
        let Some(handle) = node
            .get("h")
            .and_then(Value::as_str)
            .filter(|handle| valid_mega_id(handle))
            .map(str::to_string)
        else {
            continue;
        };
        node_values.insert(handle, node.clone());
    }
    let effective_root_id = if node_values
        .get(root_id)
        .is_some_and(|node| node.get("t").and_then(Value::as_u64) == Some(1))
    {
        root_id.to_string()
    } else {
        node_values
            .iter()
            .find(|(_, node)| {
                node.get("t").and_then(Value::as_u64) == Some(1)
                    && node
                        .get("p")
                        .and_then(Value::as_str)
                        .map(|parent| parent.trim().is_empty() || !node_values.contains_key(parent))
                        .unwrap_or(true)
            })
            .map(|(handle, _)| handle.clone())
            .unwrap_or_else(|| root_id.to_string())
    };

    let mut names: HashMap<String, String> = HashMap::new();
    let mut node_cryptos: HashMap<String, MegaCrypto> = HashMap::new();
    let mut title: Option<String> = None;

    for node in raw_nodes {
        let Some(handle) = node
            .get("h")
            .and_then(Value::as_str)
            .filter(|handle| valid_mega_id(handle))
            .map(str::to_string)
        else {
            continue;
        };
        let crypto = node
            .get("k")
            .and_then(Value::as_str)
            .filter(|raw| !raw.trim().is_empty())
            .and_then(|raw| decrypt_mega_node_key(raw, &folder_key))
            .or_else(|| {
                (handle == effective_root_id).then_some(MegaCrypto {
                    key: folder_key,
                    nonce: [0u8; 8],
                })
            });
        let Some(crypto) = crypto else {
            continue;
        };
        let name = node
            .get("a")
            .and_then(Value::as_str)
            .and_then(|at| decrypt_mega_attributes(at, &crypto.key))
            .map(|attributes| attributes.name)
            .unwrap_or_else(|| handle.clone());
        if handle == effective_root_id {
            title = Some(name.clone());
        }
        names.insert(handle.clone(), name);
        node_cryptos.insert(handle, crypto);
    }

    let selected_path = selected_node.and_then(|(node_id, is_folder)| {
        if !is_folder || node_id == effective_root_id {
            return None;
        }
        Some(folder_relative_path(
            node_id,
            &effective_root_id,
            &node_values,
            &names,
        ))
    });

    let mut files = Vec::new();
    for node in raw_nodes {
        let Some(handle) = node
            .get("h")
            .and_then(Value::as_str)
            .filter(|handle| valid_mega_id(handle))
            .map(str::to_string)
        else {
            continue;
        };
        let Some(crypto) = node_cryptos.get(&handle).cloned() else {
            continue;
        };
        let node_type = node.get("t").and_then(Value::as_u64).unwrap_or(0);
        let is_folder = matches!(node_type, 1 | 2);
        if is_folder || handle == effective_root_id {
            continue;
        }
        if let Some((selected_id, selected_is_folder)) = selected_node {
            if selected_is_folder {
                let Some(selected_prefix) = selected_path.as_deref() else {
                    continue;
                };
                let parent = node.get("p").and_then(Value::as_str).unwrap_or("");
                let parent_path =
                    folder_relative_path(parent, &effective_root_id, &node_values, &names);
                if !parent_path.starts_with(selected_prefix) {
                    continue;
                }
            } else if handle != selected_id {
                continue;
            }
        }
        let name = names
            .get(&handle)
            .cloned()
            .unwrap_or_else(|| format!("mega_{handle}"));
        let safe_name = sanitize_component(&name, &format!("mega_{handle}"));
        let parent = node.get("p").and_then(Value::as_str).unwrap_or("");
        let mut parent_path =
            folder_relative_path(parent, &effective_root_id, &node_values, &names);
        if let Some(selected_prefix) = selected_path.as_deref() {
            if let Some(stripped) = parent_path.strip_prefix(selected_prefix) {
                parent_path = stripped.trim_start_matches('/').to_string();
            }
        }
        let relative_path = if parent_path.is_empty() {
            safe_name.clone()
        } else {
            format!("{parent_path}/{safe_name}")
        };
        files.push(MegaFolderFile {
            handle,
            relative_path,
            name: safe_name,
            size: node.get("s").and_then(Value::as_u64),
            key: crypto,
        });
    }

    Ok(MegaFolderContent { title, files })
}

/// Parsea y descifra una respuesta JSON de carpeta pública de MEGA.
#[allow(dead_code)]
pub fn parse_mega_folder_response(
    json: &str,
    folder_key: &str,
    root_id: &str,
) -> Result<MegaFolderContent, String> {
    let value: Value = serde_json::from_str(json).map_err(|_| mega_api_subcode("invalid_json"))?;
    parse_mega_folder_value(&value, folder_key, root_id, None)
}

fn sanitize_component(raw: &str, fallback: &str) -> String {
    let base = crate::providers::pixiv::sanitize_component(raw, fallback);
    let cleaned = base.replace("..", "_");
    let trimmed = cleaned.trim_matches(|ch: char| ch == '.' || ch == ' ' || ch == '_');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        crate::providers::pixiv::sanitize_component(fallback, "archivo")
    } else {
        trimmed.to_string()
    }
}

fn safe_relative_dest(base: &Path, relative_path: &str) -> PathBuf {
    let mut path = base.to_path_buf();
    for segment in relative_path.split('/') {
        let clean = sanitize_component(segment, "archivo");
        if clean.is_empty() || clean == "." || clean == ".." {
            continue;
        }
        path.push(clean);
    }
    path
}

fn mega_headers() -> HashMap<String, String> {
    HashMap::from([("User-Agent".to_string(), MEGA_USER_AGENT.to_string())])
}

#[allow(clippy::too_many_arguments)]
fn build_mega_task(
    provider: &str,
    url: String,
    file_name: String,
    dest_path: PathBuf,
    group_id: String,
    group_title: String,
    group_dir: String,
    page: u32,
    page_count: u32,
    created_at: u64,
    crypto: &MegaCrypto,
    total_bytes: Option<u64>,
) -> DownloadTask {
    DownloadTask {
        id: Uuid::new_v4().to_string(),
        provider: provider.to_string(),
        url,
        title: file_name
            .rsplit_once('.')
            .map(|(stem, _)| stem.to_string())
            .filter(|stem| !stem.trim().is_empty())
            .unwrap_or_else(|| file_name.clone()),
        page,
        page_count,
        file_name,
        dest_path: dest_path.to_string_lossy().into_owned(),
        headers: mega_headers(),
        status: TaskStatus::Queued,
        downloaded_bytes: 0,
        total_bytes,
        error: None,
        attempts: 0,
        courtesy_delay_ms: 0,
        created_at,
        group_id,
        group_title,
        group_dir,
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
        mega_key: Some(crypto.key_encoded()),
        mega_iv: Some(crypto.nonce_encoded()),
    }
}

pub struct MegaProvider {
    client: Client,
}

impl MegaProvider {
    pub fn new() -> Self {
        let client = Client::builder()
            .connect_timeout(MEGA_CONNECT_TIMEOUT)
            .timeout(MEGA_TIMEOUT)
            .redirect(reqwest::redirect::Policy::limited(10))
            .https_only(true)
            .build()
            .unwrap_or_else(|_| Client::new());
        Self { client }
    }

    async fn api_call(&self, payload: Value, folder_id: Option<&str>) -> Result<Value, String> {
        let body = serde_json::to_string(&payload).map_err(|_| mega_api_subcode("invalid_json"))?;
        let mut retry_index = 0usize;
        loop {
            let sequence = MEGA_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let mut url =
                Url::parse(MEGA_API_BASE).map_err(|_| mega_api_subcode("invalid_json"))?;
            {
                let mut query = url.query_pairs_mut();
                query.append_pair("id", &sequence.to_string());
                if let Some(folder_id) = folder_id {
                    query.append_pair("n", folder_id);
                }
            }
            let response = self
                .client
                .post(url)
                .header(USER_AGENT, MEGA_USER_AGENT)
                .header(CONTENT_TYPE, "application/json")
                .header(ACCEPT, "application/json")
                .body(body.clone())
                .send()
                .await
                .map_err(|error| format!("{ERROR_CODE_MEGA_API}: {}", error.without_url()))?;
            let status = response.status();
            if status.as_u16() == 509 {
                return Err(ERROR_CODE_MEGA_QUOTA.to_string());
            }
            if matches!(status.as_u16(), 503 | 429) {
                if retry_index < MEGA_API_RETRY_DELAYS_MS.len() {
                    tokio::time::sleep(Duration::from_millis(
                        MEGA_API_RETRY_DELAYS_MS[retry_index],
                    ))
                    .await;
                    retry_index += 1;
                    continue;
                }
                return Err(format!("{ERROR_CODE_MEGA_API}:HTTP {}", status.as_u16()));
            }
            if !status.is_success() {
                return Err(format!("{ERROR_CODE_MEGA_API}:HTTP {}", status.as_u16()));
            }
            let value: Value = response
                .json()
                .await
                .map_err(|_| mega_api_subcode("invalid_json"))?;
            if mega_response_error_code(&value) == Some(-3) {
                if retry_index < MEGA_API_RETRY_DELAYS_MS.len() {
                    tokio::time::sleep(Duration::from_millis(
                        MEGA_API_RETRY_DELAYS_MS[retry_index],
                    ))
                    .await;
                    retry_index += 1;
                    continue;
                }
                return Err(map_mega_error(-3));
            }
            return parse_mega_api_response(value);
        }
    }

    async fn resolve_file(
        &self,
        id: &str,
        raw_key: &str,
        dest_dir: &Path,
        dest_dir_text: &str,
    ) -> Result<Vec<DownloadTask>, String> {
        let crypto = MegaCrypto::from_file_key(raw_key)
            .ok_or_else(|| ERROR_CODE_MEGA_KEY_REQUIRED.to_string())?;
        let response = self.api_call(build_file_download_payload(id), None).await?;
        let download_url = extract_mega_download_url(&response)?;
        let total_bytes = response.get("s").and_then(Value::as_u64);
        let name = response
            .get("at")
            .and_then(Value::as_str)
            .and_then(|at| decrypt_mega_attributes(at, &crypto.key))
            .map(|attributes| attributes.name)
            .unwrap_or_else(|| format!("mega_{id}"));
        let file_name = sanitize_component(&name, &format!("mega_{id}"));
        let task = build_mega_task(
            "MEGA",
            download_url,
            file_name.clone(),
            dest_dir.join(&file_name),
            format!("mega-{id}"),
            file_name.clone(),
            dest_dir_text.to_string(),
            1,
            1,
            now_unix_secs(),
            &crypto,
            total_bytes,
        );
        Ok(vec![task])
    }

    async fn resolve_folder(
        &self,
        id: &str,
        raw_key: &str,
        node_id: Option<&str>,
        node_is_folder: bool,
        dest_dir: &Path,
        dest_dir_text: &str,
    ) -> Result<Vec<DownloadTask>, String> {
        let folder_response = self
            .api_call(json!([{"a": "f", "c": 1, "r": 1}]), Some(id))
            .await?;
        let wrapper = Value::Array(vec![folder_response]);
        let content = parse_mega_folder_value(
            &wrapper,
            raw_key,
            id,
            node_id.map(|node| (node, node_is_folder)),
        )?;
        if content.files.is_empty() {
            return Err(ERROR_CODE_MEGA_NOT_FOUND.to_string());
        }
        let total = content.files.len();
        let group_title = content
            .title
            .clone()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| format!("MEGA {id}"));
        let created_at = now_unix_secs();
        let mut tasks = Vec::with_capacity(total);
        for (index, file) in content.files.into_iter().enumerate() {
            let response = self
                .api_call(build_folder_node_download_payload(&file.handle), Some(id))
                .await?;
            let download_url = extract_mega_download_url(&response)?;
            let dest_path = safe_relative_dest(dest_dir, &file.relative_path);
            let total_bytes = file
                .size
                .or_else(|| response.get("s").and_then(Value::as_u64));
            tasks.push(build_mega_task(
                "MEGA",
                download_url,
                file.name,
                dest_path,
                format!("mega-folder-{id}"),
                group_title.clone(),
                dest_dir_text.to_string(),
                (index + 1) as u32,
                total as u32,
                created_at,
                &file.key,
                total_bytes,
            ));
        }
        Ok(tasks)
    }
}

impl Default for MegaProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlatformProvider for MegaProvider {
    fn name(&self) -> &'static str {
        "MEGA"
    }

    fn can_handle(&self, url: &str) -> bool {
        looks_like_mega_content_url(url)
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
        let target = parse_mega_url(url).ok_or_else(|| {
            format!(
                "{} ({})",
                ERROR_CODE_MEGA_KEY_REQUIRED,
                redact_mega_url(url)
            )
        })?;
        let dest_path = Path::new(dest_dir_text);
        let result = match target {
            MegaTarget::File { id, key } => {
                self.resolve_file(&id, &key, dest_path, dest_dir_text).await
            }
            MegaTarget::Folder {
                id,
                key,
                node_id,
                node_is_folder,
            } => {
                self.resolve_folder(
                    &id,
                    &key,
                    node_id.as_deref(),
                    node_is_folder,
                    dest_path,
                    dest_dir_text,
                )
                .await
            }
        };
        result.map_err(|error| format!("{error} ({})", redact_mega_url(url)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::{BlockEncrypt, BlockEncryptMut};
    use cbc::cipher::block_padding::NoPadding;

    fn encode_url(bytes: &[u8]) -> String {
        URL_SAFE_NO_PAD.encode(bytes)
    }

    fn make_file_key(seed: u8) -> (String, MegaCrypto) {
        let mut raw = [0u8; 32];
        for (index, byte) in raw.iter_mut().enumerate() {
            *byte = seed.wrapping_add(index as u8).wrapping_mul(3);
        }
        let encoded = encode_url(&raw);
        let crypto = MegaCrypto::from_file_key(&encoded).unwrap();
        (encoded, crypto)
    }

    fn encrypt_attributes_cbc(name: &str, key: &[u8; 16]) -> String {
        let mut plaintext = Vec::new();
        plaintext.extend_from_slice(b"MEGA");
        plaintext.extend_from_slice(json!({"n": name}).to_string().as_bytes());
        while plaintext.len() % 16 != 0 {
            plaintext.push(0);
        }
        type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;
        let mut buffer = plaintext;
        let buffer_len = buffer.len();
        let cipher = Aes128CbcEnc::new_from_slices(key, &[0u8; 16]).unwrap();
        let encrypted = cipher
            .encrypt_padded_mut::<NoPadding>(&mut buffer, buffer_len)
            .unwrap();
        STANDARD.encode(encrypted)
    }

    fn encrypt_ecb(raw: &[u8], folder_key: &[u8; 16]) -> String {
        let cipher = aes::Aes128::new_from_slice(folder_key).unwrap();
        let mut encrypted = Vec::with_capacity(raw.len());
        for chunk in raw.chunks_exact(16) {
            let mut block = aes::cipher::Block::<aes::Aes128>::clone_from_slice(chunk);
            cipher.encrypt_block(&mut block);
            encrypted.extend_from_slice(&block);
        }
        URL_SAFE_NO_PAD.encode(encrypted)
    }

    fn encrypt_file_node_key(crypto: &MegaCrypto, folder_key: &[u8; 16]) -> String {
        let mut raw = [0u8; 32];
        let mut second_half = [0u8; 16];
        second_half[..8].copy_from_slice(&crypto.nonce);
        for index in 0..16 {
            raw[index] = crypto.key[index] ^ second_half[index];
        }
        raw[16..32].copy_from_slice(&second_half);
        encrypt_ecb(&raw, folder_key)
    }

    fn encrypt_folder_node_key(key: &[u8; 16], folder_key: &[u8; 16]) -> String {
        encrypt_ecb(key, folder_key)
    }

    #[test]
    fn test_parses_modern_and_legacy_mega_file_and_folder_urls() {
        let (file_key, _) = make_file_key(1);
        let folder_key = encode_url(&[7u8; 16]);
        assert_eq!(
            parse_mega_url(&format!("https://mega.nz/file/abc12345#{file_key}")),
            Some(MegaTarget::File {
                id: "abc12345".to_string(),
                key: file_key.clone(),
            })
        );
        assert_eq!(
            parse_mega_url(&format!("https://www.mega.nz/file/abc12345#{file_key}")),
            Some(MegaTarget::File {
                id: "abc12345".to_string(),
                key: file_key.clone(),
            })
        );
        assert_eq!(
            parse_mega_url(&format!("https://mega.co.nz/#!abc12345!{file_key}")),
            Some(MegaTarget::File {
                id: "abc12345".to_string(),
                key: file_key.clone(),
            })
        );
        assert_eq!(
            parse_mega_url(&format!("https://mega.nz/folder/fold1234#{folder_key}")),
            Some(MegaTarget::Folder {
                id: "fold1234".to_string(),
                key: folder_key.clone(),
                node_id: None,
                node_is_folder: false,
            })
        );
        assert_eq!(
            parse_mega_url(&format!(
                "https://mega.nz/folder/fold1234#{folder_key}/file/node1234"
            )),
            Some(MegaTarget::Folder {
                id: "fold1234".to_string(),
                key: folder_key.clone(),
                node_id: Some("node1234".to_string()),
                node_is_folder: false,
            })
        );
        assert_eq!(
            parse_mega_url(&format!(
                "https://mega.nz/folder/fold1234#{folder_key}/folder/sub12345"
            )),
            Some(MegaTarget::Folder {
                id: "fold1234".to_string(),
                key: folder_key.clone(),
                node_id: Some("sub12345".to_string()),
                node_is_folder: true,
            })
        );
        assert_eq!(
            parse_mega_url(&format!("https://mega.nz/#F!fold1234!{folder_key}")),
            Some(MegaTarget::Folder {
                id: "fold1234".to_string(),
                key: folder_key.clone(),
                node_id: None,
                node_is_folder: false,
            })
        );
        let provider = MegaProvider::new();
        assert!(provider.can_handle("https://mega.nz/file/abc12345"));
        assert!(provider.can_handle(&format!("https://mega.nz/file/abc12345#{file_key}")));
        assert!(!provider.can_handle("https://mega.nz/"));
        assert!(!provider.can_handle("https://example.com/file/abc12345#key"));
    }

    #[test]
    fn test_rejects_invalid_or_missing_key_mega_urls() {
        let (file_key, _) = make_file_key(2);
        let folder_key = encode_url(&[5u8; 16]);
        for url in [
            "https://mega.nz/file/abc12345".to_string(),
            "https://mega.nz/file/abc12345#".to_string(),
            "https://mega.nz/file/abc12345#not-valid-key".to_string(),
            "http://mega.nz/file/abc12345#aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
            "https://mega.nz/folder/fold1234".to_string(),
            "https://mega.nz/folder/fold1234#short".to_string(),
            format!("https://mega.nz/folder/fold1234#{folder_key}/file/"),
            "https://mega.nz/#!abc12345!badkey".to_string(),
            "https://mega.nz/#F!fold1234!badkey".to_string(),
            "https://mega.nz.evil.example/file/abc12345#".to_string(),
        ] {
            assert!(parse_mega_url(&url).is_none(), "debería rechazar: {url}");
        }
        assert!(parse_mega_url(&format!("https://mega.nz/file/abc12345#{file_key}")).is_some());
        assert!(parse_mega_url(&format!("https://mega.nz/folder/fold1234#{folder_key}")).is_some());
    }

    #[test]
    fn test_redacts_mega_key_from_urls_in_logs() {
        let (file_key, _) = make_file_key(3);
        let url = format!("https://mega.nz/file/abc12345#{file_key}");
        let redacted = redact_mega_url(&url);
        assert_eq!(redacted, "https://mega.nz/file/abc12345#***");
        assert!(!redacted.contains(&file_key));
        let legacy = format!("https://mega.nz/#!abc12345!{file_key}");
        let redacted_legacy = redact_mega_url(&legacy);
        assert_eq!(redacted_legacy, "https://mega.nz/#***");
        assert!(!redacted_legacy.contains(&file_key));
        assert_eq!(
            redact_mega_url("https://mega.nz/file/abc12345"),
            "https://mega.nz/file/abc12345"
        );
    }

    #[test]
    fn test_decrypts_mega_attributes_cbc_and_file_stream_ctr() {
        let (_, crypto) = make_file_key(4);
        let encrypted_attr = encrypt_attributes_cbc("Documento final.pdf", &crypto.key);
        let attributes = decrypt_mega_attributes(&encrypted_attr, &crypto.key).unwrap();
        assert_eq!(attributes.name, "Documento final.pdf");
        assert!(decrypt_mega_attributes(&encrypted_attr, &[0u8; 16]).is_none());

        let mut folder_key = [0u8; 16];
        for (index, byte) in folder_key.iter_mut().enumerate() {
            *byte = (index as u8).wrapping_add(9);
        }
        let encrypted_node_key = encrypt_file_node_key(&crypto, &folder_key);
        let prefixed = format!("other:AAAA/handle:{encrypted_node_key}");
        let decrypted_node = decrypt_mega_node_key(&prefixed, &folder_key).unwrap();
        assert_eq!(decrypted_node, crypto);
        let decrypted_plain = decrypt_mega_node_key(&encrypted_node_key, &folder_key).unwrap();
        assert_eq!(decrypted_plain, crypto);
        let folder_node_key = [0x42u8; 16];
        let encrypted_folder_key = encrypt_folder_node_key(&folder_node_key, &folder_key);
        let decrypted_folder =
            decrypt_mega_node_key(&format!("folderHandle:{encrypted_folder_key}"), &folder_key)
                .unwrap();
        assert_eq!(decrypted_folder.key, folder_node_key);
        assert_eq!(decrypted_folder.nonce, [0u8; 8]);

        let plaintext: Vec<u8> = (0..4096u32)
            .map(|value| ((value * 37 + 11) % 251) as u8)
            .collect();
        let mut cipherstream = MegaCtrStream::new(&crypto.key, &crypto.nonce).unwrap();
        let mut encrypted = plaintext.clone();
        cipherstream.apply_keystream(&mut encrypted);
        assert_ne!(encrypted, plaintext);

        let mut decrypt_stream = MegaCtrStream::new(&crypto.key, &crypto.nonce).unwrap();
        let mut decrypted = encrypted.clone();
        decrypt_stream.apply_keystream(&mut decrypted);
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn test_ctr_resume_offset_alignment_produces_identical_plaintext() {
        let (_, crypto) = make_file_key(5);
        let plaintext: Vec<u8> = (0..1000u32)
            .map(|value| ((value * 53 + 7) % 251) as u8)
            .collect();
        let mut encrypt_stream = MegaCtrStream::new(&crypto.key, &crypto.nonce).unwrap();
        let mut ciphertext = plaintext.clone();
        encrypt_stream.apply_keystream(&mut ciphertext);

        let partial = 37u64;
        let aligned = align_mega_resume_offset(partial);
        assert_eq!(aligned, 32);
        assert_eq!(align_mega_resume_offset(16), 16);
        assert_eq!(align_mega_resume_offset(15), 0);

        let mut resumed = MegaCtrStream::new(&crypto.key, &crypto.nonce).unwrap();
        resumed.seek_byte_offset(aligned);
        let mut tail = ciphertext[aligned as usize..].to_vec();
        resumed.apply_keystream(&mut tail);

        let mut reconstructed = plaintext[..aligned as usize].to_vec();
        reconstructed.extend_from_slice(&tail);
        assert_eq!(reconstructed, plaintext);
    }

    #[test]
    fn test_sanitizes_mega_folder_relative_paths_against_traversal() {
        let folder_key_bytes = [11u8; 16];
        let folder_key = encode_url(&folder_key_bytes);
        let (_, root_crypto) = make_file_key(6);
        let (_, child_crypto) = make_file_key(7);
        let (_, file_crypto) = make_file_key(8);
        let (_, escape_crypto) = make_file_key(9);

        let root_attr = encrypt_attributes_cbc("Raíz", &root_crypto.key);
        let child_attr = encrypt_attributes_cbc("../Sub\\carpeta", &child_crypto.key);
        let file_attr = encrypt_attributes_cbc("archivo.zip", &file_crypto.key);
        let escape_attr = encrypt_attributes_cbc("..\\..\\malo.exe", &escape_crypto.key);

        let response = json!([{
            "f": [
                {
                    "h": "fold1234",
                    "p": "",
                    "t": 1,
                    "a": root_attr,
                    "k": format!(
                        "fold1234:{}",
                        encrypt_file_node_key(&root_crypto, &folder_key_bytes)
                    )
                },
                {
                    "h": "sub12345",
                    "p": "fold1234",
                    "t": 1,
                    "a": child_attr,
                    "k": format!(
                        "sub12345:{}",
                        encrypt_folder_node_key(&child_crypto.key, &folder_key_bytes)
                    )
                },
                {
                    "h": "file1234",
                    "p": "sub12345",
                    "t": 0,
                    "s": 1234,
                    "a": file_attr,
                    "k": format!(
                        "file1234:{}",
                        encrypt_file_node_key(&file_crypto, &folder_key_bytes)
                    )
                },
                {
                    "h": "evil1234",
                    "p": "fold1234",
                    "t": 0,
                    "s": 10,
                    "a": escape_attr,
                    "k": format!(
                        "evil1234:{}",
                        encrypt_file_node_key(&escape_crypto, &folder_key_bytes)
                    )
                }
            ]
        }]);
        let content =
            parse_mega_folder_response(&response.to_string(), &folder_key, "fold1234").unwrap();
        assert_eq!(content.title.as_deref(), Some("Raíz"));
        assert_eq!(content.files.len(), 2);
        let nested = content
            .files
            .iter()
            .find(|file| file.name == "archivo.zip")
            .unwrap();
        assert!(nested.relative_path.ends_with("/archivo.zip"));
        assert!(!nested.relative_path.contains(".."));
        assert!(!nested.relative_path.contains('\\'));
        assert!(!nested.relative_path.starts_with('/'));
        assert_eq!(nested.key, file_crypto);
        let mut plaintext = b"Contenido secreto de MEGA".to_vec();
        let mut encrypt_stream = MegaCtrStream::new(&file_crypto.key, &file_crypto.nonce).unwrap();
        encrypt_stream.apply_keystream(&mut plaintext);
        let ciphertext = plaintext.clone();
        let mut decrypt_stream = MegaCtrStream::new(&nested.key.key, &nested.key.nonce).unwrap();
        let mut decrypted = ciphertext;
        decrypt_stream.apply_keystream(&mut decrypted);
        assert_eq!(decrypted, b"Contenido secreto de MEGA");
        let escaped = content
            .files
            .iter()
            .find(|file| file.name.contains("malo.exe"))
            .unwrap();
        assert!(!escaped.relative_path.contains(".."));
        assert!(!escaped.relative_path.contains('\\'));
        assert!(!escaped.relative_path.starts_with('/'));

        let dest = safe_relative_dest(Path::new("C:/Descargas/MEGA"), &nested.relative_path);
        assert!(dest
            .to_string_lossy()
            .replace('\\', "/")
            .starts_with("C:/Descargas/MEGA/"));
        assert!(dest.to_string_lossy().ends_with("archivo.zip"));
        let escaped_dest = safe_relative_dest(Path::new("C:/Descargas/MEGA"), "..\\..\\malo.exe");
        assert!(escaped_dest
            .to_string_lossy()
            .replace('\\', "/")
            .starts_with("C:/Descargas/MEGA/"));
        assert!(escaped_dest.to_string_lossy().ends_with("malo.exe"));
    }

    #[test]
    fn test_detects_root_node_when_handle_differs_from_public_folder_id() {
        let folder_key_bytes = [13u8; 16];
        let folder_key = encode_url(&folder_key_bytes);
        let (_, root_crypto) = make_file_key(10);
        let (_, file_crypto) = make_file_key(11);
        let root_attr = encrypt_attributes_cbc("Carpeta pública", &root_crypto.key);
        let file_attr = encrypt_attributes_cbc("documento.txt", &file_crypto.key);
        let response = json!([{
            "f": [
                {
                    "h": "root9999",
                    "p": "missingParent",
                    "t": 1,
                    "a": root_attr,
                    "k": format!(
                        "root9999:{}",
                        encrypt_file_node_key(&root_crypto, &folder_key_bytes)
                    )
                },
                {
                    "h": "file77777",
                    "p": "root9999",
                    "t": 0,
                    "s": 321,
                    "a": file_attr,
                    "k": format!(
                        "file77777:{}",
                        encrypt_file_node_key(&file_crypto, &folder_key_bytes)
                    )
                }
            ]
        }]);
        let content =
            parse_mega_folder_response(&response.to_string(), &folder_key, "public99").unwrap();
        assert_eq!(content.title.as_deref(), Some("Carpeta pública"));
        assert_eq!(content.files.len(), 1);
        assert_eq!(content.files[0].relative_path, "documento.txt");
        assert_eq!(content.files[0].size, Some(321));
        assert_eq!(content.files[0].key, file_crypto);
    }

    #[test]
    fn test_mega_download_payloads_request_ssl_2() {
        let file_payload = build_file_download_payload("abc12345");
        assert_eq!(file_payload[0]["a"], "g");
        assert_eq!(file_payload[0]["g"], 1);
        assert_eq!(file_payload[0]["ssl"], 2);
        assert_eq!(file_payload[0]["p"], "abc12345");

        let node_payload = build_folder_node_download_payload("node12345");
        assert_eq!(node_payload[0]["a"], "g");
        assert_eq!(node_payload[0]["g"], 1);
        assert_eq!(node_payload[0]["ssl"], 2);
        assert_eq!(node_payload[0]["n"], "node12345");
    }

    #[test]
    fn test_parses_top_level_integer_mega_api_errors() {
        for (code, expected) in [
            (-9, ERROR_CODE_MEGA_NOT_FOUND),
            (-16, ERROR_CODE_MEGA_BLOCKED),
            (-17, ERROR_CODE_MEGA_QUOTA),
        ] {
            assert_eq!(
                parse_mega_api_response(Value::from(code)).unwrap_err(),
                expected
            );
            assert_eq!(
                parse_mega_api_response(json!([code])).unwrap_err(),
                expected
            );
        }
        let top_eagain = parse_mega_api_response(Value::from(-3)).unwrap_err();
        assert!(top_eagain.contains(ERROR_CODE_MEGA_API));
        assert!(top_eagain.contains("-3"));
        let array_eagain = parse_mega_api_response(json!([-3])).unwrap_err();
        assert!(array_eagain.contains(ERROR_CODE_MEGA_API));
        assert!(array_eagain.contains("-3"));

        assert_eq!(
            parse_mega_api_response(json!([])).unwrap_err(),
            "ERR_MEGA_API:empty_response"
        );
        assert_eq!(
            parse_mega_api_response(json!({"unexpected": true})).unwrap_err(),
            "ERR_MEGA_API:invalid_json"
        );
        assert_eq!(
            extract_mega_download_url(&json!({})).unwrap_err(),
            "ERR_MEGA_API:missing_download_url"
        );
        assert_eq!(
            extract_mega_download_url(&json!({"g": "http://example.com/file"})).unwrap_err(),
            "ERR_MEGA_API:non_https_download_url"
        );
        let valid_folder_key = encode_url(&[1u8; 16]);
        assert_eq!(
            parse_mega_folder_response("[{}]", &valid_folder_key, "fold1234").unwrap_err(),
            "ERR_MEGA_API:missing_nodes"
        );
        assert_eq!(
            parse_mega_folder_response("not-json", &valid_folder_key, "fold1234").unwrap_err(),
            "ERR_MEGA_API:invalid_json"
        );
        assert_eq!(
            parse_mega_folder_response("[]", &valid_folder_key, "fold1234").unwrap_err(),
            "ERR_MEGA_API:empty_response"
        );
    }
}
