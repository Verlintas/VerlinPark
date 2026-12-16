//! Scoped CUSTOS daemon action bridge (L2a/L2b/L3a).
//!
//! The daemon accepts exactly one method, `custos.action.apply`, and a closed
//! action catalog:
//!
//! - `RPR-01`: reclaim one expired runtime lease (L2a);
//! - `RPR-02`: release one exact stale plan-task claim (L2b);
//! - `RPR-03`: reattach one interrupted top-level run under `auto_resume` (L2d);
//! - `RPR-04`: replay/repair covered projections of one quiescent session (L2b);
//! - `RPR-05`: requeue one interrupted/transient plan task under the retry cap (L2d);
//! - `RPR-06`: remove one stale daemon-owned session scratch (L2c);
//! - `RPR-07`: restart one policy-enabled supervised process (L2c);
//! - `CTN-01`: cooperatively pause one live session (L3a);
//! - `CTN-02`: cooperatively preempt one live session (L3a);
//! - `CTN-03`: stop one verified supervised process group (L3b);
//! - `CTN-04`: quarantine one session worktree/branch (L3c);
//! - `CTN-05`: quarantine one merge-queue entry (L3c);
//! - `CTN-06`: freeze new project dispatch/admission (L3d);
//! - `CTN-07`: release one expired GUI lease (L3b);
//! - `REC-03`: enter project/daemon safe mode: no dispatch, no merge, read-only tools;
//! - `REC-04`: request cooperative preemption of every locally live session.
//!
//! The root executor verifies the 2-of-3 intent and signs a short-lived
//! install-key attestation. The daemon independently verifies the carried
//! 2-of-3 quorum, the attestation, the Advanced marker's install id/epoch/root
//! key id, and the install-key signature. When a signed
//! `public/keys/key-history.json` exists, role and install keys resolve through
//! its active/retired-grace records; a missing history keeps the legacy
//! current-key behavior, while a present-but-invalid history fails closed.
//!
//! Explicit limitations:
//!
//! - retired install keys are accepted only inside their signed grace window
//!   and only for an epoch at or before the current marker epoch; a revoked key
//!   is never accepted;
//! - `CTN-01`/`CTN-02` call the existing operator pause/preempt paths. Pause is
//!   cooperative at a turn/tool boundary; preemption may interrupt a provider
//!   stream between chunks, but neither path kills a process or bypasses
//!   approvals, budgets, the Verifier, or the Integrator;
//! - receipts are operational SQLite rows, not merge evidence or a distributed
//!   exactly-once record.
//!
//! This module also does not approve approvals, widen sandbox/write scope, or
//! touch any resource other than the exact RPR-01/RPR-02/RPR-04 target.

use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::{Value, json};

use vp_protocol::custos::{
    ACTION_ATTESTATION_SCHEMA, ACTION_STATUS_APPLIED, ACTION_STATUS_POSTCONDITION_FAILED,
    ACTION_STATUS_REQUESTED, CUSTOS_ACTION_CTN_01, CUSTOS_ACTION_CTN_02, CUSTOS_ACTION_CTN_03,
    CUSTOS_ACTION_CTN_04, CUSTOS_ACTION_CTN_05, CUSTOS_ACTION_CTN_06, CUSTOS_ACTION_CTN_07,
    CUSTOS_ACTION_EXPIRED, CUSTOS_ACTION_REC_03, CUSTOS_ACTION_REC_04, CUSTOS_ACTION_REPLAYED,
    CUSTOS_ACTION_RPR_01, CUSTOS_ACTION_RPR_02, CUSTOS_ACTION_RPR_03, CUSTOS_ACTION_RPR_04,
    CUSTOS_ACTION_RPR_05, CUSTOS_ACTION_RPR_06, CUSTOS_ACTION_RPR_07, CUSTOS_ACTION_UNAVAILABLE,
    CUSTOS_ATTESTATION_INVALID, CUSTOS_GUI_LEASE_LIVE, CUSTOS_GUI_LEASE_MISSING,
    CUSTOS_GUI_LEASE_RELEASE_FAILED, CUSTOS_INTENT_SCHEMA, CUSTOS_POSTCONDITION_FAILED,
    CUSTOS_PROCESS_POLICY_OFF, CUSTOS_PROCESS_RESTART_BLOCKED, CUSTOS_PROCESS_STOP_FAILED,
    CUSTOS_PROCESS_STOP_MISSING, CUSTOS_PROCESS_TARGET_LIVE, CUSTOS_PROCESS_TARGET_MISSING,
    CUSTOS_PROJECTION_REPAIR_INCOMPLETE, CUSTOS_PROJECTION_REPAIR_UNAVAILABLE,
    CUSTOS_QUARANTINE_TARGET_MISSING, CUSTOS_QUORUM_REQUIRED, CUSTOS_RUN_POLICY_OFF,
    CUSTOS_RUN_RESUME_BLOCKED, CUSTOS_RUN_TARGET_MISSING, CUSTOS_SCRATCH_NOT_STALE,
    CUSTOS_SCRATCH_TARGET_MISMATCH, CUSTOS_SCRATCH_UNAVAILABLE, CUSTOS_SESSION_ACTION_UNAVAILABLE,
    CUSTOS_SESSION_IMPORTED, CUSTOS_SESSION_NOT_RUNNING, CUSTOS_SESSION_STATUS_MISMATCH,
    CUSTOS_TARGET_LIVE, CUSTOS_TARGET_MISMATCH, CUSTOS_TARGET_MISSING, CUSTOS_TASK_CLAIM_LIVE,
    CUSTOS_TASK_CLAIM_MISSING, CUSTOS_TASK_CLAIM_NOT_STALE, CUSTOS_TASK_RETRY_BLOCKED,
    CUSTOS_TASK_RETRY_CAP, CUSTOS_TASK_RETRY_MISSING, CUSTOS_TASK_RETRY_NOT_TRANSIENT,
    CUSTOS_TASK_RETRY_POLICY_OFF, CustosActionApplyParams, CustosActionAttestation,
    CustosActionReceipt, CustosActionTarget, CustosSignedIntent, DAEMON_POSTCONDITION_SAFE_MODE,
    DAEMON_POSTCONDITION_SESSIONS_STOP_REQUESTED, GUI_POSTCONDITION_RELEASED, KEY_HISTORY_RELATIVE,
    MAX_ACTION_ATTESTATION_TTL_SECS, MAX_ACTION_CLOCK_SKEW_SECS, MAX_CUSTOS_INTENT_SIGNATURES,
    MAX_CUSTOS_INTENT_TTL_SECS, MAX_SCRATCH_CLEANUP_BYTES, MAX_SCRATCH_CLEANUP_ENTRIES,
    MERGE_ENTRY_POSTCONDITION_QUARANTINED, PROCESS_POSTCONDITION_RESTART_SCHEDULED,
    PROCESS_POSTCONDITION_STOPPED, PROJECT_POSTCONDITION_DISPATCH_FROZEN,
    PROJECT_POSTCONDITION_SAFE_MODE, PROJECTION_POSTCONDITION_CONSISTENT,
    PROJECTION_POSTCONDITION_REPAIRED, RUN_POSTCONDITION_RESUMED, SCRATCH_POSTCONDITION_ABSENT,
    SCRATCH_POSTCONDITION_CLEANED, SESSION_POSTCONDITION_PAUSE_REQUESTED,
    SESSION_POSTCONDITION_PREEMPT_REQUESTED, SESSION_POSTCONDITION_PREEMPTED, STALE_SCRATCH_SECS,
    SessionTarget, TASK_POSTCONDITION_RETRY_QUEUED, WORKTREE_POSTCONDITION_QUARANTINED,
    action_install_key_id, custos_intent_hash, read_public_key, read_verified_key_history,
};
use vp_protocol::types::Session;
use vp_store::store::{
    CustosActionReclaimOutcome, CustosActionReclaimRequest, CustosActionStoreError,
    CustosDaemonActionRequest, CustosProjectActionRequest, CustosScopedActionRequest,
    CustosSessionActionOutcome, CustosSessionActionRequest, CustosTaskClaimReleaseOutcome,
    CustosTaskClaimReleaseRequest,
};

use crate::Engine;
use crate::agent::AgentService;
use crate::custos_guard::CustosGuard;

const MAX_INSTALL_ID_CHARS: usize = 128;
const MAX_KEY_ID_CHARS: usize = 128;
const MAX_SIGNATURE_BASE64_CHARS: usize = 256;

/// Typed action failure. The code is stable; message/hint are advisory.
#[derive(Debug, Clone)]
pub struct CustosActionError {
    pub code: &'static str,
    pub message: String,
    pub retryable: bool,
    pub hint: &'static str,
}

impl CustosActionError {
    fn new(
        code: &'static str,
        message: impl Into<String>,
        retryable: bool,
        hint: &'static str,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            retryable,
            hint,
        }
    }

    pub fn data(&self) -> Value {
        json!({
            "code": self.code,
            "message": self.message,
            "retryable": self.retryable,
            "hint": self.hint,
        })
    }
}

impl std::fmt::Display for CustosActionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "error[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for CustosActionError {}

fn invalid(message: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_ATTESTATION_INVALID,
        message,
        false,
        "request a fresh CUSTOS action intent and attestation from the root executor",
    )
}

fn unavailable(message: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_ACTION_UNAVAILABLE,
        message,
        false,
        "install CUSTOS Advanced and keep the root-owned marker/key files readable",
    )
}

fn replayed_conflict() -> CustosActionError {
    CustosActionError::new(
        CUSTOS_ACTION_REPLAYED,
        "the intent id was already used for a different action target",
        false,
        "use a new intent id for a different action target",
    )
}

fn target_live(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_TARGET_LIVE,
        format!("target runtime lease is live: {}", reason.into()),
        true,
        "wait for the lease to expire and its owner process to exit, then retry",
    )
}

fn target_missing() -> CustosActionError {
    CustosActionError::new(
        CUSTOS_TARGET_MISSING,
        "target runtime lease is missing or already released",
        false,
        "re-read runtime.leases; do not reuse an old target",
    )
}

fn target_mismatch(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_TARGET_MISMATCH,
        format!("action target does not match: {}", reason.into()),
        false,
        "use the exact action target and action id the root intent commits to",
    )
}

fn session_imported() -> CustosActionError {
    CustosActionError::new(
        CUSTOS_SESSION_IMPORTED,
        "imported sessions are read-only archives",
        false,
        "create or rehydrate a live session before requesting containment",
    )
}

fn session_not_running(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_SESSION_NOT_RUNNING,
        format!("session is not running: {}", reason.into()),
        true,
        "wait for a live run or target a different session; an ended run has no containment boundary",
    )
}

fn session_status_mismatch(expected: &str, actual: &str) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_SESSION_STATUS_MISMATCH,
        format!("session status is {actual:?}, expected {expected:?}"),
        true,
        "re-read the session status and sign a fresh intent for the current target",
    )
}

fn session_action_unavailable(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_SESSION_ACTION_UNAVAILABLE,
        format!(
            "the session containment action is unavailable: {}",
            reason.into()
        ),
        false,
        "inspect the live run state; this slice never falls back to a process kill",
    )
}

fn task_claim_missing() -> CustosActionError {
    CustosActionError::new(
        CUSTOS_TASK_CLAIM_MISSING,
        "the plan-task claim is missing or was re-claimed",
        true,
        "re-read task.queue and sign a fresh intent for the current claim",
    )
}

fn task_claim_live(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_TASK_CLAIM_LIVE,
        format!("the plan-task claim is still live: {}", reason.into()),
        true,
        "wait for the session/run/lease owner to end before releasing the claim",
    )
}

fn task_claim_not_stale(age_secs: i64, required_secs: i64) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_TASK_CLAIM_NOT_STALE,
        format!("the plan-task claim is {age_secs}s old; {required_secs}s is required"),
        true,
        "wait for the claim age threshold before requesting RPR-02",
    )
}

fn projection_repair_incomplete() -> CustosActionError {
    CustosActionError::new(
        CUSTOS_PROJECTION_REPAIR_INCOMPLETE,
        "the covered replay/repair path did not make the session projections consistent",
        false,
        "inspect session.replay mismatches; this action never repairs outside the covered projections",
    )
}

fn scratch_unavailable(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_SCRATCH_UNAVAILABLE,
        format!(
            "the session scratch cleanup is unavailable: {}",
            reason.into()
        ),
        true,
        "inspect the session state and daemon-owned sandbox/session directory",
    )
}

fn scratch_not_stale(age_secs: i64) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_SCRATCH_NOT_STALE,
        format!("the scratch directory is only {age_secs}s old; {STALE_SCRATCH_SECS}s is required"),
        true,
        "wait for the fixed scratch idle threshold before requesting RPR-06",
    )
}

fn scratch_target_mismatch(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_SCRATCH_TARGET_MISMATCH,
        format!("the scratch directory changed: {}", reason.into()),
        false,
        "re-read the session scratch state and sign a fresh intent",
    )
}

fn process_target_missing() -> CustosActionError {
    CustosActionError::new(
        CUSTOS_PROCESS_TARGET_MISSING,
        "the supervised process target no longer exists",
        true,
        "re-read process.list and sign a fresh intent for the current row",
    )
}

