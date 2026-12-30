//! Persistencia y manejo de la cola de descargas.
//!
//! QueueStore guarda la cola en queue.json de forma atómica mediante un archivo
//! temporal y un rename. QueueManager protege la cola en memoria, persiste cada
//! cambio de estado y despierta al motor de descargas con tokio::sync::Notify.

use std::cmp::Reverse;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::{watch, Mutex, Notify};
use uuid::Uuid;

use crate::core::downloader::MultipartMeta;
use crate::core::secrets::{
    clear_archive_passwords, load_archive_passwords, save_archive_passwords, SecretStore,
    PIXIV_REFRESH_TOKEN_KEY, X_AUTH_TOKEN_KEY, X_CT0_KEY,
};
use crate::models::{
    part_meta_path_for, part_path_for, AppConfig, DownloadTask, PostProcess, TaskPriority,
    TaskStatus,
};

/// Estado reactivo del motor, compartido con tokio::sync::watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueControl {
    Running,
    Paused,
    Stopped,
}

/// Escribe bytes en path de forma atómica dentro del mismo directorio.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| {
                format!(
                    "No se pudo crear la carpeta '{}': {error}",
                    parent.display()
                )
            })?;
        }
    }

    let mut temp_name = path.as_os_str().to_os_string();
    temp_name.push(".tmp");
    let temp_path = PathBuf::from(temp_name);

    fs::write(&temp_path, bytes)
        .map_err(|error| format!("No se pudo escribir '{}': {error}", temp_path.display()))?;

    if let Err(error) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("No se pudo guardar '{}': {error}", path.display()));
    }
    Ok(())
}

/// Nombre del Write-Ahead Log append-only ubicado junto a queue.json.
pub const QUEUE_WAL_FILE_NAME: &str = "queue.wal.jsonl";
/// Número de entradas WAL que dispara una compactación automática.
pub const WAL_COMPACT_THRESHOLD_OPS: usize = 500;
/// Tiempo máximo que un WAL con actividad puede permanecer sin compactarse.
pub const WAL_COMPACT_INTERVAL: Duration = Duration::from_secs(60);
/// Espaciado disperso para queue_order: deja huecos para reordenar en O(k).
pub const QUEUE_ORDER_STEP: u64 = 1024;

/// Entrada incremental del WAL de la cola.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WalEntry {
    Upsert { task: DownloadTask },
    UpsertMany { tasks: Vec<DownloadTask> },
    Remove { id: String },
    RemoveMany { ids: Vec<String> },
    ClearCompleted,
    ClearAll,
}

fn upsert_task(tasks: &mut Vec<DownloadTask>, task: DownloadTask) {
    if let Some(existing) = tasks.iter_mut().find(|existing| existing.id == task.id) {
        *existing = task;
    } else {
        tasks.push(task);
    }
}

fn apply_wal_entry(tasks: &mut Vec<DownloadTask>, entry: WalEntry) {
    match entry {
        WalEntry::Upsert { task } => upsert_task(tasks, task),
        WalEntry::UpsertMany { tasks: incoming } => {
            for task in incoming {
                upsert_task(tasks, task);
            }
        }
        WalEntry::Remove { id } => tasks.retain(|task| task.id != id),
        WalEntry::RemoveMany { ids } => {
            let targets: HashSet<&str> = ids.iter().map(String::as_str).collect();
            tasks.retain(|task| !targets.contains(task.id.as_str()));
        }
        WalEntry::ClearCompleted => {
            tasks.retain(|task| !matches!(task.status, TaskStatus::Completed));
        }
        WalEntry::ClearAll => tasks.clear(),
    }
}

/// Escribe el snapshot completo mediante queue.json.tmp + sync + rename.
fn write_snapshot_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| {
                format!(
                    "No se pudo crear la carpeta '{}': {error}",
                    parent.display()
                )
            })?;
        }
    }
    let mut temp_name = path.as_os_str().to_os_string();
    temp_name.push(".tmp");
    let temp_path = PathBuf::from(temp_name);
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&temp_path)
        .map_err(|error| format!("No se pudo escribir '{}': {error}", temp_path.display()))?;
    file.write_all(bytes)
        .map_err(|error| format!("No se pudo escribir '{}': {error}", temp_path.display()))?;
    file.sync_all()
        .map_err(|error| format!("No se pudo sincronizar '{}': {error}", temp_path.display()))?;
    drop(file);
    if let Err(error) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("No se pudo guardar '{}': {error}", path.display()));
    }
    Ok(())
}

/// Persistencia en disco de la cola (queue.json + queue.wal.jsonl).
#[derive(Debug, Clone)]
pub struct QueueStore {
    path: PathBuf,
    wal_path: PathBuf,
}

impl QueueStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let wal_path = path.with_file_name(QUEUE_WAL_FILE_NAME);
        Self { path, wal_path }
    }

    fn load_snapshot(&self) -> Result<Vec<DownloadTask>, String> {
        match fs::read_to_string(&self.path) {
            Ok(raw) if raw.trim().is_empty() => Ok(Vec::new()),
            Ok(raw) => serde_json::from_str(&raw).map_err(|error| {
                format!(
                    "El archivo '{}' no contiene una cola válida: {error}",
                    self.path.display()
                )
            }),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(format!(
                "No se pudo leer '{}': {error}",
                self.path.display()
            )),
        }
    }

    /// Carga el snapshot base y reproduce el WAL línea por línea. Devuelve
    /// también si el WAL tenía contenido (para compactarlo al inicializar).
    pub(crate) fn load_with_wal(&self) -> Result<(Vec<DownloadTask>, bool), String> {
        let mut tasks = self.load_snapshot()?;
        let mut had_wal_content = false;
        match fs::File::open(&self.wal_path) {
            Ok(file) => {
                for (index, line_result) in BufReader::new(file).lines().enumerate() {
                    let line = match line_result {
                        Ok(line) => line,
                        Err(error) => {
                            had_wal_content = true;
                            eprintln!(
                                "[MediaGlass] Advertencia: no se pudo leer la línea {} del WAL '{}': {error}",
                                index + 1,
                                self.wal_path.display()
                            );
                            continue;
                        }
                    };
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    had_wal_content = true;
                    match serde_json::from_str::<WalEntry>(trimmed) {
                        Ok(entry) => apply_wal_entry(&mut tasks, entry),
                        Err(error) => eprintln!(
                            "[MediaGlass] Advertencia: línea {} truncada o corrupta en '{}'; se omite: {error}",
                            index + 1,
                            self.wal_path.display()
                        ),
                    }
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "No se pudo leer '{}': {error}",
                    self.wal_path.display()
                ));
            }
        }
        Ok((tasks, had_wal_content))
    }

    /// Carga la cola lógica: snapshot base + entradas válidas del WAL.
    /// Un archivo inexistente o vacío produce una cola vacía.
    #[allow(dead_code)]
    pub fn load(&self) -> Result<Vec<DownloadTask>, String> {
        self.load_with_wal().map(|(tasks, _)| tasks)
    }

    /// Guarda un snapshot completo atómico y elimina el WAL pendiente.
    #[allow(dead_code)]
    pub fn save(&self, tasks: &[DownloadTask]) -> Result<(), String> {
        self.compact_snapshot(tasks)
    }

    /// Escribe queue.json en formato compacto (tmp + sync + rename) y limpia
    /// el WAL; el llamador debe serializar el acceso con el mutex de I/O.
    pub(crate) fn compact_snapshot(&self, tasks: &[DownloadTask]) -> Result<(), String> {
        let json = serde_json::to_vec(tasks)
            .map_err(|error| format!("No se pudo serializar la cola: {error}"))?;
        write_snapshot_atomic(&self.path, &json)?;
        self.clear_wal()
    }

    pub(crate) fn clear_wal(&self) -> Result<(), String> {
        match fs::remove_file(&self.wal_path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!(
                "No se pudo limpiar '{}': {error}",
                self.wal_path.display()
            )),
        }
    }

    /// Añade las entradas serializadas como JSONL en una única escritura append.
    pub(crate) fn append_raw(&self, entries: &[WalEntry]) -> Result<usize, String> {
        if entries.is_empty() {
            return Ok(0);
        }
        let mut buffer = String::new();
        for entry in entries {
            let line = serde_json::to_string(entry)
                .map_err(|error| format!("No se pudo serializar la entrada WAL: {error}"))?;
            buffer.push_str(&line);
            buffer.push('\n');
        }
        if let Some(parent) = self.wal_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|error| {
                    format!(
                        "No se pudo crear la carpeta '{}': {error}",
                        parent.display()
                    )
                })?;
            }
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.wal_path)
            .map_err(|error| {
                format!(
                    "No se pudo abrir '{}' para escritura: {error}",
                    self.wal_path.display()
                )
            })?;
        file.write_all(buffer.as_bytes()).map_err(|error| {
            format!("No se pudo escribir '{}': {error}", self.wal_path.display())
        })?;
        Ok(entries.len())
    }
}

/// Persistencia de la configuración local (config.json) y de los secretos en
/// Windows Credential Manager. config.json nunca contiene credenciales.
#[derive(Clone)]
pub struct ConfigStore {
    path: PathBuf,
    secrets: Arc<dyn SecretStore>,
}

impl std::fmt::Debug for ConfigStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfigStore")
            .field("path", &self.path)
            .finish()
    }
}

impl ConfigStore {
    pub fn new(path: impl Into<PathBuf>, secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            path: path.into(),
            secrets,
        }
    }

    fn read_config_file(&self) -> Result<AppConfig, String> {
        match fs::read_to_string(&self.path) {
            Ok(raw) if raw.trim().is_empty() => Ok(AppConfig::default()),
            Ok(raw) => serde_json::from_str(&raw).map_err(|error| {
                format!(
                    "El archivo '{}' no contiene una configuración válida: {error}",
                    self.path.display()
                )
            }),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(AppConfig::default()),
            Err(error) => Err(format!(
                "No se pudo leer '{}': {error}",
                self.path.display()
            )),
        }
    }

    fn write_config_file(&self, config: &AppConfig) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(config)
            .map_err(|error| format!("No se pudo serializar la configuración: {error}"))?;
        write_atomic(&self.path, &json)
    }

    fn read_secret(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self
            .secrets
            .get(key)?
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()))
    }

    fn load_active_secrets(&self, config: &mut AppConfig) -> Result<(), String> {
        config.pixiv_refresh_token = self
            .read_secret(PIXIV_REFRESH_TOKEN_KEY)?
            .unwrap_or_default();
        config.x_auth_token = self.read_secret(X_AUTH_TOKEN_KEY)?;
        config.x_ct0 = self.read_secret(X_CT0_KEY)?;
        Ok(())
    }

    /// Migra credenciales en claro de un config.json legado al SecretStore y
    /// reescribe el archivo inmediatamente sin los campos sensibles.
    fn migrate_legacy_secrets(&self, config: &mut AppConfig) -> Result<bool, String> {
        let legacy_pixiv = config.pixiv_refresh_token.trim().to_string();
        let legacy_x_auth = config
            .x_auth_token
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let legacy_x_ct0 = config
            .x_ct0
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);

        let mut migrated = false;
        if !legacy_pixiv.is_empty() {
            self.secrets.set(PIXIV_REFRESH_TOKEN_KEY, &legacy_pixiv)?;
            migrated = true;
        }
        if let Some(value) = legacy_x_auth.as_deref() {
            self.secrets.set(X_AUTH_TOKEN_KEY, value)?;
            migrated = true;
        }
        if let Some(value) = legacy_x_ct0.as_deref() {
            self.secrets.set(X_CT0_KEY, value)?;
            migrated = true;
        }
        if migrated {
            config.pixiv_refresh_token.clear();
            config.x_auth_token = None;
            config.x_ct0 = None;
            self.write_config_file(config)?;
        }
        Ok(migrated)
    }

    /// Carga config.json, migra credenciales legadas en claro al SecretStore y
    /// devuelve la configuración con los secretos activos en memoria.
    pub fn load(&self) -> Result<AppConfig, String> {
        let mut config = self.read_config_file()?;
        self.migrate_legacy_secrets(&mut config)?;
        self.load_active_secrets(&mut config)?;
        Ok(config)
    }

    fn sync_secret(&self, key: &str, value: Option<&str>) -> Result<(), String> {
        match value.map(str::trim).filter(|value| !value.is_empty()) {
            Some(value) => self.secrets.set(key, value),
            None => self.secrets.delete(key),
        }
    }

    /// Persiste los secretos exclusivamente en el SecretStore y después escribe
    /// config.json (sin credenciales). Si el Credential Manager falla, devuelve
    /// un error claro y no escribe nada en texto plano.
    pub fn save(&self, config: &AppConfig) -> Result<(), String> {
        self.sync_secret(
            PIXIV_REFRESH_TOKEN_KEY,
            Some(config.pixiv_refresh_token.as_str()),
        )?;
        self.sync_secret(X_AUTH_TOKEN_KEY, config.x_auth_token.as_deref())?;
        self.sync_secret(X_CT0_KEY, config.x_ct0.as_deref())?;
        self.write_config_file(config)
    }

    /// Guarda solo preferencias/estado en config.json sin tocar el SecretStore.
    pub fn save_settings(&self, config: &AppConfig) -> Result<(), String> {
        self.write_config_file(config)
    }

    /// Devuelve la lista de contraseñas frecuentes de archivos desde el vault.
    pub fn archive_passwords(&self) -> Result<Vec<String>, String> {
        load_archive_passwords(self.secrets.as_ref())
    }

    /// Reemplaza la lista de contraseñas frecuentes en el vault.
    pub fn set_archive_passwords(&self, passwords: &[String]) -> Result<usize, String> {
        save_archive_passwords(self.secrets.as_ref(), passwords)
    }

    /// Limpia todas las contraseñas frecuentes del vault.
    pub fn clear_archive_passwords(&self) -> Result<(), String> {
        clear_archive_passwords(self.secrets.as_ref())
    }
}

/// Progreso resumido de la tarea que se está descargando ahora.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadingProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

/// Resumen ligero de la cola para emitir métricas globales sin clonar tareas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QueueMetricsSnapshot {
    pub total_count: usize,
    pub completed_count: usize,
    pub active_count: usize,
    pub downloading: Option<DownloadingProgress>,
}

/// Información de un lote que acaba de completarse por entero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupCompletion {
    pub group_id: String,
    pub group_title: String,
    pub completed_count: usize,
}

/// Selección de tareas para operaciones de prioridad u orden manual.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueSelection {
    Tasks(Vec<String>),
    Group(String),
}

/// Resultado de una mutación de cola: snapshot completo para la respuesta del
/// comando y solo las tareas modificadas para emitir el delta de UI.
#[derive(Debug, Clone)]
pub struct QueueMutation {
    pub tasks: Vec<DownloadTask>,
    pub changed: Vec<DownloadTask>,
}

/// Resultado compacto de una mutación de cola: solo las tareas modificadas.
#[derive(Debug, Clone)]
pub struct QueueDeltaMutation {
    pub changed: Vec<DownloadTask>,
}

#[derive(Debug)]
struct WalIoState {
    wal_ops: usize,
    /// Marca el inicio de la ventana actual de WAL o la última compactación.
    last_compact: Instant,
}

fn upsert_entry(changed: &[DownloadTask]) -> Option<WalEntry> {
    match changed {
        [] => None,
        [task] => Some(WalEntry::Upsert { task: task.clone() }),
        tasks => Some(WalEntry::UpsertMany {
            tasks: tasks.to_vec(),
        }),
    }
}

/// Resuelve una selección de cola a IDs de tareas existentes.
fn selection_task_ids(
    tasks: &[DownloadTask],
    selection: QueueSelection,
) -> Result<Vec<String>, String> {
    match selection {
        QueueSelection::Tasks(ids) => {
            let mut out = Vec::new();
            for raw in ids {
                let id = raw.trim();
                if id.is_empty() || out.iter().any(|existing| existing == id) {
                    continue;
                }
                if tasks.iter().any(|task| task.id == id) {
                    out.push(id.to_string());
                }
            }
            Ok(out)
        }
        QueueSelection::Group(group_id) => {
            let gid = group_id.trim();
            if gid.is_empty() {
                return Err("El identificador del lote no es válido.".to_string());
            }
            let mut members: Vec<(u64, usize, String)> = tasks
                .iter()
                .enumerate()
                .filter(|(_, task)| task.group_id.trim() == gid)
                .map(|(index, task)| (task.queue_order, index, task.id.clone()))
                .collect();
            members.sort();
            Ok(members.into_iter().map(|(_, _, id)| id).collect())
        }
    }
}

