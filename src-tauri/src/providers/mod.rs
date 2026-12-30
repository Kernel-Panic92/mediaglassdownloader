//! Arquitectura modular basada en proveedores.
//!
//! Cada plataforma implementa [PlatformProvider] y se registra en
//! [ProviderRegistry]. El registro enruta una URL al primer proveedor cuyo
//! can_handle devuelva true.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tauri::AppHandle;

use crate::models::{DownloadTask, PostProcess, XSession};
use crate::providers::direct::{
    build_direct_tasks, parse_direct_url, probe_direct_download, DirectHttpProvider,
};
use crate::providers::hosters::{
    BunkrProvider, BuzzheavierProvider, DropboxProvider, FuckingFastProvider, GDriveProvider,
    GofileProvider, KrakenfilesProvider, MediaFireProvider, PixeldrainProvider, QiwiProvider,
};
use crate::providers::mega::MegaProvider;
use crate::providers::pixiv::PixivProvider;
use crate::providers::x::XProvider;
use crate::providers::ytdlp::YtDlpProvider;

pub mod direct;
pub mod hosters;
pub mod mega;
pub mod pixiv;
pub mod x;
pub mod ytdlp;

/// Nombre de la carpeta raíz de cada plataforma cuando organize_by_platform está activo.
pub fn platform_folder_name(provider: &str) -> Option<&'static str> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "pixiv" => Some("Pixiv"),
        "x" | "twitter" => Some("X"),
        "mediafire" => Some("MediaFire"),
        "pixeldrain" => Some("Pixeldrain"),
        "gofile" => Some("Gofile"),
        "google drive" | "googledrive" | "gdrive" => Some("Google Drive"),
        "dropbox" => Some("Dropbox"),
        "buzzheavier" => Some("Buzzheavier"),
        "fuckingfast" => Some("FuckingFast"),
        "bunkr" => Some("Bunkr"),
        "krakenfiles" => Some("Krakenfiles"),
        "qiwi" => Some("Qiwi"),
        "mega" => Some("MEGA"),
        "directo" | "direct" => Some("Directo"),
        other => crate::providers::ytdlp::canonical_platform(other),
    }
}

fn relocate_platform_path(
    path: &str,
    base: &Path,
    platform: &str,
    organize: bool,
) -> Option<String> {
    let original = PathBuf::from(path);
    let relative = original.strip_prefix(base).ok()?;
    let components: Vec<_> = relative.components().collect();
    let first = components
        .first()
        .map(|component| component.as_os_str().to_string_lossy().to_string());
    let has_platform = first
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case(platform));

    let updated = if organize {
        if has_platform {
            original
        } else {
            base.join(platform).join(relative)
        }
    } else if has_platform {
        let mut stripped = PathBuf::new();
        for component in components.iter().skip(1) {
            stripped.push(component.as_os_str());
        }
        base.join(stripped)
    } else {
        original
    };
    Some(updated.to_string_lossy().into_owned())
}

/// Aplica la regla de organización por plataforma a las tareas resueltas.
///
/// - organize = true: garantiza dest_dir/<Plataforma>/resto...
/// - organize = false: quita la carpeta de plataforma si el proveedor ya la añadió.
pub fn organize_tasks_by_platform(tasks: &mut [DownloadTask], dest_dir: &str, organize: bool) {
    let base = Path::new(dest_dir.trim());
    for task in tasks.iter_mut() {
        let Some(platform) = platform_folder_name(&task.provider) else {
            continue;
        };
        if let Some(updated) = relocate_platform_path(&task.dest_path, base, platform, organize) {
            task.dest_path = updated;
        }
        if !task.group_dir.trim().is_empty() {
            if let Some(updated) = relocate_platform_path(&task.group_dir, base, platform, organize)
            {
                task.group_dir = updated;
            }
        }
        if let Some(PostProcess::UgoiraToGif {
            output_gif_path, ..
        }) = task.post_process.as_mut()
        {
            if let Some(updated) = relocate_platform_path(output_gif_path, base, platform, organize)
            {
                *output_gif_path = updated;
            }
        }
    }
}

