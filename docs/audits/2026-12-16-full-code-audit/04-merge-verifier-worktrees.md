# VerlinPark Full Code Audit — 04: Merge Queue, Deterministic Integrator, Verifier Isolation, Agent Worktrees, and Task Plan Execution

**Date:** 2026-12-16  
**Repository:** `/Users/apple/orca/projects/VerlinPark`  
**Audit type:** Read-only production-code audit. No source code, tests, configs, or other files were modified; only this report was created.  
**Stable finding IDs:** `MG-1` … `MG-25` (`MG-1`–`MG-14` CRITICAL/HIGH; `MG-15`–`MG-25` MEDIUM/LOW)

---

## 1. Scope

Reviewed line-by-line the merge queue, deterministic Integrator, Verifier isolation, worker/worktree lifecycle, project/component workspaces, and plan execution paths:

- `crates/vp-core/src/agent/merge.rs`
- `crates/vp-core/src/agent/service/merge.rs`
- `crates/vp-core/src/agent/service/merge/retry.rs`
- `crates/vp-core/src/agent/service/merge/resolve.rs`
- `crates/vp-core/src/agent/service/merge/remote.rs`
- `crates/vp-core/src/agent/service/auto_resolve.rs`
- `crates/vp-core/src/engine/merge.rs`
- `crates/vp-core/src/agent/plan.rs` and `crates/vp-core/src/agent/plan/{execute,support,validate,worker,roundtable,memory}.rs`
- `crates/vp-core/src/agent/delegation.rs`
- `crates/vp-core/src/agent_workspace.rs`
- `crates/vp-core/src/workspace_engine.rs`
- `crates/vp-core/src/worktree.rs`
- `crates/vp-core/src/engine/worktrees.rs`

Adjacent code required to verify actual enforcement boundaries, state transitions, sandbox behavior, and crash recovery:

- `crates/vp-core/src/engine/runs/diagnostics.rs` (startup recovery)
- `crates/vp-core/src/engine/agents.rs` (identity selection)
- `crates/vp-core/src/agent/service_run/operations.rs` (in-memory operation lock)
- `crates/vp-core/src/agent/dispatch.rs` and `crates/vp-core/src/agent/run_loop/tool_calls.rs`
- `crates/vp-core/src/agent.rs` (role tool policy, write-scope helpers)
- `crates/vp-core/src/permissions.rs`
- `crates/vp-core/src/tools.rs` (Seatbelt shell profile and environment)
- `crates/vp-core/src/remote_integration.rs`
- `crates/vp-core/src/test_cache.rs`
- `crates/vp-store/src/store/merge.rs`
- `crates/vp-daemon/src/dispatch.rs`

Primary audit questions: real correctness bugs; races between parallel Workers, merge queue, and Integrator; rollback correctness (`reset --hard`, partial merges, leftovers); conflict handling/retry/resolve; write-scope enforcement (symlinks, submodules, generated files, case sensitivity); Verifier isolation (detached clone, shell writes, untracked files); diff-check and integration-command sandbox/environment; effect-receipt gating; Git argument handling/injection; data-loss risks; unbounded operations; error swallowing; and missing tests/shortcuts that would break long-term production use as an Agentic Development Environment.

---

## 2. Method

1. Read the complete implementation of every in-scope file and the adjacent enforcement paths listed above.
2. Traced each merge-queue transition (`queued → merging → checking → merged` and `conflict/failed/interrupted` retry) across `agent/merge.rs`, `agent/service/merge/*`, `engine/merge.rs`, and `crates/vp-store/src/store/merge.rs`.
3. Traced session/operation locking across `AgentService::runs`, persisted `Session.status`, Engine methods, and daemon RPC dispatch.
4. Verified sandbox claims against the actual Seatbelt profile (`tools.rs`) and against role tool allowlists (`agent.rs:1322-1359`).
5. Compared the remote-import Git runner (`remote_integration.rs`) with local Git helpers (`worktree.rs`, `engine/merge.rs`, `agent_workspace.rs`) to identify inconsistent hardening.
6. Verified claims against tests in `agent/merge.rs`, `agent/tests.rs`, `agent_workspace.rs`, and `worktree.rs`, and identified untested high-risk paths.

No tests were executed and no files other than this report were written.

---

## 3. Strengths Acknowledged

- Exact-commit integration: `worktree::merge_commit` validates the commit as 7–64 hex characters and re-reads `HEAD` per critical section (`crates/vp-core/src/worktree.rs:477-492`); the Integrator merges `entry.commit`, not a mutable branch name (`crates/vp-core/src/agent/merge.rs:972-997`).
- Integration serialization and fencing: `process_merge_entry` acquires a runtime lease (`merge.rs:650-675`), and `process_merge_entry_fenced` performs lease checks before `begin_merge_queue_entry`, inside the Git critical section immediately before `git merge`, and again before finalization (`merge.rs:902-916`, `:976-997`, `:1211-1278`).
- Remote bundle integrity: chunk sizes, per-chunk SHA-256, total byte count, and total SHA-256 are verified before local import (`crates/vp-core/src/agent/merge.rs:149-250`), and temporary refs are used rather than the session branch (`crates/vp-core/src/remote_integration.rs`).
- Component workspace landing verifies rollback by re-reading `HEAD` after `reset --hard` (`crates/vp-core/src/agent_workspace.rs:682-698`).
- Git commands are invoked as argv arrays, not through a shell, so classic shell interpolation/argument injection was not found.
- Verifier runs in a detached clone (`crates/vp-core/src/worktree.rs:772-808`) and is discarded after the run (`crates/vp-core/src/agent/merge.rs:1445-1455`), so ordinary verifier writes cannot directly mutate the Worker branch.
- Existing tests cover basic conflict/retry/auto-resolution (`crates/vp-core/src/agent/tests.rs:2500-2729`), cancel before/during integration (`agent/merge.rs:1967-2104`), remote bundle import/reject/retry (`agent/tests.rs:22580-23016`), and workspace Labour merge/land (`agent_workspace.rs:1106-1532`).

---

## 4. Findings — CRITICAL / HIGH

### MG-1 (CRITICAL) — Parallel plan/delegated Workers share one workspace worktree and race before commit/finish

**Files/lines**
- `crates/vp-core/src/agent/plan/execute.rs:485-544` (every task attaches the same workspace binding/worktree)
- `crates/vp-core/src/agent/plan/execute.rs:666-696` (workspace lock covers only `run_loop`)
- `crates/vp-core/src/agent/plan/execute.rs:699-768` (`finish_worker`/commit/verify/integrate after `join_all`)
- `crates/vp-core/src/agent/delegation.rs:1415-1417`, `:1541-1571`, `:1671-1684`, `:1760-1801`
- `crates/vp-core/src/workspace_engine.rs:340-370` (reuses the same session binding/worktree)

**What breaks / impact**
For a session with an attached Worker identity, `attach_worker_workspace_for_run` returns the same per-session/per-identity worktree for every task in the same department/identity (`workspace_engine.rs:340-370`, `execute.rs:515-544`). The per-workspace `tokio::sync::Mutex` (`engine.workspace_run_lock(workspace_id)`) is held only inside the async future that runs `run_loop` (`execute.rs:666-696`). The futures finish together; the per-workspace guard is dropped as each future ends. The loop then runs `finish_worker` (which calls `commit_worker`, verification, and integration) **after** `join_all` (`execute.rs:699-768`).

Consequences:
1. Worker B starts its `run_loop` in the shared worktree after Worker A's run loop ends but before A commits. B sees A's uncommitted files and edits on top. `refresh_workspace_base` happens only before `run_loop` (`execute.rs:678`) and cannot see a commit that has not happened yet.
2. When A's `finish_worker` runs, `commit_all` commits **both** A's and B's changes into A's branch (`worktree.rs:438-457`). If scopes are disjoint, `commit_worker` rejects A with `write scope violation` because `changed_paths` contains B's files (`merge.rs:314-325`). If scopes overlap (or empty), A silently absorbs B's work.
3. B then finds a clean worktree at A's commit; `commit_worker`'s fallback returns A's HEAD as B's commit (`merge.rs:326-338`). B then verifies/enqueues A's commit again (or fails a scope check depending on its stale base).
4. The same pattern exists in `delegate` (`delegation.rs:1532-1538`; lock at `1760-1801`; `finish_worker` after guard drop at `1812-1826`) and in `run_parallel_workers` (`delegation.rs:1415-1417`, `1541-1571`; `finish_worker` at `1680-1684`).

`select_plan_batch`/`parse_parallel_tasks` only reject lexical scope overlap (`plan/support.rs:214-235`, `delegation.rs:1122-1132`); disjoint-scope tasks sharing a worktree still race.

**Evidence**
- `execute.rs:515-529` constructs every workspace-bound task's `WorktreeInfo` from `binding.session.worktree_path` and `binding.session.branch`.
- `execute.rs:672-678` acquires `workspace_lock` and immediately calls `refresh_workspace_base`, then `run_loop`; `finish_worker` is not inside that future.
- `execute.rs:696` waits for all futures; `:699-768` then calls `finish_worker` sequentially for results.
- `merge.rs:315-325` checks `changed_paths(&task_worktree, &base_commit)` only against this task's write scope; `:330-338` returns `head` on a clean worktree when `head != base`.

**Concrete fix**
- Do not attach the same workspace binding/worktree to more than one concurrent task in a batch. Either serialize the entire lifecycle (run, commit, verification, integration) under the workspace lock, or give additional concurrent tasks isolated task worktrees and merge them into the workspace explicitly.
- If serializing, acquire the workspace lock before `refresh_workspace_base` and hold it through `commit_worker`/`finish_worker`, re-reading/rebasing the base after acquisition.
- Add a regression test: workspace-bound session, two same-department tasks in one batch with disjoint scopes, fake provider; assert no cross-task files in either commit, each task gets its own commit, and both merge.

---

### MG-2 (CRITICAL) — `resolve_merge` can convert an `imported` or `landed` session to `idle`, bypassing archive/quiescence protections

**Files/lines**
- `crates/vp-core/src/agent/service/merge/resolve.rs:9-28` (only checks entry status `conflict`)
- `crates/vp-core/src/agent/service/merge/resolve.rs:35-55` (only `"imported"` check is later in inner; sets status `queued`)
- `crates/vp-core/src/agent/service/merge/resolve.rs:37-39` (`imported` check inside `resolve_merge_inner`)
- `crates/vp-core/src/agent/service/merge/resolve.rs:78-95` (sets `running`, then unconditionally `idle`)
- `crates/vp-core/src/engine/merge.rs:83-94` (`reject_imported_session` relies only on `status == "imported"`)
- `crates/vp-core/src/lib.rs:542-555` (`ensure_session_quiescent` allows `idle`/`landed`/`failed`/`cancelled`)

**What breaks / impact**
`resolve_merge_with_limit` loads the session and verifies only that the queue entry is `conflict` (`resolve.rs:18-28`). It does not call `ensure_session_quiescent`, does not reject `imported` (that check happens only inside `resolve_merge_inner` at `resolve.rs:37-39`), and does not reject `landed`. It then unconditionally:
1. inserts into `self.runs` manually,
2. persists `session.status = "queued"` (`resolve.rs:53-55`),
3. acquires a global slot and sets `session.status = "running"` (`resolve.rs:78-80`),
4. sets `session.status = "idle"` on every exit (`resolve.rs:94`).

Impact:
- On an `imported` session, `resolve_merge_inner` returns `"imported sessions are read-only archives"` at `resolve.rs:37-39`, but the outer function has already changed status to `queued`/`running` and then writes `idle` at `:94`. Since `Engine::reject_imported_session` checks only `session.status == "imported"` (`engine/merge.rs:83-94`), the archive is no longer recognized as imported and can subsequently be resumed, committed, or otherwise mutated.
- On a `landed` session, status is clobbered to `idle`, allowing re-landing/re-running.
- On `failed`/`cancelled` sessions, status is silently reset to `idle`.
- `resolve_merge_with_limit` also does not check `ensure_custos_merge_allowed` before rebasing the worker branch, creating a resolver agent, and running an LLM; the CUSTOS merge check occurs only later inside `process_merge_entry_fenced` (`agent/merge.rs:812-814`), after the resolver and Verifier have already mutated the worker branch and spent tokens.

**Evidence**
- `resolve.rs:53-55` writes `"queued"` before `resolve_merge_inner` runs.
- `resolve.rs:37-39` bails on `"imported"` only after the status transitions at `resolve.rs:54`/`:79`.
- `resolve.rs:94` writes `"idle"` unconditionally after the inner call returns (success or error).
- `engine/merge.rs:89-92` gates archive protection solely on `session.status == "imported"`.
- `resolve.rs` has no `ensure_custos_merge_allowed` call before `:147-184`/`:300`.

**Concrete fix**
- Call `ensure_session_quiescent(&session, "resolve a merge")`, reject `landed` and `imported` before touching status, and check CUSTOS containment before the rebase/resolver.
- Acquire the operation lock via the same path as `begin_operation` and restore the exact prior status (or only transition idle→running) on every exit path.
- Add tests: `resolve_merge` on `imported` returns error and status remains `"imported"`, no status/event write; on `landed` returns error and remains `"landed"`; CUSTOS merge containment blocks before any resolver provider call.

