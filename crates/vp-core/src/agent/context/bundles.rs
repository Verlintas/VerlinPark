use super::*;

/// Explicit or opt-in warm of the stable prompt prefix.
///
/// This makes exactly one provider request using only `core` + `project` +
/// tools. It never includes memory, the objective, or conversation history.
/// The call is recorded in the normal usage ledger and emits both
/// `context.cache` (`warm: true`) and `context.cache_warm`, so its cost is
/// visible and cannot be mistaken for a free background operation.
#[allow(clippy::too_many_arguments)]
pub(in crate::agent) async fn warm_prompt_cache(
    engine: &Engine,
    config: &AgentConfig,
    session: &Session,
    spec: &AgentSpec,
    control: &RunControl,
    budget: &SessionBudget,
    sections: &crate::prompt_cache::PromptSections,
    tools: &[ToolSchema],
    surface: ToolSurface,
    source: &str,
) -> Result<SessionCacheWarmResult> {
    let model = model_for(config, spec.role);
    let cache_policy = engine
        .get_cache_policy(&session.project_id)
        .await
        .unwrap_or_default();
    let cache_config = crate::prompt_cache::prompt_cache_config(&cache_policy, spec.role.as_str());
    let plan = crate::prompt_cache::request_cache_plan(
        &config.provider_name,
        sections,
        tools.len(),
        1,
        &cache_policy,
        spec.role.as_str(),
    );
    let hashes = sections.hashes(&model, tools);
    let prompt_epoch = crate::cache_epoch::CacheEpoch::from_hashes(&model, &hashes);
    let epoch_reuse = engine
        .cache_epoch_reuse(&session.project_id, &prompt_epoch.hash, &session.id)
        .await?;
    if !cache_config.enabled {
        return Ok(SessionCacheWarmResult {
            session_id: session.id.clone(),
            warmed: false,
            provider: config.provider_name.clone(),
            model,
            role: spec.role.as_str().to_string(),
            source: source.to_string(),
            cache_breakpoints: 0,
            cache_ttl: plan.ttl.as_str().to_string(),
            automatic: false,
            core_hash: Some(hashes.core_hash),
            project_hash: Some(hashes.project_hash),
            tools_hash: Some(hashes.tools_hash),
            identity_hash: (!hashes.identity_hash.is_empty()).then(|| hashes.identity_hash.clone()),
            identity_id: hashes.identity_id.clone(),
            identity_generation: hashes.identity_generation,
            cache_epoch: Some(prompt_epoch.hash),
            cache_epoch_unchanged: epoch_reuse.session_calls > 0,
            cache_epoch_reused_from_sessions: epoch_reuse.prior_sessions,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            estimated: false,
            cost_usd: 0.0,
            latency_ms: 0,
            first_token_ms: 0,
            message: "project cache policy is disabled; no provider call was made".to_string(),
        });
    }
    let system = sections.render();
    let request = ChatRequest {
        model: model.clone(),
        messages: vec![ChatMessage::user(
            "Cache warm request. Reply with the single word OK.",
        )],
        system: Some(system),
        system_stable_prefix: Some(sections.stable_prefix()),
        system_sections: sections.provider_sections(),
        tail_sections: sections.tail_sections(),
        cache: Some(cache_config),
        max_tokens: Some(32),
        temperature: Some(0.0),
        tools: tools.to_vec(),
    };
    let input_estimate = estimate_request_tokens(&request);
    let prices = role_prices(config, spec.role);
    let reserve_tokens = !budget.is_unlimited() && budget.token_limit().is_some();
    let token_reservation = if reserve_tokens {
        match budget.reserve_tokens(input_estimate.saturating_add(32)) {
            Some(reservation) => Some(reservation),
            None => anyhow::bail!("session budget has no room for an explicit cache warm"),
        }
    } else {
        None
    };
    let cost_reservation = match budget.reserve_cost(input_estimate, 32, prices) {
        Ok(reservation) => reservation,
        Err(()) => anyhow::bail!("session cost budget has no room for an explicit cache warm"),
    };
    let idle_timeout = Duration::from_secs(config.provider_idle_timeout_secs);
    let preempt = control.preempt.clone();
    preempt.set_phase(crate::preemption::Phase::Provider, None);
    let mut cancel_rx = control.subscribe();
    if *cancel_rx.borrow() || control.is_cancelled() {
        anyhow::bail!("cache warm cancelled");
    }
    if preempt.is_preempted() {
        anyhow::bail!("cache warm preempted");
    }
    let started = Instant::now();
    let setup = tokio::select! {
        _ = cancel_rx.changed() => anyhow::bail!("cache warm cancelled"),
        _ = preempt.cancelled() => anyhow::bail!("cache warm preempted"),
        result = timeout(
            idle_timeout,
            config.provider.stream_chat_preemptible(request.clone(), Some(preempt.clone())),
        ) => result,
    };
    let mut stream = match setup {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) => {
            if error.is_preempted() {
                anyhow::bail!("cache warm preempted");
            }
            return Err(anyhow!(error).context("starting cache warm provider stream"));
        }
        Err(_) => anyhow::bail!("cache warm provider request timed out"),
    };
    let mut text = String::new();
    let mut usage = TokenUsage::default();
    let mut first_token_ms = 0u64;
    let mut capped = false;
    let mut cancelled = false;
    let mut preempted = false;
    let mut early_error: Option<anyhow::Error> = None;
    const MAX_WARM_TEXT_BYTES: usize = 4_096;
    let mut event_count = 0usize;
    loop {
        if *cancel_rx.borrow() || control.is_cancelled() {
            cancelled = true;
            break;
        }
        if preempt.is_preempted() {
            preempted = true;
            break;
        }
        if event_count >= 16_384 {
            break;
        }
        event_count = event_count.saturating_add(1);
        let item = tokio::select! {
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() || control.is_cancelled() {
                    cancelled = true;
                    break;
                }
                continue;
            }
            _ = preempt.cancelled() => {
                preempted = true;
                break;
            }
            item = timeout(idle_timeout, stream.next()) => match item {
                Ok(item) => item,
                Err(_) => {
                    early_error = Some(anyhow!("cache warm provider stream was idle"));
                    break;
                }
            },
        };
        let Some(item) = item else {
            break;
        };
        match item {
            Ok(StreamEvent::TextDelta(delta)) => {
                if first_token_ms == 0 && !delta.is_empty() {
                    first_token_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
                }
                if !capped {
                    let remaining = MAX_WARM_TEXT_BYTES.saturating_sub(text.len());
                    if delta.len() <= remaining {
                        text.push_str(&delta);
                    } else {
                        let mut end = remaining.min(delta.len());
                        while end > 0 && !delta.is_char_boundary(end) {
                            end -= 1;
                        }
                        text.push_str(&delta[..end]);
                    }
                    if text.len() >= MAX_WARM_TEXT_BYTES {
                        capped = true;
                    }
                }
                // Keep draining usage/Done after the text cap.
            }
            Ok(StreamEvent::Usage {
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens,
            }) => usage.add(
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens,
            ),
            Ok(StreamEvent::ToolCall(_)) | Ok(StreamEvent::Done) => {}
            Err(error) => {
                early_error = Some(anyhow!(error).context("cache warm provider stream failed"));
                break;
            }
        }
    }
    let has_output = !text.trim().is_empty();
    let billable =
        !usage.is_empty() || has_output || early_error.is_some() || cancelled || preempted;
    if !billable {
        if cancelled {
            anyhow::bail!("cache warm cancelled");
        }
        if preempted {
            anyhow::bail!("cache warm preempted");
        }
        if let Some(error) = early_error {
            return Err(error);
        }
        anyhow::bail!("cache warm provider returned no text or usage");
    }
    let estimated = usage.input == 0 || usage.output == 0;
    let input_tokens = if usage.input > 0 {
        usage.input
    } else {
        input_estimate
    };
    let output_tokens = if usage.output > 0 {
        usage.output
    } else if has_output {
        estimate_text_tokens(&text)
    } else {
        0
    };
    let cost = usage_cost(
        input_tokens,
        output_tokens,
        usage.cache_read,
        usage.cache_write,
        prices,
    );
    let latency_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    engine
        .record_agent_usage_with_cache(
            &session.id,
            "cache-warm",
            "Cache warm",
            "cache_warm",
            spec.task_id.clone(),
            spec.department.clone(),
            &model,
            input_tokens,
            output_tokens,
            usage.cache_read,
            usage.cache_write,
            estimated,
            cost,
        )
        .await?;
    let mut budget_exceeded = false;
    if let Some(reservation) = token_reservation
        && reservation.settle(input_tokens.saturating_add(output_tokens))
    {
        budget_exceeded = true;
    }
    let cost_exceeded = if let Some(reservation) = cost_reservation {
        reservation.settle(cost)
    } else {
        budget.add_cost(cost)
    };
    budget_exceeded |= cost_exceeded;
    if cancelled {
        anyhow::bail!("cache warm cancelled");
    }
    if preempted {
        anyhow::bail!("cache warm preempted");
    }
    if let Some(error) = early_error {
        return Err(error);
    }
    if budget_exceeded {
        anyhow::bail!("session budget was exceeded during cache warm");
    }
    if !has_output && usage.is_empty() {
        anyhow::bail!("cache warm provider returned no text or usage");
    }
    let savings = crate::prompt_cache::round_usd(crate::prompt_cache::estimated_cache_savings_usd(
        input_tokens,
        output_tokens,
        usage.cache_read,
        usage.cache_write,
        prices.input,
        prices.output,
        prices.cache_read,
        prices.cache_write,
    ));
    let hit_ratio =
        vp_protocol::types::cache_hit_ratio(input_tokens, usage.cache_read, usage.cache_write);
    // Warm calls are real provider calls, so they carry the same canonical
    // fields. They are excluded from conversation continuity aggregation
    // because they intentionally send only the stable prefix.
    let mut warm_tracker = crate::conversation::MessagePrefixTracker::default();
    let warm_observation = crate::conversation::CanonicalCallObservation::new(
        &request,
        config.provider.cache_capabilities(),
        &hashes.tools_hash,
        &mut warm_tracker,
    );
    let warm_canonical = crate::conversation::canonical_payload(&warm_observation);
    let mut warm_payload = serde_json::json!({
        "input_tokens": input_tokens,
        "cache_read_tokens": usage.cache_read,
        "cache_write_tokens": usage.cache_write,
        "output_tokens": output_tokens,
        "cache_hit_ratio": hit_ratio,
        "cache_read_ratio": if input_tokens == 0 {
            0.0
        } else {
            (usage.cache_read as f64 / input_tokens as f64).clamp(0.0, 1.0)
        },
        "cache_write_ratio": if input_tokens == 0 {
            0.0
        } else {
            (usage.cache_write as f64 / input_tokens as f64).clamp(0.0, 1.0)
        },
        "cache_breakpoints": plan.breakpoints,
        "cache_ttl": plan.ttl.as_str(),
        "tool_bundle_mode": surface.mode.as_str(),
        "tool_surface": surface.payload(),
        "cache_ttl_explicit": plan.ttl_explicit,
        "cache_automatic": plan.automatic,
        "first_token_ms": first_token_ms,
        "core_hash": hashes.core_hash,
        "project_hash": hashes.project_hash,
        "tools_hash": hashes.tools_hash,
        "volatile_hash": hashes.volatile_hash,
        "prompt_prefix_hash": hashes.prefix_hash,
        "cache_generation": hashes.prefix_hash,
        "estimated_savings_usd": savings,
        "miss_reason": serde_json::Value::Null,
        "estimated": estimated,
        "warm": true,
        "warm_source": source,
        "model": model,
        "cache_epoch_source": "l4",
        "cache_epoch_unchanged": epoch_reuse.session_calls > 0,
        "cache_epoch_reused_from_sessions": epoch_reuse.prior_sessions,
        "cross_session_cache_read_tokens": 0,
        "cross_session_first_call": false,
        "cache_miss_tokens": crate::prompt_cache::cache_miss_tokens(input_tokens, usage.cache_read),
        "theoretical_max_hit_ratio": 0.0,
        "raw_message_prefix_hash": crate::prompt_cache::message_prefix_hash(&request.messages),
        "raw_previous_message_prefix_hash": serde_json::Value::Null,
        "raw_message_prefix_count": request.messages.len(),
        "raw_previous_message_prefix_count": 0,
        "raw_append_only": serde_json::Value::Null,
        "message_prefix_count": request.messages.len(),
        "previous_message_prefix_count": 0,
        "previous_input_tokens": 0,
    });
    if let (Some(target), Some(fields)) = (warm_payload.as_object_mut(), warm_canonical.as_object())
    {
        for (key, value) in fields {
            target.insert(key.clone(), value.clone());
        }
    }
    if let Some(object) = warm_payload.as_object_mut() {
        for (key, value) in prompt_epoch.payload_fields() {
            object.insert(key, value);
        }
    }
    if let Err(error) = emit(engine, &session.id, spec, "context.cache", warm_payload).await {
        tracing::warn!(%error, "could not persist cache warm telemetry");
    }
    let result = SessionCacheWarmResult {
        session_id: session.id.clone(),
        warmed: true,
        provider: config.provider_name.clone(),
        model,
        role: spec.role.as_str().to_string(),
        source: source.to_string(),
        cache_breakpoints: plan.breakpoints,
        cache_ttl: plan.ttl.as_str().to_string(),
        automatic: plan.automatic,
        core_hash: Some(hashes.core_hash),
        project_hash: Some(hashes.project_hash),
        tools_hash: Some(hashes.tools_hash),
        identity_hash: (!hashes.identity_hash.is_empty()).then(|| hashes.identity_hash.clone()),
        identity_id: hashes.identity_id.clone(),
        identity_generation: hashes.identity_generation,
        cache_epoch: Some(prompt_epoch.hash.clone()),
        cache_epoch_unchanged: epoch_reuse.session_calls > 0,
        cache_epoch_reused_from_sessions: epoch_reuse.prior_sessions,
        input_tokens,
        output_tokens,
        cache_read_tokens: usage.cache_read,
        cache_write_tokens: usage.cache_write,
        estimated,
        cost_usd: crate::prompt_cache::round_usd(cost),
        latency_ms,
        first_token_ms,
        message: truncate_to(text.trim(), 240),
    };
    if let Err(error) = emit(
        engine,
        &session.id,
        spec,
        "context.cache_warm",
        serde_json::to_value(&result)?,
    )
    .await
    {
        tracing::warn!(%error, "could not persist cache warm event");
    }
    Ok(result)
}

