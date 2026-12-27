fn recompute_prompt_prefix_aggregate_tx(
    tx: &Transaction<'_>,
    project_id: &str,
    cache_epoch: &str,
) -> Result<PromptPrefixAggregate> {
    let Some(aggregate) = computed_prompt_prefix_aggregate(tx, project_id, cache_epoch)? else {
        tx.execute(
            "DELETE FROM prompt_prefixes WHERE project_id = ?1 AND cache_epoch = ?2",
            params![project_id, cache_epoch],
        )?;
        return Ok(PromptPrefixAggregate::default());
    };
    tx.execute(
        "INSERT INTO prompt_prefixes
         (project_id, cache_epoch, model, tool_bundle, tool_bundle_hash, core_hash,
          project_hash, core_sections, project_sections, first_seen, last_seen,
          observed_input_tokens, observed_cache_read_tokens, session_count, call_count)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
         ON CONFLICT(project_id, cache_epoch) DO UPDATE SET
            model = excluded.model,
            tool_bundle = excluded.tool_bundle,
            tool_bundle_hash = excluded.tool_bundle_hash,
            core_hash = excluded.core_hash,
            project_hash = excluded.project_hash,
            core_sections = excluded.core_sections,
            project_sections = excluded.project_sections,
            first_seen = excluded.first_seen,
            last_seen = excluded.last_seen,
            observed_input_tokens = excluded.observed_input_tokens,
            observed_cache_read_tokens = excluded.observed_cache_read_tokens,
            session_count = excluded.session_count,
            call_count = excluded.call_count",
        params![
            aggregate.project_id,
            aggregate.cache_epoch,
            aggregate.model,
            aggregate.tool_bundle,
            aggregate.tool_bundle_hash,
            aggregate.core_hash,
            aggregate.project_hash,
            serde_json::to_string(&aggregate.core_sections)?,
            serde_json::to_string(&aggregate.project_sections)?,
            aggregate.first_seen,
            aggregate.last_seen,
            i64::try_from(aggregate.observed_input_tokens).unwrap_or(i64::MAX),
            i64::try_from(aggregate.observed_cache_read_tokens).unwrap_or(i64::MAX),
            i64::try_from(aggregate.session_count).unwrap_or(i64::MAX),
            i64::try_from(aggregate.call_count).unwrap_or(i64::MAX)
        ],
    )?;
    Ok(aggregate)
}

