//! Shared CUSTOS product-mode and gate types.
//!
//! Observer is the default read-only surface. Advanced is a local root-owned
//! guardian (ADR-0247). The gate types are pure data and do not grant
//! authority. The only IO here is the read-only Advanced marker reader, which
//! refuses anything that is not a regular, root-owned, non-group/other-writable
//! file. A valid marker selects a product tier; it never approves approvals,
//! widens sandbox/write scope, bypasses Verifier/Integrator/budget/capacity, or
//! enables an Advanced action.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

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
}

impl CustosGateDecision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::RequireObserverAcknowledgement => "require_observer_acknowledgement",
            Self::RequireAdvanced => "require_advanced",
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

/// Read-only description of the root-owned Advanced marker. Signature
/// verification is the root crate's responsibility; this type only carries the
/// bounded public fields used by the Observer/status surface.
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
    #[serde(default)]
    pub signature: Option<String>,
}

pub const ADVANCED_MARKER_SCHEMA: &str = "verlinpark.custos_advanced/v1";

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
/// Advanced; every other outcome is Observer.
pub fn detect_tier_at(path: &Path, require_root_owner: bool) -> CustosTier {
    match read_advanced_marker(path, require_root_owner) {
        Some(marker) if marker.is_compatible() => CustosTier::Advanced,
        _ => CustosTier::Observer,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_is_observer_safe_and_bounded() {
        let policy = ProjectCustosPolicy::default();
        assert!(!policy.high_value);
        assert!(!policy.observer_unattended_ack);
        assert_eq!(policy.large_plan_threshold, 25);
        assert!(policy.validate().is_ok());
        assert!(!policy.is_large_plan(25));
        assert!(policy.is_large_plan(26));
        assert!(
            ProjectCustosPolicy {
                large_plan_threshold: 0,
                ..ProjectCustosPolicy::default()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn advanced_marker_requires_all_public_fields() {
        let marker = CustosAdvancedMarker {
            schema: ADVANCED_MARKER_SCHEMA.into(),
            install_id: "install".into(),
            build_hash: "build".into(),
            charter_hash: "charter".into(),
            root_key_id: "key".into(),
            created_at: "2026-11-29T00:00:00Z".into(),
            tier: Some("advanced".into()),
            epoch: Some(1),
            installed_at_unix: Some(1_764_460_800),
            signature: None,
        };
        assert!(marker.is_compatible());
        let mut broken = marker;
        broken.charter_hash.clear();
        assert!(!broken.is_compatible());
    }

    #[test]
    fn advanced_allows_all_risk_reasons() {
        for reason in [
            CustosGateReason::Unattended,
            CustosGateReason::SchedulerAutoDispatch,
            CustosGateReason::LargePlan,
            CustosGateReason::HighValueProject,
        ] {
            let gate = evaluate(
                CustosTier::Advanced,
                &ProjectCustosPolicy::default(),
                reason,
            );
            assert!(gate.allowed(), "{reason:?}: {gate:?}");
        }
    }

    #[test]
    fn observer_requires_advanced_for_high_value_even_with_ack() {
        let policy = ProjectCustosPolicy {
            high_value: true,
            observer_unattended_ack: true,
            ..ProjectCustosPolicy::default()
        };
        let gate = evaluate(
            CustosTier::Observer,
            &policy,
            CustosGateReason::HighValueProject,
        );
        assert_eq!(gate.decision, CustosGateDecision::RequireAdvanced);
        assert_eq!(gate_code(gate.decision), Some(CUSTOS_ADVANCED_REQUIRED));
        assert!(!gate.allowed());
    }

    #[test]
    fn observer_requires_ack_for_risky_work_then_allows_it() {
        for reason in [
            CustosGateReason::Unattended,
            CustosGateReason::SchedulerAutoDispatch,
            CustosGateReason::LargePlan,
        ] {
            let gate = evaluate(
                CustosTier::Observer,
                &ProjectCustosPolicy::default(),
                reason,
            );
            assert_eq!(
                gate.decision,
                CustosGateDecision::RequireObserverAcknowledgement,
                "{reason:?}"
            );
            assert_eq!(gate_code(gate.decision), Some(CUSTOS_OBSERVER_ACK_REQUIRED));
            assert!(!gate.allowed());
        }

        let acknowledged = ProjectCustosPolicy {
            observer_unattended_ack: true,
            ..ProjectCustosPolicy::default()
        };
        for reason in [
            CustosGateReason::Unattended,
            CustosGateReason::SchedulerAutoDispatch,
            CustosGateReason::LargePlan,
        ] {
            let gate = evaluate(CustosTier::Observer, &acknowledged, reason);
            assert!(gate.allowed(), "{reason:?}: {gate:?}");
        }
    }

    #[test]
    fn plan_threshold_is_strictly_greater_than() {
        let policy = ProjectCustosPolicy::default(); // threshold 25
        assert!(evaluate_plan(CustosTier::Observer, &policy, 25).is_none());
        let gate = evaluate_plan(CustosTier::Observer, &policy, 26).unwrap();
        assert_eq!(
            gate.decision,
            CustosGateDecision::RequireObserverAcknowledgement
        );
    }

    #[test]
    fn reason_applicability_comes_from_the_project_policy() {
        let policy = ProjectCustosPolicy::default();
        assert!(!gate_applies(
            &policy,
            CustosGateReason::HighValueProject,
            1
        ));
        assert!(!gate_applies(&policy, CustosGateReason::LargePlan, 25));
        assert!(gate_applies(&policy, CustosGateReason::LargePlan, 26));
        assert!(gate_applies(
            &policy,
            CustosGateReason::SchedulerAutoDispatch,
            1
        ));
        let high_value = ProjectCustosPolicy {
            high_value: true,
            ..ProjectCustosPolicy::default()
        };
        assert!(gate_applies(
            &high_value,
            CustosGateReason::HighValueProject,
            1
        ));
    }

    #[test]
    fn gate_matrix_is_fixed_and_bounded_and_non_applicable_rows_allow() {
        let policy = ProjectCustosPolicy::default();
        let matrix = gate_matrix(CustosTier::Observer, &policy);
        assert_eq!(matrix.len(), 4);
        assert_eq!(matrix[0].reason, "unattended");
        assert!(matrix[0].applies);
        // Default project is not high-value: explicit allow, no false block.
        assert!(!matrix[3].applies);
        assert_eq!(matrix[3].decision, "allow");
        assert!(matrix[3].code.is_none());

        // A small plan is not a false LargePlan block.
        let small = gate_matrix_for_task_count(CustosTier::Observer, &policy, 5);
        assert!(!small[2].applies);
        assert_eq!(small[2].decision, "allow");
        assert!(small[2].code.is_none());

        // A high-value project still reports the real Advanced requirement.
        let high_value = ProjectCustosPolicy {
            high_value: true,
            ..policy
        };
        let matrix = gate_matrix(CustosTier::Observer, &high_value);
        assert!(matrix[3].applies);
        assert_eq!(matrix[3].decision, "require_advanced");
        assert_eq!(matrix[3].code.as_deref(), Some(CUSTOS_ADVANCED_REQUIRED));
    }

    #[test]
    fn marker_metadata_rejects_owner_mode_and_oversize() {
        assert!(advanced_marker_metadata_valid(
            true, false, 100, 0, 0o644, true
        ));
        assert!(!advanced_marker_metadata_valid(
            true, false, 100, 501, 0o644, true
        ));
        // Injected owner is ignored only when root ownership is not required.
        assert!(advanced_marker_metadata_valid(
            true, false, 100, 501, 0o644, false
        ));
        assert!(!advanced_marker_metadata_valid(
            true, false, 100, 0, 0o666, true
        ));
        assert!(!advanced_marker_metadata_valid(
            true, false, 100, 0, 0o664, false
        ));
        assert!(!advanced_marker_metadata_valid(
            false, false, 100, 0, 0o644, true
        ));
        assert!(!advanced_marker_metadata_valid(
            true, true, 100, 0, 0o644, true
        ));
        assert!(!advanced_marker_metadata_valid(
            true,
            false,
            MAX_ADVANCED_MARKER_BYTES + 1,
            0,
            0o644,
            true
        ));
    }

    fn test_marker() -> CustosAdvancedMarker {
        CustosAdvancedMarker {
            schema: ADVANCED_MARKER_SCHEMA.into(),
            install_id: "install".into(),
            build_hash: "build".into(),
            charter_hash: "charter".into(),
            root_key_id: "key".into(),
            created_at: "2026-11-29T00:00:00Z".into(),
            tier: Some("advanced".into()),
            epoch: Some(1),
            installed_at_unix: Some(1_764_460_800),
            signature: None,
        }
    }

    fn temp_marker_path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("vp-protocol-custos-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn marker_reader_accepts_a_valid_regular_file() {
        let dir = temp_marker_path();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("advanced.json");
        std::fs::write(&path, serde_json::to_vec(&test_marker()).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        assert_eq!(detect_tier_at(&path, false), CustosTier::Advanced);
        assert!(read_advanced_marker(&path, false).is_some());
        // A non-root-owned file is not Advanced in production mode.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let uid = std::fs::metadata(&path).unwrap().uid();
            if uid != 0 {
                assert_eq!(detect_tier_at(&path, true), CustosTier::Observer);
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn marker_reader_rejects_symlink_malformed_and_writable_files() {
        let dir = temp_marker_path();
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target.json");
        std::fs::write(&target, serde_json::to_vec(&test_marker()).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let symlink = dir.join("advanced.json");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, &symlink).unwrap();
            assert!(read_advanced_marker(&symlink, false).is_none());
            std::fs::remove_file(&symlink).unwrap();
        }

        std::fs::write(&symlink, b"{not-json").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&symlink, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        assert!(read_advanced_marker(&symlink, false).is_none());

        std::fs::write(&symlink, serde_json::to_vec(&test_marker()).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&symlink, std::fs::Permissions::from_mode(0o666)).unwrap();
        }
        assert!(read_advanced_marker(&symlink, false).is_none());

        // A syntactically valid marker over the size cap is still refused.
        let mut oversized = serde_json::to_vec(&test_marker()).unwrap();
        oversized.resize(MAX_ADVANCED_MARKER_BYTES as usize + 1, b' ');
        std::fs::write(&symlink, oversized).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&symlink, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        assert!(read_advanced_marker(&symlink, false).is_none());

        std::fs::remove_file(&symlink).unwrap();
        std::fs::create_dir(&symlink).unwrap();
        assert!(read_advanced_marker(&symlink, false).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
