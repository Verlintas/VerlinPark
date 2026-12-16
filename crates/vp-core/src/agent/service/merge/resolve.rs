use std::collections::HashSet;

use super::*;

impl AgentService {
    /// Resolve a merge conflict with an internal coding agent, re-verify the
    /// rebased branch, then integrate it. This is an explicit user action: it
    /// skips routine prompts for the resolver and verifier because the user
    /// already chose auto-resolution, but host-level operations are still
    /// denied and the shell sandbox still applies.
    pub async fn resolve_merge(&self, entry_id: &str) -> Result<MergeQueueEntry> {
        self.resolve_merge_with_limit(entry_id, None).await
    }

    pub(in crate::agent) async fn resolve_merge_with_limit(
        &self,
        entry_id: &str,
        max_resolve_tokens: Option<u64>,
    ) -> Result<MergeQueueEntry> {
        let entry = self
            .engine
            .get_merge_queue_entry(entry_id)
            .await?
            .ok_or_else(|| anyhow!("merge queue entry not found: {entry_id}"))?;
        if entry.status != "conflict" {
            return Err(anyhow!(
                "merge queue entry is {}, only conflict entries can be auto-resolved",
                entry.status
            ));
        }
        let (session, project) =
            load_session_project(self.engine.store().clone(), &entry.session_id).await?;
        if session.status == "imported" {
            anyhow::bail!("imported sessions are read-only archives");
        }
        if session.status == "landed" {
            anyhow::bail!("session is already landed");
        }
        crate::ensure_session_quiescent(&session, "resolve a merge")?;
        self.engine
            .ensure_custos_merge_allowed(&session.id, &entry.branch, Some(&entry.id))
            .await?;
        self.engine
            .ensure_no_active_session_operation(&session.id, "resolve a merge")
            .await?;
        let config = self
            .config
            .read()
            .ok()
            .and_then(|config| config.as_ref().cloned())
            .ok_or_else(|| anyhow!("agent provider is not configured"))?;
        let previous_status = if session.status == "draft" {
            "idle".to_string()
        } else {
            session.status.clone()
        };
        let control = Arc::new(RunControl::new());
        {
            let mut runs = self
                .runs
                .lock()
                .map_err(|_| anyhow!("agent run mutex poisoned"))?;
            if runs.contains_key(&session.id) {
                return Err(anyhow!(
                    "session is running; stop or wait before auto-resolving a merge"
                ));
            }
            runs.insert(session.id.clone(), control.clone());
        }
        if let Err(error) = self
            .engine
            .update_session_status(&session.id, "queued")
            .await
        {
            if let Ok(mut runs) = self.runs.lock() {
                runs.remove(&session.id);
            }
            let _ = self
                .engine
                .update_session_status(&session.id, &previous_status)
                .await;
            return Err(error);
        }
        let permit = tokio::select! {
            permit = self
                .global_slots
                .acquire(&session.id, &session.project_id, session.priority, &control) => permit,
            _ = wait_for_cancel(&control) => None,
        };
        let Some(_permit) = permit else {
            if let Ok(mut runs) = self.runs.lock() {
                runs.remove(&session.id);
            }
            self.restore_operation_status(&session.id, &previous_status)
                .await;
            return Err(anyhow!(
                "auto-resolution cancelled while waiting for a global slot"
            ));
        };
        if control.is_cancelled() {
            if let Ok(mut runs) = self.runs.lock() {
                runs.remove(&session.id);
            }
            self.restore_operation_status(&session.id, &previous_status)
                .await;
            return Err(anyhow!("auto-resolution cancelled"));
        }
        if let Err(error) = self
            .engine
            .update_session_status(&session.id, "running")
            .await
        {
            if let Ok(mut runs) = self.runs.lock() {
                runs.remove(&session.id);
            }
            self.restore_operation_status(&session.id, &previous_status)
                .await;
            return Err(error);
        }
        let result = self
            .resolve_merge_inner(
                &config,
                &session,
                &project,
                &entry,
                &control,
                max_resolve_tokens,
            )
            .await;
        if let Ok(mut runs) = self.runs.lock() {
            runs.remove(&session.id);
        }
        self.restore_operation_status(&session.id, &previous_status)
            .await;
        result
    }