fn process_target_live(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_PROCESS_TARGET_LIVE,
        format!(
            "the supervised process is still live or ambiguous: {}",
            reason.into()
        ),
        true,
        "inspect process.status; a live or ambiguous process is never restarted by CUSTOS",
    )
}

fn process_policy_off() -> CustosActionError {
    CustosActionError::new(
        CUSTOS_PROCESS_POLICY_OFF,
        "the project process policy does not enable restart_on_boot",
        false,
        "enable restart_on_boot explicitly or restart the process through the operator path",
    )
}

fn process_restart_blocked(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_PROCESS_RESTART_BLOCKED,
        format!(
            "the bounded restart path blocked the request: {}",
            reason.into()
        ),
        false,
        "inspect process.status and the project restart policy; do not retry blindly",
    )
}

fn run_target_missing(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_RUN_TARGET_MISSING,
        format!("the durable run target is unavailable: {}", reason.into()),
        true,
        "re-read session.runs and sign a fresh intent for the current interrupted run",
    )
}

fn run_policy_off() -> CustosActionError {
    CustosActionError::new(
        CUSTOS_RUN_POLICY_OFF,
        "the project SessionRunPolicy does not enable auto_resume",
        false,
        "enable auto_resume explicitly or resume the run through the operator path",
    )
}

fn run_resume_blocked(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_RUN_RESUME_BLOCKED,
        format!(
            "the existing run resume preflight refused the run: {}",
            reason.into()
        ),
        false,
        "inspect session.runs and the run journal; this action never bypasses the resume preflight",
    )
}

fn task_retry_missing(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_TASK_RETRY_MISSING,
        format!(
            "the plan-task retry target is unavailable: {}",
            reason.into()
        ),
        true,
        "re-read task.queue and sign a fresh intent for the current task row",
    )
}

fn task_retry_policy_off() -> CustosActionError {
    CustosActionError::new(
        CUSTOS_TASK_RETRY_POLICY_OFF,
        "the project OrchestrationPolicy does not enable auto_retry_failed",
        false,
        "enable auto_retry_failed explicitly or retry the task through the operator path",
    )
}

fn task_retry_not_transient() -> CustosActionError {
    CustosActionError::new(
        CUSTOS_TASK_RETRY_NOT_TRANSIENT,
        "the task failure is not classified as transient",
        false,
        "inspect task.queue last_error; CUSTOS only requeues interrupted or clearly transient failures",
    )
}

fn task_retry_cap(attempts: u32, max_attempts: u32) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_TASK_RETRY_CAP,
        format!("the task has used {attempts}/{max_attempts} orchestration attempts"),
        false,
        "inspect and fix the failure before an explicit operator retry",
    )
}

fn task_retry_blocked(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_TASK_RETRY_BLOCKED,
        format!(
            "the normal plan retry path refused the task: {}",
            reason.into()
        ),
        false,
        "inspect the session state and task row; this action never bypasses the retry path",
    )
}

fn process_stop_missing(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_PROCESS_STOP_MISSING,
        format!("the process stop target is unavailable: {}", reason.into()),
        true,
        "re-read process.list and sign a fresh intent for the current row",
    )
}

fn process_stop_failed(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_PROCESS_STOP_FAILED,
        format!("the bounded process stop failed: {}", reason.into()),
        false,
        "inspect process.status; CUSTOS never signals a PID it cannot verify",
    )
}

fn gui_lease_missing(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_GUI_LEASE_MISSING,
        format!("the GUI lease target is unavailable: {}", reason.into()),
        true,
        "re-read the GUI lease snapshot and sign a fresh intent for the current row",
    )
}

fn gui_lease_live() -> CustosActionError {
    CustosActionError::new(
        CUSTOS_GUI_LEASE_LIVE,
        "the GUI lease has not expired and is never released by CUSTOS",
        true,
        "wait for the lease TTL/grace to elapse before requesting CTN-07",
    )
}

fn quarantine_target_missing(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_QUARANTINE_TARGET_MISSING,
        format!("the quarantine target is unavailable: {}", reason.into()),
        true,
        "re-read the session/merge queue and sign a fresh intent for the current target",
    )
}

fn gui_lease_release_failed(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_GUI_LEASE_RELEASE_FAILED,
        format!(
            "the GUI lease release did not take effect: {}",
            reason.into()
        ),
        false,
        "inspect the GUI lease snapshot and daemon log; do not retry blindly",
    )
}

fn map_store_error(error: CustosActionStoreError) -> CustosActionError {
    match error {
        CustosActionStoreError::TargetMissing => target_missing(),
        CustosActionStoreError::TargetLive { reason } => target_live(reason),
        CustosActionStoreError::TargetMismatch { reason } => target_mismatch(reason),
        CustosActionStoreError::TaskClaimMissing => task_claim_missing(),
        CustosActionStoreError::TaskClaimLive { reason } => task_claim_live(reason),
        CustosActionStoreError::TaskClaimNotStale {
            age_secs,
            required_secs,
        } => task_claim_not_stale(age_secs, required_secs),
        CustosActionStoreError::Replayed => replayed_conflict(),
        CustosActionStoreError::SessionImported => session_imported(),
        CustosActionStoreError::SessionUnavailable(reason) => unavailable(reason),
        CustosActionStoreError::PostconditionFailed => CustosActionError::new(
            CUSTOS_POSTCONDITION_FAILED,
            "the target runtime lease is still active after the scoped reclaim",
            false,
            "inspect runtime.leases and root audit evidence; do not retry blindly",
        ),
        CustosActionStoreError::Internal(error) => CustosActionError::new(
            CUSTOS_ACTION_UNAVAILABLE,
            format!("action store failed: {error:#}"),
            false,
            "inspect the daemon log and retry after the store is healthy",
        ),
        CustosActionStoreError::Database(error) => CustosActionError::new(
            CUSTOS_ACTION_UNAVAILABLE,
            format!("action database failed: {error}"),
            false,
            "inspect the daemon log and retry after the store is healthy",
        ),
        CustosActionStoreError::Json(error) => CustosActionError::new(
            CUSTOS_ACTION_UNAVAILABLE,
            format!("action receipt encoding failed: {error}"),
            false,
            "inspect the daemon log; the receipt table may be corrupt",
        ),
    }
}

fn map_session_store_error(error: CustosActionStoreError) -> CustosActionError {
    match error {
        CustosActionStoreError::SessionUnavailable(reason) => session_not_running(reason),
        other => map_store_error(other),
    }
}

fn valid_hex(text: &str, min: usize, max: usize) -> bool {
    text.len() >= min
        && text.len() <= max
        && text.len().is_multiple_of(2)
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_attestation_shape(
    attestation: &CustosActionAttestation,
    now_unix: i64,
) -> Result<(), CustosActionError> {
    if attestation.schema != ACTION_ATTESTATION_SCHEMA {
        return Err(invalid("attestation schema is not supported"));
    }
    if !matches!(
        attestation.action_id.as_str(),
        CUSTOS_ACTION_RPR_01
            | CUSTOS_ACTION_RPR_02
            | CUSTOS_ACTION_RPR_03
            | CUSTOS_ACTION_RPR_04
            | CUSTOS_ACTION_RPR_05
            | CUSTOS_ACTION_RPR_06
            | CUSTOS_ACTION_RPR_07
            | CUSTOS_ACTION_CTN_01
            | CUSTOS_ACTION_CTN_02
            | CUSTOS_ACTION_CTN_03
            | CUSTOS_ACTION_CTN_04
            | CUSTOS_ACTION_CTN_05
            | CUSTOS_ACTION_CTN_06
            | CUSTOS_ACTION_CTN_07
            | CUSTOS_ACTION_REC_03
            | CUSTOS_ACTION_REC_04
    ) {
        return Err(unavailable(format!(
            "action {:?} is not available",
            attestation.action_id
        )));
    }
    if attestation.install_id.is_empty()
        || attestation.install_id.len() > MAX_INSTALL_ID_CHARS
        || attestation.install_id.chars().any(char::is_control)
    {
        return Err(invalid("attestation install id is invalid"));
    }
    if !valid_hex(&attestation.intent_id, 32, 64) {
        return Err(invalid("attestation intent id is not lowercase hex"));
    }
    if !valid_hex(&attestation.intent_hash, 64, 64) {
        return Err(invalid("attestation intent hash is invalid"));
    }
    if !valid_hex(&attestation.target_hash, 64, 64) {
        return Err(invalid("attestation target hash is invalid"));
    }
    if attestation.epoch == 0 {
        return Err(invalid("attestation epoch is zero"));
    }
    if attestation.key_id.is_empty()
        || attestation.key_id.len() > MAX_KEY_ID_CHARS
        || attestation.key_id.chars().any(char::is_control)
    {
        return Err(invalid("attestation key id is invalid"));
    }
    if attestation.expires_at_unix <= attestation.issued_at_unix {
        return Err(invalid("attestation validity window is invalid"));
    }
    if attestation.expires_at_unix <= now_unix {
        return Err(CustosActionError::new(
            CUSTOS_ACTION_EXPIRED,
            "action attestation has expired",
            true,
            "request a fresh attestation from the root executor",
        ));
    }
    if attestation.issued_at_unix > now_unix.saturating_add(MAX_ACTION_CLOCK_SKEW_SECS) {
        return Err(invalid("attestation is not yet valid"));
    }
    if attestation
        .expires_at_unix
        .saturating_sub(attestation.issued_at_unix)
        > MAX_ACTION_ATTESTATION_TTL_SECS
    {
        return Err(invalid("attestation lifetime is too long"));
    }
    let signature = attestation
        .signature
        .as_deref()
        .filter(|signature| signature.len() <= MAX_SIGNATURE_BASE64_CHARS)
        .ok_or_else(|| invalid("attestation signature is missing"))?;
    let signature = BASE64
        .decode(signature)
        .map_err(|_| invalid("attestation signature is not base64"))?;
    if signature.len() != 64 {
        return Err(invalid("attestation signature has the wrong length"));
    }
    Ok(())
}

fn read_install_public_key(guard: &CustosGuard) -> Result<[u8; 32], CustosActionError> {
    let path = guard.install_public_key_path();
    let metadata = fs::symlink_metadata(&path)
        .map_err(|_| invalid(format!("install public key is missing: {}", path.display())))?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(invalid("install public key is not a regular file"));
    }
    if metadata.len() != 32 {
        return Err(invalid("install public key has the wrong length"));
    }
    if metadata.mode() & 0o022 != 0 {
        return Err(invalid("install public key is group/other writable"));
    }
    if guard.require_root_owner() && metadata.uid() != 0 {
        return Err(invalid("install public key is not root-owned"));
    }
    let bytes = fs::read(&path).map_err(|_| {
        invalid(format!(
            "install public key is unreadable: {}",
            path.display()
        ))
    })?;
    if bytes.len() != 32 {
        return Err(invalid("install public key has the wrong length"));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    Ok(key)
}

fn role_public_key(
    guard: &CustosGuard,
    role: vp_protocol::custos::CustosIntentRole,
    key_id: &str,
    install_id: &str,
    now_unix: i64,
) -> Result<[u8; 32], CustosActionError> {
    let history_path = guard.public_keys_dir().join(KEY_HISTORY_RELATIVE);
    let install_key = read_install_public_key(guard)?;
    let history_present = match fs::symlink_metadata(&history_path) {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(invalid(format!(
                "CUSTOS key history metadata is unreadable: {error}"
            )));
        }
    };
    if history_present {
        let history =
            read_verified_key_history(&history_path, guard.require_root_owner(), &install_key)
                .ok_or_else(|| invalid("CUSTOS key history is missing or invalid"))?;
        if history.install_id != install_id {
            return Err(invalid("key history install id does not match the intent"));
        }
        return history
            .role_public_key(role.as_str(), key_id, now_unix)
            .ok_or_else(|| {
                invalid(format!(
                    "role key {} is not active and has no valid grace window",
                    role.as_str()
                ))
            });
    }
    let path = guard
        .public_keys_dir()
        .join(format!("{}.pub", role.as_str()));
    let key = read_public_key(&path, guard.require_root_owner()).ok_or_else(|| {
        invalid(format!(
            "published {} role key is missing or not readable",
            role.as_str()
        ))
    })?;
    if key_id != action_install_key_id(&key) {
        return Err(invalid(format!(
            "signed intent {} key id does not match the published key",
            role.as_str()
        )));
    }
    Ok(key)
}

fn attestation_public_key(
    guard: &CustosGuard,
    key_id: &str,
    install_id: &str,
    now_unix: i64,
) -> Result<[u8; 32], CustosActionError> {
    let current = read_install_public_key(guard)?;
    if key_id == action_install_key_id(&current) {
        return Ok(current);
    }
    let history_path = guard.public_keys_dir().join(KEY_HISTORY_RELATIVE);
    let history = read_verified_key_history(&history_path, guard.require_root_owner(), &current)
        .ok_or_else(|| invalid("install key is not current and key history is invalid"))?;
    if history.install_id != install_id {
        return Err(invalid(
            "key history install id does not match the attestation",
        ));
    }
    history
        .install_public_key(key_id, now_unix)
        .ok_or_else(|| invalid("install key is revoked or outside its grace window"))
}

