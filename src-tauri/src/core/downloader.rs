//! Motor de descargas en streaming, pausable y resiliente.
//!
//! Cada archivo se escribe en <destino>.part. Al reanudar se envía
//! Range: bytes=<tamaño actual>- y se continúa solo si el servidor responde
//! 206 Partial Content; ante un 200 OK se trunca y se reinicia. Al completar
//! se hace flush + sync y se renombra el .part al nombre final.

use std::collections::{HashMap, VecDeque};
use std::fs::File as StdFile;
use std::io::{BufWriter, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use gif::{Encoder as GifEncoder, Frame as GifFrame, Repeat as GifRepeat};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT_ENCODING, CONTENT_RANGE, RANGE};
use reqwest::StatusCode;
use tauri::{AppHandle, Emitter};
use tauri_plugin_notification::NotificationExt;
use tokio::fs::{self, File, OpenOptions};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch, Semaphore};
use tokio::task::JoinSet;
use url::Url;
use zip::ZipArchive;

use crate::core::queue::{DownloadingProgress, GroupCompletion, QueueControl, QueueManager};
use crate::core::task_delta::queue_task_delta;
use crate::ffmpeg::ensure_ffmpeg;
use crate::models::{
    part_path_for, validate_audio_format, validate_audio_quality, DownloadTask, LogEvent,
    MetricsUpdatedEvent, PostProcess, QueueUpdatedEvent, TaskProgressEvent, UgoiraFrame, EVENT_LOG,
    EVENT_METRICS_UPDATED, EVENT_QUEUE_UPDATED, EVENT_TASK_PROGRESS,
};
use crate::providers::ytdlp::{
    ensure_yt_dlp, friendly_ytdlp_error, is_browser_cookie_error, is_ytdlp_platform,
    parse_yt_dlp_progress_line, yt_dlp_audio_download_args, yt_dlp_download_args,
    yt_dlp_native_audio_fallback_args, yt_dlp_process, YouTubeQuality, COOKIE_FALLBACK_WARNING,
};

/// Número máximo de reintentos automáticos tras el intento inicial.
/// Con la base de 2 s, las esperas son 2 s, 4 s y 8 s.
pub const MAX_RETRIES: u32 = 3;
/// Base del backoff exponencial en segundos.
pub const RETRY_BASE_DELAY_SECS: u64 = 2;

const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// Cadencia estable del evento global de velocidad/ETA.
const METRICS_EMIT_INTERVAL: Duration = Duration::from_millis(500);
/// Ventana deslizante para la velocidad global en bytes por segundo.
const SPEED_WINDOW: Duration = Duration::from_secs(12);
/// Ventana deslizante para archivos completados por segundo (ETA).
const COMPLETION_WINDOW: Duration = Duration::from_secs(30);
/// Agrupa muestras de bytes muy cercanas para acotar la memoria de la ventana.
const BYTE_SAMPLE_COALESCE: Duration = Duration::from_millis(100);
const MIN_SPEED_ELAPSED_SECS: f64 = 0.25;
/// Umbral para usar ETA por bytes cuando solo queda un archivo grande.
const LARGE_SINGLE_FILE_THRESHOLD_BYTES: u64 = 5 * 1024 * 1024;
/// Límite absoluto de descargas simultáneas (AppConfig permite 1..=4).
const MAX_CONCURRENT_DOWNLOADS: usize = 8;

/// Preferencia global de notificaciones nativas (sincronizada desde AppConfig).
static NOTIFICATIONS_ENABLED: AtomicBool = AtomicBool::new(true);

/// Actualiza si se deben mostrar notificaciones nativas de Windows.
pub fn set_notifications_enabled(enabled: bool) {
    NOTIFICATIONS_ENABLED.store(enabled, Ordering::Relaxed);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Completed,
    Skipped,
    Paused,
    Stopped,
    Failed,
    Cancelled,
}

#[derive(Debug)]
struct DownloadError {
    message: String,
    retryable: bool,
    /// El fallo de yt-dlp parece provenir de la lectura de cookies del navegador.
    cookie_failure: bool,
}

impl DownloadError {
    fn retryable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
            cookie_failure: false,
        }
    }

    fn fatal(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
            cookie_failure: false,
        }
    }
}

/// Métricas globales de la cola: velocidad por ventana deslizante y ETA.
///
/// La velocidad se calcula con los bytes descargados en los últimos 12 s y no
/// se reinicia al pasar de un archivo a otro. El ETA usa archivos completados
/// por segundo en los últimos 30 s (sin contar los omitidos) salvo cuando solo
/// queda un archivo grande en curso, donde usa bytes restantes / velocidad.
#[derive(Debug, Default)]
struct MetricsTracker {
    byte_samples: VecDeque<(Instant, u64)>,
    completion_samples: VecDeque<Instant>,
    first_activity: Option<Instant>,
    speed_bps: u64,
    eta_seconds: Option<u64>,
}

impl MetricsTracker {
    fn new() -> Self {
        Self::default()
    }

    /// Reinicio limpio al pausar el motor o quedarse sin tareas pendientes.
    fn reset(&mut self) {
        self.byte_samples.clear();
        self.completion_samples.clear();
        self.first_activity = None;
        self.speed_bps = 0;
        self.eta_seconds = None;
    }

    fn prune_bytes(&mut self, now: Instant) {
        while let Some((timestamp, _)) = self.byte_samples.front().copied() {
            if now.saturating_duration_since(timestamp) > SPEED_WINDOW {
                self.byte_samples.pop_front();
            } else {
                break;
            }
        }
    }

    fn prune_completions(&mut self, now: Instant) {
        while let Some(timestamp) = self.completion_samples.front().copied() {
            if now.saturating_duration_since(timestamp) > COMPLETION_WINDOW {
                self.completion_samples.pop_front();
            } else {
                break;
            }
        }
    }

    fn record_bytes(&mut self, bytes: u64, now: Instant) {
        if bytes == 0 {
            return;
        }
        self.first_activity.get_or_insert(now);
        if let Some((last_at, last_bytes)) = self.byte_samples.back_mut() {
            if now.saturating_duration_since(*last_at) < BYTE_SAMPLE_COALESCE {
                *last_bytes = last_bytes.saturating_add(bytes);
                self.prune_bytes(now);
                return;
            }
        }
        self.byte_samples.push_back((now, bytes));
        self.prune_bytes(now);
    }

    /// Registra un archivo completado de verdad; los omitidos no se registran.
    fn record_file_completed(&mut self, now: Instant) {
        self.completion_samples.push_back(now);
        self.prune_completions(now);
    }

    fn speed_bps_at(&mut self, now: Instant) -> u64 {
        self.prune_bytes(now);
        let Some(started) = self.first_activity else {
            return self.speed_bps;
        };
        let elapsed = now.saturating_duration_since(started).min(SPEED_WINDOW);
        let seconds = elapsed.as_secs_f64().max(MIN_SPEED_ELAPSED_SECS);
        let bytes: u64 = self.byte_samples.iter().map(|(_, sample)| *sample).sum();
        if bytes > 0 {
            let computed = (bytes as f64 / seconds).round() as u64;
            if computed > 0 {
                self.speed_bps = computed;
            }
        }
        // Mientras la cola siga activa se conserva la última velocidad válida;
        // solo reset() la devuelve a 0 al pausar o terminar.
        self.speed_bps
    }

    fn files_per_second_at(&mut self, now: Instant) -> f64 {
        self.prune_completions(now);
        let Some(first) = self.completion_samples.front().copied() else {
            return 0.0;
        };
        let elapsed = now.saturating_duration_since(first).as_secs_f64();
        let span = elapsed.clamp(1.0, COMPLETION_WINDOW.as_secs_f64());
        self.completion_samples.len() as f64 / span
    }

    fn eta_seconds_at(
        &mut self,
        now: Instant,
        remaining_tasks: usize,
        downloading: Option<DownloadingProgress>,
    ) -> Option<u64> {
        let speed = self.speed_bps_at(now);
        if remaining_tasks == 0 {
            self.eta_seconds = None;
            return None;
        }
        if remaining_tasks == 1 {
            if let Some(progress) = downloading {
                if let Some(total) = progress.total_bytes {
                    if total > LARGE_SINGLE_FILE_THRESHOLD_BYTES
                        && progress.downloaded_bytes < total
                        && speed > 0
                    {
                        let remaining = total - progress.downloaded_bytes;
                        let eta = ((remaining as f64) / (speed as f64)).ceil().max(1.0) as u64;
                        self.eta_seconds = Some(eta);
                        return self.eta_seconds;
                    }
                }
            }
        }
        let rate = self.files_per_second_at(now);
        if rate > 0.0 {
            let eta = ((remaining_tasks as f64) / rate).ceil().max(1.0) as u64;
            self.eta_seconds = Some(eta);
        }
        self.eta_seconds
    }
}

fn lock_metrics(metrics: &Arc<StdMutex<MetricsTracker>>) -> MutexGuard<'_, MetricsTracker> {
    metrics
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn emit_metrics_event(app: &AppHandle, event: MetricsUpdatedEvent) {
    let _ = app.emit(EVENT_METRICS_UPDATED, event);
}

