use super::*;

/// A `queued` row older than this with no live integration lease is provably
/// stranded by an early error and may be retried explicitly.
const STALE_QUEUED_MERGE_SECS: u64 = 30;

impl AgentService {
    /// Bounded periodic drain/reconciliation for stale `queued`/`interrupted`
    /// merge queue rows. A row is handled only when it is older than
    /// `stale_after_secs` and no unexpired runtime lease, active session status,
    /// or in-memory operation owns the session. When reprocessing cannot be
    /// acquired/started (for example no provider is configured or CUSTOS blocks
    /// the merge), the row is settled as `failed` with a bounded detail and an
    /// `integrator.finished` event so it stays retryable instead of stranded.
    /// Active lease owners are never duplicated or touched.
    pub async fn reconcile_stale_merge_queue(
        &self,
        stale_after_secs: u64,
        limit: usize,
    ) -> Result<usize> {
        let store = self.engine.store().clone();
        let fetch_store = store.clone();
        let entries =
            tokio::task::spawn_blocking(move || fetch_store.list_all_merge_queue_entries(limit))
                .await??;
        if entries.is_empty() {
            return Ok(0);
        }
        let now = time::OffsetDateTime::now_utc();
        let leases = self.engine.list_runtime_leases().await?;
        let mut handled = 0usize;
        for entry in entries {
            if !matches!(entry.status.as_str(), "queued" | "interrupted") {
                continue;
            }
            let updated_at = match time::OffsetDateTime::parse(
                &entry.updated_at,
                &time::format_description::well_known::Rfc3339,
            ) {
                Ok(value) => value,
                Err(_) => continue,
            };
            let age = (now - updated_at).whole_seconds().max(0) as u64;
            if age < stale_after_secs {
                continue;
            }
            if leases
                .iter()
                .any(|lease| lease_blocks_drain(lease, &entry.session_id, now))
            {
                continue;
            }
            let session = {
                let store = store.clone();
                let session_id = entry.session_id.clone();
                tokio::task::spawn_blocking(move || store.get_session(&session_id)).await??
            };
            let Some(session) = session else {
                continue;
            };
            if matches!(
                session.status.as_str(),
                "imported" | "landed" | "queued" | "running" | "paused" | "waiting_input"
            ) {
                continue;
            }
            if self
                .runs
                .lock()
                .map(|runs| runs.contains_key(&session.id))
                .unwrap_or(true)
            {
                continue;
            }
            match self.retry_merge(&entry.id).await {
                Ok(_) => {
                    handled += 1;
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    if drain_error_is_concurrent_or_policy_signal(&message) {
                        continue;
                    }
                    let current = {
                        let store = store.clone();
                        let entry_id = entry.id.clone();
                        tokio::task::spawn_blocking(move || store.get_merge_queue_entry(&entry_id))
                            .await??
                    };
                    let Some(current) = current else {
                        continue;
                    };
                    if !matches!(current.status.as_str(), "queued" | "interrupted") {
                        continue;
                    }
                    let detail = truncate(&format!(
                        "stale merge queue drain could not process entry {}: {message}; explicit retry required",
                        entry.id
                    ));
                    let reason = if message.contains(vp_protocol::custos::CUSTOS_SAFE_MODE)
                        || message.contains(vp_protocol::custos::CUSTOS_MERGE_QUARANTINED)
                    {
                        "custos_blocked"
                    } else {
                        "drain_failed"
                    };
                    match self
                        .engine
                        .update_merge_queue_entry(&entry.id, "failed", Some(detail.clone()))
                        .await
                    {
                        Ok(Some(_)) => {
                            handled += 1;
                            if let Err(emit_error) = self
                                .engine
                                .append_event(
                                    &entry.session_id,
                                    "integrator.finished",
                                    json!({
                                        "entry_id": entry.id,
                                        "status": "failed",
                                        "detail": detail,
                                        "reason": reason,
                                        "attempt": current.attempt,
                                    }),
                                )
                                .await
                            {
                                tracing::warn!(
                                    %emit_error,
                                    entry_id = %entry.id,
                                    "failed to emit merge queue drain settlement event"
                                );
                            }
                        }
                        Ok(None) => {}
                        Err(status_error) => {
                            tracing::warn!(
                                %status_error,
                                entry_id = %entry.id,
                                "failed to settle stale merge queue row after drain failure"
                            );
                        }
                    }
                }
            }
        }
        Ok(handled)
    }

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
        let claim_store = self.engine.store().clone();
        let claim_entry = entry.id.clone();
        let claim_attempt = entry.attempt;
        let claim_owner = format!("merge-retry:{}", Uuid::now_v7());
        let claim_owner_for_store = claim_owner.clone();
        let claim = tokio::task::spawn_blocking(move || {
            claim_store.claim_merge_drain(
                &claim_entry,
                claim_attempt,
                &claim_owner_for_store,
                std::time::Duration::from_secs(30 * 60),
            )
        })
        .await??;
        let Some(claim_token) = claim else {
            anyhow::bail!("merge queue entry is already claimed by another retry/drainer");
        };
        crate::ensure_session_quiescent(&session, "retry a merge")?;
        self.engine
            .ensure_custos_merge_allowed(&entry.session_id, &entry.branch, Some(&entry.id))
            .await?;
        if let Err(error) = self.begin_operation(&entry.session_id) {
            let store = self.engine.store().clone();
            let id = entry.id.clone();
            let owner = claim_owner.clone();
            let _ = tokio::task::spawn_blocking(move || {
                store.release_merge_drain(&id, &owner, &claim_token)
            })
            .await;
            return Err(error);
        }
        let previous_status = match self
            .begin_persisted_operation_status(&entry.session_id, "retry a merge")
            .await
        {
            Ok(previous) => previous,
            Err(error) => {
                self.end_operation(&entry.session_id);
                let store = self.engine.store().clone();
                let id = entry.id.clone();
                let owner = claim_owner.clone();
                let token = claim_token.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    store.release_merge_drain(&id, &owner, &token)
                })
                .await;
                return Err(error);
            }
        };
        let result = self.retry_merge_inner(entry_id).await;
        self.restore_operation_status(&entry.session_id, &previous_status)
            .await;
        self.end_operation(&entry.session_id);
        let store = self.engine.store().clone();
        let id = entry.id.clone();
        let owner = claim_owner;
        let token = claim_token;
        let _ = tokio::task::spawn_blocking(move || store.release_merge_drain(&id, &owner, &token))
            .await;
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

