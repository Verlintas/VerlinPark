//! Deterministic CUSTOS Observer/Advanced admission guard.
//!
//! The daemon owns state and enforcement. This module is the only place that
//! combines the root-owned Advanced marker with a project's
//! [`ProjectCustosPolicy`] and the shared gate matrix. It never approves an
//! approval, widens a sandbox/write scope/contract, bypasses Verifier,
//! Integrator, capacity, budget, effect, or gate policy, or changes a model
//! route. A valid Advanced marker only skips this CUSTOS gate.
//!
//! The marker is read on demand. Tests inject a temp marker path with
//! `require_root_owner=false`; production uses
//! `/Library/Application Support/VerlinParkCustos/public/advanced.json` and
//! requires a regular root-owned file that is not group/other writable.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::Value;
use vp_protocol::custos::{
    CustosGate, CustosGateDecision, CustosGateReason, CustosTier, ProjectCustosPolicy,
    ProjectCustosStatusResult, advanced_marker_path, evaluate_applicable, gate_code, gate_matrix,
    read_advanced_marker,
};
use vp_store::Store;

pub const CUSTOS_ADVANCED_REQUIRED: &str = vp_protocol::custos::CUSTOS_ADVANCED_REQUIRED;
pub const CUSTOS_OBSERVER_ACK_REQUIRED: &str = vp_protocol::custos::CUSTOS_OBSERVER_ACK_REQUIRED;
pub const CUSTOS_PROJECT_DISPATCH_FROZEN: &str =
    vp_protocol::custos::CUSTOS_PROJECT_DISPATCH_FROZEN;
/// Reserved for the future Advanced safe-mode surface. This slice never emits
/// it and never treats it as an allow.
pub const CUSTOS_SAFE_MODE: &str = vp_protocol::custos::CUSTOS_SAFE_MODE;
/// Internal scheduler-record code for an unreadable policy/store. It fails
/// closed but is not a gate decision and never reaches the typed RPC surface.
pub const CUSTOS_GATE_UNAVAILABLE: &str = "CUSTOS_GATE_UNAVAILABLE";

/// Typed, bounded gate failure. The code is stable; the message is advisory.
#[derive(Debug, Clone)]
pub struct CustosGateError {
    pub code: &'static str,
    pub gate: CustosGate,
    pub project_id: String,
    pub task_count: usize,
}

impl CustosGateError {
    pub fn data(&self) -> Value {
        let hint = match self.code {
            CUSTOS_ADVANCED_REQUIRED => {
                "install CUSTOS Advanced; Observer acknowledgement cannot allow high-value work"
            }
            CUSTOS_OBSERVER_ACK_REQUIRED => {
                "install CUSTOS Advanced or explicitly acknowledge CUSTOS Observer for this project"
            }
            _ => "inspect the CUSTOS status; no automatic approval is available",
        };
        serde_json::json!({
            "code": self.code,
            "project_id": self.project_id,
            "tier": self.gate.tier.as_str(),
            "reason": self.gate.reason.as_str(),
            "decision": self.gate.decision.as_str(),
            "task_count": self.task_count,
            "retryable": false,
            "hint": hint,
        })
    }
}

impl std::fmt::Display for CustosGateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "error[{}] {} (project {}, reason {})",
            self.code,
            self.gate.message,
            self.project_id,
            self.gate.reason.as_str()
        )
    }
}

impl std::error::Error for CustosGateError {}

/// Read-only marker reader plus gate evaluation. Cloning is cheap and reads
/// the marker file again rather than caching a stale tier.
#[derive(Debug, Clone)]
pub struct CustosGuard {
    marker_path: PathBuf,
    require_root_owner: bool,
    verify_signature: bool,
    require_quorum: bool,
}

impl Default for CustosGuard {
    fn default() -> Self {
        Self::production()
    }
}

/// True when a guard configuration may be used. Verified root-owned guards are
/// always allowed; test overrides (unsigned quorum-free fixtures or
/// non-root-owner paths) are compiled into debug/test builds only. Release
/// builds fail closed instead of accepting an injected guard from a future
/// production call path.
fn guard_override_allowed(
    require_root_owner: bool,
    verify_signature: bool,
    debug_build: bool,
) -> bool {
    debug_build || (require_root_owner && verify_signature)
}

