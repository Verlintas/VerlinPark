use super::*;
use std::os::unix::fs::PermissionsExt;
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;
use vp_store::Store;

fn target<'a>(session: &'a str, worktree: &'a Path) -> ComputerTarget<'a> {
    ComputerTarget {
        session_id: session,
        worktree,
        agent_id: "agent-1",
        agent_name: "Agent One",
        task_id: None,
    }
}

fn manager() -> (ComputerManager, TempDir) {
    let data = TempDir::new().unwrap();
    (ComputerManager::new(data.path().to_path_buf()), data)
}

fn init_repo(path: &Path) {
    std::fs::write(path.join("README.md"), "hello\n").unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.email", "test@verlinpark.local"],
        vec!["config", "user.name", "VerlinPark Test"],
        vec!["add", "."],
        vec!["commit", "-q", "-m", "initial"],
    ] {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(path)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success());
    }
}

fn write_script(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).unwrap();
}

#[test]
fn normalizes_and_rejects_actions() {
    assert_eq!(
        normalize_action(&json!({"action": " Snapshot "})).unwrap(),
        "snapshot"
    );
    assert_eq!(normalize_action(&json!({})).unwrap(), "snapshot");
    assert!(normalize_action(&json!({"action": "shell"})).is_err());
    assert!(normalize_action(&json!({"action": "open"})).is_err());
}

#[test]
fn click_parameters_are_strictly_one_target() {
    let data = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let target = target("ses", data.path());
    let by_ref = manager
        .params_for(
            "click",
            &target,
            &json!({"ref": "ax-0123456789abcdef", "click_count": 9}),
        )
        .unwrap();
    assert_eq!(by_ref["ref"], "ax-0123456789abcdef");
    assert_eq!(by_ref["click_count"], 2);
    let by_point = manager
        .params_for(
            "click",
            &target,
            &json!({"x": 0.25, "y": 0.75, "button": "right"}),
        )
        .unwrap();
    assert_eq!(by_point["x"], 0.25);
    assert_eq!(by_point["button"], "right");
    assert!(
        manager
            .params_for(
                "click",
                &target,
                &json!({"x": 0.1, "y": 0.2, "ref": "ax-0123456789abcdef"})
            )
            .is_err()
    );
    assert!(
        manager
            .params_for("click", &target, &json!({"x": f64::NAN, "y": 0.2}))
            .is_err()
    );
    assert!(
        manager
            .params_for("click", &target, &json!({"x": 1.2, "y": 0.2}))
            .is_err()
    );
    assert!(
        manager
            .params_for("click", &target, &json!({"ref": "e1"}))
            .is_err()
    );
}

#[test]
fn type_and_key_parameters_are_bounded() {
    let data = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let target = target("ses", data.path());
    assert!(
        manager
            .params_for("type", &target, &json!({"text": "hello"}))
            .is_err(),
        "type requires a ref or explicit window target"
    );
    let typed = manager
        .params_for("type", &target, &json!({"text": "hello", "window_id": 9}))
        .unwrap();
    assert_eq!(typed["text"], "hello");
    assert_eq!(typed["window_id"], 9);
    assert!(
        manager
            .params_for(
                "type",
                &target,
                &json!({"text": "a".repeat(MAX_TEXT_BYTES + 1)})
            )
            .is_err()
    );
    assert!(
        manager
            .params_for("type", &target, &json!({"text": "bad\u{0}"}))
            .is_err()
    );
    assert!(
        manager
            .params_for("key", &target, &json!({"key": "q", "modifiers": ["cmd"]}))
            .is_err(),
        "key requires an explicit window target"
    );
    let key = manager
        .params_for(
            "key",
            &target,
            &json!({"key": "q", "modifiers": ["cmd"], "window_id": 9}),
        )
        .unwrap();
    assert_eq!(key["key"], "q");
    assert_eq!(key["modifiers"], json!(["command"]));
    assert_eq!(key["allow_destructive"], true);
    assert!(
        manager
            .params_for("key", &target, &json!({"key": "volumeup"}))
            .is_err()
    );
    assert!(
        manager
            .params_for("key", &target, &json!({"key": "q", "modifiers": ["hyper"]}))
            .is_err()
    );
    assert!(
        manager
            .params_for(
                "key",
                &target,
                &json!({"key": "q", "modifiers": ["cmd", "shift", "alt", "ctrl", "fn"]})
            )
            .is_err()
    );
}

#[test]
fn destructive_key_combinations_are_detected() {
    assert!(destructive_key_combo("q", &["command".to_string()]));
    assert!(destructive_key_combo(
        "delete",
        &["command".to_string(), "shift".to_string()]
    ));
    assert!(destructive_key_combo(
        "escape",
        &["command".to_string(), "option".to_string()]
    ));
    assert!(destructive_key_combo(
        "q",
        &["control".to_string(), "command".to_string()]
    ));
    assert!(!destructive_key_combo("q", &[]));
    assert!(!destructive_key_combo("w", &["command".to_string()]));
}

#[test]
fn scroll_and_drag_parameters_are_bounded() {
    let data = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let target = target("ses", data.path());
    assert!(
        manager
            .params_for("scroll", &target, &json!({"dx": 5, "dy": -3}))
            .is_err(),
        "scroll requires a ref or explicit window target"
    );
    let scroll = manager
        .params_for(
            "scroll",
            &target,
            &json!({"dx": 5, "dy": -3, "unit": "pixel", "window_id": 9}),
        )
        .unwrap();
    assert_eq!(scroll["dx"], 5);
    assert!(
        manager
            .params_for("scroll", &target, &json!({"dx": 0, "dy": 0}))
            .is_err()
    );
    assert!(
        manager
            .params_for("scroll", &target, &json!({"dy": 1_001}))
            .is_err()
    );
    let drag = manager
        .params_for(
            "drag",
            &target,
            &json!({
                "from_x": 0.1,
                "from_y": 0.2,
                "to_x": 0.8,
                "to_y": 0.9,
                "duration_ms": 3_000,
                "steps": 100,
            }),
        )
        .unwrap();
    assert_eq!(drag["duration_ms"], 2_000);
    assert_eq!(drag["steps"], 60);
    assert!(
        manager
            .params_for(
                "drag",
                &target,
                &json!({"from_x": 0.1, "from_y": 0.2, "to_x": 0.8})
            )
            .is_err()
    );
}

