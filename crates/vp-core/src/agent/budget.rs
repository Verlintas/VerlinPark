struct SessionBudget {
    limits: Mutex<BudgetLimits>,
    /// Shared with the engine so an explicit unlimited toggle affects a live
    /// run at the next turn/tool boundary.
    unlimited: Arc<AtomicBool>,
    /// Active (non-paused) wall clock. Fixed sessions keep the legacy per-run
    /// window; auto sessions seed a cumulative base and pause the clock while
    /// an operator decides, so waiting never consumes budget.
    clock: Mutex<BudgetClock>,
    caps: AgentCaps,
    worker_cap: AtomicUsize,
    /// Shared Worker/Labour targets and live reservation counters. The tick
    /// updates this object; reservations see a target change atomically.
    scaling_slots: Option<Arc<ScalingSlots>>,
    state: Mutex<BudgetState>,
}

#[derive(Clone, Copy, Debug)]
struct BudgetClock {
    started: Instant,
    /// Active wall-clock time before `started` (earlier runs or earlier
    /// active segments of this run).
    elapsed_base: Duration,
    paused_at: Option<Instant>,
}

impl BudgetClock {
    fn new(elapsed_base: Duration) -> Self {
        Self {
            started: Instant::now(),
            elapsed_base,
            paused_at: None,
        }
    }
}

/// Effective economic limits. They are separate from live spend/reservations
/// because an operator top-up or a deterministic auto extension can replace
/// them at a turn boundary without resetting token/cost spend.
#[derive(Clone, Copy, Debug, Default)]
struct BudgetLimits {
    token: Option<u64>,
    cost: Option<f64>,
    time: Option<Duration>,
}

fn limit_increased<T: PartialOrd + Copy>(previous: Option<T>, next: Option<T>) -> bool {
    match (previous, next) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(previous), Some(next)) => next > previous,
    }
}

/// Runtime-enforced token limit: the effective allowance, independently capped
/// by a retained hard cap. A hard-cap-only legacy/fixed row still enforces the
/// cap at pre-flight instead of being unbounded.
fn effective_token_limit(status: &SessionBudgetStatus) -> Option<u64> {
    match (status.effective_token_budget, status.hard_token_cap) {
        (Some(effective), Some(hard)) => Some(effective.min(hard)),
        (Some(effective), None) => Some(effective),
        (None, Some(hard)) => Some(hard),
        (None, None) => None,
    }
}

fn effective_cost_limit(status: &SessionBudgetStatus) -> Option<f64> {
    match (status.effective_cost_budget_usd, status.hard_cost_cap_usd) {
        (Some(effective), Some(hard)) => Some(effective.min(hard)),
        (Some(effective), None) => Some(effective),
        (None, Some(hard)) => Some(hard),
        (None, None) => None,
    }
}

fn effective_time_limit(status: &SessionBudgetStatus) -> Option<u64> {
    match (
        status.effective_time_budget_secs,
        status.hard_wall_clock_secs,
    ) {
        (Some(effective), Some(hard)) => Some(effective.min(hard)),
        (Some(effective), None) => Some(effective),
        (None, Some(hard)) => Some(hard),
        (None, None) => None,
    }
}

#[derive(Clone, Copy)]
struct AgentCaps {
    managers: usize,
    workers: usize,
    labour: usize,
}

struct BudgetState {
    spent: u64,
    /// Persisted spend reconciled from the session row (other agents, service
    /// runs, unlimited/unbounded calls, or external usage records). Kept
    /// separate from local settled spend so `max(local, persisted)` avoids both
    /// under-counting and double-counting a call persisted just before settle.
    persisted_tokens: u64,
    /// Tokens held by in-flight provider calls. Reservations count against the
    /// limit before the request starts, so concurrent agents cannot all pass
    /// the same pre-flight check and overshoot by a full batch.
    reserved_tokens: u64,
    cost_spent: f64,
    persisted_cost_spent: f64,
    reserved_cost: f64,
    managers: usize,
    workers: usize,
    verifiers: usize,
    labour: usize,
    scouts: usize,
    warned_tokens: bool,
    warned_cost: bool,
    warned_time: bool,
}

struct AgentSlot<'a> {
    budget: &'a SessionBudget,
    role: AgentRole,
}

impl Drop for AgentSlot<'_> {
    fn drop(&mut self) {
        self.budget.release(self.role);
    }
}

struct WorkerCapGuard<'a> {
    budget: &'a SessionBudget,
    original: usize,
}

impl Drop for WorkerCapGuard<'_> {
    fn drop(&mut self) {
        self.budget.set_worker_cap(self.original);
    }
}

struct TokenReservation<'a> {
    budget: &'a SessionBudget,
    amount: u64,
}

impl SessionBudget {
    fn new(limit: Option<u64>, spent: u64, caps: AgentCaps) -> Self {
        Self {
            limits: Mutex::new(BudgetLimits {
                token: limit,
                cost: None,
                time: None,
            }),
            unlimited: Arc::new(AtomicBool::new(false)),
            clock: Mutex::new(BudgetClock::new(Duration::ZERO)),
            caps,
            worker_cap: AtomicUsize::new(caps.workers),
            scaling_slots: None,
            state: Mutex::new(BudgetState {
                spent,
                persisted_tokens: 0,
                reserved_tokens: 0,
                cost_spent: 0.0,
                persisted_cost_spent: 0.0,
                reserved_cost: 0.0,
                managers: 0,
                workers: 0,
                verifiers: 0,
                labour: 0,
                scouts: 0,
                warned_tokens: false,
                warned_cost: false,
                warned_time: false,
            }),
        }
    }

    fn with_cost(mut self, limit: Option<f64>, spent: f64) -> Self {
        if let Ok(limits) = self.limits.get_mut() {
            limits.cost = limit;
        }
        if let Ok(mut state) = self.state.lock() {
            state.cost_spent = spent;
        }
        self
    }

    fn with_scaling_slots(mut self, slots: Arc<ScalingSlots>) -> Self {
        self.scaling_slots = Some(slots);
        self
    }

    fn with_time(mut self, seconds: Option<u64>) -> Self {
        if let Ok(limits) = self.limits.get_mut() {
            limits.time = seconds.map(Duration::from_secs);
        }
        if let Ok(clock) = self.clock.get_mut() {
            *clock = BudgetClock::new(Duration::ZERO);
        }
        self
    }

    /// Seed the cumulative wall clock used by auto sessions. This never
    /// changes token or cost spend and never resets an already running clock.
    fn with_cumulative_elapsed(mut self, elapsed_secs: u64) -> Self {
        if let Ok(clock) = self.clock.get_mut() {
            *clock = BudgetClock::new(Duration::from_secs(elapsed_secs));
        }
        self
    }

    fn with_unlimited_flag(mut self, flag: Arc<AtomicBool>) -> Self {
        self.unlimited = flag;
        self
    }

    fn limits_snapshot(&self) -> BudgetLimits {
        self.limits.lock().map(|limits| *limits).unwrap_or_default()
    }

    fn token_limit(&self) -> Option<u64> {
        self.limits_snapshot().token
    }

    fn cost_limit(&self) -> Option<f64> {
        self.limits_snapshot().cost
    }

    fn time_limit(&self) -> Option<Duration> {
        self.limits_snapshot().time
    }

    /// Apply a persisted effective-budget view after an operator top-up or an
    /// auto extension. Local settled spend, reservations, and the cumulative
    /// wall-clock base are deliberately preserved; persisted spend is
    /// reconciled separately so calls made while unlimited or token-unbounded
    /// (and external usage records) count against a later enforced limit.
    fn apply_status(&self, status: &SessionBudgetStatus) {
        let next = BudgetLimits {
            token: effective_token_limit(status),
            cost: effective_cost_limit(status),
            time: effective_time_limit(status).map(Duration::from_secs),
        };
        let previous = self.limits_snapshot();
        if let Ok(mut limits) = self.limits.lock() {
            *limits = next;
        }
        self.unlimited.store(status.unlimited, Ordering::SeqCst);
        if let Ok(mut state) = self.state.lock() {
            state.persisted_tokens = state.persisted_tokens.max(status.spent_tokens);
            if status.spent_cost_usd.is_finite() && status.spent_cost_usd > 0.0 {
                state.persisted_cost_spent = state.persisted_cost_spent.max(status.spent_cost_usd);
            }
            if limit_increased(previous.token, next.token) {
                state.warned_tokens = false;
            }
            if limit_increased(previous.cost, next.cost) {
                state.warned_cost = false;
            }
            if limit_increased(previous.time, next.time) {
                state.warned_time = false;
            }
        }
    }

