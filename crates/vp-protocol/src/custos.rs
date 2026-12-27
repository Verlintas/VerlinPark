//! Shared CUSTOS product-mode and gate types.
//!
//! Observer is the default read-only surface. Advanced is a local root-owned
//! guardian (ADR-0247). The gate types are pure data and do not grant
//! authority. The only IO here is the read-only Advanced marker reader, which
//! refuses anything that is not a regular, root-owned, non-group/other-writable
//! file. A valid marker selects a product tier; it never approves approvals,
//! widens sandbox/write scope, bypasses Verifier/Integrator/budget/capacity, or
//! enables an Advanced action.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CustosTier {
    #[default]
    Observer,
    Advanced,
}

impl CustosTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Observer => "observer",
            Self::Advanced => "advanced",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustosGateReason {
    Unattended,
    SchedulerAutoDispatch,
    LargePlan,
    HighValueProject,
}

impl CustosGateReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unattended => "unattended",
            Self::SchedulerAutoDispatch => "scheduler_auto_dispatch",
            Self::LargePlan => "large_plan",
            Self::HighValueProject => "high_value_project",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustosGateDecision {
    Allow,
    RequireObserverAcknowledgement,
    RequireAdvanced,
    /// A hard containment block that no tier/acknowledgement can bypass.
    Deny,
}

impl CustosGateDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::RequireObserverAcknowledgement => "require_observer_acknowledgement",
            Self::RequireAdvanced => "require_advanced",
            Self::Deny => "deny",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustosGate {
    pub decision: CustosGateDecision,
    pub tier: CustosTier,
    pub reason: CustosGateReason,
    pub message: String,
}

impl CustosGate {
    pub fn allowed(&self) -> bool {
        self.decision == CustosGateDecision::Allow
    }
}

/// Evaluate one risk reason. High-value projects always require Advanced;
/// Observer can be acknowledged for unattended/scheduler/large-plan work.
///
/// This is the single decision matrix. Callers decide whether a reason applies
/// to the current action; [`crate::custos::gate_applies`] and the `vp-core`
/// guard apply the per-project/default thresholds without forking the matrix.
pub fn evaluate(
    tier: CustosTier,
    policy: &ProjectCustosPolicy,
    reason: CustosGateReason,
) -> CustosGate {
    if tier == CustosTier::Advanced {
        return CustosGate {
            decision: CustosGateDecision::Allow,
            tier,
            reason,
            message: "CUSTOS Advanced is installed; the local guardian is active.".to_string(),
        };
    }
    if reason == CustosGateReason::HighValueProject {
        return CustosGate {
            decision: CustosGateDecision::RequireAdvanced,
            tier,
            reason,
            message: "High-value projects require CUSTOS Advanced; Observer cannot contain a runaway process or restore corrupted state.".to_string(),
        };
    }
    if policy.observer_unattended_ack {
        return CustosGate {
            decision: CustosGateDecision::Allow,
            tier,
            reason,
            message: "CUSTOS Observer acknowledged for this project; only observation, diagnostics, and notifications are active.".to_string(),
        };
    }
    CustosGate {
        decision: CustosGateDecision::RequireObserverAcknowledgement,
        tier,
        reason,
        message: format!(
            "This {} action is eligible for CUSTOS Advanced. Install Advanced or explicitly acknowledge that Observer cannot stop a runaway process or recover state.",
            reason.as_str()
        ),
    }
}

/// Convenience for a plan with `task_count` tasks: a plan above the project
/// threshold is gated as `LargePlan`; otherwise it is allowed without a gate.
pub fn evaluate_plan(
    tier: CustosTier,
    policy: &ProjectCustosPolicy,
    task_count: usize,
) -> Option<CustosGate> {
    policy
        .is_large_plan(task_count)
        .then(|| evaluate(tier, policy, CustosGateReason::LargePlan))
}

/// Whether a reason applies to this project/action. `HighValueProject` only
/// applies when the operator marked the project high-value; `LargePlan` only
/// above the configured threshold. Every other reason always applies.
pub fn gate_applies(
    policy: &ProjectCustosPolicy,
    reason: CustosGateReason,
    task_count: usize,
) -> bool {
    match reason {
        CustosGateReason::HighValueProject => policy.high_value,
        CustosGateReason::LargePlan => policy.is_large_plan(task_count),
        CustosGateReason::Unattended | CustosGateReason::SchedulerAutoDispatch => true,
    }
}

/// Evaluate one reason and report whether it applies. A non-applicable reason
/// returns an explicit `Allow` with a "does not apply" message, never a false
/// block from the shared decision matrix.
pub fn evaluate_applicable(
    tier: CustosTier,
    policy: &ProjectCustosPolicy,
    reason: CustosGateReason,
    task_count: usize,
) -> (bool, CustosGate) {
    if !gate_applies(policy, reason, task_count) {
        return (
            false,
            CustosGate {
                decision: CustosGateDecision::Allow,
                tier,
                reason,
                message: format!(
                    "CUSTOS {} gate does not apply to this project action.",
                    reason.as_str()
                ),
            },
        );
    }
    (true, evaluate(tier, policy, reason))
}

/// Stable typed gate codes. `CUSTOS_SAFE_MODE` is reserved for the future
/// Advanced safe-mode surface and is never produced by this slice.
pub const CUSTOS_ADVANCED_REQUIRED: &str = "CUSTOS_ADVANCED_REQUIRED";
pub const CUSTOS_OBSERVER_ACK_REQUIRED: &str = "CUSTOS_OBSERVER_ACK_REQUIRED";
pub const CUSTOS_SAFE_MODE: &str = "CUSTOS_SAFE_MODE";

/// Typed code for a non-allowed gate. Allowed gates have no error code.
pub fn gate_code(decision: CustosGateDecision) -> Option<&'static str> {
    match decision {
        CustosGateDecision::Allow => None,
        CustosGateDecision::RequireObserverAcknowledgement => Some(CUSTOS_OBSERVER_ACK_REQUIRED),
        CustosGateDecision::RequireAdvanced => Some(CUSTOS_ADVANCED_REQUIRED),
        CustosGateDecision::Deny => Some(CUSTOS_PROJECT_DISPATCH_FROZEN),
    }
}

fn default_large_plan_threshold() -> u32 {
    25
}

/// Per-project CUSTOS policy. Observer can be acknowledged for unattended and
/// large work; high-value projects always require Advanced. Values are
/// operator-authored and bounded; this type never widens approval, sandbox,
/// Verifier, Integrator, or budget gates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCustosPolicy {
    #[serde(default)]
    pub high_value: bool,
    #[serde(default = "default_large_plan_threshold")]
    pub large_plan_threshold: u32,
    #[serde(default)]
    pub observer_unattended_ack: bool,
    #[serde(default)]
    pub observer_ack_at: Option<String>,
}

impl Default for ProjectCustosPolicy {
    fn default() -> Self {
        Self {
            high_value: false,
            large_plan_threshold: default_large_plan_threshold(),
            observer_unattended_ack: false,
            observer_ack_at: None,
        }
    }
}

impl ProjectCustosPolicy {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=1_000).contains(&self.large_plan_threshold) {
            return Err("large_plan_threshold must be between 1 and 1000".to_string());
        }
        if self
            .observer_ack_at
            .as_deref()
            .is_some_and(|value| value.trim().is_empty())
        {
            return Err("observer_ack_at cannot be empty when present".to_string());
        }
        Ok(())
    }

    pub fn is_large_plan(&self, task_count: usize) -> bool {
        task_count > self.large_plan_threshold as usize
    }
}

/// Read-only description of the root-owned Advanced marker. The root
/// installer signs it with the install key; the daemon verifies the signature
/// against the sibling `keys/install.pub` before selecting Advanced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustosAdvancedMarker {
    pub schema: String,
    pub install_id: String,
    pub build_hash: String,
    pub charter_hash: String,
    pub root_key_id: String,
    pub created_at: String,
    #[serde(default)]
    pub tier: Option<String>,
    #[serde(default)]
    pub epoch: Option<u64>,
    #[serde(default)]
    pub installed_at_unix: Option<i64>,
    /// Signed key-history generation observed when the marker was written.
    #[serde(default)]
    pub key_history_generation: u64,
    #[serde(default)]
    pub signature: Option<String>,
}

pub const ADVANCED_MARKER_SCHEMA: &str = "verlinpark.custos_advanced/v1";
/// Domain separator for an Advanced marker signature.
pub const ADVANCED_MARKER_SIGNATURE_DOMAIN: &[u8] = b"VP-CUSTOS-ROOT-MARKER-V1\0";
/// Sibling install public key, relative to the public marker directory.
pub const INSTALL_PUBLIC_KEY_RELATIVE: &str = "keys/install.pub";

/// Canonical root-owned Advanced state directory. The daemon only reads the
/// public marker; root installation is owned by `vp-custos-root`.
pub const ADVANCED_STATE_ROOT: &str = "/Library/Application Support/VerlinParkCustos";
pub const ADVANCED_MARKER_RELATIVE: &str = "public/advanced.json";
pub const MAX_ADVANCED_MARKER_BYTES: u64 = 16 * 1024;

/// Default Advanced marker path used by the daemon and the `custos` CLI.
pub fn advanced_marker_path() -> PathBuf {
    Path::new(ADVANCED_STATE_ROOT).join(ADVANCED_MARKER_RELATIVE)
}

/// Bounded metadata verdict for the Advanced marker. Pure so tests can inject
/// owner/mode values without writing under `/Library`.
pub fn advanced_marker_metadata_valid(
    is_regular_file: bool,
    is_symlink: bool,
    len: u64,
    uid: u32,
    mode: u32,
    require_root_owner: bool,
) -> bool {
    if !is_regular_file || is_symlink || len > MAX_ADVANCED_MARKER_BYTES {
        return false;
    }
    if require_root_owner && uid != 0 {
        return false;
    }
    // Root-owned public markers are normally 0644. Refuse group/other
    // writable files even in tests: anyone who can modify the marker could
    // otherwise claim Advanced.
    mode & 0o022 == 0
}

