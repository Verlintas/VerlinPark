use super::*;
use tempfile::TempDir;
use vp_store::Store;

fn setup() -> (TempDir, TempDir, Store, String, String) {
    let worktree = TempDir::new().unwrap();
    std::fs::create_dir_all(worktree.path().join("home")).unwrap();
    let data = TempDir::new().unwrap();
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(worktree.path().to_str().unwrap(), None)
        .unwrap();
    let session = store.create_session(&project.id, "policy").unwrap();
    (worktree, data, store, project.id, session.id)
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

fn now_minus(seconds: i64) -> String {
    let value = time::OffsetDateTime::now_utc() - time::Duration::seconds(seconds);
    value
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

#[tokio::test]
async fn project_policy_clamps_caps_ttl_and_active_count() {
    let (worktree, data, store, project, session) = setup();
    store
        .set_process_policy(
            &project,
            &vp_protocol::types::ProcessPolicy {
                idle_sweep_enabled: true,
                max_processes: 2,
                idle_ttl_secs: 60,
                max_output_bytes: 8_192,
                max_output_lines: 100,
                restart_on_boot: false,
                restart_max_attempts: 3,
                restart_backoff_secs: 5,
            },
        )
        .unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let first = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "sleep 20".to_string(),
                idle_ttl_secs: 3_600,
                max_output_bytes: 1_048_576,
                max_output_lines: 20_000,
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(first.idle_ttl_secs, 60);
    assert_eq!(first.max_output_bytes, 8_192);
    assert_eq!(first.max_output_lines, 100);
    let second = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "sleep 20".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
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
    assert!(error.to_string().contains("process limit is 2"), "{error}");
    assert_eq!(supervisor.policy_for_session(&session).max_processes, 2);
    for row in [first, second] {
        supervisor
            .stop(&session, &row.id, Some("KILL"), Some(1), "cleanup")
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn disabled_idle_sweep_does_not_signal_a_running_process() {
    let (worktree, data, store, project, session) = setup();
    store
        .set_process_policy(
            &project,
            &vp_protocol::types::ProcessPolicy {
                idle_sweep_enabled: false,
                ..vp_protocol::types::ProcessPolicy::default()
            },
        )
        .unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "sleep 20".to_string(),
                idle_ttl_secs: 60,
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    let mut stale = supervisor.get(&session, &row.id).unwrap();
    stale.last_access_at = now_minus(120);
    store.record_supervised_process_telemetry(&stale).unwrap();
    let report = supervisor.sweep(true).await.unwrap();
    assert_eq!(report.idle_stopped, 0, "report={report:?}");
    assert_eq!(supervisor.get(&session, &row.id).unwrap().state, "running");
    supervisor
        .stop(&session, &row.id, Some("KILL"), Some(1), "cleanup")
        .await
        .unwrap();
}

#[allow(clippy::too_many_arguments)]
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

async fn wait_for_state(
    supervisor: &ProcessSupervisor,
    session: &str,
    id: &str,
    state: &str,
    timeout: Duration,
) -> SupervisedProcess {
    let deadline = Instant::now() + timeout;
    loop {
        let row = supervisor.get(session, id).unwrap();
        if row.state == state {
            return row;
        }
        assert!(
            Instant::now() < deadline,
            "process did not reach {state}: {}",
            row.state
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn restart_policy(attempts: u32) -> vp_protocol::types::ProcessPolicy {
    vp_protocol::types::ProcessPolicy {
        restart_on_boot: true,
        restart_max_attempts: attempts,
        restart_backoff_secs: 0,
        ..vp_protocol::types::ProcessPolicy::default()
    }
}

/// Turn a stopped row into a `running` row whose pid is definitively gone
/// but whose private env sidecar still exists.
fn make_dead_running_row(store: &Store, row: &SupervisedProcess) -> SupervisedProcess {
    let mut dead = row.clone();
    dead.state = "running".to_string();
    dead.pid = Some(999_999);
    dead.pgid = Some(999_999);
    dead.process_started_at = Some("Mon Jan 1 00:00:00 2001".to_string());
    dead.finished_at = None;
    dead.exit_code = None;
    dead.signal = None;
    dead.retention_deadline = None;
    dead.restart_attempts = 0;
    dead.restart_blocked_reason = None;
    dead.detail = None;
    store
        .update_supervised_process_with_event(&dead, PROCESS_STARTED_EVENT)
        .unwrap();
    dead
}

#[tokio::test]
async fn custos_restart_requires_policy_and_preserves_the_attempt_counter() {
    let (worktree, _data, store, project, session) = setup();
    store
        .set_process_policy(&project, &restart_policy(3))
        .unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let mut row = fake_row(
        &session,
        &worktree.path().join("missing-worktree"),
        "custos-restart",
        "lost",
        None,
    );
    row.command_hash = "33".repeat(32);
    row.restart_attempts = 1;
    store
        .insert_supervised_process_with_event(&session, &row, PROCESS_STARTED_EVENT)
        .unwrap();
    let target = SupervisedProcessTarget {
        session_id: session.clone(),
        process_id: row.id.clone(),
        state: "lost".into(),
        command_hash: row.command_hash.clone(),
    };
    let result = supervisor.request_custos_restart(&target).unwrap();
    assert!(result.scheduled);
    let settled = wait_for_state(
        &supervisor,
        &session,
        &row.id,
        "blocked",
        Duration::from_secs(10),
    )
    .await;
    assert!(
        settled.restart_attempts >= 2,
        "the counter must continue from its existing value, got {}",
        settled.restart_attempts
    );

    let mut disabled = restart_policy(3);
    disabled.restart_on_boot = false;
    store.set_process_policy(&project, &disabled).unwrap();
    let mut blocked_target = target;
    blocked_target.state = settled.state;
    let error = supervisor
        .request_custos_restart(&blocked_target)
        .unwrap_err();
    assert!(format!("{error}").contains("restart_on_boot"));
}

#[tokio::test]
async fn boot_restart_respawns_opted_in_row_with_new_nonce_and_no_secret_event() {
    let (worktree, data, store, project, session) = setup();
    store
        .set_process_policy(&project, &restart_policy(2))
        .unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let mut env = BTreeMap::new();
    env.insert(
        "TEST_RESTART_SECRET".to_string(),
        "do-not-log-this".to_string(),
    );
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "sleep 30".to_string(),
                name: Some("boot-restart".to_string()),
                env,
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    supervisor
        .stop(&session, &row.id, Some("KILL"), Some(1), "prepare dead row")
        .await
        .unwrap();
    let dead = make_dead_running_row(&store, &row);
    let old_nonce = dead.nonce.clone();

    let restarted = Arc::new(ProcessSupervisor::new(store.clone()));
    let report = restarted.reconcile().await.unwrap();
    assert_eq!(report.restart_scheduled, 1, "report={report:?}");
    let running = wait_for_state(
        &restarted,
        &session,
        &dead.id,
        "running",
        Duration::from_secs(5),
    )
    .await;
    assert_ne!(running.nonce, old_nonce);
    assert_eq!(running.restart_attempts, 1);
    assert!(running.pid.is_some());
    let events = store.list_all_events(&session).unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.kind == PROCESS_RESTARTING_EVENT)
    );
    let restarted_event = events
        .iter()
        .find(|event| event.kind == PROCESS_RESTARTED_EVENT)
        .expect("process.restarted event");
    let serialized = serde_json::to_string(&restarted_event.payload).unwrap();
    assert!(!serialized.contains("do-not-log-this"));
    let replay = processes_from_events(&events).expect("replay");
    assert!(processes_match(
        &replay,
        &store.list_supervised_processes(&session, true, 50).unwrap()
    ));
    restarted
        .stop(&session, &dead.id, Some("KILL"), Some(1), "cleanup")
        .await
        .unwrap();
}

#[tokio::test]
async fn boot_restart_is_off_by_default_and_does_not_respawn() {
    let (worktree, data, store, project, session) = setup();
    assert!(!store.get_process_policy(&project).unwrap().restart_on_boot);
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "sleep 30".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    supervisor
        .stop(&session, &row.id, Some("KILL"), Some(1), "prepare dead row")
        .await
        .unwrap();
    make_dead_running_row(&store, &row);
    let restarted = Arc::new(ProcessSupervisor::new(store.clone()));
    let report = restarted.reconcile().await.unwrap();
    assert_eq!(report.restart_scheduled, 0, "report={report:?}");
    assert_eq!(report.lost, 1, "report={report:?}");
    let dead = restarted.get(&session, &row.id).unwrap();
    assert_eq!(dead.state, "lost");
    let events = store.list_all_events(&session).unwrap();
    assert!(
        !events
            .iter()
            .any(|event| event.kind == PROCESS_RESTARTED_EVENT)
    );
}

#[tokio::test]
async fn boot_restart_exhaustion_blocks_with_typed_reason() {
    let (worktree, data, store, project, session) = setup();
    store
        .set_process_policy(&project, &restart_policy(1))
        .unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "sleep 30".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    supervisor
        .stop(&session, &row.id, Some("KILL"), Some(1), "prepare dead row")
        .await
        .unwrap();
    let mut dead = make_dead_running_row(&store, &row);
    dead.restart_attempts = 1;
    store
        .update_supervised_process_with_event(&dead, PROCESS_STARTED_EVENT)
        .unwrap();
    let restarted = Arc::new(ProcessSupervisor::new(store.clone()));
    let report = restarted.reconcile().await.unwrap();
    assert_eq!(report.restart_scheduled, 0, "report={report:?}");
    assert_eq!(report.restart_blocked, 1, "report={report:?}");
    let blocked = restarted.get(&session, &row.id).unwrap();
    assert_eq!(blocked.state, "blocked");
    assert_eq!(
        blocked.restart_blocked_reason.as_deref(),
        Some(RESTART_BLOCKED_ATTEMPTS)
    );
    assert!(blocked.retention_deadline.is_some());
    let events = store.list_all_events(&session).unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.kind == PROCESS_RESTART_BLOCKED_EVENT)
    );
    assert!(processes_from_events(&events).is_some());
}

#[tokio::test]
async fn boot_restart_refuses_ambiguous_identity_evidence() {
    let (worktree, data, store, project, session) = setup();
    store
        .set_process_policy(&project, &restart_policy(3))
        .unwrap();
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "sleep 10"])
        .spawn()
        .unwrap();
    let pid = child.id() as i64;
    let mut row = fake_row(
        &session,
        worktree.path(),
        "psup_ambiguous",
        "running",
        Some(pid),
    );
    row.process_started_at = process_start_time(pid as i32);
    row.nonce = "wrong-nonce".to_string();
    store
        .insert_supervised_process_with_event(&session, &row, PROCESS_STARTED_EVENT)
        .unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let report = supervisor.reconcile().await.unwrap();
    assert_eq!(report.restart_scheduled, 0, "report={report:?}");
    assert_eq!(report.restart_blocked, 1, "report={report:?}");
    let blocked = supervisor.get(&session, &row.id).unwrap();
    assert_eq!(blocked.state, "blocked");
    assert_eq!(
        blocked.restart_blocked_reason.as_deref(),
        Some(RESTART_BLOCKED_IDENTITY)
    );
    let _ = child.kill();
    let _ = child.wait();
    let _ = data;
}

#[tokio::test]
async fn boot_restart_retries_a_transient_failure_then_blocks() {
    let (worktree, data, store, project, session) = setup();
    store
        .set_process_policy(&project, &restart_policy(2))
        .unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "sleep 30".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    supervisor
        .stop(&session, &row.id, Some("KILL"), Some(1), "prepare dead row")
        .await
        .unwrap();
    // The env sidecar exists, but the recorded cwd is removed before boot,
    // so every respawn attempt fails for a typed, non-secret reason.
    let dead = make_dead_running_row(&store, &row);
    std::fs::remove_dir_all(worktree.path()).unwrap();
    let restarted = Arc::new(ProcessSupervisor::new(store.clone()));
    let report = restarted.reconcile().await.unwrap();
    assert_eq!(report.restart_scheduled, 1, "report={report:?}");
    let blocked = wait_for_state(
        &restarted,
        &session,
        &dead.id,
        "blocked",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(blocked.restart_attempts, 2);
    assert_eq!(
        blocked.restart_blocked_reason.as_deref(),
        Some(RESTART_BLOCKED_WORKTREE)
    );
    let events = store.list_all_events(&session).unwrap();
    let retries = events
        .iter()
        .filter(|event| event.kind == PROCESS_RESTARTING_EVENT)
        .count();
    assert_eq!(retries, 2, "one event per attempted spawn");
    let status = restarted.status().unwrap();
    assert_eq!(status.blocked, 1);
}

#[tokio::test]
async fn explicit_restart_requires_confirmation_refuses_live_rows_and_resets_attempts() {
    let (worktree, data, store, project, session) = setup();
    // Deliberately leave restart_on_boot off: an explicit operator retry is
    // allowed, but it is never inferred from policy or a timer. Zero
    // backoff keeps the test deterministic.
    let mut policy = restart_policy(3);
    policy.restart_on_boot = false;
    store.set_process_policy(&project, &policy).unwrap();
    assert!(!store.get_process_policy(&project).unwrap().restart_on_boot);
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "sleep 30".to_string(),
                env: BTreeMap::from([("RESTART_TEST".to_string(), "v".to_string())]),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    let error = supervisor
        .request_restart(&session, &row.id, false)
        .unwrap_err()
        .to_string();
    assert!(error.contains("confirmation"), "{error}");
    let error = supervisor
        .request_restart(&session, &row.id, true)
        .unwrap_err()
        .to_string();
    assert!(error.contains("while it is running"), "{error}");
    supervisor
        .stop(&session, &row.id, Some("KILL"), Some(1), "prepare dead row")
        .await
        .unwrap();
    let mut dead = make_dead_running_row(&store, &row);
    dead.state = "blocked".to_string();
    dead.restart_attempts = 3;
    dead.restart_blocked_reason = Some(RESTART_BLOCKED_ATTEMPTS.to_string());
    store
        .update_supervised_process_with_event(&dead, PROCESS_STOPPED_EVENT)
        .unwrap();
    let result = supervisor.request_restart(&session, &row.id, true).unwrap();
    assert!(result.scheduled);
    assert_eq!(result.process.state, "restarting");
    assert_eq!(result.process.restart_attempts, 1);
    assert!(result.process.restart_blocked_reason.is_none());
    let running = wait_for_state(
        &supervisor,
        &session,
        &row.id,
        "running",
        Duration::from_secs(5),
    )
    .await;
    assert!(running.pid.is_some());
    let events = store.list_all_events(&session).unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.kind == PROCESS_RESTARTED_EVENT),
        "explicit retry must emit process.restarted"
    );
    supervisor
        .stop(&session, &row.id, Some("KILL"), Some(1), "cleanup")
        .await
        .unwrap();
}