fn lease_blocks_drain(
    lease: &vp_store::store::RuntimeLease,
    session_id: &str,
    now: time::OffsetDateTime,
) -> bool {
    if lease.session_id.as_deref() != Some(session_id) {
        return false;
    }
    match time::OffsetDateTime::parse(
        &lease.expires_at,
        &time::format_description::well_known::Rfc3339,
    ) {
        Ok(expires) => expires > now,
        // Unparsable expiry is treated as active (fail closed: never duplicate).
        Err(_) => true,
    }
}

fn drain_error_is_concurrent_or_policy_signal(message: &str) -> bool {
    message.contains("session is already running")
        || message.contains("still has an active")
        || message.contains("must not be queued")
        || message.contains("already landed")
        || message.contains("read-only archives")
        || message.contains("wait at least")
        || message.contains("session is running; stop or wait")
        || message.contains("can no longer be retried")
        || message.contains("cannot be retried")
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

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::collections::VecDeque;
    use std::time::Duration;
    use tempfile::TempDir;
    use vp_providers::{EventStream, ProviderError};

    fn init_repo(path: &Path) {
        std::fs::write(path.join("README.md"), "hello\n").unwrap();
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
                    .arg(path)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }

    async fn fixture() -> (TempDir, TempDir, Engine, Project, Session, AgentService) {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let store = Store::open(data.path()).unwrap();
        let engine = Engine::new(store);
        let project = engine
            .store()
            .add_project(repo.path().to_str().unwrap(), Some("drain"))
            .unwrap();
        let session = engine
            .create_session(project.id.clone(), "drain".into(), None)
            .await
            .unwrap();
        let service = AgentService::unconfigured(engine.clone());
        (data, repo, engine, project, session, service)
    }

    fn backdate_merge_entry(data_dir: &Path, entry_id: &str) {
        let conn = rusqlite::Connection::open(data_dir.join("verlinpark.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute(
            "UPDATE merge_queue SET updated_at = '2020-01-01T00:00:00Z' WHERE id = ?1",
            rusqlite::params![entry_id],
        )
        .unwrap();
    }

    async fn enqueue_queued(engine: &Engine, session: &Session) -> MergeQueueEntry {
        let head = worktree::head_commit(Path::new(session.worktree.as_deref().unwrap())).unwrap();
        engine
            .enqueue_merge(
                &session.id,
                "worker-1",
                "Worker",
                Some("T1".into()),
                "verlinpark/session--worker",
                &head,
                &head,
                Some("queued".into()),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn drain_settles_a_stale_queued_entry_failed_when_processing_cannot_start() {
        let (data, _repo, engine, _project, session, service) = fixture().await;
        let entry = enqueue_queued(&engine, &session).await;
        backdate_merge_entry(data.path(), &entry.id);
        let handled = service.reconcile_stale_merge_queue(30, 100).await.unwrap();
        assert_eq!(handled, 1);
        let row = engine
            .get_merge_queue_entry(&entry.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "failed");
        assert!(
            row.detail
                .as_deref()
                .is_some_and(|detail| detail.contains("stale merge queue drain")),
            "{:?}",
            row.detail
        );
        let events = engine
            .list_events(session.id.clone(), 0, 100)
            .await
            .unwrap();
        assert!(events.iter().any(|event| {
            event.kind == "integrator.finished"
                && event.payload["status"] == "failed"
                && event.payload["reason"] == "drain_failed"
                && event.payload["entry_id"] == entry.id
        }));
    }

    #[tokio::test]
    async fn drain_never_touches_a_stale_queued_entry_with_an_active_lease() {
        let (data, _repo, engine, _project, session, service) = fixture().await;
        let entry = enqueue_queued(&engine, &session).await;
        backdate_merge_entry(data.path(), &entry.id);
        let lease = engine
            .acquire_runtime_lease("integration", &session.id, Duration::from_secs(60))
            .await
            .unwrap();
        let handled = service.reconcile_stale_merge_queue(30, 100).await.unwrap();
        assert_eq!(handled, 0);
        let row = engine
            .get_merge_queue_entry(&entry.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "queued", "active owner's row must be untouched");
        let events = engine
            .list_events(session.id.clone(), 0, 100)
            .await
            .unwrap();
        assert!(
            !events
                .iter()
                .any(|event| event.kind == "integrator.finished"),
            "the drain must not settle a row owned by an active lease"
        );
        lease.release().await;
    }

    #[tokio::test]
    async fn drain_settles_stale_interrupted_rows_and_respects_age_threshold() {
        let (data, _repo, engine, _project, session, service) = fixture().await;
        let queued = enqueue_queued(&engine, &session).await;
        // Fresh row stays untouched.
        let handled = service
            .reconcile_stale_merge_queue(3_600, 100)
            .await
            .unwrap();
        assert_eq!(handled, 0);
        assert_eq!(
            engine
                .get_merge_queue_entry(&queued.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "queued"
        );
        engine
            .update_merge_queue_entry(&queued.id, "interrupted", Some("crash".into()))
            .await
            .unwrap();
        backdate_merge_entry(data.path(), &queued.id);
        let handled = service.reconcile_stale_merge_queue(30, 100).await.unwrap();
        assert_eq!(handled, 1);
        assert_eq!(
            engine
                .get_merge_queue_entry(&queued.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "failed"
        );
    }

    #[tokio::test]
    async fn concurrent_stale_drainers_claim_one_entry_and_do_not_duplicate_retry_prep() {
        let (data, _repo, engine, _project, session, service_a) = fixture().await;
        let entry = enqueue_queued(&engine, &session).await;
        backdate_merge_entry(data.path(), &entry.id);
        let service_b = service_a.clone();
        let (left, right) = tokio::join!(
            service_a.reconcile_stale_merge_queue(30, 100),
            service_b.reconcile_stale_merge_queue(30, 100),
        );
        let total = left.unwrap() + right.unwrap();
        assert_eq!(total, 1, "only one drainer may own/retry a stale row");
        let events = engine
            .list_events(session.id.clone(), 0, 200)
            .await
            .unwrap();
        let attempts = engine
            .get_merge_queue_entry(&entry.id)
            .await
            .unwrap()
            .unwrap()
            .attempt;
        assert!(attempts <= 2, "duplicate retry preparation: {events:#?}");
        let settlements = events
            .iter()
            .filter(|event| {
                event.kind == "integrator.finished" && event.payload["entry_id"] == entry.id
            })
            .count();
        assert!(settlements <= 1, "duplicate drain settlement: {events:#?}");
    }

    #[tokio::test]
    async fn expired_merge_drain_claim_is_replaced_by_a_new_owner() {
        let (data, _repo, engine, _project, session, _service) = fixture().await;
        let entry = enqueue_queued(&engine, &session).await;
        let first = engine
            .store()
            .claim_merge_drain(&entry.id, entry.attempt, "first", Duration::from_secs(3600))
            .unwrap()
            .unwrap();
        assert!(
            engine
                .store()
                .claim_merge_drain(
                    &entry.id,
                    entry.attempt,
                    "second",
                    Duration::from_secs(3600),
                )
                .unwrap()
                .is_none()
        );
        let conn = rusqlite::Connection::open(data.path().join("verlinpark.db")).unwrap();
        conn.execute(
            "UPDATE merge_drain_claims SET expires_at = '2000-01-01T00:00:00Z' WHERE entry_id = ?1",
            [&entry.id],
        )
        .unwrap();
        let replacement = engine
            .store()
            .claim_merge_drain(
                &entry.id,
                entry.attempt,
                "second",
                Duration::from_secs(3600),
            )
            .unwrap()
            .expect("expired claim should be replaceable");
        assert_ne!(first, replacement);
        assert!(
            !engine
                .store()
                .release_merge_drain(&entry.id, "first", &first)
                .unwrap()
        );
        assert!(
            engine
                .store()
                .release_merge_drain(&entry.id, "second", &replacement)
                .unwrap()
        );
    }

    #[tokio::test]
    async fn concurrent_store_drain_claim_has_one_winner() {
        let (_data, _repo, engine, _project, session, _service) = fixture().await;
        let entry = enqueue_queued(&engine, &session).await;
        let store_a = engine.store().clone();
        let store_b = engine.store().clone();
        let id_a = entry.id.clone();
        let id_b = entry.id.clone();
        let attempt = entry.attempt;
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let barrier_a = barrier.clone();
        let barrier_b = barrier.clone();
        let left = tokio::task::spawn_blocking(move || {
            barrier_a.wait();
            store_a.claim_merge_drain(&id_a, attempt, "drainer-a", Duration::from_secs(300))
        });
        let right = tokio::task::spawn_blocking(move || {
            barrier_b.wait();
            store_b.claim_merge_drain(&id_b, attempt, "drainer-b", Duration::from_secs(300))
        });
        let claims = [left.await.unwrap().unwrap(), right.await.unwrap().unwrap()];
        assert_eq!(claims.iter().filter(|claim| claim.is_some()).count(), 1);
    }

    #[tokio::test]
    async fn drain_settles_custos_blocked_entries_as_failed_with_reason() {
        let (data, _repo, engine, project, session, service) = fixture().await;
        let entry = enqueue_queued(&engine, &session).await;
        backdate_merge_entry(data.path(), &entry.id);
        engine
            .store()
            .set_custos_project_safe_mode(
                &project.id,
                "drain test",
                Some("intent"),
                &vp_protocol::now_rfc3339(),
            )
            .unwrap();
        let handled = service.reconcile_stale_merge_queue(30, 100).await.unwrap();
        assert_eq!(handled, 1);
        let row = engine
            .get_merge_queue_entry(&entry.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "failed");
        let events = engine
            .list_events(session.id.clone(), 0, 100)
            .await
            .unwrap();
        assert!(events.iter().any(|event| {
            event.kind == "integrator.finished"
                && event.payload["reason"] == "custos_blocked"
                && event.payload["entry_id"] == entry.id
        }));
    }

    struct DrainProvider {
        responses: Mutex<VecDeque<Vec<StreamEvent>>>,
    }

    #[async_trait]
    impl Provider for DrainProvider {
        fn id(&self) -> &str {
            "drain"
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

    fn drain_config(provider: Arc<dyn Provider>, scope_locks: Arc<ScopeLocks>) -> AgentConfig {
        AgentConfig {
            provider,
            provider_name: "drain".into(),
            model: "test".into(),
            role_models: RoleModels::default(),
            base_url: None,
            max_turns: Some(4),
            max_tokens: Some(1024),
            max_managers: 5,
            max_workers: 10,
            max_labour: 20,
            auto_expand_workers: false,
            integration_command: None,
            tools: ToolRegistry::default_tools(),
            max_active_sessions: 4,
            scope_locks,
            capacity: Arc::new(CapacityController::new(
                global_worker_cap(),
                global_labour_cap(),
            )),
            provider_idle_timeout_secs: 300,
            question_timeout_secs: 1800,
            approval_mode: ApprovalMode::default(),
            delegate_approvals: false,
            approval_timeout_secs: 600,
            compact_after_tokens: 0,
            compact_keep_messages: 8,
            compact_keep_tokens: 1_000_000,
            compact_prepare_ratio: 0.6,
            context_window: 0,
        }
    }

    #[tokio::test]
    async fn drain_reprocesses_a_stale_queued_entry_with_verification_and_merge() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let store = Store::open(data.path()).unwrap();
        let engine = Engine::new(store);
        let project = engine
            .store()
            .add_project(repo.path().to_str().unwrap(), Some("drain-merge"))
            .unwrap();
        let session = engine
            .create_session(project.id.clone(), "drain merge".into(), None)
            .await
            .unwrap();
        let worker = engine
            .create_agent(&session.id, "worker", "Worker drain", None, None, "test")
            .await
            .unwrap();
        let branch = session.branch.clone().unwrap();
        let session_worktree = PathBuf::from(session.worktree.clone().unwrap());
        let task = engine
            .create_task_worktree(&project.root, &project.id, &session.id, "T1", &branch)
            .await
            .unwrap();
        engine
            .set_agent_worktree(&worker.id, &task.path.to_string_lossy(), &task.branch)
            .await
            .unwrap();
        std::fs::write(task.path.join("README.md"), "worker\n").unwrap();
        let commit = worktree::commit_all(&task.path, "worker change")
            .unwrap()
            .unwrap();
        let entry = engine
            .enqueue_merge(
                &session.id,
                &worker.id,
                &worker.name,
                Some("T1".into()),
                &task.branch,
                &commit,
                &task.base_commit,
                Some("queued for drain".into()),
            )
            .await
            .unwrap();
        backdate_merge_entry(data.path(), &entry.id);
        let provider: Arc<dyn Provider> = Arc::new(DrainProvider {
            responses: Mutex::new(VecDeque::from(vec![vec![
                StreamEvent::ToolCall(ToolCall {
                    id: "drain_verdict".into(),
                    name: "submit_verdict".into(),
                    arguments: serde_json::json!({
                        "approved": true,
                        "summary": "drained commit matches the task"
                    })
                    .to_string(),
                }),
                StreamEvent::Done,
            ]])),
        });
        let config = drain_config(
            provider,
            Arc::new(ScopeLocks::with_store(engine.store().clone())),
        );
        let service = AgentService::configured(engine.clone(), config);
        let handled = service.reconcile_stale_merge_queue(30, 100).await.unwrap();
        assert_eq!(handled, 1);
        let row = engine
            .get_merge_queue_entry(&entry.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "merged", "{row:?}");
        assert_eq!(row.verifier_approved, Some(true));
        assert_eq!(row.attempt, 2);
        assert_eq!(
            std::fs::read_to_string(session_worktree.join("README.md")).unwrap(),
            "worker\n"
        );
        let after = engine.store().get_session(&session.id).unwrap().unwrap();
        assert_ne!(after.status, "running");
    }

    #[tokio::test]
    async fn cached_integration_failure_is_invalidated_and_command_reruns() {
        let data = TempDir::new().unwrap();
        let worktree_dir = TempDir::new().unwrap();
        let toggle_dir = TempDir::new().unwrap();
        std::fs::write(worktree_dir.path().join(".gitignore"), "runs.log\n").unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(worktree_dir.path().to_str().unwrap(), None)
            .unwrap();
        let session = store
            .create_session(&project.id, "integration cache failure")
            .unwrap();
        let engine = Engine::new(store);
        engine
            .set_test_cache_policy(
                &project.id,
                vp_protocol::test_cache::TestCachePolicy {
                    enabled: true,
                    include_integration: true,
                    ..vp_protocol::test_cache::TestCachePolicy::default()
                },
            )
            .await
            .unwrap();
        let toggle = toggle_dir.path().join("toggle");
        let command = format!(
            "if [ -f '{}' ]; then echo ok; else echo transient failure; exit 1; fi",
            toggle.display()
        );
        let first = crate::agent::merge::run_integration_command(
            &engine,
            &project,
            &session,
            worktree_dir.path().to_path_buf(),
            command.clone(),
        )
        .await;
        assert!(first.is_err(), "first run must fail");
        let access =
            crate::test_cache::TestCacheAccess::new(store_ref(&engine), project.id.clone());
        let failed = access
            .list(
                None,
                None,
                Some("failed"),
                true,
                10,
                &vp_protocol::now_rfc3339(),
            )
            .unwrap();
        assert_eq!(failed.len(), 1, "failed integration result is cached");
        std::fs::write(&toggle, "go\n").unwrap();
        let second = crate::agent::merge::run_integration_command(
            &engine,
            &project,
            &session,
            worktree_dir.path().to_path_buf(),
            command,
        )
        .await
        .unwrap();
        assert!(second.contains("ok"), "{second}");
        let events = engine
            .list_events(session.id.clone(), 0, 100)
            .await
            .unwrap();
        assert!(events.iter().any(|event| {
            event.kind == "integration_cache.failure_invalidated"
                && event.payload["entry_id"] == failed[0].id
        }));
        let passed = access
            .list(
                None,
                None,
                Some("passed"),
                true,
                10,
                &vp_protocol::now_rfc3339(),
            )
            .unwrap();
        assert_eq!(passed.len(), 1, "fresh pass replaces the failed entry");
    }

    fn store_ref(engine: &Engine) -> vp_store::Store {
        engine.store().clone()
    }

    #[test]
    fn structured_conflict_detection_does_not_match_prose() {
        let prose = anyhow::anyhow!("hook complained about conflict in a filename");
        assert!(!crate::agent::merge::error_is_merge_conflict(&prose));
        let conflict = anyhow::Error::new(worktree::GitMergeConflict {
            paths: vec!["README.md".into()],
        })
        .context("integrating verified commit");
        assert!(crate::agent::merge::error_is_merge_conflict(&conflict));
    }

    #[tokio::test]
    async fn worker_commit_and_merge_effect_helpers_card_failures_and_record_done() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let store = Store::open(data.path()).unwrap();
        let engine = Engine::new(store);
        let project = engine
            .store()
            .add_project(repo.path().to_str().unwrap(), Some("effects"))
            .unwrap();
        let session = engine
            .create_session(project.id.clone(), "effects".into(), None)
            .await
            .unwrap();
        let session_worktree = PathBuf::from(session.worktree.clone().unwrap());
        let head = worktree::head_commit(&session_worktree).unwrap();
        let spec = AgentSpec {
            id: "worker-effects".into(),
            role: AgentRole::Worker,
            name: "Worker effects".into(),
            depth: 2,
            parent_name: None,
            title: None,
            task_id: Some("T1".into()),
            department: None,
            identity_id: None,
            identity_generation: None,
            profile: AgentProfile::Coding,
            allow_delegation: false,
            task_kind: None,
            auto_approve: false,
            worktree: session_worktree.clone(),
            branch: session.branch.clone().unwrap_or_default(),
            session_worktree: session_worktree.clone(),
            session_branch: session.branch.clone().unwrap_or_default(),
            write_scope: vec!["README.md".into()],
            base_commit: head.clone(),
            workspace_id: None,
            session_workspace_id: None,
            parent_workspace_id: None,
        };
        crate::agent::merge::try_record_worker_commit_effect(&engine, &session, &spec, &head)
            .await
            .unwrap();
        let effects = engine
            .session_effects(&session.id, None, true, 50)
            .await
            .unwrap();
        assert!(effects.receipts.iter().any(|receipt| {
            receipt.tool == "worker.commit"
                && receipt.state == EffectState::Done
                && receipt.external_id.as_deref() == Some(head.as_str())
        }));
        let entry = engine
            .enqueue_merge(
                &session.id,
                &spec.id,
                &spec.name,
                spec.task_id.clone(),
                &spec.branch,
                &head,
                &head,
                Some("effects".into()),
            )
            .await
            .unwrap();
        let error = crate::agent::merge::record_integration_merge_effect(
            &engine,
            &session,
            &spec,
            &entry,
            &"f".repeat(40),
        )
        .await
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("session HEAD moved from merge commit"),
            "{error:#}"
        );
    }
}