impl CustosGuard {
    /// Production guard: canonical root-owned marker and root-owner checks.
    pub fn production() -> Self {
        Self::at(advanced_marker_path(), true)
    }

    /// Inject a marker path. The marker signature is verified against the
    /// sibling install public key. Tests that inject an unsigned fixture use
    /// [`Self::at_unverified`]; production callers must keep the root-owner
    /// requirement. Non-root-owner fixtures are rejected in release builds.
    pub fn at(path: impl Into<PathBuf>, require_root_owner: bool) -> Self {
        assert!(
            guard_override_allowed(require_root_owner, true, cfg!(debug_assertions)),
            "CUSTOS non-root-owner marker path is a test-only override and is disabled in release builds"
        );
        Self {
            marker_path: path.into(),
            require_root_owner,
            verify_signature: true,
            require_quorum: true,
        }
    }

    /// Test-only constructor that skips marker signature verification. It is
    /// explicit so an unsigned fixture cannot be mistaken for production
    /// authority, and release builds panic instead of accepting it.
    #[doc(hidden)]
    pub fn at_unverified(path: impl Into<PathBuf>, require_root_owner: bool) -> Self {
        assert!(
            guard_override_allowed(require_root_owner, false, cfg!(debug_assertions)),
            "CustosGuard::at_unverified is a test-only constructor and is disabled in release builds"
        );
        let path = path.into();
        assert!(
            path != advanced_marker_path(),
            "CustosGuard::at_unverified must not target the canonical production marker"
        );
        Self {
            marker_path: path,
            require_root_owner,
            verify_signature: false,
            require_quorum: false,
        }
    }

    /// Report whether this guard uses a test-only override (unsigned or
    /// non-root-owner). Release builds reject such guards fail closed in
    /// [`Self::current_tier`] and [`Self::marker`].
    pub fn is_test_override(&self) -> bool {
        !self.verify_signature || !self.require_root_owner
    }

    /// Assert this guard is safe to install on a live Engine. Test overrides
    /// are accepted only in debug/test builds; release builds fail closed.
    /// Engine guard setters are expected to call this before replacing the
    /// production guard.
    pub fn assert_injectable(&self) {
        let allowed = guard_override_allowed(
            self.require_root_owner,
            self.verify_signature,
            cfg!(debug_assertions),
        );
        assert!(
            allowed,
            "CUSTOS test-only guard override cannot be installed in a release build"
        );
    }

    fn overrides_allowed_in_this_build(&self) -> bool {
        guard_override_allowed(
            self.require_root_owner,
            self.verify_signature,
            cfg!(debug_assertions),
        )
    }

    pub fn marker_path(&self) -> &Path {
        &self.marker_path
    }

    /// Public keys published next to the marker by the root action executor:
    /// `<marker-parent>/keys/install.pub`. Deriving this from the marker path
    /// keeps test injection and the production `/Library` layout identical.
    pub fn public_keys_dir(&self) -> PathBuf {
        self.marker_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("keys")
    }

    pub fn install_public_key_path(&self) -> PathBuf {
        self.public_keys_dir().join("install.pub")
    }

    pub fn require_root_owner(&self) -> bool {
        self.require_root_owner
    }

    pub fn verifies_signature(&self) -> bool {
        self.verify_signature
    }

    pub fn requires_quorum(&self) -> bool {
        self.require_quorum
    }

    /// Current tier. A missing, invalid, or unsigned marker is Observer; there
    /// is no cached tier and no implicit Advanced fallback.
    pub fn current_tier(&self) -> CustosTier {
        if !self.overrides_allowed_in_this_build() {
            return CustosTier::Observer;
        }
        if self.verify_signature {
            vp_protocol::custos::detect_verified_tier_at(&self.marker_path, self.require_root_owner)
        } else {
            vp_protocol::custos::detect_tier_at(&self.marker_path, self.require_root_owner)
        }
    }

    pub fn marker(&self) -> Option<vp_protocol::custos::CustosAdvancedMarker> {
        if !self.overrides_allowed_in_this_build() {
            return None;
        }
        if self.verify_signature {
            vp_protocol::custos::read_verified_advanced_marker(
                &self.marker_path,
                self.require_root_owner,
            )
        } else {
            read_advanced_marker(&self.marker_path, self.require_root_owner)
        }
    }