#[test]
fn snapshot_and_wait_parameters_are_clamped() {
    let data = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let target = target("ses", data.path());
    let snapshot = manager
        .params_for(
            "snapshot",
            &target,
            &json!({"max_depth": 100, "max_elements": 100_000, "max_bytes": 1_000_000}),
        )
        .unwrap();
    assert_eq!(snapshot["max_depth"], 20);
    assert_eq!(snapshot["max_elements"], 1_200);
    assert_eq!(snapshot["max_bytes"], 262_144);
    let wait = manager
        .params_for(
            "wait",
            &target,
            &json!({"condition": "element", "role": "AXButton", "timeout_ms": 10}),
        )
        .unwrap();
    assert_eq!(wait["timeout_ms"], 50);
    assert!(
        manager
            .params_for("wait", &target, &json!({"condition": "element"}))
            .is_err()
    );
    assert!(
        manager
            .params_for("wait", &target, &json!({"condition": "ref", "ref": "e1"}))
            .is_err()
    );
    assert!(
        manager
            .params_for("wait", &target, &json!({"condition": "app_frontmost"}))
            .is_err()
    );
}

#[test]
fn screenshot_output_is_generated_in_helper_scratch() {
    let data = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let target = target("ses", data.path());
    let params = manager
        .params_for(
            "screenshot",
            &target,
            &json!({"target": "screen", "max_width": 10_000, "max_height": 10}),
        )
        .unwrap();
    assert_eq!(params["target"], "screen");
    assert_eq!(params["max_width"], 2_560);
    assert_eq!(params["max_height"], 320);
    let output = params["output"].as_str().unwrap();
    assert!(output.starts_with("screenshots/computer-"));
    assert!(output.ends_with(".png"));
    assert!(
        manager
            .params_for("screenshot", &target, &json!({"target": "desktop"}))
            .is_err()
    );
}

#[test]
fn screenshot_source_rejects_a_symlink_that_leaves_scratch() {
    let data = TempDir::new().unwrap();
    let scratch = data.path().join("scratch");
    let outside = data.path().join("outside");
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let target = outside.join("a.png");
    std::fs::write(&target, b"png").unwrap();
    let link = scratch.join("screenshots");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let source = link.join("a.png");
    let source = source.canonicalize().unwrap();
    let error = validate_screenshot_source(&source, &scratch, 3).unwrap_err();
    assert!(error.to_string().contains("escaped"));
}

#[test]
fn screenshot_source_must_be_below_scratch_and_bounded() {
    let data = TempDir::new().unwrap();
    let scratch = data.path().join("scratch");
    std::fs::create_dir_all(scratch.join("screenshots")).unwrap();
    let inside = scratch.join("screenshots/a.png");
    std::fs::write(&inside, b"png").unwrap();
    let inside = inside.canonicalize().unwrap();
    validate_screenshot_source(&inside, &scratch, 3).unwrap();
    let outside = data.path().join("outside.png");
    std::fs::write(&outside, b"png").unwrap();
    let outside = outside.canonicalize().unwrap();
    assert!(validate_screenshot_source(&outside, &scratch, 3).is_err());
    assert!(validate_screenshot_source(&inside, &scratch, 0).is_err());
    assert!(validate_screenshot_source(&inside, &scratch, MAX_SCREENSHOT_BYTES + 1).is_err());
}

#[tokio::test]
async fn bounded_frames_parse_and_reject_oversized_lines() {
    let (client, mut server) = tokio::io::duplex(1_024);
    server.write_all(b"{\"id\":\"1\"}\n").await.unwrap();
    let mut reader = BufReader::new(client);
    let frame = read_bounded_frame(&mut reader, 1_024).await.unwrap();
    assert_eq!(frame.as_deref(), Some("{\"id\":\"1\"}"));

    let (client, mut server) = tokio::io::duplex(1_024);
    server.write_all(b"0123456789\n").await.unwrap();
    let mut reader = BufReader::new(client);
    let error = read_bounded_frame(&mut reader, 8).await.unwrap_err();
    assert!(error.to_string().contains("exceeds"));
}

