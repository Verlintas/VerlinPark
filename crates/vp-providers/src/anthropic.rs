use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{Value, json};

use std::collections::{BTreeMap, BTreeSet};

use crate::cache::{
    CacheBreakpointPlan, CacheTtl, SystemSection, looks_like_cache_ttl_rejection,
    plan_cache_breakpoints,
};
use crate::canonical::{ProviderCacheCapabilities, anthropic_wire_messages};
use crate::{
    ChatRequest, EventStream, Provider, ProviderError, StreamEvent, ToolCall, ToolSchema,
    provider_client,
};

/// Anthropic Messages API adapter.
pub struct AnthropicProvider {
    id: String,
    base_url: String,
    api_key: Option<String>,
    client: reqwest::Client,
}

impl AnthropicProvider {
    pub fn new(id: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self::with_base_url(id, "https://api.anthropic.com/v1", Some(api_key.into()))
    }

    pub fn with_base_url(
        id: impl Into<String>,
        base_url: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        Self {
            id: id.into(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            client: provider_client(),
        }
    }

    fn endpoint(&self) -> String {
        format!("{}/messages", self.base_url)
    }
}

/// Anthropic's extended 1h prompt-cache TTL is a beta feature. The documented
/// opt-in is the `anthropic-beta: extended-cache-ttl-2025-04-11` header. This
/// is sent only when the operator explicitly selected the 1h pool; it is never
/// inferred for the default 5m pool and never downgrades a requested 1h TTL.
/// (ADR-0168 previously said no beta header was added implicitly; an explicit
/// 1h selection is not implicit.)
const EXTENDED_CACHE_TTL_BETA: &str = "extended-cache-ttl-2025-04-11";

fn anthropic_system(system: String, stable_prefix: Option<&str>, ttl: CacheTtl) -> Value {
    let Some(prefix) = stable_prefix.filter(|prefix| {
        !prefix.is_empty() && system.starts_with(prefix) && prefix.len() <= system.len()
    }) else {
        // Keep the historical single-string system shape when no cache
        // breakpoint is requested.
        return json!(system);
    };
    let mut blocks = Vec::with_capacity(2);
    blocks.push(json!({
        "type": "text",
        "text": prefix,
        "cache_control": ttl.cache_control(),
    }));
    let remainder = &system[prefix.len()..];
    if !remainder.is_empty() {
        blocks.push(json!({"type": "text", "text": remainder}));
    }
    json!(blocks)
}

fn anthropic_tools(tools: &[ToolSchema]) -> Value {
    let mut values = tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.parameters,
            })
        })
        .collect::<Vec<_>>();
    if let Some(last) = values.last_mut() {
        // The tool block is the first part of Anthropic's cache prefix. A
        // breakpoint on the last tool keeps the whole stable bundle reusable
        // without changing the schema when skills activate.
        last["cache_control"] = json!({"type": "ephemeral"});
    }
    json!(values)
}

fn anthropic_tools_with_plan(tools: &[ToolSchema], plan: Option<&CacheBreakpointPlan>) -> Value {
    let Some(plan) = plan else {
        return anthropic_tools(tools);
    };
    let mut values = tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.parameters,
            })
        })
        .collect::<Vec<_>>();
    if plan.enabled
        && plan.tool_breakpoint
        && let Some(last) = values.last_mut()
    {
        last["cache_control"] = plan.ttl.cache_control();
    }
    json!(values)
}

/// Render sections exactly as the combined system string: stable sections
/// first, separated by one blank line. Adapters must never reorder or trim
/// section text, otherwise the cache prefix and the compatibility string
/// diverge.
fn render_sections(sections: &[SystemSection]) -> String {
    sections
        .iter()
        .filter(|section| section.has_text())
        .map(|section| section.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn anthropic_system_sections(sections: &[SystemSection], plan: &CacheBreakpointPlan) -> Value {
    let non_empty = sections
        .iter()
        .filter(|section| section.has_text())
        .collect::<Vec<_>>();
    if non_empty.is_empty() {
        return Value::Null;
    }
    let mut blocks = Vec::with_capacity(non_empty.len());
    for (index, section) in non_empty.iter().enumerate() {
        // Preserve the exact combined text. Anthropic concatenates adjacent
        // text blocks without separators, so the blank line between sections
        // must travel with the text.
        let mut text = section.text.clone();
        if index + 1 < non_empty.len() {
            text.push_str("\n\n");
        }
        let mut block = json!({"type": "text", "text": text});
        let breakpoint = plan.enabled
            && match section.kind.as_str() {
                "core" => plan.core_breakpoint,
                "project" => plan.project_breakpoint,
                _ => false,
            };
        if breakpoint {
            block["cache_control"] = plan.ttl.cache_control();
        }
        blocks.push(block);
    }
    json!(blocks)
}

/// Convert every non-empty string content block to the single-text-block array
/// shape before an explicit tail breakpoint is placed. Without this, the last
/// message would be sent as an array with a marker on one turn and a plain
/// string on the next (when it is no longer last), changing the serialization
/// of an already-sent message. The array shape is stable; only marker metadata
/// moves.
fn normalize_text_content_blocks(messages: &mut [Value]) {
    for message in messages {
        let Some(content) = message.get_mut("content") else {
            continue;
        };
        let Value::String(text) = content else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        *content = json!([{"type": "text", "text": text}]);
    }
}

/// Place an explicit cache breakpoint on the last cacheable message block.
/// This is the documented fallback when request-level automatic caching is
/// disabled or unsupported by a compatible gateway. It never changes message
/// text and never adds a breakpoint when the message has no cacheable block.
fn mark_last_message_cache_control(messages: &mut [Value], ttl: CacheTtl) {
    let Some(message) = messages.iter_mut().rev().find(|message| {
        message
            .get("role")
            .and_then(Value::as_str)
            .is_some_and(|role| role != "system")
    }) else {
        return;
    };
    let Some(content) = message.get_mut("content") else {
        return;
    };
    match content {
        Value::String(text) if !text.is_empty() => {
            let text = text.clone();
            *content = json!([{
                "type": "text",
                "text": text,
                "cache_control": ttl.cache_control(),
            }]);
        }
        Value::Array(blocks) => {
            if let Some(Value::Object(last)) = blocks.last_mut()
                && last.get("cache_control").is_none()
            {
                last.insert("cache_control".into(), ttl.cache_control());
            }
        }
        _ => {}
    }
}

/// Reconcile Anthropic's cumulative usage snapshots into additive
/// `StreamEvent::Usage` deltas.
///
/// `message_start` reports the prompt side (input, cache read/write) and
/// `message_delta` reports the cumulative output count (and may repeat the
/// cache fields). Emitting the start snapshot immediately means a stream that
/// fails between `message_start` and `message_delta` still reports the input
/// the provider billed; emitting only newly observed counts means an additive
/// consumer (the runtime usage ledger) never double-counts the two events.
#[derive(Default)]
struct UsageReconciler {
    input_tokens: u32,
    output_tokens: u32,
    cache_read_tokens: u32,
    cache_write_tokens: u32,
    emitted_input: u32,
    emitted_output: u32,
    emitted_read: u32,
    emitted_write: u32,
}

impl UsageReconciler {
    /// Observe one provider usage object. Anthropic's `input_tokens` excludes
    /// cache reads/writes; the public contract keeps `input_tokens` as the
    /// total provider input. Counts are cumulative, so `max` protects against
    /// a repeated or non-monotonic snapshot without ever losing a larger one.
    fn observe(&mut self, usage: Option<&Value>) {
        let Some(usage) = usage else {
            return;
        };
        let field = |name: &str| {
            usage
                .get(name)
                .and_then(Value::as_u64)
                .map(|value| value.min(u64::from(u32::MAX)) as u32)
        };
        if let Some(value) = field("input_tokens") {
            self.input_tokens = self.input_tokens.max(value);
        }
        if let Some(value) = field("output_tokens") {
            self.output_tokens = self.output_tokens.max(value);
        }
        if let Some(value) = field("cache_read_input_tokens") {
            self.cache_read_tokens = self.cache_read_tokens.max(value);
        }
        if let Some(value) = field("cache_creation_input_tokens") {
            self.cache_write_tokens = self.cache_write_tokens.max(value);
        }
    }

    /// The next additive usage delta, or `None` when nothing new was reported.
    fn pending(&mut self) -> Option<StreamEvent> {
        let total_input = self
            .input_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens);
        let input_tokens = total_input.saturating_sub(self.emitted_input);
        let output_tokens = self.output_tokens.saturating_sub(self.emitted_output);
        let cache_read_tokens = self.cache_read_tokens.saturating_sub(self.emitted_read);
        let cache_write_tokens = self.cache_write_tokens.saturating_sub(self.emitted_write);
        if input_tokens == 0
            && output_tokens == 0
            && cache_read_tokens == 0
            && cache_write_tokens == 0
        {
            return None;
        }
        self.emitted_input = self.emitted_input.saturating_add(input_tokens);
        self.emitted_output = self.emitted_output.saturating_add(output_tokens);
        self.emitted_read = self.emitted_read.saturating_add(cache_read_tokens);
        self.emitted_write = self.emitted_write.saturating_add(cache_write_tokens);
        Some(StreamEvent::Usage {
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
        })
    }
}

/// Classify the terminal Anthropic `stop_reason`. `end_turn`, `stop_sequence`,
/// and `tool_use` mean the message completed. `max_tokens`, `refusal`, and any
/// unknown vendor reason are explicit provider failures: partial text or tool
/// arguments from such a turn must not be treated as a successful completion.
fn completion_failure(provider_id: &str, reason: &str) -> Option<ProviderError> {
    let detail = match reason {
        "end_turn" | "stop_sequence" | "tool_use" => return None,
        "max_tokens" => "the message reached the provider max-token limit and is truncated",
        "refusal" => "the provider refused to complete the request",
        _ => {
            let message = format!(
                "provider `{provider_id}` ended the stream with unrecognized stop_reason \
                 `{reason}`; the completion state is unknown and the turn is not accepted"
            );
            return Some(ProviderError::UnknownCompletion {
                provider: provider_id.to_string(),
                reason: reason.to_string(),
                message,
            });
        }
    };
    let message = format!(
        "provider `{provider_id}` ended the stream with stop_reason `{reason}`: {detail}. \
         Partial output is kept, but the turn is not a successful completion and buffered \
         tool calls were discarded"
    );
    if reason == "max_tokens" {
        Some(ProviderError::OutputTruncated {
            provider: provider_id.to_string(),
            reason: reason.to_string(),
            message,
        })
    } else {
        Some(ProviderError::Refused {
            provider: provider_id.to_string(),
            reason: reason.to_string(),
            message,
        })
    }
}

#[async_trait]
impl Provider for AnthropicProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn cache_capabilities(&self) -> ProviderCacheCapabilities {
        ProviderCacheCapabilities::anthropic()
    }

    async fn stream_chat(&self, request: ChatRequest) -> Result<EventStream, ProviderError> {
        self.stream_chat_inner(request, None).await
    }

    async fn stream_chat_preemptible(
        &self,
        request: ChatRequest,
        token: Option<crate::PreemptToken>,
    ) -> Result<EventStream, ProviderError> {
        self.stream_chat_inner(request, token).await
    }
}

