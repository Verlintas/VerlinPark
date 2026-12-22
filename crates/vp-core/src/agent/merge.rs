use super::*;

pub(super) fn verifier_provenance_for_entry(entry: &MergeQueueEntry) -> VerifierProvenance {
    if entry.source == MERGE_SOURCE_REMOTE {
        VerifierProvenance {
            source: Some(MERGE_SOURCE_REMOTE.to_string()),
            remote_host: entry.remote_host.clone(),
            remote_branch: entry.remote_branch.clone(),
            bundle_sha256: entry.bundle_sha256.clone(),
            environment_caveat: Some(crate::remote_integration::environment_caveat().to_string()),
        }
    } else {
        VerifierProvenance::default()
    }
}

pub(super) fn remote_integrator_spec(
    session: &Session,
    worktree: &Path,
    branch: &str,
    base_commit: &str,
) -> AgentSpec {
    AgentSpec {
        id: "remote-integrator".to_string(),
        role: AgentRole::Manager,
        name: "Remote Integrator".to_string(),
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
        worktree: worktree.to_path_buf(),
        branch: branch.to_string(),
        session_worktree: session
            .worktree
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| worktree.to_path_buf()),
        session_branch: session.branch.clone().unwrap_or_else(|| branch.to_string()),
        write_scope: Vec::new(),
        base_commit: base_commit.to_string(),
        workspace_id: None,
        session_workspace_id: None,
        parent_workspace_id: None,
    }
}

pub(super) async fn delete_helper_bundle(
    workspace: &crate::remote::RemoteWorkspace,
    bundle_id: &str,
    operation_id: &str,
) {
    let _ = workspace
        .git_bundle_delete(vp_remote::GitBundleDeleteParams {
            bundle_id: bundle_id.to_string(),
            operation_id: Some(operation_id.to_string()),
        })
        .await;
}

/// Download a bundle in bounded chunks, verifying every chunk hash and the
/// total hash. The helper bundle is deleted on both success and failure; a
/// partial local file is never imported.
#[allow(clippy::too_many_arguments)]
pub(super) async fn download_remote_bundle(
    workspace: &crate::remote::RemoteWorkspace,
    session_id: &str,
    branch: &str,
    max_bytes: u64,
    chunk_bytes: u64,
    expected_commit: Option<&str>,
    base_commit: Option<&str>,
    import_id: &str,
    data_dir: &Path,
) -> Result<(PathBuf, RemoteBundleSummary), RemoteIntegrationFailure> {
    let operation_base = format!("remote-bundle:{session_id}:{import_id}");
    let created = workspace
        .git_bundle_create(vp_remote::GitBundleCreateParams {
            branch: branch.to_string(),
            base: base_commit.map(str::to_string),
            max_bytes,
            chunk_bytes,
            operation_id: Some(format!("{operation_base}:create")),
        })
        .await
        .map_err(|error| {
            RemoteIntegrationFailure::new(
                ToolErrorCode::REMOTE_GIT_FAILED,
                format!("remote bundle export failed: {error}"),
            )
        })?;
    if created.bytes == 0 || created.bytes > max_bytes {
        delete_helper_bundle(
            workspace,
            &created.bundle_id,
            &format!("{operation_base}:delete"),
        )
        .await;
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_TOO_LARGE,
            format!(
                "remote bundle reported {} bytes; the configured cap is {max_bytes}",
                created.bytes
            ),
        ));
    }
    if let Some(expected) = expected_commit
        && !expected.trim().is_empty()
        && !expected.trim().eq_ignore_ascii_case(&created.head)
    {
        delete_helper_bundle(
            workspace,
            &created.bundle_id,
            &format!("{operation_base}:delete"),
        )
        .await;
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_HEAD_MISMATCH,
            format!(
                "remote branch head {} does not match the expected commit {}",
                created.head,
                expected.trim()
            ),
        ));
    }
    let directory = data_dir.join("tmp").join("remote-bundles");
    tokio::fs::create_dir_all(&directory)
        .await
        .map_err(|error| {
            RemoteIntegrationFailure::new(
                ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
                format!("cannot create local bundle directory: {error}"),
            )
        })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ =
            tokio::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).await;
    }
    let path = directory.join(format!("{import_id}.bundle"));
    let _ = tokio::fs::remove_file(&path).await;
    let result = async {
        let mut file = tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .await
            .map_err(|error| {
                RemoteIntegrationFailure::new(
                    ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
                    format!("cannot create local bundle file: {error}"),
                )
            })?;
        let mut offset = 0u64;
        let mut chunks = 0u32;
        let mut hasher = Sha256::new();
        loop {
            let chunk = workspace
                .git_bundle_read(vp_remote::GitBundleReadParams {
                    bundle_id: created.bundle_id.clone(),
                    offset,
                    limit: chunk_bytes,
                })
                .await
                .map_err(|error| {
                    RemoteIntegrationFailure::new(
                        ToolErrorCode::REMOTE_GIT_FAILED,
                        format!("remote bundle chunk {chunks} failed: {error}"),
                    )
                })?;
            if chunk.bundle_id != created.bundle_id
                || chunk.offset != offset
                || chunk.total_bytes != created.bytes
                || !chunk.total_sha256.eq_ignore_ascii_case(&created.sha256)
            {
                return Err(RemoteIntegrationFailure::new(
                    ToolErrorCode::REMOTE_BUNDLE_TAMPERED,
                    "bundle chunk metadata changed between requests",
                ));
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(chunk.base64.as_bytes())
                .map_err(|error| {
                    RemoteIntegrationFailure::new(
                        ToolErrorCode::REMOTE_BUNDLE_TAMPERED,
                        format!("bundle chunk is not valid base64: {error}"),
                    )
                })?;
            if bytes.len() as u64 != chunk.bytes_read || bytes.len() as u64 > chunk_bytes {
                return Err(RemoteIntegrationFailure::new(
                    ToolErrorCode::REMOTE_BUNDLE_TAMPERED,
                    "bundle chunk length does not match the requested bound",
                ));
            }
            let mut chunk_hasher = Sha256::new();
            chunk_hasher.update(&bytes);
            if format!("{:x}", chunk_hasher.finalize()) != chunk.chunk_sha256 {
                return Err(RemoteIntegrationFailure::new(
                    ToolErrorCode::REMOTE_BUNDLE_TAMPERED,
                    "bundle chunk SHA-256 does not match the helper report",
                ));
            }
            if offset.saturating_add(bytes.len() as u64) > max_bytes {
                return Err(RemoteIntegrationFailure::new(
                    ToolErrorCode::REMOTE_BUNDLE_TOO_LARGE,
                    format!("downloaded bundle exceeds the {max_bytes}-byte cap"),
                ));
            }
            file.write_all(&bytes).await.map_err(|error| {
                RemoteIntegrationFailure::new(
                    ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
                    format!("cannot write local bundle: {error}"),
                )
            })?;
            hasher.update(&bytes);
            offset = offset.saturating_add(bytes.len() as u64);
            chunks = chunks.saturating_add(1);
            if chunk.done {
                break;
            }
            if bytes.is_empty() {
                return Err(RemoteIntegrationFailure::new(
                    ToolErrorCode::REMOTE_BUNDLE_TAMPERED,
                    "helper returned an empty chunk before the bundle was complete",
                ));
            }
        }
        file.sync_all().await.map_err(|error| {
            RemoteIntegrationFailure::new(
                ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
                format!("cannot sync local bundle: {error}"),
            )
        })?;
        let total_sha = format!("{:x}", hasher.finalize());
        if offset != created.bytes || !total_sha.eq_ignore_ascii_case(&created.sha256) {
            return Err(RemoteIntegrationFailure::new(
                ToolErrorCode::REMOTE_BUNDLE_TAMPERED,
                format!(
                    "downloaded bundle has {} bytes and SHA-256 {}, expected {} bytes and {}",
                    offset, total_sha, created.bytes, created.sha256
                ),
            ));
        }
        Ok(RemoteBundleSummary {
            host: String::new(),
            branch: created.branch.clone(),
            head: created.head.clone(),
            sha256: created.sha256.clone(),
            bytes: created.bytes,
            chunks,
            chunk_bytes,
            imported_at: vp_protocol::now_rfc3339(),
        })
    }
    .await;
    delete_helper_bundle(
        workspace,
        &created.bundle_id,
        &format!("{operation_base}:delete"),
    )
    .await;
    match result {
        Ok(summary) => Ok((path, summary)),
        Err(error) => {
            let _ = tokio::fs::remove_file(&path).await;
            Err(error)
        }
    }
}

/// Refresh a workspace-bound run's base commit after its in-process workspace
/// lock is acquired. Without this, two serialized plan Workers on one workspace
/// would each treat the other's commit as their own change and enqueue it again.
pub(super) async fn refresh_workspace_base(spec: &mut AgentSpec) {
    if spec.workspace_id.is_none() {
        return;
    }
    let path = spec.worktree.clone();
    if let Ok(Ok(head)) = tokio::task::spawn_blocking(move || worktree::head_commit(&path)).await {
        spec.base_commit = head;
    }
}

/// Bounded, evidence-only changed paths for a Worker result. Paths are not
/// file content and never include a diff. They are persisted so failure
/// attribution can connect a commit to the files it touched without reading
/// tool output or the repository at diagnosis time.
pub(super) fn bounded_worker_changed_paths(spec: &AgentSpec, commit: &str) -> Vec<String> {
    let base = if spec.base_commit.trim().is_empty() {
        format!("{commit}^")
    } else {
        spec.base_commit.clone()
    };
    match crate::worktree::committed_diff_paths(&spec.worktree, &base, commit) {
        Ok(paths) => paths
            .into_iter()
            .take(64)
            .map(|path| path.chars().take(240).collect())
            .collect(),
        Err(error) => vec![format!(
            "<changed-path evidence unavailable: {}>",
            truncate_to(&format!("{error:#}"), 200)
        )],
    }
}

