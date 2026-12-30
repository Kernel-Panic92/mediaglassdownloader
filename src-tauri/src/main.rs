// Evita abrir una consola de Windows en las compilaciones de release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod core;
mod ffmpeg;
mod models;
mod providers;

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde::Serialize;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::NewWindowResponse;
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, Size, State, WebviewUrl, WebviewWindowBuilder,
    WindowEvent, Wry,
};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_updater::UpdaterExt;
use tokio::sync::{oneshot, watch, Mutex};
use url::Url;

use crate::core::clipboard::{is_supported_clipboard_link, ClipboardUrlDeduper};
use crate::core::downloader::{emit_log, run_download_worker, set_notifications_enabled};
use crate::core::extractor::{
    archive_set_key, detect_archive_set, detect_archive_set_in_queue, extract_archive_set,
    ExtractOptions, ExtractionDeduper, ExtractionResult,
};
use crate::core::library::{
    media_info_for_path, resolve_library_file, scan_download_dir_with_meta, LibraryItem,
    LibraryMetaStore,
};
use crate::core::linkgrabber::{LinkGrabberManager, LinkGrabberStore, LinkPackage};
use crate::core::queue::{ConfigStore, QueueControl, QueueManager, QueueSelection, QueueStore};
use crate::core::resolve_progress::{emit_resolve_progress, ResolvePhase, ResolveTargetView};
use crate::core::secrets::default_secret_store;
use crate::core::task_delta::{queue_queue_snapshot, queue_task_delta};
use crate::core::thumbnails::{
    validate_local_image_path, validate_local_image_task, ThumbnailCache,
};
use crate::models::{
    default_audio_format, default_audio_quality, normalize_update_channel, normalize_window_size,
    now_unix_secs, validate_audio_format, validate_audio_quality, validate_update_channel,
    AppConfig, ClipboardAutoEnqueueEvent, ClipboardUrlEvent, DownloadTask, ExtractionProgressEvent,
    ExtractionStatus, PlayableMediaInfo, PostProcess, SearchResultItem, TaskPriority, TaskStatus,
    WindowVisibilityEvent, XSession, EVENT_CLIPBOARD_URL_DETECTED, EVENT_CONFIG_UPDATED,
    EVENT_EXTRACTION_PROGRESS, EVENT_QUEUE_CONTROL_UPDATED, EVENT_WINDOW_VISIBILITY_CHANGED,
};
use crate::providers::pixiv::{
    build_login_url, exchange_code_for_refresh_token, extract_auth_code, generate_pkce_pair,
};
use crate::providers::ytdlp::{
    is_open_audio_platform_url, is_ytdlp_platform, normalize_cookie_browser,
    update_yt_dlp as update_yt_dlp_binary, yt_dlp_version as youtube_yt_dlp_version,
};
use crate::providers::{organize_tasks_by_platform, ProviderRegistry, ResolveContext};

const PIXIV_LOGIN_LABEL: &str = "pixiv-login";
const X_LOGIN_LABEL: &str = "x-login";
const X_LOGIN_URL: &str = "https://x.com/i/flow/login";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const GITHUB_RELEASES_URL: &str = "https://github.com/Kernel-Panic92/mediaglassdownloader/releases";
const APP_UPDATE_PROGRESS_EVENT: &str = "app-update-progress";
const UPDATE_SIZE_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

fn normalize_update_pub_date(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.len() < 10 || !trimmed.is_ascii() {
        return None;
    }
    let date = &trimmed[..10];
    let bytes = date.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: u32 = date[0..4].parse().ok()?;
    let month: u32 = date[5..7].parse().ok()?;
    let day: u32 = date[8..10].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

fn infer_update_channel(version: &str) -> String {
    if version.trim().trim_start_matches(['v', 'V']).contains('-') {
        "beta".to_string()
    } else {
        "stable".to_string()
    }
}

fn sanitize_update_version(version: &str) -> Option<String> {
    let trimmed = version.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty()
        || trimmed.len() > 64
        || trimmed.starts_with('.')
        || trimmed.ends_with('.')
        || trimmed.contains("..")
    {
        return None;
    }
    if !trimmed
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn build_update_release_url(version: &str) -> String {
    let Some(safe_version) = sanitize_update_version(version) else {
        return GITHUB_RELEASES_URL.to_string();
    };
    let candidate = format!("{GITHUB_RELEASES_URL}/tag/v{safe_version}");
    if is_allowed_release_url(&candidate) {
        candidate
    } else {
        GITHUB_RELEASES_URL.to_string()
    }
}
const GITHUB_RELEASES_PREFIX: &str =
    "https://github.com/Kernel-Panic92/mediaglassdownloader/releases/";
/// Única URL de apoyo voluntario aceptada por el comando dedicado de Ko-fi.
const KOFI_URL: &str = "https://ko-fi.com/MediaGlassDownloaderMGD";
const SUPPORTED_LANGUAGES: &[&str] = &["auto", "es", "en"];
/// Endpoint fijo del canal estable (nunca proviene del frontend).
const STABLE_UPDATE_ENDPOINT: &str =
    "https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest/download/latest.json";
/// Endpoint fijo del canal beta (release móvil "beta").
const BETA_UPDATE_ENDPOINT: &str =
    "https://github.com/Kernel-Panic92/mediaglassdownloader/releases/download/beta/beta.json";

fn update_endpoint_for_channel(channel: &str) -> &'static str {
    match normalize_update_channel(channel).as_str() {
        "beta" => BETA_UPDATE_ENDPOINT,
        _ => STABLE_UPDATE_ENDPOINT,
    }
}

async fn active_update_channel(app: &AppHandle) -> String {
    let Some(state) = app.try_state::<AppState>() else {
        return "stable".to_string();
    };
    let config = state.config.lock().await;
    normalize_update_channel(&config.update_channel)
}

fn updater_for_channel(
    app: &AppHandle,
    channel: &str,
) -> Result<tauri_plugin_updater::Updater, String> {
    let endpoint = update_endpoint_for_channel(channel);
    let endpoint_url = Url::parse(endpoint)
        .map_err(|error| format!("No se pudo preparar el endpoint de actualizaciones: {error}"))?;
    app.updater_builder()
        .endpoints(vec![endpoint_url])
        .map_err(|error| format!("No se pudo configurar el endpoint de actualizaciones: {error}"))?
        .build()
        .map_err(|error| format!("No se pudo inicializar el actualizador: {error}"))
}
/// Lista blanca estricta de extensiones reproducibles (audio, video e imagen).
const PLAYABLE_MEDIA_WHITELIST: &[(&str, &str, &str)] = &[
    ("mp3", "audio", "audio/mpeg"),
    ("m4a", "audio", "audio/mp4"),
    ("aac", "audio", "audio/aac"),
    ("opus", "audio", "audio/ogg"),
    ("ogg", "audio", "audio/ogg"),
    ("flac", "audio", "audio/flac"),
    ("wav", "audio", "audio/wav"),
    ("mp4", "video", "video/mp4"),
    ("webm", "video", "video/webm"),
    ("png", "image", "image/png"),
    ("jpg", "image", "image/jpeg"),
    ("jpeg", "image", "image/jpeg"),
    ("webp", "image", "image/webp"),
    ("gif", "image", "image/gif"),
];

#[derive(Debug)]
struct ValidatedPlayableMedia {
    path: PathBuf,
    media_kind: &'static str,
    mime: &'static str,
    size_bytes: u64,
}

fn playable_media_rule(path: &Path) -> Option<(&'static str, &'static str)> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    PLAYABLE_MEDIA_WHITELIST
        .iter()
        .find(|(candidate, _, _)| *candidate == extension)
        .map(|(_, kind, mime)| (*kind, *mime))
}

fn playable_media_path(task: &DownloadTask) -> &str {
    match &task.post_process {
        Some(PostProcess::UgoiraToGif {
            output_gif_path, ..
        }) if !output_gif_path.trim().is_empty() => output_gif_path.trim(),
        _ => task.dest_path.trim(),
    }
}

/// Valida que una tarea completada apunte a un archivo multimedia permitido
/// dentro del directorio de descargas configurado (sin traversal ni ejecutables).
fn validate_playable_media_task(
    task: &DownloadTask,
    download_dir: &str,
) -> Result<ValidatedPlayableMedia, String> {
    if !matches!(task.status, TaskStatus::Completed) {
        return Err("Solo se pueden reproducir tareas completadas.".to_string());
    }
    let base_raw = download_dir.trim();
    if base_raw.is_empty() {
        return Err("La carpeta de descargas no está configurada.".to_string());
    }
    let target_raw = playable_media_path(task);
    if target_raw.is_empty() {
        return Err("La tarea no tiene una ruta de archivo válida.".to_string());
    }
    let target_path = Path::new(target_raw);
    if !target_path.is_absolute()
        || target_path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err("La ruta del archivo no es válida.".to_string());
    }
    let base = std::fs::canonicalize(base_raw)
        .map_err(|_| "La carpeta de descargas permitida no está disponible.".to_string())?;
    let canonical = std::fs::canonicalize(target_path)
        .map_err(|_| "El archivo multimedia ya no está disponible.".to_string())?;
    if !canonical.starts_with(&base) {
        return Err("El archivo está fuera de la carpeta de descargas permitida.".to_string());
    }
    let metadata = std::fs::metadata(&canonical)
        .map_err(|_| "No se pudo leer el archivo multimedia.".to_string())?;
    if !metadata.is_file() {
        return Err("La ruta indicada no corresponde a un archivo.".to_string());
    }
    let (media_kind, mime) = playable_media_rule(&canonical)
        .ok_or_else(|| "Formato multimedia no permitido.".to_string())?;
    Ok(ValidatedPlayableMedia {
        path: canonical,
        media_kind,
        mime,
        size_bytes: metadata.len(),
    })
}

const STARTUP_RUN_KEY: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const STARTUP_VALUE_NAME: &str = "MediaGlass";
const EVENT_LINKGRABBER_UPDATED: &str = "linkgrabber-updated";
const EVENT_LINKGRABBER_CAPTURE_RESULT: &str = "linkgrabber-capture-result";

type LoginSignal = Result<String, String>;
type LoginSignalSlot = Arc<StdMutex<Option<oneshot::Sender<LoginSignal>>>>;

/// Ítems del menú de la bandeja para poder traducirlos en caliente.
struct TrayMenuItems {
    open: MenuItem<Wry>,
    pause: MenuItem<Wry>,
    clipboard: MenuItem<Wry>,
    quit: MenuItem<Wry>,
}

/// Estado global compartido por los comandos Tauri.
struct AppState {
    queue: Arc<QueueManager>,
    linkgrabber: Arc<LinkGrabberManager>,
    config_store: ConfigStore,
    config: Mutex<AppConfig>,
    registry: ProviderRegistry,
    control_tx: watch::Sender<QueueControl>,
    concurrency_tx: watch::Sender<u8>,
    max_connections_tx: watch::Sender<u8>,
    speed_limit_kbps: Arc<AtomicU64>,
    minimize_to_tray: AtomicBool,
    clipboard_enabled: AtomicBool,
    clipboard_auto_enqueue: AtomicBool,
    notifications_enabled: Arc<AtomicBool>,
    exit_requested: AtomicBool,
    update_installing: AtomicBool,
    window_save_pending: AtomicBool,
    window_save_scheduled: AtomicBool,
    tray_menu_items: StdMutex<Option<TrayMenuItems>>,
    extraction_deduper: Arc<ExtractionDeduper>,
    search_cancel: StdMutex<Option<oneshot::Sender<()>>>,
    resolve_cancel: Arc<StdMutex<HashMap<String, Arc<AtomicBool>>>>,
}

impl Drop for AppState {
    fn drop(&mut self) {
        // Al cerrarse la aplicación se indica al motor que detenga el bucle.
        self.control_tx.send_replace(QueueControl::Stopped);
    }
}

const TRAY_ICON_ID: &str = "mediaglass-tray";
const TRAY_OPEN_ID: &str = "tray-open";
const TRAY_PAUSE_ID: &str = "tray-pause-resume";
const TRAY_CLIPBOARD_ID: &str = "tray-clipboard";
const TRAY_QUIT_ID: &str = "tray-quit";

const MAX_CONCURRENT_DOWNLOADS_LIMIT: u8 = 8;
const MAX_CONNECTIONS_PER_DOWNLOAD_LIMIT: u8 = 16;
const MAX_SPEED_LIMIT_KBPS: u64 = 1_048_576;

fn normalize_max_concurrent(value: u8) -> u8 {
    value.clamp(1, MAX_CONCURRENT_DOWNLOADS_LIMIT)
}

fn normalize_max_connections(value: u8) -> u8 {
    value.clamp(1, MAX_CONNECTIONS_PER_DOWNLOAD_LIMIT)
}

fn normalize_speed_limit(value: Option<u64>) -> Option<u64> {
    value
        .filter(|limit| *limit > 0)
        .map(|limit| limit.min(MAX_SPEED_LIMIT_KBPS))
}

fn validate_max_concurrent(value: u8) -> Result<u8, String> {
    if (1..=MAX_CONCURRENT_DOWNLOADS_LIMIT).contains(&value) {
        Ok(value)
    } else {
        Err(format!(
            "Descargas simultáneas fuera de rango: debe estar entre 1 y {MAX_CONCURRENT_DOWNLOADS_LIMIT}."
        ))
    }
}

fn validate_max_connections(value: u8) -> Result<u8, String> {
    if (1..=MAX_CONNECTIONS_PER_DOWNLOAD_LIMIT).contains(&value) {
        Ok(value)
    } else {
        Err(format!(
            "Conexiones por descarga fuera de rango: debe estar entre 1 y {MAX_CONNECTIONS_PER_DOWNLOAD_LIMIT}."
        ))
    }
}

fn validate_speed_limit_kbps(value: u64) -> Result<u64, String> {
    if value <= MAX_SPEED_LIMIT_KBPS {
        Ok(value)
    } else {
        Err(format!(
            "Límite de velocidad fuera de rango: debe estar entre 0 y {MAX_SPEED_LIMIT_KBPS} KB/s."
        ))
    }
}

fn normalize_default_youtube_quality(value: &str) -> String {
    match value.trim().to_ascii_lowercase().as_str() {
        "1080" | "1080p" => "1080".to_string(),
        "720" | "720p" => "720".to_string(),
        "audio" | "solo audio" | "m4a" | "mp3" => "audio".to_string(),
        _ => "best".to_string(),
    }
}

fn normalize_language_setting(value: &str) -> Option<String> {
    let normalized = value.trim().to_ascii_lowercase();
    SUPPORTED_LANGUAGES
        .iter()
        .any(|language| *language == normalized)
        .then_some(normalized)
}

fn validate_language_setting(value: &str) -> Result<String, String> {
    normalize_language_setting(value)
        .ok_or_else(|| "Idioma no compatible. Usa auto, es o en.".to_string())
}

/// Resuelve el idioma activo para una preferencia y un locale del sistema.
fn resolve_language_from_locale(setting: &str, system_locale: &str) -> &'static str {
    match setting.trim().to_ascii_lowercase().as_str() {
        "es" => "es",
        "en" => "en",
        _ => {
            if system_locale.trim().to_ascii_lowercase().starts_with("es") {
                "es"
            } else {
                "en"
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn detect_system_locale() -> String {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if let Ok(output) = Command::new("reg")
        .args([
            "query",
            "HKCU\\Control Panel\\International",
            "/v",
            "LocaleName",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        if let Some(line) = text.lines().find(|line| line.contains("LocaleName")) {
            if let Some(value) = line.split_whitespace().last() {
                return value.trim().to_string();
            }
        }
    }
    std::env::var("LANG")
        .or_else(|_| std::env::var("LC_ALL"))
        .unwrap_or_default()
}

#[cfg(not(target_os = "windows"))]
fn detect_system_locale() -> String {
    std::env::var("LANG")
        .or_else(|_| std::env::var("LC_ALL"))
        .unwrap_or_default()
}

fn resolve_active_language(setting: &str) -> &'static str {
    match setting.trim().to_ascii_lowercase().as_str() {
        "es" => "es",
        "en" => "en",
        _ => resolve_language_from_locale("auto", &detect_system_locale()),
    }
}

struct TrayLabels {
    open: &'static str,
    pause: &'static str,
    clipboard_prefix: &'static str,
    enabled: &'static str,
    disabled: &'static str,
    quit: &'static str,
}

fn tray_labels(language: &str) -> TrayLabels {
    if language == "es" {
        TrayLabels {
            open: "Abrir MediaGlass",
            pause: "Pausar / Reanudar cola",
            clipboard_prefix: "Monitor de portapapeles",
            enabled: "Activado",
            disabled: "Desactivado",
            quit: "Salir",
        }
    } else {
        TrayLabels {
            open: "Open MediaGlass",
            pause: "Pause / Resume queue",
            clipboard_prefix: "Clipboard monitor",
            enabled: "Enabled",
            disabled: "Disabled",
            quit: "Quit",
        }
    }
}

fn clipboard_menu_label(language: &str, enabled: bool) -> String {
    let labels = tray_labels(language);
    format!(
        "{} ({})",
        labels.clipboard_prefix,
        if enabled {
            labels.enabled
        } else {
            labels.disabled
        }
    )
}

fn refresh_tray_language(app: &AppHandle, language_setting: &str) {
    let language = resolve_active_language(language_setting);
    let labels = tray_labels(language);
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let clipboard_enabled = state.clipboard_enabled.load(Ordering::Relaxed);
    let guard = state
        .tray_menu_items
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(items) = guard.as_ref() {
        let _ = items.open.set_text(labels.open);
        let _ = items.pause.set_text(labels.pause);
        let _ = items
            .clipboard
            .set_text(clipboard_menu_label(language, clipboard_enabled));
        let _ = items.quit.set_text(labels.quit);
    }
}

fn normalize_max_extract_size_gb(value: u16) -> u16 {
    value.clamp(1, 256)
}

fn validate_max_extract_size_gb(value: u16) -> Result<u16, String> {
    if (1..=256).contains(&value) {
        Ok(value)
    } else {
        Err("Tamaño máximo de extracción fuera de rango: debe estar entre 1 y 256 GB.".to_string())
    }
}

fn normalize_loaded_config(config: &mut AppConfig) {
    config.max_concurrent_downloads = normalize_max_concurrent(config.max_concurrent_downloads);
    config.max_connections_per_download =
        normalize_max_connections(config.max_connections_per_download);
    config.max_extract_size_gb = normalize_max_extract_size_gb(config.max_extract_size_gb);
    config.speed_limit_kbps = normalize_speed_limit(config.speed_limit_kbps);
    config.language =
        normalize_language_setting(&config.language).unwrap_or_else(|| "auto".to_string());
    config.youtube_cookies_browser =
        normalize_cookie_browser(config.youtube_cookies_browser.as_deref()).unwrap_or_default();
    config.default_youtube_quality =
        normalize_default_youtube_quality(&config.default_youtube_quality);
    config.update_channel = normalize_update_channel(&config.update_channel);
    config.audio_format =
        validate_audio_format(&config.audio_format).unwrap_or_else(|_| default_audio_format());
    config.audio_quality =
        validate_audio_quality(&config.audio_quality).unwrap_or_else(|_| default_audio_quality());
    let (window_width, window_height) =
        normalize_window_size(config.window_width, config.window_height);
    config.window_width = window_width;
    config.window_height = window_height;
}

fn sync_runtime_preferences(app: &AppHandle, state: &AppState, config: &AppConfig) {
    state
        .concurrency_tx
        .send_replace(normalize_max_concurrent(config.max_concurrent_downloads));
    state
        .max_connections_tx
        .send_replace(normalize_max_connections(
            config.max_connections_per_download,
        ));
    state
        .speed_limit_kbps
        .store(config.speed_limit_kbps.unwrap_or(0), Ordering::Relaxed);
    state
        .minimize_to_tray
        .store(config.minimize_to_tray, Ordering::Relaxed);
    state
        .clipboard_enabled
        .store(config.clipboard_monitor, Ordering::Relaxed);
    state
        .clipboard_auto_enqueue
        .store(config.clipboard_auto_enqueue, Ordering::Relaxed);
    state
        .notifications_enabled
        .store(config.notifications_enabled, Ordering::Relaxed);
    set_notifications_enabled(config.notifications_enabled);
    refresh_tray_language(app, &config.language);
}

fn show_native_notification(app: &AppHandle, title: &str, body: &str) {
    if let Err(error) = app.notification().builder().title(title).body(body).show() {
        emit_log(
            app,
            "warn",
            format!("No se pudo mostrar la notificación nativa: {error}"),
            None,
        );
    }
}

fn archive_passwords_count(state: &AppState) -> usize {
    state
        .config_store
        .archive_passwords()
        .map(|passwords| passwords.len())
        .unwrap_or(0)
}

fn public_config_for_state(state: &AppState, config: &AppConfig) -> PublicConfig {
    PublicConfig::from_config(config, archive_passwords_count(state))
}

fn emit_config_updated(app: &AppHandle, config: &AppConfig) {
    let count = app
        .try_state::<AppState>()
        .map(|state| archive_passwords_count(&state))
        .unwrap_or(0);
    let _ = app.emit(
        EVENT_CONFIG_UPDATED,
        PublicConfig::from_config(config, count),
    );
}

fn emit_control_event(app: &AppHandle, control: QueueControl) {
    let _ = app.emit(EVENT_QUEUE_CONTROL_UPDATED, control);
}

/// Tamaño lógico (CSS) actual del área interior de la ventana.
fn logical_window_size(window: &tauri::WebviewWindow) -> Option<(u32, u32)> {
    let scale = window.scale_factor().ok().filter(|scale| *scale > 0.0)?;
    let size = window.inner_size().ok()?;
    let width = (f64::from(size.width) / scale).round();
    let height = (f64::from(size.height) / scale).round();
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some((width as u32, height as u32))
}

/// Actualiza en memoria el último tamaño/estado maximizado de la ventana.
fn update_window_state_in_memory(window: &tauri::WebviewWindow) -> bool {
    // Minimizar también dispara Resized con un tamaño 0x0: no debe pisar el
    // último tamaño ni el estado maximizado guardado.
    if window.label() != "main" || window.is_minimized().unwrap_or(false) {
        return false;
    }
    let app = window.app_handle();
    let Some(state) = app.try_state::<AppState>() else {
        return false;
    };
    let maximized = window.is_maximized().unwrap_or(false);
    let logical = if maximized {
        None
    } else {
        logical_window_size(window)
    };
    let Ok(mut config) = state.config.try_lock() else {
        return false;
    };
    let mut changed = false;
    if let Some((width, height)) = logical {
        let (width, height) = normalize_window_size(width, height);
        if config.window_width != width || config.window_height != height {
            config.window_width = width;
            config.window_height = height;
            changed = true;
        }
    }
    if config.window_maximized != maximized {
        config.window_maximized = maximized;
        changed = true;
    }
    changed
}

/// Cierra MediaGlass de forma limpia: guarda la ventana, elimina explícitamente
/// el ícono de la bandeja (evitando íconos fantasma en Windows) y llama a app.exit.
fn exit_application_cleanly(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        save_window_state_now(&window);
    }
    if let Some(tray) = app.remove_tray_by_id(TRAY_ICON_ID) {
        drop(tray);
    }
    if let Some(state) = app.try_state::<AppState>() {
        if let Ok(mut items) = state.tray_menu_items.lock() {
            *items = None;
        }
    }
    app.exit(0);
}

/// Guarda de inmediato el tamaño y estado de la ventana en config.json.
fn save_window_state_now(window: &tauri::WebviewWindow) {
    if window.label() != "main" {
        return;
    }
    let app = window.app_handle();
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    update_window_state_in_memory(window);
    let Ok(config) = state.config.try_lock() else {
        return;
    };
    let snapshot = config.clone();
    drop(config);
    if let Err(error) = state.config_store.save_settings(&snapshot) {
        eprintln!("[MediaGlass] No se pudo guardar el tamaño de la ventana: {error}");
    }
}

/// Guarda el estado de la ventana con un pequeño retraso para no escribir en
/// cada píxel mientras el usuario arrastra el borde.
fn schedule_window_state_save(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    state.window_save_pending.store(true, Ordering::Relaxed);
    if state.window_save_scheduled.swap(true, Ordering::Relaxed) {
        return;
    }
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let state = handle.state::<AppState>();
        state.window_save_scheduled.store(false, Ordering::Relaxed);
        if !state.window_save_pending.swap(false, Ordering::Relaxed) {
            return;
        }
        let snapshot = { state.config.lock().await.clone() };
        if let Err(error) = state.config_store.save_settings(&snapshot) {
            eprintln!("[MediaGlass] No se pudo guardar el tamaño de la ventana: {error}");
        }
    });
}

/// Restaura el tamaño lógico guardado (y el estado maximizado) antes de mostrar.
fn restore_window_state(window: &tauri::WebviewWindow, config: &AppConfig) {
    let (width, height) = normalize_window_size(config.window_width, config.window_height);
    let _ = window.set_size(Size::Logical(LogicalSize::new(
        f64::from(width),
        f64::from(height),
    )));
    if config.window_maximized {
        let _ = window.maximize();
    } else {
        let _ = window.center();
    }
}