fn rebuild_prompt_prefix_aggregates_tx(tx: &Transaction<'_>, project_id: &str) -> Result<usize> {
    let epochs = {
        let mut statement = tx.prepare(
            "SELECT DISTINCT cache_epoch FROM prompt_prefix_observations
             WHERE project_id = ?1 ORDER BY cache_epoch ASC",
        )?;
        let rows = statement.query_map(params![project_id], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    tx.execute(
        "DELETE FROM prompt_prefixes WHERE project_id = ?1",
        params![project_id],
    )?;
    let mut rebuilt = 0usize;
    for epoch in epochs {
        let aggregate = recompute_prompt_prefix_aggregate_tx(tx, project_id, &epoch)?;
        if !aggregate.cache_epoch.is_empty() {
            rebuilt += 1;
        }
    }
    Ok(rebuilt)
}

fn replace_prompt_prefix_observations_tx(
    tx: &Transaction<'_>,
    project_id: &str,
    session_id: &str,
    rows: &[PromptPrefixObservation],
) -> Result<()> {
    tx.execute(
        "DELETE FROM prompt_prefix_observations WHERE project_id = ?1 AND session_id = ?2",
        params![project_id, session_id],
    )?;
    for row in rows {
        tx.execute(
            "INSERT INTO prompt_prefix_observations
             (project_id, cache_epoch, session_id, model, tool_bundle, tool_bundle_hash,
              core_hash, project_hash, core_sections, project_sections,
              first_seen, last_seen, observed_input_tokens,
              observed_cache_read_tokens, calls)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                row.project_id,
                row.cache_epoch,
                row.session_id,
                row.model,
                row.tool_bundle,
                row.tool_bundle_hash,
                row.core_hash,
                row.project_hash,
                serde_json::to_string(&row.core_sections)?,
                serde_json::to_string(&row.project_sections)?,
                row.first_seen,
                row.last_seen,
                i64::try_from(row.observed_input_tokens).unwrap_or(i64::MAX),
                i64::try_from(row.observed_cache_read_tokens).unwrap_or(i64::MAX),
                i64::try_from(row.calls).unwrap_or(i64::MAX)
            ],
        )?;
    }
    rebuild_prompt_prefix_aggregates_tx(tx, project_id)?;
    Ok(())
}

fn map_remote_bootstrap_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<RemoteBootstrapRecord> {
    Ok(RemoteBootstrapRecord {
        project_id: row.get(0)?,
        host: row.get(1)?,
        install_path: row.get(2)?,
        sha256: row.get(3)?,
        bytes: row.get::<_, i64>(4)? as u64,
        helper_version: row.get(5)?,
        protocol_version: row.get::<_, i64>(6)? as u32,
        target_os: row.get(7)?,
        target_arch: row.get(8)?,
        installed_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn map_remote_test_evidence(row: &rusqlite::Row<'_>) -> rusqlite::Result<RemoteTestEvidence> {
    Ok(RemoteTestEvidence {
        id: row.get(0)?,
        project_id: row.get(1)?,
        session_id: row.get(2)?,
        entry_id: row.get(3)?,
        profile: row.get(4)?,
        kind: row.get(5)?,
        host: row.get(6)?,
        commit: row.get(7)?,
        command: row.get(8)?,
        cwd: row.get(9)?,
        status: row.get(10)?,
        exit_code: row.get(11)?,
        duration_ms: row.get::<_, i64>(12)? as u64,
        output_ref: row.get(13)?,
        output_sha256: row.get(14)?,
        output_bytes: row.get::<_, i64>(15)? as u64,
        output_truncated: row.get::<_, i64>(16)? != 0,
        timed_out: row.get::<_, i64>(17)? != 0,
        detail: row.get(18)?,
        digest: row.get(19)?,
        environment_caveat: row.get(20)?,
        created_at: row.get(21)?,
    })
}

fn map_merge_queue_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<MergeQueueEntry> {
    Ok(MergeQueueEntry {
        id: row.get(0)?,
        session_id: row.get(1)?,
        agent_id: row.get(2)?,
        agent_name: row.get(3)?,
        task_id: row.get(4)?,
        branch: row.get(5)?,
        commit: row.get(6)?,
        base_commit: row.get(7)?,
        pre_merge_commit: row.get(8)?,
        status: row.get(9)?,
        attempt: row.get::<_, i64>(10)? as u32,
        detail: row.get(11)?,
        source: row.get(12)?,
        remote_host: row.get(13)?,
        remote_branch: row.get(14)?,
        bundle_sha256: row.get(15)?,
        imported_ref: row.get(16)?,
        verifier_approved: row.get::<_, Option<i64>>(17)?.map(|value| value != 0),
        verifier_summary: row.get(18)?,
        environment_caveat: row.get(19)?,
        remote_test_evidence_id: row.get(20)?,
        remote_test_digest: row.get(21)?,
        remote_test_status: row.get(22)?,
        created_at: row.get(23)?,
        updated_at: row.get(24)?,
    })
}

fn map_agent_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentMessage> {
    let payload: String = row.get(8)?;
    Ok(AgentMessage {
        id: row.get(0)?,
        session_id: row.get(1)?,
        from_agent_id: row.get(2)?,
        from_name: row.get(3)?,
        to_agent_id: row.get(4)?,
        to_name: row.get(5)?,
        kind: row.get(6)?,
        body: row.get(7)?,
        payload: decode_row_json(8, &payload, "agent message payload")?,
        status: row.get(9)?,
        created_at: row.get(10)?,
        read_at: row.get(11)?,
    })
}

fn map_artifact(row: &rusqlite::Row<'_>) -> rusqlite::Result<Artifact> {
    Ok(Artifact {
        id: row.get(0)?,
        session_id: row.get(1)?,
        agent_id: row.get(2)?,
        agent_name: row.get(3)?,
        task_id: row.get(4)?,
        name: row.get(5)?,
        kind: row.get(6)?,
        mime_type: row.get(7)?,
        content: row.get(8)?,
        storage: row.get(9)?,
        compression: row.get(10)?,
        size_bytes: row.get::<_, i64>(11)? as u64,
        sha256: row.get(12)?,
        path: row.get(13)?,
        data_base64: None,
        version: row.get::<_, i64>(15)?.max(1) as u32,
        provenance: parse_artifact_provenance(row.get::<_, String>(16)?)?,
        created_at: row.get(14)?,
    })
}

fn parse_artifact_provenance(raw: String) -> rusqlite::Result<Option<ArtifactProvenance>> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    serde_json::from_str::<ArtifactProvenance>(&raw)
        .map(Some)
        .map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                16,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })
}

fn encode_artifact_provenance(provenance: Option<&ArtifactProvenance>) -> Result<String> {
    match provenance {
        Some(provenance) => serde_json::to_string(provenance).map_err(Into::into),
        None => Ok(String::new()),
    }
}

fn artifact_version_from_artifact(artifact: &Artifact) -> ArtifactVersion {
    ArtifactVersion {
        artifact_id: artifact.id.clone(),
        version: artifact.version,
        name: artifact.name.clone(),
        kind: artifact.kind.clone(),
        mime_type: artifact.mime_type.clone(),
        content: artifact.content.clone(),
        storage: artifact.storage.clone(),
        compression: artifact.compression.clone(),
        size_bytes: artifact.size_bytes,
        sha256: artifact.sha256.clone(),
        path: artifact.path.clone(),
        provenance: artifact.provenance.clone(),
        created_at: artifact.created_at.clone(),
    }
}

fn map_artifact_version(row: &rusqlite::Row<'_>) -> rusqlite::Result<ArtifactVersion> {
    Ok(ArtifactVersion {
        artifact_id: row.get(0)?,
        version: row.get::<_, i64>(1)?.max(1) as u32,
        name: row.get(2)?,
        kind: row.get(3)?,
        mime_type: row.get(4)?,
        content: row.get(5)?,
        storage: row.get(6)?,
        compression: row.get(7)?,
        size_bytes: row.get::<_, i64>(8)?.max(0) as u64,
        sha256: row.get(9)?,
        path: row.get(10)?,
        provenance: parse_artifact_provenance(row.get::<_, String>(12)?)?,
        created_at: row.get(11)?,
    })
}

fn insert_artifact_version_tx(tx: &Transaction<'_>, artifact: &Artifact) -> Result<()> {
    let provenance = encode_artifact_provenance(artifact.provenance.as_ref())?;
    tx.execute(
        "INSERT INTO artifact_versions
         (artifact_id, version, name, kind, mime_type, content, storage, compression,
          size_bytes, sha256, path, created_at, provenance)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(artifact_id, version) DO UPDATE SET
            name = excluded.name,
            kind = excluded.kind,
            mime_type = excluded.mime_type,
            content = excluded.content,
            storage = excluded.storage,
            compression = excluded.compression,
            size_bytes = excluded.size_bytes,
            sha256 = excluded.sha256,
            path = excluded.path,
            provenance = excluded.provenance",
        params![
            artifact.id,
            artifact.version as i64,
            artifact.name,
            artifact.kind,
            artifact.mime_type,
            artifact.content,
            artifact.storage,
            artifact.compression,
            artifact.size_bytes as i64,
            artifact.sha256,
            artifact.path,
            artifact.created_at,
            provenance,
        ],
    )?;
    Ok(())
}

fn map_session_instruction(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionInstructionState> {
    Ok(SessionInstructionState {
        session_id: row.get(0)?,
        key: row.get(1)?,
        hash: row.get(2)?,
        ordinal: row.get::<_, i64>(3)?.max(0) as u32,
        tail: row.get::<_, i64>(4)? != 0,
        updated_at: row.get(5)?,
    })
}

fn map_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        id: row.get(0)?,
        project_id: row.get(1)?,
        goal: row.get(2)?,
        status: row.get(3)?,
        worktree: row.get(4)?,
        branch: row.get(5)?,
        token_budget: row.get::<_, Option<i64>>(6)?.map(|value| value as u64),
        cost_budget_usd: row.get(7)?,
        time_budget_secs: row.get::<_, Option<i64>>(8)?.map(|value| value as u64),
        unlimited: row.get::<_, i64>(9)? != 0,
        cost_spent_usd: row.get(10)?,
        base_commit: row.get(11)?,
        tokens_in: row.get::<_, i64>(12)? as u64,
        tokens_out: row.get::<_, i64>(13)? as u64,
        created_at: row.get(14)?,
        priority: row.get(15)?,
        prompt_layout: row.get::<_, i64>(16)?.max(0) as u32,
    })
}

fn map_memory_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryItem> {
    let tags: String = row.get(8)?;
    let evidence: String = row.get(12)?;
    let supersedes: String = row.get(13)?;
    Ok(MemoryItem {
        id: row.get(0)?,
        session_id: row.get(1)?,
        project_id: row.get(2)?,
        agent_id: row.get(3)?,
        agent_name: row.get(4)?,
        kind: row.get(5)?,
        title: row.get(6)?,
        body: row.get(7)?,
        tags: decode_row_json(8, &tags, "memory tags")?,
        created_at: row.get(9)?,
        status: row.get(10)?,
        source: row.get(11)?,
        evidence: decode_row_json(12, &evidence, "memory evidence")?,
        supersedes: decode_row_json(13, &supersedes, "memory supersedes")?,
        superseded_by: row.get(14)?,
        pinned: row.get::<_, i64>(15)? != 0,
        use_count: u32::try_from(row.get::<_, i64>(16)?).unwrap_or(u32::MAX),
        last_used_at: row.get(17)?,
        last_verified_at: row.get(18)?,
        verify_after: row.get(19)?,
        stale_reason: row.get(20)?,
    })
}

