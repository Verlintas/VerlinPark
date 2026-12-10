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
    assert!(insight["proposals"].is_array());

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
async fn session_review_rpc_is_read_only_and_bounded_without_a_worktree() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(repo.path().to_str().unwrap(), Some("review-rpc"))
        .unwrap();
    let session = store
        .create_session(&project.id, "review transport")
        .unwrap();
    let engine = Engine::new(store);
    let before = engine
        .list_events(session.id.clone(), 0, 200)
        .await
        .unwrap()
        .len();
    let state = app_state(data.path(), engine);

    let response = call(
        &state,
        "session.review",
        json!({
            "session_id": session.id,
            "include_patch": true,
            "max_patch_bytes": 1024,
            "diagnosis_limit": 500,
        }),
    )
    .await;
    assert!(response.error.is_none(), "{:?}", response.error);
    let result = response.result.expect("review result");
    assert_eq!(result["review"]["authority"], "read_only_evidence");
    assert_eq!(
        result["review"]["not_authority_for"],
        json!(["approval", "verifier_verdict", "merge", "shipping"])
    );
    assert_eq!(result["review"]["session_id"], session.id);
    assert_eq!(result["review"]["diff"]["status"], "partial");
    assert_eq!(result["review"]["snapshot"]["worktree_present"], false);
    assert!(
        result["markdown"]
            .as_str()
            .unwrap()
            .contains("Session review")
    );

    let after = state
        .engine
        .list_events(session.id.clone(), 0, 200)
        .await
        .unwrap()
        .len();
    assert_eq!(before, after, "session.review must not append events");
    assert!(crate::dispatch::daemon_safe_mode_rpc_allowed(
        "session.review"
    ));

    let response = call(
        &state,
        "session.review",
        json!({"session_id": "missing-session"}),
    )
    .await;
    assert!(response.error.is_some(), "missing session must fail");
}

