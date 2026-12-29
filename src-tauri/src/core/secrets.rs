//! Almacén seguro de credenciales para Pixiv y X / Twitter.
//!
//! En Windows los secretos se guardan en el Administrador de Credenciales
//! (Windows Credential Manager) bajo el servicio `com.mediaglass.downloader`.
//! `config.json` nunca escribe los tokens en texto plano.

#[cfg(test)]
use std::collections::HashMap;
use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;

/// Servicio usado en Windows Credential Manager para todas las credenciales.
pub const CREDENTIAL_SERVICE: &str = "com.mediaglass.downloader";
/// Clave de la cookie/token de refresco de Pixiv.
pub const PIXIV_REFRESH_TOKEN_KEY: &str = "pixiv_refresh_token";
/// Clave de la cookie auth_token de X.
pub const X_AUTH_TOKEN_KEY: &str = "x_auth_token";
/// Clave de la cookie ct0 de X.
pub const X_CT0_KEY: &str = "x_ct0";
/// Clave de la lista JSON de contraseñas frecuentes de archivos comprimidos.
pub const ARCHIVE_PASSWORDS_KEY: &str = "archive_passwords";
const MAX_ARCHIVE_PASSWORDS: usize = 100;
const MAX_ARCHIVE_PASSWORD_LEN: usize = 1024;

/// Interfaz mínima de almacenamiento de secretos.
///
/// Producción usa [`WindowsCredentialStore`]; las pruebas unitarias usan
/// [`MemorySecretStore`] para no tocar el Credential Manager real del sistema.
pub trait SecretStore: Send + Sync {
    /// Devuelve el secreto almacenado o `None` si no existe.
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    /// Guarda o reemplaza el secreto indicado.
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    /// Elimina el secreto; si no existe se considera éxito.
    fn delete(&self, key: &str) -> Result<(), String>;
}

fn credential_error(action: &str, key: &str, error: impl std::fmt::Display) -> String {
    format!(
        "No se pudo {action} la credencial '{key}' en el Administrador de Credenciales de Windows: {error}"
    )
}

/// Implementación real basada en el Administrador de Credenciales de Windows.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsCredentialStore;

impl WindowsCredentialStore {
    pub fn new() -> Self {
        Self
    }
}

impl SecretStore for WindowsCredentialStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        let entry = keyring::Entry::new(CREDENTIAL_SERVICE, key)
            .map_err(|error| credential_error("abrir", key, error))?;
        match entry.get_password() {
            Ok(password) => Ok(Some(password)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(credential_error("leer", key, error)),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        if value.is_empty() {
            return self.delete(key);
        }
        let entry = keyring::Entry::new(CREDENTIAL_SERVICE, key)
            .map_err(|error| credential_error("abrir", key, error))?;
        entry
            .set_password(value)
            .map_err(|error| credential_error("guardar", key, error))
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        let entry = keyring::Entry::new(CREDENTIAL_SERVICE, key)
            .map_err(|error| credential_error("abrir", key, error))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(credential_error("eliminar", key, error)),
        }
    }
}

/// Implementación en memoria para pruebas unitarias.
#[cfg(test)]
#[derive(Debug, Default, Clone)]
pub struct MemorySecretStore {
    entries: Arc<Mutex<HashMap<String, String>>>,
}

#[cfg(test)]
impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains_key(key)
    }

    pub fn snapshot(&self) -> HashMap<String, String> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

#[cfg(test)]
impl SecretStore for MemorySecretStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(key)
            .cloned())
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        if value.is_empty() {
            return self.delete(key);
        }
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(key);
        Ok(())
    }
}

/// Crea el almacén de producción.
pub fn default_secret_store() -> Arc<dyn SecretStore> {
    Arc::new(WindowsCredentialStore::new())
}

/// Lee la lista de contraseñas frecuentes desde el vault (nunca desde config.json).
pub fn load_archive_passwords(store: &dyn SecretStore) -> Result<Vec<String>, String> {
    let Some(raw) = store.get(ARCHIVE_PASSWORDS_KEY)? else {
        return Ok(Vec::new());
    };
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let parsed: Vec<String> = serde_json::from_str(&raw).map_err(|error| {
        format!(
            "No se pudo leer la lista de contraseñas de archivos desde el almacén seguro: {error}"
        )
    })?;
    Ok(parsed
        .into_iter()
        .filter(|password| !password.is_empty())
        .collect())
}

