use super::*;
use serde_json::json;
use std::process::Command;
use tempfile::TempDir;
use vp_protocol::types::{
    PlanDepartment, PlanTask, RunProfile, RunStopPolicy, SetProjectRunPolicyParams, TeamPlan,
};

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

#[test]
fn critical_path_p90_can_replace_or_tighten_the_proportional_reserve() {
    assert_eq!(pick_completion_reserve(40.0, Some(10.0)), 10.0);
    assert_eq!(pick_completion_reserve(40.0, Some(100.0)), 100.0);
    assert_eq!(pick_completion_reserve(40.0, None), 40.0);
    assert_eq!(pick_completion_reserve(40.0, Some(0.0)), 0.0);
    assert_eq!(pick_completion_reserve(40.0, Some(f64::NAN)), 40.0);
}

fn governor_dimension(key: &str, state: &str) -> ResourceDimension {
    ResourceDimension {
        key: key.into(),
        label: key.into(),
        unit: "units".into(),
        used: 1.0,
        remaining: Some(1_000.0),
        soft_target: None,
        hard_cap: None,
        forecast_p50: None,
        forecast_p90: None,
        state: state.into(),
        source: "test".into(),
        note: None,
    }
}

fn governor_inputs<'a>(
    dimensions: &'a [ResourceDimension],
    hard_caps: &'a AutoBudgetCaps,
    effects_blocked: bool,
) -> ResourceGovernorInputs<'a> {
    ResourceGovernorInputs {
        profile: "balanced",
        attention_cap: 20,
        attention_interrupts: 0,
        completion_reserve_ratio: 0.2,
        hard_caps,
        dimensions,
        token_reserve_override: None,
        cost_reserve_override: None,
        readiness_blocked: false,
        effects_blocked,
        unlimited: false,
    }
}

#[test]
fn blocked_effects_pause_recovery_under_token_pressure() {
    let caps = AutoBudgetCaps::default();
    let dimensions = [
        governor_dimension("money", "ok"),
        governor_dimension("tokens", "soft_limit"),
        governor_dimension("time", "ok"),
    ];
    let (action, reason) = resource_governor_action(&governor_inputs(&dimensions, &caps, true));
    assert_eq!(action, "defer");
    assert_eq!(reason, "recovery_blocked_effect_unknown");
}

#[test]
fn blocked_effects_do_not_pause_a_healthy_budget() {
    let caps = AutoBudgetCaps::default();
    let dimensions = [
        governor_dimension("money", "ok"),
        governor_dimension("tokens", "ok"),
        governor_dimension("time", "ok"),
    ];
    let (action, reason) = resource_governor_action(&governor_inputs(&dimensions, &caps, true));
    assert_eq!(
        action, "continue",
        "a healthy budget must keep reconciling: {reason}"
    );
}

#[test]
fn token_pressure_without_blocked_effects_still_only_warns() {
    let caps = AutoBudgetCaps::default();
    let dimensions = [
        governor_dimension("money", "ok"),
        governor_dimension("tokens", "soft_limit"),
        governor_dimension("time", "ok"),
    ];
    let (action, reason) = resource_governor_action(&governor_inputs(&dimensions, &caps, false));
    assert_eq!(action, "warn");
    assert_eq!(reason, "soft_resource_limit");
}

/// Record usage in both places a real provider call updates: the session
/// totals (budget status) and the per-agent usage ledger (resource
/// snapshot). `Engine::record_usage` intentionally updates only the session
/// totals, so it cannot be used to compare the two governor paths.
async fn record_usage(engine: &Engine, session_id: &str, input: u64, output: u64) {
    engine
        .record_agent_usage(
            session_id,
            "test-agent",
            "Test Agent",
            "leader",
            None,
            None,
            "test-model",
            input,
            output,
            false,
            0.0,
        )
        .await
        .unwrap();
}

