//! Modelos compartidos: tareas, estados, configuración y eventos de progreso.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Evento emitido cuando cambia la cola (altas, pausas, progreso de estado, etc.).
pub const EVENT_QUEUE_UPDATED: &str = "queue-updated";
/// Evento emitido con el progreso de una descarga individual.
pub const EVENT_TASK_PROGRESS: &str = "task-progress";
/// Evento incremental con solo las tareas que cambiaron (delta de cola).
pub const EVENT_TASK_DELTA: &str = "task-delta";
/// Evento emitido para el panel de registro de la interfaz.
pub const EVENT_LOG: &str = "log";
/// Evento emitido cada 500 ms con la velocidad y ETA globales de la cola.
pub const EVENT_METRICS_UPDATED: &str = "metrics-updated";
/// Evento emitido cuando el monitor de portapapeles detecta un enlace compatible.
pub const EVENT_CLIPBOARD_URL_DETECTED: &str = "clipboard-url-detected";
/// Evento emitido cuando la configuración pública cambia (por ejemplo desde la bandeja).
pub const EVENT_CONFIG_UPDATED: &str = "config-updated";
/// Evento emitido cuando el estado reactivo del motor cambia (pausa/reanudación).
pub const EVENT_QUEUE_CONTROL_UPDATED: &str = "queue-control-updated";
/// Evento emitido al ocultar o mostrar la ventana principal (por ejemplo, bandeja).
pub const EVENT_WINDOW_VISIBILITY_CHANGED: &str = "window-visibility-changed";
/// Evento emitido con el estado de extracción de archivos comprimidos.
pub const EVENT_EXTRACTION_PROGRESS: &str = "extraction-progress";

/// Devuelve la marca de tiempo actual en segundos desde la época UNIX.
pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Devuelve la ruta del archivo parcial asociado a un destino final.
///
/// Se añade el sufijo ".part" al nombre completo para no alterar la extensión
/// original del archivo (por ejemplo, "foto.jpg" -> "foto.jpg.part").
pub fn part_path_for(final_path: &Path) -> PathBuf {
    let mut name = final_path.as_os_str().to_os_string();
    name.push(".part");
    PathBuf::from(name)
}

/// Devuelve la ruta del metadato de descarga multi-segmento asociado a un destino.
///
/// Para `foto.jpg` devuelve `foto.jpg.part.meta.json` (junto a `foto.jpg.part`).
pub fn part_meta_path_for(final_path: &Path) -> PathBuf {
    let mut name = final_path.as_os_str().to_os_string();
    name.push(".part.meta.json");
    PathBuf::from(name)
}

/// Estado del ciclo de vida de una tarea de descarga.
/// Estado de la extracción automática o manual de un archivo comprimido.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ExtractionStatus {
    Extracting { percent: u8 },
    NeedsPassword,
    Extracted { output_dir: String },
    Error { message: String },
}

/// Evento extraction-progress asociado a una tarea de descarga concreta.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExtractionProgressEvent {
    pub task_id: String,
    pub file_name: String,
    pub status: ExtractionStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", content = "reason", rename_all = "snake_case")]
pub enum TaskStatus {
    Queued,
    Downloading,
    Paused,
    Completed,
    Failed(String),
}

impl TaskStatus {
    /// True para tareas que el motor puede retomar (en cola o pausadas).
    #[allow(dead_code)]
    pub fn is_pending(&self) -> bool {
        matches!(self, Self::Queued | Self::Paused)
    }

    /// True si la tarea terminó con error.
    pub fn is_failed(&self) -> bool {
        matches!(self, Self::Failed(_))
    }
}

/// Un frame individual de una animación Ugoira dentro de su ZIP.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UgoiraFrame {
    /// Nombre del archivo dentro del ZIP (por ejemplo, "000000.jpg").
    pub file: String,
    /// Duración del frame en milisegundos.
    pub delay_ms: u16,
}

/// Postprocesamiento opcional que se ejecuta al completar una descarga.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PostProcess {
    UgoiraToGif {
        frames: Vec<UgoiraFrame>,
        output_gif_path: String,
    },
}

/// Prioridad de una descarga dentro de la cola.
///
/// El orden de Variante es relevante: `Low < Normal < High`, de modo que
/// ordenar por prioridad descendente coloca High antes que Normal y Low.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Default)]
#[serde(rename_all = "lowercase")]
pub enum TaskPriority {
    Low,
    #[default]
    Normal,
    High,
}

