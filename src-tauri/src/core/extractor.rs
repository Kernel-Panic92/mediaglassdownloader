//! Detector y extractor seguro de archivos comprimidos (ZIP, RAR, 7z y multi-parte).
//!
//! - Los ZIP simples se extraen en Rust con el crate zip.
//! - RAR, 7z y archivos multi-parte usan 7-Zip CLI (7z.exe / 7za.exe).
//! - Todas las entradas se validan contra Zip Slip, symlinks y rutas absolutas
//!   antes de escribir nada en disco.
//! - La cuota de extracción se aplica sobre bytes reales escritos en streaming.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use uuid::Uuid;
use zip::result::ZipError;
use zip::{CompressionMethod, ZipArchive};

use crate::models::{AppConfig, DownloadTask, TaskStatus};

const GIB_BYTES: u64 = 1024 * 1024 * 1024;
const MIN_EXTRACT_SIZE_GB: u16 = 1;
const MAX_EXTRACT_SIZE_GB: u16 = 256;
const MAX_SINGLE_PASSWORD_LEN: usize = 1024;
const MAX_PASSWORDS_FOR_ATTEMPT: usize = 100;
const SEVEN_ZIP_MISSING_MESSAGE: &str = "No se encontró 7-Zip (7z.exe o 7za.exe). Instala 7-Zip desde https://www.7-zip.org/ o añádelo al PATH para extraer RAR, 7z y archivos multi-parte.";
const WINDOWS_CREATE_NO_WINDOW: u32 = 0x0800_0000;
const WINDOWS_FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Rar,
    SevenZip,
}

/// Conjunto de volúmenes que forman un archivo lógico listo para extraer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveSet {
    /// Volumen de entrada para el extractor (.zip, .rar, .7z, .part1.rar o .001).
    pub input: PathBuf,
    /// Todos los volúmenes que pertenecen al conjunto, en orden lógico.
    pub volumes: Vec<PathBuf>,
    pub format: ArchiveFormat,
    pub is_multipart: bool,
    /// Nombre base del archivo sin extensión ni sufijos de volumen.
    pub base_name: String,
}

/// Opciones de extracción derivadas de la configuración o de pruebas.
#[derive(Debug, Clone)]
pub struct ExtractOptions {
    pub create_subfolder: bool,
    pub delete_after_extract: bool,
    pub max_extract_bytes: u64,
}

impl ExtractOptions {
    pub fn from_config(config: &AppConfig) -> Self {
        let size_gb = config
            .max_extract_size_gb
            .clamp(MIN_EXTRACT_SIZE_GB, MAX_EXTRACT_SIZE_GB);
        Self {
            create_subfolder: config.create_extract_subfolder,
            delete_after_extract: config.delete_after_extract,
            max_extract_bytes: u64::from(size_gb).saturating_mul(GIB_BYTES),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractionResult {
    Extracted {
        output_dir: PathBuf,
        deleted_volumes: usize,
    },
    NeedsPassword,
}

/// Evita extraer dos veces el mismo conjunto cuando terminan varias partes a la vez.
#[derive(Debug, Default)]
pub struct ExtractionDeduper {
    state: StdMutex<DedupeState>,
}

#[derive(Debug, Default)]
struct DedupeState {
    active: HashSet<String>,
    auto_completed: HashSet<String>,
    awaiting_password: HashSet<String>,
}

impl ExtractionDeduper {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reserva un conjunto para extracción automática. Devuelve false si ya está
    /// en curso, ya se extrajo automáticamente o está esperando contraseña.
    pub fn try_begin_auto(&self, key: &str) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.active.contains(key)
            || state.auto_completed.contains(key)
            || state.awaiting_password.contains(key)
        {
            return false;
        }
        state.active.insert(key.to_string());
        true
    }

    pub fn finish_auto(&self, key: &str, extracted: bool, needs_password: bool) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.active.remove(key);
        if extracted {
            state.awaiting_password.remove(key);
            state.auto_completed.insert(key.to_string());
        } else if needs_password {
            state.awaiting_password.insert(key.to_string());
        }
    }

    /// Reserva una extracción manual; permite reintentar aunque ya se haya extraído.
    pub fn try_begin_manual(&self, key: &str) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.active.contains(key) {
            return false;
        }
        state.auto_completed.remove(key);
        state.awaiting_password.remove(key);
        state.active.insert(key.to_string());
        true
    }

    pub fn finish_manual(&self, key: &str, extracted: bool, needs_password: bool) {
        self.finish_auto(key, extracted, needs_password);
    }
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

/// Clave estable para deduplicar extracciones del mismo conjunto.
pub fn archive_set_key(set: &ArchiveSet) -> String {
    path_key(&set.input)
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & WINDOWS_FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn is_regular_file(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => meta.file_type().is_file() && !is_symlink_or_reparse(&meta),
        Err(_) => false,
    }
}

fn directory_entries(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    read_dir
        .filter_map(|entry| entry.ok())
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            )
        })
        .collect()
}

fn all_ascii_digits(value: &str) -> bool {
    !value.is_empty() && value.chars().all(|character| character.is_ascii_digit())
}

fn original_base_name(file_name: &str, lower: &str, lower_index: usize) -> String {
    if lower.len() == file_name.len() && file_name.is_char_boundary(lower_index) {
        file_name[..lower_index].to_string()
    } else {
        lower[..lower_index].to_string()
    }
}

fn has_in_progress_siblings(dir: &Path, base_lower: &str) -> bool {
    let prefix = format!("{base_lower}.");
    directory_entries(dir).iter().any(|(name, _path)| {
        let lower = name.to_ascii_lowercase();
        lower.starts_with(&prefix) && (lower.ends_with(".part") || lower.ends_with(".tmp"))
    })
}

fn name_looks_like_archive_or_part(name_lower: &str) -> bool {
    if name_lower.ends_with(".zip")
        || name_lower.ends_with(".rar")
        || name_lower.ends_with(".7z")
        || name_lower.ends_with(".part")
    {
        return true;
    }
    if let Some((_, suffix)) = name_lower.rsplit_once(".part") {
        if let Some((digits, extension)) = suffix.rsplit_once('.') {
            if all_ascii_digits(digits)
                && (extension == "rar" || extension == "zip" || extension == "7z")
            {
                return true;
            }
        }
    }
    for prefix in [".zip.", ".7z."] {
        if let Some((_, suffix)) = name_lower.rsplit_once(prefix) {
            if all_ascii_digits(suffix) {
                return true;
            }
        }
    }
    if let Some((_, suffix)) = name_lower.rsplit_once(".r") {
        if suffix.len() >= 2 && all_ascii_digits(suffix) {
            return true;
        }
    }
    if let Some((_, suffix)) = name_lower.rsplit_once(".z") {
        if suffix.len() >= 2 && all_ascii_digits(suffix) {
            return true;
        }
    }
    false
}

