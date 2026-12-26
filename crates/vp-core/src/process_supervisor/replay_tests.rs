use super::*;
use tempfile::TempDir;
use vp_store::Store;

#[tokio::test]
async fn engine_replay_and_rebuild_include_supervised_processes() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir_all(root.path().join("home")).unwrap();
    let data = TempDir::new().unwrap();
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(root.path().to_str().unwrap(), Some("replay"))
        .unwrap();
    let session = store.create_session(&project.id, "process replay").unwrap();
    store
        .append_event(
            &session.id,
            "session.created",
            serde_json::json!({"goal": "process replay"}),
        )
        .unwrap();
    let engine = crate::Engine::new(store.clone());
    let supervisor = Arc::clone(engine.process_supervisor());
    let context = ToolContext {
        root: root.path().to_path_buf(),
        project_root: root.path().to_path_buf(),
        sandbox_root: data.path().join("sandbox").join(&session.id),
        secret_roots: Vec::new(),
        network_allowed: true,
        home: root.path().join("home"),
        restrict_home: false,
        read_jail: false,
        git_branch: None,
        remote: None,
        session_id: Some(session.id.clone()),
        agent_id: None,
        task_id: None,
        process_supervisor: Some(Arc::clone(&supervisor)),
        test_cache: None,
    };
    let row = supervisor
        .start(
            &session.id,
            &context,
            &StartSpec {
                command: "printf 'replay-evidence\\n'".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let current = supervisor.get(&session.id, &row.id).unwrap();
        if matches!(current.state.as_str(), "exited" | "stopped" | "lost") {
            break;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let report = engine.replay_session(&session.id).await.unwrap();
    assert!(report.processes_match, "mismatches={:?}", report.mismatches);
    assert!(report.consistent, "mismatches={:?}", report.mismatches);
    let rebuilt = engine.rebuild_session(&session.id).await.unwrap();
    assert!(
        rebuilt.processes_match,
        "mismatches={:?}",
        rebuilt.mismatches
    );
    let rows = store
        .list_supervised_processes(&session.id, true, 10)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, row.id);
    assert_eq!(rows[0].state, "exited");
}
