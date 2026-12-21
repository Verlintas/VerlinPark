use super::*;
use crate::Engine;
use crate::tools::ToolOutput;
use std::process::Command;
use tempfile::TempDir;
use vp_protocol::types::{RunFailure, SessionRunPolicy, SessionRunPolicyResult, TeamPlan};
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
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
}

struct Fixture {
    _data: TempDir,
    _repo: TempDir,
    engine: Engine,
    session: vp_protocol::types::Session,
}

async fn fixture() -> Fixture {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some("journal".to_string()),
        )
        .await
        .unwrap();
    let mut session = engine
        .create_session(project.id, "test goal".into(), None)
        .await
        .unwrap();
    engine
        .update_session_status(&session.id, "idle")
        .await
        .unwrap();
    session.status = "idle".to_string();
    Fixture {
        _data: data,
        _repo: repo,
        engine,
        session,
    }
}

async fn begin_journal(
    fixture: &Fixture,
    objective: &str,
    top_level: bool,
    task_id: Option<&str>,
) -> RunJournal {
    RunJournal::begin(
        &fixture.engine,
        &fixture.session,
        &fixture.session.project_id,
        "leader-id",
        "Leader",
        "leader",
        task_id,
        None,
        objective,
        "test",
        "test-model",
        Path::new(fixture.session.worktree.as_deref().unwrap()),
        RunBudgetSnapshot::default(),
        top_level,
    )
    .await
    .unwrap()
}

async fn interrupt(engine: &Engine) -> usize {
    crate::run_journal::interrupt_running_runs(engine)
        .await
        .unwrap()
}

async fn finish_interrupted(fixture: &Fixture, journal: &RunJournal) {
    journal
        .finish_interrupted(&fixture.engine, "interrupted", "test crash")
        .await
        .unwrap();
}

#[tokio::test]
async fn start_checkpoint_step_tool_finish_and_detail_round_trip() {
    let fixture = fixture().await;
    let journal = begin_journal(&fixture, "write then finish", true, None).await;
    let checkpoint = journal
        .checkpoint(&fixture.engine, 1, RunBudgetSnapshot::default())
        .await
        .unwrap();
    assert_eq!(checkpoint.turn, 1);
    let request = ChatRequest::new(
        "test-model",
        vec![vp_providers::ChatMessage::user("do the thing")],
    );
    let step = journal
        .model_intent(&fixture.engine, 1, &request)
        .await
        .unwrap();
    journal
        .model_completed(
            &fixture.engine,
            &step,
            None,
            "done",
            &[],
            10,
            4,
            0,
            0,
            false,
        )
        .await
        .unwrap();
    let (tool_step, tool, _) = journal
        .tool_intent(
            &fixture.engine,
            1,
            "call-1",
            "write_file",
            &serde_json::json!({"path": "a.txt", "content": "x"}),
            None,
        )
        .await
        .unwrap();
    journal
        .tool_completed(
            &fixture.engine,
            &tool_step,
            &tool,
            &ToolOutput::ok("wrote a.txt"),
        )
        .await
        .unwrap();
    journal.finish_completed(&fixture.engine).await.unwrap();

    let runs = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 20)
        .await
        .unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, "completed");
    assert_eq!(runs[0].attempt, 1);
    let (run, steps, tools, checkpoints) =
        crate::run_journal::run_detail(&fixture.engine, &runs[0].run_id)
            .await
            .unwrap();
    assert_eq!(run.status, "completed");
    assert_eq!(steps.len(), 2);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].status, "completed");
    assert!(tools[0].result.is_some());
    assert_eq!(checkpoints.len(), 1);
    let report = fixture
        .engine
        .replay_session(&fixture.session.id)
        .await
        .unwrap();
    assert!(report.consistent, "{:?}", report.mismatches);
    assert!(report.runs_match);
    assert!(report.run_steps_match);
    assert!(report.run_checkpoints_match);
    let events = fixture
        .engine
        .list_events(fixture.session.id.clone(), 0, 100)
        .await
        .unwrap();
    for kind in [
        "session.run.started",
        "session.run.checkpointed",
        "session.run.step_intent",
        "session.run.step_completed",
        "session.run.tool_intent",
        "session.run.tool_completed",
        "session.run.completed",
    ] {
        assert!(
            events.iter().any(|event| event.kind == kind),
            "missing {kind}"
        );
    }
}

