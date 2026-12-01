# ADR-0251 — CUSTOS L3b: supervised-process stop and expired-GUI-lease release

Status: Accepted (2026-12-01)

## Context

CUSTOS Advanced L3a added cooperative `CTN-01` pause and `CTN-02` preempt.
The next containment actions are:

- `CTN-03` — stop one known supervised process group;
- `CTN-07` — release one expired GUI lease.

Both must use the existing supervisor/GUI-lease paths. CUSTOS must never signal
an arbitrary PID, release a live GUI lease, or bypass the existing
identity/lease checks.

## Decision

### CTN-03 — supervised process stop

`CTN-03` reuses the `supervised_process` target (`session_id`, `process_id`,
observed `state`, `command_hash`). It requires:

1. the session exists and is not `imported`;
2. the stored process row still matches `state` and `command_hash`;
3. the row is not already terminal (`exited|stopped|lost|blocked`);
4. the existing `ProcessSupervisor::stop` path verifies `child_owned` or full
   PID/start-time/nonce/command-hash identity before signaling;
5. the stop uses `TERM`, a bounded 3s grace, then the existing `KILL`
   escalation; no arbitrary PID or non-supervised process is accepted.

The action records `process_stopped` only after the supervisor reports a
terminal state. A missing/changed target fails with
`CUSTOS_PROCESS_STOP_MISSING`; an identity/signal failure fails with
`CUSTOS_PROCESS_STOP_FAILED`. The process supervisor remains the only component
that signals; the CUSTOS bridge does not call `kill` directly.

### CTN-07 — expired GUI lease release

A new `gui_lease` target carries `lease_id`, `generation`, `surface`,
`session_id`, and observed `expires_at`. The daemon requires:

1. the session exists and is not `imported`;
2. the stored lease exactly matches the target generation/surface/session/
   expiry;
3. the observed expiry is not in the future; a live lease is refused with
   `CUSTOS_GUI_LEASE_LIVE`;
4. `Engine::gui_end_session` clears the in-memory coordinator holder if it
   matches, and `Engine::release_computer_lease` deletes the SQLite row and
   appends the normal `computer.lease.released` event;
5. the lease is gone after the call; otherwise the action fails with
   `CUSTOS_GUI_LEASE_RELEASE_FAILED`.

The action never releases an unexpired lease and never grants GUI authority.

### Receipts and root coverage

The generic scoped-action recorder accepts `CTN-03`/`CTN-07` with
`target_kind=supervised_process|gui_lease`, explicit `target_ref`, and the same
`intent_id` idempotency key. The root executor catalog, role signing allowlist,
CLI target builder, daemon-client receipt check, and charter action view include
both actions.

## Limits

- `CTN-03` still uses the macOS process-group signal path; it is not a
  cross-host or container kill.
- The supervisor's identity evidence is the barrier. A reused PID or partial
  evidence fails closed.
- `CTN-07` is a stale-row repair, not input suspension or a general GUI
  authority grant.
- The daemon still verifies the install-key attestation and marker, not the
  2-of-3 quorum itself.
- Remaining L3 (`CTN-04` worktree quarantine, `CTN-05` merge-entry quarantine,
  `CTN-06` dispatch freeze, safe mode) and L4/root hardening remain open.

## Consequences

CUSTOS Advanced now has seven L2 repairs, two cooperative containment actions,
and two hard containment actions. The next L3 work is persistent quarantine
state and dispatch/safe-mode gates, which need new enforcement points rather
than another wrapper around an existing operator path.
