use super::*;
use tempfile::TempDir;
use vp_protocol::types::Event;
use vp_store::Store;

fn setup() -> (TempDir, TempDir, Store, String) {
    let worktree = TempDir::new().unwrap();
    std::fs::create_dir_all(worktree.path().join("home")).unwrap();
    let data = TempDir::new().unwrap();
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(worktree.path().to_str().unwrap(), None)
        .unwrap();
    let session = store.create_session(&project.id, "lifecycle").unwrap();
    (worktree, data, store, session.id)
}

fn context(worktree: &Path, data: &Path, store: &Store, session: &str) -> ToolContext {
    ToolContext {
        root: worktree.to_path_buf(),
        project_root: worktree.to_path_buf(),
        sandbox_root: data.join("sandbox").join(session),
        secret_roots: Vec::new(),
        network_allowed: true,
        home: worktree.join("home"),
        restrict_home: false,
        read_jail: false,
        git_branch: None,
        remote: None,
        session_id: Some(session.to_string()),
        agent_id: None,
        task_id: None,
        process_supervisor: Some(Arc::new(ProcessSupervisor::new(store.clone()))),
        test_cache: None,
    }
}

async fn wait_terminal(supervisor: &ProcessSupervisor, session: &str, id: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !is_terminal(&supervisor.get(session, id).unwrap().state) {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn lifecycle_events_are_ordered_and_pruning_removes_replay_rows() {
    let (worktree, data, store, session) = setup();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "printf 'done\\n'".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    wait_terminal(&supervisor, &session, &row.id).await;
    let events = store.list_all_events(&session).unwrap();
    let kinds = events
        .iter()
        .filter(|event| event.kind.starts_with("process."))
        .map(|event| event.kind.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![
            PROCESS_STARTING_EVENT,
            PROCESS_STARTED_EVENT,
            PROCESS_EXITED_EVENT
        ]
    );
    let replay = processes_from_events(&events).unwrap();
    assert_eq!(replay.len(), 1);
    assert_eq!(replay[0].state, "exited");
    let pruned = store
        .prune_supervised_process_with_event(&session, &row.id, "test")
        .unwrap()
        .unwrap();
    assert_eq!(pruned.kind, PROCESS_PRUNED_EVENT);
    let events = store.list_all_events(&session).unwrap();
    assert!(processes_from_events(&events).unwrap().is_empty());
}

#[tokio::test]
async fn retention_prune_removes_the_output_directory() {
    let (worktree, data, store, session) = setup();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "printf 'retained\\n'".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    wait_terminal(&supervisor, &session, &row.id).await;
    let output = PathBuf::from(&row.output_path);
    let directory = output.parent().unwrap().to_path_buf();
    assert!(output.is_file());
    let mut expired = supervisor.get(&session, &row.id).unwrap();
    expired.retention_deadline = Some("2000-01-01T00:00:00Z".to_string());
    store
        .update_supervised_process_with_event(&expired, PROCESS_EXITED_EVENT)
        .unwrap();
    let report = supervisor.sweep(false).await.unwrap();
    assert_eq!(report.pruned, 1);
    assert!(!directory.exists(), "output directory survived prune");
    assert!(supervisor.get(&session, &row.id).is_err());
}

#[tokio::test]
async fn malformed_lifecycle_payloads_fail_closed() {
    let event = Event {
        session_id: "ses".to_string(),
        seq: 1,
        kind: PROCESS_STARTED_EVENT.to_string(),
        payload: serde_json::json!({"not": "a process"}),
        created_at: vp_protocol::now_rfc3339(),
    };
    assert!(processes_from_events(&[event]).is_none());
    let pruned = Event {
        session_id: "ses".to_string(),
        seq: 2,
        kind: PROCESS_PRUNED_EVENT.to_string(),
        payload: serde_json::json!({"reason": "missing id"}),
        created_at: vp_protocol::now_rfc3339(),
    };
    assert!(processes_from_events(&[pruned]).is_none());
}

#[tokio::test]
async fn list_is_session_scoped_and_status_tracks_counts() {
    let (worktree, data, store, session) = setup();
    let project_id = store.get_session(&session).unwrap().unwrap().project_id;
    let other = store.create_session(&project_id, "other").unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "printf 'scoped\\n'; sleep 10".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(supervisor.list(&session, true, 10).unwrap().len(), 1);
    assert!(supervisor.list(&other.id, true, 10).unwrap().is_empty());
    let status = supervisor.status().unwrap();
    assert_eq!(status.running, 1);
    assert_eq!(status.instance, supervisor.instance());
    supervisor
        .stop(&session, &row.id, Some("KILL"), Some(1), "cleanup")
        .await
        .unwrap();
    let status = supervisor.status().unwrap();
    assert_eq!(status.running, 0);
    assert_eq!(status.stopped, 1);
}

#[tokio::test]
async fn log_page_caps_are_clamped() {
    let (worktree, data, store, session) = setup();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "printf 'abc\\n'".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    wait_terminal(&supervisor, &session, &row.id).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let page = supervisor
        .read_logs(
            &session,
            &row.id,
            Some(0),
            Some(u32::MAX),
            Some(u32::MAX),
            false,
        )
        .unwrap();
    assert!(page.content.len() <= MAX_LOG_PAGE_BYTES);
    assert!(page.content.lines().count() <= MAX_LOG_PAGE_LINES);
}

#[tokio::test]
async fn a_single_huge_line_is_rotated_without_losing_all_output() {
    let (worktree, data, store, session) = setup();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "head -c 20000 /dev/zero | tr '\\0' x".to_string(),
                max_output_bytes: 4_096,
                max_output_lines: 100,
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    wait_terminal(&supervisor, &session, &row.id).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let row = supervisor.get(&session, &row.id).unwrap();
    assert!(row.output_rotations >= 1);
    assert!(row.output_bytes <= 8_192, "bytes={}", row.output_bytes);
    let page = supervisor
        .read_logs(&session, &row.id, None, None, None, true)
        .unwrap();
    assert!(!page.content.is_empty());
    assert!(page.content.chars().all(|ch| ch == 'x' || ch == '\n'));
}

#[tokio::test]
async fn invalid_commands_and_large_env_values_are_rejected() {
    let (worktree, data, store, session) = setup();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let error = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "echo \0".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("NUL"));
    let mut env = BTreeMap::new();
    env.insert("LARGE".to_string(), "x".repeat(4_097));
    let error = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "true".to_string(),
                env,
                ..StartSpec::default()
            },
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("too large"));
}