async fn fixture() -> (TempDir, TempDir, Engine, Session) {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(repo.path().to_str().unwrap(), Some("resources"))
        .unwrap();
    let session = store
        .create_session(&project.id, "resource snapshot")
        .unwrap();
    let engine = Engine::new(store);
    engine
        .create_leader_agent(&session.id, "test-model")
        .await
        .unwrap();
    let plan = TeamPlan {
        goal: "resource snapshot".into(),
        departments: vec![PlanDepartment {
            name: "impl".into(),
            manager_title: "Implementation".into(),
            profile: "coding".into(),
            objective: "build it".into(),
            token_budget: None,
            cost_budget_usd: None,
        }],
        tasks: vec![PlanTask {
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
    engine.submit_team_plan(&session.id, &plan).await.unwrap();
    (data, repo, engine, session)
}

#[tokio::test]
async fn resource_and_readiness_views_are_bounded_and_read_only() {
    let (_data, _repo, engine, session) = fixture().await;
    let before = engine
        .list_events(session.id.clone(), 0, 200)
        .await
        .unwrap()
        .len();
    let readiness = engine.session_readiness(&session.id).await.unwrap();
    assert_eq!(readiness.session_id, session.id);
    assert!(matches!(
        readiness.level.as_str(),
        "none" | "dirty" | "committed" | "tests_passed" | "verified" | "merged" | "partial"
    ));
    assert!(!readiness.shippable);
    assert!(
        readiness
            .remaining_work
            .iter()
            .any(|task| task.starts_with("T1"))
    );

    let resources = engine.session_resources(&session.id).await.unwrap();
    assert_eq!(resources.profile, "balanced");
    assert_eq!(resources.pricing_source, "unconfigured");
    for key in [
        "money",
        "tokens",
        "weighted_tokens",
        "time",
        "attention",
        "risk",
        "context",
        "capacity",
        "quality",
        "progress",
    ] {
        assert!(
            resources
                .dimensions
                .iter()
                .any(|dimension| dimension.key == key),
            "missing {key}: {:?}",
            resources.dimensions
        );
    }
    assert!(resources.readiness.is_some());
    assert!(
        resources
            .warnings
            .iter()
            .any(|warning| warning.contains("Run Contract governance"))
    );
    assert_eq!(resources.attention.pending, 0);

    let contract = engine.run_contract_view(&session.id).await.unwrap();
    assert_eq!(contract.profile, "balanced");
    assert_eq!(contract.source, "derived");
    assert!(contract.acceptance.contains(&"tests pass".to_string()));
    assert_eq!(contract.stop_policy.no_progress_turns, 6);
    assert!(
        contract
            .warnings
            .iter()
            .any(|warning| warning.contains("USD cap"))
    );

    let after = engine
        .list_events(session.id.clone(), 0, 200)
        .await
        .unwrap()
        .len();
    assert_eq!(before, after, "snapshots must not append events");
}

#[tokio::test]
async fn readiness_tracks_dirty_and_committed_worktree_state() {
    let (_data, _repo, engine, session) = fixture().await;
    let session = engine.ensure_session_worktree(&session.id).await.unwrap();
    let worktree = session.worktree.as_deref().expect("session worktree");
    std::fs::create_dir_all(Path::new(worktree).join("src")).unwrap();
    std::fs::write(Path::new(worktree).join("src/lib.rs"), "pub fn a() {}\n").unwrap();

    let dirty = engine.session_readiness(&session.id).await.unwrap();
    assert_eq!(dirty.level, "dirty", "{dirty:?}");
    assert!(
        dirty
            .changed_paths
            .iter()
            .any(|path| path.contains("src/lib.rs"))
    );
    assert!(!dirty.shippable);

    let status = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["add", "src/lib.rs"])
        .status()
        .unwrap();
    assert!(status.success());
    let status = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["commit", "-q", "-m", "add lib"])
        .status()
        .unwrap();
    assert!(status.success());

    let committed = engine.session_readiness(&session.id).await.unwrap();
    assert_eq!(committed.level, "committed", "{committed:?}");
    assert!(committed.changed_paths.is_empty());
    assert!(committed.latest_commit.is_some());
    assert!(!committed.shippable);
}

#[tokio::test]
async fn readiness_reports_latest_test_evidence_and_tradeoffs_use_it() {
    let (_data, _repo, engine, session) = fixture().await;
    let session = engine.ensure_session_worktree(&session.id).await.unwrap();
    let now = vp_protocol::now_rfc3339();
    let entry = vp_protocol::test_cache::TestCacheEntry {
        id: "tr-1".into(),
        project_id: session.project_id.clone(),
        session_id: session.id.clone(),
        kind: "test".into(),
        command: "cargo test".into(),
        command_source: "project".into(),
        key_version: 1,
        cache_key: "key-1".into(),
        inputs_hash: "inputs".into(),
        impact_generation: "gen-1".into(),
        status: "passed".into(),
        exit_code: 0,
        duration_ms: 10,
        output_ref: None,
        output_bytes: 0,
        covered_paths: Vec::new(),
        warnings: Vec::new(),
        warning_count: 0,
        failure_count: 0,
        created_at: now,
        expires_at: "2099-01-01T00:00:00Z".into(),
        hit_count: 0,
        last_hit_at: None,
    };
    engine
        .store()
        .replace_test_results(&session.id, &[entry])
        .unwrap();

    let readiness = engine.session_readiness(&session.id).await.unwrap();
    assert_eq!(readiness.latest_test_passed, Some(true), "{readiness:?}");
    assert!(
        readiness
            .latest_test
            .as_deref()
            .is_some_and(|test| test.contains("test passed")),
        "{readiness:?}"
    );

    let tradeoffs = engine
        .session_tradeoffs(vp_protocol::types::SessionTradeoffsParams {
            session_id: session.id.clone(),
        })
        .await
        .unwrap();
    assert!(
        tradeoffs
            .quality
            .reasons
            .contains(&"tests_passed".to_string()),
        "{:?}",
        tradeoffs.quality.reasons
    );
    assert!(
        tradeoffs
            .confidence
            .reasons
            .contains(&"passing test evidence".to_string()),
        "{:?}",
        tradeoffs.confidence.reasons
    );
}

#[tokio::test]
async fn run_contract_override_is_event_backed_and_bounded() {
    let (_data, _repo, engine, session) = fixture().await;
    let before = engine
        .list_events(session.id.clone(), 0, 200)
        .await
        .unwrap()
        .len();
    let view = engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Quality,
            completion_reserve_ratio: Some(0.30),
            attention_cap: Some(5),
            stop_policy: Some(RunStopPolicy {
                no_progress_turns: 3,
                ..RunStopPolicy::default()
            }),
            updated_by: Some("operator".into()),
        })
        .await
        .unwrap();
    assert_eq!(view.profile, "quality");
    assert_eq!(view.source, "session_override");
    assert_eq!(view.completion_reserve_ratio, 0.30);
    assert_eq!(view.attention_cap, 5);
    assert_eq!(view.stop_policy.no_progress_turns, 3);
    assert!(
        view.warnings
            .iter()
            .any(|warning| warning.contains("override"))
    );

    let stored_override = engine
        .run_contract_override(&session.id)
        .await
        .unwrap()
        .expect("override");
    assert_eq!(stored_override.profile, RunProfile::Quality);
    assert_eq!(stored_override.updated_by.as_deref(), Some("operator"));
    let resources = engine.session_resources(&session.id).await.unwrap();
    assert_eq!(resources.profile, "quality");
    assert_eq!(
        resources
            .dimension("attention")
            .and_then(|dimension| dimension.hard_cap),
        Some(5.0)
    );
    let after = engine
        .list_events(session.id.clone(), 0, 200)
        .await
        .unwrap()
        .len();
    assert_eq!(after, before + 1);
}