/// Emite métricas globales cada 500 ms mientras el motor esté Running con
/// tareas pendientes. Al pausar o quedar vacío resetea y emite un reset.
async fn run_metrics_emitter(
    app: AppHandle,
    queue: Arc<QueueManager>,
    mut control: watch::Receiver<QueueControl>,
    metrics: Arc<StdMutex<MetricsTracker>>,
) {
    let mut interval = tokio::time::interval(METRICS_EMIT_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut was_active = false;

    loop {
        tokio::select! {
            changed = control.changed() => {
                if changed.is_err() {
                    break;
                }
                let state = *control.borrow_and_update();
                if state != QueueControl::Running {
                    let summary = queue.metrics_snapshot().await;
                    lock_metrics(&metrics).reset();
                    if was_active {
                        emit_metrics_event(&app, MetricsUpdatedEvent {
                            speed_bps: 0,
                            eta_seconds: None,
                            active_count: summary.active_count,
                            completed_count: summary.completed_count,
                            total_count: summary.total_count,
                        });
                        was_active = false;
                    }
                }
            }
            _ = interval.tick() => {
                let state = *control.borrow();
                let summary = queue.metrics_snapshot().await;
                if state == QueueControl::Running && summary.active_count > 0 {
                    let now = Instant::now();
                    let (speed_bps, eta_seconds) = {
                        let mut tracker = lock_metrics(&metrics);
                        let speed = tracker.speed_bps_at(now);
                        let eta = tracker.eta_seconds_at(now, summary.active_count, summary.downloading);
                        (speed, eta)
                    };
                    emit_metrics_event(&app, MetricsUpdatedEvent {
                        speed_bps,
                        eta_seconds,
                        active_count: summary.active_count,
                        completed_count: summary.completed_count,
                        total_count: summary.total_count,
                    });
                    was_active = true;
                } else {
                    lock_metrics(&metrics).reset();
                    if was_active {
                        emit_metrics_event(&app, MetricsUpdatedEvent {
                            speed_bps: 0,
                            eta_seconds: None,
                            active_count: summary.active_count,
                            completed_count: summary.completed_count,
                            total_count: summary.total_count,
                        });
                        was_active = false;
                    }
                }
            }
        }
    }
}

/// Limitador token-bucket para el tope de ancho de banda (KB/s).
#[derive(Debug)]
struct TokenBucket {
    rate_bps: f64,
    capacity: f64,
    tokens: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(limit_kbps: u64, now: Instant) -> Option<Self> {
        if limit_kbps == 0 {
            return None;
        }
        let rate_bps = limit_kbps as f64 * 1024.0;
        Some(Self {
            rate_bps,
            capacity: rate_bps,
            tokens: rate_bps,
            last_refill: now,
        })
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last_refill);
        if !elapsed.is_zero() {
            self.tokens = (self.tokens + elapsed.as_secs_f64() * self.rate_bps).min(self.capacity);
            self.last_refill = now;
        } else if now > self.last_refill {
            self.last_refill = now;
        }
    }

    /// Descuenta bytes del bucket y devuelve cuánto hay que esperar.
    fn take(&mut self, bytes: u64, now: Instant) -> Duration {
        if now < self.last_refill {
            self.last_refill = now;
        }
        self.refill(now);
        self.tokens -= bytes as f64;
        if self.tokens >= 0.0 {
            return Duration::ZERO;
        }
        let wait = Duration::from_secs_f64((-self.tokens) / self.rate_bps);
        self.tokens = 0.0;
        self.last_refill = now + wait;
        wait
    }
}

/// Pausa de cortesía por host para evitar rate-limit (por ejemplo Pixiv).
#[derive(Debug, Default)]
struct HostCourtesyGate {
    next_allowed: StdMutex<HashMap<String, Instant>>,
}

impl HostCourtesyGate {
    async fn wait_for_task(&self, task: &DownloadTask) {
        let delay = Duration::from_millis(task.courtesy_delay_ms);
        if delay.is_zero() {
            return;
        }
        let host = Url::parse(&task.url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
            .unwrap_or_else(|| task.provider.trim().to_ascii_lowercase());
        let wait = {
            let mut slots = self
                .next_allowed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = Instant::now();
            let reserved = slots
                .get(&host)
                .copied()
                .filter(|slot| *slot > now)
                .unwrap_or(now);
            slots.insert(host, reserved + delay);
            reserved.saturating_duration_since(now)
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

fn notify_group_completed(app: &AppHandle, completion: &GroupCompletion) {
    let file_word = if completion.completed_count == 1 {
        "archivo"
    } else {
        "archivos"
    };
    let body = format!(
        "{} ({} {})",
        completion.group_title, completion.completed_count, file_word
    );
    if let Err(error) = app
        .notification()
        .builder()
        .title("MediaGlass — Lote completado")
        .body(body)
        .show()
    {
        emit_log(
            app,
            "warn",
            format!("No se pudo mostrar la notificación nativa: {error}"),
            None,
        );
    }
}

/// Emite queue-updated con la cola completa.
pub fn emit_queue(app: &AppHandle, tasks: &[DownloadTask]) {
    let _ = app.emit(
        EVENT_QUEUE_UPDATED,
        QueueUpdatedEvent {
            tasks: tasks.to_vec(),
        },
    );
}

/// Emite task-progress a partir de una tarea y encola el delta coalescido.
pub fn emit_progress(app: &AppHandle, task: &DownloadTask) {
    let _ = app.emit(EVENT_TASK_PROGRESS, TaskProgressEvent::from(task));
    queue_task_delta(app, std::slice::from_ref(task));
}

/// Emite una entrada para el panel de registro.
pub fn emit_log(app: &AppHandle, level: &str, message: impl Into<String>, task_id: Option<&str>) {
    let _ = app.emit(EVENT_LOG, LogEvent::new(level, message, task_id));
}

async fn emit_queue_snapshot(app: &AppHandle, queue: &QueueManager) {
    let tasks = queue.snapshot().await;
    emit_queue(app, &tasks);
}

fn build_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn reqwest_error_text(error: reqwest::Error) -> String {
    // without_url evita filtrar tokens/query params de la URL en logs y errores.
    error.without_url().to_string().replace('\n', " ")
}

fn is_retryable_status(status: StatusCode) -> bool {
    status.is_server_error()
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS | StatusCode::TOO_EARLY
        )
}

/// Espera exponencial entre reintentos: 2 s, 4 s, 8 s...
pub fn retry_backoff(retry_number: u32) -> Duration {
    let exponent = retry_number.clamp(1, 10) - 1;
    Duration::from_secs(RETRY_BASE_DELAY_SECS.saturating_mul(1u64 << exponent))
}

/// Interpreta "bytes <inicio>-<fin>/<total>" (total puede ser "*").
fn parse_content_range(value: &str) -> Option<(u64, Option<u64>)> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, _end) = range.split_once('-')?;
    let start = start.trim().parse::<u64>().ok()?;
    let total = match total.trim() {
        "*" => None,
        other => Some(other.parse::<u64>().ok()?),
    };
    Some((start, total))
}

/// Interpreta "bytes */<total>" de una respuesta 416.
fn parse_unsatisfied_total(value: &str) -> Option<u64> {
    let rest = value.trim().strip_prefix("bytes */")?;
    rest.trim().parse::<u64>().ok()
}

/// Devuelve Paused/Stopped si el control reactivo ya no está en Running.
fn non_running_outcome(control: &watch::Receiver<QueueControl>) -> Option<Outcome> {
    match *control.borrow() {
        QueueControl::Running => None,
        QueueControl::Paused => Some(Outcome::Paused),
        QueueControl::Stopped => Some(Outcome::Stopped),
    }
}

/// Arma las cabeceras de la petición a partir de las cabeceras de la tarea.
fn build_headers(task: &DownloadTask) -> Result<HeaderMap, DownloadError> {
    let mut headers = HeaderMap::new();
    for (header_name, header_value) in &task.headers {
        let name = HeaderName::from_bytes(header_name.as_bytes()).map_err(|error| {
            DownloadError::fatal(format!(
                "Nombre de cabecera inválido '{header_name}': {error}"
            ))
        })?;
        let value = HeaderValue::from_str(header_value).map_err(|error| {
            DownloadError::fatal(format!(
                "Valor inválido para la cabecera '{header_name}': {error}"
            ))
        })?;
        headers.insert(name, value);
    }
    Ok(headers)
}

/// Renombra el .part al archivo final, reemplazando uno anterior si existe.
async fn finalize_part(part_path: &Path, final_path: &Path) -> Result<(), String> {
    match fs::remove_file(final_path).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "No se pudo reemplazar '{}': {error}",
                final_path.display()
            ));
        }
    }
    fs::rename(part_path, final_path).await.map_err(|error| {
        format!(
            "No se pudo renombrar '{}' a '{}': {error}",
            part_path.display(),
            final_path.display()
        )
    })
}

/// Emite task-progress incluyendo la velocidad suavizada en bytes por segundo.
fn emit_progress_with_speed(app: &AppHandle, task: &DownloadTask, speed_bps: u64) {
    let mut event = TaskProgressEvent::from(task);
    event.speed_bps = speed_bps;
    let _ = app.emit(EVENT_TASK_PROGRESS, event);
    queue_task_delta(app, std::slice::from_ref(task));
}

/// Devuelve (tamaño, nombre) si el archivo final de la tarea ya existe con
/// contenido. Para Ugoira se comprueba el GIF final; para el resto, dest_path.
fn existing_file_to_skip(task: &DownloadTask) -> Option<(u64, String)> {
    let candidate = match &task.post_process {
        Some(PostProcess::UgoiraToGif {
            output_gif_path, ..
        }) => PathBuf::from(output_gif_path),
        None => PathBuf::from(&task.dest_path),
    };
    let metadata = std::fs::metadata(&candidate).ok()?;
    if !metadata.is_file() || metadata.len() == 0 {
        return None;
    }
    let name = candidate
        .file_name()
        .map(|value| value.to_string_lossy().trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| task.file_name.clone());
    Some((metadata.len(), name))
}

fn skipped_log_message(file_name: &str) -> String {
    format!("⏭️ Omitido (ya existe): {file_name}")
}

