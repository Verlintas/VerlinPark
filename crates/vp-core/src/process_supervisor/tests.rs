use super::*;
use std::path::Path;
use tempfile::TempDir;
use vp_store::Store;

fn now_minus(seconds: i64) -> String {
    let value = time::OffsetDateTime::now_utc() - time::Duration::seconds(seconds);
    value
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

fn test_root() -> TempDir {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("home")).unwrap();
    dir
}

fn store_with_session(root: &Path) -> (TempDir, Store, String) {
    let data = TempDir::new().unwrap();
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(root.to_string_lossy().as_ref(), None)
        .unwrap();
    let session = store
        .create_session(&project.id, "durable process supervisor test")
        .unwrap();
    (data, store, session.id)
}

fn context(root: &Path, data: &Path, store: &Store, session: &str) -> ToolContext {
    ToolContext {
        root: root.to_path_buf(),
        project_root: root.to_path_buf(),
        sandbox_root: data.join("sandbox").join(session),
        secret_roots: Vec::new(),
        network_allowed: true,
        home: root.join("home"),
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

async fn start_sleep(
    supervisor: &Arc<ProcessSupervisor>,
    context: &ToolContext,
    session: &str,
    seconds: u64,
) -> SupervisedProcess {
    supervisor
        .start(
            session,
            context,
            &StartSpec {
                command: format!("sleep {seconds}"),
                name: Some("sleeper".to_string()),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap()
}

fn fake_row(
    session: &str,
    root: &Path,
    id: &str,
    state: &str,
    pid: Option<i64>,
) -> SupervisedProcess {
    SupervisedProcess {
        id: id.to_string(),
        session_id: session.to_string(),
        name: "fake".to_string(),
        command: "sleep 30".to_string(),
        argv: vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            "sleep 30".to_string(),
        ],
        cwd: root.to_string_lossy().to_string(),
        worktree: root.to_string_lossy().to_string(),
        env_hash: "env".to_string(),
        command_hash: "command".to_string(),
        state: state.to_string(),
        pid,
        pgid: pid,
        nonce: "nonce".to_string(),
        started_at: now_minus(10),
        process_started_at: Some("Mon Jan 1 00:00:00 2001".to_string()),
        heartbeat_at: now_minus(1),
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
        owner_instance: "dead-instance:1".to_string(),
        retention_deadline: None,
        idle_ttl_secs: 3_600,
        last_access_at: now_minus(1),
        restart_attempts: 0,
        restart_blocked_reason: None,
        detail: None,
    }
}

#[tokio::test]
async fn records_the_agent_and_task_owner_of_a_process() {
    let dir = test_root();
    let (data, store, session) = store_with_session(dir.path());
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let mut context = context(dir.path(), data.path(), &store, &session);
    context.agent_id = Some("agent-1".to_string());
    context.task_id = Some("task-1".to_string());
    let row = start_sleep(&supervisor, &context, &session, 30).await;
    let (_, agent, task) = store.supervised_process_owner(&row.id).unwrap().unwrap();
    assert_eq!(agent.as_deref(), Some("agent-1"));
    assert_eq!(task.as_deref(), Some("task-1"));
    let _ = supervisor
        .stop(&session, &row.id, Some("TERM"), Some(1), "test cleanup")
        .await;
}

#[tokio::test]
async fn start_returns_immediately_and_records_sandbox_identity() {
    let dir = test_root();
    let (data, store, session) = store_with_session(dir.path());
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(dir.path(), data.path(), &store, &session);
    let started = Instant::now();
    let row = start_sleep(&supervisor, &context, &session, 30).await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "start blocked for {:?}",
        started.elapsed()
    );
    assert_eq!(row.state, "running");
    assert!(row.pid.unwrap() > 0);
    assert_eq!(row.pgid, row.pid);
    assert_eq!(
        row.worktree,
        dir.path().canonicalize().unwrap().to_string_lossy()
    );
    assert!(!row.env_hash.is_empty());
    assert!(!row.command_hash.is_empty());
    assert!(!row.output_path.is_empty());
    assert!(Path::new(&row.output_path).is_file());
    let events = store.list_all_events(&session).unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.kind == PROCESS_STARTING_EVENT)
    );
    assert!(
        events
            .iter()
            .any(|event| event.kind == PROCESS_STARTED_EVENT)
    );
    let stopped = supervisor
        .stop(&session, &row.id, Some("TERM"), Some(2), "test cleanup")
        .await
        .unwrap();
    assert_eq!(stopped.process.state, "stopped");
    assert!(!stopped.forced);
}