fn emit_window_visibility(app: &AppHandle, visible: bool) {
    let _ = app.emit(
        EVENT_WINDOW_VISIBILITY_CHANGED,
        WindowVisibilityEvent { visible },
    );
}

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        emit_window_visibility(app, true);
    }
}

fn open_external_url(url: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = Command::new("explorer");
        command.arg(url);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("open");
        command.arg(url);
        command
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut command = Command::new("xdg-open");
        command.arg(url);
        command
    };
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("No se pudo abrir el navegador predeterminado: {error}"))
}

fn is_allowed_external_url(raw: &str) -> bool {
    // Solo URLs HTTPS válidas: se rechazan file://, cmd:, javascript:, http://, etc.
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    url.scheme() == "https" && url.host_str().is_some_and(|host| !host.trim().is_empty())
}

/// Valida estrictamente que la URL de una Release pertenezca al repositorio oficial.
fn is_allowed_release_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if !trimmed.starts_with(GITHUB_RELEASES_PREFIX) {
        return false;
    }
    let Ok(url) = Url::parse(trimmed) else {
        return false;
    };
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case("github.com"))
        && url
            .path()
            .starts_with("/Kernel-Panic92/mediaglassdownloader/releases/")
}

/// Indica si el usuario descartó el aviso para esta versión concreta.
fn is_update_dismissed(latest_version: &str, dismissed_version: Option<&str>) -> bool {
    let latest = latest_version.trim().trim_start_matches(['v', 'V']);
    if latest.is_empty() {
        return false;
    }
    dismissed_version
        .map(str::trim)
        .map(|value| value.trim_start_matches(['v', 'V']))
        .filter(|value| !value.is_empty())
        .is_some_and(|value| value.eq_ignore_ascii_case(latest))
}

/// La notificación nativa solo se envía si hay una versión nueva no descartada,
/// las notificaciones están activas y la ventana está oculta en la bandeja.
fn should_notify_update(
    update_available: bool,
    latest_version: &str,
    dismissed_version: Option<&str>,
    notifications_enabled: bool,
    window_visible: bool,
) -> bool {
    update_available
        && notifications_enabled
        && !window_visible
        && !is_update_dismissed(latest_version, dismissed_version)
}

/// Dominios legítimos a los que pueden navegar las ventanas de inicio de sesión.
const LOGIN_ALLOWED_DOMAINS: &[&str] = &[
    "pixiv.net",
    "facebook.com",
    "fbcdn.net",
    "x.com",
    "twitter.com",
    "accounts.google.com",
    "appleid.apple.com",
];

fn is_allowed_login_url(url: &Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    LOGIN_ALLOWED_DOMAINS.iter().any(|domain| {
        host == *domain
            || host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

/// Valida navegación y popups del flujo OAuth de Pixiv: HTTPS de proveedores
/// sociales legítimos o el callback personalizado pixiv://account/login.
fn is_allowed_pixiv_oauth_url(url: &Url) -> bool {
    if is_allowed_login_url(url) {
        return true;
    }
    if !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return false;
    }
    url.scheme().eq_ignore_ascii_case("pixiv")
        && url
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case("account"))
        && (url.path().eq_ignore_ascii_case("/login") || url.path().eq_ignore_ascii_case("/login/"))
}

/// Convierte una etiqueta semver (con o sin prefijo v) en una tupla comparable.
fn parse_semver(value: &str) -> Option<(u64, u64, u64)> {
    let trimmed = value.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SemverParts {
    core: (u64, u64, u64),
    prerelease: Vec<String>,
}

fn parse_semver_parts(value: &str) -> Option<SemverParts> {
    let trimmed = value.trim().trim_start_matches(['v', 'V']);
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core_text, prerelease_text) = match without_build.split_once('-') {
        Some((core, prerelease)) => (core, Some(prerelease)),
        None => (without_build, None),
    };
    let core = parse_semver(core_text)?;
    let prerelease = match prerelease_text {
        Some(text) if !text.is_empty() => text.split('.').map(str::to_string).collect(),
        Some(_) => return None,
        None => Vec::new(),
    };
    Some(SemverParts { core, prerelease })
}

fn compare_prerelease(left: &[String], right: &[String]) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    if left.is_empty() && right.is_empty() {
        return Ordering::Equal;
    }
    if left.is_empty() {
        return Ordering::Greater;
    }
    if right.is_empty() {
        return Ordering::Less;
    }
    for (left_part, right_part) in left.iter().zip(right.iter()) {
        let left_numeric = left_part.parse::<u64>().ok();
        let right_numeric = right_part.parse::<u64>().ok();
        let ordering = match (left_numeric, right_numeric) {
            (Some(left), Some(right)) => left.cmp(&right),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => left_part.cmp(right_part),
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    left.len().cmp(&right.len())
}

fn is_update_available(current: &str, latest: &str) -> bool {
    match (parse_semver_parts(current), parse_semver_parts(latest)) {
        (Some(current), Some(latest)) => {
            latest.core > current.core
                || (latest.core == current.core
                    && compare_prerelease(&latest.prerelease, &current.prerelease)
                        == std::cmp::Ordering::Greater)
        }
        _ => false,
    }
}

fn build_diagnostics_text(
    config: &AppConfig,
    yt_dlp_version: Option<&str>,
    total_tasks: usize,
) -> String {
    let os_label = match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    };
    let yt_dlp_label = yt_dlp_version
        .map(str::trim)
        .filter(|version| !version.is_empty())
        .unwrap_or("No instalado");
    format!(
        "MediaGlass v{APP_VERSION}\nSistema: {os_label} ({})\nyt-dlp: {yt_dlp_label}\nPixiv: {}\nX / Twitter: {}\nTareas en cola: {total_tasks}",
        std::env::consts::ARCH,
        if config.pixiv_token_for().is_some() {
            "Sí"
        } else {
            "No"
        },
        if config.x_session().is_some() {
            "Sí"
        } else {
            "No"
        },
    )
}

fn apply_start_with_windows(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if enabled {
            let executable = std::env::current_exe().map_err(|error| {
                format!(
                    "No se pudo obtener la ruta de MediaGlass para el inicio automático: {error}"
                )
            })?;
            let command_value = format!("\"{}\" --minimized", executable.display());
            let output = Command::new("reg")
                .args([
                    "add",
                    STARTUP_RUN_KEY,
                    "/v",
                    STARTUP_VALUE_NAME,
                    "/t",
                    "REG_SZ",
                    "/d",
                    &command_value,
                    "/f",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|error| format!("No se pudo actualizar el inicio con Windows: {error}"))?;
            if !output.status.success() {
                return Err(format!(
                    "No se pudo activar el inicio con Windows: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
        } else {
            // Si la entrada no existe, desactivar el inicio con Windows sigue siendo correcto.
            let _ = Command::new("reg")
                .args(["delete", STARTUP_RUN_KEY, "/v", STARTUP_VALUE_NAME, "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = enabled;
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn open_file_with_system(file: &Path) -> std::io::Result<()> {
    std::process::Command::new("explorer.exe")
        .arg(file)
        .spawn()
        .map(|_| ())
}

#[cfg(not(target_os = "windows"))]
fn open_file_with_system(file: &Path) -> std::io::Result<()> {
    let command = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(command)
        .arg(file)
        .spawn()
        .map(|_| ())
}

const BLOCKED_OPEN_FILE_EXTENSIONS: &[&str] = &[
    "exe", "msi", "bat", "cmd", "ps1", "vbs", "scr", "com", "pif", "lnk",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenFileDecision {
    Open,
    BlockedExecutable,
}

fn has_blocked_executable_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            BLOCKED_OPEN_FILE_EXTENSIONS
                .iter()
                .any(|blocked| extension.eq_ignore_ascii_case(blocked))
        })
}

/// Valida que la ruta sea un archivo regular existente (sin seguir symlinks) y
/// decide si es seguro abrirla directamente o si es una extensión ejecutable.
fn classify_open_file_path(path: &Path) -> Result<OpenFileDecision, String> {
    if path.as_os_str().is_empty() {
        return Err("La ruta del archivo está vacía.".to_string());
    }
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|_| "El archivo ya no existe o aún no está disponible.".to_string())?;
    if !metadata.file_type().is_file() {
        return Err("La ruta no corresponde a un archivo regular.".to_string());
    }
    if has_blocked_executable_extension(path) {
        Ok(OpenFileDecision::BlockedExecutable)
    } else {
        Ok(OpenFileDecision::Open)
    }
}

#[cfg(target_os = "windows")]
fn open_folder_selecting_file_with_system(file: &Path) -> std::io::Result<()> {
    std::process::Command::new("explorer.exe")
        .arg(format!("/select,{}", file.display()))
        .spawn()
        .map(|_| ())
}

#[cfg(not(target_os = "windows"))]
fn open_folder_selecting_file_with_system(file: &Path) -> std::io::Result<()> {
    match file.parent() {
        Some(parent) => open_folder_with_system(parent),
        None => Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "La carpeta contenedora no existe.",
        )),
    }
}

async fn toggle_queue_from_tray(app: AppHandle) {
    let state = app.state::<AppState>();
    let control_snapshot = *state.control_tx.borrow();
    let running = matches!(control_snapshot, QueueControl::Running);
    if running {
        state.control_tx.send_replace(QueueControl::Paused);
        match state.queue.pause_active().await {
            Ok(mutation) => {
                if !mutation.changed.is_empty() {
                    queue_task_delta(&app, &mutation.changed);
                }
            }
            Err(error) => emit_log(
                &app,
                "error",
                format!("No se pudo guardar la cola: {error}"),
                None,
            ),
        }
        emit_control_event(&app, QueueControl::Paused);
        emit_log(
            &app,
            "info",
            "Cola pausada desde la bandeja del sistema.",
            None,
        );
    } else {
        match state.queue.resume_paused().await {
            Ok(mutation) => {
                if !mutation.changed.is_empty() {
                    queue_task_delta(&app, &mutation.changed);
                }
            }
            Err(error) => emit_log(
                &app,
                "error",
                format!("No se pudo guardar la cola: {error}"),
                None,
            ),
        }
        state.control_tx.send_replace(QueueControl::Running);
        emit_control_event(&app, QueueControl::Running);
        emit_log(
            &app,
            "info",
            "Cola reanudada desde la bandeja del sistema.",
            None,
        );
    }
}

fn toggle_clipboard_from_tray(app: &AppHandle) {
    let new_value = {
        let state = app.state::<AppState>();
        !state.clipboard_enabled.load(Ordering::Relaxed)
    };
    {
        let state = app.state::<AppState>();
        state.clipboard_enabled.store(new_value, Ordering::Relaxed);
    }
    let app_for_task = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app_for_task.state::<AppState>();
        let mut config = state.config.lock().await;
        let mut updated = config.clone();
        updated.clipboard_monitor = new_value;
        if let Err(error) = state.config_store.save_settings(&updated) {
            state.clipboard_enabled.store(!new_value, Ordering::Relaxed);
            let safe_error = redact_config_secrets(&error, &updated);
            drop(config);
            refresh_tray_language(&app_for_task, &updated.language);
            emit_log(
                &app_for_task,
                "error",
                format!("No se pudo guardar la preferencia del portapapeles: {safe_error}"),
                None,
            );
            return;
        }
        *config = updated.clone();
        drop(config);
        refresh_tray_language(&app_for_task, &updated.language);
        emit_config_updated(&app_for_task, &updated);
        emit_log(
            &app_for_task,
            "info",
            if new_value {
                "Monitor de portapapeles activado desde la bandeja del sistema."
            } else {
                "Monitor de portapapeles desactivado desde la bandeja del sistema."
            },
            None,
        );
    });
}

fn setup_system_tray(
    app: &tauri::App,
    clipboard_enabled: bool,
    language_setting: &str,
) -> Result<(), String> {
    let language = resolve_active_language(language_setting);
    let labels = tray_labels(language);
    let open_item = MenuItem::with_id(app, TRAY_OPEN_ID, labels.open, true, None::<&str>)
        .map_err(|error| format!("No se pudo crear el menú de la bandeja: {error}"))?;
    let pause_item = MenuItem::with_id(app, TRAY_PAUSE_ID, labels.pause, true, None::<&str>)
        .map_err(|error| format!("No se pudo crear el menú de la bandeja: {error}"))?;
    let clipboard_item = MenuItem::with_id(
        app,
        TRAY_CLIPBOARD_ID,
        clipboard_menu_label(language, clipboard_enabled),
        true,
        None::<&str>,
    )
    .map_err(|error| format!("No se pudo crear el menú de la bandeja: {error}"))?;
    let quit_item = MenuItem::with_id(app, TRAY_QUIT_ID, labels.quit, true, None::<&str>)
        .map_err(|error| format!("No se pudo crear el menú de la bandeja: {error}"))?;
    let separator_one = PredefinedMenuItem::separator(app)
        .map_err(|error| format!("No se pudo crear el menú de la bandeja: {error}"))?;
    let separator_two = PredefinedMenuItem::separator(app)
        .map_err(|error| format!("No se pudo crear el menú de la bandeja: {error}"))?;
    let menu = Menu::with_items(
        app,
        &[
            &open_item,
            &pause_item,
            &separator_one,
            &clipboard_item,
            &separator_two,
            &quit_item,
        ],
    )
    .map_err(|error| format!("No se pudo crear el menú de la bandeja: {error}"))?;

    TrayIconBuilder::with_id(TRAY_ICON_ID)
        .icon(
            app.default_window_icon()
                .cloned()
                .ok_or("No se encontró el ícono de la aplicación para la bandeja")?,
        )
        .tooltip("MediaGlass")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            TRAY_OPEN_ID => show_main_window(app),
            TRAY_PAUSE_ID => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    toggle_queue_from_tray(app).await;
                });
            }
            TRAY_CLIPBOARD_ID => toggle_clipboard_from_tray(app),
            TRAY_QUIT_ID => {
                let app = app.clone();
                {
                    let state = app.state::<AppState>();
                    state.exit_requested.store(true, Ordering::Relaxed);
                }
                emit_log(&app, "info", "MediaGlass cerrado desde la bandeja.", None);
                tauri::async_runtime::spawn(async move {
                    let queue = {
                        let state = app.state::<AppState>();
                        Arc::clone(&state.queue)
                    };
                    if let Err(error) = queue.flush().await {
                        emit_log(
                            &app,
                            "warn",
                            format!("No se pudo compactar la cola antes de salir: {error}"),
                            None,
                        );
                    }
                    exit_application_cleanly(&app);
                });
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)
        .map_err(|error| format!("No se pudo crear el ícono de la bandeja: {error}"))?;

    let state = app.state::<AppState>();
    *state
        .tray_menu_items
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(TrayMenuItems {
        open: open_item,
        pause: pause_item,
        clipboard: clipboard_item,
        quit: quit_item,
    });
    Ok(())
}

fn start_clipboard_monitor(app: AppHandle) {
    std::thread::spawn(move || {
        let mut deduper = ClipboardUrlDeduper::new();
        let mut clipboard: Option<arboard::Clipboard> = None;
        loop {
            std::thread::sleep(Duration::from_millis(800));
            let enabled = {
                let state = app.state::<AppState>();
                state.clipboard_enabled.load(Ordering::Relaxed)
            };
            if !enabled {
                continue;
            }
            if clipboard.is_none() {
                clipboard = arboard::Clipboard::new().ok();
            }
            let Some(board) = clipboard.as_mut() else {
                continue;
            };
            let Ok(text) = board.get_text() else {
                continue;
            };
            let detected = {
                let state = app.state::<AppState>();
                deduper.observe(&text, |candidate| {
                    is_supported_clipboard_link(candidate, |url| {
                        state.registry.is_clipboard_capture_url(url)
                    })
                })
            };
            let Some(url) = detected else {
                continue;
            };
            let platform = {
                let state = app.state::<AppState>();
                state
                    .registry
                    .detect(&url)
                    .unwrap_or("Desconocida")
                    .to_string()
            };
            let auto_enqueue = {
                let state = app.state::<AppState>();
                state.clipboard_auto_enqueue.load(Ordering::Relaxed)
            };
            if auto_enqueue {
                emit_log(
                    &app,
                    "info",
                    format!(
                        "Enlace detectado en el portapapeles ({platform}): {url}. Enviando al Capturador..."
                    ),
                    None,
                );

                let task_app = app.clone();
                let task_url = url.clone();
                let task_platform = platform.clone();
                tauri::async_runtime::spawn(async move {
                    let result = {
                        let state = task_app.state::<AppState>();
                        capture_url_to_linkgrabber(
                            &task_app,
                            state.inner(),
                            &task_url,
                            None,
                            AudioRequestOptions::default(),
                        )
                        .await
                    };
                    match result {
                        Ok(package) => {
                            let full_notice = format!(
                                "MediaGlass — Enlace capturado ({}): listo en el Capturador",
                                package.platform
                            );
                            let notifications_enabled = {
                                let state = task_app.state::<AppState>();
                                state.notifications_enabled.load(Ordering::Relaxed)
                            };
                            if notifications_enabled {
                                show_native_notification(
                                    &task_app,
                                    &format!(
                                        "MediaGlass — Enlace capturado ({})",
                                        package.platform
                                    ),
                                    "listo en el Capturador",
                                );
                            }
                            emit_log(&task_app, "info", full_notice.clone(), None);
                            let _ = task_app.emit(
                                EVENT_LINKGRABBER_CAPTURE_RESULT,
                                ClipboardAutoEnqueueEvent {
                                    success: true,
                                    message: format!(
                                        "Enlace capturado ({}): listo en el Capturador.",
                                        package.platform
                                    ),
                                    platform: package.platform.clone(),
                                },
                            );
                        }
                        Err(error) => {
                            let message = format!("No se pudo capturar el enlace: {error}");
                            emit_log(
                                &task_app,
                                "warn",
                                format!("Portapapeles ({task_platform}): {message}"),
                                None,
                            );
                            let _ = task_app.emit(
                                EVENT_LINKGRABBER_CAPTURE_RESULT,
                                ClipboardAutoEnqueueEvent {
                                    success: false,
                                    message,
                                    platform: task_platform.clone(),
                                },
                            );
                        }
                    }
                });
            } else {
                let _ = app.emit(
                    EVENT_CLIPBOARD_URL_DETECTED,
                    ClipboardUrlEvent {
                        url: url.clone(),
                        platform: platform.clone(),
                    },
                );
                emit_log(
                    &app,
                    "info",
                    format!("Enlace detectado en el portapapeles ({platform}): {url}"),
                    None,
                );
            }
        }
    });
}

/// Toma el canal de resultado una sola vez (inicio de sesión o cierre de ventana).
fn take_login_signal(slot: &LoginSignalSlot) -> Option<oneshot::Sender<LoginSignal>> {
    slot.lock().ok().and_then(|mut guard| guard.take())
}

/// Cierra la ventana de inicio de sesión si todavía sigue abierta.
fn close_login_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(PIXIV_LOGIN_LABEL) {
        let _ = window.close();
    }
}

/// Cierra la ventana de inicio de sesión de X si sigue abierta.
fn close_x_login_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(X_LOGIN_LABEL) {
        let _ = window.close();
    }
}

/// Valida y normaliza cookies de X introducidas manualmente.
fn normalize_manual_x_cookies(auth_token: &str, ct0: &str) -> Result<XSession, String> {
    let auth_token = auth_token.trim();
    let ct0 = ct0.trim();
    if auth_token.is_empty() || ct0.is_empty() {
        return Err("Pega auth_token y ct0 para guardar la sesión de X.".to_string());
    }
    let is_valid_cookie_value = |value: &str| {
        value
            .chars()
            .all(|ch| !ch.is_control() && !ch.is_whitespace() && ch != ';' && ch != ',')
    };
    if !is_valid_cookie_value(auth_token) || !is_valid_cookie_value(ct0) {
        return Err("Las cookies de X contienen caracteres no válidos.".to_string());
    }
    Ok(XSession {
        auth_token: auth_token.to_string(),
        ct0: ct0.to_string(),
    })
}

fn is_x_home_url(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    let valid_host = matches!(
        host.as_str(),
        "x.com"
            | "www.x.com"
            | "mobile.x.com"
            | "twitter.com"
            | "www.twitter.com"
            | "mobile.twitter.com"
    );
    valid_host && (url.path() == "/home" || url.path().starts_with("/home/"))
}

/// Extrae auth_token y ct0 de las cookies de x.com / twitter.com.
fn extract_x_session_cookies(
    cookies: &[tauri::webview::Cookie<'static>],
) -> Option<(String, String)> {
    let mut auth_token: Option<(u8, String)> = None;
    let mut ct0: Option<(u8, String)> = None;

    for cookie in cookies {
        let domain = cookie
            .domain()
            .unwrap_or("")
            .trim_start_matches('.')
            .to_ascii_lowercase();
        let priority = if domain == "x.com" || domain.ends_with(".x.com") {
            2
        } else if domain == "twitter.com" || domain.ends_with(".twitter.com") {
            1
        } else {
            continue;
        };

        let value = cookie.value().trim();
        if value.is_empty() {
            continue;
        }
        let slot = match cookie.name() {
            "auth_token" => &mut auth_token,
            "ct0" => &mut ct0,
            _ => continue,
        };
        if slot.as_ref().is_none_or(|(best, _)| priority > *best) {
            *slot = Some((priority, value.to_string()));
        }
    }

    Some((auth_token?.1, ct0?.1))
}

/// Extrae auth_token y ct0 de un cookies.txt en formato Netscape.
///
/// Acepta líneas de .x.com y .twitter.com, incluyendo el prefijo #HttpOnly_.
fn parse_netscape_x_cookies(content: &str) -> Result<XSession, String> {
    let mut auth_token: Option<(u8, String)> = None;
    let mut ct0: Option<(u8, String)> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let line = if let Some(rest) = line.strip_prefix("#HttpOnly_") {
            rest
        } else if line.starts_with('#') {
            continue;
        } else {
            line
        };
        let fields: Vec<&str> = if line.contains('\t') {
            line.split('\t').collect()
        } else {
            line.split_whitespace().collect()
        };
        if fields.len() < 7 {
            continue;
        }
        let domain = fields[0]
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        let priority = if domain == "x.com" || domain.ends_with(".x.com") {
            2u8
        } else if domain == "twitter.com" || domain.ends_with(".twitter.com") {
            1u8
        } else {
            continue;
        };
        let name = fields[5].trim();
        let value = fields[6].trim();
        if value.is_empty() {
            continue;
        }
        let slot = match name {
            "auth_token" => &mut auth_token,
            "ct0" => &mut ct0,
            _ => continue,
        };
        if slot.as_ref().is_none_or(|(best, _)| priority >= *best) {
            *slot = Some((priority, value.to_string()));
        }
    }

    let auth_token = auth_token.map(|(_, value)| value).ok_or_else(|| {
        "No se encontró auth_token de x.com o twitter.com en cookies.txt.".to_string()
    })?;
    let ct0 = ct0
        .map(|(_, value)| value)
        .ok_or_else(|| "No se encontró ct0 de x.com o twitter.com en cookies.txt.".to_string())?;
    normalize_manual_x_cookies(&auth_token, &ct0)
}

fn build_pixiv_oauth_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// Configuración expuesta al frontend. El refresh_token nunca se envía.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PublicConfig {
    download_dir: String,
    has_pixiv_token: bool,
    has_x_session: bool,
    max_concurrent_downloads: u8,
    max_connections_per_download: u8,
    speed_limit_kbps: Option<u64>,
    auto_extract: bool,
    delete_after_extract: bool,
    create_extract_subfolder: bool,
    max_extract_size_gb: u16,
    archive_passwords_count: usize,
    organize_by_platform: bool,
    minimize_to_tray: bool,
    clipboard_monitor: bool,
    clipboard_auto_enqueue: bool,
    notifications_enabled: bool,
    default_youtube_quality: String,
    update_channel: String,
    audio_format: String,
    audio_quality: String,
    embed_metadata: bool,
    embed_thumbnail: bool,
    youtube_cookies_browser: Option<String>,
    start_with_windows: bool,
    auto_check_updates: bool,
    language: String,
    window_width: u32,
    window_height: u32,
    window_maximized: bool,
}

