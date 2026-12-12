use super::*;

use vp_protocol::types::{
    EffectGuideResult, EffectReconcileEvidence, EffectReconcileParams, EffectState,
};

/// Read-only reconciliation guidance. Never changes a receipt or retries work.
pub(in crate::agent) async fn run_effect_guide_tool(
    engine: &Engine,
    session: &Session,
    input: &Value,
) -> ToolOutput {
    let task_id = input
        .get("task_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|task| !task.is_empty());
    match engine.effect_guide(&session.id, task_id, 100).await {
        Ok(result) => {
            let text = if result.rows.is_empty() {
                format!(
                    "no unresolved effect receipts for session {} (merge blocked: {})",
                    session.id, result.blocked
                )
            } else {
                format!(
                    "{} unresolved effect receipt(s); merge blocked: {}{}",
                    result.unresolved,
                    result.blocked,
                    result
                        .block_reason
                        .as_deref()
                        .map(|reason| format!(" — {reason}"))
                        .unwrap_or_default()
                )
            };
            ToolOutput::ok_structured(text, serde_json::to_value(result).unwrap_or(Value::Null))
        }
        Err(error) => ToolOutput::error_coded(
            "effect_guide",
            crate::tooling::errors::ToolErrorCode::TOOL_FAILED,
            format!("effect guide failed: {error:#}"),
        ),
    }
}

#[derive(Debug)]
struct ReconcileRequest {
    effect_id: String,
    decision: EffectState,
    evidence: EffectReconcileEvidence,
}

fn parse_reconcile_request(input: &Value) -> std::result::Result<ReconcileRequest, String> {
    let effect_id = input
        .get("effect_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|effect| !effect.is_empty() && effect.len() <= 80)
        .ok_or_else(|| "effect_id is required (1-80 chars)".to_string())?
        .to_string();
    if input.get("confirm").and_then(Value::as_bool) != Some(true) {
        return Err(
            "confirm must be true; this tool records an operator's reconciliation decision"
                .to_string(),
        );
    }
    let decision = input
        .get("decision")
        .and_then(Value::as_str)
        .and_then(EffectState::parse)
        .ok_or_else(|| "decision must be done or failed".to_string())?;
    if !matches!(decision, EffectState::Done | EffectState::Failed) {
        return Err("decision must be done or failed".to_string());
    }
    let evidence = match input.get("evidence") {
        None | Some(Value::Null) => EffectReconcileEvidence::default(),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|error| format!("invalid evidence: {error}"))?,
    };
    Ok(ReconcileRequest {
        effect_id,
        decision,
        evidence,
    })
}

/// Record an explicit operator decision for one unresolved receipt. The
/// HostState approval broker gates the call; reconciliation never retries the
/// original action or a blocked task/merge entry.
pub(in crate::agent) async fn run_effect_reconcile_tool(
    engine: &Engine,
    session: &Session,
    spec: &AgentSpec,
    input: &Value,
) -> ToolOutput {
    let request = match parse_reconcile_request(input) {
        Ok(request) => request,
        Err(error) => {
            return ToolOutput::error_coded(
                "effect_reconcile",
                crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
                error,
            );
        }
    };
    let params = EffectReconcileParams {
        session_id: Some(session.id.clone()),
        effect_id: request.effect_id,
        decision: request.decision,
        evidence: request.evidence,
        operator: Some(format!("agent:{}", spec.role.as_str())),
    };
    match engine.reconcile_effect(params).await {
        Ok(result) => {
            let text = format!(
                "effect {} is now {}{}; no task, effect, or merge entry was retried",
                result.receipt.id,
                result.receipt.state.as_str(),
                if result.changed { "" } else { " (unchanged)" }
            );
            ToolOutput::ok_structured(
                text,
                serde_json::json!({
                    "receipt": result.receipt,
                    "changed": result.changed,
                    "retried": false,
                }),
            )
        }
        Err(error) => {
            let text = format!("{error:#}");
            let code = if text.contains("not found") {
                crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT
            } else {
                crate::tooling::errors::ToolErrorCode::CONFLICT
            };
            ToolOutput::error_coded("effect_reconcile", code, text)
        }
    }
}

// Keep the result type referenced so the module stays honest about what the
// guide RPC returns even if this file is refactored later.
#[allow(dead_code)]
fn _guide_type(result: EffectGuideResult) -> EffectGuideResult {
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconcile_requires_confirm_and_a_terminal_decision() {
        let valid = serde_json::json!({
            "effect_id": "effect-1",
            "confirm": true,
            "decision": "done",
            "evidence": {"sha256": "a".repeat(64), "probe": "workspace_sha256"}
        });
        let parsed = parse_reconcile_request(&valid).unwrap();
        assert_eq!(parsed.effect_id, "effect-1");
        assert_eq!(parsed.decision, EffectState::Done);

        let mut missing_confirm = valid.clone();
        missing_confirm["confirm"] = serde_json::json!(false);
        assert!(parse_reconcile_request(&missing_confirm).is_err());

        let mut unknown = valid.clone();
        unknown["decision"] = serde_json::json!("unknown");
        assert!(parse_reconcile_request(&unknown).is_err());

        let mut no_id = valid;
        no_id["effect_id"] = serde_json::json!("  ");
        assert!(parse_reconcile_request(&no_id).is_err());
    }
}
