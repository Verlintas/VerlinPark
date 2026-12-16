# ADR-0297: Provider, remote-transport, MCP/ACP, archive, and memory-bounds hardening

- **Status:** Accepted
- **Date:** 2026-12-16
- **Audit follow-up:** `08-providers-cache-context.md` PC-1, PC-4, PC-7, PC-12,
  PC-13 (bounded Retry-After, jitter), PC-14, PC-15, PC-17, PC-27, PC-28;
  `10-remote-acp-mcp-media-sources.md` RM-1, RM-2, RM-3, RM-4, RM-5, RM-6,
  RM-7, RM-8, RM-9, RM-11, RM-12, RM-13, RM-15 (partial), RM-22.

## Context

The 2026-12-16 full code audit found secret-disclosure, protocol-correctness,
and unbounded-buffer defects in provider adapters, remote transports, MCP/ACP
clients, archive handling, and embedding responses. Provider keys could be
forwarded on cross-host redirects, JSON-quoted secrets escaped error-body
redaction, Anthropic complete-input tool blocks lost their arguments, MCP stdio
and HTTP/SSE paths buffered past their limits, remote helper Git/output paths
captured unbounded output, stdio env secrets were persisted in plaintext,
cleartext remote MCP HTTP was allowed, tar.gz decompression had no incremental
budget, browser helper frames/deadlines were unbounded, and MCP elicitation
could leave orphan pending questions after an outer timeout.

## Decision

### Provider HTTP and redaction (PC-1, PC-4, PC-13, PC-14, PC-27, PC-28)

- `vp-providers::provider_client` now disables redirects entirely
  (`reqwest::redirect::Policy::none()`), so a 3xx becomes a typed API error
  instead of forwarding `x-api-key` or bearer credentials to another origin.
  Applies to both Anthropic and OpenAI-compatible clients.
- Provider error bodies are read incrementally with a 64 KiB cap before
  redaction. Redaction parses JSON when possible and recursively replaces
  sensitive keys (`api_key`, `x-api-key`, `authorization`, token/secret/password
  shapes) and token-shaped string values; non-JSON/truncated bodies use a
  marker scanner that handles quoted JSON values, header lines
  (`Authorization: Bearer …`), URL query keys, and multibyte truncation.
- `Retry-After` accepts delta seconds and HTTP-dates and is bounded to 60 s
  (separate from the 4 s backoff cap); backoff adds small jitter. Ambiguous
  connect/timeout retries are still retried at the provider transport layer for
  compatibility with existing retry tests; duplicate-billing risk remains a
  documented limitation.
- OpenAI `stream_options` rejection is remembered on the provider instance so
  later calls skip the doomed request.
- Truncation is carried as structured `ProviderError::OutputTruncated` and
  size-bound failures as non-retryable `ProviderError::Limit`; string matching
  is no longer used for output-truncation recovery.
- Non-SSE JSON success responses read a bounded body, extract/redact the error
  detail, and return a typed `Unsupported` error instead of hiding details.

### Provider streaming and protocol compatibility (PC-7, PC-12, PC-15, PC-17)

- Both adapters use a bounded incremental SSE decoder (`vp-providers/src/sse.rs`)
  with a 4 MiB event cap and 1 MiB line cap, failing closed with `Limit`.
- Streaming text is capped at 16 MiB, per-tool arguments at 4 MiB, and tool
  calls at 256 per turn in both adapters and the runtime turn consumer
  (`agent/provider.rs`).
- Anthropic captures `content_block_start.content_block.input`; a first
  `input_json_delta` replaces the complete start input rather than appending to
  it, and an empty-input tool emits `{}`.
- OpenAI tool-call parsing defaults missing `index` deterministically, handles
  split/repeated names, avoids duplicating complete repeated arguments, and
  concatenates array-shaped `delta.content` text parts.
- Anthropic history treats empty `tool_calls` as absent (never emitting an empty
  content array for an assistant turn) and preserves malformed stored arguments
  visibly under `_verlinpark_invalid_arguments` /
  `_verlinpark_arguments_parse_error` instead of silently fabricating `{}`.

### MCP stdio and HTTP/SSE bounds (RM-1, RM-2, RM-6, RM-11, RM-16 partial)

- MCP stdio uses a bounded `fill_buf`/`consume` line reader with a 2 MiB limit
  that fails as soon as the limit is crossed and closes the session/child so a
  partial line cannot desynchronize the next request.
