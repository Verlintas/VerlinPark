use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde::Serialize;
use vp_protocol::types::{AgentMemoryEvent, Event, Session};
use vp_store::store::identity_memory::{MemoryErasureTombstone, load_memory_erasure_tombstones};
use vp_store::{ProjectManifestSnapshot, Store};

use crate::Engine;

#[derive(Debug, Clone, Serialize)]
pub struct RebuildReport {
    pub dry_run: bool,
    pub projects: usize,
    pub sessions: usize,
    pub events: usize,
    pub receipts: u64,
    pub imported_bundles: u64,
    pub skipped: Vec<String>,
    pub backup: Option<String>,
}

/// Rebuild the metadata database from the project manifest and per-session
/// event mirrors. Worktrees, branches, and artifact blobs are intentionally
/// left on disk; sessions can be reattached with `rehydrate`/`ensure_worktree`.
pub async fn rebuild_database(data_dir: &Path, dry_run: bool) -> Result<RebuildReport> {
    let mut snapshots = vp_store::read_project_manifest(data_dir)?;
    if snapshots.is_empty() {
        anyhow::bail!(
            "project manifest is empty or missing; start the daemon once to write projects.jsonl"
        );
    }
    // ST-2: apply the content-free erasure ledger to the manifest snapshot so
    // a stale manifest (or one written before erasure) cannot resurrect erased
    // memory rows/events.
    let has_erasures = apply_memory_erasure_tombstones(data_dir, &mut snapshots)?;
    let projects = snapshots
        .iter()
        .map(|snapshot| snapshot.project.id.clone())
        .collect::<std::collections::HashSet<_>>();
    let sessions_dir = data_dir.join("sessions");
    let mut directory_ids = Vec::new();
    if sessions_dir.is_dir() {
        for entry in std::fs::read_dir(&sessions_dir)
            .with_context(|| format!("reading {}", sessions_dir.display()))?
        {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            directory_ids.push(entry.file_name().to_string_lossy().to_string());
        }
        directory_ids.sort();
    }
    // ST-10: read and validate one session mirror at a time. Only the parsed
    // session metadata is retained between passes; a malformed line quarantines
    // that session (with path/line context in `skipped`) instead of aborting
    // recovery for every other session.
    let mut prepared = Vec::new();
    let mut skipped = Vec::new();
    let mut events = 0usize;
    for directory_id in directory_ids {
        let mirror_path = sessions_dir.join(&directory_id).join("events.jsonl");
        if !mirror_path.is_file() {
            skipped.push(format!("{directory_id}: no session.created event"));
            continue;
        }
        let mirror = match read_mirror_events(&mirror_path, &directory_id) {
            Ok(events) => events,
            Err(error) => {
                skipped.push(format!("{directory_id}: {error:#}"));
                continue;
            }
        };
        let Some(created) = mirror.iter().find(|event| event.kind == "session.created") else {
            skipped.push(format!("{directory_id}: no session.created event"));
            continue;
        };
        let Some(session) = session_from_created(created) else {
            skipped.push(format!("{directory_id}: malformed session.created event"));
            continue;
        };
        if session.id != directory_id {
            skipped.push(format!(
                "{directory_id}: session.created id {} does not match directory",
                session.id
            ));
            continue;
        }
        if !projects.contains(&session.project_id) {
            skipped.push(format!(
                "{directory_id}: project {} is not in the manifest",
                session.project_id
            ));
            continue;
        }
        events += mirror.len();
        prepared.push(PreparedSession {
            session,
            mirror_path,
        });
    }

    let report = RebuildReport {
        dry_run,
        projects: snapshots.len(),
        sessions: prepared.len(),
        events,
        receipts: 0,
        imported_bundles: 0,
        skipped: skipped.clone(),
        backup: None,
    };
    if dry_run {
        return Ok(report);
    }

    // Backfill/verify receipt evidence before moving the database. An existing
    // database that cannot be opened must fail closed rather than silently
    // skipping receipt-mirror verification (ST-20).
    {
        let receipt_store = Store::open(data_dir).context(
            "opening the existing database to verify the CUSTOS receipt mirror before rebuild",
        )?;
        let status = receipt_store.reconcile_custos_receipt_mirror()?;
        if !status.mirror_valid {
            anyhow::bail!(
                "CUSTOS receipt mirror is invalid; refusing to rebuild: {:?}",
                status.issues
            );
        }
    }

    let backup = backup_database(data_dir)?;
    let result: Result<(usize, u64, u64, Vec<String>)> = async {
        let store = Store::open(data_dir)?;
        for snapshot in &snapshots {
            store.insert_project_snapshot(&snapshot.project)?;
            store.set_shell_policy(&snapshot.project.id, &snapshot.shell_policy)?;
            let contract_policy = snapshot.contract_policy.normalized().map_err(|error| {
                anyhow::anyhow!(
                    "contract policy for project {} is invalid: {error}",
                    snapshot.project.id
                )
            })?;
            store.set_contract_policy(&snapshot.project.id, &contract_policy)?;
            let identity_policy = snapshot
                .agent_identity_policy
                .normalized()
                .map_err(|error| {
                    anyhow::anyhow!(
                        "agent identity policy for project {} is invalid: {error}",
                        snapshot.project.id
                    )
                })?;
            store.set_agent_identity_policy(&snapshot.project.id, &identity_policy)?;
            if snapshot.agent_identity_events.is_empty() {
                // Forward compatibility for a manifest written before the
                // event stream existed. No synthetic events are created.
                for identity in &snapshot.agent_identities {
                    if identity.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "agent identity {} belongs to another project in the manifest",
                            identity.id
                        );
                    }
                    store.insert_agent_identity_snapshot(identity)?;
                }
            } else {
                let expected =
                    crate::identity::identities_from_events(&snapshot.agent_identity_events)?;
                if expected
                    .iter()
                    .any(|identity| identity.project_id != snapshot.project.id)
                {
                    anyhow::bail!("agent identity replay produced a row for another project");
                }
                for event in &snapshot.agent_identity_events {
                    if event.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "agent identity event {}:{} belongs to another project in the manifest",
                            event.identity_id,
                            event.seq
                        );
                    }
                    store.insert_agent_identity_event_snapshot(event)?;
                }
                store.replace_agent_identity_projection(&snapshot.project.id, &expected)?;
            }
            if snapshot.agent_coordination_events.is_empty() {
                // Forward compatibility for a manifest written before S2. No
                // synthetic events are created.
                for assignment in &snapshot.session_agent_assignments {
                    if assignment.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "assignment {}:{} belongs to another project in the manifest",
                            assignment.session_id,
                            assignment.identity_id
                        );
                    }
                    store.insert_session_agent_assignment_snapshot(assignment)?;
                }
                for message in &snapshot.agent_inbox {
                    if message.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "inbox message {} belongs to another project in the manifest",
                            message.id
                        );
                    }
                    store.insert_agent_inbox_snapshot(message)?;
                }
            } else {
                for event in &snapshot.agent_coordination_events {
                    if event.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "coordination event {} belongs to another project in the manifest",
                            event.id
                        );
                    }
                    store.insert_agent_coordination_event_snapshot(event)?;
                }
                let (assignments, inbox) =
                    crate::coordination::project_from_events(&snapshot.agent_coordination_events)?;
                for assignment in &assignments {
                    if assignment.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "coordination replay produced an assignment for another project"
                        );
                    }
                }
                for message in &inbox {
                    if message.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "coordination replay produced an inbox row for another project"
                        );
                    }
                }
                store.replace_agent_coordination_projection(
                    &snapshot.project.id,
                    &assignments,
                    &inbox,
                )?;
            }
            if snapshot.agent_workspace_events.is_empty() {
                // Forward compatibility for a manifest written before S4. No
                // synthetic events are created.
                for workspace in &snapshot.agent_workspaces {
                    if workspace.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "workspace {} belongs to another project in the manifest",
                            workspace.id
                        );
                    }
                    store.insert_agent_workspace_snapshot(workspace)?;
                }
                for binding in &snapshot.session_worker_workspaces {
                    store.insert_session_worker_workspace_snapshot(binding)?;
                }
            } else {
                for event in &snapshot.agent_workspace_events {
                    if event.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "workspace event {} belongs to another project in the manifest",
                            event.id
                        );
                    }
                    store.insert_agent_workspace_event_snapshot(event)?;
                }
                let projection =
                    crate::agent_workspace::project_from_events(&snapshot.agent_workspace_events)?;
                if projection
                    .workspaces
                    .iter()
                    .any(|workspace| workspace.project_id != snapshot.project.id)
                {
                    anyhow::bail!("workspace replay produced a row for another project");
                }
                store.replace_agent_workspace_projection(
                    &snapshot.project.id,
                    &projection.workspaces,
                    &projection.sessions,
                )?;
            }
            if snapshot.agent_memory_events.is_empty() {
                // Forward compatibility for a manifest written before S5. No
                // synthetic events are created.
                for memory in &snapshot.agent_memories {
                    if memory.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "agent memory {} belongs to another project in the manifest",
                            memory.id
                        );
                    }
                    store.insert_agent_memory_snapshot(memory)?;
                }
            } else {
                for event in &snapshot.agent_memory_events {
                    if event.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "agent memory event {} belongs to another project in the manifest",
                            event.id
                        );
                    }
                    store.insert_agent_memory_event_snapshot(event)?;
                }
                let expected =
                    crate::identity_memory::memories_from_events(&snapshot.agent_memory_events)?;
                if expected
                    .iter()
                    .any(|memory| memory.project_id != snapshot.project.id)
                {
                    anyhow::bail!("agent memory replay produced a row for another project");
                }
                let projection = if snapshot.agent_memories.is_empty() {
                    expected
                } else {
                    let mismatches = crate::identity_memory::compare_memory_projection(
                        &expected,
                        &snapshot.agent_memories,
                    );
                    if !mismatches.is_empty() {
                        anyhow::bail!(
                            "agent memory manifest projection does not match its event stream: {}",
                            mismatches.join("; ")
                        );
                    }
                    // Preserve archive provenance markers. The comparison above
                    // treats `origin` as storage metadata, not lifecycle state.
                    snapshot.agent_memories.clone()
                };
                store.replace_agent_memory_projection(&snapshot.project.id, &projection)?;
            }
            vp_store::store::employment::set_retirement_policy(
                &store,
                &snapshot.project.id,
                &snapshot.agent_retirement_policy,
            )
            .map_err(|error| {
                anyhow::anyhow!(
                    "retirement policy for project {} is invalid: {error}",
                    snapshot.project.id
                )
            })?;
            if snapshot.agent_employment_events.is_empty() {
                // Forward compatibility for a manifest written before S6. No
                // synthetic employment decisions are invented.
                for request in &snapshot.agent_hire_requests {
                    if request.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "hire request {} belongs to another project in the manifest",
                            request.id
                        );
                    }
                    vp_store::store::employment::insert_hire_request_snapshot(&store, request)?;
                }
                for proposal in &snapshot.agent_retirement_proposals {
                    if proposal.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "retirement proposal {} belongs to another project in the manifest",
                            proposal.id
                        );
                    }
                    vp_store::store::employment::insert_retirement_proposal_snapshot(
                        &store, proposal,
                    )?;
                }
                for row in &snapshot.agent_performance {
                    if row.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "performance row {} belongs to another project in the manifest",
                            row.identity_id
                        );
                    }
                    vp_store::store::employment::insert_agent_performance_snapshot(&store, row)?;
                }
            } else {
                for event in &snapshot.agent_employment_events {
                    if event.project_id != snapshot.project.id {
                        anyhow::bail!(
                            "employment event {} belongs to another project in the manifest",
                            event.id
                        );
                    }
                    vp_store::store::employment::insert_employment_event_snapshot(&store, event)?;
                }
                vp_store::store::employment::rebuild_employment_projections(
                    &store,
                    &snapshot.project.id,
                )?;
            }
            for record in &snapshot.team_templates {
                if record.id.trim().is_empty() || record.template.template_id != record.id {
                    anyhow::bail!(
                        "team template {} body id does not match its record",
                        record.id
                    );
                }
                let recomputed =
                    vp_protocol::types::compute_team_template_hash(&record.template).map_err(
                        |error| {
                            anyhow::anyhow!(
                                "team template {} cannot be hashed: {error}",
                                record.id
                            )
                        },
                    )?;
                if record.template.content_hash != record.content_hash
                    || record.content_hash != recomputed
                    || record.template.name != record.name
                    || record.template.version != record.version
                    || record.template.schema_version != record.schema_version
                {
                    anyhow::bail!(
                        "team template {} metadata does not match its portable body or recomputed hash",
                        record.id
                    );
                }
                if record.template.schema_version
                    != vp_protocol::types::TEAM_TEMPLATE_SCHEMA_VERSION
                {
                    anyhow::bail!(
                        "team template {} has an unsupported schema",
                        record.id
                    );
                }
                crate::team_template::validate_team_template_shape(&record.template)?;
                vp_store::store::team_template::insert_team_template_snapshot(&store, record)?;
            }
            for link in &snapshot.project_team_templates {
                if link.project_id != snapshot.project.id {
                    anyhow::bail!(
                        "team template link {} belongs to another project in the manifest",
                        link.template_id
                    );
                }
                vp_store::store::team_template::insert_project_team_template_snapshot(
                    &store, link,
                )?;
            }
            for event in &snapshot.team_template_events {
                if event.project_id != snapshot.project.id {
                    anyhow::bail!(
                        "team template event {} belongs to another project in the manifest",
                        event.id
                    );
                }
                vp_store::store::team_template::insert_team_template_event_snapshot(&store, event)?;
            }
            let effect_policy = snapshot.effect_policy.normalized().map_err(|error| {
                anyhow::anyhow!(
                    "effect policy for project {} is invalid: {error}",
                    snapshot.project.id
                )
            })?;
            store.set_effect_policy(&snapshot.project.id, &effect_policy)?;
            store.set_gate_policy(&snapshot.project.id, &snapshot.gate_policy)?;
            let otel_policy = snapshot.otel_policy.normalized().map_err(|error| {
                anyhow::anyhow!(
                    "otel policy for project {} is invalid: {error}",
                    snapshot.project.id
                )
            })?;
            store.set_otel_policy(&snapshot.project.id, &otel_policy)?;
            for policy_snapshot in &snapshot.policy_snapshots {
                if policy_snapshot.project_id != snapshot.project.id {
                    anyhow::bail!(
                        "policy snapshot {} belongs to another project in the manifest",
                        policy_snapshot.hash
                    );
                }
                store.insert_policy_snapshot_snapshot(policy_snapshot)?;
            }
            store.replace_mcp_tool_pins(&snapshot.project.id, &snapshot.mcp_tool_pins)?;
            store.set_cache_policy(&snapshot.project.id, &snapshot.cache_policy)?;
            store.set_execution_host(&snapshot.project.id, &snapshot.execution_host)?;
            store.set_remote_integration_policy(
                &snapshot.project.id,
                &snapshot.remote_integration_policy,
            )?;
            store.set_remote_test_policy(&snapshot.project.id, &snapshot.remote_test_policy)?;
            for record in &snapshot.remote_bootstrap_records {
                store.upsert_remote_bootstrap_record(record)?;
            }
            store.set_integration_policy(&snapshot.project.id, &snapshot.integration_policy)?;
            store.set_gui_policy(&snapshot.project.id, &snapshot.gui_policy)?;
            store.set_artifact_policy(&snapshot.project.id, &snapshot.artifact_policy)?;
            crate::tool_output::validate_tool_output_policy(&snapshot.tool_output_policy)
                .with_context(|| {
                    format!(
                        "tool-output policy for project {} is invalid",
                        snapshot.project.id
                    )
                })?;
            store.set_tool_output_policy(&snapshot.project.id, &snapshot.tool_output_policy)?;
            let test_cache_policy = snapshot.test_cache_policy.clone().normalized();
            if let Err(message) = test_cache_policy.validate() {
                anyhow::bail!(
                    "test-cache policy for project {} is invalid: {message}",
                    snapshot.project.id
                );
            }
            store.set_test_cache_policy(&snapshot.project.id, &test_cache_policy)?;
            store.set_mailbox_policy(&snapshot.project.id, &snapshot.mailbox_policy)?;
            store.set_worktree_policy(&snapshot.project.id, &snapshot.worktree_policy)?;
            store.set_checkpoint_policy(&snapshot.project.id, &snapshot.checkpoint_policy)?;
            store.set_context_checkpoint_policy(
                &snapshot.project.id,
                &snapshot.context_checkpoint_policy,
            )?;
            store.set_process_policy(&snapshot.project.id, &snapshot.process_policy)?;
            store.set_preemption_policy(&snapshot.project.id, &snapshot.preemption_policy)?;
            snapshot.auto_budget_policy.validate().map_err(|error| {
                anyhow::anyhow!(
                    "auto-budget policy for project {} is invalid: {error}",
                    snapshot.project.id
                )
            })?;
            store.set_project_auto_budget_policy_snapshot(
                &snapshot.project.id,
                &snapshot.auto_budget_policy,
            )?;
            for event in &snapshot.project_auto_budget_events {
                if event.project_id != snapshot.project.id {
                    anyhow::bail!(
                        "project auto-budget event {} belongs to another project in the manifest",
                        event.id
                    );
                }
                store.insert_project_auto_budget_event_snapshot(event)?;
            }
            store.set_project_budget(&snapshot.project.id, &snapshot.budget)?;
            store
                .set_task_scheduler_policy(&snapshot.project.id, &snapshot.task_scheduler_policy)?;
            store.set_scaling_policy(&snapshot.project.id, &snapshot.scaling_policy)?;
            store.set_session_run_policy(&snapshot.project.id, &snapshot.session_run_policy)?;
            if let Some(run_policy) = &snapshot.run_policy {
                run_policy.validate().map_err(|error| {
                    anyhow::anyhow!(
                        "run policy for project {} is invalid: {error}",
                        snapshot.project.id
                    )
                })?;
                store.set_project_run_policy(&snapshot.project.id, run_policy)?;
            }
            if let Some(custos_policy) = &snapshot.custos_policy {
                custos_policy.validate().map_err(|error| {
                    anyhow::anyhow!(
                        "CUSTOS policy for project {} is invalid: {error}",
                        snapshot.project.id
                    )
                })?;
                store.set_project_custos_policy(&snapshot.project.id, custos_policy)?;
            }
            store.set_memory_policy(&snapshot.project.id, &snapshot.memory_policy)?;
            crate::source_embedding::validate_source_embedding_policy(
                &snapshot.source_embedding_policy,
            )
            .with_context(|| {
                format!(
                    "source embedding policy for project {} is invalid",
                    snapshot.project.id
                )
            })?;
            store.set_source_embedding_policy(
                &snapshot.project.id,
                &snapshot.source_embedding_policy,
            )?;
            let mut source_retrieval_policy = snapshot.source_retrieval_policy.clone();
            crate::source_retrieval::normalize_source_retrieval_policy(
                &mut source_retrieval_policy,
            );
            crate::source_retrieval::validate_source_retrieval_policy(&source_retrieval_policy)
                .with_context(|| {
                    format!(
                        "source retrieval policy for project {} is invalid",
                        snapshot.project.id
                    )
                })?;
            store.set_source_retrieval_policy(&snapshot.project.id, &source_retrieval_policy)?;
            store.set_orchestration_policy(&snapshot.project.id, &snapshot.orchestration_policy)?;
            store.set_critical_path_policy(&snapshot.project.id, &snapshot.critical_path_policy)?;
            if snapshot.approval_grants.iter().any(|grant| {
                grant.project_id != snapshot.project.id || grant.tool.trim().is_empty()
                    || grant.tool.len() > 120 || grant.path_prefix.trim().is_empty()
                    || grant.path_prefix.len() > 1_000 || grant.path_prefix.starts_with('/')
                    || grant.path_prefix.contains("..") || grant.path_prefix.contains(['$', '~', ':'])
            }) { anyhow::bail!("invalid approval grant in project manifest"); }
            if snapshot.approval_templates.len() > crate::approvals::MAX_APPROVAL_TEMPLATES { anyhow::bail!("approval template count exceeds rebuild limit"); }
            let mut names = HashSet::new();
            for template in &snapshot.approval_templates {
                let action = crate::approvals::ApprovalTemplateAction::parse(&template.action)?;
                crate::approvals::validate_tool_pattern(&template.tool_pattern)?;
                crate::approvals::validate_risk_levels(&template.risk_levels, action)?;
                crate::approvals::validate_path_globs(&template.path_globs)?;
                // Expiry is a normal persisted lifecycle state. Rebuild validates
                // timestamp shape and the bounded lifetime, but must preserve an
                // already-expired template so it remains inspectable and simply
                // cannot match at runtime.
                if let Some(expires_at) = template.expires_at.as_deref() {
                    let parsed = time::OffsetDateTime::parse(
                        expires_at,
                        &time::format_description::well_known::Rfc3339,
                    )
                    .map_err(|_| anyhow!("expires_at must be an RFC3339 timestamp"))?;
                    if parsed - time::OffsetDateTime::now_utc()
                        > time::Duration::seconds(crate::approvals::MAX_TEMPLATE_LIFETIME_SECS)
                    {
                        anyhow::bail!("template expiry must be at most 366 days in the future");
                    }
                }
                crate::approvals::validate_max_uses(template.max_uses)?;
                if template.project_id != snapshot.project.id || !names.insert(template.name.to_ascii_lowercase()) || template.used_count > template.max_uses.unwrap_or(u32::MAX) { anyhow::bail!("invalid approval template in project manifest"); }
            }
            store.restore_approval_grants(&snapshot.project.id, &snapshot.approval_grants)?;
            store.restore_approval_templates(&snapshot.project.id, &snapshot.approval_templates)?;
            store.set_attention_policy(&snapshot.project.id, &snapshot.attention_policy)?;
            store.restore_approval_audit(&snapshot.project.id, &snapshot.approval_audit)?;
            for skill in &snapshot.skills {
                store.insert_skill(skill)?;
            }
            for task in &snapshot.intake_tasks {
                let mut task = task.clone();
                if matches!(task.status.as_str(), "dispatching" | "running") {
                    task.status = "failed".to_string();
                    task.last_error = Some(
                        "rebuilt from the project manifest after a daemon restart".to_string(),
                    );
                    task.next_attempt_at = None;
                }
                store.insert_intake_task_snapshot(&task)?;
            }
            for program in &snapshot.programs {
                store.insert_program_snapshot(program)?;
            }
            for milestone in &snapshot.program_milestones {
                store.insert_program_milestone_snapshot(milestone)?;
            }
            for event in &snapshot.program_events {
                store.insert_program_event_snapshot(event)?;
            }
            for program in &snapshot.programs {
                store.rebuild_program_session_links(&program.id)?;
            }
        }
        let engine = Engine::new(store);
        match engine.restore_sources_from_disk().await {
            Ok(restored) if restored > 0 => {
                tracing::info!(restored, "restored project knowledge sources from disk");
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "failed to restore project knowledge sources");
            }
        }
        let mut sessions = 0usize;
        let mut skipped = skipped.clone();
        for prepared in &prepared {
            let session = &prepared.session;
            // Re-validate this one mirror just before inserting so a corrupt or
            // concurrently changed mirror cannot create a ghost session row.
            if let Err(error) = read_mirror_events(&prepared.mirror_path, &session.id) {
                skipped.push(format!("{}: rebuild skipped: {error:#}", session.id));
                continue;
            }
            engine.store().insert_session_snapshot(session)?;
            match engine.restore_session_log(&session.id).await {
                Ok(_) => sessions += 1,
                Err(error) => {
                    skipped.push(format!("{}: rebuild failed: {error:#}", session.id));
                    if let Err(cleanup_error) = engine.store().delete_session_snapshot(&session.id)
                    {
                        skipped.push(format!(
                            "{}: failed to remove incomplete session snapshot: {cleanup_error:#}",
                            session.id
                        ));
                    }
                }
            }
        }
        // The performance ledger is derived from restored task/usage/Verifier/
        // diagnosis evidence. Rebuild it after sessions so a manifest snapshot
        // can never become the source of truth.
        for project_id in &projects {
            if let Err(error) = engine
                .rebuild_agent_performance_projection(project_id)
                .await
            {
                skipped.push(format!("{project_id}: performance rebuild failed: {error}"));
            }
        }
        let receipts = engine.store().replay_custos_receipt_mirror()?;
        let imported_bundles = engine.store().restore_imported_custos_receipt_bundles()?;
        if has_erasures {
            // The manifest that was on disk may still have been a stale
            // pre-erasure snapshot; rewrite it without preserving `.prev` so
            // erased content cannot survive in the backup copy either.
            let manifest_store = engine.store().clone();
            tokio::task::spawn_blocking(move || {
                manifest_store.record_project_manifest_after_erasure()
            })
            .await??;
        } else {
            engine.record_project_manifest().await?;
        }
        Ok((sessions, receipts, imported_bundles, skipped))
    }
    .await;
    let (sessions, receipts, imported_bundles, skipped) = match result {
        Ok(result) => result,
        Err(error) => {
            if let Some(backup) = &backup
                && let Err(restore) = restore_backup(data_dir, backup)
            {
                tracing::error!(%restore, "failed to restore the pre-rebuild database");
                return Err(error).context(format!(
                    "database rebuild failed and restoring the previous database from {} also failed: {restore:#}",
                    backup.display()
                ));
            }
            return Err(error.context("database rebuild failed; restored the previous database"));
        }
    };
    Ok(RebuildReport {
        sessions,
        receipts,
        imported_bundles,
        skipped,
        backup: backup.map(|path| path.to_string_lossy().to_string()),
        ..report
    })
}

