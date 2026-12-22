use super::*;

pub(super) type ParallelPending = (
    usize,
    usize,
    String,
    String,
    Value,
    Option<Arc<dyn crate::tools::AgentTool>>,
);

pub(super) fn effective_output_cap(configured: Option<u32>) -> u64 {
    u64::from(configured.unwrap_or(4096).max(1))
}

#[derive(Clone)]
pub(super) struct ParallelCandidate {
    pub(super) index: usize,
    pub(super) call_id: String,
    pub(super) name: String,
    pub(super) input: Value,
    pub(super) tool: Option<Arc<dyn crate::tools::AgentTool>>,
    pub(super) risk: RiskLevel,
}

pub(super) struct ParallelPreparedCall {
    pub(super) index: usize,
    pub(super) call_id: String,
    pub(super) name: String,
    pub(super) input: Value,
    pub(super) effect_input: Value,
    pub(super) risk: RiskLevel,
    pub(super) tool: Option<Arc<dyn crate::tools::AgentTool>>,
    pub(super) planned_effect: Option<crate::effect::ToolEffectPlan>,
    pub(super) effect_begin: Option<EffectReceipt>,
    pub(super) journal_pair: Option<(vp_protocol::types::RunStep, vp_protocol::types::RunToolCall)>,
    pub(super) override_output: Option<ToolOutput>,
}

/// Shell has no bounded write-scope declaration, so only a small syntactic
/// read-only subset may use the parallel fast path.  In particular, do not
/// infer safety from the risk classifier: redirections, command chaining,
/// backgrounding, and Git mutation commands all remain sequential.
pub(in crate::agent) fn parallel_shell_is_read_only(command: &str) -> bool {
    let normalized = command.trim();
    if normalized.is_empty()
        || normalized
            .chars()
            .any(|ch| matches!(ch, '>' | '<' | '&' | '`'))
        || normalized.contains("$(")
    {
        return false;
    }
    for segment in normalized.split([';', '|']) {
        let mut words = segment.split_whitespace();
        let Some(command) = words.next() else {
            continue;
        };
        let command = command.rsplit('/').next().unwrap_or(command);
        if !matches!(
            command,
            "sleep" | "printf" | "echo" | "pwd" | "date" | "true" | "false" | "git"
        ) {
            return false;
        }
        if command == "git" {
            let Some(subcommand) = words.find(|word| !word.starts_with('-')) else {
                return false;
            };
            if !matches!(subcommand, "status" | "diff" | "log" | "show" | "rev-parse") {
                return false;
            }
        }
    }
    true
}

pub(super) async fn cleanup_parallel_prepared(
    engine: &Engine,
    session: &Session,
    spec: &AgentSpec,
    journal: &crate::run_journal::RunJournal,
    prepared: &mut [ParallelPreparedCall],
    approval_mode: ApprovalMode,
    reason: &str,
) {
    for call in prepared.iter_mut() {
        let pair = call.journal_pair.take();
        let effect_begin = call.effect_begin.take();
        let planned = call.planned_effect.take();
        let mut output = ToolOutput::error_coded(
            call.name.as_str(),
            crate::tooling::errors::ToolErrorCode::TOOL_FAILED,
            format!("not executed: {reason}"),
        );
        if let Err(error) = finish_tool_call(
            engine,
            session,
            spec,
            journal,
            &call.call_id,
            &call.name,
            &call.effect_input,
            &mut output,
            0,
            Some(call.risk),
            approval_mode,
            None,
            planned.as_ref(),
            effect_begin,
            pair.as_ref(),
            Some(("parallel_batch", serde_json::json!({"aborted": reason}))),
        )
        .await
        {
            tracing::warn!(%error, tool = %call.name, call_id = %call.call_id, "failed to clean up a prepared parallel tool call");
        }
    }
}

pub(super) fn legacy_cache_tracker_seed(payload: &serde_json::Value) -> serde_json::Value {
    let mut seed = payload.clone();
    if let Some(raw) = payload
        .get("raw_message_prefix_hash")
        .and_then(serde_json::Value::as_str)
        && let Some(object) = seed.as_object_mut()
    {
        object.insert(
            "message_prefix_hash".to_string(),
            serde_json::Value::String(raw.to_string()),
        );
    }
    seed
}
