use super::*;

mod agent;
mod body;
mod entry;
mod focus;
mod governor;
mod identity;
mod plan_resume;
mod preemption;
mod tool_calls;
mod tool_failures;

pub(super) use agent::run_agent;
pub(super) use body::run_loop_body;
pub(super) use entry::run_loop;
pub(super) use governor::{GovernorDeferralEvent, emit_governor_deferral, emit_scope_budget_stop};
pub(super) use identity::resolve_run_identity;
pub(super) use plan_resume::run_plan_resume;
pub(super) use preemption::{record_queued_preemption, record_terminal_preemption};
pub(super) use tool_failures::ToolFailureGuard;

/// Result of the runtime delivery gate for a top-level Leader final turn.
/// A session without a stored TeamPlan is not gated.
#[derive(Debug, Clone, Default)]
pub(super) struct DeliveryGateStatus {
    pub passed: bool,
    pub has_plan: bool,
    pub can_retry: bool,
    pub plan_revision: u64,
    pub remaining_tasks: Vec<String>,
    pub readiness_level: Option<String>,
    pub merge: Option<String>,
    pub reasons: Vec<String>,
}

/// Deterministic quality gate for a plan-backed session. It uses persisted
/// task rows and readiness evidence; it never trusts the Leader's prose.
pub(super) async fn delivery_gate_status(
    engine: &Engine,
    session: &Session,
    spec: &AgentSpec,
) -> Result<DeliveryGateStatus> {
    if spec.role != AgentRole::Leader {
        return Ok(DeliveryGateStatus {
            passed: true,
            ..DeliveryGateStatus::default()
        });
    }
    let Some(plan) = engine.get_team_plan(&session.id).await? else {
        return Ok(DeliveryGateStatus {
            passed: true,
            ..DeliveryGateStatus::default()
        });
    };
    // A plan with no declared write scope is advisory/research work, not a
    // code delivery. Do not force it through the merge gate.
    if !plan.tasks.iter().any(|task| !task.write_scope.is_empty()) {
        return Ok(DeliveryGateStatus {
            passed: true,
            ..DeliveryGateStatus::default()
        });
    }
    let queue = engine.task_queue(None, Some(session.id.clone())).await?;
    let plan_revision = u64::from(engine.current_plan_revision(&session.id).await.unwrap_or(0));
    let mut remaining_tasks = Vec::new();
    for task in &plan.tasks {
        let status = queue
            .tasks
            .iter()
            .find(|row| row.task_id == task.id)
            .map(|row| row.status.as_str())
            .unwrap_or("missing");
        if status != "completed" {
            remaining_tasks.push(format!("{}={}", task.id, status));
        }
    }
    let readiness = engine.session_readiness(&session.id).await?;
    let mut reasons = Vec::new();
    if !remaining_tasks.is_empty() {
        reasons.push(format!(
            "plan tasks are not completed: {}",
            remaining_tasks.join(", ")
        ));
    }
    // Research-only plans may legitimately complete without a commit or merge.
    // `latest_commit` includes the session base commit, so only a new commit,
    // dirty work, or an actual merge-queue record requires the merged state.
    let has_new_commit = readiness
        .latest_commit
        .as_deref()
        .is_some_and(|commit| Some(commit) != session.base_commit.as_deref());
    let requires_merge = has_new_commit
        || readiness.merge.is_some()
        || !readiness.changed_paths.is_empty()
        || readiness.level == "dirty";
    if requires_merge && readiness.level != "merged" {
        reasons.push(format!(
            "readiness is '{}' (merge '{}'), not merged",
            readiness.level,
            readiness.merge.as_deref().unwrap_or("none")
        ));
    }
    if !readiness.remaining_work.is_empty() {
        reasons.push(format!(
            "remaining work: {}",
            readiness
                .remaining_work
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !readiness.blockers.is_empty() {
        reasons.push(format!(
            "blockers: {}",
            readiness
                .blockers
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    reasons.truncate(12);
    let can_retry = remaining_tasks.iter().any(|task| {
        task.ends_with("=pending") || task.ends_with("=running") || task.ends_with("=missing")
    }) || (remaining_tasks.is_empty() && requires_merge);
    Ok(DeliveryGateStatus {
        passed: reasons.is_empty(),
        has_plan: true,
        can_retry,
        plan_revision,
        remaining_tasks,
        readiness_level: Some(readiness.level),
        merge: readiness.merge,
        reasons,
    })
}
