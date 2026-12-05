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
  tombstone is reported as drift and preserved; the daemon replays it at
  startup, and `db-rebuild` replays it into the new database. Reconcile never
  deletes mirror-only evidence automatically.
- A manifest that is behind the log, or a single unterminated trailing record
  from a crash during append, is recoverable: reconcile truncates the torn tail
  and rewrites the manifest. A truncated log below the manifest, bad hash, bad
  content hash, or bad sequence fails closed. Record/byte caps are enforced
  before append and before compaction.
- Compaction writes the new manifest first and the new log with an atomic
  rename; a crash between those steps leaves a stale-but-recoverable manifest
  over the old valid log. A generation rewrite records the previous head.
- An empty database with a non-empty mirror is treated as the rebuild case:
  reconcile reports the drift without deleting the mirror, and `db-rebuild`
  replays it.

### Rebuild and backup

`db-rebuild` reconciles the mirror from the old database before moving it,
validates the mirror, and replays the folded latest record per intent into the
new database. A tombstone wins over an older present record; a present record
newer than a tombstone restores. Existing different rows are never overwritten.
`RebuildReport` and the CLI report a receipt count.

`db-rebuild` also restores imported bundles from
`custos/receipts/imported/` into the isolated bundle table. v1 ZIP and v2/v3
repository backups include the mirror log, manifest, and imported bundle files
through the same checksum/path allowlist as projects, session mirrors, and
artifacts.

### Surfaces

- `custos.receipts.status` and `.verify` return mirror presence/validity, head,
  counts, pending tombstones, drift, and bounded issues; both are read-only and
  safe-mode allowed.
- `custos.receipts.reconcile` requires `confirm:true` and is not safe-mode
  allowed.
- CLI: `vp custos-receipts-status`, `custos-receipts-verify`,
  `custos-receipts-reconcile --yes`; the human renderer has explicit receipt
  list/status/prune shapes.

### Evidence bundle

`custos.receipts.export` returns a bounded current-state bundle containing live
receipts and content-free tombstones. It fails instead of truncating when
either list exceeds the requested limit. The bundle has schema
`verlinpark.custos_receipt_bundle/v1` and a domain-separated SHA-256 over the
canonical body; the CLI writes it as private JSON and refuses to overwrite
without `--force`.

`custos.receipts.import` requires `confirm:true`, verifies schema/hash/bounds
and duplicate intent ids, and stores the bundle in
`custos_imported_receipt_bundles` keyed by content hash plus a content-addressed
`custos/receipts/imported/<sha256>.json` file. Imported evidence never enters
`custos_action_receipts`, so it cannot satisfy local idempotency. Re-importing
the same hash is idempotent. `db-rebuild` restores the isolated bundle table
from those files, and backups include the directory.
`custos.receipts.imported.list/prune` provide bounded inspection and explicit
dry-run/confirm retention: files are renamed aside before the DB delete,
unlinked only after commit, and restored if the delete fails.

### Erase and compaction

`custos.receipts.erase` requires an explicit intent id and confirmation. It
commits an `operator_erase` tombstone and deletes the live row, appends the
tombstone, and compacts the mirror to the latest record per intent. This removes
older present payloads from the active log; it is not a secure wipe of
filesystem free pages, WAL, or prior backups.

`custos.receipts.compact` rewrites the active mirror with the latest record per
intent, re-chains it, and records the previous head in the new manifest. It
requires confirmation and does not change SQLite receipt rows.

CLI: `custos-receipts-export`, `-import`, `-erase`, `-compact`.

## Security properties

- The mirror stores receipt metadata only: no prompts, file content, secrets,
  lease tokens, discovery tokens, or seed material.
- Pruned receipts leave a content-free tombstone in SQLite and the mirror, so a
  later rebuild cannot resurrect them.
- A corrupt/truncated mirror fails closed; a missing/behind mirror is
  backfilled from SQLite; mirror-only evidence is preserved and replayed at
  startup/rebuild rather than silently deleted.
- The mirror is not another authority for action execution. It never satisfies
  `load_custos_receipt_tx` directly, imported evidence is isolated, and replay
  restores rows into SQLite before they can affect idempotency.
- Imported backups restore the mirror as data, not as authorization.

## Limits

- The hash chain is unkeyed and local. A root-level attacker who can rewrite
  both SQLite and the mirror is not detected; it is not a transparency log,
  remote attestation, or signed evidence bundle.
- Bundle hashes are unsigned SHA-256 commitments, not signatures or external
  attestations. A verifier must obtain the expected hash through a trusted
  channel to detect a wholesale bundle replacement.
- Erase/compaction removes payloads from the active mirror but does not wipe
  SQLite free pages, WAL, filesystem blocks, or prior backups. Prune and erase
  are logical tombstone semantics, not cryptographic erasure.
- The mirror appends are not part of the receipt SQLite transaction. A crash can
  leave the mirror behind; startup/rebuild reconciliation repairs that case.
  There is no exactly-once mirror write across a crash.
- Reconcile/append are serialized with the in-process mirror lock, but this is
  same-host SQLite/process coordination, not cross-host fencing.
- `unknown` scope is used when a legacy/manual receipt has no session id; a
  missing session row keeps scope `session` with an empty project id.
- Test-covered only; no VM drill or primary-machine installation.

## Consequences

Receipt evidence now survives `db-rebuild` and backup/restore without becoming a
session event or a second authorization source. Retention leaves durable
tombstones, bundles provide portable hash-verified evidence, and erase/compact
removes active-log payloads. Signed/anchored evidence and true secure erasure
remain separate work.
