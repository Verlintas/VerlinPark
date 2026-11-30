//! Scoped CUSTOS daemon action bridge (L2a/L2b/L3a).
//!
//! The daemon accepts exactly one method, `custos.action.apply`, and a closed
//! action catalog:
//!
//! - `RPR-01`: reclaim one expired runtime lease (L2a);
//! - `RPR-02`: release one exact stale plan-task claim (L2b);
//! - `RPR-04`: replay/repair covered projections of one quiescent session (L2b);
//! - `CTN-01`: cooperatively pause one live session (L3a);
//! - `CTN-02`: cooperatively preempt one live session (L3a).
//!
//! The root executor verifies the 2-of-3 intent and signs a short-lived
//! install-key attestation. The daemon verifies that attestation against
//! `public/keys/install.pub` and compares the Advanced marker's install id,
//! epoch, and root key id.
//!
//! Explicit limitations:
//!
//! - the daemon does **not** independently verify the 2-of-3 quorum; the root
//!   executor enforces quorum and the daemon trusts the install key as the root
//!   action authority;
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

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::{Value, json};

use vp_protocol::custos::{
    ACTION_ATTESTATION_SCHEMA, ACTION_STATUS_APPLIED, ACTION_STATUS_POSTCONDITION_FAILED,
    ACTION_STATUS_REQUESTED, CUSTOS_ACTION_CTN_01, CUSTOS_ACTION_CTN_02, CUSTOS_ACTION_EXPIRED,
    CUSTOS_ACTION_REPLAYED, CUSTOS_ACTION_RPR_01, CUSTOS_ACTION_RPR_02, CUSTOS_ACTION_RPR_04,
    CUSTOS_ACTION_UNAVAILABLE, CUSTOS_ATTESTATION_INVALID, CUSTOS_POSTCONDITION_FAILED,
    CUSTOS_PROJECTION_REPAIR_INCOMPLETE, CUSTOS_PROJECTION_REPAIR_UNAVAILABLE,
    CUSTOS_SESSION_ACTION_UNAVAILABLE, CUSTOS_SESSION_IMPORTED, CUSTOS_SESSION_NOT_RUNNING,
    CUSTOS_SESSION_STATUS_MISMATCH, CUSTOS_TARGET_LIVE, CUSTOS_TARGET_MISMATCH,
    CUSTOS_TARGET_MISSING, CUSTOS_TASK_CLAIM_LIVE, CUSTOS_TASK_CLAIM_MISSING,
    CUSTOS_TASK_CLAIM_NOT_STALE, CustosActionApplyParams, CustosActionAttestation,
    CustosActionReceipt, CustosActionTarget, MAX_ACTION_ATTESTATION_TTL_SECS,
    MAX_ACTION_CLOCK_SKEW_SECS, PROJECTION_POSTCONDITION_CONSISTENT,
    PROJECTION_POSTCONDITION_REPAIRED, SESSION_POSTCONDITION_PAUSE_REQUESTED,
    SESSION_POSTCONDITION_PREEMPT_REQUESTED, SESSION_POSTCONDITION_PREEMPTED, SessionTarget,
    action_install_key_id,
};
use vp_protocol::types::Session;
use vp_store::store::{
    CustosActionReclaimOutcome, CustosActionReclaimRequest, CustosActionStoreError,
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
            | CUSTOS_ACTION_RPR_04
            | CUSTOS_ACTION_CTN_01
            | CUSTOS_ACTION_CTN_02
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

fn verify_attestation(
    guard: &CustosGuard,
    target: &CustosActionTarget,
    attestation: &CustosActionAttestation,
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
    if marker.epoch != Some(attestation.epoch) {
        return Err(invalid("attestation epoch does not match the marker"));
    }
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
    let key = read_install_public_key(guard)?;
    let key_id = action_install_key_id(&key);
    if marker.root_key_id != key_id {
        return Err(invalid(
            "marker root key id does not match the published install key",
        ));
    }
    if attestation.key_id != key_id {
        return Err(invalid(
            "attestation key id does not match the published install key",
        ));
    }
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
    verify_attestation(guard, &params.target, &params.attestation)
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

impl Engine {
    /// Daemon-side `custos.action.apply` for the L2a lease action. Run on a
    /// blocking worker because the SQLite transaction and file reads are
    /// synchronous.
    pub async fn custos_action_apply(
        &self,
        params: CustosActionApplyParams,
    ) -> anyhow::Result<CustosActionReceipt> {
        let store = self.store.clone();
        let guard = (*self.custos_guard).clone();
        tokio::task::spawn_blocking(move || apply(&store, &guard, params, unix_now()))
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
        match params.attestation.action_id.as_str() {
            CUSTOS_ACTION_RPR_01 => self.custos_action_apply(params).await,
            CUSTOS_ACTION_RPR_02 => {
                let store = self.store.clone();
                let guard = (*self.custos_guard).clone();
                tokio::task::spawn_blocking(move || {
                    apply_task_claim(&store, &guard, params, unix_now())
                })
                .await
                .map_err(|error| anyhow::anyhow!("CUSTOS action task failed: {error}"))?
                .map_err(anyhow::Error::from)
            }
            CUSTOS_ACTION_RPR_04 => apply_projection_repair(self, params, unix_now())
                .await
                .map_err(anyhow::Error::from),
            CUSTOS_ACTION_CTN_01 | CUSTOS_ACTION_CTN_02 => {
                apply_session_action(self, agent, params, unix_now())
                    .await
                    .map_err(anyhow::Error::from)
            }
            other => Err(CustosActionError::new(
                CUSTOS_ACTION_UNAVAILABLE,
                format!("action {other:?} is not available"),
                false,
                "use RPR-01, RPR-02, RPR-04, CTN-01, or CTN-02 from the root executor",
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
    verify_attestation(guard, target, attestation)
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
}
