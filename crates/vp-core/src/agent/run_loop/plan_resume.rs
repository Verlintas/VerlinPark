use super::*;

pub(in crate::agent) async fn run_plan_resume(
    engine: Engine,
    config: AgentConfig,
    session_id: &str,
    control: Arc<RunControl>,
    max_tasks: Option<usize>,
) -> Result<()> {
    let leader_id = engine
        .list_agents(session_id)
        .await
        .ok()
        .and_then(|agents| agents.into_iter().find(|agent| agent.role == "leader"))
        .map(|agent| agent.id);
    let result =
        run_plan_resume_inner(engine.clone(), config, session_id, control, max_tasks).await;
    // A plan-resume boundary is final for steering, exactly like a Leader
    // prompt run: anything still pending was not consumed at a turn boundary
    // and must not leak into a later run that reuses the Leader row.
    if let Some(agent_id) = &leader_id
        && let Err(error) = engine
            .cancel_pending_steering_for_agent(
                session_id,
                agent_id,
                "plan resume ended before the steering message was delivered",
            )
            .await
    {
        tracing::warn!(%error, agent_id, "failed to cancel pending steering after plan resume");
    }
    if result.is_err()
        && let Some(agent_id) = &leader_id
        && let Err(error) = engine.update_agent_status(agent_id, "failed").await
    {
        tracing::warn!(%error, agent_id, "failed to mark the leader failed after a plan-resume error");
    }
    result
}