#[test]
fn helper_response_parses_success_error_and_events() {
    let success: HelperMessage =
        serde_json::from_str(r#"{"id":"1","ok":true,"result":{"apps":[]}}"#).unwrap();
    assert_eq!(success.ok, Some(true));
    assert_eq!(success.result.unwrap()["apps"], json!([]));
    let error: HelperMessage = serde_json::from_str(
        r#"{"id":"2","ok":false,"error":{"code":"STALE_REF","message":"gone"}}"#,
    )
    .unwrap();
    assert_eq!(error.error.unwrap().code, "STALE_REF");
    let event: HelperMessage = serde_json::from_str(r#"{"event":"ready","version":"1"}"#).unwrap();
    assert_eq!(event.event.as_deref(), Some("ready"));
}

#[test]
fn helper_path_resolution_is_explicit_and_fails_closed() {
    let data = TempDir::new().unwrap();
    let helper = data.path().join(HELPER_BINARY);
    write_script(&helper, "#!/bin/sh\nexit 0\n");
    let found = find_helper_binary_in(None, vec![helper.clone()], None).unwrap();
    assert_eq!(found, helper);
    let error = find_helper_binary_in(
        Some(OsStr::new("/definitely/missing/VerlinParkComputerHelper")),
        vec![helper],
        None,
    )
    .unwrap_err();
    assert!(error.to_string().contains("VERLINPARK_COMPUTER_HELPER"));
    let error = find_helper_binary_in(None, Vec::new(), Some(OsStr::new("/definitely/missing")))
        .unwrap_err();
    assert!(error.to_string().contains("is not installed"));
}

#[test]
fn helper_path_resolution_scans_path_entries() {
    let data = TempDir::new().unwrap();
    let bin = data.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let helper = bin.join(HELPER_BINARY);
    write_script(&helper, "#!/bin/sh\nexit 0\n");
    let found = find_helper_binary_in(None, Vec::new(), Some(bin.as_os_str())).unwrap();
    assert_eq!(found, helper);
}

#[test]
fn render_snapshot_is_bounded_and_shows_redaction() {
    let tree = json!({
        "ref": "ax-1111111111111111",
        "role": "AXWindow",
        "title": "Main",
        "children": [
            {
                "ref": "ax-2222222222222222",
                "role": "AXTextField",
                "title": "Password",
                "value": "***",
                "focused": true,
                "children": []
            }
        ]
    });
    let mut text = String::new();
    render_snapshot_tree(&tree, 0, &mut text);
    assert!(text.contains("[ax-1111111111111111] AXWindow \"Main\""));
    assert!(text.contains("value=\"***\""));
    assert!(text.contains("focused"));
}

#[test]
fn screenshot_metadata_requires_digest_dimensions_and_target() {
    let bytes = b"fake png bytes";
    let sha = sha256_hex(bytes);
    let metadata = validate_screenshot_metadata(
        &json!({
            "sha256": sha,
            "width": 640,
            "height": 480,
            "target": "window",
            "window_id": 12
        }),
        bytes,
    )
    .unwrap();
    assert_eq!(metadata.width, 640);
    assert_eq!(metadata.height, 480);
    assert_eq!(metadata.window_id, Some(12));
    assert_eq!(metadata.target, "window");

    let error =
        validate_screenshot_metadata(&json!({"sha256": "wrong", "width": 1, "height": 1}), bytes)
            .unwrap_err();
    assert!(error.to_string().contains("digest"));
    let error = validate_screenshot_metadata(&json!({"width": 0, "height": 1}), bytes).unwrap_err();
    assert!(error.to_string().contains("dimensions"));
    let error = validate_screenshot_metadata(
        &json!({"width": 1, "height": 1, "target": "desktop"}),
        bytes,
    );
    assert!(error.is_err());
    assert!(validate_screenshot_metadata(&json!({}), b"").is_err());
}

#[tokio::test]
async fn manager_marks_truncated_app_and_window_lists() {
    let data = TempDir::new().unwrap();
    let worktree = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let target = target("ses", worktree.path());
    let apps = (1..=250)
        .map(|index| json!({"name": format!("app-{index}"), "pid": index}))
        .collect::<Vec<_>>();
    let output = manager
        .render(
            &engine,
            "apps".to_string(),
            &json!({"apps": apps}),
            &target,
            &json!({}),
        )
        .await
        .unwrap();
    assert!(!output.is_error);
    assert_eq!(output.structured.as_ref().unwrap()["count"], 200);
    assert_eq!(output.structured.as_ref().unwrap()["truncated"], true);
    let windows = (1..=150)
        .map(|index| json!({"id": index, "pid": 7, "app": "Example", "title": "W"}))
        .collect::<Vec<_>>();
    let output = manager
        .render(
            &engine,
            "windows".to_string(),
            &json!({"windows": windows}),
            &target,
            &json!({}),
        )
        .await
        .unwrap();
    assert_eq!(output.structured.as_ref().unwrap()["count"], 100);
    assert_eq!(output.structured.as_ref().unwrap()["truncated"], true);
}

#[test]
fn app_and_window_results_are_typed_and_bounded() {
    let apps = validate_apps_result(&json!({
        "apps": [
            {
                "bundle_id": "com.example.App",
                "name": "Example",
                "pid": 7,
                "frontmost": true,
                "hidden": false,
                "activation_policy": "regular"
            },
            {"name": "Bad pid", "pid": 0}
        ]
    }))
    .unwrap();
    assert_eq!(apps.apps.len(), 1);
    assert_eq!(apps.apps[0].bundle_id.as_deref(), Some("com.example.App"));
    assert!(apps.apps[0].frontmost);
    assert!(!apps.truncated);

    let many = (1..=250)
        .map(|index| json!({"name": format!("app-{index}"), "pid": index}))
        .collect::<Vec<_>>();
    let apps = validate_apps_result(&json!({"apps": many})).unwrap();
    assert_eq!(apps.apps.len(), 200);
    assert!(apps.truncated);

    let windows = validate_windows_result(&json!({
        "windows": [
            {
                "id": 12,
                "pid": 7,
                "app": "Example",
                "title": "Main",
                "bounds": {"x": 1.0, "y": 2.0, "width": 300.0, "height": 200.0},
                "layer": 0,
                "focused": true,
                "on_screen": true
            },
            {"id": 0, "pid": 7},
            {
                "id": 13,
                "pid": 7,
                "app": "Example",
                "title": "Bad frame",
                "bounds": {"x": 1.0, "y": 2.0, "width": "wide", "height": 2.0}
            }
        ]
    }))
    .unwrap();
    assert_eq!(windows.windows.len(), 2);
    assert!(windows.windows[0].bounds.is_some());
    assert!(windows.windows[1].bounds.is_none());
    assert!(windows.windows[0].focused);
    assert!(!windows.truncated);
    assert!(validate_apps_result(&json!({})).is_err());
    assert!(validate_windows_result(&json!({})).is_err());
}

#[test]
fn snapshot_validation_redacts_secure_values_and_drops_invalid_refs() {
    let result = json!({
        "app": "Example",
        "bundle_id": "com.example.App",
        "pid": 7,
        "window_title": "Main",
        "window_id": 12,
        "tree": {
            "ref": "not-a-ref",
            "role": "AXWindow",
            "title": "Main",
            "children": [
                {
                    "ref": "ax-0123456789abcdef",
                    "role": "AXTextField",
                    "subrole": "AXSecureTextField",
                    "title": "Password",
                    "value": "hunter2",
                    "frame": {"x": 1, "y": 2, "width": 30, "height": 4},
                    "children": []
                },
                {
                    "ref": "ax-fedcba9876543210",
                    "role": "AXStaticText",
                    "title": "",
                    "value": "Visible",
                    "frame": {"x": 1, "y": 2, "width": "bad", "height": 4},
                    "children": []
                }
            ]
        }
    });
    let validated = validate_snapshot_result(
        &result,
        SnapshotLimits {
            max_depth: 10,
            max_elements: 100,
            max_bytes: 131_072,
        },
    )
    .unwrap();
    let tree = validated.tree;
    assert!(tree.get("ref").is_none());
    let children = tree["children"].as_array().unwrap();
    assert_eq!(children[0]["value"], "***");
    assert_eq!(children[0]["ref"], "ax-0123456789abcdef");
    assert!(children[1].get("frame").is_none());
    assert_eq!(children[1]["value"], "Visible");
}

#[test]
fn snapshot_validation_caps_depth_elements_and_bytes() {
    let mut node = json!({"role": "AXStaticText", "title": "leaf", "children": []});
    for index in 0..30 {
        node = json!({
            "role": "AXGroup",
            "title": format!("level-{index}"),
            "children": [node]
        });
    }
    let result = json!({"app": "Deep", "tree": node});
    let validated = validate_snapshot_result(
        &result,
        SnapshotLimits {
            max_depth: 3,
            max_elements: 4,
            max_bytes: 4_096,
        },
    )
    .unwrap();
    assert!(validated.truncated);
    assert!(validated.node_count <= 4);
    assert!(validated.tree.to_string().contains("\"truncated\":true"));
    let limits = SnapshotLimits::from_input(&json!({
        "max_depth": 1_000, "max_elements": 1_000_000, "max_bytes": 1_000_000
    }))
    .unwrap();
    assert_eq!(limits.max_depth, 20);
    assert_eq!(limits.max_elements, 1_200);
    assert_eq!(limits.max_bytes, 262_144);
}

#[test]
fn snapshot_validation_requires_a_tree_and_keeps_a_byte_cap() {
    let error = validate_snapshot_result(
        &json!({"app": "No tree"}),
        SnapshotLimits {
            max_depth: 10,
            max_elements: 100,
            max_bytes: 10_000,
        },
    )
    .unwrap_err();
    assert!(error.to_string().contains("did not include a tree"));
    let many = (0..200)
        .map(|index| {
            json!({
                "role": "AXButton",
                "title": format!("button-{index}-{}", "x".repeat(100)),
                "children": []
            })
        })
        .collect::<Vec<_>>();
    let result = json!({"app": "Many", "tree": {"role": "AXWindow", "children": many}});
    let validated = validate_snapshot_result(
        &result,
        SnapshotLimits {
            max_depth: 10,
            max_elements: 1_200,
            max_bytes: 1_024,
        },
    )
    .unwrap();
    assert!(validated.truncated);
    assert!(validated.bytes <= 1_024);
    assert!(validated.node_count < 200);
}

#[test]
fn action_deadlines_cover_wait_and_screenshot() {
    assert_eq!(
        action_deadline("wait", &json!({"timeout_ms": 30_000})),
        Duration::from_secs(40)
    );
    assert_eq!(
        action_deadline("screenshot", &json!({})),
        SCREENSHOT_TIMEOUT
    );
    assert_eq!(
        action_deadline("snapshot", &json!({})),
        Duration::from_secs(20)
    );
}

#[tokio::test]
async fn helper_error_responses_are_typed_protocol_errors() {
    let data = TempDir::new().unwrap();
    let helper_path = data.path().join("fake-error-helper.sh");
    write_script(
        &helper_path,
        r#"#!/bin/sh
printf '{"event":"ready","version":"1","pid":%s}\n' "$$"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"action":"close"'*)
      printf '{"id":"%s","ok":true,"result":{"closed":true}}\n' "$id"
      exit 0
      ;;
    *)
      printf '{"id":"%s","ok":false,"error":{"code":"STALE_REF","message":"gone"}}\n' "$id"
      ;;
  esac
done
"#,
    );
    let scratch = data.path().join("scratch");
    let mut helper = ComputerHelper::spawn(&helper_path, &scratch).await.unwrap();
    let error = helper
        .request("apps", json!({}), Duration::from_secs(2))
        .await
        .unwrap_err();
    let protocol = error
        .downcast_ref::<ComputerProtocolError>()
        .expect("typed protocol error");
    assert_eq!(protocol.code, "STALE_REF");
    assert_eq!(protocol.message, "gone");
    helper.shutdown().await;
}

#[tokio::test]
async fn status_reports_a_helper_that_never_becomes_ready() {
    let data = TempDir::new().unwrap();
    let manager = ComputerManager::new(data.path().to_path_buf());
    let helper_path = data.path().join("fake-broken-helper.sh");
    write_script(&helper_path, "#!/bin/sh\nexit 7\n");
    let status = manager.status_with_helper(Ok(helper_path)).await;
    assert!(status.helper_available);
    assert!(!status.permissions_checked);
    assert!(status.permissions.is_none());
    assert!(
        status
            .error
            .as_deref()
            .unwrap_or("")
            .contains("did not become ready")
    );
}

#[tokio::test]
async fn helper_request_timeout_is_reported_without_a_partial_frame() {
    let data = TempDir::new().unwrap();
    let helper_path = data.path().join("fake-slow-helper.sh");
    write_script(
        &helper_path,
        "#!/bin/sh\nprintf '{\"event\":\"ready\",\"version\":\"1\",\"pid\":%s}\\n' \"$$\"\nsleep 5\n",
    );
    let scratch = data.path().join("scratch");
    let mut helper = ComputerHelper::spawn(&helper_path, &scratch).await.unwrap();
    let error = helper
        .request("apps", json!({}), Duration::from_millis(100))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("timed out"));
    helper.kill();
}