#[tokio::test]
async fn project_run_policy_supplies_defaults_and_session_override_wins() {
    let (_data, _repo, engine, session) = fixture().await;
    let initial = engine.run_contract_view(&session.id).await.unwrap();
    assert_eq!(initial.source, "derived");
    assert_eq!(initial.profile, "balanced");
    assert_eq!(initial.completion_reserve_ratio, 0.20);
    assert_eq!(initial.attention_cap, 20);

    let policy = ProjectRunPolicy {
        default_profile: RunProfile::Fast,
        completion_reserve_ratio: 0.30,
        attention_cap: 7,
        stop_policy: RunStopPolicy {
            no_progress_turns: 4,
            ..RunStopPolicy::default()
        },
        auto_rescue: false,
        auto_reallocate_envelopes: false,
        auto_persist_envelopes: false,
        auto_reallocate_cross_department: false,
        experimental_tools: false,
        acknowledge_execution_inputs: false,
    };
    let saved = engine
        .set_project_run_policy(SetProjectRunPolicyParams {
            project_id: session.project_id.clone(),
            policy: policy.clone(),
        })
        .await
        .unwrap();
    assert_eq!(saved.policy, policy);
    assert!(saved.updated_at.is_some());

    let project_contract = engine.run_contract_view(&session.id).await.unwrap();
    assert_eq!(project_contract.source, "project_policy");
    assert_eq!(project_contract.profile, "fast");
    assert_eq!(project_contract.completion_reserve_ratio, 0.30);
    assert_eq!(project_contract.attention_cap, 7);
    assert_eq!(project_contract.stop_policy.no_progress_turns, 4);

    let project_resources = engine.session_resources(&session.id).await.unwrap();
    assert_eq!(project_resources.profile, "fast");
    assert_eq!(
        project_resources
            .dimension("attention")
            .and_then(|dimension| dimension.hard_cap),
        Some(7.0)
    );

    // A session override still wins field-by-field; unspecified optional
    // fields inherit the project policy instead of hardcoded defaults.
    let overridden = engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Quality,
            completion_reserve_ratio: None,
            attention_cap: None,
            stop_policy: None,
            updated_by: Some("operator".into()),
        })
        .await
        .unwrap();
    assert_eq!(overridden.source, "session_override");
    assert_eq!(overridden.profile, "quality");
    assert_eq!(overridden.completion_reserve_ratio, 0.30);
    assert_eq!(overridden.attention_cap, 7);
    assert_eq!(overridden.stop_policy.no_progress_turns, 4);

    let overridden_resources = engine.session_resources(&session.id).await.unwrap();
    assert_eq!(overridden_resources.profile, "quality");
    assert_eq!(
        overridden_resources
            .dimension("attention")
            .and_then(|dimension| dimension.hard_cap),
        Some(7.0)
    );
}