fn cancellation_requested(cancel: &watch::Receiver<bool>) -> bool {
    *cancel.borrow()
}

/// Detiene una descarga cancelada: elimina el .part pendiente y lo registra.
async fn cancel_task_cleanup(task: &DownloadTask, app: &AppHandle) -> Outcome {
    let part_path = part_path_for(Path::new(&task.dest_path));
    let _ = fs::remove_file(&part_path).await;
    emit_log(
        app,
        "info",
        format!("Descarga cancelada: {}", task.file_name),
        Some(&task.id),
    );
    Outcome::Cancelled
}

/// Limpia archivos ya finalizados de una tarea cancelada (p. ej. ZIP/GIF Ugoira).
async fn cancel_finalized_paths(paths: &[&Path], task: &DownloadTask, app: &AppHandle) -> Outcome {
    for path in paths {
        let _ = fs::remove_file(path).await;
    }
    emit_log(
        app,
        "info",
        format!("Descarga cancelada: {}", task.file_name),
        Some(&task.id),
    );
    Outcome::Cancelled
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackoffOutcome {
    Running,
    Paused,
    Stopped,
    Cancelled,
}

/// Inicia el motor de descargas en segundo plano con concurrencia acotada.
///
/// Respeta el estado reactivo de control: en Paused no reclama tareas nuevas y
/// las activas se pausan entre chunks; en Stopped termina. Usa un Semaphore
/// como límite absoluto (1..=8) y aplica la pausa de cortesía por host.
pub async fn run_download_worker(
    queue: Arc<QueueManager>,
    control: watch::Receiver<QueueControl>,
    app: AppHandle,
    max_concurrency: watch::Receiver<u8>,
    speed_limit_kbps: Arc<AtomicU64>,
) {
    let metrics = Arc::new(StdMutex::new(MetricsTracker::new()));
    let emitter = tokio::spawn(run_metrics_emitter(
        app.clone(),
        Arc::clone(&queue),
        control.clone(),
        Arc::clone(&metrics),
    ));
    run_download_loop(
        queue,
        control,
        app,
        metrics,
        max_concurrency,
        speed_limit_kbps,
    )
    .await;
    emitter.abort();
}

async fn run_download_loop(
    queue: Arc<QueueManager>,
    mut control: watch::Receiver<QueueControl>,
    app: AppHandle,
    metrics: Arc<StdMutex<MetricsTracker>>,
    mut max_concurrency: watch::Receiver<u8>,
    speed_limit_kbps: Arc<AtomicU64>,
) {
    let client = build_http_client();
    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS));
    let host_gate = Arc::new(HostCourtesyGate::default());
    let mut tasks: JoinSet<()> = JoinSet::new();
    emit_log(&app, "info", "Motor de descargas iniciado.", None);

    loop {
        let control_state = *control.borrow();
        if matches!(control_state, QueueControl::Stopped) {
            break;
        }
        let max_now = (*max_concurrency.borrow()).clamp(1, MAX_CONCURRENT_DOWNLOADS as u8) as usize;
        let can_claim = matches!(control_state, QueueControl::Running) && tasks.len() < max_now;

        if can_claim {
            let permit = match Arc::clone(&semaphore).try_acquire_owned() {
                Ok(permit) => permit,
                Err(_) => {
                    if let Some(Err(error)) = tasks.join_next().await {
                        emit_log(
                            &app,
                            "error",
                            format!("Tarea de descarga terminó inesperadamente: {error}"),
                            None,
                        );
                    }
                    continue;
                }
            };

            if let Some(task) = queue.claim_next().await {
                let mut cancel = queue.cancellation_receiver(&task.id).await;
                if *cancel.borrow() {
                    queue.clear_cancellation(&task.id).await;
                    drop(permit);
                    continue;
                }

                emit_progress(&app, &task);
                emit_log(
                    &app,
                    "info",
                    format!("Iniciando descarga: {}", task.file_name),
                    Some(&task.id),
                );

                let task_queue = Arc::clone(&queue);
                let task_app = app.clone();
                let task_metrics = Arc::clone(&metrics);
                let task_client = client.clone();
                let task_host_gate = Arc::clone(&host_gate);
                let task_speed_limit = Arc::clone(&speed_limit_kbps);
                let mut task_control = control.clone();
                tasks.spawn(async move {
                    let _permit = permit;
                    wait_for_host_courtesy(&task_host_gate, &task).await;
                    let outcome = run_task_with_retries(
                        &task_client,
                        &task_queue,
                        &task,
                        &mut task_control,
                        &mut cancel,
                        &task_app,
                        &task_metrics,
                        &task_speed_limit,
                    )
                    .await;
                    task_queue.clear_cancellation(&task.id).await;
                    if outcome == Outcome::Completed {
                        // Los archivos omitidos (Outcome::Skipped) no cuentan para el ritmo.
                        lock_metrics(&task_metrics).record_file_completed(Instant::now());
                    }
                });
                continue;
            }

            drop(permit);
            if tasks.is_empty() {
                // Sin tareas reclamables ni activas: la cola quedó sin pendientes.
                lock_metrics(&metrics).reset();
            }
            tokio::select! {
                _ = queue.notified() => {}
                changed = control.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
                changed = max_concurrency.changed() => {
                    if changed.is_err() {}
                }
                Some(result) = tasks.join_next(), if !tasks.is_empty() => {
                    if let Err(error) = result {
                        emit_log(
                            &app,
                            "error",
                            format!("Tarea de descarga terminó inesperadamente: {error}"),
                            None,
                        );
                    }
                }
            }
            continue;
        }

        if tasks.is_empty() {
            match control_state {
                QueueControl::Stopped => break,
                QueueControl::Paused => {
                    if control.changed().await.is_err() {
                        break;
                    }
                }
                QueueControl::Running => {
                    tokio::select! {
                        _ = queue.notified() => {}
                        changed = control.changed() => {
                            if changed.is_err() {
                                break;
                            }
                        }
                        changed = max_concurrency.changed() => {
                            if changed.is_err() {}
                        }
                    }
                }
            }
            continue;
        }

        // Hay tareas activas pero no se pueden reclamar más (pausa, límite o ajustes).
        tokio::select! {
            Some(result) = tasks.join_next() => {
                if let Err(error) = result {
                    emit_log(
                        &app,
                        "error",
                        format!("Tarea de descarga terminó inesperadamente: {error}"),
                        None,
                    );
                }
            }
            changed = control.changed() => {
                if changed.is_err() {
                    break;
                }
            }
            changed = max_concurrency.changed() => {
                if changed.is_err() {}
            }
        }
    }

    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
}

async fn wait_for_host_courtesy(gate: &HostCourtesyGate, task: &DownloadTask) {
    gate.wait_for_task(task).await;
}

/// Ejecuta una tarea con reintentos y backoff exponencial (2 s, 4 s, 8 s).
#[allow(clippy::too_many_arguments)]
async fn run_task_with_retries(
    client: &reqwest::Client,
    queue: &QueueManager,
    task: &DownloadTask,
    control: &mut watch::Receiver<QueueControl>,
    cancel: &mut watch::Receiver<bool>,
    app: &AppHandle,
    metrics: &Arc<StdMutex<MetricsTracker>>,
    speed_limit_kbps: &Arc<AtomicU64>,
) -> Outcome {
    let mut retries_done = 0u32;

    loop {
        if cancellation_requested(cancel) {
            return cancel_task_cleanup(task, app).await;
        }
        if let Some(outcome) = non_running_outcome(control) {
            let _ = pause_and_persist(queue, &task.id, outcome, app).await;
            return outcome;
        }

        match download_once(
            client,
            queue,
            task,
            control,
            cancel,
            app,
            metrics,
            speed_limit_kbps,
        )
        .await
        {
            Ok(outcome) => return outcome,
            Err(error) => {
                if cancellation_requested(cancel) {
                    return cancel_task_cleanup(task, app).await;
                }
                // Si la pausa ocurrió mientras fallaba la red, prevalece la pausa.
                if let Some(outcome) = non_running_outcome(control) {
                    let _ = pause_and_persist(queue, &task.id, outcome, app).await;
                    return outcome;
                }

                if !error.retryable || retries_done >= MAX_RETRIES {
                    let reason = if error.retryable {
                        format!("{} (después de {} reintentos)", error.message, retries_done)
                    } else {
                        error.message.clone()
                    };
                    finish_failed(queue, task, &reason, app).await;
                    return Outcome::Failed;
                }

                retries_done += 1;
                let delay = retry_backoff(retries_done);
                match queue
                    .mark_retrying(&task.id, retries_done, &error.message)
                    .await
                {
                    Ok(Some(updated)) => emit_progress(app, &updated),
                    Ok(None) => {}
                    Err(save_error) => emit_log(
                        app,
                        "error",
                        format!("No se pudo guardar queue.json: {save_error}"),
                        Some(&task.id),
                    ),
                }
                emit_log(
                    app,
                    "warn",
                    format!(
                        "Reintento {}/{} en {} s para '{}': {}",
                        retries_done,
                        MAX_RETRIES,
                        delay.as_secs(),
                        task.file_name,
                        error.message
                    ),
                    Some(&task.id),
                );

                match wait_backoff(delay, control, cancel).await {
                    BackoffOutcome::Running => continue,
                    BackoffOutcome::Paused => {
                        let _ = pause_and_persist(queue, &task.id, Outcome::Paused, app).await;
                        return Outcome::Paused;
                    }
                    BackoffOutcome::Stopped => {
                        let _ = pause_and_persist(queue, &task.id, Outcome::Stopped, app).await;
                        return Outcome::Stopped;
                    }
                    BackoffOutcome::Cancelled => {
                        return cancel_task_cleanup(task, app).await;
                    }
                }
            }
        }
    }
}