    /// Set the remaining wall-clock allowance without touching the cumulative
    /// elapsed base or token/cost spend. `None` keeps the clock unlimited.
    fn set_remaining_time(&self, remaining_secs: Option<u64>) {
        let total = remaining_secs
            .map(|remaining| Duration::from_secs(self.elapsed_secs().saturating_add(remaining)));
        if let Ok(mut limits) = self.limits.lock() {
            limits.time = total;
        }
    }

    fn remaining_time_secs(&self) -> Option<u64> {
        self.time_limit()
            .map(|limit| limit.saturating_sub(self.elapsed()).as_secs())
    }

    fn is_unlimited(&self) -> bool {
        self.unlimited.load(Ordering::SeqCst)
    }

    fn run_snapshot(&self) -> RunBudgetSnapshot {
        let limits = self.limits_snapshot();
        RunBudgetSnapshot {
            token_limit: limits.token,
            tokens_spent: self.spent(),
            cost_limit_usd: limits.cost,
            cost_spent_usd: self.cost_spent(),
            time_limit_secs: limits.time.map(|limit| limit.as_secs()),
            elapsed_secs: self.elapsed_secs(),
            unlimited: self.is_unlimited(),
        }
    }

    fn add_cost(&self, cost: f64) -> bool {
        let unlimited = self.is_unlimited();
        let cost_limit = self.cost_limit();
        if let Ok(mut state) = self.state.lock() {
            state.cost_spent += cost.max(0.0);
            let effective = state.cost_spent.max(state.persisted_cost_spent);
            return !unlimited && cost_limit.is_some_and(|limit| effective > limit);
        }
        true
    }

    fn exceeded_reason(&self) -> Option<&'static str> {
        if self.is_unlimited() {
            return None;
        }
        let limits = self.limits_snapshot();
        if limits.token.is_some_and(|limit| self.spent() >= limit) {
            return Some("tokens");
        }
        if let Ok(state) = self.state.lock()
            && limits.cost.is_some_and(|limit| {
                state.cost_spent.max(state.persisted_cost_spent) + state.reserved_cost >= limit
            })
        {
            return Some("cost");
        }
        if limits.time.is_some_and(|limit| self.elapsed() >= limit) {
            return Some("time");
        }
        None
    }

    fn warning(&self) -> Option<&'static str> {
        if self.is_unlimited() {
            return None;
        }
        let limits = self.limits_snapshot();
        let mut state = self.state.lock().ok()?;
        if let Some(limit) = limits.token
            && state.spent.max(state.persisted_tokens) >= limit.saturating_mul(8) / 10
            && !state.warned_tokens
        {
            state.warned_tokens = true;
            return Some("tokens");
        }
        if let Some(limit) = limits.cost
            && state.cost_spent.max(state.persisted_cost_spent) + state.reserved_cost >= limit * 0.8
            && !state.warned_cost
        {
            state.warned_cost = true;
            return Some("cost");
        }
        if let Some(limit) = limits.time
            && self.elapsed() >= limit.mul_f64(0.8)
            && !state.warned_time
        {
            state.warned_time = true;
            return Some("time");
        }
        None
    }

    fn spent(&self) -> u64 {
        self.state
            .lock()
            .map(|state| state.spent.max(state.persisted_tokens))
            .unwrap_or(0)
    }

    fn reserved_tokens(&self) -> u64 {
        self.state
            .lock()
            .map(|state| state.reserved_tokens)
            .unwrap_or(0)
    }

    fn exhausted(&self) -> bool {
        self.exceeded_reason().is_some()
    }

    fn cost_spent(&self) -> f64 {
        self.state
            .lock()
            .map(|state| state.cost_spent.max(state.persisted_cost_spent))
            .unwrap_or(0.0)
    }

    fn reserved_cost(&self) -> f64 {
        self.state
            .lock()
            .map(|state| state.reserved_cost)
            .unwrap_or(0.0)
    }

    fn elapsed(&self) -> Duration {
        let Ok(clock) = self.clock.lock() else {
            return Duration::ZERO;
        };
        let reference = clock.paused_at.unwrap_or_else(Instant::now);
        clock
            .elapsed_base
            .saturating_add(reference.saturating_duration_since(clock.started))
    }

    fn elapsed_secs(&self) -> u64 {
        self.elapsed().as_secs()
    }

    /// Stop the active wall clock. The run loop calls this while an auto pause
    /// waits for an operator, so operator decision time never consumes the
    /// cumulative wall-clock budget.
    fn pause_clock(&self) {
        if let Ok(mut clock) = self.clock.lock()
            && clock.paused_at.is_none()
        {
            clock.paused_at = Some(Instant::now());
        }
    }

    /// Resume the active wall clock after an operator resume. The paused
    /// interval is excluded from `elapsed_base` and from the deadline.
    fn resume_clock(&self) {
        let Ok(mut clock) = self.clock.lock() else {
            return;
        };
        let Some(paused_at) = clock.paused_at.take() else {
            return;
        };
        clock.elapsed_base = clock
            .elapsed_base
            .saturating_add(paused_at.saturating_duration_since(clock.started));
        clock.started = Instant::now();
    }

    fn is_clock_paused(&self) -> bool {
        self.clock
            .lock()
            .map(|clock| clock.paused_at.is_some())
            .unwrap_or(false)
    }

    /// Exact instant at which the wall-clock budget expires, using the same
    /// cumulative clock as `exceeded_reason`. `None` means no deadline (no time
    /// budget, unlimited, paused, or the cumulative allowance is spent).
    fn wall_clock_deadline(&self) -> Option<Instant> {
        if self.is_unlimited() {
            return None;
        }
        let limit = self.time_limit()?;
        let clock = self.clock.lock().ok()?;
        if clock.paused_at.is_some() {
            return None;
        }
        let remaining = limit.checked_sub(clock.elapsed_base)?;
        if remaining.is_zero() {
            return None;
        }
        Some(clock.started + remaining)
    }

    fn worker_cap(&self) -> usize {
        if let Some(slots) = &self.scaling_slots {
            return slots.targets().0;
        }
        self.worker_cap.load(Ordering::SeqCst)
    }

    fn set_worker_cap(&self, cap: usize) {
        if let Some(slots) = &self.scaling_slots {
            slots.restore_target_if_unmanaged(AgentRole::Worker, cap);
            if slots.managed() {
                return;
            }
        }
        self.worker_cap
            .store(cap.clamp(1, HARD_WORKER_CAP), Ordering::SeqCst);
    }

    fn expand_workers(&self, target: usize) {
        let target = target.clamp(1, HARD_WORKER_CAP);
        if let Some(slots) = &self.scaling_slots {
            if slots.managed() {
                return;
            }
            slots.raise_target(AgentRole::Worker, target);
        }
        self.worker_cap.fetch_max(target, Ordering::SeqCst);
    }

    fn scaling_managed(&self) -> bool {
        self.scaling_slots
            .as_ref()
            .is_some_and(|slots| slots.managed())
    }

    fn can_expand_workers(&self) -> bool {
        if self.is_unlimited() {
            return true;
        }
        let Some(limit) = self.token_limit() else {
            return true;
        };
        self.available_tokens()
            .is_some_and(|available| available >= limit.saturating_mul(20) / 100)
    }

    fn available_tokens(&self) -> Option<u64> {
        if self.is_unlimited() {
            return None;
        }
        let limit = self.token_limit()?;
        let state = self.state.lock().ok()?;
        Some(
            limit
                .saturating_sub(state.spent.max(state.persisted_tokens))
                .saturating_sub(state.reserved_tokens),
        )
    }

    fn reserve_tokens(&self, amount: u64) -> Option<TokenReservation<'_>> {
        if self.is_unlimited() {
            return None;
        }
        let limit = self.token_limit()?;
        let mut state = self.state.lock().ok()?;
        let committed = state
            .spent
            .max(state.persisted_tokens)
            .saturating_add(state.reserved_tokens);
        if committed.saturating_add(amount) > limit {
            return None;
        }
        state.reserved_tokens = state.reserved_tokens.saturating_add(amount);
        drop(state);
        Some(TokenReservation {
            budget: self,
            amount,
        })
    }

    fn reserve_cost(
        &self,
        input_tokens: u64,
        output_tokens: u64,
        prices: RolePrices,
    ) -> std::result::Result<Option<CostReservation<'_>>, ()> {
        if self.is_unlimited() {
            return Ok(None);
        }
        let Some(limit) = self.cost_limit() else {
            return Ok(None);
        };
        // Reserve conservatively: the cache mix is unknown before the call, so
        // all input is reserved at the highest configured input-side price.
        let worst_input_price = prices.input.max(prices.cache_read).max(prices.cache_write);
        let estimate = usage_cost(
            input_tokens,
            output_tokens,
            0,
            0,
            RolePrices {
                input: worst_input_price,
                output: prices.output,
                cache_read: worst_input_price,
                cache_write: worst_input_price,
            },
        );
        if !estimate.is_finite() || estimate <= 0.0 {
            return Ok(None);
        }
        let mut state = self.state.lock().map_err(|_| ())?;
        let committed = state.cost_spent.max(state.persisted_cost_spent) + state.reserved_cost;
        if committed + estimate > limit {
            return Err(());
        }
        state.reserved_cost += estimate;
        drop(state);
        Ok(Some(CostReservation {
            budget: self,
            amount: estimate,
        }))
    }

    fn reserve(&self, role: AgentRole) -> Option<usize> {
        if let Some(slots) = &self.scaling_slots
            && matches!(role, AgentRole::Worker | AgentRole::Labour)
        {
            return slots.try_reserve(role);
        }
        let mut state = self.state.lock().ok()?;
        let (counter, cap) = match role {
            AgentRole::Manager => (&mut state.managers, self.caps.managers),
            AgentRole::Worker => (&mut state.workers, self.worker_cap.load(Ordering::SeqCst)),
            AgentRole::Verifier => (&mut state.verifiers, 100),
            AgentRole::Labour => (&mut state.labour, self.caps.labour),
            AgentRole::Scout => (&mut state.scouts, SCOUT_CAP),
            AgentRole::Leader => return None,
        };
        if *counter >= cap {
            return None;
        }
        *counter += 1;
        Some(*counter)
    }

    fn reserve_slot(&self, role: AgentRole) -> Option<(usize, AgentSlot<'_>)> {
        let ordinal = self.reserve(role)?;
        Some((ordinal, AgentSlot { budget: self, role }))
    }

    fn release(&self, role: AgentRole) {
        if let Some(slots) = &self.scaling_slots
            && matches!(role, AgentRole::Worker | AgentRole::Labour)
        {
            slots.release(role);
            return;
        }
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let counter = match role {
            AgentRole::Manager => &mut state.managers,
            AgentRole::Worker => &mut state.workers,
            AgentRole::Verifier => &mut state.verifiers,
            AgentRole::Labour => &mut state.labour,
            AgentRole::Scout => &mut state.scouts,
            AgentRole::Leader => return,
        };
        *counter = counter.saturating_sub(1);
    }

    fn available(&self, role: AgentRole) -> usize {
        if let Some(slots) = &self.scaling_slots
            && matches!(role, AgentRole::Worker | AgentRole::Labour)
        {
            return slots.available(role);
        }
        let Ok(state) = self.state.lock() else {
            return 0;
        };
        let (active, cap) = match role {
            AgentRole::Manager => (state.managers, self.caps.managers),
            AgentRole::Worker => (state.workers, self.worker_cap.load(Ordering::SeqCst)),
            AgentRole::Verifier => (state.verifiers, 100),
            AgentRole::Labour => (state.labour, self.caps.labour),
            AgentRole::Scout => (state.scouts, SCOUT_CAP),
            AgentRole::Leader => return 0,
        };
        cap.saturating_sub(active)
    }
}