#[tokio::test]
async fn child_cannot_write_outside_worktree_and_env_is_allowlisted() {
    let dir = test_root();
    let (data, store, session) = store_with_session(dir.path());
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(dir.path(), data.path(), &store, &session);
    let outside = TempDir::new().unwrap();
    let outside_file = outside.path().join("escape.txt");
    let inside_file = dir.path().join("inside.txt");
    let mut env = BTreeMap::new();
    env.insert("EXPLICIT_VALUE".to_string(), "visible".to_string());
    let row = supervisor
            .start(
                &session,
                &context,
                &StartSpec {
                    command: format!(
                        "printf 'explicit=%s secret=%s\\n' \"$EXPLICIT_VALUE\" \"${{VERLINPARK_TEST_SECRET-unset}}\"; echo inside > {}; echo outside > {} 2>/dev/null || echo denied",
                        inside_file.display(),
                        outside_file.display()
                    ),
                    env,
                    ..StartSpec::default()
                },
            )
            .await
            .unwrap();
    wait_until_terminal(&supervisor, &session, &row.id, 10).await;
    let log = supervisor
        .read_logs(&session, &row.id, None, None, None, true)
        .unwrap();
    assert!(log.content.contains("explicit=visible"));
    assert!(log.content.contains("secret=unset"));
    assert!(log.content.contains("denied"));
    assert!(inside_file.is_file());
    assert!(!outside_file.exists());
}

async fn wait_until_terminal(
    supervisor: &ProcessSupervisor,
    session: &str,
    id: &str,
    timeout_secs: u64,
) {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        let row = supervisor.get(session, id).unwrap();
        if is_terminal(&row.state) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "process did not exit: {:?}",
            row.state
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn rejects_reserved_env_and_invalid_limits() {
    let dir = test_root();
    let (data, store, session) = store_with_session(dir.path());
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(dir.path(), data.path(), &store, &session);
    let mut env = BTreeMap::new();
    env.insert("VERLINPARK_PROCESS_NONCE".to_string(), "spoof".to_string());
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
    assert!(error.to_string().contains("reserved"));
    let error = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "true".to_string(),
                max_output_bytes: 1,
                ..StartSpec::default()
            },
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("max_output_bytes"));
}

#[tokio::test]
async fn output_rotation_keeps_caps_and_pages_logs() {
    let dir = test_root();
    let (data, store, session) = store_with_session(dir.path());
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(dir.path(), data.path(), &store, &session);
    let row = supervisor
            .start(
                &session,
                &context,
                &StartSpec {
                    command: "i=0; while [ $i -lt 4000 ]; do echo line-$i-abcdefghijklmnopqrstuvwxyz; i=$((i+1)); done".to_string(),
                    max_output_bytes: 8_192,
                    max_output_lines: 500,
                    ..StartSpec::default()
                },
            )
            .await
            .unwrap();
    wait_until_terminal(&supervisor, &session, &row.id, 15).await;
    // Allow the monitor to perform a final rotation pass.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let row = supervisor.get(&session, &row.id).unwrap();
    assert!(row.output_rotations >= 1, "row={row:?}");
    assert!(row.output_bytes <= row.max_output_bytes + 8_192);
    assert!(row.total_output_bytes > row.output_bytes);
    let page = supervisor
        .read_logs(&session, &row.id, None, Some(512), Some(5), false)
        .unwrap();
    assert!(page.content.len() <= 512);
    assert!(page.content.lines().count() <= 6);
    assert!(page.truncated);
    let tail = supervisor
        .read_logs(&session, &row.id, None, Some(256), Some(10), true)
        .unwrap();
    assert!(tail.content.len() <= 256);
    assert!(!tail.content.is_empty());
}