fn map_memory_semantic_candidate(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<MemorySemanticCandidate> {
    Ok(MemorySemanticCandidate {
        memory: map_memory_row(row)?,
        model: row.get(21)?,
        dimensions: u32::try_from(row.get::<_, i64>(22)?).unwrap_or(u32::MAX),
        content_hash: row.get(23)?,
        vector: row.get(24)?,
    })
}

fn map_memory_policy_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryPolicy> {
    Ok(MemoryPolicy {
        enabled: row.get::<_, i64>(0)? != 0,
        max_items: row
            .get::<_, Option<i64>>(1)?
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value > 0),
        max_age_days: row
            .get::<_, Option<i64>>(2)?
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value > 0),
        task_result_verify_days: optional_count_from_db(row.get::<_, i64>(3)?),
        default_verify_days: optional_count_from_db(row.get::<_, i64>(4)?),
        auto_supersede: row.get::<_, i64>(5)? != 0,
        brief_max_chars: optional_count_from_db(row.get::<_, i64>(6)?),
        sweep_stale: row.get::<_, i64>(7)? != 0,
        embedding: decode_memory_embedding_policy(row.get::<_, Option<String>>(8)?),
    })
}

fn decode_memory_embedding_policy(value: Option<String>) -> Option<MemoryEmbeddingPolicy> {
    let value = value?;
    match serde_json::from_str::<MemoryEmbeddingPolicy>(&value) {
        Ok(policy) => Some(policy),
        Err(error) => {
            // A malformed policy must not silently enable network access. The
            // daemon rejects invalid policies at set time; this is defense in
            // depth for hand-edited databases.
            tracing::warn!(%error, "ignoring malformed project embedding policy");
            None
        }
    }
}

fn decode_source_embedding_policy(value: &str) -> Option<SourceEmbeddingPolicy> {
    match serde_json::from_str::<SourceEmbeddingPolicy>(value) {
        Ok(policy) => Some(policy),
        Err(error) => {
            // Same fail-closed rule as memory embeddings: a malformed row is
            // treated as disabled rather than enabling an unreviewed request.
            tracing::warn!(%error, "ignoring malformed project source embedding policy");
            None
        }
    }
}

