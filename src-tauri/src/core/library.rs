//! Biblioteca persistente: escaneo seguro y acotado de download_dir.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Serialize;
use sha2::{Digest, Sha256};

/// Profundidad máxima de subdirectorios recorridos.
const MAX_LIBRARY_DEPTH: usize = 8;
/// Tope de seguridad de archivos procesados durante un escaneo.
const MAX_LIBRARY_FILES: usize = 50_000;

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
pub fn scan_download_dir(download_dir: &str) -> Result<Vec<LibraryItem>, String> {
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
            let title = path
                .file_stem()
                .and_then(|value| value.to_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(file_name.as_str())
                .to_string();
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
}