/// Preview profile when no agent row exists yet. The bundle matrix still
/// constrains the role, so this only affects which optional surfaces appear.
pub(in crate::agent) fn default_profile_for_preview(role: AgentRole) -> AgentProfile {
    match role {
        AgentRole::Leader | AgentRole::Manager | AgentRole::Worker | AgentRole::Labour => {
            AgentProfile::Generic
        }
        AgentRole::Verifier => AgentProfile::Verification,
        AgentRole::Scout => AgentProfile::Research,
    }
}

/// The selected advertisement surface for one run.
///
/// `mode` chooses the standard role partition or the opt-in read-only Leader
/// orchestrator partition. `capabilities` gates conditional schemas and dynamic
/// MCP tools. Both are computed once per run and reused by the initial frozen
/// bundle, prompt hashes, cache warm/plan, compaction, and checkpoints so those
/// paths cannot mix hashes from a different surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::agent) struct ToolSurface {
    pub mode: crate::tool_bundle::ToolBundleMode,
    pub capabilities: crate::tool_bundle::ToolCapabilities,
    /// Stable reason recorded in prompt/cache telemetry.
    pub reason: &'static str,
}

impl ToolSurface {
    /// Historical behavior: standard role/task-kind partition with every
    /// conditional capability visible.
    pub(in crate::agent) fn standard() -> Self {
        Self {
            mode: crate::tool_bundle::ToolBundleMode::Standard,
            capabilities: crate::tool_bundle::ToolCapabilities::default(),
            reason: "standard",
        }
    }