---

### MG-3 (CRITICAL) — Local Git operations execute repository hooks unsandboxed with the daemon environment; only remote integration disables hooks

**Files/lines**
- `crates/vp-core/src/worktree.rs:429-457` (`git commit` in `commit_all`)
- `crates/vp-core/src/worktree.rs:477-492` (`git merge --no-ff`)
- `crates/vp-core/src/worktree.rs:596-609`, `:671-677` (`git rebase`, `rebase --continue`)
- `crates/vp-core/src/worktree.rs:838-854` (`git_output`: no `core.hooksPath`, no env sanitization beyond two vars)
- `crates/vp-core/src/engine/merge.rs:139-158` (`commit_session` runs `git commit` directly)
- `crates/vp-core/src/engine/merge.rs:317-353` (`land_session` runs `git merge` in the project root)
- `crates/vp-core/src/agent_workspace.rs:447-453`, `:578-584`, `:628-635` (Labour/component merge and `cherry-pick`)
- Contrast: `crates/vp-core/src/remote_integration.rs:256-267` explicitly passes `-c core.hooksPath=/dev/null -c core.fsmonitor=false`

**What breaks / impact**
The local Git helpers run `git` directly in the daemon process, with the daemon's inherited environment, with no Seatbelt wrapper and no hook disabling. A project's existing `pre-commit`, `commit-msg`, `pre-rebase`, `post-checkout`, `post-merge`, or configured filter/merge drivers can execute arbitrary project code:
- outside the Worker's Seatbelt sandbox;
- with daemon environment variables and network/filesystem access;
- during Worker commits, rebases, Integrator merges, `session.commit`, `session.land`, Labour-to-Worker merges, and workspace cherry-picks.

`remote_integration::run_git` already applies `core.hooksPath=/dev/null` and `core.fsmonitor=false` (`remote_integration.rs:256-267`), demonstrating the hazard was recognized on the remote import path but not applied to local integration.

**Evidence**
- `worktree.rs:286-298` (`git_output_with_index`) sets author/committer env and `GIT_TERMINAL_PROMPT`/`GIT_OPTIONAL_LOCKS` only; no `core.hooksPath`, no env_clear.
- `worktree.rs:838-846` (`git_output`) sets only `GIT_TERMINAL_PROMPT` and `GIT_OPTIONAL_LOCKS`, inheriting full `std::env` (including any provider/daemon secrets present in daemon env/Keychain-unlocked context).
- `worktree.rs:456` executes `git commit`; `:482-485` executes `git merge --no-ff`; `:597` and `:674` execute rebase commands.
- `engine/merge.rs:144-150` executes `Command::new("git") ... ["commit", "-m", ...]` with only `GIT_TERMINAL_PROMPT=0`, inheriting everything else; `:331-342` executes `git merge --no-ff` in the project root with only `GIT_TERMINAL_PROMPT=0`.
- `agent_workspace.rs` merges at `:447-453`/`:578-584` and cherry-picks at `:629-633` without hooks disabled.
- `remote_integration.rs:258-262` sets `core.hooksPath=/dev/null` and `core.fsmonitor=false`.

**Impact scenarios**
- A project with a `pre-commit`/`post-merge` hook (common: husky, lint-staged, project scripts) runs that hook as the daemon during integration; a malicious or compromised hook gets daemon authority outside Seatbelt and can read daemon data/credentials if present in env or host files.
- A repository `.git` configuration / tracked `.gitattributes` can trigger configured filters/merge drivers during `git merge`/`commit`, similarly unsandboxed.

**Concrete fix**
- Centralize all repository Git invocations in one helper using:
  - `-c core.hooksPath=/dev/null -c core.fsmonitor=false -c core.pager=cat` (and consider `--no-verify` where applicable),
  - `env_clear()` plus a minimal allowlist (`PATH`, `HOME` if needed, `TMPDIR`, locale, `GIT_TERMINAL_PROMPT=0`, `GIT_OPTIONAL_LOCKS=0`, explicit `GIT_AUTHOR_NAME/EMAIL`, `GIT_COMMITTER_NAME/EMAIL`).
- Or run mutating Git operations through the same Seatbelt profile/allowlist used for shell commands, with only the worktree/Git metadata/scratch writable.
- Add tests with a `pre-commit` and `post-merge` hook writing a sentinel file outside allowed paths; assert the hook never fires during `commit_worker`, `merge_commit`, `session.commit`, and `session.land`.
- Ensure `remote_integration::run_git` remains the model and add env sanitization there too if not already covered.

---

### MG-4 (HIGH) — Stale Integrator unconditionally rolls back the session worktree after lease loss or merge-task panic, potentially discarding a new owner's merge

**Files/lines**
- `crates/vp-core/src/agent/merge.rs:1027-1052` (merge worker `Err`/panic/cancel path resets unconditionally)
- `crates/vp-core/src/agent/merge.rs:1055-1079` (lease lost after merge still resets unconditionally)
- `crates/vp-core/src/agent/merge.rs:1211-1226` (later code explicitly skips rollback when lease lost)
- `crates/vp-core/src/agent/merge.rs:1255-1278` (finalize lease-loss rollback)
- `crates/vp-core/src/agent/merge.rs:794-796` (`rollback_session_branch` calls `reset_hard` without `git_mutex`)

**What breaks / impact**
Later in `process_merge_entry_fenced` the code correctly states that only the lease owner may reset its own merge and skips rollback when the lease was lost (`merge.rs:1215-1226`). Earlier paths contradict this:
- If the blocking `spawn_blocking` merge task returns `Err(error)` (panic, cancellation, JoinError), `merge.rs:1027-1052` calls `rollback_session_branch(... preflight)` before checking lease ownership. A newer integration owner may already have acquired the lease and merged another entry; this stale owner resets the branch to its old `preflight`, discarding the new commit/merge.
- If `lease.assert_held()` fails immediately after `git merge` (`merge.rs:1058-1079`), the code still resets to `actual_base` despite lease loss, overwriting any newer owner's work.
- `rollback_session_branch` (`merge.rs:794-796`) calls `worktree::reset_hard` without acquiring `engine.git_mutex`, so the reset can race with concurrent Git operations in the same worktree.

**Evidence**
- `merge.rs:1058-1060`: on `Err(error)` from `lease.assert_held()`, immediately `rollback_session_branch(spec.session_worktree.clone(), actual_base.clone()).await`.
- `merge.rs:1218-1226`: in the integration-check error branch, `owned` is derived from `lease.assert_held()` and rollback is skipped if not owned — showing the intended rule.
- `merge.rs:1027-1040`: `Err(error)` from `spawn_blocking` -> `rollback_session_branch(... preflight)` with no lease check.
- `merge.rs:794-796`: `spawn_blocking(move || worktree::reset_hard(&worktree, &base))`; no `git_lock`.

**Concrete fix**
- Make `rollback_session_branch` take the Git mutex and, under it, verify current `HEAD` equals the merge commit created by this attempt (or an exact recorded post-merge head) and that the lease is still held (reuse the in-store fence check) before `reset --hard`.
- On any lease-loss/panic state where ownership cannot be proven, do not touch the worktree; record a typed operator-reconciliation event (`merge_queue.recovery_required`) with expected/actual HEAD.
- Hold the Git lock through rollback and verify `head_commit == pre_merge/expected`; treat failure as explicit `rollback_failed` evidence, not just a string.
- Add a concurrency test that expires/invalidates the lease while a merge is in progress and simulates a second owner's merge, then asserts the stale owner never resets the new owner's commit.

---

### MG-5 (HIGH) — Merge queue rows can be permanently stranded in `queued` with no drainer and no retry path

**Files/lines**
- `crates/vp-core/src/agent/merge.rs:650-675` (lease acquired before any status transition)
- `crates/vp-core/src/agent/merge.rs:804-814` (`ensure_custos_merge_allowed` early return without status update)
- `crates/vp-core/src/agent/merge.rs:917-950` (`begin_merge_queue_entry`)
- `crates/vp-core/src/agent/service/merge/retry.rs:4-26`
- `crates/vp-core/src/agent/service/merge/resolve.rs:598-612`, `:635-642`
- `crates/vp-core/src/agent/service/merge/remote.rs:677-760`
- `crates/vp-store/src/store/merge.rs:215-238`, `:367-408`, `:476-493`, `:495-525`

**What breaks / impact**
The queue row is inserted with status `queued` (`store/merge.rs:285-306`). `process_merge_entry` then acquires the integration lease *before* any queue status transition (`merge.rs:650-675`). A number of errors return with the row still `queued`:

1. `acquire_runtime_lease` failure (`merge.rs:657-663`).
2. `process_merge_entry_fenced` fails `ensure_custos_merge_allowed` at the top (`merge.rs:812-814`) before any `fail_merge_entry`; `load_session_project` failure at `:815` likewise.
3. Remote integration: entry is enqueued at `remote.rs:677-690`; subsequent `set_merge_queue_verification` (`:691-700`), `emit` (`:701-716`), or `record_settled_effect` (`:746`) errors leave the row `queued`. If `process_merge_entry` returns an early error (CUSTOS, lease) at `remote.rs:751`, the row remains `queued`.
4. Resolve/retry: `retry_merge_queue_entry` sets status `queued` (`store/merge.rs:376-381`) and then calls `process_merge_entry` (`resolve.rs:635-642`, `retry.rs:280-287`); an early error leaves it `queued`.

There is **no background merge-queue drainer/worker** in the repo: `process_merge_entry` is called only from `integrate_worker`, retry, resolve, and remote integration. `retry_merge` accepts only `conflict`, `failed`, or `interrupted` (`retry.rs:31-35`), and the store update has `WHERE status IN ('conflict','failed','interrupted')` (`store/merge.rs:380`). Startup crash recovery converts `queued` to `interrupted` (`store/merge.rs:495-525`), but a live error path does not. Operators cannot retry a `queued` entry.

**Evidence**
- `merge.rs:657-663`: lease acquisition happens before `process_merge_entry_fenced`; if `acquire_runtime_lease(...).await?` fails, no queue update occurs.
- `merge.rs:812-814`: `ensure_custos_merge_allowed(...).await?` at top of fenced function; no `fail_merge_entry`.
- `store/merge.rs:376-381`: retry SQL `status = 'queued' ... WHERE status IN ('conflict','failed','interrupted')`.
- `retry.rs:31-35`: explicit error for `queued`.
- `remote.rs:677-760`: enqueue -> set verification -> emit -> record effect -> process, each with `?`.

**Concrete fix**
- Perform all pre-enqueue feasibility checks (CUSTOS/effects/quiescence/preflight) before inserting the-once row, and wrap every failure after enqueue in a durable terminal/retryable transition (`failed` or `interrupted`) with a bounded detail and event.
- Add a queue state machine/drainer: a bounded background sweep (or startup + periodic reconciler) that processes `queued`/`interrupted` rows under the integration lease, with attempt limits and exponential backoff.
- Allow `merge_queue.retry` from `queued` only when the row is stranded (no live integration lease/operation) or after timeout, or provide a `requeue` transition.
- Add tests simulating CUSTOS block/lease failure/emit failure after enqueue; assert the row becomes `failed`/`interrupted` and is retryable, not stuck.

---

### MG-6 (HIGH) — Write-scope enforcement has concrete bypasses: cache-path filtering, clean-HEAD fallback, case-insensitive overlaps, glob/symlink/submodule gaps

**Files/lines**
- `crates/vp-core/src/worktree.rs:413-427` (`changed_paths` filters cache artifacts)
- `crates/vp-core/src/worktree.rs:460-468` (`is_generated_cache_artifact`)
- `crates/vp-core/src/worktree.rs:429-457` (`commit_all` excludes cache paths, stages `.`)
- `crates/vp-core/src/agent/merge.rs:309-341` (`commit_worker` scope check and clean fallback)
- `crates/vp-core/src/agent.rs:3876-3893` (`normalize_scope`, `path_in_scope`)
- `crates/vp-core/src/agent.rs:3895-3912` (`scopes_overlap`)
- `crates/vp-core/src/agent/plan/validate.rs:173-184`
- `crates/vp-core/src/agent/delegation.rs:1008-1034`, `:1122-1132`

**What breaks / impact**
1. **Cache-path filter bypass (write-scope security boundary).**
   `changed_paths` removes any path whose component is `__pycache__`, `.pytest_cache`, `.mypy_cache`, `.ruff_cache` or whose name ends with `.pyc` (`worktree.rs:413-427`, `:460-468`) before the scope check. `commit_worker` calls `changed_paths` and only checks remaining paths against `write_scope` (`merge.rs:315-325`). `commit_all` excludes those paths from its automatic `git add -A -- . :(exclude)...` (`worktree.rs:438-451`).
   If a Worker (which has `shell`) stages/commits those paths directly with `git add -A && git commit`, the worktree becomes clean at a new HEAD. `commit_all` then returns `None` because its filtered staged set is empty; `commit_worker` falls back to `head != base` and returns `Some(head)` (`merge.rs:330-338`) **without re-running the scope check on the actual commit diff**. A task scoped to `app/calc.py` can commit `app/__pycache__/payload`, `docs/evil.pyc`, or files under `.pytest_cache/` outside scope, and they enter verification and integration. Even without manual `git commit`, edits to such paths are never scope-checked or committed, creating silent divergence between worktree and commit.