/// Contexto opcional para proveedores que necesitan la app (yt-dlp, ajustes UI).
#[derive(Clone)]
pub struct ResolveContext {
    pub app: AppHandle,
    pub youtube_quality: Option<String>,
    pub youtube_cookies_browser: Option<String>,
    pub audio_format: Option<String>,
    pub audio_quality: Option<String>,
    pub embed_metadata: bool,
    pub embed_thumbnail: bool,
    /// Trabajo de resolución activo para emitir progreso en vivo.
    pub resolve_job_id: Option<String>,
    pub resolve_target_view: Option<crate::core::resolve_progress::ResolveTargetView>,
    pub resolve_message: Option<String>,
    /// Señal cooperativa de cancelación del trabajo activo.
    pub cancel_flag: Option<Arc<AtomicBool>>,
}

impl ResolveContext {
    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    /// Espera el intervalo indicado o aborta antes si se solicitó cancelar.
    /// Devuelve false cuando la cancelación fue solicitada.
    pub async fn wait_or_cancel(&self, duration: Duration) -> bool {
        let Some(flag) = self.cancel_flag.as_ref() else {
            tokio::time::sleep(duration).await;
            return true;
        };
        let deadline = tokio::time::Instant::now() + duration;
        loop {
            if flag.load(Ordering::Relaxed) {
                return false;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return true;
            }
            let step = (deadline - now).min(Duration::from_millis(100));
            tokio::time::sleep(step).await;
        }
    }
    /// Emite una actualización de progreso del trabajo de resolución activo.
    pub fn report_progress(&self, message: Option<&str>, items_found: Option<usize>) {
        let (Some(job_id), Some(target_view)) =
            (self.resolve_job_id.as_deref(), self.resolve_target_view)
        else {
            return;
        };
        let label = message.or(self.resolve_message.as_deref()).unwrap_or("URL");
        crate::core::resolve_progress::emit_resolve_progress(
            &self.app,
            job_id,
            crate::core::resolve_progress::ResolvePhase::Progress,
            target_view,
            label,
            items_found,
        );
    }
}

/// Contrato común para todos los proveedores de contenido.
#[async_trait]
pub trait PlatformProvider: Send + Sync {
    /// Nombre visible de la plataforma (por ejemplo, "Pixiv").
    fn name(&self) -> &'static str;

    /// Nombre de la plataforma concreta para una URL (útil en proveedores multi-sitio).
    fn platform_name_for(&self, _url: &str) -> &'static str {
        self.name()
    }

    /// Indica si el proveedor sabe interpretar la URL recibida.
    fn can_handle(&self, url: &str) -> bool;

    /// Resuelve una URL en una o más tareas de descarga listas para la cola.
    ///
    /// auth_token transporta el refresh_token del proveedor cuando aplica.
    async fn resolve_tasks(
        &self,
        url: &str,
        dest_dir: &str,
        auth_token: Option<&str>,
    ) -> Result<Vec<DownloadTask>, String>;

    /// Variante que además recibe la sesión opcional de X. Los proveedores que
    /// no la usan delegan en resolve_tasks por defecto.
    async fn resolve_tasks_with_session(
        &self,
        url: &str,
        dest_dir: &str,
        auth_token: Option<&str>,
        _x_session: Option<&XSession>,
    ) -> Result<Vec<DownloadTask>, String> {
        self.resolve_tasks(url, dest_dir, auth_token).await
    }

    /// Variante que recibe la app y opciones de la interfaz (p. ej. calidad de YouTube).
    async fn resolve_tasks_with_context(
        &self,
        url: &str,
        dest_dir: &str,
        auth_token: Option<&str>,
        x_session: Option<&XSession>,
        _context: &ResolveContext,
    ) -> Result<Vec<DownloadTask>, String> {
        self.resolve_tasks_with_session(url, dest_dir, auth_token, x_session)
            .await
    }
}

