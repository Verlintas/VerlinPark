//! CUSTOS Observer/Advanced daemon gate RPC tests.

mod custos_gate_rpc_tests {
    use crate::tests::*;
    use serde_json::json;
    use tempfile::TempDir;
    use vp_core::custos_guard::CustosGuard;
    use vp_protocol::custos::{ADVANCED_MARKER_SCHEMA, CustosAdvancedMarker};

    fn state_with_guard(data: &TempDir, guard: CustosGuard) -> AppState {
        let store = Store::open(data.path()).unwrap();
        let engine = Engine::new(store).with_custos_guard(guard);
        AppState {
            agent: AgentService::from_env(engine.clone()),
            engine,
            token: Arc::new("test-token".to_string()),
            data_dir: data.path().to_path_buf(),
            started_at: now_rfc3339(),
            started: Instant::now(),
            pid: std::process::id(),
        }
    }

    async fn configure_unattended(state: &AppState) {
        let response = dispatch(
            state,
            vp_protocol::rpc::RpcRequest::new(
                json!(1),
                "agent.configure",
                json!({
                    "provider": "openai-compatible",
                    "base_url": "http://127.0.0.1:9/v1",
                    "model": "test",
                    "api_key": "test-key",
                    "approval_mode": "unattended"
                }),
            ),
        )
        .await;
        assert!(response.error.is_none(), "{:?}", response.error);
    }