impl PublicConfig {
    fn from_config(config: &AppConfig, archive_passwords_count: usize) -> Self {
        Self {
            download_dir: config.download_dir.clone(),
            has_pixiv_token: config.pixiv_token_for().is_some(),
            has_x_session: config.x_session().is_some(),
            max_concurrent_downloads: normalize_max_concurrent(config.max_concurrent_downloads),
            max_connections_per_download: normalize_max_connections(
                config.max_connections_per_download,
            ),
            speed_limit_kbps: normalize_speed_limit(config.speed_limit_kbps),
            auto_extract: config.auto_extract,
            delete_after_extract: config.delete_after_extract,
            create_extract_subfolder: config.create_extract_subfolder,
            max_extract_size_gb: normalize_max_extract_size_gb(config.max_extract_size_gb),
            archive_passwords_count,
            organize_by_platform: config.organize_by_platform,
            minimize_to_tray: config.minimize_to_tray,
            clipboard_monitor: config.clipboard_monitor,
            clipboard_auto_enqueue: config.clipboard_auto_enqueue,
            notifications_enabled: config.notifications_enabled,
            default_youtube_quality: normalize_default_youtube_quality(
                &config.default_youtube_quality,
            ),
            update_channel: normalize_update_channel(&config.update_channel),
            audio_format: validate_audio_format(&config.audio_format)
                .unwrap_or_else(|_| default_audio_format()),
            audio_quality: validate_audio_quality(&config.audio_quality)
                .unwrap_or_else(|_| default_audio_quality()),
            embed_metadata: config.embed_metadata,
            embed_thumbnail: config.embed_thumbnail,
            youtube_cookies_browser: config.youtube_cookies_browser.clone(),
            start_with_windows: config.start_with_windows,
            auto_check_updates: config.auto_check_updates,
            language: normalize_language_setting(&config.language)
                .unwrap_or_else(|| "auto".to_string()),
            window_width: normalize_window_size(config.window_width, config.window_height).0,
            window_height: normalize_window_size(config.window_width, config.window_height).1,
            window_maximized: config.window_maximized,
        }
    }
}

/// Estado inicial que consume la interfaz al arrancar.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct InitialState {
    config: PublicConfig,
    tasks: Vec<DownloadTask>,
    link_packages: Vec<LinkPackage>,
    control: QueueControl,
}

/// Sustituye cualquier aparición del refresh_token antes de registrar o
/// devolver un error al frontend.
fn redact_secret(message: &str, secret: Option<&str>) -> String {
    match secret.map(str::trim).filter(|value| !value.is_empty()) {
        Some(secret) => message.replace(secret, "[redactado]"),
        None => message.to_string(),
    }
}

#[cfg(target_os = "windows")]
/// Redacta todas las credenciales locales (Pixiv y X) de un mensaje.
fn redact_config_secrets(message: &str, config: &AppConfig) -> String {
    let mut redacted = redact_secret(message, config.pixiv_token_for());
    redacted = redact_secret(&redacted, config.x_auth_token.as_deref());
    redacted = redact_secret(&redacted, config.x_ct0.as_deref());
    redacted
}

fn acrylic_tint(dark: bool) -> (u8, u8, u8, u8) {
    if dark {
        (20, 26, 42, 140)
    } else {
        (244, 247, 255, 178)
    }
}

/// Aplica Mica (Windows 11) con Acrylic como respaldo (Windows 10).
#[cfg(target_os = "windows")]
fn apply_window_effect(window: &tauri::WebviewWindow, dark: bool) {
    use window_vibrancy::{apply_acrylic, apply_mica};

    if apply_mica(window, Some(dark)).is_err() {
        let _ = apply_acrylic(window, Some(acrylic_tint(dark)));
    }
}

/// Carga la cola; si queue.json está corrupto lo respalda y empieza vacío.
fn load_queue_or_recover(queue_path: &Path) -> Result<QueueManager, String> {
    match QueueManager::load(QueueStore::new(queue_path)) {
        Ok(queue) => Ok(queue),
        Err(error) => {
            eprintln!(
                "[MediaGlass] No se pudo cargar '{}': {error}. Se respaldará el archivo y se iniciará una cola vacía.",
                queue_path.display()
            );
            if queue_path.exists() {
                let backup =
                    queue_path.with_file_name(format!("queue.corrupt-{}.json", now_unix_secs()));
                match std::fs::rename(queue_path, &backup) {
                    Ok(()) => eprintln!(
                        "[MediaGlass] Respaldo de la cola corrupta creado en '{}'.",
                        backup.display()
                    ),
                    Err(rename_error) => {
                        eprintln!("[MediaGlass] No se pudo respaldar queue.json: {rename_error}")
                    }
                }
            }
            Ok(QueueManager::empty(QueueStore::new(queue_path)))
        }
    }
}

#[tauri::command]
async fn get_initial_state(state: State<'_, AppState>) -> Result<InitialState, String> {
    let public_config = {
        let config = state.config.lock().await;
        public_config_for_state(&state, &config)
    };
    let tasks = state.queue.snapshot().await;
    let link_packages = state.linkgrabber.snapshot().await;
    let control = *state.control_tx.borrow();
    Ok(InitialState {
        config: public_config,
        tasks,
        link_packages,
        control,
    })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn save_config(
    app: AppHandle,
    state: State<'_, AppState>,
    download_dir: String,
    refresh_token: Option<String>,
    clear_refresh_token: Option<bool>,
    max_concurrent_downloads: Option<u8>,
    max_connections_per_download: Option<u8>,
    speed_limit_kbps: Option<u64>,
    organize_by_platform: Option<bool>,
    minimize_to_tray: Option<bool>,
    clipboard_monitor: Option<bool>,
    clipboard_auto_enqueue: Option<bool>,
    notifications_enabled: Option<bool>,
    auto_check_updates: Option<bool>,
    language: Option<String>,
    default_youtube_quality: Option<String>,
    audio_format: Option<String>,
    audio_quality: Option<String>,
    embed_metadata: Option<bool>,
    embed_thumbnail: Option<bool>,
    start_with_windows: Option<bool>,
    auto_extract: Option<bool>,
    delete_after_extract: Option<bool>,
    create_extract_subfolder: Option<bool>,
    max_extract_size_gb: Option<u16>,
) -> Result<PublicConfig, String> {
    let dir = download_dir.trim();
    if dir.is_empty() {
        return Err("Selecciona una carpeta de destino válida.".to_string());
    }

    let directory = Path::new(dir);
    if directory.exists() {
        if !directory.is_dir() {
            return Err("La ruta de destino existe y no es una carpeta.".to_string());
        }
    } else {
        std::fs::create_dir_all(directory).map_err(|error| {
            format!("No se pudo crear la carpeta de destino seleccionada: {error}")
        })?;
    }

    let mut config = state.config.lock().await;
    let mut updated = config.clone();
    updated.download_dir = directory.to_string_lossy().into_owned();

    if clear_refresh_token == Some(true) {
        updated.pixiv_refresh_token.clear();
    } else if let Some(token) = refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        updated.pixiv_refresh_token = token.to_string();
    }

    if let Some(value) = max_concurrent_downloads {
        updated.max_concurrent_downloads = validate_max_concurrent(value)?;
    }
    if let Some(value) = max_connections_per_download {
        updated.max_connections_per_download = validate_max_connections(value)?;
    }
    if let Some(value) = auto_extract {
        updated.auto_extract = value;
    }
    if let Some(value) = delete_after_extract {
        updated.delete_after_extract = value;
    }
    if let Some(value) = create_extract_subfolder {
        updated.create_extract_subfolder = value;
    }
    if let Some(value) = max_extract_size_gb {
        updated.max_extract_size_gb = validate_max_extract_size_gb(value)?;
    }
    if let Some(value) = speed_limit_kbps {
        validate_speed_limit_kbps(value)?;
        updated.speed_limit_kbps = (value > 0).then_some(value);
    }
    if let Some(value) = organize_by_platform {
        updated.organize_by_platform = value;
    }
    if let Some(value) = minimize_to_tray {
        updated.minimize_to_tray = value;
    }
    if let Some(value) = clipboard_monitor {
        updated.clipboard_monitor = value;
    }
    if let Some(value) = clipboard_auto_enqueue {
        updated.clipboard_auto_enqueue = value;
    }
    if let Some(value) = notifications_enabled {
        updated.notifications_enabled = value;
    }
    if let Some(value) = auto_check_updates {
        updated.auto_check_updates = value;
    }
    if let Some(value) = language {
        updated.language = validate_language_setting(&value)?;
    }
    if let Some(value) = default_youtube_quality {
        updated.default_youtube_quality = normalize_default_youtube_quality(&value);
    }
    if let Some(value) = audio_format {
        updated.audio_format = validate_audio_format(&value)?;
    }
    if let Some(value) = audio_quality {
        updated.audio_quality = validate_audio_quality(&value)?;
    }
    if let Some(value) = embed_metadata {
        updated.embed_metadata = value;
    }
    if let Some(value) = embed_thumbnail {
        updated.embed_thumbnail = value;
    }
    if let Some(value) = start_with_windows {
        apply_start_with_windows(value)?;
        updated.start_with_windows = value;
    }

    state.config_store.save(&updated).map_err(|error| {
        let safe_error = redact_config_secrets(&error, &updated);
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la configuración local: {safe_error}"),
            None,
        );
        safe_error
    })?;
    *config = updated.clone();
    let public_config = public_config_for_state(&state, &config);
    drop(config);
    sync_runtime_preferences(&app, &state, &updated);
    emit_config_updated(&app, &updated);
    emit_log(&app, "info", "Configuración guardada.", None);
    Ok(public_config)
}

#[tauri::command]
async fn pick_folder() -> Result<Option<String>, String> {
    let selected = tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title("Selecciona la carpeta de destino")
            .pick_folder()
    })
    .await
    .map_err(|error| format!("No se pudo abrir el selector de carpetas: {error}"))?;

    Ok(selected.map(|path| path.to_string_lossy().into_owned()))
}

#[tauri::command]
fn detect_platform(state: State<'_, AppState>, url: String) -> Option<String> {
    state.registry.detect(url.trim()).map(str::to_string)
}

/// Extrae URLs HTTP/HTTPS de un pegado masivo (una por línea).
fn parse_bulk_urls(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| line.trim().trim_start_matches('\u{feff}'))
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            !line.is_empty()
                && !line.starts_with('#')
                && (lower.starts_with("http://") || lower.starts_with("https://"))
        })
        .map(str::to_string)
        .collect()
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct BulkEnqueueResult {
    added: usize,
    urls_added: usize,
    failed: usize,
}

#[derive(Debug, Clone, Default)]
struct AudioRequestOptions {
    audio_format: Option<String>,
    audio_quality: Option<String>,
    embed_metadata: Option<bool>,
    embed_thumbnail: Option<bool>,
}

fn short_resolution_label(value: &str) -> String {
    let clean = value.trim().trim_matches('/');
    if clean.is_empty() {
        return "URL".to_string();
    }
    let mut chars = clean.chars();
    let prefix: String = chars.by_ref().take(28).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

/// Etiqueta corta y neutral para mostrar en el indicador de análisis.
fn resolution_subject(url: &str) -> String {
    let trimmed = url.trim();
    let Ok(parsed) = Url::parse(trimmed) else {
        return short_resolution_label(trimmed);
    };
    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|segments| segments.filter(|segment| !segment.is_empty()).collect())
        .unwrap_or_default();
    let is_pixiv_host = parsed.host_str().is_some_and(|host| {
        let host = host.to_ascii_lowercase();
        host == "pixiv.net" || host.ends_with(".pixiv.net")
    });
    if is_pixiv_host {
        let users_index = if segments
            .first()
            .is_some_and(|segment| segment.eq_ignore_ascii_case("en"))
        {
            1
        } else {
            0
        };
        if segments
            .get(users_index)
            .is_some_and(|segment| segment.eq_ignore_ascii_case("users"))
        {
            if let Some(profile_id) = segments
                .get(users_index + 1)
                .filter(|segment| segment.chars().all(|character| character.is_ascii_digit()))
            {
                return format!("Pixiv #{profile_id}");
            }
        }
    }
    if let Some(handle) = segments.iter().find(|segment| segment.starts_with('@')) {
        return short_resolution_label(handle);
    }
    if let Some(first) = segments
        .iter()
        .find(|segment| !segment.chars().all(|character| character.is_ascii_digit()))
    {
        return short_resolution_label(first);
    }
    if let Some(last) = segments.last() {
        return short_resolution_label(last);
    }
    parsed
        .host_str()
        .map(|host| short_resolution_label(host.trim_start_matches("www.")))
        .unwrap_or_else(|| short_resolution_label(trimmed))
}

/// Garantiza que cada resolución emita finished o error incluso ante retornos
/// tempranos, cancelaciones o pánicos (Drop emite error si quedó incompleta).
struct ResolveProgressJob {
    app: AppHandle,
    cancellations: Arc<StdMutex<HashMap<String, Arc<AtomicBool>>>>,
    job_id: String,
    target_view: ResolveTargetView,
    message: String,
    cancel: Arc<AtomicBool>,
    completed: bool,
}

