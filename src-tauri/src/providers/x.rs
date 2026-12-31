//! Proveedor de X / Twitter.
//!
//! - Posts individuales (/status/ID): metadatos públicos vía fxtwitter con
//!   respaldo en el endpoint de sindicación de Twitter. No requieren sesión.
//! - Perfiles (/usuario o /usuario/media) y búsquedas (/search?q=...): galería
//!   de medios vía GraphQL de X usando las cookies de sesión (auth_token + ct0)
//!   guardadas en la app.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use regex::Regex;
use reqwest::header::{ACCEPT, AUTHORIZATION, COOKIE, USER_AGENT};
use reqwest::{Client, RequestBuilder, StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Mutex;
use url::Url;
use uuid::Uuid;

use crate::core::downloader::emit_log;
use crate::models::{now_unix_secs, DownloadTask, TaskStatus, XSession};
use crate::providers::hosters::validate_extracted_https_url;
use crate::providers::pixiv::sanitize_component;
use crate::providers::{PlatformProvider, ResolveContext};

const FXTWITTER_API: &str = "https://api.fxtwitter.com/status";
const VXTWITTER_API: &str = "https://api.vxtwitter.com/Twitter/status";
const SYNDICATION_API: &str = "https://cdn.syndication.twimg.com/tweet-result";
const X_USER_AGENT: &str =
    "MediaGlass/0.1 (Windows desktop downloader; public metadata via fxtwitter)";
const X_REFERER: &str = "https://x.com/";
const X_WEB_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const X_WEB_BEARER: &str = "Bearer AAAAAAAAAAAAAAAAAAAAANRILgAAAAAAnNwIzUejRCOuH5E6I8xnZz4puTs%3D1Zv7ttfk8LF81IUq16cHjhLTvJu4FA33AGWWjCpTnA";
const GQL_URL: &str = "https://x.com/i/api/graphql";
const X_HOME_URL: &str = "https://x.com/home";
const X_SEARCH_PAGE_URL: &str = "https://x.com/search?q=media&f=live";
const X_BUNDLES_BASE_URL: &str = "https://abs.twimg.com/";
const QUERY_ID_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_X_BUNDLES_TO_SCAN: usize = 12;
// Query IDs públicos usados por el cliente web de X (actualizados en twscrape).
const OP_USER_BY_SCREEN_NAME: &str = "AMIBMjtxEEATh4z8V9GtRg/UserByScreenName";
const OP_USER_MEDIA: &str = "o3AFZstutfMe1EMu7T_Rqg/UserMedia";
const OP_TWEET_RESULT_BY_REST_ID: &str = "7xflPyRi8vB7cW1f6X4z2A/TweetResultByRestId";
const OP_TWEET_DETAIL: &str = "xd_EMdYvB9hfZsZz8v9r6g/TweetDetail";
const OP_SEARCH_TIMELINE: &str = "sWZ1gDRWJeyq091NSuyu8A/SearchTimeline";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const X_COURTESY_DELAY_MS: u64 = 250;
const X_PROFILE_COURTESY_DELAY_MS: u64 = 1_000;
const MAX_PROFILE_PAGES: usize = 250;
const MAX_CONSECUTIVE_EMPTY_PAGES: usize = 3;

/// Mensaje exacto cuando la publicación no tiene medios descargables.
const EMPTY_MEDIA_ERROR: &str =
    "Esta publicación de X no contiene imágenes ni videos descargables.";

/// Mensaje exacto cuando se pide un perfil sin sesión de X configurada.
pub const X_LOGIN_REQUIRED_ERROR: &str =
    "Para descargar perfiles completos de X necesitas iniciar sesión en Configuración > X / Twitter.";

/// Mensaje accionable cuando se pide una búsqueda de X sin sesión configurada.
pub const X_SEARCH_LOGIN_REQUIRED_ERROR: &str =
    "Para descargar medios de búsquedas de X necesitas iniciar sesión en Configuración > X / Twitter.";

/// Mensaje accionable cuando un post restringido falla sin sesión de X.
pub const X_STATUS_RESTRICTED_LOGIN_ERROR: &str =
    "No se pudo acceder a esta publicación de X; puede estar restringida por edad o pertenecer a una cuenta privada. Conecta tu cuenta de X en Configuración > Cuentas para descargarla.";

/// Rutas del sistema que nunca deben interpretarse como perfiles.
const X_RESERVED_ROUTES: &[&str] = &[
    "home",
    "explore",
    "notifications",
    "messages",
    "settings",
    "search",
    "i",
    "compose",
    "login",
    "logout",
    "signup",
    "flow",
    "intent",
    "share",
    "hashtag",
    "bookmarks",
    "lists",
    "communities",
    "premium",
    "verified",
    "tos",
    "privacy",
    "jobs",
    "download",
    "account",
    "oauth",
    "about",
];

/// Recurso de X identificado a partir de una URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XTarget {
    Status(u64),
    Profile { handle: String, media_only: bool },
    Search { query: String, product: String },
}

/// Traduce el parámetro f de una URL de búsqueda de X al producto GraphQL.
fn search_product_from_param(f: Option<&str>) -> &'static str {
    match f.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "live" => "Latest",
        "media" | "photos" | "videos" => "Media",
        "user" | "people" => "People",
        "list" | "lists" => "Lists",
        _ => "Top",
    }
}

fn is_x_host(host: &str) -> bool {
    matches!(
        host.to_ascii_lowercase().as_str(),
        "x.com"
            | "www.x.com"
            | "mobile.x.com"
            | "twitter.com"
            | "www.twitter.com"
            | "mobile.twitter.com"
    )
}

/// Interpreta una URL de X/Twitter: posts (/status/ID) o perfiles.
///
/// Para perfiles acepta /<usuario>, /<usuario>/media y el prefijo @ en el
/// usuario. Excluye rutas reservadas del sistema (home, explore, settings...).
pub fn parse_x_url(url: &str) -> Option<XTarget> {
    let parsed = Url::parse(url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !is_x_host(&host) {
        return None;
    }

    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.is_empty() {
        return None;
    }

    // 1) Posts individuales: /usuario/status/ID, /i/web/status/ID, etc.
    if let Some(status_position) = segments
        .iter()
        .position(|segment| segment.eq_ignore_ascii_case("status"))
    {
        let id_segment = segments.get(status_position + 1)?;
        if id_segment.is_empty() || !id_segment.chars().all(|ch| ch.is_ascii_digit()) {
            return None;
        }
        let tweet_id = id_segment.parse::<u64>().ok()?;
        return if tweet_id == 0 {
            None
        } else {
            Some(XTarget::Status(tweet_id))
        };
    }

    // 2) Búsquedas: /search?q=consulta&f=live|media|top...
    if segments.len() == 1 && segments[0].eq_ignore_ascii_case("search") {
        let mut query: Option<String> = None;
        let mut filter: Option<String> = None;
        for (key, value) in parsed.query_pairs() {
            match key.as_ref() {
                "q" => query = Some(value.trim().to_string()),
                "f" => filter = Some(value.into_owned()),
                _ => {}
            }
        }
        let query = query.filter(|value| !value.is_empty())?;
        return Some(XTarget::Search {
            query,
            product: search_product_from_param(filter.as_deref()).to_string(),
        });
    }

    // 3) Perfiles: /<usuario> o /<usuario>/media (con @ opcional).
    if segments.len() > 2 {
        return None;
    }
    let handle = segments[0].trim_start_matches('@');
    if handle.is_empty()
        || !handle
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        return None;
    }
    let handle_lower = handle.to_ascii_lowercase();
    if X_RESERVED_ROUTES.contains(&handle_lower.as_str()) {
        return None;
    }

    let media_only = match segments.get(1) {
        Some(tab) if tab.eq_ignore_ascii_case("media") => true,
        Some(_) => return None,
        None => false,
    };

    Some(XTarget::Profile {
        handle: handle_lower,
        media_only,
    })
}

/// Extrae el ID numérico de una URL de estado de X/Twitter.
#[cfg(test)]
pub fn parse_tweet_url(url: &str) -> Option<u64> {
    match parse_x_url(url)? {
        XTarget::Status(tweet_id) => Some(tweet_id),
        XTarget::Profile { .. } | XTarget::Search { .. } => None,
    }
}

fn url_has_mp4_extension(url: &str) -> bool {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    without_query.to_ascii_lowercase().ends_with(".mp4")
}

fn is_fx_mp4(container: Option<&str>, url: &str) -> bool {
    container.is_some_and(|value| value.eq_ignore_ascii_case("mp4")) || url_has_mp4_extension(url)
}

/// Garantiza la variante original de una foto de pbs.twimg.com (name=orig).
fn ensure_orig_photo_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let Ok(mut parsed) = Url::parse(trimmed) else {
        return trimmed.to_string();
    };
    let is_pbs = parsed
        .host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("pbs.twimg.com"));
    if !is_pbs {
        return trimmed.to_string();
    }

    let existing: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(key, _)| key != "name")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    {
        let mut query = parsed.query_pairs_mut();
        query.clear();
        for (key, value) in &existing {
            query.append_pair(key, value);
        }
        query.append_pair("name", "orig");
    }
    parsed.to_string()
}

/// Deriva una variante pequeña de la URL de foto de X para usarla como miniatura.
fn ensure_thumbnail_photo_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let Ok(mut parsed) = Url::parse(trimmed) else {
        return trimmed.to_string();
    };
    let is_pbs = parsed
        .host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("pbs.twimg.com"));
    if !is_pbs {
        return trimmed.to_string();
    }
    let existing: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(key, _)| key != "name")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    {
        let mut query = parsed.query_pairs_mut();
        query.clear();
        for (key, value) in &existing {
            query.append_pair(key, value);
        }
        query.append_pair("name", "small");
    }
    parsed.to_string()
}

