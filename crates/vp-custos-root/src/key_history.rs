//! Signed persistent CUSTOS key history.
//!
//! The public history is signed by the current install key. It keeps active,
//! retired-with-grace, and revoked role/install keys so the daemon can accept
//! an old role/install key only during its explicit grace window. Legacy installs
//! with no history fall back to the per-role public key files.
//!
//! The history is deliberately not part of the baseline vault: vault repair
//! must never roll back a revocation. It is verified separately by the daemon
//! and by `custos-install verify`. An older signed copy of the history is still
//! a rollback risk until a future anchor binds its generation; this module
//! refuses to overwrite a present-but-invalid history instead of silently
//! reinitializing it.

use std::fs;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use thiserror::Error;

use vp_protocol::custos::{
    CustosKeyHistory, CustosKeyRecord, CustosKeyStatus, KEY_HISTORY_SCHEMA, MAX_KEY_GRACE_SECS,
    key_history_message, key_history_signature_valid, read_verified_key_history,
};

use crate::canonical::sha256_hex;
use crate::install::{Ownership, WriteSpec, atomic_write_file};
use crate::installer::InstallRecord;
use crate::intent::{Role, key_id_for_public_key};
use crate::layout::{FILE_MARKER_MODE, RootLayout};
use crate::marker::{MarkerKey, load_public_key};

