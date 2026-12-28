//! Monitor de portapapeles: deduplicación de enlaces detectados.

/// Filtro estricto para el monitor: exige una única URL HTTP(S) y delega en
/// el predicado de soporte (providers conocidos o archivos directos reales).
pub fn is_supported_clipboard_link<F>(text: &str, is_supported: F) -> bool
where
    F: Fn(&str) -> bool,
{
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.split_whitespace().count() != 1 {
        return false;
    }
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return false;
    }
    is_supported(trimmed)
}

/// Mantiene el último texto observado y el último enlace compatible procesado
/// para no repetir notificaciones del mismo enlace copiado.
#[derive(Debug, Default)]
pub struct ClipboardUrlDeduper {
    last_text: Option<String>,
    last_processed_url: Option<String>,
}

impl ClipboardUrlDeduper {
    pub fn new() -> Self {
        Self::default()
    }

    /// Observa el texto actual del portapapeles. Devuelve el enlace cuando es
    /// nuevo, compatible y distinto del último enlace procesado.
    pub fn observe<F>(&mut self, text: &str, is_supported: F) -> Option<String>
    where
        F: Fn(&str) -> bool,
    {
        let cleaned = text.trim();
        if self.last_text.as_deref() == Some(cleaned) {
            return None;
        }
        self.last_text = Some(cleaned.to_string());
        if cleaned.is_empty() || !is_supported(cleaned) {
            return None;
        }
        if self.last_processed_url.as_deref() == Some(cleaned) {
            return None;
        }
        self.last_processed_url = Some(cleaned.to_string());
        Some(cleaned.to_string())
    }

    #[cfg(test)]
    pub fn reset(&mut self) {
        self.last_text = None;
        self.last_processed_url = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_new_supported_urls_and_deduplicates_same_link() {
        let mut deduper = ClipboardUrlDeduper::new();
        let supported = |text: &str| text.starts_with("https://x.com/");
        let url = "https://x.com/usuario/status/123456";

        assert_eq!(deduper.observe(url, supported).as_deref(), Some(url));
        // Mismo texto en sondeos consecutivos: no repite.
        assert_eq!(deduper.observe(url, supported), None);
        // Mismo enlace con espacios: tampoco repite.
        assert_eq!(deduper.observe(&format!("  {url}  "), supported), None);

        // Texto no compatible no borra el último enlace procesado.
        assert_eq!(deduper.observe("texto cualquiera", supported), None);
        assert_eq!(deduper.observe(url, supported), None);

        // Un enlace distinto sí se notifica.
        let other = "https://x.com/otro/status/987654";
        assert_eq!(deduper.observe(other, supported).as_deref(), Some(other));

        // Al volver al primero tras procesar otro, vuelve a detectarse.
        assert_eq!(deduper.observe(url, supported).as_deref(), Some(url));
    }

    #[test]
    fn test_clipboard_monitor_ignores_unsupported_spa_urls() {
        use crate::providers::ProviderRegistry;

        let registry = ProviderRegistry::with_defaults();
        let is_supported = |candidate: &str| registry.is_clipboard_capture_url(candidate);
        let mut deduper = ClipboardUrlDeduper::new();

        for url in [
            "https://www.icloud.com/iclouddrive/0abcShareFolder",
            "https://www.icloud.com/photos/#/share/abc",
            "https://example.com/pagina",
            "https://example.com/app/dashboard",
            "https://notion.so/workspace/page",
            "https://drive.google.com/drive/folders/abc",
        ] {
            assert_eq!(
                deduper.observe(url, is_supported),
                None,
                "debe ignorar {url}"
            );
            assert!(!is_supported_clipboard_link(url, is_supported));
        }

        let x_url = "https://x.com/usuario/status/123456";
        assert_eq!(deduper.observe(x_url, is_supported).as_deref(), Some(x_url));
        assert!(is_supported_clipboard_link(
            "https://example.com/archivo.zip",
            is_supported
        ));
        assert!(is_supported_clipboard_link(
            "https://youtu.be/dQw4w9WgXcQ",
            is_supported
        ));
        assert!(!is_supported_clipboard_link(
            "https://example.com/pagina https://example.com/archivo.zip",
            is_supported
        ));
    }

    #[test]
    fn ignores_empty_and_unsupported_text_and_can_reset() {
        let mut deduper = ClipboardUrlDeduper::new();
        let supported = |text: &str| text.ends_with(".zip");
        assert_eq!(deduper.observe("", supported), None);
        assert_eq!(
            deduper.observe("https://example.com/pagina", supported),
            None
        );
        assert_eq!(
            deduper
                .observe("https://example.com/archivo.zip", supported)
                .as_deref(),
            Some("https://example.com/archivo.zip")
        );
        deduper.reset();
        assert_eq!(
            deduper
                .observe("https://example.com/archivo.zip", supported)
                .as_deref(),
            Some("https://example.com/archivo.zip")
        );
    }
}