fn photo_extension(url: &str, format_hint: Option<&str>) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let file_name = path.rsplit('/').next().unwrap_or(path);
    if let Some((_, extension)) = file_name.rsplit_once('.') {
        let extension = extension.to_ascii_lowercase();
        if matches!(extension.as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif") {
            return extension;
        }
    }
    if let Some(hint) = format_hint {
        let hint = hint.trim().trim_start_matches('.').to_ascii_lowercase();
        if matches!(hint.as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif") {
            return hint;
        }
    }
    "jpg".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum XMediaItem {
    Photo {
        url: String,
        format_hint: Option<String>,
    },
    Video {
        url: String,
        thumbnail_url: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedTweet {
    author_handle: String,
    text: String,
    media: Vec<XMediaItem>,
}

/* ----------------------------- fxtwitter ----------------------------- */

#[derive(Debug, Deserialize)]
struct FxResponse {
    #[serde(default)]
    code: Option<u16>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    tweet: Option<FxTweet>,
}

#[derive(Debug, Deserialize)]
struct FxTweet {
    #[serde(default)]
    text: String,
    #[serde(default)]
    author: FxAuthor,
    #[serde(default)]
    media: Option<FxMedia>,
}

#[derive(Debug, Default, Deserialize)]
struct FxAuthor {
    #[serde(default)]
    screen_name: String,
}

#[derive(Debug, Default, Deserialize)]
struct FxMedia {
    #[serde(default)]
    photos: Vec<FxPhoto>,
    #[serde(default)]
    videos: Vec<FxVideo>,
}

#[derive(Debug, Deserialize)]
struct FxPhoto {
    #[serde(default)]
    url: String,
    #[serde(default)]
    format: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FxVideo {
    #[serde(default)]
    url: String,
    #[serde(default, alias = "thumbnail_url", alias = "thumb")]
    thumbnail_url: Option<String>,
    #[serde(default)]
    formats: Vec<FxVideoFormat>,
}

#[derive(Debug, Deserialize)]
struct FxVideoFormat {
    #[serde(default, alias = "content_type")]
    container: Option<String>,
    #[serde(default, alias = "bit_rate")]
    bitrate: Option<u64>,
    #[serde(default, alias = "src")]
    url: String,
}

fn select_best_fx_video_from_formats(
    formats: &[FxVideoFormat],
    fallback_url: &str,
) -> Option<String> {
    let best_format = formats
        .iter()
        .filter(|format| is_fx_mp4(format.container.as_deref(), &format.url))
        .map(|format| format.url.trim())
        .filter(|url| validate_extracted_https_url(url))
        .max_by_key(|url| {
            formats
                .iter()
                .find(|format| format.url.trim() == *url)
                .and_then(|format| format.bitrate)
                .unwrap_or(0)
        });
    if let Some(url) = best_format {
        return Some(url.to_string());
    }

    let fallback = fallback_url.trim();
    if validate_extracted_https_url(fallback) {
        Some(fallback.to_string())
    } else {
        None
    }
}

fn select_best_fx_video(video: &FxVideo) -> Option<String> {
    select_best_fx_video_from_formats(&video.formats, &video.url)
}

fn parse_fxtwitter_response(body: &str) -> Result<ParsedTweet, String> {
    let response: FxResponse = serde_json::from_str(body)
        .map_err(|error| format!("fxtwitter devolvió una respuesta inválida: {error}"))?;
    let Some(tweet) = response.tweet else {
        let detail = match (response.code, response.message.as_deref()) {
            (Some(code), Some(message)) if !message.trim().is_empty() => {
                format!(" (código {code}: {})", truncate_chars(message.trim(), 140))
            }
            (Some(code), _) => format!(" (código {code})"),
            _ => String::new(),
        };
        return Err(format!("fxtwitter no devolvió la publicación{detail}."));
    };

    let mut media = Vec::new();
    if let Some(media_block) = tweet.media {
        for photo in media_block.photos {
            let url = photo.url.trim();
            if !url.is_empty() {
                let orig = ensure_orig_photo_url(url);
                if validate_extracted_https_url(&orig) {
                    media.push(XMediaItem::Photo {
                        url: orig,
                        format_hint: photo.format.filter(|value| !value.trim().is_empty()),
                    });
                }
            }
        }
        for video in media_block.videos {
            if let Some(url) = select_best_fx_video(&video) {
                let thumbnail_url = video
                    .thumbnail_url
                    .as_deref()
                    .map(ensure_thumbnail_photo_url)
                    .filter(|value| validate_extracted_https_url(value));
                media.push(XMediaItem::Video { url, thumbnail_url });
            }
        }
    }

    Ok(ParsedTweet {
        author_handle: tweet
            .author
            .screen_name
            .trim()
            .trim_start_matches('@')
            .to_string(),
        text: tweet.text,
        media,
    })
}

/* ------------------------ Respaldo VxTwitter ------------------------ */

#[derive(Debug, Default, Deserialize)]
struct VxResponse {
    #[serde(default)]
    user_screen_name: String,
    #[serde(default)]
    user_name: String,
    #[serde(default)]
    text: String,
    #[serde(default, rename = "mediaURLs", alias = "media_urls")]
    media_urls: Vec<String>,
    #[serde(default)]
    media_extended: Vec<VxMedia>,
}

#[derive(Debug, Default, Deserialize)]
struct VxMedia {
    #[serde(default, rename = "type")]
    media_type: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    thumbnail_url: Option<String>,
    #[serde(default, alias = "variants")]
    formats: Vec<FxVideoFormat>,
}

fn parse_vxtwitter_response(body: &str) -> Result<ParsedTweet, String> {
    let response: VxResponse = serde_json::from_str(body)
        .map_err(|error| format!("vxtwitter devolvió una respuesta inválida: {error}"))?;
    let mut media = Vec::new();
    for item in response.media_extended {
        match item.media_type.to_ascii_lowercase().as_str() {
            "image" | "photo" => {
                let raw = item.url.trim();
                if !raw.is_empty() {
                    let orig = ensure_orig_photo_url(raw);
                    if validate_extracted_https_url(&orig) {
                        media.push(XMediaItem::Photo {
                            url: orig,
                            format_hint: None,
                        });
                    }
                }
            }
            "video" | "gif" => {
                if let Some(url) = select_best_fx_video_from_formats(&item.formats, &item.url) {
                    let thumbnail_url = item
                        .thumbnail_url
                        .as_deref()
                        .map(ensure_thumbnail_photo_url)
                        .filter(|value| validate_extracted_https_url(value));
                    media.push(XMediaItem::Video { url, thumbnail_url });
                }
            }
            _ => {}
        }
    }
    if media.is_empty() {
        for raw in response.media_urls {
            let url = raw.trim();
            if url.is_empty() {
                continue;
            }
            let orig = ensure_orig_photo_url(url);
            if validate_extracted_https_url(&orig) {
                media.push(XMediaItem::Photo {
                    url: orig,
                    format_hint: None,
                });
            }
        }
    }
    let handle = if response.user_screen_name.trim().is_empty() {
        response.user_name.trim().trim_start_matches('@')
    } else {
        response.user_screen_name.trim().trim_start_matches('@')
    };
    Ok(ParsedTweet {
        author_handle: handle.to_string(),
        text: response.text,
        media,
    })
}

/* --------------------- Respaldo de sindicación ---------------------- */

#[derive(Debug, Default, Deserialize)]
struct SyndicationResponse {
    #[serde(default)]
    user: Option<SyndicationUser>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    photos: Vec<SyndicationPhoto>,
    #[serde(default)]
    video: Option<SyndicationVideo>,
    #[serde(default, rename = "mediaDetails")]
    media_details: Vec<SyndicationMediaDetail>,
}

#[derive(Debug, Default, Deserialize)]
struct SyndicationUser {
    #[serde(default)]
    screen_name: String,
}

#[derive(Debug, Deserialize)]
struct SyndicationPhoto {
    #[serde(default)]
    url: String,
}

#[derive(Debug, Deserialize)]
struct SyndicationVideo {
    #[serde(default)]
    variants: Vec<SyndicationVariant>,
}

#[derive(Debug, Deserialize)]
struct SyndicationVariant {
    #[serde(default, rename = "content_type", alias = "type")]
    content_type: String,
    #[serde(default, rename = "bit_rate", alias = "bitrate")]
    bit_rate: Option<u64>,
    #[serde(default, alias = "url")]
    src: String,
}

impl SyndicationVariant {
    fn is_mp4(&self) -> bool {
        self.content_type.to_ascii_lowercase().contains("mp4") || url_has_mp4_extension(&self.src)
    }
}

#[derive(Debug, Deserialize)]
struct SyndicationMediaDetail {
    #[serde(default, rename = "media_url_https", alias = "media_url")]
    media_url: String,
    #[serde(default, rename = "type")]
    media_type: String,
    #[serde(default)]
    video_info: Option<SyndicationVideoInfo>,
}

#[derive(Debug, Deserialize)]
struct SyndicationVideoInfo {
    #[serde(default)]
    variants: Vec<SyndicationVariant>,
}

fn select_best_syndication_video(variants: &[SyndicationVariant]) -> Option<String> {
    variants
        .iter()
        .filter(|variant| variant.is_mp4())
        .filter(|variant| validate_extracted_https_url(variant.src.trim()))
        .max_by_key(|variant| variant.bit_rate.unwrap_or(0))
        .map(|variant| variant.src.trim().to_string())
}

fn parse_syndication_response(body: &str) -> Result<ParsedTweet, String> {
    let response: SyndicationResponse = serde_json::from_str(body).map_err(|error| {
        format!("La API pública de respaldo de X devolvió una respuesta inválida: {error}")
    })?;
    let SyndicationResponse {
        user,
        text,
        photos,
        video,
        media_details,
    } = response;

    let mut media = Vec::new();
    if !media_details.is_empty() {
        for detail in media_details {
            if detail.media_type.eq_ignore_ascii_case("photo") {
                let url = detail.media_url.trim();
                if !url.is_empty() {
                    let orig = ensure_orig_photo_url(url);
                    if validate_extracted_https_url(&orig) {
                        media.push(XMediaItem::Photo {
                            url: orig,
                            format_hint: None,
                        });
                    }
                }
            } else if let Some(info) = detail.video_info {
                if let Some(url) = select_best_syndication_video(&info.variants) {
                    let thumbnail_url = (!detail.media_url.trim().is_empty())
                        .then(|| ensure_thumbnail_photo_url(&detail.media_url))
                        .filter(|value| validate_extracted_https_url(value));
                    media.push(XMediaItem::Video { url, thumbnail_url });
                }
            }
        }
    } else {
        for photo in photos {
            let url = photo.url.trim();
            if !url.is_empty() {
                let orig = ensure_orig_photo_url(url);
                if validate_extracted_https_url(&orig) {
                    media.push(XMediaItem::Photo {
                        url: orig,
                        format_hint: None,
                    });
                }
            }
        }
        if let Some(video) = video {
            if let Some(url) = select_best_syndication_video(&video.variants) {
                media.push(XMediaItem::Video {
                    url,
                    thumbnail_url: None,
                });
            }
        }
    }

    Ok(ParsedTweet {
        author_handle: user
            .unwrap_or_default()
            .screen_name
            .trim()
            .trim_start_matches('@')
            .to_string(),
        text,
        media,
    })
}

/// Token público que usa el endpoint de sindicación de Twitter (equivalente
/// al algoritmo de react-tweet: ((id / 1e15) * PI) en base 36 sin 0 ni punto).
fn syndication_token(tweet_id: u64) -> String {
    let value = (tweet_id as f64 / 1e15) * std::f64::consts::PI;
    let mut output = String::new();

    let mut integer = value.trunc() as u64;
    if integer == 0 {
        output.push('0');
    } else {
        let mut digits = Vec::new();
        while integer > 0 {
            digits.push(char::from_digit((integer % 36) as u32, 36).unwrap_or('0'));
            integer /= 36;
        }
        for digit in digits.into_iter().rev() {
            output.push(digit);
        }
    }

    let mut fraction = value.fract();
    for _ in 0..12 {
        fraction *= 36.0;
        let digit = fraction.trunc().clamp(0.0, 35.0) as u32;
        output.push(char::from_digit(digit, 36).unwrap_or('0'));
        fraction -= f64::from(digit);
        if fraction <= 1e-12 {
            break;
        }
    }

    let token: String = output
        .chars()
        .filter(|ch| *ch != '0' && *ch != '.')
        .collect();
    if token.is_empty() {
        "1".to_string()
    } else {
        token
    }
}

/* --------------------------- Tareas y textos ------------------------- */

fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value.to_string()
    } else {
        let mut shortened: String = value.chars().take(max_chars).collect();
        shortened.push('…');
        shortened
    }
}

fn build_tweet_title(text: &str, handle: &str) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        if handle.is_empty() {
            "Publicación de X".to_string()
        } else {
            format!("Publicación de @{handle}")
        }
    } else {
        truncate_chars(&normalized, 90)
    }
}

fn x_download_headers() -> HashMap<String, String> {
    HashMap::from([
        ("User-Agent".to_string(), X_USER_AGENT.to_string()),
        ("Referer".to_string(), X_REFERER.to_string()),
    ])
}

/// Construye las tareas de descarga de un tweet a partir de su handle, texto y medios.
fn tasks_for_media(
    author_handle: &str,
    tweet_text: &str,
    tweet_id: u64,
    media: Vec<XMediaItem>,
    dest_dir: &Path,
) -> Vec<DownloadTask> {
    let handle_raw = author_handle.trim().trim_start_matches('@');
    let handle_fallback = if handle_raw.is_empty() {
        "usuario_x"
    } else {
        handle_raw
    };
    let folder_handle = sanitize_component(&handle_fallback.to_ascii_lowercase(), "usuario_x");
    let folder = dest_dir.join("X").join(&folder_handle);
    let group_id = format!("x-user-{folder_handle}");
    let group_title = if handle_raw.is_empty() {
        "X".to_string()
    } else {
        format!("@{}", handle_raw.trim_start_matches('@'))
    };
    let group_dir = folder.to_string_lossy().into_owned();
    let title = build_tweet_title(tweet_text, handle_raw);
    let total = media.len();
    if total == 0 {
        return Vec::new();
    }
    let headers = x_download_headers();
    let created_at = now_unix_secs();

    let mut tasks = Vec::with_capacity(total);
    for (index, item) in media.into_iter().enumerate() {
        let page = index + 1;
        let thumbnail = match &item {
            XMediaItem::Photo { url, .. } => Some(ensure_thumbnail_photo_url(url)),
            XMediaItem::Video { thumbnail_url, .. } => thumbnail_url.clone(),
        };
        let (thumbnail_url, thumbnail_cache_key) =
            crate::core::thumbnails::thumbnail_fields(thumbnail);
        let (url, extension) = match item {
            XMediaItem::Photo { url, format_hint } => {
                let extension = photo_extension(&url, format_hint.as_deref());
                (url, extension)
            }
            XMediaItem::Video { url, .. } => (url, "mp4".to_string()),
        };
        let file_name = format!("{tweet_id}_{page}.{extension}");
        let dest_path = folder.join(&file_name);

        tasks.push(DownloadTask {
            id: Uuid::new_v4().to_string(),
            provider: "X".to_string(),
            url,
            title: title.clone(),
            page: page as u32,
            page_count: total as u32,
            file_name,
            dest_path: dest_path.to_string_lossy().into_owned(),
            headers: headers.clone(),
            status: TaskStatus::Queued,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
            attempts: 0,
            courtesy_delay_ms: X_COURTESY_DELAY_MS,
            created_at,
            group_id: group_id.clone(),
            group_title: group_title.clone(),
            group_dir: group_dir.clone(),
            post_process: None,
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
        });
    }

    tasks
}

fn build_tasks(
    parsed: ParsedTweet,
    tweet_id: u64,
    dest_dir: &Path,
) -> Result<Vec<DownloadTask>, String> {
    if parsed.media.is_empty() {
        return Err(EMPTY_MEDIA_ERROR.to_string());
    }
    Ok(tasks_for_media(
        &parsed.author_handle,
        &parsed.text,
        tweet_id,
        parsed.media,
        dest_dir,
    ))
}

/* ------------------------------ Proveedor --------------------------- */

/// Proveedor de X / Twitter: posts públicos y perfiles con sesión.
#[derive(Default)]
struct QueryIdCache {
    ids: HashMap<String, String>,
    last_refresh: Option<Instant>,
}

pub struct XProvider {
    client: Client,
    api_gate: Mutex<Option<Instant>>,
    courtesy_delay: Duration,
    query_ids: Mutex<QueryIdCache>,
}

impl XProvider {
    pub fn new() -> Self {
        let client = Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .unwrap_or_else(|_| Client::new());

        Self {
            client,
            api_gate: Mutex::new(None),
            courtesy_delay: Duration::from_millis(X_PROFILE_COURTESY_DELAY_MS),
            query_ids: Mutex::new(QueryIdCache::default()),
        }
    }

    async fn cached_query_id(&self, operation_name: &str) -> Option<String> {
        let cache = self.query_ids.lock().await;
        if cache
            .last_refresh
            .is_some_and(|refreshed_at| refreshed_at.elapsed() < QUERY_ID_CACHE_TTL)
        {
            cache.ids.get(operation_name).cloned()
        } else {
            None
        }
    }

    async fn fetch_x_page_html(&self, url: &str, session: &XSession) -> Result<String, String> {
        let response = apply_x_session_page_headers(self.client.get(url), session)
            .send()
            .await
            .map_err(|error| {
                redact_x_session_error(
                    &format!("No se pudo cargar la página de X: {}", error.without_url()),
                    session,
                )
            })?;
        if !response.status().is_success() {
            return Err(format!(
                "La página de X respondió HTTP {}.",
                response.status().as_u16()
            ));
        }
        response.text().await.map_err(|error| {
            redact_x_session_error(
                &format!("No se pudo leer la página de X: {}", error.without_url()),
                session,
            )
        })
    }

    async fn refresh_query_ids(&self, session: &XSession) -> Option<HashMap<String, String>> {
        let mut candidates: Vec<String> = Vec::new();
        for page_url in [X_HOME_URL, X_SEARCH_PAGE_URL] {
            let Ok(html) = self.fetch_x_page_html(page_url, session).await else {
                continue;
            };
            for bundle_url in extract_x_main_bundle_urls(&html) {
                if !candidates.contains(&bundle_url) {
                    candidates.push(bundle_url);
                }
            }
            for chunk_url in extract_x_search_chunk_urls(&html, X_BUNDLES_BASE_URL) {
                if !candidates.contains(&chunk_url) {
                    candidates.push(chunk_url);
                }
            }
        }
        if candidates.is_empty() {
            return None;
        }
        candidates.sort_by_key(|url| x_bundle_priority(url));
        let mut discovered: HashMap<String, String> = HashMap::new();
        let mut scanned = 0usize;
        let mut next_candidate = 0usize;
        while next_candidate < candidates.len() && scanned < MAX_X_BUNDLES_TO_SCAN {
            let candidate = candidates[next_candidate].clone();
            next_candidate += 1;
            let Some(bundle_url) = validate_x_bundle_url(&candidate) else {
                continue;
            };
            let Ok(response) = self
                .client
                .get(&bundle_url)
                .header(USER_AGENT, X_WEB_USER_AGENT)
                .send()
                .await
            else {
                continue;
            };
            if !response.status().is_success() {
                continue;
            }
            let Ok(js) = response.text().await else {
                continue;
            };
            scanned += 1;
            let query_ids = extract_graphql_query_ids_from_js(&js);
            let found_search_timeline = query_ids.contains_key("SearchTimeline");
            discovered.extend(query_ids);
            if found_search_timeline {
                break;
            }
            for chunk_url in extract_x_search_chunk_urls(&js, &bundle_url) {
                if !candidates.contains(&chunk_url) {
                    candidates.insert(next_candidate, chunk_url);
                }
            }
        }
        if discovered.is_empty() {
            return None;
        }
        let mut cache = self.query_ids.lock().await;
        for (operation_name, query_id) in &discovered {
            cache.ids.insert(operation_name.clone(), query_id.clone());
        }
        cache.last_refresh = Some(Instant::now());
        Some(cache.ids.clone())
    }

    /// Serializa las consultas GraphQL de perfiles con ~1000 ms de cortesía.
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

    async fn get_json_text(&self, url: &str, source: &str) -> Result<String, String> {
        let response = self
            .client
            .get(url)
            .header(USER_AGENT, X_USER_AGENT)
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(|error| {
                format!("No se pudo conectar con {source}: {}", error.without_url())
            })?;

        let status = response.status();
        if !status.is_success() {
            return Err(format!("{source} respondió HTTP {}.", status.as_u16()));
        }

        response.text().await.map_err(|error| {
            format!(
                "No se pudo leer la respuesta de {source}: {}",
                error.without_url()
            )
        })
    }

    async fn fetch_fxtwitter(&self, tweet_id: u64) -> Result<ParsedTweet, String> {
        let url = format!("{FXTWITTER_API}/{tweet_id}");
        let body = self.get_json_text(&url, "fxtwitter").await?;
        parse_fxtwitter_response(&body)
    }

    async fn fetch_vxtwitter(&self, tweet_id: u64) -> Result<ParsedTweet, String> {
        let url = format!("{VXTWITTER_API}/{tweet_id}");
        let body = self.get_json_text(&url, "vxtwitter").await?;
        parse_vxtwitter_response(&body)
    }

    async fn fetch_syndication(&self, tweet_id: u64) -> Result<ParsedTweet, String> {
        let token = syndication_token(tweet_id);
        let url = format!("{SYNDICATION_API}?id={tweet_id}&token={token}&lang=en");
        let body = self.get_json_text(&url, "la API pública de X").await?;
        parse_syndication_response(&body)
    }

