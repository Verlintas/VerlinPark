use super::*;
use crate::Engine;
use crate::tools::ToolOutput;
use std::process::Command;
use tempfile::TempDir;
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
            Some("edge".into()),
        )
        .await
        .unwrap();
    let mut session = engine
        .create_session(project.id, "edge".into(), None)
        .await
        .unwrap();
    engine
        .update_session_status(&session.id, "idle")
        .await
        .unwrap();
    session.status = "idle".into();
    Fixture {
        _data: data,
        _repo: repo,
        engine,
        session,
    }
}

async fn journal(fixture: &Fixture, objective: &str) -> RunJournal {
    RunJournal::begin(
        &fixture.engine,
        &fixture.session,
        &fixture.session.project_id,
        "leader",
        "Leader",
        "leader",
        None,
        None,
        objective,
        "test",
        "test-model",
        Path::new(fixture.session.worktree.as_deref().unwrap()),
        RunBudgetSnapshot::default(),
        true,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn terminal_run_status_cannot_be_overwritten() {
    let fixture = fixture().await;
    let journal = journal(&fixture, "terminal").await;
    journal.finish_completed(&fixture.engine).await.unwrap();
    let store = fixture.engine.store().clone();
    let run_id = journal.id().to_string();
    let error = store
        .finish_session_run(&run_id, "failed", None)
        .unwrap_err();
    assert!(format!("{error:#}").contains("not running"));
    let runs = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap();
    assert_eq!(runs[0].status, "completed");
}

#[tokio::test]
async fn a_durable_cancel_request_survives_a_crash_and_blocks_auto_resume() {
    let fixture = fixture().await;
    let journal = journal(&fixture, "cancel then crash").await;
    let run_id = journal.id().to_string();
    fixture
        .engine
        .append_event(
            &fixture.session.id,
            "session.run.cancel_requested",
            serde_json::json!({"run_id": run_id}),
        )
        .await
        .unwrap();
    drop(journal);
    let interrupted = crate::run_journal::interrupt_running_runs(&fixture.engine)
        .await
        .unwrap();
    assert_eq!(interrupted, 1);
    let run = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(run.status, "interrupted");
    assert_eq!(
        run.failure.as_ref().map(|failure| failure.kind.as_str()),
        Some("cancelled")
    );
    let store = fixture.engine.store().clone();
    assert!(
        store.list_resumable_session_runs(10).unwrap().is_empty(),
        "a cancelled run must not be picked up by auto resume"
    );
}

#[tokio::test]
async fn recovery_ignores_completed_runs() {
    let fixture = fixture().await;
    let journal = journal(&fixture, "already done").await;
    journal.finish_completed(&fixture.engine).await.unwrap();
    let interrupted = crate::run_journal::interrupt_running_runs(&fixture.engine)
        .await
        .unwrap();
    assert_eq!(interrupted, 0);
    let runs = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap();
    assert_eq!(runs[0].status, "completed");
}

#[tokio::test]
async fn gate_deferral_finishes_the_run_as_deferred_and_blocks_resume() {
    let fixture = fixture().await;
    let journal = journal(&fixture, "external gate wait").await;
    let run_id = journal.id().to_string();
    journal
        .finish_deferred(&fixture.engine, "waiting for gate gate-1")
        .await
        .unwrap();

    let runs = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap();
    assert_eq!(runs.len(), 1);
    let run = runs[0].clone();
    assert_eq!(
        run.status, "deferred",
        "a gate handoff must be an explicit terminal run status"
    );
    assert_eq!(
        run.failure.as_ref().map(|failure| failure.kind.as_str()),
        Some("deferred")
    );
    assert!(run.ended_at.is_some(), "deferred runs must be ended");
    assert!(!is_resumable_status(&run.status));

    let events = fixture
        .engine
        .list_events(fixture.session.id.clone(), 0, 100)
        .await
        .unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.kind == "session.run.deferred"),
        "the deferral must emit a terminal run event"
    );
    let report = fixture
        .engine
        .replay_session(&fixture.session.id)
        .await
        .unwrap();
    assert!(report.runs_match, "{:?}", report.mismatches);
    assert!(report.consistent, "{:?}", report.mismatches);

    // The row is terminal, so it is neither resumable nor rewritten by
    // restart recovery.
    let store = fixture.engine.store().clone();
    assert!(
        store.list_resumable_session_runs(10).unwrap().is_empty(),
        "a deferred run must not be auto-resumed"
    );
    assert_eq!(
        crate::run_journal::interrupt_running_runs(&fixture.engine)
            .await
            .unwrap(),
        0,
        "restart recovery must ignore a deferred terminal run"
    );
    let error = store
        .finish_session_run(&run_id, "failed", None)
        .unwrap_err();
    assert!(format!("{error:#}").contains("not running"));

    let policy = crate::run_journal::policy(&fixture.engine, &fixture.session.project_id)
        .await
        .unwrap();
    let error = preflight(
        &fixture.engine,
        &fixture.session,
        &run,
        &policy,
        "test",
        "test-model",
        OffsetDateTime::now_utc(),
    )
    .await
    .unwrap_err();
    assert!(
        format!("{error:#}").contains("deferred"),
        "preflight must name the terminal deferral: {error:#}"
    );
}

