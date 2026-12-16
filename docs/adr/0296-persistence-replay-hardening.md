# ADR-0296: Persistence, replay, erasure, and recovery hardening

- **Status:** Accepted
- **Date:** 2026-12-16
- **Audit follow-up:** `05-store-events-replay.md` ST-1, ST-2, ST-3, ST-4, ST-5, ST-6, ST-7, ST-8, ST-9, ST-10, ST-13, ST-17, ST-20 (partial), ST-23, ST-24, ST-25; `04-merge-verifier-worktrees.md` MG-14; `11-code-quality-shortcuts.md` QC-1 (owned files)

## Context

The 2026-12-16 full code audit found several release-blocking recovery and
persistence defects:

- `repair_session_projections`, replay, and bundle import dropped run→identity
  and run→workspace bindings and ignored `agent.identity_binding` /
  `agent.workspace_binding` events (ST-1).
- Logical memory erasure deleted live SQLite rows but left erased content in
  `projects.jsonl` / `projects.jsonl.prev`; `db-rebuild` could resurrect it from
  a manifest snapshot that predated the erasure (ST-2).
- GUI-retention pruning treated unreadable mirrors as absent and left sequence
  gaps that `restore-log`/`db-rebuild` rejected as non-contiguous (ST-3).
- Malformed event payloads in SQLite were silently converted to `null` on every
  read path, letting replay/repair hide corruption (ST-4).
- Replay/repair loaded ~35 projections through separate lock acquisitions with
  no consistent snapshot or writer check (ST-5).
- Repair deleted and re-inserted artifacts, cascading away version history and
  artifact request idempotency rows (ST-6), and reset `pre_merge_commit` (ST-7).
- `remove_project` only checked four child tables and cascade-deleted project
  knowledge/evidence (ST-8).
- Manifest refresh depended on a hand-maintained RPC-name allowlist that omitted
  preemption/context-checkpoint policies and memory erasure, and rewrote the
  manifest even for failed RPCs (ST-9).
- `db-rebuild` loaded every mirror into memory, aborted globally on one
  malformed mirror line, and left ghost draft rows for failed sessions (ST-10).
- Startup merge recovery reset any clean session worktree to
  `pre_merge_commit` without checking that HEAD was the recorded merge (MG-14).

## Decision

### Bindings (ST-1)

`repair_session_projections` and `import_session_bundle` now persist
`identity_id`, `workspace_id`, and `parent_workspace_id` in `agents`. Replay and
repair fold `agent.identity_binding` and `agent.workspace_binding` events using
their full `payload["agent"]` snapshot, exactly like `agent.updated`. Bundle
import also preserves `merge_queue.pre_merge_commit` and artifact `version`.

### Logical erasure (ST-2)

Store `erase_agent_memory` (the function both Engine and tests call) now, after
committing the tombstone:

1. appends a content-free record to `<data_dir>/memory-erasures.jsonl`
   (`project_id`, `memory_id`, `content_hash`, `erased_at`);
2. rewrites `projects.jsonl` with `record_project_manifest_after_erasure`,
   which does **not** copy the old manifest to `projects.jsonl.prev` and removes
   any existing `.prev` file before the atomic rename.

`db-rebuild` loads the erasure ledger and applies it to each loaded manifest
snapshot before restoring memory projections/events: matching memory rows and
non-tombstone events are filtered out, missing content-free tombstones are
re-synthesized, and when any erasure exists the final manifest rewrite also uses
the compacting (no-`.prev`) path. The daemon manifest-refresh predicate includes
`agent.memory.erase`.

This remains **logical erasure** from live SQLite rows and manifests; it is not a
secure wipe of SQLite free pages, WAL, old backups, or external copies.

### GUI-retention prune and event-log restore (ST-3, ST-23, ST-24)

- A missing mirror (`NotFound`) is still allowed for imported/legacy sessions;
  any other mirror read error returns an error before DB rows are deleted, so
  the session is counted as skipped and its events remain intact.