fn session_from_created(event: &Event) -> Option<Session> {
    let payload = event.payload.as_object()?;
    Some(Session {
        id: event.session_id.clone(),
        project_id: payload.get("project_id")?.as_str()?.to_string(),
        goal: payload.get("goal")?.as_str()?.to_string(),
        status: "draft".to_string(),
        priority: payload
            .get("priority")
            .and_then(serde_json::Value::as_i64)
            .and_then(|value| i32::try_from(value).ok())
            .unwrap_or(0),
        worktree: payload
            .get("worktree")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        branch: payload
            .get("branch")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        token_budget: payload
            .get("token_budget")
            .and_then(serde_json::Value::as_u64),
        cost_budget_usd: payload
            .get("cost_budget_usd")
            .and_then(serde_json::Value::as_f64),
        time_budget_secs: payload
            .get("time_budget_secs")
            .and_then(serde_json::Value::as_u64),
        unlimited: payload
            .get("unlimited")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        cost_spent_usd: 0.0,
        base_commit: payload
            .get("base_commit")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        tokens_in: 0,
        tokens_out: 0,
        prompt_layout: payload
            .get("prompt_layout")
            .and_then(serde_json::Value::as_u64)
            .map(|value| value as u32)
            .unwrap_or(2),
        created_at: payload
            .get("created_at")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&event.created_at)
            .to_string(),
    })
}

