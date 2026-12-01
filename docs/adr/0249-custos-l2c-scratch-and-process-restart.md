# ADR-0249 — CUSTOS L2c: bounded scratch cleanup and supervised-process restart

Status: Accepted (2026-12-01)

## Context

CUSTOS Advanced L2a/L2b cover `RPR-01` (expired runtime lease), `RPR-02`
(stale plan-task claim), and `RPR-04` (covered projection repair). The next L2
safe repairs are:

- `RPR-06` — clean daemon-owned session scratch after it is stale;
- `RPR-07` — restart one supervised process only when the project policy
  explicitly allows boot restart.

Both must stay deterministic and bounded. They must not delete an arbitrary
path, signal an arbitrary process, reset a restart-attempt budget, override a
disabled policy, or bypass approvals, contracts, budgets, capacity, the
Verifier, or the Integrator.

## Decision

### RPR-06 — session scratch cleanup

`RPR-06` uses the existing `SessionTarget` (optional `expected_status`). It
requires:

1. the session exists, is not `imported`, and is terminal
   (`idle|failed|cancelled|landed|interrupted`);
2. no supervised process in `starting|running|restarting|unknown` still belongs
   to the session;
3. the daemon acquires the same `session:<id>` runtime lease used by session
   runs, so a concurrent start fails busy; the session is re-checked while the
   lease is held;
4. warm browser/computer helpers are stopped through
   `Engine::stop_session_computers` before their scratch is removed;
5. `data_dir/sandbox` is a regular directory (not a symlink), and
   `data_dir/sandbox/<session>` is a regular directory (not a symlink/file);
6. the directory mtime is at least `STALE_SCRATCH_SECS` (3,600s) old;
7. traversal is capped at 100,000 entries and 20 GiB, and symlinks are never
   followed.

If the directory is already absent, the action records `scratch_absent` with
zero bytes. Otherwise it removes exactly that directory, appends
`session.scratch.cleaned` with bounded byte/entry/age metadata, and records a
`custos.action.applied` receipt with postcondition `scratch_cleaned`. The
maintenance lease is released on every success/failure path and by `Drop`.

### RPR-07 — supervised-process restart

`RPR-07` uses a new `supervised_process` target:

```
session_id, process_id, state, command_hash
```

The daemon requires:

1. the session exists and is not `imported`;
2. the stored process row still matches `state` and `command_hash`;
3. the project `ProcessPolicy.restart_on_boot` is true; this path never
   overrides a disabled policy (unlike the operator-owned explicit retry);
4. the row is not `starting|running|restarting`;
5. an `unknown` row must have absent/reused identity evidence, not a live PID or
   partial evidence;
6. attempts are below `restart_max_attempts`; the path **does not reset** the
   counter;
7. scheduling goes through the existing bounded `schedule_boot_restart` path.

A scheduled restart records postcondition `restart_scheduled`; it does not
claim the process is already running again. If the bounded path blocks the
request, the action records `postcondition_failed` and returns
`CUSTOS_PROCESS_RESTART_BLOCKED`. The restart itself remains asynchronous and
subject to the supervisor's existing retry/backoff/blocked behavior.

### Receipts

A generic `record_custos_scoped_action` store path records already-applied
`RPR-06`/`RPR-07` actions with explicit `target_kind`/`target_ref`, idempotent
`intent_id`, and a `custos.action.applied` or
`custos.action.postcondition_failed` event in the same transaction. Replays
return the stored receipt without a second event.

## Limits

- `RPR-06` is same-host cleanup. It does not remove worktrees, source, Git
  metadata, or any path outside `data_dir/sandbox/<session>`.
- The mtime threshold is fixed; it is not project-configurable in this slice.
- A warm helper that is not tracked by `stop_session_computers` could still
  hold a file open during removal; the session lease and terminal-state check
  are the main barriers.
- `RPR-07` does not adopt or signal a live process. It never overrides
  `restart_on_boot`, never resets attempts, and never claims the process is
  running when only a restart was scheduled.
- `RPR-07` does not prove the new process will reach a healthy state; that is
  observed through normal process lifecycle events.
- The daemon still verifies the install-key attestation and marker, not the
  2-of-3 quorum itself.
- Remaining L2 (`RPR-03`, `RPR-05`) and L3/L4 work are still open.

## Consequences

CUSTOS Advanced now has five executable repair actions (`RPR-01`, `RPR-02`,
`RPR-04`, `RPR-06`, `RPR-07`) plus two cooperative containment actions. The
root executor catalog, role signing allowlist, CLI target builder, daemon-client
receipt check, and charter action view include both new actions. This does not
claim full CUSTOS V1 delivery.
