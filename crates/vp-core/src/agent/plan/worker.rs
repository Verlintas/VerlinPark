use super::*;

async fn worker_cancel_requested(
    engine: &Engine,
    session_id: &str,
    control: &RunControl,
    task_id: Option<&str>,
) -> Result<bool> {
    if control.is_cancelled() {
        return Ok(true);
    }
    match task_id {
        Some(task_id) => engine.plan_task_cancel_requested(session_id, task_id).await,
        None => Ok(false),
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::agent) async fn finish_worker(
    engine: &Engine,
    config: &AgentConfig,
    session: &Session,
    project: &Project,
    control: &RunControl,
    budget: &SessionBudget,
    manager_spec: &AgentSpec,
    worker_spec: &AgentSpec,
    objective: &str,
    summary: &str,
    acceptance: Option<&str>,
) -> Result<WorkerFinish> {
    let commit = match commit_worker(worker_spec, &worker_spec.name).await {
        Ok(commit) => commit,
        Err(error) => {
            let summary = format!("integration failed: {error}");
            engine
                .update_agent_status(&worker_spec.id, "failed")
                .await?;
            emit(
                engine,
                &session.id,
                worker_spec,
                "agent.finished",
                serde_json::json!({
                    "status": "failed",
                    "summary": truncate(&summary),
                    "merged": false,
                    "worktree": worker_spec.worktree,
                    "branch": worker_spec.branch,
                }),
            )
            .await?;
            return Ok(WorkerFinish::Done {
                report: summary,
                success: false,
            });
        }
    };
    let Some(commit) = commit else {
        engine.update_agent_status(&worker_spec.id, "idle").await?;
        emit(
            engine,
            &session.id,
            worker_spec,
            "agent.finished",
            serde_json::json!({
                "status": "idle",
                "summary": truncate(summary),
                "merged": false,
                "verified": false,
                "worktree": worker_spec.worktree,
                "branch": worker_spec.branch,
            }),
        )
        .await?;
        return Ok(WorkerFinish::Done {
            report: format!("no changes to merge\n{}", truncate(summary)),
            success: !worker_report_reports_failure(summary),
        });
    };

    try_record_worker_commit_effect(engine, session, worker_spec, &commit).await?;
    let changed_paths = bounded_worker_changed_paths(worker_spec, &commit);
    // The provider run has finished; keep the team graph truthful while the
    // independent Verifier and Integrator work on this commit.
    engine
        .update_agent_status(&worker_spec.id, "verifying")
        .await?;
    let verification = verify_worker(
        engine,
        config,
        session,
        project,
        control,
        budget,
        manager_spec,
        worker_spec,
        &commit,
        objective,
        summary,
        acceptance,
        false,
        &VerifierProvenance::default(),
    )
    .await?;
    match verification {
        VerificationOutcome::Approved(verdict) => {
            // A cancel can arrive while the Verifier's final turn is running.
            // Re-check after verification and before enqueueing the commit so
            // an operator cancel is not lost to the integration path.
            if worker_cancel_requested(engine, &session.id, control, worker_spec.task_id.as_deref())
                .await?
            {
                engine
                    .update_agent_status(&worker_spec.id, "cancelled")
                    .await?;
                emit(
                    engine,
                    &session.id,
                    worker_spec,
                    "agent.finished",
                    serde_json::json!({
                        "status": "cancelled",
                        "summary": truncate(summary),
                        "commit": commit,
                        "changed_paths": changed_paths,
                        "merged": false,
                        "verified": true,
                        "approved": true,
                        "verdict": truncate(&verdict.summary),
                        "reason": "cancel observed before integration",
                        "worktree": worker_spec.worktree,
                        "branch": worker_spec.branch,
                    }),
                )
                .await?;
                return Ok(WorkerFinish::Cancelled);
            }
            engine
                .update_agent_status(&worker_spec.id, "merging")
                .await?;
            match integrate_worker(
                engine,
                session,
                worker_spec,
                &commit,
                &verdict.summary,
                config.integration_command.as_deref(),
            )
            .await
            {
                Ok(detail) => {
                    record_verification_memory(
                        engine,
                        &session.id,
                        worker_spec.task_id.as_deref(),
                        &worker_spec.name,
                        &commit,
                        &verdict,
                        Some(&detail),
                    )
                    .await;
                    engine.update_agent_status(&worker_spec.id, "idle").await?;
                    emit(
                        engine,
                        &session.id,
                        worker_spec,
                        "agent.finished",
                        serde_json::json!({
                            "status": "idle",
                            "summary": truncate(summary),
                            "commit": commit,
                            "changed_paths": changed_paths,
                            "merged": true,
                            "verified": true,
                            "approved": true,
                            "integrator": true,
                            "integration": truncate(&detail),
                            "verdict": truncate(&verdict.summary),
                            "worktree": worker_spec.worktree,
                            "branch": worker_spec.branch,
                        }),
                    )
                    .await?;
                    Ok(WorkerFinish::Done {
                        report: format!(
                            "merged: true\nverified: true\nintegrator: {}\n{}\nverdict: {}",
                            truncate(&detail),
                            truncate(summary),
                            truncate(&verdict.summary)
                        ),
                        success: true,
                    })
                }
                Err(error) => {
                    engine
                        .update_agent_status(&worker_spec.id, "failed")
                        .await?;
                    emit(
                        engine,
                        &session.id,
                        worker_spec,
                        "agent.finished",
                        serde_json::json!({
                            "status": "failed",
                            "summary": truncate(error.to_string().as_str()),
                            "commit": commit,
                            "changed_paths": changed_paths,
                            "merged": false,
                            "verified": true,
                            "approved": true,
                            "integrator": true,
                            "verdict": truncate(&verdict.summary),
                            "worktree": worker_spec.worktree,
                            "branch": worker_spec.branch,
                        }),
                    )
                    .await?;
                    let memory_integration = format!("integration failed: {error:#}");
                    record_verification_memory(
                        engine,
                        &session.id,
                        worker_spec.task_id.as_deref(),
                        &worker_spec.name,
                        &commit,
                        &verdict,
                        Some(&memory_integration),
                    )
                    .await;
                    Ok(WorkerFinish::Done {
                        report: format!(
                            "merge/integration failed: {error}\nverdict: {}",
                            truncate(&verdict.summary)
                        ),
                        success: false,
                    })
                }
            }
        }
        VerificationOutcome::Rejected(verdict) => {
            engine
                .update_agent_status(&worker_spec.id, "changes_requested")
                .await?;
            emit(
                engine,
                &session.id,
                worker_spec,
                "agent.finished",
                serde_json::json!({
                    "status": "changes_requested",
                    "summary": truncate(summary),
                    "commit": commit,
                    "changed_paths": changed_paths,
                    "merged": false,
                    "verified": true,
                    "approved": false,
                    "verdict": truncate(&verdict.summary),
                    "worktree": worker_spec.worktree,
                    "branch": worker_spec.branch,
                }),
            )
            .await?;
            record_verification_memory(
                engine,
                &session.id,
                worker_spec.task_id.as_deref(),
                &worker_spec.name,
                &commit,
                &verdict,
                None,
            )
            .await;
            Ok(WorkerFinish::Done {
                report: format!(
                    "merged: false\nverification rejected:\n{}",
                    truncate(&verdict.summary)
                ),
                success: false,
            })
        }
        VerificationOutcome::Error(error) => {
            engine
                .update_agent_status(&worker_spec.id, "failed")
                .await?;
            emit(
                engine,
                &session.id,
                worker_spec,
                "agent.finished",
                serde_json::json!({
                    "status": "failed",
                    "summary": truncate(&error),
                    "commit": commit,
                    "changed_paths": changed_paths,
                    "merged": false,
                    "verified": false,
                    "worktree": worker_spec.worktree,
                    "branch": worker_spec.branch,
                }),
            )
            .await?;
            Ok(WorkerFinish::Done {
                report: format!("verification error: {error}"),
                success: false,
            })
        }
        VerificationOutcome::Cancelled => {
            engine
                .update_agent_status(&worker_spec.id, "cancelled")
                .await?;
            emit(
                engine,
                &session.id,
                worker_spec,
                "agent.finished",
                serde_json::json!({
                    "status": "cancelled",
                    "commit": commit,
                    "merged": false,
                }),
            )
            .await?;
            Ok(WorkerFinish::Cancelled)
        }
        VerificationOutcome::BudgetExceeded(stop) => {
            engine
                .update_agent_status(&worker_spec.id, "failed")
                .await?;
            emit(
                engine,
                &session.id,
                worker_spec,
                "agent.finished",
                serde_json::json!({
                    "status": "failed",
                    "summary": format!("{} during verification", stop.summary()),
                    "commit": commit,
                    "merged": false,
                }),
            )
            .await?;
            if stop.is_abortive() {
                Ok(WorkerFinish::BudgetExceeded(stop))
            } else {
                Ok(WorkerFinish::Done {
                    report: format!("verification stopped: {}", stop.summary()),
                    success: false,
                })
            }
        }
    }
}

/// Finish one workspace-bound Labour run. The Labour commit is merged into the
/// parent Worker session workspace with scope/diff checks and an exact
/// rollback. This is internal Worker integration, not a Verifier/Integrator
/// bypass: the resulting Worker commit still enters the normal Verifier ->
/// merge queue -> deterministic Integrator path.
pub(in crate::agent) async fn finish_labour(
    engine: &Engine,
    session: &Session,
    parent_spec: &AgentSpec,
    labour_spec: &AgentSpec,
    summary: &str,
) -> Result<WorkerFinish> {
    let commit = match commit_worker(labour_spec, &labour_spec.name).await {
        Ok(commit) => commit,
        Err(error) => {
            let detail = format!("Labour commit failed: {error}");
            engine
                .update_agent_status(&labour_spec.id, "failed")
                .await?;
            emit(
                engine,
                &session.id,
                labour_spec,
                "agent.finished",
                serde_json::json!({
                    "status": "failed",
                    "summary": truncate(&detail),
                    "merged": false,
                    "worktree": labour_spec.worktree,
                    "branch": labour_spec.branch,
                    "parent_workspace_id": labour_spec.parent_workspace_id,
                }),
            )
            .await?;
            return Ok(WorkerFinish::Done {
                report: detail,
                success: false,
            });
        }
    };
    let Some(commit) = commit else {
        engine.update_agent_status(&labour_spec.id, "idle").await?;
        emit(
            engine,
            &session.id,
            labour_spec,
            "agent.finished",
            serde_json::json!({
                "status": "idle",
                "summary": truncate(summary),
                "merged": false,
                "worktree": labour_spec.worktree,
                "branch": labour_spec.branch,
                "parent_workspace_id": labour_spec.parent_workspace_id,
            }),
        )
        .await?;
        return Ok(WorkerFinish::Done {
            report: format!("no changes to merge\n{}", truncate(summary)),
            success: !worker_report_reports_failure(summary),
        });
    };
    try_record_worker_commit_effect(engine, session, labour_spec, &commit).await?;
    let workspace_id = parent_spec
        .workspace_id
        .as_deref()
        .ok_or_else(|| anyhow!("Labour workspace binding has no parent project workspace"))?;
    let outcome = engine
        .merge_labour_commit(
            workspace_id,
            &session.id,
            &labour_spec.id,
            labour_spec.task_id.as_deref(),
            &commit,
            &labour_spec.write_scope,
        )
        .await;
    match outcome {
        Ok(outcome) if outcome.merged => {
            engine.update_agent_status(&labour_spec.id, "idle").await?;
            emit(
                engine,
                &session.id,
                labour_spec,
                "agent.finished",
                serde_json::json!({
                    "status": "idle",
                    "summary": truncate(summary),
                    "commit": commit,
                    "merged": true,
                    "merged_into": "worker_workspace",
                    "pre_merge": outcome.pre_merge,
                    "post_merge": outcome.post_merge,
                    "paths": outcome.paths,
                    "worktree": labour_spec.worktree,
                    "branch": labour_spec.branch,
                    "parent_workspace_id": labour_spec.parent_workspace_id,
                }),
            )
            .await?;
            Ok(WorkerFinish::Done {
                report: format!(
                    "merged into Worker workspace: true\ncommit: {}\nworker commit: {}\npaths: {}\n{}",
                    commit,
                    outcome.post_merge,
                    truncate(&outcome.paths.join(", ")),
                    truncate(summary)
                ),
                success: true,
            })
        }
        Ok(outcome) => {
            let detail = truncate(&outcome.detail);
            engine
                .update_agent_status(&labour_spec.id, "failed")
                .await?;
            emit(
                engine,
                &session.id,
                labour_spec,
                "agent.finished",
                serde_json::json!({
                    "status": "failed",
                    "summary": truncate(&detail),
                    "commit": commit,
                    "merged": false,
                    "merged_into": "worker_workspace",
                    "pre_merge": outcome.pre_merge,
                    "post_merge": outcome.post_merge,
                    "conflicts": outcome.conflicts,
                    "paths": outcome.paths,
                    "worktree": labour_spec.worktree,
                    "branch": labour_spec.branch,
                    "parent_workspace_id": labour_spec.parent_workspace_id,
                }),
            )
            .await?;
            Ok(WorkerFinish::Done {
                report: format!(
                    "internal Worker integration failed; Worker HEAD is unchanged at {}\n{}\n{}",
                    outcome.pre_merge,
                    detail,
                    truncate(summary)
                ),
                success: false,
            })
        }
        Err(error) => {
            let detail = truncate(&format!("{error:#}"));
            engine
                .update_agent_status(&labour_spec.id, "failed")
                .await?;
            emit(
                engine,
                &session.id,
                labour_spec,
                "agent.finished",
                serde_json::json!({
                    "status": "failed",
                    "summary": detail,
                    "commit": commit,
                    "merged": false,
                    "merged_into": "worker_workspace",
                    "worktree": labour_spec.worktree,
                    "branch": labour_spec.branch,
                    "parent_workspace_id": labour_spec.parent_workspace_id,
                }),
            )
            .await?;
            Ok(WorkerFinish::Done {
                report: format!("internal Worker integration failed: {detail}"),
                success: false,
            })
        }
    }
}

pub(in crate::agent) fn parse_verdict(input: &serde_json::Value) -> Result<VerifierVerdict> {
    let approved = input
        .get("approved")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| anyhow!("approved is required"))?;
    let summary = input
        .get("summary")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|summary| !summary.is_empty())
        .ok_or_else(|| anyhow!("summary is required"))?
        .to_string();
    if summary.chars().count() > vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS {
        anyhow::bail!(
            "summary exceeds the pathological {} character guard",
            vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS
        );
    }
    Ok(VerifierVerdict { approved, summary })
}

#[cfg(test)]
mod verdict_tests {
    use super::parse_verdict;

    #[test]
    fn long_verdict_summaries_are_preserved() {
        let long = "x".repeat(50_000);
        let verdict = parse_verdict(&serde_json::json!({
            "approved": true,
            "summary": long,
        }))
        .unwrap();
        assert!(verdict.approved);
        assert_eq!(verdict.summary.chars().count(), 50_000);
    }

    #[test]
    fn pathological_verdict_summary_is_rejected() {
        let too_long = "x".repeat(vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS + 1);
        assert!(
            parse_verdict(&serde_json::json!({
                "approved": true,
                "summary": too_long,
            }))
            .is_err()
        );
    }

    #[test]
    fn empty_or_missing_verdict_summary_still_fails() {
        assert!(parse_verdict(&serde_json::json!({"approved": true})).is_err());
        assert!(parse_verdict(&serde_json::json!({"approved": true, "summary": "   "})).is_err());
    }
}
