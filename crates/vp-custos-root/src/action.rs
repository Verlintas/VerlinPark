//! Root-side scoped daemon actions: verify the 2-of-3 intent, sign a
//! short-lived install-key attestation, publish the public keys, and call the
//! daemon's single `custos.action.apply` method.
//!
//! L2a `RPR-01` reclaims one expired runtime lease. L2b `RPR-02` releases one
//! exact stale plan-task claim and `RPR-04` replays/repairs covered projections
//! of one quiescent session. L2c `RPR-06` removes one stale daemon-owned
//! session scratch and `RPR-07` restarts one policy-enabled supervised process.
//! L2d `RPR-03` reattaches one interrupted top-level run under `auto_resume`
//! and `RPR-05` requeues one interrupted/transient plan task under the retry
//! cap. L3a `CTN-01`/`CTN-02` request cooperative session pause/preempt through
//! the existing operator paths. The root executor enforces the quorum and
//! carries the signed intent through the RPC; the daemon verifies the Advanced
//! marker, the install-key attestation, and the carried 2-of-3 role quorum
//! independently (ADR-0258).
//!
//! The local SELFTEST-01 executor path is untouched. This module never opens
//! the VerlinPark database and never mutates daemon state directly.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::Serialize;
use serde_json::json;
use thiserror::Error;

use vp_protocol::custos::{
    ACTION_ATTESTATION_SCHEMA, CUSTOS_ACTION_CTN_01, CUSTOS_ACTION_CTN_02, CUSTOS_ACTION_CTN_03,
    CUSTOS_ACTION_CTN_04, CUSTOS_ACTION_CTN_05, CUSTOS_ACTION_CTN_06, CUSTOS_ACTION_CTN_07,
    CUSTOS_ACTION_REC_01, CUSTOS_ACTION_REC_02, CUSTOS_ACTION_REC_03, CUSTOS_ACTION_REC_04,
    CUSTOS_ACTION_RPR_01, CUSTOS_ACTION_RPR_02, CUSTOS_ACTION_RPR_03, CUSTOS_ACTION_RPR_04,
    CUSTOS_ACTION_RPR_05, CUSTOS_ACTION_RPR_06, CUSTOS_ACTION_RPR_07, CUSTOS_ACTION_SELF_04,
    CustosActionApplyParams, CustosActionAttestation, CustosActionReceipt, CustosActionTarget,
    DAEMON_POSTCONDITION_RESTART_REQUESTED, DAEMON_POSTCONDITION_RESTORE_SWAPPED,
    DAEMON_POSTCONDITION_SAFE_MODE, DAEMON_POSTCONDITION_SESSIONS_STOP_REQUESTED,
    GUI_POSTCONDITION_RELEASED, MAX_ACTION_TARGET_JSON_BYTES,
    MERGE_ENTRY_POSTCONDITION_QUARANTINED, PROCESS_POSTCONDITION_RESTART_SCHEDULED,
    PROCESS_POSTCONDITION_STOPPED, PROJECT_POSTCONDITION_DISPATCH_FROZEN,
    PROJECT_POSTCONDITION_SAFE_MODE, PROJECTION_POSTCONDITION_CONSISTENT,
    PROJECTION_POSTCONDITION_REPAIRED, RUN_POSTCONDITION_RESUMED, SCRATCH_POSTCONDITION_ABSENT,
    SCRATCH_POSTCONDITION_CLEANED, SERVICE_POSTCONDITION_RESTART_REQUESTED,
    SESSION_POSTCONDITION_PAUSE_REQUESTED, SESSION_POSTCONDITION_PREEMPT_REQUESTED,
    SESSION_POSTCONDITION_PREEMPTED, TASK_POSTCONDITION_PENDING, TASK_POSTCONDITION_RETRY_QUEUED,
    WORKTREE_POSTCONDITION_QUARANTINED,
};
use vp_protocol::discovery::Discovery;

use crate::audit::{AuditEvent, AuditRecord, append_audit};
use crate::canonical::{canonical_json, sha256_hex};
use crate::daemon_client::{ActionClientError, DaemonTransport, call_apply};
use crate::executor::RootAction;
use crate::installer::InstallRecord;
use crate::intent::{IntentPayload, IntentVerifier, Role, SignedIntent, VerifiedIntent};
use crate::layout::{
    DIR_ROOT_MODE, FILE_PRIVATE_MODE, LayoutError, RootLayout, validate_existing_dir,
};
use crate::marker::{MarkerError, MarkerKey, load_public_key, read_seed, write_public_key_owned};
use crate::runner::{CommandRequest, CommandRunner};
use crate::runtime::{RuntimeError, load_trust_store_at};

/// Short attestation lifetime. It is additionally capped by the intent expiry.
pub const ACTION_ATTESTATION_TTL_SECS: i64 = 120;
/// Bound on the daemon discovery file.
pub const MAX_DISCOVERY_BYTES: u64 = 16 * 1024;

/// Successful root action evidence.
#[derive(Debug)]
pub struct ActionOutcome {
    pub receipt: CustosActionReceipt,
    pub attestation: CustosActionAttestation,
    pub audit: AuditRecord,
    pub published_keys: PathBuf,
    pub receipt_sha256: String,
}

/// Parse a bounded target JSON document and reject unknown fields. Runtime
/// lease targets keep the original bare shape; session targets carry
/// `kind: "session"`.
pub fn parse_target_json(text: &str) -> Result<CustosActionTarget, ActionError> {
    if text.len() > MAX_ACTION_TARGET_JSON_BYTES {
        return Err(ActionError::Target("target JSON is too large".into()));
    }
    let target: CustosActionTarget =
        serde_json::from_str(text).map_err(|error| ActionError::Target(error.to_string()))?;
    target.validate().map_err(ActionError::Target)?;
    Ok(target)
}

/// Verify the signed intent against the exact action target. Returns the
/// verified payload and target hash; it performs no signing or IO beyond the
/// root-owned trust store.
pub fn verify_action_intent(
    layout: &RootLayout,
    expected_uid: u32,
    record: &InstallRecord,
    signed: &SignedIntent,
    target: &CustosActionTarget,
    now_unix: i64,
) -> Result<(String, VerifiedIntent), ActionError> {
    let action = RootAction::from_id(&signed.payload.action_id)
        .ok_or_else(|| ActionError::UnsupportedAction(signed.payload.action_id.clone()))?;
    if !action.is_daemon_action() && !action.is_local_action() {
        return Err(ActionError::UnsupportedAction(action.id().to_string()));
    }
    if !action.accepts_target(target) {
        return Err(ActionError::Target(format!(
            "action {} requires a {} target",
            action.id(),
            match action {
                RootAction::Rpr01 => "runtime lease",
                RootAction::Rpr02 => "plan-task claim",
                RootAction::Rpr03 => "session run",
                RootAction::Rpr04 | RootAction::Rpr06 | RootAction::Ctn01 | RootAction::Ctn02 => {
                    "session"
                }
                RootAction::Rpr05 => "plan-task retry",
                RootAction::Rpr07 | RootAction::Ctn03 => "supervised process",
                RootAction::Ctn04 => "worktree",
                RootAction::Ctn05 => "merge entry",
                RootAction::Ctn06 => "project dispatch",
                RootAction::Rec03 => "project dispatch or daemon",
                RootAction::Rec04 => "daemon",
                RootAction::Rec01 => "daemon",
                RootAction::Rec02 => "daemon",
                RootAction::Self04 => "CUSTOS service",
                RootAction::Ctn07 => "GUI lease",
                RootAction::Selftest01 => "self-test",
            }
        )));
    }
    target.validate().map_err(ActionError::Target)?;
    let install_public = load_public_key(&layout.install_key_public(), expected_uid)?;
    if crate::intent::key_id_for_public_key(&install_public) != record.install_key_id {
        return Err(ActionError::InstallKeyMismatch);
    }
    if layout.read_epoch(expected_uid)? != record.epoch {
        return Err(ActionError::Target(
            "install record epoch does not match the root epoch file".into(),
        ));
    }
    if action == RootAction::Rec02 {
        return Err(ActionError::Target(
            "REC-02 requires restore parameter binding via verify_restore_intent".into(),
        ));
    }
    if action == RootAction::Rec01 {
        return Err(ActionError::Target(
            "REC-01 requires owner uid binding via daemon_restart_target_hash".into(),
        ));
    }
    let target_hash = target
        .target_hash_for_action(action.id())
        .map_err(|error| ActionError::Canonical(error.to_string()))?;
    verify_action_intent_with_hash(
        layout,
        expected_uid,
        record,
        signed,
        target,
        &target_hash,
        now_unix,
    )
}

fn verify_action_intent_with_hash(
    layout: &RootLayout,
    expected_uid: u32,
    record: &InstallRecord,
    signed: &SignedIntent,
    target: &CustosActionTarget,
    expected_hash: &str,
    now_unix: i64,
) -> Result<(String, VerifiedIntent), ActionError> {
    let action = RootAction::from_id(&signed.payload.action_id)
        .ok_or_else(|| ActionError::UnsupportedAction(signed.payload.action_id.clone()))?;
    if !action.is_daemon_action() && !action.is_local_action() {
        return Err(ActionError::UnsupportedAction(action.id().to_string()));
    }
    if !action.accepts_target(target) {
        return Err(ActionError::Target(format!(
            "action {} requires a compatible target",
            action.id()
        )));
    }
    target.validate().map_err(ActionError::Target)?;
    let trust = load_trust_store_at(
        layout,
        expected_uid,
        Some(record.install_id.as_str()),
        now_unix,
    )?;
    let verifier = IntentVerifier::new(trust, record.epoch, expected_hash.to_string())?;
    let verified = verifier.verify(signed, now_unix)?;
    if verified.payload.action_id != action.id() {
        return Err(ActionError::UnsupportedAction(
            verified.payload.action_id.clone(),
        ));
    }
    Ok((expected_hash.to_string(), verified))
}