/// Guarda o reemplaza la lista de contraseñas frecuentes serializada como JSON en el vault.
pub fn save_archive_passwords(
    store: &dyn SecretStore,
    passwords: &[String],
) -> Result<usize, String> {
    let mut cleaned: Vec<String> = Vec::new();
    for password in passwords {
        if password.is_empty() {
            continue;
        }
        if password.chars().count() > MAX_ARCHIVE_PASSWORD_LEN {
            return Err("Una contraseña de archivo supera el largo máximo permitido.".to_string());
        }
        if !cleaned.iter().any(|existing| existing == password) {
            cleaned.push(password.clone());
        }
    }
    if cleaned.len() > MAX_ARCHIVE_PASSWORDS {
        return Err(format!(
            "Solo se pueden guardar hasta {MAX_ARCHIVE_PASSWORDS} contraseñas frecuentes."
        ));
    }
    if cleaned.is_empty() {
        clear_archive_passwords(store)?;
        return Ok(0);
    }
    let json = serde_json::to_string(&cleaned)
        .map_err(|error| format!("No se pudo serializar la lista de contraseñas: {error}"))?;
    store.set(ARCHIVE_PASSWORDS_KEY, &json)?;
    Ok(cleaned.len())
}

/// Elimina del vault todas las contraseñas frecuentes de archivos comprimidos.
pub fn clear_archive_passwords(store: &dyn SecretStore) -> Result<(), String> {
    store.delete(ARCHIVE_PASSWORDS_KEY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_roundtrip_update_and_delete() {
        let store = MemorySecretStore::new();
        assert_eq!(store.get(PIXIV_REFRESH_TOKEN_KEY).unwrap(), None);
        assert!(!store.contains_key(PIXIV_REFRESH_TOKEN_KEY));

        store.set(PIXIV_REFRESH_TOKEN_KEY, "token-inicial").unwrap();
        assert_eq!(
            store.get(PIXIV_REFRESH_TOKEN_KEY).unwrap().as_deref(),
            Some("token-inicial")
        );
        assert!(store.contains_key(PIXIV_REFRESH_TOKEN_KEY));
        assert_eq!(store.snapshot().len(), 1);

        store.set(PIXIV_REFRESH_TOKEN_KEY, "token-rotado").unwrap();
        assert_eq!(
            store.get(PIXIV_REFRESH_TOKEN_KEY).unwrap().as_deref(),
            Some("token-rotado")
        );

        store.delete(PIXIV_REFRESH_TOKEN_KEY).unwrap();
        assert_eq!(store.get(PIXIV_REFRESH_TOKEN_KEY).unwrap(), None);
        // Borrar una clave inexistente no es un error.
        store.delete(PIXIV_REFRESH_TOKEN_KEY).unwrap();

        // Un valor vacío equivale a borrar.
        store.set(X_AUTH_TOKEN_KEY, "auth").unwrap();
        store.set(X_AUTH_TOKEN_KEY, "").unwrap();
        assert!(!store.contains_key(X_AUTH_TOKEN_KEY));
    }

    #[test]
    fn credential_service_and_keys_are_stable() {
        assert_eq!(CREDENTIAL_SERVICE, "com.mediaglass.downloader");
        assert_eq!(PIXIV_REFRESH_TOKEN_KEY, "pixiv_refresh_token");
        assert_eq!(X_AUTH_TOKEN_KEY, "x_auth_token");
        assert_eq!(X_CT0_KEY, "x_ct0");
        assert_eq!(ARCHIVE_PASSWORDS_KEY, "archive_passwords");
    }

    #[test]
    fn archive_passwords_are_stored_as_json_and_cleared() {
        let store = MemorySecretStore::new();
        assert!(load_archive_passwords(&store).unwrap().is_empty());
        let saved = save_archive_passwords(
            &store,
            &[
                "clave-1".to_string(),
                "clave-2".to_string(),
                "clave-1".to_string(),
                "".to_string(),
            ],
        )
        .unwrap();
        assert_eq!(saved, 2);
        let raw = store.snapshot();
        let json = raw.get(ARCHIVE_PASSWORDS_KEY).unwrap();
        assert!(json.starts_with('['));
        assert!(json.contains("clave-1"));
        assert_eq!(
            load_archive_passwords(&store).unwrap(),
            vec!["clave-1".to_string(), "clave-2".to_string()]
        );
        assert_eq!(save_archive_passwords(&store, &[]).unwrap(), 0);
        assert!(!store.contains_key(ARCHIVE_PASSWORDS_KEY));
        save_archive_passwords(&store, &["otra".to_string()]).unwrap();
        clear_archive_passwords(&store).unwrap();
        assert!(!store.contains_key(ARCHIVE_PASSWORDS_KEY));
    }
}