#[tokio::test]
async fn start_rejects_a_project_that_does_not_own_the_session() {
    let fixture = fixture().await;
    let now = now_rfc3339();
    let run = SessionRun {
        run_id: "bad-run".into(),
        session_id: fixture.session.id.clone(),
        project_id: "other-project".into(),
        agent_id: "agent".into(),
        agent_name: "Agent".into(),
        agent_role: "leader".into(),
        task_id: None,
        department: None,
        objective: "bad".into(),
        provider: "test".into(),
        model: "test".into(),
        status: "running".into(),
        attempt: 1,
        resumed_from_run_id: None,
        resume_root_id: "bad-run".into(),
        top_level: true,
        started_at: now.clone(),
        updated_at: now,
        ended_at: None,
        budget: RunBudgetSnapshot::default(),
        worktree_head: String::new(),
        plan_revision: 0,
        runtime_snapshot: None,
        last_event_seq: 0,
        failure: None,
    };
    let store = fixture.engine.store().clone();
    let error = store.start_session_run(&run).unwrap_err();
    assert!(format!("{error:#}").contains("does not match"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_claim_allows_exactly_one_consumer() {
    let fixture = fixture().await;
    let journal = journal(&fixture, "claim race").await;
    let (step, tool, _) = journal
        .tool_intent(
            &fixture.engine,
            1,
            "call-race",
            "write_file",
            &serde_json::json!({"path": "race.txt", "content": "x"}),
            None,
        )
        .await
        .unwrap();
    journal
        .tool_completed(
            &fixture.engine,
            &step,
            &tool,
            &ToolOutput::ok("wrote race.txt"),
        )
        .await
        .unwrap();
    journal
        .finish_interrupted(&fixture.engine, "interrupted", "crash")
        .await
        .unwrap();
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
    let new_run_id = resumed.id().to_string();
    let store = fixture.engine.store().clone();
    let fingerprint = tool_fingerprint(
        "write_file",
        &serde_json::json!({"path": "race.txt", "content": "x"}),
    )
    .unwrap();
    let mut tasks = Vec::new();
    for _ in 0..2 {
        let store = store.clone();
        let run_id = new_run_id.clone();
        let fingerprint = fingerprint.clone();
        let new_run_id = new_run_id.clone();
        tasks.push(tokio::task::spawn_blocking(move || {
            store.claim_completed_tool_result(&run_id, "write_file", &fingerprint, &new_run_id)
        }));
    }
    let results = futures_util::future::join_all(tasks).await;
    let claimed = results
        .into_iter()
        .map(|result| result.unwrap().unwrap())
        .filter(Option::is_some)
        .count();
    assert_eq!(claimed, 1);
}

#[tokio::test]
async fn run_list_order_and_limit_are_deterministic() {
    let fixture = fixture().await;
    let first = journal(&fixture, "first").await;
    first.finish_completed(&fixture.engine).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    let second = journal(&fixture, "second").await;
    second.finish_completed(&fixture.engine).await.unwrap();
    let all = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].run_id, second.id());
    assert_eq!(all[1].run_id, first.id());
    let limited = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 1)
        .await
        .unwrap();
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].run_id, second.id());
}