/// Canonical commitment for every L4 REC-02 restore input. The signed intent
/// target hash must equal this value; the restore executor uses only the bound
/// parameters, so swapping any path, artifact, snapshot, passphrase source,
/// keyring, data directory, or owner uid fails before any root side effect.
#[derive(Serialize)]
struct RestoreBinding<'a> {
    schema: &'static str,
    action_id: &'static str,
    target_hash: String,
    owner_uid: u32,
    data_dir: String,
    vp_binary: String,
    vp_binary_sha256: String,
    plist: String,
    plist_sha256: String,
    backup_zip: Option<String>,
    backup_zip_sha256: Option<String>,
    repository: Option<String>,
    repository_sha256: Option<String>,
    snapshot: Option<&'a str>,
    passphrase_file: Option<String>,
    passphrase_file_sha256: Option<String>,
    keyring_dir: Option<String>,
}

fn canonical_existing_path(path: &Path, label: &str) -> Result<String, ActionError> {
    if path.to_str().is_none() {
        return Err(ActionError::Target(format!(
            "REC-02 {label} path is not UTF-8"
        )));
    }
    if !path.is_absolute() {
        return Err(ActionError::Target(format!(
            "REC-02 {label} path must be absolute"
        )));
    }
    let canonical = fs::canonicalize(path).map_err(|error| {
        ActionError::Target(format!("REC-02 {label} path is unavailable: {error}"))
    })?;
    canonical
        .to_str()
        .map(ToString::to_string)
        .ok_or_else(|| ActionError::Target(format!("REC-02 {label} path is not UTF-8")))
}

fn file_sha256(path: &Path) -> Result<String, ActionError> {
    let bytes = fs::read(path).map_err(|source| ActionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(sha256_hex(&bytes))
}

/// Compute the signed target commitment for a REC-02 restore request.
pub fn restore_target_hash(
    target: &CustosActionTarget,
    request: &RestoreRequest,
    owner_uid: u32,
) -> Result<String, ActionError> {
    let base_hash = target
        .target_hash_for_action(CUSTOS_ACTION_REC_02)
        .map_err(|error| ActionError::Canonical(error.to_string()))?;
    let binding = RestoreBinding {
        schema: "verlinpark.custos_rec02_restore/v1",
        action_id: CUSTOS_ACTION_REC_02,
        target_hash: base_hash,
        owner_uid,
        data_dir: canonical_existing_path(&request.data_dir, "data dir")?,
        vp_binary: canonical_existing_path(&request.vp_binary, "vp binary")?,
        vp_binary_sha256: file_sha256(&request.vp_binary)?,
        plist: canonical_existing_path(&request.plist, "plist")?,
        plist_sha256: file_sha256(&request.plist)?,
        backup_zip: match &request.backup_zip {
            Some(path) => Some(canonical_existing_path(path, "backup zip")?),
            None => None,
        },
        backup_zip_sha256: match &request.backup_zip {
            Some(path) => Some(file_sha256(path)?),
            None => None,
        },
        repository: match &request.repository {
            Some(path) => Some(canonical_existing_path(path, "repository")?),
            None => None,
        },
        repository_sha256: match &request.repository {
            Some(path) => Some(directory_sha256(path)?),
            None => None,
        },
        snapshot: request.snapshot.as_deref(),
        passphrase_file: match &request.passphrase_file {
            Some(path) => Some(canonical_existing_path(path, "passphrase file")?),
            None => None,
        },
        passphrase_file_sha256: match &request.passphrase_file {
            Some(path) => Some(file_sha256(path)?),
            None => None,
        },
        keyring_dir: match &request.keyring_dir {
            Some(path) => Some(canonical_existing_path(path, "keyring dir")?),
            None => None,
        },
    };
    let bytes = canonical_json(&binding)?;
    let mut message = Vec::with_capacity(27 + bytes.len());
    message.extend_from_slice(b"VP-CUSTOS-REC02-BINDING-V1\0");
    message.extend_from_slice(&bytes);
    Ok(sha256_hex(&message))
}

fn validate_restore_target(
    _layout: &RootLayout,
    _expected_uid: u32,
    target: &CustosActionTarget,
) -> Result<(), ActionError> {
    let CustosActionTarget::Daemon(_) = target else {
        return Err(ActionError::Target(
            "REC-02 requires a daemon target".into(),
        ));
    };
    target.validate().map_err(ActionError::Target)
}

fn require_no_symlink(
    path: &Path,
    label: &str,
    expect_dir: bool,
) -> Result<fs::Metadata, ActionError> {
    let metadata = fs::symlink_metadata(path).map_err(|source| ActionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if metadata.file_type().is_symlink() {
        return Err(ActionError::Target(format!(
            "REC-02 {label} must not be a symlink"
        )));
    }
    if expect_dir && !metadata.is_dir() {
        return Err(ActionError::Target(format!(
            "REC-02 {label} must be a directory"
        )));
    }
    if !expect_dir && !metadata.is_file() {
        return Err(ActionError::Target(format!(
            "REC-02 {label} must be a regular file"
        )));
    }
    Ok(metadata)
}

fn validate_restore_request(request: &RestoreRequest) -> Result<(), ActionError> {
    require_no_symlink(&request.data_dir, "data dir", true)?;
    if request.backup_zip.is_some() == request.repository.is_some() {
        return Err(ActionError::Target(
            "REC-02 requires exactly one of backup zip or repository".into(),
        ));
    }
    if let Some(zip) = &request.backup_zip {
        require_no_symlink(zip, "backup zip", false)?;
    }
    if let Some(repository) = &request.repository {
        require_no_symlink(repository, "repository", true)?;
        let Some(passphrase) = &request.passphrase_file else {
            return Err(ActionError::Target(
                "REC-02 repository restore requires a passphrase file".into(),
            ));
        };
        require_no_symlink(passphrase, "passphrase file", false)?;
        if request
            .snapshot
            .as_deref()
            .is_none_or(|value| value.trim().is_empty())
        {
            return Err(ActionError::Target(
                "REC-02 repository restore requires a snapshot id".into(),
            ));
        }
    }
    if let Some(keyring) = &request.keyring_dir {
        require_no_symlink(keyring, "keyring dir", true)?;
    }
    Ok(())
}

fn directory_sha256(path: &Path) -> Result<String, ActionError> {
    let metadata = fs::symlink_metadata(path).map_err(|source| ActionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(ActionError::Target(
            "REC-02 repository must be a regular directory".into(),
        ));
    }
    let mut entries: Vec<(String, String, u64)> = Vec::new();
    let mut stack = vec![path.to_path_buf()];
    let mut visited = 0usize;
    while let Some(dir) = stack.pop() {
        let mut children: Vec<_> = fs::read_dir(&dir)
            .map_err(|source| ActionError::Io {
                path: dir.clone(),
                source,
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|source| ActionError::Io {
                path: dir.clone(),
                source,
            })?;
        children.sort_by_key(|entry| entry.file_name());
        for entry in children {
            visited += 1;
            if visited > 100_000 {
                return Err(ActionError::Target(
                    "REC-02 repository has too many entries to bind".into(),
                ));
            }
            let entry_path = entry.path();
            let rel = entry_path
                .strip_prefix(path)
                .ok()
                .and_then(|p| p.to_str())
                .ok_or_else(|| ActionError::Target("REC-02 repository path is not UTF-8".into()))?
                .to_string();
            let metadata = fs::symlink_metadata(&entry_path).map_err(|source| ActionError::Io {
                path: entry_path.clone(),
                source,
            })?;
            if metadata.file_type().is_symlink() {
                entries.push((rel, "symlink".to_string(), 0));
            } else if metadata.is_dir() {
                entries.push((rel, "dir".to_string(), 0));
                stack.push(entry_path);
            } else if metadata.is_file() {
                if metadata.len() > 16 * 1024 * 1024 {
                    return Err(ActionError::Target(
                        "REC-02 repository entry is too large to bind".into(),
                    ));
                }
                entries.push((rel, file_sha256(&entry_path)?, metadata.len()));
            } else {
                entries.push((rel, "other".to_string(), 0));
            }
        }
    }
    entries.sort();
    let bytes = canonical_json(&entries)?;
    Ok(sha256_hex(&bytes))
}

/// Canonical commitment for REC-01, binding the daemon LaunchAgent owner uid.
pub fn daemon_restart_target_hash(
    target: &CustosActionTarget,
    owner_uid: u32,
) -> Result<String, ActionError> {
    let base_hash = target
        .target_hash_for_action(CUSTOS_ACTION_REC_01)
        .map_err(|error| ActionError::Canonical(error.to_string()))?;
    let bytes = canonical_json(&json!({
        "schema": "verlinpark.custos_rec01_daemon_restart/v1",
        "action_id": CUSTOS_ACTION_REC_01,
        "target_hash": base_hash,
        "owner_uid": owner_uid,
    }))?;
    let mut message = Vec::with_capacity(26 + bytes.len());
    message.extend_from_slice(b"VP-CUSTOS-REC01-BINDING-V1\0");
    message.extend_from_slice(&bytes);
    Ok(sha256_hex(&message))
}

/// Verify a REC-02 intent against its canonical restore parameter binding.
#[allow(clippy::too_many_arguments)]
pub fn verify_restore_intent(
    layout: &RootLayout,
    expected_uid: u32,
    record: &InstallRecord,
    signed: &SignedIntent,
    target: &CustosActionTarget,
    request: &RestoreRequest,
    owner_uid: u32,
    now_unix: i64,
) -> Result<(String, VerifiedIntent), ActionError> {
    if signed.payload.action_id != CUSTOS_ACTION_REC_02 {
        return Err(ActionError::UnsupportedAction(
            signed.payload.action_id.clone(),
        ));
    }
    validate_restore_target(layout, expected_uid, target)?;
    validate_restore_request(request)?;
    let binding_hash = restore_target_hash(target, request, owner_uid)?;
    verify_action_intent_with_hash(
        layout,
        expected_uid,
        record,
        signed,
        target,
        &binding_hash,
        now_unix,
    )
}

/// Build and sign the install-key attestation. The seed is read with the
/// executor's expected uid and 0400 mode and never leaves this function.
pub fn sign_action_attestation(
    layout: &RootLayout,
    expected_uid: u32,
    record: &InstallRecord,
    payload: &IntentPayload,
    target_hash: &str,
    signed: &SignedIntent,
    now_unix: i64,
) -> Result<CustosActionAttestation, ActionError> {
    let seed = read_seed(&layout.install_key_seed(), expected_uid, 0o400)?;
    let key = MarkerKey::from_seed(seed)?;
    if key.key_id() != record.install_key_id {
        return Err(ActionError::InstallKeyMismatch);
    }
    let intent_hash = sha256_hex(&canonical_json(signed)?);
    let expires_at_unix = now_unix
        .saturating_add(ACTION_ATTESTATION_TTL_SECS)
        .min(payload.expires_at_unix);
    if expires_at_unix <= now_unix {
        return Err(ActionError::IntentExpired);
    }
    let mut attestation = CustosActionAttestation {
        schema: ACTION_ATTESTATION_SCHEMA.to_string(),
        install_id: record.install_id.clone(),
        action_id: payload.action_id.clone(),
        intent_id: payload.intent_id.clone(),
        intent_hash,
        target_hash: target_hash.to_string(),
        epoch: record.epoch,
        issued_at_unix: now_unix,
        expires_at_unix,
        key_id: key.key_id().to_string(),
        signature: None,
    };
    let message = attestation
        .signing_message()
        .map_err(|error| ActionError::Canonical(error.to_string()))?;
    attestation.signature = Some(key.sign_bytes(&message));
    Ok(attestation)
}

/// Publish `keys/<role>.pub` and `keys/install.pub` to
/// `public/keys/` with a 0755 directory and atomic 0444 files.
pub fn publish_public_keys(layout: &RootLayout, expected_uid: u32) -> Result<PathBuf, ActionError> {
    let dir = layout.public_keys_dir();
    match fs::symlink_metadata(&dir) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(LayoutError::Symlink(dir).into());
            }
            validate_existing_dir(&dir, expected_uid, DIR_ROOT_MODE)?;
            fs::set_permissions(&dir, fs::Permissions::from_mode(DIR_ROOT_MODE)).map_err(
                |source| ActionError::Io {
                    path: dir.clone(),
                    source,
                },
            )?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut builder = DirBuilder::new();
            builder.mode(DIR_ROOT_MODE);
            builder.create(&dir).map_err(|source| ActionError::Io {
                path: dir.clone(),
                source,
            })?;
            fs::set_permissions(&dir, fs::Permissions::from_mode(DIR_ROOT_MODE)).map_err(
                |source| ActionError::Io {
                    path: dir.clone(),
                    source,
                },
            )?;
        }
        Err(source) => {
            return Err(ActionError::Io {
                path: dir.clone(),
                source,
            });
        }
    }

    let install = load_public_key(&layout.install_key_public(), expected_uid)?;
    write_public_key_owned(
        &layout.published_install_key_public(),
        &install,
        expected_uid,
    )?;
    for role in crate::intent::Role::ALL {
        let public = load_public_key(&layout.public_key_file(role), expected_uid)?;
        write_public_key_owned(&layout.published_role_key(role), &public, expected_uid)?;
    }
    Ok(dir)
}

