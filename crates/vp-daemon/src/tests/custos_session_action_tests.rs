//! Daemon-side CUSTOS L3a cooperative session containment tests.
//!
//! All state is a temp store/repository and a local fake provider. Nothing here
//! calls sudo, writes `/Library`, starts the real daemon, or signals a process.

mod custos_session_action_rpc_tests {
    use crate::tests::*;
    use async_trait::async_trait;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use futures_util::stream;
    use ring::signature::{Ed25519KeyPair, KeyPair as _};
    use serde_json::{Value, json};
    use std::path::Path;
    use std::process::Command;
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};
    use tempfile::TempDir;
    use tokio::sync::Semaphore;
    use vp_core::agent::{AgentConfig, AgentService, CapacityController, ScopeLocks};
    use vp_core::custos_guard::{CUSTOS_PROJECT_DISPATCH_FROZEN, CustosGuard};
    use vp_core::process_supervisor::StartSpec;
    use vp_core::tools::{ToolContext, ToolRegistry};
    use vp_protocol::custos::{
        ACTION_ATTESTATION_SCHEMA, CONTAINMENT_KIND_MERGE_ENTRY, CONTAINMENT_KIND_WORKTREE,
        CUSTOS_ACTION_CTN_01, CUSTOS_ACTION_CTN_02, CUSTOS_ACTION_CTN_03, CUSTOS_ACTION_CTN_04,
        CUSTOS_ACTION_CTN_05, CUSTOS_ACTION_CTN_06, CUSTOS_ACTION_CTN_07, CUSTOS_ACTION_EXPIRED,
        CUSTOS_ACTION_REC_03, CUSTOS_ACTION_REC_04, CUSTOS_ACTION_REPLAYED, CUSTOS_ACTION_RPR_03,
        CUSTOS_ACTION_RPR_04, CUSTOS_ACTION_RPR_05, CUSTOS_ACTION_RPR_06, CUSTOS_ACTION_RPR_07,
        CUSTOS_ACTION_UNAVAILABLE, CUSTOS_ATTESTATION_INVALID, CUSTOS_GUI_LEASE_LIVE,
        CUSTOS_MERGE_QUARANTINED, CUSTOS_POSTCONDITION_FAILED, CUSTOS_PROCESS_POLICY_OFF,
        CUSTOS_PROJECTION_REPAIR_UNAVAILABLE, CUSTOS_RUN_POLICY_OFF, CUSTOS_SAFE_MODE,
        CUSTOS_SESSION_IMPORTED, CUSTOS_SESSION_NOT_RUNNING, CUSTOS_SESSION_STATUS_MISMATCH,
        CUSTOS_TARGET_MISMATCH, CUSTOS_TASK_RETRY_MISSING, CustosActionApplyParams,
        CustosActionAttestation, CustosActionTarget, DaemonTarget, GUI_POSTCONDITION_RELEASED,
        GuiLeaseTarget, MERGE_ENTRY_POSTCONDITION_QUARANTINED, MergeEntryQuarantineTarget,
        PROCESS_POSTCONDITION_STOPPED, PROJECT_CONTAINMENT_MODE_SAFE_MODE,
        PROJECT_POSTCONDITION_DISPATCH_FROZEN, PROJECT_POSTCONDITION_SAFE_MODE,
        PROJECTION_POSTCONDITION_CONSISTENT, PROJECTION_POSTCONDITION_REPAIRED,
        PlanTaskRetryTarget, ProjectDispatchTarget, RuntimeLeaseTarget,
        SCRATCH_POSTCONDITION_ABSENT, SCRATCH_POSTCONDITION_CLEANED, SessionRunTarget,
        SessionTarget, SupervisedProcessTarget, WORKTREE_POSTCONDITION_QUARANTINED,
        WorktreeQuarantineTarget, action_install_key_id,
    };
    use vp_protocol::types::{ApprovalMode, PlanDepartment, PlanTask, RoleModels, TeamPlan};
    use vp_providers::{ChatRequest, EventStream, Provider, ProviderError, StreamEvent};

    const INSTALL_ID: &str = "install-session-action-test";
    const EPOCH: u64 = 11;

    fn now_unix() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }

    fn init_repo(path: &Path) {
        let run = |args: &[&str]| {
            let status = Command::new("git")
                .args(args)
                .current_dir(path)
                .status()
                .expect("git");
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.name", "CUSTOS Test"]);
        run(&["config", "user.email", "custos@example.test"]);
        std::fs::write(path.join("README.md"), "custos session action\n").unwrap();
        run(&["add", "README.md"]);
        run(&["commit", "-q", "-m", "initial"]);
    }

    /// A provider that signals when it has been reached and blocks until the
    /// test releases it. This keeps one run alive while the containment action
    /// is applied without depending on wall-clock racing inside the run loop.
    struct GateProvider {
        started: Arc<Semaphore>,
        release: Arc<Semaphore>,
    }

    #[async_trait]
    impl Provider for GateProvider {
        fn id(&self) -> &str {
            "gate"
        }

        async fn stream_chat(&self, _request: ChatRequest) -> Result<EventStream, ProviderError> {
            self.started.add_permits(1);
            self.release.acquire().await.expect("release").forget();
            Ok(Box::pin(stream::iter(vec![
                Ok(StreamEvent::TextDelta("done".into())),
                Ok(StreamEvent::Done),
            ])))
        }
    }

    struct Fixture {
        _temp: TempDir,
        store: Store,
        state: AppState,
        session_id: String,
        key: Ed25519KeyPair,
        key_bytes: [u8; 32],
        marker: std::path::PathBuf,
        started: Arc<Semaphore>,
        release: Arc<Semaphore>,
    }

    impl Fixture {
        async fn new() -> Self {
            let temp = TempDir::new().unwrap();
            let data = temp.path().join("data");
            std::fs::create_dir_all(&data).unwrap();
            let repo = temp.path().join("repo");
            std::fs::create_dir_all(&repo).unwrap();
            init_repo(&repo);
            let store = Store::open(&data).unwrap();
            let project = store
                .add_project(repo.to_str().unwrap(), Some("custos session action"))
                .unwrap();

            let key = Ed25519KeyPair::from_seed_unchecked(&[13u8; 32]).unwrap();
            let mut key_bytes = [0u8; 32];
            key_bytes.copy_from_slice(key.public_key().as_ref());
            let keys = temp.path().join("custos/public/keys");
            std::fs::create_dir_all(&keys).unwrap();
            write_public_key(&keys.join("install.pub"), &key_bytes);
            let marker = temp.path().join("custos/public/advanced.json");
            write_marker(
                &marker,
                INSTALL_ID,
                EPOCH,
                &action_install_key_id(&key_bytes),
            );

            let guard = CustosGuard::at_unverified(&marker, false);
            let engine = Engine::new(store.clone()).with_custos_guard(guard);
            let started = Arc::new(Semaphore::new(0));
            let release = Arc::new(Semaphore::new(0));
            let provider = Arc::new(GateProvider {
                started: started.clone(),
                release: release.clone(),
            });
            let config = AgentConfig {
                provider,
                provider_name: "gate".into(),
                model: "test".into(),
                role_models: RoleModels::default(),
                base_url: None,
                max_turns: Some(2),
                max_tokens: Some(256),
                max_managers: 1,
                max_workers: 1,
                max_labour: 1,
                auto_expand_workers: false,
                integration_command: None,
                tools: ToolRegistry::default_tools(),
                max_active_sessions: 4,
                scope_locks: Arc::new(ScopeLocks::with_store(store.clone())),
                capacity: Arc::new(CapacityController::new(2, 2)),
                provider_idle_timeout_secs: 300,
                question_timeout_secs: 1800,
                approval_mode: ApprovalMode::default(),
                delegate_approvals: false,
                approval_timeout_secs: 600,
                compact_after_tokens: 0,
                compact_keep_messages: 8,
                compact_keep_tokens: 15_000,
                compact_prepare_ratio: 0.6,
                context_window: 0,
            };
            let agent = AgentService::configured(engine.clone(), config);
            let state = AppState {
                agent,
                engine: engine.clone(),
                token: Arc::new("test-token".into()),
                data_dir: data,
                started_at: now_rfc3339(),
                started: Instant::now(),
                pid: std::process::id(),
            };
            let session = engine
                .create_session(project.id.clone(), "contain me".into(), None)
                .await
                .expect("session");
            Self {
                _temp: temp,
                store,
                state,
                session_id: session.id,
                key,
                key_bytes,
                marker,
                started,
                release,
            }
        }

        async fn start_blocked_run(&self) {
            self.state
                .agent
                .start(&self.session_id, "run until contained")
                .await
                .expect("start");
            tokio::time::timeout(Duration::from_secs(10), self.started.acquire())
                .await
                .expect("provider reached")
                .expect("started permit")
                .forget();
        }

        async fn finish_run(&self) {
            self.release.add_permits(1);
            self.state.agent.cancel(&self.session_id);
            for _ in 0..100 {
                if let Ok(Some(session)) = self.store.get_session(&self.session_id)
                    && matches!(
                        session.status.as_str(),
                        "idle" | "failed" | "cancelled" | "landed" | "interrupted"
                    )
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        fn session_target(&self, expected_status: Option<&str>) -> CustosActionTarget {
            CustosActionTarget::Session(SessionTarget {
                session_id: self.session_id.clone(),
                expected_status: expected_status.map(str::to_string),
            })
        }

        fn attestation(
            &self,
            target: &CustosActionTarget,
            action_id: &str,
            intent_id: &str,
            issued: i64,
            expires: i64,
        ) -> CustosActionAttestation {
            let mut attestation = CustosActionAttestation {
                schema: ACTION_ATTESTATION_SCHEMA.into(),
                install_id: INSTALL_ID.into(),
                action_id: action_id.into(),
                intent_id: intent_id.into(),
                intent_hash: "22".repeat(32),
                target_hash: target.target_hash_for_action(action_id).unwrap(),
                epoch: EPOCH,
                issued_at_unix: issued,
                expires_at_unix: expires,
                key_id: action_install_key_id(&self.key_bytes),
                signature: None,
            };
            let message = attestation.signing_message().unwrap();
            attestation.signature = Some(BASE64.encode(self.key.sign(&message).as_ref()));
            attestation
        }

        fn params(
            &self,
            target: &CustosActionTarget,
            action_id: &str,
            intent_id: &str,
        ) -> CustosActionApplyParams {
            CustosActionApplyParams {
                target: target.clone(),
                attestation: self.attestation(
                    target,
                    action_id,
                    intent_id,
                    now_unix() - 1,
                    now_unix() + 60,
                ),
                intent: None,
                challenge: None,
                challenge_response: None,
            }
        }
    }

    fn write_public_key(path: &Path, bytes: &[u8]) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).ok();
        std::fs::write(path, bytes).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o444)).unwrap();
    }

    fn write_marker(path: &Path, install_id: &str, epoch: u64, key_id: &str) {
        use std::os::unix::fs::PermissionsExt;
        let marker = vp_protocol::custos::CustosAdvancedMarker {
            schema: vp_protocol::custos::ADVANCED_MARKER_SCHEMA.into(),
            install_id: install_id.into(),
            build_hash: "build".into(),
            charter_hash: "charter".into(),
            root_key_id: key_id.into(),
            created_at: "2026-11-29T00:00:00Z".into(),
            tier: Some("advanced".into()),
            epoch: Some(epoch),
            installed_at_unix: Some(1_764_460_800),
            key_history_generation: 0,
            signature: None,
        };
        std::fs::write(path, serde_json::to_vec(&marker).unwrap()).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    async fn call(state: &AppState, params: Value) -> Result<Value, vp_protocol::rpc::RpcError> {
        let response = dispatch(
            state,
            vp_protocol::rpc::RpcRequest::new(json!(1), "custos.action.apply", params),
        )
        .await;
        match (response.result, response.error) {
            (Some(result), None) => Ok(result),
            (_, Some(error)) => Err(error),
            _ => panic!("malformed RPC response"),
        }
    }

    async fn call_method(
        state: &AppState,
        method: &str,
        params: Value,
    ) -> Result<Value, vp_protocol::rpc::RpcError> {
        let response = dispatch(
            state,
            vp_protocol::rpc::RpcRequest::new(json!(1), method, params),
        )
        .await;
        match (response.result, response.error) {
            (Some(result), None) => Ok(result),
            (_, Some(error)) => Err(error),
            _ => panic!("malformed RPC response"),
        }
    }

    fn typed_code(error: &vp_protocol::rpc::RpcError) -> &str {
        error
            .data
            .as_ref()
            .and_then(|data| data.get("code"))
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    fn session_status(fixture: &Fixture) -> String {
        fixture
            .store
            .get_session(&fixture.session_id)
            .unwrap()
            .expect("session")
            .status
    }

    fn session_events(fixture: &Fixture) -> Vec<vp_protocol::types::Event> {
        fixture
            .store
            .list_events(&fixture.session_id, 0, 500)
            .unwrap()
    }

    #[tokio::test]
    async fn ctn_01_pause_records_a_requested_receipt_event_and_replay() {
        let fixture = Fixture::new().await;
        fixture.start_blocked_run().await;
        assert_eq!(session_status(&fixture), "running");

        let target = fixture.session_target(Some("running"));
        let params = fixture.params(&target, CUSTOS_ACTION_CTN_01, &"71".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("pause");
        assert_eq!(result["action_id"], CUSTOS_ACTION_CTN_01);
        assert_eq!(result["status"], "requested");
        assert_eq!(result["postcondition"], "pause_requested");
        assert_eq!(result["replayed"], false);
        assert_eq!(result["session_id"], fixture.session_id);
        assert_eq!(result["lease_id"], "");
        assert_eq!(result["generation"], 0);
        assert_eq!(session_status(&fixture), "paused");

        let events = session_events(&fixture);
        assert!(
            events.iter().any(|event| event.kind == "agent.paused"),
            "pause path must append agent.paused"
        );
        let applied = events
            .iter()
            .find(|event| {
                event.kind == "custos.action.applied"
                    && event.payload["action_id"] == CUSTOS_ACTION_CTN_01
            })
            .expect("custos action event");
        assert_eq!(applied.payload["postcondition"], "pause_requested");
        assert_eq!(applied.payload["status"], "requested");
        assert_eq!(applied.payload["session_status"], "paused");

        let seq = fixture
            .store
            .latest_session_seq(&fixture.session_id)
            .unwrap();
        let replay = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("replay");
        assert_eq!(replay["replayed"], true);
        assert_eq!(
            fixture
                .store
                .latest_session_seq(&fixture.session_id)
                .unwrap(),
            seq,
            "replay must not append a second event"
        );

        let different = fixture.session_target(Some("paused"));
        let conflict = fixture.params(&different, CUSTOS_ACTION_CTN_01, &"71".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&conflict).unwrap())
            .await
            .expect_err("different target must conflict");
        assert_eq!(typed_code(&error), CUSTOS_ACTION_REPLAYED);

        fixture.finish_run().await;
        // Replay remains a success after the run has ended: the receipt is the
        // idempotency record, and replay must not require a second live run.
        let replay = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("terminal replay");
        assert_eq!(replay["replayed"], true);
    }

    #[tokio::test]
    async fn ctn_02_preempt_records_a_requested_receipt_event_and_replay() {
        let fixture = Fixture::new().await;
        fixture.start_blocked_run().await;

        let target = fixture.session_target(Some("running"));
        let params = fixture.params(&target, CUSTOS_ACTION_CTN_02, &"72".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("preempt");
        assert_eq!(result["action_id"], CUSTOS_ACTION_CTN_02);
        assert_eq!(result["status"], "requested");
        assert_eq!(result["postcondition"], "preempt_requested");
        assert_eq!(result["replayed"], false);
        assert_eq!(result["lease_id"], "");
        assert_eq!(result["generation"], 0);

        let events = session_events(&fixture);
        assert!(
            events
                .iter()
                .any(|event| event.kind == "session.preempt_requested"),
            "preempt path must append session.preempt_requested"
        );
        let applied = events
            .iter()
            .find(|event| {
                event.kind == "custos.action.applied"
                    && event.payload["action_id"] == CUSTOS_ACTION_CTN_02
            })
            .expect("custos action event");
        assert_eq!(applied.payload["postcondition"], "preempt_requested");

        let replay = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("replay");
        assert_eq!(replay["replayed"], true);

        fixture.finish_run().await;
        // The run must not claim success; preemption is terminal.
        let terminal_events = session_events(&fixture);
        assert!(
            terminal_events
                .iter()
                .any(|event| event.kind == "session.preempted" || event.kind == "agent.cancelled"),
            "preemption should terminate the run"
        );
    }

    #[tokio::test]
    async fn session_actions_require_a_live_non_imported_session() {
        let fixture = Fixture::new().await;
        let idle = fixture.session_target(None);
        let params = fixture.params(&idle, CUSTOS_ACTION_CTN_01, &"73".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("no live run");
        assert_eq!(typed_code(&error), CUSTOS_SESSION_NOT_RUNNING);

        fixture
            .store
            .update_session_status(&fixture.session_id, "failed")
            .unwrap();
        let params = fixture.params(&idle, CUSTOS_ACTION_CTN_01, &"74".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("terminal run");
        assert_eq!(typed_code(&error), CUSTOS_SESSION_NOT_RUNNING);

        fixture
            .store
            .update_session_status(&fixture.session_id, "imported")
            .unwrap();
        let params = fixture.params(&idle, CUSTOS_ACTION_CTN_01, &"75".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("imported archive");
        assert_eq!(typed_code(&error), CUSTOS_SESSION_IMPORTED);

        let missing = CustosActionTarget::Session(SessionTarget {
            session_id: "missing-session".into(),
            expected_status: None,
        });
        let params = fixture.params(&missing, CUSTOS_ACTION_CTN_01, &"76".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("missing session");
        assert_eq!(typed_code(&error), CUSTOS_SESSION_NOT_RUNNING);
    }

    #[tokio::test]
    async fn session_actions_reject_wrong_expected_status_and_target_kind() {
        let fixture = Fixture::new().await;
        fixture.start_blocked_run().await;
        let target = fixture.session_target(Some("idle"));
        let params = fixture.params(&target, CUSTOS_ACTION_CTN_01, &"77".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("status mismatch");
        assert_eq!(typed_code(&error), CUSTOS_SESSION_STATUS_MISMATCH);
        assert_eq!(session_status(&fixture), "running");

        let lease = CustosActionTarget::RuntimeLease(RuntimeLeaseTarget {
            lease_id: format!("session:{}", fixture.session_id),
            session_id: fixture.session_id.clone(),
            daemon_id: "foreign:1".into(),
            generation: 1,
        });
        let params = fixture.params(&lease, CUSTOS_ACTION_CTN_01, &"78".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("target kind mismatch");
        assert_eq!(typed_code(&error), CUSTOS_TARGET_MISMATCH);

        fixture.finish_run().await;
    }

    #[tokio::test]
    async fn ctn_bad_attestation_marker_epoch_and_expiry_are_typed() {
        let fixture = Fixture::new().await;
        let target = fixture.session_target(Some("running"));

        let mut params = fixture.params(&target, CUSTOS_ACTION_CTN_01, &"81".repeat(16));
        params.attestation.signature = Some(BASE64.encode([0u8; 64]));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("bad signature");
        assert_eq!(typed_code(&error), CUSTOS_ATTESTATION_INVALID);

        let mut params = fixture.params(&target, CUSTOS_ACTION_CTN_02, &"82".repeat(16));
        params.attestation = fixture.attestation(
            &target,
            CUSTOS_ACTION_CTN_02,
            &"82".repeat(16),
            now_unix() - 120,
            now_unix() - 1,
        );
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("expired");
        assert_eq!(typed_code(&error), CUSTOS_ACTION_EXPIRED);

        write_marker(
            &fixture.marker,
            INSTALL_ID,
            EPOCH + 1,
            &action_install_key_id(&fixture.key_bytes),
        );
        let params = fixture.params(&target, CUSTOS_ACTION_CTN_01, &"83".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("epoch");
        assert_eq!(typed_code(&error), CUSTOS_ATTESTATION_INVALID);

        write_marker(
            &fixture.marker,
            "different-install",
            EPOCH,
            &action_install_key_id(&fixture.key_bytes),
        );
        let params = fixture.params(&target, CUSTOS_ACTION_CTN_01, &"84".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("install");
        assert_eq!(typed_code(&error), CUSTOS_ATTESTATION_INVALID);

        std::fs::remove_file(&fixture.marker).unwrap();
        let params = fixture.params(&target, CUSTOS_ACTION_CTN_02, &"85".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("observer");
        assert_eq!(typed_code(&error), CUSTOS_ACTION_UNAVAILABLE);
    }

    #[tokio::test]
    async fn rpr_04_repairs_covered_projection_drift_and_replays() {
        let fixture = Fixture::new().await;
        fixture
            .store
            .update_session_status(&fixture.session_id, "failed")
            .unwrap();
        assert_eq!(session_status(&fixture), "failed");

        let target = fixture.session_target(Some("failed"));
        let params = fixture.params(&target, CUSTOS_ACTION_RPR_04, &"a1".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("repair");
        assert_eq!(result["action_id"], CUSTOS_ACTION_RPR_04);
        assert_eq!(result["status"], "applied");
        assert_eq!(result["postcondition"], PROJECTION_POSTCONDITION_REPAIRED);
        assert_eq!(result["target_kind"], "session");
        assert_eq!(result["target_ref"], fixture.session_id);
        assert_eq!(result["replayed"], false);
        assert_eq!(session_status(&fixture), "draft");

        let events = session_events(&fixture);
        assert!(
            events.iter().any(|event| event.kind == "session.repaired"),
            "the covered repair event must be recorded"
        );
        assert!(events.iter().any(|event| {
            event.kind == "custos.action.applied"
                && event.payload["action_id"] == CUSTOS_ACTION_RPR_04
        }));

        let seq = fixture
            .store
            .latest_session_seq(&fixture.session_id)
            .unwrap();
        let replay = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("replay");
        assert_eq!(replay["replayed"], true);
        assert_eq!(
            fixture
                .store
                .latest_session_seq(&fixture.session_id)
                .unwrap(),
            seq
        );

        let target = fixture.session_target(Some("draft"));
        let params = fixture.params(&target, CUSTOS_ACTION_RPR_04, &"a2".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("consistent");
        assert_eq!(result["postcondition"], PROJECTION_POSTCONDITION_CONSISTENT);
    }

    #[tokio::test]
    async fn rpr_04_rejects_active_and_imported_sessions() {
        let fixture = Fixture::new().await;
        fixture.start_blocked_run().await;
        let target = fixture.session_target(Some("running"));
        let params = fixture.params(&target, CUSTOS_ACTION_RPR_04, &"b1".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("active");
        assert_eq!(typed_code(&error), CUSTOS_PROJECTION_REPAIR_UNAVAILABLE);
        fixture.finish_run().await;

        fixture
            .store
            .update_session_status(&fixture.session_id, "imported")
            .unwrap();
        let target = fixture.session_target(Some("imported"));
        let params = fixture.params(&target, CUSTOS_ACTION_RPR_04, &"b2".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("imported");
        assert_eq!(typed_code(&error), CUSTOS_SESSION_IMPORTED);
    }

    #[tokio::test]
    async fn rpr_06_cleans_stale_session_scratch_and_replays() {
        let fixture = Fixture::new().await;
        fixture
            .store
            .update_session_status(&fixture.session_id, "idle")
            .unwrap();
        let scratch = fixture
            .state
            .data_dir
            .join("sandbox")
            .join(&fixture.session_id);
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::write(scratch.join("cache.bin"), b"cache").unwrap();
        let old = SystemTime::now() - Duration::from_secs(7_200);
        std::fs::File::open(&scratch)
            .unwrap()
            .set_modified(old)
            .unwrap();

        let target = fixture.session_target(Some("idle"));
        let params = fixture.params(&target, CUSTOS_ACTION_RPR_06, &"c1".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("clean scratch");
        assert_eq!(result["action_id"], CUSTOS_ACTION_RPR_06);
        assert_eq!(result["status"], "applied");
        assert_eq!(result["postcondition"], SCRATCH_POSTCONDITION_CLEANED);
        assert_eq!(result["target_kind"], "session");
        assert!(!scratch.exists());
        let events = session_events(&fixture);
        assert!(events.iter().any(|event| {
            event.kind == "session.scratch.cleaned"
                && event.payload["bytes_freed"].as_u64() == Some(5)
        }));
        assert!(events.iter().any(|event| {
            event.kind == "custos.action.applied"
                && event.payload["action_id"] == CUSTOS_ACTION_RPR_06
        }));

        let seq = fixture
            .store
            .latest_session_seq(&fixture.session_id)
            .unwrap();
        let replay = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("replay");
        assert_eq!(replay["replayed"], true);
        assert_eq!(
            fixture
                .store
                .latest_session_seq(&fixture.session_id)
                .unwrap(),
            seq
        );

        let target = fixture.session_target(Some("idle"));
        let params = fixture.params(&target, CUSTOS_ACTION_RPR_06, &"c2".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("absent scratch");
        assert_eq!(result["postcondition"], SCRATCH_POSTCONDITION_ABSENT);
    }

    #[tokio::test]
    async fn rpr_07_requires_policy_and_reports_a_missing_target() {
        let fixture = Fixture::new().await;
        let target = CustosActionTarget::Process(SupervisedProcessTarget {
            session_id: fixture.session_id.clone(),
            process_id: "proc-missing".into(),
            state: "lost".into(),
            command_hash: "33".repeat(32),
        });
        let params = fixture.params(&target, CUSTOS_ACTION_RPR_07, &"d1".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("policy off");
        assert_eq!(typed_code(&error), CUSTOS_PROCESS_POLICY_OFF);
    }

    #[tokio::test]
    async fn rpr_05_requeues_an_interrupted_task_without_resetting_attempts() {
        let fixture = Fixture::new().await;
        let project_id = fixture
            .store
            .get_session(&fixture.session_id)
            .unwrap()
            .expect("session")
            .project_id;
        let plan = TeamPlan {
            goal: "custos retry".into(),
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
        };
        let event = fixture
            .store
            .append_event(
                &fixture.session_id,
                "team_plan.submitted",
                serde_json::to_value(&plan).unwrap(),
            )
            .unwrap();
        fixture
            .store
            .sync_plan_tasks(&fixture.session_id, &project_id, event.seq, &plan)
            .unwrap();
        let claimed = fixture
            .store
            .claim_plan_tasks(&fixture.session_id, event.seq, &["T1".into()])
            .unwrap();
        fixture
            .store
            .interrupt_session_plan_tasks(&fixture.session_id, "simulated restart")
            .unwrap();
        fixture
            .store
            .update_session_status(&fixture.session_id, "idle")
            .unwrap();
        let target = CustosActionTarget::PlanTaskRetry(PlanTaskRetryTarget {
            session_id: fixture.session_id.clone(),
            plan_seq: event.seq,
            task_id: "T1".into(),
            status: "interrupted".into(),
            attempts: claimed[0].attempts,
        });
        let params = fixture.params(&target, CUSTOS_ACTION_RPR_05, &"e3".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("retry task");
        assert_eq!(result["action_id"], CUSTOS_ACTION_RPR_05);
        assert_eq!(result["status"], "applied");
        assert_eq!(result["postcondition"], "task_retry_queued");
        assert_eq!(result["target_kind"], "plan_task_retry");
        assert_eq!(result["target_ref"], "T1");
        let task = fixture
            .store
            .list_plan_tasks(None, Some(fixture.session_id.as_str()))
            .unwrap()
            .into_iter()
            .find(|task| task.task_id == "T1")
            .expect("task");
        assert_eq!(task.status, "pending");
        assert_eq!(task.attempts, claimed[0].attempts);

        let seq = fixture
            .store
            .latest_session_seq(&fixture.session_id)
            .unwrap();
        let replay = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("replay");
        assert_eq!(replay["replayed"], true);
        assert_eq!(
            fixture
                .store
                .latest_session_seq(&fixture.session_id)
                .unwrap(),
            seq
        );
    }

    #[tokio::test]
    async fn rpr_03_requires_auto_resume_and_rpr_05_reports_a_missing_task() {
        let fixture = Fixture::new().await;
        let run_target = CustosActionTarget::SessionRun(SessionRunTarget {
            session_id: fixture.session_id.clone(),
            run_id: "run-missing".into(),
            status: "interrupted".into(),
            attempt: 1,
        });
        let params = fixture.params(&run_target, CUSTOS_ACTION_RPR_03, &"e1".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("auto_resume off");
        assert_eq!(typed_code(&error), CUSTOS_RUN_POLICY_OFF);

        let task_target = CustosActionTarget::PlanTaskRetry(PlanTaskRetryTarget {
            session_id: fixture.session_id.clone(),
            plan_seq: 1,
            task_id: "T1".into(),
            status: "interrupted".into(),
            attempts: 1,
        });
        let params = fixture.params(&task_target, CUSTOS_ACTION_RPR_05, &"e2".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("missing task");
        assert_eq!(typed_code(&error), CUSTOS_TASK_RETRY_MISSING);
    }

    #[tokio::test]
    async fn ctn_03_stops_a_verified_supervised_process_group() {
        let fixture = Fixture::new().await;
        let repo = fixture._temp.path().join("repo");
        std::fs::create_dir_all(repo.join("home")).unwrap();
        let context = ToolContext {
            root: repo.clone(),
            project_root: repo.clone(),
            sandbox_root: fixture
                .state
                .data_dir
                .join("sandbox")
                .join(&fixture.session_id),
            secret_roots: Vec::new(),
            network_allowed: true,
            home: repo.join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: None,
            remote: None,
            session_id: Some(fixture.session_id.clone()),
            agent_id: None,
            task_id: None,
            process_supervisor: Some(fixture.state.engine.process_supervisor().clone()),
            test_cache: None,
        };
        let row = fixture
            .state
            .engine
            .process_supervisor()
            .start(
                &fixture.session_id,
                &context,
                &StartSpec {
                    command: "sleep 30".into(),
                    ..StartSpec::default()
                },
            )
            .await
            .expect("start process");
        let target = CustosActionTarget::Process(SupervisedProcessTarget {
            session_id: fixture.session_id.clone(),
            process_id: row.id.clone(),
            state: row.state.clone(),
            command_hash: row.command_hash.clone(),
        });
        let params = fixture.params(&target, CUSTOS_ACTION_CTN_03, &"f1".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("stop process");
        assert_eq!(result["action_id"], CUSTOS_ACTION_CTN_03);
        assert_eq!(result["status"], "applied");
        assert_eq!(result["postcondition"], PROCESS_POSTCONDITION_STOPPED);
        let stopped = fixture
            .store
            .get_supervised_process(&fixture.session_id, &row.id)
            .unwrap()
            .expect("process");
        assert!(matches!(
            stopped.state.as_str(),
            "stopped" | "exited" | "lost"
        ));
    }

    #[tokio::test]
    async fn ctn_07_releases_only_an_expired_gui_lease() {
        let fixture = Fixture::new().await;
        let lease = match fixture
            .store
            .acquire_computer_lease("gui", "owner-1", &fixture.session_id, "agent-1", "Agent", 0)
            .unwrap()
        {
            vp_store::store::ComputerLeaseAttempt::Acquired { lease, .. } => lease,
            other => panic!("unexpected lease attempt: {other:?}"),
        };
        let target = CustosActionTarget::GuiLease(GuiLeaseTarget {
            lease_id: lease.lease_id.clone(),
            generation: lease.generation,
            surface: lease.surface.clone(),
            session_id: lease.session_id.clone(),
            expires_at: lease.expires_at.clone(),
        });
        let params = fixture.params(&target, CUSTOS_ACTION_CTN_07, &"f2".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("release lease");
        assert_eq!(result["action_id"], CUSTOS_ACTION_CTN_07);
        assert_eq!(result["status"], "applied");
        assert_eq!(result["postcondition"], GUI_POSTCONDITION_RELEASED);
        assert!(
            fixture
                .store
                .computer_lease(&lease.lease_id)
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn ctn_07_refuses_a_live_gui_lease() {
        let fixture = Fixture::new().await;
        let lease = match fixture
            .store
            .acquire_computer_lease(
                "gui",
                "owner-2",
                &fixture.session_id,
                "agent-2",
                "Agent",
                60,
            )
            .unwrap()
        {
            vp_store::store::ComputerLeaseAttempt::Acquired { lease, .. } => lease,
            other => panic!("unexpected lease attempt: {other:?}"),
        };
        let target = CustosActionTarget::GuiLease(GuiLeaseTarget {
            lease_id: lease.lease_id.clone(),
            generation: lease.generation,
            surface: lease.surface.clone(),
            session_id: lease.session_id.clone(),
            expires_at: lease.expires_at.clone(),
        });
        let params = fixture.params(&target, CUSTOS_ACTION_CTN_07, &"f3".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("live lease");
        assert_eq!(typed_code(&error), CUSTOS_GUI_LEASE_LIVE);
        fixture
            .state
            .engine
            .release_computer_lease(&lease.lease_id)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn ctn_04_quarantines_the_session_branch_and_blocks_enqueue() {
        let fixture = Fixture::new().await;
        let session = fixture
            .store
            .get_session(&fixture.session_id)
            .unwrap()
            .expect("session");
        let branch = session.branch.clone().expect("session branch");
        let project_id = session.project_id.clone();
        let target = CustosActionTarget::Worktree(WorktreeQuarantineTarget {
            session_id: fixture.session_id.clone(),
            branch: branch.clone(),
        });
        let params = fixture.params(&target, CUSTOS_ACTION_CTN_04, &"a4".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("quarantine worktree");
        assert_eq!(result["action_id"], CUSTOS_ACTION_CTN_04);
        assert_eq!(result["postcondition"], WORKTREE_POSTCONDITION_QUARANTINED);
        let active = fixture
            .store
            .active_custos_containment(
                &project_id,
                CONTAINMENT_KIND_WORKTREE,
                &format!("{}:{}", fixture.session_id, branch),
            )
            .unwrap()
            .expect("active containment");
        assert_eq!(active.status, "active");
        let error = fixture
            .state
            .engine
            .ensure_custos_merge_allowed(&fixture.session_id, &branch, None)
            .await
            .expect_err("merge blocked");
        assert!(format!("{error}").contains(CUSTOS_MERGE_QUARANTINED));
    }

    #[tokio::test]
    async fn ctn_05_quarantines_a_merge_entry_and_can_be_cleared() {
        let fixture = Fixture::new().await;
        let session = fixture
            .store
            .get_session(&fixture.session_id)
            .unwrap()
            .expect("session");
        let repo = fixture._temp.path().join("repo");
        let head = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo)
            .output()
            .expect("git head");
        let head = String::from_utf8_lossy(&head.stdout).trim().to_string();
        let branch = session.branch.clone().expect("session branch");
        let entry = fixture
            .state
            .engine
            .enqueue_merge(
                &fixture.session_id,
                "agent-1",
                "Worker",
                None,
                &branch,
                &head,
                &head,
                Some("test entry".into()),
            )
            .await
            .expect("enqueue");
        let target = CustosActionTarget::MergeEntry(MergeEntryQuarantineTarget {
            session_id: fixture.session_id.clone(),
            entry_id: entry.id.clone(),
        });
        let params = fixture.params(&target, CUSTOS_ACTION_CTN_05, &"a5".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("quarantine entry");
        assert_eq!(result["action_id"], CUSTOS_ACTION_CTN_05);
        assert_eq!(
            result["postcondition"],
            MERGE_ENTRY_POSTCONDITION_QUARANTINED
        );
        let active = fixture
            .store
            .active_custos_containment(&session.project_id, CONTAINMENT_KIND_MERGE_ENTRY, &entry.id)
            .unwrap()
            .expect("active containment");
        let error = fixture
            .state
            .engine
            .ensure_custos_merge_allowed(&fixture.session_id, &branch, Some(&entry.id))
            .await
            .expect_err("merge blocked");
        assert!(format!("{error}").contains(CUSTOS_MERGE_QUARANTINED));
        fixture
            .store
            .clear_custos_containment(
                &active.id,
                &vp_protocol::now_rfc3339(),
                "health check passed",
            )
            .unwrap()
            .expect("cleared");
        fixture
            .state
            .engine
            .ensure_custos_merge_allowed(&fixture.session_id, &branch, Some(&entry.id))
            .await
            .expect("clear unblocks");
    }

    #[tokio::test]
    async fn ctn_06_freezes_project_dispatch_until_cleared() {
        let fixture = Fixture::new().await;
        let session = fixture
            .store
            .get_session(&fixture.session_id)
            .unwrap()
            .expect("session");
        let target = CustosActionTarget::ProjectDispatch(ProjectDispatchTarget {
            project_id: session.project_id.clone(),
        });
        let params = fixture.params(&target, CUSTOS_ACTION_CTN_06, &"a6".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("freeze project");
        assert_eq!(result["action_id"], CUSTOS_ACTION_CTN_06);
        assert_eq!(result["session_id"], "");
        assert_eq!(result["target_kind"], "project_dispatch");
        assert_eq!(
            result["postcondition"],
            PROJECT_POSTCONDITION_DISPATCH_FROZEN
        );
        assert!(
            fixture
                .store
                .active_custos_project_containment(&session.project_id)
                .unwrap()
                .is_some()
        );
        let error = fixture
            .state
            .agent
            .start(&fixture.session_id, "should be frozen")
            .await
            .expect_err("dispatch frozen");
        assert!(format!("{error}").contains(CUSTOS_PROJECT_DISPATCH_FROZEN));

        fixture
            .store
            .clear_custos_project_containment(
                &session.project_id,
                &vp_protocol::now_rfc3339(),
                "health check",
            )
            .unwrap()
            .expect("cleared");
        assert!(
            fixture
                .store
                .active_custos_project_containment(&session.project_id)
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn rec_03_safe_mode_blocks_dispatch_and_merge_until_cleared() {
        let fixture = Fixture::new().await;
        let session = fixture
            .store
            .get_session(&fixture.session_id)
            .unwrap()
            .expect("session");
        let target = CustosActionTarget::ProjectDispatch(ProjectDispatchTarget {
            project_id: session.project_id.clone(),
        });
        let params = fixture.params(&target, CUSTOS_ACTION_REC_03, &"b3".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("safe mode");
        assert_eq!(result["action_id"], CUSTOS_ACTION_REC_03);
        assert_eq!(result["postcondition"], PROJECT_POSTCONDITION_SAFE_MODE);
        let active = fixture
            .store
            .active_custos_project_containment(&session.project_id)
            .unwrap()
            .expect("safe mode row");
        assert_eq!(active.mode, PROJECT_CONTAINMENT_MODE_SAFE_MODE);
        let error = fixture
            .state
            .agent
            .start(&fixture.session_id, "safe mode must block")
            .await
            .expect_err("dispatch blocked");
        assert!(format!("{error}").contains(vp_protocol::custos::CUSTOS_SAFE_MODE));
        let branch = session.branch.clone().expect("session branch");
        let error = fixture
            .state
            .engine
            .ensure_custos_merge_allowed(&fixture.session_id, &branch, None)
            .await
            .expect_err("merge blocked");
        assert!(format!("{error}").contains(vp_protocol::custos::CUSTOS_SAFE_MODE));
        fixture
            .store
            .clear_custos_project_containment(
                &session.project_id,
                &vp_protocol::now_rfc3339(),
                "health check",
            )
            .unwrap()
            .expect("cleared");
    }

    #[tokio::test]
    async fn rec_03_daemon_safe_mode_blocks_mutating_rpcs_and_can_be_cleared() {
        let fixture = Fixture::new().await;
        let target = CustosActionTarget::Daemon(DaemonTarget {});
        let params = fixture.params(&target, CUSTOS_ACTION_REC_03, &"b4".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("daemon safe mode");
        assert_eq!(result["action_id"], CUSTOS_ACTION_REC_03);
        assert_eq!(result["target_kind"], "daemon");
        assert_eq!(result["postcondition"], "daemon_safe_mode");
        assert!(
            fixture
                .store
                .active_custos_daemon_containment()
                .unwrap()
                .is_some()
        );

        let error = call_method(
            &fixture.state,
            "session.prompt",
            json!({"session_id": fixture.session_id, "content": "blocked"}),
        )
        .await
        .expect_err("mutating RPC blocked");
        assert_eq!(typed_code(&error), CUSTOS_SAFE_MODE);
        let listed = call_method(
            &fixture.state,
            "session.list",
            json!({"project_id": fixture.store.get_session(&fixture.session_id).unwrap().unwrap().project_id}),
        )
        .await
        .expect("read-only RPC allowed");
        assert!(listed.get("sessions").is_some());

        let stop_target = CustosActionTarget::Daemon(DaemonTarget {});
        let stop_params = fixture.params(&stop_target, CUSTOS_ACTION_REC_04, &"b6".repeat(16));
        let stopped = call(&fixture.state, serde_json::to_value(&stop_params).unwrap())
            .await
            .expect("recovery actions stay available during daemon safe mode");
        assert_eq!(stopped["action_id"], CUSTOS_ACTION_REC_04);
        assert_eq!(stopped["postcondition"], "sessions_stop_requested");

        let error = call_method(
            &fixture.state,
            "custos.daemon_containment.clear",
            json!({"confirm": false}),
        )
        .await
        .expect_err("confirm required");
        assert_eq!(
            typed_code(&error),
            "CUSTOS_DAEMON_CONTAINMENT_CLEAR_CONFIRM_REQUIRED"
        );
        let cleared = call_method(
            &fixture.state,
            "custos.daemon_containment.clear",
            json!({"confirm": true, "reason": "health check"}),
        )
        .await
        .expect("clear");
        assert_eq!(cleared["containment"]["status"], "cleared");
        assert!(
            fixture
                .store
                .active_custos_daemon_containment()
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn rec_04_requests_preemption_for_all_live_sessions_and_replays() {
        let fixture = Fixture::new().await;
        fixture.start_blocked_run().await;
        let target = CustosActionTarget::Daemon(DaemonTarget {});
        let params = fixture.params(&target, CUSTOS_ACTION_REC_04, &"b5".repeat(16));
        let result = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("stop all sessions");
        assert_eq!(result["action_id"], CUSTOS_ACTION_REC_04);
        assert_eq!(result["target_kind"], "daemon");
        assert_eq!(result["target_ref"], "daemon");
        assert_eq!(result["postcondition"], "sessions_stop_requested");
        assert_eq!(result["status"], "requested");
        assert_eq!(result["replayed"], false);
        assert_eq!(result["session_id"], "");

        let events = session_events(&fixture);
        assert!(
            events
                .iter()
                .any(|event| event.kind == "session.preempt_requested"),
            "REC-04 must request preemption through the normal run-control path"
        );

        let preempt_requests = || {
            session_events(&fixture)
                .iter()
                .filter(|event| event.kind == "session.preempt_requested")
                .count()
        };
        let before_replay = preempt_requests();
        let replay = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect("replay");
        assert_eq!(replay["replayed"], true);
        assert_eq!(
            preempt_requests(),
            before_replay,
            "replay must not request preemption twice"
        );

        fixture.finish_run().await;
        assert!(
            session_events(&fixture).iter().any(|event| {
                event.kind == "session.preempted" || event.kind == "agent.cancelled"
            }),
            "the requested preemption should terminate the blocked run"
        );
    }

    #[tokio::test]
    async fn rec_04_failed_postcondition_replay_fails_closed() {
        let fixture = Fixture::new().await;
        fixture
            .store
            .update_session_status(&fixture.session_id, "running")
            .unwrap();
        let target = CustosActionTarget::Daemon(DaemonTarget {});
        let params = fixture.params(&target, CUSTOS_ACTION_REC_04, &"b7".repeat(16));
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("a running row without live control cannot be stopped");
        assert_eq!(typed_code(&error), CUSTOS_POSTCONDITION_FAILED);
        let replay = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("a failed receipt must not replay as success");
        assert_eq!(typed_code(&replay), CUSTOS_ACTION_REPLAYED);
    }

    #[tokio::test]
    async fn receipt_mirror_status_and_reconcile_routes_require_confirmation() {
        let fixture = Fixture::new().await;
        let status = call_method(&fixture.state, "custos.receipts.status", json!({}))
            .await
            .expect("status");
        assert_eq!(status["mirror_valid"], true);
        assert_eq!(status["drift"], 0);
        let error = call_method(&fixture.state, "custos.receipts.reconcile", json!({}))
            .await
            .expect_err("reconcile must require confirmation");
        assert_eq!(
            typed_code(&error),
            "CUSTOS_RECEIPT_RECONCILE_CONFIRM_REQUIRED"
        );
        let status = call_method(
            &fixture.state,
            "custos.receipts.reconcile",
            json!({"confirm": true}),
        )
        .await
        .expect("reconcile");
        assert_eq!(status["pending_tombstones"], 0);

        let exported = call_method(
            &fixture.state,
            "custos.receipts.export",
            json!({"limit": 10}),
        )
        .await
        .expect("export");
        let bundle = exported["bundle"].clone();
        let error = call_method(
            &fixture.state,
            "custos.receipts.import",
            json!({"bundle": bundle.clone()}),
        )
        .await
        .expect_err("import must require confirmation");
        assert_eq!(typed_code(&error), "CUSTOS_RECEIPT_IMPORT_CONFIRM_REQUIRED");
        let imported = call_method(
            &fixture.state,
            "custos.receipts.import",
            json!({"bundle": bundle.clone(), "confirm": true}),
        )
        .await
        .expect("import");
        assert_eq!(imported["imported"], true);
        let list = call_method(
            &fixture.state,
            "custos.receipts.imported.list",
            json!({"limit": 10}),
        )
        .await
        .expect("imported list");
        assert_eq!(list["bundles"].as_array().map(Vec::len), Some(1));
        let error = call_method(
            &fixture.state,
            "custos.receipts.imported.prune",
            json!({"older_than_days": 1, "keep_latest": 0}),
        )
        .await
        .expect_err("imported prune must require confirmation");
        assert_eq!(
            typed_code(&error),
            "CUSTOS_IMPORTED_BUNDLE_PRUNE_CONFIRM_REQUIRED"
        );
        let pruned = call_method(
            &fixture.state,
            "custos.receipts.imported.prune",
            json!({"older_than_days": 1, "keep_latest": 0, "confirm": true}),
        )
        .await
        .expect("imported prune");
        assert_eq!(pruned["candidates"], 0);
    }

    #[tokio::test]
    async fn unknown_actions_are_not_routed() {
        let fixture = Fixture::new().await;
        let target = fixture.session_target(None);
        let mut params = fixture.params(&target, CUSTOS_ACTION_CTN_01, &"91".repeat(16));
        params.attestation.action_id = "CTN-99".into();
        let error = call(&fixture.state, serde_json::to_value(&params).unwrap())
            .await
            .expect_err("unknown action");
        assert_eq!(typed_code(&error), CUSTOS_ACTION_UNAVAILABLE);
    }
}
