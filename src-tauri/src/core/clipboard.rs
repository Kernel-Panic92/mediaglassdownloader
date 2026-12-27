//! Monitor de portapapeles: deduplicación de enlaces detectados.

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
