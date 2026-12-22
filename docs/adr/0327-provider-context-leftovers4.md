# ADR-0327: Provider and context leftovers, round four

- **Status:** Accepted
- **Date:** 2026-12-22

## Decision

- Compaction telemetry receives the run's current cache epoch and compares it
  with a validated prior epoch. A missing or malformed epoch is reported as
  unavailable instead of being treated as unchanged.
- Explicit cache warm telemetry reports whether the epoch was already observed
  in this session, while retaining cross-session reuse counts separately.
- Request token estimates include bounded message, tool-call, tool-schema, and
  role framing overhead. Context checkpoint fields whose limits are expressed
  in characters use character bounds rather than UTF-8 byte bounds.
- The remote operation ledger persists an in-flight intent before a mutation.
  Reopening a ledger preserves that marker and returns `InProgress`, so a
  helper restart cannot silently repeat an ambiguous side effect.

## Scope and remaining work

Provider adapters already use structured output-truncation errors and bounded
JSON error-body details. ACP probe protocol validation and the larger cache
continuity seed window are also present on this base. MCP lifecycle
serialization/backpressure and all transport body-reader coverage remain
separate follow-up work.