#[tokio::test]
async fn invalid_run_contract_override_fails_closed() {
    let (_data, _repo, engine, session) = fixture().await;
    let error = engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: Some(0.9),
            attention_cap: Some(0),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("reserve ratio"));
    assert!(
        engine
            .run_contract_override(&session.id)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn pending_critical_path_p90_can_drive_the_completion_reserve() {
    let (_data, _repo, engine, session) = fixture().await;
    engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            token_budget: Some(10_000),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    engine
        .record_agent_usage(
            &session.id,
            "worker-1",
            "Worker",
            "worker",
            Some("T1".to_string()),
            Some("impl".to_string()),
            "test-model",
            9_000,
            0,
            false,
            0.0,
        )
        .await
        .unwrap();
    engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: Some(0.2),
            attention_cap: Some(100),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap();
    let dispatch = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(dispatch.action, "defer", "{dispatch:?}");
    assert_eq!(dispatch.reason, "completion_reserve_tokens");
    assert_eq!(
        dispatch.details["completion_reserve_source"],
        "critical_path_p90"
    );
    assert_eq!(
        dispatch.details["completion_reserve_p90_tokens"],
        serde_json::json!(9_000)
    );
}

#[tokio::test]
async fn fixed_session_elapsed_time_drives_resource_time_and_completion_reserve() {
    let (_data, _repo, engine, session) = fixture().await;
    engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            time_budget_secs: Some(100),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: Some(0.2),
            attention_cap: Some(100),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap();
    let now = vp_protocol::now_rfc3339();
    let run = vp_protocol::types::SessionRun {
        run_id: "run-fixed-clock".into(),
        session_id: session.id.clone(),
        project_id: session.project_id.clone(),
        agent_id: "leader".into(),
        agent_name: "Leader".into(),
        agent_role: "leader".into(),
        task_id: None,
        department: None,
        objective: "fixed clock".into(),
        provider: "test".into(),
        model: "test-model".into(),
        status: "running".into(),
        attempt: 1,
        resumed_from_run_id: None,
        resume_root_id: "run-fixed-clock".into(),
        top_level: true,
        started_at: now.clone(),
        updated_at: now.clone(),
        ended_at: None,
        budget: vp_protocol::types::RunBudgetSnapshot {
            time_limit_secs: Some(100),
            ..Default::default()
        },
        worktree_head: String::new(),
        plan_revision: 0,
        runtime_snapshot: None,
        last_event_seq: 0,
        failure: None,
    };
    engine.store().start_session_run(&run).unwrap();
    let checkpoint = vp_protocol::types::RunCheckpoint {
        checkpoint_id: "cp-fixed-clock".into(),
        run_id: run.run_id.clone(),
        session_id: session.id.clone(),
        seq: 1,
        turn: 1,
        message_cursor: 0,
        event_cursor: 0,
        budget: vp_protocol::types::RunBudgetSnapshot {
            time_limit_secs: Some(100),
            elapsed_secs: 85,
            ..Default::default()
        },
        worktree_head: String::new(),
        plan_revision: 0,
        created_at: now,
    };
    engine.store().record_run_checkpoint(&checkpoint).unwrap();

    let status = engine
        .session_budget_with_run_clock(&session.id)
        .await
        .unwrap();
    assert_eq!(status.elapsed_secs, 85);
    assert_eq!(status.remaining_secs, Some(15));

    let resources = engine.session_resources(&session.id).await.unwrap();
    let time = resources
        .dimensions
        .iter()
        .find(|dimension| dimension.key == "time")
        .expect("time dimension");
    assert_eq!(time.used, 85.0);
    assert_eq!(time.remaining, Some(15.0));

    let decision = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_eq!(decision.action, "defer", "{decision:?}");
    assert_eq!(decision.reason, "completion_reserve_time");

    // A finished run no longer applies a per-run clock to the next dispatch.
    engine
        .store()
        .finish_session_run(&run.run_id, "completed", None)
        .unwrap();
    let status = engine
        .session_budget_with_run_clock(&session.id)
        .await
        .unwrap();
    assert_eq!(status.elapsed_secs, 0);
    assert_eq!(status.remaining_secs, Some(100));
}

#[tokio::test]
async fn critical_path_cost_reserve_uses_pending_tasks_while_a_worker_runs() {
    let (_data, _repo, engine, fixture_session) = fixture().await;
    let session = engine
        .store()
        .create_session(&fixture_session.project_id, "cost reserve")
        .unwrap();
    let session = engine.ensure_session_worktree(&session.id).await.unwrap();
    engine
        .store()
        .update_session_status(&session.id, "idle")
        .unwrap();
    // A running task and a pending task whose plan-envelope p90 cost is below
    // the proportional reserve.
    let plan = TeamPlan {
        goal: "resource snapshot".into(),
        departments: vec![PlanDepartment {
            name: "impl".into(),
            manager_title: "Implementation".into(),
            profile: "coding".into(),
            objective: "build it".into(),
            token_budget: None,
            cost_budget_usd: None,
        }],
        tasks: vec![
            PlanTask {
                id: "T1".into(),
                department: "impl".into(),
                title: "Running".into(),
                kind: "coding".into(),
                priority: 5,
                profile: Some("coding".into()),
                deps: Vec::new(),
                write_scope: vec!["src/one.rs".into()],
                acceptance: vec!["tests pass".into()],
                token_budget: None,
                cost_budget_usd: Some(10.0),
                parent_task_id: None,
                fanout_key: None,
                fanout_join_for: None,
            },
            PlanTask {
                id: "T2".into(),
                department: "impl".into(),
                title: "Pending".into(),
                kind: "coding".into(),
                priority: 5,
                profile: Some("coding".into()),
                deps: vec!["T1".into()],
                write_scope: vec!["src/two.rs".into()],
                acceptance: vec!["tests pass".into()],
                token_budget: None,
                cost_budget_usd: Some(0.5),
                parent_task_id: None,
                fanout_key: None,
                fanout_join_for: None,
            },
        ],
    };
    engine.submit_team_plan(&session.id, &plan).await.unwrap();
    let plan_seq = engine
        .task_queue(None, Some(session.id.clone()))
        .await
        .unwrap()
        .tasks[0]
        .plan_seq;
    engine
        .store()
        .claim_plan_tasks(&session.id, plan_seq, &["T1".to_string()])
        .unwrap();
    engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            cost_budget_usd: Some(10.0),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    engine
        .record_agent_usage(
            &session.id,
            "worker-1",
            "Worker",
            "worker",
            Some("T1".to_string()),
            Some("impl".to_string()),
            "test-model",
            10,
            0,
            false,
            9.4,
        )
        .await
        .unwrap();
    engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: Some(0.2),
            attention_cap: Some(100),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap();
    // Budget 10, spent 9.4, remaining 0.6. Proportional reserve is capped at
    // $0.75, but pending-only p90 cost is $0.50 so the reserve does not block.
    let decision = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_ne!(decision.reason, "completion_reserve_money", "{decision:?}");
    assert_eq!(
        decision.details["completion_reserve_source"],
        "critical_path_p90"
    );
    assert_eq!(
        decision.details["completion_reserve_p90_cost_usd"],
        serde_json::json!(0.5)
    );
}

#[tokio::test]
async fn resource_decision_dedup_serializes_concurrent_appends_and_records_clear() {
    let (_data, _repo, engine, session) = fixture().await;
    engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: None,
            attention_cap: Some(1),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap();
    let (_approval, _receiver) = engine
        .request_approval_with_risk(
            &session.id,
            "call-decision-race",
            "shell",
            json!({"command": "git status"}),
            None,
            Some("host_state"),
            Some("dedup"),
        )
        .await
        .unwrap();
    let blocked = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(blocked.reason, "attention_cap");
    let (a, b, c, d) = tokio::join!(
        engine.record_resource_decision(&blocked),
        engine.record_resource_decision(&blocked),
        engine.record_resource_decision(&blocked),
        engine.record_resource_decision(&blocked),
    );
    a.unwrap();
    b.unwrap();
    c.unwrap();
    d.unwrap();
    let decision_events = |events: &[vp_protocol::types::Event]| {
        events
            .iter()
            .filter(|event| event.kind == SESSION_RESOURCE_DECISION_EVENT)
            .count()
    };
    let events = engine
        .list_events(session.id.clone(), 0, 500)
        .await
        .unwrap();
    assert_eq!(decision_events(&events), 1);
    // Repeating the identical block still dedupes.
    engine.record_resource_decision(&blocked).await.unwrap();
    let events = engine
        .list_events(session.id.clone(), 0, 500)
        .await
        .unwrap();
    assert_eq!(decision_events(&events), 1);

    // Raising the attention cap clears the block; one explicit continue event
    // records the transition, and a repeated continue stays event-free.
    engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: None,
            attention_cap: Some(100),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap();
    let cleared = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(cleared.action, "continue", "{cleared:?}");
    engine.record_resource_decision(&cleared).await.unwrap();
    let events = engine
        .list_events(session.id.clone(), 0, 500)
        .await
        .unwrap();
    assert_eq!(decision_events(&events), 2);
    let latest = events
        .iter()
        .rfind(|event| event.kind == SESSION_RESOURCE_DECISION_EVENT)
        .unwrap();
    assert_eq!(latest.payload["action"], "continue");
    engine.record_resource_decision(&cleared).await.unwrap();
    let events = engine
        .list_events(session.id.clone(), 0, 500)
        .await
        .unwrap();
    assert_eq!(decision_events(&events), 2);
}

#[tokio::test]
async fn running_work_does_not_pause_on_the_completion_reserve() {
    let (_data, _repo, engine, session) = fixture().await;
    let plan_seq = engine
        .task_queue(None, Some(session.id.clone()))
        .await
        .unwrap()
        .tasks[0]
        .plan_seq;
    engine
        .store()
        .claim_plan_tasks(&session.id, plan_seq, &["T1".to_string()])
        .unwrap();
    engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            token_budget: Some(1_000),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    engine.record_usage(&session.id, 900, 0).await.unwrap();
    engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: Some(0.2),
            attention_cap: Some(100),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap();
    let turn = engine
        .resource_governor_decision(&session.id, "turn")
        .await
        .unwrap();
    assert_ne!(turn.action, "defer", "{turn:?}");
    assert_ne!(turn.reason, "completion_reserve_tokens", "{turn:?}");
    assert_eq!(turn.details["completion_reserve_source"], "no_pending_work");
}

#[tokio::test]
async fn governor_pauses_on_attention_cap_and_completion_reserve() {
    let (_data, _repo, engine, session) = fixture().await;
    let quiet = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(quiet.action, "continue", "{quiet:?}");

    engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: None,
            attention_cap: Some(1),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap();
    let (_approval, _receiver) = engine
        .request_approval_with_risk(
            &session.id,
            "call-resource-1",
            "shell",
            json!({"command": "git status"}),
            None,
            Some("host_state"),
            Some("test attention"),
        )
        .await
        .unwrap();
    let attention = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(attention.action, "defer", "{attention:?}");
    assert_eq!(attention.reason, "attention_cap");
    engine.record_resource_decision(&attention).await.unwrap();
    let events = engine
        .list_events(session.id.clone(), 0, 300)
        .await
        .unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.kind == SESSION_RESOURCE_DECISION_EVENT)
    );

    let _ = engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            token_budget: Some(1_000),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    engine.record_usage(&session.id, 900, 0).await.unwrap();
    engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: Some(0.2),
            attention_cap: Some(100),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap();
    let reserve = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(reserve.action, "defer", "{reserve:?}");
    assert_eq!(reserve.reason, "completion_reserve_tokens");
}