- Prune mirror replacement and commit-failure rollback use a private temp file,
  fsync, and atomic rename rather than `std::fs::write`.
- `restore_session_log` and `replace_events` accept sequence **gaps** left by
  pruning but require strictly increasing, unique, non-zero sequences for the
  same session (matching SQLite primary-key semantics). `replace_events`
  validates input before deleting anything.
- `append_event` performs the session-existence check inside the insert
  transaction.

### Malformed event payloads (ST-4)

All SQLite event reads in `vp-store/src/store/events.rs` (`list_all_events`,
`list_events`, recent windows, `latest_event_by_kind`, GUI audit, cache reads,
etc.) now fail with an error naming the session id and sequence when the stored
`payload` is not valid JSON. Tolerant parsing remains only for explicitly
non-authoritative telemetry-shaped helpers outside this file. The team-plan
runtime-snapshot extraction in repair also fails closed on malformed JSON or
snapshot instead of silently skipping the pin.

### Consistent replay snapshot and stale-write check (ST-5)

`Engine::load_replay_data` creates a point-in-time SQLite snapshot with the
existing `VACUUM INTO` helper in a private temp directory, opens a temporary
`Store` on that snapshot, and loads every projection/event from it. This removes
torn multi-query views between concurrent writers. `repair_session` and
`rebuild_session` then write through a new
`repair_session_projections_checked(session_id, repair, expected_event_seq)`
which re-checks inside the write transaction that the live newest event sequence
still equals the snapshot's sequence and that the session is not active; a
concurrent append or activation fails closed with a retryable error instead of
overwriting newer state.

This is a consistent snapshot read plus optimistic stale-write rejection, not a
full transaction covering every repair sub-step (the usage ledger, coordination
tables, and `session.repaired`/`session.rebuilt` event are still separate store
calls). The repair of projections themselves remains one SQLite transaction.

### Artifact history and merge rollback targets (ST-6, ST-7)

- Repair no longer deletes all artifacts for a session. It deletes only IDs
  absent from the replayed artifact set, upserts current rows (including
  `version`), re-inserts the current version row, and reconstructs missing
  historical `artifact_versions` rows from `artifact.published`,
  `artifact.version_published`, and `artifact.version_restored` events with
  `ON CONFLICT DO NOTHING`. Existing version history is therefore preserved and
  a fresh rebuild can reconstruct it. `artifact_requests` rows for surviving
  artifacts are preserved (they still cascade only if the artifact itself was
  pruned). Replay's expected-artifact fold now handles version/restore events
  and compares `version`.
- Repair preserves an existing `merge_queue.pre_merge_commit` per entry id when
  replaying the queue, so `begin_merge_queue_entry`'s direct rollback-target
  update is not wiped even though that store method still does not emit its own
  event (owned by the merge agent; see Remaining gaps).

### Project removal and manifest refresh (ST-8, ST-9)

- `remove_project` now enumerates every table that has a `project_id` column
  and refuses deletion if any child row exists, listing the non-zero counts.
  This keeps it an empty-project recovery path rather than a cascade purge.
- Daemon manifest refresh uses a derived predicate
  `should_record_project_manifest(method, response)`: failed responses never
  refresh; `*.policy.set`, `project.*.set`, and all project-scoped mutable
  families (identity/employment/memory including erase, coordination, workspace,
  team templates, intake, programs, skills, approval grants/templates, host,
  remote bootstrap, MCP pins) refresh automatically. Inline unit tests cover the
  predicate.

### `db-rebuild` streaming and quarantine (ST-10, ST-20 partial, QC-1)

- Session mirrors are validated/read one at a time (sorted directory order);
  only session metadata is retained between the scan pass and restore pass. A
  malformed/unreadable mirror line reports the mirror path and line number in
  `skipped` and quarantines only that session.
- The mirror is re-validated immediately before inserting its session row; a
  failed restore now deletes the inserted session snapshot via
  `delete_session_snapshot` so no ghost draft row remains.