/// Bounded event scan page and ceiling for the no-progress tracker. A turn
/// never reads more than the ceiling, so a large session log cannot stall the
/// provider loop.
const AUTO_BUDGET_PROGRESS_SCAN_PAGE: u32 = 500;
const AUTO_BUDGET_PROGRESS_SCAN_MAX_EVENTS: usize = 5_000;

/// Top-level Leader auto-budget controller. It owns only the policy copy, the
/// persisted operational state, and the bounded no-progress tracker. Extension
/// and pause decisions are deterministic; no model call is involved.
#[derive(Debug, Clone)]
pub(in crate::agent) struct AutoBudgetRuntime {
    policy: AutoBudgetPolicy,
    state: SessionAutoBudgetState,
    tracker: crate::auto_progress::ProgressTracker,
    /// Cleared when an operator switches the live session away from `auto`.
    /// A stale runtime never extends, pauses, or escalates after that switch.
    active: bool,
    /// One warning per threshold crossing. Cleared when the ratios recover or
    /// an auto extension succeeds.
    warned_low: bool,
    /// Only the top-level Leader run owns cumulative turns and the no-progress
    /// tracker. Worker/Labour/Verifier runtimes may extend the shared budget at
    /// a request boundary, but they never advance or persist those fields.
    owns_turns: bool,
}

impl AutoBudgetRuntime {
    pub(in crate::agent) fn from_status(
        session: &Session,
        status: &SessionBudgetStatus,
    ) -> Option<Self> {
        if status.mode != BudgetMode::Auto || status.unlimited {
            return None;
        }
        let policy = status.policy.clone().unwrap_or_default();
        let mut state = status.state.clone().unwrap_or_default();
        let tracker = load_progress_tracker(session, &state);
        state.turns_without_progress = tracker.turns_without_progress();
        state.last_progress_seq = tracker.last_progress_seq();
        Some(Self {
            policy,
            state,
            tracker,
            active: true,
            warned_low: false,
            owns_turns: true,
        })
    }

    /// Auto sessions use the policy's per-run turn ceiling, not the provider
    /// adapter's global default. The hard clamp is part of the policy contract.
    pub(in crate::agent) fn per_run_turn_limit(&self) -> Option<u32> {
        (self.policy.max_turns_per_run > 0).then(|| self.policy.max_turns_per_run.clamp(1, 200))
    }

    /// Cumulative provider-turn ordinal for the current top-level session.
    pub(in crate::agent) fn current_turn(&self) -> u32 {
        self.state.total_turns
    }

    fn no_progress_policy(&self) -> crate::auto_progress::NoProgressPolicy {
        let action = match self.policy.no_progress_action {
            vp_protocol::types::NoProgressAction::Pause => {
                crate::auto_progress::NoProgressAction::Pause
            }
            vp_protocol::types::NoProgressAction::Escalate => {
                crate::auto_progress::NoProgressAction::Escalate
            }
        };
        crate::auto_progress::NoProgressPolicy::new(self.policy.no_progress_turns, action)
    }

    fn sync_state_from_tracker(&mut self) {
        self.state.turns_without_progress = self.tracker.turns_without_progress();
        self.state.last_progress_seq = self.tracker.last_progress_seq();
        if let Ok(value) = serde_json::to_value(&self.tracker) {
            self.state.progress = Some(value);
        }
    }

    /// Merge a fresh store/engine status into the live runtime state while
    /// preserving the in-run tracker snapshot and monotonic counters.
    fn absorb_status(&mut self, status: &SessionBudgetStatus) {
        if let Some(policy) = &status.policy {
            self.policy = policy.clone();
        }
        if let Some(state) = &status.state {
            let progress = self.state.progress.clone();
            let total_turns = self.state.total_turns;
            let elapsed_secs = self.state.elapsed_secs;
            let paused_reason = self.state.paused_reason.clone();
            let paused_at = self.state.paused_at.clone();
            self.state = state.clone();
            self.state.progress = progress;
            self.state.total_turns = self.state.total_turns.max(total_turns);
            self.state.elapsed_secs = self.state.elapsed_secs.max(elapsed_secs);
            if self.state.paused_reason.is_none() {
                self.state.paused_reason = paused_reason;
                self.state.paused_at = paused_at;
            }
            self.sync_state_from_tracker();
        }
    }

    async fn persist(&mut self, engine: &Engine, session_id: &str) -> Result<()> {
        self.sync_state_from_tracker();
        engine
            .update_session_auto_budget_state(session_id, self.state.clone())
            .await?;
        Ok(())
    }

    /// One bounded forecast warning per threshold crossing. It is driven by the
    /// session policy's `warn_at_ratio`, not the generic 80% spent heuristic.
    async fn maybe_warn_low_runway(
        &mut self,
        engine: &Engine,
        session_id: &str,
        status: &SessionBudgetStatus,
    ) -> Result<()> {
        let low = auto_budget_below_warn_ratio(status, &self.policy);
        if !low {
            self.warned_low = false;
            return Ok(());
        }
        if self.warned_low {
            return Ok(());
        }
        let dimensions = json!({
            "tokens": budget_dimension_u64(
                status.remaining_tokens,
                status.effective_token_budget,
            ),
            "cost": budget_dimension_f64(
                status.remaining_cost_usd,
                status.effective_cost_budget_usd,
            ),
            "time": budget_dimension_u64(
                status.remaining_secs,
                status.effective_time_budget_secs,
            ),
        });
        engine
            .append_event(
                session_id,
                "session.budget.forecast_warning",
                json!({
                    "schema": "verlinpark.auto_budget_warning/v1",
                    "warn_at_ratio": self.policy.warn_at_ratio,
                    "forecast": status.forecast,
                    "dimensions": dimensions,
                    "total_turns": self.state.total_turns,
                    "extensions": self.state.extensions,
                }),
            )
            .await?;
        self.warned_low = true;
        Ok(())
    }

