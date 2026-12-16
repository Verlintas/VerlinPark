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

use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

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
use crate::layout::{DIR_ROOT_MODE, LayoutError, RootLayout, validate_existing_dir};
use crate::marker::{MarkerError, MarkerKey, load_public_key, read_seed, write_public_key};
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
    let target_hash = target
        .target_hash_for_action(action.id())
        .map_err(|error| ActionError::Canonical(error.to_string()))?;
    let trust = load_trust_store_at(
        layout,
        expected_uid,
        Some(record.install_id.as_str()),
        now_unix,
    )?;
    let verifier = IntentVerifier::new(trust, record.epoch, target_hash.clone())?;
    let verified = verifier.verify(signed, now_unix)?;
    if verified.payload.action_id != action.id() {
        return Err(ActionError::UnsupportedAction(
            verified.payload.action_id.clone(),
        ));
    }
    Ok((target_hash, verified))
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
    write_public_key(&layout.published_install_key_public(), &install)?;
    for role in crate::intent::Role::ALL {
        let public = load_public_key(&layout.public_key_file(role), expected_uid)?;
        write_public_key(&layout.published_role_key(role), &public)?;
    }
    Ok(dir)
}

/// Read and validate the daemon discovery file without following symlinks.
/// The token is returned only to the caller and is never formatted.
pub fn read_discovery(data_dir: &Path) -> Result<Discovery, ActionError> {
    let path = data_dir.join("run").join("daemon.json");
    let metadata = fs::symlink_metadata(&path).map_err(|source| ActionError::Io {
        path: path.clone(),
        source,
    })?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(ActionError::Discovery(
            "discovery path is not a regular file".into(),
        ));
    }
    if metadata.len() > MAX_DISCOVERY_BYTES {
        return Err(ActionError::Discovery("discovery file is too large".into()));
    }
    if metadata.mode() & 0o077 != 0 {
        return Err(ActionError::Discovery(
            "discovery file is readable by group/other".into(),
        ));
    }
    let bytes = fs::read(&path).map_err(|source| ActionError::Io {
        path: path.clone(),
        source,
    })?;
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
    let (target_hash, verified) =
        verify_action_intent(layout, expected_uid, record, signed, target, now_unix)?;
    let CustosActionTarget::Service(service_target) = target else {
        return Err(ActionError::Target(
            "SELF-04 requires a service target".into(),
        ));
    };
    let label = service_target.service.launch_label();
    runner
        .run(&CommandRequest::new(
            "/bin/launchctl",
            vec![
                "kickstart".to_string(),
                "-k".to_string(),
                format!("system/{label}"),
            ],
        ))
        .map_err(|error| ActionError::Runner(error.to_string()))?;
    runner
        .run(&CommandRequest::new(
            "/bin/launchctl",
            vec!["print".to_string(), format!("system/{label}")],
        ))
        .map_err(|error| ActionError::Runner(error.to_string()))?;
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
    let receipt_bytes = canonical_json(&receipt)?;
    let receipt_sha256 = sha256_hex(&receipt_bytes);
    let audit = append_audit(
        layout,
        expected_uid,
        AuditEvent {
            recorded_at_unix: now_unix,
            kind: "action.requested".to_string(),
            action_id: CUSTOS_ACTION_SELF_04.to_string(),
            intent_id: signed.payload.intent_id.clone(),
            epoch: record.epoch,
            target_hash: target_hash.clone(),
            signer_roles: verified.signer_roles,
            receipt_file: format!("local-service:{label}"),
            receipt_sha256: receipt_sha256.clone(),
        },
    )?;
    Ok(LocalActionOutcome {
        receipt,
        audit,
        receipt_sha256,
    })
}