/// Espera el backoff, pero reacciona de inmediato a Paused/Stopped/cancelación.
async fn wait_backoff(
    delay: Duration,
    control: &mut watch::Receiver<QueueControl>,
    cancel: &mut watch::Receiver<bool>,
) -> BackoffOutcome {
    let delay_future = tokio::time::sleep(delay);
    tokio::pin!(delay_future);

    loop {
        if *cancel.borrow() {
            return BackoffOutcome::Cancelled;
        }
        let state = *control.borrow_and_update();
        match state {
            QueueControl::Stopped => return BackoffOutcome::Stopped,
            QueueControl::Paused => return BackoffOutcome::Paused,
            QueueControl::Running => {}
        }
        tokio::select! {
            _ = &mut delay_future => return BackoffOutcome::Running,
            changed = control.changed() => {
                if changed.is_err() {
                    return BackoffOutcome::Stopped;
                }
            }
            changed = cancel.changed() => {
                if changed.is_err() || *cancel.borrow() {
                    return BackoffOutcome::Cancelled;
                }
            }
        }
    }
}

/// Realiza un solo intento de descarga (sin reintentos).
#[allow(clippy::too_many_arguments)]
async fn download_once(
    client: &reqwest::Client,
    queue: &QueueManager,
    task: &DownloadTask,
    control: &mut watch::Receiver<QueueControl>,
    cancel: &mut watch::Receiver<bool>,
    app: &AppHandle,
    metrics: &Arc<StdMutex<MetricsTracker>>,
    speed_limit_kbps: &Arc<AtomicU64>,
) -> Result<Outcome, DownloadError> {
    if cancellation_requested(cancel) {
        return Ok(cancel_task_cleanup(task, app).await);
    }

    // Si el archivo final ya existe con contenido, no se vuelve a descargar.
    if let Some((size, name)) = existing_file_to_skip(task) {
        emit_log(app, "info", skipped_log_message(&name), Some(&task.id));
        finish_completed(queue, task, size, Some(size), app).await;
        return Ok(Outcome::Skipped);
    }

    if let Some(outcome) = non_running_outcome(control) {
        return pause_and_persist(queue, &task.id, outcome, app).await;
    }

    let final_path = PathBuf::from(&task.dest_path);
    let Some(parent) = final_path.parent() else {
        return Err(DownloadError::fatal(
            "La ruta de destino no tiene carpeta padre.".to_string(),
        ));
    };
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent).await.map_err(|error| {
            DownloadError::fatal(format!(
                "No se pudo crear la carpeta '{}': {error}",
                parent.display()
            ))
        })?;
    }

    if is_ytdlp_platform(&task.provider) {
        return download_youtube_once(task, queue, control, cancel, app, metrics, speed_limit_kbps)
            .await;
    }

    let part_path = part_path_for(&final_path);
    let existing = match fs::metadata(&part_path).await {
        Ok(metadata) if metadata.is_file() => metadata.len(),
        Ok(_) => {
            return Err(DownloadError::fatal(format!(
                "'{}' existe y no es un archivo.",
                part_path.display()
            )));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => {
            return Err(DownloadError::fatal(format!(
                "No se pudo inspeccionar '{}': {error}",
                part_path.display()
            )));
        }
    };

    let mut headers = build_headers(task)?;
    if !headers.contains_key(ACCEPT_ENCODING) {
        // Evita compresión transparente para que Range y los bytes coincidan.
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    }
    if existing > 0 {
        let range = HeaderValue::from_str(&format!("bytes={existing}-")).map_err(|error| {
            DownloadError::fatal(format!("No se pudo construir la cabecera Range: {error}"))
        })?;
        headers.insert(RANGE, range);
    }

    // Enviar la petición, cancelándola limpiamente si llega una pausa o cancelación.
    let response = loop {
        if cancellation_requested(cancel) {
            return Ok(cancel_task_cleanup(task, app).await);
        }
        if let Some(outcome) = non_running_outcome(control) {
            return pause_and_persist(queue, &task.id, outcome, app).await;
        }
        tokio::select! {
            biased;
            changed = control.changed() => {
                if changed.is_err() {
                    return pause_and_persist(queue, &task.id, Outcome::Stopped, app).await;
                }
            }
            changed = cancel.changed() => {
                if changed.is_err() || *cancel.borrow() {
                    return Ok(cancel_task_cleanup(task, app).await);
                }
            }
            result = client.get(&task.url).headers(headers.clone()).send() => {
                match result {
                    Ok(response) => break response,
                    Err(error) => {
                        return Err(DownloadError::retryable(format!(
                            "No se pudo conectar con el servidor: {}",
                            reqwest_error_text(error)
                        )));
                    }
                }
            }
        }
    };

    let status = response.status();
    let content_length = response.content_length();
    let (append, offset, total) = match status {
        StatusCode::PARTIAL_CONTENT => {
            let (start, range_total) = response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .and_then(parse_content_range)
                .ok_or_else(|| {
                    DownloadError::fatal(
                        "El servidor devolvió 206 Partial Content sin un Content-Range válido."
                            .to_string(),
                    )
                })?;
            if existing == 0 || start != existing {
                // Un rango incoherente podría corromper el .part: se descarta y
                // el siguiente intento empieza desde cero.
                let _ = fs::remove_file(&part_path).await;
                return Err(DownloadError::retryable(format!(
                    "Rango inconsistente del servidor (se esperaba {existing}, llegó {start}); se reiniciará la descarga."
                )));
            }
            let total = range_total.or_else(|| content_length.map(|length| start + length));
            (true, start, total)
        }
        StatusCode::OK => {
            // El servidor ignoró Range: se reinicia desde el primer byte.
            (false, 0u64, content_length)
        }
        StatusCode::RANGE_NOT_SATISFIABLE if existing > 0 => {
            let remote_total = response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .and_then(parse_unsatisfied_total);
            if remote_total == Some(existing) {
                if cancellation_requested(cancel) {
                    return Ok(cancel_task_cleanup(task, app).await);
                }
                // El .part ya contiene el archivo completo (corte justo antes
                // de renombrar): se finaliza sin volver a descargar.
                finalize_part(&part_path, &final_path)
                    .await
                    .map_err(DownloadError::fatal)?;
                finish_completed(queue, task, existing, Some(existing), app).await;
                return Ok(Outcome::Completed);
            }
            let _ = fs::remove_file(&part_path).await;
            return Err(DownloadError::retryable(
                "El servidor rechazó el rango solicitado; se reiniciará la descarga.".to_string(),
            ));
        }
        other => {
            let message = format!(
                "El servidor respondió HTTP {}{}.",
                other.as_u16(),
                other
                    .canonical_reason()
                    .map(|reason| format!(" ({reason})"))
                    .unwrap_or_default()
            );
            return Err(if is_retryable_status(other) {
                DownloadError::retryable(message)
            } else {
                DownloadError::fatal(message)
            });
        }
    };

    if cancellation_requested(cancel) {
        return Ok(cancel_task_cleanup(task, app).await);
    }
    // No truncar un .part existente si la pausa ya está solicitada.
    if let Some(outcome) = non_running_outcome(control) {
        return pause_and_persist(queue, &task.id, outcome, app).await;
    }

    let mut options = OpenOptions::new();
    options.create(true).write(true);
    if append {
        options.append(true);
    } else {
        options.truncate(true);
    }
    let mut file: File = options.open(&part_path).await.map_err(|error| {
        DownloadError::fatal(format!(
            "No se pudo abrir '{}': {error}",
            part_path.display()
        ))
    })?;

    let mut downloaded = offset;
    if let Some(updated) = queue.update_progress(&task.id, downloaded, total).await {
        emit_progress(app, &updated);
    }

    let mut stream = response.bytes_stream();
    let mut last_emit = Instant::now();
    let mut configured_limit_kbps = speed_limit_kbps.load(Ordering::Relaxed);
    let mut speed_bucket = TokenBucket::new(configured_limit_kbps, Instant::now());

    loop {
        if cancellation_requested(cancel) {
            let _ = file.flush().await;
            drop(file);
            return Ok(cancel_task_cleanup(task, app).await);
        }
        if let Some(outcome) = non_running_outcome(control) {
            let flush_result = file.flush().await;
            queue.update_progress(&task.id, downloaded, total).await;
            if let Err(error) = flush_result {
                return Err(DownloadError::fatal(format!(
                    "No se pudo volcar '{}': {error}",
                    part_path.display()
                )));
            }
            return pause_and_persist(queue, &task.id, outcome, app).await;
        }

        tokio::select! {
            biased;
            changed = cancel.changed() => {
                if changed.is_err() || *cancel.borrow() {
                    let _ = file.flush().await;
                    drop(file);
                    return Ok(cancel_task_cleanup(task, app).await);
                }
            }
            changed = control.changed() => {
                if changed.is_err() {
                    let flush_result = file.flush().await;
                    queue.update_progress(&task.id, downloaded, total).await;
                    if let Err(error) = flush_result {
                        return Err(DownloadError::fatal(format!(
                            "No se pudo volcar '{}': {error}",
                            part_path.display()
                        )));
                    }
                    return pause_and_persist(queue, &task.id, Outcome::Stopped, app).await;
                }
            }
            next_chunk = stream.next() => {
                match next_chunk {
                    Some(Ok(chunk)) => {
                        if chunk.is_empty() {
                            continue;
                        }
                        if let Err(error) = file.write_all(&chunk).await {
                            let _ = file.flush().await;
                            queue.update_progress(&task.id, downloaded, total).await;
                            return Err(DownloadError::fatal(format!(
                                "No se pudo escribir '{}': {error}",
                                part_path.display()
                            )));
                        }
                        downloaded = downloaded.saturating_add(chunk.len() as u64);

                        // Aplica el tope de velocidad (token-bucket) de forma
                        // interrumpible por pausa/cancelación.
                        let current_limit = speed_limit_kbps.load(Ordering::Relaxed);
                        if current_limit != configured_limit_kbps {
                            configured_limit_kbps = current_limit;
                            speed_bucket =
                                TokenBucket::new(configured_limit_kbps, Instant::now());
                        }
                        let throttle_wait = speed_bucket
                            .as_mut()
                            .map(|bucket| bucket.take(chunk.len() as u64, Instant::now()))
                            .unwrap_or(Duration::ZERO);
                        if !throttle_wait.is_zero() {
                            let throttle_sleep = tokio::time::sleep(throttle_wait);
                            tokio::pin!(throttle_sleep);
                            loop {
                                tokio::select! {
                                    biased;
                                    changed = cancel.changed() => {
                                        if changed.is_err() || *cancel.borrow() {
                                            let _ = file.flush().await;
                                            drop(file);
                                            return Ok(cancel_task_cleanup(task, app).await);
                                        }
                                    }
                                    changed = control.changed() => {
                                        if changed.is_err() {
                                            let flush_result = file.flush().await;
                                            queue.update_progress(&task.id, downloaded, total).await;
                                            if let Err(error) = flush_result {
                                                return Err(DownloadError::fatal(format!(
                                                    "No se pudo volcar '{}': {error}",
                                                    part_path.display()
                                                )));
                                            }
                                            return pause_and_persist(
                                                queue,
                                                &task.id,
                                                Outcome::Stopped,
                                                app,
                                            )
                                            .await;
                                        }
                                        let state = *control.borrow_and_update();
                                        if state != QueueControl::Running {
                                            let flush_result = file.flush().await;
                                            queue.update_progress(&task.id, downloaded, total).await;
                                            if let Err(error) = flush_result {
                                                return Err(DownloadError::fatal(format!(
                                                    "No se pudo volcar '{}': {error}",
                                                    part_path.display()
                                                )));
                                            }
                                            let outcome = if state == QueueControl::Paused {
                                                Outcome::Paused
                                            } else {
                                                Outcome::Stopped
                                            };
                                            return pause_and_persist(
                                                queue,
                                                &task.id,
                                                outcome,
                                                app,
                                            )
                                            .await;
                                        }
                                    }
                                    _ = &mut throttle_sleep => break,
                                }
                            }
                        }

                        lock_metrics(metrics).record_bytes(chunk.len() as u64, Instant::now());
                        if let Some(updated) = queue.update_progress(&task.id, downloaded, total).await {
                            // Máximo un evento cada ~120 ms, además del inicio y el final.
                            if last_emit.elapsed() >= PROGRESS_INTERVAL {
                                let speed_bps =
                                    lock_metrics(metrics).speed_bps_at(Instant::now());
                                emit_progress_with_speed(app, &updated, speed_bps);
                                last_emit = Instant::now();
                            }
                        }
                    }
                    Some(Err(error)) => {
                        let _ = file.flush().await;
                        if let Some(updated) = queue.update_progress(&task.id, downloaded, total).await {
                            emit_progress(app, &updated);
                        }
                        return Err(DownloadError::retryable(format!(
                            "Corte de red durante la descarga: {}",
                            reqwest_error_text(error)
                        )));
                    }
                    None => break,
                }
            }
        }
    }

    if cancellation_requested(cancel) {
        let _ = file.flush().await;
        drop(file);
        return Ok(cancel_task_cleanup(task, app).await);
    }

    if let Some(expected) = total {
        if downloaded < expected {
            let _ = file.flush().await;
            if let Some(updated) = queue.update_progress(&task.id, downloaded, total).await {
                emit_progress(app, &updated);
            }
            return Err(DownloadError::retryable(format!(
                "La conexión se cortó antes de completar la descarga ({downloaded} de {expected} bytes)."
            )));
        }
    }

    file.flush().await.map_err(|error| {
        DownloadError::fatal(format!(
            "No se pudo volcar '{}': {error}",
            part_path.display()
        ))
    })?;
    file.sync_all().await.map_err(|error| {
        DownloadError::fatal(format!(
            "No se pudo sincronizar '{}': {error}",
            part_path.display()
        ))
    })?;
    drop(file);

    finalize_part(&part_path, &final_path)
        .await
        .map_err(DownloadError::fatal)?;

    if cancellation_requested(cancel) {
        return Ok(cancel_finalized_paths(&[final_path.as_path()], task, app).await);
    }

    // Postprocesamiento opcional: ensamblar los frames Ugoira en un GIF animado.
    if let Some(PostProcess::UgoiraToGif {
        frames,
        output_gif_path,
    }) = &task.post_process
    {
        if cancellation_requested(cancel) {
            return Ok(cancel_finalized_paths(&[final_path.as_path()], task, app).await);
        }

        if let Some(updated) = queue
            .update_progress(&task.id, downloaded, Some(downloaded))
            .await
        {
            emit_progress(app, &updated);
        }
        emit_log(
            app,
            "info",
            "🎞️ Ensamblando Ugoira a GIF...",
            Some(&task.id),
        );

        let frames = frames.clone();
        let zip_path = final_path.clone();
        let gif_path = PathBuf::from(output_gif_path);
        let worker_gif_path = gif_path.clone();
        let assembled = tokio::task::spawn_blocking(move || {
            convert_ugoira_zip_to_gif(&zip_path, &worker_gif_path, &frames)
        })
        .await
        .map_err(|error| {
            DownloadError::fatal(format!(
                "La conversión de Ugoira falló de forma inesperada: {error}"
            ))
        })?;

        if cancellation_requested(cancel) {
            return Ok(cancel_finalized_paths(
                &[gif_path.as_path(), final_path.as_path()],
                task,
                app,
            )
            .await);
        }
        if let Err(error) = assembled {
            return Err(DownloadError::fatal(format!(
                "No se pudo ensamblar el GIF de Ugoira: {error}"
            )));
        }
    }

    finish_completed(queue, task, downloaded, total, app).await;
    Ok(Outcome::Completed)
}