impl ResolveProgressJob {
    fn start(app: &AppHandle, state: &AppState, target_view: ResolveTargetView, url: &str) -> Self {
        let job_id = uuid::Uuid::new_v4().to_string();
        let message = resolution_subject(url);
        let cancel = Arc::new(AtomicBool::new(false));
        state
            .resolve_cancel
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(job_id.clone(), Arc::clone(&cancel));
        emit_resolve_progress(
            app,
            &job_id,
            ResolvePhase::Started,
            target_view,
            &message,
            None,
        );
        Self {
            app: app.clone(),
            cancellations: Arc::clone(&state.resolve_cancel),
            job_id,
            target_view,
            message,
            cancel,
            completed: false,
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn unregister(&self) {
        self.cancellations
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.job_id);
    }

    fn progress(&self, items_found: usize) {
        emit_resolve_progress(
            &self.app,
            &self.job_id,
            ResolvePhase::Progress,
            self.target_view,
            &self.message,
            Some(items_found),
        );
    }

    fn finish(mut self, items_found: Option<usize>) {
        self.unregister();
        emit_resolve_progress(
            &self.app,
            &self.job_id,
            ResolvePhase::Finished,
            self.target_view,
            &self.message,
            items_found,
        );
        self.completed = true;
    }

    fn fail(mut self) {
        self.unregister();
        emit_resolve_progress(
            &self.app,
            &self.job_id,
            ResolvePhase::Error,
            self.target_view,
            &self.message,
            None,
        );
        self.completed = true;
    }
}

impl Drop for ResolveProgressJob {
    fn drop(&mut self) {
        if !self.completed {
            self.unregister();
            emit_resolve_progress(
                &self.app,
                &self.job_id,
                ResolvePhase::Error,
                self.target_view,
                &self.message,
                None,
            );
        }
    }
}

async fn resolve_url_tasks(
    app: &AppHandle,
    state: &AppState,
    url: &str,
    quality: Option<String>,
    audio_options: AudioRequestOptions,
    progress_job: Option<&ResolveProgressJob>,
) -> Result<(AppConfig, String, Vec<DownloadTask>), String> {
    let config_snapshot = state.config.lock().await.clone();
    let download_dir = config_snapshot.download_dir.clone();
    let token = config_snapshot.pixiv_token_for().map(str::to_string);
    let x_session = config_snapshot.x_session();
    if download_dir.trim().is_empty() {
        return Err("Selecciona una carpeta de destino en Configuración.".to_string());
    }

    let youtube_quality = match quality.as_deref() {
        Some(value) => normalize_default_youtube_quality(value),
        None if is_open_audio_platform_url(url) => "audio".to_string(),
        None => normalize_default_youtube_quality(&config_snapshot.default_youtube_quality),
    };
    let audio_only = youtube_quality == "audio";
    let (audio_format, audio_quality, embed_metadata, embed_thumbnail) = if audio_only {
        let format = match audio_options.audio_format.as_deref() {
            Some(value) => validate_audio_format(value)?,
            None => validate_audio_format(&config_snapshot.audio_format)
                .unwrap_or_else(|_| default_audio_format()),
        };
        let audio_quality = match audio_options.audio_quality.as_deref() {
            Some(value) => validate_audio_quality(value)?,
            None => validate_audio_quality(&config_snapshot.audio_quality)
                .unwrap_or_else(|_| default_audio_quality()),
        };
        (
            Some(format),
            Some(audio_quality),
            audio_options
                .embed_metadata
                .unwrap_or(config_snapshot.embed_metadata),
            audio_options
                .embed_thumbnail
                .unwrap_or(config_snapshot.embed_thumbnail),
        )
    } else {
        (None, None, false, false)
    };
    let context = ResolveContext {
        app: app.clone(),
        youtube_quality: Some(youtube_quality),
        youtube_cookies_browser: config_snapshot.youtube_cookies_browser.clone(),
        audio_format,
        audio_quality,
        embed_metadata,
        embed_thumbnail,
        resolve_job_id: progress_job.map(|job| job.job_id.clone()),
        resolve_target_view: progress_job.map(|job| job.target_view),
        resolve_message: progress_job.map(|job| job.message.clone()),
        cancel_flag: progress_job.map(|job| Arc::clone(&job.cancel)),
    };
    if progress_job.is_some_and(ResolveProgressJob::is_cancelled) {
        return Err("Resolución cancelada.".to_string());
    }
    let mut tasks = match state
        .registry
        .resolve_with_context(
            url,
            &download_dir,
            token.as_deref(),
            x_session.as_ref(),
            &context,
        )
        .await
    {
        Ok(tasks) => tasks,
        Err(error) => {
            let safe_error = redact_config_secrets(&error, &config_snapshot);
            emit_log(
                app,
                "error",
                format!("No se pudo resolver la URL: {safe_error}"),
                None,
            );
            return Err(safe_error);
        }
    };
    if progress_job.is_some_and(ResolveProgressJob::is_cancelled) {
        return Err("Resolución cancelada.".to_string());
    }
    if tasks.is_empty() {
        return Err("El enlace no produjo ninguna descarga.".to_string());
    }
    organize_tasks_by_platform(
        &mut tasks,
        &download_dir,
        config_snapshot.organize_by_platform,
    );
    Ok((config_snapshot, download_dir, tasks))
}

async fn enqueue_url_internal(
    app: &AppHandle,
    state: &AppState,
    url: &str,
    quality: Option<String>,
    audio_options: AudioRequestOptions,
) -> Result<usize, String> {
    let url = url.trim().to_string();
    let job = ResolveProgressJob::start(app, state, ResolveTargetView::Downloads, &url);
    if url.is_empty() {
        job.fail();
        return Err(
            "Pega un enlace de Pixiv, X, YouTube o un archivo directo antes de agregar la descarga."
                .to_string(),
        );
    }
    let (config_snapshot, _download_dir, tasks) =
        match resolve_url_tasks(app, state, &url, quality, audio_options, Some(&job)).await {
            Ok(value) => value,
            Err(error) => {
                job.fail();
                return Err(error);
            }
        };
    let total_items = tasks.len();
    job.progress(total_items);
    let provider = tasks[0].provider.clone();
    let added = match state.queue.add_tasks(tasks).await {
        Ok(added) => added,
        Err(error) => {
            let safe_error = redact_config_secrets(&error, &config_snapshot);
            emit_log(
                app,
                "error",
                format!("No se pudo guardar la cola: {safe_error}"),
                None,
            );
            job.fail();
            return Err(safe_error);
        }
    };

    let snapshot = state.queue.snapshot().await;
    queue_queue_snapshot(app, snapshot);
    let noun = if added.len() == 1 {
        "tarea agregada"
    } else {
        "tareas agregadas"
    };
    emit_log(
        app,
        "info",
        format!("{} {noun} a la cola ({provider}).", added.len()),
        None,
    );
    job.finish(Some(total_items));
    Ok(added.len())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LinkGrabberUpdatedEvent {
    packages: Vec<LinkPackage>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct BulkCaptureResult {
    packages: usize,
    failed: usize,
}

fn emit_linkgrabber_updated(app: &AppHandle, packages: &[LinkPackage]) {
    let _ = app.emit(
        EVENT_LINKGRABBER_UPDATED,
        LinkGrabberUpdatedEvent {
            packages: packages.to_vec(),
        },
    );
}

async fn capture_url_to_linkgrabber(
    app: &AppHandle,
    state: &AppState,
    url: &str,
    quality: Option<String>,
    audio_options: AudioRequestOptions,
) -> Result<LinkPackage, String> {
    let trimmed = url.trim();
    let job = ResolveProgressJob::start(app, state, ResolveTargetView::Grabber, trimmed);
    if trimmed.is_empty() {
        job.fail();
        return Err("El enlace está vacío.".to_string());
    }
    let requested_quality = quality.clone();
    let (config_snapshot, download_dir, tasks) =
        match resolve_url_tasks(app, state, trimmed, quality, audio_options, Some(&job)).await {
            Ok(value) => value,
            Err(error) => {
                job.fail();
                return Err(error);
            }
        };
    let total_items = tasks.len();
    job.progress(total_items);
    let platform = tasks[0].provider.clone();
    let quality_value = if is_ytdlp_platform(&platform) {
        let resolved_quality = tasks
            .first()
            .and_then(|task| task.youtube_quality.as_deref())
            .map(normalize_default_youtube_quality);
        Some(resolved_quality.unwrap_or_else(|| {
            requested_quality
                .as_deref()
                .map(normalize_default_youtube_quality)
                .unwrap_or_else(|| {
                    normalize_default_youtube_quality(&config_snapshot.default_youtube_quality)
                })
        }))
    } else {
        None
    };
    let title = tasks
        .iter()
        .find_map(|task| {
            let title = task.group_title.trim();
            (!title.is_empty()).then(|| title.to_string())
        })
        .or_else(|| tasks.first().map(|task| task.title.clone()))
        .unwrap_or_else(|| platform.clone());
    let package = LinkPackage::new(
        trimmed.to_string(),
        platform.clone(),
        title.clone(),
        download_dir,
        quality_value,
        tasks,
    );
    let packages = match state.linkgrabber.add_package(package.clone()).await {
        Ok(packages) => packages,
        Err(error) => {
            job.fail();
            return Err(redact_config_secrets(&error, &config_snapshot));
        }
    };
    emit_linkgrabber_updated(app, &packages);
    emit_log(
        app,
        "info",
        format!("Enlace capturado en el Capturador ({platform}): {title}"),
        None,
    );
    job.finish(Some(total_items));
    Ok(package)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn capture_urls(
    app: AppHandle,
    state: State<'_, AppState>,
    text: String,
    quality: Option<String>,
    audio_format: Option<String>,
    audio_quality: Option<String>,
    embed_metadata: Option<bool>,
    embed_thumbnail: Option<bool>,
) -> Result<BulkCaptureResult, String> {
    let urls = parse_bulk_urls(&text);
    if urls.is_empty() {
        return Err("No hay enlaces HTTP/HTTPS válidos en el texto.".to_string());
    }
    let audio_options = AudioRequestOptions {
        audio_format,
        audio_quality,
        embed_metadata,
        embed_thumbnail,
    };
    let mut packages = 0usize;
    let mut failed = 0usize;
    for url in urls {
        match capture_url_to_linkgrabber(
            &app,
            state.inner(),
            &url,
            quality.clone(),
            audio_options.clone(),
        )
        .await
        {
            Ok(_) => packages += 1,
            Err(error) => {
                failed += 1;
                emit_log(
                    &app,
                    "warn",
                    format!("No se pudo capturar el enlace: {error}"),
                    None,
                );
            }
        }
    }
    Ok(BulkCaptureResult { packages, failed })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn update_linkgrabber_package(
    app: AppHandle,
    state: State<'_, AppState>,
    package_id: String,
    title: Option<String>,
    dest_dir: Option<String>,
    quality: Option<String>,
    audio_only: Option<bool>,
    audio_format: Option<String>,
    audio_quality: Option<String>,
    embed_metadata: Option<bool>,
    embed_thumbnail: Option<bool>,
) -> Result<Vec<LinkPackage>, String> {
    if let Some(directory) = dest_dir.as_deref().map(str::trim) {
        if directory.is_empty() {
            return Err("Selecciona una carpeta de destino válida.".to_string());
        }
        let path = Path::new(directory);
        if path.exists() {
            if !path.is_dir() {
                return Err("La ruta de destino existe y no es una carpeta.".to_string());
            }
        } else {
            std::fs::create_dir_all(path).map_err(|error| {
                format!("No se pudo crear la carpeta de destino seleccionada: {error}")
            })?;
        }
    }
    let packages = state
        .linkgrabber
        .update_package(
            package_id.trim(),
            title.as_deref(),
            dest_dir.as_deref().map(str::trim),
            quality.as_deref(),
            audio_only,
            audio_format.as_deref(),
            audio_quality.as_deref(),
            embed_metadata,
            embed_thumbnail,
        )
        .await?;
    emit_linkgrabber_updated(&app, &packages);
    Ok(packages)
}

#[tauri::command]
async fn remove_linkgrabber_package(
    app: AppHandle,
    state: State<'_, AppState>,
    package_id: String,
) -> Result<Vec<LinkPackage>, String> {
    let packages = state.linkgrabber.remove_package(package_id.trim()).await?;
    emit_linkgrabber_updated(&app, &packages);
    Ok(packages)
}

#[tauri::command]
async fn remove_linkgrabber_packages(
    app: AppHandle,
    state: State<'_, AppState>,
    package_ids: Vec<String>,
) -> Result<usize, String> {
    let removed = state.linkgrabber.remove_packages(&package_ids).await?;
    let packages = state.linkgrabber.snapshot().await;
    emit_linkgrabber_updated(&app, &packages);
    if removed > 0 {
        emit_log(
            &app,
            "info",
            format!("{removed} paquete(s) eliminados del Capturador."),
            None,
        );
    }
    Ok(removed)
}

#[tauri::command]
async fn remove_linkgrabber_task(
    app: AppHandle,
    state: State<'_, AppState>,
    package_id: String,
    task_id: String,
) -> Result<Vec<LinkPackage>, String> {
    let packages = state
        .linkgrabber
        .remove_task(package_id.trim(), task_id.trim())
        .await?;
    emit_linkgrabber_updated(&app, &packages);
    Ok(packages)
}

#[tauri::command]
async fn clear_linkgrabber(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<LinkPackage>, String> {
    let packages = state.linkgrabber.clear().await?;
    emit_linkgrabber_updated(&app, &packages);
    emit_log(&app, "info", "Capturador limpiado.", None);
    Ok(packages)
}

#[tauri::command]
async fn start_linkgrabber_package(
    app: AppHandle,
    state: State<'_, AppState>,
    package_id: String,
) -> Result<usize, String> {
    let Some(package) = state.linkgrabber.take_package(package_id.trim()).await? else {
        return Err("El paquete ya no existe en el Capturador.".to_string());
    };
    let package_title = package.title.clone();
    let added = match state.queue.add_tasks(package.tasks.clone()).await {
        Ok(added) => added,
        Err(error) => {
            let _ = state.linkgrabber.add_package(package).await;
            emit_log(
                &app,
                "error",
                format!("No se pudo mover el paquete a Descargas: {error}"),
                None,
            );
            return Err(error);
        }
    };
    let queue_snapshot = state.queue.snapshot().await;
    queue_queue_snapshot(&app, queue_snapshot);
    let packages = state.linkgrabber.snapshot().await;
    emit_linkgrabber_updated(&app, &packages);
    emit_log(
        &app,
        "info",
        format!(
            "Paquete iniciado: {package_title} ({} archivos).",
            added.len()
        ),
        None,
    );
    Ok(added.len())
}

#[tauri::command]
async fn start_linkgrabber_packages(
    app: AppHandle,
    state: State<'_, AppState>,
    package_ids: Vec<String>,
) -> Result<usize, String> {
    if package_ids.is_empty() {
        return Ok(0);
    }
    let packages = state.linkgrabber.take_packages(&package_ids).await?;
    if packages.is_empty() {
        return Ok(0);
    }
    let package_count = packages.len();
    let mut all_tasks = Vec::new();
    for package in &packages {
        all_tasks.extend(package.tasks.iter().cloned());
    }
    let added = match state.queue.add_tasks(all_tasks).await {
        Ok(added) => added,
        Err(error) => {
            for package in packages {
                let _ = state.linkgrabber.add_package(package).await;
            }
            emit_log(
                &app,
                "error",
                format!("No se pudieron mover los paquetes seleccionados a Descargas: {error}"),
                None,
            );
            return Err(error);
        }
    };
    let queue_snapshot = state.queue.snapshot().await;
    queue_queue_snapshot(&app, queue_snapshot);
    let remaining = state.linkgrabber.snapshot().await;
    emit_linkgrabber_updated(&app, &remaining);
    emit_log(
        &app,
        "info",
        format!(
            "{package_count} paquete(s) iniciados: {} archivos movidos a Descargas.",
            added.len()
        ),
        None,
    );
    Ok(added.len())
}

#[tauri::command]
async fn start_all_linkgrabber(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<usize, String> {
    let packages = state.linkgrabber.take_all().await?;
    if packages.is_empty() {
        return Ok(0);
    }
    let mut all_tasks = Vec::new();
    for package in &packages {
        all_tasks.extend(package.tasks.iter().cloned());
    }
    let added = match state.queue.add_tasks(all_tasks).await {
        Ok(added) => added,
        Err(error) => {
            for package in packages {
                let _ = state.linkgrabber.add_package(package).await;
            }
            emit_log(
                &app,
                "error",
                format!("No se pudieron mover los paquetes a Descargas: {error}"),
                None,
            );
            return Err(error);
        }
    };
    let queue_snapshot = state.queue.snapshot().await;
    queue_queue_snapshot(&app, queue_snapshot);
    let remaining = state.linkgrabber.snapshot().await;
    emit_linkgrabber_updated(&app, &remaining);
    emit_log(
        &app,
        "info",
        format!("{} descargas movidas a Descargas.", added.len()),
        None,
    );
    Ok(added.len())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn enqueue_url(
    app: AppHandle,
    state: State<'_, AppState>,
    url: String,
    quality: Option<String>,
    audio_format: Option<String>,
    audio_quality: Option<String>,
    embed_metadata: Option<bool>,
    embed_thumbnail: Option<bool>,
) -> Result<usize, String> {
    let audio_options = AudioRequestOptions {
        audio_format,
        audio_quality,
        embed_metadata,
        embed_thumbnail,
    };
    enqueue_url_internal(&app, state.inner(), &url, quality, audio_options).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn enqueue_urls(
    app: AppHandle,
    state: State<'_, AppState>,
    text: String,
    quality: Option<String>,
    audio_format: Option<String>,
    audio_quality: Option<String>,
    embed_metadata: Option<bool>,
    embed_thumbnail: Option<bool>,
) -> Result<BulkEnqueueResult, String> {
    let urls = parse_bulk_urls(&text);
    if urls.is_empty() {
        return Err("No hay enlaces HTTP/HTTPS válidos en el texto.".to_string());
    }
    let audio_options = AudioRequestOptions {
        audio_format,
        audio_quality,
        embed_metadata,
        embed_thumbnail,
    };
    let mut added = 0usize;
    let mut urls_added = 0usize;
    let mut failed = 0usize;
    for url in urls {
        match enqueue_url_internal(
            &app,
            state.inner(),
            &url,
            quality.clone(),
            audio_options.clone(),
        )
        .await
        {
            Ok(count) if count > 0 => {
                added += count;
                urls_added += 1;
            }
            Ok(_) => {
                failed += 1;
            }
            Err(error) => {
                failed += 1;
                emit_log(&app, "warn", format!("Enlace omitido: {error}"), None);
            }
        }
    }
    Ok(BulkEnqueueResult {
        added,
        urls_added,
        failed,
    })
}

/// Por encima de este número de tareas modificadas se envía un parche compacto
/// en lugar de tareas completas para no saturar el IPC.
const QUEUE_DELTA_PATCH_THRESHOLD: usize = 200;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct QueueTaskPatch {
    id: String,
    priority: TaskPriority,
    queue_order: u64,
    status: TaskStatus,
    error: Option<String>,
}

/// Respuesta liviana de una mutación de cola: solo tareas modificadas o parches
/// compactos, nunca la cola completa.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct QueueDeltaResponse {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    updated_tasks: Vec<DownloadTask>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    patches: Vec<QueueTaskPatch>,
    changed_count: usize,
    total_count: usize,
}

impl QueueDeltaResponse {
    fn from_changed(changed: Vec<DownloadTask>, total_count: usize) -> Self {
        let changed_count = changed.len();
        if changed_count > QUEUE_DELTA_PATCH_THRESHOLD {
            let patches = changed
                .into_iter()
                .map(|task| QueueTaskPatch {
                    id: task.id,
                    priority: task.priority,
                    queue_order: task.queue_order,
                    status: task.status,
                    error: task.error,
                })
                .collect();
            Self {
                updated_tasks: Vec::new(),
                patches,
                changed_count,
                total_count,
            }
        } else {
            Self {
                updated_tasks: changed,
                patches: Vec::new(),
                changed_count,
                total_count,
            }
        }
    }
}

#[tauri::command]
async fn pause_queue(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<DownloadTask>, String> {
    // El watch se actualiza primero para que el motor deje de tomar tareas.
    state.control_tx.send_replace(QueueControl::Paused);
    let mutation = state.queue.pause_active().await.map_err(|error| {
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la cola: {error}"),
            None,
        );
        error
    })?;
    if !mutation.changed.is_empty() {
        queue_task_delta(&app, &mutation.changed);
    }
    emit_log(
        &app,
        "info",
        "Cola pausada. Las descargas activas se detienen entre bloques.",
        None,
    );
    Ok(mutation.tasks)
}

#[tauri::command]
async fn resume_queue(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<DownloadTask>, String> {
    let mutation = state.queue.resume_paused().await.map_err(|error| {
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la cola: {error}"),
            None,
        );
        error
    })?;
    if !mutation.changed.is_empty() {
        queue_task_delta(&app, &mutation.changed);
    }
    state.control_tx.send_replace(QueueControl::Running);
    emit_log(&app, "info", "Cola reanudada.", None);
    Ok(mutation.tasks)
}

#[tauri::command]
async fn retry_failed(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<DownloadTask>, String> {
    let failed_count = state
        .queue
        .snapshot()
        .await
        .iter()
        .filter(|task| task.status.is_failed())
        .count();
    let mutation = state.queue.retry_failed().await.map_err(|error| {
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la cola: {error}"),
            None,
        );
        error
    })?;
    if !mutation.changed.is_empty() {
        queue_task_delta(&app, &mutation.changed);
    }
    if failed_count > 0 {
        let noun = if failed_count == 1 {
            "tarea fallida devuelta"
        } else {
            "tareas fallidas devueltas"
        };
        emit_log(
            &app,
            "info",
            format!("{failed_count} {noun} a la cola."),
            None,
        );
    }
    Ok(mutation.tasks)
}

#[tauri::command]
async fn clear_completed(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<DownloadTask>, String> {
    let queue_snapshot = state.queue.snapshot().await;
    let completed_tasks: Vec<DownloadTask> = queue_snapshot
        .into_iter()
        .filter(|task| matches!(task.status, TaskStatus::Completed))
        .collect();
    let completed_count = completed_tasks.len();
    if !completed_tasks.is_empty() {
        let download_dir = state.config.lock().await.download_dir.clone();
        let meta_result = tokio::task::spawn_blocking(move || {
            LibraryMetaStore::default_store()
                .record_completed_tasks(&download_dir, &completed_tasks)
        })
        .await;
        match meta_result {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => emit_log(
                &app,
                "warn",
                format!("No se pudo guardar library_meta.json: {error}"),
                None,
            ),
            Err(_) => emit_log(
                &app,
                "warn",
                "No se pudo guardar library_meta.json en segundo plano.".to_string(),
                None,
            ),
        }
    }
    let tasks = state.queue.clear_completed().await.map_err(|error| {
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la cola: {error}"),
            None,
        );
        error
    })?;
    queue_queue_snapshot(&app, tasks.clone());
    if completed_count > 0 {
        let noun = if completed_count == 1 {
            "tarea completada eliminada"
        } else {
            "tareas completadas eliminadas"
        };
        emit_log(
            &app,
            "info",
            format!("{completed_count} {noun} de la cola."),
            None,
        );
    }
    Ok(tasks)
}

/// Pausa solo las tareas seleccionadas sin detener el resto de la cola.
#[tauri::command]
async fn pause_tasks(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> Result<Vec<DownloadTask>, String> {
    let mutation = state.queue.pause_tasks(&ids).await.map_err(|error| {
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la cola: {error}"),
            None,
        );
        error
    })?;
    if !mutation.changed.is_empty() {
        queue_task_delta(&app, &mutation.changed);
    }
    if !ids.is_empty() {
        emit_log(
            &app,
            "info",
            format!(
                "Pausa solicitada para {} {} seleccionada(s).",
                ids.len(),
                if ids.len() == 1 { "tarea" } else { "tareas" }
            ),
            None,
        );
    }
    Ok(mutation.tasks)
}

/// Reanuda las pausadas seleccionadas y reintenta las fallidas seleccionadas.
#[tauri::command]
async fn resume_tasks(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> Result<Vec<DownloadTask>, String> {
    let mutation = state.queue.resume_tasks(&ids).await.map_err(|error| {
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la cola: {error}"),
            None,
        );
        error
    })?;
    if !mutation.changed.is_empty() {
        queue_task_delta(&app, &mutation.changed);
    }
    state.control_tx.send_replace(QueueControl::Running);
    emit_control_event(&app, QueueControl::Running);
    if !ids.is_empty() {
        emit_log(
            &app,
            "info",
            format!(
                "{} {} seleccionada(s) devuelta(s) a la cola.",
                ids.len(),
                if ids.len() == 1 { "tarea" } else { "tareas" }
            ),
            None,
        );
    }
    Ok(mutation.tasks)
}

/// Cancela las tareas seleccionadas activas o en cola y las deja pausadas.
#[tauri::command]
async fn cancel_tasks(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> Result<Vec<DownloadTask>, String> {
    let mutation = state.queue.cancel_tasks(&ids).await.map_err(|error| {
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la cola: {error}"),
            None,
        );
        error
    })?;
    if !mutation.changed.is_empty() {
        queue_task_delta(&app, &mutation.changed);
    }
    if !ids.is_empty() {
        emit_log(
            &app,
            "info",
            format!(
                "Cancelación solicitada para {} {} seleccionada(s).",
                ids.len(),
                if ids.len() == 1 { "tarea" } else { "tareas" }
            ),
            None,
        );
    }
    Ok(mutation.tasks)
}

/// Pausa solo las tareas de un lote, sin afectar a otros lotes.
#[tauri::command]
async fn pause_batch(
    app: AppHandle,
    state: State<'_, AppState>,
    group_id: String,
) -> Result<QueueDeltaResponse, String> {
    let gid = group_id.trim();
    if gid.is_empty() {
        return Err("El identificador del lote no es válido.".to_string());
    }
    let mutation = state.queue.pause_batch(gid).await.map_err(|error| {
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la cola: {error}"),
            None,
        );
        error
    })?;
    if !mutation.changed.is_empty() {
        emit_log(&app, "info", "Lote pausado.", None);
    }
    let total_count = state.queue.task_count().await;
    Ok(QueueDeltaResponse::from_changed(
        mutation.changed,
        total_count,
    ))
}

/// Reanuda las tareas pausadas o fallidas de un lote.
#[tauri::command]
async fn resume_batch(
    app: AppHandle,
    state: State<'_, AppState>,
    group_id: String,
) -> Result<QueueDeltaResponse, String> {
    let gid = group_id.trim();
    if gid.is_empty() {
        return Err("El identificador del lote no es válido.".to_string());
    }
    let mutation = state.queue.resume_batch(gid).await.map_err(|error| {
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la cola: {error}"),
            None,
        );
        error
    })?;
    state.control_tx.send_replace(QueueControl::Running);
    emit_control_event(&app, QueueControl::Running);
    if !mutation.changed.is_empty() {
        emit_log(&app, "info", "Lote reanudado.", None);
    }
    let total_count = state.queue.task_count().await;
    Ok(QueueDeltaResponse::from_changed(
        mutation.changed,
        total_count,
    ))
}

/// Detiene/cancela las tareas no completadas de un lote.
#[tauri::command]
async fn cancel_batch(
    app: AppHandle,
    state: State<'_, AppState>,
    group_id: String,
) -> Result<QueueDeltaResponse, String> {
    let gid = group_id.trim();
    if gid.is_empty() {
        return Err("El identificador del lote no es válido.".to_string());
    }
    let mutation = state.queue.cancel_batch(gid).await.map_err(|error| {
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la cola: {error}"),
            None,
        );
        error
    })?;
    if !mutation.changed.is_empty() {
        emit_log(&app, "info", "Lote detenido.", None);
    }
    let total_count = state.queue.task_count().await;
    Ok(QueueDeltaResponse::from_changed(
        mutation.changed,
        total_count,
    ))
}

/// Cambia la prioridad de una o varias tareas individuales.
#[tauri::command]
async fn set_task_priority(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
    priority: TaskPriority,
) -> Result<QueueDeltaResponse, String> {
    let ids: Vec<String> = ids
        .into_iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .collect();
    if ids.is_empty() {
        return Err("Selecciona al menos una tarea válida.".to_string());
    }
    let mutation = state
        .queue
        .set_priority(QueueSelection::Tasks(ids), priority)
        .await
        .map_err(|error| {
            emit_log(
                &app,
                "error",
                format!("No se pudo guardar la cola: {error}"),
                None,
            );
            error
        })?;
    if !mutation.changed.is_empty() {
        emit_log(&app, "info", "Prioridad de tareas actualizada.", None);
    }
    let total_count = state.queue.task_count().await;
    Ok(QueueDeltaResponse::from_changed(
        mutation.changed,
        total_count,
    ))
}

/// Cambia la prioridad de todas las tareas de un lote.
#[tauri::command]
async fn set_batch_priority(
    app: AppHandle,
    state: State<'_, AppState>,
    group_id: String,
    priority: TaskPriority,
) -> Result<QueueDeltaResponse, String> {
    let gid = group_id.trim();
    if gid.is_empty() {
        return Err("El identificador del lote no es válido.".to_string());
    }
    let mutation = state
        .queue
        .set_priority(QueueSelection::Group(gid.to_string()), priority)
        .await
        .map_err(|error| {
            emit_log(
                &app,
                "error",
                format!("No se pudo guardar la cola: {error}"),
                None,
            );
            error
        })?;
    if !mutation.changed.is_empty() {
        emit_log(&app, "info", "Prioridad del lote actualizada.", None);
    }
    let total_count = state.queue.task_count().await;
    Ok(QueueDeltaResponse::from_changed(
        mutation.changed,
        total_count,
    ))
}

/// Mueve al inicio de la cola una tarea o un lote completo.
#[tauri::command]
async fn move_to_top(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Option<Vec<String>>,
    group_id: Option<String>,
) -> Result<QueueDeltaResponse, String> {
    let gid = group_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let task_ids: Vec<String> = ids
        .unwrap_or_default()
        .into_iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .collect();
    let selection = match (gid, task_ids.is_empty()) {
        (Some(_), false) => {
            return Err("Indica tareas individuales o un lote, no ambos.".to_string());
        }
        (Some(gid), true) => QueueSelection::Group(gid),
        (None, false) => QueueSelection::Tasks(task_ids),
        (None, true) => {
            return Err("Selecciona al menos una tarea o un lote.".to_string());
        }
    };
    let mutation = state.queue.move_to_top(selection).await.map_err(|error| {
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la cola: {error}"),
            None,
        );
        error
    })?;
    if !mutation.changed.is_empty() {
        emit_log(&app, "info", "Elemento movido al inicio de la cola.", None);
    }
    let total_count = state.queue.task_count().await;
    Ok(QueueDeltaResponse::from_changed(
        mutation.changed,
        total_count,
    ))
}

/// Reordena la cola según las claves ordenadas recibidas del drag & drop.
#[tauri::command]
async fn reorder_queue(
    app: AppHandle,
    state: State<'_, AppState>,
    ordered_keys: Vec<String>,
) -> Result<QueueDeltaResponse, String> {
    let ordered_keys: Vec<String> = ordered_keys
        .into_iter()
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty())
        .collect();
    if ordered_keys.is_empty() {
        return Err("El nuevo orden de la cola está vacío.".to_string());
    }
    let mutation = state
        .queue
        .reorder_queue(&ordered_keys)
        .await
        .map_err(|error| {
            emit_log(
                &app,
                "error",
                format!("No se pudo guardar la cola: {error}"),
                None,
            );
            error
        })?;
    if !mutation.changed.is_empty() {
        emit_log(&app, "info", "Orden de la cola actualizado.", None);
    }
    let total_count = state.queue.task_count().await;
    Ok(QueueDeltaResponse::from_changed(
        mutation.changed,
        total_count,
    ))
}

fn queue_selection_from_kind(kind: &str, id: &str) -> Result<QueueSelection, String> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err("El identificador del elemento de la cola está vacío.".to_string());
    }
    match kind.trim().to_ascii_lowercase().as_str() {
        "group" => Ok(QueueSelection::Group(trimmed.to_string())),
        "task" => Ok(QueueSelection::Tasks(vec![trimmed.to_string()])),
        _ => Err("Tipo de elemento de cola no válido.".to_string()),
    }
}

/// Mueve un lote o tarea justo antes/después de otro usando orden disperso.
#[tauri::command]
async fn move_queue_item(
    app: AppHandle,
    state: State<'_, AppState>,
    source_kind: String,
    source_id: String,
    target_kind: String,
    target_id: String,
    after: bool,
) -> Result<QueueDeltaResponse, String> {
    let source = queue_selection_from_kind(&source_kind, &source_id)?;
    let target = queue_selection_from_kind(&target_kind, &target_id)?;
    let mutation = state
        .queue
        .move_relative(source, target, after)
        .await
        .map_err(|error| {
            emit_log(
                &app,
                "error",
                format!("No se pudo guardar la cola: {error}"),
                None,
            );
            error
        })?;
    if !mutation.changed.is_empty() {
        emit_log(&app, "info", "Elemento movido en la cola.", None);
    }
    let total_count = state.queue.task_count().await;
    Ok(QueueDeltaResponse::from_changed(
        mutation.changed,
        total_count,
    ))
}

/// Detiene todas las descargas activas y en cola, dejándolas pausadas.
#[tauri::command]
async fn stop_queue(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<DownloadTask>, String> {
    // Primero se pausa el motor para que no reclame tareas nuevas.
    state.control_tx.send_replace(QueueControl::Paused);
    emit_control_event(&app, QueueControl::Paused);
    let mutation = state.queue.stop_all().await.map_err(|error| {
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la cola: {error}"),
            None,
        );
        error
    })?;
    if !mutation.changed.is_empty() {
        queue_task_delta(&app, &mutation.changed);
    }
    emit_log(
        &app,
        "info",
        "Descargas detenidas. Puedes reanudarlas cuando quieras.",
        None,
    );
    Ok(mutation.tasks)
}

/// Destino válido para abrir en el Explorador de Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenTarget {
    File(PathBuf),
    Dir(PathBuf),
}