/// Calcula hasta `count` valores de queue_order estrictamente entre `prev` y `next`.
/// Devuelve `None` si no hay hueco suficiente y hace falta reindexar.
fn assign_sparse_orders(prev: Option<u64>, next: Option<u64>, count: usize) -> Option<Vec<u64>> {
    if count == 0 {
        return Some(Vec::new());
    }
    let count_u64 = count as u64;
    let mut out = Vec::with_capacity(count);
    match (prev, next) {
        (None, Some(next_order)) => {
            if next_order <= count_u64 {
                return None;
            }
            let step = next_order / (count_u64 + 1);
            if step == 0 {
                return None;
            }
            for index in 1..=count_u64 {
                let value = step.checked_mul(index)?;
                if value == 0 || value >= next_order {
                    return None;
                }
                out.push(value);
            }
        }
        (Some(prev_order), Some(next_order)) => {
            if next_order <= prev_order {
                return None;
            }
            let gap = next_order - prev_order;
            if gap <= count_u64 {
                return None;
            }
            let step = gap / (count_u64 + 1);
            if step == 0 {
                return None;
            }
            for index in 1..=count_u64 {
                let value = prev_order.checked_add(step.checked_mul(index)?)?;
                if value <= prev_order || value >= next_order {
                    return None;
                }
                out.push(value);
            }
        }
        (Some(prev_order), None) => {
            let mut current = prev_order;
            for _ in 0..count {
                current = current.checked_add(QUEUE_ORDER_STEP)?;
                out.push(current);
            }
        }
        (None, None) => {
            let mut current = 0u64;
            for _ in 0..count {
                current = current.checked_add(QUEUE_ORDER_STEP)?;
                out.push(current);
            }
        }
    }
    Some(out)
}

/// Cola en memoria respaldada por queue.json + queue.wal.jsonl.
pub struct QueueManager {
    store: QueueStore,
    tasks: Mutex<Vec<DownloadTask>>,
    /// Mutex dedicado de I/O para serializar append_wal y compact_snapshot.
    io_state: Mutex<WalIoState>,
    notify: Notify,
    /// Canales de cancelación por tarea activa (para quitar lotes en caliente).
    cancel_senders: Mutex<HashMap<String, watch::Sender<bool>>>,
    /// Tareas cuya cancelación se pidió antes de que el motor abriera su canal.
    cancelled_pending: Mutex<HashSet<String>>,
    /// Grupos ya notificados como completados para evitar avisos duplicados.
    notified_groups: Mutex<HashSet<String>>,
}

impl QueueManager {
    /// Crea una cola vacía en memoria respaldada por el store indicado.
    pub fn empty(store: QueueStore) -> Self {
        Self {
            store,
            tasks: Mutex::new(Vec::new()),
            io_state: Mutex::new(WalIoState {
                wal_ops: 0,
                last_compact: Instant::now(),
            }),
            notify: Notify::new(),
            cancel_senders: Mutex::new(HashMap::new()),
            cancelled_pending: Mutex::new(HashSet::new()),
            notified_groups: Mutex::new(HashSet::new()),
        }
    }

    /// Carga queue.json y normaliza tareas que quedaron a medias.
    ///
    /// - Downloading (la app se cerró durante la descarga) pasa a Queued.
    /// - Las tareas no completadas sincronizan downloaded_bytes con el tamaño
    ///   real de su archivo .part para reanudar con HTTP Range.
    pub fn load(store: QueueStore) -> Result<Self, String> {
        let (mut tasks, had_wal) = store.load_with_wal()?;
        let normalized = normalize_loaded_tasks(&mut tasks);
        if normalized || had_wal {
            // Compacta el WAL reproducido (o la normalización) al arrancar.
            store.compact_snapshot(&tasks)?;
        }
        Ok(Self {
            store,
            tasks: Mutex::new(tasks),
            io_state: Mutex::new(WalIoState {
                wal_ops: 0,
                last_compact: Instant::now(),
            }),
            notify: Notify::new(),
            cancel_senders: Mutex::new(HashMap::new()),
            cancelled_pending: Mutex::new(HashSet::new()),
            notified_groups: Mutex::new(HashSet::new()),
        })
    }

    /// Devuelve una copia de la cola completa.
    pub async fn snapshot(&self) -> Vec<DownloadTask> {
        self.tasks.lock().await.clone()
    }

    /// Devuelve el número total de tareas sin clonar la cola.
    pub async fn task_count(&self) -> usize {
        self.tasks.lock().await.len()
    }

    /// Devuelve una copia de una sola tarea por ID (sin clonar toda la cola).
    pub async fn get_task(&self, id: &str) -> Option<DownloadTask> {
        let target = id.trim();
        if target.is_empty() {
            return None;
        }
        self.tasks
            .lock()
            .await
            .iter()
            .find(|task| task.id == target)
            .cloned()
    }

    fn should_compact(io: &WalIoState) -> bool {
        io.wal_ops >= WAL_COMPACT_THRESHOLD_OPS
            || (io.wal_ops > 0 && io.last_compact.elapsed() >= WAL_COMPACT_INTERVAL)
    }

    async fn append_wal_and_measure(&self, entries: &[WalEntry]) -> Result<bool, String> {
        if entries.is_empty() {
            return Ok(false);
        }
        let mut io = self.io_state.lock().await;
        if io.wal_ops == 0 {
            io.last_compact = Instant::now();
        }
        let count = self.store.append_raw(entries)?;
        io.wal_ops = io.wal_ops.saturating_add(count);
        Ok(Self::should_compact(&io))
    }

    async fn compact_snapshot_locked(&self, tasks: &[DownloadTask]) -> Result<(), String> {
        let mut io = self.io_state.lock().await;
        self.store.compact_snapshot(tasks)?;
        io.wal_ops = 0;
        io.last_compact = Instant::now();
        Ok(())
    }

    /// Añade entradas al WAL append-only (una sola escritura) y compacta si
    /// se alcanzó el umbral de entradas o el intervalo máximo.
    #[allow(dead_code)]
    pub async fn append_wal(&self, entries: &[WalEntry]) -> Result<(), String> {
        if entries.is_empty() {
            return Ok(());
        }
        let should_compact = self.append_wal_and_measure(entries).await?;
        if should_compact {
            self.compact_snapshot().await?;
        }
        Ok(())
    }

    /// Variante interna usada con el lock de tareas ya tomado: el orden de
    /// locks es siempre tasks -> io_state para evitar interbloqueos.
    async fn append_wal_for_tasks(
        &self,
        entries: &[WalEntry],
        tasks: &[DownloadTask],
    ) -> Result<(), String> {
        if entries.is_empty() {
            return Ok(());
        }
        let should_compact = self.append_wal_and_measure(entries).await?;
        if should_compact {
            if let Err(error) = self.compact_snapshot_locked(tasks).await {
                // El WAL sigue siendo válido; se reintentará en la próxima operación.
                eprintln!(
                    "[MediaGlass] Advertencia: no se pudo compactar el WAL de la cola: {error}"
                );
            }
        }
        Ok(())
    }

    async fn persist_wal_change(
        &self,
        entries: Vec<WalEntry>,
        tasks: &mut Vec<DownloadTask>,
        original: Vec<DownloadTask>,
    ) -> Result<(), String> {
        if entries.is_empty() {
            return Ok(());
        }
        if let Err(error) = self.append_wal_for_tasks(&entries, tasks).await {
            *tasks = original;
            return Err(error);
        }
        Ok(())
    }

    /// Compacta atómicamente el snapshot completo en queue.json y limpia el WAL.
    pub async fn compact_snapshot(&self) -> Result<(), String> {
        let tasks = self.tasks.lock().await;
        self.compact_snapshot_locked(&tasks).await
    }

    /// Fuerza la compactación del WAL pendiente antes de cerrar la aplicación.
    pub async fn flush(&self) -> Result<(), String> {
        self.compact_snapshot().await
    }

    /// Devuelve los datos del lote si todas sus tareas están completadas.
    pub async fn group_completion_if_complete(&self, group_id: &str) -> Option<GroupCompletion> {
        if group_id.trim().is_empty() {
            return None;
        }
        let tasks = self.tasks.lock().await;
        let mut completed_count = 0usize;
        let mut title: Option<String> = None;
        let mut found = false;
        for task in tasks.iter().filter(|task| task.group_id == group_id) {
            found = true;
            if !matches!(task.status, TaskStatus::Completed) {
                return None;
            }
            completed_count += 1;
            if title.is_none() && !task.group_title.trim().is_empty() {
                title = Some(task.group_title.trim().to_string());
            }
        }
        if !found {
            return None;
        }
        let mut notified = self.notified_groups.lock().await;
        if !notified.insert(group_id.to_string()) {
            return None;
        }
        Some(GroupCompletion {
            group_id: group_id.to_string(),
            group_title: title.unwrap_or_else(|| group_id.to_string()),
            completed_count,
        })
    }

    /// Devuelve solo los contadores y el progreso de la descarga activa.
    pub async fn metrics_snapshot(&self) -> QueueMetricsSnapshot {
        let tasks = self.tasks.lock().await;
        let mut summary = QueueMetricsSnapshot {
            total_count: tasks.len(),
            ..QueueMetricsSnapshot::default()
        };
        for task in tasks.iter() {
            match &task.status {
                TaskStatus::Completed => summary.completed_count += 1,
                TaskStatus::Failed(_) => {}
                TaskStatus::Queued | TaskStatus::Paused => summary.active_count += 1,
                TaskStatus::Downloading => {
                    summary.active_count += 1;
                    if summary.downloading.is_none() {
                        summary.downloading = Some(DownloadingProgress {
                            downloaded_bytes: task.downloaded_bytes,
                            total_bytes: task.total_bytes,
                        });
                    }
                }
            }
        }
        summary
    }

    /// Espera a que haya trabajo nuevo o cambios en la cola.
    pub async fn notified(&self) {
        self.notify.notified().await;
    }

    /// Agrega tareas nuevas, las persiste y despierta al motor.
    pub async fn add_tasks(
        &self,
        new_tasks: Vec<DownloadTask>,
    ) -> Result<Vec<DownloadTask>, String> {
        if new_tasks.is_empty() {
            return Ok(Vec::new());
        }

        let mut tasks = self.tasks.lock().await;
        let start = tasks.len();
        let mut next_order = tasks
            .iter()
            .map(|existing| existing.queue_order)
            .max()
            .unwrap_or(0);
        for task in new_tasks.iter() {
            if !task.group_id.trim().is_empty() {
                self.notified_groups
                    .lock()
                    .await
                    .remove(task.group_id.trim());
            }
        }
        for mut task in new_tasks {
            task.status = TaskStatus::Queued;
            task.error = None;
            task.attempts = 0;
            if task.id.trim().is_empty() || tasks.iter().any(|existing| existing.id == task.id) {
                task.id = Uuid::new_v4().to_string();
            }
            backfill_group_fields(&mut task);
            if task.queue_order == 0 {
                next_order = next_order.saturating_add(QUEUE_ORDER_STEP);
                task.queue_order = next_order;
            } else if task.queue_order > next_order {
                next_order = task.queue_order;
            }
            tasks.push(task);
        }

        let added = tasks[start..].to_vec();
        let entries = vec![WalEntry::UpsertMany {
            tasks: added.clone(),
        }];
        if let Err(error) = self.append_wal_for_tasks(&entries, &tasks).await {
            tasks.truncate(start);
            return Err(error);
        }
        drop(tasks);
        self.notify.notify_one();
        Ok(added)
    }

    /// Toma la siguiente tarea `Queued` ordenada por prioridad descendente y
    /// `queue_order` ascendente, y la marca como Downloading.
    ///
    /// El claim se registra en el WAL para conservar el estado lógico; si la
    /// app se cierra abruptamente, la carga normaliza Downloading a Queued.
    pub async fn claim_next(&self) -> Option<DownloadTask> {
        let mut tasks = self.tasks.lock().await;
        let position = tasks
            .iter()
            .enumerate()
            .filter(|(_, task)| matches!(task.status, TaskStatus::Queued))
            .min_by_key(|(index, task)| (Reverse(task.priority), task.queue_order, *index))
            .map(|(index, _)| index)?;
        let task = &mut tasks[position];
        task.status = TaskStatus::Downloading;
        task.error = None;
        task.attempts = 0;
        let updated = task.clone();
        if let Err(error) = self
            .append_wal_for_tasks(
                &[WalEntry::Upsert {
                    task: updated.clone(),
                }],
                &tasks,
            )
            .await
        {
            eprintln!("[MediaGlass] Advertencia: no se pudo persistir el claim en el WAL: {error}");
        }
        Some(updated)
    }

    /// Actualiza el progreso en memoria (sin escribir en disco en cada chunk).
    pub async fn update_progress(
        &self,
        id: &str,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
    ) -> Option<DownloadTask> {
        let mut tasks = self.tasks.lock().await;
        let task = tasks.iter_mut().find(|task| task.id == id)?;
        task.downloaded_bytes = downloaded_bytes;
        task.total_bytes = total_bytes;
        Some(task.clone())
    }

    /// Marca una tarea como pausada y persiste el progreso actual.
    pub async fn mark_paused(&self, id: &str) -> Result<Option<DownloadTask>, String> {
        let mut tasks = self.tasks.lock().await;
        let original = tasks.clone();
        let Some(task) = tasks.iter_mut().find(|task| task.id == id) else {
            return Ok(None);
        };
        if matches!(task.status, TaskStatus::Completed | TaskStatus::Failed(_)) {
            return Ok(Some(task.clone()));
        }

        task.status = TaskStatus::Paused;
        task.error = None;
        let updated = task.clone();
        self.persist_wal_change(
            vec![WalEntry::Upsert {
                task: updated.clone(),
            }],
            &mut tasks,
            original,
        )
        .await?;
        Ok(Some(updated))
    }

    /// Registra un reintento automático conservando el progreso parcial.
    pub async fn mark_retrying(
        &self,
        id: &str,
        attempts: u32,
        reason: &str,
    ) -> Result<Option<DownloadTask>, String> {
        let reason = clean_reason(reason);
        let mut tasks = self.tasks.lock().await;
        let original = tasks.clone();
        let Some(task) = tasks.iter_mut().find(|task| task.id == id) else {
            return Ok(None);
        };

        task.attempts = attempts;
        task.error = Some(reason);
        let updated = task.clone();
        self.persist_wal_change(
            vec![WalEntry::Upsert {
                task: updated.clone(),
            }],
            &mut tasks,
            original,
        )
        .await?;
        Ok(Some(updated))
    }

    /// Marca una tarea como completada y persiste el tamaño final.
    pub async fn mark_completed(
        &self,
        id: &str,
        final_size: u64,
    ) -> Result<Option<DownloadTask>, String> {
        let mut tasks = self.tasks.lock().await;
        let original = tasks.clone();
        let Some(task) = tasks.iter_mut().find(|task| task.id == id) else {
            return Ok(None);
        };

        task.status = TaskStatus::Completed;
        task.downloaded_bytes = final_size;
        task.total_bytes = Some(task.total_bytes.unwrap_or(final_size).max(final_size));
        task.error = None;
        task.attempts = 0;
        let updated = task.clone();
        self.persist_wal_change(
            vec![WalEntry::Upsert {
                task: updated.clone(),
            }],
            &mut tasks,
            original,
        )
        .await?;
        Ok(Some(updated))
    }

    /// Marca una tarea como fallida con un motivo legible.
    pub async fn mark_failed(
        &self,
        id: &str,
        reason: &str,
    ) -> Result<Option<DownloadTask>, String> {
        let reason = clean_reason(reason);
        let mut tasks = self.tasks.lock().await;
        let original = tasks.clone();
        let Some(task) = tasks.iter_mut().find(|task| task.id == id) else {
            return Ok(None);
        };

        task.status = TaskStatus::Failed(reason.clone());
        task.error = Some(reason);
        let updated = task.clone();
        self.persist_wal_change(
            vec![WalEntry::Upsert {
                task: updated.clone(),
            }],
            &mut tasks,
            original,
        )
        .await?;
        Ok(Some(updated))
    }

    /// Marca como pausadas todas las tareas actualmente en descarga.
    pub async fn pause_active(&self) -> Result<QueueMutation, String> {
        let mut tasks = self.tasks.lock().await;
        let original = tasks.clone();
        let mut changed = Vec::new();
        for task in tasks.iter_mut() {
            if matches!(task.status, TaskStatus::Downloading) {
                task.status = TaskStatus::Paused;
                task.error = None;
                changed.push(task.clone());
            }
        }
        if !changed.is_empty() {
            if let Some(entry) = upsert_entry(&changed) {
                self.persist_wal_change(vec![entry], &mut tasks, original)
                    .await?;
            }
        }
        Ok(QueueMutation {
            tasks: tasks.clone(),
            changed,
        })
    }

