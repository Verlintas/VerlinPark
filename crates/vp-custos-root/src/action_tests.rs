//! Offline tests for the root-side scoped daemon action path.
//!
//! Every test uses temp directories and a fake transport. Nothing calls sudo,
//! writes `/Library`, starts a daemon, or touches VerlinPark state.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::{Value, json};
use tempfile::TempDir;

use vp_protocol::custos::{
    ACTION_ATTESTATION_SCHEMA, ACTION_RECEIPT_SCHEMA, CUSTOS_ACTION_CTN_01, CUSTOS_ACTION_CTN_02,
    CUSTOS_ACTION_CTN_03, CUSTOS_ACTION_CTN_04, CUSTOS_ACTION_CTN_05, CUSTOS_ACTION_CTN_06,
    CUSTOS_ACTION_CTN_07, CUSTOS_ACTION_REC_03, CUSTOS_ACTION_REC_04, CUSTOS_ACTION_RPR_01,
    CUSTOS_ACTION_RPR_02, CUSTOS_ACTION_RPR_03, CUSTOS_ACTION_RPR_04, CUSTOS_ACTION_RPR_05,
    CUSTOS_ACTION_RPR_06, CUSTOS_ACTION_RPR_07, CustosActionApplyParams, CustosActionAttestation,
    CustosActionReceipt, CustosActionTarget, CustosService, DAEMON_POSTCONDITION_RESTART_REQUESTED,
    DAEMON_POSTCONDITION_RESTORE_SWAPPED, DAEMON_POSTCONDITION_SAFE_MODE,
    DAEMON_POSTCONDITION_SESSIONS_STOP_REQUESTED, DaemonTarget, GUI_POSTCONDITION_RELEASED,
    GuiLeaseTarget, MERGE_ENTRY_POSTCONDITION_QUARANTINED, MergeEntryQuarantineTarget,
    PROCESS_POSTCONDITION_RESTART_SCHEDULED, PROCESS_POSTCONDITION_STOPPED,
    PROJECT_POSTCONDITION_DISPATCH_FROZEN, PROJECT_POSTCONDITION_SAFE_MODE,
    PROJECTION_POSTCONDITION_REPAIRED, PlanTaskClaimTarget, PlanTaskRetryTarget,
    ProjectDispatchTarget, RUN_POSTCONDITION_RESUMED, RuntimeLeaseTarget,
    SCRATCH_POSTCONDITION_CLEANED, SERVICE_POSTCONDITION_RESTART_REQUESTED, ServiceTarget,
    SessionRunTarget, SessionTarget, SupervisedProcessTarget, TASK_POSTCONDITION_PENDING,
    TASK_POSTCONDITION_RETRY_QUEUED, WORKTREE_POSTCONDITION_QUARANTINED, WorktreeQuarantineTarget,
    action_install_key_id, custos_intent_hash,
};
use vp_protocol::discovery::Discovery;
use vp_protocol::rpc::{RpcError, RpcRequest, RpcResponse, codes};

use crate::action::{
    LocalReservation, RestoreRequest, apply_action, apply_local_daemon_restart,
    apply_local_service_restart, apply_local_verified_restore, local_record_failure,
    parse_target_json, target_helper, verify_action_intent,
};
use crate::audit::verify_audit_chain;
use crate::canonical::sha256_hex;
use crate::daemon_client::{DaemonTransport, HttpRequest, HttpResponse, TransportError};
use crate::executor::{
    CTN_03, CTN_04, CTN_05, CTN_06, CTN_07, REC_01, REC_02, REC_03, REC_04, RPR_01, RPR_02, RPR_03,
    RPR_04, RPR_05, RPR_06, RPR_07, RootAction, SELF_04, SELFTEST_01,
};
use crate::installer::{
    INSTALL_RECORD_SCHEMA, InstallRecord, InstalledLayout, InstalledRole, LAUNCH_DAEMONS_DIR,
};
use crate::intent::{Ed25519Signer, IntentPayload, Role, SignedIntent};
use crate::layout::RootLayout;
use crate::marker::MarkerKey;
use crate::runner::{FakeResponse, FakeRunner};

const NOW: i64 = 1_800_000_000;
const EPOCH: u64 = 7;

struct Fixture {
    _temp: TempDir,
    data_dir: PathBuf,
    layout: RootLayout,
    uid: u32,
    record: InstallRecord,
    core: Ed25519Signer,
    warden: Ed25519Signer,
    install_key: MarkerKey,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let layout = RootLayout::new(temp.path().join("VerlinParkCustos")).expect("layout");
        layout.ensure_directories().expect("directories");
        let uid = fs::metadata(layout.root()).expect("root metadata").uid();
        write_private(&layout.epoch_file(), format!("{EPOCH}\n").as_bytes());

        let core = Ed25519Signer::from_seed(Role::Core, [1u8; 32]).expect("core");
        let warden = Ed25519Signer::from_seed(Role::Warden, [2u8; 32]).expect("warden");
        let anchor = Ed25519Signer::from_seed(Role::Anchor, [3u8; 32]).expect("anchor");
        let sentinel = Ed25519Signer::from_seed(Role::Sentinel, [4u8; 32]).expect("sentinel");
        for (role, signer) in [
            (Role::Core, &core),
            (Role::Warden, &warden),
            (Role::Anchor, &anchor),
            (Role::Sentinel, &sentinel),
        ] {
            crate::marker::write_public_key(
                &layout.public_key_file(role),
                &signer.public_key_bytes(),
            )
            .expect("role public key");
        }
        let install_key = MarkerKey::from_seed([9u8; 32]).expect("install key");
        crate::marker::write_public_key(
            &layout.install_key_public(),
            &install_key.public_key_bytes(),
        )
        .expect("install public key");
        write_private_mode(&layout.install_key_seed(), &[9u8; 32], 0o400);

        let roles = Role::ALL
            .iter()
            .enumerate()
            .map(|(index, role)| InstalledRole {
                role: *role,
                user_name: format!("_custos_{role}"),
                group_name: format!("_custos_{role}"),
                uid: 450 + index as u32,
                gid: 460 + index as u32,
                private_key_path: layout
                    .root()
                    .join("roles")
                    .join(role.as_str())
                    .join("intent.seed"),
                public_key_path: layout.public_key_file(*role),
            })
            .collect();
        let record = InstallRecord {
            schema: INSTALL_RECORD_SCHEMA.to_string(),
            install_id: "77".repeat(16),
            epoch: EPOCH,
            installed_at_unix: NOW,
            build_hash: "build".into(),
            charter_hash: sha256_hex(b"charter"),
            selftest_target_hash: sha256_hex(b"selftest"),
            install_key_id: install_key.key_id().to_string(),
            install_key_public: layout.install_key_public(),
            install_key_seed: layout.install_key_seed(),
            layout: InstalledLayout {
                root: layout.root().to_path_buf(),
                launch_daemons_dir: PathBuf::from(LAUNCH_DAEMONS_DIR),
                role_state_root: PathBuf::from("/var/db/verlinpark-custos"),
            },
            roles,
            upgraded_from_epoch: None,
        };
        write_marker_mode(
            &layout.install_record(),
            &serde_json::to_vec_pretty(&record).expect("record JSON"),
        );

        let data_dir = temp.path().join("data");
        fs::create_dir_all(data_dir.join("run")).expect("data run");
        write_private(
            &data_dir.join("run/daemon.json"),
            &serde_json::to_vec(&Discovery {
                pid: 1,
                port: 4242,
                token: "test-discovery-token".into(),
                protocol: 1,
                version: "test".into(),
                started_at: "2026-11-29T00:00:00Z".into(),
            })
            .expect("discovery JSON"),
        );

        Self {
            _temp: temp,
            data_dir,
            layout,
            uid,
            record,
            core,
            warden,
            install_key,
        }
    }

    fn target(&self) -> RuntimeLeaseTarget {
        RuntimeLeaseTarget {
            lease_id: "session:s1".into(),
            session_id: "s1".into(),
            daemon_id: "instance-foreign:4242".into(),
            generation: 3,
        }
    }

    fn lease(&self) -> CustosActionTarget {
        CustosActionTarget::RuntimeLease(self.target())
    }

    fn session(&self) -> CustosActionTarget {
        CustosActionTarget::Session(SessionTarget {
            session_id: "s1".into(),
            expected_status: Some("running".into()),
        })
    }

    fn plan_task(&self) -> CustosActionTarget {
        CustosActionTarget::PlanTask(PlanTaskClaimTarget {
            session_id: "s1".into(),
            plan_seq: 1,
            task_id: "T1".into(),
            status: "running".into(),
            attempts: 2,
            started_at: Some("2026-11-30T00:00:00Z".into()),
        })
    }

    fn process(&self) -> CustosActionTarget {
        CustosActionTarget::Process(SupervisedProcessTarget {
            session_id: "s1".into(),
            process_id: "proc-1".into(),
            state: "lost".into(),
            command_hash: "33".repeat(32),
        })
    }

    fn session_run(&self) -> CustosActionTarget {
        CustosActionTarget::SessionRun(SessionRunTarget {
            session_id: "s1".into(),
            run_id: "run-1".into(),
            status: "interrupted".into(),
            attempt: 1,
        })
    }

    fn task_retry(&self) -> CustosActionTarget {
        CustosActionTarget::PlanTaskRetry(PlanTaskRetryTarget {
            session_id: "s1".into(),
            plan_seq: 1,
            task_id: "T1".into(),
            status: "interrupted".into(),
            attempts: 1,
        })
    }

    fn gui_lease(&self) -> CustosActionTarget {
        CustosActionTarget::GuiLease(GuiLeaseTarget {
            lease_id: "gui-1".into(),
            generation: 3,
            surface: "gui".into(),
            session_id: "s1".into(),
            expires_at: "2026-11-30T00:00:00Z".into(),
        })
    }

    fn worktree(&self) -> CustosActionTarget {
        CustosActionTarget::Worktree(WorktreeQuarantineTarget {
            session_id: "s1".into(),
            branch: "verlinpark/sessions/s1".into(),
        })
    }

    fn merge_entry(&self) -> CustosActionTarget {
        CustosActionTarget::MergeEntry(MergeEntryQuarantineTarget {
            session_id: "s1".into(),
            entry_id: "entry-1".into(),
        })
    }

    fn project_dispatch(&self) -> CustosActionTarget {
        CustosActionTarget::ProjectDispatch(ProjectDispatchTarget {
            project_id: "p1".into(),
        })
    }

    fn daemon_safe_mode(&self) -> CustosActionTarget {
        CustosActionTarget::Daemon(DaemonTarget {})
    }

    fn service(&self) -> CustosActionTarget {
        CustosActionTarget::Service(ServiceTarget {
            service: CustosService::Core,
        })
    }

    fn signed_intent(&self, target: &CustosActionTarget) -> SignedIntent {
        self.signed_intent_with(target, RPR_01, NOW - 10, NOW + 60)
    }

    fn signed_intent_with(
        &self,
        target: &CustosActionTarget,
        action: &str,
        issued: i64,
        expires: i64,
    ) -> SignedIntent {
        let hash = target.target_hash_for_action(action).expect("target hash");
        self.signed_intent_with_hash(action, &hash, issued, expires)
    }

    fn signed_intent_with_hash(
        &self,
        action: &str,
        target_hash: &str,
        issued: i64,
        expires: i64,
    ) -> SignedIntent {
        let payload = IntentPayload {
            version: 1,
            intent_id: "11".repeat(16),
            action_id: action.into(),
            epoch: EPOCH,
            issued_at_unix: issued,
            expires_at_unix: expires,
            target_hash: target_hash.to_string(),
            nonce: "22".repeat(16),
        };
        let signatures = [&self.core, &self.warden]
            .iter()
            .map(|signer| signer.sign_payload(&payload).expect("signature"))
            .collect();
        SignedIntent::new(payload, signatures)
    }

    fn signed_restore_intent(
        &self,
        target: &CustosActionTarget,
        request: &RestoreRequest,
        owner_uid: u32,
        issued: i64,
        expires: i64,
    ) -> SignedIntent {
        let hash =
            crate::action::restore_target_hash(target, request, owner_uid).expect("binding hash");
        self.signed_intent_with_hash(REC_02, &hash, issued, expires)
    }

    fn transport(&self, behavior: Behavior) -> FakeTransport {
        FakeTransport {
            behavior,
            install_public: self.install_key.public_key_bytes(),
            published_install: self.layout.published_install_key_public(),
            seen: Mutex::new(Vec::new()),
        }
    }
}