/// Read and validate the daemon discovery file without following symlinks.
/// The expected owner is taken from the data directory itself for legacy
/// callers; callers that know the daemon uid must use
/// [`read_discovery_for_owner`]. The token is returned only to the caller and
/// is never formatted.
pub fn read_discovery(data_dir: &Path) -> Result<Discovery, ActionError> {
    let metadata = fs::symlink_metadata(data_dir).map_err(|source| ActionError::Io {
        path: data_dir.to_path_buf(),
        source,
    })?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
        return Err(ActionError::Discovery(
            "data directory is not a regular directory".into(),
        ));
    }
    let expected_uid = metadata.uid();
    read_discovery_for_owner(data_dir, expected_uid)
}

/// Read and validate the daemon discovery file for an explicit daemon owner.
/// The data directory, its `run/` directory, and `daemon.json` must all be
/// non-symlinks owned by `expected_uid`; the data and run directories must not
/// be group/other writable; and the discovery file must be a private regular
/// file. This checks filesystem ownership, not endpoint identity: a process
/// running as the expected daemon UID can still replace discovery.
pub fn read_discovery_for_owner(
    data_dir: &Path,
    expected_uid: u32,
) -> Result<Discovery, ActionError> {
    if !data_dir.is_absolute()
        || data_dir == Path::new("/")
        || data_dir
            .components()
            .any(|component| component == std::path::Component::ParentDir)
    {
        return Err(ActionError::Discovery(
            "data directory must be an absolute path without parent traversal".into(),
        ));
    }
    crate::layout::validate_parent_components(data_dir)?;
    let dir_meta = fs::symlink_metadata(data_dir).map_err(|source| ActionError::Io {
        path: data_dir.to_path_buf(),
        source,
    })?;
    if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
        return Err(ActionError::Discovery(
            "data directory is not a regular directory".into(),
        ));
    }
    if dir_meta.uid() != expected_uid {
        return Err(ActionError::Discovery(format!(
            "data directory owner {} does not match expected daemon uid {expected_uid}",
            dir_meta.uid()
        )));
    }
    if dir_meta.mode() & 0o022 != 0 {
        return Err(ActionError::Discovery(
            "data directory is group/other writable".into(),
        ));
    }
    let run_dir = data_dir.join("run");
    let run_meta = fs::symlink_metadata(&run_dir).map_err(|source| ActionError::Io {
        path: run_dir.clone(),
        source,
    })?;
    if run_meta.file_type().is_symlink() || !run_meta.file_type().is_dir() {
        return Err(ActionError::Discovery(
            "discovery run directory is not a regular directory".into(),
        ));
    }
    if run_meta.uid() != expected_uid {
        return Err(ActionError::Discovery(format!(
            "discovery run directory owner {} does not match expected daemon uid {expected_uid}",
            run_meta.uid()
        )));
    }
    if run_meta.mode() & 0o022 != 0 {
        return Err(ActionError::Discovery(
            "discovery run directory is group/other writable".into(),
        ));
    }
    let path = run_dir.join("daemon.json");
    let metadata = fs::symlink_metadata(&path).map_err(|source| ActionError::Io {
        path: path.clone(),
        source,
    })?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(ActionError::Discovery(
            "discovery path is not a regular file".into(),
        ));
    }
    if metadata.uid() != expected_uid {
        return Err(ActionError::Discovery(format!(
            "discovery file owner {} does not match expected daemon uid {expected_uid}",
            metadata.uid()
        )));
    }
    if metadata.len() > MAX_DISCOVERY_BYTES {
        return Err(ActionError::Discovery("discovery file is too large".into()));
    }
    if metadata.mode() & 0o077 != 0 {
        return Err(ActionError::Discovery(
            "discovery file is readable by group/other".into(),
        ));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(if cfg!(target_os = "macos") {
            0x0100
        } else {
            0x20000
        })
        .open(&path)
        .map_err(|source| ActionError::Io {
            path: path.clone(),
            source,
        })?;
    let opened = file.metadata().map_err(|source| ActionError::Io {
        path: path.clone(),
        source,
    })?;
    if !opened.is_file()
        || opened.uid() != expected_uid
        || opened.mode() & 0o077 != 0
        || opened.dev() != metadata.dev()
        || opened.ino() != metadata.ino()
    {
        return Err(ActionError::Discovery(
            "discovery file changed while opening".into(),
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_DISCOVERY_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| ActionError::Io {
            path: path.clone(),
            source,
        })?;
    if bytes.len() as u64 > MAX_DISCOVERY_BYTES {
        return Err(ActionError::Discovery("discovery file is too large".into()));
    }
    let discovery: Discovery = serde_json::from_slice(&bytes)
        .map_err(|error| ActionError::Discovery(error.to_string()))?;
    if discovery.token.is_empty() || discovery.port == 0 {
        return Err(ActionError::Discovery(
            "discovery is missing a token or port".into(),
        ));
    }
    Ok(discovery)
}

fn protocol_role(role: Role) -> vp_protocol::custos::CustosIntentRole {
    match role {
        Role::Core => vp_protocol::custos::CustosIntentRole::Core,
        Role::Warden => vp_protocol::custos::CustosIntentRole::Warden,
        Role::Anchor => vp_protocol::custos::CustosIntentRole::Anchor,
        Role::Sentinel => vp_protocol::custos::CustosIntentRole::Sentinel,
    }
}

/// Carry the root-signed intent through the daemon RPC so the daemon can
/// verify the role quorum independently of the root executor.
fn protocol_intent(signed: &SignedIntent) -> vp_protocol::custos::CustosSignedIntent {
    vp_protocol::custos::CustosSignedIntent {
        schema: signed.schema.clone(),
        payload: vp_protocol::custos::CustosIntentPayload {
            version: signed.payload.version,
            intent_id: signed.payload.intent_id.clone(),
            action_id: signed.payload.action_id.clone(),
            epoch: signed.payload.epoch,
            issued_at_unix: signed.payload.issued_at_unix,
            expires_at_unix: signed.payload.expires_at_unix,
            target_hash: signed.payload.target_hash.clone(),
            nonce: signed.payload.nonce.clone(),
        },
        signatures: signed
            .signatures
            .iter()
            .map(|signature| vp_protocol::custos::CustosRoleSignature {
                role: protocol_role(signature.role),
                key_id: signature.key_id.clone(),
                signature: signature.signature.clone(),
            })
            .collect(),
    }
}

#[derive(Clone, Debug)]
pub struct LocalActionOutcome {
    pub receipt: CustosActionReceipt,
    pub audit: AuditRecord,
    pub receipt_sha256: String,
}

pub(crate) struct LocalReservation {
    pub(crate) receipt_path: PathBuf,
    pub(crate) replay_path: PathBuf,
    pub(crate) receipt_file_name: String,
}

fn local_reserve(
    layout: &RootLayout,
    expected_uid: u32,
    signed: &SignedIntent,
    action_id: &str,
    target_hash: &str,
    now_unix: i64,
) -> Result<LocalReservation, ActionError> {
    layout.validate(expected_uid, true)?;
    let replay_path = layout.replay_file(&signed.payload.intent_id);
    match fs::symlink_metadata(&replay_path) {
        Ok(_) => return Err(ActionError::Replay(signed.payload.intent_id.clone())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(ActionError::Io {
                path: replay_path,
                source,
            });
        }
    }
    let marker = canonical_json(&json!({
        "schema": "verlinpark.custos_local_action_reservation/v1",
        "intent_id": signed.payload.intent_id,
        "action_id": action_id,
        "target_hash": target_hash,
        "expires_at_unix": signed.payload.expires_at_unix,
        "created_at_unix": now_unix,
    }))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_PRIVATE_MODE)
        .open(&replay_path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                ActionError::Replay(signed.payload.intent_id.clone())
            } else {
                ActionError::Io {
                    path: replay_path.clone(),
                    source: error,
                }
            }
        })?;
    file.set_permissions(fs::Permissions::from_mode(FILE_PRIVATE_MODE))
        .map_err(|source| ActionError::Io {
            path: replay_path.clone(),
            source,
        })?;
    file.write_all(&marker)
        .and_then(|()| file.sync_all())
        .map_err(|source| ActionError::Io {
            path: replay_path.clone(),
            source,
        })?;
    drop(file);
    let receipt_path = layout.receipt_file(&signed.payload.intent_id);
    if fs::symlink_metadata(&receipt_path).is_ok() {
        let _ = fs::remove_file(&replay_path);
        return Err(ActionError::Replay(signed.payload.intent_id.clone()));
    }
    let receipt_file_name = receipt_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| signed.payload.intent_id.clone());
    Ok(LocalReservation {
        receipt_path,
        replay_path,
        receipt_file_name,
    })
}

