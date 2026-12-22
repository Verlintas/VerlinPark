# Regression review: providers, transports, context, cache, and budget

Review basis: committed diff `a75f5bd6..f38902b9`, current committed sources, and ADRs 0297, 0298, 0303, 0309, 0316, 0321, and 0325. Uncommitted working-tree changes were not reviewed.

## 1. CRITICAL/HIGH

### RG-P1 — OpenAI-compatible cumulative tool arguments can be concatenated into invalid JSON (HIGH)

**Location:** `crates/vp-providers/src/openai.rs:365-390`

The new duplicate-argument guard only suppresses a repeated payload when the incoming string is byte-for-byte equal to the accumulated string and the accumulated string already parses as JSON. Many OpenAI-compatible gateways emit cumulative argument snapshots whose later snapshot is longer than the previous partial snapshot. For example, chunks `{"path":"a` followed by `{"path":"a.txt"}` are treated as two deltas and become `{"path":"a{"path":"a.txt"}`, rather than replacing the partial snapshot. The provider then emits a malformed tool call, causing the runtime argument validator to reject an otherwise valid tool request or route it through the malformed-arguments path.

The added test covers only a complete first payload followed by an identical complete payload, so it does not exercise the cumulative-snapshot case.

**Fix:** Track whether each provider stream uses delta or cumulative argument semantics, or deterministically recognize a valid JSON incoming snapshot and replace the accumulated value when it extends/repeats the same call. Add tests for partial → longer complete snapshot, partial → longer cumulative snapshot, and repeated snapshots with different whitespace.

### RG-P2 — MCP SSE accepts unlimited empty `data:` lines inside one event (HIGH)

**Location:** `crates/vp-core/src/mcp/http.rs:31-63, 68-145`

`BoundedSseDecoder` limits the sum of `data:` value lengths, but stores every line as a separate `String` in `data_lines`. Empty lines contribute zero to the byte check while still allocating a vector element and a `String` header. A remote MCP endpoint can therefore send an event containing an arbitrary number of `data:\n` lines without crossing `MAX_SSE_EVENT_BYTES` or `MAX_SSE_LINE_BYTES`; memory and CPU grow with the number of lines until process pressure or termination. The later `join("\\n")` also creates separator bytes that were not included in the event cap.

This is on the newly introduced bounded Streamable HTTP and legacy SSE path, so the advertised incremental bounds are bypassable with a low-bandwidth framing attack.

**Fix:** Count the full serialized event representation, including inter-line separators, and add a maximum data-line count. Prefer one bounded `String`/byte buffer with checked separator additions instead of an unbounded `Vec<String>`. Add a test with more than the line-count cap of empty `data:` fields and assert that decoding fails before unbounded allocation.

## 2. MEDIUM/LOW

### RG-P3 — Manual compaction reports a false cache-epoch change (MEDIUM)

**Location:** `crates/vp-core/src/agent/context/compaction.rs:546-565, 588-712`

The compatibility wrapper `compact_context_if_needed` always calls the epoch-aware implementation with `current_cache_epoch = None`. The epoch-aware path reads the most recent recorded `context.prompt_prefix` epoch as `cache_epoch_before`, then compares it with the passed value to produce `cache_epoch_after` and `cache_epoch_changed`. Consequently, manual/service compaction on a session that already has a prompt-prefix event records a non-empty `cache_epoch_before`, a null `cache_epoch_after`, and `cache_epoch_changed: true`, even when the active prompt epoch did not change. This pollutes `context.compaction`, `context.compaction.cache_reset`, cache-loss accounting, and review/cache telemetry; it can make a normal manual compaction look like an epoch invalidation.

The run-loop call supplies `Some(&prompt_epoch.hash)`, but the manual path does not. The ADR explicitly leaves cache epoch changes during compaction as a remaining coordination item, which makes this a telemetry correctness regression rather than a claimed closure of that item.