#[tokio::test]
async fn unlimited_bypasses_economic_governor_but_keeps_attention() {
    let (_data, _repo, engine, session) = fixture().await;
    engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            token_budget: Some(1_000),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    engine.record_usage(&session.id, 950, 0).await.unwrap();
    let capped = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(capped.reason, "completion_reserve_tokens", "{capped:?}");

    engine
        .set_session_unlimited(&session.id, true)
        .await
        .unwrap();
    let unlimited_dispatch = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert!(
        !unlimited_dispatch.should_block(),
        "unlimited must bypass retained economic caps: {unlimited_dispatch:?}"
    );
    let unlimited_turn = engine
        .resource_governor_decision(&session.id, "turn")
        .await
        .unwrap();
    assert!(
        !unlimited_turn.should_block(),
        "unlimited must not pause on retained economic caps: {unlimited_turn:?}"
    );

    engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: None,
            attention_cap: Some(1),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap();
    let (_approval, _receiver) = engine
        .request_approval_with_risk(
            &session.id,
            "call-unlimited-attention",
            "shell",
            json!({"command": "git status"}),
            None,
            Some("host_state"),
            Some("unlimited attention"),
        )
        .await
        .unwrap();
    let attention = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(
        attention.reason, "attention_cap",
        "unlimited does not bypass attention: {attention:?}"
    );
}

#[tokio::test]
async fn completion_reserve_uses_effective_budget_not_the_hard_cap() {
    let (_data, _repo, engine, session) = fixture().await;
    engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            token_budget: Some(1_000),
            hard_token_cap: Some(100_000),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    let fixed = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert!(
        !fixed.should_block(),
        "a fixed effective budget must not reserve a fraction of a much larger hard cap: {fixed:?}"
    );

    let auto = engine
        .create_session_with_budget_options(
            session.project_id.clone(),
            "auto reserve".into(),
            None,
            None,
            None,
            Some(BudgetMode::Auto),
            Some(vp_protocol::types::AutoBudgetPolicy {
                enabled: true,
                initial_token_budget: Some(1_000),
                hard_token_cap: Some(5_000),
                ..vp_protocol::types::AutoBudgetPolicy::default()
            }),
            0,
            false,
        )
        .await
        .unwrap();
    engine.record_usage(&auto.id, 900, 0).await.unwrap();
    let auto_decision = engine
        .resource_governor_decision(&auto.id, "dispatch")
        .await
        .unwrap();
    assert!(
        !auto_decision.should_block(),
        "Auto reserve is owned by the Auto controller, not dispatch: {auto_decision:?}"
    );
}

#[tokio::test]
async fn fixed_top_up_clamps_to_the_existing_hard_cap() {
    let (_data, _repo, engine, session) = fixture().await;
    let _ = engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            token_budget: Some(1_000),
            hard_token_cap: Some(1_200),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    let (budget, capped) = engine
        .top_up_session_budget(TopUpSessionResourcesParams {
            session_id: session.id.clone(),
            add_tokens: Some(500),
            ..TopUpSessionResourcesParams::default()
        })
        .await
        .unwrap();
    assert!(capped);
    assert_eq!(budget.effective_token_budget, Some(1_200));
    assert_eq!(budget.hard_token_cap, Some(1_200));
}

#[tokio::test]
async fn turn_governor_attention_and_hard_token_limits_are_lean() {
    let (_data, _repo, engine, session) = fixture().await;
    let quiet = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_eq!(quiet.action, "continue", "{quiet:?}");
    assert_eq!(quiet.phase, "turn");
    let quiet_states = quiet.details["states"].as_array().unwrap();
    assert!(quiet_states.iter().any(|state| state["key"] == "attention"));
    assert!(
        quiet_states.iter().all(|state| state["key"] != "capacity"
            && state["key"] != "quality"
            && state["key"] != "progress"),
        "the turn payload must not carry dispatch-only dimensions: {quiet_states:?}"
    );

    engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: None,
            attention_cap: Some(1),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap();
    let (_approval, _receiver) = engine
        .request_approval_with_risk(
            &session.id,
            "call-turn-attention",
            "shell",
            json!({"command": "git status"}),
            None,
            Some("host_state"),
            Some("turn attention"),
        )
        .await
        .unwrap();
    let attention = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_eq!(attention.action, "defer", "{attention:?}");
    assert_eq!(attention.reason, "attention_cap");
    assert_eq!(attention.details["phase"], "turn");
    let dispatch = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(dispatch.action, "defer", "{dispatch:?}");
    assert_eq!(dispatch.reason, "attention_cap");

    engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: None,
            attention_cap: Some(100),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap();
    engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            token_budget: Some(1_000),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    record_usage(&engine, &session.id, 1_000, 0).await;
    let tokens = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_eq!(tokens.action, "defer", "{tokens:?}");
    assert_eq!(tokens.reason, "resource_cap_tokens");
    let dispatch = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(dispatch.action, "defer", "{dispatch:?}");
    assert_eq!(dispatch.reason, "resource_cap_tokens");
}

