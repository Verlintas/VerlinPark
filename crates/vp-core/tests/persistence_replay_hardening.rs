//! Regression coverage for the 2026-12-16 persistence/replay audit (ST-1,
//! ST-2, ST-3, ST-4, ST-6, ST-7, ST-8, MG-14). All tests use the real
//! Engine/Store surface and never call a provider.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use tempfile::TempDir;
use vp_core::Engine;
use vp_core::rebuild::rebuild_database;
use vp_protocol::types::{
    AgentMemoryParams, AgentMemoryReplayParams, CreateAgentMemoryParams, EraseAgentMemoryParams,
    Event, Project, SourceCreateNoteParams,
};
use vp_store::Store;

fn init_repo(path: &Path) {
    std::fs::write(path.join("README.md"), "hardening test\n").unwrap();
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

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

async fn setup(name: &str) -> (TempDir, TempDir, Engine, Project) {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let store = Store::open(data.path()).unwrap();
    let engine = Engine::new(store);
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some(name.to_string()),
        )
        .await
        .unwrap();
    (data, repo, engine, project)
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

#[tokio::test]
async fn repair_and_rebuild_preserve_agent_identity_and_workspace_bindings() {
    let (_data, _repo, engine, project) = setup("bindings").await;
    let session = engine
        .create_session(project.id.clone(), "binding preservation".into(), None)
        .await
        .unwrap();
    let store = engine.store().clone();
    let (agent, _) = store
        .create_agent_with_snapshot(
            &session.id,
            "worker",
            "Worker",
            Some("Implementation"),
            None,
            "test-model",
        )
        .unwrap();
    store
        .set_agent_identity_with_snapshot(&agent.id, Some("identity-bind-1"))
        .unwrap()
        .unwrap();
    store
        .set_agent_workspace_binding_with_snapshot(
            &agent.id,
            Some("workspace-bind-1"),
            Some("parent-workspace-bind-1"),
        )
        .unwrap()
        .unwrap();

    // Force projection drift without changing the event stream, then repair.
    store.update_agent_status(&agent.id, "failed").unwrap();
    let drift = engine.replay_session(&session.id).await.unwrap();
    assert!(!drift.agents_matches, "{:?}", drift.mismatches);

    let repaired = engine.repair_session(&session.id).await.unwrap();
    assert!(repaired.consistent, "{:?}", repaired.mismatches);
    let agents = store.list_agents(&session.id).unwrap();
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].identity_id.as_deref(), Some("identity-bind-1"));
    assert_eq!(agents[0].workspace_id.as_deref(), Some("workspace-bind-1"));
    assert_eq!(
        agents[0].parent_workspace_id.as_deref(),
        Some("parent-workspace-bind-1")
    );
    assert_eq!(agents[0].status, "running");

    let rebuilt = engine.rebuild_session(&session.id).await.unwrap();
    assert!(rebuilt.consistent, "{:?}", rebuilt.mismatches);
    let agents = store.list_agents(&session.id).unwrap();
    assert_eq!(agents[0].identity_id.as_deref(), Some("identity-bind-1"));
    assert_eq!(agents[0].workspace_id.as_deref(), Some("workspace-bind-1"));
    assert_eq!(
        agents[0].parent_workspace_id.as_deref(),
        Some("parent-workspace-bind-1")
    );
}

