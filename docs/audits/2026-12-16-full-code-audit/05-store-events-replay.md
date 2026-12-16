# VerlinPark Full Code Audit — 05: Persistence, Events, Replay, Projections, Migrations, Recovery

- **Date:** 2026-12-16
- **Repository:** `/Users/apple/orca/projects/VerlinPark`
- **Audit mode:** Read-only production-code audit (no source/test/config changes; this report is the only file created)
- **Auditor scope:** `crates/vp-store/src/store.rs`, `crates/vp-store/src/paths.rs`, `crates/vp-store/src/store/schema.rs`, `schema_*.rs`, `schema_guard.rs`, `events.rs`, `store/backup/**`, `store/projects.rs`, `store/sessions.rs`, `store/agents.rs`, `store/merge.rs`, `store/runs.rs`, `store/lease.rs`, `store/identity_memory/**`, and the remaining `crates/vp-store/src/store/*` modules; `crates/vp-core/src/engine/runs/{replay.rs,repair.rs,import.rs,support.rs,diagnostics.rs,export.rs}`; `crates/vp-core/src/backup.rs`, `crates/vp-core/src/backup/**` (anchor/signing/crypto/repository); `crates/vp-core/src/rebuild.rs` (`db-rebuild`); `crates/vp-daemon/src/dispatch.rs` manifest-refresh integration points.
- **Method:** Line-by-line static review of transaction boundaries, SQL construction, schema/migration flow, event+projection pairing, replay/repair/import/rebuild semantics, backup/restore/anchor integrity, and daemon RPC persistence hooks; cross-checked callers in `vp-core`/`vp-daemon`; grepped for `TODO/FIXME/unimplemented!`, dynamic SQL, unbounded queries, `unwrap`/`expect` in non-test code, `user_version`, PRAGMAs, and existing tests. No dynamic execution or mutation was performed. Claims are cited to the current tree as `file:line`.

---

## Findings by Severity

### CRITICAL

No CRITICAL finding met the bar of remotely triggerable code execution or immediate whole-system compromise. However, **ST-1 through ST-10 are release-blocking HIGH findings** involving silent data loss, broken erasure guarantees, broken recovery, and event/projection invariant violations.

---

### HIGH

#### ST-1. Repair and `db-rebuild` silently destroy run→identity/workspace bindings and ignore binding events
- **Severity:** HIGH
- **Citations:**
  - `crates/vp-store/src/store/backup/repair.rs:163-195` (`DELETE FROM agents` at `:163-167`, re-`INSERT INTO agents` at `:165-193`)
  - `crates/vp-core/src/engine/runs/repair.rs:90-101` (`build_session_repair` folds only `agent.snapshot`/`agent.updated`)
  - `crates/vp-core/src/engine/runs/replay.rs:749-765` (`replay_report` folds only `agent.snapshot`/`agent.updated`)
  - `crates/vp-store/src/store/agents.rs:166-239` (binding writers emit `agent.workspace_binding` and `agent.identity_binding`, each with a full `agent` payload)
  - `crates/vp-store/src/store.rs:3464-3496` (`get_agent_tx`/`map_agent_record` selects `identity_id, workspace_id, parent_workspace_id`)
  - `crates/vp-store/src/store/schema.rs:2691-2695` (additive columns `identity_id`, `workspace_id`, `parent_workspace_id`)
  - `crates/vp-core/src/rebuild.rs:560-563` (rebuild calls `restore_session_log`), `crates/vp-core/src/engine/runs/diagnostics.rs:365` → `rebuild_session` → `repair_session_projections`
- **Impact:** Any `session.repair`, `session.rebuild`, or `vp db-rebuild` nulls every run→identity and run→workspace link. S6 performance/attribution and S4 workspace association silently lose their durable evidence, and replay continues to report `agents_matches == false` after repair because the serialized `AgentRecord` differs from the event payload (`replay.rs:761-770`). A post-rebuild identity session can never converge and every future repair repeats the loss.
- **Evidence:**
  - The `agents` INSERT explicitly lists 14 columns and omits `identity_id`, `workspace_id`, `parent_workspace_id` (`store/backup/repair.rs:165-193`), while `AgentRecord` carries and serializes all three (`vp-protocol/src/types.rs:13930-13960` via `store.rs:3464-3496`).
  - `set_agent_workspace_binding_with_snapshot` writes event kind `agent.workspace_binding` with payload `{"agent": agent, ...}` (`store/agents.rs:166-196`), and `set_agent_identity_with_snapshot` writes `agent.identity_binding` (`store/agents.rs:204-238`). Neither is recognized by the replay filter (`replay.rs:749-758`) or repair filter (`repair.rs:90-101`).
  - Replay compares `serde_json::to_value(AgentRecord)` for projected vs replayed agents (`replay.rs:759-770`), so omitting the fields guarantees mismatch whenever a binding exists.
- **Concrete fix:**
  1. Add `identity_id, workspace_id, parent_workspace_id` to the `INSERT INTO agents` in `store/backup/repair.rs:165-193` and the corresponding `params![]`.
  2. Treat `agent.identity_binding` and `agent.workspace_binding` like `agent.updated` (extract `payload["agent"]`) in both `replay.rs:749-765` and `repair.rs:90-101`.
  3. Do the same in bundle import (`store/backup/import.rs:922-940`, see ST-17) so archives keep bindings.
  4. Add regression tests: create identity+workspace binding, run `repair_session` and `rebuild_session`, assert `agents.identity_id/workspace_id/parent_workspace_id` are preserved and `replay.consistent == true`.