#[tokio::test]
async fn turn_attention_batch_is_bounded_and_excludes_raw_input() {
    let (_data, _repo, engine, session) = fixture().await;
    engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: None,
            attention_cap: Some(1),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap();
    let mut receivers = Vec::new();
    for index in 0..10 {
        let (approval, receiver) = engine
            .request_approval_with_risk(
                &session.id,
                &format!("call-batch-{index}"),
                "shell",
                json!({
                    "command": format!("echo secret-token-{index}"),
                    "path": format!("src/f{index}.rs"),
                }),
                None,
                Some("host_state"),
                Some("batch test approval"),
            )
            .await
            .unwrap();
        assert_eq!(approval.status, "pending");
        receivers.push(receiver);
    }

    let decision = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_eq!(decision.reason, "attention_cap");
    let batch = &decision.details["attention_batch"];
    assert_eq!(batch["schema"], "verlinpark.attention_batch/v1");
    assert_eq!(batch["pending"], 10);
    assert_eq!(batch["cap"], 1);
    assert_eq!(batch["items"].as_array().unwrap().len(), 8);
    assert_eq!(batch["truncated"], true);
    assert_eq!(batch["by_risk"][0]["risk"], "host_state");
    assert_eq!(batch["by_risk"][0]["count"], 10);
    assert_eq!(batch["items"][0]["tool"], "shell");
    assert!(batch["items"][0].get("input").is_none());

    let serialized = decision.details.to_string();
    assert!(!serialized.contains("secret-token"));
    assert!(!serialized.contains("src/f0.rs"));
}