    /// Load an Auto runtime for any role. `owns_turns` is true only for the
    /// top-level Leader run; every other role gets request-fit extension
    /// without the cumulative turn/no-progress state machine.
    pub(in crate::agent) async fn load_for(
        engine: &Engine,
        session: &Session,
        owns_turns: bool,
    ) -> Result<Option<Self>> {
        let status = engine.session_budget(&session.id).await?;
        Ok(Self::from_status(session, &status).map(|mut runtime| {
            runtime.owns_turns = owns_turns;
            runtime
        }))
    }

    /// True while the session is still in an auto budget mode. A stale runtime
    /// becomes inactive when an operator switches to fixed/unlimited.
    pub(in crate::agent) fn is_active(&self) -> bool {
        self.active
    }

    fn pause_details(
        status: Option<&SessionBudgetStatus>,
        extra: serde_json::Value,
    ) -> serde_json::Value {
        let budget = status.map(|status| {
            json!({
                "effective_token_budget": status.effective_token_budget,
                "effective_cost_budget_usd": status.effective_cost_budget_usd,
                "effective_time_budget_secs": status.effective_time_budget_secs,
                "hard_token_cap": status.hard_token_cap,
                "hard_cost_cap_usd": status.hard_cost_cap_usd,
                "hard_wall_clock_secs": status.hard_wall_clock_secs,
                "remaining_tokens": status.remaining_tokens,
                "remaining_cost_usd": status.remaining_cost_usd,
                "remaining_secs": status.remaining_secs,
            })
        });
        json!({
            "schema": "verlinpark.auto_budget_pause/v1",
            "forecast": status.map(|status| status.forecast.clone()),
            "budget": budget,
            "details": extra,
        })
    }

    /// Bounded evidence for a request-fit pause. It carries every budget
    /// dimension so a cost-only or time-only policy is as diagnosable as the
    /// original token-only path.
    fn request_fit_pause_details(
        &self,
        missing: &[&'static str],
        needed: u64,
        status: &SessionBudgetStatus,
        reserved_tokens: u64,
    ) -> serde_json::Value {
        json!({
            "code": "AUTO_BUDGET_CAP_REACHED",
            "missing": missing,
            "request_estimate": needed,
            "remaining_tokens": status.remaining_tokens,
            "reserved_tokens": reserved_tokens,
            "hard_token_cap": status.hard_token_cap,
            "remaining_cost_usd": status.remaining_cost_usd,
            "hard_cost_cap_usd": status.hard_cost_cap_usd,
            "remaining_secs": status.remaining_secs,
            "hard_wall_clock_secs": status.hard_wall_clock_secs,
            "extensions": self.state.extensions,
        })
    }

    /// Pause at a safe turn boundary and wait for the operator to resume. The
    /// run is not finalized as failed and no provider/tool call is made while
    /// paused. Returns `false` when the run was cancelled instead of resumed.
    #[allow(clippy::too_many_arguments)]
    async fn pause_and_wait(
        &mut self,
        engine: &Engine,
        session: &Session,
        spec: &AgentSpec,
        control: &RunControl,
        budget: &SessionBudget,
        reason: &str,
        status: Option<&SessionBudgetStatus>,
        details: serde_json::Value,
    ) -> Result<bool> {
        // Mark the acting agent before the session projection flips to
        // `paused`, so a reader can never observe a paused session with an
        // agent still advertising `running`. Data-path sessions always have a
        // Leader row; a bare test/service session may not.
        if engine
            .list_agents(&session.id)
            .await?
            .iter()
            .any(|agent| agent.id == spec.id)
        {
            engine.update_agent_status(&spec.id, "paused").await?;
        }
        if let Err(error) = self
            .pause(engine, session, control, budget, reason, status, details)
            .await
        {
            if let Err(status_error) = engine.update_agent_status(&spec.id, "failed").await {
                tracing::warn!(
                    %status_error,
                    agent_id = %spec.id,
                    "failed to mark the agent failed after an auto-budget pause error"
                );
            }
            return Err(error);
        }
        // Stop the active wall clock before the wait. The guard keeps repeated
        // pause transitions idempotent; `resume_clock` shifts the run clock
        // forward by exactly the paused interval.
        if !budget.is_clock_paused() {
            budget.pause_clock();
        }
        // A paused session has no wall-clock deadline; an operator decision
        // must not race a preemption timer that was armed before the pause.
        control.arm_preemption_deadline(None, control.preemption_policy());
        let resumed = wait_for_task_resume(engine, &session.id, spec, control).await?;
        budget.resume_clock();
        control.arm_preemption_deadline(budget.wall_clock_deadline(), control.preemption_policy());
        if !resumed {
            return Ok(false);
        }
        // Repair the auto-pause/operator-resume status race. The serialized
        // pause writes `paused` under `finalized`; an operator resume can still
        // land immediately after that lock is released, so re-assert the
        // running projection when the run is active again.
        if !control.is_paused() && !control.is_cancelled() && !control.is_preempted() {
            engine.update_session_status(&session.id, "running").await?;
            if engine
                .list_agents(&session.id)
                .await?
                .iter()
                .any(|agent| agent.id == spec.id)
            {
                engine.update_agent_status(&spec.id, "running").await?;
            }
        }
        if self.owns_turns {
            self.clear_paused_after_operator_resume(engine, &session.id)
                .await?;
        } else {
            self.clear_shared_pause_marker(engine, &session.id, reason)
                .await?;
        }
        Ok(true)
    }

    /// Record one auto pause and persist the bounded state. Exposed separately
    /// so a non-turn-scoped plan run can pause without inventing a wait loop.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::agent) async fn pause(
        &mut self,
        engine: &Engine,
        session: &Session,
        control: &RunControl,
        budget: &SessionBudget,
        reason: &str,
        status: Option<&SessionBudgetStatus>,
        details: serde_json::Value,
    ) -> Result<()> {
        let now = vp_protocol::now_rfc3339();
        self.state.paused_reason = Some(reason.to_string());
        self.state.paused_at = Some(now.clone());
        self.state.elapsed_secs = self.state.elapsed_secs.max(budget.elapsed_secs());
        if let Some(status) = status {
            self.state.last_forecast = Some(status.forecast.clone());
        }
        // Serialize the pause state transition and the persisted status with
        // operator pause/resume/finalize (all take `control.finalized`). Without
        // this lock an operator resume can write `running` and then be
        // overwritten by this pause's `paused` status write.
        let finalized = control.finalized.lock().await;
        if finalized.is_some() {
            anyhow::bail!(
                "run was already finalized before the auto-budget pause could be recorded"
            );
        }
        control.pause();
        // A non-owner runtime (Worker/Labour/Verifier) must never write its
        // run-start copy of the Leader-owned turn/no-progress state over newer
        // persisted state. Merge only the session-wide pause marker into the
        // newest row; the Leader runtime keeps its full authoritative write.
        let persisted = if self.owns_turns {
            self.sync_state_from_tracker();
            self.state.clone()
        } else {
            let current = engine.session_budget(&session.id).await?;
            let mut state = current.state.clone().unwrap_or_default();
            state.paused_reason = Some(reason.to_string());
            state.paused_at = Some(now.clone());
            state.elapsed_secs = state.elapsed_secs.max(budget.elapsed_secs());
            if let Some(status) = status {
                state.last_forecast = Some(status.forecast.clone());
            }
            state
        };
        self.state.paused_reason = persisted.paused_reason.clone();
        self.state.paused_at = persisted.paused_at.clone();
        let mut payload = Self::pause_details(status, details);
        if let Some(object) = payload.as_object_mut() {
            object.insert("reason".into(), json!(reason));
            object.insert("session_id".into(), json!(session.id));
            object.insert("paused_at".into(), json!(now));
            object.insert("total_turns".into(), json!(persisted.total_turns));
            object.insert("elapsed_secs".into(), json!(persisted.elapsed_secs));
            object.insert("extensions".into(), json!(persisted.extensions));
        }
        // Append the pause event before publishing the paused projection so a
        // cancelled/dropped run cannot leave a paused session with no
        // `session.auto_paused` evidence.
        engine
            .update_session_auto_budget_state_with_event(
                &session.id,
                persisted,
                SESSION_AUTO_PAUSED_EVENT,
                payload,
            )
            .await?;
        engine.update_session_status(&session.id, "paused").await?;
        drop(finalized);
        Ok(())
    }

