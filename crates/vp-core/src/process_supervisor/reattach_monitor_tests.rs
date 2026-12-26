use super::*;
use tempfile::TempDir;
use vp_store::Store;

fn setup() -> (TempDir, TempDir, Store, String) {
    let worktree = TempDir::new().unwrap();
    std::fs::create_dir_all(worktree.path().join("home")).unwrap();
    let data = TempDir::new().unwrap();
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(worktree.path().to_str().unwrap(), None)
        .unwrap();
    let session = store.create_session(&project.id, "monitor").unwrap();
    (worktree, data, store, session.id)
}

fn fake_row(
    session: &str,
    root: &Path,
    id: &str,
    pid: i64,
    start: Option<String>,
    nonce: &str,
) -> SupervisedProcess {
    SupervisedProcess {
        id: id.to_string(),
        session_id: session.to_string(),
        name: "reattached".to_string(),
        command: "sleep 10".to_string(),
        argv: vec!["/bin/sh".into(), "-c".into(), "sleep 10".into()],
        cwd: root.to_string_lossy().to_string(),
        worktree: root.to_string_lossy().to_string(),
        env_hash: "env".to_string(),
        command_hash: "hash".to_string(),
        state: "running".to_string(),
        pid: Some(pid),
        pgid: Some(pid),
        nonce: nonce.to_string(),
        started_at: vp_protocol::now_rfc3339(),
        process_started_at: start,
        heartbeat_at: vp_protocol::now_rfc3339(),
        finished_at: None,
        exit_code: None,
        signal: None,
        output_path: String::new(),
        output_bytes: 0,
        output_lines: 0,
        total_output_bytes: 0,
        output_rotations: 0,
        max_output_bytes: 1_048_576,
        max_output_lines: 20_000,
        owner_instance: "old:1".to_string(),
        retention_deadline: None,
        idle_ttl_secs: 3_600,
        last_access_at: vp_protocol::now_rfc3339(),
        restart_attempts: 0,
        restart_blocked_reason: None,
        detail: None,
    }
}

async fn wait_state(supervisor: &ProcessSupervisor, session: &str, id: &str, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let row = supervisor.get(session, id).unwrap();
        if row.state == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "expected {expected}, saw {}",
            row.state
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn unknown_row_resolves_to_lost_when_the_pid_disappears() {
    let (worktree, _data, store, session) = setup();
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "sleep 10"])
        .spawn()
        .unwrap();
    let pid = child.id() as i64;
    let row = fake_row(
        &session,
        worktree.path(),
        "psup_unknown_monitor",
        pid,
        process_start_time(pid as i32),
        "wrong-nonce",
    );
    store
        .insert_supervised_process_with_event(&session, &row, PROCESS_STARTED_EVENT)
        .unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let report = supervisor.reconcile().await.unwrap();
    assert_eq!(report.unknown, 1);
    assert_eq!(supervisor.get(&session, &row.id).unwrap().state, "unknown");
    let _ = child.kill();
    let _ = child.wait();
    wait_state(&supervisor, &session, &row.id, "lost").await;
    assert!(
        supervisor
            .get(&session, &row.id)
            .unwrap()
            .detail
            .unwrap_or_default()
            .contains("disappeared")
    );
}

#[tokio::test]
async fn adopted_row_resolves_to_lost_when_the_pid_disappears() {
    let (worktree, _data, store, session) = setup();
    let mut child = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "sleep 10\nexit $?",
            "sh",
            "--verlinpark-nonce=nonce",
            "--verlinpark-command-hash=hash",
        ])
        .spawn()
        .unwrap();
    let pid = child.id() as i64;
    let row = fake_row(
        &session,
        worktree.path(),
        "psup_adopted_monitor",
        pid,
        process_start_time(pid as i32),
        "nonce",
    );
    store
        .insert_supervised_process_with_event(&session, &row, PROCESS_STARTED_EVENT)
        .unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let report = supervisor.reconcile().await.unwrap();
    assert_eq!(report.adopted, 1);
    assert_eq!(supervisor.get(&session, &row.id).unwrap().state, "running");
    let _ = child.kill();
    let _ = child.wait();
    wait_state(&supervisor, &session, &row.id, "lost").await;
}
