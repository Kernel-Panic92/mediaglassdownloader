//! Motor de descargas en streaming, pausable y resiliente.
//!
//! Cada archivo se escribe en <destino>.part. Al reanudar se envía
//! Range: bytes=<tamaño actual>- y se continúa solo si el servidor responde
//! 206 Partial Content; ante un 200 OK se trunca y se reinicia. Al completar
//! se hace flush + sync y se renombra el .part al nombre final.

use std::collections::{HashMap, VecDeque};
use std::fs::{File as StdFile, OpenOptions as StdOpenOptions};
use std::io::{BufWriter, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use gif::{Encoder as GifEncoder, Frame as GifFrame, Repeat as GifRepeat};
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT_ENCODING, CONTENT_RANGE, CONTENT_TYPE, ETAG,
    LAST_MODIFIED, RANGE,
};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tauri_plugin_notification::NotificationExt;
use tokio::fs::{self, File, OpenOptions};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch, Semaphore};
use tokio::task::JoinSet;
use url::Url;
use zip::ZipArchive;

use crate::core::queue::{
    write_atomic, DownloadingProgress, GroupCompletion, QueueControl, QueueManager,
};
use crate::core::task_delta::queue_task_delta;
use crate::ffmpeg::ensure_ffmpeg;
use crate::models::{
    part_meta_path_for, part_path_for, validate_audio_format, validate_audio_quality, DownloadTask,
    LogEvent, MetricsUpdatedEvent, PostProcess, QueueUpdatedEvent, TaskProgressEvent, UgoiraFrame,
    EVENT_LOG, EVENT_METRICS_UPDATED, EVENT_QUEUE_UPDATED, EVENT_TASK_PROGRESS,
};
use crate::providers::direct::{is_unexpected_html_response, UNEXPECTED_HTML_ERROR};
use crate::providers::mega::{
    align_mega_resume_offset, MegaCrypto, MegaCtrStream, ERROR_CODE_MEGA_KEY_REQUIRED,
    ERROR_CODE_MEGA_QUOTA,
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
/// Límite absoluto de descargas simultáneas (AppConfig permite 1..=8).
const MAX_CONCURRENT_DOWNLOADS: usize = 8;
/// Tamaño mínimo para activar la descarga paralela multi-segmento.
pub(crate) const MULTIPART_MIN_SIZE_BYTES: u64 = 10 * 1024 * 1024;
/// Límite máximo de conexiones por descarga (AppConfig permite 1..=16).
const MULTIPART_MAX_CONNECTIONS: u8 = 16;
/// Intervalo de persistencia periódica del metadato de segmentos.
const MULTIPART_META_PERSIST_INTERVAL: Duration = Duration::from_millis(500);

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
            // Ya existe deuda pendiente de otros segmentos concurrentes: este
            // bloque se agenda después de ella para no rebasar el límite global.
            let extra = Duration::from_secs_f64(bytes as f64 / self.rate_bps);
            self.last_refill += extra;
            return self.last_refill.saturating_duration_since(now);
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

/// Rango inclusivo de bytes dentro de una descarga multi-segmento.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SegmentRange {
    pub start: u64,
    /// Último byte inclusivo del segmento.
    pub end: u64,
    pub downloaded: u64,
    pub done: bool,
}

impl SegmentRange {
    pub(crate) fn byte_len(&self) -> u64 {
        self.end.saturating_sub(self.start).saturating_add(1)
    }
}

/// Metadato persistente de una descarga paralela por rangos.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MultipartMeta {
    pub total_bytes: u64,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub segments: Vec<SegmentRange>,
}

fn segments_cover_total(segments: &[SegmentRange], total_bytes: u64) -> bool {
    if segments.is_empty() || total_bytes == 0 {
        return false;
    }
    let mut expected_start = 0u64;
    for segment in segments {
        if segment.start != expected_start || segment.end < segment.start {
            return false;
        }
        let len = segment.byte_len();
        if segment.downloaded > len {
            return false;
        }
        if segment.done && segment.downloaded != len {
            return false;
        }
        let Some(next_start) = segment.end.checked_add(1) else {
            return false;
        };
        expected_start = next_start;
    }
    expected_start == total_bytes
}

impl MultipartMeta {
    pub(crate) fn is_valid(&self) -> bool {
        self.total_bytes > 0 && segments_cover_total(&self.segments, self.total_bytes)
    }

    pub(crate) fn downloaded_bytes_sum(&self) -> u64 {
        self.segments
            .iter()
            .fold(0u64, |acc, segment| acc.saturating_add(segment.downloaded))
    }
}

fn build_segments(total_bytes: u64, connections: usize) -> Vec<SegmentRange> {
    if total_bytes == 0 {
        return Vec::new();
    }
    let count = connections.max(1).min(total_bytes as usize);
    let base = total_bytes / count as u64;
    let extra = total_bytes % count as u64;
    let mut segments = Vec::with_capacity(count);
    let mut start = 0u64;
    for index in 0..count {
        let len = base + if (index as u64) < extra { 1 } else { 0 };
        let end = start + len - 1;
        segments.push(SegmentRange {
            start,
            end,
            downloaded: 0,
            done: false,
        });
        start = end + 1;
    }
    segments
}

fn multipart_connection_count(max_connections_per_download: u8) -> usize {
    max_connections_per_download.clamp(1, MULTIPART_MAX_CONNECTIONS) as usize
}

/// Decide si el tamaño y número de conexiones permiten modo multi-segmento.
fn should_use_multipart(connections: u8, total_bytes: Option<u64>, min_size_bytes: u64) -> bool {
    if connections.clamp(1, MULTIPART_MAX_CONNECTIONS) <= 1 {
        return false;
    }
    let Some(total) = total_bytes else {
        return false;
    };
    total > 0 && total >= min_size_bytes
}

fn task_mega_crypto(task: &DownloadTask) -> Result<Option<MegaCrypto>, DownloadError> {
    match (task.mega_key.as_deref(), task.mega_iv.as_deref()) {
        (None, None) => Ok(None),
        (Some(key), Some(iv)) => MegaCrypto::from_stored(key, iv)
            .map(Some)
            .ok_or_else(|| DownloadError::fatal(ERROR_CODE_MEGA_KEY_REQUIRED.to_string())),
        _ => Err(DownloadError::fatal(
            ERROR_CODE_MEGA_KEY_REQUIRED.to_string(),
        )),
    }
}

fn task_supports_multipart(task: &DownloadTask) -> bool {
    if task.mega_key.is_some() || task.mega_iv.is_some() {
        return false;
    }
    if is_ytdlp_platform(&task.provider) {
        return false;
    }
    if matches!(task.post_process, Some(PostProcess::UgoiraToGif { .. })) {
        return false;
    }
    Url::parse(&task.url)
        .map(|url| matches!(url.scheme(), "http" | "https"))
        .unwrap_or(false)
}

fn part_meta_tmp_path(meta_path: &Path) -> PathBuf {
    let mut name = meta_path.as_os_str().to_os_string();
    name.push(".tmp");
    PathBuf::from(name)
}

fn cleanup_multipart_files(part_path: &Path, meta_path: &Path) {
    let _ = std::fs::remove_file(part_path);
    let _ = std::fs::remove_file(meta_path);
    let _ = std::fs::remove_file(part_meta_tmp_path(meta_path));
}

fn persist_multipart_meta(meta_path: &Path, meta: &MultipartMeta) -> Result<(), String> {
    let bytes = serde_json::to_vec(meta)
        .map_err(|error| format!("No se pudo serializar el metadato de segmentos: {error}"))?;
    write_atomic(meta_path, &bytes)
}

fn header_text(headers: &HeaderMap, name: reqwest::header::HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn metadata_matches(meta: &MultipartMeta, etag: Option<&str>, last_modified: Option<&str>) -> bool {
    if let Some(etag) = etag {
        if meta.etag.as_deref() != Some(etag) {
            return false;
        }
    }
    if let Some(last_modified) = last_modified {
        if meta.last_modified.as_deref() != Some(last_modified) {
            return false;
        }
    }
    true
}

fn prepare_multipart_meta(
    part_path: &Path,
    meta_path: &Path,
    total_bytes: u64,
    etag: Option<String>,
    last_modified: Option<String>,
    connections: usize,
) -> Result<(MultipartMeta, bool), DownloadError> {
    if meta_path.is_file() {
        let parsed = std::fs::read_to_string(meta_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<MultipartMeta>(&raw).ok());
        let part_matches = std::fs::metadata(part_path)
            .ok()
            .is_some_and(|metadata| metadata.is_file() && metadata.len() == total_bytes);
        if let Some(mut meta) = parsed {
            if part_matches
                && meta.total_bytes == total_bytes
                && meta.is_valid()
                && metadata_matches(&meta, etag.as_deref(), last_modified.as_deref())
            {
                for segment in meta.segments.iter_mut() {
                    if !segment.done && segment.downloaded >= segment.byte_len() {
                        segment.done = true;
                    }
                }
                return Ok((meta, true));
            }
        }
    }
    cleanup_multipart_files(part_path, meta_path);
    Ok((
        MultipartMeta {
            total_bytes,
            etag,
            last_modified,
            segments: build_segments(total_bytes, connections),
        },
        false,
    ))
}

fn parse_probe_total(value: &str) -> Option<u64> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (interval, total) = rest.split_once('/')?;
    if interval.trim() != "0-0" {
        return None;
    }
    total.trim().parse::<u64>().ok()
}

