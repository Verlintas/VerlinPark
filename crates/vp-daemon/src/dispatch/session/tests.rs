use super::*;

#[cfg(test)]
mod partial_delivery_rpc_tests {
    use super::*;
    use serde_json::Value;
    use std::path::Path;
    use std::process::Command;
    use std::sync::Arc;
    use std::time::Instant;
    use tempfile::TempDir;
    use vp_core::Engine;
    use vp_core::agent::AgentService;
    use vp_protocol::now_rfc3339;
    use vp_protocol::rpc::RpcRequest;
    use vp_protocol::types::{PartialDeliveryResult, SessionDeliveryResult};
    use vp_store::Store;

    fn init_repo(path: &Path) {
        std::fs::write(path.join("README.md"), "hello\n").unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "test@verlinpark.local"],
            vec!["config", "user.name", "VerlinPark Test"],
            vec!["add", "."],
            vec!["commit", "-q", "-m", "initial"],
        ] {
            let status = Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        }
    }

    async fn call(state: &AppState, method: &str, params: Value) -> Value {
        let response =
            crate::dispatch::dispatch(state, RpcRequest::new(json!(1), method, params)).await;
        assert!(
            response.error.is_none(),
            "{} failed: {:?}",
            method,
            response.error
        );
        response.result.unwrap_or(Value::Null)
    }

    async fn call_error(state: &AppState, method: &str, params: Value) -> RpcError {
        let response =
            crate::dispatch::dispatch(state, RpcRequest::new(json!(1), method, params)).await;
        response
            .error
            .unwrap_or_else(|| panic!("{method} unexpectedly succeeded"))
    }
    async fn fixture() -> (TempDir, TempDir, AppState, vp_protocol::types::Session) {
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let data = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("delivery-rpc"))
            .unwrap();
        let session = store.create_session(&project.id, "rpc").unwrap();
        let engine = Engine::new(store);
        let session = engine.ensure_session_worktree(&session.id).await.unwrap();
        engine
            .store()
            .update_session_status(&session.id, "idle")
            .unwrap();
        let state = AppState {
            engine: engine.clone(),
            agent: AgentService::from_env(engine),
            token: Arc::new("test-token".to_string()),
            data_dir: data.path().to_path_buf(),
            started_at: now_rfc3339(),
            started: Instant::now(),
            pid: std::process::id(),
        };
        (data, repo, state, session)
    }
    fn commit_worktree(session: &vp_protocol::types::Session) {
        let worktree = session.worktree.as_deref().expect("session worktree");
        std::fs::create_dir_all(Path::new(worktree).join("src")).unwrap();
        std::fs::write(Path::new(worktree).join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        for args in [
            vec!["add", "-A"],
            vec!["commit", "-q", "-m", "near completion"],
        ] {
            let status = Command::new("git")
                .arg("-C")
                .arg(worktree)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        }
    }
    #[tokio::test]
    async fn rescue_rpcs_preview_grant_and_require_confirmation() {
        let (_data, _repo, state, session) = fixture().await;
        state
            .engine
            .set_session_budget(vp_protocol::types::SetSessionBudgetParams {
                session_id: session.id.clone(),
                mode: Some(vp_protocol::types::BudgetMode::Fixed),
                token_budget: Some(10_000),
                ..vp_protocol::types::SetSessionBudgetParams::default()
            })
            .await
            .unwrap();
        commit_worktree(&session);
        let status = call(
            &state,
            "session.rescue.status",
            json!({"session_id": session.id}),
        )
        .await;
        let status: vp_protocol::types::RescueStatus = serde_json::from_value(status).unwrap();
        assert!(status.eligible, "{status:?}");
        assert_eq!(status.reason, "eligible");
        assert_eq!(status.readiness.level, "committed");
        assert_eq!(status.near_completion[0].kind, "session");
        assert_eq!(status.reserve.remaining_tokens, Some(10_000));
        let unconfirmed =
            call_error(&state, "session.rescue", json!({"session_id": session.id})).await;
        assert_eq!(unconfirmed.code, codes::INVALID_PARAMS);
        assert_eq!(
            unconfirmed.data.expect("typed rescue error")["code"],
            "RESCUE_CONFIRM_REQUIRED"
        );
        let granted = call(
            &state,
            "session.rescue",
            json!({"session_id": session.id, "recorded_by": "operator", "confirm": true}),
        )
        .await;
        let granted: vp_protocol::types::RescueResult = serde_json::from_value(granted).unwrap();
        assert!(granted.grant.id.starts_with("rs-"));
        assert_eq!(granted.grant.schema, "verlinpark.rescue_grant/v1");
        assert!(granted.status.active);
        assert_eq!(granted.status.reason, "active_grant");
        let active = call(
            &state,
            "session.rescue.status",
            json!({"session_id": session.id}),
        )
        .await;
        let active: vp_protocol::types::RescueStatus = serde_json::from_value(active).unwrap();
        assert!(active.active);
        assert_eq!(
            active.grant.as_ref().map(|grant| grant.id.as_str()),
            Some(granted.grant.id.as_str())
        );
    }
    #[tokio::test]
    async fn envelope_persist_rpc_requires_explicit_confirmation() {
        let (_data, _repo, state, session) = fixture().await;
        let error = call_error(
            &state,
            "session.envelope.persist",
            json!({"session_id": session.id, "task_id": "T1"}),
        )
        .await;
        assert_eq!(error.code, codes::INVALID_PARAMS);
        assert_eq!(
            error.data.expect("typed envelope error")["code"],
            "ENVELOPE_CONFIRM_REQUIRED"
        );
        let error = call_error(
            &state,
            "session.envelope.persist",
            json!({"session_id": session.id, "task_id": "T1", "confirm": true}),
        )
        .await;
        assert_eq!(error.code, codes::INTERNAL_ERROR);
        assert!(
            error.message.contains("no TeamPlan"),
            "confirmed requests reach the engine: {}",
            error.message
        );
    }

    #[tokio::test]
    async fn allocation_and_tradeoff_rpcs_are_bounded_and_read_only() {
        let (_data, _repo, state, session) = fixture().await;
        let plan = vp_protocol::types::TeamPlan {
            goal: "allocation rpc".into(),
            departments: vec![vp_protocol::types::PlanDepartment {
                name: "impl".into(),
                manager_title: "Implementation".into(),
                profile: "coding".into(),
                objective: "build it".into(),
                token_budget: Some(8_000),
                cost_budget_usd: None,
            }],
            tasks: vec![vp_protocol::types::PlanTask {
                id: "T1".into(),
                department: "impl".into(),
                title: "Build it".into(),
                kind: "coding".into(),
                priority: 5,
                profile: Some("coding".into()),
                deps: Vec::new(),
                write_scope: vec!["src/lib.rs".into()],
                acceptance: vec!["tests pass".into()],
                token_budget: None,
                cost_budget_usd: None,
                parent_task_id: None,
                fanout_key: None,
                fanout_join_for: None,
            }],
        };
        state
            .engine
            .submit_team_plan(&session.id, &plan)
            .await
            .unwrap();
        let before = state
            .engine
            .list_events(session.id.clone(), 0, 200)
            .await
            .unwrap()
            .len();
        let allocation = call(
            &state,
            "session.allocation",
            json!({"session_id": session.id}),
        )
        .await;
        let allocation: vp_protocol::types::AllocationPreview =
            serde_json::from_value(allocation).unwrap();
        assert_eq!(allocation.session_id, session.id);
        assert_eq!(allocation.tasks.len(), 1);
        assert_eq!(allocation.tasks[0].task_id, "T1");
        assert!(
            allocation.tasks[0].critical_path,
            "the only pending plan task is on the critical path"
        );
        assert_eq!(allocation.tasks[0].source, "department_envelope");
        assert_eq!(allocation.feasibility.reserve_tokens, None);
        assert!(!allocation.metareasoning.diagnosis_status.is_empty());
        assert!(allocation.recommendations.len() <= 12);

        let tradeoffs = call(
            &state,
            "session.tradeoffs",
            json!({"session_id": session.id}),
        )
        .await;
        let tradeoffs: vp_protocol::types::TradeoffView =
            serde_json::from_value(tradeoffs).unwrap();
        assert_eq!(tradeoffs.session_id, session.id);
        assert_eq!(tradeoffs.profiles.len(), 5);
        assert_eq!(tradeoffs.current_profile, "balanced");
        assert_eq!(
            tradeoffs
                .profiles
                .iter()
                .filter(|profile| profile.recommended)
                .count(),
            0,
            "the current profile is not automatically badged as recommended"
        );
        assert!(tradeoffs.recommendations.len() <= 12);
        let after = state
            .engine
            .list_events(session.id.clone(), 0, 200)
            .await
            .unwrap()
            .len();
        assert_eq!(
            after, before,
            "allocation and trade-off previews must append no events"
        );
    }

    #[tokio::test]
    async fn delivery_rpcs_record_read_and_reject_unconfirmed_partial_delivery() {
        let (_data, _repo, state, session) = fixture().await;
        let worktree = session.worktree.as_deref().expect("session worktree");
        std::fs::create_dir_all(Path::new(worktree).join("src")).unwrap();
        std::fs::write(Path::new(worktree).join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        let before = call(
            &state,
            "session.delivery",
            json!({"session_id": session.id}),
        )
        .await;
        let before: SessionDeliveryResult = serde_json::from_value(before).unwrap();
        assert!(before.partial.is_none());
        assert_eq!(before.readiness.level, "dirty");

        let unconfirmed = call_error(
            &state,
            "session.delivery.partial",
            json!({
                "session_id": session.id,
                "summary": "stopped after the parser"
            }),
        )
        .await;
        assert_eq!(unconfirmed.code, codes::INVALID_PARAMS);
        let data = unconfirmed.data.expect("typed delivery error data");
        assert_eq!(data["code"], "DELIVERY_CONFIRM_REQUIRED");

        let recorded = call(
            &state,
            "session.delivery.partial",
            json!({
                "session_id": session.id,
                "summary": "stopped after the parser",
                "remaining_work": ["wire the CLI", "run the verifier"],
                "recorded_by": "operator",
                "confirm": true
            }),
        )
        .await;
        let recorded: PartialDeliveryResult = serde_json::from_value(recorded).unwrap();
        assert_eq!(recorded.session_id, session.id);
        assert_eq!(recorded.record.schema, "verlinpark.partial_delivery/v1");
        assert_eq!(recorded.record.readiness_level, "dirty");
        assert!(recorded.record.uncommitted);
        assert_eq!(recorded.record.remaining_work.len(), 2);
        assert_eq!(
            recorded.readiness.partial_delivery.as_ref(),
            Some(&recorded.record)
        );

        let after = call(
            &state,
            "session.delivery",
            json!({"session_id": session.id}),
        )
        .await;
        let after: SessionDeliveryResult = serde_json::from_value(after).unwrap();
        assert_eq!(after.partial.as_ref(), Some(&recorded.record));
        assert_eq!(
            after.readiness.partial_delivery.as_ref(),
            Some(&recorded.record)
        );
    }
}

#[cfg(test)]
mod unattended_prompt_gate_tests {
    use crate::AppState;
    use crate::dispatch::dispatch;
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Instant;
    use tempfile::TempDir;
    use vp_core::Engine;
    use vp_core::agent::AgentService;
    use vp_core::custos_guard::CustosGuard;
    use vp_protocol::now_rfc3339;
    use vp_protocol::rpc::codes;
    use vp_store::Store;

    #[tokio::test]
    async fn prompt_in_unattended_requires_observer_ack_for_session_project() {
        let data = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(data.path().to_str().unwrap(), Some("prompt gate"))
            .unwrap();
        let session = store.create_session(&project.id, "prompt gate").unwrap();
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
        // Configure the daemon in Unattended mode directly through configure
        // (session.create is already gated); the prompt must also be gated.
        let configured = dispatch(
            &state,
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
        assert!(configured.error.is_none(), "{:?}", configured.error);
        assert_eq!(
            state.agent.info().approval_mode,
            vp_protocol::types::ApprovalMode::Unattended
        );

        let denied = dispatch(
            &state,
            vp_protocol::rpc::RpcRequest::new(
                json!(2),
                "session.prompt",
                json!({"session_id": session.id, "content": "continue"}),
            ),
        )
        .await;
        let error = denied.error.expect("unattended prompt must be gated");
        assert_eq!(error.code, codes::CONFLICT);
        assert_eq!(
            error.data.expect("data")["code"],
            "CUSTOS_OBSERVER_ACK_REQUIRED"
        );
        let events = state
            .engine
            .list_events(session.id.clone(), 0, 50)
            .await
            .unwrap();
        assert!(
            !events.iter().any(|event| event.kind == "agent.queued"),
            "blocked prompt must not start a run"
        );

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
                json!(3),
                "session.prompt",
                json!({"session_id": session.id, "content": "continue"}),
            ),
        )
        .await;
        if let Some(error) = allowed.error {
            let code = error
                .data
                .as_ref()
                .and_then(|data| data.get("code"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            assert_ne!(
                code, "CUSTOS_OBSERVER_ACK_REQUIRED",
                "acknowledged project should pass the unattended prompt gate"
            );
        }
    }
}
