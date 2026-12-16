use super::*;

impl Store {
    pub fn repair_session_projections(
        &self,
        session_id: &str,
        repair: &SessionRepair,
    ) -> Result<()> {
        let now = now_rfc3339();
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        repair_session_projections_tx(&tx, session_id, repair, &now)?;
        tx.commit()?;
        Ok(())
    }

    /// Repair projections only when the session event stream still ends at the
    /// exact sequence number the replay snapshot was loaded from. This closes
    /// the race between a consistent snapshot read and a concurrent append
    /// (ST-5): a stale repair fails closed instead of overwriting newer state.
    pub fn repair_session_projections_checked(
        &self,
        session_id: &str,
        repair: &SessionRepair,
        expected_event_seq: u64,
    ) -> Result<()> {
        let now = now_rfc3339();
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let current_seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM events WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )?;
        let current_seq = current_seq.max(0) as u64;
        if current_seq != expected_event_seq {
            anyhow::bail!(
                "session {session_id} changed during replay (expected event seq {expected_event_seq}, found {current_seq}); retry the operation"
            );
        }
        let status: Option<String> = tx
            .query_row(
                "SELECT status FROM sessions WHERE id = ?1",
                params![session_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(status) = status.as_deref()
            && matches!(status, "queued" | "running" | "paused" | "waiting_input")
        {
            anyhow::bail!("session must be idle to repair; current status is {status}");
        }
        repair_session_projections_tx(&tx, session_id, repair, &now)?;
        tx.commit()?;
        Ok(())
    }

    /// Remove one session row (and its projections via FK cascades) after a
    /// failed rebuild restore so `db-rebuild` never leaves a ghost draft row.
    pub fn delete_session_snapshot(&self, session_id: &str) -> Result<()> {
        let conn = self.lock()?;
        conn.execute("DELETE FROM sessions WHERE id = ?1", params![session_id])?;
        Ok(())
    }
}

fn repair_session_projections_tx(
    tx: &Transaction<'_>,
    session_id: &str,
    repair: &SessionRepair,
    now: &str,
) -> Result<()> {
    let current_status: Option<String> = tx
        .query_row(
            "SELECT status FROM sessions WHERE id = ?1",
            params![session_id],
            |row| row.get(0),
        )
        .optional()?;
    // Landed work is final (ST-25). A repair must not roll a landed
    // session back to an earlier status in the event stream.
    let effective_status = if current_status.as_deref() == Some("landed") {
        "landed"
    } else {
        repair.status.as_str()
    };
    let changed = tx.execute(
        "UPDATE sessions
             SET status = ?1, priority = COALESCE(?2, priority),
                 tokens_in = ?3, tokens_out = ?4, cost_spent_usd = ?5,
                 unlimited = COALESCE(?7, unlimited),
                 prompt_layout = COALESCE(?8, prompt_layout)
             WHERE id = ?6",
        params![
            effective_status,
            repair.priority,
            repair.tokens_in as i64,
            repair.tokens_out as i64,
            repair.cost_spent_usd,
            session_id,
            repair.unlimited.map(|value| if value { 1 } else { 0 }),
            repair.prompt_layout.map(|value| value as i64)
        ],
    )?;
    if changed == 0 {
        return Err(anyhow!("session not found: {session_id}"));
    }
    if let Some(token_budget) = repair.token_budget {
        tx.execute(
            "UPDATE sessions SET token_budget = ?1 WHERE id = ?2",
            params![token_budget, session_id],
        )?;
    }
    if let Some(cost_budget_usd) = repair.cost_budget_usd {
        tx.execute(
            "UPDATE sessions SET cost_budget_usd = ?1 WHERE id = ?2",
            params![cost_budget_usd, session_id],
        )?;
    }
    if let Some(time_budget_secs) = repair.time_budget_secs {
        tx.execute(
            "UPDATE sessions SET time_budget_secs = ?1 WHERE id = ?2",
            params![time_budget_secs, session_id],
        )?;
    }
    if let Some(auto_budget) = &repair.auto_budget {
        crate::store::auto_budget::insert_session_auto_budget_tx(tx, auto_budget)?;
    }
    if repair.replace_plan {
        tx.execute(
            "UPDATE sessions SET team_plan = ?1 WHERE id = ?2",
            params![repair.plan, session_id],
        )?;
        // Runtime snapshots are event-backed too. Reconstruct the newest
        // plan snapshot from its lifecycle payload; a legacy event has no
        // snapshot and leaves the column untouched.
        let latest_plan_payload: Option<String> = tx
            .query_row(
                "SELECT payload FROM events
                     WHERE session_id = ?1
                       AND type IN ('team_plan.submitted', 'team_plan.revised', 'plan.migrated')
                     ORDER BY seq DESC LIMIT 1",
                params![session_id],
                |row| row.get(0),
            )
            .optional()?;
        // `plan.migrated` carries the updated snapshot under `snapshot`;
        // plan lifecycle events use `runtime_snapshot`. Ignoring the
        // migration event let a routine repair reintroduce the old
        // (incompatible) snapshot. A malformed event payload fails closed
        // instead of silently dropping the pin (ST-4).
        let snapshot_json = match latest_plan_payload {
            Some(payload) => {
                let payload: serde_json::Value =
                    serde_json::from_str(&payload).with_context(|| {
                        format!(
                            "malformed team plan lifecycle payload while repairing {session_id}"
                        )
                    })?;
                match payload
                    .get("runtime_snapshot")
                    .or_else(|| payload.get("snapshot"))
                    .cloned()
                {
                    Some(snapshot) => {
                        let snapshot = serde_json::from_value::<
                            vp_protocol::runtime::RuntimeSnapshot,
                        >(snapshot)
                        .with_context(|| {
                            format!("malformed runtime snapshot while repairing {session_id}")
                        })?;
                        Some(serde_json::to_string(&snapshot)?)
                    }
                    None => None,
                }
            }
            None => None,
        };
        if let Some(snapshot_json) = snapshot_json {
            tx.execute(
                "UPDATE sessions SET plan_runtime_snapshot = ?1 WHERE id = ?2",
                params![snapshot_json, session_id],
            )?;
        }
    }
    if let Some(todos) = &repair.todos {
        tx.execute(
            "DELETE FROM todos WHERE session_id = ?1",
            params![session_id],
        )?;
        for (position, item) in todos.iter().enumerate() {
            tx.execute(
                "INSERT INTO todos (session_id, position, title, status, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                params![session_id, position as i64, item.title, item.status, now],
            )?;
        }
    }
    if let Some(messages) = &repair.messages {
        tx.execute(
            "DELETE FROM messages WHERE session_id = ?1",
            params![session_id],
        )?;
        for message in messages {
            tx.execute(
                "INSERT INTO messages
                     (id, session_id, role, content, tool_calls, tool_call_id, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    message.id,
                    message.session_id,
                    message.role,
                    message.content,
                    serde_json::to_string(&message.tool_calls)?,
                    message.tool_call_id,
                    message.created_at
                ],
            )?;
        }
    }
    if let Some(agent_messages) = &repair.agent_messages {
        tx.execute(
            "DELETE FROM agent_messages WHERE session_id = ?1",
            params![session_id],
        )?;
        for message in agent_messages {
            tx.execute(
                "INSERT INTO agent_messages
                     (id, session_id, from_agent_id, from_name, to_agent_id, to_name,
                      kind, body, payload, status, created_at, read_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    message.id,
                    message.session_id,
                    message.from_agent_id,
                    message.from_name,
                    message.to_agent_id,
                    message.to_name,
                    message.kind,
                    message.body,
                    serde_json::to_string(&message.payload)?,
                    message.status,
                    message.created_at,
                    message.read_at
                ],
            )?;
        }
    }
    if let Some(agents) = &repair.agents {
        tx.execute(
            "DELETE FROM agents WHERE session_id = ?1",
            params![session_id],
        )?;
        for agent in agents {
            tx.execute(
                    "INSERT INTO agents
                     (id, session_id, role, name, title, profile, parent_id, worktree, branch, status, model, created_at,
                      task_id, department, identity_id, workspace_id, parent_workspace_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                    params![
                        agent.id,
                        agent.session_id,
                        agent.role,
                        agent.name,
                        agent.title,
                        agent.profile,
                        agent.parent_id,
                        agent.worktree,
                        agent.branch,
                        agent.status,
                        agent.model,
                        agent.created_at,
                        agent.task_id,
                        agent.department,
                        agent.identity_id,
                        agent.workspace_id,
                        agent.parent_workspace_id
                    ],
                )?;
        }
    }
    if let Some(queue) = &repair.queue {
        // `begin_merge_queue_entry` records the rollback target directly on
        // the row (ST-7). Replay reconstructs the queue from events that
        // may precede that operational update, so carry the existing
        // `pre_merge_commit` forward instead of wiping it to NULL.
        let existing_pre_merge = {
            let mut statement =
                tx.prepare("SELECT id, pre_merge_commit FROM merge_queue WHERE session_id = ?1")?;
            statement
                .query_map(params![session_id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })?
                .collect::<Result<std::collections::HashMap<_, _>, _>>()?
        };
        tx.execute(
            "DELETE FROM merge_queue WHERE session_id = ?1",
            params![session_id],
        )?;
        for entry in queue {
            let pre_merge = entry
                .pre_merge_commit
                .clone()
                .or_else(|| existing_pre_merge.get(&entry.id).cloned().flatten());
            tx.execute(
                    "INSERT INTO merge_queue
                     (id, session_id, agent_id, agent_name, task_id, branch, commit_hash, base_commit, pre_merge_commit, status, attempt, detail, source, remote_host, remote_branch, bundle_sha256, imported_ref, verifier_approved, verifier_summary, environment_caveat, remote_test_evidence_id, remote_test_digest, remote_test_status, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
                    params![
                        entry.id,
                        entry.session_id,
                        entry.agent_id,
                        entry.agent_name,
                        entry.task_id,
                        entry.branch,
                        entry.commit,
                        entry.base_commit,
                        pre_merge,
                        entry.status,
                        entry.attempt as i64,
                        entry.detail,
                        entry.source,
                        entry.remote_host,
                        entry.remote_branch,
                        entry.bundle_sha256,
                        entry.imported_ref,
                        entry.verifier_approved.map(i64::from),
                        entry.verifier_summary,
                        entry.environment_caveat,
                        entry.remote_test_evidence_id,
                        entry.remote_test_digest,
                        entry.remote_test_status,
                        entry.created_at,
                        entry.updated_at
                    ],
                )?;
        }
    }
    if let Some(evidence) = &repair.remote_test_evidence {
        tx.execute(
            "DELETE FROM remote_test_evidence WHERE session_id = ?1",
            params![session_id],
        )?;
        for row in evidence {
            tx.execute(
                "INSERT INTO remote_test_evidence
                     (id, project_id, session_id, entry_id, profile, kind, host,
                      commit_hash, command, cwd, status, exit_code, duration_ms,
                      output_ref, output_sha256, output_bytes, output_truncated,
                      timed_out, detail, digest, environment_caveat, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                             ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)",
                params![
                    row.id,
                    row.project_id,
                    row.session_id,
                    row.entry_id,
                    row.profile,
                    row.kind,
                    row.host,
                    row.commit,
                    row.command,
                    row.cwd,
                    row.status,
                    row.exit_code,
                    row.duration_ms as i64,
                    row.output_ref,
                    row.output_sha256,
                    row.output_bytes as i64,
                    if row.output_truncated { 1 } else { 0 },
                    if row.timed_out { 1 } else { 0 },
                    row.detail,
                    row.digest,
                    row.environment_caveat,
                    row.created_at,
                ],
            )?;
        }
    }
    if let Some(memories) = &repair.memories {
        replace_session_memories_tx(tx, session_id, memories)?;
    }
    if let Some(conflicts) = &repair.memory_conflicts {
        replace_session_memory_conflicts_tx(tx, session_id, conflicts)?;
    }
    if let Some(questions) = &repair.questions {
        tx.execute(
            "DELETE FROM questions WHERE session_id = ?1",
            params![session_id],
        )?;
        for question in questions {
            tx.execute(
                "INSERT INTO questions
                     (id, session_id, agent_id, agent_name, question, options, status, answer,
                      created_at, answered_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    question.id,
                    question.session_id,
                    question.agent_id,
                    question.agent_name,
                    question.question,
                    serde_json::to_string(&question.options)?,
                    question.status,
                    question.answer,
                    question.created_at,
                    question.answered_at
                ],
            )?;
        }
    }
    if let Some(tasks) = &repair.tasks {
        tx.execute(
            "DELETE FROM plan_tasks WHERE session_id = ?1",
            params![session_id],
        )?;
        for task in tasks {
            tx.execute(
                "INSERT INTO plan_tasks
                     (session_id, plan_seq, task_id, project_id, department, title, priority,
                      status, deps, write_scope, attempts, last_error, next_attempt_at,
                      enqueued_at, started_at, finished_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                             ?14, ?15, ?16, ?17)",
                params![
                    task.session_id,
                    task.plan_seq as i64,
                    task.task_id,
                    task.project_id,
                    task.department,
                    task.title,
                    task.priority,
                    task.status,
                    serde_json::to_string(&task.deps)?,
                    serde_json::to_string(&task.write_scope)?,
                    i64::from(task.attempts),
                    task.last_error,
                    task.next_attempt_at,
                    task.enqueued_at,
                    task.started_at,
                    task.finished_at,
                    now
                ],
            )?;
        }
    }
    if let Some(steering) = &repair.steering {
        tx.execute(
            "DELETE FROM steering_messages WHERE session_id = ?1",
            params![session_id],
        )?;
        for message in steering {
            tx.execute(
                "INSERT INTO steering_messages
                     (id, session_id, agent_id, task_id, body, status, created_at, delivered_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    message.id,
                    message.session_id,
                    message.agent_id,
                    message.task_id,
                    message.body,
                    message.status,
                    message.created_at,
                    message.delivered_at
                ],
            )?;
        }
    }
    if let Some(continuations) = &repair.continuations {
        tx.execute(
            "DELETE FROM session_continuations WHERE session_id = ?1",
            params![session_id],
        )?;
        for continuation in continuations {
            insert_session_continuation_tx(tx, continuation)?;
        }
    }
    if let Some(gates) = &repair.gates {
        tx.execute(
            "DELETE FROM external_gates WHERE session_id = ?1",
            params![session_id],
        )?;
        for record in gates {
            if record.gate.session_id != session_id {
                return Err(anyhow!(
                    "replayed external gate {} does not belong to session {}",
                    record.gate.id,
                    session_id
                ));
            }
            crate::store::gate::validate_gate_record(record)?;
            crate::store::gate::insert_gate_tx(tx, record)?;
        }
    }
    if let Some(recoveries) = &repair.recoveries {
        tx.execute(
            "DELETE FROM orchestration_recoveries WHERE session_id = ?1",
            params![session_id],
        )?;
        for recovery in recoveries {
            upsert_orchestration_recovery(tx, recovery)?;
        }
    }
    if let Some(artifacts) = &repair.artifacts {
        // Preserve `artifact_versions` history and `artifact_requests`
        // idempotency rows (ST-6): both cascade from `artifacts`. Upsert the
        // current rows and only delete ids that the event stream pruned.
        let keep = artifacts
            .iter()
            .map(|artifact| artifact.id.as_str())
            .collect::<std::collections::HashSet<_>>();
        let existing_ids = {
            let mut statement = tx.prepare("SELECT id FROM artifacts WHERE session_id = ?1")?;
            statement
                .query_map(params![session_id], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        for id in existing_ids {
            if !keep.contains(id.as_str()) {
                tx.execute("DELETE FROM artifacts WHERE id = ?1", params![id])?;
            }
        }
        for artifact in artifacts {
            tx.execute(
                    "INSERT INTO artifacts
                     (id, session_id, agent_id, agent_name, task_id, name, kind, mime_type,
                      content, storage, compression, size_bytes, sha256, path, version,
                      provenance, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
                     ON CONFLICT(id) DO UPDATE SET
                        session_id = excluded.session_id,
                        agent_id = excluded.agent_id,
                        agent_name = excluded.agent_name,
                        task_id = excluded.task_id,
                        name = excluded.name,
                        kind = excluded.kind,
                        mime_type = excluded.mime_type,
                        content = excluded.content,
                        storage = excluded.storage,
                        compression = excluded.compression,
                        size_bytes = excluded.size_bytes,
                        sha256 = excluded.sha256,
                        path = excluded.path,
                        version = excluded.version,
                        provenance = excluded.provenance,
                        created_at = excluded.created_at",
                    params![
                        artifact.id,
                        artifact.session_id,
                        artifact.agent_id,
                        artifact.agent_name,
                        artifact.task_id,
                        artifact.name,
                        artifact.kind,
                        artifact.mime_type,
                        artifact.content,
                        artifact.storage,
                        artifact.compression,
                        artifact.size_bytes as i64,
                        artifact.sha256,
                        artifact.path,
                        artifact.version as i64,
                        encode_artifact_provenance(artifact.provenance.as_ref())?,
                        artifact.created_at
                    ],
                )?;
            insert_artifact_version_tx(tx, artifact)?;
        }
        reconstruct_artifact_versions_tx(tx, session_id)?;
    }
    if let Some(approvals) = &repair.approvals {
        tx.execute(
            "DELETE FROM approvals WHERE session_id = ?1",
            params![session_id],
        )?;
        for approval in approvals {
            insert_approval_tx(tx, approval)?;
        }
    }
    if let Some(runs) = &repair.runs {
        replace_run_journal_projections_tx(
            tx,
            session_id,
            runs,
            repair.run_steps.as_deref().unwrap_or(&[]),
            repair.run_checkpoints.as_deref().unwrap_or(&[]),
        )?;
    }
    if let Some(context_checkpoints) = &repair.context_checkpoints {
        replace_context_checkpoints_tx(tx, session_id, context_checkpoints)?;
    }
    if let Some(processes) = &repair.supervised_processes {
        replace_supervised_processes_tx(tx, session_id, processes)?;
    }
    if let Some(test_results) = &repair.test_results {
        tx.execute(
            "DELETE FROM test_results WHERE session_id = ?1",
            params![session_id],
        )?;
        for entry in test_results {
            insert_test_result_tx(tx, entry, "{}")?;
        }
    }
    if let Some(observations) = &repair.prompt_prefix_observations {
        let project_id: String = tx.query_row(
            "SELECT project_id FROM sessions WHERE id = ?1",
            params![session_id],
            |row| row.get(0),
        )?;
        replace_prompt_prefix_observations_tx(tx, &project_id, session_id, observations)?;
    }
    if let Some(instructions) = &repair.instructions {
        crate::store::cache::delete_instruction_states_for_session_tx(tx, session_id)?;
        for row in instructions {
            if row.session_id != session_id
                && !row.session_id.starts_with(&format!("{session_id}#"))
            {
                return Err(anyhow!(
                    "replayed instruction state {} does not belong to session {}",
                    row.session_id,
                    session_id
                ));
            }
            tx.execute(
                "INSERT INTO session_instruction_state
                     (session_id, key, hash, ordinal, tail, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(session_id, key) DO UPDATE SET
                        hash = excluded.hash,
                        ordinal = excluded.ordinal,
                        tail = excluded.tail,
                        updated_at = excluded.updated_at",
                params![
                    row.session_id,
                    row.key,
                    row.hash,
                    row.ordinal as i64,
                    if row.tail { 1 } else { 0 },
                    row.updated_at
                ],
            )?;
        }
    }
    if let Some(contracts) = &repair.contracts {
        tx.execute(
            "DELETE FROM contracts WHERE session_id = ?1",
            params![session_id],
        )?;
        for row in contracts {
            if row.session_id != session_id {
                return Err(anyhow!(
                    "replayed contract {} does not belong to session {}",
                    row.contract_id,
                    session_id
                ));
            }
            tx.execute(
                "INSERT INTO contracts
                     (contract_id, project_id, session_id, task_id, plan_revision, role,
                      hash, source_hash, contract, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    row.contract_id,
                    row.project_id,
                    row.session_id,
                    row.task_id,
                    row.plan_revision as i64,
                    row.role,
                    row.hash,
                    row.source_hash,
                    row.contract,
                    row.created_at
                ],
            )?;
        }
    }
    if let Some(usage) = &repair.contract_usage {
        tx.execute(
            "DELETE FROM contract_usage WHERE session_id = ?1",
            params![session_id],
        )?;
        for row in usage {
            if row.session_id != session_id {
                return Err(anyhow!(
                    "replayed contract usage {} does not belong to session {}",
                    row.contract_id,
                    session_id
                ));
            }
            tx.execute(
                "INSERT INTO contract_usage
                     (contract_id, project_id, session_id, task_id, writes, bytes,
                      commits, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    row.contract_id,
                    row.project_id,
                    row.session_id,
                    row.task_id,
                    row.writes as i64,
                    row.bytes as i64,
                    row.commits as i64,
                    row.updated_at
                ],
            )?;
        }
    }
    if let Some(effects) = &repair.effects {
        tx.execute(
            "DELETE FROM effect_receipts WHERE session_id = ?1",
            params![session_id],
        )?;
        for row in effects {
            if row.session_id != session_id {
                return Err(anyhow!(
                    "replayed effect receipt {} does not belong to session {}",
                    row.id,
                    session_id
                ));
            }
            validate_effect_receipt(row)?;
            insert_effect_tx(tx, row)?;
        }
    }
    if let Some(progress) = &repair.progress {
        tx.execute(
            "DELETE FROM progress_rounds WHERE session_id = ?1",
            params![session_id],
        )?;
        for (plan_revision, round) in progress {
            tx.execute(
                "INSERT INTO progress_rounds
                     (session_id, plan_revision, round_id, agent_id, agent_name, task_id,
                      satisfied_json, in_loop_json, progressing_json, blockers_json,
                      next_task, instruction, evidence_json, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    session_id,
                    *plan_revision as i64,
                    round.round_id,
                    round.agent_id,
                    round.agent_name,
                    round.task_id,
                    serde_json::to_string(&round.satisfied)?,
                    serde_json::to_string(&round.in_loop)?,
                    serde_json::to_string(&round.progressing)?,
                    serde_json::to_string(&round.blockers)?,
                    round.next_task,
                    round.instruction,
                    serde_json::to_string(&round.evidence)?,
                    round.created_at.clone().unwrap_or_else(now_rfc3339),
                ],
            )?;
        }
    }
    Ok(())
}

/// Rebuild any missing historical artifact versions from the session's
/// artifact lifecycle events. Current rows were already inserted from the
/// replayed artifact projection; `ON CONFLICT DO NOTHING` guarantees this
/// never overwrites an existing version row.
fn reconstruct_artifact_versions_tx(tx: &Transaction<'_>, session_id: &str) -> Result<()> {
    let rows = {
        let mut statement = tx.prepare(
            "SELECT type, payload, created_at FROM events
             WHERE session_id = ?1
               AND type IN ('artifact.published', 'artifact.version_published', 'artifact.version_restored')
             ORDER BY seq ASC",
        )?;
        statement
            .query_map(params![session_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    for (kind, payload, created_at) in rows {
        let payload: serde_json::Value = serde_json::from_str(&payload).with_context(|| {
            format!("malformed {kind} event payload while repairing artifacts for {session_id}")
        })?;
        let Some(artifact_id) = payload
            .get("artifact_id")
            .and_then(serde_json::Value::as_str)
        else {
            continue;
        };
        let version = payload
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(1)
            .clamp(1, u32::MAX as u64);
        let provenance = payload
            .get("provenance")
            .filter(|value| !value.is_null())
            .and_then(|value| {
                serde_json::from_value::<vp_protocol::types::ArtifactProvenance>(value.clone()).ok()
            });
        let provenance = encode_artifact_provenance(provenance.as_ref())?;
        tx.execute(
            "INSERT INTO artifact_versions
             (artifact_id, version, name, kind, mime_type, content, storage, compression,
              size_bytes, sha256, path, created_at, provenance)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(artifact_id, version) DO NOTHING",
            params![
                artifact_id,
                version as i64,
                payload
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unknown"),
                payload
                    .get("kind")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unknown"),
                payload
                    .get("mime_type")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(""),
                payload
                    .get("content")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(""),
                payload
                    .get("storage")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("inline"),
                payload
                    .get("compression")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("none"),
                payload
                    .get("size_bytes")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0) as i64,
                payload
                    .get("sha256")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(""),
                payload.get("path").and_then(serde_json::Value::as_str),
                created_at,
                provenance,
            ],
        )?;
    }
    Ok(())
}