struct PreparedSession {
    session: Session,
    mirror_path: PathBuf,
}

fn read_mirror_events(path: &Path, directory_id: &str) -> Result<Vec<Event>> {
    let marker = path.with_file_name("events.jsonl.error");
    match std::fs::symlink_metadata(&marker) {
        Ok(_) => anyhow::bail!(
            "event mirror {} has an unresolved append failure marker",
            path.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).with_context(|| format!("checking {}", marker.display())),
    }
    let file = std::fs::File::open(path)
        .with_context(|| format!("opening event mirror {}", path.display()))?;
    let mut events = Vec::new();
    for (index, line) in std::io::BufReader::new(file).lines().enumerate() {
        let line_number = index + 1;
        let line = line.with_context(|| {
            format!("reading event mirror {} line {line_number}", path.display())
        })?;
        if line.trim().is_empty() {
            continue;
        }
        let event: Event = serde_json::from_str(&line).with_context(|| {
            format!(
                "parsing event mirror {} line {line_number}; the mirror may be truncated or corrupt",
                path.display()
            )
        })?;
        if event.session_id != directory_id {
            anyhow::bail!(
                "event mirror {} line {line_number} belongs to session {}, not {directory_id}",
                path.display(),
                event.session_id
            );
        }
        events.push(event);
    }
    // Concurrent writers can order mirror lines differently from SQLite seq;
    // normalize and reject duplicate/zero sequence corruption with context.
    events.sort_by_key(|event| event.seq);
    let mut previous_seq = 0u64;
    for event in &events {
        if event.seq == 0 || event.seq <= previous_seq {
            anyhow::bail!(
                "event mirror {} has invalid sequence {} after {} (duplicate or zero seq); the mirror is corrupt",
                path.display(),
                event.seq,
                previous_seq
            );
        }
        previous_seq = event.seq;
    }
    Ok(events)
}

