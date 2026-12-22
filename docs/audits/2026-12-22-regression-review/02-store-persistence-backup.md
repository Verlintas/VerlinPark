# Store / Persistence / Backup Regression Review

Reviewed committed changes only in `a75f5bd6..f38902b9`; uncommitted working-tree changes were not considered. Scope was limited to store schema/events/projects/backup/import/repair, identity-memory, merge/approvals, core backup/replay/repair/import/rebuild/support/diagnostics, daemon dispatch, and the backup repository CLI test.

## 1. CRITICAL/HIGH

### RG-S1 — v1 restore can report failure after replacing the live data directory

**Severity: HIGH**

`restore_backup_with_limits` renames the existing data directory aside, renames the extracted scratch directory into the target, disarms scratch cleanup, and only then writes the preserved anti-rollback anchor and anchor event log. If either post-swap write fails, the function returns an error without restoring the old directory or removing the newly installed directory ([crates/vp-core/src/backup.rs:405-440](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/backup.rs:405)). The old directory remains in the `restore-old-*` aside, but the target has already changed and the caller receives a failed restore result.

**Impact:** A disk-full, permission, ACL, or transient I/O error while restoring the anchor can leave the operator with a partially completed restore and an apparently failed command. The target may contain the restored database and project data but lack the local anti-rollback state. Retrying is ambiguous and can expose rollback-protection failures or overwrite the aside.

**Fix:** Treat the anchor and anchor-log writes as part of the swap transaction. Stage both files in the scratch directory before the first rename, after validating the existing anchor/log, then atomically install the complete directory. Alternatively, on any post-swap anchor failure, remove the new target and rename the aside back before returning the error; preserve the original error and report rollback failure separately. Add a test that makes the anchor destination unwritable (or injects a failing private-file write) after extraction and asserts the original target/database/anchor remain unchanged.

### RG-S2 — Invalid `VERLINPARK_SQLITE_SYNCHRONOUS` mutates journal state before failing closed

**Severity: MEDIUM** (release-safety impact can be HIGH for automated startup/recovery)

`prepare_connection` changes `journal_mode` to WAL before reading and validating `VERLINPARK_SQLITE_SYNCHRONOUS`; only afterward does it reject values other than `NORMAL` or `FULL` ([crates/vp-store/src/store/schema_guard.rs:46-61](/Users/apple/orca/projects/VerlinPark/crates/vp-store/src/store/schema_guard.rs:46)). `Store::open` therefore fails closed at the API level, but the failed attempt may already have changed the database journal mode and created `-wal`/`-shm` sidecars. No schema transaction rollback can undo that PRAGMA because `BEGIN IMMEDIATE` starts afterward.

**Impact:** A typo in the environment can leave durable SQLite sidecar state behind despite the failed open. This violates the expected “invalid configuration has no effect” boundary and complicates recovery/backup/permission checks, especially when a supervisor repeatedly retries startup.

**Fix:** Parse and validate the synchronous setting before any mutating PRAGMA, then configure the connection in the intended order. Add a regression test that opens a pre-existing database with an invalid value, asserts `Store::open` fails, and checks journal mode/sidecar state is unchanged (or explicitly documents and tests the allowed side effect). Also test that a failure during schema setup rolls back DDL and `user_version` without leaving a partially migrated ledger.

### RG-S3 — Import accepts a non-empty but unusable base commit

**Severity: MEDIUM**

The engine import path validates the project root and only requires `session.base_commit` to be non-empty during rehydration ([crates/vp-core/src/engine/runs/import.rs:276-286](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/engine/runs/import.rs:276)). It does not resolve the commit with `git rev-parse`/`cat-file` before accepting or rehydrating the archive. Worse, `worktree::rehydrate` attaches an already-existing branch without consulting `base_commit` ([crates/vp-core/src/worktree.rs:800-826](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/worktree.rs:800)), so a malformed archive can attach a local branch that does not correspond to the archived base. If the branch is absent, failure occurs later during `git worktree add`, after directory creation and pruning.

**Impact:** Imported archive evidence can be rehydrated onto the wrong local history, or import can succeed only to fail later with a confusing Git error. This undermines the stated base-commit safety boundary and makes reproducible archive recovery dependent on local branch names.

**Fix:** Before creating/attaching a worktree, resolve and verify `base_commit^{commit}` in the canonical project repository. When an existing branch is selected, verify its expected relationship to the imported base (or refuse branch attachment and create a deterministic imported branch from the verified base). Add tests for a missing commit, an invalid object type, an existing branch pointing elsewhere, and a valid commit with no existing branch; assert no partially created worktree remains on failure.

## 2. MEDIUM/LOW

### RG-S4 — Manifest predicate still misses source mutators

**Severity: MEDIUM**