fn configured_source_embedding_policy_tx(
    tx: &Transaction<'_>,
    project_id: &str,
) -> Result<Option<SourceEmbeddingPolicy>> {
    let raw: Option<String> = tx
        .query_row(
            "SELECT policy FROM project_source_embedding_policies WHERE project_id = ?1",
            params![project_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(raw
        .as_deref()
        .and_then(decode_source_embedding_policy)
        .filter(SourceEmbeddingPolicy::is_active))
}

/// Advance one source snapshot generation and, when a model is supplied, queue
/// a bounded pending job. Callers inside `insert_source` pass the active
/// project policy; explicit reindex passes its own model/cap. Older vectors are
/// marked stale rather than deleted so retention is observable.
fn begin_source_embedding_generation_tx(
    tx: &Transaction<'_>,
    source_id: &str,
    project_id: &str,
    chunk_count: usize,
    queue: Option<(&str, u32)>,
) -> Result<u64> {
    let current: Option<i64> = tx
        .query_row(
            "SELECT generation FROM source_embedding_state WHERE source_id = ?1",
            params![source_id],
            |row| row.get(0),
        )
        .optional()?;
    let generation = u64::try_from(current.unwrap_or(0).max(0))
        .unwrap_or(0)
        .saturating_add(1);
    let now = now_rfc3339();
    tx.execute(
        "INSERT INTO source_embedding_state (source_id, project_id, generation, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(source_id) DO UPDATE SET
            project_id = excluded.project_id,
            generation = excluded.generation,
            updated_at = excluded.updated_at",
        params![
            source_id,
            project_id,
            i64::try_from(generation).unwrap_or(i64::MAX),
            now
        ],
    )?;
    tx.execute(
        "UPDATE source_embeddings
         SET status = 'stale', updated_at = ?2
         WHERE source_id = ?1 AND status = 'current'",
        params![source_id, now],
    )?;
    match queue {
        Some((model, max_chunks)) => {
            let total = u32::try_from(chunk_count)
                .unwrap_or(u32::MAX)
                .min(max_chunks.clamp(1, 500));
            tx.execute(
                "INSERT INTO source_embedding_jobs
                 (source_id, project_id, generation, model, status, attempts,
                  chunks_total, chunks_done, last_error, next_attempt_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 'pending', 0, ?5, 0, NULL, NULL, ?6)
                 ON CONFLICT(source_id) DO UPDATE SET
                    project_id = excluded.project_id,
                    generation = excluded.generation,
                    model = excluded.model,
                    status = 'pending',
                    attempts = 0,
                    chunks_total = excluded.chunks_total,
                    chunks_done = 0,
                    last_error = NULL,
                    next_attempt_at = NULL,
                    updated_at = excluded.updated_at",
                params![
                    source_id,
                    project_id,
                    i64::try_from(generation).unwrap_or(i64::MAX),
                    model,
                    i64::from(total),
                    now
                ],
            )?;
        }
        None => {
            tx.execute(
                "DELETE FROM source_embedding_jobs WHERE source_id = ?1",
                params![source_id],
            )?;
        }
    }
    Ok(generation)
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let mut truncated = value
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect::<String>();
    truncated.push('…');
    truncated
}

fn configured_embedding_model_tx(tx: &Transaction<'_>, project_id: &str) -> Result<Option<String>> {
    let raw: Option<Option<String>> = tx
        .query_row(
            "SELECT embedding_json FROM project_memory_policies WHERE project_id = ?1",
            params![project_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(Some(raw)) = raw else {
        return Ok(None);
    };
    let Ok(policy) = serde_json::from_str::<MemoryEmbeddingPolicy>(&raw) else {
        return Ok(None);
    };
    if !policy.is_configured() {
        return Ok(None);
    }
    Ok(policy.model.filter(|model| !model.trim().is_empty()))
}

fn enqueue_memory_embedding_job_tx(tx: &Transaction<'_>, memory: &MemoryItem) -> Result<()> {
    if !matches!(memory.status.as_str(), "active" | "stale") {
        return Ok(());
    }
    let Some(model) = configured_embedding_model_tx(tx, &memory.project_id)? else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO memory_embedding_jobs
         (memory_id, model, status, attempts, last_error, next_attempt_at, updated_at)
         VALUES (?1, ?2, 'pending', 0, NULL, NULL, ?3)
         ON CONFLICT(memory_id) DO UPDATE SET
            model = excluded.model,
            status = 'pending',
            attempts = 0,
            last_error = NULL,
            next_attempt_at = NULL,
            updated_at = excluded.updated_at",
        params![memory.id, model, now_rfc3339()],
    )?;
    Ok(())
}

fn optional_count_to_db(value: Option<u32>) -> i64 {
    value.map_or(0, i64::from)
}

fn optional_count_from_db(value: i64) -> Option<u32> {
    u32::try_from(value).ok().filter(|value| *value > 0)
}

fn insert_memory_tx(tx: &Transaction<'_>, memory: &MemoryItem) -> Result<()> {
    tx.execute(
        "INSERT INTO memories
         (id, session_id, project_id, agent_id, agent_name, kind, title, body, tags, created_at,
          status, source, evidence, supersedes, superseded_by, pinned, use_count, last_used_at,
          last_verified_at, verify_after, stale_reason)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                 ?18, ?19, ?20, ?21)",
        params![
            &memory.id,
            &memory.session_id,
            &memory.project_id,
            &memory.agent_id,
            &memory.agent_name,
            &memory.kind,
            &memory.title,
            &memory.body,
            serde_json::to_string(&memory.tags)?,
            &memory.created_at,
            if memory.status.is_empty() {
                "active"
            } else {
                &memory.status
            },
            if memory.source.is_empty() {
                "agent"
            } else {
                &memory.source
            },
            serde_json::to_string(&memory.evidence)?,
            serde_json::to_string(&memory.supersedes)?,
            &memory.superseded_by,
            if memory.pinned { 1 } else { 0 },
            i64::from(memory.use_count),
            &memory.last_used_at,
            &memory.last_verified_at,
            &memory.verify_after,
            &memory.stale_reason
        ],
    )?;
    // Derived indexing is queued in the same transaction as the memory write.
    // A failure to enqueue is a real local error; the memory write rolls back
    // rather than silently missing its job. Embedding *calls* are never made
    // here and therefore can never fail the write.
    enqueue_memory_embedding_job_tx(tx, memory)?;
    Ok(())
}

fn update_memory_projection_tx(tx: &Transaction<'_>, memory: &MemoryItem) -> Result<()> {
    tx.execute(
        "UPDATE memories SET
             tags = ?2,
             status = ?3,
             source = ?4,
             evidence = ?5,
             supersedes = ?6,
             superseded_by = ?7,
             pinned = ?8,
             use_count = ?9,
             last_used_at = ?10,
             last_verified_at = ?11,
             verify_after = ?12,
             stale_reason = ?13
         WHERE id = ?1",
        params![
            &memory.id,
            serde_json::to_string(&memory.tags)?,
            &memory.status,
            &memory.source,
            serde_json::to_string(&memory.evidence)?,
            serde_json::to_string(&memory.supersedes)?,
            &memory.superseded_by,
            if memory.pinned { 1 } else { 0 },
            i64::from(memory.use_count),
            &memory.last_used_at,
            &memory.last_verified_at,
            &memory.verify_after,
            &memory.stale_reason
        ],
    )?;
    if matches!(memory.status.as_str(), "archived" | "superseded") {
        tx.execute(
            "DELETE FROM memory_embeddings WHERE memory_id = ?1",
            params![&memory.id],
        )?;
        tx.execute(
            "DELETE FROM memory_embedding_jobs WHERE memory_id = ?1",
            params![&memory.id],
        )?;
        tx.execute(
            "DELETE FROM memory_embedding_assignments WHERE memory_id = ?1",
            params![&memory.id],
        )?;
    }
    Ok(())
}

fn replace_session_memories_tx(
    tx: &Transaction<'_>,
    session_id: &str,
    memories: &[MemoryItem],
) -> Result<()> {
    // Usage rows cascade with memory deletion. Preserve the observed
    // (memory, session) pairs across repair so replaying a brief stays
    // idempotent for rows that still exist.
    let usage = {
        let mut stmt = tx.prepare(
            "SELECT u.memory_id, u.session_id, u.used_at
             FROM memory_usage u
             JOIN memories m ON m.id = u.memory_id
             WHERE m.session_id = ?1",
        )?;
        let rows = stmt.query_map(params![session_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    tx.execute(
        "DELETE FROM memories WHERE session_id = ?1",
        params![session_id],
    )?;
    for memory in memories {
        insert_memory_tx(tx, memory)?;
    }
    for (memory_id, using_session_id, used_at) in usage {
        tx.execute(
            "INSERT OR IGNORE INTO memory_usage (memory_id, session_id, used_at)
             SELECT id, ?2, ?3 FROM memories WHERE id = ?1",
            params![memory_id, using_session_id, used_at],
        )?;
    }
    Ok(())
}

fn get_memory_tx(conn: &Connection, id: &str) -> Result<Option<MemoryItem>> {
    conn.query_row(
        "SELECT id, session_id, project_id, agent_id, agent_name, kind, title, body,
                tags, created_at, status, source, evidence, supersedes, superseded_by,
                pinned, use_count, last_used_at, last_verified_at, verify_after, stale_reason
         FROM memories WHERE id = ?1",
        params![id],
        map_memory_row,
    )
    .optional()
    .map_err(Into::into)
}

const MEMORY_CONFLICT_COLUMNS: &str = "id, project_id, session_id, memory_a_id, memory_b_id,
    memory_a_title, memory_b_title, memory_a_kind, memory_b_kind, memory_a_excerpt,
    memory_b_excerpt, scope_kind, scope_value, reason, status, detected_at, resolved_at,
    resolution, note";
const MAX_CONFLICT_MEMORIES: usize = 5_000;
const MAX_CONFLICT_PAIRS_PER_GROUP: usize = 50;
const MAX_CONFLICT_PAIRS_TOTAL: usize = 500;
const MEMORY_CONFLICT_EXCERPT_CHARS: usize = 600;

fn map_memory_conflict_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryConflict> {
    Ok(MemoryConflict {
        id: row.get(0)?,
        project_id: row.get(1)?,
        session_id: row.get(2)?,
        memory_a_id: row.get(3)?,
        memory_b_id: row.get(4)?,
        memory_a_title: row.get(5)?,
        memory_b_title: row.get(6)?,
        memory_a_kind: row.get(7)?,
        memory_b_kind: row.get(8)?,
        memory_a_excerpt: row.get(9)?,
        memory_b_excerpt: row.get(10)?,
        scope_kind: row.get(11)?,
        scope_value: row.get(12)?,
        reason: row.get(13)?,
        status: row.get(14)?,
        detected_at: row.get(15)?,
        resolved_at: row.get(16)?,
        resolution: row.get(17)?,
        note: row.get(18)?,
    })
}

fn get_memory_conflict_tx(conn: &Connection, id: &str) -> Result<Option<MemoryConflict>> {
    conn.query_row(
        &format!("SELECT {MEMORY_CONFLICT_COLUMNS} FROM memory_conflicts WHERE id = ?1"),
        params![id],
        map_memory_conflict_row,
    )
    .optional()
    .map_err(Into::into)
}

fn list_memory_conflicts_conn(
    conn: &Connection,
    project_id: &str,
    status: Option<&str>,
    limit: Option<u32>,
) -> Result<Vec<MemoryConflict>> {
    let limit = i64::from(limit.unwrap_or(500).clamp(1, 1_000));
    let mut stmt = conn.prepare(&format!(
        "SELECT {MEMORY_CONFLICT_COLUMNS}
         FROM memory_conflicts
         WHERE project_id = ?1 AND (?2 IS NULL OR status = ?2)
         ORDER BY scope_kind ASC, scope_value ASC, memory_a_id ASC, memory_b_id ASC,
                  detected_at DESC, id ASC
         LIMIT ?3"
    ))?;
    let rows = stmt.query_map(params![project_id, status, limit], map_memory_conflict_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

fn update_memory_conflict_tx(tx: &Transaction<'_>, conflict: &MemoryConflict) -> Result<()> {
    tx.execute(
        "UPDATE memory_conflicts SET
             memory_a_title = ?2,
             memory_b_title = ?3,
             memory_a_kind = ?4,
             memory_b_kind = ?5,
             memory_a_excerpt = ?6,
             memory_b_excerpt = ?7,
             scope_kind = ?8,
             scope_value = ?9,
             reason = ?10,
             status = ?11,
             detected_at = ?12,
             resolved_at = ?13,
             resolution = ?14,
             note = ?15
         WHERE id = ?1",
        params![
            &conflict.id,
            &conflict.memory_a_title,
            &conflict.memory_b_title,
            &conflict.memory_a_kind,
            &conflict.memory_b_kind,
            &conflict.memory_a_excerpt,
            &conflict.memory_b_excerpt,
            &conflict.scope_kind,
            &conflict.scope_value,
            &conflict.reason,
            &conflict.status,
            &conflict.detected_at,
            &conflict.resolved_at,
            &conflict.resolution,
            &conflict.note,
        ],
    )?;
    Ok(())
}

fn upsert_memory_conflict_tx(tx: &Transaction<'_>, conflict: &MemoryConflict) -> Result<()> {
    tx.execute(
        "INSERT INTO memory_conflicts
         (id, project_id, session_id, memory_a_id, memory_b_id, memory_a_title, memory_b_title,
          memory_a_kind, memory_b_kind, memory_a_excerpt, memory_b_excerpt, scope_kind,
          scope_value, reason, status, detected_at, resolved_at, resolution, note)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                 ?17, ?18, ?19)
         ON CONFLICT(id) DO UPDATE SET
             memory_a_title = excluded.memory_a_title,
             memory_b_title = excluded.memory_b_title,
             memory_a_kind = excluded.memory_a_kind,
             memory_b_kind = excluded.memory_b_kind,
             memory_a_excerpt = excluded.memory_a_excerpt,
             memory_b_excerpt = excluded.memory_b_excerpt,
             scope_kind = excluded.scope_kind,
             scope_value = excluded.scope_value,
             reason = excluded.reason,
             status = excluded.status,
             detected_at = excluded.detected_at,
             resolved_at = excluded.resolved_at,
             resolution = excluded.resolution,
             note = excluded.note",
        params![
            &conflict.id,
            &conflict.project_id,
            &conflict.session_id,
            &conflict.memory_a_id,
            &conflict.memory_b_id,
            &conflict.memory_a_title,
            &conflict.memory_b_title,
            &conflict.memory_a_kind,
            &conflict.memory_b_kind,
            &conflict.memory_a_excerpt,
            &conflict.memory_b_excerpt,
            &conflict.scope_kind,
            &conflict.scope_value,
            &conflict.reason,
            &conflict.status,
            &conflict.detected_at,
            &conflict.resolved_at,
            &conflict.resolution,
            &conflict.note,
        ],
    )?;
    Ok(())
}

fn replace_session_memory_conflicts_tx(
    tx: &Transaction<'_>,
    session_id: &str,
    conflicts: &[MemoryConflict],
) -> Result<()> {
    tx.execute(
        "DELETE FROM memory_conflicts WHERE session_id = ?1",
        params![session_id],
    )?;
    for conflict in conflicts {
        upsert_memory_conflict_tx(tx, conflict)?;
    }
    Ok(())
}

fn active_memories_with_evidence_tx(
    conn: &Connection,
    project_id: &str,
    limit: usize,
) -> Result<Vec<MemoryItem>> {
    let mut stmt = conn.prepare(
        "SELECT id, session_id, project_id, agent_id, agent_name, kind, title, body,
                tags, created_at, status, source, evidence, supersedes, superseded_by,
                pinned, use_count, last_used_at, last_verified_at, verify_after, stale_reason
         FROM memories
         WHERE project_id = ?1 AND status = 'active'
         ORDER BY id ASC
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![project_id, limit as i64], map_memory_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

fn detect_memory_conflicts(
    project_id: &str,
    memories: &[MemoryItem],
    detected_at: &str,
) -> Vec<MemoryConflict> {
    let mut groups: std::collections::BTreeMap<(String, String), Vec<ConflictCandidate>> =
        std::collections::BTreeMap::new();
    for memory in memories {
        let mut seen_scopes = std::collections::BTreeSet::new();
        for evidence in &memory.evidence {
            let scope_kind = match evidence.kind.as_str() {
                "path" if matches!(memory.kind.as_str(), "decision" | "convention" | "fact") => {
                    "path"
                }
                "task" if matches!(memory.kind.as_str(), "verification" | "task_result") => "task",
                _ => continue,
            };
            let scope_value = evidence.reference.trim();
            if scope_value.is_empty()
                || !seen_scopes.insert((scope_kind.to_string(), scope_value.to_string()))
            {
                continue;
            }
            groups
                .entry((scope_kind.to_string(), scope_value.to_string()))
                .or_default()
                .push(ConflictCandidate {
                    memory: memory.clone(),
                    scope_kind,
                    scope_value: scope_value.to_string(),
                });
        }
    }

    let mut conflicts = Vec::new();
    let mut total_pairs = 0usize;
    for ((scope_kind, scope_value), mut group) in groups {
        group.sort_by(|left, right| left.memory.id.cmp(&right.memory.id));
        let mut group_pairs = 0usize;
        'group: for left in 0..group.len() {
            for right in (left + 1)..group.len() {
                if total_pairs >= MAX_CONFLICT_PAIRS_TOTAL
                    || group_pairs >= MAX_CONFLICT_PAIRS_PER_GROUP
                {
                    break 'group;
                }
                let memory_a = &group[left].memory;
                let memory_b = &group[right].memory;
                if normalize_memory_body(&memory_a.body) == normalize_memory_body(&memory_b.body) {
                    continue;
                }
                let reason = format!(
                    "Both active memories cite {scope_kind} {scope_value} and have different bodies."
                );
                conflicts.push(MemoryConflict {
                    id: memory_conflict_id(
                        project_id,
                        &scope_kind,
                        &scope_value,
                        memory_a,
                        memory_b,
                    ),
                    project_id: project_id.to_string(),
                    session_id: memory_a.session_id.clone(),
                    memory_a_id: memory_a.id.clone(),
                    memory_b_id: memory_b.id.clone(),
                    memory_a_title: memory_a.title.clone(),
                    memory_b_title: memory_b.title.clone(),
                    memory_a_kind: memory_a.kind.clone(),
                    memory_b_kind: memory_b.kind.clone(),
                    memory_a_excerpt: bounded_excerpt(
                        &memory_a.body,
                        MEMORY_CONFLICT_EXCERPT_CHARS,
                    ),
                    memory_b_excerpt: bounded_excerpt(
                        &memory_b.body,
                        MEMORY_CONFLICT_EXCERPT_CHARS,
                    ),
                    scope_kind: group[left].scope_kind.to_string(),
                    scope_value: group[left].scope_value.clone(),
                    reason,
                    status: "open".to_string(),
                    detected_at: detected_at.to_string(),
                    resolved_at: None,
                    resolution: None,
                    note: None,
                });
                total_pairs += 1;
                group_pairs += 1;
            }
        }
    }
    conflicts.sort_by(|left, right| {
        left.scope_kind
            .cmp(&right.scope_kind)
            .then_with(|| left.scope_value.cmp(&right.scope_value))
            .then_with(|| left.memory_a_id.cmp(&right.memory_a_id))
            .then_with(|| left.memory_b_id.cmp(&right.memory_b_id))
    });
    conflicts
}

fn memory_conflict_id(
    project_id: &str,
    scope_kind: &str,
    scope_value: &str,
    memory_a: &MemoryItem,
    memory_b: &MemoryItem,
) -> String {
    let (first, second) = if memory_a.id <= memory_b.id {
        (memory_a, memory_b)
    } else {
        (memory_b, memory_a)
    };
    let mut hasher = Sha256::new();
    hasher.update(project_id.as_bytes());
    hasher.update(b"|");
    hasher.update(scope_kind.as_bytes());
    hasher.update(b"|");
    hasher.update(scope_value.as_bytes());
    hasher.update(b"|");
    hasher.update(first.id.as_bytes());
    hasher.update(b"|");
    hasher.update(second.id.as_bytes());
    hasher.update(b"|");
    hasher.update(memory_body_hash(&first.body).as_bytes());
    hasher.update(b"|");
    hasher.update(memory_body_hash(&second.body).as_bytes());
    format!("{:x}", hasher.finalize())
        .chars()
        .take(32)
        .collect()
}

fn memory_body_hash(body: &str) -> String {
    let normalized = normalize_memory_body(body);
    format!("{:x}", Sha256::digest(normalized.as_bytes()))
}

fn normalize_memory_body(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn bounded_excerpt(value: &str, max_chars: usize) -> String {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut excerpt = collapsed
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect::<String>();
    excerpt.push('…');
    excerpt
}

fn normalize_memory_key(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn active_memory_for_key_tx(
    conn: &Connection,
    project_id: &str,
    kind: &str,
    title: &str,
) -> Result<Option<MemoryItem>> {
    let key_kind = normalize_memory_key(kind);
    let key_title = normalize_memory_key(title);
    let mut stmt = conn.prepare(
        "SELECT id, session_id, project_id, agent_id, agent_name, kind, title, body,
                tags, created_at, status, source, evidence, supersedes, superseded_by,
                pinned, use_count, last_used_at, last_verified_at, verify_after, stale_reason
         FROM memories
         WHERE project_id = ?1 AND status = 'active'
         ORDER BY created_at DESC, id ASC",
    )?;
    let rows = stmt.query_map(params![project_id], map_memory_row)?;
    for row in rows {
        let memory = row?;
        if normalize_memory_key(&memory.kind) == key_kind
            && normalize_memory_key(&memory.title) == key_title
        {
            return Ok(Some(memory));
        }
    }
    Ok(None)
}

fn like_memory_lexical(memory: &MemoryItem, query: &str) -> f64 {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return 0.0;
    }
    let title = memory.title.to_lowercase();
    let body = memory.body.to_lowercase();
    let tags = memory.tags.join(" ").to_lowercase();
    let mut score: f64 = 0.0;
    if title.contains(&query) {
        score += 0.7;
    } else if body.contains(&query) {
        score += 0.4;
    } else if tags.contains(&query) {
        score += 0.3;
    }
    for term in query.split_whitespace() {
        if title.contains(term) {
            score += 0.15;
        }
        if body.contains(term) {
            score += 0.05;
        }
        if tags.contains(term) {
            score += 0.05;
        }
    }
    score.min(1.0)
}

/// Status/kind vocabularies are application-controlled, but cap the number of
/// groups anyway so a corrupted or imported database cannot create unbounded
/// metric cardinality. `table` and `column` are fixed call-site literals.
const MAX_METRIC_GROUPS: usize = 64;

/// Terminal preemptions grouped by phase and reason. Only the authoritative
/// `session.preempted` event is counted, so provider/tool sub-events cannot
/// double-count one run. The payload is parsed in Rust because SQLite JSON1 is
/// not guaranteed on every supported build.
fn preemption_metric_counts(conn: &Connection) -> Result<(Vec<MetricCount>, Vec<MetricCount>)> {
    let mut stmt = conn.prepare(
        "SELECT payload FROM events
         WHERE type = 'session.preempted'
         ORDER BY created_at DESC, seq DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![MAX_METRIC_GROUPS as i64 * 20], |row| {
        row.get::<_, String>(0)
    })?;
    let mut phases: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
    let mut reasons: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
    for payload in rows {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&payload?) else {
            continue;
        };
        if value.get("terminal").and_then(serde_json::Value::as_bool) == Some(false) {
            continue;
        }
        if let Some(phase) = value
            .get("phase")
            .and_then(serde_json::Value::as_str)
            .filter(|phase| matches!(*phase, "provider" | "tool" | "queue"))
        {
            *phases.entry(phase.to_string()).or_default() += 1;
        }
        if let Some(reason) = value
            .get("reason")
            .and_then(serde_json::Value::as_str)
            .filter(|reason| matches!(*reason, "wall_clock" | "explicit" | "tool_deadline"))
        {
            *reasons.entry(reason.to_string()).or_default() += 1;
        }
    }
    Ok((
        phases
            .into_iter()
            .map(|(key, count)| MetricCount { key, count })
            .collect(),
        reasons
            .into_iter()
            .map(|(key, count)| MetricCount { key, count })
            .collect(),
    ))
}

fn bounded_metric_counts(conn: &Connection, table: &str, column: &str) -> Result<Vec<MetricCount>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {column}, COUNT(*) FROM {table}
         GROUP BY {column} ORDER BY {column} ASC LIMIT ?1"
    ))?;
    let rows = stmt.query_map(params![MAX_METRIC_GROUPS as i64], |row| {
        let count: i64 = row.get(1)?;
        Ok(MetricCount {
            key: row.get(0)?,
            count: count.max(0) as u64,
        })
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

fn memory_count_group(
    conn: &Connection,
    project_id: &str,
    column: &str,
) -> Result<Vec<MemoryStatCount>> {
    // `column` is only ever a fixed call-site literal, never user input.
    let mut stmt = conn.prepare(&format!(
        "SELECT {column}, COUNT(*) FROM memories WHERE project_id = ?1 GROUP BY {column}"
    ))?;
    let rows = stmt.query_map(params![project_id], |row| {
        let count: i64 = row.get(1)?;
        Ok(MemoryStatCount {
            key: row.get(0)?,
            count: u32::try_from(count).unwrap_or(u32::MAX),
        })
    })?;
    let mut counts = rows.collect::<Result<Vec<_>, _>>()?;
    counts.sort_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then_with(|| left.key.cmp(&right.key))
    });
    Ok(counts)
}

fn parse_rfc3339(value: &str) -> Option<time::OffsetDateTime> {
    time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339).ok()
}

fn ensure_column(conn: &Connection, table: &str, column: &str, decl: &str) -> Result<()> {
    let names = {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    if !names.iter().any(|name| name == column) {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"),
            [],
        )?;
    }
    Ok(())
}

fn detect_default_branch(root: &Path) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["symbolic-ref", "--short", "HEAD"])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if branch.is_empty() {
                "main".to_string()
            } else {
                branch
            }
        }
        _ => "main".to_string(),
    }
}

