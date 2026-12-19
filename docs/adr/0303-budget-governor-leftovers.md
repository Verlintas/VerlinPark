# ADR-0303: Budget governor and rescue leftovers

- **Status:** Accepted
- **Date:** 2026-12-17

## Context

ADR-0298 closed the critical/high budget-accounting findings, but several
medium/low items from the 2026-12-16 audit
(`docs/audits/2026-12-16-full-code-audit/06-budget-governor-rescue.md`)
remained open: fixed wall-clock time was invisible to the resource governor,
fixed rescue eligibility ignored fixed-session looping, the critical-path
completion reserve had asymmetric cost/time handling and a dead `plan` probe,
dispatch reported `readiness_blocked` instead of the effect-pressure reason,
manual rescue validation was not serialized with state metadata, and
`record_resource_decision` dedup could race.

## Decision

1. **Fixed active wall-clock (BG-7):** fixed sessions use the legacy per-run
   window. The resource/allocation/rescue/trade-off views now apply the active
   run's durable `run_checkpoints` `RunBudgetSnapshot.elapsed_secs` through
   `auto_budget::apply_reported_elapsed`, recomputing `remaining_secs` and the
   forecast window. Checkpoints are taken by the run-local clock at each safe
   turn boundary, so operator pause intervals are excluded. Only a currently
   `running` top-level (or fallback running) run contributes; completed runs do
   not leak a stale clock into the next run. `load_session_budget` now seeds
   cumulative elapsed only in Auto mode, so retained Auto state cannot become a
   fixed-session elapsed baseline. The base `Engine::session_budget` store read
   remains mode/state data; the runtime surfaces use the run-clock helper.
2. **Fixed looping rescue guard (BG-8):** rescue eligibility derives
   no-progress evidence for every budget mode from persisted Auto state,
   bounded `session_stalls` observations/`plan_task_progress` stall counts, and
   a bounded event scan (`agent.turn_finished` turns classified with the
   existing deterministic `ProgressTracker`). Fixed looping work is rejected as
   `looping` for manual and automatic rescue, while a later checkpoint/commit
   progress event resets the turn window and restores eligibility.
3. **Critical-path reserve symmetry (BG-10):** token and cost p90 overrides are
   computed over the same pending critical-path task set (running tasks
   excluded) with independent completeness flags; a missing token or cost
   estimate leaves that dimension proportional. Per-task cost p90 estimates come
   from a bounded allocation helper sharing the allocation estimate rules. The
   unused `CompletionReserveOverride.time_secs`/`time_reserve_override` fields
   are removed: time uses the proportional completion reserve honestly (no p90
   time estimator exists), and the dead `let _ = plan` probe is gone.
4. **Dispatch effect-pressure reason (BG-12):** the shared governor action
   ladder preserves attention/hard-cap precedence, then checks the effect-pressure
   rule before `readiness_blocked`, so dispatch and turn phases both return
   `recovery_blocked_effect_unknown` for an effect-blocked session under actual
   economic pressure. An already exhausted hard cap still reports
   `resource_cap_*`; an effect-blocked session without budget pressure still
   defers at dispatch on `readiness_blocked`; unlimited still bypasses the
   economic rule.
5. **Rescue revalidation (BG-18):** `grant_rescue` holds `rescue_lock`, checks
   for an active grant, then freshly reads the session, budget/run-clock,
   readiness, and no-progress evidence under the same lock and builds the grant
   from that snapshot immediately before append. Concurrent manual grants
   serialize to one active grant; the existing malformed receipt fail-closed
   behavior remains.
6. **Decision dedup serialization (BG-20):** `record_resource_decision` now
   takes a process-wide async lock around its read-check-append sequence, so
   concurrent identical deferrals append at most one event in this daemon. A
   prior defer/pause followed by `continue` still writes one explicit clear
   event, and repeated continues remain event-free.
7. The remaining BG lows already fixed by ADR-0298 (u128 ratio math, top-up
   finiteness/monotonicity, attention questions/weights, exact-fit boundaries,
   clear pools with leases, bottleneck tokens) are unchanged and covered by
   their existing tests.

## Consequences and limits

- Fixed elapsed time is visible on governor/resource/allocation/rescue/trade-off
  views and can trigger `completion_reserve_time`; the standalone
  `session_budget` RPC still returns the store status without the run-clock
  overlay unless a caller uses the runtime helpers. The run clock overlay is
  same-daemon/run-journal based, not a cross-host clock.
- Time completion reserve remains proportional; only cost/token have critical
  path p90 overrides. The cost p90 helper repeats bounded allocation reads only
  when the proportional reserve is already under pressure.
- No-progress event derivation is bounded to the newest 5,000 events; scan
  failure degrades to persisted Auto state and stall evidence rather than
  inventing progress.
- `record_resource_decision` lock is same-daemon only, matching the existing
  single-daemon SQLite coordination model; no cross-host atomic event append is
  claimed.
- No commit/push; all changes are local to this workspace.
