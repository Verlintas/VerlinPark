//! Provider adapters.
//!
//! v0.1 ships two adapters:
//! - any OpenAI-compatible `/chat/completions` endpoint (cloud or local)
//! - Anthropic's `/v1/messages` streaming endpoint
//!
//! Tool calling and multimodal content are deliberately deferred to M1.

pub mod anthropic;
pub mod cache;
pub mod canonical;
pub mod openai;
pub mod preempt;
pub(crate) mod sse;

use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use anthropic::AnthropicProvider;
pub use cache::{
    CacheBreakpointPlan, CacheTtl, PromptCacheConfig, SystemSection,
    looks_like_cache_ttl_rejection, plan_cache_breakpoints,
};
pub use canonical::{
    CacheBreakReason, CanonicalRequest, ContinuityReport, MessagePrefixSnapshot,
    MessageSequenceIssue, ProviderCacheCapabilities, ProviderWire, TailSectionMode,
    TailSystemCapability, audit_message_sequence, canonical_json, canonical_request,
    canonical_tools_hash, verify_append_only,
};
pub use openai::OpenAiCompatibleProvider;
pub use preempt::{
    PreemptPhase, PreemptReason, PreemptSnapshot, PreemptToken, ToolGrace,
    current as current_preempt, scoped as scoped_preempt,
};

static TOOL_CALL_COUNTER: AtomicU64 = AtomicU64::new(1);

pub(crate) fn fallback_tool_call_id(index: usize) -> String {
    format!(
        "call_{index}_{}",
        TOOL_CALL_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    pub fn assistant_tool_calls(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into(),
            tool_calls: Some(tool_calls),
            tool_call_id: None,
        }
    }

    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: "tool".to_string(),
            content: content.into(),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub system: Option<String>,
    /// Optional marker for providers with explicit prompt caching: when this is
    /// an exact prefix of `system`, the adapter may place a cache breakpoint
    /// after it. It never adds or removes prompt content.
    pub system_stable_prefix: Option<String>,
    /// Deterministic prompt sections in stable-first order. Adapters that
    /// support cache breakpoints use these exact boundaries; providers without
    /// explicit caching still receive the same combined `system` text.
    pub system_sections: Vec<SystemSection>,
    /// Ordered tail sections sent after the conversation. The v3 layout uses
    /// this for `tail/memory` only. Adapters that accept a trailing system
    /// message send one; Anthropic uses a stable `[memory]` user message
    /// because its `system` field is a top-level request parameter. This field
    /// never rewrites prior conversation messages.
    pub tail_sections: Vec<SystemSection>,
    /// Per-request cache policy. `None` preserves the legacy adapter behavior.
    pub cache: Option<PromptCacheConfig>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub tools: Vec<ToolSchema>,
}

impl ChatRequest {
    pub fn new(model: impl Into<String>, messages: Vec<ChatMessage>) -> Self {
        Self {
            model: model.into(),
            messages,
            system: None,
            system_stable_prefix: None,
            system_sections: Vec::new(),
            tail_sections: Vec::new(),
            cache: None,
            max_tokens: None,
            temperature: None,
            tools: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    TextDelta(String),
    ToolCall(ToolCall),
    /// Provider-reported usage observed since the previous `Usage` event.
    ///
    /// Consumers add these counts across one stream; the accumulated totals
    /// are the provider's totals for the turn. An adapter may emit a
    /// prompt-side event when the provider reports it (so a stream that fails
    /// before the final usage event still records the billed input) and a
    /// later output-side event. A provider that reports one final cumulative
    /// snapshot emits exactly one event.
    Usage {
        /// Provider input tokens newly observed. Summed across the stream this
        /// is deliberately the provider's total input: uncached input + cache
        /// reads + cache writes.
        input_tokens: u32,
        output_tokens: u32,
        /// Part of the summed `input_tokens` served from the provider prompt
        /// cache. Never an additional token count.
        cache_read_tokens: u32,
        /// Part of the summed `input_tokens` written to the provider prompt
        /// cache. Never an additional token count.
        cache_write_tokens: u32,
    },
    Done,
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("missing API key")]
    MissingApiKey,
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("provider returned HTTP {status}: {body}")]
    Api { status: u16, body: String },
    #[error("provider stream error: {0}")]
    Stream(String),
    /// The provider filtered the completion content after generation.
    #[error("provider filtered the completion: {message}")]
    ContentFiltered {
        provider: String,
        reason: String,
        message: String,
    },
    /// The provider refused to complete the request.
    #[error("provider refused the completion: {message}")]
    Refused {
        provider: String,
        reason: String,
        message: String,
    },
    /// The provider returned a terminal reason that this adapter does not know.
    #[error("provider returned an unknown completion reason: {message}")]
    UnknownCompletion {
        provider: String,
        reason: String,
        message: String,
    },
    #[error("provider response parse error: {0}")]
    Parse(String),
    #[error("provider does not support this request: {0}")]
    Unsupported(String),
    /// A bounded provider response/stream limit was exceeded. Non-retryable:
    /// retrying the same oversized request or stream cannot succeed.
    #[error("provider bound exceeded: {0}")]
    Limit(String),
    /// The provider ended the turn on an output-token limit. Structured so
    /// recovery never depends on matching human-readable error text (PC-27).
    #[error("{message}")]
    OutputTruncated {
        provider: String,
        reason: String,
        message: String,
    },
    /// The run or tool deadline fired while the provider request was in
    /// flight. The adapter aborts the read between chunks and never resumes or
    /// replays the partial turn.
    #[error("provider preempted during {phase} ({reason}) after {elapsed_ms}ms")]
    Preempted {
        reason: String,
        phase: String,
        elapsed_ms: u64,
        side_effects_unknown: bool,
    },
}

