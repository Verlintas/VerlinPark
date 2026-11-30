# ADR-0248 — CUSTOS L2b: stale task-claim release and covered projection repair

Status: Accepted (2026-11-30)

## Context

CUSTOS Advanced already has SELFTEST-01, the `RPR-01` expired runtime-lease
reclaim, and the cooperative `CTN-01`/`CTN-02` session pause/preempt paths
(ADR-0235, ADR-0247). The next L2 safe-repair actions are:

- `RPR-02` — release a stale task-queue claim whose owner is dead/expired;
- `RPR-04` — replay/repair covered projections when a session replay reports
  drift.

Both must remain explicit root-originated actions: verify the 2-of-3 intent,
sign a short-lived install-key attestation, and call only
`custos.action.apply`. They must not widen budgets, capacity, approvals,
write scope, source, Verifier/Integrator state, or sandbox policy.

## Decision

### Closed targets

`CustosActionTarget` gains one variant:

- `PlanTask(PlanTaskClaimTarget)` serialized as `kind: "plan_task_claim"`.
  It carries `session_id`, `plan_seq`, `task_id`, observed `status`
  (`running|claimed`), `attempts`, and optional `started_at`.

`RPR-04` reuses the existing `SessionTarget`. `RPR-02` accepts only a plan-task
target; `RPR-04` accepts only a session target. Target hashes use a distinct
`VP-CUSTOS-PLAN-TASK-TARGET-V1` domain and remain action-bound.

### RPR-02 preconditions

The daemon releases exactly one row only when all are true:

1. the session exists and is not `imported`;
2. the session is quiescent (`idle|failed|cancelled|landed|interrupted|draft`);
3. the stored row still matches the target's `plan_seq`, `task_id`, `status`,
   `attempts`, and `started_at`;
4. no agent with `running|waiting_input|active` owns that task;
5. no `session_runs` row for that task is `running`;
6. every unreleased runtime lease for the session has a parseable owner pid and
   that pid is not alive;
7. the claim is at least `STALE_TASK_CLAIM_SECS` (600s) old, measured from
   `started_at` (or `updated_at` when absent).

The row returns to `pending`; `attempts` is not reset. `plan_task.retried` and
`custos.action.applied` are appended with the row update and idempotency receipt
in one transaction. The event projection replays the task as `pending`.

### RPR-04 preconditions and result

The daemon requires the session to exist, not be `imported`, match an optional
`expected_status`, and be quiescent (`running|paused|waiting_input|queued|starting`
are refused). It then:

1. runs the existing `replay_session`;
2. if already consistent, records `projections_consistent` without mutating;
3. otherwise runs the existing `repair_session`, then replays again;
4. records `projections_repaired` only if the follow-up replay is consistent;
   otherwise records `postcondition_failed` and returns
   `CUSTOS_PROJECTION_REPAIR_INCOMPLETE`.

The action uses only the covered replay/repair path. It cannot rebuild an active
session or repair projections outside that set.

### Receipts and idempotency

`CustosActionReceipt` gains optional `target_kind` and `target_ref` fields.
Older receipts omit them and still deserialize. New receipts identify the exact
task/session target. `intent_id` remains the unique idempotency key; a replay
returns the stored receipt without a second mutation. A different target with
the same intent fails closed.

Typed codes added: `CUSTOS_TASK_CLAIM_MISSING`, `CUSTOS_TASK_CLAIM_LIVE`,
`CUSTOS_TASK_CLAIM_NOT_STALE`, `CUSTOS_PROJECTION_REPAIR_UNAVAILABLE`, and
`CUSTOS_PROJECTION_REPAIR_INCOMPLETE`.

## Limits

- RPR-02 is a same-host operational repair, not a distributed claim protocol.
  It relies on the recorded owner pid and quiescent session state.
- RPR-02 does not reset `attempts`, so a poisoned task still reaches its
  attempt cap and fails closed instead of retrying forever.
- RPR-02 does not dispatch the task; a scheduler tick, plan resume, or operator
  retry must pick it up through the normal path.
- RPR-04 is not a distributed lock. Two concurrent repairs of one session are
  not coordinated across processes; both use the existing replay/repair path
  and SQLite transactions, but operators should not run concurrent repairs.
- These actions do not implement RPR-03 (interrupted-run reattach), RPR-05
  (transient queue retry), RPR-06 (scratch cleanup), RPR-07 (supervised process
  restart), or any L3/L4 action.
- The daemon still verifies the install-key attestation and marker, not the
  2-of-3 quorum itself.

## Consequences

CUSTOS Advanced now has three executable repair actions (`RPR-01`, `RPR-02`,
`RPR-04`) plus two cooperative containment actions. The root executor catalog,
role signing allowlist, CLI target builder, daemon-client receipt check, and
charter action view include both new actions. Remaining L2/L3/L4 work is still
required for the full CUSTOS V1 scope; this ADR does not claim CUSTOS is
complete.