2. **Case-insensitive overlap on macOS.**
   `path_in_scope` and `scopes_overlap` are byte/case-sensitive prefix comparisons (`agent.rs:3885-3912`). On macOS's default case-insensitive filesystem, parallel tasks with scopes `src/App.tsx` and `src/app.tsx` are judged non-overlapping and mutate the same file concurrently (`plan/support.rs:214-235`; `delegation.rs:1122-1132`). `validate_team_plan` accepts these scopes (`validate.rs:173-184`); it only rejects `..`, absolute, `~`, empty.
3. **Glob semantics are misleading/unsupported.**
   `normalize_scope` only strips trailing `/**` and `/` (`agent.rs:3876-3883`). `validate_team_plan` accepts `src/*` or `src/**/*.rs` (`validate.rs:173-184`), but `path_in_scope` only recognizes the literal normalized prefix plus `/` (`agent.rs:3885-3893`); `src/*` matches essentially nothing. Users may assume glob scope works and over-broaden to `src`, or tasks silently fail scope checks.
4. **Symlink/submodule/quoting gaps.**
   - `changed_paths` uses `git diff --name-only base` and `ls-files --others --exclude-standard` without `-z`, then `.map(str::trim)` (`worktree.rs:413-425`). Filenames with leading/trailing whitespace, newline, or non-ASCII (Git quotes them by default) are compared inaccurately. Boundary checks are lexical, not canonical.
   - `git diff --name-only` reports only the submodule path (gitlink), not files changed inside a submodule working tree; write-scope cannot restrict submodule internals, and `commit_all` does not commit submodule working-tree changes (only gitlink if submodule HEAD changed).
   - A symlink inside an allowed prefix is judged by link path, not canonical target; symlinked directories can make two lexical scopes alias the same files.
   - Plan validation does not require a non-empty write scope for coding tasks (`validate.rs:113-132`); `path_in_scope` returns true for empty scopes (`agent.rs:3885-3888`), and `commit_worker` skips the scope check entirely when scope is empty (`merge.rs:315-325`). If empty is intentional for legacy flows, it is unsafe as a default for coding plan tasks.

**Evidence**
- `worktree.rs:421`: `.filter(|path| !is_generated_cache_artifact(path))`.
- `worktree.rs:460-468`: matches `.pyc` suffix and cache directory names.
- `merge.rs:315-325`: scope check over filtered `changed_paths`; then `:326-338`: `commit_all` first, clean-HEAD fallback second with no scope check on `head`.
- `worktree.rs:438-451`: `git add -A -- . :(exclude)...` leaves cache artifacts uncommitted.
- `agent.rs:3885-3892`: `path == scope || path.starts_with(format!("{scope}/"))`; no case folding, no glob engine.
- `delegation.rs:1122-1131` / `support.rs:225-228`: overlap check uses `scopes_overlap` with same string logic.

**Concrete fix**
- Derive changed paths for enforcement from the actual commit/tree diff (`git diff -z --name-status base..HEAD` after commit, and staged/worktree diff before commit), not from a filtered working list. Run the write-scope check **after** commit creation against `base..HEAD` so shell-made commits and cache paths are included. Filter cache artifacts only from automatic staging, never from enforcement.
- Reject any out-of-scope path including cache paths; consider rejecting suspicious generated paths unless explicitly ignored.
- Normalize with `to_lowercase()` for comparison on case-insensitive filesystems (or reject case-colliding scopes at plan validation), implement explicit glob support or reject globs in validation, canonicalize/symlink-check scope paths, and reject submodule/gitlink changes unless declared.
- Require explicit `write_scope` for coding plan tasks (or add an explicit `"*"` for intentional unrestricted tasks) and test that empty-scope behavior is deliberate.
- Add tests: shell-staged `__pycache__` file outside scope must be rejected; two case-colliding scopes must be rejected as overlapping; symlink-to-outside file write must fail; submodule change behavior must be explicit.

---

### MG-7 (HIGH) — Integration command post-state is never checked; rollback leaves untracked leftovers and can discard concurrent commits

**Files/lines**
- `crates/vp-core/src/agent/merge.rs:1161-1209` (pre-command diff check only)
- `crates/vp-core/src/agent/merge.rs:1195-1203` (integration command executes in session worktree)
- `crates/vp-core/src/agent/merge.rs:1211-1249` (failure rollback)
- `crates/vp-core/src/agent/merge.rs:1255-1336` (final lease/cancel checks)
- `crates/vp-core/src/agent/merge.rs:464-614` (`run_integration_command`)
- `crates/vp-core/src/agent/merge.rs:794-796` (`reset --hard` rollback)
- `crates/vp-core/src/agent/merge.rs:546-555` (integration command context and 300s timeout)
- `crates/vp-core/src/tools.rs:475-497`, `:1670-1896` (Seatbelt shell profile)

**What breaks / impact**
After `git merge` and `check_merged_diff`, the configured `integration_command` runs in the session worktree (`merge.rs:1195-1203`; implementation `run_integration_command` `:464-614`). No clean-worktree or diff check runs after the command:
- A passing integration command may modify/delete tracked files (e.g., formatting, generated lockfiles, tests updating snapshots) or leave untracked files. The entry is then marked `merged` (`merge.rs:1338-1384`) with a dirty worktree. The next merge preflight rejects it with `session worktree has uncommitted tracked changes` (`merge.rs:877-881`), or later session commit/discard/land operations absorb/discard the pollution. Untracked leftovers are invisible to `is_clean` (`worktree.rs:473-475` uses `tracked_changes` only).
- On failure, rollback is `git reset --hard actual_base` (`merge.rs:794-796`, calls at `:1228-1237`, etc.). `reset --hard` removes tracked changes but **never removes untracked files** created by the integration command/merge drivers; failed integrations leave polluted worktrees and can cause later collisions.
- `reset --hard` also erases any commit made after `actual_base` while the command ran. This is reachable because retry/remote integration do not mark the session running (MG-8) and `commit_session` can proceed while status is `idle`; even if operation locks existed, external/manual Git commits in the worktree would be lost.
- The integration command can run up to 300 seconds (`merge.rs:553-555`) without holding `engine.git_mutex` (the preflight/merge critical sections take the lock, but the command at `:1195-1203` does not). `run_integration_command` sets `context.session_id: None`, `agent_id: None`, `task_id: None`, `process_supervisor: None` (`merge.rs:546-550`), so the command is not tied to session supervision/audit, is not stopped by session cancel/process cleanup, and cancellation is only checked after the command finishes (`merge.rs:1282-1336`). Session time budget/preemption token is not passed explicitly.
- The Seatbelt profile used by `run_sandboxed_login_shell` still allows writes to the session worktree's Git metadata (`GIT_DIR`, `COMMON_OBJECTS`, `COMMON_LOGS`, `BRANCH_REF`, etc. — `tools.rs:475-497`, `:1807-1829`). An untrusted build/test script executed as the integration command can move the session branch ref or write Git logs/objects even though it is meant to be a check step.

**Evidence**
- `merge.rs:1161-1166`: `check_merged_diff` runs before the command.
- `merge.rs:1195-1203`: `run_integration_command(...spec.session_worktree...command...)`.
- `merge.rs:1211-1249`: on `Err`, formats detail and calls `rollback_session_branch` then `fail_merge_entry`; no `git clean`/pre-command untracked snapshot.
- `merge.rs:794-796`: `worktree::reset_hard(&worktree, &base)` only.
- `merge.rs:553-555`: `run_sandboxed_login_shell(&context, &command, Duration::from_secs(300))`.

**Concrete fix**
- Before the command, record `HEAD`, `git status --porcelain -z -uall` (or a tracked/untracked snapshot), and run the command under lease-independent session cancellation control with bounded timeout.
- After the command, require a clean tracked worktree and no unexpected untracked changes; either fail+restore cleanly or explicitly restore/record allowed outputs. Consider running integration commands in a temporary checkout or with a post-command `git reset --hard && git clean -fd` limited to files created by the attempt.
- Hold `engine.git_mutex` or document integration command as exclusive; block concurrent `commit_session`/`land_session`/retry via persisted operation status.
- Add test scenarios: integration command modifies tracked file; creates untracked file; creates background process; times out; assert worktree state after pass/fail and that no leftovers remain after rollback.

---

### MG-8 (HIGH) — Manual Engine operations (`commit_session`, `discard_session`, `land_session`) race with `retry_merge` / `integrate_remote` because session status stays `idle`

**Files/lines**
- `crates/vp-core/src/agent/service/merge/retry.rs:4-19` (no persisted status transition)
- `crates/vp-core/src/agent/service/merge/remote.rs:13-21`, `:44-71` (no persisted status transition)
- `crates/vp-core/src/agent/service/merge/resolve.rs:53-80` (resolve does transition status, showing intended pattern)
- `crates/vp-core/src/engine/merge.rs:97-121` (`discard_session`)
- `crates/vp-core/src/engine/merge.rs:123-166` (`commit_session`)
- `crates/vp-core/src/engine/merge.rs:219-226` (`land_session`)
- `crates/vp-core/src/agent/service_run/operations.rs:41-60` (`begin_operation` only updates in-memory `AgentService::runs`)
- `crates/vp-core/src/lib.rs:542-555`

**What breaks / impact**
`ensure_session_quiescent` only rejects `queued|running|paused|waiting_input` (`lib.rs:542-555`). `retry_merge` and `integrate_remote` call `begin_operation` (`retry.rs:16`, `remote.rs:18`, `:36`), which only records the session in the in-memory `AgentService::runs` map (`operations.rs:41-60`). They never update persisted `session.status`. `Engine::commit_session`, `discard_session`, and `land_session` only check persisted session status and do not consult `AgentService::runs` (`engine/merge.rs:100`, `:130`, `:222`). Therefore while a retry/remote integration is rebasing, running Verifier, running integration command, or deciding rollback, the session still reads `idle`; an operator RPC can run `session.commit`, `session.discard`, or `session.land`:
- `commit_session` can commit during the Verifier or integration command; the later integrator `reset --hard` (MG-4/MG-7) can discard the commit.
- `discard_session` (`reset --hard HEAD` + `clean -fd`, `engine/merge.rs:113-114`) can wipe worktree files the Verifier/integrator is reading, causing verification failure or wrong merge state.
- `land_session` can merge a half-verified/partially-integrated session branch into the project default branch.
- `retry_merge` / `integrate_remote` can also run concurrently with `auto_resolve_session`, which checks only `runs` at `auto_resolve.rs:88-95` and may trigger on `session.updated` idle events; resolve's manual runs-map insert and persistence are not atomic with Engine mutations.

**Evidence**
- `retry.rs:16-19`: `begin_operation`; no `update_session_status` anywhere in `retry_merge`/`retry_merge_inner`.
- `remote.rs:13-21`, `:35-42`: same for `integrate_remote`/`integrate_remote_bundle_file`; `integrate_remote_inner` never writes session status.
- `resolve.rs:53-80`: sets queued/running/idel, demonstrating the expected status barrier, but has MG-2 clobbering.
- `engine/merge.rs:100-100`, `:130-130`, `:222-226`: quiescence + status checks, no check of `AgentService` operations or active runtime lease for the session.

**Concrete fix**
- Use one cross-layer operation state: persist a session operation marker/status for the full duration of retry/remote/resolve and restore prior status on all exits; or make Engine mutating methods check an Engine-level active-operation registry/runtime lease (same-host SQLite lease with owner fencing) rather than only `Session.status`.
- Add integration-test hooks to pause retry/remote during verification and attempt `session.commit`/`session.land`/`session.discard`; assert rejection until the operation completes, and status restored exactly.

---

### MG-9 (HIGH) — Conflict resolution stages every untracked file (including generated/test artifacts), runs the resolver even for clean rebases, and can leave resolver edits uncommitted

**Files/lines**
- `crates/vp-core/src/agent/service/merge/resolve.rs:147-184` (clean rebase `Ok(())` falls through)
- `crates/vp-core/src/agent/service/merge/resolve.rs:290-298` (resolver prompt)
- `crates/vp-core/src/agent/service/merge/resolve.rs:383-407` (`stage_all` and conflict check)
- `crates/vp-core/src/agent/service/merge/resolve.rs:408-447` (`conflict_markers`, `continue_rebase`)
- `crates/vp-core/src/agent/service/merge/resolve.rs:449-465` (`head_commit`, import ref update)
- `crates/vp-core/src/worktree.rs:638-640` (`stage_all` = `git add -A`)
- `crates/vp-core/src/worktree.rs:643-669` (`conflict_markers` limits)
- `crates/vp-core/src/worktree.rs:671-677` (`continue_rebase`)

