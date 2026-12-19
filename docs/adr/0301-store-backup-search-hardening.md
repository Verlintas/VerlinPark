# ADR-0301: Store schema, backup, search, and import hardening

- **Status:** Accepted
- **Date:** 2026-12-17
- **Audit follow-up:** `05-store-events-replay.md` ST-11, ST-12, ST-13, ST-14,
  ST-15, ST-16, ST-17, ST-19, ST-20 (partial), ST-21, ST-22, ST-26; ST-18 and
  ST-7 remain open outside this change's file ownership.

## Context

ADR-0296 closed the first persistence/replay batch (ST-1–ST-10, ST-23–ST-25).
The remaining store/backup/search findings covered nominal schema versioning,
non-transactional schema open, best-effort mirror durability, repository
verify verdicts, v1 ZIP restore safety and anchor preservation, engine import
atomicity, manifest capture, Unicode/substring search, and manifest/template
validation.

## Decision

### Incremental schema versioning and transactional open (ST-11, ST-12)

- `STORE_SCHEMA_VERSION` is now **2**. `SCHEMA_MIGRATIONS` records ordered
  versions: v1 `baseline_schema`, v2 `transactional_schema_migrations`.
  Databases written by the pre-hardening build (`user_version = 1`) and even an
  empty `user_version = 1` database open in place: the idempotent additive DDL
  and `ensure_column` convergence run inside one `BEGIN IMMEDIATE` transaction,
  a `schema_migrations` ledger records every applied version, and
  `user_version` advances to 2. A newer `user_version` or newer ledger entry is
  refused with `downgrade refused`.
- `Store::open` sets `busy_timeout` before any PRAGMA, checks the downgrade
  guard, then sets `foreign_keys`, `journal_mode=WAL`, and
  `synchronous=NORMAL`; schema creation/migration runs in one transaction with
  rollback on error.
- The database and existing `-wal`/`-shm` files are explicitly set to `0600`;
  event mirror creation and appends enforce `0600` on existing mirrors too.
  `ensure_column` now propagates row-iterator errors instead of swallowing them.
- Future non-additive migrations bump `STORE_SCHEMA_VERSION`, append to
  `SCHEMA_MIGRATIONS`, and gate DDL on the recorded version. Existing additive
  statements remain idempotent so old databases upgrade without data loss.

### Mirror durability tradeoff (ST-13)

- A failed mirror append still persists the bounded
  `<session>/events.jsonl.error` marker and is surfaced by `server.doctor`; all
  owned import/event paths log at error level rather than silently ignoring it.
- Per-event `sync_data`/`fsync` on the JSONL mirror is intentionally **not**
  enabled: it would fsync on every event and dominate event throughput. SQLite
  WAL + `synchronous=NORMAL` is crash-safe against process crashes, while a
  power-loss window for the newest commits and the post-commit mirror remains
  documented rather than hidden. This is not `synchronous=FULL` durability.

### Repository verification authenticity split (ST-14)

`RepositoryVerifyReport` now exposes `integrity_valid` and `authentic` in
addition to `valid`. `integrity_valid` covers chain, tombstones, entries,
blobs, and signed-head consistency; `authentic` requires signed metadata and
all snapshots signed/verified. `valid = integrity_valid && authentic &&
issues.is_empty()` is computed after the unsigned/mixed-chain issues are added,
so unsigned v2 repositories and mixed v2→v3 chains are never reported `valid`.
An integrity-valid but unsigned repository still advances the local anchor
because v2 repositories remain readable and rollback protection should still
track observed generations.

### v1 ZIP restore anchor preservation and caps (ST-15, ST-16, ST-20 partial)

- v1 restore validates and preserves `backup-anchor.json` across the directory
  swap (using `AnchorStore`, fail-closed on an invalid/symlinked anchor) and
  preserves `backup-anchor-events.jsonl` (bounded, regular file only).