    /// Flujo público para posts individuales con fallbacks FxTwitter/VxTwitter/
    /// sindicación y respaldo autenticado si hay sesión de X.
    async fn resolve_status(
        &self,
        tweet_id: u64,
        dest_dir: &Path,
        session: Option<&XSession>,
    ) -> Result<Vec<DownloadTask>, String> {
        let mut errors: Vec<String> = Vec::new();
        let mut empty_public = false;
        match self.fetch_fxtwitter(tweet_id).await {
            Ok(tweet) if !tweet.media.is_empty() => return build_tasks(tweet, tweet_id, dest_dir),
            Ok(_) => empty_public = true,
            Err(error) => errors.push(error),
        }
        match self.fetch_vxtwitter(tweet_id).await {
            Ok(tweet) if !tweet.media.is_empty() => return build_tasks(tweet, tweet_id, dest_dir),
            Ok(_) => empty_public = true,
            Err(error) => errors.push(error),
        }
        match self.fetch_syndication(tweet_id).await {
            Ok(tweet) if !tweet.media.is_empty() => return build_tasks(tweet, tweet_id, dest_dir),
            Ok(_) => empty_public = true,
            Err(error) => errors.push(error),
        }
        if let Some(x_session) = session {
            let authenticated = self
                .fetch_tweet_authenticated(tweet_id, x_session)
                .await
                .map_err(|error| redact_x_session_error(&error, x_session))?;
            if authenticated.media.is_empty() {
                return Err(EMPTY_MEDIA_ERROR.to_string());
            }
            return build_tasks(authenticated, tweet_id, dest_dir);
        }
        if empty_public {
            return Err(EMPTY_MEDIA_ERROR.to_string());
        }
        Err(x_public_status_error_list(&errors))
    }

    /// Consulta un post individual con la sesión de X (TweetResultByRestId y TweetDetail).
    async fn fetch_tweet_authenticated(
        &self,
        tweet_id: u64,
        session: &XSession,
    ) -> Result<ParsedTweet, String> {
        let features = tweet_gql_features();
        let field_toggles = Some(json!({
            "withArticleRichContentState": true,
            "withArticlePlainText": false,
            "withGrokAnalyze": false,
            "withDisallowedReplyControls": false
        }));
        let by_id_variables = json!({
            "tweetId": tweet_id.to_string(),
            "withCommunity": false,
            "includePromotedContent": false,
            "withVoice": true
        });
        let mut last_parsed: Option<ParsedTweet> = None;
        let mut last_error: Option<String> = None;
        match self
            .gql_get(
                OP_TWEET_RESULT_BY_REST_ID,
                by_id_variables,
                features.clone(),
                field_toggles.clone(),
                session,
            )
            .await
        {
            Ok(value) => match parse_tweet_graphql_value(&value, Some(tweet_id)) {
                Ok(parsed) if !parsed.media.is_empty() => return Ok(parsed),
                Ok(parsed) => last_parsed = Some(parsed),
                Err(error) => last_error = Some(error),
            },
            Err(error) => last_error = Some(error),
        }

        let detail_variables = json!({
            "focalTweetId": tweet_id.to_string(),
            "referrer": "tweet",
            "with_rux_injections": false,
            "includePromotedContent": true,
            "withCommunity": true,
            "withQuickPromoteEligibilityTweetFields": true,
            "withBirdwatchNotes": true,
            "withVoice": true,
            "withV2Timeline": true
        });
        match self
            .gql_get(
                OP_TWEET_DETAIL,
                detail_variables,
                features,
                field_toggles,
                session,
            )
            .await
        {
            Ok(value) => match parse_tweet_graphql_value(&value, Some(tweet_id)) {
                Ok(parsed) => Ok(parsed),
                Err(error) => {
                    if let Some(parsed) = last_parsed {
                        Ok(parsed)
                    } else {
                        Err(error)
                    }
                }
            },
            Err(error) => {
                if let Some(parsed) = last_parsed {
                    Ok(parsed)
                } else if let Some(previous) = last_error {
                    Err(join_unique_x_errors(&[previous.as_str(), error.as_str()]))
                } else {
                    Err(error)
                }
            }
        }
    }

    /// Consulta GraphQL de X con las cookies de sesión (auth_token + ct0).
    async fn gql_get(
        &self,
        operation: &str,
        variables: Value,
        features: Value,
        field_toggles: Option<Value>,
        session: &XSession,
    ) -> Result<Value, String> {
        let operation_name = operation.rsplit('/').next().unwrap_or(operation);
        let mut resolved_operation = match self.cached_query_id(operation_name).await {
            Some(query_id) if !query_id.trim().is_empty() => {
                format!("{query_id}/{operation_name}")
            }
            _ => operation.to_string(),
        };
        let mut query: Vec<(&str, String)> = vec![
            ("variables", variables.to_string()),
            ("features", features.to_string()),
        ];
        if let Some(toggles) = field_toggles {
            query.push(("fieldToggles", toggles.to_string()));
        }
        let mut refreshed_query_ids = false;
        let mut refresh_404_hint: Option<String> = None;

        loop {
            self.wait_api_turn().await;
            let url = format!("{GQL_URL}/{resolved_operation}");
            let request = apply_x_session_headers(self.client.get(&url).query(&query), session);
            let response = request.send().await.map_err(|error| {
                if error.is_timeout() {
                    "X tardó demasiado en responder (tiempo de espera de 20 s agotado).".to_string()
                } else {
                    format!(
                        "No se pudo conectar con X al consultar los datos: {}",
                        error.without_url()
                    )
                }
            })?;

            let status = response.status();
            if status == StatusCode::NOT_FOUND && !refreshed_query_ids {
                refreshed_query_ids = true;
                let failed_operation = resolved_operation.clone();
                let refreshed = self.refresh_query_ids(session).await;
                let refreshed_id = refreshed.as_ref().and_then(|query_ids| {
                    query_ids
                        .get(operation_name)
                        .map(|value| value.trim())
                        .filter(|value| !value.is_empty())
                        .map(str::to_string)
                });
                if let Some(query_id) = refreshed_id {
                    let candidate = format!("{query_id}/{operation_name}");
                    if candidate != failed_operation {
                        resolved_operation = candidate;
                        continue;
                    }
                    refresh_404_hint = Some(format!(
                        "El queryId refrescado de {operation_name} ({query_id}) coincide con el que devolvió 404; no se encontró uno nuevo en los bundles de X."
                    ));
                } else if refreshed.is_some() {
                    refresh_404_hint = Some(format!(
                        "No se encontró el queryId de {operation_name} en los bundles de X."
                    ));
                } else {
                    refresh_404_hint = Some(format!(
                        "No se pudo refrescar el queryId de {operation_name} desde los bundles de X."
                    ));
                }
            }
            if !status.is_success() {
                let mut message = x_http_error_message(status);
                if status == StatusCode::NOT_FOUND {
                    if let Some(hint) = refresh_404_hint.take() {
                        message = format!("{message} {hint}");
                    } else if refreshed_query_ids {
                        message = format!(
                            "{message} El queryId refrescado de {operation_name} también devolvió HTTP 404."
                        );
                    }
                }
                return Err(redact_x_session_error(&message, session));
            }

            let value: Value = response.json().await.map_err(|error| {
                if error.is_timeout() {
                    "X tardó demasiado en responder al enviar los datos de X.".to_string()
                } else {
                    format!(
                        "X devolvió una respuesta inválida al consultar X: {}",
                        error.without_url()
                    )
                }
            })?;

            if let Some(errors) = value.get("errors").and_then(Value::as_array) {
                if !errors.is_empty() {
                    let message = errors
                        .iter()
                        .filter_map(|error| error.get("message").and_then(Value::as_str))
                        .find(|message| !message.trim().is_empty())
                        .map(|message| truncate_chars(message.trim(), 160))
                        .unwrap_or_else(|| "error desconocido".to_string());
                    return Err(format!("X devolvió un error al consultar X: {message}"));
                }
            }
            return Ok(value);
        }
    }

    /// Resuelve @handle a su ID numérico estable usando UserByScreenName.
    async fn fetch_profile_user_id(
        &self,
        handle: &str,
        session: &XSession,
    ) -> Result<(String, String), String> {
        let variables = json!({
            "screen_name": handle,
            "withSafetyModeUserFields": true
        });
        let response = self
            .gql_get(
                OP_USER_BY_SCREEN_NAME,
                variables,
                user_by_screen_name_features(),
                None,
                session,
            )
            .await?;

        let result = response.pointer("/data/user/result");
        let user_id = result
            .and_then(|user| user.get("rest_id"))
            .and_then(|value| {
                value
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| value.as_u64().map(|number| number.to_string()))
            })
            .filter(|value| !value.trim().is_empty());
        if let Some(user_id) = user_id {
            let canonical = result
                .and_then(|user| {
                    user.pointer("/legacy/screen_name")
                        .or_else(|| user.pointer("/core/screen_name"))
                        .and_then(Value::as_str)
                })
                .map(|name| name.trim().trim_start_matches('@').to_ascii_lowercase())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| handle.to_string());
            return Ok((user_id, canonical));
        }

        Err(format!(
            "No se encontró el perfil @{handle} en X (puede ser privado o no existir)."
        ))
    }

    async fn fetch_user_media_page(
        &self,
        user_id: &str,
        cursor: Option<&str>,
        session: &XSession,
    ) -> Result<Value, String> {
        let mut variables = json!({
            "userId": user_id,
            "count": 40,
            "includePromotedContent": false,
            "withClientEventToken": false,
            "withBirdwatchNotes": false,
            "withVoice": true,
            "withV2Timeline": true
        });
        if let Some(cursor) = cursor {
            if let Some(map) = variables.as_object_mut() {
                map.insert("cursor".to_string(), Value::String(cursor.to_string()));
            }
        }
        let field_toggles = json!({ "withArticlePlainText": false });
        self.gql_get(
            OP_USER_MEDIA,
            variables,
            base_gql_features(),
            Some(field_toggles),
            session,
        )
        .await
    }

    async fn fetch_search_timeline_page(
        &self,
        raw_query: &str,
        product: &str,
        cursor: Option<&str>,
        session: &XSession,
    ) -> Result<Value, String> {
        let variables = build_search_timeline_variables(raw_query, product, cursor);
        let field_toggles = json!({
            "withArticlePlainText": false,
            "withArticleRichContentState": false
        });
        self.gql_get(
            OP_SEARCH_TIMELINE,
            variables,
            tweet_gql_features(),
            Some(field_toggles),
            session,
        )
        .await
    }

    /// Descarga la galería completa de medios de un perfil paginando UserMedia
    /// y continúa con SearchTimeline por ventanas de max_id si es necesario.
    async fn resolve_profile(
        &self,
        handle: &str,
        media_only: bool,
        dest_dir: &Path,
        session: &XSession,
        context: Option<&ResolveContext>,
    ) -> Result<Vec<DownloadTask>, String> {
        let app = context.map(|context| &context.app);
        let (user_id, canonical_handle) = self.fetch_profile_user_id(handle, session).await?;
        let mut tasks = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors = HashSet::new();
        let mut seen_tweets = HashSet::new();
        let mut seen_media = HashSet::new();
        let mut oldest_tweet_id: Option<u64> = None;
        let mut consecutive_empty_pages = 0usize;
        let mut total_pages = 0usize;
        let mut reached_page_limit = false;

        while total_pages < MAX_PROFILE_PAGES {
            if context.is_some_and(ResolveContext::is_cancelled) {
                return Err("Resolución cancelada.".to_string());
            }
            let response = self
                .fetch_user_media_page(&user_id, cursor.as_deref(), session)
                .await?;
            total_pages += 1;
            let (tweets, next_cursor) = parse_user_media_page(&response);
            for tweet in &tweets {
                oldest_tweet_id = Some(
                    oldest_tweet_id.map_or(tweet.tweet_id, |oldest| oldest.min(tweet.tweet_id)),
                );
            }
            let added = ingest_profile_tweets(
                Some(&canonical_handle),
                tweets,
                dest_dir,
                &mut seen_tweets,
                &mut seen_media,
                &mut tasks,
            );
            if added == 0 {
                consecutive_empty_pages += 1;
            } else {
                consecutive_empty_pages = 0;
            }

            if let Some(context) = context {
                context.report_progress(
                    Some(&format!(
                        "X: @{canonical_handle} — página {total_pages} ({} medios)...",
                        tasks.len()
                    )),
                    Some(tasks.len()),
                );
            }
            if let Some(app) = app {
                emit_log(
                    app,
                    "info",
                    format!(
                        "🔍 Resolviendo @{canonical_handle} — página {total_pages} ({} medios encontrados)...",
                        tasks.len()
                    ),
                    None,
                );
            }

            if total_pages >= MAX_PROFILE_PAGES {
                reached_page_limit = true;
                break;
            }
            let Some(next) = profile_page_next_cursor(
                next_cursor.as_deref(),
                &mut seen_cursors,
                consecutive_empty_pages,
            ) else {
                break;
            };
            cursor = Some(next);
        }

        if !context.is_some_and(ResolveContext::is_cancelled) && total_pages < MAX_PROFILE_PAGES {
            if let Some(oldest) = oldest_tweet_id.filter(|oldest| *oldest > 1) {
                let mut search_oldest = oldest;
                let mut search_empty_pages = 0usize;
                let mut search_seen_cursors = HashSet::new();
                while total_pages < MAX_PROFILE_PAGES {
                    if context.is_some_and(ResolveContext::is_cancelled) {
                        return Err("Resolución cancelada.".to_string());
                    }
                    if search_oldest <= 1 {
                        break;
                    }
                    let raw_query =
                        build_search_timeline_query(&canonical_handle, search_oldest - 1);
                    let response = match self
                        .fetch_search_timeline_page(&raw_query, "Latest", None, session)
                        .await
                    {
                        Ok(response) => response,
                        Err(error) => {
                            let redacted = redact_x_session_error(&error, session);
                            let detail = redacted.trim().trim_end_matches('.');
                            if let Some(app) = app {
                                emit_log(
                                    app,
                                    "warn",
                                    format!(
                                        "No se pudo continuar @{canonical_handle} con SearchTimeline: {detail}. Se usarán los medios encontrados hasta ahora."
                                    ),
                                    None,
                                );
                            }
                            break;
                        }
                    };
                    total_pages += 1;
                    let previous_oldest = search_oldest;
                    let (tweets, next_cursor) = parse_search_timeline_page(&response);
                    let mut page_min: Option<u64> = None;
                    for tweet in &tweets {
                        page_min = Some(
                            page_min.map_or(tweet.tweet_id, |oldest| oldest.min(tweet.tweet_id)),
                        );
                    }
                    let added = ingest_profile_tweets(
                        Some(&canonical_handle),
                        tweets,
                        dest_dir,
                        &mut seen_tweets,
                        &mut seen_media,
                        &mut tasks,
                    );
                    let progressed = page_min.is_some_and(|min_id| min_id < previous_oldest);
                    if let Some(min_id) = page_min {
                        search_oldest = search_oldest.min(min_id);
                    }
                    let cursor_repeated = next_cursor
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .is_some_and(|value| !search_seen_cursors.insert(value.to_string()));
                    if added > 0 || progressed {
                        search_empty_pages = 0;
                    } else {
                        search_empty_pages += 1;
                    }

                    if let Some(context) = context {
                        context.report_progress(
                            Some(&format!(
                                "X: @{canonical_handle} — SearchTimeline página {total_pages} ({} medios)...",
                                tasks.len()
                            )),
                            Some(tasks.len()),
                        );
                    }
                    if let Some(app) = app {
                        emit_log(
                            app,
                            "info",
                            format!(
                                "🔍 Resolviendo @{canonical_handle} — SearchTimeline página {total_pages} ({} medios encontrados)...",
                                tasks.len()
                            ),
                            None,
                        );
                    }

                    if total_pages >= MAX_PROFILE_PAGES {
                        reached_page_limit = true;
                        break;
                    }
                    if search_empty_pages >= MAX_CONSECUTIVE_EMPTY_PAGES
                        || (cursor_repeated && !progressed)
                    {
                        break;
                    }
                }
            }
        }

        if reached_page_limit {
            if let Some(app) = app {
                emit_log(
                    app,
                    "warn",
                    format!(
                        "Se alcanzó el límite de {MAX_PROFILE_PAGES} páginas para @{canonical_handle}; se usarán los medios encontrados hasta ahora."
                    ),
                    None,
                );
            }
        }

        if tasks.is_empty() {
            let profile_kind = if media_only {
                "La galería de medios"
            } else {
                "El perfil"
            };
            return Err(format!(
                "{profile_kind} de @{canonical_handle} no contiene imágenes ni videos descargables."
            ));
        }
        Ok(tasks)
    }

    /// Descarga los medios de una búsqueda de X paginando SearchTimeline.
    async fn resolve_search(
        &self,
        query: &str,
        product: &str,
        dest_dir: &Path,
        session: &XSession,
        context: Option<&ResolveContext>,
    ) -> Result<Vec<DownloadTask>, String> {
        if matches!(product, "People" | "Lists") {
            return Err(
                "Las pestañas de usuarios o listas en búsquedas de X no contienen publicaciones con medios. Usa Destacados, Más recientes o Fotos y videos."
                    .to_string(),
            );
        }
        let app = context.map(|context| &context.app);
        let query_label = truncate_chars(query.trim(), 80);
        let mut tasks = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors = HashSet::new();
        let mut seen_tweets = HashSet::new();
        let mut seen_media = HashSet::new();
        let mut consecutive_empty_pages = 0usize;
        let mut total_pages = 0usize;
        let mut reached_page_limit = false;

        while total_pages < MAX_PROFILE_PAGES {
            if context.is_some_and(ResolveContext::is_cancelled) {
                return Err("Resolución cancelada.".to_string());
            }
            let response = match self
                .fetch_search_timeline_page(query, product, cursor.as_deref(), session)
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    let redacted = redact_x_session_error(&error, session);
                    if total_pages == 0 || tasks.is_empty() {
                        return Err(redacted);
                    }
                    let detail = redacted.trim().trim_end_matches('.');
                    if let Some(app) = app {
                        emit_log(
                            app,
                            "warn",
                            format!(
                                "No se pudo continuar la búsqueda «{query_label}» en X: {detail}. Se usarán los medios encontrados hasta ahora."
                            ),
                            None,
                        );
                    }
                    break;
                }
            };
            total_pages += 1;
            let (tweets, next_cursor) = parse_search_timeline_page(&response);
            let added = ingest_profile_tweets(
                None,
                tweets,
                dest_dir,
                &mut seen_tweets,
                &mut seen_media,
                &mut tasks,
            );
            if added == 0 {
                consecutive_empty_pages += 1;
            } else {
                consecutive_empty_pages = 0;
            }

            if let Some(context) = context {
                context.report_progress(
                    Some(&format!(
                        "X: búsqueda «{query_label}» — página {total_pages} ({} medios)...",
                        tasks.len()
                    )),
                    Some(tasks.len()),
                );
            }
            if let Some(app) = app {
                emit_log(
                    app,
                    "info",
                    format!(
                        "🔍 Resolviendo búsqueda «{query_label}» en X — página {total_pages} ({} medios encontrados)...",
                        tasks.len()
                    ),
                    None,
                );
            }

            if total_pages >= MAX_PROFILE_PAGES {
                reached_page_limit = true;
                break;
            }
            let Some(next) = profile_page_next_cursor(
                next_cursor.as_deref(),
                &mut seen_cursors,
                consecutive_empty_pages,
            ) else {
                break;
            };
            cursor = Some(next);
        }

        if reached_page_limit {
            if let Some(app) = app {
                emit_log(
                    app,
                    "warn",
                    format!(
                        "Se alcanzó el límite de {MAX_PROFILE_PAGES} páginas para la búsqueda «{query_label}» en X; se usarán los medios encontrados hasta ahora."
                    ),
                    None,
                );
            }
        }

        if tasks.is_empty() {
            return Err(format!(
                "La búsqueda «{query_label}» en X no contiene imágenes ni videos descargables."
            ));
        }
        Ok(tasks)
    }
}