#[tokio::test]
async fn bounded_frames_strip_crlf_and_report_mid_frame_eof() {
    let (client, mut server) = tokio::io::duplex(1_024);
    server.write_all(b"{\"id\":\"1\"}\r\n").await.unwrap();
    let mut reader = BufReader::new(client);
    let frame = read_bounded_frame(&mut reader, 1_024).await.unwrap();
    assert_eq!(frame.as_deref(), Some("{\"id\":\"1\"}"));

    let (client, mut server) = tokio::io::duplex(1_024);
    server.write_all(b"{\"id\":").await.unwrap();
    drop(server);
    let mut reader = BufReader::new(client);
    let error = read_bounded_frame(&mut reader, 1_024).await.unwrap_err();
    assert!(error.to_string().contains("middle"));
}

#[test]
fn element_ref_and_string_bounds_are_strict() {
    assert!(validate_ref("ax-0123456789abcdef").is_ok());
    assert!(validate_ref("ax-0123456789ABCDEF").is_ok());
    assert!(validate_ref("ax-0123456").is_err());
    assert!(validate_ref("ax-0123456789abcdef0").is_ok());
    assert!(validate_ref("AX-0123456789abcdef").is_err());
    assert!(validate_ref(&format!("ax-{}", "a".repeat(33))).is_err());
    assert!(validate_ref("ax-0123456789abcdeg").is_err());
    let value = json!({"text": "🙂🙂🙂"});
    assert_eq!(string_param(&value, "text", 2).as_deref(), Some("🙂🙂"));
    assert_eq!(
        required_string(&json!({"text": " "}), "text")
            .unwrap_err()
            .to_string(),
        "text is empty"
    );
    assert!(optional_u64(&json!({"x": -1}), "x").is_err());
    assert!(optional_f64(&json!({"x": "nan"}), "x").is_err());
}