#### ST-2. Logical memory erasure is undone by `projects.jsonl` and `db-rebuild`
- **Severity:** HIGH
- **Citations:**
  - `crates/vp-store/src/store/identity_memory/lifecycle.rs:335-423` (`erase_agent_memory` deletes `agent_memory_events`/`agent_memories` and appends content-free tombstone; no manifest write)
  - `crates/vp-core/src/engine/memory/agent_memory.rs:132-141` (`Engine::erase_agent_memory` only forwards to store)
  - `crates/vp-daemon/src/dispatch/agent.rs:460-468` (`agent.memory.erase` RPC)
  - `crates/vp-daemon/src/dispatch.rs:333-339` (manifest-refresh allowlist includes remember/update/supersede/forget/verify/sweep/replay but omits `agent.memory.erase`)
  - `crates/vp-store/src/store/projects.rs:292-347` (`record_project_manifest` serializes `agent_memories` and `agent_memory_events`)
  - `crates/vp-store/src/store/projects.rs:677-706` (`write_project_manifest_atomic` retains previous complete file and its `projects.jsonl.prev` copy)
  - `crates/vp-core/src/rebuild.rs:245-295` (`rebuild_database` restores from manifest event stream/snapshot)
- **Impact:** After an approved logical erasure, the erased memory content remains in the latest `projects.jsonl` line (and older manifest lines/`.prev`/backups), and `vp db-rebuild` resurrects the erased memory because the manifest still contains its creation event/snapshot and no tombstone. This violates the advertised S5 logical-erasure guarantee and leaks supposedly erased content through backup/rebuild paths.
- **Evidence:**
  - `erase_agent_memory` removes rows (`lifecycle.rs:388-403`) and appends the tombstone (`:405-423`), but no code path calls `record_project_manifest()` for it (`engine/memory/agent_memory.rs:132-141`; `dispatch.rs:333-339` omits the method name).
  - The existing test `crates/vp-core/tests/identity_memory.rs:1137-1215` verifies bundle export and store-level replay after erasure, but never inspects `projects.jsonl` or invokes `rebuild_database`.
  - `rebuild_database` reads the manifest `agent_memory_events` and reconstructs memories via `memories_from_events` (`rebuild.rs:258-290`), so an old manifest snapshot rewrites the deleted rows and events.
- **Concrete fix:**
  1. In `Engine::erase_agent_memory` (or store + daemon wrapper), call `record_project_manifest()` after erasure and add `"agent.memory.erase"` to the dispatch allowlist.
  2. Rewrite/compact the manifest so old lines/`.prev` do not retain erased content (e.g., rewrite `projects.jsonl` without previous copies or document manifest as sensitive and enforce a rewrite on erase; ensure backups are treated accordingly).
  3. Make `rebuild_database` refuse a manifest snapshot older than an erasure tombstone if the live DB is available, or always sync the manifest atomically with erasure.
  4. Add test: remember secret → erase → read `projects.jsonl` (no secret) → drop DB/rebuild → assert memory absent and secret not in DB.

#### ST-3. GUI-retention prune breaks `restore-log`/`db-rebuild` and mishandles unreadable mirrors
- **Severity:** HIGH
- **Citations:**
  - `crates/vp-store/src/store/events.rs:498-500` (`let mirror_text = std::fs::read_to_string(&mirror_path).ok(); let mirror_present = mirror_text.is_some();`)
  - `crates/vp-store/src/store/events.rs:544-563` (inserts `gui.timeline_pruned` audit event at next seq, then deletes `gui.action` rows at arbitrary seqs)
  - `crates/vp-store/src/store/events.rs:571-599` (mirror rewrite skipped when `!mirror_present`; temp+rename)
  - `crates/vp-core/src/engine/runs/diagnostics.rs:335-368` (`restore_session_log` requires `seq` contiguous from 1 at `:345-359`, then `replace_events` at `:363`, `rebuild_session` at `:365`)
  - `crates/vp-core/src/rebuild.rs:560-563` (failed `restore_session_log` only appended to `skipped`)
  - `crates/vp-store/src/store/tests.rs:16240-16300` (prune tests do not test restoration)
- **Impact:**
  1. On any mirror read error (EACCES, invalid UTF-8, truncated read, I/O error), prune treats the mirror as absent, deletes authoritative DB rows (`:555-561`), and skips rewriting the mirror (`:573-578`). The stale mirror still contains the "pruned" events, so `session.log_status` reports drift and `restore-log` re-imports them.
  2. Even on success, deleting selected seqs leaves gaps in the event sequence (only the new audit event is appended). `restore_session_log` demands contiguous `1..N` (`diagnostics.rs:345-359`), so every session that ever pruned `gui.action` events can no longer be restored from its log or rebuilt by `db-rebuild` (counted as skipped at `rebuild.rs:560-563`, leaving a draft row).
- **Concrete fix:**
  1. `match fs::read_to_string(&mirror_path)`: NotFound → `mirror_present = false`; any other error → return error before deleting rows (the doc comment at `events.rs:473-485` claims this already, but the `.ok()` contradicts it).
  2. Do not require contiguous sequence numbers for restoration. Validate strictly increasing unique sequences (matching DB PK semantics) and/or preserve contiguous seqs by keeping tombstone rows; update `restore_session_log` accordingly.
  3. Add tests: prune then `restore_session_log` succeeds; prune then `rebuild_database` restores session; unreadable mirror causes prune to skip without deleting DB rows.

#### ST-4. Malformed event payloads are silently converted to `null` on all read paths
- **Severity:** HIGH
- **Citations:**
  - `crates/vp-store/src/store/events.rs:143`, `:188`, `:636`, `:701`, `:727`, `:823`, `:855`, `:887`, `:908`, `:931` (`serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null)`)
  - `crates/vp-store/src/store/events.rs:896-914` (`list_all_events`, used by replay/export/rebuild, has same fallback at `:908`)
  - `crates/vp-store/src/store/events.rs:320` (`gui` audit payload uses `unwrap_or_default()`)
  - `crates/vp-core/src/engine/runs/support.rs:4-91` (`load_replay_data` uses `store.list_all_events`)
- **Impact:** A single corrupted event row (bit rot, manual/partial write, bad import) becomes a `null` payload for replay/repair/diagnostics/tool-activity. Replay computes projections from a stream missing that event's meaning; `repair_session` then overwrites live projections with the collapsed state and reports success after hiding corruption. Status/approval/plan/finish events can silently disappear.
- **Evidence:** Every mapping closure reads `String` and does `from_str(...).unwrap_or(Value::Null)`, including `list_all_events` at `events.rs:901-911`, which is the authoritative input for `ReplayData.events`. `read_event_mirror` fails closed on malformed JSON (`events.rs:61-69`), so DB and mirror behave inconsistently.
- **Concrete fix:** Return an error with `session_id` and `seq` when payload JSON fails to parse (at least for `list_all_events`, replay, repair, rebuild, and export read paths); reserve tolerant parsing for explicitly non-authoritative telemetry/diagnostic helpers; add a test that corrupts one `events.payload` row and asserts replay/repair fails closed and does not rewrite projections.

