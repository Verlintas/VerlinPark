# ADR-0302 — Merge queue sweeps, verify/remote orphan reclaim, delegate workspace scope, and write-scope policy

- **Status:** Accepted
- **Date:** 2026-12-17
- **Audit:** `docs/audits/2026-12-16-full-code-audit/04-merge-verifier-worktrees.md` remaining MG-1/MG-5/MG-11/MG-19/MG-25 items and `10-remote-acp-mcp-media-sources.md` RM-14.
- **Scope:** Background merge-queue reconciliation, verify-checkout and remote-orphan sweeps, single-delegate workspace lifecycle scope note, empty write-scope plan policy, bounded local Git helpers in remote integration, and remaining conflict/effect/cache gaps. No new provider, merge, Verifier, approval, or sandbox bypass is added.

## Decisions and implemented fixes

### Background merge-queue drainer (MG-5)

`AgentService::reconcile_stale_merge_queue(stale_after_secs, limit)` lists bounded
cross-session queue rows (`Store::list_all_merge_queue_entries`) and acts only on
`queued` or `interrupted` rows older than the configured threshold with no
unexpired runtime lease for the session, no active persisted session status,
and no in-memory operation. It attempts the normal `retry_merge` path, which
preserves CUSTOS checks, Verifier verification, durable `verifier_approved`
recording, and the Integrator fail-closed gates. If processing cannot start
(for example the provider is not configured or CUSTOS blocks the merge), the row
is settled as `failed` with bounded detail and an `integrator.finished` event
(`reason = drain_failed|custos_blocked`) so it remains explicitly retryable.
Rows owned by an active lease or concurrent operation are skipped without
events or mutations. The daemon runs this from `spawn_merge_queue_sweeper`
(`VERLINPARK_MERGE_QUEUE_SWEEP_SECS`, default 30; `0` disables;
`VERLINPARK_MERGE_QUEUE_STALE_SECS`, default 30, minimum 30).

### Verify-checkout sweeper (MG-11 cleanup)

`worktree::sweep_stale_verification_checkouts` scans only
`<data_dir>/verify/<session>/<checkout>` directories under the canonical verify
root. Symlinks and non-directories are skipped, `skip_sessions` excludes active
sessions and unexpired runtime leases, directories younger than the threshold
are kept, permissions that block removal are relaxed without following
symlinks, and scan/removal counts are bounded (2,000 scanned / 200 removed).
`VerificationCheckout::drop` uses the same removal helper. The daemon runs
`spawn_verify_checkout_sweeper` (`VERLINPARK_VERIFY_SWEEP_SECS`, default 3600;
`VERLINPARK_VERIFY_STALE_SECS`, default 3600, clamped 60..=30 days).

### Remote-integration orphan sweep (MG-10/MG-23)

`Engine::sweep_remote_integration_orphans(stale_after_secs)` protects
`imported_ref` values (and, when `keep_import_refs` is set, all refs) from rows
that are still non-merged, and protects branches for non-terminal rows. It then
sweeps, with bounded counts and age checks, only:

- temporary import refs under `refs/verlinpark/remote/` whose loose ref-file age
  is older than the threshold;
- `<data>/tmp/remote-bundles` regular files (symlinks/directories skipped);
- `<data>/worktrees/<project>/<session>/remote-*` worktrees and their
  `verlinpark/<session>--remote-*` branches, never touching branches still
  checked out elsewhere.

The daemon runs `spawn_remote_orphan_sweeper`
(`VERLINPARK_REMOTE_ORPHAN_SWEEP_SECS`, default 3600;
`VERLINPARK_REMOTE_ORPHAN_STALE_SECS`, default 3600).

### Bounded local Git helpers and cleanup failure reporting (RM-14)

`remote_integration::run_git` now runs the local Git command through a bounded
runner: own process group, timeout (`VERLINPARK_LOCAL_GIT_TIMEOUT_SECS`, default
60s, clamp 5..=600), stdout/stderr caps (4 MiB / 64 KiB), and process-group kill
on timeout or a descendant that keeps pipes open. Truncated stdout that must be
parsed (for example `bundle list-heads`) fails closed instead of being parsed
partially. `create_remote_worktree` validates `project_id`/`session_id`/
`import_id` as safe path/ref components. `remove_remote_worktree` validates the
private branch/path shape, tolerates already-absent artifacts, and returns a
typed failure when `git worktree remove` or `git branch -D` fails so callers
record `remote.integration.cleanup_failed` instead of swallowing errors.