pub(super) async fn commit_worker(spec: &AgentSpec, name: &str) -> Result<Option<String>> {
    let task_worktree = spec.worktree.clone();
    let message = format!("task: {name}");
    let write_scope = spec.write_scope.clone();
    let base_commit = spec.base_commit.clone();
    tokio::task::spawn_blocking(move || -> Result<Option<String>> {
        let committed = worktree::commit_all(&task_worktree, &message)?;
        let head = match committed {
            Some(commit) => commit,
            None => {
                // A resumed task may already have a committed branch even
                // though its worktree is clean. Re-enter verification with
                // that commit, but still enforce scope on its actual diff.
                let head = worktree::head_commit(&task_worktree)?;
                if head == base_commit {
                    return Ok(None);
                }
                head
            }
        };
        let base = if base_commit.trim().is_empty() {
            format!("{head}^")
        } else {
            base_commit
        };
        let unsafe_entries = worktree::unsafe_commit_entries(&task_worktree, &base, &head)?;
        if !unsafe_entries.is_empty() {
            return Err(anyhow!(
                "write scope violation: symlink or submodule entries are not allowed: {}",
                unsafe_entries.join(", ")
            ));
        }
        if !write_scope.is_empty() {
            let paths = worktree::committed_diff_paths(&task_worktree, &base, &head)?;
            let outside = paths
                .iter()
                .filter(|path| !worktree::path_in_scope_normalized(path, &write_scope))
                .cloned()
                .collect::<Vec<_>>();
            if !outside.is_empty() {
                return Err(anyhow!(
                    "write scope violation in committed diff: {}",
                    outside.join(", ")
                ));
            }
        }
        Ok(Some(head))
    })
    .await?
}

/// Fallible worker-commit effect persistence used by callers that can
/// propagate the failure. `record_worker_commit_effect` wraps this for legacy
/// call sites and records `effect.persistence_failed` evidence.
pub(super) async fn try_record_worker_commit_effect(
    engine: &Engine,
    session: &Session,
    spec: &AgentSpec,
    commit: &str,
) -> Result<()> {
    let target = crate::effect::EffectTarget::new(
        crate::effect::kinds::GIT_COMMIT,
        format!(
            "{}:{}",
            spec.branch,
            spec.task_id.as_deref().unwrap_or("session")
        ),
    );
    let request = crate::effect::canonical_request_hash(
        "worker.commit",
        json!({
            "branch": spec.branch,
            "base": spec.base_commit,
            "commit": commit,
            "task_id": spec.task_id,
        }),
    )?;
    let mut receipt = crate::effect::runtime_receipt(
        &session.id,
        spec.task_id.as_deref(),
        "worker.commit",
        target,
        request,
        Some("workspace".to_string()),
    );
    receipt.state = EffectState::Done;
    receipt.external_id = Some(commit.to_string());
    receipt.response_hash = Some(crate::sha256_hex(commit.as_bytes()));
    receipt.evidence = vp_protocol::types::EffectEvidence {
        probe: crate::effect::probes::GIT_REV_PARSE.to_string(),
        outcome: "observed".to_string(),
        commit: Some(commit.to_string()),
        branch: Some(spec.branch.clone()),
        ..Default::default()
    };
    engine.record_settled_effect(receipt).await?;
    Ok(())
}

/// Record the deterministic Integrator's merge as `done`. The exact merge
/// commit is the postcondition; a probe mismatch or persistence failure is an
/// error the caller must reconcile, never a silent success.
pub(super) async fn record_integration_merge_effect(
    engine: &Engine,
    session: &Session,
    spec: &AgentSpec,
    entry: &MergeQueueEntry,
    merge_commit: &str,
) -> Result<()> {
    let worktree_path = spec.session_worktree.clone();
    let expected = merge_commit.to_string();
    let head = tokio::task::spawn_blocking(move || -> Result<String> {
        let head = worktree::head_commit(&worktree_path)?;
        if head != expected {
            anyhow::bail!(
                "session HEAD moved from merge commit {expected} to {head} before effect persistence"
            );
        }
        Ok(head)
    })
    .await??;
    let target = crate::effect::EffectTarget::new(
        crate::effect::kinds::GIT_MERGE,
        format!("{}:{}", spec.branch, entry.id),
    );
    let request = crate::effect::canonical_request_hash(
        "integrator.merge",
        json!({
            "entry_id": entry.id,
            "branch": spec.branch,
            "commit": entry.commit,
            "merge_head": head,
            "attempt": entry.attempt,
        }),
    )?;
    let mut receipt = crate::effect::runtime_receipt(
        &session.id,
        entry.task_id.as_deref(),
        "integrator.merge",
        target,
        request,
        Some("workspace".to_string()),
    );
    receipt.state = EffectState::Done;
    receipt.external_id = Some(head.clone());
    receipt.response_hash = Some(crate::sha256_hex(head.as_bytes()));
    receipt.evidence = vp_protocol::types::EffectEvidence {
        probe: crate::effect::probes::GIT_MERGE_HEAD.to_string(),
        outcome: "observed".to_string(),
        commit: Some(head),
        branch: Some(spec.branch.clone()),
        note: Some(format!("merged queue entry {}", entry.id)),
        ..Default::default()
    };
    engine.record_settled_effect(receipt).await?;
    Ok(())
}

pub(super) async fn run_integration_command(
    engine: &Engine,
    project: &Project,
    session: &Session,
    worktree: PathBuf,
    command: String,
) -> Result<String> {
    run_integration_command_with_context(engine, project, session, worktree, command, None, None)
        .await
}

async fn run_integration_command_with_context(
    engine: &Engine,
    project: &Project,
    session: &Session,
    worktree: PathBuf,
    command: String,
    agent_id: Option<&str>,
    task_id: Option<&str>,
) -> Result<String> {
    let policy = engine.get_shell_policy(&project.id).await?;
    let cache_policy = engine.get_test_cache_policy(&project.id).await?;
    let mut cache_key = None;
    let mut inputs_hash = None;
    let mut impact_generation = None;
    let mut cache_access = None;
    if cache_policy.enabled && cache_policy.include_integration {
        let profile = crate::tooling::project::detect_profile(&worktree);
        let profile_hash = crate::test_cache::profile_hash(&profile);
        let fingerprint = crate::test_cache::compute_input_fingerprint(&worktree, &[], &[]);
        if fingerprint.complete {
            let generation = crate::test_cache::full_impact_generation(&profile_hash);
            let mut material = crate::test_cache::TestCacheKeyMaterial::resolved(
                "check",
                &command,
                &profile_hash,
                &fingerprint.hash,
                &generation,
            );
            // The effective shell policy is part of the cache identity: a
            // network/read-jail change must not reuse a prior command result.
            material.environment.extend([
                (
                    "VERLINPARK_SHELL_NETWORK".to_string(),
                    policy.network.clone(),
                ),
                (
                    "VERLINPARK_SHELL_RESTRICT_HOME".to_string(),
                    policy.restrict_home.to_string(),
                ),
                (
                    "VERLINPARK_SHELL_READ_JAIL".to_string(),
                    policy.read_jail.to_string(),
                ),
            ]);
            material.environment.sort();
            let key = crate::test_cache::compute_cache_key(&material);
            let access =
                crate::test_cache::TestCacheAccess::new(engine.store().clone(), project.id.clone());
            let lookup_access = access.clone();
            let lookup_key = key.clone();
            let lookup_session = session.id.clone();
            let hit = tokio::task::spawn_blocking(move || {
                lookup_access.lookup(&lookup_key, &lookup_session, &vp_protocol::now_rfc3339())
            })
            .await??;
            if let Some(hit) = hit {
                let text = hit
                    .result
                    .get("raw_tail")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if hit.entry.status == "passed" {
                    return Ok(format!(
                        "{text}\n[integration cache hit {}: no command ran; inputs {}]",
                        hit.entry.id, hit.entry.inputs_hash
                    ));
                }
                // A cached failure is advisory only: run the integration
                // command fresh instead of letting a stale failure block merges.
                tracing::info!(
                    session_id = %session.id,
                    entry_id = %hit.entry.id,
                    "integration cache hit was a prior failure; running fresh"
                );
                if let Err(error) = engine
                    .append_event(
                        &session.id,
                        "integration_cache.failure_invalidated",
                        serde_json::json!({
                            "entry_id": hit.entry.id,
                            "inputs_hash": hit.entry.inputs_hash,
                            "exit_code": hit.entry.exit_code,
                            "detail": "cached integration failure is advisory; rerunning the command",
                        }),
                    )
                    .await
                {
                    tracing::warn!(
                        %error,
                        session_id = %session.id,
                        "failed to emit integration_cache.failure_invalidated"
                    );
                }
            }
            cache_key = Some(key);
            inputs_hash = Some(fingerprint.hash);
            impact_generation = Some(generation);
            cache_access = Some(access);
        } else {
            tracing::warn!(
                session_id = %session.id,
                "integration cache policy is enabled but input hashing was incomplete; running fresh"
            );
        }
    }
    let mut secret_roots = shell_secret_roots(engine.store().data_dir());
    secret_roots.extend(policy.read_deny.iter().map(PathBuf::from));
    let context = crate::tools::ToolContext {
        root: worktree.clone(),
        project_root: PathBuf::from(&project.root),
        sandbox_root: engine
            .store()
            .data_dir()
            .join("sandbox")
            .join(&session.id)
            .join("integration"),
        secret_roots,
        network_allowed: policy.network != "deny",
        home: env::var_os("HOME").map(PathBuf::from).unwrap_or_default(),
        restrict_home: policy.restrict_home,
        read_jail: policy.read_jail,
        git_branch: session.branch.clone(),
        remote: None,
        session_id: Some(session.id.clone()),
        agent_id: agent_id.map(str::to_string),
        task_id: task_id.map(str::to_string),
        process_supervisor: Some(Arc::clone(engine.process_supervisor())),
        test_cache: None,
    };
    const HARD_TIMEOUT: Duration = Duration::from_secs(900);
    let token = crate::preemption::current_token();
    let timeout = token
        .as_ref()
        .and_then(|token| token.deadline())
        .map(|deadline| deadline.saturating_duration_since(std::time::Instant::now()))
        .map(|remaining| remaining.min(HARD_TIMEOUT))
        .unwrap_or(HARD_TIMEOUT);
    // Keep the persisted cancel path live while the integration command is in
    // flight. The shell runner already terminates its process group when the
    // scoped token fires, so this closes the former boundary-only gap without
    // changing the normal command result.
    let command_token = token
        .as_ref()
        .map(|parent| vp_providers::PreemptToken::tool_child(parent, None))
        .unwrap_or_else(vp_providers::PreemptToken::disabled);
    let run = command_token.scoped(crate::tools::run_sandboxed_login_shell(
        &context, &command, timeout,
    ));
    tokio::pin!(run);
    let (exit, text) = loop {
        tokio::select! {
            result = &mut run => break result?,
            _ = tokio::time::sleep(Duration::from_millis(50)) => {
                if let Some(reason) = merge_cancel_reason(engine, &session.id, task_id).await? {
                    command_token.trigger(
                        vp_providers::PreemptReason::Explicit,
                        vp_providers::PreemptPhase::Tool,
                        true,
                    );
                    let _ = (&mut run).await;
                    return Err(anyhow!("{reason}; integration command was terminated"));
                }
            }
        }
    };
    let text = truncate(&text);
    if let (Some(access), Some(key), Some(hash), Some(generation)) =
        (cache_access, cache_key, inputs_hash, impact_generation)
    {
        let retention = if exit == 0 {
            u64::from(cache_policy.retention_days).saturating_mul(86_400)
        } else {
            cache_policy.failed_retention_secs
        };
        let spill = crate::test_cache::spill_cache_output(
            &access,
            &session.id,
            &text,
            cache_policy.max_output_bytes,
            retention,
        );
        let spec = crate::test_cache::TestResultSpec {
            session_id: session.id.clone(),
            kind: "check".to_string(),
            command: command.clone(),
            command_source: "integration_policy".to_string(),
            cache_key: key,
            inputs_hash: hash,
            impact_generation: generation,
            status: if exit == 0 { "passed" } else { "failed" }.to_string(),
            exit_code: exit,
            duration_ms: 0,
            output_ref: spill.output_ref,
            output_bytes: spill.bytes,
            covered_paths: Vec::new(),
            warnings: Vec::new(),
            warning_count: 0,
            failure_count: u64::from(exit != 0),
            result_json: serde_json::json!({
                "ok": exit == 0,
                "raw_tail": text,
                "exit_code": exit,
                "source": "integration_policy",
            }),
        };
        let persist_access = access;
        let persist_policy = cache_policy.clone();
        if let Err(error) =
            tokio::task::spawn_blocking(move || persist_access.persist(spec, &persist_policy))
                .await?
        {
            tracing::warn!(
                session_id = %session.id,
                %error,
                "failed to persist integration command cache metadata"
            );
        }
    }
    if exit == 0 {
        Ok(text)
    } else {
        Err(anyhow!("integration command exited with {exit}:\n{text}"))
    }
}