fn memory_event_memory_id(payload: &serde_json::Value) -> Option<&str> {
    payload
        .get("memory_id")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            payload
                .get("memory")
                .and_then(|memory| memory.get("id"))
                .and_then(serde_json::Value::as_str)
        })
}

fn apply_memory_erasure_tombstones(
    data_dir: &Path,
    snapshots: &mut [ProjectManifestSnapshot],
) -> Result<bool> {
    let tombstones = load_memory_erasure_tombstones(data_dir)?;
    if tombstones.is_empty() {
        return Ok(false);
    }
    let mut by_project: HashMap<String, Vec<MemoryErasureTombstone>> = HashMap::new();
    for tombstone in tombstones {
        by_project
            .entry(tombstone.project_id.clone())
            .or_default()
            .push(tombstone);
    }
    for snapshot in snapshots.iter_mut() {
        let Some(rows) = by_project.get(&snapshot.project.id) else {
            continue;
        };
        let erased: HashSet<&str> = rows.iter().map(|row| row.memory_id.as_str()).collect();
        snapshot
            .agent_memories
            .retain(|memory| !erased.contains(memory.id.as_str()));
        snapshot.agent_memory_events.retain(|event| {
            if event.kind == vp_protocol::types::AGENT_MEMORY_ERASED_EVENT {
                // Content-free tombstones are always safe to keep.
                return true;
            }
            memory_event_memory_id(&event.payload)
                .is_none_or(|memory_id| !erased.contains(memory_id))
        });
        let mut next_seq = snapshot
            .agent_memory_events
            .iter()
            .map(|event| event.seq)
            .max()
            .unwrap_or(0)
            + 1;
        for row in rows {
            let has_tombstone = snapshot.agent_memory_events.iter().any(|event| {
                event.kind == vp_protocol::types::AGENT_MEMORY_ERASED_EVENT
                    && event
                        .payload
                        .get("memory_id")
                        .and_then(serde_json::Value::as_str)
                        == Some(row.memory_id.as_str())
            });
            if has_tombstone {
                continue;
            }
            snapshot.agent_memory_events.push(AgentMemoryEvent {
                id: format!("mev-erased-{}", uuid::Uuid::new_v4().simple()),
                project_id: snapshot.project.id.clone(),
                seq: next_seq,
                kind: vp_protocol::types::AGENT_MEMORY_ERASED_EVENT.to_string(),
                payload: serde_json::json!({
                    "memory_id": row.memory_id,
                    "content_hash": row.content_hash,
                    "erased_at": row.erased_at,
                    "reason": "erasure ledger replay",
                }),
                created_at: row.erased_at.clone(),
            });
            next_seq += 1;
        }
        snapshot.agent_memory_events.sort_by_key(|event| event.seq);
    }
    Ok(true)
}