fn resolve_part_rar_set(path: &Path) -> Option<ArchiveSet> {
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let lower = file_name.to_ascii_lowercase();
    if !lower.ends_with(".rar") {
        return None;
    }
    let stem_lower = &lower[..lower.len() - 4];
    let part_index = stem_lower.rfind(".part")?;
    let digits = &stem_lower[part_index + 5..];
    if !all_ascii_digits(digits) {
        return None;
    }
    let base_lower = &stem_lower[..part_index];
    if base_lower.is_empty() {
        return None;
    }
    let dir = path.parent()?;
    if has_in_progress_siblings(dir, base_lower) {
        return None;
    }
    let mut by_number: HashMap<u32, PathBuf> = HashMap::new();
    let prefix = format!("{base_lower}.part");
    for (name, entry_path) in directory_entries(dir) {
        let name_lower = name.to_ascii_lowercase();
        if !name_lower.starts_with(&prefix) || !name_lower.ends_with(".rar") {
            continue;
        }
        let middle = &name_lower[prefix.len()..name_lower.len() - 4];
        if !all_ascii_digits(middle) {
            continue;
        }
        let Ok(number) = middle.parse::<u32>() else {
            continue;
        };
        if number == 0 || !is_regular_file(&entry_path) {
            return None;
        }
        by_number.insert(number, entry_path);
    }
    if by_number.is_empty() {
        return None;
    }
    let max = *by_number.keys().max()?;
    if max as usize != by_number.len() {
        return None;
    }
    let mut volumes = Vec::with_capacity(max as usize);
    for number in 1..=max {
        volumes.push(by_number.get(&number)?.clone());
    }
    let input = volumes.first()?.clone();
    let base_name = original_base_name(&file_name, &lower, part_index);
    Some(ArchiveSet {
        input,
        volumes,
        format: ArchiveFormat::Rar,
        is_multipart: true,
        base_name,
    })
}

fn resolve_old_rar_set(path: &Path) -> Option<ArchiveSet> {
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let lower = file_name.to_ascii_lowercase();
    let dir = path.parent()?;
    let (base_lower, base_original, main_path) = if lower.ends_with(".rar") {
        let base_lower = lower[..lower.len() - 4].to_string();
        (
            base_lower,
            file_name[..file_name.len() - 4].to_string(),
            path.to_path_buf(),
        )
    } else if let Some(index) = lower.rfind(".r") {
        let digits = &lower[index + 2..];
        if digits.len() < 2 || !all_ascii_digits(digits) {
            return None;
        }
        let base_lower = lower[..index].to_string();
        let base_original = original_base_name(&file_name, &lower, index);
        let main_name = format!("{base_original}.rar");
        (base_lower, base_original, dir.join(main_name))
    } else {
        return None;
    };
    if base_lower.is_empty() || !is_regular_file(&main_path) {
        return None;
    }
    if has_in_progress_siblings(dir, &base_lower) {
        return None;
    }
    let prefix = format!("{base_lower}.r");
    let mut by_number: HashMap<u32, PathBuf> = HashMap::new();
    for (name, entry_path) in directory_entries(dir) {
        let name_lower = name.to_ascii_lowercase();
        if !name_lower.starts_with(&prefix) {
            continue;
        }
        let suffix = &name_lower[prefix.len()..];
        if suffix.len() < 2 || !all_ascii_digits(suffix) {
            continue;
        }
        let Ok(number) = suffix.parse::<u32>() else {
            continue;
        };
        if !is_regular_file(&entry_path) {
            return None;
        }
        by_number.insert(number, entry_path);
    }
    let mut volumes = vec![main_path.clone()];
    let is_multipart = !by_number.is_empty();
    if is_multipart {
        let max = *by_number.keys().max()?;
        if max as usize + 1 != by_number.len() {
            return None;
        }
        for number in 0..=max {
            volumes.push(by_number.get(&number)?.clone());
        }
    }
    Some(ArchiveSet {
        input: main_path,
        volumes,
        format: ArchiveFormat::Rar,
        is_multipart,
        base_name: base_original,
    })
}

fn resolve_old_split_zip_set(path: &Path) -> Option<ArchiveSet> {
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let lower = file_name.to_ascii_lowercase();
    let dir = path.parent()?;
    let (base_lower, base_original, main_path) = if lower.ends_with(".zip") {
        let base_lower = lower[..lower.len() - 4].to_string();
        (
            base_lower,
            file_name[..file_name.len() - 4].to_string(),
            path.to_path_buf(),
        )
    } else if let Some(index) = lower.rfind(".z") {
        let digits = &lower[index + 2..];
        if digits.len() < 2 || !all_ascii_digits(digits) {
            return None;
        }
        let base_lower = lower[..index].to_string();
        let base_original = original_base_name(&file_name, &lower, index);
        let main_name = format!("{base_original}.zip");
        (base_lower, base_original, dir.join(main_name))
    } else {
        return None;
    };
    if base_lower.is_empty() || !is_regular_file(&main_path) {
        return None;
    }
    if has_in_progress_siblings(dir, &base_lower) {
        return None;
    }
    let prefix = format!("{base_lower}.z");
    let mut by_number: HashMap<u32, PathBuf> = HashMap::new();
    for (name, entry_path) in directory_entries(dir) {
        let name_lower = name.to_ascii_lowercase();
        if !name_lower.starts_with(&prefix) {
            continue;
        }
        let suffix = &name_lower[prefix.len()..];
        if suffix.len() < 2 || !all_ascii_digits(suffix) {
            continue;
        }
        let Ok(number) = suffix.parse::<u32>() else {
            continue;
        };
        if number == 0 || !is_regular_file(&entry_path) {
            return None;
        }
        by_number.insert(number, entry_path);
    }
    let mut volumes = vec![main_path.clone()];
    let is_multipart = !by_number.is_empty();
    if is_multipart {
        let max = *by_number.keys().max()?;
        if max as usize != by_number.len() {
            return None;
        }
        for number in 1..=max {
            volumes.push(by_number.get(&number)?.clone());
        }
    }
    Some(ArchiveSet {
        input: main_path,
        volumes,
        format: ArchiveFormat::Zip,
        is_multipart,
        base_name: base_original,
    })
}

fn resolve_split_tail_set(
    path: &Path,
    extension: &str,
    format: ArchiveFormat,
) -> Option<ArchiveSet> {
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let lower = file_name.to_ascii_lowercase();
    let marker = format!("{extension}.");
    let marker_index = lower.rfind(&marker)?;
    let suffix = &lower[marker_index + marker.len()..];
    if suffix.len() < 3 || !all_ascii_digits(suffix) {
        return None;
    }
    let base_lower = &lower[..marker_index];
    if base_lower.is_empty() {
        return None;
    }
    let base_name = original_base_name(&file_name, &lower, marker_index);
    let dir = path.parent()?;
    if has_in_progress_siblings(dir, base_lower) {
        return None;
    }
    let prefix = format!("{base_lower}{marker}");
    let mut by_number: HashMap<u32, PathBuf> = HashMap::new();
    for (name, entry_path) in directory_entries(dir) {
        let name_lower = name.to_ascii_lowercase();
        if !name_lower.starts_with(&prefix) {
            continue;
        }
        let digits = &name_lower[prefix.len()..];
        if digits.len() < 3 || !all_ascii_digits(digits) {
            continue;
        }
        let Ok(number) = digits.parse::<u32>() else {
            continue;
        };
        if number == 0 || !is_regular_file(&entry_path) {
            return None;
        }
        by_number.insert(number, entry_path);
    }
    if by_number.is_empty() {
        return None;
    }
    let max = *by_number.keys().max()?;
    if max as usize != by_number.len() {
        return None;
    }
    let mut volumes = Vec::with_capacity(max as usize);
    for number in 1..=max {
        volumes.push(by_number.get(&number)?.clone());
    }
    let input = volumes.first()?.clone();
    Some(ArchiveSet {
        input,
        volumes,
        format,
        is_multipart: true,
        base_name,
    })
}

