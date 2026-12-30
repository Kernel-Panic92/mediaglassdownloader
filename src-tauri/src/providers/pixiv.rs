//! Proveedor de Pixiv: OAuth con refresh_token, obras/álbumes y perfiles.
//!
//! Soporta:
//! - https://www.pixiv.net/artworks/<ID> (ilustración individual o álbum)
//! - https://www.pixiv.net/users/<ID> (perfil completo, paginando next_url)
//!
//! El refresh_token se recibe mediante auth_token y se canjea por un
//! access_token que se cachea en memoria hasta poco antes de expirar.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use rand::rngs::OsRng;
use rand::RngCore;
use regex::Regex;
use reqwest::header::{ACCEPT, AUTHORIZATION, REFERER, USER_AGENT};
use reqwest::{Client, StatusCode};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, RwLock};
use url::Url;
use uuid::Uuid;

use crate::core::downloader::emit_log;
use crate::models::{now_unix_secs, DownloadTask, PostProcess, TaskStatus, UgoiraFrame};
use crate::providers::{PlatformProvider, ResolveContext};

const API_BASE: &str = "https://app-api.pixiv.net";
const OAUTH_TOKEN_URL: &str = "https://oauth.secure.pixiv.net/auth/token";
const PIXIV_LOGIN_URL: &str = "https://app-api.pixiv.net/web/v1/login";
const PIXIV_LOGIN_CLIENT: &str = "pixiv-android";
// Callback vigente del flujo PKCE de Pixiv. El antiguo
// /web/v1/callbacks/auth/pixiv/android/login es rechazado por el endpoint
// de tokens con "The redirect URI is missing or do not match".
const PIXIV_REDIRECT_URI: &str = "https://app-api.pixiv.net/web/v1/users/auth/pixiv/callback";
// 64 bytes aleatorios producen un code_verifier base64url de 86 caracteres.
const PKCE_VERIFIER_BYTES: usize = 64;

// Credenciales públicas de la aplicación oficial de Pixiv para Android.
const PIXIV_CLIENT_ID: &str = "MOBrBDS8blbauoSck0ZfDbtuzpyT";
const PIXIV_CLIENT_SECRET: &str = "lsACyCD94FhDUtGTXi3QzcFE2uU1hqtDaKeqrdwj";

const PIXIV_APP_OS: &str = "android";
const PIXIV_APP_OS_VERSION: &str = "11";
const PIXIV_APP_VERSION: &str = "5.0.234";
const PIXIV_USER_AGENT: &str = "PixivAndroidApp/5.0.234 (Android 11; Pixel 5)";
const PIXIV_REFERER: &str = "https://app-api.pixiv.net/";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const TOKEN_EXPIRY_MARGIN_SECS: u64 = 60;
const MAX_PROFILE_PAGES: usize = 200;
/// Pausa cortés explícita entre páginas consecutivas de un perfil grande.
const PIXIV_PROFILE_PAGE_DELAY_MS: u64 = 700;
/// Reintentos adicionales ante HTTP 429 después del primer intento.
const MAX_RATE_LIMIT_RETRIES: usize = 3;
const RATE_LIMIT_BACKOFF_BASE_SECS: u64 = 3;
const MAX_RETRY_AFTER_SECS: u64 = 60;
const RATE_LIMIT_ERROR_MESSAGE: &str =
    "Pixiv limitó temporalmente las solicitudes (HTTP 429). Espera unos minutos e inténtalo de nuevo.";
const RESOLVE_CANCELLED_MESSAGE: &str = "Resolución cancelada.";

/// Pausa de cortesía entre solicitudes a Pixiv (API y descargas).
pub const PIXIV_COURTESY_DELAY_MS: u64 = 1_000;

/// Longitud máxima de una carpeta o archivo sanitizado.
const MAX_COMPONENT_CHARS: usize = 120;
/// Longitud máxima del título saneado dentro del nombre de archivo.
const MAX_TITLE_CHARS: usize = 80;

/// Genera un par PKCE S256: (code_verifier, code_challenge).
///
/// Ambos valores usan base64url sin padding. El verificador tiene 86
/// caracteres y el challenge 43 (SHA-256 en base64url).
pub fn generate_pkce_pair() -> (String, String) {
    let mut bytes = [0u8; PKCE_VERIFIER_BYTES];
    OsRng.fill_bytes(&mut bytes);
    let code_verifier = URL_SAFE_NO_PAD.encode(bytes);
    let code_challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier.as_bytes()));
    (code_verifier, code_challenge)
}

/// Construye la URL de inicio de sesión web de Pixiv para el flujo PKCE.
pub fn build_login_url(code_challenge: &str) -> String {
    format!(
        "{PIXIV_LOGIN_URL}?code_challenge={code_challenge}&code_challenge_method=S256&client={PIXIV_LOGIN_CLIENT}"
    )
}

/// Extrae el parámetro code de una redirección pixiv://account/login?code=...
///
/// Rechaza otros esquemas, hosts o rutas para no confundir redirecciones
/// ajenas con el callback de autenticación de Pixiv.
pub fn extract_auth_code(url: &str) -> Option<String> {
    let parsed = Url::parse(url.trim()).ok()?;
    let host_is_pixiv = parsed
        .host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("account"));
    if parsed.scheme() != "pixiv" || !host_is_pixiv {
        return None;
    }
    if !parsed.path().eq_ignore_ascii_case("/login")
        && !parsed.path().eq_ignore_ascii_case("/login/")
    {
        return None;
    }

    let code = parsed
        .query_pairs()
        .find(|(key, _)| key == "code")
        .map(|(_, value)| value.into_owned())?;
    if code.trim().is_empty() {
        None
    } else {
        Some(code)
    }
}

/// Canjea el code de autorización por un refresh_token mediante OAuth 2.0 PKCE.
///
/// No registra ni devuelve el code, el code_verifier ni el token en los errores.
pub async fn exchange_code_for_refresh_token(
    client: &Client,
    code: &str,
    code_verifier: &str,
) -> Result<String, String> {
    let code = code.trim();
    if code.is_empty() {
        return Err("Pixiv no devolvió un código de autorización válido.".to_string());
    }
    if code_verifier.trim().is_empty() {
        return Err(
            "No se pudo completar el inicio de sesión: falta el verificador PKCE.".to_string(),
        );
    }

    let response = client
        .post(OAUTH_TOKEN_URL)
        .header(USER_AGENT, PIXIV_USER_AGENT)
        .header("App-OS", PIXIV_APP_OS)
        .header("App-OS-Version", PIXIV_APP_OS_VERSION)
        .header("App-Version", PIXIV_APP_VERSION)
        .header(REFERER, PIXIV_REFERER)
        .header(ACCEPT, "application/json")
        .form(&[
            ("client_id", PIXIV_CLIENT_ID),
            ("client_secret", PIXIV_CLIENT_SECRET),
            ("code", code),
            ("code_verifier", code_verifier),
            ("grant_type", "authorization_code"),
            ("include_policy", "true"),
            ("redirect_uri", PIXIV_REDIRECT_URI),
        ])
        .send()
        .await
        .map_err(|error| {
            format!(
                "No se pudo conectar con Pixiv para completar el inicio de sesión: {}",
                reqwest_error_text(&error)
            )
        })?;

    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        let reason = summarize_oauth_error(&body);
        let detail = match reason {
            Some(message) if message.to_ascii_lowercase().contains("invalid_grant") => {
                "código de autorización inválido o expirado".to_string()
            }
            Some(message) => message,
            None => "sin detalles adicionales".to_string(),
        };
        return Err(format!(
            "Pixiv rechazó el inicio de sesión (HTTP {}): {detail}",
            status.as_u16()
        ));
    }

    let envelope: TokenEnvelope = response.json().await.map_err(|error| {
        format!(
            "Pixiv devolvió una respuesta de inicio de sesión inválida: {}",
            reqwest_error_text(&error)
        )
    })?;
    let payload = parse_token_payload(envelope)?;
    payload
        .refresh_token
        .filter(|token| !token.is_empty())
        .ok_or_else(|| "Pixiv no devolvió un refresh_token válido.".to_string())
}

