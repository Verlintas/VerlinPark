//! Shared read-only loading for the root binaries.
//!
//! The executor loads only root-owned public keys and a 0600 intent file. The
//! role CLI loads its own 0400 seed by deriving the expected owner from the
//! file metadata; it never accepts a caller-supplied uid.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::canonical::is_lower_hex;
use crate::installer::InstallLocations;
use crate::intent::{Role, SignedIntent, TrustStore, TrustedKey, key_id_for_public_key};
use crate::layout::{FILE_PRIVATE_MODE, RootLayout, validate_existing_file};
use crate::marker::{MarkerError, load_public_key, read_seed};
use crate::runner::RunnerError;

/// Load the four current root-owned 0444 role public keys.
pub fn load_trust_store(
    layout: &RootLayout,
    expected_uid: u32,
) -> Result<TrustStore, RuntimeError> {
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    load_trust_store_at(layout, expected_uid, None, now_unix)
}

/// Load the role keys that are active or inside their explicit grace window.
///
/// A missing history preserves the legacy current-key behavior. A present but
/// invalid history fails closed: the executor must not fall back to a weaker
/// trust store when revocation evidence exists but cannot be verified.
pub fn load_trust_store_at(
    layout: &RootLayout,
    expected_uid: u32,
    expected_install_id: Option<&str>,
    now_unix: i64,
) -> Result<TrustStore, RuntimeError> {
    let history = match crate::key_history::load(layout, expected_uid) {
        Ok(history) => history,
        Err(error) => return Err(RuntimeError::Trust(error.to_string())),
    };
    let Some(history) = history else {
        let mut keys = Vec::with_capacity(4);
        for role in Role::ALL {
            let public = load_public_key(&layout.public_key_file(role), expected_uid)?;
            keys.push(TrustedKey::from_public_key(role, public));
        }
        return TrustStore::new(keys).map_err(|error| RuntimeError::Trust(error.to_string()));
    };
    if let Some(expected) = expected_install_id
        && history.install_id != expected
    {
        return Err(RuntimeError::Trust(
            "key history install id does not match the install record".into(),
        ));
    }
    let mut keys = Vec::with_capacity(8);
    for role in Role::ALL {
        let current = load_public_key(&layout.public_key_file(role), expected_uid)?;
        let current_id = key_id_for_public_key(&current);
        if history.active_role_key_id(role.as_str()) != Some(current_id.as_str()) {
            return Err(RuntimeError::Trust(format!(
                "key history active {} key does not match the installed public key",
                role.as_str()
            )));
        }
        let records = history.role_keys.get(role.as_str()).ok_or_else(|| {
            RuntimeError::Trust(format!("key history is missing {}", role.as_str()))
        })?;
        for record in records {
            if let Some(public) = record.usable_public_key(now_unix) {
                keys.push(TrustedKey::from_public_key(role, public));
            }
        }
    }
    TrustStore::new(keys).map_err(|error| RuntimeError::Trust(error.to_string()))
}

/// Load one 0600 intent from `<root>/intents/<id>.json`.
pub fn load_intent(
    layout: &RootLayout,
    expected_uid: u32,
    intent_id: &str,
) -> Result<SignedIntent, RuntimeError> {
    if !is_lower_hex(intent_id, 32, 64) {
        return Err(RuntimeError::InvalidIntentId);
    }
    let path = layout.intents_dir().join(format!("{intent_id}.json"));
    load_intent_file(&path, expected_uid)
}

pub fn load_intent_file(path: &Path, expected_uid: u32) -> Result<SignedIntent, RuntimeError> {
    validate_existing_file(path, expected_uid, FILE_PRIVATE_MODE)?;
    let bytes = fs::read(path).map_err(|source| RuntimeError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_slice(&bytes).map_err(|error| RuntimeError::IntentJson(error.to_string()))
}

/// Load a role seed. The expected owner is read from metadata, so role daemons
/// run unprivileged and cannot be tricked into accepting someone else's key.
pub fn load_own_role_seed(role: Role, path: &Path) -> Result<[u8; 32], RuntimeError> {
    let metadata = fs::metadata(path).map_err(|source| RuntimeError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let _ = role;
    read_seed(path, metadata.uid(), 0o400).map_err(RuntimeError::Marker)
}

pub fn role_key_path(locations: &InstallLocations, role: Role) -> PathBuf {
    locations
        .role_state_root
        .join(role.as_str())
        .join("intent.seed")
}

pub fn write_private_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), RuntimeError> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let bytes =
        serde_json::to_vec_pretty(value).map_err(|error| RuntimeError::Json(error.to_string()))?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|source| RuntimeError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|source| RuntimeError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(|source| RuntimeError::Io {
            path: path.to_path_buf(),
            source,
        })
}

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error(transparent)]
    Layout(#[from] crate::layout::LayoutError),
    #[error(transparent)]
    Marker(#[from] MarkerError),
    #[error(transparent)]
    Runner(#[from] RunnerError),
    #[error("invalid intent id")]
    InvalidIntentId,
    #[error("trust store: {0}")]
    Trust(String),
    #[error("intent JSON: {0}")]
    IntentJson(String),
    #[error("JSON: {0}")]
    Json(String),
    #[error("I/O failed: {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}
