# Full Code Audit — Budgets, Resource Governor, Accounting, and Rescue

- **Date:** 2026-12-16
- **Repository:** `/Users/apple/orca/projects/VerlinPark`
- **Audit slice:** Budget accounting, resource governor, critical-path/multi-path budget governor, completion reserve, and rescue.
- **Report ID:** `2026-12-16-full-code-audit / 06-budget-governor-rescue`
- **Mode:** Read-only production code audit (no source, test, config, or other repository changes; this report is the only artifact written).

## Scope

Primary files audited line-by-line:

- `crates/vp-core/src/budget.rs`
- `crates/vp-core/src/auto_budget.rs`
- `crates/vp-core/src/critical_path.rs`
- `crates/vp-core/src/budget_governor.rs` and `crates/vp-core/src/budget_governor/tests.rs`
- `crates/vp-core/src/multi_path.rs`
- `crates/vp-core/src/engine/resources.rs` and `crates/vp-core/src/engine/resources/tests.rs`
- `crates/vp-core/src/engine/rescue.rs`
- Related runtime/accounting paths:
  - `crates/vp-core/src/agent.rs` (`SessionBudget`, `pause_for_resource_block`, `PlanBudgetScope`, `usage_cost`, role prices)
  - `crates/vp-core/src/agent/run_loop/body.rs`, `run_loop/agent.rs`, `run_loop/entry.rs`, `run_loop/governor.rs`, `run_loop/plan_resume.rs`
  - `crates/vp-core/src/agent/plan/execute.rs`
  - `crates/vp-core/src/agent/service_run/plan_run.rs`
  - `crates/vp-core/src/engine/auto_budget.rs`, `engine/usage.rs`, `engine/effects.rs`, `engine/allocation.rs`, `engine/envelope*` callers
  - `crates/vp-store/src/store/auto_budget.rs`, `store/usage.rs`, `store/sessions.rs`
  - `crates/vp-protocol/src/types.rs` (`BudgetMode`, `AutoBudgetCaps`, `AutoBudgetPolicy`, `SessionBudgetStatus`, `ResourceSnapshot`, `ResourceDimension`, `ResourceAttention`, `RunContractOverride`, `ProjectRunPolicy`, `CriticalPathPolicy`)
- Related design documentation: `docs/adr/0289-recovery-effect-budget-pause.md`, `docs/V1_READINESS_LEDGER.md`, `docs/PROGRESS.md` references to V1-D05.

## Method

1. Traced budget lifecycle end-to-end: persisted session/auto-budget row -> `SessionBudgetStatus` -> run-local `SessionBudget` -> provider pre-flight -> reservation -> provider usage settlement -> ledger/event persistence -> governor decision.
2. Traced both resource governor phases (`dispatch` and `turn`) through `resource_governor_turn_decision`, `session_resources`, `run_contract_view`, `resource_governor_action`, and `pause_for_resource_block`.
3. Traced critical-path/multi-path governor math, scheduler admission, and event/hash determinism.
4. Traced rescue grant lifecycle: preview -> manual/automatic grant -> active-grant derivation -> one-shot consumption -> turn-boundary pause integration.
5. Analysed concurrency, race, overflow, mode-transition, unlimited, hard-cap/effective-cap, and estimate-vs-actual accounting behavior.
6. Compared tests and documentation claims against actual code paths.

---

## Strengths Acknowledged

The deterministic policy and planning layers are thoughtfully designed and substantially better tested than typical budget code:

- **Pure deterministic decision layers.** `critical_path.rs`, `budget_governor.rs`, and `multi_path.rs` are pure, clock-free, I/O-free functions with explicit input hashes and deterministic tie-breaking (`critical_path.rs:42-54`, `:168-343`; `budget_governor.rs:415-808`; `multi_path.rs:256-430`). This makes admission decisions replayable and explainable.
- **Fail-closed DAG validation.** Oversized task/edge counts, duplicate ids, unknown dependencies, self-dependencies, and cycles produce stable typed codes (`BUDGET_PATH_*`) rather than silent truncation (`critical_path.rs:9-26`, `:56-128`, `:171-291`).
- **Good multi-path allocation foundation.** Bounded enumeration (`MAX_ENUMERATED_PATHS = 4_096`), weekday-independent deterministic sorting, per-department floors, integer water-filling with demand caps and largest-remainder leftovers, and explicit truncation reporting are implemented and tested (`multi_path.rs:29-47`, `:441-784`, tests at `:997-2051`).
- **Reservation registry designed against concurrent overshoot at scope level.** `BudgetRegistry` holds short-lived reservations under one mutex across task/department/project pools and resolves all pools atomically (`budget.rs:128-166`, `:188-349`). Concurrency tests cover shared department budgets and atomic task+department grants (`budget.rs:464-498`, `:516-563`).
- **Governor gate cannot widen a hard budget.** `GovernorGate::available_output` only rejects or lowers granted output; critical tasks bypass the reserve but not hard limits (`budget.rs:56-101`, `:188-349`; tests `:565-677`).
- **Rescue UX and safety intent are clear.** Rescue requires explicit confirmation, is event-backed, has bounded text, derives expiry/consumption from events, excludes dirty/blocked/imported/auto/unlimited/no-headroom sessions, and never bypasses Verifier/Integrator (`rescue.rs:18-26`, `:80-295`, `:395-466`; tests `:763-1563`).
- **Good test volume in pure modules.** `budget_governor/tests.rs` has extensive single/multi-mode coverage; `multi_path.rs` covers water-fill invariants, deterministic hashes, caps, floors, starvation, truncation; `critical_path.rs` covers DAG validation, tie-breaks, hashes, cancellation, and weight caps.
- **Explicit unlimited/bypass documentation.** The stated invariant is that unlimited bypasses economic gates but keeps attention/readiness/risk/context/approvals/verification (`agent.rs:1065-1072`, `resources.rs:1421-1424`), which is the right product model even though the new rule currently violates it in one path (BG-1).
- **Event-backed auditability.** Resource decisions, rescue grants/use receipts, budget updates, auto extensions, and usage entries are persisted as events/rows with atomic projections (`store/auto_budget.rs:234-443`, `:558-763`; `store/usage.rs:137-259`).

---

## Findings by Severity

### CRITICAL

No CRITICAL findings identified. The highest-impact defects are financial/budget-enforcement correctness and one-shot rescue race bugs, below.

---

### HIGH

#### BG-1 — New `recovery_blocked_effect_unknown` rule bypasses `unlimited` mode

- **Severity:** HIGH
- **Files / lines:** `crates/vp-core/src/engine/resources.rs:1436-1459`, `:1460-1514`, `:1521-1527`; `crates/vp-core/src/engine/resources/tests.rs:706-776`
- **Title:** `effects_block_budget_pressure` is not gated on `!unlimited`, so retained economic caps can stop an explicitly unlimited session.

**Impact**

An `unlimited` session that still has retained token/cost/time budgets and an unresolved effect receipt can be deferred with `recovery_blocked_effect_unknown` once retained usage crosses 80% of a retained cap. That contradicts the documented unlimited contract (economic gates bypassed; attention/readiness/risk/context/approvals still apply). The pause loop re-evaluates the same decision on resume (`crates/vp-core/src/agent.rs:1102-1196`), so the session remains parked until an operator resolves the effect outside the agent flow.

**Evidence**

- `resource_governor_action` skips hard-cap checks for money/time/tokens when `unlimited` is true (`resources.rs:1440-1449`), skips completion reserve entirely (`resources.rs:1460-1505`), and skips economic soft-warnings (`resources.rs:1506-1514`).
- The new effects rule sits between the hard-cap loop and completion-reserve loop and does **not** check `inputs.unlimited`:
  - `resources.rs:1454-1459`: `if inputs.effects_blocked && effects_block_budget_pressure(inputs.dimensions) { return ("defer", "recovery_blocked_effect_unknown"); }`
- `effects_block_budget_pressure` only inspects `dimension.state` for `money`, `tokens`, `time` (`resources.rs:1521-1527`). Those states are still computed from retained `hard_cap.or(effective_budget)` values even when unlimited:
  - `resource_money`: `resources.rs:1218-1248`
  - `resource_tokens`: `resources.rs:1250-1275` (dispatch passes `hard_token_cap.or(effective_token_budget)` at `:431`; turn path at `:1069`)
  - `resource_time`: `resources.rs:1277-1298`
- `set_session_unlimited_with_event` only flips `sessions.unlimited` (and normalizes a mode-unlimited row on disable); it deliberately retains the persisted budget amounts (`crates/vp-store/src/store/sessions.rs:465-505`). `budget_status` therefore reports retained `remaining_*` and effective budgets even while `unlimited=true` (`crates/vp-core/src/auto_budget.rs:276-331`; `vp-protocol/src/types.rs:3516-3536`).
- The existing unlimited test only exercises the case with no blocked effects (`resources/tests.rs:706-776`): it sets `token_budget=1000`, spends 950, toggles unlimited, and asserts the turn/dispatch decisions do not block. It never sets `effects_blocked=true`.

**Concrete fix**