#### ST-5. Replay/repair/rebuild are not snapshot-isolated or writer-serialized and span multiple transactions
- **Severity:** HIGH
- **Citations:**
  - `crates/vp-core/src/engine/runs/support.rs:4-91` (`load_replay_data`: ~35 separate `Store` calls, each taking/releasing the `Mutex<Connection>` independently at `store.rs:2745-2750`)
  - `crates/vp-core/src/engine/runs/replay.rs:958-961` (`replay_session` has no quiescence check)
  - `crates/vp-core/src/engine/runs/replay.rs:963-1022` (`rebuild_session`: check on `:964`, load on `:965`, then separate transactions; `session.rebuilt` appended at `:1012-1018`)
  - `crates/vp-core/src/engine/runs/repair.rs:412-471` (`repair_session`: check on `:413`, load `:414`, then `repair_session_projections`, `replace_usage_ledger`, notes/decisions/scaling/recoveries, then `session.repaired` at `:461-468`)
  - `crates/vp-core/src/engine/support.rs:336-359` (`ensure_session_not_active` is a one-time status read)
  - `crates/vp-store/src/store/backup/repair.rs:4-614` (the single store tx covers one call, not the whole repair)
- **Impact:** Projections and events are read via a torn multi-query snapshot; concurrent appends between queries produce false drift and can cause repair to apply a stale status/message/queue view over newer events (e.g., rolling a session from `running` back to `idle`). Even for a quiescent session, a crash or error after the first repair transaction leaves partially repaired projections, usage ledger, and coordination tables with no `session.repaired` event (multi-step non-atomicity). `repair_session_projections` also bypasses `allowed_session_transition` (`store.rs:2726-2737`).
- **Concrete fix:**
  1. Load all replay data inside one `BEGIN`/read transaction on the store connection (new `Store::load_replay_snapshot` called under one lock/transaction).
  2. Acquire a session lease/write guard and re-check active status inside the final write transaction before modifying projections; hold it through audit event append.
  3. Perform all projection replacements, ledger replacement, and `session.repaired`/`session.rebuilt` event insertion in a single SQLite transaction.
  4. Add a concurrency test (append events while replaying/repairing) and a fault-injection test asserting no partial repair.

#### ST-6. Repair destroys artifact version history and artifact request idempotency records
- **Severity:** HIGH
- **Citations:**
  - `crates/vp-store/src/store/backup/repair.rs:393-424` (`DELETE FROM artifacts WHERE session_id = ?1` at `:394-397`, re-inserts only current `artifacts` rows at `:398-424`)
  - `crates/vp-store/src/store/schema.rs:1032-1047` (`artifact_versions ... artifact_id REFERENCES artifacts(id) ON DELETE CASCADE`)
  - `crates/vp-store/src/store/schema.rs:1052-1062` (`artifact_requests ... artifact_id REFERENCES artifacts(id) ON DELETE CASCADE`)
  - `crates/vp-core/src/engine/runs/support.rs:534+` (`expected_artifacts` reconstructs only the current artifact from `artifact.published`)
  - `crates/vp-core/src/engine/artifacts.rs:234-256` (version history and restore API reads `artifact_versions`)
- **Impact:** Any `session.repair`/`rebuild_session`/`db-rebuild` of a session with artifacts permanently deletes all previous artifact versions (breaking `artifact.diff`, `restore_artifact_version`, version history UI) and artifact request keys (breaking de-duplication/idempotency). No event replay reconstructs version rows. This is irreversible user-content loss.
- **Concrete fix:** Either (a) avoid `DELETE FROM artifacts` and perform per-id upsert + delete only IDs absent from replay, or (b) replay `artifact.version_published` events into `artifact_versions` and restore `artifact_requests` from events. Add a test creating 3 artifact versions, running repair and rebuild, and asserting `list_artifact_versions` retains all 3 versions and requests.

#### ST-7. `begin_merge_queue_entry` mutates the merge queue without an event; repair wipes `pre_merge_commit`
- **Severity:** HIGH
- **Citations:**
  - `crates/vp-store/src/store/merge.rs:215-238` (direct `UPDATE merge_queue SET status='merging', pre_merge_commit=?`; no `insert_event_tx`)
  - `crates/vp-core/src/engine/merge.rs:1129-1139` (engine wrapper calls store method, no event)
  - `crates/vp-core/src/engine/runs/support.rs:329-348` (replay reconstructs queue only from `merge_queue.enqueued`/`merge_queue.updated`)
  - `crates/vp-store/src/store/backup/repair.rs:190-238` (repair re-inserts queue rows with `pre_merge_commit` hard-coded to `NULL` at `:196-197`)
  - `crates/vp-core/src/engine/runs/support.rs:351-354` (`pre_merge_commit` intentionally excluded from comparison)
  - `crates/vp-store/src/store/merge.rs:413-424` (`interrupted_merge_recoveries` filters `pre_merge_commit IS NOT NULL`)
  - `crates/vp-core/src/engine/runs/diagnostics.rs:49-105` (startup reset uses `entry.pre_merge_commit`, skips if `None`)
- **Impact:** While an entry is merging, projection status diverges from the event stream (`replay` mismatch). A repair/rebuild sets `pre_merge_commit = NULL`; after a crash during merge, `interrupted_merge_recoveries()` skips the entry and the session worktree is left in a possibly half-merged state instead of being reset to the recorded pre-merge HEAD.
- **Concrete fix:** Emit `merge_queue.updated` (full entry including `pre_merge_commit`) in the same transaction as `begin_merge_queue_entry`; include `pre_merge_commit` in replay/repair state (or persist the rollback target in a separate recovery table outside projection repair); add tests asserting replay consistency after `begin_merge_queue_entry` and that repair preserves `pre_merge_commit`.

