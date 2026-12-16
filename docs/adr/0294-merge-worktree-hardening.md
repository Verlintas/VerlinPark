# ADR-0294 — Merge queue, Verifier, and worktree hardening

- **Status:** Accepted
- **Date:** 2026-12-16
- **Audit:** `docs/audits/2026-12-16-full-code-audit/04-merge-verifier-worktrees.md`
- **Scope:** MG-1..MG-13, MG-15..MG-21, QC-1 in the merge/verifier/worktree/plan area.

## Context

The 2026-12-16 audit found Critical/High defects in parallel workspace-bound
Workers, conflict resolution/session status handling, local Git hook execution,
Integrator rollback ownership, stranded merge queue rows, write-scope
enforcement, integration-command post-state, operation/session races, remote
bundle cleanup, Verifier isolation, Verifier approval persistence, and CUSTOS
merge containment. This ADR records the hardening implemented in the owned
files. Cross-owner findings are listed explicitly below and are **not**
claimed solved here.

## Decisions and implemented fixes

### Centralized, hook-free local Git helper (MG-3, MG-24)

`worktree.rs` now owns `git_command` / `git_command_with_index` /
`git_output_raw`. Every local Git invocation used by commit, merge, rebase,
cherry-pick, land, workspace merges, verification checkout, and `session.commit`
is built with:

- `-c core.hooksPath=/dev/null -c core.fsmonitor=false -c core.pager=cat`
- a sanitized environment (`env_clear` plus `PATH`, `HOME`, `TMPDIR`, locale,
  fixed `GIT_AUTHOR_*`/`GIT_COMMITTER_*`, `GIT_TERMINAL_PROMPT=0`,
  `GIT_OPTIONAL_LOCKS=0`, `GIT_PAGER=cat`, stdin `/dev/null`)
- `--no-verify` on daemon commits
- `validate_git_ref` for branch/ref arguments in merge/rebase/delete helpers.

Regression tests install executable `pre-commit`, `commit-msg`, `post-merge`,
and `pre-rebase` hooks and assert they never execute during `commit_all`,
`merge_branch`, `session.commit`, or `session.land`.

### Parallel workspace-bound tasks (MG-1)

Within one plan or parallel-delegation batch, at most one task may use a
given Worker workspace worktree (`claim_batch_workspace` /
`claim_parallel_workspace`). Additional same-department/same-workspace tasks
fall back to an isolated task worktree and emit `agent.workspace.fallback`.
The workspace-bound task still refreshes its base after acquiring the
per-workspace lock. This prevents two concurrent tasks from sharing one
worktree before `finish_worker` commits/verifies/integrates.
**Remaining:** the single-delegation path in `agent/run_loop/tool_calls.rs`
and `finish_worker` in `agent/plan/worker.rs` are outside this ownership set
and were not changed.

### Integrator fencing, rollback, and integration command (MG-4, MG-7, MG-16, MG-25)

- `rollback_session_branch` acquires the Git mutex, verifies the runtime lease
  in SQLite, and verifies HEAD equals the exact merge commit created by this
  attempt (or the pre-merge base for the pre-commit panic case) before
  `reset --hard`. HEAD mismatch/lease loss skips reset and emits
  `merge_queue.recovery_required`; reset failure emits the same event and is
  reported as a typed failure detail.
- Integration command post-state: after the command the worktree must remain at
  the merge commit with a clean tracked tree; newly created untracked files are
  removed (never pre-existing untracked files), both on success and rollback.
- Integration merge effect receipts now verify the exact merge commit and
  propagate persistence failures instead of logging and marking `merged`.
- Structured `GitMergeConflict` (unmerged index paths) replaces substring
  “conflict” classification for `merge_commit`/`merge_branch`.

### Merge queue settlement and stale-queued recovery (MG-5, MG-12)

- Lease acquisition, CUSTOS block, session load, Verifier-approval failure,
  remote verification/event/effect failures now move rows to `failed` instead
  of leaving them `queued`.
- `retry_merge` can recover a provably stale `queued` row (age ≥ 30s and no
  active integration/operation runtime lease) via the store’s guarded retry
  update. Status writes are still checked/logged rather than silently ignored.
- The Integrator fails closed unless the durable row has
  `verifier_approved == Some(true)`. Local `integrate_worker`, retry, and
  resolve persist `Some(true)` with the Verifier summary. Remote rows with
  `require_verifier=false` are accepted only when the current remote policy
  still opts out and the row carries the verification-skipped caveat.
- Store retry transitions clear `verifier_approved`/`verifier_summary` when
  the commit changes.
- **Remaining:** no background merge-queue drainer/orphan sweeper was added
  (daemon sweeper wiring is outside ownership); stale rows are recovered by
  explicit `merge_queue.retry` after the guard.

### Write-scope enforcement (MG-6, MG-22)

- `changed_paths` returns the full NUL-delimited change set including cache
  artifacts (no cache filtering for enforcement); `commit_worker` validates the
  actual committed diff `base..HEAD` on every path, including the clean-HEAD
  fallback.
- Newly introduced symlink (120000) or submodule/gitlink (160000) entries in a
  commit are rejected. Path parsing uses `-z` to avoid trim/quoting bugs.
- Scope matching is case-insensitive in `commit_worker`, `merge_labour_commit`,
  `select_plan_batch`, and `parse_parallel_tasks` overlap checks.
- Unsupported glob scopes (`src/*`, `src/**/*.rs`, etc.) are rejected at
  plan/delegation setup; exact `*`/`**` remains the explicit unrestricted form.
  Empty scope remains a documented legacy unrestricted form (serialized alone
  in batches; covered by tests).
