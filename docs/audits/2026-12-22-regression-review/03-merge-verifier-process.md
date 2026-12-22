# Regression review: merge queue, Verifier, worktrees, and process/shell paths

Reviewed committed changes in `a75f5bd6..f38902b9` only. The working tree was
not used as review input. Scope included the merge/Verifier/worktree/process/
shell/parallel files listed in the request and ADRs 0293, 0294, 0302, 0310,
0315, and 0322.

## 1. CRITICAL/HIGH

### RG-M1 — A stale Integrator can overwrite a newer owner’s non-terminal queue state

**Severity:** HIGH

**Evidence:** `crates/vp-core/src/agent/merge.rs:1564-1592` and the analogous
failure paths throughout `process_merge_entry_fenced` call `fail_merge_entry`
after a lease-loss or rollback decision. `fail_merge_entry` delegates to
`set_merge_entry_status`, while `crates/vp-core/src/agent/merge.rs:862-890`
only retries the status write. The store implementation at
`crates/vp-store/src/store/merge.rs:336-348` updates any row whose status is
not `merged`; it does not require the expected attempt, owner, prior status,
or integration lease generation.

The new fencing correctly prevents the stale owner from resetting Git when the
lease is lost, but it does not fence the subsequent durable status mutation.
The race is:

1. Integrator A merges and loses/does not renew its lease.
2. A new owner B acquires the integration lease and moves the same row to
   `merging` or `checking`.
3. A's lease-loss path calls `fail_merge_entry` and changes B's row to
   `failed`, because the SQL predicate only excludes `merged`.

This can cause a successfully progressing retry to be reported failed and can
trigger duplicate retry/reverification work. In the opposite ordering, A can
also overwrite a newer `checking` detail with a stale failure detail. The
Git-side fence is therefore incomplete through finish, despite ADR-0294's
rollback/ownership goal.

**Fix:** Make terminal/error settlement compare-and-set on the integration
attempt (and, ideally, a persisted lease-generation/owner token). At minimum,
carry the `attempt` and expected prior status into `update_merge_queue_entry`
and update only when the row still belongs to that attempt and is in the
caller's expected state. A stale owner should emit reconciliation evidence but
must not mutate a newer attempt.

**Regression test:** Start two Integrator tasks against one queue entry with a
controllable lease-expiry hook. Let A lose its lease, let B begin `merging`,
then release A's failure path. Assert that B's row remains `merging`/`checking`
and that no stale `merge_queue.updated` event changes it to `failed`. Repeat
with B already `merged` and verify the existing terminal guard remains intact.

### RG-M2 — Crash recovery can turn an unverified stop into `stopped`

**Severity:** HIGH

**Evidence:** ADR-0310 says a persisted stop intent must make crash-time
termination ambiguous and record `unknown` unless the matching signal is
observed. `crates/vp-core/src/process_supervisor.rs:978-989` correctly avoids
restart and reattaches a matching process after seeing the marker. However,
the reattach monitor at `crates/vp-core/src/process_supervisor.rs:2020-2034`
sets the row to `stopped` whenever the process disappears and a durable stop
intent exists; it does not verify that the process actually observed the
requested signal. A process that naturally exits after the marker was written
but before the signal was delivered is therefore recorded as operator-stopped.

This is especially plausible across a daemon crash between
`persist_stop_intent`/signaling and monitor settlement. The in-memory monitor
has the stronger check at `crates/vp-core/src/process_supervisor.rs:1927-1933`
(`status.signal() == intent`), but the crash/re-attach path does not preserve
that distinction. The result is false lifecycle/audit evidence and incorrect
downstream stop/restart decisions.

**Fix:** In the reattach `Evidence::Absent` branch, classify the row as
`unknown` when only a durable marker exists. Use `stopped` only if a persisted
terminal observation records the matching signal, or if the monitor itself
observed `status.signal() == requested_signal` before the crash. Remove the
marker only after that terminal evidence is persisted.