impl AnthropicProvider {
    async fn stream_chat_inner(
        &self,
        request: ChatRequest,
        preempt: Option<crate::PreemptToken>,
    ) -> Result<EventStream, ProviderError> {
        let api_key = self.api_key.as_ref().ok_or(ProviderError::MissingApiKey)?;

        let messages: Vec<Value> =
            anthropic_wire_messages(&request, ProviderCacheCapabilities::anthropic());

        let cache_ttl = request.cache.map(|cache| cache.ttl);
        let plan = request.cache.map(|cache| {
            plan_cache_breakpoints(
                "anthropic",
                &request.system_sections,
                request.tools.len(),
                messages.len(),
                cache,
            )
        });

        let mut body = json!({
            "model": request.model,
            "messages": messages,
            "max_tokens": request.max_tokens.unwrap_or(4096),
            "stream": true,
        });
        let system = request.system;
        let stable_prefix = request.system_stable_prefix.clone();
        let section_text = render_sections(&request.system_sections);
        if let (Some(plan), Some(system_text)) = (plan.as_ref(), system.as_deref()) {
            if request.system_sections.iter().any(SystemSection::has_text)
                && system_text == section_text
            {
                let value = anthropic_system_sections(&request.system_sections, plan);
                if !value.is_null() {
                    body["system"] = value;
                }
            } else if let Some(system) = system {
                // Legacy compatibility path: no exact section boundaries were
                // supplied. Keep the historical stable-prefix breakpoint only
                // while caching is enabled; a disabled policy must emit no
                // markers even for a legacy request.
                body["system"] = if plan.enabled {
                    anthropic_system(system, stable_prefix.as_deref(), plan.ttl)
                } else {
                    json!(system)
                };
            }
        } else if let Some(system) = system {
            // No cache policy was supplied: preserve the historical 5m
            // compatibility marker for a stable prefix.
            body["system"] = anthropic_system(
                system,
                stable_prefix.as_deref(),
                cache_ttl.unwrap_or_default(),
            );
        }
        if let Some(plan) = plan.as_ref() {
            if plan.enabled && plan.automatic {
                body["cache_control"] = plan.ttl.cache_control();
            } else if plan.enabled
                && plan.tail_message
                && let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut)
            {
                normalize_text_content_blocks(messages);
                mark_last_message_cache_control(messages, plan.ttl);
            }
        } else {
            // Backward-compatible legacy behavior is already expressed by
            // `anthropic_system`/`anthropic_tools`; no request-level marker.
        }
        if let Some(temperature) = request.temperature {
            body["temperature"] = json!(temperature);
        }
        if !request.tools.is_empty() {
            body["tools"] = anthropic_tools_with_plan(&request.tools, plan.as_ref());
        }

        // Extended cache TTL is a beta feature and must be requested on the
        // wire; the default 5m pool never sends this header.
        let extended_cache_ttl =
            cache_ttl == Some(CacheTtl::OneHour) && plan.as_ref().is_some_and(|plan| plan.enabled);
        let response = match crate::send_with_retry_preemptible(
            || {
                let mut builder = self
                    .client
                    .post(self.endpoint())
                    .header("x-api-key", api_key)
                    .header("anthropic-version", "2023-06-01")
                    .header("content-type", "application/json");
                if extended_cache_ttl {
                    builder = builder.header("anthropic-beta", EXTENDED_CACHE_TTL_BETA);
                }
                builder.json(&body)
            },
            preempt.as_ref(),
        )
        .await
        {
            Ok(response) => response,
            Err(ProviderError::Api { status, body })
                if cache_ttl == Some(CacheTtl::OneHour)
                    && looks_like_cache_ttl_rejection(status, &body) =>
            {
                return Err(ProviderError::Unsupported(format!(
                    "the provider rejected the explicit 1h prompt-cache TTL (HTTP {status}): {body}; \
                     set the project cache policy ttl to 5m (for example `vp cache-policy-set <project> --ttl 5m`) \
                     or use an endpoint/model that supports extended cache TTL. No silent downgrade was attempted."
                )));
            }
            Err(error) => return Err(error),
        };

