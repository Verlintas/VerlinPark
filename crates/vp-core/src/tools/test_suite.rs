use super::*;

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn ctx() -> (TempDir, ToolContext) {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("hello.txt"), "hello\nworld\n").unwrap();
        let root = dir.path().to_path_buf();
        let sandbox_root = dir.path().join(".sandbox");
        let home = dir.path().join("home");
        (
            dir,
            ToolContext {
                root: root.clone(),
                project_root: root,
                sandbox_root,
                home,
                restrict_home: false,
                read_jail: false,
                git_branch: None,
                secret_roots: Vec::new(),
                network_allowed: true,
                remote: None,
                session_id: None,
                agent_id: None,
                task_id: None,
                process_supervisor: None,
                test_cache: None,
            },
        )
    }

    #[test]
    fn fetch_output_url_removes_query_and_fragment() {
        let sanitized = sanitize_fetch_output_url("https://example.test/path?token=secret#frag");
        assert_eq!(sanitized, "https://example.test/path");
        assert!(!sanitized.contains("secret"));
    }

    #[test]
    fn toolchain_allowpaths_stay_in_expected_roots() {
        let (_dir, context) = ctx();
        std::fs::create_dir_all(&context.home).unwrap();
        assert!(allowed_toolchain_path(&context.home, &context.home));
        assert!(!allowed_toolchain_path(Path::new("/etc"), &context.home));
    }

    #[tokio::test]
    async fn reads_files_and_rejects_escape() {
        let (_dir, context) = ctx();
        let output = ReadFile
            .execute(&context, json!({"path": "hello.txt"}))
            .await
            .unwrap();
        assert!(output.content.contains("hello"));
        let error = ReadFile
            .execute(&context, json!({"path": "../../etc/passwd"}))
            .await;
        assert!(error.is_err());
    }

    #[tokio::test]
    async fn shell_exposes_the_worktree_and_scratch_paths() {
        let (dir, context) = ctx();
        let output = Shell
            .execute(
                &context,
                json!({"command": "printf '%s\\n%s\\n' \"$VERLINPARK_WORKTREE\" \"$VERLINPARK_SCRATCH\""}),
            )
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        let root = dir.path().canonicalize().unwrap();
        let scratch = context.sandbox_root.canonicalize().unwrap();
        assert!(output.content.contains(root.to_str().unwrap()));
        assert!(output.content.contains(scratch.to_str().unwrap()));
    }

    #[tokio::test]
    async fn truncated_hash_errors_explain_the_full_hash_requirement() {
        let (_dir, context) = ctx();
        let full = sha256_hex(b"hello\nworld\n");
        let truncated = &full[..12];

        let edit = EditFile
            .execute(
                &context,
                json!({
                    "path": "hello.txt",
                    "old_string": "world",
                    "new_string": "there",
                    "expected_sha256": truncated,
                }),
            )
            .await
            .unwrap();
        assert!(edit.is_error);
        let structured = edit.structured.unwrap();
        assert_eq!(structured["code"], "HASH_MISMATCH");
        assert_eq!(structured["actual_sha256"], full);
        assert!(
            structured["hint"]
                .as_str()
                .unwrap_or_default()
                .contains("full 64-character")
        );

        let write = WriteFile
            .execute(
                &context,
                json!({
                    "path": "hello.txt",
                    "content": "replacement\n",
                    "expected_sha256": truncated,
                }),
            )
            .await
            .unwrap();
        assert!(write.is_error);
        assert_eq!(write.structured.unwrap()["code"], "HASH_MISMATCH");
    }

    #[tokio::test]
    async fn greps_files() {
        let (_dir, context) = ctx();
        let output = Grep
            .execute(&context, json!({"pattern": "world", "path": "."}))
            .await
            .unwrap();
        assert!(output.content.contains("hello.txt:2"));
    }

    #[test]
    fn registry_tool_names_are_unique_and_cover_the_tooling_wave() {
        let registry = ToolRegistry::default_tools();
        let names = registry
            .schemas()
            .into_iter()
            .map(|schema| schema.name)
            .collect::<Vec<_>>();
        let unique = names.iter().collect::<std::collections::HashSet<_>>();
        assert_eq!(names.len(), unique.len(), "duplicate tool names: {names:?}");
        for expected in [
            "apply_patch",
            "find_files",
            "project_profile",
            "run_project_task",
            "git",
            "repo_map",
            "lsp_query",
            "web_search",
            "read_pdf",
            "read_image",
            "read_document",
            "data_query",
            "process",
            "local_http",
        ] {
            assert!(
                names.iter().any(|name| name == expected),
                "missing {expected}"
            );
        }
    }

    #[test]
    fn extracts_html_title_and_links() {
        let html = r##"<html><head><title>Example &amp; Docs</title></head><body>
            <a href="/guide">Guide</a><a href="https://example.com/x">X</a>
            <a href="#local">skip</a></body></html>"##;
        assert_eq!(html_title(html).as_deref(), Some("Example & Docs"));
        let base = reqwest::Url::parse("https://example.com/docs/").unwrap();
        let links = html_links(html, &base);
        assert!(links.contains(&"https://example.com/guide".to_string()));
        assert!(links.contains(&"https://example.com/x".to_string()));
        assert!(!links.iter().any(|link| link.contains("#local")));
    }

    #[tokio::test]
    async fn writes_files_and_runs_shell() {
        let (_dir, context) = ctx();
        let written = WriteFile
            .execute(&context, json!({"path": "new.txt", "content": "new"}))
            .await
            .unwrap();
        assert!(!written.is_error);
        let nested = WriteFile
            .execute(
                &context,
                json!({"path": "src/deep/new.txt", "content": "nested"}),
            )
            .await
            .unwrap();
        assert!(!nested.is_error);
        assert!(context.root.join("src/deep/new.txt").exists());
        let shell = Shell
            .execute(&context, json!({"command": "cat new.txt"}))
            .await
            .unwrap();
        assert!(shell.content.contains("new"));
        let escape = WriteFile
            .execute(&context, json!({"path": "../outside.txt", "content": "x"}))
            .await;
        assert!(escape.is_err());
    }

    #[tokio::test]
    async fn refuses_to_write_git_metadata_through_file_tools() {
        let (_dir, context) = ctx();
        std::fs::create_dir_all(context.root.join(".git")).unwrap();
        std::fs::write(context.root.join(".git/config"), "[core]\n").unwrap();
        let write = WriteFile
            .execute(&context, json!({"path": ".git/config", "content": "x"}))
            .await;
        assert!(write.is_err());
        let case_variant = WriteFile
            .execute(&context, json!({"path": ".GIT/config", "content": "x"}))
            .await;
        assert!(case_variant.is_err());
        let edit = EditFile
            .execute(
                &context,
                json!({"path": ".git/config", "old_string": "[core]", "new_string": "x"}),
            )
            .await
            .unwrap();
        assert!(edit.is_error);
        assert_eq!(
            std::fs::read_to_string(context.root.join(".git/config")).unwrap(),
            "[core]\n"
        );
    }

    #[tokio::test]
    async fn edits_files_with_exact_unique_matches() {
        let (_dir, context) = ctx();
        let edited = EditFile
            .execute(
                &context,
                json!({"path": "hello.txt", "old_string": "world", "new_string": "park"}),
            )
            .await
            .unwrap();
        assert!(!edited.is_error);
        let content = std::fs::read_to_string(context.root.join("hello.txt")).unwrap();
        assert_eq!(content, "hello\npark\n");

        std::fs::write(context.root.join("dup.txt"), "same same\n").unwrap();
        let ambiguous = EditFile
            .execute(
                &context,
                json!({"path": "dup.txt", "old_string": "same", "new_string": "x"}),
            )
            .await
            .unwrap();
        assert!(ambiguous.is_error);
        let replaced = EditFile
            .execute(
                &context,
                json!({
                    "path": "dup.txt",
                    "old_string": "same",
                    "new_string": "x",
                    "replace_all": true
                }),
            )
            .await
            .unwrap();
        assert!(!replaced.is_error);
        assert_eq!(
            std::fs::read_to_string(context.root.join("dup.txt")).unwrap(),
            "x x\n"
        );
    }

    #[test]
    fn blocks_private_and_special_ip_ranges() {
        for address in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "198.18.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "::1",
            "::",
            "fc00::1",
            "fe80::1",
            "2001:db8::1",
            "2001::1",
            "2002:7f00:1::1",
            "::192.168.1.1",
            "::ffff:127.0.0.1",
        ] {
            let ip = address.parse().unwrap();
            assert!(is_blocked_ip(ip), "{address} should be blocked");
        }
        for address in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111"] {
            let ip = address.parse().unwrap();
            assert!(!is_blocked_ip(ip), "{address} should be public");
        }
        assert!(is_blocked_host("localhost"));
        assert!(is_blocked_host("printer.local."));
        assert!(is_blocked_host("metadata.internal"));
        assert!(!is_blocked_host("example.com"));
    }

    #[tokio::test]
    async fn rejects_hostnames_that_resolve_to_loopback() {
        assert!(resolve_public_address("localhost", 80).await.is_err());
    }

    #[tokio::test]
    async fn blocks_local_fetches() {
        let (_dir, context) = ctx();
        let output = FetchUrl
            .execute(&context, json!({"url": "http://127.0.0.1:1/"}))
            .await
            .unwrap();
        assert!(output.is_error);
        let output = FetchUrl
            .execute(&context, json!({"url": "file:///etc/passwd"}))
            .await
            .unwrap();
        assert!(output.is_error);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_confines_writes_to_worktree_and_scratch() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("worktree");
        std::fs::create_dir(&root).unwrap();
        let context = ToolContext {
            root: root.clone(),
            project_root: root.clone(),
            sandbox_root: dir.path().join("sandbox"),
            home: dir.path().join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: None,
            secret_roots: Vec::new(),
            network_allowed: true,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let inside = Shell
            .execute(&context, json!({"command": "echo inside > inside.txt"}))
            .await
            .unwrap();
        assert!(!inside.is_error, "{}", inside.content);
        assert!(root.join("inside.txt").exists());

        let outside = dir.path().join("outside.txt");
        let escaped = Shell
            .execute(
                &context,
                json!({"command": format!("echo bad > {}", outside.display())}),
            )
            .await
            .unwrap();
        assert!(escaped.is_error, "{}", escaped.content);
        assert!(!outside.exists());

        let scratch = Shell
            .execute(
                &context,
                json!({"command": "mktemp >/dev/null; echo tmp-ok"}),
            )
            .await
            .unwrap();
        assert!(!scratch.is_error, "{}", scratch.content);
        assert!(scratch.content.contains("tmp-ok"));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_home_read_jail_denies_secrets_but_allows_worktree() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("worktree");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("visible.txt"), "worktree\n").unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join("secret.txt"), "secret\n").unwrap();
        let context = ToolContext {
            root: root.clone(),
            project_root: root.clone(),
            sandbox_root: dir.path().join("sandbox"),
            secret_roots: Vec::new(),
            network_allowed: true,
            home: home.clone(),
            restrict_home: true,
            read_jail: false,
            git_branch: None,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let visible = Shell
            .execute(&context, json!({"command": "cat visible.txt"}))
            .await
            .unwrap();
        assert!(!visible.is_error, "{}", visible.content);
        assert!(visible.content.contains("worktree"));

        let secret = Shell
            .execute(&context, json!({"command": "cat $HOME/secret.txt"}))
            .await
            .unwrap();
        assert!(secret.is_error, "{}", secret.content);
        assert!(secret.content.contains("Operation not permitted"));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_read_jail_denies_home_siblings_but_allows_worktree() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("worktree");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("visible.txt"), "worktree\n").unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join("secret.txt"), "secret\n").unwrap();
        let context = ToolContext {
            root: root.clone(),
            project_root: root.clone(),
            sandbox_root: dir.path().join("sandbox"),
            secret_roots: Vec::new(),
            network_allowed: true,
            home,
            restrict_home: false,
            read_jail: true,
            git_branch: None,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let visible = Shell
            .execute(&context, json!({"command": "cat visible.txt"}))
            .await
            .unwrap();
        assert!(!visible.is_error, "{}", visible.content);
        assert!(visible.content.contains("worktree"));

        let secret = Shell
            .execute(&context, json!({"command": "cat ../home/secret.txt"}))
            .await
            .unwrap();
        assert!(secret.is_error, "{}", secret.content);
        assert!(secret.content.contains("Operation not permitted"));

        let system = Shell
            .execute(&context, json!({"command": "cat /etc/hosts >/dev/null"}))
            .await
            .unwrap();
        assert!(!system.is_error, "{}", system.content);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_network_policy_can_deny_access() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("worktree");
        std::fs::create_dir(&root).unwrap();
        let context = ToolContext {
            root: root.clone(),
            project_root: root,
            sandbox_root: dir.path().join("sandbox"),
            home: dir.path().join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: None,
            secret_roots: Vec::new(),
            network_allowed: false,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let output = Shell
            .execute(
                &context,
                json!({"command": "curl -sS --max-time 2 https://example.com >/dev/null"}),
            )
            .await
            .unwrap();
        assert!(output.is_error, "{}", output.content);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_timeout_kills_background_processes() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("worktree");
        std::fs::create_dir(&root).unwrap();
        let context = ToolContext {
            root: root.clone(),
            project_root: root.clone(),
            sandbox_root: dir.path().join("sandbox"),
            home: dir.path().join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: None,
            secret_roots: Vec::new(),
            network_allowed: true,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let started = std::time::Instant::now();
        let result = Shell
            .execute(
                &context,
                json!({
                    "command": "(sleep 2; echo survived > marker) & wait",
                    "timeout_secs": 1
                }),
            )
            .await;
        let result = result.unwrap();
        assert!(result.is_error, "{}", result.content);
        assert!(result.content.contains("timed out"));
        assert!(started.elapsed() < Duration::from_secs(3));
        tokio::time::sleep(Duration::from_millis(2200)).await;
        assert!(!root.join("marker").exists());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_schema_exposes_background_parallel_and_name() {
        let schema = Shell.schema();
        let properties = &schema["properties"];
        assert_eq!(properties["background"]["type"], "boolean");
        assert_eq!(properties["parallel"]["type"], "boolean");
        assert_eq!(properties["name"]["type"], "string");
        assert!(
            properties["timeout_secs"]["description"]
                .as_str()
                .unwrap_or_default()
                .contains("foreground")
        );
        let (dir, context) = ctx();
        let output = Shell
            .execute(
                &context,
                json!({"command": "printf 'parallel-ok\\n'", "parallel": true}),
            )
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        assert!(output.content.contains("parallel-ok"), "{}", output.content);
        drop(dir);
    }

    #[tokio::test]
    async fn fetch_url_respects_network_denied_policy() {
        let (_dir, mut context) = ctx();
        context.network_allowed = false;
        let output = FetchUrl
            .execute(&context, json!({"url": "https://example.com"}))
            .await
            .unwrap();
        assert!(output.is_error);
        assert!(
            output.content.contains("NETWORK_DENIED"),
            "{}",
            output.content
        );
        let failure = output.failure.expect("typed failure");
        assert_eq!(
            failure.code,
            crate::tooling::errors::ToolErrorCode::NETWORK_DENIED
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_background_without_supervision_context_is_a_typed_error() {
        let (_dir, context) = ctx();
        let output = Shell
            .execute(
                &context,
                json!({"command": "printf 'must-not-run > marker'", "background": true}),
            )
            .await
            .unwrap();
        assert!(output.is_error);
        let failure = output.failure.expect("typed failure");
        assert_eq!(
            failure.code,
            crate::tooling::errors::ToolErrorCode::PROCESS_FAILED
        );
        assert!(!context.root.join("marker").exists());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_background_starts_supervised_process_and_can_be_stopped() {
        use crate::process_supervisor::ProcessSupervisor;
        use crate::tooling::process::ProcessTool;
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("worktree");
        std::fs::create_dir(&root).unwrap();
        let data = TempDir::new().unwrap();
        let store = vp_store::Store::open(data.path()).unwrap();
        let project = store
            .add_project(root.to_string_lossy().as_ref(), None)
            .unwrap();
        let session = store
            .create_session(&project.id, "background shell test")
            .unwrap();
        let supervisor = std::sync::Arc::new(ProcessSupervisor::new(store.clone()));
        let context = ToolContext {
            root: root.clone(),
            project_root: root.clone(),
            sandbox_root: data.path().join("sandbox").join(&session.id),
            secret_roots: Vec::new(),
            network_allowed: true,
            home: dir.path().join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: None,
            remote: None,
            session_id: Some(session.id.clone()),
            agent_id: None,
            task_id: None,
            process_supervisor: Some(supervisor.clone()),
            test_cache: None,
        };
        let started = std::time::Instant::now();
        let output = Shell
            .execute(
                &context,
                json!({
                    "command": "printf 'bg-ready\\n'; sleep 30",
                    "background": true,
                    "name": "bg-test"
                }),
            )
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "background shell blocked for {:?}",
            started.elapsed()
        );
        let structured = output.structured.expect("structured");
        assert_eq!(structured["background"], true);
        let id = structured["process_id"].as_str().unwrap().to_string();
        assert_eq!(structured["status"], "running");
        assert!(
            output.content.contains("process action=status")
                && output.content.contains(&format!("process_id={id}")),
            "{}",
            output.content
        );
        let row = supervisor.get(&session.id, &id).unwrap();
        assert_eq!(row.state, "running");
        assert!(row.pid.unwrap() > 0);
        let stopped = ProcessTool
            .execute(
                &context,
                json!({"action": "stop", "process_id": id, "grace_secs": 2}),
            )
            .await
            .unwrap();
        assert!(!stopped.is_error, "{}", stopped.content);
        let row = supervisor.get(&session.id, &id).unwrap();
        assert_eq!(row.state, "stopped");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_token_timeout_returns_command_timeout_with_partial_output() {
        let (dir, context) = ctx();
        let token = crate::preemption::Token::disabled();
        let output = crate::preemption::scope_token(
            token,
            Shell.execute(
                &context,
                json!({
                    "command": "printf 'partial-line\\n'; sleep 5",
                    "timeout_secs": 1
                }),
            ),
        )
        .await
        .unwrap();
        assert!(output.is_error, "{}", output.content);
        let failure = output.failure.expect("typed failure");
        assert_eq!(
            failure.code,
            crate::tooling::errors::ToolErrorCode::COMMAND_TIMEOUT
        );
        assert!(output.content.contains("timed out"), "{}", output.content);
        assert!(
            output.content.contains("partial-line"),
            "partial output retained: {}",
            output.content
        );
        let structured = output.structured.unwrap();
        assert_eq!(structured["timed_out"], true);
        assert_eq!(structured["timeout_secs"], 1);
        drop(dir);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_preemption_does_not_hang_on_pipe_holding_background_child() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("worktree");
        std::fs::create_dir(&root).unwrap();
        let context = ToolContext {
            root: root.clone(),
            project_root: root.clone(),
            sandbox_root: dir.path().join("sandbox"),
            home: dir.path().join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: None,
            secret_roots: Vec::new(),
            network_allowed: true,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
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
        let output = crate::preemption::scope_token(
            token,
            Shell.execute(
                &context,
                json!({
                    "command": "(sleep 1; echo survived > marker) & printf 'started\\n'; exit 0",
                    "timeout_secs": 30
                }),
            ),
        )
        .await
        .unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "shell waited on a pipe-holding child for {:?}",
            started.elapsed()
        );
        assert!(output.is_error, "{}", output.content);
        assert!(output.content.contains("PREEMPTED"), "{}", output.content);
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(
            !root.join("marker").exists(),
            "background child survived shell preemption"
        );
    }

    #[tokio::test]
    async fn shell_output_is_bounded() {
        let (dir, context) = ctx();
        std::fs::write(dir.path().join("large.txt"), vec![b'x'; 3_000_000]).unwrap();
        let output = Shell
            .execute(&context, json!({"command": "cat large.txt"}))
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        assert!(output.content.contains("stdout capped at 1 MiB"));
        assert!(output.content.len() < MAX_SHELL_STREAM_BYTES + 4_000);
        drop(dir);
    }

    #[tokio::test]
    async fn read_file_rejects_oversized_files() {
        let (dir, context) = ctx();
        let path = dir.path().join("large.bin");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_READ_FILE_BYTES + 1).unwrap();
        let output = ReadFile
            .execute(&context, json!({"path": "large.bin"}))
            .await
            .unwrap();
        assert!(output.is_error);
        assert!(output.content.contains("read_file is limited"));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_allows_git_writes_in_a_linked_worktree() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        run_std_git(&repo, &["init", "-q"]);
        run_std_git(&repo, &["config", "user.email", "test@example.com"]);
        run_std_git(&repo, &["config", "user.name", "Test"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        run_std_git(&repo, &["add", "a.txt"]);
        run_std_git(&repo, &["commit", "-qm", "init"]);
        let worktree = dir.path().join("task");
        run_std_git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                worktree.to_str().unwrap(),
                "-b",
                "task",
            ],
        );
        let context = ToolContext {
            root: worktree.clone(),
            project_root: repo.clone(),
            sandbox_root: dir.path().join("sandbox"),
            home: dir.path().join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: Some("task".to_string()),
            secret_roots: Vec::new(),
            network_allowed: true,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let output = Shell
            .execute(
                &context,
                json!({
                    "command": "echo two > b.txt && git add b.txt && git -c user.email=test@example.com -c user.name=Test commit -qm task && git log --oneline -1"
                }),
            )
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        assert!(worktree.join("b.txt").exists());
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(&worktree)
            .args(["status", "--porcelain"])
            .output()
            .unwrap();
        assert!(status.status.success());
        assert!(status.stdout.is_empty());

        let common = repo.join(".git");
        for target in [common.join("config"), common.join("hooks/pre-commit")] {
            let output = Shell
                .execute(
                    &context,
                    json!({"command": format!("echo hacked >> {}", target.display())}),
                )
                .await
                .unwrap();
            assert!(output.is_error, "{} was writable", target.display());
        }

        let pristine_gitfile = std::fs::read_to_string(worktree.join(".git")).unwrap();
        let output = Shell
            .execute(&context, json!({"command": "echo hacked > .git"}))
            .await
            .unwrap();
        assert!(output.is_error, "{}", output.content);
        assert_eq!(
            std::fs::read_to_string(worktree.join(".git")).unwrap(),
            pristine_gitfile
        );

        let output = Shell
            .execute(
                &context,
                json!({"command": "git update-ref refs/heads/main HEAD"}),
            )
            .await
            .unwrap();
        assert!(output.is_error, "{}", output.content);

        let output = Shell
            .execute(
                &context,
                json!({"command": "echo hacked > \"$(git rev-parse --git-dir)/HEAD\""}),
            )
            .await
            .unwrap();
        assert!(output.is_error, "{}", output.content);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_does_not_trust_a_tampered_git_file() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        run_std_git(&repo, &["init", "-q"]);
        let worktree = dir.path().join("task");
        std::fs::create_dir(&worktree).unwrap();
        let target = dir.path().join("outside");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", target.display()),
        )
        .unwrap();
        let context = ToolContext {
            root: worktree,
            project_root: repo,
            sandbox_root: dir.path().join("sandbox"),
            home: dir.path().join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: None,
            secret_roots: Vec::new(),
            network_allowed: true,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let output = Shell
            .execute(
                &context,
                json!({"command": format!("echo pwn > {}/file", target.display())}),
            )
            .await
            .unwrap();
        assert!(output.is_error, "{}", output.content);
        assert!(!target.join("file").exists());
    }

    #[tokio::test]
    async fn missing_read_path_returns_a_coded_failure() {
        let (_dir, context) = ctx();
        let error = ReadFile
            .execute(&context, json!({"path": "does-not-exist.txt"}))
            .await
            .expect_err("missing file must fail");
        let failure = error
            .downcast_ref::<crate::tooling::errors::ToolFailure>()
            .expect("safe_existing_path returns a coded failure");
        assert_eq!(
            failure.code,
            crate::tooling::errors::ToolErrorCode::FILE_NOT_FOUND
        );
        assert!(!failure.retryable);
    }

    #[tokio::test]
    async fn core_tool_failures_map_to_stable_codes() {
        use crate::tooling::errors::{ToolErrorCode, failure_from_anyhow};

        let (_dir, context) = ctx();

        let error = ReadFile
            .execute(&context, json!({"path": "missing.txt"}))
            .await
            .expect_err("missing read");
        assert_eq!(
            error
                .downcast_ref::<crate::tooling::errors::ToolFailure>()
                .expect("typed failure")
                .code,
            ToolErrorCode::FILE_NOT_FOUND
        );

        let error = WriteFile
            .execute(&context, json!({"path": "../escape.txt", "content": "x"}))
            .await
            .expect_err("path escape");
        assert_eq!(
            error
                .downcast_ref::<crate::tooling::errors::ToolFailure>()
                .expect("typed failure")
                .code,
            ToolErrorCode::PATH_ESCAPE
        );

        let edit = EditFile
            .execute(
                &context,
                json!({"path": "hello.txt", "old_string": "", "new_string": "x"}),
            )
            .await
            .unwrap();
        assert_eq!(edit.structured.unwrap()["code"], "INVALID_ARGUMENT");

        let patch = crate::tooling::files::ApplyPatch
            .execute(&context, json!({"patch": "not a patch"}))
            .await
            .unwrap();
        assert!(patch.is_error);
        let patch_code = patch.structured.unwrap()["code"].clone();
        assert!(
            patch_code == "PATCH_CONFLICT" || patch_code == "INVALID_ARGUMENT",
            "unexpected patch code: {patch_code}"
        );

        let git = crate::tooling::git::GitQuery
            .execute(&context, json!({"action": "not-an-action"}))
            .await
            .unwrap();
        assert_eq!(git.structured.unwrap()["code"], "INVALID_ARGUMENT");

        let error = Shell
            .execute(&context, json!({}))
            .await
            .expect_err("missing command");
        let failure = failure_from_anyhow("shell", &error);
        assert_eq!(failure.code, ToolErrorCode::INVALID_ARGUMENT);

        let error = crate::tooling::process::ProcessTool
            .execute(
                &context,
                json!({"action": "status", "process_id": "proc-missing"}),
            )
            .await
            .expect("process tool returns a typed failure without a session supervisor");
        let failure = error.failure.expect("typed process failure");
        assert_eq!(failure.code, ToolErrorCode::PROCESS_FAILED);

        let remote = crate::tooling::remote::RemoteRead
            .execute(&context, json!({"path": "README.md"}))
            .await
            .expect_err("remote not configured");
        let failure = failure_from_anyhow("remote_read", &remote);
        assert_eq!(failure.code, ToolErrorCode::REMOTE_NOT_CONFIGURED);

        let fetch = FetchUrl
            .execute(&context, json!({"url": "http://127.0.0.1:1/secret"}))
            .await
            .unwrap();
        assert!(fetch.is_error);
        assert_eq!(fetch.structured.unwrap()["code"], "FETCH_BLOCKED");
    }

    #[test]
    fn registry_schemas_are_deterministic_and_well_formed() {
        let registry = ToolRegistry::default_tools();
        let first = serde_json::to_string(&registry.schemas()).unwrap();
        let second = serde_json::to_string(&registry.schemas()).unwrap();
        assert_eq!(first, second);
        let schemas = registry.schemas();
        assert!(schemas.len() >= 30);
        let mut names = std::collections::HashSet::new();
        for schema in &schemas {
            assert!(!schema.name.is_empty());
            assert!(!schema.description.is_empty());
            assert_eq!(schema.parameters["type"], "object", "{}", schema.name);
            assert!(
                names.insert(schema.name.clone()),
                "duplicate {}",
                schema.name
            );
        }
        for required in [
            "read_file",
            "write_file",
            "edit_file",
            "apply_patch",
            "git",
            "shell",
            "process",
            "wait_for",
            "lsp_query",
            "fetch_url",
            "remote_read",
            "remote_exec",
        ] {
            assert!(names.contains(required), "missing {required}");
        }
        assert!(registry.get("tool_help").is_none());
    }

    #[test]
    fn error_structured_enriches_every_legacy_code_shape() {
        for code in [
            "INVALID_ARGUMENT",
            "PATCH_CONFLICT",
            "HASH_MISMATCH",
            "PATH_ESCAPE",
            "FILE_TOO_LARGE",
            "PROCESS_EXITED",
            "WAIT_TIMEOUT",
            "LSP_UNAVAILABLE",
            "STALE_REF",
            "MCP_FAILED",
            "REMOTE_FAILED",
            "TOOL_OUTPUT_INVALID",
        ] {
            let output = ToolOutput::error_structured(
                "legacy failure",
                json!({"code": code, "path": "src/lib.rs", "exit_code": 2}),
            );
            assert!(output.content.starts_with(&format!("error[{code}]")));
            let structured = output.structured.unwrap();
            assert_eq!(structured["code"], code);
            assert_eq!(structured["tool"], serde_json::Value::Null);
            assert!(structured["retryable"].is_boolean());
            assert!(structured["hint"].as_str().is_some());
            assert_eq!(structured["path"], "src/lib.rs");
            assert_eq!(structured["exit_code"], 2);
        }
    }

    #[test]
    fn bare_error_outputs_normalize_to_safe_tool_specific_codes() {
        for (tool, expected) in [
            ("read_file", "READ_FAILED"),
            ("write_file", "WRITE_FAILED"),
            ("git", "GIT_FAILED"),
            ("shell", "COMMAND_FAILED"),
            ("process", "PROCESS_FAILED"),
            ("lsp_query", "LSP_ERROR"),
            ("browser", "BROWSER_ERROR"),
            ("computer", "COMPUTER_ERROR"),
            ("mcp", "MCP_FAILED"),
            ("fetch_url", "FETCH_FAILED"),
            ("read_tool_output", "TOOL_OUTPUT_FAILED"),
            ("remote_exec", "REMOTE_FAILED"),
            ("future_tool", "TOOL_FAILED"),
        ] {
            let mut output = ToolOutput::ok_structured(
                "failed body",
                json!({"detail": "safe detail", "command": "not allowed"}),
            );
            output.is_error = true;
            output.normalize_failure(tool);
            assert!(output.is_error);
            assert!(output.content.starts_with(&format!("error[{expected}]")));
            let structured = output.structured.unwrap();
            assert_eq!(structured["code"], expected);
            assert_eq!(structured["tool"], tool);
            assert_eq!(structured["retryable"], false);
            assert_eq!(structured["detail"], "safe detail");
            assert!(structured.get("command").is_none());
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn failed_shell_keeps_body_but_structured_failure_is_safe() {
        let (_dir, context) = ctx();
        let output = Shell
            .execute(
                &context,
                json!({"command": "echo visible-output && printf 'secret-token=abc123' >&2 && exit 3"}),
            )
            .await
            .unwrap();
        assert!(output.is_error);
        assert!(output.content.starts_with("error[COMMAND_FAILED]"));
        assert!(output.content.contains("visible-output"));
        let structured = output.structured.unwrap();
        assert_eq!(structured["code"], "COMMAND_FAILED");
        assert_eq!(structured["exit_code"], 3);
        assert_eq!(structured["retryable"], false);
        assert!(structured.get("command").is_none());
        assert!(structured.get("stdout").is_none());
        assert!(structured.get("stderr").is_none());
        let rendered = serde_json::to_string(&structured).unwrap();
        assert!(!rendered.contains("secret-token=abc123"));
    }

    #[tokio::test]
    async fn write_file_caps_one_call_and_append_builds_chunks() {
        let (dir, context) = ctx();
        let over = "x".repeat(MAX_WRITE_FILE_BYTES + 1);
        let rejected = WriteFile
            .execute(&context, json!({"path": "large.txt", "content": over}))
            .await
            .unwrap();
        assert!(rejected.is_error);
        let structured = rejected.structured.unwrap();
        assert_eq!(structured["code"], "INVALID_ARGUMENT");
        assert!(
            structured["hint"]
                .as_str()
                .unwrap_or_default()
                .contains("append")
        );

        let half = MAX_WRITE_FILE_BYTES / 2;
        let first = "a".repeat(half);
        let second = "b".repeat(half);
        let created = WriteFile
            .execute(&context, json!({"path": "chunked.txt", "content": first}))
            .await
            .unwrap();
        assert!(!created.is_error, "{}", created.content);
        let appended = WriteFile
            .execute(
                &context,
                json!({"path": "chunked.txt", "content": second, "append": true}),
            )
            .await
            .unwrap();
        assert!(!appended.is_error, "{}", appended.content);
        assert_eq!(appended.structured.unwrap()["appended"], true);
        let text = std::fs::read_to_string(dir.path().join("chunked.txt")).unwrap();
        assert_eq!(text.len(), half * 2);
        assert!(text.starts_with('a'));
        assert!(text.ends_with('b'));
    }

    #[test]
    fn truncation_respects_utf8_boundaries() {
        let mut content = "a".repeat(MAX_TOOL_OUTPUT - 1);
        content.push('é');
        let truncated = truncate(content);
        assert!(truncated.ends_with("… output truncated"));
        assert!(truncated.is_char_boundary(truncated.len()));
        assert!(!truncated.contains('é'));
    }

    #[cfg(target_os = "macos")]
    fn run_std_git(root: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
