use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;
use vp_protocol::now_rfc3339;
use vp_protocol::types::{
    EffectReceipt, Event, RunBudgetSnapshot, RunCheckpoint, RunFailure, RunStep, RunToolCall,
    Session, SessionRun, SessionRunPolicy,
};
use vp_providers::ChatRequest;

use crate::Engine;
use crate::tools::ToolOutput;

/// These tools mutate files or worktree metadata. A completed journal entry is
/// never silently executed a second time within the same resume lineage.
pub(crate) const WRITE_TOOLS: &[&str] = &["write_file", "edit_file", "apply_patch", "file_manage"];

/// Side-effecting or ambiguous tools that cannot be safely classified as pure
/// reads. They are not hard-blocked (the journal cannot prove what happened),
/// but interrupted/missing outcomes are surfaced as unknown.
pub(crate) const AMBIGUOUS_TOOLS: &[&str] = &["shell", "process", "local_http", "browser"];

const MAX_OBJECTIVE_CHARS: usize = vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS;
const MAX_RESULT_CHARS: usize = vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS;
const MAX_NOTE_CHARS: usize = 4_000;
const MAX_NOTE_TOOLS: usize = 24;
const MAX_ERROR_CHARS: usize = 2_000;
const STEP_KINDS: &[&str] = &[
    "model_request",
    "tool_call",
    "compaction",
    "approval",
    "question",
];

/// The in-memory handle for one running attempt. It owns the durable run row
/// identity and, for a resumed run, the duplicate-write gate.
pub(crate) struct RunJournal {
    pub run: SessionRun,
    worktree: PathBuf,
    gate: Option<ResumeGate>,
    finished: std::sync::atomic::AtomicBool,
}

