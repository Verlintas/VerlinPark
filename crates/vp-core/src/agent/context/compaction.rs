use super::*;

pub(in crate::agent) const COMPACTION_SYSTEM_PROMPT: &str = "You are compacting an AI coding agent conversation. \
Summarize the transcript so another agent can continue without the full history. Preserve: \
the user's goal and constraints, decisions and their reasons, files and paths changed or inspected, \
important tool results and test outcomes, open tasks and blockers, and exact identifiers or commands \
that would be costly to rediscover. Be concise and factual. Do not invent work, results, or files. \
Return only the summary text.";

/// Bound one rendered transcript chunk so its estimated token count never
/// exceeds `max_tokens` (the budget can be tiny in tests or on small model
/// windows). Walks UTF-8 boundaries only.
fn bound_transcript_part(part: String, max_tokens: u64) -> String {
    if max_tokens == 0 {
        return String::new();
    }
    if estimate_context_tokens(&part) <= max_tokens {
        return part;
    }
    let chars = part.chars().collect::<Vec<_>>();
    let suffix = "… [truncated]";
    let use_suffix = estimate_context_tokens(suffix) < max_tokens;
    let fitted = |count: usize| -> String {
        let prefix = chars[..count].iter().collect::<String>();
        if use_suffix {
            format!("{prefix}{suffix}")
        } else {
            prefix
        }
    };
    let mut low = 0usize;
    let mut high = chars.len();
    while low < high {
        let mid = (low + high).div_ceil(2);
        if estimate_context_tokens(&fitted(mid)) <= max_tokens {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    fitted(low)
}

pub(in crate::agent) fn compaction_transcript(messages: &[ChatMessage], max_tokens: u64) -> String {
    const PER_MESSAGE_CHARS: usize = 2_000;
    const PER_TOOL_ARGUMENT_CHARS: usize = 600;
    const MAX_TOOL_CALLS_PER_MESSAGE: usize = 16;
    if max_tokens == 0 {
        return String::new();
    }
    let mut rendered = Vec::new();
    let mut used = 0u64;
    let mut omitted = false;
    // Keep the most recent (most relevant) summarized messages when the
    // transcript would not fit the summarizer's own context window. Tool-call
    // arguments are bounded per call as well as by the total budget so a huge
    // write_file payload cannot blow the summarizer context.
    for message in messages.iter().rev() {
        let mut part = String::new();
        part.push_str(&message.role);
        part.push_str(": ");
        part.push_str(&truncate_to(&message.content, PER_MESSAGE_CHARS));
        part.push('\n');
        if let Some(tool_calls) = &message.tool_calls {
            part.push_str("tool_calls:\n");
            for (index, call) in tool_calls
                .iter()
                .take(MAX_TOOL_CALLS_PER_MESSAGE)
                .enumerate()
            {
                part.push_str(&format!(
                    "- #{} {} id={} args={}\n",
                    index,
                    call.name,
                    truncate_to(&call.id, 120),
                    truncate_to(&call.arguments, PER_TOOL_ARGUMENT_CHARS)
                ));
            }
            if tool_calls.len() > MAX_TOOL_CALLS_PER_MESSAGE {
                part.push_str(&format!(
                    "… {} more tool calls omitted\n",
                    tool_calls.len() - MAX_TOOL_CALLS_PER_MESSAGE
                ));
            }
        }
        if let Some(tool_call_id) = &message.tool_call_id {
            part.push_str("tool_call_id: ");
            part.push_str(&truncate_to(tool_call_id, 120));
            part.push('\n');
        }
        // Reserve room for the omission banner once at least one message was
        // kept. The first (newest) message is also bounded, never unbounded.
        let banner_tokens =
            estimate_context_tokens("… older messages omitted at the compaction limit …\n");
        let remaining = if rendered.is_empty() {
            max_tokens
        } else {
            max_tokens
                .saturating_sub(used)
                .saturating_sub(banner_tokens)
        };
        let tokens = estimate_context_tokens(&part);
        if tokens > remaining {
            if rendered.is_empty() {
                rendered.push(bound_transcript_part(part, remaining));
                used = estimate_context_tokens(&rendered[0]);
            } else if remaining > 0 {
                part = bound_transcript_part(part, remaining);
                rendered.push(part);
                omitted = true;
                // Older messages may still be smaller; the per-part budget is
                // capped by remaining so stop after filling the window.
                break;
            } else {
                omitted = true;
                break;
            }
        } else {
            used = used.saturating_add(tokens);
            rendered.push(part);
        }
    }
    rendered.reverse();
    let mut transcript = String::new();
    if omitted {
        transcript.push_str("… older messages omitted at the compaction limit …\n");
    }
    transcript.extend(rendered);
    // Final safety clamp for tiny budgets where the banner itself consumed
    // part of the estimate.
    if estimate_context_tokens(&transcript) > max_tokens {
        transcript = bound_transcript_part(transcript, max_tokens);
    }
    transcript
}

pub(in crate::agent) struct CompactionCompletion {
    text: String,
    usage: TokenUsage,
    error: Option<anyhow::Error>,
    cancelled: bool,
    preempted: bool,
    stream_started: bool,
}

pub(in crate::agent) async fn collect_compaction_completion(
    provider: &dyn Provider,
    request: &ChatRequest,
    idle_timeout: Duration,
    control: &RunControl,
) -> CompactionCompletion {
    let mut completion = CompactionCompletion {
        text: String::new(),
        usage: TokenUsage::default(),
        error: None,
        cancelled: false,
        preempted: false,
        stream_started: false,
    };
    let preempt = control.preempt.clone();
    preempt.set_phase(crate::preemption::Phase::Provider, None);
    let mut cancel_rx = control.subscribe();
    if *cancel_rx.borrow() || control.is_cancelled() {
        completion.cancelled = true;
        return completion;
    }
    if preempt.is_preempted() {
        completion.preempted = true;
        return completion;
    }
    let setup = tokio::select! {
        changed = cancel_rx.changed() => {
            let _ = changed;
            completion.cancelled = *cancel_rx.borrow() || control.is_cancelled();
            if !completion.cancelled {
                completion.error = Some(anyhow!("context compaction stream closed before start"));
            }
            return completion;
        }
        _ = preempt.cancelled() => {
            completion.preempted = true;
            return completion;
        }
        result = tokio::time::timeout(
            idle_timeout,
            provider.stream_chat_preemptible(request.clone(), Some(preempt.clone())),
        ) => result,
    };
    let mut stream = match setup {
        Ok(Ok(stream)) => {
            completion.stream_started = true;
            stream
        }
        Ok(Err(error)) => {
            if error.is_preempted() {
                completion.preempted = true;
            } else {
                completion.error =
                    Some(anyhow!(error).context("starting context compaction stream"));
            }
            return completion;
        }
        Err(_) => {
            completion.error = Some(anyhow!(
                "context compaction stream was idle for {}s",
                idle_timeout.as_secs()
            ));
            return completion;
        }
    };
    const MAX_COMPACTION_TEXT_BYTES: usize = 32_768;
    const MAX_COMPACTION_EVENTS: usize = 16_384;
    let mut capped = false;
    let mut event_count = 0usize;
    loop {
        if *cancel_rx.borrow() || control.is_cancelled() {
            completion.cancelled = true;
            break;
        }
        if preempt.is_preempted() {
            completion.preempted = true;
            break;
        }
        if event_count >= MAX_COMPACTION_EVENTS {
            break;
        }
        event_count = event_count.saturating_add(1);
        let item = tokio::select! {
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() || control.is_cancelled() {
                    completion.cancelled = true;
                    break;
                }
                continue;
            }
            _ = preempt.cancelled() => {
                completion.preempted = true;
                break;
            }
            item = tokio::time::timeout(idle_timeout, stream.next()) => match item {
                Ok(item) => item,
                Err(_) => {
                    completion.error = Some(anyhow!(
                        "context compaction stream was idle for {}s",
                        idle_timeout.as_secs()
                    ));
                    break;
                }
            },
        };
        let Some(item) = item else {
            break;
        };
        match item {
            Ok(StreamEvent::TextDelta(delta)) => {
                if !capped {
                    let remaining = MAX_COMPACTION_TEXT_BYTES.saturating_sub(completion.text.len());
                    if delta.len() <= remaining {
                        completion.text.push_str(&delta);
                    } else {
                        let mut end = remaining.min(delta.len());
                        while end > 0 && !delta.is_char_boundary(end) {
                            end -= 1;
                        }
                        completion.text.push_str(&delta[..end]);
                    }
                    if completion.text.len() >= MAX_COMPACTION_TEXT_BYTES {
                        capped = true;
                    }
                }
                // Continue draining after the cap so provider usage/Done still
                // reaches the usage ledger; text is not stored past the bound.
            }
            Ok(StreamEvent::Usage {
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens,
            }) => {
                completion.usage.add(
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                );
            }
            Ok(StreamEvent::ToolCall(_)) | Ok(StreamEvent::Done) => {}
            Err(error) => {
                completion.error = Some(anyhow!(error).context("context compaction stream failed"));
                break;
            }
        }
    }
    completion
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::agent) struct PreparedSummaryKey {
    pub(in crate::agent) provider: String,
    pub(in crate::agent) model: String,
    pub(in crate::agent) prefix_hash: String,
    pub(in crate::agent) plan_revision: u32,
    pub(in crate::agent) cut: usize,
    pub(in crate::agent) cursor_hash: String,
}

impl PreparedSummaryKey {
    pub(in crate::agent) fn stable_id(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}",
            self.provider,
            self.model,
            self.prefix_hash,
            self.plan_revision,
            self.cut,
            self.cursor_hash
        )
    }
}