**What breaks / impact**
1. **Resolver runs when there is no conflict.** `rebase_onto_keep_conflicts` returning `Ok(())` takes the non-error path (`resolve.rs:149-184` does not branch on success), so it still creates a “Conflict Resolver” agent, sets worktree to the worker worktree, sets coding profile, emits events, spends budget, and runs an LLM with empty `conflict_paths` and prompt `Conflicted paths: .`
2. **`stage_all` commits arbitrary untracked files.** When a rebase is in progress, after the resolver returns `stage_all` runs `git add -A` (`resolve.rs:384-387` → `worktree.rs:638-640`). Unlike `commit_all` (`worktree.rs:438-451`), it has no exclusions for `__pycache__`, `.pytest_cache`, build outputs, logs, or other test artifacts. Anything the resolver or its shell tests created untracked in the worker worktree is staged and committed into the rebased branch. The resolver is created with `auto_approve: true` and empty write_scope (`resolve.rs:212-237`), so it can modify files outside the conflicted paths; all staged changes go into the commit.
3. **Conflict marker detection gaps.** `conflict_markers` scans only `git diff --cached --name-only`, skips files >2 MiB, skips non-UTF-8 (`std::fs::read_to_string` failure), and requires all three of `<<<<<<<`, `=======`, `>>>>>>>` as line prefixes (`worktree.rs:643-669`). Leftover markers in large text files, non-UTF-8 files, or staged files where one marker uses a custom marker size/`diff.mnemonicPrefix` style are not detected; `continue_rebase` (`git rebase --continue`) commits them.
4. **Clean-rebase resolver edits are left uncommitted and ignored.** If no rebase is in progress, `stage_all` is not called; `conflict_markers` sees nothing; `continue_rebase` is skipped; `head_commit(&worker_worktree)` (`resolve.rs:449-451`) captures the already-rebased commit without any resolver changes. The resolver's edits remain dirty in the worker worktree, the entry is retried and merged without them, and the resolver report says worktree resolved. Subsequent retry/resolve fails `worker worktree has uncommitted changes`.
5. **No write-scope restriction on resolver.** Empty `write_scope` means unrestricted file changes in a coding agent with `auto_approve: true` (HostState/Ask denied under smart, but routine shell/file edits allowed). Recommend restricting to conflicted paths and verifying the resolver diff.

**Evidence**
- `resolve.rs:147-178`: only `if let Err(error) = rebase { ... }` branch; success proceeds to `let paths_worktree... conflict_paths` and resolver creation at `:184-201`.
- `resolve.rs:384-387`: `if rebase_in_progress { worktree::stage_all(...) }`; `stage_all` in `worktree.rs:638-640` is `["add", "-A"]`.
- `worktree.rs:655-660`: `if metadata.len() > 2 * 1024 * 1024 { continue; } let Ok(content) = std::fs::read_to_string(&file) else { continue; };`.
- `resolve.rs:449-451`: `head_commit` used for `commit` after optional staging; no check of uncommitted status afterwards.

**Concrete fix**
- Only invoke conflict resolution when `rebase_in_progress` and `conflicted_paths` is non-empty; if rebase completed cleanly, skip resolver and proceed to verification directly.
- Restrict resolver write scope to conflict paths or compute/validate the resolver diff; run `git add -A` only on resolved conflict paths (plus required renames), not entire worktree; apply cache-artifact exclusions or reject ungranted untracked files explicitly.
- Check `git status --porcelain -uall` after resolver to reject/report unexpected untracked/modified files; run `git diff --cached --check` on all staged text files regardless of size (stream/cap with explicit failure if too large), and check for marker variants/untracked leftovers before `rebase --continue`.
- Add tests: clean rebase does not spawn resolver provider call; resolver creates untracked `__pycache__/x` or `secret.log` and it must not enter commit; large-file conflict markers must be rejected; resolver edit on clean rebase must not be silently dropped.

---

### MG-10 (HIGH) — Remote bundle import deletes caller-provided bundle files and leaks downloaded bundles/worktrees/refs/agents on error

**Files/lines**
- `crates/vp-core/src/agent/service/merge/remote.rs:24-42` (documented local bundle entry point)
- `crates/vp-core/src/agent/service/merge/remote.rs:205-252` (early returns before cleanup)
- `crates/vp-core/src/agent/service/merge/remote.rs:272` (unconditional `remove_file(&bundle_path)`)
- `crates/vp-core/src/agent/service/merge/remote.rs:329-348` (remote worktree creation failure cleanup only for worktree error)
- `crates/vp-core/src/agent/service/merge/remote.rs:350-376` (agent created before verification)
- `crates/vp-core/src/agent/service/merge/remote.rs:677-760` (enqueue/effect/process failure paths)
- `crates/vp-core/src/agent/service/merge/remote.rs:900-917` (`cleanup_remote_import` swallows errors)
- `crates/vp-core/src/remote_integration.rs` (`create_remote_worktree`, `import_bundle`, `remove_remote_worktree`)

**What breaks / impact**
1. **Caller data loss.** `integrate_remote_bundle_file` is documented for bundles already on local disk (`remote.rs:24-28`), but `integrate_remote_inner` unconditionally executes `let _ = tokio::fs::remove_file(&bundle_path).await;` at `remote.rs:272` after successful import. A caller-provided local bundle is deleted rather than just read. Existing tests use single-use temp bundles (`agent/tests.rs:22781-22789`, `:22918-22926`) so this was never observed.
2. **Downloaded bundle leaks on pre-import errors.** For the downloaded path (`downloaded == None`, bundle in `data_dir/tmp/remote-bundles/<import>.bundle` created at `remote.rs:132-160`), early returns at:
   - `remote.rs:205-214` (`bundle.bytes > max_bundle_bytes`),
   - `remote.rs:215-228` (expected commit mismatch),
   - `remote.rs:229-252` (local metadata size mismatch/error),
   skip the `remove_file(&bundle_path)` at `:272` and return without removing the temp bundle. Repeated aborted attempts leak up to `max_bundle_bytes` each under `data_dir/tmp`.
3. **Worktree/ref/agent leaks after creation.** `remote_worktree` is created at `:315-348` and a Worker agent row at `:350-376`; errors after that at enqueue (`:677-690`), `set_merge_queue_verification` (`:691-700`), `emit` (`:701-716`), `record_settled_effect` (`:746`), or verification setup return with `?` without `cleanup_remote_import` (cleanup is only called in verifier rejection/cancel/budget/error branches `:505-584`). The imported ref is retained (good for retry) but the worktree/agent/branch leak if the operator never retries; `keep_import_refs=false` does not prune.
4. **Stale agent status.** In verifier Cancelled/BudgetExceeded/Error branches (`remote.rs:540-584`), `cleanup_remote_import` runs but the created remote agent status is not updated to failed/cancelled (unlike rejection branch at `:508`); the agent projection remains whatever `create_agent` defaulted to.
5. **Cleanup errors swallowed.** `cleanup_remote_import` spawns a blocking task and ignores both removal and ref-prune errors (`remote.rs:912-916`); callers receive only the original verifier error, leaving no audit event that cleanup failed.

**Evidence**
- `remote.rs:272`: unconditional `remove_file` after import; no distinction between `downloaded: Some` and `None`.
- `remote.rs:205-214`, `:215-228`, `:229-252`: returns before `:272`.
- `remote.rs:677-760`: sequence with many `?` after `create_remote_worktree`/`create_agent`.
- `remote.rs:900-917`: `let _ = spawn_blocking(... let _ = remove_remote_worktree... let _ = prune_import_refs...)`.
- `remote.rs:540-584`: no `update_agent_status` for the remote agent.

**Concrete fix**
- Track ownership of `bundle_path`: only remove files downloaded by this call; never remove caller-provided paths (or document/copy them explicitly). Use a RAII guard for downloaded temp file cleanup on all return paths.
- Wrap the entire post-import lifecycle in a scope that updates agent status and, on non-retry failure, removes the remote worktree/branch and prunes/records unfreed refs; preserve only what the retry path explicitly requires.
- Emit bounded cleanup-failure evidence instead of swallowing errors; add an orphan sweep for `worktrees/.../remote-*` and `refs/verlinpark/remote/*` entries not referenced by an active queue row.
- Add tests: caller bundle still exists after success/failure; early size/head mismatch removes temp bundle (or caller path untouched); enqueue/emit/effect failure leaves no orphan worktree/ref/agent state; verifier cancellation updates agent status.

---

### MG-11 (HIGH) — Verifier is not effectively read-only, and its isolation/cleanup has gaps; post-run guard only checks tracked files and HEAD

**Files/lines**
- `crates/vp-core/src/agent/merge.rs:1458-1832` (`verify_worker`)
- `crates/vp-core/src/agent/merge.rs:1480-1496` (checkout creation + Drop guard)
- `crates/vp-core/src/agent/merge.rs:1496-1549` (verifier agent/spec)
- `crates/vp-core/src/agent/merge.rs:1614-1697` (verdict guard)
- `crates/vp-core/src/agent/merge.rs:1445-1455` (`VerificationCheckout::drop`)
- `crates/vp-core/src/agent.rs:1322-1359` (Verifier allowed tools)
- `crates/vp-core/src/worktree.rs:772-808` (`clone --shared` checkout)
- `crates/vp-core/src/worktree.rs:810-830` (`tracked_changes`/`status_snapshot`)
- `crates/vp-core/src/tools.rs:475-497`, `:1670-1896`, `:1783-1794`
- `crates/vp-core/src/permissions.rs:104-154` (`Smart` auto-allows non-human risk levels)

**What breaks / impact**
Positive baseline: Verifier runs in a separate detached `git clone --shared` checkout (`worktree.rs:772-808`) and the checkout path is removed by `VerificationCheckout::drop` (`merge.rs:1445-1455`); before approval it checks that checkout `HEAD` still equals the verified commit and that `tracked_changes` is empty (`merge.rs:1616-1697`). This prevents direct mutation of the Worker branch through the checkout.

Gaps:
1. **Verifier still has mutating/host-facing tools despite "read-only" claim.** `AgentRole::Verifier` allows `shell`, `run_project_task`, `process`, `local_http`, remote read/list/git, and `remote_exec` (`agent.rs:1322-1359`). `remote_exec` executes on the configured remote host and is explicitly not Seatbelt-confined (`AGENTS.md` invariant 4; `crates/vp-core/src/remote_tools.rs`/remote execution). `process` can start/stop/write durable supervised processes (its cwd can be the verification checkout that is deleted after the run); `local_http` non-GET/HEAD is `WorkspaceWrite` and `decide(..., auto_approve)` allows non-human risks under Smart (`permissions.rs:104-133`). So the Verifier is read-only only for file edit tools; it can still mutate local services/processes/remote hosts.
2. **Post-run guard is narrow.** `tracked_changes` uses `git status --porcelain --untracked-files=no` (`worktree.rs:810-818`), so untracked files are ignored (they are discarded with the checkout, so not branch leakage, but mutation evidence is hidden and tests may rely on untracked artifacts). A verifier can modify files and hide them from status via index tricks (e.g., `git update-index --assume-unchanged`), though the checkout is discarded so this is an audit false-negative rather than branch compromise. `HEAD` check only compares `head_commit`; refs under the clone, config, and `.git` internals are not inspected.
3. **Checkout cleanup is best-effort/synchronous.** `VerificationCheckout::drop` calls `std::fs::remove_dir_all(&self.path)` synchronously on the async runtime (`merge.rs:1451-1453`) and only logs failure. A verifier that chmods a nested directory to `000` or leaves processes holding files can cause removal to fail; `data/verify/<session>/<uuid>` then accumulates with no sweep/GC (contrast worktree retention in `engine/worktrees.rs`).
4. **Clone shortcuts affect fidelity.** `git clone --shared` (`worktree.rs:789-797`) uses alternates pointing to the project object database, clones all refs/branches, does not initialize submodules, and does not fetch Git LFS objects. Verifier tests can fail or pass differently than in the Worker worktree; verifier can read the entire project object database (read permissions allow project root). Tests that regenerate tracked snapshots/lockfiles are treated as "Verifier modified tracked files" and rejected (`merge.rs:1657-1697`), causing false rejections.
5. **`base_commit`/prompt confusion.** `verifier_spec.base_commit` is copied from `worker_spec.base_commit` (`merge.rs:1544`) while HEAD is `commit`; prompt focus selection uses `worker_spec.profile` (`merge.rs:1550-1558`), so a Verification-profile verifier inspecting a Research worker receives research guidance.

**Evidence**
- `agent.rs:1322-1359`: Verifier matches `"shell"`, `"run_project_task"`, `"process"`, `"wait_for"`, `"local_http"`, `"remote_read"`, `"remote_list"`, `"remote_git"`, `"remote_exec"`.
- `merge.rs:1616-1660`: after `LoopOutcome::Verdict`, checks `head_commit`; then `:1657-1660` calls `worktree::tracked_changes(&verify_root)` (untracked excluded per `worktree.rs:810-818`).
- `merge.rs:1449-1455`: synchronous `remove_dir_all` in `Drop`; no fallback/cleanup sweep.
- `worktree.rs:789-805`: `git clone --shared --no-checkout ...` then `checkout --detach commit`.

