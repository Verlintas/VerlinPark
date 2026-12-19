//! Regression tests for ST-17 engine-level archive import preflight.

use std::process::Command;

use tempfile::TempDir;
use vp_core::Engine;
use vp_store::Store;

fn init_repo(path: &std::path::Path) {
    std::fs::write(path.join("README.md"), "import hardening\n").unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.email", "test@verlinpark.local"],
        vec!["config", "user.name", "VerlinPark Test"],
        vec!["add", "."],
        vec!["commit", "-q", "-m", "initial"],
    ] {
        let status = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success());
    }
}

#[tokio::test]
async fn import_session_rejects_a_new_project_root_that_is_not_a_git_repository() {
    let source_data = TempDir::new().unwrap();
    let source_repo = TempDir::new().unwrap();
    init_repo(source_repo.path());
    let source = Engine::new(Store::open(source_data.path()).unwrap());
    let project = source
        .add_project(
            source_repo.path().to_string_lossy().to_string(),
            Some("source".into()),
        )
        .await
        .unwrap();
    let session = source
        .create_session(project.id.clone(), "export me".into(), None)
        .await
        .unwrap();
    let mut bundle = source.export_session(&session.id).await.unwrap();

    let not_a_repo = TempDir::new().unwrap();
    std::fs::write(not_a_repo.path().join("existing.txt"), "not a repo").unwrap();
    bundle.project.root = not_a_repo.path().to_string_lossy().to_string();

    let target_data = TempDir::new().unwrap();
    let target = Engine::new(Store::open(target_data.path()).unwrap());
    let error = target.import_session(bundle).await.unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("not a git repository"),
        "unexpected error: {text}"
    );
    assert!(target.store().list_projects().unwrap().is_empty());
    assert!(target.store().list_sessions(None).unwrap().is_empty());
}