#[tokio::test]
async fn helper_lifecycle_speaks_json_lines_and_releases_cleanly() {
    let data = TempDir::new().unwrap();
    let helper_path = data.path().join("fake-helper.sh");
    write_script(
        &helper_path,
        r#"#!/bin/sh
SCRATCH="$2"
printf '{"event":"ready","version":"1","pid":%s,"scratch":"%s"}\n' "$$" "$SCRATCH"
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
      printf '{"id":"%s","ok":true,"result":{"echo":true}}\n' "$id"
      ;;
  esac
done
"#,
    );
    let scratch = data.path().join("scratch");
    let mut helper = ComputerHelper::spawn(&helper_path, &scratch).await.unwrap();
    let result = helper
        .request("permissions", json!({}), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(result["accessibility_trusted"], true);
    assert_eq!(result["screen_recording"], false);
    helper.shutdown().await;
    assert!(!scratch.exists());
}

#[tokio::test]
#[ignore = "requires the built macOS computer helper and a logged-in GUI session"]
async fn computer_helper_reports_tcc_permissions_when_installed() {
    let data = TempDir::new().unwrap();
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let status = engine.computer_status().await;
    assert!(status.platform_supported);
    assert!(status.permissions_checked, "{status:?}");
    let permissions = status.permissions.expect("permissions payload");
    println!(
        "Accessibility={} ScreenRecording={} detail={:?}",
        permissions.accessibility, permissions.screen_recording, permissions.detail
    );
}

#[tokio::test]
async fn status_reports_an_unusable_explicit_helper_path() {
    let data = TempDir::new().unwrap();
    let manager = ComputerManager::new(data.path().to_path_buf());
    let missing = data.path().join("not-a-helper");
    std::fs::write(&missing, b"#!/bin/sh\n").unwrap();
    let status = manager
        .status_with_helper(find_helper_binary_in(
            Some(missing.as_os_str()),
            Vec::new(),
            None,
        ))
        .await;
    assert!(!status.helper_available);
    assert!(!status.permissions_checked);
    assert!(
        status
            .error
            .as_deref()
            .unwrap_or("")
            .contains("does not point to an executable")
    );
}

#[tokio::test]
async fn status_reports_missing_helper_and_fake_permissions() {
    let data = TempDir::new().unwrap();
    let manager = ComputerManager::new(data.path().to_path_buf());
    let missing = manager
        .status_with_helper(Err(anyhow!("helper is not installed")))
        .await;
    assert!(missing.platform_supported);
    assert!(!missing.helper_available);
    assert!(!missing.permissions_checked);
    assert!(
        missing
            .error
            .as_deref()
            .unwrap_or("")
            .contains("not installed")
    );

    let helper_path = data.path().join("fake-status-helper.sh");
    write_script(
        &helper_path,
        r#"#!/bin/sh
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
  esac
done
"#,
    );
    let status = manager.status_with_helper(Ok(helper_path)).await;
    assert!(status.helper_available);
    assert!(status.permissions_checked);
    let permissions = status.permissions.expect("permissions");
    assert!(permissions.accessibility);
    assert!(permissions.screen_recording);
    assert_eq!(permissions.detail.as_deref(), Some("ok"));
    assert!(status.error.is_none());
}

#[tokio::test]
async fn manager_renders_apps_windows_snapshot_and_permissions() {
    let data = TempDir::new().unwrap();
    let worktree = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let target = target("ses", worktree.path());
    let apps = manager
        .render(
            &engine,
            "apps".to_string(),
            &json!({
                "apps": [
                    {"name": "Example", "bundle_id": "com.example.App", "pid": 7, "frontmost": true}
                ],
                "count": 1
            }),
            &target,
            &json!({}),
        )
        .await
        .unwrap();
    assert!(!apps.is_error);
    assert!(apps.content.contains("* Example (com.example.App) pid 7"));

    let windows = manager
        .render(
            &engine,
            "windows".to_string(),
            &json!({
                "windows": [
                    {
                        "id": 12,
                        "app": "Example",
                        "title": "Main",
                        "bounds": {"x": 10.0, "y": 20.0, "width": 300.0, "height": 200.0},
                        "focused": true
                    }
                ],
                "count": 1
            }),
            &target,
            &json!({}),
        )
        .await
        .unwrap();
    assert!(!windows.is_error);
    assert!(windows.content.contains("[12] Example — Main"));
    assert!(windows.content.contains("focused"));

    let permissions = manager
        .render(
            &engine,
            "permissions".to_string(),
            &json!({
                "accessibility_trusted": false,
                "screen_recording": true,
                "detail": "enable Accessibility"
            }),
            &target,
            &json!({}),
        )
        .await
        .unwrap();
    assert!(permissions.content.contains("Accessibility: not granted"));
    assert!(permissions.content.contains("Screen Recording: granted"));

    let snapshot = manager
        .render(
            &engine,
            "snapshot".to_string(),
            &json!({
                "app": "Example",
                "bundle_id": "com.example.App",
                "pid": 7,
                "window_title": "Main",
                "window_id": 12,
                "node_count": 2,
                "bytes": 200,
                "truncated": false,
                "tree": {
                    "ref": "ax-1111111111111111",
                    "role": "AXWindow",
                    "title": "Main",
                    "children": []
                }
            }),
            &target,
            &json!({"max_chars": 5_000}),
        )
        .await
        .unwrap();
    assert!(snapshot.content.contains("Example — Main"));
    assert!(snapshot.content.contains("AXWindow"));
    assert_eq!(snapshot.structured.as_ref().unwrap()["node_count"], 1);
}

#[tokio::test]
async fn manager_rejects_malformed_apps_and_windows_results() {
    let data = TempDir::new().unwrap();
    let worktree = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let target = target("ses", worktree.path());
    let apps = manager
        .render(&engine, "apps".to_string(), &json!({}), &target, &json!({}))
        .await
        .unwrap();
    assert!(apps.is_error);
    assert_eq!(apps.structured.as_ref().unwrap()["code"], "APPS_REJECTED");
    let windows = manager
        .render(
            &engine,
            "windows".to_string(),
            &json!({"windows": "not an array"}),
            &target,
            &json!({}),
        )
        .await
        .unwrap();
    assert!(windows.is_error);
    assert_eq!(
        windows.structured.as_ref().unwrap()["code"],
        "WINDOWS_REJECTED"
    );
}

#[tokio::test]
async fn screenshot_renderer_rejects_bad_digest_dimensions_and_path_escape() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some("computer screenshot errors".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id, "screenshot errors".into(), None)
        .await
        .unwrap();
    let worktree = PathBuf::from(session.worktree.clone().unwrap());
    let manager = ComputerManager::new(data.path().to_path_buf());
    let target = ComputerTarget {
        session_id: &session.id,
        worktree: &worktree,
        agent_id: "agent-1",
        agent_name: "Agent One",
        task_id: None,
    };
    let scratch = manager.helper_scratch(&target);
    std::fs::create_dir_all(scratch.join("screenshots")).unwrap();
    let source = scratch.join("screenshots/bad.png");
    std::fs::write(&source, b"png").unwrap();
    let error = manager
        .render_screenshot(
            &engine,
            &json!({"path": source.to_string_lossy(), "width": 10, "height": 10, "sha256": "nope"}),
            &target,
            &json!({}),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("digest"));
    assert!(!source.exists());

    std::fs::write(&source, b"png").unwrap();
    let error = manager
        .render_screenshot(
            &engine,
            &json!({"path": source.to_string_lossy(), "width": 0, "height": 10}),
            &target,
            &json!({}),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("dimensions"));

    let outside = data.path().join("outside.png");
    std::fs::write(&outside, b"png").unwrap();
    let error = manager
        .render_screenshot(
            &engine,
            &json!({"path": outside.to_string_lossy(), "width": 10, "height": 10}),
            &target,
            &json!({}),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("escaped"));

    std::fs::write(&source, vec![0u8; MAX_SCREENSHOT_BYTES as usize + 1]).unwrap();
    let error = manager
        .render_screenshot(
            &engine,
            &json!({"path": source.to_string_lossy(), "width": 10, "height": 10}),
            &target,
            &json!({}),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("exceeds"));
}

