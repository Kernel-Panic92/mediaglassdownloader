//! Proveedor de YouTube basado en yt-dlp integrado bajo demanda.
//!
//! Acepta videos (watch, youtu.be, Shorts) y listas de reproducción. La
//! primera vez descarga yt-dlp.exe en app_data_dir/bin; después usa su salida
//! JSON para construir las tareas de la cola.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::Client;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use url::Url;
use uuid::Uuid;

use crate::core::downloader::emit_log;
use crate::models::{
    now_unix_secs, validate_audio_format, validate_audio_quality, DownloadTask, SearchResultItem,
    TaskStatus,
};
use crate::providers::pixiv::sanitize_component;
use crate::providers::{PlatformProvider, ResolveContext};

const YT_DLP_FILENAME: &str = "yt-dlp.exe";
const YT_DLP_DOWNLOAD_URL: &str =
    "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const YT_DLP_CHECKSUMS_URL: &str =
    "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS";
const YT_DLP_DOWNLOAD_USER_AGENT: &str =
    "MediaGlass/0.2 (Windows desktop downloader; yt-dlp bootstrap)";
const METADATA_TIMEOUT: Duration = Duration::from_secs(90);
const RESOLVE_CANCELLED_MESSAGE: &str = "Resolución cancelada.";
/// Navegadores locales soportados por yt-dlp --cookies-from-browser.
pub const YOUTUBE_COOKIE_BROWSERS: &[&str] = &["edge", "chrome", "firefox", "brave"];
/// Devuelve el nombre canónico de una plataforma yt-dlp.
pub fn canonical_platform(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "youtube" | "youtu.be" => Some("YouTube"),
        "youtube music" | "ytmusic" | "music.youtube.com" => Some("YouTube Music"),
        "tiktok" => Some("TikTok"),
        "instagram" | "instagr.am" => Some("Instagram"),
        "reddit" | "redd.it" => Some("Reddit"),
        "twitch" => Some("Twitch"),
        "facebook" | "fb.watch" => Some("Facebook"),
        "vimeo" => Some("Vimeo"),
        "soundcloud" => Some("SoundCloud"),
        "bandcamp" => Some("Bandcamp"),
        "bilibili" | "b23.tv" => Some("Bilibili"),
        "kick" => Some("Kick"),
        "pinterest" | "pin.it" => Some("Pinterest"),
        "yt-dlp" | "ytdlp" | "generic" => Some("yt-dlp"),
        _ => None,
    }
}

/// Indica si un nombre de proveedor corresponde a una plataforma de yt-dlp.
pub fn is_ytdlp_platform(provider: &str) -> bool {
    canonical_platform(provider).is_some()
}
/// Código de error estable para URLs no soportadas por yt-dlp.
pub const ERROR_CODE_UNSUPPORTED_URL: &str = "ERR_UNSUPPORTED_URL";
/// Código de error para plataformas con DRM no soportadas (no se hace bypass).
pub const ERROR_CODE_DRM_UNSUPPORTED: &str = "ERR_DRM_UNSUPPORTED";
/// Código de error cuando Modo Audio recibe una URL que no es HTTPS.
pub const ERROR_CODE_AUDIO_HTTPS_REQUIRED: &str = "ERR_AUDIO_HTTPS_REQUIRED";
pub(crate) const YT_DLP_PROGRESS_MARKER: &str = "MGPROG|";
/// Tope seguro de elementos para YouTube Mix (listas dinámicas potencialmente infinitas).
pub const YOUTUBE_MIX_MAX_ITEMS: usize = 50;
const YT_DLP_PROGRESS_TEMPLATE: &str = "download:MGPROG|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s";

/// Detecta si yt-dlp rechazó el enlace por no tener un extractor compatible.
pub(crate) fn is_unsupported_url_error(stderr: &str) -> bool {
    stderr.to_ascii_lowercase().contains("unsupported url")
}

/// Detecta el rechazo de YouTube a expandir un Mix desde /playlist.
pub(crate) fn is_unviewable_playlist_error(stderr: &str) -> bool {
    stderr
        .to_ascii_lowercase()
        .contains("this playlist type is unviewable")
}

/// Traduce errores conocidos de yt-dlp a mensajes claros o códigos localizables.
pub(crate) fn friendly_ytdlp_error(
    stderr: &str,
    platform: &str,
    source_url: &str,
) -> Option<String> {
    let normalized = stderr.to_ascii_lowercase().replace('’', "'");
    if is_unsupported_url_error(stderr) {
        return Some(ERROR_CODE_UNSUPPORTED_URL.to_string());
    }
    if is_unviewable_playlist_error(stderr) {
        return Some(
            "Este tipo de playlist dinámica (YouTube Mix) no puede consultarse directamente desde /playlist. Abre un video del Mix y pega la URL completa (watch?v=...&list=RD...)."
                .to_string(),
        );
    }
    if normalized.contains("isn't available to everyone")
        || normalized.contains("login required")
        || normalized.contains("requires authentication")
    {
        return Some(
            "Este contenido requiere sesión iniciada (configura cookies de Firefox o importa cookies.txt)."
                .to_string(),
        );
    }
    let is_instagram = platform.eq_ignore_ascii_case("Instagram")
        || source_url.to_ascii_lowercase().contains("instagram.com");
    if is_instagram
        && (normalized.contains("no video formats found")
            || normalized.contains("no formats found"))
    {
        return Some(
            "Esta publicación de Instagram contiene solo imágenes (yt-dlp solo descarga Reels y videos)."
                .to_string(),
        );
    }
    None
}

/// Calidad seleccionada para una descarga de YouTube.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YouTubeQuality {
    Best,
    P1080,
    P720,
    Audio,
}

/// Normaliza el navegador de cookies de yt-dlp. Vacío/Ninguno devuelve None.
pub fn normalize_cookie_browser(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = value.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    let normalized = raw.to_ascii_lowercase();
    if matches!(normalized.as_str(), "none" | "ninguno" | "ninguna") {
        return Ok(None);
    }
    if YOUTUBE_COOKIE_BROWSERS.contains(&normalized.as_str()) {
        Ok(Some(normalized))
    } else {
        Err(format!(
            "Navegador de cookies no compatible: '{raw}'. Usa Ninguno, Edge, Chrome, Firefox o Brave."
        ))
    }
}

/// Aviso mostrado cuando yt-dlp no puede leer las cookies del navegador.
pub(crate) const COOKIE_FALLBACK_WARNING: &str =
    "⚠️ No se pudieron leer las cookies del navegador (puede estar abierto). Reintentando sin cookies...";

/// Detecta errores típicos de lectura de cookies de Chrome/Edge/Firefox.
pub(crate) fn is_browser_cookie_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    (lower.contains("could not copy") && lower.contains("cookie"))
        || lower.contains("cookie database")
        || lower.contains("dpapi")
        || lower.contains("app-bound")
        || lower.contains("app_bound")
        || lower.contains("failed to decrypt")
        || (lower.contains("cookie") && lower.contains("could not"))
        || (lower.contains("cookies") && lower.contains("failed"))
}

impl YouTubeQuality {
    pub fn from_input(value: Option<&str>) -> Self {
        match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("1080") | Some("1080p") => Self::P1080,
            Some("720") | Some("720p") => Self::P720,
            Some("audio") | Some("m4a") | Some("mp3") | Some("solo audio") => Self::Audio,
            _ => Self::Best,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Best => "best",
            Self::P1080 => "1080",
            Self::P720 => "720",
            Self::Audio => "audio",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Audio => "m4a",
            _ => "mp4",
        }
    }

    fn format_selector(self) -> &'static str {
        match self {
            Self::Best => {
                "bestvideo[ext=mp4]+bestaudio[ext=m4a]/best[ext=mp4]/best"
            }
            Self::P1080 => {
                "bestvideo[height<=1080][ext=mp4]+bestaudio[ext=m4a]/best[height<=1080][ext=mp4]/best[height<=1080]"
            }
            Self::P720 => {
                "bestvideo[height<=720][ext=mp4]+bestaudio[ext=m4a]/best[height<=720][ext=mp4]/best[height<=720]"
            }
            Self::Audio => "bestaudio[ext=m4a]/bestaudio[ext=mp3]",
        }
    }
}

/// Recurso de YouTube identificado a partir de una URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YouTubeTarget {
    Video {
        video_id: String,
        url: String,
    },
    Playlist {
        list_id: String,
        url: String,
    },
    Mix {
        list_id: String,
        seed_video_id: String,
        url: String,
    },
}