#### ST-8. `remove_project` guard is incomplete and cascade-deletes project knowledge/evidence
- **Severity:** HIGH
- **Citations:**
  - `crates/vp-store/src/store/projects.rs:64-101` (guard checks only `sessions`, `agent_identities`, `agent_workspaces`, `intake_tasks` at `:76-99`; `DELETE FROM projects` at `:101`)
  - `crates/vp-store/src/store/schema.rs:1109`, `:1272`, `:1455`, `:1479`, `:1813` (project-scoped tables with `REFERENCES projects(id) ON DELETE CASCADE`, including sources/skills/programs/approval/team-template tables)
  - `crates/vp-store/src/store/schema_claims.rs:11` (`claims.project_id REFERENCES projects(id) ON DELETE CASCADE`)
  - `crates/vp-daemon/src/dispatch/project.rs:64-80` (`project.remove` explicit confirmation only)
- **Impact:** A project with no sessions, identities, workspaces, or intake tasks but with knowledge sources, claims, skills, approval grants/templates, audit rows, policy snapshots, programs, team-template links, or agent memories is treated as "empty"; `DELETE FROM projects` silently cascades and permanently destroys all of it. The error message at `projects.rs:98` reports only the four checked counts, misleading the operator.
- **Concrete fix:** Before deletion, count (or at minimum block on) every project-scoped table (`sources`, `source_chunks`, `skills`, `claims`, `programs`, `project_team_templates`, `policy_snapshots`, `approval_grants`, `approval_templates`, `approval_audit`, `agent_memories`, etc.) and return a message listing non-zero child counts; alternatively require an explicit `purge_knowledge: true` confirmation. Add a test with a source/claim/skill/approval grant that asserts `remove_project` refuses and preserves rows.

#### ST-9. Project manifest refresh is an incomplete hand-maintained RPC allowlist → policy settings revert on `db-rebuild`
- **Severity:** HIGH
- **Citations:**
  - `crates/vp-daemon/src/dispatch.rs:307-379` (after-dispatch match on literal RPC method names to call `record_project_manifest`)
  - `crates/vp-core/src/engine/projects.rs:121-146` (`set_preemption_policy` writes SQLite, no `record_project_manifest`)
  - `crates/vp-core/src/engine/checkpoints.rs:601-622` (`set_context_checkpoint_policy` writes SQLite, no `record_project_manifest`)
  - `crates/vp-daemon/src/dispatch/project.rs:481-490` (`project.preemption_policy.set` route)
  - `crates/vp-daemon/src/dispatch/session.rs:523-532` (`session.context.policy.set` route)
  - `crates/vp-core/src/rebuild.rs:155-160`, `:420-500` (`db-rebuild` restores policies from manifest snapshot; see `snapshot.preemption_policy`/`context_checkpoint_policy` restore around `:452-462`)
  - `crates/vp-daemon/src/dispatch.rs:307-379` (match executes regardless of whether the RPC response is an error)
- **Impact:** Changes to preemption policy and context-checkpoint retention policy (both absent from the allowlist and without internal manifest writes) are never persisted to `projects.jsonl`; after a database loss/`db-rebuild`, those settings silently revert to the previous manifest snapshot. The same architectural gap is what causes ST-2 (`agent.memory.erase` omitted). Because the trigger also runs for failed RPCs, a failed mutating RPC still rewrites the whole manifest.
- **Concrete fix:** Move manifest recording into the store/engine policy setters (e.g., a single `persist_project_change` helper or transactional outbox) so persistence cannot depend on a daemon route list; remove the RPC-name allowlist; check response success before refreshing if retained. Add a test iterating every `*.set`/project policy RPC → `record_project_manifest` → parse manifest → `rebuild_database` → assert value preserved.

#### ST-10. `db-rebuild` loads all mirrors into memory and globally aborts on one malformed line
- **Severity:** HIGH
- **Citations:**
  - `crates/vp-core/src/rebuild.rs:37-76` (`read_mirrors` returns all `Vec<(String, Vec<Event>)>`; `events += mirror.len()` at `:64`)
  - `crates/vp-core/src/rebuild.rs:656-689` (`read_mirrors` parses every line; `?` at `:678-684` aborts entire rebuild on first malformed line)
  - `crates/vp-core/src/rebuild.rs:560-563` (session restore failures collected in `skipped`; session row already inserted at `:559`)
  - `crates/vp-core/src/rebuild.rs:578` (`record_project_manifest` still runs after skipped sessions)
- **Impact:**
  1. A single crash-truncated line in any session mirror makes `vp db-rebuild` fail globally with no per-session salvage/repair option.
  2. Memory usage scales with total event history across all sessions (all mirrors retained simultaneously).
  3. Sessions that fail `restore_session_log` remain in the new DB as `draft` rows with no events (inserted at `:559`), while the command returns `Ok` with a `skipped` list — silently incomplete recovery can look successful to scripts.
- **Concrete fix:** Stream/parse one mirror at a time, drop each session's events after restore, bound memory; quarantine malformed sessions (report path/line) and offer strict vs continue mode; on failure roll back/remove the inserted session snapshot; make the report clearly non-zero/failing when sessions are skipped (or record explicit status/error).

---

### MEDIUM

#### ST-11. Schema versioning is nominal (`user_version` fixed at 1) with untracked autocommit migrations
- **Severity:** MEDIUM
- **Citations:**
  - `crates/vp-store/src/store/schema_guard.rs:6-27` (`STORE_SCHEMA_VERSION: i64 = 1`; `check_downgrade` rejects only `version > 1`; `mark_current` writes 1)
  - `crates/vp-store/src/store/schema.rs:21-22`, `:2485-2987` (dozens of `ensure_column` migrations run on every open; `mark_current` at `:2990`)
  - `crates/vp-core/src/backup.rs:598-611` (restore checks only header `user_version`)
- **Impact:** The downgrade guard is effectively a placeholder: an older build opening a DB created/modified by a newer build sees `user_version == 1` and proceeds. Future non-additive changes have no ordered migration record; migrations are not applied in a transaction (ST-12). Restore cannot distinguish schema generations.
- **Concrete fix:** Introduce a real migration history table and bump `user_version` per release/migration; run migrations in a single transaction; reject unknown versions and verify migrated schema conforms; update restore's version check to the same source of truth.