#[tokio::test]
async fn manager_renders_focus_wait_and_input_results() {
    let data = TempDir::new().unwrap();
    let worktree = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let target = target("ses", worktree.path());
    let focus = manager
        .render(
            &engine,
            "focus".to_string(),
            &json!({"bundle_id": "com.example.App", "window_title": "Main"}),
            &target,
            &json!({}),
        )
        .await
        .unwrap();
    assert!(focus.content.contains("focused com.example.App"));
    let wait = manager
        .render(
            &engine,
            "wait".to_string(),
            &json!({"matched": true, "elapsed_ms": 42}),
            &target,
            &json!({}),
        )
        .await
        .unwrap();
    assert!(wait.content.contains("42 ms"));
    for action in ["click", "type", "key", "scroll", "drag"] {
        let output = manager
            .render(
                &engine,
                action.to_string(),
                &json!({"ok": true}),
                &target,
                &json!({}),
            )
            .await
            .unwrap();
        assert!(!output.is_error);
        assert!(output.content.contains(action));
        assert_eq!(output.structured.as_ref().unwrap()["action"], action);
    }
}

#[tokio::test]
async fn screenshot_renderer_publishes_a_bounded_binary_artifact() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some("computer screenshot".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id, "screenshot".into(), None)
        .await
        .unwrap();
    let worktree = PathBuf::from(session.worktree.clone().unwrap());
    let manager = ComputerManager::new(data.path().to_path_buf());
    let target = ComputerTarget {
        session_id: &session.id,
        worktree: &worktree,
        agent_id: "agent-1",
        agent_name: "Agent One",
        task_id: None,
    };
    let scratch = manager.helper_scratch(&target);
    std::fs::create_dir_all(scratch.join("screenshots")).unwrap();
    let source = scratch.join("screenshots/test.png");
    let bytes = b"\x89PNG\r\n\x1a\ntest";
    std::fs::write(&source, bytes).unwrap();
    let sha = sha256_hex(bytes);
    let output = manager
        .render_screenshot(
            &engine,
            &json!({
                "path": source.to_string_lossy(),
                "width": 640,
                "height": 480,
                "sha256": sha,
                "target": "window"
            }),
            &target,
            &json!({"name": "evidence.png"}),
        )
        .await
        .unwrap();
    assert!(!output.is_error, "{}", output.content);
    let structured = output.structured.unwrap();
    assert_eq!(structured["width"], 640);
    assert_eq!(structured["height"], 480);
    assert_eq!(structured["bytes"], bytes.len());
    assert!(structured["artifact_id"].as_str().is_some());
    assert!(
        artifact_path(&engine, &session.id, "evidence.png")
            .await
            .exists()
    );
    assert!(!source.exists());
}

async fn artifact_path(engine: &Engine, session_id: &str, name: &str) -> PathBuf {
    let artifacts = engine.list_artifacts(session_id).await.unwrap();
    let artifact = artifacts
        .into_iter()
        .find(|artifact| artifact.name == name)
        .expect("artifact");
    PathBuf::from(artifact.path.expect("artifact path"))
}

#[tokio::test]
async fn manager_close_without_a_helper_is_a_noop() {
    let (manager, _data) = manager();
    let output = manager.close("missing-session\nmissing-worktree").await;
    assert!(!output.is_error);
    assert_eq!(output.structured.as_ref().unwrap()["closed"], json!(false));
}

#[test]
fn wait_conditions_require_their_specific_fields() {
    let data = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let target = target("ses", data.path());
    let element = manager
        .params_for(
            "wait",
            &target,
            &json!({"condition": "element", "identifier": "save", "interval_ms": 1}),
        )
        .unwrap();
    assert_eq!(element["identifier"], "save");
    assert_eq!(element["interval_ms"], 50);
    let window = manager
        .params_for(
            "wait",
            &target,
            &json!({"condition": "window", "title": "Save"}),
        )
        .unwrap();
    assert_eq!(window["title"], "Save");
    let frontmost = manager
        .params_for(
            "wait",
            &target,
            &json!({"condition": "app_frontmost", "pid": 7}),
        )
        .unwrap();
    assert_eq!(frontmost["pid"], 7);
    assert!(
        manager
            .params_for("wait", &target, &json!({"condition": "window"}))
            .is_err()
    );
    assert!(
        manager
            .params_for("wait", &target, &json!({"condition": "unknown"}))
            .is_err()
    );
    assert!(
        manager
            .params_for("wait", &target, &json!({"condition": "ref"}))
            .is_err()
    );
}

