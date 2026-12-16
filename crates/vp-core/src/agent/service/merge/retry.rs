use super::*;

/// A `queued` row older than this with no live integration lease is provably
/// stranded by an early error and may be retried explicitly.
const STALE_QUEUED_MERGE_SECS: u64 = 30;

impl AgentService {
    pub async fn retry_merge(&self, entry_id: &str) -> Result<MergeQueueEntry> {
        let entry = self
            .engine
            .get_merge_queue_entry(entry_id)
            .await?
            .ok_or_else(|| anyhow!("merge queue entry not found: {entry_id}"))?;
        let (session, _) =
            load_session_project(self.engine.store().clone(), &entry.session_id).await?;
        if session.status == "imported" {
            anyhow::bail!("imported sessions are read-only archives");
        }
        if session.status == "landed" {
            anyhow::bail!("session is already landed");
        }
        crate::ensure_session_quiescent(&session, "retry a merge")?;
        self.engine
            .ensure_custos_merge_allowed(&entry.session_id, &entry.branch, Some(&entry.id))
            .await?;
        self.begin_operation(&entry.session_id)?;
        let previous_status = match self
            .begin_persisted_operation_status(&entry.session_id, "retry a merge")
            .await
        {
            Ok(previous) => previous,
            Err(error) => {
                self.end_operation(&entry.session_id);
                return Err(error);
            }
        };
        let result = self.retry_merge_inner(entry_id).await;
        self.restore_operation_status(&entry.session_id, &previous_status)
            .await;
        self.end_operation(&entry.session_id);
        result
    }

