use super::*;

impl Engine {
    #[allow(clippy::too_many_arguments)]
    pub async fn get_worktree_policy(&self, project_id: &str) -> Result<WorktreeRetentionPolicy> {
        let store = self.store.clone();
        let id = project_id.to_string();
        tokio::task::spawn_blocking(move || {
            store
                .get_project(&id)?
                .ok_or_else(|| anyhow::anyhow!("project not found: {id}"))?;
            store.get_worktree_policy(&id)
        })
        .await?
    }

    pub async fn set_worktree_policy(
        &self,
        project_id: &str,
        policy: &WorktreeRetentionPolicy,
    ) -> Result<WorktreePolicyResult> {
        if policy.older_than_secs > 365 * 24 * 60 * 60 {
            anyhow::bail!("worktree retention must be at most 365 days");
        }
        let store = self.store.clone();
        let id = project_id.to_string();
        let policy = policy.clone();
        let saved = tokio::task::spawn_blocking(move || {
            store
                .get_project(&id)?
                .ok_or_else(|| anyhow::anyhow!("project not found: {id}"))?;
            store.set_worktree_policy(&id, &policy)?;
            store.get_worktree_policy(&id)
        })
        .await??;
        Ok(WorktreePolicyResult {
            project_id: project_id.to_string(),
            policy: saved,
        })
    }

    /// Run the opt-in retention policy for every project with it enabled.
    /// Returns the number of worktrees removed.
    pub async fn sweep_worktree_retention(&self) -> Result<usize> {
        let store = self.store.clone();
        let policies =
            tokio::task::spawn_blocking(move || store.list_enabled_worktree_policies()).await??;
        let mut removed = 0;
        for (project_id, policy) in policies {
            match self
                .cleanup_worktrees(
                    &project_id,
                    policy.older_than_secs,
                    false,
                    false,
                    policy.delete_branches,
                    policy.keep_failed,
                )
                .await
            {
                Ok(result) => removed += result.removed,
                Err(error) => {
                    tracing::warn!(
                        project_id = %project_id,
                        error = %error,
                        "automatic worktree retention failed"
                    );
                }
            }
        }
        Ok(removed)
    }