    /// Standard partition with an explicit capability probe.
    pub(in crate::agent) fn standard_with(
        capabilities: crate::tool_bundle::ToolCapabilities,
        reason: &'static str,
    ) -> Self {
        Self {
            mode: crate::tool_bundle::ToolBundleMode::Standard,
            capabilities,
            reason,
        }
    }

    /// Read-only Leader orchestration partition.
    pub(in crate::agent) fn leader_orchestrator(
        capabilities: crate::tool_bundle::ToolCapabilities,
    ) -> Self {
        Self {
            mode: crate::tool_bundle::ToolBundleMode::LeaderOrchestrator,
            capabilities,
            reason: "auto_adaptive_leader_orchestrator",
        }
    }

    /// Hash/telemetry shape. `ToolCapabilities::payload` already includes the
    /// deterministic `gated_off` list.
    pub(in crate::agent) fn payload(self) -> Value {
        serde_json::json!({
            "mode": self.mode.as_str(),
            "reason": self.reason,
            "capabilities": self.capabilities.payload(),
        })
    }
}

/// Resolve the tool surface once for a run from the persisted budget mode.
///
/// - `fixed` and `unlimited` keep the historical standard partition and the
///   permissive capability default, so no existing schema bytes move.
/// - `auto` with `auto_tool_bundle = false` is explicit solo/manual behavior:
///   also the historical standard surface.
/// - `auto` with `auto_tool_bundle = true` probes capabilities. The Leader gets
///   the read-only orchestrator bundle only when a stored TeamPlan has at least
///   one task; with no plan or an empty plan it keeps the standard writable
///   surface (`auto_leader_no_plan_standard`) so the default Auto preset can
///   still handle a simple first coding task. Manager/Worker/Labour/Verifier/
///   Scout keep the standard role partition with the same probed capabilities.
///
/// A budget-probe or plan-probe failure falls back to the historical standard/
/// permissive surface rather than silently removing tools. Capability probes
/// are best-effort and permissive per dimension: an error keeps that capability
/// visible, while a successful "not configured" result hides only the tools it
/// gates.
pub(in crate::agent) async fn resolve_tool_surface(
    engine: &Engine,
    session: &Session,
    spec: &AgentSpec,
) -> ToolSurface {
    let status = match engine.session_budget(&session.id).await {
        Ok(status) => status,
        Err(error) => {
            tracing::warn!(%error, session_id = %session.id, "tool surface budget probe failed; keeping the standard surface");
            return ToolSurface::standard();
        }
    };
    if status.mode != BudgetMode::Auto {
        let reason = match status.mode {
            BudgetMode::Unlimited => "unlimited_standard",
            _ => "fixed_standard",
        };
        let experimental = experimental_tools_enabled(engine, &session.project_id).await;
        let capabilities = crate::tool_bundle::ToolCapabilities {
            experimental_tools_enabled: experimental,
            ..Default::default()
        };
        return ToolSurface::standard_with(capabilities, reason);
    }
    let policy = status.policy.unwrap_or_default();
    if !policy.auto_tool_bundle {
        let experimental = experimental_tools_enabled(engine, &session.project_id).await;
        let capabilities = crate::tool_bundle::ToolCapabilities {
            experimental_tools_enabled: experimental,
            ..Default::default()
        };
        return ToolSurface::standard_with(capabilities, "auto_tool_bundle_disabled_standard");
    }
    let capabilities = probe_tool_capabilities(engine, &session.project_id).await;
    if spec.role == AgentRole::Leader {
        // Auto is the default preset and small coding sessions start without a
        // TeamPlan. Hiding workspace/shell tools before a plan exists would
        // leave the Leader unable to implement a simple first task. The
        // orchestrator surface is therefore opt-in to an actual stored plan.
        match engine.get_team_plan(&session.id).await {
            Ok(Some(plan)) if !plan.tasks.is_empty() => {
                ToolSurface::leader_orchestrator(capabilities)
            }
            Ok(_) => ToolSurface::standard_with(capabilities, "auto_leader_no_plan_standard"),
            Err(error) => {
                tracing::warn!(%error, session_id = %session.id, "TeamPlan probe failed; keeping the writable Leader standard surface");
                ToolSurface::standard_with(capabilities, "auto_leader_plan_probe_failed_standard")
            }
        }
    } else {
        ToolSurface::standard_with(capabilities, "auto_adaptive_role_standard")
    }
}