#### ST-12. Schema open/migrations are non-transactional and race-prone; busy timeout set after `journal_mode`; DB/mirror perms not explicit
- **Severity:** MEDIUM
- **Citations:**
  - `crates/vp-store/src/store/schema.rs:15-22` (`Connection::open`, then `journal_mode` at `:17`, `foreign_keys` `:18`, `synchronous` `:19`, `busy_timeout` only at `:20`, then `execute_batch` at `:22`)
  - `crates/vp-store/src/store.rs:6433-6444` (`ensure_column` does `PRAGMA table_info` then autocommit `ALTER TABLE`, swallowing row-iterator errors via `filter_map(Result::ok)`)
  - `crates/vp-store/src/store/events.rs:37-40` (`OpenOptions::new().create(true).append(true)` creates `events.jsonl` without explicit 0600 mode)
- **Impact:** Concurrent Store opens (daemon restart overlap, CLI command against live data dir) can hit immediate `SQLITE_BUSY` on `journal_mode` before `busy_timeout` is installed; two openers can race `table_info`+`ALTER` and fail one daemon start; a crash mid-migration leaves partial DDL. DB and mirror files rely entirely on the 0700 parent directory for secrecy.
- **Concrete fix:** Set `busy_timeout` before any PRAGMA; run all schema creation/migrations inside `BEGIN IMMEDIATE`; set `0o600` explicitly on DB/WAL/mirror creation (`OpenOptionsExt::mode(0o600)`); add concurrent-open test and a crash-mid-migration test.

#### ST-13. Event durability/mirror consistency is best-effort and silent
- **Severity:** MEDIUM
- **Citations:**
  - `crates/vp-store/src/store/schema.rs:19` (`synchronous = NORMAL` under WAL)
  - `crates/vp-store/src/store/events.rs:6-28` (`append_event` commits SQLite, then logs `warn!` if mirror append fails)
  - `crates/vp-store/src/store/events.rs:30-45` (`append_event_mirror` opens/appends/flushes, no `sync_all`/`sync_data`, no size/failure marker)
  - Repeated warn-only pattern across store modules, e.g. `crates/vp-store/src/store/sessions.rs:296`, `:422`, `:769`, `crates/vp-store/src/store/agents.rs:123`, `crates/vp-store/src/store/merge.rs:111`, `crates/vp-store/src/store/runs.rs:91` (`if let Err(error) = self.append_event_mirror(...) { tracing::warn! ... }`)
- **Impact:** Under `synchronous=NORMAL`, power loss can lose recently committed SQLite transactions. Independently, a failed mirror write (disk full, permission, I/O error) leaves SQLite acknowledging an event that the recovery mirror lacks; `db-rebuild` is then silently incomplete with no persistent indicator. Mirror append ordering after releasing the connection lock also permits mirror lines to be written out of seq order (acknowledged in `events.rs:70-74`, sorted on read).
- **Concrete fix:** Persist a mirror failure marker or last-mirrored sequence in `store_meta` and alert in `server.doctor`/`backup`; use `sync_data` or accept documented data-loss window; consider `synchronous=FULL` for a durable event log; add a mirror-failure fault test.

#### ST-14. `verify_repository` computes `valid` before adding unsigned/mixed-chain issues
- **Severity:** MEDIUM
- **Citations:**
  - `crates/vp-core/src/backup/repository/verify.rs:306-312` (`let valid = issues.is_empty() && ...`)
  - `crates/vp-core/src/backup/repository/verify.rs:336-342` (pushes "repository format is unsigned" issue after `valid` was computed)
  - `crates/vp-core/src/backup/repository/verify.rs:343-356` (appends revoked-key audit; mixed-chain issue added later)
- **Impact:** An unsigned repository (or mixed v2→v3 chain) returns `valid: true` while `issues` is non-empty. Callers/tests/automation that gate on `valid` alone treat an unauthenticated repository as valid; integrity vs authenticity semantics are ambiguous.
- **Concrete fix:** Compute `valid` after every `push_issue`; expose separate `integrity_valid` and `authentic` flags if both meanings are intended; add tests asserting `valid == false` when `issues` is non-empty.

#### ST-15. v1 ZIP restore silently deletes the anti-rollback anchor
- **Severity:** MEDIUM
- **Citations:**
  - `crates/vp-core/src/backup.rs:229-382` (`restore_backup` swaps entire `data_dir` with scratch contents; removes previous dir at `:365-372`)
  - `crates/vp-core/src/backup.rs:936-972` (`classify_archive_path` allowlist excludes `backup-anchor.json`)
  - `crates/vp-core/src/backup/anchor.rs:251-256` (`AnchorStore::new(data_dir)` → `data_dir/backup-anchor.json`)
  - `crates/vp-core/src/backup/repository/mod.rs:1112-1127` (repository restore explicitly preserves anchor bytes across swap)
- **Impact:** Restoring a v1 ZIP drops the repository anti-rollback high-water mark (not included in the restore scratch). Subsequent repository verify/restore accepts older generations silently until the next anchor record. Inconsistent with repository restore behavior.
- **Concrete fix:** Read and preserve `backup-anchor.json` (and its event log/lock as appropriate) across the v1 restore swap, or restore it after the swap with the same fail-closed semantics as `repository/mod.rs:1112-1127`; add a test that sets a high-water mark, restores a v1 ZIP, and asserts a lower generation is still rejected.

#### ST-16. v1 ZIP restore has no entry-count/size caps; extraction writes before size rejection
- **Severity:** MEDIUM
- **Citations:**
  - `crates/vp-core/src/backup.rs:40-41` (only `MAX_MANIFEST_BYTES` = 8 MiB)
  - `crates/vp-core/src/backup.rs:392-408` (`read_restore_plan` loops all archive entries with no count cap)
  - `crates/vp-core/src/backup.rs:505-531` (`verify_checksums` hashes every entry fully, no size cap)
  - `crates/vp-core/src/backup.rs:533-585` (`extract_entry` streams entire entry to disk, checks `written != entry.size` only after EOF at `:558-565`)
