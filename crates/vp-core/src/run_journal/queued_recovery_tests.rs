use super::*;
use crate::Engine;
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

#[tokio::test]
async fn a_crash_while_a_resume_is_queued_does_not_start_a_plain_prompt() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some("queued".to_string()),
        )
        .await
        .unwrap();
    let mut session = engine
        .create_session(project.id, "queued resume".into(), None)
        .await
        .unwrap();
    session.status = "idle".into();
    engine
        .update_session_status(&session.id, "idle")
        .await
        .unwrap();
    let worktree = PathBuf::from(session.worktree.as_deref().unwrap());
    let journal = crate::run_journal::RunJournal::begin(
        &engine,
        &session,
        &session.project_id,
        "leader",
        "Leader",
        "leader",
        None,
        None,
        "queued resume",
        "test",
        "test-model",
        &worktree,
        RunBudgetSnapshot::default(),
        true,
    )
    .await
    .unwrap();
    journal
        .finish_interrupted(&engine, "interrupted", "first crash")
        .await
        .unwrap();
    let old = crate::run_journal::session_runs(&engine, &session.id, 10)
        .await
        .unwrap()
        .remove(0);
    let resumed = crate::run_journal::begin_resumed_run(
        &engine,
        &session,
        &old,
        "test",
        "test-model",
        &worktree,
        RunBudgetSnapshot::default(),
    )
    .await
    .unwrap();
    let new_run_id = resumed.id().to_string();
    drop(resumed);
    engine
        .update_session_status(&session.id, "queued")
        .await
        .unwrap();
    engine
        .append_event(
            &session.id,
            "agent.queued",
            serde_json::json!({
                "prompt": "[Durable run journal] resume",
                "resumed_run_id": new_run_id,
                "resumed_from_run_id": old.run_id,
                "attempt": 2,
            }),
        )
        .await
        .unwrap();
    let recovered = engine.recover_interrupted_sessions().await.unwrap();
    assert_eq!(recovered, 1);
    let fresh = engine
        .list_sessions(Some(session.project_id.clone()))
        .await
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.id == session.id)
        .unwrap();
    assert_eq!(fresh.status, "failed");
    let runs = crate::run_journal::session_runs(&engine, &session.id, 10)
        .await
        .unwrap();
    let new = runs.iter().find(|run| run.run_id == new_run_id).unwrap();
    assert_eq!(new.status, "interrupted");
    assert!(
        engine.store().queued_session_prompts().unwrap().is_empty(),
        "a queued journal note must not be replayed as a plain prompt"
    );
}