**Concrete fix**
- Remove `remote_exec` and durable `process start/write/signal` from the Verifier bundle; restrict `local_http` to GET/HEAD or classify under explicit policy; give Verifier a strict read-only shell profile where only scratch/read paths work if possible.
- Check `git status --porcelain -uall -z`, refs, and index metadata; kill/detect any processes started under the verification checkout/context; make cleanup robust (chmod on failure, async `spawn_blocking`) and add a verify-directory sweeper with age/size bounds.
- Use a local clone without shared-object alternates for hermeticity if verification may run mutating tests or read-only safety matters; support/explicitly document submodules/LFS; provide a documented mechanism for expected test-generated tracked files or keep verifier checks strictly commit-based (since the clone is discarded, the tracked-file rejection can be limited to evidence without false failures).
- Add tests: verifier shell creating untracked files/background/supervised process; chmod-restricted directory cleanup; submodule/LFS test; verifier invoking `remote_exec`/`process start` is denied.

---

### MG-12 (HIGH) — Integrator does not enforce Verifier approval, and local queue rows never persist it

**Files/lines**
- `crates/vp-core/src/agent/merge.rs:804-1396` (`process_merge_entry_fenced`; no `verifier_approved` check)
- `crates/vp-core/src/agent/merge.rs:616-646` (`integrate_worker` enqueue/process)
- `crates/vp-core/src/engine/merge.rs:60-81`, `:1059-1101` (`enqueue_merge`, `enqueue_merge_with_source`)
- `crates/vp-store/src/store/merge.rs:105-125`, `:285-306` (`verifier_approved` inserted NULL)
- `crates/vp-store/src/store/merge.rs:215-238` (`begin_merge_queue_entry`)
- `crates/vp-core/src/agent/service/merge/remote.rs:691-700` (only remote sets verification)

**What breaks / impact**
`process_merge_entry_fenced` never checks `entry.verifier_approved == Some(true)` or verifier evidence; it checks CUSTOS, settled effects, and cancellation (`merge.rs:812-869`) then starts the merge. Local `enqueue_merge_with_event_source` inserts `verifier_approved = NULL` (`store/merge.rs:107`, `:287`) and `integrate_worker` never calls `set_merge_queue_verification` (`merge.rs:633-645`). Local merge rows therefore have no persisted Verifier approval evidence at all, even though `finish_worker` called `verify_worker` before enqueue (`worker.rs:89-149`). Remote rows set `verifier_approved` only when `require_verifier` is true (`remote.rs:691-700`), and the Integrator still does not require it. The "Verifier must submit an approving verdict before a Worker branch is merged" invariant is enforced solely by call ordering in current callers; any future/alternate caller of `process_merge_entry*`, a row revived from DB, or a regression in a caller can merge without a Verifier gate. `retry_merge` and `resolve` re-run verification before their retry transition, but `process_merge_entry_fenced` itself does not verify the entry approval status.

**Evidence**
- `merge.rs:804-869`: start of `process_merge_entry_fenced`; no reference to `verifier_approved` or a verdict.
- `store/merge.rs:107`: INSERT includes `verifier_approved` column with `NULL` value in the values tuple.
- `merge.rs:616-646`: `integrate_worker` calls `enqueue_merge` then `process_merge_entry` with no verification setter.
- `store/merge.rs:215-238`: `begin_merge_queue_entry` only sets status `merging` and `pre_merge_commit`; no check for approval.

**Concrete fix**
- Record Verifier verdict/approval on local queue entries (call `set_merge_queue_verification` with `Some(true)`, summary, moved/commit context) when enqueuing after `verify_worker` approval.
- Make `begin_merge_queue_entry`/`process_merge_entry_fenced` fail closed unless the entry is explicitly approval-verified for the exact `commit` and `source` policy (remote `require_verifier=false` must set a distinct policy-skipped flag rather than `NULL`), with a typed error and no Git mutation.
- Add a test that inserts/revives a `queued`/`conflict` row with `verifier_approved = NULL` and calls the merge processor; assert refusal and no branch change.

---

### MG-13 (HIGH) — CUSTOS merge containment is bypassed by `session.land`, workspace land, and early resolution/remote work

**Files/lines**
- `crates/vp-core/src/engine/merge.rs:7-55` (`ensure_custos_merge_allowed`)
- `crates/vp-core/src/engine/merge.rs:219-226` (`land_session` does not call it)
- `crates/vp-core/src/engine/merge.rs:97-121`, `:123-166` (`discard_session`/`commit_session`)
- `crates/vp-core/src/workspace_engine.rs:495-535` (`land_agent_workspace`)
- `crates/vp-core/src/agent/merge.rs:812-814` (CUSTOS check only after resolve/remote prework)
- `crates/vp-core/src/agent/service/merge/resolve.rs:53-55`, `:147-184`, `:598-642`
- `crates/vp-core/src/agent/service/merge/remote.rs:44-71`, `:154-376`, `:677-690`
- `crates/vp-core/src/custos_guard.rs:222-263` (`ensure_dispatch_allowed` / project containment)
- `crates/vp-daemon/src/dispatch.rs:264-275`, `:386-477` (daemon-wide RPC safe-mode boundary only)

**What breaks / impact**
`ensure_custos_merge_allowed` checks daemon/project safe mode and CUSTOS merge/worktree/branch/entry containment (`engine/merge.rs:7-55`). It is called by `enqueue_merge_with_source` (`engine/merge.rs:1077`) and `process_merge_entry_fenced` (`agent/merge.rs:812-814`), but:
- `Engine::land_session` (`engine/merge.rs:219-226`) never calls it before merging the session branch into the project default branch. A project-scoped CUSTOS `safe_mode` (REC-03: blocks merge and dispatch) or a CUSTOS branch/worktree/merge-entry containment does not stop `session.land`; daemon-wide safe mode is blocked at the daemon RPC boundary (`vp-daemon/src/dispatch.rs:264`, `:386-477`), but project containment is not daemon-wide and `Engine::land_session` has no project containment check. This violates the stated REC-03 merge block and containment semantics.
- `Engine::land_agent_workspace`/`agent_workspace::land_component_branch` (`workspace_engine.rs:495-535`) also never call CUSTOS containment/merge checks while merging a session workspace branch into the persistent component branch.
- `resolve_merge_with_limit` begins rebasing, spawns a resolver coding agent with `auto_approve`, runs it, and verifies **before** `process_merge_entry_fenced` calls `ensure_custos_merge_allowed` (`resolve.rs:53-55`, `:147-184`, `:540-642`; `agent/merge.rs:812-814`). Under merge containment/safe mode, tokens are spent and the worker branch is rewritten before the block is noticed; then the entry is left `queued` (MG-5) if `process_merge_entry_fenced` returns early.
- `integrate_remote_inner` downloads/imports the bundle, creates a worktree and agent, and runs verification before the enqueue call that performs `ensure_custos_merge_allowed` (`remote.rs:154-376`, `:478-497`, `:677-690`). Under CUSTOS block, remote side effects/import runs first; error leaves leaked state (MG-10).
- `commit_session`/`discard_session` have no CUSTOS project safe-mode check (daemon RPC boundary only blocks daemon-wide containment; project-scoped containment is enforced in `authorize_tool_call`/admission, not Engine methods).

**Evidence**
- `engine/merge.rs:219-226`: `land_session` starts with `reject_imported_session`, `ensure_session_worktree`, `ensure_session_quiescent`, `assert_effects_settled`, then branch checks and merge at `:331-353`; no `ensure_custos_merge_allowed` call.
- `agent/merge.rs:812-814`: `ensure_custos_merge_allowed` at top of `process_merge_entry_fenced`, after resolve's `retry_merge_queue_entry`/`resolve_merge_inner` work.
- `resolve.rs:53-55`, `:147-184`: rebase/resolver run before `process_merge_entry`.
- `remote.rs:154-376`: download/import/worktree/agent/verify before `enqueue...` at `:677-690`.

**Concrete fix**
- Call `ensure_custos_merge_allowed` (plus a dedicated workspace-land containment/branch check) under the relevant lease/lock in `land_session`, `land_agent_workspace`/`land_component_branch`, `commit_session`/`discard_session` if project safe mode intends to block them, and at the very start of `resolve_merge_with_limit` and `integrate_remote_inner` before any Git/provider/remote action.
- Add tests: project CUSTOS safe mode/merge containment rejects `session.land` with no default-branch change; rejects workspace land; blocks remote download/import before provider/helper calls; blocks resolve before resolver provider call and leaves entry in its prior retryable state.

---

### MG-14 (HIGH) — Crash recovery resets any clean session worktree to `pre_merge_commit` without checking which commit HEAD is

**Files/lines**
- `crates/vp-core/src/engine/runs/diagnostics.rs:48-107` (startup merge recovery)
- `crates/vp-core/src/worktree.rs:473-475` (`is_clean` = `tracked_changes` empty)
- `crates/vp-store/src/store/merge.rs:413-424`, `:495-525` (interrupted rows + pre_merge_commit)
- `crates/vp-core/src/engine/merge.rs:1055-1079` (records lease loss, not post-merge head)

**What breaks / impact**
On daemon startup, `recover_interrupted_sessions` loads `interrupted` merge entries with `pre_merge_commit` (`diagnostics.rs:51-56`) and for each:
1. reads the session's current worktree path,
2. acquires `git_mutex`,
3. checks only `worktree::is_clean(&path)` (tracked changes only; untracked ignored),
4. calls `worktree::reset_hard(&path, &pre_merge)` (`diagnostics.rs:76-84`).

It never verifies that current HEAD is the merge commit created for this entry, a descendant, or even related to `pre_merge`. If a user/operator manually commits to the session branch while the daemon is down (or another process moves HEAD), restart discards those commits by resetting to the stale pre-merge commit. If the worktree has untracked files created during/after the crash, `is_clean` ignores them and reset runs anyway, leaving them behind. There is also no lease check during recovery (though startup single-daemon context mitigates concurrent process risk).

**Evidence**
- `diagnostics.rs:48-50`: comment says crash may land after merge before finalization; resets if worktree clean.
- `diagnostics.rs:80-84`: `if !worktree::is_clean(&path)? { bail!("session worktree is not clean"); } worktree::reset_hard(&path, &pre_merge)`.
- `worktree.rs:473-475`: `is_clean` calls `tracked_changes` (`status --porcelain --untracked-files=no`, `:810-818`); no untracked check.
- `diagnostics.rs:72-86`: no read/compare of actual HEAD versus pre_merge/merge commit.

**Concrete fix**
- Persist the intended post-merge commit/merge attempt identity in the merge_queue row (or record a recovery marker) and during startup recovery verify current HEAD is exactly the expected merge commit or (if allowed) a descendant with recorded provenance; otherwise skip reset and emit `merge_queue.recovery_skipped` with expected/actual HEAD evidence.
- Check full status including untracked files that overlap the merge/command; preserve/record unexpected untracked files rather than silently leaving them.
- If resetting a clean branch whose HEAD is pre_merge (merge did not happen), reset is a no-op safe; if HEAD is anything else, require explicit operator action.
- Add a crash-recovery test that advances session HEAD after the simulated crash and asserts recovery does not reset it.

---

## 5. Findings — MEDIUM / LOW

### MG-15 (MEDIUM) — Retry/resolve rewrite the worker branch before verification and leave stale entry commit/ref/verifier state on failure

**Files/lines**
- `crates/vp-core/src/agent/service/merge/retry.rs:68-101`, `:191-238`, `:239-252`
- `crates/vp-core/src/agent/service/merge/resolve.rs:143-178`, `:449-465`, `:540-596`
- `crates/vp-store/src/store/merge.rs:367-408` (retry updates status/commit/base/detail only)

**What breaks / impact**
`retry_merge_inner` rebases the agent worktree branch (`worktree::rebase_onto`, `retry.rs:68-73`) and, for remote entries, updates `imported_ref` to the rebased commit (`:88-101`) **before** running verification (`:191-207`). On verifier rejection/cancel/budget/error (`:208-238`), it marks the entry `failed` but does not restore the branch or update `commit_hash`/`base_commit`; for remote entries `imported_ref` points at the rebased commit while `entry.commit` is the old commit, and `verifier_approved` remains `true` from the prior verification. `resolve_merge_inner` similarly rebases/continues/updates `imported_ref` before `verify_worker` (`resolve.rs:449-465`, `540-555`); rejection leaves worker branch at new commit and entry detail stale. Operators see contradictory evidence, and a later manual retry may verify/merge the previously rejected resolution commit.

**Evidence**
- `retry.rs:68-73` rebase before `verify_worker` call at `:191-207`; failure handlers `:208-238` only `update_merge_queue_entry(..., "failed"...)`.
- `retry.rs:88-101` update_import_ref before verification.
- `store/merge.rs:239-252` branch verifier fields not changed on retry; `:367-408` retry SQL doesn't clear/update verifier fields.
- `resolve.rs:449-465` update_import_ref before verify at `:540-555`; rejection handler `:559-567` sets status `conflict` only.