fn is_valid_video_id(value: &str) -> bool {
    (6..=64).contains(&value.len())
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

fn is_valid_playlist_id(value: &str) -> bool {
    (2..=128).contains(&value.len())
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

fn canonical_watch_url(video_id: &str) -> String {
    format!("https://www.youtube.com/watch?v={video_id}")
}

fn canonical_playlist_url(list_id: &str) -> String {
    format!("https://www.youtube.com/playlist?list={list_id}")
}

fn is_youtube_mix_list_id(list_id: &str) -> bool {
    list_id.starts_with("RD") && is_valid_playlist_id(list_id)
}

/// Extrae el video semilla de un list ID de Mix solo si es seguro y de longitud exacta.
fn extract_mix_seed_video_id(list_id: &str) -> Option<&str> {
    if !is_youtube_mix_list_id(list_id) {
        return None;
    }
    let suffix = list_id
        .strip_prefix("RDAMVM")
        .or_else(|| list_id.strip_prefix("RD"))?;
    (suffix.len() == 11 && is_valid_video_id(suffix)).then_some(suffix)
}

/// URL canónica de un Mix usando únicamente IDs previamente validados.
fn canonical_mix_url(video_id: &str, list_id: &str) -> String {
    format!("https://www.youtube.com/watch?v={video_id}&list={list_id}")
}

/// Detecta si una URL pertenece a un video, Short o playlist de YouTube.
pub fn parse_youtube_url(url: &str) -> Option<YouTubeTarget> {
    let parsed = Url::parse(url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let host = host.trim_start_matches("www.").trim_start_matches("m.");
    let host = if host == "music.youtube.com" {
        "youtube.com"
    } else {
        host
    };

    if host == "youtu.be" {
        let video_id = parsed
            .path_segments()?
            .find(|segment| !segment.trim().is_empty())?;
        if !is_valid_video_id(video_id) {
            return None;
        }
        return Some(YouTubeTarget::Video {
            video_id: video_id.to_string(),
            url: canonical_watch_url(video_id),
        });
    }

    if host != "youtube.com" {
        return None;
    }

    let segments: Vec<&str> = parsed
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect();
    match segments.first().copied() {
        Some("watch") => {
            let video_id = parsed
                .query_pairs()
                .find(|(key, _)| key == "v")
                .map(|(_, value)| value.trim().to_string())?;
            if !is_valid_video_id(&video_id) {
                return None;
            }
            let mix_list_id = parsed
                .query_pairs()
                .find(|(key, _)| key == "list")
                .map(|(_, value)| value.trim().to_string())
                .filter(|list_id| is_youtube_mix_list_id(list_id));
            if let Some(list_id) = mix_list_id {
                return Some(YouTubeTarget::Mix {
                    url: canonical_mix_url(&video_id, &list_id),
                    list_id,
                    seed_video_id: video_id,
                });
            }
            Some(YouTubeTarget::Video {
                video_id: video_id.clone(),
                url: canonical_watch_url(&video_id),
            })
        }
        Some("shorts") => {
            let video_id = segments.get(1)?;
            if !is_valid_video_id(video_id) {
                return None;
            }
            Some(YouTubeTarget::Video {
                video_id: (*video_id).to_string(),
                url: canonical_watch_url(video_id),
            })
        }
        Some("playlist") => {
            let list_id = parsed
                .query_pairs()
                .find(|(key, _)| key == "list")
                .map(|(_, value)| value.trim().to_string())?;
            if !is_valid_playlist_id(&list_id) {
                return None;
            }
            if let Some(seed_video_id) = extract_mix_seed_video_id(&list_id).map(str::to_string) {
                return Some(YouTubeTarget::Mix {
                    url: canonical_mix_url(&seed_video_id, &list_id),
                    list_id,
                    seed_video_id,
                });
            }
            Some(YouTubeTarget::Playlist {
                list_id: list_id.clone(),
                url: canonical_playlist_url(&list_id),
            })
        }
        _ => None,
    }
}

/// Objetivo genérico multi-sitio detectado por el proveedor yt-dlp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YtDlpTarget {
    pub platform: &'static str,
    pub id: String,
    pub url: String,
    pub is_playlist: bool,
    pub playlist_end: Option<usize>,
    pub fallback_video_url: Option<String>,
}

fn host_matches(host: &str, domains: &[&str]) -> bool {
    domains.iter().any(|domain| {
        host == *domain
            || host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

fn path_segments(url: &Url) -> Vec<&str> {
    url.path_segments()
        .map(|segments| segments.filter(|segment| !segment.is_empty()).collect())
        .unwrap_or_default()
}

fn segment_after<'a>(segments: &[&'a str], key: &str) -> Option<&'a str> {
    segments
        .iter()
        .position(|segment| segment.eq_ignore_ascii_case(key))
        .and_then(|index| segments.get(index + 1).copied())
}

fn valid_target_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
}

fn ytdlp_target(
    platform: &'static str,
    id: &str,
    url: &str,
    is_playlist: bool,
) -> Option<YtDlpTarget> {
    if !valid_target_id(id) {
        return None;
    }
    Some(YtDlpTarget {
        platform,
        id: id.to_string(),
        url: url.to_string(),
        is_playlist,
        playlist_end: None,
        fallback_video_url: None,
    })
}

/// Dominios multimedia con soporte nativo/prioritario de yt-dlp.
const KNOWN_YTDLP_DOMAINS: &[&str] = &[
    "youtube.com",
    "youtu.be",
    "tiktok.com",
    "instagram.com",
    "instagr.am",
    "reddit.com",
    "redd.it",
    "twitch.tv",
    "facebook.com",
    "fb.watch",
    "fb.com",
    "vimeo.com",
    "soundcloud.com",
    "bandcamp.com",
    "bilibili.com",
    "b23.tv",
    "kick.com",
    "pinterest.com",
    "pin.it",
];

/// Indica si la URL pertenece a una plataforma multimedia conocida de yt-dlp.
/// Estas URLs se enrutan directamente a yt-dlp sin sondeo HEAD adicional.
pub fn is_known_ytdlp_media_url(url: &str) -> bool {
    if parse_ytdlp_url(url).is_some_and(|target| target.platform != "yt-dlp") {
        return true;
    }
    let Ok(parsed) = Url::parse(url.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host_matches(&host, KNOWN_YTDLP_DOMAINS)
}

/// Detecta enlaces de YouTube, TikTok, Instagram, Reddit, Twitch, Facebook,
/// Vimeo, SoundCloud, Bandcamp, Bilibili, Kick y Pinterest.
pub fn parse_ytdlp_url(url: &str) -> Option<YtDlpTarget> {
    let raw = url.trim();
    let is_ytmusic = Url::parse(raw).ok().is_some_and(|parsed| {
        parsed.host_str().is_some_and(|host| {
            host.trim_end_matches('.')
                .eq_ignore_ascii_case("music.youtube.com")
        })
    });
    if let Some(target) = parse_youtube_url(raw) {
        let platform = if is_ytmusic {
            "YouTube Music"
        } else {
            "YouTube"
        };
        return match target {
            YouTubeTarget::Video { video_id, url } => {
                ytdlp_target(platform, &video_id, &url, false)
            }
            YouTubeTarget::Playlist { list_id, url } => {
                let mut target = ytdlp_target(platform, &list_id, &url, true)?;
                if is_youtube_mix_list_id(&list_id) {
                    target.playlist_end = Some(YOUTUBE_MIX_MAX_ITEMS);
                }
                Some(target)
            }
            YouTubeTarget::Mix {
                list_id,
                seed_video_id,
                url,
            } => {
                let mut target = ytdlp_target(platform, &list_id, &url, true)?;
                target.playlist_end = Some(YOUTUBE_MIX_MAX_ITEMS);
                target.fallback_video_url = Some(canonical_watch_url(&seed_video_id));
                Some(target)
            }
        };
    }

    let parsed = Url::parse(raw).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let segments = path_segments(&parsed);
    let canonical = parsed.to_string();

    // TikTok: /@usuario/video/<id>, /t/<id>, /v/<id> y enlaces cortos vm/vt.
    if host_matches(&host, &["tiktok.com"]) {
        let id = if host.starts_with("vm.") || host.starts_with("vt.") {
            segments.first().copied()
        } else {
            segment_after(&segments, "video")
                .or_else(|| segment_after(&segments, "photo"))
                .or_else(|| segment_after(&segments, "v"))
                .or_else(|| segment_after(&segments, "t"))
        };
        if let Some(target) = id.and_then(|id| ytdlp_target("TikTok", id, &canonical, false)) {
            return Some(target);
        }
    }

    // Instagram: /reel/<id>, /p/<id>, /tv/<id>, /reels/<id>, /stories/<user>/<id>.
    if host_matches(&host, &["instagram.com", "instagr.am"]) {
        if let Some(kind) = segments.first().map(|segment| segment.to_ascii_lowercase()) {
            if matches!(kind.as_str(), "reel" | "reels" | "p" | "tv") {
                if let Some(target) = segments
                    .get(1)
                    .and_then(|id| ytdlp_target("Instagram", id, &canonical, false))
                {
                    return Some(target);
                }
            } else if kind == "stories" {
                if let Some(target) = segments
                    .get(2)
                    .and_then(|id| ytdlp_target("Instagram", id, &canonical, false))
                {
                    return Some(target);
                }
            }
        }
    }

    // Reddit: /r/<sub>/comments/<id>/... y redd.it/<id>.
    if host_matches(&host, &["reddit.com", "redd.it"]) {
        let id = if host == "redd.it" || host.ends_with(".redd.it") {
            segments.first().copied()
        } else {
            segment_after(&segments, "comments")
        };
        if let Some(target) = id.and_then(|id| ytdlp_target("Reddit", id, &canonical, false)) {
            return Some(target);
        }
    }

    // Twitch: /videos/<id>, /<canal>/clip/<slug> y clips.twitch.tv/<slug>.
    if host_matches(&host, &["twitch.tv"]) {
        let id = if host.starts_with("clips.") {
            segments.first().copied()
        } else {
            segment_after(&segments, "videos")
                .or_else(|| segment_after(&segments, "clip"))
                .or_else(|| segment_after(&segments, "video"))
        };
        if let Some(target) = id.and_then(|id| ytdlp_target("Twitch", id, &canonical, false)) {
            return Some(target);
        }
    }

    // Facebook: /watch, /reel/<id>, /videos/<id>, /<usuario>/videos/<id>, fb.watch.
    if host_matches(&host, &["facebook.com", "fb.watch", "fb.com"]) {
        if host.starts_with("fb.watch") {
            if let Some(target) = segments
                .first()
                .and_then(|id| ytdlp_target("Facebook", id, &canonical, false))
            {
                return Some(target);
            }
        }
        if let Some(target) = segment_after(&segments, "reel")
            .or_else(|| segment_after(&segments, "videos"))
            .or_else(|| segment_after(&segments, "video"))
            .and_then(|id| ytdlp_target("Facebook", id, &canonical, false))
        {
            return Some(target);
        }
        if segments
            .first()
            .is_some_and(|segment| segment.eq_ignore_ascii_case("watch"))
        {
            let id = parsed
                .query_pairs()
                .find(|(key, _)| key == "v")
                .map(|(_, value)| value.into_owned())
                .unwrap_or_else(|| "watch".to_string());
            if let Some(target) = ytdlp_target("Facebook", &id, &canonical, false) {
                return Some(target);
            }
        }
    }

    // Vimeo: /<id> o /video/<id>.
    if host_matches(&host, &["vimeo.com"]) {
        let id = segment_after(&segments, "video").or_else(|| {
            segments
                .iter()
                .rev()
                .find(|segment| segment.chars().all(|ch| ch.is_ascii_digit()))
                .copied()
        });
        if let Some(target) = id.and_then(|id| ytdlp_target("Vimeo", id, &canonical, false)) {
            return Some(target);
        }
    }

    // SoundCloud: /<usuario>/<track>, /<usuario>/sets/<lista>, on.soundcloud.com.
    if host_matches(&host, &["soundcloud.com"]) {
        if host.starts_with("on.") {
            if let Some(target) = segments
                .first()
                .and_then(|id| ytdlp_target("SoundCloud", id, &canonical, false))
            {
                return Some(target);
            }
        }
        if segments.len() >= 2 {
            let first = segments[0].to_ascii_lowercase();
            if !matches!(
                first.as_str(),
                "discover" | "stream" | "you" | "search" | "upload" | "signin"
            ) {
                let is_set = segments
                    .iter()
                    .any(|segment| segment.eq_ignore_ascii_case("sets"));
                let id = if is_set {
                    segment_after(&segments, "sets")
                } else {
                    segments.last().copied()
                };
                if let Some(target) =
                    id.and_then(|id| ytdlp_target("SoundCloud", id, &canonical, is_set))
                {
                    return Some(target);
                }
            }
        }
    }

    // Bandcamp: https://<artista>.bandcamp.com/track/<slug> o /album/<slug>.
    if host.ends_with(".bandcamp.com") || host == "bandcamp.com" {
        let is_album = segments
            .first()
            .is_some_and(|segment| segment.eq_ignore_ascii_case("album"));
        let id = segment_after(&segments, "track").or_else(|| segment_after(&segments, "album"));
        if let Some(target) = id.and_then(|id| ytdlp_target("Bandcamp", id, &canonical, is_album)) {
            return Some(target);
        }
    }

    // Bilibili: /video/BV... o /video/av... y enlaces cortos b23.tv.
    if host_matches(&host, &["bilibili.com", "b23.tv"]) {
        let id = if host == "b23.tv" || host.ends_with(".b23.tv") {
            segments.first().copied()
        } else {
            segment_after(&segments, "video")
        };
        if let Some(target) = id.and_then(|id| ytdlp_target("Bilibili", id, &canonical, false)) {
            return Some(target);
        }
    }

    // Kick: VODs y clips (/<canal>/videos/<id>, /<canal>/clips/<id>, /video/<id>).
    if host_matches(&host, &["kick.com"]) {
        let id = segment_after(&segments, "videos")
            .or_else(|| segment_after(&segments, "clips"))
            .or_else(|| segment_after(&segments, "video"))
            .or_else(|| segment_after(&segments, "clip"));
        if let Some(target) = id.and_then(|id| ytdlp_target("Kick", id, &canonical, false)) {
            return Some(target);
        }
    }

    // Pinterest: /pin/<id> y pin.it/<id>.
    if host_matches(&host, &["pinterest.com", "pin.it"]) {
        let id = if host == "pin.it" || host.ends_with(".pin.it") {
            segments.first().copied()
        } else {
            segment_after(&segments, "pin")
        };
        if let Some(target) = id.and_then(|id| ytdlp_target("Pinterest", id, &canonical, false)) {
            return Some(target);
        }
    }

    // Respaldo genérico: cualquier URL HTTP(S) puede intentarse con yt-dlp.
    let fallback_id = segments
        .iter()
        .rev()
        .find(|segment| valid_target_id(segment) && !segment.eq_ignore_ascii_case("watch"))
        .copied()
        .unwrap_or(host.as_str());
    ytdlp_target("yt-dlp", fallback_id, &canonical, false)
}

/// Indica si la URL pertenece a una plataforma abierta de música que debe
/// preseleccionar Modo Audio: YouTube Music, SoundCloud o Bandcamp.
pub fn is_open_audio_platform_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    parse_ytdlp_url(url).is_some_and(|target| {
        matches!(target.platform, "YouTube Music" | "SoundCloud" | "Bandcamp")
    })
}

/// Detecta plataformas cifradas con DRM que MediaGlass no soporta ni elude.
pub fn is_drm_platform_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host_matches(
        &host,
        &[
            "spotify.com",
            "spotify.link",
            "music.apple.com",
            "deezer.com",
            "tidal.com",
            "music.amazon.com",
            "pandora.com",
        ],
    )
}

/// Límite por defecto de resultados de búsqueda integrada.
pub const SEARCH_DEFAULT_LIMIT: usize = 10;
/// Límite máximo permitido de resultados de búsqueda.
pub const SEARCH_MAX_LIMIT: usize = 15;
/// Longitud máxima aceptada para una consulta de búsqueda.
pub const SEARCH_QUERY_MAX_CHARS: usize = 200;
/// Tiempo máximo por defecto para una búsqueda en yt-dlp.
pub const SEARCH_TIMEOUT: Duration = Duration::from_secs(30);
/// Códigos de error estables para la búsqueda integrada.
pub const ERROR_CODE_SEARCH_QUERY: &str = "ERR_SEARCH_QUERY";
pub const ERROR_CODE_SEARCH_SOURCE: &str = "ERR_SEARCH_SOURCE";
pub const ERROR_CODE_SEARCH_FAILED: &str = "ERR_SEARCH_FAILED";
pub const ERROR_CODE_SEARCH_CANCELLED: &str = "ERR_SEARCH_CANCELLED";