/// Resuelve un destino existente: archivo, carpeta, ancestro existente o fallback.
fn resolve_existing_open_target(target: &Path, fallback_dir: Option<&Path>) -> Option<OpenTarget> {
    if target.is_file() {
        return Some(OpenTarget::File(target.to_path_buf()));
    }
    if target.is_dir() {
        return Some(OpenTarget::Dir(target.to_path_buf()));
    }
    let mut ancestor = target.parent();
    while let Some(candidate) = ancestor {
        if candidate.as_os_str().is_empty() {
            break;
        }
        if candidate.is_dir() {
            return Some(OpenTarget::Dir(candidate.to_path_buf()));
        }
        ancestor = candidate.parent();
    }
    if let Some(fallback) = fallback_dir {
        if fallback.is_dir() {
            return Some(OpenTarget::Dir(fallback.to_path_buf()));
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn open_open_target_with_system(target: &OpenTarget) -> std::io::Result<()> {
    match target {
        OpenTarget::File(path) => std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .map(|_| ()),
        OpenTarget::Dir(path) => open_folder_with_system(path),
    }
}

#[cfg(not(target_os = "windows"))]
fn open_open_target_with_system(target: &OpenTarget) -> std::io::Result<()> {
    match target {
        OpenTarget::File(path) => open_folder_selecting_file_with_system(path),
        OpenTarget::Dir(path) => open_folder_with_system(path),
    }
}

/// Abre una carpeta o archivo existente en el Explorador de Windows, con
/// fallback seguro a la carpeta de descargas configurada si la ruta ya no existe.
#[tauri::command]
async fn open_folder(state: State<'_, AppState>, path: String) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("La ruta de la carpeta está vacía.".to_string());
    }
    let fallback = state.config.lock().await.download_dir.clone();
    let fallback_path = (!fallback.trim().is_empty()).then(|| PathBuf::from(fallback));
    let resolved = resolve_existing_open_target(Path::new(trimmed), fallback_path.as_deref())
        .ok_or_else(|| {
            "La carpeta ya no existe en el disco y no se encontró una carpeta disponible para abrir."
                .to_string()
        })?;
    let absolute = match resolved {
        OpenTarget::File(path) => OpenTarget::File(std::path::absolute(&path).unwrap_or(path)),
        OpenTarget::Dir(path) => OpenTarget::Dir(std::path::absolute(&path).unwrap_or(path)),
    };
    open_open_target_with_system(&absolute)
        .map_err(|error| format!("No se pudo abrir la carpeta en el Explorador: {error}"))
}

#[cfg(target_os = "windows")]
fn open_folder_with_system(folder: &Path) -> std::io::Result<()> {
    // explorer.exe devuelve códigos de salida distintos de 0 incluso cuando
    // abre la carpeta correctamente; basta con que el proceso se lance.
    std::process::Command::new("explorer.exe")
        .arg(folder)
        .spawn()
        .map(|_| ())
}

#[cfg(not(target_os = "windows"))]
fn open_folder_with_system(folder: &Path) -> std::io::Result<()> {
    let command = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(command)
        .arg(folder)
        .spawn()
        .map(|_| ())
}

/// Quita de la cola las tareas indicadas y, si se pide, sus archivos del disco.
#[tauri::command]
async fn remove_tasks(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
    delete_from_disk: bool,
) -> Result<usize, String> {
    let removed = state
        .queue
        .remove_tasks(&ids, delete_from_disk)
        .await
        .map_err(|error| {
            emit_log(
                &app,
                "error",
                format!("No se pudo guardar la cola: {error}"),
                None,
            );
            error
        })?;

    let snapshot = state.queue.snapshot().await;
    queue_queue_snapshot(&app, snapshot);
    if removed > 0 {
        let noun = if removed == 1 {
            "tarea eliminada"
        } else {
            "tareas eliminadas"
        };
        let suffix = if delete_from_disk {
            " (incluidos sus archivos del disco)"
        } else {
            ""
        };
        emit_log(
            &app,
            "info",
            format!("{removed} {noun} de la cola{suffix}."),
            None,
        );
    }
    Ok(removed)
}

/// Quita de la cola todas las tareas de un lote y cancela su descarga activa.
#[tauri::command]
async fn remove_group(
    app: AppHandle,
    state: State<'_, AppState>,
    group_id: String,
    delete_from_disk: bool,
) -> Result<(), String> {
    let group_id = group_id.trim();
    if group_id.is_empty() {
        return Err("El identificador del lote no es válido.".to_string());
    }

    let removed = state
        .queue
        .remove_group(group_id, delete_from_disk)
        .await
        .map_err(|error| {
            emit_log(
                &app,
                "error",
                format!("No se pudo guardar la cola: {error}"),
                None,
            );
            error
        })?;

    let snapshot = state.queue.snapshot().await;
    queue_queue_snapshot(&app, snapshot);
    if removed > 0 {
        let noun = if removed == 1 {
            "tarea eliminada"
        } else {
            "tareas eliminadas"
        };
        let suffix = if delete_from_disk {
            " (incluidos sus archivos del disco)"
        } else {
            ""
        };
        emit_log(
            &app,
            "info",
            format!("Lote quitado de la cola: {removed} {noun}{suffix}."),
            None,
        );
    }
    Ok(())
}

#[tauri::command]
fn cancel_resolve_job(state: State<'_, AppState>, job_id: String) -> Result<bool, String> {
    let job_id = job_id.trim();
    if job_id.is_empty() {
        return Err("El identificador de análisis no es válido.".to_string());
    }
    let found = if let Some(flag) = state
        .resolve_cancel
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(job_id)
    {
        flag.store(true, Ordering::Relaxed);
        true
    } else {
        false
    };
    Ok(found)
}

#[tauri::command]
async fn start_pixiv_login(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<PublicConfig, String> {
    if app.get_webview_window(PIXIV_LOGIN_LABEL).is_some() {
        return Err("Ya hay un inicio de sesión de Pixiv en curso.".to_string());
    }

    let (code_verifier, code_challenge) = generate_pkce_pair();
    let login_url = Url::parse(&build_login_url(&code_challenge))
        .map_err(|error| format!("No se pudo preparar la URL de inicio de sesión: {error}"))?;

    let (signal_tx, signal_rx) = oneshot::channel::<LoginSignal>();
    let signal_slot: LoginSignalSlot = Arc::new(StdMutex::new(Some(signal_tx)));

    // on_navigation intercepta la redirección pixiv://account/login, entrega el
    // code por el canal oneshot, cierra la ventana y bloquea la navegación.
    let nav_slot = Arc::clone(&signal_slot);
    let nav_app = app.clone();
    let login_window =
        WebviewWindowBuilder::new(&app, PIXIV_LOGIN_LABEL, WebviewUrl::External(login_url))
            .title("Iniciar sesión en Pixiv")
            .inner_size(480.0, 680.0)
            .min_inner_size(400.0, 560.0)
            .center()
            .resizable(true)
            .on_navigation(move |url| {
                if let Some(code) = extract_auth_code(url.as_str()) {
                    if let Some(sender) = take_login_signal(&nav_slot) {
                        let _ = sender.send(Ok(code));
                    }
                    if let Some(window) = nav_app.get_webview_window(PIXIV_LOGIN_LABEL) {
                        let _ = window.close();
                    }
                    false
                } else if url.scheme().eq_ignore_ascii_case("pixiv") {
                    // Callbacks pixiv:// distintos al de login nunca deben navegar.
                    false
                } else {
                    // HTTPS de proveedores OAuth legítimos; sin falsificar User-Agent.
                    is_allowed_pixiv_oauth_url(url)
                }
            })
            .on_new_window(|url, _features| {
                if is_allowed_pixiv_oauth_url(&url) {
                    NewWindowResponse::Allow
                } else {
                    NewWindowResponse::Deny
                }
            })
            .build()
            .map_err(|error| {
                format!("No se pudo abrir la ventana de inicio de sesión de Pixiv: {error}")
            })?;

    // Si el usuario cierra la ventana antes de completar el login, se cancela.
    let close_slot = Arc::clone(&signal_slot);
    login_window.on_window_event(move |event| {
        if matches!(
            event,
            WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed
        ) {
            if let Some(sender) = take_login_signal(&close_slot) {
                let _ = sender.send(Err("Inicio de sesión cancelado".to_string()));
            }
        }
    });

    let code = match signal_rx.await {
        Ok(Ok(code)) => code,
        Ok(Err(message)) => {
            close_login_window(&app);
            emit_log(&app, "info", "Inicio de sesión de Pixiv cancelado.", None);
            return Err(message);
        }
        Err(_) => {
            close_login_window(&app);
            emit_log(&app, "info", "Inicio de sesión de Pixiv cancelado.", None);
            return Err("Inicio de sesión cancelado".to_string());
        }
    };

    // La redirección ya solicitó cerrar la ventana; se asegura el cierre limpio.
    close_login_window(&app);

    let client = build_pixiv_oauth_client();
    let refresh_token = match exchange_code_for_refresh_token(&client, &code, &code_verifier).await
    {
        Ok(token) => token,
        Err(error) => {
            // El code es efímero, pero tampoco debe filtrarse en logs ni errores.
            let safe_error = redact_secret(&error, Some(code.as_str()));
            emit_log(
                &app,
                "error",
                format!("No se pudo completar el inicio de sesión de Pixiv: {safe_error}"),
                None,
            );
            return Err(safe_error);
        }
    };

    let mut config = state.config.lock().await;
    let mut updated = config.clone();
    updated.pixiv_refresh_token = refresh_token;
    state.config_store.save(&updated).map_err(|error| {
        let safe_error = redact_config_secrets(&error, &updated);
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la sesión de Pixiv: {safe_error}"),
            None,
        );
        safe_error
    })?;
    *config = updated;
    let public_config = public_config_for_state(&state, &config);
    drop(config);

    emit_log(
        &app,
        "info",
        "Inicio de sesión de Pixiv completado. Token guardado en el Administrador de Credenciales de Windows.",
        None,
    );
    Ok(public_config)
}

#[tauri::command]
async fn start_x_login(app: AppHandle, state: State<'_, AppState>) -> Result<PublicConfig, String> {
    if app.get_webview_window(X_LOGIN_LABEL).is_some() {
        return Err("Ya hay un inicio de sesión de X en curso.".to_string());
    }

    let login_url = Url::parse(X_LOGIN_URL)
        .map_err(|error| format!("No se pudo preparar la URL de inicio de sesión de X: {error}"))?;
    let x_data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("No se pudo obtener la carpeta de datos: {error}"))?
        .join("webview-x");
    std::fs::create_dir_all(&x_data_dir)
        .map_err(|error| format!("No se pudo preparar el perfil persistente de X: {error}"))?;

    let reached_home = Arc::new(AtomicBool::new(false));
    let home_flag = Arc::clone(&reached_home);

    // La ventana de login no está en capabilities: la página remota de X no
    // recibe permisos de Tauri. Solo se leen sus cookies desde el backend.
    // Se usa el User-Agent nativo de WebView2 (sin falsificarlo) para que las
    // cabeceras Sec-CH-UA sean coherentes y X no bloquee el inicio de sesión.
    // Los popups OAuth de Google/Apple se delegan a WebView2 con Allow para
    // conservar window.opener y el data_directory persistentes.
    let login_window =
        WebviewWindowBuilder::new(&app, X_LOGIN_LABEL, WebviewUrl::External(login_url))
            .title("Iniciar sesión en X")
            .inner_size(480.0, 700.0)
            .min_inner_size(400.0, 560.0)
            .center()
            .resizable(true)
            .data_directory(x_data_dir)
            .on_navigation(move |url| {
                if !is_allowed_login_url(url) {
                    return false;
                }
                if is_x_home_url(url) {
                    home_flag.store(true, Ordering::Relaxed);
                }
                true
            })
            .on_new_window(|url, _features| {
                if is_allowed_login_url(&url) {
                    NewWindowResponse::Allow
                } else {
                    NewWindowResponse::Deny
                }
            })
            .build()
            .map_err(|error| {
                format!("No se pudo abrir la ventana de inicio de sesión de X: {error}")
            })?;

    emit_log(
        &app,
        "info",
        "Ventana de inicio de sesión de X abierta.",
        None,
    );

    let session = loop {
        if app.get_webview_window(X_LOGIN_LABEL).is_none() {
            break None;
        }

        // En Windows la lectura de cookies debe hacerse fuera del hilo principal.
        let cookie_window = login_window.clone();
        if let Ok(Ok(cookies)) =
            tauri::async_runtime::spawn_blocking(move || cookie_window.cookies()).await
        {
            if let Some((auth_token, ct0)) = extract_x_session_cookies(&cookies) {
                break Some((auth_token, ct0));
            }
        }

        let poll_ms = if reached_home.load(Ordering::Relaxed) {
            350
        } else {
            700
        };
        tokio::time::sleep(Duration::from_millis(poll_ms)).await;
    };

    let Some((auth_token, ct0)) = session else {
        emit_log(&app, "info", "Inicio de sesión de X cancelado.", None);
        return Err("Inicio de sesión cancelado".to_string());
    };

    let mut config = state.config.lock().await;
    let mut updated = config.clone();
    updated.x_auth_token = Some(auth_token);
    updated.x_ct0 = Some(ct0);
    if let Err(error) = state.config_store.save(&updated) {
        let safe_error = redact_config_secrets(&error, &updated);
        close_x_login_window(&app);
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la sesión de X: {safe_error}"),
            None,
        );
        return Err(safe_error);
    }
    *config = updated;
    let public_config = public_config_for_state(&state, &config);
    drop(config);
    close_x_login_window(&app);

    emit_log(
        &app,
        "info",
        "Inicio de sesión de X completado. Sesión guardada en el Administrador de Credenciales de Windows.",
        None,
    );
    Ok(public_config)
}

async fn persist_x_session(
    app: &AppHandle,
    state: &State<'_, AppState>,
    session: XSession,
    success_message: &str,
) -> Result<PublicConfig, String> {
    let mut config = state.config.lock().await;
    let mut updated = config.clone();
    updated.x_auth_token = Some(session.auth_token);
    updated.x_ct0 = Some(session.ct0);

    if let Err(error) = state.config_store.save(&updated) {
        let safe_error = redact_config_secrets(&error, &updated);
        emit_log(
            app,
            "error",
            format!("No se pudo guardar la sesión de X: {safe_error}"),
            None,
        );
        return Err(safe_error);
    }
    *config = updated;
    let public_config = public_config_for_state(state, &config);
    drop(config);
    emit_log(app, "info", success_message, None);
    Ok(public_config)
}

#[tauri::command]
async fn save_x_session_manual(
    app: AppHandle,
    state: State<'_, AppState>,
    auth_token: String,
    ct0: String,
) -> Result<PublicConfig, String> {
    let session = normalize_manual_x_cookies(&auth_token, &ct0)?;
    persist_x_session(&app, &state, session, "Sesión de X guardada manualmente.").await
}

#[tauri::command]
async fn import_x_cookies_txt(
    app: AppHandle,
    state: State<'_, AppState>,
    content: String,
) -> Result<PublicConfig, String> {
    if content.len() > 2 * 1024 * 1024 {
        return Err("El archivo cookies.txt es demasiado grande.".to_string());
    }
    let session = parse_netscape_x_cookies(&content)?;
    persist_x_session(
        &app,
        &state,
        session,
        "Cookies de X importadas desde cookies.txt.",
    )
    .await
}

#[tauri::command]
async fn clear_x_session(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<PublicConfig, String> {
    let mut config = state.config.lock().await;
    let mut updated = config.clone();
    updated.x_auth_token = None;
    updated.x_ct0 = None;

    if let Err(error) = state.config_store.save(&updated) {
        let safe_error = redact_config_secrets(&error, &updated);
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar la configuración local: {safe_error}"),
            None,
        );
        return Err(safe_error);
    }
    *config = updated;
    let public_config = public_config_for_state(&state, &config);
    drop(config);
    emit_log(&app, "info", "Sesión de X olvidada.", None);
    Ok(public_config)
}

#[tauri::command]
async fn save_pixiv_token_manual(
    app: AppHandle,
    state: State<'_, AppState>,
    refresh_token: Option<String>,
    clear: Option<bool>,
) -> Result<PublicConfig, String> {
    let mut config = state.config.lock().await;
    let mut updated = config.clone();
    let clearing = clear == Some(true);
    if clearing {
        updated.pixiv_refresh_token.clear();
    } else if let Some(token) = refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        updated.pixiv_refresh_token = token.to_string();
    } else {
        return Err("Pega un refresh_token de Pixiv válido.".to_string());
    }
    state.config_store.save(&updated).map_err(|error| {
        let safe_error = redact_config_secrets(&error, &updated);
        emit_log(
            &app,
            "error",
            format!("No se pudo guardar el token de Pixiv: {safe_error}"),
            None,
        );
        safe_error
    })?;
    *config = updated.clone();
    let public_config = public_config_for_state(&state, &config);
    drop(config);
    emit_config_updated(&app, &updated);
    emit_log(
        &app,
        "info",
        if clearing {
            "Token de Pixiv olvidado."
        } else {
            "Token de Pixiv guardado manualmente."
        },
        None,
    );
    Ok(public_config)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn save_preferences(
    app: AppHandle,
    state: State<'_, AppState>,
    max_concurrent_downloads: Option<u8>,
    max_connections_per_download: Option<u8>,
    speed_limit_kbps: Option<u64>,
    organize_by_platform: Option<bool>,
    minimize_to_tray: Option<bool>,
    clipboard_monitor: Option<bool>,
    clipboard_auto_enqueue: Option<bool>,
    notifications_enabled: Option<bool>,
    auto_check_updates: Option<bool>,
    language: Option<String>,
    default_youtube_quality: Option<String>,
    audio_format: Option<String>,
    audio_quality: Option<String>,
    embed_metadata: Option<bool>,
    embed_thumbnail: Option<bool>,
    start_with_windows: Option<bool>,
    auto_extract: Option<bool>,
    delete_after_extract: Option<bool>,
    create_extract_subfolder: Option<bool>,
    max_extract_size_gb: Option<u16>,
) -> Result<PublicConfig, String> {
    let mut config = state.config.lock().await;
    let mut updated = config.clone();
    if let Some(value) = max_concurrent_downloads {
        updated.max_concurrent_downloads = validate_max_concurrent(value)?;
    }
    if let Some(value) = max_connections_per_download {
        updated.max_connections_per_download = validate_max_connections(value)?;
    }
    if let Some(value) = auto_extract {
        updated.auto_extract = value;
    }
    if let Some(value) = delete_after_extract {
        updated.delete_after_extract = value;
    }
    if let Some(value) = create_extract_subfolder {
        updated.create_extract_subfolder = value;
    }
    if let Some(value) = max_extract_size_gb {
        updated.max_extract_size_gb = validate_max_extract_size_gb(value)?;
    }
    if let Some(value) = speed_limit_kbps {
        validate_speed_limit_kbps(value)?;
        updated.speed_limit_kbps = (value > 0).then_some(value);
    }
    if let Some(value) = organize_by_platform {
        updated.organize_by_platform = value;
    }
    if let Some(value) = minimize_to_tray {
        updated.minimize_to_tray = value;
    }
    if let Some(value) = clipboard_monitor {
        updated.clipboard_monitor = value;
    }
    if let Some(value) = clipboard_auto_enqueue {
        updated.clipboard_auto_enqueue = value;
    }
    if let Some(value) = notifications_enabled {
        updated.notifications_enabled = value;
    }
    if let Some(value) = auto_check_updates {
        updated.auto_check_updates = value;
    }
    if let Some(value) = language {
        updated.language = validate_language_setting(&value)?;
    }
    if let Some(value) = default_youtube_quality {
        updated.default_youtube_quality = normalize_default_youtube_quality(&value);
    }
    if let Some(value) = audio_format {
        updated.audio_format = validate_audio_format(&value)?;
    }
    if let Some(value) = audio_quality {
        updated.audio_quality = validate_audio_quality(&value)?;
    }
    if let Some(value) = embed_metadata {
        updated.embed_metadata = value;
    }
    if let Some(value) = embed_thumbnail {
        updated.embed_thumbnail = value;
    }
    if let Some(value) = start_with_windows {
        apply_start_with_windows(value)?;
        updated.start_with_windows = value;
    }

    state
        .config_store
        .save_settings(&updated)
        .map_err(|error| {
            let safe_error = redact_config_secrets(&error, &updated);
            emit_log(
                &app,
                "error",
                format!("No se pudieron guardar las preferencias: {safe_error}"),
                None,
            );
            safe_error
        })?;
    *config = updated.clone();
    let public_config = public_config_for_state(&state, &config);
    drop(config);
    sync_runtime_preferences(&app, &state, &updated);
    emit_config_updated(&app, &updated);
    emit_log(&app, "info", "Preferencias guardadas.", None);
    Ok(public_config)
}

/// Aplica y persiste los límites rápidos de la barra de estado. Valida los
/// rangos en Rust y actualiza el motor en caliente.
#[tauri::command]
async fn update_runtime_limits(
    app: AppHandle,
    state: State<'_, AppState>,
    max_concurrent: u8,
    max_connections_per_download: u8,
    speed_limit_enabled: bool,
    speed_limit_kbps: u64,
) -> Result<PublicConfig, String> {
    let concurrency = validate_max_concurrent(max_concurrent)?;
    let connections = validate_max_connections(max_connections_per_download)?;
    validate_speed_limit_kbps(speed_limit_kbps)?;
    let speed_limit = if speed_limit_enabled && speed_limit_kbps > 0 {
        Some(speed_limit_kbps)
    } else {
        None
    };

    let mut config = state.config.lock().await;
    let mut updated = config.clone();
    updated.max_concurrent_downloads = concurrency;
    updated.max_connections_per_download = connections;
    updated.speed_limit_kbps = speed_limit;

    state
        .config_store
        .save_settings(&updated)
        .map_err(|error| {
            let safe_error = redact_config_secrets(&error, &updated);
            emit_log(
                &app,
                "error",
                format!("No se pudieron guardar los límites de ejecución: {safe_error}"),
                None,
            );
            safe_error
        })?;
    *config = updated.clone();
    let public_config = public_config_for_state(&state, &config);
    drop(config);
    sync_runtime_preferences(&app, &state, &updated);
    emit_config_updated(&app, &updated);
    emit_log(&app, "info", "Límites de ejecución actualizados.", None);
    Ok(public_config)
}

fn emit_extraction_status(
    app: &AppHandle,
    task_id: &str,
    file_name: &str,
    status: ExtractionStatus,
) {
    let _ = app.emit(
        EVENT_EXTRACTION_PROGRESS,
        ExtractionProgressEvent {
            task_id: task_id.to_string(),
            file_name: file_name.to_string(),
            status,
        },
    );
}

fn same_archive_path(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .replace('\\', "/")
        .eq_ignore_ascii_case(&right.to_string_lossy().replace('\\', "/"))
}

/// Registra de forma no bloqueante los metadatos de una descarga completada.
pub(crate) async fn record_library_metadata_for_completed_task(
    app: &AppHandle,
    task: &DownloadTask,
) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let download_dir = state.config.lock().await.download_dir.clone();
    let completed = task.clone();
    let result = tokio::task::spawn_blocking(move || {
        LibraryMetaStore::default_store().record_completed_tasks(&download_dir, &[completed])
    })
    .await;
    if let Ok(Err(error)) = result {
        emit_log(
            app,
            "warn",
            format!("No se pudo guardar library_meta.json: {error}"),
            None,
        );
    }
}

/// Programa la extracción automática en segundo plano cuando una descarga termina.
pub(crate) async fn on_download_completed_for_extraction(app: &AppHandle, task: &DownloadTask) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let (auto_extract, options) = {
        let config = state.config.lock().await;
        (config.auto_extract, ExtractOptions::from_config(&config))
    };
    if !auto_extract {
        return;
    }
    let completed_path = PathBuf::from(&task.dest_path);
    let queue_snapshot = state.queue.snapshot().await;
    let Some(set) = detect_archive_set_in_queue(&completed_path, &queue_snapshot) else {
        return;
    };
    if !set
        .volumes
        .iter()
        .any(|volume| same_archive_path(volume, &completed_path))
    {
        return;
    }
    let key = archive_set_key(&set);
    let deduper = Arc::clone(&state.extraction_deduper);
    if !deduper.try_begin_auto(&key) {
        return;
    }
    let passwords = state.config_store.archive_passwords().unwrap_or_default();
    let app_handle = app.clone();
    let task_id = task.id.clone();
    let file_name = task.file_name.clone();
    tokio::spawn(async move {
        let progress_app = app_handle.clone();
        let progress_task = task_id.clone();
        let progress_file = file_name.clone();
        let result = tokio::task::spawn_blocking(move || {
            let progress = move |percent: u8| {
                emit_extraction_status(
                    &progress_app,
                    &progress_task,
                    &progress_file,
                    ExtractionStatus::Extracting { percent },
                );
            };
            extract_archive_set(&set, &options, &passwords, Some(&progress))
        })
        .await;
        match result {
            Ok(Ok(ExtractionResult::Extracted { output_dir, .. })) => {
                deduper.finish_auto(&key, true, false);
                emit_extraction_status(
                    &app_handle,
                    &task_id,
                    &file_name,
                    ExtractionStatus::Extracted {
                        output_dir: output_dir.to_string_lossy().into_owned(),
                    },
                );
                emit_log(
                    &app_handle,
                    "info",
                    format!("Archivo extraído: {file_name}"),
                    Some(&task_id),
                );
            }
            Ok(Ok(ExtractionResult::NeedsPassword)) => {
                deduper.finish_auto(&key, false, true);
                emit_extraction_status(
                    &app_handle,
                    &task_id,
                    &file_name,
                    ExtractionStatus::NeedsPassword,
                );
                emit_log(
                    &app_handle,
                    "warn",
                    format!("El archivo requiere contraseña para extraerse: {file_name}"),
                    Some(&task_id),
                );
            }
            Ok(Err(message)) => {
                deduper.finish_auto(&key, false, false);
                emit_extraction_status(
                    &app_handle,
                    &task_id,
                    &file_name,
                    ExtractionStatus::Error {
                        message: message.clone(),
                    },
                );
                emit_log(
                    &app_handle,
                    "error",
                    format!("No se pudo extraer {file_name}: {message}"),
                    Some(&task_id),
                );
            }
            Err(join_error) => {
                deduper.finish_auto(&key, false, false);
                let message = format!("La extracción terminó de forma inesperada: {join_error}");
                emit_extraction_status(
                    &app_handle,
                    &task_id,
                    &file_name,
                    ExtractionStatus::Error {
                        message: message.clone(),
                    },
                );
                emit_log(
                    &app_handle,
                    "error",
                    format!("No se pudo extraer {file_name}: {message}"),
                    Some(&task_id),
                );
            }
        }
    });
}

