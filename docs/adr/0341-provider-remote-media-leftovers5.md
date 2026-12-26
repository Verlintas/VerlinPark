# ADR-0341: Provider, remote, media, and context leftovers, round five

- **Status:** Accepted
- **Date:** 2026-12-26

## Decision

- Durable remote-ledger completion now appends and syncs its terminal row before
  releasing the in-memory in-flight marker. An append failure therefore leaves
  the operation blocked as `InProgress` in the current process instead of
  allowing a duplicate mutation.
- PDF and Office parsing remain in-process, but each parser now has two
  process-wide admission slots. A permit moves into the blocking closure, so a
  caller timeout does not free capacity while detached parser work continues.
- ACP HTTP response reading is tested for unknown-length direct response bodies;
  accepted responses are also drained through the same configured byte cap.

## Limits and remaining work

Admission limits do not cancel or sandbox a parser already running, and do not
bound total CPU time across malicious input beyond the existing input limits,
timeouts, and two detached workers per parser family. ACP SDK channel internals
remain unbounded behind the bounded transport handoff. Comprehensive body-reader
coverage across every MCP initialize/direct/SSE response and every ACP
initialize/SSE/WebSocket path remains open. Provider error-classification,
context checkpoint malformed-event/replay policy, cache epoch edge cases, and
token-estimator calibration were not changed in this round. No claim is made
that these audit areas are closed.