/// Read and validate the bounded, root-owned Advanced marker. A missing,
/// symlink, non-regular, oversized, wrong-owner, group/other-writable, or
/// malformed marker is treated as absent. The parsed marker still needs
/// [`CustosAdvancedMarker::is_compatible`] before it selects the Advanced tier.
pub fn read_advanced_marker(path: &Path, require_root_owner: bool) -> Option<CustosAdvancedMarker> {
    let link_metadata = fs::symlink_metadata(path).ok()?;
    let file_type = link_metadata.file_type();
    let metadata = fs::metadata(path).ok()?;
    #[cfg(unix)]
    let (uid, mode) = {
        use std::os::unix::fs::MetadataExt;
        (metadata.uid(), metadata.mode())
    };
    #[cfg(not(unix))]
    let (uid, mode) = (0, 0o644);
    if !advanced_marker_metadata_valid(
        file_type.is_file(),
        file_type.is_symlink(),
        metadata.len(),
        uid,
        mode,
        require_root_owner,
    ) {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.len() as u64 > MAX_ADVANCED_MARKER_BYTES {
        return None;
    }
    serde_json::from_slice::<CustosAdvancedMarker>(&bytes).ok()
}

/// Detect the tier from a marker path. Only a compatible marker selects
/// Advanced; every other outcome is Observer. This checks marker shape only;
/// authority-bearing callers use [`detect_verified_tier_at`].
pub fn detect_tier_at(path: &Path, require_root_owner: bool) -> CustosTier {
    match read_advanced_marker(path, require_root_owner) {
        Some(marker) if marker.is_compatible() => CustosTier::Advanced,
        _ => CustosTier::Observer,
    }
}

/// Sibling install public key path for one marker path.
pub fn install_public_key_path(marker_path: &Path) -> Option<PathBuf> {
    Some(marker_path.parent()?.join(INSTALL_PUBLIC_KEY_RELATIVE))
}

/// Read a bounded 32-byte public key with the same owner/mode rules as the
/// marker. A missing, symlink, oversized, wrong-owner, or
/// group/other-writable key is treated as absent.
pub fn read_public_key(path: &Path, require_root_owner: bool) -> Option<[u8; 32]> {
    let link_metadata = fs::symlink_metadata(path).ok()?;
    let file_type = link_metadata.file_type();
    let metadata = fs::metadata(path).ok()?;
    #[cfg(unix)]
    let (uid, mode) = {
        use std::os::unix::fs::MetadataExt;
        (metadata.uid(), metadata.mode())
    };
    #[cfg(not(unix))]
    let (uid, mode) = (0, 0o644);
    if metadata.len() != 32
        || !advanced_marker_metadata_valid(
            file_type.is_file(),
            file_type.is_symlink(),
            metadata.len(),
            uid,
            mode,
            require_root_owner,
        )
    {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    bytes.try_into().ok()
}

/// Read the bounded 32-byte install public key.
pub fn read_install_public_key(path: &Path, require_root_owner: bool) -> Option<[u8; 32]> {
    read_public_key(path, require_root_owner)
}

/// Canonical bytes signed by the install key for an Advanced marker. The
/// signature field itself is excluded.
pub fn advanced_marker_message(
    marker: &CustosAdvancedMarker,
) -> Result<Vec<u8>, serde_json::Error> {
    let mut unsigned = marker.clone();
    unsigned.signature = None;
    let body = canonical_action_json(&unsigned)?;
    let mut message = Vec::with_capacity(ADVANCED_MARKER_SIGNATURE_DOMAIN.len() + body.len());
    message.extend_from_slice(ADVANCED_MARKER_SIGNATURE_DOMAIN);
    message.extend_from_slice(&body);
    Ok(message)
}

/// Verify the marker's compatibility, root key id, and Ed25519 signature.
/// This is a pure function so the root installer, daemon, and CLI share one
/// verification rule.
pub fn advanced_marker_signature_valid(
    marker: &CustosAdvancedMarker,
    public_key: &[u8; 32],
) -> bool {
    if !marker.is_compatible() || marker.root_key_id != action_install_key_id(public_key) {
        return false;
    }
    let Some(signature) = marker.signature.as_deref() else {
        return false;
    };
    let Ok(signature) = BASE64.decode(signature) else {
        return false;
    };
    if signature.len() != 64 {
        return false;
    }
    let Ok(message) = advanced_marker_message(marker) else {
        return false;
    };
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(&message, &signature)
        .is_ok()
}

/// Read a marker and verify it against the sibling install public key. Any
/// missing, malformed, writable, or unsigned marker/key is treated as absent.
pub fn read_verified_advanced_marker(
    path: &Path,
    require_root_owner: bool,
) -> Option<CustosAdvancedMarker> {
    let marker = read_advanced_marker(path, require_root_owner)?;
    let key_path = install_public_key_path(path)?;
    let public_key = read_install_public_key(&key_path, require_root_owner)?;
    advanced_marker_signature_valid(&marker, &public_key).then_some(marker)
}

/// Detect the authority-bearing tier from a signed marker and its sibling
/// install public key. Missing/invalid signatures are Observer.
pub fn detect_verified_tier_at(path: &Path, require_root_owner: bool) -> CustosTier {
    match read_verified_advanced_marker(path, require_root_owner) {
        Some(_) => CustosTier::Advanced,
        None => CustosTier::Observer,
    }
}

impl CustosAdvancedMarker {
    pub fn is_compatible(&self) -> bool {
        self.schema == ADVANCED_MARKER_SCHEMA
            && self
                .tier
                .as_deref()
                .is_none_or(|tier| tier.eq_ignore_ascii_case("advanced"))
            && !self.install_id.trim().is_empty()
            && !self.build_hash.trim().is_empty()
            && !self.charter_hash.trim().is_empty()
            && !self.root_key_id.trim().is_empty()
    }
}

/// One bounded row in the gate matrix reported by `project.custos.status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustosGateMatrixEntry {
    pub reason: String,
    /// Whether the reason applies to this project under its current policy.
    pub applies: bool,
    pub decision: String,
    #[serde(default)]
    pub code: Option<String>,
    pub message: String,
}

/// Build the fixed four-row gate matrix for an explicit task count. Rows whose
/// reason does not apply report `applies=false` and `decision=allow`; they are
/// never shown as false blocks.
pub fn gate_matrix_for_task_count(
    tier: CustosTier,
    policy: &ProjectCustosPolicy,
    task_count: usize,
) -> Vec<CustosGateMatrixEntry> {
    [
        CustosGateReason::Unattended,
        CustosGateReason::SchedulerAutoDispatch,
        CustosGateReason::LargePlan,
        CustosGateReason::HighValueProject,
    ]
    .into_iter()
    .map(|reason| {
        let (applies, gate) = evaluate_applicable(tier, policy, reason, task_count);
        CustosGateMatrixEntry {
            reason: reason.as_str().to_string(),
            applies,
            decision: gate.decision.as_str().to_string(),
            code: gate_code(gate.decision).map(str::to_string),
            message: gate.message,
        }
    })
    .collect()
}

/// Build the fixed four-row gate matrix. `large_plan` is sampled at
/// `threshold + 1` so the row reflects a plan that would be gated.
pub fn gate_matrix(tier: CustosTier, policy: &ProjectCustosPolicy) -> Vec<CustosGateMatrixEntry> {
    gate_matrix_for_task_count(tier, policy, policy.large_plan_threshold as usize + 1)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectCustosPolicyParams {
    pub project_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetProjectCustosPolicyParams {
    pub project_id: String,
    pub policy: ProjectCustosPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCustosPolicyResult {
    pub project_id: String,
    pub policy: ProjectCustosPolicy,
    /// `None` when no explicit policy row exists and defaults are reported.
    #[serde(default)]
    pub updated_at: Option<String>,
}

/// Read-only CUSTOS status. It contains no secret, signature body, provider
/// key, or marker content beyond bounded public labels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCustosStatusResult {
    pub project_id: String,
    pub tier: CustosTier,
    pub tier_label: String,
    pub policy: ProjectCustosPolicy,
    #[serde(default)]
    pub policy_updated_at: Option<String>,
    pub marker_path: String,
    pub marker_require_root_owner: bool,
    pub marker_present: bool,
    pub marker_valid: bool,
    #[serde(default)]
    pub marker_install_id: Option<String>,
    #[serde(default)]
    pub marker_created_at: Option<String>,
    #[serde(default)]
    pub marker_epoch: Option<u64>,
    pub gates: Vec<CustosGateMatrixEntry>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

// ---------------------------------------------------------------------------
// Scoped daemon actions (CUSTOS L2a)
// ---------------------------------------------------------------------------

/// The first scoped action: reclaim exactly one expired runtime lease.
pub const CUSTOS_ACTION_RPR_01: &str = "RPR-01";
/// Release one stale plan-task claim after its queue owner is dead and the
/// claim age has passed the fixed stale threshold. The task returns to
/// `pending`; no attempt budget or session/project cap is widened.
pub const CUSTOS_ACTION_RPR_02: &str = "RPR-02";
/// Reattach one interrupted top-level run only when the project's
/// `SessionRunPolicy.auto_resume` is enabled and the existing resume preflight
/// accepts it.
pub const CUSTOS_ACTION_RPR_03: &str = "RPR-03";
/// Replay and repair the covered projections of one quiescent session. The
/// action only runs the existing replay/repair path; it cannot rebuild an
/// active session or repair projections outside the covered set.
pub const CUSTOS_ACTION_RPR_04: &str = "RPR-04";
/// Requeue one interrupted or explicitly transient failed plan task through the
/// existing plan retry path, without resetting its attempt counter.
pub const CUSTOS_ACTION_RPR_05: &str = "RPR-05";
/// Remove one daemon-owned session scratch directory after the session is
/// quiescent and the directory has been idle beyond the fixed age threshold.
pub const CUSTOS_ACTION_RPR_06: &str = "RPR-06";
/// Restart one known supervised process only when the project's process policy
/// explicitly enables `restart_on_boot` and the exact process identity matches.
pub const CUSTOS_ACTION_RPR_07: &str = "RPR-07";
/// Cooperative session containment: request a pause at the next turn/tool
/// boundary. This never kills a process and never claims the run stopped before
/// the run loop observes the pause flag.
pub const CUSTOS_ACTION_CTN_01: &str = "CTN-01";
/// Cooperative session containment: request hard preemption. Preemption may
/// interrupt an in-flight provider stream between chunks, but it is still the
/// existing operator preemption path, not an arbitrary process kill.
pub const CUSTOS_ACTION_CTN_02: &str = "CTN-02";
/// Stop one daemon-owned supervised process group after exact identity
/// verification. This never signals an arbitrary PID.
pub const CUSTOS_ACTION_CTN_03: &str = "CTN-03";
/// Quarantine one session worktree/branch from further integration.
pub const CUSTOS_ACTION_CTN_04: &str = "CTN-04";
/// Quarantine one merge-queue entry from integration and retry.
pub const CUSTOS_ACTION_CTN_05: &str = "CTN-05";
/// Freeze all new dispatch/admission for one project until explicitly cleared.
pub const CUSTOS_ACTION_CTN_06: &str = "CTN-06";
/// Release one expired GUI lease. The action never releases a live lease.
pub const CUSTOS_ACTION_CTN_07: &str = "CTN-07";
/// Enter project safe mode: no dispatch, no merge, and only read-only tools.
pub const CUSTOS_ACTION_REC_03: &str = "REC-03";
/// Request cooperative preemption of every locally live session.
pub const CUSTOS_ACTION_REC_04: &str = "REC-04";
pub const CUSTOS_ACTION_REC_01: &str = "REC-01";
pub const CUSTOS_ACTION_REC_02: &str = "REC-02";
/// Restart one fixed CUSTOS peer service.
pub const CUSTOS_ACTION_SELF_04: &str = "SELF-04";
/// Signed install-key attestation schema.
pub const ACTION_ATTESTATION_SCHEMA: &str = "verlinpark.custos_action_attestation/v1";
/// Domain separator for action attestation signatures.
pub const ACTION_ATTESTATION_DOMAIN: &[u8] = b"VP-CUSTOS-ACTION-ATTESTATION-V1\0";
/// Domain separator for action target commitments.
pub const ACTION_TARGET_DOMAIN: &[u8] = b"VP-CUSTOS-RUNTIME-LEASE-TARGET-V1\0";
/// Domain separator for cooperative session containment commitments.
pub const ACTION_SESSION_TARGET_DOMAIN: &[u8] = b"VP-CUSTOS-SESSION-TARGET-V1\0";
/// Domain separator for stale plan-task claim commitments.
pub const ACTION_PLAN_TASK_TARGET_DOMAIN: &[u8] = b"VP-CUSTOS-PLAN-TASK-TARGET-V1\0";
/// Domain separator for supervised-process targets.
pub const ACTION_PROCESS_TARGET_DOMAIN: &[u8] = b"VP-CUSTOS-PROCESS-TARGET-V1\0";
/// Domain separator for durable session-run targets.
pub const ACTION_SESSION_RUN_TARGET_DOMAIN: &[u8] = b"VP-CUSTOS-SESSION-RUN-TARGET-V1\0";
/// Domain separator for plan-task retry targets.
pub const ACTION_PLAN_TASK_RETRY_TARGET_DOMAIN: &[u8] = b"VP-CUSTOS-PLAN-TASK-RETRY-TARGET-V1\0";
/// Domain separator for GUI lease targets.
pub const ACTION_GUI_LEASE_TARGET_DOMAIN: &[u8] = b"VP-CUSTOS-GUI-LEASE-TARGET-V1\0";
/// Domain separator for worktree quarantine targets.
pub const ACTION_WORKTREE_TARGET_DOMAIN: &[u8] = b"VP-CUSTOS-WORKTREE-TARGET-V1\0";
/// Domain separator for merge-entry quarantine targets.
pub const ACTION_MERGE_ENTRY_TARGET_DOMAIN: &[u8] = b"VP-CUSTOS-MERGE-ENTRY-TARGET-V1\0";
/// Domain separator for project dispatch-freeze targets.
pub const ACTION_PROJECT_DISPATCH_TARGET_DOMAIN: &[u8] = b"VP-CUSTOS-PROJECT-DISPATCH-TARGET-V1\0";
/// Domain separator for a daemon-scoped target.
pub const ACTION_DAEMON_TARGET_DOMAIN: &[u8] = b"VP-CUSTOS-DAEMON-TARGET-V1\0";
/// Domain separator for a fixed CUSTOS service target.
pub const ACTION_SERVICE_TARGET_DOMAIN: &[u8] = b"VP-CUSTOS-SERVICE-TARGET-V1\0";
/// Signed root-owned key history. The current install key signs the whole
/// history; retired keys remain usable only until their `not_after_unix`.
pub const KEY_HISTORY_SCHEMA: &str = "verlinpark.custos_key_history/v1";
pub const KEY_HISTORY_RELATIVE: &str = "key-history.json";
pub const KEY_HISTORY_SIGNATURE_DOMAIN: &[u8] = b"VP-CUSTOS-KEY-HISTORY-V1\0";
/// Maximum entries per key list and total role lists.
pub const MAX_KEY_HISTORY_ENTRIES: usize = 64;
pub const MAX_KEY_HISTORY_BYTES: u64 = 128 * 1024;
/// A retired key can overlap its successor for at most seven days.
pub const MAX_KEY_GRACE_SECS: u64 = 7 * 24 * 60 * 60;
/// Daemon receipt schema returned by `custos.action.apply`.
pub const ACTION_RECEIPT_SCHEMA: &str = "verlinpark.custos_action_receipt/v1";
pub const RECEIPT_BUNDLE_SCHEMA: &str = "verlinpark.custos_receipt_bundle/v1";
pub const RECEIPT_BUNDLE_SIGNATURE_DOMAIN: &[u8] = b"VP-CUSTOS-RECEIPT-BUNDLE-V1\0";
/// Maximum accepted attestation lifetime.
pub const MAX_ACTION_ATTESTATION_TTL_SECS: i64 = 300;
/// Accepted clock skew for a not-yet-valid attestation.
pub const MAX_ACTION_CLOCK_SKEW_SECS: i64 = 60;
/// Hard bound on one target JSON document supplied to the root helper.
pub const MAX_ACTION_TARGET_JSON_BYTES: usize = 8 * 1024;

/// Stable action status values stored in the daemon receipt table.
pub const ACTION_STATUS_REQUESTED: &str = "requested";
pub const ACTION_STATUS_APPLIED: &str = "applied";
pub const ACTION_STATUS_POSTCONDITION_FAILED: &str = "postcondition_failed";

/// Stable postcondition labels. `requested` is honest: the cooperative
/// boundary has not necessarily been observed yet.
pub const SESSION_POSTCONDITION_PAUSE_REQUESTED: &str = "pause_requested";
pub const SESSION_POSTCONDITION_PREEMPT_REQUESTED: &str = "preempt_requested";
pub const SESSION_POSTCONDITION_PREEMPTED: &str = "preempted";
/// The stale task claim was reset to `pending`.
pub const TASK_POSTCONDITION_PENDING: &str = "task_pending";
/// The session projections were already consistent; no repair was needed.
pub const PROJECTION_POSTCONDITION_CONSISTENT: &str = "projections_consistent";
/// The session projections were repaired and the follow-up replay is clean.
pub const PROJECTION_POSTCONDITION_REPAIRED: &str = "projections_repaired";
/// The daemon-owned session scratch directory was removed.
pub const SCRATCH_POSTCONDITION_CLEANED: &str = "scratch_cleaned";
/// The daemon-owned session scratch directory was already absent.
pub const SCRATCH_POSTCONDITION_ABSENT: &str = "scratch_absent";
/// The supervised process restart was scheduled through the bounded restart
/// path; it does not claim the process is already running again.
pub const PROCESS_POSTCONDITION_RESTART_SCHEDULED: &str = "restart_scheduled";
/// The durable run resume was accepted and started through the normal path.
pub const RUN_POSTCONDITION_RESUMED: &str = "run_resumed";
/// The plan task was returned to `pending` through the normal retry path.
pub const TASK_POSTCONDITION_RETRY_QUEUED: &str = "task_retry_queued";
/// The supervised process reached a terminal state after the bounded stop.
pub const PROCESS_POSTCONDITION_STOPPED: &str = "process_stopped";
/// The expired GUI lease row was released.
pub const GUI_POSTCONDITION_RELEASED: &str = "gui_lease_released";
/// The worktree/branch is now quarantined from integration.
pub const WORKTREE_POSTCONDITION_QUARANTINED: &str = "worktree_quarantined";
/// The merge-queue entry is now quarantined from integration/retry.
pub const MERGE_ENTRY_POSTCONDITION_QUARANTINED: &str = "merge_entry_quarantined";
/// The project now rejects new dispatch/admission until explicitly cleared.
pub const PROJECT_POSTCONDITION_DISPATCH_FROZEN: &str = "project_dispatch_frozen";
/// The project is in read-only safe mode: no dispatch, no merge, and only
/// read-only tools.
pub const PROJECT_POSTCONDITION_SAFE_MODE: &str = "project_safe_mode";
/// The whole daemon is in read-only safe mode.
pub const DAEMON_POSTCONDITION_SAFE_MODE: &str = "daemon_safe_mode";
/// Cooperative preemption was requested for all locally live sessions.
pub const DAEMON_POSTCONDITION_SESSIONS_STOP_REQUESTED: &str = "sessions_stop_requested";
/// One fixed CUSTOS peer service restart was requested.
pub const SERVICE_POSTCONDITION_RESTART_REQUESTED: &str = "service_restart_requested";
pub const DAEMON_POSTCONDITION_RESTART_REQUESTED: &str = "daemon_restart_requested";
pub const DAEMON_POSTCONDITION_RESTORE_SWAPPED: &str = "restore_swapped";
pub const PROJECT_CONTAINMENT_MODE_DISPATCH_FREEZE: &str = "dispatch_freeze";
pub const PROJECT_CONTAINMENT_MODE_SAFE_MODE: &str = "safe_mode";

fn default_project_containment_mode() -> String {
    PROJECT_CONTAINMENT_MODE_DISPATCH_FREEZE.to_string()
}

/// Containment kinds stored by the CUSTOS containment registry.
pub const CONTAINMENT_KIND_WORKTREE: &str = "worktree";
pub const CONTAINMENT_KIND_MERGE_ENTRY: &str = "merge_entry";
pub const CONTAINMENT_STATUS_ACTIVE: &str = "active";
pub const CONTAINMENT_STATUS_CLEARED: &str = "cleared";

/// Fixed stale-claim threshold for RPR-02. A claim younger than this is never
/// treated as abandoned, even when the session is quiescent.
pub const STALE_TASK_CLAIM_SECS: i64 = 600;
/// Fixed idle-age threshold for RPR-06. Scratch mtime must be older than this.
pub const STALE_SCRATCH_SECS: i64 = 3_600;
/// Maximum entries and bytes RPR-06 will traverse/remove in one action.
pub const MAX_SCRATCH_CLEANUP_ENTRIES: usize = 100_000;
pub const MAX_SCRATCH_CLEANUP_BYTES: u64 = 20 * 1024 * 1024 * 1024;

/// Stable action/error codes. They are carried in `data.code` on the RPC error
/// and never inferred from human message text.
pub const CUSTOS_ACTION_REPLAYED: &str = "CUSTOS_ACTION_REPLAYED";
pub const CUSTOS_TARGET_LIVE: &str = "CUSTOS_TARGET_LIVE";
pub const CUSTOS_TARGET_MISSING: &str = "CUSTOS_TARGET_MISSING";
pub const CUSTOS_TARGET_MISMATCH: &str = "CUSTOS_TARGET_MISMATCH";
pub const CUSTOS_ATTESTATION_INVALID: &str = "CUSTOS_ATTESTATION_INVALID";
pub const CUSTOS_ACTION_EXPIRED: &str = "CUSTOS_ACTION_EXPIRED";
pub const CUSTOS_POSTCONDITION_FAILED: &str = "CUSTOS_POSTCONDITION_FAILED";
pub const CUSTOS_ACTION_UNAVAILABLE: &str = "CUSTOS_ACTION_UNAVAILABLE";
/// An imported archive session is read-only and can never be acted on.
pub const CUSTOS_SESSION_IMPORTED: &str = "CUSTOS_SESSION_IMPORTED";
/// The session has no live run to contain, or it is already terminal.
pub const CUSTOS_SESSION_NOT_RUNNING: &str = "CUSTOS_SESSION_NOT_RUNNING";
/// The session's current status does not match the target's expected status.
pub const CUSTOS_SESSION_STATUS_MISMATCH: &str = "CUSTOS_SESSION_STATUS_MISMATCH";
/// A run is present but the existing operator path cannot pause/preempt it in
/// its current state. The action never falls back to a process kill.
pub const CUSTOS_SESSION_ACTION_UNAVAILABLE: &str = "CUSTOS_SESSION_ACTION_UNAVAILABLE";
/// The exact plan-task claim target no longer exists or was re-claimed.
pub const CUSTOS_TASK_CLAIM_MISSING: &str = "CUSTOS_TASK_CLAIM_MISSING";
/// A live session, agent, run, or lease still owns the task claim.
pub const CUSTOS_TASK_CLAIM_LIVE: &str = "CUSTOS_TASK_CLAIM_LIVE";
/// The claim exists but is younger than the fixed stale threshold.
pub const CUSTOS_TASK_CLAIM_NOT_STALE: &str = "CUSTOS_TASK_CLAIM_NOT_STALE";
/// The session projections were not repaired by the covered replay path.
pub const CUSTOS_PROJECTION_REPAIR_INCOMPLETE: &str = "CUSTOS_PROJECTION_REPAIR_INCOMPLETE";
/// The session is active or otherwise cannot be repaired right now.
pub const CUSTOS_PROJECTION_REPAIR_UNAVAILABLE: &str = "CUSTOS_PROJECTION_REPAIR_UNAVAILABLE";
/// The session scratch directory is missing, not a directory, or unsafe.
pub const CUSTOS_SCRATCH_UNAVAILABLE: &str = "CUSTOS_SCRATCH_UNAVAILABLE";
/// The scratch directory is younger than the fixed idle threshold.
pub const CUSTOS_SCRATCH_NOT_STALE: &str = "CUSTOS_SCRATCH_NOT_STALE";
/// The scratch directory changed after the target was signed.
pub const CUSTOS_SCRATCH_TARGET_MISMATCH: &str = "CUSTOS_SCRATCH_TARGET_MISMATCH";
/// The supervised process target no longer exists or changed.
pub const CUSTOS_PROCESS_TARGET_MISSING: &str = "CUSTOS_PROCESS_TARGET_MISSING";
/// The process is still live or its identity evidence is ambiguous.
pub const CUSTOS_PROCESS_TARGET_LIVE: &str = "CUSTOS_PROCESS_TARGET_LIVE";
/// The project process policy does not enable `restart_on_boot`.
pub const CUSTOS_PROCESS_POLICY_OFF: &str = "CUSTOS_PROCESS_POLICY_OFF";
/// The bounded restart path blocked the request.
pub const CUSTOS_PROCESS_RESTART_BLOCKED: &str = "CUSTOS_PROCESS_RESTART_BLOCKED";
/// The durable run target no longer exists or changed.
pub const CUSTOS_RUN_TARGET_MISSING: &str = "CUSTOS_RUN_TARGET_MISSING";
/// The project has not opted into automatic run resume.
pub const CUSTOS_RUN_POLICY_OFF: &str = "CUSTOS_RUN_POLICY_OFF";
/// The existing resume preflight refused the run.
pub const CUSTOS_RUN_RESUME_BLOCKED: &str = "CUSTOS_RUN_RESUME_BLOCKED";
/// The plan-task retry target no longer exists or changed.
pub const CUSTOS_TASK_RETRY_MISSING: &str = "CUSTOS_TASK_RETRY_MISSING";
/// The project orchestration policy has not opted into failed-task retry.
pub const CUSTOS_TASK_RETRY_POLICY_OFF: &str = "CUSTOS_TASK_RETRY_POLICY_OFF";
/// The task failure is not classified as transient.
pub const CUSTOS_TASK_RETRY_NOT_TRANSIENT: &str = "CUSTOS_TASK_RETRY_NOT_TRANSIENT";
/// The task has reached the orchestration retry cap.
pub const CUSTOS_TASK_RETRY_CAP: &str = "CUSTOS_TASK_RETRY_CAP";
/// The normal plan retry path refused the task.
pub const CUSTOS_TASK_RETRY_BLOCKED: &str = "CUSTOS_TASK_RETRY_BLOCKED";
/// The process stop target is missing or changed.
pub const CUSTOS_PROCESS_STOP_MISSING: &str = "CUSTOS_PROCESS_STOP_MISSING";
/// The process stop path could not verify identity or reach a terminal state.
pub const CUSTOS_PROCESS_STOP_FAILED: &str = "CUSTOS_PROCESS_STOP_FAILED";
/// The GUI lease target is missing or changed.
pub const CUSTOS_GUI_LEASE_MISSING: &str = "CUSTOS_GUI_LEASE_MISSING";
/// The GUI lease has not expired and is never released by CUSTOS.
pub const CUSTOS_GUI_LEASE_LIVE: &str = "CUSTOS_GUI_LEASE_LIVE";
/// The GUI lease release did not take effect.
pub const CUSTOS_GUI_LEASE_RELEASE_FAILED: &str = "CUSTOS_GUI_LEASE_RELEASE_FAILED";
/// The quarantine target is missing or changed.
pub const CUSTOS_QUARANTINE_TARGET_MISSING: &str = "CUSTOS_QUARANTINE_TARGET_MISSING";
/// The requested containment row does not exist or is already cleared.
pub const CUSTOS_CONTAINMENT_NOT_FOUND: &str = "CUSTOS_CONTAINMENT_NOT_FOUND";
/// A merge/integration attempt was blocked by an active containment.
pub const CUSTOS_MERGE_QUARANTINED: &str = "CUSTOS_MERGE_QUARANTINED";
/// New dispatch/admission was blocked by a project dispatch freeze.
pub const CUSTOS_PROJECT_DISPATCH_FROZEN: &str = "CUSTOS_PROJECT_DISPATCH_FROZEN";

/// One exact runtime lease target. `lease_id` is the runtime lease key (for
/// example `session:<id>`). `daemon_id` is the lease row's `owner_instance`
/// (`<daemon-instance>:<pid>`), not the per-run `owner_id` nonce. `generation`
/// is the row's fencing token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeLeaseTarget {
    pub lease_id: String,
    pub session_id: String,
    pub daemon_id: String,
    pub generation: u64,
}

impl RuntimeLeaseTarget {
    /// Bounded shape validation. The daemon still checks every value against
    /// the stored lease row; this only rejects impossible inputs early.
    pub fn validate(&self) -> Result<(), String> {
        validate_bounded_text("lease_id", &self.lease_id, 200)?;
        validate_bounded_text("session_id", &self.session_id, 128)?;
        validate_bounded_text("daemon_id", &self.daemon_id, 320)?;
        if self.generation == 0 {
            return Err("generation must be greater than zero".to_string());
        }
        Ok(())
    }

    /// Canonical JSON used by the root helper and the target hash.
    pub fn canonical_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        canonical_action_json(self)
    }

    /// Action-bound commitment signed by the 2-of-3 intent.
    pub fn target_hash_for_action(&self, action_id: &str) -> Result<String, serde_json::Error> {
        action_target_hash(action_id, self)
    }

    /// `RPR-01` target commitment.
    pub fn target_hash(&self) -> Result<String, serde_json::Error> {
        self.target_hash_for_action(CUSTOS_ACTION_RPR_01)
    }
}

/// One cooperative session containment target. `expected_status` is optional;
/// when present the daemon requires an exact match before signalling the action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionTarget {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_status: Option<String>,
}

impl SessionTarget {
    pub fn validate(&self) -> Result<(), String> {
        validate_bounded_text("session_id", &self.session_id, 128)?;
        if let Some(status) = &self.expected_status {
            validate_bounded_text("expected_status", status, 32)?;
        }
        Ok(())
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        canonical_action_json(self)
    }

    pub fn target_hash_for_action(&self, action_id: &str) -> Result<String, serde_json::Error> {
        action_session_target_hash(action_id, self)
    }

    /// `CTN-01` target commitment.
    pub fn pause_target_hash(&self) -> Result<String, serde_json::Error> {
        self.target_hash_for_action(CUSTOS_ACTION_CTN_01)
    }

    /// `CTN-02` target commitment.
    pub fn preempt_target_hash(&self) -> Result<String, serde_json::Error> {
        self.target_hash_for_action(CUSTOS_ACTION_CTN_02)
    }
}

/// One exact stale plan-task claim. `attempts` and `started_at` identify the
/// claim that was observed; if the task is re-claimed before the action runs,
/// the target no longer matches and the action fails closed. The fixed
/// [`STALE_TASK_CLAIM_SECS`] threshold is evaluated by the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanTaskClaimTarget {
    pub session_id: String,
    pub plan_seq: u64,
    pub task_id: String,
    /// Observed claim status: `running` or `claimed`.
    pub status: String,
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
}