fn verify_intent_quorum(
    guard: &CustosGuard,
    intent: &CustosSignedIntent,
    attestation: &CustosActionAttestation,
    target_hash: &str,
    now_unix: i64,
) -> Result<(), CustosActionError> {
    if intent.schema != CUSTOS_INTENT_SCHEMA || intent.payload.version != 1 {
        return Err(invalid("signed intent schema or version is invalid"));
    }
    let payload = &intent.payload;
    if payload.intent_id != attestation.intent_id
        || payload.action_id != attestation.action_id
        || payload.epoch != attestation.epoch
        || payload.target_hash != target_hash
        || payload.target_hash != attestation.target_hash
    {
        return Err(invalid(
            "signed intent does not match the attested action, epoch, or target",
        ));
    }
    if payload.expires_at_unix <= payload.issued_at_unix
        || payload.expires_at_unix <= now_unix
        || payload.issued_at_unix > now_unix.saturating_add(MAX_ACTION_CLOCK_SKEW_SECS)
    {
        return Err(invalid("signed intent is expired or not yet valid"));
    }
    if payload
        .expires_at_unix
        .saturating_sub(payload.issued_at_unix)
        > MAX_CUSTOS_INTENT_TTL_SECS
    {
        return Err(invalid("signed intent lifetime exceeds the maximum"));
    }
    if attestation.expires_at_unix > payload.expires_at_unix {
        return Err(invalid(
            "install-key attestation outlives the signed intent",
        ));
    }
    let intent_hash = custos_intent_hash(intent)
        .map_err(|error| invalid(format!("signed intent canonicalization failed: {error}")))?;
    if intent_hash != attestation.intent_hash {
        return Err(invalid(
            "signed intent hash does not match the install-key attestation",
        ));
    }
    if intent.signatures.is_empty() || intent.signatures.len() > MAX_CUSTOS_INTENT_SIGNATURES {
        return Err(invalid("signed intent has an invalid signature count"));
    }
    let message = payload
        .signing_message()
        .map_err(|error| invalid(format!("intent canonicalization failed: {error}")))?;
    let mut roles = Vec::new();
    for signature in &intent.signatures {
        if !signature.role.votes() {
            return Err(invalid("signed intent contains a non-voting role"));
        }
        if roles.contains(&signature.role) {
            return Err(invalid("signed intent contains a duplicate role"));
        }
        let key = role_public_key(
            guard,
            signature.role,
            &signature.key_id,
            &attestation.install_id,
            now_unix,
        )?;
        let signature_bytes = BASE64
            .decode(&signature.signature)
            .map_err(|_| invalid("signed intent role signature is not base64"))?;
        if signature_bytes.len() != 64 {
            return Err(invalid("signed intent role signature has the wrong length"));
        }
        UnparsedPublicKey::new(&ED25519, key)
            .verify(&message, &signature_bytes)
            .map_err(|_| {
                invalid(format!(
                    "signed intent {} role signature is invalid",
                    signature.role.as_str()
                ))
            })?;
        roles.push(signature.role);
    }
    if roles.len() < CUSTOS_QUORUM_REQUIRED {
        return Err(invalid(format!(
            "signed intent has {} voting roles; {} required",
            roles.len(),
            CUSTOS_QUORUM_REQUIRED
        )));
    }
    Ok(())
}

fn verify_history_generation(
    guard: &CustosGuard,
    marker: &vp_protocol::custos::CustosAdvancedMarker,
) -> Result<(), CustosActionError> {
    let history_path = guard.public_keys_dir().join(KEY_HISTORY_RELATIVE);
    let history_present = match fs::symlink_metadata(&history_path) {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(invalid(format!(
                "CUSTOS key history metadata is unreadable: {error}"
            )));
        }
    };
    if !history_present {
        // Legacy installs with no published history keep the per-role key path.
        // A marker that claims a non-zero history generation without a history
        // file is tampered or rolled back and fails closed.
        if marker.key_history_generation == 0 {
            return Ok(());
        }
        return Err(invalid("CUSTOS key history is missing"));
    }
    let install = read_install_public_key(guard)?;
    let history = read_verified_key_history(&history_path, guard.require_root_owner(), &install)
        .ok_or_else(|| invalid("CUSTOS key history is missing or invalid"))?;
    if marker.key_history_generation == 0 {
        return Err(invalid(
            "signed marker has no key history generation after history initialization",
        ));
    }
    if history.generation < marker.key_history_generation {
        return Err(invalid(
            "CUSTOS key history generation is older than the signed marker",
        ));
    }
    Ok(())
}

fn validate_attestation_epoch(
    marker_epoch: Option<u64>,
    attestation_epoch: u64,
    current_key: bool,
) -> Result<(), CustosActionError> {
    if current_key {
        if marker_epoch != Some(attestation_epoch) {
            return Err(invalid("attestation epoch does not match the marker"));
        }
        return Ok(());
    }
    // A retired install key may only attest an epoch at or before the current
    // marker epoch. The marker itself is signed by the current install key.
    match marker_epoch {
        Some(marker_epoch) if attestation_epoch <= marker_epoch => Ok(()),
        Some(_) => Err(invalid(
            "retired install key attested an epoch newer than the marker",
        )),
        None => Err(invalid(
            "historical install key requires an epoch-bound Advanced marker",
        )),
    }
}

fn verify_attestation(
    guard: &CustosGuard,
    target: &CustosActionTarget,
    attestation: &CustosActionAttestation,
    intent: Option<&CustosSignedIntent>,
    now_unix: i64,
) -> Result<(), CustosActionError> {
    if guard.current_tier() != vp_protocol::custos::CustosTier::Advanced {
        return Err(unavailable("CUSTOS Advanced is not installed"));
    }
    let Some(marker) = guard.marker() else {
        return Err(unavailable("CUSTOS Advanced marker is missing"));
    };
    if !marker.is_compatible() {
        return Err(unavailable("CUSTOS Advanced marker is invalid"));
    }
    if marker.install_id != attestation.install_id {
        return Err(invalid("attestation install id does not match the marker"));
    }
    verify_history_generation(guard, &marker)?;
    if !target.matches_action(&attestation.action_id) {
        return Err(target_mismatch(
            "target kind does not match the attested action",
        ));
    }
    let target_hash = target
        .target_hash_for_action(&attestation.action_id)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    if attestation.target_hash != target_hash {
        return Err(target_mismatch(
            "attestation target hash does not match the supplied target",
        ));
    }
    match (guard.requires_quorum(), intent) {
        (true, None) => {
            return Err(invalid(
                "signed intent is required for independently verified quorum",
            ));
        }
        (_, Some(intent)) => {
            verify_intent_quorum(guard, intent, attestation, &target_hash, now_unix)?;
        }
        (false, None) => {}
    }
    let current_key = read_install_public_key(guard)?;
    let current_key_id = action_install_key_id(&current_key);
    if marker.root_key_id != current_key_id {
        return Err(invalid(
            "marker root key id does not match the published install key",
        ));
    }
    let key = attestation_public_key(
        guard,
        &attestation.key_id,
        &attestation.install_id,
        now_unix,
    )?;
    if attestation.key_id != action_install_key_id(&key) {
        return Err(invalid(
            "attestation key id does not match an active or in-grace install key",
        ));
    }
    validate_attestation_epoch(
        marker.epoch,
        attestation.epoch,
        attestation.key_id == current_key_id,
    )?;
    let signature = attestation
        .signature
        .as_deref()
        .ok_or_else(|| invalid("attestation signature is missing"))?;
    let signature = BASE64
        .decode(signature)
        .map_err(|_| invalid("attestation signature is not base64"))?;
    let message = attestation
        .signing_message()
        .map_err(|error| invalid(format!("attestation canonicalization failed: {error}")))?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&message, &signature)
        .map_err(|_| invalid("attestation signature is invalid"))
}

fn verify_request(
    guard: &CustosGuard,
    params: &CustosActionApplyParams,
    now_unix: i64,
) -> Result<(), CustosActionError> {
    params.target.validate().map_err(target_mismatch)?;
    validate_attestation_shape(&params.attestation, now_unix)?;
    verify_attestation(
        guard,
        &params.target,
        &params.attestation,
        params.intent.as_ref(),
        now_unix,
    )
}