/// Normaliza la fuente de búsqueda contra una lista blanca estricta.
pub fn normalize_search_source(value: &str) -> Result<&'static str, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "youtube" => Ok("youtube"),
        "soundcloud" => Ok("soundcloud"),
        _ => Err(ERROR_CODE_SEARCH_SOURCE.to_string()),
    }
}

/// Sanea una consulta: elimina controles, colapsa espacios y trunca a 200 chars.
pub fn sanitize_search_query(value: &str) -> Result<String, String> {
    let cleaned: String = value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated: String = collapsed.chars().take(SEARCH_QUERY_MAX_CHARS).collect();
    let trimmed = truncated.trim().to_string();
    if trimmed.is_empty() {
        Err(ERROR_CODE_SEARCH_QUERY.to_string())
    } else {
        Ok(trimmed)
    }
}

/// Acota el límite de resultados al rango 1..=15 (10 por defecto).
pub fn normalize_search_limit(limit: Option<u8>) -> usize {
    limit
        .map(|value| (value as usize).clamp(1, SEARCH_MAX_LIMIT))
        .unwrap_or(SEARCH_DEFAULT_LIMIT)
}

/// Construye argumentos seguros de búsqueda para yt-dlp.
pub fn build_search_args(
    source: &str,
    query: &str,
    limit: Option<u8>,
) -> Result<Vec<String>, String> {
    let source = normalize_search_source(source)?;
    let query = sanitize_search_query(query)?;
    let limit = normalize_search_limit(limit);
    let prefix = match source {
        "youtube" => "ytsearch",
        "soundcloud" => "scsearch",
        _ => return Err(ERROR_CODE_SEARCH_SOURCE.to_string()),
    };
    Ok(vec![
        "--flat-playlist".to_string(),
        "--dump-json".to_string(),
        "--no-warnings".to_string(),
        "--".to_string(),
        format!("{prefix}{limit}:{query}"),
    ])
}

fn is_https_search_url(raw: &str) -> bool {
    Url::parse(raw)
        .ok()
        .is_some_and(|url| url.scheme() == "https")
}

fn search_result_thumbnail(object: &serde_json::Map<String, Value>) -> Option<String> {
    if let Some(url) = object
        .get("thumbnail")
        .and_then(value_to_trimmed_string)
        .filter(|url| is_https_search_url(url))
    {
        return Some(url);
    }
    let list = object.get("thumbnails").and_then(Value::as_array)?;
    list.iter().rev().find_map(|item| {
        let url = item.get("url").and_then(value_to_trimmed_string)?;
        is_https_search_url(&url).then_some(url)
    })
}

fn validate_search_webpage_url(raw: &str, source: &str) -> Option<String> {
    let parsed = Url::parse(raw.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed
        .host_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let allowed = match source {
        "youtube" => {
            host == "youtube.com"
                || host.ends_with(".youtube.com")
                || host == "youtu.be"
                || host.ends_with(".youtu.be")
        }
        "soundcloud" => host == "soundcloud.com" || host.ends_with(".soundcloud.com"),
        _ => false,
    };
    allowed.then(|| parsed.to_string())
}

fn search_item_from_value(value: &Value, source: &str) -> Option<SearchResultItem> {
    let object = value.as_object()?;
    let id = object.get("id").and_then(value_to_trimmed_string)?;
    let raw_webpage = object
        .get("webpage_url")
        .and_then(value_to_trimmed_string)
        .or_else(|| object.get("url").and_then(value_to_trimmed_string))
        .or_else(|| object.get("original_url").and_then(value_to_trimmed_string))?;
    let webpage_url = validate_search_webpage_url(&raw_webpage, source)?;
    let title = object
        .get("title")
        .and_then(value_to_trimmed_string)
        .unwrap_or_else(|| id.clone());
    let uploader = ["uploader", "channel", "artist", "creator"]
        .iter()
        .find_map(|key| object.get(*key).and_then(value_to_trimmed_string))
        .unwrap_or_default();
    let duration_secs = object
        .get("duration")
        .and_then(|value| {
            value.as_f64().or_else(|| {
                value
                    .as_str()
                    .and_then(|text| text.trim().parse::<f64>().ok())
            })
        })
        .filter(|duration| duration.is_finite() && *duration >= 0.0)
        .map(|duration| duration.round() as u64);
    Some(SearchResultItem {
        id,
        title,
        uploader,
        duration_secs,
        thumbnail_url: search_result_thumbnail(object),
        webpage_url,
        source: source.to_string(),
    })
}

/// Parsea la salida de yt-dlp (un objeto JSON por línea) y descarta resultados
/// con URLs que no sean HTTPS del dominio esperado para la fuente.
pub fn parse_search_results(stdout: &str, source: &str) -> Result<Vec<SearchResultItem>, String> {
    let source = normalize_search_source(source)?;
    let mut results = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(item) = search_item_from_value(&value, source) {
            results.push(item);
        }
    }
    Ok(results)
}

async fn wait_for_search_cancel(cancel: Option<oneshot::Receiver<()>>) {
    if let Some(receiver) = cancel {
        let _ = receiver.await;
    } else {
        std::future::pending::<()>().await;
    }
}