#[tokio::test]
async fn crash_recovery_classifies_model_intents_retryable_and_tool_intents_unknown() {
    let fixture = fixture().await;
    let journal = begin_journal(&fixture, "crash", true, None).await;
    journal
        .checkpoint(&fixture.engine, 1, RunBudgetSnapshot::default())
        .await
        .unwrap();
    let request = ChatRequest::new("test-model", vec![vp_providers::ChatMessage::user("go")]);
    let model_step = journal
        .model_intent(&fixture.engine, 1, &request)
        .await
        .unwrap();
    let (_tool_step, tool, _) = journal
        .tool_intent(
            &fixture.engine,
            1,
            "call-crash",
            "shell",
            &serde_json::json!({"command": "touch marker"}),
            None,
        )
        .await
        .unwrap();
    assert_eq!(tool.status, "intent");
    let interrupted = interrupt(&fixture.engine).await;
    assert_eq!(interrupted, 1);
    let runs = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 20)
        .await
        .unwrap();
    assert_eq!(runs[0].status, "interrupted");
    assert_eq!(
        runs[0]
            .failure
            .as_ref()
            .map(|failure| failure.kind.as_str()),
        Some("interrupted")
    );
    let (_, steps, tools, checkpoints) =
        crate::run_journal::run_detail(&fixture.engine, &runs[0].run_id)
            .await
            .unwrap();
    let model = steps
        .iter()
        .find(|step| step.step_id == model_step.step_id)
        .unwrap();
    assert_eq!(model.status, "intent");
    assert_eq!(tools[0].status, "unknown");
    assert!(tools[0].error.is_some());
    assert_eq!(checkpoints.len(), 1);
    let report = fixture
        .engine
        .replay_session(&fixture.session.id)
        .await
        .unwrap();
    assert!(report.consistent, "{:?}", report.mismatches);
}

#[tokio::test]
async fn records_compaction_approval_and_question_steps() {
    let fixture = fixture().await;
    let journal = begin_journal(&fixture, "aux steps", true, None).await;
    journal
        .record_compaction(&fixture.engine, 1, 10, 12, 7)
        .await
        .unwrap();
    let approval = journal
        .approval_intent(
            &fixture.engine,
            1,
            "approval-1",
            "shell",
            "call-1",
            "host_state",
            "runs outside the workspace",
        )
        .await
        .unwrap();
    journal
        .approval_completed(&fixture.engine, &approval, "denied")
        .await
        .unwrap();
    let question = journal
        .question_intent(
            &fixture.engine,
            1,
            "question-1",
            "Which branch?",
            &["main".into(), "dev".into()],
        )
        .await
        .unwrap();
    journal
        .question_completed(&fixture.engine, &question, "answered")
        .await
        .unwrap();
    journal
        .finish_failed(&fixture.engine, "budget_exceeded", "test stop")
        .await
        .unwrap();
    let run = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(run.status, "failed");
    let (_, steps, _, _) = crate::run_journal::run_detail(&fixture.engine, &run.run_id)
        .await
        .unwrap();
    for kind in ["compaction", "approval", "question"] {
        assert!(
            steps
                .iter()
                .any(|step| step.kind == kind && step.status == "completed"),
            "missing completed {kind} step"
        );
    }
    let report = fixture
        .engine
        .replay_session(&fixture.session.id)
        .await
        .unwrap();
    assert!(report.consistent, "{:?}", report.mismatches);
    assert!(report.run_steps_match);
}