    fn advanced_marker(dir: &TempDir) -> std::path::PathBuf {
        let path = dir.path().join("advanced.json");
        let marker = CustosAdvancedMarker {
            schema: ADVANCED_MARKER_SCHEMA.into(),
            install_id: "daemon-gate-test".into(),
            build_hash: "build".into(),
            charter_hash: "charter".into(),
            root_key_id: "key".into(),
            created_at: "2026-11-29T00:00:00Z".into(),
            tier: Some("advanced".into()),
            epoch: Some(1),
            installed_at_unix: Some(1_764_460_800),
            key_history_generation: 0,
            signature: None,
        };
        std::fs::write(&path, serde_json::to_vec(&marker).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        path
    }

    #[tokio::test]
    async fn unattended_session_create_is_gated_but_interactive_is_not() {
        let data = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(data.path().to_str().unwrap(), Some("custos rpc"))
            .unwrap();
        drop(store);
        let observer = CustosGuard::at_unverified(data.path().join("advanced.json"), false);
        let state = state_with_guard(&data, observer);
        configure_unattended(&state).await;

        let denied = dispatch(
            &state,
            vp_protocol::rpc::RpcRequest::new(
                json!(1),
                "session.create",
                json!({"project_id": project.id, "goal": "unattended run"}),
            ),
        )
        .await;
        let error = denied.error.expect("unattended create must be gated");
        assert_eq!(error.code, codes::CONFLICT);
        assert_eq!(
            error.data.expect("data")["code"],
            "CUSTOS_OBSERVER_ACK_REQUIRED"
        );
        assert!(
            state
                .engine
                .list_sessions(Some(project.id.clone()))
                .await
                .unwrap()
                .is_empty()
        );

        // Acknowledging Observer lets the create path proceed. The provider is
        // deliberately unreachable, so the session may be created and then
        // fail to start; either way the response must not be a CUSTOS denial.
        state
            .engine
            .store()
            .set_project_custos_policy(
                &project.id,
                &vp_protocol::custos::ProjectCustosPolicy {
                    observer_unattended_ack: true,
                    observer_ack_at: Some(now_rfc3339()),
                    ..vp_protocol::custos::ProjectCustosPolicy::default()
                },
            )
            .unwrap();
        let allowed = dispatch(
            &state,
            vp_protocol::rpc::RpcRequest::new(
                json!(2),
                "session.create",
                json!({"project_id": project.id, "goal": "acknowledged run"}),
            ),
        )
        .await;
        if let Some(error) = allowed.error {
            let code = error
                .data
                .as_ref()
                .and_then(|data| data.get("code"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            assert_ne!(code, "CUSTOS_OBSERVER_ACK_REQUIRED", "{error:?}");
            assert_ne!(code, "CUSTOS_ADVANCED_REQUIRED", "{error:?}");
        }
    }

    #[tokio::test]
    async fn advanced_marker_allows_unattended_creation_and_status_reports_it() {
        let data = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(data.path().to_str().unwrap(), Some("custos advanced"))
            .unwrap();
        drop(store);
        let marker = advanced_marker(&data);
        let state = state_with_guard(&data, CustosGuard::at_unverified(&marker, false));
        configure_unattended(&state).await;
        state
            .engine
            .store()
            .set_project_custos_policy(
                &project.id,
                &vp_protocol::custos::ProjectCustosPolicy {
                    high_value: true,
                    ..vp_protocol::custos::ProjectCustosPolicy::default()
                },
            )
            .unwrap();

        let status = dispatch(
            &state,
            vp_protocol::rpc::RpcRequest::new(
                json!(1),
                "project.custos.status",
                json!({"project_id": project.id}),
            ),
        )
        .await;
        assert!(status.error.is_none(), "{:?}", status.error);
        let result = status.result.expect("status");
        assert_eq!(result["tier"], "advanced");
        assert_eq!(result["marker_valid"], true);
        assert_eq!(result["policy"]["high_value"], true);
        assert_eq!(result["gates"].as_array().unwrap().len(), 4);
        assert!(result.get("signature").is_none());

        let allowed = dispatch(
            &state,
            vp_protocol::rpc::RpcRequest::new(
                json!(2),
                "session.create",
                json!({"project_id": project.id, "goal": "advanced run"}),
            ),
        )
        .await;
        if let Some(error) = allowed.error {
            let code = error
                .data
                .as_ref()
                .and_then(|data| data.get("code"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            assert_ne!(code, "CUSTOS_ADVANCED_REQUIRED", "{error:?}");
        }
    }
}

mod custos_policy_rpc_tests {
    use crate::tests::*;
    use serde_json::json;
    use tempfile::TempDir;
    use vp_core::custos_guard::CustosGuard;

    #[tokio::test]
    async fn custos_policy_get_set_and_status_round_trip() {
        let data = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(data.path().to_str().unwrap(), Some("custos policy rpc"))
            .unwrap();
        drop(store);
        let engine = Engine::new(Store::open(data.path()).unwrap()).with_custos_guard(
            CustosGuard::at_unverified(data.path().join("advanced.json"), false),
        );
        let state = AppState {
            agent: AgentService::from_env(engine.clone()),
            engine,
            token: Arc::new("test-token".to_string()),
            data_dir: data.path().to_path_buf(),
            started_at: now_rfc3339(),
            started: Instant::now(),
            pid: std::process::id(),
        };

        let current = dispatch(
            &state,
            vp_protocol::rpc::RpcRequest::new(
                json!(1),
                "project.custos_policy.get",
                json!({"project_id": project.id}),
            ),
        )
        .await;
        assert!(current.error.is_none(), "{:?}", current.error);
        let current = current.result.unwrap();
        assert_eq!(current["policy"]["high_value"], false);
        assert_eq!(current["policy"]["large_plan_threshold"], 25);
        assert!(current["updated_at"].is_null());

        let updated = dispatch(
            &state,
            vp_protocol::rpc::RpcRequest::new(
                json!(2),
                "project.custos_policy.set",
                json!({
                    "project_id": project.id,
                    "policy": {
                        "high_value": true,
                        "large_plan_threshold": 8,
                        "observer_unattended_ack": true,
                        "observer_ack_at": "2026-11-29T00:00:00Z"
                    }
                }),
            ),
        )
        .await;
        assert!(updated.error.is_none(), "{:?}", updated.error);
        let updated = updated.result.unwrap();
        assert_eq!(updated["policy"]["high_value"], true);
        assert_eq!(updated["policy"]["large_plan_threshold"], 8);
        assert!(updated["updated_at"].is_string());

        let invalid = dispatch(
            &state,
            vp_protocol::rpc::RpcRequest::new(
                json!(3),
                "project.custos_policy.set",
                json!({
                    "project_id": project.id,
                    "policy": {
                        "high_value": false,
                        "large_plan_threshold": 0
                    }
                }),
            ),
        )
        .await;
        assert!(invalid.error.is_some());
        assert_eq!(
            state
                .engine
                .get_project_custos_policy(&project.id)
                .await
                .unwrap()
                .policy
                .large_plan_threshold,
            8
        );

        let status = dispatch(
            &state,
            vp_protocol::rpc::RpcRequest::new(
                json!(4),
                "project.custos.status",
                json!({"project_id": project.id}),
            ),
        )
        .await;
        assert!(status.error.is_none(), "{:?}", status.error);
        let status = status.result.unwrap();
        assert_eq!(status["tier"], "observer");
        assert_eq!(status["marker_present"], false);
        assert_eq!(status["gates"].as_array().unwrap().len(), 4);
        assert_eq!(status["gates"][3]["applies"], true);
        assert_eq!(status["gates"][3]["decision"], "require_advanced");
        assert_eq!(status["gates"][3]["code"], "CUSTOS_ADVANCED_REQUIRED");
    }

    #[tokio::test]
    async fn interactive_session_creation_is_not_custos_gated() {
        let data = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(data.path().to_str().unwrap(), Some("interactive"))
            .unwrap();
        drop(store);
        let engine = Engine::new(Store::open(data.path()).unwrap()).with_custos_guard(
            CustosGuard::at_unverified(data.path().join("advanced.json"), false),
        );
        let state = AppState {
            agent: AgentService::unconfigured(engine.clone()),
            engine,
            token: Arc::new("test-token".to_string()),
            data_dir: data.path().to_path_buf(),
            started_at: now_rfc3339(),
            started: Instant::now(),
            pid: std::process::id(),
        };
        // Default approval mode is smart; the observer policy has no ack, yet
        // ordinary interactive creation must not be blocked by CUSTOS.
        let response = dispatch(
            &state,
            vp_protocol::rpc::RpcRequest::new(
                json!(1),
                "session.create",
                json!({"project_id": project.id, "goal": "interactive run"}),
            ),
        )
        .await;
        if let Some(error) = response.error {
            let code = error
                .data
                .as_ref()
                .and_then(|data| data.get("code"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            assert_ne!(code, "CUSTOS_OBSERVER_ACK_REQUIRED", "{error:?}");
            assert_ne!(code, "CUSTOS_ADVANCED_REQUIRED", "{error:?}");
        }
        assert_eq!(
            state.agent.info().approval_mode,
            vp_protocol::types::ApprovalMode::Smart
        );
    }
}

mod typed_custos_rpc_tests {
    use crate::tests::*;
    use serde_json::json;
    use tempfile::TempDir;
    use vp_core::custos_guard::CustosGuard;

    fn app_state(data: &TempDir, engine: Engine) -> AppState {
        AppState {
            agent: AgentService::from_env(engine.clone()),
            engine,
            token: Arc::new("test-token".to_string()),
            data_dir: data.path().to_path_buf(),
            started_at: now_rfc3339(),
            started: Instant::now(),
            pid: std::process::id(),
        }
    }

    async fn configure_agent(state: &AppState) {
        let response = dispatch(
            state,
            vp_protocol::rpc::RpcRequest::new(
                json!(1),
                "agent.configure",
                json!({
                    "provider": "openai-compatible",
                    "base_url": "http://127.0.0.1:9/v1",
                    "model": "test",
                    "api_key": "test-key"
                }),
            ),
        )
        .await;
        assert!(response.error.is_none(), "{:?}", response.error);
    }

    fn typed_code(error: &RpcError) -> &str {
        error
            .data
            .as_ref()
            .and_then(|data| data.get("code"))
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn dispatch_and_resume_rpcs_return_typed_custos_codes() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("typed gate"))
            .unwrap();
        let session = store.create_session(&project.id, "typed gate").unwrap();
        let engine = Engine::new(store).with_custos_guard(CustosGuard::at_unverified(
            data.path().join("advanced.json"),
            false,
        ));
        let plan: vp_protocol::types::TeamPlan = serde_json::from_value(json!({
            "goal": "typed gate",
            "departments": [{
                "name": "impl",
                "manager_title": "Implementation",
                "profile": "coding",
                "objective": "build"
            }],
            "tasks": [{
                "id": "T1",
                "department": "impl",
                "title": "One",
                "kind": "coding",
                "deps": [],
                "acceptance": ["done"],
                "write_scope": ["src/one.txt"]
            }]
        }))
        .unwrap();
        engine.set_team_plan(&session.id, &plan).await.unwrap();
        engine
            .store()
            .set_project_custos_policy(
                &project.id,
                &vp_protocol::custos::ProjectCustosPolicy {
                    high_value: true,
                    ..vp_protocol::custos::ProjectCustosPolicy::default()
                },
            )
            .unwrap();
        let intake = engine
            .create_intake_task(vp_protocol::types::IntakeCreateParams {
                project_id: project.id.clone(),
                title: "Typed intake".into(),
                instructions: "Never claim without an ack.".into(),
                profile: Some("coding".into()),
                kind: Some("coding".into()),
                priority: Some(0),
                write_scope: vec!["src/intake.txt".into()],
                acceptance: vec!["done".into()],
                deps: Vec::new(),
                token_budget: None,
                cost_budget_usd: None,
                time_budget_secs: None,
                max_attempts: Some(2),
                labels: Vec::new(),
                origin: Some("test".into()),
            })
            .await
            .unwrap();
        let state = app_state(&data, engine);
        configure_agent(&state).await;

        let dispatch_response = dispatch(
            &state,
            vp_protocol::rpc::RpcRequest::new(
                json!(2),
                "task.dispatch",
                json!({"session_id": session.id}),
            ),
        )
        .await;
        let error = dispatch_response.error.expect("task.dispatch denied");
        assert_eq!(typed_code(&error), "CUSTOS_OBSERVER_ACK_REQUIRED");

        let resume_response = dispatch(
            &state,
            vp_protocol::rpc::RpcRequest::new(
                json!(3),
                "session.plan_resume",
                json!({"session_id": session.id}),
            ),
        )
        .await;
        let error = resume_response.error.expect("plan resume denied");
        assert_eq!(typed_code(&error), "CUSTOS_ADVANCED_REQUIRED");

        let intake_response = dispatch(
            &state,
            vp_protocol::rpc::RpcRequest::new(
                json!(4),
                "intake.dispatch",
                json!({"id": intake.id}),
            ),
        )
        .await;
        let error = intake_response.error.expect("intake dispatch denied");
        assert_eq!(typed_code(&error), "CUSTOS_OBSERVER_ACK_REQUIRED");
        assert_eq!(
            state
                .engine
                .get_intake_task(intake.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "queued"
        );
    }
}