/// Restart the VerlinPark daemon's user LaunchAgent (`com.verlinpark.daemon`)
/// without contacting the daemon RPC. This is the L4 REC-01 recovery action: it
/// is only meaningful when the daemon was installed as a user LaunchAgent, and
/// it asks launchd for a fresh process (`kickstart -k`) rather than signaling a
/// pid. The postcondition is `daemon_restart_requested`; health/new-pid checking
/// remains an operator/VM postcondition, matching SELF-04.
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
    let (target_hash, verified) =
        verify_action_intent(layout, expected_uid, record, signed, target, now_unix)?;
    let CustosActionTarget::Daemon(_) = target else {
        return Err(ActionError::Target(
            "REC-01 requires a daemon target".into(),
        ));
    };
    const LABEL: &str = "com.verlinpark.daemon";
    let domain = format!("gui/{owner_uid}/{LABEL}");
    runner
        .run(&CommandRequest::new(
            "/bin/launchctl",
            vec!["kickstart".to_string(), "-k".to_string(), domain.clone()],
        ))
        .map_err(|error| ActionError::Runner(error.to_string()))?;
    runner
        .run(&CommandRequest::new(
            "/bin/launchctl",
            vec!["print".to_string(), domain.clone()],
        ))
        .map_err(|error| ActionError::Runner(error.to_string()))?;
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
    let receipt_bytes = canonical_json(&receipt)?;
    let receipt_sha256 = sha256_hex(&receipt_bytes);
    let audit = append_audit(
        layout,
        expected_uid,
        AuditEvent {
            recorded_at_unix: now_unix,
            kind: "action.requested".to_string(),
            action_id: CUSTOS_ACTION_REC_01.to_string(),
            intent_id: signed.payload.intent_id.clone(),
            epoch: record.epoch,
            target_hash: target_hash.clone(),
            signer_roles: verified.signer_roles,
            receipt_file: format!("local-daemon:{LABEL}"),
            receipt_sha256: receipt_sha256.clone(),
        },
    )?;
    Ok(LocalActionOutcome {
        receipt,
        audit,
        receipt_sha256,
    })
}

