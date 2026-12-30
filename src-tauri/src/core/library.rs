//! Biblioteca persistente: escaneo seguro y acotado de download_dir.

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::core::queue::write_atomic;
use crate::core::thumbnails::thumbnail_fields;
use crate::models::{DownloadTask, PostProcess, TaskStatus};

/// Profundidad máxima de subdirectorios recorridos.
const MAX_LIBRARY_DEPTH: usize = 8;
/// Tope de seguridad de archivos procesados durante un escaneo.
const MAX_LIBRARY_FILES: usize = 50_000;
/// Nombre del índice persistente de metadatos de la Biblioteca.
pub const LIBRARY_META_FILE_NAME: &str = "library_meta.json";

/// Ruta por defecto del índice: %LOCALAPPDATA%\\MediaGlass\\library_meta.json.
pub fn default_library_meta_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        if !local_app_data.is_empty() {
            return PathBuf::from(local_app_data)
                .join("MediaGlass")
                .join(LIBRARY_META_FILE_NAME);
        }
    }
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
        if !data_home.is_empty() {
            return PathBuf::from(data_home)
                .join("mediaglass")
                .join(LIBRARY_META_FILE_NAME);
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("mediaglass")
                .join(LIBRARY_META_FILE_NAME);
        }
    }
    std::env::temp_dir()
        .join("mediaglass")
        .join(LIBRARY_META_FILE_NAME)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LibraryMediaType {
    Audio,
    Video,
    Image,
}

impl LibraryMediaType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Image => "image",
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LibraryItem {
    pub id: String,
    pub title: String,
    pub file_name: String,
    pub relative_path: String,
    pub folder_name: String,
    pub media_type: LibraryMediaType,
    pub extension: String,
    pub size_bytes: u64,
    pub modified_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
}

/// Metadatos persistentes por archivo (clave: relative_path en minúsculas).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryMetaEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
}

/// Almacén atómico de library_meta.json.
#[derive(Debug, Clone)]
pub struct LibraryMetaStore {
    path: PathBuf,
}

impl LibraryMetaStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn default_store() -> Self {
        Self::new(default_library_meta_path())
    }

    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Carga tolerante: archivo inexistente o JSON corrupto devuelve mapa vacío.
    pub fn load(&self) -> HashMap<String, LibraryMetaEntry> {
        let Ok(raw) = fs::read_to_string(&self.path) else {
            return HashMap::new();
        };
        let Ok(parsed) = serde_json::from_str::<HashMap<String, LibraryMetaEntry>>(&raw) else {
            return HashMap::new();
        };
        let mut meta = HashMap::new();
        for (key, entry) in parsed {
            let Some(normalized_key) = normalize_meta_key(&key) else {
                continue;
            };
            let sanitized = LibraryMetaEntry {
                title: sanitize_meta_text(entry.title),
                provider: sanitize_meta_text(entry.provider),
                thumbnail_url: normalize_meta_thumbnail(entry.thumbnail_url),
            };
            if sanitized.title.is_some()
                || sanitized.provider.is_some()
                || sanitized.thumbnail_url.is_some()
            {
                meta.insert(normalized_key, sanitized);
            }
        }
        meta
    }

    /// Registra metadatos de tareas completadas dentro de download_dir.
    /// Devuelve cuántas entradas nuevas o modificadas se persistieron.
    pub fn record_completed_tasks(
        &self,
        download_dir: &str,
        tasks: &[DownloadTask],
    ) -> Result<usize, String> {
        if tasks.is_empty() {
            return Ok(0);
        }
        let raw_dir = download_dir.trim();
        if raw_dir.is_empty() {
            return Ok(0);
        }
        let base = fs::canonicalize(raw_dir)
            .map_err(|_| "La carpeta de descargas configurada no está disponible.".to_string())?;
        let base_metadata = fs::metadata(&base)
            .map_err(|_| "No se pudo leer la carpeta de descargas.".to_string())?;
        if !base_metadata.is_dir() {
            return Err("La ruta configurada de descargas no es una carpeta.".to_string());
        }
        let mut meta = self.load();
        let mut changed = 0usize;
        for task in tasks {
            if !matches!(task.status, TaskStatus::Completed) {
                continue;
            }
            let Some((relative_path, _media_type)) = task_relative_library_path(task, &base) else {
                continue;
            };
            let key = relative_path.to_lowercase();
            let existing = meta.get(&key).cloned().unwrap_or_default();
            let title =
                sanitize_meta_text(Some(task.title.clone())).or_else(|| existing.title.clone());
            let provider = sanitize_meta_text(Some(task.provider.clone()))
                .or_else(|| existing.provider.clone());
            let thumbnail_url = normalize_meta_thumbnail(task.thumbnail_url.clone())
                .or_else(|| existing.thumbnail_url.clone());
            let next = LibraryMetaEntry {
                title,
                provider,
                thumbnail_url,
            };
            if next.title.is_none() && next.provider.is_none() && next.thumbnail_url.is_none() {
                continue;
            }
            if existing != next {
                meta.insert(key, next);
                changed += 1;
            }
        }
        if changed == 0 {
            return Ok(0);
        }
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|error| {
                    format!("No se pudo crear la carpeta de metadatos de Biblioteca: {error}")
                })?;
            }
        }
        let bytes = serde_json::to_vec_pretty(&meta)
            .map_err(|error| format!("No se pudo serializar library_meta.json: {error}"))?;
        write_atomic(&self.path, &bytes)?;
        Ok(changed)
    }
}