        if response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.to_ascii_lowercase().contains("json"))
        {
            return Err(crate::non_stream_json_error(&self.id, response).await);
        }
        let stream = Box::pin(crate::sse::bounded_sse_stream(response));
        let preempt = preempt.clone();
        let provider_id = self.id.clone();
        let mapped = async_stream::stream! {
            let mut usage = UsageReconciler::default();
            // Tool calls are buffered until the terminal stop_reason is known.
            // Anthropic emits `content_block_stop` before `message_delta`, so
            // emitting a call there would execute a tool call from a
            // `max_tokens`/refusal-truncated message.
            let mut tool_calls: BTreeMap<u64, ToolCall> = BTreeMap::new();
            // Indices that received a streaming `input_json_delta`. A complete
            // input object on `content_block_start` is used only when no delta
            // replaces it (PC-7).
            let mut saw_input_delta: BTreeSet<u64> = BTreeSet::new();
            // A tool call is only executable after its `content_block_stop`.
            // An allowed `tool_use` stop_reason with an unclosed block still
            // means the arguments may be incomplete.
            let mut closed_tool_calls: BTreeSet<u64> = BTreeSet::new();
            let mut stop_reason: Option<String> = None;
            let mut text_bytes: usize = 0;
            let mut argument_bytes: usize = 0;
            // A terminal provider error ends the stream after the error event;
            // it is never followed by a second end-of-stream error (PR-15).
            let mut terminated = false;
            let mut stream = stream;
            loop {
                let next = match &preempt {
                    Some(token) => tokio::select! {
                        _ = token.cancelled() => {
                            yield Err(ProviderError::preempted(token));
                            terminated = true;
                            break;
                        }
                        item = stream.next() => item,
                    },
                    None => stream.next().await,
                };
                let Some(item) = next else {
                    break;
                };
                match item {
                    Err(error) => {
                        yield Err(error);
                        terminated = true;
                        break;
                    }
                    Ok(event) => {
                        let value: Value = match serde_json::from_str(&event.data) {
                            Ok(value) => value,
                            Err(error) => {
                                yield Err(ProviderError::Parse(error.to_string()));
                                terminated = true;
                                break;
                            }
                        };
                        match event.event.as_str() {
                            "content_block_start" => {
                                if value.pointer("/content_block/type").and_then(Value::as_str)
                                    == Some("tool_use")
                                    && let Some(index) =
                                        value.get("index").and_then(Value::as_u64)
                                {
                                    if tool_calls.len() >= crate::MAX_TOOL_CALLS_PER_TURN {
                                        yield Err(ProviderError::Limit(format!(
                                            "provider stream exceeded {} tool calls",
                                            crate::MAX_TOOL_CALLS_PER_TURN
                                        )));
                                        terminated = true;
                                        break;
                                    }
                                    // Complete-input blocks carry the full JSON
                                    // object on `content_block_start`. Capture it
                                    // so a gateway that sends no `input_json_delta`
                                    // does not execute the tool with `{}` (PC-7).
                                    let start_input = value
                                        .pointer("/content_block/input")
                                        .filter(|input| !input.is_null())
                                        .and_then(|input| match input {
                                            Value::Object(map) if map.is_empty() => {
                                                Some("{}".to_string())
                                            }
                                            Value::Object(_) => {
                                                serde_json::to_string(input).ok()
                                            }
                                            _ => serde_json::to_string(input).ok(),
                                        })
                                        .unwrap_or_default();
                                    argument_bytes = argument_bytes.saturating_add(start_input.len());
                                    if argument_bytes > crate::MAX_TOOL_ARGUMENT_BYTES {
                                        yield Err(ProviderError::Limit(format!(
                                            "tool call arguments exceeded {} bytes",
                                            crate::MAX_TOOL_ARGUMENT_BYTES
                                        )));
                                        terminated = true;
                                        break;
                                    }
                                    tool_calls.insert(
                                        index,
                                        ToolCall {
                                            id: value
                                                .pointer("/content_block/id")
                                                .and_then(Value::as_str)
                                                .unwrap_or_default()
                                                .to_string(),
                                            name: value
                                                .pointer("/content_block/name")
                                                .and_then(Value::as_str)
                                                .unwrap_or_default()
                                                .to_string(),
                                            arguments: start_input,
                                        },
                                    );
                                }
                            }
                            "content_block_delta" => {
                                if value.pointer("/delta/type").and_then(Value::as_str)
                                    == Some("input_json_delta")
                                    && let Some(index) =
                                        value.get("index").and_then(Value::as_u64)
                                    && let Some(partial) =
                                        value.pointer("/delta/partial_json").and_then(Value::as_str)
                                    && let Some(call) = tool_calls.get_mut(&index)
                                {
                                    if saw_input_delta.insert(index) {
                                        // First delta replaces any complete start input.
                                        argument_bytes =
                                            argument_bytes.saturating_sub(call.arguments.len());
                                        call.arguments.clear();
                                    }
                                    argument_bytes = argument_bytes.saturating_add(partial.len());
                                    if argument_bytes > crate::MAX_TOOL_ARGUMENT_BYTES {
                                        yield Err(ProviderError::Limit(format!(
                                            "tool call arguments exceeded {} bytes",
                                            crate::MAX_TOOL_ARGUMENT_BYTES
                                        )));
                                        terminated = true;
                                        break;
                                    }
                                    call.arguments.push_str(partial);
                                }
                                if let Some(text) = value
                                    .pointer("/delta/text")
                                    .and_then(Value::as_str)
                                    .filter(|text| !text.is_empty())
                                {
                                    text_bytes = text_bytes.saturating_add(text.len());
                                    if text_bytes > crate::MAX_STREAM_TEXT_BYTES {
                                        yield Err(ProviderError::Limit(format!(
                                            "provider stream text exceeded {} bytes",
                                            crate::MAX_STREAM_TEXT_BYTES
                                        )));
                                        terminated = true;
                                        break;
                                    }
                                    yield Ok(StreamEvent::TextDelta(text.to_string()));
                                }
                            }
                            "content_block_stop" => {
                                if let Some(index) = value.get("index").and_then(Value::as_u64) {
                                    let nameless = tool_calls
                                        .get(&index)
                                        .is_some_and(|call| call.name.is_empty());
                                    if nameless {
                                        // Never execute a nameless call.
                                        tool_calls.remove(&index);
                                    } else if tool_calls.contains_key(&index) {
                                        if let Some(call) = tool_calls.get_mut(&index)
                                            && call.id.is_empty()
                                        {
                                            call.id = crate::fallback_tool_call_id(index as usize);
                                        }
                                        closed_tool_calls.insert(index);
                                    }
                                }
                            }
                            "message_start" => {
                                // Emit the prompt-side usage immediately. If
                                // the stream fails before `message_delta`, the
                                // runtime still records the provider-reported
                                // input instead of an estimate (PR-6).
                                usage.observe(value.pointer("/message/usage"));
                                if let Some(event) = usage.pending() {
                                    yield Ok(event);
                                }
                            }
                            "message_delta" => {
                                if let Some(reason) = value
                                    .pointer("/delta/stop_reason")
                                    .and_then(Value::as_str)
                                    .or_else(|| {
                                        value.get("stop_reason").and_then(Value::as_str)
                                    })
                                    .map(str::trim)
                                    .filter(|reason| !reason.is_empty())
                                {
                                    stop_reason = Some(reason.to_string());
                                }
                                // `message_delta.usage` is cumulative; emit
                                // only the newly observed counts so an
                                // additive usage ledger cannot double-count
                                // the `message_start` snapshot.
                                usage.observe(value.get("usage"));
                                if let Some(event) = usage.pending() {
                                    yield Ok(event);
                                }
                                if let Some(reason) = stop_reason.as_deref()
                                    && let Some(error) =
                                        completion_failure(&provider_id, reason)
                                {
                                    // Fails closed before any buffered tool
                                    // call is emitted and without `Done`.
                                    yield Err(error);
                                    terminated = true;
                                    break;
                                }
                            }
                            "message_stop" => {
                                // Some compatible gateways put the terminal
                                // reason on `message_stop` instead of (or in
                                // addition to) `message_delta`.
                                if let Some(reason) = value
                                    .get("stop_reason")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|reason| !reason.is_empty())
                                {
                                    stop_reason = Some(reason.to_string());
                                }
                                if let Some(reason) = stop_reason.as_deref()
                                    && let Some(error) =
                                        completion_failure(&provider_id, reason)
                                {
                                    yield Err(error);
                                    terminated = true;
                                    break;
                                }
                                if let Some(event) = usage.pending() {
                                    yield Ok(event);
                                }
                                for (index, mut call) in std::mem::take(&mut tool_calls) {
                                    if call.name.is_empty()
                                        || !closed_tool_calls.contains(&index)
                                    {
                                        continue;
                                    }
                                    if call.id.is_empty() {
                                        call.id = crate::fallback_tool_call_id(index as usize);
                                    }
                                    yield Ok(StreamEvent::ToolCall(call));
                                }
                                yield Ok(StreamEvent::Done);
                                return;
                            }
                            "error" => {
                                yield Err(ProviderError::Api {
                                    status: 200,
                                    body: crate::redact_provider_body(&value.to_string()),
                                });
                                terminated = true;
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
            if terminated {
                return;
            }
            if let Some(event) = usage.pending() {
                yield Ok(event);
            }
            // `message_stop` is the only clean terminal event and returns
            // above, so reaching here always means an incomplete stream.
            yield Err(ProviderError::Stream(
                "provider stream ended before message_stop".into(),
            ));
        };

        Ok(Box::pin(mapped))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ChatMessage;
    use futures_util::StreamExt;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn anthropic_sse_server(body: &str) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body),
            )
            .mount(&server)
            .await;
        server
    }

    fn test_provider(server: &MockServer) -> AnthropicProvider {
        AnthropicProvider::with_base_url(
            "test",
            format!("{}/v1", server.uri()),
            Some("test-key".to_string()),
        )
    }

    async fn drain_anthropic(
        provider: &AnthropicProvider,
        request: ChatRequest,
    ) -> Vec<std::result::Result<StreamEvent, ProviderError>> {
        let mut stream = provider.stream_chat(request).await.unwrap();
        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item);
        }
        events
    }

    fn usage_events(
        events: &[std::result::Result<StreamEvent, ProviderError>],
    ) -> Vec<(u32, u32, u32, u32)> {
        events
            .iter()
            .filter_map(|event| match event {
                Ok(StreamEvent::Usage {
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                }) => Some((
                    *input_tokens,
                    *output_tokens,
                    *cache_read_tokens,
                    *cache_write_tokens,
                )),
                _ => None,
            })
            .collect()
    }

    fn summed_usage(
        events: &[std::result::Result<StreamEvent, ProviderError>],
    ) -> (u32, u32, u32, u32) {
        usage_events(events).into_iter().fold(
            (0, 0, 0, 0),
            |(input, output, read, write), (i, o, r, w)| {
                (
                    input.saturating_add(i),
                    output.saturating_add(o),
                    read.saturating_add(r),
                    write.saturating_add(w),
                )
            },
        )
    }

    fn has_done(events: &[std::result::Result<StreamEvent, ProviderError>]) -> bool {
        events
            .iter()
            .any(|event| matches!(event, Ok(StreamEvent::Done)))
    }

    fn stream_error_message(events: &[std::result::Result<StreamEvent, ProviderError>]) -> &str {
        match events.iter().find_map(|event| event.as_ref().err()) {
            Some(ProviderError::Stream(message)) => message.as_str(),
            Some(ProviderError::ContentFiltered { message, .. }) => message.as_str(),
            Some(ProviderError::Refused { message, .. }) => message.as_str(),
            Some(ProviderError::UnknownCompletion { message, .. }) => message.as_str(),
            Some(ProviderError::OutputTruncated { message, .. }) => message.as_str(),
            other => panic!("expected a provider stream error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn parses_anthropic_sse_stream() {
        let server = MockServer::start().await;
        let body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\" there\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":3}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(header("x-api-key", "test-key"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body),
            )
            .mount(&server)
            .await;

        let provider = AnthropicProvider::with_base_url(
            "test",
            format!("{}/v1", server.uri()),
            Some("test-key".to_string()),
        );
        let mut stream = provider
            .stream_chat(ChatRequest::new(
                "claude-test",
                vec![ChatMessage::user("hi")],
            ))
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item);
        }
        assert!(
            events
                .iter()
                .any(|event| { matches!(event, Ok(StreamEvent::TextDelta(text)) if text == "Hi") })
        );
        assert!(events.iter().any(|event| {
            matches!(event, Ok(StreamEvent::TextDelta(text)) if text == " there")
        }));
        // Usage is additive across the stream: the prompt-side snapshot is
        // emitted at message_start and the output-side delta at message_delta.
        assert_eq!(summed_usage(&events), (12, 3, 0, 0));
        assert!(events.iter().all(std::result::Result::is_ok));
        assert!(matches!(events.last(), Some(Ok(StreamEvent::Done))));
    }

    #[test]
    fn anthropic_system_keeps_the_string_shape_without_a_marker() {
        assert_eq!(
            anthropic_system("hello".to_string(), None, CacheTtl::FiveMinutes),
            json!("hello")
        );
        assert_eq!(
            anthropic_system("hello".to_string(), Some("not-a-prefix"), CacheTtl::OneHour),
            json!("hello")
        );
    }

    #[tokio::test]
    async fn parses_anthropic_cache_usage_fields() {
        let server = MockServer::start().await;
        let body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12,\"cache_read_input_tokens\":100,\"cache_creation_input_tokens\":20}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"cached\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":4}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body),
            )
            .mount(&server)
            .await;

        let provider = test_provider(&server);
        let events = drain_anthropic(
            &provider,
            ChatRequest::new("claude-test", vec![ChatMessage::user("hi")]),
        )
        .await;
        // 12 raw input + 100 cache-read + 20 cache-write, reported once at
        // message_start; the output delta follows at message_delta.
        assert_eq!(summed_usage(&events), (132, 4, 100, 20));
        assert!(events.iter().all(std::result::Result::is_ok));
    }

    #[tokio::test]
    async fn anthropic_usage_is_reconciled_across_message_events() {
        let server = anthropic_sse_server(concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":4,\"cache_creation_input_tokens\":2}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":7,\"cache_read_input_tokens\":6,\"cache_creation_input_tokens\":3}}\n\n",
            // A gateway may repeat the cumulative snapshot; it must not add
            // tokens a second time.
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":7,\"cache_read_input_tokens\":6,\"cache_creation_input_tokens\":3}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        ))
        .await;
        let events = drain_anthropic(
            &test_provider(&server),
            ChatRequest::new("claude-test", vec![ChatMessage::user("hi")]),
        )
        .await;
        assert!(events.iter().all(std::result::Result::is_ok));
        // 10 raw input + 6 cache-read + 3 cache-write = 19 total input.
        assert_eq!(summed_usage(&events), (19, 7, 6, 3));
        // One prompt-side snapshot and one output-side delta; the repeated
        // cumulative snapshot produces no third event.
        assert_eq!(usage_events(&events).len(), 2);
        assert!(matches!(events.last(), Some(Ok(StreamEvent::Done))));
    }

    #[tokio::test]
    async fn anthropic_usage_survives_a_stream_failure_before_message_delta() {
        let server = anthropic_sse_server(concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12,\"cache_read_input_tokens\":100,\"cache_creation_input_tokens\":20}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n",
        ))
        .await;
        let events = drain_anthropic(
            &test_provider(&server),
            ChatRequest::new("claude-test", vec![ChatMessage::user("hi")]),
        )
        .await;
        // The prompt was already billed; the prompt-side usage must not be
        // discarded just because the stream failed later.
        assert_eq!(summed_usage(&events), (132, 0, 100, 20));
        assert!(!has_done(&events));
        assert!(stream_error_message(&events).contains("message_stop"));
    }

    #[tokio::test]
    async fn anthropic_max_tokens_stop_reason_is_not_success() {
        let server = anthropic_sse_server(concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"max_tokens\"},\"usage\":{\"output_tokens\":3}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        ))
        .await;
        let events = drain_anthropic(
            &test_provider(&server),
            ChatRequest::new("claude-test", vec![ChatMessage::user("hi")]),
        )
        .await;
        assert!(
            events.iter().any(
                |event| matches!(event, Ok(StreamEvent::TextDelta(text)) if text == "partial")
            )
        );
        assert!(!has_done(&events), "max_tokens must not report Done");
        let message = stream_error_message(&events);
        assert!(message.contains("max_tokens"), "{message}");
        assert!(message.contains("truncated"), "{message}");
    }

    #[tokio::test]
    async fn anthropic_refusal_stop_reason_is_not_success() {
        let server = anthropic_sse_server(concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5}}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\"},\"usage\":{\"output_tokens\":0}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        ))
        .await;
        let events = drain_anthropic(
            &test_provider(&server),
            ChatRequest::new("claude-test", vec![ChatMessage::user("hi")]),
        )
        .await;
        assert!(!has_done(&events));
        let message = stream_error_message(&events);
        assert!(message.contains("refusal"), "{message}");
        assert!(message.contains("refused"), "{message}");
        assert!(events.iter().any(|event| matches!(
            event,
            Err(ProviderError::Refused { reason, .. }) if reason == "refusal"
        )));
    }

    #[tokio::test]
    async fn anthropic_stop_sequence_stop_reason_completes() {
        let server = anthropic_sse_server(concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"stop_sequence\"},\"usage\":{\"output_tokens\":2}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        ))
        .await;
        let events = drain_anthropic(
            &test_provider(&server),
            ChatRequest::new("claude-test", vec![ChatMessage::user("hi")]),
        )
        .await;
        assert!(events.iter().all(std::result::Result::is_ok));
        assert_eq!(summed_usage(&events), (7, 2, 0, 0));
        assert!(matches!(events.last(), Some(Ok(StreamEvent::Done))));
    }

    fn tool_use_sse(stop_reason: &str) -> String {
        format!(
            concat!(
                "event: message_start\n",
                "data: {{\"type\":\"message_start\",\"message\":{{\"usage\":{{\"input_tokens\":9}}}}}}\n\n",
                "event: content_block_start\n",
                "data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\",\"input\":{{}}}}}}\n\n",
                "event: content_block_delta\n",
                "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"input_json_delta\",\"partial_json\":\"{{\\\"path\\\":\\\"README.md\\\"}}\"}}}}\n\n",
                "event: content_block_stop\n",
                "data: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n",
                "event: message_delta\n",
                "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"{stop_reason}\"}},\"usage\":{{\"output_tokens\":5}}}}\n\n",
                "event: message_stop\n",
                "data: {{\"type\":\"message_stop\"}}\n\n",
            ),
            stop_reason = stop_reason
        )
    }

    #[tokio::test]
    async fn anthropic_tool_use_stop_reason_emits_the_buffered_tool_call() {
        let server = anthropic_sse_server(&tool_use_sse("tool_use")).await;
        let events = drain_anthropic(
            &test_provider(&server),
            ChatRequest::new("claude-test", vec![ChatMessage::user("hi")]),
        )
        .await;
        assert!(events.iter().all(std::result::Result::is_ok));
        assert!(events.iter().any(|event| matches!(
            event,
            Ok(StreamEvent::ToolCall(call))
                if call.id == "toolu_1"
                    && call.name == "read_file"
                    && call.arguments == "{\"path\":\"README.md\"}"
        )));
        assert!(matches!(events.last(), Some(Ok(StreamEvent::Done))));
    }

    #[tokio::test]
    async fn anthropic_max_tokens_discards_partial_tool_call() {
        let server = anthropic_sse_server(&tool_use_sse("max_tokens")).await;
        let events = drain_anthropic(
            &test_provider(&server),
            ChatRequest::new("claude-test", vec![ChatMessage::user("hi")]),
        )
        .await;
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Ok(StreamEvent::ToolCall(_)))),
            "a tool call from a truncated message must never be executable"
        );
        assert!(!has_done(&events));
        assert!(stream_error_message(&events).contains("max_tokens"));
    }

    #[tokio::test]
    async fn anthropic_error_event_is_terminal() {
        let server = anthropic_sse_server(concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5}}}\n\n",
            "event: error\n",
            "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"try later\"}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        ))
        .await;
        let events = drain_anthropic(
            &test_provider(&server),
            ChatRequest::new("claude-test", vec![ChatMessage::user("hi")]),
        )
        .await;
        assert!(!has_done(&events));
        assert_eq!(
            events.iter().filter(|event| event.is_err()).count(),
            1,
            "a terminal error must not be repeated"
        );
        assert!(matches!(
            events.iter().find_map(|event| event.as_ref().err()),
            Some(ProviderError::Api { status: 200, .. })
        ));
        // Usage reported before the error is still preserved.
        assert_eq!(summed_usage(&events), (5, 0, 0, 0));
    }

    #[tokio::test]
    async fn marks_tool_and_stable_system_cache_breakpoints() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(concat!(
                        "event: message_start\n",
                        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1}}}\n\n",
                        "event: message_delta\n",
                        "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":1}}\n\n",
                        "event: message_stop\n",
                        "data: {\"type\":\"message_stop\"}\n\n",
                    )),
            )
            .mount(&server)
            .await;

        let provider = AnthropicProvider::with_base_url(
            "test",
            format!("{}/v1", server.uri()),
            Some("test-key".to_string()),
        );
        let stable = "Stable role charter.";
        let volatile = "Run context: worktree=/tmp/task.";
        let mut request =
            ChatRequest::new("claude-test", vec![ChatMessage::user("read the readme")]);
        request.system = Some(format!("{stable}\n\n{volatile}"));
        request.system_stable_prefix = Some(stable.to_string());
        request.tools = vec![
            crate::ToolSchema {
                name: "read_file".to_string(),
                description: "Read a file".to_string(),
                parameters: json!({"type": "object"}),
            },
            crate::ToolSchema {
                name: "write_file".to_string(),
                description: "Write a file".to_string(),
                parameters: json!({"type": "object"}),
            },
        ];
        let _ = provider.stream_chat(request).await.unwrap();
        let requests = server.received_requests().await.unwrap();
        let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(body["system"][0]["text"], stable);
        assert_eq!(
            body["system"][0]["cache_control"]["type"],
            json!("ephemeral")
        );
        assert_eq!(body["system"][1]["text"], format!("\n\n{volatile}"));
        assert!(body["system"][1].get("cache_control").is_none());
        assert_eq!(body["tools"][0]["name"], "read_file");
        assert!(body["tools"][0].get("cache_control").is_none());
        assert_eq!(body["tools"][1]["name"], "write_file");
        assert_eq!(
            body["tools"][1]["cache_control"]["type"],
            json!("ephemeral")
        );
    }
    fn cache_sections() -> Vec<SystemSection> {
        vec![
            SystemSection::new("core", "Stable role charter."),
            SystemSection::new("project", "Indexed sources and skills."),
            SystemSection::new("volatile", "Run context: worktree=/tmp/task."),
        ]
    }

    fn cache_request() -> ChatRequest {
        let sections = cache_sections();
        let system = render_sections(&sections);
        let mut request = ChatRequest::new("claude-test", vec![ChatMessage::user("inspect")]);
        request.system = Some(system.clone());
        request.system_stable_prefix = Some("Stable role charter.".to_string());
        request.system_sections = sections;
        request.tools = vec![
            crate::ToolSchema {
                name: "read_file".to_string(),
                description: "Read a file".to_string(),
                parameters: json!({"type": "object"}),
            },
            crate::ToolSchema {
                name: "write_file".to_string(),
                description: "Write a file".to_string(),
                parameters: json!({"type": "object"}),
            },
        ];
        request
    }

    fn count_cache_controls(value: &Value) -> usize {
        match value {
            Value::Object(object) => {
                usize::from(object.contains_key("cache_control"))
                    + object.values().map(count_cache_controls).sum::<usize>()
            }
            Value::Array(items) => items.iter().map(count_cache_controls).sum(),
            _ => 0,
        }
    }

    async fn capture_body(request: ChatRequest) -> (MockServer, Value) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(concat!(
                        "event: message_start\n",
                        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1}}}\n\n",
                        "event: message_delta\n",
                        "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":1}}\n\n",
                        "event: message_stop\n",
                        "data: {\"type\":\"message_stop\"}\n\n",
                    )),
            )
            .mount(&server)
            .await;
        let provider = AnthropicProvider::with_base_url(
            "test",
            format!("{}/v1", server.uri()),
            Some("test-key".to_string()),
        );
        let _ = provider.stream_chat(request).await.unwrap();
        let requests = server.received_requests().await.unwrap();
        let body = serde_json::from_slice(&requests[0].body).unwrap();
        (server, body)
    }

    #[tokio::test]
    async fn automatic_caching_covers_the_moving_prefix_within_four_breakpoints() {
        let mut request = cache_request();
        request.cache = Some(crate::PromptCacheConfig::new(
            true,
            CacheTtl::FiveMinutes,
            true,
        ));
        let (_server, body) = capture_body(request).await;
        assert_eq!(body["cache_control"]["type"], json!("ephemeral"));
        assert!(body["cache_control"].get("ttl").is_none());
        assert_eq!(body["system"][0]["text"], "Stable role charter.\n\n");
        assert_eq!(
            body["system"][0]["cache_control"]["type"],
            json!("ephemeral")
        );
        assert_eq!(body["system"][1]["text"], "Indexed sources and skills.\n\n");
        assert_eq!(
            body["system"][1]["cache_control"]["type"],
            json!("ephemeral")
        );
        assert!(body["system"][2].get("cache_control").is_none());
        assert_eq!(
            body["system"][2]["text"],
            "Run context: worktree=/tmp/task."
        );
        assert!(body["tools"][0].get("cache_control").is_none());
        assert!(body["tools"][1].get("cache_control").is_some());
        assert_eq!(count_cache_controls(&body), 4);
    }

    #[tokio::test]
    async fn explicit_one_hour_ttl_is_sent_on_every_marker() {
        let mut request = cache_request();
        request.cache = Some(crate::PromptCacheConfig::new(true, CacheTtl::OneHour, true));
        let (_server, body) = capture_body(request).await;
        assert_eq!(body["cache_control"]["ttl"], json!("1h"));
        assert_eq!(body["system"][0]["cache_control"]["ttl"], json!("1h"));
        assert_eq!(body["system"][1]["cache_control"]["ttl"], json!("1h"));
        assert_eq!(body["tools"][1]["cache_control"]["ttl"], json!("1h"));
        assert_eq!(count_cache_controls(&body), 4);
    }

    #[tokio::test]
    async fn one_hour_sends_the_extended_cache_ttl_beta_header() {
        let mut request = cache_request();
        request.cache = Some(crate::PromptCacheConfig::new(true, CacheTtl::OneHour, true));
        let (server, body) = capture_body(request).await;
        let requests = server.received_requests().await.unwrap();
        let header = requests[0]
            .headers
            .get("anthropic-beta")
            .and_then(|value| value.to_str().ok());
        assert_eq!(header, Some(EXTENDED_CACHE_TTL_BETA));
        assert_eq!(body["cache_control"]["ttl"], json!("1h"));
        assert_eq!(body["system"][0]["cache_control"]["ttl"], json!("1h"));
        assert_eq!(body["tools"][1]["cache_control"]["ttl"], json!("1h"));
    }

    #[tokio::test]
    async fn five_minutes_omits_the_extended_cache_ttl_beta_header() {
        let mut request = cache_request();
        request.cache = Some(crate::PromptCacheConfig::new(
            true,
            CacheTtl::FiveMinutes,
            true,
        ));
        let (server, body) = capture_body(request).await;
        let requests = server.received_requests().await.unwrap();
        assert!(
            requests[0].headers.get("anthropic-beta").is_none(),
            "the default 5m pool must not ask for the 1h beta"
        );
        assert!(body["cache_control"].get("ttl").is_none());
    }

    #[tokio::test]
    async fn one_hour_legacy_system_marker_uses_1h_and_the_beta_header() {
        let mut request = ChatRequest::new("claude-test", vec![ChatMessage::user("inspect")]);
        request.system = Some("STABLE CHARTER\n\nVOLATILE RUN CONTEXT".to_string());
        request.system_stable_prefix = Some("STABLE CHARTER".to_string());
        request.tools = vec![crate::ToolSchema {
            name: "read_file".to_string(),
            description: "Read a file".to_string(),
            parameters: json!({"type": "object"}),
        }];
        request.cache = Some(crate::PromptCacheConfig::new(true, CacheTtl::OneHour, true));
        let (server, body) = capture_body(request).await;
        // The legacy stable-prefix path must honor the configured TTL instead
        // of silently emitting the 5m marker.
        assert_eq!(body["system"][0]["text"], json!("STABLE CHARTER"));
        assert_eq!(body["system"][0]["cache_control"]["ttl"], json!("1h"));
        assert!(body["system"][1].get("cache_control").is_none());
        assert_eq!(body["tools"][0]["cache_control"]["ttl"], json!("1h"));
        assert_eq!(body["cache_control"]["ttl"], json!("1h"));
        let requests = server.received_requests().await.unwrap();
        let header = requests[0]
            .headers
            .get("anthropic-beta")
            .and_then(|value| value.to_str().ok());
        assert_eq!(header, Some(EXTENDED_CACHE_TTL_BETA));
    }

    #[tokio::test]
    async fn five_minute_legacy_system_marker_omits_the_ttl_field() {
        let mut request = ChatRequest::new("claude-test", vec![ChatMessage::user("inspect")]);
        request.system = Some("STABLE CHARTER\n\nVOLATILE RUN CONTEXT".to_string());
        request.system_stable_prefix = Some("STABLE CHARTER".to_string());
        request.cache = Some(crate::PromptCacheConfig::new(
            true,
            CacheTtl::FiveMinutes,
            true,
        ));
        let (server, body) = capture_body(request).await;
        assert_eq!(
            body["system"][0]["cache_control"]["type"],
            json!("ephemeral")
        );
        assert!(body["system"][0]["cache_control"].get("ttl").is_none());
        let requests = server.received_requests().await.unwrap();
        assert!(requests[0].headers.get("anthropic-beta").is_none());
    }

    #[tokio::test]
    async fn parallel_tool_results_are_one_user_message_in_tool_use_order() {
        let mut request = ChatRequest::new(
            "claude-test",
            vec![
                ChatMessage::user("read both"),
                ChatMessage::assistant_tool_calls(
                    "",
                    vec![
                        ToolCall {
                            id: "toolu_1".to_string(),
                            name: "read_file".to_string(),
                            arguments: "{}".to_string(),
                        },
                        ToolCall {
                            id: "toolu_2".to_string(),
                            name: "read_file".to_string(),
                            arguments: "{}".to_string(),
                        },
                    ],
                ),
                // Completion order differs from tool_use order.
                ChatMessage::tool("toolu_2", "two"),
                ChatMessage::tool("toolu_1", "one"),
                ChatMessage::assistant_tool_calls("both read", vec![]),
            ],
        );
        request.tools = vec![crate::ToolSchema {
            name: "read_file".to_string(),
            description: "Read a file".to_string(),
            parameters: json!({"type": "object"}),
        }];
        let (_server, body) = capture_body(request).await;
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 4, "{messages:#?}");
        assert_eq!(messages[2]["role"], json!("user"));
        let blocks = messages[2]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["type"], json!("tool_result"));
        assert_eq!(blocks[0]["tool_use_id"], json!("toolu_1"));
        assert_eq!(blocks[0]["content"], json!("one"));
        assert_eq!(blocks[1]["tool_use_id"], json!("toolu_2"));
        assert_eq!(blocks[1]["content"], json!("two"));
        // The next assistant turn is a separate message, not merged.
        assert_eq!(messages[3]["role"], json!("assistant"));
    }

    #[tokio::test]
    async fn tail_breakpoint_replaces_automatic_caching_when_disabled() {
        let mut request = cache_request();
        request.cache = Some(crate::PromptCacheConfig::new(
            true,
            CacheTtl::FiveMinutes,
            false,
        ));
        let (_server, body) = capture_body(request).await;
        assert!(body.get("cache_control").is_none());
        assert!(body["system"][0].get("cache_control").is_some());
        assert!(body["system"][1].get("cache_control").is_some());
        assert!(body["system"][2].get("cache_control").is_none());
        assert!(body["tools"][1].get("cache_control").is_some());
        assert!(body["messages"][0].get("cache_control").is_none());
        assert_eq!(
            body["messages"][0]["content"][0]["cache_control"]["type"],
            json!("ephemeral")
        );
        assert_eq!(body["messages"][0]["content"][0]["text"], json!("inspect"));
        assert_eq!(count_cache_controls(&body), 4);
    }

    #[tokio::test]
    async fn disabled_policy_sends_no_cache_control_markers() {
        let mut request = cache_request();
        request.cache = Some(crate::PromptCacheConfig::disabled());
        let (_server, body) = capture_body(request).await;
        assert!(body.get("cache_control").is_none());
        assert_eq!(count_cache_controls(&body), 0);
        // Section boundaries and text remain unchanged even with caching off.
        assert_eq!(body["system"][0]["text"], "Stable role charter.\n\n");
        assert_eq!(
            body["system"][2]["text"],
            "Run context: worktree=/tmp/task."
        );
        assert_eq!(body["messages"][0]["content"], json!("inspect"));
    }

    #[tokio::test]
    async fn disabled_policy_suppresses_legacy_stable_prefix_breakpoints() {
        let mut request = ChatRequest::new("claude-test", vec![ChatMessage::user("inspect")]);
        request.system = Some("LEGACY SYSTEM".to_string());
        request.system_stable_prefix = Some("LEGACY".to_string());
        request.cache = Some(crate::PromptCacheConfig::disabled());
        let (_server, body) = capture_body(request).await;
        assert_eq!(body["system"], json!("LEGACY SYSTEM"));
        assert_eq!(count_cache_controls(&body), 0);
    }

    #[tokio::test]
    async fn breakpoint_count_never_exceeds_four_for_any_policy_combination() {
        for automatic in [true, false] {
            for ttl in [CacheTtl::FiveMinutes, CacheTtl::OneHour] {
                for tools in [0usize, 1, 5] {
                    let mut request = cache_request();
                    request.cache = Some(crate::PromptCacheConfig::new(true, ttl, automatic));
                    request.tools = (0..tools)
                        .map(|index| crate::ToolSchema {
                            name: format!("tool_{index}"),
                            description: "test tool".to_string(),
                            parameters: json!({"type": "object"}),
                        })
                        .collect();
                    let (_server, body) = capture_body(request).await;
                    let count = count_cache_controls(&body);
                    assert!(
                        count <= 4,
                        "policy automatic={automatic} ttl={} tools={tools} emitted {count} breakpoints",
                        ttl.as_str()
                    );
                    if automatic {
                        assert!(body.get("cache_control").is_some());
                        assert!(
                            body["messages"][0]["content"][0]
                                .get("cache_control")
                                .is_none()
                        );
                    } else {
                        assert!(body.get("cache_control").is_none());
                        assert!(
                            body["messages"][0]["content"][0]
                                .get("cache_control")
                                .is_some()
                        );
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn tail_breakpoint_handles_a_tool_result_message_without_rewriting_it() {
        let mut request = ChatRequest::new(
            "claude-test",
            vec![
                ChatMessage::user("inspect"),
                ChatMessage::tool("toolu_1", "file contents"),
            ],
        );
        request.system_sections = vec![
            SystemSection::new("core", "CORE"),
            SystemSection::new("volatile", "VOLATILE"),
        ];
        request.system = Some("CORE\n\nVOLATILE".to_string());
        request.system_stable_prefix = Some("CORE".to_string());
        request.cache = Some(crate::PromptCacheConfig::new(
            true,
            CacheTtl::FiveMinutes,
            false,
        ));
        let (_server, body) = capture_body(request).await;
        let last = body["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(last["role"], "user");
        assert_eq!(last["content"][0]["type"], "tool_result");
        assert_eq!(last["content"][0]["tool_use_id"], "toolu_1");
        assert_eq!(last["content"][0]["content"], "file contents");
        assert_eq!(
            last["content"][0]["cache_control"]["type"],
            json!("ephemeral")
        );
        assert_eq!(count_cache_controls(&body), 2);
    }

    #[tokio::test]
    async fn automatic_caching_without_tools_uses_core_project_and_auto_only() {
        let mut request = ChatRequest::new("claude-test", vec![ChatMessage::user("inspect")]);
        request.system_sections = cache_sections();
        request.system = Some(render_sections(&cache_sections()));
        request.cache = Some(crate::PromptCacheConfig::new(
            true,
            CacheTtl::FiveMinutes,
            true,
        ));
        let (_server, body) = capture_body(request).await;
        assert!(body.get("tools").is_none());
        assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(body["system"][1]["cache_control"]["type"], "ephemeral");
        assert!(body["system"][2].get("cache_control").is_none());
        assert_eq!(count_cache_controls(&body), 3);
    }

    #[tokio::test]
    async fn explicit_tail_mode_without_messages_stays_under_the_limit() {
        let mut request = ChatRequest::new("claude-test", Vec::new());
        request.system_sections = vec![
            SystemSection::new("core", "CORE"),
            SystemSection::new("project", "PROJECT"),
        ];
        request.system = Some("CORE\n\nPROJECT".to_string());
        request.cache = Some(crate::PromptCacheConfig::new(
            true,
            CacheTtl::FiveMinutes,
            false,
        ));
        let (_server, body) = capture_body(request).await;
        assert!(body.get("cache_control").is_none());
        assert_eq!(body["messages"].as_array().unwrap().len(), 0);
        assert_eq!(count_cache_controls(&body), 2);
    }

    #[tokio::test]
    async fn rejected_one_hour_ttl_is_an_actionable_error_not_a_silent_downgrade() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(ResponseTemplate::new(400).set_body_string(
                "{\"error\":{\"message\":\"cache_control.ttl: 1h is not supported for this model\"}}",
            ))
            .mount(&server)
            .await;
        let provider = AnthropicProvider::with_base_url(
            "test",
            format!("{}/v1", server.uri()),
            Some("test-key".to_string()),
        );
        let mut request = cache_request();
        request.cache = Some(crate::PromptCacheConfig::new(true, CacheTtl::OneHour, true));
        let error = provider.stream_chat(request).await.err().unwrap();
        let message = error.to_string();
        assert!(message.contains("1h prompt-cache TTL"), "{message}");
        assert!(message.contains("vp cache-policy-set"), "{message}");
        assert!(message.contains("No silent downgrade"), "{message}");
    }

    #[tokio::test]
    async fn unrelated_http_errors_with_one_hour_policy_stay_provider_errors() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(400)
                    .set_body_string("{\"error\":{\"message\":\"max_tokens is required\"}}"),
            )
            .mount(&server)
            .await;
        let provider = AnthropicProvider::with_base_url(
            "test",
            format!("{}/v1", server.uri()),
            Some("test-key".to_string()),
        );
        let mut request = cache_request();
        request.cache = Some(crate::PromptCacheConfig::new(true, CacheTtl::OneHour, true));
        let error = provider.stream_chat(request).await.err().unwrap();
        assert!(matches!(error, ProviderError::Api { status: 400, .. }));
    }

    #[tokio::test]
    async fn retries_rate_limits() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(429)
                    .insert_header("retry-after", "0")
                    .set_body_string("slow down"),
            )
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(concat!(
                        "event: content_block_delta\n",
                        "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
                        "event: message_stop\n",
                        "data: {\"type\":\"message_stop\"}\n\n",
                    )),
            )
            .mount(&server)
            .await;

        let provider = AnthropicProvider::with_base_url(
            "test",
            format!("{}/v1", server.uri()),
            Some("test-key".to_string()),
        );
        let mut stream = provider
            .stream_chat(ChatRequest::new(
                "claude-test",
                vec![ChatMessage::user("hi")],
            ))
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item.unwrap());
        }
        assert!(events.contains(&StreamEvent::TextDelta("ok".to_string())));
        assert_eq!(events.last(), Some(&StreamEvent::Done));
    }

    #[tokio::test]
    async fn parses_streamed_tool_use() {
        let server = MockServer::start().await;
        let body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":9}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"README.md\\\"}\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(header("x-api-key", "test-key"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body),
            )
            .mount(&server)
            .await;

        let provider = AnthropicProvider::with_base_url(
            "test",
            format!("{}/v1", server.uri()),
            Some("test-key".to_string()),
        );
        let mut request =
            ChatRequest::new("claude-test", vec![ChatMessage::user("read the readme")]);
        request.tools = vec![crate::ToolSchema {
            name: "read_file".to_string(),
            description: "Read a file".to_string(),
            parameters: json!({"type": "object"}),
        }];
        let mut stream = provider.stream_chat(request).await.unwrap();
        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item.unwrap());
        }
        assert!(events.contains(&StreamEvent::ToolCall(ToolCall {
            id: "toolu_1".to_string(),
            name: "read_file".to_string(),
            arguments: "{\"path\":\"README.md\"}".to_string(),
        })));
        assert_eq!(events.last(), Some(&StreamEvent::Done));
    }

    async fn spawn_slow_anthropic_sse() -> std::net::SocketAddr {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut request = vec![0u8; 8192];
            let _ = socket.read(&mut request).await;
            let _ = socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
                )
                .await;
            for event in [
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12}}}\n\n",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"first\"}}\n\n",
            ] {
                let _ = socket
                    .write_all(format!("{:x}\r\n{event}\r\n", event.len()).as_bytes())
                    .await;
            }
            let _ = socket.flush().await;
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let event = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
            let _ = socket
                .write_all(format!("{:x}\r\n{event}\r\n", event.len()).as_bytes())
                .await;
            let _ = socket.write_all(b"0\r\n\r\n").await;
        });
        address
    }

    #[tokio::test]
    async fn preempts_a_slow_anthropic_stream_between_chunks() {
        let address = spawn_slow_anthropic_sse().await;
        let provider = AnthropicProvider::with_base_url(
            "test",
            format!("http://{address}/v1"),
            Some("test-key".to_string()),
        );
        let token = crate::PreemptToken::disabled();
        let mut stream = provider
            .stream_chat_preemptible(
                ChatRequest::new("claude-test", vec![ChatMessage::user("hi")]),
                Some(token.clone()),
            )
            .await
            .unwrap();
        let started = std::time::Instant::now();
        let mut text = String::new();
        let mut error = None;
        while let Some(item) = stream.next().await {
            match item {
                Ok(StreamEvent::TextDelta(delta)) => {
                    text.push_str(&delta);
                    if text == "first" {
                        token.trigger(
                            crate::PreemptReason::Explicit,
                            crate::PreemptPhase::Provider,
                            false,
                        );
                    }
                }
                Ok(_) => {}
                Err(item) => {
                    error = Some(item);
                    break;
                }
            }
        }
        assert_eq!(text, "first");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(matches!(
            error,
            Some(ProviderError::Preempted { reason, phase, .. })
                if reason == "explicit" && phase == "provider"
        ));
    }
    #[tokio::test]
    async fn tail_memory_falls_back_to_a_stable_user_message() {
        let mut request = cache_request();
        request.tail_sections = vec![crate::SystemSection::new("tail/memory", "MEMORY BRIEF")];
        let (_server, body) = capture_body(request).await;
        let messages = body["messages"].as_array().unwrap();
        // The conversation stays exact and the memory brief is a final user
        // message, never part of the top-level system blocks.
        assert_eq!(messages.last().unwrap()["role"], json!("user"));
        assert_eq!(
            messages.last().unwrap()["content"],
            json!("[memory]\n\nMEMORY BRIEF")
        );
        let system = body["system"].to_string();
        assert!(!system.contains("MEMORY BRIEF"));
    }

    #[tokio::test]
    async fn anthropic_does_not_follow_cross_host_redirect_or_forward_api_key() {
        let target = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string("unexpected"))
            .mount(&target)
            .await;
        let source = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(307)
                    .insert_header("location", format!("{}/v1/messages", target.uri())),
            )
            .mount(&source)
            .await;
        let provider = AnthropicProvider::with_base_url(
            "test",
            format!("{}/v1", source.uri()),
            Some("anthropic-super-secret-key".to_string()),
        );
        let error = match provider
            .stream_chat(ChatRequest::new(
                "claude-test",
                vec![ChatMessage::user("hi")],
            ))
            .await
        {
            Ok(_) => panic!("redirect must not be followed"),
            Err(error) => error,
        };
        assert!(matches!(error, ProviderError::Api { status: 307, .. }));
        let received = target.received_requests().await.unwrap_or_default();
        assert!(
            received.is_empty(),
            "redirect target must never receive the request or x-api-key"
        );
    }

    #[tokio::test]
    async fn anthropic_complete_input_start_block_keeps_arguments() {
        let server = anthropic_sse_server(concat!(
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"write_file\",\"input\":{\"path\":\"a.txt\",\"content\":\"hello\"}}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":5}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        ))
        .await;
        let events = drain_anthropic(
            &test_provider(&server),
            ChatRequest::new("claude-test", vec![ChatMessage::user("hi")]),
        )
        .await;
        let calls: Vec<ToolCall> = events
            .iter()
            .filter_map(|event| match event {
                Ok(StreamEvent::ToolCall(call)) => Some(call.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(calls.len(), 1);
        let args: Value = serde_json::from_str(&calls[0].arguments).expect("valid args");
        assert_eq!(args["path"], json!("a.txt"));
        assert_eq!(args["content"], json!("hello"));
    }

    #[tokio::test]
    async fn anthropic_delta_replaces_start_input_without_doubling() {
        let server = anthropic_sse_server(concat!(
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"b.txt\\\"}\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":5}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        ))
        .await;
        let events = drain_anthropic(
            &test_provider(&server),
            ChatRequest::new("claude-test", vec![ChatMessage::user("hi")]),
        )
        .await;
        let call = events
            .iter()
            .find_map(|event| match event {
                Ok(StreamEvent::ToolCall(call)) => Some(call.clone()),
                _ => None,
            })
            .expect("tool call");
        assert_eq!(call.arguments, "{\"path\":\"b.txt\"}");
    }

    #[tokio::test]
    async fn anthropic_bounds_error_body_and_reports_non_stream_json_detail() {
        let server = MockServer::start().await;
        let huge = format!(
            "{{\"error\":{{\"message\":\"bad api_key=topsecret\"}},\"pad\":\"{}\"}}",
            "x".repeat(200_000)
        );
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(ResponseTemplate::new(400).set_body_string(huge))
            .mount(&server)
            .await;
        let error = test_provider(&server)
            .stream_chat(ChatRequest::new(
                "claude-test",
                vec![ChatMessage::user("hi")],
            ))
            .await
            .err()
            .expect("api error");
        let ProviderError::Api { status, body } = error else {
            panic!("expected api error");
        };
        assert_eq!(status, 400);
        assert!(body.len() <= 8_020);
        assert!(!body.contains("topsecret"));

        let json_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                "{\"error\":{\"message\":\"overloaded: api_key=leakme\"}}",
                "application/json",
            ))
            .mount(&json_server)
            .await;
        let error = test_provider(&json_server)
            .stream_chat(ChatRequest::new(
                "claude-test",
                vec![ChatMessage::user("hi")],
            ))
            .await
            .err()
            .expect("json error");
        let message = error.to_string();
        assert!(message.contains("overloaded"), "{message}");
        assert!(!message.contains("leakme"), "{message}");
    }

    #[tokio::test]
    async fn anthropic_bounds_oversized_sse_event() {
        let server = MockServer::start().await;
        let oversized = format!(
            "data: {{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"text_delta\",\"text\":\"{}\"}}}}\n\n",
            "a".repeat(crate::sse::MAX_SSE_EVENT_BYTES + 1024)
        );
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(oversized),
            )
            .mount(&server)
            .await;
        let mut stream = test_provider(&server)
            .stream_chat(ChatRequest::new(
                "claude-test",
                vec![ChatMessage::user("hi")],
            ))
            .await
            .expect("stream setup");
        let mut error = None;
        while let Some(item) = stream.next().await {
            if let Err(item) = item {
                error = Some(item);
                break;
            }
        }
        let error = error.expect("oversized event error");
        assert!(matches!(error, ProviderError::Limit(_)), "{error:?}");
    }
}