/// Best-effort capability probe for conditional advertisement.
///
/// The probe deliberately does not inspect PATH for the packaged browser or
/// computer helpers. Those helpers live inside the app bundle and are normally
/// discovered by their own runtime status path, so a PATH miss would hide a
/// working tool. They stay advertised unless one of the explicit disable flags
/// (`VERLINPARK_BROWSER_TOOLS`, `VERLINPARK_BROWSER_TOOL`,
/// `VERLINPARK_DISABLE_BROWSER`, or the computer equivalents) is falsey.
///
/// LSP has no cheap, side-effect-free server probe; it defaults to available and
/// an unavailable server is reported as a typed `LSP_UNAVAILABLE` tool error.
/// The artifact store also defaults to available because `ArtifactPolicy` has no
/// enabled bit; a failed policy read is permissive.
/// Project policy is the consent for unsandboxed native execution. A missing
/// or failed policy read is false, so neither `computer` nor `run_script` is
/// advertised until the operator explicitly opts in.
async fn experimental_tools_enabled(engine: &Engine, project_id: &str) -> bool {
    match engine.get_project_run_policy(project_id).await {
        Ok(result) => result.policy.experimental_tools,
        Err(error) => {
            tracing::warn!(%error, project_id, "experimental-tools policy probe failed; hiding native execution");
            false
        }
    }
}

async fn probe_tool_capabilities(
    engine: &Engine,
    project_id: &str,
) -> crate::tool_bundle::ToolCapabilities {
    let mut capabilities = crate::tool_bundle::ToolCapabilities::none();
    capabilities.mcp_configured = match engine.list_mcp_servers().await {
        Ok(result) => result.servers.iter().any(|server| server.enabled),
        Err(error) => {
            tracing::warn!(%error, "MCP capability probe failed; keeping MCP visible");
            true
        }
    };
    capabilities.remote_host_configured = match engine.get_execution_host(project_id).await {
        Ok(host) => host.mode == vp_protocol::remote::ExecutionHostMode::Ssh,
        Err(error) => {
            tracing::warn!(%error, "remote-host capability probe failed; keeping remote tools visible");
            true
        }
    };
    capabilities.archive_media_available =
        archive_media_available_from(&crate::tooling::media::MediaTools::discover());
    capabilities.browser_helper_available =
        gui_tool_available_from("browser", |name| std::env::var(name).ok());
    capabilities.computer_helper_available =
        gui_tool_available_from("computer", |name| std::env::var(name).ok());
    capabilities.experimental_tools_enabled = experimental_tools_enabled(engine, project_id).await;
    capabilities.web_search_configured =
        web_search_configured_from(|name| std::env::var(name).ok());
    capabilities.artifacts_enabled = match engine.get_artifact_policy(project_id).await {
        Ok(_) => true,
        Err(error) => {
            tracing::warn!(%error, "artifact policy probe failed; keeping file artifacts visible");
            true
        }
    };
    // A missing LSP server is a typed tool error, not a reason to hide the
    // whole code-intelligence surface.
    capabilities.lsp_available = true;
    capabilities
}

/// The archive/media gate is one combined capability. Archive readers are pure
/// Rust, but media metadata/transcoding needs one host helper; advertise the
/// combined surface when at least one trusted media tool exists.
pub(in crate::agent) fn archive_media_available_from(
    tools: &crate::tooling::media::MediaTools,
) -> bool {
    tools.ffprobe.is_some() || tools.ffmpeg.is_some() || tools.sips.is_some()
}

/// GUI helpers are advertised by default. Only an explicit falsey disable flag
/// hides them; a PATH probe is intentionally not used. Shared with tests via an
/// injected environment lookup so the decision is deterministic.
pub(in crate::agent) fn gui_tool_available_from(
    kind: &str,
    lookup: impl Fn(&str) -> Option<String>,
) -> bool {
    let names: &[&str] = match kind {
        "browser" => &[
            "VERLINPARK_BROWSER_TOOLS",
            "VERLINPARK_BROWSER_TOOL",
            "VERLINPARK_DISABLE_BROWSER",
        ],
        "computer" => &[
            "VERLINPARK_COMPUTER_TOOLS",
            "VERLINPARK_COMPUTER_TOOL",
            "VERLINPARK_DISABLE_COMPUTER",
        ],
        _ => return true,
    };
    !names.iter().any(|name| {
        lookup(name).is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no" | "disabled"
            )
        })
    })
}

/// Mirror the provider configuration check in `tooling/web.rs` without
/// widening that module's private config type. `searxng` needs an endpoint;
/// `brave` and `tavily` need an API key. Unknown providers are not advertised.
pub(in crate::agent) fn web_search_configured_from(
    lookup: impl Fn(&str) -> Option<String>,
) -> bool {
    let provider = lookup("VERLINPARK_SEARCH_PROVIDER")
        .unwrap_or_else(|| "searxng".to_string())
        .trim()
        .to_ascii_lowercase();
    let endpoint = lookup("VERLINPARK_SEARCH_ENDPOINT")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let api_key = lookup("VERLINPARK_SEARCH_API_KEY")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    match provider.as_str() {
        "searxng" => endpoint.is_some(),
        "brave" | "tavily" => api_key.is_some(),
        _ => false,
    }
}

/// Resolve a plan task kind for a stored agent so a read-only cache preview
/// reports the same bundle the next run will use. Missing plans and taskless
/// agents return `None`, which preserves the legacy full fallback.
pub(in crate::agent) async fn plan_task_kind_for_agent(
    engine: &Engine,
    session_id: &str,
    agent: &Option<AgentRecord>,
) -> Option<String> {
    let task_id = agent.as_ref()?.task_id.as_ref()?;
    let plan = engine.get_team_plan(session_id).await.ok().flatten()?;
    plan.tasks
        .into_iter()
        .find(|task| task.id == *task_id)
        .map(|task| task.kind)
}