    pub async fn cleanup_worktrees(
        &self,
        project_id: &str,
        older_than_secs: u64,
        dry_run: bool,
        force: bool,
        delete_branches: bool,
        keep_failed: bool,
    ) -> Result<WorktreeCleanupResult> {
        let store = self.store.clone();
        let project_store = store.clone();
        let project_id_owned = project_id.to_string();
        let project =
            tokio::task::spawn_blocking(move || project_store.get_project(&project_id_owned))
                .await??
                .ok_or_else(|| anyhow::anyhow!("project not found: {project_id}"))?;
        let project_root = PathBuf::from(&project.root);
        let list_store = store.clone();
        let list_project_id = project_id.to_string();
        let sessions =
            tokio::task::spawn_blocking(move || list_store.list_sessions(Some(&list_project_id)))
                .await??;
        let now = time::OffsetDateTime::now_utc();
        let sandbox_root = store.data_dir().join("sandbox");
        let mut entries = Vec::new();
        let mut removed = 0usize;
        let mut skipped = 0usize;
        let mut scanned = 0usize;
        for session in sessions {
            let terminal = matches!(
                session.status.as_str(),
                "idle" | "failed" | "cancelled" | "landed"
            );
            if !terminal {
                continue;
            }
            // Retention age is based on last activity, not creation time: a
            // long-lived session that was used recently must not be swept the
            // moment it becomes idle. Latest event timestamp (when present) and
            // worktree modification time are conservatively newer activity.
            let activity_store = self.store.clone();
            let session_id_for_activity = session.id.clone();
            let latest_event_at = tokio::task::spawn_blocking(move || -> Result<Option<String>> {
                Ok(activity_store
                    .recent_events(&session_id_for_activity, 1)?
                    .last()
                    .map(|event| event.created_at.clone()))
            })
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();
            let mut last_activity = time::OffsetDateTime::parse(
                &session.created_at,
                &time::format_description::well_known::Rfc3339,
            )
            .unwrap_or(now);
            {
                let candidate = latest_event_at.as_deref();
                if let Some(candidate) = candidate
                    && let Ok(parsed) = time::OffsetDateTime::parse(
                        candidate,
                        &time::format_description::well_known::Rfc3339,
                    )
                    && parsed > last_activity
                {
                    last_activity = parsed;
                }
            }
            if let Some(path) = session.worktree.clone() {
                let probe = PathBuf::from(path);
                if let Ok(Ok(modified)) = tokio::task::spawn_blocking(move || {
                    std::fs::metadata(&probe).and_then(|meta| meta.modified())
                })
                .await
                    && let Ok(offset) = time::OffsetDateTime::from_unix_timestamp_nanos(
                        modified
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_nanos() as i128,
                    )
                    && offset > last_activity
                {
                    last_activity = offset;
                }
            }
            let session_age = (now - last_activity).whole_seconds().max(0) as u64;
            let retains = !(keep_failed
                && matches!(session.status.as_str(), "failed" | "cancelled"))
                && session_age >= older_than_secs;
            if retains {
                let (task_scanned, task_removed, task_skipped, mut task_entries) = self
                    .sweep_task_worktrees(
                        &project_root,
                        &session,
                        older_than_secs,
                        dry_run,
                        force,
                        delete_branches,
                        now,
                    )
                    .await?;
                scanned += task_scanned;
                removed += task_removed;
                skipped += task_skipped;
                entries.append(&mut task_entries);
            }
            let Some(worktree) = session.worktree.clone() else {
                continue;
            };
            let Some(branch) = session.branch.clone() else {
                continue;
            };
            scanned += 1;
            if keep_failed && matches!(session.status.as_str(), "failed" | "cancelled") {
                skipped += 1;
                entries.push(WorktreeCleanupEntry {
                    session_id: session.id.clone(),
                    status: session.status.clone(),
                    worktree,
                    branch,
                    removed: false,
                    reason: "kept failed/cancelled worktree".to_string(),
                });
                continue;
            }
            let age = session_age;
            if age < older_than_secs {
                skipped += 1;
                entries.push(WorktreeCleanupEntry {
                    session_id: session.id.clone(),
                    status: session.status.clone(),
                    worktree,
                    branch,
                    removed: false,
                    reason: "younger than retention threshold".to_string(),
                });
                continue;
            }
            let path = PathBuf::from(&worktree);
            if !path.exists() {
                self.stop_session_browsers(&session.id).await;
                self.stop_session_computers(&session.id).await;
                let sandbox = sandbox_root.join(&session.id);
                let _ =
                    tokio::task::spawn_blocking(move || std::fs::remove_dir_all(&sandbox)).await?;
                skipped += 1;
                entries.push(WorktreeCleanupEntry {
                    session_id: session.id.clone(),
                    status: session.status.clone(),
                    worktree,
                    branch,
                    removed: false,
                    reason: "worktree path is already missing".to_string(),
                });
                continue;
            }
            let dirty = tokio::task::spawn_blocking({
                let path = path.clone();
                move || worktree::has_uncommitted_changes(&path)
            })
            .await??;
            if dirty && !force {
                skipped += 1;
                entries.push(WorktreeCleanupEntry {
                    session_id: session.id.clone(),
                    status: session.status.clone(),
                    worktree,
                    branch,
                    removed: false,
                    reason: "uncommitted changes (use force to remove)".to_string(),
                });
                continue;
            }
            if dry_run {
                skipped += 1;
                entries.push(WorktreeCleanupEntry {
                    session_id: session.id.clone(),
                    status: session.status.clone(),
                    worktree,
                    branch,
                    removed: false,
                    reason: "would remove".to_string(),
                });
                continue;
            }
            self.stop_session_processes(&session.id, "worktree cleanup")
                .await;
            crate::tooling::lsp::stop_lsp_servers(&path);
            self.stop_session_browsers(&session.id).await;
            self.stop_session_computers(&session.id).await;
            let git_lock = self.git_lock.clone();
            match tokio::task::spawn_blocking({
                let root = project_root.clone();
                let path = path.clone();
                let git_lock = git_lock.clone();
                move || {
                    let _guard = git_lock
                        .lock()
                        .map_err(|_| anyhow::anyhow!("git mutex poisoned"))?;
                    worktree::remove_worktree(&root, &path)
                }
            })
            .await?
            {
                Ok(()) => {
                    let mut reason = "removed worktree".to_string();
                    let sandbox = sandbox_root.join(&session.id);
                    if let Err(error) =
                        tokio::task::spawn_blocking(move || std::fs::remove_dir_all(&sandbox))
                            .await?
                        && error.kind() != std::io::ErrorKind::NotFound
                    {
                        reason = format!("{reason}; scratch cleanup failed: {error}");
                    }
                    if delete_branches {
                        let branch_head = tokio::task::spawn_blocking({
                            let root = project_root.clone();
                            let branch = branch.clone();
                            let git_lock = git_lock.clone();
                            move || -> Result<String> {
                                let _guard = git_lock
                                    .lock()
                                    .map_err(|_| anyhow::anyhow!("git mutex poisoned"))?;
                                worktree::git_output(
                                    &root,
                                    &["rev-parse", "--verify", &format!("{branch}^{{commit}}")],
                                )
                            }
                        })
                        .await?;
                        let branch_safe = match branch_head {
                            Ok(head) => {
                                // Never delete a branch whose current head is not
                                // the merged commit recorded on a queue row or an
                                // ancestor of the session head.
                                let probe = PathBuf::from(&project_root);
                                let probe_head = head.clone();
                                let queue_store = self.store.clone();
                                let sid = session.id.clone();
                                let br = branch.clone();
                                let recorded = tokio::task::spawn_blocking(move || {
                                    queue_store.list_merge_queue(&sid).map(|queue| {
                                        queue.into_iter().any(|entry| {
                                            entry.status == "merged"
                                                && entry.branch == br
                                                && entry.commit == probe_head
                                        })
                                    })
                                })
                                .await
                                .ok()
                                .and_then(Result::ok)
                                .unwrap_or(false);
                                recorded
                                    || session.branch.as_deref().is_some_and(|session_branch| {
                                        worktree::is_ancestor(&probe, &branch, session_branch)
                                            .unwrap_or(false)
                                    })
                            }
                            Err(_) => false,
                        };
                        if !branch_safe {
                            reason = format!(
                                "{reason}; branch delete skipped: branch head is not a recorded merged commit or ancestor of the session head"
                            );
                        } else if let Err(error) = tokio::task::spawn_blocking({
                            let root = project_root.clone();
                            let branch = branch.clone();
                            let git_lock = git_lock.clone();
                            move || -> Result<()> {
                                let _guard = git_lock
                                    .lock()
                                    .map_err(|_| anyhow::anyhow!("git mutex poisoned"))?;
                                worktree::delete_branch(&root, &branch)
                            }
                        })
                        .await?
                        {
                            reason = format!("removed worktree; branch delete failed: {error}");
                        }
                    }
                    removed += 1;
                    entries.push(WorktreeCleanupEntry {
                        session_id: session.id.clone(),
                        status: session.status.clone(),
                        worktree,
                        branch,
                        removed: true,
                        reason,
                    });
                }
                Err(error) => {
                    skipped += 1;
                    entries.push(WorktreeCleanupEntry {
                        session_id: session.id.clone(),
                        status: session.status.clone(),
                        worktree,
                        branch,
                        removed: false,
                        reason: format!("remove failed: {error}"),
                    });
                }
            }
        }
        Ok(WorktreeCleanupResult {
            project_id: project.id,
            scanned,
            removed,
            skipped,
            entries,
        })
    }