#[tokio::test]
async fn erased_memory_is_removed_from_manifest_and_cannot_be_rebuilt_from_a_stale_snapshot() {
    let (data, _repo, engine, project) = setup("erase manifest").await;
    let session = engine
        .create_session(project.id.clone(), "erase manifest".into(), None)
        .await
        .unwrap();
    let secret = "Secret launch coordinates: 47.6062N 122.3321W.";
    let memory = engine
        .remember_agent_memory(CreateAgentMemoryParams {
            project_id: project.id.clone(),
            scope: "project".to_string(),
            content: secret.to_string(),
            source: Some("operator".to_string()),
            ..Default::default()
        })
        .await
        .unwrap()
        .memory;
    // Record twice so both projects.jsonl and projects.jsonl.prev contain the
    // secret before erasure.
    engine.record_project_manifest().await.unwrap();
    engine.record_project_manifest().await.unwrap();
    let manifest_path = data.path().join("projects.jsonl");
    let prev_path = data.path().join("projects.jsonl.prev");
    let stale_manifest = std::fs::read_to_string(&manifest_path).unwrap();
    assert!(stale_manifest.contains(secret));
    assert!(
        std::fs::read_to_string(&prev_path)
            .unwrap()
            .contains(secret)
    );

    let erased = engine
        .erase_agent_memory(EraseAgentMemoryParams {
            memory_id: memory.id.clone(),
            project_id: Some(project.id.clone()),
            reason: Some("privacy request".to_string()),
            approved: true,
        })
        .await
        .unwrap();
    assert!(erased.erased);

    let manifest = std::fs::read_to_string(&manifest_path).unwrap();
    assert!(
        !manifest.contains(secret),
        "erased content leaked into projects.jsonl: {manifest}"
    );
    if prev_path.exists() {
        let previous = std::fs::read_to_string(&prev_path).unwrap();
        assert!(
            !previous.contains(secret),
            "erased content leaked into projects.jsonl.prev: {previous}"
        );
    }
    let ledger_path = data.path().join("memory-erasures.jsonl");
    let ledger = std::fs::read_to_string(&ledger_path).unwrap();
    assert!(!ledger.contains(secret));
    assert!(ledger.contains(&memory.id));
    assert!(ledger.contains(&memory.content_hash));

    // Simulate an old/stale manifest (for example a restored backup) that
    // predates the erasure. The content-free erasure ledger must prevent
    // db-rebuild from resurrecting the row/content.
    std::fs::write(&manifest_path, &stale_manifest).unwrap();
    std::fs::write(&prev_path, &stale_manifest).unwrap();
    drop(engine);
    let report = rebuild_database(data.path(), false).await.unwrap();
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);

    let manifest_after = std::fs::read_to_string(&manifest_path).unwrap();
    assert!(!manifest_after.contains(secret));
    if prev_path.exists() {
        assert!(
            !std::fs::read_to_string(&prev_path)
                .unwrap()
                .contains(secret)
        );
    }
    let database_bytes = std::fs::read(data.path().join("verlinpark.db")).unwrap();
    assert!(
        !find_bytes(&database_bytes, secret.as_bytes()),
        "erased content leaked into the rebuilt database"
    );

    let reopened = Engine::new(Store::open(data.path()).unwrap());
    let memories = reopened
        .store()
        .list_agent_memories_for_replay(&project.id)
        .unwrap();
    assert!(
        memories.is_empty(),
        "erased memory resurrected: {memories:?}"
    );
    assert!(
        reopened
            .get_agent_memory(AgentMemoryParams {
                memory_id: memory.id.clone(),
                project_id: None,
                identity_id: None,
            })
            .await
            .is_err()
    );
    let replay = reopened
        .replay_agent_memories(AgentMemoryReplayParams {
            project_id: project.id.clone(),
            repair: false,
        })
        .await
        .unwrap();
    assert!(replay.consistent, "{replay:?}");
    assert_eq!(replay.memories, 0);
    // The session itself still rebuilt cleanly.
    assert!(reopened.store().get_session(&session.id).unwrap().is_some());
}

