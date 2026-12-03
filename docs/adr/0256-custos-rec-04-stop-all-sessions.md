# ADR-0256 — CUSTOS `REC-04` cooperative stop-all-sessions

Status: Accepted (2026-12-03)

## Context

The CUSTOS charter lists `REC-04` as an L4 recovery action for an unsafe state
with no safe path: stop all known sessions, then require an explicit restart.
The existing L3a session actions (`CTN-01` pause, `CTN-02` preempt) and the
durable-run cancel path are cooperative and already event-backed. `REC-04` must
reuse those paths rather than signal processes or write session state directly.

## Decision

### Target and routing

`REC-04` accepts the same empty `daemon` target as daemon-scoped `REC-03`. The
root executor verifies the 2-of-3 intent, commits the canonical target hash, and
publishes a short-lived install-key attestation. The daemon verifies the
attestation and routes only `CustosActionTarget::Daemon(_)` to the new handler.

### Apply

1. Look up an existing receipt by `intent_id`; a matching `REC-04` daemon
   receipt replays without touching sessions. A receipt for another action,
   target, or scope fails closed.
2. List sessions in `running`, `paused`, or `waiting_input` state. A `queued`
   session has no live run control and is not directly cancelable through this
   path; daemon `REC-03` prevents it from being admitted.
3. For each session, call the normal `AgentService::preempt` path. If the run
   has no preempt token or is not cancellable, call the existing
   `cancel_session_run` path as a fallback.
4. Record one daemon-scoped receipt with an empty session id,
   `target_kind=daemon`, `target_ref=daemon`, status `requested`, and
   postcondition `sessions_stop_requested`.
5. If at least one live session exists and none accepted a preemption or cancel
   request, record `postcondition_failed` and return
   `CUSTOS_POSTCONDITION_FAILED`. The receipt remains the idempotency record, so
   a retry needs a fresh intent.

`REC-04` does not use a global sweep, a raw PID, SIGKILL, or a direct session
status write. Every preemption emits the existing `session.preempt_requested`
event and the run loop performs bounded cleanup before terminating.

### Replay and audit

The daemon receipt is stored in `custos_action_receipts` with
`session_id=''`; root verification accepts only the `REC-04` catalog id,
`daemon` target fields, and the `sessions_stop_requested` postcondition. Root
audit records the signed intent and the daemon response. `custos-action` output
is the same receipt shape used by the other scoped actions.

## Limits

- Cooperative: an in-flight provider stream, tool call, or remote operation is
  asked to stop at its next boundary; it is not killed. The final session state
  may be `cancelled`, `interrupted`, `failed`, or idle depending on where the
  run was.
- The action does not itself prevent new dispatch and does not cancel a
  `queued` session that has no live run control. Pair it with daemon `REC-03`
  (or project `CTN-06`) when the operator needs a persistent fence until an
  explicit restart/clear.
- No cross-host stop, no distributed fence, no process signaling, and no
  rollback of side effects already performed.
- `REC-04` is test-covered but not VM-drilled; the CUSTOS ring has not been
  installed on a primary machine.

## Consequences

CUSTOS now has a bounded, auditable way to ask every locally live session to
stop through the same cooperative controls an operator uses, without adding a
new kill primitive. A persistent stop gate remains an explicit follow-up.