/// Detecta un archivo simple o un conjunto multi-parte completo en disco.
/// Devuelve None si faltan volúmenes, hay huecos en la numeración o existe
/// algún volumen aún en descarga (.part / .tmp).
pub fn detect_archive_set(path: &Path) -> Option<ArchiveSet> {
    if !is_regular_file(path) {
        return None;
    }
    if let Some(file_name) = path.file_name() {
        let lower = file_name.to_string_lossy().to_ascii_lowercase();
        if lower.ends_with(".rar") {
            let stem = &lower[..lower.len() - 4];
            if let Some(index) = stem.rfind(".part") {
                if all_ascii_digits(&stem[index + 5..]) {
                    // Un nombre .partN.rar siempre es multi-parte: si faltan
                    // volúmenes debe esperar, no tratarse como RAR simple.
                    return resolve_part_rar_set(path);
                }
            }
        }
    }
    if let Some(set) = resolve_split_tail_set(path, ".zip", ArchiveFormat::Zip) {
        return Some(set);
    }
    if let Some(set) = resolve_split_tail_set(path, ".7z", ArchiveFormat::SevenZip) {
        return Some(set);
    }
    if let Some(set) = resolve_old_rar_set(path) {
        return Some(set);
    }
    if let Some(set) = resolve_old_split_zip_set(path) {
        return Some(set);
    }
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let lower = file_name.to_ascii_lowercase();
    let dir = path.parent()?;
    let (format, suffix_len) = if lower.ends_with(".zip") {
        (ArchiveFormat::Zip, 4)
    } else if lower.ends_with(".rar") {
        (ArchiveFormat::Rar, 4)
    } else if lower.ends_with(".7z") {
        (ArchiveFormat::SevenZip, 3)
    } else {
        return None;
    };
    let base_name = file_name[..file_name.len() - suffix_len].to_string();
    let base_lower = base_name.to_ascii_lowercase();
    if base_lower.is_empty() || has_in_progress_siblings(dir, &base_lower) {
        return None;
    }
    Some(ArchiveSet {
        input: path.to_path_buf(),
        volumes: vec![path.to_path_buf()],
        format,
        is_multipart: false,
        base_name,
    })
}

/// Detecta el conjunto en disco y espera si alguna tarea relacionada del lote
/// sigue en cola, descargando, pausada o fallida.
pub fn detect_archive_set_in_queue(path: &Path, tasks: &[DownloadTask]) -> Option<ArchiveSet> {
    let set = detect_archive_set(path)?;
    let parent_lower = path.parent().map(path_key)?;
    let base_prefix = format!("{}.", set.base_name.to_ascii_lowercase());
    let volume_keys: HashSet<String> = set.volumes.iter().map(|item| path_key(item)).collect();
    for task in tasks {
        if matches!(task.status, TaskStatus::Completed) {
            continue;
        }
        let task_path = Path::new(task.dest_path.trim());
        let task_parent = task_path.parent().map(path_key).unwrap_or_default();
        if task_parent != parent_lower {
            continue;
        }
        let file_name = task_path
            .file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let is_member = volume_keys.contains(&path_key(task_path))
            || (file_name.starts_with(&base_prefix) && name_looks_like_archive_or_part(&file_name));
        if is_member {
            return None;
        }
    }
    Some(set)
}

/// Valida una ruta interna de archivo comprimido y devuelve una ruta relativa segura.
pub fn validate_archive_entry_path(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err("El archivo contiene una entrada con nombre vacío.".to_string());
    }
    if raw.chars().any(char::is_control) {
        return Err("El archivo contiene una entrada con caracteres de control.".to_string());
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err("El archivo contiene una ruta absoluta o UNC no permitida.".to_string());
    }
    if raw.contains(':') {
        return Err("El archivo contiene una unidad o flujo alternativo no permitido.".to_string());
    }
    let normalized = raw.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("El archivo contiene una ruta vacía no permitida.".to_string());
    }
    let mut output = PathBuf::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(
                "El archivo contiene una ruta con traversal (..) no permitida.".to_string(),
            );
        }
        if segment.ends_with('.') || segment.ends_with(' ') {
            return Err("El archivo contiene un segmento de ruta no permitido.".to_string());
        }
        if segment
            .chars()
            .any(|character| matches!(character, '<' | '>' | '"' | '|' | '?' | '*'))
        {
            return Err("El archivo contiene caracteres no válidos para una ruta.".to_string());
        }
        if is_windows_reserved_name(segment) {
            return Err("El archivo contiene un nombre reservado de Windows.".to_string());
        }
        output.push(segment);
    }
    if output.as_os_str().is_empty()
        || output
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err("El archivo contiene una ruta interna no segura.".to_string());
    }
    Ok(output)
}

fn is_windows_reserved_name(segment: &str) -> bool {
    let upper = segment
        .split('.')
        .next()
        .unwrap_or(segment)
        .trim()
        .to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit()
            && upper.as_bytes()[3] != b'0')
}

fn sanitize_folder_name(base_name: &str) -> String {
    let mut sanitized = String::with_capacity(base_name.len());
    for character in base_name.chars() {
        if character.is_control()
            || matches!(
                character,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
            )
        {
            sanitized.push('_');
        } else {
            sanitized.push(character);
        }
    }
    let sanitized = sanitized.trim().trim_end_matches('.').trim().to_string();
    if sanitized.is_empty() || is_windows_reserved_name(&sanitized) {
        "archivo".to_string()
    } else {
        sanitized
    }
}

fn choose_output_dir(parent: &Path, base_name: &str, create_subfolder: bool) -> PathBuf {
    if !create_subfolder {
        return parent.to_path_buf();
    }
    let base = sanitize_folder_name(base_name);
    let candidate = parent.join(&base);
    if !candidate.exists() {
        return candidate;
    }
    for index in 2..=9999 {
        let next = parent.join(format!("{base} ({index})"));
        if !next.exists() {
            return next;
        }
    }
    parent.join(format!("{base} ({})", Uuid::new_v4()))
}

struct StagingDir {
    path: PathBuf,
    armed: bool,
}

impl StagingDir {
    fn new(parent: &Path) -> Result<Self, String> {
        fs::create_dir_all(parent).map_err(|error| {
            format!(
                "No se pudo preparar la carpeta de extracción '{}': {error}",
                parent.display()
            )
        })?;
        let path = parent.join(format!(".mediaglass-extract-{}", Uuid::new_v4()));
        fs::create_dir(&path).map_err(|error| {
            format!(
                "No se pudo crear la carpeta temporal de extracción '{}': {error}",
                path.display()
            )
        })?;
        Ok(Self { path, armed: true })
    }

    fn reset(&mut self) -> Result<(), String> {
        if self.path.exists() {
            fs::remove_dir_all(&self.path).map_err(|error| {
                format!(
                    "No se pudo limpiar la carpeta temporal '{}': {error}",
                    self.path.display()
                )
            })?;
        }
        fs::create_dir_all(&self.path).map_err(|error| {
            format!(
                "No se pudo recrear la carpeta temporal '{}': {error}",
                self.path.display()
            )
        })
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn walk_dir_stats(dir: &Path) -> Result<(u64, bool), String> {
    let mut total = 0u64;
    let mut symlink_found = false;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = fs::read_dir(&current).map_err(|error| {
            format!(
                "No se pudo inspeccionar la carpeta temporal '{}': {error}",
                current.display()
            )
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                format!(
                    "No se pudo inspeccionar la carpeta temporal '{}': {error}",
                    current.display()
                )
            })?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|error| {
                format!("No se pudo inspeccionar '{}': {error}", path.display())
            })?;
            if is_symlink_or_reparse(&meta) {
                symlink_found = true;
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    Ok((total, symlink_found))
}

fn move_dir_contents(source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination).map_err(|error| {
        format!(
            "No se pudo crear la carpeta de destino '{}': {error}",
            destination.display()
        )
    })?;
    for entry in fs::read_dir(source).map_err(|error| {
        format!(
            "No se pudo leer la carpeta temporal '{}': {error}",
            source.display()
        )
    })? {
        let entry =
            entry.map_err(|error| format!("No se pudo mover un archivo extraído: {error}"))?;
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());
        let meta = fs::symlink_metadata(&source_path).map_err(|error| {
            format!(
                "No se pudo inspeccionar '{}': {error}",
                source_path.display()
            )
        })?;
        if is_symlink_or_reparse(&meta) {
            return Err("La extracción produjo un enlace simbólico no permitido.".to_string());
        }
        if meta.is_dir() {
            move_dir_contents(&source_path, &destination_path)?;
        } else {
            if destination_path.exists() {
                if fs::symlink_metadata(&destination_path)
                    .map(|existing| existing.is_dir())
                    .unwrap_or(false)
                {
                    return Err(format!(
                        "No se pudo reemplazar la carpeta '{}' por un archivo extraído.",
                        destination_path.display()
                    ));
                }
                fs::remove_file(&destination_path).map_err(|error| {
                    format!(
                        "No se pudo reemplazar '{}': {error}",
                        destination_path.display()
                    )
                })?;
            }
            fs::rename(&source_path, &destination_path).map_err(|error| {
                format!(
                    "No se pudo mover '{}' a '{}': {error}",
                    source_path.display(),
                    destination_path.display()
                )
            })?;
        }
    }
    Ok(())
}

