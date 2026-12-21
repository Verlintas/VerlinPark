use super::*;
use vp_store::Store;

fn sample_run(session_id: &str) -> SessionRun {
    SessionRun {
        run_id: "run-1".to_string(),
        session_id: session_id.to_string(),
        project_id: "project-1".to_string(),
        agent_id: "agent-1".to_string(),
        agent_name: "Leader".to_string(),
        agent_role: "leader".to_string(),
        task_id: None,
        department: None,
        objective: "test".to_string(),
        provider: "fake".to_string(),
        model: "fake-model".to_string(),
        status: "running".to_string(),
        attempt: 1,
        resumed_from_run_id: None,
        resume_root_id: "run-1".to_string(),
        top_level: true,
        started_at: now_rfc3339(),
        updated_at: now_rfc3339(),
        ended_at: None,
        budget: RunBudgetSnapshot::default(),
        worktree_head: String::new(),
        plan_revision: 0,
        runtime_snapshot: None,
        last_event_seq: 0,
        failure: None,
    }
}

#[test]
fn bounded_tool_result_keeps_failure_contract_for_resume() {
    let output = ToolOutput::error_coded(
        "edit_file",
        crate::tooling::errors::ToolErrorCode::PATCH_CONFLICT,
        "old_string was not found",
    )
    .with_failure_evidence("path=src/lib.rs");
    let value = bounded_tool_result(&output);
    assert_eq!(value["is_error"], true);
    assert_eq!(value["error_code"], "PATCH_CONFLICT");
    assert_eq!(value["retryable"], true);
    assert_eq!(value["structured"]["code"], "PATCH_CONFLICT");
    assert_eq!(value["structured"]["tool"], "edit_file");
    assert_eq!(value["structured"]["evidence"], "path=src/lib.rs");
    assert!(
        value["content"]
            .as_str()
            .unwrap()
            .starts_with("error[PATCH_CONFLICT]")
    );
}

#[test]
fn canonical_fingerprint_ignores_object_key_order() {
    let first = serde_json::json!({"path": "src/a.rs", "content": "x"});
    let second = serde_json::json!({"content": "x", "path": "src/a.rs"});
    assert_eq!(
        tool_fingerprint("write_file", &first).unwrap(),
        tool_fingerprint("write_file", &second).unwrap()
    );
    assert_ne!(
        tool_fingerprint("write_file", &first).unwrap(),
        tool_fingerprint("edit_file", &first).unwrap()
    );
}

#[test]
fn policy_bounds_are_enforced() {
    let mut policy = SessionRunPolicy::default();
    assert!(validate_policy(&policy).is_ok());
    policy.max_attempts = 0;
    assert!(validate_policy(&policy).is_err());
    policy.max_attempts = 4;
    assert!(validate_policy(&policy).is_err());
    policy.max_attempts = 3;
    policy.max_age_hours = 169;
    assert!(validate_policy(&policy).is_err());
}

#[test]
fn note_names_completed_writes_and_unknown_calls() {
    let run = sample_run("ses-1");
    let tools = vec![
        RunToolCall {
            run_id: "run-1".into(),
            session_id: "ses-1".into(),
            step_id: "step-1".into(),
            tool_call_id: "call-1".into(),
            tool_name: "write_file".into(),
            input_fingerprint: "fp".into(),
            status: "completed".into(),
            result: Some(serde_json::json!({"content": "wrote src/a.rs"})),
            error: None,
            consumed_by_run_id: None,
            consumed_at: None,
            created_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        },
        RunToolCall {
            run_id: "run-1".into(),
            session_id: "ses-1".into(),
            step_id: "step-2".into(),
            tool_call_id: "call-2".into(),
            tool_name: "shell".into(),
            input_fingerprint: "fp2".into(),
            status: "unknown".into(),
            result: None,
            error: Some("daemon stopped".into()),
            consumed_by_run_id: None,
            consumed_at: None,
            created_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        },
    ];
    let note = build_journal_note(&run, &tools, None, 3);
    assert!(note.contains("Completed write tools"));
    assert!(note.contains("write_file call-1"));
    assert!(note.contains("Unknown or interrupted"));
    assert!(note.contains("verify state"));
    assert!(note.contains("last provider turn was 3"));
}

