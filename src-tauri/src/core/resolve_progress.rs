//! Eventos estructurados del indicador en vivo de análisis de enlaces.

use serde::Serialize;
use tauri::{AppHandle, Emitter};

pub const EVENT_RESOLVE_PROGRESS: &str = "resolve-progress";

/// Fase del ciclo de vida de una resolución de enlace.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResolvePhase {
    Started,
    Progress,
    Finished,
    Error,
}

/// Vista de destino asociada a una resolución de enlace.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResolveTargetView {
    Grabber,
    Downloads,
}

/// Evento "resolve-progress": estado en vivo de una resolución de URL.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ResolveProgressEvent {
    pub job_id: String,
    pub phase: ResolvePhase,
    pub target_view: ResolveTargetView,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items_found: Option<usize>,
}

pub fn emit_resolve_progress(
    app: &AppHandle,
    job_id: &str,
    phase: ResolvePhase,
    target_view: ResolveTargetView,
    message: &str,
    items_found: Option<usize>,
) {
    let _ = app.emit(
        EVENT_RESOLVE_PROGRESS,
        ResolveProgressEvent {
            job_id: job_id.to_string(),
            phase,
            target_view,
            message: message.to_string(),
            items_found,
        },
    );
}