#[tokio::test]
async fn boot_restart_allows_a_reused_pid_but_not_partial_identity() {
    let (worktree, data, store, project, session) = setup();
    store
        .set_process_policy(&project, &restart_policy(2))
        .unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "sleep 30".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    supervisor
        .stop(
            &session,
            &row.id,
            Some("KILL"),
            Some(1),
            "prepare reused pid",
        )
        .await
        .unwrap();
    let mut dead = make_dead_running_row(&store, &row);
    // PID 1 is alive, but the recorded start time cannot match it. That is
    // definitively the original child being gone, not an ambiguous match.
    dead.pid = Some(std::process::id() as i64);
    dead.pgid = dead.pid;
    dead.process_started_at = Some("Mon Jan 1 00:00:00 2001".to_string());
    store
        .update_supervised_process_with_event(&dead, PROCESS_STARTED_EVENT)
        .unwrap();
    let restarted = Arc::new(ProcessSupervisor::new(store.clone()));
    let report = restarted.reconcile().await.unwrap();
    assert_eq!(report.restart_scheduled, 1, "report={report:?}");
    let running = wait_for_state(
        &restarted,
        &session,
        &row.id,
        "running",
        Duration::from_secs(5),
    )
    .await;
    assert_ne!(running.pid, Some(std::process::id() as i64));
    restarted
        .stop(&session, &row.id, Some("KILL"), Some(1), "cleanup")
        .await
        .unwrap();
}