pub(super) async fn integrate_worker(
    engine: &Engine,
    session: &Session,
    spec: &AgentSpec,
    commit: &str,
    verifier_summary: &str,
    integration_command: Option<&str>,
) -> Result<String> {
    if let Some(reason) = merge_cancel_reason(engine, &session.id, spec.task_id.as_deref()).await? {
        return Err(anyhow!(
            "{reason}; commit {} was not enqueued for integration",
            truncate_to(commit, 12)
        ));
    }
    let worktree = spec.session_worktree.clone();
    let base_commit =
        tokio::task::spawn_blocking(move || worktree::head_commit(&worktree)).await??;
    let entry = engine
        .enqueue_merge(
            &session.id,
            &spec.id,
            &spec.name,
            spec.task_id.clone(),
            &spec.branch,
            commit,
            &base_commit,
            Some(verifier_summary.to_string()),
        )
        .await?;
    // Persist the Verifier approval on the local queue row so the Integrator
    // fails closed unless the durable row records approval for this commit.
    let entry = match engine
        .set_merge_queue_verification(
            &entry.id,
            Some(true),
            Some(verifier_summary.to_string()),
            None,
        )
        .await
    {
        Ok(Some(updated)) => updated,
        Ok(None) => {
            let detail = format!(
                "merge queue entry {} disappeared before recording Verifier approval",
                entry.id
            );
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                "verification_record_failed",
            )
            .await;
            return Err(anyhow!(detail));
        }
        Err(error) => {
            let detail = truncate(&format!(
                "could not record Verifier approval on merge queue entry {}: {error:#}",
                entry.id
            ));
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                "verification_record_failed",
            )
            .await;
            return Err(error);
        }
    };
    process_merge_entry(engine, session, spec, &entry, integration_command).await
}

/// Serialize integration across processes with a runtime lease, then run the
/// deterministic merge/check path. Any lease-acquisition failure settles the
/// queued row as failed instead of stranding it.
pub(super) async fn process_merge_entry(
    engine: &Engine,
    session: &Session,
    spec: &AgentSpec,
    entry: &MergeQueueEntry,
    integration_command: Option<&str>,
) -> Result<String> {
    let lease = match engine
        .acquire_runtime_lease(
            "integration",
            &session.id,
            std::time::Duration::from_secs(900),
        )
        .await
    {
        Ok(lease) => lease,
        Err(error) => {
            let detail = truncate(&format!(
                "could not acquire the integration lease: {error:#}"
            ));
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                "lease_acquire_failed",
            )
            .await;
            return Err(error);
        }
    };
    let result = Box::pin(process_merge_entry_fenced(
        engine,
        session,
        spec,
        entry,
        integration_command,
        &lease,
    ))
    .await;
    lease.release().await;
    result
}

/// A cancel observed at the integration boundary. Task cancellation is
/// persisted by `task.cancel`; session cancellation is persisted by
/// `session.run.cancel`. The in-memory `session.cancel` control is not visible
/// here and remains a cooperative, turn-boundary signal.
pub(super) async fn merge_cancel_reason(
    engine: &Engine,
    session_id: &str,
    task_id: Option<&str>,
) -> Result<Option<String>> {
    if let Some(task_id) = task_id
        && engine
            .plan_task_cancel_requested(session_id, task_id)
            .await?
    {
        return Ok(Some(format!(
            "plan task {task_id} cancellation was requested by the operator"
        )));
    }
    if crate::run_journal::session_run_cancel_requested(engine, session_id).await? {
        return Ok(Some(
            "session run cancellation was requested by the operator".to_string(),
        ));
    }
    Ok(None)
}

const MERGE_STATUS_WRITE_ATTEMPTS: usize = 3;

/// Best-effort terminal queue transition with a bounded retry. A transient
/// SQLite/event failure must not leave a row `merging`/`checking` forever.
async fn set_merge_entry_status(
    engine: &Engine,
    entry_id: &str,
    status: &str,
    detail: Option<String>,
) -> Result<Option<MergeQueueEntry>> {
    let current = engine.get_merge_queue_entry(entry_id).await?;
    let Some(current) = current else {
        return Ok(None);
    };
    set_merge_entry_status_fenced(
        engine,
        entry_id,
        status,
        detail,
        current.attempt,
        &current.status,
    )
    .await
}