    /// Evaluate one reason for one project policy. Reasons that do not apply
    /// (a non-high-value project, a plan at/below the threshold) return an
    /// explicit allow that is not a policy guarantee.
    pub fn evaluate(
        &self,
        project_id: &str,
        policy: &ProjectCustosPolicy,
        reason: CustosGateReason,
        task_count: usize,
    ) -> Result<CustosGate, CustosGateError> {
        let gate = self.gate(policy, reason, task_count);
        if gate.allowed() {
            return Ok(gate);
        }
        let code = gate_code(gate.decision).unwrap_or(CUSTOS_SAFE_MODE);
        Err(CustosGateError {
            code,
            gate,
            project_id: project_id.to_string(),
            task_count,
        })
    }

    /// Pure gate for status/preview surfaces; never returns an error.
    pub fn gate(
        &self,
        policy: &ProjectCustosPolicy,
        reason: CustosGateReason,
        task_count: usize,
    ) -> CustosGate {
        let (_, gate) = evaluate_applicable(self.current_tier(), policy, reason, task_count);
        gate
    }

    /// Project dispatch/admission is frozen by an active CUSTOS containment.
    /// This is checked independently of the tier/policy matrix.
    pub fn ensure_dispatch_allowed(&self, store: &Store, project_id: &str) -> Result<()> {
        if let Some(block) = store.active_custos_daemon_containment()? {
            return Err(self
                .containment_error(
                    project_id,
                    CUSTOS_SAFE_MODE,
                    format!(
                        "daemon safe mode rejects new dispatch/admission: {}",
                        block.reason
                    ),
                )
                .into());
        }
        let Some(block) = store.active_custos_project_containment(project_id)? else {
            return Ok(());
        };
        let (code, message) =
            if block.mode == vp_protocol::custos::PROJECT_CONTAINMENT_MODE_SAFE_MODE {
                (
                    CUSTOS_SAFE_MODE,
                    format!(
                        "project safe mode rejects new dispatch/admission: {}",
                        block.reason
                    ),
                )
            } else {
                (
                    CUSTOS_PROJECT_DISPATCH_FROZEN,
                    format!("project dispatch is frozen by CUSTOS: {}", block.reason),
                )
            };
        Err(self.containment_error(project_id, code, message).into())
    }

    fn containment_error(
        &self,
        project_id: &str,
        code: &'static str,
        message: String,
    ) -> CustosGateError {
        CustosGateError {
            code,
            gate: CustosGate {
                decision: CustosGateDecision::Deny,
                tier: self.current_tier(),
                reason: CustosGateReason::SchedulerAutoDispatch,
                message,
            },
            project_id: project_id.to_string(),
            task_count: 0,
        }
    }

    /// Load the project policy and enforce the gate. Missing policy rows use
    /// the safe default, not an implicit allow.
    pub fn ensure_project_allowed(
        &self,
        store: &Store,
        project_id: &str,
        reason: CustosGateReason,
        task_count: usize,
    ) -> Result<CustosGate> {
        self.ensure_dispatch_allowed(store, project_id)?;
        let (policy, _) = store.get_project_custos_policy_record(project_id)?;
        Ok(self.evaluate(project_id, &policy, reason, task_count)?)
    }

    /// Enforce every reason supplied by one call site. The first blocked reason
    /// fails the action; no later reason can widen an earlier failure.
    pub fn ensure_all_allowed(
        &self,
        store: &Store,
        project_id: &str,
        reasons: &[CustosGateReason],
        task_count: usize,
    ) -> Result<()> {
        self.ensure_dispatch_allowed(store, project_id)?;
        let (policy, _) = store.get_project_custos_policy_record(project_id)?;
        for reason in reasons {
            self.evaluate(project_id, &policy, *reason, task_count)?;
        }
        Ok(())
    }