/// Ejecuta una búsqueda en yt-dlp con timeout y cancelación opcional.
pub async fn search_media_with_timeout(
    app: &AppHandle,
    source: &str,
    query: &str,
    limit: Option<u8>,
    timeout: Duration,
    cancel: Option<oneshot::Receiver<()>>,
) -> Result<Vec<SearchResultItem>, String> {
    let source = normalize_search_source(source)?;
    let args = build_search_args(source, query, limit)?;
    let limit = normalize_search_limit(limit);
    let executable = ensure_yt_dlp(app).await?;
    let mut command = yt_dlp_process(&executable);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = tokio::select! {
        _ = wait_for_search_cancel(cancel) => {
            return Err(ERROR_CODE_SEARCH_CANCELLED.to_string());
        }
        result = tokio::time::timeout(timeout, command.output()) => {
            match result {
                Ok(output) => output,
                Err(_) => {
                    emit_log(app, "warn", "La búsqueda en yt-dlp superó el tiempo máximo.", None);
                    return Err(ERROR_CODE_SEARCH_FAILED.to_string());
                }
            }
        }
    };
    let output = match output {
        Ok(output) => output,
        Err(error) => {
            emit_log(
                app,
                "warn",
                format!("No se pudo ejecutar yt-dlp para buscar: {error}"),
                None,
            );
            return Err(ERROR_CODE_SEARCH_FAILED.to_string());
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("error desconocido");
        let detail: String = detail.chars().take(180).collect();
        emit_log(
            app,
            "warn",
            format!("La búsqueda en yt-dlp falló: {detail}"),
            None,
        );
        return Err(ERROR_CODE_SEARCH_FAILED.to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut results = parse_search_results(&stdout, source)?;
    results.truncate(limit);
    Ok(results)
}

/// Busca música o videos usando el timeout y límite por defecto.
#[allow(dead_code)]
pub async fn search_media(
    app: &AppHandle,
    source: &str,
    query: &str,
    limit: Option<u8>,
) -> Result<Vec<SearchResultItem>, String> {
    search_media_with_timeout(app, source, query, limit, SEARCH_TIMEOUT, None).await
}

/// Entrada individual devuelta por yt-dlp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YouTubeEntry {
    pub video_id: String,
    pub title: String,
    pub webpage_url: String,
    pub thumbnail_url: Option<String>,
}

/// Resultado del JSON de `yt-dlp --dump-single-json --flat-playlist`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedYouTube {
    pub title: Option<String>,
    pub entries: Vec<YouTubeEntry>,
    pub is_playlist: bool,
}

fn value_to_trimmed_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.trim().to_string()).filter(|text| !text.is_empty()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn extract_video_id_from_url(value: &str) -> Option<String> {
    match parse_youtube_url(value)? {
        YouTubeTarget::Video { video_id, .. } => Some(video_id),
        YouTubeTarget::Mix { seed_video_id, .. } => Some(seed_video_id),
        YouTubeTarget::Playlist { .. } => None,
    }
}

fn thumbnail_url_from_value(object: &serde_json::Map<String, Value>) -> Option<String> {
    if let Some(url) = object
        .get("thumbnail")
        .and_then(value_to_trimmed_string)
        .filter(|url| url.to_ascii_lowercase().starts_with("https://"))
    {
        return Some(url);
    }
    let list = object.get("thumbnails").and_then(Value::as_array)?;
    list.iter().rev().find_map(|item| {
        let url = item.get("url").and_then(value_to_trimmed_string)?;
        url.to_ascii_lowercase()
            .starts_with("https://")
            .then_some(url)
    })
}

fn youtube_entry_from_value(value: &Value) -> Option<YouTubeEntry> {
    let object = value.as_object()?;
    let webpage_candidate = object
        .get("webpage_url")
        .and_then(value_to_trimmed_string)
        .or_else(|| object.get("original_url").and_then(value_to_trimmed_string))
        .or_else(|| {
            object
                .get("url")
                .and_then(value_to_trimmed_string)
                .filter(|url| url.starts_with("http"))
        });

    let mut video_id = object.get("id").and_then(value_to_trimmed_string);
    if video_id.is_none() {
        video_id = webpage_candidate
            .as_deref()
            .and_then(extract_video_id_from_url);
    }
    let video_id = video_id?;

    let title = object
        .get("title")
        .and_then(value_to_trimmed_string)
        .unwrap_or_else(|| format!("Video {video_id}"));
    // Conserva la URL completa de la entrada (webpage_url/original_url/url).
    // No se reescribe aquí a youtube.com: eso solo debe ocurrir al construir
    // tareas de YouTube cuando la entrada no trae una URL completa.
    let webpage_url = webpage_candidate
        .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
        .unwrap_or_default();

    Some(YouTubeEntry {
        video_id,
        title,
        webpage_url,
        thumbnail_url: thumbnail_url_from_value(object),
    })
}

fn entry_thumbnail_url(entry: &YouTubeEntry, platform: &str) -> Option<String> {
    entry.thumbnail_url.clone().or_else(|| {
        ((platform == "YouTube" || platform == "YouTube Music")
            && is_valid_video_id(&entry.video_id))
        .then(|| format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", entry.video_id))
    })
}

fn entry_task_url(entry: &YouTubeEntry, target: &YtDlpTarget) -> String {
    let webpage = entry.webpage_url.trim();
    if webpage.starts_with("http://") || webpage.starts_with("https://") {
        return webpage.to_string();
    }
    if target.platform == "YouTube" || target.platform == "YouTube Music" {
        return canonical_watch_url(&entry.video_id);
    }
    target.url.clone()
}

/// Parsea el JSON de metadatos de yt-dlp (video individual o playlist).
pub fn parse_yt_dlp_json(json: &str, playlist_request: bool) -> Result<ParsedYouTube, String> {
    let value: Value = serde_json::from_str(json)
        .map_err(|error| format!("yt-dlp devolvió un JSON inválido: {error}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "yt-dlp devolvió una respuesta inesperada.".to_string())?;

    let entries_value = object.get("entries").and_then(Value::as_array);
    let is_playlist = playlist_request
        || object.get("_type").and_then(Value::as_str) == Some("playlist")
        || entries_value.is_some();

    let title = object.get("title").and_then(value_to_trimmed_string);

    let mut entries = Vec::new();
    if let Some(list) = entries_value {
        for item in list {
            if let Some(entry) = youtube_entry_from_value(item) {
                entries.push(entry);
            }
        }
    } else if let Some(entry) = youtube_entry_from_value(&value) {
        entries.push(entry);
    }

    if entries.is_empty() {
        return Err("yt-dlp no devolvió videos descargables para este enlace.".to_string());
    }

    Ok(ParsedYouTube {
        title,
        entries,
        is_playlist,
    })
}

fn fold_ascii_char(character: char) -> Option<char> {
    Some(match character {
        'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' => 'a',
        'Á' | 'À' | 'Ä' | 'Â' | 'Ã' | 'Å' => 'A',
        'é' | 'è' | 'ë' | 'ê' => 'e',
        'É' | 'È' | 'Ë' | 'Ê' => 'E',
        'í' | 'ì' | 'ï' | 'î' => 'i',
        'Í' | 'Ì' | 'Ï' | 'Î' => 'I',
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
        'Ó' | 'Ò' | 'Ö' | 'Ô' | 'Õ' => 'O',
        'ú' | 'ù' | 'ü' | 'û' => 'u',
        'Ú' | 'Ù' | 'Ü' | 'Û' => 'U',
        'ñ' => 'n',
        'Ñ' => 'N',
        'ç' => 'c',
        'Ç' => 'C',
        _ => return None,
    })
}

/// Sanitiza un componente de nombre de archivo a ASCII seguro para NTFS/yt-dlp.
pub(crate) fn sanitize_ytdlp_filename_part(raw: &str, fallback: &str) -> String {
    let mut cleaned = String::new();
    let mut last_space = false;
    for character in raw.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '(' | ')' | '.') {
            cleaned.push(character);
            last_space = false;
        } else if let Some(folded) = fold_ascii_char(character) {
            cleaned.push(folded);
            last_space = false;
        } else if !last_space {
            cleaned.push(' ');
            last_space = true;
        }
    }
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed
        .trim_matches(|character: char| character == '.' || character == ' ')
        .to_string();
    let mut limited: String = trimmed.chars().take(80).collect();
    limited = limited
        .trim()
        .trim_matches(|character: char| character == '.')
        .to_string();
    if limited.is_empty() {
        fallback.to_string()
    } else {
        limited
    }
}

fn youtube_file_name_with_extension(title: &str, video_id: &str, extension: &str) -> String {
    let safe_title = sanitize_ytdlp_filename_part(title, "video");
    let safe_id = sanitize_ytdlp_filename_part(video_id, "video");
    format!("{safe_title} [{safe_id}].{extension}")
}

#[cfg(test)]
fn youtube_file_name(title: &str, video_id: &str, quality: YouTubeQuality) -> String {
    youtube_file_name_with_extension(title, video_id, quality.extension())
}

/// Opciones efectivas para construir tareas en Modo Audio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AudioTaskOptions {
    pub format: String,
    pub quality: String,
    pub embed_metadata: bool,
    pub embed_thumbnail: bool,
}

#[cfg(test)]
fn build_ytdlp_tasks(
    parsed: &ParsedYouTube,
    target: &YtDlpTarget,
    quality: YouTubeQuality,
    cookies_browser: Option<&str>,
    dest_dir: &Path,
) -> Vec<DownloadTask> {
    let legacy_audio = (quality == YouTubeQuality::Audio).then(|| AudioTaskOptions {
        format: "m4a".to_string(),
        quality: "best".to_string(),
        embed_metadata: true,
        embed_thumbnail: true,
    });
    build_ytdlp_tasks_with_audio(
        parsed,
        target,
        quality,
        cookies_browser,
        dest_dir,
        legacy_audio.as_ref(),
    )
}

fn build_ytdlp_tasks_with_audio(
    parsed: &ParsedYouTube,
    target: &YtDlpTarget,
    quality: YouTubeQuality,
    cookies_browser: Option<&str>,
    dest_dir: &Path,
    audio_options: Option<&AudioTaskOptions>,
) -> Vec<DownloadTask> {
    let platform = target.platform;
    let platform_slug = platform.to_ascii_lowercase();
    let playlist_mode = target.is_playlist || parsed.is_playlist;
    let created_at = now_unix_secs();
    let folder_root = dest_dir.join(platform);
    let is_audio = quality == YouTubeQuality::Audio;
    let audio = if is_audio {
        let options = audio_options.cloned().unwrap_or(AudioTaskOptions {
            format: "m4a".to_string(),
            quality: "best".to_string(),
            embed_metadata: true,
            embed_thumbnail: true,
        });
        let format = validate_audio_format(&options.format).unwrap_or_else(|_| "m4a".to_string());
        let quality_value =
            validate_audio_quality(&options.quality).unwrap_or_else(|_| "best".to_string());
        Some(AudioTaskOptions {
            format,
            quality: quality_value,
            embed_metadata: options.embed_metadata,
            embed_thumbnail: options.embed_thumbnail,
        })
    } else {
        None
    };
    let extension = audio
        .as_ref()
        .map(|options| options.format.as_str())
        .unwrap_or_else(|| quality.extension());
    let audio_format = audio.as_ref().map(|options| options.format.clone());
    let audio_quality = audio.as_ref().map(|options| options.quality.clone());
    let embed_metadata = audio
        .as_ref()
        .map(|options| options.embed_metadata)
        .unwrap_or(true);
    let embed_thumbnail = audio
        .as_ref()
        .map(|options| options.embed_thumbnail)
        .unwrap_or(true);

    if playlist_mode {
        let playlist_title = parsed
            .title
            .clone()
            .unwrap_or_else(|| format!("Lista de {platform}"));
        let fallback_folder = format!("{platform_slug}_playlist");
        let folder_name = sanitize_component(&playlist_title, &fallback_folder);
        let folder = folder_root.join(&folder_name);
        let is_youtube_family = platform == "YouTube" || platform == "YouTube Music";
        let group_id = if is_youtube_family {
            format!(
                "youtube-playlist-{}",
                sanitize_component(&target.id, "lista")
            )
        } else {
            format!(
                "{platform_slug}-playlist-{}",
                sanitize_component(&target.id, "lista")
            )
        };
        let group_title = playlist_title;
        let group_dir = folder.to_string_lossy().into_owned();
        let total = parsed.entries.len();

        parsed
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let file_name =
                    youtube_file_name_with_extension(&entry.title, &entry.video_id, extension);
                let dest_path = folder.join(&file_name);
                let (thumbnail_url, thumbnail_cache_key) =
                    crate::core::thumbnails::thumbnail_fields(entry_thumbnail_url(entry, platform));
                DownloadTask {
                    id: Uuid::new_v4().to_string(),
                    provider: platform.to_string(),
                    url: entry_task_url(entry, target),
                    title: entry.title.clone(),
                    page: (index + 1) as u32,
                    page_count: total as u32,
                    file_name,
                    dest_path: dest_path.to_string_lossy().into_owned(),
                    headers: HashMap::new(),
                    status: TaskStatus::Queued,
                    downloaded_bytes: 0,
                    total_bytes: None,
                    error: None,
                    attempts: 0,
                    courtesy_delay_ms: 250,
                    created_at,
                    group_id: group_id.clone(),
                    group_title: group_title.clone(),
                    group_dir: group_dir.clone(),
                    post_process: None,
                    thumbnail_url,
                    thumbnail_cache_key,
                    audio_only: is_audio,
                    audio_format: audio_format.clone(),
                    audio_quality: audio_quality.clone(),
                    embed_metadata,
                    embed_thumbnail,
                    youtube_quality: Some(quality.as_str().to_string()),
                    youtube_cookies_browser: cookies_browser.map(str::to_string),
                    mega_key: None,
                    mega_iv: None,
                    priority: crate::models::TaskPriority::Normal,
                    queue_order: 0,
                }
            })
            .collect()
    } else {
        let entry = &parsed.entries[0];
        let folder = folder_root;
        let file_name = youtube_file_name_with_extension(&entry.title, &entry.video_id, extension);
        let dest_path = folder.join(&file_name);
        let group_dir = folder.to_string_lossy().into_owned();
        let group_title = entry.title.clone();
        let is_youtube_family = platform == "YouTube" || platform == "YouTube Music";
        let group_id = if is_youtube_family {
            format!("youtube-video-{}", sanitize_component(&target.id, "video"))
        } else {
            format!(
                "{platform_slug}-video-{}",
                sanitize_component(&target.id, "video")
            )
        };
        let (thumbnail_url, thumbnail_cache_key) =
            crate::core::thumbnails::thumbnail_fields(entry_thumbnail_url(entry, platform));
        vec![DownloadTask {
            id: Uuid::new_v4().to_string(),
            provider: platform.to_string(),
            url: entry_task_url(entry, target),
            title: entry.title.clone(),
            page: 1,
            page_count: 1,
            file_name,
            dest_path: dest_path.to_string_lossy().into_owned(),
            headers: HashMap::new(),
            status: TaskStatus::Queued,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
            attempts: 0,
            courtesy_delay_ms: 250,
            created_at,
            group_id,
            group_title,
            group_dir,
            post_process: None,
            thumbnail_url,
            thumbnail_cache_key,
            audio_only: is_audio,
            audio_format,
            audio_quality,
            embed_metadata,
            embed_thumbnail,
            youtube_quality: Some(quality.as_str().to_string()),
            youtube_cookies_browser: cookies_browser.map(str::to_string),
            mega_key: None,
            mega_iv: None,
            priority: crate::models::TaskPriority::Normal,
            queue_order: 0,
        }]
    }
}

fn find_in_path_in(paths: &std::ffi::OsStr, name: &str) -> Option<PathBuf> {
    std::env::split_paths(paths)
        // Ignora entradas relativas (".", "") para no ejecutar un yt-dlp.exe
        // arbitrario colocado en el directorio actual.
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(name))
        .find(|candidate| candidate.is_file())
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    find_in_path_in(&paths, name)
}

/// Extrae el SHA-256 esperado para `file_name` desde el archivo SHA2-256SUMS.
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
        if name == file_name
            && hash.len() == 64
            && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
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
        let read = file.read(&mut buffer).await.map_err(|error| {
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

/// Verifica el SHA-256 de un archivo contra el hash hexadecimal esperado.
async fn verify_sha256_file(path: &Path, expected_hex: &str) -> Result<(), String> {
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

async fn fetch_yt_dlp_expected_sha256(client: &Client) -> Result<String, String> {
    let response = client
        .get(YT_DLP_CHECKSUMS_URL)
        .header(reqwest::header::USER_AGENT, YT_DLP_DOWNLOAD_USER_AGENT)
        .send()
        .await
        .map_err(|error| {
            format!(
                "No se pudo descargar SHA2-256SUMS de yt-dlp: {}",
                error.without_url()
            )
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "No se pudo descargar SHA2-256SUMS de yt-dlp (HTTP {}).",
            status.as_u16()
        ));
    }
    let body = response.text().await.map_err(|error| {
        format!(
            "No se pudo leer SHA2-256SUMS de yt-dlp: {}",
            error.without_url()
        )
    })?;
    parse_sha256_for_file(&body, YT_DLP_FILENAME).ok_or_else(|| {
        "SHA2-256SUMS no contiene un hash SHA-256 válido para yt-dlp.exe.".to_string()
    })
}

/// Localiza yt-dlp.exe en app_data_dir/bin o en PATH; si falta, lo descarga.
pub async fn ensure_yt_dlp(app: &AppHandle) -> Result<PathBuf, String> {
    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("No se pudo obtener la carpeta de datos: {error}"))?;
    let target = app_data_dir.join("bin").join(YT_DLP_FILENAME);
    if target.is_file() {
        return Ok(target);
    }
    if let Some(found) = find_in_path(YT_DLP_FILENAME) {
        return Ok(found);
    }
    download_yt_dlp_to(app, &target, false).await?;
    Ok(target)
}

async fn download_yt_dlp_to(
    app: &AppHandle,
    target: &Path,
    force_update: bool,
) -> Result<(), String> {
    let Some(bin_dir) = target.parent() else {
        return Err("La ruta de yt-dlp no tiene carpeta padre.".to_string());
    };
    if force_update {
        emit_log(
            app,
            "info",
            "Buscando la última versión de yt-dlp.exe en GitHub...",
            None,
        );
    } else {
        emit_log(
            app,
            "info",
            "yt-dlp no está instalado. Descargando yt-dlp.exe desde el release oficial de GitHub...",
            None,
        );
    }
    tokio::fs::create_dir_all(bin_dir)
        .await
        .map_err(|error| format!("No se pudo crear la carpeta para yt-dlp: {error}"))?;

    let temp_path = bin_dir.join(format!("{YT_DLP_FILENAME}.download"));
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|error| format!("No se pudo preparar la descarga de yt-dlp: {error}"))?;

    // Obtiene primero el hash oficial publicado por el release de yt-dlp.
    let expected_sha256 = fetch_yt_dlp_expected_sha256(&client).await?;

    let response = client
        .get(YT_DLP_DOWNLOAD_URL)
        .header(reqwest::header::USER_AGENT, YT_DLP_DOWNLOAD_USER_AGENT)
        .send()
        .await
        .map_err(|error| format!("No se pudo descargar yt-dlp.exe: {}", error.without_url()))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "No se pudo descargar yt-dlp.exe (HTTP {}).",
            status.as_u16()
        ));
    }

    let total_bytes = response.content_length();
    if let Some(total) = total_bytes {
        emit_log(
            app,
            "info",
            format!(
                "Descargando yt-dlp.exe ({:.1} MB)...",
                total as f64 / 1_048_576.0
            ),
            None,
        );
    }

    let mut file = tokio::fs::File::create(&temp_path)
        .await
        .map_err(|error| format!("No se pudo crear el archivo temporal de yt-dlp: {error}"))?;
    let mut stream = response.bytes_stream();
    let mut downloaded = 0u64;
    let mut next_percent = 25u8;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk
            .map_err(|error| format!("Corte al descargar yt-dlp.exe: {}", error.without_url()))?;
        file.write_all(&chunk)
            .await
            .map_err(|error| format!("No se pudo escribir yt-dlp.exe: {error}"))?;
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if let Some(total) = total_bytes.filter(|total| *total > 0) {
            let percent = ((downloaded.saturating_mul(100)) / total).min(100) as u8;
            while percent >= next_percent && next_percent <= 75 {
                emit_log(
                    app,
                    "info",
                    format!("yt-dlp.exe: {next_percent}% descargado"),
                    None,
                );
                next_percent = next_percent.saturating_add(25);
            }
        }
    }
    if let Err(error) = file.flush().await {
        let _ = tokio::fs::remove_file(&temp_path).await;
        return Err(format!(
            "No se pudo finalizar la descarga de yt-dlp: {error}"
        ));
    }
    drop(file);

    if let Err(error) = verify_sha256_file(&temp_path, &expected_sha256).await {
        let _ = tokio::fs::remove_file(&temp_path).await;
        return Err(format!(
            "No se pudo verificar la integridad de yt-dlp.exe: {error} Se eliminó el temporal y no se instaló."
        ));
    }
    emit_log(
        app,
        "info",
        "SHA-256 de yt-dlp.exe verificado correctamente.",
        None,
    );

    if target.exists() {
        if let Err(error) = tokio::fs::remove_file(target).await {
            let _ = tokio::fs::remove_file(&temp_path).await;
            return Err(format!(
                "No se pudo reemplazar yt-dlp.exe (¿está en uso?): {error}"
            ));
        }
    }
    if let Err(error) = tokio::fs::rename(&temp_path, target).await {
        let _ = tokio::fs::remove_file(&temp_path).await;
        return Err(format!(
            "No se pudo instalar yt-dlp.exe en '{}': {error}",
            target.display()
        ));
    }
    emit_log(
        app,
        "info",
        if force_update {
            "yt-dlp.exe actualizado correctamente."
        } else {
            "yt-dlp.exe instalado correctamente."
        },
        None,
    );
    Ok(())
}

