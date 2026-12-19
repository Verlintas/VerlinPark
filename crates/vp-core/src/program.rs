//! Project programs and milestones (ADR-0157).
//!
//! A program is a project-scoped ledger above sessions and TeamPlans. It does
//! not execute work itself: every milestone start creates an ordinary session
//! with a deterministic one-task TeamPlan, so admission, budgets, capacity,
//! approvals, sandboxing, write scopes, the Verifier, the Integrator, and the
//! merge queue are unchanged.
//!
//! The controller in this module is deterministic Rust. It applies readiness,
//! dependency, retry, pause, and budget rules; it never asks a model which
//! milestone to run next.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde_json::json;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use vp_protocol::types::{
    DependencyFailurePolicy, MergeQueueEntry, PlanDepartment, PlanTask, Program, ProgramListEntry,
    ProgramMilestone, ProgramMilestoneCounts, ProgramMilestoneStatus, ProgramPolicy,
    ProgramReplayReport, ProgramStatus, ProgramStatusResult, ProgramUsage, ScheduledTask, Session,
    TeamPlan, rebuild_program_from_events,
};
use vp_store::Store;
use vp_store::store::{NewProgram, NewProgramMilestone, ProgramMilestoneUpdate, ProgramUpdate};

/// Maximum milestone priority boost from waiting. Mirrors the task scheduler's
/// aging cap so a low-priority milestone cannot starve forever.
const MAX_AGING_BOOST: i64 = 100;
/// Bounded retry delay cap. Program backoff is exponential but never longer
/// than one day, even if a caller configures a large base.
const MAX_RETRY_BACKOFF_SECS: u64 = 86_400;
/// A dispatch row with no session id is a crash window. Give the launcher this
/// much time before treating it as an abandoned start, so a tick that observes
/// a concurrently running RPC does not fail a healthy dispatch.
const DEFAULT_DISPATCH_GRACE_SECS: u64 = 300;

/// Deterministic program controller. It owns no task state beyond the store;
/// the session launcher is the agent service's normal session path.
#[derive(Clone)]
pub struct ProgramController {
    store: Store,
    aging: Duration,
    dispatch_grace: Duration,
}

#[derive(Debug, Clone, Default)]
pub struct ProgramReconcileResult {
    pub programs: usize,
    pub milestones_advanced: usize,
    pub completed: usize,
    pub failed: usize,
}

#[derive(Debug, Clone)]
pub struct ProgramCandidate {
    pub program: Program,
    pub milestone: ProgramMilestone,
    pub effective_priority: i64,
}

#[derive(Debug, Clone)]
pub struct ProgramLaunchBudget {
    pub token_budget: Option<u64>,
    pub cost_budget_usd: Option<f64>,
}

/// A long-lived reservation of program allowance held by one milestone for the
/// lifetime of its session/run. Settled usage is only visible after provider
/// calls; without this, two parallel milestones would each be granted the full
/// remaining program allowance.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ProgramReservation {
    pub tokens: u64,
    pub cost_usd: f64,
}

/// Identity of one program budget pool. The data directory keeps independent
/// stores (including test stores in one process) from sharing reservations.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProgramBudgetScope {
    data_dir: PathBuf,
    program_id: String,
}

impl ProgramBudgetScope {
    fn new(data_dir: &Path, program_id: &str) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            program_id: program_id.to_string(),
        }
    }

    fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn program_id(&self) -> &str {
        &self.program_id
    }
}

/// Fail-closed guard against a leaked reservation. Normal programs are bounded
/// to 100 tasks (and far fewer milestones), and terminal entries are released
/// on every controller tick, so this is not a capacity target.
const MAX_PROGRAM_RESERVATIONS: usize = 10_000;

#[derive(Debug, Default)]
struct ProgramBudgetPool {
    reservations: HashMap<String, ProgramReservation>,
}

/// Process-wide reservations for program/milestone budgets.
///
/// The store's `program_usage` ledger is authoritative for settled spend, but
/// it is updated only after a provider call. This ledger holds each milestone's
/// granted program+satisfied-session allowance from before session creation
/// until the milestone session settles, so concurrent starts see disjoint
/// capacity instead of the same remainder.
///
/// The ledger is process-local by design: it coordinates milestones started by
/// one daemon, the same scope as the existing in-memory budget registry. A
/// restart starts empty, and `release_stale_reservations` releases entries
/// whose milestone is no longer live so a long-running daemon cannot leak them.
#[derive(Debug, Default)]
struct ProgramBudgetLedger {
    pools: Mutex<HashMap<ProgramBudgetScope, ProgramBudgetPool>>,
}

impl ProgramBudgetLedger {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ProgramBudgetScope, ProgramBudgetPool>> {
        self.pools
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Atomically replace this milestone's reservation. The closure sees the
    /// tokens/cost already reserved by sibling milestones and decides the grant
    /// under the lock, so a concurrent start cannot double-spend the remainder.
    fn reserve(
        &self,
        scope: &ProgramBudgetScope,
        milestone_id: &str,
        compute: impl FnOnce(ProgramReservation) -> Result<ProgramReservation>,
    ) -> Result<ProgramReservation> {
        let mut pools = self.lock();
        let replacing = pools
            .get(scope)
            .is_some_and(|pool| pool.reservations.contains_key(milestone_id));
        let total = pools
            .values()
            .map(|pool| pool.reservations.len())
            .sum::<usize>();
        if !replacing && total >= MAX_PROGRAM_RESERVATIONS {
            anyhow::bail!(
                "program budget reservation ledger is at capacity ({MAX_PROGRAM_RESERVATIONS})"
            );
        }
        let other = {
            let pool = pools.entry(scope.clone()).or_default();
            pool.reservations.remove(milestone_id);
            pool.reservations.values().fold(
                ProgramReservation::default(),
                |mut total, reservation| {
                    total.tokens = total.tokens.saturating_add(reservation.tokens);
                    total.cost_usd += reservation.cost_usd;
                    total
                },
            )
        };
        let reservation = compute(other)?;
        pools
            .entry(scope.clone())
            .or_default()
            .reservations
            .insert(milestone_id.to_string(), reservation);
        Ok(reservation)
    }

    fn release(&self, scope: &ProgramBudgetScope, milestone_id: &str) -> bool {
        let mut pools = self.lock();
        let released = pools
            .get_mut(scope)
            .is_some_and(|pool| pool.reservations.remove(milestone_id).is_some());
        if pools
            .get(scope)
            .is_some_and(|pool| pool.reservations.is_empty())
        {
            pools.remove(scope);
        }
        released
    }

    fn release_scope(&self, scope: &ProgramBudgetScope) -> usize {
        self.lock()
            .remove(scope)
            .map_or(0, |pool| pool.reservations.len())
    }