/// Una descarga individual, serializable en queue.json y enviada al frontend.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DownloadTask {
    pub id: String,
    pub provider: String,
    pub url: String,
    pub title: String,
    /// Número de página (1-based) dentro de la obra.
    pub page: u32,
    /// Total de páginas de la obra.
    pub page_count: u32,
    pub file_name: String,
    /// Ruta final absoluta o relativa del archivo en disco.
    pub dest_path: String,
    /// Cabeceras HTTP obligatorias del proveedor (Referer, User-Agent, etc.).
    pub headers: HashMap<String, String>,
    pub status: TaskStatus,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub error: Option<String>,
    /// Reintentos automáticos consumidos en el intento actual.
    pub attempts: u32,
    /// Pausa de cortesía aplicada por el motor después de completar esta tarea.
    #[serde(default)]
    pub courtesy_delay_ms: u64,
    #[serde(default)]
    pub created_at: u64,
    /// Identificador estable del lote/artista (por ejemplo, pixiv-user-55).
    #[serde(default)]
    pub group_id: String,
    /// Título visible del lote/artista en la interfaz.
    #[serde(default)]
    pub group_title: String,
    /// Ruta de la subcarpeta donde se guardan los archivos del lote.
    #[serde(default)]
    pub group_dir: String,
    /// Postprocesamiento opcional (por ejemplo, ensamblar Ugoira a GIF).
    /// El valor por defecto mantiene compatibilidad con queue.json antiguos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_process: Option<PostProcess>,
    /// URL HTTPS de la miniatura del contenido, si el proveedor la aporta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    /// Hash SHA-256 de la URL usado como nombre en la caché local de miniaturas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_cache_key: Option<String>,
    /// Activa el Modo Audio (Solo audio) para esta tarea.
    #[serde(default)]
    pub audio_only: bool,
    /// Formato de audio solicitado: mp3, m4a, opus o flac.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_format: Option<String>,
    /// Calidad/bitrate de audio solicitado: best, 320, 192 o 128.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_quality: Option<String>,
    /// Incrustar metadatos (título, artista, álbum, pista) al convertir audio.
    #[serde(default = "default_true")]
    pub embed_metadata: bool,
    /// Incrustar carátula en el archivo de audio cuando haya miniatura.
    #[serde(default = "default_true")]
    pub embed_thumbnail: bool,
    /// Calidad seleccionada para YouTube: best, 1080, 720 o audio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub youtube_quality: Option<String>,
    /// Navegador del que yt-dlp tomará cookies (edge, chrome, firefox, brave).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub youtube_cookies_browser: Option<String>,
    /// Clave AES-128 (base64url) para descifrado MEGA en streaming.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mega_key: Option<String>,
    /// Nonce de 64 bits (base64url) para AES-128-CTR de MEGA.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mega_iv: Option<String>,
    /// Prioridad de la tarea en la cola (High > Normal > Low).
    #[serde(default)]
    pub priority: TaskPriority,
    /// Orden manual dentro de la cola; 0 indica tarea legacy pendiente de normalizar.
    #[serde(default)]
    pub queue_order: u64,
}

/// Resultado individual de búsqueda integrada (YouTube / SoundCloud).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchResultItem {
    pub id: String,
    pub title: String,
    pub uploader: String,
    pub duration_secs: Option<u64>,
    pub thumbnail_url: Option<String>,
    pub webpage_url: String,
    pub source: String,
}

/// Información validada de un archivo multimedia listo para el mini-reproductor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PlayableMediaInfo {
    pub task_id: String,
    pub title: String,
    pub file_name: String,
    /// Tipo lógico del recurso: audio, video o image.
    pub media_kind: String,
    pub mime: String,
    pub size_bytes: u64,
    /// URL del protocolo asset de Tauri, habilitada solo para este archivo validado.
    pub url: String,
}

/// Evento "queue-updated": la cola completa tal como queda persistida.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueueUpdatedEvent {
    pub tasks: Vec<DownloadTask>,
}

/// Evento "task-delta": solo las tareas que cambiaron desde el último lote.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskDeltaEvent {
    pub tasks: Vec<DownloadTask>,
}