#[tokio::test]
async fn high_rate_output_is_rotated_while_process_is_running() {
    let dir = test_root();
    let (data, store, session) = store_with_session(dir.path());
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(dir.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "while :; do printf '0123456789abcdef0123456789abcdef\\n'; done".into(),
                max_output_bytes: 4_096,
                max_output_lines: 100,
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    supervisor
        .stop(&session, &row.id, Some("KILL"), Some(1), "test")
        .await
        .unwrap();
    let row = supervisor.get(&session, &row.id).unwrap();
    assert!(row.output_rotations > 0, "row={row:?}");
    assert!(row.output_bytes <= row.max_output_bytes.saturating_add(8192));
}

#[tokio::test]
async fn durable_stop_marker_survives_monitor_restart_and_reconciles_stopped() {
    let dir = test_root();
    let (data, store, session) = store_with_session(dir.path());
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(dir.path(), data.path(), &store, &session);
    let row = start_sleep(&supervisor, &context, &session, 20).await;
    supervisor
        .persist_stop_intent(&row, libc::SIGTERM, "crash test")
        .unwrap();
    supervisor.set_stop_intent(&row.id, libc::SIGTERM);
    let mut crashed = row.clone();
    crashed.owner_instance = "prior-daemon".into();
    // Simulate the daemon dying after the signal, before its monitor writes
    // the terminal row. The process is terminated as part of crash setup.
    let _ = kill_group(row.pgid.map(|pid| pid as i32), libc::SIGKILL);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let _ = store.update_supervised_process_with_event(&crashed, PROCESS_STARTED_EVENT);
    // Recreate the durable marker after the old monitor has been detached;
    // this models the marker surviving a daemon crash before settlement.
    supervisor
        .persist_stop_intent(&crashed, libc::SIGTERM, "crash test")
        .unwrap();
    supervisor.unmark_monitored(&row.id);
    let report = supervisor.reconcile().await.unwrap();
    assert_eq!(report.lost, 0);
    assert_eq!(report.unknown, 1);
    assert_eq!(supervisor.get(&session, &row.id).unwrap().state, "unknown");
}

#[tokio::test]
async fn stop_escalates_after_ignored_term() {
    let dir = test_root();
    let (data, store, session) = store_with_session(dir.path());
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(dir.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "trap '' TERM; while :; do :; done".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    let started = Instant::now();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let result = supervisor
        .stop(&session, &row.id, Some("TERM"), Some(1), "test escalation")
        .await
        .unwrap();
    assert!(result.forced);
    assert_eq!(result.process.state, "stopped");
    assert_eq!(result.process.signal, Some(libc::SIGKILL));
    assert!(started.elapsed() < Duration::from_secs(6));
}

#[test]
fn pid_reuse_and_partial_evidence_are_rejected() {
    let dir = test_root();
    let (_data, _store, session) = store_with_session(dir.path());
    let mut row = fake_row(&session, dir.path(), "psup_fake", "running", Some(1));
    // PID 1 is alive, but the recorded start time cannot match.
    assert_eq!(identity_state(&row), "pid_reused");
    assert!(!identity_matches(&row));
    // A live but unrelated process has no supervisor nonce.
    row.pid = Some(std::process::id() as i64);
    row.process_started_at = process_start_time(std::process::id() as i32);
    assert_eq!(identity_state(&row), "partial");
    assert!(!identity_matches(&row));
}

#[test]
fn live_child_with_wrong_nonce_is_unknown_not_adopted() {
    let dir = test_root();
    let (_data, _store, session) = store_with_session(dir.path());
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "sleep 5"])
        .env(ENV_PROCESS_NONCE, "wrong-nonce")
        .env(ENV_COMMAND_HASH, "wrong-hash")
        .spawn()
        .unwrap();
    let pid = child.id() as i64;
    let mut row = fake_row(&session, dir.path(), "psup_live", "running", Some(pid));
    row.process_started_at = process_start_time(pid as i32);
    row.nonce = "expected-nonce".to_string();
    assert_eq!(identity_state(&row), "partial");
    let _ = child.kill();
    let _ = child.wait();
}

#[tokio::test]
async fn restart_reconciles_lost_unknown_and_adopted_rows() {
    let dir = test_root();
    let (data, store, session) = store_with_session(dir.path());
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(dir.path(), data.path(), &store, &session);
    let live = start_sleep(&supervisor, &context, &session, 20).await;

    let dead = fake_row(&session, dir.path(), "psup_dead", "running", Some(999_999));
    store
        .insert_supervised_process_with_event(&session, &dead, PROCESS_STARTED_EVENT)
        .unwrap();
    let mut unknown_child = std::process::Command::new("/bin/sh")
        .args(["-c", "sleep 10"])
        .spawn()
        .unwrap();
    let unknown_pid = unknown_child.id() as i64;
    let mut unknown = fake_row(
        &session,
        dir.path(),
        "psup_unknown",
        "running",
        Some(unknown_pid),
    );
    unknown.process_started_at = process_start_time(unknown_pid as i32);
    store
        .insert_supervised_process_with_event(&session, &unknown, PROCESS_STARTED_EVENT)
        .unwrap();
    let never_spawned = fake_row(&session, dir.path(), "psup_starting", "starting", None);
    store
        .insert_supervised_process_with_event(&session, &never_spawned, PROCESS_STARTING_EVENT)
        .unwrap();

    let restarted = Arc::new(ProcessSupervisor::new(store.clone()));
    let report = restarted.reconcile().await.unwrap();
    assert!(report.adopted >= 1, "report={report:?}");
    assert!(report.lost >= 1, "report={report:?}");
    assert!(report.unknown >= 1, "report={report:?}");
    let adopted = restarted.get(&session, &live.id).unwrap();
    assert_eq!(adopted.state, "running");
    assert!(adopted.detail.as_deref().unwrap_or("").contains("adopted"));
    assert_eq!(restarted.get(&session, "psup_dead").unwrap().state, "lost");
    assert_eq!(
        restarted.get(&session, "psup_unknown").unwrap().state,
        "unknown"
    );
    assert_eq!(
        restarted.get(&session, "psup_starting").unwrap().state,
        "lost"
    );
    supervisor
        .stop(&session, &live.id, Some("KILL"), Some(1), "test cleanup")
        .await
        .unwrap();
    let _ = unknown_child.kill();
    let _ = unknown_child.wait();
}