fn receipt_matches(
    receipt: &CustosActionReceipt,
    action_id: &str,
    target_hash: &str,
    session_id: &str,
) -> bool {
    receipt.action_id == action_id
        && receipt.target_hash == target_hash
        && receipt.session_id == session_id
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Verify and apply one RPR-01 lease action. Pure of any provider/model call.
pub fn apply(
    store: &vp_store::Store,
    guard: &CustosGuard,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(guard, &params, now_unix)?;
    let CustosActionTarget::RuntimeLease(target) = &params.target else {
        return Err(unavailable("RPR-01 requires a runtime lease target"));
    };

    let request = CustosActionReclaimRequest {
        target: target.clone(),
        action_id: CUSTOS_ACTION_RPR_01.to_string(),
        intent_id: params.attestation.intent_id.clone(),
        intent_hash: params.attestation.intent_hash.clone(),
        current_daemon_id: store.process_owner_instance(),
        now_unix,
    };
    match store
        .reclaim_runtime_lease_for_custos_action(&request)
        .map_err(map_store_error)?
    {
        CustosActionReclaimOutcome::Applied { receipt, .. } => store
            .finalize_custos_reclaim_postcondition(&receipt.intent_id, target, now_unix)
            .map_err(map_store_error),
        CustosActionReclaimOutcome::Replayed { receipt } => {
            if receipt.status != ACTION_STATUS_APPLIED {
                return Err(CustosActionError::new(
                    CUSTOS_POSTCONDITION_FAILED,
                    "the recorded action failed its postcondition",
                    false,
                    "inspect runtime.leases and root audit evidence; do not retry blindly",
                ));
            }
            let mut receipt = receipt;
            receipt.replayed = true;
            Ok(receipt)
        }
    }
}

/// Verify and apply one RPR-02 stale plan-task claim release. Pure of any
/// provider/model call.
pub fn apply_task_claim(
    store: &vp_store::Store,
    guard: &CustosGuard,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(guard, &params, now_unix)?;
    let CustosActionTarget::PlanTask(target) = &params.target else {
        return Err(target_mismatch("RPR-02 requires a plan-task claim target"));
    };
    let request = CustosTaskClaimReleaseRequest {
        target: target.clone(),
        intent_id: params.attestation.intent_id.clone(),
        intent_hash: params.attestation.intent_hash.clone(),
        target_hash: params.attestation.target_hash.clone(),
        now_unix,
    };
    match store
        .release_stale_plan_task_for_custos_action(&request)
        .map_err(map_store_error)?
    {
        CustosTaskClaimReleaseOutcome::Applied { receipt, .. } => Ok(receipt),
        CustosTaskClaimReleaseOutcome::Replayed { mut receipt } => {
            receipt.replayed = true;
            Ok(receipt)
        }
    }
}

enum PreparedSessionAction {
    Replay(CustosActionReceipt),
    Live {
        target: SessionTarget,
        attestation: CustosActionAttestation,
    },
}

fn is_terminal_session_status(status: &str) -> bool {
    matches!(
        status,
        "idle" | "failed" | "cancelled" | "landed" | "interrupted"
    )
}

fn validate_session_status(
    session: &Session,
    target: &SessionTarget,
) -> Result<(), CustosActionError> {
    if session.status == "imported" {
        return Err(session_imported());
    }
    if let Some(expected) = &target.expected_status
        && session.status != *expected
    {
        return Err(session_status_mismatch(expected, &session.status));
    }
    if is_terminal_session_status(&session.status) {
        return Err(session_not_running(format!(
            "the session is {:?}",
            session.status
        )));
    }
    Ok(())
}

fn prepare_session_action(
    store: &vp_store::Store,
    guard: &CustosGuard,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<PreparedSessionAction, CustosActionError> {
    verify_request(guard, &params, now_unix)?;
    let CustosActionTarget::Session(target) = &params.target else {
        return Err(target_mismatch(
            "session containment requires a session target",
        ));
    };
    if let Some(receipt) = store
        .custos_action_receipt(&params.attestation.intent_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action receipt lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
    {
        let target_hash = target
            .target_hash_for_action(&params.attestation.action_id)
            .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
        if receipt_matches(
            &receipt,
            &params.attestation.action_id,
            &target_hash,
            &target.session_id,
        ) {
            return Ok(PreparedSessionAction::Replay(receipt));
        }
        return Err(replayed_conflict());
    }
    let session = store
        .get_session(&target.session_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("session lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
        .ok_or_else(|| session_not_running("session not found"))?;
    validate_session_status(&session, target)?;
    Ok(PreparedSessionAction::Live {
        target: target.clone(),
        attestation: params.attestation,
    })
}

async fn observe_preempt(
    engine: &Engine,
    session_id: &str,
) -> Result<(String, String), CustosActionError> {
    let store = engine.store().clone();
    let id = session_id.to_string();
    let session = tokio::task::spawn_blocking(move || store.get_session(&id))
        .await
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("session lookup task failed: {error}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("session lookup failed: {error}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?;
    if let Some(session) = &session
        && is_terminal_session_status(&session.status)
    {
        return Ok((ACTION_STATUS_APPLIED.to_string(), session.status.clone()));
    }
    let events = engine
        .recent_events_of_kind(session_id, "session.preempted", 10)
        .await
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("preemption event lookup failed: {error}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?;
    if !events.is_empty() {
        return Ok((
            ACTION_STATUS_APPLIED.to_string(),
            SESSION_POSTCONDITION_PREEMPTED.to_string(),
        ));
    }
    Ok((
        ACTION_STATUS_REQUESTED.to_string(),
        SESSION_POSTCONDITION_PREEMPT_REQUESTED.to_string(),
    ))
}

async fn apply_session_action(
    engine: &Engine,
    agent: &AgentService,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    let store = engine.store().clone();
    let guard = engine.custos_guard().clone();
    let params_for_prepare = params.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        prepare_session_action(&store, &guard, params_for_prepare, now_unix)
    })
    .await
    .map_err(|error| {
        CustosActionError::new(
            CUSTOS_ACTION_UNAVAILABLE,
            format!("action preparation task failed: {error}"),
            false,
            "inspect the daemon log and retry after the task runtime is healthy",
        )
    })??;
    let (target, attestation) = match prepared {
        PreparedSessionAction::Replay(mut receipt) => {
            receipt.replayed = true;
            return Ok(receipt);
        }
        PreparedSessionAction::Live {
            target,
            attestation,
        } => (target, attestation),
    };

    if !agent.has_live_run(&target.session_id) {
        return Err(session_not_running("no live run holds the session"));
    }

    let action_id = attestation.action_id.clone();
    let (status, postcondition) = match action_id.as_str() {
        CUSTOS_ACTION_CTN_01 => {
            let paused = agent.pause(&target.session_id).await.map_err(|error| {
                session_action_unavailable(format!("pause request failed: {error:#}"))
            })?;
            if !paused {
                return Err(session_action_unavailable(
                    "the existing pause path declined this run",
                ));
            }
            (
                ACTION_STATUS_REQUESTED.to_string(),
                SESSION_POSTCONDITION_PAUSE_REQUESTED.to_string(),
            )
        }
        CUSTOS_ACTION_CTN_02 => {
            if !agent.run_is_preempted(&target.session_id) {
                let result = agent
                    .preempt(
                        &target.session_id,
                        Some("CUSTOS CTN-02 cooperative containment"),
                    )
                    .await
                    .map_err(|error| {
                        session_action_unavailable(format!("preempt request failed: {error:#}"))
                    })?;
                if !result.preempted {
                    return Err(session_action_unavailable(result.detail));
                }
            }
            observe_preempt(engine, &target.session_id).await?
        }
        _ => {
            return Err(unavailable(format!(
                "action {action_id:?} is not a session containment action"
            )));
        }
    };

    let target_hash = target
        .target_hash_for_action(&action_id)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    let store = engine.store().clone();
    let request = CustosSessionActionRequest {
        target,
        action_id,
        intent_id: attestation.intent_id,
        intent_hash: attestation.intent_hash,
        target_hash,
        status,
        postcondition,
        now_unix,
    };
    let outcome = tokio::task::spawn_blocking(move || store.record_custos_session_action(&request))
        .await
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action recording task failed: {error}"),
                false,
                "inspect the daemon log and retry after the task runtime is healthy",
            )
        })?
        .map_err(map_session_store_error)?;
    match outcome {
        CustosSessionActionOutcome::Applied { receipt, .. } => Ok(receipt),
        CustosSessionActionOutcome::Replayed { mut receipt } => {
            receipt.replayed = true;
            Ok(receipt)
        }
    }
}

fn projection_repair_unavailable(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_PROJECTION_REPAIR_UNAVAILABLE,
        format!(
            "the projection repair action is unavailable: {}",
            reason.into()
        ),
        true,
        "inspect the session status and session.replay output, then sign a fresh intent",
    )
}

async fn apply_projection_repair(
    engine: &Engine,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(engine.custos_guard(), &params, now_unix)?;
    let CustosActionTarget::Session(target) = &params.target else {
        return Err(target_mismatch("RPR-04 requires a session target"));
    };
    let target_hash = target
        .target_hash_for_action(CUSTOS_ACTION_RPR_04)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    let store = engine.store().clone();
    if let Some(receipt) = store
        .custos_action_receipt(&params.attestation.intent_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action receipt lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
    {
        if receipt_matches(
            &receipt,
            CUSTOS_ACTION_RPR_04,
            &target_hash,
            &target.session_id,
        ) {
            let mut receipt = receipt;
            receipt.replayed = true;
            return Ok(receipt);
        }
        return Err(replayed_conflict());
    }

    let id = target.session_id.clone();
    let session = tokio::task::spawn_blocking(move || store.get_session(&id))
        .await
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("session lookup task failed: {error}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("session lookup failed: {error}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
        .ok_or_else(|| session_not_running("session not found"))?;
    if session.status == "imported" {
        return Err(session_imported());
    }
    if let Some(expected) = &target.expected_status
        && session.status != *expected
    {
        return Err(session_status_mismatch(expected, &session.status));
    }
    if matches!(
        session.status.as_str(),
        "running" | "paused" | "waiting_input" | "queued" | "starting"
    ) {
        return Err(projection_repair_unavailable(format!(
            "the session is {:?}; stop it before replaying project state",
            session.status
        )));
    }

    let before = engine
        .replay_session(&target.session_id)
        .await
        .map_err(|error| projection_repair_unavailable(format!("replay failed: {error:#}")))?;
    let postcondition = if before.consistent {
        PROJECTION_POSTCONDITION_CONSISTENT
    } else {
        engine
            .repair_session(&target.session_id)
            .await
            .map_err(|error| projection_repair_unavailable(format!("repair failed: {error:#}")))?;
        let after = engine
            .replay_session(&target.session_id)
            .await
            .map_err(|error| {
                projection_repair_unavailable(format!("post-repair replay failed: {error:#}"))
            })?;
        if !after.consistent {
            let failed = CustosSessionActionRequest {
                target: target.clone(),
                action_id: CUSTOS_ACTION_RPR_04.to_string(),
                intent_id: params.attestation.intent_id.clone(),
                intent_hash: params.attestation.intent_hash.clone(),
                target_hash,
                status: ACTION_STATUS_POSTCONDITION_FAILED.to_string(),
                postcondition: "projections_incomplete".to_string(),
                now_unix,
            };
            let store = engine.store().clone();
            let _ =
                tokio::task::spawn_blocking(move || store.record_custos_session_action(&failed))
                    .await;
            return Err(projection_repair_incomplete());
        }
        PROJECTION_POSTCONDITION_REPAIRED
    };

    let store = engine.store().clone();
    let request = CustosSessionActionRequest {
        target: target.clone(),
        action_id: CUSTOS_ACTION_RPR_04.to_string(),
        intent_id: params.attestation.intent_id,
        intent_hash: params.attestation.intent_hash,
        target_hash,
        status: ACTION_STATUS_APPLIED.to_string(),
        postcondition: postcondition.to_string(),
        now_unix,
    };
    let outcome = tokio::task::spawn_blocking(move || store.record_custos_session_action(&request))
        .await
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action recording task failed: {error}"),
                false,
                "inspect the daemon log and retry after the task runtime is healthy",
            )
        })?
        .map_err(map_session_store_error)?;
    match outcome {
        CustosSessionActionOutcome::Applied { receipt, .. } => Ok(receipt),
        CustosSessionActionOutcome::Replayed { mut receipt } => {
            receipt.replayed = true;
            Ok(receipt)
        }
    }
}

struct ScratchPlan {
    path: PathBuf,
    bytes: u64,
    entries: usize,
    age_secs: i64,
    absent: bool,
}

fn is_terminal_scratch_session(status: &str) -> bool {
    matches!(
        status,
        "idle" | "failed" | "cancelled" | "landed" | "interrupted"
    )
}

fn scan_scratch_tree(
    path: &Path,
    entries: &mut usize,
    bytes: &mut u64,
) -> Result<(), CustosActionError> {
    let read = fs::read_dir(path)
        .map_err(|error| scratch_unavailable(format!("read {}: {error}", path.display())))?;
    for entry in read {
        let entry = entry.map_err(|error| scratch_unavailable(format!("read entry: {error}")))?;
        *entries = entries.saturating_add(1);
        if *entries > MAX_SCRATCH_CLEANUP_ENTRIES {
            return Err(scratch_unavailable(format!(
                "scratch has more than {MAX_SCRATCH_CLEANUP_ENTRIES} entries"
            )));
        }
        let metadata = fs::symlink_metadata(entry.path())
            .map_err(|error| scratch_unavailable(format!("metadata entry: {error}")))?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            scan_scratch_tree(&entry.path(), entries, bytes)?;
        } else if file_type.is_file() {
            *bytes = bytes.saturating_add(metadata.len());
            if *bytes > MAX_SCRATCH_CLEANUP_BYTES {
                return Err(scratch_unavailable(format!(
                    "scratch has more than {MAX_SCRATCH_CLEANUP_BYTES} bytes"
                )));
            }
        }
    }
    Ok(())
}

fn prepare_scratch_cleanup(
    store: &vp_store::Store,
    target: &SessionTarget,
    now_unix: i64,
) -> Result<ScratchPlan, CustosActionError> {
    let session = store
        .get_session(&target.session_id)
        .map_err(|error| scratch_unavailable(format!("session lookup failed: {error}")))?
        .ok_or_else(|| scratch_unavailable("session not found"))?;
    if session.status == "imported" {
        return Err(session_imported());
    }
    if let Some(expected) = &target.expected_status
        && session.status != *expected
    {
        return Err(session_status_mismatch(expected, &session.status));
    }
    if !is_terminal_scratch_session(&session.status) {
        return Err(scratch_unavailable(format!(
            "the session is {:?}, not terminal",
            session.status
        )));
    }
    let live = store
        .list_supervised_processes(&target.session_id, false, 500)
        .map_err(|error| scratch_unavailable(format!("process lookup failed: {error}")))?;
    if !live.is_empty() {
        return Err(scratch_unavailable(
            "a supervised process still belongs to this session",
        ));
    }

    let sandbox_root = store.data_dir().join("sandbox");
    match fs::symlink_metadata(&sandbox_root) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() => {
            return Err(scratch_unavailable(
                "the daemon sandbox root is not a regular directory",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(scratch_unavailable(format!(
                "metadata {}: {error}",
                sandbox_root.display()
            )));
        }
    }
    let path = sandbox_root.join(&target.session_id);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ScratchPlan {
                path,
                bytes: 0,
                entries: 0,
                age_secs: 0,
                absent: true,
            });
        }
        Err(error) => {
            return Err(scratch_unavailable(format!(
                "metadata {}: {error}",
                path.display()
            )));
        }
    };
    if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
        return Err(scratch_unavailable(
            "the session scratch path is not a regular directory",
        ));
    }
    let modified = metadata
        .modified()
        .map_err(|error| scratch_unavailable(format!("scratch mtime is unavailable: {error}")))?;
    let modified_unix = modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let age_secs = now_unix.saturating_sub(modified_unix).max(0);
    if age_secs < STALE_SCRATCH_SECS {
        return Err(scratch_not_stale(age_secs));
    }
    let mut entries = 0usize;
    let mut bytes = 0u64;
    scan_scratch_tree(&path, &mut entries, &mut bytes)?;
    Ok(ScratchPlan {
        path,
        bytes,
        entries,
        age_secs,
        absent: false,
    })
}

fn remove_scratch(path: &Path) -> Result<(), CustosActionError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| scratch_unavailable(format!("metadata {}: {error}", path.display())))?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
        return Err(scratch_target_mismatch(
            "the path is no longer a regular directory",
        ));
    }
    fs::remove_dir_all(path)
        .map_err(|error| scratch_unavailable(format!("remove {}: {error}", path.display())))?;
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(scratch_target_mismatch(
            "the scratch path still exists after removal",
        )),
        Err(error) => Err(scratch_unavailable(format!(
            "post-remove metadata failed: {error}"
        ))),
    }
}

async fn record_custos_scoped_action(
    engine: &Engine,
    request: CustosScopedActionRequest,
) -> Result<CustosActionReceipt, CustosActionError> {
    let store = engine.store().clone();
    let outcome = tokio::task::spawn_blocking(move || store.record_custos_scoped_action(&request))
        .await
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action recording task failed: {error}"),
                false,
                "inspect the daemon log and retry after the task runtime is healthy",
            )
        })?
        .map_err(map_session_store_error)?;
    match outcome {
        CustosSessionActionOutcome::Applied { receipt, .. } => Ok(receipt),
        CustosSessionActionOutcome::Replayed { mut receipt } => {
            receipt.replayed = true;
            Ok(receipt)
        }
    }
}