#[derive(Clone)]
pub(in crate::agent) struct PreparedSummary {
    pub(in crate::agent) key: PreparedSummaryKey,
    pub(in crate::agent) summary: String,
    pub(in crate::agent) input_tokens: u64,
    pub(in crate::agent) output_tokens: u64,
    pub(in crate::agent) estimated_usage: bool,
}

#[derive(Default)]
pub(in crate::agent) struct CompactionRuntime {
    pub(in crate::agent) prepared: Option<PreparedSummary>,
    pub(in crate::agent) failed_prepare_keys: HashSet<String>,
}

impl CompactionRuntime {
    /// Remove and return the prepared summary only when every key component
    /// still matches the live run and the exact message prefix is unchanged.
    pub(in crate::agent) fn take_reusable(
        &mut self,
        config: &AgentConfig,
        spec: &AgentSpec,
        prefix_hash: &str,
        plan_revision: u32,
        conversation: &[ChatMessage],
    ) -> (Option<PreparedSummary>, bool) {
        let was_present = self.prepared.is_some();
        match self.prepared.take() {
            Some(prepared)
                if prepared.key.provider == config.provider_name
                    && prepared.key.model == model_for(config, spec.role)
                    && prepared.key.prefix_hash == prefix_hash
                    && prepared.key.plan_revision == plan_revision
                    && prepared.key.cut <= conversation.len()
                    && message_cursor_hash(conversation, prepared.key.cut)
                        == prepared.key.cursor_hash =>
            {
                (Some(prepared), true)
            }
            Some(_) => (None, was_present),
            None => (None, false),
        }
    }
}

pub(in crate::agent) fn prepared_summary_key(
    config: &AgentConfig,
    spec: &AgentSpec,
    prefix_hash: &str,
    plan_revision: u32,
    conversation: &[ChatMessage],
    cut: usize,
) -> PreparedSummaryKey {
    PreparedSummaryKey {
        provider: config.provider_name.clone(),
        model: model_for(config, spec.role),
        prefix_hash: prefix_hash.to_string(),
        plan_revision,
        cut,
        cursor_hash: message_cursor_hash(conversation, cut),
    }
}

pub(in crate::agent) struct SummaryCall {
    pub(in crate::agent) summary: String,
    pub(in crate::agent) input_tokens: u64,
    pub(in crate::agent) output_tokens: u64,
    pub(in crate::agent) estimated: bool,
}

