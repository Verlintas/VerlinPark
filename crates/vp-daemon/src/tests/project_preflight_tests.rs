use super::protocol_transport_tests::empty_state;
use super::*;

use serde_json::json;
use tempfile::TempDir;
use vp_protocol::rpc::RpcRequest;

#[tokio::test]
async fn project_add_rejects_a_non_git_directory_before_insert() {
    let (_data, state) = empty_state();
    let root = TempDir::new().unwrap();
    let response = dispatch(
        &state,
        RpcRequest::new(json!(1), "project.add", json!({"root": root.path()})),
    )
    .await;
    let error = response.error.expect("non-Git project must fail");
    assert!(
        error.message.contains("Git repository"),
        "unexpected error: {}",
        error.message
    );
    assert!(state.engine.list_projects().await.unwrap().is_empty());
}

#[tokio::test]
async fn project_remove_requires_explicit_confirmation() {
    let (_data, state) = empty_state();
    let response = dispatch(
        &state,
        RpcRequest::new(json!(1), "project.remove", json!({"project_id": "p"})),
    )
    .await;
    let error = response.error.expect("unconfirmed removal must fail");
    assert_eq!(error.code, vp_protocol::rpc::codes::INVALID_PARAMS);
    assert_eq!(
        error.data.unwrap()["code"],
        "PROJECT_REMOVE_CONFIRM_REQUIRED"
    );
}

fn git_repo() -> TempDir {
    let repo = TempDir::new().unwrap();
    std::fs::write(repo.path().join("README.md"), "project add trust\n").unwrap();
    let run = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["add", "README.md"]);
    run(&[
        "-c",
        "user.name=Project Add Test",
        "-c",
        "user.email=project-add@example.test",
        "commit",
        "-q",
        "-m",
        "initial",
    ]);
    for (key, value) in [
        ("user.name", "Project Add Test"),
        ("user.email", "project-add@example.test"),
    ] {
        let status = std::process::Command::new("git")
            .args(["config", "--local", key, value])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(status.success(), "git config {key} failed");
    }
    repo
}

#[tokio::test]
async fn project_add_records_hardened_shell_trust_by_default() {
    let (_data, state) = empty_state();
    let repo = git_repo();
    let response = dispatch(
        &state,
        RpcRequest::new(
            json!(1),
            "project.add",
            json!({"root": repo.path().to_str().unwrap()}),
        ),
    )
    .await;
    assert!(response.error.is_none(), "{:?}", response.error);
    let project_id = response.result.unwrap()["id"].as_str().unwrap().to_string();
    let policy = state.engine.get_shell_policy(&project_id).await.unwrap();
    assert_eq!(policy.network, "deny");
    assert!(policy.restrict_home);
    assert!(policy.read_jail);
}

#[tokio::test]
async fn project_add_standard_shell_trust_is_explicit() {
    let (_data, state) = empty_state();
    let repo = git_repo();
    let response = dispatch(
        &state,
        RpcRequest::new(
            json!(1),
            "project.add",
            json!({
                "root": repo.path().to_str().unwrap(),
                "shell_trust": "standard"
            }),
        ),
    )
    .await;
    assert!(response.error.is_none(), "{:?}", response.error);
    let project_id = response.result.unwrap()["id"].as_str().unwrap().to_string();
    let policy = state.engine.get_shell_policy(&project_id).await.unwrap();
    assert_eq!(policy.network, "allow");
    assert!(!policy.restrict_home);
    assert!(!policy.read_jail);
}

#[tokio::test]
async fn project_add_rejects_unknown_shell_trust() {
    let (_data, state) = empty_state();
    let repo = git_repo();
    let response = dispatch(
        &state,
        RpcRequest::new(
            json!(1),
            "project.add",
            json!({
                "root": repo.path().to_str().unwrap(),
                "shell_trust": "yolo"
            }),
        ),
    )
    .await;
    let error = response.error.expect("unknown trust must fail");
    assert_eq!(error.code, vp_protocol::rpc::codes::INVALID_PARAMS);
    assert_eq!(error.data.unwrap()["code"], "SHELL_TRUST_INVALID");
    assert!(state.engine.list_projects().await.unwrap().is_empty());
}