fn sanitize_meta_text(value: Option<String>) -> Option<String> {
    let trimmed = value?.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn normalize_meta_thumbnail(value: Option<String>) -> Option<String> {
    let (normalized, _key) = thumbnail_fields(value);
    let normalized = normalized?;
    let parsed = url::Url::parse(&normalized).ok()?;
    if parsed.scheme() != "https" || parsed.host_str().is_none() {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".local") {
        return None;
    }
    if let Some(host_ip) = parsed.host() {
        match host_ip {
            url::Host::Ipv4(ip) => {
                if ip.is_loopback()
                    || ip.is_private()
                    || ip.is_link_local()
                    || ip.is_unspecified()
                    || ip.is_broadcast()
                {
                    return None;
                }
            }
            url::Host::Ipv6(ip) => {
                if ip.is_loopback() || ip.is_unspecified() {
                    return None;
                }
            }
            url::Host::Domain(_) => {}
        }
    }
    Some(normalized)
}

fn normalize_meta_key(key: &str) -> Option<String> {
    let trimmed = key.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\0')
        || trimmed.contains(':')
    {
        return None;
    }
    let normalized = trimmed.replace('\\', "/");
    let mut parts = Vec::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.starts_with('.') {
            return None;
        }
        parts.push(part);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/").to_lowercase())
    }
}

fn task_relative_library_path(
    task: &DownloadTask,
    base: &Path,
) -> Option<(String, LibraryMediaType)> {
    let raw_path = match &task.post_process {
        Some(PostProcess::UgoiraToGif {
            output_gif_path, ..
        }) if !output_gif_path.trim().is_empty() => output_gif_path.trim(),
        _ => task.dest_path.trim(),
    };
    if raw_path.is_empty() {
        return None;
    }
    let path = Path::new(raw_path);
    if !path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return None;
    }
    let link_metadata = fs::symlink_metadata(path).ok()?;
    if link_metadata.file_type().is_symlink() || !link_metadata.is_file() {
        return None;
    }
    let canonical = fs::canonicalize(path).ok()?;
    if !canonical.starts_with(base) {
        return None;
    }
    let (media_type, _mime) = media_info_for_path(&canonical)?;
    let parts = normalized_relative_parts(&canonical, base)?;
    Some((parts.join("/"), media_type))
}