#[tokio::test]
async fn turn_governor_completion_reserve_and_warn_match_dispatch() {
    let (_data, _repo, engine, session) = fixture().await;
    engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            token_budget: Some(1_000),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    record_usage(&engine, &session.id, 850, 0).await;
    let reserve = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_eq!(reserve.action, "defer", "{reserve:?}");
    assert_eq!(reserve.reason, "completion_reserve_tokens");
    assert_eq!(reserve.details["completion_reserve_ratio"], 0.2);
    let dispatch = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(dispatch.action, "defer", "{dispatch:?}");
    assert_eq!(dispatch.reason, "completion_reserve_tokens");

    let (_warn_data, _warn_repo, warn_engine, warn_session) = fixture().await;
    warn_engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: warn_session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            token_budget: Some(1_000),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    record_usage(&warn_engine, &warn_session.id, 800, 0).await;
    let warning = warn_engine
        .resource_governor_turn_decision(&warn_session.id)
        .await
        .unwrap();
    assert_eq!(warning.action, "warn", "{warning:?}");
    assert_eq!(warning.reason, "soft_resource_limit");
    let dispatch = warn_engine
        .resource_governor_decision(&warn_session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(dispatch.action, "warn", "{dispatch:?}");
    assert_eq!(dispatch.reason, "soft_resource_limit");
}

#[tokio::test]
async fn large_fixed_budget_completion_reserve_is_capped() {
    let (_data, _repo, engine, session) = fixture().await;
    engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            token_budget: Some(4_000_000),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    record_usage(&engine, &session.id, 3_500_000, 0).await;
    let decision = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_ne!(
        decision.action, "defer",
        "a 200k reserve cap must not park a 4M session with 500k remaining: {decision:?}"
    );
    assert_ne!(decision.reason, "completion_reserve_tokens");
}

#[tokio::test]
async fn turn_governor_context_hard_limit_matches_dispatch() {
    let (_data, _repo, engine, session) = fixture().await;
    engine
        .append_event(
            &session.id,
            "context.usage",
            json!({
                "estimated_tokens": 9_000,
                "context_window": 10_000,
                "threshold_tokens": 7_500,
                "hard_limit_tokens": 9_000,
                "threshold_source": "window_ratio",
                "threshold_ratio_basis_points": 9000,
                "messages": 10,
                "calibration": 1.0,
            }),
        )
        .await
        .unwrap();
    let context = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_eq!(context.action, "defer", "{context:?}");
    assert_eq!(context.reason, "resource_cap_context");
    let dispatch = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(dispatch.action, "defer", "{dispatch:?}");
    assert_eq!(dispatch.reason, "resource_cap_context");
}

#[tokio::test]
async fn readiness_blocked_stays_a_dispatch_only_gate() {
    let (_data, _repo, engine, session) = fixture().await;
    let plan = crate::effect::classify_tool_effect(
        "remote_write",
        &json!({"path": "out/app.txt", "content": "deploy"}),
        crate::permissions::RiskLevel::External,
        false,
        &vp_protocol::types::EffectPolicy::default(),
    )
    .unwrap()
    .expect("remote write plan");
    let prepare = engine
        .prepare_tool_effect(&session.id, Some("T1"), "agent-1", "", &plan)
        .await
        .unwrap();
    let intent = match prepare {
        crate::effect::EffectPrepare::Proceed(receipt) => receipt,
        other => panic!("expected proceed, got {other:?}"),
    };
    engine.begin_effect(intent).await.unwrap();

    let readiness = engine.session_readiness(&session.id).await.unwrap();
    assert_eq!(readiness.level, "blocked", "{readiness:?}");
    let turn = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_eq!(turn.action, "continue", "{turn:?}");
    assert_ne!(turn.reason, "readiness_blocked");
    assert_eq!(turn.bottleneck.as_deref(), Some("risk"));

    let dispatch = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(dispatch.action, "defer", "{dispatch:?}");
    assert_eq!(dispatch.reason, "readiness_blocked");
}

#[tokio::test]
async fn turn_decision_uses_effects_blocked_under_token_pressure() {
    let (_data, _repo, engine, session) = fixture().await;
    let plan = crate::effect::classify_tool_effect(
        "remote_write",
        &json!({"path": "out/app.txt", "content": "deploy"}),
        crate::permissions::RiskLevel::External,
        false,
        &vp_protocol::types::EffectPolicy::default(),
    )
    .unwrap()
    .expect("remote write plan");
    let prepare = engine
        .prepare_tool_effect(&session.id, Some("T1"), "agent-1", "", &plan)
        .await
        .unwrap();
    let intent = match prepare {
        crate::effect::EffectPrepare::Proceed(receipt) => receipt,
        other => panic!("expected proceed, got {other:?}"),
    };
    engine.begin_effect(intent).await.unwrap();
    let effects = engine
        .session_effects(&session.id, None, false, 200)
        .await
        .unwrap();
    assert!(effects.blocked, "unresolved receipt must block merge");

    engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            token_budget: Some(1_000),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    record_usage(&engine, &session.id, 800, 0).await;
    let decision = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_eq!(decision.action, "defer", "{decision:?}");
    assert_eq!(decision.reason, "recovery_blocked_effect_unknown");
    assert_eq!(decision.bottleneck.as_deref(), Some("risk"));

    // Dispatch applies the same effect-pressure rule before readiness so an
    // effect-blocked session on a pressured budget gets the actionable reason.
    let dispatch = engine
        .resource_governor_decision(&session.id, "dispatch")
        .await
        .unwrap();
    assert_eq!(dispatch.action, "defer", "{dispatch:?}");
    assert_eq!(dispatch.reason, "recovery_blocked_effect_unknown");
}

#[test]
fn attention_weights_only_pending_approvals_and_unknown_effects() {
    let approval: Approval = serde_json::from_value(json!({
        "id": "ap-1",
        "session_id": "s-1",
        "tool_call_id": "call-1",
        "tool": "shell",
        "input": {},
        "status": "pending",
        "created_at": "2026-11-24T00:00:00Z",
        "approval_risk": "host_state"
    }))
    .unwrap();
    let denied: Approval = serde_json::from_value(json!({
        "id": "ap-2",
        "session_id": "s-1",
        "tool_call_id": "call-2",
        "tool": "shell",
        "input": {},
        "status": "denied",
        "created_at": "2026-11-24T00:00:00Z",
        "approval_risk": "destructive"
    }))
    .unwrap();
    let (attention, risk) = resource_attention(&[approval, denied], 1, 0);
    assert_eq!(attention.pending, 1);
    assert_eq!(attention.denied, 1);
    assert_eq!(attention.interrupts, 3, "resolved approvals stop counting");
    assert_eq!(
        risk, 8,
        "unknown effects still count, denied approval does not"
    );
    assert_eq!(attention.by_risk.len(), 1);
    assert_eq!(attention.by_risk[0].key, "host_state");
    assert_eq!(
        attention.by_risk[0].weight, 3,
        "by_risk must carry the real risk weight"
    );

    let (with_questions, question_risk) = resource_attention(&[], 0, 2);
    assert_eq!(with_questions.pending, 2);
    assert_eq!(with_questions.interrupts, 4);
    assert_eq!(question_risk, 4);
    assert_eq!(with_questions.by_risk[0].key, "question");
    assert_eq!(with_questions.by_risk[0].weight, 4);
}

#[test]
fn effects_rule_does_not_stop_unlimited_sessions() {
    let caps = AutoBudgetCaps::default();
    let dimensions = [
        governor_dimension("money", "hard_limit"),
        governor_dimension("tokens", "hard_limit"),
        governor_dimension("time", "hard_limit"),
    ];
    let mut inputs = governor_inputs(&dimensions, &caps, true);
    inputs.unlimited = false;
    let (action, reason) = resource_governor_action(&inputs);
    assert_eq!(action, "defer");
    assert!(reason == "resource_cap_money" || reason == "recovery_blocked_effect_unknown");

    inputs.unlimited = true;
    let (action, reason) = resource_governor_action(&inputs);
    assert!(
        !matches!(action.as_str(), "defer" | "pause" | "stop"),
        "unlimited must not stop on retained economic caps or blocked effects: {action} {reason}"
    );
    assert_ne!(reason, "recovery_blocked_effect_unknown");
}

#[test]
fn bottleneck_reports_tokens_when_tokens_are_the_only_pressure() {
    let dimensions = [
        governor_dimension("money", "ok"),
        governor_dimension("time", "ok"),
        governor_dimension("tokens", "soft_limit"),
        governor_dimension("context", "ok"),
    ];
    let bottleneck = resource_bottleneck(&dimensions, 0, 0, false, false);
    assert_eq!(bottleneck.as_deref(), Some("tokens"));
}

#[test]
fn top_up_never_lowers_a_corrupt_budget_and_rejects_non_finite_cost() {
    let (value, capped) = top_up_u64(Some(5_000), Some(100), Some(2_000));
    assert_eq!(
        value,
        Some(5_000),
        "a top-up must never decrease the budget"
    );
    assert!(capped);
    let (value, _capped) = top_up_u64(Some(1_000), Some(500), Some(1_200));
    assert_eq!(value, Some(1_200));
    let (value, capped) = top_up_f64(Some(5.0), Some(1.0), Some(2.0)).unwrap();
    assert_eq!(value, Some(5.0));
    assert!(capped);
    assert!(top_up_f64(Some(1e308), Some(1e308), None).is_err());
}

async fn block_one_effect(engine: &Engine, session_id: &str) {
    let plan = crate::effect::classify_tool_effect(
        "remote_write",
        &json!({"path": "out/app.txt", "content": "deploy"}),
        crate::permissions::RiskLevel::External,
        false,
        &vp_protocol::types::EffectPolicy::default(),
    )
    .unwrap()
    .expect("remote write plan");
    let prepare = engine
        .prepare_tool_effect(session_id, Some("T1"), "agent-1", "", &plan)
        .await
        .unwrap();
    let intent = match prepare {
        crate::effect::EffectPrepare::Proceed(receipt) => receipt,
        other => panic!("expected proceed, got {other:?}"),
    };
    engine.begin_effect(intent).await.unwrap();
}

#[tokio::test]
async fn unlimited_session_with_blocked_effect_and_retained_caps_keeps_running() {
    let (_data, _repo, engine, session) = fixture().await;
    block_one_effect(&engine, &session.id).await;
    engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            token_budget: Some(1_000),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    record_usage(&engine, &session.id, 950, 0).await;
    engine
        .set_session_unlimited(&session.id, true)
        .await
        .unwrap();
    let turn = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_ne!(turn.action, "defer", "{turn:?}");
    assert_ne!(turn.reason, "recovery_blocked_effect_unknown", "{turn:?}");
}

#[tokio::test]
async fn fixed_effective_budget_drives_pressure_and_effects_block_even_with_large_hard_cap() {
    let (_data, _repo, engine, session) = fixture().await;
    block_one_effect(&engine, &session.id).await;
    engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            token_budget: Some(1_000),
            hard_token_cap: Some(100_000),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap();
    engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: Some(0.0),
            attention_cap: Some(100),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap();
    record_usage(&engine, &session.id, 850, 0).await;
    let deferred = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_eq!(deferred.action, "defer", "{deferred:?}");
    assert_eq!(deferred.reason, "recovery_blocked_effect_unknown");

    // Contract and allocation preview agree on the enforced effective cap.
    let contract = engine.run_contract_view(&session.id).await.unwrap();
    assert_eq!(contract.hard_caps.token, Some(1_000));
    let allocation = engine
        .session_allocation(vp_protocol::types::SessionAllocationParams {
            session_id: session.id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(allocation.envelope.token_budget, Some(1_000));

    record_usage(&engine, &session.id, 150, 0).await;
    let exhausted = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_eq!(exhausted.action, "defer", "{exhausted:?}");
    assert_eq!(exhausted.reason, "resource_cap_tokens");
}

#[tokio::test]
async fn pending_questions_count_toward_attention_cap() {
    let (_data, _repo, engine, session) = fixture().await;
    engine
        .set_run_contract(SetRunContractParams {
            session_id: session.id.clone(),
            profile: RunProfile::Balanced,
            completion_reserve_ratio: None,
            attention_cap: Some(2),
            stop_policy: None,
            updated_by: None,
        })
        .await
        .unwrap();
    engine
        .store()
        .create_question_with_event(&session.id, "agent-1", "Leader", "Proceed?", &[])
        .unwrap();
    let turn = engine
        .resource_governor_turn_decision(&session.id)
        .await
        .unwrap();
    assert_eq!(turn.action, "defer", "{turn:?}");
    assert_eq!(turn.reason, "attention_cap");
    assert_eq!(turn.details["attention_batch"]["pending_questions"], 1);
}

#[tokio::test]
async fn fixed_configuration_rejects_effective_budget_above_hard_cap() {
    let (_data, _repo, engine, session) = fixture().await;
    let error = engine
        .set_session_budget(SetSessionBudgetParams {
            session_id: session.id.clone(),
            mode: Some(BudgetMode::Fixed),
            token_budget: Some(10_000),
            hard_token_cap: Some(1_000),
            ..SetSessionBudgetParams::default()
        })
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("exceeds hard token cap"),
        "{error:#}"
    );
}

#[tokio::test]
async fn latest_merge_attempt_supersedes_an_earlier_failed_entry() {
    let (_data, _repo, engine, session) = fixture().await;
    let store = engine.store().clone();
    let first = store
        .enqueue_merge(
            &session.id,
            "agent-1",
            "Worker",
            Some("T1"),
            "branch-1",
            "commit-1",
            "base",
            Some("first"),
        )
        .unwrap();
    store
        .update_merge_queue_entry(&first.id, "failed", Some("first failed"))
        .unwrap()
        .expect("first entry");
    let second = store
        .enqueue_merge(
            &session.id,
            "agent-1",
            "Worker",
            Some("T1"),
            "branch-2",
            "commit-2",
            "base",
            Some("second"),
        )
        .unwrap();
    store
        .update_merge_queue_entry(&second.id, "merged", Some("second merged"))
        .unwrap()
        .expect("second entry");
    let queue = engine.list_merge_queue(&session.id).await.unwrap();
    let active = latest_merge_entries(&queue);
    assert_eq!(active.len(), 1, "{active:?}");
    assert_eq!(active[0].status, "merged", "{active:?}");
    let readiness = engine.compute_session_readiness(&session.id).await.unwrap();
    assert_ne!(
        readiness.level, "blocked",
        "a superseded failed attempt must not keep readiness blocked: {readiness:?}"
    );
}

#[test]
fn readiness_cache_hit_requires_the_same_event_seq_and_short_ttl() {
    let now = Instant::now();
    let snapshot = ReadinessSnapshot {
        session_id: "ses-1".into(),
        level: "committed".into(),
        shippable: false,
        mergeable: false,
        latest_commit: Some("abc123".into()),
        latest_test: None,
        latest_test_passed: None,
        verifier: None,
        merge: None,
        changed_paths: Vec::new(),
        remaining_work: Vec::new(),
        blockers: Vec::new(),
        partial_delivery: None,
        generated_at: "2026-11-25T00:00:00Z".into(),
    };
    let cached = CachedReadiness {
        seq: 9,
        cached_at: now - Duration::from_millis(500),
        snapshot,
    };
    assert!(readiness_cache_hit(&cached, 9, now));
    assert!(!readiness_cache_hit(&cached, 10, now));
    assert!(!readiness_cache_hit(
        &cached,
        9,
        now + READINESS_CACHE_TTL + Duration::from_secs(1)
    ));
}
