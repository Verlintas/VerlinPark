# ADR-0337: Remote import protection, merge drain claims, and schema-open serialization

## Status

Accepted — 2026-12-26

## Context

Round-seven regression coverage exposed three lifecycle boundaries that need
direct tests: concurrent first-open/WAL negotiation before the schema migration
transaction, temporary remote refs/worktrees created before their merge-queue
row exists, and multiple stale merge-queue drainers racing to prepare one retry.

## Decision

- Serialize the in-process Store open/migration window, while retaining SQLite
  `busy_timeout`, WAL, `BEGIN IMMEDIATE`, and fail-closed schema downgrade checks
  for cross-process coordination.
- Treat a live remote-import operation as ownership of its recorded imported
  ref and worktree until explicit release or expiry.
- Make ownership updates token-fenced and require the operation to remain
  unexpired, so an expired worker cannot extend or publish stale artifact state.
- Keep merge drain claims durable and owner/token fenced; only an expired claim
  may be replaced, and concurrent drainers must produce at most one retry prep.
- Cover schema version and migration-ledger convergence with a concurrent-open
  stress test, plus engine/store lifecycle regressions for import and drain
  claims.

## Consequences

Concurrent Store opens in one process are deterministic but serialized through
schema initialization. This does not weaken newer-schema rejection or imply
cross-process exactly-once behavior. Remote-import and merge-drain ownership
remain local SQLite leases with expiry, not distributed locks.
