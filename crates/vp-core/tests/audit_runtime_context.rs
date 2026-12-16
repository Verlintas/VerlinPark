//! Regression tests for the 2026-12-16 runtime/context/run-loop audit:
//! parallel tool dispatch parity (aliases, schema rejection, failure guard,
//! shell parallel eligibility/order/fallback) and cancellation/ordering.

use std::collections::VecDeque;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::json;
use tempfile::TempDir;
use vp_core::Engine;
use vp_core::agent::{AgentConfig, AgentService, CapacityController, ScopeLocks};
use vp_core::tools::ToolRegistry;
use vp_protocol::types::{ApprovalMode, RoleModels, Session};
use vp_providers::{
    ChatRequest, EventStream, Provider, ProviderCacheCapabilities, ProviderError, StreamEvent,
    ToolCall,
};
use vp_store::Store;

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    std::fs::write(path.join("README.md"), "audit runtime regression repo\n").unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.email", "audit@verlinpark.local"],
        vec!["config", "user.name", "VerlinPark Audit"],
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

struct ScriptProvider {
    responses: Mutex<VecDeque<Vec<StreamEvent>>>,
}

#[async_trait]
impl Provider for ScriptProvider {
    fn id(&self) -> &str {
        "audit-script"
    }

    fn cache_capabilities(&self) -> ProviderCacheCapabilities {
        ProviderCacheCapabilities::openai_compatible()
    }

    async fn stream_chat(&self, _request: ChatRequest) -> Result<EventStream, ProviderError> {
        let events = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(final_turn);
        Ok(Box::pin(futures_util::stream::iter(
            events.into_iter().map(Ok),
        )))
    }
}

fn tool_turn(calls: Vec<ToolCall>) -> Vec<StreamEvent> {
    let mut events = calls
        .into_iter()
        .map(StreamEvent::ToolCall)
        .collect::<Vec<_>>();
    events.push(StreamEvent::Done);
    events
}

fn final_turn() -> Vec<StreamEvent> {
    vec![StreamEvent::TextDelta("complete".into()), StreamEvent::Done]
}

fn fixture(responses: Vec<Vec<StreamEvent>>) -> (TempDir, Engine, AgentService, String) {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path().join("data")).unwrap();
    let engine = Engine::new(store);
    let repo = dir.path().join("repo");
    init_repo(&repo);
    let project = engine
        .store()
        .add_project(repo.to_str().unwrap(), Some("audit-runtime-project"))
        .unwrap();
    let provider = Arc::new(ScriptProvider {
        responses: Mutex::new(VecDeque::from(responses)),
    });
    let config = AgentConfig {
        provider,
        provider_name: "openai-compatible".to_string(),
        model: "test-model".to_string(),
        role_models: RoleModels::default(),
        base_url: None,
        max_turns: Some(12),
        max_tokens: Some(512),
        max_managers: 3,
        max_workers: 4,
        max_labour: 4,
        auto_expand_workers: false,
        integration_command: None,
        tools: ToolRegistry::default_tools(),
        max_active_sessions: 4,
        scope_locks: Arc::new(ScopeLocks::with_store(engine.store().clone())),
        capacity: Arc::new(CapacityController::new(12, 24)),
        provider_idle_timeout_secs: 30,
        question_timeout_secs: 60,
        approval_mode: ApprovalMode::Smart,
        delegate_approvals: false,
        approval_timeout_secs: 600,
        compact_after_tokens: 0,
        compact_keep_messages: 8,
        compact_keep_tokens: 1_000_000,
        compact_prepare_ratio: 0.6,
        context_window: 0,
    };
    let service = AgentService::configured(engine.clone(), config);
    (dir, engine, service, project.id)
}

