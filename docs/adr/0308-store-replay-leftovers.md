# ADR-0308: Store and replay audit leftovers

- **Status:** Accepted
- **Date:** 2026-12-20

## Decision

Starting a merge queue entry is event-backed in the same SQLite transaction as
its status and rollback target update. Repair keeps the existing
`pre_merge_commit` for legacy event histories and compares it when newer events
carry it. Projection-only legacy approvals, mailbox messages, memories, and
messages are preserved when no corresponding event family exists. SQLite uses
`NORMAL` synchronous mode by default; operators can set
`VERLINPARK_SQLITE_SYNCHRONOUS=FULL` for SQLite FULL durability, or `NORMAL`.
Other values fail closed.

## Tradeoff

`NORMAL` does not guarantee the latest committed transactions survive sudden
power loss. `FULL` requests SQLite's stronger WAL synchronization behavior at
additional write latency. The JSONL mirror is still flushed but not fsynced for
every event; SQLite remains authoritative during normal operation, and mirror
write failures are marked beside the session log. Neither mode guarantees
survival of storage hardware failure.

## Follow-up scope

Malformed JSON in remaining stored projection mappers, complete legacy-row
coverage for every projection family, broader manifest/template import bounds,
and a full event-family preservation matrix require further work and tests.