/// Run exactly one summarizer call under the session budget. `Ok(None)` means
/// a token/cost reservation could not be granted or the provider returned an
/// empty summary; the caller falls back to a rolling trim. This never starts a
/// second agent run.
#[allow(clippy::too_many_arguments)]
pub(in crate::agent) async fn run_compaction_summary(
    engine: &Engine,
    config: &AgentConfig,
    session: &Session,
    spec: &AgentSpec,
    budget: &SessionBudget,
    control: &RunControl,
    transcript: String,
) -> Result<Option<SummaryCall>> {
    if transcript.trim().is_empty() {
        return Ok(None);
    }
    let request = ChatRequest {
        model: model_for(config, spec.role),
        messages: vec![ChatMessage::user(transcript)],
        system: Some(COMPACTION_SYSTEM_PROMPT.to_string()),
        system_stable_prefix: Some(COMPACTION_SYSTEM_PROMPT.to_string()),
        system_sections: Vec::new(),
        tail_sections: Vec::new(),
        cache: None,
        max_tokens: Some(1024),
        temperature: Some(0.2),
        tools: Vec::new(),
    };
    let prices = role_prices(config, spec.role);
    let estimate_input = estimate_request_tokens(&request);
    let reserve_tokens = !budget.is_unlimited() && budget.token_limit().is_some();
    let token_reservation = if reserve_tokens {
        match budget.reserve_tokens(estimate_input.saturating_add(1024)) {
            Some(reservation) => Some(reservation),
            None => return Ok(None),
        }
    } else {
        None
    };
    // Cost is reserved with the same conservative input-side pricing as the
    // run loop. A cost cap with no headroom falls back to trim without a
    // provider call.
    let cost_reservation = match budget.reserve_cost(estimate_input, 1024, prices) {
        Ok(reservation) => reservation,
        Err(()) => return Ok(None),
    };
    let completion = collect_compaction_completion(
        config.provider.as_ref(),
        &request,
        Duration::from_secs(config.provider_idle_timeout_secs),
        control,
    )
    .await;
    let CompactionCompletion {
        text,
        usage,
        error,
        cancelled,
        preempted,
        stream_started,
    } = completion;
    let summary = text.trim();
    let billable = !usage.is_empty()
        || !summary.is_empty()
        || (stream_started && (error.is_some() || cancelled || preempted));
    if !billable {
        if cancelled {
            anyhow::bail!("context compaction cancelled");
        }
        if preempted {
            anyhow::bail!("context compaction preempted during provider stream");
        }
        if let Some(error) = error {
            return Err(error);
        }
        return Ok(None);
    }
    let (input_tokens, output_tokens, cache_read, cache_write, estimated_usage) =
        if !usage.is_empty() {
            (
                usage.input,
                usage.output,
                usage.cache_read,
                usage.cache_write,
                false,
            )
        } else {
            (estimate_input, estimate_text_tokens(summary), 0, 0, true)
        };
    let cost = usage_cost(input_tokens, output_tokens, cache_read, cache_write, prices);
    engine
        .record_agent_usage_with_cache(
            &session.id,
            &spec.id,
            &spec.name,
            "compaction",
            spec.task_id.clone(),
            spec.department.clone(),
            &request.model,
            input_tokens,
            output_tokens,
            cache_read,
            cache_write,
            estimated_usage,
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
        anyhow::bail!("context compaction cancelled");
    }
    if preempted {
        anyhow::bail!("context compaction preempted during provider stream");
    }
    if let Some(error) = error {
        return Err(error);
    }
    if budget_exceeded {
        anyhow::bail!("session budget was exceeded during context compaction");
    }
    if summary.is_empty() {
        return Ok(None);
    }
    Ok(Some(SummaryCall {
        summary: summary.to_string(),
        input_tokens,
        output_tokens,
        estimated: estimated_usage,
    }))
}

