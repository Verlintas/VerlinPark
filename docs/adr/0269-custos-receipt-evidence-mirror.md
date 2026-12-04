# ADR-0269 — CUSTOS receipt evidence mirror, tombstones, and rebuild replay

Status: Accepted (2026-12-04)

Extends ADR-0265 (receipt listing/retention). Receipts remain operational
idempotency rows, not session events.

## Context

CUSTOS action receipts were SQLite-only. `db-rebuild` recreated the receipt
table empty, and project/daemon receipts had no session event that could
reconstruct them. Retention deleted rows without leaving evidence of the
deletion. A full database restore could therefore lose applied/postcondition
evidence, and a pruned receipt could reappear if a stale database was restored.

## Decision

Keep an append-only, hash-chained receipt evidence mirror under
`<data-dir>/custos/receipts/`.

### Schema and scope

`custos_action_receipts` gains `project_id` and `scope`
(`session|project|daemon|unknown`) columns. Receipt insertion resolves scope
from the session's project, the `project_dispatch` target, or the daemon target.
The existing receipt payload is unchanged.

Retention writes a `custos_receipt_tombstones` row in the same transaction as
the delete: intent id, erased timestamp, reason, content SHA-256, and a
`mirrored` flag.

### Mirror format

`custos/receipts/receipts.jsonl` contains one canonical record per line:

- schema, contiguous `seq`, intent id, recorded timestamp, project id, scope;
- state `present` with the full receipt and its content hash, or state
  `erased` with a content hash, erase timestamp, and reason;
- `prev_hash`, `content_hash`, and a chained `hash`.

`custos/receipts/manifest.json` is a 0600 manifest with the generation, record
and tombstone counts, and the head hash. The directory is 0700. The log is
bounded to 100,000 records / 64 MiB and each record to 1 MiB.

The chain is tamper-evident for accidental or non-root edits. It is not
signed, authenticated, or externally anchored.

### Write and repair rules

- SQLite remains authoritative. The mirror is appended after the receipt
  transaction commits; a failed append is logged and repaired from SQLite at
  daemon startup.
- Startup and `custos.receipts.reconcile` compare SQLite with the folded mirror.
  Missing records are appended. A mirror that is only behind is repaired. A
  mirror that contains evidence SQLite neither has as a receipt nor as a
  tombstone fails closed instead of being deleted automatically.
- A manifest that is behind the log is recoverable and rewritten by reconcile.
  A truncated log, bad hash, bad content hash, bad sequence, or manifest ahead
  of the log fails closed.
- An empty database with a non-empty mirror is treated as the rebuild case:
  reconcile reports the drift without deleting the mirror, and `db-rebuild`
  replays it.

### Rebuild and backup

`db-rebuild` reconciles the mirror from the old database before moving it,
validates the mirror, and replays the folded latest record per intent into the
new database. A tombstone wins over an older present record; a present record
newer than a tombstone restores. Existing different rows are never overwritten.
`RebuildReport` and the CLI report a receipt count.

v1 ZIP and v2/v3 repository backups include the mirror log and manifest through
the same checksum/path allowlist as projects, session mirrors, and artifacts.

### Surfaces

- `custos.receipts.status` and `.verify` return mirror presence/validity, head,
  counts, pending tombstones, drift, and bounded issues; both are read-only and
  safe-mode allowed.
- `custos.receipts.reconcile` requires `confirm:true` and is not safe-mode
  allowed.
- CLI: `vp custos-receipts-status`, `custos-receipts-verify`,
  `custos-receipts-reconcile --yes`; the human renderer has explicit receipt
  list/status/prune shapes.

## Security properties

- The mirror stores receipt metadata only: no prompts, file content, secrets,
  lease tokens, discovery tokens, or seed material.
- Pruned receipts leave a content-free tombstone in SQLite and the mirror, so a
  later rebuild cannot resurrect them.
- A corrupt/ahead mirror fails closed; a merely missing/behind mirror is
  backfilled from SQLite.
- The mirror is not another authority for action execution. It never satisfies
  `load_custos_receipt_tx` and is never used by the action verifier.
- Imported backups restore the mirror as data, not as authorization.

## Limits

- The hash chain is unkeyed and local. A root-level attacker who can rewrite
  both SQLite and the mirror is not detected; it is not a transparency log,
  remote attestation, or signed evidence bundle.
- No dedicated export/import bundle with an external content hash, no secure
  erase/compaction of old mirror lines, and no WAL/free-page/backup erasure yet.
  Prune is a logical tombstone, not a cryptographic erase.
- The mirror appends are not part of the receipt SQLite transaction. A crash can
  leave the mirror behind; startup/rebuild reconciliation repairs that case.
  There is no exactly-once mirror write across a crash.
- Reconcile/append are serialized with the in-process mirror lock, but this is
  same-host SQLite/process coordination, not cross-host fencing.
- `unknown` scope is used for legacy/manual receipts whose session is gone.
- Test-covered only; no VM drill or primary-machine installation.

## Consequences

Receipt evidence now survives `db-rebuild` and backup/restore without becoming a
session event or a second authorization source. Retention leaves durable
tombstones. Bundle portability, authenticated evidence, and secure erasure
remain separate work.