fn write_new_private_file(path: &Path, bytes: &[u8]) -> Result<(), ActionError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_PRIVATE_MODE)
        .open(path)
        .map_err(|source| ActionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    file.set_permissions(fs::Permissions::from_mode(FILE_PRIVATE_MODE))
        .map_err(|source| ActionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|source| ActionError::Io {
            path: path.to_path_buf(),
            source,
        })
}

fn rewrite_private_file(path: &Path, bytes: &[u8]) -> Result<(), ActionError> {
    let parent = path
        .parent()
        .ok_or_else(|| ActionError::Target("receipt has no parent".into()))?;
    let temp = parent.join(format!(
        ".local-receipt-{}-{}.tmp",
        std::process::id(),
        LOCAL_RANDOM.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> Result<(), ActionError> {
        write_new_private_file(&temp, bytes)?;
        fs::rename(&temp, path).map_err(|source| ActionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn local_abort_unstarted(layout: &RootLayout, reservation: &LocalReservation) {
    let _ = fs::remove_file(&reservation.receipt_path);
    let _ = fs::remove_file(&reservation.replay_path);
    let _ = layout;
}

#[allow(clippy::too_many_arguments)]
fn local_start(
    layout: &RootLayout,
    expected_uid: u32,
    reservation: &LocalReservation,
    receipt: &CustosActionReceipt,
    audit_kind: &str,
    action_id: &str,
    intent_id: &str,
    epoch: u64,
    target_hash: &str,
    signer_roles: Vec<Role>,
    now_unix: i64,
) -> Result<(String, AuditRecord), ActionError> {
    let receipt_bytes = canonical_json(receipt)?;
    write_new_private_file(&reservation.receipt_path, &receipt_bytes)?;
    let receipt_sha256 = sha256_hex(&receipt_bytes);
    let audit = match append_audit(
        layout,
        expected_uid,
        AuditEvent {
            recorded_at_unix: now_unix,
            kind: audit_kind.to_string(),
            action_id: action_id.to_string(),
            intent_id: intent_id.to_string(),
            epoch,
            target_hash: target_hash.to_string(),
            signer_roles,
            receipt_file: reservation.receipt_file_name.clone(),
            receipt_sha256: receipt_sha256.clone(),
        },
    ) {
        Ok(audit) => audit,
        Err(error) => {
            local_abort_unstarted(layout, reservation);
            return Err(error.into());
        }
    };
    Ok((receipt_sha256, audit))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn local_record_failure(
    layout: &RootLayout,
    expected_uid: u32,
    reservation: &LocalReservation,
    target_kind: &str,
    target_ref: Option<&str>,
    action_id: &str,
    target_hash: &str,
    intent_id: &str,
    epoch: u64,
    signer_roles: Vec<Role>,
    now_unix: i64,
    original: &ActionError,
) -> Result<CustosActionReceipt, ActionError> {
    let failed = CustosActionReceipt::new_scoped(
        "",
        target_kind,
        target_ref,
        action_id,
        target_hash,
        intent_id,
        "failed",
        "postcondition_failed",
        now_unix,
    );
    let bytes = canonical_json(&failed)?;
    let sha = sha256_hex(&bytes);
    let receipt_error = rewrite_private_file(&reservation.receipt_path, &bytes).err();
    let audit_error = append_audit(
        layout,
        expected_uid,
        AuditEvent {
            recorded_at_unix: now_unix,
            kind: "action.failed".to_string(),
            action_id: action_id.to_string(),
            intent_id: intent_id.to_string(),
            epoch,
            target_hash: target_hash.to_string(),
            signer_roles,
            receipt_file: reservation.receipt_file_name.clone(),
            receipt_sha256: sha,
        },
    )
    .err();
    if receipt_error.is_some() || audit_error.is_some() {
        return Err(ActionError::FailureSettlement {
            original: original.to_string(),
            receipt: receipt_error.map(|error| error.to_string()),
            audit: audit_error.map(|error| error.to_string()),
        });
    }
    Ok(failed)
}

/// Restart one fixed CUSTOS peer service without contacting the VerlinPark
/// daemon. The service label is closed by `CustosService`; the root executor is
/// deliberately not a target.
pub fn apply_local_service_restart(
    layout: &RootLayout,
    expected_uid: u32,
    record: &InstallRecord,
    signed: &SignedIntent,
    target: &CustosActionTarget,
    now_unix: i64,
    runner: &dyn CommandRunner,
) -> Result<LocalActionOutcome, ActionError> {
    if signed.payload.action_id != CUSTOS_ACTION_SELF_04 {
        return Err(ActionError::UnsupportedAction(
            signed.payload.action_id.clone(),
        ));
    }
    let (target_hash, verified) =
        verify_action_intent(layout, expected_uid, record, signed, target, now_unix)?;
    let CustosActionTarget::Service(service_target) = target else {
        return Err(ActionError::Target(
            "SELF-04 requires a service target".into(),
        ));
    };
    let label = service_target.service.launch_label();
    let expected_plist = record
        .layout
        .launch_daemons_dir
        .join(format!("{label}.plist"));
    let (binary, role) = match service_target.service {
        vp_protocol::custos::CustosService::RootMonitor => (crate::installer::MONITOR_BINARY, None),
        service => (crate::installer::ROLE_BINARY, Some(service.as_str())),
    };
    let expected_program = layout.bin_dir().join(binary);
    let expected_user = role.map_or_else(|| "root".to_string(), |role| format!("_custos_{role}"));
    let reservation = local_reserve(
        layout,
        expected_uid,
        signed,
        CUSTOS_ACTION_SELF_04,
        &target_hash,
        now_unix,
    )?;
    let receipt = CustosActionReceipt::new_scoped(
        "",
        "service",
        Some(service_target.service.as_str()),
        CUSTOS_ACTION_SELF_04,
        &target_hash,
        &signed.payload.intent_id,
        "requested",
        SERVICE_POSTCONDITION_RESTART_REQUESTED,
        now_unix,
    );
    let (receipt_sha256, audit) = local_start(
        layout,
        expected_uid,
        &reservation,
        &receipt,
        "action.requested",
        CUSTOS_ACTION_SELF_04,
        &signed.payload.intent_id,
        record.epoch,
        &target_hash,
        verified.signer_roles.clone(),
        now_unix,
    )?;
    let service_identity = format!("system/{label}");
    let result = (|| -> Result<(), ActionError> {
        let before = runner
            .run(&CommandRequest::new(
                "/bin/launchctl",
                vec!["print".to_string(), service_identity.clone()],
            ))
            .map_err(|error| ActionError::Runner(error.to_string()))?;
        verify_launchctl_identity(&before, &service_identity)?;
        verify_service_installation(&before, &expected_plist, &expected_program, &expected_user)?;
        let previous_pid = parse_launchctl_pid(&String::from_utf8_lossy(&before.stdout));
        runner
            .run(&CommandRequest::new(
                "/bin/launchctl",
                vec![
                    "kickstart".to_string(),
                    "-k".to_string(),
                    service_identity.clone(),
                ],
            ))
            .map_err(|error| ActionError::Runner(error.to_string()))?;
        let printed = runner
            .run(&CommandRequest::new(
                "/bin/launchctl",
                vec!["print".to_string(), service_identity.clone()],
            ))
            .map_err(|error| ActionError::Runner(error.to_string()))?;
        verify_launchctl_print_running_for(&printed, &service_identity, previous_pid)?;
        verify_service_installation(&printed, &expected_plist, &expected_program, &expected_user)?;
        Ok(())
    })();
    if let Err(error) = result {
        let failure = local_record_failure(
            layout,
            expected_uid,
            &reservation,
            "service",
            Some(service_target.service.as_str()),
            CUSTOS_ACTION_SELF_04,
            &target_hash,
            &signed.payload.intent_id,
            record.epoch,
            verified.signer_roles,
            now_unix,
            &error,
        );
        return Err(failure.err().unwrap_or(error));
    }
    Ok(LocalActionOutcome {
        receipt,
        audit,
        receipt_sha256,
    })
}

/// Restart the VerlinPark daemon's user LaunchAgent (`com.verlinpark.daemon`)
/// without contacting the daemon RPC. This is the L4 REC-01 recovery action.
#[allow(clippy::too_many_arguments)]
pub fn apply_local_daemon_restart(
    layout: &RootLayout,
    expected_uid: u32,
    owner_uid: u32,
    record: &InstallRecord,
    signed: &SignedIntent,
    target: &CustosActionTarget,
    now_unix: i64,
    runner: &dyn CommandRunner,
) -> Result<LocalActionOutcome, ActionError> {
    if signed.payload.action_id != CUSTOS_ACTION_REC_01 {
        return Err(ActionError::UnsupportedAction(
            signed.payload.action_id.clone(),
        ));
    }
    validate_restore_target(layout, expected_uid, target)?;
    let target_hash = daemon_restart_target_hash(target, owner_uid)?;
    let (target_hash, verified) = verify_action_intent_with_hash(
        layout,
        expected_uid,
        record,
        signed,
        target,
        &target_hash,
        now_unix,
    )?;
    const LABEL: &str = "com.verlinpark.daemon";
    let domain = format!("gui/{owner_uid}/{LABEL}");
    let reservation = local_reserve(
        layout,
        expected_uid,
        signed,
        CUSTOS_ACTION_REC_01,
        &target_hash,
        now_unix,
    )?;
    let receipt = CustosActionReceipt::new_scoped(
        "",
        "daemon",
        Some("verlinpark"),
        CUSTOS_ACTION_REC_01,
        &target_hash,
        &signed.payload.intent_id,
        "requested",
        DAEMON_POSTCONDITION_RESTART_REQUESTED,
        now_unix,
    );
    let (receipt_sha256, audit) = local_start(
        layout,
        expected_uid,
        &reservation,
        &receipt,
        "action.requested",
        CUSTOS_ACTION_REC_01,
        &signed.payload.intent_id,
        record.epoch,
        &target_hash,
        verified.signer_roles.clone(),
        now_unix,
    )?;
    let result = (|| -> Result<(), ActionError> {
        let previous_pid =
            launchctl_pid_snapshot(runner, vec!["print".to_string(), domain.clone()]);
        runner
            .run(&CommandRequest::new(
                "/bin/launchctl",
                vec!["kickstart".to_string(), "-k".to_string(), domain.clone()],
            ))
            .map_err(|error| ActionError::Runner(error.to_string()))?;
        let printed = runner
            .run(&CommandRequest::new(
                "/bin/launchctl",
                vec!["print".to_string(), domain.clone()],
            ))
            .map_err(|error| ActionError::Runner(error.to_string()))?;
        verify_launchctl_print_running_for(&printed, &domain, previous_pid)?;
        Ok(())
    })();
    if let Err(error) = result {
        let failure = local_record_failure(
            layout,
            expected_uid,
            &reservation,
            "daemon",
            Some("verlinpark"),
            CUSTOS_ACTION_REC_01,
            &target_hash,
            &signed.payload.intent_id,
            record.epoch,
            verified.signer_roles,
            now_unix,
            &error,
        );
        return Err(failure.err().unwrap_or(error));
    }
    Ok(LocalActionOutcome {
        receipt,
        audit,
        receipt_sha256,
    })
}

fn parse_launchctl_pid(text: &str) -> Option<u32> {
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("pid = ") else {
            continue;
        };
        if let Ok(pid) = rest.trim().parse::<u32>()
            && pid > 0
        {
            return Some(pid);
        }
    }
    None
}

fn launchctl_pid_snapshot(runner: &dyn CommandRunner, args: Vec<String>) -> Option<u32> {
    let output = runner
        .run(&CommandRequest::new("/bin/launchctl", args))
        .ok()?;
    parse_launchctl_pid(&String::from_utf8_lossy(&output.stdout))
}

fn verify_service_installation(
    output: &crate::runner::CommandOutput,
    expected_plist: &Path,
    expected_program: &Path,
    expected_user: &str,
) -> Result<(), ActionError> {
    let text = String::from_utf8_lossy(&output.stdout);
    let field = |key: &str| {
        text.lines().find_map(|line| {
            let (name, value) = line.trim().split_once(" = ")?;
            (name == key).then_some(value)
        })
    };
    let user = field("username").or_else(|| field("user name"));
    if field("path").map(Path::new) != Some(expected_plist)
        || field("program").map(Path::new) != Some(expected_program)
        || !match user {
            Some(user) => user == expected_user,
            // launchd can omit the default user in the system domain.
            None => expected_user == "root",
        }
    {
        return Err(ActionError::Runner(
            "launchctl print postcondition does not match the installed plist, program, or service user".into(),
        ));
    }
    Ok(())
}

fn verify_launchctl_identity(
    output: &crate::runner::CommandOutput,
    expected_identity: &str,
) -> Result<(), ActionError> {
    if output.stdout.is_empty() {
        return Err(ActionError::Runner(
            "launchctl print postcondition returned empty stdout".into(),
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let expected_header = format!("{expected_identity} = {{");
    if lines.next() != Some(expected_header.as_str()) {
        return Err(ActionError::Runner(format!(
            "launchctl print postcondition did not report the expected service {expected_identity}"
        )));
    }
    Ok(())
}

fn verify_launchctl_print_running_for(
    output: &crate::runner::CommandOutput,
    expected_identity: &str,
    previous_pid: Option<u32>,
) -> Result<(), ActionError> {
    verify_launchctl_identity(output, expected_identity)?;
    let text = String::from_utf8_lossy(&output.stdout);
    let pid = parse_launchctl_pid(&text);
    if !text.lines().any(|line| line.trim() == "state = running") || pid.is_none() {
        return Err(ActionError::Runner(
            "launchctl print postcondition did not report a running service".into(),
        ));
    }
    if let Some(previous_pid) = previous_pid {
        let Some(pid) = pid else {
            return Err(ActionError::Runner(
                "launchctl print postcondition did not report a pid for a restart".into(),
            ));
        };
        if pid == previous_pid {
            return Err(ActionError::Runner(format!(
                "launchctl print postcondition reported the unchanged pid {pid} after restart"
            )));
        }
    }
    Ok(())
}

static LOCAL_RANDOM: AtomicU64 = AtomicU64::new(0);

fn restore_suffix(now_unix: i64) -> String {
    let counter = LOCAL_RANDOM.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos())
        .unwrap_or(0);
    let digest =
        sha256_hex(format!("{now_unix}\0{}\0{counter}\0{nanos}", std::process::id()).as_bytes());
    format!("{now_unix}-{}", &digest[..16])
}

/// Inputs for the L4 REC-02 verified restore. Every field is part of the
/// signed target commitment computed by [`restore_target_hash`].
#[derive(Clone, Debug)]
pub struct RestoreRequest {
    pub data_dir: std::path::PathBuf,
    pub vp_binary: std::path::PathBuf,
    pub plist: std::path::PathBuf,
    /// Exactly one of `backup_zip` or `repository` must be set.
    pub backup_zip: Option<std::path::PathBuf>,
    pub repository: Option<std::path::PathBuf>,
    pub snapshot: Option<String>,
    pub passphrase_file: Option<std::path::PathBuf>,
    pub keyring_dir: Option<std::path::PathBuf>,
}

fn validate_bound_executable(
    path: &Path,
    expected_uid: u32,
    label: &str,
) -> Result<(), ActionError> {
    let metadata = require_no_symlink(path, label, false)?;
    if metadata.uid() != expected_uid {
        return Err(ActionError::Target(format!(
            "REC-02 {label} must be owned by uid {expected_uid}"
        )));
    }
    if metadata.mode() & 0o022 != 0 {
        return Err(ActionError::Target(format!(
            "REC-02 {label} must not be group/other writable"
        )));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn apply_local_verified_restore(
    layout: &RootLayout,
    expected_uid: u32,
    owner_uid: u32,
    record: &InstallRecord,
    signed: &SignedIntent,
    target: &CustosActionTarget,
    request: &RestoreRequest,
    now_unix: i64,
    runner: &dyn CommandRunner,
) -> Result<LocalActionOutcome, ActionError> {
    if signed.payload.action_id != CUSTOS_ACTION_REC_02 {
        return Err(ActionError::UnsupportedAction(
            signed.payload.action_id.clone(),
        ));
    }
    validate_restore_target(layout, expected_uid, target)?;
    validate_restore_request(request)?;
    validate_bound_executable(&request.vp_binary, expected_uid, "vp binary")?;
    validate_bound_executable(&request.plist, expected_uid, "plist")?;
    let (target_hash, verified) = verify_restore_intent(
        layout,
        expected_uid,
        record,
        signed,
        target,
        request,
        owner_uid,
        now_unix,
    )?;
    let fresh = PathBuf::from(format!(
        "{}.restore-{}",
        request.data_dir.display(),
        restore_suffix(now_unix)
    ));
    let original = PathBuf::from(format!(
        "{}.corrupt-{}",
        request.data_dir.display(),
        restore_suffix(now_unix)
    ));
    if fresh.exists() || original.exists() {
        return Err(ActionError::Target(
            "REC-02 restore/corrupt path already exists".into(),
        ));
    }
    const LABEL: &str = "com.verlinpark.daemon";
    let domain = format!("gui/{owner_uid}/{LABEL}");
    let gui_domain = format!("gui/{owner_uid}");
    let plist_arg = request.plist.display().to_string();
    let restart = |runner: &dyn CommandRunner| -> Result<(), String> {
        runner
            .run(&CommandRequest::new(
                "/bin/launchctl",
                vec![
                    "bootstrap".to_string(),
                    gui_domain.clone(),
                    plist_arg.clone(),
                ],
            ))
            .map_err(|error| format!("bootstrap daemon: {error}"))?;
        runner
            .run(&CommandRequest::new(
                "/bin/launchctl",
                vec!["kickstart".to_string(), "-k".to_string(), domain.clone()],
            ))
            .map_err(|error| format!("kickstart daemon: {error}"))?;
        Ok(())
    };

    let reservation = local_reserve(
        layout,
        expected_uid,
        signed,
        CUSTOS_ACTION_REC_02,
        &target_hash,
        now_unix,
    )?;
    let receipt = CustosActionReceipt::new_scoped(
        "",
        "daemon",
        Some("verlinpark"),
        CUSTOS_ACTION_REC_02,
        &target_hash,
        &signed.payload.intent_id,
        "applied",
        DAEMON_POSTCONDITION_RESTORE_SWAPPED,
        now_unix,
    );
    let (receipt_sha256, audit) = local_start(
        layout,
        expected_uid,
        &reservation,
        &receipt,
        "action.applied",
        CUSTOS_ACTION_REC_02,
        &signed.payload.intent_id,
        record.epoch,
        &target_hash,
        verified.signer_roles.clone(),
        now_unix,
    )?;

    // From here on any failure records a failed receipt/audit and attempts a
    // verified rollback so the original data directory is never silently lost.
    let outcome = (|| -> Result<(), String> {
        runner
            .run(&CommandRequest::new(
                "/bin/launchctl",
                vec!["bootout".to_string(), domain.clone()],
            ))
            .map_err(|error| format!("stop daemon failed: {error}"))?;
        fs::rename(&request.data_dir, &original)
            .map_err(|error| format!("preserve corrupt data dir failed: {error}"))?;

        let mut rolled_back = false;
        let rollback_original =
            |runner: &dyn CommandRunner, rolled_back: &mut bool| -> Vec<String> {
                let mut errors = Vec::new();
                match fs::rename(&original, &request.data_dir) {
                    Ok(()) => {
                        *rolled_back = true;
                    }
                    Err(error) => errors.push(format!(
                        "rollback rename failed: {error}; original remains at {}",
                        original.display()
                    )),
                }
                if let Err(error) = restart(runner) {
                    errors.push(format!("rollback daemon restart failed: {error}"));
                }
                errors
            };

        // Carry the anti-rollback anchor into the fresh directory using
        // no-follow metadata checks.
        let anchor_source = original.join("backup-anchor.json");
        match fs::symlink_metadata(&anchor_source) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
                let rollback = rollback_original(runner, &mut rolled_back);
                return Err(format!(
                    "backup anchor is not a regular file{}{}",
                    if rollback.is_empty() { "" } else { "; " },
                    rollback.join("; ")
                ));
            }
            Ok(_) => {
                if let Err(error) = fs::create_dir_all(&fresh) {
                    let rollback = rollback_original(runner, &mut rolled_back);
                    return Err(format!(
                        "prepare restore anchor failed: {error}{}{}",
                        if rollback.is_empty() { "" } else { "; " },
                        rollback.join("; ")
                    ));
                }
                let bytes = match fs::read(&anchor_source) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        let rollback = rollback_original(runner, &mut rolled_back);
                        return Err(format!(
                            "read restore anchor failed: {error}{}{}",
                            if rollback.is_empty() { "" } else { "; " },
                            rollback.join("; ")
                        ));
                    }
                };
                if let Err(error) = fs::write(fresh.join("backup-anchor.json"), bytes) {
                    let rollback = rollback_original(runner, &mut rolled_back);
                    return Err(format!(
                        "copy restore anchor failed: {error}{}{}",
                        if rollback.is_empty() { "" } else { "; " },
                        rollback.join("; ")
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                let rollback = rollback_original(runner, &mut rolled_back);
                return Err(format!(
                    "inspect restore anchor failed: {error}{}{}",
                    if rollback.is_empty() { "" } else { "; " },
                    rollback.join("; ")
                ));
            }
        }

        let mut restore_args = vec![
            "restore".to_string(),
            "--data-dir".to_string(),
            fresh.display().to_string(),
            "--force".to_string(),
        ];
        if let Some(zip) = &request.backup_zip {
            restore_args.push("--input".to_string());
            restore_args.push(zip.display().to_string());
        } else if let Some(repository) = &request.repository {
            restore_args.push("--repository".to_string());
            restore_args.push(repository.display().to_string());
            if let Some(snapshot) = &request.snapshot {
                restore_args.push("--snapshot".to_string());
                restore_args.push(snapshot.clone());
            }
            if let Some(passphrase) = &request.passphrase_file {
                restore_args.push("--passphrase-file".to_string());
                restore_args.push(passphrase.display().to_string());
            }
            if let Some(keyring) = &request.keyring_dir {
                restore_args.push("--keyring-dir".to_string());
                restore_args.push(keyring.display().to_string());
            }
            // Deliberately no --allow-rollback: the local anchor must reject an
            // older generation.
        }
        if let Err(error) = runner.run(&CommandRequest::new(
            request.vp_binary.display().to_string(),
            restore_args,
        )) {
            let rollback = rollback_original(runner, &mut rolled_back);
            return Err(format!(
                "restore failed: {error}{}{}",
                if rollback.is_empty() { "" } else { "; " },
                rollback.join("; ")
            ));
        }
        let db_ok = match fs::symlink_metadata(fresh.join("verlinpark.db")) {
            Ok(metadata) => metadata.is_file() && !metadata.file_type().is_symlink(),
            Err(_) => false,
        };
        if !db_ok {
            let rollback = rollback_original(runner, &mut rolled_back);
            return Err(format!(
                "restore did not produce verlinpark.db{}{}",
                if rollback.is_empty() { "" } else { "; " },
                rollback.join("; ")
            ));
        }
        if let Err(error) = fs::create_dir_all(fresh.join("logs")) {
            let rollback = rollback_original(runner, &mut rolled_back);
            return Err(format!(
                "prepare restored log dir failed: {error}{}{}",
                if rollback.is_empty() { "" } else { "; " },
                rollback.join("; ")
            ));
        }
        if let Err(error) = runner.run(&CommandRequest::new(
            "/usr/sbin/chown",
            vec![
                "-hR".to_string(),
                owner_uid.to_string(),
                fresh.display().to_string(),
            ],
        )) {
            let rollback = rollback_original(runner, &mut rolled_back);
            return Err(format!(
                "chown restored tree failed: {error}{}{}",
                if rollback.is_empty() { "" } else { "; " },
                rollback.join("; ")
            ));
        }
        if let Err(error) = fs::rename(&fresh, &request.data_dir) {
            let rollback = rollback_original(runner, &mut rolled_back);
            return Err(format!(
                "atomic swap failed: {error}{}{}",
                if rollback.is_empty() { "" } else { "; " },
                rollback.join("; ")
            ));
        }
        // Swap committed. Start the daemon; on failure roll back to the
        // preserved original data directory.
        let start_result = restart(runner);
        if let Err(error) = start_result {
            let mut errors = vec![error];
            if let Err(rename_error) = fs::rename(&request.data_dir, &fresh) {
                errors.push(format!(
                    "post-swap rollback move failed: {rename_error}; restored data remains at {}",
                    request.data_dir.display()
                ));
            }
            if let Err(rename_error) = fs::rename(&original, &request.data_dir) {
                errors.push(format!(
                    "post-swap rollback restore failed: {rename_error}; original remains at {}",
                    original.display()
                ));
            } else if let Err(restart_error) = restart(runner) {
                errors.push(format!(
                    "post-swap rollback daemon restart failed: {restart_error}"
                ));
            }
            return Err(format!(
                "daemon start after restore failed: {}",
                errors.join("; ")
            ));
        }
        Ok(())
    })();

    if let Err(error) = outcome {
        let original = ActionError::Runner(error);
        let failure = local_record_failure(
            layout,
            expected_uid,
            &reservation,
            "daemon",
            Some("verlinpark"),
            CUSTOS_ACTION_REC_02,
            &target_hash,
            &signed.payload.intent_id,
            record.epoch,
            verified.signer_roles,
            now_unix,
            &original,
        );
        return Err(failure.err().unwrap_or(original));
    }
    Ok(LocalActionOutcome {
        receipt,
        audit,
        receipt_sha256,
    })
}

/// Full root action. The injectable transport keeps tests offline and makes the
/// exact request/attestation observable.
#[allow(clippy::too_many_arguments)]
pub fn apply_action(
    layout: &RootLayout,
    expected_uid: u32,
    record: &InstallRecord,
    signed: &SignedIntent,
    target: &CustosActionTarget,
    data_dir: &Path,
    now_unix: i64,
    timeout: Duration,
    transport: &dyn DaemonTransport,
) -> Result<ActionOutcome, ActionError> {
    apply_action_inner(
        layout,
        expected_uid,
        record,
        signed,
        target,
        data_dir,
        None,
        now_unix,
        timeout,
        transport,
    )
}

/// Daemon-routed action with an explicit expected daemon owner uid. The
/// discovery data directory, `run/` directory, and `daemon.json` must all be
/// owned by `daemon_uid`; this closes the redirect where root is pointed at a
/// user-controlled data directory.
#[allow(clippy::too_many_arguments)]
pub fn apply_action_for_owner(
    layout: &RootLayout,
    expected_uid: u32,
    record: &InstallRecord,
    signed: &SignedIntent,
    target: &CustosActionTarget,
    data_dir: &Path,
    daemon_uid: u32,
    now_unix: i64,
    timeout: Duration,
    transport: &dyn DaemonTransport,
) -> Result<ActionOutcome, ActionError> {
    apply_action_inner(
        layout,
        expected_uid,
        record,
        signed,
        target,
        data_dir,
        Some(daemon_uid),
        now_unix,
        timeout,
        transport,
    )
}

#[allow(clippy::too_many_arguments)]
fn apply_action_inner(
    layout: &RootLayout,
    expected_uid: u32,
    record: &InstallRecord,
    signed: &SignedIntent,
    target: &CustosActionTarget,
    data_dir: &Path,
    daemon_uid: Option<u32>,
    now_unix: i64,
    timeout: Duration,
    transport: &dyn DaemonTransport,
) -> Result<ActionOutcome, ActionError> {
    if signed.payload.action_id == CUSTOS_ACTION_SELF_04 {
        return Err(ActionError::UnsupportedAction(
            "SELF-04 is a local action; use apply_local_service_restart".to_string(),
        ));
    }
    if signed.payload.action_id == CUSTOS_ACTION_REC_01 {
        return Err(ActionError::UnsupportedAction(
            "REC-01 is a local action; use apply_local_daemon_restart".to_string(),
        ));
    }
    if signed.payload.action_id == CUSTOS_ACTION_REC_02 {
        return Err(ActionError::UnsupportedAction(
            "REC-02 is a local action; use apply_local_verified_restore".to_string(),
        ));
    }
    let (target_hash, verified) =
        verify_action_intent(layout, expected_uid, record, signed, target, now_unix)?;
    let attestation = sign_action_attestation(
        layout,
        expected_uid,
        record,
        &verified.payload,
        &target_hash,
        signed,
        now_unix,
    )?;
    let published_keys = publish_public_keys(layout, expected_uid)?;
    let discovery = match daemon_uid {
        Some(uid) => read_discovery_for_owner(data_dir, uid)?,
        None => read_discovery(data_dir)?,
    };
    let params = CustosActionApplyParams {
        target: target.clone(),
        attestation: attestation.clone(),
        intent: Some(protocol_intent(signed)),
        challenge: None,
        challenge_response: None,
    };
    let receipt = call_apply(transport, &discovery, &params, timeout)?;
    validate_receipt(&receipt, signed, target, &target_hash)?;

    let receipt_bytes = canonical_json(&receipt)?;
    let receipt_sha256 = sha256_hex(&receipt_bytes);
    let kind = if receipt.replayed {
        "action.replayed"
    } else if receipt.is_requested() {
        "action.requested"
    } else {
        "action.applied"
    };
    let audit = append_audit(
        layout,
        expected_uid,
        AuditEvent {
            recorded_at_unix: now_unix,
            kind: kind.to_string(),
            action_id: verified.payload.action_id.clone(),
            intent_id: signed.payload.intent_id.clone(),
            epoch: record.epoch,
            target_hash: target_hash.clone(),
            signer_roles: verified.signer_roles.clone(),
            receipt_file: format!("daemon-rpc:{}", signed.payload.intent_id),
            receipt_sha256: receipt_sha256.clone(),
        },
    )?;
    Ok(ActionOutcome {
        receipt,
        attestation,
        audit,
        published_keys,
        receipt_sha256,
    })
}

fn validate_receipt(
    receipt: &CustosActionReceipt,
    signed: &SignedIntent,
    target: &CustosActionTarget,
    target_hash: &str,
) -> Result<(), ActionError> {
    if receipt.action_id != signed.payload.action_id
        || receipt.intent_id != signed.payload.intent_id
        || receipt.target_hash != target_hash
        || receipt.session_id != target.session_id()
    {
        return Err(ActionError::ReceiptMismatch);
    }
    match target {
        CustosActionTarget::RuntimeLease(target) => {
            if receipt.action_id != CUSTOS_ACTION_RPR_01 {
                return Err(ActionError::UnsupportedAction(receipt.action_id.clone()));
            }
            if receipt.lease_id != target.lease_id || receipt.generation != target.generation {
                return Err(ActionError::ReceiptMismatch);
            }
            if !receipt.is_applied() {
                return Err(ActionError::ReceiptStatus(receipt.status.clone()));
            }
        }
        CustosActionTarget::PlanTask(target) => {
            if receipt.action_id != CUSTOS_ACTION_RPR_02 {
                return Err(ActionError::UnsupportedAction(receipt.action_id.clone()));
            }
            if !receipt.lease_id.is_empty() || receipt.generation != 0 {
                return Err(ActionError::ReceiptMismatch);
            }
            if receipt.target_kind.as_deref() != Some("plan_task_claim")
                || receipt.target_ref.as_deref() != Some(target.task_id.as_str())
            {
                return Err(ActionError::ReceiptMismatch);
            }
            if !receipt.is_applied() {
                return Err(ActionError::ReceiptStatus(receipt.status.clone()));
            }
            if receipt.postcondition.as_deref() != Some(TASK_POSTCONDITION_PENDING) {
                return Err(ActionError::ReceiptMismatch);
            }
        }
        CustosActionTarget::PlanTaskRetry(target) => {
            if receipt.action_id != CUSTOS_ACTION_RPR_05 {
                return Err(ActionError::UnsupportedAction(receipt.action_id.clone()));
            }
            if !receipt.lease_id.is_empty() || receipt.generation != 0 {
                return Err(ActionError::ReceiptMismatch);
            }
            if receipt.target_kind.as_deref() != Some("plan_task_retry")
                || receipt.target_ref.as_deref() != Some(target.task_id.as_str())
            {
                return Err(ActionError::ReceiptMismatch);
            }
            if !receipt.is_applied()
                || receipt.postcondition.as_deref() != Some(TASK_POSTCONDITION_RETRY_QUEUED)
            {
                return Err(ActionError::ReceiptMismatch);
            }
        }
        CustosActionTarget::SessionRun(target) => {
            if receipt.action_id != CUSTOS_ACTION_RPR_03 {
                return Err(ActionError::UnsupportedAction(receipt.action_id.clone()));
            }
            if !receipt.lease_id.is_empty() || receipt.generation != 0 {
                return Err(ActionError::ReceiptMismatch);
            }
            if receipt.target_kind.as_deref() != Some("session_run")
                || receipt.target_ref.as_deref() != Some(target.run_id.as_str())
            {
                return Err(ActionError::ReceiptMismatch);
            }
            if !receipt.is_applied()
                || receipt.postcondition.as_deref() != Some(RUN_POSTCONDITION_RESUMED)
            {
                return Err(ActionError::ReceiptMismatch);
            }
        }
        CustosActionTarget::Session(target) => {
            if !receipt.lease_id.is_empty() || receipt.generation != 0 {
                return Err(ActionError::ReceiptMismatch);
            }
            if !receipt.is_requested() && !receipt.is_applied() {
                return Err(ActionError::ReceiptStatus(receipt.status.clone()));
            }
            let Some(postcondition) = receipt.postcondition.as_deref() else {
                return Err(ActionError::ReceiptMismatch);
            };
            let valid = match receipt.action_id.as_str() {
                CUSTOS_ACTION_CTN_01 => postcondition == SESSION_POSTCONDITION_PAUSE_REQUESTED,
                CUSTOS_ACTION_CTN_02 => {
                    matches!(
                        postcondition,
                        SESSION_POSTCONDITION_PREEMPT_REQUESTED | SESSION_POSTCONDITION_PREEMPTED
                    ) || matches!(
                        postcondition,
                        "idle" | "failed" | "cancelled" | "landed" | "interrupted"
                    )
                }
                CUSTOS_ACTION_RPR_04 => {
                    receipt.is_applied()
                        && matches!(
                            postcondition,
                            PROJECTION_POSTCONDITION_CONSISTENT | PROJECTION_POSTCONDITION_REPAIRED
                        )
                }
                CUSTOS_ACTION_RPR_06 => {
                    receipt.target_kind.as_deref() == Some("session")
                        && receipt.target_ref.as_deref() == Some(target.session_id.as_str())
                        && receipt.is_applied()
                        && matches!(
                            postcondition,
                            SCRATCH_POSTCONDITION_CLEANED | SCRATCH_POSTCONDITION_ABSENT
                        )
                }
                _ => false,
            };
            if !valid {
                return Err(ActionError::ReceiptMismatch);
            }
        }
        CustosActionTarget::Process(target) => {
            if !receipt.lease_id.is_empty() || receipt.generation != 0 {
                return Err(ActionError::ReceiptMismatch);
            }
            if receipt.target_kind.as_deref() != Some("supervised_process")
                || receipt.target_ref.as_deref() != Some(target.process_id.as_str())
            {
                return Err(ActionError::ReceiptMismatch);
            }
            if !receipt.is_applied() {
                return Err(ActionError::ReceiptStatus(receipt.status.clone()));
            }
            let valid = match receipt.action_id.as_str() {
                CUSTOS_ACTION_RPR_07 => {
                    receipt.postcondition.as_deref()
                        == Some(PROCESS_POSTCONDITION_RESTART_SCHEDULED)
                }
                CUSTOS_ACTION_CTN_03 => {
                    receipt.postcondition.as_deref() == Some(PROCESS_POSTCONDITION_STOPPED)
                }
                _ => {
                    return Err(ActionError::UnsupportedAction(receipt.action_id.clone()));
                }
            };
            if !valid {
                return Err(ActionError::ReceiptMismatch);
            }
        }
        CustosActionTarget::Worktree(target) => {
            if receipt.action_id != CUSTOS_ACTION_CTN_04 {
                return Err(ActionError::UnsupportedAction(receipt.action_id.clone()));
            }
            if !receipt.lease_id.is_empty() || receipt.generation != 0 {
                return Err(ActionError::ReceiptMismatch);
            }
            if receipt.target_kind.as_deref() != Some("worktree_quarantine")
                || receipt.target_ref.as_deref() != Some(target.branch.as_str())
            {
                return Err(ActionError::ReceiptMismatch);
            }
            if !receipt.is_applied()
                || receipt.postcondition.as_deref() != Some(WORKTREE_POSTCONDITION_QUARANTINED)
            {
                return Err(ActionError::ReceiptMismatch);
            }
        }
        CustosActionTarget::MergeEntry(target) => {
            if receipt.action_id != CUSTOS_ACTION_CTN_05 {
                return Err(ActionError::UnsupportedAction(receipt.action_id.clone()));
            }
            if !receipt.lease_id.is_empty() || receipt.generation != 0 {
                return Err(ActionError::ReceiptMismatch);
            }
            if receipt.target_kind.as_deref() != Some("merge_entry_quarantine")
                || receipt.target_ref.as_deref() != Some(target.entry_id.as_str())
            {
                return Err(ActionError::ReceiptMismatch);
            }
            if !receipt.is_applied()
                || receipt.postcondition.as_deref() != Some(MERGE_ENTRY_POSTCONDITION_QUARANTINED)
            {
                return Err(ActionError::ReceiptMismatch);
            }
        }
        CustosActionTarget::ProjectDispatch(target) => {
            if !receipt.lease_id.is_empty()
                || receipt.generation != 0
                || !receipt.session_id.is_empty()
            {
                return Err(ActionError::ReceiptMismatch);
            }
            if receipt.target_kind.as_deref() != Some("project_dispatch")
                || receipt.target_ref.as_deref() != Some(target.project_id.as_str())
            {
                return Err(ActionError::ReceiptMismatch);
            }
            let valid = match receipt.action_id.as_str() {
                CUSTOS_ACTION_CTN_06 => {
                    receipt.is_applied()
                        && receipt.postcondition.as_deref()
                            == Some(PROJECT_POSTCONDITION_DISPATCH_FROZEN)
                }
                CUSTOS_ACTION_REC_03 => {
                    receipt.is_applied()
                        && receipt.postcondition.as_deref() == Some(PROJECT_POSTCONDITION_SAFE_MODE)
                }
                _ => {
                    return Err(ActionError::UnsupportedAction(receipt.action_id.clone()));
                }
            };
            if !valid {
                return Err(ActionError::ReceiptMismatch);
            }
        }
        CustosActionTarget::Daemon(_) => {
            if !receipt.lease_id.is_empty()
                || receipt.generation != 0
                || !receipt.session_id.is_empty()
            {
                return Err(ActionError::ReceiptMismatch);
            }
            if receipt.target_kind.as_deref() != Some("daemon")
                || receipt.target_ref.as_deref() != Some("daemon")
            {
                return Err(ActionError::ReceiptMismatch);
            }
            let valid = match receipt.action_id.as_str() {
                CUSTOS_ACTION_REC_03 => {
                    receipt.is_applied()
                        && receipt.postcondition.as_deref() == Some(DAEMON_POSTCONDITION_SAFE_MODE)
                }
                CUSTOS_ACTION_REC_04 => {
                    receipt.is_requested()
                        && receipt.postcondition.as_deref()
                            == Some(DAEMON_POSTCONDITION_SESSIONS_STOP_REQUESTED)
                }
                _ => {
                    return Err(ActionError::UnsupportedAction(receipt.action_id.clone()));
                }
            };
            if !valid {
                return Err(ActionError::ReceiptMismatch);
            }
        }
        CustosActionTarget::GuiLease(target) => {
            if receipt.action_id != CUSTOS_ACTION_CTN_07 {
                return Err(ActionError::UnsupportedAction(receipt.action_id.clone()));
            }
            if !receipt.lease_id.is_empty() || receipt.generation != 0 {
                return Err(ActionError::ReceiptMismatch);
            }
            if receipt.target_kind.as_deref() != Some("gui_lease")
                || receipt.target_ref.as_deref() != Some(target.lease_id.as_str())
            {
                return Err(ActionError::ReceiptMismatch);
            }
            if !receipt.is_applied()
                || receipt.postcondition.as_deref() != Some(GUI_POSTCONDITION_RELEASED)
            {
                return Err(ActionError::ReceiptMismatch);
            }
        }
        CustosActionTarget::Service(_) => {
            return Err(ActionError::UnsupportedAction(
                "SELF-04 uses a local receipt".to_string(),
            ));
        }
    }
    Ok(())
}

/// Print helper values for `custos-executor target`.
pub fn target_helper(
    action_id: &str,
    target: &CustosActionTarget,
) -> Result<serde_json::Value, ActionError> {
    let action = RootAction::from_id(action_id)
        .ok_or_else(|| ActionError::UnsupportedAction(action_id.to_string()))?;
    if !action.is_daemon_action() && !action.is_local_action() {
        return Err(ActionError::UnsupportedAction(action_id.to_string()));
    }
    if !action.accepts_target(target) {
        return Err(ActionError::Target(format!(
            "action {action_id} does not accept this target kind"
        )));
    }
    target.validate().map_err(ActionError::Target)?;
    if action == RootAction::Rec02 {
        return Err(ActionError::Target(
            "REC-02 target hash must be computed from the bound restore parameters".into(),
        ));
    }
    let json = String::from_utf8(
        target
            .canonical_json()
            .map_err(|error| ActionError::Canonical(error.to_string()))?,
    )
    .map_err(|error| ActionError::Canonical(error.to_string()))?;
    let hash = target
        .target_hash_for_action(action_id)
        .map_err(|error| ActionError::Canonical(error.to_string()))?;
    Ok(json!({"target": json, "target_hash": hash}))
}

#[derive(Debug, Error)]
pub enum ActionError {
    #[error("action {0:?} is not a scoped daemon action")]
    UnsupportedAction(String),
    #[error("invalid target: {0}")]
    Target(String),
    #[error("intent has expired before the attestation window")]
    IntentExpired,
    #[error("intent {0} was already used for a local root action (replay rejected)")]
    Replay(String),
    #[error("install key id does not match the install record")]
    InstallKeyMismatch,
    #[error("daemon receipt does not match the requested action target")]
    ReceiptMismatch,
    #[error("daemon receipt status is {0:?}")]
    ReceiptStatus(String),
    #[error("daemon discovery is invalid: {0}")]
    Discovery(String),
    #[error("service restart command failed: {0}")]
    Runner(String),
    #[error(
        "local action failed: {original}; failure evidence could not be fully recorded; receipt: {receipt:?}; audit: {audit:?}; intent reservation is retained and requires operator reconciliation"
    )]
    FailureSettlement {
        original: String,
        receipt: Option<String>,
        audit: Option<String>,
    },
    #[error(transparent)]
    Client(#[from] ActionClientError),
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error(transparent)]
    Marker(#[from] MarkerError),
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
    #[error(transparent)]
    Intent(#[from] crate::intent::IntentError),
    #[error(transparent)]
    Audit(#[from] crate::audit::AuditError),
    #[error("canonical JSON: {0}")]
    Canonical(String),
    #[error("write {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

impl From<crate::canonical::CanonicalError> for ActionError {
    fn from(error: crate::canonical::CanonicalError) -> Self {
        Self::Canonical(error.to_string())
    }
}