/// Fuerza la descarga de la última versión oficial y devuelve la versión instalada.
pub async fn update_yt_dlp(app: &AppHandle) -> Result<String, String> {
    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("No se pudo obtener la carpeta de datos: {error}"))?;
    let target = app_data_dir.join("bin").join(YT_DLP_FILENAME);
    download_yt_dlp_to(app, &target, true).await?;
    let version = installed_yt_dlp_version(&target).await?;
    emit_log(
        app,
        "info",
        format!("yt-dlp actualizado a la versión {version}."),
        None,
    );
    Ok(version)
}

/// Devuelve la versión instalada de yt-dlp, o None si todavía no existe.
pub async fn yt_dlp_version(app: &AppHandle) -> Result<Option<String>, String> {
    let app_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("No se pudo obtener la carpeta de datos: {error}"))?;
    let local = app_data_dir.join("bin").join(YT_DLP_FILENAME);
    let executable = if local.is_file() {
        local
    } else if let Some(found) = find_in_path(YT_DLP_FILENAME) {
        found
    } else {
        return Ok(None);
    };
    installed_yt_dlp_version(&executable).await.map(Some)
}

async fn installed_yt_dlp_version(executable: &Path) -> Result<String, String> {
    let mut command = yt_dlp_process(executable);
    command.arg("--version");
    let output = tokio::time::timeout(Duration::from_secs(15), command.output())
        .await
        .map_err(|_| "yt-dlp tardó demasiado en responder a --version.".to_string())?
        .map_err(|error| format!("No se pudo ejecutar yt-dlp --version: {error}"))?;
    if !output.status.success() {
        return Err("yt-dlp no pudo informar su versión.".to_string());
    }
    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if version.is_empty() {
        Err("yt-dlp no devolvió una versión válida.".to_string())
    } else {
        Ok(version)
    }
}

/// Crea un comando oculto de yt-dlp (sin ventana de consola en Windows).
pub(crate) fn yt_dlp_process(executable: &Path) -> tokio::process::Command {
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

    command
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8");
    command
}

fn yt_dlp_base_download_args(
    output_path: &Path,
    cookies_browser: Option<&str>,
    rate_limit_kbps: Option<u64>,
) -> Vec<String> {
    let mut args = vec![
        "--no-warnings".to_string(),
        "--newline".to_string(),
        "--no-playlist".to_string(),
        "--windows-filenames".to_string(),
        "--restrict-filenames".to_string(),
        "--progress-template".to_string(),
        YT_DLP_PROGRESS_TEMPLATE.to_string(),
        "-o".to_string(),
        output_path.to_string_lossy().into_owned(),
    ];
    if let Some(browser) = cookies_browser {
        args.push("--cookies-from-browser".to_string());
        args.push(browser.to_string());
    }
    if let Some(kbps) = rate_limit_kbps.filter(|limit| *limit > 0) {
        args.push("--limit-rate".to_string());
        args.push(format!("{kbps}K"));
    }
    args
}

fn push_ytdlp_url_tail(args: &mut Vec<String>, url: &str) {
    // `--` impide que la URL se interprete como argumento de yt-dlp.
    args.push("--".to_string());
    args.push(url.to_string());
}

/// Argumentos para descargar un video/audio individual con yt-dlp.
pub(crate) fn yt_dlp_download_args(
    url: &str,
    output_path: &Path,
    quality: YouTubeQuality,
    cookies_browser: Option<&str>,
    rate_limit_kbps: Option<u64>,
) -> Vec<String> {
    let mut args = yt_dlp_base_download_args(output_path, cookies_browser, rate_limit_kbps);
    args.push("-f".to_string());
    args.push(quality.format_selector().to_string());
    if quality != YouTubeQuality::Audio {
        args.push("--merge-output-format".to_string());
        args.push("mp4".to_string());
    }
    push_ytdlp_url_tail(&mut args, url);
    args
}

/// Argumentos seguros de Modo Audio con recodificación, metadatos y carátula.
/// Valida formato/calidad con listas blancas estrictas antes de construir flags.
#[allow(clippy::too_many_arguments)]
pub(crate) fn yt_dlp_audio_download_args(
    url: &str,
    output_path: &Path,
    format: &str,
    quality: &str,
    embed_metadata: bool,
    embed_thumbnail: bool,
    ffmpeg_location: &Path,
    cookies_browser: Option<&str>,
    rate_limit_kbps: Option<u64>,
) -> Result<Vec<String>, String> {
    let format = validate_audio_format(format)?;
    let quality = validate_audio_quality(quality)?;
    let mut args = yt_dlp_base_download_args(output_path, cookies_browser, rate_limit_kbps);
    args.push("-f".to_string());
    args.push("bestaudio/best".to_string());
    args.push("--extract-audio".to_string());
    args.push("--audio-format".to_string());
    args.push(format);
    args.push("--audio-quality".to_string());
    args.push(if quality == "best" {
        "0".to_string()
    } else {
        format!("{quality}K")
    });
    if embed_metadata {
        args.push("--embed-metadata".to_string());
    }
    if embed_thumbnail {
        args.push("--embed-thumbnail".to_string());
    }
    args.push("--ffmpeg-location".to_string());
    args.push(ffmpeg_location.to_string_lossy().into_owned());
    push_ytdlp_url_tail(&mut args, url);
    Ok(args)
}

/// Fallback sin recodificación ni incrustación cuando ffmpeg no está disponible.
pub(crate) fn yt_dlp_native_audio_fallback_args(
    url: &str,
    output_path: &Path,
    format: &str,
    cookies_browser: Option<&str>,
    rate_limit_kbps: Option<u64>,
) -> Vec<String> {
    let format = validate_audio_format(format).unwrap_or_else(|_| "m4a".to_string());
    let selector = match format.as_str() {
        "mp3" => "bestaudio[ext=mp3]/bestaudio[ext=m4a]/bestaudio",
        "m4a" => "bestaudio[ext=m4a]/bestaudio",
        "opus" => "bestaudio[ext=opus]/bestaudio[ext=webm]/bestaudio",
        "flac" => "bestaudio[ext=flac]/bestaudio[ext=m4a]/bestaudio",
        _ => "bestaudio[ext=m4a]/bestaudio[ext=mp3]",
    };
    let mut args = yt_dlp_base_download_args(output_path, cookies_browser, rate_limit_kbps);
    args.push("-f".to_string());
    args.push(selector.to_string());
    push_ytdlp_url_tail(&mut args, url);
    args
}

/// Progreso parseado de una línea de yt-dlp con --progress-template.
/// Progreso parseado de una línea de yt-dlp con --progress-template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YtDlpProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

fn parse_optional_number(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("na")
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("null")
    {
        return None;
    }
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| value.round() as u64)
}

/// Extrae bytes descargados y total de una línea de progreso de yt-dlp.
pub fn parse_yt_dlp_progress_line(line: &str) -> Option<YtDlpProgress> {
    let marker_index = line.find(YT_DLP_PROGRESS_MARKER)?;
    let rest = &line[marker_index + YT_DLP_PROGRESS_MARKER.len()..];
    let mut parts = rest.split('|');
    let downloaded_bytes = parse_optional_number(parts.next()?)?;
    let total = parts.next().and_then(parse_optional_number);
    let estimate = parts.next().and_then(parse_optional_number);
    Some(YtDlpProgress {
        downloaded_bytes,
        total_bytes: total.or(estimate).filter(|value| *value > 0),
    })
}

async fn wait_for_resolve_cancel(context: Option<&ResolveContext>) {
    if let Some(context) = context {
        while !context.is_cancelled() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    } else {
        std::future::pending::<()>().await;
    }
}

/// Construye los argumentos de extracción de metadatos de yt-dlp.
fn build_metadata_args(target: &YtDlpTarget, cookies_browser: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "--dump-single-json".to_string(),
        "--flat-playlist".to_string(),
        "--skip-download".to_string(),
        "--no-warnings".to_string(),
        "--windows-filenames".to_string(),
        "--restrict-filenames".to_string(),
        "--socket-timeout".to_string(),
        "20".to_string(),
    ];
    let is_youtube_family = matches!(target.platform, "YouTube" | "YouTube Music");
    if is_youtube_family {
        if !target.is_playlist {
            args.push("--no-playlist".to_string());
        } else if let Some(limit) = target.playlist_end {
            args.push("--yes-playlist".to_string());
            args.push("--playlist-end".to_string());
            args.push(limit.to_string());
        }
    }
    if let Some(browser) = cookies_browser {
        args.push("--cookies-from-browser".to_string());
        args.push(browser.to_string());
    }
    args.push("--".to_string());
    args.push(target.url.clone());
    args
}

async fn run_yt_dlp_metadata_command(
    executable: &Path,
    target: &YtDlpTarget,
    cookies_browser: Option<&str>,
    context: Option<&ResolveContext>,
) -> Result<std::process::Output, String> {
    if context.is_some_and(ResolveContext::is_cancelled) {
        return Err(RESOLVE_CANCELLED_MESSAGE.to_string());
    }
    let mut command = yt_dlp_process(executable);
    command.args(build_metadata_args(target, cookies_browser));
    command.kill_on_drop(true);

    tokio::select! {
        _ = tokio::time::sleep(METADATA_TIMEOUT) => {
            Err("yt-dlp tardó demasiado en obtener los metadatos del enlace.".to_string())
        }
        result = command.output() => {
            result.map_err(|error| format!("No se pudo ejecutar yt-dlp: {error}"))
        }
        _ = wait_for_resolve_cancel(context) => Err(RESOLVE_CANCELLED_MESSAGE.to_string()),
    }
}