**Regression test:** Persist a TERM marker, do not signal the child, let the
child exit normally, instantiate a fresh supervisor, run `reconcile`, and let
the reattach monitor observe disappearance. Assert `state == "unknown"`, no
`PROCESS_STOPPED_EVENT`, and no restart. Add the matching-signal case and assert
`stopped` remains valid there.

### RG-M3 — Remote orphan sweeping can delete an active import before queue ownership exists

**Severity:** HIGH

**Evidence:** `crates/vp-core/src/engine/worktrees.rs:715-741` protects remote
refs and branches only by inspecting persisted remote merge-queue rows. The
remote integration flow creates/imports the ref before it creates the remote
worktree, runs Verifier, and enqueues the merge entry
(`crates/vp-core/src/agent/service/merge/remote.rs:315-374` and the subsequent
worktree/verification path). During that interval there is no queue row for the
sweeper to protect. `sweep_orphan_import_refs` then removes any unprotected
loose ref older than the threshold (`crates/vp-core/src/remote_integration.rs:1088-1145`),
and the remote worktree sweep has the same queue-row-based protection model.

With the default one-hour stale threshold this is a long-running verification
or blocked-provider race, not merely a theoretical startup issue. If the
operation exceeds the threshold, the sweeper can delete the imported ref or
remote worktree while the caller still intends to enqueue it, producing a
late, confusing import/verification failure. The new sweepers therefore lack
an active-operation fence even though ADR-0302 describes protection for
retryable queue rows.

**Fix:** Protect in-flight remote imports with a durable operation/lease row or
an event-backed import ownership record from ref creation through queue
enqueue/terminal cleanup. The sweeper should skip a matching active owner and
only reclaim artifacts after that ownership is released or expires. Do not use
mtime alone as the active-operation signal.

**Regression test:** Pause remote integration after `import_bundle` creates the
ref and before the queue row is inserted; age the ref/worktree past the sweep
threshold; run `sweep_remote_integration_orphans`; assert both remain. Release
the operation and assert the next sweep reclaims only the now-unowned artifact.

## 2. MEDIUM/LOW

### RG-M4 — Integrator does not use the daemon ProcessSupervisor as specified

**Severity:** MEDIUM (implementation/documentation mismatch; operational
impact is bounded)

ADR-0315 says merge-queue integration commands “carry the owning session,
agent, and task identifiers and use the daemon process supervisor.” The actual
path builds a `ToolContext` with `process_supervisor: Some(...)` at
`crates/vp-core/src/agent/merge.rs:591-611`, but directly invokes
`run_sandboxed_login_shell` at `crates/vp-core/src/agent/merge.rs:625-631`.
That helper runs an ordinary foreground shell; it does not create a durable
`supervised_processes` row, use supervisor output retention, or gain supervisor
reconciliation. The context fields provide attribution to shell/effect paths,
but do not make the process supervisor own the child.

The command still has a bounded 900-second timeout, process-group cleanup, and
persisted cancellation polling, so this is not a direct sandbox bypass. It does
mean a daemon crash during the command has no durable process handle and the
claimed process-supervisor lifecycle guarantees do not apply.

**Fix:** Either route the integration command through a dedicated bounded
foreground supervisor API that records and cleans a process row, or revise
ADR-0315 and related comments to state that Integrator commands use the normal
Seatbelt shell runner with process-group cleanup, not durable ProcessSupervisor
ownership. Add explicit attribution/effect tests for the chosen contract.

### RG-M5 — Parallel-batch cancellation assumes dropped tool futures stop all side effects

**Severity:** MEDIUM

`run_tool_with_token_deadline` drops the tool future on cancellation at
`crates/vp-core/src/agent/dispatch.rs:1633-1662`, and the batch handler then
calls `JoinSet::abort_all` at `crates/vp-core/src/agent/run_loop/body.rs:2746-2766`.
That is correct for cooperative async tools, but it is not a general guarantee
for tools that have already spawned blocking work or external child processes.
The cleanup records a cancelled result and settles the prepared effect/journal
rows, potentially while an underlying operation is still running. The current
parallel eligibility list includes tools such as `read_pdf`, `read_image`,
`read_document`, `archive_list`, and `media_info`
(`crates/vp-core/src/agent/dispatch.rs:1572-1603`); their implementations
should be audited for cancellation-safe subprocess/task ownership.