**Concrete fix**
- Verify the rebased commit in a temporary/detached checkout or on a temporary branch before moving the real worker branch or updating `imported_ref`; on failure, restore the worker branch (reflog/old HEAD) and imported ref, or record a new immutable attempt object.
- Clear/invalidate `verifier_approved` when `commit_hash` changes; bind verifier evidence to commit hash; update entry commit/base/import ref atomically on verification success.
- Add test: retry causes rebase then Verifier rejects; assert worker branch/imported_ref/entry fields remain consistent and retry can recover cleanly.

---

### MG-16 (MEDIUM) — Rollback errors are swallowed in Labour merge and conflict cleanup paths

**Files/lines**
- `crates/vp-core/src/agent_workspace.rs:447-496` (Labour merge + diff check rollback)
- `crates/vp-core/src/agent_workspace.rs:682-698` (component rollback helper — compare)
- `crates/vp-core/src/worktree.rs:596-604`, `:679-681`
- `crates/vp-core/src/agent/service/merge/resolve.rs:319-371`, `:392-447`

**What breaks / impact**
- On `check_merged_diff` failure after Labour merge (`agent_workspace.rs:483-496`), `let _ = worktree::reset_hard(worker_worktree, &pre_merge);` ignores reset failure. The returned detail always says “rolled back”, even if HEAD remained at the merge commit; `post_merge` is read with `unwrap_or_default()` and not verified against `pre_merge`. Unlike `land_component_branch`, no typed `WORKSPACE_LAND_ROLLBACK_FAILED`-style failure is returned; callers/tests may assume no partial merge remains.
- In the merge-failure branch (`:454-472`), reset and `post_merge` are computed, but failed reset/post-merge mismatch still returns `Ok(LabourMergeOutcome { merged:false, ...})` with a string detail; a partial merge can persist.
- `worktree::abort_rebase` (`worktree.rs:679-681`) ignores `git rebase --abort` failure; `rebase_onto` (`:596-603`) ignores abort failure; `merge_commit`/`merge_branch` (`:488`, `:501`) ignore `merge --abort` failure. Resolve calls `abort_rebase` in every error branch (`resolve.rs:319`, `337`, `352`, `363`, `371`, `393`, `414`, `438`) and ignores failures; a still-in-progress rebase/merge state can poison subsequent retries.
- `merge_labour_commit` uses `head_commit(...).unwrap_or_default()` (`agent_workspace.rs:461`, `:485`), returning an empty `post_merge` rather than surfacing the probe failure.

**Evidence**
- `agent_workspace.rs:483-485`: `if let Err(error) = worktree::check_merged_diff(...) { let _ = worktree::reset_hard(...); let post = worktree::head_commit(...).unwrap_or_default(); ... detail: "internal integration check failed and was rolled back" }`.
- `agent_workspace.rs:460-471`: failed reset/post merge returns `Ok` outcome with string detail only.
- `worktree.rs:679-681`: `pub fn abort_rebase(worktree) { let _ = run_git(...); }`.
- `resolve.rs` abort calls listed above use `...await?` only for join errors; `abort_rebase` itself returns `()`.

**Concrete fix**
- Return typed rollback failures and verify HEAD/cleanliness after every reset/abort; when rollback fails, mark the workspace/branch quarantined and emit an event instead of returning success/false with prose.
- Make `abort_rebase` return `Result<bool>` and verify `rebase_in_progress` is false; have resolve fail closed/quarantine worker worktree if abort leaves state behind.
- Add tests where reset/abort is made to fail (e.g., corrupt index/lock) and assert callers receive an explicit error and no silent `merged:false` success.

---

### MG-17 (MEDIUM) — Plan setup failure and rollback update task projections without emitting `plan_task.finished`; rollback releases all session workspace bindings

**Files/lines**
- `crates/vp-core/src/agent/plan/execute.rs:37-64` (`finish_task_and_emit`)
- `crates/vp-core/src/agent/plan/execute.rs:405-426` (snapshot failure direct `record_scheduled_task_finish`)
- `crates/vp-core/src/agent/plan/execute.rs:652-664` (setup error call)
- `crates/vp-core/src/agent/delegation.rs:1296-1311` (rollback direct `record_scheduled_task_finish`)
- `crates/vp-core/src/agent/plan/support.rs:51-74` (`record_scheduled_task_finish`)
- `crates/vp-core/src/agent/delegation.rs:1229-1243` (release all session workspace bindings)

**What breaks / impact**
`finish_task_and_emit` is documented to apply the guarded store transition and emit `plan_task.finished` only if the store applied it (`execute.rs:37-64`). Both the batch snapshot failure path (`execute.rs:411-424`) and `rollback_batch_setup` (`delegation.rs:1296-1310`) call `record_scheduled_task_finish` directly (which calls `scheduler().finish` → store `finish_plan_task` only) and never emit `plan_task.finished`. The plan task projection is updated to `failed`, but the event stream lacks the corresponding event; replay/repair/db-rebuild from events cannot reconstruct that state, and `session.replay` will show drift after a setup failure. Also, `rollback_batch_setup` releases **all** active session worker workspace bindings for the session (`delegation.rs:1237-1243`, identity `None`), not only the bindings acquired by the failed batch. A setup failure in a later batch can detach a workspace used by earlier agents/workers in the same session, breaking subsequent Labour merges (`workspace_engine.rs:438-450` requires an active binding).

**Evidence**
- `execute.rs:412-419`: direct `record_scheduled_task_finish(engine, ... "failed" ...)`; no `emit`.
- `delegation.rs:1296-1305`: same inside rollback loop.
- `support.rs:51-73`: only calls `engine.scheduler().finish(...)`; no event insertion.
- `delegation.rs:1237-1243`: `store.release_session_worker_workspace(&session, None, &reason, ...)` with `None` identity.

**Concrete fix**
- Emit `plan_task.finished` with matching payload after successful direct transitions (or reuse `finish_task_and_emit`/an event-emitting helper), and test replay/repair after forced setup failure.
- Snapshot active workspace bindings before batch preparation and release only bindings created/attached by this batch (or by identities/agents in `new_agents`).

---

### MG-18 (MEDIUM) — Worktree retention uses creation age and branch-name merge matching; can remove active-age worktrees and delete branches with unmerged commits

**Files/lines**
- `crates/vp-core/src/engine/worktrees.rs:102-118`
- `crates/vp-core/src/engine/worktrees.rs:155-167`
- `crates/vp-core/src/engine/worktrees.rs:300-306`, `:384-398`
- `crates/vp-core/src/engine/worktrees.rs:429-448`
- `crates/vp-core/src/engine/worktrees.rs:220-246`

**What breaks / impact**
1. **Age uses `session.created_at`.** `session_age` is computed from session creation time (`:110-115`), not last activity/update. A session created longer ago than `older_than_secs` that becomes `idle` today is immediately eligible for worktree removal (`:155-167`) even if just used; a recent session can never expire until it ages from creation. Retention should be based on last activity (`updated_at`/agent/task timestamps).
2. **Merged-branch check matches branch name to any historical merged row.** `sweep_task_worktrees` builds `merged_branches` from all queue rows with status `merged` (`:302-306`), and marks a task worktree merged if `merged_branches.contains(&branch)` **or** the branch is ancestor of session head (`:384-388`). If a task branch is retried/reused and gains new commits after an earlier queue entry merged, the old `merged` row for the same branch name still matches; with `delete_branches=true`, cleanup removes the worktree and deletes the branch containing the newer unmerged commits (`:437-447`). This is silent data loss of unmerged commits.
3. **No Git mutex in cleanup.** `cleanup_worktrees` calls `remove_worktree`/`delete_branch` in `spawn_blocking` without acquiring `engine.git_mutex` (`:220-246`), racing with active Git operations in other sessions/worktrees (Git shares refs/object DB and worktree metadata).

**Evidence**
- `worktrees.rs:110-115`: `time::OffsetDateTime::parse(&session.created_at, ...)`.
- `worktrees.rs:302-306`: `merged_branches = queue.iter().filter(|entry| entry.status == "merged").map(|entry| entry.branch.clone())`.
- `worktrees.rs:384-388`: `let merged = !branch.is_empty() && (merged_branches.contains(&branch) || session_head...is_ancestor(&path, &branch, head)...);`.
- `worktrees.rs:437-447`: delete branch when `delete_branches` and branch marked merged.
- `worktrees.rs:220-246`: removal/deletion without `git_lock`.

**Concrete fix**
- Compute retention age from last session/agent/worktree activity, not creation time; consider grace period after last idle transition.
- Check queue entry `commit` equals branch HEAD or that `branch` is ancestor of session head, not just branch-name existence; never delete branches with commits outside the accepted session head.
- Acquire `engine.git_mutex` and verify no active session/agent/operation lease before removing/deleting; add tests with retried task branch gaining a new commit after an earlier merge.

---

### MG-19 (MEDIUM) — Integration test-cache fingerprint ignores tracked directories with common generated names and shell policy/env

**Files/lines**
- `crates/vp-core/src/agent/merge.rs:477-528`, `:557-608`
- `crates/vp-core/src/test_cache.rs:782-854`, `:883-899`

**What breaks / impact**
When `TestCachePolicy.enabled && include_integration`, `run_integration_command` hashes the worktree with `compute_input_fingerprint(&worktree, &[], &[])` and on cache hit returns the stored pass or failure without running the command (`merge.rs:477-522`). `compute_input_fingerprint`:
- respects `.gitignore` and skips gitignored files (`test_cache.rs:791-795`), and
- unconditionally excludes directories named `vendor`, `target`, `node_modules`, `dist`, `build`, `.venv`, `venv`, `coverage`, `.cache`, etc. via `filter_entry` (`test_cache.rs:798-819`).

Those directory names can contain **tracked** project sources/scripts (e.g., tracked `vendor/` code, tracked `build/` scripts, `node_modules` vendored check). A merge that changes only files under an excluded tracked directory can produce the same fingerprint and hit a stale cache result. The cache key also omits the effective shell policy (`network`, `restrict_home`, `read_jail`) and passthrough environment variables (`merge.rs:483-490`), so a policy/env change can reuse a prior result. Cached failures are returned as errors at `:513-516` and block the merge until retention expires, even if caused by transient environment issues.

**Evidence**
- `merge.rs:478-490`: `compute_input_fingerprint(&worktree, &[], &[])`, key material `("check", &command, &profile_hash, &fingerprint.hash, &generation)`.
- `test_cache.rs:798-819`: `filter_entry` excludes names including `"vendor"`, `"target"`, `"build"`, `"dist"`, `"node_modules"`, etc. without checking tracked status.
- `test_cache.rs:791`: `builder.git_ignore(true)` omits ignored files.
- `merge.rs:513-516`: cached failed entry returns `Err`.

**Concrete fix**
- Hash all **tracked** files (use `git ls-files -z` plus explicit untracked non-ignored inputs) rather than walking with a directory-name exclusion list; keep exclusion only for untracked generated dirs.
- Include effective shell policy/env in the cache key, and/or invalidate cache on policy change; treat cached integration failures as advisory requiring one fresh rerun or record tool/policy versions.
- Add test: merge changes tracked `vendor/x.js`; assert cache miss and command reruns.

---

### MG-20 (MEDIUM) — `execute_team_plan` keeps committing/merging sibling results after a session-scope abort is recorded

**Files/lines**
- `crates/vp-core/src/agent/plan/execute.rs:699-1142` (result loop)
- `crates/vp-core/src/agent/plan/execute.rs:1144-1208` (abort handling)
- `crates/vp-core/src/agent/plan/execute.rs:708-712` (only cancellation rechecked before `finish_worker`)
- `crates/vp-core/src/agent/plan/execute.rs:755-768` (`finish_worker` call)

**What breaks / impact**
The result loop processes all batch results. If an earlier result records `abort = Some(PlanAbort::Budget(stop))` (session-scope budget stop) or another non-cancel abort, later `Ok(LoopOutcome::Final)` results still call `finish_worker` and can verify/integrate/merge (`execute.rs:755-768`) before the post-loop abort handling at `:1144-1208`. Cancellation is checked for later Final results at `:708-712` (`session_cancelled || task_cancelled`), but budget/deferred aborts do not short-circuit the loop. Thus a session-scope budget stop or sibling abort can still land work after the abort decision, and `finish_worker` can attempt verification/integration with an exhausted/session-aborted budget.

**Evidence**
- `execute.rs:755-768`: unconditional `finish_worker(...).await?` for each `Ok(LoopOutcome::Final)` after cancellation handling.
- `execute.rs:909-940` and `:1027-1063`: WorkerFinish::BudgetExceeded / LoopOutcome::BudgetExceeded set `abort = Some(PlanAbort::Budget(stop))` only within that result iteration.
- `execute.rs:1144-1208`: abort is only evaluated after the full `for` loop.