    /// Devuelve las tareas pausadas a la cola y despierta al motor.
    pub async fn resume_paused(&self) -> Result<QueueMutation, String> {
        let mut tasks = self.tasks.lock().await;
        let original = tasks.clone();
        let mut changed = Vec::new();
        for task in tasks.iter_mut() {
            if matches!(task.status, TaskStatus::Paused) {
                task.status = TaskStatus::Queued;
                changed.push(task.clone());
            }
        }
        if !changed.is_empty() {
            if let Some(entry) = upsert_entry(&changed) {
                self.persist_wal_change(vec![entry], &mut tasks, original)
                    .await?;
            }
        }
        let snapshot = tasks.clone();
        drop(tasks);
        if !changed.is_empty() {
            self.notify.notify_one();
        }
        Ok(QueueMutation {
            tasks: snapshot,
            changed,
        })
    }

    /// Pausa solo las tareas seleccionadas que estén en cola o descargándose.
    pub async fn pause_tasks(&self, ids: &[String]) -> Result<QueueMutation, String> {
        let targets: HashSet<&str> = ids
            .iter()
            .map(String::as_str)
            .filter(|id| !id.is_empty())
            .collect();
        if targets.is_empty() {
            return Ok(QueueMutation {
                tasks: self.snapshot().await,
                changed: Vec::new(),
            });
        }
        let mut tasks = self.tasks.lock().await;
        let original = tasks.clone();
        let mut active_ids = Vec::new();
        let mut changed = Vec::new();
        for task in tasks.iter_mut() {
            if !targets.contains(task.id.as_str()) {
                continue;
            }
            match task.status {
                TaskStatus::Queued | TaskStatus::Downloading => {
                    if matches!(task.status, TaskStatus::Downloading) {
                        active_ids.push(task.id.clone());
                    }
                    task.status = TaskStatus::Paused;
                    task.error = None;
                    changed.push(task.clone());
                }
                _ => {}
            }
        }
        if !changed.is_empty() {
            if let Some(entry) = upsert_entry(&changed) {
                self.persist_wal_change(vec![entry], &mut tasks, original)
                    .await?;
            }
        }
        let snapshot = tasks.clone();
        drop(tasks);
        for id in active_ids {
            self.signal_cancellation(&id).await;
        }
        Ok(QueueMutation {
            tasks: snapshot,
            changed,
        })
    }

    /// Reanuda las tareas pausadas seleccionadas y reintenta las fallidas.
    pub async fn resume_tasks(&self, ids: &[String]) -> Result<QueueMutation, String> {
        let targets: HashSet<&str> = ids
            .iter()
            .map(String::as_str)
            .filter(|id| !id.is_empty())
            .collect();
        if targets.is_empty() {
            return Ok(QueueMutation {
                tasks: self.snapshot().await,
                changed: Vec::new(),
            });
        }
        let mut tasks = self.tasks.lock().await;
        let original = tasks.clone();
        let mut changed = Vec::new();
        let mut resumed_ids = Vec::new();
        for task in tasks.iter_mut() {
            if !targets.contains(task.id.as_str()) {
                continue;
            }
            match task.status {
                TaskStatus::Paused => {
                    task.status = TaskStatus::Queued;
                    task.error = None;
                    resumed_ids.push(task.id.clone());
                    changed.push(task.clone());
                }
                TaskStatus::Failed(_) => {
                    task.status = TaskStatus::Queued;
                    task.error = None;
                    task.attempts = 0;
                    resumed_ids.push(task.id.clone());
                    changed.push(task.clone());
                }
                _ => {}
            }
        }
        if !changed.is_empty() {
            if let Some(entry) = upsert_entry(&changed) {
                self.persist_wal_change(vec![entry], &mut tasks, original)
                    .await?;
            }
        }
        let snapshot = tasks.clone();
        drop(tasks);
        if !changed.is_empty() {
            // Una tarea reanudada no debe heredar una cancelación pendiente.
            let mut pending = self.cancelled_pending.lock().await;
            for id in &resumed_ids {
                pending.remove(id);
            }
            drop(pending);
            self.notify.notify_one();
        }
        Ok(QueueMutation {
            tasks: snapshot,
            changed,
        })
    }

    /// Cancela la descarga de las tareas seleccionadas y las deja pausadas.
    ///
    /// Las tareas activas reciben la señal de cancelación para que el motor
    /// aborte solo esas descargas sin detener las demás.
    pub async fn cancel_tasks(&self, ids: &[String]) -> Result<QueueMutation, String> {
        let targets: HashSet<&str> = ids
            .iter()
            .map(String::as_str)
            .filter(|id| !id.is_empty())
            .collect();
        if targets.is_empty() {
            return Ok(QueueMutation {
                tasks: self.snapshot().await,
                changed: Vec::new(),
            });
        }
        let mut tasks = self.tasks.lock().await;
        let original = tasks.clone();
        let mut active_ids = Vec::new();
        let mut changed = Vec::new();
        for task in tasks.iter_mut() {
            if !targets.contains(task.id.as_str()) {
                continue;
            }
            match task.status {
                TaskStatus::Queued | TaskStatus::Downloading | TaskStatus::Paused => {
                    if matches!(task.status, TaskStatus::Downloading) {
                        active_ids.push(task.id.clone());
                    }
                    task.status = TaskStatus::Paused;
                    task.error = None;
                    changed.push(task.clone());
                }
                _ => {}
            }
        }
        if !changed.is_empty() {
            if let Some(entry) = upsert_entry(&changed) {
                self.persist_wal_change(vec![entry], &mut tasks, original)
                    .await?;
            }
        }
        let snapshot = tasks.clone();
        drop(tasks);
        for id in active_ids {
            self.signal_cancellation(&id).await;
        }
        Ok(QueueMutation {
            tasks: snapshot,
            changed,
        })
    }

    /// Detiene todas las descargas activas y en cola, dejándolas pausadas.
    pub async fn stop_all(&self) -> Result<QueueMutation, String> {
        let mut tasks = self.tasks.lock().await;
        let original = tasks.clone();
        let mut active_ids = Vec::new();
        let mut changed = Vec::new();
        for task in tasks.iter_mut() {
            if matches!(task.status, TaskStatus::Queued | TaskStatus::Downloading) {
                if matches!(task.status, TaskStatus::Downloading) {
                    active_ids.push(task.id.clone());
                }
                task.status = TaskStatus::Paused;
                task.error = None;
                changed.push(task.clone());
            }
        }
        if !changed.is_empty() {
            if let Some(entry) = upsert_entry(&changed) {
                self.persist_wal_change(vec![entry], &mut tasks, original)
                    .await?;
            }
        }
        let snapshot = tasks.clone();
        drop(tasks);
        for id in active_ids {
            self.signal_cancellation(&id).await;
        }
        Ok(QueueMutation {
            tasks: snapshot,
            changed,
        })
    }

    /// Devuelve las tareas fallidas a la cola, limpiando error y reintentos.
    pub async fn retry_failed(&self) -> Result<QueueMutation, String> {
        let mut tasks = self.tasks.lock().await;
        let original = tasks.clone();
        let mut changed = Vec::new();
        for task in tasks.iter_mut() {
            if matches!(task.status, TaskStatus::Failed(_)) {
                task.status = TaskStatus::Queued;
                task.error = None;
                task.attempts = 0;
                changed.push(task.clone());
            }
        }
        if !changed.is_empty() {
            if let Some(entry) = upsert_entry(&changed) {
                self.persist_wal_change(vec![entry], &mut tasks, original)
                    .await?;
            }
        }
        let snapshot = tasks.clone();
        drop(tasks);
        if !changed.is_empty() {
            self.notify.notify_one();
        }
        Ok(QueueMutation {
            tasks: snapshot,
            changed,
        })
    }
    /// Pausa solo las tareas activas o en cola de un lote, sin tocar otros lotes.
    pub async fn pause_batch(&self, group_id: &str) -> Result<QueueDeltaMutation, String> {
        let gid = group_id.trim();
        if gid.is_empty() {
            return Err("El identificador del lote no es válido.".to_string());
        }
        let mut tasks = self.tasks.lock().await;
        let mut active_ids = Vec::new();
        let mut changed = Vec::new();
        let mut rollback: Vec<(usize, TaskStatus, Option<String>)> = Vec::new();
        for (index, task) in tasks.iter_mut().enumerate() {
            if task.group_id.trim() != gid {
                continue;
            }
            match &task.status {
                TaskStatus::Queued | TaskStatus::Downloading => {
                    if matches!(task.status, TaskStatus::Downloading) {
                        active_ids.push(task.id.clone());
                    }
                    rollback.push((index, task.status.clone(), task.error.clone()));
                    task.status = TaskStatus::Paused;
                    task.error = None;
                    changed.push(task.clone());
                }
                _ => {}
            }
        }
        if !changed.is_empty() {
            if let Some(entry) = upsert_entry(&changed) {
                if let Err(error) = self.append_wal_for_tasks(&[entry], &tasks).await {
                    for (index, status, error_message) in rollback.into_iter().rev() {
                        if let Some(task) = tasks.get_mut(index) {
                            task.status = status;
                            task.error = error_message;
                        }
                    }
                    return Err(error);
                }
            }
        }
        drop(tasks);
        for id in active_ids {
            self.signal_cancellation(&id).await;
        }
        Ok(QueueDeltaMutation { changed })
    }

    /// Reanuda las tareas pausadas o fallidas de un lote y despierta al motor.
    pub async fn resume_batch(&self, group_id: &str) -> Result<QueueDeltaMutation, String> {
        let gid = group_id.trim();
        if gid.is_empty() {
            return Err("El identificador del lote no es válido.".to_string());
        }
        let mut tasks = self.tasks.lock().await;
        let mut changed = Vec::new();
        let mut resumed_ids = Vec::new();
        let mut rollback: Vec<(usize, TaskStatus, Option<String>, u32)> = Vec::new();
        for (index, task) in tasks.iter_mut().enumerate() {
            if task.group_id.trim() != gid {
                continue;
            }
            match &task.status {
                TaskStatus::Paused => {
                    rollback.push((
                        index,
                        task.status.clone(),
                        task.error.clone(),
                        task.attempts,
                    ));
                    task.status = TaskStatus::Queued;
                    task.error = None;
                    resumed_ids.push(task.id.clone());
                    changed.push(task.clone());
                }
                TaskStatus::Failed(_) => {
                    rollback.push((
                        index,
                        task.status.clone(),
                        task.error.clone(),
                        task.attempts,
                    ));
                    task.status = TaskStatus::Queued;
                    task.error = None;
                    task.attempts = 0;
                    resumed_ids.push(task.id.clone());
                    changed.push(task.clone());
                }
                _ => {}
            }
        }
        if !changed.is_empty() {
            if let Some(entry) = upsert_entry(&changed) {
                if let Err(error) = self.append_wal_for_tasks(&[entry], &tasks).await {
                    for (index, status, error_message, attempts) in rollback.into_iter().rev() {
                        if let Some(task) = tasks.get_mut(index) {
                            task.status = status;
                            task.error = error_message;
                            task.attempts = attempts;
                        }
                    }
                    return Err(error);
                }
            }
        }
        drop(tasks);
        if !changed.is_empty() {
            let mut pending = self.cancelled_pending.lock().await;
            for id in &resumed_ids {
                pending.remove(id);
            }
            drop(pending);
            self.notify.notify_one();
        }
        Ok(QueueDeltaMutation { changed })
    }

    /// Cancela las tareas no completadas de un lote y señala cancelación
    /// cooperativa solo a las que estén descargándose en ese lote.
    pub async fn cancel_batch(&self, group_id: &str) -> Result<QueueDeltaMutation, String> {
        let gid = group_id.trim();
        if gid.is_empty() {
            return Err("El identificador del lote no es válido.".to_string());
        }
        let mut tasks = self.tasks.lock().await;
        let mut active_ids = Vec::new();
        let mut changed = Vec::new();
        let mut rollback: Vec<(usize, TaskStatus, Option<String>)> = Vec::new();
        for (index, task) in tasks.iter_mut().enumerate() {
            if task.group_id.trim() != gid {
                continue;
            }
            match &task.status {
                TaskStatus::Queued | TaskStatus::Downloading | TaskStatus::Paused => {
                    if matches!(task.status, TaskStatus::Downloading) {
                        active_ids.push(task.id.clone());
                    }
                    rollback.push((index, task.status.clone(), task.error.clone()));
                    task.status = TaskStatus::Paused;
                    task.error = None;
                    changed.push(task.clone());
                }
                _ => {}
            }
        }
        if !changed.is_empty() {
            if let Some(entry) = upsert_entry(&changed) {
                if let Err(error) = self.append_wal_for_tasks(&[entry], &tasks).await {
                    for (index, status, error_message) in rollback.into_iter().rev() {
                        if let Some(task) = tasks.get_mut(index) {
                            task.status = status;
                            task.error = error_message;
                        }
                    }
                    return Err(error);
                }
            }
        }
        drop(tasks);
        for id in active_ids {
            self.signal_cancellation(&id).await;
        }
        Ok(QueueDeltaMutation { changed })
    }

    /// Cambia la prioridad de una tarea individual o de todo un lote.
    pub async fn set_priority(
        &self,
        selection: QueueSelection,
        priority: TaskPriority,
    ) -> Result<QueueDeltaMutation, String> {
        let mut tasks = self.tasks.lock().await;
        let targets: HashSet<String> = match selection {
            QueueSelection::Tasks(ids) => ids
                .into_iter()
                .map(|id| id.trim().to_string())
                .filter(|id| !id.is_empty())
                .collect(),
            QueueSelection::Group(group_id) => {
                let gid = group_id.trim();
                if gid.is_empty() {
                    return Err("El identificador del lote no es válido.".to_string());
                }
                tasks
                    .iter()
                    .filter(|task| task.group_id.trim() == gid)
                    .map(|task| task.id.clone())
                    .collect()
            }
        };
        if targets.is_empty() {
            return Ok(QueueDeltaMutation {
                changed: Vec::new(),
            });
        }
        let mut changed = Vec::new();
        let mut rollback: Vec<(usize, TaskPriority)> = Vec::new();
        for (index, task) in tasks.iter_mut().enumerate() {
            if targets.contains(&task.id) && task.priority != priority {
                rollback.push((index, task.priority));
                task.priority = priority;
                changed.push(task.clone());
            }
        }
        if !changed.is_empty() {
            if let Some(entry) = upsert_entry(&changed) {
                if let Err(error) = self.append_wal_for_tasks(&[entry], &tasks).await {
                    for (index, previous_priority) in rollback.into_iter().rev() {
                        if let Some(task) = tasks.get_mut(index) {
                            task.priority = previous_priority;
                        }
                    }
                    return Err(error);
                }
            }
        }
        drop(tasks);
        if !changed.is_empty() {
            self.notify.notify_one();
        }
        Ok(QueueDeltaMutation { changed })
    }

    /// Mueve al inicio de la cola las tareas indicadas o todo un lote,
    /// usando queue_order disperso cuando hay hueco antes del primero.
    pub async fn move_to_top(
        &self,
        selection: QueueSelection,
    ) -> Result<QueueDeltaMutation, String> {
        let mut tasks = self.tasks.lock().await;
        let target_ids = selection_task_ids(&tasks, selection)?;
        if target_ids.is_empty() {
            return Ok(QueueDeltaMutation {
                changed: Vec::new(),
            });
        }
        let target_set: HashSet<&str> = target_ids.iter().map(String::as_str).collect();
        let mut remaining: Vec<(u64, usize, String)> = tasks
            .iter()
            .enumerate()
            .filter(|(_, task)| !target_set.contains(task.id.as_str()))
            .map(|(index, task)| (task.queue_order, index, task.id.clone()))
            .collect();
        remaining.sort();
        let next_order = remaining.first().map(|(order, _, _)| *order);
        let index_by_id: HashMap<String, usize> = tasks
            .iter()
            .enumerate()
            .map(|(index, task)| (task.id.clone(), index))
            .collect();
        let mut changed = Vec::new();
        let mut rollback: Vec<(usize, u64)> = Vec::new();
        if let Some(orders) = assign_sparse_orders(None, next_order, target_ids.len()) {
            for (id, desired) in target_ids.iter().zip(orders) {
                let Some(&index) = index_by_id.get(id) else {
                    continue;
                };
                if tasks[index].queue_order != desired {
                    rollback.push((index, tasks[index].queue_order));
                    tasks[index].queue_order = desired;
                    changed.push(tasks[index].clone());
                }
            }
        } else {
            let mut ordered_ids = target_ids;
            ordered_ids.extend(remaining.into_iter().map(|(_, _, id)| id));
            for (position, id) in ordered_ids.iter().enumerate() {
                let Some(&index) = index_by_id.get(id) else {
                    continue;
                };
                let desired = (position as u64 + 1).saturating_mul(QUEUE_ORDER_STEP);
                if tasks[index].queue_order != desired {
                    rollback.push((index, tasks[index].queue_order));
                    tasks[index].queue_order = desired;
                    changed.push(tasks[index].clone());
                }
            }
        }
        if !changed.is_empty() {
            if let Some(entry) = upsert_entry(&changed) {
                if let Err(error) = self.append_wal_for_tasks(&[entry], &tasks).await {
                    for (index, previous_order) in rollback.into_iter().rev() {
                        if let Some(task) = tasks.get_mut(index) {
                            task.queue_order = previous_order;
                        }
                    }
                    return Err(error);
                }
            }
        }
        drop(tasks);
        if !changed.is_empty() {
            self.notify.notify_one();
        }
        Ok(QueueDeltaMutation { changed })
    }