/// Calcula el porcentaje de progreso de forma segura para JSON (sin NaN/Inf).
pub fn percent_complete(downloaded_bytes: u64, total_bytes: Option<u64>, completed: bool) -> f64 {
    match total_bytes {
        Some(total) if total > 0 => {
            let ratio = downloaded_bytes.min(total) as f64 / total as f64;
            (ratio * 100.0).clamp(0.0, 100.0)
        }
        _ if completed => 100.0,
        _ => 0.0,
    }
}

/// Evento "task-progress": bytes descargados, total y porcentaje.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskProgressEvent {
    pub task_id: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: f64,
    pub status: TaskStatus,
    pub error: Option<String>,
    /// Velocidad suavizada en bytes por segundo (0 en eventos de estado).
    #[serde(default)]
    pub speed_bps: u64,
}

impl From<&DownloadTask> for TaskProgressEvent {
    fn from(task: &DownloadTask) -> Self {
        Self {
            task_id: task.id.clone(),
            downloaded_bytes: task.downloaded_bytes,
            total_bytes: task.total_bytes,
            percent: percent_complete(
                task.downloaded_bytes,
                task.total_bytes,
                matches!(task.status, TaskStatus::Completed),
            ),
            status: task.status.clone(),
            error: task.error.clone(),
            speed_bps: 0,
        }
    }
}

/// Evento "metrics-updated": métricas globales de la cola de descargas.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MetricsUpdatedEvent {
    /// Bytes por segundo suavizados en una ventana deslizante global.
    pub speed_bps: u64,
    /// Segundos estimados restantes; null si aún no se puede calcular.
    pub eta_seconds: Option<u64>,
    /// Tareas aún no terminales (en cola, descargando o pausadas).
    pub active_count: usize,
    /// Tareas completadas.
    pub completed_count: usize,
    /// Total de tareas en la cola.
    pub total_count: usize,
}

/// Evento "clipboard-url-detected": enlace compatible copiado al portapapeles.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardUrlEvent {
    pub url: String,
    pub platform: String,
}

/// Evento "clipboard-auto-enqueue-result": resultado de encolar desde el portapapeles.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardAutoEnqueueEvent {
    pub success: bool,
    pub message: String,
    pub platform: String,
}

/// Evento "window-visibility-changed": estado visible de la ventana principal.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowVisibilityEvent {
    pub visible: bool,
}

/// Evento "log" para el panel de registro de la interfaz.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LogEvent {
    pub level: String,
    pub message: String,
    pub task_id: Option<String>,
    pub timestamp: u64,
}

impl LogEvent {
    pub fn new(
        level: impl Into<String>,
        message: impl Into<String>,
        task_id: Option<&str>,
    ) -> Self {
        Self {
            level: level.into(),
            message: message.into(),
            task_id: task_id.map(str::to_string),
            timestamp: now_unix_secs(),
        }
    }
}

/// Sesión de X (cookies auth_token + ct0) para descargar perfiles completos.
/// Nunca debe serializarse al frontend ni mostrarse en registros.
#[derive(Clone, PartialEq, Eq)]
pub struct XSession {
    pub auth_token: String,
    pub ct0: String,
}

impl fmt::Debug for XSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("XSession")
            .field("auth_token", &"redactado")
            .field("ct0", &"redactado")
            .finish()
    }
}