1. Guard the new rule with active economic pressure only:
   - either `if !inputs.unlimited && inputs.effects_blocked && effects_block_budget_pressure(inputs.dimensions) { ... }`;
   - or make `effects_block_budget_pressure` take `unlimited`/effective caps and return `false` when unlimited.
2. Keep the hard-cap and attention/risk ordering for non-unlimited paths unchanged.
3. Add tests:
   - unlimited + retained spent budget at ≥80% + blocked effect => `continue` (or at most non-economic warning), not `defer`/`recovery_blocked_effect_unknown`;
   - unlimited + retained *exhausted* (100%) cap + blocked effect => still not blocked by economics;
   - unlimited + attention cap / context hard limit / unattended risk => still defers.

---

#### BG-2 — Session token spend is not tracked while unlimited or without a token limit; unlimited→fixed/limit transitions can overspend

- **Severity:** HIGH
- **Files / lines:** `crates/vp-core/src/agent.rs:2014-2036`, `:2053-2055`, `:2272-2301`, `:3641-3659`; `crates/vp-core/src/agent/run_loop/body.rs:1420-1429`, `:1755-1758`; `crates/vp-core/src/agent/run_loop/agent.rs:55-92`
- **Title:** `SessionBudget.state.spent` is only updated through `TokenReservation::settle`, so calls made while unlimited or token-unbounded are invisible to a later enforced budget in the same run.

**Impact**

`SessionBudget` is the run-local hard token gate. `state.spent` is seeded once at run start from `session.tokens_in + session.tokens_out` (`agent.rs:57-68`, `:1926-1953`; `run_loop/agent.rs:57-79`) and only otherwise incremented in `TokenReservation::settle` (`agent.rs:3641-3659`). When `budget.is_unlimited()` is true or `token_limit()` is `None`:

- pre-flight skips `reserve_tokens` entirely (`body.rs:1420-1429`);
- therefore `token_reservation` is `None`;
- usage settlement records the DB ledger entry (`body.rs:1543-1569`), but the local `budget_exceeded = token_reservation.take().is_some_and(...)` branch never runs (`body.rs:1755-1758`), so local `state.spent` does not change;
- `apply_status` resets limits/unlimited and warning flags but never reconciles `state.spent` with persisted spend (`agent.rs:2014-2036`).

Concrete overspend scenario:

1. Run starts unlimited (or token budget is `None`).
2. Provider calls spend 500,000 tokens; DB/session row records 500,000, local `state.spent` stays 0 (or old run-start value).
3. Operator sets a fixed token budget of 600,000 mid-run (`set_session_budget` validates only that 600,000 ≥ DB spent 500,000 — `store/auto_budget.rs:1051-1060`).
4. Next turn `apply_status` sets local token limit to 600,000 while local `state.spent` is still ~0; local pre-flight allows another ~600,000 tokens, producing total ~1,100,000 against the 600,000 budget.

The same issue applies to enabling a token budget on a run started with token-unbounded Fixed mode, and to any role sharing the `SessionBudget` after a transition. The store/DB will contain the true spend only after each call; nothing fails the overspend because the local `SessionBudget` never consults the DB ledger before admitting calls.

**Evidence**

- `reserve_tokens` returns `None` immediately when unlimited (`agent.rs:2286-2288`) and when `token_limit()` is `None` (`agent.rs:2289`).
- `TokenReservation::settle` is the sole assignment to `state.spent` (confirmed by search: `agent.rs:3652` only; plus initial struct initialization).
- `apply_status` lock block only touches `warned_*` flags (`agent.rs:2025-2035`).
- `refresh_session_budget` only calls `apply_status` (`run_loop/body.rs:7-15`, called at `:707`).
- No test covers unlimited→fixed or no-limit→limit spend accounting mid-run.

**Concrete fix**

1. Track token spend locally even when no reservation/limit is active:
   - always take a lightweight reservation or always add actual usage to `state.spent` after the provider call (e.g. `budget.record_tokens(actual_usage)` in the settlement path whether or not `token_reservation` existed).
   - if unlimited/no-limit calls should not be limited, still increment `spent` (and never apply a limit retroactively except via store validation).
2. In `SessionBudget::apply_status`, reconcile local spend with the persisted status:
   - `state.spent = state.spent.max(status.spent_tokens)` (and similarly consider `status.spent_cost_usd` for cost if needed);
   - be careful not to double-count in-flight calls: persisted tokens may lag local reservations. Use `max(local_spent, persisted_spent)` and keep local reserved tokens correct.
3. Add tests:
   - start unlimited, spend tokens (simulate provider usage), switch to fixed with limit = DB spent + delta, assert local `available_tokens` reflects DB spent and next call is bounded;
   - start token-unbounded Fixed, spend, set token budget, assert no overspend;
   - concurrent provider calls with an existing limit still reserve atomically and settle without double counting.

---

#### BG-3 — Fixed sessions evaluate soft/hard resource pressure against the hard cap, not the enforced effective budget

- **Severity:** HIGH
- **Files / lines:** `crates/vp-core/src/engine/resources.rs:424-434`, `:1064-1072`, `:1218-1248`, `:1277-1298`, `:1454-1459`, `:1521-1527`, `:595-601`, `:952-956`; `crates/vp-core/src/engine/resources/tests.rs:778-798`
- **Title:** `resource_tokens`/`resource_money`/`resource_time` compute `state` with `hard_cap.or(effective)`, while the completion reserve and enforced SessionBudget use the effective budget.

**Impact**

The supported fixed configuration `effective_budget < hard_cap` (explicitly tested in `resources/tests.rs:778-798` and `:831-854`) produces inconsistent enforcement:

1. **V1-D05 effects rule misses effective pressure.** Example: fixed `token_budget=1,000`, `hard_token_cap=100,000`, `spent=900`, `effects_blocked=true`. `resource_tokens` uses hard=100,000, soft=80,000, so `state="ok"`. `effects_block_budget_pressure` returns false. If `completion_reserve_ratio` is `0.0` (valid per `RunContractOverride::validate`, `vp-protocol/src/types.rs:3852-3858`), completion reserve also does nothing, so the governor returns `continue` and the agent burns the remaining effective allowance to the hard SessionBudget stop with no merge possible — the exact V1-D05 failure ADR-0289 intends to close.
2. **With nonzero completion reserve**, the session pauses for `completion_reserve_tokens` instead of `recovery_blocked_effect_unknown`; if `auto_rescue=true` (BG-9), rescue can release that reserve and continue spending despite blocked effects.
3. **`resource_cap_tokens`/`resource_cap_money`/`resource_cap_time` deferrals key off the hard cap**, not the effective budget, so at effective exhaustion the governor may report `continue`/`warn` while `SessionBudget` rejects the call (or New Work dispatch continues until turn pre-flight fails).
4. **Preview/UI disagreement:** `run_contract_view` builds `hard_caps` via `hard_cap.or(effective)` (`resources.rs:595-601`), `AllocationEnvelope` uses the same (`crates/vp-core/src/engine/allocation.rs:314-326`, `:717-752`), while `resource_governor_decision`/`resource_governor_turn_decision` build `reserve_caps` from effective budgets (`resources.rs:952-956`, `:1090-1094`). Operators see a 100k envelope while the governor/reserve operates on 1k.

**Evidence**

- Dispatch `resource_tokens` call:
  - `crates/vp-core/src/engine/resources.rs:426-434`: `hard_token_cap.or(effective_token_budget)`
- Turn `resource_tokens` call:
  - `crates/vp-core/src/engine/resources.rs:1064-1072`: same.
- `resource_money`:
  - `resources.rs:1223-1225`: `let hard = budget.hard_cost_cap_usd.or(budget.effective_cost_budget_usd);`
- `resource_time`:
  - `resources.rs:1278-1280`: `hard_wall_clock_secs.or(effective_time_budget_secs)`
- `remaining` fields come from effective session budgets (`auto_budget.rs:289-299`), so `state` and `remaining` can disagree.
- Existing tests only assert that a fixed effective budget below a large hard cap does **not** block on completion reserve (`resources/tests.rs:778-798`); they do not test soft/hard pressure, effects-blocked behavior, or `resource_cap_*` with the gap present.

**Concrete fix**

1. Make the governor dimension model explicit:
   - for `BudgetMode::Fixed`, the effective budget is the enforced cap; use `effective_*` for `hard_cap`/`soft_target`/`state` (or compute `effective_state` and `hard_cap_state` separately and use effective for activation rules);
   - for `BudgetMode::Auto`, the Auto controller owns effective allowance extension, but the retained hard cap should still be represented as an absolute ceiling — ensure both states are meaningful and documented;
   - for `unlimited`, skip economic states in pressure/rule logic (BG-1).
2. Ensure `effects_block_budget_pressure` evaluates pressure relative to the actively enforced cap (and also considers completion-reserve pressure/remaining vs reserve, not only `state == soft_limit|hard_limit` when no cap-derived soft target exists).
3. Align `run_contract_view`, `AllocationEnvelope`, and `resource_governor_details` with the same effective/hard semantics.
4. Add tests:
   - fixed effective=1,000, hard=100,000, spent=850, effects blocked => `defer` (`recovery_blocked_effect_unknown` or at least non-continue);
   - same with `completion_reserve_ratio=0` => still `defer`;
   - same at spent=1,000 => `resource_cap_tokens` or recovery block;
   - fixed effective=1,000, hard=100,000, spent=850, no blocked effects, ratio=0.2 => completion reserve defers based on effective budget;
   - contract/allocation snapshot agrees with governor on effective cap.

