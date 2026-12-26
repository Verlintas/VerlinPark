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
    std::fs::write(path.join("README.md"), "gui session\n").unwrap();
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

fn manager() -> (ComputerManager, TempDir) {
    let data = TempDir::new().unwrap();
    (ComputerManager::new(data.path().to_path_buf()), data)
}

fn target<'a>(session: &'a str, worktree: &'a Path) -> ComputerTarget<'a> {
    ComputerTarget {
        session_id: session,
        worktree,
        agent_id: "agent-1",
        agent_name: "Agent One",
        task_id: None,
    }
}

fn spawn_count(path: &Path) -> usize {
    std::fs::read_to_string(format!("{}.spawns", path.display()))
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

fn request_log(path: &Path) -> Vec<String> {
    std::fs::read_to_string(format!("{}.requests", path.display()))
        .map(|text| text.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

#[tokio::test]
async fn status_cache_avoids_spawning_a_helper_per_refresh() {
    let data = TempDir::new().unwrap();
    let helper_path = data.path().join("fake-status-cache-helper.sh");
    write_script(
        &helper_path,
        r#"#!/bin/sh
echo spawn >> "$0.spawns"
printf '{"event":"ready","version":"1","pid":%s}\n' "$$"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"action":"permissions"'*)
      printf '{"id":"%s","ok":true,"result":{"accessibility_trusted":true,"screen_recording":true,"detail":"ok"}}\n' "$id"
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
    let manager = ComputerManager::with_helper(data.path().to_path_buf(), helper_path.clone());
    let policy = vp_protocol::types::GuiPolicy {
        status_ttl_secs: 60,
        ..Default::default()
    };
    let first = manager.status(&policy, false).await;
    assert!(first.permissions_checked);
    assert!(!first.cached);
    assert_eq!(first.grace_secs, policy.grace_secs);
    assert_eq!(first.wait_ms, policy.wait_ms);
    assert_eq!(spawn_count(&helper_path), 1);

    let cached = manager.status(&policy, false).await;
    assert!(cached.cached);
    assert!(cached.cache_age_ms.is_some());
    assert!(cached.permissions_checked);
    assert_eq!(spawn_count(&helper_path), 1);

    let refreshed = manager.status(&policy, true).await;
    assert!(!refreshed.cached);
    assert_eq!(spawn_count(&helper_path), 2);
}

#[tokio::test]
async fn warm_helper_survives_lease_grace_release_and_reacquires() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let helper_path = data.path().join("fake-warm-helper.sh");
    write_script(
        &helper_path,
        r#"#!/bin/sh
echo spawn >> "$0.spawns"
printf '{"event":"ready","version":"1","pid":%s}\n' "$$"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"action":"apps"'*)
      printf '{"id":"%s","ok":true,"result":{"apps":[{"name":"Fake","pid":1,"frontmost":true}],"count":1}}\n' "$id"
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
            Some("warm helper".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id, "warm".into(), None)
        .await
        .unwrap();
    let worktree = PathBuf::from(session.worktree.clone().unwrap());
    let manager = ComputerManager::with_helper(data.path().to_path_buf(), helper_path.clone());
    let target = ComputerTarget {
        session_id: &session.id,
        worktree: &worktree,
        agent_id: "agent-1",
        agent_name: "Agent One",
        task_id: None,
    };
    let first = manager
        .action(&engine, &target, json!({"action": "apps"}))
        .await
        .unwrap();
    assert!(!first.is_error, "{}", first.content);
    assert_eq!(spawn_count(&helper_path), 1);
    assert_eq!(manager.warm_helpers(), 1);
    assert_eq!(engine.list_computer_leases().await.unwrap().len(), 1);
    assert!(engine.gui_end_session(&session.id, "test_release").await);
    assert!(engine.list_computer_leases().await.unwrap().is_empty());
    assert_eq!(manager.warm_helpers(), 1);
    assert_eq!(spawn_count(&helper_path), 1);

    let second = manager
        .action(&engine, &target, json!({"action": "apps"}))
        .await
        .unwrap();
    assert!(!second.is_error, "{}", second.content);
    assert_eq!(spawn_count(&helper_path), 1);
    assert_eq!(engine.list_computer_leases().await.unwrap().len(), 1);
    let closed = manager
        .action(&engine, &target, json!({"action": "close"}))
        .await
        .unwrap();
    assert!(!closed.is_error);
    assert!(engine.list_computer_leases().await.unwrap().is_empty());
    assert_eq!(manager.warm_helpers(), 0);
}

#[tokio::test]
async fn crashed_helper_is_removed_and_respawned() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let helper_path = data.path().join("fake-crash-helper.sh");
    write_script(
        &helper_path,
        r#"#!/bin/sh
echo spawn >> "$0.spawns"
printf '{"event":"ready","version":"1","pid":%s}\n' "$$"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"action":"apps"'*)
      printf '{"id":"%s","ok":true,"result":{"apps":[],"count":0}}\n' "$id"
      exit 0
      ;;
    *'"action":"close"'*)
      printf '{"id":"%s","ok":true,"result":{"closed":true}}\n' "$id"
      exit 0
      ;;
  esac
done
"#,
    );
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some("crash helper".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id, "crash".into(), None)
        .await
        .unwrap();
    let worktree = PathBuf::from(session.worktree.clone().unwrap());
    let manager = ComputerManager::with_helper(data.path().to_path_buf(), helper_path.clone());
    let target = ComputerTarget {
        session_id: &session.id,
        worktree: &worktree,
        agent_id: "agent-1",
        agent_name: "Agent One",
        task_id: None,
    };
    let first = manager
        .action(&engine, &target, json!({"action": "apps"}))
        .await
        .unwrap();
    assert!(!first.is_error, "{}", first.content);
    tokio::time::sleep(Duration::from_millis(80)).await;
    let second = manager
        .action(&engine, &target, json!({"action": "apps"}))
        .await
        .unwrap();
    assert!(!second.is_error, "{}", second.content);
    assert_eq!(spawn_count(&helper_path), 2);
    assert_eq!(manager.warm_helpers(), 1);
}

#[tokio::test]
async fn stale_ref_error_is_structured_and_never_auto_retried() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let helper_path = data.path().join("fake-stale-helper.sh");
    write_script(
        &helper_path,
        r#"#!/bin/sh
printf '{"event":"ready","version":"1","pid":%s}\n' "$$"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"action":"click"'*)
      echo click >> "$0.clicks"
      printf '{"id":"%s","ok":false,"error":{"code":"STALE_REF","message":"ref is from generation 3","details":{"snapshot_generation":7,"hint":"take a fresh snapshot","auto_retry":false}}}\n' "$id"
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
            Some("stale".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id, "stale".into(), None)
        .await
        .unwrap();
    let worktree = PathBuf::from(session.worktree.clone().unwrap());
    let manager = ComputerManager::with_helper(data.path().to_path_buf(), helper_path.clone());
    let target = ComputerTarget {
        session_id: &session.id,
        worktree: &worktree,
        agent_id: "agent-1",
        agent_name: "Agent One",
        task_id: None,
    };
    let output = manager
        .action(
            &engine,
            &target,
            json!({"action": "click", "ref": "ax-00000003-0123456789abcdef"}),
        )
        .await
        .unwrap();
    assert!(output.is_error);
    let structured = output.structured.as_ref().unwrap();
    assert_eq!(structured["code"], "STALE_REF");
    assert_eq!(structured["snapshot_generation"], 7);
    assert_eq!(structured["auto_retry"], false);
    assert_eq!(structured["fresh_snapshot_required"], true);
    assert!(
        structured["hint"]
            .as_str()
            .unwrap()
            .contains("fresh snapshot")
    );
    assert_eq!(
        std::fs::read_to_string(format!("{}.clicks", helper_path.display()))
            .unwrap()
            .lines()
            .count(),
        1,
        "the daemon must not retry a stale-ref input action"
    );
    let timeline = engine.gui_timeline(Some(&session.id), 10).await.unwrap();
    assert_eq!(timeline.len(), 1);
    assert_eq!(timeline[0].action, "click");
    assert_eq!(timeline[0].error_code.as_deref(), Some("STALE_REF"));
}

#[tokio::test]
async fn sensitive_policy_and_target_metadata_reach_the_helper() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let helper_path = data.path().join("fake-sensitive-helper.sh");
    write_script(
        &helper_path,
        r#"#!/bin/sh
printf '{"event":"ready","version":"1","pid":%s}\n' "$$"
while IFS= read -r line; do
  echo "$line" >> "$0.requests"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"action":"snapshot"'*)
      printf '{"id":"%s","ok":true,"result":{"app":"System Settings","bundle_id":"com.apple.systempreferences","pid":1,"window_title":"Privacy & Security","tree":{"ref":"ax-00000001-1111111111111111","role":"AXWindow","title":"Privacy & Security","children":[]},"snapshot_generation":1,"generation":1,"truncated":false,"target":{"app":"System Settings","bundle_id":"com.apple.systempreferences","window_title":"Privacy & Security","sensitive":true}}}\n' "$id"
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
            Some("sensitive".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id.clone(), "sensitive".into(), None)
        .await
        .unwrap();
    let worktree = PathBuf::from(session.worktree.clone().unwrap());
    let manager = ComputerManager::with_helper(data.path().to_path_buf(), helper_path.clone());
    let target = ComputerTarget {
        session_id: &session.id,
        worktree: &worktree,
        agent_id: "agent-1",
        agent_name: "Agent One",
        task_id: None,
    };
    let output = manager
        .action(
            &engine,
            &target,
            json!({
                "action": "snapshot",
                "bundle_id": "com.apple.systempreferences",
                "window_title": "Privacy & Security"
            }),
        )
        .await
        .unwrap();
    assert!(!output.is_error, "{}", output.content);
    let structured = output.structured.as_ref().unwrap();
    assert_eq!(structured["snapshot_generation"], 1);
    assert_eq!(structured["stale_ref_policy"], "reject_without_retry");
    let requests = request_log(&helper_path);
    let snapshot_request = requests
        .iter()
        .find(|line| line.contains("\"action\":\"snapshot\""))
        .expect("snapshot request");
    assert!(snapshot_request.contains("\"sensitive_mode\":\"deny\""));
    assert!(snapshot_request.contains("\"sensitive_ack\":true"));
    assert!(snapshot_request.contains("com.apple.securityagent"));
    assert!(snapshot_request.contains("system settings"));
    let timeline = engine.gui_timeline(Some(&session.id), 10).await.unwrap();
    assert_eq!(timeline.len(), 1);
    assert!(timeline[0].sensitive_target);
    assert!(timeline[0].target_window.is_none());
    assert_eq!(timeline[0].snapshot_generation, 1);
    assert_eq!(
        timeline[0].target_bundle_id.as_deref(),
        Some("com.apple.systempreferences")
    );
    let _ = project;
}

#[tokio::test]
async fn status_cache_also_caches_a_helper_start_failure() {
    let data = TempDir::new().unwrap();
    let helper_path = data.path().join("fake-broken-status-helper.sh");
    write_script(
        &helper_path,
        "#!/bin/sh\necho spawn >> \"$0.spawns\"\nexit 7\n",
    );
    let manager = ComputerManager::with_helper(data.path().to_path_buf(), helper_path.clone());
    let policy = vp_protocol::types::GuiPolicy {
        status_ttl_secs: 60,
        ..Default::default()
    };
    let first = manager.status(&policy, false).await;
    assert!(first.helper_available);
    assert!(first.permissions.is_none());
    assert!(!first.cached);
    assert!(
        first
            .error
            .as_deref()
            .unwrap_or("")
            .contains("did not become ready")
    );
    let second = manager.status(&policy, false).await;
    assert!(second.cached);
    assert!(
        second
            .error
            .as_deref()
            .unwrap_or("")
            .contains("did not become ready")
    );
    assert_eq!(spawn_count(&helper_path), 1);
}

#[tokio::test]
async fn concurrent_status_refreshes_share_one_helper_spawn() {
    let data = TempDir::new().unwrap();
    let helper_path = data.path().join("fake-concurrent-status-helper.sh");
    write_script(
        &helper_path,
        r#"#!/bin/sh
echo spawn >> "$0.spawns"
printf '{"event":"ready","version":"1","pid":%s}\n' "$$"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"action":"permissions"'*)
      printf '{"id":"%s","ok":true,"result":{"accessibility_trusted":true,"screen_recording":false}}\n' "$id"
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
    let manager = Arc::new(ComputerManager::with_helper(
        data.path().to_path_buf(),
        helper_path.clone(),
    ));
    let policy = vp_protocol::types::GuiPolicy {
        status_ttl_secs: 60,
        ..Default::default()
    };
    let mut tasks = Vec::new();
    for _ in 0..6 {
        let manager = manager.clone();
        let policy = policy.clone();
        tasks.push(tokio::spawn(
            async move { manager.status(&policy, false).await },
        ));
    }
    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await.unwrap());
    }
    assert_eq!(spawn_count(&helper_path), 1);
    assert!(results.iter().all(|status| status.permissions_checked));
    assert!(results.iter().any(|status| !status.cached));
    assert_eq!(results.iter().filter(|status| status.cached).count(), 5);
}

#[test]
fn generation_bearing_refs_parse_but_invalid_forms_do_not() {
    assert!(validate_ref("ax-00000007-0123456789abcdef").is_ok());
    assert_eq!(ref_generation("ax-00000007-0123456789abcdef"), Some(7));
    assert_eq!(ref_generation("ax-0123456789abcdef"), None);
    assert!(validate_ref("ax-0000000-0123456789abcdef").is_err());
    assert!(validate_ref("ax-00000007-0123456789abcdeg").is_err());
    assert!(validate_ref("ax-00000007-0123456789abcd").is_err());
    assert!(validate_ref("ax-00000007-0123456789abcdef00").is_ok());
    assert!(ref_generation("not-a-ref").is_none());
}

#[tokio::test]
async fn close_without_a_warm_helper_still_releases_the_gui_lease() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some("close lease".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id, "close".into(), None)
        .await
        .unwrap();
    let worktree = PathBuf::from(session.worktree.clone().unwrap());
    let manager = ComputerManager::new(data.path().to_path_buf());
    let policy = vp_protocol::types::GuiPolicy::default();
    let ticket = engine
        .gui_begin_action_with_policy(&policy, GuiSurface::Computer, &session.id, "agent", "Agent")
        .await
        .unwrap();
    assert!(matches!(ticket, GuiAcquire::Acquired(_)));
    assert_eq!(engine.list_computer_leases().await.unwrap().len(), 1);
    let output = manager
        .action(
            &engine,
            &ComputerTarget {
                session_id: &session.id,
                worktree: &worktree,
                agent_id: "agent",
                agent_name: "Agent",
                task_id: None,
            },
            json!({"action": "close"}),
        )
        .await
        .unwrap();
    assert!(!output.is_error);
    assert_eq!(output.structured.as_ref().unwrap()["closed"], false);
    assert!(engine.list_computer_leases().await.unwrap().is_empty());
}