async fn set_merge_entry_status_fenced(
    engine: &Engine,
    entry_id: &str,
    status: &str,
    detail: Option<String>,
    expected_attempt: u32,
    expected_status: &str,
) -> Result<Option<MergeQueueEntry>> {
    let mut last_error = None;
    for attempt in 0..MERGE_STATUS_WRITE_ATTEMPTS {
        let store = engine.store().clone();
        let id = entry_id.to_string();
        let next_status = status.to_string();
        let next_detail = detail.clone();
        let prior_status = expected_status.to_string();
        let updated = tokio::task::spawn_blocking(move || {
            store.update_merge_queue_entry_with_event_fenced(
                &id,
                &next_status,
                next_detail.as_deref(),
                Some(expected_attempt),
                Some(&prior_status),
            )
        })
        .await;
        match updated {
            Ok(Ok(Some((entry, event)))) => {
                let _ = engine.events.send(event);
                return Ok(Some(entry));
            }
            Ok(Ok(None)) => return Ok(None),
            Ok(Err(error)) => {
                last_error = Some(error);
                if attempt + 1 < MERGE_STATUS_WRITE_ATTEMPTS {
                    tokio::time::sleep(Duration::from_millis(25 * (attempt as u64 + 1))).await;
                }
            }
            Err(error) => {
                last_error = Some(anyhow!(error));
                if attempt + 1 < MERGE_STATUS_WRITE_ATTEMPTS {
                    tokio::time::sleep(Duration::from_millis(25 * (attempt as u64 + 1))).await;
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow!("merge queue status update failed")))
}

#[allow(clippy::too_many_arguments)]
async fn emit_integrator_finished(
    engine: &Engine,
    session_id: &str,
    spec: &AgentSpec,
    entry_id: &str,
    status: &str,
    detail: &str,
    reason: Option<&str>,
    attempt: Option<u32>,
) {
    let mut payload = serde_json::json!({
        "entry_id": entry_id,
        "status": status,
        "detail": detail,
    });
    if let Some(reason) = reason {
        payload["reason"] = serde_json::json!(reason);
    }
    if let Some(attempt) = attempt {
        payload["attempt"] = serde_json::json!(attempt);
    }
    if let Err(error) = emit(engine, session_id, spec, "integrator.finished", payload).await {
        // Event emission is audit evidence, not the merge gate. Log it and
        // keep the durable queue row authoritative.
        tracing::warn!(%error, entry_id, "failed to emit integrator.finished");
    }
}

/// Move a non-terminal queue row to `failed` and record a bounded reason. The
/// status write is retried; if it still fails, the error is logged so the
/// caller can return the original failure.
async fn fail_merge_entry(
    engine: &Engine,
    session_id: &str,
    spec: &AgentSpec,
    entry_id: &str,
    detail: &str,
    reason: &str,
) {
    match set_merge_entry_status(engine, entry_id, "failed", Some(detail.to_string())).await {
        Ok(None) => {
            if let Err(error) = engine
                .append_event(
                    session_id,
                    "merge_queue.reconciliation_required",
                    serde_json::json!({
                        "entry_id": entry_id,
                        "reason": "stale_integrator_status_write",
                        "requested_status": "failed",
                        "integrator_reason": reason,
                    }),
                )
                .await
            {
                tracing::warn!(%error, entry_id, "failed to record stale integrator reconciliation evidence");
            }
        }
        Ok(_) => {}
        Err(error) => {
            tracing::error!(
                %error,
                entry_id,
                "failed to mark merge queue entry failed; the row may need restart repair"
            );
            if let Err(event_error) = emit(
                engine,
                session_id,
                spec,
                "integrator.status_write_failed",
                serde_json::json!({
                    "entry_id": entry_id,
                    "intended_status": "failed",
                    "detail": truncate(&format!("{error:#}")),
                }),
            )
            .await
            {
                tracing::error!(%event_error, entry_id, "failed to emit integrator.status_write_failed");
            }
        }
    }
    emit_integrator_finished(
        engine,
        session_id,
        spec,
        entry_id,
        "failed",
        detail,
        Some(reason),
        None,
    )
    .await;
}

#[derive(Debug)]
enum RollbackOutcome {
    RolledBack { removed_untracked: usize },
    Skipped { detail: String },
    Failed { detail: String },
}

/// Fenced rollback of the session branch. Under the Git mutex it verifies that
/// this generation still owns the integration lease and that HEAD equals the
/// exact merge commit created by this attempt (or the pre-merge base when no
/// commit exists). It never resets a concurrent owner's commit or discards
/// pre-existing untracked files.
async fn rollback_session_branch(
    engine: &Engine,
    lease: &RuntimeLeaseGuard,
    worktree: PathBuf,
    base: String,
    expected_head: Option<String>,
    untracked_before: HashSet<String>,
) -> RollbackOutcome {
    let git_lock = engine.git_mutex();
    let store = engine.store().clone();
    let lease_key = lease.lease_key.clone();
    let owner = lease.owner_id.clone();
    let token = lease.token().clone();
    let result = tokio::task::spawn_blocking(move || -> RollbackOutcome {
        let _guard = match git_lock.lock() {
            Ok(guard) => guard,
            Err(_) => {
                return RollbackOutcome::Failed {
                    detail: "git mutex poisoned".to_string(),
                };
            }
        };
        if let Err(error) = store.assert_runtime_lease(&lease_key, &owner, &token) {
            return RollbackOutcome::Skipped {
                detail: format!(
                    "integration lease was lost; refusing to reset the session branch: {error}"
                ),
            };
        }
        let actual = match worktree::head_commit(&worktree) {
            Ok(head) => head,
            Err(error) => {
                return RollbackOutcome::Failed {
                    detail: format!("could not read session HEAD: {error}"),
                };
            }
        };
        match expected_head {
            Some(expected) if actual != expected => {
                return RollbackOutcome::Skipped {
                    detail: format!(
                        "session HEAD moved from expected {expected} to {actual}; refusing to reset to {base}"
                    ),
                };
            }
            None if actual == base => {
                return RollbackOutcome::RolledBack {
                    removed_untracked: 0,
                };
            }
            None => {
                return RollbackOutcome::Skipped {
                    detail: format!(
                        "merge task failed and HEAD {actual} cannot be attributed to this attempt (expected pre-merge {base})"
                    ),
                };
            }
            _ => {}
        }
        if let Err(error) = worktree::reset_hard(&worktree, &base) {
            return RollbackOutcome::Failed {
                detail: format!("reset --hard {base} failed: {error}"),
            };
        }
        let verified = match worktree::head_commit(&worktree) {
            Ok(head) => head,
            Err(error) => {
                return RollbackOutcome::Failed {
                    detail: format!("could not verify HEAD after reset: {error}"),
                };
            }
        };
        if verified != base {
            return RollbackOutcome::Failed {
                detail: format!("rollback left HEAD at {verified}, expected {base}"),
            };
        }
        match worktree::remove_new_untracked_files(&worktree, &untracked_before) {
            Ok(removed) => RollbackOutcome::RolledBack {
                removed_untracked: removed.len(),
            },
            Err(error) => RollbackOutcome::Failed {
                detail: format!(
                    "rollback reset HEAD to {base} but untracked cleanup failed: {error}"
                ),
            },
        }
    })
    .await;
    match result {
        Ok(outcome) => outcome,
        Err(error) => RollbackOutcome::Failed {
            detail: format!("rollback task failed: {error}"),
        },
    }
}

async fn emit_recovery_required(
    engine: &Engine,
    session_id: &str,
    spec: &AgentSpec,
    entry_id: &str,
    context: &str,
    expected_head: Option<&str>,
    detail: &str,
) {
    let payload = serde_json::json!({
        "entry_id": entry_id,
        "context": context,
        "expected_head": expected_head,
        "detail": truncate(detail),
    });
    if let Err(error) = emit(
        engine,
        session_id,
        spec,
        "merge_queue.recovery_required",
        payload,
    )
    .await
    {
        tracing::error!(%error, entry_id, "failed to emit merge_queue.recovery_required");
    }
}

#[allow(clippy::too_many_arguments)]
async fn rollback_and_describe(
    engine: &Engine,
    session_id: &str,
    spec: &AgentSpec,
    entry_id: &str,
    context: &str,
    lease: &RuntimeLeaseGuard,
    worktree: PathBuf,
    base: String,
    expected_head: Option<String>,
    untracked_before: HashSet<String>,
    success: impl FnOnce(usize) -> String,
    failure_prefix: impl FnOnce() -> String,
) -> String {
    let outcome = rollback_session_branch(
        engine,
        lease,
        worktree,
        base,
        expected_head.clone(),
        untracked_before,
    )
    .await;
    match outcome {
        RollbackOutcome::RolledBack { removed_untracked } => success(removed_untracked),
        RollbackOutcome::Skipped { detail } => {
            let message = format!("{}; rollback skipped: {detail}", failure_prefix());
            emit_recovery_required(
                engine,
                session_id,
                spec,
                entry_id,
                context,
                expected_head.as_deref(),
                &message,
            )
            .await;
            message
        }
        RollbackOutcome::Failed { detail } => {
            let message = format!("{}; rollback failed: {detail}", failure_prefix());
            emit_recovery_required(
                engine,
                session_id,
                spec,
                entry_id,
                context,
                expected_head.as_deref(),
                &message,
            )
            .await;
            message
        }
    }
}

pub(super) fn error_is_merge_conflict(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.downcast_ref::<worktree::GitMergeConflict>().is_some())
}

/// Verify that the integration command left the tracked worktree clean at the
/// expected merge commit, and remove any untracked files it newly created.
async fn verify_integration_command_post_state(
    worktree: PathBuf,
    expected_head: String,
    untracked_before: HashSet<String>,
) -> Result<usize> {
    tokio::task::spawn_blocking(move || -> Result<usize> {
        let head = worktree::head_commit(&worktree)?;
        if head != expected_head {
            anyhow::bail!(
                "integration command changed session HEAD from {expected_head} to {head}"
            );
        }
        let tracked = worktree::tracked_changes(&worktree)?;
        if !tracked.is_empty() {
            anyhow::bail!(
                "integration command left uncommitted tracked changes: {}",
                tracked.join(", ")
            );
        }
        let removed = worktree::remove_new_untracked_files(&worktree, &untracked_before)?;
        Ok(removed.len())
    })
    .await?
}

/// Merge and integration-check an existing queue entry under an already-held
/// integration lease. The entry must already have a valid `base_commit` (the
/// session HEAD before this merge). The fence is checked immediately before
/// the queue row starts `merging` and again inside the Git critical section
/// immediately before `git merge`; a stale integrator never mutates the
/// session branch.
pub(super) async fn process_merge_entry_fenced(
    engine: &Engine,
    session: &Session,
    spec: &AgentSpec,
    entry: &MergeQueueEntry,
    integration_command: Option<&str>,
    lease: &RuntimeLeaseGuard,
) -> Result<String> {
    if let Err(error) = engine
        .ensure_custos_merge_allowed(&session.id, &entry.branch, Some(&entry.id))
        .await
    {
        let detail = truncate(&format!("{error:#}"));
        fail_merge_entry(
            engine,
            &session.id,
            spec,
            &entry.id,
            &detail,
            "custos_blocked",
        )
        .await;
        return Err(error);
    }
    let (_, project) = match load_session_project(engine.store().clone(), &session.id).await {
        Ok(loaded) => loaded,
        Err(error) => {
            let detail = truncate(&format!("could not load session project: {error:#}"));
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                "session_load_failed",
            )
            .await;
            return Err(error);
        }
    };
    let entry = match engine.get_merge_queue_entry(&entry.id).await {
        Ok(Some(current)) => current,
        Ok(None) => {
            let detail = format!("merge queue entry {} disappeared", entry.id);
            emit_integrator_finished(
                engine,
                &session.id,
                spec,
                &entry.id,
                "failed",
                &detail,
                Some("entry_missing"),
                None,
            )
            .await;
            return Err(anyhow!(detail));
        }
        Err(error) => return Err(error),
    };
    // Effects may have become unresolved while the entry waited in the queue.
    // Re-check under the integration lease; never merge incomplete work.
    if let Err(error) = engine
        .assert_effects_settled(&session.id, entry.task_id.as_deref())
        .await
    {
        let detail = truncate(&format!("{error:#}"));
        fail_merge_entry(
            engine,
            &session.id,
            spec,
            &entry.id,
            &detail,
            "effect_unsettled",
        )
        .await;
        return Err(error);
    }
    // A task/session cancel may have arrived while the entry waited in the
    // queue. Never enqueue/merge work the operator already cancelled.
    match merge_cancel_reason(engine, &session.id, entry.task_id.as_deref()).await {
        Ok(Some(reason)) => {
            let detail = truncate(&format!(
                "{reason}; commit {} was not merged",
                truncate_to(&entry.commit, 12)
            ));
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                "cancelled_before_merge",
            )
            .await;
            return Err(anyhow!(detail));
        }
        Ok(None) => {}
        Err(error) => {
            let detail = truncate(&format!(
                "could not check task/session cancellation before merge: {error}"
            ));
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                "cancel_check_failed",
            )
            .await;
            return Err(error);
        }
    }
    let preflight_worktree = spec.session_worktree.clone();
    let git_lock = engine.git_mutex();
    let preflight = {
        let git_lock = git_lock.clone();
        let preflight_worktree = preflight_worktree.clone();
        tokio::task::spawn_blocking(move || -> Result<(String, HashSet<String>)> {
            let _guard = git_lock.lock().map_err(|_| anyhow!("git mutex poisoned"))?;
            if !worktree::is_clean(&preflight_worktree)? {
                return Err(anyhow!(
                    "session worktree has uncommitted tracked changes; refusing to integrate"
                ));
            }
            let head = worktree::head_commit(&preflight_worktree)?;
            let untracked = worktree::untracked_files(&preflight_worktree)?;
            Ok((head, untracked))
        })
        .await?
    };
    let (preflight, untracked_before_merge) = match preflight {
        Ok(value) => value,
        Err(error) => {
            let detail = truncate(&format!("merge preflight failed: {error}"));
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                "preflight_failed",
            )
            .await;
            return Err(anyhow!(detail));
        }
    };
    if let Err(error) = lease.assert_held().await {
        let detail = truncate(&format!(
            "integration lease lost before merge: {error}; session branch was not changed"
        ));
        fail_merge_entry(
            engine,
            &session.id,
            spec,
            &entry.id,
            &detail,
            "lease_lost_before_merge",
        )
        .await;
        return Err(anyhow!(detail));
    }
    // Fail closed unless the durable row records Verifier approval for this
    // commit, or an explicit remote policy opted out of verification. This is
    // checked after the cheap lease fence so a stale owner never mutates the
    // queue row.
    let verifier_ok = match entry.verifier_approved {
        Some(true) => true,
        None if entry.source == MERGE_SOURCE_REMOTE
            && entry.verifier_summary.is_none()
            && entry.environment_caveat.is_some() =>
        {
            match engine.get_remote_integration_policy(&project.id).await {
                Ok(policy) => !policy.require_verifier,
                Err(_) => false,
            }
        }
        _ => false,
    };
    if !verifier_ok {
        let detail = truncate(&format!(
            "merge queue entry {} has no recorded Verifier approval for commit {}",
            entry.id, entry.commit
        ));
        fail_merge_entry(
            engine,
            &session.id,
            spec,
            &entry.id,
            &detail,
            "verifier_not_approved",
        )
        .await;
        return Err(anyhow!(detail));
    }
    match engine.begin_merge_queue_entry(&entry.id, &preflight).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            let detail = truncate(&format!(
                "merge queue entry {} is already terminal; refusing to merge it again",
                entry.id
            ));
            emit_integrator_finished(
                engine,
                &session.id,
                spec,
                &entry.id,
                "failed",
                &detail,
                Some("entry_already_terminal"),
                Some(entry.attempt),
            )
            .await;
            return Err(anyhow!(detail));
        }
        Err(error) => {
            let detail = truncate(&format!("could not start merge: {error}"));
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                "begin_merge_failed",
            )
            .await;
            return Err(error);
        }
    }
    if let Err(error) = emit(
        engine,
        &session.id,
        spec,
        "integrator.started",
        serde_json::json!({
            "entry_id": entry.id,
            "branch": entry.branch,
            "base_commit": entry.base_commit,
            "pre_merge_commit": preflight,
            "attempt": entry.attempt,
            "has_command": integration_command.is_some(),
        }),
    )
    .await
    {
        // The queue row is authoritative; a failed audit append must not leave
        // it `merging`.
        tracing::warn!(%error, entry_id = %entry.id, "failed to emit integrator.started");
    }

    let merge_worktree = spec.session_worktree.clone();
    let merge_commit = entry.commit.clone();
    let expected_base = preflight.clone();
    let message = format!("merge {}", spec.name);
    let fence_store = engine.store().clone();
    let fence_key = lease.lease_key.clone();
    let fence_owner = lease.owner_id.clone();
    let fence_token = lease.token().clone();
    let merge_result = tokio::task::spawn_blocking(move || -> Result<(String, String)> {
        let _guard = git_lock.lock().map_err(|_| anyhow!("git mutex poisoned"))?;
        // Effect-boundary fence: this is the last read before the session
        // branch is mutated. A stale generation aborts without running merge.
        fence_store
            .assert_runtime_lease(&fence_key, &fence_owner, &fence_token)
            .map_err(|error| anyhow!("integration lease lost before merge: {error}"))?;
        let actual_base = worktree::head_commit(&merge_worktree)?;
        if actual_base != expected_base {
            tracing::warn!(
                expected = %expected_base,
                actual = %actual_base,
                "merge queue base moved; integrating against current session HEAD"
            );
        }
        worktree::merge_commit(&merge_worktree, &merge_commit, &message)?;
        let merged_head = worktree::head_commit(&merge_worktree)?;
        if merged_head == actual_base {
            anyhow::bail!("merge completed without creating a merge commit");
        }
        Ok((actual_base, merged_head))
    })
    .await;
    let (actual_base, merged_head) = match merge_result {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => {
            let message = format!("{error:#}");
            let conflict = error_is_merge_conflict(&error);
            let status = if conflict { "conflict" } else { "failed" };
            let detail = truncate(&if conflict {
                format!("merge conflict: {message}")
            } else {
                format!("merge failed: {message}")
            });
            // A merge that did not produce a commit leaves the branch at the
            // pre-merge base; a failed or conflicting row is terminal.
            if let Err(status_error) =
                set_merge_entry_status(engine, &entry.id, status, Some(detail.clone())).await
            {
                tracing::error!(%status_error, entry_id = %entry.id, "failed to persist merge failure status");
                let detail = truncate(&format!(
                    "{detail}; failed to persist queue status {status}: {status_error}"
                ));
                emit_integrator_finished(
                    engine,
                    &session.id,
                    spec,
                    &entry.id,
                    "failed",
                    &detail,
                    Some("status_write_failed"),
                    Some(entry.attempt),
                )
                .await;
                return Err(anyhow!(detail));
            }
            emit_integrator_finished(
                engine,
                &session.id,
                spec,
                &entry.id,
                status,
                &detail,
                Some("merge_failed"),
                Some(entry.attempt),
            )
            .await;
            return Err(anyhow!(detail));
        }
        Err(error) => {
            // The blocking merge task panicked or was cancelled and the branch
            // state cannot be attributed to this attempt. Roll back only when
            // ownership + expected state is proven under the Git mutex;
            // otherwise emit reconciliation evidence and leave the worktree.
            let detail = rollback_and_describe(
                engine,
                &session.id,
                spec,
                &entry.id,
                "merge_worker_failed",
                lease,
                spec.session_worktree.clone(),
                preflight.clone(),
                None,
                untracked_before_merge.clone(),
                |removed| {
                    truncate(&format!(
                        "merge worker failed: {error}; rolled back to {preflight} (removed {removed} new untracked file(s))"
                    ))
                },
                || format!("merge worker failed: {error}"),
            )
            .await;
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                "merge_worker_failed",
            )
            .await;
            return Err(anyhow!(detail));
        }
    };

    // The row could expire during the merge itself. Only the generation that
    // still owns the lease resets its own merge commit; a stale owner emits a
    // reconciliation event and leaves the worktree untouched.
    if let Err(error) = lease.assert_held().await {
        let detail = rollback_and_describe(
            engine,
            &session.id,
            spec,
            &entry.id,
            "lease_lost_after_merge",
            lease,
            spec.session_worktree.clone(),
            actual_base.clone(),
            Some(merged_head.clone()),
            untracked_before_merge.clone(),
            |removed| {
                truncate(&format!(
                    "integration lease lost after merge: {error}; rolled back to {actual_base} (removed {removed} new untracked file(s))"
                ))
            },
            || format!("integration lease lost after merge: {error}"),
        )
        .await;
        fail_merge_entry(
            engine,
            &session.id,
            spec,
            &entry.id,
            &detail,
            "lease_lost_after_merge",
        )
        .await;
        return Err(anyhow!(detail));
    }

    // A cancel that arrived while `git merge` ran must not land work the
    // operator cancelled. The merge is already on the branch; roll it back to
    // the exact pre-merge commit before marking the task/entry failed.
    match merge_cancel_reason(engine, &session.id, entry.task_id.as_deref()).await {
        Ok(Some(reason)) => {
            let detail = rollback_and_describe(
                engine,
                &session.id,
                spec,
                &entry.id,
                "cancelled_after_merge",
                lease,
                spec.session_worktree.clone(),
                actual_base.clone(),
                Some(merged_head.clone()),
                untracked_before_merge.clone(),
                |removed| {
                    truncate(&format!(
                        "{reason}; merged commit {} was rolled back to {actual_base} (removed {removed} new untracked file(s))",
                        truncate_to(&entry.commit, 12)
                    ))
                },
                || {
                    format!(
                        "{reason}; merged commit {} could not be rolled back",
                        truncate_to(&entry.commit, 12)
                    )
                },
            )
            .await;
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                "cancelled_after_merge",
            )
            .await;
            return Err(anyhow!(detail));
        }
        Ok(None) => {}
        Err(error) => {
            let detail = rollback_and_describe(
                engine,
                &session.id,
                spec,
                &entry.id,
                "cancel_check_failed",
                lease,
                spec.session_worktree.clone(),
                actual_base.clone(),
                Some(merged_head.clone()),
                untracked_before_merge.clone(),
                |removed| {
                    truncate(&format!(
                        "cancel check failed after merge: {error}; rolled back to {actual_base} (removed {removed} new untracked file(s))"
                    ))
                },
                || format!("cancel check failed after merge: {error}"),
            )
            .await;
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                "cancel_check_failed",
            )
            .await;
            return Err(error);
        }
    }

    if let Err(error) = set_merge_entry_status(engine, &entry.id, "checking", None).await {
        let detail = rollback_and_describe(
            engine,
            &session.id,
            spec,
            &entry.id,
            "checking_status_write_failed",
            lease,
            spec.session_worktree.clone(),
            actual_base.clone(),
            Some(merged_head.clone()),
            untracked_before_merge.clone(),
            |removed| {
                truncate(&format!(
                    "could not mark the merge entry checking: {error}; rolled back to {actual_base} (removed {removed} new untracked file(s))"
                ))
            },
            || format!("could not mark the merge entry checking: {error}"),
        )
        .await;
        fail_merge_entry(
            engine,
            &session.id,
            spec,
            &entry.id,
            &detail,
            "checking_status_write_failed",
        )
        .await;
        return Err(error);
    }
    let check_worktree = spec.session_worktree.clone();
    let check_base = actual_base.clone();
    let check_result = tokio::task::spawn_blocking(move || {
        worktree::check_merged_diff(&check_worktree, &check_base)
    })
    .await;
    let check_result = match check_result {
        Ok(result) => result,
        Err(error) => {
            let detail = rollback_and_describe(
                engine,
                &session.id,
                spec,
                &entry.id,
                "check_task_failed",
                lease,
                spec.session_worktree.clone(),
                actual_base.clone(),
                Some(merged_head.clone()),
                untracked_before_merge.clone(),
                |removed| {
                    truncate(&format!(
                        "integration check task failed: {error}; rolled back to {actual_base} (removed {removed} new untracked file(s))"
                    ))
                },
                || format!("integration check task failed: {error}"),
            )
            .await;
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                "check_task_failed",
            )
            .await;
            return Err(anyhow!(detail));
        }
    };
    let check_result = match check_result {
        Ok(()) => {
            if let Some(command) = integration_command {
                let command_result = run_integration_command_with_context(
                    engine,
                    &project,
                    session,
                    spec.session_worktree.clone(),
                    command.to_string(),
                    Some(&spec.id),
                    entry.task_id.as_deref(),
                )
                .await;
                let post_state = verify_integration_command_post_state(
                    spec.session_worktree.clone(),
                    merged_head.clone(),
                    untracked_before_merge.clone(),
                )
                .await;
                match (command_result, post_state) {
                    (Ok(text), Ok(removed)) => Ok(if removed > 0 {
                        format!(
                            "{text}\n[removed {removed} untracked file(s) created by the integration command]"
                        )
                    } else {
                        text
                    }),
                    (Err(error), _) => Err(error),
                    (Ok(_), Err(error)) => Err(error),
                }
            } else {
                Ok("diff check passed".to_string())
            }
        }
        Err(error) => Err(error),
    };

    let integration_detail = match check_result {
        Ok(detail) => detail,
        Err(error) => {
            let mut detail = format!("integration check failed: {error}");
            let failure_reason =
                if merge_cancel_reason(engine, &session.id, entry.task_id.as_deref())
                    .await
                    .ok()
                    .flatten()
                    .is_some()
                {
                    "cancelled_during_integration_command"
                } else {
                    "integration_check_failed"
                };
            // A new owner may have merged on top while the check command was
            // running. Only the generation that owns the key may reset its own
            // merge commit; otherwise leave the worktree for operator
            // inspection and emit merge_queue.recovery_required.
            let rolled = rollback_and_describe(
                engine,
                &session.id,
                spec,
                &entry.id,
                failure_reason,
                lease,
                spec.session_worktree.clone(),
                actual_base.clone(),
                Some(merged_head.clone()),
                untracked_before_merge.clone(),
                |removed| {
                    format!(
                        "rolled back to {actual_base} (removed {removed} new untracked file(s))"
                    )
                },
                || "rollback could not be completed".to_string(),
            )
            .await;
            if !rolled.is_empty() {
                detail = format!("{detail}; {rolled}");
            }
            let detail = truncate(&detail);
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                failure_reason,
            )
            .await;
            return Err(anyhow!(detail));
        }
    };
    let integration_detail = truncate(&integration_detail);
    // Final effect-boundary check: the integration command may have run for
    // minutes. If ownership moved, discard this generation's merge only when
    // the fence proves ownership; otherwise leave reconciliation evidence.
    if let Err(error) = lease.assert_held().await {
        let detail = rollback_and_describe(
            engine,
            &session.id,
            spec,
            &entry.id,
            "lease_lost_before_finalize",
            lease,
            spec.session_worktree.clone(),
            actual_base.clone(),
            Some(merged_head.clone()),
            untracked_before_merge.clone(),
            |removed| {
                truncate(&format!(
                    "integration lease lost before finalize: {error}; rolled back to {actual_base} (removed {removed} new untracked file(s))"
                ))
            },
            || format!("integration lease lost before finalize: {error}"),
        )
        .await;
        fail_merge_entry(
            engine,
            &session.id,
            spec,
            &entry.id,
            &detail,
            "lease_lost_before_finalize",
        )
        .await;
        return Err(anyhow!(detail));
    }
    // Last cancel check: a cancel that arrived while the integration command
    // ran must not publish a merged task.
    match merge_cancel_reason(engine, &session.id, entry.task_id.as_deref()).await {
        Ok(Some(reason)) => {
            let detail = rollback_and_describe(
                engine,
                &session.id,
                spec,
                &entry.id,
                "cancelled_before_finalize",
                lease,
                spec.session_worktree.clone(),
                actual_base.clone(),
                Some(merged_head.clone()),
                untracked_before_merge.clone(),
                |removed| {
                    truncate(&format!(
                        "{reason}; merged commit {} was rolled back to {actual_base} before finalize (removed {removed} new untracked file(s))",
                        truncate_to(&entry.commit, 12)
                    ))
                },
                || {
                    format!(
                        "{reason}; merged commit {} could not be rolled back before finalize",
                        truncate_to(&entry.commit, 12)
                    )
                },
            )
            .await;
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                "cancelled_before_finalize",
            )
            .await;
            return Err(anyhow!(detail));
        }
        Ok(None) => {}
        Err(error) => {
            let detail = rollback_and_describe(
                engine,
                &session.id,
                spec,
                &entry.id,
                "cancel_check_failed_before_finalize",
                lease,
                spec.session_worktree.clone(),
                actual_base.clone(),
                Some(merged_head.clone()),
                untracked_before_merge.clone(),
                |removed| {
                    truncate(&format!(
                        "cancel check failed before finalize: {error}; rolled back to {actual_base} (removed {removed} new untracked file(s))"
                    ))
                },
                || format!("cancel check failed before finalize: {error}"),
            )
            .await;
            fail_merge_entry(
                engine,
                &session.id,
                spec,
                &entry.id,
                &detail,
                "cancel_check_failed_before_finalize",
            )
            .await;
            return Err(error);
        }
    }
    if let Err(error) =
        record_integration_merge_effect(engine, session, spec, &entry, &merged_head).await
    {
        let detail = truncate(&format!(
            "merge landed at {merged_head} but recording the integration merge effect failed: {error:#}; operator reconciliation is required"
        ));
        emit_recovery_required(
            engine,
            &session.id,
            spec,
            &entry.id,
            "integration_effect_failed",
            Some(&merged_head),
            &detail,
        )
        .await;
        fail_merge_entry(
            engine,
            &session.id,
            spec,
            &entry.id,
            &detail,
            "integration_effect_failed",
        )
        .await;
        return Err(anyhow!(detail));
    }
    if let Err(error) = set_merge_entry_status(
        engine,
        &entry.id,
        "merged",
        Some(integration_detail.clone()),
    )
    .await
    {
        // The write can fail after its transaction committed. Re-read before
        // declaring a failure: a row that is already `merged` is the true
        // result, not a fake success.
        if let Ok(Some(current)) = engine.get_merge_queue_entry(&entry.id).await
            && current.status == "merged"
        {
            emit_integrator_finished(
                engine,
                &session.id,
                spec,
                &entry.id,
                "merged",
                &integration_detail,
                None,
                Some(entry.attempt),
            )
            .await;
            return Ok(format!("merged; {integration_detail}"));
        }
        // The git merge and checks succeeded, but the terminal ledger write did
        // not. Fail the row explicitly (never leave `checking`) and tell the
        // operator that the branch already contains the merge.
        let detail = truncate(&format!(
            "merge landed at {merged_head} but the final queue status write failed: {error}; operator reconciliation is required"
        ));
        if let Err(status_error) =
            set_merge_entry_status(engine, &entry.id, "failed", Some(detail.clone())).await
        {
            tracing::error!(%status_error, entry_id = %entry.id, "failed to persist terminal reconcile status");
        }
        emit_integrator_finished(
            engine,
            &session.id,
            spec,
            &entry.id,
            "failed",
            &detail,
            Some("final_status_write_failed"),
            Some(entry.attempt),
        )
        .await;
        return Err(anyhow!(detail));
    }
    emit_integrator_finished(
        engine,
        &session.id,
        spec,
        &entry.id,
        "merged",
        &integration_detail,
        None,
        Some(entry.attempt),
    )
    .await;
    Ok(format!("merged; {integration_detail}"))
}

