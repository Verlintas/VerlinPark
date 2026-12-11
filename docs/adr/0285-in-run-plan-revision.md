# ADR-0285: Bounded in-run plan revision

- Status: Accepted
- Date: 2026-12-12

## Context

V1 plan task changes previously required quiescence: `team_plan.revise`,
`team_plan.task_edit`, and revision restore call `ensure_session_quiescent`.
`plan_fanout` covers explicit template expansion, but a Leader that discovers a
follow-up during a live run cannot add a bounded task without stopping the run
and asking the operator.

## Decision

Add a Leader-only `revise_team_plan` tool and
`Engine::append_plan_tasks_in_run`:

- Input: 1–5 new `PlanTask` rows, a 1–500 character reason, optional
  `expected_revision`.
- The tool is HostState-approved, like `plan_fanout`; it never runs
  automatically.
- New task ids must be new and unique. Each task must declare a non-empty write
  scope; normalized scopes must not overlap any **non-terminal** plan task
  (completed/failed/cancelled/skipped are ignored). `validate_team_plan`
  enforces department/profile/kind/dependency/DAG and the 100-task cap.
- Fan-out metadata (`parent_task_id`, `fanout_key`, `fanout_join_for`) is
  rejected here; use `plan_fanout`.
- Existing tasks are never rewritten or removed. The engine appends tasks,
  pins a runtime snapshot, writes one `team_plan.revised` event with
  `author=leader`, updates the scheduler projection, and returns the revision.
- No quiescence check. The session may be running; the new tasks enter the
  normal scheduler/Worker/Verifier/Integrator path and do not interrupt active
  tasks.
- No budget, capacity, approval, contract, sandbox, Verifier, or Integrator
  gate is bypassed. A new task can remain pending/blocked when budget or
  capacity is unavailable.
- The Leader bundle target rises to 53 tools; the read-only orchestrator bundle
  is unchanged (44) and Manager filters the tool out.

## Limits

- The tool only appends. Editing/removing/reordering existing tasks still
  requires an explicit operator revision while quiescent.
- Scope overlap is a normalized path/glob check, not a semantic conflict
  proof; active tasks can still conflict at merge time and go through the
  normal Integrator/conflict path.
- A revision can be rejected by a stale `expected_revision` or a concurrent
  compare-and-set.
- New tasks do not create budget or capacity and cannot revive a terminal
  session.
- Same-host SQLite compare-and-set, not a distributed plan lock.

## Verification

- Engine tests: append while the session is running; existing task unchanged;
  revision 2; `team_plan.revised` author `leader`; stale revision, overlapping
  scope, and duplicate id rejected.
- Tool parser tests: 1–5 tasks, reason bounds, expected revision, fan-out
  metadata rejected.
- Bundle/role matrix tests: Leader-only membership, Manager/orchestrator
  exclusion, target 53.
- Full workspace and Swift counts are recorded in the next preflight.