fn write_private(path: &Path, bytes: &[u8]) {
    write_private_mode(path, bytes, 0o600);
}

fn write_private_mode(path: &Path, bytes: &[u8], mode: u32) {
    fs::write(path, bytes).expect("write");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("mode");
}

fn write_marker_mode(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).expect("write");
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).expect("mode");
}

#[derive(Clone, Debug)]
enum Behavior {
    Success,
    Replayed,
    TransportError,
    RpcError(&'static str),
    WrongReceipt,
}

#[derive(Clone, Debug)]
struct SeenRequest {
    method: String,
    token: String,
    target: CustosActionTarget,
    attestation: CustosActionAttestation,
}

struct FakeTransport {
    behavior: Behavior,
    install_public: [u8; 32],
    published_install: PathBuf,
    seen: Mutex<Vec<SeenRequest>>,
}

impl DaemonTransport for FakeTransport {
    fn post_json(&self, request: HttpRequest<'_>) -> Result<HttpResponse, TransportError> {
        if matches!(self.behavior, Behavior::TransportError) {
            return Err(TransportError::Timeout);
        }
        // The root executor must publish the install key before the RPC.
        let published = fs::symlink_metadata(&self.published_install)
            .expect("published install key must exist before the RPC");
        assert_eq!(published.mode() & 0o777, 0o444);
        let parsed: RpcRequest = serde_json::from_slice(request.body)
            .map_err(|_| TransportError::MalformedResponse("request JSON".into()))?;
        assert_eq!(parsed.method, "custos.action.apply");
        let params: CustosActionApplyParams = serde_json::from_value(parsed.params)
            .map_err(|_| TransportError::MalformedResponse("params".into()))?;
        let intent = params
            .intent
            .as_ref()
            .expect("root action must carry the signed intent");
        assert_eq!(intent.payload.intent_id, params.attestation.intent_id);
        assert_eq!(
            custos_intent_hash(intent).expect("intent hash"),
            params.attestation.intent_hash
        );
        let signature = params
            .attestation
            .signature
            .as_deref()
            .and_then(|text| BASE64.decode(text).ok())
            .filter(|bytes| bytes.len() == 64)
            .ok_or_else(|| TransportError::MalformedResponse("signature".into()))?;
        let message = params
            .attestation
            .signing_message()
            .map_err(|_| TransportError::MalformedResponse("signing message".into()))?;
        UnparsedPublicKey::new(&ED25519, self.install_public)
            .verify(&message, &signature)
            .expect("attestation signature");
        assert_eq!(
            params.attestation.target_hash,
            params
                .target
                .target_hash_for_action(&params.attestation.action_id)
                .expect("target hash")
        );
        assert!(
            params.target.matches_action(&params.attestation.action_id),
            "target kind must match the action"
        );
        assert_eq!(params.attestation.schema, ACTION_ATTESTATION_SCHEMA);
        self.seen.lock().expect("seen").push(SeenRequest {
            method: parsed.method,
            token: request.token.to_string(),
            target: params.target.clone(),
            attestation: params.attestation.clone(),
        });

        if let Behavior::RpcError(code) = self.behavior {
            let body = serde_json::to_vec(&RpcResponse::error(
                Some(Value::String("custos-action".into())),
                RpcError::with_data(codes::CONFLICT, "denied", json!({"code": code})),
            ))
            .expect("error body");
            return Ok(HttpResponse { status: 409, body });
        }

        let mut receipt = match (&params.target, params.attestation.action_id.as_str()) {
            (CustosActionTarget::RuntimeLease(target), CUSTOS_ACTION_RPR_01) => {
                CustosActionReceipt::new(
                    target,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    NOW,
                )
            }
            (CustosActionTarget::Session(target), CUSTOS_ACTION_CTN_01) => {
                CustosActionReceipt::new_session(
                    target,
                    CUSTOS_ACTION_CTN_01,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "requested",
                    "pause_requested",
                    NOW,
                )
            }
            (CustosActionTarget::Session(target), CUSTOS_ACTION_CTN_02) => {
                CustosActionReceipt::new_session(
                    target,
                    CUSTOS_ACTION_CTN_02,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "requested",
                    "preempt_requested",
                    NOW,
                )
            }
            (CustosActionTarget::PlanTask(target), CUSTOS_ACTION_RPR_02) => {
                CustosActionReceipt::new_plan_task(
                    target,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "applied",
                    TASK_POSTCONDITION_PENDING,
                    NOW,
                )
            }
            (CustosActionTarget::Session(target), CUSTOS_ACTION_RPR_04) => {
                CustosActionReceipt::new_session(
                    target,
                    CUSTOS_ACTION_RPR_04,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "applied",
                    PROJECTION_POSTCONDITION_REPAIRED,
                    NOW,
                )
            }
            (CustosActionTarget::Session(target), CUSTOS_ACTION_RPR_06) => {
                CustosActionReceipt::new_session(
                    target,
                    CUSTOS_ACTION_RPR_06,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "applied",
                    SCRATCH_POSTCONDITION_CLEANED,
                    NOW,
                )
            }
            (CustosActionTarget::Process(target), CUSTOS_ACTION_RPR_07) => {
                CustosActionReceipt::new_process(
                    target,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "applied",
                    PROCESS_POSTCONDITION_RESTART_SCHEDULED,
                    NOW,
                )
            }
            (CustosActionTarget::SessionRun(target), CUSTOS_ACTION_RPR_03) => {
                CustosActionReceipt::new_scoped(
                    &target.session_id,
                    "session_run",
                    Some(&target.run_id),
                    CUSTOS_ACTION_RPR_03,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "applied",
                    RUN_POSTCONDITION_RESUMED,
                    NOW,
                )
            }
            (CustosActionTarget::PlanTaskRetry(target), CUSTOS_ACTION_RPR_05) => {
                CustosActionReceipt::new_scoped(
                    &target.session_id,
                    "plan_task_retry",
                    Some(&target.task_id),
                    CUSTOS_ACTION_RPR_05,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "applied",
                    TASK_POSTCONDITION_RETRY_QUEUED,
                    NOW,
                )
            }
            (CustosActionTarget::Process(target), CUSTOS_ACTION_CTN_03) => {
                CustosActionReceipt::new_scoped(
                    &target.session_id,
                    "supervised_process",
                    Some(&target.process_id),
                    CUSTOS_ACTION_CTN_03,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "applied",
                    PROCESS_POSTCONDITION_STOPPED,
                    NOW,
                )
            }
            (CustosActionTarget::GuiLease(target), CUSTOS_ACTION_CTN_07) => {
                CustosActionReceipt::new_scoped(
                    &target.session_id,
                    "gui_lease",
                    Some(&target.lease_id),
                    CUSTOS_ACTION_CTN_07,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "applied",
                    GUI_POSTCONDITION_RELEASED,
                    NOW,
                )
            }
            (CustosActionTarget::Worktree(target), CUSTOS_ACTION_CTN_04) => {
                CustosActionReceipt::new_scoped(
                    &target.session_id,
                    "worktree_quarantine",
                    Some(&target.branch),
                    CUSTOS_ACTION_CTN_04,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "applied",
                    WORKTREE_POSTCONDITION_QUARANTINED,
                    NOW,
                )
            }
            (CustosActionTarget::MergeEntry(target), CUSTOS_ACTION_CTN_05) => {
                CustosActionReceipt::new_scoped(
                    &target.session_id,
                    "merge_entry_quarantine",
                    Some(&target.entry_id),
                    CUSTOS_ACTION_CTN_05,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "applied",
                    MERGE_ENTRY_POSTCONDITION_QUARANTINED,
                    NOW,
                )
            }
            (CustosActionTarget::ProjectDispatch(target), CUSTOS_ACTION_CTN_06) => {
                CustosActionReceipt::new_scoped(
                    "",
                    "project_dispatch",
                    Some(&target.project_id),
                    CUSTOS_ACTION_CTN_06,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "applied",
                    PROJECT_POSTCONDITION_DISPATCH_FROZEN,
                    NOW,
                )
            }
            (CustosActionTarget::ProjectDispatch(target), CUSTOS_ACTION_REC_03) => {
                CustosActionReceipt::new_scoped(
                    "",
                    "project_dispatch",
                    Some(&target.project_id),
                    CUSTOS_ACTION_REC_03,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "applied",
                    PROJECT_POSTCONDITION_SAFE_MODE,
                    NOW,
                )
            }
            (CustosActionTarget::Daemon(_), CUSTOS_ACTION_REC_03) => {
                CustosActionReceipt::new_scoped(
                    "",
                    "daemon",
                    Some("daemon"),
                    CUSTOS_ACTION_REC_03,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "applied",
                    DAEMON_POSTCONDITION_SAFE_MODE,
                    NOW,
                )
            }
            (CustosActionTarget::Daemon(_), CUSTOS_ACTION_REC_04) => {
                CustosActionReceipt::new_scoped(
                    "",
                    "daemon",
                    Some("daemon"),
                    CUSTOS_ACTION_REC_04,
                    &params.attestation.target_hash,
                    &params.attestation.intent_id,
                    "requested",
                    DAEMON_POSTCONDITION_SESSIONS_STOP_REQUESTED,
                    NOW,
                )
            }
            _ => {
                return Err(TransportError::MalformedResponse(
                    "target/action mismatch".into(),
                ));
            }
        };
        if matches!(self.behavior, Behavior::Replayed) {
            receipt.replayed = true;
        }
        if matches!(self.behavior, Behavior::WrongReceipt) {
            receipt.generation = receipt.generation.saturating_add(1);
        }
        let body = serde_json::to_vec(&RpcResponse::success(
            Some(Value::String("custos-action".into())),
            serde_json::to_value(&receipt).expect("receipt"),
        ))
        .expect("body");
        Ok(HttpResponse { status: 200, body })
    }
}

#[test]
fn action_catalog_and_target_helper_are_closed() {
    assert_eq!(RootAction::from_id(RPR_01), Some(RootAction::Rpr01));
    assert_eq!(RootAction::from_id(RPR_02), Some(RootAction::Rpr02));
    assert_eq!(RootAction::from_id(RPR_03), Some(RootAction::Rpr03));
    assert_eq!(RootAction::from_id(RPR_04), Some(RootAction::Rpr04));
    assert_eq!(RootAction::from_id(RPR_05), Some(RootAction::Rpr05));
    assert_eq!(RootAction::from_id(RPR_06), Some(RootAction::Rpr06));
    assert_eq!(RootAction::from_id(RPR_07), Some(RootAction::Rpr07));
    assert_eq!(RootAction::from_id("CTN-01"), Some(RootAction::Ctn01));
    assert_eq!(RootAction::from_id("CTN-02"), Some(RootAction::Ctn02));
    assert_eq!(RootAction::from_id(CTN_03), Some(RootAction::Ctn03));
    assert_eq!(RootAction::from_id(CTN_04), Some(RootAction::Ctn04));
    assert_eq!(RootAction::from_id(CTN_05), Some(RootAction::Ctn05));
    assert_eq!(RootAction::from_id(CTN_06), Some(RootAction::Ctn06));
    assert_eq!(RootAction::from_id(CTN_07), Some(RootAction::Ctn07));
    assert_eq!(RootAction::from_id(REC_03), Some(RootAction::Rec03));
    assert_eq!(RootAction::from_id(REC_04), Some(RootAction::Rec04));
    assert_eq!(RootAction::from_id(SELF_04), Some(RootAction::Self04));
    assert_eq!(
        RootAction::from_id(SELFTEST_01),
        Some(RootAction::Selftest01)
    );
    assert_eq!(RootAction::from_id("REBOOT"), None);
    assert_eq!(RootAction::Rpr01.id(), RPR_01);
    assert!(RootAction::Ctn01.is_daemon_action());
    assert!(!RootAction::Selftest01.is_daemon_action());

    let fixture = Fixture::new();
    let lease = fixture.lease();
    let helper = target_helper(RPR_01, &lease).expect("helper");
    assert_eq!(
        helper.get("target_hash").and_then(Value::as_str),
        Some(lease.target_hash_for_action(RPR_01).expect("hash").as_str())
    );
    let parsed = parse_target_json(helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, lease);
    let mut value = helper["target"].as_str().expect("target").to_string();
    value.insert_str(value.len() - 1, ",\"extra\":1");
    assert!(parse_target_json(&value).is_err());

    let session = fixture.session();
    let helper = target_helper("CTN-01", &session).expect("session helper");
    assert_eq!(
        helper.get("target_hash").and_then(Value::as_str),
        Some(
            session
                .target_hash_for_action("CTN-01")
                .expect("hash")
                .as_str()
        )
    );
    let parsed = parse_target_json(helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, session);
    assert!(target_helper("RPR-01", &session).is_err());
    assert!(target_helper("CTN-01", &lease).is_err());

    let claim = fixture.plan_task();
    let helper = target_helper(RPR_02, &claim).expect("claim helper");
    let parsed = parse_target_json(helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, claim);
    assert!(target_helper("RPR-04", &claim).is_err());
    assert!(target_helper("RPR-02", &session).is_err());
    assert_eq!(RootAction::Rpr02.id(), RPR_02);
    assert_eq!(RootAction::Rpr03.id(), RPR_03);
    assert_eq!(RootAction::Rpr04.id(), RPR_04);
    assert_eq!(RootAction::Rpr05.id(), RPR_05);
    assert_eq!(RootAction::Rpr06.id(), RPR_06);
    assert_eq!(RootAction::Rpr07.id(), RPR_07);
    assert_eq!(RootAction::Ctn03.id(), CTN_03);
    assert_eq!(RootAction::Ctn04.id(), CTN_04);
    assert_eq!(RootAction::Ctn05.id(), CTN_05);
    assert_eq!(RootAction::Ctn06.id(), CTN_06);
    assert_eq!(RootAction::Ctn07.id(), CTN_07);
    assert_eq!(RootAction::Rec03.id(), REC_03);
    assert_eq!(RootAction::Rec04.id(), REC_04);
    assert_eq!(RootAction::Self04.id(), SELF_04);
    assert!(RootAction::Rec04.is_daemon_action());
    assert!(!RootAction::Self04.is_daemon_action());
    assert!(RootAction::Self04.is_local_action());
    assert!(RootAction::Rpr02.is_daemon_action());
    assert!(RootAction::Rpr04.is_daemon_action());
    assert!(RootAction::Rpr06.is_daemon_action());
    assert!(RootAction::Rpr07.is_daemon_action());
    assert!(RootAction::Ctn03.is_daemon_action());
    assert!(RootAction::Ctn07.is_daemon_action());

    let scratch_helper = target_helper(RPR_06, &fixture.session()).expect("scratch helper");
    let parsed =
        parse_target_json(scratch_helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, fixture.session());
    let process_target = fixture.process();
    let process_helper = target_helper(RPR_07, &process_target).expect("process helper");
    let parsed =
        parse_target_json(process_helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, process_target);
    assert!(target_helper("RPR-07", &fixture.session()).is_err());
    assert!(target_helper("RPR-06", &process_target).is_err());

    let run_target = fixture.session_run();
    let run_helper = target_helper(RPR_03, &run_target).expect("run helper");
    let parsed = parse_target_json(run_helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, run_target);
    let task_retry = fixture.task_retry();
    let retry_helper = target_helper(RPR_05, &task_retry).expect("retry helper");
    let parsed =
        parse_target_json(retry_helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, task_retry);
    assert!(target_helper("RPR-05", &fixture.plan_task()).is_err());
    assert!(target_helper("RPR-03", &fixture.session()).is_err());

    let process_stop = fixture.process();
    let stop_helper = target_helper(CTN_03, &process_stop).expect("stop helper");
    let parsed = parse_target_json(stop_helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, process_stop);
    let gui_lease = fixture.gui_lease();
    let gui_helper = target_helper(CTN_07, &gui_lease).expect("gui helper");
    let parsed = parse_target_json(gui_helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, gui_lease);
    assert!(target_helper(CTN_07, &fixture.session()).is_err());

    let worktree = fixture.worktree();
    let worktree_helper = target_helper(CTN_04, &worktree).expect("worktree helper");
    let parsed =
        parse_target_json(worktree_helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, worktree);
    let entry = fixture.merge_entry();
    let entry_helper = target_helper(CTN_05, &entry).expect("entry helper");
    let parsed =
        parse_target_json(entry_helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, entry);
    assert!(target_helper(CTN_05, &worktree).is_err());

    let project = fixture.project_dispatch();
    let project_helper = target_helper(CTN_06, &project).expect("project helper");
    let parsed =
        parse_target_json(project_helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, project);
    assert!(target_helper(CTN_06, &fixture.session()).is_err());
    let safe = fixture.project_dispatch();
    let safe_helper = target_helper(REC_03, &safe).expect("safe-mode helper");
    let parsed = parse_target_json(safe_helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, safe);
    let daemon = fixture.daemon_safe_mode();
    let daemon_helper = target_helper(REC_03, &daemon).expect("daemon helper");
    let parsed =
        parse_target_json(daemon_helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, daemon);
    let daemon_stop = fixture.daemon_safe_mode();
    let stop_helper = target_helper(REC_04, &daemon_stop).expect("stop-all helper");
    let parsed = parse_target_json(stop_helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, daemon_stop);
    assert!(target_helper(REC_04, &fixture.session()).is_err());
    let service = fixture.service();
    let service_helper = target_helper(SELF_04, &service).expect("service helper");
    let parsed =
        parse_target_json(service_helper["target"].as_str().expect("target")).expect("parse");
    assert_eq!(parsed, service);
    assert!(target_helper(SELF_04, &fixture.session()).is_err());
}

#[test]
fn apply_signs_attestation_publishes_keys_and_appends_audit() {
    let fixture = Fixture::new();
    let lease_target = fixture.target();
    let target = CustosActionTarget::RuntimeLease(lease_target.clone());
    let signed = fixture.signed_intent(&target);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &target,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("apply");
    assert!(outcome.receipt.is_applied());
    assert_eq!(outcome.attestation.key_id, fixture.install_key.key_id());
    assert_eq!(
        outcome.attestation.key_id,
        action_install_key_id(&fixture.install_key.public_key_bytes())
    );
    assert_eq!(outcome.receipt.session_id, lease_target.session_id);
    assert_eq!(outcome.receipt.generation, lease_target.generation);

    let seen = transport.seen.lock().expect("seen");
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, "custos.action.apply");
    assert_eq!(seen[0].token, "test-discovery-token");
    assert_eq!(seen[0].target, target);
    assert_eq!(seen[0].attestation.intent_id, signed.payload.intent_id);
    drop(seen);