impl ProviderError {
    pub fn preempted(token: &PreemptToken) -> Self {
        let (reason, phase, elapsed_ms, side_effects_unknown) = preempt::error_snapshot(token);
        Self::Preempted {
            reason,
            phase,
            elapsed_ms,
            side_effects_unknown,
        }
    }

    pub fn is_preempted(&self) -> bool {
        matches!(self, Self::Preempted { .. })
    }

    /// True when the terminal provider error is specifically an output-token
    /// truncation. The runtime can recover this at the same turn boundary by
    /// asking the model to split its tool call, instead of failing the whole
    /// task and replaying the same context in a retry.
    pub fn is_output_truncated(&self) -> bool {
        matches!(self, Self::OutputTruncated { .. })
    }
}

pub type EventStream = Pin<Box<dyn Stream<Item = Result<StreamEvent, ProviderError>> + Send>>;

const PROVIDER_ATTEMPTS: u32 = 3;
const RETRY_BASE_DELAY: std::time::Duration = std::time::Duration::from_millis(200);
const RETRY_MAX_DELAY: std::time::Duration = std::time::Duration::from_secs(4);
/// A server-supplied `Retry-After` is honored beyond the backoff cap, but
/// still bounded so a hostile/misconfigured server cannot pin a session for
/// hours. HTTP-date values are parsed too; values above this cap are clamped.
const RETRY_AFTER_MAX_DELAY: std::time::Duration = std::time::Duration::from_secs(60);
/// Provider error bodies read at most this many bytes before redaction. The
/// response is dropped immediately after the cap, so an oversized error body
/// cannot force unbounded allocation (PC-12 / PC-4).
pub(crate) const MAX_PROVIDER_ERROR_BODY_BYTES: usize = 64 * 1024;
/// Maximum bytes accumulated for visible assistant text in one streamed turn.
pub(crate) const MAX_STREAM_TEXT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum bytes accumulated for one streamed tool-call argument payload.
pub(crate) const MAX_TOOL_ARGUMENT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum number of streamed tool calls buffered in one turn.
pub(crate) const MAX_TOOL_CALLS_PER_TURN: usize = 256;

