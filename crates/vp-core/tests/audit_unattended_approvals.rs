//! Regression tests for the 2026-12-16 audit approval/unattended findings:
//! Unattended HostState/External/escalate handling, experimental-tool consent
//! enforcement at execution time, and cooperative cancellation of
//! token-observing shell tools.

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
use vp_protocol::types::{ApprovalMode, ApprovalTemplateCreateParams, RoleModels};
use vp_providers::{
    ChatRequest, EventStream, Provider, ProviderCacheCapabilities, ProviderError, StreamEvent,
    ToolCall,
};
use vp_store::Store;

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    std::fs::write(path.join("README.md"), "audit regression repo\n").unwrap();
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
            .unwrap_or_else(|| vec![StreamEvent::TextDelta("done".into()), StreamEvent::Done]);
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

fn service(
    engine: &Engine,
    provider: Arc<ScriptProvider>,
    approval_mode: ApprovalMode,
    delegate_approvals: bool,
) -> AgentService {
    let config = AgentConfig {
        provider,
        provider_name: "openai-compatible".to_string(),
        model: "test-model".to_string(),
        role_models: RoleModels::default(),
        base_url: None,
        max_turns: Some(4),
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
        approval_mode,
        delegate_approvals,
        approval_timeout_secs: 600,
        compact_after_tokens: 0,
        compact_keep_messages: 8,
        compact_keep_tokens: 1_000_000,
        compact_prepare_ratio: 0.6,
        context_window: 0,
    };
    AgentService::configured(engine.clone(), config)
}

fn fixture(responses: Vec<Vec<StreamEvent>>) -> (TempDir, Engine, AgentService, String) {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path().join("data")).unwrap();
    let engine = Engine::new(store);
    let repo = dir.path().join("repo");
    init_repo(&repo);
    let project = engine
        .store()
        .add_project(repo.to_str().unwrap(), Some("audit-project"))
        .unwrap();
    // AP-3 gates direct Unattended starts on the CUSTOS admission policy; these
    // tests exercise tool-level unattended approvals under the Observer ack.
    engine
        .store()
        .set_project_custos_policy(
            &project.id,
            &vp_protocol::custos::ProjectCustosPolicy {
                observer_unattended_ack: true,
                observer_ack_at: Some(vp_protocol::now_rfc3339()),
                ..vp_protocol::custos::ProjectCustosPolicy::default()
            },
        )
        .unwrap();
    let provider = Arc::new(ScriptProvider {
        responses: Mutex::new(VecDeque::from(responses)),
    });
    let service = service(&engine, provider, ApprovalMode::Unattended, true);
    (dir, engine, service, project.id)
}

async fn wait_for_idle(engine: &Engine, session_id: &str) -> vp_protocol::types::Session {
    let deadline = Instant::now() + Duration::from_secs(10);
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

#[tokio::test]
async fn unattended_host_state_shell_is_denied_without_approval_or_wait() {
    let (_dir, engine, service, project_id) = fixture(vec![
        tool_turn(vec![ToolCall {
            id: "call_osascript".into(),
            name: "shell".into(),
            arguments: json!({"command": "osascript -e 'display dialog \"hi\"'"}).to_string(),
        }]),
        final_turn(),
    ]);
    let session = engine
        .create_session(project_id, "unattended host state".into(), None)
        .await
        .unwrap();
    let started = Instant::now();
    service
        .start(&session.id, "unattended host state")
        .await
        .unwrap();
    let session = wait_for_idle(&engine, &session.id).await;
    assert_eq!(session.status, "idle");
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "unattended HostState request must not wait for a human"
    );
    let events = engine
        .list_events(session.id.clone(), 0, 300)
        .await
        .unwrap();
    assert!(
        events.iter().any(|event| {
            event.kind == "permission.denied"
                && event.payload["tool"] == "shell"
                && event.payload["risk"] == "host_state"
        }),
        "expected permission.denied for HostState shell"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.kind.starts_with("approval.")),
        "unattended HostState denial must not create approval or review events"
    );
    assert!(
        events.iter().any(|event| {
            event.kind == "tool.finished"
                && event.payload["name"] == "shell"
                && event.payload["error_code"] == "PERMISSION_DENIED"
        }),
        "expected typed PERMISSION_DENIED tool result"
    );
    assert!(
        engine
            .list_approvals(Some(session.id.clone()))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn unattended_external_without_supervisor_denies_immediately() {
    let (_dir, engine, service, project_id) = fixture(vec![
        tool_turn(vec![ToolCall {
            id: "call_curl".into(),
            name: "shell".into(),
            arguments: json!({"command": "curl -s https://example.com"}).to_string(),
        }]),
        final_turn(),
    ]);
    let session = engine
        .create_session(project_id, "unattended external".into(), None)
        .await
        .unwrap();
    let started = Instant::now();
    service
        .start(&session.id, "unattended external")
        .await
        .unwrap();
    let session = wait_for_idle(&engine, &session.id).await;
    assert_eq!(session.status, "idle");
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "unattended External request without a supervisor must not wait for a human"
    );
    let events = engine
        .list_events(session.id.clone(), 0, 300)
        .await
        .unwrap();
    assert!(
        events
            .iter()
            .any(|event| { event.kind == "permission.denied" && event.payload["tool"] == "shell" }),
        "expected permission.denied for unreviewed External shell"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.kind.starts_with("approval.")),
        "no approval row or review should be created when no supervisor exists"
    );
    assert!(
        engine
            .list_approvals(Some(session.id.clone()))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn unattended_escalate_template_denies_immediately_without_review() {
    let (_dir, engine, service, project_id) = fixture(vec![
        tool_turn(vec![ToolCall {
            id: "call_write".into(),
            name: "write_file".into(),
            arguments: json!({"path": "escalated.txt", "content": "x\n"}).to_string(),
        }]),
        final_turn(),
    ]);
    let created = engine
        .create_approval_template(ApprovalTemplateCreateParams {
            project_id: project_id.clone(),
            name: "escalate writes".into(),
            tool_pattern: "write_file".into(),
            risk_levels: vec!["workspace_write".into()],
            path_globs: Vec::new(),
            action: "escalate".into(),
            expires_at: None,
            max_uses: None,
            created_by: Some("audit-test".into()),
        })
        .await
        .unwrap();
    assert_eq!(created.template.action, "escalate");
    let session = engine
        .create_session(project_id, "unattended escalate".into(), None)
        .await
        .unwrap();
    let started = Instant::now();
    service
        .start(&session.id, "unattended escalate")
        .await
        .unwrap();
    let session = wait_for_idle(&engine, &session.id).await;
    assert_eq!(session.status, "idle");
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "unattended escalate template must not block on a human"
    );
    let events = engine
        .list_events(session.id.clone(), 0, 300)
        .await
        .unwrap();
    assert!(events.iter().any(|event| {
        event.kind == "permission.denied"
            && event
                .payload
                .get("reason")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|reason| reason.contains("unattended"))
    }));
    assert!(
        !events
            .iter()
            .any(|event| event.kind.starts_with("approval.")),
        "escalate in unattended mode must not create an approval row or review"
    );
    assert!(
        engine
            .list_approvals(Some(session.id.clone()))
            .await
            .unwrap()
            .is_empty()
    );
    if let Some(worktree) = session.worktree {
        assert!(
            !Path::new(&worktree).join("escalated.txt").exists(),
            "denied escalated write must not execute"
        );
    }
}