    let public = fixture.layout.public_keys_dir();
    assert!(public.is_dir());
    assert_eq!(
        fs::metadata(&public).expect("public mode").mode() & 0o777,
        0o755
    );
    for path in [
        fixture.layout.published_install_key_public(),
        fixture.layout.published_role_key(Role::Core),
        fixture.layout.published_role_key(Role::Sentinel),
    ] {
        let metadata = fs::symlink_metadata(&path).expect("published key");
        assert_eq!(metadata.mode() & 0o777, 0o444);
        assert!(!metadata.file_type().is_symlink());
    }
    let chain = verify_audit_chain(&fixture.layout, fixture.uid).expect("audit chain");
    assert_eq!(chain.entries, 1);
    let audit = std::fs::read_to_string(fixture.layout.audit_log()).expect("audit log");
    assert!(audit.contains("\"kind\":\"action.applied\""));
    assert!(audit.contains(&target.target_hash_for_action(RPR_01).expect("hash")));
    assert!(!audit.contains("test-discovery-token"));
}

#[test]
fn ctn_actions_sign_and_apply_session_targets_without_lease_fields() {
    for (action, postcondition) in [
        (CUSTOS_ACTION_CTN_01, "pause_requested"),
        (CUSTOS_ACTION_CTN_02, "preempt_requested"),
    ] {
        let fixture = Fixture::new();
        let target = fixture.session();
        let signed = fixture.signed_intent_with(&target, action, NOW - 10, NOW + 60);
        let transport = fixture.transport(Behavior::Success);
        let outcome = apply_action(
            &fixture.layout,
            fixture.uid,
            &fixture.record,
            &signed,
            &target,
            &fixture.data_dir,
            NOW,
            Duration::from_secs(2),
            &transport,
        )
        .expect("apply");
        assert_eq!(outcome.attestation.action_id, action);
        assert_eq!(outcome.receipt.action_id, action);
        assert_eq!(outcome.receipt.status, "requested");
        assert_eq!(outcome.receipt.session_id, "s1");
        assert!(outcome.receipt.lease_id.is_empty());
        assert_eq!(outcome.receipt.generation, 0);
        assert_eq!(
            outcome.receipt.postcondition.as_deref(),
            Some(postcondition)
        );
        let seen = transport.seen.lock().expect("seen");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].target, target);
        assert_eq!(seen[0].attestation.action_id, action);
        drop(seen);
        let audit = std::fs::read_to_string(fixture.layout.audit_log()).expect("audit log");
        assert!(audit.contains("\"kind\":\"action.requested\""));
        assert!(audit.contains(&format!("\"action_id\":\"{action}\"")));
        assert!(audit.contains(&target.target_hash_for_action(action).expect("hash")));
    }
}