#[tokio::test]
async fn pruned_gui_actions_restore_log_and_rebuild_without_contiguity_failure() {
    let (data, _repo, engine, project) = setup("gui prune").await;
    let session = engine
        .create_session(project.id.clone(), "gui prune".into(), None)
        .await
        .unwrap();
    let store = engine.store().clone();
    let mut events = store.list_all_events(&session.id).unwrap();
    let next_seq = events.last().map(|event| event.seq).unwrap_or(0) + 1;
    events.push(Event {
        session_id: session.id.clone(),
        seq: next_seq,
        kind: "gui.action".into(),
        payload: serde_json::json!({"action": "old-gui", "surface": "computer"}),
        created_at: "2025-12-01T00:00:00Z".into(),
    });
    events.push(Event {
        session_id: session.id.clone(),
        seq: next_seq + 1,
        kind: "message.created".into(),
        payload: serde_json::json!({
            "id": "m-keep",
            "session_id": session.id,
            "role": "user",
            "content": "keep",
            "tool_calls": [],
            "tool_call_id": null,
            "created_at": "2026-12-01T00:00:00Z"
        }),
        created_at: "2026-12-01T00:00:00Z".into(),
    });
    store.replace_events(&session.id, &events).unwrap();
    let mirror_path = data
        .path()
        .join("sessions")
        .join(&session.id)
        .join("events.jsonl");
    let mirror = events
        .iter()
        .map(|event| serde_json::to_string(event).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&mirror_path, mirror).unwrap();

    let pruned = store
        .prune_gui_action_events(&project.id, "2026-01-01T00:00:00Z", 30, 10, false)
        .unwrap();
    assert_eq!(pruned.pruned, 1);
    let remaining = store.list_all_events(&session.id).unwrap();
    assert!(
        remaining
            .iter()
            .any(|event| event.kind == "gui.timeline_pruned")
    );
    assert!(!remaining.iter().any(|event| {
        event.kind == "gui.action" && event.payload["action"] == serde_json::json!("old-gui")
    }));
    let status = engine.session_log_status(&session.id).await.unwrap();
    assert!(status.matches, "{status:?}");

    // Simulate database loss and restore from the gapped mirror.
    store.replace_events(&session.id, &[]).unwrap();
    let restored = engine.restore_session_log(&session.id).await.unwrap();
    assert!(restored.matches, "{restored:?}");
    assert!(restored.database_events > 0);
    let restored_events = store.list_all_events(&session.id).unwrap();
    assert!(
        restored_events
            .iter()
            .any(|event| event.kind == "gui.timeline_pruned")
    );
    assert!(!restored_events.iter().any(|event| {
        event.kind == "gui.action" && event.payload["action"] == serde_json::json!("old-gui")
    }));

    engine.record_project_manifest().await.unwrap();
    drop(engine);
    let report = rebuild_database(data.path(), false).await.unwrap();
    assert_eq!(report.sessions, 1);
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    let reopened = Store::open(data.path()).unwrap();
    assert!(reopened.get_session(&session.id).unwrap().is_some());
    let events = reopened.list_all_events(&session.id).unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.kind == "gui.timeline_pruned")
    );
    assert!(!events.iter().any(|event| {
        event.kind == "gui.action" && event.payload["action"] == serde_json::json!("old-gui")
    }));
}

#[tokio::test]
async fn gui_prune_skips_an_unreadable_mirror_without_deleting_database_rows() {
    let (data, _repo, engine, project) = setup("gui unreadable").await;
    let session = engine
        .create_session(project.id.clone(), "gui unreadable".into(), None)
        .await
        .unwrap();
    let store = engine.store().clone();
    let event = Event {
        session_id: session.id.clone(),
        seq: 1,
        kind: "gui.action".into(),
        payload: serde_json::json!({"action": "old"}),
        created_at: "2025-12-01T00:00:00Z".into(),
    };
    store
        .replace_events(&session.id, std::slice::from_ref(&event))
        .unwrap();
    let mirror_path = data
        .path()
        .join("sessions")
        .join(&session.id)
        .join("events.jsonl");
    std::fs::write(&mirror_path, [0xff, 0xfe, 0xfd]).unwrap();
    let outcome = store
        .prune_gui_action_events(&project.id, "2026-01-01T00:00:00Z", 30, 10, false)
        .unwrap();
    assert_eq!(outcome.pruned, 0);
    assert_eq!(outcome.skipped_sessions, 1);
    assert_eq!(outcome.skipped_events, 1);
    let rows = store.list_all_events(&session.id).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, "gui.action");
}