fn fts_query(input: &str) -> Option<String> {
    let terms = input
        .split_whitespace()
        .filter_map(|term| {
            let term = term.trim_matches(|character: char| {
                !character.is_alphanumeric() && character != '_' && character != '-'
            });
            if term.is_empty() {
                None
            } else {
                Some(format!("\"{}\"*", term.replace('"', "\"\"")))
            }
        })
        .collect::<Vec<_>>();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

fn map_acp_agent(row: &rusqlite::Row<'_>) -> rusqlite::Result<AcpAgent> {
    let args: String = row.get(3)?;
    let env: String = row.get(4)?;
    let transport: String = row.get(9)?;
    let headers: String = row.get(12)?;
    Ok(AcpAgent {
        id: row.get(0)?,
        name: row.get(1)?,
        command: row.get(2)?,
        args: decode_stored_json(3, "ACP agent args", &args)?,
        env: decode_stored_json(4, "ACP agent env", &env)?,
        enabled: row.get::<_, i64>(5)? != 0,
        auto_approve: row.get::<_, i64>(6)? != 0,
        timeout_secs: row.get::<_, i64>(7)? as u64,
        created_at: row.get(8)?,
        transport: AcpTransport::parse(&transport).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                9,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("malformed stored ACP transport {transport:?}"),
                )),
            )
        })?,
        endpoint: row.get(10)?,
        auth_header_env: row.get(11)?,
        headers: decode_stored_json(12, "ACP agent headers", &headers)?,
        connect_timeout_secs: row.get::<_, i64>(13)?.max(1) as u64,
        allow_remote: row.get::<_, i64>(14)? != 0,
    })
}