    /// Best-effort clear of a pause marker written by a non-owner runtime after
    /// the shared run resumes. It never resets the Leader's progress tracker and
    /// only clears the marker when it still matches this runtime's reason.
    async fn clear_shared_pause_marker(
        &mut self,
        engine: &Engine,
        session_id: &str,
        reason: &str,
    ) -> Result<()> {
        self.state.paused_reason = None;
        self.state.paused_at = None;
        let status = engine.session_budget(session_id).await?;
        let Some(mut state) = status.state.clone() else {
            return Ok(());
        };
        if state.paused_reason.as_deref() != Some(reason) {
            return Ok(());
        }
        state.paused_reason = None;
        state.paused_at = None;
        engine
            .update_session_auto_budget_state_with_event(
                session_id,
                state,
                SESSION_AUTO_RESUMED_EVENT,
                json!({
                    "schema": "verlinpark.auto_resume/v1",
                    "reason": reason,
                    "operator_reset": false,
                    "source": "shared_request_fit",
                }),
            )
            .await?;
        Ok(())
    }

    async fn clear_paused_after_operator_resume(
        &mut self,
        engine: &Engine,
        session_id: &str,
    ) -> Result<()> {
        let Some(previous_reason) = self.state.paused_reason.clone() else {
            return Ok(());
        };
        let previous_turns = self.tracker.reset_on_operator_resume();
        self.state.paused_reason = None;
        self.state.paused_at = None;
        self.sync_state_from_tracker();
        engine
            .update_session_auto_budget_state_with_event(
                session_id,
                self.state.clone(),
                SESSION_AUTO_RESUMED_EVENT,
                json!({
                    "schema": "verlinpark.auto_resume/v1",
                    "reason": previous_reason,
                    "operator_reset": true,
                    "previous_turns_without_progress": previous_turns,
                    "total_turns": self.state.total_turns,
                    "elapsed_secs": self.state.elapsed_secs,
                }),
            )
            .await?;
        Ok(())
    }

    /// Run before every top-level Leader provider call. Returns `false` when
    /// the run was cancelled while paused.
    pub(in crate::agent) async fn before_turn(
        &mut self,
        engine: &Engine,
        session: &Session,
        spec: &AgentSpec,
        control: &RunControl,
        budget: &SessionBudget,
    ) -> Result<bool> {
        // Worker/Labour/Verifier runtimes never own cumulative turns or the
        // no-progress tracker; their provider calls use `ensure_request_fits`
        // only. This guard keeps a future call site from accidentally making a
        // child run advance Leader state.
        if !self.owns_turns {
            return Ok(true);
        }
        loop {
            if control.is_cancelled() || control.is_preempted() {
                return Ok(false);
            }
            let status = engine.session_budget(&session.id).await?;
            budget.apply_status(&status);
            self.absorb_status(&status);
            self.state.elapsed_secs = budget.elapsed_secs();
            // Every turn re-arms the exact remaining cumulative window so a
            // top-up (or a newly extended window) takes effect immediately.
            control
                .arm_preemption_deadline(budget.wall_clock_deadline(), control.preemption_policy());

            if status.mode != BudgetMode::Auto || status.unlimited {
                // An explicit operator switch to fixed/unlimited is honored at
                // the next turn. Auto never selects unlimited itself.
                self.active = false;
                self.persist(engine, &session.id).await?;
                return Ok(true);
            }
            self.active = true;
            self.maybe_warn_low_runway(engine, &session.id, &status)
                .await?;

            if let Some(max_total) = self.policy.max_total_turns
                && self.state.total_turns >= max_total
            {
                let details = json!({
                    "limit": max_total,
                    "total_turns": self.state.total_turns,
                });
                if !self
                    .pause_and_wait(
                        engine,
                        session,
                        spec,
                        control,
                        budget,
                        "max_total_turns",
                        Some(&status),
                        details,
                    )
                    .await?
                {
                    return Ok(false);
                }
                continue;
            }

            let mut effective = status.clone();
            if auto_budget_needs_extension(
                &status,
                &self.policy,
                self.state.elapsed_secs,
                self.state.total_turns,
            ) {
                let request = auto_budget_extension_request(
                    &status,
                    &self.policy,
                    self.state.elapsed_secs,
                    self.state.total_turns,
                );
                let result = engine
                    .extend_session_auto_budget(&session.id, request)
                    .await?;
                budget.apply_status(&result.budget);
                self.absorb_status(&result.budget);
                self.state.elapsed_secs = budget.elapsed_secs();
                control.arm_preemption_deadline(
                    budget.wall_clock_deadline(),
                    control.preemption_policy(),
                );
                effective = result.budget.clone();
                if result.extended {
                    self.warned_low = false;
                }
                if !result.extended {
                    let details = json!({
                        "code": "AUTO_BUDGET_CAP_REACHED",
                        "missing": budget_missing_dimensions(&effective),
                        "extensions": self.state.extensions,
                    });
                    if !self
                        .pause_and_wait(
                            engine,
                            session,
                            spec,
                            control,
                            budget,
                            "budget_cap",
                            Some(&effective),
                            details,
                        )
                        .await?
                    {
                        return Ok(false);
                    }
                    continue;
                }
            }

            if budget.exhausted() {
                let details = json!({
                    "missing": budget_missing_dimensions(&effective),
                    "extensions": self.state.extensions,
                });
                if !self
                    .pause_and_wait(
                        engine,
                        session,
                        spec,
                        control,
                        budget,
                        "budget_cap",
                        Some(&effective),
                        details,
                    )
                    .await?
                {
                    return Ok(false);
                }
                continue;
            }

            self.state.total_turns = self.state.total_turns.saturating_add(1);
            self.state.elapsed_secs = budget.elapsed_secs();
            self.state.last_forecast = Some(effective.forecast.clone());
            self.persist(engine, &session.id).await?;
            return Ok(true);
        }
    }