    /// Mueve un lote o tarea justo antes/después de otro lote o tarea.
    /// Con orden disperso solo cambia queue_order de las tareas movidas; si no
    /// hay hueco suficiente reindexa la cola con paso QUEUE_ORDER_STEP.
    pub async fn move_relative(
        &self,
        source: QueueSelection,
        target: QueueSelection,
        after: bool,
    ) -> Result<QueueDeltaMutation, String> {
        let mut tasks = self.tasks.lock().await;
        let mut source_ids = selection_task_ids(&tasks, source)?;
        let target_ids = selection_task_ids(&tasks, target)?;
        if source_ids.is_empty() || target_ids.is_empty() {
            return Ok(QueueDeltaMutation {
                changed: Vec::new(),
            });
        }
        let source_set: HashSet<String> = source_ids.iter().cloned().collect();
        if target_ids.iter().any(|id| source_set.contains(id)) {
            return Ok(QueueDeltaMutation {
                changed: Vec::new(),
            });
        }
        let order_by_id: HashMap<String, (u64, usize)> = tasks
            .iter()
            .enumerate()
            .map(|(index, task)| (task.id.clone(), (task.queue_order, index)))
            .collect();
        source_ids.sort_by_key(|id| {
            order_by_id
                .get(id)
                .copied()
                .unwrap_or((u64::MAX, usize::MAX))
        });
        let target_set: HashSet<String> = target_ids.iter().cloned().collect();
        let mut remaining: Vec<(u64, usize, String)> = tasks
            .iter()
            .enumerate()
            .filter(|(_, task)| !source_set.contains(&task.id))
            .map(|(index, task)| (task.queue_order, index, task.id.clone()))
            .collect();
        remaining.sort();
        let insertion_index = if after {
            remaining
                .iter()
                .rposition(|(_, _, id)| target_set.contains(id))
                .map(|index| index + 1)
        } else {
            remaining
                .iter()
                .position(|(_, _, id)| target_set.contains(id))
        };
        let Some(insert_index) = insertion_index else {
            return Ok(QueueDeltaMutation {
                changed: Vec::new(),
            });
        };
        let prev = if insert_index == 0 {
            None
        } else {
            remaining.get(insert_index - 1).map(|(order, _, _)| *order)
        };
        let next = remaining.get(insert_index).map(|(order, _, _)| *order);
        let index_by_id: HashMap<String, usize> = tasks
            .iter()
            .enumerate()
            .map(|(index, task)| (task.id.clone(), index))
            .collect();
        let mut changed = Vec::new();
        let mut rollback: Vec<(usize, u64)> = Vec::new();
        if let Some(orders) = assign_sparse_orders(prev, next, source_ids.len()) {
            for (id, desired) in source_ids.iter().zip(orders) {
                let Some(&index) = index_by_id.get(id) else {
                    continue;
                };
                if tasks[index].queue_order != desired {
                    rollback.push((index, tasks[index].queue_order));
                    tasks[index].queue_order = desired;
                    changed.push(tasks[index].clone());
                }
            }
        } else {
            let mut desired_ids: Vec<String> = Vec::with_capacity(tasks.len());
            for (position, (_, _, id)) in remaining.iter().enumerate() {
                if position == insert_index {
                    desired_ids.extend(source_ids.iter().cloned());
                }
                desired_ids.push(id.clone());
            }
            if insert_index >= remaining.len() {
                desired_ids.extend(source_ids.iter().cloned());
            }
            for (position, id) in desired_ids.iter().enumerate() {
                let Some(&index) = index_by_id.get(id) else {
                    continue;
                };
                let desired = (position as u64 + 1).saturating_mul(QUEUE_ORDER_STEP);
                if tasks[index].queue_order != desired {
                    rollback.push((index, tasks[index].queue_order));
                    tasks[index].queue_order = desired;
                    changed.push(tasks[index].clone());
                }
            }
        }
        if !changed.is_empty() {
            if let Some(entry) = upsert_entry(&changed) {
                if let Err(error) = self.append_wal_for_tasks(&[entry], &tasks).await {
                    for (index, previous_order) in rollback.into_iter().rev() {
                        if let Some(task) = tasks.get_mut(index) {
                            task.queue_order = previous_order;
                        }
                    }
                    return Err(error);
                }
            }
        }
        drop(tasks);
        if !changed.is_empty() {
            self.notify.notify_one();
        }
        Ok(QueueDeltaMutation { changed })
    }

    /// Reordena tareas o lotes según claves ordenadas ("task:<id>",
    /// "group:<group_id>" o identificadores directos). Solo persiste las
    /// tareas cuyo queue_order cambió.
    pub async fn reorder_queue(
        &self,
        ordered_keys: &[String],
    ) -> Result<QueueDeltaMutation, String> {
        if ordered_keys.is_empty() {
            return Err("El nuevo orden de la cola está vacío.".to_string());
        }
        let mut tasks = self.tasks.lock().await;
        let index_by_id: HashMap<String, usize> = tasks
            .iter()
            .enumerate()
            .map(|(index, task)| (task.id.clone(), index))
            .collect();
        let mut groups: HashMap<String, Vec<(u64, usize, String)>> = HashMap::new();
        for (index, task) in tasks.iter().enumerate() {
            let gid = task.group_id.trim();
            if !gid.is_empty() {
                groups.entry(gid.to_string()).or_default().push((
                    task.queue_order,
                    index,
                    task.id.clone(),
                ));
            }
        }
        for members in groups.values_mut() {
            members.sort();
        }
        let mut planned: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for raw_key in ordered_keys {
            let key = raw_key.trim();
            if key.is_empty() {
                continue;
            }
            if let Some(id) = key.strip_prefix("task:") {
                let id = id.trim();
                if index_by_id.contains_key(id) {
                    push_unique_id(&mut planned, &mut seen, id);
                }
                continue;
            }
            if let Some(gid) = key.strip_prefix("group:") {
                if let Some(members) = groups.get(gid.trim()) {
                    for (_, _, id) in members {
                        push_unique_id(&mut planned, &mut seen, id);
                    }
                }
                continue;
            }
            if let Some(members) = groups.get(key) {
                for (_, _, id) in members {
                    push_unique_id(&mut planned, &mut seen, id);
                }
            } else if index_by_id.contains_key(key) {
                push_unique_id(&mut planned, &mut seen, key);
            }
        }
        if planned.is_empty() {
            return Err("No hay tareas válidas en el nuevo orden.".to_string());
        }
        let mut remaining: Vec<(u64, usize, String)> = tasks
            .iter()
            .enumerate()
            .filter(|(_, task)| !seen.contains(&task.id))
            .map(|(index, task)| (task.queue_order, index, task.id.clone()))
            .collect();
        remaining.sort();
        for (_, _, id) in remaining {
            push_unique_id(&mut planned, &mut seen, &id);
        }
        let mut changed = Vec::new();
        let mut rollback: Vec<(usize, u64)> = Vec::new();
        for (position, id) in planned.iter().enumerate() {
            let Some(index) = index_by_id.get(id).copied() else {
                continue;
            };
            let desired = position as u64 + 1;
            if tasks[index].queue_order != desired {
                rollback.push((index, tasks[index].queue_order));
                tasks[index].queue_order = desired;
                changed.push(tasks[index].clone());
            }
        }
        if !changed.is_empty() {
            if let Some(entry) = upsert_entry(&changed) {
                if let Err(error) = self.append_wal_for_tasks(&[entry], &tasks).await {
                    for (index, previous_order) in rollback.into_iter().rev() {
                        if let Some(task) = tasks.get_mut(index) {
                            task.queue_order = previous_order;
                        }
                    }
                    return Err(error);
                }
            }
        }
        drop(tasks);
        if !changed.is_empty() {
            self.notify.notify_one();
        }
        Ok(QueueDeltaMutation { changed })
    }

    /// Elimina de la cola las tareas completadas.
    pub async fn clear_completed(&self) -> Result<Vec<DownloadTask>, String> {
        let mut tasks = self.tasks.lock().await;
        let before = tasks.len();
        let original = tasks.clone();
        tasks.retain(|task| !matches!(task.status, TaskStatus::Completed));
        if tasks.len() != before {
            if let Err(error) = self
                .append_wal_for_tasks(&[WalEntry::ClearCompleted], &tasks)
                .await
            {
                *tasks = original;
                return Err(error);
            }
        }
        Ok(tasks.clone())
    }

    /// Elimina de la cola las tareas indicadas y devuelve cuántas quitó.
    ///
    /// Si alguna tarea estaba descargándose, activa su cancelación segura para
    /// que el motor aborte solo esa descarga y continúe con el resto. Cuando
    /// `delete_from_disk` es true también borra los archivos descargados.
    pub async fn remove_tasks(
        &self,
        ids: &[String],
        delete_from_disk: bool,
    ) -> Result<usize, String> {
        let targets: HashSet<&str> = ids
            .iter()
            .map(String::as_str)
            .filter(|id| !id.is_empty())
            .collect();
        if targets.is_empty() {
            return Ok(0);
        }

        let mut tasks = self.tasks.lock().await;
        let original = tasks.clone();
        let before = tasks.len();
        let mut active_ids = Vec::new();
        let mut disk_tasks = Vec::new();
        let mut removed_ids = Vec::new();

        tasks.retain(|task| {
            if targets.contains(task.id.as_str()) {
                removed_ids.push(task.id.clone());
                if matches!(task.status, TaskStatus::Downloading) {
                    active_ids.push(task.id.clone());
                }
                if delete_from_disk {
                    disk_tasks.push(task.clone());
                }
                false
            } else {
                true
            }
        });

        let removed = before - tasks.len();
        if removed == 0 {
            return Ok(0);
        }

        let entry = if removed_ids.len() == 1 {
            WalEntry::Remove {
                id: removed_ids[0].clone(),
            }
        } else {
            WalEntry::RemoveMany { ids: removed_ids }
        };
        if let Err(error) = self.append_wal_for_tasks(&[entry], &tasks).await {
            *tasks = original;
            return Err(error);
        }
        drop(tasks);

        for id in active_ids {
            self.signal_cancellation(&id).await;
        }
        if delete_from_disk {
            remove_downloaded_files(&disk_tasks);
        }
        Ok(removed)
    }

    /// Elimina todas las tareas de un grupo y devuelve cuántas quitó.
    ///
    /// Si alguna tarea del grupo estaba descargándose, activa su cancelación
    /// segura para que el motor aborte solo esa descarga y continúe con el resto.
    pub async fn remove_group(
        &self,
        group_id: &str,
        delete_from_disk: bool,
    ) -> Result<usize, String> {
        let mut tasks = self.tasks.lock().await;
        let original = tasks.clone();
        let before = tasks.len();
        let mut active_ids = Vec::new();
        let mut disk_tasks = Vec::new();
        let mut removed_ids = Vec::new();

        tasks.retain(|task| {
            if task.group_id == group_id {
                removed_ids.push(task.id.clone());
                if matches!(task.status, TaskStatus::Downloading) {
                    active_ids.push(task.id.clone());
                }
                if delete_from_disk {
                    disk_tasks.push(task.clone());
                }
                false
            } else {
                true
            }
        });

        let removed = before - tasks.len();
        if removed == 0 {
            return Ok(0);
        }

        let entry = if removed_ids.len() == 1 {
            WalEntry::Remove {
                id: removed_ids[0].clone(),
            }
        } else {
            WalEntry::RemoveMany { ids: removed_ids }
        };
        if let Err(error) = self.append_wal_for_tasks(&[entry], &tasks).await {
            *tasks = original;
            return Err(error);
        }
        drop(tasks);

        for id in active_ids {
            self.signal_cancellation(&id).await;
        }
        if delete_from_disk {
            remove_downloaded_files(&disk_tasks);
        }
        Ok(removed)
    }

    /// Crea el receptor de cancelación para una tarea recién reclamada por el motor.
    pub async fn cancellation_receiver(&self, id: &str) -> watch::Receiver<bool> {
        let already_cancelled = self.cancelled_pending.lock().await.remove(id);
        let (sender, receiver) = watch::channel(already_cancelled);
        self.cancel_senders
            .lock()
            .await
            .insert(id.to_string(), sender);
        receiver
    }

    /// Limpia los canales de cancelación de una tarea que ya terminó o se canceló.
    pub async fn clear_cancellation(&self, id: &str) {
        self.cancel_senders.lock().await.remove(id);
        self.cancelled_pending.lock().await.remove(id);
    }

    async fn signal_cancellation(&self, id: &str) {
        self.cancelled_pending.lock().await.insert(id.to_string());
        let sender = self.cancel_senders.lock().await.remove(id);
        if let Some(sender) = sender {
            let _ = sender.send(true);
        }
    }
}

/// Borra un archivo regular si existe; ignora directorios, rutas vacías,
/// enlaces simbólicos y archivos que ya no están en disco.
fn remove_regular_file_if_exists(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => fs::remove_file(path).is_ok(),
        _ => false,
    }
}

/// Elimina del disco los archivos finales, sus .part y los GIF de Ugoira.
fn remove_downloaded_files(tasks: &[DownloadTask]) {
    for task in tasks {
        let dest_path = task.dest_path.trim();
        if !dest_path.is_empty() {
            let dest = Path::new(dest_path);
            let _ = remove_regular_file_if_exists(&part_path_for(dest));
            let meta_path = part_meta_path_for(dest);
            let _ = remove_regular_file_if_exists(&meta_path);
            let mut meta_tmp = meta_path.as_os_str().to_os_string();
            meta_tmp.push(".tmp");
            let _ = remove_regular_file_if_exists(Path::new(&meta_tmp));
            let _ = remove_regular_file_if_exists(dest);
        }
        if let Some(PostProcess::UgoiraToGif {
            output_gif_path, ..
        }) = task.post_process.as_ref()
        {
            let gif_path = output_gif_path.trim();
            if !gif_path.is_empty() {
                let _ = remove_regular_file_if_exists(Path::new(gif_path));
            }
        }
    }
}

fn push_unique_id(list: &mut Vec<String>, seen: &mut HashSet<String>, id: &str) {
    if !id.is_empty() && seen.insert(id.to_string()) {
        list.push(id.to_string());
    }
}

/// Normaliza la cola cargada desde disco. Devuelve true si hubo cambios.
fn normalize_loaded_tasks(tasks: &mut [DownloadTask]) -> bool {
    let mut changed = false;

    for task in tasks.iter_mut() {
        let multipart_progress = if matches!(task.status, TaskStatus::Completed) {
            None
        } else {
            let meta_path = part_meta_path_for(Path::new(&task.dest_path));
            fs::read_to_string(&meta_path)
                .ok()
                .and_then(|raw| serde_json::from_str::<MultipartMeta>(&raw).ok())
                .filter(MultipartMeta::is_valid)
                .map(|meta| meta.downloaded_bytes_sum())
        };
        let part_len = if matches!(task.status, TaskStatus::Completed) {
            None
        } else if let Some(progress) = multipart_progress {
            Some(progress)
        } else {
            Some(
                fs::metadata(part_path_for(Path::new(&task.dest_path)))
                    .ok()
                    .filter(|metadata| metadata.is_file())
                    .map(|metadata| metadata.len())
                    .unwrap_or(0),
            )
        };

        if matches!(task.status, TaskStatus::Downloading) {
            task.status = TaskStatus::Queued;
            task.error = None;
            task.attempts = 0;
            changed = true;
        }

        if let Some(part_len) = part_len {
            if task.downloaded_bytes != part_len {
                task.downloaded_bytes = part_len;
                changed = true;
            }
        }

        if backfill_group_fields(task) {
            changed = true;
        }
    }

    let mut next_order = tasks
        .iter()
        .filter(|task| task.queue_order > 0)
        .map(|task| task.queue_order)
        .max()
        .unwrap_or(0);
    for task in tasks.iter_mut() {
        if task.queue_order == 0 {
            next_order = next_order.saturating_add(QUEUE_ORDER_STEP);
            task.queue_order = next_order;
            changed = true;
        }
    }

    changed
}

