use std::path::Path;
use std::process::Command;
use std::time::Duration;

use tempfile::TempDir;
use vp_core::Engine;
use vp_store::Store;

fn run_git(path: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

fn init_repo(path: &Path) {
    std::fs::write(path.join("README.md"), "hello\n").unwrap();
    run_git(path, &["init", "-q"]);
    run_git(path, &["config", "user.email", "test@verlinpark.local"]);
    run_git(path, &["config", "user.name", "VerlinPark Test"]);
    run_git(path, &["add", "."]);
    run_git(path, &["commit", "-q", "-m", "initial"]);
}

fn install_hooks(repo: &Path, sentinel: &Path) {
    let hooks = repo.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    for hook in ["pre-commit", "commit-msg", "post-merge", "pre-rebase"] {
        let path = hooks.join(hook);
        std::fs::write(
            &path,
            format!("#!/bin/sh\necho fired >> '{}'\n", sentinel.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

#[tokio::test]
async fn session_commit_and_land_never_execute_repository_hooks() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some("hooks".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id.clone(), "hooks check".into(), None)
        .await
        .unwrap();
    let sentinel = data.path().join("hook-fired");
    install_hooks(repo.path(), &sentinel);
    let session_worktree = std::path::PathBuf::from(session.worktree.clone().unwrap());
    std::fs::write(session_worktree.join("feature.txt"), "landed\n").unwrap();
    let committed = engine.commit_session(&session.id, "feature").await.unwrap();
    assert!(!committed.commit.is_empty());
    assert!(
        !sentinel.exists(),
        "git hooks must not execute during session.commit"
    );
    let landed = engine.land_session(&session.id).await.unwrap();
    assert!(!landed.commit.is_empty());
    assert!(
        !sentinel.exists(),
        "git hooks must not execute during session.land"
    );
    assert!(repo.path().join("feature.txt").exists());
}

#[tokio::test]
async fn project_custos_safe_mode_blocks_session_land_without_branch_change() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some("custos".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id.clone(), "custos land".into(), None)
        .await
        .unwrap();
    let session_worktree = std::path::PathBuf::from(session.worktree.clone().unwrap());
    std::fs::write(session_worktree.join("safe-blocked.txt"), "blocked\n").unwrap();
    engine
        .commit_session(&session.id, "blocked feature")
        .await
        .unwrap();
    let default_before = Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let default_before = String::from_utf8_lossy(&default_before.stdout)
        .trim()
        .to_string();
    engine
        .store()
        .set_custos_project_safe_mode(
            &project.id,
            "audit drill",
            Some("test-intent"),
            &vp_protocol::now_rfc3339(),
        )
        .unwrap();
    let error = engine.land_session(&session.id).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("CUSTOS_SAFE_MODE"),
        "{error:#}"
    );
    let default_after = Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let default_after = String::from_utf8_lossy(&default_after.stdout)
        .trim()
        .to_string();
    assert_eq!(default_before, default_after);
    assert!(!repo.path().join("safe-blocked.txt").exists());
}

#[tokio::test]
async fn manual_session_mutation_is_rejected_while_integration_lease_is_held() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    init_repo(repo.path());
    let engine = Engine::new(Store::open(data.path()).unwrap());
    let project = engine
        .add_project(
            repo.path().to_string_lossy().to_string(),
            Some("lease".into()),
        )
        .await
        .unwrap();
    let session = engine
        .create_session(project.id.clone(), "lease race".into(), None)
        .await
        .unwrap();
    let session_worktree = std::path::PathBuf::from(session.worktree.clone().unwrap());
    std::fs::write(session_worktree.join("race.txt"), "race\n").unwrap();
    let lease = engine
        .acquire_runtime_lease("integration", &session.id, Duration::from_secs(60))
        .await
        .unwrap();
    let commit_error = engine
        .commit_session(&session.id, "should be rejected")
        .await
        .unwrap_err();
    assert!(
        format!("{commit_error:#}").contains("active integration runtime lease"),
        "{commit_error:#}"
    );
    let discard_error = engine.discard_session(&session.id).await.unwrap_err();
    assert!(
        format!("{discard_error:#}").contains("active integration runtime lease"),
        "{discard_error:#}"
    );
    assert!(session_worktree.join("race.txt").exists());
    lease.release().await;
    engine
        .commit_session(&session.id, "now allowed")
        .await
        .unwrap();
}