/// Registro ordenado de proveedores con enrutamiento por URL.
pub struct ProviderRegistry {
    providers: Vec<Box<dyn PlatformProvider>>,
}

impl ProviderRegistry {
    /// Crea un registro vacío.
    pub fn new() -> Self {
        Self {
            providers: Vec::new(),
        }
    }

    /// Crea el registro con los proveedores soportados por MediaGlass.
    pub fn with_defaults() -> Self {
        let mut registry = Self::new();
        registry.register(Box::new(PixivProvider::new()));
        registry.register(Box::new(XProvider::new()));
        // Servidores de descarga específicos antes de Directo y del respaldo yt-dlp.
        registry.register(Box::new(MediaFireProvider::new()));
        registry.register(Box::new(PixeldrainProvider::new()));
        registry.register(Box::new(GofileProvider::new()));
        registry.register(Box::new(GDriveProvider::new()));
        registry.register(Box::new(DropboxProvider::new()));
        registry.register(Box::new(BuzzheavierProvider::new()));
        registry.register(Box::new(FuckingFastProvider::new()));
        registry.register(Box::new(BunkrProvider::new()));
        registry.register(Box::new(KrakenfilesProvider::new()));
        registry.register(Box::new(QiwiProvider::new()));
        registry.register(Box::new(MegaProvider::new()));
        // Los archivos directos tienen prioridad sobre el respaldo genérico de yt-dlp.
        registry.register(Box::new(DirectHttpProvider::new()));
        // yt-dlp reconoce sitios conocidos y, como respaldo, cualquier URL HTTP(S).
        registry.register(Box::new(YtDlpProvider::new()));
        registry
    }

    /// Agrega un proveedor al final de la cadena de enrutamiento.
    pub fn register(&mut self, provider: Box<dyn PlatformProvider>) -> &mut Self {
        self.providers.push(provider);
        self
    }

    /// Devuelve el primer proveedor capaz de manejar la URL.
    pub fn provider_for(&self, url: &str) -> Option<&dyn PlatformProvider> {
        self.providers
            .iter()
            .find(|provider| provider.can_handle(url))
            .map(|provider| &**provider)
    }

    /// Proveedores dedicados (Pixiv, X, hosters) sin los respaldos genéricos.
    fn dedicated_provider_for(&self, url: &str) -> Option<&dyn PlatformProvider> {
        self.providers
            .iter()
            .find(|provider| {
                let name = provider.name();
                name != "Directo" && name != "yt-dlp" && provider.can_handle(url)
            })
            .map(|provider| &**provider)
    }

    fn ytdlp_provider(&self) -> Option<&dyn PlatformProvider> {
        self.providers
            .iter()
            .find(|provider| provider.name() == "yt-dlp")
            .map(|provider| &**provider)
    }

    /// Indica si una URL debe capturarse automáticamente desde el portapapeles.
    /// Solo acepta providers conocidos, plataformas multimedia soportadas o
    /// archivos directos con extensión reconocida; las páginas SPA y hosts
    /// genéricos se ignoran silenciosamente.
    pub fn is_clipboard_capture_url(&self, url: &str) -> bool {
        let trimmed = url.trim();
        if trimmed.is_empty() || trimmed.split_whitespace().count() != 1 {
            return false;
        }
        if self.dedicated_provider_for(trimmed).is_some() {
            return true;
        }
        if ytdlp::is_known_ytdlp_media_url(trimmed) {
            return true;
        }
        parse_direct_url(trimmed).is_some()
    }

