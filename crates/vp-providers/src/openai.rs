use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::canonical::{
    ProviderCacheCapabilities, ProviderWire, TailSystemCapability,
    looks_like_tail_system_rejection, openai_wire_messages,
};
use crate::{
    ChatRequest, EventStream, Provider, ProviderError, StreamEvent, ToolCall, openai_usage,
    provider_client,
};

/// Adapter for OpenAI's chat completions API and compatible endpoints:
/// OpenAI, DeepSeek, OpenRouter, LM Studio, Ollama, llama.cpp server, vLLM.
pub struct OpenAiCompatibleProvider {
    id: String,
    base_url: String,
    api_key: Option<String>,
    client: reqwest::Client,
    /// Prompt-layout capability, never a routing decision. The default is the
    /// OpenAI-compatible trailing-system form; a server that rejects it is
    /// downgraded to the stable `[memory]` user fallback for later calls.
    capabilities: ProviderCacheCapabilities,
    tail_system_fallback_used: AtomicBool,
    /// Remembered after a 400 rejecting `stream_options` so older servers do
    /// not pay a failed request on every turn (PC-14).
    stream_options_rejected: AtomicBool,
}

impl OpenAiCompatibleProvider {
    pub fn new(
        id: impl Into<String>,
        base_url: impl Into<String>,
        api_key: Option<String>,
    ) -> Self {
        Self {
            id: id.into(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            client: provider_client(),
            capabilities: ProviderCacheCapabilities::openai_compatible(),
            tail_system_fallback_used: AtomicBool::new(false),
            stream_options_rejected: AtomicBool::new(false),
        }
    }

    pub fn local(id: impl Into<String>, base_url: impl Into<String>) -> Self {
        Self::new(id, base_url, None)
    }

    /// Force the tail-memory shape for a server with unusual role rules. This
    /// is a prompt-layout capability, not model routing.
    pub fn with_tail_system_capability(mut self, capability: TailSystemCapability) -> Self {
        self.capabilities.tail_system = capability;
        self
    }

    fn endpoint(&self) -> String {
        format!("{}/chat/completions", self.base_url)
    }

    fn effective_capabilities(&self) -> ProviderCacheCapabilities {
        if self.tail_system_fallback_used.load(Ordering::Relaxed) {
            ProviderCacheCapabilities::new(
                ProviderWire::OpenAiCompatible,
                TailSystemCapability::Unsupported,
            )
        } else {
            self.capabilities
        }
    }

    async fn send_body(
        &self,
        body: &Value,
        preempt: Option<&crate::PreemptToken>,
    ) -> Result<reqwest::Response, ProviderError> {
        crate::send_with_retry_preemptible(
            || {
                let mut builder = self.client.post(self.endpoint()).json(body);
                if let Some(api_key) = &self.api_key {
                    builder = builder.bearer_auth(api_key);
                }
                builder
            },
            preempt,
        )
        .await
    }
}

#[async_trait]
impl Provider for OpenAiCompatibleProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn cache_capabilities(&self) -> ProviderCacheCapabilities {
        self.effective_capabilities()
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

impl OpenAiCompatibleProvider {
    async fn stream_chat_inner(
        &self,
        request: ChatRequest,
        preempt: Option<crate::PreemptToken>,
    ) -> Result<EventStream, ProviderError> {
        let mut capabilities = self.effective_capabilities();
        let mut strip_stream_options = self.stream_options_rejected.load(Ordering::Relaxed);
        let mut tail_fallback_attempted = false;
        let response = loop {
            let body = openai_body(&request, capabilities, strip_stream_options);
            match self.send_body(&body, preempt.as_ref()).await {
                Ok(response) => break response,
                Err(ProviderError::Api {
                    status,
                    body: error_body,
                }) if status == 400
                    && !strip_stream_options
                    && body.get("stream_options").is_some()
                    && !looks_like_tail_system_rejection(status, &error_body) =>
                {
                    // Some OpenAI-compatible servers reject optional stream
                    // metadata; fall back once so older local servers still
                    // work. The message bytes are unchanged, and the rejection
                    // is remembered for later calls (PC-14).
                    strip_stream_options = true;
                    self.stream_options_rejected.store(true, Ordering::Relaxed);
                }
                Err(ProviderError::Api {
                    status,
                    body: error_body,
                }) if !tail_fallback_attempted
                    && capabilities.tail_system.accepts_system()
                    && looks_like_tail_system_rejection(status, &error_body) =>
                {
                    // A server rejected a mid-history system message. Rebuild
                    // with the stable `[memory]` user fallback. The request
                    // never rewrites earlier content; only the memory anchor's
                    // role changes, and the capability is downgraded for later
                    // calls so the runtime telemetry is honest.
                    self.tail_system_fallback_used
                        .store(true, Ordering::Relaxed);
                    capabilities = self.effective_capabilities();
                    tail_fallback_attempted = true;
                }
                Err(error) => return Err(error),
            }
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
            let mut tool_calls: BTreeMap<usize, ToolCall> = BTreeMap::new();
            let mut text_bytes: usize = 0;
            let mut argument_bytes: usize = 0;
            let mut saw_done = false;
            // A terminal provider error ends the stream after the error event;
            // it must never be followed by ToolCall/Done events (PR-15).
            let mut terminated = false;
            // The provider's cumulative usage is buffered and emitted once, so
            // a provider that repeats the same cumulative object cannot be
            // counted twice by additive consumers.
            let mut pending_usage: Option<StreamEvent> = None;
            // The terminal choice state. `[DONE]` alone is not proof of a
            // complete answer: max-token truncation, content filtering, and
            // refusals all end the SSE stream normally.
            let mut finish_reason: Option<String> = None;
            let mut stream = stream;
            loop {
                let next = match &preempt {
                    Some(token) => tokio::select! {
                        _ = token.cancelled() => {
                            if let Some(usage) = pending_usage.take() {
                                yield Ok(usage);
                            }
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
                        if let Some(usage) = pending_usage.take() {
                            yield Ok(usage);
                        }
                        yield Err(error);
                        terminated = true;
                        break;
                    }
                    Ok(event) => {
                        if event.data.trim() == "[DONE]" {
                            saw_done = true;
                            break;
                        }
                        let value: Value = match serde_json::from_str(&event.data) {
                            Ok(value) => value,
                            Err(error) => {
                                yield Err(ProviderError::Parse(error.to_string()));
                                terminated = true;
                                break;
                            }
                        };
                        if let Some(error) = value.get("error") {
                            // Accounting for an already-billed attempt stays
                            // honest; the error is still terminal.
                            if let Some(usage) = pending_usage.take() {
                                yield Ok(usage);
                            }
                            yield Err(ProviderError::Api {
                                status: 200,
                                body: crate::redact_provider_body(&error.to_string()),
                            });
                            terminated = true;
                            break;
                        }
                        if let Some(reason) = value
                            .pointer("/choices/0/finish_reason")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|reason| !reason.is_empty())
                        {
                            finish_reason = Some(reason.to_string());
                        }
                        // `delta.content` is normally a string; some compatible
                        // servers send an array of content parts. Concatenate
                        // the text parts instead of silently dropping them.
                        let content_text = match value.pointer("/choices/0/delta/content") {
                            Some(Value::String(text)) => Some(text.clone()),
                            Some(Value::Array(parts)) => {
                                let joined = parts
                                    .iter()
                                    .filter_map(|part| match part {
                                        Value::String(text) => Some(text.as_str()),
                                        Value::Object(map) => map
                                            .get("text")
                                            .and_then(Value::as_str),
                                        _ => None,
                                    })
                                    .collect::<String>();
                                (!joined.is_empty()).then_some(joined)
                            }
                            _ => None,
                        };
                        if let Some(text) = content_text.filter(|text| !text.is_empty()) {
                            text_bytes = text_bytes.saturating_add(text.len());
                            if text_bytes > crate::MAX_STREAM_TEXT_BYTES {
                                if let Some(usage) = pending_usage.take() {
                                    yield Ok(usage);
                                }
                                yield Err(ProviderError::Limit(format!(
                                    "provider stream text exceeded {} bytes",
                                    crate::MAX_STREAM_TEXT_BYTES
                                )));
                                terminated = true;
                                break;
                            }
                            yield Ok(StreamEvent::TextDelta(text));
                        }
                        if let Some(calls) = value
                            .pointer("/choices/0/delta/tool_calls")
                            .and_then(Value::as_array)
                        {
                            for (position, call) in calls.iter().enumerate() {
                                // Some OpenAI-compatible servers omit `index`
                                // for a single tool call. Default missing
                                // indices deterministically (position, or a
                                // matching existing id) instead of dropping the
                                // call (PC-15).
                                let index = call
                                    .get("index")
                                    .and_then(Value::as_u64)
                                    .map(|index| index as usize)
                                    .or_else(|| {
                                        let id = call.get("id").and_then(Value::as_str)?;
                                        (!id.is_empty()).then(|| {
                                            tool_calls
                                                .iter()
                                                .find(|(_, existing)| existing.id == id)
                                                .map(|(index, _)| *index)
                                        })?
                                    })
                                    .or_else(|| {
                                        if calls.len() == 1 && tool_calls.len() == 1 {
                                            tool_calls.keys().next().copied()
                                        } else {
                                            Some(position)
                                        }
                                    })
                                    .unwrap_or(position);
                                if !tool_calls.contains_key(&index)
                                    && tool_calls.len() >= crate::MAX_TOOL_CALLS_PER_TURN
                                {
                                    if let Some(usage) = pending_usage.take() {
                                        yield Ok(usage);
                                    }
                                    yield Err(ProviderError::Limit(format!(
                                        "provider stream exceeded {} tool calls",
                                        crate::MAX_TOOL_CALLS_PER_TURN
                                    )));
                                    terminated = true;
                                    break;
                                }
                                let entry = tool_calls
                                    .entry(index)
                                    .or_insert_with(|| ToolCall {
                                        id: String::new(),
                                        name: String::new(),
                                        arguments: String::new(),
                                    });
                                if let Some(id) = call
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .filter(|id| !id.is_empty())
                                {
                                    entry.id = id.to_string();
                                }
                                if let Some(name) = call
                                    .pointer("/function/name")
                                    .and_then(Value::as_str)
                                    .filter(|name| !name.is_empty())
                                {
                                    if entry.name.is_empty() {
                                        entry.name = name.to_string();
                                    } else if name.starts_with(entry.name.as_str()) {
                                        // Cumulative/complete name chunk.
                                        entry.name = name.to_string();
                                    } else if name != entry.name {
                                        // Split name chunks.
                                        entry.name.push_str(name);
                                    }
                                }
                                if let Some(arguments) = call
                                    .pointer("/function/arguments")
                                    .and_then(Value::as_str)
                                {
                                    // Gateways use both JSON deltas and cumulative snapshots.
                                    // A valid snapshot which extends the current partial value
                                    // replaces it; otherwise preserve the real delta stream.
                                    if !arguments.is_empty() {
                                        let incoming_json = serde_json::from_str::<Value>(arguments).ok();
                                        let current_json = serde_json::from_str::<Value>(&entry.arguments).ok();
                                        let same_json = incoming_json.is_some()
                                            && current_json.as_ref() == incoming_json.as_ref();
                                        let cumulative = incoming_json.is_some()
                                            && !entry.arguments.is_empty()
                                            && (current_json.is_none()
                                                || current_json.is_some()
                                                    && arguments.len() >= entry.arguments.len()
                                                || arguments
                                                    .trim_start()
                                                    .starts_with(entry.arguments.trim()));
                                        if same_json {
                                            // Repeated complete snapshot, including harmless
                                            // whitespace differences.
                                        } else if cumulative {
                                            argument_bytes = argument_bytes.saturating_sub(entry.arguments.len());
                                            entry.arguments.clear();
                                        }
                                        if !same_json {
                                            argument_bytes = argument_bytes.saturating_add(arguments.len());
                                        }
                                        if !same_json && argument_bytes > crate::MAX_TOOL_ARGUMENT_BYTES {
                                            if let Some(usage) = pending_usage.take() {
                                                yield Ok(usage);
                                            }
                                            yield Err(ProviderError::Limit(format!(
                                                "tool call arguments exceeded {} bytes",
                                                crate::MAX_TOOL_ARGUMENT_BYTES
                                            )));
                                            terminated = true;
                                            break;
                                        }
                                        if !same_json {
                                            entry.arguments.push_str(arguments);
                                        }
                                    }
                                }
                            }
                            if terminated {
                                break;
                            }
                        }
                        if let Some(usage) = openai_usage(&value) {
                            // Cumulative usage: keep only the newest snapshot.
                            pending_usage = Some(usage);
                        }
                    }
                }
            }
            if terminated {
                return;
            }
            if let Some(reason) = finish_reason.as_deref()
                && let Some(error) = completion_failure(&provider_id, reason)
            {
                // The provider reported usage for a turn that is not usable.
                // Record it, but never emit the buffered tool calls or `Done`.
                if let Some(usage) = pending_usage.take() {
                    yield Ok(usage);
                }
                yield Err(error);
                return;
            }
            if let Some(usage) = pending_usage.take() {
                yield Ok(usage);
            }
            if !saw_done {
                yield Err(ProviderError::Stream(
                    "provider stream ended before [DONE]".into(),
                ));
                return;
            }
            for (index, mut call) in tool_calls {
                if !call.name.is_empty() {
                    if call.id.is_empty() {
                        call.id = crate::fallback_tool_call_id(index);
                    }
                    yield Ok(StreamEvent::ToolCall(call));
                }
            }
            yield Ok(StreamEvent::Done);
        };

        Ok(Box::pin(mapped))
    }
}

fn openai_body(
    request: &ChatRequest,
    capabilities: ProviderCacheCapabilities,
    strip_stream_options: bool,
) -> Value {
    let messages = openai_wire_messages(request, capabilities);
    let mut body = json!({
        "model": request.model,
        "messages": messages,
        "stream": true,
    });
    if !strip_stream_options {
        body["stream_options"] = json!({"include_usage": true});
    }
    if let Some(max_tokens) = request.max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    if let Some(temperature) = request.temperature {
        body["temperature"] = json!(temperature);
    }
    if !request.tools.is_empty() {
        // Tool definitions are part of the prefix. Sort by name so a registry
        // iteration-order change cannot silently move the cache boundary or
        // make equivalent runs non-comparable.
        let mut tools = request.tools.iter().collect::<Vec<_>>();
        tools.sort_by(|left, right| left.name.cmp(&right.name));
        body["tools"] = json!(
            tools
                .iter()
                .map(|tool| json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    }
                }))
                .collect::<Vec<_>>()
        );
        body["tool_choice"] = json!("auto");
    }
    body
}