#[tokio::test]
async fn lineage_note_includes_tools_from_an_earlier_attempt() {
    let fixture = fixture().await;
    let first = journal(&fixture, "lineage").await;
    let (step, tool, _) = first
        .tool_intent(
            &fixture.engine,
            1,
            "call-first",
            "write_file",
            &serde_json::json!({"path": "first.txt", "content": "1"}),
            None,
        )
        .await
        .unwrap();
    first
        .tool_completed(
            &fixture.engine,
            &step,
            &tool,
            &ToolOutput::ok("wrote first.txt"),
        )
        .await
        .unwrap();
    first
        .finish_interrupted(&fixture.engine, "interrupted", "crash")
        .await
        .unwrap();
    let old = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap()
        .remove(0);
    let second = crate::run_journal::begin_resumed_run(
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
    second
        .finish_interrupted(&fixture.engine, "interrupted", "second crash")
        .await
        .unwrap();
    let second_run = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap()
        .into_iter()
        .find(|run| run.run_id == second.id())
        .unwrap();
    let policy = SessionRunPolicy {
        auto_resume: false,
        max_attempts: 3,
        max_age_hours: 24,
    };
    let plan = preflight(
        &fixture.engine,
        &fixture.session,
        &second_run,
        &policy,
        "test",
        "test-model",
        time::OffsetDateTime::now_utc(),
    )
    .await
    .unwrap();
    assert!(plan.note.contains("first.txt"));
    assert!(plan.note.contains("wrote first.txt"));
}

#[tokio::test]
async fn repair_reverts_corrupted_step_and_checkpoint_rows() {
    let fixture = fixture().await;
    let journal = journal(&fixture, "repair rows").await;
    journal
        .checkpoint(&fixture.engine, 1, RunBudgetSnapshot::default())
        .await
        .unwrap();
    let request = ChatRequest::new("test-model", vec![vp_providers::ChatMessage::user("go")]);
    let step = journal
        .model_intent(&fixture.engine, 1, &request)
        .await
        .unwrap();
    journal
        .model_completed(&fixture.engine, &step, None, "done", &[], 1, 1, 0, 0, false)
        .await
        .unwrap();
    journal.finish_completed(&fixture.engine).await.unwrap();
    let runs = crate::run_journal::session_runs(&fixture.engine, &fixture.session.id, 10)
        .await
        .unwrap();
    let mut steps = fixture
        .engine
        .session_run_detail(&runs[0].run_id)
        .await
        .unwrap()
        .steps;
    let mut checkpoints = fixture
        .engine
        .session_run_detail(&runs[0].run_id)
        .await
        .unwrap()
        .checkpoints;
    steps[0].status = "failed".into();
    checkpoints[0].turn = 99;
    fixture
        .engine
        .store()
        .replace_run_journal_projections(&fixture.session.id, &runs, &steps, &checkpoints)
        .unwrap();
    let report = fixture
        .engine
        .replay_session(&fixture.session.id)
        .await
        .unwrap();
    assert!(!report.run_steps_match);
    assert!(!report.run_checkpoints_match);
    fixture
        .engine
        .repair_session(&fixture.session.id)
        .await
        .unwrap();
    let repaired = fixture
        .engine
        .replay_session(&fixture.session.id)
        .await
        .unwrap();
    assert!(repaired.run_steps_match, "{:?}", repaired.mismatches);
    assert!(repaired.run_checkpoints_match, "{:?}", repaired.mismatches);
}