    pub(in crate::agent) async fn retry_merge_inner(
        &self,
        entry_id: &str,
    ) -> Result<MergeQueueEntry> {
        let entry = self
            .engine
            .get_merge_queue_entry(entry_id)
            .await?
            .ok_or_else(|| anyhow!("merge queue entry not found: {entry_id}"))?;
        let queued_stale = entry.status == "queued";
        if !matches!(entry.status.as_str(), "conflict" | "failed" | "interrupted") && !queued_stale
        {
            return Err(anyhow!(
                "merge queue entry is {}, only conflict/failed/interrupted (or provably stale queued) can be retried",
                entry.status
            ));
        }
        if queued_stale {
            // Guard: never retry a queued row while another process holds an
            // active integration/operation lease for the session.
            let leases = self.engine.list_runtime_leases().await?;
            if let Some(lease) = leases.iter().find(|lease| {
                lease.session_id.as_deref() == Some(entry.session_id.as_str())
                    && matches!(lease.kind.as_str(), "integration" | "operation" | "merge")
            }) {
                return Err(anyhow!(
                    "queued merge entry {} still has an active {} lease ({})",
                    entry.id,
                    lease.kind,
                    lease.lease_key
                ));
            }
            let updated_at = time::OffsetDateTime::parse(
                &entry.updated_at,
                &time::format_description::well_known::Rfc3339,
            )
            .map_err(|_| anyhow!("merge queue entry has an unparsable updated_at"))?;
            let age = (time::OffsetDateTime::now_utc() - updated_at)
                .whole_seconds()
                .max(0) as u64;
            if age < STALE_QUEUED_MERGE_SECS {
                return Err(anyhow!(
                    "queued merge entry {} is only {age}s old; wait at least {STALE_QUEUED_MERGE_SECS}s with no active integration lease before retrying it",
                    entry.id
                ));
            }
        }
        let config = self
            .config
            .read()
            .ok()
            .and_then(|config| config.as_ref().cloned())
            .ok_or_else(|| anyhow!("agent provider is not configured"))?;
        self.engine
            .ensure_custos_merge_allowed(&entry.session_id, &entry.branch, Some(&entry.id))
            .await?;
        let (session, project) =
            load_session_project(self.engine.store().clone(), &entry.session_id).await?;
        let agents = self.engine.list_agents(&entry.session_id).await?;
        let agent = agents
            .iter()
            .find(|agent| agent.id == entry.agent_id)
            .ok_or_else(|| anyhow!("worker agent not found: {}", entry.agent_id))?;
        let agent_worktree = agent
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
        let original_worktree = agent_worktree.clone();
        let original_head =
            tokio::task::spawn_blocking(move || worktree::head_commit(&original_worktree))
                .await??;

        let rebase_worktree = agent_worktree.clone();
        let rebase_onto = session_branch.clone();
        let rebase = tokio::task::spawn_blocking(move || {
            worktree::rebase_onto(&rebase_worktree, &rebase_onto)
        })
        .await?;
        if let Err(error) = rebase {
            let detail = truncate(&format!("rebase failed: {error:#}"));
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

        let commit_worktree = agent_worktree.clone();
        let commit =
            tokio::task::spawn_blocking(move || worktree::head_commit(&commit_worktree)).await??;
        let base_worktree = session_worktree.clone();
        let base_commit =
            tokio::task::spawn_blocking(move || worktree::head_commit(&base_worktree)).await??;

        let profile = agent
            .profile
            .as_deref()
            .and_then(AgentProfile::parse)
            .unwrap_or(AgentProfile::Coding);
        let plan = self.engine.get_team_plan(&session.id).await.ok().flatten();
        let task = entry.task_id.as_deref().and_then(|task_id| {
            plan.as_ref()
                .and_then(|plan| plan.tasks.iter().find(|task| task.id == task_id))
        });
        let objective = task
            .map(|task| task.title.clone())
            .unwrap_or_else(|| format!("Retry integration for queue entry {}", entry.id));
        let acceptance = task.map(|task| task.acceptance.join("; "));
        let control = Arc::new(RunControl::new_operation());
        let budget = SessionBudget::new(
            session.token_budget,
            session.tokens_in + session.tokens_out,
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
        let manager_spec = AgentSpec {
            id: agent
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
            id: agent.id.clone(),
            role: AgentRole::Worker,
            name: agent.name.clone(),
            depth: 2,
            parent_name: Some("Integrator".to_string()),
            title: agent.title.clone(),
            task_id: entry.task_id.clone(),
            department: None,
            identity_id: None,
            identity_generation: None,
            profile,
            allow_delegation: false,
            task_kind: None,
            auto_approve: true,
            worktree: agent_worktree.clone(),
            branch: entry.branch.clone(),
            session_worktree: session_worktree.clone(),
            session_branch: session_branch.clone(),
            write_scope: Vec::new(),
            base_commit: base_commit.clone(),

            workspace_id: None,
            session_workspace_id: None,
            parent_workspace_id: None,
        };
        let verification = verify_worker(
            &self.engine,
            &config,
            &session,
            &project,
            &control,
            &budget,
            &manager_spec,
            &worker_spec,
            &commit,
            &objective,
            "Rebased onto the current session branch after a previous integration attempt.",
            acceptance.as_deref(),
            true,
            &verifier_provenance_for_entry(&entry),
        )
        .await;
        let verifier_summary = match verification {
            Ok(VerificationOutcome::Approved(verdict)) => verdict.summary,
            Ok(VerificationOutcome::Rejected(verdict)) => {
                let detail = truncate(&format!("retry rejected by Verifier: {}", verdict.summary));
                restore_failed_retry(
                    &self.engine,
                    &session.id,
                    &entry,
                    &agent_worktree,
                    &original_head,
                    &detail,
                )
                .await?;
                return Err(anyhow!(detail));
            }
            Ok(VerificationOutcome::Cancelled) => {
                let detail = "retry verification cancelled".to_string();
                restore_failed_retry(
                    &self.engine,
                    &session.id,
                    &entry,
                    &agent_worktree,
                    &original_head,
                    &detail,
                )
                .await?;
                return Err(anyhow!(detail));
            }
            Ok(VerificationOutcome::BudgetExceeded(stop)) => {
                let detail = truncate(&format!("retry verification stopped: {}", stop.summary()));
                restore_failed_retry(
                    &self.engine,
                    &session.id,
                    &entry,
                    &agent_worktree,
                    &original_head,
                    &detail,
                )
                .await?;
                return Err(anyhow!(detail));
            }
            Ok(VerificationOutcome::Error(error)) => {
                let detail = truncate(&format!("retry verification failed: {error}"));
                restore_failed_retry(
                    &self.engine,
                    &session.id,
                    &entry,
                    &agent_worktree,
                    &original_head,
                    &detail,
                )
                .await?;
                return Err(anyhow!(detail));
            }
            Err(error) => {
                let detail = truncate(&format!("retry verification could not run: {error:#}"));
                restore_failed_retry(
                    &self.engine,
                    &session.id,
                    &entry,
                    &agent_worktree,
                    &original_head,
                    &detail,
                )
                .await?;
                return Err(error);
            }
        };
        // Only after approval may the imported ref move to the rebased commit.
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
                let detail = truncate(&format!("could not update imported ref: {error:#}"));
                restore_failed_retry(
                    &self.engine,
                    &session.id,
                    &entry,
                    &agent_worktree,
                    &original_head,
                    &detail,
                )
                .await?;
                return Err(anyhow!(detail));
            }
        }
        let retry_detail = Some(format!(
            "rebased onto the current session branch; verified: {verifier_summary}"
        ));
        let retried = if queued_stale {
            self.engine
                .retry_stale_queued_merge_entry(
                    &entry.id,
                    &commit,
                    &base_commit,
                    retry_detail,
                    STALE_QUEUED_MERGE_SECS,
                )
                .await?
        } else {
            self.engine
                .retry_merge_queue_entry(&entry.id, &commit, &base_commit, retry_detail)
                .await?
        };
        let Some(entry) = retried else {
            restore_failed_retry(
                &self.engine,
                &session.id,
                &entry,
                &agent_worktree,
                &original_head,
                "merge queue entry can no longer be retried",
            )
            .await?;
            return Err(anyhow!("merge queue entry can no longer be retried"));
        };
        let entry = match self
            .engine
            .set_merge_queue_verification(
                &entry.id,
                Some(true),
                Some(verifier_summary.clone()),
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

        let spec = AgentSpec {
            id: agent.id.clone(),
            role: AgentRole::Worker,
            name: agent.name.clone(),
            depth: 2,
            parent_name: None,
            title: agent.title.clone(),
            task_id: entry.task_id.clone(),
            department: None,
            identity_id: None,
            identity_generation: None,
            profile,
            allow_delegation: true,
            task_kind: None,
            auto_approve: false,
            worktree: agent_worktree,
            branch: entry.branch.clone(),
            session_worktree,
            session_branch,
            write_scope: Vec::new(),
            base_commit: entry.base_commit.clone(),

            workspace_id: None,
            session_workspace_id: None,
            parent_workspace_id: None,
        };
        process_merge_entry(
            &self.engine,
            &session,
            &spec,
            &entry,
            config.integration_command.as_deref(),
        )
        .await?;
        let merged = self
            .engine
            .get_merge_queue_entry(&entry.id)
            .await?
            .ok_or_else(|| anyhow!("merge queue entry disappeared after retry"))?;
        if merged.status == "merged"
            && let Some(warning) = self.prune_remote_refs_after_merge(&project, &merged).await
        {
            emit(
                &self.engine,
                &session.id,
                &spec,
                "remote.integration.cleanup_failed",
                json!({"entry_id": merged.id, "detail": warning}),
            )
            .await?;
        }
        Ok(merged)
    }
}

/// Restore the pre-retry worker branch and clear stale Verifier approval when
/// a retried rebase is rejected or cannot be verified. The durable queue row
/// keeps its prior commit identity instead of pointing at an unverified rebase.
async fn restore_failed_retry(
    engine: &Engine,
    session_id: &str,
    entry: &MergeQueueEntry,
    worker_worktree: &Path,
    original_head: &str,
    detail: &str,
) -> Result<()> {
    let git_lock = engine.git_mutex();
    let worktree_path = worker_worktree.to_path_buf();
    let head = original_head.to_string();
    let reset = tokio::task::spawn_blocking(move || -> Result<()> {
        let _guard = git_lock.lock().map_err(|_| anyhow!("git mutex poisoned"))?;
        worktree::reset_hard(&worktree_path, &head)?;
        let actual = worktree::head_commit(&worktree_path)?;
        if actual != head {
            anyhow::bail!("reset left HEAD at {actual}, expected {head}");
        }
        Ok(())
    })
    .await;
    if let Err(error) = reset {
        tracing::error!(%error, entry_id = %entry.id, "failed to restore worker branch after failed retry");
        let _ = engine
            .append_event(
                session_id,
                "merge_queue.recovery_required",
                json!({
                    "entry_id": entry.id,
                    "operation": "retry_reset_worker_branch",
                    "expected_head": original_head,
                    "detail": truncate(&format!("{error:#}")),
                }),
            )
            .await;
    }
    engine
        .set_merge_queue_verification(
            &entry.id,
            Some(false),
            Some(detail.to_string()),
            entry.environment_caveat.clone(),
        )
        .await?;
    engine
        .update_merge_queue_entry(&entry.id, "failed", Some(detail.to_string()))
        .await?;
    Ok(())
}