#[tokio::test]
async fn hidden_experimental_tools_are_rejected_without_project_consent() {
    let (_dir, engine, service, project_id) = fixture(vec![
        tool_turn(vec![
            ToolCall {
                id: "call_script".into(),
                name: "run_script".into(),
                arguments: json!({"script": "return 1"}).to_string(),
            },
            ToolCall {
                id: "call_computer".into(),
                name: "computer".into(),
                arguments: json!({"action": "snapshot"}).to_string(),
            },
        ]),
        final_turn(),
    ]);
    let session = engine
        .create_session(project_id, "hidden experimental".into(), None)
        .await
        .unwrap();
    service
        .start(&session.id, "hidden experimental")
        .await
        .unwrap();
    let session = wait_for_idle(&engine, &session.id).await;
    assert_eq!(session.status, "idle");
    let events = engine
        .list_events(session.id.clone(), 0, 300)
        .await
        .unwrap();
    for tool in ["run_script", "computer"] {
        assert!(
            events.iter().any(|event| {
                event.kind == "tool.finished"
                    && event.payload["name"] == tool
                    && event.payload["error_code"] == "PERMISSION_DENIED"
            }),
            "hidden {tool} call without consent must return typed PERMISSION_DENIED"
        );
        assert!(
            !events
                .iter()
                .any(|event| { event.kind == "tool.started" && event.payload["name"] == tool }),
            "hidden {tool} call without consent must not execute"
        );
    }
    assert!(
        engine
            .list_approvals(Some(session.id.clone()))
            .await
            .unwrap()
            .is_empty(),
        "consent denial must happen before the approval broker"
    );
}

#[tokio::test]
async fn cooperative_cancel_interrupts_token_observing_shell() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path().join("data")).unwrap();
    let engine = Engine::new(store);
    let repo = dir.path().join("repo");
    init_repo(&repo);
    let project = engine
        .store()
        .add_project(repo.to_str().unwrap(), Some("audit-cancel"))
        .unwrap();
    let provider = Arc::new(ScriptProvider {
        responses: Mutex::new(VecDeque::from(vec![
            tool_turn(vec![ToolCall {
                id: "call_sleep".into(),
                name: "shell".into(),
                arguments: json!({"command": "sleep 30"}).to_string(),
            }]),
            final_turn(),
        ])),
    });
    // Smart allows ordinary sandboxed shell commands, so the long-running
    // shell actually starts and cancellation must interrupt it.
    let smart = service(&engine, provider, ApprovalMode::Smart, false);
    let session = engine
        .create_session(project.id, "cancel shell".into(), None)
        .await
        .unwrap();
    smart.start(&session.id, "cancel shell").await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let events = engine
            .list_events(session.id.clone(), 0, 200)
            .await
            .unwrap();
        if events
            .iter()
            .any(|event| event.kind == "tool.started" && event.payload["name"] == "shell")
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "shell tool never started for cancellation test"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(smart.cancel(&session.id));
    let session = wait_for_idle(&engine, &session.id).await;
    assert_eq!(session.status, "cancelled");
}
