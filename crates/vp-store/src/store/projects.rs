//! Project CRUD, project manifest snapshots, and project-scoped policies.

use super::*;

impl Store {
    pub fn add_project(&self, root: &str, name: Option<&str>) -> Result<Project> {
        let root_path = PathBuf::from(root);
        if !root_path.is_dir() {
            return Err(anyhow!("project root is not a directory: {root}"));
        }
        let root_path = root_path
            .canonicalize()
            .with_context(|| format!("canonicalizing {root}"))?;
        let root = root_path.to_string_lossy().to_string();

        let name = name
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                root_path
                    .file_name()
                    .map(|value| value.to_string_lossy().to_string())
            })
            .unwrap_or_else(|| "Untitled project".to_string());

        let default_branch = detect_default_branch(&root_path);
        let project = Project {
            id: Uuid::now_v7().to_string(),
            name,
            root: root.clone(),
            default_branch,
            created_at: now_rfc3339(),
        };

        let conn = self.lock()?;
        let existing: Option<String> = conn
            .query_row(
                "SELECT id FROM projects WHERE root = ?1",
                params![project.root],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = existing {
            return Err(anyhow!("project already added: {id}"));
        }
        conn.execute(
            "INSERT INTO projects (id, name, root, default_branch, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                project.id,
                project.name,
                project.root,
                project.default_branch,
                project.created_at
            ],
        )?;
        Ok(project)
    }

    /// Remove a project row only when it has no sessions, identities, or
    /// workspaces. This is a recovery path for a bad project entry, not a
    /// cascade delete of real work. Repository files are never touched.
    pub fn remove_project(&self, project_id: &str) -> Result<()> {
        let conn = self.lock()?;
        let exists: Option<String> = conn
            .query_row(
                "SELECT id FROM projects WHERE id = ?1",
                params![project_id],
                |row| row.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(anyhow!("project not found: {project_id}"));
        }
        let child_counts = project_child_counts(&conn, project_id)?;
        if !child_counts.is_empty() {
            let summary = child_counts
                .iter()
                .map(|(table, count)| format!("{table}={count}"))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(anyhow!(
                "project still has project-scoped rows ({summary}); remove or archive that work before removing the project"
            ));
        }
        conn.execute("DELETE FROM projects WHERE id = ?1", params![project_id])?;
        drop(conn);
        if self.list_projects()?.is_empty() {
            let path = self.data_dir.join("projects.jsonl");
            let _guard = self
                .manifest_lock
                .lock()
                .map_err(|_| anyhow!("project manifest mutex poisoned"))?;
            std::fs::write(&path, b"")
                .with_context(|| format!("clearing project manifest {}", path.display()))?;
        } else {
            self.record_project_manifest()?;
        }
        Ok(())
    }

    pub fn list_projects(&self) -> Result<Vec<Project>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, root, default_branch, created_at
             FROM projects ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Project {
                id: row.get(0)?,
                name: row.get(1)?,
                root: row.get(2)?,
                default_branch: row.get(3)?,
                created_at: row.get(4)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn get_project(&self, id: &str) -> Result<Option<Project>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, name, root, default_branch, created_at FROM projects WHERE id = ?1",
            params![id],
            |row| {
                Ok(Project {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    root: row.get(2)?,
                    default_branch: row.get(3)?,
                    created_at: row.get(4)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    /// Project-level Run Contract policy. A missing row is the derived
    /// balanced default, not an implicit project policy.
    pub fn get_project_run_policy(&self, project_id: &str) -> Result<ProjectRunPolicy> {
        Ok(self.get_project_run_policy_record(project_id)?.0)
    }

    /// Return the stored policy plus its update timestamp, if a row exists.
    /// `None` distinguishes an absent policy from an explicitly default one.
    pub fn get_project_run_policy_record(
        &self,
        project_id: &str,
    ) -> Result<(ProjectRunPolicy, Option<String>)> {
        let conn = self.lock()?;
        let stored: Option<(String, String)> = conn
            .query_row(
                "SELECT policy, updated_at FROM project_run_policies WHERE project_id = ?1",
                params![project_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match stored {
            Some((raw, updated_at)) => {
                let policy: ProjectRunPolicy =
                    serde_json::from_str(&raw).context("parsing stored project run policy")?;
                policy
                    .validate()
                    .map_err(|error| anyhow!("stored project run policy is invalid: {error}"))?;
                Ok((policy, Some(updated_at)))
            }
            None => Ok((ProjectRunPolicy::default(), None)),
        }
    }

    /// Validate and upsert a project Run Contract policy. Returns the stored
    /// `updated_at` timestamp. The policy cannot widen any safety or capacity
    /// gate; those remain independent project/session policy surfaces.
    pub fn set_project_run_policy(
        &self,
        project_id: &str,
        policy: &ProjectRunPolicy,
    ) -> Result<String> {
        policy.validate()?;
        let encoded = serde_json::to_string(policy)?;
        let now = now_rfc3339();
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let exists: i64 = tx.query_row(
            "SELECT COUNT(*) FROM projects WHERE id = ?1",
            params![project_id],
            |row| row.get(0),
        )?;
        if exists == 0 {
            return Err(anyhow!("project not found: {project_id}"));
        }
        tx.execute(
            "INSERT INTO project_run_policies (project_id, policy, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(project_id) DO UPDATE SET
                policy = excluded.policy,
                updated_at = excluded.updated_at",
            params![project_id, encoded, now],
        )?;
        tx.commit()?;
        Ok(now)
    }

    /// Project-level CUSTOS policy. A missing row is the safe default, not an
    /// implicit acknowledgement or Advanced claim.
    pub fn get_project_custos_policy(&self, project_id: &str) -> Result<ProjectCustosPolicy> {
        Ok(self.get_project_custos_policy_record(project_id)?.0)
    }

    /// Return the stored CUSTOS policy plus its update timestamp, if a row
    /// exists. `None` distinguishes an absent policy from an explicit default.
    pub fn get_project_custos_policy_record(
        &self,
        project_id: &str,
    ) -> Result<(ProjectCustosPolicy, Option<String>)> {
        let conn = self.lock()?;
        let stored: Option<(String, String)> = conn
            .query_row(
                "SELECT policy, updated_at FROM project_custos_policies WHERE project_id = ?1",
                params![project_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match stored {
            Some((raw, updated_at)) => {
                let policy: ProjectCustosPolicy =
                    serde_json::from_str(&raw).context("parsing stored project CUSTOS policy")?;
                policy
                    .validate()
                    .map_err(|error| anyhow!("stored project CUSTOS policy is invalid: {error}"))?;
                Ok((policy, Some(updated_at)))
            }
            None => Ok((ProjectCustosPolicy::default(), None)),
        }
    }

    /// Validate and upsert a project CUSTOS policy. Returns the stored
    /// `updated_at` timestamp. This policy only selects the Observer
    /// acknowledgement and the large-plan threshold; it cannot widen
    /// approvals, sandbox, contracts, budgets, capacity, Verifier/Integrator,
    /// or model routing.
    pub fn set_project_custos_policy(
        &self,
        project_id: &str,
        policy: &ProjectCustosPolicy,
    ) -> Result<String> {
        policy
            .validate()
            .map_err(|error| anyhow!("invalid project CUSTOS policy: {error}"))?;
        let encoded = serde_json::to_string(policy)?;
        let now = now_rfc3339();
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let exists: i64 = tx.query_row(
            "SELECT COUNT(*) FROM projects WHERE id = ?1",
            params![project_id],
            |row| row.get(0),
        )?;
        if exists == 0 {
            return Err(anyhow!("project not found: {project_id}"));
        }
        tx.execute(
            "INSERT INTO project_custos_policies (project_id, policy, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(project_id) DO UPDATE SET
                policy = excluded.policy,
                updated_at = excluded.updated_at",
            params![project_id, encoded, now],
        )?;
        tx.commit()?;
        Ok(now)
    }

    /// Append a full project/policy snapshot to `projects.jsonl`. The latest
    /// line per project is used by `read_project_manifest` for rebuilds.
    pub fn record_project_manifest(&self) -> Result<()> {
        self.record_project_manifest_inner(true)
    }

    /// Rewrite the project manifest after a logical memory erasure (ST-2).
    /// Unlike the normal snapshot write this does NOT preserve the previous
    /// manifest as `projects.jsonl.prev`, so erased content does not remain in
    /// the backup copy.
    pub fn record_project_manifest_after_erasure(&self) -> Result<()> {
        self.record_project_manifest_inner(false)
    }

    fn record_project_manifest_inner(&self, preserve_previous: bool) -> Result<()> {
        let projects = self.list_projects()?;
        if projects.is_empty() {
            return Ok(());
        }
        let path = self.data_dir.join("projects.jsonl");
        let _guard = self
            .manifest_lock
            .lock()
            .map_err(|_| anyhow!("project manifest mutex poisoned"))?;
        let mut line_buffer = Vec::new();
        for project in projects {
            let retirement_policy =
                crate::store::employment::get_retirement_policy(self, &project.id)?.policy;
            // The performance projection is derived. Refresh it before
            // recording the manifest so the snapshot is evidence-current rather
            // than a stale read of the last explicit replay.
            crate::store::employment::rebuild_agent_performance(
                self,
                &project.id,
                retirement_policy.lookback_days,
                OffsetDateTime::now_utc(),
            )?;
            let (team_templates, project_team_templates, team_template_events) =
                crate::store::team_template::manifest_records(self, &project.id)?;
            let (run_policy, run_policy_updated_at) =
                self.get_project_run_policy_record(&project.id)?;
            let (custos_policy, custos_policy_updated_at) =
                self.get_project_custos_policy_record(&project.id)?;
            let snapshot = ProjectManifestSnapshot {
                version: PROJECT_MANIFEST_VERSION,
                truncated: false,
                recorded_at: now_rfc3339(),
                shell_policy: self.get_shell_policy(&project.id)?,
                contract_policy: self.get_contract_policy(&project.id)?,
                agent_identity_policy: self.get_agent_identity_policy(&project.id)?,
                agent_identities: self.list_agent_identities(&project.id, None, None)?,
                agent_identity_events: self
                    .list_agent_identity_events_for_project(&project.id, None)?,
                session_agent_assignments: self.list_agent_assignments_for_replay(&project.id)?,
                agent_inbox: self.list_agent_inbox_for_replay(&project.id)?,
                agent_coordination_events: self
                    .list_agent_coordination_events_for_project(&project.id, None)?,
                agent_workspaces: self.list_agent_workspaces_for_replay(&project.id)?,
                session_worker_workspaces: self.list_session_workspaces_for_replay(&project.id)?,
                agent_workspace_events: self
                    .list_agent_workspace_events_for_project(&project.id, None)?,
                agent_memories: crate::store::identity_memory::list_agent_memories_for_replay(
                    self,
                    &project.id,
                )?,
                agent_memory_events:
                    crate::store::identity_memory::list_agent_memory_events_for_project(
                        self,
                        &project.id,
                        None,
                    )?,
                agent_retirement_policy: retirement_policy,
                agent_retirement_proposals:
                    crate::store::employment::list_retirement_proposals_for_replay(
                        self,
                        &project.id,
                    )?,
                agent_employment_events: crate::store::employment::list_employment_events(
                    self,
                    &project.id,
                    None,
                )?,
                agent_performance: crate::store::employment::list_agent_performance(
                    self,
                    &project.id,
                    None,
                )?,
                agent_hire_requests: crate::store::employment::list_hire_requests_for_replay(
                    self,
                    &project.id,
                )?,
                team_templates,
                project_team_templates,
                team_template_events,
                effect_policy: self.get_effect_policy(&project.id)?,
                gate_policy: self.get_gate_policy(&project.id)?,
                otel_policy: self.get_otel_policy(&project.id)?,
                policy_snapshots: self.list_policy_snapshots(&project.id, 10_000)?,
                mcp_tool_pins: self.list_mcp_tool_pins(&project.id, None)?,
                cache_policy: self.get_cache_policy(&project.id)?,
                execution_host: self.get_execution_host(&project.id)?,
                remote_integration_policy: self.get_remote_integration_policy(&project.id)?,
                remote_test_policy: self.get_remote_test_policy(&project.id)?,
                remote_bootstrap_records: self.list_remote_bootstrap_records(&project.id)?,
                integration_policy: self.get_integration_policy(&project.id)?,
                gui_policy: self.get_gui_policy(&project.id)?,
                artifact_policy: self.get_artifact_policy(&project.id)?,
                tool_output_policy: self.get_tool_output_policy(&project.id)?,
                test_cache_policy: self.get_test_cache_policy(&project.id)?,
                mailbox_policy: self.get_mailbox_policy(&project.id)?,
                worktree_policy: self.get_worktree_policy(&project.id)?,
                checkpoint_policy: self.get_checkpoint_policy(&project.id)?,
                context_checkpoint_policy: self.get_context_checkpoint_policy(&project.id)?,
                process_policy: self.get_process_policy(&project.id)?,
                preemption_policy: self.get_preemption_policy(&project.id)?,
                auto_budget_policy: self.get_project_auto_budget_policy(&project.id)?,
                project_auto_budget_events: self
                    .list_project_auto_budget_events(&project.id, None)?,
                budget: self.get_project_budget(&project.id)?,
                task_scheduler_policy: self.get_task_scheduler_policy(&project.id)?,
                scaling_policy: self.get_scaling_policy(&project.id)?,
                session_run_policy: self.get_session_run_policy(&project.id)?,
                run_policy: run_policy_updated_at.map(|_| run_policy),
                custos_policy: custos_policy_updated_at.as_ref().map(|_| custos_policy),
                custos_policy_updated_at,
                memory_policy: self.get_memory_policy(&project.id)?,
                source_embedding_policy: self.get_source_embedding_policy(&project.id)?,
                source_retrieval_policy: self.get_source_retrieval_policy(&project.id)?,
                orchestration_policy: self.get_orchestration_policy(&project.id)?,
                critical_path_policy: self.get_critical_path_policy(&project.id)?,
                approval_grants: self.list_approval_grants(&project.id)?,
                approval_templates: self.list_approval_templates(&project.id)?,
                attention_policy: self.get_attention_policy(&project.id)?,
                approval_audit: self.list_approval_audit(&project.id, Some(100_000))?,
                intake_tasks: self.list_intake_tasks(Some(&project.id), None, None)?,
                programs: self.list_programs(Some(&project.id), None, None)?,
                program_milestones: self.list_program_milestones_for_project(&project.id)?,
                program_events: self.list_program_events_for_project(&project.id, None)?,
                skills: self.list_skills(Some(&project.id), true)?,
                project,
            };
            serde_json::to_writer(&mut line_buffer, &snapshot)?;
            line_buffer.push(b'\n');
        }
        write_project_manifest_atomic(&self.data_dir, &line_buffer, preserve_previous)
            .with_context(|| format!("writing project manifest {}", path.display()))?;
        Ok(())
    }

    pub fn insert_project_snapshot(&self, project: &Project) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO projects (id, name, root, default_branch, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                project.id,
                project.name,
                project.root,
                project.default_branch,
                project.created_at
            ],
        )?;
        Ok(())
    }

    pub fn insert_session_snapshot(&self, session: &Session) -> Result<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO sessions
             (id, project_id, goal, status, priority, worktree, branch, token_budget,
              cost_budget_usd, time_budget_secs, unlimited, cost_spent_usd, base_commit,
              team_plan, tokens_in, tokens_out, prompt_layout, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, NULL, ?14, ?15, ?16, ?17)",
            params![
                session.id,
                session.project_id,
                session.goal,
                session.status,
                session.priority,
                session.worktree,
                session.branch,
                session.token_budget,
                session.cost_budget_usd,
                session.time_budget_secs,
                if session.unlimited { 1 } else { 0 },
                session.cost_spent_usd,
                session.base_commit,
                session.tokens_in as i64,
                session.tokens_out as i64,
                session.prompt_layout as i64,
                session.created_at
            ],
        )?;
        Ok(())
    }

    pub fn get_shell_policy(&self, project_id: &str) -> Result<ShellPolicy> {
        let conn = self.lock()?;
        let stored = conn
            .query_row(
                "SELECT network, read_deny, restrict_home, read_jail
                 FROM project_shell_policies WHERE project_id = ?1",
                params![project_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)? != 0,
                        row.get::<_, i64>(3)? != 0,
                    ))
                },
            )
            .optional()?;
        match stored {
            Some((network, read_deny, restrict_home, read_jail)) => Ok(ShellPolicy {
                network,
                read_deny: serde_json::from_str(&read_deny)
                    .context("parsing stored shell read-deny policy")?,
                restrict_home,
                read_jail,
            }),
            None => Ok(ShellPolicy::default()),
        }
    }

    pub fn set_shell_policy(&self, project_id: &str, policy: &ShellPolicy) -> Result<()> {
        let read_deny = serde_json::to_string(&policy.read_deny)
            .context("serializing shell read-deny policy")?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO project_shell_policies
             (project_id, network, read_deny, restrict_home, read_jail, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(project_id) DO UPDATE SET
                network = excluded.network,
                read_deny = excluded.read_deny,
                restrict_home = excluded.restrict_home,
                read_jail = excluded.read_jail,
                updated_at = excluded.updated_at",
            params![
                project_id,
                policy.network,
                read_deny,
                if policy.restrict_home { 1 } else { 0 },
                if policy.read_jail { 1 } else { 0 },
                now_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn get_contract_policy(&self, project_id: &str) -> Result<ContractPolicy> {
        let conn = self.lock()?;
        let stored = conn
            .query_row(
                "SELECT policy FROM project_contract_policies WHERE project_id = ?1",
                params![project_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        match stored {
            Some(policy) => {
                let policy: ContractPolicy =
                    serde_json::from_str(&policy).context("parsing stored contract policy")?;
                policy
                    .normalized()
                    .map_err(|error| anyhow!("stored contract policy is invalid: {error}"))
            }
            None => Ok(ContractPolicy::default()),
        }
    }

    pub fn set_contract_policy(&self, project_id: &str, policy: &ContractPolicy) -> Result<()> {
        let policy = policy
            .normalized()
            .map_err(|error| anyhow!("invalid contract policy: {error}"))?;
        let encoded = serde_json::to_string(&policy)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO project_contract_policies (project_id, policy, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(project_id) DO UPDATE SET
                policy = excluded.policy,
                updated_at = excluded.updated_at",
            params![project_id, encoded, now_rfc3339()],
        )?;
        Ok(())
    }

    pub fn get_effect_policy(&self, project_id: &str) -> Result<EffectPolicy> {
        let conn = self.lock()?;
        let stored = conn
            .query_row(
                "SELECT policy FROM project_effect_policies WHERE project_id = ?1",
                params![project_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        match stored {
            Some(policy) => {
                let policy: EffectPolicy =
                    serde_json::from_str(&policy).context("parsing stored effect policy")?;
                policy
                    .normalized()
                    .map_err(|error| anyhow!("stored effect policy is invalid: {error}"))
            }
            None => Ok(EffectPolicy::default()),
        }
    }

    pub fn set_effect_policy(&self, project_id: &str, policy: &EffectPolicy) -> Result<()> {
        let policy = policy
            .normalized()
            .map_err(|error| anyhow!("invalid effect policy: {error}"))?;
        let encoded = serde_json::to_string(&policy)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO project_effect_policies (project_id, policy, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(project_id) DO UPDATE SET
                policy = excluded.policy,
                updated_at = excluded.updated_at",
            params![project_id, encoded, now_rfc3339()],
        )?;
        Ok(())
    }

    pub fn get_gate_policy(&self, project_id: &str) -> Result<GatePolicy> {
        let conn = self.lock()?;
        let stored = conn
            .query_row(
                "SELECT policy FROM project_gate_policies WHERE project_id = ?1",
                params![project_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        match stored {
            Some(policy) => serde_json::from_str(&policy).context("parsing stored gate policy"),
            None => Ok(GatePolicy::default()),
        }
    }

    pub fn set_gate_policy(&self, project_id: &str, policy: &GatePolicy) -> Result<()> {
        let encoded = serde_json::to_string(policy)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO project_gate_policies (project_id, policy, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(project_id) DO UPDATE SET
                policy = excluded.policy,
                updated_at = excluded.updated_at",
            params![project_id, encoded, now_rfc3339()],
        )?;
        Ok(())
    }

    pub fn get_otel_policy(&self, project_id: &str) -> Result<OtelPolicy> {
        let conn = self.lock()?;
        let stored = conn
            .query_row(
                "SELECT policy FROM project_otel_policies WHERE project_id = ?1",
                params![project_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        match stored {
            Some(policy) => {
                let policy: OtelPolicy =
                    serde_json::from_str(&policy).context("parsing stored otel policy")?;
                policy
                    .normalized()
                    .map_err(|error| anyhow!("stored otel policy is invalid: {error}"))
            }
            None => Ok(OtelPolicy::default()),
        }
    }

    pub fn set_otel_policy(&self, project_id: &str, policy: &OtelPolicy) -> Result<()> {
        let policy = policy
            .normalized()
            .map_err(|error| anyhow!("invalid otel policy: {error}"))?;
        let encoded = serde_json::to_string(&policy)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO project_otel_policies (project_id, policy, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(project_id) DO UPDATE SET
                policy = excluded.policy,
                updated_at = excluded.updated_at",
            params![project_id, encoded, now_rfc3339()],
        )?;
        Ok(())
    }
}

/// Write the complete manifest through a private temp file and an atomic
/// rename. A crash can leave the previous complete manifest or the new one,
/// never a half-written line. The previous snapshot is preserved as
/// `projects.jsonl.prev` for manual recovery.
fn write_project_manifest_atomic(
    data_dir: &Path,
    contents: &[u8],
    preserve_previous: bool,
) -> Result<()> {
    let path = data_dir.join("projects.jsonl");
    let previous = data_dir.join("projects.jsonl.prev");
    let temp = data_dir.join(format!(".projects.jsonl.{}.tmp", Uuid::now_v7()));
    let write = (|| -> Result<()> {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        paths::ensure_private_file(&temp)?;
        if preserve_previous {
            if path.is_file()
                && let Err(error) = std::fs::copy(&path, &previous)
            {
                tracing::warn!(%error, "could not preserve the previous project manifest");
            }
        } else if let Err(error) = std::fs::remove_file(&previous)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error).with_context(|| {
                format!(
                    "removing previous project manifest {} after erasure",
                    previous.display()
                )
            });
        }
        std::fs::rename(&temp, &path)?;
        // Best-effort directory sync so the rename survives a power loss.
        match std::fs::File::open(data_dir) {
            Ok(directory) => {
                if let Err(error) = directory.sync_all() {
                    tracing::warn!(%error, "could not sync project manifest directory");
                }
            }
            Err(error) => {
                tracing::warn!(%error, "could not open project manifest directory for sync");
            }
        }
        Ok(())
    })();
    if write.is_err()
        && let Err(error) = std::fs::remove_file(&temp)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, temp = %temp.display(), "could not remove failed manifest temp file");
    }
    write
}

/// Count rows in every project-scoped table that would be cascade-deleted with
/// the project row. This keeps `remove_project` an empty-project recovery path
/// instead of a silent knowledge/evidence purge (ST-8).
fn project_child_counts(conn: &Connection, project_id: &str) -> Result<Vec<(String, i64)>> {
    let mut table_statement = conn.prepare(
        "SELECT name FROM sqlite_master
         WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name <> 'projects'
         ORDER BY name ASC",
    )?;
    let tables = table_statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(table_statement);
    let mut non_empty = Vec::new();
    for table in tables {
        let has_project_id = {
            let mut info = conn.prepare(&format!("PRAGMA table_info(\"{table}\")"))?;
            let columns = info
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<Result<Vec<_>, _>>()?;
            columns.iter().any(|column| column == "project_id")
        };
        if !has_project_id {
            continue;
        }
        let count: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM \"{table}\" WHERE project_id = ?1"),
            params![project_id],
            |row| row.get(0),
        )?;
        if count > 0 {
            non_empty.push((table, count));
        }
    }
    Ok(non_empty)
}