#[tokio::test]
async fn explicit_restart_without_env_sidecar_blocks_with_env_reason() {
    let (worktree, data, store, project, session) = setup();
    let mut policy = restart_policy(1);
    policy.restart_on_boot = false;
    store.set_process_policy(&project, &policy).unwrap();
    let mut row = fake_row(
        &session,
        worktree.path(),
        "psup_manual_no_env",
        "lost",
        None,
    );
    row.restart_attempts = 0;
    store
        .insert_supervised_process_with_event(&session, &row, PROCESS_STARTED_EVENT)
        .unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let result = supervisor.request_restart(&session, &row.id, true).unwrap();
    assert!(result.scheduled);
    let blocked = wait_for_state(
        &supervisor,
        &session,
        &row.id,
        "blocked",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        blocked.restart_blocked_reason.as_deref(),
        Some(RESTART_BLOCKED_ENV)
    );
    assert_eq!(blocked.restart_attempts, 1);
    let status = supervisor.status().unwrap();
    assert_eq!(status.blocked, 1);
    assert!(status_line(&status).contains("1 blocked"));
    let _ = data;
}

#[tokio::test]
async fn explicit_restart_with_zero_attempt_budget_is_refused() {
    let (worktree, data, store, project, session) = setup();
    store
        .set_process_policy(
            &project,
            &vp_protocol::types::ProcessPolicy {
                restart_max_attempts: 0,
                ..vp_protocol::types::ProcessPolicy::default()
            },
        )
        .unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "sleep 30".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    supervisor
        .stop(&session, &row.id, Some("KILL"), Some(1), "prepare dead row")
        .await
        .unwrap();
    let mut dead = make_dead_running_row(&store, &row);
    dead.state = "blocked".to_string();
    dead.finished_at = Some(vp_protocol::now_rfc3339());
    store
        .update_supervised_process_with_event(&dead, PROCESS_RESTART_BLOCKED_EVENT)
        .unwrap();
    let error = supervisor
        .request_restart(&session, &row.id, true)
        .unwrap_err()
        .to_string();
    assert!(error.contains("disabled"), "{error}");
}