impl PlanTaskClaimTarget {
    pub fn validate(&self) -> Result<(), String> {
        validate_bounded_text("session_id", &self.session_id, 128)?;
        validate_bounded_text("task_id", &self.task_id, 128)?;
        if self.plan_seq == 0 {
            return Err("plan_seq must be greater than zero".to_string());
        }
        if !matches!(self.status.as_str(), "running" | "claimed") {
            return Err("status must be running or claimed".to_string());
        }
        if let Some(started_at) = &self.started_at {
            validate_bounded_text("started_at", started_at, 64)?;
        }
        Ok(())
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        canonical_action_json(self)
    }

    pub fn target_hash_for_action(&self, action_id: &str) -> Result<String, serde_json::Error> {
        action_plan_task_target_hash(action_id, self)
    }

    /// `RPR-02` target commitment.
    pub fn target_hash(&self) -> Result<String, serde_json::Error> {
        self.target_hash_for_action(CUSTOS_ACTION_RPR_02)
    }
}

/// One exact supervised process. `state` and `command_hash` bind the observed
/// row; a restart or re-spawn changes them and makes the target stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupervisedProcessTarget {
    pub session_id: String,
    pub process_id: String,
    pub state: String,
    pub command_hash: String,
}

impl SupervisedProcessTarget {
    pub fn validate(&self) -> Result<(), String> {
        validate_bounded_text("session_id", &self.session_id, 128)?;
        validate_bounded_text("process_id", &self.process_id, 128)?;
        validate_bounded_text("state", &self.state, 32)?;
        if !matches!(
            self.state.as_str(),
            "starting"
                | "running"
                | "restarting"
                | "exited"
                | "stopped"
                | "lost"
                | "unknown"
                | "blocked"
        ) {
            return Err("state is not a supervised-process state".to_string());
        }
        if self.command_hash.len() != 64
            || !self
                .command_hash
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("command_hash must be 64 hex characters".to_string());
        }
        Ok(())
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        canonical_action_json(self)
    }

    pub fn target_hash_for_action(&self, action_id: &str) -> Result<String, serde_json::Error> {
        action_process_target_hash(action_id, self)
    }

    /// `RPR-07` target commitment.
    pub fn target_hash(&self) -> Result<String, serde_json::Error> {
        self.target_hash_for_action(CUSTOS_ACTION_RPR_07)
    }
}