#[test]
fn rpr_02_and_rpr_04_receipts_are_target_bound_and_audited() {
    let fixture = Fixture::new();
    let claim = fixture.plan_task();
    let signed = fixture.signed_intent_with(&claim, RPR_02, NOW - 10, NOW + 60);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &claim,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("claim release");
    assert_eq!(outcome.receipt.action_id, CUSTOS_ACTION_RPR_02);
    assert_eq!(
        outcome.receipt.target_kind.as_deref(),
        Some("plan_task_claim")
    );
    assert_eq!(outcome.receipt.target_ref.as_deref(), Some("T1"));
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(TASK_POSTCONDITION_PENDING)
    );
    assert!(outcome.receipt.lease_id.is_empty());
    let seen = transport.seen.lock().expect("seen");
    assert_eq!(seen[0].target, claim);
    drop(seen);
    let audit = std::fs::read_to_string(fixture.layout.audit_log()).expect("audit log");
    assert!(audit.contains("\"kind\":\"action.applied\""));
    assert!(audit.contains(&format!("\"action_id\":\"{RPR_02}\"")));

    let fixture = Fixture::new();
    let session = fixture.session();
    let signed = fixture.signed_intent_with(&session, RPR_04, NOW - 10, NOW + 60);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &session,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("projection repair");
    assert_eq!(outcome.receipt.action_id, CUSTOS_ACTION_RPR_04);
    assert_eq!(outcome.receipt.target_kind.as_deref(), Some("session"));
    assert_eq!(outcome.receipt.target_ref.as_deref(), Some("s1"));
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(PROJECTION_POSTCONDITION_REPAIRED)
    );
    let audit = std::fs::read_to_string(fixture.layout.audit_log()).expect("audit log");
    assert!(audit.contains(&format!("\"action_id\":\"{RPR_04}\"")));
}

#[test]
fn rpr_06_and_rpr_07_receipts_are_target_bound_and_audited() {
    let fixture = Fixture::new();
    let session = fixture.session();
    let signed = fixture.signed_intent_with(&session, RPR_06, NOW - 10, NOW + 60);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &session,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("scratch cleanup");
    assert_eq!(outcome.receipt.action_id, CUSTOS_ACTION_RPR_06);
    assert_eq!(outcome.receipt.target_kind.as_deref(), Some("session"));
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(SCRATCH_POSTCONDITION_CLEANED)
    );

    let fixture = Fixture::new();
    let process = fixture.process();
    let signed = fixture.signed_intent_with(&process, RPR_07, NOW - 10, NOW + 60);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &process,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("process restart");
    assert_eq!(outcome.receipt.action_id, CUSTOS_ACTION_RPR_07);
    assert_eq!(
        outcome.receipt.target_kind.as_deref(),
        Some("supervised_process")
    );
    assert_eq!(outcome.receipt.target_ref.as_deref(), Some("proc-1"));
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(PROCESS_POSTCONDITION_RESTART_SCHEDULED)
    );
    let audit = std::fs::read_to_string(fixture.layout.audit_log()).expect("audit log");
    assert!(audit.contains(&format!("\"action_id\":\"{RPR_07}\"")));
}

#[test]
fn rpr_03_and_rpr_05_receipts_are_target_bound_and_audited() {
    let fixture = Fixture::new();
    let run = fixture.session_run();
    let signed = fixture.signed_intent_with(&run, RPR_03, NOW - 10, NOW + 60);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &run,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("run resume");
    assert_eq!(outcome.receipt.action_id, CUSTOS_ACTION_RPR_03);
    assert_eq!(outcome.receipt.target_kind.as_deref(), Some("session_run"));
    assert_eq!(outcome.receipt.target_ref.as_deref(), Some("run-1"));
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(RUN_POSTCONDITION_RESUMED)
    );

    let fixture = Fixture::new();
    let task = fixture.task_retry();
    let signed = fixture.signed_intent_with(&task, RPR_05, NOW - 10, NOW + 60);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &task,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("task retry");
    assert_eq!(outcome.receipt.action_id, CUSTOS_ACTION_RPR_05);
    assert_eq!(
        outcome.receipt.target_kind.as_deref(),
        Some("plan_task_retry")
    );
    assert_eq!(outcome.receipt.target_ref.as_deref(), Some("T1"));
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(TASK_POSTCONDITION_RETRY_QUEUED)
    );
    let audit = std::fs::read_to_string(fixture.layout.audit_log()).expect("audit log");
    assert!(audit.contains(&format!("\"action_id\":\"{RPR_05}\"")));
}

#[test]
fn ctn_03_and_ctn_07_receipts_are_target_bound_and_audited() {
    let fixture = Fixture::new();
    let process = fixture.process();
    let signed = fixture.signed_intent_with(&process, CTN_03, NOW - 10, NOW + 60);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &process,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("process stop");
    assert_eq!(outcome.receipt.action_id, CUSTOS_ACTION_CTN_03);
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(PROCESS_POSTCONDITION_STOPPED)
    );

    let fixture = Fixture::new();
    let lease = fixture.gui_lease();
    let signed = fixture.signed_intent_with(&lease, CTN_07, NOW - 10, NOW + 60);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &lease,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("gui release");
    assert_eq!(outcome.receipt.action_id, CUSTOS_ACTION_CTN_07);
    assert_eq!(outcome.receipt.target_kind.as_deref(), Some("gui_lease"));
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(GUI_POSTCONDITION_RELEASED)
    );
    let audit = std::fs::read_to_string(fixture.layout.audit_log()).expect("audit log");
    assert!(audit.contains(&format!("\"action_id\":\"{CTN_07}\"")));
}

#[test]
fn ctn_04_and_ctn_05_receipts_are_target_bound_and_audited() {
    let fixture = Fixture::new();
    let worktree = fixture.worktree();
    let signed = fixture.signed_intent_with(&worktree, CTN_04, NOW - 10, NOW + 60);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &worktree,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("worktree quarantine");
    assert_eq!(outcome.receipt.action_id, CUSTOS_ACTION_CTN_04);
    assert_eq!(
        outcome.receipt.target_kind.as_deref(),
        Some("worktree_quarantine")
    );
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(WORKTREE_POSTCONDITION_QUARANTINED)
    );

    let fixture = Fixture::new();
    let entry = fixture.merge_entry();
    let signed = fixture.signed_intent_with(&entry, CTN_05, NOW - 10, NOW + 60);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &entry,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("merge entry quarantine");
    assert_eq!(outcome.receipt.action_id, CUSTOS_ACTION_CTN_05);
    assert_eq!(
        outcome.receipt.target_kind.as_deref(),
        Some("merge_entry_quarantine")
    );
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(MERGE_ENTRY_POSTCONDITION_QUARANTINED)
    );
    let audit = std::fs::read_to_string(fixture.layout.audit_log()).expect("audit log");
    assert!(audit.contains(&format!("\"action_id\":\"{CTN_05}\"")));
}

#[test]
fn ctn_06_project_dispatch_receipt_has_no_session_fields() {
    let fixture = Fixture::new();
    let project = fixture.project_dispatch();
    let signed = fixture.signed_intent_with(&project, CTN_06, NOW - 10, NOW + 60);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &project,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("dispatch freeze");
    assert_eq!(outcome.receipt.action_id, CUSTOS_ACTION_CTN_06);
    assert!(outcome.receipt.session_id.is_empty());
    assert_eq!(
        outcome.receipt.target_kind.as_deref(),
        Some("project_dispatch")
    );
    assert_eq!(outcome.receipt.target_ref.as_deref(), Some("p1"));
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(PROJECT_POSTCONDITION_DISPATCH_FROZEN)
    );
}