#[tokio::test]
async fn permissions_renderer_caps_helper_detail() {
    let data = TempDir::new().unwrap();
    let worktree = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let target = target("ses", worktree.path());
    let output = manager
        .render(
            &engine,
            "permissions".to_string(),
            &json!({
                "accessibility_trusted": true,
                "screen_recording": false,
                "detail": "x".repeat(10_000)
            }),
            &target,
            &json!({}),
        )
        .await
        .unwrap();
    assert!(!output.is_error);
    assert!(output.content.len() < 3_000);
    assert_eq!(
        output.structured.as_ref().unwrap()["detail"]
            .as_str()
            .unwrap()
            .len(),
        2_000
    );
}

#[test]
fn target_parameters_reject_zero_ids_and_missing_apps() {
    let data = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let target = target("ses", data.path());
    assert_eq!(
        manager
            .params_for("permissions", &target, &json!({}))
            .unwrap(),
        json!({})
    );
    let apps = manager
        .params_for("apps", &target, &json!({"include_background": true}))
        .unwrap();
    assert_eq!(apps["include_background"], true);
    let windows = manager
        .params_for("windows", &target, &json!({"bundle_id": "com.example.App"}))
        .unwrap();
    assert_eq!(windows["bundle_id"], "com.example.App");
    assert!(
        manager
            .params_for("windows", &target, &json!({"pid": 0}))
            .is_err()
    );
    assert!(
        manager
            .params_for("windows", &target, &json!({"pid": 99_999_999_999u64}))
            .is_err()
    );
    assert!(manager.params_for("focus", &target, &json!({})).is_err());
    assert!(
        manager
            .params_for("snapshot", &target, &json!({"window_id": 0}))
            .is_err()
    );
    assert!(
        manager
            .params_for("screenshot", &target, &json!({"window_id": 0}))
            .is_err()
    );
    let focused = manager
        .params_for(
            "focus",
            &target,
            &json!({"bundle_id": "com.example.App", "window_title": "Main", "window_id": 9}),
        )
        .unwrap();
    assert_eq!(focused["window_title"], "Main");
    assert_eq!(focused["window_id"], 9);
}

#[test]
fn modifier_aliases_and_window_targets_normalize() {
    assert_eq!(normalize_modifier("cmd").unwrap(), "command");
    assert_eq!(normalize_modifier("meta").unwrap(), "command");
    assert_eq!(normalize_modifier("alt").unwrap(), "option");
    assert_eq!(normalize_modifier("ctrl").unwrap(), "control");
    assert!(normalize_modifier("hyper").is_err());
    let data = TempDir::new().unwrap();
    let (manager, _data) = manager();
    let target = target("ses", data.path());
    let params = manager
        .params_for(
            "click",
            &target,
            &json!({"x": 0.5, "y": 0.5, "bundle_id": "com.example.App", "pid": 7, "window_id": 8}),
        )
        .unwrap();
    assert_eq!(params["bundle_id"], "com.example.App");
    assert_eq!(params["pid"], 7);
    assert_eq!(params["window_id"], 8);
    assert!(
        manager
            .params_for(
                "click",
                &target,
                &json!({"x": 0.5, "y": 0.5, "window_id": 0})
            )
            .is_err()
    );
}

#[test]
fn helper_scratch_keys_are_deterministic_and_session_scoped() {
    let data = TempDir::new().unwrap();
    let manager = ComputerManager::new(data.path().to_path_buf());
    let first = target("session-a", Path::new("/tmp/worktree"));
    let second = target("session-b", Path::new("/tmp/worktree"));
    let first_scratch = manager.helper_scratch(&first);
    let again = manager.helper_scratch(&first);
    let second_scratch = manager.helper_scratch(&second);
    assert_eq!(first_scratch, again);
    assert_ne!(first_scratch, second_scratch);
    assert!(first_scratch.starts_with(data.path().join("sandbox/session-a")));
}