/// One exact durable top-level session run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRunTarget {
    pub session_id: String,
    pub run_id: String,
    /// Observed run status. This slice only accepts `interrupted`.
    pub status: String,
    pub attempt: u32,
}

impl SessionRunTarget {
    pub fn validate(&self) -> Result<(), String> {
        validate_bounded_text("session_id", &self.session_id, 128)?;
        validate_bounded_text("run_id", &self.run_id, 128)?;
        if self.status != "interrupted" {
            return Err("status must be interrupted".to_string());
        }
        if self.attempt == 0 {
            return Err("attempt must be greater than zero".to_string());
        }
        Ok(())
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        canonical_action_json(self)
    }

    pub fn target_hash_for_action(&self, action_id: &str) -> Result<String, serde_json::Error> {
        action_session_run_target_hash(action_id, self)
    }

    /// `RPR-03` target commitment.
    pub fn target_hash(&self) -> Result<String, serde_json::Error> {
        self.target_hash_for_action(CUSTOS_ACTION_RPR_03)
    }
}

/// One exact plan-task retry target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanTaskRetryTarget {
    pub session_id: String,
    pub plan_seq: u64,
    pub task_id: String,
    /// Observed `interrupted` or `failed` status.
    pub status: String,
    pub attempts: u32,
}

impl PlanTaskRetryTarget {
    pub fn validate(&self) -> Result<(), String> {
        validate_bounded_text("session_id", &self.session_id, 128)?;
        validate_bounded_text("task_id", &self.task_id, 128)?;
        if self.plan_seq == 0 {
            return Err("plan_seq must be greater than zero".to_string());
        }
        if !matches!(self.status.as_str(), "interrupted" | "failed") {
            return Err("status must be interrupted or failed".to_string());
        }
        Ok(())
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        canonical_action_json(self)
    }

    pub fn target_hash_for_action(&self, action_id: &str) -> Result<String, serde_json::Error> {
        action_plan_task_retry_target_hash(action_id, self)
    }

    /// `RPR-05` target commitment.
    pub fn target_hash(&self) -> Result<String, serde_json::Error> {
        self.target_hash_for_action(CUSTOS_ACTION_RPR_05)
    }
}

/// One exact GUI/compute-surface lease row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuiLeaseTarget {
    pub lease_id: String,
    pub generation: u64,
    /// `gui`, `browser`, or `computer`.
    pub surface: String,
    pub session_id: String,
    /// Observed RFC3339 expiry. The action only runs when this has elapsed.
    pub expires_at: String,
}

impl GuiLeaseTarget {
    pub fn validate(&self) -> Result<(), String> {
        validate_bounded_text("lease_id", &self.lease_id, 128)?;
        validate_bounded_text("surface", &self.surface, 32)?;
        if !matches!(self.surface.as_str(), "gui" | "browser" | "computer") {
            return Err("surface must be gui, browser, or computer".to_string());
        }
        validate_bounded_text("session_id", &self.session_id, 128)?;
        validate_bounded_text("expires_at", &self.expires_at, 64)?;
        if self.generation == 0 {
            return Err("generation must be greater than zero".to_string());
        }
        Ok(())
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        canonical_action_json(self)
    }

    pub fn target_hash_for_action(&self, action_id: &str) -> Result<String, serde_json::Error> {
        action_gui_lease_target_hash(action_id, self)
    }

    /// `CTN-07` target commitment.
    pub fn target_hash(&self) -> Result<String, serde_json::Error> {
        self.target_hash_for_action(CUSTOS_ACTION_CTN_07)
    }
}