    fn reservations(&self, scope: &ProgramBudgetScope) -> Vec<(String, ProgramReservation)> {
        self.lock()
            .get(scope)
            .map(|pool| {
                pool.reservations
                    .iter()
                    .map(|(milestone_id, reservation)| (milestone_id.clone(), *reservation))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn reserved(&self, scope: &ProgramBudgetScope) -> ProgramReservation {
        self.lock()
            .get(scope)
            .map(|pool| {
                pool.reservations.values().fold(
                    ProgramReservation::default(),
                    |mut total, reservation| {
                        total.tokens = total.tokens.saturating_add(reservation.tokens);
                        total.cost_usd += reservation.cost_usd;
                        total
                    },
                )
            })
            .unwrap_or_default()
    }

    fn scopes(&self) -> Vec<ProgramBudgetScope> {
        self.lock().keys().cloned().collect()
    }
}

fn program_budget_ledger() -> &'static ProgramBudgetLedger {
    static LEDGER: OnceLock<ProgramBudgetLedger> = OnceLock::new();
    LEDGER.get_or_init(ProgramBudgetLedger::default)
}

impl ProgramController {
    pub fn new(store: Store) -> Self {
        Self::with_aging(store, program_aging())
    }

    pub fn with_aging(store: Store, aging: Duration) -> Self {
        Self {
            store,
            aging,
            dispatch_grace: Duration::from_secs(program_dispatch_grace_secs()),
        }
    }

    pub fn with_dispatch_grace(mut self, grace: Duration) -> Self {
        self.dispatch_grace = grace;
        self
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn list_programs(
        &self,
        project_id: Option<&str>,
        status: Option<ProgramStatus>,
        limit: Option<u32>,
    ) -> Result<Vec<ProgramListEntry>> {
        let programs = self.store.list_programs(project_id, status, limit)?;
        let mut entries = Vec::with_capacity(programs.len());
        for program in programs {
            let counts = milestone_counts(&self.store.list_program_milestones(&program.id)?);
            entries.push(ProgramListEntry { program, counts });
        }
        Ok(entries)
    }

    pub fn status(
        &self,
        program_id: &str,
        event_limit: Option<u32>,
    ) -> Result<Option<ProgramStatusResult>> {
        let Some(program) = self.store.get_program(program_id)? else {
            return Ok(None);
        };
        let milestones = self.store.list_program_milestones(program_id)?;
        let counts = milestone_counts(&milestones);
        let usage = self.store.program_usage(program_id)?;
        let events = self
            .store
            .list_program_events(program_id, Some(event_limit.unwrap_or(50)))?;
        Ok(Some(ProgramStatusResult {
            program,
            milestones,
            counts,
            usage,
            events,
        }))
    }

    /// Run the deterministic controller over every project (or one project).
    /// This function only advances persisted ledger rows; it never starts a
    /// session. The agent service calls `ready_candidates` after it returns.
    pub async fn reconcile(&self, project_id: Option<&str>) -> Result<ProgramReconcileResult> {
        let controller = self.clone();
        let project_id = project_id.map(ToOwned::to_owned);
        tokio::task::spawn_blocking(move || controller.reconcile_blocking(project_id.as_deref()))
            .await?
    }

    fn reconcile_blocking(&self, project_id: Option<&str>) -> Result<ProgramReconcileResult> {
        // Drop reservations whose milestone is already terminal/missing (for
        // example after a crash between a ledger write and a release).
        self.release_stale_reservations()?;
        let programs = self.store.list_programs(project_id, None, Some(10_000))?;
        let mut result = ProgramReconcileResult {
            programs: programs.len(),
            ..Default::default()
        };
        for program in programs {
            if program.archived {
                continue;
            }
            if matches!(
                program.status,
                ProgramStatus::Draft | ProgramStatus::Completed | ProgramStatus::Failed
            ) {
                continue;
            }
            let usage = self.store.program_usage(&program.id)?;
            let budget_exhausted = program_budget_exhausted(&program, &usage);
            let mut milestones = self.store.list_program_milestones(&program.id)?;
            let statuses = milestones
                .iter()
                .map(|milestone| (milestone.id.clone(), milestone.status))
                .collect::<HashMap<_, _>>();
            let mut advanced_ids = HashSet::new();
            for milestone in milestones.clone() {
                let changed = match milestone.status {
                    ProgramMilestoneStatus::Running | ProgramMilestoneStatus::Verifying => {
                        self.reconcile_active_milestone(&program, &milestone, &usage)?
                    }
                    ProgramMilestoneStatus::Pending
                    | ProgramMilestoneStatus::Ready
                    | ProgramMilestoneStatus::Failed => {
                        self.reconcile_waiting_milestone(&program, &milestone, &statuses)?
                    }
                    ProgramMilestoneStatus::Completed
                    | ProgramMilestoneStatus::Blocked
                    | ProgramMilestoneStatus::Cancelled => false,
                };
                if changed {
                    advanced_ids.insert(milestone.id.clone());
                }
            }

            milestones = self.store.list_program_milestones(&program.id)?;
            // Apply dependency policy for newly terminal failures. This is
            // idempotent: a dependent already blocked/cancelled is untouched.
            for milestone in &milestones {
                if matches!(
                    milestone.status,
                    ProgramMilestoneStatus::Blocked | ProgramMilestoneStatus::Cancelled
                ) && self.apply_dependency_failure_policy(&program, milestone, &milestones)?
                {
                    advanced_ids.insert(milestone.id.clone());
                }
            }

            milestones = self.store.list_program_milestones(&program.id)?;
            let all_terminal = milestones
                .iter()
                .all(|milestone| milestone.status.is_terminal());
            if all_terminal {
                let completed = milestones
                    .iter()
                    .filter(|milestone| milestone.status == ProgramMilestoneStatus::Completed)
                    .count();
                let blocked = milestones
                    .iter()
                    .filter(|milestone| milestone.status == ProgramMilestoneStatus::Blocked)
                    .count();
                let cancelled = milestones
                    .iter()
                    .filter(|milestone| milestone.status == ProgramMilestoneStatus::Cancelled)
                    .count();
                let outcome = if blocked > 0 {
                    Some((
                        false,
                        format!("{blocked} milestone(s) are blocked and need operator action"),
                    ))
                } else if completed == 0 {
                    Some((
                        false,
                        "program has no completed milestones; refusing to report success"
                            .to_string(),
                    ))
                } else if milestones.is_empty() {
                    None
                } else {
                    Some((
                        true,
                        format!(
                            "all milestones are terminal: {completed} completed, {cancelled} cancelled"
                        ),
                    ))
                };
                if let Some((success, reason)) = outcome {
                    if success {
                        if self.store.complete_program(&program.id, &reason)?.is_some() {
                            result.completed += 1;
                        }
                    } else if self.store.fail_program(&program.id, &reason)?.is_some() {
                        result.failed += 1;
                    }
                    // Every milestone is terminal; no allowance can be spent.
                    self.release_program_reservations(&program.id);
                }
                result.milestones_advanced += advanced_ids.len();
                continue;
            }
            if budget_exhausted {
                if self.exhaust_program_budget(&program, &milestones)? {
                    result.failed += 1;
                    advanced_ids.extend(milestones.iter().map(|milestone| milestone.id.clone()));
                }
                result.milestones_advanced += advanced_ids.len();
                continue;
            }
            result.milestones_advanced += advanced_ids.len();
        }
        Ok(result)
    }

    fn reconcile_active_milestone(
        &self,
        program: &Program,
        milestone: &ProgramMilestone,
        usage: &ProgramUsage,
    ) -> Result<bool> {
        let Some(session_id) = milestone.session_id.as_deref() else {
            let age = OffsetDateTime::parse(&milestone.updated_at, &Rfc3339)
                .map(|updated| (OffsetDateTime::now_utc() - updated).whole_seconds().max(0))
                .unwrap_or(0) as u64;
            if age < self.dispatch_grace.as_secs() {
                return Ok(false);
            }
            self.handle_milestone_failure(
                program,
                milestone,
                usage,
                "the milestone was claimed for dispatch but no session was attached",
            )?;
            return Ok(true);
        };
        let Some(session) = self.store.get_session(session_id)? else {
            self.handle_milestone_failure(
                program,
                milestone,
                usage,
                &format!("linked session {session_id} no longer exists"),
            )?;
            return Ok(true);
        };
        if matches!(
            session.status.as_str(),
            "queued" | "running" | "paused" | "waiting_input"
        ) {
            return Ok(false);
        }
        if session.status == "imported" {
            self.handle_milestone_failure(
                program,
                milestone,
                usage,
                "the linked session is a read-only imported archive",
            )?;
            return Ok(true);
        }

        let tasks = self.store.list_plan_tasks(None, Some(session_id))?;
        let task = tasks
            .iter()
            .filter(|task| task.task_id == "T1")
            .max_by_key(|task| task.plan_seq);
        let Some(task) = task else {
            self.handle_milestone_failure(
                program,
                milestone,
                usage,
                "the linked session has no task T1",
            )?;
            return Ok(true);
        };

        if task.status == "skipped" {
            // Skipping is an explicit operator terminal action. It is not
            // evidence that the milestone completed, and retrying it
            // automatically would override the operator's decision.
            self.release_milestone_reservation(program, &milestone.id);
            let reason = "the linked plan task was skipped";
            self.store
                .fail_program_milestone(&milestone.id, reason, None)?;
            self.store.block_program_milestone(&milestone.id, reason)?;
            return Ok(true);
        }
        match task.status.as_str() {
            "completed" => {
                if !matches!(session.status.as_str(), "idle" | "landed") {
                    if matches!(session.status.as_str(), "failed" | "cancelled") {
                        self.handle_milestone_failure(
                            program,
                            milestone,
                            usage,
                            &format!(
                                "task {} completed but session ended {}",
                                task.task_id, session.status
                            ),
                        )?;
                        return Ok(true);
                    }
                    return Ok(false);
                }
                if !self.integration_evidence_is_clean(session_id, &task.task_id)? {
                    self.handle_milestone_failure(
                        program,
                        milestone,
                        usage,
                        "the task completed without an integrated Verifier-approved merge",
                    )?;
                    return Ok(true);
                }
                if milestone.status == ProgramMilestoneStatus::Running {
                    if self
                        .store
                        .mark_program_milestone_verifying(&milestone.id)?
                        .is_some()
                    {
                        return Ok(true);
                    }
                    return Ok(false);
                }
                if milestone.acceptance.is_empty() {
                    self.handle_milestone_failure(
                        program,
                        milestone,
                        usage,
                        "milestone acceptance criteria are empty",
                    )?;
                    return Ok(true);
                }
                let result = self
                    .milestone_result(&session, task)
                    .unwrap_or_else(|| format!("task {} completed", task.task_id));
                let completed = self
                    .store
                    .complete_program_milestone(&milestone.id, &result)?
                    .is_some();
                // The session has settled and the milestone is terminal, so
                // the granted allowance can return to the program pool.
                self.release_milestone_reservation(program, &milestone.id);
                Ok(completed)
            }
            "failed" | "blocked" | "cancelled" | "interrupted" => {
                self.handle_milestone_failure(
                    program,
                    milestone,
                    usage,
                    task.last_error
                        .as_deref()
                        .unwrap_or("the plan task did not complete"),
                )?;
                Ok(true)
            }
            "pending" | "running" | "claimed" => {
                if matches!(session.status.as_str(), "failed" | "cancelled") {
                    self.handle_milestone_failure(
                        program,
                        milestone,
                        usage,
                        &format!(
                            "session ended {} while task {} was {}",
                            session.status, task.task_id, task.status
                        ),
                    )?;
                    return Ok(true);
                }
                Ok(false)
            }
            _ => {
                if session.status == "idle" {
                    self.handle_milestone_failure(
                        program,
                        milestone,
                        usage,
                        &format!(
                            "plan task {} has unknown status {}",
                            task.task_id, task.status
                        ),
                    )?;
                    return Ok(true);
                }
                Ok(false)
            }
        }
    }

    fn reconcile_waiting_milestone(
        &self,
        program: &Program,
        milestone: &ProgramMilestone,
        statuses: &HashMap<String, ProgramMilestoneStatus>,
    ) -> Result<bool> {
        if program.status != ProgramStatus::Active {
            return Ok(false);
        }
        let dependencies_completed = milestone.deps.iter().all(|dependency| {
            statuses.get(dependency).copied() == Some(ProgramMilestoneStatus::Completed)
        });
        if dependencies_completed {
            if milestone.status == ProgramMilestoneStatus::Ready {
                return Ok(false);
            }
            if milestone.status == ProgramMilestoneStatus::Failed {
                if milestone.attempts >= milestone.max_attempts {
                    self.store.block_program_milestone(
                        &milestone.id,
                        "automatic attempt budget is exhausted",
                    )?;
                    return Ok(true);
                }
                if let Some(next) = milestone.next_attempt_at.as_deref()
                    && OffsetDateTime::parse(next, &Rfc3339)
                        .map(|next| next > OffsetDateTime::now_utc())
                        .unwrap_or(false)
                {
                    return Ok(false);
                }
            }
            return Ok(self
                .store
                .mark_program_milestone_ready(&milestone.id)?
                .is_some());
        }

        // A blocked/cancelled dependency is permanent for the default block
        // and cancel policies. `retry` intentionally leaves dependents pending
        // so a manual retry of the dependency can unblock them without spinning.
        if milestone.status == ProgramMilestoneStatus::Failed
            && milestone.attempts >= milestone.max_attempts
        {
            self.store
                .block_program_milestone(&milestone.id, "automatic attempt budget is exhausted")?;
            return Ok(true);
        }
        Ok(false)
    }

    fn apply_dependency_failure_policy(
        &self,
        program: &Program,
        dependency: &ProgramMilestone,
        milestones: &[ProgramMilestone],
    ) -> Result<bool> {
        let mut changed = false;
        for dependent in milestones {
            if dependent.id == dependency.id
                || !dependent.deps.iter().any(|dep| dep == &dependency.id)
                || dependent.status.is_terminal()
                || dependent.status == ProgramMilestoneStatus::Running
                || dependent.status == ProgramMilestoneStatus::Verifying
            {
                continue;
            }
            let reason = format!(
                "dependency \"{}\" ({}) is {}",
                dependency.title, dependency.key, dependency.status
            );
            match program.policy.dependency_failure {
                DependencyFailurePolicy::Block => {
                    if self
                        .store
                        .block_program_milestone(&dependent.id, &reason)?
                        .is_some()
                    {
                        changed = true;
                    }
                }
                DependencyFailurePolicy::Cancel => {
                    if self
                        .store
                        .cancel_program_milestone(&dependent.id, &reason, false)?
                        .is_some()
                    {
                        changed = true;
                    }
                }
                DependencyFailurePolicy::Retry => {}
            }
        }
        Ok(changed)
    }

    fn handle_milestone_failure(
        &self,
        program: &Program,
        milestone: &ProgramMilestone,
        usage: &ProgramUsage,
        reason: &str,
    ) -> Result<()> {
        let reason = bounded_reason(reason);
        // The attempt is over (session terminal, start failure, or ledger
        // inconsistency). Return this milestone's granted allowance to the
        // program pool before deciding whether it may retry.
        self.release_milestone_reservation(program, &milestone.id);
        // Session exhaustion is per attempt; aggregate milestone exhaustion is
        // permanent for the milestone. Both stop automatic retries.
        let session_budget_exhausted = milestone
            .session_id
            .as_deref()
            .and_then(|session_id| self.store.get_session(session_id).ok().flatten())
            .is_some_and(|session| {
                crate::session_budget_exhausted(&session)
                    || milestone_budget_exhausted_for_program(program, milestone, &session)
            });
        let milestone_budget_exhausted = self
            .store
            .program_milestone_usage(&milestone.id)
            .map(|usage| milestone_aggregate_budget_exhausted(program, milestone, &usage))
            .unwrap_or(true);
        let budget_exhausted = session_budget_exhausted || milestone_budget_exhausted;
        let retryable = !program_budget_exhausted(program, usage)
            && !budget_exhausted
            && milestone.attempts < milestone.max_attempts;
        if retryable {
            let next = retry_deadline(program, milestone.attempts.max(1))?;
            if self
                .store
                .fail_program_milestone(&milestone.id, &reason, Some(&next))?
                .is_some()
            {
                return Ok(());
            }
        } else if budget_exhausted {
            self.store
                .fail_program_milestone(&milestone.id, &reason, None)?;
            self.store.block_program_milestone(
                &milestone.id,
                &format!("{reason}; milestone budget is exhausted and will not be retried"),
            )?;
            return Ok(());
        } else if milestone.attempts >= milestone.max_attempts {
            self.store
                .fail_program_milestone(&milestone.id, &reason, None)?;
            self.store.block_program_milestone(
                &milestone.id,
                &format!("{reason}; attempt budget is exhausted"),
            )?;
            return Ok(());
        } else {
            self.store
                .fail_program_milestone(&milestone.id, &reason, None)?;
            self.store.block_program_milestone(&milestone.id, &reason)?;
            return Ok(());
        }
        Ok(())
    }

    fn exhaust_program_budget(
        &self,
        program: &Program,
        milestones: &[ProgramMilestone],
    ) -> Result<bool> {
        // The settled ledger already covers the program cap. No grant may
        // remain outstanding once the program is declared exhausted.
        self.release_program_reservations(&program.id);
        let reason = "program budget is exhausted; no further milestone will be dispatched";
        let mut any_active = false;
        for milestone in milestones {
            if milestone.status.is_terminal() {
                continue;
            }
            if milestone.status.is_active() {
                any_active = true;
                continue;
            }
            if matches!(
                milestone.status,
                ProgramMilestoneStatus::Pending
                    | ProgramMilestoneStatus::Ready
                    | ProgramMilestoneStatus::Failed
            ) {
                self.store.block_program_milestone(&milestone.id, reason)?;
            }
        }
        if any_active {
            return Ok(false);
        }
        Ok(self.store.fail_program(&program.id, reason)?.is_some())
    }

    fn integration_evidence_is_clean(&self, session_id: &str, task_id: &str) -> Result<bool> {
        let entries = self.store.list_merge_queue(session_id)?;
        let task_entries = entries
            .iter()
            .filter(|entry| entry.task_id.as_deref() == Some(task_id))
            .collect::<Vec<&MergeQueueEntry>>();
        if task_entries.is_empty() {
            // A no-change Worker run has nothing to integrate. The plan task is
            // only marked completed after finish_worker accepted that outcome.
            return Ok(true);
        }
        // The deterministic Integrator's success status is `merged`; `integrated`
        // is retained for older imported/archive rows. Only the latest attempt
        // for the task is authoritative, so a failed first attempt followed by a
        // successful retry does not block the milestone forever.
        Ok(task_entries
            .iter()
            .max_by_key(|entry| (entry.attempt, entry.created_at.as_str()))
            .is_some_and(|entry| matches!(entry.status.as_str(), "merged" | "integrated")))
    }

    fn milestone_result(&self, session: &Session, task: &ScheduledTask) -> Option<String> {
        let events = self.store.recent_events(&session.id, 2_000).ok()?;
        let summary = events
            .iter()
            .rev()
            .filter(|event| event.kind == "plan_task.finished")
            .find(|event| {
                event
                    .payload
                    .get("task_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(task.task_id.as_str())
            })
            .and_then(|event| {
                event
                    .payload
                    .get("summary")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            });
        Some(summary.unwrap_or_else(|| {
            format!(
                "task {} completed in session {} ({} attempt{})",
                task.task_id,
                session.id,
                task.attempts,
                if task.attempts == 1 { "" } else { "s" }
            )
        }))
    }

    /// Deterministic ready candidates for the launcher. The caller claims each
    /// one atomically before creating a session, so the returned list is only a
    /// scheduling hint and never a reservation.
    pub fn ready_candidates(
        &self,
        last_program: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ProgramCandidate>> {
        self.ready_candidates_in_project(None, last_program, limit)
    }

    /// Ready candidates restricted to one project. A project-scoped tick must
    /// not be starved by higher-priority candidates from other projects.
    pub fn ready_candidates_in_project(
        &self,
        project_id: Option<&str>,
        last_program: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ProgramCandidate>> {
        let now = OffsetDateTime::now_utc();
        let programs =
            self.store
                .list_programs(project_id, Some(ProgramStatus::Active), Some(10_000))?;
        let mut candidates = Vec::new();
        for program in programs {
            if program.archived || !program.policy.auto_dispatch {
                continue;
            }
            // A terminal milestone must not keep allowance reserved just
            // because no reconcile tick has observed its transition yet.
            self.release_settled_reservations_for_program(&program.id)?;
            let usage = self.store.program_usage(&program.id)?;
            if program_budget_exhausted(&program, &usage)
                || !self.program_has_unreserved_allowance(&program, &usage)
            {
                continue;
            }
            let milestones = self.store.list_program_milestones(&program.id)?;
            let active = milestones
                .iter()
                .filter(|milestone| milestone.status.is_active())
                .count() as u32;
            let slots = program
                .policy
                .max_parallel_milestones
                .saturating_sub(active)
                .min(10);
            if slots == 0 {
                continue;
            }
            let statuses = milestones
                .iter()
                .map(|milestone| (milestone.id.clone(), milestone.status))
                .collect::<HashMap<_, _>>();
            let mut program_candidates = Vec::new();
            for milestone in &milestones {
                if !matches!(
                    milestone.status,
                    ProgramMilestoneStatus::Pending
                        | ProgramMilestoneStatus::Ready
                        | ProgramMilestoneStatus::Failed
                ) || milestone.attempts >= milestone.max_attempts
                {
                    continue;
                }
                if milestone.status == ProgramMilestoneStatus::Failed {
                    let due = milestone
                        .next_attempt_at
                        .as_deref()
                        .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok())
                        .map(|next| next <= now)
                        .unwrap_or(true);
                    if !due {
                        continue;
                    }
                }
                let deps_ready = milestone.deps.iter().all(|dependency| {
                    statuses.get(dependency).copied() == Some(ProgramMilestoneStatus::Completed)
                });
                if !deps_ready {
                    continue;
                }
                let effective_priority = milestone_effective_priority(milestone, now, self.aging);
                program_candidates.push(ProgramCandidate {
                    program: program.clone(),
                    milestone: milestone.clone(),
                    effective_priority,
                });
            }
            program_candidates.sort_by(|left, right| {
                right
                    .effective_priority
                    .cmp(&left.effective_priority)
                    .then_with(|| left.milestone.created_at.cmp(&right.milestone.created_at))
                    .then_with(|| left.milestone.id.cmp(&right.milestone.id))
            });
            program_candidates.truncate(slots as usize);
            candidates.extend(program_candidates);
        }
        candidates.sort_by(|left, right| {
            right
                .effective_priority
                .cmp(&left.effective_priority)
                .then_with(|| left.milestone.created_at.cmp(&right.milestone.created_at))
                .then_with(|| left.milestone.id.cmp(&right.milestone.id))
        });
        if let Some(last_program) = last_program
            && candidates.len() > 1
            && candidates[0].program.id == last_program
            && candidates[0].effective_priority == candidates[1].effective_priority
        {
            let next = candidates[1].clone();
            candidates[1] = candidates[0].clone();
            candidates[0] = next;
        }
        candidates.truncate(limit.max(1));
        Ok(candidates)
    }

    pub fn claim_start(&self, milestone_id: &str) -> Result<Option<ProgramMilestone>> {
        Ok(self
            .store
            .claim_program_milestone_start(milestone_id)?
            .map(|(milestone, _event)| milestone))
    }

    pub fn attach_session(
        &self,
        milestone_id: &str,
        session_id: &str,
        plan_revision: u32,
    ) -> Result<ProgramMilestone> {
        self.store
            .attach_program_milestone_session(milestone_id, session_id, plan_revision)?
            .map(|(milestone, _event)| milestone)
            .ok_or_else(|| anyhow!("milestone {milestone_id} is no longer running"))
    }

    pub fn fail_start(
        &self,
        program: &Program,
        milestone: &ProgramMilestone,
        reason: &str,
    ) -> Result<()> {
        let usage = self.store.program_usage(&program.id)?;
        self.handle_milestone_failure(program, milestone, &usage, reason)
    }

    pub fn budget_for_start(
        &self,
        program: &Program,
        milestone: &ProgramMilestone,
    ) -> Result<ProgramLaunchBudget> {
        // A terminal/abandoned milestone from an earlier tick must not keep
        // capacity reserved while this start computes its grant.
        self.release_settled_reservations_for_program(&program.id)?;
        let scope = self.reservation_scope(&program.id);
        let reservation = program_budget_ledger().reserve(&scope, &milestone.id, |other| {
            // Re-read settled usage under the reservation lock so a concurrent
            // settlement between the caller's snapshot and the grant is not
            // mistaken for free capacity.
            let program_usage = self.store.program_usage(&program.id)?;
            let milestone_usage = self.store.program_milestone_usage(&milestone.id)?;
            let share_count = self.concurrent_milestone_count(program)?;
            let (tokens, cost) = effective_budget(
                program,
                milestone,
                &program_usage,
                &milestone_usage,
                other,
                share_count,
            )?;
            Ok(ProgramReservation {
                tokens: tokens.unwrap_or(0),
                cost_usd: cost.unwrap_or(0.0),
            })
        })?;
        Ok(ProgramLaunchBudget {
            token_budget: (reservation.tokens > 0).then_some(reservation.tokens),
            cost_budget_usd: (reservation.cost_usd > 0.0).then_some(reservation.cost_usd),
        })
    }

    /// Long-lived reservations currently held by this program. Exposed for
    /// diagnostics and deterministic tests; spend still comes from the ledger.
    pub fn reserved_for_program(&self, program_id: &str) -> ProgramReservation {
        program_budget_ledger().reserved(&self.reservation_scope(program_id))
    }

    /// Release every reservation for one program. Used by program cancellation
    /// (all milestones become terminal) and by the all-terminal reconcile path.
    pub fn release_program_reservations(&self, program_id: &str) -> usize {
        program_budget_ledger().release_scope(&self.reservation_scope(program_id))
    }

    /// Release reservations whose milestone is gone or is no longer running or
    /// verifying. This covers a crash/restart-style window where the ledger
    /// still holds an entry after the projection became terminal.
    pub fn release_stale_reservations(&self) -> Result<usize> {
        let mut released = 0usize;
        for scope in program_budget_ledger().scopes() {
            if scope.data_dir() != self.store.data_dir() {
                continue;
            }
            let Some(program) = self.store.get_program(scope.program_id())? else {
                released += program_budget_ledger().release_scope(&scope);
                continue;
            };
            if program.archived || program.status.is_terminal() {
                released += program_budget_ledger().release_scope(&scope);
                continue;
            }
            released += self.release_settled_reservations_for_program(&program.id)?;
        }
        Ok(released)
    }

    fn reservation_scope(&self, program_id: &str) -> ProgramBudgetScope {
        ProgramBudgetScope::new(self.store.data_dir(), program_id)
    }

    fn release_milestone_reservation(&self, program: &Program, milestone_id: &str) -> bool {
        program_budget_ledger().release(&self.reservation_scope(&program.id), milestone_id)
    }

    fn release_settled_reservations_for_program(&self, program_id: &str) -> Result<usize> {
        let scope = self.reservation_scope(program_id);
        let milestones = self.store.list_program_milestones(program_id)?;
        let live = milestones
            .iter()
            .filter(|milestone| {
                matches!(
                    milestone.status,
                    ProgramMilestoneStatus::Running | ProgramMilestoneStatus::Verifying
                )
            })
            .map(|milestone| milestone.id.as_str())
            .collect::<HashSet<_>>();
        let mut released = 0usize;
        for (milestone_id, _) in program_budget_ledger().reservations(&scope) {
            if !live.contains(milestone_id.as_str())
                && program_budget_ledger().release(&scope, &milestone_id)
            {
                released += 1;
            }
        }
        Ok(released)
    }

    /// Number of milestones that can consume program allowance concurrently
    /// right now: active milestones plus dependency-ready pending/ready/failed
    /// milestones whose retry is due, capped by the program's parallel slot
    /// limit. A long sequential chain (or a single-slot program) therefore
    /// keeps the full remaining allowance for its head instead of pre-splitting
    /// it across milestones that cannot start yet.
    fn concurrent_milestone_count(&self, program: &Program) -> Result<u64> {
        let milestones = self.store.list_program_milestones(&program.id)?;
        let completed = milestones
            .iter()
            .filter(|milestone| milestone.status == ProgramMilestoneStatus::Completed)
            .map(|milestone| milestone.id.as_str())
            .collect::<HashSet<_>>();
        let now = OffsetDateTime::now_utc();
        let count = milestones
            .iter()
            .filter(|milestone| {
                if milestone.status.is_active() {
                    return true;
                }
                if milestone.attempts >= milestone.max_attempts {
                    return false;
                }
                match milestone.status {
                    ProgramMilestoneStatus::Ready => true,
                    ProgramMilestoneStatus::Pending | ProgramMilestoneStatus::Failed => {
                        if !milestone
                            .deps
                            .iter()
                            .all(|dependency| completed.contains(dependency.as_str()))
                        {
                            return false;
                        }
                        milestone.status != ProgramMilestoneStatus::Failed
                            || milestone
                                .next_attempt_at
                                .as_deref()
                                .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok())
                                .map(|next| next <= now)
                                .unwrap_or(true)
                    }
                    _ => false,
                }
            })
            .count();
        let slots = u64::from(program.policy.max_parallel_milestones.max(1));
        Ok((count.max(1) as u64).min(slots))
    }

    fn program_has_unreserved_allowance(&self, program: &Program, usage: &ProgramUsage) -> bool {
        let reserved = self.reserved_for_program(&program.id);
        let tokens_available = program.token_budget.is_none_or(|budget| {
            budget
                .saturating_sub(usage.token_spent)
                .saturating_sub(reserved.tokens)
                > 0
        });
        let cost_available = program
            .cost_budget_usd
            .is_none_or(|budget| budget - usage.cost_spent_usd - reserved.cost_usd > f64::EPSILON);
        tokens_available && cost_available
    }

    pub fn replay(&self, program_id: &str, repair: bool) -> Result<ProgramReplayReport> {
        let events = self.store.list_program_events(program_id, Some(10_000))?;
        let (expected_program, expected_milestones) = rebuild_program_from_events(&events);
        let current_program = self.store.get_program(program_id)?;
        let mut current_milestones = self.store.list_program_milestones(program_id)?;
        current_milestones.sort_by(|left, right| left.id.cmp(&right.id));
        let mut expected_sorted = expected_milestones.clone();
        expected_sorted.sort_by(|left, right| left.id.cmp(&right.id));
        let mut mismatches = Vec::new();
        let program_matches = current_program == expected_program;
        if !program_matches {
            mismatches.push("program row differs from the event projection".to_string());
        }
        let milestones_match = current_milestones == expected_sorted;
        if !milestones_match {
            mismatches.push("milestone rows differ from the event projection".to_string());
        }
        if repair && (!program_matches || !milestones_match) {
            self.store.replace_program_projection(
                program_id,
                expected_program.as_ref(),
                &expected_milestones,
            )?;
        }
        Ok(ProgramReplayReport {
            program_id: program_id.to_string(),
            event_count: events.len(),
            program_matches,
            milestones_match,
            consistent: program_matches && milestones_match,
            repaired: repair && (!program_matches || !milestones_match),
            mismatches,
        })
    }
}

/// Build the deterministic one-task plan used to execute a milestone. It is
/// public so tests and future import tooling can inspect exactly what the
/// launcher will submit.
pub fn milestone_plan(program: &Program, milestone: &ProgramMilestone) -> TeamPlan {
    milestone_plan_with_budget(
        program,
        milestone,
        milestone.token_budget.or(program.policy.token_budget),
        milestone.cost_budget_usd.or(program.policy.cost_budget_usd),
    )
}

/// Build the milestone plan with explicit per-attempt budgets. Dispatch uses
/// this form so a retry receives only the milestone's remaining allowance;
/// `milestone_plan` keeps the declared budgets for inspection and tests.
pub fn milestone_plan_with_budget(
    program: &Program,
    milestone: &ProgramMilestone,
    token_budget: Option<u64>,
    cost_budget_usd: Option<f64>,
) -> TeamPlan {
    let (department, manager_title, kind) = match milestone.profile.as_str() {
        "research" => ("research", "Research Manager", "research"),
        "verification" => ("verification", "Verification Manager", "review"),
        "generic" => ("delivery", "Delivery Manager", "task"),
        _ => ("delivery", "Delivery Manager", "coding"),
    };
    let acceptance = if milestone.acceptance.is_empty() {
        vec!["the milestone objective is demonstrably complete".to_string()]
    } else {
        milestone.acceptance.clone()
    };
    let objective = format!(
        "Program: {}\nMilestone {}: {}\n\n{}\n\nAcceptance:\n{}",
        program.goal,
        milestone.key,
        milestone.title,
        milestone.objective,
        acceptance
            .iter()
            .map(|criterion| format!("- {criterion}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    TeamPlan {
        goal: format!("{} · {}", program.goal, milestone.title),
        departments: vec![PlanDepartment {
            name: department.to_string(),
            manager_title: manager_title.to_string(),
            profile: milestone.profile.clone(),
            objective,
            token_budget,
            cost_budget_usd,
        }],
        tasks: vec![PlanTask {
            id: "T1".to_string(),
            department: department.to_string(),
            title: milestone.title.clone(),
            kind: kind.to_string(),
            priority: milestone.priority,
            profile: Some(milestone.profile.clone()),
            deps: Vec::new(),
            // Plan validation requires an explicit scope for coding tasks.
            // Preserve the historical unrestricted milestone default as an
            // explicit wildcard rather than an implicit empty scope.
            write_scope: if milestone.write_scope.is_empty() && kind == "coding" {
                vec!["*".to_string()]
            } else {
                milestone.write_scope.clone()
            },
            acceptance,
            token_budget,
            cost_budget_usd,
            parent_task_id: None,
            fanout_key: None,
            fanout_join_for: None,
        }],
    }
}

pub fn milestone_session_goal(program: &Program, milestone: &ProgramMilestone) -> String {
    format!(
        "{} · {} {}",
        program.goal.trim(),
        milestone.key.trim(),
        milestone.title.trim()
    )
}

pub fn validate_program_goal(goal: &str) -> Result<()> {
    let trimmed = goal.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS
    {
        anyhow::bail!("program goal must be 1-2000 characters");
    }
    Ok(())
}

pub fn validate_program_policy(policy: &ProgramPolicy) -> Result<()> {
    if !(1..=5).contains(&policy.max_attempts) {
        anyhow::bail!("program max_attempts must be between 1 and 5");
    }
    if policy.retry_backoff_secs > MAX_RETRY_BACKOFF_SECS {
        anyhow::bail!("program retry_backoff_secs must be between 0 and 86400");
    }
    if !(1..=10).contains(&policy.max_parallel_milestones) {
        anyhow::bail!("program max_parallel_milestones must be between 1 and 10");
    }
    if policy.token_budget == Some(0) {
        anyhow::bail!("program policy token budget must be greater than zero");
    }
    if policy
        .cost_budget_usd
        .is_some_and(|value| !value.is_finite() || value <= 0.0)
    {
        anyhow::bail!("program policy cost budget must be a positive finite number");
    }
    Ok(())
}

pub fn validate_program_budgets(
    token_budget: Option<u64>,
    cost_budget_usd: Option<f64>,
) -> Result<()> {
    if token_budget == Some(0) {
        anyhow::bail!("program token budget must be greater than zero");
    }
    if cost_budget_usd.is_some_and(|value| !value.is_finite() || value <= 0.0) {
        anyhow::bail!("program cost budget must be a positive finite number");
    }
    Ok(())
}

pub fn validate_milestone_key(key: &str) -> Result<()> {
    let key = key.trim();
    if key.is_empty() || key.len() > 64 {
        anyhow::bail!("milestone key must be 1-64 characters");
    }
    if !key
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_'))
    {
        anyhow::bail!("milestone key may contain only ASCII letters, digits, '.', '-', and '_'");
    }
    if key.starts_with('.') || key.ends_with('.') {
        anyhow::bail!("milestone key cannot start or end with '.'");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn validate_milestone_fields(
    title: &str,
    objective: &str,
    acceptance: &[String],
    write_scope: &[String],
    profile: &str,
    priority: i32,
    max_attempts: u32,
    token_budget: Option<u64>,
    cost_budget_usd: Option<f64>,
) -> Result<()> {
    if title.trim().is_empty() || title.trim().chars().count() > 300 {
        anyhow::bail!("milestone title must be 1-300 characters");
    }
    if objective.trim().is_empty()
        || objective.chars().count() > vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS
    {
        anyhow::bail!("milestone objective must be 1-8000 characters");
    }
    if acceptance.is_empty() || acceptance.len() > 32 {
        anyhow::bail!("milestone acceptance must contain 1-32 criteria");
    }
    for criterion in acceptance {
        if criterion.trim().is_empty()
            || criterion.chars().count() > vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS
        {
            anyhow::bail!("milestone acceptance criteria must be 1-2000 characters");
        }
    }
    if write_scope.len() > 64 {
        anyhow::bail!("milestone write scope cannot contain more than 64 entries");
    }
    for scope in write_scope {
        if scope.trim().is_empty() || scope.chars().count() > 512 {
            anyhow::bail!("milestone write scope entries must be 1-512 characters");
        }
    }
    if !matches!(profile, "coding" | "research" | "verification" | "generic") {
        anyhow::bail!("milestone profile must be coding, research, verification, or generic");
    }
    if !(-100..=100).contains(&priority) {
        anyhow::bail!("milestone priority must be between -100 and 100");
    }
    if !(1..=5).contains(&max_attempts) {
        anyhow::bail!("milestone max_attempts must be between 1 and 5");
    }
    if token_budget == Some(0) {
        anyhow::bail!("milestone token budget must be greater than zero");
    }
    if cost_budget_usd.is_some_and(|value| !value.is_finite() || value <= 0.0) {
        anyhow::bail!("milestone cost budget must be a positive finite number");
    }
    Ok(())
}

pub fn validate_milestone_dependencies(
    all: &[ProgramMilestone],
    milestone_id: Option<&str>,
    deps: &[String],
) -> Result<()> {
    let known = all
        .iter()
        .map(|milestone| milestone.id.as_str())
        .collect::<HashSet<_>>();
    let mut seen = HashSet::new();
    for dependency in deps {
        if !seen.insert(dependency.as_str()) {
            anyhow::bail!("milestone dependency {dependency} is duplicated");
        }
        if Some(dependency.as_str()) == milestone_id {
            anyhow::bail!("a milestone cannot depend on itself");
        }
        if !known.contains(dependency.as_str()) {
            anyhow::bail!("milestone dependency {dependency} does not exist in this program");
        }
    }
    if milestone_id.is_none() {
        // A new node has no dependents yet, and every dependency already forms
        // an acyclic graph because it was validated on creation/update.
        return Ok(());
    }
    let milestone_id = milestone_id.unwrap_or_default();
    let mut edges = all
        .iter()
        .map(|milestone| (milestone.id.clone(), milestone.deps.to_vec()))
        .collect::<HashMap<_, _>>();
    edges.insert(milestone_id.to_string(), deps.to_vec());
    let mut visiting = HashSet::new();
    let mut visited = HashSet::new();
    for node in edges.keys() {
        detect_cycle(node, &edges, &mut visiting, &mut visited)?;
    }
    Ok(())
}

fn detect_cycle(
    node: &str,
    edges: &HashMap<String, Vec<String>>,
    visiting: &mut HashSet<String>,
    visited: &mut HashSet<String>,
) -> Result<()> {
    if visited.contains(node) {
        return Ok(());
    }
    if !visiting.insert(node.to_string()) {
        anyhow::bail!("milestone dependencies contain a cycle at {node}");
    }
    if let Some(dependencies) = edges.get(node) {
        for dependency in dependencies {
            if edges.contains_key(dependency) {
                detect_cycle(dependency, edges, visiting, visited)?;
            }
        }
    }
    visiting.remove(node);
    visited.insert(node.to_string());
    Ok(())
}

pub fn validate_program_milestone_update(
    all: &[ProgramMilestone],
    milestone: &ProgramMilestone,
    update: &ProgramMilestoneUpdate,
) -> Result<()> {
    validate_milestone_key(&update.key)?;
    validate_milestone_fields(
        &update.title,
        &update.objective,
        &update.acceptance,
        &update.write_scope,
        &update.profile,
        update.priority,
        update.max_attempts,
        update.token_budget,
        update.cost_budget_usd,
    )?;
    validate_milestone_dependencies(all, Some(&milestone.id), &update.deps)
}

pub fn next_milestone_key(milestones: &[ProgramMilestone]) -> String {
    let highest = milestones
        .iter()
        .filter_map(|milestone| {
            milestone
                .key
                .split('.')
                .next()
                .and_then(|part| part.parse::<u32>().ok())
        })
        .max()
        .unwrap_or(0);
    (highest.saturating_add(1)).to_string()
}

pub fn milestone_counts(milestones: &[ProgramMilestone]) -> ProgramMilestoneCounts {
    let mut counts = ProgramMilestoneCounts::default();
    for milestone in milestones {
        counts.add(milestone.status);
    }
    counts
}

pub fn program_budget_exhausted(program: &Program, usage: &ProgramUsage) -> bool {
    program
        .token_budget
        .is_some_and(|budget| usage.token_spent >= budget)
        || program
            .cost_budget_usd
            .is_some_and(|budget| usage.cost_spent_usd >= budget)
}

pub fn milestone_budget_exhausted(milestone: &ProgramMilestone, session: &Session) -> bool {
    let tokens = session.tokens_in.saturating_add(session.tokens_out);
    milestone
        .token_budget
        .is_some_and(|budget| tokens >= budget)
        || milestone
            .cost_budget_usd
            .is_some_and(|budget| session.cost_spent_usd >= budget)
}

fn milestone_budget_exhausted_for_program(
    program: &Program,
    milestone: &ProgramMilestone,
    session: &Session,
) -> bool {
    let tokens = session.tokens_in.saturating_add(session.tokens_out);
    let token_budget = milestone.token_budget.or(program.policy.token_budget);
    let cost_budget = milestone.cost_budget_usd.or(program.policy.cost_budget_usd);
    token_budget.is_some_and(|budget| tokens >= budget)
        || cost_budget.is_some_and(|budget| session.cost_spent_usd >= budget)
}

fn effective_budget(
    program: &Program,
    milestone: &ProgramMilestone,
    program_usage: &ProgramUsage,
    milestone_usage: &ProgramUsage,
    reserved_by_other_milestones: ProgramReservation,
    share_count: u64,
) -> Result<(Option<u64>, Option<f64>)> {
    let share_count = share_count.max(1);
    // Milestone budgets are per milestone, not per attempt. Retries inherit
    // only the unused remainder so a bounded milestone cannot spend its full
    // allowance again on every automatic attempt.
    let mut token_budget = match milestone.token_budget.or(program.policy.token_budget) {
        Some(budget) => {
            let remaining = budget.saturating_sub(milestone_usage.token_spent);
            if remaining == 0 {
                anyhow::bail!(
                    "milestone token budget is exhausted after {} tokens",
                    milestone_usage.token_spent
                );
            }
            Some(remaining)
        }
        None => None,
    };
    if let Some(program_budget) = program.token_budget {
        let spent = program_usage.token_spent.min(program_budget);
        let remaining = program_budget
            .saturating_sub(spent)
            .saturating_sub(reserved_by_other_milestones.tokens);
        if remaining == 0 {
            if spent >= program_budget {
                anyhow::bail!("program token budget is exhausted");
            }
            anyhow::bail!("program token budget is fully reserved by active milestones");
        }
        // Split the remaining program allowance across milestones that can
        // actually run concurrently. This is what makes two parallel starts
        // disjoint instead of granting the full remainder to both.
        let fair_share = (program_budget / share_count).max(1);
        let allowance = fair_share.min(remaining);
        token_budget = Some(token_budget.map_or(allowance, |budget| budget.min(allowance)));
    }
    let mut cost_budget = match milestone.cost_budget_usd.or(program.policy.cost_budget_usd) {
        Some(budget) => {
            if !budget.is_finite() || budget <= 0.0 {
                anyhow::bail!("milestone cost budget is invalid");
            }
            let remaining = budget - milestone_usage.cost_spent_usd;
            if remaining <= f64::EPSILON {
                anyhow::bail!(
                    "milestone cost budget is exhausted after ${:.4}",
                    milestone_usage.cost_spent_usd
                );
            }
            Some(remaining)
        }
        None => None,
    };
    if let Some(program_budget) = program.cost_budget_usd {
        if !program_budget.is_finite() || program_budget <= 0.0 {
            anyhow::bail!("program cost budget is invalid");
        }
        let spent = program_usage.cost_spent_usd.max(0.0).min(program_budget);
        let remaining = (program_budget - spent - reserved_by_other_milestones.cost_usd).max(0.0);
        if remaining <= f64::EPSILON {
            if spent >= program_budget - f64::EPSILON {
                anyhow::bail!("program cost budget is exhausted");
            }
            anyhow::bail!("program cost budget is fully reserved by active milestones");
        }
        let fair_share = (program_budget / share_count as f64).max(f64::MIN_POSITIVE);
        let allowance = fair_share.min(remaining);
        cost_budget = Some(cost_budget.map_or(allowance, |budget| budget.min(allowance)));
    }
    Ok((token_budget, cost_budget))
}

fn milestone_aggregate_budget_exhausted(
    program: &Program,
    milestone: &ProgramMilestone,
    usage: &ProgramUsage,
) -> bool {
    let token_budget = milestone.token_budget.or(program.policy.token_budget);
    let cost_budget = milestone.cost_budget_usd.or(program.policy.cost_budget_usd);
    token_budget.is_some_and(|budget| usage.token_spent >= budget)
        || cost_budget.is_some_and(|budget| usage.cost_spent_usd >= budget)
}

fn milestone_effective_priority(
    milestone: &ProgramMilestone,
    now: OffsetDateTime,
    aging: Duration,
) -> i64 {
    let base = i64::from(milestone.priority.clamp(-100, 100));
    let retry_boost = if milestone.attempts > 0 { 10 } else { 0 };
    if aging.is_zero() {
        return base + retry_boost;
    }
    let age = OffsetDateTime::parse(&milestone.created_at, &Rfc3339)
        .map(|created| (now - created).whole_seconds().max(0))
        .unwrap_or(0);
    base + retry_boost + (age / aging.as_secs().max(1) as i64).min(MAX_AGING_BOOST)
}

fn retry_deadline(program: &Program, attempt: u32) -> Result<String> {
    let exponent = attempt.saturating_sub(1).min(20);
    let delay = program
        .policy
        .retry_backoff_secs
        .saturating_mul(1u64 << exponent)
        .min(MAX_RETRY_BACKOFF_SECS);
    (OffsetDateTime::now_utc() + time::Duration::seconds(delay as i64))
        .format(&Rfc3339)
        .context("formatting program retry deadline")
}

fn bounded_reason(reason: &str) -> String {
    reason
        .trim()
        .chars()
        .take(vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS)
        .collect()
}

fn program_aging() -> Duration {
    let seconds = std::env::var("VERLINPARK_PROGRAM_AGING_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(60)
        .min(86_400);
    if seconds == 0 {
        Duration::ZERO
    } else {
        Duration::from_secs(seconds)
    }
}

fn program_dispatch_grace_secs() -> u64 {
    std::env::var("VERLINPARK_PROGRAM_DISPATCH_GRACE_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(DEFAULT_DISPATCH_GRACE_SECS)
        .clamp(1, 3_600)
}

/// Build the input used by the store for a newly created program.
pub fn new_program_input(
    project_id: &str,
    goal: &str,
    policy: ProgramPolicy,
    token_budget: Option<u64>,
    cost_budget_usd: Option<f64>,
    activate: bool,
) -> NewProgram {
    NewProgram {
        project_id: project_id.to_string(),
        goal: goal.trim().to_string(),
        policy,
        token_budget,
        cost_budget_usd,
        status: if activate {
            ProgramStatus::Active
        } else {
            ProgramStatus::Draft
        },
        archived: false,
    }
}

pub fn program_update(
    goal: &str,
    policy: ProgramPolicy,
    token_budget: Option<u64>,
    cost_budget_usd: Option<f64>,
) -> ProgramUpdate {
    ProgramUpdate {
        goal: goal.trim().to_string(),
        policy,
        token_budget,
        cost_budget_usd,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn new_program_milestone_input(
    program_id: &str,
    key: String,
    title: &str,
    objective: &str,
    acceptance: Vec<String>,
    deps: Vec<String>,
    priority: i32,
    max_attempts: u32,
    profile: String,
    write_scope: Vec<String>,
    token_budget: Option<u64>,
    cost_budget_usd: Option<f64>,
) -> NewProgramMilestone {
    NewProgramMilestone {
        program_id: program_id.to_string(),
        key,
        title: title.trim().to_string(),
        objective: objective.trim().to_string(),
        acceptance,
        deps,
        priority,
        max_attempts,
        profile,
        write_scope,
        token_budget,
        cost_budget_usd,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn program_milestone_update(
    key: String,
    title: &str,
    objective: &str,
    acceptance: Vec<String>,
    deps: Vec<String>,
    priority: i32,
    max_attempts: u32,
    profile: String,
    write_scope: Vec<String>,
    token_budget: Option<u64>,
    cost_budget_usd: Option<f64>,
) -> ProgramMilestoneUpdate {
    ProgramMilestoneUpdate {
        key,
        title: title.trim().to_string(),
        objective: objective.trim().to_string(),
        acceptance,
        deps,
        priority,
        max_attempts,
        profile,
        write_scope,
        token_budget,
        cost_budget_usd,
    }
}

/// RPC/CLI-friendly list of program event kinds. Replay accepts every event;
/// this list only documents the vocabulary for operators and tests.
pub const PROGRAM_EVENT_KINDS: &[&str] = &[
    "program.created",
    "program.updated",
    "program.paused",
    "program.resumed",
    "program.completed",
    "program.failed",
    "program.deleted",
    "program.milestone.created",
    "program.milestone.updated",
    "program.milestone.started",
    "program.milestone.verified",
    "program.milestone.completed",
    "program.milestone.failed",
    "program.milestone.blocked",
    "program.milestone.retried",
    "program.milestone.skipped",
    "program.milestone.cancelled",
];

/// Serialize the program row used by event payloads. Kept public for tests
/// that assert full-row payloads without duplicating the event vocabulary.
pub fn program_event_payload(program: &Program) -> serde_json::Value {
    serde_json::to_value(program).unwrap_or(serde_json::Value::Null)
}

pub fn milestone_event_payload(milestone: &ProgramMilestone) -> serde_json::Value {
    serde_json::to_value(milestone).unwrap_or_else(|_| {
        json!({
            "id": milestone.id,
            "program_id": milestone.program_id,
            "status": milestone.status.as_str(),
        })
    })
}

#[cfg(test)]
mod test_suites;