/// Recurso de Pixiv identificado a partir de una URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixivTarget {
    Artwork(u64),
    User(u64),
}

/// Interpreta una URL de Pixiv y devuelve la obra o el usuario objetivo.
///
/// Acepta hosts pixiv.net / www.pixiv.net / touch.pixiv.net, http o https,
/// prefijos de idioma (/en/, /ja/, ...), parámetros de consulta y subrutas como
/// /users/<ID>/illustrations. Rechaza hosts parecidos y URLs malformadas.
pub fn parse_pixiv_url(url: &str) -> Option<PixivTarget> {
    static PIXIV_URL_RE: OnceLock<Regex> = OnceLock::new();
    let regex = PIXIV_URL_RE.get_or_init(|| {
        Regex::new(
            r"(?i)^https?://(?:www\.|touch\.)?pixiv\.net/(?:[a-z]{2}(?:-[a-z]{2})?/)?(artworks|users)/([0-9]+)(?:/[^?#]*)?(?:[?#].*)?$",
        )
        .expect("la expresión regular de URLs de Pixiv es válida")
    });

    let captures = regex.captures(url.trim())?;
    let kind = captures.get(1)?.as_str().to_ascii_lowercase();
    let id = captures.get(2)?.as_str().parse::<u64>().ok()?;
    if id == 0 {
        return None;
    }
    match kind.as_str() {
        "artworks" => Some(PixivTarget::Artwork(id)),
        "users" => Some(PixivTarget::User(id)),
        _ => None,
    }
}

/// True si el carácter no es válido en un componente de ruta de Windows.
fn is_invalid_windows_char(ch: char) -> bool {
    ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
}

/// True si el nombre corresponde a un dispositivo reservado de Windows.
///
/// Se comprueba la parte anterior al primer punto, sin distinguir mayúsculas
/// (CON, CON.txt, com1, LPT9.log, etc.).
fn is_reserved_windows_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    for prefix in ["COM", "LPT"] {
        if let Some(rest) = stem.strip_prefix(prefix) {
            if matches!(
                rest,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            ) {
                return true;
            }
        }
    }
    false
}

/// Recorta una cadena a un máximo de caracteres (no bytes).
fn take_chars(value: &str, limit: usize) -> &str {
    match value.char_indices().nth(limit) {
        Some((index, _)) => &value[..index],
        None => value,
    }
}

/// Elimina puntos y espacios al inicio y al final (problemáticos en Windows).
fn trim_component(value: &str) -> &str {
    value.trim_matches(|ch: char| ch == '.' || ch.is_whitespace())
}

/// Sustituye caracteres inválidos de Windows por guion bajo.
fn replace_invalid_chars(raw: &str) -> String {
    raw.chars()
        .map(|ch| if is_invalid_windows_char(ch) { '_' } else { ch })
        .collect()
}

/// Antepone un guion bajo si el nombre es un dispositivo reservado de Windows.
fn avoid_reserved_name(value: &str, limit: usize) -> String {
    if !is_reserved_windows_name(value) {
        return value.to_string();
    }
    let room = limit.saturating_sub(1).max(1);
    let mut output = String::with_capacity(value.len() + 1);
    output.push('_');
    output.push_str(trim_component(take_chars(value, room)));
    output
}

fn sanitize_component_with_limit(raw: &str, fallback: &str, limit: usize) -> String {
    let limit = limit.max(1);
    let cleaned = replace_invalid_chars(raw);
    let limited = trim_component(take_chars(trim_component(&cleaned), limit));
    if !limited.is_empty() {
        return avoid_reserved_name(limited, limit);
    }

    let cleaned_fallback = replace_invalid_chars(fallback);
    let limited_fallback = trim_component(take_chars(trim_component(&cleaned_fallback), limit));
    if limited_fallback.is_empty() {
        return "sin_titulo".to_string();
    }
    avoid_reserved_name(limited_fallback, limit)
}

/// Sanitiza un nombre de carpeta o archivo para Windows.
///
/// - Reemplaza < > : " / \ | ? * y caracteres de control por "_".
/// - Recorta espacios y puntos al inicio/final.
/// - Evita nombres reservados (CON, PRN, AUX, NUL, COM1-9, LPT1-9).
/// - Limita la longitud a 120 caracteres.
/// - Usa fallback (o "sin_titulo") si el resultado queda vacío.
pub fn sanitize_component(raw: &str, fallback: &str) -> String {
    sanitize_component_with_limit(raw, fallback, MAX_COMPONENT_CHARS)
}

/// Obtiene una extensión segura (minúsculas, alfanumérica, 1-5 caracteres).
fn extension_from_url(url: &str) -> Option<String> {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    let file_name = without_query.rsplit('/').next().unwrap_or(without_query);
    let (_, extension) = file_name.rsplit_once('.')?;
    if extension.is_empty()
        || extension.len() > 5
        || !extension.chars().all(|ch| ch.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(extension.to_ascii_lowercase())
}

/// Construye un nombre de archivo seguro y descriptivo para una página.
fn build_file_name(
    title: &str,
    illust_id: u64,
    page: usize,
    total_pages: usize,
    extension: &str,
) -> String {
    let safe_title = sanitize_component_with_limit(title, "sin_titulo", MAX_TITLE_CHARS);
    let page_suffix = if total_pages > 1 {
        format!("_p{page:02}")
    } else {
        String::new()
    };
    format!("{safe_title}_{illust_id}{page_suffix}.{extension}")
}

fn artist_folder(illust: &Illust) -> String {
    match illust.user.as_ref() {
        Some(user) if user.id != 0 => {
            let raw = if user.name.trim().is_empty() {
                format!("Artista ({})", user.id)
            } else {
                format!("{} ({})", user.name, user.id)
            };
            sanitize_component(&raw, &format!("artista_{}", user.id))
        }
        _ => sanitize_component("Artista", "artista"),
    }
}

/// Campos de agrupación (lote) para las tareas de una obra de Pixiv.
fn pixiv_group_fields(illust: &Illust, dest_dir: &Path, folder: &str) -> (String, String, String) {
    let user = illust.user.as_ref();
    let artist_id = user.map(|artist| artist.id).filter(|id| *id != 0);
    let group_id = match artist_id {
        Some(id) => format!("pixiv-user-{id}"),
        None => format!("pixiv-illust-{}", illust.id),
    };
    let group_title = user
        .map(|artist| artist.name.trim())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| folder.to_string());
    let group_dir = dest_dir.join(folder).to_string_lossy().into_owned();
    (group_id, group_title, group_dir)
}

/// Cabeceras obligatorias que debe llevar cada DownloadTask de Pixiv.
fn pixiv_download_headers() -> HashMap<String, String> {
    HashMap::from([
        ("Referer".to_string(), PIXIV_REFERER.to_string()),
        ("User-Agent".to_string(), PIXIV_USER_AGENT.to_string()),
    ])
}

/// Extrae las URLs originales de todas las páginas de una obra.
fn collect_image_urls(illust: &Illust) -> Vec<String> {
    let meta_pages = illust.meta_pages.as_deref().unwrap_or(&[]);
    if !meta_pages.is_empty() {
        meta_pages
            .iter()
            .filter_map(|page| {
                let urls = page.image_urls.as_ref()?;
                urls.original.clone().or_else(|| urls.large.clone())
            })
            .map(|url| url.trim().to_string())
            .filter(|url| !url.is_empty())
            .collect()
    } else {
        illust
            .meta_single_page
            .as_ref()
            .and_then(|single| single.original_image_url.as_deref())
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(|url| vec![url.to_string()])
            .unwrap_or_default()
    }
}

/// Convierte una obra de Pixiv en una tarea por cada página descargable.
fn illust_thumbnail_url(illust: &Illust) -> Option<String> {
    let from_urls = |urls: &ImageUrls| {
        urls.square_medium
            .clone()
            .or_else(|| urls.medium.clone())
            .or_else(|| urls.large.clone())
            .or_else(|| urls.original.clone())
    };
    if let Some(url) = illust.image_urls.as_ref().and_then(from_urls) {
        return Some(url);
    }
    if let Some(pages) = illust.meta_pages.as_deref() {
        for page in pages {
            if let Some(url) = page.image_urls.as_ref().and_then(from_urls) {
                return Some(url);
            }
        }
    }
    illust
        .meta_single_page
        .as_ref()
        .and_then(|single| single.original_image_url.clone())
}