async fn run_plan_resume_inner(
    engine: Engine,
    config: AgentConfig,
    session_id: &str,
    control: Arc<RunControl>,
    max_tasks: Option<usize>,
) -> Result<()> {
    let store = engine.store().clone();
    let (_, project) = load_session_project(store, session_id).await?;
    let session = engine.ensure_session_worktree(session_id).await?;
    let plan = engine
        .get_team_plan(session_id)
        .await?
        .ok_or_else(|| anyhow!("session has no TeamPlan"))?;
    let worktree = PathBuf::from(
        session
            .worktree
            .clone()
            .ok_or_else(|| anyhow!("session has no worktree"))?,
    );
    let session_branch = session.branch.clone().unwrap_or_default();
    let leader = engine
        .list_agents(session_id)
        .await?
        .into_iter()
        .find(|agent| agent.role == "leader");
    let leader_id = leader.as_ref().map(|agent| agent.id.clone());
    let mut spec = AgentSpec {
        id: leader_id.clone().unwrap_or_else(|| "leader".to_string()),
        role: AgentRole::Leader,
        name: leader
            .map(|agent| agent.name)
            .unwrap_or_else(|| "Leader".to_string()),
        depth: 0,
        parent_name: None,
        title: None,
        task_id: None,
        department: None,
        identity_id: None,
        identity_generation: None,
        profile: AgentProfile::Generic,
        allow_delegation: true,
        task_kind: None,
        auto_approve: false,
        worktree: worktree.clone(),
        branch: session_branch.clone(),
        session_worktree: worktree.clone(),
        session_branch,
        write_scope: Vec::new(),
        base_commit: session.base_commit.clone().unwrap_or_default(),

        workspace_id: None,
        session_workspace_id: None,
        parent_workspace_id: None,
    };
    let (identity_id, identity_generation) =
        match resolve_run_identity(&engine, &session, &spec).await {
            Ok(identity) => identity,
            Err(error) => {
                if let Err(finalize_error) = control
                    .finalize_session(&engine, session_id, "failed")
                    .await
                {
                    tracing::warn!(
                        %finalize_error,
                        session_id,
                        "failed to finalize a plan-resume session after an identity error"
                    );
                }
                return Err(error);
            }
        };
    spec.identity_id = identity_id;
    spec.identity_generation = identity_generation;
    if let Some(identity_id) = &spec.identity_id
        && let Err(error) = engine
            .set_agent_identity_binding(&spec.id, Some(identity_id))
            .await
    {
        tracing::warn!(%error, agent_id = %spec.id, "failed to persist run identity binding");
    }
    let budget = load_session_budget(&engine, &session, Some(&config)).await?;
    control.arm_preemption_deadline(
        budget.wall_clock_deadline(),
        engine.get_preemption_policy(&session.project_id).await?,
    );
    if budget.exhausted() {
        emit(
            &engine,
            session_id,
            &spec,
            "agent.budget_exceeded",
            serde_json::json!({
                "reason": budget.exceeded_reason().unwrap_or("tokens"),
                "limit": session.token_budget,
                "spent": budget.spent(),
                "cost_limit_usd": session.cost_budget_usd,
                "cost_spent_usd": budget.cost_spent(),
                "time_budget_secs": session.time_budget_secs,
                "elapsed_secs": budget.elapsed_secs(),
            }),
        )
        .await?;
        control
            .finalize_session(&engine, session_id, "failed")
            .await?;
        return Ok(());
    }
    if let Err(error) =
        crate::run_journal::supersede_unresolved_runs(&engine, session_id, "plan-resume").await
    {
        control
            .finalize_session(&engine, session_id, "failed")
            .await?;
        return Err(error);
    }
    let journal = crate::run_journal::RunJournal::begin(
        &engine,
        &session,
        &project.id,
        &spec.id,
        &spec.name,
        spec.role.as_str(),
        None,
        None,
        &plan.goal,
        &config.provider_name,
        &model_for(&config, spec.role),
        &worktree,
        budget.run_snapshot(),
        false,
    )
    .await?;
    let mut journal_outcome: (&str, String) = ("completed", String::new());
    let operation: Result<()> = async {
        if let Some(agent_id) = &leader_id {
            engine.update_agent_status(agent_id, "running").await?;
        }
        let event_kind = if max_tasks.is_some() {
            "agent.task_dispatched"
        } else {
            "agent.plan_resumed"
        };
        emit(
            &engine,
            session_id,
            &spec,
            event_kind,
            serde_json::json!({
                "goal": plan.goal,
                "model": model_for(&config, spec.role),
                "provider": config.provider_name,
                "worktree": session.worktree,
                "branch": session.branch,
                "task_limit": max_tasks,
            }),
        )
        .await?;

        let result = execute_team_plan(
            &engine, &config, &session, &project, &control, &budget, &spec, &plan, max_tasks,
        )
        .await;
        match result? {
            PlanRunResult::Done(mut summary) => {
                if let Some(agent_id) = &leader_id {
                    engine.update_agent_status(agent_id, "idle").await?;
                }
                match delivery_gate_status(&engine, &session, &spec).await {
                    Ok(gate) if gate.has_plan => {
                        emit(
                            &engine,
                            session_id,
                            &spec,
                            vp_protocol::types::SESSION_DELIVERY_GATE_EVENT,
                            serde_json::json!({
                                "schema": "verlinpark.delivery_gate/v1",
                                "passed": gate.passed,
                                "attempt": 1,
                                "finalized": true,
                                "plan_revision": gate.plan_revision,
                                "remaining_tasks": gate.remaining_tasks,
                                "readiness_level": gate.readiness_level,
                                "merge": gate.merge,
                                "reasons": &gate.reasons,
                            }),
                        )
                        .await?;
                        if !gate.passed {
                            summary.push_str("\n\nDELIVERY GATE: not delivered. ");
                            summary.push_str(&gate.reasons.join("; "));
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            session_id,
                            "plan delivery gate check failed; allowing the final summary"
                        );
                    }
                }
                emit(
                    &engine,
                    session_id,
                    &spec,
                    "agent.message",
                    serde_json::json!({"text": summary}),
                )
                .await?;
                control
                    .finalize_session(&engine, session_id, "idle")
                    .await?;
            }
            PlanRunResult::Cancelled => {
                journal_outcome = if control.is_preempted() {
                    (
                        "interrupted",
                        "preempted: the paused/resumed plan was hard-preempted before it completed"
                            .to_string(),
                    )
                } else {
                    (
                        "interrupted",
                        "cancelled: the plan resume was cancelled before it completed".to_string(),
                    )
                };
                if let Some(agent_id) = &leader_id {
                    engine.update_agent_status(agent_id, "cancelled").await?;
                }
                if let Some(snapshot) = control.preempt_report() {
                    emit(
                        &engine,
                        session_id,
                        &spec,
                        "agent.cancelled",
                        serde_json::json!({
                            "resumed_plan": true,
                            "preempted": true,
                            "reason": snapshot.reason.as_str(),
                            "phase": snapshot.phase.as_str(),
                        }),
                    )
                    .await?;
                    record_terminal_preemption(
                        &engine,
                        session_id,
                        &project.id,
                        &spec,
                        &control,
                        &snapshot,
                    )
                    .await?;
                } else {
                    emit(
                        &engine,
                        session_id,
                        &spec,
                        "agent.cancelled",
                        serde_json::json!({"resumed_plan": true}),
                    )
                    .await?;
                    control
                        .finalize_session(&engine, session_id, "cancelled")
                        .await?;
                }
            }
            PlanRunResult::Deferred(wait) => {
                journal_outcome = ("deferred", format!("waiting for gate {}", wait.gate_id));
                if let Some(agent_id) = &leader_id {
                    engine.update_agent_status(agent_id, "idle").await?;
                }
                if let Ok(gate) = delivery_gate_status(&engine, &session, &spec).await
                    && gate.has_plan
                {
                    emit(
                        &engine,
                        session_id,
                        &spec,
                        vp_protocol::types::SESSION_DELIVERY_GATE_EVENT,
                        serde_json::json!({
                            "schema": "verlinpark.delivery_gate/v1",
                            "passed": false,
                            "attempt": 1,
                            "finalized": false,
                            "plan_revision": gate.plan_revision,
                            "remaining_tasks": gate.remaining_tasks,
                            "readiness_level": gate.readiness_level,
                            "merge": gate.merge,
                            "reasons": &gate.reasons,
                        }),
                    )
                    .await?;
                }
                emit(
                    &engine,
                    session_id,
                    &spec,
                    "agent.deferred",
                    serde_json::json!({
                        "gate_id": wait.gate_id,
                        "continuation_id": wait.continuation_id,
                        "summary": truncate(&wait.summary),
                        "reason": "external_gate",
                        "resumed_plan": true,
                    }),
                )
                .await?;
                control
                    .finalize_session(&engine, session_id, "idle")
                    .await?;
            }
            PlanRunResult::BudgetExceeded(stop) => {
                journal_outcome = ("failed", stop.summary());
                if let Some(agent_id) = &leader_id {
                    engine.update_agent_status(agent_id, "failed").await?;
                }
                let mut payload = stop.payload();
                if let Some(object) = payload.as_object_mut() {
                    object.insert(
                        "time_budget_secs".into(),
                        serde_json::json!(session.time_budget_secs),
                    );
                }
                emit(&engine, session_id, &spec, "agent.budget_exceeded", payload).await?;
                control
                    .finalize_session(&engine, session_id, "failed")
                    .await?;
            }
        }
        Ok(())
    }
    .await;
    if operation.is_err()
        && let Some(agent_id) = &leader_id
        && let Err(status_error) = engine.update_agent_status(agent_id, "failed").await
    {
        tracing::warn!(
            %status_error,
            agent_id,
            "failed to mark the leader failed after a plan-resume operation error"
        );
    }
    let finish = match (&operation, journal_outcome.0) {
        (Err(error), _) => {
            journal
                .finish_failed(&engine, "plan_resume_error", &format!("{error:#}"))
                .await
        }
        (Ok(()), "interrupted") => {
            let reason = journal_outcome.1.as_str();
            let kind = if control.is_preempted() {
                "preempted"
            } else {
                "cancelled"
            };
            journal.finish_interrupted(&engine, kind, reason).await
        }
        (Ok(()), "deferred") => {
            let reason = journal_outcome.1.clone();
            journal.finish_deferred(&engine, &reason).await
        }
        (Ok(()), "failed") => {
            let reason = journal_outcome.1.clone();
            journal
                .finish_failed(&engine, "budget_exceeded", &reason)
                .await
        }
        (Ok(()), _) => journal.finish_completed(&engine).await,
    };
    if let Err(error) = finish {
        tracing::warn!(%error, run_id = journal.id(), "failed to finish the plan-resume run journal");
    }
    operation
}