/// Configuración local de la aplicación (config.json en app_data_dir).
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AppConfig {
    /// Refresh token de Pixiv en memoria. Se guarda en Windows Credential
    /// Manager y nunca se serializa en config.json.
    #[serde(default, skip_serializing)]
    pub pixiv_refresh_token: String,
    /// Carpeta de destino por defecto para las descargas.
    pub download_dir: String,
    /// Cookie auth_token de X en memoria (nunca se escribe en config.json).
    #[serde(default, skip_serializing)]
    pub x_auth_token: Option<String>,
    /// Cookie ct0 de X en memoria (nunca se escribe en config.json).
    #[serde(default, skip_serializing)]
    pub x_ct0: Option<String>,
    /// Máximo de descargas simultáneas (1..=8).
    #[serde(default = "default_max_concurrent_downloads")]
    pub max_concurrent_downloads: u8,
    /// Conexiones HTTP máximas por descarga (1..=16).
    #[serde(default = "default_max_connections")]
    pub max_connections_per_download: u8,
    /// Límite de velocidad en KB/s (None o 0 = ilimitado).
    #[serde(default)]
    pub speed_limit_kbps: Option<u64>,
    /// Crear subcarpetas por plataforma dentro de la carpeta de destino.
    #[serde(default = "default_true")]
    pub organize_by_platform: bool,
    /// Ocultar la ventana en la bandeja al cerrar en lugar de salir.
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    /// Monitor de portapapeles activado.
    #[serde(default)]
    pub clipboard_monitor: bool,
    /// Navegador local para cookies de yt-dlp: edge, chrome, firefox, brave.
    #[serde(default)]
    pub youtube_cookies_browser: Option<String>,
    /// Encolar automáticamente enlaces detectados en el portapapeles.
    #[serde(default = "default_true")]
    pub clipboard_auto_enqueue: bool,
    /// Mostrar notificaciones nativas de Windows.
    #[serde(default = "default_true")]
    pub notifications_enabled: bool,
    /// Calidad predeterminada de YouTube: best, 1080, 720 o audio.
    #[serde(default = "default_youtube_quality")]
    pub default_youtube_quality: String,
    /// Canal de actualizaciones: "stable" (predeterminado) o "beta".
    #[serde(default = "default_update_channel")]
    pub update_channel: String,
    /// Formato de audio predeterminado para Modo Audio: mp3, m4a, opus o flac.
    #[serde(default = "default_audio_format")]
    pub audio_format: String,
    /// Calidad/bitrate de audio predeterminado: best, 320, 192 o 128.
    #[serde(default = "default_audio_quality")]
    pub audio_quality: String,
    /// Incrustar metadatos en Modo Audio por defecto.
    #[serde(default = "default_true")]
    pub embed_metadata: bool,
    /// Incrustar carátula en Modo Audio por defecto.
    #[serde(default = "default_true")]
    pub embed_thumbnail: bool,
    /// Iniciar MediaGlass con Windows (minimizado en la bandeja).
    #[serde(default)]
    pub start_with_windows: bool,
    /// Buscar actualizaciones automáticamente al iniciar.
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    /// Idioma de la interfaz: "auto" (sistema), "es" o "en".
    #[serde(default = "default_language")]
    pub language: String,
    /// Último ancho lógico conocido de la ventana principal.
    #[serde(default = "default_window_width")]
    pub window_width: u32,
    /// Última altura lógica conocida de la ventana principal.
    #[serde(default = "default_window_height")]
    pub window_height: u32,
    /// Si la ventana principal estaba maximizada al cerrar u ocultar.
    #[serde(default)]
    pub window_maximized: bool,
    /// Extraer automáticamente archivos comprimidos al completar su descarga.
    #[serde(default)]
    pub auto_extract: bool,
    /// Eliminar los volúmenes del archivo tras una extracción verificada.
    #[serde(default)]
    pub delete_after_extract: bool,
    /// Crear una subcarpeta con el nombre del archivo para la extracción.
    #[serde(default = "default_true")]
    pub create_extract_subfolder: bool,
    /// Límite máximo de bytes extraídos en GB (1..=256).
    #[serde(default = "default_max_extract_size_gb")]
    pub max_extract_size_gb: u16,
}

/// Tamaño lógico predeterminado y mínimos seguros de la ventana principal.
pub const DEFAULT_WINDOW_WIDTH: u32 = 1080;
pub const DEFAULT_WINDOW_HEIGHT: u32 = 720;
pub const MIN_WINDOW_WIDTH: u32 = 900;
pub const MIN_WINDOW_HEIGHT: u32 = 600;
pub const MAX_WINDOW_DIMENSION: u32 = 10_000;

pub fn default_window_width() -> u32 {
    DEFAULT_WINDOW_WIDTH
}

pub fn default_window_height() -> u32 {
    DEFAULT_WINDOW_HEIGHT
}

/// Normaliza el tamaño lógico de la ventana a límites seguros.
pub fn normalize_window_size(width: u32, height: u32) -> (u32, u32) {
    (
        width.clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_DIMENSION),
        height.clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_DIMENSION),
    )
}

fn default_language() -> String {
    "auto".to_string()
}

fn default_youtube_quality() -> String {
    "best".to_string()
}

pub fn default_update_channel() -> String {
    "stable".to_string()
}

/// Normaliza el canal de actualizaciones: solo "beta" es beta; cualquier otro
/// valor (incluidas URLs o texto arbitrario) cae en "stable".
pub fn normalize_update_channel(value: &str) -> String {
    match value.trim().to_ascii_lowercase().as_str() {
        "beta" => "beta".to_string(),
        _ => "stable".to_string(),
    }
}