#[test]
fn note_is_bounded() {
    let run = sample_run("ses-1");
    let tools = (0..200)
        .map(|index| RunToolCall {
            run_id: "run-1".into(),
            session_id: "ses-1".into(),
            step_id: format!("step-{index}"),
            tool_call_id: format!("call-{index}"),
            tool_name: "shell".into(),
            input_fingerprint: format!("fp-{index}"),
            status: "completed".into(),
            result: Some(serde_json::json!({"content": "x".repeat(500)})),
            error: None,
            consumed_by_run_id: None,
            consumed_at: None,
            created_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        })
        .collect::<Vec<_>>();
    let note = build_journal_note(&run, &tools, None, 9);
    assert!(note.chars().count() <= MAX_NOTE_CHARS + 1);
}

#[tokio::test]
async fn replay_derives_runs_steps_and_checkpoints_and_ignores_tool_events() {
    let event = |seq: u64, kind: &str, payload: Value| Event {
        session_id: "ses-1".into(),
        seq,
        kind: kind.into(),
        payload,
        created_at: now_rfc3339(),
    };
    let run = sample_run("ses-1");
    let step = RunStep {
        step_id: "step-1".into(),
        run_id: run.run_id.clone(),
        session_id: "ses-1".into(),
        seq: 1,
        turn: 1,
        kind: "model_request".into(),
        status: "completed".into(),
        input_hash: "in".into(),
        output_hash: "out".into(),
        payload: serde_json::json!({}),
        created_at: now_rfc3339(),
        updated_at: now_rfc3339(),
    };
    let checkpoint = RunCheckpoint {
        checkpoint_id: "cp-1".into(),
        run_id: run.run_id.clone(),
        session_id: "ses-1".into(),
        seq: 1,
        turn: 1,
        message_cursor: 1,
        event_cursor: 1,
        budget: RunBudgetSnapshot::default(),
        worktree_head: "abc".into(),
        plan_revision: 0,
        created_at: now_rfc3339(),
    };
    let events = vec![
        event(
            1,
            "session.run.started",
            serde_json::json!({"run": run.clone()}),
        ),
        event(
            2,
            "session.run.step_intent",
            serde_json::json!({"step": step.clone()}),
        ),
        event(
            3,
            "session.run.checkpointed",
            serde_json::json!({"checkpoint": checkpoint.clone()}),
        ),
        event(
            4,
            "session.run.tool_completed",
            serde_json::json!({"tool": {"tool_name": "shell"}}),
        ),
    ];
    let (runs, steps, checkpoints) = projections_from_events(&events).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(steps.len(), 1);
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(steps[0].step_id, "step-1");
    assert_eq!(checkpoints[0].checkpoint_id, "cp-1");
}

#[tokio::test]
async fn journal_cursors_count_message_events() {
    let data = tempfile::TempDir::new().unwrap();
    let repo = tempfile::TempDir::new().unwrap();
    std::fs::write(repo.path().join("README.md"), "x").unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.email", "test@verlinpark.local"],
        vec!["config", "user.name", "VerlinPark Test"],
        vec!["add", "."],
        vec!["commit", "-q", "-m", "initial"],
    ] {
        assert!(
            std::process::Command::new("git")
                .arg("-C")
                .arg(repo.path())
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let store = Store::open(data.path()).unwrap();
    let engine = Engine::new(store);
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some("journal".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id.clone(), "goal".into(), None)
        .await
        .unwrap();
    engine
        .append_event(&session.id, "x.one", serde_json::json!({}))
        .await
        .unwrap();
    engine
        .append_message(&session.id, "user", "hello", serde_json::json!([]), None)
        .await
        .unwrap();
    let (event_cursor, message_cursor) = journal_cursors(&engine, &session.id).await.unwrap();
    assert_eq!(event_cursor, 3);
    assert_eq!(message_cursor, 1);
}

#[test]
fn tool_classification_is_explicit() {
    for tool in WRITE_TOOLS {
        assert!(is_write_tool(tool));
        assert!(!is_ambiguous_tool(tool));
    }
    for tool in AMBIGUOUS_TOOLS {
        assert!(is_ambiguous_tool(tool));
        assert!(!is_write_tool(tool));
    }
    assert!(is_resumable_status("failed"));
    assert!(is_resumable_status("interrupted"));
    assert!(!is_resumable_status("completed"));
    assert!(!is_resumable_status("resumed"));
    assert!(!is_resumable_status("deferred"));
}