#[tokio::test]
async fn corrupt_event_payload_fails_replay_and_repair_closed() {
    let (data, _repo, engine, project) = setup("corrupt payload").await;
    let session = engine
        .create_session(project.id.clone(), "corrupt payload".into(), None)
        .await
        .unwrap();
    engine
        .append_event(
            &session.id,
            "message.created",
            serde_json::json!({"ok": true}),
        )
        .await
        .unwrap();
    let conn = rusqlite::Connection::open(data.path().join("verlinpark.db")).unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    conn.execute(
        "UPDATE events SET payload = '{broken' WHERE session_id = ?1 AND seq = 2",
        rusqlite::params![session.id],
    )
    .unwrap();
    drop(conn);

    let err = engine.replay_session(&session.id).await.unwrap_err();
    let text = format!("{err:#}");
    assert!(text.contains("malformed event payload"), "{text}");
    assert!(text.contains(&session.id), "{text}");
    let err = engine.repair_session(&session.id).await.unwrap_err();
    assert!(
        format!("{err:#}").contains("malformed event payload"),
        "{err:#}"
    );
    let err = engine.rebuild_session(&session.id).await.unwrap_err();
    assert!(
        format!("{err:#}").contains("malformed event payload"),
        "{err:#}"
    );
    let err = engine.store().list_all_events(&session.id).unwrap_err();
    assert!(
        format!("{err:#}").contains("malformed event payload"),
        "{err:#}"
    );
    let err = engine.store().list_events(&session.id, 0, 10).unwrap_err();
    assert!(
        format!("{err:#}").contains("malformed event payload"),
        "{err:#}"
    );
}

#[tokio::test]
async fn artifact_versions_and_request_keys_survive_repair_and_rebuild() {
    let (_data, _repo, engine, project) = setup("artifact history").await;
    let session = engine
        .create_session(project.id.clone(), "artifact history".into(), None)
        .await
        .unwrap();
    let store = engine.store().clone();
    let artifact = engine
        .publish_artifact_keyed(
            &session.id,
            "agent-1",
            "Leader",
            None,
            "Report",
            "note",
            "text/plain",
            "version one",
            "req-1",
        )
        .await
        .unwrap();
    engine
        .publish_artifact_version(
            &artifact.id,
            Some(1),
            "Report",
            "note",
            "text/plain",
            "version two",
        )
        .await
        .unwrap();
    engine
        .publish_artifact_version(
            &artifact.id,
            Some(2),
            "Report",
            "note",
            "text/plain",
            "version three",
        )
        .await
        .unwrap();
    assert_eq!(store.list_artifact_versions(&artifact.id).unwrap().len(), 3);

    // Force projection drift to exercise repair.
    let (agent, _) = store
        .create_agent_with_snapshot(&session.id, "worker", "Worker", None, None, "model")
        .unwrap();
    store.update_agent_status(&agent.id, "failed").unwrap();

    let repaired = engine.repair_session(&session.id).await.unwrap();
    assert!(repaired.consistent, "{:?}", repaired.mismatches);
    let versions = store.list_artifact_versions(&artifact.id).unwrap();
    assert_eq!(versions.len(), 3, "repair dropped artifact versions");
    assert!(
        store
            .get_artifact_by_request_key(&session.id, "req-1")
            .unwrap()
            .is_some()
    );

    let rebuilt = engine.rebuild_session(&session.id).await.unwrap();
    assert!(rebuilt.consistent, "{:?}", rebuilt.mismatches);
    assert_eq!(
        store.list_artifact_versions(&artifact.id).unwrap().len(),
        3,
        "rebuild dropped artifact versions"
    );
    assert!(
        store
            .get_artifact_by_request_key(&session.id, "req-1")
            .unwrap()
            .is_some()
    );
    let current = store.get_artifact(&artifact.id).unwrap().unwrap();
    assert_eq!(current.version, 3);
    assert_eq!(current.content, "version three");
}