fn map_mcp_server(row: &rusqlite::Row<'_>) -> rusqlite::Result<McpServer> {
    let args: String = row.get(3)?;
    let env: String = row.get(4)?;
    let transport: String = row.get(7)?;
    let headers: String = row.get(9)?;
    Ok(McpServer {
        id: row.get(0)?,
        name: row.get(1)?,
        command: row.get(2)?,
        args: decode_stored_json(3, "MCP server args", &args)?,
        env: decode_stored_json(4, "MCP server env", &env)?,
        enabled: row.get::<_, i64>(5)? != 0,
        created_at: row.get(6)?,
        transport: match transport.as_str() {
            "http" => McpTransport::Http,
            "sse" => McpTransport::Sse,
            "stdio" | "" => McpTransport::Stdio,
            other => {
                return Err(rusqlite::Error::FromSqlConversionFailure(
                    7,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("malformed stored MCP transport {other:?}"),
                    )),
                ));
            }
        },
        url: row.get(8)?,
        headers: decode_stored_json(9, "MCP server headers", &headers)?,
    })
}

fn transport_name(transport: McpTransport) -> &'static str {
    match transport {
        McpTransport::Stdio => "stdio",
        McpTransport::Http => "http",
        McpTransport::Sse => "sse",
    }
}

fn map_progress_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(u64, ProgressRound)> {
    let plan_revision = row.get::<_, i64>(0)?.max(0) as u64;
    let satisfied = row.get::<_, String>(5)?;
    let in_loop = row.get::<_, String>(6)?;
    let progressing = row.get::<_, String>(7)?;
    let blockers = row.get::<_, String>(8)?;
    let evidence = row.get::<_, String>(11)?;
    Ok((
        plan_revision,
        ProgressRound {
            round_id: row.get(1)?,
            agent_id: row.get(2)?,
            agent_name: row.get(3)?,
            task_id: row.get(4)?,
            satisfied: decode_stored_json(5, "progress satisfied", &satisfied)?,
            in_loop: decode_stored_json(6, "progress in_loop", &in_loop)?,
            progressing: decode_stored_json(7, "progress progressing", &progressing)?,
            blockers: decode_stored_json(8, "progress blockers", &blockers)?,
            next_task: row.get(9)?,
            instruction: row.get(10)?,
            evidence: decode_stored_json(11, "progress evidence", &evidence)?,
            created_at: Some(row.get(12)?),
        },
    ))
}

