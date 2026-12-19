//! Ed25519 signing for the public Advanced marker and the scoped action
//! attestation.
//!
//! The marker is the shared `vp-protocol` `CustosAdvancedMarker`; only the root
//! executor writes `public/advanced.json`, and only after SELFTEST-01 succeeds.
//! The signature covers canonical JSON with the `signature` field removed and
//! uses an explicit domain separator. The same install key signs short-lived
//! RPR-01 action attestations. The public key lives in the root-owned
//! `keys/install.pub`; the private seed never leaves `keys/install.seed` (0400).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use thiserror::Error;
use vp_protocol::custos::CustosAdvancedMarker;

use crate::canonical::sha256_hex;
use crate::intent::{Role, key_id_for_public_key};
use crate::layout::{
    DIR_ROOT_MODE, FILE_MARKER_MODE, FILE_PUBLIC_KEY_MODE, LayoutError, RootLayout,
    validate_existing_dir, validate_existing_file,
};

/// Domain separator for marker signatures, shared with the daemon verifier.
pub const MARKER_DOMAIN: &[u8] = vp_protocol::custos::ADVANCED_MARKER_SIGNATURE_DOMAIN;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
/// Public marker schema from the shared protocol crate.
pub const MARKER_SCHEMA: &str = vp_protocol::custos::ADVANCED_MARKER_SCHEMA;
/// Build hash carried in the marker.
pub fn build_hash() -> String {
    sha256_hex(format!("vp-custos-root/{}", env!("CARGO_PKG_VERSION")).as_bytes())
}
/// Charter hash placeholder until a signed charter ships.
pub fn charter_hash() -> String {
    sha256_hex(b"CUSTOS_ADVANCED_CHARTER_V0")
}
/// Stable target commitment for the SELFTEST-01 action.
pub fn selftest_target_hash(install_id: &str, epoch: u64, root_key_id: &str) -> String {
    sha256_hex(format!("SELFTEST-01\0{install_id}\0{epoch}\0{root_key_id}").as_bytes())
}

/// Ed25519 key used only for the public Advanced marker.
pub struct MarkerKey {
    key_id: String,
    pair: Ed25519KeyPair,
}

impl MarkerKey {
    pub fn generate() -> Result<Self, MarkerError> {
        let seed = generate_seed()?;
        Self::from_seed(seed)
    }

    pub fn from_seed(seed: [u8; 32]) -> Result<Self, MarkerError> {
        let pair =
            Ed25519KeyPair::from_seed_unchecked(&seed).map_err(|_| MarkerError::InvalidKey)?;
        let public_key = public_key_bytes(&pair);
        Ok(Self {
            key_id: key_id_for_public_key(&public_key),
            pair,
        })
    }

    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    pub fn public_key_bytes(&self) -> [u8; 32] {
        public_key_bytes(&self.pair)
    }

    /// Set `root_key_id` and `signature` on a marker.
    pub fn sign_marker(&self, marker: &mut CustosAdvancedMarker) -> Result<(), MarkerError> {
        marker.root_key_id = self.key_id.clone();
        marker.signature = None;
        let message = marker_message(marker)?;
        marker.signature = Some(self.sign_bytes(&message));
        Ok(())
    }

    /// Sign arbitrary domain-separated bytes with the install key. Used by the
    /// scoped action bridge; the caller owns canonicalization and domain
    /// separation.
    pub fn sign_bytes(&self, message: &[u8]) -> String {
        BASE64.encode(self.pair.sign(message).as_ref())
    }
}

/// Generate a 32-byte Ed25519 seed.
pub fn generate_seed() -> Result<[u8; 32], MarkerError> {
    let mut seed = [0u8; 32];
    SystemRandom::new()
        .fill(&mut seed)
        .map_err(|_| MarkerError::RandomUnavailable)?;
    Ok(seed)
}

