use super::*;
use std::process::Command;
use tempfile::TempDir;
use vp_store::Store;

fn init_repo(path: &Path) {
    let status = Command::new("git")
        .args(["init", "-b", "main"])
        .current_dir(path)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::write(path.join("README.md"), "computer lock\n").unwrap();
    let status = Command::new("git")
        .args(["add", "."])
        .current_dir(path)
        .status()
        .unwrap();
    assert!(status.success());
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-m",
            "init",
        ])
        .current_dir(path)
        .status()
        .unwrap();
    assert!(status.success());
}

fn write_script(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn preemption_interrupts_waiting_for_the_helpers_mutex() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let helper_path = data.path().join("fake-lock-computer-helper.sh");
    write_script(
        &helper_path,
        r#"#!/bin/sh
printf '{"event":"ready","version":"1","pid":%s}\n' "$$"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"action":"apps"'*)
      printf '{"id":"%s","ok":true,"result":{"apps":[],"count":0,"truncated":false}}\n' "$id"
      ;;
    *'"action":"close"'*)
      printf '{"id":"%s","ok":true,"result":{"closed":true}}\n' "$id"
      exit 0
      ;;
    *)
      printf '{"id":"%s","ok":true,"result":{}}\n' "$id"
      ;;
  esac
done
"#,
    );
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some("computer lock".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id, "lock".into(), None)
        .await
        .unwrap();
    let worktree = PathBuf::from(session.worktree.clone().unwrap());
    let manager = ComputerManager::with_helper(data.path().to_path_buf(), helper_path);
    let target = ComputerTarget {
        session_id: &session.id,
        worktree: &worktree,
        agent_id: "agent",
        agent_name: "Agent",
        task_id: None,
    };
    let first = manager
        .action(&engine, &target, json!({"action": "apps"}))
        .await
        .unwrap();
    assert!(!first.is_error, "{}", first.content);
    engine.gui_end_session(&session.id, "test_reset").await;
    let key = helper_key(&target);
    let helper = manager
        .helpers
        .lock()
        .ok()
        .and_then(|map| map.get(&key).cloned())
        .expect("warm helper");
    let guard = helper.lock().await;

    let token = crate::preemption::Token::disabled();
    let trigger = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        trigger.trigger(
            crate::preemption::Reason::Explicit,
            crate::preemption::Phase::Tool,
            true,
        );
    });
    let started = std::time::Instant::now();
    let output = crate::preemption::scope_token(token, async {
        manager
            .action(&engine, &target, json!({"action": "apps"}))
            .await
    })
    .await
    .unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "preemption waited for the helper mutex: {elapsed:?}"
    );
    assert!(output.is_error, "{}", output.content);
    let snapshot = crate::preemption::output_snapshot(&output).expect("typed preemption");
    assert_eq!(snapshot.reason, crate::preemption::Reason::Explicit);
    assert_eq!(snapshot.phase, crate::preemption::Phase::Tool);
    assert_eq!(manager.warm_helpers(), 1);
    assert!(
        engine.list_computer_leases().await.unwrap().is_empty(),
        "preempted waiter must release the GUI lease"
    );
    drop(guard);
    assert!(helper.try_lock().is_ok());
    manager.stop_session(&session.id).await;
}