- **Impact:** A malicious/corrupt backup archive with many entries or huge compressed payload can exhaust disk/CPU before failing; extraction writes unbounded data to the restore scratch path even when manifest declares a smaller size (size check happens after writing). Local files, but restore is a recovery operation run under pressure.
- **Concrete fix:** Enforce max entry count, max per-entry uncompressed size, and max total uncompressed bytes from manifest and actual stream; abort as soon as `written > entry.size`; add zip-bomb/oversize-entry tests.

#### ST-17. `import_session` is not atomic across store + projection rebuild; import drops agent bindings; blob writes occur before commit
- **Severity:** MEDIUM
- **Citations:**
  - `crates/vp-core/src/engine/runs/import.rs:4-192` (bundle commit at `:29-31`, then separate projection rebuilds/transactions at `:35-190`; e.g., `replace_coordination_notes` at `:86-92`)
  - `crates/vp-store/src/store/backup/import.rs:922-940` (`INSERT INTO agents` omits `identity_id`, `workspace_id`, `parent_workspace_id`)
  - `crates/vp-store/src/store/backup/import.rs:1160-1176` (decodes base64 and writes `data_dir/artifacts/blobs/<sha>.zst` with `std::fs::write` before transaction commit)
  - `crates/vp-core/src/engine/runs/import.rs:6-15` (only checks bundle project root `is_dir()`)
  - `crates/vp-store/src/store.rs:1822-2725` (thorough cross-reference validation; but note import store creates project row from bundle-provided root at `store/backup/import.rs:21-48`)
- **Impact:** A failure in any post-commit projection-rebuild step leaves an imported archive with events/projections partially rebuilt (though re-import of same session id is refused at `store/backup/import.rs:781-785`, so retry requires cleanup). Bundle agent bindings are lost on import (same fields as ST-1), causing replay drift on the imported archive. An attacker-supplied import bundle can write blobs before the transaction fails/rolls back, leaving orphan files in the blob directory. A bundle can create a project row pointing at any existing local directory (e.g., `/tmp`, `/`, a different repo) based only on `is_dir()`.
- **Concrete fix:** Wrap all projection rebuilds in the same store transaction as the import (or use a staging/importing state rolled back on failure); include binding columns in the agents insert; decode/write blobs to temp files after validation and commit/cleanup with the transaction; require the project root to be a real git repository or an operator-confirmed existing project binding.

#### ST-18. Repair is non-conservative for legacy/projection-only rows outside the explicitly guarded tables
- **Severity:** MEDIUM
- **Citations:**
  - `crates/vp-core/src/engine/runs/repair.rs:63-297` (`build_session_repair` sets `approvals: Some(Self::expected_approvals(data))` at `:276`, `memories`, `questions`, `tasks`, `queue`, `artifacts`, `agent_messages`, `steering`, `continuations`, `test_results`, etc. unconditionally)
  - `crates/vp-core/src/engine/runs/support.rs:457-532` (`expected_approvals` returns empty when no approval events exist, and silently skips malformed events at `:462-465`)
  - Legacy guards exist only for gates/contracts/instructions/effects/prompt-prefix (`repair.rs:305-353`, `replay.rs:266-286`, `:360-405`)
  - `crates/vp-store/src/store/backup/repair.rs:100-180`, `:240-330` (DELETE+INSERT for messages/mailbox/agents/queue/questions/tasks/steering/continuations/artifacts/approvals/memories)
- **Impact:** For legacy/imported archives that carry projection rows without matching events, replay reports drift and `repair_session` deletes/replaces those rows with empty/fabricated values (e.g., approvals, mailbox, steering, test results). The code's own comments acknowledge this legacy case for several tables but not for others, creating silent data loss during archive maintenance.
- **Concrete fix:** Apply a uniform rule in `build_session_repair`/`replay_report`: if a projection table has rows and its event family has zero events (legacy/imported), preserve the projection and emit an explicit "projection-only, not event-backed" warning rather than deleting it; add legacy-archive repair tests for approvals/mailbox/memories/tasks.

#### ST-19. Manifest recording is global, non-atomic across reads, expensive, and triggered on failed RPCs
- **Severity:** MEDIUM
- **Citations:**
  - `crates/vp-daemon/src/dispatch.rs:307-379` (refresh triggered on method-name match regardless of `response` success)
  - `crates/vp-store/src/store/projects.rs:292-424` (`record_project_manifest` loops all projects, rebuilds performance for each at `:302-310`, performs ~40 separate lock-taking reads at `:311-414`)
  - `crates/vp-store/src/store/projects.rs:339-347` (unbounded `agent_identity_events`, `agent_coordination_events`, `agent_workspace_events`, `agent_memory_events` lists)
  - `crates/vp-store/src/store/projects.rs:411` (`approval_audit` up to 100,000 rows)
  - `crates/vp-store/src/store/projects.rs:677-706` (`write_project_manifest_atomic`: temp+fsync+rename; `projects.jsonl.prev` copied non-atomically before rename)
- **Impact:** Concurrent mutations can be interleaved across the ~40 reads producing a snapshot mixing old and new policy/evidence state; every manifest-recording RPC costs O(all projects × all history) and rebuilds derived performance; failed RPCs still pay this and can overwrite manifest with partial/unchanged state. Manifest size/memory grows unbounded with event history.
- **Concrete fix:** Capture one project's manifest from a single SQLite read transaction, record only the touched project, skip on error responses, bound/stream large event streams and cap manifest size; avoid recomputing derived performance on every write.