/// Validación estricta para comandos que cambian el canal.
pub fn validate_update_channel(value: &str) -> Result<String, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "stable" => Ok("stable".to_string()),
        "beta" => Ok("beta".to_string()),
        _ => Err("Canal de actualizaciones no válido. Usa stable o beta.".to_string()),
    }
}

pub fn default_audio_format() -> String {
    "mp3".to_string()
}

pub fn default_audio_quality() -> String {
    "best".to_string()
}

pub const AUDIO_FORMATS: &[&str] = &["mp3", "m4a", "opus", "flac"];
pub const AUDIO_QUALITIES: &[&str] = &["best", "320", "192", "128"];

/// Valida el formato de audio contra la lista blanca estricta.
pub fn validate_audio_format(value: &str) -> Result<String, String> {
    let normalized = value.trim().to_ascii_lowercase();
    if AUDIO_FORMATS.contains(&normalized.as_str()) {
        Ok(normalized)
    } else {
        Err(format!(
            "Formato de audio no válido: '{value}'. Usa mp3, m4a, opus o flac."
        ))
    }
}

/// Valida la calidad/bitrate de audio contra la lista blanca estricta.
pub fn validate_audio_quality(value: &str) -> Result<String, String> {
    let normalized = match value.trim().to_ascii_lowercase().as_str() {
        "best" => "best",
        "320" | "320k" => "320",
        "192" | "192k" => "192",
        "128" | "128k" => "128",
        _ => {
            return Err(format!(
                "Calidad de audio no válida: '{value}'. Usa best, 320, 192 o 128."
            ))
        }
    };
    if AUDIO_QUALITIES.contains(&normalized) {
        Ok(normalized.to_string())
    } else {
        Err(format!(
            "Calidad de audio no válida: '{value}'. Usa best, 320, 192 o 128."
        ))
    }
}

fn default_max_concurrent_downloads() -> u8 {
    2
}

pub fn default_max_connections() -> u8 {
    4
}

pub fn default_max_extract_size_gb() -> u16 {
    16
}

pub fn default_true() -> bool {
    true
}

impl AppConfig {
    /// Carpeta de Descargas del usuario, con alternativas razonables.
    pub fn default_download_dir() -> String {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(profile)
                .join("Downloads")
                .to_string_lossy()
                .into_owned();
        }
        if let (Some(drive), Some(path)) =
            (std::env::var_os("HOMEDRIVE"), std::env::var_os("HOMEPATH"))
        {
            let mut base = PathBuf::from(drive);
            base.push(path);
            return base.join("Downloads").to_string_lossy().into_owned();
        }
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("Descargas")
            .to_string_lossy()
            .into_owned()
    }

    /// Devuelve el refresh token solo si no está vacío.
    pub fn pixiv_token_for(&self) -> Option<&str> {
        let token = self.pixiv_refresh_token.trim();
        if token.is_empty() {
            None
        } else {
            Some(token)
        }
    }

    /// Devuelve la sesión de X solo si ambas cookies están presentes.
    pub fn x_session(&self) -> Option<XSession> {
        let auth_token = self
            .x_auth_token
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())?;
        let ct0 = self
            .x_ct0
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())?;
        Some(XSession {
            auth_token: auth_token.to_string(),
            ct0: ct0.to_string(),
        })
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            pixiv_refresh_token: String::new(),
            download_dir: Self::default_download_dir(),
            x_auth_token: None,
            x_ct0: None,
            max_concurrent_downloads: default_max_concurrent_downloads(),
            max_connections_per_download: default_max_connections(),
            speed_limit_kbps: None,
            organize_by_platform: true,
            minimize_to_tray: true,
            clipboard_monitor: false,
            youtube_cookies_browser: None,
            clipboard_auto_enqueue: true,
            notifications_enabled: true,
            default_youtube_quality: default_youtube_quality(),
            update_channel: default_update_channel(),
            audio_format: default_audio_format(),
            audio_quality: default_audio_quality(),
            embed_metadata: true,
            embed_thumbnail: true,
            start_with_windows: false,
            auto_check_updates: true,
            language: default_language(),
            window_width: default_window_width(),
            window_height: default_window_height(),
            window_maximized: false,
            auto_extract: false,
            delete_after_extract: false,
            create_extract_subfolder: true,
            max_extract_size_gb: default_max_extract_size_gb(),
        }
    }
}