pub(crate) fn provider_client() -> reqwest::Client {
    // Provider endpoints are configured explicitly; never follow redirects.
    // reqwest's default policy strips only Authorization/Cookie on cross-host
    // redirects, so a custom `x-api-key` (Anthropic) could otherwise be
    // forwarded to another host (PC-1). A 3xx is surfaced as an API error.
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .read_timeout(std::time::Duration::from_secs(300))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_else(|_| {
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
}

fn retryable_status(status: u16) -> bool {
    matches!(status, 408 | 409 | 425 | 429 | 500 | 502 | 503 | 504)
}

fn retry_ambiguous_transport_enabled() -> bool {
    std::env::var("VERLINPARK_RETRY_AMBIGUOUS_PROVIDER_REQUESTS")
        .ok()
        .is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
}

/// Parse `Retry-After` as delta-seconds or an HTTP-date (IMF-fixdate / RFC 850
/// / asctime), clamped to `RETRY_AFTER_MAX_DELAY`. A past date yields zero.
fn retry_after(response: &reqwest::Response) -> Option<std::time::Duration> {
    let raw = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    parse_retry_after(raw)
}

fn parse_retry_after(raw: &str) -> Option<std::time::Duration> {
    if let Ok(seconds) = raw.parse::<u64>() {
        return Some(std::time::Duration::from_secs(seconds).min(RETRY_AFTER_MAX_DELAY));
    }
    let now = time::OffsetDateTime::now_utc();
    let formats = [
        time::format_description::well_known::Rfc2822,
        // IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`) is accepted by the
        // RFC 2822 parser; normalize the trailing " GMT" if needed.
    ];
    let normalized = raw.replace(" GMT", " +0000");
    for candidate in [raw, normalized.as_str()] {
        for format in &formats {
            if let Ok(date) = time::OffsetDateTime::parse(candidate, format) {
                let delta = date - now;
                if delta <= time::Duration::ZERO {
                    return Some(std::time::Duration::ZERO);
                }
                let secs = delta.whole_seconds().max(0) as u64;
                return Some(std::time::Duration::from_secs(secs).min(RETRY_AFTER_MAX_DELAY));
            }
        }
    }
    None
}

fn backoff(attempt: u32) -> std::time::Duration {
    let base = RETRY_BASE_DELAY
        .saturating_mul(1 << attempt.saturating_sub(1).min(4))
        .min(RETRY_MAX_DELAY);
    // Small per-process jitter (up to 25%) so concurrent Workers do not retry
    // in lockstep. Deterministic enough for tests because zero-delay retries
    // are unaffected.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos() as u64)
        .unwrap_or(0);
    let jitter = base.mul_f64(0.25 * (nanos % 1000) as f64 / 1000.0);
    base.saturating_add(jitter)
}

/// Read an error response body through a hard byte cap, then redact it. Never
/// buffers more than `MAX_PROVIDER_ERROR_BODY_BYTES + one chunk`.
pub(crate) async fn bounded_error_body(mut response: reqwest::Response) -> String {
    let mut bytes = Vec::new();
    let mut truncated = false;
    while bytes.len() < MAX_PROVIDER_ERROR_BODY_BYTES {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let remaining = MAX_PROVIDER_ERROR_BODY_BYTES - bytes.len();
                if chunk.len() > remaining {
                    bytes.extend_from_slice(&chunk[..remaining]);
                    truncated = true;
                    break;
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(_) => break,
        }
    }
    let mut body = String::from_utf8_lossy(&bytes).into_owned();
    if truncated {
        body.push_str("\n[response body truncated]");
    }
    redact_provider_body(&body)
}

/// Build a provider error for a non-SSE JSON success response (PC-28),
/// carrying a bounded, redacted error detail when the body contains one.
pub(crate) async fn non_stream_json_error(
    provider: &str,
    response: reqwest::Response,
) -> ProviderError {
    let detail = bounded_error_body(response).await;
    let summary = serde_json::from_str::<Value>(&detail)
        .ok()
        .and_then(|value| {
            value
                .pointer("/error/message")
                .or_else(|| value.pointer("/error"))
                .or_else(|| value.get("message"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| detail.chars().take(512).collect());
    ProviderError::Unsupported(format!(
        "provider `{provider}` returned a JSON response; expected a stream: {summary}"
    ))
}

/// Send a provider request, retrying transient connection failures and
/// rate-limit/server responses. The request body is rebuilt for every attempt.
/// A retry delay or in-flight attempt observes the optional preemption token;
/// retries never ignore a hard preemption.
pub(crate) async fn send_with_retry_preemptible<F>(
    mut build: F,
    preempt: Option<&PreemptToken>,
) -> Result<reqwest::Response, ProviderError>
where
    F: FnMut() -> reqwest::RequestBuilder,
{
    let mut attempt = 0;
    loop {
        if preempt.is_some_and(PreemptToken::is_preempted) {
            return Err(preempt
                .map(ProviderError::preempted)
                .unwrap_or_else(|| ProviderError::Stream("request preempted".into())));
        }
        attempt += 1;
        let sent = match preempt {
            Some(token) => tokio::select! {
                _ = token.cancelled() => return Err(ProviderError::preempted(token)),
                response = build().send() => response,
            },
            None => build().send().await,
        };
        match sent {
            Ok(response) if response.status().is_success() => return Ok(response),
            Ok(response) => {
                let status = response.status().as_u16();
                if !retryable_status(status) || attempt >= PROVIDER_ATTEMPTS {
                    let body = bounded_error_body(response).await;
                    return Err(ProviderError::Api { status, body });
                }
                let delay = retry_after(&response)
                    .unwrap_or_else(|| backoff(attempt))
                    .min(RETRY_MAX_DELAY);
                drop(response);
                if !sleep_preemptible(delay, preempt).await {
                    return Err(preempt
                        .map(ProviderError::preempted)
                        .unwrap_or_else(|| ProviderError::Stream("retry aborted".into())));
                }
            }
            Err(error) => {
                if attempt >= PROVIDER_ATTEMPTS
                    || !(error.is_timeout() || error.is_connect())
                    || !retry_ambiguous_transport_enabled()
                {
                    return Err(ProviderError::Http(error));
                }
                if !sleep_preemptible(backoff(attempt), preempt).await {
                    return Err(preempt
                        .map(ProviderError::preempted)
                        .unwrap_or_else(|| ProviderError::Stream("retry aborted".into())));
                }
            }
        }
    }
}

/// Sleep for a retry delay unless the token fires first. Returns false when
/// preempted.
async fn sleep_preemptible(delay: std::time::Duration, preempt: Option<&PreemptToken>) -> bool {
    match preempt {
        Some(token) => {
            tokio::select! {
                _ = token.cancelled() => false,
                _ = tokio::time::sleep(delay) => !token.is_preempted(),
            }
        }
        None => {
            tokio::time::sleep(delay).await;
            true
        }
    }
}

#[async_trait]
pub trait Provider: Send + Sync {
    fn id(&self) -> &str;

    /// Prompt-layout capabilities for canonical cache accounting. This never
    /// affects model routing. The default infers from the provider id and uses
    /// the conservative `[memory]` user fallback for unknown servers.
    fn cache_capabilities(&self) -> ProviderCacheCapabilities {
        ProviderCacheCapabilities::infer(self.id())
    }

    async fn stream_chat(&self, request: ChatRequest) -> Result<EventStream, ProviderError>;

    /// Start a stream that observes a hard preemption token. The default
    /// implementation ignores the token so test and third-party providers keep
    /// their existing behavior; the runtime consumer still watches the token
    /// between chunks. First-party adapters override this and abort the
    /// HTTP/SSE read between chunks.
    async fn stream_chat_preemptible(
        &self,
        request: ChatRequest,
        token: Option<PreemptToken>,
    ) -> Result<EventStream, ProviderError> {
        let _ = token;
        self.stream_chat(request).await
    }
}

pub(crate) fn openai_usage(value: &Value) -> Option<StreamEvent> {
    let input = value
        .pointer("/usage/prompt_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let output = value
        .pointer("/usage/completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    // OpenAI reports `prompt_tokens_details.cached_tokens`; several compatible
    // servers also expose DeepSeek-style cache-hit fields. Cache writes are not
    // standard OpenAI metadata, but accept the vendor fields when present.
    let cache_read = value
        .pointer("/usage/prompt_tokens_details/cached_tokens")
        .and_then(Value::as_u64)
        .or_else(|| {
            value
                .pointer("/usage/prompt_cache_hit_tokens")
                .and_then(Value::as_u64)
        })
        .unwrap_or(0);
    let cache_write = value
        .pointer("/usage/prompt_tokens_details/cache_write_tokens")
        .and_then(Value::as_u64)
        .or_else(|| {
            value
                .pointer("/usage/cache_write_tokens")
                .and_then(Value::as_u64)
        })
        .or_else(|| {
            value
                .pointer("/usage/prompt_cache_write_tokens")
                .and_then(Value::as_u64)
        })
        .unwrap_or(0);
    // Cache tokens are parts of the total input, never additive. Clamp
    // inconsistent provider reports so cost accounting cannot double count.
    let input_u64 = u64::from(input);
    let cache_read = cache_read.min(input_u64);
    let cache_write = cache_write.min(input_u64.saturating_sub(cache_read));
    if input == 0 && output == 0 {
        None
    } else {
        Some(StreamEvent::Usage {
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: cache_read as u32,
            cache_write_tokens: cache_write as u32,
        })
    }
}

const REDACTED: &str = "[redacted]";

fn sensitive_key(key: &str) -> bool {
    let normal = key.to_ascii_lowercase().replace(['-', '_'], "");
    normal == "key"
        || normal.contains("apikey")
        || normal.contains("authorization")
        || normal.contains("secret")
        || normal.contains("password")
        || normal.contains("passwd")
        || normal.contains("credential")
        || normal.contains("cookie")
        || normal.contains("privatekey")
        || normal.contains("authtoken")
        || normal.contains("accesstoken")
        || normal.contains("refreshtoken")
        || normal.ends_with("token")
}

/// Recursively redact sensitive keys and token-shaped strings in a JSON value.
fn redact_json_value(value: &mut Value, parent_sensitive: bool) {
    match value {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                if sensitive_key(key) {
                    *child = Value::String(REDACTED.to_string());
                } else {
                    redact_json_value(child, false);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_json_value(item, parent_sensitive);
            }
        }
        Value::String(text) => {
            if parent_sensitive {
                *text = REDACTED.to_string();
            } else {
                *text = redact_plain_tokens(text);
            }
        }
        _ => {}
    }
}

const REDACTION_MARKERS: &[&str] = &[
    "bearer ",
    "sk-",
    "x-goog-api-key",
    "x-api-key",
    "api_key",
    "api-key",
    "apikey",
    "authorization",
    "access_token",
    "token",
    "secret",
];

fn is_value_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b',' | b'}' | b']' | b'&' | b'#' | b';' | b'?')
}

/// Advance past separators (`"`, whitespace, `:`, `=`) between a marker and
/// its value. Returns `(value_start, opening_quote, header_style)` where
/// `value_start` is the quote position when quoted, and `header_style` is true
/// when a `:` separator was used (so unquoted header values may contain
/// spaces, e.g. `Authorization: Bearer <token>`).
fn marker_value_start(bytes: &[u8], mut position: usize) -> (usize, Option<u8>, bool) {
    let mut header_style = false;
    loop {
        while position < bytes.len()
            && (bytes[position].is_ascii_whitespace() || matches!(bytes[position], b':' | b'='))
        {
            if bytes[position] == b':' {
                header_style = true;
            }
            position += 1;
        }
        if position < bytes.len() && matches!(bytes[position], b'"' | b'\'') {
            let quote = bytes[position];
            let mut after = position + 1;
            while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                after += 1;
            }
            if after < bytes.len() && matches!(bytes[after], b':' | b'=') {
                // Closing quote of a JSON/key-value key name, followed by `:`.
                if bytes[after] == b':' {
                    header_style = true;
                }
                position = after + 1;
                continue;
            }
            return (position, Some(quote), header_style);
        }
        return (position, None, header_style);
    }
}

fn find_quoted_end(bytes: &[u8], start: usize, quote: u8) -> Option<usize> {
    let mut index = start;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index += 2;
            continue;
        }
        if bytes[index] == quote {
            return Some(index);
        }
        index += 1;
    }
    None
}

/// Marker-based redaction for non-JSON text and nested JSON strings. Handles
/// `"api_key":"secret"`, escaped quotes, header-style `x-api-key: secret`,
/// `Authorization: Bearer ...`, URL query keys, and truncated input.
fn redact_plain_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let lower = input.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0;
    while index < bytes.len() {
        let mut matched_end: Option<usize> = None;
        for marker in REDACTION_MARKERS {
            let end = index + marker.len();
            if end <= lower_bytes.len() && &lower_bytes[index..end] == marker.as_bytes() {
                matched_end = Some(end);
                break;
            }
        }
        let Some(marker_end) = matched_end else {
            let ch = input[index..].chars().next().unwrap_or('\0');
            output.push(ch);
            index += ch.len_utf8().max(1);
            continue;
        };
        output.push_str(&input[index..marker_end]);
        let (value_start, opening_quote, header_style) = marker_value_start(bytes, marker_end);
        if value_start >= bytes.len() {
            index = marker_end;
            continue;
        }
        output.push_str(&input[marker_end..value_start]);
        if let Some(quote) = opening_quote {
            if value_start < bytes.len() && bytes[value_start] == quote {
                // Include the opening quote in the appended slice by copying it
                // explicitly (value_start points at the quote itself).
                output.push(quote as char);
            }
            let content_start = value_start + 1;
            let end = find_quoted_end(bytes, content_start, quote).unwrap_or_else(|| {
                // Truncated quoted value: stop at a structural delimiter or EOF.
                let mut end = content_start;
                while end < bytes.len() && !matches!(bytes[end], b'\n' | b'\r') {
                    end += 1;
                }
                end
            });
            output.push_str(REDACTED);
            index = end;
            if index < bytes.len() && bytes[index] == quote {
                output.push(quote as char);
                index += 1;
            }
        } else {
            let mut end = value_start;
            while end < bytes.len() {
                let byte = bytes[end];
                if header_style {
                    if matches!(byte, b'\n' | b'\r' | b',' | b'}' | b';') {
                        break;
                    }
                } else if is_value_delimiter(byte) {
                    break;
                }
                end += 1;
            }
            let trimmed = input[value_start..end].trim_end();
            if trimmed.is_empty() {
                index = marker_end;
                continue;
            }
            let trimmed_end = value_start + trimmed.len();
            output.push_str(REDACTED);
            index = trimmed_end;
        }
    }
    output
}

