//! Scoped CUSTOS daemon action bridge (L2a).
//!
//! The daemon accepts exactly one method, `custos.action.apply`, and one action,
//! `RPR-01`: reclaim one expired runtime lease. The root executor verifies the
//! 2-of-3 intent and signs a short-lived install-key attestation. The daemon
//! verifies that attestation against `public/keys/install.pub` and compares the
//! Advanced marker's install id, epoch, and root key id.
//!
//! Explicit limitation: the daemon does **not** independently verify the 2-of-3
//! quorum. The root executor enforces quorum; the daemon trusts the install key
//! as the root action authority. This module also does not approve approvals,
//! widen sandbox/write scope, or touch any lease other than the exact target.

use std::fs;
use std::os::unix::fs::MetadataExt as _;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::{Value, json};

use vp_protocol::custos::{
    ACTION_ATTESTATION_SCHEMA, ACTION_STATUS_APPLIED, CUSTOS_ACTION_EXPIRED,
    CUSTOS_ACTION_REPLAYED, CUSTOS_ACTION_RPR_01, CUSTOS_ACTION_UNAVAILABLE,
    CUSTOS_ATTESTATION_INVALID, CUSTOS_POSTCONDITION_FAILED, CUSTOS_SESSION_IMPORTED,
    CUSTOS_TARGET_LIVE, CUSTOS_TARGET_MISMATCH, CUSTOS_TARGET_MISSING, CustosActionApplyParams,
    CustosActionAttestation, CustosActionReceipt, MAX_ACTION_ATTESTATION_TTL_SECS,
    MAX_ACTION_CLOCK_SKEW_SECS, RuntimeLeaseTarget, action_install_key_id,
};
use vp_store::store::{
    CustosActionReclaimOutcome, CustosActionReclaimRequest, CustosActionStoreError,
};

use crate::Engine;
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
        "request a fresh RPR-01 intent and attestation from the root executor",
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
        format!("target runtime lease does not match: {}", reason.into()),
        false,
        "use the exact lease key, session, owner instance, and fencing generation",
    )
}

fn map_store_error(error: CustosActionStoreError) -> CustosActionError {
    match error {
        CustosActionStoreError::TargetMissing => target_missing(),
        CustosActionStoreError::TargetLive { reason } => target_live(reason),
        CustosActionStoreError::TargetMismatch { reason } => target_mismatch(reason),
        CustosActionStoreError::Replayed => CustosActionError::new(
            CUSTOS_ACTION_REPLAYED,
            "the intent id was already used for a different action target",
            false,
            "use a new intent id for a different target",
        ),
        CustosActionStoreError::SessionImported => CustosActionError::new(
            CUSTOS_SESSION_IMPORTED,
            "imported sessions are read-only archives",
            false,
            "rehydrate or create a live session before reclaiming its lease",
        ),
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
    if attestation.action_id != CUSTOS_ACTION_RPR_01 {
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
    target: &RuntimeLeaseTarget,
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
    let target_hash = target
        .target_hash_for_action(CUSTOS_ACTION_RPR_01)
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

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Verify and apply one RPR-01 action. Pure of any provider/model call.
pub fn apply(
    store: &vp_store::Store,
    guard: &CustosGuard,
    params: CustosActionApplyParams,
    now_unix: i64,
) -> Result<CustosActionReceipt, CustosActionError> {
    params.target.validate().map_err(target_mismatch)?;
    validate_attestation_shape(&params.attestation, now_unix)?;
    verify_attestation(guard, &params.target, &params.attestation)?;

    let request = CustosActionReclaimRequest {
        target: params.target.clone(),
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
            .finalize_custos_reclaim_postcondition(&receipt.intent_id, &params.target, now_unix)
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

impl Engine {
    /// Daemon-side `custos.action.apply`. Run on a blocking worker because the
    /// SQLite transaction and file reads are synchronous.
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
}

/// Test/diagnostic helper: verify only the attestation shape and signature.
#[doc(hidden)]
pub fn verify_only(
    guard: &CustosGuard,
    target: &RuntimeLeaseTarget,
    attestation: &CustosActionAttestation,
    now_unix: i64,
) -> Result<(), CustosActionError> {
    validate_attestation_shape(attestation, now_unix)?;
    verify_attestation(guard, target, attestation)
}