fn backup_database(data_dir: &Path) -> Result<Option<PathBuf>> {
    let database = data_dir.join("verlinpark.db");
    if !database.is_file() {
        return Ok(None);
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|error| anyhow!("reading rebuild backup timestamp: {error}"))?;
    let backup = data_dir.join(format!("verlinpark.db.pre-rebuild-{stamp}"));
    if backup.exists() {
        return Err(anyhow!(
            "refusing to overwrite existing rebuild backup {}",
            backup.display()
        ));
    }
    std::fs::rename(&database, &backup)
        .with_context(|| format!("moving {} to {}", database.display(), backup.display()))?;
    for suffix in ["-wal", "-shm"] {
        let source = PathBuf::from(format!("{}{suffix}", database.display()));
        if source.is_file() {
            let target = PathBuf::from(format!("{}{suffix}", backup.display()));
            if let Err(error) = std::fs::rename(&source, &target) {
                // A database without its WAL/SHM sidecars is not a complete
                // backup. Roll back whatever was already moved and surface a
                // rollback failure instead of swallowing it (QC-1).
                let context = format!("moving SQLite sidecar {}", source.display());
                if let Err(rollback_error) = restore_backup(data_dir, &backup) {
                    return Err(error).context(format!(
                        "{context}; rolling back the moved database also failed: {rollback_error:#}"
                    ));
                }
                return Err(error).context(context);
            }
        }
    }
    Ok(Some(backup))
}