#[derive(Debug, Error)]
pub enum KeyHistoryError {
    #[error("key history I/O failed: {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("key history JSON failed: {0}")]
    Json(#[source] serde_json::Error),
    #[error(transparent)]
    Layout(#[from] crate::layout::LayoutError),
    #[error(transparent)]
    Marker(#[from] crate::marker::MarkerError),
    #[error("key history install write failed: {0}")]
    Install(String),
    #[error(transparent)]
    Audit(#[from] crate::audit::AuditError),
    #[error("key history invariant failed: {0}")]
    Invalid(String),
    #[error("key {0} is not found or cannot be revoked")]
    NotFound(String),
    #[error("key history signature is invalid")]
    Signature,
    #[error("key history rollback failed after {original}: {}", failures.join("; "))]
    Rollback {
        original: String,
        failures: Vec<String>,
    },
}

fn active(public_key: &[u8; 32]) -> CustosKeyRecord {
    CustosKeyRecord {
        key_id: key_id_for_public_key(public_key),
        public_key: BASE64.encode(public_key),
        status: CustosKeyStatus::Active,
        not_after_unix: None,
    }
}

fn role_name(role: Role) -> &'static str {
    role.as_str()
}

fn validate_grace(grace_secs: u64) -> Result<(), KeyHistoryError> {
    if grace_secs > MAX_KEY_GRACE_SECS {
        return Err(KeyHistoryError::Invalid(format!(
            "key grace must not exceed {MAX_KEY_GRACE_SECS} seconds"
        )));
    }
    Ok(())
}

/// Read and verify the published history. A missing file is legacy-compatible;
/// a present-but-invalid file fails closed instead of being treated as absent.
pub fn load(
    layout: &RootLayout,
    expected_uid: u32,
) -> Result<Option<CustosKeyHistory>, KeyHistoryError> {
    let path = layout.published_key_history();
    match fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(KeyHistoryError::Io { path, source }),
    }
    let install = load_public_key(&layout.install_key_public(), expected_uid)?;
    read_verified_key_history(&path, expected_uid == 0, &install)
        .map(Some)
        .ok_or_else(|| {
            KeyHistoryError::Invalid(
                "published key history is invalid or is not signed by the current install key"
                    .into(),
            )
        })
}

/// Read the raw history bytes for transaction rollback. Missing is `None`.
pub fn snapshot(layout: &RootLayout) -> Result<Option<Vec<u8>>, KeyHistoryError> {
    match fs::read(layout.published_key_history()) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(KeyHistoryError::Io {
            path: layout.published_key_history(),
            source,
        }),
    }
}

/// Restore raw history bytes captured by [`snapshot`].
pub fn restore(
    layout: &RootLayout,
    bytes: Option<&[u8]>,
    expected_uid: u32,
    ownership: &dyn Ownership,
) -> Result<(), KeyHistoryError> {
    match bytes {
        Some(bytes) => write_bytes(layout, bytes, expected_uid, ownership),
        None => match fs::remove_file(layout.published_key_history()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(KeyHistoryError::Io {
                path: layout.published_key_history(),
                source,
            }),
        },
    }
}

fn write_bytes(
    layout: &RootLayout,
    bytes: &[u8],
    expected_uid: u32,
    ownership: &dyn Ownership,
) -> Result<(), KeyHistoryError> {
    atomic_write_file(
        &layout.published_key_history(),
        &layout.public_keys_dir(),
        bytes,
        WriteSpec {
            mode: FILE_MARKER_MODE,
            uid: expected_uid,
            gid: 0,
            context: "write key history",
        },
        ownership,
    )
    .map_err(|error| KeyHistoryError::Install(error.to_string()))
}

pub fn sign_and_write(
    layout: &RootLayout,
    history: &mut CustosKeyHistory,
    install_key: &MarkerKey,
    expected_uid: u32,
    ownership: &dyn Ownership,
) -> Result<(), KeyHistoryError> {
    history.key_id = install_key.key_id().to_string();
    history.signature = None;
    let message = key_history_message(history).map_err(KeyHistoryError::Json)?;
    history.signature = Some(install_key.sign_bytes(&message));
    if !key_history_signature_valid(history, &install_key.public_key_bytes()) {
        return Err(KeyHistoryError::Signature);
    }
    let bytes = serde_json::to_vec_pretty(history).map_err(KeyHistoryError::Json)?;
    write_bytes(layout, &bytes, expected_uid, ownership)
}

fn verify_existing(
    layout: &RootLayout,
    record: &InstallRecord,
    history: &CustosKeyHistory,
    expected_uid: u32,
) -> Result<(), KeyHistoryError> {
    if history.install_id != record.install_id {
        return Err(KeyHistoryError::Invalid(
            "key history install id does not match the install record".into(),
        ));
    }
    if history.active_install_key_id() != Some(record.install_key_id.as_str()) {
        return Err(KeyHistoryError::Invalid(
            "key history active install key does not match the install record".into(),
        ));
    }
    for role in Role::ALL {
        let public = load_public_key(&layout.public_key_file(role), expected_uid)?;
        let installed_id = key_id_for_public_key(&public);
        if history.active_role_key_id(role_name(role)) != Some(installed_id.as_str()) {
            return Err(KeyHistoryError::Invalid(format!(
                "key history active {} key does not match the installed public key (history {:?}, installed {installed_id})",
                role.as_str(),
                history.active_role_key_id(role_name(role))
            )));
        }
    }
    Ok(())
}

pub fn ensure_initial(
    layout: &RootLayout,
    record: &InstallRecord,
    install_seed: [u8; 32],
    expected_uid: u32,
    now_unix: i64,
    ownership: &dyn Ownership,
) -> Result<CustosKeyHistory, KeyHistoryError> {
    if let Some(history) = load(layout, expected_uid)? {
        verify_existing(layout, record, &history, expected_uid)?;
        return Ok(history);
    }
    // Legacy installs may not have published keys yet. Publishing the current
    // root keys is idempotent and creates the 0755 directory atomically enough
    // for the history writer below.
    crate::action::publish_public_keys(layout, expected_uid)
        .map_err(|error| KeyHistoryError::Install(error.to_string()))?;
    let install_key = MarkerKey::from_seed(install_seed)?;
    if install_key.key_id() != record.install_key_id {
        return Err(KeyHistoryError::Signature);
    }
    let install_public = install_key.public_key_bytes();
    let mut role_keys = std::collections::BTreeMap::new();
    for role in Role::ALL {
        let public = load_public_key(&layout.public_key_file(role), expected_uid)?;
        role_keys.insert(role_name(role).to_string(), vec![active(&public)]);
    }
    let mut history = CustosKeyHistory {
        schema: KEY_HISTORY_SCHEMA.to_string(),
        install_id: record.install_id.clone(),
        generation: 1,
        updated_at_unix: now_unix,
        install_keys: vec![active(&install_public)],
        role_keys,
        key_id: String::new(),
        signature: None,
    };
    sign_and_write(layout, &mut history, &install_key, expected_uid, ownership)?;
    Ok(history)
}

fn retire_existing(
    records: &mut Vec<CustosKeyRecord>,
    new_public: &[u8; 32],
    grace_secs: u64,
    now_unix: i64,
    label: &str,
) -> Result<(), KeyHistoryError> {
    validate_grace(grace_secs)?;
    let new_id = key_id_for_public_key(new_public);
    if records.iter().any(|record| record.key_id == new_id) {
        return Err(KeyHistoryError::Invalid(format!(
            "refusing to reuse an existing {label} key id {new_id}"
        )));
    }
    for record in records.iter_mut() {
        if record.status == CustosKeyStatus::Active {
            if grace_secs == 0 {
                record.status = CustosKeyStatus::Revoked;
                record.not_after_unix = None;
            } else {
                record.status = CustosKeyStatus::Retired;
                record.not_after_unix = Some(now_unix.saturating_add(grace_secs as i64));
            }
        }
        // Retired keys keep their original one-shot grace deadline. A later
        // rotation must not extend or revive an old overlap window.
    }
    records.push(active(new_public));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn rotate_role(
    layout: &RootLayout,
    record: &InstallRecord,
    install_seed: [u8; 32],
    role: Role,
    new_public: &[u8; 32],
    grace_secs: u64,
    expected_uid: u32,
    now_unix: i64,
    ownership: &dyn Ownership,
) -> Result<CustosKeyHistory, KeyHistoryError> {
    let install_key = MarkerKey::from_seed(install_seed)?;
    if install_key.key_id() != record.install_key_id {
        return Err(KeyHistoryError::Signature);
    }
    // The caller initializes and validates the history before replacing the
    // role key. Initializing here would bind it to the new key and lose the
    // retired generation.
    let mut history = load(layout, expected_uid)?.ok_or_else(|| {
        KeyHistoryError::Invalid("key history must be initialized before role rotation".into())
    })?;
    if history.install_id != record.install_id {
        return Err(KeyHistoryError::Invalid(
            "key history install id does not match the install record".into(),
        ));
    }
    if history.active_install_key_id() != Some(record.install_key_id.as_str()) {
        return Err(KeyHistoryError::Invalid(
            "key history active install key does not match the install record".into(),
        ));
    }
    let records = history
        .role_keys
        .get_mut(role_name(role))
        .ok_or_else(|| KeyHistoryError::NotFound(role.as_str().to_string()))?;
    retire_existing(records, new_public, grace_secs, now_unix, "role")?;
    history.generation = history.generation.saturating_add(1);
    history.updated_at_unix = now_unix;
    sign_and_write(layout, &mut history, &install_key, expected_uid, ownership)?;
    Ok(history)
}

#[allow(clippy::too_many_arguments)]
pub fn rotate_install_key(
    layout: &RootLayout,
    record: &InstallRecord,
    old_history: Option<CustosKeyHistory>,
    old_public: &[u8; 32],
    old_seed: [u8; 32],
    new_public: &[u8; 32],
    new_seed: [u8; 32],
    grace_secs: u64,
    expected_uid: u32,
    now_unix: i64,
    ownership: &dyn Ownership,
) -> Result<CustosKeyHistory, KeyHistoryError> {
    validate_grace(grace_secs)?;
    let new_key = MarkerKey::from_seed(new_seed)?;
    if new_key.key_id() != record.install_key_id {
        return Err(KeyHistoryError::Signature);
    }
    let mut history = match old_history {
        Some(history) => {
            if !key_history_signature_valid(&history, old_public) {
                return Err(KeyHistoryError::Signature);
            }
            if history.install_id != record.install_id {
                return Err(KeyHistoryError::Invalid(
                    "key history install id does not match the install record".into(),
                ));
            }
            history
        }
        None => {
            let old_key = MarkerKey::from_seed(old_seed)?;
            let old_id = key_id_for_public_key(old_public);
            if old_key.key_id() != old_id {
                return Err(KeyHistoryError::Signature);
            }
            let mut role_keys = std::collections::BTreeMap::new();
            for role in Role::ALL {
                let public = load_public_key(&layout.public_key_file(role), expected_uid)?;
                role_keys.insert(role_name(role).to_string(), vec![active(&public)]);
            }
            let mut history = CustosKeyHistory {
                schema: KEY_HISTORY_SCHEMA.to_string(),
                install_id: record.install_id.clone(),
                generation: 1,
                updated_at_unix: now_unix,
                install_keys: vec![active(old_public)],
                role_keys,
                key_id: String::new(),
                signature: None,
            };
            sign_and_write(layout, &mut history, &old_key, expected_uid, ownership)?;
            history
        }
    };
    // The record passed here is already the updated record with the new key;
    // old_history is still the old signed file. That is expected.
    retire_existing(
        &mut history.install_keys,
        new_public,
        grace_secs,
        now_unix,
        "install",
    )?;
    if new_key.key_id() != key_id_for_public_key(new_public) {
        return Err(KeyHistoryError::Signature);
    }
    history.generation = history.generation.saturating_add(1);
    history.updated_at_unix = now_unix;
    sign_and_write(layout, &mut history, &new_key, expected_uid, ownership)?;
    Ok(history)
}

fn audit_revocation(
    layout: &RootLayout,
    record: &InstallRecord,
    action_id: &str,
    target: String,
    history: &CustosKeyHistory,
    expected_uid: u32,
    now_unix: i64,
) -> Result<(), KeyHistoryError> {
    let digest = history_digest(history)?;
    crate::audit::append_audit(
        layout,
        expected_uid,
        crate::audit::AuditEvent {
            recorded_at_unix: now_unix,
            kind: "key.revoked".to_string(),
            action_id: action_id.to_string(),
            intent_id: format!("{}-{now_unix}", action_id.to_ascii_lowercase()),
            epoch: record.epoch,
            target_hash: sha256_hex(target.as_bytes()),
            signer_roles: Vec::new(),
            receipt_file: "public/keys/key-history.json".to_string(),
            receipt_sha256: digest,
        },
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn revoke_role(
    layout: &RootLayout,
    record: &InstallRecord,
    install_seed: [u8; 32],
    role: Role,
    key_id: &str,
    expected_uid: u32,
    now_unix: i64,
    ownership: &dyn Ownership,
) -> Result<CustosKeyHistory, KeyHistoryError> {
    let install_key = MarkerKey::from_seed(install_seed)?;
    if install_key.key_id() != record.install_key_id {
        return Err(KeyHistoryError::Signature);
    }
    let mut history = ensure_initial(
        layout,
        record,
        install_seed,
        expected_uid,
        now_unix,
        ownership,
    )?;
    let records = history
        .role_keys
        .get_mut(role_name(role))
        .ok_or_else(|| KeyHistoryError::NotFound(key_id.to_string()))?;
    let target = records
        .iter_mut()
        .find(|record| record.key_id == key_id)
        .ok_or_else(|| KeyHistoryError::NotFound(key_id.to_string()))?;
    match target.status {
        CustosKeyStatus::Active => {
            return Err(KeyHistoryError::Invalid(
                "cannot revoke an active role key; rotate first".into(),
            ));
        }
        CustosKeyStatus::Revoked => return Ok(history),
        CustosKeyStatus::Retired => {}
    }
    let before = snapshot(layout)?;
    target.status = CustosKeyStatus::Revoked;
    target.not_after_unix = None;
    history.generation = history.generation.saturating_add(1);
    history.updated_at_unix = now_unix;
    sign_and_write(layout, &mut history, &install_key, expected_uid, ownership)?;
    if let Err(error) = audit_revocation(
        layout,
        record,
        "KEY-REVOKE-01",
        format!("KEY-REVOKE-01\0{}\0{key_id}", role.as_str()),
        &history,
        expected_uid,
        now_unix,
    ) {
        if let Err(rollback) = restore(layout, before.as_deref(), expected_uid, ownership) {
            return Err(KeyHistoryError::Rollback {
                original: error.to_string(),
                failures: vec![rollback.to_string()],
            });
        }
        return Err(error);
    }
    Ok(history)
}

pub fn revoke_install(
    layout: &RootLayout,
    record: &InstallRecord,
    install_seed: [u8; 32],
    key_id: &str,
    expected_uid: u32,
    now_unix: i64,
    ownership: &dyn Ownership,
) -> Result<CustosKeyHistory, KeyHistoryError> {
    let install_key = MarkerKey::from_seed(install_seed)?;
    if install_key.key_id() != record.install_key_id {
        return Err(KeyHistoryError::Signature);
    }
    let mut history = ensure_initial(
        layout,
        record,
        install_seed,
        expected_uid,
        now_unix,
        ownership,
    )?;
    let target = history
        .install_keys
        .iter_mut()
        .find(|record| record.key_id == key_id)
        .ok_or_else(|| KeyHistoryError::NotFound(key_id.to_string()))?;
    match target.status {
        CustosKeyStatus::Active => {
            return Err(KeyHistoryError::Invalid(
                "cannot revoke the active install key; rotate first".into(),
            ));
        }
        CustosKeyStatus::Revoked => return Ok(history),
        CustosKeyStatus::Retired => {}
    }
    let before = snapshot(layout)?;
    target.status = CustosKeyStatus::Revoked;
    target.not_after_unix = None;
    history.generation = history.generation.saturating_add(1);
    history.updated_at_unix = now_unix;
    sign_and_write(layout, &mut history, &install_key, expected_uid, ownership)?;
    if let Err(error) = audit_revocation(
        layout,
        record,
        "KEY-REVOKE-02",
        format!("KEY-REVOKE-02\0{key_id}"),
        &history,
        expected_uid,
        now_unix,
    ) {
        if let Err(rollback) = restore(layout, before.as_deref(), expected_uid, ownership) {
            return Err(KeyHistoryError::Rollback {
                original: error.to_string(),
                failures: vec![rollback.to_string()],
            });
        }
        return Err(error);
    }
    Ok(history)
}

/// Read the root-only generation anchor. A missing file means generation 0
/// (an install created before the anchor existed).
pub fn read_generation(layout: &RootLayout, expected_uid: u32) -> Result<u64, KeyHistoryError> {
    let path = layout.key_history_generation_file();
    match fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(source) => return Err(KeyHistoryError::Io { path, source }),
    }
    crate::layout::validate_existing_file(&path, expected_uid, crate::layout::FILE_PRIVATE_MODE)?;
    let text = fs::read_to_string(&path).map_err(|source| KeyHistoryError::Io {
        path: path.clone(),
        source,
    })?;
    text.trim()
        .parse::<u64>()
        .map_err(|_| KeyHistoryError::Invalid("key history generation file is not a u64".into()))
}

/// Bind the signed history generation into the root-only generation file. This
/// file is deliberately outside the baseline vault so a role rotation does not
/// create vault drift and vault repair cannot roll the generation back. The
/// write is monotonic: a caller cannot lower the recorded generation.
pub fn bind_generation(
    layout: &RootLayout,
    generation: u64,
    expected_uid: u32,
    ownership: &dyn Ownership,
) -> Result<(), KeyHistoryError> {
    let current = read_generation(layout, expected_uid)?;
    if generation < current {
        return Err(KeyHistoryError::Invalid(format!(
            "key history generation cannot move backwards (recorded {current}, requested {generation})"
        )));
    }
    write_generation(layout, generation, expected_uid, ownership)
}

/// Explicitly restore the generation anchor after a failed rotation rolled the
/// signed history back. Only rollback paths may lower the value.
pub fn restore_generation(
    layout: &RootLayout,
    generation: u64,
    expected_uid: u32,
    ownership: &dyn Ownership,
) -> Result<(), KeyHistoryError> {
    write_generation(layout, generation, expected_uid, ownership)
}

fn write_generation(
    layout: &RootLayout,
    generation: u64,
    expected_uid: u32,
    ownership: &dyn Ownership,
) -> Result<(), KeyHistoryError> {
    atomic_write_file(
        &layout.key_history_generation_file(),
        &layout.state_dir(),
        format!("{generation}\n").as_bytes(),
        WriteSpec {
            mode: crate::layout::FILE_PRIVATE_MODE,
            uid: expected_uid,
            gid: 0,
            context: "bind key history generation",
        },
        ownership,
    )
    .map_err(|error| KeyHistoryError::Install(error.to_string()))?;
    Ok(())
}

pub fn history_digest(history: &CustosKeyHistory) -> Result<String, KeyHistoryError> {
    let message = key_history_message(history).map_err(KeyHistoryError::Json)?;
    Ok(sha256_hex(&message))
}