**Concrete fix**
- Track abort state before processing subsequent results and either skip `finish_worker` for remaining Final results (settle them as interrupted/cancelled per policy) or explicitly document that already-completed batch siblings may still land; check per-result budget/abort policy before verification/integration.
- Add test: two-worker batch, first returns session-scope budget stop, second returns Final; assert second does not merge after abort (or documented behavior).

---

### MG-21 (MEDIUM) — `run_parallel_workers` discards completed work on abort and can leave projections unreconciled

**Files/lines**
- `crates/vp-core/src/agent/delegation.rs:1571-1641` (first result scan)
- `crates/vp-core/src/agent/delegation.rs:1642-1666` (abort scan)
- `crates/vp-core/src/agent/delegation.rs:1671-1684` (`finish_worker` loop)
- `crates/vp-core/src/agent/delegation.rs:1690-1725` (Cancelled/BudgetExceeded handlers)

**What breaks / impact**
After `join_all`, `run_parallel_workers` scans results for Cancelled/Verdict/BudgetExceeded (`:1571-1641`). If any result has `Cancelled` or abortive `BudgetExceeded`, it marks all unhandled children failed/cancelled with `"batch aborted before integration"` and returns (`:1642-1666`) **without** calling `finish_worker` for other `Ok(LoopOutcome::Final)` children. Those children's worktree edits are never committed, their completed results are discarded, and their task/agent events report failed/cancelled heredoc-like status rather than their actual outcome. In the subsequent `finish_worker` loop (`:1671-1684`), a `WorkerFinish::Cancelled`/`BudgetExceeded` returns immediately after marking only later children (`:1690-1725`), so any earlier children whose `finish_worker` was skipped similarly lose work.

**Evidence**
- `delegation.rs:1639`: `Ok(LoopOutcome::Final(_)) ... => {}` (unhandled).
- `delegation.rs:1642-1666`: on `cancelled || budget_exceeded`, loops over unhandled children, updates status failed/cancelled, emits `agent.finished` “batch aborted before integration”, returns without `finish_worker`.
- `delegation.rs:1671-1725`: first `finish_worker` returning Cancelled/BudgetExceeded marks `skip(index+1)` and returns; prior/later completed work handling is partial.

**Concrete fix**
- Decide explicit batch abort semantics: either retain/commit completed work independently of the aborted child (with a bounded integration step), or explicitly clean up and record discarded commits/patches so work is recoverable; ensure every child gets terminal status and no dirty orphan worktree remains.
- Add test with one child cancelled and one child completed in `delegate_many`; assert completed child's commit/worktree disposition and events are consistent.

---

### MG-22 (MEDIUM) — `create_task` reattach does not verify branch; path parsing trims/quotes filenames and can mis-handle special paths

**Files/lines**
- `crates/vp-core/src/worktree.rs:339-372` (`create_task`)
- `crates/vp-core/src/worktree.rs:413-427` (`changed_paths`)
- `crates/vp-core/src/worktree.rs:810-830` (`tracked_changes`/`status_snapshot`)
- `crates/vp-core/src/agent/merge.rs:295-307` (`bounded_worker_changed_paths`)

**What breaks / impact**
- `create_task` reattaches any path where `.git` is a file without checking current branch matches deterministic `verlinpark/<session>--<task_id>` (`:359-372`), unlike `create` (`:38-47`) and `ensure_worktree` (`agent_workspace.rs:252-264`). If a worktree is switched to another branch, `commit_worker` commits on that branch while queue metadata/entry branch names the expected branch; retry rebases whatever is checked out.
- `changed_paths` and `tracked_changes` use line-based output and `.map(str::trim)` (`:419`), so filenames with leading/trailing spaces are stripped, newlines split, and non-ASCII paths may be C-quoted; scope checks and evidence become inaccurate. `status_snapshot` uses `trim_end`, preserving leading status space but still line-based. `bounded_worker_changed_paths` turns errors into empty evidence (`merge.rs:301-302`).

**Evidence**
- `worktree.rs:359-364`: computes `base_commit` if `.git` file exists, then `:366-372` returns without `git branch --show-current` check.
- `worktree.rs:413-425`: `git diff --name-only` + `.map(str::trim)`.
- `merge.rs:301-302`: `changed_paths(...).unwrap_or_default()`.

**Concrete fix**
- Verify branch on reattach in `create_task` (return error if mismatch, as `ensure_worktree` does).
- Use `git status --porcelain=v2 -z` and `git diff --name-only -z`/`--name-status -z`, parse NUL-delimited raw paths, and reject/escape paths that don't round-trip as UTF-8.
- Surface `changed_paths` errors in evidence rather than silently empty.

---

### MG-23 (MEDIUM) — Remote integration state/cleanup remains incomplete beyond the caller-bundle loss

**Files/lines**
- `crates/vp-core/src/agent/service/merge/remote.rs:329-348`, `:350-376`
- `crates/vp-core/src/agent/service/merge/remote.rs:540-584`
- `crates/vp-core/src/agent/service/merge/remote.rs:828-862`
- `crates/vp-core/src/agent/service/merge/remote.rs:866-917`

**What breaks / impact**
- The remote Worker agent is created at `:350-376` before verification but not marked running; Cancelled/BudgetExceeded/Error verify branches (`:540-584`) clean worktree/ref but never update the agent status; only rejection (`:508`) sets failed.
- On integration failure (`:828-862`), imported ref/worktree are intentionally retained for retry, but if the operator abandons the entry there is no cleanup/sweep path for `verlinpark/<session>--remote-<import_id>` branches/worktrees or `refs/verlinpark/remote/...` refs. `prune_remote_refs_after_merge` failure only emits an event (`:869-898`, `:784-792`), leaving refs for manual cleanup.
- `cleanup_remote_import` swallows remove/prune failures in a spawned blocking task (`:900-917`) and does not record an audit event; callers cannot tell cleanup was partial.
- Remote `worker_spec.base_commit` is `imported.commit` (`:425`) while verify checks out commit as HEAD; prompt base-commit metadata is misleading.

**Evidence**
- `remote.rs:350-376` creates agent; `:540-584` branches call only `cleanup_remote_import` and emit failure/return, no `update_agent_status`.
- `remote.rs:900-917`: `let _ = spawn_blocking(... let _ = remove_remote_worktree... let _ = prune_import_refs...)`.
- `remote.rs:869-898`: prune failure returns warning only.

**Concrete fix**
- Centralize remote import lifecycle in a guard: update agent status on every verification exit; preserve explicit required artifacts on retryable failure and record cleanup failure events; add periodic orphan sweep for remote worktrees/branches/refs not referenced by non-terminal queue rows; align base metadata with actual checked-out commit.

---

### MG-24 (LOW) — Shared Git helpers rely on callers to validate branch/ref/path arguments

**Files/lines**
- `crates/vp-core/src/worktree.rs:494-505` (`merge_branch` raw branch)
- `crates/vp-core/src/worktree.rs:604-608` (`rebase_onto` raw `onto`)
- `crates/vp-core/src/worktree.rs:733-738` (`delete_branch`)
- `crates/vp-core/src/worktree.rs:723-730` (`remove_worktree`)
- `crates/vp-core/src/agent_workspace.rs:523-584`
- `crates/vp-core/src/agent/merge.rs:975-995`

**What breaks / impact**
Most agent/operator inputs are validated (commit hex at `worktree.rs:479-481`, task id at `:311-336`, remote branch at `remote_integration.rs:130-175`, workspace branch shape at `agent_workspace.rs:129-167`). However `merge_branch`, `rebase_onto`, and `delete_branch` pass branch/ref strings directly as Git argv without rejecting leading `-`/`--` option-like names or invalid ref characters; current callers use generated `verlinpark/...` names, but relying on every caller is fragile as new call sites appear. Commands use argv arrays (no shell interpolation), so shell injection was not found. `git_output` also does not use `--` where paths could be interpreted as options (worktree paths are `-C` argument values, generally safe; branch args are the main guard gap).

**Evidence**
- `worktree.rs:494-499`: `run_git(session_worktree, &["merge", "--no-ff", branch, "-m", message])`.
- `worktree.rs:604-608`: `run_git(worktree, &["rebase", onto])`.
- `worktree.rs:733-738`: `run_git(&root, &["branch", "-D", branch])`.

**Concrete fix**
- Add one shared `validate_git_ref` (Git check-ref-format rules, reject leading `-`, control chars, whitespace, `..`, etc.) and call it inside these helpers; use `--` before path arguments; add unit tests with option-like branch inputs.

---

### MG-25 (LOW) — Observability/error-handling inconsistencies and fragile string classification

**Files/lines**
- `crates/vp-core/src/agent/merge.rs:393-395`, `:459-461` (effect receipt failures logged only)
- `crates/vp-core/src/agent/merge.rs:401-462` (`record_integration_merge_effect` reads current HEAD)
- `crates/vp-core/src/agent/merge.rs:751-792`, `:1001-1025`, `:1338-1396` (best-effort status/event)
- `crates/vp-core/src/agent/merge.rs:1003-1005` (conflict substring)
- `crates/vp-core/src/worktree.rs:549-552` (fork conflict substring)
- `crates/vp-core/src/agent/merge.rs:546-550`, `:1550-1558`, `:1544`
- `crates/vp-core/src/agent/merge.rs:1449-1455`

**What breaks / impact**
- `record_worker_commit_effect` and `record_integration_merge_effect` log warnings and continue on failure (`merge.rs:393-395`, `459-461`). `record_integration_merge_effect` runs before the final `merged` status write (`:1337-1338`) and re-reads current `HEAD` (`:407-419`) rather than the merge commit; under concurrent state changes or DB errors, durable merge evidence can be missing/misidentified while the entry is marked merged.
- `emit_integrator_finished` logs failures (`:753-757`); some terminal `set_merge_entry_status` failures are ignored (`:1013`, `:1371`), leaving event/queue audit gaps under storage errors.
- Conflict vs failed classification uses `message.to_lowercase().contains("conflict")` (`merge.rs:1003-1005`) and `"CONFLICT"`/`"Automatic merge failed"` substring checks in `merge_fork_branch` (`worktree.rs:549-552`); messages mentioning “conflict” in paths/hooks can misclassify non-conflict failures as `conflict` and trigger auto-resolution/retry.
- Integration command context leaves `session_id`/`agent_id`/`task_id`/process supervisor `None` (`merge.rs:546-550`), so it is not auditable/supervised as session work; the 300s timeout is hardcoded (`:553-555`) and not tied to session budget.
- Verifier prompt focus uses `worker_spec.profile` (`merge.rs:1550-1558`) and `base_commit` copies worker base instead of verified commit (`:1544`), confusing guidance/evidence.
- `VerificationCheckout::drop` synchronous `remove_dir_all` (`:1451-1453`) can block Tokio worker threads and leak failed removals.

**Evidence**
- `merge.rs:393-395`, `:459-461`: `if let Err(error) = ... { tracing::warn!(...); }`.
- `merge.rs:407-419`: fresh `head_commit`; `:1337-1338` effect recorded before status merged.
- `merge.rs:1003-1005`: string conflict detection.
- `merge.rs:546-550`: context fields `None`.

**Concrete fix**
- Treat effect-receipt persistence as part of the critical section or record a typed `missing_effect_evidence` flag/quarantine; verify the receipt head equals the merge commit; propagate typed status/emit failures or reconcile deterministically.
- Replace substring conflict detection with structured Git conflict evidence (e.g., `git diff --name-only --diff-filter=U` + staged index unmerged entries / parsed exit diagnostics), and classify unknown failures as `failed`.
- Pass session/agent/task/process-supervisor context and session preemption/budget into the integration command; make timeout configurable/bounded.
- Make verifier prompt/focus based on the Verifier profile and verified commit; move checkout deletion to async blocking with bounded retries and a sweeper.

---

## 6. Cutting Corners, TODO/FIXME-Style Shortcuts, and Missing Tests

No literal `TODO`/`FIXME` comments were found in the reviewed production files, but the implementation contains several structural shortcuts and unverified assumptions that act like TODOs.

### 6.1 Structural shortcuts observed

