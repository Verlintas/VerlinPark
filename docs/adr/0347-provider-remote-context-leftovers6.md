# ADR-0347: Provider, remote, and context leftovers, round six

- **Status:** Accepted
- **Date:** 2026-12-27

## Decision

- Provider terminal completion reasons now use structured `ProviderError`
  variants for content filtering, refusal, and unknown completion reasons.
  Runtime retry classification treats each as non-retryable without matching
  human-readable error strings.
- MCP notification acknowledgements continue to drain response bodies through
  the existing bounded reader, while recording non-success status and drain
  failures in bounded debug diagnostics instead of silently discarding them.
- Context checkpoint replay remains fail-closed for malformed checkpoint
  creation events, with nested payload compatibility and deterministic timestamp
  ordering covered by existing tests. Parser admission remains two slots per
  parser family, with permits held inside detached blocking closures.

## Limits and remaining work

This round does not cancel in-process PDF/Office parsing, sandbox parser CPU, or
bound the ACP SDK's unbounded public channel beyond the transport-side bounded
handoff. Comprehensive MCP lifecycle/body-reader coverage across every direct,
initialize, SSE, WebSocket, and notification race remains incomplete. ACP
initialize/SSE/WebSocket integration coverage remains partial. Context cache-epoch
edge cases and token-estimator calibration consistency remain broader audit areas.
Workspace-wide validation was blocked by concurrent unrelated edits leaving
`crates/vp-core/src/agent.rs` syntactically incomplete; the focused provider and
remote suites passed.