---

#### BG-4 — Rescue one-shot race: concurrent boundaries both proceed when `consume_rescue_grant` returns `Ok(false)`

- **Severity:** HIGH
- **Files / lines:** `crates/vp-core/src/agent.rs:1123-1138`, `:1102-1196`; `crates/vp-core/src/engine/rescue.rs:116-141`, `:1434-1455`
- **Title:** `pause_for_resource_block` ignores a failed (`Ok(false)`) one-shot consumption, so two concurrent agent boundaries can both use one rescue grant.

**Impact**

One rescue grant releases the completion reserve for **one** safe turn boundary (`rescue.rs:3-7`, `:114-116`). Multiple agents (Leader/Manager/Worker/Labour) can evaluate the turn governor concurrently. Both can observe an active grant in `resource_governor_turn_decision`, get `effective_completion_reserve_ratio = 0` (`resources.rs:1043-1048`, `:1095-1100`), receive a non-blocking decision, and enter the non-pausing branch. They then both call `consume_rescue_grant`:

- `consume_rescue_grant` correctly serializes on `rescue_lock` (`rescue.rs:121-141`): first appends the `session.resource.rescue_used` receipt and returns `Ok(true)`; second sees no active grant (`active_rescue_grant` returns `None`) and returns `Ok(false)`.
- The caller only handles `Err`:
  - `agent.rs:1123-1138`:
    ```rust
    if let Some(grant_id) = ... && let Err(error) = engine.consume_rescue_grant(&session.id, grant_id).await { ... return Ok(false); }
    return Ok(true);
    ```
  - `Ok(false)` is ignored and the boundary proceeds.

Result: multiple concurrent provider calls must release the reserve but only one consumption receipt exists; the reserve release is not actually one-shot at the boundary. Hard caps still bound total spend, but the session can spend significantly more of the protected completion reserve than intended (up to parallelism factor of in-flight calls).

**Evidence**

- Tests only validate concurrent calls directly to `consume_rescue_grant` (`rescue.rs:1434-1455`) and concurrent `maybe_auto_rescue` (`rescue.rs:879-906`), not two boundary decisions racing through `pause_for_resource_block`.
- The route returns `Ok(true)` for `Ok(false)` because of the `if let Err` pattern (`agent.rs:1123-1138`).

**Concrete fix**

1. Require successful consumption before returning `Ok(true)` from the non-pausing branch:
   - if `consume_rescue_grant` returns `Ok(true)`, return `Ok(true)`;
   - if it returns `Ok(false)` (already consumed/expired/replaced/mismatch), `continue` the loop to re-evaluate the governor (which will then see no active grant and enforce the normal reserve) or return a decision to recheck;
   - keep error path fail-closed (`Err` => stop the turn as today).
2. Better: bind the grant ID into the governor decision token and require atomic consume-and-admit semantics in one shared method.
3. Add a test that pre-sets up an active rescue grant and runs two concurrent `pause_for_resource_block`/turn boundary evaluations, asserting exactly one boundary proceeds with a successful consumption receipt and the other either blocks on the reserve or re-evaluates without using the grant.

---

#### BG-5 — Task/department/project cost reservations ignore cache-write pricing and can overshoot scope cost budgets

- **Severity:** HIGH
- **Files / lines:** `crates/vp-core/src/agent/run_loop/body.rs:1245-1246`, `:1370-1385`; `crates/vp-core/src/agent.rs:4317-4327`, `:4080-4142`, `:4333-4348`; `crates/vp-core/src/budget.rs:270-293`, `:315-341`; `crates/vp-core/src/budget.rs:501-514`
- **Title:** `BudgetRegistry` and `PlanBudgetScope` cost reservations use only uncached input/output prices, while actual `usage_cost` charges cache-read and cache-write tokens at separate prices.

**Impact**

`SessionBudget::reserve_cost` correctly reserves input at `max(input, cache_read, cache_write)` (`agent.rs:2315-2318`). The task/department/project scope path does not:

- `role_prices` returns a `RolePrices` struct with `input`, `output`, `cache_read`, `cache_write` (defaulting cache prices to input when unset) (`agent.rs:4317-4328`).
- Pre-flight extracts only `(input_price, output_price)` (`body.rs:1245-1246`) and passes them to `PlanBudgetScope::requests` (`body.rs:1370-1385`).
- `ScopeRequest` only carries `input_price_per_m` and `output_price_per_m` (`budget.rs:12-24`; `agent.rs:4080-4142` sets both scope requests from only those two prices).
- `BudgetRegistry::grant_governed` computes `want_cost = token_cost(input_estimate, input_price) + token_cost(granted, output_price)` (`budget.rs:320-333`) and uses the same formula for cost-limit clamping (`budget.rs:276-291`).
- Actual cost is computed by `usage_cost`, which splits total input into uncached/cache_read/cache_write and charges each at its own price (`agent.rs:4333-4348`). This is the cost recorded in the usage ledger and session row.

For a provider with a cache-write premium (e.g. 1.25× input, or any configured `cache_write > input`), the reservation under-reserves by up to 25% of input tokens on a cache-writing call (or more for custom prices). `PlanBudgetScope::after` checks actual ledger spend only after the call (`agent.rs:4172-4251`) and stops future calls, so **one call can exceed the task/department/project hard cost budget**. The same check uses actual ledger costs, but overspend already occurred on the provider bill.

Note also that scope input cost is underestimated by token estimate vs provider-reported actual input (inherent to pre-flight estimates), but cache-write pricing is a deterministic known-price mismatch fixable in code.

**Evidence**

- `usage_cost`:
  - `agent.rs:4333-4348`:
    `uncached * input + cache_read * cache_read_price + cache_write * cache_write_price + output * output_price`.
- `ScopeRequest` has no cache price fields:
  - `budget.rs:13-24`.
- `PlanBudgetScope::requests` copies only `input_price`, `output_price`:
  - `agent.rs:4080-4142`.
- `BudgetRegistry` cost math:
  - `budget.rs:270-293`, `:320-333`.
- Existing cost test only uses output price with zero input price (`budget.rs:501-514`); no cache-price test.

**Concrete fix**

1. Extend `ScopeRequest` with `cache_read_price_per_m` and `cache_write_price_per_m` (or a `RolePrices` struct) and pass them from `PlanBudgetScope::requests`.
2. Reserve input conservatively before a call. Since the cache mix is unknown pre-call and providers can vary cache hits:
   - reserve all input at `max(input, cache_read, cache_write)` like `SessionBudget::reserve_cost`, or
   - if splitting, use worst-case cache price for all input so reservation cannot under-estimate configured prices;
   - compute `want_cost` using the same worst-case input price formula.
3. Ensure `PlanBudgetScope::after` remains the post-call enforcement, but the pre-call reservation should guarantee no single call can cross the cost cap due to known price roles.
4. Add tests:
   - `cache_write = 1.25 * input`, task cost limit allowing N uncached input tokens but not N cache-write tokens: reservation must reject/clamp the call or reduce output so actual worst-case ≤ limit;
   - department and project scope cost limits with cache pricing;
   - default cache prices (fallback to input) remain conservative and do not regress existing behavior.

---

#### BG-6 — Fixed hard caps are not enforced as hard caps and `top_up` can lower the effective budget

- **Severity:** HIGH
- **Files / lines:** `crates/vp-store/src/store/auto_budget.rs:294-369`, `:1022-1074`; `crates/vp-core/src/engine/resources.rs:729-802`, `:1200-1216`; `crates/vp-core/src/agent.rs:2285-2301`; `crates/vp-core/src/engine/resources/tests.rs:831-854`
- **Title:** Store does not validate `effective <= hard_cap` for Fixed sessions (only Auto clamps in one place), and `top_up_*` clamps using `min(hard, proposed)`, which can reduce a budget.

**Impact**

1. **Direct fixed configuration can violate caps.** `set_session_budget_with_event` computes effective `token_budget`/`cost_budget_usd`/`time_budget_secs` from request `or current` and only clamps them to caps in the Auto branch (`store/auto_budget.rs:347-368`). `validate_effective_budgets` checks positive values and `>= spent`, not `<= caps` (`:1022-1074`). So a fixed session can be stored with:
   - `token_budget = 100_000`, `hard_token_cap = 1_000`; or
   - `cost_budget_usd = 10.0`, `hard_cost_cap_usd = 1.0`; or
   - time budget above hard wall-clock cap.
   `SessionBudget` enforces only effective limits (`agent.rs:57-68`, `:1999-2009`, `:2285-2344`) and does not consult caps. The hard cap is effectively ignored until a later top-up or display/preview path uses it.