#[tokio::test]
async fn repair_preserves_the_recorded_pre_merge_commit() {
    let (_data, _repo, engine, project) = setup("pre merge").await;
    let session = engine
        .create_session(project.id.clone(), "pre merge".into(), None)
        .await
        .unwrap();
    let store = engine.store().clone();
    let (entry, _) = store
        .enqueue_merge_with_event(
            &session.id,
            "agent-1",
            "Worker",
            None,
            "branch",
            "abc123",
            "base123",
            None,
        )
        .unwrap();
    let merging = store
        .begin_merge_queue_entry(&entry.id, "premerge-commit")
        .unwrap()
        .unwrap();
    assert_eq!(merging.pre_merge_commit.as_deref(), Some("premerge-commit"));

    let repaired = engine.repair_session(&session.id).await.unwrap();
    assert!(repaired.consistent, "{:?}", repaired.mismatches);
    let queue = store.list_merge_queue(&session.id).unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(
        queue[0].pre_merge_commit.as_deref(),
        Some("premerge-commit"),
        "repair wiped the merge rollback target"
    );

    engine.rebuild_session(&session.id).await.unwrap();
    let queue = store.list_merge_queue(&session.id).unwrap();
    assert_eq!(
        queue[0].pre_merge_commit.as_deref(),
        Some("premerge-commit"),
        "rebuild wiped the merge rollback target"
    );
}

#[tokio::test]
async fn remove_project_refuses_project_scoped_knowledge() {
    let (_data, _repo, engine, project) = setup("remove guard").await;
    engine
        .add_source_note(SourceCreateNoteParams {
            project_id: project.id.clone(),
            collection: Some("notes".into()),
            title: "Keep me".into(),
            content: "Project knowledge must not be cascade-deleted.".into(),
            labels: Vec::new(),
        })
        .await
        .unwrap();
    let error = engine
        .remove_project(project.id.clone())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("sources="), "unexpected error: {error}");
    assert_eq!(engine.list_projects().await.unwrap().len(), 1);
    assert_eq!(
        engine
            .store()
            .list_sources(&project.id, None, None, None)
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn recovery_leaves_a_worktree_untouched_when_head_is_not_the_recorded_merge() {
    let (data, repo, engine, project) = setup("mg14 negative").await;
    let session = engine
        .create_session(project.id.clone(), "mg14 negative".into(), None)
        .await
        .unwrap();
    let worktree = Path::new(session.worktree.as_deref().unwrap()).to_path_buf();
    let pre_merge = git(&worktree, &["rev-parse", "HEAD"]);

    // A real worker commit exists in the object database.
    std::fs::write(repo.path().join("worker.txt"), "worker change\n").unwrap();
    git(repo.path(), &["add", "worker.txt"]);
    git(repo.path(), &["commit", "-q", "-m", "worker commit"]);
    let worker_commit = git(repo.path(), &["rev-parse", "HEAD"]);

    let store = engine.store().clone();
    let (entry, _) = store
        .enqueue_merge_with_event(
            &session.id,
            "agent-1",
            "Worker",
            None,
            "branch",
            &worker_commit,
            &pre_merge,
            None,
        )
        .unwrap();
    store
        .begin_merge_queue_entry(&entry.id, &pre_merge)
        .unwrap()
        .unwrap();
    store.interrupt_merge_queue().unwrap();

    // Simulate an operator/user commit made while the daemon was down. Reset
    // recovery must not discard it.
    std::fs::write(worktree.join("user-change.txt"), "after crash\n").unwrap();
    git(&worktree, &["add", "user-change.txt"]);
    git(
        &worktree,
        &["commit", "-q", "-m", "user commit after crash"],
    );
    let unexpected_head = git(&worktree, &["rev-parse", "HEAD"]);
    assert_ne!(unexpected_head, pre_merge);

    let restarted = Engine::new(Store::open(data.path()).unwrap());
    restarted.recover_interrupted_sessions().await.unwrap();
    assert_eq!(git(&worktree, &["rev-parse", "HEAD"]), unexpected_head);
    let events = restarted
        .list_events(session.id.clone(), 0, 500)
        .await
        .unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.kind == "merge_queue.recovery_skipped"),
        "recovery skip must be recorded: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.kind == "merge_queue.recovered")
    );
}