/// One exact session worktree/branch quarantine target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeQuarantineTarget {
    pub session_id: String,
    pub branch: String,
}

impl WorktreeQuarantineTarget {
    pub fn validate(&self) -> Result<(), String> {
        validate_bounded_text("session_id", &self.session_id, 128)?;
        validate_bounded_text("branch", &self.branch, 200)?;
        Ok(())
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        canonical_action_json(self)
    }

    pub fn target_hash_for_action(&self, action_id: &str) -> Result<String, serde_json::Error> {
        let body = canonical_action_json(self)?;
        Ok(hash_action_target_body(
            ACTION_WORKTREE_TARGET_DOMAIN,
            action_id,
            &body,
        ))
    }
}

/// One exact project dispatch-freeze target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectDispatchTarget {
    pub project_id: String,
}

impl ProjectDispatchTarget {
    pub fn validate(&self) -> Result<(), String> {
        validate_bounded_text("project_id", &self.project_id, 128)
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        canonical_action_json(self)
    }

    pub fn target_hash_for_action(&self, action_id: &str) -> Result<String, serde_json::Error> {
        let body = canonical_action_json(self)?;
        Ok(hash_action_target_body(
            ACTION_PROJECT_DISPATCH_TARGET_DOMAIN,
            action_id,
            &body,
        ))
    }
}

/// One project-scoped dispatch-freeze row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustosProjectContainment {
    pub project_id: String,
    #[serde(default = "default_project_containment_mode")]
    pub mode: String,
    pub reason: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent_id: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_at: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CustosProjectContainmentListParams {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default = "default_containment_active_only")]
    pub active_only: bool,
    #[serde(default = "default_containment_limit")]
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustosProjectContainmentListResult {
    pub containments: Vec<CustosProjectContainment>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CustosProjectContainmentClearParams {
    pub project_id: String,
    #[serde(default)]
    pub confirm: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustosProjectContainmentClearResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub containment: Option<CustosProjectContainment>,
}

/// One daemon-wide target. The daemon identity is resolved at apply time; the
/// target itself is empty so an operator can sign it before reading the
/// runtime identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonTarget {}

impl DaemonTarget {
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        canonical_action_json(self)
    }

    pub fn target_hash_for_action(&self, action_id: &str) -> Result<String, serde_json::Error> {
        let body = canonical_action_json(self)?;
        Ok(hash_action_target_body(
            ACTION_DAEMON_TARGET_DOMAIN,
            action_id,
            &body,
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CustosKeyStatus {
    Active,
    Retired,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosKeyRecord {
    pub key_id: String,
    /// Base64 Ed25519 public key bytes.
    pub public_key: String,
    pub status: CustosKeyStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_after_unix: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosKeyHistory {
    pub schema: String,
    pub install_id: String,
    pub generation: u64,
    pub updated_at_unix: i64,
    pub install_keys: Vec<CustosKeyRecord>,
    pub role_keys: BTreeMap<String, Vec<CustosKeyRecord>>,
    pub key_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

impl CustosKeyRecord {
    pub fn public_key_bytes(&self) -> Option<[u8; 32]> {
        let bytes = BASE64.decode(&self.public_key).ok()?;
        let key: [u8; 32] = bytes.try_into().ok()?;
        (self.key_id == action_install_key_id(&key)).then_some(key)
    }

    fn status_is_consistent(&self) -> bool {
        match self.status {
            CustosKeyStatus::Active => self.not_after_unix.is_none(),
            CustosKeyStatus::Retired => self.not_after_unix.is_some_and(|until| until > 0),
            CustosKeyStatus::Revoked => self.not_after_unix.is_none(),
        }
    }

    /// A key is usable only while active or inside its one-shot retirement grace.
    pub fn is_usable(&self, now_unix: i64) -> bool {
        match self.status {
            CustosKeyStatus::Active => true,
            CustosKeyStatus::Retired => self.not_after_unix.is_some_and(|until| until > now_unix),
            CustosKeyStatus::Revoked => false,
        }
    }

    pub fn usable_public_key(&self, now_unix: i64) -> Option<[u8; 32]> {
        self.is_usable(now_unix)
            .then(|| self.public_key_bytes())
            .flatten()
    }
}

impl CustosKeyHistory {
    pub fn is_compatible(&self) -> bool {
        if self.schema != KEY_HISTORY_SCHEMA
            || self.install_id.trim().is_empty()
            || self.generation == 0
            || self.updated_at_unix <= 0
            || self.key_id.trim().is_empty()
        {
            return false;
        }
        if self.install_keys.is_empty()
            || self.install_keys.len() > MAX_KEY_HISTORY_ENTRIES
            || self.role_keys.len() != 4
        {
            return false;
        }
        let mut all_ids = BTreeSet::new();
        let mut active_install = None;
        for record in &self.install_keys {
            if !all_ids.insert(record.key_id.as_str())
                || !record.status_is_consistent()
                || record.public_key_bytes().is_none()
            {
                return false;
            }
            if record.status == CustosKeyStatus::Active {
                if active_install.is_some() {
                    return false;
                }
                active_install = Some(record.key_id.as_str());
            }
        }
        if active_install != Some(self.key_id.as_str()) {
            return false;
        }
        for role in ["core", "warden", "anchor", "sentinel"] {
            let Some(records) = self.role_keys.get(role) else {
                return false;
            };
            if records.is_empty() || records.len() > MAX_KEY_HISTORY_ENTRIES {
                return false;
            }
            let mut active_roles = 0;
            for record in records {
                if !all_ids.insert(record.key_id.as_str())
                    || !record.status_is_consistent()
                    || record.public_key_bytes().is_none()
                {
                    return false;
                }
                if record.status == CustosKeyStatus::Active {
                    active_roles += 1;
                }
            }
            if active_roles != 1 {
                return false;
            }
        }
        true
    }

    /// Return the public key for a role/key id if it is active or in grace.
    pub fn role_public_key(&self, role: &str, key_id: &str, now_unix: i64) -> Option<[u8; 32]> {
        self.role_keys
            .get(role)?
            .iter()
            .find(|record| record.key_id == key_id && record.is_usable(now_unix))
            .and_then(|record| record.usable_public_key(now_unix))
    }

    /// Return the install public key if it is active or in grace.
    pub fn install_public_key(&self, key_id: &str, now_unix: i64) -> Option<[u8; 32]> {
        self.install_keys
            .iter()
            .find(|record| record.key_id == key_id && record.is_usable(now_unix))
            .and_then(|record| record.usable_public_key(now_unix))
    }

    pub fn active_install_key_id(&self) -> Option<&str> {
        self.install_keys
            .iter()
            .find(|record| record.status == CustosKeyStatus::Active)
            .map(|record| record.key_id.as_str())
    }

    pub fn active_role_key_id(&self, role: &str) -> Option<&str> {
        self.role_keys
            .get(role)?
            .iter()
            .find(|record| record.status == CustosKeyStatus::Active)
            .map(|record| record.key_id.as_str())
    }
}

pub fn key_history_message(history: &CustosKeyHistory) -> Result<Vec<u8>, serde_json::Error> {
    let mut unsigned = history.clone();
    unsigned.signature = None;
    let body = canonical_action_json(&unsigned)?;
    let mut message = Vec::with_capacity(KEY_HISTORY_SIGNATURE_DOMAIN.len() + body.len());
    message.extend_from_slice(KEY_HISTORY_SIGNATURE_DOMAIN);
    message.extend_from_slice(&body);
    Ok(message)
}

pub fn key_history_signature_valid(
    history: &CustosKeyHistory,
    install_public_key: &[u8; 32],
) -> bool {
    if !history.is_compatible() || history.key_id != action_install_key_id(install_public_key) {
        return false;
    }
    let Some(signature) = history.signature.as_deref() else {
        return false;
    };
    let Ok(signature) = BASE64.decode(signature) else {
        return false;
    };
    if signature.len() != 64 {
        return false;
    }
    let Ok(message) = key_history_message(history) else {
        return false;
    };
    UnparsedPublicKey::new(&ED25519, install_public_key)
        .verify(&message, &signature)
        .is_ok()
}

fn key_history_metadata_valid(
    is_regular_file: bool,
    is_symlink: bool,
    len: u64,
    uid: u32,
    mode: u32,
    require_root_owner: bool,
) -> bool {
    if !is_regular_file || is_symlink || len > MAX_KEY_HISTORY_BYTES {
        return false;
    }
    if require_root_owner && uid != 0 {
        return false;
    }
    mode & 0o022 == 0
}

/// Read and verify the published key history against the current install key.
pub fn read_verified_key_history(
    path: &Path,
    require_root_owner: bool,
    install_public_key: &[u8; 32],
) -> Option<CustosKeyHistory> {
    let link_metadata = fs::symlink_metadata(path).ok()?;
    let file_type = link_metadata.file_type();
    let metadata = fs::metadata(path).ok()?;
    #[cfg(unix)]
    let (uid, mode) = {
        use std::os::unix::fs::MetadataExt;
        (metadata.uid(), metadata.mode())
    };
    #[cfg(not(unix))]
    let (uid, mode) = (0, 0o644);
    if !key_history_metadata_valid(
        file_type.is_file(),
        file_type.is_symlink(),
        metadata.len(),
        uid,
        mode,
        require_root_owner,
    ) {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let history: CustosKeyHistory = serde_json::from_slice(&bytes).ok()?;
    key_history_signature_valid(&history, install_public_key).then_some(history)
}

/// One fixed CUSTOS peer service that the root executor may restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CustosService {
    RootMonitor,
    Core,
    Warden,
    Anchor,
    Sentinel,
}

impl CustosService {
    pub const ALL: [Self; 5] = [
        Self::RootMonitor,
        Self::Core,
        Self::Warden,
        Self::Anchor,
        Self::Sentinel,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::RootMonitor => "root-monitor",
            Self::Core => "core",
            Self::Warden => "warden",
            Self::Anchor => "anchor",
            Self::Sentinel => "sentinel",
        }
    }

    pub fn launch_label(self) -> &'static str {
        match self {
            Self::RootMonitor => "com.verlintas.custos-root-monitor",
            Self::Core => "com.verlintas.custos-core",
            Self::Warden => "com.verlintas.custos-warden",
            Self::Anchor => "com.verlintas.custos-anchor",
            Self::Sentinel => "com.verlintas.custos-sentinel",
        }
    }
}

/// One fixed CUSTOS service restart target. The root executor never accepts
/// itself as a target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceTarget {
    pub service: CustosService,
}

impl ServiceTarget {
    pub fn validate(&self) -> Result<(), String> {
        Ok(())
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        canonical_action_json(self)
    }

    pub fn target_hash_for_action(&self, action_id: &str) -> Result<String, serde_json::Error> {
        let body = canonical_action_json(self)?;
        Ok(hash_action_target_body(
            ACTION_SERVICE_TARGET_DOMAIN,
            action_id,
            &body,
        ))
    }
}

/// One daemon-wide safe-mode row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustosDaemonContainment {
    pub scope: String,
    pub reason: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent_id: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_at: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CustosDaemonContainmentListParams {
    #[serde(default = "default_containment_active_only")]
    pub active_only: bool,
    #[serde(default = "default_containment_limit")]
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustosDaemonContainmentListResult {
    pub containments: Vec<CustosDaemonContainment>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CustosDaemonContainmentClearParams {
    #[serde(default)]
    pub confirm: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustosDaemonContainmentClearResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub containment: Option<CustosDaemonContainment>,
}

/// One exact merge-queue entry quarantine target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeEntryQuarantineTarget {
    pub session_id: String,
    pub entry_id: String,
}

impl MergeEntryQuarantineTarget {
    pub fn validate(&self) -> Result<(), String> {
        validate_bounded_text("session_id", &self.session_id, 128)?;
        validate_bounded_text("entry_id", &self.entry_id, 128)?;
        Ok(())
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        canonical_action_json(self)
    }

    pub fn target_hash_for_action(&self, action_id: &str) -> Result<String, serde_json::Error> {
        let body = canonical_action_json(self)?;
        Ok(hash_action_target_body(
            ACTION_MERGE_ENTRY_TARGET_DOMAIN,
            action_id,
            &body,
        ))
    }
}

/// Bounded CUSTOS containment listing.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CustosContainmentListParams {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default = "default_containment_active_only")]
    pub active_only: bool,
    #[serde(default = "default_containment_limit")]
    pub limit: u32,
}

fn default_containment_active_only() -> bool {
    true
}

fn default_containment_limit() -> u32 {
    100
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustosContainmentListResult {
    pub containments: Vec<CustosContainment>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CustosContainmentClearParams {
    pub id: String,
    /// Explicit confirmation. False/omitted is rejected.
    #[serde(default)]
    pub confirm: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustosContainmentClearResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub containment: Option<CustosContainment>,
}

/// One active CUSTOS containment row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustosContainment {
    pub id: String,
    pub project_id: String,
    pub session_id: String,
    pub kind: String,
    pub target: String,
    pub reason: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent_id: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_at: Option<String>,
}

/// Closed action target envelope. Runtime leases retain the original bare JSON
/// shape so existing `RPR-01` intents and attestations keep the same
/// `target_hash` semantics. Session targets carry an explicit `kind` tag;
/// plan-task claims use `kind: "plan_task_claim"`, plan-task retries use
/// `kind: "plan_task_retry"`, session runs use `kind: "session_run"`, supervised
/// processes use `kind: "supervised_process"`, GUI leases use
/// `kind: "gui_lease"`, worktrees use `kind: "worktree"`, and merge entries use
/// `kind: "merge_entry"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustosActionTarget {
    RuntimeLease(RuntimeLeaseTarget),
    Session(SessionTarget),
    PlanTask(PlanTaskClaimTarget),
    PlanTaskRetry(PlanTaskRetryTarget),
    SessionRun(SessionRunTarget),
    Process(SupervisedProcessTarget),
    GuiLease(GuiLeaseTarget),
    Worktree(WorktreeQuarantineTarget),
    MergeEntry(MergeEntryQuarantineTarget),
    ProjectDispatch(ProjectDispatchTarget),
    Daemon(DaemonTarget),
    Service(ServiceTarget),
}

impl CustosActionTarget {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::RuntimeLease(target) => target.validate(),
            Self::Session(target) => target.validate(),
            Self::PlanTask(target) => target.validate(),
            Self::PlanTaskRetry(target) => target.validate(),
            Self::SessionRun(target) => target.validate(),
            Self::Process(target) => target.validate(),
            Self::GuiLease(target) => target.validate(),
            Self::Worktree(target) => target.validate(),
            Self::MergeEntry(target) => target.validate(),
            Self::ProjectDispatch(target) => target.validate(),
            Self::Daemon(target) => target.validate(),
            Self::Service(target) => target.validate(),
        }
    }

    pub fn session_id(&self) -> &str {
        match self {
            Self::RuntimeLease(target) => &target.session_id,
            Self::Session(target) => &target.session_id,
            Self::PlanTask(target) => &target.session_id,
            Self::PlanTaskRetry(target) => &target.session_id,
            Self::SessionRun(target) => &target.session_id,
            Self::Process(target) => &target.session_id,
            Self::GuiLease(target) => &target.session_id,
            Self::Worktree(target) => &target.session_id,
            Self::MergeEntry(target) => &target.session_id,
            Self::ProjectDispatch(_) => "",
            Self::Daemon(_) => "",
            Self::Service(_) => "",
        }
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        canonical_action_json(self)
    }

    pub fn target_hash_for_action(&self, action_id: &str) -> Result<String, serde_json::Error> {
        match self {
            Self::RuntimeLease(target) => action_target_hash(action_id, target),
            Self::Session(target) => action_session_target_hash(action_id, target),
            Self::PlanTask(target) => action_plan_task_target_hash(action_id, target),
            Self::PlanTaskRetry(target) => action_plan_task_retry_target_hash(action_id, target),
            Self::SessionRun(target) => action_session_run_target_hash(action_id, target),
            Self::Process(target) => action_process_target_hash(action_id, target),
            Self::GuiLease(target) => action_gui_lease_target_hash(action_id, target),
            Self::Worktree(target) => target.target_hash_for_action(action_id),
            Self::MergeEntry(target) => target.target_hash_for_action(action_id),
            Self::ProjectDispatch(target) => target.target_hash_for_action(action_id),
            Self::Daemon(target) => target.target_hash_for_action(action_id),
            Self::Service(target) => target.target_hash_for_action(action_id),
        }
    }

    pub fn matches_action(&self, action_id: &str) -> bool {
        matches!(
            (self, action_id),
            (Self::RuntimeLease(_), CUSTOS_ACTION_RPR_01)
                | (
                    Self::Session(_),
                    CUSTOS_ACTION_CTN_01
                        | CUSTOS_ACTION_CTN_02
                        | CUSTOS_ACTION_RPR_04
                        | CUSTOS_ACTION_RPR_06
                )
                | (Self::PlanTask(_), CUSTOS_ACTION_RPR_02)
                | (Self::PlanTaskRetry(_), CUSTOS_ACTION_RPR_05)
                | (Self::SessionRun(_), CUSTOS_ACTION_RPR_03)
                | (
                    Self::Process(_),
                    CUSTOS_ACTION_RPR_07 | CUSTOS_ACTION_CTN_03
                )
                | (Self::GuiLease(_), CUSTOS_ACTION_CTN_07)
                | (Self::Worktree(_), CUSTOS_ACTION_CTN_04)
                | (Self::MergeEntry(_), CUSTOS_ACTION_CTN_05)
                | (
                    Self::ProjectDispatch(_),
                    CUSTOS_ACTION_CTN_06 | CUSTOS_ACTION_REC_03
                )
                | (
                    Self::Daemon(_),
                    CUSTOS_ACTION_REC_01
                        | CUSTOS_ACTION_REC_02
                        | CUSTOS_ACTION_REC_03
                        | CUSTOS_ACTION_REC_04
                )
                | (Self::Service(_), CUSTOS_ACTION_SELF_04)
        )
    }
}

impl Serialize for CustosActionTarget {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::RuntimeLease(target) => target.serialize(serializer),
            Self::Session(target) => {
                let mut value = serde_json::to_value(target).map_err(serde::ser::Error::custom)?;
                if let Some(object) = value.as_object_mut() {
                    object.insert("kind".to_string(), Value::String("session".to_string()));
                }
                value.serialize(serializer)
            }
            Self::PlanTask(target) => {
                let mut value = serde_json::to_value(target).map_err(serde::ser::Error::custom)?;
                if let Some(object) = value.as_object_mut() {
                    object.insert(
                        "kind".to_string(),
                        Value::String("plan_task_claim".to_string()),
                    );
                }
                value.serialize(serializer)
            }
            Self::Process(target) => {
                let mut value = serde_json::to_value(target).map_err(serde::ser::Error::custom)?;
                if let Some(object) = value.as_object_mut() {
                    object.insert(
                        "kind".to_string(),
                        Value::String("supervised_process".to_string()),
                    );
                }
                value.serialize(serializer)
            }
            Self::PlanTaskRetry(target) => {
                let mut value = serde_json::to_value(target).map_err(serde::ser::Error::custom)?;
                if let Some(object) = value.as_object_mut() {
                    object.insert(
                        "kind".to_string(),
                        Value::String("plan_task_retry".to_string()),
                    );
                }
                value.serialize(serializer)
            }
            Self::SessionRun(target) => {
                let mut value = serde_json::to_value(target).map_err(serde::ser::Error::custom)?;
                if let Some(object) = value.as_object_mut() {
                    object.insert("kind".to_string(), Value::String("session_run".to_string()));
                }
                value.serialize(serializer)
            }
            Self::GuiLease(target) => {
                let mut value = serde_json::to_value(target).map_err(serde::ser::Error::custom)?;
                if let Some(object) = value.as_object_mut() {
                    object.insert("kind".to_string(), Value::String("gui_lease".to_string()));
                }
                value.serialize(serializer)
            }
            Self::Worktree(target) => {
                let mut value = serde_json::to_value(target).map_err(serde::ser::Error::custom)?;
                if let Some(object) = value.as_object_mut() {
                    object.insert("kind".to_string(), Value::String("worktree".to_string()));
                }
                value.serialize(serializer)
            }
            Self::MergeEntry(target) => {
                let mut value = serde_json::to_value(target).map_err(serde::ser::Error::custom)?;
                if let Some(object) = value.as_object_mut() {
                    object.insert("kind".to_string(), Value::String("merge_entry".to_string()));
                }
                value.serialize(serializer)
            }
            Self::ProjectDispatch(target) => {
                let mut value = serde_json::to_value(target).map_err(serde::ser::Error::custom)?;
                if let Some(object) = value.as_object_mut() {
                    object.insert(
                        "kind".to_string(),
                        Value::String("project_dispatch".to_string()),
                    );
                }
                value.serialize(serializer)
            }
            Self::Daemon(target) => {
                let mut value = serde_json::to_value(target).map_err(serde::ser::Error::custom)?;
                if let Some(object) = value.as_object_mut() {
                    object.insert("kind".to_string(), Value::String("daemon".to_string()));
                }
                value.serialize(serializer)
            }
            Self::Service(target) => {
                let mut value = serde_json::to_value(target).map_err(serde::ser::Error::custom)?;
                if let Some(object) = value.as_object_mut() {
                    object.insert("kind".to_string(), Value::String("service".to_string()));
                }
                value.serialize(serializer)
            }
        }
    }
}