2. **Hard-cap-only fixed sessions are unbounded at pre-flight.** A fixed session with `hard_token_cap = Some(10_000)` and `token_budget = None` passes validation; `SessionBudget` starts with `token_limit=None`, so `reserve_tokens` returns `None` and no token enforcement runs inside calls (`agent.rs:2285-2301`, `body.rs:1420`). The resource governor may defer only at the next turn boundary after spent ≥ cap (state hard_limit based on hard cap), allowing at least one provider call/turn to cross the hard cap.
3. **Top-up can lower the budget.** `top_up_u64` (`resources.rs:1200-1207`) computes `proposed = current.unwrap_or(0).saturating_add(add)` and returns `hard.map_or(proposed, |cap| cap.min(proposed))`. If current is already above the hard cap (case 1), a small top-up sets effective to `hard` — a decrease. `top_up_f64` has the same behavior (`:1209-1216`). The caller reports `capped=true` but still applies the new (lower) effective budget via `set_session_budget` (`resources.rs:788-798`).
4. `top_up_f64` also lacks a post-add finiteness check (`:1209-1216`), so huge additions can produce `inf` and fail later in store validation with a generic error rather than a typed top-up error.

**Evidence**

- Fixed hard-cap top-up test only covers valid `current <= hard` (`resources/tests.rs:831-854`): sets budget 1,000 / hard 1,200, adds 500, expects clamp to 1,200.
- Auto clamp exists only under `if effective_mode == BudgetMode::Auto` (`store/auto_budget.rs:347-368`).
- `validate_effective_budgets` (`:1022-1074`) has no cap comparison.
- `SessionBudget::token_limit`/`cost_limit` come only from effective fields (`agent.rs:57-68`, `:1999-2005`, `:2014-2023`); caps are not stored in `BudgetLimits`.

**Concrete fix**

1. Decide and enforce one invariant for Fixed:
   - if hard caps are meaningful for fixed sessions (top-up test implies yes), validate `effective_budget <= hard_cap` on every `set_session_budget` update and clamp/reject oversized effective values; also make a hard cap without an effective budget imply an effective budget at the cap (or reject the configuration) so SessionBudget always enforces it;
   - if hard caps are Auto-only, reject `hard_*_cap` on non-Auto sessions and remove misleading fixed top-up clamping semantics.
2. Make `top_up_*` monotonic for valid states: `new = max(current, proposed)` then clamp/reject if exceeding hard; never lower below current; add finite check for f64 (`if !proposed.is_finite() { bail }`).
3. Consider feeding hard caps into `SessionBudget` limits as an independent ceiling so even malformed/legacy rows cannot overspend a hard cap.
4. Add tests:
   - fixed `set_session_budget` with effective > hard cap is rejected (or normalized per chosen invariant);
   - fixed hard-cap-only config either rejects or enforces at pre-flight;
   - top_up from a corrupted current > hard never decreases;
   - top_up_f64 with huge value returns typed error, not inf.

---

### MEDIUM

#### BG-7 — Fixed wall-clock time is invisible to resource snapshots and completion-reserve time logic

- **Severity:** MEDIUM
- **Files / lines:** `crates/vp-core/src/auto_budget.rs:289-299`, `:300-309`, `:334-411`; `crates/vp-core/src/agent.rs:1825-1827`, `:2057-2068`, `:2442-2447`, `:2504-2510`; `crates/vp-core/src/engine/resources.rs:1277-1298`, `:1461-1488`, `:858`, `:918-925`
- **Title:** `SessionBudgetStatus.elapsed_secs` is sourced only from `SessionAutoBudgetState`, which is maintained only for Auto sessions, so fixed time usage is always reported as 0 and time completion reserve is dead.

**Impact**

- `budget_status` computes `elapsed_secs = state.as_ref().map(|s| s.elapsed_secs).unwrap_or(0)` and `remaining_secs = time_budget_secs.saturating_sub(elapsed_secs)` (`auto_budget.rs:296-299`). For fixed sessions, `state.elapsed_secs` is not updated by the run loop: `AutoBudgetRuntime::from_status` returns `None` unless `mode == Auto && !unlimited` (`agent.rs:2442-2447`), and only the auto runtime persists `budget.elapsed_secs` into state (`agent.rs:2504-2510`, `:2729`, `:2746`, `:2868`, `:2986`, `:3290`).
- Therefore `resource_time` reports `used=0.0`, `remaining=full time budget`, and state `"ok"` for a fixed session even while a run is consuming wall clock (`resources.rs:1277-1298`).
- `resource_governor_action`'s completion-reserve time check compares `remaining < completion_reserve(hard, ratio, cap)` (`resources.rs:1461-1488`). Since `remaining` starts at full budget and never decreases in fixed mode, this branch never triggers for fixed sessions; Auto mode forces reserve ratio 0 (`resources.rs:957-961`, `:1095-1099`). Effectively `completion_reserve_time` is dead for all normal modes unless stale auto state happens to be present.
- `CompletionReserveOverride.time_secs` is never populated (`resources.rs:39-47`; critical-path reserve returns `time_secs: None` at `:918-925`), confirming time p90 reserve is unimplemented.

**Evidence / caveat**

Fixed time budget is documented as per-run (`agent.rs:1825-1827`: "Fixed sessions keep the legacy per-run window"), so cumulative DB elapsed not being used may be intentional for enforcement. However the resource governor/status API presents a time dimension and completion reserve under `RunContract` that operators/cards/decisions will misread, and the time reserve cannot protect finalization time in a fixed run.

**Concrete fix**

1. Either expose run-local active elapsed in status for fixed sessions (or compute time remaining from current run clock/deadline), and use it for `resource_time`/time reserve; or explicitly exclude time completion reserve for fixed sessions and document that only hard preemption enforces time.
2. Implement p90 time reserve if time is part of the contract; otherwise remove dead fields (`time_reserve_override`, `CompletionReserveOverride.time_secs`) to avoid false confidence.
3. Add tests:
   - fixed session with elapsed run time consumes time dimension and pauses on `completion_reserve_time` at configured ratio;
   - resource snapshot shows sensible time `used`/`remaining`;
   - Auto session cumulative time behavior unchanged.

---

#### BG-8 — Rescue "looping work never rescued" guard is ineffective for fixed sessions

- **Severity:** MEDIUM
- **Files / lines:** `crates/vp-core/src/engine/rescue.rs:152-156`, `:408-466` (esp. `:430-434`), `crates/vp-core/src/agent.rs:2442-2447`, `crates/vp-core/src/agent/run_loop/body.rs:631-633`, `:707-717`; `crates/vp-core/src/agent/auto_progress.rs` (progress tracking used by auto runtime)
- **Title:** `turns_without_progress` is only updated by AutoBudgetRuntime, so fixed rescue eligibility almost always sees 0 and allows rescuing looping work.

**Impact**

`rescue_eligibility_internal` rejects rescue when `no_progress_turns > 0` (`rescue.rs:430-434`), and `rescue_status`/`maybe_auto_rescue` read `budget.state.turns_without_progress` (`rescue.rs:152-156`, `:326-330`). But the no-progress tracker is part of `AutoBudgetRuntime`, loaded only when `status.mode == Auto && !unlimited` (`agent.rs:2442-2447`, `:2578-2588`); `from_status` returns `None` for Fixed/Unlimited. For the primary Fixed-budget rescue path, `state.turns_without_progress` remains whatever default/imported value exists (normally 0), so rescue can grant to a fixed session that is looping but has a commit and passes readiness (e.g. `committed`/`partial` level). That contradicts the module doc (“A looping task with no progress is never eligible”, `rescue.rs:3-7`) and reduces the protection against funding loops.

Also note readiness values `tests_passed` accepted by rescue (`rescue.rs:443-446`) are not produced by `compute_session_readiness` (`resources.rs:294-312`), suggesting eligibility logic was not fully reconciled with readiness implementation.

**Evidence**

- `rescue_status` reads `budget.state.turns_without_progress` (`rescue.rs:152-156`).
- `maybe_auto_rescue` same (`rescue.rs:326-330`).
- `AutoBudgetRuntime::from_status` returns `None` non-Auto (`agent.rs:2446-2447`); only runtime owns tracker updates.
- Rescue tests only set `turns_without_progress` manually or in an auto session (`rescue.rs:931-954`, `:1284-1319`); no fixed-session progress/stall test.

**Concrete fix**

1. Decouple no-progress/stall observation from budget mode: use `plan_task_progress`/stall observations or a persisted progress counter maintained for all runs, and pass it to rescue eligibility.
2. Or gate rescue on absence of recent stall observations and a progress evidence check (tool/commit/verifier events since last grant), not solely on auto state.
3. Add tests:
   - Fixed session with `turns_without_progress`/stall evidence >0 is rejected for manual and auto rescue (`reason=looping`);
   - Fixed session with recent commits/tests/progress remains eligible;
   - Readiness level transitions (`committed` -> progress) update eligibility.

---

#### BG-9 — Auto-rescue can bypass the new effects-blocked recovery pause

- **Severity:** MEDIUM
- **Files / lines:** `crates/vp-core/src/engine/resources.rs:1450-1505`; `crates/vp-core/src/agent.rs:1140-1155`; `crates/vp-core/src/engine/rescue.rs:307-370`, `:408-466`; `crates/vp-core/src/engine/resources/tests.rs:763-851`, `:1153-1196`
- **Title:** `maybe_auto_rescue` does not exclude `effects.blocked` sessions and only triggers on `completion_reserve_*`, so a near-completion p90 reserve can auto-release reserve despite unresolved effects.