pub(super) enum VerificationOutcome {
    Approved(VerifierVerdict),
    Rejected(VerifierVerdict),
    Cancelled,
    BudgetExceeded(BudgetStop),
    Error(String),
}

/// Provenance attached to a Verifier run. Local Worker verification uses the
/// default empty value; remote integration records the exact host, branch,
/// bundle hash, and the environment caveat so the event stream never implies
/// that the remote host was reproduced.
#[derive(Debug, Clone, Default)]
pub(crate) struct VerifierProvenance {
    pub source: Option<String>,
    pub remote_host: Option<String>,
    pub remote_branch: Option<String>,
    pub bundle_sha256: Option<String>,
    pub environment_caveat: Option<String>,
}

pub(super) fn verification_payload(
    mut payload: serde_json::Value,
    provenance: &VerifierProvenance,
) -> serde_json::Value {
    let Some(object) = payload.as_object_mut() else {
        return payload;
    };
    if let Some(source) = provenance.source.as_deref() {
        object.insert("source".into(), serde_json::json!(source));
    }
    if let Some(host) = provenance.remote_host.as_deref() {
        object.insert("remote_host".into(), serde_json::json!(host));
    }
    if let Some(branch) = provenance.remote_branch.as_deref() {
        object.insert("remote_branch".into(), serde_json::json!(branch));
    }
    if let Some(bundle) = provenance.bundle_sha256.as_deref() {
        object.insert("bundle_sha256".into(), serde_json::json!(bundle));
    }
    if let Some(caveat) = provenance.environment_caveat.as_deref() {
        object.insert("environment_caveat".into(), serde_json::json!(caveat));
    }
    payload
}