fn restore_backup(data_dir: &Path, backup: &Path) -> Result<()> {
    let database = data_dir.join("verlinpark.db");
    for suffix in ["", "-wal", "-shm"] {
        let live = PathBuf::from(format!("{}{suffix}", database.display()));
        if live.exists() {
            std::fs::remove_file(&live).with_context(|| format!("removing {}", live.display()))?;
        }
        let saved = PathBuf::from(format!("{}{suffix}", backup.display()));
        if saved.exists() {
            std::fs::rename(&saved, &live)
                .with_context(|| format!("restoring {}", live.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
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
            let status = Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        }
    }

    #[tokio::test]
    async fn rebuilds_projects_sessions_and_events_from_manifest_and_mirrors() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let (project_id, session_id) = {
            let engine = Engine::new(Store::open(data.path()).unwrap());
            let project = engine
                .add_project(
                    repo.path().to_string_lossy().to_string(),
                    Some("rebuild".into()),
                )
                .await
                .unwrap();
            let session = engine
                .create_session(project.id.clone(), "rebuild me".into(), Some(1000))
                .await
                .unwrap();
            engine
                .append_message(
                    &session.id,
                    "user",
                    "hello rebuild",
                    serde_json::json!([]),
                    None,
                )
                .await
                .unwrap();
            let plan: vp_protocol::types::TeamPlan = serde_json::from_value(serde_json::json!({
                "goal": "rebuild me",
                "departments": [{
                    "name": "impl",
                    "manager_title": "Implementation",
                    "profile": "coding",
                    "objective": "build"
                }],
                "tasks": [{
                    "id": "T1",
                    "department": "impl",
                    "title": "Rebuild task",
                    "kind": "coding",
                    "deps": [],
                    "acceptance": ["done"]
                }]
            }))
            .unwrap();
            engine.set_team_plan(&session.id, &plan).await.unwrap();
            engine
                .set_task_scheduler_policy(
                    &project.id,
                    vp_protocol::types::TaskSchedulerPolicy {
                        enabled: true,
                        cooldown_secs: 30,
                        dispatch_tasks: false,
                        include_intake: true,
                        max_intake_parallel: 2,
                    },
                )
                .await
                .unwrap();
            engine
                .set_preemption_policy(
                    &project.id,
                    vp_protocol::types::PreemptionPolicy {
                        provider_grace_ms: 500,
                        tool_grace_ms: 1_000,
                        kill_escalation_ms: 250,
                        tool_deadline_secs: Some(45),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            engine
                .create_intake_task(vp_protocol::types::IntakeCreateParams {
                    project_id: project.id.clone(),
                    title: "Rebuild intake".into(),
                    instructions: "Survive a manifest rebuild.".into(),
                    profile: Some("coding".into()),
                    kind: Some("coding".into()),
                    priority: Some(7),
                    write_scope: vec!["src/rebuild".into()],
                    acceptance: vec!["restored".into()],
                    deps: Vec::new(),
                    token_budget: None,
                    cost_budget_usd: None,
                    time_budget_secs: None,
                    max_attempts: Some(2),
                    labels: vec!["rebuild".into()],
                    origin: Some("test".into()),
                })
                .await
                .unwrap();
            engine
                .add_source_note(vp_protocol::types::SourceCreateNoteParams {
                    project_id: project.id.clone(),
                    collection: Some("rebuild".into()),
                    title: "Rebuild source".into(),
                    content: "Knowledge survives a database rebuild.".into(),
                    labels: vec!["rebuild".into()],
                })
                .await
                .unwrap();
            engine
                .create_skill(vp_protocol::types::SkillCreateParams {
                    project_id: project.id.clone(),
                    name: "Rebuild skill".into(),
                    description: "Survive a manifest rebuild.".into(),
                    when_to_use: "When rebuilding.".into(),
                    version: Some("1.1.0".into()),
                    instructions: "Follow the rebuilt checklist.".into(),
                    tool_allow: vec!["read_file".into()],
                    tool_deny: Vec::new(),
                    profiles: vec!["coding".into()],
                    roles: vec!["leader".into()],
                })
                .await
                .unwrap();
            engine
                .append_event(
                    &session.id,
                    "plan_task.started",
                    serde_json::json!({"task_id": "T1", "task_status": "running"}),
                )
                .await
                .unwrap();
            engine
                .append_event(
                    &session.id,
                    "plan_task.finished",
                    serde_json::json!({"task_id": "T1", "task_status": "completed"}),
                )
                .await
                .unwrap();
            engine
                .set_test_cache_policy(
                    &project.id,
                    vp_protocol::test_cache::TestCachePolicy {
                        max_entries: 7,
                        retention_days: 3,
                        include_integration: true,
                        extra_env: vec!["REBUILD_INPUT".into()],
                        extra_paths: vec!["config/local.env".into()],
                        ..vp_protocol::test_cache::TestCachePolicy::default()
                    },
                )
                .await
                .unwrap();
            let test_result = vp_protocol::test_cache::TestCacheEntry {
                id: "tr-rebuild".into(),
                project_id: project.id.clone(),
                session_id: session.id.clone(),
                kind: "test".into(),
                command: "cargo test".into(),
                command_source: "Cargo.toml".into(),
                key_version: vp_protocol::test_cache::TEST_CACHE_KEY_VERSION,
                cache_key: format!("v1:{}", "a".repeat(64)),
                inputs_hash: "inputs".into(),
                impact_generation: "impact".into(),
                status: "passed".into(),
                exit_code: 0,
                duration_ms: 1,
                output_ref: None,
                output_bytes: 0,
                covered_paths: vec!["tests/rebuild.rs".into()],
                warnings: Vec::new(),
                warning_count: 0,
                failure_count: 0,
                created_at: "2026-11-12T00:00:00Z".into(),
                expires_at: "2999-01-01T00:00:00Z".into(),
                hit_count: 0,
                last_hit_at: None,
            };
            engine
                .append_event(
                    &session.id,
                    "test_cache.stored",
                    serde_json::json!({"entry": test_result}),
                )
                .await
                .unwrap();
            engine
                .record_agent_usage(
                    &session.id,
                    "worker-rebuild",
                    "Worker",
                    "worker",
                    Some("T1".into()),
                    Some("impl".into()),
                    "test",
                    100,
                    50,
                    false,
                    0.75,
                )
                .await
                .unwrap();
            engine
                .store()
                .record_custos_daemon_action(&vp_store::store::CustosDaemonActionRequest {
                    action_id: vp_protocol::custos::CUSTOS_ACTION_REC_03.to_string(),
                    intent_id: "ab".repeat(16),
                    intent_hash: "cd".repeat(32),
                    target_hash: "ef".repeat(32),
                    status: vp_protocol::custos::ACTION_STATUS_APPLIED.to_string(),
                    postcondition: "daemon_safe_mode".to_string(),
                    now_unix: time::OffsetDateTime::now_utc().unix_timestamp(),
                })
                .unwrap();
            engine.record_project_manifest().await.unwrap();
            (project.id, session.id)
        };

        let report = rebuild_database(data.path(), false).await.unwrap();
        assert_eq!(report.projects, 1);
        assert_eq!(report.sessions, 1);
        assert_eq!(report.receipts, 1);
        assert!(report.events >= 2);
        assert!(report.backup.is_some());
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);

        let store = Store::open(data.path()).unwrap();
        let receipts = store.list_custos_action_receipts(10, None).unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].intent_id, "ab".repeat(16));
        let project = store.get_project(&project_id).unwrap().unwrap();
        assert_eq!(project.name, "rebuild");
        let policy = store.get_preemption_policy(&project.id).unwrap();
        assert_eq!(policy.provider_grace_ms, 500);
        assert_eq!(policy.tool_grace_ms, 1_000);

        std::fs::create_dir_all(data.path().join("sessions/orphan")).unwrap();
        let dry = rebuild_database(data.path(), true).await.unwrap();
        assert!(
            dry.skipped.iter().any(|entry| entry.contains("orphan")),
            "an empty/missing session mirror must be reported: {:?}",
            dry.skipped
        );
        assert_eq!(policy.kill_escalation_ms, 250);
        assert_eq!(policy.tool_deadline_secs, Some(45));
        let session = store.get_session(&session_id).unwrap().unwrap();
        assert_eq!(session.goal, "rebuild me");
        assert_eq!(session.token_budget, Some(1000));
        assert!((session.cost_spent_usd - 0.75).abs() < 1e-9);
        assert_eq!(session.tokens_in, 100);
        assert_eq!(session.tokens_out, 50);
        assert!(
            store
                .list_messages(&session_id)
                .unwrap()
                .iter()
                .any(|message| message.content == "hello rebuild")
        );
        assert!(
            store
                .list_all_events(&session_id)
                .unwrap()
                .iter()
                .any(|event| event.kind == "session.created")
        );
        let tasks = store.list_plan_tasks(None, Some(&session_id)).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].task_id, "T1");
        assert_eq!(tasks[0].status, "completed");
        assert_eq!(tasks[0].attempts, 1);
        let test_cache_policy = store.get_test_cache_policy(&project_id).unwrap();
        assert_eq!(test_cache_policy.max_entries, 7);
        assert_eq!(test_cache_policy.retention_days, 3);
        assert!(test_cache_policy.include_integration);
        assert_eq!(test_cache_policy.extra_env, vec!["REBUILD_INPUT"]);
        assert_eq!(test_cache_policy.extra_paths, vec!["config/local.env"]);
        let test_results = store
            .list_test_results(
                &project_id,
                Some(&session_id),
                None,
                None,
                true,
                10,
                "2026-11-12T01:00:00Z",
            )
            .unwrap();
        assert_eq!(test_results.len(), 1);
        assert_eq!(test_results[0].id, "tr-rebuild");
        let policy = store.get_task_scheduler_policy(&project_id).unwrap();
        assert!(policy.enabled);
        assert_eq!(policy.cooldown_secs, 30);
        let skills = store.list_skills(Some(&project_id), true).unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "Rebuild skill");
        assert_eq!(skills[0].version, "1.1.0");
        assert_eq!(skills[0].tool_allow, vec!["read_file"]);
        let sources = store.list_sources(&project_id, None, None, None).unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].title, "Rebuild source");
        assert!(sources[0].chunk_count > 0);
        let source_page = store.source_chunks(&sources[0].id, 0, 10).unwrap();
        assert!(!source_page.is_empty());
        let intake = store
            .list_intake_tasks(Some(&project_id), None, None)
            .unwrap();
        assert_eq!(intake.len(), 1);
        assert_eq!(intake[0].title, "Rebuild intake");
        assert_eq!(intake[0].priority, 7);
        assert_eq!(intake[0].labels, vec!["rebuild"]);
        assert_eq!(intake[0].status, "queued");
    }

    #[tokio::test]
    async fn dry_run_does_not_move_the_database() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        {
            let engine = Engine::new(Store::open(data.path()).unwrap());
            engine
                .add_project(
                    repo.path().to_string_lossy().to_string(),
                    Some("dry".into()),
                )
                .await
                .unwrap();
            engine.record_project_manifest().await.unwrap();
        }
        let database = data.path().join("verlinpark.db");
        let before = std::fs::metadata(&database).unwrap().len();
        let report = rebuild_database(data.path(), true).await.unwrap();
        assert!(report.dry_run);
        assert!(report.backup.is_none());
        assert!(database.exists());
        assert_eq!(std::fs::metadata(&database).unwrap().len(), before);
    }
}