async fn run_extraction_for_task(
    app: &AppHandle,
    state: &AppState,
    task_id: &str,
    explicit_password: Option<String>,
) -> Result<ExtractionStatus, String> {
    let task_id = task_id.trim();
    if task_id.is_empty() {
        return Err("El identificador de tarea no es válido.".to_string());
    }
    let snapshot = state.queue.snapshot().await;
    let Some(task) = snapshot.into_iter().find(|task| task.id == task_id) else {
        return Err("No se encontró la tarea solicitada.".to_string());
    };
    let path = PathBuf::from(&task.dest_path);
    let Some(set) = detect_archive_set(&path) else {
        let message =
            "No se reconoce un archivo comprimido completo para extraer en esta tarea.".to_string();
        emit_extraction_status(
            app,
            &task.id,
            &task.file_name,
            ExtractionStatus::Error {
                message: message.clone(),
            },
        );
        return Err(message);
    };
    if !set
        .volumes
        .iter()
        .any(|volume| same_archive_path(volume, &path))
    {
        let message =
            "La tarea no corresponde a un volumen de este archivo comprimido.".to_string();
        emit_extraction_status(
            app,
            &task.id,
            &task.file_name,
            ExtractionStatus::Error {
                message: message.clone(),
            },
        );
        return Err(message);
    }
    let options = {
        let config = state.config.lock().await;
        ExtractOptions::from_config(&config)
    };
    let mut candidates = Vec::new();
    if let Some(password) = explicit_password.filter(|value| !value.is_empty()) {
        candidates.push(password);
    }
    if let Ok(stored) = state.config_store.archive_passwords() {
        candidates.extend(stored);
    }
    let key = archive_set_key(&set);
    if !state.extraction_deduper.try_begin_manual(&key) {
        return Err("Ya hay una extracción en curso para este archivo.".to_string());
    }
    let deduper = Arc::clone(&state.extraction_deduper);
    let task_id_owned = task.id.clone();
    let file_name = task.file_name.clone();
    let app_handle = app.clone();
    emit_extraction_status(
        app,
        &task.id,
        &file_name,
        ExtractionStatus::Extracting { percent: 0 },
    );
    let progress_app = app_handle.clone();
    let progress_task = task_id_owned.clone();
    let progress_file = file_name.clone();
    let result = tokio::task::spawn_blocking(move || {
        let progress = move |percent: u8| {
            emit_extraction_status(
                &progress_app,
                &progress_task,
                &progress_file,
                ExtractionStatus::Extracting { percent },
            );
        };
        extract_archive_set(&set, &options, &candidates, Some(&progress))
    })
    .await;
    match result {
        Ok(Ok(ExtractionResult::Extracted { output_dir, .. })) => {
            deduper.finish_manual(&key, true, false);
            let status = ExtractionStatus::Extracted {
                output_dir: output_dir.to_string_lossy().into_owned(),
            };
            emit_extraction_status(&app_handle, &task_id_owned, &file_name, status.clone());
            emit_log(
                &app_handle,
                "info",
                format!("Archivo extraído: {file_name}"),
                Some(&task_id_owned),
            );
            Ok(status)
        }
        Ok(Ok(ExtractionResult::NeedsPassword)) => {
            deduper.finish_manual(&key, false, true);
            let status = ExtractionStatus::NeedsPassword;
            emit_extraction_status(&app_handle, &task_id_owned, &file_name, status.clone());
            emit_log(
                &app_handle,
                "warn",
                format!("El archivo requiere contraseña para extraerse: {file_name}"),
                Some(&task_id_owned),
            );
            Ok(status)
        }
        Ok(Err(message)) => {
            deduper.finish_manual(&key, false, false);
            emit_extraction_status(
                &app_handle,
                &task_id_owned,
                &file_name,
                ExtractionStatus::Error {
                    message: message.clone(),
                },
            );
            emit_log(
                &app_handle,
                "error",
                format!("No se pudo extraer {file_name}: {message}"),
                Some(&task_id_owned),
            );
            Err(message)
        }
        Err(join_error) => {
            deduper.finish_manual(&key, false, false);
            let message = format!("La extracción terminó de forma inesperada: {join_error}");
            emit_extraction_status(
                &app_handle,
                &task_id_owned,
                &file_name,
                ExtractionStatus::Error {
                    message: message.clone(),
                },
            );
            emit_log(
                &app_handle,
                "error",
                format!("No se pudo extraer {file_name}: {message}"),
                Some(&task_id_owned),
            );
            Err(message)
        }
    }
}

#[tauri::command]
async fn extract_archive_now(
    app: AppHandle,
    state: State<'_, AppState>,
    task_id: String,
    password: Option<String>,
) -> Result<ExtractionStatus, String> {
    run_extraction_for_task(&app, &state, &task_id, password).await
}

#[tauri::command]
async fn retry_extract_with_password(
    app: AppHandle,
    state: State<'_, AppState>,
    task_id: String,
    password: String,
) -> Result<ExtractionStatus, String> {
    if password.is_empty() {
        return Err("Ingresa una contraseña para reintentar la extracción.".to_string());
    }
    run_extraction_for_task(&app, &state, &task_id, Some(password)).await
}

async fn refresh_archive_passwords_config(
    app: &AppHandle,
    state: &AppState,
    log_message: &str,
) -> Result<PublicConfig, String> {
    let config = state.config.lock().await;
    let updated = config.clone();
    let public_config = public_config_for_state(state, &config);
    drop(config);
    emit_config_updated(app, &updated);
    emit_log(app, "info", log_message, None);
    Ok(public_config)
}

#[tauri::command]
async fn set_archive_passwords(
    app: AppHandle,
    state: State<'_, AppState>,
    passwords: Vec<String>,
) -> Result<PublicConfig, String> {
    if let Err(error) = state.config_store.set_archive_passwords(&passwords) {
        emit_log(
            &app,
            "error",
            "No se pudieron guardar las contraseñas de archivos.",
            None,
        );
        return Err(error);
    }
    refresh_archive_passwords_config(&app, &state, "Contraseñas frecuentes actualizadas.").await
}

#[tauri::command]
async fn add_archive_password(
    app: AppHandle,
    state: State<'_, AppState>,
    password: String,
) -> Result<PublicConfig, String> {
    if password.is_empty() {
        return Err("La contraseña no puede estar vacía.".to_string());
    }
    let mut passwords = match state.config_store.archive_passwords() {
        Ok(passwords) => passwords,
        Err(error) => {
            emit_log(
                &app,
                "error",
                "No se pudieron leer las contraseñas de archivos.",
                None,
            );
            return Err(error);
        }
    };
    passwords.push(password);
    if let Err(error) = state.config_store.set_archive_passwords(&passwords) {
        emit_log(
            &app,
            "error",
            "No se pudo guardar la contraseña de archivo.",
            None,
        );
        return Err(error);
    }
    refresh_archive_passwords_config(&app, &state, "Contraseña frecuente añadida.").await
}