    /// Enrutamiento inteligente: dedicados -> yt-dlp conocido -> directo por
    /// extensión o sondeo HEAD seguro -> respaldo controlado de yt-dlp.
    async fn resolve_routed(
        &self,
        url: &str,
        dest_dir: &str,
        auth_token: Option<&str>,
        x_session: Option<&XSession>,
        context: Option<&ResolveContext>,
    ) -> Result<Vec<DownloadTask>, String> {
        if let Some(provider) = self.dedicated_provider_for(url) {
            let result = match context {
                Some(context) => {
                    provider
                        .resolve_tasks_with_context(url, dest_dir, auth_token, x_session, context)
                        .await
                }
                None => {
                    provider
                        .resolve_tasks_with_session(url, dest_dir, auth_token, x_session)
                        .await
                }
            };
            if result.is_err()
                && provider.name() == "X"
                && matches!(
                    crate::providers::x::parse_x_url(url),
                    Some(crate::providers::x::XTarget::Status(_))
                )
            {
                if let Some(ytdlp) = self.ytdlp_provider() {
                    if ytdlp.can_handle(url) {
                        let fallback_result = match context {
                            Some(context) => {
                                ytdlp
                                    .resolve_tasks_with_context(
                                        url, dest_dir, auth_token, x_session, context,
                                    )
                                    .await
                            }
                            None => {
                                ytdlp
                                    .resolve_tasks_with_session(
                                        url, dest_dir, auth_token, x_session,
                                    )
                                    .await
                            }
                        };
                        if fallback_result.is_ok() {
                            return fallback_result;
                        }
                    }
                }
            }
            return result;
        }

        if ytdlp::is_known_ytdlp_media_url(url) {
            if let Some(provider) = self.ytdlp_provider() {
                return match context {
                    Some(context) => {
                        provider
                            .resolve_tasks_with_context(
                                url, dest_dir, auth_token, x_session, context,
                            )
                            .await
                    }
                    None => {
                        provider
                            .resolve_tasks_with_session(url, dest_dir, auth_token, x_session)
                            .await
                    }
                };
            }
        }

        if let Some(target) = parse_direct_url(url) {
            return match probe_direct_download(url).await {
                Err(error) => Err(error),
                Ok(Some(probed)) => build_direct_tasks(&probed, dest_dir),
                Ok(None) => build_direct_tasks(&target, dest_dir),
            };
        }

        if let Ok(Some(target)) = probe_direct_download(url).await {
            return build_direct_tasks(&target, dest_dir);
        }

        if let Some(provider) = self.ytdlp_provider() {
            if provider.can_handle(url) {
                return match context {
                    Some(context) => {
                        provider
                            .resolve_tasks_with_context(
                                url, dest_dir, auth_token, x_session, context,
                            )
                            .await
                    }
                    None => {
                        provider
                            .resolve_tasks_with_session(url, dest_dir, auth_token, x_session)
                            .await
                    }
                };
            }
        }

        Err("URL no soportada. Se admiten enlaces de Pixiv, X/Twitter, YouTube y archivos directos HTTP/HTTPS."
            .to_string())
    }