/// Classify the terminal OpenAI `finish_reason`. Only values that mean "the
/// model finished the answer" are accepted. Truncation, filtering, refusals,
/// and unknown vendor reasons are explicit provider failures: partial text or
/// tool arguments from such a turn must not be treated as a successful
/// completion.
fn completion_failure(provider_id: &str, reason: &str) -> Option<ProviderError> {
    let detail = match reason {
        "stop" | "tool_calls" | "function_call" => return None,
        "length" => "the response reached the provider max-token limit and is truncated",
        "content_filter" => "the provider filtered the response content",
        "refusal" => "the provider refused to complete the request",
        _ => {
            let message = format!(
                "provider `{provider_id}` ended the stream with unrecognized finish_reason \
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
        "provider `{provider_id}` ended the stream with finish_reason `{reason}`: {detail}. \
         Partial output is kept, but the turn is not a successful completion and buffered \
         tool calls were discarded"
    );
    if reason == "length" {
        Some(ProviderError::OutputTruncated {
            provider: provider_id.to_string(),
            reason: reason.to_string(),
            message,
        })
    } else if reason == "content_filter" {
        Some(ProviderError::ContentFiltered {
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

/// A deterministic in-memory provider used by tests and dry runs.
pub struct ScriptedProvider {
    id: String,
    events: Vec<StreamEvent>,
}

impl ScriptedProvider {
    pub fn new(id: impl Into<String>, events: Vec<StreamEvent>) -> Self {
        Self {
            id: id.into(),
            events,
        }
    }
}

#[async_trait]
impl Provider for ScriptedProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn stream_chat(&self, _request: ChatRequest) -> Result<EventStream, ProviderError> {
        let events = self.events.clone();
        Ok(Box::pin(stream::iter(events.into_iter().map(Ok))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ChatMessage;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn parses_openai_sse_stream() {
        let server = MockServer::start().await;
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" world\"}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":3}}\n\n",
            "data: [DONE]\n\n"
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body),
            )
            .mount(&server)
            .await;

        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let mut stream = provider
            .stream_chat(ChatRequest::new(
                "test-model",
                vec![ChatMessage::user("hi")],
            ))
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item.unwrap());
        }
        assert_eq!(
            events,
            vec![
                StreamEvent::TextDelta("Hello".to_string()),
                StreamEvent::TextDelta(" world".to_string()),
                StreamEvent::Usage {
                    input_tokens: 12,
                    output_tokens: 3,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                },
                StreamEvent::Done,
            ]
        );
    }

    #[tokio::test]
    async fn parses_openai_cached_prompt_tokens() {
        let server = MockServer::start().await;
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"cached\"}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":5,\"prompt_tokens_details\":{\"cached_tokens\":8,\"cache_write_tokens\":2}}}\n\n",
            "data: [DONE]\n\n"
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body),
            )
            .mount(&server)
            .await;

        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let mut stream = provider
            .stream_chat(ChatRequest::new(
                "test-model",
                vec![ChatMessage::user("hi")],
            ))
            .await
            .unwrap();
        let mut usage = None;
        while let Some(item) = stream.next().await {
            if let StreamEvent::Usage {
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens,
            } = item.unwrap()
            {
                usage = Some((
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                ));
            }
        }
        assert_eq!(usage, Some((20, 5, 8, 2)));
    }

    #[tokio::test]
    async fn requests_stream_usage_metadata() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                        "data: [DONE]\n\n"
                    )),
            )
            .mount(&server)
            .await;

        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let _ = provider
            .stream_chat(ChatRequest::new(
                "test-model",
                vec![ChatMessage::user("hi")],
            ))
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(body["stream_options"]["include_usage"], true);
    }

    #[tokio::test]
    async fn parses_streamed_tool_calls() {
        let server = MockServer::start().await;
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"README.md\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body),
            )
            .mount(&server)
            .await;

        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let mut request =
            ChatRequest::new("test-model", vec![ChatMessage::user("read the readme")]);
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
            id: "call_1".to_string(),
            name: "read_file".to_string(),
            arguments: "{\"path\":\"README.md\"}".to_string(),
        })));
        assert_eq!(events.last(), Some(&StreamEvent::Done));
    }

    async fn openai_sse_server(body: &str) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body),
            )
            .mount(&server)
            .await;
        server
    }

    async fn drain_openai(
        server: &MockServer,
    ) -> Vec<std::result::Result<StreamEvent, ProviderError>> {
        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let mut stream = provider
            .stream_chat(ChatRequest::new(
                "test-model",
                vec![ChatMessage::user("hi")],
            ))
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item);
        }
        events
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

    fn has_done(events: &[std::result::Result<StreamEvent, ProviderError>]) -> bool {
        events
            .iter()
            .any(|event| matches!(event, Ok(StreamEvent::Done)))
    }

    #[tokio::test]
    async fn openai_length_finish_reason_is_not_success() {
        let server = openai_sse_server(concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":3}}\n\n",
            "data: [DONE]\n\n"
        ))
        .await;
        let events = drain_openai(&server).await;
        assert!(events.iter().any(|event| matches!(
            event,
            Ok(StreamEvent::TextDelta(text)) if text == "partial"
        )));
        assert!(!has_done(&events), "length must not report Done");
        let message = stream_error_message(&events);
        assert!(message.contains("length"), "{message}");
        assert!(message.contains("truncated"), "{message}");
        // The provider-billed usage is preserved even though the turn failed.
        assert!(events.iter().any(|event| matches!(
            event,
            Ok(StreamEvent::Usage {
                input_tokens: 12,
                output_tokens: 3,
                ..
            })
        )));
    }

    #[tokio::test]
    async fn openai_content_filter_finish_reason_is_not_success() {
        let server = openai_sse_server(concat!(
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"content_filter\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":0}}\n\n",
            "data: [DONE]\n\n"
        ))
        .await;
        let events = drain_openai(&server).await;
        assert!(!has_done(&events), "content_filter must not report Done");
        let message = stream_error_message(&events);
        assert!(message.contains("content_filter"), "{message}");
        assert!(message.contains("filtered"), "{message}");
        assert!(events.iter().any(|event| matches!(
            event,
            Err(ProviderError::ContentFiltered { reason, .. }) if reason == "content_filter"
        )));
    }

    #[tokio::test]
    async fn openai_stop_finish_reason_completes() {
        let server = openai_sse_server(concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        ))
        .await;
        let events = drain_openai(&server).await;
        assert!(events.iter().all(std::result::Result::is_ok));
        assert!(matches!(events.last(), Some(Ok(StreamEvent::Done))));
    }

    #[tokio::test]
    async fn openai_tool_calls_finish_reason_is_accepted() {
        let server = openai_sse_server(concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        ))
        .await;
        let events = drain_openai(&server).await;
        assert!(events.iter().all(std::result::Result::is_ok));
        assert!(events.iter().any(|event| matches!(
            event,
            Ok(StreamEvent::ToolCall(call)) if call.id == "call_1"
        )));
        assert!(matches!(events.last(), Some(Ok(StreamEvent::Done))));
    }

    #[tokio::test]
    async fn openai_truncated_tool_arguments_are_not_emitted() {
        let server = openai_sse_server(concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"write_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
            "data: [DONE]\n\n"
        ))
        .await;
        let events = drain_openai(&server).await;
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Ok(StreamEvent::ToolCall(_)))),
            "a truncated tool call must never be executable"
        );
        assert!(!has_done(&events));
        assert!(stream_error_message(&events).contains("length"));
    }

    #[tokio::test]
    async fn openai_unknown_finish_reason_is_not_success() {
        let server = openai_sse_server(concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"},\"finish_reason\":\"mystery\"}]}\n\n",
            "data: [DONE]\n\n"
        ))
        .await;
        let events = drain_openai(&server).await;
        assert!(!has_done(&events));
        let message = stream_error_message(&events);
        assert!(message.contains("mystery"), "{message}");
        assert!(message.contains("unrecognized"), "{message}");
        assert!(events.iter().any(|event| matches!(
            event,
            Err(ProviderError::UnknownCompletion { reason, .. }) if reason == "mystery"
        )));
    }

    #[tokio::test]
    async fn openai_repeated_usage_is_not_double_counted() {
        let server = openai_sse_server(concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2}}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":4}}\n\n",
            "data: [DONE]\n\n"
        ))
        .await;
        let events = drain_openai(&server).await;
        let usage = events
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
            .collect::<Vec<_>>();
        assert_eq!(usage, vec![(10, 4, 0, 0)]);
        assert!(matches!(events.last(), Some(Ok(StreamEvent::Done))));
    }

    #[tokio::test]
    async fn openai_in_stream_error_is_terminal() {
        let server = openai_sse_server(concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
            "data: {\"error\":{\"message\":\"backend unavailable\"}}\n\n",
            "data: [DONE]\n\n"
        ))
        .await;
        let events = drain_openai(&server).await;
        assert!(!has_done(&events));
        assert!(matches!(
            events.iter().find_map(|event| event.as_ref().err()),
            Some(ProviderError::Api { status: 200, .. })
        ));
        assert_eq!(
            events.iter().filter(|event| event.is_err()).count(),
            1,
            "a terminal error must not be repeated"
        );
    }

    #[tokio::test]
    async fn errors_when_stream_ends_without_done() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
                    ),
            )
            .mount(&server)
            .await;
        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let mut stream = provider
            .stream_chat(ChatRequest::new(
                "test-model",
                vec![ChatMessage::user("hi")],
            ))
            .await
            .unwrap();
        let mut error = None;
        while let Some(item) = stream.next().await {
            if let Err(provider_error) = item {
                error = Some(provider_error);
            }
        }
        assert!(matches!(error, Some(ProviderError::Stream(_))));
    }

    #[tokio::test]
    async fn surfaces_provider_error_objects() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string("data: {\"error\":{\"message\":\"backend unavailable\"}}\n\n"),
            )
            .mount(&server)
            .await;
        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let mut stream = provider
            .stream_chat(ChatRequest::new(
                "test-model",
                vec![ChatMessage::user("hi")],
            ))
            .await
            .unwrap();
        let mut error = None;
        while let Some(item) = stream.next().await {
            if let Err(provider_error) = item {
                error = Some(provider_error);
            }
        }
        assert!(matches!(
            error,
            Some(ProviderError::Api { status: 200, .. })
        ));
    }

    #[tokio::test]
    async fn rejects_non_sse_success_response() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                "{\"choices\":[{\"message\":{\"content\":\"ok\"}}]}",
                "application/json",
            ))
            .mount(&server)
            .await;
        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let error = match provider
            .stream_chat(ChatRequest::new(
                "test-model",
                vec![ChatMessage::user("hi")],
            ))
            .await
        {
            Ok(_) => panic!("expected non-SSE rejection"),
            Err(error) => error,
        };
        assert!(matches!(error, ProviderError::Unsupported(_)));
    }

    #[tokio::test]
    async fn assigns_an_id_when_the_provider_omits_one() {
        let server = MockServer::start().await;
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":\"read_file\",\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: [DONE]\n\n"
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(body),
            )
            .mount(&server)
            .await;
        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let mut stream = provider
            .stream_chat(ChatRequest::new(
                "test-model",
                vec![ChatMessage::user("hi")],
            ))
            .await
            .unwrap();
        let mut tool_call = None;
        while let Some(item) = stream.next().await {
            if let Ok(StreamEvent::ToolCall(call)) = item {
                tool_call = Some(call);
            }
        }
        let tool_call = tool_call.expect("tool call");
        assert!(tool_call.id.starts_with("call_0_"));
        assert_eq!(tool_call.name, "read_file");
    }

    #[tokio::test]
    async fn retries_transient_http_errors() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(503)
                    .insert_header("retry-after", "0")
                    .set_body_string("busy"),
            )
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"recovered\"}}]}\n\n",
                        "data: [DONE]\n\n"
                    )),
            )
            .mount(&server)
            .await;

        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let mut stream = provider
            .stream_chat(ChatRequest::new(
                "test-model",
                vec![ChatMessage::user("hi")],
            ))
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item.unwrap());
        }
        assert_eq!(
            events,
            vec![
                StreamEvent::TextDelta("recovered".to_string()),
                StreamEvent::Done,
            ]
        );
    }

    #[tokio::test]
    async fn does_not_retry_auth_errors() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(401).set_body_string("nope"))
            .expect(1)
            .mount(&server)
            .await;
        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let error = match provider
            .stream_chat(ChatRequest::new(
                "test-model",
                vec![ChatMessage::user("hi")],
            ))
            .await
        {
            Ok(_) => panic!("expected HTTP error"),
            Err(error) => error,
        };
        assert!(matches!(error, ProviderError::Api { status: 401, .. }));
    }

    async fn capture_openai_body(request: ChatRequest) -> (MockServer, Value) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                        "data: {\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":2,\"prompt_tokens_details\":{\"cached_tokens\":7}}}\n\n",
                        "data: [DONE]\n\n"
                    )),
            )
            .mount(&server)
            .await;
        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let _ = provider.stream_chat(request).await.unwrap();
        let requests = server.received_requests().await.unwrap();
        let body = serde_json::from_slice(&requests[0].body).unwrap();
        (server, body)
    }

    #[tokio::test]
    async fn stable_sections_precede_volatile_and_tools_are_sorted() {
        let mut request =
            ChatRequest::new("test-model", vec![ChatMessage::user("inspect the repo")]);
        request.system_sections = vec![
            crate::SystemSection::new("core", "CORE CHARTER"),
            crate::SystemSection::new("project", "PROJECT SOURCES"),
            crate::SystemSection::new("volatile", "VOLATILE RUN CONTEXT"),
        ];
        request.system =
            Some("CORE CHARTER\n\nPROJECT SOURCES\n\nVOLATILE RUN CONTEXT".to_string());
        request.cache = Some(crate::PromptCacheConfig::new(
            true,
            crate::CacheTtl::FiveMinutes,
            true,
        ));
        request.tools = vec![
            crate::ToolSchema {
                name: "write_file".to_string(),
                description: "Write".to_string(),
                parameters: json!({"type": "object"}),
            },
            crate::ToolSchema {
                name: "apply_patch".to_string(),
                description: "Patch".to_string(),
                parameters: json!({"type": "object"}),
            },
            crate::ToolSchema {
                name: "read_file".to_string(),
                description: "Read".to_string(),
                parameters: json!({"type": "object"}),
            },
        ];
        let (_server, body) = capture_openai_body(request).await;
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages[0]["role"], json!("system"));
        assert_eq!(messages[0]["content"], json!("CORE CHARTER"));
        assert_eq!(messages[1]["role"], json!("system"));
        assert_eq!(messages[1]["content"], json!("PROJECT SOURCES"));
        assert_eq!(messages[2]["role"], json!("system"));
        assert_eq!(messages[2]["content"], json!("VOLATILE RUN CONTEXT"));
        assert_eq!(messages[3]["role"], json!("user"));
        assert_eq!(messages[3]["content"], json!("inspect the repo"));
        let names = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["apply_patch", "read_file", "write_file"]);
        // OpenAI-compatible endpoints use provider-managed prefix caching.
        // The adapter must not invent Anthropic-style markers.
        assert!(body.get("cache_control").is_none());
        assert!(!body.to_string().contains("cache_control"));
        assert!(!body.to_string().contains("\"ttl\""));
    }

    #[tokio::test]
    async fn tail_memory_is_a_trailing_system_message_after_the_conversation() {
        let mut request = ChatRequest::new(
            "test-model",
            vec![
                ChatMessage::user("first prompt"),
                ChatMessage::assistant_tool_calls("", Vec::new()),
                ChatMessage::user("second prompt"),
            ],
        );
        request.system_sections = vec![crate::SystemSection::new("core", "CORE")];
        request.system = Some("CORE".to_string());
        request.tail_sections = vec![crate::SystemSection::new("tail/memory", "MEMORY BRIEF")];
        let (_server, body) = capture_openai_body(request).await;
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages[0]["role"], json!("system"));
        assert_eq!(messages[0]["content"], json!("CORE"));
        assert_eq!(messages[1]["content"], json!("first prompt"));
        assert_eq!(messages[2]["role"], json!("assistant"));
        assert_eq!(messages[3]["content"], json!("second prompt"));
        assert_eq!(messages[4]["role"], json!("system"));
        assert_eq!(messages[4]["content"], json!("MEMORY BRIEF"));
        // Prior conversation messages are unchanged by the tail section.
        assert!(!messages[1]["content"].as_str().unwrap().contains("MEMORY"));
        assert!(!messages[3]["content"].as_str().unwrap().contains("MEMORY"));
    }

    #[tokio::test]
    async fn volatile_follows_core_when_the_project_section_is_empty() {
        let mut request = ChatRequest::new("test-model", vec![ChatMessage::user("hello")]);
        request.system_sections = vec![
            crate::SystemSection::new("core", "CORE"),
            crate::SystemSection::new("project", ""),
            crate::SystemSection::new("volatile", "VOLATILE"),
        ];
        request.system = Some("CORE\n\nVOLATILE".to_string());
        let (_server, body) = capture_openai_body(request).await;
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["content"], json!("CORE"));
        assert_eq!(messages[1]["content"], json!("VOLATILE"));
        assert_eq!(messages[2]["role"], json!("user"));
    }

    #[tokio::test]
    async fn empty_sections_fall_back_to_the_legacy_system_message() {
        let mut request = ChatRequest::new("test-model", vec![ChatMessage::user("hello")]);
        request.system = Some("LEGACY SYSTEM".to_string());
        request.system_sections = vec![
            crate::SystemSection::new("core", ""),
            crate::SystemSection::new("project", ""),
        ];
        let (_server, body) = capture_openai_body(request).await;
        let messages = body["messages"].as_array().unwrap();
        // Empty sections are not sent as blank system messages; the legacy
        // combined system message is preserved instead.
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], json!("system"));
        assert_eq!(messages[0]["content"], json!("LEGACY SYSTEM"));
        assert_eq!(messages[1]["role"], json!("user"));
    }

    #[tokio::test]
    async fn system_section_usage_still_streams_usage_and_completion() {
        let mut request = ChatRequest::new("test-model", vec![ChatMessage::user("hello")]);
        request.system_sections = vec![crate::SystemSection::new("core", "CORE")];
        request.system = Some("CORE".to_string());
        let (_server, body) = capture_openai_body(request).await;
        assert_eq!(body["stream"], json!(true));
        assert_eq!(body["stream_options"]["include_usage"], json!(true));
        assert_eq!(body["messages"][0]["content"], json!("CORE"));
    }

    #[tokio::test]
    async fn surfaces_http_errors() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(401).set_body_string("nope"))
            .mount(&server)
            .await;
        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let error = match provider
            .stream_chat(ChatRequest::new(
                "test-model",
                vec![ChatMessage::user("hi")],
            ))
            .await
        {
            Ok(_) => panic!("expected HTTP error"),
            Err(error) => error,
        };
        assert!(matches!(error, ProviderError::Api { status: 401, .. }));
    }

    /// Minimal chunked SSE server: one fast text chunk, then a long pause, so a
    /// preemption can be observed between chunks without a second provider
    /// call or a whole-turn replay.
    async fn spawn_slow_sse() -> std::net::SocketAddr {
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
            let first = "data: {\"choices\":[{\"delta\":{\"content\":\"first\"}}]}\n\n";
            let _ = socket
                .write_all(format!("{:x}\r\n{first}\r\n", first.len()).as_bytes())
                .await;
            let _ = socket.flush().await;
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let second = "data: {\"choices\":[{\"delta\":{\"content\":\"late\"}}]}\n\n";
            let _ = socket
                .write_all(format!("{:x}\r\n{second}\r\n", second.len()).as_bytes())
                .await;
            let _ = socket.write_all(b"0\r\n\r\n").await;
        });
        address
    }

    #[tokio::test]
    async fn preempts_a_slow_sse_stream_between_chunks() {
        let address = spawn_slow_sse().await;
        let provider = OpenAiCompatibleProvider::local("test", format!("http://{address}/v1"));
        let token = crate::PreemptToken::disabled();
        let mut stream = provider
            .stream_chat_preemptible(
                ChatRequest::new("test-model", vec![ChatMessage::user("hi")]),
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
            Some(ProviderError::Preempted {
                reason,
                phase,
                ..
            }) if reason == "explicit" && phase == "provider"
        ));
    }

    #[tokio::test]
    async fn preemption_aborts_a_retry_backoff() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(503)
                    .insert_header("retry-after", "2")
                    .set_body_string("busy"),
            )
            .mount(&server)
            .await;
        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let token = crate::PreemptToken::disabled();
        let trigger = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            trigger.trigger(
                crate::PreemptReason::Explicit,
                crate::PreemptPhase::Provider,
                false,
            );
        });
        let started = std::time::Instant::now();
        let error = match provider
            .stream_chat_preemptible(
                ChatRequest::new("test-model", vec![ChatMessage::user("hi")]),
                Some(token),
            )
            .await
        {
            Ok(_) => panic!("expected preemption"),
            Err(error) => error,
        };
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert!(matches!(error, ProviderError::Preempted { .. }));
    }

    #[tokio::test]
    async fn openai_tool_call_without_index_is_not_dropped() {
        let server = openai_sse_server(concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        ))
        .await;
        let events = drain_openai(&server).await;
        let call = events
            .iter()
            .find_map(|event| match event {
                Ok(StreamEvent::ToolCall(call)) => Some(call.clone()),
                _ => None,
            })
            .expect("tool call without index");
        assert_eq!(call.name, "read_file");
        assert_eq!(call.arguments, "{\"path\":\"a.txt\"}");
    }

    #[tokio::test]
    async fn openai_split_tool_name_and_repeated_full_arguments_are_handled() {
        let server = openai_sse_server(concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read_\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":\"file\",\"arguments\":\"\\\"a.txt\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        ))
        .await;
        let events = drain_openai(&server).await;
        let call = events
            .iter()
            .find_map(|event| match event {
                Ok(StreamEvent::ToolCall(call)) => Some(call.clone()),
                _ => None,
            })
            .expect("tool call");
        assert_eq!(call.name, "read_file");
        assert_eq!(call.arguments, "{\"path\":\"a.txt\"}");
    }

    #[tokio::test]
    async fn openai_cumulative_tool_argument_snapshot_replaces_partial_delta() {
        let server = openai_sse_server(concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\" {\\\"path\\\": \\\"a.txt\\\"} \"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        ))
        .await;
        let events = drain_openai(&server).await;
        let call = events
            .iter()
            .find_map(|event| match event {
                Ok(StreamEvent::ToolCall(call)) => Some(call.clone()),
                _ => None,
            })
            .expect("tool call");
        assert_eq!(call.arguments, " {\"path\": \"a.txt\"} ");
    }

    #[tokio::test]
    async fn openai_stream_options_rejection_is_remembered_across_calls() {
        use std::sync::atomic::AtomicUsize;
        let server = MockServer::start().await;
        let requests = std::sync::Arc::new(AtomicUsize::new(0));
        let seen = requests.clone();
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(move |request: &wiremock::Request| {
                let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                if body.get("stream_options").is_some() {
                    seen.fetch_add(1, Ordering::SeqCst);
                    ResponseTemplate::new(400).set_body_string("unsupported stream_options")
                } else {
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                        )
                }
            })
            .mount(&server)
            .await;
        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        for _ in 0..2 {
            let mut stream = provider
                .stream_chat(ChatRequest::new(
                    "test-model",
                    vec![ChatMessage::user("hi")],
                ))
                .await
                .expect("stream starts");
            let mut saw_done = false;
            while let Some(item) = stream.next().await {
                match item {
                    Ok(StreamEvent::Done) => saw_done = true,
                    Ok(_) => {}
                    Err(error) => panic!("unexpected error: {error:?}"),
                }
            }
            assert!(saw_done);
        }
        // The server saw stream_options only on the very first request.
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn openai_non_stream_json_error_body_is_surfaced_and_redacted() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                "{\"error\":{\"message\":\"bad tier api_key=hide-me\"}}",
                "application/json",
            ))
            .mount(&server)
            .await;
        let provider = OpenAiCompatibleProvider::local("test", format!("{}/v1", server.uri()));
        let error = provider
            .stream_chat(ChatRequest::new(
                "test-model",
                vec![ChatMessage::user("hi")],
            ))
            .await
            .err()
            .expect("json response rejected");
        let message = error.to_string();
        assert!(message.contains("bad tier"), "{message}");
        assert!(!message.contains("hide-me"), "{message}");
    }
}
