//! Durable journal for interrupted CUSTOS key rotation.
//!
//! Public-key rotation spans several root-owned files (seed, public key,
//! install record, epoch, published keys, key history). A `kill -9` between
//! those writes used to leave a history signed by the old key while the
//! published key was already new, making retry impossible. The journal records
//! the old/new public material and the pre-rotation signed history, signed by
//! the key that is being retired, before the first mutation. The next
//! `rotate-*` call verifies the journal and completes or discards the
//! interrupted operation.
//!
//! The journal never contains private seeds.

use std::fs;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use vp_protocol::custos::{CustosKeyHistory, key_history_signature_valid};

use crate::canonical::canonical_json;
use crate::install::{Ownership, WriteSpec, atomic_write_file};
use crate::installer::InstallRecord;
use crate::intent::{Role, key_id_for_public_key};
use crate::layout::{FILE_PRIVATE_MODE, RootLayout, validate_existing_file};
use crate::marker::{MarkerKey, load_public_key, read_seed};

const JOURNAL_SCHEMA: &str = "verlinpark.custos_key_rotation/v1";
const JOURNAL_DOMAIN: &[u8] = b"VP-CUSTOS-KEY-ROTATION-V1\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RotationOperation {
    Install,
    Role,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingKeyRotation {
    pub schema: String,
    pub operation: RotationOperation,
    pub install_id: String,
    pub role: Option<String>,
    pub old_epoch: u64,
    pub new_epoch: u64,
    pub old_key_id: String,
    pub new_key_id: String,
    pub old_public: String,
    pub new_public: String,
    pub grace_secs: u64,
    pub created_at_unix: i64,
    pub old_history: Option<CustosKeyHistory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

#[derive(Debug, Error)]
pub enum KeyRotationJournalError {
    #[error("key rotation journal I/O failed: {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("key rotation journal JSON failed: {0}")]
    Json(#[source] serde_json::Error),
    #[error(transparent)]
    Layout(#[from] crate::layout::LayoutError),
    #[error(transparent)]
    Marker(#[from] crate::marker::MarkerError),
    #[error("key rotation journal write failed: {0}")]
    InstallWrite(String),
    #[error(transparent)]
    History(#[from] crate::key_history::KeyHistoryError),
    #[error("key rotation journal is invalid: {0}")]
    Invalid(String),
    #[error("key rotation journal signature is invalid")]
    Signature,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RotationRecovery {
    /// No journal, or the journal was created before any key mutation.
    NotCommitted,
    /// The interrupted rotation was completed.
    Completed {
        old_key_id: String,
        new_key_id: String,
    },
}

impl PendingKeyRotation {
    fn message(&self) -> Result<Vec<u8>, KeyRotationJournalError> {
        let mut unsigned = self.clone();
        unsigned.signature = None;
        let body = canonical_json(&unsigned)
            .map_err(|error| KeyRotationJournalError::Invalid(error.to_string()))?;
        let mut message = Vec::with_capacity(JOURNAL_DOMAIN.len() + body.len());
        message.extend_from_slice(JOURNAL_DOMAIN);
        message.extend_from_slice(&body);
        Ok(message)
    }

    pub fn old_public_bytes(&self) -> Result<[u8; 32], KeyRotationJournalError> {
        let bytes = BASE64
            .decode(&self.old_public)
            .map_err(|_| KeyRotationJournalError::Invalid("old public key is not base64".into()))?;
        let key: [u8; 32] = bytes.try_into().map_err(|_| {
            KeyRotationJournalError::Invalid("old public key has the wrong length".into())
        })?;
        if key_id_for_public_key(&key) != self.old_key_id {
            return Err(KeyRotationJournalError::Invalid(
                "old public key does not match its key id".into(),
            ));
        }
        Ok(key)
    }

    pub fn new_public_bytes(&self) -> Result<[u8; 32], KeyRotationJournalError> {
        let bytes = BASE64
            .decode(&self.new_public)
            .map_err(|_| KeyRotationJournalError::Invalid("new public key is not base64".into()))?;
        let key: [u8; 32] = bytes.try_into().map_err(|_| {
            KeyRotationJournalError::Invalid("new public key has the wrong length".into())
        })?;
        if key_id_for_public_key(&key) != self.new_key_id {
            return Err(KeyRotationJournalError::Invalid(
                "new public key does not match its key id".into(),
            ));
        }
        Ok(key)
    }

    pub fn verify(&self) -> Result<(), KeyRotationJournalError> {
        if self.schema != JOURNAL_SCHEMA
            || self.install_id.trim().is_empty()
            || self.old_key_id.trim().is_empty()
            || self.new_key_id.trim().is_empty()
        {
            return Err(KeyRotationJournalError::Invalid(
                "journal schema or identifiers are invalid".into(),
            ));
        }
        let old_public = self.old_public_bytes()?;
        let _ = self.new_public_bytes()?;
        if self.operation == RotationOperation::Role
            && !matches!(
                self.role.as_deref(),
                Some("core" | "warden" | "anchor" | "sentinel")
            )
        {
            return Err(KeyRotationJournalError::Invalid(
                "role rotation journal has an invalid role".into(),
            ));
        }
        let Some(signature) = self.signature.as_deref() else {
            return Err(KeyRotationJournalError::Signature);
        };
        let signature = BASE64
            .decode(signature)
            .map_err(|_| KeyRotationJournalError::Signature)?;
        if signature.len() != 64 {
            return Err(KeyRotationJournalError::Signature);
        }
        let message = self.message()?;
        UnparsedPublicKey::new(&ED25519, old_public)
            .verify(&message, &signature)
            .map_err(|_| KeyRotationJournalError::Signature)?;
        if let Some(history) = &self.old_history
            && !key_history_signature_valid(history, &install_public_key_from_history(history)?)
        {
            return Err(KeyRotationJournalError::Invalid(
                "journal old history is not signed by its install key".into(),
            ));
        }
        Ok(())
    }
}

fn install_public_key_from_history(
    history: &CustosKeyHistory,
) -> Result<[u8; 32], KeyRotationJournalError> {
    history
        .install_keys
        .iter()
        .find(|record| record.status == vp_protocol::custos::CustosKeyStatus::Active)
        .and_then(|record| record.public_key_bytes())
        .ok_or_else(|| {
            KeyRotationJournalError::Invalid("old history has no active install key".into())
        })
}

#[allow(clippy::too_many_arguments)]
pub fn write_journal(
    layout: &RootLayout,
    record: &InstallRecord,
    operation: RotationOperation,
    role: Option<Role>,
    old_epoch: u64,
    new_epoch: u64,
    old_public: &[u8; 32],
    new_public: &[u8; 32],
    old_history: Option<CustosKeyHistory>,
    grace_secs: u64,
    signing_seed: [u8; 32],
    now_unix: i64,
    expected_uid: u32,
    ownership: &dyn Ownership,
) -> Result<(), KeyRotationJournalError> {
    let signer = MarkerKey::from_seed(signing_seed)?;
    let old_key_id = key_id_for_public_key(old_public);
    if signer.key_id() != old_key_id {
        return Err(KeyRotationJournalError::Invalid(
            "journal signer does not match the old key".into(),
        ));
    }
    let mut journal = PendingKeyRotation {
        schema: JOURNAL_SCHEMA.to_string(),
        operation,
        install_id: record.install_id.clone(),
        role: role.map(|role| role.as_str().to_string()),
        old_epoch,
        new_epoch,
        old_key_id,
        new_key_id: key_id_for_public_key(new_public),
        old_public: BASE64.encode(old_public),
        new_public: BASE64.encode(new_public),
        grace_secs,
        created_at_unix: now_unix,
        old_history,
        signature: None,
    };
    let message = journal.message()?;
    journal.signature = Some(signer.sign_bytes(&message));
    journal.verify()?;
    let bytes = serde_json::to_vec_pretty(&journal).map_err(KeyRotationJournalError::Json)?;
    atomic_write_file(
        &layout.pending_key_rotation(),
        &layout.state_dir(),
        &bytes,
        WriteSpec {
            mode: FILE_PRIVATE_MODE,
            uid: expected_uid,
            gid: 0,
            context: "write pending key rotation journal",
        },
        ownership,
    )
    .map_err(|error| KeyRotationJournalError::InstallWrite(error.to_string()))?;
    Ok(())
}

pub fn read_journal(
    layout: &RootLayout,
    expected_uid: u32,
) -> Result<Option<PendingKeyRotation>, KeyRotationJournalError> {
    let path = layout.pending_key_rotation();
    match fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(KeyRotationJournalError::Io { path, source });
        }
    }
    validate_existing_file(&path, expected_uid, FILE_PRIVATE_MODE)?;
    let bytes = fs::read(&path).map_err(|source| KeyRotationJournalError::Io {
        path: path.clone(),
        source,
    })?;
    let journal: PendingKeyRotation =
        serde_json::from_slice(&bytes).map_err(KeyRotationJournalError::Json)?;
    journal.verify()?;
    Ok(Some(journal))
}

pub fn clear_journal(layout: &RootLayout) -> Result<(), KeyRotationJournalError> {
    let path = layout.pending_key_rotation();
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(KeyRotationJournalError::Io { path, source }),
    }
}

/// Complete an interrupted install-key rotation. Returns `Completed` when the
/// new key/record are already published and the history was reconstructed;
/// `NotCommitted` when no key swap was observed (the journal is then removed).
pub fn recover_install_rotation(
    layout: &RootLayout,
    record: &InstallRecord,
    expected_uid: u32,
    now_unix: i64,
    ownership: &dyn Ownership,
) -> Result<RotationRecovery, KeyRotationJournalError> {
    let Some(journal) = read_journal(layout, expected_uid)? else {
        return Ok(RotationRecovery::NotCommitted);
    };
    if journal.operation != RotationOperation::Install {
        return Err(KeyRotationJournalError::Invalid(
            "pending journal is not an install-key rotation".into(),
        ));
    }
    if journal.install_id != record.install_id {
        return Err(KeyRotationJournalError::Invalid(
            "pending journal install id does not match the install record".into(),
        ));
    }
    let current = load_public_key(&layout.install_key_public(), expected_uid)?;
    let current_id = key_id_for_public_key(&current);
    if current_id == journal.old_key_id {
        // The public key still points at the old key. Inspect the seed: a seed
        // that was already replaced with the pending new key is a half-applied
        // interrupt, not an uncommitted rotation. Fail closed and retain the
        // journal instead of discarding the only record of the pending key.
        let seed = read_seed(&record.install_key_seed, expected_uid, 0o400)?;
        let seed_public = MarkerKey::from_seed(seed)?.public_key_bytes();
        let seed_id = key_id_for_public_key(&seed_public);
        if seed_id == journal.old_key_id {
            clear_journal(layout)?;
            return Ok(RotationRecovery::NotCommitted);
        }
        if seed_id == journal.new_key_id {
            return Err(KeyRotationJournalError::Invalid(
                "install seed was replaced with the pending new key but the public key is still old; journal retained for recovery".into(),
            ));
        }
        return Err(KeyRotationJournalError::Invalid(
            "install seed matches neither the old nor the pending new key; journal retained".into(),
        ));
    }
    if current_id != journal.new_key_id
        || record.install_key_id != journal.new_key_id
        || record.epoch != journal.new_epoch
    {
        return Err(KeyRotationJournalError::Invalid(
            "published install key/record does not match the pending rotation".into(),
        ));
    }
    let new_seed = read_seed(&record.install_key_seed, expected_uid, 0o400)?;
    let new_public = MarkerKey::from_seed(new_seed)?.public_key_bytes();
    if new_public != journal.new_public_bytes()? {
        return Err(KeyRotationJournalError::Invalid(
            "install seed does not match the pending new public key; journal retained".into(),
        ));
    }
    if let Ok(Some(history)) = crate::key_history::load(layout, expected_uid)
        && history.active_install_key_id() == Some(journal.new_key_id.as_str())
    {
        // The history rewrite committed; only the generation bind and journal
        // cleanup were lost.
        crate::key_history::bind_generation(layout, history.generation, expected_uid, ownership)?;
        clear_journal(layout)?;
        return Ok(RotationRecovery::Completed {
            old_key_id: journal.old_key_id,
            new_key_id: journal.new_key_id,
        });
    }
    let old_public = journal.old_public_bytes()?;
    let old_history = journal.old_history.clone().ok_or_else(|| {
        KeyRotationJournalError::Invalid(
            "pending rotation has no old key history to complete".into(),
        )
    })?;
    let history = crate::key_history::rotate_install_key(
        layout,
        record,
        Some(old_history),
        &old_public,
        [0u8; 32],
        &new_public,
        new_seed,
        journal.grace_secs,
        expected_uid,
        now_unix,
        ownership,
    )?;
    crate::key_history::bind_generation(layout, history.generation, expected_uid, ownership)?;
    clear_journal(layout)?;
    Ok(RotationRecovery::Completed {
        old_key_id: journal.old_key_id,
        new_key_id: journal.new_key_id,
    })
}

/// Complete an interrupted role-key rotation.
pub fn recover_role_rotation(
    layout: &RootLayout,
    record: &InstallRecord,
    expected_role: Role,
    role_uid_override: Option<u32>,
    expected_uid: u32,
    now_unix: i64,
    ownership: &dyn Ownership,
) -> Result<RotationRecovery, KeyRotationJournalError> {
    let Some(journal) = read_journal(layout, expected_uid)? else {
        return Ok(RotationRecovery::NotCommitted);
    };
    if journal.operation != RotationOperation::Role {
        return Err(KeyRotationJournalError::Invalid(
            "pending journal is not a role-key rotation".into(),
        ));
    }
    if journal.install_id != record.install_id {
        return Err(KeyRotationJournalError::Invalid(
            "pending journal install id does not match the install record".into(),
        ));
    }
    let role = journal
        .role
        .as_deref()
        .and_then(|value| match value {
            "core" => Some(Role::Core),
            "warden" => Some(Role::Warden),
            "anchor" => Some(Role::Anchor),
            "sentinel" => Some(Role::Sentinel),
            _ => None,
        })
        .ok_or_else(|| KeyRotationJournalError::Invalid("unknown journal role".into()))?;
    if role != expected_role {
        return Err(KeyRotationJournalError::Invalid(format!(
            "pending key rotation journal is for role {} but recovery was requested for {}",
            role.as_str(),
            expected_role.as_str()
        )));
    }
    let installed = record
        .role(role)
        .ok_or_else(|| KeyRotationJournalError::Invalid("role is not installed".into()))?;
    let current = load_public_key(&installed.public_key_path, expected_uid)?;
    let current_id = key_id_for_public_key(&current);
    if current_id == journal.old_key_id {
        let role_uid = role_uid_override.unwrap_or(installed.uid);
        let seed = read_seed(&installed.private_key_path, role_uid, 0o400)?;
        let seed_public = crate::intent::Ed25519Signer::from_seed(role, seed)
            .map_err(|_| KeyRotationJournalError::Invalid("role seed is invalid".into()))?
            .public_key_bytes();
        let seed_id = key_id_for_public_key(&seed_public);
        if seed_id == journal.old_key_id {
            clear_journal(layout)?;
            return Ok(RotationRecovery::NotCommitted);
        }
        if seed_id == journal.new_key_id {
            return Err(KeyRotationJournalError::Invalid(
                "role seed was replaced with the pending new key but the public key is still old; journal retained for recovery".into(),
            ));
        }
        return Err(KeyRotationJournalError::Invalid(
            "role seed matches neither the old nor the pending new key; journal retained".into(),
        ));
    }
    if current_id != journal.new_key_id {
        return Err(KeyRotationJournalError::Invalid(
            "installed role key does not match the pending rotation".into(),
        ));
    }
    let new_public = journal.new_public_bytes()?;
    let role_uid = role_uid_override.unwrap_or(installed.uid);
    let installed_seed = read_seed(&installed.private_key_path, role_uid, 0o400)?;
    let installed_seed_public = crate::intent::Ed25519Signer::from_seed(role, installed_seed)
        .map_err(|_| KeyRotationJournalError::Invalid("role seed is invalid".into()))?
        .public_key_bytes();
    if installed_seed_public != new_public {
        return Err(KeyRotationJournalError::Invalid(
            "installed role seed does not match the pending new public key; journal retained"
                .into(),
        ));
    }
    let history = crate::key_history::load(layout, expected_uid)?;
    let already = history
        .as_ref()
        .and_then(|history| history.active_role_key_id(role.as_str()))
        == Some(journal.new_key_id.as_str());
    if !already {
        let install_seed = read_seed(&record.install_key_seed, expected_uid, 0o400)?;
        crate::key_history::rotate_role(
            layout,
            record,
            install_seed,
            role,
            &new_public,
            journal.grace_secs,
            expected_uid,
            now_unix,
            ownership,
        )?;
    }
    let latest = crate::key_history::load(layout, expected_uid)?
        .ok_or_else(|| KeyRotationJournalError::Invalid("key history is missing".into()))?;
    crate::key_history::bind_generation(layout, latest.generation, expected_uid, ownership)?;
    clear_journal(layout)?;
    Ok(RotationRecovery::Completed {
        old_key_id: journal.old_key_id,
        new_key_id: journal.new_key_id,
    })
}