#[tokio::test]
async fn manager_actions_run_through_the_fake_helper_and_release_the_lease() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let helper_path = data.path().join("fake-action-helper.sh");
    write_script(
        &helper_path,
        r#"#!/bin/sh
printf '{"event":"ready","version":"1","pid":%s}\n' "$$"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"action":"permissions"'*)
      printf '{"id":"%s","ok":true,"result":{"accessibility_trusted":true,"screen_recording":true}}\n' "$id"
      ;;
    *'"action":"apps"'*)
      printf '{"id":"%s","ok":true,"result":{"apps":[{"bundle_id":"com.example.Fake","name":"Fake","pid":1,"frontmost":true,"hidden":false,"activation_policy":"regular"}],"count":1}}\n' "$id"
      ;;
    *'"action":"windows"'*)
      printf '{"id":"%s","ok":true,"result":{"windows":[{"id":9,"pid":1,"app":"Fake","title":"Main","bounds":{"x":10.0,"y":20.0,"width":300.0,"height":200.0},"layer":0,"focused":true,"on_screen":true}],"count":1}}\n' "$id"
      ;;
    *'"action":"snapshot"'*)
      printf '{"id":"%s","ok":true,"result":{"app":"Fake","bundle_id":"com.example.Fake","pid":1,"window_title":"Main","window_id":9,"tree":{"ref":"ax-0123456789abcdef","role":"AXWindow","title":"Main","children":[{"ref":"ax-fedcba9876543210","role":"AXButton","title":"Go","children":[]}]},"truncated":false}}\n' "$id"
      ;;
    *'"action":"focus"'*Stale*)
      printf '{"id":"%s","ok":false,"error":{"code":"STALE_REF","message":"window is gone"}}\n' "$id"
      ;;
    *'"action":"click"'*|*'"action":"type"'*|*'"action":"key"'*|*'"action":"scroll"'*|*'"action":"drag"'*)
      printf '{"id":"%s","ok":true,"result":{"ok":true}}\n' "$id"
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
            Some("computer actions".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id, "actions".into(), None)
        .await
        .unwrap();
    let worktree = PathBuf::from(session.worktree.clone().unwrap());
    let manager = ComputerManager::with_helper(data.path().to_path_buf(), helper_path.clone());
    let target = ComputerTarget {
        session_id: &session.id,
        worktree: &worktree,
        agent_id: "agent-1",
        agent_name: "Agent One",
        task_id: Some("task-1"),
    };

    let invalid = manager
        .action(&engine, &target, json!({"action": "shell"}))
        .await
        .unwrap();
    assert!(invalid.is_error);
    assert_eq!(
        invalid.structured.as_ref().unwrap()["code"],
        "INVALID_ARGUMENT"
    );

    let apps = manager
        .action(&engine, &target, json!({"action": "apps"}))
        .await
        .unwrap();
    assert!(!apps.is_error, "{}", apps.content);
    assert!(apps.content.contains("Fake (com.example.Fake)"));
    assert_eq!(engine.list_computer_leases().await.unwrap().len(), 1);

    let windows = manager
        .action(&engine, &target, json!({"action": "windows"}))
        .await
        .unwrap();
    assert!(!windows.is_error, "{}", windows.content);
    assert!(windows.content.contains("[9] Fake — Main"));

    let snapshot = manager
        .action(&engine, &target, json!({"action": "snapshot"}))
        .await
        .unwrap();
    assert!(!snapshot.is_error, "{}", snapshot.content);
    assert!(snapshot.content.contains("AXButton \"Go\""));
    assert_eq!(snapshot.structured.as_ref().unwrap()["node_count"], 2);

    let click = manager
        .action(
            &engine,
            &target,
            json!({"action": "click", "ref": "ax-0123456789abcdef"}),
        )
        .await
        .unwrap();
    assert!(!click.is_error, "{}", click.content);
    let key = manager
        .action(
            &engine,
            &target,
            json!({"action": "key", "key": "q", "modifiers": ["cmd"], "window_id": 9}),
        )
        .await
        .unwrap();
    assert!(!key.is_error, "{}", key.content);

    let stale = manager
        .action(
            &engine,
            &target,
            json!({"action": "focus", "bundle_id": "com.example.Stale"}),
        )
        .await
        .unwrap();
    assert!(stale.is_error);
    assert_eq!(stale.structured.as_ref().unwrap()["code"], "STALE_REF");
    // A structured helper error keeps the process and the lease alive.
    assert_eq!(engine.list_computer_leases().await.unwrap().len(), 1);

    let closed = manager
        .action(&engine, &target, json!({"action": "close"}))
        .await
        .unwrap();
    assert!(!closed.is_error);
    assert_eq!(closed.structured.as_ref().unwrap()["closed"], json!(true));
    // close releases the guard explicitly rather than waiting for TTL.
    assert!(engine.list_computer_leases().await.unwrap().is_empty());
    assert!(!manager.helper_scratch(&target).exists());
}

#[tokio::test]
async fn computer_surface_lease_is_fail_fast() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some("computer lease".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id, "lease".into(), None)
        .await
        .unwrap();
    let first = engine
        .acquire_computer_lease(
            "computer",
            &session.id,
            "agent-a",
            "Agent A",
            Duration::from_secs(60),
        )
        .await
        .unwrap();
    let error = match engine
        .acquire_computer_lease(
            "computer",
            &session.id,
            "agent-b",
            "Agent B",
            Duration::from_secs(60),
        )
        .await
    {
        Ok(_) => panic!("the second computer lease must fail fast"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("busy"));
    first.release().await;
    assert!(engine.list_computer_leases().await.unwrap().is_empty());
}

fn write_presence(data: &Path, locked: bool) {
    let run = data.join("run");
    std::fs::create_dir_all(&run).unwrap();
    let payload = serde_json::json!({
        "schema": "verlinpark.custos_presence/v1",
        "locked": locked,
        "updated_at": vp_protocol::now_rfc3339(),
        "generation": 4,
    });
    let path = run.join("presence.json");
    std::fs::write(&path, serde_json::to_vec(&payload).unwrap()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn write_snapshot_helper(path: &Path) {
    std::fs::write(
            path,
            r#"#!/bin/sh
printf '{"event":"ready","version":"1","pid":%s}\n' "$$"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"action":"snapshot"'*)
      printf '{"id":"%s","ok":true,"result":{"app":"Fake","bundle_id":"com.example.Fake","pid":1,"window_title":"Main","window_id":9,"tree":{"ref":"ax-0123456789abcdef","role":"AXWindow","title":"Main","children":[]},"truncated":false}}\n' "$id"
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
        )
        .unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn presence_lock_denies_non_window_scoped_actions_before_spawning_the_helper() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some("presence gate".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id, "presence".into(), None)
        .await
        .unwrap();
    let worktree = PathBuf::from(session.worktree.clone().unwrap());
    let helper_path = data.path().join("snapshot-helper.sh");
    write_snapshot_helper(&helper_path);
    write_presence(data.path(), true);

    let manager = ComputerManager::with_helper(data.path().to_path_buf(), helper_path.clone());
    let target = target(&session.id, &worktree);

    for input in [
        serde_json::json!({"action": "screenshot", "target": "screen"}),
        serde_json::json!({"action": "focus"}),
        serde_json::json!({"action": "apps"}),
        serde_json::json!({"action": "windows"}),
        serde_json::json!({"action": "click", "x": 0.5, "y": 0.5}),
    ] {
        let output = manager
            .action(&engine, &target, input.clone())
            .await
            .unwrap();
        assert!(
            output.is_error,
            "{input} should be denied: {}",
            output.content
        );
        assert_eq!(
            output.structured.as_ref().unwrap()["code"],
            "PRESENCE_LOCKED",
            "{input}"
        );
    }

    let scoped = manager
        .action(
            &engine,
            &target,
            serde_json::json!({"action": "snapshot", "window_id": 9}),
        )
        .await
        .unwrap();
    assert!(!scoped.is_error, "{}", scoped.content);

    write_presence(data.path(), false);
    let unlocked = manager
        .action(&engine, &target, serde_json::json!({"action": "focus"}))
        .await
        .unwrap();
    if let Some(structured) = unlocked.structured.as_ref() {
        assert_ne!(
            structured["code"], "PRESENCE_LOCKED",
            "unlocked focus must not be Presence-denied"
        );
    }
    let _ = manager.close(&helper_key(&target)).await;
}