fn finalize_staging(
    staging: &mut StagingDir,
    output_dir: &Path,
    create_subfolder: bool,
) -> Result<(), String> {
    if create_subfolder {
        fs::rename(&staging.path, output_dir).map_err(|error| {
            format!(
                "No se pudo mover la carpeta extraída a '{}': {error}",
                output_dir.display()
            )
        })?;
        staging.armed = false;
    } else {
        move_dir_contents(&staging.path, output_dir)?;
        let _ = fs::remove_dir_all(&staging.path);
        staging.armed = false;
    }
    Ok(())
}

fn delete_verified_archive_volumes(volumes: &[PathBuf]) -> Result<usize, String> {
    let mut deleted = 0usize;
    for volume in volumes {
        let Ok(meta) = fs::symlink_metadata(volume) else {
            continue;
        };
        if !meta.file_type().is_file() || is_symlink_or_reparse(&meta) {
            continue;
        }
        fs::remove_file(volume).map_err(|error| {
            format!(
                "No se pudo eliminar el volumen '{}': {error}",
                volume.display()
            )
        })?;
        deleted += 1;
    }
    Ok(deleted)
}

fn print_progress(progress: Option<&dyn Fn(u8)>, last_percent: &mut Option<u8>, percent: u8) {
    let percent = percent.min(100);
    if *last_percent == Some(percent) {
        return;
    }
    *last_percent = Some(percent);
    if let Some(callback) = progress {
        callback(percent);
    }
}

fn live_quota_check(
    staging: &Path,
    max_bytes: u64,
    percent_callback: Option<&dyn Fn(u8)>,
    last_percent: &mut Option<u8>,
    declared_total: Option<u64>,
) -> Result<u64, String> {
    let (size, has_symlink) = walk_dir_stats(staging)?;
    if has_symlink {
        return Err(
            "La extracción contiene enlaces simbólicos o puntos de reanálisis no permitidos."
                .to_string(),
        );
    }
    if size > max_bytes {
        return Err(format!(
            "La extracción superó el límite máximo permitido de {} GB.",
            max_bytes / GIB_BYTES
        ));
    }
    if let Some(total) = declared_total.filter(|total| *total > 0) {
        let percent = ((size.min(total) * 99) / total) as u8;
        print_progress(percent_callback, last_percent, percent);
    }
    Ok(size)
}

enum ZipAttemptError {
    NeedsPassword,
    Unsupported(String),
    Failed(String),
}

fn map_zip_error(error: ZipError, context: &str) -> ZipAttemptError {
    match error {
        ZipError::InvalidPassword => ZipAttemptError::NeedsPassword,
        ZipError::UnsupportedArchive(message) => {
            if message.to_ascii_lowercase().contains("password") {
                ZipAttemptError::NeedsPassword
            } else {
                ZipAttemptError::Unsupported(message.to_string())
            }
        }
        ZipError::CompressionMethodNotSupported(method) => {
            ZipAttemptError::Unsupported(format!("método de compresión {method}"))
        }
        other => ZipAttemptError::Failed(format!("{context}: {other}")),
    }
}

struct ZipEntryInfo {
    index: usize,
    relative_path: PathBuf,
    is_dir: bool,
    encrypted: bool,
}

fn extract_zip_native(
    archive_path: &Path,
    staging: &Path,
    options: &ExtractOptions,
    password: Option<&str>,
    progress: Option<&dyn Fn(u8)>,
) -> Result<(), ZipAttemptError> {
    let file = File::open(archive_path).map_err(|error| {
        ZipAttemptError::Failed(format!(
            "No se pudo abrir '{}': {error}",
            archive_path.display()
        ))
    })?;
    let mut archive = ZipArchive::new(file).map_err(|error| {
        map_zip_error(
            error,
            &format!("No se pudo leer el ZIP '{}'", archive_path.display()),
        )
    })?;

    let mut entries = Vec::with_capacity(archive.len());
    let mut declared_total = 0u64;
    let mut has_encrypted = false;
    for index in 0..archive.len() {
        let raw_entry = archive
            .by_index_raw(index)
            .map_err(|error| map_zip_error(error, "No se pudo inspeccionar una entrada del ZIP"))?;
        let name = raw_entry
            .name()
            .map_err(|error| {
                ZipAttemptError::Failed(format!("Entrada ZIP con nombre inválido: {error}"))
            })?
            .to_string();
        let relative_path = validate_archive_entry_path(&name).map_err(ZipAttemptError::Failed)?;
        let is_dir = raw_entry.is_dir() || name.ends_with('/') || name.ends_with('\\');
        let unix_symlink = raw_entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000);
        if raw_entry.is_symlink() || unix_symlink {
            return Err(ZipAttemptError::Failed(
                "El ZIP contiene enlaces simbólicos no permitidos.".to_string(),
            ));
        }
        let compression = raw_entry.compression();
        let aes_encrypted = raw_entry.encrypted() && compression == CompressionMethod::AES;
        if aes_encrypted {
            return Err(ZipAttemptError::Unsupported(
                "cifrado AES requiere 7-Zip".to_string(),
            ));
        }
        if !is_dir {
            let declared = raw_entry.size();
            let compressed = raw_entry.compressed_size();
            if declared > options.max_extract_bytes {
                return Err(ZipAttemptError::Failed(format!(
                    "La extracción superó el límite máximo permitido de {} GB.",
                    options.max_extract_bytes / GIB_BYTES
                )));
            }
            if compressed == 0 && declared > 0 {
                return Err(ZipAttemptError::Failed(
                    "El ZIP contiene una entrada con tamaño declarado sospechoso.".to_string(),
                ));
            }
            if declared > 64 * 1024 * 1024
                && compressed > 0
                && declared > compressed.saturating_mul(10_000)
            {
                return Err(ZipAttemptError::Failed(
                    "El ZIP contiene una relación de compresión desmedida.".to_string(),
                ));
            }
            declared_total = declared_total.saturating_add(declared);
            if declared_total > options.max_extract_bytes {
                return Err(ZipAttemptError::Failed(format!(
                    "La extracción superó el límite máximo permitido de {} GB.",
                    options.max_extract_bytes / GIB_BYTES
                )));
            }
        }
        let encrypted = raw_entry.encrypted();
        if encrypted {
            has_encrypted = true;
        }
        entries.push(ZipEntryInfo {
            index,
            relative_path,
            is_dir,
            encrypted,
        });
    }

    if has_encrypted && password.is_none() {
        return Err(ZipAttemptError::NeedsPassword);
    }

    let mut total_written = 0u64;
    let mut last_percent = None;
    for info in &entries {
        let destination = staging.join(&info.relative_path);
        if info.is_dir {
            fs::create_dir_all(&destination).map_err(|error| {
                ZipAttemptError::Failed(format!(
                    "No se pudo crear la carpeta '{}': {error}",
                    destination.display()
                ))
            })?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                ZipAttemptError::Failed(format!(
                    "No se pudo crear la carpeta '{}': {error}",
                    parent.display()
                ))
            })?;
        }
        let mut entry = if info.encrypted {
            let Some(password) = password else {
                return Err(ZipAttemptError::NeedsPassword);
            };
            archive
                .by_index_decrypt(info.index, password.as_bytes())
                .map_err(|error| map_zip_error(error, "Contraseña incorrecta o ZIP inválido"))?
        } else {
            archive
                .by_index(info.index)
                .map_err(|error| map_zip_error(error, "No se pudo leer una entrada del ZIP"))?
        };
        if entry.is_symlink() {
            return Err(ZipAttemptError::Failed(
                "El ZIP contiene enlaces simbólicos no permitidos.".to_string(),
            ));
        }
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
            .map_err(|error| {
                ZipAttemptError::Failed(format!(
                    "No se pudo crear '{}': {error}",
                    destination.display()
                ))
            })?;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = match entry.read(&mut buffer) {
                Ok(read) => read,
                Err(error) => {
                    if info.encrypted {
                        return Err(ZipAttemptError::NeedsPassword);
                    }
                    return Err(ZipAttemptError::Failed(format!(
                        "No se pudo descomprimir '{}': {error}",
                        destination.display()
                    )));
                }
            };
            if read == 0 {
                break;
            }
            total_written = total_written.saturating_add(read as u64);
            if total_written > options.max_extract_bytes {
                return Err(ZipAttemptError::Failed(format!(
                    "La extracción superó el límite máximo permitido de {} GB.",
                    options.max_extract_bytes / GIB_BYTES
                )));
            }
            output.write_all(&buffer[..read]).map_err(|error| {
                ZipAttemptError::Failed(format!(
                    "No se pudo escribir '{}': {error}",
                    destination.display()
                ))
            })?;
            if let Some(percent) = total_written
                .min(declared_total)
                .saturating_mul(99)
                .checked_div(declared_total)
            {
                print_progress(progress, &mut last_percent, percent as u8);
            }
        }
        output.flush().map_err(|error| {
            ZipAttemptError::Failed(format!(
                "No se pudo volcar '{}': {error}",
                destination.display()
            ))
        })?;
    }
    Ok(())
}