/// Provider error bodies can echo request headers or keys. Parse JSON when
/// possible for key-aware recursive redaction, then apply marker/token
/// redaction to the serialized text. Keeps a short, redacted diagnostic
/// instead of persisting the full response.
pub(crate) fn redact_provider_body(body: &str) -> String {
    let mut redacted = if let Ok(mut value) = serde_json::from_str::<Value>(body) {
        redact_json_value(&mut value, false);
        redact_plain_tokens(&value.to_string())
    } else {
        redact_plain_tokens(body)
    };
    const MAX: usize = 8_000;
    if redacted.len() > MAX {
        let mut end = MAX;
        while end > 0 && !redacted.is_char_boundary(end) {
            end -= 1;
        }
        redacted.truncate(end);
        redacted.push('…');
    }
    redacted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_error_bodies_are_redacted_and_bounded() {
        let body = format!(
            "{{\"error\":\"bad key sk-secret123\",\"header\":\"Bearer abc.def\",\"x\":\"{}\"}}",
            "x".repeat(10_000)
        );
        let redacted = redact_provider_body(&body);
        assert!(!redacted.contains("sk-secret123"));
        assert!(!redacted.contains("abc.def"));
        assert!(redacted.contains("[redacted]"));
        assert!(redacted.len() <= 8_010);
    }

    #[test]
    fn redacts_json_quoted_and_nested_secret_shapes() {
        let body = serde_json::json!({
            "error": {
                "message": "invalid api_key=\"abc123secret\"",
                "api_key": "raw-secret-value",
                "x-api-key": "header-secret",
                "nested": [{"Authorization": "Bearer tok.123"}, {"password": "hunter2"}],
                "x-goog-api-key": "goog-secret",
                "url": "https://example.com/v1?api_key=querysecret&token=qs2",
            },
            "api-key": "top-level-secret",
        })
        .to_string();
        let redacted = redact_provider_body(&body);
        for secret in [
            "abc123secret",
            "raw-secret-value",
            "header-secret",
            "tok.123",
            "hunter2",
            "goog-secret",
            "querysecret",
            "qs2",
            "top-level-secret",
        ] {
            assert!(!redacted.contains(secret), "leaked {secret}: {redacted}");
        }
    }

    #[test]
    fn redacts_unparsed_and_truncated_text_shapes() {
        let body = "server error: {\"api_key\":\"abc123\",\"x-api-key\": \"s2\",\"note\":\"escaped \\\"quote\\\"\"";
        let redacted = redact_provider_body(body);
        assert!(!redacted.contains("abc123"));
        assert!(!redacted.contains("s2"));
        let header = "HTTP 401\nAuthorization: Bearer supersecret\nx-api-key: headerkey\n";
        let redacted = redact_provider_body(header);
        assert!(!redacted.contains("supersecret"));
        assert!(!redacted.contains("headerkey"));
        // Multibyte truncation stays on a char boundary.
        let long = format!("{{\"detail\":\"{}\"}}", "秘密".repeat(20_000));
        let redacted = redact_provider_body(&long);
        assert!(redacted.len() <= 8_010);
    }

    #[test]
    fn retry_after_parses_seconds_and_http_date_with_bound() {
        assert_eq!(
            parse_retry_after("0"),
            Some(std::time::Duration::from_secs(0))
        );
        assert_eq!(
            parse_retry_after("60"),
            Some(std::time::Duration::from_secs(60))
        );
        assert_eq!(
            parse_retry_after("999999"),
            Some(std::time::Duration::from_secs(60))
        );
        let future = time::OffsetDateTime::now_utc() + time::Duration::seconds(30);
        let formatted = future
            .format(&time::format_description::well_known::Rfc2822)
            .expect("format date")
            .replace("+0000", "GMT");
        let parsed = parse_retry_after(&formatted).expect("http date");
        assert!(parsed >= std::time::Duration::from_secs(1));
        assert!(parsed <= std::time::Duration::from_secs(60));
    }
}