#[tokio::test]
async fn idle_sweep_stops_and_prunes_by_policy() {
    let dir = test_root();
    let (data, store, session) = store_with_session(dir.path());
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(dir.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "sleep 30".to_string(),
                idle_ttl_secs: 1,
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    // Let the sandbox exec settle so the argv identity markers are visible
    // before the sweep re-verifies the process.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut stale = supervisor.get(&session, &row.id).unwrap();
    stale.last_access_at = now_minus(5);
    store.record_supervised_process_telemetry(&stale).unwrap();
    let report = supervisor.sweep(true).await.unwrap();
    assert!(report.idle_stopped >= 1, "report={report:?}");
    assert_eq!(supervisor.get(&session, &row.id).unwrap().state, "stopped");

    let mut expired = supervisor.get(&session, &row.id).unwrap();
    expired.retention_deadline = Some(now_minus(1));
    store
        .update_supervised_process_with_event(&expired, PROCESS_STOPPED_EVENT)
        .unwrap();
    let report = supervisor.sweep(false).await.unwrap();
    assert!(report.pruned >= 1, "report={report:?}");
    assert!(supervisor.get(&session, &row.id).is_err());
    let events = store.list_all_events(&session).unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.kind == PROCESS_PRUNED_EVENT)
    );
}

#[tokio::test]
async fn replay_and_repair_reconstruct_lifecycle_without_output_bodies() {
    let dir = test_root();
    let (data, store, session) = store_with_session(dir.path());
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(dir.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "printf 'hello-%s\\n' replay".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    wait_until_terminal(&supervisor, &session, &row.id, 10).await;
    let events = store.list_all_events(&session).unwrap();
    for event in events
        .iter()
        .filter(|event| event.kind.starts_with("process."))
    {
        assert!(
            !event.payload.to_string().contains("hello-replay"),
            "output body leaked into {}",
            event.kind
        );
    }
    let projected = store
        .list_supervised_processes(&session, true, 100)
        .unwrap();
    let replayed = processes_from_events(&events).unwrap();
    assert!(processes_match(&projected, &replayed));
    store
        .replace_supervised_processes(&session, &replayed)
        .unwrap();
    let restored = store
        .list_supervised_processes(&session, true, 100)
        .unwrap();
    assert!(processes_match(&restored, &replayed));
    assert_eq!(restored[0].state, "exited");
}

#[tokio::test]
async fn cap_and_unknown_ids_are_enforced() {
    let dir = test_root();
    let (data, store, session) = store_with_session(dir.path());
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(dir.path(), data.path(), &store, &session);
    let mut rows = Vec::new();
    for index in 0..MAX_PROCESSES_PER_SESSION {
        rows.push(
            supervisor
                .start(
                    &session,
                    &context,
                    &StartSpec {
                        command: format!("sleep 20; echo done-{index}"),
                        ..StartSpec::default()
                    },
                )
                .await
                .unwrap(),
        );
    }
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
    assert!(error.to_string().contains("process limit"));
    assert!(supervisor.get(&session, "psup_missing").is_err());
    for row in rows {
        let _ = supervisor
            .stop(&session, &row.id, Some("KILL"), Some(1), "test cleanup")
            .await;
    }
}

#[tokio::test]
async fn session_stop_stops_all_live_processes() {
    let dir = test_root();
    let (data, store, session) = store_with_session(dir.path());
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(dir.path(), data.path(), &store, &session);
    let first = start_sleep(&supervisor, &context, &session, 20).await;
    let second = start_sleep(&supervisor, &context, &session, 20).await;
    assert_eq!(supervisor.stop_session(&session, "test cleanup").await, 2);
    assert_eq!(
        supervisor.get(&session, &first.id).unwrap().state,
        "stopped"
    );
    assert_eq!(
        supervisor.get(&session, &second.id).unwrap().state,
        "stopped"
    );
}