#[tokio::test]
async fn gui_busy_includes_holder_and_retry_hint() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some("busy".into()),
        )
        .await
        .unwrap();
    let first = engine
        .create_session(project.id.clone(), "holder".into(), None)
        .await
        .unwrap();
    let second = engine
        .create_session(project.id, "waiter".into(), None)
        .await
        .unwrap();
    let policy = vp_protocol::types::GuiPolicy {
        grace_secs: 30,
        wait_ms: 100,
        ..Default::default()
    };
    let held = engine
        .gui_begin_action_with_policy(&policy, GuiSurface::Computer, &first.id, "a", "Agent A")
        .await
        .unwrap();
    assert!(matches!(held, GuiAcquire::Acquired(_)));
    let output = engine
        .computers
        .action(
            &engine,
            &ComputerTarget {
                session_id: &second.id,
                worktree: Path::new("/tmp/missing-worktree"),
                agent_id: "b",
                agent_name: "Agent B",
                task_id: None,
            },
            json!({"action": "apps"}),
        )
        .await
        .unwrap();
    assert!(output.is_error);
    let structured = output.structured.as_ref().unwrap();
    assert_eq!(structured["code"], "GUI_BUSY");
    assert_eq!(structured["holder"]["session_id"], first.id);
    assert!(structured["retry_after_ms"].as_u64().unwrap() > 0);
    assert_eq!(structured["lease_surface"], "gui");
}