impl RunJournal {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn begin(
        engine: &Engine,
        session: &Session,
        project_id: &str,
        agent_id: &str,
        agent_name: &str,
        agent_role: &str,
        task_id: Option<&str>,
        department: Option<&str>,
        objective: &str,
        provider: &str,
        model: &str,
        worktree: &Path,
        budget: RunBudgetSnapshot,
        top_level: bool,
    ) -> Result<Self> {
        let run_id = Uuid::now_v7().to_string();
        let now = now_rfc3339();
        let head = worktree_head(worktree.to_path_buf()).await;
        let plan_revision = engine.current_plan_revision(&session.id).await?;
        let runtime_snapshot = engine
            .pin_run_snapshot(session, plan_revision, agent_role, task_id)
            .await?;
        let run = SessionRun {
            run_id: run_id.clone(),
            session_id: session.id.clone(),
            project_id: project_id.to_string(),
            agent_id: agent_id.to_string(),
            agent_name: agent_name.chars().take(120).collect(),
            agent_role: agent_role.to_string(),
            task_id: task_id.map(str::to_string),
            department: department.map(str::to_string),
            objective: truncate_chars(objective, MAX_OBJECTIVE_CHARS),
            provider: provider.to_string(),
            model: model.to_string(),
            status: "running".to_string(),
            attempt: 1,
            resumed_from_run_id: None,
            resume_root_id: run_id,
            top_level,
            started_at: now.clone(),
            updated_at: now,
            ended_at: None,
            budget,
            worktree_head: head,
            plan_revision,
            runtime_snapshot: Some(runtime_snapshot),
            last_event_seq: 0,
            failure: None,
        };
        let store = engine.store().clone();
        let stored = tokio::task::spawn_blocking(move || store.start_session_run(&run)).await??;
        engine.broadcast_event(stored.1);
        Ok(Self {
            run: stored.0,
            worktree: worktree.to_path_buf(),
            gate: None,
            finished: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Build the handle for a successor attempt after `mark_session_run_resumed`
    /// has already inserted the new run row and its events.
    pub(crate) fn resumed(run: SessionRun, worktree: PathBuf, gate: Option<ResumeGate>) -> Self {
        Self {
            run,
            worktree,
            gate,
            finished: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(crate) fn id(&self) -> &str {
        &self.run.run_id
    }

    pub(crate) async fn checkpoint(
        &self,
        engine: &Engine,
        turn: u32,
        budget: RunBudgetSnapshot,
    ) -> Result<RunCheckpoint> {
        let (event_cursor, message_cursor) = journal_cursors(engine, &self.run.session_id).await?;
        let checkpoint = RunCheckpoint {
            checkpoint_id: Uuid::now_v7().to_string(),
            run_id: self.run.run_id.clone(),
            session_id: self.run.session_id.clone(),
            seq: 0,
            turn,
            message_cursor,
            event_cursor,
            budget,
            worktree_head: worktree_head(self.worktree.clone()).await,
            plan_revision: engine.current_plan_revision(&self.run.session_id).await?,
            created_at: now_rfc3339(),
        };
        let store = engine.store().clone();
        let stored =
            tokio::task::spawn_blocking(move || store.record_run_checkpoint(&checkpoint)).await??;
        engine.broadcast_event(stored.1.clone());
        Ok(stored.0)
    }

    pub(crate) async fn model_intent(
        &self,
        engine: &Engine,
        turn: u32,
        request: &ChatRequest,
    ) -> Result<RunStep> {
        let input_hash = hash_request(request)?;
        let step = RunStep {
            step_id: Uuid::now_v7().to_string(),
            run_id: self.run.run_id.clone(),
            session_id: self.run.session_id.clone(),
            seq: 0,
            turn,
            kind: "model_request".to_string(),
            status: "intent".to_string(),
            input_hash,
            output_hash: String::new(),
            payload: serde_json::json!({
                "turn": turn,
                "model": request.model,
                "messages": request.messages.len(),
                "tools": request.tools.len(),
                "max_tokens": request.max_tokens,
                "system_chars": request.system.as_ref().map(|system| system.chars().count()),
            }),
            created_at: now_rfc3339(),
            updated_at: now_rfc3339(),
        };
        let store = engine.store().clone();
        let stored = tokio::task::spawn_blocking(move || store.record_run_step_intent(&step, None))
            .await??;
        for event in &stored.1 {
            engine.broadcast_event(event.clone());
        }
        Ok(stored.0)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn model_completed(
        &self,
        engine: &Engine,
        step: &RunStep,
        assistant_message_id: Option<&str>,
        text: &str,
        tool_calls: &[vp_providers::ToolCall],
        input_tokens: u64,
        output_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        estimated: bool,
    ) -> Result<()> {
        let mut completed = step.clone();
        completed.status = "completed".to_string();
        completed.output_hash = hash_json(&serde_json::json!({
            "text": text,
            "tool_calls": tool_calls,
        }))?;
        completed.payload = serde_json::json!({
            "turn": step.turn,
            "assistant_message_id": assistant_message_id,
            "text_chars": text.chars().count(),
            "tool_calls": tool_calls.iter().map(|call| call.name.clone()).collect::<Vec<_>>(),
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
            "cache_read_tokens": cache_read_tokens,
            "cache_write_tokens": cache_write_tokens,
            "estimated": estimated,
        });
        completed.updated_at = now_rfc3339();
        self.complete_step(engine, completed, None).await?;
        Ok(())
    }

    pub(crate) async fn model_failed(
        &self,
        engine: &Engine,
        step: &RunStep,
        error: &str,
    ) -> Result<()> {
        let mut completed = step.clone();
        completed.status = "failed".to_string();
        completed.payload = serde_json::json!({
            "turn": step.turn,
            "error": truncate_chars(error, MAX_ERROR_CHARS),
        });
        completed.updated_at = now_rfc3339();
        self.complete_step(engine, completed, None).await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn tool_intent(
        &self,
        engine: &Engine,
        turn: u32,
        tool_call_id: &str,
        tool_name: &str,
        input: &Value,
        effect: Option<&EffectReceipt>,
    ) -> Result<(RunStep, RunToolCall, Option<vp_store::store::EffectBegin>)> {
        self.tool_intent_inner(engine, turn, tool_call_id, tool_name, input, effect, false)
            .await
    }

    /// Journal a write replayed from a prior attempt as a normal intent. The
    /// replay is completed with its own `run_tool_calls` row in this attempt,
    /// so a failure after the replay leaves a durable completed write that a
    /// later resume can replay instead of executing the write again.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn tool_replay_intent(
        &self,
        engine: &Engine,
        turn: u32,
        tool_call_id: &str,
        tool_name: &str,
        input: &Value,
    ) -> Result<(RunStep, RunToolCall, Option<vp_store::store::EffectBegin>)> {
        self.tool_intent_inner(engine, turn, tool_call_id, tool_name, input, None, true)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn tool_intent_inner(
        &self,
        engine: &Engine,
        turn: u32,
        tool_call_id: &str,
        tool_name: &str,
        input: &Value,
        effect: Option<&EffectReceipt>,
        replay: bool,
    ) -> Result<(RunStep, RunToolCall, Option<vp_store::store::EffectBegin>)> {
        let fingerprint = tool_fingerprint(tool_name, input)?;
        let now = now_rfc3339();
        let mut payload = serde_json::json!({
            "turn": turn,
            "tool_call_id": tool_call_id,
            "tool_name": tool_name,
        });
        if replay && let Some(object) = payload.as_object_mut() {
            object.insert("journal_replay".to_string(), Value::Bool(true));
        }
        let step = RunStep {
            step_id: Uuid::now_v7().to_string(),
            run_id: self.run.run_id.clone(),
            session_id: self.run.session_id.clone(),
            seq: 0,
            turn,
            kind: "tool_call".to_string(),
            status: "intent".to_string(),
            input_hash: fingerprint.clone(),
            output_hash: String::new(),
            payload,
            created_at: now.clone(),
            updated_at: now.clone(),
        };
        let tool = RunToolCall {
            run_id: self.run.run_id.clone(),
            session_id: self.run.session_id.clone(),
            step_id: step.step_id.clone(),
            tool_call_id: tool_call_id.to_string(),
            tool_name: tool_name.to_string(),
            input_fingerprint: fingerprint,
            status: "intent".to_string(),
            result: None,
            error: None,
            consumed_by_run_id: None,
            consumed_at: None,
            created_at: now.clone(),
            updated_at: now,
        };
        let store = engine.store().clone();
        let tool_for_store = tool.clone();
        let effect_for_store = effect.cloned();
        let stored = tokio::task::spawn_blocking(move || {
            store.record_run_step_intent_with_effect(
                &step,
                Some(&tool_for_store),
                effect_for_store.as_ref(),
            )
        })
        .await??;
        for event in &stored.1 {
            engine.broadcast_event(event.clone());
        }
        // The store assigned a sequence; return the tool row that matches the
        // stored step identity (the input tool row is unchanged apart from seq).
        Ok((stored.0, tool, stored.2))
    }

    pub(crate) async fn tool_completed(
        &self,
        engine: &Engine,
        step: &RunStep,
        tool: &RunToolCall,
        output: &ToolOutput,
    ) -> Result<()> {
        self.tool_completed_with_effect(engine, step, tool, output, None, None)
            .await
    }

    /// Complete a tool step, settle its effect receipt, and append the
    /// provider-visible `tool.finished` event in one transaction. A crash
    /// between these writes is impossible: either all four rows/events commit
    /// or none do.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn tool_completed_with_effect(
        &self,
        engine: &Engine,
        step: &RunStep,
        tool: &RunToolCall,
        output: &ToolOutput,
        effect: Option<&EffectReceipt>,
        tool_finished: Option<(&str, Value)>,
    ) -> Result<()> {
        let mut completed_step = step.clone();
        completed_step.status = if output.is_error {
            "failed".to_string()
        } else {
            "completed".to_string()
        };
        completed_step.output_hash = hash_json(&serde_json::json!({
            "content": output.content,
            "is_error": output.is_error,
        }))?;
        let journal_replay = step
            .payload
            .get("journal_replay")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        completed_step.payload = serde_json::json!({
            "turn": step.turn,
            "tool_call_id": tool.tool_call_id,
            "tool_name": tool.tool_name,
            "is_error": output.is_error,
            "error_code": output
                .failure
                .as_ref()
                .map(|failure| failure.code.as_str()),
            "retryable": output
                .failure
                .as_ref()
                .is_some_and(|failure| failure.retryable),
        });
        if journal_replay && let Some(object) = completed_step.payload.as_object_mut() {
            object.insert("journal_replay".to_string(), Value::Bool(true));
        }
        completed_step.updated_at = now_rfc3339();
        let mut completed_tool = tool.clone();
        completed_tool.status = completed_step.status.clone();
        completed_tool.result = Some(bounded_tool_result(output));
        completed_tool.error = output.is_error.then(|| {
            crate::tooling::redaction::redact_persisted_text(&truncate_chars(
                &output.content,
                MAX_ERROR_CHARS,
            ))
        });
        completed_tool.updated_at = completed_step.updated_at.clone();
        let store = engine.store().clone();
        let effect = effect.cloned();
        let tool_finished = tool_finished.map(|(kind, payload)| (kind.to_string(), payload));
        let stored = tokio::task::spawn_blocking(move || {
            store.record_run_step_completed_with_effect(
                &completed_step,
                Some(&completed_tool),
                effect.as_ref(),
                tool_finished
                    .as_ref()
                    .map(|(kind, payload)| (kind.as_str(), payload.clone())),
            )
        })
        .await??;
        for event in &stored.2 {
            engine.broadcast_event(event.clone());
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn record_compaction(
        &self,
        engine: &Engine,
        turn: u32,
        before_event_cursor: u64,
        after_event_cursor: u64,
        messages: usize,
    ) -> Result<()> {
        let step = self
            .simple_intent(
                engine,
                turn,
                "compaction",
                serde_json::json!({
                    "turn": turn,
                    "before_event_cursor": before_event_cursor,
                    "after_event_cursor": after_event_cursor,
                    "messages": messages,
                }),
            )
            .await?;
        self.simple_completed(engine, &step, "compacted").await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn approval_intent(
        &self,
        engine: &Engine,
        turn: u32,
        approval_id: &str,
        tool_name: &str,
        tool_call_id: &str,
        risk: &str,
        reason: &str,
    ) -> Result<RunStep> {
        self.simple_intent(
            engine,
            turn,
            "approval",
            serde_json::json!({
                "turn": turn,
                "approval_id": approval_id,
                "tool_name": tool_name,
                "tool_call_id": tool_call_id,
                "risk": risk,
                "reason": truncate_chars(reason, 500),
            }),
        )
        .await
    }

    pub(crate) async fn approval_completed(
        &self,
        engine: &Engine,
        step: &RunStep,
        outcome: &str,
    ) -> Result<()> {
        self.simple_completed(engine, step, outcome).await
    }

    pub(crate) async fn question_intent(
        &self,
        engine: &Engine,
        turn: u32,
        question_id: &str,
        question: &str,
        options: &[String],
    ) -> Result<RunStep> {
        self.simple_intent(
            engine,
            turn,
            "question",
            serde_json::json!({
                "turn": turn,
                "question_id": question_id,
                "question": truncate_chars(question, 500),
                "options": options,
            }),
        )
        .await
    }

    pub(crate) async fn question_completed(
        &self,
        engine: &Engine,
        step: &RunStep,
        outcome: &str,
    ) -> Result<()> {
        self.simple_completed(engine, step, outcome).await
    }

    async fn simple_intent(
        &self,
        engine: &Engine,
        turn: u32,
        kind: &str,
        payload: Value,
    ) -> Result<RunStep> {
        validate_step(kind, "intent")?;
        let now = now_rfc3339();
        let step = RunStep {
            step_id: Uuid::now_v7().to_string(),
            run_id: self.run.run_id.clone(),
            session_id: self.run.session_id.clone(),
            seq: 0,
            turn,
            kind: kind.to_string(),
            status: "intent".to_string(),
            input_hash: hash_json(&payload)?,
            output_hash: String::new(),
            payload,
            created_at: now.clone(),
            updated_at: now,
        };
        let store = engine.store().clone();
        let stored = tokio::task::spawn_blocking(move || store.record_run_step_intent(&step, None))
            .await??;
        for event in &stored.1 {
            engine.broadcast_event(event.clone());
        }
        Ok(stored.0)
    }

    async fn simple_completed(&self, engine: &Engine, step: &RunStep, outcome: &str) -> Result<()> {
        let mut completed = step.clone();
        completed.status = "completed".to_string();
        completed.output_hash = hash_json(&serde_json::json!({"outcome": outcome}))?;
        if let Some(object) = completed.payload.as_object_mut() {
            object.insert("outcome".to_string(), Value::String(outcome.to_string()));
        }
        completed.updated_at = now_rfc3339();
        self.complete_step(engine, completed, None).await
    }

    async fn complete_step(
        &self,
        engine: &Engine,
        step: RunStep,
        tool: Option<RunToolCall>,
    ) -> Result<()> {
        let store = engine.store().clone();
        let stored = tokio::task::spawn_blocking(move || {
            store.record_run_step_completed(&step, tool.as_ref())
        })
        .await??;
        for event in &stored.2 {
            engine.broadcast_event(event.clone());
        }
        Ok(())
    }

    pub(crate) async fn finish_completed(&self, engine: &Engine) -> Result<()> {
        self.finish(engine, "completed", None).await
    }

    pub(crate) async fn finish_failed(
        &self,
        engine: &Engine,
        kind: &str,
        message: &str,
    ) -> Result<()> {
        let failure = RunFailure {
            kind: kind.to_string(),
            message: truncate_chars(message, MAX_ERROR_CHARS),
        };
        self.finish(engine, "failed", Some(failure)).await
    }

    pub(crate) async fn finish_interrupted(
        &self,
        engine: &Engine,
        kind: &str,
        message: &str,
    ) -> Result<()> {
        let failure = RunFailure {
            kind: kind.to_string(),
            message: truncate_chars(message, MAX_ERROR_CHARS),
        };
        self.finish(engine, "interrupted", Some(failure)).await
    }

    /// A run that ended by handing off to a durable external-gate wait. This
    /// is a clean terminal state, not a crash: the continuation scheduler owns
    /// the next run, and `session.run.resume` deliberately does not replay it
    /// mid-wait.
    pub(crate) async fn finish_deferred(&self, engine: &Engine, message: &str) -> Result<()> {
        let failure = RunFailure {
            kind: "deferred".to_string(),
            message: truncate_chars(message, MAX_ERROR_CHARS),
        };
        self.finish(engine, "deferred", Some(failure)).await
    }

    async fn finish(
        &self,
        engine: &Engine,
        status: &str,
        failure: Option<RunFailure>,
    ) -> Result<()> {
        if self
            .finished
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return Ok(());
        }
        let status = status.to_string();
        // A transient SQLite/event failure must not leave a `running` row (the
        // caller historically downgraded this error to a warning). Retry the
        // terminal write a bounded number of times; a real "not running"
        // conflict is terminal and is not retried.
        const FINISH_ATTEMPTS: usize = 3;
        let mut last_error: Option<anyhow::Error> = None;
        for attempt in 0..FINISH_ATTEMPTS {
            let store = engine.store().clone();
            let run_id = self.run.run_id.clone();
            let failure_for_store = failure.clone();
            let status_for_store = status.clone();
            let stored = tokio::task::spawn_blocking(move || {
                store.finish_session_run(&run_id, &status_for_store, failure_for_store.as_ref())
            })
            .await;
            match stored {
                Ok(Ok(stored)) => {
                    engine.broadcast_event(stored.1);
                    return Ok(());
                }
                Ok(Err(error)) => {
                    if format!("{error:#}").contains("not running") {
                        last_error = Some(error);
                        break;
                    }
                    last_error = Some(error);
                }
                Err(error) => {
                    last_error = Some(error.into());
                }
            }
            if attempt + 1 < FINISH_ATTEMPTS {
                tokio::time::sleep(std::time::Duration::from_millis(25 * (attempt as u64 + 1)))
                    .await;
            }
        }
        // A failed terminal write must not make this handle look finished:
        // callers may retry the same finish at a later boundary, and the run
        // is still `running` in SQLite until a terminal transition commits.
        self.finished
            .store(false, std::sync::atomic::Ordering::SeqCst);
        Err(last_error.unwrap_or_else(|| anyhow!("run finish failed without an error")))
    }

    /// Ensure a reconstructed resume conversation is provider-valid: every
    /// assistant tool call in the persisted history must be followed by a tool
    /// result. Missing results are filled from the operational journal when
    /// possible, otherwise with an explicit unknown-outcome message. Synthetic
    /// results are for the provider request only; they are not persisted as
    /// session messages.
    pub(crate) async fn repair_resumed_conversation(
        &self,
        engine: &Engine,
        messages: &mut Vec<vp_providers::ChatMessage>,
    ) -> Result<()> {
        let store = engine.store().clone();
        let run_id = self.run.run_id.clone();
        let tools = tokio::task::spawn_blocking(move || store.list_run_lineage_tool_calls(&run_id))
            .await??;
        let mut by_call = std::collections::HashMap::new();
        for tool in tools {
            by_call.insert(tool.tool_call_id.clone(), tool);
        }
        let mut rebuilt = Vec::with_capacity(messages.len());
        let mut index = 0usize;
        while index < messages.len() {
            let message = messages[index].clone();
            rebuilt.push(message.clone());
            index += 1;
            let Some(calls) = message
                .tool_calls
                .as_ref()
                .filter(|_| message.role == "assistant")
            else {
                continue;
            };
            let mut end = index;
            let mut existing = std::collections::HashMap::new();
            while end < messages.len() && messages[end].role == "tool" {
                if let Some(id) = &messages[end].tool_call_id {
                    existing.insert(id.clone(), messages[end].clone());
                }
                end += 1;
            }
            for call in calls {
                if let Some(message) = existing.remove(&call.id) {
                    rebuilt.push(message);
                    continue;
                }
                let content = match by_call
                    .get(&call.id)
                    .filter(|tool| tool.tool_name == call.name)
                {
                    Some(tool) if tool.status == "completed" => {
                        let result = tool
                            .result
                            .as_ref()
                            .and_then(|result| result.get("content"))
                            .and_then(Value::as_str)
                            .unwrap_or("(journal result unavailable)");
                        format!(
                            "{}\n\n[durable journal] This tool call already completed in an interrupted attempt. The result above is recovered from the journal; the tool was not re-run.",
                            truncate_chars(result, MAX_RESULT_CHARS)
                        )
                    }
                    Some(tool) if tool.status == "failed" => format!(
                        "{}\n\n[durable journal] This tool call failed in an interrupted attempt and was not re-run.",
                        tool.error
                            .as_deref()
                            .map(|error| truncate_chars(error, MAX_ERROR_CHARS))
                            .unwrap_or_else(|| "tool failed".to_string())
                    ),
                    Some(_) => "Unknown outcome: the daemon stopped before this tool call committed a result. Verify the workspace/process state before assuming success. The tool was not re-run.".to_string(),
                    None => "Unknown outcome: no durable journal row exists for this tool call. Verify the workspace/process state before assuming success.".to_string(),
                };
                rebuilt.push(vp_providers::ChatMessage::tool(call.id.clone(), content));
            }
            index = end;
        }
        *messages = rebuilt;
        Ok(())
    }

    /// Check the duplicate-write gate before executing a tool. Returns a
    /// journaled result when this exact write already completed in a prior
    /// attempt. The source row is never consumed here: the caller journals the
    /// replay as its own completed row in the current attempt, so an attempt
    /// that fails after the replay can replay the result again instead of
    /// re-executing the write.
    pub(crate) async fn check_duplicate_write(
        &self,
        engine: &Engine,
        tool_name: &str,
        input: &Value,
    ) -> Result<Option<ToolOutput>> {
        let Some(gate) = &self.gate else {
            return Ok(None);
        };
        if !WRITE_TOOLS.contains(&tool_name) {
            return Ok(None);
        }
        let fingerprint = tool_fingerprint(tool_name, input)?;
        let store = engine.store().clone();
        let run_id = self.run.run_id.clone();
        let tool_name = tool_name.to_string();
        let gate_run_id = gate.run_id.clone();
        let previous = tokio::task::spawn_blocking(move || {
            store.find_completed_tool_result(&run_id, &tool_name, &fingerprint, &gate_run_id)
        })
        .await??;
        let Some(previous) = previous else {
            return Ok(None);
        };
        let result = previous.result.as_ref();
        let content = result
            .and_then(|result| result.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("(the journal recorded a completed write with no stored result)");
        let is_error = result
            .and_then(|result| result.get("is_error"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let note = format!(
            "\n\n[durable journal] This exact {} call already completed in interrupted run {}. It was not re-run. The journaled result is returned instead. Do not repeat the same write; inspect the file if you need its current content.",
            previous.tool_name, previous.run_id
        );
        let mut output = if is_error {
            ToolOutput::error(format!("{content}{note}"))
        } else {
            ToolOutput::ok(format!("{content}{note}"))
        };
        output.structured = Some(serde_json::json!({
            "journal_replay": true,
            "source_run_id": previous.run_id,
            "tool_name": previous.tool_name,
        }));
        Ok(Some(output))
    }
}

#[derive(Clone)]
pub(crate) struct ResumeGate {
    pub run_id: String,
}

/// Everything needed to create and launch a resumed attempt after preflight.
#[derive(Debug)]
pub(crate) struct ResumePlan {
    pub previous: SessionRun,
    pub note: String,
}

/// Validate every durable precondition before a new provider call. This
/// function never mutates the worktree and never resets user changes.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn preflight(
    engine: &Engine,
    session: &Session,
    run: &SessionRun,
    policy: &SessionRunPolicy,
    provider: &str,
    model: &str,
    now: OffsetDateTime,
) -> Result<ResumePlan> {
    if !matches!(session.status.as_str(), "idle" | "failed" | "cancelled") {
        return Err(anyhow!(
            "session {} is {}; only idle, failed, or cancelled sessions may resume a run",
            session.id,
            session.status
        ));
    }
    let imported_store = engine.store().clone();
    let imported_session = session.id.clone();
    let imported = tokio::task::spawn_blocking(move || {
        imported_store.session_has_imported_event(&imported_session)
    })
    .await??;
    if imported {
        return Err(anyhow!(
            "session {} was imported or rehydrated from an archive; operational tool outcomes are not part of a bundle, so a run cannot be resumed safely. Start a new prompt instead.",
            session.id
        ));
    }
    if !matches!(run.status.as_str(), "interrupted" | "failed") {
        return Err(anyhow!(
            "run {} is {}; only interrupted or failed runs can be resumed (a deferred gate wait is terminal and resumes through its continuation)",
            run.run_id,
            run.status
        ));
    }
    if run.task_id.is_some() || !run.top_level {
        return Err(anyhow!(
            "run {} is task-scoped; retry it through the plan task/retry path, not session.run.resume",
            run.run_id
        ));
    }
    if run
        .failure
        .as_ref()
        .is_some_and(|failure| failure.kind == "cancelled")
    {
        return Err(anyhow!(
            "run {} was cancelled by an operator and is not resumable",
            run.run_id
        ));
    }
    if run
        .failure
        .as_ref()
        .is_some_and(|failure| failure.kind == "superseded")
    {
        return Err(anyhow!(
            "run {} was superseded by a newer prompt in the same session",
            run.run_id
        ));
    }
    if run.attempt >= policy.max_attempts {
        return Err(anyhow!(
            "run {} has used {}/{} attempts",
            run.run_id,
            run.attempt,
            policy.max_attempts
        ));
    }
    let started = OffsetDateTime::parse(&run.started_at, &Rfc3339)
        .map_err(|error| anyhow!("run {} start time is invalid: {error}", run.run_id))?;
    let age = now - started;
    if age > time::Duration::hours(i64::from(policy.max_age_hours)) {
        return Err(anyhow!(
            "run {} is {} hour(s) old; the policy allows at most {}",
            run.run_id,
            age.whole_hours().max(0),
            policy.max_age_hours
        ));
    }
    if run.provider != provider {
        return Err(anyhow!(
            "run {} was recorded with provider '{}', but the configured provider is '{}'",
            run.run_id,
            run.provider,
            provider
        ));
    }
    if run.model != model {
        return Err(anyhow!(
            "run {} was recorded with model '{}', but the configured model for this role is '{}'",
            run.run_id,
            run.model,
            model
        ));
    }
    if !session.unlimited {
        let spent = session.tokens_in.saturating_add(session.tokens_out);
        if session.token_budget.is_some_and(|limit| spent >= limit) {
            return Err(anyhow!(
                "session token budget is exhausted ({spent} spent); refusing to resume"
            ));
        }
        if session
            .cost_budget_usd
            .is_some_and(|limit| session.cost_spent_usd >= limit)
        {
            return Err(anyhow!(
                "session USD budget is exhausted ({:.6} spent); refusing to resume",
                session.cost_spent_usd
            ));
        }
    }

    // Load the durable journal. Any read/decode failure fails closed before a
    // provider call or side effect.
    let store = engine.store().clone();
    let run_id = run.run_id.clone();
    let (steps, tools, checkpoints) = tokio::task::spawn_blocking(move || {
        Ok::<_, anyhow::Error>((
            store.list_run_steps(&run_id)?,
            store.list_run_lineage_tool_calls(&run_id)?,
            store.list_lineage_run_checkpoints(&run_id)?,
        ))
    })
    .await??;
    let last_checkpoint = checkpoints.last();
    let effective_plan_revision = last_checkpoint
        .map(|checkpoint| checkpoint.plan_revision)
        .unwrap_or(run.plan_revision);
    let current_plan_revision = engine.current_plan_revision(&session.id).await?;
    if current_plan_revision != effective_plan_revision {
        return Err(anyhow!(
            "plan revision changed after the run's last safe checkpoint (recorded {}, current {}); restore the plan or start a new prompt",
            effective_plan_revision,
            current_plan_revision
        ));
    }

    let worktree = session
        .worktree
        .clone()
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("session has no worktree"))?;
    if !worktree.is_dir() {
        return Err(anyhow!(
            "session worktree is missing: {}",
            worktree.display()
        ));
    }
    let recorded_head = last_checkpoint
        .map(|checkpoint| checkpoint.worktree_head.clone())
        .filter(|head| !head.is_empty())
        .unwrap_or_else(|| run.worktree_head.clone());
    let current_head = tokio::task::spawn_blocking({
        let worktree = worktree.clone();
        move || crate::worktree::head_commit(&worktree)
    })
    .await??;
    if recorded_head.is_empty() {
        let clean = tokio::task::spawn_blocking({
            let worktree = worktree.clone();
            move || crate::worktree::is_clean(&worktree)
        })
        .await??;
        if !clean {
            return Err(anyhow!(
                "run {} has no recorded worktree HEAD and the worktree has uncommitted changes; commit or discard them before resuming",
                run.run_id
            ));
        }
    } else if recorded_head != current_head {
        let clean = tokio::task::spawn_blocking({
            let worktree = worktree.clone();
            move || crate::worktree::is_clean(&worktree)
        })
        .await??;
        let compatible = clean
            && tokio::task::spawn_blocking({
                let worktree = worktree.clone();
                let recorded = recorded_head.clone();
                let current = current_head.clone();
                move || crate::worktree::is_ancestor(&worktree, &recorded, &current)
            })
            .await??;
        if !compatible {
            return Err(anyhow!(
                "worktree HEAD {} does not match the safe checkpoint {} and is not a clean descendant; commit or restore the worktree before resuming",
                current_head,
                recorded_head
            ));
        }
    }

    let last_turn = steps
        .iter()
        .filter(|step| step.kind == "model_request")
        .map(|step| step.turn)
        .max()
        .or_else(|| last_checkpoint.map(|checkpoint| checkpoint.turn))
        .unwrap_or(0);
    let note = build_journal_note(run, &tools, last_checkpoint, last_turn);
    Ok(ResumePlan {
        previous: run.clone(),
        note,
    })
}

/// Create the new linked run row and its events. The caller must already have
/// passed `preflight` and must hold the session run slot.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn begin_resumed_run(
    engine: &Engine,
    session: &Session,
    previous: &SessionRun,
    provider: &str,
    model: &str,
    worktree: &Path,
    budget: RunBudgetSnapshot,
) -> Result<RunJournal> {
    let run_id = Uuid::now_v7().to_string();
    let now = now_rfc3339();
    let head = worktree_head(worktree.to_path_buf()).await;
    let plan_revision = engine.current_plan_revision(&session.id).await?;
    let root = if previous.resume_root_id.is_empty() {
        previous.run_id.clone()
    } else {
        previous.resume_root_id.clone()
    };
    let runtime_snapshot = engine
        .pin_run_snapshot(
            session,
            plan_revision,
            &previous.agent_role,
            previous.task_id.as_deref(),
        )
        .await?;
    let run = SessionRun {
        run_id,
        session_id: session.id.clone(),
        project_id: session.project_id.clone(),
        agent_id: previous.agent_id.clone(),
        agent_name: previous.agent_name.clone(),
        agent_role: previous.agent_role.clone(),
        task_id: None,
        department: previous.department.clone(),
        objective: previous.objective.clone(),
        provider: provider.to_string(),
        model: model.to_string(),
        status: "running".to_string(),
        attempt: previous.attempt.saturating_add(1),
        resumed_from_run_id: Some(previous.run_id.clone()),
        resume_root_id: root,
        top_level: true,
        started_at: now.clone(),
        updated_at: now,
        ended_at: None,
        budget,
        worktree_head: head,
        plan_revision,
        runtime_snapshot: Some(runtime_snapshot),
        last_event_seq: 0,
        failure: None,
    };
    let store = engine.store().clone();
    let previous_id = previous.run_id.clone();
    let new_run = run.clone();
    let new_run_id = run.run_id.clone();
    let stored =
        tokio::task::spawn_blocking(move || store.mark_session_run_resumed(&previous_id, &new_run))
            .await??;
    engine.broadcast_event(stored.1);
    engine.broadcast_event(stored.2);
    let gate = ResumeGate { run_id: new_run_id };
    Ok(RunJournal::resumed(run, worktree.to_path_buf(), Some(gate)))
}

fn build_journal_note(
    run: &SessionRun,
    tools: &[RunToolCall],
    last_checkpoint: Option<&RunCheckpoint>,
    last_turn: u32,
) -> String {
    let mut note = String::new();
    note.push_str("[Durable run journal] This session is continuing a previous attempt after a daemon interruption.\n");
    note.push_str(&format!(
        "Previous attempt: {} (run {}, attempt {}). Status: {}. Do not assume state beyond the recorded boundary.\n",
        truncate_chars(&run.objective, 200),
        run.run_id,
        run.attempt,
        run.status
    ));
    if let Some(checkpoint) = last_checkpoint {
        note.push_str(&format!(
            "Last safe checkpoint: turn {}, event #{}, message cursor {}.\n",
            checkpoint.turn, checkpoint.event_cursor, checkpoint.message_cursor
        ));
    } else {
        note.push_str(&format!(
            "No checkpoint was recorded; the last provider turn was {}.\n",
            last_turn
        ));
    }
    let completed_writes = tools
        .iter()
        .filter(|tool| tool.status == "completed" && WRITE_TOOLS.contains(&tool.tool_name.as_str()))
        .collect::<Vec<_>>();
    if !completed_writes.is_empty() {
        note.push_str("Completed write tools (duplicate calls will be blocked and return these journaled results):\n");
        for tool in completed_writes.iter().take(MAX_NOTE_TOOLS) {
            let summary = tool_result_summary(tool);
            note.push_str(&format!(
                "- {} {}: {} [run {}]\n",
                tool.tool_name, tool.tool_call_id, summary, tool.run_id
            ));
        }
    }
    let completed_other = tools
        .iter()
        .filter(|tool| {
            tool.status == "completed" && !WRITE_TOOLS.contains(&tool.tool_name.as_str())
        })
        .collect::<Vec<_>>();
    if !completed_other.is_empty() {
        note.push_str("Completed tool calls (short results):\n");
        for tool in completed_other.iter().take(MAX_NOTE_TOOLS) {
            note.push_str(&format!(
                "- {} {}: {}\n",
                tool.tool_name,
                tool.tool_call_id,
                tool_result_summary(tool)
            ));
        }
    }
    let unknown = tools
        .iter()
        .filter(|tool| tool.status == "unknown" || tool.status == "intent")
        .collect::<Vec<_>>();
    if !unknown.is_empty() {
        note.push_str(
            "Unknown or interrupted tool calls (verify state before assuming success):\n",
        );
        for tool in unknown.iter().take(MAX_NOTE_TOOLS) {
            note.push_str(&format!(
                "- {} {}: outcome unknown; {}.\n",
                tool.tool_name,
                tool.tool_call_id,
                if AMBIGUOUS_TOOLS.contains(&tool.tool_name.as_str()) {
                    "inspect the workspace/process state before retrying"
                } else {
                    "do not assume it landed"
                }
            ));
        }
    }
    if tools.is_empty() {
        note.push_str("No tool calls were durably recorded before the interruption.\n");
    }
    note.push_str(
        "Continue from the persisted conversation. Do not repeat completed writes; verify unknown state first. This note is bounded journal metadata, not a replacement for reading the workspace.\n",
    );
    truncate_chars(&note, MAX_NOTE_CHARS)
}

fn tool_result_summary(tool: &RunToolCall) -> String {
    if let Some(error) = &tool.error {
        return format!("error: {}", truncate_chars(error, 160));
    }
    let content = tool
        .result
        .as_ref()
        .and_then(|result| result.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("(no stored result)");
    truncate_chars(content, 160).replace('\n', " ")
}

fn bounded_tool_result(output: &ToolOutput) -> Value {
    let truncated = output.content.chars().count() > MAX_RESULT_CHARS;
    let mut result = serde_json::json!({
        "content": truncate_chars(&output.content, MAX_RESULT_CHARS),
        "is_error": output.is_error,
        "truncated": truncated,
        "error_code": output
            .failure
            .as_ref()
            .map(|failure| failure.code.as_str()),
        "retryable": output
            .failure
            .as_ref()
            .is_some_and(|failure| failure.retryable),
        "structured": crate::tools::bounded_structured(output.structured.clone()),
    });
    // The journal copy is a duplicate for resume substitution; execution already
    // consumed the real output. Redact it without changing the message row.
    crate::tooling::redaction::redact_persisted_payload(&mut result);
    result
}

pub(crate) fn tool_fingerprint(tool_name: &str, input: &Value) -> Result<String> {
    crate::operation::fingerprint(tool_name, input)
}

fn hash_request(request: &ChatRequest) -> Result<String> {
    hash_json(&serde_json::json!({
        "model": request.model,
        "messages": request.messages,
        "system": request.system,
        "tools": request.tools,
        "max_tokens": request.max_tokens,
        "temperature": request.temperature,
    }))
}

fn hash_json(value: &Value) -> Result<String> {
    let canonical = canonical_value(value);
    let encoded = serde_json::to_vec(&canonical).context("serializing journal hash input")?;
    let digest = Sha256::digest(&encoded);
    Ok(format!("{digest:x}"))
}

fn canonical_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries = map.iter().collect::<Vec<_>>();
            entries.sort_by(|left, right| left.0.cmp(right.0));
            let mut sorted = serde_json::Map::new();
            for (key, value) in entries {
                sorted.insert(key.clone(), canonical_value(value));
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_value).collect()),
        other => other.clone(),
    }
}

async fn worktree_head(worktree: PathBuf) -> String {
    tokio::task::spawn_blocking(move || crate::worktree::head_commit(&worktree))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
}

pub(crate) async fn supersede_unresolved_runs(
    engine: &Engine,
    session_id: &str,
    new_run_id: &str,
) -> Result<usize> {
    let store = engine.store().clone();
    let session_id = session_id.to_string();
    let new_run_id = new_run_id.to_string();
    let events = tokio::task::spawn_blocking(move || {
        store.supersede_resumable_session_runs(&session_id, &new_run_id)
    })
    .await??;
    let count = events.len();
    for event in events {
        engine.broadcast_event(event);
    }
    Ok(count)
}

pub(crate) async fn journal_cursors(engine: &Engine, session_id: &str) -> Result<(u64, u64)> {
    let store = engine.store().clone();
    let session_id = session_id.to_string();
    tokio::task::spawn_blocking(move || store.journal_cursors(&session_id)).await?
}

pub(crate) async fn interrupt_running_runs(engine: &Engine) -> Result<usize> {
    let store = engine.store().clone();
    let (runs, events) =
        tokio::task::spawn_blocking(move || store.interrupt_running_session_runs()).await??;
    for event in events {
        engine.broadcast_event(event);
    }
    Ok(runs.len())
}

/// True when an operator cancel was recorded for a run that is still active in
/// this session (the newest cancel is newer than every terminal run event).
/// The deterministic Integrator uses this to stop a verified commit from
/// landing when `session.run.cancel` was requested after the Verifier finished.
pub(crate) async fn session_run_cancel_requested(
    engine: &Engine,
    session_id: &str,
) -> Result<bool> {
    let store = engine.store().clone();
    let session_id = session_id.to_string();
    tokio::task::spawn_blocking(move || store.session_run_cancel_requested(&session_id)).await?
}

/// Store-level helper used by RPC/view. Kept here so the store stays free of
/// protocol-specific resume policy.
pub(crate) async fn session_runs(
    engine: &Engine,
    session_id: &str,
    limit: u32,
) -> Result<Vec<SessionRun>> {
    let store = engine.store().clone();
    let session_id = session_id.to_string();
    tokio::task::spawn_blocking(move || store.list_session_runs(&session_id, limit)).await?
}

pub(crate) async fn run_detail(
    engine: &Engine,
    run_id: &str,
) -> Result<(
    SessionRun,
    Vec<RunStep>,
    Vec<RunToolCall>,
    Vec<RunCheckpoint>,
)> {
    let store = engine.store().clone();
    let id = run_id.to_string();
    tokio::task::spawn_blocking(move || {
        let run = store
            .get_session_run(&id)?
            .ok_or_else(|| anyhow!("run not found: {id}"))?;
        Ok::<_, anyhow::Error>((
            run.clone(),
            store.list_run_steps(&id)?,
            store.list_run_tool_calls(&id)?,
            store.list_run_checkpoints(&id)?,
        ))
    })
    .await?
}

pub(crate) async fn policy(engine: &Engine, project_id: &str) -> Result<SessionRunPolicy> {
    let store = engine.store().clone();
    let project_id = project_id.to_string();
    tokio::task::spawn_blocking(move || {
        if store.get_project(&project_id)?.is_none() {
            return Err(anyhow!("project not found: {project_id}"));
        }
        store.get_session_run_policy(&project_id)
    })
    .await?
}

pub(crate) async fn set_policy(
    engine: &Engine,
    project_id: &str,
    policy_value: &SessionRunPolicy,
) -> Result<SessionRunPolicy> {
    validate_policy(policy_value)?;
    let store = engine.store().clone();
    let project_id_owned = project_id.to_string();
    let policy_owned = policy_value.clone();
    tokio::task::spawn_blocking(move || {
        if store.get_project(&project_id_owned)?.is_none() {
            return Err(anyhow!("project not found: {project_id_owned}"));
        }
        store.set_session_run_policy(&project_id_owned, &policy_owned)
    })
    .await??;
    engine.record_project_manifest().await?;
    policy(engine, project_id).await
}

pub(crate) fn validate_policy(policy: &SessionRunPolicy) -> Result<()> {
    if !(1..=3).contains(&policy.max_attempts) {
        return Err(anyhow!("session run max_attempts must be between 1 and 3"));
    }
    if !(1..=168).contains(&policy.max_age_hours) {
        return Err(anyhow!(
            "session run max_age_hours must be between 1 and 168"
        ));
    }
    Ok(())
}

pub(crate) fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut result = value.chars().take(max).collect::<String>();
    result.push('…');
    result
}

/// The set of prior statuses that make a run resumable. Kept as a helper so
/// tests and RPC output agree. `deferred` is terminal and is excluded: the
/// external-gate continuation, not a run replay, owns the next attempt.
pub(crate) fn is_resumable_status(status: &str) -> bool {
    matches!(status, "interrupted" | "failed")
}

/// Replay helper: derive run/step/checkpoint projections from events. Tool
/// outcome events are deliberately ignored. Returns `None` when a run journal
/// event cannot be decoded; repair then leaves the projection untouched rather
/// than destroying operational tool rows.
pub(crate) fn projections_from_events(
    events: &[Event],
) -> Option<(Vec<SessionRun>, Vec<RunStep>, Vec<RunCheckpoint>)> {
    use std::collections::HashMap;
    let mut runs: HashMap<String, SessionRun> = HashMap::new();
    let mut steps: HashMap<String, RunStep> = HashMap::new();
    let mut checkpoints: HashMap<String, RunCheckpoint> = HashMap::new();
    for event in events {
        match event.kind.as_str() {
            "session.run.started" => {
                let run: SessionRun =
                    serde_json::from_value(event.payload.get("run")?.clone()).ok()?;
                runs.insert(run.run_id.clone(), run);
            }
            "session.run.resumed" => {
                if let Some(previous) = event.payload.get("previous_run")
                    && let Ok(previous) = serde_json::from_value::<SessionRun>(previous.clone())
                {
                    runs.insert(previous.run_id.clone(), previous);
                }
                if let Some(run) = event.payload.get("run") {
                    let run: SessionRun = serde_json::from_value(run.clone()).ok()?;
                    runs.insert(run.run_id.clone(), run);
                }
            }
            "session.run.completed"
            | "session.run.failed"
            | "session.run.interrupted"
            | "session.run.deferred" => {
                let run: SessionRun =
                    serde_json::from_value(event.payload.get("run")?.clone()).ok()?;
                runs.insert(run.run_id.clone(), run);
            }
            "session.run.step_intent" | "session.run.step_completed" => {
                let step: RunStep =
                    serde_json::from_value(event.payload.get("step")?.clone()).ok()?;
                steps.insert(step.step_id.clone(), step);
            }
            "session.run.checkpointed" => {
                let checkpoint: RunCheckpoint =
                    serde_json::from_value(event.payload.get("checkpoint")?.clone()).ok()?;
                checkpoints.insert(checkpoint.checkpoint_id.clone(), checkpoint);
            }
            _ => {}
        }
    }
    let mut runs = runs.into_values().collect::<Vec<_>>();
    runs.sort_by(|left, right| {
        left.started_at
            .cmp(&right.started_at)
            .then_with(|| left.run_id.cmp(&right.run_id))
    });
    let mut steps = steps.into_values().collect::<Vec<_>>();
    steps.sort_by(|left, right| {
        left.run_id
            .cmp(&right.run_id)
            .then_with(|| left.seq.cmp(&right.seq))
    });
    let mut checkpoints = checkpoints.into_values().collect::<Vec<_>>();
    checkpoints.sort_by(|left, right| {
        left.run_id
            .cmp(&right.run_id)
            .then_with(|| left.seq.cmp(&right.seq))
    });
    Some((runs, steps, checkpoints))
}

/// Compare projected rows to replay-derived rows. `last_event_seq` is
/// operational bookkeeping updated by checkpoint/step/tool events and is not
/// part of the status/attempt replay contract.
pub(crate) fn runs_match(projected: &[SessionRun], expected: &[SessionRun]) -> bool {
    use std::collections::HashMap;
    if projected.len() != expected.len() {
        return false;
    }
    let projected = projected
        .iter()
        .map(|run| (run.run_id.as_str(), run))
        .collect::<HashMap<_, _>>();
    expected.iter().all(|right| {
        projected.get(right.run_id.as_str()).is_some_and(|left| {
            left.session_id == right.session_id
                && left.project_id == right.project_id
                && left.agent_id == right.agent_id
                && left.agent_role == right.agent_role
                && left.task_id == right.task_id
                && left.department == right.department
                && left.provider == right.provider
                && left.model == right.model
                && left.status == right.status
                && left.attempt == right.attempt
                && left.resumed_from_run_id == right.resumed_from_run_id
                && left.resume_root_id == right.resume_root_id
                && left.top_level == right.top_level
                && left.started_at == right.started_at
                && left.updated_at == right.updated_at
                && left.ended_at == right.ended_at
                && left.budget == right.budget
                && left.worktree_head == right.worktree_head
                && left.plan_revision == right.plan_revision
                && left.failure == right.failure
        })
    })
}

pub(crate) fn steps_match(projected: &[RunStep], expected: &[RunStep]) -> bool {
    if projected.len() != expected.len() {
        return false;
    }
    projected.iter().zip(expected.iter()).all(|(left, right)| {
        left.step_id == right.step_id
            && left.run_id == right.run_id
            && left.session_id == right.session_id
            && left.seq == right.seq
            && left.turn == right.turn
            && left.kind == right.kind
            && left.status == right.status
            && left.input_hash == right.input_hash
            && left.output_hash == right.output_hash
            && left.payload == right.payload
            && left.created_at == right.created_at
            && left.updated_at == right.updated_at
    })
}

pub(crate) fn checkpoints_match(projected: &[RunCheckpoint], expected: &[RunCheckpoint]) -> bool {
    if projected.len() != expected.len() {
        return false;
    }
    projected.iter().zip(expected.iter()).all(|(left, right)| {
        left.checkpoint_id == right.checkpoint_id
            && left.run_id == right.run_id
            && left.session_id == right.session_id
            && left.seq == right.seq
            && left.turn == right.turn
            && left.message_cursor == right.message_cursor
            && left.event_cursor == right.event_cursor
            && left.budget == right.budget
            && left.worktree_head == right.worktree_head
            && left.plan_revision == right.plan_revision
            && left.created_at == right.created_at
    })
}

/// Test helpers and RPC helpers need to know which tools are side-effecting.
#[cfg(test)]
pub(crate) fn is_write_tool(name: &str) -> bool {
    WRITE_TOOLS.contains(&name)
}

#[cfg(test)]
pub(crate) fn is_ambiguous_tool(name: &str) -> bool {
    AMBIGUOUS_TOOLS.contains(&name)
}

/// Store access used by `Engine::recover_interrupted_sessions`.
pub(crate) async fn all_resumable_runs(engine: &Engine) -> Result<Vec<SessionRun>> {
    let store = engine.store().clone();
    tokio::task::spawn_blocking(move || store.list_resumable_session_runs(500)).await?
}

/// Validate a step kind/status pair before writing. The store repeats the
/// status check; this prevents a typo from producing an unreadable journal.
pub(crate) fn validate_step(kind: &str, status: &str) -> Result<()> {
    if !STEP_KINDS.contains(&kind) {
        return Err(anyhow!("unsupported run step kind {kind}"));
    }
    if !matches!(status, "intent" | "completed" | "failed" | "unknown") {
        return Err(anyhow!("unsupported run step status {status}"));
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[cfg(test)]
#[path = "integration_tests.rs"]
mod integration_tests;

#[cfg(test)]
#[path = "queued_recovery_tests.rs"]
mod queued_recovery_tests;

#[cfg(test)]
#[path = "journal_store_edge_tests.rs"]
mod journal_store_edge_tests;

#[cfg(test)]
#[path = "redaction_tests.rs"]
mod redaction_tests;