#[tokio::test]
async fn recipe_preview_rpc_is_read_only_and_blocked_when_unconfigured() {
    let (data, state) = {
        let data = TempDir::new().unwrap();
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let state = app_state(data.path(), engine);
        (data, state)
    };
    let response = call(
        &state,
        "agent.recipe_preview",
        json!({"tools": ["read_file", "edit_file"]}),
    )
    .await;
    let _ = data;
    assert!(response.error.is_none(), "{:?}", response.error);
    let result = response.result.expect("recipe preview");
    assert_eq!(result["schema"], "verlinpark.recipe_promotion/v1");
    assert_eq!(result["status"], "blocked");
    assert_eq!(result["auto_register"], false);
    assert_eq!(result["requires_operator_approval"], true);
    assert!(
        result["blocked_reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason.as_str().unwrap_or("").contains("not configured"))
    );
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

#[tokio::test]
async fn claim_rpcs_cover_the_explicit_lifecycle() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(repo.path().to_str().unwrap(), Some("claims-rpc"))
        .unwrap();
    let source = vp_protocol::types::Source {
        id: "src-1".into(),
        project_id: project.id.clone(),
        kind: "web".into(),
        collection: None,
        title: "Docs".into(),
        uri: Some("https://example.com/docs".into()),
        mime_type: None,
        status: "indexed".into(),
        size_bytes: 10,
        sha256: "ab".repeat(32),
        revision: 1,
        chunk_count: 0,
        char_count: 0,
        token_count: 0,
        error: None,
        labels: Vec::new(),
        created_at: "2026-12-06T00:00:00Z".into(),
        updated_at: "2026-12-06T00:00:00Z".into(),
        indexed_at: None,
    };
    store.insert_source(&source, &[]).unwrap();
    let engine = Engine::new(store);
    let state = app_state(data.path(), engine);

    let created = call(
        &state,
        "claim.create",
        json!({
            "project_id": project.id,
            "key": "api.ttl",
            "statement": "The cache TTL defaults to five minutes.",
            "source_id": "src-1",
            "quote": "five minutes",
            "confidence": "high"
        }),
    )
    .await;
    assert!(created.error.is_none(), "{:?}", created.error);
    let created = created.result.expect("created claim");
    assert_eq!(created["status"], "active");
    assert_eq!(created["source_url"], "https://example.com/docs");
    let claim_id = created["id"].as_str().unwrap().to_string();

    let listed = call(
        &state,
        "claim.list",
        json!({"project_id": project.id, "status": "active"}),
    )
    .await;
    assert!(listed.error.is_none(), "{:?}", listed.error);
    let listed = listed.result.expect("claim list");
    assert_eq!(listed["counts"]["active"], 1);
    assert_eq!(listed["claims"].as_array().unwrap().len(), 1);

    let checked = call(&state, "claim.check", json!({"claim_id": claim_id})).await;
    assert!(checked.error.is_none(), "{:?}", checked.error);
    let checked = checked.result.expect("claim check");
    assert_eq!(checked["checked"], true);
    assert_eq!(checked["reason"], "source_has_no_chunks");
    assert_eq!(checked["found"], false);

    let verified = call(
        &state,
        "claim.verify",
        json!({"claim_id": claim_id, "note": "rechecked"}),
    )
    .await;
    assert!(verified.error.is_none(), "{:?}", verified.error);
    assert!(verified.result.unwrap()["last_verified_at"].is_string());

    let second = call(
        &state,
        "claim.create",
        json!({
            "project_id": project.id,
            "key": "api.ttl",
            "statement": "The cache TTL is configurable.",
            "source_id": "src-1"
        }),
    )
    .await;
    let second_id = second.result.unwrap()["id"].as_str().unwrap().to_string();
    let conflicts = call(&state, "claim.conflicts", json!({"project_id": project.id})).await;
    assert!(conflicts.error.is_none(), "{:?}", conflicts.error);
    let conflicts = conflicts.result.expect("claim conflicts");
    assert_eq!(conflicts["counts"]["competing_groups"], 1);
    assert_eq!(conflicts["counts"]["keys_with_multiple_active"], 1);

    let superseded = call(
        &state,
        "claim.supersede",
        json!({"claim_id": claim_id, "replacement_claim_id": second_id}),
    )
    .await;
    assert!(superseded.error.is_none(), "{:?}", superseded.error);
    assert_eq!(
        superseded.result.unwrap()["superseded"]["status"],
        "superseded"
    );

    let archived = call(&state, "claim.archive", json!({"claim_id": second_id})).await;
    assert!(archived.error.is_none(), "{:?}", archived.error);
    assert_eq!(archived.result.unwrap()["status"], "archived");
    let history = call(
        &state,
        "claim.history",
        json!({"claim_id": second_id, "limit": 20}),
    )
    .await;
    assert!(history.error.is_none(), "{:?}", history.error);
    let history = history.result.expect("claim history");
    assert_eq!(history["truncated"], false);
    assert!(
        history["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["kind"] == "archived")
    );

    let missing = call(
        &state,
        "claim.list",
        json!({"project_id": "missing-project"}),
    )
    .await;
    assert!(missing.error.is_some(), "missing project must fail");
}

#[tokio::test]
async fn session_secret_exposure_rpc_is_read_only_and_never_echoes_the_secret() {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    let store = Store::open(data.path()).unwrap();
    let project = store
        .add_project(repo.path().to_str().unwrap(), Some("secret-rpc"))
        .unwrap();
    let session = store.create_session(&project.id, "secret rpc").unwrap();
    let engine = Engine::new(store);
    let secret = "sk_live_1234567890abcdef";
    engine
        .append_message(
            &session.id,
            "assistant",
            &format!("Authorization: Bearer {secret}"),
            json!([]),
            None,
        )
        .await
        .unwrap();
    let before = engine
        .list_events(session.id.clone(), 0, 200)
        .await
        .unwrap()
        .len();
    let state = app_state(data.path(), engine.clone());

    let response = call(
        &state,
        "session.secret_exposure",
        json!({"session_id": session.id, "limit": 50}),
    )
    .await;
    assert!(response.error.is_none(), "{:?}", response.error);
    let result = response.result.expect("exposure result");
    assert_eq!(result["read_only"], true);
    assert_eq!(result["pattern_only"], true);
    assert!(result["findings"].as_u64().unwrap() >= 1);
    assert!(!serde_json::to_string(&result).unwrap().contains(secret));
    assert!(crate::dispatch::daemon_safe_mode_rpc_allowed(
        "session.secret_exposure"
    ));
    let after = state
        .engine
        .list_events(session.id.clone(), 0, 200)
        .await
        .unwrap()
        .len();
    assert_eq!(before, after, "secret exposure must not append events");
}
