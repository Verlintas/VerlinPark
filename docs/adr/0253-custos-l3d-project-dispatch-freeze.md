# ADR-0253 — CUSTOS L3d: project dispatch freeze

Status: Accepted (2026-12-01)

## Context

`CTN-06` must block new dispatch/admission for one project after an integrity
problem. This is broader than a merge gate: it must stop new prompts, run
resume, scheduler/plan/intake/program/continuation dispatch, and tools that
start another agent. It must also be explicit and reversible after a health
check.

## Decision

### Storage

Add `custos_project_containments`:

- `id`, `project_id`, `reason`, `status` (`active|cleared`), `intent_id`,
  `created_at`, `cleared_at`;
- one active row per project via a partial unique index;
- set/clear are project-scoped operational SQLite state.

`CTN-06` uses a `project_dispatch` target (`project_id`). It uses the same
install-key attestation and stores a project-scoped receipt with an empty
session id and `target_kind=project_dispatch`; it emits no session event.

### Enforcement

`CustosGuard::ensure_dispatch_allowed(store, project_id)` reads the active
project row and returns a typed `CUSTOS_PROJECT_DISPATCH_FROZEN` gate error. It
is called:

- at the start of `ensure_project_allowed` and `ensure_all_allowed`, covering
  scheduler, intake, program, continuation, plan-run, delegation/scout, and
  plan-tool admissions;
- in `AgentService::start_inner` before a new prompt run;
- in `resume_run_inner` before a durable run resume.

The check is independent of tier/policy: an Advanced marker or Observer
acknowledgement cannot bypass it. Existing running work is not killed; the
freeze blocks new admission. Merge containment remains separate.

### Operator clear

`custos.project_containment.list` / `.clear` RPCs and
`vp custos-project-containments` /
`vp custos-project-containment-clear --project ... --yes` provide bounded
inspection and explicit clearing after a health check. Clear requires
`confirm: true` and never happens automatically.

## Limits

- The freeze is same-host SQLite, not a distributed admission fence.
- Existing in-flight runs continue until their normal turn/tool boundary; the
  freeze does not preempt them (CTN-01/02/03 handle containment).
- The project containment row is operational state, not rebuilt by
  `db-rebuild` or bundle import in this slice.
- Merge enqueue/integration is not separately blocked by CTN-06; use CTN-04/05
  for merge containment.
- Safe mode, L4, root-owned vault/anchor, and independent quorum verification
  remain open.

## Consequences

CUSTOS now has a project-wide admission stop. The remaining L3 item is safe
mode; L4 and root/quorum hardening remain a separate program.