#[cfg(test)]
mod program_rebuild_tests {
    use super::*;
    use crate::Engine;
    use crate::program::ProgramController;
    use std::path::Path;
    use std::process::Command;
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
            let status = Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        }
    }

    #[tokio::test]
    async fn rebuilds_program_ledger_and_events_from_the_project_manifest() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let (project_id, program_id) = {
            let engine = Engine::new(Store::open(data.path()).unwrap());
            let project = engine
                .add_project(
                    repo.path().to_string_lossy().to_string(),
                    Some("program-rebuild".into()),
                )
                .await
                .unwrap();
            let program = engine
                .create_program(vp_protocol::types::ProgramCreateParams {
                    project_id: project.id.clone(),
                    goal: "Rebuild the program ledger".into(),
                    policy: Some(vp_protocol::types::ProgramPolicy {
                        auto_dispatch: false,
                        max_attempts: 3,
                        retry_backoff_secs: 30,
                        dependency_failure: vp_protocol::types::DependencyFailurePolicy::Block,
                        token_budget: Some(50_000),
                        cost_budget_usd: Some(5.0),
                        max_parallel_milestones: 2,
                    }),
                    token_budget: Some(100_000),
                    cost_budget_usd: Some(10.0),
                    activate: true,
                })
                .await
                .unwrap();
            engine
                .create_program_milestone(vp_protocol::types::ProgramMilestoneCreateParams {
                    program_id: program.id.clone(),
                    key: Some("1".into()),
                    title: "Survives rebuild".into(),
                    objective: "Keep the ledger event-backed.".into(),
                    acceptance: vec!["row and event exist".into()],
                    deps: Vec::new(),
                    priority: Some(4),
                    max_attempts: Some(3),
                    profile: Some("coding".into()),
                    write_scope: vec!["src".into()],
                    token_budget: Some(10_000),
                    cost_budget_usd: None,
                })
                .await
                .unwrap();
            engine.record_project_manifest().await.unwrap();
            (project.id, program.id)
        };

        let report = rebuild_database(data.path(), false).await.unwrap();
        assert_eq!(report.projects, 1);
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
        let store = Store::open(data.path()).unwrap();
        let program = store.get_program(&program_id).unwrap().unwrap();
        assert_eq!(program.project_id, project_id);
        assert_eq!(program.goal, "Rebuild the program ledger");
        assert_eq!(program.token_budget, Some(100_000));
        assert_eq!(program.status, vp_protocol::types::ProgramStatus::Active);
        assert!(!program.archived);
        let milestones = store.list_program_milestones(&program_id).unwrap();
        assert_eq!(milestones.len(), 1);
        assert_eq!(milestones[0].title, "Survives rebuild");
        assert_eq!(milestones[0].max_attempts, 3);
        let events = store.list_program_events(&program_id, Some(100)).unwrap();
        assert!(events.iter().any(|event| event.kind == "program.created"));
        assert!(
            events
                .iter()
                .any(|event| event.kind == "program.milestone.created")
        );
        let controller = ProgramController::new(store);
        let replay = controller.replay(&program_id, false).unwrap();
        assert!(replay.consistent, "{:?}", replay.mismatches);
    }
}

#[cfg(test)]
mod run_journal_rebuild_tests {
    use super::*;
    use std::path::Path;
    use std::process::Command;
    use tempfile::TempDir;
    use vp_protocol::types::{RunBudgetSnapshot, SessionRunPolicy};
    use vp_store::Store;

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

    #[tokio::test]
    async fn rebuild_restores_run_journal_policy_and_projections() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let (project_id, session_id, run_id) = {
            let engine = Engine::new(Store::open(data.path()).unwrap());
            let project = engine
                .add_project(
                    repo.path().to_string_lossy().to_string(),
                    Some("rebuild journal".into()),
                )
                .await
                .unwrap();
            let session = engine
                .create_session(project.id.clone(), "rebuild journal".into(), Some(10_000))
                .await
                .unwrap();
            let worktree = session.worktree.clone().unwrap();
            let journal = crate::run_journal::RunJournal::begin(
                &engine,
                &session,
                &project.id,
                "leader",
                "Leader",
                "leader",
                None,
                None,
                "rebuild journal",
                "test",
                "test-model",
                Path::new(&worktree),
                RunBudgetSnapshot::default(),
                true,
            )
            .await
            .unwrap();
            journal
                .checkpoint(&engine, 1, RunBudgetSnapshot::default())
                .await
                .unwrap();
            journal.finish_completed(&engine).await.unwrap();
            engine
                .set_session_run_policy(
                    &project.id,
                    SessionRunPolicy {
                        auto_resume: true,
                        max_attempts: 3,
                        max_age_hours: 12,
                    },
                )
                .await
                .unwrap();
            engine.record_project_manifest().await.unwrap();
            (project.id, session.id, journal.id().to_string())
        };

        let report = rebuild_database(data.path(), false).await.unwrap();
        assert_eq!(report.sessions, 1);
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let runs = engine.session_runs(&session_id, 10).await.unwrap().runs;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run_id, run_id);
        assert_eq!(runs[0].status, "completed");
        let detail = engine.session_run_detail(&run_id).await.unwrap();
        assert_eq!(detail.checkpoints.len(), 1);
        let policy = engine.session_run_policy(&project_id).await.unwrap();
        assert_eq!(
            policy.policy,
            SessionRunPolicy {
                auto_resume: true,
                max_attempts: 3,
                max_age_hours: 12,
            }
        );
        let replay = engine.replay_session(&session_id).await.unwrap();
        assert!(replay.runs_match, "{:?}", replay.mismatches);
        assert!(replay.run_checkpoints_match, "{:?}", replay.mismatches);
    }
}

#[cfg(test)]
mod remote_integration_rebuild_tests {
    use super::*;
    use std::path::Path;
    use std::process::Command;
    use tempfile::TempDir;
    use vp_protocol::remote::{ExecutionHost, ExecutionHostMode, RemoteIntegrationPolicy};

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

    #[tokio::test]
    async fn rebuild_restores_the_remote_integration_policy_and_rejects_invalid_hosts() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let (project_id, policy) = {
            let engine = Engine::new(Store::open(data.path()).unwrap());
            let project = engine
                .add_project(
                    repo.path().to_string_lossy().to_string(),
                    Some("remote rebuild".into()),
                )
                .await
                .unwrap();
            engine
                .set_execution_host(
                    &project.id,
                    ExecutionHost {
                        mode: ExecutionHostMode::Ssh,
                        host: "build.example.com".into(),
                        user: Some("agent".into()),
                        root: "/srv/repo".into(),
                        token_env: Some("VERLINPARK_REMOTE_TOKEN".into()),
                        ..ExecutionHost::default()
                    },
                )
                .await
                .unwrap();
            let policy = RemoteIntegrationPolicy {
                enabled: true,
                max_bundle_bytes: 4 * 1024 * 1024,
                require_verifier: false,
                allowed_hosts: vec!["agent@build.example.com".into()],
                keep_import_refs: true,
            };
            engine
                .set_remote_integration_policy(&project.id, policy.clone(), true)
                .await
                .unwrap();
            engine.record_project_manifest().await.unwrap();
            (project.id, policy)
        };
        let report = rebuild_database(data.path(), false).await.unwrap();
        assert_eq!(report.projects, 1);
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
        let engine = Engine::new(Store::open(data.path()).unwrap());
        assert_eq!(
            engine
                .get_remote_integration_policy(&project_id)
                .await
                .unwrap(),
            policy
        );
        let status = engine
            .remote_integration_status(&project_id, None)
            .await
            .unwrap();
        assert!(status.policy.enabled);
        assert!(!status.verifier_required);
        assert_eq!(status.total, 0);
        let invalid = RemoteIntegrationPolicy {
            allowed_hosts: Vec::new(),
            ..policy
        };
        assert!(
            engine
                .set_remote_integration_policy(&project_id, invalid, true)
                .await
                .is_err()
        );
    }
}