async fn wait_for_idle(engine: &Engine, session_id: &str) -> Session {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let session = engine
            .store()
            .get_session(session_id)
            .unwrap()
            .expect("session exists");
        if matches!(session.status.as_str(), "idle" | "failed" | "cancelled") {
            return session;
        }
        assert!(
            Instant::now() < deadline,
            "session {session_id} did not finish: {}",
            session.status
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn all_events(engine: &Engine, session_id: &str) -> Vec<vp_protocol::types::Event> {
    let mut all = Vec::new();
    let mut since = 0u64;
    loop {
        let page = engine
            .list_events(session_id.to_string(), since, 1_000)
            .await
            .unwrap();
        let Some(last) = page.last() else {
            break;
        };
        let next = last.seq.saturating_add(1);
        all.extend(page);
        if next <= since {
            break;
        }
        since = next;
    }
    all
}

#[tokio::test]
async fn parallel_read_batch_normalizes_read_tool_output_alias_and_preserves_order() {
    let (_dir, engine, service, project_id) = fixture(vec![
        tool_turn(vec![
            ToolCall {
                id: "call_read".into(),
                name: "read_file".into(),
                arguments: json!({"path": "README.md"}).to_string(),
            },
            ToolCall {
                id: "call_output".into(),
                name: "read_tool_output".into(),
                arguments: json!({"output_ref": "missing-handle"}).to_string(),
            },
        ]),
        final_turn(),
    ]);
    let session = engine
        .create_session(project_id, "parallel alias".into(), None)
        .await
        .unwrap();
    service.start(&session.id, "parallel alias").await.unwrap();
    let session = wait_for_idle(&engine, &session.id).await;
    assert_eq!(session.status, "idle");
    let events = all_events(&engine, &session.id).await;
    assert!(
        events
            .iter()
            .any(|event| event.kind == "tool.started" && event.payload["parallel"] == true)
    );
    let finished = events
        .iter()
        .filter(|event| event.kind == "tool.finished")
        .collect::<Vec<_>>();
    assert_eq!(finished.len(), 2);
    assert_eq!(finished[0].payload["name"], "read_file");
    assert_eq!(finished[0].payload["is_error"], false);
    assert_eq!(finished[1].payload["name"], "read_tool_output");
    // The alias must be normalized before schema validation; the only error is
    // the missing opaque handle, never an INVALID_ARGUMENT missing-handle shape.
    assert_ne!(finished[1].payload["error_code"], "INVALID_ARGUMENT");
}

#[tokio::test]
async fn parallel_batch_schema_invalid_arguments_fall_back_to_typed_rejection() {
    let (_dir, engine, service, project_id) = fixture(vec![
        tool_turn(vec![
            ToolCall {
                id: "call_bad".into(),
                name: "read_file".into(),
                arguments: json!({}).to_string(),
            },
            ToolCall {
                id: "call_good".into(),
                name: "read_file".into(),
                arguments: json!({"path": "README.md"}).to_string(),
            },
        ]),
        final_turn(),
    ]);
    let session = engine
        .create_session(project_id, "parallel schema".into(), None)
        .await
        .unwrap();
    service.start(&session.id, "parallel schema").await.unwrap();
    let session = wait_for_idle(&engine, &session.id).await;
    assert_eq!(session.status, "idle");
    let events = all_events(&engine, &session.id).await;
    let started = events
        .iter()
        .filter(|event| event.kind == "tool.started")
        .collect::<Vec<_>>();
    assert!(
        started
            .iter()
            .all(|event| event.payload["tool_call_id"] != "call_bad"),
        "schema-invalid call must be rejected before tool.started"
    );
    assert!(
        started
            .iter()
            .any(|event| event.payload["tool_call_id"] == "call_good")
    );
    let finished = events
        .iter()
        .filter(|event| event.kind == "tool.finished")
        .collect::<Vec<_>>();
    let bad = finished
        .iter()
        .find(|event| event.payload["tool_call_id"] == "call_bad")
        .expect("invalid call gets a typed tool result");
    assert_eq!(bad.payload["error_code"], "INVALID_ARGUMENT");
    let good = finished
        .iter()
        .find(|event| event.payload["tool_call_id"] == "call_good")
        .expect("valid sibling still executes");
    assert_eq!(good.payload["is_error"], false);
}

#[tokio::test]
async fn parallel_batch_failures_observe_the_tool_failure_guard() {
    let mut responses = Vec::new();
    for turn in 0..3 {
        responses.push(tool_turn(vec![
            ToolCall {
                id: format!("call_missing_a_{turn}"),
                name: "read_file".into(),
                arguments: json!({"path": format!("missing-a-{turn}.txt")}).to_string(),
            },
            ToolCall {
                id: format!("call_missing_b_{turn}"),
                name: "read_file".into(),
                arguments: json!({"path": format!("missing-b-{turn}.txt")}).to_string(),
            },
        ]));
    }
    responses.push(final_turn());
    let (_dir, engine, service, project_id) = fixture(responses);
    let session = engine
        .create_session(project_id, "parallel guard".into(), None)
        .await
        .unwrap();
    service.start(&session.id, "parallel guard").await.unwrap();
    let session = wait_for_idle(&engine, &session.id).await;
    assert_eq!(session.status, "failed");
    let events = all_events(&engine, &session.id).await;
    let loop_event = events
        .iter()
        .find(|event| event.kind == "agent.tool_failure_loop")
        .expect("parallel failures must hit the tool failure guard");
    assert_eq!(loop_event.payload["tool"], "read_file");
    assert_eq!(loop_event.payload["attempts"], 6);
    assert_eq!(loop_event.payload["parallel"], true);
}

#[tokio::test]
async fn parallel_shell_runs_concurrently_and_returns_results_in_call_order() {
    let (_dir, engine, service, project_id) = fixture(vec![
        tool_turn(vec![
            ToolCall {
                id: "call_shell_one".into(),
                name: "shell".into(),
                arguments: json!({"command": "sleep 1; printf one", "parallel": true}).to_string(),
            },
            ToolCall {
                id: "call_shell_two".into(),
                name: "shell".into(),
                arguments: json!({"command": "sleep 1; printf two", "parallel": true}).to_string(),
            },
        ]),
        final_turn(),
    ]);
    let session = engine
        .create_session(project_id, "parallel shell".into(), None)
        .await
        .unwrap();
    let started = Instant::now();
    service.start(&session.id, "parallel shell").await.unwrap();
    let session = wait_for_idle(&engine, &session.id).await;
    let elapsed = started.elapsed();
    assert_eq!(session.status, "idle");
    assert!(
        elapsed < Duration::from_millis(1_800),
        "two 1s parallel shell calls should overlap, took {:?}",
        elapsed
    );
    let events = all_events(&engine, &session.id).await;
    let tool_events = events
        .iter()
        .filter(|event| matches!(event.kind.as_str(), "tool.started" | "tool.finished"))
        .collect::<Vec<_>>();
    let started_events = tool_events
        .iter()
        .filter(|event| event.kind == "tool.started")
        .collect::<Vec<_>>();
    assert_eq!(started_events.len(), 2);
    assert_eq!(started_events[0].payload["tool_call_id"], "call_shell_one");
    assert_eq!(started_events[1].payload["tool_call_id"], "call_shell_two");
    let finished = tool_events
        .iter()
        .filter(|event| event.kind == "tool.finished")
        .collect::<Vec<_>>();
    // Results are assembled in the original provider call order even though
    // the shell siblings run concurrently.
    assert_eq!(finished.len(), 2);
    assert_eq!(finished[0].payload["tool_call_id"], "call_shell_one");
    assert_eq!(finished[0].payload["is_error"], false);
    assert_eq!(finished[1].payload["tool_call_id"], "call_shell_two");
    assert_eq!(finished[1].payload["is_error"], false);
    let messages = engine.list_messages(&session.id).await.unwrap();
    let tool_messages = messages
        .iter()
        .filter(|message| message.role == "tool")
        .collect::<Vec<_>>();
    assert_eq!(tool_messages.len(), 2);
    assert_eq!(
        tool_messages[0].tool_call_id.as_deref(),
        Some("call_shell_one")
    );
    assert_eq!(
        tool_messages[1].tool_call_id.as_deref(),
        Some("call_shell_two")
    );
}

#[tokio::test]
async fn non_parallel_shell_sibling_forces_the_whole_batch_sequential() {
    let (_dir, engine, service, project_id) = fixture(vec![
        tool_turn(vec![
            ToolCall {
                id: "call_shell_one".into(),
                name: "shell".into(),
                arguments: json!({"command": "printf one", "parallel": true}).to_string(),
            },
            ToolCall {
                id: "call_shell_two".into(),
                name: "shell".into(),
                arguments: json!({"command": "printf two"}).to_string(),
            },
        ]),
        final_turn(),
    ]);
    let session = engine
        .create_session(project_id, "sequential shell".into(), None)
        .await
        .unwrap();
    service
        .start(&session.id, "sequential shell")
        .await
        .unwrap();
    let session = wait_for_idle(&engine, &session.id).await;
    assert_eq!(session.status, "idle");
    let events = all_events(&engine, &session.id).await;
    let order = events
        .iter()
        .filter(|event| matches!(event.kind.as_str(), "tool.started" | "tool.finished"))
        .map(|event| {
            format!(
                "{}:{}",
                event.kind,
                event
                    .payload
                    .get("tool_call_id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        order,
        vec![
            "tool.started:call_shell_one",
            "tool.finished:call_shell_one",
            "tool.started:call_shell_two",
            "tool.finished:call_shell_two",
        ]
    );
}