fn find_7zip() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for variable in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(base) = std::env::var_os(variable) {
            let path = PathBuf::from(base).join("7-Zip").join("7z.exe");
            if path.is_file() {
                return Some(path);
            }
            candidates.push(path);
        }
    }
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            for executable in ["7z.exe", "7za.exe"] {
                let candidate = dir.join(executable);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn command_without_window(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(WINDOWS_CREATE_NO_WINDOW);
    }
    command
}

fn redact_secrets(text: &str, secrets: &[String]) -> String {
    let mut redacted = text.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            redacted = redacted.replace(secret, "[redactado]");
        }
    }
    redacted
}

fn shorten_output(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let mut shortened: String = trimmed.chars().take(max_chars).collect();
    if trimmed.chars().count() > max_chars {
        shortened.push('…');
    }
    shortened
}

fn is_7z_password_error(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    lower.contains("wrong password")
        || lower.contains("can not open encrypted archive")
        || lower.contains("password is incorrect")
        || lower.contains("enter password")
        || lower.contains("data error in encrypted file")
}

#[derive(Debug)]
struct SevenZipEntry {
    is_dir: bool,
    size: u64,
}

enum SevenZipFailure {
    NeedsPassword,
    Failed(String),
}

fn list_7zip_entries(
    executable: &Path,
    archive: &Path,
    password: Option<&str>,
) -> Result<Vec<SevenZipEntry>, SevenZipFailure> {
    let mut command = command_without_window(executable);
    command.arg("l").arg("-slt").arg("-sccUTF-8");
    if let Some(password) = password.filter(|value| !value.is_empty()) {
        command.arg(format!("-p{password}"));
    }
    command.arg("--").arg(archive);
    command.stdin(Stdio::null());
    let output = command
        .output()
        .map_err(|error| SevenZipFailure::Failed(format!("No se pudo ejecutar 7-Zip: {error}")))?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success() {
        if is_7z_password_error(&combined) {
            return Err(SevenZipFailure::NeedsPassword);
        }
        let secrets: Vec<String> = password
            .filter(|value| !value.is_empty())
            .map(|value| vec![value.to_string()])
            .unwrap_or_default();
        let detail = shorten_output(&redact_secrets(&combined, &secrets), 240);
        return Err(SevenZipFailure::Failed(format!(
            "7-Zip no pudo inspeccionar '{}' (código {}): {}",
            archive.display(),
            output.status.code().unwrap_or(-1),
            detail
        )));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_7zip_listing(&text).map_err(SevenZipFailure::Failed)
}

fn parse_7zip_listing(output: &str) -> Result<Vec<SevenZipEntry>, String> {
    let listing = output.rsplit("----------").next().unwrap_or(output);
    let mut entries = Vec::new();
    let mut block_lines: Vec<&str> = Vec::new();
    let flush = |lines: &mut Vec<&str>, entries: &mut Vec<SevenZipEntry>| -> Result<(), String> {
        if lines.is_empty() {
            return Ok(());
        }
        let mut path: Option<String> = None;
        let mut is_dir = false;
        let mut is_symlink = false;
        let mut is_archive_header = false;
        let mut size = 0u64;
        for line in lines.iter() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("Path = ") {
                path = Some(rest.to_string());
            } else if trimmed.starts_with("Type = ") {
                is_archive_header = true;
            } else if let Some(rest) = trimmed.strip_prefix("Symbolic Link = ") {
                if !rest.trim().is_empty() {
                    is_symlink = true;
                }
            } else if let Some(rest) = trimmed.strip_prefix("Hard Link = ") {
                if !rest.trim().is_empty() {
                    is_symlink = true;
                }
            } else if let Some(rest) = trimmed.strip_prefix("Folder = ") {
                if rest.trim() == "+" {
                    is_dir = true;
                }
            } else if let Some(rest) = trimmed.strip_prefix("Size = ") {
                if let Ok(parsed) = rest.trim().parse::<u64>() {
                    size = parsed;
                }
            } else if let Some(rest) = trimmed.strip_prefix("Attributes = ") {
                let lower = rest.to_ascii_lowercase();
                if lower.split_whitespace().any(|token| {
                    token == "l"
                        || token.starts_with("lrw")
                        || token.starts_with("l-x")
                        || token == "reparse"
                }) {
                    is_symlink = true;
                }
            }
        }
        lines.clear();
        if is_archive_header {
            return Ok(());
        }
        if let Some(path) = path {
            if path.trim().is_empty() {
                return Ok(());
            }
            if is_symlink {
                return Err("El archivo contiene enlaces simbólicos no permitidos.".to_string());
            }
            validate_archive_entry_path(&path)?;
            entries.push(SevenZipEntry { is_dir, size });
        }
        Ok(())
    };

    for line in listing.lines() {
        if line.trim().is_empty() {
            flush(&mut block_lines, &mut entries)?;
        } else {
            block_lines.push(line);
        }
    }
    flush(&mut block_lines, &mut entries)?;
    Ok(entries)
}

