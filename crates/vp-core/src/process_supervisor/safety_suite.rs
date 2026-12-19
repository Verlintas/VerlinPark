use super::*;

#[cfg(test)]
mod supervisor_safety_tests {
    use super::*;
    use tempfile::TempDir;
    use vp_store::Store;

    fn setup() -> (TempDir, TempDir, Store, String) {
        let worktree = TempDir::new().unwrap();
        std::fs::create_dir_all(worktree.path().join("home")).unwrap();
        std::fs::create_dir_all(worktree.path().join("sub")).unwrap();
        let data = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(worktree.path().to_str().unwrap(), None)
            .unwrap();
        let session = store.create_session(&project.id, "safety").unwrap();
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

    async fn terminal(supervisor: &ProcessSupervisor, session: &str, id: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !is_terminal(&supervisor.get(session, id).unwrap().state) {
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test]
    async fn cwd_is_worktree_relative_and_survives_replay() {
        let (worktree, data, store, session) = setup();
        let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
        let context = context(worktree.path(), data.path(), &store, &session);
        let row = supervisor
            .start(
                &session,
                &context,
                &StartSpec {
                    command: "pwd".to_string(),
                    cwd: Some("sub".to_string()),
                    ..StartSpec::default()
                },
            )
            .await
            .unwrap();
        terminal(&supervisor, &session, &row.id).await;
        let expected = worktree.path().join("sub").canonicalize().unwrap();
        assert_eq!(row.cwd, expected.to_string_lossy());
        let logs = supervisor
            .read_logs(&session, &row.id, None, None, None, true)
            .unwrap();
        assert!(logs.content.contains(expected.to_string_lossy().as_ref()));
        let events = store.list_all_events(&session).unwrap();
        let replayed = processes_from_events(&events).unwrap();
        assert_eq!(replayed.len(), 1);
        assert_eq!(replayed[0].cwd, row.cwd);
    }

    #[tokio::test]
    async fn log_reads_ignore_paths_outside_the_managed_root() {
        let (worktree, _data, store, session) = setup();
        let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
        let outside = TempDir::new().unwrap();
        let secret = outside.path().join("secret.log");
        std::fs::write(&secret, "do-not-read").unwrap();
        let mut row = fake_stopped_row(&session, worktree.path(), "psup_outside");
        row.output_path = secret.to_string_lossy().to_string();
        store
            .insert_supervised_process_with_event(&session, &row, PROCESS_STARTED_EVENT)
            .unwrap();
        let result = supervisor
            .read_logs(&session, &row.id, None, None, None, true)
            .unwrap();
        assert!(result.content.is_empty());
        assert_eq!(result.state, "stopped");
    }

    fn fake_stopped_row(session: &str, root: &Path, id: &str) -> SupervisedProcess {
        SupervisedProcess {
            id: id.to_string(),
            session_id: session.to_string(),
            name: "fake".to_string(),
            command: "sleep 1".to_string(),
            argv: vec!["/bin/sh".into(), "-c".into(), "sleep 1".into()],
            cwd: root.to_string_lossy().to_string(),
            worktree: root.to_string_lossy().to_string(),
            env_hash: "env".to_string(),
            command_hash: "command".to_string(),
            state: "stopped".to_string(),
            pid: None,
            pgid: None,
            nonce: "nonce".to_string(),
            started_at: vp_protocol::now_rfc3339(),
            process_started_at: None,
            heartbeat_at: vp_protocol::now_rfc3339(),
            finished_at: Some(vp_protocol::now_rfc3339()),
            exit_code: Some(0),
            signal: Some(15),
            output_path: String::new(),
            output_bytes: 0,
            output_lines: 0,
            total_output_bytes: 0,
            output_rotations: 0,
            max_output_bytes: 1_048_576,
            max_output_lines: 20_000,
            owner_instance: "dead:1".to_string(),
            retention_deadline: Some("2099-01-01T00:00:00Z".to_string()),
            idle_ttl_secs: 3_600,
            last_access_at: vp_protocol::now_rfc3339(),
            restart_attempts: 0,
            restart_blocked_reason: None,
            detail: None,
        }
    }

    #[tokio::test]
    async fn stop_refuses_an_unverified_unknown_row() {
        let (worktree, _data, store, session) = setup();
        let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 10"])
            .spawn()
            .unwrap();
        let pid = child.id() as i64;
        let mut row = fake_stopped_row(&session, worktree.path(), "psup_unknown_stop");
        row.state = "unknown".to_string();
        row.pid = Some(pid);
        row.pgid = Some(pid);
        row.process_started_at = process_start_time(pid as i32);
        row.nonce = "wrong".to_string();
        store
            .insert_supervised_process_with_event(&session, &row, PROCESS_STARTED_EVENT)
            .unwrap();
        let error = supervisor
            .stop(&session, &row.id, Some("TERM"), Some(1), "should refuse")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("refusing to signal"), "{error}");
        assert!(process_alive(pid as i32));
        let _ = child.kill();
        let _ = child.wait();
    }

    #[tokio::test]
    async fn stop_on_a_terminal_row_is_a_noop() {
        let (worktree, _data, store, session) = setup();
        let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
        let row = fake_stopped_row(&session, worktree.path(), "psup_terminal");
        store
            .insert_supervised_process_with_event(&session, &row, PROCESS_STARTED_EVENT)
            .unwrap();
        let result = supervisor
            .stop(&session, &row.id, Some("KILL"), Some(1), "noop")
            .await
            .unwrap();
        assert_eq!(result.process.state, "stopped");
        assert_eq!(result.waited_ms, 0);
        assert!(!result.forced || row.signal == Some(libc::SIGKILL));
    }

    #[tokio::test]
    async fn start_time_and_command_hash_mismatches_are_not_adopted() {
        let (worktree, _data, _store, session) = setup();
        let mut child = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "sleep 10\nexit $?",
                "sh",
                "--verlinpark-nonce=expected",
                "--verlinpark-command-hash=expected-hash",
            ])
            .spawn()
            .unwrap();
        let pid = child.id() as i64;
        let start = process_start_time(pid as i32);
        let mut row = fake_stopped_row(&session, worktree.path(), "psup_evidence");
        row.state = "running".to_string();
        row.pid = Some(pid);
        row.pgid = Some(pid);
        row.nonce = "expected".to_string();
        row.command_hash = "expected-hash".to_string();
        row.process_started_at = start.clone();
        assert_eq!(identity_state(&row), "match");
        row.process_started_at = Some("Thu Jan 1 00:00:00 1970".to_string());
        assert_eq!(identity_state(&row), "pid_reused");
        row.process_started_at = start;
        row.command_hash = "other-hash".to_string();
        assert_eq!(identity_state(&row), "partial");
        row.command_hash = "expected-hash".to_string();
        row.nonce = "other-nonce".to_string();
        assert_eq!(identity_state(&row), "partial");
        let _ = child.kill();
        let _ = child.wait();
    }

    #[tokio::test]
    async fn output_line_cap_rotates_and_reports_retained_lines() {
        let (worktree, data, store, session) = setup();
        let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
        let context = context(worktree.path(), data.path(), &store, &session);
        let row = supervisor
            .start(
                &session,
                &context,
                &StartSpec {
                    command: "i=0; while [ $i -lt 1500 ]; do echo L$i; i=$((i+1)); done"
                        .to_string(),
                    max_output_bytes: 1_048_576,
                    max_output_lines: 200,
                    ..StartSpec::default()
                },
            )
            .await
            .unwrap();
        terminal(&supervisor, &session, &row.id).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let row = supervisor.get(&session, &row.id).unwrap();
        assert!(row.output_rotations >= 1);
        assert!(row.output_lines <= 200 + 64, "lines={}", row.output_lines);
        let page = supervisor
            .read_logs(&session, &row.id, None, None, Some(25), true)
            .unwrap();
        assert!(page.content.lines().count() <= 26);
    }

    #[tokio::test]
    async fn terminal_rows_do_not_count_toward_the_active_cap() {
        let (worktree, data, store, session) = setup();
        let supervisor = Arc::new(ProcessSupervisor::new(store.clone()));
        let context = context(worktree.path(), data.path(), &store, &session);
        let mut rows = Vec::new();
        for index in 0..MAX_PROCESSES_PER_SESSION {
            rows.push(
                supervisor
                    .start(
                        &session,
                        &context,
                        &StartSpec {
                            command: format!("true # {index}"),
                            ..StartSpec::default()
                        },
                    )
                    .await
                    .unwrap(),
            );
        }
        for row in &rows {
            terminal(&supervisor, &session, &row.id).await;
        }
        assert_eq!(supervisor.active_count(&session).unwrap(), 0);
        let next = supervisor
            .start(
                &session,
                &context,
                &StartSpec {
                    command: "true".to_string(),
                    ..StartSpec::default()
                },
            )
            .await
            .unwrap();
        terminal(&supervisor, &session, &next.id).await;
    }
}