**Fix:** Require parallel-safe tools to expose cancellation-aware execution or
run blocking/external work behind a supervisor/abort handle that is awaited
before `finish_tool_call` records cancellation. If a tool cannot prove this,
remove it from the parallel-safe list. Add a test that cancels each subprocess-
backed parallel tool and verifies no child remains and no effect is settled
before the child exits.

### RG-M6 — Queue-drainer ownership is only in-memory until Integrator acquisition

**Severity:** LOW/MEDIUM

`reconcile_stale_merge_queue` snapshots leases and checks the local
`AgentService.runs` map at `crates/vp-core/src/agent/service/merge/retry.rs:30-68`,
then calls `retry_merge`. The local operation guard is in-memory
(`crates/vp-core/src/agent/service_run/operations.rs:41-53`), and the durable
integration lease is acquired later by `process_merge_entry`
(`crates/vp-core/src/agent/merge.rs:796-830`). In a multi-daemon or concurrent
reconciliation scenario, two callers can both rebase/verify the same queued
entry before the later compare-and-set retry/merge transition rejects one.
The repository is primarily same-daemon, but the new cross-session sweeper
claims a durable reconciliation role without a durable claim at the start.

**Fix:** Add an atomic store claim for stale queue reconciliation (owner,
attempt, expiry) before rebase/Verifier work, or acquire a durable operation
lease before doing any mutable retry preparation. Test two concurrent drainers
and assert only one performs rebase/verification.

## 3. Test weaknesses/docs mismatch

- The added merge tests cover lease-aware rollback and integration-command
  cleanup, but do not exercise a stale owner attempting a queue status write
  after a replacement owner has started the same entry. The SQL update at
  `crates/vp-store/src/store/merge.rs:336-348` needs a concurrency test, not
  only a Git rollback test.
- Process tests cover explicit stop and identity evidence, but the crash path
  needs a natural-exit-after-stop-marker case. The reattach branch at
  `process_supervisor.rs:2020-2034` is not equivalent to the monitor branch
  at `1927-1933` and should have separate assertions for `unknown` versus
  `stopped`.
- Remote cleanup tests cover stale orphan artifacts, packed/ambiguous refs,
  and retryable-row protection, but not an active import between ref creation
  and queue insertion. A test hook around that boundary is needed to validate
  sweep races.
- ADR-0315's “use the daemon process supervisor” wording does not match the
  direct `run_sandboxed_login_shell` call. The report should be corrected or
  the implementation should be changed so release/readiness claims are not
  overstated.
- ADR-0294 still describes the single-delegate workspace lifecycle as outside
  ownership, while the committed `tool_calls.rs` now holds the workspace lock
  through `finish_worker` (`crates/vp-core/src/agent/run_loop/tool_calls.rs:1836-1849`).
  This is a stale ADR statement rather than a code defect, but it makes the
  remediation boundary and regression coverage harder to audit.
- The process output-cap design explicitly permits best-effort rotation races
  (ADR-0310). Tests should assert the kernel ceiling and terminal state, not
  exact retained-byte behavior under concurrent writers.

## 4. Verdict

**Verdict: NOT READY for an unqualified merge/verifier/process remediation
closure.**

The committed changes materially improve hook isolation, committed-diff scope
checking, Verifier detached-checkout cleanup, rollback HEAD fencing, queue
draining, process output bounds, and shell cancellation. However, RG-M1 is a
durable correctness race in the queue state machine, RG-M2 produces false stop
evidence after daemon restart, and RG-M3 leaves active remote imports exposed
to the new orphan sweeper. These should be fixed and regression-tested before
claiming the corresponding audit remediation is closed. RG-M4 should also be
resolved or explicitly documented before relying on the stated Integrator
process-supervisor guarantees.