#[test]
fn rec_03_safe_mode_receipt_has_no_session_fields() {
    let fixture = Fixture::new();
    let project = fixture.project_dispatch();
    let signed = fixture.signed_intent_with(&project, REC_03, NOW - 10, NOW + 60);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &project,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("safe mode");
    assert_eq!(outcome.receipt.action_id, CUSTOS_ACTION_REC_03);
    assert!(outcome.receipt.session_id.is_empty());
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(PROJECT_POSTCONDITION_SAFE_MODE)
    );
}

#[test]
fn rec_03_daemon_safe_mode_receipt_is_target_bound() {
    let fixture = Fixture::new();
    let target = fixture.daemon_safe_mode();
    let signed = fixture.signed_intent_with(&target, REC_03, NOW - 10, NOW + 60);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &target,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("daemon safe mode");
    assert_eq!(outcome.receipt.action_id, CUSTOS_ACTION_REC_03);
    assert!(outcome.receipt.session_id.is_empty());
    assert_eq!(outcome.receipt.target_kind.as_deref(), Some("daemon"));
    assert_eq!(outcome.receipt.target_ref.as_deref(), Some("daemon"));
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(DAEMON_POSTCONDITION_SAFE_MODE)
    );
}

#[test]
fn rec_04_daemon_stop_all_receipt_is_target_bound() {
    let fixture = Fixture::new();
    let target = fixture.daemon_safe_mode();
    let signed = fixture.signed_intent_with(&target, REC_04, NOW - 10, NOW + 60);
    let transport = fixture.transport(Behavior::Success);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &target,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("daemon stop all");
    assert_eq!(outcome.receipt.action_id, CUSTOS_ACTION_REC_04);
    assert!(outcome.receipt.session_id.is_empty());
    assert_eq!(outcome.receipt.target_kind.as_deref(), Some("daemon"));
    assert_eq!(outcome.receipt.target_ref.as_deref(), Some("daemon"));
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(DAEMON_POSTCONDITION_SESSIONS_STOP_REQUESTED)
    );
}

#[test]
fn replayed_daemon_receipt_is_success_and_audited_as_replay() {
    let fixture = Fixture::new();
    let target = fixture.lease();
    let signed = fixture.signed_intent(&target);
    let transport = fixture.transport(Behavior::Replayed);
    let outcome = apply_action(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &target,
        &fixture.data_dir,
        NOW,
        Duration::from_secs(2),
        &transport,
    )
    .expect("replay");
    assert!(outcome.receipt.replayed);
    let audit = std::fs::read_to_string(fixture.layout.audit_log()).expect("audit log");
    assert!(audit.contains("\"kind\":\"action.replayed\""));
}

#[test]
fn expired_or_wrong_action_intents_fail_before_the_daemon() {
    let fixture = Fixture::new();
    let target = fixture.lease();
    let expired = fixture.signed_intent_with(&target, RPR_01, NOW - 120, NOW - 1);
    let error = verify_action_intent(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &expired,
        &target,
        NOW,
    )
    .expect_err("expired intent");
    assert!(error.to_string().contains("expired"));

    let selftest = fixture.signed_intent_with(&target, SELFTEST_01, NOW - 10, NOW + 60);
    let error = verify_action_intent(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &selftest,
        &target,
        NOW,
    )
    .expect_err("wrong action");
    assert!(error.to_string().contains("scoped daemon action"));

    let other = CustosActionTarget::RuntimeLease(RuntimeLeaseTarget {
        generation: 4,
        ..fixture.target()
    });
    let error = verify_action_intent(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &fixture.signed_intent(&target),
        &other,
        NOW,
    )
    .expect_err("target mismatch");
    assert!(error.to_string().contains("target hash"));

    // A CTN intent cannot be verified against a runtime-lease target, even if
    // the action id itself is valid.
    let session = fixture.session();
    let ctn = fixture.signed_intent_with(&session, CUSTOS_ACTION_CTN_01, NOW - 10, NOW + 60);
    let error = verify_action_intent(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &ctn,
        &target,
        NOW,
    )
    .expect_err("target/action mismatch");
    assert!(error.to_string().contains("requires a session target"));
}

#[test]
fn ctn_intent_requires_two_of_three_voting_roles() {
    let fixture = Fixture::new();
    let target = fixture.session();
    let mut signed = fixture.signed_intent_with(&target, CUSTOS_ACTION_CTN_01, NOW - 10, NOW + 60);
    signed.signatures.truncate(1);
    let error = verify_action_intent(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &target,
        NOW,
    )
    .expect_err("one signature is not quorum");
    assert!(error.to_string().contains("insufficient quorum"));
}

#[test]
fn transport_rpc_and_receipt_failures_fail_closed_without_audit() {
    for behavior in [
        Behavior::TransportError,
        Behavior::RpcError("CUSTOS_TARGET_LIVE"),
        Behavior::WrongReceipt,
    ] {
        let fixture = Fixture::new();
        let target = fixture.lease();
        let signed = fixture.signed_intent(&target);
        let transport = fixture.transport(behavior.clone());
        let error = apply_action(
            &fixture.layout,
            fixture.uid,
            &fixture.record,
            &signed,
            &target,
            &fixture.data_dir,
            NOW,
            Duration::from_millis(500),
            &transport,
        )
        .expect_err("must fail");
        let text = error.to_string();
        assert!(!text.contains("test-discovery-token"), "{text}");
        let chain = verify_audit_chain(&fixture.layout, fixture.uid).expect("audit chain");
        assert_eq!(chain.entries, 0, "{behavior:?}");
    }
}

#[test]
fn local_failure_settlement_surfaces_receipt_and_audit_evidence_errors() {
    let fixture = Fixture::new();
    let target = fixture.service();
    let signed = fixture.signed_intent_with(&target, SELF_04, NOW - 10, NOW + 60);
    let receipt_path = fixture.layout.receipt_file(&signed.payload.intent_id);
    let replay_path = fixture.layout.replay_file(&signed.payload.intent_id);
    fs::create_dir(&receipt_path).expect("make receipt path unwritable");
    let reservation = LocalReservation {
        receipt_path: receipt_path.clone(),
        replay_path: replay_path.clone(),
        receipt_file_name: receipt_path
            .file_name()
            .expect("receipt name")
            .to_string_lossy()
            .into_owned(),
    };
    let original = crate::action::ActionError::Runner("side effect failed".into());
    let error = local_record_failure(
        &fixture.layout,
        fixture.uid,
        &reservation,
        "service",
        Some("core"),
        SELF_04,
        "target-hash",
        &signed.payload.intent_id,
        EPOCH,
        vec![Role::Core, Role::Warden],
        NOW,
        &original,
    )
    .expect_err("receipt rewrite failure must be surfaced");
    let text = error.to_string();
    assert!(text.contains("side effect failed"));
    assert!(text.contains("receipt:"));
    assert!(text.contains("operator reconciliation"));
    assert!(receipt_path.is_dir());
}

#[test]
fn local_failure_settlement_writes_failed_receipt_when_audit_append_fails() {
    let fixture = Fixture::new();
    let target = fixture.service();
    let signed = fixture.signed_intent_with(&target, SELF_04, NOW - 10, NOW + 60);
    let receipt_path = fixture.layout.receipt_file(&signed.payload.intent_id);
    let replay_path = fixture.layout.replay_file(&signed.payload.intent_id);
    fs::write(&receipt_path, b"requested").expect("receipt");
    let audit_path = fixture.layout.audit_log();
    if audit_path.exists() {
        fs::remove_file(&audit_path).expect("remove audit log");
    }
    fs::create_dir(&audit_path).expect("make audit path invalid");
    let reservation = LocalReservation {
        receipt_path: receipt_path.clone(),
        replay_path,
        receipt_file_name: receipt_path
            .file_name()
            .expect("receipt name")
            .to_string_lossy()
            .into_owned(),
    };
    let original = crate::action::ActionError::Runner("side effect failed".into());
    let error = local_record_failure(
        &fixture.layout,
        fixture.uid,
        &reservation,
        "service",
        Some("core"),
        SELF_04,
        "target-hash",
        &signed.payload.intent_id,
        EPOCH,
        vec![Role::Core, Role::Warden],
        NOW,
        &original,
    )
    .expect_err("audit append failure must be surfaced");
    let text = error.to_string();
    assert!(text.contains("side effect failed"));
    assert!(text.contains("audit:"));
    assert!(text.contains("operator reconciliation"));
    let receipt: CustosActionReceipt =
        serde_json::from_slice(&fs::read(&receipt_path).expect("failed receipt"))
            .expect("receipt JSON");
    assert_eq!(receipt.status, "failed");
}

#[test]
fn self_04_restarts_one_fixed_service_without_daemon_rpc() {
    let fixture = Fixture::new();
    let target = fixture.service();
    let signed = fixture.signed_intent_with(&target, SELF_04, NOW - 10, NOW + 60);
    let runner = fake_restart_runner(&fixture);
    let outcome = apply_local_service_restart(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &target,
        NOW,
        &runner,
    )
    .expect("restart service");
    assert_eq!(outcome.receipt.action_id, SELF_04);
    assert_eq!(outcome.receipt.status, "requested");
    assert_eq!(outcome.receipt.target_kind.as_deref(), Some("service"));
    assert_eq!(outcome.receipt.target_ref.as_deref(), Some("core"));
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(SERVICE_POSTCONDITION_RESTART_REQUESTED)
    );
    let calls = runner.calls();
    assert!(calls.iter().any(|call| {
        call.program == "/bin/launchctl"
            && call.args
                == vec![
                    "kickstart".to_string(),
                    "-k".to_string(),
                    "system/com.verlintas.custos-core".to_string(),
                ]
    }));
    assert!(calls.iter().any(|call| {
        call.program == "/bin/launchctl"
            && call.args
                == vec![
                    "print".to_string(),
                    "system/com.verlintas.custos-core".to_string(),
                ]
    }));
    let chain = verify_audit_chain(&fixture.layout, fixture.uid).expect("audit chain");
    assert_eq!(chain.entries, 1);
    assert_eq!(
        parse_target_json(&serde_json::to_string(&target).unwrap()).unwrap(),
        target
    );
}

