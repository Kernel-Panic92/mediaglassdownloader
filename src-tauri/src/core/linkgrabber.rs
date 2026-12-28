//! Capturador de enlaces (LinkGrabber): paquetes en espera persistidos.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::core::queue::write_atomic;
use crate::models::{now_unix_secs, DownloadTask, PostProcess};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct LinkGrabberFile {
    #[serde(default)]
    packages: Vec<LinkPackage>,
}

/// Paquete en espera dentro del Capturador de enlaces.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LinkPackage {
    pub id: String,
    pub source_url: String,
    pub platform: String,
    /// Nombre editable del paquete; se refleja en group_title de sus tareas.
    pub title: String,
    /// Carpeta base de destino del paquete.
    pub dest_dir: String,
    /// Calidad yt-dlp (best, 1080, 720, audio) cuando aplica.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    pub tasks: Vec<DownloadTask>,
    /// URL HTTPS de la miniatura representativa del paquete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    /// Hash SHA-256 de la URL de la miniatura usada por la caché local.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_cache_key: Option<String>,
    pub created_at: u64,
}

fn rebase_path(path: &str, old_base: &Path, new_base: &Path) -> Option<String> {
    let original = Path::new(path);
    let relative = original.strip_prefix(old_base).ok()?;
    Some(new_base.join(relative).to_string_lossy().into_owned())
}

fn extension_for_quality(quality: &str) -> &'static str {
    if quality == "audio" {
        "m4a"
    } else {
        "mp4"
    }
}

impl LinkPackage {
    pub fn new(
        source_url: String,
        platform: String,
        title: String,
        dest_dir: String,
        quality: Option<String>,
        tasks: Vec<DownloadTask>,
    ) -> Self {
        let title = title.trim().to_string();
        let title = if title.is_empty() {
            platform.clone()
        } else {
            title
        };
        let thumbnail_url = tasks.iter().find_map(|task| {
            task.thumbnail_url
                .clone()
                .filter(|url| !url.trim().is_empty())
        });
        let thumbnail_cache_key = tasks
            .iter()
            .find(|task| task.thumbnail_url.as_deref() == thumbnail_url.as_deref())
            .and_then(|task| task.thumbnail_cache_key.clone())
            .or_else(|| {
                thumbnail_url
                    .as_deref()
                    .map(crate::core::thumbnails::cache_key_for_url)
            });
        let mut package = Self {
            id: Uuid::new_v4().to_string(),
            source_url,
            platform,
            title,
            dest_dir,
            quality,
            tasks,
            thumbnail_url,
            thumbnail_cache_key,
            created_at: now_unix_secs(),
        };
        let package_title = package.title.clone();
        package.apply_title(&package_title);
        package
    }

    pub fn set_title(&mut self, title: &str) -> Result<(), String> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err("El nombre del paquete no puede estar vacío.".to_string());
        }
        self.title = trimmed.to_string();
        for task in self.tasks.iter_mut() {
            task.group_title = self.title.clone();
        }
        Ok(())
    }

    fn apply_title(&mut self, title: &str) {
        self.title = title.to_string();
        for task in self.tasks.iter_mut() {
            task.group_title = self.title.clone();
        }
    }

    pub fn set_destination(&mut self, new_dest_dir: &str) -> Result<(), String> {
        let trimmed = new_dest_dir.trim();
        if trimmed.is_empty() {
            return Err("Selecciona una carpeta de destino válida.".to_string());
        }
        let old_base = PathBuf::from(&self.dest_dir);
        let new_base = PathBuf::from(trimmed);
        if old_base != new_base {
            for task in self.tasks.iter_mut() {
                if let Some(updated) = rebase_path(&task.dest_path, &old_base, &new_base) {
                    task.dest_path = updated;
                }
                if !task.group_dir.trim().is_empty() {
                    if let Some(updated) = rebase_path(&task.group_dir, &old_base, &new_base) {
                        task.group_dir = updated;
                    }
                }
                if let Some(PostProcess::UgoiraToGif {
                    output_gif_path, ..
                }) = task.post_process.as_mut()
                {
                    if let Some(updated) = rebase_path(output_gif_path, &old_base, &new_base) {
                        *output_gif_path = updated;
                    }
                }
            }
        }
        self.dest_dir = trimmed.to_string();
        Ok(())
    }

    pub fn set_quality(&mut self, quality: &str) -> Result<(), String> {
        let normalized = match quality.trim().to_ascii_lowercase().as_str() {
            "best" => "best",
            "1080" | "1080p" => "1080",
            "720" | "720p" => "720",
            "audio" | "m4a" | "mp3" => "audio",
            _ => {
                return Err(format!(
                    "Calidad no válida: '{quality}'. Usa best, 1080, 720 o audio."
                ))
            }
        };
        if self.quality.is_none() {
            return Ok(());
        }
        self.quality = Some(normalized.to_string());
        let new_ext = extension_for_quality(normalized);
        for task in self.tasks.iter_mut() {
            task.youtube_quality = Some(normalized.to_string());
            if let Some((stem, old_ext)) = task.file_name.rsplit_once('.') {
                if !old_ext.eq_ignore_ascii_case(new_ext) {
                    let new_name = format!("{stem}.{new_ext}");
                    if let Some(parent) = Path::new(&task.dest_path).parent() {
                        task.dest_path = parent.join(&new_name).to_string_lossy().into_owned();
                    }
                    task.file_name = new_name;
                }
            }
        }
        Ok(())
    }

    pub fn remove_task(&mut self, task_id: &str) -> bool {
        self.tasks.retain(|task| task.id != task_id);
        self.tasks.is_empty()
    }
}