impl Default for XProvider {
    fn default() -> Self {
        Self::new()
    }
}

/// Mensajes claros para respuestas HTTP que no deben reintentarse en bucle.
fn x_http_error_message(status: StatusCode) -> String {
    match status {
        StatusCode::UNAUTHORIZED => {
            "X rechazó la sesión (HTTP 401). Vuelve a iniciar sesión en Configuración > X / Twitter."
                .to_string()
        }
        StatusCode::FORBIDDEN => {
            "X denegó el acceso (HTTP 403). La cuenta puede ser privada o la sesión no tiene permisos suficientes."
                .to_string()
        }
        StatusCode::NOT_FOUND => {
            "El perfil o recurso solicitado no existe en X (HTTP 404).".to_string()
        }
        StatusCode::TOO_MANY_REQUESTS => {
            "X limitó temporalmente las solicitudes (HTTP 429). Espera unos minutos e inténtalo de nuevo."
                .to_string()
        }
        other => format!(
            "X respondió con un error al consultar X (HTTP {}).",
            other.as_u16()
        ),
    }
}

/// Extrae URLs de bundles JS principales de X alojados exclusivamente en abs.twimg.com.
fn extract_x_main_bundle_urls(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut urls: Vec<String> = Vec::new();
    for attribute in ["src=", "href="] {
        let mut cursor = 0usize;
        while let Some(relative) = lower[cursor..].find(attribute) {
            let attr_start = cursor + relative;
            if attr_start > 0 {
                let previous = lower.as_bytes()[attr_start - 1];
                if previous.is_ascii_alphanumeric() || previous == b'-' || previous == b'_' {
                    cursor = attr_start + attribute.len();
                    continue;
                }
            }
            let value_start = attr_start + attribute.len();
            cursor = value_start;
            let rest = html[value_start..].trim_start();
            let Some(first) = rest.chars().next() else {
                continue;
            };
            let raw_value = if first == '"' || first == '\'' {
                let remainder = &rest[1..];
                let Some(end) = remainder.find(first) else {
                    continue;
                };
                &remainder[..end]
            } else {
                let end = rest
                    .find(|ch: char| ch.is_whitespace() || ch == '>')
                    .unwrap_or(rest.len());
                &rest[..end]
            };
            let candidate = raw_value.trim().replace("&amp;", "&");
            if !candidate.to_ascii_lowercase().starts_with("https://") {
                continue;
            }
            if !validate_extracted_https_url(&candidate) {
                continue;
            }
            let Ok(parsed) = Url::parse(&candidate) else {
                continue;
            };
            if parsed.host_str().map(str::to_ascii_lowercase).as_deref() != Some("abs.twimg.com") {
                continue;
            }
            let path = parsed.path();
            if !(path.starts_with("/responsive-web/client-web/")
                || path.starts_with("/x-web/x-web/"))
            {
                continue;
            }
            if !urls.contains(&candidate) {
                urls.push(candidate);
            }
        }
    }
    urls
}

/// Extrae pares operationName -> queryId desde un bundle JS de X.
fn extract_graphql_query_ids_from_js(js: &str) -> HashMap<String, String> {
    let mut query_ids = HashMap::new();
    let Ok(query_first) = Regex::new(
        r#"queryId\s*:\s*["'`]([A-Za-z0-9_-]+)["'`]\s*,\s*operationName\s*:\s*["'`]([A-Za-z0-9_-]+)["'`]"#,
    ) else {
        return query_ids;
    };
    for captures in query_first.captures_iter(js) {
        if let (Some(query_id), Some(operation_name)) = (captures.get(1), captures.get(2)) {
            query_ids.insert(
                operation_name.as_str().to_string(),
                query_id.as_str().to_string(),
            );
        }
    }
    let Ok(operation_first) = Regex::new(
        r#"operationName\s*:\s*["'`]([A-Za-z0-9_-]+)["'`]\s*,\s*queryId\s*:\s*["'`]([A-Za-z0-9_-]+)["'`]"#,
    ) else {
        return query_ids;
    };
    for captures in operation_first.captures_iter(js) {
        if let (Some(operation_name), Some(query_id)) = (captures.get(1), captures.get(2)) {
            query_ids.insert(
                operation_name.as_str().to_string(),
                query_id.as_str().to_string(),
            );
        }
    }
    query_ids
}

/// Valida que una URL de bundle/chunk de X use HTTPS, el host exacto
/// abs.twimg.com y una ruta de scripts JS del cliente web.
fn validate_x_bundle_url(raw: &str) -> Option<String> {
    let candidate = raw.trim().replace("&amp;", "&");
    if !validate_extracted_https_url(&candidate) {
        return None;
    }
    let parsed = Url::parse(&candidate).ok()?;
    if parsed.scheme() != "https"
        || parsed.port().is_some()
        || parsed.host_str().map(str::to_ascii_lowercase).as_deref() != Some("abs.twimg.com")
    {
        return None;
    }
    let path = parsed.path();
    if !path.ends_with(".js") {
        return None;
    }
    if !(path.starts_with("/responsive-web/client-web/") || path.starts_with("/x-web/x-web/")) {
        return None;
    }
    Some(candidate)
}

/// Prioriza chunks de búsqueda/timeline y luego el bundle principal.
fn x_bundle_priority(url: &str) -> u8 {
    let lower = Url::parse(url)
        .map(|parsed| parsed.path().to_ascii_lowercase())
        .unwrap_or_else(|_| url.to_ascii_lowercase());
    if lower.contains("search") || lower.contains("timeline") {
        0
    } else if lower.contains("main") {
        1
    } else {
        2
    }
}