1. **Operation locking split across two layers.** `AgentService::begin_operation` only touches an in-memory `runs: HashMap` (`agent/service_run/operations.rs:41-60`), while `Engine::commit_session`/`discard_session`/`land_session` bypass it and rely only on `Session.status` (`engine/merge.rs:100`, `130`, `222`). `resolve_merge` manually emulates an operation lock and status transition (`resolve.rs:40-55`, `91-95`) with the MG-2 clobber bug; `retry_merge` and `integrate_remote` do not persist status at all. There is no single state machine for “session has an active mutating operation.”
2. **No queue drainer / bounded queue lifecycle.** `queued` rows rely on the calling task to immediately call `process_merge_entry`; early errors strand them (MG-5). There is no retry attempt limit in `store.retry_merge_queue_entry` (`store/merge.rs:367-408`) and no periodic sweep for orphan queue rows, verify checkouts, remote refs/worktrees, or downloaded bundles.
3. **Git hardening inconsistent between modules.** `remote_integration::run_git` disables hooks/fsmonitor (`remote_integration.rs:256-267`), while `worktree.rs`, `engine/merge.rs`, and `agent_workspace.rs` do not (MG-3). `worktree.rs` has `abort_rebase` returning `()` ignoring failure (`:679-681`); `agent_workspace.rs:484` ignores `reset_hard` failure; `agent_workspace.rs:461`/`:485` use `head_commit(...).unwrap_or_default()`. These are deliberate “best effort” shortcuts in paths where rollback correctness is asserted.
4. **Filtered paths used for a security check.** `changed_paths` filters cache artifacts before `commit_worker` checks write scope and `commit_all` excludes them from staging (`worktree.rs:413-468`), creating the MG-6 bypass. Conflict resolution uses a different staging function without those exclusions (`worktree.rs:638-640`), so two staging paths disagree on what gets committed.
5. **Manual event/projection updates bypass `finish_task_and_emit`.** Setup failure and rollback call `record_scheduled_task_finish` directly without `plan_task.finished` (`execute.rs:411-424`, `delegation.rs:1296-1310`) even though `finish_task_and_emit` exists precisely to preserve event/projection consistency (`execute.rs:37-64`).
6. **Broad workspace release.** `rollback_batch_setup` releases all active session workspace bindings via `release_session_worker_workspace(..., None, ...)` (`delegation.rs:1229-1243`), not only those created in the failed batch.
7. **Validation permits ambiguous scopes/ids.** `normalize_scope` only strips `/**` and `/`; `validate_team_plan` accepts globs (`src/*`) but enforcement does not implement globbing (`validate.rs:173-184`, `agent.rs:3876-3893`). Coding tasks can have empty write scope (`validate.rs:113-132`), and task titles/descriptions have no equivalent authoritative-size guard in `validate_team_plan` (only acceptance items are checked at `validate.rs:156-164`).
8. **String matching for control flow.** Merge conflict classification uses substring search for `"conflict"` (`merge.rs:1003-1005`, `worktree.rs:549-552`); `integration_blocked_by_effect_unknown` checks a formatted report string prefix/substring (`plan/execute.rs:1267-1269`); `worker_report_reports_failure` checks lowercase English markers (`delegation.rs:872-884`). Localization/error-wording changes or user-controlled names/messages can change control flow.
9. **Broad `git add -A` differences.** Worker `commit_all` excludes cache paths (`worktree.rs:438-451`), `stage_all` does not (`worktree.rs:638-640`), and `commit_session` (`engine/merge.rs:143`) stages everything; no project policy defines generated/excluded behavior consistently across commit, conflict resolution, and session commit.
10. **Remote cleanup/rollback partiality.** `cleanup_remote_import` swallows all errors (`remote.rs:900-917`); remote prune after merge only emits a warning event (`remote.rs:869-898`); no sweep for abandoned remote worktrees/branches/refs.
11. **Hard-coded/omitted integration limits.** `run_integration_command` hardcodes 300s (`merge.rs:553-555`), passes `None` for identity/process context (`:546-550`), and caches failed results that can block subsequent merges (`:513-516`, `test_cache.rs` fingerprint issues MG-19).
12. **Best-effort evidence/warnings.** Effect receipt write failures (`merge.rs:393-395`, `:459-461`), integrator event emit failures (`:753-757`), cleanup failures, and memory persistence failures (`plan/memory.rs` warnings) are logged but do not mark the operation degraded or reconcile later.

### 6.2 Missing tests and concrete scenarios to add

Existing tests cover only a few merge paths:
- `agent/merge.rs:1967-2104`: cancel before integration and during a `sleep 5` integration command.
- `agent/tests.rs:2500-2729`: basic conflict retry, auto-resolution with a fake provider, remote import/reject/retry/policy/host validation, provenance replay.
- `agent/workspace` tests (`agent_workspace.rs:1106-1532`): Labour merge/rollback/land basics and replay.
- `worktree.rs:900-1175`: checkout isolation, task worktree creation, write-scope/cache/collision basics.

High-value tests to add:

1. **Parallel workspace-bound plan tasks (MG-1).**
   - Create a session with an active Worker identity/component workspace, submit a 2-task plan in the same department with disjoint scopes and a fake provider; run `execute_team_plan` (or scheduler batch). Assert each commit contains only its own task’s files, both tasks complete/merge, no scope violation from sibling files, no duplicate commit hash enqueued for both tasks, and both worktrees are clean after completion.
   - Same test via Leader/Manager `delegate_many` and via Worker `delegate` to Worker/Labour in workspace mode.
2. **Rollback ownership/fencing (MG-4).**
   - While `process_merge_entry_fenced` is blocked after `git merge` (e.g., integration command sleep), expire/steal the runtime lease and let a second owner merge another entry on top of the session branch. Release the first; assert stale owner does not call `reset --hard` over the second owner’s merge and records `lease_lost`/reconciliation evidence.
   - Simulate the blocking merge task panicking/cancelling after the lease is taken by another owner; assert no destructive reset.
3. **Git hooks/sandbox/environment (MG-3).**
   - Install `pre-commit`, `commit-msg`, `post-merge`, `pre-rebase` hooks in the project repo that create a sentinel outside the worktree and inspect env vars; run `commit_worker` (through plan Worker), `merge_commit`/Integrator, `session.commit`, and `session.land`. Assert hooks never execute, sentinel does not exist, and daemon env secrets are not visible to Git children (test via `env`-printing hook if hooks were invoked).
   - Add `.gitattributes`/config merge driver test if project config is considered untrusted.
4. **Queued-row stranding and drain (MG-5).**
   - Inject failure in `acquire_runtime_lease` / `ensure_custos_merge_allowed` / `set_merge_queue_verification` / `record_settled_effect` after enqueue; assert row is `failed`/`interrupted` (not `queued`) and retry succeeds; if drainer added, assert periodic processing resumes.
   - Assert `merge_queue.retry` of a stranded `queued` row behaves per policy.
5. **Write-scope enforcement (MG-6).**
   - Worker shell runs `git add -A && git commit` including `app/__pycache__/evil`/`docs/evil.pyc` outside scope; assert commit is rejected by scope check.
   - Two parallel tasks with `src/App.tsx`/`src/app.tsx` under case-insensitive FS semantics; assert validation rejects overlap or execution serializes.
   - Scope `src/*` glob test; symlink inside scope pointing to outside path; submodule pointer change; filename with spaces/non-ASCII; empty write scope coding task rejection/explicitness.
6. **Integration command postconditions (MG-7).**
   - Integration command that modifies a tracked file and exits 0: assert merge is not marked `merged` with dirty worktree (or state is restored/flagged).
   - Integration command that creates untracked file and exits 1: assert failure rollback removes/restores leftovers (no untracked file remains).
   - Integration command creates a commit during run and cancel arrives; assert rollback behavior according to ownership/fencing policy, no lost user commit.
   - Integration command times out/preempts; assert process group killed and typed failure/rollback.
7. **Session/Engine concurrency (MG-8).**
   - Start `retry_merge`/`integrate_remote` with paused verification; concurrently call `session.commit`, `session.land`, `session.discard`; assert rejection while operation active and persisted status reflects running/queued and restores correctly.
8. **Resolution safety (MG-9).**
   - Clean rebase with no conflict: assert no resolver LLM call is made.
   - Resolver creates untracked `secret.log`/`__pycache__/x` and edits unrelated file; assert only conflict resolutions enter commit or rejection occurs.
   - Conflict marker in >2MB text file/non-UTF-8 file; assert rejection (not auto-commit).
   - Resolver edits on a clean rebase left uncommitted; assert explicit failure/cleanup and no false success.
9. **Remote bundle cleanup/data loss (MG-10).**
   - Call `integrate_remote_bundle_file` and assert caller-supplied bundle path still exists after success/failure (or method explicitly copies/marks consumed).
   - Induce size/head/metadata/enqueue/effect failures; assert no temp bundle, orphan remote worktree/branch/ref/agent leftover; verifier cancellation updates agent status.
10. **Verifier isolation/role restrictions (MG-11/MG-12).**
    - Assert `remote_exec` and `process start` (durable) are not advertised/allowed for Verifier; `local_http` non-GET denied or classified.
    - Verifier shell creates untracked file and a chmod-000 directory; assert checkout cleanup succeeds/sweeps and untracked changes are visible to audit guard.
    - Verifier test modifies tracked file; assert rejection behavior documented (and test-generated snapshot handling if intended).
    - Insert `queued`/`conflict` row with `verifier_approved = NULL`; assert Integrator refuses to merge.
11. **CUSTOS land containment (MG-13).**
    - Set project CUSTOS safe mode/merge containment; call `Engine::land_session` and `land_agent_workspace`; assert typed `CUSTOS_*` error, default/component branch unchanged, no event/status mutation.
    - Under CUSTOS block, call `resolve_merge` and `integrate_remote`; assert no resolver provider call, helper download, or branch mutation before failure and queue row stays retryable.
12. **Crash recovery (MG-14).**
    - Create `interrupted` entry with `pre_merge_commit`; advance session branch with a manual commit while daemon “down”; restart recovery; assert recovery skips reset (or rejects) and preserves new commit, emitting recovery-skipped evidence.
    - Variant with untracked file present; assert no silent reset/leftover confusion.
13. **Event/projection consistency (MG-17).**
    - Force batch setup snapshot failure and assert `plan_task.finished` events exist matching projection, replay/repair has no drift; verify only new batch workspace bindings are released.
14. **Retention (MG-18).**
    - Session created long ago but active/updated now has worktree retained until activity age threshold; retried task branch with new commit after old merged row is not deleted when `delete_branches=true`.
15. **Abort semantics (MG-20/MG-21).**
    - Batch with one session-budget-exceeded task and one completed task; assert documented landing/no-landing behavior and terminal events for both.
    - `delegate_many` with cancelled + completed child; assert completed work not silently lost and projection statuses consistent.
16. **Retry/resolve state consistency (MG-15/MG-16).**
    - Verifier rejects after retry/resolve rebase; assert branch/HEAD/imported_ref/entry commit and verifier fields remain consistent/retryable.
    - Inject `reset --hard`/rebase-abort failure; assert explicit typed rollback-failed error and quarantine, not `merged:false` success.
17. **Integration cache (MG-19).**
    - Change tracked `vendor/x.js` between merges; assert integration command reruns (cache miss); change shell policy/env; assert key differs; failed cache behavior explicit.
18. **Argument/ref validation (MG-24) and error classification (MG-25).**
    - Option-like branch names rejected; error message containing “conflict” but not a merge conflict is classified failed not conflict; effect/status persistence failure marks evidence degraded/reconciled.

---

## 7. Production-Readiness Verdict

**Not production-ready for a long-running Agentic Development Environment.** The implementation has a solid happy-path skeleton and several strong safety ideas — exact-commit merges, SHA-verified remote bundles, lease/fencing around the merge critical section, workspace rollback verification, and meaningful unit/integration tests for basic conflict, retry, remote import, and workspace flows. However, this audit found **Critical/High issues in core execution safety and data integrity**:

1. **Parallel workspace-bound tasks are unsafe** and can cross-contaminate commits, fail with misleading scope violations, or enqueue duplicate commits (MG-1).
2. **Rollback ownership, queue-state handling, and crash recovery have data-loss/stuck-work paths** (MG-4, MG-5, MG-7, MG-8, MG-14).
3. **Execution isolation is incomplete**: local Git hooks run unsandboxed with daemon environment during merge/commit/rebase/land (MG-3), the Verifier role retains mutating/host-facing tools and cleanup gaps (MG-11), the Integrator does not enforce Verifier approval at the durable boundary (MG-12), and CUSTOS containment does not cover `session.land`/workspace land or early resolve/remote actions (MG-13).
4. **Write-scope enforcement has concrete bypasses** via cache-path filtering/clean-HEAD fallback, case-insensitive overlaps, globs, symlinks/submodules (MG-6).
5. **Conflict resolution and integration-command handling can commit unwanted files or leave corrupted worktrees** (MG-7, MG-9).
6. **Remote integration can delete caller-provided local bundles and leak downloaded bundles/worktrees/refs/agents** on failures (MG-10, MG-23).

Before claiming production readiness, the team should:
- fix MG-1 through MG-14 (Critical/High) and the medium correctness defects (especially MG-15–MG-22),
- introduce one cross-process/session operation state machine and one centralized, sandboxed/hook-free Git execution helper,
- make the Integrator fail closed on persisted Verifier approval and enforce CUSTOS containment in every merge/land path,
- add a bounded merge-queue drainer/reconciler and orphan cleanup sweeps,
- add the scenario tests listed in §6.2, particularly parallel workspace-bound tasks, rollback ownership, hooks, queued rows, write-scope bypasses, integration-command post-state, remote cleanup, Verifier isolation, land containment, and crash recovery.

Until these are addressed, long-running multi-Worker plan sessions and untrusted or hook-equipped repositories remain exposed to silent work loss, branch/worktree corruption, scope bypass, stuck queue rows, and unsandboxed code execution.