**Impact**

ADR-0289 intended that an effect-blocked session under economic pressure pauses instead of burning allowance (`docs/adr/0289-recovery-effect-budget-pause.md:15-43`). The new rule runs before the completion-reserve block, but only when a money/token/time dimension is `soft_limit`/`hard_limit` (BG-3 also affects this). Consider a session with `effects_blocked=true` and moderate budget headroom where the critical-path p90 reserve override exceeds remaining balance (e.g. 30% remaining but p90 reserve 40%): the effects rule does not fire (state is still `ok` / below 80% soft), completion reserve fires with `completion_reserve_*`, and `pause_for_resource_block` calls `maybe_auto_rescue` (`agent.rs:1145-1155`). `maybe_auto_rescue` eligibility (`rescue.rs:408-466`) checks status/dirty/unlimited/auto/no-progress/commit/headroom but **not** `effects.blocked`; if project policy has `auto_rescue=true`, it grants a rescue, releases the reserve, and the next boundary continues spending despite blocked effects. Once usage crosses 80% soft, the effects rule finally blocks, but the session has already burned additional allowance and consumed the one auto grant.

**Evidence**

- Auto rescue trigger path: `agent.rs:1141-1155` calls `maybe_auto_rescue` for any reason starting `completion_reserve_`.
- Eligibility does not inspect effects (`rescue.rs:408-466`).
- `rescue_status` separately fetches `session_readiness` (`rescue.rs:145-150`) whose readiness is `blocked` when effects.blocked (`resources.rs:294-299`), and `usable_readiness` excludes `blocked` (`rescue.rs:443-449`); so if readiness is freshly recomputed and blocked, eligibility would fail (`readiness.level == "blocked"` not usable). However:
  - `maybe_auto_rescue` uses `session_readiness` (`rescue.rs:325`) so when the session-level readiness is `blocked` it will reject.
  - The bypass scenario requires `readiness.level` not `blocked` while `effects.blocked` is true, or a stale/mismatched path; `compute_session_readiness` sets level blocked whenever `effects.blocked` (`resources.rs:294-299`), so in the current implementation `rescue_status` will normally report locked readiness and eligibility false.
  - Still, eligibility has no explicit `effects_blocked` check and relies on readiness coupling; if readiness computation fails to see effects (bounded receipt window / read failure) or future readiness changes, auto rescue could fire. The economic-window gap before 80% soft means effects-blocked sessions can still spend via auto-rescue path if readiness is not blocked or on the turn that granted readiness before effect block.
- No test covers `auto_rescue` + `effects_blocked` (see `rescue.rs:763-1563`; resources tests only manually call turn decision).

**Concrete fix**

1. Pass explicit effect-blocked state into `rescue_eligibility_internal` / `maybe_auto_rescue` and reject any rescue when unresolved effects exist (manual grant may still be operator-confirmed if desired, but automatic should not).
2. Also ensure the new rule considers completion-reserve pressure (remaining < reserve) with blocked effects, or order effects rule so auto rescue cannot release into a blocked session.
3. Add test: project `auto_rescue=true`, session with blocked effect and completion-reserve p90 pause => no auto grant; after reconcile => normal flow.

---

#### BG-10 — Critical-path completion reserve ignores p90 cost while a task is running and never implements time p90; `plan` probe is dead

- **Severity:** MEDIUM
- **Files / lines:** `crates/vp-core/src/engine/resources.rs:38-47`, `:807-926` (esp. `:850`, `:858`, `:910-913`, `:914-925`), `:1461-1505`
- **Title:** Asymmetric reserve overrides: tokens use p90 even with running tasks, cost only when `!has_running`, time always proportional; `let _ = plan;` is a TODO placeholder.

**Impact**

- `critical_path_completion_reserve` computes token reserve from pending non-running tasks (`resources.rs:884-909`) and applies it whenever `selected > 0 && token_complete`. Cost override is explicitly disabled when any task is running:
  - `:850` `let has_running = queue.iter().any(|task| task.status == "running");`
  - `:914-917` `let cost = (!has_running).then_some(preview.feasibility.p90_cost_usd)...`
  While a Worker runs, token reserve can be p90-based while cost reserve falls back to proportional; a cost-only fixed session with running work gets less accurate reserve. Conversely when all remaining tasks are running (`pending=false`), tokens and cost overrides become `Some(0.0)` (`:854-862`), releasing the completion reserve entirely for final Leader summary/merge turns (hard caps still enforce, and this is intentionally tested for running work at `resources/tests.rs:585-625`, but the all-running case zeroes both).
- `time_secs` field is never set to `Some` (`:39-47`, `:858`, `:918-925`), so time p90 does not exist; `resources.rs:918-925` hardcodes `time_secs: None`.
- `plan` is fetched solely to determine `Ok(None)` vs `Ok(Some)` and then discarded with a comment (`resources.rs:910-913`), while `session_allocation` already probed plan internally; dead/unfinished extension point.

**Evidence / tests**

- `pick_completion_reserve` unit tests at `resources/tests.rs:28-35` only test pick behavior, not running-task asymmetry.
- `pending_critical_path_p90_can_drive_the_completion_reserve` (`resources/tests.rs:530-582`) and `running_work_does_not_pause_on_the_completion_reserve` (`:585-625`) cover only token/all-completed-ish behavior; no mixed running+pending cost/time test.

**Concrete fix**

1. Define reserve policy for running work across all dimensions consistently: e.g. compute p90 reserve over pending tasks plus a bounded finalization reserve for the running task/final merge turn, for tokens, cost, and time.
2. Implement or remove `CompletionReserveOverride.time_secs`; if kept, compute time p90 from per-task history/estimates like tokens.
3. Remove `let _ = plan;` by using the plan or dropping the extra fetch; avoid full `session_allocation` call inside every pressured turn if a lighter p90 estimator exists (or cache it).
4. Add mixed-state tests (one running + one pending; cost-only; time budget; all-running).

---

#### BG-11 — Allocation preview reserve math disagrees with governor reserve math

- **Severity:** MEDIUM
- **Files / lines:** `crates/vp-core/src/engine/allocation.rs:314-328`, `:717-752`, `:786-796`; `crates/vp-core/src/engine/resources.rs:28-34`, `:54-86`, `:952-956`, `:1090-1094`, `:1479-1503`
- **Title:** Allocation feasibility uses uncapped `hard * ratio` and hard-cap basis, while governor uses capped completion reserve and effective-budget basis.

**Impact**

- Governor reserve caps proportional reserve at `COMPLETION_RESERVE_TOKEN_CAP = 200_000`, `COMPLETION_RESERVE_TIME_CAP_SECS = 300.0`, `COMPLETION_RESERVE_COST_CAP_USD = 0.75` (`resources.rs:23-34`, `completion_reserve` at `:32-34`, applied via `:1474-1503`).
- Allocation preview's `reserve_tokens` is `hard_token * completion_reserve_ratio` with no cap, using `hard_token = hard_token_cap.or(effective_token_budget)` (`allocation.rs:717-722`); cost reserve is `cap * ratio` with no cap (`:789`); time check uses `hard_time * ratio` (`:734-749`).
- Governor uses `reserve_caps` from effective budgets (`resources.rs:952-956`, `:1090-1094`). Thus allocation can declare `remaining_below_completion_reserve` / `p90_exceeds_reserve_headroom` / `pressure_dimensions` / `rescue_reserve` recommendations when the actual governor would continue, or miss pressure when effective < hard (BG-3). The allocation preview is advertised as reconcile/envelope feasibility; disagreement with actual governor is misleading for operators and any future automation.
- `critical_path_completion_reserve` also runs `session_allocation` to get p90 estimates; allocation feasibility itself may be wrong for large sessions (e.g. 4M budget: allocation reserve 800k vs governor 200k cap), directly affecting `feasibility.critical_path_available`/p90 outputs consumed by reserve logic.

**Evidence**

- Caps defined `resources.rs:28-30`; allocation has no equivalent constants.
- `session_allocation` return envelope uses hard caps (`allocation.rs:314-328`); governor reserve uses effective (`resources.rs:952-956`).
- No test cross-checks `session_allocation.feasibility` against `resource_governor_decision`/turn decision for the same state.

**Concrete fix**

Extract a shared reserve helper (caps + effective/hard basis + p50/p90 handling) used by `resource_governor_action`, `critical_path_completion_reserve`, `allocation_feasibility`, and `run_contract_view`. Add parity tests for:
- large budget 4M / 500k remaining (allocation says no reserve block, matching governor 200k cap);
- effective 1k vs hard 100k;
- cost cap with 0.75 cap;
- p90 reserve pressure updates both views.

---

#### BG-13 — Attention model ignores pending `ask_user` questions; `by_risk[].weight` always zero; raw approval count used in allocation recommendations

- **Severity:** MEDIUM
- **Files / lines:** `crates/vp-protocol/src/types.rs:3573-3583`; `crates/vp-core/src/engine/resources.rs:1652-1687`, `:1596-1646`, `:1431-1433`; `crates/vp-core/src/engine/allocation.rs:869-872`, `:990-1010`
- **Title:** `ResourceAttention` protocol doc includes question/manual decisions weight 2, but implementation counts only approvals + unknown effects; by-risk rows report weight 0; allocation recommendations compare raw pending count to weighted cap.