/// Load a raw 32-byte public key from a root-owned 0444 file.
pub fn load_public_key(path: &Path, expected_uid: u32) -> Result<[u8; 32], MarkerError> {
    validate_existing_file(path, expected_uid, FILE_PUBLIC_KEY_MODE)?;
    let bytes = fs::read(path).map_err(|source| MarkerError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if bytes.len() != 32 {
        return Err(MarkerError::InvalidKeyLength {
            path: path.to_path_buf(),
            length: bytes.len(),
        });
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    Ok(key)
}

/// Write a raw 32-byte public key with mode 0444.
pub fn write_public_key(path: &Path, public_key: &[u8; 32]) -> Result<(), MarkerError> {
    write_mode_file(path, public_key, FILE_PUBLIC_KEY_MODE)
}

/// Publish a public key with an explicit expected owner. The temp file is
/// chowned before the atomic rename (never a path-based chown after the
/// rename), then the final path is validated for owner and mode.
pub fn write_public_key_owned(
    path: &Path,
    public_key: &[u8; 32],
    expected_uid: u32,
) -> Result<(), MarkerError> {
    write_mode_file_inner(path, public_key, FILE_PUBLIC_KEY_MODE, Some(expected_uid))
}

/// Verify the marker's schema, root key id, and Ed25519 signature.
pub fn verify_marker(
    marker: &CustosAdvancedMarker,
    public_key: &[u8; 32],
) -> Result<(), MarkerError> {
    if !marker.is_compatible() {
        return Err(MarkerError::Incompatible);
    }
    if marker.root_key_id != key_id_for_public_key(public_key) {
        return Err(MarkerError::KeyIdMismatch);
    }
    let signature = marker
        .signature
        .as_deref()
        .ok_or(MarkerError::MissingSignature)?;
    let signature = BASE64
        .decode(signature)
        .map_err(|_| MarkerError::InvalidSignature)?;
    if signature.len() != 64 {
        return Err(MarkerError::InvalidSignature);
    }
    let mut unsigned = marker.clone();
    unsigned.signature = None;
    let message = marker_message(&unsigned)?;
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(&message, &signature)
        .map_err(|_| MarkerError::InvalidSignature)
}

/// Read and verify `public/advanced.json` against `keys/install.pub`.
pub fn read_signed_marker(
    layout: &RootLayout,
    expected_uid: u32,
) -> Result<CustosAdvancedMarker, MarkerError> {
    let marker_path = layout.advanced_marker();
    let metadata = validate_existing_file(&marker_path, expected_uid, FILE_MARKER_MODE)?;
    if metadata.len() > 16 * 1024 {
        return Err(MarkerError::InvalidMarker(marker_path));
    }
    let bytes = fs::read(&marker_path).map_err(|source| MarkerError::Io {
        path: marker_path.clone(),
        source,
    })?;
    let marker: CustosAdvancedMarker =
        serde_json::from_slice(&bytes).map_err(|_| MarkerError::InvalidMarker(marker_path))?;
    let public_key = load_public_key(&layout.install_key_public(), expected_uid)?;
    verify_marker(&marker, &public_key)?;
    Ok(marker)
}

/// Write the public marker. The caller must already have verified SELFTEST-01
/// and signed the marker.
pub fn write_marker(
    layout: &RootLayout,
    expected_uid: u32,
    marker: &CustosAdvancedMarker,
) -> Result<(), MarkerError> {
    validate_existing_dir(&layout.public_dir(), expected_uid, DIR_ROOT_MODE)?;
    if !marker.is_compatible() || marker.signature.is_none() {
        return Err(MarkerError::UnsignedMarker);
    }
    let path = layout.advanced_marker();
    let bytes = serde_json::to_vec_pretty(marker).map_err(MarkerError::Json)?;
    write_mode_file(&path, &bytes, FILE_MARKER_MODE)
}

/// Build a marker for the given install identity without signing it.
pub fn new_marker(
    install_id: impl Into<String>,
    epoch: u64,
    key_history_generation: u64,
    created_at_unix: i64,
) -> CustosAdvancedMarker {
    CustosAdvancedMarker {
        schema: MARKER_SCHEMA.to_string(),
        install_id: install_id.into(),
        build_hash: build_hash(),
        charter_hash: charter_hash(),
        root_key_id: String::new(),
        created_at: format!("unix:{created_at_unix}"),
        tier: Some("advanced".to_string()),
        epoch: Some(epoch),
        installed_at_unix: Some(created_at_unix),
        key_history_generation,
        signature: None,
    }
}

/// Read a role private seed; callers must have validated ownership/mode.
pub fn read_seed(
    path: &Path,
    expected_uid: u32,
    allowed_mode: u32,
) -> Result<[u8; 32], MarkerError> {
    validate_existing_file(path, expected_uid, allowed_mode)?;
    let bytes = fs::read(path).map_err(|source| MarkerError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if bytes.len() != 32 {
        return Err(MarkerError::InvalidKeyLength {
            path: path.to_path_buf(),
            length: bytes.len(),
        });
    }
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&bytes);
    Ok(seed)
}

fn marker_message(marker: &CustosAdvancedMarker) -> Result<Vec<u8>, MarkerError> {
    vp_protocol::custos::advanced_marker_message(marker).map_err(MarkerError::Json)
}

fn public_key_bytes(pair: &Ed25519KeyPair) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(pair.public_key().as_ref());
    bytes
}

fn write_mode_file(path: &Path, bytes: &[u8], mode: u32) -> Result<(), MarkerError> {
    write_mode_file_inner(path, bytes, mode, None)
}

fn write_mode_file_inner(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    expected_owner: Option<u32>,
) -> Result<(), MarkerError> {
    let parent = path.parent().ok_or_else(|| MarkerError::Io {
        path: path.to_path_buf(),
        source: io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent"),
    })?;
    let metadata = fs::symlink_metadata(parent).map_err(|source| MarkerError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(MarkerError::Layout(LayoutError::NotDirectory(
            parent.to_path_buf(),
        )));
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let temp = parent.join(format!(
        ".custos-marker-tmp-{}-{}-{name}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|source| MarkerError::Io {
                path: temp.clone(),
                source,
            })?;
        file.write_all(bytes).map_err(|source| MarkerError::Io {
            path: temp.clone(),
            source,
        })?;
        file.sync_all().map_err(|source| MarkerError::Io {
            path: temp.clone(),
            source,
        })?;
        file.set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|source| MarkerError::Io {
                path: temp.clone(),
                source,
            })?;
        if let Some(uid) = expected_owner {
            std::os::unix::fs::chown(&temp, Some(uid), None).map_err(|source| MarkerError::Io {
                path: temp.clone(),
                source,
            })?;
        }
        drop(file);
        fs::rename(&temp, path).map_err(|source| MarkerError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if let Some(uid) = expected_owner {
            validate_existing_file(path, uid, mode)?;
        }
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[derive(Debug, Error)]
pub enum MarkerError {
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error("canonical marker JSON: {0}")]
    Canonical(#[from] crate::canonical::CanonicalError),
    #[error("marker JSON: {0}")]
    Json(#[source] serde_json::Error),
    #[error("marker I/O failed: {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid marker: {0}")]
    InvalidMarker(std::path::PathBuf),
    #[error("marker is not compatible with the public schema")]
    Incompatible,
    #[error("marker has no signature")]
    MissingSignature,
    #[error("marker root key id does not match the trusted install key")]
    KeyIdMismatch,
    #[error("marker signature is invalid")]
    InvalidSignature,
    #[error("marker was not signed before writing")]
    UnsignedMarker,
    #[error("key file has invalid length {length}: {path}")]
    InvalidKeyLength {
        path: std::path::PathBuf,
        length: usize,
    },
    #[error("invalid Ed25519 key material")]
    InvalidKey,
    #[error("system random source is unavailable")]
    RandomUnavailable,
}

/// Convenience for role key generation in tests and the CLI.
pub fn role_public_key(role: Role, seed: [u8; 32]) -> Result<[u8; 32], MarkerError> {
    let signer =
        crate::intent::Ed25519Signer::from_seed(role, seed).map_err(|_| MarkerError::InvalidKey)?;
    Ok(signer.public_key_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn public_key_write_replaces_symlink_without_touching_target() {
        let temp = tempfile::tempdir().expect("tempdir");
        let sentinel = temp.path().join("sentinel");
        fs::write(&sentinel, b"sentinel").expect("sentinel");
        let destination = temp.path().join("install.pub");
        std::os::unix::fs::symlink(&sentinel, &destination).expect("symlink");
        write_public_key(&destination, &[7u8; 32]).expect("public key");
        assert_eq!(fs::read(&sentinel).expect("sentinel"), b"sentinel");
        let metadata = fs::symlink_metadata(&destination).expect("destination");
        assert!(!metadata.file_type().is_symlink());
        assert_eq!(metadata.mode() & 0o777, 0o444);
        assert_eq!(fs::read(&destination).expect("destination"), [7u8; 32]);
    }
}