    /// Ensure one concrete provider request fits the current Auto budget.
    ///
    /// A fresh session has no forecast samples, so `before_turn` may see a
    /// healthy ratio while the first request estimate is already larger than
    /// the initial allowance. Extend before the reservation, or pause at the
    /// hard cap; never let a call fail as a generic budget error.
    ///
    /// Token fit applies to every role. Cost/time fit applies to child runs:
    /// the top-level Leader's per-turn runway extension owns those dimensions,
    /// while a Worker/Labour/Manager/Scout/Verifier call could otherwise start
    /// below a hard cost or wall-clock cap between Leader turns.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::agent) async fn ensure_request_fits(
        &mut self,
        engine: &Engine,
        config: &AgentConfig,
        session: &Session,
        spec: &AgentSpec,
        control: &RunControl,
        budget: &SessionBudget,
        input_estimate: u64,
        min_output: u64,
    ) -> Result<bool> {
        if !self.active {
            return Ok(true);
        }
        let needed = input_estimate.saturating_add(min_output);
        loop {
            if control.is_cancelled() || control.is_preempted() {
                return Ok(false);
            }
            let status = engine.session_budget(&session.id).await?;
            budget.apply_status(&status);
            self.absorb_status(&status);
            if status.mode != BudgetMode::Auto || status.unlimited {
                self.active = false;
                return Ok(true);
            }

            let mut request = AutoBudgetExtension {
                reason: Some("request_fit".to_string()),
                forecast: Some(status.forecast.clone()),
                ..AutoBudgetExtension::default()
            };
            let mut missing: Vec<&'static str> = Vec::new();

            // Other agents in the same plan run hold reservations against the
            // shared SessionBudget. The store reports spend only, so subtract
            // live reservations here; otherwise parallel Workers can each see
            // the same headroom and one of them fails the later reservation.
            if let Some(remaining) = status.remaining_tokens {
                let reserved = budget.reserved_tokens();
                let available = remaining.saturating_sub(reserved);
                if available < needed {
                    if status.hard_token_cap.is_none() {
                        // Token usage is bounded by an effective budget but
                        // there is no extendable hard cap. Pause rather than
                        // silently failing.
                        let details =
                            self.request_fit_pause_details(&["tokens"], needed, &status, reserved);
                        if !self
                            .pause_and_wait(
                                engine,
                                session,
                                spec,
                                control,
                                budget,
                                "budget_cap",
                                Some(&status),
                                details,
                            )
                            .await?
                        {
                            return Ok(false);
                        }
                        continue;
                    }
                    request.requested_token_extension =
                        Some(needed.saturating_sub(available).max(1));
                    missing.push("tokens");
                }
            }

            // Cost and wall-clock request-fit applies to every role, including
            // the top-level Leader. The before-turn runway extension can miss
            // the first call of a fresh Auto session (no forecast cost sample
            // yet) or a hard cap reached between boundary checks, which would
            // otherwise turn into a generic BudgetExceeded instead of an
            // Auto extension/pause.
            let prices = role_prices(config, spec.role);
            let request_cost_estimate = usage_cost(input_estimate, min_output, 0, 0, prices);
            if let Some(remaining) = status.remaining_cost_usd {
                let forecast = status.forecast.avg_cost_usd_per_call;
                let forecast = if forecast.is_finite() && forecast > 0.0 {
                    forecast
                } else {
                    0.0
                };
                let estimate = forecast.max(if request_cost_estimate.is_finite() {
                    request_cost_estimate.max(0.0)
                } else {
                    0.0
                });
                let available = (remaining - budget.reserved_cost()).max(0.0);
                let short = if estimate > 0.0 {
                    // The forecast is the average of recent calls and the
                    // request cost estimate covers the first call before any
                    // forecast exists; one more call must fit the stricter of
                    // the two.
                    available + f64::EPSILON < estimate
                } else {
                    // No usable price sample: only an exhausted cost budget is
                    // an unambiguous cap hit.
                    available <= 0.0
                };
                if short {
                    if status.hard_cost_cap_usd.is_none() {
                        let details = self.request_fit_pause_details(
                            &["cost"],
                            needed,
                            &status,
                            budget.reserved_tokens(),
                        );
                        if !self
                            .pause_and_wait(
                                engine,
                                session,
                                spec,
                                control,
                                budget,
                                "budget_cap",
                                Some(&status),
                                details,
                            )
                            .await?
                        {
                            return Ok(false);
                        }
                        continue;
                    }
                    let required = if estimate > 0.0 {
                        (estimate - available).max(0.01)
                    } else {
                        0.01
                    };
                    request.requested_cost_extension_usd = Some(required);
                    missing.push("cost");
                }
            }
            // The top-level Leader owns the cumulative runway extension in
            // `before_turn`; request-fit only guards the last second between
            // boundary checks so a slow decision cannot start a call with an
            // already-expired clock. Child roles still need a fixed runway
            // because they never run the Leader turn state machine.
            let min_time_runway = if self.owns_turns {
                1
            } else {
                MIN_CHILD_REQUEST_TIME_RUNWAY_SECS
            };
            if let Some(remaining) = status.remaining_secs
                && remaining < min_time_runway
            {
                if status.hard_wall_clock_secs.is_none() {
                    let details = self.request_fit_pause_details(
                        &["time"],
                        needed,
                        &status,
                        budget.reserved_tokens(),
                    );
                    if !self
                        .pause_and_wait(
                            engine,
                            session,
                            spec,
                            control,
                            budget,
                            "budget_cap",
                            Some(&status),
                            details,
                        )
                        .await?
                    {
                        return Ok(false);
                    }
                    continue;
                }
                request.requested_wall_clock_extension_secs = Some(min_time_runway - remaining);
                missing.push("time");
            }

            if missing.is_empty() {
                return Ok(true);
            }

            let requested_tokens = request.requested_token_extension.is_some();
            let requested_cost = request.requested_cost_extension_usd.is_some();
            let requested_time = request.requested_wall_clock_extension_secs.is_some();
            let result = engine
                .extend_session_auto_budget(&session.id, request)
                .await?;
            budget.apply_status(&result.budget);
            self.absorb_status(&result.budget);
            control
                .arm_preemption_deadline(budget.wall_clock_deadline(), control.preemption_policy());
            if result.extended {
                self.warned_low = false;
                // A requested dimension that did not move is at its ceiling or
                // cannot be extended. Continuing would start the call below a
                // hard cap even if another dimension extended successfully.
                let stuck = (requested_tokens
                    && !option_increased(result.old_token_budget, result.new_token_budget))
                    || (requested_cost
                        && !option_increased(
                            result.old_cost_budget_usd,
                            result.new_cost_budget_usd,
                        ))
                    || (requested_time
                        && !option_increased(
                            result.old_time_budget_secs,
                            result.new_time_budget_secs,
                        ));
                if stuck {
                    let details = self.request_fit_pause_details(
                        &missing,
                        needed,
                        &result.budget,
                        budget.reserved_tokens(),
                    );
                    if !self
                        .pause_and_wait(
                            engine,
                            session,
                            spec,
                            control,
                            budget,
                            "budget_cap",
                            Some(&result.budget),
                            details,
                        )
                        .await?
                    {
                        return Ok(false);
                    }
                }
                continue;
            }
            let details = self.request_fit_pause_details(
                &missing,
                needed,
                &result.budget,
                budget.reserved_tokens(),
            );
            if !self
                .pause_and_wait(
                    engine,
                    session,
                    spec,
                    control,
                    budget,
                    "budget_cap",
                    Some(&result.budget),
                    details,
                )
                .await?
            {
                return Ok(false);
            }
        }
    }

    /// Finalize one completed top-level Leader turn: bounded event scan,
    /// tracker persistence, and the deterministic pause/escalate decision.
    /// Returns `false` when a no-progress pause was cancelled.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::agent) async fn finish_turn(
        &mut self,
        engine: &Engine,
        session: &Session,
        spec: &AgentSpec,
        control: &RunControl,
        budget: &SessionBudget,
        turn: u32,
        allow_pause: bool,
    ) -> Result<bool> {
        if !self.active || !self.owns_turns {
            return Ok(true);
        }
        self.state.total_turns = self.state.total_turns.max(turn);
        let mut cursor = self
            .tracker
            .scan_floor_seq()
            .max(self.tracker.last_observed_seq());
        let mut scanned = 0usize;
        let mut truncated = false;
        let mut progress_seen = false;
        loop {
            let page = engine
                .list_events(session.id.clone(), cursor, AUTO_BUDGET_PROGRESS_SCAN_PAGE)
                .await?;
            if page.is_empty() {
                break;
            }
            let page_len = page.len();
            let mut advanced = false;
            for event in &page {
                if event.seq <= cursor {
                    continue;
                }
                let outcome = self.tracker.observe(event, u64::from(turn));
                progress_seen |= outcome.is_progress();
                cursor = event.seq;
                advanced = true;
                scanned = scanned.saturating_add(1);
                if scanned >= AUTO_BUDGET_PROGRESS_SCAN_MAX_EVENTS {
                    truncated = true;
                    break;
                }
            }
            if truncated || !advanced || page_len < AUTO_BUDGET_PROGRESS_SCAN_PAGE as usize {
                break;
            }
        }
        let count = self.tracker.finish_turn(u64::from(turn));
        self.state.total_turns = self.state.total_turns.max(turn);
        self.state.turns_without_progress = count;
        self.state.elapsed_secs = budget.elapsed_secs();
        self.sync_state_from_tracker();
        let policy = self.no_progress_policy();
        self.persist(engine, &session.id).await?;

        // A capped window without any progress evidence is incomplete input.
        // Never pause or escalate on it; persist the advanced cursor and let a
        // later, complete window decide. This prevents a large event backlog
        // from creating a false no-progress stop.
        if truncated && !progress_seen {
            engine
                .append_event(
                    &session.id,
                    "session.auto_state_warning",
                    json!({
                        "schema": "verlinpark.auto_progress_scan/v1",
                        "code": "NO_PROGRESS_SCAN_TRUNCATED",
                        "scanned_events": scanned,
                        "cursor": cursor,
                        "threshold": policy.no_progress_turns,
                        "total_turns": self.state.total_turns,
                        "turns_without_progress": count,
                    }),
                )
                .await?;
            return Ok(true);
        }

        let decision = self.tracker.decide(&policy);
        // After every planned task is completed/skipped, the top-level Leader
        // may still need a few read-only turns to produce its final summary.
        // That finish window is bounded; the normal no-progress pause resumes
        // after it, and budget/turn/time caps are unchanged.
        const PLAN_COMPLETE_GRACE_TURNS: u32 = 3;
        let plan_complete_grace = spec.task_id.is_none()
            && spec.role == AgentRole::Leader
            && matches!(
                decision,
                crate::auto_progress::NoProgressDecision::Pause
                    | crate::auto_progress::NoProgressDecision::Escalate
            )
            && engine.plan_is_complete(&session.id).await.unwrap_or(false);
        let within_plan_complete_grace = plan_complete_grace
            && count
                <= policy
                    .no_progress_turns
                    .saturating_add(PLAN_COMPLETE_GRACE_TURNS);

        match decision {
            crate::auto_progress::NoProgressDecision::Pause
                if allow_pause && !within_plan_complete_grace =>
            {
                let mut evidence = self.tracker.event_payload(&policy);
                if let Some(object) = evidence.as_object_mut() {
                    object.insert("scan_truncated".into(), json!(truncated));
                    object.insert("scan_events".into(), json!(scanned));
                    object.insert("total_turns".into(), json!(self.state.total_turns));
                }
                if !self
                    .pause_and_wait(
                        engine,
                        session,
                        spec,
                        control,
                        budget,
                        "no_progress",
                        None,
                        evidence,
                    )
                    .await?
                {
                    return Ok(false);
                }
            }
            crate::auto_progress::NoProgressDecision::Escalate
                if count == policy.no_progress_turns && !within_plan_complete_grace =>
            {
                let summary = self.tracker.summary(&policy);
                let message = format!(
                    "auto budget no-progress: {count} completed turn(s) without durable progress \
                     (threshold {}); last progress seq {}; evidence count {}; operator action required",
                    policy.no_progress_turns, summary.last_progress_seq, summary.evidence_count
                );
                engine
                    .record_coordination_note(
                        &session.id,
                        "escalate",
                        "warning",
                        spec.task_id.as_deref(),
                        None,
                        None,
                        &spec.id,
                        &spec.name,
                        Some(spec.role.as_str()),
                        &message,
                    )
                    .await?;
            }
            _ => {}
        }
        Ok(true)
    }
}