#[tokio::test]
async fn duplicate_write_gate_replays_without_consuming_the_source() {
    let fixture = fixture().await;
    let journal = begin_journal(&fixture, "write", true, None).await;
    let (step, tool, _) = journal
        .tool_intent(
            &fixture.engine,
            1,
            "call-write",
            "write_file",
            &serde_json::json!({"path": "dup.txt", "content": "one"}),
            None,
        )
        .await
        .unwrap();
    journal
        .tool_completed(
            &fixture.engine,
            &step,
            &tool,
            &ToolOutput::ok("wrote dup.txt"),
        )
        .await
        .unwrap();
    finish_interrupted(&fixture, &journal).await;
    let old = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap()
        .remove(0);
    let resumed = crate::run_journal::begin_resumed_run(
        &fixture.engine,
        &fixture.session,
        &old,
        "test",
        "test-model",
        Path::new(fixture.session.worktree.as_deref().unwrap()),
        RunBudgetSnapshot::default(),
    )
    .await
    .unwrap();
    let input = serde_json::json!({"path": "dup.txt", "content": "one"});
    let first = resumed
        .check_duplicate_write(&fixture.engine, "write_file", &input)
        .await
        .unwrap();
    assert!(first.is_some());
    assert!(first.unwrap().content.contains("durable journal"));
    let second = resumed
        .check_duplicate_write(&fixture.engine, "write_file", &input)
        .await
        .unwrap();
    assert!(
        second.is_some(),
        "the replay must not consume the source row; a repeated call returns the same journaled result"
    );
    let different = serde_json::json!({"path": "dup.txt", "content": "two"});
    assert!(
        resumed
            .check_duplicate_write(&fixture.engine, "write_file", &different)
            .await
            .unwrap()
            .is_none(),
        "a different canonical input is a fresh write"
    );
    // A read-only tool is never blocked by the write gate.
    assert!(
        resumed
            .check_duplicate_write(
                &fixture.engine,
                "read_file",
                &serde_json::json!({"path": "README.md"})
            )
            .await
            .unwrap()
            .is_none()
    );
    resumed
        .finish_failed(&fixture.engine, "error", "simulated failure")
        .await
        .unwrap();
    let third = resumed
        .check_duplicate_write(&fixture.engine, "write_file", &input)
        .await
        .unwrap();
    assert!(
        third.is_some(),
        "a failed resume must still replay the original completed write"
    );

    let failed_journal = begin_journal(&fixture, "failed write", true, None).await;
    let (failed_step, failed_tool, _) = failed_journal
        .tool_intent(
            &fixture.engine,
            1,
            "call-failed-write",
            "write_file",
            &serde_json::json!({"path": "failed.txt", "content": "x"}),
            None,
        )
        .await
        .unwrap();
    failed_journal
        .tool_completed(
            &fixture.engine,
            &failed_step,
            &failed_tool,
            &ToolOutput::error("disk full"),
        )
        .await
        .unwrap();
    finish_interrupted(&fixture, &failed_journal).await;
    let failed_old = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap()
        .into_iter()
        .find(|run| run.run_id == failed_journal.id())
        .unwrap();
    let failed_resume = crate::run_journal::begin_resumed_run(
        &fixture.engine,
        &fixture.session,
        &failed_old,
        "test",
        "test-model",
        Path::new(fixture.session.worktree.as_deref().unwrap()),
        RunBudgetSnapshot::default(),
    )
    .await
    .unwrap();
    assert!(
        failed_resume
            .check_duplicate_write(
                &fixture.engine,
                "write_file",
                &serde_json::json!({"path": "failed.txt", "content": "x"})
            )
            .await
            .unwrap()
            .is_none(),
        "a failed write was not applied and may be retried"
    );
}

