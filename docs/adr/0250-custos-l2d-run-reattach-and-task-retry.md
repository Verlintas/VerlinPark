# ADR-0250 — CUSTOS L2d: durable run reattach and transient task retry

Status: Accepted (2026-12-01)

## Context

CUSTOS Advanced L2a–L2c cover `RPR-01`, `RPR-02`, `RPR-04`, `RPR-06`, and
`RPR-07`. The last two L2 catalog actions are:

- `RPR-03` — reattach an interrupted top-level run after a daemon restart;
- `RPR-05` — retry a transient queue operation within its cap.

Both must use the existing durable-run resume and plan-retry paths. They must
not resume a cancelled run, reset an attempt budget, bypass the project policy,
or replay a provider stream.

## Decision

### RPR-03 — interrupted top-level run

A new `session_run` target carries `session_id`, `run_id`, observed `status`,
and `attempt`. The daemon requires:

1. the session exists, is not `imported`, and is not active
   (`running|paused|waiting_input|queued|starting`);
2. the project `SessionRunPolicy.auto_resume` is true;
3. the stored run belongs to the session, is top-level, is exactly
   `interrupted` at the target attempt, and was not explicitly
   `cancelled`/`superseded`/`preempted`;
4. no run for the session is currently `running`;
5. the existing `resume_session_run` preflight accepts the run, including
   provider/model compatibility, budget, worktree, max attempts, and max age.

The action passes the CUSTOS `intent_id` as the existing operation id, so a
crash between resume admission and receipt recording can replay the operation
receipt instead of starting a second resume. It records `run_resumed` only when
the normal path returns `resumed=true`. It never resumes a provider stream
mid-chunk, never creates a second run, and never bypasses the preflight.

### RPR-05 — transient plan-task retry

A new `plan_task_retry` target carries `session_id`, `plan_seq`, `task_id`,
observed `status`, and `attempts`. The daemon requires:

1. the session exists, is not `imported`, and is quiescent
   (`idle|failed|cancelled|draft`);
2. the project `OrchestrationPolicy.auto_retry_failed` is true and
   `max_attempts > 0`;
3. the stored task exactly matches the target plan revision/status/attempts;
4. the task is `interrupted`, or `failed` with a bounded transient marker in
   `last_error` (`provider`, `timeout`, `connection`, `temporary`, `rate limit`,
   `overloaded`, `stream`, `429`, `502`, `503`, `504`);
5. `attempts < max_attempts`;
6. the existing `retry_plan_task` path returns the same plan revision and
   `pending`.

The action does not reset attempts. It records `task_retry_queued`; the normal
scheduler/plan-resume path still decides when to dispatch. The transient marker
check is a deterministic heuristic, not a semantic failure classification.

### Receipts and root coverage

The generic scoped-action recorder accepts `RPR-03`/`RPR-05` with
`target_kind=session_run|plan_task_retry`, explicit `target_ref`, and the same
`intent_id` idempotency key. The root executor catalog, role signing allowlist,
CLI target builder, daemon-client receipt check, and charter action view include
both actions.

## Limits

- `RPR-03` requires project `auto_resume`; it does not act like the manual
  operator resume when the policy is off.
- `RPR-03` resumes only an `interrupted` top-level run. Task-scoped runs still
  use the plan-task retry path.
- `RPR-05` is a requeue, not a provider retry; the next dispatch still consumes
  the normal budget and passes the normal gates.
- The transient string check can false-positive on a failure message that
  mentions a network term. The retry remains bounded by the orchestration cap.
- The daemon still verifies the install-key attestation and marker, not the
  2-of-3 quorum itself.
- L3/L4, root-owned vault/anchor, and daemon-side quorum verification remain
  open. This ADR completes the L2 action catalog but not full CUSTOS V1.

## Consequences

CUSTOS Advanced now has seven executable repair actions (`RPR-01`–`RPR-07`)
plus two cooperative containment actions. The remaining CUSTOS work is L3
(process stop, GUI lease/input suspension, quarantine, safe mode), L4, and the
root/quorum hardening program.