### Empty write-scope policy (MG-6)

`validate_team_plan` now rejects an empty `write_scope` for coding and
implementation tasks (`coding/code/implement/implementation/edit/fix/refactor`
or a resolved `coding` profile), requiring concrete paths or an explicit `["*"]`.
Empty scope remains valid for `research`, `review`, `verification`/`verify`,
`read_only`/`readonly`, `analysis`, `audit`, `inspection`, and for
`generic`/`task` kinds outside a coding profile. Program coding milestones that
historically omitted a scope now serialize an explicit `["*"]` in
`milestone_plan_with_budget` so behavior is explicit rather than implicit.
Execution still serializes empty-scope tasks alone.

### Verifier isolation note (MG-11)

Tool-layer authorization already restricts Verifier `process` to inspection
actions, `local_http` to GET/HEAD, and denies `remote_exec`. `shell` and
`run_project_task` remain available because verification must run project
checks; they execute in a disposable detached clone of the exact verified
commit, and the post-run guard rejects any HEAD change, tracked edit, or
untracked artifact. The clone is discarded and the verify-checkout sweeper is
the bounded cleanup fallback. This remains process-level isolation, not a
read-only filesystem sandbox for test binaries.

### Remaining conflict/cache/effect gaps (MG-19/MG-25)

- A cached integration failure remains advisory: it emits
  `integration_cache.failure_invalidated`, reruns the command fresh, and replaces
  the cached row (tested).
- Merge conflict classification uses the structured `GitMergeConflict` type;
  prose containing the word “conflict” is classified as `failed` (tested).
- `record_worker_commit_effect` is now a wrapper around fallible
  `try_record_worker_commit_effect`, which propagates identity/receipt errors;
  the wrapper preserves legacy behavior by emitting `effect.persistence_failed`.
  Call sites in `agent/plan/worker.rs` (not owned by this change) should switch
  to `try_record_worker_commit_effect(...).await?` or record the returned
  failure explicitly.
- `record_integration_merge_effect` continues to verify the exact merge HEAD
  before persisting and fails closed on mismatch (tested).

### Single `delegate` workspace lifecycle (MG-1 remaining)

The single non-parallel `delegate` call site lives in
`agent/run_loop/tool_calls.rs` (outside this change's ownership). Its workspace
lock currently wraps only `run_loop`, releasing before `finish_worker` commits,
verifies, and enqueues. Required call-site change: acquire
`engine.workspace_run_lock(id).lock_owned().await` into a guard that lives until
after the `finish_worker`/final-status match completes (and refresh the base
under that guard); keep the existing isolated task-worktree fallback when
`attach_worker_workspace_for_run` returns `None` (including `WORKSPACE_BUSY`).
No new batching state is needed because one `delegate` call runs one Worker and
session runs are serialized; cross-session workspace contention already falls
back on `WORKSPACE_BUSY`.

## Explicitly not fixed

- MG-14 startup crash recovery in `engine/runs/diagnostics.rs` remains owned by
  another change.
- Verifier test binaries still run with the daemon user's read authority (no
  read-only mount/seccomp); only tool policy, detached clone, post-state guard,
  and cleanup sweeper apply.
- The single-delegate call-site edit in `agent/run_loop/tool_calls.rs` and
  propagating `try_record_worker_commit_effect` failures in
  `agent/plan/worker.rs` are reported, not applied, to respect file ownership.
- Integration-command context still omits session/process supervision and has a
  fixed 300s timeout (MG-25 remaining); leaked tool-output/verify processes are
  outside this ownership boundary.

## Tests

- `agent::service::merge::retry::tests`: stale queued/interrupted drain
  settlement, active-lease non-interference, CUSTOS-blocked settlement, full
  stale-row retry/verify/merge drain, cached integration failure invalidation,
  structured conflict classification, worker/integration effect failure tests.
- `worktree::tests`: safe stale verify-checkout sweep with chmod-000 nesting,
  symlink escape, active-session skip, and age threshold.
- `remote_integration::tests`: bounded process timeout/output cap, path
  validation, cleanup failure reporting, orphan ref/bundle/worktree sweep.
- `agent::plan::validate::tests`: coding/implementation scope requirement and
  research/generic/verification empty-scope acceptance.