async fn apply_scratch_cleanup(
    engine: &Engine,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(engine.custos_guard(), &params, now_unix)?;
    let CustosActionTarget::Session(target) = &params.target else {
        return Err(target_mismatch("RPR-06 requires a session target"));
    };
    let target_hash = target
        .target_hash_for_action(CUSTOS_ACTION_RPR_06)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    let store = engine.store().clone();
    if let Some(receipt) = store
        .custos_action_receipt(&params.attestation.intent_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action receipt lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
    {
        if receipt_matches(
            &receipt,
            CUSTOS_ACTION_RPR_06,
            &target_hash,
            &target.session_id,
        ) {
            let mut receipt = receipt;
            receipt.replayed = true;
            return Ok(receipt);
        }
        return Err(replayed_conflict());
    }

    let session_id = target.session_id.clone();

    let guard = engine
        .acquire_runtime_lease("session", &session_id, std::time::Duration::from_secs(120))
        .await
        .map_err(|error| {
            scratch_unavailable(format!(
                "could not acquire the maintenance lease: {error:#}"
            ))
        })?;
    // A terminal session can still have a warm computer/browser helper. Stop
    // and release those helpers before their scratch is removed.
    engine.stop_session_computers(&session_id).await;
    let session_id_owned = session_id.clone();
    let target_for_recheck = target.clone();
    let store_for_recheck = store.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        prepare_scratch_cleanup(&store_for_recheck, &target_for_recheck, now_unix)
    })
    .await
    .map_err(|error| scratch_unavailable(format!("scratch recheck task failed: {error}")))?;
    let prepared = match prepared {
        Ok(plan) => plan,
        Err(error) => {
            guard.release().await;
            return Err(error);
        }
    };
    if prepared.path.file_name().and_then(|name| name.to_str()) != Some(session_id_owned.as_str()) {
        guard.release().await;
        return Err(scratch_target_mismatch("scratch path changed"));
    }

    if !prepared.absent {
        let path = prepared.path.clone();
        let removed = tokio::task::spawn_blocking(move || remove_scratch(&path))
            .await
            .map_err(|error| {
                scratch_unavailable(format!("scratch removal task failed: {error}"))
            })?;
        if let Err(error) = removed {
            guard.release().await;
            return Err(error);
        }
    }
    let absent = prepared.absent;
    if !absent
        && let Err(error) = engine
            .append_event(
                &session_id,
                "session.scratch.cleaned",
                json!({
                    "session_id": session_id.clone(),
                    "bytes_freed": prepared.bytes,
                    "entries": prepared.entries,
                    "age_secs": prepared.age_secs,
                    "action_id": CUSTOS_ACTION_RPR_06,
                }),
            )
            .await
    {
        guard.release().await;
        return Err(scratch_unavailable(format!(
            "scratch was removed but its event could not be recorded: {error:#}"
        )));
    }
    let postcondition = if absent {
        SCRATCH_POSTCONDITION_ABSENT
    } else {
        SCRATCH_POSTCONDITION_CLEANED
    };
    let request = CustosScopedActionRequest {
        session_id: session_id.clone(),
        target_kind: "session".to_string(),
        target_ref: Some(session_id),
        action_id: CUSTOS_ACTION_RPR_06.to_string(),
        intent_id: params.attestation.intent_id.clone(),
        intent_hash: params.attestation.intent_hash.clone(),
        target_hash,
        status: ACTION_STATUS_APPLIED.to_string(),
        postcondition: postcondition.to_string(),
        now_unix,
    };
    let outcome = record_custos_scoped_action(engine, request).await;
    guard.release().await;
    outcome
}

fn map_process_restart_error(error: anyhow::Error) -> CustosActionError {
    let text = format!("{error:#}");
    if text.contains("not found") || text.contains("no longer matches") {
        process_target_missing()
    } else if text.contains("still alive")
        || text.contains("identity")
        || text.contains("while it is starting")
        || text.contains("while it is running")
        || text.contains("while it is restarting")
    {
        process_target_live(text)
    } else {
        process_restart_blocked(text)
    }
}