**Impact**

- Pending questions (`ask_user` -> questions inbox) consume operator attention but do not increment `attention.pending`, `attention.interrupts`, or `risk` (`resource_attention` iterates approvals and unknown effects only, `resources.rs:1652-1687`). A session blocked on one or more pending user questions can bypass `attention_cap` (`resource_governor_action:1431-1432`) and `unattended_risk` (questions not counted in risk). If the protocol doc is authoritative, this is a functional gap; if intentional, doc is misleading.
- `attention.by_risk` sets `weight: 0` for all entries (`resources.rs:1678-1685`) while `attention_batch_details` computes real risk weights (`:1605-1615`, `:1631-1636`), giving inconsistent UI/telemetry payloads.
- `allocation_recommendations` checks `pending_approvals > contract.attention_cap` using raw count (`allocation.rs:869-872`, `:990-1010`), whereas governor compares weighted `attention.interrupts` against cap. A single destructive approval (weight 5) with cap 3 triggers governor defer but allocation recommendation says only "need operator attention" not "exceed cap". Operator-facing advice diverges from enforcement.
- `attention_batch_details` lists only approvals; pending questions/other attention sources omitted from operator prompt.

**Evidence**

- Protocol comment at `types.rs:3578-3579` explicitly lists `question/manual decision = 2`.
- `resource_attention` signature `(approvals: &[Approval], unknown_effects: u64)` (`resources.rs:1652`) has no questions input and callers pass only approvals/effects (`:403`, `:1052`).
- `ResourceCount { weight: 0 }` at `resources.rs:1681-1684`.
- Tests `attention_weights_only_pending_approvals_and_unknown_effects` (`resources/tests.rs:1199-1232`) confirm approvals-only implementation; no question test.

**Concrete fix**

1. Decide whether questions count. If yes, fetch pending questions (bounded) in `resource_governor_decision`/`turn_decision` and add weight 2 (or configured) to `interrupts`/`risk`; include them in attention batch details; add tests.
2. If no, update protocol documentation to remove the false claim.
3. Populate `by_risk[].weight` from the same weights used for `interrupts` (`attention_risk_weight`).
4. Use the same weighted `attention_interrupts` vs `attention_cap` comparison in `allocation_recommendations` (and include question count if applicable), with a test that destructive weight vs cap matches governor.

---

#### BG-15 — Exact-fit budget boundary inconsistency discards successful provider responses

- **Severity:** MEDIUM
- **Files / lines:** `crates/vp-core/src/agent.rs:2285-2301`, `:2070-2078`, `:3641-3704`; `crates/vp-core/src/agent/run_loop/body.rs:1285-1321`, `:1749-1758`, `:1851-1860`
- **Title:** Pre-flight admits `committed + amount == limit` as exact fit, but settle/add_cost/`exceeded_reason` treat `>= limit` as exceeded and body throws away the response/tool calls.

**Impact**

- `reserve_tokens` rejects only `committed + amount > limit`, so equality is admitted (`agent.rs:2291-2293`). Body's comment explicitly says exact fit is sufficient (`body.rs:1287-1289`).
- `TokenReservation::settle` returns `state.spent >= limit` (`agent.rs:3653-3657`), `CostReservation::settle` returns `state.cost_spent >= limit` (`:3686-3691`), `add_cost` returns `>= limit` (`:2070-2078`), and `exceeded_reason` uses `>=` (`agent.rs:2085-2093`).
- Body records provider usage, then if `budget_exceeded` returns `LoopOutcome::BudgetExceeded` **before** persisting the assistant message/tool calls (`body.rs:1851-1859`, compared with persistence at `:1897-1930`). A call that exactly fits the remaining token/cost budget is paid for and its successful output is discarded; retry/resume semantics do not recover that response (provider calls are not idempotent).
- Cost/token pre-flight also rejects exact token fit at scope level (`budget.rs:255-263` uses `limit <= used + input_estimate + min_output`), while session `reserve_tokens` allows equality; inconsistent boundaries across layers.

**Evidence**

- Tests around budget exhaustion likely use overshoot; no exact-boundary test. `TokenReservation::settle` returns `true` on equality.
- Behavior is observable: provider call completes, usage recorded, journal `model_failed` says budget exhausted before persisted, response/assistant turn absent.

**Concrete fix**

1. Choose one boundary: either budget "reached" at `>` (spend may equal limit) or admission requires strict `<` (reserve only if `committed + amount < limit`).
2. Align all paths:
   - `SessionBudget::reserve_tokens`/`reserve_cost`,
   - `TokenReservation::settle`/`CostReservation::settle`/`add_cost`/`exceeded_reason`,
   - `BudgetRegistry::grant_governed` token check,
   - `GovernorGate::available_output`/`min_output` checks.
3. Prefer preserving an already-received provider response when spend ends exactly at limit and only blocking the *next* provider call; if a call is admitted with exact remaining budget, settle should not discard its response.
4. Add tests at exact boundary for token, cost, and scope budgets.

---

#### BG-16 — Cancelled dependency semantics disagree between critical-path governor and scheduler/allocation

- **Severity:** MEDIUM
- **Files / lines:** `crates/vp-core/src/critical_path.rs:131-140`, `:193-250` (esp. `:237-248`), tests `:569-579`; `crates/vp-core/src/multi_path.rs:1420-1471`; `crates/vp-core/src/orchestration/plan.rs:272-274`; `crates/vp-core/src/engine/allocation.rs:584-597`
- **Title:** Critical/multi-path treat cancelled tasks as removed and dependents as remaining roots, while scheduler `dependency_satisfied` only accepts completed/skipped; cancelled dep outside plan fails `BUDGET_PATH_UNKNOWN_TASK`.

**Impact**

1. `is_terminal_status` is only `completed|skipped` (`critical_path.rs:131-133`); `is_remaining_status` excludes `cancelled` (`:138-140`). In `compute_critical_path`, if a remaining task depends on a cancelled task that is still in `plan.tasks`, `remaining_set.contains(dep_index)` is false so the edge is silently dropped (`:246-248`), making dependents look like remaining roots. `enumerate_paths` mirrors this (`multi_path.rs:448-511`, test `:1420-1458` asserts `d` becomes root when `c` cancelled). Critical path weight/reserve and protected task set therefore include/prioritise tasks that the scheduler does not consider ready (`orchestration/plan.rs:272-274` requires completed/skipped; `allocation_task_ready` uses terminal status at `allocation.rs:584-597`). This can over-reserve the protected pool for unreachable/blocked work and distort critical admission priority.
2. If a cancelled dependency is removed from `plan.tasks` (plan revision or historical task) with status `cancelled`, `compute_critical_path` does not treat it as satisfied because `is_terminal_status` excludes cancelled; it returns `BUDGET_PATH_UNKNOWN_TASK` (`critical_path.rs:237-244`), which fails governor evaluation/admission for the whole plan (`budget_governor.rs:422-443`). A plan with a cancelled removed task becomes ungovernable/fail-closed unexpectedly.
3. `critical_path` and `allocation` also disagree about statuses like `failed`/`blocked`: both treat remaining, which may be fine, but cancelled handling should be intentional and documented.

**Evidence**

- Critical path tests explicitly encode cancelled task removal but not remapping of its remaining dependents to cancelled/removed unless the operator cancelled the branch; dependencies graph comments `critical_path.rs:3-7` say cancelled tasks removed because abandoned, but scheduler does not propagate cancellation automatically (`orchestration/plan.rs:272-274`).
- `multi_path.rs:1420-1471` test expects `d` becomes root when `c` cancelled.

**Concrete fix**

1. Define one shared remaining/satisfied graph policy:
   - decide whether cancellation must also cancel/block descendants (then remove descendants from remaining) or whether cancelled is treated as satisfied for all components; align `orchestration::dependency_satisfied`, `critical_path::is_terminal_status`, allocation readiness, and multi-path enumeration.
2. Treat a missing dependency whose status is `cancelled` consistently (either satisfied like completed/skipped or error with an explicit `blocked/cancelled` diagnostic; preferably same rule as in-plan cancelled).
3. Add tests with cancelled dep in-plan and removed-from-plan and verify scheduler ready set equals critical-path remaining roots and governor admission matches.

---

#### BG-19 — Local cost spend is not reconciled on transitions, and `clear_session`/`clear_project` can drop live reservations

- **Severity:** MEDIUM
- **Files / lines:** `crates/vp-core/src/agent.rs:2014-2036`, `:2070-2078`, `:720`; `crates/vp-core/src/agent/run_loop/body.rs:1553-1569`; `crates/vp-core/src/engine/usage.rs:1253-1264`; `crates/vp-core/src/budget.rs:155-166`, `:353-365`; `crates/vp-core/src/engine/projects.rs:671`
- **Title:** `apply_status` only updates limits/warnings, not cost/token spend; pool clearing removes reservation rows while leases may still be live.

**Impact**