- MCP Streamable HTTP and legacy SSE use incremental streaming body reads with
  an 8 MiB cap (no post-hoc `bytes()` buffering) and a bounded SSE decoder
  (8 MiB event, 1 MiB line) applied to all three SSE paths, including legacy
  `read_response_from`.
- Cleartext `http://` MCP endpoints are rejected for non-loopback hosts at both
  config normalization and `parse_endpoint`; loopback HTTP remains supported.
- MCP requests carrying an elicitation handler use an outer timeout of
  `max(60s, elicitation_window + 15s)`, and the pending question is closed via a
  drop guard if the handler future is cancelled/timed out.
- Connections track in-use requests (`sweep_idle` skips them) and connection
  establishment is serialized to avoid duplicate server processes. The ready
  connection is still re-checked under the lock.

### Stdio env indirection (RM-5)

- Credential-like MCP/ACP stdio env keys (`auth`, `key`, `token`, `secret`,
  `password`, `credential`, `sig`, `session`, `cookie`, `jwt`, `bearer`) must be
  a single `${ENV_VAR}` reference in `normalize_config` /
  `validate_agent_config`; literal secrets are rejected with a message telling
  the operator to use `${ENV_VAR}`. Non-sensitive literal environment values
  remain allowed.
- Values are expanded from the daemon environment only at spawn time in MCP
  stdio and ACP `build_command`. References stay visible; legacy literal
  credential-like values are masked as `[redacted]` in list RPCs and rejected by
  validation/spawn, so operators must update old rows to references.

### ACP direct responses (RM-3)

- ACP Streamable HTTP initialize/direct 200 responses are read incrementally via
  `read_bounded_response_text` with the configured `max_message_bytes` limit and
  early `Content-Length` rejection.

### Remote helper (RM-4, RM-12, RM-13)

- Remote helper Git commands run in their own process group, kill the group on
  timeout, stream stdout/stderr through bounded readers (8 MiB stdout / 64 KiB
  stderr) while draining, and bound reader joins. Bundle stderr keeps a bounded
  rolling tail and bundle failures kill the process group.
- Post-auth notifications are the only ones honored (pre-auth `shutdown`/`cancel`
  ignored), shutdown uses `notify_one` so a wake is not lost between select
  iterations, authenticated requests are capped at 64 concurrent tasks via a
  semaphore, and `write_file` preserves an existing file's mode when `params.mode`
  is omitted.
- Oversized helper responses emit an `OUTPUT_LIMIT` error frame that preserves
  the original request id so the client receives a typed error instead of
  timing out.

### Archive, browser, media, and embeddings (RM-7, RM-8, RM-9, RM-15 partial, RM-22)

- Tar/TarGz listing and extraction wrap the tar stream in a counting reader with
  an incremental decompressed-byte budget (`max_total_bytes` plus header/padding
  slack for allowed entries); crossing it fails with `ARCHIVE_LIMIT_EXCEEDED`
  instead of decompressing an unbounded bomb.
- `RemoteWorkspace::call` uses an RAII in-flight guard so cancellation restores
  the counter.
- Browser helper frames use a 16 MiB bounded line reader and one absolute
  deadline for the entire request (event lines cannot extend it).
- PDF text extraction is bounded by a 30 s timeout; `run_bounded` kills the
  surviving process group before reader joins and uses channel timeouts instead
  of unbounded thread joins; transcode passes `-fs <max_bytes>` to ffmpeg.
- Embedding response bodies and non-success error bodies are read incrementally
  with 8 MiB / 8 KiB caps; the configured API key literal is additionally
  redacted from provider error text.

## Limits / deferred items

- Provider connect/timeout retries remain enabled (duplicate-billing risk is
  documented, not eliminated).
- `fetch_url` URL query echo (RM-17), `local_http`/`fetch_url` network policy
  bypass (RM-10), `remote_integration.rs` local Git helper bounds (RM-14),
  `web_search` response/cache issues (RM-21), ACP bounded notification channels
  (RM-16), MCP async-task metadata trust (RM-24), and context-layer findings
  (PC-2/3/5/6/8/9/10/11/18-26/29/30) are outside this ADR's owned files and
  remain open.
- `run_bounded`/PDF work runs without a Seatbelt profile; the socket/process
  containment of external media parsers remains a known limitation.