**Fix:** Resolve the current prompt-prefix epoch in the manual path from the same canonical prompt context used by the run loop, or record `cache_epoch_source: unavailable` with `cache_epoch_changed: false` when no current epoch is available. Add a manual-compaction test with an existing prompt-prefix event and assert the before/after/change fields.

### RG-P4 — Cache price reservation remains conservative rather than matching actual cache pricing (LOW/MEDIUM)

**Location:** `crates/vp-core/src/agent.rs:4273-4358`; `crates/vp-core/src/agent/run_loop/body.rs:1563-1576`

The live call site now passes cache-read and cache-write prices, which closes the specific missing wiring noted by ADR-0298. However, `PlanBudgetScope::requests_with_prices` stores the same input token count in each request and `BudgetRegistry` reserves all input at the highest input-side price. A call with cache-read tokens therefore consumes the same plan reservation as uncached input, and a call with cache-write tokens can be reserved at the maximum even when provider usage later reports a cheaper mix. This is safe for hard enforcement but can defer otherwise admissible work or make plan/scope forecasts materially pessimistic when cache pricing differs substantially.

**Fix:** Split scope reservations into uncached, cache-read, and cache-write token estimates when the request has a usable cache forecast; retain the current maximum-price fallback when the mix is unknown. Add exact-price tests covering read-cheap/write-expensive and write-cheap/read-expensive configurations.

### RG-P5 — ACP notification delivery remains unbounded at the SDK boundary (LOW)

**Location:** `crates/vp-core/src/acp/transport.rs:459-461, 599-604, 1110-1117`; ADR-0309 acknowledged this remaining item.

The internal HTTP event channel is bounded, but inbound ACP messages are forwarded through `futures_channel::mpsc::UnboundedSender` to the protocol client. A remote notification flood can therefore accumulate in the SDK-facing queue after the internal bounded channel has delivered messages. The same pattern is present in the WebSocket path. This is not a newly closed issue: ADR-0309 lists bounded notification channels as remaining, so it should not be presented as fully fixed by the remediation.

**Fix:** Add a bounded SDK-facing queue with explicit drop or connection-failure policy, and test a notification flood while the client consumer is stalled. Document the chosen behavior in the transport contract.

## 3. Test weaknesses / docs mismatch

- The OpenAI tool-call tests cover missing `index`, split names, and equal repeated complete arguments, but not cumulative snapshots that change length between chunks. This gap allowed RG-P1.
- The MCP SSE tests exercise oversized data and ordinary multiline events, but do not test zero-byte `data:` lines, event line-count limits, or separator-inclusive accounting. This gap allowed RG-P2.
- Context tests cover the epoch-aware run surface and compaction boundary replay, but do not cover the compatibility/manual compaction wrapper with an existing `context.prompt_prefix` event. This gap allowed RG-P3.
- ADR-0298 still documents the old “remaining body.rs call-site change” for cache prices even though the committed diff now wires `requests_with_prices`; the ADR should be updated to reflect the completed wiring and separately state the conservative highest-price reservation behavior.
- ADR-0309 explicitly lists ACP bounded notification channels and complete MCP/ACP body-reader coverage as remaining. The report and release claims should continue to treat these as open until the SDK-facing queue and every direct response path have the corresponding tests.
- ADR-0316 correctly states that Office/PDF parser timeouts detach in-process `spawn_blocking` work. The timeout bounds response latency but does not bound aggregate CPU consumption under repeated crafted inputs; this remains a documented limitation and needs a stress test if it is later claimed closed.

## 4. Verdict

**Changes requested.** The remediation materially improves provider, archive, media, context, and budget bounds, and the module splits appear mechanically consistent in the reviewed paths. Two new high-impact boundedness/protocol regressions should be fixed before accepting this slice: cumulative OpenAI-compatible tool argument handling (RG-P1) and the empty-line MCP SSE allocation bypass (RG-P2). The manual compaction epoch telemetry defect (RG-P3) should be corrected before relying on cache-loss or cache-reset metrics for operational decisions. The remaining ACP queue and conservative cache reservation items are lower priority, with the former already acknowledged as open by the ADRs.