    /// Bounded scheduler decision: `SchedulerAutoDispatch` first, then
    /// `HighValueProject`. The first blocked reason is reported; otherwise the
    /// final allow is reported. No marker signature or file content is shown.
    pub fn scheduler_gate(
        &self,
        policy: &ProjectCustosPolicy,
    ) -> vp_protocol::types::SchedulerCustosGate {
        let tier = self.current_tier();
        let mut last = None;
        for reason in [
            CustosGateReason::SchedulerAutoDispatch,
            CustosGateReason::HighValueProject,
        ] {
            let (_, gate) = evaluate_applicable(tier, policy, reason, 0);
            let row = vp_protocol::types::SchedulerCustosGate {
                tier: gate.tier.as_str().to_string(),
                reason: gate.reason.as_str().to_string(),
                decision: gate.decision.as_str().to_string(),
                code: gate_code(gate.decision).map(str::to_string),
                message: gate.message.clone(),
            };
            if !gate.allowed() {
                return row;
            }
            last = Some(row);
        }
        last.unwrap_or_else(|| vp_protocol::types::SchedulerCustosGate {
            tier: tier.as_str().to_string(),
            reason: CustosGateReason::SchedulerAutoDispatch.as_str().to_string(),
            decision: CustosGateDecision::Allow.as_str().to_string(),
            code: None,
            message: "CUSTOS auto-dispatch gate does not apply.".to_string(),
        })
    }

    /// Bounded read-only status for `project.custos.status`.
    pub fn status(
        &self,
        project_id: &str,
        policy: &ProjectCustosPolicy,
        policy_updated_at: Option<String>,
    ) -> ProjectCustosStatusResult {
        let marker = self.marker();
        let marker_valid = marker
            .as_ref()
            .is_some_and(vp_protocol::custos::CustosAdvancedMarker::is_compatible);
        let tier = if marker_valid {
            CustosTier::Advanced
        } else {
            CustosTier::Observer
        };
        let marker_present = fs::symlink_metadata(&self.marker_path).is_ok();
        let mut warnings = Vec::new();
        if marker_present && !marker_valid {
            warnings.push(
                "an Advanced marker exists but is not a valid root-owned compatible file"
                    .to_string(),
            );
        }
        ProjectCustosStatusResult {
            project_id: project_id.to_string(),
            tier,
            tier_label: tier.as_str().to_string(),
            policy: policy.clone(),
            policy_updated_at,
            marker_path: self.marker_path.to_string_lossy().to_string(),
            marker_require_root_owner: self.require_root_owner,
            marker_present,
            marker_valid,
            marker_install_id: marker.as_ref().map(|marker| marker.install_id.clone()),
            marker_created_at: marker.as_ref().map(|marker| marker.created_at.clone()),
            marker_epoch: marker.as_ref().and_then(|marker| marker.epoch),
            gates: gate_matrix(tier, policy),
            warnings,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use ring::signature::{Ed25519KeyPair, KeyPair as _};
    use std::io::Write;
    use vp_protocol::custos::{
        ADVANCED_MARKER_SCHEMA, CustosAdvancedMarker, action_install_key_id,
        advanced_marker_message,
    };
    use vp_store::Store;

    fn marker() -> CustosAdvancedMarker {
        CustosAdvancedMarker {
            schema: ADVANCED_MARKER_SCHEMA.into(),
            install_id: "install-test".into(),
            build_hash: "build-test".into(),
            charter_hash: "charter-test".into(),
            root_key_id: "root-key-test".into(),
            created_at: "2026-11-29T00:00:00Z".into(),
            tier: Some("advanced".into()),
            epoch: Some(7),
            installed_at_unix: Some(1_764_460_800),
            key_history_generation: 0,
            signature: Some("signature-not-authority".into()),
        }
    }

    fn write_marker(path: &Path, value: &CustosAdvancedMarker) {
        let mut file = fs::File::create(path).unwrap();
        file.write_all(&serde_json::to_vec(value).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }
    }

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("vp-core-custos-{}-{name}", uuid::Uuid::new_v4()))
    }