/// Rellena group_id, group_title y group_dir en tareas antiguas que no los
/// tenían (queue.json previos a la agrupación por artista/lote).
fn backfill_group_fields(task: &mut DownloadTask) -> bool {
    let mut changed = false;

    if task.group_dir.trim().is_empty() {
        if let Some(parent) = Path::new(&task.dest_path).parent() {
            if !parent.as_os_str().is_empty() {
                task.group_dir = parent.to_string_lossy().into_owned();
                changed = true;
            }
        }
    }

    if task.group_id.trim().is_empty() {
        let seed = if task.group_dir.trim().is_empty() {
            task.id.as_str()
        } else {
            task.group_dir.as_str()
        };
        let mut hasher = DefaultHasher::new();
        seed.hash(&mut hasher);
        task.group_id = format!("legacy-{:016x}", hasher.finish());
        changed = true;
    }

    if task.group_title.trim().is_empty() {
        let folder_name = Path::new(&task.group_dir)
            .file_name()
            .map(|name| name.to_string_lossy().trim().to_string())
            .filter(|name| !name.is_empty());
        task.group_title = folder_name
            .or_else(|| {
                let provider = task.provider.trim();
                if provider.is_empty() {
                    None
                } else {
                    Some(provider.to_string())
                }
            })
            .unwrap_or_else(|| "Descargas".to_string());
        changed = true;
    }

    changed
}