async fn fetch_yt_dlp_metadata_json(
    app: &AppHandle,
    executable: &Path,
    target: &YtDlpTarget,
    cookies_browser: Option<&str>,
    context: Option<&ResolveContext>,
) -> Result<(String, YtDlpTarget), String> {
    let mut effective_target = target.clone();
    let mut output =
        run_yt_dlp_metadata_command(executable, target, cookies_browser, context).await?;
    if !output.status.success() && cookies_browser.is_some() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if is_browser_cookie_error(&stderr) {
            emit_log(app, "warn", COOKIE_FALLBACK_WARNING, None);
            output = run_yt_dlp_metadata_command(executable, target, None, context).await?;
        }
    }

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        if is_unviewable_playlist_error(&stderr) {
            if let Some(fallback_url) = target.fallback_video_url.clone() {
                emit_log(
                    app,
                    "warn",
                    "⚠️ YouTube no permitió expandir este Mix; capturando el video principal...",
                    None,
                );
                let mut fallback_target = target.clone();
                fallback_target.is_playlist = false;
                fallback_target.playlist_end = None;
                fallback_target.url = fallback_url.clone();
                fallback_target.fallback_video_url = None;
                if let Some(YouTubeTarget::Video { video_id, .. }) =
                    parse_youtube_url(&fallback_url)
                {
                    fallback_target.id = video_id;
                }
                output = run_yt_dlp_metadata_command(
                    executable,
                    &fallback_target,
                    cookies_browser,
                    context,
                )
                .await?;
                if !output.status.success() && cookies_browser.is_some() {
                    let fallback_stderr = String::from_utf8_lossy(&output.stderr);
                    if is_browser_cookie_error(&fallback_stderr) {
                        emit_log(app, "warn", COOKIE_FALLBACK_WARNING, None);
                        output = run_yt_dlp_metadata_command(
                            executable,
                            &fallback_target,
                            None,
                            context,
                        )
                        .await?;
                    }
                }
                effective_target = fallback_target;
            }
        }
    }

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("error desconocido");
        let detail: String = detail.chars().take(180).collect();
        if let Some(message) =
            friendly_ytdlp_error(&stderr, effective_target.platform, &effective_target.url)
        {
            if message == ERROR_CODE_UNSUPPORTED_URL {
                // El detalle técnico queda solo en el registro/diagnóstico.
                emit_log(
                    app,
                    "warn",
                    format!("yt-dlp no soporta la URL: {detail}"),
                    None,
                );
            }
            return Err(message);
        }
        return Err(format!("yt-dlp no pudo analizar el enlace: {detail}"));
    }

    String::from_utf8(output.stdout)
        .map(|json| (json, effective_target))
        .map_err(|_| "yt-dlp devolvió una salida que no es UTF-8 válida.".to_string())
}

/// Proveedor multi-sitio basado en yt-dlp (YouTube, TikTok, Instagram, etc.).
pub struct YtDlpProvider;

impl YtDlpProvider {
    pub fn new() -> Self {
        Self
    }
}