fn installed_service_print_fields(fixture: &Fixture) -> String {
    format!(
        " path = {}/com.verlintas.custos-core.plist\n program = {}/custos-role\n username = _custos_core",
        fixture.record.layout.launch_daemons_dir.display(),
        fixture.layout.bin_dir().display(),
    )
}

fn fake_restart_runner(fixture: &Fixture) -> FakeRunner {
    let fields = installed_service_print_fields(fixture);
    let prints = std::sync::atomic::AtomicUsize::new(0);
    FakeRunner::with_handler(move |request| {
        if request.args.first().map(String::as_str) == Some("print") {
            let pid = 100 + prints.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return FakeResponse::ok(
                format!(
                    "{} = {{\n state = running\n pid = {pid}\n{fields}\n}}\n",
                    request.args[1]
                )
                .into_bytes(),
            );
        }
        FakeResponse::ok(Vec::new())
    })
}

fn fake_restore_runner() -> FakeRunner {
    FakeRunner::with_handler(move |request| {
        if request.args.iter().any(|arg| arg == "restore")
            && let Some(index) = request.args.iter().position(|arg| arg == "--data-dir")
            && let Some(fresh) = request.args.get(index + 1)
        {
            let _ = fs::create_dir_all(fresh);
            let _ = fs::write(Path::new(fresh).join("verlinpark.db"), "restored");
        }
        FakeResponse::ok(Vec::new())
    })
}

#[test]
fn rec_02_repository_restore_uses_passphrase_and_omits_rollback() {
    let fixture = Fixture::new();
    let target = fixture.daemon_safe_mode();
    let temp = tempfile::tempdir().expect("tempdir");
    let data = temp.path().join("data");
    fs::create_dir_all(&data).expect("data");
    fs::write(data.join("verlinpark.db"), "corrupt").expect("corrupt db");
    let runner = fake_restore_runner();
    fs::write(data.join("backup-anchor.json"), "anchor").expect("anchor");
    let repository = temp.path().join("repo");
    fs::create_dir_all(&repository).expect("repo");
    let passphrase = temp.path().join("pass");
    fs::write(&passphrase, "secret").expect("pass");
    let vp = temp.path().join("vp");
    fs::write(&vp, "#!/bin/sh\n").expect("vp");
    let plist = temp.path().join("daemon.plist");
    fs::write(&plist, "<plist/>").expect("plist");
    let request = RestoreRequest {
        data_dir: data.clone(),
        vp_binary: vp,
        plist,
        backup_zip: None,
        repository: Some(repository),
        snapshot: Some("snap".to_string()),
        passphrase_file: Some(passphrase),
        keyring_dir: None,
    };
    let owner_uid: u32 = 501;
    let signed = fixture.signed_restore_intent(&target, &request, owner_uid, NOW - 10, NOW + 60);
    apply_local_verified_restore(
        &fixture.layout,
        fixture.uid,
        owner_uid,
        &fixture.record,
        &signed,
        &target,
        &request,
        NOW,
        &runner,
    )
    .expect("repository restore");
    assert_eq!(
        fs::read_to_string(data.join("backup-anchor.json")).expect("anchor"),
        "anchor"
    );
    let calls = runner.calls();
    let restore = calls
        .iter()
        .find(|call| call.args.iter().any(|arg| arg == "restore"))
        .expect("restore call");
    assert!(restore.args.contains(&"--repository".to_string()));
    assert!(restore.args.contains(&"--passphrase-file".to_string()));
    assert!(restore.args.contains(&"--snapshot".to_string()));
    assert!(!restore.args.contains(&"--allow-rollback".to_string()));
}

#[test]
fn rec_02_restores_into_a_fresh_dir_and_swaps_atomically() {
    let fixture = Fixture::new();
    let target = fixture.daemon_safe_mode();
    let temp = tempfile::tempdir().expect("tempdir");
    let data = temp.path().join("data");
    fs::create_dir_all(&data).expect("data");
    fs::write(data.join("verlinpark.db"), "corrupt").expect("corrupt db");
    let runner = fake_restore_runner();
    let backup = temp.path().join("backup.zip");
    fs::write(&backup, "zip").expect("zip");
    let vp = temp.path().join("vp");
    fs::write(&vp, "#!/bin/sh\n").expect("vp");
    let plist = temp.path().join("daemon.plist");
    fs::write(&plist, "<plist/>").expect("plist");
    let request = RestoreRequest {
        data_dir: data.clone(),
        vp_binary: vp,
        plist,
        backup_zip: Some(backup),
        repository: None,
        snapshot: None,
        passphrase_file: None,
        keyring_dir: None,
    };
    let owner_uid: u32 = 501;
    let signed = fixture.signed_restore_intent(&target, &request, owner_uid, NOW - 10, NOW + 60);
    let outcome = apply_local_verified_restore(
        &fixture.layout,
        fixture.uid,
        owner_uid,
        &fixture.record,
        &signed,
        &target,
        &request,
        NOW,
        &runner,
    )
    .expect("verified restore");
    assert_eq!(outcome.receipt.action_id, REC_02);
    assert_eq!(outcome.receipt.status, "applied");
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(DAEMON_POSTCONDITION_RESTORE_SWAPPED)
    );
    assert_eq!(
        fs::read_to_string(data.join("verlinpark.db")).expect("db"),
        "restored"
    );
    assert!(
        fs::read_dir(temp.path())
            .expect("entries")
            .filter_map(Result::ok)
            .any(|entry| entry
                .file_name()
                .to_string_lossy()
                .starts_with("data.corrupt-"))
    );
    let domain = format!("gui/{owner_uid}/com.verlinpark.daemon");
    let calls = runner.calls();
    assert!(
        calls
            .iter()
            .any(|c| c.args == vec!["bootout".to_string(), domain.clone()])
    );
    assert!(calls.iter().any(|c| c.args.iter().any(|a| a == "restore")));
    assert!(
        calls
            .iter()
            .any(|c| { c.args == vec!["kickstart".to_string(), "-k".to_string(), domain.clone()] })
    );
}

#[test]
fn rec_01_restarts_the_daemon_user_agent_without_daemon_rpc() {
    let fixture = Fixture::new();
    let target = fixture.daemon_safe_mode();
    let owner_uid: u32 = 501;
    let hash =
        crate::action::daemon_restart_target_hash(&target, owner_uid).expect("REC-01 binding");
    let signed = fixture.signed_intent_with_hash(REC_01, &hash, NOW - 10, NOW + 60);
    let runner = fake_restart_runner(&fixture);
    let outcome = apply_local_daemon_restart(
        &fixture.layout,
        fixture.uid,
        owner_uid,
        &fixture.record,
        &signed,
        &target,
        NOW,
        &runner,
    )
    .expect("restart daemon");
    assert_eq!(outcome.receipt.action_id, REC_01);
    assert_eq!(outcome.receipt.status, "requested");
    assert_eq!(outcome.receipt.target_kind.as_deref(), Some("daemon"));
    assert_eq!(
        outcome.receipt.postcondition.as_deref(),
        Some(DAEMON_POSTCONDITION_RESTART_REQUESTED)
    );
    let domain = format!("gui/{owner_uid}/com.verlinpark.daemon");
    let calls = runner.calls();
    assert!(calls.iter().any(|call| {
        call.program == "/bin/launchctl"
            && call.args == vec!["kickstart".to_string(), "-k".to_string(), domain.clone()]
    }));
    assert!(calls.iter().any(|call| {
        call.program == "/bin/launchctl" && call.args == vec!["print".to_string(), domain.clone()]
    }));
    let chain = verify_audit_chain(&fixture.layout, fixture.uid).expect("audit chain");
    assert_eq!(chain.entries, 1);
}

fn zip_restore_fixture(temp: &TempDir, vp: &Path, plist: &Path) -> (RestoreRequest, PathBuf) {
    let data = temp.path().join("data");
    fs::create_dir_all(&data).expect("data");
    fs::write(data.join("verlinpark.db"), "corrupt").expect("corrupt db");
    let backup = temp.path().join("backup.zip");
    fs::write(&backup, "zip").expect("zip");
    let request = RestoreRequest {
        data_dir: data,
        vp_binary: vp.to_path_buf(),
        plist: plist.to_path_buf(),
        backup_zip: Some(backup),
        repository: None,
        snapshot: None,
        passphrase_file: None,
        keyring_dir: None,
    };
    (request, temp.path().join("data"))
}