#[tokio::test]
async fn process_status_counts_restarting_rows() {
    let (worktree, _data, store, project, session) = setup();
    store
        .set_process_policy(&project, &restart_policy(3))
        .unwrap();
    let mut row = fake_row(
        &session,
        worktree.path(),
        "psup_restarting",
        "restarting",
        None,
    );
    row.restart_attempts = 1;
    store
        .insert_supervised_process_with_event(&session, &row, PROCESS_STARTED_EVENT)
        .unwrap();
    let supervisor = ProcessSupervisor::new(store.clone());
    let status = supervisor.status().unwrap();
    assert_eq!(status.restarting, 1);
    assert_eq!(status.running, 0);
    assert!(status_line(&status).contains("1 restarting"));
}

#[tokio::test]
async fn boot_restart_without_env_sidecar_blocks_instead_of_guessing() {
    let (worktree, data, store, project, session) = setup();
    store
        .set_process_policy(&project, &restart_policy(1))
        .unwrap();
    let mut row = fake_row(
        &session,
        worktree.path(),
        "psup_no_env",
        "running",
        Some(999_999),
    );
    row.restart_attempts = 0;
    store
        .insert_supervised_process_with_event(&session, &row, PROCESS_STARTED_EVENT)
        .unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let report = supervisor.reconcile().await.unwrap();
    assert_eq!(report.restart_scheduled, 1, "report={report:?}");
    let blocked = wait_for_state(
        &supervisor,
        &session,
        &row.id,
        "blocked",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        blocked.restart_blocked_reason.as_deref(),
        Some(RESTART_BLOCKED_ENV)
    );
    assert!(blocked.detail.unwrap_or_default().contains("sidecar"));
    let _ = data;
}