/// Whitelist estricta de extensiones y MIME para la Biblioteca persistente.
pub fn media_info_for_extension(extension: &str) -> Option<(LibraryMediaType, &'static str)> {
    match extension.trim().to_ascii_lowercase().as_str() {
        "mp3" => Some((LibraryMediaType::Audio, "audio/mpeg")),
        "m4a" => Some((LibraryMediaType::Audio, "audio/mp4")),
        "opus" => Some((LibraryMediaType::Audio, "audio/ogg")),
        "flac" => Some((LibraryMediaType::Audio, "audio/flac")),
        "ogg" => Some((LibraryMediaType::Audio, "audio/ogg")),
        "wav" => Some((LibraryMediaType::Audio, "audio/wav")),
        "aac" => Some((LibraryMediaType::Audio, "audio/aac")),
        "mp4" => Some((LibraryMediaType::Video, "video/mp4")),
        "mkv" => Some((LibraryMediaType::Video, "video/x-matroska")),
        "webm" => Some((LibraryMediaType::Video, "video/webm")),
        "mov" => Some((LibraryMediaType::Video, "video/quicktime")),
        "avi" => Some((LibraryMediaType::Video, "video/x-msvideo")),
        "m4v" => Some((LibraryMediaType::Video, "video/mp4")),
        "jpg" | "jpeg" => Some((LibraryMediaType::Image, "image/jpeg")),
        "png" => Some((LibraryMediaType::Image, "image/png")),
        "webp" => Some((LibraryMediaType::Image, "image/webp")),
        "gif" => Some((LibraryMediaType::Image, "image/gif")),
        _ => None,
    }
}

pub fn media_info_for_path(path: &Path) -> Option<(LibraryMediaType, &'static str)> {
    let extension = path.extension()?.to_str()?;
    media_info_for_extension(extension)
}

fn library_id_for_relative(relative_path: &str) -> String {
    let digest = Sha256::digest(relative_path.as_bytes());
    let mut id = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut id, "{byte:02x}");
    }
    id
}

fn normalized_relative_parts(path: &Path, base: &Path) -> Option<Vec<String>> {
    let relative = path.strip_prefix(base).ok()?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(value) => {
                let part = value.to_string_lossy().to_string();
                if part.is_empty() || part.starts_with('.') {
                    return None;
                }
                parts.push(part);
            }
            Component::CurDir => continue,
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts)
    }
}

/// Escanea exclusivamente download_dir de forma recursiva, segura y acotada.
#[allow(dead_code)]
pub fn scan_download_dir(download_dir: &str) -> Result<Vec<LibraryItem>, String> {
    scan_download_dir_with_meta(download_dir, &HashMap::new())
}