    /// Devuelve el nombre de la plataforma detectada para mostrar el badge.
    pub fn detect(&self, url: &str) -> Option<&'static str> {
        self.provider_for(url)
            .map(|provider| provider.platform_name_for(url))
    }

    /// Resuelve la URL delegando en el primer proveedor compatible.
    #[cfg(test)]
    pub async fn resolve(
        &self,
        url: &str,
        dest_dir: &str,
        auth_token: Option<&str>,
    ) -> Result<Vec<DownloadTask>, String> {
        self.resolve_with_session(url, dest_dir, auth_token, None)
            .await
    }

    /// Resuelve la URL pasando además la sesión de X cuando el proveedor la necesite.
    #[cfg(test)]
    pub async fn resolve_with_session(
        &self,
        url: &str,
        dest_dir: &str,
        auth_token: Option<&str>,
        x_session: Option<&XSession>,
    ) -> Result<Vec<DownloadTask>, String> {
        self.resolve_routed(url, dest_dir, auth_token, x_session, None)
            .await
    }

    /// Resuelve con contexto de aplicación y opciones de la interfaz.
    pub async fn resolve_with_context(
        &self,
        url: &str,
        dest_dir: &str,
        auth_token: Option<&str>,
        x_session: Option<&XSession>,
        context: &ResolveContext,
    ) -> Result<Vec<DownloadTask>, String> {
        self.resolve_routed(url, dest_dir, auth_token, x_session, Some(context))
            .await
    }
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::with_defaults()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_detects_pixiv_urls_and_rejects_others() {
        let registry = ProviderRegistry::with_defaults();

        assert_eq!(
            registry.detect("https://www.pixiv.net/artworks/123456"),
            Some("Pixiv")
        );
        assert_eq!(
            registry.detect("https://www.pixiv.net/en/users/42/illustrations"),
            Some("Pixiv")
        );
        // yt-dlp actúa como respaldo genérico para cualquier URL HTTP(S).
        assert_eq!(
            registry.detect("https://example.com/artworks/123"),
            Some("yt-dlp")
        );
        assert_eq!(
            registry.detect("https://www.pixiv.net.evil.example/artworks/123"),
            Some("yt-dlp")
        );

        assert_eq!(
            registry.detect("https://x.com/usuario/status/1234567890"),
            Some("X")
        );
        assert_eq!(
            registry.detect("https://twitter.com/i/web/status/987654321"),
            Some("X")
        );
        // Los perfiles de X también se detectan; las rutas reservadas no.
        assert_eq!(registry.detect("https://x.com/usuario"), Some("X"));
        assert_eq!(registry.detect("https://x.com/home"), Some("yt-dlp"));

        assert_eq!(
            registry.detect("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            Some("YouTube")
        );
        assert_eq!(
            registry.detect("https://youtu.be/dQw4w9WgXcQ"),
            Some("YouTube")
        );
        assert_eq!(
            registry.detect("https://www.tiktok.com/@usuario/video/7312345678901234567"),
            Some("TikTok")
        );
        assert_eq!(
            registry.detect("https://www.instagram.com/reel/abcDEF12345/"),
            Some("Instagram")
        );
        assert_eq!(
            registry.detect("https://www.reddit.com/r/rust/comments/abc123/titulo/"),
            Some("Reddit")
        );
        assert_eq!(
            registry.detect("https://www.twitch.tv/videos/123456789"),
            Some("Twitch")
        );
        assert_eq!(
            registry.detect("https://soundcloud.com/artista/tema"),
            Some("SoundCloud")
        );
        assert_eq!(
            registry.detect("https://www.mediafire.com/file/abc123/archivo.zip/file"),
            Some("MediaFire")
        );
        assert_eq!(
            registry.detect("https://pixeldrain.com/u/Abc123"),
            Some("Pixeldrain")
        );
        assert_eq!(
            registry.detect("https://gofile.io/d/AbC123"),
            Some("Gofile")
        );
        assert_eq!(
            registry.detect("https://drive.google.com/file/d/1AbC_dEf-123/view"),
            Some("Google Drive")
        );
        assert_eq!(
            registry.detect("https://www.dropbox.com/s/abc123/archivo.zip?dl=0"),
            Some("Dropbox")
        );
        assert_eq!(
            registry.detect("https://example.com/archivos/paquete.zip"),
            Some("Directo")
        );
        assert_eq!(
            registry.detect("https://example.com/pagina.html"),
            Some("yt-dlp")
        );
    }

    fn organization_test_task(provider: &str, dest_path: &str, group_dir: &str) -> DownloadTask {
        DownloadTask {
            id: uuid::Uuid::new_v4().to_string(),
            provider: provider.to_string(),
            url: "https://example.test/recurso".to_string(),
            title: "Prueba".to_string(),
            page: 1,
            page_count: 1,
            file_name: Path::new(dest_path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "archivo.bin".to_string()),
            dest_path: dest_path.to_string(),
            headers: std::collections::HashMap::new(),
            status: crate::models::TaskStatus::Queued,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
            attempts: 0,
            courtesy_delay_ms: 0,
            created_at: 0,
            group_id: "grupo".to_string(),
            group_title: "Grupo".to_string(),
            group_dir: group_dir.to_string(),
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
    fn organizes_tasks_by_platform_folder_and_can_disable_it() {
        let base = "C:/Descargas";
        let mut tasks = vec![
            organization_test_task(
                "Pixiv",
                "C:/Descargas/Artista/a.jpg",
                "C:/Descargas/Artista",
            ),
            organization_test_task("X", "C:/Descargas/X/user/x.jpg", "C:/Descargas/X/user"),
            organization_test_task(
                "YouTube",
                "C:/Descargas/YouTube/Lista/v.mp4",
                "C:/Descargas/YouTube/Lista",
            ),
            organization_test_task("Directo", "C:/Descargas/archivo.zip", "C:/Descargas"),
            organization_test_task("MediaFire", "C:/Descargas/mf.zip", "C:/Descargas"),
            organization_test_task("Google Drive", "C:/Descargas/gd.pdf", "C:/Descargas"),
        ];
        tasks[0].post_process = Some(PostProcess::UgoiraToGif {
            frames: Vec::new(),
            output_gif_path: "C:/Descargas/Artista/anim.gif".to_string(),
        });

        let path_is = |value: &str, expected: &str| Path::new(value) == Path::new(expected);
        organize_tasks_by_platform(&mut tasks, base, true);
        assert!(path_is(
            &tasks[0].dest_path,
            "C:/Descargas/Pixiv/Artista/a.jpg"
        ));
        assert!(path_is(&tasks[0].group_dir, "C:/Descargas/Pixiv/Artista"));
        assert!(matches!(
            &tasks[0].post_process,
            Some(PostProcess::UgoiraToGif { output_gif_path, .. })
                if path_is(output_gif_path, "C:/Descargas/Pixiv/Artista/anim.gif")
        ));
        assert!(path_is(&tasks[1].dest_path, "C:/Descargas/X/user/x.jpg"));
        assert!(path_is(
            &tasks[2].dest_path,
            "C:/Descargas/YouTube/Lista/v.mp4"
        ));
        assert!(path_is(
            &tasks[3].dest_path,
            "C:/Descargas/Directo/archivo.zip"
        ));
        assert!(path_is(&tasks[3].group_dir, "C:/Descargas/Directo"));
        assert!(path_is(
            &tasks[4].dest_path,
            "C:/Descargas/MediaFire/mf.zip"
        ));
        assert!(path_is(
            &tasks[5].dest_path,
            "C:/Descargas/Google Drive/gd.pdf"
        ));

        organize_tasks_by_platform(&mut tasks, base, false);
        assert!(path_is(&tasks[0].dest_path, "C:/Descargas/Artista/a.jpg"));
        assert!(path_is(&tasks[0].group_dir, "C:/Descargas/Artista"));
        assert!(matches!(
            &tasks[0].post_process,
            Some(PostProcess::UgoiraToGif { output_gif_path, .. })
                if path_is(output_gif_path, "C:/Descargas/Artista/anim.gif")
        ));
        assert!(path_is(&tasks[1].dest_path, "C:/Descargas/user/x.jpg"));
        assert!(path_is(&tasks[2].dest_path, "C:/Descargas/Lista/v.mp4"));
        assert!(path_is(&tasks[3].dest_path, "C:/Descargas/archivo.zip"));
        assert!(path_is(&tasks[3].group_dir, "C:/Descargas"));
        assert!(path_is(&tasks[4].dest_path, "C:/Descargas/mf.zip"));
        assert!(path_is(&tasks[5].dest_path, "C:/Descargas/gd.pdf"));
    }

    #[tokio::test]
    async fn registry_rejects_unsupported_urls() {
        let registry = ProviderRegistry::with_defaults();
        let error = registry
            .resolve("ftp://example.com/archivo.zip", "C:\\Descargas", None)
            .await
            .unwrap_err();
        assert!(error.contains("no soportada"));
    }
}