/// Persistencia atómica de linkgrabber.json.
pub struct LinkGrabberStore {
    path: PathBuf,
}

impl LinkGrabberStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn load(&self) -> Result<Vec<LinkPackage>, String> {
        match fs::read_to_string(&self.path) {
            Ok(raw) if raw.trim().is_empty() => Ok(Vec::new()),
            Ok(raw) => {
                let data: LinkGrabberFile = serde_json::from_str(&raw).map_err(|error| {
                    format!(
                        "El archivo '{}' no contiene un capturador válido: {error}",
                        self.path.display()
                    )
                })?;
                Ok(data.packages)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(format!(
                "No se pudo leer '{}': {error}",
                self.path.display()
            )),
        }
    }

    pub fn save(&self, packages: &[LinkPackage]) -> Result<(), String> {
        let data = LinkGrabberFile {
            packages: packages.to_vec(),
        };
        let json = serde_json::to_vec_pretty(&data)
            .map_err(|error| format!("No se pudo serializar el capturador: {error}"))?;
        write_atomic(&self.path, &json)
    }
}

/// Gestor en memoria y disco de los paquetes pendientes del Capturador.
pub struct LinkGrabberManager {
    store: LinkGrabberStore,
    packages: Mutex<Vec<LinkPackage>>,
}

impl LinkGrabberManager {
    pub fn empty(store: LinkGrabberStore) -> Self {
        Self {
            store,
            packages: Mutex::new(Vec::new()),
        }
    }

    pub fn load(store: LinkGrabberStore) -> Result<Self, String> {
        let packages = store.load()?;
        Ok(Self {
            store,
            packages: Mutex::new(packages),
        })
    }

    pub async fn snapshot(&self) -> Vec<LinkPackage> {
        self.packages.lock().await.clone()
    }

    pub async fn add_package(&self, package: LinkPackage) -> Result<Vec<LinkPackage>, String> {
        let mut packages = self.packages.lock().await;
        packages.push(package);
        self.store.save(&packages)?;
        Ok(packages.clone())
    }

    pub async fn update_package(
        &self,
        package_id: &str,
        title: Option<&str>,
        dest_dir: Option<&str>,
        quality: Option<&str>,
    ) -> Result<Vec<LinkPackage>, String> {
        let mut packages = self.packages.lock().await;
        let package = packages
            .iter_mut()
            .find(|package| package.id == package_id)
            .ok_or_else(|| "El paquete ya no existe en el Capturador.".to_string())?;
        if let Some(title) = title {
            package.set_title(title)?;
        }
        if let Some(dest_dir) = dest_dir {
            package.set_destination(dest_dir)?;
        }
        if let Some(quality) = quality {
            package.set_quality(quality)?;
        }
        self.store.save(&packages)?;
        Ok(packages.clone())
    }

    pub async fn remove_package(&self, package_id: &str) -> Result<Vec<LinkPackage>, String> {
        let mut packages = self.packages.lock().await;
        packages.retain(|package| package.id != package_id);
        self.store.save(&packages)?;
        Ok(packages.clone())
    }

    pub async fn remove_task(
        &self,
        package_id: &str,
        task_id: &str,
    ) -> Result<Vec<LinkPackage>, String> {
        let mut packages = self.packages.lock().await;
        let mut remove_package = false;
        if let Some(package) = packages.iter_mut().find(|package| package.id == package_id) {
            remove_package = package.remove_task(task_id);
        }
        if remove_package {
            packages.retain(|package| package.id != package_id);
        }
        self.store.save(&packages)?;
        Ok(packages.clone())
    }

    pub async fn clear(&self) -> Result<Vec<LinkPackage>, String> {
        let mut packages = self.packages.lock().await;
        packages.clear();
        self.store.save(&packages)?;
        Ok(packages.clone())
    }

    pub async fn take_package(&self, package_id: &str) -> Result<Option<LinkPackage>, String> {
        let mut packages = self.packages.lock().await;
        let Some(index) = packages.iter().position(|package| package.id == package_id) else {
            return Ok(None);
        };
        let package = packages.remove(index);
        self.store.save(&packages)?;
        Ok(Some(package))
    }