    pub(in crate::agent) async fn resolve_merge_inner(
        &self,
        config: &AgentConfig,
        session: &Session,
        project: &Project,
        entry: &MergeQueueEntry,
        control: &RunControl,
        max_resolve_tokens: Option<u64>,
    ) -> Result<MergeQueueEntry> {
        let agents = self.engine.list_agents(&session.id).await?;
        let worker = agents
            .iter()
            .find(|agent| agent.id == entry.agent_id)
            .ok_or_else(|| anyhow!("worker agent not found: {}", entry.agent_id))?;
        let worker_worktree = worker
            .worktree
            .clone()
            .map(PathBuf::from)
            .ok_or_else(|| anyhow!("worker has no worktree: {}", entry.agent_id))?;
        let session_worktree = session
            .worktree
            .clone()
            .map(PathBuf::from)
            .ok_or_else(|| anyhow!("session has no worktree"))?;
        let session_branch = session
            .branch
            .clone()
            .ok_or_else(|| anyhow!("session has no branch"))?;

        let clean_worktree = session_worktree.clone();
        let clean = tokio::task::spawn_blocking(move || {
            worktree::git_output(&clean_worktree, &["status", "--porcelain"])
        })
        .await??;
        if !clean.trim().is_empty() {
            anyhow::bail!("session worktree has uncommitted changes; commit or discard them first");
        }
        let clean_worker = worker_worktree.clone();
        let clean = tokio::task::spawn_blocking(move || {
            worktree::git_output(&clean_worker, &["status", "--porcelain"])
        })
        .await??;
        if !clean.trim().is_empty() {
            anyhow::bail!("worker worktree has uncommitted changes; resolve them first");
        }
        let base_worktree = session_worktree.clone();
        let base_commit =
            tokio::task::spawn_blocking(move || worktree::head_commit(&base_worktree)).await??;
        let original_worktree = worker_worktree.clone();
        let original_head =
            tokio::task::spawn_blocking(move || worktree::head_commit(&original_worktree))
                .await??;
        let untracked_before_rebase = {
            let probe = worker_worktree.clone();
            tokio::task::spawn_blocking(move || worktree::untracked_files(&probe)).await??
        };

        let rebase_worktree = worker_worktree.clone();
        let rebase_onto = session_branch.clone();
        let rebase = tokio::task::spawn_blocking(move || {
            worktree::rebase_onto_keep_conflicts(&rebase_worktree, &rebase_onto)
        })
        .await?;
        let mut conflict_paths = Vec::new();
        let mut resolver_agent: Option<AgentRecord> = None;
        let mut resolver_spec: Option<AgentSpec> = None;
        let outcome = match rebase {
            Ok(()) => {
                // Clean rebase: no conflict resolver agent, provider call, or
                // resolver staging is needed.
                "rebase completed cleanly without conflicts".to_string()
            }
            Err(error) => {
                let paths_worktree = worker_worktree.clone();
                let paths = tokio::task::spawn_blocking(move || {
                    worktree::conflicted_paths(&paths_worktree)
                })
                .await??;
                let in_progress_worktree = worker_worktree.clone();
                let in_progress = tokio::task::spawn_blocking(move || {
                    worktree::rebase_in_progress(&in_progress_worktree)
                })
                .await?;
                if paths.is_empty() || !in_progress {
                    let detail = truncate(&format!("rebase failed: {error:#}"));
                    self.engine
                        .update_merge_queue_entry(&entry.id, "conflict", Some(detail.clone()))
                        .await?;
                    return Err(anyhow!(detail));
                }
                conflict_paths = paths;
                let detail = truncate(&format!(
                    "rebase conflict in {} path(s): {}",
                    conflict_paths.len(),
                    conflict_paths.join(", ")
                ));
                self.engine
                    .update_merge_queue_entry(&entry.id, "conflict", Some(detail.clone()))
                    .await?;
                let resolver = self
                    .engine
                    .create_agent(
                        &session.id,
                        AgentRole::Worker.as_str(),
                        "Conflict Resolver",
                        Some("Integration".to_string()),
                        worker.parent_id.clone(),
                        &model_for(config, AgentRole::Worker),
                    )
                    .await?;
                self.engine
                    .set_agent_task(
                        &resolver.id,
                        worker.task_id.clone(),
                        worker.department.clone(),
                    )
                    .await?;
                self.engine
                    .set_agent_worktree(
                        &resolver.id,
                        &worker_worktree.to_string_lossy(),
                        &entry.branch,
                    )
                    .await?;
                self.engine
                    .set_agent_profile(&resolver.id, AgentProfile::Coding.as_str())
                    .await?;
                let spec = AgentSpec {
                    id: resolver.id.clone(),
                    role: AgentRole::Worker,
                    name: resolver.name.clone(),
                    depth: 2,
                    parent_name: worker.parent_id.clone(),
                    title: Some("Integration".to_string()),
                    task_id: entry.task_id.clone(),
                    department: None,
                    identity_id: None,
                    identity_generation: None,
                    profile: AgentProfile::Coding,
                    allow_delegation: false,
                    task_kind: None,
                    auto_approve: true,
                    worktree: worker_worktree.clone(),
                    branch: entry.branch.clone(),
                    session_worktree: session_worktree.clone(),
                    session_branch: session_branch.clone(),
                    write_scope: conflict_paths.clone(),
                    base_commit: base_commit.clone(),
                    workspace_id: None,
                    session_workspace_id: None,
                    parent_workspace_id: None,
                };
                emit(
                    &self.engine,
                    &session.id,
                    &spec,
                    "agent.spawned",
                    serde_json::json!({
                        "parent_name": worker.parent_id,
                        "objective": "Resolve a merge conflict",
                        "conflict_paths": conflict_paths,
                    }),
                )
                .await?;
                emit(
                    &self.engine,
                    &session.id,
                    &spec,
                    "integrator.conflict_resolution_started",
                    serde_json::json!({
                        "entry_id": entry.id,
                        "branch": entry.branch,
                        "base_commit": base_commit,
                        "conflict_paths": conflict_paths,
                    }),
                )
                .await?;
                resolver_spec = Some(spec);
                resolver_agent = Some(resolver);
                let spent = session.tokens_in + session.tokens_out;
                let limit = match (session.token_budget, max_resolve_tokens) {
                    (Some(session_limit), Some(cap)) => {
                        Some(session_limit.min(spent.saturating_add(cap)))
                    }
                    (None, Some(cap)) => Some(spent.saturating_add(cap)),
                    (Some(session_limit), None) => Some(session_limit),
                    (None, None) => None,
                };
                let budget = SessionBudget::new(
                    limit,
                    spent,
                    AgentCaps {
                        managers: config.max_managers,
                        workers: config.max_workers,
                        labour: config.max_labour,
                    },
                )
                .with_cost(session.cost_budget_usd, session.cost_spent_usd)
                .with_time(session.time_budget_secs)
                .with_unlimited_flag(self.engine.unlimited_flag(&session.id, session.unlimited))
                .with_scaling_slots(self.engine.scaling_slots(
                    &session.id,
                    &session.project_id,
                    config.max_workers,
                    config.max_labour,
                ));
                let spec = resolver_spec.as_ref().expect("resolver spec set");
                let prompt = format!(
                    "You are resolving a Git rebase conflict for integration queue entry {}.              The worktree is {} on branch {}. The rebase target is session branch {} at commit {}.              Conflicted paths: {}.              Resolve the conflicts in place, preserving the intent of both sides. Do not abort the rebase.              Only modify the conflicted paths listed above; do not create unrelated or untracked files.              Do not commit manually; leave the resolved files in the worktree. Run relevant tests if possible.              The runtime will stage resolved files, continue the rebase, verify the result, and merge it.              Reply with a concise summary of the resolution.",
                    entry.id,
                    worker_worktree.to_string_lossy(),
                    entry.branch,
                    session_branch,
                    base_commit,
                    conflict_paths.join(", ")
                );
                let mut conversation = vec![ChatMessage::user(prompt.clone())];
                let result = run_loop(
                    &self.engine,
                    config,
                    session,
                    project,
                    control,
                    &budget,
                    spec,
                    &prompt,
                    &mut conversation,
                    None,
                    false,
                    None,
                )
                .await;
                let resolver = resolver_agent.as_ref().expect("resolver agent set");
                let outcome = match result {
                    Ok(LoopOutcome::Final(summary)) => summary,
                    Ok(LoopOutcome::Deferred(wait)) => {
                        abort_worker_rebase(&self.engine, &session.id, &worker_worktree, &entry.id)
                            .await;
                        self.engine
                            .update_agent_status(&resolver.id, "failed")
                            .await?;
                        self.engine
                            .update_merge_queue_entry(
                                &entry.id,
                                "conflict",
                                Some("auto-resolution cannot wait on an external gate".into()),
                            )
                            .await?;
                        return Err(anyhow!(
                            "auto-resolution cannot defer to gate {}",
                            wait.gate_id
                        ));
                    }
                    Ok(LoopOutcome::Cancelled) => {
                        abort_worker_rebase(&self.engine, &session.id, &worker_worktree, &entry.id)
                            .await;
                        self.engine
                            .update_agent_status(&resolver.id, "cancelled")
                            .await?;
                        self.engine
                            .update_merge_queue_entry(
                                &entry.id,
                                "conflict",
                                Some("auto-resolution cancelled".into()),
                            )
                            .await?;
                        return Err(anyhow!("auto-resolution cancelled"));
                    }
                    Ok(LoopOutcome::BudgetExceeded(stop)) => {
                        abort_worker_rebase(&self.engine, &session.id, &worker_worktree, &entry.id)
                            .await;
                        self.engine
                            .update_agent_status(&resolver.id, "failed")
                            .await?;
                        self.engine
                            .update_merge_queue_entry(&entry.id, "conflict", Some(stop.summary()))
                            .await?;
                        return Err(anyhow!("{} during auto-resolution", stop.summary()));
                    }
                    Ok(LoopOutcome::Verdict(_)) => {
                        abort_worker_rebase(&self.engine, &session.id, &worker_worktree, &entry.id)
                            .await;
                        self.engine
                            .update_agent_status(&resolver.id, "failed")
                            .await?;
                        return Err(anyhow!("resolver returned a verdict unexpectedly"));
                    }
                    Err(error) => {
                        abort_worker_rebase(&self.engine, &session.id, &worker_worktree, &entry.id)
                            .await;
                        self.engine
                            .update_agent_status(&resolver.id, "failed")
                            .await?;
                        let detail = truncate(&format!("auto-resolution failed: {error:#}"));
                        self.engine
                            .update_merge_queue_entry(&entry.id, "conflict", Some(detail.clone()))
                            .await?;
                        return Err(anyhow!(detail));
                    }
                };

                // Only the originally conflicted paths may be altered by the
                // resolver; reject unrelated edits/untracked files and abort
                // the rebase cleanly.
                let status_worktree = worker_worktree.clone();
                let changed =
                    tokio::task::spawn_blocking(move || worktree::status_paths(&status_worktree))
                        .await??;
                let allowed = conflict_paths.iter().cloned().collect::<HashSet<String>>();
                let unexpected = changed
                    .into_iter()
                    .filter(|path| !allowed.contains(path))
                    .collect::<Vec<_>>();
                if !unexpected.is_empty() {
                    abort_worker_rebase(&self.engine, &session.id, &worker_worktree, &entry.id)
                        .await;
                    let cleanup_probe = worker_worktree.clone();
                    let untracked_before = untracked_before_rebase.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        worktree::remove_new_untracked_files(&cleanup_probe, &untracked_before)
                    })
                    .await;
                    self.engine
                        .update_agent_status(&resolver.id, "failed")
                        .await?;
                    let detail = truncate(&format!(
                        "resolver modified paths outside the conflict set: {}",
                        unexpected.join(", ")
                    ));
                    self.engine
                        .update_merge_queue_entry(&entry.id, "conflict", Some(detail.clone()))
                        .await?;
                    return Err(anyhow!(detail));
                }

                let stage_worktree = worker_worktree.clone();
                let stage_paths = conflict_paths.clone();
                let remaining = tokio::task::spawn_blocking(move || -> Result<Vec<String>> {
                    if worktree::rebase_in_progress(&stage_worktree) {
                        worktree::stage_paths(&stage_worktree, &stage_paths)?;
                    }
                    worktree::conflicted_paths(&stage_worktree)
                })
                .await??;
                if !remaining.is_empty() {
                    abort_worker_rebase(&self.engine, &session.id, &worker_worktree, &entry.id)
                        .await;
                    self.engine
                        .update_agent_status(&resolver.id, "failed")
                        .await?;
                    let detail = truncate(&format!(
                        "auto-resolution left {} conflicted path(s): {}",
                        remaining.len(),
                        remaining.join(", ")
                    ));
                    self.engine
                        .update_merge_queue_entry(&entry.id, "conflict", Some(detail.clone()))
                        .await?;
                    return Err(anyhow!(detail));
                }

                let marker_worktree = worker_worktree.clone();
                let markers = tokio::task::spawn_blocking(move || {
                    worktree::conflict_markers(&marker_worktree)
                })
                .await??;
                if !markers.is_empty() {
                    abort_worker_rebase(&self.engine, &session.id, &worker_worktree, &entry.id)
                        .await;
                    self.engine
                        .update_agent_status(&resolver.id, "failed")
                        .await?;
                    let detail = truncate(&format!(
                        "auto-resolution left conflict markers in: {}",
                        markers.join(", ")
                    ));
                    self.engine
                        .update_merge_queue_entry(&entry.id, "conflict", Some(detail.clone()))
                        .await?;
                    return Err(anyhow!(detail));
                }

                let continue_worktree = worker_worktree.clone();
                let continued = tokio::task::spawn_blocking(move || -> Result<()> {
                    if worktree::rebase_in_progress(&continue_worktree) {
                        worktree::continue_rebase(&continue_worktree)?;
                    }
                    Ok(())
                })
                .await?;
                if let Err(error) = continued {
                    abort_worker_rebase(&self.engine, &session.id, &worker_worktree, &entry.id)
                        .await;
                    self.engine
                        .update_agent_status(&resolver.id, "failed")
                        .await?;
                    let detail = truncate(&format!("could not complete rebase: {error:#}"));
                    self.engine
                        .update_merge_queue_entry(&entry.id, "conflict", Some(detail.clone()))
                        .await?;
                    return Err(anyhow!(detail));
                }
                outcome
            }
        };

        let commit_worktree = worker_worktree.clone();
        let commit =
            tokio::task::spawn_blocking(move || worktree::head_commit(&commit_worktree)).await??;
        if let Some(resolver) = resolver_agent.as_ref() {
            self.engine
                .update_agent_status(&resolver.id, "idle")
                .await?;
            if let Some(spec) = resolver_spec.as_ref() {
                emit(
                    &self.engine,
                    &session.id,
                    spec,
                    "agent.finished",
                    serde_json::json!({
                        "status": "idle",
                        "summary": truncate(&outcome),
                        "resolved": true,
                        "commit": commit,
                        "worktree": worker_worktree,
                        "branch": entry.branch,
                    }),
                )
                .await?;
            }
        }

        let manager_spec = AgentSpec {
            id: worker
                .parent_id
                .clone()
                .unwrap_or_else(|| "integrator".to_string()),
            role: AgentRole::Manager,
            name: "Integrator".to_string(),
            depth: 1,
            parent_name: None,
            title: Some("Integration".to_string()),
            task_id: None,
            department: None,
            identity_id: None,
            identity_generation: None,
            profile: AgentProfile::Generic,
            allow_delegation: false,
            task_kind: None,
            auto_approve: true,
            worktree: session_worktree.clone(),
            branch: session_branch.clone(),
            session_worktree: session_worktree.clone(),
            session_branch: session_branch.clone(),
            write_scope: Vec::new(),
            base_commit: base_commit.clone(),

            workspace_id: None,
            session_workspace_id: None,
            parent_workspace_id: None,
        };
        let worker_spec = AgentSpec {
            id: worker.id.clone(),
            role: AgentRole::Worker,
            name: worker.name.clone(),
            depth: 2,
            parent_name: Some("Integrator".to_string()),
            title: worker.title.clone(),
            task_id: entry.task_id.clone(),
            department: None,
            identity_id: None,
            identity_generation: None,
            profile: AgentProfile::Coding,
            allow_delegation: false,
            task_kind: None,
            auto_approve: true,
            worktree: worker_worktree.clone(),
            branch: entry.branch.clone(),
            session_worktree: session_worktree.clone(),
            session_branch: session_branch.clone(),
            write_scope: Vec::new(),
            base_commit: base_commit.clone(),

            workspace_id: None,
            session_workspace_id: None,
            parent_workspace_id: None,
        };
        let spent = session.tokens_in + session.tokens_out;
        let verification_budget = SessionBudget::new(
            session.token_budget,
            spent,
            AgentCaps {
                managers: config.max_managers,
                workers: config.max_workers,
                labour: config.max_labour,
            },
        )
        .with_cost(session.cost_budget_usd, session.cost_spent_usd)
        .with_time(session.time_budget_secs)
        .with_unlimited_flag(self.engine.unlimited_flag(&session.id, session.unlimited))
        .with_scaling_slots(self.engine.scaling_slots(
            &session.id,
            &session.project_id,
            config.max_workers,
            config.max_labour,
        ));
        let verification = verify_worker(
            &self.engine,
            config,
            session,
            project,
            control,
            &verification_budget,
            &manager_spec,
            &worker_spec,
            &commit,
            &format!("Resolve integration conflict for queue entry {}", entry.id),
            &outcome,
            Some("No conflict markers; both sides' intent is preserved; relevant tests pass"),
            true,
            &verifier_provenance_for_entry(entry),
        )
        .await;
        let verification = match verification {
            Ok(value) => value,
            Err(error) => {
                reset_worker_branch(&self.engine, &session.id, &worker_worktree, &original_head)
                    .await;
                self.engine
                    .set_merge_queue_verification(
                        &entry.id,
                        Some(false),
                        Some(truncate(&format!("verification failed to run: {error:#}"))),
                        entry.environment_caveat.clone(),
                    )
                    .await?;
                let detail = truncate(&format!("auto-resolution verification failed: {error:#}"));
                self.engine
                    .update_merge_queue_entry(&entry.id, "conflict", Some(detail.clone()))
                    .await?;
                return Err(anyhow!(detail));
            }
        };
        let verdict = match verification {
            VerificationOutcome::Approved(verdict) => verdict,
            VerificationOutcome::Rejected(verdict) => {
                reset_worker_branch(&self.engine, &session.id, &worker_worktree, &original_head)
                    .await;
                let detail = truncate(&format!(
                    "auto-resolution rejected by Verifier: {}",
                    verdict.summary
                ));
                self.engine
                    .set_merge_queue_verification(
                        &entry.id,
                        Some(false),
                        Some(detail.clone()),
                        entry.environment_caveat.clone(),
                    )
                    .await?;
                self.engine
                    .update_merge_queue_entry(&entry.id, "conflict", Some(detail.clone()))
                    .await?;
                return Err(anyhow!(detail));
            }
            VerificationOutcome::Cancelled => {
                reset_worker_branch(&self.engine, &session.id, &worker_worktree, &original_head)
                    .await;
                let detail = "auto-resolution verification cancelled".to_string();
                self.engine
                    .set_merge_queue_verification(
                        &entry.id,
                        Some(false),
                        Some(detail.clone()),
                        entry.environment_caveat.clone(),
                    )
                    .await?;
                self.engine
                    .update_merge_queue_entry(&entry.id, "conflict", Some(detail.clone()))
                    .await?;
                return Err(anyhow!(detail));
            }
            VerificationOutcome::BudgetExceeded(stop) => {
                reset_worker_branch(&self.engine, &session.id, &worker_worktree, &original_head)
                    .await;
                let detail = format!("{} during verification", stop.summary());
                self.engine
                    .set_merge_queue_verification(
                        &entry.id,
                        Some(false),
                        Some(detail.clone()),
                        entry.environment_caveat.clone(),
                    )
                    .await?;
                self.engine
                    .update_merge_queue_entry(&entry.id, "conflict", Some(detail.clone()))
                    .await?;
                return Err(anyhow!(detail));
            }
            VerificationOutcome::Error(error) => {
                reset_worker_branch(&self.engine, &session.id, &worker_worktree, &original_head)
                    .await;
                let detail = truncate(&format!("auto-resolution verification failed: {error}"));
                self.engine
                    .set_merge_queue_verification(
                        &entry.id,
                        Some(false),
                        Some(detail.clone()),
                        entry.environment_caveat.clone(),
                    )
                    .await?;
                self.engine
                    .update_merge_queue_entry(&entry.id, "conflict", Some(detail.clone()))
                    .await?;
                return Err(anyhow!(detail));
            }
        };

        if entry.source == MERGE_SOURCE_REMOTE
            && let Some(reference) = entry.imported_ref.clone()
        {
            let project_root = PathBuf::from(&project.root);
            let commit_for_ref = commit.clone();
            if let Err(error) = tokio::task::spawn_blocking(move || {
                crate::remote_integration::update_import_ref(
                    &project_root,
                    &reference,
                    &commit_for_ref,
                )
            })
            .await?
            {
                reset_worker_branch(&self.engine, &session.id, &worker_worktree, &original_head)
                    .await;
                let detail = truncate(&format!("could not update imported ref: {error:#}"));
                self.engine
                    .set_merge_queue_verification(
                        &entry.id,
                        Some(false),
                        Some(detail.clone()),
                        entry.environment_caveat.clone(),
                    )
                    .await?;
                self.engine
                    .update_merge_queue_entry(&entry.id, "conflict", Some(detail.clone()))
                    .await?;
                return Err(anyhow!(detail));
            }
        }

        let Some(entry) = self
            .engine
            .retry_merge_queue_entry(
                &entry.id,
                &commit,
                &base_commit,
                Some(format!(
                    "auto-resolved rebase conflict; verifier: {}",
                    truncate(&verdict.summary)
                )),
            )
            .await?
        else {
            return Err(anyhow!("merge queue entry can no longer be resolved"));
        };
        let entry = match self
            .engine
            .set_merge_queue_verification(
                &entry.id,
                Some(true),
                Some(verdict.summary.clone()),
                entry.environment_caveat.clone(),
            )
            .await
        {
            Ok(Some(updated)) => updated,
            Ok(None) => {
                let detail = "merge queue entry disappeared after verification".to_string();
                self.engine
                    .update_merge_queue_entry(&entry.id, "failed", Some(detail.clone()))
                    .await?;
                return Err(anyhow!(detail));
            }
            Err(error) => {
                let detail = truncate(&format!("could not persist verifier approval: {error:#}"));
                self.engine
                    .update_merge_queue_entry(&entry.id, "failed", Some(detail.clone()))
                    .await?;
                return Err(error);
            }
        };
        if let Some(spec) = resolver_spec.as_ref()
            && let Err(error) = emit(
                &self.engine,
                &session.id,
                spec,
                "integrator.conflict_resolution_finished",
                serde_json::json!({
                    "entry_id": entry.id,
                    "commit": commit,
                    "verdict": truncate(&verdict.summary),
                }),
            )
            .await
        {
            tracing::warn!(%error, entry_id = %entry.id, "failed to emit conflict resolution finished event");
        }
        let integration_spec = resolver_spec
            .clone()
            .map(|spec| AgentSpec {
                auto_approve: true,
                ..spec
            })
            .unwrap_or_else(|| AgentSpec {
                auto_approve: true,
                ..manager_spec
            });
        let conflict_detail = if conflict_paths.is_empty() {
            format!("clean rebase; resolver: {}", outcome.trim())
        } else {
            format!(
                "{} path(s): {}; resolver: {}",
                conflict_paths.len(),
                conflict_paths.join(", "),
                outcome.trim()
            )
        };
        let integration = process_merge_entry(
            &self.engine,
            session,
            &integration_spec,
            &entry,
            config.integration_command.as_deref(),
        )
        .await;
        let integration_detail = match &integration {
            Ok(detail) => detail.clone(),
            Err(error) => format!("integration failed: {error:#}"),
        };
        record_integration_resolution_memory(
            &self.engine,
            &session.id,
            &entry.id,
            entry.task_id.as_deref(),
            &commit,
            &verdict.summary,
            &conflict_detail,
            &integration_detail,
        )
        .await;
        integration?;
        let merged = self
            .engine
            .get_merge_queue_entry(&entry.id)
            .await?
            .ok_or_else(|| anyhow!("merge queue entry disappeared after auto-resolution"))?;
        if merged.status == "merged"
            && let Some(warning) = self.prune_remote_refs_after_merge(project, &merged).await
        {
            emit(
                &self.engine,
                &session.id,
                &integration_spec,
                "remote.integration.cleanup_failed",
                json!({"entry_id": merged.id, "detail": warning}),
            )
            .await?;
        }
        Ok(merged)
    }
}