- `create_task` reattachment verifies the checked-out branch matches the
  deterministic task branch.

### Session operation races and conflict resolver (MG-2, MG-8, MG-9, MG-13, MG-15)

- `resolve_merge_with_limit` rejects `imported`, `landed`, active, or
  CUSTOS-blocked sessions before any status write, persists `running` during
  resolution, checks CUSTOS containment before rebase/provider work, and
  restores the prior status on every exit.
- `retry_merge` and `integrate_remote*` persist `running` for the full
  operation and restore the exact prior status on every exit; draft sessions
  restore to `idle` to preserve historical behavior.
- `Engine::discard_session`/`commit_session`/`land_session` reject sessions
  with a live integration/session runtime lease or active merge queue row.
- Clean rebases no longer spawn the conflict resolver or spend tokens.
  Conflict resolution stages only the conflicted paths, rejects resolver
  edits/untracked files outside the conflict set, removes resolver-created
  untracked files on failure, detects markers in large/non-UTF-8 files by
  streaming scan, and makes `abort_rebase` return a verified `Result`.
- Retry/resolve restore the worker branch when verification fails, move remote
  imported refs only after approval, and clear stale verifier fields.

### Remote bundle cleanup and status (MG-10)

- Downloaded temp bundles are owned by an RAII guard and removed on all return
  paths; caller-provided bundle files are never deleted.
- Verification failure/cancellation/budget/error paths update the remote agent
  status and record cleanup failures as `remote.integration.cleanup_failed`.
- Post-enqueue failures settle the queue row as `failed` and emit bounded
  evidence; the worktree/ref stay for explicit retry where needed.

### CUSTOS containment (MG-13)

`ensure_custos_merge_allowed` now runs before `session.land`,
workspace/component land, session commit/discard, remote download/import, and
resolve rebase/provider work. Tests cover project safe mode blocking
`session.land` and resolve before mutation.

### Verifier isolation hardening (partial MG-11)

- Verifier checkout cleanup retries after relaxing owner permissions on
  nested directories.
- Verifier post-run guard checks the full status snapshot (tracked **and**
  untracked files) and rejects either; the Verifier prompt/focus uses the
  Verification profile and verified commit as base.
- **Remaining (cross-owner):** removing `remote_exec`/mutating `process`/
  non-GET `local_http` from Verifier tools requires editing
  `agent.rs`/tool dispatch, which is outside this ownership set. The Verifier
  sandbox remains Seatbelt + detached clone, and synchronous cleanup remains
  bounded best-effort (no verify-directory sweeper was added).

### Planning/setup, retention, cache, intake (MG-17..MG-21, QC-1)

- Plan setup snapshot failures emit `plan_task.finished` with matching
  payload; rollback settles only workspace bindings created by the failed
  batch (snapshot comparison by identity) and emits `plan_task.finished` for
  rolled-back claims.
- Worktree retention uses last activity (latest event timestamp and worktree
  mtime, not only creation time), verifies branch HEAD equals a recorded merged
  commit or is an ancestor of the session head before deleting a branch, and
  takes the Git mutex for removal/deletion.
- `compute_input_fingerprint` adds all tracked files (even under `vendor/`,
  `build/`, `dist/`, `node_modules/`, etc. and even if gitignored) via
  `git ls-files -z`. Integration cache keys include effective shell policy;
  cached failures are advisory and trigger a fresh run.
- `execute_team_plan` does not call `finish_worker` for later Final results
  after a session-scope abort; they are settled explicitly.
- `run_parallel_workers` processes every child to a terminal status and
  retains completed siblings (commit/verify/integrate) instead of discarding
  their work on a sibling cancel/budget stop.
- Intake dispatch status/event write failures are logged and emit
  `intake.status_write_failed` instead of being silently ignored.

## Explicitly not fixed in this change (cross-owner / out of scope)

- **MG-14:** startup crash recovery in `engine/runs/diagnostics.rs` still
  resets clean worktrees without comparing HEAD; owned by the store agent.
- **MG-11 tool allowlist:** Verifier tool restrictions need `agent.rs` edits.
- **MG-1 single `delegate`:** the non-parallel `delegate` workspace path in
  `agent/run_loop/tool_calls.rs` is outside ownership.
- No background merge-queue drainer, verify-checkout sweeper, or remote orphan
  sweep was added.
- Empty write scope remains legacy unrestricted (documented and tested);
  coding plan validation in `agent/plan/validate.rs` was not changed (not
  owned), but execution rejects glob scopes and enforcement audits committed
  diffs.

## Tests

Added/updated:
- `worktree::tests` (14 tests): cache path enforcement vs auto-staging,
  hooks disabled, case-insensitive scopes/glob rejection, symlink/gitlink
  rejection, large-file conflict markers, task branch reattach validation.
- `agent::merge::tests` (7 tests): Verifier approval fail-closed, cache-path
  scope bypass rejection, integration command tracked/untracked post-state and
  rollback.
- `agent::service::merge::resolve::tests` (3 tests): imported/landed/CUSTOS
  rejection without status/queue mutation.
- `agent::plan::support::tests`: case-colliding batch serialization, empty
  scope behavior, shared-workspace claim exclusivity.
- `test_cache::tests`: tracked `vendor/` change invalidates fingerprint.
- `tests/merge_worktree_audit_regressions.rs`: hooks never execute during
  `session.commit`/`session.land`; project CUSTOS safe mode blocks land;
  active integration lease blocks manual commit/discard.

Targeted existing tests run: conflict/retry/resolve tests, remote integration
tests, workspace Labour merge/land tests, worktree retention tests, intake
tests, and merge/auth cancellation tests.