#[tokio::test]
async fn restarting_row_with_policy_off_blocks_on_next_boot() {
    let (worktree, data, store, project, session) = setup();
    store
        .set_process_policy(&project, &restart_policy(3))
        .unwrap();
    let policy = store.get_process_policy(&project).unwrap();
    let mut row = fake_row(
        &session,
        worktree.path(),
        "psup_pending",
        "running",
        Some(999_999),
    );
    row.state = "restarting".to_string();
    row.restart_attempts = 1;
    store
        .insert_supervised_process_with_event(&session, &row, PROCESS_STARTED_EVENT)
        .unwrap();
    let mut disabled = policy;
    disabled.restart_on_boot = false;
    store.set_process_policy(&project, &disabled).unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let report = supervisor.reconcile().await.unwrap();
    assert_eq!(report.restart_blocked, 1, "report={report:?}");
    let blocked = supervisor.get(&session, &row.id).unwrap();
    assert_eq!(blocked.state, "blocked");
    assert_eq!(
        blocked.restart_blocked_reason.as_deref(),
        Some(RESTART_BLOCKED_POLICY_OFF)
    );
    let _ = data;
}

#[tokio::test]
async fn concurrent_starts_respect_the_session_process_cap() {
    let (worktree, data, store, project, session) = setup();
    let mut policy = restart_policy(1);
    policy.max_processes = 2;
    store.set_process_policy(&project, &policy).unwrap();
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let mut handles = Vec::new();
    for _ in 0..5 {
        let supervisor = Arc::clone(&supervisor);
        let context = context.clone();
        let session = session.clone();
        handles.push(tokio::spawn(async move {
            supervisor
                .start(
                    &session,
                    &context,
                    &StartSpec {
                        command: "sleep 20".to_string(),
                        ..StartSpec::default()
                    },
                )
                .await
        }));
    }
    let mut started = Vec::new();
    let mut limit_errors = 0;
    for handle in handles {
        match handle.await.unwrap() {
            Ok(row) => started.push(row),
            Err(error) => {
                assert!(
                    error.to_string().contains("process limit"),
                    "unexpected error: {error}"
                );
                limit_errors += 1;
            }
        }
    }
    assert_eq!(started.len(), 2, "cap must admit exactly two processes");
    assert_eq!(limit_errors, 3);
    assert_eq!(supervisor.active_count(&session).unwrap(), 2);
    for row in started {
        supervisor
            .stop(&session, &row.id, Some("KILL"), Some(1), "cleanup")
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn start_failure_after_spawn_kills_child_and_cleans_up() {
    let (worktree, data, store, project, session) = setup();
    let _ = project;
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    supervisor
        .fail_next_started_update
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let context = context(worktree.path(), data.path(), &store, &session);
    let error = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "echo $$ > shell.pid; sleep 30".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("injected process.started update failure")
            || error
                .to_string()
                .contains("recording supervised-process start failed"),
        "{error}"
    );
    let pid_file = worktree.path().join("shell.pid");
    let deadline = Instant::now() + Duration::from_secs(2);
    while !pid_file.is_file() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if let Ok(text) = std::fs::read_to_string(&pid_file)
        && let Ok(pid) = text.trim().parse::<i32>()
    {
        assert!(!process_alive(pid), "spawned shell {pid} survived cleanup");
    }
    assert_eq!(supervisor.active_count(&session).unwrap(), 0);
    let rows = supervisor.list(&session, true, 10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, "lost");
    let output_dir = Path::new(&rows[0].output_path)
        .parent()
        .map(Path::to_path_buf);
    if let Some(dir) = output_dir {
        assert!(!dir.exists(), "orphan output dir {} kept", dir.display());
    }
}

#[tokio::test]
async fn natural_exit_terminates_background_descendants() {
    let (worktree, data, store, project, session) = setup();
    let _ = project;
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let context = context(worktree.path(), data.path(), &store, &session);
    let row = supervisor
        .start(
            &session,
            &context,
            &StartSpec {
                command: "sleep 30 & echo $! > child.pid".to_string(),
                ..StartSpec::default()
            },
        )
        .await
        .unwrap();
    let pid_file = worktree.path().join("child.pid");
    let deadline = Instant::now() + Duration::from_secs(2);
    while !pid_file.is_file() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let child_pid = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    let exited = wait_for_state(
        &supervisor,
        &session,
        &row.id,
        "exited",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(exited.exit_code, Some(0));
    let deadline = Instant::now() + Duration::from_secs(2);
    while process_alive(child_pid) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        !process_alive(child_pid),
        "background descendant {child_pid} survived after the tracked shell exited"
    );
}

#[tokio::test]
async fn restart_output_tracker_starts_at_existing_file_length() {
    let (worktree, data, store, project, session) = setup();
    let _ = project;
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let id = "psup_tracker";
    let dir = data.path().join("processes").join(&session).join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let output_path = dir.join("output.log");
    std::fs::write(&output_path, "old1\nold2\n").unwrap();
    let child = tokio::process::Command::new("/bin/sh")
        .args(["-c", "sleep 20"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let child_pid = child.id().unwrap() as i32;
    let mut row = fake_row(
        &session,
        worktree.path(),
        id,
        "running",
        Some(child_pid as i64),
    );
    row.output_path = output_path.to_string_lossy().to_string();
    row.output_bytes = 10;
    row.output_lines = 2;
    row.total_output_bytes = 10;
    supervisor.install_child(row.clone(), child);
    {
        let trackers = supervisor.output_trackers.lock().unwrap();
        let tracker = trackers.get(&row.id).unwrap();
        assert_eq!(tracker.offset, 10);
        assert_eq!(tracker.lines, 2);
        assert_eq!(tracker.total_bytes, 10);
    }
    {
        use std::io::Write as _;
        let mut file = OpenOptions::new().append(true).open(&output_path).unwrap();
        file.write_all(b"new1\n").unwrap();
    }
    supervisor.refresh_output(&mut row, Duration::ZERO).await;
    assert_eq!(row.output_bytes, 15);
    assert_eq!(
        row.output_lines, 3,
        "existing lines must not be double-counted"
    );
    assert_eq!(row.total_output_bytes, 15);
    assert_eq!(row.output_rotations, 0);
    let _ = kill_group(Some(child_pid), libc::SIGKILL);
}

#[tokio::test]
async fn respawn_rejects_output_path_outside_managed_root() {
    let (worktree, data, store, project, session) = setup();
    let _ = project;
    let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
    let mut row = fake_row(
        &session,
        worktree.path(),
        "psup_bad_path",
        "running",
        Some(999_999),
    );
    let env_path = supervisor.process_env_path(&session, &row.id);
    std::fs::create_dir_all(env_path.parent().unwrap()).unwrap();
    write_process_env_file(&env_path, &BTreeMap::new()).unwrap();
    let outside = TempDir::new().unwrap();
    let escape_dir = outside.path().join("escape");
    row.output_path = escape_dir.join("output.log").to_string_lossy().to_string();
    let (reason, message) = supervisor.respawn_boot_row(&row).await.unwrap_err();
    assert_eq!(reason, RESTART_BLOCKED_START);
    assert!(
        message.contains("outside the managed process root"),
        "{message}"
    );
    assert!(
        !escape_dir.exists(),
        "respawn created an out-of-tree directory"
    );
    let _ = data;
}