/// Persiste y notifica el paso a Paused (o Stopped) conservando el .part.
/// Descarga una tarea de YouTube con yt-dlp y aplica fallback automático si
/// las cookies del navegador no se pueden leer (Chrome/Edge abiertos, DPAPI...).
#[derive(Debug, Clone)]
enum AudioAttemptMode {
    Transcoded {
        format: String,
        quality: String,
        embed_metadata: bool,
        embed_thumbnail: bool,
        ffmpeg_location: PathBuf,
    },
    NativeFallback {
        format: String,
    },
}

fn audio_settings_for_task(task: &DownloadTask) -> Option<(String, String, bool, bool)> {
    let quality = YouTubeQuality::from_input(task.youtube_quality.as_deref());
    if !task.audio_only && quality != YouTubeQuality::Audio {
        return None;
    }
    let format = task
        .audio_format
        .as_deref()
        .and_then(|value| validate_audio_format(value).ok())
        .or_else(|| {
            task.file_name
                .rsplit_once('.')
                .map(|(_, extension)| extension.to_ascii_lowercase())
                .and_then(|extension| validate_audio_format(&extension).ok())
        })
        .unwrap_or_else(|| "m4a".to_string());
    let audio_quality = task
        .audio_quality
        .as_deref()
        .and_then(|value| validate_audio_quality(value).ok())
        .unwrap_or_else(|| "best".to_string());
    Some((
        format,
        audio_quality,
        task.embed_metadata,
        task.embed_thumbnail,
    ))
}

#[allow(clippy::too_many_arguments)]
async fn download_youtube_attempt_with_cookie_retry(
    executable: &Path,
    first_browser: Option<&str>,
    rate_limit: Option<u64>,
    audio_mode: Option<&AudioAttemptMode>,
    task: &DownloadTask,
    queue: &QueueManager,
    control: &mut watch::Receiver<QueueControl>,
    cancel: &mut watch::Receiver<bool>,
    app: &AppHandle,
    metrics: &Arc<StdMutex<MetricsTracker>>,
) -> Result<Outcome, DownloadError> {
    match download_youtube_attempt(
        executable,
        first_browser,
        rate_limit,
        audio_mode,
        task,
        queue,
        control,
        cancel,
        app,
        metrics,
    )
    .await
    {
        Err(error) if first_browser.is_some() && error.cookie_failure => {
            emit_log(app, "warn", COOKIE_FALLBACK_WARNING, Some(&task.id));
            download_youtube_attempt(
                executable, None, rate_limit, audio_mode, task, queue, control, cancel, app,
                metrics,
            )
            .await
        }
        other => other,
    }
}