#[tokio::test]
async fn rebuild_quarantines_a_malformed_mirror_session_without_aborting_others() {
    let (data, _repo, engine, project) = setup("rebuild malformed").await;
    let good = engine
        .create_session(project.id.clone(), "good session".into(), None)
        .await
        .unwrap();
    let bad = engine
        .create_session(project.id.clone(), "bad session".into(), None)
        .await
        .unwrap();
    engine.record_project_manifest().await.unwrap();
    let bad_mirror = data
        .path()
        .join("sessions")
        .join(&bad.id)
        .join("events.jsonl");
    let mut content = std::fs::read_to_string(&bad_mirror).unwrap();
    content.push_str("{truncated-json-line\n");
    std::fs::write(&bad_mirror, content).unwrap();
    drop(engine);

    let report = rebuild_database(data.path(), false).await.unwrap();
    assert_eq!(report.sessions, 1, "{:?}", report.skipped);
    assert!(
        report.skipped.iter().any(|entry| {
            entry.contains(&bad.id)
                && entry.contains("parsing event mirror")
                && entry.contains("line")
        }),
        "malformed mirror must be reported with session/line: {:?}",
        report.skipped
    );
    let store = Store::open(data.path()).unwrap();
    assert!(store.get_session(&good.id).unwrap().is_some());
    assert!(
        store.get_session(&bad.id).unwrap().is_none(),
        "quarantined session must not leave a ghost draft row"
    );
}

#[tokio::test]
async fn mirror_append_failure_writes_a_marker_surfaced_by_doctor() {
    let (data, _repo, engine, project) = setup("mirror marker").await;
    let session = engine
        .create_session(project.id.clone(), "mirror marker".into(), None)
        .await
        .unwrap();
    let mirror_path = data
        .path()
        .join("sessions")
        .join(&session.id)
        .join("events.jsonl");
    if mirror_path.is_file() {
        std::fs::remove_file(&mirror_path).unwrap();
    }
    std::fs::create_dir(&mirror_path).unwrap();
    engine
        .append_event(
            &session.id,
            "message.created",
            serde_json::json!({"ok": true}),
        )
        .await
        .unwrap();
    let marker = data
        .path()
        .join("sessions")
        .join(&session.id)
        .join("events.jsonl.error");
    assert!(marker.is_file(), "mirror failure marker missing");
    assert!(
        std::fs::read_to_string(&marker)
            .unwrap()
            .contains("\"seq\"")
    );
    let checks = engine.doctor_checks().await.unwrap();
    let mirrors = checks
        .iter()
        .find(|check| check.name == "event mirrors")
        .unwrap();
    assert_eq!(mirrors.status, "warn");
    assert!(
        mirrors.detail.contains("mirror append failure marker"),
        "{}",
        mirrors.detail
    );
}

#[tokio::test]
async fn recovery_resets_only_the_recorded_merge_commit() {
    let (data, repo, engine, project) = setup("mg14 positive").await;
    let session = engine
        .create_session(project.id.clone(), "mg14 positive".into(), None)
        .await
        .unwrap();
    let worktree = Path::new(session.worktree.as_deref().unwrap()).to_path_buf();
    let pre_merge = git(&worktree, &["rev-parse", "HEAD"]);
    std::fs::write(repo.path().join("worker.txt"), "worker change\n").unwrap();
    git(repo.path(), &["add", "worker.txt"]);
    git(repo.path(), &["commit", "-q", "-m", "worker commit"]);
    let worker_commit = git(repo.path(), &["rev-parse", "HEAD"]);

    let store = engine.store().clone();
    let (entry, _) = store
        .enqueue_merge_with_event(
            &session.id,
            "agent-1",
            "Worker",
            None,
            "branch",
            &worker_commit,
            &pre_merge,
            None,
        )
        .unwrap();
    store
        .begin_merge_queue_entry(&entry.id, &pre_merge)
        .unwrap()
        .unwrap();
    store.interrupt_merge_queue().unwrap();

    git(
        &worktree,
        &["merge", "--no-ff", &worker_commit, "-m", "integrate"],
    );
    let merged_head = git(&worktree, &["rev-parse", "HEAD"]);
    assert_ne!(merged_head, pre_merge);

    let restarted = Engine::new(Store::open(data.path()).unwrap());
    restarted.recover_interrupted_sessions().await.unwrap();
    assert_eq!(git(&worktree, &["rev-parse", "HEAD"]), pre_merge);
    let events = restarted
        .list_events(session.id.clone(), 0, 500)
        .await
        .unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.kind == "merge_queue.recovered")
    );
}