/// Inputs for the L4 REC-02 verified restore. The backup must already exist and
/// `vp restore` performs the checksum/chain validation; this function only adds
/// the root-gated orchestration: stop the daemon, preserve the current data dir
/// as a corrupt original, restore into a fresh sibling directory, verify the
/// database exists, then atomically rename the fresh directory into place.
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
    let (target_hash, verified) =
        verify_action_intent(layout, expected_uid, record, signed, target, now_unix)?;
    let CustosActionTarget::Daemon(_) = target else {
        return Err(ActionError::Target(
            "REC-02 requires a daemon target".into(),
        ));
    };
    if !request.data_dir.is_dir() {
        return Err(ActionError::Target("REC-02 data dir is missing".into()));
    }
    if request.backup_zip.is_some() == request.repository.is_some() {
        return Err(ActionError::Target(
            "REC-02 requires exactly one of backup zip or repository".into(),
        ));
    }
    if let Some(zip) = &request.backup_zip
        && !zip.is_file()
    {
        return Err(ActionError::Target("REC-02 backup zip is missing".into()));
    }
    if let Some(repository) = &request.repository {
        if !repository.is_dir() {
            return Err(ActionError::Target(
                "REC-02 backup repository is missing".into(),
            ));
        }
        if request
            .passphrase_file
            .as_ref()
            .is_none_or(|path| !path.is_file())
        {
            return Err(ActionError::Target(
                "REC-02 repository restore requires a passphrase file".into(),
            ));
        }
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
    if !request.vp_binary.is_file() {
        return Err(ActionError::Target("REC-02 vp binary is missing".into()));
    }
    if !request.plist.is_file() {
        return Err(ActionError::Target("REC-02 daemon plist is missing".into()));
    }
    let fresh =
        std::path::PathBuf::from(format!("{}.restore-{now_unix}", request.data_dir.display()));
    let original =
        std::path::PathBuf::from(format!("{}.corrupt-{now_unix}", request.data_dir.display()));
    if fresh.exists() || original.exists() {
        return Err(ActionError::Target(
            "REC-02 restore/corrupt path already exists".into(),
        ));
    }
    const LABEL: &str = "com.verlinpark.daemon";
    let domain = format!("gui/{owner_uid}/{LABEL}");
    let gui_domain = format!("gui/{owner_uid}");
    let restart = |runner: &dyn CommandRunner| {
        let _ = runner.run(&CommandRequest::new(
            "/bin/launchctl",
            vec![
                "bootstrap".to_string(),
                gui_domain.clone(),
                request.plist.display().to_string(),
            ],
        ));
        let _ = runner.run(&CommandRequest::new(
            "/bin/launchctl",
            vec!["kickstart".to_string(), "-k".to_string(), domain.clone()],
        ));
    };

    runner
        .run(&CommandRequest::new(
            "/bin/launchctl",
            vec!["bootout".to_string(), domain.clone()],
        ))
        .map_err(|error| ActionError::Runner(error.to_string()))?;
    std::fs::rename(&request.data_dir, &original).map_err(|error| {
        restart(runner);
        ActionError::Runner(format!("preserve corrupt data dir failed: {error}"))
    })?;
    // Carry the current anti-rollback anchor into the fresh directory so
    // `vp restore` still rejects an older repository generation. Without this
    // the renamed-away data dir would hide the anchor and silently allow a
    // rollback.
    let anchor_source = original.join("backup-anchor.json");
    if anchor_source.is_file() {
        std::fs::create_dir_all(&fresh).map_err(|error| {
            let _ = std::fs::rename(&original, &request.data_dir);
            restart(runner);
            ActionError::Runner(format!("prepare restore anchor failed: {error}"))
        })?;
        std::fs::copy(&anchor_source, fresh.join("backup-anchor.json")).map_err(|error| {
            let _ = std::fs::rename(&original, &request.data_dir);
            restart(runner);
            ActionError::Runner(format!("copy restore anchor failed: {error}"))
        })?;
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
    let restore = runner.run(&CommandRequest::new(
        request.vp_binary.display().to_string(),
        restore_args,
    ));
    if let Err(error) = restore {
        let _ = std::fs::rename(&original, &request.data_dir);
        restart(runner);
        return Err(ActionError::Runner(error.to_string()));
    }
    if !fresh.join("verlinpark.db").is_file() {
        let _ = std::fs::rename(&original, &request.data_dir);
        restart(runner);
        return Err(ActionError::Runner(
            "restore did not produce verlinpark.db".into(),
        ));
    }
    // `vp restore` runs as root here, so hand the restored tree to the daemon
    // owner and ensure the plist's log directory exists before launchd starts it.
    let _ = std::fs::create_dir_all(fresh.join("logs"));
    if let Err(error) = runner.run(&CommandRequest::new(
        "/usr/sbin/chown",
        vec![
            "-R".to_string(),
            owner_uid.to_string(),
            fresh.display().to_string(),
        ],
    )) {
        let _ = std::fs::rename(&original, &request.data_dir);
        restart(runner);
        return Err(ActionError::Runner(error.to_string()));
    }
    if let Err(error) = std::fs::rename(&fresh, &request.data_dir) {
        let _ = std::fs::rename(&original, &request.data_dir);
        restart(runner);
        return Err(ActionError::Runner(format!("atomic swap failed: {error}")));
    }
    runner
        .run(&CommandRequest::new(
            "/bin/launchctl",
            vec![
                "bootstrap".to_string(),
                gui_domain.clone(),
                request.plist.display().to_string(),
            ],
        ))
        .map_err(|error| ActionError::Runner(error.to_string()))?;
    runner
        .run(&CommandRequest::new(
            "/bin/launchctl",
            vec!["kickstart".to_string(), "-k".to_string(), domain.clone()],
        ))
        .map_err(|error| ActionError::Runner(error.to_string()))?;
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
    let receipt_bytes = canonical_json(&receipt)?;
    let receipt_sha256 = sha256_hex(&receipt_bytes);
    let audit = append_audit(
        layout,
        expected_uid,
        AuditEvent {
            recorded_at_unix: now_unix,
            kind: "action.applied".to_string(),
            action_id: CUSTOS_ACTION_REC_02.to_string(),
            intent_id: signed.payload.intent_id.clone(),
            epoch: record.epoch,
            target_hash: target_hash.clone(),
            signer_roles: verified.signer_roles,
            receipt_file: format!("local-restore:{LABEL}"),
            receipt_sha256: receipt_sha256.clone(),
        },
    )?;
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
    let discovery = read_discovery(data_dir)?;
    let params = CustosActionApplyParams {
        target: target.clone(),
        attestation: attestation.clone(),
        intent: Some(protocol_intent(signed)),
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
