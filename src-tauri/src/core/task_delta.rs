//! Emisión coalescida y con throttle de deltas de tareas y snapshots masivos.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use tauri::{AppHandle, Emitter};

use crate::models::{
    DownloadTask, QueueUpdatedEvent, TaskDeltaEvent, EVENT_QUEUE_UPDATED, EVENT_TASK_DELTA,
};

/// Ventana de coalescencia para deltas de progreso/cambio de estado.
pub const TASK_DELTA_THROTTLE_MS: u64 = 250;
/// Debounce para snapshots completos tras cambios masivos.
pub const QUEUE_SNAPSHOT_DEBOUNCE_MS: u64 = 250;

#[derive(Default)]
struct TaskDeltaBuffer {
    pending: HashMap<String, DownloadTask>,
    scheduled: bool,
}

#[derive(Default)]
struct QueueSnapshotBuffer {
    pending: Option<Vec<DownloadTask>>,
    scheduled: bool,
}

static TASK_DELTA_BUFFER: OnceLock<Mutex<TaskDeltaBuffer>> = OnceLock::new();
static QUEUE_SNAPSHOT_BUFFER: OnceLock<Mutex<QueueSnapshotBuffer>> = OnceLock::new();

fn merge_delta(buffer: &mut HashMap<String, DownloadTask>, tasks: &[DownloadTask]) {
    for task in tasks {
        // La última versión de una misma tarea reemplaza a la anterior.
        buffer.insert(task.id.clone(), task.clone());
    }
}

fn drain_delta(buffer: &mut TaskDeltaBuffer) -> Vec<DownloadTask> {
    buffer.scheduled = false;
    buffer.pending.drain().map(|(_, task)| task).collect()
}

/// Emite inmediatamente un lote pequeño de tareas cambiadas.
pub fn emit_task_delta_now(app: &AppHandle, tasks: &[DownloadTask]) {
    if tasks.is_empty() {
        return;
    }
    let _ = app.emit(
        EVENT_TASK_DELTA,
        TaskDeltaEvent {
            tasks: tasks.to_vec(),
        },
    );
}

/// Encola una o varias tareas cambiadas y emite como máximo un delta cada 250 ms.
pub fn queue_task_delta(app: &AppHandle, tasks: &[DownloadTask]) {
    if tasks.is_empty() {
        return;
    }
    let mutex = TASK_DELTA_BUFFER.get_or_init(|| Mutex::new(TaskDeltaBuffer::default()));
    let should_schedule = {
        let mut buffer = mutex.lock().unwrap_or_else(|error| error.into_inner());
        merge_delta(&mut buffer.pending, tasks);
        if buffer.scheduled {
            false
        } else {
            buffer.scheduled = true;
            true
        }
    };
    if should_schedule {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(TASK_DELTA_THROTTLE_MS)).await;
            let tasks = {
                let mut buffer = mutex.lock().unwrap_or_else(|error| error.into_inner());
                drain_delta(&mut buffer)
            };
            emit_task_delta_now(&app, &tasks);
        });
    }
}

fn emit_queue_snapshot_now(app: &AppHandle, tasks: &[DownloadTask]) {
    let _ = app.emit(
        EVENT_QUEUE_UPDATED,
        QueueUpdatedEvent {
            tasks: tasks.to_vec(),
        },
    );
}

/// Reserva el snapshot completo para cambios masivos y lo debouncea 250 ms.
pub fn queue_queue_snapshot(app: &AppHandle, tasks: Vec<DownloadTask>) {
    let mutex = QUEUE_SNAPSHOT_BUFFER.get_or_init(|| Mutex::new(QueueSnapshotBuffer::default()));
    let should_schedule = {
        let mut buffer = mutex.lock().unwrap_or_else(|error| error.into_inner());
        buffer.pending = Some(tasks);
        if buffer.scheduled {
            false
        } else {
            buffer.scheduled = true;
            true
        }
    };
    if should_schedule {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(QUEUE_SNAPSHOT_DEBOUNCE_MS)).await;
            let tasks = {
                let mut buffer = mutex.lock().unwrap_or_else(|error| error.into_inner());
                buffer.scheduled = false;
                buffer.pending.take()
            };
            if let Some(tasks) = tasks {
                emit_queue_snapshot_now(&app, &tasks);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::TaskStatus;
    use std::collections::HashMap;

    fn test_task(id: &str, title: &str) -> DownloadTask {
        DownloadTask {
            id: id.to_string(),
            provider: "Directo".to_string(),
            url: "https://example.test/file".to_string(),
            title: title.to_string(),
            page: 1,
            page_count: 1,
            file_name: "file.bin".to_string(),
            dest_path: "C:\\Descargas\\file.bin".to_string(),
            headers: HashMap::new(),
            status: TaskStatus::Downloading,
            downloaded_bytes: 0,
            total_bytes: Some(100),
            error: None,
            attempts: 0,
            courtesy_delay_ms: 0,
            created_at: 0,
            group_id: "g".to_string(),
            group_title: "g".to_string(),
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
    fn delta_buffer_coalesces_by_task_id_with_latest_version() {
        let mut buffer = HashMap::new();
        let mut first = test_task("a", "primera");
        first.downloaded_bytes = 10;
        let mut second = test_task("b", "segunda");
        second.downloaded_bytes = 20;
        merge_delta(&mut buffer, &[first]);
        merge_delta(&mut buffer, &[second]);
        let mut latest = test_task("a", "primera");
        latest.downloaded_bytes = 90;
        merge_delta(&mut buffer, &[latest]);
        assert_eq!(buffer.len(), 2);
        assert_eq!(buffer.get("a").unwrap().downloaded_bytes, 90);
        assert_eq!(buffer.get("b").unwrap().downloaded_bytes, 20);
        let drained = drain_delta(&mut TaskDeltaBuffer {
            pending: buffer,
            scheduled: true,
        });
        assert_eq!(drained.len(), 2);
    }
}
