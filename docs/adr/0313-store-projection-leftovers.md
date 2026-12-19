# ADR-0313: Legacy projection preservation during repair

- Status: Accepted
- Date: 2026-12-20
- Scope: `crates/vp-core/src/engine/runs/repair.rs` (follow-up to ADR-0296/0301/0308)

## Context

The store repair path rebuilds projections from events. Legacy sessions may
still have projection-only rows for projection families that predate the event
stream or were written by older versions (questions, progress rounds, plan
tasks, steering, continuations, orchestration recovery, artifacts, test cache,
coordination notes, orchestration decisions, scaling decisions, and
recoveries). Replacing those tables with empty replay output silently deleted
legacy evidence.

## Decision

When a projection family is non-empty but the corresponding event family is
absent from the session log, repair leaves that projection family untouched
(`None` in `RepairPlan`). When events exist, repair restores the projection from
events as before. Event-family detection uses the actual event kinds
(`orchestration.decision`, `orchestration.recovery_*`, `coordination.*`,
`scaling.*`, etc.). A follow-up fix corrected the orchestration decision and
recovery kind predicates so event-backed projections are still rebuilt.

## Consequences

- Legacy projection-only evidence survives `session.repair`.
- Event-backed sessions remain fully replayable/repairable.
- This is conservative preservation, not event reconstruction: if an event
  family is absent, repair cannot validate projection contents. Malformed
  event payloads still fail closed as before.
- Tests cover the repaired projection families and the orchestration
  coordination/decision replay path.