fn validate_sevenzip_entries(
    entries: &[SevenZipEntry],
    options: &ExtractOptions,
) -> Result<u64, String> {
    let mut total = 0u64;
    for entry in entries {
        if !entry.is_dir {
            total = total.saturating_add(entry.size);
            if total > options.max_extract_bytes {
                return Err(format!(
                    "La extracción superó el límite máximo permitido de {} GB.",
                    options.max_extract_bytes / GIB_BYTES
                ));
            }
        }
    }
    Ok(total)
}

fn extract_with_7zip(
    executable: &Path,
    archive: &Path,
    staging: &Path,
    options: &ExtractOptions,
    password: Option<&str>,
    declared_total: u64,
    progress: Option<&dyn Fn(u8)>,
) -> Result<(), SevenZipFailure> {
    let mut command = command_without_window(executable);
    command.arg("x").arg("-y").arg("-sccUTF-8");
    if let Some(password) = password.filter(|value| !value.is_empty()) {
        command.arg(format!("-p{password}"));
    }
    command.arg(format!("-o{}", staging.display()));
    command.arg("--").arg(archive);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child: Child = command
        .spawn()
        .map_err(|error| SevenZipFailure::Failed(format!("No se pudo ejecutar 7-Zip: {error}")))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_handle = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut reader) = stdout {
            let _ = reader.read_to_string(&mut text);
        }
        text
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut reader) = stderr {
            let _ = reader.read_to_string(&mut text);
        }
        text
    });

    let mut last_percent = None;
    let mut exceeded_quota = false;
    let mut symlink_found = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                match live_quota_check(
                    staging,
                    options.max_extract_bytes,
                    progress,
                    &mut last_percent,
                    Some(declared_total),
                ) {
                    Ok(_) => {}
                    Err(message) => {
                        if message.contains("límite máximo") {
                            exceeded_quota = true;
                        } else if message.contains("enlaces simbólicos") {
                            symlink_found = true;
                        }
                        let _ = child.kill();
                        break None;
                    }
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                break None;
            }
        }
    };
    if status.is_none() {
        let _ = child.wait();
    }
    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();
    if exceeded_quota {
        return Err(SevenZipFailure::Failed(format!(
            "La extracción superó el límite máximo permitido de {} GB.",
            options.max_extract_bytes / GIB_BYTES
        )));
    }
    if symlink_found {
        return Err(SevenZipFailure::Failed(
            "La extracción contiene enlaces simbólicos o puntos de reanálisis no permitidos."
                .to_string(),
        ));
    }
    let Some(status) = status else {
        return Err(SevenZipFailure::Failed(
            "7-Zip no pudo completar la extracción.".to_string(),
        ));
    };
    let combined = format!("{stdout}\n{stderr}");
    if !status.success() {
        if is_7z_password_error(&combined) {
            return Err(SevenZipFailure::NeedsPassword);
        }
        let secrets: Vec<String> = password
            .filter(|value| !value.is_empty())
            .map(|value| vec![value.to_string()])
            .unwrap_or_default();
        let detail = shorten_output(&redact_secrets(&combined, &secrets), 240);
        return Err(SevenZipFailure::Failed(format!(
            "7-Zip no pudo extraer '{}' (código {}): {}",
            archive.display(),
            status.code().unwrap_or(-1),
            detail
        )));
    }
    let (size, has_symlink) = walk_dir_stats(staging).map_err(SevenZipFailure::Failed)?;
    if has_symlink {
        return Err(SevenZipFailure::Failed(
            "La extracción contiene enlaces simbólicos o puntos de reanálisis no permitidos."
                .to_string(),
        ));
    }
    if size > options.max_extract_bytes {
        return Err(SevenZipFailure::Failed(format!(
            "La extracción superó el límite máximo permitido de {} GB.",
            options.max_extract_bytes / GIB_BYTES
        )));
    }
    Ok(())
}

fn dedupe_candidates(passwords: &[String]) -> Vec<String> {
    let mut result = Vec::new();
    for password in passwords {
        if password.is_empty()
            || password.chars().count() > MAX_SINGLE_PASSWORD_LEN
            || result.iter().any(|existing| existing == password)
        {
            continue;
        }
        result.push(password.clone());
        if result.len() >= MAX_PASSWORDS_FOR_ATTEMPT {
            break;
        }
    }
    result
}

fn extract_archive_core(
    set: &ArchiveSet,
    options: &ExtractOptions,
    candidate_passwords: &[String],
    progress: Option<&dyn Fn(u8)>,
) -> Result<ExtractionResult, String> {
    if options.max_extract_bytes == 0 {
        return Err("El límite de extracción debe ser mayor que cero.".to_string());
    }
    let candidates = dedupe_candidates(candidate_passwords);
    let parent = set
        .input
        .parent()
        .ok_or_else(|| "El archivo comprimido no tiene carpeta contenedora.".to_string())?;
    let mut staging = StagingDir::new(parent)?;

    if set.format == ArchiveFormat::Zip && !set.is_multipart {
        let mut extracted = false;
        let mut zip_unsupported: Option<String> = None;

        let attempt_passwords: Vec<Option<&str>> = if candidates.is_empty() {
            vec![None]
        } else {
            let mut list: Vec<Option<&str>> = vec![None];
            list.extend(candidates.iter().map(|value| Some(value.as_str())));
            list
        };
        for attempt in &attempt_passwords {
            staging.reset()?;
            match extract_zip_native(&set.input, &staging.path, options, *attempt, progress) {
                Ok(()) => {
                    extracted = true;
                    break;
                }
                Err(ZipAttemptError::NeedsPassword) => continue,
                Err(ZipAttemptError::Unsupported(reason)) => {
                    zip_unsupported = Some(reason);
                    break;
                }
                Err(ZipAttemptError::Failed(message)) => return Err(message),
            }
        }

        if !extracted && zip_unsupported.is_some() {
            // ZIP con cifrado AES o método no soportado por el crate: fallback a 7-Zip.
            if let Some(executable) = find_7zip() {
                let mut candidate_options: Vec<Option<&str>> = vec![None];
                candidate_options.extend(candidates.iter().map(|value| Some(value.as_str())));
                let mut done = false;
                let mut password_needed = false;
                for candidate in candidate_options {
                    let entries = match list_7zip_entries(&executable, &set.input, candidate) {
                        Ok(entries) => entries,
                        Err(SevenZipFailure::NeedsPassword) => {
                            password_needed = true;
                            continue;
                        }
                        Err(SevenZipFailure::Failed(message)) => return Err(message),
                    };
                    let declared_total = validate_sevenzip_entries(&entries, options)?;
                    staging.reset()?;
                    match extract_with_7zip(
                        &executable,
                        &set.input,
                        &staging.path,
                        options,
                        candidate,
                        declared_total,
                        progress,
                    ) {
                        Ok(()) => {
                            done = true;
                            break;
                        }
                        Err(SevenZipFailure::NeedsPassword) => {
                            password_needed = true;
                            continue;
                        }
                        Err(SevenZipFailure::Failed(message)) => return Err(message),
                    }
                }
                if done {
                    extracted = true;
                } else if password_needed {
                    return Ok(ExtractionResult::NeedsPassword);
                }
            } else {
                return Err(format!(
                    "{} (el ZIP usa {} y el soporte nativo no está disponible).",
                    SEVEN_ZIP_MISSING_MESSAGE,
                    zip_unsupported.unwrap_or_else(|| "un método no soportado".to_string())
                ));
            }
        }

        if !extracted {
            return Ok(ExtractionResult::NeedsPassword);
        }
    } else {
        let executable = find_7zip().ok_or_else(|| SEVEN_ZIP_MISSING_MESSAGE.to_string())?;
        let mut extracted = false;
        let mut needs_password = false;

        match list_7zip_entries(&executable, &set.input, None) {
            Ok(entries) => {
                let declared_total = validate_sevenzip_entries(&entries, options)?;
                let mut candidates_with_none: Vec<Option<&str>> = vec![None];
                candidates_with_none.extend(candidates.iter().map(|value| Some(value.as_str())));
                for candidate in candidates_with_none {
                    staging.reset()?;
                    match extract_with_7zip(
                        &executable,
                        &set.input,
                        &staging.path,
                        options,
                        candidate,
                        declared_total,
                        progress,
                    ) {
                        Ok(()) => {
                            extracted = true;
                            break;
                        }
                        Err(SevenZipFailure::NeedsPassword) => {
                            needs_password = true;
                            continue;
                        }
                        Err(SevenZipFailure::Failed(message)) => return Err(message),
                    }
                }
            }
            Err(SevenZipFailure::NeedsPassword) => {
                for candidate in &candidates {
                    match list_7zip_entries(&executable, &set.input, Some(candidate)) {
                        Ok(entries) => {
                            let declared_total = validate_sevenzip_entries(&entries, options)?;
                            staging.reset()?;
                            match extract_with_7zip(
                                &executable,
                                &set.input,
                                &staging.path,
                                options,
                                Some(candidate),
                                declared_total,
                                progress,
                            ) {
                                Ok(()) => {
                                    extracted = true;
                                    break;
                                }
                                Err(SevenZipFailure::NeedsPassword) => {
                                    needs_password = true;
                                    continue;
                                }
                                Err(SevenZipFailure::Failed(message)) => return Err(message),
                            }
                        }
                        Err(SevenZipFailure::NeedsPassword) => {
                            needs_password = true;
                            continue;
                        }
                        Err(SevenZipFailure::Failed(message)) => return Err(message),
                    }
                }
            }
            Err(SevenZipFailure::Failed(message)) => return Err(message),
        }

        if !extracted {
            if needs_password {
                return Ok(ExtractionResult::NeedsPassword);
            }
            return Ok(ExtractionResult::NeedsPassword);
        }
    }

    let (staged_size, has_symlink) = walk_dir_stats(&staging.path)?;
    if has_symlink {
        return Err(
            "La extracción contiene enlaces simbólicos o puntos de reanálisis no permitidos."
                .to_string(),
        );
    }
    if staged_size > options.max_extract_bytes {
        return Err(format!(
            "La extracción superó el límite máximo permitido de {} GB.",
            options.max_extract_bytes / GIB_BYTES
        ));
    }
    let output_dir = choose_output_dir(parent, &set.base_name, options.create_subfolder);
    finalize_staging(&mut staging, &output_dir, options.create_subfolder)?;
    let mut deleted_volumes = 0usize;
    if options.delete_after_extract {
        deleted_volumes = delete_verified_archive_volumes(&set.volumes)?;
    }
    Ok(ExtractionResult::Extracted {
        output_dir,
        deleted_volumes,
    })
}