    fn signed_marker() -> (CustosAdvancedMarker, [u8; 32]) {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[5u8; 32]).unwrap();
        let key: [u8; 32] = pair.public_key().as_ref().try_into().unwrap();
        let mut marker = marker();
        marker.root_key_id = action_install_key_id(&key);
        let message = advanced_marker_message(&marker).unwrap();
        marker.signature = Some(BASE64.encode(pair.sign(&message).as_ref()));
        (marker, key)
    }

    fn write_signed_marker(dir: &Path) -> PathBuf {
        let keys = dir.join("keys");
        fs::create_dir_all(&keys).unwrap();
        let path = dir.join("advanced.json");
        let (marker, key) = signed_marker();
        write_marker(&path, &marker);
        fs::write(keys.join("install.pub"), key).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(keys.join("install.pub"), fs::Permissions::from_mode(0o644))
                .unwrap();
        }
        path
    }

    fn store() -> (tempfile::TempDir, Store, String) {
        let data = tempfile::TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(data.path().to_str().unwrap(), Some("custos guard"))
            .unwrap();
        (data, store, project.id)
    }

    #[test]
    fn missing_marker_is_observer_and_requires_ack() {
        let dir = temp_path("missing");
        fs::create_dir_all(&dir).unwrap();
        let guard = CustosGuard::at_unverified(dir.join("advanced.json"), false);
        assert_eq!(guard.current_tier(), CustosTier::Observer);
        let error = guard
            .evaluate(
                "p1",
                &ProjectCustosPolicy::default(),
                CustosGateReason::Unattended,
                0,
            )
            .unwrap_err();
        assert_eq!(error.code, CUSTOS_OBSERVER_ACK_REQUIRED);
        assert!(
            error
                .to_string()
                .contains("error[CUSTOS_OBSERVER_ACK_REQUIRED]")
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn advanced_marker_allows_every_reason() {
        let dir = temp_path("advanced");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("advanced.json");
        write_marker(&path, &marker());
        let guard = CustosGuard::at_unverified(&path, false);
        assert_eq!(guard.current_tier(), CustosTier::Advanced);
        for reason in [
            CustosGateReason::Unattended,
            CustosGateReason::SchedulerAutoDispatch,
            CustosGateReason::LargePlan,
            CustosGateReason::HighValueProject,
        ] {
            let policy = ProjectCustosPolicy {
                high_value: true,
                ..ProjectCustosPolicy::default()
            };
            let gate = guard.evaluate("p1", &policy, reason, 100).unwrap();
            assert!(gate.allowed(), "{reason:?}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn production_guard_requires_a_signed_marker_and_sibling_key() {
        let dir = temp_path("verified");
        fs::create_dir_all(&dir).unwrap();
        let path = write_signed_marker(&dir);
        let guard = CustosGuard::at(&path, false);
        assert!(guard.verifies_signature());
        assert_eq!(guard.current_tier(), CustosTier::Advanced);
        assert!(guard.marker().is_some());

        let mut tampered = guard.marker().unwrap();
        tampered.install_id = "other-install".into();
        write_marker(&path, &tampered);
        assert_eq!(guard.current_tier(), CustosTier::Observer);
        assert!(guard.marker().is_none());

        fs::remove_file(dir.join("keys/install.pub")).unwrap();
        let (marker, _) = signed_marker();
        write_marker(&path, &marker);
        assert_eq!(guard.current_tier(), CustosTier::Observer);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn observer_ack_allows_risky_work_but_never_high_value() {
        let dir = temp_path("ack");
        fs::create_dir_all(&dir).unwrap();
        let guard = CustosGuard::at_unverified(dir.join("advanced.json"), false);
        let acknowledged = ProjectCustosPolicy {
            observer_unattended_ack: true,
            observer_ack_at: Some("2026-11-29T00:00:00Z".into()),
            ..ProjectCustosPolicy::default()
        };
        for reason in [
            CustosGateReason::Unattended,
            CustosGateReason::SchedulerAutoDispatch,
            CustosGateReason::LargePlan,
        ] {
            assert!(
                guard.evaluate("p1", &acknowledged, reason, 100).is_ok(),
                "{reason:?}"
            );
        }
        let high_value = ProjectCustosPolicy {
            high_value: true,
            ..acknowledged.clone()
        };
        let error = guard
            .evaluate("p1", &high_value, CustosGateReason::HighValueProject, 1)
            .unwrap_err();
        assert_eq!(error.code, CUSTOS_ADVANCED_REQUIRED);
        // The default policy is not high-value, so the same reason is an
        // explicit non-applicable allow rather than a hidden approval.
        assert!(
            guard
                .evaluate("p1", &acknowledged, CustosGateReason::HighValueProject, 1,)
                .unwrap()
                .allowed()
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn large_plan_threshold_is_enforced() {
        let dir = temp_path("large");
        fs::create_dir_all(&dir).unwrap();
        let guard = CustosGuard::at_unverified(dir.join("advanced.json"), false);
        let policy = ProjectCustosPolicy::default();
        assert!(
            guard
                .evaluate("p1", &policy, CustosGateReason::LargePlan, 25)
                .is_ok()
        );
        let error = guard
            .evaluate("p1", &policy, CustosGateReason::LargePlan, 26)
            .unwrap_err();
        assert_eq!(error.code, CUSTOS_OBSERVER_ACK_REQUIRED);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn store_policy_is_loaded_and_missing_project_fails_closed() {
        let (_data, store, project_id) = store();
        let dir = temp_path("store");
        fs::create_dir_all(&dir).unwrap();
        let guard = CustosGuard::at_unverified(dir.join("advanced.json"), false);
        let error = guard
            .ensure_project_allowed(&store, &project_id, CustosGateReason::Unattended, 0)
            .unwrap_err();
        let typed = error
            .downcast_ref::<CustosGateError>()
            .expect("typed gate error");
        assert_eq!(typed.code, CUSTOS_OBSERVER_ACK_REQUIRED);

        store
            .set_project_custos_policy(
                &project_id,
                &ProjectCustosPolicy {
                    observer_unattended_ack: true,
                    ..ProjectCustosPolicy::default()
                },
            )
            .unwrap();
        assert!(
            guard
                .ensure_project_allowed(&store, &project_id, CustosGateReason::Unattended, 0)
                .is_ok()
        );
        assert!(
            guard
                .ensure_project_allowed(&store, "missing-project", CustosGateReason::Unattended, 0)
                .is_err()
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_only_guard_overrides_are_debug_build_only() {
        assert!(guard_override_allowed(true, true, false));
        assert!(!guard_override_allowed(false, true, false));
        assert!(!guard_override_allowed(true, false, false));
        assert!(!guard_override_allowed(false, false, false));
        assert!(guard_override_allowed(false, false, true));

        let production = CustosGuard::production();
        assert!(!production.is_test_override());
        production.assert_injectable();

        let dir = temp_path("injectable");
        fs::create_dir_all(&dir).unwrap();
        let guard = CustosGuard::at_unverified(dir.join("advanced.json"), false);
        assert!(guard.is_test_override());
        guard.assert_injectable();
        fs::remove_dir_all(&dir).unwrap();

        let result =
            std::panic::catch_unwind(|| CustosGuard::at_unverified(advanced_marker_path(), false));
        assert!(
            result.is_err(),
            "the canonical production marker must never use at_unverified"
        );
    }

    #[test]
    fn status_reports_bounded_marker_and_matrix() {
        let dir = temp_path("status");
        fs::create_dir_all(&dir).unwrap();
        let guard = CustosGuard::at_unverified(dir.join("advanced.json"), false);
        let policy = ProjectCustosPolicy::default();
        let status = guard.status("p1", &policy, None);
        assert_eq!(status.tier, CustosTier::Observer);
        assert!(!status.marker_present);
        assert!(!status.marker_valid);
        assert_eq!(status.gates.len(), 4);
        assert!(!status.gates[3].applies);
        assert_eq!(status.gates[3].decision, "allow");
        assert!(status.gates[3].code.is_none());
        assert!(status.marker_install_id.is_none());

        let path = dir.join("advanced.json");
        write_marker(&path, &marker());
        let guard = CustosGuard::at_unverified(&path, false);
        let status = guard.status("p1", &policy, Some("2026-11-29T00:00:00Z".into()));
        assert_eq!(status.tier, CustosTier::Advanced);
        assert!(status.marker_present);
        assert!(status.marker_valid);
        assert_eq!(status.marker_install_id.as_deref(), Some("install-test"));
        assert_eq!(status.marker_epoch, Some(7));
        fs::remove_dir_all(&dir).unwrap();
    }
}