    pub async fn take_all(&self) -> Result<Vec<LinkPackage>, String> {
        let mut packages = self.packages.lock().await;
        let taken = std::mem::take(&mut *packages);
        if !taken.is_empty() {
            self.store.save(&packages)?;
        }
        Ok(taken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::queue::{QueueManager, QueueStore};
    use crate::models::TaskStatus;
    use std::collections::HashMap;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mediaglass-{label}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_task(id: &str, dest: &str, title: &str) -> DownloadTask {
        DownloadTask {
            id: id.to_string(),
            provider: "YouTube".to_string(),
            url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
            title: title.to_string(),
            page: 1,
            page_count: 1,
            file_name: "Video [dQw4w9WgXcQ].mp4".to_string(),
            dest_path: format!("{dest}/YouTube/Video [dQw4w9WgXcQ].mp4"),
            headers: HashMap::new(),
            status: TaskStatus::Queued,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
            attempts: 0,
            courtesy_delay_ms: 250,
            created_at: 0,
            group_id: "youtube-video-dQw4w9WgXcQ".to_string(),
            group_title: title.to_string(),
            group_dir: format!("{dest}/YouTube"),
            post_process: None,
            thumbnail_url: None,
            thumbnail_cache_key: None,
            youtube_quality: Some("best".to_string()),
            youtube_cookies_browser: None,
        }
    }

    #[tokio::test]
    async fn persists_linkgrabber_json_and_reloads_packages() {
        let dir = temp_dir("grabber-persist");
        let store_path = dir.join("linkgrabber.json");
        let manager = LinkGrabberManager::load(LinkGrabberStore::new(&store_path)).unwrap();
        let tasks = vec![sample_task("t1", "C:/Descargas", "Video original")];
        let package = LinkPackage::new(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
            "YouTube".to_string(),
            "Paquete de prueba".to_string(),
            "C:/Descargas".to_string(),
            Some("best".to_string()),
            tasks,
        );
        let stored = manager.add_package(package.clone()).await.unwrap();
        assert_eq!(stored.len(), 1);
        assert!(store_path.is_file());

        let reloaded = LinkGrabberManager::load(LinkGrabberStore::new(&store_path)).unwrap();
        let packages = reloaded.snapshot().await;
        assert_eq!(packages, vec![package]);
        assert_eq!(packages[0].tasks[0].group_title, "Paquete de prueba");
        let raw = fs::read_to_string(&store_path).unwrap();
        assert!(raw.contains("Paquete de prueba"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn edits_package_title_folder_and_quality() {
        let dir = temp_dir("grabber-edit");
        let manager =
            LinkGrabberManager::load(LinkGrabberStore::new(dir.join("linkgrabber.json"))).unwrap();
        let package = LinkPackage::new(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
            "YouTube".to_string(),
            "Original".to_string(),
            "C:/Descargas".to_string(),
            Some("best".to_string()),
            vec![sample_task("t1", "C:/Descargas", "Original")],
        );
        let id = package.id.clone();
        manager.add_package(package).await.unwrap();
        let packages = manager
            .update_package(&id, Some("Nuevo nombre"), Some("D:/Media"), Some("audio"))
            .await
            .unwrap();
        let updated = &packages[0];
        assert_eq!(updated.title, "Nuevo nombre");
        assert_eq!(updated.dest_dir, "D:/Media");
        assert_eq!(updated.quality.as_deref(), Some("audio"));
        assert_eq!(updated.tasks[0].group_title, "Nuevo nombre");
        assert_eq!(updated.tasks[0].youtube_quality.as_deref(), Some("audio"));
        assert!(updated.tasks[0].file_name.ends_with(".m4a"));
        assert!(Path::new(&updated.tasks[0].dest_path).starts_with(Path::new("D:/Media")));
        assert!(updated.tasks[0].dest_path.ends_with(".m4a"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn moves_linkgrabber_packages_to_download_queue() {
        let dir = temp_dir("grabber-move");
        let grabber =
            LinkGrabberManager::load(LinkGrabberStore::new(dir.join("linkgrabber.json"))).unwrap();
        let queue = QueueManager::empty(QueueStore::new(dir.join("queue.json")));
        let package = LinkPackage::new(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
            "YouTube".to_string(),
            "Paquete a iniciar".to_string(),
            "C:/Descargas".to_string(),
            Some("720".to_string()),
            vec![
                sample_task("t1", "C:/Descargas", "Uno"),
                sample_task("t2", "C:/Descargas", "Dos"),
            ],
        );
        let id = package.id.clone();
        grabber.add_package(package).await.unwrap();
        let taken = grabber.take_package(&id).await.unwrap().unwrap();
        assert!(grabber.snapshot().await.is_empty());
        let added = queue.add_tasks(taken.tasks).await.unwrap();
        assert_eq!(added.len(), 2);
        assert_eq!(queue.snapshot().await.len(), 2);
        assert!(queue
            .snapshot()
            .await
            .iter()
            .all(|task| task.group_title == "Paquete a iniciar"));
        let _ = fs::remove_dir_all(&dir);
    }
}