#[tokio::test]
async fn preflight_rejects_attempt_age_and_cancelled_runs() {
    let fixture = fixture().await;
    let journal = begin_journal(&fixture, "limits", true, None).await;
    finish_interrupted(&fixture, &journal).await;
    let run = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap()
        .remove(0);
    let mut policy = SessionRunPolicy::default();
    let mismatch = preflight(
        &fixture.engine,
        &fixture.session,
        &run,
        &policy,
        "test",
        "test-model",
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap_err();
    assert!(format!("{mismatch:#}").contains("attempts"));
    policy.max_attempts = 2;
    let old_start = (time::OffsetDateTime::now_utc() - time::Duration::hours(48))
        .format(&Rfc3339)
        .unwrap();
    let mut old_run = run.clone();
    old_run.started_at = old_start;
    let mismatch = preflight(
        &fixture.engine,
        &fixture.session,
        &old_run,
        &policy,
        "test",
        "test-model",
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap_err();
    assert!(format!("{mismatch:#}").contains("hour(s) old"));

    let mut running_session = fixture.session.clone();
    running_session.status = "running".into();
    let mut fresh_run = run.clone();
    fresh_run.started_at = time::OffsetDateTime::now_utc().format(&Rfc3339).unwrap();
    let mismatch = preflight(
        &fixture.engine,
        &running_session,
        &fresh_run,
        &policy,
        "test",
        "test-model",
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap_err();
    assert!(format!("{mismatch:#}").contains("only idle"));

    let mut cancelled = run.clone();
    cancelled.failure = Some(RunFailure {
        kind: "cancelled".into(),
        message: "operator".into(),
    });
    let mismatch = preflight(
        &fixture.engine,
        &fixture.session,
        &cancelled,
        &policy,
        "test",
        "test-model",
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap_err();
    assert!(format!("{mismatch:#}").contains("cancelled"));
}

#[tokio::test]
async fn preflight_rejects_plan_provider_budget_and_task_scope() {
    let fixture = fixture().await;
    let journal = begin_journal(&fixture, "checks", true, None).await;
    finish_interrupted(&fixture, &journal).await;
    let run = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap()
        .remove(0);
    let mut policy = SessionRunPolicy {
        auto_resume: false,
        max_attempts: 2,
        max_age_hours: 24,
    };
    // Provider mismatch.
    let error = preflight(
        &fixture.engine,
        &fixture.session,
        &run,
        &policy,
        "other-provider",
        "test-model",
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap_err();
    assert!(format!("{error:#}").contains("provider"));
    // Model mismatch.
    let error = preflight(
        &fixture.engine,
        &fixture.session,
        &run,
        &policy,
        "test",
        "other-model",
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap_err();
    assert!(format!("{error:#}").contains("model"));
    // Plan changed after the checkpoint.
    let plan: TeamPlan = serde_json::from_value(serde_json::json!({
        "goal": "test goal",
        "departments": [{
            "name": "impl",
            "manager_title": "Implementation",
            "profile": "coding",
            "objective": "build"
        }],
        "tasks": [{
            "id": "T1",
            "department": "impl",
            "title": "task",
            "kind": "coding",
            "deps": [],
            "acceptance": ["done"]
        }]
    }))
    .unwrap();
    fixture
        .engine
        .set_team_plan(&fixture.session.id, &plan)
        .await
        .unwrap();
    let error = preflight(
        &fixture.engine,
        &fixture.session,
        &run,
        &policy,
        "test",
        "test-model",
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap_err();
    assert!(format!("{error:#}").contains("plan revision"));
    // Task-scoped runs are not resumed through session.run.resume.
    let mut task_run = run.clone();
    task_run.task_id = Some("T1".into());
    let error = preflight(
        &fixture.engine,
        &fixture.session,
        &task_run,
        &policy,
        "test",
        "test-model",
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap_err();
    assert!(format!("{error:#}").contains("task-scoped"));
    // Budget exhaustion.
    let mut budget_session = fixture
        .engine
        .create_session(
            fixture.session.project_id.clone(),
            "budget".into(),
            Some(10),
        )
        .await
        .unwrap();
    fixture
        .engine
        .record_agent_usage_with_cache(
            &budget_session.id,
            "agent",
            "Agent",
            "leader",
            None,
            None,
            "test-model",
            10,
            0,
            0,
            0,
            false,
            0.0,
        )
        .await
        .unwrap();
    budget_session.tokens_in = 10;
    fixture
        .engine
        .update_session_status(&budget_session.id, "idle")
        .await
        .unwrap();
    budget_session.status = "idle".to_string();
    let mut budget_run = run.clone();
    budget_run.session_id = budget_session.id.clone();
    policy.max_attempts = 2;
    let error = preflight(
        &fixture.engine,
        &budget_session,
        &budget_run,
        &policy,
        "test",
        "test-model",
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap_err();
    assert!(format!("{error:#}").contains("budget"));
}

#[tokio::test]
async fn preflight_accepts_recorded_head_and_clean_descendant_but_rejects_divergence() {
    let fixture = fixture().await;
    let journal = begin_journal(&fixture, "head", true, None).await;
    journal
        .checkpoint(&fixture.engine, 1, RunBudgetSnapshot::default())
        .await
        .unwrap();
    finish_interrupted(&fixture, &journal).await;
    let run = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap()
        .remove(0);
    let policy = SessionRunPolicy {
        auto_resume: false,
        max_attempts: 2,
        max_age_hours: 24,
    };
    preflight(
        &fixture.engine,
        &fixture.session,
        &run,
        &policy,
        "test",
        "test-model",
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap();
    let worktree = PathBuf::from(fixture.session.worktree.as_deref().unwrap());
    std::fs::write(worktree.join("README.md"), "advanced\n").unwrap();
    let status = Command::new("git")
        .arg("-C")
        .arg(&worktree)
        .args(["add", "."])
        .status()
        .unwrap();
    assert!(status.success());
    let status = Command::new("git")
        .arg("-C")
        .arg(&worktree)
        .args(["commit", "-q", "-m", "advance"])
        .status()
        .unwrap();
    assert!(status.success());
    preflight(
        &fixture.engine,
        &fixture.session,
        &run,
        &policy,
        "test",
        "test-model",
        time::OffsetDateTime::now_utc(),
    )
    .await
    .expect("a clean descendant is compatible");
    let status = Command::new("git")
        .arg("-C")
        .arg(&worktree)
        .args(["checkout", "--orphan", "unrelated"])
        .output()
        .unwrap();
    assert!(status.status.success());
    let status = Command::new("git")
        .arg("-C")
        .arg(&worktree)
        .args(["add", "-A"])
        .status()
        .unwrap();
    assert!(status.success());
    let status = Command::new("git")
        .arg("-C")
        .arg(&worktree)
        .args(["commit", "-q", "-m", "orphan"])
        .status()
        .unwrap();
    assert!(status.success());
    let error = preflight(
        &fixture.engine,
        &fixture.session,
        &run,
        &policy,
        "test",
        "test-model",
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap_err();
    assert!(format!("{error:#}").contains("does not match"));
}

#[tokio::test]
async fn repair_rebuilds_missing_run_journal_projections() {
    let fixture = fixture().await;
    let journal = begin_journal(&fixture, "repair", true, None).await;
    journal
        .checkpoint(&fixture.engine, 1, RunBudgetSnapshot::default())
        .await
        .unwrap();
    let (step, tool, _) = journal
        .tool_intent(
            &fixture.engine,
            1,
            "call-r",
            "read_file",
            &serde_json::json!({"path": "README.md"}),
            None,
        )
        .await
        .unwrap();
    journal
        .tool_completed(&fixture.engine, &step, &tool, &ToolOutput::ok("hello"))
        .await
        .unwrap();
    journal.finish_completed(&fixture.engine).await.unwrap();
    // Simulate a damaged projection. Operational tool rows are preserved;
    // overwrite the event-backed run/step/checkpoint rows instead.
    let store = fixture.engine.store().clone();
    let session_id = fixture.session.id.clone();
    let mut runs = crate::run_journal::session_runs(&fixture.engine, &session_id, 10)
        .await
        .unwrap();
    runs[0].status = "failed".to_string();
    store
        .replace_run_journal_projections(&session_id, &runs, &[], &[])
        .unwrap();
    let report = fixture
        .engine
        .replay_session(&fixture.session.id)
        .await
        .unwrap();
    assert!(!report.runs_match);
    assert!(!report.consistent);
    let repaired = fixture
        .engine
        .repair_session(&fixture.session.id)
        .await
        .unwrap();
    assert!(repaired.repaired);
    assert!(repaired.runs_match || repaired.consistent);
    let runs = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap();
    assert_eq!(runs.len(), 1);
    let (_, steps, tools, checkpoints) =
        crate::run_journal::run_detail(&fixture.engine, &runs[0].run_id)
            .await
            .unwrap();
    assert_eq!(steps.len(), 1);
    assert_eq!(tools.len(), 1);
    assert_eq!(checkpoints.len(), 1);
}

#[tokio::test]
async fn export_and_import_preserve_the_replayable_run_journal() {
    let fixture = fixture().await;
    let journal = begin_journal(&fixture, "bundle", true, None).await;
    journal
        .checkpoint(&fixture.engine, 1, RunBudgetSnapshot::default())
        .await
        .unwrap();
    journal.finish_completed(&fixture.engine).await.unwrap();
    let bundle = fixture
        .engine
        .export_session(&fixture.session.id)
        .await
        .unwrap();
    assert_eq!(bundle.session_runs.len(), 1);
    assert_eq!(bundle.run_checkpoints.len(), 1);
    let other_data = TempDir::new().unwrap();
    let other = Engine::new(Store::open(other_data.path()).unwrap());
    let imported = other.import_session(bundle).await.unwrap();
    let runs = crate::run_journal::session_runs(&other, &imported.session_id, 10)
        .await
        .unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, "completed");
    let detail = other.session_run_detail(&runs[0].run_id).await.unwrap();
    assert_eq!(detail.checkpoints.len(), 1);
}

#[tokio::test]
async fn imported_archives_are_not_resumed_without_operational_tool_outcomes() {
    let fixture = fixture().await;
    let journal = begin_journal(&fixture, "imported", true, None).await;
    journal
        .finish_interrupted(&fixture.engine, "interrupted", "crash")
        .await
        .unwrap();
    let bundle = fixture
        .engine
        .export_session(&fixture.session.id)
        .await
        .unwrap();
    let other_data = TempDir::new().unwrap();
    let other = Engine::new(Store::open(other_data.path()).unwrap());
    let imported = other.import_session(bundle).await.unwrap();
    other
        .update_session_status(&imported.session_id, "idle")
        .await
        .unwrap();
    let session = other
        .list_sessions(None)
        .await
        .unwrap()
        .into_iter()
        .find(|session| session.id == imported.session_id)
        .unwrap();
    let run = crate::run_journal::session_runs(&other, &session.id, 10)
        .await
        .unwrap()
        .remove(0);
    let policy = SessionRunPolicy {
        auto_resume: false,
        max_attempts: 2,
        max_age_hours: 24,
    };
    let error = preflight(
        &other,
        &session,
        &run,
        &policy,
        "test",
        "test-model",
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap_err();
    assert!(format!("{error:#}").contains("imported or rehydrated"));
}

#[tokio::test]
async fn policy_round_trips_through_engine_and_manifest() {
    let fixture = fixture().await;
    let policy = SessionRunPolicy {
        auto_resume: true,
        max_attempts: 3,
        max_age_hours: 12,
    };
    let result: SessionRunPolicyResult = fixture
        .engine
        .set_session_run_policy(&fixture.session.project_id, policy.clone())
        .await
        .unwrap();
    assert_eq!(result.policy, policy);
    let loaded = fixture
        .engine
        .session_run_policy(&fixture.session.project_id)
        .await
        .unwrap();
    assert_eq!(loaded.policy, policy);
    assert!(
        fixture
            .engine
            .session_run_policy("missing-project")
            .await
            .is_err()
    );
    let bad = SessionRunPolicy {
        max_attempts: 4,
        ..policy
    };
    assert!(
        fixture
            .engine
            .set_session_run_policy(&fixture.session.project_id, bad)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn run_journal_events_do_not_disturb_operation_receipts() {
    let fixture = fixture().await;
    let begin = crate::operation::begin(
        fixture.engine.store(),
        &fixture.session.id,
        Some("op-journal"),
        "session.run.resume",
        &serde_json::json!({"session_id": fixture.session.id, "run_id": null}),
    )
    .await
    .unwrap();
    let crate::operation::OperationStart::Proceed(receipt) = begin else {
        panic!("expected a new operation");
    };
    let journal = begin_journal(&fixture, "op", true, None).await;
    journal.finish_completed(&fixture.engine).await.unwrap();
    crate::operation::complete(&receipt, &serde_json::json!({"resumed": true}))
        .await
        .unwrap();
    let replay = crate::operation::begin(
        fixture.engine.store(),
        &fixture.session.id,
        Some("op-journal"),
        "session.run.resume",
        &serde_json::json!({"session_id": fixture.session.id, "run_id": null}),
    )
    .await
    .unwrap();
    let crate::operation::OperationStart::Replay(result) = replay else {
        panic!("completed receipt must replay");
    };
    let value: serde_json::Value = crate::operation::replay(&result).unwrap();
    assert_eq!(value["resumed"], true);
}