async fn apply_process_restart(
    engine: &Engine,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(engine.custos_guard(), &params, now_unix)?;
    let CustosActionTarget::Process(target) = &params.target else {
        return Err(target_mismatch(
            "RPR-07 requires a supervised process target",
        ));
    };
    let target_hash = target
        .target_hash_for_action(CUSTOS_ACTION_RPR_07)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    let store = engine.store().clone();
    if let Some(receipt) = store
        .custos_action_receipt(&params.attestation.intent_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action receipt lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
    {
        if receipt_matches(
            &receipt,
            CUSTOS_ACTION_RPR_07,
            &target_hash,
            &target.session_id,
        ) {
            let mut receipt = receipt;
            receipt.replayed = true;
            return Ok(receipt);
        }
        return Err(replayed_conflict());
    }
    let session = store
        .get_session(&target.session_id)
        .map_err(|error| process_target_missing_with(format!("session lookup failed: {error}")))?
        .ok_or_else(process_target_missing)?;
    if session.status == "imported" {
        return Err(session_imported());
    }
    let policy = store
        .get_process_policy(&session.project_id)
        .map_err(|error| process_restart_blocked(format!("policy lookup failed: {error}")))?;
    if !policy.restart_on_boot {
        return Err(process_policy_off());
    }
    let row = store
        .get_supervised_process(&target.session_id, &target.process_id)
        .map_err(|error| process_restart_blocked(format!("process lookup failed: {error}")))?
        .ok_or_else(process_target_missing)?;
    if row.state != target.state || row.command_hash != target.command_hash {
        return Err(process_target_missing());
    }
    if matches!(row.state.as_str(), "starting" | "running" | "restarting") {
        return Err(process_target_live(format!(
            "the process is {:?}",
            row.state
        )));
    }
    let supervisor = engine.process_supervisor().clone();
    let result = supervisor
        .request_custos_restart(target)
        .map_err(map_process_restart_error)?;
    let (status, postcondition) = if result.scheduled {
        (
            ACTION_STATUS_APPLIED,
            PROCESS_POSTCONDITION_RESTART_SCHEDULED,
        )
    } else {
        (ACTION_STATUS_POSTCONDITION_FAILED, "restart_blocked")
    };
    let request = CustosScopedActionRequest {
        session_id: target.session_id.clone(),
        target_kind: "supervised_process".to_string(),
        target_ref: Some(target.process_id.clone()),
        action_id: CUSTOS_ACTION_RPR_07.to_string(),
        intent_id: params.attestation.intent_id.clone(),
        intent_hash: params.attestation.intent_hash.clone(),
        target_hash,
        status: status.to_string(),
        postcondition: postcondition.to_string(),
        now_unix,
    };
    let receipt = record_custos_scoped_action(engine, request).await?;
    if result.scheduled {
        Ok(receipt)
    } else {
        Err(process_restart_blocked(result.detail))
    }
}

fn process_target_missing_with(reason: impl Into<String>) -> CustosActionError {
    CustosActionError::new(
        CUSTOS_PROCESS_TARGET_MISSING,
        format!(
            "the supervised process target is unavailable: {}",
            reason.into()
        ),
        true,
        "re-read process.list and sign a fresh intent for the current row",
    )
}

async fn apply_run_reattach(
    engine: &Engine,
    agent: &AgentService,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(engine.custos_guard(), &params, now_unix)?;
    let CustosActionTarget::SessionRun(target) = &params.target else {
        return Err(target_mismatch("RPR-03 requires a session-run target"));
    };
    let target_hash = target
        .target_hash_for_action(CUSTOS_ACTION_RPR_03)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    let store = engine.store().clone();
    if let Some(receipt) = store
        .custos_action_receipt(&params.attestation.intent_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action receipt lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
    {
        if receipt_matches(
            &receipt,
            CUSTOS_ACTION_RPR_03,
            &target_hash,
            &target.session_id,
        ) {
            let mut receipt = receipt;
            receipt.replayed = true;
            return Ok(receipt);
        }
        return Err(replayed_conflict());
    }
    let session = store
        .get_session(&target.session_id)
        .map_err(|error| run_target_missing(format!("session lookup failed: {error}")))?
        .ok_or_else(|| run_target_missing("session not found"))?;
    if session.status == "imported" {
        return Err(session_imported());
    }
    if matches!(
        session.status.as_str(),
        "running" | "paused" | "waiting_input" | "queued" | "starting"
    ) {
        return Err(run_resume_blocked(format!(
            "the session is {:?}",
            session.status
        )));
    }
    let policy = crate::run_journal::policy(engine, &session.project_id)
        .await
        .map_err(|error| run_resume_blocked(format!("policy lookup failed: {error:#}")))?;
    if !policy.auto_resume {
        return Err(run_policy_off());
    }
    let run_id = target.run_id.clone();
    let run = store
        .get_session_run(&run_id)
        .map_err(|error| run_target_missing(format!("run lookup failed: {error}")))?
        .ok_or_else(|| run_target_missing("run not found"))?;
    if run.session_id != target.session_id
        || !run.top_level
        || run.status != target.status
        || run.attempt != target.attempt
    {
        return Err(run_target_missing("the stored run differs from the target"));
    }
    if run.status != "interrupted" {
        return Err(run_target_missing("the run is not interrupted"));
    }
    if run.failure.as_ref().is_some_and(|failure| {
        matches!(
            failure.kind.as_str(),
            "cancelled" | "superseded" | "preempted"
        )
    }) {
        return Err(run_resume_blocked(
            "the interrupted run was explicitly cancelled, superseded, or preempted",
        ));
    }
    let runs = store
        .list_session_runs(&target.session_id, 100)
        .map_err(|error| run_target_missing(format!("run list failed: {error}")))?;
    if runs.iter().any(|run| run.status == "running") {
        return Err(run_resume_blocked("the session already has a live run"));
    }
    let result = agent
        .resume_session_run(
            &target.session_id,
            Some(&target.run_id),
            Some(&params.attestation.intent_id),
        )
        .await
        .map_err(|error| run_resume_blocked(format!("{error:#}")))?;
    if !result.resumed {
        return Err(run_resume_blocked("the resume path returned resumed=false"));
    }
    let request = CustosScopedActionRequest {
        session_id: target.session_id.clone(),
        target_kind: "session_run".to_string(),
        target_ref: Some(target.run_id.clone()),
        action_id: CUSTOS_ACTION_RPR_03.to_string(),
        intent_id: params.attestation.intent_id.clone(),
        intent_hash: params.attestation.intent_hash.clone(),
        target_hash,
        status: ACTION_STATUS_APPLIED.to_string(),
        postcondition: RUN_POSTCONDITION_RESUMED.to_string(),
        now_unix,
    };
    record_custos_scoped_action(engine, request).await
}

fn is_transient_task_failure(status: &str, last_error: Option<&str>) -> bool {
    if status == "interrupted" {
        return true;
    }
    let Some(last_error) = last_error else {
        return false;
    };
    let text = last_error.to_ascii_lowercase();
    [
        "provider",
        "timeout",
        "timed out",
        "connection",
        "temporary",
        "temporarily",
        "rate limit",
        "overloaded",
        "stream",
        "502",
        "503",
        "504",
        "429",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

async fn apply_task_retry(
    engine: &Engine,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(engine.custos_guard(), &params, now_unix)?;
    let CustosActionTarget::PlanTaskRetry(target) = &params.target else {
        return Err(target_mismatch("RPR-05 requires a plan-task retry target"));
    };
    let target_hash = target
        .target_hash_for_action(CUSTOS_ACTION_RPR_05)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    let store = engine.store().clone();
    if let Some(receipt) = store
        .custos_action_receipt(&params.attestation.intent_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action receipt lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
    {
        if receipt_matches(
            &receipt,
            CUSTOS_ACTION_RPR_05,
            &target_hash,
            &target.session_id,
        ) {
            let mut receipt = receipt;
            receipt.replayed = true;
            return Ok(receipt);
        }
        return Err(replayed_conflict());
    }
    let session = store
        .get_session(&target.session_id)
        .map_err(|error| task_retry_missing(format!("session lookup failed: {error}")))?
        .ok_or_else(|| task_retry_missing("session not found"))?;
    if session.status == "imported" {
        return Err(session_imported());
    }
    if !matches!(
        session.status.as_str(),
        "idle" | "failed" | "cancelled" | "draft"
    ) {
        return Err(task_retry_blocked(format!(
            "the session is {:?}; stop it before retrying a task",
            session.status
        )));
    }
    let policy = engine
        .orchestration_policy(&session.project_id)
        .await
        .map_err(|error| task_retry_blocked(format!("policy lookup failed: {error:#}")))?;
    if !policy.auto_retry_failed {
        return Err(task_retry_policy_off());
    }
    if policy.max_attempts == 0 {
        return Err(task_retry_cap(target.attempts, policy.max_attempts));
    }
    let tasks = store
        .list_plan_tasks(None, Some(target.session_id.as_str()))
        .map_err(|error| task_retry_missing(format!("task lookup failed: {error}")))?;
    let task = tasks
        .into_iter()
        .find(|task| task.task_id == target.task_id)
        .ok_or_else(|| task_retry_missing("task not found"))?;
    if task.plan_seq != target.plan_seq
        || task.status != target.status
        || task.attempts != target.attempts
    {
        return Err(task_retry_missing(
            "the stored plan task differs from the target",
        ));
    }
    if !is_transient_task_failure(&task.status, task.last_error.as_deref()) {
        return Err(task_retry_not_transient());
    }
    if task.attempts >= policy.max_attempts {
        return Err(task_retry_cap(task.attempts, policy.max_attempts));
    }
    let retried = engine
        .retry_plan_task(&target.session_id, &target.task_id)
        .await
        .map_err(|error| task_retry_blocked(format!("{error:#}")))?;
    if retried.plan_seq != target.plan_seq || retried.status != "pending" {
        return Err(task_retry_blocked(
            "the normal retry path changed the plan revision or status",
        ));
    }
    let request = CustosScopedActionRequest {
        session_id: target.session_id.clone(),
        target_kind: "plan_task_retry".to_string(),
        target_ref: Some(target.task_id.clone()),
        action_id: CUSTOS_ACTION_RPR_05.to_string(),
        intent_id: params.attestation.intent_id.clone(),
        intent_hash: params.attestation.intent_hash.clone(),
        target_hash,
        status: ACTION_STATUS_APPLIED.to_string(),
        postcondition: TASK_POSTCONDITION_RETRY_QUEUED.to_string(),
        now_unix,
    };
    record_custos_scoped_action(engine, request).await
}

async fn apply_process_stop(
    engine: &Engine,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(engine.custos_guard(), &params, now_unix)?;
    let CustosActionTarget::Process(target) = &params.target else {
        return Err(target_mismatch(
            "CTN-03 requires a supervised process target",
        ));
    };
    let target_hash = target
        .target_hash_for_action(CUSTOS_ACTION_CTN_03)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    let store = engine.store().clone();
    if let Some(receipt) = store
        .custos_action_receipt(&params.attestation.intent_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action receipt lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
    {
        if receipt_matches(
            &receipt,
            CUSTOS_ACTION_CTN_03,
            &target_hash,
            &target.session_id,
        ) {
            let mut receipt = receipt;
            receipt.replayed = true;
            return Ok(receipt);
        }
        return Err(replayed_conflict());
    }
    let session = store
        .get_session(&target.session_id)
        .map_err(|error| process_stop_missing(format!("session lookup failed: {error}")))?
        .ok_or_else(|| process_stop_missing("session not found"))?;
    if session.status == "imported" {
        return Err(session_imported());
    }
    let row = store
        .get_supervised_process(&target.session_id, &target.process_id)
        .map_err(|error| process_stop_missing(format!("process lookup failed: {error}")))?
        .ok_or_else(|| process_stop_missing("process not found"))?;
    if row.state != target.state || row.command_hash != target.command_hash {
        return Err(process_stop_missing(
            "the stored process differs from the target",
        ));
    }
    if matches!(
        row.state.as_str(),
        "exited" | "stopped" | "lost" | "blocked"
    ) {
        return Err(process_stop_missing(
            "the process is already terminal; no signal was sent",
        ));
    }
    let supervisor = engine.process_supervisor().clone();
    let result = supervisor
        .stop(
            &target.session_id,
            &target.process_id,
            Some("TERM"),
            Some(3),
            "custos.action:CTN-03 bounded containment",
        )
        .await
        .map_err(|error| process_stop_failed(format!("{error:#}")))?;
    if !matches!(result.process.state.as_str(), "exited" | "stopped" | "lost") {
        return Err(process_stop_failed(format!(
            "the process ended in state {:?}",
            result.process.state
        )));
    }
    let request = CustosScopedActionRequest {
        session_id: target.session_id.clone(),
        target_kind: "supervised_process".to_string(),
        target_ref: Some(target.process_id.clone()),
        action_id: CUSTOS_ACTION_CTN_03.to_string(),
        intent_id: params.attestation.intent_id.clone(),
        intent_hash: params.attestation.intent_hash.clone(),
        target_hash,
        status: ACTION_STATUS_APPLIED.to_string(),
        postcondition: PROCESS_POSTCONDITION_STOPPED.to_string(),
        now_unix,
    };
    record_custos_scoped_action(engine, request).await
}

async fn apply_gui_lease_release(
    engine: &Engine,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(engine.custos_guard(), &params, now_unix)?;
    let CustosActionTarget::GuiLease(target) = &params.target else {
        return Err(target_mismatch("CTN-07 requires a GUI lease target"));
    };
    let target_hash = target
        .target_hash_for_action(CUSTOS_ACTION_CTN_07)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    let store = engine.store().clone();
    if let Some(receipt) = store
        .custos_action_receipt(&params.attestation.intent_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action receipt lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
    {
        if receipt_matches(
            &receipt,
            CUSTOS_ACTION_CTN_07,
            &target_hash,
            &target.session_id,
        ) {
            let mut receipt = receipt;
            receipt.replayed = true;
            return Ok(receipt);
        }
        return Err(replayed_conflict());
    }
    let session = store
        .get_session(&target.session_id)
        .map_err(|error| gui_lease_missing(format!("session lookup failed: {error}")))?
        .ok_or_else(|| gui_lease_missing("session not found"))?;
    if session.status == "imported" {
        return Err(session_imported());
    }
    let lease = store
        .computer_lease(&target.lease_id)
        .map_err(|error| gui_lease_missing(format!("lease lookup failed: {error}")))?
        .ok_or_else(|| gui_lease_missing("lease not found"))?;
    if lease.generation != target.generation
        || lease.surface != target.surface
        || lease.session_id != target.session_id
        || lease.expires_at != target.expires_at
    {
        return Err(gui_lease_missing(
            "the stored GUI lease differs from the target",
        ));
    }
    let expires = time::OffsetDateTime::parse(
        &lease.expires_at,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|_| gui_lease_missing("the lease expiry is not RFC3339"))?;
    if expires.unix_timestamp() > now_unix {
        return Err(gui_lease_live());
    }
    engine
        .gui_end_session(&target.session_id, "custos.action:CTN-07")
        .await;
    let released = engine
        .release_computer_lease(&target.lease_id)
        .await
        .map_err(|error| gui_lease_release_failed(format!("{error:#}")))?;
    if !released {
        let still_there = store
            .computer_lease(&target.lease_id)
            .map_err(|error| gui_lease_release_failed(format!("{error:#}")))?;
        if still_there.is_some() {
            return Err(gui_lease_release_failed("the lease row still exists"));
        }
    }
    let request = CustosScopedActionRequest {
        session_id: target.session_id.clone(),
        target_kind: "gui_lease".to_string(),
        target_ref: Some(target.lease_id.clone()),
        action_id: CUSTOS_ACTION_CTN_07.to_string(),
        intent_id: params.attestation.intent_id.clone(),
        intent_hash: params.attestation.intent_hash.clone(),
        target_hash,
        status: ACTION_STATUS_APPLIED.to_string(),
        postcondition: GUI_POSTCONDITION_RELEASED.to_string(),
        now_unix,
    };
    record_custos_scoped_action(engine, request).await
}

fn action_time(now_unix: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(now_unix)
        .ok()
        .and_then(|time| {
            time.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_else(vp_protocol::now_rfc3339)
}

async fn apply_worktree_quarantine(
    engine: &Engine,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(engine.custos_guard(), &params, now_unix)?;
    let CustosActionTarget::Worktree(target) = &params.target else {
        return Err(target_mismatch("CTN-04 requires a worktree target"));
    };
    let target_hash = target
        .target_hash_for_action(CUSTOS_ACTION_CTN_04)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    let store = engine.store().clone();
    if let Some(receipt) = store
        .custos_action_receipt(&params.attestation.intent_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action receipt lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
    {
        if receipt_matches(
            &receipt,
            CUSTOS_ACTION_CTN_04,
            &target_hash,
            &target.session_id,
        ) {
            let mut receipt = receipt;
            receipt.replayed = true;
            return Ok(receipt);
        }
        return Err(replayed_conflict());
    }
    let session = store
        .get_session(&target.session_id)
        .map_err(|error| quarantine_target_missing(format!("session lookup failed: {error}")))?
        .ok_or_else(|| quarantine_target_missing("session not found"))?;
    if session.status == "imported" {
        return Err(session_imported());
    }
    if session.branch.as_deref() != Some(target.branch.as_str()) {
        return Err(quarantine_target_missing(
            "the target branch is not the session branch",
        ));
    }
    let target_key = format!("{}:{}", session.id, target.branch);
    store
        .set_custos_containment(
            &session.project_id,
            &session.id,
            vp_protocol::custos::CONTAINMENT_KIND_WORKTREE,
            &target_key,
            "custos.action:CTN-04 worktree quarantine",
            Some(&params.attestation.intent_id),
            &action_time(now_unix),
        )
        .map_err(|error| quarantine_target_missing(format!("containment write failed: {error}")))?;
    let request = CustosScopedActionRequest {
        session_id: target.session_id.clone(),
        target_kind: "worktree_quarantine".to_string(),
        target_ref: Some(target.branch.clone()),
        action_id: CUSTOS_ACTION_CTN_04.to_string(),
        intent_id: params.attestation.intent_id.clone(),
        intent_hash: params.attestation.intent_hash.clone(),
        target_hash,
        status: ACTION_STATUS_APPLIED.to_string(),
        postcondition: WORKTREE_POSTCONDITION_QUARANTINED.to_string(),
        now_unix,
    };
    record_custos_scoped_action(engine, request).await
}

async fn apply_merge_entry_quarantine(
    engine: &Engine,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(engine.custos_guard(), &params, now_unix)?;
    let CustosActionTarget::MergeEntry(target) = &params.target else {
        return Err(target_mismatch("CTN-05 requires a merge-entry target"));
    };
    let target_hash = target
        .target_hash_for_action(CUSTOS_ACTION_CTN_05)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    let store = engine.store().clone();
    if let Some(receipt) = store
        .custos_action_receipt(&params.attestation.intent_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action receipt lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
    {
        if receipt_matches(
            &receipt,
            CUSTOS_ACTION_CTN_05,
            &target_hash,
            &target.session_id,
        ) {
            let mut receipt = receipt;
            receipt.replayed = true;
            return Ok(receipt);
        }
        return Err(replayed_conflict());
    }
    let session = store
        .get_session(&target.session_id)
        .map_err(|error| quarantine_target_missing(format!("session lookup failed: {error}")))?
        .ok_or_else(|| quarantine_target_missing("session not found"))?;
    if session.status == "imported" {
        return Err(session_imported());
    }
    let entry = store
        .get_merge_queue_entry(&target.entry_id)
        .map_err(|error| quarantine_target_missing(format!("entry lookup failed: {error}")))?
        .ok_or_else(|| quarantine_target_missing("merge entry not found"))?;
    if entry.session_id != target.session_id || entry.status == "merged" {
        return Err(quarantine_target_missing(
            "the merge entry does not belong to the session or is already merged",
        ));
    }
    store
        .set_custos_containment(
            &session.project_id,
            &session.id,
            vp_protocol::custos::CONTAINMENT_KIND_MERGE_ENTRY,
            &entry.id,
            "custos.action:CTN-05 merge-entry quarantine",
            Some(&params.attestation.intent_id),
            &action_time(now_unix),
        )
        .map_err(|error| quarantine_target_missing(format!("containment write failed: {error}")))?;
    let request = CustosScopedActionRequest {
        session_id: target.session_id.clone(),
        target_kind: "merge_entry_quarantine".to_string(),
        target_ref: Some(target.entry_id.clone()),
        action_id: CUSTOS_ACTION_CTN_05.to_string(),
        intent_id: params.attestation.intent_id.clone(),
        intent_hash: params.attestation.intent_hash.clone(),
        target_hash,
        status: ACTION_STATUS_APPLIED.to_string(),
        postcondition: MERGE_ENTRY_POSTCONDITION_QUARANTINED.to_string(),
        now_unix,
    };
    record_custos_scoped_action(engine, request).await
}

async fn apply_project_dispatch_freeze(
    engine: &Engine,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(engine.custos_guard(), &params, now_unix)?;
    let CustosActionTarget::ProjectDispatch(target) = &params.target else {
        return Err(target_mismatch("CTN-06 requires a project dispatch target"));
    };
    let target_hash = target
        .target_hash_for_action(CUSTOS_ACTION_CTN_06)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    let store = engine.store().clone();
    if let Some(receipt) = store
        .custos_action_receipt(&params.attestation.intent_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action receipt lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
    {
        if receipt_matches(&receipt, CUSTOS_ACTION_CTN_06, &target_hash, "") {
            let mut receipt = receipt;
            receipt.replayed = true;
            return Ok(receipt);
        }
        return Err(replayed_conflict());
    }
    store
        .get_project(&target.project_id)
        .map_err(|error| quarantine_target_missing(format!("project lookup failed: {error}")))?
        .ok_or_else(|| quarantine_target_missing("project not found"))?;
    store
        .set_custos_project_containment(
            &target.project_id,
            "custos.action:CTN-06 project dispatch freeze",
            Some(&params.attestation.intent_id),
            &action_time(now_unix),
        )
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("containment write failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?;
    let request = CustosProjectActionRequest {
        project_id: target.project_id.clone(),
        action_id: CUSTOS_ACTION_CTN_06.to_string(),
        intent_id: params.attestation.intent_id.clone(),
        intent_hash: params.attestation.intent_hash.clone(),
        target_hash,
        status: ACTION_STATUS_APPLIED.to_string(),
        postcondition: PROJECT_POSTCONDITION_DISPATCH_FROZEN.to_string(),
        now_unix,
    };
    let store = engine.store().clone();
    let outcome = tokio::task::spawn_blocking(move || store.record_custos_project_action(&request))
        .await
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action recording task failed: {error}"),
                false,
                "inspect the daemon log and retry after the task runtime is healthy",
            )
        })?
        .map_err(map_store_error)?;
    let mut receipt = outcome.receipt;
    receipt.replayed = outcome.replayed;
    Ok(receipt)
}

async fn apply_project_safe_mode(
    engine: &Engine,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(engine.custos_guard(), &params, now_unix)?;
    let CustosActionTarget::ProjectDispatch(target) = &params.target else {
        return Err(target_mismatch("REC-03 requires a project dispatch target"));
    };
    let target_hash = target
        .target_hash_for_action(CUSTOS_ACTION_REC_03)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    let store = engine.store().clone();
    if let Some(receipt) = store
        .custos_action_receipt(&params.attestation.intent_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action receipt lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
    {
        if receipt_matches(&receipt, CUSTOS_ACTION_REC_03, &target_hash, "") {
            let mut receipt = receipt;
            receipt.replayed = true;
            return Ok(receipt);
        }
        return Err(replayed_conflict());
    }
    store
        .set_custos_project_safe_mode(
            &target.project_id,
            "custos.action:REC-03 project safe mode",
            Some(&params.attestation.intent_id),
            &action_time(now_unix),
        )
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("safe-mode write failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?;
    let request = CustosProjectActionRequest {
        project_id: target.project_id.clone(),
        action_id: CUSTOS_ACTION_REC_03.to_string(),
        intent_id: params.attestation.intent_id.clone(),
        intent_hash: params.attestation.intent_hash.clone(),
        target_hash,
        status: ACTION_STATUS_APPLIED.to_string(),
        postcondition: PROJECT_POSTCONDITION_SAFE_MODE.to_string(),
        now_unix,
    };
    let store = engine.store().clone();
    let outcome = tokio::task::spawn_blocking(move || store.record_custos_project_action(&request))
        .await
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action recording task failed: {error}"),
                false,
                "inspect the daemon log and retry after the task runtime is healthy",
            )
        })?
        .map_err(map_store_error)?;
    let mut receipt = outcome.receipt;
    receipt.replayed = outcome.replayed;
    Ok(receipt)
}

async fn apply_daemon_safe_mode(
    engine: &Engine,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(engine.custos_guard(), &params, now_unix)?;
    let CustosActionTarget::Daemon(target) = &params.target else {
        return Err(target_mismatch(
            "REC-03 daemon scope requires a daemon target",
        ));
    };
    let target_hash = target
        .target_hash_for_action(CUSTOS_ACTION_REC_03)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    let store = engine.store().clone();
    if let Some(receipt) = store
        .custos_action_receipt(&params.attestation.intent_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action receipt lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
    {
        if receipt_matches(&receipt, CUSTOS_ACTION_REC_03, &target_hash, "") {
            let mut receipt = receipt;
            receipt.replayed = true;
            return Ok(receipt);
        }
        return Err(replayed_conflict());
    }
    store
        .set_custos_daemon_containment(
            "custos.action:REC-03 daemon safe mode",
            Some(&params.attestation.intent_id),
            &action_time(now_unix),
        )
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("daemon safe-mode write failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?;
    let request = CustosDaemonActionRequest {
        action_id: CUSTOS_ACTION_REC_03.to_string(),
        intent_id: params.attestation.intent_id.clone(),
        intent_hash: params.attestation.intent_hash.clone(),
        target_hash,
        status: ACTION_STATUS_APPLIED.to_string(),
        postcondition: DAEMON_POSTCONDITION_SAFE_MODE.to_string(),
        now_unix,
    };
    let store = engine.store().clone();
    let outcome = tokio::task::spawn_blocking(move || store.record_custos_daemon_action(&request))
        .await
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action recording task failed: {error}"),
                false,
                "inspect the daemon log and retry after the task runtime is healthy",
            )
        })?
        .map_err(map_store_error)?;
    let mut receipt = outcome.receipt;
    receipt.replayed = outcome.replayed;
    Ok(receipt)
}

async fn apply_daemon_stop_sessions(
    engine: &Engine,
    agent: &AgentService,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    verify_request(engine.custos_guard(), &params, now_unix)?;
    let CustosActionTarget::Daemon(target) = &params.target else {
        return Err(target_mismatch("REC-04 requires a daemon target"));
    };
    let target_hash = target
        .target_hash_for_action(CUSTOS_ACTION_REC_04)
        .map_err(|error| invalid(format!("target commitment failed: {error}")))?;
    let store = engine.store().clone();
    if let Some(receipt) = store
        .custos_action_receipt(&params.attestation.intent_id)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action receipt lookup failed: {error:#}"),
                false,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
    {
        if receipt_matches(&receipt, CUSTOS_ACTION_REC_04, &target_hash, "")
            && receipt.is_requested()
            && receipt.postcondition.as_deref()
                == Some(DAEMON_POSTCONDITION_SESSIONS_STOP_REQUESTED)
        {
            let mut receipt = receipt;
            receipt.replayed = true;
            return Ok(receipt);
        }
        return Err(replayed_conflict());
    }
    let sessions = store
        .list_sessions(None)
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("session list failed: {error:#}"),
                true,
                "inspect the daemon log and retry after the store is healthy",
            )
        })?
        .into_iter()
        .filter(|session| {
            matches!(
                session.status.as_str(),
                "running" | "paused" | "waiting_input"
            )
        })
        .collect::<Vec<_>>();
    let mut requested = 0usize;
    let mut failed = 0usize;
    for session in &sessions {
        let preempted = agent
            .preempt(&session.id, Some("CUSTOS REC-04 stop all sessions"))
            .await
            .map(|result| result.preempted)
            .unwrap_or(false);
        if preempted {
            requested = requested.saturating_add(1);
            continue;
        }
        match agent.cancel_session_run(&session.id, None).await {
            Ok(result) if result.cancelled => requested = requested.saturating_add(1),
            _ => failed = failed.saturating_add(1),
        }
    }
    let status = if !sessions.is_empty() && requested == 0 {
        ACTION_STATUS_POSTCONDITION_FAILED
    } else {
        ACTION_STATUS_REQUESTED
    };
    let postcondition = if status == ACTION_STATUS_REQUESTED {
        DAEMON_POSTCONDITION_SESSIONS_STOP_REQUESTED
    } else {
        "sessions_stop_unavailable"
    };
    let request = CustosDaemonActionRequest {
        action_id: CUSTOS_ACTION_REC_04.to_string(),
        intent_id: params.attestation.intent_id.clone(),
        intent_hash: params.attestation.intent_hash.clone(),
        target_hash,
        status: status.to_string(),
        postcondition: postcondition.to_string(),
        now_unix,
    };
    let store = engine.store().clone();
    let outcome = tokio::task::spawn_blocking(move || store.record_custos_daemon_action(&request))
        .await
        .map_err(|error| {
            CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action recording task failed: {error}"),
                false,
                "inspect the daemon log and retry after the task runtime is healthy",
            )
        })?
        .map_err(map_store_error)?;
    if status == ACTION_STATUS_POSTCONDITION_FAILED {
        return Err(CustosActionError::new(
            CUSTOS_POSTCONDITION_FAILED,
            format!(
                "no local session accepted a stop request ({} failed)",
                failed
            ),
            true,
            "inspect session.runs and use CTN-01/CTN-02 for one session",
        ));
    }
    let mut receipt = outcome.receipt;
    receipt.replayed = outcome.replayed;
    Ok(receipt)
}

async fn reserve_daemon_action(
    engine: &Engine,
    params: &CustosActionApplyParams,
    now_unix: i64,
) -> Result<Option<CustosActionReceipt>, CustosActionError> {
    let guard = engine.custos_guard().clone();
    verify_request(&guard, params, now_unix)?;
    let store = engine.store().clone();
    let intent_id = params.attestation.intent_id.clone();
    let action_id = params.attestation.action_id.clone();
    let target_hash = params.attestation.target_hash.clone();
    let intent_hash = params.attestation.intent_hash.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        store.reserve_custos_action_intent(
            &intent_id,
            &action_id,
            &target_hash,
            &intent_hash,
            now_unix,
        )
    })
    .await
    .map_err(|error| {
        CustosActionError::new(
            CUSTOS_ACTION_UNAVAILABLE,
            format!("action reservation task failed: {error}"),
            false,
            "inspect the daemon log and retry after the task runtime is healthy",
        )
    })?;
    match outcome {
        Ok(None) => Ok(None),
        Ok(Some(receipt)) => {
            if receipt.status == ACTION_STATUS_POSTCONDITION_FAILED {
                return Err(CustosActionError::new(
                    CUSTOS_ACTION_REPLAYED,
                    "the recorded action failed its postcondition; a failed receipt is not replayed as success",
                    false,
                    "inspect root audit evidence and the target; request a fresh intent only after review",
                ));
            }
            let mut receipt = receipt;
            receipt.replayed = true;
            Ok(Some(receipt))
        }
        Err(CustosActionStoreError::Internal(error))
            if error.to_string().contains("already in progress") =>
        {
            Err(CustosActionError::new(
                "CUSTOS_ACTION_IN_PROGRESS",
                "an identical CUSTOS action intent is already executing",
                true,
                "wait for the in-progress action to finish; do not resend it concurrently",
            ))
        }
        Err(error) => Err(map_store_error(error)),
    }
}

impl Engine {
    /// Daemon-side `custos.action.apply` for the L2a lease action. Run on a
    /// blocking worker because the SQLite transaction and file reads are
    /// synchronous.
    pub async fn custos_action_apply(
        &self,
        params: CustosActionApplyParams,
    ) -> anyhow::Result<CustosActionReceipt> {
        let now = unix_now();
        if let Some(receipt) = reserve_daemon_action(self, &params, now).await? {
            return Ok(receipt);
        }
        let store = self.store.clone();
        let guard = (*self.custos_guard).clone();
        tokio::task::spawn_blocking(move || apply(&store, &guard, params, now))
            .await
            .map_err(|error| anyhow::anyhow!("CUSTOS action task failed: {error}"))?
            .map_err(anyhow::Error::from)
    }

    /// Daemon-side `custos.action.apply` router for the closed action catalog.
    /// RPR-01 keeps the existing scoped lease path; CTN-01/CTN-02 delegate to
    /// the existing cooperative operator pause/preempt paths.
    pub async fn custos_action_apply_with_agent(
        &self,
        agent: &AgentService,
        params: CustosActionApplyParams,
    ) -> anyhow::Result<CustosActionReceipt> {
        let now = unix_now();
        if let Some(receipt) = reserve_daemon_action(self, &params, now).await? {
            return Ok(receipt);
        }
        match params.attestation.action_id.as_str() {
            CUSTOS_ACTION_RPR_01 => {
                let store = self.store.clone();
                let guard = (*self.custos_guard).clone();
                tokio::task::spawn_blocking(move || apply(&store, &guard, params, now))
                    .await
                    .map_err(|error| anyhow::anyhow!("CUSTOS action task failed: {error}"))?
                    .map_err(anyhow::Error::from)
            }
            CUSTOS_ACTION_RPR_02 => {
                let store = self.store.clone();
                let guard = (*self.custos_guard).clone();
                tokio::task::spawn_blocking(move || apply_task_claim(&store, &guard, params, now))
                    .await
                    .map_err(|error| anyhow::anyhow!("CUSTOS action task failed: {error}"))?
                    .map_err(anyhow::Error::from)
            }
            CUSTOS_ACTION_RPR_03 => apply_run_reattach(self, agent, params, now)
                .await
                .map_err(anyhow::Error::from),
            CUSTOS_ACTION_RPR_05 => apply_task_retry(self, params, now)
                .await
                .map_err(anyhow::Error::from),
            CUSTOS_ACTION_RPR_04 => apply_projection_repair(self, params, now)
                .await
                .map_err(anyhow::Error::from),
            CUSTOS_ACTION_RPR_06 => apply_scratch_cleanup(self, params, now)
                .await
                .map_err(anyhow::Error::from),
            CUSTOS_ACTION_RPR_07 => apply_process_restart(self, params, now)
                .await
                .map_err(anyhow::Error::from),
            CUSTOS_ACTION_CTN_01 | CUSTOS_ACTION_CTN_02 => {
                apply_session_action(self, agent, params, now)
                    .await
                    .map_err(anyhow::Error::from)
            }
            CUSTOS_ACTION_CTN_03 => apply_process_stop(self, params, now)
                .await
                .map_err(anyhow::Error::from),
            CUSTOS_ACTION_CTN_04 => apply_worktree_quarantine(self, params, now)
                .await
                .map_err(anyhow::Error::from),
            CUSTOS_ACTION_CTN_05 => apply_merge_entry_quarantine(self, params, now)
                .await
                .map_err(anyhow::Error::from),
            CUSTOS_ACTION_CTN_06 => apply_project_dispatch_freeze(self, params, now)
                .await
                .map_err(anyhow::Error::from),
            CUSTOS_ACTION_REC_04 => apply_daemon_stop_sessions(self, agent, params, now)
                .await
                .map_err(anyhow::Error::from),
            CUSTOS_ACTION_REC_03 => match &params.target {
                CustosActionTarget::Daemon(_) => apply_daemon_safe_mode(self, params, now)
                    .await
                    .map_err(anyhow::Error::from),
                CustosActionTarget::ProjectDispatch(_) => {
                    apply_project_safe_mode(self, params, now)
                        .await
                        .map_err(anyhow::Error::from)
                }
                _ => Err(
                    target_mismatch("REC-03 requires a project_dispatch or daemon target").into(),
                ),
            },
            CUSTOS_ACTION_CTN_07 => apply_gui_lease_release(self, params, now)
                .await
                .map_err(anyhow::Error::from),
            other => Err(CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action {other:?} is not available"),
                false,
                "use RPR-01–RPR-07, CTN-01–CTN-07, REC-03, or REC-04 from the root executor",
            )
            .into()),
        }
    }
}

/// Test/diagnostic helper: verify only the attestation shape and signature.
#[doc(hidden)]
pub fn verify_only(
    guard: &CustosGuard,
    target: &CustosActionTarget,
    attestation: &CustosActionAttestation,
    now_unix: i64,
) -> Result<(), CustosActionError> {
    validate_attestation_shape(attestation, now_unix)?;
    verify_attestation(guard, target, attestation, None, now_unix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::OffsetDateTime;
    use vp_protocol::types::{PlanDepartment, PlanTask, TeamPlan};

    fn plan() -> TeamPlan {
        TeamPlan {
            goal: "custos L2b replay".into(),
            departments: vec![PlanDepartment {
                name: "impl".into(),
                manager_title: "Implementation".into(),
                profile: "coding".into(),
                objective: "implement".into(),
                token_budget: None,
                cost_budget_usd: None,
            }],
            tasks: vec![PlanTask {
                id: "T1".into(),
                department: "impl".into(),
                title: "T1".into(),
                kind: "coding".into(),
                priority: 0,
                profile: None,
                deps: vec![],
                write_scope: vec!["src/**".into()],
                acceptance: vec!["done".into()],
                token_budget: None,
                cost_budget_usd: None,
                parent_task_id: None,
                fanout_key: None,
                fanout_join_for: None,
            }],
        }
    }

    #[tokio::test]
    async fn rpr_02_release_replays_as_a_pending_task_queue() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = vp_store::Store::open(temp.path()).unwrap();
        let project = store
            .add_project(temp.path().to_str().unwrap(), Some("custos l2b"))
            .unwrap();
        let session = store.create_session(&project.id, "custos l2b").unwrap();
        let plan = plan();
        let event = store
            .append_event(
                &session.id,
                "team_plan.submitted",
                serde_json::to_value(&plan).unwrap(),
            )
            .unwrap();
        store
            .sync_plan_tasks(&session.id, &project.id, event.seq, &plan)
            .unwrap();
        let claimed = store
            .claim_plan_tasks(&session.id, event.seq, &["T1".into()])
            .unwrap();
        assert_eq!(claimed[0].status, "running");

        let target = vp_protocol::custos::PlanTaskClaimTarget {
            session_id: session.id.clone(),
            plan_seq: event.seq,
            task_id: "T1".into(),
            status: claimed[0].status.clone(),
            attempts: claimed[0].attempts,
            started_at: claimed[0].started_at.clone(),
        };
        let request = CustosTaskClaimReleaseRequest {
            target_hash: target.target_hash().unwrap(),
            target,
            intent_id: "11".repeat(16),
            intent_hash: "22".repeat(32),
            now_unix: OffsetDateTime::now_utc().unix_timestamp()
                + vp_protocol::custos::STALE_TASK_CLAIM_SECS
                + 1,
        };
        let outcome = store
            .release_stale_plan_task_for_custos_action(&request)
            .unwrap();
        let CustosTaskClaimReleaseOutcome::Applied { task, .. } = outcome else {
            panic!("expected applied");
        };
        assert_eq!(task.status, "pending");
        assert_eq!(task.attempts, claimed[0].attempts);

        let engine = Engine::new(store);
        let report = engine.replay_session(&session.id).await.unwrap();
        assert!(
            report.task_queue_matches,
            "task queue drift after RPR-02: {:?}",
            report.mismatches
        );
    }

    #[test]
    fn key_history_accepts_only_active_or_in_grace_roles() {
        use ring::signature::{Ed25519KeyPair, KeyPair as _};
        use vp_protocol::custos::{
            CustosIntentRole, CustosKeyHistory, CustosKeyRecord, CustosKeyStatus,
            KEY_HISTORY_RELATIVE, KEY_HISTORY_SCHEMA, key_history_message,
        };

        let temp = tempfile::TempDir::new().unwrap();
        let public = temp.path().join("public");
        let keys = public.join("keys");
        fs::create_dir_all(&keys).unwrap();
        let install = Ed25519KeyPair::from_seed_unchecked(&[7u8; 32]).unwrap();
        let install_public: [u8; 32] = install.public_key().as_ref().try_into().unwrap();
        fs::write(keys.join("install.pub"), install_public).unwrap();
        let old = Ed25519KeyPair::from_seed_unchecked(&[21u8; 32]).unwrap();
        let new = Ed25519KeyPair::from_seed_unchecked(&[22u8; 32]).unwrap();
        let old_public: [u8; 32] = old.public_key().as_ref().try_into().unwrap();
        let new_public: [u8; 32] = new.public_key().as_ref().try_into().unwrap();
        let now = 1_800_000_000i64;
        let record =
            |key: &[u8; 32], status: CustosKeyStatus, until: Option<i64>| CustosKeyRecord {
                key_id: action_install_key_id(key),
                public_key: BASE64.encode(key),
                status,
                not_after_unix: until,
            };
        let mut role_keys = std::collections::BTreeMap::new();
        role_keys.insert(
            "core".to_string(),
            vec![
                record(&old_public, CustosKeyStatus::Retired, Some(now + 60)),
                record(&new_public, CustosKeyStatus::Active, None),
            ],
        );
        for (role, key) in [
            ("warden", &[23u8; 32]),
            ("anchor", &[24u8; 32]),
            ("sentinel", &[25u8; 32]),
        ] {
            role_keys.insert(
                role.to_string(),
                vec![record(key, CustosKeyStatus::Active, None)],
            );
        }
        let mut history = CustosKeyHistory {
            schema: KEY_HISTORY_SCHEMA.into(),
            install_id: "install-test".into(),
            generation: 1,
            updated_at_unix: now,
            install_keys: vec![record(&install_public, CustosKeyStatus::Active, None)],
            role_keys,
            key_id: action_install_key_id(&install_public),
            signature: None,
        };
        let message = key_history_message(&history).unwrap();
        history.signature = Some(BASE64.encode(install.sign(&message).as_ref()));
        let path = keys.join(KEY_HISTORY_RELATIVE);
        fs::write(&path, serde_json::to_vec(&history).unwrap()).unwrap();
        let guard = CustosGuard::at(public.join("advanced.json"), false);
        assert_eq!(
            role_public_key(
                &guard,
                CustosIntentRole::Core,
                &action_install_key_id(&old_public),
                "install-test",
                now,
            )
            .unwrap(),
            old_public
        );
        assert!(
            role_public_key(
                &guard,
                CustosIntentRole::Core,
                &action_install_key_id(&old_public),
                "install-test",
                now + 61,
            )
            .is_err()
        );

        history.role_keys.get_mut("core").unwrap()[0].status = CustosKeyStatus::Revoked;
        history.role_keys.get_mut("core").unwrap()[0].not_after_unix = None;
        let message = key_history_message(&history).unwrap();
        history.signature = Some(BASE64.encode(install.sign(&message).as_ref()));
        fs::write(&path, serde_json::to_vec(&history).unwrap()).unwrap();
        assert!(
            role_public_key(
                &guard,
                CustosIntentRole::Core,
                &action_install_key_id(&old_public),
                "install-test",
                now,
            )
            .is_err()
        );
        assert_eq!(
            role_public_key(
                &guard,
                CustosIntentRole::Core,
                &action_install_key_id(&new_public),
                "install-test",
                now,
            )
            .unwrap(),
            new_public
        );

        let marker = vp_protocol::custos::CustosAdvancedMarker {
            schema: vp_protocol::custos::ADVANCED_MARKER_SCHEMA.into(),
            install_id: "install-test".into(),
            build_hash: "build".into(),
            charter_hash: "charter".into(),
            root_key_id: action_install_key_id(&install_public),
            created_at: "2026-12-05T00:00:00Z".into(),
            tier: Some("advanced".into()),
            epoch: Some(1),
            installed_at_unix: Some(now),
            key_history_generation: 2,
            signature: None,
        };
        assert!(verify_history_generation(&guard, &marker).is_err());
        let mut current = marker.clone();
        current.key_history_generation = 1;
        assert!(verify_history_generation(&guard, &current).is_ok());
        current.key_history_generation = 0;
        assert!(
            verify_history_generation(&guard, &current).is_err(),
            "history initialized means a zero marker generation is a rollback/tamper"
        );

        history.signature = Some(BASE64.encode([0u8; 64]));
        fs::write(&path, serde_json::to_vec(&history).unwrap()).unwrap();
        assert!(
            role_public_key(
                &guard,
                CustosIntentRole::Core,
                &action_install_key_id(&new_public),
                "install-test",
                now,
            )
            .is_err()
        );
    }

    #[test]
    fn attestation_epoch_is_exact_for_current_and_bounded_for_historical_keys() {
        assert!(validate_attestation_epoch(Some(7), 7, true).is_ok());
        assert!(validate_attestation_epoch(Some(8), 7, true).is_err());
        assert!(validate_attestation_epoch(None, 7, true).is_err());
        assert!(validate_attestation_epoch(Some(8), 7, false).is_ok());
        assert!(validate_attestation_epoch(Some(8), 8, false).is_ok());
        assert!(validate_attestation_epoch(Some(8), 9, false).is_err());
        assert!(validate_attestation_epoch(None, 7, false).is_err());
    }

    #[test]
    fn attestation_public_key_resolves_active_and_in_grace_history_entries() {
        use ring::signature::{Ed25519KeyPair, KeyPair as _};
        use vp_protocol::custos::{
            CustosKeyHistory, CustosKeyRecord, CustosKeyStatus, KEY_HISTORY_RELATIVE,
            KEY_HISTORY_SCHEMA, key_history_message,
        };

        let temp = tempfile::TempDir::new().unwrap();
        let public = temp.path().join("public");
        let keys = public.join("keys");
        fs::create_dir_all(&keys).unwrap();
        let current = Ed25519KeyPair::from_seed_unchecked(&[31u8; 32]).unwrap();
        let current_public: [u8; 32] = current.public_key().as_ref().try_into().unwrap();
        let old = [32u8; 32];
        let revoked = [33u8; 32];
        fs::write(keys.join("install.pub"), current_public).unwrap();
        let now = 1_800_000_000i64;
        let record = |key: &[u8; 32], status, until| CustosKeyRecord {
            key_id: action_install_key_id(key),
            public_key: BASE64.encode(key),
            status,
            not_after_unix: until,
        };
        let mut role_keys = std::collections::BTreeMap::new();
        for (role, key) in [
            ("core", &[41u8; 32]),
            ("warden", &[42u8; 32]),
            ("anchor", &[43u8; 32]),
            ("sentinel", &[44u8; 32]),
        ] {
            role_keys.insert(
                role.to_string(),
                vec![record(key, CustosKeyStatus::Active, None)],
            );
        }
        let mut history = CustosKeyHistory {
            schema: KEY_HISTORY_SCHEMA.into(),
            install_id: "install-test".into(),
            generation: 2,
            updated_at_unix: now,
            install_keys: vec![
                record(&current_public, CustosKeyStatus::Active, None::<i64>),
                record(&old, CustosKeyStatus::Retired, Some(now + 60)),
                record(&revoked, CustosKeyStatus::Revoked, None),
            ],
            role_keys,
            key_id: action_install_key_id(&current_public),
            signature: None,
        };
        let message = key_history_message(&history).unwrap();
        history.signature = Some(BASE64.encode(current.sign(&message).as_ref()));
        let path = keys.join(KEY_HISTORY_RELATIVE);
        fs::write(&path, serde_json::to_vec(&history).unwrap()).unwrap();
        let guard = CustosGuard::at(public.join("advanced.json"), false);

        assert_eq!(
            attestation_public_key(
                &guard,
                &action_install_key_id(&current_public),
                "install-test",
                now,
            )
            .unwrap(),
            current_public
        );
        assert_eq!(
            attestation_public_key(&guard, &action_install_key_id(&old), "install-test", now)
                .unwrap(),
            old
        );
        assert!(
            attestation_public_key(
                &guard,
                &action_install_key_id(&old),
                "install-test",
                now + 61,
            )
            .is_err()
        );
        assert!(
            attestation_public_key(
                &guard,
                &action_install_key_id(&revoked),
                "install-test",
                now,
            )
            .is_err()
        );
        history.install_id = "other-install".into();
        let message = key_history_message(&history).unwrap();
        history.signature = Some(BASE64.encode(current.sign(&message).as_ref()));
        fs::write(&path, serde_json::to_vec(&history).unwrap()).unwrap();
        assert!(
            attestation_public_key(&guard, &action_install_key_id(&old), "install-test", now)
                .is_err()
        );
        assert_eq!(
            attestation_public_key(
                &guard,
                &action_install_key_id(&current_public),
                "install-test",
                now,
            )
            .unwrap(),
            current_public
        );
    }
}