#[test]
fn rec_02_tampering_each_bound_parameter_is_rejected_before_side_effects() {
    let fixture = Fixture::new();
    let temp = tempfile::tempdir().expect("tempdir");
    let vp = temp.path().join("vp");
    fs::write(&vp, "#!/bin/sh\n").expect("vp");
    let plist = temp.path().join("daemon.plist");
    fs::write(&plist, "<plist/>").expect("plist");
    let (request, data) = zip_restore_fixture(&temp, &vp, &plist);
    let target = fixture.daemon_safe_mode();
    let owner_uid: u32 = 501;
    let signed = fixture.signed_restore_intent(&target, &request, owner_uid, NOW - 10, NOW + 60);

    let other_dir = temp.path().join("other-data");
    fs::create_dir_all(&other_dir).expect("other data");
    let other_vp = temp.path().join("vp2");
    fs::write(&other_vp, "#!/bin/sh\necho other\n").expect("other vp");
    let other_plist = temp.path().join("other.plist");
    fs::write(&other_plist, "<plist>other</plist>").expect("other plist");
    let other_zip = temp.path().join("backup2.zip");
    fs::write(&other_zip, "other zip").expect("other zip");

    let mut variants = Vec::new();
    let mut changed = request.clone();
    changed.data_dir = other_dir;
    variants.push(("data_dir", changed));
    let mut changed = request.clone();
    changed.vp_binary = other_vp;
    variants.push(("vp_binary", changed));
    let mut changed = request.clone();
    changed.plist = other_plist;
    variants.push(("plist", changed));
    let mut changed = request.clone();
    changed.backup_zip = Some(other_zip);
    variants.push(("backup_zip", changed));

    for (label, changed) in variants {
        let runner = FakeRunner::new();
        let error = apply_local_verified_restore(
            &fixture.layout,
            fixture.uid,
            owner_uid,
            &fixture.record,
            &signed,
            &target,
            &changed,
            NOW,
            &runner,
        )
        .expect_err(label);
        assert!(
            error.to_string().contains("target_hash") || error.to_string().contains("target"),
            "{label}: {error}"
        );
        assert!(runner.calls().is_empty(), "{label} must not run commands");
        assert_eq!(
            fs::read_to_string(data.join("verlinpark.db")).expect("original db"),
            "corrupt",
            "{label} must not touch the data dir"
        );
    }
    // Owner uid is bound too.
    let runner = FakeRunner::new();
    assert!(
        apply_local_verified_restore(
            &fixture.layout,
            fixture.uid,
            owner_uid + 1,
            &fixture.record,
            &signed,
            &target,
            &request,
            NOW,
            &runner,
        )
        .is_err()
    );
    assert!(runner.calls().is_empty());

    // Repository binding: snapshot, passphrase source, repository path, keyring.
    let repository = temp.path().join("repo");
    fs::create_dir_all(&repository).expect("repo");
    let passphrase = temp.path().join("pass");
    fs::write(&passphrase, "secret").expect("pass");
    let keyring = temp.path().join("keyring");
    fs::create_dir_all(&keyring).expect("keyring");
    let repo_request = RestoreRequest {
        data_dir: request.data_dir.clone(),
        vp_binary: request.vp_binary.clone(),
        plist: request.plist.clone(),
        backup_zip: None,
        repository: Some(repository.clone()),
        snapshot: Some("snap-1".into()),
        passphrase_file: Some(passphrase.clone()),
        keyring_dir: Some(keyring.clone()),
    };
    let repo_signed =
        fixture.signed_restore_intent(&target, &repo_request, owner_uid, NOW - 10, NOW + 60);
    let mut variants = Vec::new();
    let mut changed = repo_request.clone();
    changed.snapshot = Some("snap-2".into());
    variants.push(("snapshot", changed));
    let other_pass = temp.path().join("pass2");
    fs::write(&other_pass, "other").expect("other pass");
    let mut changed = repo_request.clone();
    changed.passphrase_file = Some(other_pass);
    variants.push(("passphrase_file", changed));
    let mut changed = repo_request.clone();
    changed.keyring_dir = None;
    variants.push(("keyring_dir", changed));
    let other_repo = temp.path().join("repo2");
    fs::create_dir_all(&other_repo).expect("other repo");
    let mut changed = repo_request.clone();
    changed.repository = Some(other_repo);
    variants.push(("repository", changed));
    for (label, changed) in variants {
        let runner = FakeRunner::new();
        assert!(
            apply_local_verified_restore(
                &fixture.layout,
                fixture.uid,
                owner_uid,
                &fixture.record,
                &repo_signed,
                &target,
                &changed,
                NOW,
                &runner,
            )
            .is_err(),
            "{label}"
        );
        assert!(runner.calls().is_empty(), "{label}");
    }
}

#[test]
fn local_actions_assert_the_exact_signed_action_id() {
    let fixture = Fixture::new();
    let temp = tempfile::tempdir().expect("tempdir");
    let vp = temp.path().join("vp");
    fs::write(&vp, "#!/bin/sh\n").expect("vp");
    let plist = temp.path().join("daemon.plist");
    fs::write(&plist, "<plist/>").expect("plist");
    let (request, data) = zip_restore_fixture(&temp, &vp, &plist);
    let target = fixture.daemon_safe_mode();
    let owner_uid: u32 = 501;
    let rec01 = fixture.signed_intent_with_hash(
        REC_01,
        &crate::action::daemon_restart_target_hash(&target, owner_uid).expect("REC-01 hash"),
        NOW - 10,
        NOW + 60,
    );
    let runner = FakeRunner::new();
    let error = apply_local_verified_restore(
        &fixture.layout,
        fixture.uid,
        owner_uid,
        &fixture.record,
        &rec01,
        &target,
        &request,
        NOW,
        &runner,
    )
    .expect_err("REC-01 intent must not restore");
    assert!(error.to_string().contains("REC-01"), "{error}");
    assert!(runner.calls().is_empty());
    assert_eq!(
        fs::read_to_string(data.join("verlinpark.db")).expect("db"),
        "corrupt"
    );
    let rec02 = fixture.signed_restore_intent(&target, &request, owner_uid, NOW - 10, NOW + 60);
    let error = apply_local_daemon_restart(
        &fixture.layout,
        fixture.uid,
        owner_uid,
        &fixture.record,
        &rec02,
        &target,
        NOW,
        &runner,
    )
    .expect_err("REC-02 intent must not restart");
    assert!(error.to_string().contains("REC-02"), "{error}");
    assert!(runner.calls().is_empty());
    let service = fixture.service();
    let self04 = fixture.signed_intent_with(&service, SELF_04, NOW - 10, NOW + 60);
    let error = apply_local_daemon_restart(
        &fixture.layout,
        fixture.uid,
        owner_uid,
        &fixture.record,
        &self04,
        &service,
        NOW,
        &runner,
    )
    .expect_err("SELF-04 intent must not restart the daemon");
    assert!(error.to_string().contains("SELF-04"), "{error}");
}

#[test]
fn local_actions_reject_replayed_intent_without_second_side_effect() {
    let fixture = Fixture::new();
    let target = fixture.service();
    let signed = fixture.signed_intent_with(&target, SELF_04, NOW - 10, NOW + 60);
    let runner = fake_restart_runner(&fixture);
    apply_local_service_restart(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &target,
        NOW,
        &runner,
    )
    .expect("first run");
    let calls_after_first = runner.calls().len();
    let error = apply_local_service_restart(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &target,
        NOW + 1,
        &runner,
    )
    .expect_err("replay must be rejected");
    assert!(error.to_string().contains("replay"), "{error}");
    assert_eq!(runner.calls().len(), calls_after_first);
    let outcome = apply_local_service_restart(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &target,
        NOW,
        &runner,
    );
    assert!(outcome.is_err());
    assert_eq!(runner.calls().len(), calls_after_first);
}

#[test]
fn local_audit_failure_blocks_side_effect() {
    let fixture = Fixture::new();
    let target = fixture.service();
    let signed = fixture.signed_intent_with(&target, SELF_04, NOW - 10, NOW + 60);
    let runner = FakeRunner::new();
    fs::write(fixture.layout.audit_log(), b"not-json\n").expect("corrupt audit");
    fs::set_permissions(
        fixture.layout.audit_log(),
        fs::Permissions::from_mode(0o600),
    )
    .expect("mode");
    let error = apply_local_service_restart(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &target,
        NOW,
        &runner,
    )
    .expect_err("audit failure must fail closed");
    assert!(runner.calls().is_empty(), "{error}");
}

#[test]
fn rec_02_post_swap_start_failure_rolls_back_original_data_dir() {
    let fixture = Fixture::new();
    let temp = tempfile::tempdir().expect("tempdir");
    let vp = temp.path().join("vp");
    fs::write(&vp, "#!/bin/sh\n").expect("vp");
    let plist = temp.path().join("daemon.plist");
    fs::write(&plist, "<plist/>").expect("plist");
    let (request, data) = zip_restore_fixture(&temp, &vp, &plist);
    let target = fixture.daemon_safe_mode();
    let owner_uid: u32 = 501;
    let signed = fixture.signed_restore_intent(&target, &request, owner_uid, NOW - 10, NOW + 60);
    let runner = FakeRunner::with_handler(move |request| {
        if request.args.iter().any(|arg| arg == "bootstrap") {
            return FakeResponse::failure(1, b"bootstrap failed".to_vec());
        }
        if request.args.iter().any(|arg| arg == "restore")
            && let Some(index) = request.args.iter().position(|arg| arg == "--data-dir")
            && let Some(fresh) = request.args.get(index + 1)
        {
            let _ = fs::create_dir_all(fresh);
            let _ = fs::write(Path::new(fresh).join("verlinpark.db"), "restored");
        }
        FakeResponse::ok(Vec::new())
    });
    let error = apply_local_verified_restore(
        &fixture.layout,
        fixture.uid,
        owner_uid,
        &fixture.record,
        &signed,
        &target,
        &request,
        NOW,
        &runner,
    )
    .expect_err("post-swap startup failure must surface");
    assert!(error.to_string().contains("bootstrap"), "{error}");
    assert!(data.is_dir(), "original data dir must be restored");
    assert_eq!(
        fs::read_to_string(data.join("verlinpark.db")).expect("original db"),
        "corrupt"
    );
    let chain = verify_audit_chain(&fixture.layout, fixture.uid).expect("audit chain");
    assert!(chain.entries >= 2, "failure audit must be recorded");
}

#[test]
fn every_action_class_fails_closed_on_transport_and_receipt_faults() {
    type TargetFn = fn(&Fixture) -> CustosActionTarget;
    let cases: Vec<(&str, TargetFn)> = vec![
        (RPR_01, |f| f.lease()),
        (RPR_02, |f| f.plan_task()),
        (RPR_03, |f| f.session_run()),
        (RPR_04, |f| f.session()),
        (RPR_05, |f| f.task_retry()),
        (RPR_06, |f| f.session()),
        (RPR_07, |f| f.process()),
        ("CTN-01", |f| f.session()),
        ("CTN-02", |f| f.session()),
        (CTN_03, |f| f.process()),
        (CTN_04, |f| f.worktree()),
        (CTN_05, |f| f.merge_entry()),
        (CTN_06, |f| f.project_dispatch()),
        ("CTN-07", |f| f.gui_lease()),
        (REC_03, |f| f.project_dispatch()),
        (REC_03, |f| f.daemon_safe_mode()),
        (REC_04, |f| f.daemon_safe_mode()),
    ];
    for (action, target_fn) in cases {
        for behavior in [Behavior::TransportError, Behavior::WrongReceipt] {
            let fixture = Fixture::new();
            let target = target_fn(&fixture);
            let signed = fixture.signed_intent_with(&target, action, NOW - 10, NOW + 60);
            let transport = fixture.transport(behavior.clone());
            apply_action(
                &fixture.layout,
                fixture.uid,
                &fixture.record,
                &signed,
                &target,
                &fixture.data_dir,
                NOW,
                Duration::from_millis(500),
                &transport,
            )
            .expect_err("fault must fail closed");
            let chain = verify_audit_chain(&fixture.layout, fixture.uid).expect("audit chain");
            assert_eq!(chain.entries, 0, "{action} {behavior:?}");
        }
    }
}