/// Limpia y recorta un motivo de error para mostrarlo en la interfaz.
fn clean_reason(reason: &str) -> String {
    let collapsed = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    let collapsed = if collapsed.is_empty() {
        "Error desconocido".to_string()
    } else {
        collapsed
    };

    const MAX_REASON_CHARS: usize = 400;
    if collapsed.chars().count() <= MAX_REASON_CHARS {
        collapsed
    } else {
        let mut shortened: String = collapsed.chars().take(MAX_REASON_CHARS - 1).collect();
        shortened.push('…');
        shortened
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::secrets::MemorySecretStore;
    use std::collections::HashMap;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("mediaglass-test-{}", Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn join(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn make_task(id: &str, dest_path: PathBuf) -> DownloadTask {
        let file_name = dest_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        DownloadTask {
            id: id.to_string(),
            provider: "Pixiv".to_string(),
            url: format!("https://i.pximg.net/img/{id}.jpg"),
            title: format!("Título {id}"),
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
            courtesy_delay_ms: 0,
            created_at: 1,
            group_id: "group-test".to_string(),
            group_title: "Lote de prueba".to_string(),
            group_dir: "C:/Descargas/Pruebas".to_string(),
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
    fn queue_store_saves_and_reloads_json() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let store = QueueStore::new(&queue_path);
        let tasks = vec![
            make_task("a", dir.join("a.jpg")),
            make_task("b", dir.join("b.jpg")),
        ];

        store.save(&tasks).unwrap();

        let raw: Vec<DownloadTask> =
            serde_json::from_str(&fs::read_to_string(&queue_path).unwrap()).unwrap();
        assert_eq!(raw, tasks);
        assert_eq!(store.load().unwrap(), tasks);
    }

    #[test]
    fn queue_store_returns_empty_when_file_is_missing() {
        let dir = TempDir::new();
        let store = QueueStore::new(dir.join("no-existe.json"));
        assert!(store.load().unwrap().is_empty());
    }

    #[derive(Debug)]
    struct FailingSecretStore;

    impl SecretStore for FailingSecretStore {
        fn get(&self, _key: &str) -> Result<Option<String>, String> {
            Err("No se pudo leer la credencial en el Administrador de Credenciales de Windows: acceso denegado (simulado).".to_string())
        }

        fn set(&self, key: &str, _value: &str) -> Result<(), String> {
            Err(format!(
                "No se pudo guardar la credencial '{key}' en el Administrador de Credenciales de Windows: acceso denegado (simulado)."
            ))
        }

        fn delete(&self, key: &str) -> Result<(), String> {
            Err(format!(
                "No se pudo eliminar la credencial '{key}' en el Administrador de Credenciales de Windows: acceso denegado (simulado)."
            ))
        }
    }

    #[test]
    fn config_store_roundtrip_and_debug_redaction() {
        let dir = TempDir::new();
        let secrets = MemorySecretStore::new();
        let store = ConfigStore::new(dir.join("config.json"), Arc::new(secrets.clone()));
        assert_eq!(store.load().unwrap(), AppConfig::default());

        let config = AppConfig {
            pixiv_refresh_token: "token-secreto".to_string(),
            download_dir: dir.path.to_string_lossy().into_owned(),
            x_auth_token: Some("x-auth-secreto".to_string()),
            x_ct0: Some("x-ct0-secreto".to_string()),
            ..AppConfig::default()
        };
        store.save(&config).unwrap();
        assert_eq!(store.load().unwrap(), config);

        let raw = fs::read_to_string(dir.join("config.json")).unwrap();
        assert!(!raw.contains("token-secreto"));
        assert!(!raw.contains("x-auth-secreto"));
        assert!(!raw.contains("x-ct0-secreto"));
        assert!(!raw.contains("pixiv_refresh_token"));
        assert!(!raw.contains("x_auth_token"));
        assert!(!raw.contains("x_ct0"));
        assert_eq!(
            secrets.get(PIXIV_REFRESH_TOKEN_KEY).unwrap().as_deref(),
            Some("token-secreto")
        );
        assert_eq!(
            secrets.get(X_AUTH_TOKEN_KEY).unwrap().as_deref(),
            Some("x-auth-secreto")
        );
        assert_eq!(
            secrets.get(X_CT0_KEY).unwrap().as_deref(),
            Some("x-ct0-secreto")
        );

        let debug = format!("{:?}", store.load().unwrap());
        assert!(!debug.contains("token-secreto"));
        assert!(!debug.contains("x-auth-secreto"));
        assert!(!debug.contains("x-ct0-secreto"));
        assert!(debug.contains("x_auth_token"));
        assert!(debug.contains("x_ct0"));
    }

    #[test]
    fn config_store_migrates_legacy_plaintext_credentials() {
        let dir = TempDir::new();
        let config_path = dir.join("config.json");
        let legacy = r#"{
            "pixiv_refresh_token": "pixiv-legacy-secreto",
            "x_auth_token": "x-auth-legacy-secreto",
            "x_ct0": "x-ct0-legacy-secreto",
            "download_dir": "C:\\Descargas"
        }"#;
        fs::write(&config_path, legacy).unwrap();

        let secrets = MemorySecretStore::new();
        let store = ConfigStore::new(&config_path, Arc::new(secrets.clone()));
        let config = store.load().unwrap();

        // Los secretos quedan disponibles en memoria y en el store seguro.
        assert_eq!(config.pixiv_refresh_token, "pixiv-legacy-secreto");
        assert_eq!(
            config.x_auth_token.as_deref(),
            Some("x-auth-legacy-secreto")
        );
        assert_eq!(config.x_ct0.as_deref(), Some("x-ct0-legacy-secreto"));
        assert!(config.x_session().is_some());
        assert_eq!(
            secrets.get(PIXIV_REFRESH_TOKEN_KEY).unwrap().as_deref(),
            Some("pixiv-legacy-secreto")
        );
        assert_eq!(
            secrets.get(X_AUTH_TOKEN_KEY).unwrap().as_deref(),
            Some("x-auth-legacy-secreto")
        );
        assert_eq!(
            secrets.get(X_CT0_KEY).unwrap().as_deref(),
            Some("x-ct0-legacy-secreto")
        );

        // config.json fue reescrito inmediatamente sin credenciales en claro.
        let rewritten = fs::read_to_string(&config_path).unwrap();
        assert!(!rewritten.contains("pixiv-legacy-secreto"));
        assert!(!rewritten.contains("x-auth-legacy-secreto"));
        assert!(!rewritten.contains("x-ct0-legacy-secreto"));
        assert!(!rewritten.contains("pixiv_refresh_token"));
        assert!(!rewritten.contains("x_auth_token"));
        assert!(!rewritten.contains("x_ct0"));
        assert!(rewritten.contains("Descargas"));

        // Una segunda carga usa el SecretStore y no vuelve a escribir secretos.
        let loaded_again = store.load().unwrap();
        assert_eq!(loaded_again.pixiv_refresh_token, "pixiv-legacy-secreto");
        assert_eq!(loaded_again.x_ct0.as_deref(), Some("x-ct0-legacy-secreto"));
        assert_eq!(fs::read_to_string(&config_path).unwrap(), rewritten);

        // Valores por defecto de versiones antiguas.
        assert_eq!(loaded_again.max_concurrent_downloads, 2);
        assert_eq!(loaded_again.speed_limit_kbps, None);
        assert!(loaded_again.organize_by_platform);
        assert!(loaded_again.minimize_to_tray);
        assert!(!loaded_again.clipboard_monitor);
        assert_eq!(loaded_again.youtube_cookies_browser, None);
        assert!(loaded_again.clipboard_auto_enqueue);
        assert!(loaded_again.notifications_enabled);
        assert_eq!(loaded_again.default_youtube_quality, "best");
        assert!(!loaded_again.start_with_windows);
    }

    #[test]
    fn config_store_loads_legacy_config_without_x_fields() {
        let dir = TempDir::new();
        let config_path = dir.join("config.json");
        let legacy = r#"{
            "pixiv_refresh_token": "pixiv-legacy",
            "download_dir": "C:\\Descargas"
        }"#;
        fs::write(&config_path, legacy).unwrap();

        let secrets = MemorySecretStore::new();
        let store = ConfigStore::new(&config_path, Arc::new(secrets.clone()));
        let config = store.load().unwrap();
        assert_eq!(config.pixiv_refresh_token, "pixiv-legacy");
        assert!(config.x_auth_token.is_none());
        assert!(config.x_ct0.is_none());
        assert!(config.x_session().is_none());
        assert!(!config.download_dir.is_empty());
        let rewritten = fs::read_to_string(&config_path).unwrap();
        assert!(!rewritten.contains("pixiv-legacy"));
        assert!(!rewritten.contains("pixiv_refresh_token"));
    }

    #[test]
    fn config_store_updates_and_deletes_secrets_on_account_changes() {
        let dir = TempDir::new();
        let config_path = dir.join("config.json");
        let secrets = MemorySecretStore::new();
        let store = ConfigStore::new(&config_path, Arc::new(secrets.clone()));

        let mut config = AppConfig {
            pixiv_refresh_token: "pixiv-1".to_string(),
            x_auth_token: Some("x-auth-1".to_string()),
            x_ct0: Some("x-ct0-1".to_string()),
            download_dir: dir.path.to_string_lossy().into_owned(),
            ..AppConfig::default()
        };
        store.save(&config).unwrap();
        assert!(secrets.contains_key(PIXIV_REFRESH_TOKEN_KEY));
        assert!(secrets.contains_key(X_AUTH_TOKEN_KEY));
        assert!(secrets.contains_key(X_CT0_KEY));

        // Actualización de credenciales (rotación de sesión).
        config.pixiv_refresh_token = "pixiv-2".to_string();
        config.x_auth_token = Some("x-auth-2".to_string());
        config.x_ct0 = Some("x-ct0-2".to_string());
        store.save(&config).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded.pixiv_refresh_token, "pixiv-2");
        assert_eq!(loaded.x_auth_token.as_deref(), Some("x-auth-2"));
        assert_eq!(loaded.x_ct0.as_deref(), Some("x-ct0-2"));
        for secret in ["pixiv-1", "x-auth-1", "x-ct0-1"] {
            assert!(!fs::read_to_string(&config_path).unwrap().contains(secret));
        }

        // Desconectar X elimina solo sus dos secretos del store.
        config.x_auth_token = None;
        config.x_ct0 = None;
        store.save(&config).unwrap();
        assert!(secrets.contains_key(PIXIV_REFRESH_TOKEN_KEY));
        assert_eq!(
            secrets.get(PIXIV_REFRESH_TOKEN_KEY).unwrap().as_deref(),
            Some("pixiv-2")
        );
        assert!(!secrets.contains_key(X_AUTH_TOKEN_KEY));
        assert!(!secrets.contains_key(X_CT0_KEY));
        let loaded = store.load().unwrap();
        assert!(loaded.x_session().is_none());
        assert_eq!(loaded.pixiv_refresh_token, "pixiv-2");

        // Desconectar Pixiv elimina su token.
        config.pixiv_refresh_token.clear();
        store.save(&config).unwrap();
        assert!(!secrets.contains_key(PIXIV_REFRESH_TOKEN_KEY));
        let loaded = store.load().unwrap();
        assert_eq!(loaded.pixiv_refresh_token, "");
        assert!(loaded.pixiv_token_for().is_none());
    }

    #[test]
    fn config_store_persists_v030_preferences() {
        let dir = TempDir::new();
        let secrets = MemorySecretStore::new();
        let store = ConfigStore::new(dir.join("config.json"), Arc::new(secrets));
        let config = AppConfig {
            max_concurrent_downloads: 4,
            speed_limit_kbps: Some(750),
            organize_by_platform: false,
            minimize_to_tray: false,
            clipboard_monitor: true,
            youtube_cookies_browser: Some("chrome".to_string()),
            clipboard_auto_enqueue: false,
            notifications_enabled: false,
            default_youtube_quality: "1080".to_string(),
            start_with_windows: true,
            ..AppConfig::default()
        };
        store.save(&config).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded, config);
        assert_eq!(loaded.max_concurrent_downloads, 4);
        assert_eq!(loaded.speed_limit_kbps, Some(750));
        assert!(!loaded.organize_by_platform);
        assert!(!loaded.minimize_to_tray);
        assert!(loaded.clipboard_monitor);
        assert_eq!(loaded.youtube_cookies_browser.as_deref(), Some("chrome"));
        assert!(!loaded.clipboard_auto_enqueue);
        assert!(!loaded.notifications_enabled);
        assert_eq!(loaded.default_youtube_quality, "1080");
        assert!(loaded.start_with_windows);
    }

    #[test]
    fn config_store_secret_failure_reports_clear_error_without_plaintext_fallback() {
        let dir = TempDir::new();
        let config_path = dir.join("config.json");
        let original = r#"{"download_dir":"C:\\Descargas"}"#;
        fs::write(&config_path, original).unwrap();

        let store = ConfigStore::new(&config_path, Arc::new(FailingSecretStore));
        let config = AppConfig {
            pixiv_refresh_token: "pixiv-no-debe-escribirse".to_string(),
            x_auth_token: Some("x-auth-no-debe-escribirse".to_string()),
            x_ct0: Some("x-ct0-no-debe-escribirse".to_string()),
            ..AppConfig::default()
        };
        let error = store.save(&config).unwrap_err();
        assert!(error.contains("Administrador de Credenciales de Windows"));
        assert!(error.contains("acceso denegado"));
        let on_disk = fs::read_to_string(&config_path).unwrap();
        assert_eq!(on_disk, original);
        assert!(!on_disk.contains("no-debe-escribirse"));

        let load_error = store.load().unwrap_err();
        assert!(load_error.contains("Administrador de Credenciales de Windows"));
    }

    #[tokio::test]
    async fn group_completion_is_reported_once_when_last_task_completes() {
        let dir = TempDir::new();
        let manager = QueueManager::load(QueueStore::new(dir.join("queue.json"))).unwrap();
        manager
            .add_tasks(vec![
                make_task("g1", dir.join("g1.jpg")),
                make_task("g2", dir.join("g2.jpg")),
            ])
            .await
            .unwrap();
        let first = manager.claim_next().await.unwrap();
        let second = manager.claim_next().await.unwrap();
        manager.mark_completed(&first.id, 10).await.unwrap();
        assert!(manager
            .group_completion_if_complete("group-test")
            .await
            .is_none());
        manager.mark_completed(&second.id, 20).await.unwrap();
        let completion = manager
            .group_completion_if_complete("group-test")
            .await
            .expect("el lote debe estar completo");
        assert_eq!(completion.group_title, "Lote de prueba");
        assert_eq!(completion.completed_count, 2);
        // No se notifica dos veces el mismo lote.
        assert!(manager
            .group_completion_if_complete("group-test")
            .await
            .is_none());
    }

    #[tokio::test]
    async fn queue_manager_persists_lifecycle_and_reloads() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        assert!(manager.snapshot().await.is_empty());

        let dest_a = dir.join("a.jpg");
        let dest_b = dir.join("b.jpg");
        let added = manager
            .add_tasks(vec![
                make_task("t1", dest_a.clone()),
                make_task("t2", dest_b.clone()),
            ])
            .await
            .unwrap();
        assert_eq!(added.len(), 2);

        let raw = QueueStore::new(&queue_path).load().unwrap();
        assert_eq!(raw, manager.snapshot().await);

        let reloaded = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        assert_eq!(reloaded.snapshot().await, manager.snapshot().await);

        // Pausa con progreso parcial persistido y archivo .part real.
        let claimed = manager.claim_next().await.unwrap();
        assert_eq!(claimed.id, "t1");
        assert_eq!(claimed.status, TaskStatus::Downloading);
        manager.update_progress("t1", 4, Some(10)).await;
        fs::write(part_path_for(&dest_a), b"abcd").unwrap();
        let paused = manager.mark_paused("t1").await.unwrap().unwrap();
        assert_eq!(paused.status, TaskStatus::Paused);
        assert_eq!(paused.downloaded_bytes, 4);

        let reloaded = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let snapshot = reloaded.snapshot().await;
        assert_eq!(snapshot[0].status, TaskStatus::Paused);
        assert_eq!(snapshot[0].downloaded_bytes, 4);
        assert_eq!(snapshot[0].total_bytes, Some(10));

        // Reanudar: una tarea Paused no se reclama hasta devolverla a Queued.
        reloaded.resume_paused().await.unwrap();
        let resumed = reloaded.claim_next().await.unwrap();
        assert_eq!(resumed.id, "t1");
        assert_eq!(resumed.status, TaskStatus::Downloading);
        reloaded.update_progress("t1", 10, Some(10)).await;
        let completed = reloaded.mark_completed("t1", 10).await.unwrap().unwrap();
        assert_eq!(completed.status, TaskStatus::Completed);
        assert_eq!(completed.downloaded_bytes, 10);

        let raw = QueueStore::new(&queue_path).load().unwrap();
        assert_eq!(raw[0].status, TaskStatus::Completed);

        // Fallo de t2 tras un corte, con .part parcial.
        let second = reloaded.claim_next().await.unwrap();
        assert_eq!(second.id, "t2");
        reloaded.update_progress("t2", 3, Some(10)).await;
        fs::write(part_path_for(&dest_b), b"xyz").unwrap();
        let failed = reloaded
            .mark_failed("t2", "corte de red")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            failed.status,
            TaskStatus::Failed("corte de red".to_string())
        );
        assert_eq!(failed.error.as_deref(), Some("corte de red"));
        assert!(reloaded.claim_next().await.is_none());

        let reloaded = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let snapshot = reloaded.snapshot().await;
        assert_eq!(snapshot[0].status, TaskStatus::Completed);
        assert_eq!(
            snapshot[1].status,
            TaskStatus::Failed("corte de red".to_string())
        );
        assert_eq!(snapshot[1].downloaded_bytes, 3);

        // Reintentar fallidas y limpiar completadas.
        let retried = reloaded.retry_failed().await.unwrap();
        assert_eq!(retried.tasks[1].status, TaskStatus::Queued);
        assert_eq!(retried.tasks[1].attempts, 0);
        assert!(retried.tasks[1].error.is_none());
        assert_eq!(retried.changed.len(), 1);
        assert_eq!(retried.changed[0].id, "t2");

        let cleared = reloaded.clear_completed().await.unwrap();
        assert_eq!(cleared.len(), 1);
        assert_eq!(cleared[0].id, "t2");

        // Pausa/reanudación de la cola activa (watch controla el motor).
        let claimed = reloaded.claim_next().await.unwrap();
        assert_eq!(claimed.id, "t2");
        let paused_all = reloaded.pause_active().await.unwrap();
        assert_eq!(paused_all.tasks.len(), 1);
        assert_eq!(paused_all.tasks[0].status, TaskStatus::Paused);
        assert_eq!(paused_all.changed.len(), 1);
        let resumed_all = reloaded.resume_paused().await.unwrap();
        assert_eq!(resumed_all.tasks[0].status, TaskStatus::Queued);
        assert_eq!(resumed_all.changed.len(), 1);

        let raw = QueueStore::new(&queue_path).load().unwrap();
        assert_eq!(raw.len(), 1);
        assert_eq!(raw[0].id, "t2");
        assert_eq!(raw[0].status, TaskStatus::Queued);
    }

    #[tokio::test]
    async fn load_recovers_interrupted_downloads_and_partial_sizes() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let store = QueueStore::new(&queue_path);

        let dest = dir.join("interrumpida.bin");
        fs::write(part_path_for(&dest), b"1234567").unwrap();
        let mut task = make_task("t1", dest);
        task.status = TaskStatus::Downloading;
        task.downloaded_bytes = 999;
        task.total_bytes = Some(100);
        task.error = Some("error previo".to_string());
        task.attempts = 2;
        store.save(&[task]).unwrap();

        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let snapshot = manager.snapshot().await;
        assert_eq!(snapshot[0].status, TaskStatus::Queued);
        assert_eq!(snapshot[0].downloaded_bytes, 7);
        assert_eq!(snapshot[0].total_bytes, Some(100));
        assert!(snapshot[0].error.is_none());
        assert_eq!(snapshot[0].attempts, 0);

        // La normalización también quedó persistida en disco.
        let persisted = store.load().unwrap();
        assert_eq!(persisted[0].status, TaskStatus::Queued);
        assert_eq!(persisted[0].downloaded_bytes, 7);

        // Si no hay .part, el progreso mostrado se reinicia a 0.
        let missing_dir = TempDir::new();
        let missing_queue = missing_dir.join("queue.json");
        let missing_store = QueueStore::new(&missing_queue);
        let mut paused = make_task("t2", missing_dir.join("sin_parcial.bin"));
        paused.status = TaskStatus::Paused;
        paused.downloaded_bytes = 50;
        missing_store.save(&[paused]).unwrap();

        let manager = QueueManager::load(QueueStore::new(&missing_queue)).unwrap();
        let snapshot = manager.snapshot().await;
        assert_eq!(snapshot[0].status, TaskStatus::Paused);
        assert_eq!(snapshot[0].downloaded_bytes, 0);
    }

    #[tokio::test]
    async fn loads_legacy_queue_json_without_post_process() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let legacy = r#"[
            {
                "id": "legacy-1",
                "provider": "Pixiv",
                "url": "https://i.pximg.net/img/legacy.jpg",
                "title": "Tarea antigua",
                "page": 1,
                "page_count": 1,
                "file_name": "legacy.jpg",
                "dest_path": "C:\\Descargas\\legacy.jpg",
                "headers": {},
                "status": { "state": "queued" },
                "downloaded_bytes": 0,
                "total_bytes": null,
                "error": null,
                "attempts": 0
            }
        ]"#;
        fs::write(&queue_path, legacy).unwrap();

        // El store debe deserializar el JSON antiguo sin el campo post_process.
        let store = QueueStore::new(&queue_path);
        let parsed = store.load().unwrap();
        assert_eq!(parsed.len(), 1);
        assert!(parsed[0].post_process.is_none());

        // Y QueueManager debe cargarlo y normalizarlo sin errores.
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let tasks = manager.snapshot().await;
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id, "legacy-1");
        assert_eq!(tasks[0].status, TaskStatus::Queued);
        assert!(tasks[0].post_process.is_none());
        assert_eq!(tasks[0].courtesy_delay_ms, 0);
        assert!(!tasks[0].group_id.is_empty());
    }

    #[tokio::test]
    async fn loads_legacy_queue_without_group_fields_and_backfills_them() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let legacy = r#"[
            {
                "id": "legacy-a1", "provider": "Pixiv", "url": "https://i.pximg.net/a1.jpg",
                "title": "Obra 1", "page": 1, "page_count": 1, "file_name": "obra1.jpg",
                "dest_path": "C:\\Descargas\\Artista Uno (7)\\obra1.jpg", "headers": {},
                "status": { "state": "queued" }, "downloaded_bytes": 0, "total_bytes": null,
                "error": null, "attempts": 0
            },
            {
                "id": "legacy-a2", "provider": "Pixiv", "url": "https://i.pximg.net/a2.jpg",
                "title": "Obra 2", "page": 1, "page_count": 1, "file_name": "obra2.jpg",
                "dest_path": "C:\\Descargas\\Artista Uno (7)\\obra2.jpg", "headers": {},
                "status": { "state": "queued" }, "downloaded_bytes": 0, "total_bytes": null,
                "error": null, "attempts": 0
            },
            {
                "id": "legacy-b1", "provider": "X", "url": "https://pbs.twimg.com/b1.jpg",
                "title": "Obra 3", "page": 1, "page_count": 1, "file_name": "obra3.jpg",
                "dest_path": "C:\\Descargas\\Otro Artista (9)\\obra3.jpg", "headers": {},
                "status": { "state": "queued" }, "downloaded_bytes": 0, "total_bytes": null,
                "error": null, "attempts": 0
            }
        ]"#;
        fs::write(&queue_path, legacy).unwrap();

        // El JSON antiguo no trae los campos de grupo y debe deserializarse igual.
        let raw = QueueStore::new(&queue_path).load().unwrap();
        assert_eq!(raw.len(), 3);
        assert!(raw.iter().all(|task| task.group_id.is_empty()
            && task.group_title.is_empty()
            && task.group_dir.is_empty()));

        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let tasks = manager.snapshot().await;
        assert_eq!(tasks.len(), 3);
        for task in &tasks {
            assert!(!task.group_id.is_empty());
            assert!(!task.group_title.is_empty());
            assert!(!task.group_dir.is_empty());
        }
        // Las dos tareas de la misma carpeta comparten grupo; la de otra carpeta no.
        assert_eq!(tasks[0].group_id, tasks[1].group_id);
        assert_ne!(tasks[0].group_id, tasks[2].group_id);
        assert_ne!(tasks[1].group_id, tasks[2].group_id);
        assert_eq!(tasks[0].group_title, "Artista Uno (7)");
        assert_eq!(tasks[2].group_title, "Otro Artista (9)");
        assert!(tasks[0].group_dir.ends_with("Artista Uno (7)"));
        assert!(tasks[2].group_dir.ends_with("Otro Artista (9)"));

        // La normalización con los campos de grupo quedó persistida.
        let persisted = QueueStore::new(&queue_path).load().unwrap();
        assert_eq!(persisted[0].group_id, tasks[0].group_id);
        assert_eq!(persisted[2].group_title, "Otro Artista (9)");
    }

    #[tokio::test]
    async fn remove_group_deletes_only_its_tasks_and_cancels_active_download() {
        fn set_group(task: &mut DownloadTask, id: &str, title: &str, dir: &str) {
            task.group_id = id.to_string();
            task.group_title = title.to_string();
            task.group_dir = dir.to_string();
        }

        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();

        let mut a1 = make_task("a1", dir.join("a1.jpg"));
        set_group(
            &mut a1,
            "pixiv-user-1",
            "Artista 1",
            "C:/Descargas/Artista 1",
        );
        let mut a2 = make_task("a2", dir.join("a2.jpg"));
        set_group(
            &mut a2,
            "pixiv-user-1",
            "Artista 1",
            "C:/Descargas/Artista 1",
        );
        let mut b1 = make_task("b1", dir.join("b1.jpg"));
        set_group(
            &mut b1,
            "pixiv-user-2",
            "Artista 2",
            "C:/Descargas/Artista 2",
        );
        let mut c1 = make_task("c1", dir.join("c1.jpg"));
        set_group(&mut c1, "x-user-foo", "@foo", "C:/Descargas/X/foo");
        manager.add_tasks(vec![a1, a2, b1, c1]).await.unwrap();

        // La primera tarea queda activa (Downloading) al reclamarla el motor.
        let claimed = manager.claim_next().await.unwrap();
        assert_eq!(claimed.id, "a1");
        assert_eq!(claimed.status, TaskStatus::Downloading);
        let cancel_rx = manager.cancellation_receiver("a1").await;
        assert!(!*cancel_rx.borrow());

        let removed = manager.remove_group("pixiv-user-1", false).await.unwrap();
        assert_eq!(removed, 2);
        assert!(
            *cancel_rx.borrow(),
            "la descarga activa del grupo debe recibir la señal de cancelación"
        );

        let snapshot = manager.snapshot().await;
        let remaining_ids: Vec<&str> = snapshot.iter().map(|task| task.id.as_str()).collect();
        assert_eq!(remaining_ids, vec!["b1", "c1"]);
        assert!(snapshot.iter().all(|task| task.group_id != "pixiv-user-1"));

        // La eliminación se persistió en queue.json.
        let persisted = QueueStore::new(&queue_path).load().unwrap();
        assert_eq!(persisted.len(), 2);
        assert_eq!(persisted[0].id, "b1");
        assert_eq!(persisted[1].id, "c1");

        // Un grupo inexistente no altera la cola.
        assert_eq!(
            manager
                .remove_group("grupo-inexistente", false)
                .await
                .unwrap(),
            0
        );
        assert_eq!(manager.snapshot().await.len(), 2);

        // Quitar el grupo de X no afecta al grupo de Pixiv restante.
        assert_eq!(manager.remove_group("x-user-foo", false).await.unwrap(), 1);
        let snapshot = manager.snapshot().await;
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].id, "b1");
        assert_eq!(snapshot[0].group_id, "pixiv-user-2");

        manager.clear_cancellation("a1").await;
        let persisted = QueueStore::new(&queue_path).load().unwrap();
        assert_eq!(persisted.len(), 1);
        assert_eq!(persisted[0].id, "b1");
    }

    #[tokio::test]
    async fn remove_tasks_keeps_or_deletes_files_from_disk() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();

        let kept_path = dir.join("conservar.jpg");
        let kept_part = part_path_for(&kept_path);
        fs::write(&kept_path, b"final").unwrap();
        fs::write(&kept_part, b"parcial").unwrap();
        let kept = make_task("keep", kept_path.clone());

        let deleted_path = dir.join("borrar.jpg");
        let deleted_part = part_path_for(&deleted_path);
        fs::write(&deleted_path, b"final").unwrap();
        fs::write(&deleted_part, b"parcial").unwrap();
        let deleted = make_task("delete", deleted_path.clone());

        let ugoira_gif = dir.join("ugoira.gif");
        fs::write(&ugoira_gif, b"gif").unwrap();
        let ugoira_zip = dir.join("ugoira.zip");
        let ugoira_part = part_path_for(&ugoira_zip);
        fs::write(&ugoira_zip, b"zip").unwrap();
        fs::write(&ugoira_part, b"parcial").unwrap();
        let mut ugoira = make_task("ugoira", ugoira_zip.clone());
        ugoira.post_process = Some(PostProcess::UgoiraToGif {
            frames: Vec::new(),
            output_gif_path: ugoira_gif.to_string_lossy().into_owned(),
        });

        let dir_target = dir.join("carpeta-segura");
        fs::create_dir_all(&dir_target).unwrap();
        let mut dir_task = make_task("dir", dir_target.clone());
        dir_task.dest_path = dir_target.to_string_lossy().into_owned();
        let mut empty_task = make_task("empty", dir.join("x"));
        empty_task.dest_path = "   ".to_string();

        manager
            .add_tasks(vec![kept, deleted, ugoira, dir_task, empty_task])
            .await
            .unwrap();

        // delete_from_disk = false: quita de la lista pero conserva los archivos.
        let removed = manager
            .remove_tasks(&["keep".to_string()], false)
            .await
            .unwrap();
        assert_eq!(removed, 1);
        assert!(kept_path.is_file());
        assert!(kept_part.is_file());
        assert!(manager
            .snapshot()
            .await
            .iter()
            .all(|task| task.id != "keep"));

        // delete_from_disk = true: borra archivo final, .part y GIF de Ugoira.
        let removed = manager
            .remove_tasks(&["delete".to_string(), "ugoira".to_string()], true)
            .await
            .unwrap();
        assert_eq!(removed, 2);
        assert!(!deleted_path.exists());
        assert!(!deleted_part.exists());
        assert!(!ugoira_zip.exists());
        assert!(!ugoira_part.exists());
        assert!(!ugoira_gif.exists());
        assert_eq!(manager.snapshot().await.len(), 2);

        // Nunca borra directorios ni falla con rutas vacías.
        let removed = manager
            .remove_tasks(&["dir".to_string(), "empty".to_string()], true)
            .await
            .unwrap();
        assert_eq!(removed, 2);
        assert!(dir_target.is_dir());
        assert!(manager.snapshot().await.is_empty());

        // Un archivo que ya no existe en disco no provoca error.
        let mut missing = make_task("missing", dir.join("no-existe.bin"));
        missing.status = TaskStatus::Completed;
        manager.add_tasks(vec![missing]).await.unwrap();
        assert_eq!(
            manager
                .remove_tasks(&["missing".to_string()], true)
                .await
                .unwrap(),
            1
        );
        assert!(manager.snapshot().await.is_empty());
    }

    #[tokio::test]
    async fn pauses_and_cancels_only_selected_tasks() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        manager
            .add_tasks(vec![
                make_task("a", dir.join("a.jpg")),
                make_task("b", dir.join("b.jpg")),
                make_task("c", dir.join("c.jpg")),
            ])
            .await
            .unwrap();

        let status_of = |tasks: &[DownloadTask], id: &str| {
            tasks
                .iter()
                .find(|task| task.id == id)
                .map(|task| task.status.clone())
                .unwrap()
        };

        let claimed = manager.claim_next().await.unwrap();
        assert_eq!(claimed.id, "a");
        let cancel_rx = manager.cancellation_receiver("a").await;
        assert!(!*cancel_rx.borrow());

        let selected = vec!["a".to_string(), "b".to_string()];
        let after_pause = manager.pause_tasks(&selected).await.unwrap();
        assert_eq!(status_of(&after_pause.tasks, "a"), TaskStatus::Paused);
        assert_eq!(status_of(&after_pause.tasks, "b"), TaskStatus::Paused);
        assert_eq!(status_of(&after_pause.tasks, "c"), TaskStatus::Queued);
        assert_eq!(after_pause.changed.len(), 2);
        assert!(
            *cancel_rx.borrow(),
            "pausar una tarea activa debe enviarle la señal de cancelación"
        );
        // El motor limpia la cancelación pendiente al terminar la tarea pausada.
        manager.clear_cancellation("a").await;

        // Reanudar solo 'a' deja 'b' pausada.
        let after_resume = manager.resume_tasks(&["a".to_string()]).await.unwrap();
        assert_eq!(status_of(&after_resume.tasks, "a"), TaskStatus::Queued);
        assert_eq!(status_of(&after_resume.tasks, "b"), TaskStatus::Paused);
        assert_eq!(status_of(&after_resume.tasks, "c"), TaskStatus::Queued);
        assert_eq!(after_resume.changed.len(), 1);

        let claimed = manager.claim_next().await.unwrap();
        assert_eq!(claimed.id, "a");
        let cancel_rx2 = manager.cancellation_receiver("a").await;

        // Cancelar solo 'c' no detiene la descarga activa 'a' ni toca 'b'.
        let after_cancel_c = manager.cancel_tasks(&["c".to_string()]).await.unwrap();
        assert_eq!(
            status_of(&after_cancel_c.tasks, "a"),
            TaskStatus::Downloading
        );
        assert_eq!(status_of(&after_cancel_c.tasks, "b"), TaskStatus::Paused);
        assert_eq!(status_of(&after_cancel_c.tasks, "c"), TaskStatus::Paused);
        assert_eq!(after_cancel_c.changed.len(), 1);
        assert!(
            !*cancel_rx2.borrow(),
            "cancelar otra tarea no debe detener la descarga activa"
        );

        // Cancelar la tarea activa seleccionada sí le envía cancelación.
        let after_cancel_a = manager.cancel_tasks(&["a".to_string()]).await.unwrap();
        assert_eq!(status_of(&after_cancel_a.tasks, "a"), TaskStatus::Paused);
        assert_eq!(after_cancel_a.changed.len(), 1);
        assert!(*cancel_rx2.borrow());

        // Reintentar una fallida seleccionada la devuelve a la cola y limpia error.
        manager.mark_failed("c", "Error simulado").await.unwrap();
        let after_retry = manager.resume_tasks(&["c".to_string()]).await.unwrap();
        let retried = after_retry
            .tasks
            .iter()
            .find(|task| task.id == "c")
            .unwrap()
            .clone();
        assert_eq!(retried.status, TaskStatus::Queued);
        assert_eq!(retried.error, None);
        assert_eq!(retried.attempts, 0);

        // stop_all deja pausadas todas las activas y en cola.
        let stopped = manager.stop_all().await.unwrap();
        assert!(stopped
            .tasks
            .iter()
            .all(|task| matches!(task.status, TaskStatus::Paused)));
        assert_eq!(stopped.changed.len(), 1);
        assert_eq!(stopped.changed[0].id, "c");
    }

    #[tokio::test]
    async fn test_queue_wal_appends_without_rewriting_snapshot() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let wal_path = dir.join("queue.wal.jsonl");
        let store = QueueStore::new(&queue_path);
        let mut base = make_task("base", dir.join("base.jpg"));
        base.queue_order = 1;
        store.save(&[base]).unwrap();
        let snapshot_before = fs::read(&queue_path).unwrap();

        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let added = manager
            .add_tasks(vec![make_task("t1", dir.join("t1.jpg"))])
            .await
            .unwrap();
        assert_eq!(added.len(), 1);
        assert_eq!(fs::read(&queue_path).unwrap(), snapshot_before);
        assert!(wal_path.is_file());

        let completed = manager.mark_completed("t1", 123).await.unwrap().unwrap();
        assert_eq!(completed.status, TaskStatus::Completed);
        assert_eq!(fs::read(&queue_path).unwrap(), snapshot_before);
        let wal_raw = fs::read_to_string(&wal_path).unwrap();
        let entries: Vec<WalEntry> = wal_raw
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(entries.len() >= 2);
        assert!(entries.iter().any(|entry| matches!(
            entry,
            WalEntry::Upsert { task } if task.id == "t1" && task.status == TaskStatus::Completed
        )));

        manager.flush().await.unwrap();
        assert!(!wal_path.exists());
        let persisted = store.load().unwrap();
        assert_eq!(persisted.len(), 2);
        assert!(persisted
            .iter()
            .any(|task| task.id == "t1" && task.status == TaskStatus::Completed));
        assert_eq!(manager.snapshot().await, persisted);
        assert_ne!(fs::read(&queue_path).unwrap(), snapshot_before);
    }

    #[tokio::test]
    async fn test_queue_wal_replays_after_restart_without_data_loss() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let wal_path = dir.join("queue.wal.jsonl");
        let t2_path = dir.join("t2.jpg");
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        manager
            .add_tasks(vec![
                make_task("t1", dir.join("t1.jpg")),
                make_task("t2", t2_path.clone()),
                make_task("t3", dir.join("t3.jpg")),
            ])
            .await
            .unwrap();

        let claimed = manager.claim_next().await.unwrap();
        assert_eq!(claimed.id, "t1");
        manager.update_progress("t1", 4, Some(10)).await;
        let paused = manager.mark_paused("t1").await.unwrap().unwrap();
        assert_eq!(paused.status, TaskStatus::Paused);
        assert_eq!(paused.downloaded_bytes, 4);

        manager.resume_paused().await.unwrap();
        let resumed = manager.claim_next().await.unwrap();
        assert_eq!(resumed.id, "t1");
        manager.update_progress("t1", 10, Some(10)).await;
        manager.mark_completed("t1", 10).await.unwrap().unwrap();

        let second = manager.claim_next().await.unwrap();
        assert_eq!(second.id, "t2");
        manager.update_progress("t2", 3, Some(10)).await;
        fs::write(part_path_for(&t2_path), b"xyz").unwrap();
        let failed = manager
            .mark_failed("t2", "corte de red")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            failed.status,
            TaskStatus::Failed("corte de red".to_string())
        );

        assert_eq!(
            manager
                .remove_tasks(&["t3".to_string()], false)
                .await
                .unwrap(),
            1
        );
        assert!(wal_path.exists());
        assert!(!queue_path.exists());

        let reloaded = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let snapshot = reloaded.snapshot().await;
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[0].id, "t1");
        assert_eq!(snapshot[0].status, TaskStatus::Completed);
        assert_eq!(snapshot[0].downloaded_bytes, 10);
        assert_eq!(snapshot[0].total_bytes, Some(10));
        assert_eq!(snapshot[1].id, "t2");
        assert_eq!(
            snapshot[1].status,
            TaskStatus::Failed("corte de red".to_string())
        );
        assert_eq!(snapshot[1].downloaded_bytes, 3);
        assert!(!snapshot.iter().any(|task| task.id == "t3"));
        assert!(!wal_path.exists());
        assert_eq!(QueueStore::new(&queue_path).load().unwrap(), snapshot);
    }

    #[tokio::test]
    async fn test_queue_wal_ignores_truncated_last_line_safely() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let wal_path = dir.join("queue.wal.jsonl");
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        manager
            .add_tasks(vec![
                make_task("t1", dir.join("t1.jpg")),
                make_task("t2", dir.join("t2.jpg")),
            ])
            .await
            .unwrap();
        let claimed = manager.claim_next().await.unwrap();
        assert_eq!(claimed.id, "t1");
        manager.mark_completed("t1", 10).await.unwrap().unwrap();

        let mut raw = fs::read_to_string(&wal_path).unwrap();
        raw.push_str("{\"op\":\"upsert\",\"task\":{\"id\":\"truncado\"");
        fs::write(&wal_path, raw).unwrap();

        let reloaded = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let snapshot = reloaded.snapshot().await;
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[0].id, "t1");
        assert_eq!(snapshot[0].status, TaskStatus::Completed);
        assert_eq!(snapshot[1].id, "t2");
        assert_eq!(snapshot[1].status, TaskStatus::Queued);
        assert!(!snapshot.iter().any(|task| task.id == "truncado"));
        assert!(!wal_path.exists());
        assert_eq!(QueueStore::new(&queue_path).load().unwrap(), snapshot);
    }

    #[tokio::test]
    async fn test_queue_flush_compacts_snapshot_and_clears_wal() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let wal_path = dir.join("queue.wal.jsonl");
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        manager
            .add_tasks(vec![
                make_task("t1", dir.join("t1.jpg")),
                make_task("t2", dir.join("t2.jpg")),
            ])
            .await
            .unwrap();
        let claimed = manager.claim_next().await.unwrap();
        assert_eq!(claimed.id, "t1");
        manager.mark_completed("t1", 50).await.unwrap().unwrap();
        assert!(!queue_path.exists());
        assert!(wal_path.exists());

        manager.flush().await.unwrap();
        assert!(queue_path.exists());
        assert!(!wal_path.exists());
        let compact_snapshot = fs::read(&queue_path).unwrap();
        assert!(!compact_snapshot.contains(&b'\n'));
        let persisted = QueueStore::new(&queue_path).load().unwrap();
        assert_eq!(persisted, manager.snapshot().await);
        assert_eq!(persisted.len(), 2);
        assert_eq!(persisted[0].status, TaskStatus::Completed);
        assert_eq!(persisted[0].downloaded_bytes, 50);
    }

    #[tokio::test]
    async fn test_queue_migrates_legacy_queue_json_without_wal() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let wal_path = dir.join("queue.wal.jsonl");
        let mut task = make_task("legacy-v120", dir.join("legacy.jpg"));
        task.status = TaskStatus::Completed;
        task.downloaded_bytes = 512;
        task.total_bytes = Some(512);
        let legacy = serde_json::to_vec_pretty(&vec![task.clone()]).unwrap();
        fs::write(&queue_path, &legacy).unwrap();
        assert!(!wal_path.exists());

        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let snapshot = manager.snapshot().await;
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].id, task.id);
        assert_eq!(snapshot[0].status, task.status);
        assert_eq!(snapshot[0].priority, TaskPriority::Normal);
        assert_eq!(snapshot[0].queue_order, QUEUE_ORDER_STEP);
        assert!(!wal_path.exists());
        let migrated = fs::read(&queue_path).unwrap();
        assert_ne!(migrated, legacy);
        assert_eq!(QueueStore::new(&queue_path).load().unwrap(), snapshot);
    }

    #[tokio::test]
    async fn test_queue_wal_auto_compacts_at_threshold() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let wal_path = dir.join("queue.wal.jsonl");
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let task = make_task("t1", dir.join("t1.jpg"));
        manager.add_tasks(vec![task.clone()]).await.unwrap();
        for index in 0..(WAL_COMPACT_THRESHOLD_OPS - 1) {
            manager
                .mark_retrying("t1", index as u32 + 1, "reintento")
                .await
                .unwrap();
        }
        assert!(!wal_path.exists());
        assert!(queue_path.exists());
        let persisted = QueueStore::new(&queue_path).load().unwrap();
        assert_eq!(persisted.len(), 1);
        assert_eq!(persisted[0].id, "t1");
        assert_eq!(
            persisted[0].attempts,
            (WAL_COMPACT_THRESHOLD_OPS - 1) as u32
        );
    }

    fn status_of<'a>(tasks: &'a [DownloadTask], id: &str) -> &'a TaskStatus {
        &tasks
            .iter()
            .find(|task| task.id == id)
            .unwrap_or_else(|| panic!("no se encontró la tarea {id}"))
            .status
    }

    fn order_of(tasks: &[DownloadTask], id: &str) -> u64 {
        tasks.iter().find(|task| task.id == id).unwrap().queue_order
    }

    #[tokio::test]
    async fn test_pause_resume_cancel_single_batch_preserves_others() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let wal_path = dir.join("queue.wal.jsonl");
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();

        let mut a1 = make_task("a1", dir.join("a1.jpg"));
        a1.group_id = "batch-a".to_string();
        a1.group_title = "Lote A".to_string();
        let mut a2 = make_task("a2", dir.join("a2.jpg"));
        a2.group_id = "batch-a".to_string();
        a2.group_title = "Lote A".to_string();
        let mut a3 = make_task("a3", dir.join("a3.jpg"));
        a3.group_id = "batch-a".to_string();
        a3.group_title = "Lote A".to_string();
        let mut b1 = make_task("b1", dir.join("b1.jpg"));
        b1.group_id = "batch-b".to_string();
        b1.group_title = "Lote B".to_string();
        let mut b2 = make_task("b2", dir.join("b2.jpg"));
        b2.group_id = "batch-b".to_string();
        b2.group_title = "Lote B".to_string();
        manager.add_tasks(vec![a1, a2, a3, b1, b2]).await.unwrap();

        let claimed = manager.claim_next().await.unwrap();
        assert_eq!(claimed.id, "a1");
        assert_eq!(claimed.status, TaskStatus::Downloading);
        let completed = manager.mark_completed("a3", 42).await.unwrap().unwrap();
        assert_eq!(completed.status, TaskStatus::Completed);

        let paused = manager.pause_batch("batch-a").await.unwrap();
        assert_eq!(paused.changed.len(), 2);
        let paused_state = manager.snapshot().await;
        assert_eq!(*status_of(&paused_state, "a1"), TaskStatus::Paused);
        assert_eq!(*status_of(&paused_state, "a2"), TaskStatus::Paused);
        assert_eq!(*status_of(&paused_state, "a3"), TaskStatus::Completed);
        assert_eq!(*status_of(&paused_state, "b1"), TaskStatus::Queued);
        assert_eq!(*status_of(&paused_state, "b2"), TaskStatus::Queued);
        assert!(*manager.cancellation_receiver("a1").await.borrow());
        assert!(wal_path.is_file());

        let reloaded = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let paused_snapshot = reloaded.snapshot().await;
        assert_eq!(*status_of(&paused_snapshot, "a1"), TaskStatus::Paused);
        assert_eq!(*status_of(&paused_snapshot, "a2"), TaskStatus::Paused);
        assert_eq!(*status_of(&paused_snapshot, "b1"), TaskStatus::Queued);
        assert_eq!(*status_of(&paused_snapshot, "b2"), TaskStatus::Queued);

        let resumed = reloaded.resume_batch("batch-a").await.unwrap();
        assert_eq!(resumed.changed.len(), 2);
        let resumed_state = reloaded.snapshot().await;
        assert_eq!(*status_of(&resumed_state, "a1"), TaskStatus::Queued);
        assert_eq!(*status_of(&resumed_state, "a2"), TaskStatus::Queued);
        assert_eq!(*status_of(&resumed_state, "a3"), TaskStatus::Completed);
        assert_eq!(*status_of(&resumed_state, "b1"), TaskStatus::Queued);
        assert_eq!(*status_of(&resumed_state, "b2"), TaskStatus::Queued);

        let claimed_again = reloaded.claim_next().await.unwrap();
        assert_eq!(claimed_again.id, "a1");
        assert_eq!(claimed_again.status, TaskStatus::Downloading);
        let cancelled = reloaded.cancel_batch("batch-a").await.unwrap();
        assert_eq!(cancelled.changed.len(), 2);
        let cancelled_state = reloaded.snapshot().await;
        assert_eq!(*status_of(&cancelled_state, "a1"), TaskStatus::Paused);
        assert_eq!(*status_of(&cancelled_state, "a2"), TaskStatus::Paused);
        assert_eq!(*status_of(&cancelled_state, "a3"), TaskStatus::Completed);
        assert_eq!(*status_of(&cancelled_state, "b1"), TaskStatus::Queued);
        assert_eq!(*status_of(&cancelled_state, "b2"), TaskStatus::Queued);
        assert!(*reloaded.cancellation_receiver("a1").await.borrow());

        let final_reloaded = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let final_snapshot = final_reloaded.snapshot().await;
        assert_eq!(*status_of(&final_snapshot, "a1"), TaskStatus::Paused);
        assert_eq!(*status_of(&final_snapshot, "a2"), TaskStatus::Paused);
        assert_eq!(*status_of(&final_snapshot, "a3"), TaskStatus::Completed);
        assert_eq!(*status_of(&final_snapshot, "b1"), TaskStatus::Queued);
        assert_eq!(*status_of(&final_snapshot, "b2"), TaskStatus::Queued);
        let next = final_reloaded.claim_next().await.unwrap();
        assert_eq!(next.id, "b1");
        assert_eq!(next.status, TaskStatus::Downloading);
    }

    #[tokio::test]
    async fn test_scheduler_respects_priority_then_queue_order() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();

        let mut n1 = make_task("n1", dir.join("n1.jpg"));
        n1.priority = TaskPriority::Normal;
        let mut h1 = make_task("h1", dir.join("h1.jpg"));
        h1.priority = TaskPriority::High;
        let mut h2 = make_task("h2", dir.join("h2.jpg"));
        h2.priority = TaskPriority::High;
        let mut n2 = make_task("n2", dir.join("n2.jpg"));
        n2.priority = TaskPriority::Normal;
        let mut l1 = make_task("l1", dir.join("l1.jpg"));
        l1.priority = TaskPriority::Low;

        manager.add_tasks(vec![n1, h1, h2, n2, l1]).await.unwrap();
        let snapshot = manager.snapshot().await;
        assert_eq!(order_of(&snapshot, "n1"), QUEUE_ORDER_STEP);
        assert_eq!(order_of(&snapshot, "h1"), QUEUE_ORDER_STEP * 2);
        assert_eq!(order_of(&snapshot, "h2"), QUEUE_ORDER_STEP * 3);
        assert_eq!(order_of(&snapshot, "n2"), QUEUE_ORDER_STEP * 4);
        assert_eq!(order_of(&snapshot, "l1"), QUEUE_ORDER_STEP * 5);

        let first = manager.claim_next().await.unwrap();
        assert_eq!(first.id, "h1");
        let second = manager.claim_next().await.unwrap();
        assert_eq!(second.id, "h2");
        let third = manager.claim_next().await.unwrap();
        assert_eq!(third.id, "n1");
        let fourth = manager.claim_next().await.unwrap();
        assert_eq!(fourth.id, "n2");
        let fifth = manager.claim_next().await.unwrap();
        assert_eq!(fifth.id, "l1");
        assert!(manager.claim_next().await.is_none());
    }

    #[tokio::test]
    async fn priority_mutation_returns_only_changed_tasks_and_persists_with_wal() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let wal_path = dir.join("queue.wal.jsonl");
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();

        let mut a = make_task("a", dir.join("a.jpg"));
        a.group_id = "batch-a".to_string();
        let mut b = make_task("b", dir.join("b.jpg"));
        b.group_id = "batch-a".to_string();
        let mut c = make_task("c", dir.join("c.jpg"));
        c.group_id = "batch-b".to_string();
        manager.add_tasks(vec![a, b, c]).await.unwrap();

        let mutation = manager
            .set_priority(
                QueueSelection::Group("batch-a".to_string()),
                TaskPriority::High,
            )
            .await
            .unwrap();
        assert_eq!(mutation.changed.len(), 2);
        assert!(mutation
            .changed
            .iter()
            .all(|task| task.priority == TaskPriority::High));
        let snapshot = manager.snapshot().await;
        assert_eq!(
            snapshot
                .iter()
                .find(|task| task.id == "a")
                .unwrap()
                .priority,
            TaskPriority::High
        );
        assert_eq!(
            snapshot
                .iter()
                .find(|task| task.id == "b")
                .unwrap()
                .priority,
            TaskPriority::High
        );
        assert_eq!(
            snapshot
                .iter()
                .find(|task| task.id == "c")
                .unwrap()
                .priority,
            TaskPriority::Normal
        );
        assert!(!queue_path.exists());
        assert!(wal_path.is_file());

        let reloaded = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let persisted = reloaded.snapshot().await;
        assert_eq!(
            persisted
                .iter()
                .find(|task| task.id == "a")
                .unwrap()
                .priority,
            TaskPriority::High
        );
        assert_eq!(
            persisted
                .iter()
                .find(|task| task.id == "b")
                .unwrap()
                .priority,
            TaskPriority::High
        );
        assert_eq!(
            persisted
                .iter()
                .find(|task| task.id == "c")
                .unwrap()
                .priority,
            TaskPriority::Normal
        );
    }

    #[tokio::test]
    async fn test_move_to_top_and_reorder_persists_with_wal() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let wal_path = dir.join("queue.wal.jsonl");
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();

        let mut t1 = make_task("t1", dir.join("t1.jpg"));
        t1.group_id = "g1".to_string();
        let mut t2 = make_task("t2", dir.join("t2.jpg"));
        t2.group_id = "g1".to_string();
        let mut t3 = make_task("t3", dir.join("t3.jpg"));
        t3.group_id = "g2".to_string();
        let mut t4 = make_task("t4", dir.join("t4.jpg"));
        t4.group_id = "g2".to_string();
        manager.add_tasks(vec![t1, t2, t3, t4]).await.unwrap();
        assert!(!queue_path.exists());
        assert!(wal_path.is_file());

        let moved = manager
            .move_to_top(QueueSelection::Tasks(vec!["t4".to_string()]))
            .await
            .unwrap();
        assert_eq!(moved.changed.len(), 1);
        let moved_state = manager.snapshot().await;
        assert_eq!(order_of(&moved_state, "t4"), 512);
        assert_eq!(order_of(&moved_state, "t1"), QUEUE_ORDER_STEP);
        assert_eq!(order_of(&moved_state, "t2"), QUEUE_ORDER_STEP * 2);
        assert_eq!(order_of(&moved_state, "t3"), QUEUE_ORDER_STEP * 3);
        assert!(!queue_path.exists());
        assert!(wal_path.is_file());

        let moved_group = manager
            .move_to_top(QueueSelection::Group("g2".to_string()))
            .await
            .unwrap();
        assert_eq!(moved_group.changed.len(), 2);
        let moved_group_state = manager.snapshot().await;
        assert_eq!(order_of(&moved_group_state, "t4"), 341);
        assert_eq!(order_of(&moved_group_state, "t3"), 682);
        assert_eq!(order_of(&moved_group_state, "t1"), QUEUE_ORDER_STEP);
        assert_eq!(order_of(&moved_group_state, "t2"), QUEUE_ORDER_STEP * 2);

        let reordered = manager
            .reorder_queue(&["group:g1".to_string(), "group:g2".to_string()])
            .await
            .unwrap();
        assert_eq!(reordered.changed.len(), 4);
        let reordered_state = manager.snapshot().await;
        assert_eq!(order_of(&reordered_state, "t1"), 1);
        assert_eq!(order_of(&reordered_state, "t2"), 2);
        assert_eq!(order_of(&reordered_state, "t4"), 3);
        assert_eq!(order_of(&reordered_state, "t3"), 4);
        assert!(!queue_path.exists());

        let wal_before_partial = fs::read_to_string(&wal_path).unwrap();
        let partial = manager
            .reorder_queue(&[
                "task:t2".to_string(),
                "task:t1".to_string(),
                "group:g2".to_string(),
            ])
            .await
            .unwrap();
        assert_eq!(partial.changed.len(), 2);
        let partial_state = manager.snapshot().await;
        assert_eq!(order_of(&partial_state, "t2"), 1);
        assert_eq!(order_of(&partial_state, "t1"), 2);
        assert_eq!(order_of(&partial_state, "t4"), 3);
        assert_eq!(order_of(&partial_state, "t3"), 4);
        let wal_after_partial = fs::read_to_string(&wal_path).unwrap();
        let appended: Vec<&str> = wal_after_partial
            .lines()
            .skip(wal_before_partial.lines().count())
            .collect();
        assert_eq!(appended.len(), 1);
        match serde_json::from_str::<WalEntry>(appended[0]).unwrap() {
            WalEntry::UpsertMany { tasks } => {
                assert_eq!(tasks.len(), 2);
                assert!(tasks.iter().all(|task| task.id == "t1" || task.id == "t2"));
            }
            other => panic!("se esperaba UpsertMany en el WAL, llegó {other:?}"),
        }

        let logical = QueueStore::new(&queue_path).load().unwrap();
        assert_eq!(logical, manager.snapshot().await);
        let reloaded = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        assert_eq!(reloaded.snapshot().await, manager.snapshot().await);
        assert_eq!(order_of(&reloaded.snapshot().await, "t2"), 1);
        assert!(!wal_path.exists());
        assert!(queue_path.is_file());
    }

    #[tokio::test]
    async fn test_legacy_queue_json_deserializes_with_default_priority() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let first = make_task("legacy-1", dir.join("legacy-1.jpg"));
        let second = make_task("legacy-2", dir.join("legacy-2.jpg"));
        let mut first_value = serde_json::to_value(&first).unwrap();
        let mut second_value = serde_json::to_value(&second).unwrap();
        for value in [&mut first_value, &mut second_value] {
            let object = value.as_object_mut().unwrap();
            object.remove("priority");
            object.remove("queue_order");
        }
        let parsed: DownloadTask = serde_json::from_value(first_value.clone()).unwrap();
        assert_eq!(parsed.priority, TaskPriority::Normal);
        assert_eq!(parsed.queue_order, 0);

        fs::write(
            &queue_path,
            serde_json::to_vec_pretty(&vec![first_value, second_value]).unwrap(),
        )
        .unwrap();
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let snapshot = manager.snapshot().await;
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[0].id, "legacy-1");
        assert_eq!(snapshot[0].priority, TaskPriority::Normal);
        assert_eq!(snapshot[0].queue_order, QUEUE_ORDER_STEP);
        assert_eq!(snapshot[1].id, "legacy-2");
        assert_eq!(snapshot[1].priority, TaskPriority::Normal);
        assert_eq!(snapshot[1].queue_order, QUEUE_ORDER_STEP * 2);
        assert_eq!(QueueStore::new(&queue_path).load().unwrap(), snapshot);

        let legacy_config: AppConfig =
            serde_json::from_str("{\"download_dir\":\"C:/Descargas\"}").unwrap();
        assert_eq!(legacy_config.max_connections_per_download, 4);
    }

    #[tokio::test]
    async fn move_relative_sparse_only_changes_moved_batch_and_persists() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let wal_path = dir.join("queue.wal.jsonl");
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();

        let mut tasks = Vec::new();
        for index in 0..1000usize {
            let id = format!("t{index}");
            let file_name = format!("{id}.jpg");
            let mut task = make_task(&id, dir.join(&file_name));
            task.group_id = if index < 2 {
                "batch-source".to_string()
            } else if index == 500 {
                "batch-target".to_string()
            } else {
                format!("batch-{}", index % 50)
            };
            task.group_title = task.group_id.clone();
            tasks.push(task);
        }
        manager.add_tasks(tasks).await.unwrap();
        let before = manager.snapshot().await;
        assert_eq!(order_of(&before, "t0"), QUEUE_ORDER_STEP);
        assert_eq!(order_of(&before, "t1"), QUEUE_ORDER_STEP * 2);
        let target_order = order_of(&before, "t500");
        let next_order = order_of(&before, "t501");

        let moved = manager
            .move_relative(
                QueueSelection::Group("batch-source".to_string()),
                QueueSelection::Tasks(vec!["t500".to_string()]),
                true,
            )
            .await
            .unwrap();
        assert_eq!(moved.changed.len(), 2);
        assert!(moved
            .changed
            .iter()
            .all(|task| task.id == "t0" || task.id == "t1"));
        let after_move = manager.snapshot().await;
        let t0_order = order_of(&after_move, "t0");
        let t1_order = order_of(&after_move, "t1");
        assert!(t0_order > target_order && t0_order < t1_order && t1_order < next_order);
        assert_eq!(order_of(&after_move, "t2"), QUEUE_ORDER_STEP * 3);
        assert_eq!(order_of(&after_move, "t500"), target_order);
        assert!(!queue_path.exists());
        assert!(wal_path.is_file());

        let reloaded = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let persisted = reloaded.snapshot().await;
        assert_eq!(order_of(&persisted, "t0"), t0_order);
        assert_eq!(order_of(&persisted, "t1"), t1_order);
        let persisted_orders: Vec<u64> = persisted.iter().map(|task| task.queue_order).collect();
        assert!(persisted
            .iter()
            .all(|task| persisted_orders.contains(&task.queue_order)));
        assert!(order_of(&persisted, "t500") < order_of(&persisted, "t0"));
        assert!(order_of(&persisted, "t0") < order_of(&persisted, "t1"));
        assert!(order_of(&persisted, "t1") < order_of(&persisted, "t501"));
        assert_eq!(reloaded.claim_next().await.unwrap().id, "t2");
    }

    #[tokio::test]
    async fn move_relative_reindexes_legacy_contiguous_queue_then_becomes_sparse() {
        let dir = TempDir::new();
        let queue_path = dir.join("queue.json");
        let mut tasks = Vec::new();
        for index in 1..=5usize {
            let id = format!("legacy-{index}");
            let file_name = format!("{id}.jpg");
            let mut task = make_task(&id, dir.join(&file_name));
            task.group_id = if index <= 2 {
                "legacy-source".to_string()
            } else {
                format!("legacy-target-{index}")
            };
            task.queue_order = index as u64;
            tasks.push(task);
        }
        fs::write(&queue_path, serde_json::to_vec_pretty(&tasks).unwrap()).unwrap();
        let manager = QueueManager::load(QueueStore::new(&queue_path)).unwrap();

        let fallback = manager
            .move_relative(
                QueueSelection::Group("legacy-source".to_string()),
                QueueSelection::Tasks(vec!["legacy-5".to_string()]),
                false,
            )
            .await
            .unwrap();
        assert!(fallback.changed.len() > 2);
        let after_fallback = manager.snapshot().await;
        assert_eq!(order_of(&after_fallback, "legacy-3"), QUEUE_ORDER_STEP);
        assert_eq!(order_of(&after_fallback, "legacy-4"), QUEUE_ORDER_STEP * 2);
        assert_eq!(order_of(&after_fallback, "legacy-1"), QUEUE_ORDER_STEP * 3);
        assert_eq!(order_of(&after_fallback, "legacy-2"), QUEUE_ORDER_STEP * 4);
        assert_eq!(order_of(&after_fallback, "legacy-5"), QUEUE_ORDER_STEP * 5);

        let sparse = manager
            .move_relative(
                QueueSelection::Tasks(vec!["legacy-1".to_string()]),
                QueueSelection::Tasks(vec!["legacy-2".to_string()]),
                true,
            )
            .await
            .unwrap();
        assert_eq!(sparse.changed.len(), 1);
        let after_sparse = manager.snapshot().await;
        assert!(order_of(&after_sparse, "legacy-2") < order_of(&after_sparse, "legacy-1"));
        assert!(order_of(&after_sparse, "legacy-1") < order_of(&after_sparse, "legacy-5"));

        let reloaded = QueueManager::load(QueueStore::new(&queue_path)).unwrap();
        let persisted = reloaded.snapshot().await;
        assert!(order_of(&persisted, "legacy-3") < order_of(&persisted, "legacy-4"));
        assert!(order_of(&persisted, "legacy-4") < order_of(&persisted, "legacy-2"));
        assert!(order_of(&persisted, "legacy-2") < order_of(&persisted, "legacy-1"));
        assert!(order_of(&persisted, "legacy-1") < order_of(&persisted, "legacy-5"));
    }
}