/// Extrae un conjunto de archivos comprimido aplicando todas las medidas de seguridad.
pub fn extract_archive_set(
    set: &ArchiveSet,
    options: &ExtractOptions,
    candidate_passwords: &[String],
    progress: Option<&dyn Fn(u8)>,
) -> Result<ExtractionResult, String> {
    extract_archive_core(set, options, candidate_passwords, progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{TaskPriority, TaskStatus};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    struct TestTempDir {
        path: PathBuf,
    }

    impl TestTempDir {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("mediaglass-extractor-test-{}", Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_test_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, data) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }

    fn default_options() -> ExtractOptions {
        ExtractOptions {
            create_subfolder: true,
            delete_after_extract: false,
            max_extract_bytes: 16 * GIB_BYTES,
        }
    }

    fn test_task(dest_path: &Path, status: TaskStatus) -> DownloadTask {
        DownloadTask {
            id: "extract-test".to_string(),
            provider: "Directo".to_string(),
            url: "https://example.test/archive".to_string(),
            title: "Archivo".to_string(),
            page: 1,
            page_count: 1,
            file_name: dest_path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            dest_path: dest_path.to_string_lossy().into_owned(),
            headers: HashMap::new(),
            status,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
            attempts: 0,
            courtesy_delay_ms: 0,
            created_at: 0,
            group_id: "g".to_string(),
            group_title: "G".to_string(),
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

    #[test]
    fn test_multipart_detector_groups_part_rar_and_split_zip_sets() {
        let dir = TestTempDir::new();

        for name in ["serie.part01.rar", "serie.part02.rar", "serie.part03.rar"] {
            fs::write(dir.path.join(name), b"vol").unwrap();
        }
        let part_set = detect_archive_set(&dir.path.join("serie.part02.rar")).unwrap();
        assert_eq!(part_set.format, ArchiveFormat::Rar);
        assert!(part_set.is_multipart);
        assert_eq!(part_set.base_name, "serie");
        assert_eq!(part_set.input, dir.path.join("serie.part01.rar"));
        assert_eq!(
            part_set.volumes,
            vec![
                dir.path.join("serie.part01.rar"),
                dir.path.join("serie.part02.rar"),
                dir.path.join("serie.part03.rar"),
            ]
        );

        for name in ["viejo.rar", "viejo.r00", "viejo.r01"] {
            fs::write(dir.path.join(name), b"vol").unwrap();
        }
        let old_rar = detect_archive_set(&dir.path.join("viejo.r01")).unwrap();
        assert_eq!(old_rar.format, ArchiveFormat::Rar);
        assert!(old_rar.is_multipart);
        assert_eq!(old_rar.input, dir.path.join("viejo.rar"));
        assert_eq!(
            old_rar.volumes,
            vec![
                dir.path.join("viejo.rar"),
                dir.path.join("viejo.r00"),
                dir.path.join("viejo.r01"),
            ]
        );

        for name in ["comic.zip", "comic.z01", "comic.z02"] {
            fs::write(dir.path.join(name), b"vol").unwrap();
        }
        let old_zip = detect_archive_set(&dir.path.join("comic.z01")).unwrap();
        assert_eq!(old_zip.format, ArchiveFormat::Zip);
        assert!(old_zip.is_multipart);
        assert_eq!(old_zip.input, dir.path.join("comic.zip"));
        assert_eq!(
            old_zip.volumes,
            vec![
                dir.path.join("comic.zip"),
                dir.path.join("comic.z01"),
                dir.path.join("comic.z02"),
            ]
        );

        for name in ["pack.zip.001", "pack.zip.002", "pack.zip.003"] {
            fs::write(dir.path.join(name), b"vol").unwrap();
        }
        let split_zip = detect_archive_set(&dir.path.join("pack.zip.002")).unwrap();
        assert_eq!(split_zip.format, ArchiveFormat::Zip);
        assert!(split_zip.is_multipart);
        assert_eq!(split_zip.base_name, "pack");
        assert_eq!(split_zip.input, dir.path.join("pack.zip.001"));
        assert_eq!(split_zip.volumes.len(), 3);

        for name in ["data.7z.001", "data.7z.002"] {
            fs::write(dir.path.join(name), b"vol").unwrap();
        }
        let split_7z = detect_archive_set(&dir.path.join("data.7z.002")).unwrap();
        assert_eq!(split_7z.format, ArchiveFormat::SevenZip);
        assert!(split_7z.is_multipart);
        assert_eq!(split_7z.input, dir.path.join("data.7z.001"));
        assert_eq!(split_7z.volumes.len(), 2);

        fs::write(dir.path.join("simple.zip"), b"zip").unwrap();
        let simple = detect_archive_set(&dir.path.join("simple.zip")).unwrap();
        assert_eq!(simple.format, ArchiveFormat::Zip);
        assert!(!simple.is_multipart);
        assert_eq!(simple.volumes.len(), 1);
    }

    #[test]
    fn test_multipart_detector_waits_until_all_volumes_are_present() {
        let dir = TestTempDir::new();

        fs::write(dir.path.join("serie.part1.rar"), b"vol").unwrap();
        fs::write(dir.path.join("serie.part3.rar"), b"vol").unwrap();
        assert!(detect_archive_set(&dir.path.join("serie.part1.rar")).is_none());
        fs::write(dir.path.join("serie.part2.rar"), b"vol").unwrap();
        let complete = detect_archive_set(&dir.path.join("serie.part1.rar")).unwrap();
        assert_eq!(complete.volumes.len(), 3);

        fs::write(dir.path.join("otro.part1.rar"), b"vol").unwrap();
        fs::write(dir.path.join("otro.part2.rar"), b"vol").unwrap();
        fs::write(dir.path.join("otro.part2.rar.part"), b"incompleto").unwrap();
        assert!(detect_archive_set(&dir.path.join("otro.part1.rar")).is_none());
        fs::remove_file(dir.path.join("otro.part2.rar.part")).unwrap();
        assert!(detect_archive_set(&dir.path.join("otro.part1.rar")).is_some());

        fs::write(dir.path.join("cola.part1.rar"), b"vol").unwrap();
        fs::write(dir.path.join("cola.part2.rar"), b"vol").unwrap();
        let mut tasks = vec![
            test_task(&dir.path.join("cola.part1.rar"), TaskStatus::Completed),
            test_task(
                &dir.path.join("cola.part2.rar"),
                TaskStatus::Failed("red".to_string()),
            ),
        ];
        assert!(detect_archive_set_in_queue(&dir.path.join("cola.part1.rar"), &tasks).is_none());
        tasks[1].status = TaskStatus::Completed;
        assert!(detect_archive_set_in_queue(&dir.path.join("cola.part1.rar"), &tasks).is_some());
    }

    #[test]
    fn test_extractor_blocks_zip_slip_path_traversal_and_symlinks() {
        let dir = TestTempDir::new();
        let zip_path = dir.path.join("malicioso.zip");
        write_test_zip(
            &zip_path,
            &[("ok.txt", b"seguro"), ("../evil.txt", b"escapado")],
        );
        let set = detect_archive_set(&zip_path).unwrap();
        let error = extract_archive_set(&set, &default_options(), &[], None).unwrap_err();
        assert!(error.contains("traversal") || error.contains("ruta"));
        assert!(!dir.path.join("evil.txt").exists());
        assert!(!dir.path.join("malicioso").exists());
        assert!(zip_path.exists());

        let symlink_zip = dir.path.join("symlink.zip");
        {
            let file = File::create(&symlink_zip).unwrap();
            let mut writer = ZipWriter::new(file);
            writer
                .add_symlink(
                    "link_simbolico",
                    "/etc/passwd",
                    SimpleFileOptions::default(),
                )
                .unwrap();
            writer.finish().unwrap();
        }
        let set = detect_archive_set(&symlink_zip).unwrap();
        let error = extract_archive_set(&set, &default_options(), &[], None).unwrap_err();
        assert!(error.contains("simbólicos"));
        assert!(!dir.path.join("symlink").exists());
        assert!(symlink_zip.exists());

        assert!(validate_archive_entry_path("../evil.txt").is_err());
        assert!(validate_archive_entry_path("/etc/passwd").is_err());
        assert!(validate_archive_entry_path("C:\\Windows\\evil.txt").is_err());
        assert!(validate_archive_entry_path("\\\\?\\C:\\evil.txt").is_err());
        assert!(validate_archive_entry_path("carpeta/con\u{0001}rol.txt").is_err());
        assert!(validate_archive_entry_path("sub/../../evil.txt").is_err());
        assert_eq!(
            validate_archive_entry_path("sub/archivo.txt").unwrap(),
            PathBuf::from("sub").join("archivo.txt")
        );
    }

    #[test]
    fn test_extractor_blocks_decompression_bomb_over_quota() {
        let dir = TestTempDir::new();
        let zip_path = dir.path.join("bomba.zip");
        let payload = vec![b'A'; 8192];
        write_test_zip(&zip_path, &[("bomba.bin", payload.as_slice())]);
        let set = detect_archive_set(&zip_path).unwrap();
        let options = ExtractOptions {
            create_subfolder: true,
            delete_after_extract: false,
            max_extract_bytes: 1024,
        };
        let error = extract_archive_set(&set, &options, &[], None).unwrap_err();
        assert!(error.contains("límite"), "error inesperado: {error}");
        assert!(!dir.path.join("bomba").exists());
        assert!(!dir.path.join("bomba.bin").exists());
        assert!(zip_path.exists());
    }

    #[test]
    fn test_extractor_preserves_archives_when_extraction_fails() {
        let dir = TestTempDir::new();
        let zip_path = dir.path.join("fallo.zip");
        write_test_zip(&zip_path, &[("ok.txt", b"ok"), ("../escape.txt", b"mal")]);
        let unrelated = dir.path.join("no_tocar.txt");
        fs::write(&unrelated, b"conservar").unwrap();
        let set = detect_archive_set(&zip_path).unwrap();
        let options = ExtractOptions {
            create_subfolder: true,
            delete_after_extract: true,
            max_extract_bytes: 16 * GIB_BYTES,
        };
        assert!(extract_archive_set(&set, &options, &[], None).is_err());
        assert!(zip_path.exists());
        assert!(unrelated.exists());
        assert!(!dir.path.join("fallo").exists());
    }

    #[test]
    fn test_extractor_deletes_only_archive_parts_after_verified_success() {
        let dir = TestTempDir::new();
        let zip_path = dir.path.join("exito.zip");
        write_test_zip(&zip_path, &[("uno.txt", b"uno"), ("sub/dos.txt", b"dos")]);
        let unrelated = dir.path.join("otro.zip");
        fs::write(&unrelated, b"no es del conjunto").unwrap();
        let set = detect_archive_set(&zip_path).unwrap();
        let options = ExtractOptions {
            create_subfolder: true,
            delete_after_extract: true,
            max_extract_bytes: 16 * GIB_BYTES,
        };
        let result = extract_archive_set(&set, &options, &[], None).unwrap();
        match result {
            ExtractionResult::Extracted {
                output_dir,
                deleted_volumes,
            } => {
                assert_eq!(deleted_volumes, 1);
                assert_eq!(fs::read(output_dir.join("uno.txt")).unwrap(), b"uno");
                assert_eq!(
                    fs::read(output_dir.join("sub").join("dos.txt")).unwrap(),
                    b"dos"
                );
            }
            ExtractionResult::NeedsPassword => panic!("no debería requerir contraseña"),
        }
        assert!(!zip_path.exists());
        assert!(unrelated.exists());

        let part_a = dir.path.join("set.part1.rar");
        let part_b = dir.path.join("set.part2.rar");
        fs::write(&part_a, b"a").unwrap();
        fs::write(&part_b, b"b").unwrap();
        let non_regular = dir.path.join("carpeta.rar");
        fs::create_dir(&non_regular).unwrap();
        let deleted =
            delete_verified_archive_volumes(&[part_a.clone(), non_regular.clone(), part_b.clone()])
                .unwrap();
        assert_eq!(deleted, 2);
        assert!(!part_a.exists());
        assert!(!part_b.exists());
        assert!(non_regular.exists());
    }
}