#[test]
fn discovery_must_be_private_regular_and_bounded() {
    let fixture = Fixture::new();
    let path = fixture.data_dir.join("run/daemon.json");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("mode");
    let error = crate::action::read_discovery(&fixture.data_dir).expect_err("world readable");
    assert!(error.to_string().contains("group/other"));

    let sentinel = fixture.data_dir.join("run/sentinel");
    fs::write(&sentinel, b"{}").expect("sentinel");
    let link = fixture.data_dir.join("run/link.json");
    std::os::unix::fs::symlink(&sentinel, &link).expect("symlink");
    fs::rename(&link, &path).expect("replace with symlink");
    assert!(crate::action::read_discovery(&fixture.data_dir).is_err());
}

#[test]
fn receipt_schema_is_the_shared_contract() {
    let target = RuntimeLeaseTarget {
        lease_id: "session:s1".into(),
        session_id: "s1".into(),
        daemon_id: "instance:1".into(),
        generation: 1,
    };
    let receipt = CustosActionReceipt::new(&target, &target.target_hash().expect("hash"), "11", 1);
    assert_eq!(receipt.schema, ACTION_RECEIPT_SCHEMA);
    assert_eq!(receipt.status, "applied");
    assert!(!receipt.replayed);
}

#[test]
fn discovery_owner_is_checked_against_expected_daemon_uid() {
    let fixture = Fixture::new();
    let discovery = crate::action::read_discovery_for_owner(&fixture.data_dir, fixture.uid)
        .expect("matching owner");
    assert_eq!(discovery.port, 4242);
    let error = crate::action::read_discovery_for_owner(&fixture.data_dir, fixture.uid + 1)
        .expect_err("wrong owner must fail");
    assert!(error.to_string().contains("expected daemon uid"), "{error}");

    let link_parent = fixture._temp.path().join("data-link");
    std::os::unix::fs::symlink(&fixture.data_dir, &link_parent).unwrap();
    assert!(
        crate::action::read_discovery_for_owner(&link_parent, fixture.uid).is_err(),
        "data dir symlink must be rejected"
    );

    let target = fixture.lease();
    let signed = fixture.signed_intent(&target);
    let transport = fixture.transport(Behavior::Success);
    let error = crate::action::apply_action_for_owner(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &target,
        &fixture.data_dir,
        fixture.uid + 1,
        NOW,
        Duration::from_millis(500),
        &transport,
    )
    .expect_err("redirected owner must fail before RPC");
    assert!(error.to_string().contains("expected daemon uid"), "{error}");
    assert!(transport.seen.lock().expect("seen").is_empty());
}

#[test]
fn discovery_run_dir_permissions_fail_closed() {
    let fixture = Fixture::new();
    let run_dir = fixture.data_dir.join("run");
    fs::set_permissions(&run_dir, fs::Permissions::from_mode(0o777)).expect("mode");
    let error = crate::action::read_discovery_for_owner(&fixture.data_dir, fixture.uid)
        .expect_err("world-writable run dir must fail");
    assert!(
        error.to_string().contains("group/other writable"),
        "{error}"
    );
}

#[test]
fn self_04_rejects_wrong_service_identity_or_stopped_state() {
    let fixture = Fixture::new();
    let target = fixture.service();
    for stdout in [
        b"system/com.other = {\n state = running\n pid = 101\n}\n".to_vec(),
        b"system/com.verlintas.custos-core = {\n state = exited\n}\n".to_vec(),
    ] {
        let fixture = Fixture::new();
        let signed = fixture.signed_intent_with(&target, SELF_04, NOW - 10, NOW + 60);
        let runner = FakeRunner::with_handler(move |request| {
            if request.args.first().map(String::as_str) == Some("print") {
                FakeResponse::ok(stdout.clone())
            } else {
                FakeResponse::ok(Vec::new())
            }
        });
        let error = apply_local_service_restart(
            &fixture.layout,
            fixture.uid,
            &fixture.record,
            &signed,
            &target,
            NOW,
            &runner,
        )
        .expect_err("weak launchctl postcondition must fail");
        assert!(
            error.to_string().contains("launchctl print postcondition"),
            "{error}"
        );
    }
}

#[test]
fn self_04_rejects_launchctl_path_program_and_owner_mismatch() {
    for (expected, replacement) in [
        ("com.verlintas.custos-core.plist", "other.plist"),
        ("/custos-role", "/other-program"),
        ("_custos_core", "_custos_warden"),
    ] {
        let fixture = Fixture::new();
        let fields = installed_service_print_fields(&fixture).replace(expected, replacement);
        let target = fixture.service();
        let signed = fixture.signed_intent_with(&target, SELF_04, NOW - 10, NOW + 60);
        let prints = std::sync::atomic::AtomicUsize::new(0);
        let runner = FakeRunner::with_handler(move |request| {
            if request.args.first().map(String::as_str) == Some("print") {
                let pid = 100 + prints.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return FakeResponse::ok(
                    format!(
                        "system/com.verlintas.custos-core = {{\n state = running\n pid = {pid}\n{fields}\n}}\n"
                    )
                    .into_bytes(),
                );
            }
            FakeResponse::ok(Vec::new())
        });
        let result = apply_local_service_restart(
            &fixture.layout,
            fixture.uid,
            &fixture.record,
            &signed,
            &target,
            NOW,
            &runner,
        );
        assert!(result.unwrap_err().to_string().contains("installed plist"));
        assert!(
            !runner
                .calls()
                .iter()
                .any(|call| call.args[0] == "kickstart")
        );
    }
}

#[test]
fn self_04_rejects_empty_launchctl_print_output() {
    let fixture = Fixture::new();
    let target = fixture.service();
    let signed = fixture.signed_intent_with(&target, SELF_04, NOW - 10, NOW + 60);
    let runner = FakeRunner::with_handler(|_| FakeResponse::ok(Vec::new()));
    let error = apply_local_service_restart(
        &fixture.layout,
        fixture.uid,
        &fixture.record,
        &signed,
        &target,
        NOW,
        &runner,
    )
    .expect_err("empty launchctl output must fail closed");
    assert!(error.to_string().contains("empty stdout"), "{error}");
}

#[test]
fn self_04_requires_a_new_pid_after_kickstart_but_accepts_running_change() {
    let verify = |first_pid: u32, second_pid: u32, expect_ok: bool| {
        let fixture = Fixture::new();
        let target = fixture.service();
        let signed = fixture.signed_intent_with(&target, SELF_04, NOW - 10, NOW + 60);
        let fields = installed_service_print_fields(&fixture);
        let prints = std::sync::atomic::AtomicUsize::new(0);
        let runner = FakeRunner::with_handler(move |request| {
            if request.args.first().map(String::as_str) == Some("print") {
                let index = prints.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let pid = if index == 0 { first_pid } else { second_pid };
                FakeResponse::ok(
                    format!(
                        "system/com.verlintas.custos-core = {{\n state = running\n pid = {pid}\n{fields}\n}}\n"
                    )
                    .into_bytes(),
                )
            } else {
                FakeResponse::ok(Vec::new())
            }
        });
        let result = apply_local_service_restart(
            &fixture.layout,
            fixture.uid,
            &fixture.record,
            &signed,
            &target,
            NOW,
            &runner,
        );
        assert_eq!(result.is_ok(), expect_ok, "{result:?}");
        if let Err(error) = result {
            assert!(error.to_string().contains("unchanged pid"), "{error}");
        }
    };
    verify(100, 100, false);
    verify(100, 101, true);
}

#[test]
fn rec_01_rejects_print_without_domain_identity_and_checks_pid() {
    let fixture = Fixture::new();
    let target = fixture.daemon_safe_mode();
    let owner_uid: u32 = 501;
    let hash =
        crate::action::daemon_restart_target_hash(&target, owner_uid).expect("REC-01 binding");
    let signed = fixture.signed_intent_with_hash(REC_01, &hash, NOW - 10, NOW + 60);
    let prints = std::sync::atomic::AtomicUsize::new(0);
    let runner = FakeRunner::with_handler(move |request| {
        if request.args.first().map(String::as_str) == Some("print") {
            let index = prints.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let pid = if index == 0 { 40 } else { 41 };
            FakeResponse::ok(
                format!(
                    "gui/{owner_uid}/com.verlinpark.daemon = {{\n state = running\n pid = {pid}\n}}\n"
                )
                .into_bytes(),
            )
        } else {
            FakeResponse::ok(Vec::new())
        }
    });
    let outcome = apply_local_daemon_restart(
        &fixture.layout,
        fixture.uid,
        owner_uid,
        &fixture.record,
        &signed,
        &target,
        NOW,
        &runner,
    )
    .expect("valid pid change succeeds");
    assert_eq!(outcome.receipt.action_id, REC_01);

    let fixture = Fixture::new();
    let signed = fixture.signed_intent_with_hash(REC_01, &hash, NOW - 10, NOW + 60);
    let runner = FakeRunner::with_handler(move |request| {
        if request.args.first().map(String::as_str) == Some("print") {
            FakeResponse::ok(b"gui/501/other.daemon = {\n state = running\n pid = 9\n}\n".to_vec())
        } else {
            FakeResponse::ok(Vec::new())
        }
    });
    let error = apply_local_daemon_restart(
        &fixture.layout,
        fixture.uid,
        owner_uid,
        &fixture.record,
        &signed,
        &target,
        NOW,
        &runner,
    )
    .expect_err("wrong service identity must fail");
    assert!(error.to_string().contains("expected service"), "{error}");
}

#[test]
fn publish_public_keys_has_explicit_expected_owner_and_mode() {
    let fixture = Fixture::new();
    let dir = crate::action::publish_public_keys(&fixture.layout, fixture.uid).expect("publish");
    assert_eq!(dir, fixture.layout.public_keys_dir());
    for path in [
        fixture.layout.published_install_key_public(),
        fixture.layout.published_role_key(Role::Core),
    ] {
        let metadata = fs::metadata(&path).expect("published key metadata");
        assert_eq!(metadata.uid(), fixture.uid);
        assert_eq!(metadata.mode() & 0o777, 0o444);
    }
}