fn map_progress_round(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProgressRound> {
    let satisfied = row.get::<_, String>(4)?;
    let in_loop = row.get::<_, String>(5)?;
    let progressing = row.get::<_, String>(6)?;
    let blockers = row.get::<_, String>(7)?;
    let evidence = row.get::<_, String>(10)?;
    Ok(ProgressRound {
        round_id: row.get(0)?,
        agent_id: row.get(1)?,
        agent_name: row.get(2)?,
        task_id: row.get(3)?,
        satisfied: decode_stored_json(4, "progress satisfied", &satisfied)?,
        in_loop: decode_stored_json(5, "progress in_loop", &in_loop)?,
        progressing: decode_stored_json(6, "progress progressing", &progressing)?,
        blockers: decode_stored_json(7, "progress blockers", &blockers)?,
        next_task: row.get(8)?,
        instruction: row.get(9)?,
        evidence: decode_stored_json(10, "progress evidence", &evidence)?,
        created_at: Some(row.get(11)?),
    })
}

fn map_question(row: &rusqlite::Row<'_>) -> rusqlite::Result<Question> {
    let options: String = row.get(5)?;
    Ok(Question {
        id: row.get(0)?,
        session_id: row.get(1)?,
        agent_id: row.get(2)?,
        agent_name: row.get(3)?,
        question: row.get(4)?,
        options: decode_stored_json(5, "question options", &options)?,
        status: row.get(6)?,
        answer: row.get(7)?,
        created_at: row.get(8)?,
        answered_at: row.get(9)?,
    })
}

#[cfg(test)]
pub(crate) fn test_map_question(row: &rusqlite::Row<'_>) -> rusqlite::Result<Question> {
    map_question(row)
}

/// Emit one or more bounded `test_cache.pruned` events for a session. Chunking
/// keeps each event small while ensuring replay removes every pruned row.
fn emit_test_cache_prune_events_tx(
    tx: &Transaction<'_>,
    session_id: &str,
    ids: &[String],
    reason: &str,
) -> Result<Vec<Event>> {
    let mut events = Vec::new();
    for chunk in ids.chunks(256) {
        events.push(insert_event_tx(
            tx,
            session_id,
            "test_cache.pruned",
            serde_json::json!({
                "ids": chunk,
                "reason": reason,
            }),
        )?);
    }
    Ok(events)
}

fn map_stored_test_result(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredTestResult> {
    let covered_paths: String = row.get(15)?;
    let warnings: String = row.get(16)?;
    let entry = TestCacheEntry {
        id: row.get(0)?,
        project_id: row.get(1)?,
        session_id: row.get(2)?,
        kind: row.get(3)?,
        command: row.get(4)?,
        command_source: row.get(5)?,
        key_version: row.get::<_, i64>(6)?.max(0) as u32,
        cache_key: row.get(7)?,
        inputs_hash: row.get(8)?,
        impact_generation: row.get(9)?,
        status: row.get(10)?,
        exit_code: row.get(11)?,
        duration_ms: row.get::<_, i64>(12)?.max(0) as u64,
        output_ref: row.get(13)?,
        output_bytes: row.get::<_, i64>(14)?.max(0) as u64,
        covered_paths: decode_stored_json(15, "test result covered_paths", &covered_paths)?,
        warnings: decode_stored_json(16, "test result warnings", &warnings)?,
        warning_count: row.get::<_, i64>(17)?.max(0) as u64,
        failure_count: row.get::<_, i64>(18)?.max(0) as u64,
        created_at: row.get(20)?,
        expires_at: row.get(21)?,
        hit_count: row.get::<_, i64>(22)?.max(0) as u64,
        last_hit_at: row.get(23)?,
    };
    Ok(StoredTestResult {
        entry,
        result_json: row.get(19)?,
    })
}

fn insert_test_result_tx(
    tx: &Transaction<'_>,
    entry: &TestCacheEntry,
    result_json: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO test_results
         (id, project_id, session_id, kind, command, command_source, key_version,
          cache_key, inputs_hash, impact_generation, status, exit_code, duration_ms,
          output_ref, output_bytes, covered_paths, warnings, warning_count,
          failure_count, result_json, created_at, expires_at, hit_count, last_hit_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                 ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)",
        params![
            entry.id,
            entry.project_id,
            entry.session_id,
            entry.kind,
            entry.command,
            entry.command_source,
            i64::from(entry.key_version),
            entry.cache_key,
            entry.inputs_hash,
            entry.impact_generation,
            entry.status,
            entry.exit_code,
            entry.duration_ms as i64,
            entry.output_ref,
            entry.output_bytes as i64,
            serde_json::to_string(&entry.covered_paths)?,
            serde_json::to_string(&entry.warnings)?,
            entry.warning_count as i64,
            entry.failure_count as i64,
            bounded_test_result_preview(result_json),
            entry.created_at,
            entry.expires_at,
            entry.hit_count as i64,
            entry.last_hit_at,
        ],
    )?;
    Ok(())
}

/// Event payloads and projection rows are bounded. A cached result still
/// carries its status, exit code, warnings, and failure count even when the
/// structured preview was clipped; the full body remains behind `output_ref`.
fn bounded_test_result_preview(result_json: &str) -> String {
    const MAX_PREVIEW_BYTES: usize = 8 * 1024;
    if result_json.len() <= MAX_PREVIEW_BYTES {
        return result_json.to_string();
    }
    let mut end = MAX_PREVIEW_BYTES;
    while end > 0 && !result_json.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}… (cached structured result truncated at {MAX_PREVIEW_BYTES} bytes)",
        &result_json[..end]
    )
}