#[cfg(test)]
mod effect_rebuild_tests {
    use super::*;
    use std::process::Command;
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
            let status = Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        }
    }

    #[tokio::test]
    async fn rebuild_restores_effect_policy_and_receipt_projection() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let (project_id, session_id, effect_id) = {
            let engine = Engine::new(Store::open(data.path()).unwrap());
            let project = engine
                .add_project(
                    repo.path().to_string_lossy().to_string(),
                    Some("effect rebuild".into()),
                )
                .await
                .unwrap();
            let session = engine
                .create_session(project.id.clone(), "effect rebuild".into(), None)
                .await
                .unwrap();
            engine
                .set_effect_policy(
                    &project.id,
                    vp_protocol::types::EffectPolicy {
                        unknown_blocks_merge: false,
                        stale_intent_grace_secs: 300,
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            let plan = crate::effect::classify_tool_effect(
                "write_file",
                &serde_json::json!({"path": "README.md", "content": "hello\n"}),
                crate::permissions::RiskLevel::WorkspaceWrite,
                false,
                &vp_protocol::types::EffectPolicy::default(),
            )
            .unwrap()
            .expect("write plan");
            let crate::effect::EffectPrepare::Proceed(intent) = engine
                .prepare_tool_effect(&session.id, Some("T1"), "agent-1", "", &plan)
                .await
                .unwrap()
            else {
                panic!("expected proceed");
            };
            let (intent, inserted) = engine.begin_effect(intent).await.unwrap();
            assert!(inserted);
            let settled = crate::effect::settled_receipt(
                intent.clone(),
                crate::effect::EffectProbe::done(vp_protocol::types::EffectEvidence {
                    probe: "workspace_sha256".to_string(),
                    outcome: "observed".to_string(),
                    sha256: Some("a".repeat(64)),
                    ..Default::default()
                }),
            );
            engine.settle_effect(settled).await.unwrap();
            engine.record_project_manifest().await.unwrap();
            (project.id, session.id, intent.id)
        };

        let report = rebuild_database(data.path(), false).await.unwrap();
        assert_eq!(report.sessions, 1, "{:?}", report.skipped);
        let store = Store::open(data.path()).unwrap();
        let policy = store.get_effect_policy(&project_id).unwrap();
        assert!(!policy.unknown_blocks_merge);
        assert_eq!(policy.stale_intent_grace_secs, 300);
        let receipts = store
            .list_effect_receipts(&session_id, None, true, 100)
            .unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].id, effect_id);
        assert_eq!(receipts[0].state, vp_protocol::types::EffectState::Done);
        let engine = Engine::new(store);
        let replay = engine.replay_session(&session_id).await.unwrap();
        assert!(replay.effects_match, "{:?}", replay.mismatches);
        let effects = engine
            .session_effects(&session_id, None, true, 100)
            .await
            .unwrap();
        assert_eq!(effects.counts.done, 1);
    }
}

#[cfg(test)]
mod runtime_pin_rebuild_tests {
    use super::*;
    use std::process::Command;
    use tempfile::TempDir;

    fn init_repo(path: &std::path::Path) {
        std::fs::write(path.join("README.md"), "hello\n").unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "test@verlinpark.local"],
            vec!["config", "user.name", "VerlinPark Test"],
            vec!["add", "."],
            vec!["commit", "-q", "-m", "initial"],
        ] {
            let status = Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        }
    }

    #[tokio::test]
    async fn rebuild_restores_policy_snapshots_and_plan_runtime_identity() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let plan = vp_protocol::types::TeamPlan {
            goal: "runtime pin rebuild".to_string(),
            departments: vec![vp_protocol::types::PlanDepartment {
                name: "impl".to_string(),
                manager_title: "Implementation".to_string(),
                profile: "coding".to_string(),
                objective: "build".to_string(),
                token_budget: None,
                cost_budget_usd: None,
            }],
            tasks: vec![vp_protocol::types::PlanTask {
                id: "T1".to_string(),
                department: "impl".to_string(),
                title: "T1".to_string(),
                kind: "coding".to_string(),
                priority: 0,
                profile: Some("coding".to_string()),
                deps: Vec::new(),
                write_scope: vec!["src/T1.rs".to_string()],
                acceptance: vec!["done".to_string()],
                token_budget: None,
                cost_budget_usd: None,
                parent_task_id: None,
                fanout_key: None,
                fanout_join_for: None,
            }],
        };
        let (project_id, session_id, policy_hash) = {
            let engine = Engine::new(Store::open(data.path()).unwrap());
            let project = engine
                .add_project(
                    repo.path().to_string_lossy().to_string(),
                    Some("pin rebuild".into()),
                )
                .await
                .unwrap();
            let session = engine
                .create_session(project.id.clone(), "pin rebuild".into(), None)
                .await
                .unwrap();
            engine.set_team_plan(&session.id, &plan).await.unwrap();
            let snapshot = engine
                .store()
                .get_plan_runtime_snapshot(&session.id)
                .unwrap()
                .expect("plan snapshot");
            let snapshot = crate::runtime_pin::parse_snapshot(&snapshot).unwrap();
            engine.record_project_manifest().await.unwrap();
            (project.id, session.id, snapshot.policy_hash)
        };

        let report = rebuild_database(data.path(), false).await.unwrap();
        assert_eq!(report.sessions, 1, "{:?}", report.skipped);
        let store = Store::open(data.path()).unwrap();
        let policy = store
            .get_policy_snapshot(&project_id, &policy_hash)
            .unwrap()
            .expect("policy snapshot restored");
        assert!(policy.json.contains("\"version\""));
        let plan_snapshot = store
            .get_plan_runtime_snapshot(&session_id)
            .unwrap()
            .expect("plan runtime snapshot restored from events");
        assert!(crate::runtime_pin::parse_snapshot(&plan_snapshot).is_some());
    }
}

#[cfg(test)]
mod project_run_policy_rebuild_tests {
    use super::*;
    use std::path::Path;
    use std::process::Command;
    use tempfile::TempDir;
    use vp_protocol::types::{
        ProjectRunPolicy, RunProfile, RunStopPolicy, SetProjectRunPolicyParams,
    };
    use vp_store::Store;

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

    #[tokio::test]
    async fn rebuild_restores_an_explicit_project_run_policy() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let (project_id, policy) = {
            let engine = Engine::new(Store::open(data.path()).unwrap());
            let project = engine
                .add_project(
                    repo.path().to_string_lossy().to_string(),
                    Some("run policy rebuild".into()),
                )
                .await
                .unwrap();
            let policy = ProjectRunPolicy {
                default_profile: RunProfile::Quality,
                completion_reserve_ratio: 0.25,
                attention_cap: 12,
                stop_policy: RunStopPolicy {
                    no_progress_turns: 5,
                    ..RunStopPolicy::default()
                },
                auto_rescue: true,
                auto_reallocate_envelopes: true,
                auto_persist_envelopes: true,
                auto_reallocate_cross_department: true,
                experimental_tools: false,
                acknowledge_execution_inputs: false,
            };
            engine
                .set_project_run_policy(SetProjectRunPolicyParams {
                    project_id: project.id.clone(),
                    policy: policy.clone(),
                })
                .await
                .unwrap();
            engine.record_project_manifest().await.unwrap();
            (project.id, policy)
        };

        let report = rebuild_database(data.path(), false).await.unwrap();
        assert_eq!(report.projects, 1);
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let restored = engine.get_project_run_policy(&project_id).await.unwrap();
        assert_eq!(restored.policy, policy);
        assert!(restored.updated_at.is_some());
    }
}

#[cfg(test)]
mod project_custos_policy_rebuild_tests {
    use super::*;
    use std::path::Path;
    use std::process::Command;
    use tempfile::TempDir;
    use vp_protocol::custos::{ProjectCustosPolicy, SetProjectCustosPolicyParams};
    use vp_store::Store;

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

    #[tokio::test]
    async fn rebuild_restores_an_explicit_project_custos_policy() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let (project_id, policy) = {
            let engine = Engine::new(Store::open(data.path()).unwrap());
            let project = engine
                .add_project(
                    repo.path().to_string_lossy().to_string(),
                    Some("custos policy rebuild".into()),
                )
                .await
                .unwrap();
            let policy = ProjectCustosPolicy {
                high_value: true,
                large_plan_threshold: 9,
                observer_unattended_ack: true,
                observer_ack_at: Some("2026-11-29T00:00:00Z".into()),
            };
            engine
                .set_project_custos_policy(SetProjectCustosPolicyParams {
                    project_id: project.id.clone(),
                    policy: policy.clone(),
                })
                .await
                .unwrap();
            engine.record_project_manifest().await.unwrap();
            (project.id, policy)
        };

        let report = rebuild_database(data.path(), false).await.unwrap();
        assert_eq!(report.projects, 1);
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let restored = engine.get_project_custos_policy(&project_id).await.unwrap();
        assert_eq!(restored.policy, policy);
        assert!(restored.updated_at.is_some());
    }
}