impl<'de> Deserialize<'de> for CustosActionTarget {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        let Some(object) = value.as_object() else {
            return Err(serde::de::Error::custom(
                "action target must be a JSON object",
            ));
        };
        match object.get("kind").and_then(Value::as_str) {
            Some("session") => {
                let mut object = object.clone();
                object.remove("kind");
                let target: SessionTarget = serde_json::from_value(Value::Object(object))
                    .map_err(serde::de::Error::custom)?;
                target.validate().map_err(serde::de::Error::custom)?;
                Ok(Self::Session(target))
            }
            Some("plan_task_claim") => {
                let mut object = object.clone();
                object.remove("kind");
                let target: PlanTaskClaimTarget = serde_json::from_value(Value::Object(object))
                    .map_err(serde::de::Error::custom)?;
                target.validate().map_err(serde::de::Error::custom)?;
                Ok(Self::PlanTask(target))
            }
            Some("supervised_process") => {
                let mut object = object.clone();
                object.remove("kind");
                let target: SupervisedProcessTarget = serde_json::from_value(Value::Object(object))
                    .map_err(serde::de::Error::custom)?;
                target.validate().map_err(serde::de::Error::custom)?;
                Ok(Self::Process(target))
            }
            Some("plan_task_retry") => {
                let mut object = object.clone();
                object.remove("kind");
                let target: PlanTaskRetryTarget = serde_json::from_value(Value::Object(object))
                    .map_err(serde::de::Error::custom)?;
                target.validate().map_err(serde::de::Error::custom)?;
                Ok(Self::PlanTaskRetry(target))
            }
            Some("session_run") => {
                let mut object = object.clone();
                object.remove("kind");
                let target: SessionRunTarget = serde_json::from_value(Value::Object(object))
                    .map_err(serde::de::Error::custom)?;
                target.validate().map_err(serde::de::Error::custom)?;
                Ok(Self::SessionRun(target))
            }
            Some("gui_lease") => {
                let mut object = object.clone();
                object.remove("kind");
                let target: GuiLeaseTarget = serde_json::from_value(Value::Object(object))
                    .map_err(serde::de::Error::custom)?;
                target.validate().map_err(serde::de::Error::custom)?;
                Ok(Self::GuiLease(target))
            }
            Some("worktree") => {
                let mut object = object.clone();
                object.remove("kind");
                let target: WorktreeQuarantineTarget =
                    serde_json::from_value(Value::Object(object))
                        .map_err(serde::de::Error::custom)?;
                target.validate().map_err(serde::de::Error::custom)?;
                Ok(Self::Worktree(target))
            }
            Some("merge_entry") => {
                let mut object = object.clone();
                object.remove("kind");
                let target: MergeEntryQuarantineTarget =
                    serde_json::from_value(Value::Object(object))
                        .map_err(serde::de::Error::custom)?;
                target.validate().map_err(serde::de::Error::custom)?;
                Ok(Self::MergeEntry(target))
            }
            Some("project_dispatch") => {
                let mut object = object.clone();
                object.remove("kind");
                let target: ProjectDispatchTarget = serde_json::from_value(Value::Object(object))
                    .map_err(serde::de::Error::custom)?;
                target.validate().map_err(serde::de::Error::custom)?;
                Ok(Self::ProjectDispatch(target))
            }
            Some("daemon") => {
                let mut object = object.clone();
                object.remove("kind");
                let target: DaemonTarget = serde_json::from_value(Value::Object(object))
                    .map_err(serde::de::Error::custom)?;
                target.validate().map_err(serde::de::Error::custom)?;
                Ok(Self::Daemon(target))
            }
            Some("service") => {
                let mut object = object.clone();
                object.remove("kind");
                let target: ServiceTarget = serde_json::from_value(Value::Object(object))
                    .map_err(serde::de::Error::custom)?;
                target.validate().map_err(serde::de::Error::custom)?;
                Ok(Self::Service(target))
            }
            // Tagged runtime-lease targets are accepted for forward
            // compatibility. The canonical serialized form stays bare so the
            // RPR-01 target hash is unchanged.
            Some("runtime_lease" | "runtimeLease") => {
                let mut object = object.clone();
                object.remove("kind");
                let target: RuntimeLeaseTarget = serde_json::from_value(Value::Object(object))
                    .map_err(serde::de::Error::custom)?;
                target.validate().map_err(serde::de::Error::custom)?;
                Ok(Self::RuntimeLease(target))
            }
            Some(other) => Err(serde::de::Error::custom(format!(
                "unknown action target kind {other:?}"
            ))),
            None => {
                let target: RuntimeLeaseTarget =
                    serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                target.validate().map_err(serde::de::Error::custom)?;
                Ok(Self::RuntimeLease(target))
            }
        }
    }
}