fn escape_like(query: &str) -> String {
    query
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn search_snippet(text: &str, query: &str) -> String {
    // ST-21: map lowercased characters back to their original character
    // indices. Unicode case folding can change length (for example `İ`
    // lowercases to `i` + a combining mark), so slicing the original string by
    // lowercased char offsets can shift the excerpt or lose the match.
    let chars = text.chars().collect::<Vec<_>>();
    let mut lower = String::new();
    let mut lower_to_original: Vec<usize> = Vec::with_capacity(chars.len() + 1);
    for (index, character) in chars.iter().enumerate() {
        for lowered in character.to_lowercase() {
            lower.push(lowered);
            lower_to_original.push(index);
        }
    }
    lower_to_original.push(chars.len());
    let needle = query
        .split_whitespace()
        .map(str::to_lowercase)
        .find(|term| !term.is_empty() && lower.contains(term))
        .unwrap_or_else(|| query.to_lowercase());
    let (original_start, original_match_len) = match lower.find(&needle) {
        Some(byte_start) => {
            let lower_char_start = lower[..byte_start].chars().count();
            let lower_char_len = needle.chars().count().max(1);
            let original_start = lower_to_original
                .get(lower_char_start)
                .copied()
                .unwrap_or(chars.len())
                .min(chars.len());
            let original_end = lower_to_original
                .get(lower_char_start.saturating_add(lower_char_len))
                .copied()
                .unwrap_or(chars.len())
                .min(chars.len());
            (
                original_start,
                original_end.saturating_sub(original_start).max(1),
            )
        }
        None => (0, 1),
    };
    let from = original_start.saturating_sub(60).min(chars.len());
    let to = (original_start + original_match_len + 120).min(chars.len());
    let mut snippet = chars[from..to]
        .iter()
        .collect::<String>()
        .replace(['\n', '\r', '\t'], " ");
    if from > 0 {
        snippet.insert(0, '…');
    }
    if to < chars.len() {
        snippet.push('…');
    }
    snippet
}