fn load_progress_tracker(
    session: &Session,
    state: &SessionAutoBudgetState,
) -> crate::auto_progress::ProgressTracker {
    state
        .progress
        .as_ref()
        .and_then(|value| {
            serde_json::from_value::<crate::auto_progress::ProgressTracker>(value.clone()).ok()
        })
        .map(crate::auto_progress::ProgressTracker::normalized)
        .filter(|tracker| !tracker.session_id().is_empty() && tracker.session_id() == session.id)
        .unwrap_or_else(|| crate::auto_progress::ProgressTracker::new(session.id.clone(), None))
}

fn auto_budget_needs_extension(
    status: &SessionBudgetStatus,
    policy: &AutoBudgetPolicy,
    elapsed_secs: u64,
    total_turns: u32,
) -> bool {
    let min_runway = policy.min_runway_turns.max(1);
    // Only a dimension with a resolved hard cap can be auto-extended. A low
    // runway on an uncapped effective budget (for example a time-only policy
    // with a bounded initial token budget) must not trigger a CapReached pause.
    let token_runway_below = status.hard_token_cap.is_some()
        && auto_token_runway_turns(status).is_some_and(|runway| runway < min_runway);
    let cost_runway_below = status.hard_cost_cap_usd.is_some()
        && auto_cost_runway_turns(status, policy).is_some_and(|runway| runway < min_runway);
    let time_runway_below = status.hard_wall_clock_secs.is_some()
        && auto_time_runway_turns(status, policy, elapsed_secs, total_turns)
            .is_some_and(|runway| runway < min_runway);
    if token_runway_below || cost_runway_below || time_runway_below {
        return true;
    }
    let ratios = [
        status
            .hard_token_cap
            .is_some()
            .then(|| remaining_ratio(status.remaining_tokens, status.effective_token_budget))
            .flatten(),
        status
            .hard_cost_cap_usd
            .is_some()
            .then(|| {
                remaining_cost_ratio(status.remaining_cost_usd, status.effective_cost_budget_usd)
            })
            .flatten(),
        status
            .hard_wall_clock_secs
            .is_some()
            .then(|| remaining_ratio(status.remaining_secs, status.effective_time_budget_secs))
            .flatten(),
    ];
    ratios
        .into_iter()
        .flatten()
        .any(|ratio| ratio <= policy.pause_at_ratio)
}

fn auto_budget_below_warn_ratio(status: &SessionBudgetStatus, policy: &AutoBudgetPolicy) -> bool {
    let ratios = [
        remaining_ratio(status.remaining_tokens, status.effective_token_budget),
        remaining_cost_ratio(status.remaining_cost_usd, status.effective_cost_budget_usd),
        remaining_ratio(status.remaining_secs, status.effective_time_budget_secs),
    ];
    ratios
        .into_iter()
        .flatten()
        .any(|ratio| ratio <= policy.warn_at_ratio)
}

fn remaining_ratio(remaining: Option<u64>, budget: Option<u64>) -> Option<f64> {
    match (remaining, budget) {
        (Some(remaining), Some(budget)) if budget > 0 => Some(remaining as f64 / budget as f64),
        _ => None,
    }
}

fn remaining_cost_ratio(remaining: Option<f64>, budget: Option<f64>) -> Option<f64> {
    match (remaining, budget) {
        (Some(remaining), Some(budget)) if budget > 0.0 => Some(remaining / budget),
        _ => None,
    }
}

fn budget_dimension_u64(remaining: Option<u64>, budget: Option<u64>) -> serde_json::Value {
    json!({
        "remaining": remaining,
        "budget": budget,
        "ratio": remaining_ratio(remaining, budget),
    })
}

fn budget_dimension_f64(remaining: Option<f64>, budget: Option<f64>) -> serde_json::Value {
    json!({
        "remaining": remaining,
        "budget": budget,
        "ratio": remaining_cost_ratio(remaining, budget),
    })
}

/// Deterministic seconds-per-turn estimate for the wall-clock runway. The first
/// turn has no observed history, so it uses a bounded policy estimate instead
/// of assuming every turn is free.
fn auto_turn_seconds(
    status: &SessionBudgetStatus,
    policy: &AutoBudgetPolicy,
    elapsed_secs: u64,
    total_turns: u32,
) -> u64 {
    if total_turns > 0 && elapsed_secs > 0 {
        return (elapsed_secs / u64::from(total_turns)).max(1);
    }
    let initial = status
        .effective_time_budget_secs
        .or(policy.initial_wall_clock_secs)
        .unwrap_or(1);
    let turns = if policy.max_turns_per_run > 0 {
        policy.max_turns_per_run
    } else {
        policy.no_progress_turns.max(1)
    };
    (initial / u64::from(turns)).max(1)
}

fn auto_time_runway_turns(
    status: &SessionBudgetStatus,
    policy: &AutoBudgetPolicy,
    elapsed_secs: u64,
    total_turns: u32,
) -> Option<u32> {
    let remaining = status.remaining_secs?;
    let per_turn = auto_turn_seconds(status, policy, elapsed_secs, total_turns);
    Some((remaining / per_turn).min(u64::from(u32::MAX)) as u32)
}

fn auto_cost_runway_turns(status: &SessionBudgetStatus, _policy: &AutoBudgetPolicy) -> Option<u32> {
    let remaining = status.remaining_cost_usd?;
    let avg = status.forecast.avg_cost_usd_per_call;
    if avg <= 0.0 {
        return None;
    }
    let runway = (remaining / avg).max(0.0);
    Some(runway.min(f64::from(u32::MAX)) as u32)
}

fn auto_token_runway_turns(status: &SessionBudgetStatus) -> Option<u32> {
    let remaining = status.remaining_tokens?;
    let avg = status
        .forecast
        .avg_input_tokens_per_call
        .saturating_add(status.forecast.avg_output_tokens_per_call);
    if avg == 0 {
        return None;
    }
    Some((remaining / avg).min(u64::from(u32::MAX)) as u32)
}

fn auto_budget_extension_request(
    status: &SessionBudgetStatus,
    policy: &AutoBudgetPolicy,
    elapsed_secs: u64,
    total_turns: u32,
) -> AutoBudgetExtension {
    let min_runway = policy.min_runway_turns.max(1);
    let avg_tokens = status
        .forecast
        .avg_input_tokens_per_call
        .saturating_add(status.forecast.avg_output_tokens_per_call);
    let token_needed = avg_tokens
        .saturating_mul(u64::from(min_runway))
        .saturating_sub(status.remaining_tokens.unwrap_or(0));
    let requested_token_extension =
        (status.hard_token_cap.is_some() && token_needed > 0).then_some(token_needed);
    let cost_needed = status.forecast.avg_cost_usd_per_call * f64::from(min_runway)
        - status.remaining_cost_usd.unwrap_or(0.0);
    let requested_cost_extension_usd =
        (status.hard_cost_cap_usd.is_some() && cost_needed > f64::EPSILON).then_some(cost_needed);

    let per_turn_secs = auto_turn_seconds(status, policy, elapsed_secs, total_turns);
    let remaining_secs = status.remaining_secs.unwrap_or(0);
    let time_runway_below = auto_time_runway_turns(status, policy, elapsed_secs, total_turns)
        .is_some_and(|runway| runway < min_runway);
    let time_ratio_low = remaining_ratio(status.remaining_secs, status.effective_time_budget_secs)
        .is_some_and(|ratio| ratio <= policy.pause_at_ratio);
    let time_needed = per_turn_secs
        .saturating_mul(u64::from(min_runway))
        .saturating_sub(remaining_secs);
    let requested_wall_clock_extension_secs = (status.hard_wall_clock_secs.is_some()
        && (time_runway_below || time_ratio_low))
        .then_some(time_needed.max(1));

    let mut dimensions = Vec::new();
    if requested_token_extension.is_some() {
        dimensions.push("tokens");
    }
    if requested_cost_extension_usd.is_some() {
        dimensions.push("cost");
    }
    if requested_wall_clock_extension_secs.is_some() {
        dimensions.push("time");
    }
    let reason = if dimensions.is_empty() {
        "auto_runway".to_string()
    } else {
        format!("auto_runway:{}", dimensions.join("+"))
    };
    AutoBudgetExtension {
        requested_token_extension,
        requested_cost_extension_usd,
        requested_wall_clock_extension_secs,
        reason: Some(reason),
        forecast: Some(status.forecast.clone()),
    }
}