/// Abort an in-progress rebase during conflict resolution and record a typed
/// failure event instead of silently leaving rebase state behind.
async fn abort_worker_rebase(
    engine: &Engine,
    session_id: &str,
    worker_worktree: &Path,
    entry_id: &str,
) {
    let worktree_path = worker_worktree.to_path_buf();
    let result = tokio::task::spawn_blocking(move || worktree::abort_rebase(&worktree_path)).await;
    let failure = match result {
        Ok(Ok(_)) => None,
        Ok(Err(error)) => Some(error.to_string()),
        Err(error) => Some(error.to_string()),
    };
    if let Some(detail) = failure {
        tracing::error!(%detail, entry_id, "rebase --abort failed during conflict resolution");
        let _ = engine
            .append_event(
                session_id,
                "merge_queue.rollback_failed",
                json!({
                    "entry_id": entry_id,
                    "operation": "rebase_abort",
                    "detail": truncate(&detail),
                }),
            )
            .await;
    }
}

async fn reset_worker_branch(engine: &Engine, session_id: &str, worktree: &Path, head: &str) {
    let git_lock = engine.git_mutex();
    let worktree_path = worktree.to_path_buf();
    let head = head.to_string();
    let expected_head = head.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<()> {
        let _guard = git_lock.lock().map_err(|_| anyhow!("git mutex poisoned"))?;
        worktree::reset_hard(&worktree_path, &expected_head)?;
        let actual = worktree::head_commit(&worktree_path)?;
        if actual != expected_head {
            anyhow::bail!("reset left HEAD at {actual}, expected {expected_head}");
        }
        Ok(())
    })
    .await;
    let failure = match result {
        Ok(Ok(())) => None,
        Ok(Err(error)) => Some(format!("{error:#}")),
        Err(error) => Some(error.to_string()),
    };
    if let Some(detail) = failure {
        tracing::error!(%detail, head, "failed to restore worker branch after verification failure");
        let _ = engine
            .append_event(
                session_id,
                "merge_queue.recovery_required",
                json!({
                    "operation": "reset_worker_branch",
                    "expected_head": head,
                    "detail": truncate(&detail),
                }),
            )
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn fixture(
        status: &str,
        safe_mode: bool,
    ) -> (
        tempfile::TempDir,
        Engine,
        Session,
        MergeQueueEntry,
        AgentService,
    ) {
        let dir = tempfile::TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let engine = Engine::new(store.clone());
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "test@verlinpark.local"],
            vec!["config", "user.name", "VerlinPark Test"],
            vec!["add", "."],
            vec!["commit", "-q", "-m", "initial"],
        ] {
            assert!(
                std::process::Command::new("git")
                    .arg("-C")
                    .arg(&repo)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let project = engine
            .store()
            .add_project(repo.to_str().unwrap(), Some("resolve-guard"))
            .unwrap();
        let session = engine
            .create_session(project.id.clone(), "resolve guard".into(), None)
            .await
            .unwrap();
        let head = worktree::head_commit(Path::new(&project.root)).unwrap();
        let entry = engine
            .enqueue_merge(
                &session.id,
                "worker-1",
                "Worker",
                Some("T1".into()),
                "verlinpark/unused",
                &head,
                &head,
                None,
            )
            .await
            .unwrap();
        engine
            .update_merge_queue_entry(&entry.id, "conflict", Some("conflict".into()))
            .await
            .unwrap();
        let entry = engine
            .get_merge_queue_entry(&entry.id)
            .await
            .unwrap()
            .unwrap();
        engine
            .update_session_status(&session.id, status)
            .await
            .unwrap();
        if safe_mode {
            store
                .set_custos_project_safe_mode(
                    &project.id,
                    "test safe mode",
                    Some("intent"),
                    &vp_protocol::now_rfc3339(),
                )
                .unwrap();
        }
        let session = engine.store().get_session(&session.id).unwrap().unwrap();
        let service = AgentService::unconfigured(engine.clone());
        (dir, engine, session, entry, service)
    }

    #[tokio::test]
    async fn resolve_rejects_imported_session_without_status_write() {
        let (_dir, engine, session, entry, service) = fixture("imported", false).await;
        let error = service
            .resolve_merge_with_limit(&entry.id, None)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("imported sessions are read-only archives")
        );
        let after = engine.store().get_session(&session.id).unwrap().unwrap();
        assert_eq!(after.status, "imported");
        let row = engine
            .get_merge_queue_entry(&entry.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "conflict");
    }

    #[tokio::test]
    async fn resolve_rejects_landed_session_without_status_write() {
        let (_dir, engine, session, entry, service) = fixture("landed", false).await;
        let error = service
            .resolve_merge_with_limit(&entry.id, None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("already landed"));
        let after = engine.store().get_session(&session.id).unwrap().unwrap();
        assert_eq!(after.status, "landed");
        let row = engine
            .get_merge_queue_entry(&entry.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "conflict");
    }

    #[tokio::test]
    async fn resolve_rejects_custos_safe_mode_before_mutation() {
        let (_dir, engine, session, entry, service) = fixture("idle", true).await;
        let error = service
            .resolve_merge_with_limit(&entry.id, None)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("CUSTOS_SAFE_MODE"),
            "{error:#}"
        );
        let after = engine.store().get_session(&session.id).unwrap().unwrap();
        assert_eq!(after.status, "idle");
        let row = engine
            .get_merge_queue_entry(&entry.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "conflict");
    }
}
