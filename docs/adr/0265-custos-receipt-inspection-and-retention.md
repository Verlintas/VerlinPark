# ADR-0265 — CUSTOS action-receipt inspection and retention

Status: Accepted (2026-12-04). Extended by ADR-0269: receipts gain a
hash-chained evidence mirror, retention tombstones, `db-rebuild` replay,
backup inclusion, bundle export/import, and active-log erase/compaction.
SQLite remains authoritative and receipts remain non-event-backed operational
state.

## Context

`custos_action_receipts` stores the idempotency evidence for every scoped
action. There was no bounded operator listing and no retention sweep, so the
table only grew. Receipts are not event-backed projections and were not rebuilt
by `db-rebuild` or session bundles at the time of this decision.

## Decision

Add two explicit RPC/CLI surfaces:

- `custos.receipts.list` / `vp custos-receipts [--limit N] [--status S]`
  returns up to 500 newest receipts, optionally filtered to `requested`,
  `applied`, or `postcondition_failed`.
- `custos.receipts.prune` / `vp custos-receipts-prune --older-than-days N
  [--keep-latest N] [--dry-run] [--yes]` deletes receipts older than the
  retention window while keeping the newest N rows. The RPC requires
  `confirm=true`; the CLI requires `--yes` unless `--dry-run`.

Bounds: retention 1–3650 days, `keep_latest` ≤ 10,000, list limit ≤ 500. The
prune runs in an immediate SQLite transaction and reports candidates/deleted
counts. Dry-run counts without deleting.

Receipts are operational idempotency state. Action intents are short-lived
(≤300 seconds), so a retention window of at least one day cannot normally
enable unintended replay; the operator still chooses the window.

## Limits

- This does not make receipts event-backed. ADR-0269 later adds a hash-chained
  mirror, `db-rebuild` replay, backup inclusion, and bundle export/import;
  signed/anchored evidence remains open.
- Pruning removes the idempotency record but ADR-0269 writes a tombstone barrier;
  a retried pruned/erased intent is rejected until it uses a new intent id.
  Secure erasure and WAL/free-page cleanup remain open.
- No per-status/per-action retention policy, secure erase, WAL/free-page wipe,
  or backup erasure.
- Same-host SQLite only; no remote receipt store or attestation.
- Test-covered at the store layer only; no VM drill or primary-machine
  installation was performed.

## Consequences

Operators can inspect bounded receipt evidence and apply an explicit retention
window without hand-editing SQLite. ADR-0269 later adds receipt bundles and
rebuild replay; signed/anchored evidence and cryptographic erasure remain open.