#[test]
fn displays_action_and_screenshot_display_selectors_are_bounded() {
    assert_eq!(
        normalize_action(&json!({"action": "displays"})).unwrap(),
        "displays"
    );
    let (manager, _data) = manager();
    let target = target("ses", Path::new("/tmp/worktree"));
    let params = manager
        .params_for(
            "screenshot",
            &target,
            &json!({
                "target": "screen",
                "display_index": 2,
                "display_id": 7,
                "max_width": 800,
                "max_height": 600
            }),
        )
        .unwrap();
    assert_eq!(params["display_index"], 2);
    assert_eq!(params["display_id"], 7);
    assert_eq!(params["target"], "screen");
    assert!(
        manager
            .params_for("screenshot", &target, &json!({"display_index": 16}))
            .is_err()
    );
    assert!(
        manager
            .params_for("screenshot", &target, &json!({"display_id": 0}))
            .is_err()
    );
    assert_eq!(
        manager.params_for("displays", &target, &json!({})).unwrap(),
        json!({})
    );
}

#[tokio::test]
async fn manager_renders_displays_with_a_bound() {
    let data = TempDir::new().unwrap();
    let worktree = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let target = target("ses", worktree.path());
    let displays = (0..20)
        .map(|index| {
            json!({
                "index": index,
                "id": index + 1,
                "width": 1920,
                "height": 1080,
                "name": format!("Display {index}"),
                "main": index == 0
            })
        })
        .collect::<Vec<_>>();
    let output = manager
        .render(
            &engine,
            "displays".to_string(),
            &json!({"displays": displays}),
            &target,
            &json!({}),
        )
        .await
        .unwrap();
    assert!(!output.is_error);
    assert!(
        output
            .content
            .contains("[0] id 1 1920x1080 *main Display 0")
    );
    let structured = output.structured.as_ref().unwrap();
    assert_eq!(structured["count"], 16);
    assert_eq!(structured["truncated"], true);
    assert_eq!(structured["displays"].as_array().unwrap().len(), 16);
}

#[tokio::test]
async fn wait_results_report_the_observation_path() {
    let data = TempDir::new().unwrap();
    let worktree = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let target = target("ses", worktree.path());
    let output = manager
        .render(
            &engine,
            "wait".to_string(),
            &json!({"matched": true, "elapsed_ms": 42, "observed_by": "ax_observer"}),
            &target,
            &json!({}),
        )
        .await
        .unwrap();
    assert!(!output.is_error);
    assert_eq!(
        output.structured.as_ref().unwrap()["result"]["observed_by"],
        "ax_observer"
    );

    let timeout = manager
        .render(
            &engine,
            "wait".to_string(),
            &json!({"matched": false}),
            &target,
            &json!({}),
        )
        .await;
    // The renderer treats a helper success frame as a match; the helper
    // returns TIMEOUT instead. This asserts the render path stays bounded.
    assert!(timeout.is_ok());
}