/// Build the stable synthetic spec used by cache preview/warm. It uses the
/// recorded agent row when one exists, otherwise the role's default name and a
/// generic profile. No worktree is created or modified.
pub(in crate::agent) fn stable_agent_spec(
    session: &Session,
    agent: Option<AgentRecord>,
    role: AgentRole,
    task_kind: Option<String>,
) -> AgentSpec {
    let profile = agent
        .as_ref()
        .and_then(|agent| agent.profile.as_deref())
        .and_then(AgentProfile::parse)
        .unwrap_or(AgentProfile::Generic);
    let worktree = PathBuf::from(session.worktree.clone().unwrap_or_default());
    let branch = session.branch.clone().unwrap_or_default();
    AgentSpec {
        id: agent
            .as_ref()
            .map(|agent| agent.id.clone())
            .unwrap_or_else(|| role.as_str().to_string()),
        role,
        name: agent
            .as_ref()
            .map(|agent| agent.name.clone())
            .unwrap_or_else(|| role.default_name().to_string()),
        depth: 0,
        parent_name: None,
        title: agent.as_ref().and_then(|agent| agent.title.clone()),
        task_id: None,
        department: None,
        identity_id: None,
        identity_generation: None,
        profile,
        task_kind,
        allow_delegation: role.child_role().is_some(),
        auto_approve: false,
        worktree: worktree.clone(),
        branch: branch.clone(),
        session_worktree: worktree,
        session_branch: branch,
        write_scope: Vec::new(),
        base_commit: session.base_commit.clone().unwrap_or_default(),
        workspace_id: None,
        session_workspace_id: None,
        parent_workspace_id: None,
    }
}

/// `true` when a persisted cache event describes this agent. Older events may
/// predate the `agent_id` field; a matching role is the best available seed,
/// and a mismatch is never used to fabricate continuity.
pub(in crate::agent) fn cache_event_belongs_to(payload: &Value, spec: &AgentSpec) -> bool {
    if let Some(agent_id) = payload.get("agent_id").and_then(Value::as_str) {
        return agent_id == spec.id;
    }
    payload
        .get("agent_role")
        .and_then(Value::as_str)
        .is_some_and(|role| role == spec.role.as_str())
}

/// Project the static bundle catalog into the protocol shape shared by
/// `agent.info`, `tool_bundle.catalog`, and `session.tool_bundle`.
pub(in crate::agent) fn tool_bundle_catalog_rows() -> Vec<ToolBundleCatalogRow> {
    crate::tool_bundle::catalog_entries()
        .into_iter()
        .map(|entry| ToolBundleCatalogRow {
            bundle: entry.kind.as_str().to_string(),
            title: entry.title.to_string(),
            summary: entry.summary.to_string(),
            target_limit: entry.target_limit,
            requested_count: entry.requested_count,
            representative_role: entry.representative_role.to_string(),
            representative_profile: entry.representative_profile.to_string(),
            allows_dynamic_mcp: entry.allows_dynamic_mcp,
        })
        .collect()
}

pub(in crate::agent) fn tool_bundle_warnings() -> Vec<ToolBundleWarningInfo> {
    crate::tool_bundle::audit_matrix()
        .into_iter()
        .map(|warning| ToolBundleWarningInfo {
            code: warning.code.to_string(),
            message: warning.message,
        })
        .collect()
}

/// Synthetic spec for the read-only bundle matrix. It uses no real worktree
/// and is never executed; only `frozen_tool_bundle` consumes it.
pub(in crate::agent) fn preview_spec(
    role: AgentRole,
    profile: AgentProfile,
    task_kind: Option<String>,
) -> AgentSpec {
    AgentSpec {
        id: format!("preview-{}", role.as_str()),
        role,
        name: role.default_name().to_string(),
        depth: 0,
        parent_name: None,
        title: None,
        task_id: None,
        department: None,
        identity_id: None,
        identity_generation: None,
        profile,
        task_kind,
        allow_delegation: role.child_role().is_some(),
        auto_approve: false,
        worktree: PathBuf::new(),
        branch: String::new(),
        session_worktree: PathBuf::new(),
        session_branch: String::new(),
        write_scope: Vec::new(),
        base_commit: String::new(),
        workspace_id: None,
        session_workspace_id: None,
        parent_workspace_id: None,
    }
}

/// Deterministic tool-bundle selection for one run. The role decides the
/// surface family; a known plan task kind partitions Worker/Labour work. The
/// result is computed once and frozen for the whole run.
pub(in crate::agent) fn tool_bundle_selection_with_surface(
    spec: &AgentSpec,
    surface: ToolSurface,
) -> crate::tool_bundle::ToolBundleSelection {
    crate::tool_bundle::select_bundle_with_mode(
        spec.role.as_str(),
        spec.profile.as_str(),
        spec.task_kind.as_deref(),
        surface.mode,
    )
}

/// Build the exact tool prefix the provider will see: role policy first, then
/// the named bundle filter, then dynamic MCP schemas sorted and appended once.
/// This is the only production path that constructs provider tool schemas.
///
/// This legacy entry point keeps the historical standard/permissive surface so
/// existing callers and tests keep identical bytes. New runtime paths resolve a
/// [`ToolSurface`] once and call [`frozen_tool_bundle_with_surface`].
pub(in crate::agent) fn frozen_tool_bundle(
    config: &AgentConfig,
    spec: &AgentSpec,
    mcp: &[McpToolBinding],
) -> crate::tool_bundle::FrozenToolBundle {
    frozen_tool_bundle_with_surface(config, spec, mcp, ToolSurface::standard())
}