#### ST-20. Assorted recovery/integrity gaps (transactional replace, policy snapshot side effects, receipt preflight, header-only restore, JSON defaults)
- **Severity:** MEDIUM
- **Citations:**
  - `crates/vp-store/src/store/events.rs:77-104` (`replace_events` deletes/reinserts without validating seq uniqueness/contiguity and without rewriting mirror); `crates/vp-core/src/engine/runs/diagnostics.rs:360-368` (calls `replace_events` then `rebuild_session` which appends `session.rebuilt` separately)
  - `crates/vp-core/src/engine/runs/repair.rs:393-408` (`restore_policy_snapshots_from_events` inserts rows one by one without a transaction; called before drift check at `repair.rs:414-417` / `replay.rs:966`)
  - `crates/vp-core/src/rebuild.rs:80-88` (`if let Ok(receipt_store) = Store::open(data_dir)` silently skips receipt mirror validation when DB open fails)
  - `crates/vp-core/src/backup.rs:586-612` (`verify_sqlite_header` checks only magic + `user_version`, not `PRAGMA integrity_check`)
  - `crates/vp-core/src/backup.rs:332-372` (rename swap without fsync of parent directory; crash can lose directory entry)
  - `crates/vp-store/src/store/events.rs:47-75` (`read_event_mirror` reads entire mirror file into a `String` unbounded)
  - `crates/vp-store/src/store.rs:3805-3835`, `:4414-4443`, `:6486-6515` (`map_session_continuation`, `map_session_run`, `map_acp_agent`, `map_mcp_server` use `serde_json::from_str(...).unwrap_or_default()`, silently defaulting corrupt stored JSON)
- **Impact:** Corrupt stored JSON (provider args, headers, continuation watch targets, run budgets, runtime snapshots) is silently replaced with defaults in memory and subsequent rewrites; a failed receipt-store open skips validation; a checksum-valid but internally corrupt DB can be restored and swapped in; a crash after rename before directory sync can leave missing data dir; large mirrors can OOM `session_log_status`/`restore`.
- **Concrete fix:** Validate `replace_events` input strictly; move policy-snapshot restore into the repair transaction; surface receipt-open failure in rebuild; run `PRAGMA integrity_check` on restore before swap and fsync parent directory after renames; stream/bound mirror reads; fail closed on malformed stored policy/continuation/run JSON (or quarantine rows).

---

### LOW

#### ST-21. `search_snippet` slices original text by lowercased char offsets
- **Severity:** LOW
- **Citations:** `crates/vp-store/src/store.rs:6720-6736`
- **Impact:** Unicode case-folding can change length (`İ`→`i`+combining mark), shifting the snippet window or showing the wrong excerpt. Clamped length prevents panics.
- **Concrete fix:** Compute display offsets from the original string with a case-insensitive char iterator, or lowercase per-char with one-to-one mapping; add non-ASCII snippet test.

#### ST-22. `search` returns early when FTS has any ASCII hit, dropping substring-only matches
- **Severity:** LOW
- **Citations:** `crates/vp-store/src/store/events.rs:945-961`
- **Impact:** Searching an ASCII substring that matches some FTS token returns only FTS hits and skips `search_like`, missing other messages containing the substring mid-token; search results are incomplete depending on unrelated hit presence.
- **Concrete fix:** Merge/deduplicate FTS and LIKE results (or clearly document FTS-only behavior), keeping bounded result count; add test where one message matches FTS and another only substring.

#### ST-23. `append_event` session-existence check is a separate lock acquisition (TOCTOU)
- **Severity:** LOW
- **Citations:** `crates/vp-store/src/store/events.rs:12-16`
- **Impact:** Session could be removed between check and insert; foreign key / transaction still prevents orphan event, returning a lower-level SQLite error instead of "session not found".
- **Concrete fix:** Perform the session-exists check inside the insert transaction.

#### ST-24. Prune mirror rollback on commit failure uses non-atomic `std::fs::write`
- **Severity:** LOW
- **Citations:** `crates/vp-store/src/store/events.rs:601-610`
- **Impact:** If `tx.commit()` fails after mirror rename, restoring `previous_mirror` with `std::fs::write` can truncate the mirror if interrupted; storage errors could lose mirror lines.
- **Concrete fix:** Restore via temp file + rename (or keep an atomic backup path) and surface failure.

#### ST-25. Repair bypasses session status-transition guard
- **Severity:** LOW
- **Citations:** `crates/vp-store/src/store/backup/repair.rs:10-38` (direct `UPDATE sessions SET status = ?1`), `crates/vp-store/src/store.rs:2726-2737` (`allowed_session_transition` only enforced by `update_session_status_with_event` in `sessions.rs:735-772`)
- **Impact:** Repair can move a `landed` session back to `idle`/`running` if event history ends with an earlier status; violates the "landed is final" invariant.
- **Concrete fix:** Enforce terminal-status rules in repair (or preserve `landed` status) and add test.

#### ST-26. Imported/legacy manifest data accepted without validating full portable template semantics or manifest line caps
- **Severity:** LOW
- **Citations:** `crates/vp-store/src/store.rs:1607-1708` (`read_project_manifest` rejects truncated/malformed lines but has no file-size/line-size cap and loads all lines), `crates/vp-core/src/rebuild.rs:37-76`
- **Impact:** Very large `projects.jsonl` can exhaust memory during rebuild; a corrupt line fails rebuild fail-closed (documented behavior) but there is no streaming size bound.
- **Concrete fix:** Enforce max manifest line/file size and stream per-project rebuild; document/fail with explicit path and line.

---

## Cutting Corners / TODOs / Missing Tests

### Marked TODOs / shortcuts
- No `TODO`, `FIXME`, `HACK`, `XXX`, `todo!`, or `unimplemented!` markers exist in the audited Rust files (only the unrelated `TODO_INVALID` tool-error label in `crates/vp-core/src/tooling/errors.rs:557`).
- Structural shortcuts found instead:
  1. **Nominal schema version:** `STORE_SCHEMA_VERSION = 1` with per-open `ensure_column` autocommit migrations (`schema_guard.rs:6`, `schema.rs:2485-2990`).
  2. **Best-effort event mirroring:** post-commit mirror writes with `tracing::warn!` only (`events.rs:20-45` and every store module, e.g. `sessions.rs:296`).
  3. **Hand-maintained daemon manifest allowlist:** `dispatch.rs:307-379`, already missing `agent.memory.erase`, `project.preemption_policy.set`, `session.context.policy.set` (ST-2, ST-9).
  4. **Ad-hoc legacy preservation:** selective "no events → preserve projection" rules per table (`repair.rs:305-353`, `replay.rs:266-286`, `:360-405`) while other projections are unconditionally reconstructed (ST-18).
  5. **Deliberate rollback-target loss:** `pre_merge_commit` excluded from replay/repair (`support.rs:351-354`; `store/backup/repair.rs:196-197`).
  6. **Multi-transaction repair/rebuild:** sequential store calls with no enclosing transaction (ST-5).