    /// Task/Worker checkouts created by the legacy task-worktree flow. They
    /// live under `<data>/worktrees/<project>/<session>/<task>` and are not
    /// siblings of the session worktree, so the session cleanup above never
    /// touched them. This sweep is bounded by the same retention policy and
    /// refuses to remove a worktree whose agent is active, whose branch has a
    /// commit outside the session head, or that has uncommitted changes
    /// (unless `force` is explicit).
    #[allow(clippy::too_many_arguments)]
    async fn sweep_task_worktrees(
        &self,
        project_root: &Path,
        session: &Session,
        older_than_secs: u64,
        dry_run: bool,
        force: bool,
        delete_branches: bool,
        now: time::OffsetDateTime,
    ) -> Result<(usize, usize, usize, Vec<WorktreeCleanupEntry>)> {
        let agents = self.list_agents(&session.id).await?;
        let store = self.store.clone();
        let session_id = session.id.clone();
        let queue =
            tokio::task::spawn_blocking(move || store.list_merge_queue(&session_id)).await??;
        let mut merged_commits: std::collections::HashMap<
            String,
            std::collections::HashSet<String>,
        > = std::collections::HashMap::new();
        for entry in queue.iter().filter(|entry| entry.status == "merged") {
            merged_commits
                .entry(entry.branch.clone())
                .or_default()
                .insert(entry.commit.clone());
        }
        let task_root = self
            .store
            .data_dir()
            .join("worktrees")
            .join(&session.project_id)
            .join(&session.id);
        let session_worktree = session.worktree.clone();
        let session_head = match session_worktree.clone().map(PathBuf::from) {
            Some(path) => tokio::task::spawn_blocking(move || worktree::head_commit(&path))
                .await
                .ok()
                .and_then(Result::ok),
            None => None,
        };
        let mut scanned = 0usize;
        let mut removed = 0usize;
        let mut skipped = 0usize;
        let mut entries = Vec::new();
        let mut stopped_processes = false;
        fn task_entry(
            session: &Session,
            agent: &AgentRecord,
            worktree: &str,
            reason: String,
        ) -> WorktreeCleanupEntry {
            WorktreeCleanupEntry {
                session_id: session.id.clone(),
                status: session.status.clone(),
                worktree: worktree.to_string(),
                branch: agent.branch.clone().unwrap_or_default(),
                removed: false,
                reason,
            }
        }
        for agent in agents {
            if agent.workspace_id.is_some() {
                // S4 component workspace checkouts have their own lifecycle.
                continue;
            }
            let Some(worktree) = agent.worktree.clone() else {
                continue;
            };
            if session_worktree.as_deref() == Some(worktree.as_str()) {
                continue;
            }
            let path = PathBuf::from(&worktree);
            if !path.starts_with(&task_root) || !path.exists() {
                continue;
            }
            scanned += 1;
            if matches!(agent.status.as_str(), "running" | "waiting_input") {
                skipped += 1;
                entries.push(task_entry(
                    session,
                    &agent,
                    &worktree,
                    "task agent is still active".to_string(),
                ));
                continue;
            }
            let mut last_activity = time::OffsetDateTime::parse(
                &agent.created_at,
                &time::format_description::well_known::Rfc3339,
            )
            .unwrap_or(now);
            let mtime_probe = path.clone();
            if let Ok(Ok(modified)) = tokio::task::spawn_blocking(move || {
                std::fs::metadata(&mtime_probe).and_then(|meta| meta.modified())
            })
            .await
                && let Ok(offset) = time::OffsetDateTime::from_unix_timestamp_nanos(
                    modified
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos() as i128,
                )
                && offset > last_activity
            {
                last_activity = offset;
            }
            let age = (now - last_activity).whole_seconds().max(0) as u64;
            if age < older_than_secs {
                skipped += 1;
                entries.push(task_entry(
                    session,
                    &agent,
                    &worktree,
                    "task worktree is younger than retention threshold".to_string(),
                ));
                continue;
            }
            let branch = agent.branch.clone().unwrap_or_default();
            let branch_head = if branch.is_empty() {
                None
            } else {
                let probe = path.clone();
                let branch_probe = branch.clone();
                tokio::task::spawn_blocking(move || {
                    worktree::git_output(
                        &probe,
                        &[
                            "rev-parse",
                            "--verify",
                            &format!("{branch_probe}^{{commit}}"),
                        ],
                    )
                })
                .await
                .ok()
                .and_then(Result::ok)
            };
            let merged = !branch.is_empty()
                && (branch_head.as_ref().is_some_and(|head| {
                    merged_commits
                        .get(&branch)
                        .is_some_and(|commits| commits.contains(head))
                }) || session_head.as_deref().is_some_and(|session_head| {
                    branch_head.as_deref().is_some_and(|head| {
                        worktree::is_ancestor(&path, head, session_head).unwrap_or(false)
                    }) || worktree::is_ancestor(&path, &branch, session_head).unwrap_or(false)
                }));
            if !merged {
                skipped += 1;
                entries.push(task_entry(
                    session,
                    &agent,
                    &worktree,
                    "task commit is not merged into the session branch".to_string(),
                ));
                continue;
            }
            let dirty = tokio::task::spawn_blocking({
                let path = path.clone();
                move || worktree::has_uncommitted_changes(&path)
            })
            .await??;
            if dirty && !force {
                skipped += 1;
                entries.push(task_entry(
                    session,
                    &agent,
                    &worktree,
                    "task worktree has uncommitted changes (use force to remove)".to_string(),
                ));
                continue;
            }
            if dry_run {
                skipped += 1;
                entries.push(task_entry(
                    session,
                    &agent,
                    &worktree,
                    "would remove task worktree".to_string(),
                ));
                continue;
            }
            if !stopped_processes {
                self.stop_session_processes(&session.id, "task worktree cleanup")
                    .await;
                stopped_processes = true;
            }
            let git_lock = self.git_lock.clone();
            match tokio::task::spawn_blocking({
                let root = project_root.to_path_buf();
                let path = path.clone();
                let git_lock = git_lock.clone();
                move || {
                    let _guard = git_lock
                        .lock()
                        .map_err(|_| anyhow::anyhow!("git mutex poisoned"))?;
                    worktree::remove_worktree(&root, &path)
                }
            })
            .await?
            {
                Ok(()) => {
                    let mut reason = "removed task worktree".to_string();
                    if delete_branches && !branch.is_empty() {
                        let delete_safe = match branch_head.as_deref() {
                            Some(head) => {
                                merged_commits
                                    .get(&branch)
                                    .is_some_and(|commits| commits.contains(&head.to_string()))
                                    || session_head.as_deref().is_some_and(|session_head| {
                                        worktree::is_ancestor(project_root, head, session_head)
                                            .unwrap_or(false)
                                    })
                            }
                            None => false,
                        };
                        if !delete_safe {
                            reason = format!(
                                "{reason}; branch delete skipped: branch head is not a recorded merged commit or ancestor of the session head"
                            );
                        } else if let Err(error) = tokio::task::spawn_blocking({
                            let root = project_root.to_path_buf();
                            let branch = branch.clone();
                            let git_lock = git_lock.clone();
                            move || -> Result<()> {
                                let _guard = git_lock
                                    .lock()
                                    .map_err(|_| anyhow::anyhow!("git mutex poisoned"))?;
                                worktree::delete_branch(&root, &branch)
                            }
                        })
                        .await?
                        {
                            reason =
                                format!("removed task worktree; branch delete failed: {error}");
                        }
                    }
                    removed += 1;
                    entries.push(WorktreeCleanupEntry {
                        session_id: session.id.clone(),
                        status: session.status.clone(),
                        worktree,
                        branch,
                        removed: true,
                        reason,
                    });
                }
                Err(error) => {
                    skipped += 1;
                    entries.push(task_entry(
                        session,
                        &agent,
                        &worktree,
                        format!("remove failed: {error}"),
                    ));
                }
            }
        }
        Ok((scanned, removed, skipped, entries))
    }