#[tauri::command]
async fn clear_archive_passwords(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<PublicConfig, String> {
    if let Err(error) = state.config_store.clear_archive_passwords() {
        emit_log(
            &app,
            "error",
            "No se pudieron limpiar las contraseñas de archivos.",
            None,
        );
        return Err(error);
    }
    refresh_archive_passwords_config(&app, &state, "Contraseñas frecuentes eliminadas.").await
}

#[tauri::command]
async fn set_youtube_cookies_browser(
    app: AppHandle,
    state: State<'_, AppState>,
    browser: Option<String>,
) -> Result<PublicConfig, String> {
    let normalized = normalize_cookie_browser(browser.as_deref())?;
    let mut config = state.config.lock().await;
    let mut updated = config.clone();
    updated.youtube_cookies_browser = normalized;
    state
        .config_store
        .save_settings(&updated)
        .map_err(|error| {
            let safe_error = redact_config_secrets(&error, &updated);
            emit_log(
                &app,
                "error",
                format!("No se pudo guardar el navegador de cookies de YouTube: {safe_error}"),
                None,
            );
            safe_error
        })?;
    *config = updated.clone();
    let public_config = public_config_for_state(&state, &config);
    drop(config);
    emit_config_updated(&app, &updated);
    let browser_label = updated
        .youtube_cookies_browser
        .clone()
        .unwrap_or_else(|| "Ninguno".to_string());
    emit_log(
        &app,
        "info",
        format!("Navegador de cookies para YouTube: {browser_label}."),
        None,
    );
    Ok(public_config)
}

#[tauri::command]
async fn update_yt_dlp(app: AppHandle) -> Result<String, String> {
    match update_yt_dlp_binary(&app).await {
        Ok(version) => Ok(version),
        Err(error) => {
            emit_log(
                &app,
                "error",
                format!("No se pudo actualizar yt-dlp: {error}"),
                None,
            );
            Err(error)
        }
    }
}

#[tauri::command]
async fn search_media(
    app: AppHandle,
    state: State<'_, AppState>,
    source: String,
    query: String,
    limit: Option<u8>,
) -> Result<Vec<SearchResultItem>, String> {
    crate::providers::ytdlp::build_search_args(&source, &query, limit)?;
    let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
    {
        let mut guard = state
            .search_cancel
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(cancel_tx);
    }
    crate::providers::ytdlp::search_media_with_timeout(
        &app,
        &source,
        &query,
        limit,
        crate::providers::ytdlp::SEARCH_TIMEOUT,
        Some(cancel_rx),
    )
    .await
}

#[tauri::command]
fn validate_audio_config(audio_format: String, audio_quality: String) -> Result<(), String> {
    validate_audio_format(&audio_format)?;
    validate_audio_quality(&audio_quality)?;
    Ok(())
}

#[tauri::command]
async fn get_ffmpeg_status(app: AppHandle) -> Result<Option<String>, String> {
    crate::ffmpeg::ffmpeg_version(&app).await
}

#[tauri::command]
async fn get_thumbnail_data(url: String) -> Result<Option<String>, String> {
    let cache = ThumbnailCache::default_cache();
    Ok(cache.get_or_fetch_data_uri(url.trim()).await)
}

#[tauri::command]
async fn get_local_task_thumbnail(
    state: State<'_, AppState>,
    task_id: String,
) -> Result<Option<String>, String> {
    let id = task_id.trim();
    if id.is_empty() {
        return Ok(None);
    }
    let download_dir = state.config.lock().await.download_dir.clone();
    let Some(task) = state.queue.get_task(id).await else {
        return Ok(None);
    };
    let Ok(validated) = validate_local_image_task(&task, &download_dir) else {
        return Ok(None);
    };
    let cache = ThumbnailCache::default_cache();
    let result =
        tokio::task::spawn_blocking(move || cache.get_or_generate_local_data_uri(&validated))
            .await
            .ok()
            .flatten();
    Ok(result)
}

#[tauri::command]
async fn clear_thumbnail_cache() -> Result<usize, String> {
    let cache = ThumbnailCache::default_cache();
    cache.clear()
}

#[tauri::command]
async fn get_yt_dlp_version(app: AppHandle) -> Result<Option<String>, String> {
    youtube_yt_dlp_version(&app).await
}

#[tauri::command]
async fn open_pixiv_login_in_browser(app: AppHandle) -> Result<(), String> {
    let (_code_verifier, code_challenge) = generate_pkce_pair();
    let login_url = build_login_url(&code_challenge);
    open_external_url(&login_url)?;
    emit_log(
        &app,
        "info",
        "Inicio de sesión de Pixiv abierto en el navegador predeterminado.",
        None,
    );
    Ok(())
}

struct UpdateMetadataInfo {
    version: String,
    pub_date: Option<String>,
    channel: String,
    notes: Option<String>,
    size_bytes: Option<u64>,
    signature_verified: bool,
    release_url: String,
}

fn update_size_from_metadata(update: &tauri_plugin_updater::Update) -> Option<u64> {
    update
        .raw_json
        .get("size")
        .and_then(serde_json::Value::as_u64)
        .or_else(|| {
            update
                .raw_json
                .pointer("/platforms/windows-x86_64/size")
                .and_then(serde_json::Value::as_u64)
        })
}

async fn probe_update_asset_size(update: &tauri_plugin_updater::Update) -> Option<u64> {
    if let Some(size) = update_size_from_metadata(update) {
        return Some(size);
    }
    let url = &update.download_url;
    if url.scheme() != "https" {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let allowed_host = host == "github.com"
        || host.ends_with(".github.com")
        || host == "objects.githubusercontent.com"
        || host.ends_with(".githubusercontent.com");
    if !allowed_host {
        return None;
    }
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .timeout(UPDATE_SIZE_PROBE_TIMEOUT)
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()
        .ok()?;
    let response =
        tokio::time::timeout(UPDATE_SIZE_PROBE_TIMEOUT, client.head(url.as_str()).send())
            .await
            .ok()?
            .ok()?;
    if !response.status().is_success() {
        return None;
    }
    response
        .headers()
        .get("content-length")?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|size| *size > 0)
}

async fn build_update_metadata(
    update: &tauri_plugin_updater::Update,
    probe_size: bool,
) -> Result<UpdateMetadataInfo, String> {
    let version = sanitize_update_version(&update.version).ok_or_else(|| {
        format!(
            "El actualizador devolvió una versión no válida: {}",
            update.version
        )
    })?;
    let raw_date = update
        .raw_json
        .get("pub_date")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .or_else(|| update.date.map(|date| date.date().to_string()));
    let pub_date = normalize_update_pub_date(raw_date.as_deref());
    let channel = infer_update_channel(&version);
    let notes = update.body.clone().filter(|body| !body.trim().is_empty());
    let size_bytes = if probe_size {
        probe_update_asset_size(update).await
    } else {
        update_size_from_metadata(update)
    };
    Ok(UpdateMetadataInfo {
        release_url: build_update_release_url(&version),
        version,
        pub_date,
        channel,
        notes,
        size_bytes,
        signature_verified: true,
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateInfo {
    current_version: String,
    latest_version: String,
    version: String,
    update_available: bool,
    release_url: String,
    release_name: Option<String>,
    pub_date: Option<String>,
    channel: String,
    notes: Option<String>,
    size_bytes: Option<u64>,
    signature_verified: bool,
}

#[tauri::command]
async fn set_update_channel(
    app: AppHandle,
    state: State<'_, AppState>,
    channel: String,
) -> Result<PublicConfig, String> {
    let normalized = validate_update_channel(&channel)?;
    let mut config = state.config.lock().await;
    let mut updated = config.clone();
    updated.update_channel = normalized.clone();
    state
        .config_store
        .save_settings(&updated)
        .map_err(|error| {
            let safe_error = redact_config_secrets(&error, &updated);
            emit_log(
                &app,
                "error",
                format!("No se pudo guardar el canal de actualizaciones: {safe_error}"),
                None,
            );
            safe_error
        })?;
    *config = updated.clone();
    let public_config = public_config_for_state(&state, &config);
    drop(config);
    emit_config_updated(&app, &updated);
    emit_log(
        &app,
        "info",
        format!("Canal de actualizaciones cambiado a {normalized}."),
        None,
    );
    Ok(public_config)
}

#[tauri::command]
async fn check_for_updates(
    app: AppHandle,
    dismissed_version: Option<String>,
) -> Result<UpdateInfo, String> {
    let channel = active_update_channel(&app).await;
    let updater = updater_for_channel(&app, &channel)?;
    let update = updater
        .check()
        .await
        .map_err(|error| format!("No se pudo consultar la actualización en vivo: {error}"))?;
    let Some(update) = update else {
        return Ok(UpdateInfo {
            current_version: APP_VERSION.to_string(),
            latest_version: APP_VERSION.to_string(),
            version: APP_VERSION.to_string(),
            update_available: false,
            release_url: GITHUB_RELEASES_URL.to_string(),
            release_name: None,
            pub_date: None,
            channel: infer_update_channel(APP_VERSION),
            notes: None,
            size_bytes: None,
            signature_verified: false,
        });
    };
    let metadata = build_update_metadata(&update, false).await?;
    let latest_version = metadata.version.clone();
    if parse_semver_parts(&latest_version).is_none() {
        return Err(format!(
            "El actualizador devolvió una versión no válida: {}",
            update.version
        ));
    }
    let release_url = metadata.release_url.clone();
    let release_name = Some(format!("MediaGlass v{latest_version}"));
    let update_available = is_update_available(&update.current_version, &latest_version);

    let window_visible = app
        .get_webview_window("main")
        .is_some_and(|window| window.is_visible().unwrap_or(false));
    let notifications_enabled = app
        .try_state::<AppState>()
        .is_some_and(|state| state.notifications_enabled.load(Ordering::Relaxed));
    if should_notify_update(
        update_available,
        &latest_version,
        dismissed_version.as_deref(),
        notifications_enabled,
        window_visible,
    ) {
        show_native_notification(
            &app,
            "MediaGlass",
            &format!("MediaGlass v{latest_version} disponible"),
        );
    }

    emit_log(
        &app,
        "info",
        format!("Comprobación de actualizaciones ({channel}): última versión v{latest_version}."),
        None,
    );
    Ok(UpdateInfo {
        current_version: update.current_version,
        latest_version,
        version: metadata.version,
        update_available,
        release_url,
        release_name,
        pub_date: metadata.pub_date,
        channel: metadata.channel,
        notes: metadata.notes,
        size_bytes: metadata.size_bytes,
        signature_verified: metadata.signature_verified,
    })
}

/// Detecta si la app corre como portable (sin desinstalador NSIS junto al .exe).
fn detect_portable_mode_for(exe_path: &Path) -> bool {
    !exe_path
        .parent()
        .map(|dir| dir.join("uninstall.exe").is_file())
        .unwrap_or(false)
}

fn detect_portable_mode() -> bool {
    std::env::current_exe()
        .map(|exe| detect_portable_mode_for(&exe))
        .unwrap_or(true)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LiveUpdateInfo {
    available: bool,
    current_version: String,
    latest_version: Option<String>,
    version: String,
    pub_date: Option<String>,
    channel: String,
    notes: Option<String>,
    size_bytes: Option<u64>,
    signature_verified: bool,
    portable: bool,
    can_install: bool,
    release_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateProgressEvent {
    stage: String,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    percent: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
struct AppUpdateProgressEvent {
    phase: String,
    downloaded: u64,
    total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

fn emit_update_progress(
    app: &AppHandle,
    phase: &str,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    message: Option<&str>,
) {
    let percent = total_bytes
        .filter(|total| *total > 0)
        .map(|total| ((downloaded_bytes as f64 / total as f64) * 100.0).clamp(0.0, 100.0));
    let _ = app.emit(
        APP_UPDATE_PROGRESS_EVENT,
        AppUpdateProgressEvent {
            phase: phase.to_string(),
            downloaded: downloaded_bytes,
            total: total_bytes,
            message: message.map(str::to_string),
        },
    );
    let _ = app.emit(
        "update-progress",
        UpdateProgressEvent {
            stage: phase.to_string(),
            downloaded_bytes,
            total_bytes,
            percent,
        },
    );
}

/// Consulta el manifiesto latest.json firmado mediante tauri-plugin-updater.
#[tauri::command]
async fn check_live_update(app: AppHandle) -> Result<LiveUpdateInfo, String> {
    let portable = detect_portable_mode();
    let channel = active_update_channel(&app).await;
    let updater = updater_for_channel(&app, &channel)?;
    let update = updater
        .check()
        .await
        .map_err(|error| format!("No se pudo consultar la actualización en vivo: {error}"))?;
    match update {
        Some(update) => {
            let metadata = build_update_metadata(&update, true).await?;
            let latest = metadata.version.clone();
            Ok(LiveUpdateInfo {
                available: true,
                current_version: update.current_version,
                latest_version: Some(latest.clone()),
                version: latest,
                pub_date: metadata.pub_date,
                channel: metadata.channel,
                notes: metadata.notes,
                size_bytes: metadata.size_bytes,
                signature_verified: metadata.signature_verified,
                portable,
                can_install: !portable,
                release_url: Some(metadata.release_url),
            })
        }
        None => Ok(LiveUpdateInfo {
            available: false,
            current_version: APP_VERSION.to_string(),
            latest_version: None,
            version: APP_VERSION.to_string(),
            pub_date: None,
            channel: infer_update_channel(APP_VERSION),
            notes: None,
            size_bytes: None,
            signature_verified: false,
            portable,
            can_install: false,
            release_url: None,
        }),
    }
}

/// Descarga, verifica la firma e instala la actualización; emite update-progress.
#[tauri::command]
async fn install_live_update(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if detect_portable_mode() {
        return Err(
            "La versión portable no admite instalación automática. Descarga el instalador desde GitHub Releases."
                .to_string(),
        );
    }
    if state.update_installing.swap(true, Ordering::SeqCst) {
        return Err("Ya hay una actualización instalándose.".to_string());
    }

    let result: Result<(), String> = async {
        let channel = active_update_channel(&app).await;
        let updater = updater_for_channel(&app, &channel)?;
        let Some(update) = updater
            .check()
            .await
            .map_err(|error| format!("No se pudo consultar la actualización en vivo: {error}"))?
        else {
            return Err("No hay actualizaciones disponibles para instalar.".to_string());
        };

        let downloaded = Arc::new(AtomicU64::new(0));
        let total = Arc::new(AtomicU64::new(0));
        let progress_app = app.clone();
        let chunk_downloaded = Arc::clone(&downloaded);
        let chunk_total = Arc::clone(&total);
        let finish_app = app.clone();
        let finish_downloaded = Arc::clone(&downloaded);
        let finish_total = Arc::clone(&total);

        emit_update_progress(&app, "downloading", 0, None, None);
        update
            .download_and_install(
                move |chunk_length, content_length| {
                    let received = chunk_length as u64;
                    let downloaded_now =
                        chunk_downloaded.fetch_add(received, Ordering::Relaxed) + received;
                    if let Some(value) = content_length {
                        chunk_total.store(value, Ordering::Relaxed);
                    }
                    let known_total = chunk_total.load(Ordering::Relaxed);
                    emit_update_progress(
                        &progress_app,
                        "downloading",
                        downloaded_now,
                        (known_total > 0).then_some(known_total),
                        None,
                    );
                },
                move || {
                    let known_total = finish_total.load(Ordering::Relaxed);
                    emit_update_progress(
                        &finish_app,
                        "verifying",
                        finish_downloaded.load(Ordering::Relaxed),
                        (known_total > 0).then_some(known_total),
                        None,
                    );
                },
            )
            .await
            .map_err(|error| {
                format!("No se pudo descargar e instalar la actualización: {error}")
            })?;

        let final_total = total.load(Ordering::Relaxed);
        emit_update_progress(
            &app,
            "installing",
            downloaded.load(Ordering::Relaxed),
            (final_total > 0).then_some(final_total),
            None,
        );
        app.restart();
    }
    .await;

    if let Err(error) = result.as_ref() {
        state.update_installing.store(false, Ordering::SeqCst);
        emit_update_progress(&app, "error", 0, None, Some(error.as_str()));
    }
    result
}

fn is_allowed_kofi_url(url: &str) -> bool {
    url == KOFI_URL
}

/// Abre la página oficial de apoyo voluntario (URL fija, nunca arbitraria).
#[tauri::command]
async fn open_kofi_page(app: AppHandle) -> Result<(), String> {
    if !is_allowed_kofi_url(KOFI_URL) {
        return Err("El enlace de apoyo no es válido.".to_string());
    }
    open_external_url(KOFI_URL)?;
    emit_log(
        &app,
        "info",
        "Página de apoyo de Ko-fi abierta en el navegador.",
        None,
    );
    Ok(())
}

#[tauri::command]
async fn open_external_link(app: AppHandle, url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if !is_allowed_external_url(trimmed) {
        return Err("Enlace externo no permitido.".to_string());
    }
    open_external_url(trimmed)?;
    emit_log(
        &app,
        "info",
        "Enlace abierto en el navegador predeterminado.",
        None,
    );
    Ok(())
}

#[tauri::command]
async fn quit_app(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    state.exit_requested.store(true, Ordering::Relaxed);
    emit_log(&app, "info", "MediaGlass cerrado desde Acerca de.", None);
    if let Err(error) = state.queue.flush().await {
        emit_log(
            &app,
            "warn",
            format!("No se pudo compactar la cola antes de salir: {error}"),
            None,
        );
    }
    exit_application_cleanly(&app);
    Ok(())
}

#[tauri::command]
async fn copy_diagnostic_info(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let config_snapshot = state.config.lock().await.clone();
    let total_tasks = state.queue.metrics_snapshot().await.total_count;
    let yt_dlp_version = youtube_yt_dlp_version(&app).await.ok().flatten();
    let text = build_diagnostics_text(&config_snapshot, yt_dlp_version.as_deref(), total_tasks);
    let clipboard_text = text.clone();
    tauri::async_runtime::spawn_blocking(move || {
        arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(clipboard_text))
    })
    .await
    .map_err(|error| format!("No se pudo copiar la información de diagnóstico: {error}"))?
    .map_err(|error| format!("No se pudo copiar la información de diagnóstico: {error}"))?;
    emit_log(
        &app,
        "info",
        "Información de diagnóstico copiada al portapapeles.",
        None,
    );
    Ok(text)
}

#[tauri::command]
async fn get_playable_media(
    app: AppHandle,
    state: State<'_, AppState>,
    task_id: String,
) -> Result<PlayableMediaInfo, String> {
    let task_id = task_id.trim();
    if task_id.is_empty() {
        return Err("La tarea multimedia no es válida.".to_string());
    }
    let task = state
        .queue
        .get_task(task_id)
        .await
        .ok_or_else(|| "La tarea multimedia no existe en la cola.".to_string())?;
    let download_dir = state.config.lock().await.download_dir.clone();
    let validated = validate_playable_media_task(&task, &download_dir)?;

    app.asset_protocol_scope()
        .allow_file(&validated.path)
        .map_err(|error| {
            format!("No se pudo habilitar el acceso seguro al archivo multimedia: {error}")
        })?;
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "La ventana principal no está disponible.".to_string())?;
    let url = window
        .convert_file_src(&validated.path, None)
        .map_err(|error| format!("No se pudo preparar el recurso multimedia: {error}"))?;

    let file_name = validated
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| task.file_name.clone());
    let title = if task.title.trim().is_empty() {
        file_name.clone()
    } else {
        task.title.trim().to_string()
    };
    Ok(PlayableMediaInfo {
        task_id: task.id.clone(),
        title,
        file_name,
        media_kind: validated.media_kind.to_string(),
        mime: validated.mime.to_string(),
        size_bytes: validated.size_bytes,
        url,
    })
}

#[tauri::command]
async fn scan_library_folder(state: State<'_, AppState>) -> Result<Vec<LibraryItem>, String> {
    let download_dir = state.config.lock().await.download_dir.clone();
    tokio::task::spawn_blocking(move || {
        let meta = LibraryMetaStore::default_store().load();
        scan_download_dir_with_meta(&download_dir, &meta)
    })
    .await
    .map_err(|error| format!("No se pudo escanear la carpeta de descargas: {error}"))?
}

#[tauri::command]
async fn get_library_item_thumbnail(
    state: State<'_, AppState>,
    relative_path: String,
) -> Result<Option<String>, String> {
    let download_dir = state.config.lock().await.download_dir.clone();
    let Ok(path) = resolve_library_file(&download_dir, &relative_path) else {
        return Ok(None);
    };
    let key_hint = format!("library:{}", relative_path.trim().replace('\\', "/"));
    let Ok(validated) = validate_local_image_path(&path, &download_dir, &key_hint) else {
        return Ok(None);
    };
    let cache = ThumbnailCache::default_cache();
    let result =
        tokio::task::spawn_blocking(move || cache.get_or_generate_local_data_uri(&validated))
            .await
            .ok()
            .flatten();
    Ok(result)
}

#[tauri::command]
async fn read_library_media_preview(
    app: AppHandle,
    state: State<'_, AppState>,
    relative_path: String,
) -> Result<PlayableMediaInfo, String> {
    let download_dir = state.config.lock().await.download_dir.clone();
    let path = resolve_library_file(&download_dir, &relative_path)?;
    let (media_type, mime) =
        media_info_for_path(&path).ok_or_else(|| "Formato multimedia no permitido.".to_string())?;
    app.asset_protocol_scope()
        .allow_file(&path)
        .map_err(|error| {
            format!("No se pudo habilitar el acceso seguro al archivo multimedia: {error}")
        })?;
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "La ventana principal no está disponible.".to_string())?;
    let url = window
        .convert_file_src(&path, None)
        .map_err(|error| format!("No se pudo preparar el recurso multimedia: {error}"))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .unwrap_or_default();
    let title = path
        .file_stem()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(file_name.as_str())
        .to_string();
    let normalized_relative = relative_path.trim().replace('\\', "/");
    let size_bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    Ok(PlayableMediaInfo {
        task_id: format!("library:{normalized_relative}"),
        title,
        file_name,
        media_kind: media_type.as_str().to_string(),
        mime: mime.to_string(),
        size_bytes,
        url,
    })
}

#[tauri::command]
async fn open_library_item_folder(
    state: State<'_, AppState>,
    relative_path: String,
) -> Result<(), String> {
    let download_dir = state.config.lock().await.download_dir.clone();
    let path = resolve_library_file(&download_dir, &relative_path)?;
    let parent = path
        .parent()
        .ok_or_else(|| "No se pudo localizar la carpeta del archivo.".to_string())?;
    let resolved = resolve_existing_open_target(parent, Some(Path::new(&download_dir)))
        .ok_or_else(|| {
            "La carpeta del archivo ya no existe en el disco y no hay una carpeta disponible para abrir."
                .to_string()
        })?;
    open_open_target_with_system(&resolved)
        .map_err(|error| format!("No se pudo abrir la carpeta: {error}"))
}

#[tauri::command]
async fn open_library_item_file(
    state: State<'_, AppState>,
    relative_path: String,
) -> Result<(), String> {
    let download_dir = state.config.lock().await.download_dir.clone();
    let path = resolve_library_file(&download_dir, &relative_path)?;
    open_file_with_system(&path).map_err(|error| format!("No se pudo abrir el archivo: {error}"))
}

#[tauri::command]
fn open_file(path: String) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("La ruta del archivo está vacía.".to_string());
    }
    let file = Path::new(trimmed);
    match classify_open_file_path(file)? {
        OpenFileDecision::Open => open_file_with_system(file)
            .map_err(|error| format!("No se pudo abrir el archivo: {error}")),
        OpenFileDecision::BlockedExecutable => {
            let _ = open_folder_selecting_file_with_system(file);
            Err(
                "Por seguridad, MediaGlass no abre archivos ejecutables o accesos directos (.exe, .msi, .bat, .cmd, .ps1, .vbs, .scr, .com, .pif, .lnk). Se abrió la carpeta contenedora para que lo revises manualmente."
                    .to_string(),
            )
        }
    }
}

fn main() {
    let app = tauri::Builder::default()
        // Debe registrarse antes que el resto de plugins: una segunda instancia
        // restaura y enfoca la ventana existente en lugar de crear otro proceso/ícono.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            let window = app
                .get_webview_window("main")
                .ok_or("no se encontro la ventana principal 'main'")?;

            #[cfg(target_os = "windows")]
            {
                let dark = window
                    .theme()
                    .map(|theme| theme == tauri::Theme::Dark)
                    .unwrap_or(false);
                apply_window_effect(&window, dark);
            }

            let app_data_dir = app
                .path()
                .app_data_dir()
                .map_err(|error| format!("No se pudo obtener la carpeta de datos: {error}"))?;
            if let Err(error) = std::fs::create_dir_all(&app_data_dir) {
                eprintln!(
                    "[MediaGlass] No se pudo crear '{}': {error}",
                    app_data_dir.display()
                );
            }

            let config_store =
                ConfigStore::new(app_data_dir.join("config.json"), default_secret_store());
            let mut config = match config_store.load() {
                Ok(config) => config,
                Err(error) => {
                    eprintln!("[MediaGlass] {error}. Se usará la configuración predeterminada.");
                    AppConfig::default()
                }
            };
            if config.download_dir.trim().is_empty() {
                config.download_dir = AppConfig::default_download_dir();
            }
            normalize_loaded_config(&mut config);

            // Restaura el último tamaño lógico y estado maximizado antes de mostrar.
            restore_window_state(&window, &config);
            let start_minimized = std::env::args()
                .any(|argument| argument.eq_ignore_ascii_case("--minimized") || argument == "-m");
            if start_minimized {
                let _ = window.hide();
            } else {
                let _ = window.show();
                let _ = window.set_focus();
            }

            let startup_concurrency = config.max_concurrent_downloads;
            let startup_connections =
                normalize_max_connections(config.max_connections_per_download);
            let startup_speed_limit = config.speed_limit_kbps.unwrap_or(0);
            let startup_clipboard = config.clipboard_monitor;
            let startup_clipboard_auto = config.clipboard_auto_enqueue;
            let notifications_enabled = Arc::new(AtomicBool::new(config.notifications_enabled));

            let queue = Arc::new(load_queue_or_recover(&app_data_dir.join("queue.json"))?);
            let linkgrabber_store = LinkGrabberStore::new(app_data_dir.join("linkgrabber.json"));
            let linkgrabber = Arc::new(
                LinkGrabberManager::load(LinkGrabberStore::new(
                    app_data_dir.join("linkgrabber.json"),
                ))
                .unwrap_or_else(|error| {
                    eprintln!("[MediaGlass] {error}. Se iniciará un Capturador vacío.");
                    LinkGrabberManager::empty(linkgrabber_store)
                }),
            );
            let (control_tx, control_rx) = watch::channel(QueueControl::Running);
            let (concurrency_tx, concurrency_rx) = watch::channel(startup_concurrency);
            let (max_connections_tx, max_connections_rx) = watch::channel(startup_connections);
            let speed_limit_kbps = Arc::new(AtomicU64::new(startup_speed_limit));
            app.manage(AppState {
                queue: Arc::clone(&queue),
                linkgrabber,
                config_store,
                config: Mutex::new(config.clone()),
                registry: ProviderRegistry::with_defaults(),
                control_tx,
                concurrency_tx,
                max_connections_tx,
                speed_limit_kbps: Arc::clone(&speed_limit_kbps),
                minimize_to_tray: AtomicBool::new(config.minimize_to_tray),
                clipboard_enabled: AtomicBool::new(startup_clipboard),
                clipboard_auto_enqueue: AtomicBool::new(startup_clipboard_auto),
                notifications_enabled: Arc::clone(&notifications_enabled),
                exit_requested: AtomicBool::new(false),
                update_installing: AtomicBool::new(false),
                window_save_pending: AtomicBool::new(false),
                window_save_scheduled: AtomicBool::new(false),
                tray_menu_items: StdMutex::new(None),
                extraction_deduper: Arc::new(ExtractionDeduper::new()),
                search_cancel: StdMutex::new(None),
                resolve_cancel: Arc::new(StdMutex::new(HashMap::new())),
            });

            setup_system_tray(app, startup_clipboard, &config.language)?;
            start_clipboard_monitor(app.handle().clone());

            set_notifications_enabled(config.notifications_enabled);
            let app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                run_download_worker(
                    queue,
                    control_rx,
                    app_handle,
                    concurrency_rx,
                    max_connections_rx,
                    speed_limit_kbps,
                )
                .await;
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                let main_webview = window.app_handle().get_webview_window("main");
                match event {
                    WindowEvent::Resized(_) => {
                        if let Some(webview) = main_webview.as_ref() {
                            update_window_state_in_memory(webview);
                        }
                        schedule_window_state_save(window.app_handle());
                    }
                    WindowEvent::CloseRequested { api, .. } => {
                        if let Some(webview) = main_webview.as_ref() {
                            save_window_state_now(webview);
                        }
                        let minimize = {
                            let state = window.app_handle().state::<AppState>();
                            !state.exit_requested.load(Ordering::Relaxed)
                                && state.minimize_to_tray.load(Ordering::Relaxed)
                        };
                        if minimize {
                            api.prevent_close();
                            let _ = window.hide();
                            emit_window_visibility(window.app_handle(), false);
                        }
                    }
                    _ => {}
                }
            }

            #[cfg(target_os = "windows")]
            if let tauri::WindowEvent::ThemeChanged(theme) = event {
                use window_vibrancy::{apply_acrylic, apply_mica};

                let dark = *theme == tauri::Theme::Dark;
                if apply_mica(window, Some(dark)).is_err() {
                    let _ = apply_acrylic(window, Some(acrylic_tint(dark)));
                }
            }
            #[cfg(not(target_os = "windows"))]
            let _ = (window, event);
        })
        .invoke_handler(tauri::generate_handler![
            get_initial_state,
            save_config,
            pick_folder,
            detect_platform,
            enqueue_url,
            enqueue_urls,
            capture_urls,
            update_linkgrabber_package,
            remove_linkgrabber_package,
            remove_linkgrabber_packages,
            remove_linkgrabber_task,
            clear_linkgrabber,
            start_linkgrabber_package,
            start_linkgrabber_packages,
            start_all_linkgrabber,
            pause_queue,
            resume_queue,
            retry_failed,
            clear_completed,
            pause_tasks,
            resume_tasks,
            cancel_tasks,
            pause_batch,
            resume_batch,
            cancel_batch,
            set_task_priority,
            set_batch_priority,
            move_to_top,
            move_queue_item,
            reorder_queue,
            stop_queue,
            open_folder,
            remove_tasks,
            remove_group,
            start_pixiv_login,
            start_x_login,
            save_x_session_manual,
            import_x_cookies_txt,
            save_pixiv_token_manual,
            clear_x_session,
            save_preferences,
            update_runtime_limits,
            extract_archive_now,
            retry_extract_with_password,
            set_archive_passwords,
            add_archive_password,
            clear_archive_passwords,
            set_youtube_cookies_browser,
            update_yt_dlp,
            get_yt_dlp_version,
            validate_audio_config,
            get_ffmpeg_status,
            search_media,
            get_thumbnail_data,
            get_local_task_thumbnail,
            clear_thumbnail_cache,
            open_pixiv_login_in_browser,
            set_update_channel,
            check_for_updates,
            check_live_update,
            install_live_update,
            open_kofi_page,
            open_external_link,
            quit_app,
            copy_diagnostic_info,
            open_file,
            scan_library_folder,
            get_library_item_thumbnail,
            read_library_media_preview,
            open_library_item_folder,
            open_library_item_file,
            get_playable_media,
            cancel_resolve_job
        ])
        .build(tauri::generate_context!())
        .expect("error al iniciar MediaGlass");
    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            if let Some(state) = app_handle.try_state::<AppState>() {
                let queue = Arc::clone(&state.queue);
                if let Err(error) = tauri::async_runtime::block_on(queue.flush()) {
                    emit_log(
                        app_handle,
                        "warn",
                        format!("No se pudo compactar la cola al salir: {error}"),
                        None,
                    );
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::resolve_progress::ResolveProgressEvent;

    #[test]
    fn loaded_config_normalizes_v030_preferences() {
        let mut config = AppConfig {
            max_concurrent_downloads: 0,
            speed_limit_kbps: Some(0),
            youtube_cookies_browser: Some("OPERA".to_string()),
            clipboard_monitor: true,
            ..AppConfig::default()
        };
        normalize_loaded_config(&mut config);
        assert_eq!(config.max_concurrent_downloads, 1);
        assert_eq!(config.speed_limit_kbps, None);
        assert_eq!(config.youtube_cookies_browser, None);
        assert!(config.clipboard_monitor);

        config.max_concurrent_downloads = 9;
        config.speed_limit_kbps = Some(500);
        config.youtube_cookies_browser = Some("Chrome".to_string());
        config.default_youtube_quality = "720p".to_string();
        normalize_loaded_config(&mut config);
        assert_eq!(config.max_concurrent_downloads, 8);
        assert_eq!(config.speed_limit_kbps, Some(500));
        assert_eq!(config.youtube_cookies_browser.as_deref(), Some("chrome"));
        assert_eq!(config.default_youtube_quality, "720");

        config.default_youtube_quality = "invalida".to_string();
        normalize_loaded_config(&mut config);
        assert_eq!(config.default_youtube_quality, "best");

        config.max_connections_per_download = 0;
        normalize_loaded_config(&mut config);
        assert_eq!(config.max_connections_per_download, 1);
        config.max_connections_per_download = 99;
        normalize_loaded_config(&mut config);
        assert_eq!(config.max_connections_per_download, 16);

        config.max_extract_size_gb = 0;
        normalize_loaded_config(&mut config);
        assert_eq!(config.max_extract_size_gb, 1);
        config.max_extract_size_gb = 999;
        normalize_loaded_config(&mut config);
        assert_eq!(config.max_extract_size_gb, 256);
        assert!(validate_max_extract_size_gb(0).is_err());
        assert!(validate_max_extract_size_gb(257).is_err());
        assert_eq!(validate_max_extract_size_gb(1).unwrap(), 1);
        assert_eq!(validate_max_extract_size_gb(256).unwrap(), 256);

        let legacy =
            serde_json::from_str::<AppConfig>(r#"{"download_dir":"C:/Descargas"}"#).unwrap();
        assert!(!legacy.auto_extract);
        assert!(!legacy.delete_after_extract);
        assert!(legacy.create_extract_subfolder);
        assert_eq!(legacy.max_extract_size_gb, 16);
    }

    #[test]
    fn test_status_bar_limits_validation_rejects_out_of_range() {
        assert_eq!(validate_max_concurrent(1).unwrap(), 1);
        assert_eq!(validate_max_concurrent(8).unwrap(), 8);
        assert!(validate_max_concurrent(0).is_err());
        assert!(validate_max_concurrent(9).is_err());

        assert_eq!(validate_max_connections(1).unwrap(), 1);
        assert_eq!(validate_max_connections(16).unwrap(), 16);
        assert!(validate_max_connections(0).is_err());
        assert!(validate_max_connections(17).is_err());

        assert_eq!(validate_speed_limit_kbps(0).unwrap(), 0);
        assert_eq!(
            validate_speed_limit_kbps(MAX_SPEED_LIMIT_KBPS).unwrap(),
            MAX_SPEED_LIMIT_KBPS
        );
        assert!(validate_speed_limit_kbps(MAX_SPEED_LIMIT_KBPS + 1).is_err());

        let legacy = AppConfig::default();
        assert_eq!(legacy.max_connections_per_download, 4);
        assert_eq!(legacy.max_concurrent_downloads, 2);
    }

    #[test]
    fn window_size_config_is_clamped_to_safe_minimums() {
        let mut config = AppConfig {
            window_width: 200,
            window_height: 100,
            ..AppConfig::default()
        };
        normalize_loaded_config(&mut config);
        assert_eq!(config.window_width, 900);
        assert_eq!(config.window_height, 600);

        config.window_width = 1366;
        config.window_height = 768;
        config.window_maximized = true;
        normalize_loaded_config(&mut config);
        assert_eq!(config.window_width, 1366);
        assert_eq!(config.window_height, 768);
        assert!(config.window_maximized);
        assert_eq!(normalize_window_size(50_000, 50_000), (10_000, 10_000));
        assert_eq!(normalize_window_size(1280, 720), (1280, 720));
    }

    #[test]
    fn compares_semver_versions_for_updates() {
        assert_eq!(parse_semver("0.4.0"), Some((0, 4, 0)));
        assert_eq!(parse_semver("v0.4.0"), Some((0, 4, 0)));
        assert_eq!(parse_semver("1.2.3-beta.1"), Some((1, 2, 3)));
        assert!(parse_semver("no-version").is_none());

        assert!(is_update_available("0.3.0", "0.3.1"));
        assert!(is_update_available("0.3.0", "v0.4.0"));
        assert!(!is_update_available("0.4.0", "v0.4.0"));
        assert!(!is_update_available("0.4.0", "0.3.9"));
    }

    #[test]
    fn check_for_updates_accepts_beta_prerelease_versions() {
        let beta = parse_semver_parts("1.3.0-beta.2")
            .expect("parse_semver_parts debe aceptar pre-releases -beta.N");
        assert_eq!(beta.core, (1, 3, 0));
        assert_eq!(beta.prerelease, vec!["beta".to_string(), "2".to_string()]);
        assert!(parse_semver_parts("v1.3.0-beta.2").is_some());
        assert!(parse_semver_parts("1.3.0-beta.2+build.7").is_some());
        assert!(parse_semver_parts("1.3.0-beta").is_some());
        assert!(parse_semver_parts("1.3.0-").is_none());
        assert!(parse_semver_parts("no-version").is_none());

        // 1.3.0-beta.1 < 1.3.0-beta.2 < 1.3.0
        assert!(is_update_available("1.3.0-beta.1", "1.3.0-beta.2"));
        assert!(!is_update_available("1.3.0-beta.2", "1.3.0-beta.2"));
        assert!(!is_update_available("1.3.0-beta.2", "1.3.0-beta.1"));
        assert!(is_update_available("1.3.0-beta.2", "1.3.0"));
        assert!(!is_update_available("1.3.0", "1.3.0-beta.2"));
        assert!(is_update_available("1.2.0", "1.3.0-beta.2"));
    }

    #[test]
    fn test_update_metadata_builds_safe_release_url_and_channel() {
        assert_eq!(infer_update_channel("1.3.1-beta.6"), "beta");
        assert_eq!(infer_update_channel("1.3.1"), "stable");
        assert_eq!(infer_update_channel("v1.3.0-rc.1"), "beta");
        assert_eq!(
            normalize_update_pub_date(Some("2026-12-30T21:32:10Z")).as_deref(),
            Some("2026-12-30")
        );
        assert_eq!(
            normalize_update_pub_date(Some("2026-12-30")),
            Some("2026-12-30".to_string())
        );
        assert_eq!(
            normalize_update_pub_date(Some("2026-13-40T00:00:00Z")),
            None
        );
        assert_eq!(normalize_update_pub_date(Some("not-a-date")), None);
        assert_eq!(normalize_update_pub_date(None), None);

        assert_eq!(
            build_update_release_url("1.3.1-beta.6"),
            "https://github.com/Kernel-Panic92/mediaglassdownloader/releases/tag/v1.3.1-beta.6"
        );
        assert_eq!(
            build_update_release_url("v1.3.1"),
            "https://github.com/Kernel-Panic92/mediaglassdownloader/releases/tag/v1.3.1"
        );
        for malicious in [
            "../admin",
            "1.2.3?x=1",
            "1.2.3/../../evil",
            "1.2.3#frag",
            "1.2.3 beta",
            "..",
            "",
        ] {
            let url = build_update_release_url(malicious);
            assert_eq!(url, GITHUB_RELEASES_URL);
            assert!(!url.contains(".."));
            assert!(!url.contains('?'));
        }
        assert_eq!(
            sanitize_update_version("1.3.1-beta.6"),
            Some("1.3.1-beta.6".to_string())
        );
        assert_eq!(sanitize_update_version("1.3.1+build.7"), None);
    }

    #[test]
    fn diagnostics_text_includes_status_but_never_credentials() {
        let config = AppConfig {
            pixiv_refresh_token: "pixiv-refresh-super-secreto".to_string(),
            x_auth_token: Some("x-auth-token-super-secreto".to_string()),
            x_ct0: Some("x-ct0-super-secreto".to_string()),
            ..AppConfig::default()
        };
        let diagnostics = build_diagnostics_text(&config, Some("2026.12.01"), 7);
        assert!(diagnostics.contains("MediaGlass v"));
        assert!(diagnostics.contains("Pixiv: Sí"));
        assert!(diagnostics.contains("X / Twitter: Sí"));
        assert!(diagnostics.contains("yt-dlp: 2026.12.01"));
        assert!(diagnostics.contains("Tareas en cola: 7"));
        assert!(!diagnostics.contains("pixiv-refresh-super-secreto"));
        assert!(!diagnostics.contains("x-auth-token-super-secreto"));
        assert!(!diagnostics.contains("x-ct0-super-secreto"));
    }

    #[test]
    fn parses_bulk_urls_skipping_empty_comments_and_invalid_lines() {
        let text = "\u{feff}https://www.pixiv.net/artworks/123\r\n\n  https://www.youtube.com/watch?v=dQw4w9WgXcQ  \n# comentario\nno es una url\nhttps://example.com/archivo.zip\n";
        let urls = parse_bulk_urls(text);
        assert_eq!(
            urls,
            vec![
                "https://www.pixiv.net/artworks/123".to_string(),
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
                "https://example.com/archivo.zip".to_string()
            ]
        );
        assert!(parse_bulk_urls("   \n# solo comentario\n").is_empty());
    }

    #[test]
    fn redacts_refresh_token_from_frontend_errors() {
        let token = "refresh-token-super-secreto";
        let safe = redact_secret(&format!("Pixiv rechazó {token} al autenticar"), Some(token));
        assert!(!safe.contains(token));
        assert!(safe.contains("[redactado]"));
    }

    #[test]
    fn public_config_never_exposes_token() {
        let config = AppConfig {
            pixiv_refresh_token: "token-secreto".to_string(),
            download_dir: "C:\\Descargas".to_string(),
            x_auth_token: Some("x-auth-secreto".to_string()),
            x_ct0: Some("x-ct0-secreto".to_string()),
            ..AppConfig::default()
        };
        let public = PublicConfig::from_config(&config, 0);
        assert!(public.has_pixiv_token);
        assert!(public.has_x_session);
        let json = serde_json::to_string(&public).unwrap();
        assert!(!json.contains("token-secreto"));
        assert!(!json.contains("x-auth-secreto"));
        assert!(!json.contains("x-ct0-secreto"));
        assert!(json.contains("hasPixivToken"));
        assert!(json.contains("hasXSession"));
    }

    #[test]
    fn redacts_x_cookies_from_frontend_errors() {
        let config = AppConfig {
            pixiv_refresh_token: "pixiv-secreto".to_string(),
            download_dir: "C:\\Descargas".to_string(),
            x_auth_token: Some("x-auth-secreto".to_string()),
            x_ct0: Some("x-ct0-secreto".to_string()),
            ..AppConfig::default()
        };
        let safe = redact_config_secrets(
            "Fallo con x-auth-secreto, x-ct0-secreto y pixiv-secreto",
            &config,
        );
        assert!(!safe.contains("x-auth-secreto"));
        assert!(!safe.contains("x-ct0-secreto"));
        assert!(!safe.contains("pixiv-secreto"));
        assert!(safe.contains("[redactado]"));
    }

    #[test]
    fn manual_x_cookies_are_validated_and_debug_redacts_them() {
        let session = normalize_manual_x_cookies("  auth-token-123  ", " ct0-456 ").unwrap();
        assert_eq!(session.auth_token, "auth-token-123");
        assert_eq!(session.ct0, "ct0-456");
        let debug = format!("{session:?}");
        assert!(!debug.contains("auth-token-123"));
        assert!(!debug.contains("ct0-456"));
        assert!(debug.contains("redactado"));

        assert!(normalize_manual_x_cookies("", "ct0").is_err());
        assert!(normalize_manual_x_cookies("auth", "  ").is_err());
        assert!(normalize_manual_x_cookies("auth token", "ct0").is_err());
        assert!(normalize_manual_x_cookies("auth;token", "ct0").is_err());
        assert!(normalize_manual_x_cookies("auth\ntoken", "ct0").is_err());
    }

    #[test]
    fn parses_netscape_cookies_txt_for_x_and_twitter() {
        let content = "# Netscape HTTP Cookie File\n\
.x.com\tTRUE\t/\tTRUE\t0\tauth_token\tx-auth-desde-x\n\
#HttpOnly_.x.com\tTRUE\t/\tTRUE\t0\tct0\tct0-desde-x\n\
.twitter.com\tTRUE\t/\tTRUE\t0\tauth_token\tx-auth-viejo\n\
.example.com\tTRUE\t/\tTRUE\t0\tauth_token\tignorar\n";
        let session = parse_netscape_x_cookies(content).unwrap();
        assert_eq!(session.auth_token, "x-auth-desde-x");
        assert_eq!(session.ct0, "ct0-desde-x");
        let debug = format!("{session:?}");
        assert!(!debug.contains("x-auth-desde-x"));
        assert!(!debug.contains("ct0-desde-x"));

        // Si solo existe en twitter.com también se acepta.
        let twitter_only = ".twitter.com\tTRUE\t/\tTRUE\t0\tauth_token\tauth-tw\n.twitter.com\tTRUE\t/\tTRUE\t0\tct0\tct0-tw\n";
        let session = parse_netscape_x_cookies(twitter_only).unwrap();
        assert_eq!(session.auth_token, "auth-tw");
        assert_eq!(session.ct0, "ct0-tw");
    }

    #[test]
    fn rejects_incomplete_or_invalid_netscape_cookies_txt() {
        let missing_ct0 = ".x.com\tTRUE\t/\tTRUE\t0\tauth_token\tabc\n";
        assert!(parse_netscape_x_cookies(missing_ct0)
            .unwrap_err()
            .contains("ct0"));

        let wrong_domain = ".example.com\tTRUE\t/\tTRUE\t0\tauth_token\tabc\n.example.com\tTRUE\t/\tTRUE\t0\tct0\tdef\n";
        assert!(parse_netscape_x_cookies(wrong_domain).is_err());

        let invalid_value =
            ".x.com\tTRUE\t/\tTRUE\t0\tauth_token\tabc def\n.x.com\tTRUE\t/\tTRUE\t0\tct0\tdef\n";
        assert!(parse_netscape_x_cookies(invalid_value).is_err());
    }

    #[test]
    fn x_home_detection_requires_exact_x_host_and_home_path() {
        assert!(is_x_home_url(&Url::parse("https://x.com/home").unwrap()));
        assert!(is_x_home_url(
            &Url::parse("https://twitter.com/home?lang=es").unwrap()
        ));
        assert!(!is_x_home_url(&Url::parse("https://x.com/homex").unwrap()));
        assert!(!is_x_home_url(
            &Url::parse("https://x.com.evil.example/home").unwrap()
        ));
        assert!(!is_x_home_url(
            &Url::parse("https://x.com/i/flow/login").unwrap()
        ));
    }

    #[test]
    fn open_external_link_accepts_only_valid_https_urls() {
        assert!(is_allowed_external_url(
            "https://www.gnu.org/licenses/gpl-3.0.html"
        ));
        assert!(is_allowed_external_url(
            "https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest"
        ));
        for url in [
            "http://www.gnu.org/licenses/gpl-3.0.html",
            "file:///C:/Windows/win.ini",
            "file://server/share/archivo.exe",
            "cmd:/c calc",
            "cmd.exe",
            "javascript:alert(1)",
            "data:text/html,hola",
            "mailto:alguien@example.com",
            "https://",
            "",
        ] {
            assert!(
                !is_allowed_external_url(url),
                "no debería aceptar el enlace: {url}"
            );
        }
    }

    #[test]
    fn open_file_blocks_executables_and_non_regular_files() {
        let dir =
            std::env::temp_dir().join(format!("mediaglass-open-file-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let image = dir.join("foto.png");
        std::fs::write(&image, b"png").unwrap();
        assert_eq!(classify_open_file_path(&image), Ok(OpenFileDecision::Open));

        for extension in [
            "exe", "msi", "bat", "cmd", "ps1", "vbs", "scr", "com", "pif", "lnk", "EXE", "Lnk",
        ] {
            let blocked = dir.join(format!("peligroso.{extension}"));
            std::fs::write(&blocked, b"x").unwrap();
            assert_eq!(
                classify_open_file_path(&blocked),
                Ok(OpenFileDecision::BlockedExecutable),
                "extensión {extension} debe bloquearse"
            );
        }

        assert!(classify_open_file_path(&dir).is_err());
        assert!(classify_open_file_path(&dir.join("no-existe.png")).is_err());
        assert!(classify_open_file_path(Path::new("   ")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_resolve_existing_open_target_falls_back_without_missing_path() {
        let root =
            std::env::temp_dir().join(format!("mediaglass-open-target-{}", uuid::Uuid::new_v4()));
        let parent = root.join("lote");
        std::fs::create_dir_all(&parent).unwrap();
        let existing_file = parent.join("archivo.png");
        std::fs::write(&existing_file, b"png").unwrap();

        let fallback =
            std::env::temp_dir().join(format!("mediaglass-open-fallback-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&fallback).unwrap();

        assert_eq!(
            resolve_existing_open_target(&existing_file, Some(&fallback)),
            Some(OpenTarget::File(existing_file.clone()))
        );
        assert_eq!(
            resolve_existing_open_target(&parent, Some(&fallback)),
            Some(OpenTarget::Dir(parent.clone()))
        );
        let missing_with_parent = parent.join("archivo-inexistente.png");
        assert_eq!(
            resolve_existing_open_target(&missing_with_parent, Some(&fallback)),
            Some(OpenTarget::Dir(parent.clone()))
        );
        let totally_missing =
            PathBuf::from(format!("archivo-inexistente-{}", uuid::Uuid::new_v4()));
        assert_eq!(
            resolve_existing_open_target(&totally_missing, Some(&fallback)),
            Some(OpenTarget::Dir(fallback.clone()))
        );
        assert_eq!(resolve_existing_open_target(&totally_missing, None), None);
        let missing_fallback = fallback.join("no-existe");
        assert_eq!(
            resolve_existing_open_target(&totally_missing, Some(&missing_fallback)),
            None
        );

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&fallback);
    }

    #[test]
    fn login_windows_only_navigate_to_legitimate_auth_domains() {
        for allowed in [
            "https://app-api.pixiv.net/web/v1/login",
            "https://accounts.pixiv.net/login",
            "https://x.com/i/flow/login",
            "https://twitter.com/i/flow/login",
            "https://api.x.com/2/oauth2/authorize",
            "https://accounts.google.com/o/oauth2/v2/auth",
            "https://appleid.apple.com/auth/authorize",
            "https://www.facebook.com/v18.0/dialog/oauth",
            "https://m.facebook.com/login.php",
            "https://static.xx.fbcdn.net/rsrc.php/v3/y/main.js",
        ] {
            assert!(
                is_allowed_login_url(&Url::parse(allowed).unwrap()),
                "debería permitir: {allowed}"
            );
        }
        for blocked in [
            "http://x.com/i/flow/login",
            "http://accounts.pixiv.net/login",
            "https://x.com.evil.example/i/flow/login",
            "https://accounts.google.com.evil.example/",
            "https://evil.example/login",
            "https://evilpixiv.net/login",
            "https://example.com/https://x.com",
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "pixiv://account/login?code=abc",
        ] {
            assert!(
                !is_allowed_login_url(&Url::parse(blocked).unwrap()),
                "no debería permitir: {blocked}"
            );
        }
    }

    #[test]
    fn pixiv_oauth_validator_allows_social_providers_and_callback() {
        for allowed in [
            "https://app-api.pixiv.net/web/v1/login",
            "https://accounts.pixiv.net/login",
            "https://www.facebook.com/v18.0/dialog/oauth?client_id=123",
            "https://m.facebook.com/login.php",
            "https://static.xx.fbcdn.net/rsrc.php/v3/y/main.js",
            "https://accounts.google.com/o/oauth2/v2/auth",
            "https://appleid.apple.com/auth/authorize",
            "https://x.com/i/oauth2/authorize",
            "https://twitter.com/i/oauth2/authorize",
            "https://api.x.com/2/oauth2/authorize",
            "pixiv://account/login?code=abc123",
            "pixiv://account/login/?via=login&code=xyz",
            "PIXIV://ACCOUNT/login?code=abc123",
        ] {
            assert!(
                is_allowed_pixiv_oauth_url(&Url::parse(allowed).unwrap()),
                "debería permitir en OAuth de Pixiv: {allowed}"
            );
        }
        for blocked in [
            "javascript:alert(1)",
            "http://accounts.pixiv.net/login",
            "http://www.facebook.com/login",
            "http://accounts.google.com/o/oauth2/v2/auth",
            "http://appleid.apple.com/auth/authorize",
            "http://x.com/i/oauth2/authorize",
            "file:///C:/Windows/win.ini",
            "data:text/html,<script>alert(1)</script>",
            "https://evil.example/login",
            "https://www.facebook.com.evil.example/login",
            "https://evilfacebook.com/login",
            "https://accounts.google.com.evil.example/",
            "https://appleid.apple.com.evil.example/",
            "https://x.com.evil.example/",
            "https://evilpixiv.net/login",
            "https://pixiv.net.evil.example/login",
            "pixiv://evil/login?code=abc",
            "pixiv://account/other?code=abc",
            "pixiv://user@account/login?code=abc",
            "https://accounts.google.com@evil.example/",
            "about:blank",
        ] {
            assert!(
                !is_allowed_pixiv_oauth_url(&Url::parse(blocked).unwrap()),
                "no debería permitir en OAuth de Pixiv: {blocked}"
            );
        }
    }

    #[test]
    fn validates_release_urls_strictly() {
        assert!(is_allowed_release_url(
            "https://github.com/Kernel-Panic92/mediaglassdownloader/releases/tag/v0.8.0"
        ));
        assert!(is_allowed_release_url(
            "https://github.com/Kernel-Panic92/mediaglassdownloader/releases/download/v0.8.0/MediaGlass-portable.exe"
        ));
        for url in [
            "http://github.com/Kernel-Panic92/mediaglassdownloader/releases/tag/v0.8.0",
            "https://evil.example/Kernel-Panic92/mediaglassdownloader/releases/tag/v0.8.0",
            "https://github.com/Kernel-Panic92/other/releases/tag/v0.8.0",
            "https://github.com/Kernel-Panic92/mediaglassdownloader/releases",
            "https://github.com/Kernel-Panic92/mediaglassdownloader/releases-evil/tag/v0.8.0",
            "https://github.com/Kernel-Panic92/mediaglassdownloader/releases/../other",
            "https://github.com:443/Kernel-Panic92/mediaglassdownloader/releases/tag/v0.8.0",
            "javascript:alert(1)",
            "",
        ] {
            assert!(
                !is_allowed_release_url(url),
                "no debería aceptar como Release: {url}"
            );
        }
    }

    #[test]
    fn update_dismissal_and_tray_notification_gating() {
        assert!(is_update_dismissed("0.8.0", Some("0.8.0")));
        assert!(is_update_dismissed("0.8.0", Some(" v0.8.0 ")));
        assert!(!is_update_dismissed("0.8.1", Some("0.8.0")));
        assert!(!is_update_dismissed("0.8.0", None));
        assert!(!is_update_dismissed("0.8.0", Some("")));

        assert!(should_notify_update(true, "0.8.0", None, true, false));
        assert!(should_notify_update(
            true,
            "0.8.1",
            Some("0.8.0"),
            true,
            false
        ));
        assert!(!should_notify_update(
            true,
            "0.8.0",
            Some("0.8.0"),
            true,
            false
        ));
        assert!(!should_notify_update(true, "0.8.0", None, true, true));
        assert!(!should_notify_update(true, "0.8.0", None, false, false));
        assert!(!should_notify_update(false, "0.8.0", None, true, false));
    }

    #[test]
    fn semver_comparison_orders_major_minor_patch_and_ignores_suffix() {
        assert!(is_update_available("0.7.2", "v0.7.3"));
        assert!(is_update_available("0.7.2", "v0.8.0"));
        assert!(is_update_available("0.7.2", "v1.0.0"));
        assert!(is_update_available("0.7.1", "v0.7.2-beta.1"));
        assert!(!is_update_available("0.7.2", "v0.7.2-beta.1"));
        assert!(is_update_available("1.2.0-beta.1", "v1.2.0"));
        assert!(is_update_available("1.2.0-beta.1", "v1.2.0-beta.2"));
        assert!(!is_update_available("1.2.0-beta.2", "v1.2.0-beta.1"));
        assert!(!is_update_available("1.2.0", "v1.2.0-beta.9"));
        assert!(!is_update_available("0.7.2", "v0.7.2"));
        assert!(!is_update_available("0.7.2", "v0.7.1"));
        assert_eq!(parse_semver("2.10.3"), Some((2, 10, 3)));
        assert!(parse_semver("v0.7.2+meta").is_some());
    }

    #[test]
    fn test_update_channel_endpoint_whitelist_for_stable_and_beta() {
        assert_eq!(
            update_endpoint_for_channel("stable"),
            "https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest/download/latest.json"
        );
        assert_eq!(
            update_endpoint_for_channel("beta"),
            "https://github.com/Kernel-Panic92/mediaglassdownloader/releases/download/beta/beta.json"
        );
        for invalid in [
            "nightly",
            "",
            "https://evil.example/latest.json",
            "http://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest/download/latest.json",
        ] {
            assert_eq!(update_endpoint_for_channel(invalid), STABLE_UPDATE_ENDPOINT);
        }
        assert!(STABLE_UPDATE_ENDPOINT.starts_with("https://"));
        assert!(BETA_UPDATE_ENDPOINT.starts_with("https://"));
        assert_ne!(STABLE_UPDATE_ENDPOINT, BETA_UPDATE_ENDPOINT);
        let mut config = AppConfig {
            update_channel: "https://evil.example/beta.json".to_string(),
            ..AppConfig::default()
        };
        normalize_loaded_config(&mut config);
        assert_eq!(config.update_channel, "stable");
    }

    #[test]
    fn portable_mode_requires_absence_of_uninstaller() {
        let dir =
            std::env::temp_dir().join(format!("mediaglass-portable-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("MediaGlass-portable.exe");
        assert!(detect_portable_mode_for(&exe));
        std::fs::write(dir.join("uninstall.exe"), b"nsis").unwrap();
        assert!(!detect_portable_mode_for(&exe));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_config_language_defaults_to_auto_and_rejects_invalid_locale() {
        assert_eq!(AppConfig::default().language, "auto");

        let mut invalid = AppConfig {
            language: "fr".to_string(),
            ..AppConfig::default()
        };
        normalize_loaded_config(&mut invalid);
        assert_eq!(invalid.language, "auto");

        let mut english = AppConfig {
            language: "EN".to_string(),
            ..AppConfig::default()
        };
        normalize_loaded_config(&mut english);
        assert_eq!(english.language, "en");

        assert_eq!(validate_language_setting("auto").unwrap(), "auto");
        assert_eq!(validate_language_setting("es").unwrap(), "es");
        assert_eq!(validate_language_setting("en").unwrap(), "en");
        assert!(validate_language_setting("fr").is_err());
        assert!(validate_language_setting("es-ES").is_err());
        assert!(validate_language_setting("").is_err());
        assert!(normalize_language_setting("de").is_none());
    }

    #[test]
    fn tray_labels_and_locale_resolution_cover_es_en_and_auto() {
        assert_eq!(resolve_language_from_locale("auto", "es-MX"), "es");
        assert_eq!(resolve_language_from_locale("auto", "es"), "es");
        assert_eq!(resolve_language_from_locale("auto", "fr-FR"), "en");
        assert_eq!(resolve_language_from_locale("auto", "en-US"), "en");
        assert_eq!(resolve_language_from_locale("en", "es-ES"), "en");
        assert_eq!(resolve_language_from_locale("es", "en-US"), "es");

        let es = tray_labels("es");
        assert_eq!(es.open, "Abrir MediaGlass");
        assert_eq!(es.pause, "Pausar / Reanudar cola");
        assert_eq!(es.quit, "Salir");
        let en = tray_labels("en");
        assert_eq!(en.open, "Open MediaGlass");
        assert_eq!(en.pause, "Pause / Resume queue");
        assert_eq!(en.quit, "Quit");

        assert_eq!(
            clipboard_menu_label("es", true),
            "Monitor de portapapeles (Activado)"
        );
        assert_eq!(
            clipboard_menu_label("es", false),
            "Monitor de portapapeles (Desactivado)"
        );
        assert_eq!(
            clipboard_menu_label("en", true),
            "Clipboard monitor (Enabled)"
        );
        assert_eq!(
            clipboard_menu_label("en", false),
            "Clipboard monitor (Disabled)"
        );
    }

    #[test]
    fn kofi_url_is_the_official_support_page() {
        assert_eq!(KOFI_URL, "https://ko-fi.com/MediaGlassDownloaderMGD");
        assert!(is_allowed_kofi_url(KOFI_URL));
        assert!(is_allowed_external_url(KOFI_URL));
        assert!(!is_allowed_kofi_url("https://ko-fi.com/otro"));
        assert!(!is_allowed_kofi_url("https://evil.example/ko-fi"));
    }

    fn playable_test_task(id: &str, path: &Path, status: TaskStatus) -> DownloadTask {
        DownloadTask {
            id: id.to_string(),
            provider: "Directo".to_string(),
            url: "https://example.test/media".to_string(),
            title: "Archivo de prueba".to_string(),
            page: 1,
            page_count: 1,
            file_name: path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("archivo")
                .to_string(),
            dest_path: path.to_string_lossy().into_owned(),
            headers: std::collections::HashMap::new(),
            status,
            downloaded_bytes: 4,
            total_bytes: Some(4),
            error: None,
            attempts: 0,
            courtesy_delay_ms: 0,
            created_at: 0,
            group_id: String::new(),
            group_title: String::new(),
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

    #[test]
    fn test_playable_media_accepts_completed_whitelisted_extensions() {
        let dir = std::env::temp_dir().join(format!(
            "mediaglass-playable-accept-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let download_dir = dir.to_string_lossy().into_owned();

        for (extension, expected_kind, expected_mime) in PLAYABLE_MEDIA_WHITELIST {
            let file = dir.join(format!("muestra.{extension}"));
            std::fs::write(&file, b"data").unwrap();
            let task = playable_test_task("task-ext", &file, TaskStatus::Completed);
            let validated = validate_playable_media_task(&task, &download_dir)
                .unwrap_or_else(|error| panic!("extensión {extension} rechazada: {error}"));
            assert_eq!(validated.path, std::fs::canonicalize(&file).unwrap());
            assert_eq!(validated.media_kind, *expected_kind);
            assert_eq!(validated.mime, *expected_mime);
            assert_eq!(validated.size_bytes, 4);
        }

        // Ugoira completado: se valida el GIF final, no el ZIP temporal.
        let zip = dir.join("ugoira.zip");
        let gif = dir.join("animacion.gif");
        std::fs::write(&zip, b"zip").unwrap();
        std::fs::write(&gif, b"gif-data").unwrap();
        let mut ugoira = playable_test_task("task-ugoira", &zip, TaskStatus::Completed);
        ugoira.post_process = Some(PostProcess::UgoiraToGif {
            frames: Vec::new(),
            output_gif_path: gif.to_string_lossy().into_owned(),
        });
        let validated = validate_playable_media_task(&ugoira, &download_dir).unwrap();
        assert_eq!(validated.media_kind, "image");
        assert_eq!(validated.mime, "image/gif");
        assert_eq!(validated.path, std::fs::canonicalize(&gif).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_playable_media_rejects_executables_and_incomplete_tasks() {
        let dir = std::env::temp_dir().join(format!(
            "mediaglass-playable-reject-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let download_dir = dir.to_string_lossy().into_owned();

        for extension in ["exe", "bat", "ps1", "msi", "cmd", "lnk", "zip"] {
            let file = dir.join(format!("peligro.{extension}"));
            std::fs::write(&file, b"data").unwrap();
            let task = playable_test_task("task-blocked", &file, TaskStatus::Completed);
            assert!(
                validate_playable_media_task(&task, &download_dir).is_err(),
                "la extensión {extension} debe rechazarse"
            );
        }

        let mp3 = dir.join("cancion.mp3");
        std::fs::write(&mp3, b"audio").unwrap();
        assert!(validate_playable_media_task(
            &playable_test_task("task-ok", &mp3, TaskStatus::Completed),
            &download_dir
        )
        .is_ok());
        for status in [
            TaskStatus::Queued,
            TaskStatus::Downloading,
            TaskStatus::Paused,
            TaskStatus::Failed("error".to_string()),
        ] {
            let task = playable_test_task("task-incomplete", &mp3, status);
            assert!(validate_playable_media_task(&task, &download_dir).is_err());
        }

        let missing = dir.join("inexistente.mp3");
        let task = playable_test_task("task-missing", &missing, TaskStatus::Completed);
        assert!(validate_playable_media_task(&task, &download_dir).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_playable_media_rejects_path_traversal() {
        let root = std::env::temp_dir().join(format!(
            "mediaglass-playable-traversal-{}",
            uuid::Uuid::new_v4()
        ));
        let downloads = root.join("downloads");
        let nested = downloads.join("lote");
        let outside = root.join("outside");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let inside_file = nested.join("valido.png");
        let outside_file = outside.join("secreto.png");
        std::fs::write(&inside_file, b"png").unwrap();
        std::fs::write(&outside_file, b"png").unwrap();
        let download_dir = downloads.to_string_lossy().into_owned();

        let valid = playable_test_task("task-inside", &inside_file, TaskStatus::Completed);
        assert!(validate_playable_media_task(&valid, &download_dir).is_ok());

        let outside_task = playable_test_task("task-outside", &outside_file, TaskStatus::Completed);
        assert!(validate_playable_media_task(&outside_task, &download_dir).is_err());

        let traversal = downloads.join("..").join("outside").join("secreto.png");
        let traversal_task =
            playable_test_task("task-traversal", &traversal, TaskStatus::Completed);
        assert!(validate_playable_media_task(&traversal_task, &download_dir).is_err());

        let relative = PathBuf::from("downloads").join("lote").join("valido.png");
        let relative_task = playable_test_task("task-relative", &relative, TaskStatus::Completed);
        assert!(validate_playable_media_task(&relative_task, &download_dir).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_progress_event_serializes_structured_snake_case_fields() {
        let event = ResolveProgressEvent {
            job_id: "job-123".to_string(),
            phase: ResolvePhase::Progress,
            target_view: ResolveTargetView::Grabber,
            message: "@creador".to_string(),
            items_found: Some(683),
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["job_id"], "job-123");
        assert_eq!(value["phase"], "progress");
        assert_eq!(value["target_view"], "grabber");
        assert_eq!(value["message"], "@creador");
        assert_eq!(value["items_found"], 683);

        let finished = ResolveProgressEvent {
            job_id: "job-456".to_string(),
            phase: ResolvePhase::Finished,
            target_view: ResolveTargetView::Downloads,
            message: "archivo".to_string(),
            items_found: None,
        };
        let value = serde_json::to_value(&finished).unwrap();
        assert_eq!(value["phase"], "finished");
        assert_eq!(value["target_view"], "downloads");
        assert!(value.get("items_found").is_none());

        let error = ResolveProgressEvent {
            job_id: "job-789".to_string(),
            phase: ResolvePhase::Error,
            target_view: ResolveTargetView::Grabber,
            message: "URL".to_string(),
            items_found: None,
        };
        assert_eq!(serde_json::to_value(&error).unwrap()["phase"], "error");
    }

    #[test]
    fn resolution_subject_prefers_handle_and_truncates_safely() {
        assert_eq!(
            resolution_subject("https://example.test/@creador/video/123"),
            "@creador"
        );
        assert_eq!(
            resolution_subject("https://example.test/galeria/archivo.png"),
            "galeria"
        );
        assert_eq!(resolution_subject("https://example.test/12345"), "12345");
        let long = format!("https://example.test/{}", "a".repeat(40));
        let label = resolution_subject(&long);
        assert!(label.ends_with('…'));
        assert_eq!(label.chars().count(), 29);
        assert_eq!(resolution_subject("   "), "URL");
    }

    #[test]
    fn resolution_subject_shows_pixiv_profile_id() {
        assert_eq!(
            resolution_subject("https://www.pixiv.net/users/12345678"),
            "Pixiv #12345678"
        );
        assert_eq!(
            resolution_subject("https://www.pixiv.net/en/users/987654"),
            "Pixiv #987654"
        );
        assert_eq!(
            resolution_subject("https://pixiv.net/en/users/555/illustrations?foo=1"),
            "Pixiv #555"
        );
        assert_eq!(
            resolution_subject("https://example.test/users/12345678"),
            "users"
        );
        assert_eq!(
            resolution_subject("https://www.pixiv.net/artworks/12345678"),
            "artworks"
        );
    }
}