#[derive(Debug, Clone)]
struct RangeProbe {
    total_bytes: u64,
    etag: Option<String>,
    last_modified: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestAbort {
    Paused,
    Stopped,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MultipartRunOutcome {
    Completed { downloaded_bytes: u64 },
    Paused,
    Stopped,
    Cancelled,
    Fallback,
}

impl From<RequestAbort> for MultipartRunOutcome {
    fn from(value: RequestAbort) -> Self {
        match value {
            RequestAbort::Paused => MultipartRunOutcome::Paused,
            RequestAbort::Stopped => MultipartRunOutcome::Stopped,
            RequestAbort::Cancelled => MultipartRunOutcome::Cancelled,
        }
    }
}

fn request_abort_from_non_running(control: &watch::Receiver<QueueControl>) -> Option<RequestAbort> {
    match *control.borrow() {
        QueueControl::Running => None,
        QueueControl::Paused => Some(RequestAbort::Paused),
        QueueControl::Stopped => Some(RequestAbort::Stopped),
    }
}

async fn send_request_interruptible(
    request: reqwest::RequestBuilder,
    control: &mut watch::Receiver<QueueControl>,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Result<reqwest::Response, reqwest::Error>, RequestAbort> {
    let request_future = request.send();
    tokio::pin!(request_future);
    loop {
        if *cancel.borrow() {
            return Err(RequestAbort::Cancelled);
        }
        if let Some(abort) = request_abort_from_non_running(control) {
            return Err(abort);
        }
        tokio::select! {
            biased;
            changed = cancel.changed() => {
                if changed.is_err() || *cancel.borrow() {
                    return Err(RequestAbort::Cancelled);
                }
            }
            changed = control.changed() => {
                if changed.is_err() {
                    return Err(RequestAbort::Stopped);
                }
                let state = *control.borrow_and_update();
                match state {
                    QueueControl::Paused => return Err(RequestAbort::Paused),
                    QueueControl::Stopped => return Err(RequestAbort::Stopped),
                    QueueControl::Running => {}
                }
            }
            result = &mut request_future => return Ok(result),
        }
    }
}

#[derive(Debug)]
enum ProbeOutcome {
    Supported(RangeProbe),
    Unsupported,
    Aborted(MultipartRunOutcome),
}

async fn probe_multipart_support(
    client: &reqwest::Client,
    task: &DownloadTask,
    base_headers: &HeaderMap,
    control: &mut watch::Receiver<QueueControl>,
    cancel: &mut watch::Receiver<bool>,
    connections: u8,
    min_size_bytes: u64,
) -> ProbeOutcome {
    let mut headers = base_headers.clone();
    headers.insert(RANGE, HeaderValue::from_static("bytes=0-0"));
    let response =
        match send_request_interruptible(client.get(&task.url).headers(headers), control, cancel)
            .await
        {
            Ok(Ok(response)) => response,
            Ok(Err(_)) => return ProbeOutcome::Unsupported,
            Err(abort) => return ProbeOutcome::Aborted(abort.into()),
        };
    if response.status() != StatusCode::PARTIAL_CONTENT {
        return ProbeOutcome::Unsupported;
    }
    let Some(total) = response
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_probe_total)
    else {
        return ProbeOutcome::Unsupported;
    };
    if total == 0 || !should_use_multipart(connections, Some(total), min_size_bytes) {
        return ProbeOutcome::Unsupported;
    }
    ProbeOutcome::Supported(RangeProbe {
        total_bytes: total,
        etag: header_text(response.headers(), ETAG),
        last_modified: header_text(response.headers(), LAST_MODIFIED),
    })
}

#[derive(Debug)]
struct MultipartLimiterState {
    configured_kbps: u64,
    bucket: Option<TokenBucket>,
}

/// Limitador compartido por todos los segmentos de una misma descarga.
#[derive(Debug)]
struct MultipartLimiter {
    state: StdMutex<MultipartLimiterState>,
}

impl MultipartLimiter {
    fn new(limit_kbps: u64) -> Self {
        Self {
            state: StdMutex::new(MultipartLimiterState {
                configured_kbps: limit_kbps,
                bucket: TokenBucket::new(limit_kbps, Instant::now()),
            }),
        }
    }

    fn take(&self, bytes: u64, current_limit_kbps: u64) -> Duration {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if current_limit_kbps != state.configured_kbps {
            state.configured_kbps = current_limit_kbps;
            state.bucket = TokenBucket::new(current_limit_kbps, Instant::now());
        }
        state
            .bucket
            .as_mut()
            .map(|bucket| bucket.take(bytes, Instant::now()))
            .unwrap_or(Duration::ZERO)
    }
}

/// Escribe bytes en una posición exacta sin compartir cursor entre hilos.
fn write_all_at(file: &StdFile, mut bytes: &[u8], mut offset: u64) -> std::io::Result<()> {
    while !bytes.is_empty() {
        #[cfg(windows)]
        let written = {
            use std::os::windows::fs::FileExt;
            file.seek_write(bytes, offset)?
        };
        #[cfg(unix)]
        let written = {
            use std::os::unix::fs::FileExt;
            file.write_at(bytes, offset)?
        };
        #[cfg(not(any(windows, unix)))]
        let written = {
            use std::io::{Seek, SeekFrom};
            let mut cloned = file.try_clone()?;
            cloned.seek(SeekFrom::Start(offset))?;
            cloned.write(bytes)?
        };
        if written == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "no se pudieron escribir bytes en el archivo temporal",
            ));
        }
        bytes = &bytes[written..];
        offset = offset.saturating_add(written as u64);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SegmentExit {
    Completed,
    Paused,
    Stopped,
    Cancelled,
    RangeUnsupported,
}

impl From<Outcome> for SegmentExit {
    fn from(value: Outcome) -> Self {
        match value {
            Outcome::Paused => SegmentExit::Paused,
            Outcome::Stopped => SegmentExit::Stopped,
            Outcome::Cancelled => SegmentExit::Cancelled,
            _ => SegmentExit::Completed,
        }
    }
}

async fn wait_segment_delay(
    delay: Duration,
    control: &mut watch::Receiver<QueueControl>,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), SegmentExit> {
    let sleep = tokio::time::sleep(delay);
    tokio::pin!(sleep);
    loop {
        if *cancel.borrow() {
            return Err(SegmentExit::Cancelled);
        }
        if let Some(outcome) = non_running_outcome(control) {
            return Err(SegmentExit::from(outcome));
        }
        tokio::select! {
            biased;
            changed = cancel.changed() => {
                if changed.is_err() || *cancel.borrow() {
                    return Err(SegmentExit::Cancelled);
                }
            }
            changed = control.changed() => {
                if changed.is_err() {
                    return Err(SegmentExit::Stopped);
                }
                let state = *control.borrow_and_update();
                if state != QueueControl::Running {
                    return Err(if state == QueueControl::Paused {
                        SegmentExit::Paused
                    } else {
                        SegmentExit::Stopped
                    });
                }
            }
            _ = &mut sleep => return Ok(()),
        }
    }
}

async fn retry_segment_or_fail(
    error: DownloadError,
    retries_done: &mut u32,
    control: &mut watch::Receiver<QueueControl>,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Option<SegmentExit>, DownloadError> {
    if *cancel.borrow() {
        return Ok(Some(SegmentExit::Cancelled));
    }
    if let Some(outcome) = non_running_outcome(control) {
        return Ok(Some(SegmentExit::from(outcome)));
    }
    if !error.retryable || *retries_done >= MAX_RETRIES {
        return Err(error);
    }
    *retries_done += 1;
    let delay = retry_backoff(*retries_done);
    match wait_backoff(delay, control, cancel).await {
        BackoffOutcome::Running => Ok(None),
        BackoffOutcome::Paused => Ok(Some(SegmentExit::Paused)),
        BackoffOutcome::Stopped => Ok(Some(SegmentExit::Stopped)),
        BackoffOutcome::Cancelled => Ok(Some(SegmentExit::Cancelled)),
    }
}

impl From<Outcome> for MultipartRunOutcome {
    fn from(value: Outcome) -> Self {
        match value {
            Outcome::Paused => MultipartRunOutcome::Paused,
            Outcome::Stopped => MultipartRunOutcome::Stopped,
            Outcome::Cancelled => MultipartRunOutcome::Cancelled,
            _ => MultipartRunOutcome::Fallback,
        }
    }
}

fn snapshot_multipart_meta(shared: &Arc<StdMutex<MultipartMeta>>) -> MultipartMeta {
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

fn validate_segment_response_headers(
    headers: &HeaderMap,
    expected_total: u64,
    expected_start: u64,
    meta: &MultipartMeta,
) -> Result<(), DownloadError> {
    let (start, total) = headers
        .get(CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_content_range)
        .ok_or_else(|| {
            DownloadError::retryable(
                "El servidor devolvió un segmento sin Content-Range válido.".to_string(),
            )
        })?;
    if start != expected_start {
        return Err(DownloadError::retryable(format!(
            "Rango inconsistente del servidor (se esperaba {expected_start}, llegó {start})."
        )));
    }
    match total {
        Some(total) if total == expected_total => {}
        Some(_) => {
            return Err(DownloadError::retryable(
                "El tamaño del archivo cambió durante la descarga.".to_string(),
            ));
        }
        None => {
            return Err(DownloadError::retryable(
                "El servidor no indicó el tamaño total en Content-Range.".to_string(),
            ));
        }
    }
    if let Some(etag) = header_text(headers, ETAG) {
        if meta.etag.as_deref() != Some(etag.as_str()) {
            return Err(DownloadError::retryable(
                "El ETag del archivo cambió durante la descarga.".to_string(),
            ));
        }
    }
    if let Some(last_modified) = header_text(headers, LAST_MODIFIED) {
        if meta.last_modified.as_deref() != Some(last_modified.as_str()) {
            return Err(DownloadError::retryable(
                "El archivo cambió durante la descarga.".to_string(),
            ));
        }
    }
    Ok(())
}

/// Descarga un segmento con reintentos propios y escritura posicional.
#[allow(clippy::too_many_arguments)]
async fn run_multipart_segment(
    client: reqwest::Client,
    task_url: String,
    base_headers: HeaderMap,
    file: Arc<StdFile>,
    shared_meta: Arc<StdMutex<MultipartMeta>>,
    segment_index: usize,
    mut control: watch::Receiver<QueueControl>,
    mut cancel: watch::Receiver<bool>,
    speed_limit_kbps: Arc<AtomicU64>,
    limiter: Arc<MultipartLimiter>,
) -> Result<SegmentExit, DownloadError> {
    let mut retries_done = 0u32;
    loop {
        if *cancel.borrow() {
            return Ok(SegmentExit::Cancelled);
        }
        if let Some(outcome) = non_running_outcome(&control) {
            return Ok(SegmentExit::from(outcome));
        }
        let (segment_start, segment_end, mut segment_downloaded) = {
            let meta = shared_meta
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let segment = &meta.segments[segment_index];
            (segment.start, segment.end, segment.downloaded)
        };
        let segment_len = segment_end.saturating_sub(segment_start).saturating_add(1);
        if segment_downloaded >= segment_len {
            let mut meta = shared_meta
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let segment = &mut meta.segments[segment_index];
            segment.downloaded = segment_len;
            segment.done = true;
            return Ok(SegmentExit::Completed);
        }

        let request_start = segment_start.saturating_add(segment_downloaded);
        let range_value = format!("bytes={request_start}-{segment_end}");
        let mut headers = base_headers.clone();
        let range_header = HeaderValue::from_str(&range_value).map_err(|error| {
            DownloadError::fatal(format!("No se pudo construir la cabecera Range: {error}"))
        })?;
        headers.insert(RANGE, range_header);

        let response = match send_request_interruptible(
            client.get(&task_url).headers(headers),
            &mut control,
            &mut cancel,
        )
        .await
        {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                let error = DownloadError::retryable(format!(
                    "No se pudo conectar con el servidor: {}",
                    reqwest_error_text(error)
                ));
                if let Some(exit) =
                    retry_segment_or_fail(error, &mut retries_done, &mut control, &mut cancel)
                        .await?
                {
                    return Ok(exit);
                }
                continue;
            }
            Err(abort) => {
                return Ok(match abort {
                    RequestAbort::Paused => SegmentExit::Paused,
                    RequestAbort::Stopped => SegmentExit::Stopped,
                    RequestAbort::Cancelled => SegmentExit::Cancelled,
                });
            }
        };

        let status = response.status();
        if status == StatusCode::OK {
            return Ok(SegmentExit::RangeUnsupported);
        }
        if status != StatusCode::PARTIAL_CONTENT {
            let message = format!(
                "El servidor respondió HTTP {}{} en un segmento.",
                status.as_u16(),
                status
                    .canonical_reason()
                    .map(|reason| format!(" ({reason})"))
                    .unwrap_or_default()
            );
            let error = if is_retryable_status(status) {
                DownloadError::retryable(message)
            } else {
                DownloadError::fatal(message)
            };
            if let Some(exit) =
                retry_segment_or_fail(error, &mut retries_done, &mut control, &mut cancel).await?
            {
                return Ok(exit);
            }
            continue;
        }

        let meta_snapshot = {
            shared_meta
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        };
        if let Err(error) = validate_segment_response_headers(
            response.headers(),
            meta_snapshot.total_bytes,
            request_start,
            &meta_snapshot,
        ) {
            if let Some(exit) =
                retry_segment_or_fail(error, &mut retries_done, &mut control, &mut cancel).await?
            {
                return Ok(exit);
            }
            continue;
        }

        let mut stream = response.bytes_stream();
        let stream_failure = loop {
            if *cancel.borrow() {
                return Ok(SegmentExit::Cancelled);
            }
            if let Some(outcome) = non_running_outcome(&control) {
                return Ok(SegmentExit::from(outcome));
            }
            let next_chunk = tokio::select! {
                biased;
                changed = cancel.changed() => {
                    if changed.is_err() || *cancel.borrow() {
                        return Ok(SegmentExit::Cancelled);
                    }
                    continue;
                }
                changed = control.changed() => {
                    if changed.is_err() {
                        return Ok(SegmentExit::Stopped);
                    }
                    let state = *control.borrow_and_update();
                    if state != QueueControl::Running {
                        return Ok(if state == QueueControl::Paused {
                            SegmentExit::Paused
                        } else {
                            SegmentExit::Stopped
                        });
                    }
                    continue;
                }
                next = stream.next() => next,
            };

            match next_chunk {
                Some(Ok(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    let remaining = segment_len.saturating_sub(segment_downloaded);
                    if remaining == 0 {
                        return Ok(SegmentExit::Completed);
                    }
                    let write_len = (chunk.len() as u64).min(remaining);
                    let offset = segment_start.saturating_add(segment_downloaded);
                    if let Err(error) = write_all_at(&file, &chunk[..write_len as usize], offset) {
                        return Err(DownloadError::fatal(format!(
                            "No se pudo escribir el archivo temporal: {error}"
                        )));
                    }
                    segment_downloaded = segment_downloaded.saturating_add(write_len);
                    let done = segment_downloaded >= segment_len;
                    {
                        let mut meta = shared_meta
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        let segment = &mut meta.segments[segment_index];
                        segment.downloaded = segment_downloaded;
                        if done {
                            segment.done = true;
                        }
                    }
                    let wait = limiter.take(write_len, speed_limit_kbps.load(Ordering::Relaxed));
                    if !wait.is_zero() {
                        if let Err(exit) = wait_segment_delay(wait, &mut control, &mut cancel).await
                        {
                            return Ok(exit);
                        }
                    }
                    if done {
                        return Ok(SegmentExit::Completed);
                    }
                }
                Some(Err(error)) => {
                    break DownloadError::retryable(format!(
                        "Corte de red durante la descarga: {}",
                        reqwest_error_text(error)
                    ));
                }
                None => {
                    if segment_downloaded >= segment_len {
                        return Ok(SegmentExit::Completed);
                    }
                    break DownloadError::retryable(format!(
                        "El segmento se cortó antes de completarse ({segment_downloaded}/{segment_len} bytes)."
                    ));
                }
            }
        };

        if let Some(exit) =
            retry_segment_or_fail(stream_failure, &mut retries_done, &mut control, &mut cancel)
                .await?
        {
            return Ok(exit);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn report_multipart_progress(
    queue: Option<&QueueManager>,
    app: Option<&AppHandle>,
    metrics: Option<&Arc<StdMutex<MetricsTracker>>>,
    task_id: &str,
    aggregate: u64,
    total: u64,
    last_recorded: &mut u64,
    last_emit: &mut Instant,
    force_emit: bool,
) {
    if aggregate > *last_recorded {
        let delta = aggregate.saturating_sub(*last_recorded);
        if let Some(metrics) = metrics {
            lock_metrics(metrics).record_bytes(delta, Instant::now());
        }
        *last_recorded = aggregate;
    }
    let Some(queue) = queue else {
        return;
    };
    let Some(updated) = queue.update_progress(task_id, aggregate, Some(total)).await else {
        return;
    };
    let Some(app) = app else {
        return;
    };
    if force_emit || last_emit.elapsed() >= PROGRESS_INTERVAL {
        let speed_bps = metrics
            .map(|metrics| lock_metrics(metrics).speed_bps_at(Instant::now()))
            .unwrap_or(0);
        emit_progress_with_speed(app, &updated, speed_bps);
        *last_emit = Instant::now();
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_multipart_transfer(
    client: &reqwest::Client,
    queue: Option<&QueueManager>,
    app: Option<&AppHandle>,
    metrics: Option<&Arc<StdMutex<MetricsTracker>>>,
    task: &DownloadTask,
    control: &mut watch::Receiver<QueueControl>,
    cancel: &mut watch::Receiver<bool>,
    speed_limit_kbps: &Arc<AtomicU64>,
    final_path: &Path,
    part_path: &Path,
    meta_path: &Path,
    base_headers: &HeaderMap,
    probe: RangeProbe,
    connections: usize,
) -> Result<MultipartRunOutcome, DownloadError> {
    let (meta, resumed) = prepare_multipart_meta(
        part_path,
        meta_path,
        probe.total_bytes,
        probe.etag.clone(),
        probe.last_modified.clone(),
        connections,
    )?;
    let mut options = StdOpenOptions::new();
    options.create(true).read(true).write(true);
    if !resumed {
        options.truncate(true);
    }
    let std_file = options.open(part_path).map_err(|error| {
        DownloadError::fatal(format!(
            "No se pudo abrir '{}': {error}",
            part_path.display()
        ))
    })?;
    if !resumed {
        std_file.set_len(0).map_err(|error| {
            DownloadError::fatal(format!(
                "No se pudo preparar '{}': {error}",
                part_path.display()
            ))
        })?;
    }
    std_file.set_len(probe.total_bytes).map_err(|error| {
        DownloadError::fatal(format!(
            "No se pudo preasignar '{}': {error}",
            part_path.display()
        ))
    })?;

    let shared_meta = Arc::new(StdMutex::new(meta));
    let initial_snapshot = snapshot_multipart_meta(&shared_meta);
    persist_multipart_meta(meta_path, &initial_snapshot).map_err(|error| {
        DownloadError::fatal(format!(
            "No se pudo guardar '{}': {error}",
            meta_path.display()
        ))
    })?;

    let file = Arc::new(std_file);
    let limiter = Arc::new(MultipartLimiter::new(
        speed_limit_kbps.load(Ordering::Relaxed),
    ));
    let initial_aggregate = initial_snapshot.downloaded_bytes_sum();
    let mut last_recorded = initial_aggregate;
    let mut last_emit = Instant::now();
    report_multipart_progress(
        queue,
        app,
        metrics,
        &task.id,
        initial_aggregate,
        probe.total_bytes,
        &mut last_recorded,
        &mut last_emit,
        true,
    )
    .await;

    if initial_aggregate >= probe.total_bytes {
        if *cancel.borrow() {
            return Ok(MultipartRunOutcome::Cancelled);
        }
        if let Some(outcome) = non_running_outcome(control) {
            return Ok(MultipartRunOutcome::from(outcome));
        }
        file.sync_all().map_err(|error| {
            DownloadError::fatal(format!(
                "No se pudo sincronizar '{}': {error}",
                part_path.display()
            ))
        })?;
        drop(file);
        finalize_part(part_path, final_path)
            .await
            .map_err(DownloadError::fatal)?;
        let _ = std::fs::remove_file(meta_path);
        let _ = std::fs::remove_file(part_meta_tmp_path(meta_path));
        return Ok(MultipartRunOutcome::Completed {
            downloaded_bytes: probe.total_bytes,
        });
    }

    let mut join_set: JoinSet<Result<SegmentExit, DownloadError>> = JoinSet::new();
    for (index, segment) in initial_snapshot.segments.iter().enumerate() {
        if segment.done || segment.downloaded >= segment.byte_len() {
            continue;
        }
        join_set.spawn(run_multipart_segment(
            client.clone(),
            task.url.clone(),
            base_headers.clone(),
            Arc::clone(&file),
            Arc::clone(&shared_meta),
            index,
            control.clone(),
            cancel.clone(),
            Arc::clone(speed_limit_kbps),
            Arc::clone(&limiter),
        ));
    }

    let mut terminal: Option<MultipartRunOutcome> = None;
    let mut failure: Option<DownloadError> = None;
    let mut need_fallback = false;
    let mut last_persisted_total = initial_aggregate;
    let mut last_meta_persist = Instant::now();
    let mut ticker = tokio::time::interval(PROGRESS_INTERVAL);
    ticker.tick().await;

    while !join_set.is_empty() {
        tokio::select! {
            biased;
            joined = join_set.join_next() => {
                match joined {
                    Some(Ok(Ok(SegmentExit::Completed))) => {
                        let snapshot = snapshot_multipart_meta(&shared_meta);
                        let aggregate = snapshot.downloaded_bytes_sum();
                        if let Err(error) = persist_multipart_meta(meta_path, &snapshot) {
                            failure = Some(DownloadError::fatal(format!(
                                "No se pudo guardar '{}': {error}",
                                meta_path.display()
                            )));
                            break;
                        }
                        last_meta_persist = Instant::now();
                        last_persisted_total = aggregate;
                        report_multipart_progress(
                            queue,
                            app,
                            metrics,
                            &task.id,
                            aggregate,
                            probe.total_bytes,
                            &mut last_recorded,
                            &mut last_emit,
                            true,
                        )
                        .await;
                    }
                    Some(Ok(Ok(SegmentExit::Paused))) => {
                        terminal = Some(MultipartRunOutcome::Paused);
                        break;
                    }
                    Some(Ok(Ok(SegmentExit::Stopped))) => {
                        terminal = Some(MultipartRunOutcome::Stopped);
                        break;
                    }
                    Some(Ok(Ok(SegmentExit::Cancelled))) => {
                        terminal = Some(MultipartRunOutcome::Cancelled);
                        break;
                    }
                    Some(Ok(Ok(SegmentExit::RangeUnsupported))) => {
                        need_fallback = true;
                        break;
                    }
                    Some(Ok(Err(error))) => {
                        failure = Some(error);
                        break;
                    }
                    Some(Err(join_error)) => {
                        failure = Some(DownloadError::retryable(format!(
                            "Un segmento terminó inesperadamente: {join_error}"
                        )));
                        break;
                    }
                    None => break,
                }
            }
            _ = ticker.tick() => {
                let snapshot = snapshot_multipart_meta(&shared_meta);
                let aggregate = snapshot.downloaded_bytes_sum();
                report_multipart_progress(
                    queue,
                    app,
                    metrics,
                    &task.id,
                    aggregate,
                    probe.total_bytes,
                    &mut last_recorded,
                    &mut last_emit,
                    false,
                )
                .await;
                if aggregate != last_persisted_total
                    && last_meta_persist.elapsed() >= MULTIPART_META_PERSIST_INTERVAL
                {
                    if let Err(error) = persist_multipart_meta(meta_path, &snapshot) {
                        failure = Some(DownloadError::fatal(format!(
                            "No se pudo guardar '{}': {error}",
                            meta_path.display()
                        )));
                        break;
                    }
                    last_meta_persist = Instant::now();
                    last_persisted_total = aggregate;
                }
            }
        }
    }

    if !join_set.is_empty() {
        join_set.abort_all();
        while join_set.join_next().await.is_some() {}
    }

    let final_snapshot = snapshot_multipart_meta(&shared_meta);
    let final_aggregate = final_snapshot.downloaded_bytes_sum();
    if !need_fallback {
        if let Err(error) = persist_multipart_meta(meta_path, &final_snapshot) {
            if failure.is_none() {
                failure = Some(DownloadError::fatal(format!(
                    "No se pudo guardar '{}': {error}",
                    meta_path.display()
                )));
            }
        }
        report_multipart_progress(
            queue,
            app,
            metrics,
            &task.id,
            final_aggregate,
            probe.total_bytes,
            &mut last_recorded,
            &mut last_emit,
            true,
        )
        .await;
    }

    if let Some(error) = failure {
        drop(file);
        return Err(error);
    }
    if need_fallback {
        drop(file);
        cleanup_multipart_files(part_path, meta_path);
        return Ok(MultipartRunOutcome::Fallback);
    }
    if let Some(outcome) = terminal {
        drop(file);
        return Ok(outcome);
    }
    if final_aggregate < probe.total_bytes {
        drop(file);
        return Err(DownloadError::retryable(format!(
            "La descarga multi-segmento quedó incompleta ({final_aggregate} de {} bytes).",
            probe.total_bytes
        )));
    }
    if *cancel.borrow() {
        drop(file);
        return Ok(MultipartRunOutcome::Cancelled);
    }
    if let Some(outcome) = non_running_outcome(control) {
        drop(file);
        return Ok(MultipartRunOutcome::from(outcome));
    }
    file.sync_all().map_err(|error| {
        DownloadError::fatal(format!(
            "No se pudo sincronizar '{}': {error}",
            part_path.display()
        ))
    })?;
    drop(file);
    finalize_part(part_path, final_path)
        .await
        .map_err(DownloadError::fatal)?;
    let _ = std::fs::remove_file(meta_path);
    let _ = std::fs::remove_file(part_meta_tmp_path(meta_path));
    Ok(MultipartRunOutcome::Completed {
        downloaded_bytes: final_aggregate,
    })
}

#[allow(clippy::too_many_arguments)]
async fn try_multipart_download(
    client: &reqwest::Client,
    queue: Option<&QueueManager>,
    app: Option<&AppHandle>,
    metrics: Option<&Arc<StdMutex<MetricsTracker>>>,
    task: &DownloadTask,
    control: &mut watch::Receiver<QueueControl>,
    cancel: &mut watch::Receiver<bool>,
    final_path: &Path,
    base_headers: &HeaderMap,
    speed_limit_kbps: &Arc<AtomicU64>,
    max_connections_per_download: u8,
    min_size_bytes: u64,
) -> Result<Option<MultipartRunOutcome>, DownloadError> {
    let connections = multipart_connection_count(max_connections_per_download);
    if connections <= 1 || !task_supports_multipart(task) {
        return Ok(None);
    }
    let part_path = part_path_for(final_path);
    let meta_path = part_meta_path_for(final_path);
    if !meta_path.is_file()
        && std::fs::metadata(&part_path)
            .map(|metadata| metadata.is_file() && metadata.len() > 0)
            .unwrap_or(false)
    {
        // Un .part previo sin metadatos pertenece al flujo secuencial clásico:
        // se deja que ese flujo lo reanude sin convertirlo a multi-segmento.
        return Ok(None);
    }
    let probe = match probe_multipart_support(
        client,
        task,
        base_headers,
        control,
        cancel,
        max_connections_per_download,
        min_size_bytes,
    )
    .await
    {
        ProbeOutcome::Supported(probe) => probe,
        ProbeOutcome::Unsupported => return Ok(Some(MultipartRunOutcome::Fallback)),
        ProbeOutcome::Aborted(outcome) => return Ok(Some(outcome)),
    };
    let outcome = execute_multipart_transfer(
        client,
        queue,
        app,
        metrics,
        task,
        control,
        cancel,
        speed_limit_kbps,
        final_path,
        &part_path,
        &meta_path,
        base_headers,
        probe,
        connections,
    )
    .await?;
    Ok(Some(outcome))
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

/// Detiene una descarga cancelada: elimina el .part, metadatos pendientes y lo registra.
async fn cancel_task_cleanup(task: &DownloadTask, app: &AppHandle) -> Outcome {
    cancel_task_cleanup_opt(task, Some(app)).await
}

async fn cancel_task_cleanup_opt(task: &DownloadTask, app: Option<&AppHandle>) -> Outcome {
    let final_path = PathBuf::from(&task.dest_path);
    let part_path = part_path_for(&final_path);
    let meta_path = part_meta_path_for(&final_path);
    let _ = fs::remove_file(&part_path).await;
    let _ = fs::remove_file(&meta_path).await;
    let _ = fs::remove_file(part_meta_tmp_path(&meta_path)).await;
    emit_log_opt(
        app,
        "info",
        format!("Descarga cancelada: {}", task.file_name),
        Some(&task.id),
    );
    Outcome::Cancelled
}

async fn cancel_finalized_paths_opt(
    paths: &[&Path],
    task: &DownloadTask,
    app: Option<&AppHandle>,
) -> Outcome {
    for path in paths {
        let _ = fs::remove_file(path).await;
    }
    emit_log_opt(
        app,
        "info",
        format!("Descarga cancelada: {}", task.file_name),
        Some(&task.id),
    );
    Outcome::Cancelled
}

fn emit_log_opt(
    app: Option<&AppHandle>,
    level: &str,
    message: impl Into<String>,
    task_id: Option<&str>,
) {
    if let Some(app) = app {
        emit_log(app, level, message, task_id);
    }
}

fn emit_progress_opt(app: Option<&AppHandle>, task: &DownloadTask) {
    if let Some(app) = app {
        emit_progress(app, task);
    }
}

fn emit_progress_with_speed_opt(app: Option<&AppHandle>, task: &DownloadTask, speed_bps: u64) {
    if let Some(app) = app {
        emit_progress_with_speed(app, task, speed_bps);
    }
}

fn record_metrics_bytes(metrics: Option<&Arc<StdMutex<MetricsTracker>>>, bytes: u64) {
    if let Some(metrics) = metrics {
        lock_metrics(metrics).record_bytes(bytes, Instant::now());
    }
}

async fn update_progress_opt(
    queue: Option<&QueueManager>,
    task_id: &str,
    downloaded: u64,
    total: Option<u64>,
) -> Option<DownloadTask> {
    match queue {
        Some(queue) => queue.update_progress(task_id, downloaded, total).await,
        None => None,
    }
}

async fn pause_and_persist_opt(
    queue: Option<&QueueManager>,
    task_id: &str,
    outcome: Outcome,
    app: Option<&AppHandle>,
) -> Result<Outcome, DownloadError> {
    match (queue, app) {
        (Some(queue), Some(app)) => pause_and_persist(queue, task_id, outcome, app).await,
        _ => Ok(outcome),
    }
}

async fn finish_completed_opt(
    queue: Option<&QueueManager>,
    task: &DownloadTask,
    downloaded: u64,
    total: Option<u64>,
    app: Option<&AppHandle>,
) {
    if let (Some(queue), Some(app)) = (queue, app) {
        finish_completed(queue, task, downloaded, total, app).await;
    }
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
    max_connections_per_download: watch::Receiver<u8>,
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
        max_connections_per_download,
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
    max_connections_per_download: watch::Receiver<u8>,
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
                let task_connections = (*max_connections_per_download.borrow()).clamp(1, 16);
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
                        task_connections,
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
    max_connections_per_download: u8,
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
            max_connections_per_download,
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

/// Realiza un solo intento de descarga HTTP/HTTPS directa (sin reintentos).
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
    max_connections_per_download: u8,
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

    download_direct_file(
        client,
        Some(queue),
        Some(app),
        Some(metrics),
        task,
        control,
        cancel,
        speed_limit_kbps,
        max_connections_per_download,
        MULTIPART_MIN_SIZE_BYTES,
    )
    .await
}

/// Descarga directa HTTP/HTTPS con motor multi-segmento opcional y fallback
/// transparente al flujo secuencial clásico.
#[allow(clippy::too_many_arguments)]
async fn download_direct_file(
    client: &reqwest::Client,
    queue: Option<&QueueManager>,
    app: Option<&AppHandle>,
    metrics: Option<&Arc<StdMutex<MetricsTracker>>>,
    task: &DownloadTask,
    control: &mut watch::Receiver<QueueControl>,
    cancel: &mut watch::Receiver<bool>,
    speed_limit_kbps: &Arc<AtomicU64>,
    max_connections_per_download: u8,
    multipart_min_size_bytes: u64,
) -> Result<Outcome, DownloadError> {
    let final_path = PathBuf::from(&task.dest_path);
    let part_path = part_path_for(&final_path);
    let meta_path = part_meta_path_for(&final_path);
    let mega_crypto = task_mega_crypto(task)?;
    let mut base_headers = build_headers(task)?;
    if !base_headers.contains_key(ACCEPT_ENCODING) {
        // Evita compresión transparente para que Range y los bytes coincidan.
        base_headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    }

    if let Some(multipart_outcome) = try_multipart_download(
        client,
        queue,
        app,
        metrics,
        task,
        control,
        cancel,
        &final_path,
        &base_headers,
        speed_limit_kbps,
        max_connections_per_download,
        multipart_min_size_bytes,
    )
    .await?
    {
        match multipart_outcome {
            MultipartRunOutcome::Completed { downloaded_bytes } => {
                finish_completed_opt(queue, task, downloaded_bytes, Some(downloaded_bytes), app)
                    .await;
                return Ok(Outcome::Completed);
            }
            MultipartRunOutcome::Paused => {
                return pause_and_persist_opt(queue, &task.id, Outcome::Paused, app).await;
            }
            MultipartRunOutcome::Stopped => {
                return pause_and_persist_opt(queue, &task.id, Outcome::Stopped, app).await;
            }
            MultipartRunOutcome::Cancelled => {
                return Ok(cancel_task_cleanup_opt(task, app).await);
            }
            MultipartRunOutcome::Fallback => {
                if meta_path.is_file() {
                    cleanup_multipart_files(&part_path, &meta_path);
                }
            }
        }
    } else if meta_path.is_file() {
        cleanup_multipart_files(&part_path, &meta_path);
    }

    let mut existing = match fs::metadata(&part_path).await {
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

    if mega_crypto.is_some() {
        let aligned = align_mega_resume_offset(existing);
        if aligned != existing {
            let file = OpenOptions::new()
                .write(true)
                .open(&part_path)
                .await
                .map_err(|error| {
                    DownloadError::fatal(format!(
                        "No se pudo alinear '{}' al bloque AES: {error}",
                        part_path.display()
                    ))
                })?;
            file.set_len(aligned).await.map_err(|error| {
                DownloadError::fatal(format!(
                    "No se pudo truncar '{}' al bloque AES: {error}",
                    part_path.display()
                ))
            })?;
            existing = aligned;
        }
    }

    let mut headers = base_headers;
    if existing > 0 {
        let range = HeaderValue::from_str(&format!("bytes={existing}-")).map_err(|error| {
            DownloadError::fatal(format!("No se pudo construir la cabecera Range: {error}"))
        })?;
        headers.insert(RANGE, range);
    }

    // Enviar la petición, cancelándola limpiamente si llega una pausa o cancelación.
    let response = loop {
        if cancellation_requested(cancel) {
            return Ok(cancel_task_cleanup_opt(task, app).await);
        }
        if let Some(outcome) = non_running_outcome(control) {
            return pause_and_persist_opt(queue, &task.id, outcome, app).await;
        }
        tokio::select! {
            biased;
            changed = control.changed() => {
                if changed.is_err() {
                    return pause_and_persist_opt(queue, &task.id, Outcome::Stopped, app).await;
                }
            }
            changed = cancel.changed() => {
                if changed.is_err() || *cancel.borrow() {
                    return Ok(cancel_task_cleanup_opt(task, app).await);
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
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let content_length = response.content_length();
    if mega_crypto.is_none()
        && matches!(status, StatusCode::OK | StatusCode::PARTIAL_CONTENT)
        && is_unexpected_html_response(content_type.as_deref(), &final_path)
    {
        let _ = fs::remove_file(&part_path).await;
        let _ = fs::remove_file(&meta_path).await;
        return Err(DownloadError::fatal(UNEXPECTED_HTML_ERROR.to_string()));
    }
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
                    return Ok(cancel_task_cleanup_opt(task, app).await);
                }
                // El .part ya contiene el archivo completo (corte justo antes
                // de renombrar): se finaliza sin volver a descargar.
                finalize_part(&part_path, &final_path)
                    .await
                    .map_err(DownloadError::fatal)?;
                finish_completed_opt(queue, task, existing, Some(existing), app).await;
                return Ok(Outcome::Completed);
            }
            let _ = fs::remove_file(&part_path).await;
            return Err(DownloadError::retryable(
                "El servidor rechazó el rango solicitado; se reiniciará la descarga.".to_string(),
            ));
        }
        other => {
            if other.as_u16() == 509 {
                return Err(DownloadError::fatal(ERROR_CODE_MEGA_QUOTA.to_string()));
            }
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
        return Ok(cancel_task_cleanup_opt(task, app).await);
    }
    // No truncar un .part existente si la pausa ya está solicitada.
    if let Some(outcome) = non_running_outcome(control) {
        return pause_and_persist_opt(queue, &task.id, outcome, app).await;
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

    let mut mega_stream = match mega_crypto.as_ref() {
        Some(crypto) => {
            if offset % 16 != 0 {
                return Err(DownloadError::fatal(
                    "El offset de reanudación de MEGA no está alineado a 16 bytes.".to_string(),
                ));
            }
            let mut stream = MegaCtrStream::new(&crypto.key, &crypto.nonce)
                .ok_or_else(|| DownloadError::fatal(ERROR_CODE_MEGA_KEY_REQUIRED.to_string()))?;
            stream.seek_byte_offset(offset);
            Some(stream)
        }
        None => None,
    };

    let mut downloaded = offset;
    if let Some(updated) = update_progress_opt(queue, &task.id, downloaded, total).await {
        emit_progress_opt(app, &updated);
    }

    let mut stream = response.bytes_stream();
    let mut last_emit = Instant::now();
    let mut configured_limit_kbps = speed_limit_kbps.load(Ordering::Relaxed);
    let mut speed_bucket = TokenBucket::new(configured_limit_kbps, Instant::now());

    loop {
        if cancellation_requested(cancel) {
            let _ = file.flush().await;
            drop(file);
            return Ok(cancel_task_cleanup_opt(task, app).await);
        }
        if let Some(outcome) = non_running_outcome(control) {
            let flush_result = file.flush().await;
            update_progress_opt(queue, &task.id, downloaded, total).await;
            if let Err(error) = flush_result {
                return Err(DownloadError::fatal(format!(
                    "No se pudo volcar '{}': {error}",
                    part_path.display()
                )));
            }
            return pause_and_persist_opt(queue, &task.id, outcome, app).await;
        }

        tokio::select! {
            biased;
            changed = cancel.changed() => {
                if changed.is_err() || *cancel.borrow() {
                    let _ = file.flush().await;
                    drop(file);
                    return Ok(cancel_task_cleanup_opt(task, app).await);
                }
            }
            changed = control.changed() => {
                if changed.is_err() {
                    let flush_result = file.flush().await;
                    update_progress_opt(queue, &task.id, downloaded, total).await;
                    if let Err(error) = flush_result {
                        return Err(DownloadError::fatal(format!(
                            "No se pudo volcar '{}': {error}",
                            part_path.display()
                        )));
                    }
                    return pause_and_persist_opt(queue, &task.id, Outcome::Stopped, app).await;
                }
            }
            next_chunk = stream.next() => {
                match next_chunk {
                    Some(Ok(chunk)) => {
                        if chunk.is_empty() {
                            continue;
                        }
                        let write_result = if let Some(stream) = mega_stream.as_mut() {
                            let mut decrypted = chunk.to_vec();
                            stream.apply_keystream(&mut decrypted);
                            file.write_all(&decrypted).await
                        } else {
                            file.write_all(&chunk).await
                        };
                        if let Err(error) = write_result {
                            let _ = file.flush().await;
                            update_progress_opt(queue, &task.id, downloaded, total).await;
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
                                            return Ok(cancel_task_cleanup_opt(task, app).await);
                                        }
                                    }
                                    changed = control.changed() => {
                                        if changed.is_err() {
                                            let flush_result = file.flush().await;
                                            update_progress_opt(queue, &task.id, downloaded, total).await;
                                            if let Err(error) = flush_result {
                                                return Err(DownloadError::fatal(format!(
                                                    "No se pudo volcar '{}': {error}",
                                                    part_path.display()
                                                )));
                                            }
                                            return pause_and_persist_opt(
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
                                            update_progress_opt(queue, &task.id, downloaded, total).await;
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
                                            return pause_and_persist_opt(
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

                        record_metrics_bytes(metrics, chunk.len() as u64);
                        if let Some(updated) = update_progress_opt(queue, &task.id, downloaded, total).await {
                            // Máximo un evento cada ~120 ms, además del inicio y el final.
                            if last_emit.elapsed() >= PROGRESS_INTERVAL {
                                let speed_bps = metrics
                                    .map(|metrics| lock_metrics(metrics).speed_bps_at(Instant::now()))
                                    .unwrap_or(0);
                                emit_progress_with_speed_opt(app, &updated, speed_bps);
                                last_emit = Instant::now();
                            }
                        }
                    }
                    Some(Err(error)) => {
                        let _ = file.flush().await;
                        if let Some(updated) = update_progress_opt(queue, &task.id, downloaded, total).await {
                            emit_progress_opt(app, &updated);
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
        return Ok(cancel_task_cleanup_opt(task, app).await);
    }

    if let Some(expected) = total {
        if mega_crypto.is_some() && downloaded > expected {
            let _ = file.flush().await;
            drop(file);
            let _ = fs::remove_file(&part_path).await;
            return Err(DownloadError::fatal(format!(
                "El tamaño descifrado de MEGA excede el esperado ({downloaded} > {expected})."
            )));
        }
        if downloaded < expected {
            let _ = file.flush().await;
            if let Some(updated) = update_progress_opt(queue, &task.id, downloaded, total).await {
                emit_progress_opt(app, &updated);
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
        return Ok(cancel_finalized_paths_opt(&[final_path.as_path()], task, app).await);
    }

    // Postprocesamiento opcional: ensamblar los frames Ugoira en un GIF animado.
    if let Some(PostProcess::UgoiraToGif {
        frames,
        output_gif_path,
    }) = &task.post_process
    {
        if cancellation_requested(cancel) {
            return Ok(cancel_finalized_paths_opt(&[final_path.as_path()], task, app).await);
        }

        if let Some(updated) =
            update_progress_opt(queue, &task.id, downloaded, Some(downloaded)).await
        {
            emit_progress_opt(app, &updated);
        }
        emit_log_opt(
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
            return Ok(cancel_finalized_paths_opt(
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

    finish_completed_opt(queue, task, downloaded, total, app).await;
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
    let mut completed_task: Option<DownloadTask> = None;
    match queue.mark_completed(&task.id, downloaded).await {
        Ok(Some(updated)) => {
            marked_completed = true;
            completed_task = Some(updated.clone());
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
    if marked_completed {
        if let Some(completed) = completed_task {
            let metadata_app = app.clone();
            tokio::spawn(async move {
                crate::record_library_metadata_for_completed_task(&metadata_app, &completed).await;
            });
        }
        crate::on_download_completed_for_extraction(app, task).await;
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
            mega_key: None,
            mega_iv: None,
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

    use crate::models::{TaskPriority, TaskStatus};
    use sha2::{Digest, Sha256};
    use std::net::SocketAddr;
    use tokio::io::AsyncReadExt as _;
    use tokio::net::TcpStream;

    const TEST_MULTIPART_LEN: usize = 64 * 1024;
    const TEST_SEGMENT_LEN: u64 = (TEST_MULTIPART_LEN / 4) as u64;

    struct TestTempDir {
        path: PathBuf,
    }

    impl TestTempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "mediaglass-multipart-test-{}",
                uuid::Uuid::new_v4()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn join(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[derive(Clone)]
    struct TestHttpConfig {
        payload: Vec<u8>,
        etag: String,
        last_modified: String,
        ignore_range: bool,
        slow_range_from: Option<u64>,
        slow_delay: Duration,
    }

    impl TestHttpConfig {
        fn new(payload: Vec<u8>, etag: &str) -> Self {
            Self {
                payload,
                etag: etag.to_string(),
                last_modified: "Wed, 01 Jan 2025 00:00:00 GMT".to_string(),
                ignore_range: false,
                slow_range_from: None,
                slow_delay: Duration::ZERO,
            }
        }
    }

    struct TestHttpState {
        config: StdMutex<TestHttpConfig>,
        requests: StdMutex<Vec<Option<(u64, u64)>>>,
        completed: StdMutex<Vec<(u64, u64)>>,
    }

    struct TestHttpServer {
        addr: SocketAddr,
        state: Arc<TestHttpState>,
        handle: tokio::task::JoinHandle<()>,
    }

    impl TestHttpServer {
        async fn start(config: TestHttpConfig) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let state = Arc::new(TestHttpState {
                config: StdMutex::new(config),
                requests: StdMutex::new(Vec::new()),
                completed: StdMutex::new(Vec::new()),
            });
            let loop_state = Arc::clone(&state);
            let handle = tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let connection_state = Arc::clone(&loop_state);
                    tokio::spawn(async move {
                        handle_test_http_connection(stream, connection_state).await;
                    });
                }
            });
            Self {
                addr,
                state,
                handle,
            }
        }

        fn url(&self) -> String {
            let addr = self.addr.port();
            format!("{}://127.0.0.1:{addr}/file", "http")
        }

        fn update_config(&self, update: impl FnOnce(&mut TestHttpConfig)) {
            let mut config = self
                .state
                .config
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            update(&mut config);
        }

        fn reset_requests(&self) {
            self.state
                .requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clear();
            self.state
                .completed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clear();
        }

        fn requested_ranges(&self) -> Vec<(u64, u64)> {
            self.state
                .requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .iter()
                .filter_map(|range| *range)
                .filter(|(start, end)| !(*start == 0 && *end == 0))
                .collect()
        }

        fn all_requests(&self) -> Vec<Option<(u64, u64)>> {
            self.state
                .requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        }
    }

    impl Drop for TestHttpServer {
        fn drop(&mut self) {
            self.handle.abort();
        }
    }

    fn parse_test_range(value: &str) -> Option<(u64, u64)> {
        let rest = value.trim().strip_prefix("bytes=")?;
        let (start, end) = rest.split_once('-')?;
        if end.trim().is_empty() {
            return None;
        }
        Some((
            start.trim().parse::<u64>().ok()?,
            end.trim().parse::<u64>().ok()?,
        ))
    }

    async fn handle_test_http_connection(mut stream: TcpStream, state: Arc<TestHttpState>) {
        let mut buffer = Vec::new();
        let mut temp = [0u8; 1024];
        loop {
            match stream.read(&mut temp).await {
                Ok(0) => break,
                Ok(read) => {
                    buffer.extend_from_slice(&temp[..read]);
                    if buffer.windows(4).any(|window| window == b"\r\n\r\n")
                        || buffer.len() > 65_536
                    {
                        break;
                    }
                }
                Err(_) => return,
            }
        }
        let request = String::from_utf8_lossy(&buffer);
        let mut lines = request.split("\r\n");
        let Some(request_line) = lines.next() else {
            return;
        };
        let method = request_line
            .split_whitespace()
            .next()
            .unwrap_or("GET")
            .to_string();
        let mut range_header = None;
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                if name.trim().eq_ignore_ascii_case("range") {
                    range_header = Some(value.trim().to_string());
                }
            }
        }
        let parsed_range = range_header.as_deref().and_then(parse_test_range);
        let config = state
            .config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        state
            .requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(parsed_range);
        let total = config.payload.len() as u64;

        if method == "HEAD" {
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nAccept-Ranges: bytes\r\nETag: {}\r\nLast-Modified: {}\r\nConnection: close\r\n\r\n",
                config.etag, config.last_modified
            );
            let _ = stream.write_all(header.as_bytes()).await;
            let _ = stream.shutdown().await;
            return;
        }

        if config.ignore_range || parsed_range.is_none() {
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nETag: {}\r\nLast-Modified: {}\r\nConnection: close\r\n\r\n",
                config.etag, config.last_modified
            );
            if stream.write_all(header.as_bytes()).await.is_err() {
                return;
            }
            if stream.write_all(&config.payload).await.is_err() {
                return;
            }
            let _ = stream.shutdown().await;
            return;
        }

        let (request_start, request_end) = parsed_range.unwrap();
        if request_start >= total {
            let response = "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
            return;
        }
        let end = request_end.min(total - 1);
        let body = &config.payload[request_start as usize..=end as usize];
        let header = format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {request_start}-{end}/{total}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nETag: {}\r\nLast-Modified: {}\r\nConnection: close\r\n\r\n",
            body.len(),
            config.etag,
            config.last_modified
        );
        if stream.write_all(header.as_bytes()).await.is_err() {
            return;
        }
        let slow = config
            .slow_range_from
            .map(|threshold| request_start >= threshold)
            .unwrap_or(false)
            && !config.slow_delay.is_zero();
        if slow {
            for chunk in body.chunks(1024) {
                if stream.write_all(chunk).await.is_err() {
                    return;
                }
                let _ = stream.flush().await;
                tokio::time::sleep(config.slow_delay).await;
            }
        } else if stream.write_all(body).await.is_err() {
            return;
        }
        state
            .completed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((request_start, end));
        let _ = stream.shutdown().await;
    }

    fn test_payload(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|index| ((index * 37 + usize::from(seed) * 13 + index / 251) % 256) as u8)
            .collect()
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn multipart_test_task(server: &TestHttpServer, dest: &Path) -> DownloadTask {
        DownloadTask {
            id: "multipart-test".to_string(),
            provider: "Directo".to_string(),
            url: server.url(),
            title: "Archivo multiparte".to_string(),
            page: 1,
            page_count: 1,
            file_name: dest
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "archivo.bin".to_string()),
            dest_path: dest.to_string_lossy().into_owned(),
            headers: std::collections::HashMap::new(),
            status: TaskStatus::Queued,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
            attempts: 0,
            courtesy_delay_ms: 0,
            created_at: 0,
            group_id: "multipart-group".to_string(),
            group_title: "Multipart".to_string(),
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
            priority: TaskPriority::Normal,
            queue_order: 1,
        }
    }

    async fn pause_multipart_halfway(
        server: &TestHttpServer,
        task: &DownloadTask,
        dest: &Path,
    ) -> (
        Outcome,
        MultipartMeta,
        watch::Sender<QueueControl>,
        watch::Receiver<QueueControl>,
        watch::Sender<bool>,
        watch::Receiver<bool>,
        Arc<AtomicU64>,
    ) {
        let client = build_http_client();
        let (control_tx, mut control_rx) = watch::channel(QueueControl::Running);
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let speed_limit = Arc::new(AtomicU64::new(0));
        let pause_state = Arc::clone(&server.state);
        let pause_control = control_tx.clone();
        let pause_task = tokio::spawn(async move {
            let first_three = [
                (0u64, TEST_SEGMENT_LEN - 1),
                (TEST_SEGMENT_LEN, TEST_SEGMENT_LEN * 2 - 1),
                (TEST_SEGMENT_LEN * 2, TEST_SEGMENT_LEN * 3 - 1),
            ];
            loop {
                let ready = {
                    let completed = pause_state
                        .completed
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    first_three
                        .iter()
                        .all(|expected| completed.contains(expected))
                };
                if ready {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
            pause_control.send_replace(QueueControl::Paused);
        });
        let outcome = download_direct_file(
            &client,
            None,
            None,
            None,
            task,
            &mut control_rx,
            &mut cancel_rx,
            &speed_limit,
            4,
            1024,
        )
        .await
        .unwrap();
        pause_task.await.unwrap();
        let meta_path = part_meta_path_for(dest);
        let meta: MultipartMeta =
            serde_json::from_str(&std::fs::read_to_string(&meta_path).unwrap()).unwrap();
        (
            outcome,
            meta,
            control_tx,
            control_rx,
            cancel_tx,
            cancel_rx,
            speed_limit,
        )
    }

    #[tokio::test]
    async fn test_multipart_download_merges_segments_and_matches_sha256() {
        let payload = test_payload(TEST_MULTIPART_LEN, 7);
        let expected_hash = sha256_hex(&payload);
        let server =
            TestHttpServer::start(TestHttpConfig::new(payload.clone(), "\"etag-1\"")).await;
        let dir = TestTempDir::new();
        let dest = dir.join("video.bin");
        let task = multipart_test_task(&server, &dest);
        let client = build_http_client();
        let (_control_tx, mut control_rx) = watch::channel(QueueControl::Running);
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let speed_limit = Arc::new(AtomicU64::new(0));

        let outcome = download_direct_file(
            &client,
            None,
            None,
            None,
            &task,
            &mut control_rx,
            &mut cancel_rx,
            &speed_limit,
            4,
            1024,
        )
        .await
        .unwrap();

        assert_eq!(outcome, Outcome::Completed);
        let bytes = std::fs::read(&dest).unwrap();
        assert_eq!(bytes, payload);
        assert_eq!(sha256_hex(&bytes), expected_hash);
        assert!(!part_path_for(&dest).exists());
        let meta_path = part_meta_path_for(&dest);
        assert!(!meta_path.exists());
        assert!(!part_meta_tmp_path(&meta_path).exists());
        let ranges = server.requested_ranges();
        assert!(
            ranges.len() >= 4,
            "se esperaban al menos 4 rangos de segmento, llegaron {ranges:?}"
        );
        assert!(ranges.contains(&(0, TEST_SEGMENT_LEN - 1)));
        assert!(ranges.contains(&(TEST_SEGMENT_LEN, TEST_SEGMENT_LEN * 2 - 1)));
        assert!(ranges.contains(&(TEST_SEGMENT_LEN * 2, TEST_SEGMENT_LEN * 3 - 1)));
        assert!(ranges.contains(&(TEST_SEGMENT_LEN * 3, TEST_SEGMENT_LEN * 4 - 1)));
    }

    #[tokio::test]
    async fn test_multipart_fallback_when_server_ignores_range() {
        let payload = test_payload(TEST_MULTIPART_LEN, 9);
        let expected_hash = sha256_hex(&payload);
        let mut config = TestHttpConfig::new(payload.clone(), "\"etag-fallback\"");
        config.ignore_range = true;
        let server = TestHttpServer::start(config).await;
        let dir = TestTempDir::new();
        let dest = dir.join("fallback.bin");
        let task = multipart_test_task(&server, &dest);
        let client = build_http_client();
        let (_control_tx, mut control_rx) = watch::channel(QueueControl::Running);
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let speed_limit = Arc::new(AtomicU64::new(0));

        let outcome = download_direct_file(
            &client,
            None,
            None,
            None,
            &task,
            &mut control_rx,
            &mut cancel_rx,
            &speed_limit,
            4,
            1024,
        )
        .await
        .unwrap();

        assert_eq!(outcome, Outcome::Completed);
        let bytes = std::fs::read(&dest).unwrap();
        assert_eq!(bytes, payload);
        assert_eq!(sha256_hex(&bytes), expected_hash);
        assert!(!part_path_for(&dest).exists());
        assert!(!part_meta_path_for(&dest).exists());
        assert!(
            server.all_requests().iter().any(Option::is_none),
            "debe caer al flujo secuencial GET sin Range"
        );
    }

    #[tokio::test]
    async fn test_multipart_pause_resume_persists_completed_ranges() {
        let payload = test_payload(TEST_MULTIPART_LEN, 11);
        let expected_hash = sha256_hex(&payload);
        let mut config = TestHttpConfig::new(payload.clone(), "\"etag-pause\"");
        config.slow_range_from = Some(TEST_SEGMENT_LEN * 3);
        config.slow_delay = Duration::from_millis(30);
        let server = TestHttpServer::start(config).await;
        let dir = TestTempDir::new();
        let dest = dir.join("paused.bin");
        let task = multipart_test_task(&server, &dest);

        let (outcome, meta, control_tx, mut control_rx, _cancel_tx, mut cancel_rx, speed_limit) =
            pause_multipart_halfway(&server, &task, &dest).await;
        assert_eq!(outcome, Outcome::Paused);
        assert_eq!(meta.total_bytes, TEST_MULTIPART_LEN as u64);
        assert_eq!(meta.segments.len(), 4);
        assert!(meta.segments[0].done);
        assert!(meta.segments[1].done);
        assert!(meta.segments[2].done);
        let last = &meta.segments[3];
        assert!(!last.done);
        assert!(last.downloaded > 0);
        assert!(last.downloaded < last.byte_len());
        let last_start = last.start;
        let last_end = last.end;
        let saved_resume_start = last.start + last.downloaded;
        let completed_starts: Vec<u64> = meta
            .segments
            .iter()
            .filter(|segment| segment.done)
            .map(|segment| segment.start)
            .collect();
        assert!(part_path_for(&dest).is_file());
        assert!(part_meta_path_for(&dest).is_file());

        server.reset_requests();
        server.update_config(|config| {
            config.slow_range_from = None;
            config.slow_delay = Duration::ZERO;
        });
        control_tx.send_replace(QueueControl::Running);
        let client = build_http_client();
        let resumed = download_direct_file(
            &client,
            None,
            None,
            None,
            &task,
            &mut control_rx,
            &mut cancel_rx,
            &speed_limit,
            4,
            1024,
        )
        .await
        .unwrap();

        assert_eq!(resumed, Outcome::Completed);
        let bytes = std::fs::read(&dest).unwrap();
        assert_eq!(bytes, payload);
        assert_eq!(sha256_hex(&bytes), expected_hash);
        assert!(!part_path_for(&dest).exists());
        assert!(!part_meta_path_for(&dest).exists());
        let resumed_ranges = server.requested_ranges();
        assert!(!resumed_ranges.is_empty());
        assert!(
            resumed_ranges
                .iter()
                .all(|(start, _end)| !completed_starts.contains(start)),
            "no deben repetirse segmentos ya completados: {resumed_ranges:?}"
        );
        assert!(
            resumed_ranges.contains(&(saved_resume_start, last_end)),
            "debe reanudarse solo el rango pendiente ({saved_resume_start}-{last_end}), llegaron {resumed_ranges:?}"
        );
        assert!(last_start < saved_resume_start);
    }

    #[tokio::test]
    async fn test_multipart_restarts_cleanly_if_etag_changes() {
        let old_payload = test_payload(TEST_MULTIPART_LEN, 13);
        let new_payload = test_payload(TEST_MULTIPART_LEN, 29);
        assert_ne!(sha256_hex(&old_payload), sha256_hex(&new_payload));
        let mut config = TestHttpConfig::new(old_payload, "\"etag-old\"");
        config.slow_range_from = Some(TEST_SEGMENT_LEN * 3);
        config.slow_delay = Duration::from_millis(30);
        let server = TestHttpServer::start(config).await;
        let dir = TestTempDir::new();
        let dest = dir.join("etag.bin");
        let task = multipart_test_task(&server, &dest);

        let (outcome, meta, control_tx, mut control_rx, _cancel_tx, mut cancel_rx, speed_limit) =
            pause_multipart_halfway(&server, &task, &dest).await;
        assert_eq!(outcome, Outcome::Paused);
        assert_eq!(meta.etag.as_deref(), Some("\"etag-old\""));
        assert!(part_meta_path_for(&dest).is_file());

        server.reset_requests();
        server.update_config(|config| {
            config.payload = new_payload.clone();
            config.etag = "\"etag-new\"".to_string();
            config.slow_range_from = None;
            config.slow_delay = Duration::ZERO;
        });
        control_tx.send_replace(QueueControl::Running);
        let client = build_http_client();
        let resumed = download_direct_file(
            &client,
            None,
            None,
            None,
            &task,
            &mut control_rx,
            &mut cancel_rx,
            &speed_limit,
            4,
            1024,
        )
        .await
        .unwrap();

        assert_eq!(resumed, Outcome::Completed);
        let bytes = std::fs::read(&dest).unwrap();
        assert_eq!(bytes, new_payload);
        assert_eq!(sha256_hex(&bytes), sha256_hex(&new_payload));
        assert!(!part_path_for(&dest).exists());
        assert!(!part_meta_path_for(&dest).exists());
        let ranges = server.requested_ranges();
        assert!(
            ranges.contains(&(0, TEST_SEGMENT_LEN - 1)),
            "al cambiar ETag debe reiniciar desde cero: {ranges:?}"
        );
        assert!(ranges.len() >= 4);
    }
}