### Missing tests (concrete cases to add)
1. **Identity/workspace binding preservation (ST-1):** create session + identity assignment + agent identity/workspace binding events; run `repair_session` and `rebuild_session`; assert `agents.identity_id`, `workspace_id`, `parent_workspace_id` unchanged and `replay.consistent == true`. Also verify `agent.identity_binding`/`agent.workspace_binding` events replay correctly.
2. **Erasure → manifest → rebuild (ST-2):** remember secret → `erase_agent_memory(approved:true)` → read `projects.jsonl` and `projects.jsonl.prev` and assert secret absent → delete DB / `rebuild_database` → assert memory absent and secret absent from DB and manifest.
3. **Prune recovery (ST-3):** create session with `gui.action` seq 1 and other events; prune; assert `restore_session_log` succeeds and `rebuild_database` restores the session; separately chmod mirror unreadable and assert prune skips without deleting DB rows.
4. **Corrupt event payload (ST-4):** corrupt one `events.payload` string; assert `replay_session`/`repair_session` fail closed and do not rewrite projections.
5. **Concurrent replay/repair (ST-5):** append events on another task while `load_replay_data`/repair runs; assert no false drift and no status rollback; fault-inject failure after first repair transaction and assert full rollback.
6. **Artifact versions survival (ST-6):** publish 3 versions + artifact request; repair/rebuild; assert `list_artifact_versions` still has 3 rows and request id remains.
7. **Merge begin event/replay (ST-7):** `begin_merge_queue_entry` → assert a `merge_queue.updated`/event exists and replay consistent; repair/rebuild preserves `pre_merge_commit`; crash-recovery test resets clean worktree.
8. **Remove project guard (ST-8):** project with source/claim/skill/approval grant/program but no sessions; `remove_project` must refuse with counts and preserve rows.
9. **Manifest policy coverage (ST-9):** for each project-policy setter (`preemption_policy`, `context_checkpoint_policy`, etc.): set via RPC → verify `projects.jsonl` contains new value → `rebuild_database` → value preserved. Also assert failed RPC does not rewrite manifest.
10. **Rebuild malformed mirror (ST-10):** one malformed line in one session mirror; assert rebuild reports exact session/line, other sessions recover (or strict mode fails clearly), no draft ghost session for failed one, bounded memory behavior on large mirror fixture.
11. **Schema migration/downgrade (ST-11/ST-12):** newer `user_version` rejected; older DB with missing additive columns migrates in one transaction; concurrent `Store::open` on same data dir does not race/fail; verify 0600 permissions on db/mirror.
12. **Backup/restore integrity (ST-15/ST-16):** v1 ZIP with excessive entry count/size rejected before disk exhaustion; entry whose actual size exceeds manifest aborts early; v1 restore preserves repository anchor and rollback detection still works; corrupt-but-checksum-valid SQLite fails integrity check before swap.
13. **Import atomicity/bindings (ST-17):** failure during post-commit projection rebuild leaves no partial archive (or retry works); imported bundle preserves agent identity/workspace fields; failed import leaves no orphan blob; bundle with project root pointing at arbitrary non-repo directory rejected or requires confirmation.
14. **Legacy archive repair (ST-18):** imported/legacy bundle with approvals/mailbox rows and no events → replay/repair preserves rows with explicit warning instead of deleting.
15. **Backup anchor/verify flags (ST-14/ST-15):** unsigned repository reports `valid == false` (or separate fields tested); verify anchor behavior across v1/repository restores.

---

## Production-Readiness Verdict

**Not production-ready for long-term use as an Agentic Development Environment in this area.**

Strengths:
- Parameterized SQL throughout; dynamic identifiers are internal literals only (`store.rs:6388-6410`, `:6433-6444`).
- Many core mutations correctly pair event + projection in one SQLite transaction (e.g., `store/sessions.rs:152-255`, `store/agents.rs:72-126`, `store/runs.rs:60-145`, `store/merge.rs:269-350`).
- Bundle validation performs thorough cross-session/cross-project checks and payload-size caps (`store.rs:1822-2725`).
- Backup/repository restore validates checksums, rejects path traversal/symlinks, rejects live-daemon restores, uses private scratch and atomic rename, and has security-focused tests (`backup.rs:229-585`, `backup.rs:1326-1365`, `backup/repository/security_tests.rs`).
- Runtime leases use `BEGIN IMMEDIATE` and monotonic fencing tokens (`store/lease.rs:589-679`), and startup recovery emits events for session/agent/approval/question/merge transitions (`store/backup/recover.rs`).

Release-blocking issues:
1. Recovery paths (`repair_session`, `rebuild_session`, `vp db-rebuild`) are lossy and unsafe: they drop agent identity/workspace bindings (ST-1), destroy artifact version history (ST-6), ignore binding events (ST-1), reset `pre_merge_commit` (ST-7), and rely on a mirror that can be silently incomplete (ST-13), cannot restore pruned sessions (ST-3), and globally aborts on one corrupt line (ST-10).
2. The memory erasure guarantee is broken because manifest snapshots retain erased content and `db-rebuild` resurrects it (ST-2).
3. Replay/repair are not snapshot-isolated or atomic (ST-5), and malformed event JSON is silently treated as `null` rather than failing closed (ST-4).
4. Policy persistence depends on a fragile daemon RPC allowlist, already missing methods so settings revert after rebuild (ST-9).
5. Destructive `remove_project` silently cascades through project knowledge/evidence tables (ST-8).

Minimum bar before claiming production-grade persistence in this area: fix ST-1 through ST-10, add the regression tests above, replace the RPC-name manifest allowlist with persistence-layer writes, make schema evolution transactional and versioned, and run end-to-end recovery drills covering erase, repair, GUI prune, `db-rebuild`, and v1/repository backup-restore invariants on a multi-identity session with artifacts, merge history, and policies.
