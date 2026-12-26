use super::*;

#[test]
fn status_line_reports_restarting_and_blocked_buckets() {
    let status = ProcessSupervisorStatus {
        instance: "test".to_string(),
        running: 1,
        starting: 0,
        unknown: 0,
        exited: 0,
        stopped: 0,
        lost: 0,
        restarting: 2,
        blocked: 3,
        output_bytes: 0,
    };
    let line = status_line(&status);
    assert!(line.contains("2 restarting"));
    assert!(line.contains("3 blocked"));
}

#[test]
fn process_summary_is_secret_free_and_includes_restart_state() {
    let row = SupervisedProcess {
        id: "psup_summary".to_string(),
        session_id: "ses_summary".to_string(),
        name: "summary".to_string(),
        command: "sleep 30".to_string(),
        argv: vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()],
        cwd: "/tmp".to_string(),
        worktree: "/tmp".to_string(),
        env_hash: "env".to_string(),
        command_hash: "command".to_string(),
        state: "blocked".to_string(),
        pid: None,
        pgid: None,
        nonce: "nonce".to_string(),
        started_at: "2026-11-12T00:00:00Z".to_string(),
        process_started_at: None,
        heartbeat_at: "2026-11-12T00:00:01Z".to_string(),
        finished_at: Some("2026-11-12T00:00:02Z".to_string()),
        exit_code: None,
        signal: None,
        output_path: String::new(),
        output_bytes: 0,
        output_lines: 0,
        total_output_bytes: 0,
        output_rotations: 0,
        max_output_bytes: 1_048_576,
        max_output_lines: 20_000,
        owner_instance: "test:1".to_string(),
        retention_deadline: None,
        idle_ttl_secs: 3_600,
        last_access_at: "2026-11-12T00:00:01Z".to_string(),
        restart_attempts: 3,
        restart_blocked_reason: Some(RESTART_BLOCKED_ATTEMPTS.to_string()),
        detail: Some("attempts exhausted".to_string()),
    };
    let value = process_summary(&row);
    assert_eq!(value["restart_attempts"], serde_json::json!(3));
    assert_eq!(
        value["restart_blocked_reason"],
        serde_json::json!(RESTART_BLOCKED_ATTEMPTS)
    );
    assert!(!value.to_string().contains("nonce"));
}