- Cost tracking in `SessionBudget` is local (`state.cost_spent` initialized from run-start `session.cost_spent_usd`, incremented via `Reservation::settle` or `add_cost`; `add_cost` is called even in unlimited mode at `body.rs:1750-1754` / `agent.rs:2070-2078`). Any spend recorded outside this run/shared budget (manual `record_cost` at `engine/usage.rs:1253-1264`, another service run such as merge resolver/retry/cache warm that creates its own `SessionBudget` at `service_run/cache.rs:186`, `service/merge/resolve.rs:272`, `service/merge/retry.rs:118`, or another agent run) is not reflected in local `cost_spent`. `apply_status` refreshes limits but not `state.cost_spent` or `state.spent` (`agent.rs:2025-2035`), so operator top-up/extension/mode transitions can use stale local spend and allow overspend relative to the session budget. (Token side is covered in BG-2; cost side can also drift if external records occur.)
- `finalize_session` calls `BudgetRegistry::clear_session(session_id)` (`agent.rs:720`) which removes all session pool entries (`budget.rs:353-358`), ignoring any still-live `BudgetLease` for those keys. A lease's `Drop` later subtracts into an absent entry and is ignored; if a new run/child starts immediately (or another session for `clear_project` at `engine/projects.rs:671`), the new pool starts with `reserved=0` while the old in-flight call is still outstanding, so concurrent calls can overshoot the same task/department/project limit during that window. Current finalization order usually waits for child plan futures, but service/merge/parallel paths and `clear_project` are not fenced by active lease counts.
- `clear_project` likewise removes the project pool by key (`budget.rs:360-365`) without checking other sessions' active leases.

**Evidence**

- No reference-counting or check of active leases in `BudgetRegistry` (`budget.rs:135-166`, `:353-365`); `BudgetLease` has no registry-side registration check at drop.
- `apply_status` has no `state.cost_spent`/`state.spent` writes; all cost writes are `add_cost`/`CostReservation::settle`.
- No test covers clear while a lease is alive or external cost recording/mid-run top-up reconciliation.

**Concrete fix**

1. Reconcile both token and cost spend in `apply_status` from persisted `SessionBudgetStatus` (e.g. `state.spent = max(state.spent, status.spent_tokens)`, `state.cost_spent = max(state.cost_spent, status.spent_cost_usd)`) while respecting in-flight local reservations; beware double counting with local reservations (subtract/compare carefully).
2. Track active lease count per pool/key in `BudgetRegistry`; defer removal in `clear_session`/`clear_project` until leases drop (tombstone/epoch), so an old lease cannot release against a new pool.
3. Add tests:
   - external `record_cost`/another SessionBudget updates then mid-run `apply_status` → next pre-flight sees updated spend;
   - clear_session/clear_project while lease held → new grant still sees old reservation until drop;
   - concurrent finalize + new grant on same project/task cannot overshoot.

---

### LOW

#### BG-12 — Dispatch-phase effects rule is unreachable; dispatch reason differs from ADR-0289 claim

- **Severity:** LOW
- **Files / lines:** `crates/vp-core/src/engine/resources.rs:294-299`, `:981-985`, `:1428-1459`; `docs/adr/0289-recovery-effect-budget-pause.md:22-27`; `crates/vp-core/src/engine/resources/tests.rs:1153-1196`
- **Impact:** `compute_session_readiness` sets `level="blocked"` whenever `effects.blocked` (or active queue conflict/failed/interrupted) (`resources.rs:294-299`). Dispatch sets `readiness_blocked` from `readiness.level == "blocked"` (`:981-985`), and `resource_governor_action` checks `readiness_blocked` before effects (`:1428-1429`). Therefore dispatch always returns `defer`/`readiness_blocked` for effect-blocked sessions, never `recovery_blocked_effect_unknown`; the advertised both-phases reason is only reachable in turn phase. Still defers (safe), but docs/events/tests disagree; `ResourceSnapshot.effects_blocked` is unused in dispatch action differentiation.
- **Fix:** Either update ADR/docs to explicitly state dispatch remains `readiness_blocked`, or reorder/adjust dispatch so `effects_blocked` pressure produces the new reason (while preserving readiness deferral for other blockers); add dispatch-phase test.

#### BG-14 — `resource_bottleneck` omits `tokens` pressure

- **Severity:** LOW
- **Files / lines:** `crates/vp-core/src/engine/resources.rs:1562-1590` (loop at `:1578` checks only `["context", "time", "money"]`)
- **Impact:** When token pressure is the only active dimension (e.g. `completion_reserve_tokens` or `resource_cap_tokens` with no pending approvals/no-progress/context/time/money), `bottleneck` is `None` or reports unrelated dimension, so event details/UI cards misattribute bottleneck. `resource_bottleneck` also ignores `attention` except via pending param and `risk` except via effects/readiness flags.
- **Fix:** Include `"tokens"` (and ordered handling for `"attention"`/`"risk"`) in bottleneck selection; add unit test for token-only pressure returning `tokens`.

#### BG-17 — Ratio math overflow and untracked edge cases (ratio_ceil/floor saturation, top_up_f64 non-finite, zero caps)

- **Severity:** LOW
- **Files / lines:** `crates/vp-core/src/budget_governor.rs:883-901`; `crates/vp-core/src/multi_path.rs:815-828`; `crates/vp-core/src/engine/resources.rs:1209-1216`, `:1549-1559`, `:1431-1432`
- **Impact:**
  - `ratio_ceil`/`ratio_floor`: `value.saturating_mul(basis_points)` saturates for `value > u64::MAX / 10_000` (≈1.8e15) before `/10_000`, so ratios under-report (e.g. reserve_ratio=1.0 on huge remaining returns ≈remaining/10_000 instead of remaining). Not reachable with normal budgets, but silent math error and future-proofing gap.
  - `top_up_f64` computes `current + add` with no `is_finite()` check; huge add yields `inf` and later generic store validation error rather than typed top-up error.
  - `resource_state` treats `hard_cap == 0.0` as no limit (`cap > 0.0` condition) while normal validation rejects zero caps; imported/corrupt rows could fail open. `attention_cap == 0` makes `interrupts >= attention_cap` always true, deferring every turn; validation prevents zero for new policies but imported/legacy validation should fail closed clearly.
- **Fix:** Use `u128` for ratio multiplication/division (or divide first with remainder) and test `u64::MAX`/near-boundary values; validate finiteness in `top_up_f64`; normalize/reject zero caps/changed `resource_state` semantics and add validation tests.

#### BG-18 — Rescue edge races and malformed-event fail-open

- **Severity:** LOW
- **Files / lines:** `crates/vp-core/src/engine/rescue.rs:55-78`, `:83-112`, `:235-287`, `:319-323`; `crates/vp-core/src/engine/rescue.rs:145-164`
- **Impact:**
  - `latest_rescue_use` only inspects the newest `session.resource.rescue_used` event and returns `Ok(None)` if newest payload is malformed/schema-mismatched (`rescue.rs:55-78`). `active_rescue_grant` then treats the grant as unconsumed (`:105-111`). Corrupt/imported/forged malformed receipt fails open for one-shot consumption; fail-closed would be safer.
  - `grant_rescue` checks `rescue_status` (which reads session status/readiness) then appends (`:235-287`) under `rescue_lock`, but session status/worktree can change concurrently (run start/dirty writes) because those are not covered by `rescue_lock`; grant can record stale eligibility metadata (`readiness_level`, commit).
  - Stale comment `:319-323` says manual `session.rescue` stays outside the process-wide lock, but `grant_rescue` takes `rescue_lock` at `:235`; harmless documentation drift, but the lock serializes manual/auto/consume as intended.
- **Fix:** Treat malformed newest used-event as consumed/fail-closed (or reject active grant when a used event for that grant id exists with malformed schema? safest: fail closed on invalid payload); revalidate session status/readiness under lock or document snapshot semantics; fix comment; add tests for malformed used payload and concurrent grant/run-start race.

#### BG-20 — `record_resource_decision` dedup can race/duplicate and never records `continue` clears

- **Severity:** LOW
- **Files / lines:** `crates/vp-core/src/engine/resources.rs:1156-1197`
- **Impact:** Dedup reads latest decision event then later reads `latest_session_seq` (`:1167-1188`); two concurrent evaluations of the same decision can both observe no change and append duplicate `session.resource.decision` events. `details` equality includes volatile floats and `attention_batch`, so semantically equal decisions may append new events often. `action == "continue"` returns immediately (`:1160-1162`), so a previous deferral has no transition event when cleared; audit history only shows stale defer. Low operational/audit severity.
- **Fix:** Perform append-if-changed atomically (transaction or keyed idempotency hash excluding volatile fields/timestamp), and emit a compact clear/continue transition when previous non-continue decision is superseded; add concurrency/dedup test.

---

## Cutting Corners / TODOs / Missing Tests

### Cutting corners / TODOs observed in code

1. **Dead completion-reserve fields/probes:**
   - `let _ = plan;` with comment "future per-department reserve extensions" (`crates/vp-core/src/engine/resources.rs:910-913`).
   - `CompletionReserveOverride.time_secs` is declared and checked but never set to `Some` (`resources.rs:39-47`, `:858`, `:918-925`).
   - `critical_path_completion_reserve` fetches full `session_allocation` (which also fetches readiness/diagnosis/usage history) only when proportional reserve pauses (`resources.rs:864-878`); expensive and not bounded/cached, though only on pressured turns.
