//! `session.repro` / `session.export` daemon route tests.

use super::*;
use serde_json::{Value, json};
use tempfile::TempDir;
use vp_protocol::rpc::RpcRequest;

fn app_state(data: &std::path::Path, engine: Engine) -> AppState {
    AppState {
        agent: AgentService::unconfigured(engine.clone()),
        engine,
        token: Arc::new("test-token".to_string()),
        data_dir: data.to_path_buf(),
        started_at: now_rfc3339(),
        started: Instant::now(),
        pid: std::process::id(),
    }
}

async fn call(state: &AppState, method: &str, params: Value) -> vp_protocol::rpc::RpcResponse {
    crate::dispatch::dispatch(state, RpcRequest::new(json!(1), method, params)).await
}

#[tokio::test]
async fn session_repro_rpc_and_export_carry_the_input_manifest() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(repo.path().to_str().unwrap(), Some("repro-rpc"))
        .unwrap();
    let session = store
        .create_session(&project.id, "repro transport")
        .unwrap();
    let engine = Engine::new(store);
    let state = app_state(data.path(), engine);

    let response = call(&state, "session.repro", json!({"session_id": session.id})).await;
    assert!(response.error.is_none(), "{:?}", response.error);
    let repro = response.result.expect("repro result");
    assert_eq!(repro["schema"], "verlinpark.session_repro/v1");
    assert_eq!(repro["inputs_only"], true);
    assert_eq!(repro["session_id"], session.id);

    let response = call(&state, "session.export", json!({"session_id": session.id})).await;
    assert!(response.error.is_none(), "{:?}", response.error);
    let bundle = response.result.expect("export result");
    assert_eq!(bundle["repro"]["session_id"], session.id);
    assert_eq!(bundle["repro"]["inputs_only"], true);

    let response = call(
        &state,
        "session.repro",
        json!({"session_id": "missing-session"}),
    )
    .await;
    assert!(response.error.is_some(), "missing session must fail");
}

#[tokio::test]
async fn session_insight_and_recipes_rpcs_are_read_only() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(repo.path().to_str().unwrap(), Some("insight-rpc"))
        .unwrap();
    let session = store
        .create_session(&project.id, "insight transport")
        .unwrap();
    let engine = Engine::new(store);
    let state = app_state(data.path(), engine);

    let response = call(&state, "session.insight", json!({"session_id": session.id})).await;
    assert!(response.error.is_none(), "{:?}", response.error);
    let insight = response.result.expect("insight result");
    assert_eq!(insight["schema"], "verlinpark.session_insight/v1");
    assert_eq!(insight["advisory_only"], true);
    assert_eq!(insight["session_id"], session.id);

    let response = call(
        &state,
        "session.recipes",
        json!({"session_id": session.id, "limit": 5, "min_support": 3}),
    )
    .await;
    assert!(response.error.is_none(), "{:?}", response.error);
    let recipes = response.result.expect("recipes result");
    assert_eq!(recipes["schema"], "verlinpark.session_recipes/v1");
    assert_eq!(recipes["advisory_only"], true);
    assert_eq!(recipes["min_support"], 3);
    assert!(recipes["candidates"].as_array().unwrap().is_empty());

    let response = call(
        &state,
        "session.insight",
        json!({"session_id": "missing-session"}),
    )
    .await;
    assert!(response.error.is_some(), "missing session must fail");
}

#[tokio::test]
async fn source_freshness_rpc_is_read_only_and_bounded() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(repo.path().to_str().unwrap(), Some("freshness-rpc"))
        .unwrap();
    let engine = Engine::new(store);
    let state = app_state(data.path(), engine);

    let response = call(
        &state,
        "source.freshness",
        json!({
            "project_id": project.id,
            "volatile_days": 14,
            "stable_days": 365
        }),
    )
    .await;
    assert!(response.error.is_none(), "{:?}", response.error);
    let result = response.result.expect("freshness result");
    assert_eq!(result["project_id"], project.id);
    assert_eq!(result["advisory_only"], true);
    assert_eq!(result["volatile_days"], 14);
    assert_eq!(result["stable_days"], 365);
    assert_eq!(result["total_sources"], 0);
    assert!(result["sources"].as_array().unwrap().is_empty());

    let response = call(
        &state,
        "source.freshness",
        json!({"project_id": "missing-project"}),
    )
    .await;
    assert!(
        response.error.is_some(),
        "a missing project must not look like an empty audit"
    );
}
