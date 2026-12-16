# ADR-0298: Budget accounting, effective-cap, and rescue hardening

- **Status:** Accepted
- **Date:** 2026-12-16

## Context

The 2026-12-16 budget/governor/rescue audit (`docs/audits/2026-12-16-full-code-audit/06-budget-governor-rescue.md`)
found several correctness gaps in enforcement and accounting:

- `recovery_blocked_effect_unknown` was not gated on `unlimited`, so retained
  economic caps could stop an explicitly unlimited session.
- Local `SessionBudget` token/cost spend did not reconcile persisted spend from
  the session row, so calls made while unlimited or token-unbounded were
  invisible after a transition to a fixed limit.
- Fixed sessions computed soft/hard resource pressure from the hard cap rather
  than the enforced effective budget, and the contract/allocation/trade-off
  previews used the same hard-cap basis as the governor reserve.
- `pause_for_resource_block` ignored `consume_rescue_grant` returning
  `Ok(false)`, allowing two concurrent boundaries to proceed on one grant.
- Scope cost reservations ignored cache-read/cache-write prices.
- Fixed hard caps were not validated as ceilings, hard-cap-only fixed rows were
  not enforced at pre-flight, and `top_up_*` could lower a corrupt budget or
  overflow f64.
- Completion reserve math was duplicated between the governor and allocation
  preview; small edge gaps existed for exact-fit boundaries, cancelled
  dependencies, ratio overflow, pending `ask_user` attention, bottleneck
  tokens, malformed rescue receipts, and live lease clearing.

## Decision

1. **Unlimited contract:** `recovery_blocked_effect_unknown` is gated on
   `!unlimited`. Unlimited still keeps attention, readiness, risk, context,
   approvals, sandbox, Verifier, and Integrator gates.
2. **Persisted spend reconciliation:** `BudgetState` tracks persisted token/cost
   spend separately from local settled spend. `apply_status` reconciles
   `max(local, persisted)` from `SessionBudgetStatus`, so unlimited or
   token-unbounded runs cannot overspend after an operator switches to a fixed
   limit, and external/service usage records are visible at the next refresh.
   Local and persisted values are combined by `max` to avoid double-counting a
   call persisted just before its local reservation settles.
3. **Enforced cap basis:** Fixed sessions use `min(effective, hard)` (falling
   back to hard when only a cap is set) as the enforced cap everywhere:
   governor dimensions, contract view, allocation envelope/feasibility, and
   trade-off reserve pressure. Auto keeps the hard cap as the absolute ceiling
   managed by the Auto controller. `SessionBudget::apply_status` enforces the
   same independent hard ceiling so malformed legacy rows cannot overspend.
4. **Rescue one-shot:** a non-pausing boundary consumes the active grant; an
   `Ok(false)` consumption re-evaluates the governor instead of proceeding.
   Malformed newest `session.resource.rescue_used` receipts fail closed, and
   automatic rescue refuses sessions with unresolved blocked effects. Manual
   and automatic grants share the same process-wide lock.
5. **Scope cost pricing:** `ScopeRequest` carries cache-read/cache-write input
   prices and `BudgetRegistry` reserves all input at the highest valid
   input-side price, matching `SessionBudget::reserve_cost`.
6. **Store invariants:** fixed effective budgets may not exceed hard caps
   (`INVALID_BUDGET`); a hard-cap-only fixed configuration derives its effective
   budget from the cap. Fixed/Auto top-ups never lower a budget and f64 top-ups
   reject non-finite results.
7. **Shared reserve and boundaries:** allocation preview and trade-off pressure
   use the same capped `completion_reserve` helper as the governor. Exact-fit
   token/cost settlement and scope grants are admitted (exceeding is `>`), and
   a paid exact-fit response is preserved while the next call is blocked.
   `is_terminal_status` treats `cancelled` as satisfied for dependency/critical
   path/allocation views so a removed cancelled dependency is not an unknown
   task. `ratio_ceil`/`ratio_floor` use u128 arithmetic. Pending `ask_user`
   questions count as weight-2 attention (and are included in attention batch
   details), `by_risk[].weight` is populated, and allocation recommendations
   compare weighted interrupts against the cap. `resource_bottleneck` includes
   tokens. `BudgetRegistry::clear_session`/`clear_project` retain pools with
   live leases until those leases drop. `record_resource_decision` emits a
   clear transition when a previous defer/pause becomes `continue`.

## Consequences and limits

- `crates/vp-core/src/agent.rs` remains the owner of `SessionBudget`; the test
  module lives inline as `budget_accounting_hardening`.
- **Remaining body.rs call-site change for full cache-price wiring:** the
  runtime path still calls `PlanBudgetScope::requests` with only input/output
  prices. `budget.rs` in `crates/vp-core/src/agent/run_loop/body.rs` should
  call `plan_budget.requests_with_prices(&session.id, task_spent,
  department_spent, project_spent, prices.input, prices.output,
  prices.cache_read, prices.cache_write)` so a configured cache-write premium is
  reserved in live calls. The old `requests` method delegates with cache prices
  equal to the input price solely for compatibility until that call site is
  updated.
- Fixed wall-clock time is still enforced by the per-run preemption deadline
  and is not exposed as cumulative `elapsed_secs` in `SessionBudgetStatus`
  (audit BG-7); the rescue loop guard for fixed sessions still relies on the
  Auto progress tracker (audit BG-8). Those require cross-module progress/time
  plumbing and are left open rather than claimed solved.
- No commit/push; all changes are local.