2. **Placeholder record-only fields in forecast:** `let _ = (session, record);` (`crates/vp-core/src/auto_budget.rs:393-395`); `BudgetForecast.critical_path_turns` always `None` (`:407`) despite plans existing.
3. **Unreachable readiness label `tests_passed`:** listed as usable in rescue (`rescue.rs:443-446`) and near-completion in allocation (`allocation.rs:878-880`); `compute_session_readiness` levels are only blocked/merged/partial/verified/dirty/committed/none (`resources.rs:294-312`).
4. **Dispatch effects branch dead code:** BG-12.
5. **Attention protocol/implementation drift:** question weight 2 in protocol docs (`types.rs:3578-3579`) not implemented; `ResourceCount.weight` hardcoded 0 (`resources.rs:1678-1685`); allocation uses raw pending count vs weighted cap (`allocation.rs:869-872`).
6. **Rescue comment drift:** `rescue.rs:322-323` says manual stays outside lock but `:235` takes it.
7. **Fixed time model ambiguity:** `SessionBudget` comments say fixed per-run legacy window (`agent.rs:1825-1827`) while `SessionBudgetStatus`/resource snapshot expose cumulative/remaining time (`auto_budget.rs:296-299`, `resources.rs:1277-1298`). Needs product decision + aligned implementation.
8. **Completion reserve effective/hard duplication:** multiple hand-rolled reserve computations (`resources.rs:54-86`, `:1461-1504`; `allocation.rs:717-752`) already drifting (BG-11). A shared helper should replace them.
9. **Existing tests are strong for pure math but thin at runtime accounting boundaries:** no end-to-end provider-call tests with cache pricing/reservations, no mode transition accounting tests, no concurrent turn-boundary rescue test, no effects rule integration with pause/resume.

### Concrete test cases to add (priority order)

1. **Unlimited + blocked effects + retained caps (BG-1):**
   - Create fixed session with token budget 1,000, spend 850, enable `unlimited`, register an unresolved effect receipt (`begin_effect`/`remote_write` as in `resources/tests.rs:1153-1176`).
   - Assert `resource_governor_turn_decision` does not return `defer`/`recovery_blocked_effect_unknown`; if context/attention not exceeded, action is `continue`/`warn`; dispatch may still defer on readiness.
2. **Unlimited transition token accounting (BG-2):**
   - Start session unlimited or with `token_budget=None`; use mock provider to return usage 500 tokens; switch to fixed budget 600 tokens (allowed because DB spent 500); next provider call must see only 100 remaining (or be rejected), not 600.
   - Unit-test `SessionBudget::apply_status` after external spend increase reconciles local `available_tokens`.
3. **Fixed effective-vs-hard pressure + new rule (BG-3):**
   - Fixed effective token 1,000, hard cap 100,000, spent 850, effects blocked, `completion_reserve_ratio = Some(0.0)`; assert turn decision defers (not continue), reason `recovery_blocked_effect_unknown` (or documented combined reason).
   - Repeat with money/time budgets; assert `resource_cap_money`/`resource_cap_time` fire at effective exhaustion.
   - Assert `allocation.feasibility` and `contract.hard_caps` agree with governor basis.
4. **Concurrent rescue boundaries (BG-4):**
   - Create active rescue grant on fixed near-completion session. Run two concurrent turn-boundary evaluations through the same entry point used by `pause_for_resource_block`; assert exactly one `consume_rescue_grant` success, one receipt, and one boundary blocked on completion reserve after re-evaluation.
5. **Cache-write pricing scope reservations (BG-5):**
   - Configure role prices `input=1.0`, `output=1.0`, `cache_write=1.25` per M; task cost budget sized so an input estimate of N tokens as cache-write would exceed cap but as uncached fits. Simulate provider usage reporting all input cache-write; assert `BudgetRegistry::grant_governed` reserves at worst-case/write price and rejects/clamps before overshoot.
   - Same for department/project pool cost caps.
6. **Fixed hard cap validation/top-up (BG-6):**
   - `set_session_budget(Fixed, token_budget=10_000, hard_token_cap=1_000)` is rejected (or normalized if invariant chooses).
   - Fixed session with only `hard_token_cap` set: pre-flight cannot exceed cap (or setting rejected).
   - Corrupted state current > hard: `top_up_session_budget` never decreases effective budget.
   - `top_up_session_budget` huge `add_cost_usd` returns typed validation error, not inf.
7. **Effects rule matrix (new rule coverage):**
   - Unit `resource_governor_action` cases: money soft, time soft, tokens hard, money hard, all ok, `unlimited=true` with each state, `completion_reserve_ratio` 0/0.2/0.5, profile `unattended` + risk, attention cap precedence.
   - Integration: `pause_for_resource_block` pauses with `recovery_blocked_effect_unknown` under token pressure; operator `effect.reconcile` or top-up then resume proceeds; assert `session.resource.decision` + `session.resource.paused` events bounded/deduped.
   - Auto-rescue enabled + effects blocked: `maybe_auto_rescue` returns false (BG-9).
8. **Rescue fixed looping (BG-8):**
   - Fixed session with commit/committed readiness and recorded stall/no-progress evidence; `rescue_status` reason `looping`, `grant_rescue` fails `RESCUE_NOT_ELIGIBLE`, `maybe_auto_rescue` false.
9. **Exact-fit semantics (BG-15):**
   - Session token limit 100; pre-flight allows exact 100; provider returns usage exactly 100; assert response/tool calls persisted and next call is blocked. Also cost exact boundary.
10. **Fixed time reserve (BG-7):**
    - Run fixed session with short time budget and consumption; assert `resource_time.used > 0`, `remaining_secs` decreases, completion reserve time pauses at ratio, and hard preemption remains enforced.
11. **Time/cost critical path p90 (BG-10):**
    - Mixed running + pending tasks with p90 cost/time estimates; assert reserve overrides are computed consistently for all dimensions.
12. **Allocation/governor parity (BG-11):**
    - Large 4M session and 500k remaining: allocation feasible when governor uses 200k cap; assert both views agree on `pressure_dimensions` and reserve block reasons.
13. **Cancelled dep consistency (BG-16):**
    - Plan tasks with cancelled dependency in plan and removed from plan; assert scheduler ready set, critical path remaining set, and allocation readiness agree and governor does not fail with unknown-task unless documented.
14. **Overflow/edge tests (BG-17):**
    - `ratio_ceil`/`ratio_floor` at `u64::MAX`, `u64::MAX - 1`, `u64::MAX/10_000` boundaries; `water_fill` with huge weights/floors; zero hard cap/attention cap validation.
15. **Rescue malformed receipt fail-closed (BG-18):**
    - Append malformed newest `session.resource.rescue_used` payload after valid consumption; assert grant is not resurrected / active is none or fail-closed behavior chosen.
16. **Decision dedup concurrency (BG-20):**
    - Concurrent `record_resource_decision` with identical blocking decision; assert at most one event per unchanged state; transition to continue produces clear event if implemented.

---

## Production-Readiness Verdict

**Not robust for long-term, unattended production in the current state.** The conceptual architecture is strong and deterministic policy modules are well tested, but the layer that turns those policies into real money/token/time enforcement has material correctness defects:

- **Unlimited and boundary transitions are unsafe:** the new `recovery_blocked_effect_unknown` rule currently over-enforces retained economic caps in unlimited mode (BG-1), while local token accounting loses spend in unlimited/unbounded runs and can overspend after a transition to a fixed budget (BG-2). Unlimited is therefore both too strict in one rule and too loose in accounting.
- **Effective vs hard caps are inconsistent:** fixed sessions with `effective < hard` get wrong soft/hard pressure states, letting the V1-D05 recovery gap persist (BG-3), while fixed hard caps are not themselves validated/enforced and `top_up` can lower a budget (BG-6).
- **Rescue is not truly one-shot under concurrency** (BG-4), and its loop guard is largely absent for fixed sessions (BG-8); auto-rescue lacks an explicit effects-blocked exclusion (BG-9).
- **Scope cost reservations under-price cache-write traffic** (BG-5), allowing a single call to exceed task/department/project hard cost budgets.
- **Completion reserve/time/preview logic is incomplete and inconsistent** (BG-7, BG-10, BG-11), and exact-fit responses can be discarded after being paid for (BG-15).
- **The new rule lacks the test matrix needed to trust it** (only three small unit tests and one turn-token-pressure test; no money/time/hard/unlimited/auto-rescue/dispatch/pause-loop cases).

The pure `critical_path.rs`, `budget_governor.rs`, and `multi_path.rs` modules are a sound foundation and should be kept. Before claiming V1-D05 closure or long-run/unattended production readiness, fix BG-1 through BG-6 and BG-15, add the concrete tests above, and unify the cap-basis/reserve helper so governor, allocation preview, contract view, and SessionBudget enforce the same semantics. Until then, production use should remain operator-supervised with conservative fixed budgets and monitoring for budget anomalies, and the report above should be treated as blocking for the accounting/rescue slice.