fn validate_bounded_text(label: &str, value: &str, max: usize) -> Result<(), String> {
    if value.is_empty() || value.len() > max || value.trim() != value {
        return Err(format!("{label} must be 1-{max} non-padded characters"));
    }
    if value.chars().any(char::is_control) {
        return Err(format!("{label} must not contain control characters"));
    }
    Ok(())
}

/// Canonical signed-intent schema shared by the root executor and the daemon.
pub const CUSTOS_INTENT_SCHEMA: &str = "vp-custos-root-intent-v1";
/// Domain separator for role signatures over an action intent.
pub const CUSTOS_INTENT_DOMAIN: &[u8] = b"VP-CUSTOS-ROOT-INTENT-V1\0";
/// Voting roles required for one action intent.
pub const CUSTOS_QUORUM_REQUIRED: usize = 2;
/// Bound on signatures carried by one intent.
pub const MAX_CUSTOS_INTENT_SIGNATURES: usize = 8;
/// Maximum signed-intent lifetime.
pub const MAX_CUSTOS_INTENT_TTL_SECS: i64 = 300;

/// One root role. `Sentinel` has liveness authority only and never votes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CustosIntentRole {
    Core,
    Warden,
    Anchor,
    Sentinel,
}

impl CustosIntentRole {
    pub const VOTING: [Self; 3] = [Self::Core, Self::Warden, Self::Anchor];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Warden => "warden",
            Self::Anchor => "anchor",
            Self::Sentinel => "sentinel",
        }
    }

    pub fn votes(self) -> bool {
        matches!(self, Self::Core | Self::Warden | Self::Anchor)
    }
}

/// The signed part of a root action intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosIntentPayload {
    pub version: u8,
    pub intent_id: String,
    pub action_id: String,
    pub epoch: u64,
    pub issued_at_unix: i64,
    pub expires_at_unix: i64,
    pub target_hash: String,
    pub nonce: String,
}

impl CustosIntentPayload {
    pub fn signing_message(&self) -> Result<Vec<u8>, serde_json::Error> {
        let body = canonical_action_json(self)?;
        let mut message = Vec::with_capacity(CUSTOS_INTENT_DOMAIN.len() + body.len());
        message.extend_from_slice(CUSTOS_INTENT_DOMAIN);
        message.extend_from_slice(&body);
        Ok(message)
    }
}

/// One role's signature over the shared intent payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosRoleSignature {
    pub role: CustosIntentRole,
    pub key_id: String,
    pub signature: String,
}

/// Payload plus one or more role signatures, carried through the daemon RPC so
/// the daemon can verify the quorum independently of the root executor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosSignedIntent {
    pub schema: String,
    pub payload: CustosIntentPayload,
    pub signatures: Vec<CustosRoleSignature>,
}

/// SHA-256 of canonical signed-intent JSON, bound into the install-key
/// attestation so the daemon verifies the exact intent bytes.
pub fn custos_intent_hash(intent: &CustosSignedIntent) -> Result<String, serde_json::Error> {
    Ok(sha256_hex(&canonical_action_json(intent)?))
}

/// Signed install-key attestation produced by the root executor after it has
/// verified the 2-of-3 intent. The daemon verifies this attestation with the
/// published install key and, in production, re-verifies the carried role
/// quorum independently.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosActionAttestation {
    pub schema: String,
    pub install_id: String,
    pub action_id: String,
    pub intent_id: String,
    pub intent_hash: String,
    pub target_hash: String,
    pub epoch: u64,
    pub issued_at_unix: i64,
    pub expires_at_unix: i64,
    pub key_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

impl CustosActionAttestation {
    /// Canonical bytes covered by the install-key signature. The `signature`
    /// field is omitted, so a signer and verifier cannot disagree about it.
    pub fn signing_message(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut unsigned = self.clone();
        unsigned.signature = None;
        let body = canonical_action_json(&unsigned)?;
        let mut message = Vec::with_capacity(ACTION_ATTESTATION_DOMAIN.len() + body.len());
        message.extend_from_slice(ACTION_ATTESTATION_DOMAIN);
        message.extend_from_slice(&body);
        Ok(message)
    }
}

/// Parameters for the single `custos.action.apply` RPC. Unknown fields are
/// rejected; there is no generic method or arbitrary parameter bag. The
/// optional intent is required by production guards and verified independently.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosActionApplyParams {
    pub target: CustosActionTarget,
    pub attestation: CustosActionAttestation,
    /// Root signed intent. Production daemons require it and verify the role
    /// quorum independently; older callers/tests may omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<CustosSignedIntent>,
    /// Optional daemon challenge issued immediately before a root-side action.
    /// Older daemons and root executors omit this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub challenge: Option<CustosDaemonChallenge>,
    /// Optional root response to `challenge`. When present, a daemon must
    /// verify it before executing the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub challenge_response: Option<CustosRootChallengeResponse>,
}

/// Signed daemon-to-root proof of freshness for the CUSTOS action bridge.
/// These are protocol-only values; key storage and replay policy remain owned
/// by the daemon/root implementations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosDaemonChallenge {
    pub schema: String,
    pub nonce: String,
    pub action_id: String,
    pub target_hash: String,
    pub intent_digest: String,
    pub expires_at_unix: i64,
    pub daemon_key_id: String,
    pub signature: String,
}

/// Root response bound to every field of a daemon challenge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosRootChallengeResponse {
    pub schema: String,
    pub challenge_hash: String,
    pub action_id: String,
    pub target_hash: String,
    pub intent_digest: String,
    pub receipt_hash: String,
    pub expires_at_unix: i64,
    pub root_key_id: String,
    pub signature: String,
}

fn default_receipt_limit() -> u32 {
    100
}

fn default_receipt_keep_latest() -> u32 {
    100
}