fn build_tasks_for_illust(illust: &Illust, dest_dir: &Path) -> Vec<DownloadTask> {
    let folder = artist_folder(illust);
    let (group_id, group_title, group_dir) = pixiv_group_fields(illust, dest_dir, &folder);
    let urls = collect_image_urls(illust);
    let total_pages = urls.len();
    let headers = pixiv_download_headers();
    let created_at = now_unix_secs();
    let display_title = display_title(illust);
    let (thumbnail_url, thumbnail_cache_key) =
        crate::core::thumbnails::thumbnail_fields(illust_thumbnail_url(illust));

    urls.into_iter()
        .enumerate()
        .map(|(index, url)| {
            let page = index + 1;
            let extension = extension_from_url(&url).unwrap_or_else(|| "jpg".to_string());
            let file_name =
                build_file_name(&illust.title, illust.id, page, total_pages, &extension);
            let dest_path = dest_dir.join(&folder).join(&file_name);

            DownloadTask {
                id: Uuid::new_v4().to_string(),
                provider: "Pixiv".to_string(),
                url,
                title: display_title.clone(),
                page: page as u32,
                page_count: total_pages as u32,
                file_name,
                dest_path: dest_path.to_string_lossy().into_owned(),
                headers: headers.clone(),
                status: TaskStatus::Queued,
                downloaded_bytes: 0,
                total_bytes: None,
                error: None,
                attempts: 0,
                courtesy_delay_ms: PIXIV_COURTESY_DELAY_MS,
                created_at,
                group_id: group_id.clone(),
                group_title: group_title.clone(),
                group_dir: group_dir.clone(),
                post_process: None,
                thumbnail_url: thumbnail_url.clone(),
                thumbnail_cache_key: thumbnail_cache_key.clone(),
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
        })
        .collect()
}

/// Nombres para el ZIP temporal y el GIF final de una obra Ugoira.
fn ugoira_file_names(title: &str, illust_id: u64) -> (String, String) {
    let safe_title = sanitize_component_with_limit(title, "sin_titulo", MAX_TITLE_CHARS);
    (
        format!("{safe_title}_{illust_id}.zip"),
        format!("{safe_title}_{illust_id}.gif"),
    )
}

/// Construye la tarea de una obra Ugoira: descarga el ZIP y lo postprocesa a GIF.
fn build_ugoira_task(
    illust: &Illust,
    zip_url: &str,
    frames: Vec<UgoiraFrame>,
    dest_dir: &Path,
) -> DownloadTask {
    let folder = artist_folder(illust);
    let (group_id, group_title, group_dir) = pixiv_group_fields(illust, dest_dir, &folder);
    let (zip_name, gif_name) = ugoira_file_names(&illust.title, illust.id);
    let zip_path = dest_dir.join(&folder).join(&zip_name);
    let gif_path = dest_dir.join(&folder).join(&gif_name);
    let (thumbnail_url, thumbnail_cache_key) =
        crate::core::thumbnails::thumbnail_fields(illust_thumbnail_url(illust));

    DownloadTask {
        id: Uuid::new_v4().to_string(),
        provider: "Pixiv".to_string(),
        url: zip_url.to_string(),
        title: display_title(illust),
        page: 1,
        page_count: 1,
        // file_name muestra el GIF final; dest_path es el ZIP temporal que se descarga.
        file_name: gif_name,
        dest_path: zip_path.to_string_lossy().into_owned(),
        headers: pixiv_download_headers(),
        status: TaskStatus::Queued,
        downloaded_bytes: 0,
        total_bytes: None,
        error: None,
        attempts: 0,
        courtesy_delay_ms: PIXIV_COURTESY_DELAY_MS,
        created_at: now_unix_secs(),
        group_id,
        group_title,
        group_dir,
        post_process: Some(PostProcess::UgoiraToGif {
            frames,
            output_gif_path: gif_path.to_string_lossy().into_owned(),
        }),
        thumbnail_url,
        thumbnail_cache_key,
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

fn is_valid_next_url(url: &str) -> bool {
    url.starts_with("https://app-api.pixiv.net/")
}

fn reqwest_error_text(error: &reqwest::Error) -> String {
    error.to_string().replace('\n', " ")
}

/// Calcula la espera ante HTTP 429: respeta Retry-After si es numérico y lo
/// acota a un máximo razonable; si no, usa backoff exponencial 3s, 6s, 12s.
fn retry_delay_after_rate_limit(attempt: usize, retry_after_header: Option<&str>) -> Duration {
    let fallback_secs = RATE_LIMIT_BACKOFF_BASE_SECS
        .saturating_mul(1u64 << attempt.min(10))
        .min(MAX_RETRY_AFTER_SECS);
    let seconds = retry_after_header
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(|value| value.min(MAX_RETRY_AFTER_SECS))
        .unwrap_or(fallback_secs);
    Duration::from_secs(seconds)
}

fn is_rate_limit_error(message: &str) -> bool {
    message == RATE_LIMIT_ERROR_MESSAGE
}

/// Devuelve los resultados ya recolectados si el fallo es un 429 persistente;
/// en cualquier otro caso propaga el error original.
fn handle_profile_fetch_error(
    collected: &mut Vec<DownloadTask>,
    error: String,
) -> Result<Vec<DownloadTask>, String> {
    if is_rate_limit_error(&error) && !collected.is_empty() {
        Ok(std::mem::take(collected))
    } else {
        Err(error)
    }
}

fn warn_partial_profile(progress: Option<&ResolveContext>, user_id: u64, count: usize) {
    if let Some(context) = progress {
        context.report_progress(None, Some(count));
        emit_log(
            &context.app,
            "warn",
            format!(
                "Pixiv devolvió HTTP 429 al resolver el perfil {user_id}; se conservaron {count} tareas ya recolectadas."
            ),
            None,
        );
    }
}

/// Extrae un mensaje legible (y no sensible) de un error OAuth de Pixiv.
fn summarize_oauth_error(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let candidates = [
        value.get("error_description").and_then(|v| v.as_str()),
        value
            .pointer("/errors/system/message")
            .and_then(|v| v.as_str()),
        value.get("error").and_then(|v| v.as_str()),
    ];
    let summary = candidates
        .into_iter()
        .flatten()
        .find(|message| !message.trim().is_empty())
        .map(|message| message.chars().take(160).collect());
    summary
}

#[derive(Debug, Deserialize)]
struct TokenEnvelope {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    response: Option<TokenBody>,
}

#[derive(Debug, Deserialize)]
struct TokenBody {
    #[serde(default)]
    access_token: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
}

struct TokenPayload {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
}

/// Normaliza la respuesta OAuth (campos en la raíz o dentro de response).
fn parse_token_payload(envelope: TokenEnvelope) -> Result<TokenPayload, String> {
    let TokenEnvelope {
        access_token,
        refresh_token,
        expires_in,
        response,
    } = envelope;

    let (access_token, refresh_token, expires_in) = match response {
        Some(body)
            if body
                .access_token
                .as_deref()
                .is_some_and(|token| !token.is_empty()) =>
        {
            (
                body.access_token.unwrap_or_default(),
                body.refresh_token.or(refresh_token),
                body.expires_in.or(expires_in),
            )
        }
        _ => match access_token {
            Some(token) if !token.is_empty() => (token, refresh_token, expires_in),
            _ => return Err("Pixiv no devolvió un access_token válido.".to_string()),
        },
    };

    Ok(TokenPayload {
        access_token,
        refresh_token,
        expires_in,
    })
}

#[derive(Debug, Deserialize)]
struct IllustDetailResponse {
    illust: Illust,
}

#[derive(Debug, Deserialize)]
struct UserIllustsResponse {
    #[serde(default)]
    illusts: Option<Vec<Illust>>,
    #[serde(default)]
    next_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct Illust {
    id: u64,
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    user: Option<IllustUser>,
    #[serde(default)]
    meta_single_page: Option<MetaSinglePage>,
    #[serde(default)]
    meta_pages: Option<Vec<MetaPage>>,
    #[serde(default)]
    image_urls: Option<ImageUrls>,
}

impl Illust {
    fn is_ugoira(&self) -> bool {
        self.kind
            .as_deref()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("ugoira"))
    }
}

fn display_title(illust: &Illust) -> String {
    if illust.title.trim().is_empty() {
        "Sin título".to_string()
    } else {
        illust.title.trim().to_string()
    }
}

#[derive(Debug, Clone, Deserialize)]
struct IllustUser {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    name: String,
}

#[derive(Debug, Clone, Deserialize)]
struct MetaSinglePage {
    #[serde(default)]
    original_image_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct MetaPage {
    #[serde(default)]
    image_urls: Option<ImageUrls>,
}

#[derive(Debug, Clone, Deserialize)]
struct ImageUrls {
    #[serde(default)]
    original: Option<String>,
    #[serde(default)]
    large: Option<String>,
    #[serde(default)]
    medium: Option<String>,
    #[serde(default)]
    square_medium: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UgoiraMetadataResponse {
    ugoira_metadata: UgoiraMetadata,
}

#[derive(Debug, Deserialize)]
struct UgoiraMetadata {
    zip_urls: UgoiraZipUrls,
    #[serde(default)]
    frames: Vec<UgoiraFrameRaw>,
}

#[derive(Debug, Deserialize)]
struct UgoiraZipUrls {
    #[serde(default)]
    medium: Option<String>,
    #[serde(default)]
    original: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UgoiraFrameRaw {
    #[serde(default)]
    file: String,
    #[serde(default)]
    delay: u64,
}

/// Convierte los metadatos de /v1/ugoira/metadata en URL del ZIP y frames.
fn ugoira_metadata_parts(metadata: UgoiraMetadata) -> Result<(String, Vec<UgoiraFrame>), String> {
    let zip_url = metadata
        .zip_urls
        .medium
        .filter(|url| !url.trim().is_empty())
        .or_else(|| {
            metadata
                .zip_urls
                .original
                .filter(|url| !url.trim().is_empty())
        })
        .map(|url| url.trim().to_string())
        .ok_or_else(|| "Los metadatos de Ugoira no incluyen la URL del ZIP.".to_string())?;

    if metadata.frames.is_empty() {
        return Err("Los metadatos de Ugoira no contienen frames.".to_string());
    }

    let frames = metadata
        .frames
        .into_iter()
        .map(|frame| {
            let file = frame.file.trim().to_string();
            if file.is_empty() {
                return Err(
                    "Los metadatos de Ugoira contienen un frame sin nombre de archivo.".to_string(),
                );
            }
            Ok(UgoiraFrame {
                file,
                delay_ms: u16::try_from(frame.delay).unwrap_or(u16::MAX),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    Ok((zip_url, frames))
}

/// Parsea el cuerpo JSON de /v1/ugoira/metadata (usado en pruebas).
#[cfg(test)]
fn parse_ugoira_metadata(body: &str) -> Result<(String, Vec<UgoiraFrame>), String> {
    let response: UgoiraMetadataResponse = serde_json::from_str(body)
        .map_err(|error| format!("Los metadatos de Ugoira no son válidos: {error}"))?;
    ugoira_metadata_parts(response.ugoira_metadata)
}

struct CachedAccessToken {
    refresh_token: String,
    access_token: String,
    valid_until: Instant,
}

/// Proveedor de Pixiv con caché de access_token y control de tasa.
pub struct PixivProvider {
    client: Client,
    token_cache: RwLock<Option<CachedAccessToken>>,
    api_gate: Mutex<Option<Instant>>,
    courtesy_delay: Duration,
}

impl PixivProvider {
    /// Crea el proveedor con un cliente HTTP para la API (timeout de 30 s).
    pub fn new() -> Self {
        let client = Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .unwrap_or_else(|_| Client::new());

        Self {
            client,
            token_cache: RwLock::new(None),
            api_gate: Mutex::new(None),
            courtesy_delay: Duration::from_millis(PIXIV_COURTESY_DELAY_MS),
        }
    }

    /// Serializa las llamadas a la API respetando la pausa de cortesía entre
    /// solicitudes consecutivas (también entre tareas concurrentes).
    async fn wait_api_turn(&self) {
        let mut last_request = self.api_gate.lock().await;
        if let Some(previous) = *last_request {
            let elapsed = previous.elapsed();
            if elapsed < self.courtesy_delay {
                tokio::time::sleep(self.courtesy_delay - elapsed).await;
            }
        }
        *last_request = Some(Instant::now());
    }

    /// Devuelve un access_token válido, usando la caché en memoria si es posible.
    async fn access_token(&self, refresh_token: &str) -> Result<String, String> {
        {
            let cache = self.token_cache.read().await;
            if let Some(cached) = cache.as_ref() {
                if cached.refresh_token == refresh_token && Instant::now() < cached.valid_until {
                    return Ok(cached.access_token.clone());
                }
            }
        }

        let (access_token, ttl) = self.request_access_token(refresh_token).await?;
        let mut cache = self.token_cache.write().await;
        *cache = Some(CachedAccessToken {
            refresh_token: refresh_token.to_string(),
            access_token: access_token.clone(),
            valid_until: Instant::now() + ttl,
        });
        Ok(access_token)
    }

    /// Canjea el refresh_token por un access_token en el endpoint OAuth.
    async fn request_access_token(
        &self,
        refresh_token: &str,
    ) -> Result<(String, Duration), String> {
        self.wait_api_turn().await;

        let response = self
            .client
            .post(OAUTH_TOKEN_URL)
            .header(USER_AGENT, PIXIV_USER_AGENT)
            .header("App-OS", PIXIV_APP_OS)
            .header("App-OS-Version", PIXIV_APP_OS_VERSION)
            .header("App-Version", PIXIV_APP_VERSION)
            .header(REFERER, PIXIV_REFERER)
            .header(ACCEPT, "application/json")
            .form(&[
                ("client_id", PIXIV_CLIENT_ID),
                ("client_secret", PIXIV_CLIENT_SECRET),
                ("grant_type", "refresh_token"),
                ("include_policy", "true"),
                ("refresh_token", refresh_token),
            ])
            .send()
            .await
            .map_err(|error| {
                format!(
                    "No se pudo conectar con Pixiv para renovar la sesión: {}",
                    reqwest_error_text(&error)
                )
            })?;

        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            let reason = summarize_oauth_error(&body);
            let detail = match reason {
                Some(message) if message.to_ascii_lowercase().contains("invalid_grant") => {
                    "refresh_token inválido o expirado".to_string()
                }
                Some(message) => message,
                None => "sin detalles adicionales".to_string(),
            };
            return Err(format!(
                "Pixiv rechazó la autenticación (HTTP {}): {detail}",
                status.as_u16()
            ));
        }

        let envelope: TokenEnvelope = response.json().await.map_err(|error| {
            format!(
                "Pixiv devolvió una respuesta de autenticación inválida: {}",
                reqwest_error_text(&error)
            )
        })?;
        let payload = parse_token_payload(envelope)?;
        let access_token = payload.access_token;
        let ttl_secs = payload
            .expires_in
            .unwrap_or(3600)
            .saturating_sub(TOKEN_EXPIRY_MARGIN_SECS)
            .max(1);
        Ok((access_token, Duration::from_secs(ttl_secs)))
    }

    /// Realiza un GET autenticado a la API de Pixiv y deserializa la respuesta.
    /// Ante HTTP 429 reintenta con Retry-After/backoff y emite progreso en vivo.
    async fn api_get_json<T: DeserializeOwned>(
        &self,
        url: &str,
        access_token: &str,
        progress: Option<&ResolveContext>,
    ) -> Result<T, String> {
        let mut rate_limit_retries = 0usize;
        loop {
            if progress.is_some_and(ResolveContext::is_cancelled) {
                return Err(RESOLVE_CANCELLED_MESSAGE.to_string());
            }
            self.wait_api_turn().await;

            let response = self
                .client
                .get(url)
                .header(AUTHORIZATION, format!("Bearer {access_token}"))
                .header(USER_AGENT, PIXIV_USER_AGENT)
                .header(REFERER, PIXIV_REFERER)
                .header("App-OS", PIXIV_APP_OS)
                .header("App-OS-Version", PIXIV_APP_OS_VERSION)
                .header("App-Version", PIXIV_APP_VERSION)
                .header(ACCEPT, "application/json")
                .send()
                .await
                .map_err(|error| {
                    format!(
                        "Error de red al consultar la API de Pixiv: {}",
                        reqwest_error_text(&error)
                    )
                })?;

            let status = response.status();
            if status == StatusCode::TOO_MANY_REQUESTS
                && rate_limit_retries < MAX_RATE_LIMIT_RETRIES
            {
                let retry_after = response
                    .headers()
                    .get("retry-after")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string);
                let delay =
                    retry_delay_after_rate_limit(rate_limit_retries, retry_after.as_deref());
                drop(response);
                if let Some(context) = progress {
                    let subject = context.resolve_message.as_deref().unwrap_or("URL");
                    let wait_message = format!("{subject} · {} s", delay.as_secs());
                    context.report_progress(Some(&wait_message), None);
                    if !context.wait_or_cancel(delay).await {
                        return Err(RESOLVE_CANCELLED_MESSAGE.to_string());
                    }
                } else {
                    tokio::time::sleep(delay).await;
                }
                rate_limit_retries += 1;
                continue;
            }

            if !status.is_success() {
                if status == StatusCode::UNAUTHORIZED {
                    // El token cacheado ya no sirve: se descarta para renovarlo después.
                    self.token_cache.write().await.take();
                }
                let message = match status {
                    StatusCode::UNAUTHORIZED => {
                        "Pixiv rechazó el token de acceso (HTTP 401). Vuelve a intentarlo para renovarlo."
                            .to_string()
                    }
                    StatusCode::FORBIDDEN => {
                        "Pixiv denegó el acceso al recurso (HTTP 403). Verifica que la obra o el perfil sean públicos."
                            .to_string()
                    }
                    StatusCode::NOT_FOUND => {
                        "Pixiv no encontró la obra o el perfil solicitado (HTTP 404).".to_string()
                    }
                    StatusCode::TOO_MANY_REQUESTS => RATE_LIMIT_ERROR_MESSAGE.to_string(),
                    other => format!("Pixiv respondió con un error (HTTP {}).", other.as_u16()),
                };
                return Err(message);
            }

            return response.json::<T>().await.map_err(|error| {
                format!(
                    "Pixiv devolvió una respuesta inesperada: {}",
                    reqwest_error_text(&error)
                )
            });
        }
    }

    /// Resuelve una obra: las Ugoira consultan sus metadatos y el resto se
    /// convierte en tareas de imagen directamente.
    async fn tasks_for_illust(
        &self,
        illust: &Illust,
        dest_dir: &Path,
        access_token: &str,
        progress: Option<&ResolveContext>,
    ) -> Result<Vec<DownloadTask>, String> {
        if illust.is_ugoira() {
            self.resolve_ugoira(illust, dest_dir, access_token, progress)
                .await
        } else {
            Ok(build_tasks_for_illust(illust, dest_dir))
        }
    }

    async fn resolve_ugoira(
        &self,
        illust: &Illust,
        dest_dir: &Path,
        access_token: &str,
        progress: Option<&ResolveContext>,
    ) -> Result<Vec<DownloadTask>, String> {
        let url = format!("{API_BASE}/v1/ugoira/metadata?illust_id={}", illust.id);
        let response: UgoiraMetadataResponse =
            self.api_get_json(&url, access_token, progress).await?;
        let (zip_url, frames) = ugoira_metadata_parts(response.ugoira_metadata)?;
        Ok(vec![build_ugoira_task(illust, &zip_url, frames, dest_dir)])
    }

    async fn resolve_artwork(
        &self,
        illust_id: u64,
        dest_dir: &Path,
        access_token: &str,
        progress: Option<&ResolveContext>,
    ) -> Result<Vec<DownloadTask>, String> {
        let url = format!("{API_BASE}/v1/illust/detail?illust_id={illust_id}");
        let response: IllustDetailResponse =
            self.api_get_json(&url, access_token, progress).await?;
        let tasks = self
            .tasks_for_illust(&response.illust, dest_dir, access_token, progress)
            .await?;
        if tasks.is_empty() {
            return Err(format!(
                "La obra {illust_id} no contiene imágenes descargables."
            ));
        }
        Ok(tasks)
    }

    async fn resolve_user(
        &self,
        user_id: u64,
        dest_dir: &Path,
        access_token: &str,
        progress: Option<&ResolveContext>,
    ) -> Result<Vec<DownloadTask>, String> {
        let mut tasks = Vec::new();
        let mut seen_artworks = HashSet::new();
        let mut pages_fetched = 0usize;

        for kind in ["illust", "manga"] {
            let first_url =
                format!("{API_BASE}/v1/user/illusts?user_id={user_id}&type={kind}&filter=for_ios");
            let mut next_url = Some(first_url);
            let mut seen_urls = HashSet::new();

            while let Some(page_url) = next_url.take() {
                if !is_valid_next_url(&page_url) {
                    return Err(
                        "Pixiv devolvió un next_url con un destino no permitido.".to_string()
                    );
                }
                if !seen_urls.insert(page_url.clone()) {
                    break;
                }
                pages_fetched += 1;
                if pages_fetched > MAX_PROFILE_PAGES {
                    return Err(format!(
                        "El perfil supera el límite de {MAX_PROFILE_PAGES} páginas; la descarga se canceló para evitar un bucle."
                    ));
                }
                if progress.is_some_and(ResolveContext::is_cancelled) {
                    return Err(RESOLVE_CANCELLED_MESSAGE.to_string());
                }
                if pages_fetched > 1 {
                    // Pausa cortés adicional entre páginas de perfiles grandes.
                    let delay = Duration::from_millis(PIXIV_PROFILE_PAGE_DELAY_MS);
                    if let Some(context) = progress {
                        if !context.wait_or_cancel(delay).await {
                            return Err(RESOLVE_CANCELLED_MESSAGE.to_string());
                        }
                    } else {
                        tokio::time::sleep(delay).await;
                    }
                }

                let page: UserIllustsResponse =
                    match self.api_get_json(&page_url, access_token, progress).await {
                        Ok(page) => page,
                        Err(error) => match handle_profile_fetch_error(&mut tasks, error) {
                            Ok(partial) => {
                                warn_partial_profile(progress, user_id, partial.len());
                                return Ok(partial);
                            }
                            Err(error) => return Err(error),
                        },
                    };

                for illust in page.illusts.unwrap_or_default().iter() {
                    if progress.is_some_and(ResolveContext::is_cancelled) {
                        return Err(RESOLVE_CANCELLED_MESSAGE.to_string());
                    }
                    if !seen_artworks.insert(illust.id) {
                        continue;
                    }
                    let mut built = match self
                        .tasks_for_illust(illust, dest_dir, access_token, progress)
                        .await
                    {
                        Ok(built) => built,
                        Err(error) => match handle_profile_fetch_error(&mut tasks, error) {
                            Ok(partial) => {
                                warn_partial_profile(progress, user_id, partial.len());
                                return Ok(partial);
                            }
                            Err(error) => return Err(error),
                        },
                    };
                    if built.is_empty() {
                        // Algunas respuestas de listado omiten las URLs originales;
                        // en ese caso se consulta el detalle de la obra.
                        let detail_url =
                            format!("{API_BASE}/v1/illust/detail?illust_id={}", illust.id);
                        let detail: IllustDetailResponse =
                            match self.api_get_json(&detail_url, access_token, progress).await {
                                Ok(detail) => detail,
                                Err(error) => match handle_profile_fetch_error(&mut tasks, error) {
                                    Ok(partial) => {
                                        warn_partial_profile(progress, user_id, partial.len());
                                        return Ok(partial);
                                    }
                                    Err(error) => return Err(error),
                                },
                            };
                        built = match self
                            .tasks_for_illust(&detail.illust, dest_dir, access_token, progress)
                            .await
                        {
                            Ok(built) => built,
                            Err(error) => match handle_profile_fetch_error(&mut tasks, error) {
                                Ok(partial) => {
                                    warn_partial_profile(progress, user_id, partial.len());
                                    return Ok(partial);
                                }
                                Err(error) => return Err(error),
                            },
                        };
                    }
                    tasks.extend(built);
                }

                if let Some(context) = progress {
                    context.report_progress(None, Some(tasks.len()));
                }

                next_url = page
                    .next_url
                    .map(|url| url.trim().to_string())
                    .filter(|url| !url.is_empty());
            }
        }

        if tasks.is_empty() {
            return Err(format!(
                "El artista {user_id} no tiene ilustraciones descargables."
            ));
        }
        Ok(tasks)
    }

    async fn resolve_tasks_internal(
        &self,
        url: &str,
        dest_dir: &str,
        auth_token: Option<&str>,
        progress: Option<&ResolveContext>,
    ) -> Result<Vec<DownloadTask>, String> {
        if progress.is_some_and(ResolveContext::is_cancelled) {
            return Err(RESOLVE_CANCELLED_MESSAGE.to_string());
        }
        let target = parse_pixiv_url(url)
            .ok_or_else(|| "La URL no corresponde a una obra o perfil de Pixiv.".to_string())?;

        let dest_dir = dest_dir.trim();
        if dest_dir.is_empty() {
            return Err(
                "Selecciona una carpeta de destino antes de agregar descargas.".to_string(),
            );
        }

        let refresh_token = auth_token
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .ok_or_else(|| {
                "Pixiv requiere un refresh_token. Configúralo en Ajustes.".to_string()
            })?;

        let access_token = self.access_token(refresh_token).await?;
        let destination = Path::new(dest_dir);

        match target {
            PixivTarget::Artwork(illust_id) => {
                self.resolve_artwork(illust_id, destination, &access_token, progress)
                    .await
            }
            PixivTarget::User(user_id) => {
                self.resolve_user(user_id, destination, &access_token, progress)
                    .await
            }
        }
    }
}

impl Default for PixivProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlatformProvider for PixivProvider {
    fn name(&self) -> &'static str {
        "Pixiv"
    }

    fn can_handle(&self, url: &str) -> bool {
        parse_pixiv_url(url).is_some()
    }

    async fn resolve_tasks(
        &self,
        url: &str,
        dest_dir: &str,
        auth_token: Option<&str>,
    ) -> Result<Vec<DownloadTask>, String> {
        self.resolve_tasks_internal(url, dest_dir, auth_token, None)
            .await
    }

    async fn resolve_tasks_with_context(
        &self,
        url: &str,
        dest_dir: &str,
        auth_token: Option<&str>,
        _x_session: Option<&crate::models::XSession>,
        context: &ResolveContext,
    ) -> Result<Vec<DownloadTask>, String> {
        self.resolve_tasks_internal(url, dest_dir, auth_token, Some(context))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_artwork_urls() {
        assert_eq!(
            parse_pixiv_url("https://www.pixiv.net/artworks/123456"),
            Some(PixivTarget::Artwork(123456))
        );
        assert_eq!(
            parse_pixiv_url("https://pixiv.net/artworks/42/"),
            Some(PixivTarget::Artwork(42))
        );
        assert_eq!(
            parse_pixiv_url("https://www.pixiv.net/en/artworks/987654?utm_source=test#top"),
            Some(PixivTarget::Artwork(987654))
        );
        assert_eq!(
            parse_pixiv_url("http://touch.pixiv.net/artworks/77"),
            Some(PixivTarget::Artwork(77))
        );
    }

    #[test]
    fn detects_user_profile_urls() {
        assert_eq!(
            parse_pixiv_url("https://www.pixiv.net/users/555"),
            Some(PixivTarget::User(555))
        );
        assert_eq!(
            parse_pixiv_url("https://www.pixiv.net/en/users/555/illustrations?lang=en"),
            Some(PixivTarget::User(555))
        );
        assert_eq!(
            parse_pixiv_url("https://www.pixiv.net/ja/users/1/manga"),
            Some(PixivTarget::User(1))
        );
    }

    #[test]
    fn rejects_unsupported_or_unsafe_urls() {
        let unsupported = [
            "",
            "no es una url",
            "https://www.pixiv.net/",
            "https://www.pixiv.net/artworks/",
            "https://www.pixiv.net/artworks/abc",
            "https://www.pixiv.net/artworks/123abc",
            "https://www.pixiv.net/artworks/0",
            "https://www.pixiv.net/users/",
            "https://www.pixiv.net/illustrations/123",
            "https://example.com/artworks/123",
            "https://evilpixiv.net/artworks/123",
            "https://www.pixiv.net.evil.example/artworks/123",
            "https://www.pixiv.net@evil.example/artworks/123",
            "ftp://www.pixiv.net/artworks/123",
            "javascript:alert(1)//pixiv.net/artworks/1",
            "https://twitter.com/usuario/status/123",
            "https://www.pixiv.net/artworks/999999999999999999999999999999",
        ];
        for url in unsupported {
            assert_eq!(parse_pixiv_url(url), None, "no debería aceptar {url}");
        }
    }

    #[test]
    fn provider_can_handle_matches_parser() {
        let provider = PixivProvider::new();
        assert!(provider.can_handle("https://www.pixiv.net/artworks/1"));
        assert!(provider.can_handle("https://www.pixiv.net/users/2/illustrations"));
        assert!(!provider.can_handle("https://example.com/users/2"));
        assert_eq!(provider.name(), "Pixiv");
    }

    #[test]
    fn sanitizes_invalid_windows_characters() {
        assert_eq!(
            sanitize_component("a<b>c:d\"e/f\\g|h?i*j", "sin_titulo"),
            "a_b_c_d_e_f_g_h_i_j"
        );
        assert_eq!(
            sanitize_component("linea\nuno\tdos", "sin_titulo"),
            "linea_uno_dos"
        );
    }

    #[test]
    fn sanitizes_reserved_names_and_empty_components() {
        assert_eq!(sanitize_component("CON", "sin_titulo"), "_CON");
        assert_eq!(sanitize_component("con.txt", "sin_titulo"), "_con.txt");
        assert_eq!(sanitize_component("COM1", "sin_titulo"), "_COM1");
        assert_eq!(sanitize_component("lpt9.log", "sin_titulo"), "_lpt9.log");
        assert_eq!(sanitize_component("NUL", "sin_titulo"), "_NUL");
        assert_eq!(sanitize_component("  ...  ", "sin_titulo"), "sin_titulo");
        assert_eq!(sanitize_component("", "artista_7"), "artista_7");
        assert_eq!(sanitize_component("...", ""), "sin_titulo");
    }

    #[test]
    fn sanitizes_trailing_dots_spaces_and_traversal() {
        assert_eq!(sanitize_component("titulo. . .", "x"), "titulo");
        assert_eq!(sanitize_component("  mi carpeta  ", "x"), "mi carpeta");
        let traversal = sanitize_component("../../etc/passwd", "x");
        assert!(!traversal.is_empty());
        assert!(!traversal.contains('/'));
        assert!(!traversal.contains('\\'));
        assert!(!traversal.starts_with(".."));
    }

    #[test]
    fn limits_component_length() {
        let long = "á".repeat(200);
        let sanitized = sanitize_component(&long, "x");
        assert_eq!(sanitized.chars().count(), MAX_COMPONENT_CHARS);
        assert!(sanitized.chars().all(|ch| ch == 'á'));
    }

    #[test]
    fn builds_safe_page_file_names() {
        let single = build_file_name("Obra: especial / 1", 12345, 1, 1, "jpg");
        assert_eq!(single, "Obra_ especial _ 1_12345.jpg");

        let second_page = build_file_name("Álbum", 77, 2, 5, "png");
        assert_eq!(second_page, "Álbum_77_p02.png");
        assert!(!second_page.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*']));
    }

    #[test]
    fn extracts_safe_extensions() {
        assert_eq!(
            extension_from_url("https://i.pximg.net/img/abc_p0.png?foo=1"),
            Some("png".to_string())
        );
        assert_eq!(
            extension_from_url("https://i.pximg.net/img/abc_p0.JPG#frag"),
            Some("jpg".to_string())
        );
        assert_eq!(extension_from_url("https://i.pximg.net/img/abc"), None);
        assert_eq!(
            extension_from_url("https://i.pximg.net/img/abc.too-long"),
            None
        );
    }

    #[test]
    fn builds_tasks_with_headers_and_sanitized_paths() {
        let illust = Illust {
            id: 9001,
            kind: None,
            title: "Título: con / símbolos?".to_string(),
            user: Some(IllustUser {
                id: 55,
                name: "Artista: Uno".to_string(),
            }),
            meta_single_page: Some(MetaSinglePage {
                original_image_url: Some("https://i.pximg.net/img/9001_p0.jpg".to_string()),
            }),
            meta_pages: None,
            image_urls: None,
        };
        let tasks = build_tasks_for_illust(&illust, Path::new("C:\\Descargas"));
        assert_eq!(tasks.len(), 1);
        let task = &tasks[0];
        assert_eq!(task.provider, "Pixiv");
        assert_eq!(task.page, 1);
        assert_eq!(task.page_count, 1);
        assert_eq!(task.courtesy_delay_ms, PIXIV_COURTESY_DELAY_MS);
        assert_eq!(
            task.headers.get("Referer").map(String::as_str),
            Some("https://app-api.pixiv.net/")
        );
        assert!(task
            .headers
            .get("User-Agent")
            .is_some_and(|agent| agent.starts_with("PixivAndroidApp/")));
        assert_eq!(task.file_name, "Título_ con _ símbolos__9001.jpg");
        assert!(task.dest_path.contains("Artista_ Uno (55)"));
        assert!(task.dest_path.ends_with("Título_ con _ símbolos__9001.jpg"));
        assert_eq!(task.status, TaskStatus::Queued);
        assert_eq!(task.group_id, "pixiv-user-55");
        assert_eq!(task.group_title, "Artista: Uno");
        assert!(Path::new(&task.group_dir).ends_with(Path::new("Artista_ Uno (55)")));
        assert_eq!(
            task.thumbnail_url.as_deref(),
            Some("https://i.pximg.net/img/9001_p0.jpg")
        );
        assert!(task.thumbnail_cache_key.is_some());
    }

    #[test]
    fn builds_one_task_per_album_page() {
        let illust = Illust {
            id: 123,
            kind: Some("illust".to_string()),
            title: "Álbum".to_string(),
            user: Some(IllustUser {
                id: 8,
                name: "Pintor".to_string(),
            }),
            meta_single_page: None,
            meta_pages: Some(vec![
                MetaPage {
                    image_urls: Some(ImageUrls {
                        original: Some("https://i.pximg.net/img/123_p0.jpg".to_string()),
                        large: None,
                        medium: None,
                        square_medium: None,
                    }),
                },
                MetaPage {
                    image_urls: Some(ImageUrls {
                        original: None,
                        large: Some("https://i.pximg.net/img/123_p1.png".to_string()),
                        medium: None,
                        square_medium: None,
                    }),
                },
            ]),
            image_urls: None,
        };
        let tasks = build_tasks_for_illust(&illust, Path::new("D:\\Media"));
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].file_name, "Álbum_123_p01.jpg");
        assert_eq!(tasks[1].file_name, "Álbum_123_p02.png");
        assert_eq!(tasks[0].page_count, 2);
    }

    #[test]
    fn tolerates_null_metadata_fields_from_pixiv() {
        let response: UserIllustsResponse = serde_json::from_str(
            r#"{"illusts":[{"id":1,"title":"Obra","meta_single_page":{"original_image_url":"https://i.pximg.net/img/1_p0.jpg"},"meta_pages":null}],"next_url":null}"#,
        )
        .unwrap();
        let illusts = response.illusts.unwrap_or_default();
        assert_eq!(illusts.len(), 1);
        let tasks = build_tasks_for_illust(&illusts[0], Path::new("D:\\Descargas"));
        assert_eq!(tasks.len(), 1);

        let empty: UserIllustsResponse =
            serde_json::from_str(r#"{"illusts":null,"next_url":null}"#).unwrap();
        assert!(empty.illusts.unwrap_or_default().is_empty());
    }

    #[test]
    fn generates_valid_pkce_pair() {
        let (verifier, challenge) = generate_pkce_pair();

        let is_base64url = |value: &str| {
            !value.is_empty()
                && value
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        };

        assert_eq!(verifier.len(), 86);
        assert_eq!(challenge.len(), 43);
        assert!(
            is_base64url(&verifier),
            "verificador no base64url: {verifier}"
        );
        assert!(
            is_base64url(&challenge),
            "challenge no base64url: {challenge}"
        );
        assert!(!verifier.contains('='));
        assert!(!challenge.contains('='));

        // S256: challenge = base64url(SHA-256(verifier)) sin padding.
        let expected = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        assert_eq!(challenge, expected);

        let (second_verifier, second_challenge) = generate_pkce_pair();
        assert_ne!(verifier, second_verifier);
        assert_ne!(challenge, second_challenge);
    }

    #[test]
    fn builds_login_url_with_challenge() {
        let challenge = "abc_DEF-123";
        let url = build_login_url(challenge);
        assert_eq!(
            url,
            "https://app-api.pixiv.net/web/v1/login?code_challenge=abc_DEF-123&code_challenge_method=S256&client=pixiv-android"
        );

        let parsed = Url::parse(&url).unwrap();
        assert_eq!(parsed.host_str(), Some("app-api.pixiv.net"));
        let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        assert_eq!(
            params.get("code_challenge").map(String::as_str),
            Some(challenge)
        );
        assert_eq!(
            params.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert_eq!(
            params.get("client").map(String::as_str),
            Some("pixiv-android")
        );
    }

    #[test]
    fn extracts_auth_code_from_pixiv_redirect() {
        assert_eq!(
            extract_auth_code("pixiv://account/login?code=abc123&via=login"),
            Some("abc123".to_string())
        );
        assert_eq!(
            extract_auth_code("pixiv://account/login?via=login&code=xyz_789-ABC"),
            Some("xyz_789-ABC".to_string())
        );
        assert_eq!(
            extract_auth_code("PIXIV://ACCOUNT/login/?code=desde-mayusculas"),
            Some("desde-mayusculas".to_string())
        );
        assert_eq!(
            extract_auth_code("  pixiv://account/login?code=con%2Dguion  "),
            Some("con-guion".to_string())
        );
    }

    #[test]
    fn rejects_auth_code_from_other_schemes_or_invalid_callbacks() {
        assert_eq!(extract_auth_code("pixiv://account/login?via=login"), None);
        assert_eq!(extract_auth_code("pixiv://account/login?code="), None);
        assert_eq!(extract_auth_code("pixiv://account/login?code=%20"), None);
        assert_eq!(extract_auth_code("https://account/login?code=abc123"), None);
        assert_eq!(
            extract_auth_code("https://app-api.pixiv.net/callback?code=abc123"),
            None
        );
        assert_eq!(extract_auth_code("pixiv://other/login?code=abc123"), None);
        assert_eq!(extract_auth_code("pixiv://account/other?code=abc123"), None);
        assert_eq!(extract_auth_code("no es una url"), None);
        assert_eq!(extract_auth_code(""), None);
    }

    #[test]
    fn uses_current_pixiv_pkce_callback_uri() {
        assert_eq!(
            PIXIV_REDIRECT_URI,
            "https://app-api.pixiv.net/web/v1/users/auth/pixiv/callback"
        );
        assert!(!PIXIV_REDIRECT_URI.ends_with("/android/login"));
    }

    #[test]
    fn parses_token_payload_from_root_or_nested_response() {
        let root: TokenEnvelope = serde_json::from_str(
            r#"{"access_token":"acc-1","refresh_token":"ref-1","expires_in":3600}"#,
        )
        .unwrap();
        let parsed = parse_token_payload(root).unwrap();
        assert_eq!(parsed.access_token, "acc-1");
        assert_eq!(parsed.refresh_token.as_deref(), Some("ref-1"));
        assert_eq!(parsed.expires_in, Some(3600));

        let nested: TokenEnvelope = serde_json::from_str(
            r#"{"response":{"access_token":"acc-2","refresh_token":"ref-2","expires_in":1800}}"#,
        )
        .unwrap();
        let parsed = parse_token_payload(nested).unwrap();
        assert_eq!(parsed.access_token, "acc-2");
        assert_eq!(parsed.refresh_token.as_deref(), Some("ref-2"));
        assert_eq!(parsed.expires_in, Some(1800));

        let invalid: TokenEnvelope =
            serde_json::from_str(r#"{"refresh_token":"solo-ref"}"#).unwrap();
        assert!(parse_token_payload(invalid).is_err());
    }

    #[test]
    fn parses_ugoira_metadata_with_frames_and_zip_url() {
        let body = r#"{
            "ugoira_metadata": {
                "zip_urls": {
                    "square_medium": "https://i.pximg.net/img-zip-ugoira/999_square.zip",
                    "medium": "https://i.pximg.net/img-zip-ugoira/999_ugoira600x600.zip",
                    "original": "https://i.pximg.net/img-zip-ugoira/999_ugoira1920x1080.zip"
                },
                "frames": [
                    {"file": "000000.jpg", "delay": 80},
                    {"file": "000001.jpg", "delay": 120},
                    {"file": "000002.jpg", "delay": 70000}
                ]
            }
        }"#;

        let (zip_url, frames) = parse_ugoira_metadata(body).unwrap();
        assert_eq!(
            zip_url,
            "https://i.pximg.net/img-zip-ugoira/999_ugoira600x600.zip"
        );
        assert_eq!(frames.len(), 3);
        assert_eq!(
            frames[0],
            UgoiraFrame {
                file: "000000.jpg".to_string(),
                delay_ms: 80,
            }
        );
        assert_eq!(frames[1].file, "000001.jpg");
        assert_eq!(frames[1].delay_ms, 120);
        assert_eq!(frames[2].delay_ms, u16::MAX);
    }

    #[test]
    fn rejects_incomplete_ugoira_metadata() {
        let no_frames = r#"{"ugoira_metadata":{"zip_urls":{"medium":"https://i.pximg.net/999.zip"},"frames":[]}}"#;
        assert!(parse_ugoira_metadata(no_frames).is_err());

        let no_zip =
            r#"{"ugoira_metadata":{"zip_urls":{},"frames":[{"file":"000000.jpg","delay":100}]}}"#;
        assert!(parse_ugoira_metadata(no_zip).is_err());

        let blank_frame = r#"{"ugoira_metadata":{"zip_urls":{"medium":"https://i.pximg.net/999.zip"},"frames":[{"file":"  ","delay":100}]}}"#;
        assert!(parse_ugoira_metadata(blank_frame).is_err());

        assert!(parse_ugoira_metadata("no es json").is_err());
    }

    #[test]
    fn builds_ugoira_task_with_post_process() {
        let illust = Illust {
            id: 777,
            kind: Some("ugoira".to_string()),
            title: "Noche: animada".to_string(),
            user: Some(IllustUser {
                id: 12,
                name: "Animador".to_string(),
            }),
            meta_single_page: None,
            meta_pages: None,
            image_urls: None,
        };
        assert!(illust.is_ugoira());

        let frames = vec![
            UgoiraFrame {
                file: "000000.jpg".to_string(),
                delay_ms: 80,
            },
            UgoiraFrame {
                file: "000001.jpg".to_string(),
                delay_ms: 120,
            },
        ];
        let zip_url = "https://i.pximg.net/img-zip-ugoira/777_ugoira600x600.zip";
        let task = build_ugoira_task(&illust, zip_url, frames.clone(), Path::new("C:\\Descargas"));

        assert_eq!(task.provider, "Pixiv");
        assert_eq!(task.url, zip_url);
        assert_eq!(task.file_name, "Noche_ animada_777.gif");
        assert_eq!(task.group_id, "pixiv-user-12");
        assert_eq!(task.group_title, "Animador");
        assert!(Path::new(&task.group_dir).ends_with(Path::new("Animador (12)")));
        let folder = Path::new("Animador (12)");
        assert!(Path::new(&task.dest_path).ends_with(folder.join("Noche_ animada_777.zip")));
        assert_eq!(
            task.headers.get("Referer").map(String::as_str),
            Some("https://app-api.pixiv.net/")
        );
        assert!(task
            .headers
            .get("User-Agent")
            .is_some_and(|agent| agent.starts_with("PixivAndroidApp/")));

        match task.post_process.as_ref().expect("post_process Ugoira") {
            PostProcess::UgoiraToGif {
                frames: task_frames,
                output_gif_path,
            } => {
                assert_eq!(task_frames, &frames);
                assert!(Path::new(output_gif_path).ends_with(folder.join("Noche_ animada_777.gif")));
            }
        }
    }

    #[test]
    fn validates_next_url_host() {
        assert!(is_valid_next_url(
            "https://app-api.pixiv.net/v1/user/illusts?user_id=1&offset=30"
        ));
        assert!(!is_valid_next_url(
            "https://app-api.pixiv.net.evil.example/v1"
        ));
        assert!(!is_valid_next_url("http://app-api.pixiv.net/v1"));
        assert!(!is_valid_next_url("https://evil.example/v1"));
    }

    #[test]
    fn computes_retry_after_and_exponential_backoff_for_429() {
        assert_eq!(
            retry_delay_after_rate_limit(0, None),
            Duration::from_secs(3)
        );
        assert_eq!(
            retry_delay_after_rate_limit(1, None),
            Duration::from_secs(6)
        );
        assert_eq!(
            retry_delay_after_rate_limit(2, None),
            Duration::from_secs(12)
        );
        assert_eq!(
            retry_delay_after_rate_limit(50, None),
            Duration::from_secs(60)
        );
        assert_eq!(
            retry_delay_after_rate_limit(0, Some("7")),
            Duration::from_secs(7)
        );
        assert_eq!(
            retry_delay_after_rate_limit(0, Some(" 120 ")),
            Duration::from_secs(60)
        );
        assert_eq!(
            retry_delay_after_rate_limit(1, Some("valor-invalido")),
            Duration::from_secs(6)
        );
        assert_eq!(
            retry_delay_after_rate_limit(0, Some("-5")),
            Duration::from_secs(3)
        );
        assert_eq!(MAX_RATE_LIMIT_RETRIES, 3);
        assert_eq!(PIXIV_PROFILE_PAGE_DELAY_MS, 700);
    }

    #[test]
    fn preserves_already_collected_profile_tasks_on_persistent_429() {
        let illust = Illust {
            id: 4242,
            kind: Some("illust".to_string()),
            title: "Parcial".to_string(),
            user: Some(IllustUser {
                id: 9,
                name: "Artista".to_string(),
            }),
            meta_single_page: Some(MetaSinglePage {
                original_image_url: Some("https://i.pximg.net/img/4242_p0.jpg".to_string()),
            }),
            meta_pages: None,
            image_urls: None,
        };
        let mut collected = build_tasks_for_illust(&illust, Path::new("C:\\Descargas"));
        let count = collected.len();
        assert!(is_rate_limit_error(RATE_LIMIT_ERROR_MESSAGE));
        let partial =
            handle_profile_fetch_error(&mut collected, RATE_LIMIT_ERROR_MESSAGE.to_string())
                .expect("los resultados parciales deben conservarse ante 429");
        assert_eq!(partial.len(), count);
        assert!(collected.is_empty());

        let mut empty: Vec<DownloadTask> = Vec::new();
        assert!(
            handle_profile_fetch_error(&mut empty, RATE_LIMIT_ERROR_MESSAGE.to_string()).is_err()
        );

        let mut other = build_tasks_for_illust(&illust, Path::new("C:\\Descargas"));
        let error = handle_profile_fetch_error(&mut other, "HTTP 500".to_string())
            .expect_err("un error distinto de 429 no debe devolver parciales");
        assert!(error.contains("500"));
        assert_eq!(other.len(), count);
    }
}