/// Keep the active context under the model window. The primary strategy is a
/// persistent summary plus a retained tail. If summarization is unavailable,
/// fails, or the summarized context is still above the hard limit, older
/// messages are dropped at safe user/assistant boundaries as a rolling-window
/// fallback. Original messages remain in SQLite for search and audit.
///
/// A prepared summary is a bounded in-run cache, not a background agent run.
/// It is prepared at `prepare_ratio * compact_threshold`, keyed by provider,
/// model, stable prefix hash, plan revision, and the exact message-prefix
/// cursor. It is reused only if every key component still matches; the swap
/// itself is synchronous.
#[allow(clippy::too_many_arguments)]
pub(in crate::agent) async fn compact_context_if_needed(
    engine: &Engine,
    config: &AgentConfig,
    session: &Session,
    spec: &AgentSpec,
    budget: &SessionBudget,
    control: &RunControl,
    conversation: &mut Vec<ChatMessage>,
    conversation_ids: &mut Vec<Option<String>>,
    compact_threshold: u64,
    hard_limit: u64,
    base_tokens: u64,
    calibration: f64,
    force: bool,
    prefix_hash: &str,
    prepare_ratio: f64,
    runtime: &mut CompactionRuntime,
    strategy: ContextStrategy,
) -> Result<bool> {
    let current_cache_epoch = engine
        .latest_event_of_kind(&session.id, "context.prompt_prefix")
        .await?
        .and_then(|event| crate::cache_epoch::CacheEpoch::from_event_payload(&event.payload))
        .map(|epoch| epoch.hash);
    compact_context_if_needed_with_epoch(
        engine,
        config,
        session,
        spec,
        budget,
        control,
        conversation,
        conversation_ids,
        compact_threshold,
        hard_limit,
        base_tokens,
        calibration,
        force,
        prefix_hash,
        current_cache_epoch.as_deref(),
        current_cache_epoch.as_deref(),
        prepare_ratio,
        runtime,
        strategy,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(in crate::agent) async fn compact_context_if_needed_with_epoch(
    engine: &Engine,
    config: &AgentConfig,
    session: &Session,
    spec: &AgentSpec,
    budget: &SessionBudget,
    control: &RunControl,
    conversation: &mut Vec<ChatMessage>,
    conversation_ids: &mut Vec<Option<String>>,
    compact_threshold: u64,
    hard_limit: u64,
    base_tokens: u64,
    calibration: f64,
    force: bool,
    prefix_hash: &str,
    prior_cache_epoch: Option<&str>,
    current_cache_epoch: Option<&str>,
    prepare_ratio: f64,
    runtime: &mut CompactionRuntime,
    strategy: ContextStrategy,
) -> Result<bool> {
    let started = Instant::now();
    if budget.exhausted() {
        return Ok(false);
    }
    if !force && compact_threshold == 0 && hard_limit == u64::MAX {
        return Ok(false);
    }
    let keep_messages = config.compact_keep_messages.max(2);
    let keep_tokens = config.compact_keep_tokens;
    if conversation.len() <= keep_messages {
        return Ok(false);
    }
    // Thresholds and the hard limit describe the whole active request, so the
    // comparison must include the system prompt and tool schemas too.
    let estimated_before = calibrate_context_tokens(
        estimate_messages_tokens(conversation).saturating_add(base_tokens),
        calibration,
    );
    let triggered = match strategy {
        ContextStrategy::Summarize => {
            estimated_before >= compact_threshold || estimated_before > hard_limit
        }
        ContextStrategy::Trim => estimated_before > hard_limit,
    };
    let prepare_threshold = if compact_threshold > 0 {
        (compact_threshold as f64 * prepare_ratio.clamp(0.3, 0.95)).round() as u64
    } else {
        0
    };
    if !force && !triggered {
        if strategy == ContextStrategy::Summarize
            && prepare_threshold > 0
            && estimated_before >= prepare_threshold
            && let Some(cut) =
                safe_context_cut_with_tokens(conversation, keep_messages, keep_tokens, 0)
        {
            let state = load_compaction_structured_state(engine, session, spec).await;
            let key = prepared_summary_key(
                config,
                spec,
                prefix_hash,
                state.plan_revision,
                conversation,
                cut,
            );
            let already_valid = runtime
                .prepared
                .as_ref()
                .is_some_and(|prepared| prepared.key == key);
            if !already_valid
                && !runtime.failed_prepare_keys.contains(&key.stable_id())
                && !runtime
                    .failed_prepare_keys
                    .contains(&format!("sync:{}", key.stable_id()))
                && !runtime.failed_prepare_keys.contains("sync-summary-failed")
            {
                let transcript = compaction_transcript(
                    &conversation[..cut],
                    compaction_transcript_budget(config, spec, calibration),
                );
                match run_compaction_summary(
                    engine, config, session, spec, budget, control, transcript,
                )
                .await
                {
                    Ok(Some(call)) => {
                        runtime.prepared = Some(PreparedSummary {
                            key: key.clone(),
                            summary: call.summary,
                            input_tokens: call.input_tokens,
                            output_tokens: call.output_tokens,
                            estimated_usage: call.estimated,
                        });
                        emit(
                            engine,
                            &session.id,
                            spec,
                            "context.compaction_prepared",
                            serde_json::json!({
                                "cut_messages": cut,
                                "plan_revision": key.plan_revision,
                                "model": key.model,
                                "prefix_hash": key.prefix_hash,
                                "cursor_hash": key.cursor_hash,
                                "compaction_threshold": compact_threshold,
                                "prepare_threshold": prepare_threshold,
                                "input_tokens": call.input_tokens,
                                "output_tokens": call.output_tokens,
                                "estimated": call.estimated,
                            }),
                        )
                        .await?;
                    }
                    Ok(None) => {
                        runtime.failed_prepare_keys.insert(key.stable_id());
                    }
                    Err(error) => {
                        runtime.failed_prepare_keys.insert(key.stable_id());
                        emit(
                            engine,
                            &session.id,
                            spec,
                            "context.compaction_prepare_failed",
                            serde_json::json!({
                                "cut_messages": cut,
                                "error": truncate(&format!("{error:#}")),
                            }),
                        )
                        .await?;
                    }
                }
            }
        }
        return Ok(false);
    }

    // Only a real compaction needs the project cache policy and the
    // pre-compaction generation. Keeping the lookup here avoids a database
    // query on every below-threshold turn.
    let cache_policy = engine
        .get_cache_policy(&session.project_id)
        .await
        .unwrap_or_default();
    let cache_generation_before =
        crate::prompt_cache::conversation_generation(prefix_hash, conversation);
    // The stable epoch is recorded, not recomputed: a mid-run compaction must
    // not silently re-derive an identity from changed in-memory state. A
    // manual compaction on a session with no prefix event records `None`
    // rather than inventing an epoch.
    let cache_epoch_before = prior_cache_epoch
        .or(current_cache_epoch)
        .filter(|value| crate::cache_epoch::is_cache_epoch(value))
        .map(str::to_string);
    let cache_epoch_after = current_cache_epoch
        .or(cache_epoch_before.as_deref())
        .filter(|value| crate::cache_epoch::is_cache_epoch(value))
        .map(str::to_string);
    let cache_epoch_recorded = cache_epoch_before.is_some() && cache_epoch_after.is_some();
    let cache_epoch_changed = cache_epoch_before != cache_epoch_after;
    let conversation_tokens_before_cache = estimate_messages_tokens(conversation);
    let state = load_compaction_structured_state(engine, session, spec).await;
    // Work on private copies: the live conversation must not be mutated
    // unless a real `context.compacted` boundary is committed (or, for a
    // child/ephemeral run, until the in-memory result is final). Early
    // no-op returns therefore leave the caller's conversation byte-identical.
    let mut working = conversation.clone();
    let mut working_ids = conversation_ids.clone();
    if working_ids.len() < working.len() {
        working_ids.resize(working.len(), None);
    } else if working_ids.len() > working.len() {
        working_ids.truncate(working.len());
    }
    let mut estimated = estimated_before;
    let mut summarized_messages = 0usize;
    let mut dropped_messages = 0usize;
    // Identify a loaded compaction summary/structured-state block by an
    // explicit marker plus a synthetic (`None`) id, never by raw content alone
    // or by the first id being None (a child objective is also `None`).
    let first_id_is_none = working_ids.first().is_some_and(Option::is_none);
    let first_content = working
        .first()
        .map(|message| message.content.clone())
        .unwrap_or_default();
    let first_is_model_summary = first_id_is_none
        && first_content.starts_with("Earlier conversation summary")
        && (first_content.starts_with("Earlier conversation summary (auto-compacted from")
            || first_content.contains(STRUCTURED_STATE_START));
    let first_is_state_block =
        first_id_is_none && first_content.starts_with(STRUCTURED_STATE_START);
    let mut has_model_summary = first_is_model_summary;
    let mut summary_text = if first_is_model_summary || first_is_state_block {
        Some(first_content)
    } else {
        None
    };
    let mut through_id: Option<String> = None;
    let mut usage_tokens = (0u64, 0u64);
    let mut usage_estimated = true;
    let mut background_reuse = false;
    let mut fallback_to_sync = false;
    let mut sync_summary_failed = false;

    if strategy == ContextStrategy::Summarize
        && (force || (compact_threshold > 0 && estimated >= compact_threshold))
    {
        // A prepared summary covers a fixed prefix. Newer messages appended
        // after it stay in the retained tail, so reuse does not require the
        // current ideal cut to equal the prepared cut.
        let (prepared, had_prepared) =
            runtime.take_reusable(config, spec, prefix_hash, state.plan_revision, &working);
        let cut = prepared
            .as_ref()
            .map(|prepared| prepared.key.cut)
            .or_else(|| safe_context_cut_with_tokens(&working, keep_messages, keep_tokens, 0));
        fallback_to_sync = had_prepared && prepared.is_none();
        if let Some(cut) = cut {
            let through = working_ids.get(cut.saturating_sub(1)).cloned().flatten();
            let state_block = render_structured_state(&state);
            let mut model_summary: Option<String> = None;
            let mut call_usage = None;
            if let Some(prepared) = prepared {
                model_summary = Some(prepared.summary);
                call_usage = Some((
                    prepared.input_tokens,
                    prepared.output_tokens,
                    prepared.estimated_usage,
                ));
                background_reuse = true;
            } else {
                let key = prepared_summary_key(
                    config,
                    spec,
                    prefix_hash,
                    state.plan_revision,
                    &working,
                    cut,
                );
                let sync_failure_key = format!("sync:{}", key.stable_id());
                if runtime.failed_prepare_keys.contains(&sync_failure_key)
                    || runtime.failed_prepare_keys.contains("sync-summary-failed")
                {
                    sync_summary_failed = true;
                } else {
                    let transcript = compaction_transcript(
                        &working[..cut],
                        compaction_transcript_budget(config, spec, calibration),
                    );
                    match run_compaction_summary(
                        engine, config, session, spec, budget, control, transcript,
                    )
                    .await
                    {
                        Ok(Some(call)) => {
                            model_summary = Some(call.summary);
                            call_usage =
                                Some((call.input_tokens, call.output_tokens, call.estimated));
                        }
                        Ok(None) => {
                            runtime.failed_prepare_keys.insert(sync_failure_key.clone());
                            runtime
                                .failed_prepare_keys
                                .insert("sync-summary-failed".to_string());
                            sync_summary_failed = true;
                            if let Err(error) = emit(
                                engine,
                                &session.id,
                                spec,
                                "context.compact_failed",
                                serde_json::json!({
                                    "error": "summarizer returned an empty summary or no reservation",
                                }),
                            )
                            .await
                            {
                                tracing::warn!(%error, "could not persist empty summary fallback telemetry");
                            }
                        }
                        Err(error) => {
                            runtime.failed_prepare_keys.insert(sync_failure_key.clone());
                            runtime
                                .failed_prepare_keys
                                .insert("sync-summary-failed".to_string());
                            sync_summary_failed = true;
                            if let Err(emit_error) = emit(
                                engine,
                                &session.id,
                                spec,
                                "context.compact_failed",
                                serde_json::json!({
                                    "error": truncate(&format!("{error:#}")),
                                }),
                            )
                            .await
                            {
                                tracing::warn!(%emit_error, "could not persist compaction failure telemetry");
                            }
                        }
                    }
                }
            }
            if let Some(model_summary) = model_summary {
                let prefixed = format!(
                    "Earlier conversation summary (auto-compacted from {cut} messages):\n{state_block}\n\n{model_summary}"
                );
                working.drain(..cut);
                working_ids.drain(..cut);
                working.insert(0, ChatMessage::user(prefixed.clone()));
                working_ids.insert(0, None);
                summarized_messages = cut;
                summary_text = Some(prefixed);
                through_id = through;
                has_model_summary = true;
                if let Some((input_tokens, output_tokens, estimated_usage)) = call_usage {
                    usage_tokens = (input_tokens, output_tokens);
                    usage_estimated = estimated_usage;
                }
                estimated = calibrate_context_tokens(
                    estimate_messages_tokens(&working).saturating_add(base_tokens),
                    calibration,
                );
            }
        }
    }

    // Rolling-window fallback. The structured state block is authoritative and
    // is preserved even when summarization failed; a trim-only compaction
    // still carries it at index 0. If threshold-range summarization failed,
    // trim back to the threshold instead of leaving the context unchanged and
    // retrying the summarizer on every turn.
    let threshold_trim_target = if compact_threshold > 0 {
        compact_threshold.min(hard_limit)
    } else {
        hard_limit
    };
    let trim_target = if !has_model_summary && force {
        (hard_limit / 2).max(1_024).min(estimated.saturating_sub(1))
    } else if !has_model_summary && sync_summary_failed {
        threshold_trim_target
    } else {
        hard_limit
    };
    let state_block = render_structured_state(&state);
    // A pathological tiny model window cannot fit the authoritative block and
    // a usable tail. Preserve the block when it fits; otherwise fall back to a
    // pure rolling trim rather than making the request larger than the window.
    let state_can_fit = hard_limit == u64::MAX
        || estimate_context_tokens(&state_block).saturating_add(base_tokens)
            <= hard_limit.saturating_div(2);
    if estimated > trim_target && state_can_fit {
        if let Some(existing) = summary_text.as_mut() {
            *existing = refresh_structured_state(existing, &state_block);
            if let Some(first) = working.first_mut() {
                first.content = existing.clone();
            }
        } else {
            working.insert(0, ChatMessage::user(state_block.clone()));
            working_ids.insert(0, None);
            summary_text = Some(state_block);
        }
        estimated = calibrate_context_tokens(
            estimate_messages_tokens(&working).saturating_add(base_tokens),
            calibration,
        );
    }
    let floor = usize::from(summary_text.is_some());
    let ids_have_stored_messages = working_ids.iter().any(Option::is_some);
    let mut retention = keep_messages;
    loop {
        if estimated <= trim_target {
            break;
        }
        let cut = match safe_context_cut_with_tokens(&working, retention, keep_tokens, floor) {
            Some(cut) => cut,
            None if retention > 2 => {
                retention = 2;
                continue;
            }
            None => break,
        };
        if cut <= floor {
            break;
        }
        let through = working_ids.get(cut - 1).cloned().flatten();
        if ids_have_stored_messages && through.is_none() {
            if retention > 2 {
                retention = 2;
                continue;
            }
            break;
        }
        let removed = cut - floor;
        working.drain(floor..cut);
        working_ids.drain(floor..cut);
        dropped_messages = dropped_messages.saturating_add(removed);
        if through.is_some() {
            through_id = through;
        }
        estimated = calibrate_context_tokens(
            estimate_messages_tokens(&working).saturating_add(base_tokens),
            calibration,
        );
    }

    if summarized_messages == 0 && dropped_messages == 0 {
        return Ok(false);
    }
    // Only a persistent top-level Leader conversation owns the session-global
    // `context.compacted` boundary and its checkpoint. Child/Worker/Manager
    // trims stay in-memory and emit a clearly scoped diagnostic event instead
    // of shadowing the Leader's summary for later resume.
    let persist_boundary = spec.role == AgentRole::Leader && spec.depth == 0;
    let mode = if has_model_summary && summary_text.is_some() {
        "summary"
    } else {
        "trim"
    };
    let kept_messages = working.len();
    let latency_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    let cache_generation_after =
        crate::prompt_cache::conversation_generation(prefix_hash, &working);
    let cache_invalidation_tokens = if cache_policy.compact_aware {
        conversation_tokens_before_cache.saturating_sub(estimate_messages_tokens(&working))
    } else {
        0
    };
    let prices = role_prices(config, spec.role);
    let cache_invalidation_estimated_usd = if cache_policy.compact_aware {
        crate::prompt_cache::round_usd(
            cache_invalidation_tokens as f64 * (prices.input - prices.cache_read).max(0.0)
                / 1_000_000.0,
        )
    } else {
        0.0
    };
    // L4 always accounts for the boundary, even when the legacy
    // `compact_aware` switch is off. The estimate is zero when prices are not
    // configured, and it is explicitly an estimate, not an invoice.
    let invalidated_tokens_all =
        conversation_tokens_before_cache.saturating_sub(estimate_messages_tokens(&working));
    let estimated_lost_cache_read_usd = crate::prompt_cache::round_usd(
        invalidated_tokens_all as f64 * (prices.input - prices.cache_read).max(0.0) / 1_000_000.0,
    );
    if !persist_boundary {
        if let Err(error) = emit(
            engine,
            &session.id,
            spec,
            "context.compaction",
            serde_json::json!({
                "scope": "agent",
                "persistent": false,
                "mode": mode,
                "latency_ms": latency_ms,
                "estimated_tokens_before": estimated_before,
                "estimated_tokens_after": estimated,
                "summarized_messages": summarized_messages,
                "dropped_messages": dropped_messages,
                "kept_messages": kept_messages,
                "threshold_tokens": compact_threshold,
                "hard_limit_tokens": hard_limit,
                "input_tokens": usage_tokens.0,
                "output_tokens": usage_tokens.1,
                "estimated": usage_estimated,
                "background_reuse": background_reuse,
                "fallback_to_sync": fallback_to_sync,
                "cache_generation_before": cache_generation_before,
                "cache_generation_after": cache_generation_after,
            }),
        )
        .await
        {
            tracing::warn!(%error, "could not persist child compaction telemetry");
        }
        *conversation = working;
        *conversation_ids = working_ids;
        return Ok(true);
    }
    let compaction_count = engine
        .count_events_of_kind(&session.id, "context.compacted")
        .await?
        .saturating_add(1);
    let checkpoint_id = uuid::Uuid::now_v7().to_string();
    let checkpoint_plan_revision = state.plan_revision;
    let checkpoint_structured_state = state.clone();
    let compact_contract = engine
        .latest_task_contract(&session.id, spec.task_id.as_deref())
        .await
        .ok()
        .flatten()
        .filter(|contract| contract.role == spec.role.as_str());
    let compact_contract_hash = compact_contract
        .as_ref()
        .map(|contract| contract.hash.clone());
    let compact_contract_chars = compact_contract
        .as_ref()
        .map(|contract| contract.capsule().chars().count() as u64);
    let compact_contract_enabled = engine
        .get_contract_policy(&session.project_id)
        .await
        .map(|policy| policy.enabled)
        .unwrap_or(false);
    let checkpoint_summary = summary_text.clone();
    let checkpoint_through_id = through_id.clone();
    let checkpoint_mode = mode;
    let mut compaction_payload = serde_json::json!({
        "scope": "session",
        "persistent": true,
        "mode": mode,
        "through_message_id": through_id,
        "summary": summary_text,
        "summarized_messages": summarized_messages,
        "dropped_messages": dropped_messages,
        "kept_messages": kept_messages,
        "estimated_tokens_before": estimated_before,
        "estimated_tokens_after": estimated,
        "threshold_tokens": compact_threshold,
        "hard_limit_tokens": hard_limit,
        "calibration": calibration,
        "input_tokens": usage_tokens.0,
        "output_tokens": usage_tokens.1,
        "estimated": usage_estimated,
        "latency_ms": latency_ms,
        "background_reuse": background_reuse,
        "fallback_to_sync": fallback_to_sync,
        "compaction_count": compaction_count,
        "structured_state": state,
        "background_prepared": runtime.prepared.is_some(),
        "cache_generation_before": cache_generation_before,
        "cache_generation_after": cache_generation_after,
        "cache_reset_reason": if cache_policy.compact_aware {
            Some("compaction")
        } else {
            None
        },
        "cache_invalidation_tokens": cache_invalidation_tokens,
        "cache_invalidation_estimated_usd": cache_invalidation_estimated_usd,
        "cache_compact_aware": cache_policy.compact_aware,
        "cache_epoch_before": cache_epoch_before.clone(),
        "cache_epoch_after": cache_epoch_after.clone(),
        "cache_epoch_changed": cache_epoch_changed,
        "cache_epoch_source": if cache_epoch_recorded { "recorded" } else { "unavailable" },
        "estimated_lost_cache_read_usd": estimated_lost_cache_read_usd,
        "contract_hash": compact_contract_hash,
        "contract_chars": compact_contract_chars,
        "contract_capsule": compact_contract_hash.is_some(),
        "contract_policy_enabled": compact_contract_enabled,
    });
    agent_fields(&mut compaction_payload, spec);
    let worktree_head = {
        let worktree = session.worktree.clone();
        tokio::task::spawn_blocking(move || context_worktree_head(worktree.as_deref()))
            .await
            .unwrap_or_default()
    };
    let checkpoint = ContextCheckpoint {
        id: checkpoint_id,
        session_id: session.id.clone(),
        project_id: session.project_id.clone(),
        label: format!("auto {checkpoint_mode} #{compaction_count}"),
        mode: checkpoint_mode.to_string(),
        summary: checkpoint_summary,
        through_message_id: checkpoint_through_id,
        message_cursor: 0,
        plan_revision: checkpoint_plan_revision,
        provider: config.provider_name.clone(),
        model: model_for(config, spec.role),
        prompt_prefix_hash: prefix_hash.to_string(),
        worktree_head,
        tokens_before: estimated_before,
        tokens_after: estimated,
        structured_state: Some(checkpoint_structured_state),
        source_compaction_seq: None,
        automatic: true,
        created_at: vp_protocol::now_rfc3339(),
    };
    // The compaction boundary and its durable checkpoint are one transaction:
    // replay must never observe a compaction without its checkpoint reference.
    // Only after this succeeds do we publish the in-memory conversation swap.
    engine
        .append_context_compaction_with_checkpoint(checkpoint, compaction_payload)
        .await?;
    *conversation = working;
    *conversation_ids = working_ids;
    // Operational metrics events are best-effort after the durable boundary:
    // a telemetry append failure must not report the committed compaction as
    // a failed tool/run or leave the live prompt out of sync with events.
    if let Err(error) = emit(
        engine,
        &session.id,
        spec,
        "context.compaction",
        serde_json::json!({
            "scope": "session",
            "persistent": true,
            "mode": mode,
            "latency_ms": latency_ms,
            "estimated_tokens_before": estimated_before,
            "estimated_tokens_after": estimated,
            "summarized_messages": summarized_messages,
            "dropped_messages": dropped_messages,
            "kept_messages": kept_messages,
            "threshold_tokens": compact_threshold,
            "hard_limit_tokens": hard_limit,
            "input_tokens": usage_tokens.0,
            "output_tokens": usage_tokens.1,
            "estimated": usage_estimated,
            "background_reuse": background_reuse,
            "fallback_to_sync": fallback_to_sync,
            "compaction_count": compaction_count,
            "cache_generation_before": cache_generation_before,
            "cache_generation_after": cache_generation_after,
            "cache_reset_reason": if cache_policy.compact_aware {
                Some("compaction")
            } else {
                None
            },
            "cache_invalidation_tokens": cache_invalidation_tokens,
            "cache_invalidation_estimated_usd": cache_invalidation_estimated_usd,
            "cache_compact_aware": cache_policy.compact_aware,
            "cache_epoch_before": cache_epoch_before.clone(),
            "cache_epoch_after": cache_epoch_after.clone(),
            "cache_epoch_changed": cache_epoch_changed,
            "cache_epoch_source": if cache_epoch_recorded { "recorded" } else { "unavailable" },
            "estimated_lost_cache_read_usd": estimated_lost_cache_read_usd,
            "invalidated_tokens": invalidated_tokens_all,
        }),
    )
    .await
    {
        tracing::warn!(%error, "could not persist context.compaction metrics after the boundary commit");
    }
    if let Err(error) = emit(
        engine,
        &session.id,
        spec,
        "context.compaction.cache_reset",
        serde_json::json!({
            "mode": mode,
            "compaction_count": compaction_count,
            "cache_epoch_before": cache_epoch_before,
            "cache_epoch_after": cache_epoch_after,
            "cache_epoch_changed": cache_epoch_changed,
            "cache_epoch_source": if cache_epoch_recorded { "recorded" } else { "unavailable" },
            "cache_generation_before": cache_generation_before,
            "cache_generation_after": cache_generation_after,
            "reset_reason": "compaction",
            "conversation_tokens_before": conversation_tokens_before_cache,
            "conversation_tokens_after": estimate_messages_tokens(conversation),
            "invalidated_tokens": invalidated_tokens_all,
            "estimated_lost_cache_read_tokens": invalidated_tokens_all,
            "estimated_lost_cache_read_usd": estimated_lost_cache_read_usd,
            "accounting_enabled": cache_policy.compact_aware,
            "compact_aware": cache_policy.compact_aware,
            "threshold_tokens": compact_threshold,
            "hard_limit_tokens": hard_limit,
            "background_reuse": background_reuse,
        }),
    )
    .await
    {
        tracing::warn!(%error, "could not persist context.compaction.cache_reset metrics after the boundary commit");
    }
    Ok(true)
}

#[cfg(test)]
mod transcript_and_child_tests {
    use super::*;
    use crate::agent::{AgentConfig, AgentProfile, AgentRole, AgentSpec};
    use crate::tools::ToolRegistry;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use vp_providers::EventStream;

    struct TestProvider {
        responses: Mutex<VecDeque<Vec<StreamEvent>>>,
    }

    #[async_trait::async_trait]
    impl Provider for TestProvider {
        fn id(&self) -> &str {
            "compaction-test"
        }

        async fn stream_chat(
            &self,
            _request: ChatRequest,
        ) -> std::result::Result<EventStream, ProviderError> {
            let events = self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_default();
            Ok(Box::pin(futures_util::stream::iter(
                events.into_iter().map(Ok),
            )))
        }
    }

    #[test]
    fn compaction_transcript_bounds_huge_tool_calls_and_cjk() {
        let huge_args = serde_json::json!({
            "path": "big.txt",
            "content": "x".repeat(1_000_000),
        })
        .to_string();
        let messages = vec![
            ChatMessage::user("界".repeat(50_000)),
            ChatMessage::assistant_tool_calls(
                "",
                vec![ToolCall {
                    id: "call_big".into(),
                    name: "write_file".into(),
                    arguments: huge_args,
                }],
            ),
            ChatMessage::user("latest message ".repeat(2_000)),
        ];
        for max in [0u64, 1, 2, 5, 10, 50, 200, 1_024, 4_096] {
            let transcript = compaction_transcript(&messages, max);
            if max == 0 {
                assert!(transcript.is_empty());
                continue;
            }
            assert!(
                estimate_context_tokens(&transcript) <= max,
                "max {max}: got {} tokens",
                estimate_context_tokens(&transcript)
            );
            assert!(!transcript.contains(&"x".repeat(2_000)));
        }
    }

    fn init_repo(path: &std::path::Path) {
        std::fs::create_dir_all(path).unwrap();
        std::fs::write(path.join("README.md"), "hello\n").unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "test@verlinpark.local"],
            vec!["config", "user.name", "VerlinPark Test"],
            vec!["add", "."],
            vec!["commit", "-q", "-m", "initial"],
        ] {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(path)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        }
    }

    fn test_config(store: Store, provider: Arc<dyn Provider>) -> AgentConfig {
        AgentConfig {
            provider,
            provider_name: "compaction-test".into(),
            model: "test-model".into(),
            role_models: Default::default(),
            base_url: None,
            max_turns: Some(4),
            max_tokens: Some(1024),
            max_managers: 2,
            max_workers: 2,
            max_labour: 2,
            auto_expand_workers: false,
            integration_command: None,
            tools: ToolRegistry::default_tools(),
            max_active_sessions: 2,
            scope_locks: Arc::new(crate::agent::ScopeLocks::with_store(store)),
            capacity: Arc::new(crate::agent::CapacityController::new(2, 2)),
            provider_idle_timeout_secs: 30,
            question_timeout_secs: 60,
            approval_mode: ApprovalMode::default(),
            delegate_approvals: false,
            approval_timeout_secs: 600,
            compact_after_tokens: 0,
            compact_keep_messages: 2,
            compact_keep_tokens: 0,
            compact_prepare_ratio: 0.6,
            context_window: 0,
        }
    }

    fn child_spec(worktree: &std::path::Path) -> AgentSpec {
        AgentSpec {
            id: "worker-child".into(),
            role: AgentRole::Worker,
            name: "Worker".into(),
            depth: 1,
            parent_name: Some("Leader".into()),
            title: None,
            task_id: None,
            department: None,
            identity_id: None,
            identity_generation: None,
            profile: AgentProfile::Generic,
            allow_delegation: false,
            task_kind: None,
            auto_approve: false,
            worktree: worktree.to_path_buf(),
            branch: "child".into(),
            session_worktree: worktree.to_path_buf(),
            session_branch: "child".into(),
            write_scope: Vec::new(),
            base_commit: String::new(),
            workspace_id: None,
            session_workspace_id: None,
            parent_workspace_id: None,
        }
    }

    #[tokio::test]
    async fn child_compaction_keeps_ids_aligned_and_never_writes_the_session_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("data")).unwrap();
        let engine = Engine::new(store);
        let repo = dir.path().join("repo");
        init_repo(&repo);
        let project = engine
            .store()
            .add_project(repo.to_str().unwrap(), Some("repo"))
            .unwrap();
        let session = engine
            .create_session(project.id.clone(), "child compaction".into(), None)
            .await
            .unwrap();
        let provider = Arc::new(TestProvider {
            responses: Mutex::new(VecDeque::from(vec![vec![
                StreamEvent::TextDelta("child summary".into()),
                StreamEvent::Done,
            ]])),
        });
        let config = test_config(engine.store().clone(), provider);
        let spec = child_spec(std::path::Path::new("."));
        let budget = SessionBudget::new(
            None,
            0,
            AgentCaps {
                managers: 1,
                workers: 1,
                labour: 1,
            },
        );
        let control = RunControl::new();
        let mut conversation = vec![ChatMessage::user("child objective")];
        for index in 0..9 {
            conversation.push(ChatMessage::user(format!(
                "child message {index} with enough words to exceed the tiny threshold"
            )));
        }
        // Simulates a child run: no stored message ids, but a non-empty
        // starting conversation plus an aligned None slot for every entry.
        let mut conversation_ids = vec![None; conversation.len()];
        let mut runtime = CompactionRuntime::default();
        let changed = compact_context_if_needed(
            &engine,
            &config,
            &session,
            &spec,
            &budget,
            &control,
            &mut conversation,
            &mut conversation_ids,
            20,
            10_000,
            0,
            1.0,
            true,
            "child-prefix",
            0.6,
            &mut runtime,
            ContextStrategy::Summarize,
        )
        .await
        .unwrap();
        assert!(changed);
        assert_eq!(conversation.len(), conversation_ids.len());
        assert!(conversation[0].content.contains("child summary"));
        assert!(conversation_ids.iter().all(Option::is_none));
        let events = engine
            .list_events(session.id.clone(), 0, 200)
            .await
            .unwrap();
        assert!(
            !events.iter().any(|event| event.kind == "context.compacted"),
            "a child compaction must not write a session-global boundary"
        );
        assert!(
            events.iter().any(
                |event| event.kind == "context.compaction" && event.payload["scope"] == "agent"
            )
        );
    }
}