async fn download_youtube_once(
    task: &DownloadTask,
    queue: &QueueManager,
    control: &mut watch::Receiver<QueueControl>,
    cancel: &mut watch::Receiver<bool>,
    app: &AppHandle,
    metrics: &Arc<StdMutex<MetricsTracker>>,
    speed_limit_kbps: &Arc<AtomicU64>,
) -> Result<Outcome, DownloadError> {
    let executable = ensure_yt_dlp(app).await.map_err(DownloadError::retryable)?;
    let rate_limit = {
        let limit = speed_limit_kbps.load(Ordering::Relaxed);
        (limit > 0).then_some(limit)
    };
    let first_browser = task.youtube_cookies_browser.as_deref();

    if let Some((format, quality, embed_metadata, embed_thumbnail)) = audio_settings_for_task(task)
    {
        match ensure_ffmpeg(app).await {
            Ok(ffmpeg_path) => {
                let ffmpeg_location = ffmpeg_path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| ffmpeg_path.clone());
                let mode = AudioAttemptMode::Transcoded {
                    format: format.clone(),
                    quality: quality.clone(),
                    embed_metadata,
                    embed_thumbnail,
                    ffmpeg_location,
                };
                match download_youtube_attempt_with_cookie_retry(
                    &executable,
                    first_browser,
                    rate_limit,
                    Some(&mode),
                    task,
                    queue,
                    control,
                    cancel,
                    app,
                    metrics,
                )
                .await
                {
                    Ok(outcome) => return Ok(outcome),
                    Err(error) => {
                        emit_log(
                            app,
                            "warn",
                            format!(
                                "No se pudo completar Modo Audio con ffmpeg ({}); usando fallback de audio nativo sin recodificar.",
                                error.message
                            ),
                            Some(&task.id),
                        );
                    }
                }
            }
            Err(error) => {
                emit_log(
                    app,
                    "warn",
                    format!(
                        "ffmpeg no disponible para Modo Audio ({error}); usando fallback de audio nativo sin recodificar."
                    ),
                    Some(&task.id),
                );
            }
        }
        let fallback = AudioAttemptMode::NativeFallback { format };
        return download_youtube_attempt_with_cookie_retry(
            &executable,
            first_browser,
            rate_limit,
            Some(&fallback),
            task,
            queue,
            control,
            cancel,
            app,
            metrics,
        )
        .await;
    }

    download_youtube_attempt_with_cookie_retry(
        &executable,
        first_browser,
        rate_limit,
        None,
        task,
        queue,
        control,
        cancel,
        app,
        metrics,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn download_youtube_attempt(
    executable: &Path,
    cookies_browser: Option<&str>,
    rate_limit: Option<u64>,
    audio_mode: Option<&AudioAttemptMode>,
    task: &DownloadTask,
    queue: &QueueManager,
    control: &mut watch::Receiver<QueueControl>,
    cancel: &mut watch::Receiver<bool>,
    app: &AppHandle,
    metrics: &Arc<StdMutex<MetricsTracker>>,
) -> Result<Outcome, DownloadError> {
    let output_path = PathBuf::from(&task.dest_path);
    let args = match audio_mode {
        Some(AudioAttemptMode::Transcoded {
            format,
            quality,
            embed_metadata,
            embed_thumbnail,
            ffmpeg_location,
        }) => yt_dlp_audio_download_args(
            &task.url,
            &output_path,
            format,
            quality,
            *embed_metadata,
            *embed_thumbnail,
            ffmpeg_location,
            cookies_browser,
            rate_limit,
        )
        .map_err(DownloadError::fatal)?,
        Some(AudioAttemptMode::NativeFallback { format }) => yt_dlp_native_audio_fallback_args(
            &task.url,
            &output_path,
            format,
            cookies_browser,
            rate_limit,
        ),
        None => {
            let quality = YouTubeQuality::from_input(task.youtube_quality.as_deref());
            yt_dlp_download_args(
                &task.url,
                &output_path,
                quality,
                cookies_browser,
                rate_limit,
            )
        }
    };

    let mut command = yt_dlp_process(executable);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| DownloadError::fatal(format!("No se pudo iniciar yt-dlp: {error}")))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let (line_tx, mut line_rx) = mpsc::channel::<String>(64);
    let stdout_task = tokio::spawn(async move {
        if let Some(stdout) = stdout {
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if line_tx.send(line).await.is_err() {
                    break;
                }
            }
        }
    });
    let stderr_task = tokio::spawn(async move {
        let mut tail: Vec<String> = Vec::new();
        if let Some(stderr) = stderr {
            let mut reader = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    if tail.len() >= 24 {
                        tail.remove(0);
                    }
                    tail.push(trimmed.to_string());
                }
            }
        }
        tail
    });

    let mut last_emit = Instant::now();
    let mut last_downloaded = task.downloaded_bytes;
    let mut latest_downloaded = task.downloaded_bytes;
    let mut latest_total = task.total_bytes;
    let mut first_progress = true;

    loop {
        tokio::select! {
            biased;
            changed = cancel.changed() => {
                if changed.is_err() || *cancel.borrow() {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    stdout_task.abort();
                    stderr_task.abort();
                    let _ = fs::remove_file(part_path_for(&output_path)).await;
                    let _ = fs::remove_file(append_suffix(&output_path, ".ytdl")).await;
                    return Ok(cancel_task_cleanup(task, app).await);
                }
            }
            changed = control.changed() => {
                if changed.is_err() {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    stdout_task.abort();
                    stderr_task.abort();
                    return pause_and_persist(queue, &task.id, Outcome::Stopped, app).await;
                }
                let state = *control.borrow_and_update();
                if state != QueueControl::Running {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    stdout_task.abort();
                    stderr_task.abort();
                    queue.update_progress(&task.id, latest_downloaded, latest_total).await;
                    let outcome = if state == QueueControl::Paused {
                        Outcome::Paused
                    } else {
                        Outcome::Stopped
                    };
                    return pause_and_persist(queue, &task.id, outcome, app).await;
                }
            }
            maybe_line = line_rx.recv() => {
                match maybe_line {
                    Some(line) => {
                        if let Some(progress) = parse_yt_dlp_progress_line(&line) {
                            let downloaded = progress.downloaded_bytes;
                            if downloaded > last_downloaded {
                                let delta = downloaded - last_downloaded;
                                last_downloaded = downloaded;
                                lock_metrics(metrics).record_bytes(delta, Instant::now());
                            }
                            latest_downloaded = downloaded;
                            if progress.total_bytes.is_some() {
                                latest_total = progress.total_bytes;
                            }
                            if first_progress || last_emit.elapsed() >= PROGRESS_INTERVAL {
                                if let Some(updated) = queue
                                    .update_progress(&task.id, downloaded, latest_total)
                                    .await
                                {
                                    let speed_bps =
                                        lock_metrics(metrics).speed_bps_at(Instant::now());
                                    emit_progress_with_speed(app, &updated, speed_bps);
                                }
                                last_emit = Instant::now();
                                first_progress = false;
                            }
                        }
                    }
                    None => break,
                }
            }
        }
    }

    let status = child.wait().await;
    let _ = stdout_task.await;
    let stderr_tail = stderr_task.await.unwrap_or_default();

    if cancellation_requested(cancel) {
        let _ = fs::remove_file(part_path_for(&output_path)).await;
        let _ = fs::remove_file(append_suffix(&output_path, ".ytdl")).await;
        return Ok(cancel_task_cleanup(task, app).await);
    }
    if let Some(outcome) = non_running_outcome(control) {
        queue
            .update_progress(&task.id, latest_downloaded, latest_total)
            .await;
        return pause_and_persist(queue, &task.id, outcome, app).await;
    }

    match status {
        Ok(status) if status.success() => {
            let final_size = fs::metadata(&output_path)
                .await
                .ok()
                .filter(|metadata| metadata.is_file())
                .map(|metadata| metadata.len())
                .unwrap_or(latest_downloaded);
            if final_size > last_downloaded {
                let delta = final_size - last_downloaded;
                lock_metrics(metrics).record_bytes(delta, Instant::now());
            }
            finish_completed(queue, task, final_size, Some(final_size), app).await;
            Ok(Outcome::Completed)
        }
        Ok(status) => {
            let stderr_text = stderr_tail.join("\n");
            let cookie_failure = cookies_browser.is_some() && is_browser_cookie_error(&stderr_text);
            if !cookie_failure {
                if let Some(message) = friendly_ytdlp_error(&stderr_text, &task.provider, &task.url)
                {
                    return Err(DownloadError::fatal(message));
                }
            }
            let detail = stderr_tail
                .last()
                .map(String::as_str)
                .unwrap_or("error desconocido");
            let detail: String = detail.chars().take(180).collect();
            let mut error = DownloadError::retryable(format!(
                "yt-dlp no pudo completar la descarga (código {}): {detail}",
                status.code().unwrap_or(-1)
            ));
            error.cookie_failure = cookie_failure;
            Err(error)
        }
        Err(error) => Err(DownloadError::retryable(format!(
            "No se pudo esperar a yt-dlp: {error}"
        ))),
    }
}

async fn pause_and_persist(
    queue: &QueueManager,
    task_id: &str,
    outcome: Outcome,
    app: &AppHandle,
) -> Result<Outcome, DownloadError> {
    match queue.mark_paused(task_id).await {
        Ok(Some(updated)) => {
            emit_progress(app, &updated);
            emit_log(
                app,
                "info",
                format!("Descarga pausada: {}", updated.file_name),
                Some(task_id),
            );
        }
        Ok(None) => {}
        Err(save_error) => {
            emit_log(
                app,
                "error",
                format!("No se pudo guardar queue.json: {save_error}"),
                Some(task_id),
            );
            emit_queue_snapshot(app, queue).await;
        }
    }
    Ok(outcome)
}

async fn finish_completed(
    queue: &QueueManager,
    task: &DownloadTask,
    downloaded: u64,
    total: Option<u64>,
    app: &AppHandle,
) {
    queue.update_progress(&task.id, downloaded, total).await;
    let mut marked_completed = false;
    match queue.mark_completed(&task.id, downloaded).await {
        Ok(Some(updated)) => {
            marked_completed = true;
            emit_progress(app, &updated);
            emit_log(
                app,
                "info",
                format!(
                    "Descarga completada: {} ({downloaded} bytes)",
                    updated.file_name
                ),
                Some(&task.id),
            );
        }
        Ok(None) => {}
        Err(save_error) => {
            emit_log(
                app,
                "error",
                format!("No se pudo guardar queue.json: {save_error}"),
                Some(&task.id),
            );
            emit_queue_snapshot(app, queue).await;
        }
    }

    if marked_completed && NOTIFICATIONS_ENABLED.load(Ordering::Relaxed) {
        if let Some(completion) = queue.group_completion_if_complete(&task.group_id).await {
            notify_group_completed(app, &completion);
        }
    }
}

