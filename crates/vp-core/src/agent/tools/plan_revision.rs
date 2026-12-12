use super::*;

const MAX_NEW_TASKS: usize = 5;
const MAX_REASON_CHARS: usize = vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS;

#[derive(Debug)]
struct RevisePlanRequest {
    tasks: Vec<vp_protocol::types::PlanTask>,
    reason: String,
    expected_revision: Option<u32>,
}

pub(in crate::agent) async fn run_revise_plan_tool(
    engine: &Engine,
    session: &Session,
    config: &AgentConfig,
    input: &Value,
) -> ToolOutput {
    let request = match parse_revise_request(input) {
        Ok(request) => request,
        Err(error) => {
            return ToolOutput::error_coded(
                "revise_team_plan",
                crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
                error,
            );
        }
    };
    match engine
        .append_plan_tasks_in_run(
            &session.id,
            request.tasks,
            &request.reason,
            request.expected_revision,
            config.max_managers,
        )
        .await
    {
        Ok(result) => {
            let added = result.revision.added.clone();
            ToolOutput::ok_structured(
                format!(
                    "plan revised to revision {} (+{} task(s), {} total)",
                    result.revision.revision,
                    added.len(),
                    result.plan.tasks.len()
                ),
                serde_json::json!({
                    "revision": result.revision.revision,
                    "added": added,
                    "total_tasks": result.plan.tasks.len(),
                    "reason": result.revision.reason,
                    "author": result.revision.author,
                }),
            )
        }
        Err(error) => {
            let text = format!("{error:#}");
            let code = if text.contains("PLAN_REVISION_CONFLICT") {
                crate::tooling::errors::ToolErrorCode::CONFLICT
            } else {
                crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT
            };
            ToolOutput::error_coded("revise_team_plan", code, text)
        }
    }
}

fn parse_revise_request(input: &Value) -> std::result::Result<RevisePlanRequest, String> {
    let reason = input
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .ok_or_else(|| "reason is required".to_string())?;
    if reason.chars().count() > MAX_REASON_CHARS {
        return Err(format!("reason exceeds {MAX_REASON_CHARS} characters"));
    }
    let expected_revision = match input.get("expected_revision") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .filter(|value| *value > 0 && *value <= u64::from(u32::MAX))
                .ok_or_else(|| "expected_revision must be a positive integer".to_string())?
                as u32,
        ),
    };
    let raw_tasks = input
        .get("tasks")
        .and_then(Value::as_array)
        .ok_or_else(|| "tasks must be an array".to_string())?;
    if raw_tasks.is_empty() || raw_tasks.len() > MAX_NEW_TASKS {
        return Err(format!("tasks must contain 1-{MAX_NEW_TASKS} items"));
    }
    let mut tasks = Vec::with_capacity(raw_tasks.len());
    for raw in raw_tasks {
        let task: vp_protocol::types::PlanTask = serde_json::from_value(raw.clone())
            .map_err(|error| format!("invalid task: {error}"))?;
        if task.parent_task_id.is_some()
            || task.fanout_key.is_some()
            || task.fanout_join_for.is_some()
        {
            return Err("in-run revision cannot set fan-out metadata; use plan_fanout".to_string());
        }
        tasks.push(task);
    }
    Ok(RevisePlanRequest {
        tasks,
        reason: reason.to_string(),
        expected_revision,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revise_request_is_bounded_and_rejects_fanout_metadata() {
        let valid = serde_json::json!({
            "reason": "discovered a follow-up task",
            "tasks": [{
                "id": "T2",
                "department": "Core",
                "title": "Follow-up",
                "kind": "coding",
                "write_scope": ["src/follow.rs"],
                "acceptance": ["tests pass"]
            }]
        });
        let parsed = parse_revise_request(&valid).unwrap();
        assert_eq!(parsed.tasks.len(), 1);
        assert_eq!(parsed.tasks[0].id, "T2");
        assert!(parse_revise_request(&serde_json::json!({"reason": "x", "tasks": []})).is_err());
        let mut too_many = valid.clone();
        too_many["tasks"] = serde_json::json!(vec![valid["tasks"][0].clone(); 6]);
        assert!(parse_revise_request(&too_many).is_err());
        let mut fanout = valid;
        fanout["tasks"][0]["fanout_key"] = serde_json::json!("k");
        assert!(parse_revise_request(&fanout).is_err());
    }
}
