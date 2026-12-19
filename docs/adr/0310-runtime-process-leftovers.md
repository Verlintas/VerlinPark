# ADR-0310: Runtime and process audit leftovers

**Status:** Accepted  
**Date:** 2026-12-20

## Context

The 2026-12-16 runtime/process audit identified mismatches in effective provider
output limits, conversation reconstruction of legacy empty tool-call IDs,
supervised-process output growth between monitor polls, and stop classification
after a daemon crash.

## Decision

- A provider request always carries the effective configured output cap (the
  existing 4,096-token fallback when no cap is configured), matching context
  policy and token/cost reservations.
- Event and database conversation reconstruction repair empty assistant call
  IDs and their adjacent empty tool-result IDs deterministically, then apply the
  same interrupted-turn normalizer.
- Supervised-process output is checked at 100 ms monitor intervals and the
  child receives a kernel-enforced file-size ceiling slightly above the
  configured retention cap. Rotation remains best-effort and may lose bytes
  concurrent with tail rewrite, but output cannot grow without bound between
  polls.
- An explicit process stop atomically writes a private `stop.intent` marker
  containing the spawn nonce and command hash before signaling. Reconciliation
  validates that fence and records crash-time ambiguity as `unknown`; the
  monitor confirms terminal stopped state after observing the matching signal.

## Consequences

Requests no longer rely on an unspecified provider output default. Legacy tool
history remains valid across both reload paths. High-rate log growth is bounded
by the kernel ceiling, though a writer can temporarily exceed the retention cap
by the small safety margin and rotation can lose racing bytes. Stop markers are
removed after monitor settlement. Natural exit racing a stop is classified as
`exited` unless the observed signal matches the requested signal.

The parallel-safe remote network allowlist/comment mismatch (TL-21) is not
changed in this ADR because `agent/dispatch.rs` is outside the owned files for
this change.