/// A child provider call must not start with less than this much wall clock
/// left. The top-level Leader's per-turn runway extension owns cost/time, so
/// this bound only protects child request-fit between Leader turns.
const MIN_CHILD_REQUEST_TIME_RUNWAY_SECS: u64 = 30;

fn option_increased<T: PartialOrd>(old: Option<T>, new: Option<T>) -> bool {
    match (old, new) {
        (Some(old), Some(new)) => new > old,
        (None, Some(_)) => true,
        _ => false,
    }
}

fn budget_missing_dimensions(status: &SessionBudgetStatus) -> Vec<&'static str> {
    let mut dimensions = Vec::new();
    if status.remaining_tokens == Some(0) {
        dimensions.push("tokens");
    }
    if status
        .remaining_cost_usd
        .is_some_and(|remaining| remaining <= 0.0)
    {
        dimensions.push("cost");
    }
    if status.remaining_secs == Some(0) {
        dimensions.push("time");
    }
    dimensions
}

impl TokenReservation<'_> {
    /// Replace the pre-flight reservation with the provider's reported usage.
    /// Returns true when the limit is now reached.
    fn settle(mut self, actual: u64) -> bool {
        let amount = self.amount;
        let unlimited = self.budget.is_unlimited();
        self.amount = 0;
        let Ok(mut state) = self.budget.state.lock() else {
            return true;
        };
        state.reserved_tokens = state.reserved_tokens.saturating_sub(amount);
        state.spent = state.spent.saturating_add(actual);
        !unlimited
            && self
                .budget
                .token_limit()
                .is_some_and(|limit| state.spent.max(state.persisted_tokens) > limit)
    }
}

impl Drop for TokenReservation<'_> {
    fn drop(&mut self) {
        if self.amount == 0 {
            return;
        }
        if let Ok(mut state) = self.budget.state.lock() {
            state.reserved_tokens = state.reserved_tokens.saturating_sub(self.amount);
        }
    }
}

struct CostReservation<'a> {
    budget: &'a SessionBudget,
    amount: f64,
}

impl CostReservation<'_> {
    fn settle(mut self, actual: f64) -> bool {
        let amount = self.amount;
        let unlimited = self.budget.is_unlimited();
        self.amount = 0.0;
        let Ok(mut state) = self.budget.state.lock() else {
            return true;
        };
        state.reserved_cost = (state.reserved_cost - amount).max(0.0);
        state.cost_spent += actual.max(0.0);
        !unlimited
            && self
                .budget
                .cost_limit()
                .is_some_and(|limit| state.cost_spent.max(state.persisted_cost_spent) > limit)
    }
}

impl Drop for CostReservation<'_> {
    fn drop(&mut self) {
        if self.amount <= 0.0 {
            return;
        }
        if let Ok(mut state) = self.budget.state.lock() {
            state.reserved_cost = (state.reserved_cost - self.amount).max(0.0);
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct VerifierVerdict {
    pub(crate) approved: bool,
    pub(crate) summary: String,
}

#[derive(Clone, Debug)]
pub(crate) struct DeferredWait {
    pub gate_id: String,
    pub continuation_id: String,
    pub summary: String,
}

enum LoopOutcome {
    Final(String),
    Verdict(VerifierVerdict),
    Cancelled,
    BudgetExceeded(BudgetStop),
    /// A clean terminal handoff to a durable external-gate wait. The run loop
    /// stops before another provider call; the continuation scheduler owns the
    /// next run once the gate settles.
    Deferred(DeferredWait),
}

#[derive(Debug, Clone)]
struct BudgetStop {
    scope: String,
    reason: String,
    code: String,
    id: Option<String>,
    limit_tokens: Option<u64>,
    spent_tokens: u64,
    limit_cost: Option<f64>,
    spent_cost: f64,
    reserved_tokens: u64,
    reserved_cost: f64,
    protected_tokens: u64,
    elapsed_secs: Option<u64>,
}

impl BudgetStop {
    fn session(budget: &SessionBudget) -> Self {
        Self {
            scope: "session".to_string(),
            reason: budget.exceeded_reason().unwrap_or("tokens").to_string(),
            code: "BUDGET_EXHAUSTED".to_string(),
            id: None,
            limit_tokens: budget.token_limit(),
            spent_tokens: budget.spent(),
            limit_cost: budget.cost_limit(),
            spent_cost: budget.cost_spent(),
            reserved_tokens: 0,
            reserved_cost: budget.reserved_cost(),
            protected_tokens: 0,
            elapsed_secs: Some(budget.elapsed_secs()),
        }
    }

    fn from_rejection(rejection: Rejection) -> Self {
        Self {
            scope: rejection.scope.to_string(),
            reason: rejection.reason.as_str().to_string(),
            code: rejection.reason.code().to_string(),
            id: Some(rejection.id),
            limit_tokens: rejection.limit_tokens,
            spent_tokens: rejection.spent_tokens,
            limit_cost: rejection.limit_cost,
            spent_cost: rejection.spent_cost,
            reserved_tokens: rejection.reserved_tokens,
            reserved_cost: rejection.reserved_cost,
            protected_tokens: rejection.protected_tokens,
            elapsed_secs: None,
        }
    }

    /// A governor deferral is a task-scoped stop even when the reservation
    /// request touched a department/project pool: it must not abort the whole
    /// session, and the task stays retryable.
    fn from_governor_rejection(rejection: Rejection, task_id: Option<&str>) -> Self {
        let mut stop = Self::from_rejection(rejection);
        if matches!(stop.reason.as_str(), "reserved" | "throttled")
            && let Some(task_id) = task_id
        {
            stop.scope = "task".to_string();
            stop.id = Some(task_id.to_string());
        }
        stop
    }

    fn governor(
        reason: BudgetReason,
        task_id: Option<&str>,
        budget: &SessionBudget,
        protected_tokens: u64,
    ) -> Self {
        let (scope, id) = match task_id {
            Some(task) => ("task", Some(task.to_string())),
            None => ("session", None),
        };
        Self {
            scope: scope.to_string(),
            reason: reason.as_str().to_string(),
            code: reason.code().to_string(),
            id,
            limit_tokens: budget.token_limit(),
            spent_tokens: budget.spent(),
            limit_cost: budget.cost_limit(),
            spent_cost: budget.cost_spent(),
            reserved_tokens: budget.reserved_tokens(),
            reserved_cost: budget.reserved_cost(),
            protected_tokens,
            elapsed_secs: Some(budget.elapsed_secs()),
        }
    }

    fn session_tokens(budget: &SessionBudget) -> Self {
        Self {
            reason: "tokens".to_string(),
            code: "BUDGET_EXHAUSTED".to_string(),
            ..Self::session(budget)
        }
    }

    fn session_cost(budget: &SessionBudget) -> Self {
        Self {
            reason: "cost".to_string(),
            code: "BUDGET_EXHAUSTED".to_string(),
            ..Self::session(budget)
        }
    }

    fn is_abortive(&self) -> bool {
        self.scope == "session" || self.scope == "project"
    }

    fn payload(&self) -> serde_json::Value {
        serde_json::json!({
            "scope": self.scope,
            "reason": self.reason,
            "code": self.code,
            "id": self.id,
            "limit": self.limit_tokens,
            "spent": self.spent_tokens,
            "cost_limit_usd": self.limit_cost,
            "cost_spent_usd": self.spent_cost,
            "reserved_tokens": self.reserved_tokens,
            "reserved_cost_usd": self.reserved_cost,
            "protected_tokens": self.protected_tokens,
            "elapsed_secs": self.elapsed_secs,
        })
    }

    fn summary(&self) -> String {
        let scope = match (&self.scope[..], &self.id) {
            ("session", _) => "session".to_string(),
            (kind, Some(id)) => format!("{kind} {id}"),
            (kind, None) => kind.to_string(),
        };
        match self.reason.as_str() {
            "reserved" => {
                format!("{scope} deferred by the critical-path budget reserve")
            }
            "throttled" => {
                format!("{scope} deferred by the budget governor throttle")
            }
            reason => format!("{scope} {reason} budget exhausted"),
        }
    }
}