impl Default for YtDlpProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl PlatformProvider for YtDlpProvider {
    fn name(&self) -> &'static str {
        "yt-dlp"
    }

    fn platform_name_for(&self, url: &str) -> &'static str {
        parse_ytdlp_url(url)
            .map(|target| target.platform)
            .unwrap_or("yt-dlp")
    }

    fn can_handle(&self, url: &str) -> bool {
        parse_ytdlp_url(url).is_some()
    }

    async fn resolve_tasks(
        &self,
        _url: &str,
        _dest_dir: &str,
        _auth_token: Option<&str>,
    ) -> Result<Vec<DownloadTask>, String> {
        Err("yt-dlp necesita el contexto de la aplicación para preparar la descarga.".to_string())
    }

    async fn resolve_tasks_with_context(
        &self,
        url: &str,
        dest_dir: &str,
        _auth_token: Option<&str>,
        _x_session: Option<&crate::models::XSession>,
        context: &ResolveContext,
    ) -> Result<Vec<DownloadTask>, String> {
        if context.is_cancelled() {
            return Err(RESOLVE_CANCELLED_MESSAGE.to_string());
        }
        if is_drm_platform_url(url) {
            return Err(ERROR_CODE_DRM_UNSUPPORTED.to_string());
        }
        let target = parse_ytdlp_url(url)
            .ok_or_else(|| "La URL no corresponde a un sitio compatible con yt-dlp.".to_string())?;
        let dest_dir = dest_dir.trim();
        if dest_dir.is_empty() {
            return Err(
                "Selecciona una carpeta de destino antes de agregar descargas.".to_string(),
            );
        }
        let mut quality = YouTubeQuality::from_input(context.youtube_quality.as_deref());
        if context.youtube_quality.is_none() && is_open_audio_platform_url(url) {
            quality = YouTubeQuality::Audio;
        }
        if quality == YouTubeQuality::Audio
            && !url.trim().to_ascii_lowercase().starts_with("https://")
        {
            return Err(ERROR_CODE_AUDIO_HTTPS_REQUIRED.to_string());
        }

        let executable = ensure_yt_dlp(&context.app).await?;
        let cookies_browser = normalize_cookie_browser(context.youtube_cookies_browser.as_deref())?;
        let (json, effective_target) = fetch_yt_dlp_metadata_json(
            &context.app,
            &executable,
            &target,
            cookies_browser.as_deref(),
            Some(context),
        )
        .await?;
        if context.is_cancelled() {
            return Err(RESOLVE_CANCELLED_MESSAGE.to_string());
        }
        let parsed = parse_yt_dlp_json(&json, effective_target.is_playlist)?;
        let audio_options = if quality == YouTubeQuality::Audio {
            let format = match context.audio_format.as_deref() {
                Some(value) => validate_audio_format(value)?,
                None => "mp3".to_string(),
            };
            let audio_quality = match context.audio_quality.as_deref() {
                Some(value) => validate_audio_quality(value)?,
                None => "best".to_string(),
            };
            Some(AudioTaskOptions {
                format,
                quality: audio_quality,
                embed_metadata: context.embed_metadata,
                embed_thumbnail: context.embed_thumbnail,
            })
        } else {
            None
        };
        Ok(build_ytdlp_tasks_with_audio(
            &parsed,
            &effective_target,
            quality,
            cookies_browser.as_deref(),
            Path::new(dest_dir),
            audio_options.as_ref(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_youtube_videos_shorts_and_playlists() {
        let provider = YtDlpProvider::new();
        assert_eq!(provider.name(), "yt-dlp");
        assert_eq!(
            provider.platform_name_for("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            "YouTube"
        );

        assert_eq!(
            parse_youtube_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=10"),
            Some(YouTubeTarget::Video {
                video_id: "dQw4w9WgXcQ".to_string(),
                url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
            })
        );
        assert_eq!(
            parse_youtube_url("https://youtu.be/dQw4w9WgXcQ?si=abc"),
            Some(YouTubeTarget::Video {
                video_id: "dQw4w9WgXcQ".to_string(),
                url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
            })
        );
        assert_eq!(
            parse_youtube_url("https://m.youtube.com/shorts/abcDEF12345"),
            Some(YouTubeTarget::Video {
                video_id: "abcDEF12345".to_string(),
                url: "https://www.youtube.com/watch?v=abcDEF12345".to_string(),
            })
        );
        assert_eq!(
            parse_youtube_url("https://www.youtube.com/playlist?list=PL123abcXYZ"),
            Some(YouTubeTarget::Playlist {
                list_id: "PL123abcXYZ".to_string(),
                url: "https://www.youtube.com/playlist?list=PL123abcXYZ".to_string(),
            })
        );

        for url in [
            "https://www.youtube.com/",
            "https://www.youtube.com/@canal",
            "https://www.youtube.com/watch",
            "https://www.youtube.com/watch?v=short",
            "https://www.youtube.com/playlist",
            "https://youtu.be/",
            "https://example.com/watch?v=dQw4w9WgXcQ",
        ] {
            assert_eq!(
                parse_youtube_url(url),
                None,
                "no debería interpretarse como YouTube: {url}"
            );
        }
    }

    #[test]
    fn parses_yt_dlp_single_video_and_playlist_json() {
        let single = r#"{
            "id": "dQw4w9WgXcQ",
            "title": "Video de prueba",
            "webpage_url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "thumbnail": "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg"
        }"#;
        let parsed = parse_yt_dlp_json(single, false).unwrap();
        assert!(!parsed.is_playlist);
        assert_eq!(parsed.title.as_deref(), Some("Video de prueba"));
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].video_id, "dQw4w9WgXcQ");
        assert_eq!(
            parsed.entries[0].webpage_url,
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
        assert_eq!(
            parsed.entries[0].thumbnail_url.as_deref(),
            Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg")
        );

        let playlist = r#"{
            "_type": "playlist",
            "title": "Mi lista favorita",
            "entries": [
                { "id": "abcDEF12345", "title": "Primero", "url": "https://www.youtube.com/watch?v=abcDEF12345" },
                { "id": "zzzYYY98765", "title": "", "webpage_url": "https://www.youtube.com/watch?v=zzzYYY98765" }
            ]
        }"#;
        let parsed = parse_yt_dlp_json(playlist, true).unwrap();
        assert!(parsed.is_playlist);
        assert_eq!(parsed.title.as_deref(), Some("Mi lista favorita"));
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.entries[0].title, "Primero");
        assert_eq!(parsed.entries[1].title, "Video zzzYYY98765");
        assert_eq!(
            parsed.entries[0].webpage_url,
            "https://www.youtube.com/watch?v=abcDEF12345"
        );

        assert!(parse_yt_dlp_json("{}", false).is_err());
        assert!(parse_yt_dlp_json("not-json", false).is_err());
    }

    #[test]
    fn builds_grouped_playlist_tasks_and_respects_quality() {
        let playlist = r#"{
            "_type": "playlist",
            "title": "Curso: Rust / Tauri",
            "entries": [
                { "id": "abcDEF12345", "title": "Introducción" },
                { "id": "zzzYYY98765", "title": "Instalación" }
            ]
        }"#;
        let target = parse_ytdlp_url("https://www.youtube.com/playlist?list=PLdemo123").unwrap();
        let parsed = parse_yt_dlp_json(playlist, true).unwrap();
        let tasks = build_ytdlp_tasks(
            &parsed,
            &target,
            YouTubeQuality::P720,
            Some("chrome"),
            Path::new("C:/Descargas"),
        );
        assert_eq!(tasks.len(), 2);
        assert!(tasks.iter().all(|task| task.provider == "YouTube"));
        assert!(tasks
            .iter()
            .all(|task| task.group_id == "youtube-playlist-PLdemo123"));
        assert!(tasks
            .iter()
            .all(|task| task.group_title == "Curso: Rust / Tauri"));
        assert!(tasks
            .iter()
            .all(|task| task.youtube_quality.as_deref() == Some("720")));
        assert!(tasks
            .iter()
            .all(|task| task.youtube_cookies_browser.as_deref() == Some("chrome")));
        assert_eq!(tasks[0].page, 1);
        assert_eq!(tasks[1].page, 2);
        assert_eq!(tasks[1].page_count, 2);
        assert!(tasks[0].file_name.ends_with(".mp4"));
        assert!(Path::new(&tasks[0].dest_path).ends_with(
            Path::new("YouTube")
                .join("Curso_ Rust _ Tauri")
                .join(&tasks[0].file_name)
        ));

        let single_target = parse_ytdlp_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ").unwrap();
        let parsed_single =
            parse_yt_dlp_json(r#"{"id":"dQw4w9WgXcQ","title":"Audio test"}"#, false).unwrap();
        let audio_tasks = build_ytdlp_tasks(
            &parsed_single,
            &single_target,
            YouTubeQuality::Audio,
            None,
            Path::new("C:/Descargas"),
        );
        assert_eq!(audio_tasks.len(), 1);
        assert_eq!(audio_tasks[0].group_id, "youtube-video-dQw4w9WgXcQ");
        assert!(audio_tasks[0].file_name.ends_with(".m4a"));
        assert_eq!(audio_tasks[0].youtube_quality.as_deref(), Some("audio"));
    }

    #[test]
    fn parses_progress_lines_and_builds_download_args() {
        assert_eq!(
            parse_yt_dlp_progress_line("[download] MGPROG|1024|4096|NA|512.5"),
            Some(YtDlpProgress {
                downloaded_bytes: 1024,
                total_bytes: Some(4096),
            })
        );
        assert_eq!(
            parse_yt_dlp_progress_line("[download] MGPROG|512.0|NA|2048|NA"),
            Some(YtDlpProgress {
                downloaded_bytes: 512,
                total_bytes: Some(2048),
            })
        );
        assert_eq!(parse_yt_dlp_progress_line("[download] 50%"), None);

        let args = yt_dlp_download_args(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            Path::new("C:/Descargas/video.mp4"),
            YouTubeQuality::P1080,
            Some("firefox"),
            Some(500),
        );
        assert!(args.windows(2).any(|pair| pair == ["-f", "bestvideo[height<=1080][ext=mp4]+bestaudio[ext=m4a]/best[height<=1080][ext=mp4]/best[height<=1080]"]));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["-o", "C:/Descargas/video.mp4"]));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--merge-output-format", "mp4"]));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--cookies-from-browser", "firefox"]));
        assert!(args.windows(2).any(|pair| pair == ["--limit-rate", "500K"]));
        assert!(args.iter().any(|arg| arg == "--windows-filenames"));
        assert!(args.iter().any(|arg| arg == "--restrict-filenames"));

        let audio_args = yt_dlp_download_args(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            Path::new("C:/Descargas/audio.m4a"),
            YouTubeQuality::Audio,
            None,
            None,
        );
        assert!(audio_args
            .windows(2)
            .any(|pair| pair == ["-f", "bestaudio[ext=m4a]/bestaudio[ext=mp3]"]));
        assert!(!audio_args.iter().any(|arg| arg == "--merge-output-format"));
    }

    #[test]
    fn normalizes_cookie_browser_choices() {
        assert_eq!(normalize_cookie_browser(None).unwrap(), None);
        assert_eq!(normalize_cookie_browser(Some("")).unwrap(), None);
        assert_eq!(normalize_cookie_browser(Some("Ninguno")).unwrap(), None);
        assert_eq!(
            normalize_cookie_browser(Some("Chrome")).unwrap().as_deref(),
            Some("chrome")
        );
        assert_eq!(
            normalize_cookie_browser(Some("firefox"))
                .unwrap()
                .as_deref(),
            Some("firefox")
        );
        assert!(normalize_cookie_browser(Some("opera")).is_err());
    }

    #[test]
    fn sanitizes_ytdlp_file_names_with_emojis_and_flags() {
        let safe = sanitize_ytdlp_filename_part("Resumen 🇺🇸🚀 increíble 🎉", "video");
        assert!(safe.is_ascii(), "debe ser ASCII puro: {safe}");
        assert!(safe.contains("Resumen"));
        assert!(safe.contains("increible"));
        assert!(!safe.contains('🇺'));
        assert!(!safe.contains('🚀'));

        let all_emoji = sanitize_ytdlp_filename_part("🇺🇸🚀🎉", "video");
        assert_eq!(all_emoji, "video");

        let file_name =
            youtube_file_name("Título con 🏳️‍🌈 bandera", "dQw4w9WgXcQ", YouTubeQuality::Best);
        assert!(file_name.is_ascii());
        assert!(file_name.ends_with(" [dQw4w9WgXcQ].mp4"));
        assert!(!file_name.contains('🏳'));
    }

    #[test]
    fn test_detect_open_audio_platforms_ytmusic_soundcloud_bandcamp() {
        let provider = YtDlpProvider::new();
        assert_eq!(
            provider.platform_name_for("https://music.youtube.com/watch?v=dQw4w9WgXcQ"),
            "YouTube Music"
        );
        assert_eq!(
            provider.platform_name_for("https://soundcloud.com/artista/tema"),
            "SoundCloud"
        );
        assert_eq!(
            provider.platform_name_for("https://artista.bandcamp.com/album/disco"),
            "Bandcamp"
        );
        for url in [
            "https://music.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://music.youtube.com/playlist?list=OLAK5uy_abc123",
            "https://soundcloud.com/artista/tema",
            "https://soundcloud.com/artista/sets/album",
            "https://artista.bandcamp.com/track/tema",
            "https://artista.bandcamp.com/album/disco",
        ] {
            assert!(
                is_open_audio_platform_url(url),
                "debe ser audio abierto: {url}"
            );
        }
        assert!(!is_open_audio_platform_url(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        ));
        assert!(is_drm_platform_url("https://open.spotify.com/track/abc"));
        assert!(!is_open_audio_platform_url(
            "http://soundcloud.com/artista/tema"
        ));
    }

    #[test]
    fn test_ytdlp_audio_args_include_metadata_and_double_dash() {
        let args = yt_dlp_audio_download_args(
            "https://music.youtube.com/watch?v=dQw4w9WgXcQ",
            Path::new("C:/Descargas/tema.mp3"),
            "mp3",
            "320",
            true,
            true,
            Path::new("C:/AppData/bin"),
            Some("firefox"),
            Some(500),
        )
        .unwrap();
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--extract-audio", "--audio-format"]));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--audio-format", "mp3"]));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--audio-quality", "320K"]));
        assert!(args.iter().any(|arg| arg == "--embed-metadata"));
        assert!(args.iter().any(|arg| arg == "--embed-thumbnail"));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--ffmpeg-location", "C:/AppData/bin"]));
        assert!(args.iter().any(|arg| arg == "--windows-filenames"));
        assert!(args.iter().any(|arg| arg == "--restrict-filenames"));
        let tail: Vec<&str> = args
            .iter()
            .rev()
            .take(2)
            .rev()
            .map(String::as_str)
            .collect();
        assert_eq!(
            tail,
            vec!["--", "https://music.youtube.com/watch?v=dQw4w9WgXcQ"]
        );
        assert!(yt_dlp_audio_download_args(
            "https://soundcloud.com/a/b",
            Path::new("C:/Descargas/b.mp3"),
            "exe",
            "best",
            true,
            true,
            Path::new("C:/bin"),
            None,
            None,
        )
        .is_err());

        let fallback = yt_dlp_native_audio_fallback_args(
            "https://soundcloud.com/artista/tema",
            Path::new("C:/Descargas/tema.m4a"),
            "m4a",
            None,
            None,
        );
        assert!(!fallback.iter().any(|arg| arg == "--extract-audio"));
        assert!(!fallback.iter().any(|arg| arg == "--embed-metadata"));
        assert!(fallback
            .windows(2)
            .any(|pair| pair == ["-f", "bestaudio[ext=m4a]/bestaudio"]));
        assert_eq!(
            fallback.last().map(String::as_str),
            Some("https://soundcloud.com/artista/tema")
        );
        assert_eq!(fallback[fallback.len() - 2], "--");
    }

    #[test]
    fn test_ytdlp_unsupported_url_maps_to_friendly_error_code() {
        let stderr = "ERROR: Unsupported URL: https://www.icloud.com/iclouddrive/abc";
        assert_eq!(
            friendly_ytdlp_error(stderr, "yt-dlp", "https://www.icloud.com/iclouddrive/abc")
                .as_deref(),
            Some(ERROR_CODE_UNSUPPORTED_URL)
        );
        assert!(is_unsupported_url_error(
            "ERROR: Unsupported URL: https://example.com/share"
        ));
    }

    #[test]
    fn test_search_query_sanitization_and_flag_injection_prevention() {
        assert_eq!(
            sanitize_search_query("  Daft Punk\n\tInstant\rCrush  ").unwrap(),
            "Daft Punk Instant Crush"
        );
        let long = "a".repeat(SEARCH_QUERY_MAX_CHARS + 50);
        let sanitized = sanitize_search_query(&long).unwrap();
        assert_eq!(sanitized.chars().count(), SEARCH_QUERY_MAX_CHARS);
        assert!(sanitize_search_query("  \n\t\r  ").is_err());
        assert!(sanitize_search_query("\u{0000}").is_err());

        let args = build_search_args("youtube", "--exec calc.exe --version", Some(10)).unwrap();
        assert_eq!(
            args,
            vec![
                "--flat-playlist",
                "--dump-json",
                "--no-warnings",
                "--",
                "ytsearch10:--exec calc.exe --version"
            ]
        );
        assert_eq!(args[3], "--");
        assert!(!args[..3].iter().any(|arg| arg.contains("--exec")));
        let soundcloud = build_search_args("soundcloud", "Daft Punk", Some(5)).unwrap();
        assert_eq!(
            soundcloud.last().map(String::as_str),
            Some("scsearch5:Daft Punk")
        );
    }

    #[test]
    fn test_search_source_whitelist_and_limit_bounds() {
        assert_eq!(normalize_search_source("YouTube").unwrap(), "youtube");
        assert_eq!(
            normalize_search_source(" SoundCloud ").unwrap(),
            "soundcloud"
        );
        for invalid in ["spotify", "ytmusic", "youtube soundcloud", "", "ytsearch"] {
            assert!(
                normalize_search_source(invalid).is_err(),
                "fuente inválida {invalid}"
            );
            assert!(build_search_args(invalid, "consulta", Some(10)).is_err());
        }
        assert_eq!(normalize_search_limit(None), 10);
        assert_eq!(normalize_search_limit(Some(0)), 1);
        assert_eq!(normalize_search_limit(Some(1)), 1);
        assert_eq!(normalize_search_limit(Some(10)), 10);
        assert_eq!(normalize_search_limit(Some(15)), 15);
        assert_eq!(normalize_search_limit(Some(99)), 15);
        assert_eq!(
            build_search_args("youtube", "x", Some(0)).unwrap()[4],
            "ytsearch1:x"
        );
        assert_eq!(
            build_search_args("youtube", "x", Some(200)).unwrap()[4],
            "ytsearch15:x"
        );
    }

    #[test]
    fn test_parse_ytdlp_flat_playlist_json_lines() {
        let stdout = r#"{"id":"abc123","title":"Video Uno","uploader":"Canal","duration":123,"thumbnail":"https://i.ytimg.com/vi/abc123/hqdefault.jpg","webpage_url":"https://www.youtube.com/watch?v=abc123"}
{"id":"httpbad","title":"HTTP","webpage_url":"http://www.youtube.com/watch?v=httpbad"}
{"id":"evil","title":"Evil","webpage_url":"https://www.youtube.com.evil.example/watch?v=evil"}
{"id":"sc1","title":"Track","channel":"Artista","duration":201.6,"thumbnails":[{"url":"https://i1.sndcdn.com/art.jpg"}],"url":"https://soundcloud.com/artista/track"}
linea-invalida
"#;
        let youtube = parse_search_results(stdout, "youtube").unwrap();
        assert_eq!(youtube.len(), 1);
        assert_eq!(youtube[0].id, "abc123");
        assert_eq!(youtube[0].title, "Video Uno");
        assert_eq!(youtube[0].uploader, "Canal");
        assert_eq!(youtube[0].duration_secs, Some(123));
        assert_eq!(
            youtube[0].thumbnail_url.as_deref(),
            Some("https://i.ytimg.com/vi/abc123/hqdefault.jpg")
        );
        assert_eq!(
            youtube[0].webpage_url,
            "https://www.youtube.com/watch?v=abc123"
        );
        assert_eq!(youtube[0].source, "youtube");

        let soundcloud = parse_search_results(stdout, "soundcloud").unwrap();
        assert_eq!(soundcloud.len(), 1);
        assert_eq!(soundcloud[0].id, "sc1");
        assert_eq!(soundcloud[0].uploader, "Artista");
        assert_eq!(soundcloud[0].duration_secs, Some(202));
        assert_eq!(soundcloud[0].source, "soundcloud");
        assert_eq!(
            soundcloud[0].webpage_url,
            "https://soundcloud.com/artista/track"
        );
        assert!(parse_search_results(stdout, "spotify").is_err());
    }

    #[test]
    fn maps_known_ytdlp_errors_to_friendly_messages() {
        assert_eq!(
            friendly_ytdlp_error(
                "ERROR: [Instagram] abc: No video formats found",
                "Instagram",
                "https://www.instagram.com/p/abc/",
            )
            .as_deref(),
            Some("Esta publicación de Instagram contiene solo imágenes (yt-dlp solo descarga Reels y videos).")
        );
        assert_eq!(
            friendly_ytdlp_error(
                "ERROR: No video formats found",
                "TikTok",
                "https://www.tiktok.com/@u/video/1",
            ),
            None
        );
        assert_eq!(
            friendly_ytdlp_error(
                "ERROR: This video isn't available to everyone",
                "yt-dlp",
                "https://example.com/video",
            )
            .as_deref(),
            Some("Este contenido requiere sesión iniciada (configura cookies de Firefox o importa cookies.txt).")
        );
        assert_eq!(
            friendly_ytdlp_error(
                "ERROR: Login required to view this content",
                "Instagram",
                "https://www.instagram.com/p/xyz/",
            )
            .as_deref(),
            Some("Este contenido requiere sesión iniciada (configura cookies de Firefox o importa cookies.txt).")
        );
    }

    #[test]
    fn preserves_non_youtube_entry_webpage_url_in_generic_tasks() {
        let target =
            parse_ytdlp_url("https://www.tiktok.com/@usuario/video/7312345678901234567").unwrap();
        let webpage = "https://www.tiktok.com/@usuario/video/7312345678901234567?lang=es";
        let json = format!(
            r#"{{"id":"7312345678901234567","title":"Video genérico","webpage_url":"{webpage}"}}"#
        );
        let parsed = parse_yt_dlp_json(&json, false).unwrap();
        let tasks = build_ytdlp_tasks(
            &parsed,
            &target,
            YouTubeQuality::Best,
            None,
            Path::new("C:/Descargas"),
        );
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].url, webpage);
        assert!(!tasks[0].url.contains("youtube.com"));
        assert_eq!(tasks[0].provider, "TikTok");

        // Respaldo genérico: sin URL completa en la entrada usa la URL original.
        let generic_target = parse_ytdlp_url("https://videos.example.org/watch/abc123").unwrap();
        let generic_parsed =
            parse_yt_dlp_json(r#"{"id":"abc123","title":"Otro sitio"}"#, false).unwrap();
        let generic_tasks = build_ytdlp_tasks(
            &generic_parsed,
            &generic_target,
            YouTubeQuality::Best,
            None,
            Path::new("C:/Descargas"),
        );
        assert_eq!(
            generic_tasks[0].url,
            "https://videos.example.org/watch/abc123"
        );
        assert!(!generic_tasks[0].url.contains("youtube.com"));

        // YouTube sí reconstruye la URL canónica si la entrada no trae una completa.
        let yt_target = parse_ytdlp_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ").unwrap();
        let yt_parsed =
            parse_yt_dlp_json(r#"{"id":"dQw4w9WgXcQ","title":"Video YouTube"}"#, false).unwrap();
        let yt_tasks = build_ytdlp_tasks(
            &yt_parsed,
            &yt_target,
            YouTubeQuality::Best,
            None,
            Path::new("C:/Descargas"),
        );
        assert_eq!(
            yt_tasks[0].url,
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
    }

    #[test]
    fn detects_browser_cookie_errors() {
        assert!(is_browser_cookie_error(
            "ERROR: Could not copy Chrome cookie database. See https://github.com/yt-dlp/yt-dlp/issues/7271"
        ));
        assert!(is_browser_cookie_error(
            "ERROR: Failed to decrypt with DPAPI"
        ));
        assert!(is_browser_cookie_error(
            "ERROR: Failed to read App-Bound encrypted key"
        ));
        assert!(!is_browser_cookie_error(
            "ERROR: Video unavailable. This video is private."
        ));
    }

    #[test]
    fn detects_multi_site_ytdlp_urls_and_platform_names() {
        let provider = YtDlpProvider::new();
        let cases = [
            (
                "https://www.tiktok.com/@usuario/video/7312345678901234567",
                "TikTok",
                "7312345678901234567",
            ),
            (
                "https://www.instagram.com/reel/abcDEF12345/",
                "Instagram",
                "abcDEF12345",
            ),
            (
                "https://www.reddit.com/r/rust/comments/abc123/titulo/",
                "Reddit",
                "abc123",
            ),
            (
                "https://www.twitch.tv/videos/123456789",
                "Twitch",
                "123456789",
            ),
            (
                "https://clips.twitch.tv/SomeClipSlug",
                "Twitch",
                "SomeClipSlug",
            ),
            (
                "https://www.facebook.com/reel/987654321",
                "Facebook",
                "987654321",
            ),
            ("https://vimeo.com/123456789", "Vimeo", "123456789"),
            (
                "https://soundcloud.com/artista/tema-favorito",
                "SoundCloud",
                "tema-favorito",
            ),
            (
                "https://artista.bandcamp.com/track/mi-tema",
                "Bandcamp",
                "mi-tema",
            ),
            (
                "https://www.bilibili.com/video/BV1xx411c7mD",
                "Bilibili",
                "BV1xx411c7mD",
            ),
            (
                "https://kick.com/canal/videos/550e8400-e29b-41d4-a716-446655440000",
                "Kick",
                "550e8400-e29b-41d4-a716-446655440000",
            ),
            (
                "https://www.pinterest.com/pin/123456789012345/",
                "Pinterest",
                "123456789012345",
            ),
        ];
        for (url, platform, id) in cases {
            assert!(provider.can_handle(url), "debería aceptar {url}");
            assert_eq!(provider.platform_name_for(url), platform, "url {url}");
            let target = parse_ytdlp_url(url).expect("target válido");
            assert_eq!(target.platform, platform);
            assert_eq!(target.id, id);
        }
        // Cualquier URL HTTP(S) desconocida cae al respaldo genérico de yt-dlp.
        assert!(provider.can_handle("https://example.com/algo"));
        assert_eq!(
            provider.platform_name_for("https://example.com/algo"),
            "yt-dlp"
        );
        assert!(provider.can_handle("https://www.instagram.com/explorar/"));
        assert!(provider.can_handle("https://vimeo.com/canal"));
        assert!(!provider.can_handle("ftp://example.com/algo"));
    }

    #[test]
    fn builds_multi_site_tasks_with_platform_folder_and_group() {
        let target =
            parse_ytdlp_url("https://www.tiktok.com/@usuario/video/7312345678901234567").unwrap();
        let parsed = parse_yt_dlp_json(
            r#"{"id":"7312345678901234567","title":"Video TikTok","webpage_url":"https://www.tiktok.com/@usuario/video/7312345678901234567"}"#,
            false,
        )
        .unwrap();
        let tasks = build_ytdlp_tasks(
            &parsed,
            &target,
            YouTubeQuality::P1080,
            None,
            Path::new("C:/Descargas"),
        );
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].provider, "TikTok");
        assert_eq!(tasks[0].group_id, "tiktok-video-7312345678901234567");
        assert_eq!(tasks[0].group_title, "Video TikTok");
        assert!(Path::new(&tasks[0].dest_path).starts_with(Path::new("C:/Descargas/TikTok")));
    }

    #[test]
    fn parses_yt_dlp_sha256_checksum_and_ignores_other_files() {
        let sums = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA  yt-dlp_linux\n                    0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef *yt-dlp.exe\n                    ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff  other.exe\n";
        assert_eq!(
            parse_sha256_for_file(sums, YT_DLP_FILENAME).as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert!(parse_sha256_for_file("no-es-un-hash  yt-dlp.exe\n", "yt-dlp.exe").is_none());
        assert!(parse_sha256_for_file("", "yt-dlp.exe").is_none());
    }

    #[tokio::test]
    async fn verifies_yt_dlp_sha256_and_rejects_mismatch() {
        let path =
            std::env::temp_dir().join(format!("mediaglass-ytdlp-sha-{}.bin", uuid::Uuid::new_v4()));
        tokio::fs::write(&path, b"abc").await.unwrap();
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        verify_sha256_file(&path, expected).await.unwrap();
        let error = verify_sha256_file(&path, &"0".repeat(64))
            .await
            .unwrap_err();
        assert!(error.contains("no coincide"));
        assert!(verify_sha256_file(&path, "hash-invalido").await.is_err());
        let _ = tokio::fs::remove_file(&path).await;
    }

    #[test]
    fn path_lookup_ignores_relative_entries() {
        let dir =
            std::env::temp_dir().join(format!("mediaglass-ytdlp-path-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let expected = dir.join(YT_DLP_FILENAME);
        std::fs::write(&expected, b"placeholder").unwrap();
        let joined = std::env::join_paths([Path::new("."), dir.as_path()]).unwrap();
        assert_eq!(find_in_path_in(&joined, YT_DLP_FILENAME), Some(expected));
        assert!(find_in_path_in(std::ffi::OsStr::new(".;relative"), YT_DLP_FILENAME).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parses_youtube_mix_watch_and_playlist_urls() {
        let watch =
            parse_ytdlp_url("https://www.youtube.com/watch?v=FTQbiNvZqaY&list=RDFTQbiNvZqaY")
                .unwrap();
        assert_eq!(watch.platform, "YouTube");
        assert!(watch.is_playlist);
        assert_eq!(
            watch.url,
            "https://www.youtube.com/watch?v=FTQbiNvZqaY&list=RDFTQbiNvZqaY"
        );
        assert_eq!(watch.playlist_end, Some(YOUTUBE_MIX_MAX_ITEMS));
        assert_eq!(
            watch.fallback_video_url.as_deref(),
            Some("https://www.youtube.com/watch?v=FTQbiNvZqaY")
        );

        let music =
            parse_ytdlp_url("https://music.youtube.com/watch?v=FTQbiNvZqaY&list=RDAMVMFTQbiNvZqaY")
                .unwrap();
        assert_eq!(music.platform, "YouTube Music");
        assert!(music.is_playlist);
        assert_eq!(
            music.url,
            "https://www.youtube.com/watch?v=FTQbiNvZqaY&list=RDAMVMFTQbiNvZqaY"
        );
        assert_eq!(music.playlist_end, Some(YOUTUBE_MIX_MAX_ITEMS));
        assert_eq!(
            music.fallback_video_url.as_deref(),
            Some("https://www.youtube.com/watch?v=FTQbiNvZqaY")
        );

        let playlist_seed =
            parse_ytdlp_url("https://www.youtube.com/playlist?list=RDFTQbiNvZqaY").unwrap();
        assert_eq!(playlist_seed.platform, "YouTube");
        assert!(playlist_seed.is_playlist);
        assert_eq!(
            playlist_seed.url,
            "https://www.youtube.com/watch?v=FTQbiNvZqaY&list=RDFTQbiNvZqaY"
        );
        assert_eq!(playlist_seed.playlist_end, Some(YOUTUBE_MIX_MAX_ITEMS));
        assert_eq!(
            playlist_seed.fallback_video_url.as_deref(),
            Some("https://www.youtube.com/watch?v=FTQbiNvZqaY")
        );

        let generic = parse_ytdlp_url("https://www.youtube.com/playlist?list=RDMM").unwrap();
        assert_eq!(generic.platform, "YouTube");
        assert!(generic.is_playlist);
        assert_eq!(generic.url, "https://www.youtube.com/playlist?list=RDMM");
        assert_eq!(generic.playlist_end, Some(YOUTUBE_MIX_MAX_ITEMS));
        assert_eq!(generic.fallback_video_url, None);
    }

    #[test]
    fn test_preserves_single_video_for_non_mix_watch_url() {
        let watch = parse_ytdlp_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL123abcXYZ")
            .unwrap();
        assert_eq!(watch.platform, "YouTube");
        assert!(!watch.is_playlist);
        assert_eq!(watch.url, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        assert_eq!(watch.playlist_end, None);
        assert_eq!(watch.fallback_video_url, None);

        let playlist =
            parse_ytdlp_url("https://www.youtube.com/playlist?list=PL123abcXYZ").unwrap();
        assert_eq!(playlist.platform, "YouTube");
        assert!(playlist.is_playlist);
        assert_eq!(
            playlist.url,
            "https://www.youtube.com/playlist?list=PL123abcXYZ"
        );
        assert_eq!(playlist.playlist_end, None);
        assert_eq!(playlist.fallback_video_url, None);
    }

    #[test]
    fn test_metadata_args_apply_yes_playlist_and_limit_for_mixes() {
        let mix = parse_ytdlp_url("https://www.youtube.com/watch?v=FTQbiNvZqaY&list=RDFTQbiNvZqaY")
            .unwrap();
        let args = build_metadata_args(&mix, None);
        let yes = args
            .iter()
            .position(|arg| arg == "--yes-playlist")
            .expect("debe incluir --yes-playlist");
        let end = args
            .iter()
            .position(|arg| arg == "--playlist-end")
            .expect("debe incluir --playlist-end");
        let limit = args
            .iter()
            .position(|arg| arg == "50")
            .expect("debe incluir límite 50");
        let separator = args
            .iter()
            .position(|arg| arg == "--")
            .expect("debe incluir --");
        assert!(yes < end && end < limit && limit < separator);
        assert_eq!(args.last().map(String::as_str), Some(mix.url.as_str()));
        assert_eq!(args[separator + 1], mix.url);

        for url in [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://music.youtube.com/watch?v=dQw4w9WgXcQ",
        ] {
            let individual = parse_ytdlp_url(url).unwrap();
            let args = build_metadata_args(&individual, None);
            assert!(
                args.iter().any(|arg| arg == "--no-playlist"),
                "debe aplicar --no-playlist a video individual: {url}"
            );
            assert!(!args.iter().any(|arg| arg == "--yes-playlist"));
            assert!(!args.iter().any(|arg| arg == "--playlist-end"));
        }
    }

    #[test]
    fn test_maps_unviewable_playlist_error_to_friendly_message() {
        let stderr =
            "ERROR: [youtube:tab] RDFTQbiNvZqaY: YouTube said: This playlist type is unviewable.";
        assert!(is_unviewable_playlist_error(stderr));
        assert!(is_unviewable_playlist_error(
            "THIS PLAYLIST TYPE IS UNVIEWABLE"
        ));
        assert!(!is_unviewable_playlist_error("ERROR: Unsupported URL"));

        let message = friendly_ytdlp_error(
            stderr,
            "YouTube",
            "https://www.youtube.com/playlist?list=RDMM",
        )
        .unwrap();
        assert_eq!(
            message,
            "Este tipo de playlist dinámica (YouTube Mix) no puede consultarse directamente desde /playlist. Abre un video del Mix y pega la URL completa (watch?v=...&list=RD...)."
        );
        assert!(message.contains("watch?v=...&list=RD..."));
    }
}