    /// Sweep stale verification checkouts under `<data>/verify`. Active sessions
    /// and unexpired runtime leases are excluded; the scan/removal count is
    /// bounded and the helper never follows symlinks.
    pub async fn sweep_stale_verification_checkouts(&self, older_than_secs: u64) -> Result<usize> {
        let store = self.store.clone();
        let sessions = tokio::task::spawn_blocking(move || store.list_sessions(None)).await??;
        let mut skip = std::collections::HashSet::new();
        for session in sessions {
            if crate::is_active_session_status(&session.status) {
                skip.insert(session.id);
            }
        }
        let now = time::OffsetDateTime::now_utc();
        for lease in self.list_runtime_leases().await? {
            let Some(session_id) = lease.session_id else {
                continue;
            };
            let Ok(expires) = time::OffsetDateTime::parse(
                &lease.expires_at,
                &time::format_description::well_known::Rfc3339,
            ) else {
                continue;
            };
            if expires > now {
                skip.insert(session_id);
            }
        }
        let data_dir = self.store.data_dir().to_path_buf();
        tokio::task::spawn_blocking(move || {
            worktree::sweep_stale_verification_checkouts(&data_dir, older_than_secs, &skip, 200)
        })
        .await?
    }

    /// Sweep orphan remote-integration temporary import refs, remote worktrees
    /// and branches not referenced by a retryable queue row, and stale
    /// downloaded bundles under `<data>/tmp/remote-bundles`. Only the private
    /// `refs/verlinpark/remote/` and `verlinpark/<session>--remote-*` namespaces
    /// are touched. Returns the number of removed artifacts.
    pub async fn sweep_remote_integration_orphans(&self, stale_after_secs: u64) -> Result<usize> {
        let store = self.store.clone();
        let projects = tokio::task::spawn_blocking(move || store.list_projects()).await??;
        let store = self.store.clone();
        let sessions = tokio::task::spawn_blocking(move || store.list_sessions(None)).await??;
        let store = self.store.clone();
        let queue = tokio::task::spawn_blocking(move || store.list_all_merge_queue_entries(5_000))
            .await??;
        let store = self.store.clone();
        let active_imports =
            tokio::task::spawn_blocking(move || store.list_active_remote_import_operations())
                .await??;
        let session_project = sessions
            .into_iter()
            .map(|session| (session.id, session.project_id))
            .collect::<std::collections::HashMap<String, String>>();
        let mut protected_refs: std::collections::HashMap<
            String,
            std::collections::HashSet<String>,
        > = std::collections::HashMap::new();
        let mut protected_branches: std::collections::HashMap<
            String,
            std::collections::HashSet<String>,
        > = std::collections::HashMap::new();
        for entry in queue
            .iter()
            .filter(|entry| entry.source == vp_protocol::types::MERGE_SOURCE_REMOTE)
        {
            let Some(project_id) = session_project.get(&entry.session_id) else {
                continue;
            };
            let keep = self
                .get_remote_integration_policy(project_id)
                .await
                .map(|policy| policy.keep_import_refs)
                .unwrap_or(true);
            let retryable = entry.status != "merged";
            if (keep || retryable)
                && let Some(reference) = entry.imported_ref.as_ref()
            {
                protected_refs
                    .entry(project_id.clone())
                    .or_default()
                    .insert(reference.clone());
            }
            if retryable {
                protected_branches
                    .entry(project_id.clone())
                    .or_default()
                    .insert(entry.branch.clone());
            }
        }
        for operation in active_imports {
            protected_refs
                .entry(operation.project_id.clone())
                .or_default();
            if let Some(reference) = operation.imported_ref {
                protected_refs
                    .entry(operation.project_id.clone())
                    .or_default()
                    .insert(reference);
            }
            if let Some(branch) = operation.branch {
                protected_branches
                    .entry(operation.project_id)
                    .or_default()
                    .insert(branch);
            }
        }
        let data_dir = self.store.data_dir().to_path_buf();
        let bundle_dir = data_dir.clone();
        let mut removed = tokio::task::spawn_blocking(move || {
            remote_integration::sweep_stale_remote_bundles(&bundle_dir, stale_after_secs, 200)
        })
        .await?
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "remote bundle orphan sweep failed");
            0
        });
        for project in projects {
            let root = PathBuf::from(&project.root);
            let refs = protected_refs.remove(&project.id).unwrap_or_default();
            let branches = protected_branches.remove(&project.id).unwrap_or_default();
            let project_id = project.id.clone();
            let project_root = root.clone();
            let data_dir = data_dir.clone();
            let result = tokio::task::spawn_blocking(move || -> Result<usize> {
                let mut removed = 0usize;
                match remote_integration::sweep_orphan_import_refs(
                    &project_root,
                    &refs,
                    stale_after_secs,
                    200,
                ) {
                    Ok(count) => removed += count,
                    Err(error) => {
                        tracing::warn!(%error, project_id = %project_id, "orphan import ref sweep failed");
                    }
                }
                match remote_integration::sweep_orphan_remote_worktrees(
                    &project_root,
                    &data_dir,
                    &project_id,
                    &branches,
                    stale_after_secs,
                    200,
                ) {
                    Ok(count) => removed += count,
                    Err(error) => {
                        tracing::warn!(%error, project_id = %project_id, "orphan remote worktree sweep failed");
                    }
                }
                Ok(removed)
            })
            .await??;
            removed += result;
        }
        Ok(removed)
    }

    // ---------------------------------------------------------------------
    // Task contracts and intent authorization
    // ---------------------------------------------------------------------
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::Duration;
    use tempfile::TempDir;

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
                Command::new("git")
                    .arg("-C")
                    .arg(path)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }

    async fn register_task_agent(
        engine: &Engine,
        session: &Session,
        name: &str,
        info: &crate::worktree::WorktreeInfo,
    ) {
        let agent = engine
            .create_agent(&session.id, "worker", name, None, None, "test")
            .await
            .unwrap();
        engine
            .set_agent_worktree(&agent.id, &info.path.to_string_lossy(), &info.branch)
            .await
            .unwrap();
        engine.update_agent_status(&agent.id, "idle").await.unwrap();
    }

    #[tokio::test]
    async fn retention_removes_merged_task_worktrees_and_keeps_unmerged_or_dirty_work() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let project = engine
            .add_project(
                repo.path().to_string_lossy().to_string(),
                Some("task-cleanup".into()),
            )
            .await
            .unwrap();
        let session = engine
            .create_session(project.id.clone(), "task cleanup".into(), None)
            .await
            .unwrap();
        let session_worktree = PathBuf::from(session.worktree.clone().unwrap());
        let session_branch = session.branch.clone().unwrap();

        let merged = engine
            .create_task_worktree(
                &project.root,
                &project.id,
                &session.id,
                "T1",
                &session_branch,
            )
            .await
            .unwrap();
        std::fs::write(merged.path.join("merged.txt"), "merged\n").unwrap();
        worktree::commit_all(&merged.path, "task one").unwrap();
        worktree::merge_branch(&session_worktree, &merged.branch, "merge T1").unwrap();
        register_task_agent(&engine, &session, "Worker T1", &merged).await;

        let unmerged = engine
            .create_task_worktree(
                &project.root,
                &project.id,
                &session.id,
                "T2",
                &session_branch,
            )
            .await
            .unwrap();
        std::fs::write(unmerged.path.join("unmerged.txt"), "unmerged\n").unwrap();
        worktree::commit_all(&unmerged.path, "task two").unwrap();
        register_task_agent(&engine, &session, "Worker T2", &unmerged).await;

        let dirty = engine
            .create_task_worktree(
                &project.root,
                &project.id,
                &session.id,
                "T3",
                &session_branch,
            )
            .await
            .unwrap();
        std::fs::write(dirty.path.join("dirty.txt"), "dirty\n").unwrap();
        worktree::commit_all(&dirty.path, "task three").unwrap();
        worktree::merge_branch(&session_worktree, &dirty.branch, "merge T3").unwrap();
        std::fs::write(dirty.path.join("dirty.txt"), "dirty work\n").unwrap();
        register_task_agent(&engine, &session, "Worker T3", &dirty).await;

        engine
            .update_session_status(&session.id, "idle")
            .await
            .unwrap();

        let result = engine
            .cleanup_worktrees(&project.id, 0, false, false, true, false)
            .await
            .unwrap();
        assert!(
            !merged.path.exists(),
            "a merged, clean task worktree must be removed: {:?}",
            result.entries
        );
        assert!(
            unmerged.path.exists(),
            "an unmerged task worktree must be preserved: {:?}",
            result.entries
        );
        assert!(
            dirty.path.exists(),
            "a dirty task worktree must be preserved: {:?}",
            result.entries
        );
        assert!(!session_worktree.exists());
        assert!(
            !worktree::branch_exists(repo.path(), &merged.branch).unwrap(),
            "delete_branches also removes merged task branches"
        );
        assert!(
            worktree::branch_exists(repo.path(), &unmerged.branch).unwrap(),
            "an unmerged task branch is preserved"
        );
        assert!(
            result.entries.iter().any(|entry| {
                entry.worktree == merged.path.to_string_lossy().as_ref()
                    && entry.removed
                    && entry.reason.contains("task worktree")
            }),
            "task worktree removals must be visible in the cleanup result: {:?}",
            result.entries
        );
    }

    #[tokio::test]
    async fn task_worktree_retention_is_skipped_for_active_or_failed_sessions() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let project = engine
            .add_project(
                repo.path().to_string_lossy().to_string(),
                Some("task-cleanup-guard".into()),
            )
            .await
            .unwrap();
        let session = engine
            .create_session(project.id.clone(), "task cleanup guard".into(), None)
            .await
            .unwrap();
        let session_worktree = PathBuf::from(session.worktree.clone().unwrap());
        let session_branch = session.branch.clone().unwrap();
        let task = engine
            .create_task_worktree(
                &project.root,
                &project.id,
                &session.id,
                "T1",
                &session_branch,
            )
            .await
            .unwrap();
        std::fs::write(task.path.join("done.txt"), "done\n").unwrap();
        worktree::commit_all(&task.path, "task").unwrap();
        worktree::merge_branch(&session_worktree, &task.branch, "merge T1").unwrap();
        register_task_agent(&engine, &session, "Worker T1", &task).await;

        engine
            .update_session_status(&session.id, "failed")
            .await
            .unwrap();
        let kept = engine
            .cleanup_worktrees(&project.id, 0, false, false, false, true)
            .await
            .unwrap();
        assert_eq!(kept.removed, 0);
        assert!(
            task.path.exists(),
            "keep_failed protects task worktrees too"
        );

        engine
            .update_session_status(&session.id, "running")
            .await
            .unwrap();
        let active = engine
            .cleanup_worktrees(&project.id, 0, false, true, true, false)
            .await
            .unwrap();
        assert!(
            task.path.exists(),
            "an active session's task worktrees are never swept: {:?}",
            active.entries
        );
    }

    #[tokio::test]
    async fn verification_sweep_skips_active_sessions_and_removes_stale_orphans() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let project = engine
            .add_project(
                repo.path().to_string_lossy().to_string(),
                Some("verify-sweep".into()),
            )
            .await
            .unwrap();
        let session = engine
            .create_session(project.id.clone(), "verify sweep".into(), None)
            .await
            .unwrap();
        engine
            .update_session_status(&session.id, "running")
            .await
            .unwrap();
        let active = data.path().join("verify").join(&session.id).join("active");
        let orphan = data.path().join("verify/orphan-session/stale");
        std::fs::create_dir_all(&active).unwrap();
        std::fs::create_dir_all(&orphan).unwrap();
        let removed = engine.sweep_stale_verification_checkouts(0).await.unwrap();
        assert_eq!(removed, 1);
        assert!(active.exists(), "active session checkout must be kept");
        assert!(!orphan.exists(), "orphan checkout must be swept");
    }

    #[tokio::test]
    async fn remote_orphan_sweep_protects_retryable_entries_and_cleans_merged_ones() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let project = engine
            .add_project(
                repo.path().to_string_lossy().to_string(),
                Some("remote-sweep".into()),
            )
            .await
            .unwrap();
        let session = engine
            .create_session(project.id.clone(), "remote sweep".into(), None)
            .await
            .unwrap();
        std::fs::write(repo.path().join("remote.txt"), "remote\n").unwrap();
        crate::worktree::commit_all(repo.path(), "remote change").unwrap();
        let head = crate::worktree::head_commit(repo.path()).unwrap();
        let bundle_dir = TempDir::new().unwrap();
        let bundle = bundle_dir.path().join("remote.bundle");
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(repo.path())
                .args(["bundle", "create", bundle.to_str().unwrap(), "HEAD"])
                .status()
                .unwrap()
                .success()
        );
        let imported = crate::remote_integration::import_bundle(
            repo.path(),
            &bundle,
            &head,
            None,
            &session.id,
            "import-1",
            true,
        )
        .unwrap();
        let worktree = crate::remote_integration::create_remote_worktree(
            repo.path(),
            data.path(),
            &project.id,
            &session.id,
            "import-1",
            &imported.imported_ref,
        )
        .unwrap();
        let entry = engine
            .enqueue_merge_with_source(
                &session.id,
                "remote-worker",
                "Remote Worker",
                Some("T1".into()),
                &worktree.branch,
                &head,
                &head,
                Some("remote".into()),
                vp_protocol::types::MergeQueueSource::remote(
                    "build.example.com",
                    "main",
                    "bundle-sha",
                    imported.imported_ref.clone(),
                ),
            )
            .await
            .unwrap();
        let removed = engine.sweep_remote_integration_orphans(0).await.unwrap();
        assert_eq!(removed, 0);
        assert!(crate::remote_integration::import_ref_exists(
            repo.path(),
            &imported.imported_ref
        ));
        assert!(worktree.path.exists());
        engine
            .update_merge_queue_entry(&entry.id, "merged", Some("merged".into()))
            .await
            .unwrap();
        let removed = engine.sweep_remote_integration_orphans(0).await.unwrap();
        assert!(removed >= 2, "ref and worktree should be swept: {removed}");
        assert!(!crate::remote_integration::import_ref_exists(
            repo.path(),
            &imported.imported_ref
        ));
        assert!(!worktree.path.exists());
    }

    #[tokio::test]
    async fn remote_import_operation_protects_ref_and_worktree_until_release_or_expiry() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let project = engine
            .add_project(
                repo.path().to_string_lossy().to_string(),
                Some("remote-import-lease".into()),
            )
            .await
            .unwrap();
        let session = engine
            .create_session(project.id.clone(), "remote import lease".into(), None)
            .await
            .unwrap();
        std::fs::write(repo.path().join("remote.txt"), "remote\n").unwrap();
        crate::worktree::commit_all(repo.path(), "remote change").unwrap();
        let head = crate::worktree::head_commit(repo.path()).unwrap();
        let bundle_dir = TempDir::new().unwrap();
        let bundle = bundle_dir.path().join("remote.bundle");
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(repo.path())
                .args(["bundle", "create", bundle.to_str().unwrap(), "HEAD"])
                .status()
                .unwrap()
                .success()
        );

        for (import_id, expire) in [("held-import", false), ("expired-import", true)] {
            let operation = engine
                .store()
                .begin_remote_import_operation(
                    import_id,
                    &project.id,
                    &session.id,
                    "test-owner",
                    Duration::from_secs(3600),
                )
                .unwrap();
            let imported = crate::remote_integration::import_bundle(
                repo.path(),
                &bundle,
                &head,
                None,
                &session.id,
                import_id,
                true,
            )
            .unwrap();
            let remote_worktree = crate::remote_integration::create_remote_worktree(
                repo.path(),
                data.path(),
                &project.id,
                &session.id,
                import_id,
                &imported.imported_ref,
            )
            .unwrap();
            assert!(
                engine
                    .store()
                    .update_remote_import_operation(
                        import_id,
                        &operation.lease_token,
                        Some(&imported.imported_ref),
                        Some(&remote_worktree.branch),
                        Some(&remote_worktree.path.to_string_lossy()),
                    )
                    .unwrap()
            );

            // Even with artifacts old enough for the zero-second sweep, the
            // active operation protects both the imported ref and worktree.
            assert_eq!(engine.sweep_remote_integration_orphans(0).await.unwrap(), 0);
            assert!(crate::remote_integration::import_ref_exists(
                repo.path(),
                &imported.imported_ref
            ));
            assert!(remote_worktree.path.exists());

            if expire {
                let conn = rusqlite::Connection::open(data.path().join("verlinpark.db")).unwrap();
                conn.execute("UPDATE remote_import_operations SET expires_at = '2000-01-01T00:00:00Z' WHERE operation_id = ?1", [&operation.operation_id]).unwrap();
            } else {
                assert!(
                    engine
                        .store()
                        .release_remote_import_operation(import_id, &operation.lease_token)
                        .unwrap()
                );
            }
            let removed = engine.sweep_remote_integration_orphans(0).await.unwrap();
            assert!(
                removed >= 2,
                "released/expired operation should allow ref and worktree reclamation; removed={removed}"
            );
            assert!(!crate::remote_integration::import_ref_exists(
                repo.path(),
                &imported.imported_ref
            ));
            assert!(!remote_worktree.path.exists());
        }
    }
}