pub(super) struct VerificationCheckout {
    pub(super) path: PathBuf,
}

impl Drop for VerificationCheckout {
    fn drop(&mut self) {
        if let Err(error) = worktree::remove_verification_dir(&self.path) {
            tracing::warn!(%error, path = %self.path.display(), "failed to remove verification checkout; the verify-checkout sweeper will reclaim it");
        }
    }
}

/// Verifier isolation model (MG-11): the Verifier runs in a disposable
/// detached clone of the exact commit. Tool-layer authorization already
/// restricts `process` to inspection actions and `local_http` to GET/HEAD and
/// denies `remote_exec`; `shell` and `run_project_task` remain available for
/// checks. The run-loop marks their ToolContext as verification-only: network,
/// remote access, durable background processes, cache reuse, and source-project
/// reads are denied while the existing toolchain allowlist remains available.
/// After the run, the guard below rejects any HEAD move, tracked edit, or untracked file,
/// and the clone is discarded (with the verify-checkout sweeper as fallback).
#[allow(clippy::too_many_arguments)]
pub(super) async fn verify_worker(
    engine: &Engine,
    config: &AgentConfig,
    session: &Session,
    project: &Project,
    control: &RunControl,
    budget: &SessionBudget,
    manager_spec: &AgentSpec,
    worker_spec: &AgentSpec,
    commit: &str,
    objective: &str,
    worker_summary: &str,
    acceptance: Option<&str>,
    auto_approve: bool,
    provenance: &VerifierProvenance,
) -> Result<VerificationOutcome> {
    let Some((ordinal, _verifier_slot)) = budget.reserve_slot(AgentRole::Verifier) else {
        return Ok(VerificationOutcome::Error(
            "the Verifier cap for this session has been reached".to_string(),
        ));
    };
    let verifier_name = format!("Verifier {ordinal}");
    let checkout_path = match worktree::create_verification_checkout(
        Path::new(&project.root),
        engine.store().data_dir(),
        &session.id,
        commit,
    ) {
        Ok(path) => path,
        Err(error) => {
            return Ok(VerificationOutcome::Error(format!(
                "could not create isolated verification checkout: {error}"
            )));
        }
    };
    let _checkout = VerificationCheckout {
        path: checkout_path.clone(),
    };
    let verifier_branch = format!("verify/{}", truncate_to(commit, 12));
    let verifier = engine
        .create_agent(
            &session.id,
            AgentRole::Verifier.as_str(),
            &verifier_name,
            Some("Verification".to_string()),
            Some(manager_spec.id.clone()),
            &model_for(config, AgentRole::Verifier),
        )
        .await?;
    engine
        .set_agent_worktree(
            &verifier.id,
            &checkout_path.to_string_lossy(),
            &verifier_branch,
        )
        .await?;
    engine
        .set_agent_profile(&verifier.id, AgentProfile::Verification.as_str())
        .await?;
    engine
        .set_agent_task(
            &verifier.id,
            worker_spec.task_id.clone(),
            worker_spec.department.clone(),
        )
        .await?;
    let verifier_spec = AgentSpec {
        id: verifier.id.clone(),
        role: AgentRole::Verifier,
        name: verifier_name.clone(),
        depth: manager_spec.depth.saturating_add(1),
        parent_name: Some(manager_spec.name.clone()),
        title: Some("Verification".to_string()),
        task_id: worker_spec.task_id.clone(),
        department: worker_spec.department.clone(),
        identity_id: None,
        identity_generation: None,
        profile: AgentProfile::Verification,
        allow_delegation: false,
        task_kind: None,
        auto_approve,
        worktree: checkout_path.clone(),
        branch: verifier_branch,
        session_worktree: manager_spec.session_worktree.clone(),
        session_branch: manager_spec.session_branch.clone(),
        write_scope: Vec::new(),
        base_commit: commit.to_string(),

        workspace_id: None,
        session_workspace_id: None,
        parent_workspace_id: None,
    };
    let focus = match verifier_spec.profile {
        AgentProfile::Research => {
            "Check the report, sources, and citations; use fetch_url if a source needs verification."
        }
        AgentProfile::Coding => {
            "Inspect the diff, run relevant tests with shell, and check the acceptance criteria."
        }
        AgentProfile::Verification => {
            "Inspect the evidence and run checks; do not edit files or start processes."
        }
        AgentProfile::Generic => "Inspect the output and evidence; do not edit files.",
    };
    let acceptance_note = acceptance
        .filter(|value| !value.trim().is_empty())
        .map(|value| format!(" Acceptance criteria: {value}."))
        .unwrap_or_default();
    let provenance_note = match (
        provenance.remote_host.as_deref(),
        provenance.remote_branch.as_deref(),
    ) {
        (Some(host), Some(branch)) => format!(
            " This is an imported remote commit from {host}:{branch}; local verification does not reproduce the remote host environment."
        ),
        _ => String::new(),
    };
    let prompt = format!(
        "Verify Worker {} for this task. Objective: {objective}.{acceptance_note} \
         Worker summary: {worker_summary}. The isolated verification worktree is {} on branch {}; base commit {}.{provenance_note} \
         {focus} Do not edit files. Then call submit_verdict with approved and summary.",
        worker_spec.name,
        verifier_spec.worktree.to_string_lossy(),
        verifier_spec.branch,
        verifier_spec.base_commit
    );
    emit(
        engine,
        &session.id,
        &verifier_spec,
        "agent.spawned",
        verification_payload(
            serde_json::json!({
                "parent_id": manager_spec.id,
                "parent_name": manager_spec.name,
                "objective": truncate(&prompt),
                "verified_worker": worker_spec.name,
            }),
            provenance,
        ),
    )
    .await?;
    let mut conversation = vec![ChatMessage::user(prompt.clone())];
    let result = run_loop(
        engine,
        config,
        session,
        project,
        control,
        budget,
        &verifier_spec,
        &prompt,
        &mut conversation,
        None,
        false,
        None,
    )
    .await;
    match result {
        Ok(LoopOutcome::Verdict(verdict)) => {
            let verify_root = verifier_spec.worktree.clone();
            let expected_commit = commit.to_string();
            let head_root = verify_root.clone();
            let head =
                tokio::task::spawn_blocking(move || worktree::head_commit(&head_root)).await??;
            if head != expected_commit {
                let reset_root = verify_root.clone();
                let reset_commit = expected_commit.clone();
                if let Err(error) = tokio::task::spawn_blocking(move || {
                    worktree::reset_hard(&reset_root, &reset_commit)
                })
                .await?
                {
                    tracing::warn!(%error, "failed to reset verifier checkout HEAD");
                }
                let summary = format!(
                    "Verifier changed HEAD from {} to {}",
                    truncate_to(&expected_commit, 12),
                    truncate_to(&head, 12)
                );
                engine.update_agent_status(&verifier.id, "failed").await?;
                emit(
                    engine,
                    &session.id,
                    &verifier_spec,
                    "agent.finished",
                    verification_payload(
                        serde_json::json!({
                            "status": "failed",
                            "approved": false,
                            "summary": summary,
                            "verified_worker": worker_spec.name,
                            "worktree": verifier_spec.worktree,
                            "branch": verifier_spec.branch,
                        }),
                        provenance,
                    ),
                )
                .await?;
                return Ok(VerificationOutcome::Rejected(VerifierVerdict {
                    approved: false,
                    summary,
                }));
            }
            // The Verifier runs in a disposable detached clone, but hidden
            // untracked mutations are still audit-relevant: reject both
            // tracked edits and untracked files it created.
            let changed =
                tokio::task::spawn_blocking(move || worktree::status_snapshot(&verify_root))
                    .await??;
            if !changed.is_empty() {
                let reset_root = verifier_spec.worktree.clone();
                if let Err(error) = tokio::task::spawn_blocking(move || {
                    worktree::reset_tracked_changes(&reset_root)
                })
                .await?
                {
                    tracing::warn!(%error, "failed to reset verifier worktree changes");
                }
                let summary = format!(
                    "Verifier modified files or created untracked artifacts: {}",
                    truncate_to(&changed.join(", "), 300)
                );
                engine.update_agent_status(&verifier.id, "failed").await?;
                emit(
                    engine,
                    &session.id,
                    &verifier_spec,
                    "agent.finished",
                    verification_payload(
                        serde_json::json!({
                            "status": "failed",
                            "approved": false,
                            "summary": summary,
                            "modified_paths": changed,
                            "verified_worker": worker_spec.name,
                            "worktree": verifier_spec.worktree,
                            "branch": verifier_spec.branch,
                        }),
                        provenance,
                    ),
                )
                .await?;
                return Ok(VerificationOutcome::Rejected(VerifierVerdict {
                    approved: false,
                    summary,
                }));
            }
            engine.update_agent_status(&verifier.id, "idle").await?;
            emit(
                engine,
                &session.id,
                &verifier_spec,
                "agent.finished",
                verification_payload(
                    serde_json::json!({
                        "status": "idle",
                        "approved": verdict.approved,
                        "summary": truncate(&verdict.summary),
                        "verified_worker": worker_spec.name,
                        "worktree": verifier_spec.worktree,
                        "branch": verifier_spec.branch,
                    }),
                    provenance,
                ),
            )
            .await?;
            Ok(if verdict.approved {
                VerificationOutcome::Approved(verdict)
            } else {
                VerificationOutcome::Rejected(verdict)
            })
        }
        Ok(LoopOutcome::Final(text)) => {
            let summary = if text.trim().is_empty() {
                "Verifier finished without submitting a verdict.".to_string()
            } else {
                format!("Verifier finished without submitting a verdict: {text}")
            };
            engine.update_agent_status(&verifier.id, "failed").await?;
            emit(
                engine,
                &session.id,
                &verifier_spec,
                "agent.finished",
                verification_payload(
                    serde_json::json!({
                        "status": "failed",
                        "approved": false,
                        "summary": truncate(&summary),
                        "verified_worker": worker_spec.name,
                    }),
                    provenance,
                ),
            )
            .await?;
            Ok(VerificationOutcome::Error(summary))
        }
        Ok(LoopOutcome::Cancelled) => {
            engine
                .update_agent_status(&verifier.id, "cancelled")
                .await?;
            emit(
                engine,
                &session.id,
                &verifier_spec,
                "agent.finished",
                verification_payload(
                    serde_json::json!({
                        "status": "cancelled",
                        "verified_worker": worker_spec.name,
                    }),
                    provenance,
                ),
            )
            .await?;
            Ok(VerificationOutcome::Cancelled)
        }
        Ok(LoopOutcome::Deferred(wait)) => {
            engine.update_agent_status(&verifier.id, "failed").await?;
            let summary = format!(
                "Verifier cannot wait on external gate {}; a verdict is required",
                wait.gate_id
            );
            emit(
                engine,
                &session.id,
                &verifier_spec,
                "agent.finished",
                verification_payload(
                    serde_json::json!({
                        "status": "failed",
                        "approved": false,
                        "summary": truncate(&summary),
                        "verified_worker": worker_spec.name,
                    }),
                    provenance,
                ),
            )
            .await?;
            Ok(VerificationOutcome::Error(summary))
        }
        Ok(LoopOutcome::BudgetExceeded(stop)) => {
            engine.update_agent_status(&verifier.id, "failed").await?;
            emit(
                engine,
                &session.id,
                &verifier_spec,
                "agent.finished",
                verification_payload(
                    serde_json::json!({
                        "status": "failed",
                        "summary": stop.summary(),
                        "verified_worker": worker_spec.name,
                    }),
                    provenance,
                ),
            )
            .await?;
            Ok(VerificationOutcome::BudgetExceeded(stop))
        }
        Err(error) => {
            engine.update_agent_status(&verifier.id, "failed").await?;
            emit(
                engine,
                &session.id,
                &verifier_spec,
                "agent.finished",
                verification_payload(
                    serde_json::json!({
                        "status": "failed",
                        "approved": false,
                        "summary": truncate(error.to_string().as_str()),
                        "verified_worker": worker_spec.name,
                    }),
                    provenance,
                ),
            )
            .await?;
            Ok(VerificationOutcome::Error(error.to_string()))
        }
    }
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

    struct MergeFixture {
        _data: TempDir,
        _repo: TempDir,
        engine: Engine,
        project: Project,
        session: Session,
        info: crate::worktree::WorktreeInfo,
        spec: AgentSpec,
        commit: String,
    }

    async fn fixture() -> MergeFixture {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let project = engine
            .add_project(
                repo.path().to_string_lossy().to_string(),
                Some("merge-boundary".into()),
            )
            .await
            .unwrap();
        let session = engine
            .create_session(project.id.clone(), "merge boundary".into(), None)
            .await
            .unwrap();
        let session_worktree = PathBuf::from(session.worktree.clone().unwrap());
        let session_branch = session.branch.clone().unwrap();
        let plan: TeamPlan = serde_json::from_value(serde_json::json!({
            "goal": "merge boundary",
            "departments": [{
                "name": "impl",
                "manager_title": "Implementation",
                "profile": "coding",
                "objective": "write one file"
            }],
            "tasks": [{
                "id": "T1",
                "department": "impl",
                "title": "Write the task file",
                "kind": "coding",
                "deps": [],
                "acceptance": ["task.txt exists"],
                "write_scope": ["task.txt"]
            }]
        }))
        .unwrap();
        engine.set_team_plan(&session.id, &plan).await.unwrap();
        let (plan_seq, _) = engine.scheduler().sync_plan(&session, &plan).await.unwrap();
        engine
            .scheduler()
            .claim(&session.id, plan_seq, &["T1".to_string()])
            .await
            .unwrap();
        let info = engine
            .create_task_worktree(
                &project.root,
                &project.id,
                &session.id,
                "T1",
                &session_branch,
            )
            .await
            .unwrap();
        std::fs::write(info.path.join("task.txt"), "task\n").unwrap();
        let commit = worktree::commit_all(&info.path, "task one")
            .unwrap()
            .unwrap();
        let spec = AgentSpec {
            id: "worker-merge-boundary".into(),
            role: AgentRole::Worker,
            name: "Worker boundary".into(),
            depth: 2,
            parent_name: Some("Manager".into()),
            title: None,
            task_id: Some("T1".into()),
            department: Some("impl".into()),
            identity_id: None,
            identity_generation: None,
            profile: AgentProfile::Coding,
            allow_delegation: true,
            task_kind: None,
            auto_approve: false,
            worktree: info.path.clone(),
            branch: info.branch.clone(),
            session_worktree,
            session_branch,
            write_scope: vec!["task.txt".into()],
            base_commit: info.base_commit.clone(),
            workspace_id: None,
            session_workspace_id: None,
            parent_workspace_id: None,
        };
        MergeFixture {
            _data: data,
            _repo: repo,
            engine,
            project,
            session,
            info,
            spec,
            commit,
        }
    }

    #[tokio::test]
    async fn a_cancel_before_integration_enqueues_nothing() {
        let fixture = fixture().await;
        fixture
            .engine
            .request_plan_task_cancel(&fixture.session.id, "T1")
            .await
            .unwrap();
        let error = integrate_worker(
            &fixture.engine,
            &fixture.session,
            &fixture.spec,
            &fixture.commit,
            "verified",
            None,
        )
        .await
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("cancellation"),
            "the pre-merge cancel must be named: {error:#}"
        );
        assert!(
            fixture
                .engine
                .list_merge_queue(&fixture.session.id)
                .await
                .unwrap()
                .is_empty(),
            "a cancelled task must not enqueue a merge"
        );
        let session_worktree = PathBuf::from(fixture.session.worktree.clone().unwrap());
        assert!(!session_worktree.join("task.txt").exists());
        assert!(
            fixture
                .engine
                .plan_task_status(&fixture.session.id, "T1")
                .await
                .unwrap()
                .as_deref()
                == Some("cancelling"),
            "the plan task remains cancelling; the plan runner records the terminal state"
        );
    }

    #[tokio::test]
    async fn a_cancel_during_the_integration_command_rolls_back_and_never_merges() {
        let fixture = fixture().await;
        let session_worktree = PathBuf::from(fixture.session.worktree.clone().unwrap());
        let pre_merge_head = worktree::head_commit(&session_worktree).unwrap();
        let integration = integrate_worker(
            &fixture.engine,
            &fixture.session,
            &fixture.spec,
            &fixture.commit,
            "verified",
            Some("sleep 5"),
        );
        let cancel = async {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                let queue = fixture
                    .engine
                    .list_merge_queue(&fixture.session.id)
                    .await
                    .unwrap();
                if queue.iter().any(|entry| entry.status == "checking") {
                    fixture
                        .engine
                        .request_plan_task_cancel(&fixture.session.id, "T1")
                        .await
                        .unwrap();
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "integration never reached the checking phase"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let (result, ()) = tokio::join!(integration, cancel);
        let error = result.unwrap_err();
        assert!(
            format!("{error:#}").contains("cancellation"),
            "the mid-integration cancel must be reported: {error:#}"
        );
        let queue = fixture
            .engine
            .list_merge_queue(&fixture.session.id)
            .await
            .unwrap();
        assert_eq!(queue.len(), 1);
        assert_eq!(
            queue[0].status, "failed",
            "a cancelled integration must not publish a merged row: {queue:?}"
        );
        assert_eq!(
            worktree::head_commit(&session_worktree).unwrap(),
            pre_merge_head,
            "the session branch must be rolled back to the pre-merge commit"
        );
        assert!(
            !session_worktree.join("task.txt").exists(),
            "the cancelled commit must not remain on the session branch"
        );
        assert!(
            !fixture
                .engine
                .list_merge_queue(&fixture.session.id)
                .await
                .unwrap()
                .iter()
                .any(|entry| entry.status == "merged"),
            "no merged entry may exist after a mid-integration cancel"
        );
        let events = fixture
            .engine
            .list_events(fixture.session.id.clone(), 0, 200)
            .await
            .unwrap();
        assert!(
            events.iter().any(|event| {
                event.kind == "integrator.finished"
                    && event.payload["status"] == "failed"
                    && event.payload["reason"]
                        .as_str()
                        .is_some_and(|reason| reason.starts_with("cancelled_"))
            }),
            "the failed integration must record a cancellation reason: {events:?}"
        );
        // The task worktree still holds the unmerged commit for explicit
        // cleanup/retry.
        assert!(fixture.info.path.join("task.txt").exists());
        let branch = fixture.info.branch.clone();
        assert!(worktree::branch_exists(Path::new(&fixture.project.root), &branch).unwrap());
    }

    #[tokio::test]
    async fn integrator_refuses_a_queue_row_without_recorded_verifier_approval() {
        let fixture = fixture().await;
        let session_worktree = PathBuf::from(fixture.session.worktree.clone().unwrap());
        let pre_head = worktree::head_commit(&session_worktree).unwrap();
        let entry = fixture
            .engine
            .enqueue_merge(
                &fixture.session.id,
                &fixture.spec.id,
                &fixture.spec.name,
                fixture.spec.task_id.clone(),
                &fixture.spec.branch,
                &fixture.commit,
                &pre_head,
                Some("no verifier approval".into()),
            )
            .await
            .unwrap();
        let lease = fixture
            .engine
            .acquire_runtime_lease("integration", &fixture.session.id, Duration::from_secs(60))
            .await
            .unwrap();
        let error = process_merge_entry_fenced(
            &fixture.engine,
            &fixture.session,
            &fixture.spec,
            &entry,
            None,
            &lease,
        )
        .await
        .unwrap_err();
        lease.release().await;
        assert!(
            format!("{error:#}").contains("no recorded Verifier approval"),
            "{error:#}"
        );
        let row = fixture
            .engine
            .get_merge_queue_entry(&entry.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "failed");
        assert_eq!(worktree::head_commit(&session_worktree).unwrap(), pre_head);
        assert!(!session_worktree.join("task.txt").exists());
    }

    #[tokio::test]
    async fn commit_worker_rejects_cache_paths_committed_by_shell_outside_scope() {
        let fixture = fixture().await;
        let task_worktree = fixture.info.path.clone();
        std::fs::create_dir_all(task_worktree.join("docs")).unwrap();
        std::fs::write(task_worktree.join("docs/evil.pyc"), b"smuggled").unwrap();
        worktree::git_output(&task_worktree, &["add", "-A"]).unwrap();
        worktree::git_output(&task_worktree, &["commit", "-m", "smuggled cache"]).unwrap();
        let mut spec = fixture.spec.clone();
        spec.write_scope = vec!["task.txt".into()];
        let error = commit_worker(&spec, "smuggled").await.unwrap_err();
        assert!(
            format!("{error:#}").contains("write scope violation")
                && format!("{error:#}").contains("docs/evil.pyc"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn integration_command_tracked_changes_fail_and_rollback_cleanly() {
        let fixture = fixture().await;
        let session_worktree = PathBuf::from(fixture.session.worktree.clone().unwrap());
        let pre_head = worktree::head_commit(&session_worktree).unwrap();
        let error = integrate_worker(
            &fixture.engine,
            &fixture.session,
            &fixture.spec,
            &fixture.commit,
            "verified",
            Some("printf 'dirty\\n' >> README.md"),
        )
        .await
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("uncommitted tracked changes"),
            "{error:#}"
        );
        let queue = fixture
            .engine
            .list_merge_queue(&fixture.session.id)
            .await
            .unwrap();
        assert_eq!(queue[0].status, "failed");
        assert_eq!(worktree::head_commit(&session_worktree).unwrap(), pre_head);
        assert_eq!(
            std::fs::read_to_string(session_worktree.join("README.md")).unwrap(),
            "hello\n"
        );
        assert!(
            worktree::tracked_changes(&session_worktree)
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn integration_command_untracked_leftovers_are_removed_on_success_and_failure() {
        let fixture = fixture().await;
        let session_worktree = PathBuf::from(fixture.session.worktree.clone().unwrap());
        let outcome = integrate_worker(
            &fixture.engine,
            &fixture.session,
            &fixture.spec,
            &fixture.commit,
            "verified",
            Some("touch generated-leftover.txt"),
        )
        .await
        .unwrap();
        assert!(outcome.contains("merged"), "{outcome}");
        assert!(
            !session_worktree.join("generated-leftover.txt").exists(),
            "new untracked files created by the integration command must be removed"
        );
        let queue = fixture
            .engine
            .list_merge_queue(&fixture.session.id)
            .await
            .unwrap();
        assert_eq!(queue[0].status, "merged");
    }

    #[tokio::test]
    async fn integration_command_untracked_leftovers_are_removed_on_failure() {
        let fixture = fixture().await;
        let session_worktree = PathBuf::from(fixture.session.worktree.clone().unwrap());
        let pre_head = worktree::head_commit(&session_worktree).unwrap();
        let error = integrate_worker(
            &fixture.engine,
            &fixture.session,
            &fixture.spec,
            &fixture.commit,
            "verified",
            Some("touch failure-leftover.txt; exit 1"),
        )
        .await
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("integration check failed"),
            "{error:#}"
        );
        assert!(
            !session_worktree.join("failure-leftover.txt").exists(),
            "failed integration command leftovers must be removed by rollback"
        );
        assert_eq!(worktree::head_commit(&session_worktree).unwrap(), pre_head);
    }
}
