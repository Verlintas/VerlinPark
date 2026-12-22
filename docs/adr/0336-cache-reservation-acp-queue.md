# ADR-0336: Cache-aware reservations and bounded ACP SDK delivery

Status: accepted

## Context

Provider input prices can differ for uncached, cache-read, and cache-write
tokens. A reservation that does not know the cache mix must remain conservative,
but a usable prompt-cache forecast should not reserve every input token at the
most expensive configured price. ACP's public SDK `Channel` is unbounded, so a
stalled SDK consumer must not allow a remote notification flood to accumulate
without a transport bound.

## Decision

`ScopeRequest` carries optional cache-read and cache-write token forecasts. When
both the cache policy/plan and the current prompt epoch provide a usable
forecast, reservations price the disjoint uncached/read/write portions at their
configured prices. Unknown or disabled forecasts use the previous highest
input-side price fallback. The hard token cap remains based on total input plus
output tokens.

HTTP and WebSocket ACP transports insert a bounded 256-message SDK handoff
queue before the SDK's unbounded channel. A full queue is a connection failure;
messages are never silently dropped or reordered. The transport reports the
failure through the normal driver error path and cleans up its reader tasks.

## Consequences

Known cache forecasts reduce pessimistic cost reservations while preserving
fail-closed behavior when the forecast is unavailable. The cache forecast is an
estimate for admission only; provider usage remains authoritative for settled
spend. A stalled ACP consumer terminates the connection after 256 queued
messages instead of consuming unbounded memory, so callers must reconnect or
resume according to the normal ACP contract.