/// Freeze one bundle from an already-resolved surface. Capability gating is
/// applied through the schema builder; dynamic MCP schemas are appended only
/// when MCP is available and the selected mode is not the read-only Leader
/// orchestrator (MCP tools can mutate external state, so they are not part of a
/// read-only Leader surface). Delegation/Worker roles keep dynamic MCP.
pub(in crate::agent) fn frozen_tool_bundle_with_surface(
    config: &AgentConfig,
    spec: &AgentSpec,
    mcp: &[McpToolBinding],
    surface: ToolSurface,
) -> crate::tool_bundle::FrozenToolBundle {
    let available = tool_schemas_with_capabilities(
        config,
        spec.role,
        spec.profile,
        spec.allow_delegation,
        &surface.capabilities,
    );
    let selection = tool_bundle_selection_with_surface(spec, surface);
    let mcp_schemas = if surface.capabilities.mcp_configured
        && surface.mode != crate::tool_bundle::ToolBundleMode::LeaderOrchestrator
    {
        mcp.iter()
            .map(|binding| binding.schema.clone())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    crate::tool_bundle::freeze(selection, available, mcp_schemas)
}

/// Durable manifest payload with the surface metadata that explains why a
/// conditional tool was omitted. Used by `context.tool_bundle`.
pub(in crate::agent) fn tool_bundle_manifest_with_surface(
    frozen_bundle: &crate::tool_bundle::FrozenToolBundle,
    surface: ToolSurface,
) -> Value {
    let mut payload = frozen_bundle.manifest_payload();
    if let Some(object) = payload.as_object_mut() {
        object.insert(
            "bundle_mode".into(),
            serde_json::json!(surface.mode.as_str()),
        );
        object.insert("surface".into(), surface.payload());
    }
    payload
}

/// Preview an explicitly named bundle without changing the role-derived
/// selection. Used by `tool_bundle.diff`; never used to start a run.
pub(in crate::agent) fn frozen_tool_bundle_for_kind(
    config: &AgentConfig,
    spec: &AgentSpec,
    kind: crate::tool_bundle::ToolBundleKind,
) -> crate::tool_bundle::FrozenToolBundle {
    let available = tool_schemas(config, spec.role, spec.profile, spec.allow_delegation);
    let selection = crate::tool_bundle::ToolBundleSelection::new(
        kind,
        spec.role.as_str(),
        spec.profile.as_str(),
        spec.task_kind.clone(),
        "explicit_preview",
        kind == crate::tool_bundle::ToolBundleKind::Full,
    );
    crate::tool_bundle::freeze(selection, available, Vec::new())
}

/// Legacy fingerprint retained for tests that assert the historical
/// tool-bundle hash helper. Production prompt hashing lives in
/// `crate::prompt_cache` so source/skill/volatile hashes are first-class.
#[cfg(test)]
pub(in crate::agent) const PROMPT_PREFIX_VERSION: u32 = 1;

#[cfg(test)]
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub(in crate::agent) struct PromptPrefixFingerprint {
    pub(in crate::agent) version: u32,
    pub(in crate::agent) model: String,
    pub(in crate::agent) tool_bundle_hash: String,
    pub(in crate::agent) stable_system_hash: String,
    pub(in crate::agent) prefix_hash: String,
}

#[cfg(test)]
pub(in crate::agent) fn prompt_prefix_fingerprint(
    model: &str,
    tools: &[ToolSchema],
    stable_system: &str,
) -> PromptPrefixFingerprint {
    let mut sorted = tools.to_vec();
    sorted.sort_by(|left, right| left.name.cmp(&right.name));
    let tool_bundle = serde_json::to_string(&sorted).unwrap_or_default();
    let tool_bundle_hash = crate::sha256_hex(tool_bundle.as_bytes());
    let stable_system_hash = crate::sha256_hex(stable_system.as_bytes());
    let prefix_hash = crate::sha256_hex(
        format!("{PROMPT_PREFIX_VERSION}\n{model}\n{tool_bundle_hash}\n{stable_system_hash}")
            .as_bytes(),
    );
    PromptPrefixFingerprint {
        version: PROMPT_PREFIX_VERSION,
        model: model.to_string(),
        tool_bundle_hash,
        stable_system_hash,
        prefix_hash,
    }
}

#[cfg(test)]
mod tool_surface_tests {
    use super::*;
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

    async fn fixture() -> (TempDir, TempDir, Engine, Project) {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let engine = Engine::new(Store::open(data.path()).unwrap());
        let project = engine
            .add_project(
                repo.path().to_string_lossy().to_string(),
                Some("tool-surface".into()),
            )
            .await
            .unwrap();
        (data, repo, engine, project)
    }

    fn test_config(engine: &Engine) -> AgentConfig {
        AgentConfig {
            provider: Arc::new(vp_providers::openai::ScriptedProvider::new(
                "test",
                Vec::new(),
            )),
            provider_name: "test".into(),
            model: "test-model".into(),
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
            max_active_sessions: 1,
            scope_locks: Arc::new(ScopeLocks::with_store(engine.store().clone())),
            capacity: Arc::new(CapacityController::new(10, 20)),
            provider_idle_timeout_secs: 300,
            question_timeout_secs: 1800,
            approval_mode: ApprovalMode::default(),
            delegate_approvals: false,
            approval_timeout_secs: 600,
            compact_after_tokens: 0,
            compact_keep_messages: 8,
            compact_keep_tokens: 1_000_000,
            compact_prepare_ratio: 0.6,
            context_window: 128_000,
        }
    }

    async fn auto_session(engine: &Engine, project_id: &str, auto_tool_bundle: bool) -> Session {
        let policy = AutoBudgetPolicy {
            enabled: true,
            initial_token_budget: Some(10_000),
            hard_token_cap: Some(20_000),
            auto_tool_bundle,
            ..AutoBudgetPolicy::default()
        };
        engine
            .create_session_with_budget_options(
                project_id.to_string(),
                "tool surface".into(),
                None,
                None,
                None,
                Some(BudgetMode::Auto),
                Some(policy),
                0,
                false,
            )
            .await
            .unwrap()
    }

    async fn fixed_session(engine: &Engine, project_id: &str) -> Session {
        engine
            .create_session_with_budget_options(
                project_id.to_string(),
                "fixed tool surface".into(),
                Some(10_000),
                None,
                None,
                Some(BudgetMode::Fixed),
                None,
                0,
                false,
            )
            .await
            .unwrap()
    }

    fn test_plan_task() -> vp_protocol::types::PlanTask {
        vp_protocol::types::PlanTask {
            id: "task-1".to_string(),
            department: "implementation".to_string(),
            title: "implement".to_string(),
            kind: "coding".to_string(),
            priority: 0,
            profile: None,
            deps: Vec::new(),
            write_scope: Vec::new(),
            acceptance: Vec::new(),
            token_budget: None,
            cost_budget_usd: None,
            parent_task_id: None,
            fanout_key: None,
            fanout_join_for: None,
        }
    }

    fn store_test_plan(engine: &Engine, session: &Session, with_task: bool) {
        let plan = vp_protocol::types::TeamPlan {
            goal: "tool surface plan".to_string(),
            departments: vec![vp_protocol::types::PlanDepartment {
                name: "implementation".to_string(),
                manager_title: "Implementation".to_string(),
                profile: "coding".to_string(),
                objective: "implement the task".to_string(),
                token_budget: None,
                cost_budget_usd: None,
            }],
            tasks: if with_task {
                vec![test_plan_task()]
            } else {
                Vec::new()
            },
        };
        engine
            .store()
            .set_team_plan(&session.id, &serde_json::to_string(&plan).unwrap())
            .unwrap();
    }

    fn assert_no_duplicate_tools(bundle: &crate::tool_bundle::FrozenToolBundle) {
        let mut names = bundle
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>();
        names.sort_unstable();
        let unique = names
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(names.len(), unique.len(), "duplicate advertised tools");
    }

    #[tokio::test]
    async fn auto_leader_uses_read_only_orchestrator_surface() {
        let (_data, _repo, engine, project) = fixture().await;
        let session = auto_session(&engine, &project.id, true).await;
        store_test_plan(&engine, &session, true);
        let spec = preview_spec(AgentRole::Leader, AgentProfile::Coding, None);
        let surface = resolve_tool_surface(&engine, &session, &spec).await;
        assert_eq!(
            surface.mode,
            crate::tool_bundle::ToolBundleMode::LeaderOrchestrator
        );
        assert_eq!(surface.reason, "auto_adaptive_leader_orchestrator");

        let config = test_config(&engine);
        let frozen = frozen_tool_bundle_with_surface(&config, &spec, &[], surface);
        assert_eq!(
            frozen.selection.kind,
            crate::tool_bundle::ToolBundleKind::LeaderOrchestrator
        );
        for expected in [
            "read_file",
            "grep",
            "submit_team_plan",
            "plan_fanout",
            "run_team_plan",
            "delegate",
            "tool_search",
        ] {
            assert!(frozen.contains(expected), "missing {expected}");
        }
        for absent in [
            "shell",
            "write_file",
            "edit_file",
            "apply_patch",
            "run_script",
            "computer",
            "browser",
            "mcp",
        ] {
            assert!(!frozen.contains(absent), "unexpected {absent}");
        }
        assert_no_duplicate_tools(&frozen);
    }

    #[tokio::test]
    async fn auto_leader_without_a_plan_keeps_the_standard_coding_surface() {
        let (_data, _repo, engine, project) = fixture().await;
        let session = auto_session(&engine, &project.id, true).await;
        let spec = preview_spec(AgentRole::Leader, AgentProfile::Coding, None);
        let surface = resolve_tool_surface(&engine, &session, &spec).await;
        assert_eq!(surface.mode, crate::tool_bundle::ToolBundleMode::Standard);
        assert_eq!(surface.reason, "auto_leader_no_plan_standard");
        let config = test_config(&engine);
        let frozen = frozen_tool_bundle_with_surface(&config, &spec, &[], surface);
        assert!(frozen.contains("shell"));
        assert!(frozen.contains("write_file"));
        assert!(frozen.contains("apply_patch"));

        store_test_plan(&engine, &session, false);
        let surface = resolve_tool_surface(&engine, &session, &spec).await;
        assert_eq!(surface.mode, crate::tool_bundle::ToolBundleMode::Standard);
        assert_eq!(surface.reason, "auto_leader_no_plan_standard");

        // Replacing the empty plan with a one-task plan selects the read-only
        // orchestrator surface.
        store_test_plan(&engine, &session, true);
        let surface = resolve_tool_surface(&engine, &session, &spec).await;
        assert_eq!(
            surface.mode,
            crate::tool_bundle::ToolBundleMode::LeaderOrchestrator
        );
        assert_eq!(surface.reason, "auto_adaptive_leader_orchestrator");
    }

    #[tokio::test]
    async fn fixed_leader_keeps_the_standard_surface() {
        let (_data, _repo, engine, project) = fixture().await;
        let session = fixed_session(&engine, &project.id).await;
        let spec = preview_spec(AgentRole::Leader, AgentProfile::Coding, None);
        let surface = resolve_tool_surface(&engine, &session, &spec).await;
        assert_eq!(surface.mode, crate::tool_bundle::ToolBundleMode::Standard);
        let expected = crate::tool_bundle::ToolCapabilities {
            experimental_tools_enabled: false,
            ..Default::default()
        };
        assert_eq!(surface.capabilities, expected);
        assert_eq!(surface.reason, "fixed_standard");

        let config = test_config(&engine);
        let frozen = frozen_tool_bundle_with_surface(&config, &spec, &[], surface);
        assert_eq!(
            frozen.selection.kind,
            crate::tool_bundle::ToolBundleKind::Leader
        );
        for expected in ["shell", "write_file", "apply_patch", "browser"] {
            assert!(frozen.contains(expected), "missing {expected}");
        }
        // Unsandboxed native execution is opted in per project, not implied by
        // a fixed/unlimited budget mode.
        assert!(!frozen.contains("computer"));
        assert!(!frozen.contains("run_script"));
        assert_no_duplicate_tools(&frozen);
    }

    #[tokio::test]
    async fn experimental_tools_require_an_explicit_project_opt_in() {
        let (_data, _repo, engine, project) = fixture().await;
        let session = fixed_session(&engine, &project.id).await;
        let spec = preview_spec(AgentRole::Leader, AgentProfile::Coding, None);
        let hidden = resolve_tool_surface(&engine, &session, &spec).await;
        let config = test_config(&engine);
        let hidden = frozen_tool_bundle_with_surface(&config, &spec, &[], hidden);
        assert!(!hidden.contains("computer"));
        assert!(!hidden.contains("run_script"));

        let mut policy = engine
            .get_project_run_policy(&project.id)
            .await
            .unwrap()
            .policy;
        policy.experimental_tools = true;
        engine
            .set_project_run_policy(vp_protocol::types::SetProjectRunPolicyParams {
                project_id: project.id.clone(),
                policy,
            })
            .await
            .unwrap();
        let shown = resolve_tool_surface(&engine, &session, &spec).await;
        let shown = frozen_tool_bundle_with_surface(&config, &spec, &[], shown);
        assert!(shown.contains("computer"));
        assert!(shown.contains("run_script"));
    }

    #[tokio::test]
    async fn auto_without_auto_tool_bundle_is_explicitly_standard() {
        let (_data, _repo, engine, project) = fixture().await;
        let session = auto_session(&engine, &project.id, false).await;
        let spec = preview_spec(AgentRole::Leader, AgentProfile::Generic, None);
        let surface = resolve_tool_surface(&engine, &session, &spec).await;
        assert_eq!(surface.mode, crate::tool_bundle::ToolBundleMode::Standard);
        let expected = crate::tool_bundle::ToolCapabilities {
            experimental_tools_enabled: false,
            ..Default::default()
        };
        assert_eq!(surface.capabilities, expected);
        assert_eq!(surface.reason, "auto_tool_bundle_disabled_standard");
    }

    #[tokio::test]
    async fn auto_manager_stays_standard_with_probed_capabilities() {
        let (_data, _repo, engine, project) = fixture().await;
        let session = auto_session(&engine, &project.id, true).await;
        let spec = preview_spec(AgentRole::Manager, AgentProfile::Generic, None);
        let surface = resolve_tool_surface(&engine, &session, &spec).await;
        assert_eq!(surface.mode, crate::tool_bundle::ToolBundleMode::Standard);
        assert_eq!(surface.reason, "auto_adaptive_role_standard");
        // No MCP servers, remote host, or media helpers were configured in the
        // fixture, so the probe reports those dimensions absent.
        assert!(!surface.capabilities.mcp_configured);
        assert!(!surface.capabilities.remote_host_configured);
    }

    #[tokio::test]
    async fn absent_capabilities_remove_conditional_tools() {
        let (_data, _repo, engine, project) = fixture().await;
        let config = test_config(&engine);
        let none = crate::tool_bundle::ToolCapabilities::none();
        for tool in [
            "mcp",
            "remote_read",
            "remote_exec",
            "archive_list",
            "archive_extract",
            "media_info",
            "media_transcode",
            "browser",
            "computer",
            "web_search",
            "lsp_query",
        ] {
            assert!(!none.allows_tool(tool), "{tool} should be gated off");
        }

        let surface = ToolSurface::standard_with(none, "test_none");
        let verification = preview_spec(AgentRole::Verifier, AgentProfile::Verification, None);
        let frozen = frozen_tool_bundle_with_surface(&config, &verification, &[], surface);
        for absent in ["archive_list", "media_info", "mcp", "lsp_query"] {
            assert!(!frozen.contains(absent), "unexpected {absent}");
        }

        let research = preview_spec(AgentRole::Worker, AgentProfile::Research, None);
        let frozen = frozen_tool_bundle_with_surface(&config, &research, &[], surface);
        for absent in ["archive_list", "media_info", "web_search"] {
            assert!(!frozen.contains(absent), "unexpected {absent}");
        }

        let leader = preview_spec(AgentRole::Leader, AgentProfile::Coding, None);
        let frozen = frozen_tool_bundle_with_surface(&config, &leader, &[], surface);
        for absent in ["mcp", "browser", "computer", "lsp_query"] {
            assert!(!frozen.contains(absent), "unexpected {absent}");
        }
        assert!(!project.id.is_empty());
        assert!(!engine.store().data_dir().as_os_str().is_empty());
    }

    #[tokio::test]
    async fn prompt_cache_and_compaction_share_the_run_surface_and_tools_hash() {
        let (_data, _repo, engine, project) = fixture().await;
        // Keep this fixture focused on tools/sections, not contract derivation.
        engine
            .set_contract_policy(
                &project.id,
                vp_protocol::types::ContractPolicy {
                    enabled: false,
                    ..vp_protocol::types::ContractPolicy::default()
                },
            )
            .await
            .unwrap();
        let session = auto_session(&engine, &project.id, true).await;
        store_test_plan(&engine, &session, true);
        let config = test_config(&engine);

        // Manual compaction/checkpoints use `build_session_prompt_context`.
        // Derive its exact Leader spec first, then run the live prompt path with
        // that same spec so this test compares the shared surface, not two
        // differently constructed preview specs.
        let context = build_session_prompt_context(
            &engine,
            &config,
            &session,
            &project,
            InstructionBuildMode::Preview,
        )
        .await
        .unwrap();
        let spec = context.spec.clone();

        let live = build_prompt_and_bundle(
            &engine,
            &config,
            &project,
            &session,
            &spec,
            None,
            &session.goal,
            true,
            InstructionBuildMode::Preview,
            None,
            None,
        )
        .await
        .unwrap();
        // Cache warm/plan omit memory; tail memory must not move the prefix.
        let cache = build_prompt_and_bundle(
            &engine,
            &config,
            &project,
            &session,
            &spec,
            None,
            &session.goal,
            false,
            InstructionBuildMode::Preview,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(live.surface, cache.surface);
        assert_eq!(
            live.frozen_bundle.tools_hash,
            cache.frozen_bundle.tools_hash
        );
        let model = model_for(&config, AgentRole::Leader);
        let live_hashes = live.sections.hashes(&model, &live.frozen_bundle.tools);
        let cache_hashes = cache.sections.hashes(&model, &cache.frozen_bundle.tools);
        assert_eq!(live_hashes.prefix_hash, cache_hashes.prefix_hash);
        assert_eq!(live_hashes.tools_hash, cache_hashes.tools_hash);
        assert_eq!(
            live_hashes.tools_hash,
            crate::tool_bundle::canonical_tools_hash(&live.frozen_bundle.tools)
        );
        assert_eq!(
            live.frozen_bundle.selection.kind,
            crate::tool_bundle::ToolBundleKind::LeaderOrchestrator
        );

        assert_eq!(context.tool_surface, live.surface);
        assert_eq!(
            context.tool_bundle_kind,
            crate::tool_bundle::ToolBundleKind::LeaderOrchestrator
        );
        assert_eq!(context.tools_hash, live_hashes.tools_hash);
        assert_eq!(context.tool_count, live.frozen_bundle.tool_count());
        assert_eq!(context.prefix_hash, live_hashes.prefix_hash);
        assert_no_duplicate_tools(&live.frozen_bundle);
    }

    #[test]
    fn capability_probes_are_deterministic_and_permissive() {
        assert!(gui_tool_available_from("browser", |_| None));
        assert!(!gui_tool_available_from("browser", |name| {
            (name == "VERLINPARK_BROWSER_TOOLS").then(|| "0".to_string())
        }));
        assert!(!gui_tool_available_from("computer", |name| {
            (name == "VERLINPARK_DISABLE_COMPUTER").then(|| "off".to_string())
        }));
        assert!(!archive_media_available_from(
            &crate::tooling::media::MediaTools::with_programs(None, None, None)
        ));
        assert!(archive_media_available_from(
            &crate::tooling::media::MediaTools::with_programs(
                Some(PathBuf::from("/usr/bin/ffprobe")),
                None,
                None,
            )
        ));
        assert!(!web_search_configured_from(|_| None));
        assert!(!web_search_configured_from(|name| {
            (name == "VERLINPARK_SEARCH_PROVIDER").then(|| "searxng".to_string())
        }));
        assert!(web_search_configured_from(|name| match name {
            "VERLINPARK_SEARCH_PROVIDER" => Some("searxng".to_string()),
            "VERLINPARK_SEARCH_ENDPOINT" => Some("https://search.invalid".to_string()),
            _ => None,
        }));
        assert!(web_search_configured_from(|name| match name {
            "VERLINPARK_SEARCH_PROVIDER" => Some("brave".to_string()),
            "VERLINPARK_SEARCH_API_KEY" => Some("test-key".to_string()),
            _ => None,
        }));
    }
}
