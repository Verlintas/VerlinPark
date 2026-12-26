use super::*;
use regex::Regex;
use tempfile::TempDir;
use vp_store::Store;

fn root() -> TempDir {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("home")).unwrap();
    dir
}

fn setup() -> (TempDir, TempDir, Store, String) {
    let worktree = root();
    let data = TempDir::new().unwrap();
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(worktree.path().to_str().unwrap(), None)
        .unwrap();
    let session = store.create_session(&project.id, "edges").unwrap();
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
    loop {
        let row = supervisor.get(session, id).unwrap();
        if is_terminal(&row.state) {
            return;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn env_and_command_hashes_are_deterministic_and_sensitive() {
    let (worktree, data, store, session) = setup();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let mut env = BTreeMap::new();
    env.insert("A".to_string(), "1".to_string());
    let first = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "true".to_string(),
                env: env.clone(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    let second = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "true".to_string(),
                env: env.clone(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(first.env_hash, second.env_hash);
    assert_eq!(first.command_hash, second.command_hash);
    let mut different_env = BTreeMap::new();
    different_env.insert("A".to_string(), "2".to_string());
    let third = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "true".to_string(),
                env: different_env,
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    assert_ne!(first.env_hash, third.env_hash);
    assert_ne!(first.command_hash, third.command_hash);
    let fourth = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "true".to_string(),
                name: Some("different name".to_string()),
                env,
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    // A display name does not change the immutable command identity.
    assert_eq!(first.env_hash, fourth.env_hash);
    assert_eq!(first.command_hash, fourth.command_hash);
    for row in [first, second, third, fourth] {
        wait_terminal(&supervisor, &session, &row.id).await;
    }
}

#[tokio::test]
async fn logs_page_by_offset_and_report_rotation() {
    let (worktree, data, store, session) = setup();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "printf '0123456789\\nabcdefghij\\n'".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    wait_terminal(&supervisor, &session, &row.id).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let first = supervisor
        .read_logs(&session, &row.id, Some(0), Some(4), Some(10), false)
        .unwrap();
    assert_eq!(first.content, "0123");
    assert_eq!(first.next_offset, 4);
    assert!(!first.eof);
    let second = supervisor
        .read_logs(
            &session,
            &row.id,
            Some(first.next_offset),
            Some(4),
            Some(10),
            false,
        )
        .unwrap();
    assert_eq!(second.content, "4567");
    assert_eq!(second.offset, 4);
    let tail = supervisor
        .read_logs(&session, &row.id, None, Some(6), Some(10), true)
        .unwrap();
    assert!(tail.eof);
    assert!(tail.content.ends_with('\n'));
    assert!(tail.total_bytes >= 22);
}

#[tokio::test]
async fn stop_kills_the_whole_process_group() {
    let (worktree, data, store, session) = setup();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "sleep 30 & echo child=$!; wait".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let child_pid = loop {
        let logs = supervisor
            .read_logs(&session, &row.id, None, None, None, true)
            .unwrap();
        if let Some(pid) = logs
            .content
            .lines()
            .find_map(|line| line.strip_prefix("child="))
            .and_then(|pid| pid.trim().parse::<i32>().ok())
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "child pid was not logged");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(process_alive(child_pid));
    let result = supervisor
        .stop(
            &session,
            &row.id,
            Some("KILL"),
            Some(2),
            "test group cleanup",
        )
        .await
        .unwrap();
    assert_eq!(result.process.state, "stopped");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!process_alive(child_pid), "child survived the group signal");
}

#[tokio::test]
async fn wait_reports_exit_and_timeout_without_guessing() {
    let (worktree, data, store, session) = setup();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let quick = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "printf 'never-ready\\n'; exit 7".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    let pattern = Regex::new("^ready").unwrap();
    let outcome = supervisor
        .wait(&session, &quick.id, 5, Some(&pattern))
        .await
        .unwrap();
    assert!(!outcome.matched);
    assert!(!outcome.timed_out);
    assert_eq!(outcome.process.state, "exited");
    assert_eq!(outcome.process.exit_code, Some(7));
    assert!(outcome.evidence.contains("never-ready"));

    let slow = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "sleep 10".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    let outcome = supervisor.wait(&session, &slow.id, 1, None).await.unwrap();
    assert!(outcome.timed_out);
    assert_eq!(outcome.process.state, "running");
    supervisor
        .stop(&session, &slow.id, Some("KILL"), Some(1), "cleanup")
        .await
        .unwrap();
}

#[tokio::test]
async fn exit_sets_finished_and_retention_deadline() {
    let (worktree, data, store, session) = setup();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "exit 3".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    wait_terminal(&supervisor, &session, &row.id).await;
    let row = supervisor.get(&session, &row.id).unwrap();
    assert_eq!(row.state, "exited");
    assert_eq!(row.exit_code, Some(3));
    assert!(row.finished_at.is_some());
    assert!(row.retention_deadline.is_some());
    let status = supervisor.status().unwrap();
    assert!(status.exited >= 1);
    assert!(status.output_bytes < 4_096);
}

#[tokio::test]
async fn rejects_context_session_mismatch_and_imported_sessions() {
    let (worktree, data, store, session) = setup();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let mut context = context(worktree.path(), data.path(), &store, &session);
    context.session_id = Some("another-session".to_string());
    let error = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "true".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("different session"));
    context.session_id = Some(session.clone());

    store.update_session_status(&session, "imported").unwrap();
    let error = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "true".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("imported"));
}