The new derived predicate covers policy setters and explicitly lists `source.set_collection`, `source.set_labels`, and `source.embedding.reindex`, but it does not cover source creation/update/import/delete/refresh operations such as `source.add`, `source.add_note`, `source.add_file`, `source.add_url`, `source.import`, `source.update`, `source.delete`, and `source.refresh` ([crates/vp-daemon/src/dispatch.rs:320-406](/Users/apple/orca/projects/VerlinPark/crates/vp-daemon/src/dispatch.rs:320)). These are real project-scoped mutations in the source dispatch family ([crates/vp-daemon/src/dispatch/memory_source.rs:122-231](/Users/apple/orca/projects/VerlinPark/crates/vp-daemon/src/dispatch/memory_source.rs:122)). The manifest snapshot contains source state, so a successful source mutation can leave `projects.jsonl` stale even though the remediation describes automatic coverage for project-scoped mutable families.

**Impact:** A later `db-rebuild` can restore the old source snapshot and lose source rows or metadata changes made after the last manifest refresh. The failure is silent because the RPC itself succeeds.

**Fix:** Include the complete mutating `source.*` family by a narrow allowlist or an explicit `source.` mutator predicate, excluding only read/search/status methods. Add a test for each source mutation class that compares the manifest snapshot timestamp/content before and after success, and verifies failed source RPCs do not rewrite it.

### RG-S5 — Replay snapshot cleanup is best-effort and can leak private database copies

**Severity: LOW**

`load_replay_data` creates a private temporary directory and removes it only after the snapshot operation/load closure returns ([crates/vp-core/src/engine/runs/support.rs:12-41](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/engine/runs/support.rs:12)). Cleanup errors are only logged. A panic, task cancellation, process termination, or repeated filesystem failure can leave a complete SQLite snapshot under the system temporary directory. The directory is mode `0700`, but it contains the full database and can accumulate across failed repair/replay attempts.

**Impact:** Sensitive local state can persist outside the daemon data directory, and repeated failures can consume disk space. This is a bounded operational leak rather than a correctness corruption issue.

**Fix:** Use a small RAII cleanup guard whose `Drop` attempts removal, and add startup/maintenance cleanup for only the fixed `verlinpark-replay-snapshot-*` prefix with strict ownership/path checks. Add a cancellation/failing-load test that verifies the temporary directory is removed.

### RG-S6 — `map_progress_row` remains a silent JSON corruption fallback in a remediation-owned store path

**Severity: LOW**

The remediation hardens many stored JSON mappers, but `map_progress_row` still turns malformed `satisfied`, `in_loop`, `progressing`, `blockers`, and `evidence` JSON into empty values via `unwrap_or_default` ([crates/vp-store/src/store.rs:6704-6721](/Users/apple/orca/projects/VerlinPark/crates/vp-store/src/store.rs:6704)). This is directly relevant to ADR-0313’s preserved progress projection family: a corrupt legacy row can be read as an intentionally empty progress round, then preserved or used in repair decisions without an error.

**Impact:** Corrupt progress evidence can disappear semantically while replay/repair reports success. This is lower risk than malformed authoritative event payloads, but it contradicts the fail-closed row-boundary direction and can hide damaged operator evidence.

**Fix:** Replace each fallback with `decode_stored_json`/typed conversion errors naming the column and row. Add malformed-row tests through `list_progress_rows`, `session.replay`, and `session.repair`, including the legacy projection-only preservation case.

## 3. Test weaknesses / docs mismatch

- The reviewed regression tests cover the normal anchor-preservation and corrupt-database paths, but do not exercise a failure after the directory swap at the anchor or anchor-log write. That is the failure window in RG-S1.
- Schema tests cover valid `NORMAL`/`FULL` values and newer-version refusal, but do not assert that an invalid synchronous value causes no journal-mode/sidecar mutation. The ordering in `schema_guard.rs` makes that test important.
- Import tests cover missing base-commit fields and root validation, but not an unresolvable non-empty commit or an existing local branch that bypasses the base commit. The latter is the concrete branch-attachment hazard in RG-S3.
- Manifest predicate unit tests enumerate collection/label changes but omit the source add/update/import/delete/refresh mutator family. The predicate comments claim broad project-scoped coverage while the test matrix does not prove it.
- The ADR-0301/0319 language describes import/re-hydration base-commit safety and manifest hardening, but the implementation validates only presence of the former and only a subset of source mutators for the latter. The report should not claim those boundaries are complete until the tests above exist.
- No new defect was assigned to the known ADR-0308 gaps that the ADR explicitly leaves open (for example, general mirror fsync durability or unrelated legacy projection families); those were treated as pre-existing and outside this regression review’s goal.

## 4. Verdict

**CONDITIONAL — do not treat the store/backup remediation as fully closed.** The committed changes materially improve schema migration, event fail-closed behavior, replay consistency, backup verification, import compensation, and legacy projection preservation. However, RG-S1 is a release-blocking restore atomicity defect: a post-swap anchor-write failure can leave a failed command with a replaced data directory. RG-S2–RG-S4 should be fixed before declaring the persistence/backup audit remediation complete; RG-S5–RG-S6 are lower-priority hardening items. The highest-value follow-up is to make the restore swap include the preserved anchor atomically, then add injected-failure tests for restore, schema-open, import-base validation, and all source manifest mutators.