- Restore enforces archive entry count, per-entry uncompressed size, and total
  uncompressed size limits from archive headers and the manifest before any
  extraction file is written. Checksum verification and extraction stream reads
  abort as soon as an entry exceeds the manifest size instead of hashing or
  writing an unbounded zip bomb.
- `verify_sqlite_header` still checks the SQLite magic and schema version, and
  now also runs `PRAGMA integrity_check` (through
  `vp_store::store::verify_sqlite_database_integrity`) before the restore swaps
  the database into place.

### Import atomicity and root preflight (ST-17)

- Bundle blobs are staged to private temp files during the transaction and
  finalized only after commit; a finalize failure compensates by deleting the
  staged/renamed files and rolling back the import. A failed transaction removes
  staged temp files via `Drop` (tested with a duplicate usage-row failure).
- Engine `import_session` now validates the project root before import: an
  existing project must match the bundle's canonical root; a new project must
  be a real git working tree or an empty directory (non-git non-empty
  directories such as `/`, `/tmp`, or another repository are rejected).
- If any post-commit projection rebuild fails, the engine calls
  `Store::rollback_imported_session_bundle`, which removes the imported session
  (and its mirror directory), removes project-scoped rows created for a newly
  created project, and deletes artifact blobs no other artifact references.
  The event is broadcast only after projections succeed.
- Imported agent identity/workspace bindings were already preserved by ADR-0296.

### Manifest capture and limits (ST-19, ST-26 partial)

- Full manifest recording now refreshes derived performance on the live
  connection, then captures every project snapshot from one read-only SQLite
  WAL snapshot (`BEGIN` on a dedicated read-only connection). This prevents
  concurrent writers from interleaving across the ~40 reads.
- `record_project_manifest_for_project(project_id)` records one project while
  preserving other projects' latest snapshots, avoiding full cross-project
  capture and history reads.
- `read_project_manifest` enforces configurable line (default 256 MiB) and
  total file (default 4 GiB) caps while streaming, failing closed with the
  path/line instead of unbounded allocation; malformed/truncated/legacy
  bounded manifest checks remain.
- `db-rebuild` validates portable team templates' record metadata against their
  body and recomputed content hash in addition to
  `validate_team_template_shape`, so tampered manifest template metadata fails
  closed.

### Search Unicode offsets and result merge (ST-21, ST-22)

- `search_snippet` builds an explicit lowercased-char → original-char index map
  instead of slicing the original string with lowercased character offsets, so
  Unicode case-folding length changes (for example `İ`) cannot shift excerpts.
- `Store::search` merges deduplicated FTS and LIKE/substring hits (sorted
  newest-first, truncated to the limit) instead of returning early when FTS has
  any ASCII hit, preserving recall for mid-token substring matches.

### Stored JSON failure and remaining gaps (ST-20, ST-18)

- Continuation watch/outcome JSON, run budget/runtime-snapshot/failure JSON,
  ACP agent args/env/headers, and MCP server args/env/headers now fail closed
  on malformed stored JSON rather than silently substituting defaults. Other
  legacy `unwrap_or_default` mapping sites in `store.rs` were not audited here.
- ST-18 (legacy projection-only preservation for approvals/mailbox/memories/
  tasks in `build_session_repair`/replay) and ST-7 (`begin_merge_queue_entry`
  event emission) require files outside this batch's ownership and remain open.
- Engine import compensation is best-effort cleanup after a committed store
  import; it is not a distributed transaction across filesystem and SQLite.
- Mirror durability remains WAL `NORMAL` without per-event fsync.

## Consequences

- Regression tests cover fresh/legacy/concurrent schema open, newer schema and
  ledger refusal, 0600 permissions, manifest line/total caps, per-project
  manifest recording, mirror marker behavior, `verify_repository` unsigned/
  mixed non-valid reports, v1 anchor preservation and invalid-anchor refusal,
  entry count/size caps, oversize entry rejection before writes, corrupt SQLite
  rejection before swap, engine import root rejection, staged-blob cleanup on a
  failed import, rollback of an imported session/project/blob, Unicode snippet
  offsets, and FTS+LIKE merge.
