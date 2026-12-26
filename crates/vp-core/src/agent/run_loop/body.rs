use super::focus::{focus_nudge_text, focus_nudge_turns};
use super::*;

/// Refresh a run-local budget from the persisted effective budget. This is
/// intentionally called for every role: Worker/Labour/Manager/Scout runs do not
/// own the Auto turn state machine, but they still share the session's token,
/// cost, time, and unlimited settings.
async fn refresh_session_budget(
    engine: &Engine,
    session: &Session,
    budget: &SessionBudget,
) -> Result<()> {
    let status = engine.session_budget(&session.id).await?;
    budget.apply_status(&status);
    Ok(())
}

/// Stable provider-turn failure: the model returned neither text nor a tool
/// call. This is a typed error rather than a successful empty answer so the run
/// journal and session status record a failure.
#[derive(Debug)]
pub(in crate::agent) struct EmptyProviderTurnError;

impl std::fmt::Display for EmptyProviderTurnError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "PROVIDER_EMPTY_TURN: the provider returned an assistant turn with no text and no tool calls"
        )
    }
}

impl std::error::Error for EmptyProviderTurnError {}

mod parallel_support;
use parallel_support::*;

#[allow(clippy::too_many_arguments)]
pub(in crate::agent) async fn run_loop_body(
    engine: &Engine,
    config: &AgentConfig,
    session: &Session,
    project: &Project,
    control: &RunControl,
    budget: &SessionBudget,
    spec: &AgentSpec,
    objective: &str,
    conversation: &mut Vec<ChatMessage>,
    conversation_ids: Option<&mut Vec<Option<String>>>,
    top_level: bool,
    journal: &crate::run_journal::RunJournal,
    resumed: bool,
) -> Result<LoopOutcome> {
    let mut owned_ids = Vec::new();
    let conversation_ids: &mut Vec<Option<String>> = match conversation_ids {
        Some(ids) => {
            // Every append must keep the two vectors index-aligned. Repair a
            // legacy/misaligned caller defensively instead of letting
            // compaction cut at the wrong message id.
            if ids.len() < conversation.len() {
                ids.resize(conversation.len(), None);
            } else if ids.len() > conversation.len() {
                ids.truncate(conversation.len());
            }
            ids
        }
        None => {
            // Child/delegated runs supply a non-empty starting conversation
            // (for example the child objective) but no stored ids. Every
            // entry must still have a slot, with `None` for messages that are
            // not persisted in the session transcript.
            owned_ids.resize(conversation.len(), None);
            &mut owned_ids
        }
    };
    let mut citations = CitationRegistry::default();
    let mut active_skill: Option<Skill> = None;
    let mut deferred_wait: Option<DeferredWait> = None;
    let mut delivery_nudge_sent = false;
    let mut last_lease_heartbeat = Instant::now();
    const RUN_LEASE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(300);
    let task_priority = if let Some(task_id) = &spec.task_id {
        engine
            .get_team_plan(&session.id)
            .await
            .ok()
            .flatten()
            .and_then(|plan| {
                plan.tasks
                    .iter()
                    .find(|task| &task.id == task_id)
                    .map(|task| task.priority)
            })
            .unwrap_or(0)
    } else {
        0
    };
    let capacity_priority = task_capacity_priority(session.priority, task_priority);
    let _capacity_permit = if matches!(
        spec.role,
        AgentRole::Worker | AgentRole::Labour | AgentRole::Scout
    ) && !spec.auto_approve
    {
        let worker_lane = matches!(spec.role, AgentRole::Worker | AgentRole::Scout);
        match config.capacity.try_acquire(spec.role, &session.id) {
            Some(permit) => Some(permit),
            None => {
                let snapshot = config.capacity.snapshot();
                emit(
                    engine,
                    &session.id,
                    spec,
                    "agent.capacity_wait",
                    serde_json::json!({
                        "role": spec.role.as_str(),
                        "limit": if worker_lane {
                            snapshot.worker_limit
                        } else {
                            snapshot.labour_limit
                        },
                        "available": if worker_lane {
                            snapshot.worker_available
                        } else {
                            snapshot.labour_available
                        },
                    }),
                )
                .await?;
                engine.update_agent_status(&spec.id, "queued").await?;
                control
                    .preempt
                    .set_phase(crate::preemption::Phase::Queue, None);
                let permit = match config
                    .capacity
                    .acquire(spec.role, &session.id, capacity_priority, control)
                    .await
                {
                    Some(permit) => permit,
                    None => return Ok(LoopOutcome::Cancelled),
                };
                engine.update_agent_status(&spec.id, "running").await?;
                emit(
                    engine,
                    &session.id,
                    spec,
                    "agent.capacity_ready",
                    serde_json::json!({
                        "role": spec.role.as_str(),
                        "waited": true,
                    }),
                )
                .await?;
                Some(permit)
            }
        }
    } else {
        None
    };
    let _scope_guard = if matches!(spec.role, AgentRole::Worker | AgentRole::Labour) {
        control
            .preempt
            .set_phase(crate::preemption::Phase::Queue, None);
        match config
            .scope_locks
            .acquire(
                &project.id,
                &session.id,
                &spec.id,
                &spec.write_scope,
                control,
            )
            .await?
        {
            Some(guard) => Some(guard),
            None => return Ok(LoopOutcome::Cancelled),
        }
    } else {
        None
    };
    let shell_policy = engine.get_shell_policy(&project.id).await?;
    let effect_policy = engine.get_effect_policy(&project.id).await?;
    let secret_data_dir = engine.store().data_dir().to_path_buf();
    let mut secret_roots =
        tokio::task::spawn_blocking(move || shell_secret_roots(&secret_data_dir))
            .await
            .map_err(|error| anyhow!("shell secret-root scan task failed: {error}"))?;
    secret_roots.extend(shell_policy.read_deny.iter().map(PathBuf::from));
    let mut tool_context = ToolContext {
        root: spec.worktree.clone(),
        project_root: PathBuf::from(&project.root),
        sandbox_root: engine
            .store()
            .data_dir()
            .join("sandbox")
            .join(&session.id)
            .join(&spec.id),
        secret_roots,
        network_allowed: shell_policy.network != "deny",
        home: std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default(),
        restrict_home: shell_policy.restrict_home,
        read_jail: shell_policy.read_jail,
        git_branch: Some(spec.branch.clone()),
        remote: engine.remote_access(&project.id).await?.map(Arc::new),
        session_id: Some(session.id.clone()),
        agent_id: Some(spec.id.clone()),
        task_id: spec.task_id.clone(),
        process_supervisor: Some(Arc::clone(engine.process_supervisor())),
        test_cache: Some(Arc::new(crate::test_cache::TestCacheAccess::new(
            engine.store().clone(),
            project.id.clone(),
        ))),
    };
    if spec.role == AgentRole::Verifier {
        tool_context.restrict_for_verification();
    }
    let run_contract = derive_contract_for_run(engine, project, session, spec).await?;
    let run_contract_policy = engine
        .get_contract_policy(&project.id)
        .await
        .unwrap_or_default();
    let mut run_contract_usage = match &run_contract {
        Some(contract) => engine
            .contract_usage(&contract.contract_id)
            .await
            .unwrap_or_default(),
        None => crate::contract::MutationUsage::default(),
    };
    let mut identity_memory_telemetry = None;
    // Resolve the session tool surface once and use the same frozen bundle for
    // prompt sections, hashes, context estimates, provider requests, cache warm,
    // tool_search promotion, and Code Mode bindings.
    let PromptAssembly {
        surface,
        frozen_bundle,
        sections,
        dynamic_mcp: dynamic_mcp_tools,
    } = build_prompt_and_bundle(
        engine,
        config,
        project,
        session,
        spec,
        run_contract.as_ref(),
        objective,
        true,
        InstructionBuildMode::Materialize,
        Some(&mut identity_memory_telemetry),
        Some(&session.id),
    )
    .await?;
    // Tail memory is appended to history once, at the position where it was
    // first seen, and is never reinserted ahead of newer messages. Without this
    // anchor a freshly rebuilt memory brief would move every turn and break the
    // provider prefix after the previous prompt. The anchor is a stable system
    // message; Anthropic projects it to a `[memory]` user message because its
    // `system` field is top-level.
    let memory_anchor = ensure_memory_anchor(
        engine,
        session,
        spec,
        &sections,
        conversation,
        conversation_ids,
        top_level,
    )
    .await?;
    let system = sections.render();
    // Retained for older adapters and the Anthropic legacy fallback. It never
    // contains volatile run context or memory.
    let stable_prefix = sections.stable_prefix();
    // The tool bundle is frozen for the run by `build_prompt_and_bundle`.
    // Skill activation is enforced at execution time, not by filtering schemas
    // mid-run, and dynamic MCP schemas are sorted and appended exactly once.
    // This is the prefix that every provider call in the run receives unchanged.
    let mut tools = frozen_bundle.tools.clone();
    let system_tokens = estimate_context_tokens(&system);
    let mut tool_tokens = serde_json::to_string(&tools)
        .map(|schema| estimate_context_tokens(&schema))
        .unwrap_or(0);
    let compaction_policy = context_compaction_policy(config, spec.role);
    let (context_threshold, context_hard_limit) =
        (compaction_policy.threshold, compaction_policy.hard_limit);
    if context_hard_limit != u64::MAX
        && system_tokens.saturating_add(tool_tokens) > context_hard_limit
    {
        return Err(anyhow!(
            "system prompt and tool schemas (~{} tokens) exceed the model context hard limit ({}); increase VERLINPARK_CONTEXT_WINDOW or role context_window, or reduce enabled tools/MCP servers",
            system_tokens.saturating_add(tool_tokens),
            context_hard_limit
        ));
    }
    let model_name = model_for(config, spec.role);
    let mut prompt_hashes = sections.hashes(&model_name, &tools);
    let mut prefix_hash = prompt_hashes.prefix_hash.clone();
    let contract_section = prompt_hashes
        .head_sections
        .iter()
        .find(|section| section.key == "session/contract");
    let contract_hash = contract_section.map(|section| section.hash.clone());
    let contract_chars = prompt_hashes.section_chars.get("session/contract").copied();
    let contract_policy_enabled = engine
        .get_contract_policy(&project.id)
        .await
        .map(|policy| policy.enabled)
        .unwrap_or(false);
    let cache_policy = engine
        .get_cache_policy(&project.id)
        .await
        .unwrap_or_default();
    let mut cache_plan = crate::prompt_cache::request_cache_plan(
        &config.provider_name,
        &sections,
        tools.len(),
        conversation.len(),
        &cache_policy,
        spec.role.as_str(),
    );
    let mut cache_config =
        crate::prompt_cache::prompt_cache_config(&cache_policy, spec.role.as_str());
    let provider_capabilities = config.provider.cache_capabilities();
    // L4 finalizes the shareable epoch. It commits to the model, canonical
    // tool hash, and ordered core/project section hashes. Session context, run
    // task, prompt, memory, and tail bytes are deliberately excluded.
    let mut prompt_epoch = crate::cache_epoch::CacheEpoch::from_hashes(&model_name, &prompt_hashes);
    let previous_prefix_event = engine
        .recent_events_of_kind(&session.id, "context.prompt_prefix", 1)
        .await?
        .into_iter()
        .last();
    let previous_epoch = previous_prefix_event
        .as_ref()
        .and_then(|event| crate::cache_epoch::CacheEpoch::from_event_payload(&event.payload));
    let epoch_change_reason = crate::cache_epoch::epoch_change_reason(
        previous_epoch.as_ref().map(|epoch| &epoch.identity),
        &prompt_epoch.identity,
    );
    let mut epoch_reuse = engine
        .cache_epoch_reuse(&project.id, &prompt_epoch.hash, &session.id)
        .await?;
    let identity_section_count = prompt_hashes.identity_sections.len();
    let identity_memory_present = prompt_hashes.section_chars.contains_key("agent/memory");
    let identity_memory_payload = identity_memory_telemetry
        .as_ref()
        .and_then(crate::identity_memory::IdentityMemoryBrief::telemetry);
    let identity_hash_value =
        (!prompt_hashes.identity_hash.is_empty()).then(|| prompt_hashes.identity_hash.clone());
    let mut prefix_payload = serde_json::json!({
        "version": prompt_hashes.prompt_layout,
        "prompt_layout": prompt_hashes.prompt_layout,
        "prompt_layout_name": crate::instruction::prompt_layout_name(prompt_hashes.prompt_layout),
        "instruction_state_id": crate::instruction::instruction_state_id(
            &session.id,
            &spec.id,
            spec.role == AgentRole::Leader,
        ),
        "provider_tail_system": provider_capabilities.tail_system.accepts_system(),
        "provider_wire": provider_capabilities.wire.as_str(),
        "tail_system_capability": provider_capabilities.tail_system.as_str(),
        "canonical_version": vp_providers::canonical::CANONICAL_VERSION,
        "memory_anchor": memory_anchor,
        "cache_break_events": crate::conversation::CACHE_BREAK_EVENT,
        "model": model_name,
        "tool_bundle": frozen_bundle.selection.kind.as_str(),
        "tool_bundle_mode": surface.mode.as_str(),
        "tool_surface": surface.payload(),
        "tool_bundle_hash": frozen_bundle.bundle_hash,
        "tool_bundle_reason": frozen_bundle.selection.reason,
        "tool_bundle_fallback": frozen_bundle.selection.fallback,
        "tool_bundle_tool_count": frozen_bundle.builtin_count(),
        "tool_bundle_mcp_count": frozen_bundle.mcp_count(),
        "tool_bundle_total_tool_count": frozen_bundle.tool_count(),
        "tool_bundle_target_limit": frozen_bundle.target_limit,
        "tool_bundle_within_target": frozen_bundle.within_target(),
        "tool_bundle_omitted": &frozen_bundle.omitted,
        "tool_bundle_warnings": frozen_bundle.warnings.iter().map(|warning| warning.payload()).collect::<Vec<_>>(),
        "tool_bundle_frozen": true,
        "stable_system_hash": prompt_hashes.stable_system_hash,
        "stable_prefix_hash": prompt_hashes.stable_prefix_hash,
        "core_hash": prompt_hashes.core_hash,
        "project_hash": prompt_hashes.project_hash,
        "tools_hash": prompt_hashes.tools_hash,
        "volatile_hash": prompt_hashes.volatile_hash,
        "prefix_hash": prefix_hash,
        "cache_generation": prefix_hash,
        // S3 identity metadata. It is hash/size only; no identity prompt text
        // or memory brief ever enters telemetry.
        "identity_hash": identity_hash_value,
        "identity_id": prompt_hashes.identity_id,
        "identity_generation": prompt_hashes.identity_generation,
        "identity_sections": prompt_hashes.identity_sections,
        "identity_section_count": identity_section_count,
        "identity_memory_present": identity_memory_present,
        // S5 memory telemetry: counts/hashes/chars only. Content never enters
        // the event stream.
        "identity_memory": identity_memory_payload,
        // The finalized L4 epoch replaces the L1 placeholder. A compaction
        // boundary later in the run records a conversation-cache reset; it
        // does not rewrite this shareable instruction identity.
        "cache_epoch_source": "l4",
        "cache_epoch_placeholder": false,
        "cache_epoch_previous": previous_epoch.as_ref().map(|epoch| epoch.hash.clone()),
        "cache_epoch_changed": previous_epoch.as_ref().map(|epoch| epoch.hash.as_str()) != Some(prompt_epoch.hash.as_str()),
        "cache_epoch_change_reason": epoch_change_reason.as_str(),
        "cache_epoch_reused_from_sessions": epoch_reuse.prior_sessions,
        "cache_epoch_session_seen_before": !epoch_reuse.first_session_call,
        "cache_epoch_session_calls": epoch_reuse.session_calls,
        "head_sections": prompt_hashes.head_sections,
        "tail_sections": prompt_hashes.tail_sections,
        "section_chars": prompt_hashes.section_chars,
        "contract_hash": contract_hash,
        "contract_chars": contract_chars,
        "contract_capsule": contract_hash.is_some(),
        "contract_policy_enabled": contract_policy_enabled,
        "tool_count": tools.len(),
        "core_chars": sections.core.chars().count(),
        "project_chars": sections.project.chars().count(),
        "volatile_chars": sections.volatile.chars().count(),
        "stable_prefix_chars": stable_prefix.chars().count(),
        "cache_policy": cache_policy,
        "cache_plan": cache_plan.payload(),
        // Heuristic estimate of the system-prompt and tool-schema preamble.
        // This is the same estimate already used for context-limit checks,
        // not provider-reported usage.
        "preamble_tokens_estimate": system_tokens.saturating_add(tool_tokens),
        "system_tokens_estimate": system_tokens,
        "tool_tokens_estimate": tool_tokens,
    });
    if let Some(object) = prefix_payload.as_object_mut() {
        for (key, value) in prompt_epoch.payload_fields() {
            object.insert(key, value);
        }
    }
    let base_prefix_payload = prefix_payload.clone();
    emit(
        engine,
        &session.id,
        spec,
        "context.prompt_prefix",
        prefix_payload,
    )
    .await?;
    // Durable per-run manifest. It is separate from `context.prompt_prefix`
    // so cache/prefix readers can stay small while an operator can inspect the
    // exact frozen tool list without a provider call.
    emit(
        engine,
        &session.id,
        spec,
        "context.tool_bundle",
        tool_bundle_manifest_with_surface(&frozen_bundle, surface),
    )
    .await?;
    // Seed miss attribution from the latest persisted ordinary agent call.
    // Warm calls are real provider calls but describe the stable sections only,
    // so comparing an agent call to a warm would mislabel a role/tool change as
    // churn. A resumed run can still attribute a tool/project change to the
    // previous agent generation.
    let recent_cache_events = engine
        .recent_events_of_kind(&session.id, "context.cache", 1_000)
        .await?;
    let latest_agent_cache_event = recent_cache_events.iter().rev().find(|event| {
        event
            .payload
            .get("warm")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
            && cache_event_belongs_to(&event.payload, spec)
    });
    // The canonical continuity tracker reads `message_prefix_hash` as the
    // canonical chain hash. The legacy raw-list tracker reads the same key, so
    // seed it from the namespaced raw hash when present (legacy events without
    // the raw field still decode as before).
    let cache_seed =
        latest_agent_cache_event.map(|event| legacy_cache_tracker_seed(&event.payload));
    let mut cache_tracker = crate::prompt_cache::CacheCallTracker::from_event(cache_seed.as_ref());
    let mut message_tracker = crate::conversation::MessagePrefixTracker::from_event(
        latest_agent_cache_event.map(|event| &event.payload),
    );
    let run_capabilities = config.provider.cache_capabilities();
    if let Some(payload) = crate::conversation::capability_change_payload(
        run_capabilities,
        latest_agent_cache_event.map(|event| &event.payload),
        &config.provider_name,
    ) && let Err(error) = emit(
        engine,
        &session.id,
        spec,
        "context.cache_capability",
        payload,
    )
    .await
    {
        tracing::warn!(%error, "could not persist provider cache capability telemetry");
    }
    // A compaction that happened after the last provider call (manual compact,
    // or an automatic compaction at the end of a previous run) makes the next
    // observation a reset, not a generic edit. Event sequence numbers are
    // per-session and monotonic, so this comparison is exact.
    if let Some(compaction) = engine
        .latest_event_of_kind(&session.id, "context.compacted")
        .await?
        && latest_agent_cache_event.is_none_or(|cache| compaction.seq > cache.seq)
    {
        message_tracker.mark_compaction();
    }
    if resumed && cache_policy.warm_on_resume && !budget.exhausted() {
        // Explicit policy opt-in only. The default is false, so a normal run
        // still makes exactly one provider call per turn.
        let warm_sections = build_prompt_sections_with_surface(
            engine,
            project,
            session,
            spec,
            None,
            objective,
            false,
            InstructionBuildMode::Materialize,
            None,
            surface,
            &frozen_bundle,
        )
        .await?;
        match warm_prompt_cache(
            engine,
            config,
            session,
            spec,
            control,
            budget,
            &warm_sections,
            &tools,
            surface,
            "resume",
        )
        .await
        {
            Ok(result) => {
                tracing::info!(
                    session_id = %session.id,
                    input_tokens = result.input_tokens,
                    cache_read_tokens = result.cache_read_tokens,
                    cost_usd = result.cost_usd,
                    "warmed the stable prompt prefix before resuming"
                );
            }
            Err(error) => {
                tracing::warn!(%error, "cache warm on resume failed; continuing the run");
                if let Err(emit_error) = emit(
                    engine,
                    &session.id,
                    spec,
                    "context.cache_warm",
                    serde_json::json!({
                        "session_id": session.id,
                        "warmed": false,
                        "source": "resume",
                        "provider": config.provider_name,
                        "model": model_name,
                        "message": truncate(&format!("{error:#}")),
                    }),
                )
                .await
                {
                    tracing::warn!(%emit_error, "could not persist failed cache warm event");
                }
            }
        }
    }

    let mut calibration = if top_level {
        load_context_calibration(engine, &session.id, &model_name).await
    } else {
        ContextCalibration::default()
    };
    let mut team_plan = engine.get_team_plan(&session.id).await?;
    // Runtime-only effective budgets may use capacity released by completed
    // tasks in the same department. The original plan stays authoritative for
    // prompt/context and is never mutated or persisted by this path. Every
    // task-scoped role (Verifier/Scout included) must see the recorded overlay;
    // otherwise a task that spent more than its stored budget could never be
    // verified. Only a normal Worker/Labour run may append a new event.
    let runtime_budget_plan = if let Some(task_id) = spec.task_id.as_deref() {
        match team_plan.as_ref() {
            Some(plan) => match engine.runtime_effective_plan(session, plan, task_id).await {
                Ok(plan) => plan,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        session_id = %session.id,
                        task_id,
                        "runtime envelope overlay failed; using the stored plan budget"
                    );
                    None
                }
            },
            None => None,
        }
    } else {
        None
    };
    let effective_budget_plan =
        if crate::engine::envelopes::may_append_envelope_reallocation(spec.role, spec.auto_approve)
        {
            if let Some(task_id) = spec.task_id.as_deref() {
                match team_plan.as_ref() {
                    Some(plan) => match engine
                        .effective_plan_for_budget(session, plan, task_id)
                        .await
                    {
                        Ok(Some(plan)) => Some(plan),
                        Ok(None) => runtime_budget_plan,
                        Err(error) => {
                            tracing::warn!(
                                %error,
                                session_id = %session.id,
                                task_id,
                                "envelope reallocation failed; using the recorded runtime overlay"
                            );
                            runtime_budget_plan
                        }
                    },
                    None => runtime_budget_plan,
                }
            } else {
                runtime_budget_plan
            }
        } else {
            runtime_budget_plan
        };
    let project_budget = engine.get_project_budget(&project.id).await?;
    let plan_budget = PlanBudgetScope::from_plan(
        effective_budget_plan.as_ref().or(team_plan.as_ref()),
        spec,
        Some(&project_budget.budget),
        &project.id,
    );
    // Static critical-path context for this run. It is intentionally computed
    // once at run start; a plan revision or completion is picked up by the next
    // run or scheduler tick. A disabled policy returns `None` without touching
    // task admission or provider budgeting.
    let governor_context = engine
        .governor_run_context(&session.id, spec.task_id.as_deref())
        .await?;
    let mut warned_project = false;
    // Bounded in-run prepared-summary cache. It is discarded at run end and
    // never starts a second agent run.
    let mut compaction_runtime = CompactionRuntime::default();
    // Number of prior provider observations for this session/epoch. The first
    // call of a new session can attribute provider cache reads to another
    // session; later calls would double-count the conversation prefix this
    // session itself created.
    let mut epoch_observed_calls = epoch_reuse.session_calls;
    let mut pending_promotions: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    let mut tool_bundle_revision = 0u32;
    let mut active_bundle_hash = frozen_bundle.bundle_hash.clone();
    // Every role in an Auto session gets a runtime so a Worker/Labour/Verifier
    // request can extend the shared budget before a token reservation. Only
    // the top-level Leader owns cumulative turns and the no-progress tracker;
    // child runtimes are request-fit only.
    let owns_turns = top_level && spec.role == AgentRole::Leader;
    let mut auto_budget = AutoBudgetRuntime::load_for(engine, session, owns_turns).await?;
    let explicit_max_turns = if owns_turns {
        auto_budget
            .as_ref()
            .and_then(AutoBudgetRuntime::per_run_turn_limit)
            .or(config.max_turns)
    } else {
        config.max_turns
    };
    // No hidden turn ceiling. A normal plan is bounded by its session
    // token/cost/time budgets, no-progress policy, approvals, and operator
    // cancellation. `u32::MAX` is only the loop-shape sentinel; an explicit
    // operator/Auto-Budget limit still drives the finalize window below.
    let max_turns = explicit_max_turns.unwrap_or(u32::MAX);
    let mut tool_failure_guard = ToolFailureGuard::default();
    // A provider output-token cap is a formatting failure, not a task failure.
    // Give the model a bounded chance to split the same work into smaller tool
    // calls before replaying the entire task in a new run.
    let mut truncation_recoveries = 0u32;
    let mut finalize_nudged = false;
    let focus_nudge_turns = focus_nudge_turns();

    for turn in 0..max_turns {
        // A long plan can outlive the assignment/workspace lease taken when
        // the run attached. Renew both at a bounded cadence. Lease loss is an
        // event-backed warning, not a silent switch to the legacy path.
        if let Some(identity_id) = &spec.identity_id
            && last_lease_heartbeat.elapsed() >= RUN_LEASE_HEARTBEAT_INTERVAL
        {
            match engine.heartbeat_run_leases(&session.id, identity_id).await {
                Ok(report) => {
                    if !report.warnings.is_empty() {
                        emit(
                            engine,
                            &session.id,
                            spec,
                            "agent.lease_heartbeat",
                            serde_json::json!({
                                "identity_id": identity_id,
                                "assignment_renewed": report.assignment_renewed,
                                "workspaces_renewed": report.workspaces_renewed,
                                "warnings": report.warnings,
                            }),
                        )
                        .await?;
                    }
                }
                Err(error) => {
                    emit(
                        engine,
                        &session.id,
                        spec,
                        "agent.lease_heartbeat_failed",
                        serde_json::json!({
                            "identity_id": identity_id,
                            "error": format!("{error:#}").chars().take(1_000).collect::<String>(),
                        }),
                    )
                    .await?;
                }
            }
            last_lease_heartbeat = Instant::now();
        }
        // Provider-facing bytes retained for tool results in this assistant
        // turn. It resets each turn and feeds the per-turn aggregate budget.
        let mut turn_tool_bytes = 0u64;
        if !wait_for_task_resume(engine, &session.id, spec, control).await? {
            return Ok(LoopOutcome::Cancelled);
        }
        if control.is_cancelled() {
            return Ok(LoopOutcome::Cancelled);
        }
        // Re-read the persisted effective budget at every turn boundary for
        // every role. Child Worker/Labour runs do not own the Auto turn state
        // machine, so without this refresh an operator top-up or `unlimited`
        // switch would not reach their run-start `SessionBudget` snapshot.
        refresh_session_budget(engine, session, budget).await?;
        // Auto budget turn accounting and no-progress decisions belong to the
        // top-level Leader only. Child roles use `ensure_request_fits` below.
        if owns_turns
            && let Some(runtime) = auto_budget.as_mut()
            && !runtime
                .before_turn(engine, session, spec, control, budget)
                .await?
        {
            return Ok(LoopOutcome::Cancelled);
        }
        // Child Auto runs may be at the session limit because another agent
        // spent the shared budget. Let the request-fit path extend or pause
        // before the provider call instead of failing the run here.
        if auto_budget.is_none() && budget.exhausted() {
            return Ok(LoopOutcome::BudgetExceeded(BudgetStop::session(budget)));
        }
        if auto_budget.is_none()
            && let Some(reason) = budget.warning()
        {
            emit(
                engine,
                &session.id,
                spec,
                "agent.budget_warning",
                serde_json::json!({
                    "reason": reason,
                    "limit": budget.token_limit(),
                    "spent": budget.spent(),
                    "cost_limit_usd": budget.cost_limit(),
                    "cost_spent_usd": budget.cost_spent(),
                    "time_budget_secs": budget.time_limit().map(|limit| limit.as_secs()),
                    "elapsed_secs": budget.elapsed_secs(),
                }),
            )
            .await?;
        }
        // C8 schema promotion is applied only at a turn boundary. The current
        // provider request still used the frozen bundle that produced the
        // tool_search result; the next request sees the new schema set.
        if !pending_promotions.is_empty() {
            let candidates = std::mem::take(&mut pending_promotions);
            let available = tool_schemas_with_capabilities(
                config,
                spec.role,
                spec.profile,
                spec.allow_delegation,
                &surface.capabilities,
            );
            let mut added = Vec::new();
            for name in candidates {
                if !surface.capabilities.allows_tool(&name) {
                    continue;
                }
                if tools.iter().any(|tool| tool.name == name) {
                    continue;
                }
                if let Some(schema) = available.iter().find(|tool| tool.name == name) {
                    added.push(schema.clone());
                }
            }
            if !added.is_empty() {
                let old_tools_hash = prompt_hashes.tools_hash.clone();
                let old_epoch = prompt_epoch.hash.clone();
                let old_tool_tokens = tool_tokens;
                let prices = role_prices(config, spec.role);
                let added_names = added
                    .iter()
                    .map(|tool| tool.name.clone())
                    .collect::<Vec<_>>();
                let mut candidate_tools = tools.clone();
                candidate_tools.extend(added);
                candidate_tools.sort_by(|left, right| left.name.cmp(&right.name));
                candidate_tools.dedup_by(|left, right| left.name == right.name);
                let candidate_tool_tokens = serde_json::to_string(&candidate_tools)
                    .map(|schema| estimate_context_tokens(&schema))
                    .unwrap_or(0);
                if context_hard_limit != u64::MAX
                    && system_tokens.saturating_add(candidate_tool_tokens) > context_hard_limit
                {
                    if let Err(error) = emit(
                        engine,
                        &session.id,
                        spec,
                        "bundle.revision",
                        serde_json::json!({
                            "bundle": frozen_bundle.selection.kind.as_str(),
                            "tool_bundle_mode": surface.mode.as_str(),
                            "tool_surface": surface.payload(),
                            "revision": tool_bundle_revision,
                            "applied": false,
                            "reason": "context_limit",
                            "added_tools": added_names,
                            "tool_count": tools.len(),
                            "tool_tokens": candidate_tool_tokens,
                            "hard_limit": context_hard_limit,
                            "estimated": true,
                        }),
                    )
                    .await
                    {
                        tracing::warn!(%error, "could not persist rejected bundle revision");
                    }
                } else {
                    tools = candidate_tools;
                    tool_tokens = candidate_tool_tokens;
                    prompt_hashes = sections.hashes(&model_name, &tools);
                    prefix_hash = prompt_hashes.prefix_hash.clone();
                    cache_plan = crate::prompt_cache::request_cache_plan(
                        &config.provider_name,
                        &sections,
                        tools.len(),
                        conversation.len(),
                        &cache_policy,
                        spec.role.as_str(),
                    );
                    cache_config =
                        crate::prompt_cache::prompt_cache_config(&cache_policy, spec.role.as_str());
                    prompt_epoch =
                        crate::cache_epoch::CacheEpoch::from_hashes(&model_name, &prompt_hashes);
                    epoch_reuse = engine
                        .cache_epoch_reuse(&project.id, &prompt_epoch.hash, &session.id)
                        .await?;
                    epoch_observed_calls = epoch_reuse.session_calls;
                    tool_bundle_revision = tool_bundle_revision.saturating_add(1);
                    active_bundle_hash = crate::tool_bundle::canonical_tools_hash(&tools);
                    let schema_tokens_added = tool_tokens.saturating_sub(old_tool_tokens);
                    let lost_cache_read_usd = crate::prompt_cache::round_usd(
                        (schema_tokens_added as f64 / 1_000_000.0) * prices.cache_read,
                    );
                    if let Err(error) = emit(
                        engine,
                        &session.id,
                        spec,
                        "bundle.revision",
                        serde_json::json!({
                            "bundle": frozen_bundle.selection.kind.as_str(),
                            "tool_bundle_mode": surface.mode.as_str(),
                            "tool_surface": surface.payload(),
                            "revision": tool_bundle_revision,
                            "applied": true,
                            "previous_tools_hash": old_tools_hash,
                            "tools_hash": prompt_hashes.tools_hash,
                            "previous_cache_epoch": old_epoch,
                            "cache_epoch": prompt_epoch.hash,
                            "cache_epoch_changed": true,
                            "cache_epoch_change_reason": "tools_changed",
                            "added_tools": added_names,
                            "removed_tools": [],
                            "tool_count": tools.len(),
                            "target_limit": frozen_bundle.target_limit,
                            "over_target": frozen_bundle.target_limit.is_some_and(|limit| tools.len() > limit),
                            "previous_tool_tokens": old_tool_tokens,
                            "tool_tokens": tool_tokens,
                            "schema_tokens_added": schema_tokens_added,
                            "estimated_cache_invalidation_tokens": tool_tokens.max(old_tool_tokens),
                            "cache_read_price_per_million": prices.cache_read,
                            "estimated_lost_cache_read_usd": lost_cache_read_usd,
                            "estimated": true,
                        }),
                    )
                    .await
                    {
                        tracing::warn!(%error, "could not persist bundle revision");
                    }
                    let mut promoted_prefix = base_prefix_payload.clone();
                    if let Some(object) = promoted_prefix.as_object_mut() {
                        object.insert("prefix_hash".into(), serde_json::json!(prefix_hash));
                        object.insert("cache_generation".into(), serde_json::json!(prefix_hash));
                        object.insert(
                            "tools_hash".into(),
                            serde_json::json!(prompt_hashes.tools_hash),
                        );
                        object.insert(
                            "tool_bundle_hash".into(),
                            serde_json::json!(active_bundle_hash),
                        );
                        object.insert(
                            "bundle_revision".into(),
                            serde_json::json!(tool_bundle_revision),
                        );
                        object.insert("tool_bundle_frozen".into(), serde_json::json!(false));
                        object.insert("tool_count".into(), serde_json::json!(tools.len()));
                        object.insert(
                            "tool_bundle_tool_count".into(),
                            serde_json::json!(tools.len()),
                        );
                        object.insert(
                            "tool_bundle_total_tool_count".into(),
                            serde_json::json!(tools.len()),
                        );
                        object.insert(
                            "cache_epoch_change_reason".into(),
                            serde_json::json!("tools_changed"),
                        );
                        object.insert("cache_epoch_changed".into(), serde_json::json!(true));
                        object.insert("cache_epoch_previous".into(), serde_json::json!(old_epoch));
                        object.insert("cache_epoch_source".into(), serde_json::json!("l4"));
                        object.insert("cache_epoch_placeholder".into(), serde_json::json!(false));
                        object.insert(
                            "cache_epoch_reused_from_sessions".into(),
                            serde_json::json!(epoch_reuse.prior_sessions),
                        );
                        object.insert(
                            "cache_epoch_session_seen_before".into(),
                            serde_json::json!(!epoch_reuse.first_session_call),
                        );
                        object.insert(
                            "cache_epoch_session_calls".into(),
                            serde_json::json!(epoch_reuse.session_calls),
                        );
                        object.insert(
                            "stable_prefix_hash".into(),
                            serde_json::json!(prompt_hashes.stable_prefix_hash),
                        );
                        object.insert(
                            "stable_system_hash".into(),
                            serde_json::json!(prompt_hashes.stable_system_hash),
                        );
                        object.insert(
                            "core_hash".into(),
                            serde_json::json!(prompt_hashes.core_hash),
                        );
                        object.insert(
                            "project_hash".into(),
                            serde_json::json!(prompt_hashes.project_hash),
                        );
                        object.insert(
                            "volatile_hash".into(),
                            serde_json::json!(prompt_hashes.volatile_hash),
                        );
                        object.insert(
                            "head_sections".into(),
                            serde_json::json!(prompt_hashes.head_sections),
                        );
                        object.insert(
                            "tail_sections".into(),
                            serde_json::json!(prompt_hashes.tail_sections),
                        );
                        object.insert(
                            "section_chars".into(),
                            serde_json::json!(prompt_hashes.section_chars),
                        );
                        object.insert("cache_plan".into(), cache_plan.payload());
                        object.insert(
                            "system_tokens_estimate".into(),
                            serde_json::json!(system_tokens),
                        );
                        object.insert(
                            "tool_tokens_estimate".into(),
                            serde_json::json!(tool_tokens),
                        );
                        object.insert(
                            "preamble_tokens_estimate".into(),
                            serde_json::json!(system_tokens.saturating_add(tool_tokens)),
                        );
                    }
                    for (key, value) in prompt_epoch.payload_fields() {
                        if let Some(object) = promoted_prefix.as_object_mut() {
                            object.insert(key, value);
                        }
                    }
                    if let Err(error) = emit(
                        engine,
                        &session.id,
                        spec,
                        "context.prompt_prefix",
                        promoted_prefix,
                    )
                    .await
                    {
                        tracing::warn!(%error, "could not persist promoted prompt prefix");
                    }
                }
            }
        }
        const MIN_OUTPUT_TOKENS: u64 = 64;
        // Auto request-fit runs before compaction so a session whose effective
        // allowance was momentarily exhausted can extend/pause first and then
        // compact against the real budget. Otherwise compaction returns early
        // on `budget.exhausted()` and the provider call proceeds oversized.
        {
            let pre_request = ChatRequest {
                model: model_name.clone(),
                messages: conversation.clone(),
                system: Some(system.clone()),
                system_stable_prefix: Some(stable_prefix.clone()),
                system_sections: sections.provider_sections(),
                tail_sections: sections.tail_sections(),
                cache: Some(cache_config),
                max_tokens: Some(effective_output_cap(config.max_tokens) as u32),
                temperature: Some(0.2),
                tools: tools.clone(),
            };
            let pre_input_estimate = estimate_request_tokens(&pre_request);
            if let Some(runtime) = auto_budget.as_mut()
                && !runtime
                    .ensure_request_fits(
                        engine,
                        config,
                        session,
                        spec,
                        control,
                        budget,
                        pre_input_estimate,
                        MIN_OUTPUT_TOKENS,
                    )
                    .await?
            {
                return Ok(LoopOutcome::Cancelled);
            }
        }
        {
            let compaction_before = crate::run_journal::journal_cursors(engine, &session.id)
                .await?
                .0;
            let compaction_changed = compact_context_if_needed_with_epoch(
                engine,
                config,
                session,
                spec,
                budget,
                control,
                conversation,
                &mut *conversation_ids,
                context_threshold,
                context_hard_limit,
                system_tokens.saturating_add(tool_tokens),
                calibration.factor,
                false,
                &prefix_hash,
                previous_epoch.as_ref().map(|epoch| epoch.hash.as_str()),
                Some(&prompt_epoch.hash),
                config.compact_prepare_ratio,
                &mut compaction_runtime,
                context_strategy(spec.role),
            )
            .await?;
            if compaction_changed {
                // The stable system/tool prefix is unchanged, but the cached
                // conversation prefix is not. The next call is attributed to
                // the reset rather than to a provider TTL guess.
                cache_tracker.mark_compaction();
                message_tracker.mark_compaction();
            }
            let compaction_after = crate::run_journal::journal_cursors(engine, &session.id)
                .await?
                .0;
            if compaction_after != compaction_before {
                journal
                    .record_compaction(
                        engine,
                        turn + 1,
                        compaction_before,
                        compaction_after,
                        conversation.len(),
                    )
                    .await?;
            }
            if control.is_cancelled() {
                return Ok(LoopOutcome::Cancelled);
            }
            // Auto sessions are extended or paused by the request-fit path
            // below, including child roles that do not own turn accounting.
            if auto_budget.is_none() && budget.exhausted() {
                return Ok(LoopOutcome::BudgetExceeded(BudgetStop::session(budget)));
            }
            let context_window = context_window_for(config, spec.role);
            if context_window > 0 {
                let estimated_context = calibrate_context_tokens(
                    estimate_messages_tokens(conversation)
                        .saturating_add(system_tokens)
                        .saturating_add(tool_tokens),
                    calibration.factor,
                );
                emit(
                    engine,
                    &session.id,
                    spec,
                    "context.usage",
                    serde_json::json!({
                        "estimated_tokens": estimated_context,
                        "context_window": context_window,
                        "threshold_tokens": context_threshold,
                        "hard_limit_tokens": context_hard_limit,
                        "threshold_source": compaction_policy.source(),
                        "threshold_ratio_basis_points": compaction_policy.ratio_basis_points,
                        "output_reserve_tokens": compaction_policy.output_reserve,
                        "messages": conversation.len(),
                        "calibration": calibration.factor,
                    }),
                )
                .await?;
            }
        }
        if let Err(error) = engine
            .touch_task_progress(&session.id, spec.task_id.as_deref(), turn + 1, None)
            .await
        {
            tracing::warn!(%error, "failed to record task turn progress");
        }
        let delivered = engine
            .deliver_pending_steering(&session.id, &spec.id, spec.task_id.as_deref(), top_level)
            .await?;
        for steering in delivered {
            conversation.push(ChatMessage::user(steering.content));
            match steering.message {
                Some(message) => conversation_ids.push(Some(message.id)),
                None => conversation_ids.push(None),
            }
        }
        // Reserve the last few turns for a durable commit instead of letting a
        // Worker discover the max-turn cliff after every file is already written.
        // The message is persisted so a later resume sees the same instruction.
        let finalize_reserve = explicit_max_turns
            .map(|limit| (limit / 5).clamp(3, 6))
            .unwrap_or(0);
        let can_commit = matches!(
            spec.role,
            AgentRole::Leader | AgentRole::Worker | AgentRole::Labour
        );
        if let Some(limit) = explicit_max_turns
            && can_commit
            && !finalize_nudged
            && limit > finalize_reserve + 2
            && turn + finalize_reserve >= limit
        {
            let notice = "RUNTIME FINALIZE WINDOW: you are near the turn limit. Stop new exploration. Preserve completed work now: run only the bounded check, commit the files you have already written inside the task write scope, and return a concise final status. Do not start a new design or another browser-testing loop.";
            emit(
                engine,
                &session.id,
                spec,
                "agent.finalize_nudge",
                serde_json::json!({
                    "turn": turn + 1,
                    "max_turns": limit,
                    "reserve": finalize_reserve,
                }),
            )
            .await?;
            let stored_id = if top_level {
                Some(
                    engine
                        .append_message(&session.id, "system", notice, serde_json::json!([]), None)
                        .await?
                        .id,
                )
            } else {
                None
            };
            conversation_ids.push(stored_id);
            conversation.push(ChatMessage::system(notice));
            finalize_nudged = true;
        }
        // Custos notices are sealed, one-way system messages. Drain at most two
        // matching files at this turn boundary; the file is moved to delivered
        // before the provider call so a retry does not duplicate it.
        let notice_data_dir = engine.store().data_dir().to_path_buf();
        let is_leader = matches!(spec.role, AgentRole::Leader);
        if let Ok(notices) = crate::custos_notice::drain_for_agent(
            &notice_data_dir,
            &session.id,
            Some(spec.id.as_str()),
            is_leader,
            2,
        ) {
            for notice in notices {
                let text = notice.system_message();
                let stored_id = if top_level {
                    Some(
                        engine
                            .append_message(
                                &session.id,
                                "system",
                                &text,
                                serde_json::json!([]),
                                None,
                            )
                            .await?
                            .id,
                    )
                } else {
                    None
                };
                conversation_ids.push(stored_id);
                conversation.push(ChatMessage::system(text));
                emit(
                    engine,
                    &session.id,
                    spec,
                    "custos.notice",
                    serde_json::json!({
                        "notice_id": notice.notice_id,
                        "severity": notice.severity,
                        "subject": notice.subject,
                        "state": notice.observed.state,
                        "score": notice.observed.score,
                    }),
                )
                .await?;
            }
        }
        if focus_nudge_turns > 0
            && turn > 0
            && turn.is_multiple_of(focus_nudge_turns)
            && turn + 1 < max_turns
            && matches!(
                spec.role,
                AgentRole::Leader | AgentRole::Manager | AgentRole::Worker | AgentRole::Labour
            )
        {
            let readiness = engine.session_readiness(&session.id).await.ok();
            let notice = focus_nudge_text(session, spec, run_contract.as_ref(), readiness.as_ref());
            let stored_id = if top_level {
                Some(
                    engine
                        .append_message(&session.id, "system", &notice, serde_json::json!([]), None)
                        .await?
                        .id,
                )
            } else {
                None
            };
            conversation_ids.push(stored_id);
            conversation.push(ChatMessage::system(notice));
            emit(
                engine,
                &session.id,
                spec,
                "agent.focus_nudge",
                serde_json::json!({
                    "turn": turn + 1,
                    "cadence": focus_nudge_turns,
                    "task_id": spec.task_id,
                    "evidence_level": readiness.as_ref().map(|value| value.level.clone()),
                    "latest_test_passed": readiness
                        .as_ref()
                        .and_then(|value| value.latest_test_passed),
                    "evidence_blockers": readiness.as_ref().map(|value| value.blockers.len()),
                }),
            )
            .await?;
        }
        let configured_output = effective_output_cap(config.max_tokens);
        let mut request = ChatRequest {
            model: model_name.clone(),
            messages: conversation.clone(),
            system: Some(system.clone()),
            system_stable_prefix: Some(stable_prefix.clone()),
            system_sections: sections.provider_sections(),
            tail_sections: sections.tail_sections(),
            cache: Some(cache_config),
            // Keep the provider request, context reserve, and budget
            // reservation on the same effective default. Providers otherwise
            // apply their own uncapped default when this is None.
            max_tokens: Some(configured_output.min(u32::MAX as u64) as u32),
            temperature: Some(0.2),
            // Keep the full role bundle stable across the run. `active_skill`
            // is enforced when a tool is dispatched, not by changing schemas.
            tools: tools.clone(),
        };
        // A safe turn boundary: messages, budget, worktree HEAD, and plan
        // revision are all durable before the provider request intent.
        journal
            .checkpoint(engine, turn + 1, budget.run_snapshot())
            .await?;
        let input_estimate = estimate_request_tokens(&request);
        // The first request of an Auto session may be larger than its initial
        // budget even when the forecast has no samples yet. Extend/pause before
        // the token reservation so a fresh Auto session never fails at the
        // first provider call just because the initial allowance was small.
        if let Some(runtime) = auto_budget.as_mut()
            && !runtime
                .ensure_request_fits(
                    engine,
                    config,
                    session,
                    spec,
                    control,
                    budget,
                    input_estimate,
                    MIN_OUTPUT_TOKENS,
                )
                .await?
        {
            return Ok(LoopOutcome::Cancelled);
        }
        // R2b: after the Auto request-fit check, every role that starts new
        // work re-checks the deterministic resource governor. A block pauses
        // the shared run before any provider/tool intent and preserves the
        // worktree/commit. Verifier and internal repair runs keep going so
        // already-produced work can still become mergeable.
        if resource_turn_pause_applies(spec.role, spec.auto_approve)
            && !pause_for_resource_block(
                engine,
                session,
                spec,
                control,
                budget,
                auto_budget
                    .as_ref()
                    .is_some_and(AutoBudgetRuntime::is_active),
            )
            .await?
        {
            return Ok(LoopOutcome::Cancelled);
        }
        let prices = role_prices(config, spec.role);
        let scope_spent = if plan_budget.active() && !budget.is_unlimited() {
            Some(
                engine
                    .usage_spent(
                        &session.id,
                        spec.task_id.as_deref(),
                        spec.department.as_deref(),
                    )
                    .await?,
            )
        } else {
            None
        };
        let task_spent = scope_spent
            .map(|(tokens, cost, _, _)| (tokens, cost))
            .unwrap_or((0, 0.0));
        let department_spent = scope_spent
            .map(|(_, _, tokens, cost)| (tokens, cost))
            .unwrap_or((0, 0.0));
        let project_spent = if plan_budget.project_active() && !budget.is_unlimited() {
            engine.project_usage(&project.id).await?
        } else {
            (0, 0.0)
        };
        if !budget.is_unlimited()
            && !warned_project
            && let Some(warning) = plan_budget.project_warning(project_spent)
        {
            emit(
                engine,
                &session.id,
                spec,
                "agent.budget_warning",
                warning.payload(),
            )
            .await?;
            warned_project = true;
        }
        let mut desired_output = if !budget.is_unlimited() && budget.token_limit().is_some() {
            let mut remaining = budget.available_tokens().unwrap_or(0);
            // Exact fit is sufficient. Auto request-fit may extend the budget
            // to exactly input + the minimum output reserve; treating equality
            // as exhaustion would fail a request that still fits.
            if remaining < input_estimate.saturating_add(MIN_OUTPUT_TOKENS)
                && let Some(runtime) = auto_budget.as_mut()
            {
                // Parallel Workers can reserve headroom between the earlier
                // request-fit check and this reservation. Re-run the same
                // extension path instead of failing a child run on a transient
                // shortage; a real hard-cap shortage pauses here.
                if !runtime
                    .ensure_request_fits(
                        engine,
                        config,
                        session,
                        spec,
                        control,
                        budget,
                        input_estimate,
                        MIN_OUTPUT_TOKENS,
                    )
                    .await?
                {
                    return Ok(LoopOutcome::Cancelled);
                }
                remaining = budget.available_tokens().unwrap_or(0);
            }
            if remaining < input_estimate.saturating_add(MIN_OUTPUT_TOKENS) {
                return Ok(LoopOutcome::BudgetExceeded(BudgetStop::session_tokens(
                    budget,
                )));
            }
            configured_output.min(remaining - input_estimate)
        } else {
            configured_output
        };
        // Governor gate for this provider call. It carries `critical` and the
        // task id with the normal scope requests. A non-critical request is
        // clamped to the free headroom, or deferred with a typed reason, but
        // never above the session/project/department hard budget.
        let governor_budget = if budget.token_limit().is_some() {
            (budget.available_tokens(), budget.token_limit())
        } else if let Some(limit) = plan_budget.project_tokens {
            (Some(limit.saturating_sub(project_spent.0)), Some(limit))
        } else {
            (None, None)
        };
        let governor_gate = governor_context
            .as_ref()
            .and_then(|context| context.gate(governor_budget.0, governor_budget.1));
        if critical_path_gate_applies(spec.role)
            && !plan_budget.active()
            && !budget.is_unlimited()
            && let Some(gate) = governor_gate.as_ref()
        {
            match gate.available_output(input_estimate, MIN_OUTPUT_TOKENS) {
                Ok(Some(cap)) => desired_output = desired_output.min(cap),
                Ok(None) => {}
                Err(reason) => {
                    emit_governor_deferral(GovernorDeferralEvent {
                        engine,
                        session,
                        spec,
                        context: governor_context.as_ref(),
                        gate: Some(gate),
                        reason,
                        requested_tokens: input_estimate.saturating_add(desired_output),
                        remaining_tokens: gate.remaining_tokens,
                        limit_tokens: governor_budget.1,
                        spent_tokens: budget.spent(),
                        reserved_tokens: engine.budget_registry().reserved_for_session(&session.id),
                    })
                    .await?;
                    let stop = BudgetStop::governor(
                        reason,
                        spec.task_id.as_deref(),
                        budget,
                        gate.protected_tokens,
                    );
                    emit_scope_budget_stop(engine, &session.id, spec, &stop).await?;
                    return Ok(LoopOutcome::BudgetExceeded(stop));
                }
            }
        }
        let scope_lease = if plan_budget.active() && !budget.is_unlimited() {
            let requests = plan_budget.requests_with_prices(
                &session.id,
                task_spent,
                department_spent,
                project_spent,
                prices.input,
                prices.output,
                prices.cache_read,
                prices.cache_write,
            );
            // The stable prompt prefix is the only deterministic pre-call
            // cache forecast. On the first call it is written; subsequent
            // calls in the same epoch read it. If the provider/policy does
            // not expose caching, leave the mix unknown so the registry keeps
            // its conservative highest-price fallback.
            let cache_mix = if cache_plan.enabled {
                let stable_tokens = estimate_context_tokens(&stable_prefix);
                Some(if epoch_observed_calls == 0 {
                    (0, stable_tokens)
                } else {
                    (stable_tokens, 0)
                })
            } else {
                None
            };
            let mut requests = requests;
            if let Some((cache_read_tokens, cache_write_tokens)) = cache_mix {
                for request in &mut requests {
                    request.cache_read_tokens = Some(cache_read_tokens);
                    request.cache_write_tokens = Some(cache_write_tokens);
                }
            }
            match engine.budget_registry().grant_governed(
                &requests,
                governor_gate.as_ref(),
                input_estimate,
                desired_output,
                MIN_OUTPUT_TOKENS,
            ) {
                Ok(lease) => Some(lease),
                Err(rejection) => {
                    if matches!(
                        rejection.reason,
                        BudgetReason::Reserved | BudgetReason::Throttled
                    ) {
                        emit_governor_deferral(GovernorDeferralEvent {
                            engine,
                            session,
                            spec,
                            context: governor_context.as_ref(),
                            gate: governor_gate.as_ref(),
                            reason: rejection.reason,
                            requested_tokens: input_estimate.saturating_add(desired_output),
                            remaining_tokens: governor_budget.0,
                            limit_tokens: governor_budget.1,
                            spent_tokens: budget.spent(),
                            reserved_tokens: rejection.reserved_tokens,
                        })
                        .await?;
                    }
                    let stop =
                        BudgetStop::from_governor_rejection(rejection, spec.task_id.as_deref());
                    emit_scope_budget_stop(engine, &session.id, spec, &stop).await?;
                    return Ok(LoopOutcome::BudgetExceeded(stop));
                }
            }
        } else {
            None
        };
        let output_budget = scope_lease
            .as_ref()
            .map_or(desired_output, |lease| lease.granted_output_tokens());
        let mut token_reservation = None;
        if !budget.is_unlimited() && budget.token_limit().is_some() {
            let Some(reservation) =
                budget.reserve_tokens(input_estimate.saturating_add(output_budget))
            else {
                return Ok(LoopOutcome::BudgetExceeded(BudgetStop::session_tokens(
                    budget,
                )));
            };
            token_reservation = Some(reservation);
        }
        let mut cost_reservation = match budget.reserve_cost(input_estimate, output_budget, prices)
        {
            Ok(reservation) => reservation,
            Err(()) => {
                return Ok(LoopOutcome::BudgetExceeded(BudgetStop::session_cost(
                    budget,
                )));
            }
        };
        request.max_tokens = Some(output_budget.min(configured_output).min(u32::MAX as u64) as u32);
        let _scope_lease = scope_lease;
        // Canonical continuity is computed from the exact request that will be
        // sent, before the provider call. A structural break is recorded now;
        // a provider-side miss is only knowable after usage arrives. Neither
        // path ever rewrites history.
        let provider_capabilities = config.provider.cache_capabilities();
        let observation = crate::conversation::CanonicalCallObservation::new(
            &request,
            provider_capabilities,
            &prompt_hashes.tools_hash,
            &mut message_tracker,
        );
        if let Some(reason) = observation.report.reason {
            let payload = crate::conversation::cache_break_payload(
                &observation,
                reason,
                &config.provider_name,
                &request.model,
            );
            if let Err(error) = emit(
                engine,
                &session.id,
                spec,
                crate::conversation::CACHE_BREAK_EVENT,
                payload,
            )
            .await
            {
                tracing::warn!(%error, "could not persist cache break telemetry");
            }
        }
        let model_step = journal.model_intent(engine, turn + 1, &request).await?;
        let stream_turn = consume_stream(
            engine,
            &session.id,
            spec,
            control,
            config.provider.as_ref(),
            &request,
            Duration::from_secs(config.provider_idle_timeout_secs),
        )
        .await?;
        if top_level && stream_turn.usage.input > 0 {
            let estimated_request = estimate_messages_tokens(&request.messages)
                .saturating_add(system_tokens)
                .saturating_add(tool_tokens);
            let ratio = stream_turn.usage.input as f64 / estimated_request.max(1) as f64;
            calibration.observe(estimated_request, stream_turn.usage.input);
            // Measurement is diagnostic; a failed append must not discard the
            // provider call's accounting or the turn output.
            if let Err(error) = emit(
                engine,
                &session.id,
                spec,
                "context.measured",
                serde_json::json!({
                    "estimated_tokens": estimated_request,
                    "actual_input_tokens": stream_turn.usage.input,
                    "actual_output_tokens": stream_turn.usage.output,
                    "cache_read_tokens": stream_turn.usage.cache_read,
                    "cache_write_tokens": stream_turn.usage.cache_write,
                    "cache_hit_ratio": vp_protocol::types::cache_hit_ratio(
                        stream_turn.usage.input,
                        stream_turn.usage.cache_read,
                        stream_turn.usage.cache_write,
                    ),
                    "ratio": ratio,
                    "calibration": calibration.factor,
                    "samples": calibration.samples,
                    "model": request.model.clone(),
                    "messages": request.messages.len(),
                    "prompt_prefix_hash": prefix_hash,
                }),
            )
            .await
            {
                tracing::warn!(%error, "could not persist context measurement");
            }
        }
        let has_output = !stream_turn.text.is_empty() || !stream_turn.tool_calls.is_empty();
        let reported = stream_turn.usage;
        let input_tokens = if reported.input > 0 {
            reported.input
        } else if has_output || reported.output > 0 {
            estimate_request_tokens(&request)
        } else {
            0
        };
        let output_tokens = if reported.output > 0 {
            reported.output
        } else if has_output {
            estimate_output_tokens(&stream_turn.text, &stream_turn.tool_calls)
        } else {
            0
        };
        let estimated = reported.input == 0 || reported.output == 0;
        let (cache_read_tokens, cache_write_tokens) = if reported.input > 0 {
            (reported.cache_read, reported.cache_write)
        } else {
            (0, 0)
        };
        let record_usage = !reported.is_empty() || has_output;
        let mut budget_exceeded = false;
        if record_usage {
            let cost = usage_cost(
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens,
                prices,
            );
            engine
                .record_agent_usage_with_cache(
                    &session.id,
                    &spec.id,
                    &spec.name,
                    spec.role.as_str(),
                    spec.task_id.clone(),
                    spec.department.clone(),
                    &request.model,
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                    estimated,
                    cost,
                )
                .await?;
            // Operational cache telemetry after settlement. No prompt text or
            // provider secrets; failures must not discard the accounting.
            let fingerprint =
                prompt_hashes.fingerprint_with_epoch_and_model(&prompt_epoch.hash, &model_name);
            let first_session_call = epoch_observed_calls == 0;
            cache_tracker.set_epoch_context(first_session_call, epoch_reuse.prior_sessions);
            let cache_telemetry =
                cache_tracker.observe_call(crate::prompt_cache::CacheCallObservation {
                    fingerprint: &fingerprint,
                    messages: &request.messages,
                    input_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                    cache_expected: cache_plan.enabled,
                    cache_epoch: Some(&prompt_epoch.hash),
                    cache_epoch_source: Some("l4"),
                });
            let miss_reason = cache_telemetry.miss_reason;
            let savings =
                crate::prompt_cache::round_usd(crate::prompt_cache::estimated_cache_savings_usd(
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                    prices.input,
                    prices.output,
                    prices.cache_read,
                    prices.cache_write,
                ));
            if input_tokens > 0 {
                let provider_cache_miss = matches!(
                    miss_reason,
                    Some(crate::prompt_cache::CacheMissReason::ProviderCacheMiss)
                );
                let mut payload = serde_json::json!({
                    "input_tokens": input_tokens,
                    "cache_read_tokens": cache_read_tokens,
                    "cache_write_tokens": cache_write_tokens,
                    "output_tokens": output_tokens,
                    "cache_hit_ratio": vp_protocol::types::cache_hit_ratio(
                        input_tokens,
                        cache_read_tokens,
                        cache_write_tokens,
                    ),
                    "cache_read_ratio": if input_tokens == 0 {
                        0.0
                    } else {
                        (cache_read_tokens as f64 / input_tokens as f64).clamp(0.0, 1.0)
                    },
                    "cache_write_ratio": if input_tokens == 0 {
                        0.0
                    } else {
                        (cache_write_tokens as f64 / input_tokens as f64).clamp(0.0, 1.0)
                    },
                    "cache_breakpoints": cache_plan.breakpoints,
                    "cache_ttl": cache_plan.ttl.as_str(),
                    "cache_ttl_explicit": cache_plan.ttl_explicit,
                    "cache_automatic": cache_plan.automatic,
                    "first_token_ms": stream_turn.first_token_ms,
                    "core_hash": prompt_hashes.core_hash,
                    "project_hash": prompt_hashes.project_hash,
                    "tools_hash": prompt_hashes.tools_hash,
                    "tool_bundle": frozen_bundle.selection.kind.as_str(),
                    "tool_bundle_hash": active_bundle_hash,
                    "bundle_revision": tool_bundle_revision,
                    "tool_bundle_tool_count": tools.len(),
                    "tool_bundle_mcp_count": frozen_bundle.mcp_count(),
                    "volatile_hash": prompt_hashes.volatile_hash,
                    "prompt_prefix_hash": prefix_hash,
                    "cache_generation": prefix_hash,
                    "cache_epoch_source": "l4",
                    "cross_session_first_call": first_session_call,
                    "estimated_savings_usd": savings,
                    "miss_reason": miss_reason.map(|reason| reason.as_str()),
                    "estimated": estimated,
                    "warm": false,
                    "model": request.model,
                });
                let canonical_fields = crate::conversation::canonical_payload(&observation);
                if let (Some(target), Some(fields)) =
                    (payload.as_object_mut(), canonical_fields.as_object())
                {
                    for (key, value) in fields {
                        target.insert(key.clone(), value.clone());
                    }
                }
                if let Some(object) = payload.as_object_mut() {
                    object.insert(
                        "cache_miss_tokens".into(),
                        serde_json::json!(cache_telemetry.cache_miss_tokens),
                    );
                    object.insert(
                        "cache_hit_ratio_v2".into(),
                        serde_json::json!(cache_telemetry.cache_hit_ratio),
                    );
                    object.insert(
                        "theoretical_max_hit_ratio".into(),
                        serde_json::json!(cache_telemetry.theoretical_max_hit_ratio),
                    );
                    // `message_prefix_hash` / `previous_message_prefix_hash` /
                    // `append_only` are the canonical chain fields inserted
                    // above. Keep the legacy raw-list tracker values under a
                    // separate namespace so resume continuity is not broken.
                    object.insert(
                        "raw_message_prefix_hash".into(),
                        serde_json::json!(cache_telemetry.message_prefix_hash),
                    );
                    object.insert(
                        "raw_previous_message_prefix_hash".into(),
                        serde_json::json!(cache_telemetry.previous_message_prefix_hash),
                    );
                    object.insert(
                        "raw_message_prefix_count".into(),
                        serde_json::json!(cache_telemetry.message_prefix_count),
                    );
                    object.insert(
                        "raw_previous_message_prefix_count".into(),
                        serde_json::json!(cache_telemetry.previous_message_prefix_count),
                    );
                    object.insert(
                        "raw_append_only".into(),
                        serde_json::json!(cache_telemetry.append_only),
                    );
                    object.insert(
                        "message_prefix_count".into(),
                        serde_json::json!(cache_telemetry.message_prefix_count),
                    );
                    object.insert(
                        "previous_message_prefix_count".into(),
                        serde_json::json!(cache_telemetry.previous_message_prefix_count),
                    );
                    object.insert(
                        "previous_input_tokens".into(),
                        serde_json::json!(cache_telemetry.previous_input_tokens),
                    );
                }
                if let Some(object) = payload.as_object_mut() {
                    for (key, value) in prompt_epoch.payload_fields() {
                        object.insert(key, value);
                    }
                }
                agent_fields(&mut payload, spec);
                if provider_cache_miss && let Some(object) = payload.as_object_mut() {
                    object.insert(
                        "cache_break_reason".into(),
                        serde_json::json!("provider_cache_miss"),
                    );
                }
                let call = crate::PromptPrefixCall {
                    project_id: project.id.clone(),
                    cache_epoch: prompt_epoch.hash.clone(),
                    session_id: session.id.clone(),
                    model: model_name.clone(),
                    tool_bundle: frozen_bundle.selection.kind.as_str().to_string(),
                    tool_bundle_hash: frozen_bundle.bundle_hash.clone(),
                    core_hash: prompt_epoch.identity.core_hash.clone(),
                    project_hash: prompt_epoch.identity.project_hash.clone(),
                    core_sections: prompt_epoch.identity.core_sections.clone(),
                    project_sections: prompt_epoch.identity.project_sections.clone(),
                    input_tokens,
                    cache_read_tokens,
                };
                if let Err(error) = engine
                    .append_cache_call_event(&session.id, "context.cache", payload, &call)
                    .await
                {
                    tracing::warn!(%error, "could not persist context cache telemetry");
                } else {
                    epoch_observed_calls = epoch_observed_calls.saturating_add(1);
                }
                if provider_cache_miss {
                    let miss_payload = crate::conversation::provider_miss_payload(
                        &observation,
                        &config.provider_name,
                        &request.model,
                        input_tokens,
                        cache_read_tokens,
                    );
                    if let Err(error) = emit(
                        engine,
                        &session.id,
                        spec,
                        crate::conversation::CACHE_BREAK_EVENT,
                        miss_payload,
                    )
                    .await
                    {
                        tracing::warn!(%error, "could not persist provider cache miss telemetry");
                    }
                }
            }
            let actual_usage = input_tokens.saturating_add(output_tokens);
            let cost_exceeded = if let Some(reservation) = cost_reservation.take() {
                reservation.settle(cost)
            } else {
                budget.add_cost(cost)
            };
            budget_exceeded = token_reservation
                .take()
                .is_some_and(|reservation| reservation.settle(actual_usage))
                || cost_exceeded;
        }
        if let Some(preempted) = stream_turn.preempted {
            let output_bytes = stream_turn.text.len() as u64;
            control
                .preempt
                .annotate_usage(input_tokens, output_tokens, output_bytes, estimated);
            let snapshot = control.preempt.snapshot().unwrap_or(preempted);
            Box::pin(emit_provider_preempted(
                engine,
                session,
                project,
                spec,
                &snapshot,
                &stream_turn.text,
                &stream_turn.tool_calls,
            ))
            .await?;
            journal
                .model_failed(
                    engine,
                    &model_step,
                    &format!(
                        "provider stream preempted during {} ({})",
                        snapshot.phase.as_str(),
                        snapshot.reason.as_str()
                    ),
                )
                .await?;
            return Ok(LoopOutcome::Cancelled);
        }
        if stream_turn.cancelled {
            if !stream_turn.text.is_empty()
                && let Err(error) = emit(
                    engine,
                    &session.id,
                    spec,
                    "agent.message",
                    serde_json::json!({
                        "text": stream_turn.text,
                        "tool_calls": stream_turn.tool_calls,
                        "partial": true,
                        "cancelled": true,
                    }),
                )
                .await
            {
                tracing::warn!(%error, "could not persist partial cancelled assistant output");
            }
            journal
                .model_failed(
                    engine,
                    &model_step,
                    "the run was cancelled during the provider stream",
                )
                .await?;
            return Ok(LoopOutcome::Cancelled);
        }
        if let Some(error) = stream_turn.error {
            // Keep partial streamed output visible instead of letting the
            // failure clear the live transcript.
            if !stream_turn.text.is_empty() {
                emit(
                    engine,
                    &session.id,
                    spec,
                    "agent.message",
                    serde_json::json!({
                        "text": stream_turn.text,
                        "tool_calls": stream_turn.tool_calls,
                        "partial": true,
                    }),
                )
                .await?;
            }
            if stream_turn.truncated && truncation_recoveries < 2 {
                truncation_recoveries += 1;
                let notice = format!(
                    "[runtime output-limit recovery {}] The provider stopped because the \
                     response reached its output-token limit. Do not repeat completed work. \
                     Split the next write into smaller write_file calls (or append mode) and \
                     keep each tool call under roughly 8k output tokens. Last error: {error:#}",
                    truncation_recoveries
                );
                emit(
                    engine,
                    &session.id,
                    spec,
                    "agent.output_truncated",
                    serde_json::json!({
                        "recovery": truncation_recoveries,
                        "error": format!("{error:#}").chars().take(1_000).collect::<String>(),
                    }),
                )
                .await?;
                journal
                    .model_failed(engine, &model_step, &format!("{error:#}"))
                    .await?;
                let stored_id = if top_level {
                    Some(
                        engine
                            .append_message(
                                &session.id,
                                "system",
                                &notice,
                                serde_json::json!([]),
                                None,
                            )
                            .await?
                            .id,
                    )
                } else {
                    None
                };
                conversation_ids.push(stored_id);
                conversation.push(ChatMessage::system(notice));
                continue;
            }
            journal
                .model_failed(engine, &model_step, &format!("{error:#}"))
                .await?;
            return Err(error);
        }
        if budget_exceeded {
            journal
                .model_failed(
                    engine,
                    &model_step,
                    "the provider response arrived but the session budget was exhausted before it could be persisted",
                )
                .await?;
            return Ok(LoopOutcome::BudgetExceeded(BudgetStop::session(budget)));
        }
        if !budget.is_unlimited() && plan_budget.active() {
            let (task_tokens, task_cost, department_tokens, department_cost) = engine
                .usage_spent(
                    &session.id,
                    spec.task_id.as_deref(),
                    spec.department.as_deref(),
                )
                .await?;
            let project_usage = if plan_budget.project_active() {
                engine.project_usage(&project.id).await?
            } else {
                (0, 0.0)
            };
            if let Some(stop) = plan_budget.after(
                (task_tokens, task_cost),
                (department_tokens, department_cost),
                project_usage,
            ) {
                emit_scope_budget_stop(engine, &session.id, spec, &stop).await?;
                return Ok(LoopOutcome::BudgetExceeded(stop));
            }
        }
        let text = stream_turn.text;
        // Normalize/synthesize tool-call ids once at receipt so the persisted
        // assistant message, provider request history, events, journal, tool
        // results, and resume all use the exact same ids.
        let tool_calls: Vec<ToolCall> = stream_turn
            .tool_calls
            .into_iter()
            .enumerate()
            .map(|(index, mut call)| {
                if call.id.is_empty() {
                    call.id = format!("call_{}_{}", turn, index);
                }
                call
            })
            .collect();

        if text.is_empty() && tool_calls.is_empty() {
            // An assistant turn with no text and no tool calls is not a valid
            // completion. Failing closed here prevents a provider glitch from
            // being persisted as a successful empty Final answer.
            let error = anyhow::Error::new(EmptyProviderTurnError);
            journal
                .model_failed(engine, &model_step, &format!("{error:#}"))
                .await?;
            return Err(error);
        }

        let assistant_tool_calls = if tool_calls.is_empty() {
            None
        } else {
            Some(tool_calls.clone())
        };
        let stored_id = if top_level {
            let stored = engine
                .append_message(
                    &session.id,
                    "assistant",
                    &text,
                    serde_json::to_value(assistant_tool_calls.as_deref().unwrap_or(&[]))?,
                    None,
                )
                .await?;
            Some(stored.id)
        } else {
            None
        };
        conversation_ids.push(stored_id.clone());
        let citation_records = citations.list();
        emit(
            engine,
            &session.id,
            spec,
            "agent.message",
            serde_json::json!({
                "text": text,
                "tool_calls": tool_calls,
                "message_id": stored_id,
                "citations": citation_records,
            }),
        )
        .await?;
        conversation.push(ChatMessage {
            role: "assistant".to_string(),
            content: text.clone(),
            tool_calls: assistant_tool_calls,
            tool_call_id: None,
        });
        journal
            .model_completed(
                engine,
                &model_step,
                stored_id.as_deref(),
                &text,
                &tool_calls,
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens,
                estimated,
            )
            .await?;

        if !wait_for_task_resume(engine, &session.id, spec, control).await? {
            return Ok(LoopOutcome::Cancelled);
        }
        if tool_calls.is_empty() {
            emit(
                engine,
                &session.id,
                spec,
                "agent.turn_finished",
                serde_json::json!({"turn": turn + 1}),
            )
            .await?;
            if owns_turns && let Some(runtime) = auto_budget.as_mut() {
                let current_turn = runtime.current_turn();
                if !runtime
                    .finish_turn(engine, session, spec, control, budget, current_turn, false)
                    .await?
                {
                    return Ok(LoopOutcome::Cancelled);
                }
            }
            if owns_turns {
                match delivery_gate_status(engine, session, spec).await {
                    Ok(gate) if gate.has_plan => {
                        emit(
                            engine,
                            &session.id,
                            spec,
                            vp_protocol::types::SESSION_DELIVERY_GATE_EVENT,
                            serde_json::json!({
                                "schema": "verlinpark.delivery_gate/v1",
                                "passed": gate.passed,
                                "attempt": if delivery_nudge_sent { 2 } else { 1 },
                                "finalized": gate.passed || delivery_nudge_sent,
                                "plan_revision": gate.plan_revision,
                                "remaining_tasks": gate.remaining_tasks,
                                "readiness_level": gate.readiness_level,
                                "merge": gate.merge,
                                "reasons": &gate.reasons,
                            }),
                        )
                        .await?;
                        if !gate.passed && gate.can_retry && !delivery_nudge_sent {
                            delivery_nudge_sent = true;
                            let notice = format!(
                                "DELIVERY GATE: this session has a stored TeamPlan that is not \
                                 fully delivered. {}. Do not claim completion or present the work \
                                 as delivered. Continue the plan (retry, verify, merge) or report \
                                 blocked/partial with the exact remaining tasks and evidence. \
                                 This is a runtime check.",
                                gate.reasons.join("; ")
                            );
                            let stored = engine
                                .append_message(
                                    &session.id,
                                    "system",
                                    &notice,
                                    serde_json::json!([]),
                                    None,
                                )
                                .await?;
                            conversation_ids.push(Some(stored.id));
                            conversation.push(ChatMessage::system(notice));
                            continue;
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            session_id = %session.id,
                            "delivery gate check failed; allowing the final response"
                        );
                    }
                }
            }
            return Ok(LoopOutcome::Final(text));
        }

        let gui_policy = engine
            .gui_policy_for_session(&session.id)
            .await
            .unwrap_or_default();
        let mut parallel_candidates: Option<Vec<ParallelCandidate>> = None;
        if tool_calls.len() > 1 {
            let mut candidates = Vec::with_capacity(tool_calls.len());
            let mut eligible = true;
            for (index, call) in tool_calls.iter().enumerate() {
                let call_id = if call.id.is_empty() {
                    format!("call_{}_{}", turn, index)
                } else {
                    call.id.clone()
                };
                let mut input = match parse_tool_arguments(&call.arguments) {
                    Ok(input) => input,
                    Err(_) => {
                        eligible = false;
                        break;
                    }
                };
                crate::tooling::schema::normalize_argument_aliases(&call.name, &mut input);
                if let Some(schema) = tools.iter().find(|tool| tool.name == call.name)
                    && crate::tooling::schema::validate_arguments(&schema.parameters, &input, 0)
                        .is_err()
                {
                    eligible = false;
                    break;
                }
                if !spec.role.allows_tool(spec.profile, &call.name)
                    || active_skill
                        .as_ref()
                        .is_some_and(|skill| !skill_allows_tool(skill, &call.name))
                {
                    eligible = false;
                    break;
                }
                // Keep the parallel fast path inside the same role, consent,
                // and execution restrictions as the sequential dispatcher.
                // Anything needing argument-sensitive authorization must fall
                // back to the shared serial path.
                if spec.role == AgentRole::Verifier
                    && matches!(call.name.as_str(), "process" | "local_http" | "remote_exec")
                {
                    eligible = false;
                    break;
                }
                if matches!(call.name.as_str(), "run_script" | "computer") {
                    eligible = false;
                    break;
                }
                let tool = config.tools.get(&call.name);
                if tool.is_none() && call.name != "read_tool_output" {
                    eligible = false;
                    break;
                }
                let assessment = crate::permissions::assess_tool_call_with_gui(
                    &call.name,
                    &input,
                    &spec.worktree,
                    &gui_policy,
                );
                if assessment.risk != RiskLevel::ReadOnly {
                    let store = engine.store().clone();
                    let project_id = session.project_id.clone();
                    let containment = tokio::task::spawn_blocking(move || {
                        let daemon = store.active_custos_daemon_containment()?;
                        let project = store
                            .active_custos_project_containment(&project_id)?
                            .filter(|row| {
                                row.mode == vp_protocol::custos::PROJECT_CONTAINMENT_MODE_SAFE_MODE
                            });
                        anyhow::Ok(daemon.is_some() || project.is_some())
                    })
                    .await;
                    if !matches!(containment, Ok(Ok(false))) {
                        eligible = false;
                        break;
                    }
                }
                let parallel_ok = if call.name == "shell" {
                    input.get("parallel").and_then(Value::as_bool) == Some(true)
                        && assessment.risk <= RiskLevel::WorkspaceWrite
                        && input.get("background").and_then(Value::as_bool) != Some(true)
                        && input
                            .get("command")
                            .and_then(Value::as_str)
                            .is_some_and(parallel_shell_is_read_only)
                } else {
                    is_parallel_safe_tool(&call.name)
                };
                if !parallel_ok {
                    eligible = false;
                    break;
                }
                if let Some(contract) = &run_contract {
                    let contract_spec = crate::contract::ContractCallSpec {
                        tool: &call.name,
                        contract_tool: None,
                        input: &input,
                        risk: assessment.risk,
                        worktree: &spec.worktree,
                        usage: run_contract_usage,
                        mcp_trust: None,
                        patch_text: None,
                    };
                    if !crate::contract::authorize(&contract_spec, contract, &run_contract_policy)
                        .is_allow()
                    {
                        eligible = false;
                        break;
                    }
                    // Any call that would consume a contract mutation budget
                    // stays on the sequential dispatcher so write/commit caps
                    // are charged and rechecked in provider order. Read-only
                    // shell candidates have a zero delta and remain eligible.
                    if !crate::contract::mutation_delta(&contract_spec).is_zero() {
                        eligible = false;
                        break;
                    }
                }
                let preview = match preview_tool_permission(
                    engine,
                    session,
                    &assessment,
                    &call.name,
                    &input,
                    config.approval_mode,
                    spec.auto_approve,
                ) {
                    Ok(preview) => preview,
                    Err(error) => {
                        tracing::warn!(%error, tool = %call.name, "approval preview failed");
                        eligible = false;
                        break;
                    }
                };
                if !matches!(preview.decision, ApprovalDecision::Allow { .. }) {
                    eligible = false;
                    break;
                }
                candidates.push(ParallelCandidate {
                    index,
                    call_id,
                    name: call.name.clone(),
                    input,
                    tool,
                    risk: assessment.risk,
                });
            }
            if eligible && candidates.len() == tool_calls.len() {
                parallel_candidates = Some(candidates);
            }
        }
        if let Some(candidates) = parallel_candidates {
            let mut cancel_rx = control.subscribe();
            if *cancel_rx.borrow() || control.is_cancelled() || control.is_preempted() {
                return Ok(LoopOutcome::Cancelled);
            }
            // The journal duplicate-write gate is read-only. If any call in the
            // batch would replay a journaled write, fall back to the sequential
            // dispatcher before recording any contract/effect state so the
            // replay path is identical to a lone call.
            let mut duplicate_fallback = false;
            for candidate in &candidates {
                if journal
                    .check_duplicate_write(engine, &candidate.name, &candidate.input)
                    .await?
                    .is_some()
                {
                    duplicate_fallback = true;
                    break;
                }
            }
            if !duplicate_fallback {
                if *cancel_rx.borrow() || control.is_cancelled() || control.is_preempted() {
                    return Ok(LoopOutcome::Cancelled);
                }
                if !wait_for_task_resume(engine, &session.id, spec, control).await? {
                    return Ok(LoopOutcome::Cancelled);
                }
                if *cancel_rx.borrow() || control.is_cancelled() || control.is_preempted() {
                    return Ok(LoopOutcome::Cancelled);
                }
                // Second pass: evaluate the real persisted approval broker and
                // the real contract decision exactly once for every call. A
                // non-Allow result fails closed before any tool/journal/effect
                // mutation.
                for candidate in &candidates {
                    let assessment = crate::permissions::assess_tool_call_with_gui(
                        &candidate.name,
                        &candidate.input,
                        &spec.worktree,
                        &gui_policy,
                    );
                    let engine_for_eval = engine.clone();
                    let session_id = session.id.clone();
                    let project_id = session.project_id.clone();
                    let candidate_name = candidate.name.clone();
                    let candidate_input = candidate.input.clone();
                    let mode = config.approval_mode;
                    let auto_approve = spec.auto_approve;
                    let assessment_for_eval = assessment.clone();
                    let evaluation = tokio::task::spawn_blocking(move || {
                        engine_for_eval.evaluate_tool_permission(
                            &session_id,
                            &project_id,
                            &assessment_for_eval,
                            &candidate_name,
                            &candidate_input,
                            mode,
                            auto_approve,
                        )
                    })
                    .await
                    .context("parallel approval evaluation task failed")??;
                    if !matches!(
                        evaluation.decision,
                        crate::permissions::ApprovalDecision::Allow { .. }
                    ) {
                        return Err(anyhow!(
                            "approval policy changed while preparing a parallel batch for {}; retry the turn",
                            candidate.name
                        ));
                    }
                    if let crate::permissions::ApprovalDecision::Allow { risk, reason } =
                        &evaluation.decision
                        && *risk >= RiskLevel::External
                    {
                        emit(
                            engine,
                            &session.id,
                            spec,
                            "permission.allowed",
                            serde_json::json!({
                                "tool": candidate.name,
                                "tool_call_id": candidate.call_id,
                                "risk": risk.as_str(),
                                "reason": reason,
                                "parallel": true,
                            }),
                        )
                        .await?;
                    }
                    if let Some(contract) = &run_contract {
                        let contract_spec = crate::contract::ContractCallSpec {
                            tool: &candidate.name,
                            contract_tool: None,
                            input: &candidate.input,
                            risk: assessment.risk,
                            worktree: &spec.worktree,
                            usage: run_contract_usage,
                            mcp_trust: None,
                            patch_text: None,
                        };
                        let decision = crate::contract::authorize(
                            &contract_spec,
                            contract,
                            &run_contract_policy,
                        );
                        if !decision.is_allow() {
                            return Err(anyhow!(
                                "contract authorization changed while preparing a parallel batch for {}; retry the turn",
                                candidate.name
                            ));
                        }
                        engine
                            .record_intent_decision(contract, &decision, &contract_spec)
                            .await?;
                    }
                }
                let mut prepared: Vec<ParallelPreparedCall> = Vec::with_capacity(candidates.len());
                let mut prepare_abort: Option<anyhow::Error> = None;
                for candidate in &candidates {
                    if *cancel_rx.borrow() || control.is_cancelled() || control.is_preempted() {
                        prepare_abort =
                            Some(anyhow!("parallel batch cancelled during preparation"));
                        break;
                    }
                    if control.is_paused()
                        && !wait_for_task_resume(engine, &session.id, spec, control).await?
                    {
                        prepare_abort =
                            Some(anyhow!("parallel batch cancelled during preparation"));
                        break;
                    }
                    if let Err(error) = engine
                        .touch_task_progress(
                            &session.id,
                            spec.task_id.as_deref(),
                            turn + 1,
                            Some(&candidate.name),
                        )
                        .await
                    {
                        tracing::warn!(%error, "failed to record task tool progress");
                    }
                    let gate = match prepare_tool_effect_gate(
                        engine,
                        session,
                        spec,
                        journal,
                        turn + 1,
                        &candidate.call_id,
                        &candidate.name,
                        &candidate.input,
                        candidate.risk,
                        false,
                        false,
                        false,
                        &effect_policy,
                        &tool_context,
                        false,
                    )
                    .await
                    {
                        Ok(gate) => gate,
                        Err(error) => {
                            prepare_abort = Some(error);
                            break;
                        }
                    };
                    let override_output = gate.effect_override;
                    prepared.push(ParallelPreparedCall {
                        index: candidate.index,
                        call_id: candidate.call_id.clone(),
                        name: candidate.name.clone(),
                        input: candidate.input.clone(),
                        effect_input: candidate.input.clone(),
                        risk: candidate.risk,
                        tool: candidate.tool.clone(),
                        planned_effect: gate.planned_effect,
                        effect_begin: gate.effect_begin,
                        journal_pair: gate.journal_pair,
                        override_output,
                    });
                }
                if let Some(error) = prepare_abort {
                    let cancelled =
                        *cancel_rx.borrow() || control.is_cancelled() || control.is_preempted();
                    cleanup_parallel_prepared(
                        engine,
                        session,
                        spec,
                        journal,
                        &mut prepared,
                        config.approval_mode,
                        &format!("{error:#}"),
                    )
                    .await;
                    if cancelled {
                        return Ok(LoopOutcome::Cancelled);
                    }
                    return Err(error);
                }
                let mut started_emit_error = None;
                for call in &prepared {
                    let block = call
                        .override_output
                        .as_ref()
                        .is_some_and(|output| output.is_error);
                    if let Err(error) = emit(
                        engine,
                        &session.id,
                        spec,
                        "tool.started",
                        serde_json::json!({
                            "tool_call_id": call.call_id,
                            "name": call.name,
                            "input": call.input,
                            "parallel": true,
                            "effect_blocked": block,
                        }),
                    )
                    .await
                    {
                        started_emit_error = Some(error);
                        break;
                    }
                }
                if let Some(error) = started_emit_error {
                    cleanup_parallel_prepared(
                        engine,
                        session,
                        spec,
                        journal,
                        &mut prepared,
                        config.approval_mode,
                        "parallel batch aborted while emitting tool.started",
                    )
                    .await;
                    return Err(error);
                }
                if *cancel_rx.borrow() || control.is_cancelled() || control.is_preempted() {
                    cleanup_parallel_prepared(
                        engine,
                        session,
                        spec,
                        journal,
                        &mut prepared,
                        config.approval_mode,
                        "cancelled before parallel tool execution",
                    )
                    .await;
                    return Ok(LoopOutcome::Cancelled);
                }
                let batch_token = crate::preemption::Token::tool_child(&control.preempt, None);
                batch_token.set_phase(crate::preemption::Phase::Tool, None);
                let tool_deadline = crate::preemption::tool_deadline(&control.preemption_policy());
                let mut results = Vec::new();
                let mut pending: std::collections::VecDeque<ParallelPending> =
                    std::collections::VecDeque::new();
                for (position, call) in prepared.iter_mut().enumerate() {
                    if let Some(output) = call.override_output.take() {
                        results.push((
                            call.index,
                            call.call_id.clone(),
                            call.name.clone(),
                            output,
                            0u64,
                            call.risk,
                            None,
                        ));
                    } else {
                        pending.push_back((
                            position,
                            call.index,
                            call.call_id.clone(),
                            call.name.clone(),
                            call.input.clone(),
                            call.tool.take(),
                        ));
                    }
                }
                let mut set = tokio::task::JoinSet::new();
                let mut batch_aborted: Option<LoopOutcome> = None;
                let mut join_error: Option<anyhow::Error> = None;
                loop {
                    if *cancel_rx.borrow() || control.is_cancelled() || control.is_preempted() {
                        batch_aborted = Some(LoopOutcome::Cancelled);
                        break;
                    }
                    if control.is_paused()
                        && !wait_for_task_resume(engine, &session.id, spec, control).await?
                    {
                        batch_aborted = Some(LoopOutcome::Cancelled);
                        break;
                    }
                    while set.len() < 4 {
                        let Some((position, index, call_id, name, input, tool)) =
                            pending.pop_front()
                        else {
                            break;
                        };
                        if *cancel_rx.borrow() || control.is_cancelled() || control.is_preempted() {
                            pending.push_front((position, index, call_id, name, input, tool));
                            batch_aborted = Some(LoopOutcome::Cancelled);
                            break;
                        }
                        let context = tool_context.clone();
                        let engine = engine.clone();
                        let session = session.clone();
                        let tool_token =
                            crate::preemption::Token::tool_child(&batch_token, tool_deadline);
                        tool_token.set_phase(crate::preemption::Phase::Tool, Some(&name));
                        let risk = prepared[position].risk;
                        set.spawn(async move {
                            let started = Instant::now();
                            let (mut output, deadline) = execute_parallel_tool(
                                tool,
                                engine,
                                session,
                                context,
                                tool_token,
                                input,
                                name.clone(),
                            )
                            .await;
                            output.normalize_failure(&name);
                            let duration_ms =
                                started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                            (index, call_id, name, output, duration_ms, risk, deadline)
                        });
                    }
                    if batch_aborted.is_some() {
                        break;
                    }
                    if set.is_empty() {
                        if pending.is_empty() {
                            break;
                        }
                        continue;
                    }
                    tokio::select! {
                        changed = cancel_rx.changed() => {
                            if changed.is_err() || *cancel_rx.borrow() {
                                batch_aborted = Some(LoopOutcome::Cancelled);
                                break;
                            }
                        }
                        _ = batch_token.cancelled() => {
                            if let Some(snapshot) = batch_token.snapshot() {
                                let mut snapshot = snapshot;
                                snapshot.detail = Some("parallel_batch_aborted".to_string());
                                if let Err(error) = Box::pin(emit_tool_preempted(
                                    engine, session, project, spec, &snapshot,
                                )).await {
                                    tracing::warn!(%error, "failed to emit parallel batch preemption");
                                }
                            }
                            batch_aborted = Some(LoopOutcome::Cancelled);
                            break;
                        }
                        joined = set.join_next() => {
                            match joined {
                                Some(Ok(item)) => results.push(item),
                                Some(Err(error)) => {
                                    join_error = Some(anyhow!("parallel tool task failed: {error}"));
                                    break;
                                }
                                None => break,
                            }
                        }
                    }
                }
                if batch_aborted.is_some() || join_error.is_some() {
                    // Child preemption tokens have already observed the run
                    // cancellation. Join every spawned tool before settling
                    // journal/effect state: aborting a future cannot prove a
                    // blocking subprocess has exited.
                    if batch_aborted.is_some() && !batch_token.is_preempted() {
                        batch_token.trigger(
                            crate::preemption::Reason::Explicit,
                            crate::preemption::Phase::Tool,
                            true,
                        );
                    }
                    while let Some(joined) = set.join_next().await {
                        match joined {
                            Ok(item) => results.push(item),
                            Err(error) if join_error.is_none() => {
                                join_error = Some(anyhow!(
                                    "parallel tool task failed while draining: {error}"
                                ));
                            }
                            Err(_) => {}
                        }
                    }
                    let reason = join_error
                        .as_ref()
                        .map(|error| format!("{error:#}"))
                        .unwrap_or_else(|| {
                            "cancelled during parallel batch after all started tools stopped; subprocess side effects may be unknown".to_string()
                        });
                    cleanup_parallel_prepared(
                        engine,
                        session,
                        spec,
                        journal,
                        &mut prepared,
                        config.approval_mode,
                        &reason,
                    )
                    .await;
                    if let Some(error) = join_error {
                        return Err(error);
                    }
                    return Ok(batch_aborted.unwrap_or(LoopOutcome::Cancelled));
                }
                // Normalize any pre-gate override outputs too, then sort into
                // original provider call order.
                for result in &mut results {
                    result.3.normalize_failure(&result.2);
                }
                results.sort_by_key(|(index, _, _, _, _, _, _)| *index);
                for (_, _, _, _, _, _, deadline) in &results {
                    if let Some(snapshot) = deadline
                        && snapshot.reason == crate::preemption::Reason::ToolDeadline
                    {
                        Box::pin(emit_tool_preempted(
                            engine, session, project, spec, snapshot,
                        ))
                        .await?;
                    }
                }
                let mut parallel_metrics: Vec<(usize, String, String, u64, RiskLevel)> = Vec::new();
                let pending_outputs = results
                    .into_iter()
                    .map(|(index, call_id, name, output, duration_ms, risk, _)| {
                        parallel_metrics.push((
                            index,
                            call_id.clone(),
                            name.clone(),
                            duration_ms,
                            risk,
                        ));
                        crate::tool_output::PendingToolOutput {
                            tool_call_id: call_id,
                            tool_name: name,
                            output,
                        }
                    })
                    .collect::<Vec<_>>();
                let (shaped, _next_turn_bytes) = shape_tool_output_batch(
                    engine,
                    session,
                    spec,
                    project,
                    turn_tool_bytes,
                    pending_outputs,
                )
                .await?;
                let mut failure_loop: Option<(String, u32, String)> = None;
                for ((index, call_id, name, duration_ms, risk), item) in
                    parallel_metrics.into_iter().zip(shaped)
                {
                    let mut output = item.output;
                    output.annotate_shape_metadata();
                    let (planned, effect_begin, journal_pair, effect_input) = {
                        let call = &mut prepared[index];
                        (
                            call.planned_effect.take(),
                            call.effect_begin.take(),
                            call.journal_pair.take(),
                            call.effect_input.clone(),
                        )
                    };
                    finish_tool_call(
                        engine,
                        session,
                        spec,
                        journal,
                        &call_id,
                        &name,
                        &effect_input,
                        &mut output,
                        duration_ms,
                        Some(risk),
                        config.approval_mode,
                        None,
                        planned.as_ref(),
                        effect_begin,
                        journal_pair.as_ref(),
                        Some(("parallel", serde_json::json!(true))),
                    )
                    .await?;
                    if let Some(stop) = tool_failure_guard.observe(&name, &output)
                        && failure_loop.is_none()
                    {
                        failure_loop = Some((stop.tool, stop.attempts, stop.last_error));
                    }
                    if top_level {
                        let stored = engine
                            .append_message(
                                &session.id,
                                "tool",
                                &output.content,
                                serde_json::json!([]),
                                Some(call_id.clone()),
                            )
                            .await?;
                        conversation_ids.push(Some(stored.id));
                    } else {
                        conversation_ids.push(None);
                    }
                    conversation.push(ChatMessage::tool(call_id, output.content));
                }
                if let Some((tool, attempts, last_error)) = failure_loop {
                    emit(
                        engine,
                        &session.id,
                        spec,
                        "agent.tool_failure_loop",
                        serde_json::json!({
                            "tool": tool,
                            "attempts": attempts,
                            "last_error": last_error,
                            "parallel": true,
                        }),
                    )
                    .await?;
                    return Err(anyhow!(
                        "TOOL_FAILURE_LOOP: tool '{}' failed {} consecutive times; last error: {}. Stop retrying this tool unchanged.",
                        tool,
                        attempts,
                        last_error
                    ));
                }
                emit(
                    engine,
                    &session.id,
                    spec,
                    "agent.turn_finished",
                    serde_json::json!({"turn": turn + 1, "parallel": true}),
                )
                .await?;
                if owns_turns && let Some(runtime) = auto_budget.as_mut() {
                    let current_turn = runtime.current_turn();
                    if !runtime
                        .finish_turn(engine, session, spec, control, budget, current_turn, true)
                        .await?
                    {
                        return Ok(LoopOutcome::Cancelled);
                    }
                }
                continue;
            }
        }

        if let Some(outcome) = super::tool_calls::execute_tool_calls(
            engine,
            config,
            session,
            project,
            control,
            budget,
            spec,
            journal,
            top_level,
            turn,
            tool_calls,
            &mut tool_failure_guard,
            conversation,
            conversation_ids,
            &mut citations,
            &mut active_skill,
            &mut deferred_wait,
            &mut pending_promotions,
            &mut team_plan,
            &mut turn_tool_bytes,
            &run_contract,
            &run_contract_policy,
            &mut run_contract_usage,
            &dynamic_mcp_tools,
            &gui_policy,
            &effect_policy,
            &tool_context,
            &plan_budget,
            &frozen_bundle,
            surface,
            &tools,
        )
        .await?
        {
            return Ok(outcome);
        }
        if owns_turns && let Some(runtime) = auto_budget.as_mut() {
            let current_turn = runtime.current_turn();
            if !runtime
                .finish_turn(engine, session, spec, control, budget, current_turn, true)
                .await?
            {
                return Ok(LoopOutcome::Cancelled);
            }
        }
    }

    Err(anyhow!("maximum turns reached"))
}

#[cfg(test)]
mod tests {
    use super::parallel_shell_is_read_only;

    #[test]
    fn parallel_shell_gate_rejects_workspace_mutations() {
        assert!(!parallel_shell_is_read_only("printf x > src/shared.txt"));
        assert!(!parallel_shell_is_read_only(
            "git add src/shared.txt && git commit -m change"
        ));
        assert!(!parallel_shell_is_read_only("sleep 10 &"));
        assert!(parallel_shell_is_read_only("sleep 1; printf one"));
        assert!(parallel_shell_is_read_only("git status --short"));
    }
}

#[cfg(test)]
mod output_cap_tests {
    use super::effective_output_cap;

    #[test]
    fn missing_output_cap_uses_the_same_deterministic_default() {
        assert_eq!(effective_output_cap(None), 4096);
        assert_eq!(effective_output_cap(Some(0)), 1);
        assert_eq!(effective_output_cap(Some(8192)), 8192);
    }
}