fn resolve_x_search_chunk_candidate(token: &str, base: &Url) -> Option<String> {
    let raw = token.trim();
    if raw.is_empty() || raw.starts_with("//") || raw.contains('\\') {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    let parsed = if lower.starts_with("https://") {
        Url::parse(raw).ok()?
    } else if lower.contains("://")
        || lower.starts_with("data:")
        || lower.starts_with("javascript:")
        || lower.starts_with("file:")
    {
        return None;
    } else {
        base.join(raw).ok()?
    };
    let validated = validate_x_bundle_url(parsed.as_str())?;
    let path_lower = parsed.path().to_ascii_lowercase();
    let related = ["search", "timeline", "main", "api"]
        .iter()
        .any(|keyword| path_lower.contains(keyword));
    if !related {
        return None;
    }
    Some(validated)
}

/// Extrae URLs seguras de chunks JS relacionados con Search/Timeline/main/api
/// desde HTML o desde el manifiesto de chunks de un bundle principal.
fn extract_x_search_chunk_urls(source: &str, base_url: &str) -> Vec<String> {
    let Ok(base) = Url::parse(base_url) else {
        return Vec::new();
    };
    let normalized = source
        .replace("\\/", "/")
        .replace("\\u0026", "&")
        .replace("&amp;", "&");
    let mut urls: Vec<String> = Vec::new();
    let Ok(quoted) = Regex::new(r#"["'`]([^"'`\s<>]{1,512}\.js(?:\?[^"'`\s<>]*)?)["'`]"#) else {
        return urls;
    };
    for captures in quoted.captures_iter(&normalized) {
        let Some(token) = captures.get(1) else {
            continue;
        };
        if let Some(url) = resolve_x_search_chunk_candidate(token.as_str(), &base) {
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
    }
    let Ok(absolute) = Regex::new(r#"https://[^\s"'`<>\\]+\.js(?:\?[^\s"'`<>\\]*)?"#) else {
        return urls;
    };
    for matched in absolute.find_iter(&normalized) {
        if let Some(url) = resolve_x_search_chunk_candidate(matched.as_str(), &base) {
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
    }
    urls
}

fn apply_x_session_headers(request: RequestBuilder, session: &XSession) -> RequestBuilder {
    request
        .header(USER_AGENT, X_WEB_USER_AGENT)
        .header(AUTHORIZATION, X_WEB_BEARER)
        .header("x-csrf-token", session.ct0.as_str())
        .header("x-twitter-auth-type", "OAuth2Session")
        .header("x-twitter-active-user", "yes")
        .header("x-twitter-client-language", "en")
        .header(ACCEPT, "application/json")
        .header(
            COOKIE,
            format!("auth_token={}; ct0={}", session.auth_token, session.ct0),
        )
}

fn apply_x_session_page_headers(request: RequestBuilder, session: &XSession) -> RequestBuilder {
    request
        .header(USER_AGENT, X_WEB_USER_AGENT)
        .header(AUTHORIZATION, X_WEB_BEARER)
        .header("x-csrf-token", session.ct0.as_str())
        .header("x-twitter-auth-type", "OAuth2Session")
        .header("x-twitter-active-user", "yes")
        .header("x-twitter-client-language", "en")
        .header(
            ACCEPT,
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .header(
            COOKIE,
            format!("auth_token={}; ct0={}", session.auth_token, session.ct0),
        )
}

#[async_trait]
impl PlatformProvider for XProvider {
    fn name(&self) -> &'static str {
        "X"
    }

    fn can_handle(&self, url: &str) -> bool {
        parse_x_url(url).is_some()
    }

    async fn resolve_tasks(
        &self,
        url: &str,
        dest_dir: &str,
        auth_token: Option<&str>,
    ) -> Result<Vec<DownloadTask>, String> {
        self.resolve_tasks_with_session(url, dest_dir, auth_token, None)
            .await
    }

    async fn resolve_tasks_with_session(
        &self,
        url: &str,
        dest_dir: &str,
        _auth_token: Option<&str>,
        x_session: Option<&XSession>,
    ) -> Result<Vec<DownloadTask>, String> {
        self.resolve_tasks_internal(url, dest_dir, x_session, None)
            .await
    }

    async fn resolve_tasks_with_context(
        &self,
        url: &str,
        dest_dir: &str,
        _auth_token: Option<&str>,
        x_session: Option<&XSession>,
        context: &ResolveContext,
    ) -> Result<Vec<DownloadTask>, String> {
        self.resolve_tasks_internal(url, dest_dir, x_session, Some(context))
            .await
    }
}

impl XProvider {
    async fn resolve_tasks_internal(
        &self,
        url: &str,
        dest_dir: &str,
        x_session: Option<&XSession>,
        context: Option<&ResolveContext>,
    ) -> Result<Vec<DownloadTask>, String> {
        let target = parse_x_url(url).ok_or_else(|| {
            "La URL no corresponde a una publicación, perfil o búsqueda de X/Twitter.".to_string()
        })?;
        let dest_dir = dest_dir.trim();

        match target {
            XTarget::Status(tweet_id) => {
                if dest_dir.is_empty() {
                    return Err(
                        "Selecciona una carpeta de destino antes de agregar descargas.".to_string(),
                    );
                }
                self.resolve_status(tweet_id, Path::new(dest_dir), x_session)
                    .await
            }
            XTarget::Profile { handle, media_only } => {
                let Some(session) = x_session else {
                    return Err(X_LOGIN_REQUIRED_ERROR.to_string());
                };
                if dest_dir.is_empty() {
                    return Err(
                        "Selecciona una carpeta de destino antes de agregar descargas.".to_string(),
                    );
                }
                self.resolve_profile(&handle, media_only, Path::new(dest_dir), session, context)
                    .await
            }
            XTarget::Search { query, product } => {
                let Some(session) = x_session else {
                    return Err(X_SEARCH_LOGIN_REQUIRED_ERROR.to_string());
                };
                if dest_dir.is_empty() {
                    return Err(
                        "Selecciona una carpeta de destino antes de agregar descargas.".to_string(),
                    );
                }
                self.resolve_search(&query, &product, Path::new(dest_dir), session, context)
                    .await
            }
        }
    }
}

/* ----------------------- GraphQL: parseo y features ------------------ */

fn base_gql_features() -> Value {
    json!({
        "articles_preview_enabled": true,
        "c9s_tweet_anatomy_moderator_badge_enabled": true,
        "communities_web_enable_tweet_community_results_fetch": true,
        "creator_subscriptions_quote_tweet_preview_enabled": false,
        "creator_subscriptions_tweet_preview_api_enabled": true,
        "freedom_of_speech_not_reach_fetch_enabled": true,
        "graphql_is_translatable_rweb_tweet_is_translatable_enabled": true,
        "longform_notetweets_consumption_enabled": true,
        "longform_notetweets_inline_media_enabled": true,
        "longform_notetweets_rich_text_read_enabled": true,
        "responsive_web_edit_tweet_api_enabled": true,
        "responsive_web_enhance_cards_enabled": false,
        "responsive_web_graphql_exclude_directive_enabled": true,
        "responsive_web_graphql_skip_user_profile_image_extensions_enabled": false,
        "responsive_web_grok_community_note_auto_translation_is_enabled": false,
        "responsive_web_graphql_timeline_navigation_enabled": true,
        "responsive_web_grok_imagine_annotation_enabled": false,
        "responsive_web_media_download_video_enabled": false,
        "responsive_web_profile_redirect_enabled": true,
        "responsive_web_twitter_article_tweet_consumption_enabled": true,
        "rweb_tipjar_consumption_enabled": true,
        "rweb_video_timestamps_enabled": true,
        "standardized_nudges_misinfo": true,
        "tweet_awards_web_tipping_enabled": false,
        "tweet_with_visibility_results_prefer_gql_limited_actions_policy_enabled": true,
        "tweet_with_visibility_results_prefer_gql_media_interstitial_enabled": false,
        "tweetypie_unmention_optimization_enabled": true,
        "verified_phone_label_enabled": false,
        "view_counts_everywhere_api_enabled": true,
        "profile_label_improvements_pcf_label_in_post_enabled": false,
        "subscriptions_verification_info_verified_since_enabled": true,
        "responsive_web_grok_analyze_post_followups_enabled": false,
        "responsive_web_grok_image_annotation_enabled": false,
        "responsive_web_grok_analysis_button_from_backend": false,
        "responsive_web_grok_analyze_button_fetch_trends_enabled": false,
        "responsive_web_grok_share_attachment_enabled": false,
        "premium_content_api_read_enabled": false,
        "responsive_web_jetfuel_frame": false,
        "rweb_video_screen_enabled": true,
        "responsive_web_grok_show_grok_translated_post": true
    })
}

fn with_features(mut base: Value, extra: Value) -> Value {
    if let (Some(base_map), Some(extra_map)) = (base.as_object_mut(), extra.as_object()) {
        for (key, value) in extra_map {
            base_map.insert(key.clone(), value.clone());
        }
    }
    base
}

fn user_by_screen_name_features() -> Value {
    with_features(
        base_gql_features(),
        json!({
            "highlights_tweets_tab_ui_enabled": true,
            "hidden_profile_likes_enabled": true,
            "creator_subscriptions_tweet_preview_api_enabled": true,
            "hidden_profile_subscriptions_enabled": true,
            "subscriptions_verification_info_verified_since_enabled": true,
            "subscriptions_verification_info_is_identity_verified_enabled": false,
            "responsive_web_twitter_article_notes_tab_enabled": false,
            "subscriptions_feature_can_gift_premium": false,
            "profile_label_improvements_pcf_label_in_post_enabled": false
        }),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedMediaTweet {
    tweet_id: u64,
    author_handle: Option<String>,
    text: String,
    media: Vec<XMediaItem>,
}

fn media_url(item: &XMediaItem) -> &str {
    match item {
        XMediaItem::Photo { url, .. } | XMediaItem::Video { url, .. } => url,
    }
}

fn unwrap_tweet_result(result: &Value) -> Option<&Value> {
    if result.get("__typename").and_then(Value::as_str) == Some("TweetWithVisibilityResults") {
        result
            .get("tweet")
            .filter(|tweet| tweet.get("legacy").is_some())
    } else if result.get("legacy").is_some() {
        Some(result)
    } else {
        None
    }
}

/// Recorre la respuesta GraphQL y recoge cada tweet_results.result principal.
fn collect_tweet_results(value: &Value, out: &mut Vec<Value>) {
    match value {
        Value::Object(map) => {
            for key in [
                "tweet_results",
                "tweet_result_by_rest_id",
                "tweetResultByRestId",
                "tweetResult",
            ] {
                if let Some(result) = map.get(key).and_then(|item| item.get("result")) {
                    if let Some(tweet) = unwrap_tweet_result(result) {
                        out.push(tweet.clone());
                    }
                    return;
                }
            }
            for child in map.values() {
                collect_tweet_results(child, out);
            }
        }
        Value::Array(items) => {
            for child in items {
                collect_tweet_results(child, out);
            }
        }
        _ => {}
    }
}

fn select_best_gql_video(media: &Value) -> Option<String> {
    let variants = media
        .pointer("/video_info/variants")
        .and_then(Value::as_array)?;
    variants
        .iter()
        .filter_map(|variant| {
            let content_type = variant
                .get("content_type")
                .and_then(Value::as_str)
                .unwrap_or("");
            let url = variant.get("url").and_then(Value::as_str)?.trim();
            if url.is_empty() {
                return None;
            }
            if !(content_type.eq_ignore_ascii_case("video/mp4") || url_has_mp4_extension(url)) {
                return None;
            }
            if !validate_extracted_https_url(url) {
                return None;
            }
            let bitrate = variant.get("bit_rate").and_then(Value::as_u64).unwrap_or(0);
            Some((bitrate, url.to_string()))
        })
        .max_by_key(|(bitrate, _)| *bitrate)
        .map(|(_, url)| url)
}

fn extract_media_from_legacy(legacy: &Value) -> Vec<XMediaItem> {
    let mut media = Vec::new();
    let items = legacy
        .pointer("/extended_entities/media")
        .and_then(Value::as_array)
        .or_else(|| legacy.pointer("/entities/media").and_then(Value::as_array));
    let Some(items) = items else {
        return media;
    };

    for item in items {
        match item.get("type").and_then(Value::as_str).unwrap_or("") {
            "photo" => {
                let raw = item
                    .get("media_url_https")
                    .or_else(|| item.get("media_url"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if !raw.is_empty() {
                    let orig = ensure_orig_photo_url(raw);
                    if validate_extracted_https_url(&orig) {
                        media.push(XMediaItem::Photo {
                            url: orig,
                            format_hint: None,
                        });
                    }
                }
            }
            "video" | "animated_gif" => {
                if let Some(url) = select_best_gql_video(item) {
                    let thumbnail_url = item
                        .get("media_url_https")
                        .or_else(|| item.get("media_url"))
                        .and_then(Value::as_str)
                        .map(ensure_thumbnail_photo_url)
                        .filter(|value| validate_extracted_https_url(value));
                    media.push(XMediaItem::Video { url, thumbnail_url });
                }
            }
            _ => {}
        }
    }
    media
}

/// Busca el cursor inferior (cursorType == "Bottom") en la respuesta GraphQL.
fn find_bottom_cursor(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            if map.get("cursorType").and_then(Value::as_str) == Some("Bottom") {
                if let Some(cursor) = map.get("value").and_then(Value::as_str) {
                    return Some(cursor.to_string());
                }
            }
            for child in map.values() {
                if let Some(cursor) = find_bottom_cursor(child) {
                    return Some(cursor);
                }
            }
            None
        }
        Value::Array(items) => {
            for child in items {
                if let Some(cursor) = find_bottom_cursor(child) {
                    return Some(cursor);
                }
            }
            None
        }
        _ => None,
    }
}

/// Extrae el @usuario autor de un tweet GraphQL si la respuesta lo incluye.
fn extract_tweet_author_handle(tweet: &Value) -> Option<String> {
    const AUTHOR_PATHS: &[&str] = &[
        "/core/user_results/result/legacy/screen_name",
        "/core/user_results/result/core/screen_name",
        "/user/legacy/screen_name",
        "/legacy/user_screen_name",
    ];
    for path in AUTHOR_PATHS {
        if let Some(handle) = tweet.pointer(path).and_then(Value::as_str) {
            let cleaned = handle.trim().trim_start_matches('@');
            if !cleaned.is_empty() {
                return Some(cleaned.to_string());
            }
        }
    }
    None
}

/// Extrae tweets con medios y el siguiente cursor de una página de UserMedia.
fn parse_user_media_page(response: &Value) -> (Vec<ParsedMediaTweet>, Option<String>) {
    let mut raw_tweets = Vec::new();
    collect_tweet_results(response, &mut raw_tweets);

    let mut tweets = Vec::new();
    let mut seen = HashSet::new();
    for tweet in raw_tweets {
        let Some(legacy) = tweet.get("legacy") else {
            continue;
        };
        let tweet_id = legacy
            .get("id_str")
            .and_then(Value::as_str)
            .or_else(|| tweet.get("rest_id").and_then(Value::as_str))
            .and_then(|id| id.parse::<u64>().ok());
        let Some(tweet_id) = tweet_id else {
            continue;
        };
        if !seen.insert(tweet_id) {
            continue;
        }

        let media = extract_media_from_legacy(legacy);
        if media.is_empty() {
            continue;
        }
        let author_handle = extract_tweet_author_handle(&tweet);
        let text = tweet
            .pointer("/note_tweet/note_tweet_results/result/text")
            .and_then(Value::as_str)
            .or_else(|| legacy.get("full_text").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        tweets.push(ParsedMediaTweet {
            tweet_id,
            author_handle,
            text,
            media,
        });
    }

    (tweets, find_bottom_cursor(response))
}

/// Construye la consulta de continuación por SearchTimeline usando max_id.
fn build_search_timeline_query(handle: &str, max_id: u64) -> String {
    let clean_handle = handle.trim().trim_start_matches('@');
    format!("from:{clean_handle} filter:media max_id:{max_id}")
}

/// Construye las variables GraphQL de una página de SearchTimeline.
fn build_search_timeline_variables(raw_query: &str, product: &str, cursor: Option<&str>) -> Value {
    let product = {
        let trimmed = product.trim();
        if trimmed.is_empty() {
            "Top"
        } else {
            trimmed
        }
    };
    let mut variables = json!({
        "rawQuery": raw_query,
        "count": 20,
        "product": product,
        "querySource": "typed_query",
        "withBirdwatchNotes": false,
        "withVoice": true
    });
    if let Some(cursor) = cursor.map(str::trim).filter(|value| !value.is_empty()) {
        if let Some(map) = variables.as_object_mut() {
            map.insert("cursor".to_string(), Value::String(cursor.to_string()));
        }
    }
    variables
}

/// Decide si la paginación de perfil debe continuar con el siguiente cursor.
fn profile_page_next_cursor(
    next_cursor: Option<&str>,
    seen_cursors: &mut HashSet<String>,
    consecutive_empty_pages: usize,
) -> Option<String> {
    if consecutive_empty_pages >= MAX_CONSECUTIVE_EMPTY_PAGES {
        return None;
    }
    let next = next_cursor
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    if !seen_cursors.insert(next.to_string()) {
        return None;
    }
    Some(next.to_string())
}

/// Extrae tweets con medios y cursor de una respuesta de SearchTimeline.
fn parse_search_timeline_page(response: &Value) -> (Vec<ParsedMediaTweet>, Option<String>) {
    parse_user_media_page(response)
}

/// Agrega tareas de tweets ya parseados deduplicando tweets y URLs de medios.
fn ingest_profile_tweets(
    forced_handle: Option<&str>,
    tweets: Vec<ParsedMediaTweet>,
    dest_dir: &Path,
    seen_tweets: &mut HashSet<u64>,
    seen_media: &mut HashSet<String>,
    tasks: &mut Vec<DownloadTask>,
) -> usize {
    let before = tasks.len();
    for tweet in tweets {
        if !seen_tweets.insert(tweet.tweet_id) {
            continue;
        }
        let author_handle = forced_handle
            .map(str::trim)
            .filter(|handle| !handle.is_empty())
            .map(str::to_string)
            .or_else(|| {
                tweet
                    .author_handle
                    .as_deref()
                    .map(str::trim)
                    .map(|handle| handle.trim_start_matches('@'))
                    .filter(|handle| !handle.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_default();
        let media: Vec<XMediaItem> = tweet
            .media
            .into_iter()
            .filter(|item| validate_extracted_https_url(media_url(item)))
            .filter(|item| seen_media.insert(media_url(item).to_string()))
            .collect();
        if media.is_empty() {
            continue;
        }
        tasks.extend(tasks_for_media(
            &author_handle,
            &tweet.text,
            tweet.tweet_id,
            media,
            dest_dir,
        ));
    }
    tasks.len().saturating_sub(before)
}

/// Features GraphQL para publicaciones individuales (TweetResultByRestId / TweetDetail).
fn tweet_gql_features() -> Value {
    with_features(
        base_gql_features(),
        json!({
            "creator_subscriptions_tweet_preview_api_enabled": true,
            "responsive_web_grok_analyze_post_followups_enabled": false,
            "responsive_web_grok_image_annotation_enabled": false
        }),
    )
}

/// Extrae una publicación individual de una respuesta GraphQL de X.
fn parse_tweet_graphql_value(
    response: &Value,
    expected_tweet_id: Option<u64>,
) -> Result<ParsedTweet, String> {
    let mut raw_tweets = Vec::new();
    collect_tweet_results(response, &mut raw_tweets);
    if raw_tweets.is_empty() {
        return Err("X no devolvió la publicación solicitada.".to_string());
    }
    let selected = if let Some(expected) = expected_tweet_id {
        raw_tweets
            .iter()
            .find(|tweet| graphql_tweet_id(tweet) == Some(expected))
            .or_else(|| raw_tweets.first())
    } else {
        raw_tweets.first()
    }
    .ok_or_else(|| "X no devolvió la publicación solicitada.".to_string())?;
    let legacy = selected
        .get("legacy")
        .ok_or_else(|| "La publicación de X no contiene datos legibles.".to_string())?;
    let media = extract_media_from_legacy(legacy);
    let author_handle = selected
        .pointer("/core/user_results/result/legacy/screen_name")
        .or_else(|| selected.pointer("/core/user_results/result/core/screen_name"))
        .or_else(|| selected.pointer("/legacy/user/screen_name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let text = selected
        .pointer("/note_tweet/note_tweet_results/result/text")
        .and_then(Value::as_str)
        .or_else(|| legacy.get("full_text").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    Ok(ParsedTweet {
        author_handle,
        text,
        media,
    })
}

fn graphql_tweet_id(tweet: &Value) -> Option<u64> {
    let legacy = tweet.get("legacy");
    legacy
        .and_then(|value| value.get("id_str"))
        .and_then(Value::as_str)
        .or_else(|| tweet.get("rest_id").and_then(Value::as_str))
        .and_then(|id| id.parse::<u64>().ok())
}

/// Detecta errores públicos típicos de posts NSFW/restringidos por edad.
fn looks_like_restricted_public_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("http 404")
        || lower.contains("http 403")
        || lower.contains("no devolvió la publicación")
        || lower.contains("not found")
        || lower.contains("forbidden")
        || lower.contains("age-restricted")
        || lower.contains("sensitive")
}

fn join_unique_x_errors(errors: &[&str]) -> String {
    let mut unique: Vec<&str> = Vec::new();
    for error in errors {
        let trimmed = error.trim();
        if !trimmed.is_empty() && !unique.contains(&trimmed) {
            unique.push(trimmed);
        }
    }
    unique.join(" ")
}

/// Construye el error público final, priorizando el mensaje accionable de sesión.
fn x_public_status_error_list(errors: &[String]) -> String {
    let refs: Vec<&str> = errors.iter().map(String::as_str).collect();
    let joined = join_unique_x_errors(&refs);
    if joined.is_empty() {
        return EMPTY_MEDIA_ERROR.to_string();
    }
    if looks_like_restricted_public_error(&joined) {
        return X_STATUS_RESTRICTED_LOGIN_ERROR.to_string();
    }
    format!("No se pudieron obtener los metadatos de la publicación de X. {joined}")
}

#[allow(dead_code)]
fn x_public_status_error(primary_error: Option<&str>, fallback_error: Option<&str>) -> String {
    let joined = join_unique_x_errors(&[
        primary_error.unwrap_or_default(),
        fallback_error.unwrap_or_default(),
    ]);
    if joined.is_empty() {
        return EMPTY_MEDIA_ERROR.to_string();
    }
    if looks_like_restricted_public_error(&joined) {
        return X_STATUS_RESTRICTED_LOGIN_ERROR.to_string();
    }
    format!("No se pudieron obtener los metadatos de la publicación de X. {joined}")
}

/// Evita filtrar cookies de sesión de X en mensajes de error.
fn redact_x_session_error(error: &str, session: &XSession) -> String {
    let mut redacted = error.to_string();
    for secret in [&session.auth_token, &session.ct0] {
        if !secret.is_empty() {
            redacted = redacted.replace(secret, "[redactado]");
        }
    }
    redacted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_valid_x_and_twitter_status_urls() {
        let valid = [
            ("https://x.com/usuario/status/1234567890", 1_234_567_890),
            ("https://www.x.com/usuario/status/42?s=20", 42),
            ("https://mobile.x.com/usuario/status/43/photo/1", 43),
            ("https://twitter.com/usuario/status/777", 777),
            ("https://www.twitter.com/usuario/status/778", 778),
            ("https://mobile.twitter.com/usuario/status/779", 779),
            (
                "https://x.com/i/web/status/1234567890123456789",
                1_234_567_890_123_456_789,
            ),
            ("https://twitter.com/i/web/status/555", 555),
            ("https://x.com/i/status/556", 556),
            ("https://X.com/Usuario/status/99", 99),
        ];
        for (url, expected) in valid {
            assert_eq!(
                parse_tweet_url(url),
                Some(expected),
                "debería aceptar {url}"
            );
        }
    }

    #[test]
    fn rejects_invalid_x_and_twitter_urls() {
        let invalid = [
            "",
            "no es una url",
            "https://x.com/usuario",
            "https://x.com/usuario/status/",
            "https://x.com/usuario/status/abc",
            "https://x.com/usuario/status/123abc",
            "https://x.com/usuario/status/0",
            "https://x.com/usuario/status/-123",
            "https://x.com.evil.example/usuario/status/123",
            "https://notx.com/usuario/status/123",
            "https://evil.example/x.com/usuario/status/123",
            "https://x.com@evil.example/usuario/status/123",
            "ftp://x.com/usuario/status/123",
            "https://fxtwitter.com/usuario/status/123",
            "https://x.com/home",
        ];
        for url in invalid {
            assert_eq!(parse_tweet_url(url), None, "no debería aceptar {url}");
        }
    }

    #[test]
    fn upgrades_twitter_photo_urls_to_original_variant() {
        assert_eq!(
            ensure_orig_photo_url("https://pbs.twimg.com/media/AAA?format=jpg&name=large"),
            "https://pbs.twimg.com/media/AAA?format=jpg&name=orig"
        );
        assert_eq!(
            ensure_orig_photo_url("https://pbs.twimg.com/media/BBB.jpg?name=medium"),
            "https://pbs.twimg.com/media/BBB.jpg?name=orig"
        );
        assert_eq!(
            ensure_orig_photo_url("https://pbs.twimg.com/media/CCC.png"),
            "https://pbs.twimg.com/media/CCC.png?name=orig"
        );
        // URLs de otros hosts no se modifican.
        assert_eq!(
            ensure_orig_photo_url("https://example.com/foto.jpg?name=large"),
            "https://example.com/foto.jpg?name=large"
        );
        assert_eq!(ensure_orig_photo_url("no-es-url"), "no-es-url");
    }

    #[test]
    fn parses_fxtwitter_photos_and_videos() {
        let body = r#"{
            "code": 200,
            "message": "OK",
            "tweet": {
                "text": "Bosquejo nuevo \u2728",
                "author": { "screen_name": "artist_x" },
                "media": {
                    "photos": [
                        { "url": "https://pbs.twimg.com/media/AAA?format=jpg&name=large", "format": "jpg" },
                        { "url": "https://pbs.twimg.com/media/BBB?format=png&name=small", "format": "png" }
                    ],
                    "videos": [
                        {
                            "type": "video",
                            "url": "https://video.twimg.com/video/fallback.mp4",
                            "formats": [
                                { "container": "mp4", "bitrate": 832000, "url": "https://video.twimg.com/video/832.mp4" },
                                { "container": "mp4", "bitrate": 2176000, "url": "https://video.twimg.com/video/2176.mp4" },
                                { "container": "webm", "bitrate": 9000000, "url": "https://video.twimg.com/video/9m.webm" }
                            ]
                        },
                        {
                            "type": "gif",
                            "url": "https://video.twimg.com/gif/fallback.mp4",
                            "formats": [
                                { "container": "mp4", "bitrate": 64000, "url": "https://video.twimg.com/gif/loop.mp4" }
                            ]
                        }
                    ]
                }
            }
        }"#;

        let parsed = parse_fxtwitter_response(body).unwrap();
        assert_eq!(parsed.author_handle, "artist_x");
        assert_eq!(parsed.text, "Bosquejo nuevo ✨");
        assert_eq!(parsed.media.len(), 4);
        assert_eq!(
            parsed.media[0],
            XMediaItem::Photo {
                url: "https://pbs.twimg.com/media/AAA?format=jpg&name=orig".to_string(),
                format_hint: Some("jpg".to_string()),
            }
        );
        assert_eq!(
            parsed.media[1],
            XMediaItem::Photo {
                url: "https://pbs.twimg.com/media/BBB?format=png&name=orig".to_string(),
                format_hint: Some("png".to_string()),
            }
        );
        assert_eq!(
            parsed.media[2],
            XMediaItem::Video {
                url: "https://video.twimg.com/video/2176.mp4".to_string(),
                thumbnail_url: None,
            }
        );
        assert_eq!(
            parsed.media[3],
            XMediaItem::Video {
                url: "https://video.twimg.com/gif/loop.mp4".to_string(),
                thumbnail_url: None,
            }
        );

        let tasks = build_tasks(parsed, 123, Path::new("C:/Descargas")).unwrap();
        assert_eq!(tasks.len(), 4);
        assert_eq!(tasks[0].provider, "X");
        assert_eq!(tasks[0].title, "Bosquejo nuevo ✨");
        assert_eq!(tasks[0].file_name, "123_1.jpg");
        assert_eq!(tasks[0].page, 1);
        assert_eq!(tasks[0].page_count, 4);
        assert_eq!(tasks[1].file_name, "123_2.png");
        assert_eq!(tasks[2].file_name, "123_3.mp4");
        assert_eq!(tasks[3].file_name, "123_4.mp4");
        assert!(tasks[0].post_process.is_none());
        assert_eq!(tasks[0].group_id, "x-user-artist_x");
        assert_eq!(tasks[0].group_title, "@artist_x");
        assert!(Path::new(&tasks[0].group_dir).ends_with(Path::new("X").join("artist_x")));
        assert!(Path::new(&tasks[0].dest_path)
            .ends_with(Path::new("X").join("artist_x").join("123_1.jpg")));
        assert!(tasks[0]
            .headers
            .get("User-Agent")
            .is_some_and(|agent| agent.starts_with("MediaGlass/")));
        assert_eq!(tasks[2].url, "https://video.twimg.com/video/2176.mp4");
        assert_eq!(
            tasks[0].thumbnail_url.as_deref(),
            Some("https://pbs.twimg.com/media/AAA?format=jpg&name=small")
        );
        assert!(tasks[0].thumbnail_cache_key.is_some());
    }

    #[test]
    fn parses_syndication_fallback_photos_and_videos() {
        let body = r#"{
            "user": { "screen_name": "fallback_user" },
            "text": "Video de respaldo",
            "photos": [
                { "url": "https://pbs.twimg.com/media/CCC?name=medium" }
            ],
            "video": {
                "variants": [
                    { "type": "application/x-mpegURL", "src": "https://video.twimg.com/pl.m3u8" },
                    { "content_type": "video/mp4", "bit_rate": 256000, "src": "https://video.twimg.com/low.mp4" },
                    { "content_type": "video/mp4", "bit_rate": 2176000, "src": "https://video.twimg.com/high.mp4" }
                ]
            }
        }"#;

        let parsed = parse_syndication_response(body).unwrap();
        assert_eq!(parsed.author_handle, "fallback_user");
        assert_eq!(parsed.text, "Video de respaldo");
        assert_eq!(parsed.media.len(), 2);
        assert_eq!(
            parsed.media[0],
            XMediaItem::Photo {
                url: "https://pbs.twimg.com/media/CCC?name=orig".to_string(),
                format_hint: None,
            }
        );
        assert_eq!(
            parsed.media[1],
            XMediaItem::Video {
                url: "https://video.twimg.com/high.mp4".to_string(),
                thumbnail_url: None,
            }
        );

        let tasks = build_tasks(parsed, 456, Path::new("C:/Descargas")).unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].title, "Video de respaldo");
        assert_eq!(tasks[1].file_name, "456_2.mp4");
        assert!(Path::new(&tasks[1].dest_path)
            .ends_with(Path::new("X").join("fallback_user").join("456_2.mp4")));
    }

    #[test]
    fn parses_syndication_media_details_with_animated_gif() {
        let body = r#"{
            "user": { "screen_name": "detail_user" },
            "text": "",
            "mediaDetails": [
                { "type": "photo", "media_url_https": "https://pbs.twimg.com/media/DDD.jpg?name=large" },
                {
                    "type": "animated_gif",
                    "media_url_https": "https://pbs.twimg.com/thumb.jpg",
                    "video_info": {
                        "variants": [
                            { "content_type": "video/mp4", "bit_rate": 0, "src": "https://video.twimg.com/gif.mp4" }
                        ]
                    }
                }
            ]
        }"#;

        let parsed = parse_syndication_response(body).unwrap();
        assert_eq!(parsed.author_handle, "detail_user");
        assert_eq!(parsed.media.len(), 2);
        assert_eq!(
            parsed.media[0],
            XMediaItem::Photo {
                url: "https://pbs.twimg.com/media/DDD.jpg?name=orig".to_string(),
                format_hint: None,
            }
        );
        assert_eq!(
            parsed.media[1],
            XMediaItem::Video {
                url: "https://video.twimg.com/gif.mp4".to_string(),
                thumbnail_url: Some("https://pbs.twimg.com/thumb.jpg?name=small".to_string()),
            }
        );

        let tasks = build_tasks(parsed, 789, Path::new("C:/Descargas")).unwrap();
        assert_eq!(tasks[0].title, "Publicación de @detail_user");
        assert_eq!(tasks[0].group_id, "x-user-detail_user");
        assert_eq!(tasks[0].group_title, "@detail_user");
        assert_eq!(tasks[1].file_name, "789_2.mp4");
    }

    #[test]
    fn returns_friendly_error_when_tweet_has_no_media() {
        let body = r#"{
            "code": 200,
            "tweet": {
                "text": "Solo texto, sin imágenes ni videos",
                "author": { "screen_name": "artista" },
                "media": { "photos": [], "videos": [] }
            }
        }"#;
        let parsed = parse_fxtwitter_response(body).unwrap();
        assert!(parsed.media.is_empty());
        let error = build_tasks(parsed, 999, Path::new("C:/Descargas")).unwrap_err();
        assert_eq!(
            error,
            "Esta publicación de X no contiene imágenes ni videos descargables."
        );
    }

    #[test]
    fn sanitizes_handle_folder_and_builds_fallback_title() {
        let parsed = ParsedTweet {
            author_handle: "art:ist?/x".to_string(),
            text: "   ".to_string(),
            media: vec![XMediaItem::Photo {
                url: "https://pbs.twimg.com/media/EEE.jpg".to_string(),
                format_hint: None,
            }],
        };
        let tasks = build_tasks(parsed, 10, Path::new("C:/Descargas")).unwrap();
        assert_eq!(tasks[0].title, "Publicación de @art:ist?/x");
        assert_eq!(tasks[0].group_id, "x-user-art_ist__x");
        assert_eq!(tasks[0].group_title, "@art:ist?/x");
        assert!(Path::new(&tasks[0].dest_path)
            .ends_with(Path::new("X").join("art_ist__x").join("10_1.jpg")));
    }

    #[test]
    fn generates_alphanumeric_syndication_token() {
        let token = syndication_token(1_234_567_890_123_456_789);
        assert!(!token.is_empty());
        assert!(token
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit()));
    }

    #[test]
    fn provider_detects_status_urls() {
        let provider = XProvider::new();
        assert_eq!(provider.name(), "X");
        assert!(provider.can_handle("https://x.com/usuario/status/123"));
        assert!(provider.can_handle("https://twitter.com/i/web/status/456"));
        assert!(!provider.can_handle("https://example.com/usuario/status/123"));
    }

    #[test]
    fn parses_profile_urls_with_at_prefix_and_media_tab() {
        assert_eq!(
            parse_x_url("https://x.com/Usuario"),
            Some(XTarget::Profile {
                handle: "usuario".to_string(),
                media_only: false,
            })
        );
        assert_eq!(
            parse_x_url("https://www.x.com/@Usuario/media?lang=es"),
            Some(XTarget::Profile {
                handle: "usuario".to_string(),
                media_only: true,
            })
        );
        assert_eq!(
            parse_x_url("https://mobile.twitter.com/usuario/media/"),
            Some(XTarget::Profile {
                handle: "usuario".to_string(),
                media_only: true,
            })
        );
    }

    #[test]
    fn provider_accepts_profiles_and_rejects_reserved_routes() {
        let provider = XProvider::new();
        for url in [
            "https://x.com/usuario",
            "https://www.x.com/usuario/",
            "https://x.com/usuario/media",
            "https://twitter.com/usuario",
            "https://www.twitter.com/usuario/media",
            "https://mobile.twitter.com/usuario",
            "https://x.com/@usuario",
            "https://x.com/@usuario/media",
        ] {
            assert!(provider.can_handle(url), "debería aceptar el perfil {url}");
        }

        for url in [
            "https://x.com/home",
            "https://x.com/explore",
            "https://x.com/notifications",
            "https://x.com/messages",
            "https://x.com/settings",
            "https://x.com/search",
            "https://x.com/search?q=",
            "https://x.com/search/extra?q=algo",
            "https://x.com/i/flow/login",
            "https://x.com/i",
            "https://x.com/usuario/likes",
            "https://x.com/usuario/media/extra",
            "https://x.com/usuario/status",
            "https://x.com/foo-bar",
            "https://x.com/@",
            "https://example.com/usuario",
            "https://x.com.evil.example/usuario",
        ] {
            assert!(!provider.can_handle(url), "no debería aceptar {url}");
        }

        // Los posts siguen siendo válidos y parse_tweet_url ignora perfiles.
        assert!(provider.can_handle("https://x.com/usuario/status/123"));
        assert_eq!(parse_tweet_url("https://x.com/usuario"), None);
    }

    #[tokio::test]
    async fn profile_without_session_returns_clear_login_error() {
        let provider = XProvider::new();
        let error = provider
            .resolve_tasks("https://x.com/usuario/media", "C:/Descargas", None)
            .await
            .unwrap_err();
        assert_eq!(
            error,
            "Para descargar perfiles completos de X necesitas iniciar sesión en Configuración > X / Twitter."
        );
    }

    #[test]
    fn parses_user_media_graphql_page_with_photos_videos_and_cursor() {
        let response = json!({
            "data": {
                "user": {
                    "result": {
                        "timeline_v2": {
                            "timeline": {
                                "instructions": [
                                    {
                                        "type": "TimelineAddEntries",
                                        "entries": [
                                            {
                                                "entryId": "profile-grid-0-tweet-111",
                                                "content": {
                                                    "entryType": "TimelineTimelineItem",
                                                    "itemContent": {
                                                        "tweet_results": {
                                                            "result": {
                                                                "__typename": "Tweet",
                                                                "rest_id": "111",
                                                                "legacy": {
                                                                    "id_str": "111",
                                                                    "full_text": "Primera publicación",
                                                                    "extended_entities": {
                                                                        "media": [
                                                                            {
                                                                                "type": "photo",
                                                                                "media_url_https": "https://pbs.twimg.com/media/AAA?format=jpg&name=large"
                                                                            },
                                                                            {
                                                                                "type": "video",
                                                                                "video_info": {
                                                                                    "variants": [
                                                                                        { "content_type": "application/x-mpegURL", "url": "https://video.twimg.com/pl.m3u8" },
                                                                                        { "bit_rate": 832000, "content_type": "video/mp4", "url": "https://video.twimg.com/low.mp4" },
                                                                                        { "bit_rate": 2176000, "content_type": "video/mp4", "url": "https://video.twimg.com/high.mp4" }
                                                                                    ]
                                                                                }
                                                                            },
                                                                            {
                                                                                "type": "animated_gif",
                                                                                "video_info": {
                                                                                    "variants": [
                                                                                        { "content_type": "video/mp4", "url": "https://video.twimg.com/loop.mp4" }
                                                                                    ]
                                                                                }
                                                                            }
                                                                        ]
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            },
                                            {
                                                "entryId": "cursor-bottom-1",
                                                "content": {
                                                    "entryType": "TimelineTimelineCursor",
                                                    "cursorType": "Bottom",
                                                    "value": "CURSOR_SIGUIENTE"
                                                }
                                            }
                                        ]
                                    }
                                ]
                            }
                        }
                    }
                }
            }
        });

        let (tweets, cursor) = parse_user_media_page(&response);
        assert_eq!(cursor.as_deref(), Some("CURSOR_SIGUIENTE"));
        assert_eq!(tweets.len(), 1);
        assert_eq!(tweets[0].tweet_id, 111);
        assert_eq!(tweets[0].text, "Primera publicación");
        assert_eq!(tweets[0].media.len(), 3);
        assert_eq!(
            tweets[0].media[0],
            XMediaItem::Photo {
                url: "https://pbs.twimg.com/media/AAA?format=jpg&name=orig".to_string(),
                format_hint: None,
            }
        );
        assert_eq!(
            tweets[0].media[1],
            XMediaItem::Video {
                url: "https://video.twimg.com/high.mp4".to_string(),
                thumbnail_url: None,
            }
        );
        assert_eq!(
            tweets[0].media[2],
            XMediaItem::Video {
                url: "https://video.twimg.com/loop.mp4".to_string(),
                thumbnail_url: None,
            }
        );

        // Reutiliza la agrupación por usuario para el perfil.
        let tasks = tasks_for_media(
            "usuario",
            &tweets[0].text,
            tweets[0].tweet_id,
            tweets[0].media.clone(),
            Path::new("C:/Descargas"),
        );
        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].group_id, "x-user-usuario");
        assert_eq!(tasks[0].group_title, "@usuario");
        assert!(Path::new(&tasks[0].group_dir).ends_with(Path::new("X").join("usuario")));
        assert_eq!(tasks[0].file_name, "111_1.jpg");
        assert_eq!(tasks[1].file_name, "111_2.mp4");
        assert_eq!(tasks[2].file_name, "111_3.mp4");
    }

    #[test]
    fn x_profile_limits_and_http_errors_are_clear() {
        assert_eq!(REQUEST_TIMEOUT, Duration::from_secs(20));
        assert_eq!(MAX_PROFILE_PAGES, 250);
        assert_eq!(MAX_CONSECUTIVE_EMPTY_PAGES, 3);

        let unauthorized = x_http_error_message(StatusCode::UNAUTHORIZED);
        assert!(unauthorized.contains("401"));
        assert!(unauthorized.contains("iniciar sesión"));

        let forbidden = x_http_error_message(StatusCode::FORBIDDEN);
        assert!(forbidden.contains("403"));
        assert!(forbidden.contains("privada") || forbidden.contains("permisos"));

        let not_found = x_http_error_message(StatusCode::NOT_FOUND);
        assert!(not_found.contains("404"));
        assert!(not_found.contains("no existe"));

        let rate_limited = x_http_error_message(StatusCode::TOO_MANY_REQUESTS);
        assert!(rate_limited.contains("429"));
        assert!(rate_limited.contains("limitó"));
    }

    #[test]
    fn parses_authenticated_tweet_graphql_response_with_media() {
        let response = json!({
            "data": {
                "tweet_result_by_rest_id": {
                    "result": {
                        "__typename": "Tweet",
                        "rest_id": "555",
                        "core": {
                            "user_results": {
                                "result": {
                                    "legacy": { "screen_name": "artista_nsfw" }
                                }
                            }
                        },
                        "legacy": {
                            "id_str": "555",
                            "full_text": "texto corto",
                            "extended_entities": {
                                "media": [
                                    {
                                        "type": "photo",
                                        "media_url_https": "https://pbs.twimg.com/media/P1?format=jpg&name=large"
                                    },
                                    {
                                        "type": "video",
                                        "media_url_https": "https://pbs.twimg.com/thumb.jpg",
                                        "video_info": {
                                            "variants": [
                                                { "content_type": "video/mp4", "bit_rate": 832000, "url": "https://video.twimg.com/low.mp4" },
                                                { "content_type": "video/mp4", "bit_rate": 2176000, "url": "https://video.twimg.com/high.mp4" }
                                            ]
                                        }
                                    }
                                ]
                            }
                        },
                        "note_tweet": {
                            "note_tweet_results": {
                                "result": { "text": "Texto completo de la publicación" }
                            }
                        }
                    }
                }
            }
        });
        let parsed = parse_tweet_graphql_value(&response, Some(555)).unwrap();
        assert_eq!(parsed.author_handle, "artista_nsfw");
        assert_eq!(parsed.text, "Texto completo de la publicación");
        assert_eq!(
            parsed.media[0],
            XMediaItem::Photo {
                url: "https://pbs.twimg.com/media/P1?format=jpg&name=orig".to_string(),
                format_hint: None,
            }
        );
        assert_eq!(
            parsed.media[1],
            XMediaItem::Video {
                url: "https://video.twimg.com/high.mp4".to_string(),
                thumbnail_url: Some("https://pbs.twimg.com/thumb.jpg?name=small".to_string()),
            }
        );
        let tasks = build_tasks(parsed, 555, Path::new("C:/Descargas")).unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].group_id, "x-user-artista_nsfw");
    }

    #[test]
    fn authenticated_parse_selects_focal_tweet_in_detail_and_handles_empty_media() {
        let response = json!({
            "data": {
                "threaded_conversation_with_injections_v2": {
                    "instructions": [
                        {
                            "entries": [
                                {
                                    "content": {
                                        "itemContent": {
                                            "tweet_results": {
                                                "result": {
                                                    "__typename": "Tweet",
                                                    "rest_id": "1",
                                                    "legacy": { "id_str": "1", "full_text": "otro" }
                                                }
                                            }
                                        }
                                    }
                                },
                                {
                                    "content": {
                                        "itemContent": {
                                            "tweet_results": {
                                                "result": {
                                                    "__typename": "TweetWithVisibilityResults",
                                                    "tweet": {
                                                        "rest_id": "777",
                                                        "legacy": {
                                                            "id_str": "777",
                                                            "full_text": "focal",
                                                            "extended_entities": {
                                                                "media": [
                                                                    {
                                                                        "type": "photo",
                                                                        "media_url_https": "https://pbs.twimg.com/media/F?format=png"
                                                                    }
                                                                ]
                                                            }
                                                        },
                                                        "core": {
                                                            "user_results": {
                                                                "result": { "core": { "screen_name": "focal_user" } }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            ]
                        }
                    ]
                }
            }
        });
        let parsed = parse_tweet_graphql_value(&response, Some(777)).unwrap();
        assert_eq!(parsed.author_handle, "focal_user");
        assert_eq!(parsed.text, "focal");
        assert_eq!(parsed.media.len(), 1);

        let empty = json!({ "data": {} });
        assert!(parse_tweet_graphql_value(&empty, Some(777)).is_err());
    }

    #[test]
    fn detects_restricted_public_errors_and_redacts_session_secrets() {
        assert!(looks_like_restricted_public_error(
            "la API pública de X respondió HTTP 403."
        ));
        assert!(looks_like_restricted_public_error(
            "fxtwitter respondió HTTP 404."
        ));
        assert!(!looks_like_restricted_public_error(
            "No se pudo conectar con fxtwitter: time out"
        ));
        let actionable = x_public_status_error(
            Some("fxtwitter respondió HTTP 404."),
            Some("la API pública de X respondió HTTP 403."),
        );
        assert!(actionable.contains("Configuración > Cuentas"));
        assert!(actionable.contains("publicación de X"));
        let generic = x_public_status_error(Some("fxtwitter devolvió JSON inválido"), None);
        assert!(generic.contains("No se pudieron obtener los metadatos"));
        assert_eq!(x_public_status_error(None, None), EMPTY_MEDIA_ERROR);
        let session = XSession {
            auth_token: "secreto_auth_123".to_string(),
            ct0: "secreto_ct0_456".to_string(),
        };
        let message = redact_x_session_error(
            "fallo con cookie auth_token=secreto_auth_123 y ct0=secreto_ct0_456",
            &session,
        );
        assert!(!message.contains("secreto_auth_123"));
        assert!(!message.contains("secreto_ct0_456"));
        assert!(message.contains("[redactado]"));
    }

    #[test]
    fn test_x_deduplicates_identical_fallback_errors() {
        let message = "El perfil o recurso solicitado no existe en X (HTTP 404).";
        let joined = join_unique_x_errors(&[message, message]);
        assert_eq!(joined, message);
        assert_eq!(joined.matches("HTTP 404").count(), 1);

        let generic = "X devolvió un error temporal.";
        assert_eq!(
            join_unique_x_errors(&[generic, generic, "otra ruta falló"]),
            format!("{generic} otra ruta falló")
        );
        let public_error = x_public_status_error(Some(generic), Some(generic));
        assert_eq!(public_error.matches(generic).count(), 1);
        let list_error = x_public_status_error_list(&[message.to_string(), message.to_string()]);
        assert_eq!(list_error, X_STATUS_RESTRICTED_LOGIN_ERROR);
    }

    #[test]
    fn test_x_parses_fxtwitter_and_vxtwitter_media_fallback() {
        let fx_body = r#"{
            "code": 200,
            "tweet": {
                "text": "fx media",
                "author": { "screen_name": "fx_user" },
                "media": {
                    "photos": [
                        { "url": "https://pbs.twimg.com/media/P1.jpg?format=jpg&name=large", "format": "jpg" },
                        { "url": "http://pbs.twimg.com/media/BAD.jpg", "format": "jpg" }
                    ],
                    "videos": [
                        {
                            "url": "https://video.twimg.com/fallback.mp4",
                            "thumbnail_url": "http://pbs.twimg.com/thumb.jpg",
                            "formats": [
                                { "container": "mp4", "bitrate": 832000, "url": "https://video.twimg.com/832.mp4" },
                                { "container": "mp4", "bitrate": 2176000, "url": "https://video.twimg.com/2176.mp4" },
                                { "container": "mp4", "bitrate": 9000000, "url": "http://video.twimg.com/insecure.mp4" },
                                { "container": "webm", "bitrate": 9999999, "url": "https://video.twimg.com/9.webm" }
                            ]
                        }
                    ]
                }
            }
        }"#;
        let parsed_fx = parse_fxtwitter_response(fx_body).unwrap();
        assert_eq!(parsed_fx.author_handle, "fx_user");
        assert_eq!(parsed_fx.text, "fx media");
        assert_eq!(parsed_fx.media.len(), 2);
        assert_eq!(
            parsed_fx.media[0],
            XMediaItem::Photo {
                url: "https://pbs.twimg.com/media/P1.jpg?format=jpg&name=orig".to_string(),
                format_hint: Some("jpg".to_string()),
            }
        );
        assert_eq!(
            parsed_fx.media[1],
            XMediaItem::Video {
                url: "https://video.twimg.com/2176.mp4".to_string(),
                thumbnail_url: None,
            }
        );

        let vx_body = r#"{
            "user_screen_name": "vx_user",
            "text": "vx media",
            "media_extended": [
                { "type": "image", "url": "https://pbs.twimg.com/media/V1.jpg?format=jpg&name=large" },
                { "type": "image", "url": "http://pbs.twimg.com/media/BAD.jpg" },
                {
                    "type": "video",
                    "url": "https://video.twimg.com/fallback.mp4",
                    "thumbnail_url": "https://pbs.twimg.com/thumb.jpg",
                    "formats": [
                        { "content_type": "video/mp4", "bit_rate": 500000, "url": "https://video.twimg.com/500.mp4" },
                        { "content_type": "video/mp4", "bit_rate": 1800000, "url": "https://video.twimg.com/1800.mp4" },
                        { "content_type": "video/mp4", "bit_rate": 9000000, "url": "http://video.twimg.com/bad.mp4" }
                    ]
                }
            ]
        }"#;
        let parsed_vx = parse_vxtwitter_response(vx_body).unwrap();
        assert_eq!(parsed_vx.author_handle, "vx_user");
        assert_eq!(parsed_vx.text, "vx media");
        assert_eq!(parsed_vx.media.len(), 2);
        assert_eq!(
            parsed_vx.media[0],
            XMediaItem::Photo {
                url: "https://pbs.twimg.com/media/V1.jpg?format=jpg&name=orig".to_string(),
                format_hint: None,
            }
        );
        assert_eq!(
            parsed_vx.media[1],
            XMediaItem::Video {
                url: "https://video.twimg.com/1800.mp4".to_string(),
                thumbnail_url: Some("https://pbs.twimg.com/thumb.jpg?name=small".to_string()),
            }
        );

        let invalid_vx = parse_vxtwitter_response("{}").unwrap();
        assert!(invalid_vx.media.is_empty());
    }

    #[test]
    fn test_x_profile_tolerates_consecutive_empty_pages_while_cursor_advances() {
        let mut seen = HashSet::new();
        assert_eq!(
            profile_page_next_cursor(Some("cursor-page-1"), &mut seen, 1),
            Some("cursor-page-1".to_string())
        );
        assert_eq!(
            profile_page_next_cursor(Some("cursor-page-2"), &mut seen, 2),
            Some("cursor-page-2".to_string())
        );
        assert_eq!(
            profile_page_next_cursor(Some("cursor-page-3"), &mut seen, 3),
            None,
            "3 páginas consecutivas vacías deben detener la paginación"
        );

        let mut repeated = HashSet::new();
        assert_eq!(
            profile_page_next_cursor(Some("cursor-dup"), &mut repeated, 0),
            Some("cursor-dup".to_string())
        );
        assert_eq!(
            profile_page_next_cursor(Some("cursor-dup"), &mut repeated, 0),
            None,
            "un cursor repetido debe detener la paginación"
        );
        assert_eq!(profile_page_next_cursor(None, &mut repeated, 0), None);
        assert_eq!(profile_page_next_cursor(Some("  "), &mut repeated, 0), None);
    }

    #[test]
    fn test_x_builds_search_timeline_continuation_query_with_max_id() {
        assert_eq!(
            build_search_timeline_query("monhannoero", 123456),
            "from:monhannoero filter:media max_id:123456"
        );
        assert_eq!(
            build_search_timeline_query("@monhannoero", 99),
            "from:monhannoero filter:media max_id:99"
        );
    }

    #[test]
    fn test_x_parses_search_timeline_media_and_deduplicates_tweet_ids() {
        let response = json!({
            "data": {
                "search_by_raw_query": {
                    "search_timeline": {
                        "timeline": {
                            "instructions": [
                                {
                                    "entries": [
                                        {
                                            "content": {
                                                "itemContent": {
                                                    "tweet_results": {
                                                        "result": {
                                                            "__typename": "Tweet",
                                                            "rest_id": "111",
                                                            "legacy": {
                                                                "id_str": "111",
                                                                "full_text": "ya capturado",
                                                                "extended_entities": {
                                                                    "media": [
                                                                        {
                                                                            "type": "photo",
                                                                            "media_url_https": "https://pbs.twimg.com/media/AAA?format=jpg&name=large"
                                                                        }
                                                                    ]
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        },
                                        {
                                            "content": {
                                                "itemContent": {
                                                    "tweet_results": {
                                                        "result": {
                                                            "__typename": "Tweet",
                                                            "rest_id": "222",
                                                            "legacy": {
                                                                "id_str": "222",
                                                                "full_text": "foto nueva",
                                                                "extended_entities": {
                                                                    "media": [
                                                                        {
                                                                            "type": "photo",
                                                                            "media_url_https": "https://pbs.twimg.com/media/BBB?format=png&name=small"
                                                                        }
                                                                    ]
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        },
                                        {
                                            "content": {
                                                "itemContent": {
                                                    "tweet_results": {
                                                        "result": {
                                                            "__typename": "TweetWithVisibilityResults",
                                                            "tweet": {
                                                                "rest_id": "333",
                                                                "legacy": {
                                                                    "id_str": "333",
                                                                    "full_text": "video nuevo",
                                                                    "extended_entities": {
                                                                        "media": [
                                                                            {
                                                                                "type": "video",
                                                                                "media_url_https": "https://pbs.twimg.com/thumb.jpg",
                                                                                "video_info": {
                                                                                    "variants": [
                                                                                        {
                                                                                            "content_type": "video/mp4",
                                                                                            "bit_rate": 832000,
                                                                                            "url": "https://video.twimg.com/333/low.mp4"
                                                                                        },
                                                                                        {
                                                                                            "content_type": "video/mp4",
                                                                                            "bit_rate": 2176000,
                                                                                            "url": "https://video.twimg.com/333/high.mp4"
                                                                                        },
                                                                                        {
                                                                                            "content_type": "video/mp4",
                                                                                            "bit_rate": 9999999,
                                                                                            "url": "http://video.twimg.com/333/insecure.mp4"
                                                                                        }
                                                                                    ]
                                                                                }
                                                                            }
                                                                        ]
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        },
                                        {
                                            "content": {
                                                "itemContent": {
                                                    "tweet_results": {
                                                        "result": {
                                                            "__typename": "Tweet",
                                                            "rest_id": "444",
                                                            "legacy": {
                                                                "id_str": "444",
                                                                "full_text": "misma URL que 111",
                                                                "extended_entities": {
                                                                    "media": [
                                                                        {
                                                                            "type": "photo",
                                                                            "media_url_https": "https://pbs.twimg.com/media/AAA?format=jpg&name=orig"
                                                                        }
                                                                    ]
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    ]
                                }
                            ]
                        }
                    }
                }
            }
        });
        let (tweets, cursor) = parse_search_timeline_page(&response);
        assert_eq!(cursor, None);
        assert_eq!(tweets.len(), 4);

        let mut seen_tweets = HashSet::new();
        let mut seen_media = HashSet::new();
        let mut tasks = Vec::new();
        seen_tweets.insert(111);
        seen_media.insert("https://pbs.twimg.com/media/AAA?format=jpg&name=orig".to_string());
        let added = ingest_profile_tweets(
            Some("monhannoero"),
            tweets,
            Path::new("C:/Descargas"),
            &mut seen_tweets,
            &mut seen_media,
            &mut tasks,
        );
        assert_eq!(added, 2);
        assert_eq!(tasks.len(), 2);
        assert!(tasks
            .iter()
            .any(|task| task.url.ends_with("BBB?format=png&name=orig")));
        assert!(tasks
            .iter()
            .any(|task| task.url == "https://video.twimg.com/333/high.mp4"));
        assert!(!tasks.iter().any(|task| task.url.contains("insecure.mp4")));
        assert!(!tasks.iter().any(|task| task.url.contains("AAA")));
    }

    #[test]
    fn test_extracts_x_main_bundle_urls_only_from_abs_twimg() {
        let html = r#"
            <script src="https://abs.twimg.com/responsive-web/client-web/main.abc123.js"></script>
            <link rel="modulepreload" href="https://abs.twimg.com/responsive-web/client-web/vendor.def456.js">
            <script src="https://abs.twimg.com/x-web/x-web/assets/app.789.js"></script>
            <script src="https://abs.twimg.com/responsive-web/client-web/main.abc123.js"></script>
            <script src="http://abs.twimg.com/responsive-web/client-web/insecure.js"></script>
            <script src="https://evil.example/responsive-web/client-web/main.js"></script>
            <script src="https://abs.twimg.com.evil.example/responsive-web/client-web/main.js"></script>
            <script src="https://abs.twimg.com/other/main.js"></script>
            <script src="https://127.0.0.1/responsive-web/client-web/main.js"></script>
            <script src="//abs.twimg.com/responsive-web/client-web/main.js"></script>
        "#;
        let urls = extract_x_main_bundle_urls(html);
        assert_eq!(
            urls,
            vec![
                "https://abs.twimg.com/responsive-web/client-web/main.abc123.js".to_string(),
                "https://abs.twimg.com/x-web/x-web/assets/app.789.js".to_string(),
                "https://abs.twimg.com/responsive-web/client-web/vendor.def456.js".to_string(),
            ]
        );
    }

    #[test]
    fn test_extracts_x_search_chunk_urls_from_webpack_manifest() {
        let manifest = r#"
            const __vite__mapDeps = [
                "assets/SearchTimeline.abc123.js",
                "./assets/Timeline.def456.js",
                "assets/main.ghi789.js",
                "assets/unrelated.jkl012.js",
                "https://abs.twimg.com/responsive-web/client-web/SearchChunk.aaa.js",
                "https://abs.twimg.com/x-web/x-web/assets/api-client.bbb.js",
                "https://abs.twimg.com/x-web/x-web/assets/SearchBad.js?x=1&amp;y=2",
                "https:\/\/abs.twimg.com\/x-web\/x-web\/assets\/SearchEscaped.ccc.js",
                "https://evil.example/responsive-web/client-web/Search.js",
                "http://abs.twimg.com/responsive-web/client-web/SearchTimeline.js",
                "//abs.twimg.com/responsive-web/client-web/SearchTimeline.js",
                "https://abs.twimg.com.evil.example/responsive-web/client-web/Search.js",
                "https://127.0.0.1/responsive-web/client-web/Search.js",
                "javascript:alert(1)//Search.js",
                "https://abs.twimg.com/other/Search.js"
            ];
        "#;
        let urls = extract_x_search_chunk_urls(
            manifest,
            "https://abs.twimg.com/x-web/x-web/entry-client-logged-out.js",
        );
        assert_eq!(
            urls,
            vec![
                "https://abs.twimg.com/x-web/x-web/assets/SearchTimeline.abc123.js".to_string(),
                "https://abs.twimg.com/x-web/x-web/assets/Timeline.def456.js".to_string(),
                "https://abs.twimg.com/x-web/x-web/assets/main.ghi789.js".to_string(),
                "https://abs.twimg.com/responsive-web/client-web/SearchChunk.aaa.js".to_string(),
                "https://abs.twimg.com/x-web/x-web/assets/api-client.bbb.js".to_string(),
                "https://abs.twimg.com/x-web/x-web/assets/SearchBad.js?x=1&y=2".to_string(),
                "https://abs.twimg.com/x-web/x-web/assets/SearchEscaped.ccc.js".to_string(),
            ]
        );
    }

    #[test]
    fn test_extracts_graphql_query_ids_from_js_bundle() {
        let js = r#"
            const search = {queryId:"qid-search",operationName:"SearchTimeline",metadata:{featureSwitches:[]}};
            const media = {operationName:'UserMedia',queryId:'qid-media'};
            const detail = { operationName: `TweetDetail` , queryId: `qid-detail` };
            const tweet = {queryId: "qid-tweet", operationName: "TweetResultByRestId"};
            const user = {operationName: "UserByScreenName", queryId: "qid-user"};
            const unrelated = {queryId:"qid-orphan",other:"value"};
        "#;
        let ids = extract_graphql_query_ids_from_js(js);
        assert_eq!(
            ids.get("SearchTimeline").map(String::as_str),
            Some("qid-search")
        );
        assert_eq!(ids.get("UserMedia").map(String::as_str), Some("qid-media"));
        assert_eq!(
            ids.get("TweetDetail").map(String::as_str),
            Some("qid-detail")
        );
        assert_eq!(
            ids.get("TweetResultByRestId").map(String::as_str),
            Some("qid-tweet")
        );
        assert_eq!(
            ids.get("UserByScreenName").map(String::as_str),
            Some("qid-user")
        );
        assert_eq!(ids.len(), 5);
    }

    #[test]
    fn test_x_parses_search_urls_and_products() {
        assert_eq!(
            parse_x_url("https://x.com/search?q=%23gwentennyson&src=typed_query"),
            Some(XTarget::Search {
                query: "#gwentennyson".to_string(),
                product: "Top".to_string(),
            })
        );
        assert_eq!(
            parse_x_url("https://twitter.com/search?q=arte%20digital&f=live"),
            Some(XTarget::Search {
                query: "arte digital".to_string(),
                product: "Latest".to_string(),
            })
        );
        assert_eq!(
            parse_x_url("https://x.com/search?q=arte&f=media"),
            Some(XTarget::Search {
                query: "arte".to_string(),
                product: "Media".to_string(),
            })
        );
        assert_eq!(
            parse_x_url("https://x.com/search?q=arte&f=user"),
            Some(XTarget::Search {
                query: "arte".to_string(),
                product: "People".to_string(),
            })
        );
        assert_eq!(parse_x_url("https://x.com/search?q=%20%20"), None);
        assert_eq!(parse_x_url("https://x.com/search/extra?q=arte"), None);
        let provider = XProvider::new();
        assert!(provider.can_handle("https://x.com/search?q=%23gwentennyson&src=typed_query"));
    }

    #[tokio::test]
    async fn search_without_session_returns_clear_login_error() {
        let provider = XProvider::new();
        let error = provider
            .resolve_tasks(
                "https://x.com/search?q=%23gwentennyson&src=typed_query",
                "C:/Descargas",
                None,
            )
            .await
            .expect_err("la búsqueda debe requerir sesión de X");
        assert_eq!(error, X_SEARCH_LOGIN_REQUIRED_ERROR);
    }

    #[test]
    fn test_x_builds_search_timeline_variables_with_product_and_cursor() {
        let first = build_search_timeline_variables("#gwentennyson", "Top", None);
        assert_eq!(first["rawQuery"], "#gwentennyson");
        assert_eq!(first["product"], "Top");
        assert!(first.get("cursor").is_none());

        let next = build_search_timeline_variables("arte", "Media", Some(" cursor-123 "));
        assert_eq!(next["product"], "Media");
        assert_eq!(next["cursor"], "cursor-123");

        let fallback = build_search_timeline_variables("arte", "  ", Some("   "));
        assert_eq!(fallback["product"], "Top");
        assert!(fallback.get("cursor").is_none());
    }

    #[test]
    fn test_search_timeline_extracts_each_author_handle() {
        let response = json!({
            "data": {
                "search_by_raw_query": {
                    "search_timeline": {
                        "timeline": {
                            "instructions": [{
                                "entries": [{
                                    "content": {
                                        "itemContent": {
                                            "tweet_results": {
                                                "result": {
                                                    "__typename": "Tweet",
                                                    "rest_id": "444",
                                                    "core": {
                                                        "user_results": {
                                                            "result": {
                                                                "legacy": { "screen_name": "Otro_Autor" }
                                                            }
                                                        }
                                                    },
                                                    "legacy": {
                                                        "id_str": "444",
                                                        "full_text": "foto de búsqueda",
                                                        "extended_entities": {
                                                            "media": [{
                                                                "type": "photo",
                                                                "media_url_https": "https://pbs.twimg.com/media/CCC?format=jpg&name=large"
                                                            }]
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }]
                            }]
                        }
                    }
                }
            }
        });
        let (tweets, _) = parse_search_timeline_page(&response);
        assert_eq!(tweets.len(), 1);
        assert_eq!(tweets[0].author_handle.as_deref(), Some("Otro_Autor"));

        let mut seen_tweets = HashSet::new();
        let mut seen_media = HashSet::new();
        let mut tasks = Vec::new();
        let added = ingest_profile_tweets(
            None,
            tweets,
            Path::new("C:/Descargas"),
            &mut seen_tweets,
            &mut seen_media,
            &mut tasks,
        );
        assert_eq!(added, 1);
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].group_title, "@Otro_Autor");
        assert!(tasks[0].dest_path.contains("otro_autor"));
        assert!(tasks[0].url.contains("CCC"));
    }

    #[test]
    fn test_ingest_profile_tweets_preserves_forced_handle_for_profiles() {
        let tweets = vec![ParsedMediaTweet {
            tweet_id: 501,
            author_handle: Some("Otro_Autor".to_string()),
            text: "foto de perfil".to_string(),
            media: vec![XMediaItem::Photo {
                url: "https://pbs.twimg.com/media/DDD?format=jpg&name=orig".to_string(),
                format_hint: None,
            }],
        }];
        let mut seen_tweets = HashSet::new();
        let mut seen_media = HashSet::new();
        let mut tasks = Vec::new();
        let added = ingest_profile_tweets(
            Some("perfil_destino"),
            tweets,
            Path::new("C:/Descargas"),
            &mut seen_tweets,
            &mut seen_media,
            &mut tasks,
        );
        assert_eq!(added, 1);
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].group_title, "@perfil_destino");
        assert!(tasks[0].dest_path.contains("perfil_destino"));
        assert!(!tasks[0].dest_path.contains("otro_autor"));
    }

    #[tokio::test]
    async fn test_search_rejects_people_and_lists_tabs_without_http() {
        let provider = XProvider::new();
        let session = XSession {
            auth_token: "dummy-auth".to_string(),
            ct0: "dummy-ct0".to_string(),
        };
        for product in ["People", "Lists"] {
            let error = provider
                .resolve_search("arte", product, Path::new("C:/Descargas"), &session, None)
                .await
                .expect_err("las pestañas sin medios deben rechazarse antes de consultar X");
            assert!(error.contains("no contienen publicaciones con medios"));
            assert!(error.contains("Destacados"));
        }
    }
}