/// Igual que scan_download_dir, enriqueciendo cada archivo con library_meta.json.
pub fn scan_download_dir_with_meta(
    download_dir: &str,
    meta: &HashMap<String, LibraryMetaEntry>,
) -> Result<Vec<LibraryItem>, String> {
    let raw = download_dir.trim();
    if raw.is_empty() {
        return Err("La carpeta de descargas no está configurada.".to_string());
    }
    let base = fs::canonicalize(raw)
        .map_err(|_| "La carpeta de descargas configurada no está disponible.".to_string())?;
    let base_metadata =
        fs::metadata(&base).map_err(|_| "No se pudo leer la carpeta de descargas.".to_string())?;
    if !base_metadata.is_dir() {
        return Err("La ruta configurada de descargas no es una carpeta.".to_string());
    }
    let base_name = base
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_string();

    let mut items = Vec::new();
    let mut processed_files = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(base.clone(), 0)];

    while let Some((dir, depth)) = stack.pop() {
        if processed_files >= MAX_LIBRARY_FILES {
            break;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if processed_files >= MAX_LIBRARY_FILES {
                break;
            }
            let path = entry.path();
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if metadata.file_type().is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let name_text = name.to_string_lossy();
            if name_text.starts_with('.') {
                continue;
            }
            if metadata.is_dir() {
                if depth < MAX_LIBRARY_DEPTH {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !metadata.is_file() {
                continue;
            }
            processed_files += 1;
            if metadata.len() == 0 {
                continue;
            }
            let extension = match path.extension().and_then(|value| value.to_str()) {
                Some(extension) => extension.to_ascii_lowercase(),
                None => continue,
            };
            if extension == "part" || extension == "tmp" {
                continue;
            }
            let Some((media_type, _mime)) = media_info_for_extension(&extension) else {
                continue;
            };
            let Some(parts) = normalized_relative_parts(&path, &base) else {
                continue;
            };
            let relative_path = parts.join("/");
            let file_name = parts.last().cloned().unwrap_or_default();
            if file_name.is_empty() {
                continue;
            }
            let folder_name = if parts.len() >= 2 {
                parts[parts.len() - 2].clone()
            } else {
                base_name.clone()
            };
            let fallback_title = path
                .file_stem()
                .and_then(|value| value.to_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(file_name.as_str())
                .to_string();
            let meta_entry = meta.get(&relative_path.to_lowercase());
            let title = meta_entry
                .and_then(|entry| entry.title.clone())
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(fallback_title);
            let provider = meta_entry.and_then(|entry| entry.provider.clone());
            let thumbnail_url = meta_entry.and_then(|entry| entry.thumbnail_url.clone());
            let modified_at = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_millis() as u64)
                .unwrap_or(0);
            items.push(LibraryItem {
                id: library_id_for_relative(&relative_path),
                title,
                file_name,
                relative_path,
                folder_name,
                media_type,
                extension,
                size_bytes: metadata.len(),
                modified_at,
                provider,
                thumbnail_url,
            });
        }
    }

    items.sort_by(|left, right| {
        right
            .modified_at
            .cmp(&left.modified_at)
            .then_with(|| left.relative_path.cmp(&right.relative_path))
    });
    Ok(items)
}

/// Valida y resuelve una ruta relativa de la Biblioteca dentro de download_dir.
pub fn resolve_library_file(download_dir: &str, relative_path: &str) -> Result<PathBuf, String> {
    let raw_dir = download_dir.trim();
    if raw_dir.is_empty() {
        return Err("La carpeta de descargas no está configurada.".to_string());
    }
    let raw_relative = relative_path.trim();
    if raw_relative.is_empty() {
        return Err("La ruta relativa del archivo está vacía.".to_string());
    }
    if raw_relative.starts_with('/')
        || raw_relative.starts_with('\\')
        || raw_relative.contains('\0')
    {
        return Err("La ruta relativa del archivo no es válida.".to_string());
    }
    let normalized = raw_relative.replace('\\', "/");
    let relative = Path::new(&normalized);
    if relative.is_absolute() {
        return Err("La ruta del archivo debe ser relativa a la carpeta de descargas.".to_string());
    }
    let mut components: Vec<String> = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(value) => {
                let part = value.to_string_lossy();
                if part.is_empty() || part.starts_with('.') {
                    return Err("La ruta relativa contiene segmentos no permitidos.".to_string());
                }
                components.push(part.to_string());
            }
            Component::CurDir => continue,
            _ => return Err("La ruta relativa no es válida.".to_string()),
        }
    }
    if components.is_empty() {
        return Err("La ruta relativa del archivo está vacía.".to_string());
    }
    let base = fs::canonicalize(raw_dir)
        .map_err(|_| "La carpeta de descargas configurada no está disponible.".to_string())?;
    let base_metadata =
        fs::metadata(&base).map_err(|_| "No se pudo leer la carpeta de descargas.".to_string())?;
    if !base_metadata.is_dir() {
        return Err("La ruta configurada de descargas no es una carpeta.".to_string());
    }
    let mut current = base.clone();
    let total = components.len();
    for (index, component) in components.iter().enumerate() {
        current.push(component);
        let metadata = fs::symlink_metadata(&current)
            .map_err(|_| "El archivo de la biblioteca ya no está disponible.".to_string())?;
        if metadata.file_type().is_symlink() {
            return Err("No se permiten enlaces simbólicos en la biblioteca.".to_string());
        }
        if index + 1 < total && !metadata.is_dir() {
            return Err("La ruta relativa de la biblioteca no es válida.".to_string());
        }
    }
    let metadata = fs::metadata(&current)
        .map_err(|_| "No se pudo leer el archivo de la biblioteca.".to_string())?;
    if !metadata.is_file() {
        return Err("La ruta indicada no corresponde a un archivo.".to_string());
    }
    let canonical = fs::canonicalize(&current)
        .map_err(|_| "El archivo de la biblioteca ya no está disponible.".to_string())?;
    if !canonical.starts_with(&base) {
        return Err("El archivo está fuera de la carpeta de descargas permitida.".to_string());
    }
    if media_info_for_path(&canonical).is_none() {
        return Err("Formato multimedia no permitido.".to_string());
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::thumbnails::{validate_local_image_path, ThumbnailCache};

    fn temp_library_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "mediaglass-library-test-{label}-{}",
            uuid::Uuid::new_v4()
        ))
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn test_scan_download_dir_lists_only_supported_media_and_ignores_part_and_hidden() {
        let root = temp_library_dir("scan");
        let downloads = root.join("downloads");
        write_file(&downloads.join("song.mp3"), b"audio-mp3");
        write_file(&downloads.join("sub").join("track.flac"), b"audio-flac");
        write_file(&downloads.join("video").join("clip.mp4"), b"video-mp4");
        write_file(&downloads.join("photo.jpg"), b"image-jpg");
        write_file(&downloads.join("art").join("drawing.png"), b"image-png");
        write_file(&downloads.join(".hidden.mp3"), b"hidden");
        write_file(&downloads.join("partial.mp3.part"), b"partial");
        write_file(&downloads.join("temp.tmp"), b"temp");
        write_file(&downloads.join("tool.exe"), b"exe");
        write_file(&downloads.join("empty.mp3"), b"");

        let items = scan_download_dir(&downloads.to_string_lossy()).unwrap();
        let paths: Vec<&str> = items
            .iter()
            .map(|item| item.relative_path.as_str())
            .collect();
        assert_eq!(
            items.len(),
            5,
            "solo deben listarse 5 archivos multimedia válidos: {paths:?}"
        );
        for expected in [
            "song.mp3",
            "sub/track.flac",
            "video/clip.mp4",
            "photo.jpg",
            "art/drawing.png",
        ] {
            assert!(paths.contains(&expected), "falta {expected} en {paths:?}");
        }
        for excluded in [
            ".hidden.mp3",
            "partial.mp3.part",
            "temp.tmp",
            "tool.exe",
            "empty.mp3",
        ] {
            assert!(!paths.contains(&excluded), "no debe incluir {excluded}");
        }
        let track = items
            .iter()
            .find(|item| item.relative_path == "sub/track.flac")
            .unwrap();
        assert_eq!(track.media_type, LibraryMediaType::Audio);
        assert_eq!(track.folder_name, "sub");
        assert_eq!(track.extension, "flac");
        let photo = items
            .iter()
            .find(|item| item.relative_path == "photo.jpg")
            .unwrap();
        assert_eq!(photo.media_type, LibraryMediaType::Image);
        assert!(!photo.id.is_empty());
        let sorted: Vec<u64> = items.iter().map(|item| item.modified_at).collect();
        let mut descending = sorted.clone();
        descending.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(sorted, descending);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn test_resolve_library_file_rejects_traversal_and_outside_paths() {
        let root = temp_library_dir("resolve");
        let downloads = root.join("downloads");
        let outside = root.join("outside.png");
        write_file(&downloads.join("sub").join("inside.png"), b"inside");
        write_file(&outside, b"outside");
        let dir_text = downloads.to_string_lossy().into_owned();

        assert!(resolve_library_file(&dir_text, "../outside.png").is_err());
        assert!(resolve_library_file(&dir_text, "sub/../../outside.png").is_err());
        assert!(resolve_library_file(&dir_text, &outside.to_string_lossy()).is_err());
        assert!(resolve_library_file(&dir_text, "sub/missing.png").is_err());
        write_file(&downloads.join("malware.exe"), b"exe");
        assert!(resolve_library_file(&dir_text, "malware.exe").is_err());

        let resolved = resolve_library_file(&dir_text, "sub/inside.png").unwrap();
        assert!(resolved.starts_with(fs::canonicalize(&downloads).unwrap()));
        assert!(resolved.ends_with("inside.png"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn test_library_relative_thumbnail_uses_lru_cache_and_resizes() {
        let root = temp_library_dir("thumb");
        let downloads = root.join("downloads");
        let image_path = downloads.join("album").join("cover.png");
        if let Some(parent) = image_path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut image = image::RgbaImage::new(640, 480);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            *pixel = image::Rgba([(x % 251) as u8, (y % 241) as u8, 120, 255]);
        }
        image.save(&image_path).unwrap();
        let dir_text = downloads.to_string_lossy().into_owned();
        let resolved = resolve_library_file(&dir_text, "album/cover.png").unwrap();
        let validated = validate_local_image_path(&resolved, &dir_text, "album/cover.png").unwrap();
        let cache_dir = root.join("cache");
        let quota = 512 * 1024;
        let cache = ThumbnailCache::with_limits(
            &cache_dir,
            quota,
            crate::core::thumbnails::THUMBNAIL_MAX_FILE_BYTES,
        );
        let data_uri = cache
            .get_or_generate_local_data_uri(&validated)
            .expect("debe generar miniatura local desde relative_path");
        assert!(data_uri.starts_with("data:image/jpeg;base64,"));
        let bytes = cache.read_cached_bytes(&validated.cache_key).unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert!(decoded.width() <= crate::core::thumbnails::LOCAL_THUMBNAIL_MAX_EDGE);
        assert!(decoded.height() <= crate::core::thumbnails::LOCAL_THUMBNAIL_MAX_EDGE);
        let total: u64 = fs::read_dir(&cache_dir)
            .unwrap()
            .flatten()
            .filter_map(|entry| entry.metadata().ok())
            .filter(|metadata| metadata.is_file())
            .map(|metadata| metadata.len())
            .sum();
        assert!(total <= quota);
        let _ = fs::remove_dir_all(root);
    }

    fn make_library_task(
        id: &str,
        path: &Path,
        title: &str,
        provider: &str,
        thumbnail_url: Option<&str>,
    ) -> DownloadTask {
        DownloadTask {
            id: id.to_string(),
            provider: provider.to_string(),
            url: "https://example.test/media".to_string(),
            title: title.to_string(),
            page: 1,
            page_count: 1,
            file_name: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            dest_path: path.to_string_lossy().into_owned(),
            headers: std::collections::HashMap::new(),
            status: TaskStatus::Completed,
            downloaded_bytes: 1024,
            total_bytes: Some(1024),
            error: None,
            attempts: 0,
            courtesy_delay_ms: 0,
            created_at: 0,
            group_id: "group-meta".to_string(),
            group_title: "Meta".to_string(),
            group_dir: String::new(),
            post_process: None,
            thumbnail_url: thumbnail_url.map(str::to_string),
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
    fn test_library_meta_persists_thumbnails_and_survives_clear_completed() {
        let root = temp_library_dir("meta-persist");
        let downloads = root.join("downloads");
        let audio_path = downloads.join("Channel").join("song.mp3");
        let video_path = downloads.join("Shows").join("clip.mp4");
        write_file(&audio_path, b"audio-data");
        write_file(&video_path, b"video-data");
        let tasks = vec![
            make_library_task(
                "audio-1",
                &audio_path,
                "Original Song Title",
                "YouTube",
                Some("https://i.ytimg.com/vi/abc/hqdefault.jpg"),
            ),
            make_library_task(
                "video-1",
                &video_path,
                "Original Video Title",
                "Vimeo",
                Some("https://i.vimeocdn.com/video/123.jpg"),
            ),
        ];
        let meta_path = root.join("library_meta.json");
        let store = LibraryMetaStore::new(&meta_path);
        let dir_text = downloads.to_string_lossy().into_owned();
        let changed = store.record_completed_tasks(&dir_text, &tasks).unwrap();
        assert_eq!(changed, 2);
        assert!(meta_path.is_file());

        // Simula vaciado de cola: solo persiste el índice y se vuelve a escanear.
        let meta = LibraryMetaStore::new(&meta_path).load();
        assert_eq!(meta.len(), 2);
        let scanned = scan_download_dir_with_meta(&dir_text, &meta).unwrap();
        let audio = scanned
            .iter()
            .find(|item| item.relative_path == "Channel/song.mp3")
            .unwrap();
        assert_eq!(audio.title, "Original Song Title");
        assert_eq!(audio.provider.as_deref(), Some("YouTube"));
        assert_eq!(
            audio.thumbnail_url.as_deref(),
            Some("https://i.ytimg.com/vi/abc/hqdefault.jpg")
        );
        let video = scanned
            .iter()
            .find(|item| item.relative_path == "Shows/clip.mp4")
            .unwrap();
        assert_eq!(video.title, "Original Video Title");
        assert_eq!(video.provider.as_deref(), Some("Vimeo"));
        assert_eq!(
            video.thumbnail_url.as_deref(),
            Some("https://i.vimeocdn.com/video/123.jpg")
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn test_library_meta_rejects_non_https_thumbnail_and_outside_paths() {
        let root = temp_library_dir("meta-security");
        let downloads = root.join("downloads");
        let outside = root.join("outside.mp4");
        let inside_http = downloads.join("http.mp3");
        let inside_js = downloads.join("js.mp3");
        write_file(&inside_http, b"audio-http");
        write_file(&inside_js, b"audio-js");
        write_file(&outside, b"video-outside");
        let tasks = vec![
            make_library_task(
                "http-1",
                &inside_http,
                "HTTP Thumb",
                "SoundCloud",
                Some("http://example.com/thumb.jpg"),
            ),
            make_library_task(
                "js-1",
                &inside_js,
                "JS Thumb",
                "X",
                Some("javascript:alert(1)"),
            ),
            make_library_task(
                "outside-1",
                &outside,
                "Outside Video",
                "YouTube",
                Some("https://example.com/thumb.jpg"),
            ),
        ];
        let meta_path = root.join("library_meta.json");
        let store = LibraryMetaStore::new(&meta_path);
        let changed = store
            .record_completed_tasks(&downloads.to_string_lossy(), &tasks)
            .unwrap();
        assert_eq!(
            changed, 2,
            "solo se registran las dos tareas dentro de download_dir"
        );
        let meta = store.load();
        assert_eq!(meta.len(), 2);
        assert!(!meta.keys().any(|key| key.contains("outside")));
        assert!(meta.values().all(|entry| entry.thumbnail_url.is_none()));
        assert_eq!(
            meta.get("http.mp3")
                .and_then(|entry| entry.provider.as_deref()),
            Some("SoundCloud")
        );
        let raw = fs::read_to_string(&meta_path).unwrap();
        assert!(!raw.contains("http://"));
        assert!(!raw.contains("javascript:"));
        assert!(!raw.contains("outside.mp4"));
        let _ = fs::remove_dir_all(root);
    }
}
