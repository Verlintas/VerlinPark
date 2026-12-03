//! Root-owned baseline vault and local generation anchor.
//!
//! The installer copies every installed helper binary, LaunchDaemon plist, the
//! install record, the epoch, and the (possibly empty) audit log into a
//! content-addressed vault. A signed manifest binds those paths and hashes; a
//! signed anchor binds the current install generation to the manifest hash.
//! This is the root-owned baseline for a future self-heal path. Verification is
//! read-only and never restores anything.

use std::fs;
use std::path::{Component, Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::canonical::{canonical_json, is_lower_hex, sha256_hex};
use crate::layout::{FILE_PRIVATE_MODE, LayoutError, RootLayout, validate_existing_file};
use crate::marker::MarkerKey;

pub const VAULT_SCHEMA: &str = "vp-custos-root-vault-v1";
pub const ANCHOR_SCHEMA: &str = "vp-custos-root-anchor-v1";
pub const VAULT_DOMAIN: &[u8] = b"VP-CUSTOS-ROOT-VAULT-V1\0";
pub const ANCHOR_DOMAIN: &[u8] = b"VP-CUSTOS-ROOT-ANCHOR-V1\0";
pub const MAX_VAULT_ENTRIES: usize = 64;
pub const MAX_VAULT_MANIFEST_BYTES: u64 = 64 * 1024;
pub const MAX_ANCHOR_BYTES: u64 = 16 * 1024;
pub const VAULT_BLOB_MODE: u32 = 0o400;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaultEntry {
    pub path: String,
    pub sha256: String,
    pub mode: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaultManifest {
    pub schema: String,
    pub install_id: String,
    pub epoch: u64,
    pub created_at_unix: i64,
    pub entries: Vec<VaultEntry>,
    pub key_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerationAnchor {
    pub schema: String,
    pub generation: u64,
    pub epoch: u64,
    pub vault_manifest_sha256: String,
    pub updated_at_unix: i64,
    pub key_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("vault file is missing")]
    Missing,
    #[error("vault file I/O failed: {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error("vault JSON failed: {0}")]
    Json(#[source] serde_json::Error),
    #[error("vault invariant failed: {0}")]
    Invalid(String),
    #[error("vault signature is invalid")]
    Signature,
}

#[derive(Clone, Debug)]
pub struct VaultSource {
    pub path: PathBuf,
    pub mode: u32,
}

impl VaultSource {
    pub fn new(path: impl Into<PathBuf>, mode: u32) -> Self {
        Self {
            path: path.into(),
            mode,
        }
    }
}

/// Read and validate each source file. Returns the entry plus the bytes so the
/// installer can write content-addressed blobs without reading twice.
pub fn read_sources(
    sources: &[VaultSource],
    expected_uid: u32,
) -> Result<Vec<(VaultEntry, Vec<u8>)>, VaultError> {
    if sources.len() > MAX_VAULT_ENTRIES {
        return Err(VaultError::Invalid(format!(
            "vault has {} sources; maximum is {MAX_VAULT_ENTRIES}",
            sources.len()
        )));
    }
    let mut rows = Vec::with_capacity(sources.len());
    for source in sources {
        validate_existing_file(&source.path, expected_uid, source.mode)?;
        let bytes = fs::read(&source.path).map_err(|source_error| VaultError::Io {
            path: source.path.clone(),
            source: source_error,
        })?;
        let sha256 = sha256_hex(&bytes);
        rows.push((
            VaultEntry {
                path: source.path.to_string_lossy().into_owned(),
                sha256,
                mode: source.mode,
            },
            bytes,
        ));
    }
    Ok(rows)
}

pub fn blob_path(layout: &RootLayout, sha256: &str) -> PathBuf {
    layout.vault_blobs_dir().join(sha256)
}

pub fn manifest_message(manifest: &VaultManifest) -> Result<Vec<u8>, VaultError> {
    let mut unsigned = manifest.clone();
    unsigned.signature = None;
    let body = canonical_json(&unsigned).map_err(|error| {
        VaultError::Invalid(format!("canonical vault manifest failed: {error}"))
    })?;
    let mut message = Vec::with_capacity(VAULT_DOMAIN.len() + body.len());
    message.extend_from_slice(VAULT_DOMAIN);
    message.extend_from_slice(&body);
    Ok(message)
}

pub fn anchor_message(anchor: &GenerationAnchor) -> Result<Vec<u8>, VaultError> {
    let mut unsigned = anchor.clone();
    unsigned.signature = None;
    let body = canonical_json(&unsigned)
        .map_err(|error| VaultError::Invalid(format!("canonical anchor failed: {error}")))?;
    let mut message = Vec::with_capacity(ANCHOR_DOMAIN.len() + body.len());
    message.extend_from_slice(ANCHOR_DOMAIN);
    message.extend_from_slice(&body);
    Ok(message)
}

pub fn sign_manifest(manifest: &mut VaultManifest, key: &MarkerKey) -> Result<(), VaultError> {
    manifest.key_id = key.key_id().to_string();
    manifest.signature = None;
    let message = manifest_message(manifest)?;
    manifest.signature = Some(key.sign_bytes(&message));
    Ok(())
}

pub fn sign_anchor(anchor: &mut GenerationAnchor, key: &MarkerKey) -> Result<(), VaultError> {
    anchor.key_id = key.key_id().to_string();
    anchor.signature = None;
    let message = anchor_message(anchor)?;
    anchor.signature = Some(key.sign_bytes(&message));
    Ok(())
}

pub fn verify_manifest(manifest: &VaultManifest, public_key: &[u8; 32]) -> Result<(), VaultError> {
    if manifest.schema != VAULT_SCHEMA
        || manifest.install_id.trim().is_empty()
        || manifest.entries.len() > MAX_VAULT_ENTRIES
    {
        return Err(VaultError::Invalid(
            "vault manifest shape is invalid".into(),
        ));
    }
    if manifest.key_id != crate::intent::key_id_for_public_key(public_key) {
        return Err(VaultError::Invalid(
            "vault manifest key id does not match the install key".into(),
        ));
    }
    let signature = manifest.signature.as_deref().ok_or(VaultError::Signature)?;
    let signature = BASE64
        .decode(signature)
        .map_err(|_| VaultError::Signature)?;
    if signature.len() != 64 {
        return Err(VaultError::Signature);
    }
    let message = manifest_message(manifest)?;
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(&message, &signature)
        .map_err(|_| VaultError::Signature)
}

pub fn verify_anchor(anchor: &GenerationAnchor, public_key: &[u8; 32]) -> Result<(), VaultError> {
    if anchor.schema != ANCHOR_SCHEMA || anchor.generation == 0 {
        return Err(VaultError::Invalid("anchor shape is invalid".into()));
    }
    if !is_lower_hex(&anchor.vault_manifest_sha256, 64, 64) {
        return Err(VaultError::Invalid(
            "anchor manifest hash is not SHA-256 hex".into(),
        ));
    }
    if anchor.key_id != crate::intent::key_id_for_public_key(public_key) {
        return Err(VaultError::Invalid(
            "anchor key id does not match the install key".into(),
        ));
    }
    let signature = anchor.signature.as_deref().ok_or(VaultError::Signature)?;
    let signature = BASE64
        .decode(signature)
        .map_err(|_| VaultError::Signature)?;
    if signature.len() != 64 {
        return Err(VaultError::Signature);
    }
    let message = anchor_message(anchor)?;
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(&message, &signature)
        .map_err(|_| VaultError::Signature)
}

pub fn manifest_bytes(manifest: &VaultManifest) -> Result<Vec<u8>, VaultError> {
    serde_json::to_vec_pretty(manifest).map_err(VaultError::Json)
}

pub fn anchor_bytes(anchor: &GenerationAnchor) -> Result<Vec<u8>, VaultError> {
    serde_json::to_vec_pretty(anchor).map_err(VaultError::Json)
}

pub fn build_manifest(
    install_id: &str,
    epoch: u64,
    created_at_unix: i64,
    entries: Vec<VaultEntry>,
) -> VaultManifest {
    VaultManifest {
        schema: VAULT_SCHEMA.to_string(),
        install_id: install_id.to_string(),
        epoch,
        created_at_unix,
        entries,
        key_id: String::new(),
        signature: None,
    }
}

pub fn build_anchor(
    generation: u64,
    epoch: u64,
    vault_manifest_sha256: &str,
    updated_at_unix: i64,
) -> GenerationAnchor {
    GenerationAnchor {
        schema: ANCHOR_SCHEMA.to_string(),
        generation,
        epoch,
        vault_manifest_sha256: vault_manifest_sha256.to_string(),
        updated_at_unix,
        key_id: String::new(),
        signature: None,
    }
}

/// Verify the manifest, every blob/current source, and the generation anchor.
/// Returns the number of verified entries.
/// One source that can be restored from a verified blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultRestore {
    pub path: PathBuf,
    pub mode: u32,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultRepairPlan {
    pub restores: Vec<VaultRestore>,
    pub entries: usize,
}

fn load_verified_vault(
    layout: &RootLayout,
    expected_uid: u32,
    install_public_key: &[u8; 32],
) -> Result<Vec<(VaultEntry, Vec<u8>)>, VaultError> {
    let manifest_path = layout.vault_manifest();
    let metadata = match fs::symlink_metadata(&manifest_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(VaultError::Missing);
        }
        Err(source) => {
            return Err(VaultError::Io {
                path: manifest_path,
                source,
            });
        }
    };
    if metadata.len() > MAX_VAULT_MANIFEST_BYTES {
        return Err(VaultError::Invalid("vault manifest is too large".into()));
    }
    validate_existing_file(&manifest_path, expected_uid, FILE_PRIVATE_MODE)?;
    let bytes = fs::read(&manifest_path).map_err(|source| VaultError::Io {
        path: manifest_path.clone(),
        source,
    })?;
    let manifest: VaultManifest = serde_json::from_slice(&bytes).map_err(VaultError::Json)?;
    verify_manifest(&manifest, install_public_key)?;

    let anchor_path = layout.anchor_file();
    let anchor_metadata = match fs::symlink_metadata(&anchor_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(VaultError::Missing);
        }
        Err(source) => {
            return Err(VaultError::Io {
                path: anchor_path,
                source,
            });
        }
    };
    if anchor_metadata.len() > MAX_ANCHOR_BYTES {
        return Err(VaultError::Invalid("anchor is too large".into()));
    }
    validate_existing_file(&anchor_path, expected_uid, FILE_PRIVATE_MODE)?;
    let anchor_bytes = fs::read(&anchor_path).map_err(|source| VaultError::Io {
        path: anchor_path.clone(),
        source,
    })?;
    let anchor: GenerationAnchor =
        serde_json::from_slice(&anchor_bytes).map_err(VaultError::Json)?;
    verify_anchor(&anchor, install_public_key)?;
    if anchor.generation != manifest.epoch || anchor.epoch != manifest.epoch {
        return Err(VaultError::Invalid(
            "anchor generation/epoch does not match the vault manifest".into(),
        ));
    }
    if anchor.vault_manifest_sha256 != sha256_hex(&bytes) {
        return Err(VaultError::Invalid(
            "anchor manifest hash does not match the vault manifest".into(),
        ));
    }

    let mut verified = Vec::with_capacity(manifest.entries.len());
    for entry in &manifest.entries {
        if entry.path.trim().is_empty()
            || !is_lower_hex(&entry.sha256, 64, 64)
            || !(entry.mode == 0o755
                || entry.mode == FILE_PRIVATE_MODE
                || entry.mode == 0o644
                || entry.mode == VAULT_BLOB_MODE)
        {
            return Err(VaultError::Invalid(
                "vault entry path, hash, or mode is invalid".into(),
            ));
        }
        let blob = blob_path(layout, &entry.sha256);
        validate_existing_file(&blob, expected_uid, VAULT_BLOB_MODE)?;
        let stored = fs::read(&blob).map_err(|source| VaultError::Io {
            path: blob.clone(),
            source,
        })?;
        if sha256_hex(&stored) != entry.sha256 {
            return Err(VaultError::Invalid(format!(
                "vault blob hash mismatch: {}",
                blob.display()
            )));
        }
        verified.push((entry.clone(), stored));
    }
    Ok(verified)
}

pub fn verify_vault(
    layout: &RootLayout,
    expected_uid: u32,
    install_public_key: &[u8; 32],
) -> Result<usize, VaultError> {
    let verified = load_verified_vault(layout, expected_uid, install_public_key)?;
    for (entry, _) in &verified {
        let path = PathBuf::from(&entry.path);
        validate_existing_file(&path, expected_uid, entry.mode)?;
        let current = fs::read(&path).map_err(|source| VaultError::Io {
            path: path.clone(),
            source,
        })?;
        if sha256_hex(&current) != entry.sha256 {
            return Err(VaultError::Invalid(format!(
                "baseline drift: {}",
                path.display()
            )));
        }
    }
    Ok(verified.len())
}

/// Return the verified baseline bytes for sources that are missing or drifted.
/// The caller must write them with the manifest mode and expected owner. Every
/// path must stay under one of the allowed roots; symlinks and directories are
/// refused rather than replaced.
pub fn repair_candidates(
    layout: &RootLayout,
    expected_uid: u32,
    install_public_key: &[u8; 32],
    allowed_roots: &[PathBuf],
) -> Result<VaultRepairPlan, VaultError> {
    let verified = load_verified_vault(layout, expected_uid, install_public_key)?;
    let entries = verified.len();
    let mut restores = Vec::new();
    for (entry, bytes) in verified {
        let path = PathBuf::from(&entry.path);
        if !path.is_absolute()
            || path == Path::new("/")
            || path
                .components()
                .any(|component| component == Component::ParentDir)
            || !allowed_roots.iter().any(|root| path.starts_with(root))
        {
            return Err(VaultError::Invalid(format!(
                "vault entry is outside the allowed roots: {}",
                path.display()
            )));
        }
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(VaultError::Invalid(format!(
                    "refusing to replace symlink: {}",
                    path.display()
                )));
            }
            Ok(metadata) if metadata.is_dir() => {
                return Err(VaultError::Invalid(format!(
                    "refusing to replace directory: {}",
                    path.display()
                )));
            }
            Ok(metadata) if metadata.is_file() => {
                let current = fs::read(&path).map_err(|source| VaultError::Io {
                    path: path.clone(),
                    source,
                })?;
                if sha256_hex(&current) == entry.sha256 {
                    continue;
                }
            }
            Ok(_) => {
                return Err(VaultError::Invalid(format!(
                    "refusing to replace non-file: {}",
                    path.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(VaultError::Io {
                    path: path.clone(),
                    source,
                });
            }
        }
        restores.push(VaultRestore {
            path,
            mode: entry.mode,
            bytes,
        });
    }
    Ok(VaultRepairPlan { restores, entries })
}

/// Read-only presence check used by install verification to keep legacy
/// installations valid. Returns `None` only when both vault and anchor are
/// absent.
pub fn vault_optional_present(layout: &RootLayout) -> bool {
    fs::symlink_metadata(layout.vault_manifest()).is_ok()
        || fs::symlink_metadata(layout.anchor_file()).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt};

    fn write(path: &PathBuf, bytes: &[u8], mode: u32) {
        fs::write(path, bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn signed_vault_and_anchor_verify_and_detect_tamper() {
        let temp = tempfile::tempdir().unwrap();
        let layout = RootLayout::new(temp.path().join("custos")).unwrap();
        layout.ensure_directories().unwrap();
        let uid = fs::metadata(layout.root()).unwrap().uid();
        let source = layout.bin_dir().join("custos-role");
        write(&source, b"binary", 0o755);
        let rows = read_sources(&[VaultSource::new(&source, 0o755)], uid).unwrap();
        for (entry, bytes) in &rows {
            write(&blob_path(&layout, &entry.sha256), bytes, VAULT_BLOB_MODE);
        }
        let key = MarkerKey::from_seed([9u8; 32]).unwrap();
        let mut manifest = build_manifest(
            "install-test",
            3,
            1_800_000_000,
            rows.into_iter().map(|(entry, _)| entry).collect(),
        );
        sign_manifest(&mut manifest, &key).unwrap();
        let manifest_bytes = manifest_bytes(&manifest).unwrap();
        write(&layout.vault_manifest(), &manifest_bytes, 0o600);
        let mut anchor = build_anchor(
            3,
            3,
            &crate::canonical::sha256_hex(&manifest_bytes),
            1_800_000_000,
        );
        sign_anchor(&mut anchor, &key).unwrap();
        let anchor_json = anchor_bytes(&anchor).unwrap();
        write(&layout.anchor_file(), &anchor_json, 0o600);

        assert!(vault_optional_present(&layout));
        assert_eq!(
            verify_vault(&layout, uid, &key.public_key_bytes()).unwrap(),
            1
        );

        write(&source, b"tampered", 0o755);
        assert!(verify_vault(&layout, uid, &key.public_key_bytes()).is_err());
        write(&source, b"binary", 0o755);
        assert!(verify_vault(&layout, uid, &key.public_key_bytes()).is_ok());

        let mut tampered_anchor = anchor;
        tampered_anchor.generation = 4;
        let bytes = anchor_bytes(&tampered_anchor).unwrap();
        write(&layout.anchor_file(), &bytes, 0o600);
        assert!(fs::symlink_metadata(layout.anchor_file()).is_ok());
        assert!(verify_vault(&layout, uid, &key.public_key_bytes()).is_err());
    }

    #[test]
    fn vault_rejects_wrong_key_and_missing_blob() {
        let temp = tempfile::tempdir().unwrap();
        let layout = RootLayout::new(temp.path().join("custos")).unwrap();
        layout.ensure_directories().unwrap();
        let uid = fs::metadata(layout.root()).unwrap().uid();
        let source = layout.bin_dir().join("custos-role");
        write(&source, b"binary", 0o755);
        let rows = read_sources(&[VaultSource::new(&source, 0o755)], uid).unwrap();
        let key = MarkerKey::from_seed([10u8; 32]).unwrap();
        let other = MarkerKey::from_seed([11u8; 32]).unwrap();
        let mut manifest = build_manifest(
            "install-test",
            1,
            1_800_000_000,
            rows.into_iter().map(|(entry, _)| entry).collect(),
        );
        sign_manifest(&mut manifest, &key).unwrap();
        let bytes = manifest_bytes(&manifest).unwrap();
        write(&layout.vault_manifest(), &bytes, 0o600);
        let mut anchor = build_anchor(1, 1, &crate::canonical::sha256_hex(&bytes), 1_800_000_000);
        sign_anchor(&mut anchor, &key).unwrap();
        write(
            &layout.anchor_file(),
            &anchor_bytes(&anchor).unwrap(),
            0o600,
        );
        assert!(verify_vault(&layout, uid, &other.public_key_bytes()).is_err());

        fs::remove_dir_all(layout.vault_blobs_dir()).unwrap();
        fs::create_dir(layout.vault_blobs_dir()).unwrap();
        fs::set_permissions(layout.vault_blobs_dir(), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(verify_vault(&layout, uid, &key.public_key_bytes()).is_err());
    }
}