- Receipt-mirror verification now fails closed if the existing database cannot
  be opened instead of silently skipping validation.
- Backup sidecar rollback failures are logged/surfaced rather than ignored.

### Event mirror failures (ST-13 partial)

Mirror files are created with mode `0600`; a failed mirror append writes a
bounded `<session>/events.jsonl.error` marker (and the success path clears it).
`server.doctor` reports sessions with a marker as mirror mismatches. SQLite
`journal_mode`, `synchronous`, mirror `sync_data`, and schema migration
transactionality live in `schema.rs`/`store.rs` and are not changed here.

### Crash recovery HEAD verification (MG-14)

Startup merge recovery now resolves `pre_merge_commit` and the entry commit and
requires the session worktree to be fully clean (including untracked files).
It only resets when current HEAD is exactly a two-parent merge commit whose
parents are the recorded pre-merge commit and entry commit; already being at
`pre_merge_commit` is a recorded no-op skip. Any other HEAD (an operator/user
commit made while the daemon was down, a different merge, unresolved object)
emits `merge_queue.recovery_skipped` with the expected/actual detail and leaves
the worktree untouched.

### Bundle import blobs and bindings (ST-17 partial)

Blob bytes are staged to private temporary files while the import transaction is
open and renamed into the content-addressed final path only after commit; a
rolled-back/failed import removes its staged files (no orphan final blobs).
Project-root validation and engine-level import atomicity across post-commit
projection rebuilds remain open (engine import file not owned here).

### Landed sessions and error swallowing (ST-25, QC-1)

Repair preserves `landed` as a terminal session status even if the event stream
ends with an earlier status. In owned files, previously ignored send/rollback/
cleanup/sync failures now log or return context instead of `let _ =`.

## Consequences

- Regression tests in `crates/vp-core/tests/persistence_replay_hardening.rs`
  cover binding preservation through repair/rebuild, erasure manifest/ledger and
  stale-manifest rebuild, GUI prune restore/db-rebuild and unreadable mirrors,
  corrupt payload fail-closed, artifact versions/requests, `pre_merge_commit`
  preservation, remove-project guard, MG-14 positive/negative recovery,
  malformed-mirror quarantine, and mirror error markers.
- `cargo test -p vp-store --lib` passes (463 tests at the time of this change).
- Snapshot reads copy the database to a temp directory during replay/repair; this
  is bounded by DB size and is acceptable for maintenance operations but not a
  zero-copy transaction.

## Remaining gaps (outside this change's file ownership)

- ST-7 still needs `begin_merge_queue_entry` in `store/merge.rs` to emit a
  `merge_queue.updated` event; repair now preserves `pre_merge_commit` but the
  projection/event status divergence during merge remains.
- ST-11/ST-12/ST-13: schema versioning, transactional migrations,
  busy_timeout-before-journal_mode, DB/mirror `synchronous` choice, and
  `sync_data` require `store/schema.rs` / `store.rs`.
- ST-14 (`verify_repository` valid/authentic split), ST-15 (v1 ZIP anchor
  preservation), ST-16 (v1 ZIP entry/size caps), and `PRAGMA integrity_check`
  on restore live in `vp-core/src/backup.rs` and
  `vp-core/src/backup/repository/verify.rs`, which were not in this change's
  ownership.
- ST-17 engine-level `import_session` multi-step atomicity and project-root
  preflight require `vp-core/src/engine/runs/import.rs` / import policy changes;
  `artifact_requests` cannot be reconstructed from events after a full
  `db-rebuild` because request registration has no event.
- ST-18 legacy projection-only preservation for approvals/mailbox/memories/tasks,
  ST-19 single-transaction manifest capture/per-project recording, ST-20 stored
  JSON defaults in `store.rs`, policy-snapshot restore transaction, and mirror
  streaming remain open.
- ST-21 (`search_snippet` Unicode offsets) and ST-22 (FTS/LIKE merge) live in
  `store.rs`/`events.rs`; ST-22 was not addressed here.