#[derive(Debug, Clone, Deserialize)]
pub struct CustosReceiptListParams {
    #[serde(default = "default_receipt_limit")]
    pub limit: u32,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustosReceiptListResult {
    pub receipts: Vec<CustosActionReceipt>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CustosReceiptPruneParams {
    pub older_than_days: u32,
    #[serde(default = "default_receipt_keep_latest")]
    pub keep_latest: u32,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustosReceiptPruneResult {
    pub candidates: u64,
    pub deleted: u64,
    #[serde(default)]
    pub mirror_pending: u64,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustosReceiptMirrorStatus {
    pub mirror_present: bool,
    pub mirror_valid: bool,
    pub manifest_stale: bool,
    pub records: u64,
    pub tombstones: u64,
    pub head_hash: Option<String>,
    pub db_receipts: u64,
    pub db_tombstones: u64,
    pub pending_tombstones: u64,
    pub drift: u64,
    pub issues: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CustosReceiptReconcileParams {
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosReceiptEraseParams {
    pub intent_id: String,
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosReceiptCompactParams {
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosReceiptTombstone {
    pub intent_id: String,
    pub erased_at_unix: i64,
    pub reason: String,
    pub content_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosReceiptBundle {
    pub schema: String,
    pub exported_at_unix: i64,
    pub receipts: Vec<CustosActionReceipt>,
    pub tombstones: Vec<CustosReceiptTombstone>,
    pub content_sha256: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosReceiptBundleExportParams {
    #[serde(default = "default_bundle_limit")]
    pub limit: u32,
}

fn default_bundle_limit() -> u32 {
    1000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustosReceiptBundleExportResult {
    pub bundle: CustosReceiptBundle,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosReceiptBundleImportParams {
    pub bundle: CustosReceiptBundle,
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustosReceiptBundleImportResult {
    pub bundle_sha256: String,
    pub receipts: u64,
    pub tombstones: u64,
    pub imported: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustosImportedReceiptBundleInfo {
    pub bundle_sha256: String,
    pub imported_at: String,
    pub exported_at_unix: i64,
    pub receipts: u64,
    pub tombstones: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosImportedReceiptBundleListParams {
    #[serde(default = "default_receipt_limit")]
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustosImportedReceiptBundleListResult {
    pub bundles: Vec<CustosImportedReceiptBundleInfo>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosImportedReceiptBundlePruneParams {
    pub older_than_days: u32,
    #[serde(default = "default_receipt_keep_latest")]
    pub keep_latest: u32,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustosImportedReceiptBundlePruneResult {
    pub candidates: u64,
    pub deleted: u64,
    pub dry_run: bool,
}

impl CustosReceiptBundle {
    pub fn message(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut unsigned = self.clone();
        unsigned.content_sha256.clear();
        let body = canonical_action_json(&unsigned)?;
        let mut message = Vec::with_capacity(RECEIPT_BUNDLE_SIGNATURE_DOMAIN.len() + body.len());
        message.extend_from_slice(RECEIPT_BUNDLE_SIGNATURE_DOMAIN);
        message.extend_from_slice(&body);
        Ok(message)
    }

    pub fn content_hash(&self) -> Result<String, serde_json::Error> {
        let message = self.message()?;
        Ok(sha256_hex(&message))
    }

    pub fn is_compatible(&self) -> bool {
        self.schema == RECEIPT_BUNDLE_SCHEMA
            && self.receipts.len() <= 5000
            && self.tombstones.len() <= 5000
            && self.receipts.iter().all(|receipt| {
                !receipt.intent_id.is_empty()
                    && receipt.target_hash.len() == 64
                    && matches!(
                        receipt.status.as_str(),
                        ACTION_STATUS_REQUESTED
                            | ACTION_STATUS_APPLIED
                            | ACTION_STATUS_POSTCONDITION_FAILED
                    )
            })
            && self.tombstones.iter().all(|tombstone| {
                !tombstone.intent_id.is_empty() && tombstone.content_sha256.len() == 64
            })
            && !self.content_sha256.is_empty()
    }

    pub fn verify_content_hash(&self) -> bool {
        self.is_compatible()
            && self
                .content_hash()
                .is_ok_and(|hash| hash == self.content_sha256)
    }
}

/// Bounded daemon receipt. It contains no lease token, daemon discovery token,
/// install seed, or signature body. Session actions leave `lease_id` empty and
/// `generation` zero; `postcondition` is the honest observation label
/// (`pause_requested`, `preempt_requested`, `preempted`, or a terminal status).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustosActionReceipt {
    pub schema: String,
    pub action_id: String,
    pub intent_id: String,
    pub target_hash: String,
    pub session_id: String,
    /// Exact target kind for non-lease actions. Older receipts omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_kind: Option<String>,
    /// Exact target reference for non-lease actions (task id or session id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_ref: Option<String>,
    pub lease_id: String,
    pub generation: u64,
    pub status: String,
    pub replayed: bool,
    pub applied_at_unix: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_at_unix: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postcondition: Option<String>,
}

impl CustosActionReceipt {
    pub fn is_applied(&self) -> bool {
        self.status == ACTION_STATUS_APPLIED
    }

    pub fn is_requested(&self) -> bool {
        self.status == ACTION_STATUS_REQUESTED
    }

    pub fn new(
        target: &RuntimeLeaseTarget,
        target_hash: &str,
        intent_id: &str,
        applied_at_unix: i64,
    ) -> Self {
        Self {
            schema: ACTION_RECEIPT_SCHEMA.to_string(),
            action_id: CUSTOS_ACTION_RPR_01.to_string(),
            intent_id: intent_id.to_string(),
            target_hash: target_hash.to_string(),
            session_id: target.session_id.clone(),
            target_kind: None,
            target_ref: None,
            lease_id: target.lease_id.clone(),
            generation: target.generation,
            status: ACTION_STATUS_APPLIED.to_string(),
            replayed: false,
            applied_at_unix,
            failed_at_unix: None,
            postcondition: None,
        }
    }

    /// Build a cooperative session-action receipt. `status` is `requested` or
    /// `applied`; the caller must only pass `applied` for an observed
    /// postcondition.
    #[allow(clippy::too_many_arguments)]
    pub fn new_session(
        target: &SessionTarget,
        action_id: &str,
        target_hash: &str,
        intent_id: &str,
        status: &str,
        postcondition: &str,
        applied_at_unix: i64,
    ) -> Self {
        Self {
            schema: ACTION_RECEIPT_SCHEMA.to_string(),
            action_id: action_id.to_string(),
            intent_id: intent_id.to_string(),
            target_hash: target_hash.to_string(),
            session_id: target.session_id.clone(),
            target_kind: Some("session".to_string()),
            target_ref: Some(target.session_id.clone()),
            lease_id: String::new(),
            generation: 0,
            status: status.to_string(),
            replayed: false,
            applied_at_unix,
            failed_at_unix: None,
            postcondition: Some(postcondition.to_string()),
        }
    }

    /// Build an `RPR-02` receipt for one released stale plan-task claim.
    pub fn new_plan_task(
        target: &PlanTaskClaimTarget,
        target_hash: &str,
        intent_id: &str,
        status: &str,
        postcondition: &str,
        applied_at_unix: i64,
    ) -> Self {
        Self {
            schema: ACTION_RECEIPT_SCHEMA.to_string(),
            action_id: CUSTOS_ACTION_RPR_02.to_string(),
            intent_id: intent_id.to_string(),
            target_hash: target_hash.to_string(),
            session_id: target.session_id.clone(),
            target_kind: Some("plan_task_claim".to_string()),
            target_ref: Some(target.task_id.clone()),
            lease_id: String::new(),
            generation: 0,
            status: status.to_string(),
            replayed: false,
            applied_at_unix,
            failed_at_unix: None,
            postcondition: Some(postcondition.to_string()),
        }
    }

    /// Build a receipt for any non-lease action with explicit target metadata.
    #[allow(clippy::too_many_arguments)]
    pub fn new_scoped(
        session_id: &str,
        target_kind: &str,
        target_ref: Option<&str>,
        action_id: &str,
        target_hash: &str,
        intent_id: &str,
        status: &str,
        postcondition: &str,
        applied_at_unix: i64,
    ) -> Self {
        Self {
            schema: ACTION_RECEIPT_SCHEMA.to_string(),
            action_id: action_id.to_string(),
            intent_id: intent_id.to_string(),
            target_hash: target_hash.to_string(),
            session_id: session_id.to_string(),
            target_kind: Some(target_kind.to_string()),
            target_ref: target_ref.map(str::to_string),
            lease_id: String::new(),
            generation: 0,
            status: status.to_string(),
            replayed: false,
            applied_at_unix,
            failed_at_unix: None,
            postcondition: Some(postcondition.to_string()),
        }
    }

    /// Build an `RPR-07` receipt for one supervised process restart request.
    pub fn new_process(
        target: &SupervisedProcessTarget,
        target_hash: &str,
        intent_id: &str,
        status: &str,
        postcondition: &str,
        applied_at_unix: i64,
    ) -> Self {
        Self::new_scoped(
            &target.session_id,
            "supervised_process",
            Some(&target.process_id),
            CUSTOS_ACTION_RPR_07,
            target_hash,
            intent_id,
            status,
            postcondition,
            applied_at_unix,
        )
    }

    pub fn mark_postcondition_failed(&mut self, failed_at_unix: i64) {
        self.status = ACTION_STATUS_POSTCONDITION_FAILED.to_string();
        self.failed_at_unix = Some(failed_at_unix);
    }
}

/// Install-key id. This is the same derivation used by the root marker/key code
/// (`ed25519:` plus the first 32 hex characters of SHA-256).
pub fn action_install_key_id(public_key: &[u8; 32]) -> String {
    let digest = Sha256::digest(public_key);
    let hex = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("ed25519:{}", &hex[..32])
}

/// Action-bound canonical target hash. Including the action id prevents a target
/// commitment from being reused by a different action.
pub fn action_target_hash(
    action_id: &str,
    target: &RuntimeLeaseTarget,
) -> Result<String, serde_json::Error> {
    let body = canonical_action_json(target)?;
    Ok(hash_action_target_body(
        ACTION_TARGET_DOMAIN,
        action_id,
        &body,
    ))
}

/// Action-bound commitment for a cooperative session target. The session
/// domain is distinct from the runtime-lease domain so the two commitments can
/// never be confused even before the action id is considered.
pub fn action_session_target_hash(
    action_id: &str,
    target: &SessionTarget,
) -> Result<String, serde_json::Error> {
    let body = canonical_action_json(target)?;
    Ok(hash_action_target_body(
        ACTION_SESSION_TARGET_DOMAIN,
        action_id,
        &body,
    ))
}

/// Action-bound commitment for an exact stale plan-task claim. The claim
/// domain is distinct from both the runtime-lease and session domains.
pub fn action_plan_task_target_hash(
    action_id: &str,
    target: &PlanTaskClaimTarget,
) -> Result<String, serde_json::Error> {
    let body = canonical_action_json(target)?;
    Ok(hash_action_target_body(
        ACTION_PLAN_TASK_TARGET_DOMAIN,
        action_id,
        &body,
    ))
}

/// Action-bound commitment for one exact supervised process.
pub fn action_process_target_hash(
    action_id: &str,
    target: &SupervisedProcessTarget,
) -> Result<String, serde_json::Error> {
    let body = canonical_action_json(target)?;
    Ok(hash_action_target_body(
        ACTION_PROCESS_TARGET_DOMAIN,
        action_id,
        &body,
    ))
}

/// Action-bound commitment for one exact durable session run.
pub fn action_session_run_target_hash(
    action_id: &str,
    target: &SessionRunTarget,
) -> Result<String, serde_json::Error> {
    let body = canonical_action_json(target)?;
    Ok(hash_action_target_body(
        ACTION_SESSION_RUN_TARGET_DOMAIN,
        action_id,
        &body,
    ))
}

/// Action-bound commitment for one exact plan-task retry.
pub fn action_plan_task_retry_target_hash(
    action_id: &str,
    target: &PlanTaskRetryTarget,
) -> Result<String, serde_json::Error> {
    let body = canonical_action_json(target)?;
    Ok(hash_action_target_body(
        ACTION_PLAN_TASK_RETRY_TARGET_DOMAIN,
        action_id,
        &body,
    ))
}

/// Action-bound commitment for one exact GUI lease.
pub fn action_gui_lease_target_hash(
    action_id: &str,
    target: &GuiLeaseTarget,
) -> Result<String, serde_json::Error> {
    let body = canonical_action_json(target)?;
    Ok(hash_action_target_body(
        ACTION_GUI_LEASE_TARGET_DOMAIN,
        action_id,
        &body,
    ))
}

/// Action-bound commitment for one exact worktree quarantine.
pub fn action_worktree_target_hash(
    action_id: &str,
    target: &WorktreeQuarantineTarget,
) -> Result<String, serde_json::Error> {
    let body = canonical_action_json(target)?;
    Ok(hash_action_target_body(
        ACTION_WORKTREE_TARGET_DOMAIN,
        action_id,
        &body,
    ))
}

/// Action-bound commitment for one exact merge-entry quarantine.
pub fn action_merge_entry_target_hash(
    action_id: &str,
    target: &MergeEntryQuarantineTarget,
) -> Result<String, serde_json::Error> {
    let body = canonical_action_json(target)?;
    Ok(hash_action_target_body(
        ACTION_MERGE_ENTRY_TARGET_DOMAIN,
        action_id,
        &body,
    ))
}

/// Action-bound commitment for one exact project dispatch freeze.
pub fn action_project_dispatch_target_hash(
    action_id: &str,
    target: &ProjectDispatchTarget,
) -> Result<String, serde_json::Error> {
    let body = canonical_action_json(target)?;
    Ok(hash_action_target_body(
        ACTION_PROJECT_DISPATCH_TARGET_DOMAIN,
        action_id,
        &body,
    ))
}

fn hash_action_target_body(domain: &[u8], action_id: &str, body: &[u8]) -> String {
    let mut message = Vec::with_capacity(domain.len() + action_id.len() + 1 + body.len());
    message.extend_from_slice(domain);
    message.extend_from_slice(action_id.as_bytes());
    message.push(0);
    message.extend_from_slice(body);
    sha256_hex(&message)
}

/// Deterministic canonical JSON for signatures and commitments: sorted object
/// keys, no insignificant whitespace, array order preserved.
pub fn canonical_action_json<T: Serialize>(value: &T) -> Result<Vec<u8>, serde_json::Error> {
    let value = serde_json::to_value(value)?;
    let mut out = Vec::new();
    write_canonical_value(&value, &mut out);
    Ok(out)
}

fn write_canonical_value(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(number) => out.extend_from_slice(number.to_string().as_bytes()),
        Value::String(text) => {
            if let Ok(encoded) = serde_json::to_string(text) {
                out.extend_from_slice(encoded.as_bytes());
            }
        }
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_canonical_value(item, out);
            }
            out.push(b']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_unstable();
            out.push(b'{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                if let Ok(encoded) = serde_json::to_string(key) {
                    out.extend_from_slice(encoded.as_bytes());
                }
                out.push(b':');
                if let Some(item) = map.get(key) {
                    write_canonical_value(item, out);
                }
            }
            out.push(b'}');
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
}

#[cfg(test)]
mod test_suite;