fn redacted_option_state(value: &Option<String>) -> &'static str {
    if value.as_deref().is_some_and(|text| !text.trim().is_empty()) {
        "redactado"
    } else {
        "vacío"
    }
}

impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let token_state = if self.pixiv_refresh_token.is_empty() {
            "vacío"
        } else {
            "redactado"
        };
        f.debug_struct("AppConfig")
            .field("pixiv_refresh_token", &token_state)
            .field("download_dir", &self.download_dir)
            .field("x_auth_token", &redacted_option_state(&self.x_auth_token))
            .field("x_ct0", &redacted_option_state(&self.x_ct0))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_updated_event_serializes_camel_case_fields() {
        let event = MetricsUpdatedEvent {
            speed_bps: 4_200_000,
            eta_seconds: Some(45),
            active_count: 3,
            completed_count: 2,
            total_count: 5,
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["speedBps"], 4_200_000);
        assert_eq!(value["etaSeconds"], 45);
        assert_eq!(value["activeCount"], 3);
        assert_eq!(value["completedCount"], 2);
        assert_eq!(value["totalCount"], 5);
        assert!(value.get("speed_bps").is_none());
        assert!(value.get("eta_seconds").is_none());
    }

    #[test]
    fn test_update_channel_normalization_defaults_to_stable() {
        assert_eq!(normalize_update_channel("beta"), "beta");
        assert_eq!(normalize_update_channel(" BETA "), "beta");
        assert_eq!(normalize_update_channel("stable"), "stable");
        assert_eq!(normalize_update_channel("nightly"), "stable");
        assert_eq!(
            normalize_update_channel("https://evil.example/latest.json"),
            "stable"
        );
        assert_eq!(normalize_update_channel(""), "stable");
        assert!(validate_update_channel("stable").is_ok());
        assert!(validate_update_channel("beta").is_ok());
        assert!(validate_update_channel("nightly").is_err());
        assert!(validate_update_channel("https://evil.example").is_err());
        let config = AppConfig::default();
        assert_eq!(config.update_channel, "stable");
        let legacy: AppConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.update_channel, "stable");
    }

    #[test]
    fn test_audio_format_and_quality_whitelist_validation() {
        for format in ["mp3", "m4a", "opus", "flac"] {
            assert_eq!(validate_audio_format(format).unwrap(), format);
        }
        for quality in ["best", "320", "192", "128"] {
            assert_eq!(validate_audio_quality(quality).unwrap(), quality);
        }
        assert_eq!(validate_audio_quality("320K").unwrap(), "320");
        for invalid in ["exe", "wav", "mp3 --exec", "mp3;calc", "", "../mp3"] {
            assert!(
                validate_audio_format(invalid).is_err(),
                "formato inválido {invalid}"
            );
        }
        for invalid in ["999", "64", "bestk", "320 --exec", "", "../../0"] {
            assert!(
                validate_audio_quality(invalid).is_err(),
                "calidad inválida {invalid}"
            );
        }
        let config = AppConfig::default();
        assert_eq!(config.audio_format, "mp3");
        assert_eq!(config.audio_quality, "best");
        assert!(config.embed_metadata);
        assert!(config.embed_thumbnail);
    }

    #[test]
    fn window_visibility_event_serializes_visible_flag() {
        let value = serde_json::to_value(WindowVisibilityEvent { visible: false }).unwrap();
        assert_eq!(value["visible"], false);
        assert_eq!(EVENT_WINDOW_VISIBILITY_CHANGED, "window-visibility-changed");
    }

    #[test]
    fn config_debug_redacts_refresh_token() {
        let config = AppConfig {
            pixiv_refresh_token: "token-ultra-secreto-123".to_string(),
            download_dir: "D:\\Descargas".to_string(),
            x_auth_token: None,
            x_ct0: None,
            ..AppConfig::default()
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains("token-ultra-secreto-123"));
        assert!(debug.contains("redactado"));
    }

    #[test]
    fn config_debug_redacts_x_session_cookies() {
        let config = AppConfig {
            pixiv_refresh_token: "pixiv-secreto".to_string(),
            download_dir: "D:\\Descargas".to_string(),
            x_auth_token: Some("x-auth-token-super-secreto".to_string()),
            x_ct0: Some("x-ct0-super-secreto".to_string()),
            ..AppConfig::default()
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains("x-auth-token-super-secreto"));
        assert!(!debug.contains("x-ct0-super-secreto"));
        assert!(!debug.contains("pixiv-secreto"));
        assert!(debug.contains("x_auth_token"));
        assert!(debug.contains("x_ct0"));
        assert!(config.x_session().is_some());
    }

    #[test]
    fn x_session_requires_both_cookies() {
        let mut config = AppConfig::default();
        assert!(config.x_session().is_none());
        config.x_auth_token = Some("solo-auth".to_string());
        assert!(config.x_session().is_none());
        config.x_ct0 = Some("  ".to_string());
        assert!(config.x_session().is_none());
        config.x_ct0 = Some("ct0-valor".to_string());
        let session = config.x_session().expect("ambas cookies presentes");
        assert_eq!(session.auth_token, "solo-auth");
        assert_eq!(session.ct0, "ct0-valor");
        let debug = format!("{session:?}");
        assert!(!debug.contains("solo-auth"));
        assert!(!debug.contains("ct0-valor"));
    }

    #[test]
    fn failed_status_serializes_reason() {
        let status = TaskStatus::Failed("sin conexión".to_string());
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["state"], "failed");
        assert_eq!(json["reason"], "sin conexión");
        let roundtrip: TaskStatus = serde_json::from_value(json).unwrap();
        assert_eq!(roundtrip, status);
    }

    #[test]
    fn ugoira_post_process_roundtrips_through_json() {
        let process = PostProcess::UgoiraToGif {
            frames: vec![UgoiraFrame {
                file: "000000.jpg".to_string(),
                delay_ms: 80,
            }],
            output_gif_path: "C:/Descargas/anim.gif".to_string(),
        };
        let json = serde_json::to_value(&process).unwrap();
        assert_eq!(json["type"], "ugoira_to_gif");
        assert_eq!(json["frames"][0]["file"], "000000.jpg");
        assert_eq!(json["frames"][0]["delay_ms"], 80);
        assert_eq!(json["output_gif_path"], "C:/Descargas/anim.gif");

        let roundtrip: PostProcess = serde_json::from_value(json).unwrap();
        assert_eq!(roundtrip, process);
    }

    #[test]
    fn part_path_keeps_original_extension() {
        let path = part_path_for(Path::new("C:\\Descargas\\foto.jpg"));
        assert_eq!(path, PathBuf::from("C:\\Descargas\\foto.jpg.part"));
    }

    #[test]
    fn percent_is_safe_when_total_is_unknown() {
        assert_eq!(percent_complete(50, None, false), 0.0);
        assert_eq!(percent_complete(50, None, true), 100.0);
        assert_eq!(percent_complete(50, Some(200), false), 25.0);
        assert_eq!(percent_complete(250, Some(200), false), 100.0);
    }

    #[test]
    fn auto_check_updates_defaults_to_true_and_roundtrips() {
        let config = AppConfig::default();
        assert!(config.auto_check_updates);
        let json = serde_json::to_value(&config).unwrap();
        assert_eq!(json["auto_check_updates"], true);
        let legacy: AppConfig = serde_json::from_value(serde_json::json!({
            "pixiv_refresh_token": "",
            "download_dir": ""
        }))
        .unwrap();
        assert!(legacy.auto_check_updates);
    }

    #[test]
    fn app_config_serialization_never_includes_credentials() {
        let config = AppConfig {
            pixiv_refresh_token: "pixiv-token-super-secreto".to_string(),
            x_auth_token: Some("x-auth-super-secreto".to_string()),
            x_ct0: Some("x-ct0-super-secreto".to_string()),
            ..AppConfig::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        assert!(!json.contains("pixiv-token-super-secreto"));
        assert!(!json.contains("x-auth-super-secreto"));
        assert!(!json.contains("x-ct0-super-secreto"));
        assert!(!json.contains("pixiv_refresh_token"));
        assert!(!json.contains("x_auth_token"));
        assert!(!json.contains("x_ct0"));
        let value = serde_json::to_value(&config).unwrap();
        assert!(value.get("pixiv_refresh_token").is_none());
        assert!(value.get("x_auth_token").is_none());
        assert!(value.get("x_ct0").is_none());
    }
}