async fn finish_failed(queue: &QueueManager, task: &DownloadTask, reason: &str, app: &AppHandle) {
    match queue.mark_failed(&task.id, reason).await {
        Ok(Some(updated)) => {
            emit_progress(app, &updated);
            emit_log(
                app,
                "error",
                format!("Falló '{}': {}", updated.file_name, reason),
                Some(&task.id),
            );
        }
        Ok(None) => {}
        Err(save_error) => {
            emit_log(
                app,
                "error",
                format!("No se pudo guardar queue.json: {save_error}"),
                Some(&task.id),
            );
            emit_queue_snapshot(app, queue).await;
        }
    }
}

/// Añade un sufijo al nombre completo de una ruta (sin tocar su extensión).
fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Convierte un ZIP de frames Ugoira en un GIF animado en bucle infinito.
///
/// - Decodifica los frames en el orden indicado usando image (jpeg/png/gif/webp).
/// - Convierte delay_ms a centésimas: (delay_ms / 10).max(1).
/// - Escribe el GIF de forma atómica (temporal + rename) y sincroniza a disco.
/// - Si todo va bien, elimina el ZIP temporal.
pub(crate) fn convert_ugoira_zip_to_gif(
    zip_path: &Path,
    output_gif_path: &Path,
    frames: &[UgoiraFrame],
) -> Result<(), String> {
    if frames.is_empty() {
        return Err("La animación Ugoira no contiene frames.".to_string());
    }

    let zip_file = StdFile::open(zip_path).map_err(|error| {
        format!(
            "No se pudo abrir el ZIP de Ugoira '{}': {error}",
            zip_path.display()
        )
    })?;
    let mut archive = ZipArchive::new(zip_file)
        .map_err(|error| format!("El archivo de Ugoira no es un ZIP válido: {error}"))?;

    let mut decoded: Vec<(u16, image::RgbaImage)> = Vec::with_capacity(frames.len());
    for frame in frames {
        let name = frame.file.trim();
        if name.is_empty() {
            return Err("La animación Ugoira contiene un frame sin nombre.".to_string());
        }

        let entry = archive.by_name(name).map_err(|error| {
            format!("No se encontró el frame '{name}' dentro del ZIP de Ugoira: {error}")
        })?;
        // Defensa contra ZIP bombs: nunca se descomprimen más de 32 MiB por frame.
        const MAX_UGOIRA_FRAME_BYTES: u64 = 32 * 1024 * 1024;
        let mut limited = entry.take(MAX_UGOIRA_FRAME_BYTES + 1);
        let mut bytes = Vec::new();
        limited.read_to_end(&mut bytes).map_err(|error| {
            format!("No se pudo leer el frame '{name}' del ZIP de Ugoira: {error}")
        })?;
        if bytes.len() as u64 > MAX_UGOIRA_FRAME_BYTES {
            return Err(format!(
                "El frame '{name}' de Ugoira supera el límite de seguridad de 32 MiB."
            ));
        }
        drop(limited);

        let image = image::load_from_memory(&bytes).map_err(|error| {
            format!("No se pudo decodificar el frame '{name}' de Ugoira: {error}")
        })?;
        decoded.push((frame.delay_ms, image.to_rgba8()));
    }
    drop(archive);

    let width = u16::try_from(decoded[0].1.width())
        .map_err(|_| "Un frame de Ugoira supera el ancho máximo de GIF.".to_string())?;
    let height = u16::try_from(decoded[0].1.height())
        .map_err(|_| "Un frame de Ugoira supera el alto máximo de GIF.".to_string())?;
    if width == 0 || height == 0 {
        return Err("La animación Ugoira contiene frames vacíos.".to_string());
    }

    if let Some(parent) = output_gif_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| {
                format!(
                    "No se pudo crear la carpeta del GIF '{}': {error}",
                    parent.display()
                )
            })?;
        }
    }

    let temp_path = append_suffix(output_gif_path, ".tmp");
    let _ = std::fs::remove_file(&temp_path);

    let write_result: Result<(), String> = (|| {
        let file = StdFile::create(&temp_path).map_err(|error| {
            format!(
                "No se pudo crear el GIF temporal '{}': {error}",
                temp_path.display()
            )
        })?;
        let mut writer = BufWriter::new(file);
        {
            let mut encoder = GifEncoder::new(&mut writer, width, height, &[])
                .map_err(|error| format!("No se pudo iniciar el codificador GIF: {error}"))?;
            encoder
                .set_repeat(GifRepeat::Infinite)
                .map_err(|error| format!("No se pudo configurar el bucle del GIF: {error}"))?;

            let mut pixels = Vec::with_capacity(usize::from(width) * usize::from(height) * 4);
            for (delay_ms, frame_image) in &decoded {
                let normalized: image::RgbaImage = if frame_image.width() == u32::from(width)
                    && frame_image.height() == u32::from(height)
                {
                    frame_image.clone()
                } else {
                    image::imageops::resize(
                        frame_image,
                        u32::from(width),
                        u32::from(height),
                        image::imageops::FilterType::Triangle,
                    )
                };

                pixels.clear();
                pixels.extend_from_slice(normalized.as_raw());
                let mut gif_frame = GifFrame::from_rgba_speed(width, height, &mut pixels, 10);
                gif_frame.delay = (delay_ms / 10).max(1);
                gif_frame.dispose = gif::DisposalMethod::Background;
                encoder.write_frame(&gif_frame).map_err(|error| {
                    format!("No se pudo escribir un frame del GIF de Ugoira: {error}")
                })?;
            }
        }

        writer
            .flush()
            .map_err(|error| format!("No se pudo volcar el GIF temporal: {error}"))?;
        let file = writer
            .into_inner()
            .map_err(|error| format!("No se pudo finalizar el GIF temporal: {}", error.error()))?;
        file.sync_all()
            .map_err(|error| format!("No se pudo sincronizar el GIF temporal: {error}"))?;
        drop(file);

        match std::fs::remove_file(output_gif_path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "No se pudo reemplazar '{}': {error}",
                    output_gif_path.display()
                ));
            }
        }
        std::fs::rename(&temp_path, output_gif_path).map_err(|error| {
            format!(
                "No se pudo mover el GIF temporal a '{}': {error}",
                output_gif_path.display()
            )
        })?;
        Ok(())
    })();

    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }

    // El ZIP ya no es necesario tras generar el GIF correctamente.
    let _ = std::fs::remove_file(zip_path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn download_task_for_skip(
        dest_path: PathBuf,
        post_process: Option<PostProcess>,
    ) -> DownloadTask {
        DownloadTask {
            id: "skip-test".to_string(),
            provider: "Pixiv".to_string(),
            url: "https://example.test/file".to_string(),
            title: "Prueba".to_string(),
            page: 1,
            page_count: 1,
            file_name: dest_path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "archivo.bin".to_string()),
            dest_path: dest_path.to_string_lossy().into_owned(),
            headers: std::collections::HashMap::new(),
            status: crate::models::TaskStatus::Queued,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
            attempts: 0,
            courtesy_delay_ms: 0,
            created_at: 0,
            group_id: "grupo-prueba".to_string(),
            group_title: "Grupo de prueba".to_string(),
            group_dir: "C:/Descargas".to_string(),
            post_process,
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

    #[test]
    fn detects_existing_files_for_automatic_skip() {
        let dir =
            std::env::temp_dir().join(format!("mediaglass-skip-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let existing = dir.join("ya_existe.jpg");
        std::fs::write(&existing, b"contenido").unwrap();
        let task = download_task_for_skip(existing.clone(), None);
        let (size, name) =
            existing_file_to_skip(&task).expect("debe detectar el archivo existente");
        assert_eq!(size, 9);
        assert_eq!(name, "ya_existe.jpg");
        assert_eq!(
            skipped_log_message(&name),
            "⏭️ Omitido (ya existe): ya_existe.jpg"
        );

        // Un archivo vacío o inexistente no se omite.
        let empty = dir.join("vacio.jpg");
        std::fs::write(&empty, b"").unwrap();
        assert!(existing_file_to_skip(&download_task_for_skip(empty, None)).is_none());
        assert!(
            existing_file_to_skip(&download_task_for_skip(dir.join("no_existe.jpg"), None))
                .is_none()
        );

        // Ugoira: si el GIF final ya existe, se omite la descarga del ZIP.
        let gif = dir.join("anim.gif");
        std::fs::write(&gif, b"GIF89a-data").unwrap();
        let ugoira = download_task_for_skip(
            dir.join("anim.zip"),
            Some(PostProcess::UgoiraToGif {
                frames: vec![UgoiraFrame {
                    file: "000000.jpg".to_string(),
                    delay_ms: 100,
                }],
                output_gif_path: gif.to_string_lossy().into_owned(),
            }),
        );
        let (size, name) =
            existing_file_to_skip(&ugoira).expect("debe omitir por el GIF existente");
        assert_eq!(size, 11);
        assert_eq!(name, "anim.gif");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backoff_grows_exponentially() {
        assert_eq!(retry_backoff(1), Duration::from_secs(2));
        assert_eq!(retry_backoff(2), Duration::from_secs(4));
        assert_eq!(retry_backoff(3), Duration::from_secs(8));
    }

    #[test]
    fn parses_content_range_header() {
        assert_eq!(
            parse_content_range("bytes 100-999/1000"),
            Some((100, Some(1000)))
        );
        assert_eq!(parse_content_range("bytes 0-9/*"), Some((0, None)));
        assert_eq!(parse_content_range("bytes */1000"), None);
        assert_eq!(parse_content_range("100-999/1000"), None);
    }

    #[test]
    fn parses_unsatisfied_range_total() {
        assert_eq!(parse_unsatisfied_total("bytes */1000"), Some(1000));
        assert_eq!(parse_unsatisfied_total("bytes 0-10/1000"), None);
    }

    #[test]
    fn classifies_retryable_http_statuses() {
        assert!(is_retryable_status(StatusCode::INTERNAL_SERVER_ERROR));
        assert!(is_retryable_status(StatusCode::BAD_GATEWAY));
        assert!(is_retryable_status(StatusCode::TOO_MANY_REQUESTS));
        assert!(is_retryable_status(StatusCode::REQUEST_TIMEOUT));
        assert!(!is_retryable_status(StatusCode::FORBIDDEN));
        assert!(!is_retryable_status(StatusCode::NOT_FOUND));
    }

    #[test]
    fn converts_ugoira_zip_to_looping_gif() {
        let dir =
            std::env::temp_dir().join(format!("mediaglass-ugoira-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("test.zip");
        let gif_path = dir.join("salida").join("test.gif");

        // Construye un ZIP en memoria con dos frames PNG de distinto color.
        let mut zip_bytes = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut zip_bytes);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            for (name, color) in [("000000.png", [255u8, 0, 0]), ("000001.png", [0u8, 0, 255])] {
                let rgb = image::RgbImage::from_pixel(8, 8, image::Rgb(color));
                let mut png = Cursor::new(Vec::new());
                image::DynamicImage::ImageRgb8(rgb)
                    .write_to(&mut png, image::ImageFormat::Png)
                    .unwrap();
                zip.start_file(name, options).unwrap();
                zip.write_all(png.get_ref()).unwrap();
            }
            zip.finish().unwrap();
        }
        std::fs::write(&zip_path, zip_bytes.into_inner()).unwrap();

        let frames = vec![
            UgoiraFrame {
                file: "000000.png".to_string(),
                delay_ms: 100,
            },
            UgoiraFrame {
                file: "000001.png".to_string(),
                delay_ms: 250,
            },
        ];

        convert_ugoira_zip_to_gif(&zip_path, &gif_path, &frames).unwrap();

        let bytes = std::fs::read(&gif_path).unwrap();
        assert!(
            bytes.starts_with(b"GIF89a"),
            "el GIF debe tener cabecera GIF89a"
        );
        assert!(
            !zip_path.exists(),
            "el ZIP temporal debe eliminarse tras convertir"
        );

        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = options
            .read_info(StdFile::open(&gif_path).unwrap())
            .unwrap();
        let mut delays = Vec::new();
        while let Some(frame) = decoder.read_next_frame().unwrap() {
            delays.push(frame.delay);
        }
        assert_eq!(delays, vec![10, 25]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_ugoira_conversion_without_frames() {
        let dir =
            std::env::temp_dir().join(format!("mediaglass-ugoira-empty-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let error =
            convert_ugoira_zip_to_gif(&dir.join("no-existe.zip"), &dir.join("salida.gif"), &[])
                .unwrap_err();
        assert!(error.contains("no contiene frames"));
        assert!(!dir.join("salida.gif").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_ugoira_frame_over_32_mib() {
        let dir =
            std::env::temp_dir().join(format!("mediaglass-ugoira-bomb-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("bomb.zip");
        let gif_path = dir.join("salida.gif");
        {
            let file = StdFile::create(&zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("bomb.bin", options).unwrap();
            let chunk = vec![0u8; 1024 * 1024];
            for _ in 0..33 {
                zip.write_all(&chunk).unwrap();
            }
            zip.finish().unwrap();
        }
        let frames = vec![UgoiraFrame {
            file: "bomb.bin".to_string(),
            delay_ms: 100,
        }];
        let error = convert_ugoira_zip_to_gif(&zip_path, &gif_path, &frames).unwrap_err();
        assert!(error.contains("32 MiB"), "error inesperado: {error}");
        assert!(!gif_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn total_attempts_are_initial_plus_three_retries() {
        assert_eq!(MAX_RETRIES, 3);
        let delays: Vec<u64> = (1..=MAX_RETRIES)
            .map(|retry| retry_backoff(retry).as_secs())
            .collect();
        assert_eq!(delays, vec![2, 4, 8]);
    }

    #[test]
    fn metrics_tracker_sliding_window_bytes_per_second() {
        let base = Instant::now();
        let mut tracker = MetricsTracker::new();
        tracker.record_bytes(1_000_000, base);
        assert_eq!(
            tracker.speed_bps_at(base + Duration::from_secs(1)),
            1_000_000
        );

        tracker.record_bytes(1_000_000, base + Duration::from_secs(5));
        assert_eq!(tracker.speed_bps_at(base + Duration::from_secs(5)), 400_000);

        // La muestra de t=0 sale de la ventana de 12 s; solo queda la de t=5.
        assert_eq!(tracker.speed_bps_at(base + Duration::from_secs(13)), 83_333);
    }

    #[test]
    fn metrics_tracker_eta_uses_files_per_second_window() {
        let base = Instant::now();
        let mut tracker = MetricsTracker::new();
        tracker.record_file_completed(base + Duration::from_secs(1));
        tracker.record_file_completed(base + Duration::from_secs(3));
        tracker.record_file_completed(base + Duration::from_secs(5));

        // 3 archivos en 4 s = 0.75 archivos/s; faltan 6 -> 8 s.
        assert!((tracker.files_per_second_at(base + Duration::from_secs(5)) - 0.75).abs() < 1e-9);
        assert_eq!(
            tracker.eta_seconds_at(base + Duration::from_secs(5), 6, None),
            Some(8)
        );

        // Fuera de la ventana de 30 s ya no hay ritmo de archivos.
        tracker.reset();
        tracker.record_file_completed(base);
        tracker.record_file_completed(base + Duration::from_secs(1));
        assert_eq!(
            tracker.files_per_second_at(base + Duration::from_secs(1)),
            2.0
        );
        assert_eq!(
            tracker.files_per_second_at(base + Duration::from_secs(32)),
            0.0
        );
        assert_eq!(
            tracker.eta_seconds_at(base + Duration::from_secs(32), 5, None),
            None
        );
    }

    #[test]
    fn metrics_tracker_large_single_file_uses_bytes_eta() {
        let base = Instant::now();
        let mut tracker = MetricsTracker::new();
        tracker.record_bytes(1_000_000, base);
        tracker.record_bytes(1_000_000, base + Duration::from_secs(1));

        let progress = DownloadingProgress {
            downloaded_bytes: 6_000_000,
            total_bytes: Some(10_000_000),
        };
        // Velocidad global 2 MB/s, restan 4 MB -> 2 s.
        assert_eq!(
            tracker.eta_seconds_at(base + Duration::from_secs(1), 1, Some(progress)),
            Some(2)
        );

        // Con más tareas pendientes no aplica la regla de archivo único grande.
        tracker.reset();
        tracker.record_bytes(1_000_000, base);
        assert_eq!(
            tracker.eta_seconds_at(
                base + Duration::from_secs(1),
                2,
                Some(DownloadingProgress {
                    downloaded_bytes: 6_000_000,
                    total_bytes: Some(10_000_000),
                })
            ),
            None
        );
    }

    #[test]
    fn metrics_tracker_reset_clears_speed_eta_and_samples() {
        let base = Instant::now();
        let mut tracker = MetricsTracker::new();
        tracker.record_bytes(5_000_000, base);
        let _ = tracker.speed_bps_at(base + Duration::from_secs(1));
        tracker.record_file_completed(base + Duration::from_secs(1));
        assert!(tracker.speed_bps > 0);
        assert!(tracker
            .eta_seconds_at(base + Duration::from_secs(1), 3, None)
            .is_some());

        tracker.reset();
        assert_eq!(tracker.speed_bps, 0);
        assert_eq!(tracker.eta_seconds, None);
        assert!(tracker.byte_samples.is_empty());
        assert!(tracker.completion_samples.is_empty());
        assert_eq!(tracker.speed_bps_at(base + Duration::from_secs(2)), 0);
        assert_eq!(
            tracker.files_per_second_at(base + Duration::from_secs(2)),
            0.0
        );
        assert_eq!(
            tracker.eta_seconds_at(base + Duration::from_secs(2), 3, None),
            None
        );
    }

    #[test]
    fn token_bucket_limits_bandwidth_after_burst() {
        let base = Instant::now();
        assert!(TokenBucket::new(0, base).is_none());

        let mut bucket = TokenBucket::new(100, base).expect("tope de 100 KB/s");
        let chunk = 102_400u64; // capacidad de ráfaga = 1 s de tasa
        assert_eq!(bucket.take(chunk, base), Duration::ZERO);

        // Segundo bloque completo: debe esperar ~1 s para reponer la tasa.
        let wait = bucket.take(chunk, base);
        assert!(
            (wait.as_secs_f64() - 1.0).abs() < 0.02,
            "espera inesperada: {wait:?}"
        );

        // La deuda reserva tiempo futuro; el siguiente medio bloque espera ~0.5 s.
        let after_first_wait = base + wait;
        let next_wait = bucket.take(51_200, after_first_wait);
        assert!(
            (next_wait.as_secs_f64() - 0.5).abs() < 0.02,
            "espera inesperada: {next_wait:?}"
        );
    }
}
