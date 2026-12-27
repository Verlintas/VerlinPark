use std::collections::{HashMap, HashSet, VecDeque};
use std::env;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_recursion::async_recursion;
use async_trait::async_trait;
use base64::Engine as _;
use sha2::{Digest, Sha256};

use anyhow::{Context, Result, anyhow};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::{oneshot, watch};
use tokio::time::timeout;
use uuid::Uuid;
use vp_protocol::remote::{
    DEFAULT_BUNDLE_CHUNK_BYTES, RemoteBundleSummary, RemoteIntegrationParams,
    RemoteIntegrationResult, RemoteIntegrationVerification,
};
use vp_protocol::types::{
    AgentInfo, AgentProbeResult, AgentRecord, AgentToolProbeResult, ApprovalMode,
    AutoBudgetExtension, AutoBudgetPolicy, BudgetMode, CapacityInfo, ConfigureAgentParams,
    ContextCheckpoint, ContextCheckpointDetailResult, ContextCompactionSummary, ContextMeasurement,
    ContextRestorePreflight, ContextRestoreResult, ContextStructuredState, EffectReceipt,
    EffectState, IntakeDispatchResult, IntakeTask, MERGE_SOURCE_REMOTE, MergeQueueEntry,
    MergeQueueSource, OrchestrationRecovery, PlanDepartment, PlanRevisionDetailResult, PlanTask,
    Program, ProgramMilestone, ProgramTickResult, Project, ReviseTeamPlanResult, RoleModels,
    RunBudgetSnapshot, SESSION_AUTO_PAUSED_EVENT, SESSION_AUTO_RESUMED_EVENT, ScheduledTask,
    SchedulerProjectStatus, SchedulerStatusResult, Session, SessionAutoBudgetState,
    SessionBudgetStatus, SessionCachePlanResult, SessionCachePlanRole, SessionCacheWarmResult,
    SessionCheckpoint, SessionCheckpointDiffResult, SessionCheckpointRestoreResult,
    SessionCompactResult, SessionForkResult, SessionMergeForkResult, SessionPreemptResult,
    SessionPreemptionResult, SessionRunCancelResult, SessionRunResumeResult, Skill, SourceCitation,
    SourceSearchHit, StallRecoveryMode, StoredMessage, TeamPlan, TodoItem, ToolBundleCatalogResult,
    ToolBundleCatalogRow, ToolBundleCategoryCount, ToolBundleDiffResult, ToolBundleHistoryEntry,
    ToolBundleHistoryResult, ToolBundleLastRun, ToolBundleMatrixResult, ToolBundleMatrixRow,
    ToolBundleResult, ToolBundleRoleResult, ToolBundleToolInfo, ToolBundleWarningInfo,
};
use vp_providers::{
    AnthropicProvider, ChatMessage, ChatRequest, OpenAiCompatibleProvider, Provider, ProviderError,
    StreamEvent, ToolCall, ToolSchema,
};
use vp_store::Store;

use crate::Engine;
use crate::RuntimeLeaseGuard;
use crate::acp;
use crate::budget::{BudgetReason, GovernorGate, Rejection, ScopeRequest, Spend};
use crate::budget_governor::{
    DECISION_EVENT_KIND, GovernorBudgetView, GovernorDenial, GovernorReason, GovernorRunContext,
    denial_payload,
};
use crate::permissions::{
    ApprovalDecision, RiskLevel, assess_acp_permission, assess_remote_acp_delegation, decide,
};
use crate::remote_integration::{self, RemoteIntegrationFailure};
use crate::scaling::ScalingSlots;
use crate::tooling::errors::ToolErrorCode;
use crate::tools::{ToolContext, ToolOutput, ToolRegistry};
use crate::worktree;

// The agent runtime is split into cohesive submodules. Shared state/control
// types stay in this parent module; the private re-exports below keep sibling
// access flat across the split without widening the public API.
mod approval_review;
mod context;
mod delegation;
mod dispatch;
mod merge;
mod plan;
mod prompt_audit;
mod provider;
mod run_loop;
mod schemas;
mod scout;
mod script;
mod service;
mod service_run;
mod support;
mod tools;

pub use prompt_audit::{PromptClauseAudit, RolePromptAudit, audit_role_prompts};

// Keep the original `crate::agent::...` paths for items that moved into
// child modules but are still referenced from other `vp-core` modules.
pub(crate) use context::conversation_from_events;
pub(crate) use plan::validate_team_plan;

pub(crate) fn global_session_cap() -> usize {
    env::var("VERLINPARK_GLOBAL_SESSION_CAP")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(4)
        .clamp(1, 32)
}

pub(crate) fn global_worker_cap() -> usize {
    env::var("VERLINPARK_GLOBAL_WORKERS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(12)
        .clamp(1, 100)
}

pub(crate) fn global_labour_cap() -> usize {
    env::var("VERLINPARK_GLOBAL_LABOUR")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(24)
        .clamp(1, 100)
}

fn compact_after_tokens() -> u64 {
    env::var("VERLINPARK_COMPACT_AFTER_TOKENS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
        .min(20_000_000)
}

fn context_window() -> u64 {
    env::var("VERLINPARK_CONTEXT_WINDOW")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(128_000)
        .min(10_000_000)
}

fn compact_keep_messages() -> usize {
    env::var("VERLINPARK_COMPACT_KEEP_MESSAGES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(8)
        .clamp(2, 100)
}

/// Token budget for the retained tail. `0` disables the token constraint and
/// leaves message-count selection in charge.
fn compact_keep_tokens() -> u64 {
    env::var("VERLINPARK_COMPACT_KEEP_TOKENS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(15_000)
        .min(2_000_000)
}

/// Fraction of the compaction threshold at which a summary snapshot may be
/// prepared in the run loop. It is never a second agent run.
fn compact_prepare_ratio() -> f64 {
    env::var("VERLINPARK_COMPACT_PREPARE_RATIO")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(0.6)
        .clamp(0.3, 0.95)
}

fn auto_expand_workers() -> bool {
    env::var("VERLINPARK_AUTO_EXPAND_WORKERS")
        .ok()
        .is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
}

fn priority_aging() -> Duration {
    let seconds = env::var("VERLINPARK_PRIORITY_AGING_SECS")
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

fn task_capacity_priority(session_priority: i32, task_priority: i32) -> i32 {
    session_priority
        .saturating_add(task_priority)
        .clamp(-100, 100)
}

fn effective_priority(priority: i32, enqueued_at: Instant, aging: Duration) -> i64 {
    if aging.is_zero() {
        return i64::from(priority);
    }
    let elapsed = enqueued_at.elapsed().as_millis() as i64;
    let interval = aging.as_millis().max(1) as i64;
    i64::from(priority) + (elapsed / interval).min(100)
}

#[derive(Clone)]
pub struct AgentConfig {
    pub provider: Arc<dyn Provider>,
    pub provider_name: String,
    pub model: String,
    pub role_models: RoleModels,
    pub base_url: Option<String>,
    pub max_turns: Option<u32>,
    pub max_tokens: Option<u32>,
    pub max_managers: usize,
    pub max_workers: usize,
    pub max_labour: usize,
    pub auto_expand_workers: bool,
    pub integration_command: Option<String>,
    pub tools: ToolRegistry,
    /// Maximum number of session runs active across the whole daemon.
    pub max_active_sessions: usize,
    /// Cross-session write-scope locks for Worker/Labour runs.
    pub scope_locks: Arc<ScopeLocks>,
    /// Daemon-wide Worker/Labour admission.
    pub capacity: Arc<CapacityController>,
    /// Maximum time to wait between provider stream events.
    pub provider_idle_timeout_secs: u64,
    /// Maximum time a blocking user question may wait for an answer.
    pub question_timeout_secs: u64,
    /// Risk-based approval policy for tool calls.
    pub approval_mode: ApprovalMode,
    /// Review non-asset permission requests with the requesting agent's
    /// supervisor instead of sending every routine prompt to the operator.
    /// Asset-risk requests (hardware/account/host/destructive) always stay
    /// with the operator.
    pub delegate_approvals: bool,
    /// Maximum time a tool/ACP approval may wait for a human.
    pub approval_timeout_secs: u64,
    /// Compact the active conversation after this many estimated tokens.
    /// Zero disables compaction.
    pub compact_after_tokens: u64,
    /// Number of recent messages to retain outside the compacted summary.
    pub compact_keep_messages: usize,
    /// Approximate token budget for the retained tail. The deterministic cut
    /// never splits a message and always keeps at least one message.
    pub compact_keep_tokens: u64,
    /// Fraction of the compaction threshold at which a prepared summary may
    /// be built. The swap still happens synchronously at the threshold.
    pub compact_prepare_ratio: f64,
    /// Base model context window in tokens. Zero disables automatic context
    /// management. Per-role role_models can override this.
    pub context_window: u64,
}

/// Daemon-wide admission control for Worker/Labour runs. Per-session caps still
/// apply; this prevents many sessions from each running their own full cap.
///
/// Permits are granted round-robin across sessions so one session cannot
/// monopolize the queue with a large batch.
pub struct CapacityController {
    workers: Arc<FairCapacity>,
    labour: Arc<FairCapacity>,
    worker_limit: usize,
    labour_limit: usize,
}

struct FairCapacity {
    limit: usize,
    aging: Duration,
    state: Mutex<FairState>,
}

struct FairState {
    active: usize,
    waiters: VecDeque<CapacityWaiter>,
    next_id: u64,
    last_session: Option<String>,
}

struct CapacityWaiter {
    id: u64,
    session_id: String,
    priority: i32,
    enqueued_at: Instant,
    sender: oneshot::Sender<()>,
}

pub struct CapacityPermit {
    queue: Arc<FairCapacity>,
}

impl Drop for CapacityPermit {
    fn drop(&mut self) {
        self.queue.release();
    }
}

impl FairCapacity {
    fn new_with_aging(limit: usize, aging: Duration) -> Self {
        Self {
            limit: limit.max(1),
            aging,
            state: Mutex::new(FairState {
                active: 0,
                waiters: VecDeque::new(),
                next_id: 0,
                last_session: None,
            }),
        }
    }

    fn available(&self) -> usize {
        self.state
            .lock()
            .map(|state| self.limit.saturating_sub(state.active))
            .unwrap_or(0)
    }

    fn try_acquire(self: &Arc<Self>, session_id: &str) -> Option<CapacityPermit> {
        let mut state = self.state.lock().ok()?;
        if state.active >= self.limit || !state.waiters.is_empty() {
            return None;
        }
        state.active += 1;
        state.last_session = Some(session_id.to_string());
        drop(state);
        Some(CapacityPermit {
            queue: self.clone(),
        })
    }

    async fn acquire(
        self: &Arc<Self>,
        session_id: &str,
        priority: i32,
        control: &RunControl,
    ) -> Option<CapacityPermit> {
        let (waiter_id, receiver) = {
            let mut state = self.state.lock().ok()?;
            if state.active < self.limit && state.waiters.is_empty() {
                state.active += 1;
                state.last_session = Some(session_id.to_string());
                return Some(CapacityPermit {
                    queue: self.clone(),
                });
            }
            let id = state.next_id;
            state.next_id = state.next_id.saturating_add(1);
            let (sender, receiver) = oneshot::channel();
            state.waiters.push_back(CapacityWaiter {
                id,
                session_id: session_id.to_string(),
                priority,
                enqueued_at: Instant::now(),
                sender,
            });
            (id, receiver)
        };
        tokio::select! {
            result = receiver => {
                if result.is_ok() {
                    Some(CapacityPermit { queue: self.clone() })
                } else {
                    None
                }
            }
            _ = wait_for_cancel(control) => {
                let removed = {
                    let mut state = self.state.lock().ok()?;
                    state
                        .waiters
                        .iter()
                        .position(|waiter| waiter.id == waiter_id)
                        .map(|index| state.waiters.remove(index))
                };
                if removed.is_none() {
                    // The permit was granted concurrently with cancellation.
                    self.release();
                }
                None
            }
        }
    }

    fn release(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.active = state.active.saturating_sub(1);
            self.grant_waiters(&mut state);
        }
    }

    fn grant_waiters(&self, state: &mut FairState) {
        while state.active < self.limit && !state.waiters.is_empty() {
            let aging = self.aging;
            let highest = state
                .waiters
                .iter()
                .map(|waiter| effective_priority(waiter.priority, waiter.enqueued_at, aging))
                .max()
                .expect("waiters are not empty");
            let candidates = state
                .waiters
                .iter()
                .enumerate()
                .filter(|(_, waiter)| {
                    effective_priority(waiter.priority, waiter.enqueued_at, aging) == highest
                })
                .map(|(index, _)| index)
                .collect::<Vec<_>>();
            let index = candidates
                .iter()
                .copied()
                .find(|index| {
                    state.last_session.as_deref() != Some(state.waiters[*index].session_id.as_str())
                })
                .unwrap_or(candidates[0]);
            let waiter = state.waiters.remove(index).expect("waiter index exists");
            state.active += 1;
            let session_id = waiter.session_id.clone();
            if waiter.sender.send(()).is_ok() {
                state.last_session = Some(session_id);
            } else {
                state.active = state.active.saturating_sub(1);
            }
        }
    }
}

impl CapacityController {
    /// Construct a daemon-wide Worker/Labour admission controller. Embedders
    /// (including the deterministic benchmark harness) must provide the same
    /// explicit limits as the daemon; the controller never widens a session's
    /// configured caps.
    pub fn new(workers: usize, labour: usize) -> Self {
        Self::new_with_aging(workers, labour, priority_aging())
    }

    fn new_with_aging(workers: usize, labour: usize, aging: Duration) -> Self {
        let worker_limit = workers.max(1);
        let labour_limit = labour.max(1);
        Self {
            workers: Arc::new(FairCapacity::new_with_aging(worker_limit, aging)),
            labour: Arc::new(FairCapacity::new_with_aging(labour_limit, aging)),
            worker_limit,
            labour_limit,
        }
    }

    fn snapshot(&self) -> CapacityInfo {
        CapacityInfo {
            worker_limit: self.worker_limit,
            worker_available: self.workers.available(),
            labour_limit: self.labour_limit,
            labour_available: self.labour.available(),
        }
    }

    fn try_acquire(&self, role: AgentRole, session_id: &str) -> Option<CapacityPermit> {
        match role {
            // Scouts are read-only but still make provider calls. They account
            // against the Worker lane so a team cannot bypass daemon-wide
            // capacity by spawning assistants.
            AgentRole::Worker | AgentRole::Scout => self.workers.try_acquire(session_id),
            AgentRole::Labour => self.labour.try_acquire(session_id),
            _ => None,
        }
    }

    async fn acquire(
        &self,
        role: AgentRole,
        session_id: &str,
        priority: i32,
        control: &RunControl,
    ) -> Option<CapacityPermit> {
        match role {
            AgentRole::Worker | AgentRole::Scout => {
                self.workers.acquire(session_id, priority, control).await
            }
            AgentRole::Labour => self.labour.acquire(session_id, priority, control).await,
            _ => None,
        }
    }
}

/// A daemon-wide registry of active task write scopes. Tasks in different
/// sessions that overlap wait for each other; tasks in the same session are
/// allowed to share (their own scheduler already serializes them).
///
/// Production instances use the daemon store as the authoritative registry, so
/// leases survive a client reconnect and are visible through `task.queue`.
/// `Default` keeps an in-memory registry for unit tests and embedders.
#[derive(Default)]
pub struct ScopeLocks {
    entries: Mutex<Vec<ScopeLockEntry>>,
    changed: tokio::sync::Notify,
    store: Option<Store>,
}

struct ScopeLockEntry {
    project_id: String,
    session_id: String,
    agent_id: String,
    scopes: Vec<String>,
}

pub struct ScopeLockGuard {
    locks: Arc<ScopeLocks>,
    project_id: String,
    agent_id: String,
}

impl ScopeLocks {
    pub fn with_store(store: Store) -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
            changed: tokio::sync::Notify::new(),
            store: Some(store),
        }
    }

    async fn acquire(
        self: &Arc<Self>,
        project_id: &str,
        session_id: &str,
        agent_id: &str,
        scopes: &[String],
        control: &RunControl,
    ) -> Result<Option<ScopeLockGuard>> {
        loop {
            if control.is_cancelled() {
                return Ok(None);
            }
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let acquired = if let Some(store) = &self.store {
                store.try_acquire_write_lease(project_id, session_id, agent_id, scopes)?
            } else {
                let mut entries = self
                    .entries
                    .lock()
                    .map_err(|_| anyhow!("scope lock mutex poisoned"))?;
                let conflict = entries.iter().find(|entry| {
                    entry.project_id == project_id
                        && entry.session_id != session_id
                        && scopes_overlap(&entry.scopes, scopes)
                });
                if conflict.is_none() {
                    entries.push(ScopeLockEntry {
                        project_id: project_id.to_string(),
                        session_id: session_id.to_string(),
                        agent_id: agent_id.to_string(),
                        scopes: scopes.to_vec(),
                    });
                    true
                } else {
                    false
                }
            };
            if acquired {
                return Ok(Some(ScopeLockGuard {
                    locks: self.clone(),
                    project_id: project_id.to_string(),
                    agent_id: agent_id.to_string(),
                }));
            }
            tokio::select! {
                _ = &mut changed => {}
                _ = wait_for_cancel(control) => return Ok(None),
            }
        }
    }
}

impl Drop for ScopeLockGuard {
    fn drop(&mut self) {
        if let Some(store) = &self.locks.store {
            if let Err(error) = store.release_write_lease(&self.agent_id) {
                tracing::warn!(%error, agent_id = %self.agent_id, "failed to release write lease");
            }
        } else if let Ok(mut entries) = self.locks.entries.lock() {
            entries.retain(|entry| {
                !(entry.project_id == self.project_id && entry.agent_id == self.agent_id)
            });
        }
        self.locks.changed.notify_waiters();
    }
}

#[derive(Clone)]
pub struct AgentService {
    engine: Engine,
    config: Arc<RwLock<Option<AgentConfig>>>,
    runs: Arc<Mutex<HashMap<String, Arc<RunControl>>>>,
    auto_resolver_started: Arc<AtomicBool>,
    task_scheduler_started: Arc<AtomicBool>,
    scaling_started: Arc<AtomicBool>,
    global_slots: Arc<AdmissionGate>,
    capacity: Arc<CapacityController>,
}

fn continuation_claim_secs() -> u64 {
    env::var("VERLINPARK_CONTINUATION_CLAIM_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(120)
        .clamp(10, 3_600)
}

fn continuation_retry_backoff_secs(attempts: u32) -> i64 {
    let base = env::var("VERLINPARK_CONTINUATION_RETRY_SECS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(15)
        .clamp(1, 300);
    base.saturating_mul(i64::from(attempts.max(1))).min(900)
}

struct RunControl {
    cancelled: watch::Sender<bool>,
    paused: watch::Sender<bool>,
    finalized: tokio::sync::Mutex<Option<String>>,
    manual: bool,
    cancellable: bool,
    preempt: crate::preemption::Token,
    preemption_policy: Mutex<vp_protocol::types::PreemptionPolicy>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResumeMode {
    Manual,
    Auto,
}

impl RunControl {
    fn new() -> Self {
        Self::with_manual(false, true)
    }

    fn new_manual() -> Self {
        Self::with_manual(true, true)
    }

    fn new_operation() -> Self {
        Self::with_manual(true, false)
    }

    fn with_manual(manual: bool, cancellable: bool) -> Self {
        let (cancelled, _) = watch::channel(false);
        let (paused, _) = watch::channel(false);
        Self {
            cancelled,
            paused,
            finalized: tokio::sync::Mutex::new(None),
            manual,
            cancellable,
            preempt: crate::preemption::Token::disabled(),
            preemption_policy: Mutex::new(vp_protocol::types::PreemptionPolicy::default()),
        }
    }

    /// Arm automatic wall-clock preemption for this run. The token is created
    /// with the control so an explicit `session.preempt` can fire during
    /// admission, before the run loop has its exact budget start.
    fn arm_preemption(
        &self,
        time_budget_secs: Option<u64>,
        policy: vp_protocol::types::PreemptionPolicy,
    ) {
        let deadline =
            time_budget_secs.map(|secs| Instant::now() + Duration::from_secs(secs.max(1)));
        self.arm_preemption_deadline(deadline, policy);
    }

    fn arm_preemption_deadline(
        &self,
        deadline: Option<Instant>,
        policy: vp_protocol::types::PreemptionPolicy,
    ) {
        crate::preemption::apply_policy(&self.preempt, &policy);
        self.preempt
            .set_deadline(deadline.filter(|_| policy.enabled));
        if let Ok(mut stored) = self.preemption_policy.lock() {
            *stored = policy;
        }
    }

    fn preemption_policy(&self) -> vp_protocol::types::PreemptionPolicy {
        self.preemption_policy
            .lock()
            .map(|policy| policy.clone())
            .unwrap_or_default()
    }
    fn preempt_report(&self) -> Option<crate::preemption::Snapshot> {
        self.preempt.snapshot()
    }

    fn is_preempted(&self) -> bool {
        self.preempt.is_preempted()
    }

    /// Operator-triggered hard preemption. This is distinct from `cancel`:
    /// it aborts provider/tool work in flight instead of waiting for the next
    /// turn boundary.
    fn request_preempt(&self) -> crate::preemption::Snapshot {
        let phase = self.preempt.phase();
        let side_effects_unknown = phase == crate::preemption::Phase::Tool;
        self.preempt.trigger(
            crate::preemption::Reason::Explicit,
            phase,
            side_effects_unknown,
        )
    }

    async fn finalize_session(
        &self,
        engine: &Engine,
        session_id: &str,
        status: &str,
    ) -> Result<()> {
        let mut finalized = self.finalized.lock().await;
        *finalized = Some(status.to_string());
        engine.budget_registry().clear_session(session_id);
        engine.clear_unlimited_flag(session_id);
        if let Err(error) = engine.interrupt_running_plan_tasks(session_id).await {
            tracing::warn!(%error, session_id, "failed to clear running plan tasks");
        }
        engine.update_session_status(session_id, status).await
    }

    fn cancel(&self) {
        self.cancelled.send_replace(true);
    }

    fn pause(&self) {
        self.paused.send_replace(true);
    }

    fn resume(&self) {
        self.paused.send_replace(false);
    }

    fn is_cancelled(&self) -> bool {
        *self.cancelled.borrow()
    }

    fn is_paused(&self) -> bool {
        *self.paused.borrow()
    }

    fn subscribe(&self) -> watch::Receiver<bool> {
        self.cancelled.subscribe()
    }

    fn subscribe_paused(&self) -> watch::Receiver<bool> {
        self.paused.subscribe()
    }
}

/// Arm the wall-clock preemption deadline from the effective session budget.
/// Auto sessions use the cumulative remainder instead of a fresh per-run
/// window; fixed sessions keep the legacy `time_budget_secs` deadline.
pub(in crate::agent) async fn arm_session_preemption(
    engine: &Engine,
    session: &Session,
    control: &RunControl,
    policy: vp_protocol::types::PreemptionPolicy,
) -> Result<()> {
    let status = engine.session_budget(&session.id).await?;
    if status.unlimited {
        // Unlimited bypasses retained time budgets; preemption must not abort
        // the run at a cap the governor no longer enforces.
        control.arm_preemption_deadline(None, policy);
    } else if status.mode == BudgetMode::Auto {
        let deadline = status
            .remaining_secs
            .filter(|remaining| *remaining > 0)
            .map(|remaining| Instant::now() + Duration::from_secs(remaining));
        control.arm_preemption_deadline(deadline, policy);
    } else {
        control.arm_preemption(session.time_budget_secs, policy);
    }
    Ok(())
}

/// Build the run-local [`SessionBudget`] from the persisted effective budget
/// view. Every run/manual-entry path shares this helper so Auto effective
/// limits, operator top-ups, unlimited toggles, cumulative wall-clock state,
/// and scaling slots reach manual compaction, cache warm, restore preflight,
/// plan resume, and journal snapshots — not only the top-level run loop.
pub(in crate::agent) async fn load_session_budget(
    engine: &Engine,
    session: &Session,
    config: Option<&AgentConfig>,
) -> Result<SessionBudget> {
    let status = engine.session_budget(&session.id).await?;
    let (managers, workers, labour) = config
        .map(|config| (config.max_managers, config.max_workers, config.max_labour))
        .unwrap_or((4, 6, 12));
    let mut budget = SessionBudget::new(
        session.token_budget,
        session.tokens_in + session.tokens_out,
        AgentCaps {
            managers,
            workers,
            labour,
        },
    )
    .with_cost(session.cost_budget_usd, session.cost_spent_usd)
    .with_time(session.time_budget_secs)
    .with_unlimited_flag(engine.unlimited_flag(&session.id, session.unlimited))
    .with_scaling_slots(engine.scaling_slots(
        &session.id,
        &session.project_id,
        workers,
        labour,
    ));
    // Only Auto sessions keep a cumulative cross-run wall clock. Fixed
    // sessions use the legacy per-run active window and must not inherit
    // retained Auto state elapsed time after a mode switch.
    let elapsed_secs = if status.mode == BudgetMode::Auto {
        status
            .state
            .as_ref()
            .map(|state| state.elapsed_secs)
            .unwrap_or(0)
    } else {
        0
    };
    if elapsed_secs > 0 {
        budget = budget.with_cumulative_elapsed(elapsed_secs);
    }
    budget.apply_status(&status);
    if status.remaining_secs.is_some() {
        budget.set_remaining_time(status.remaining_secs);
    }
    Ok(budget)
}

/// Daemon-wide session admission with explicit priority. Higher priority runs
/// are admitted first; ties prefer a different session/project from the last
/// admitted one so one project cannot monopolize all slots.
struct AdmissionGate {
    limit: usize,
    aging: Duration,
    state: Mutex<AdmissionState>,
}

struct AdmissionState {
    active: usize,
    waiters: Vec<AdmissionWaiter>,
    next_id: u64,
    last_session: Option<String>,
    last_project: Option<String>,
}

struct AdmissionWaiter {
    id: u64,
    session_id: String,
    project_id: String,
    priority: i32,
    enqueued_at: Instant,
    sender: oneshot::Sender<()>,
}

struct AdmissionPermit {
    gate: Arc<AdmissionGate>,
}

impl Drop for AdmissionPermit {
    fn drop(&mut self) {
        self.gate.release();
    }
}

impl AdmissionGate {
    fn new(limit: usize) -> Self {
        Self::new_with_aging(limit, priority_aging())
    }

    fn new_with_aging(limit: usize, aging: Duration) -> Self {
        Self {
            limit: limit.max(1),
            aging,
            state: Mutex::new(AdmissionState {
                active: 0,
                waiters: Vec::new(),
                next_id: 0,
                last_session: None,
                last_project: None,
            }),
        }
    }

    async fn acquire(
        self: &Arc<Self>,
        session_id: &str,
        project_id: &str,
        priority: i32,
        control: &RunControl,
    ) -> Option<AdmissionPermit> {
        let (waiter_id, receiver) = {
            let mut state = self.state.lock().ok()?;
            if state.active < self.limit && state.waiters.is_empty() {
                state.active += 1;
                state.last_session = Some(session_id.to_string());
                state.last_project = Some(project_id.to_string());
                return Some(AdmissionPermit { gate: self.clone() });
            }
            let id = state.next_id;
            state.next_id = state.next_id.saturating_add(1);
            let (sender, receiver) = oneshot::channel();
            state.waiters.push(AdmissionWaiter {
                id,
                session_id: session_id.to_string(),
                project_id: project_id.to_string(),
                priority,
                enqueued_at: Instant::now(),
                sender,
            });
            (id, receiver)
        };
        tokio::select! {
            result = receiver => {
                if result.is_ok() {
                    Some(AdmissionPermit { gate: self.clone() })
                } else {
                    None
                }
            }
            _ = wait_for_cancel(control) => {
                let removed = {
                    let mut state = self.state.lock().ok()?;
                    state
                        .waiters
                        .iter()
                        .position(|waiter| waiter.id == waiter_id)
                        .map(|index| state.waiters.remove(index))
                };
                if removed.is_none() {
                    self.release();
                }
                None
            }
        }
    }

    fn release(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.active = state.active.saturating_sub(1);
            self.grant_waiters(&mut state);
        }
    }

    fn grant_waiters(&self, state: &mut AdmissionState) {
        while state.active < self.limit {
            let waiter = {
                let last_session = state.last_session.as_deref();
                let last_project = state.last_project.as_deref();
                take_admission_waiter(&mut state.waiters, last_session, last_project, self.aging)
            };
            let Some(waiter) = waiter else {
                break;
            };
            state.active += 1;
            let session_id = waiter.session_id.clone();
            let project_id = waiter.project_id.clone();
            if waiter.sender.send(()).is_ok() {
                state.last_session = Some(session_id);
                state.last_project = Some(project_id);
            } else {
                state.active = state.active.saturating_sub(1);
            }
        }
    }

    #[cfg(test)]
    fn snapshot(&self) -> (usize, usize, usize) {
        self.state
            .lock()
            .map(|state| (self.limit, state.active, state.waiters.len()))
            .unwrap_or((self.limit, 0, 0))
    }
}

fn take_admission_waiter(
    waiters: &mut Vec<AdmissionWaiter>,
    last_session: Option<&str>,
    last_project: Option<&str>,
    aging: Duration,
) -> Option<AdmissionWaiter> {
    if waiters.is_empty() {
        return None;
    }
    let highest = waiters
        .iter()
        .map(|waiter| effective_priority(waiter.priority, waiter.enqueued_at, aging))
        .max()?;
    let candidates = waiters
        .iter()
        .enumerate()
        .filter(|(_, waiter)| {
            effective_priority(waiter.priority, waiter.enqueued_at, aging) == highest
        })
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let index = candidates
        .iter()
        .copied()
        .find(|index| Some(waiters[*index].session_id.as_str()) != last_session)
        .or_else(|| {
            candidates
                .iter()
                .copied()
                .find(|index| Some(waiters[*index].project_id.as_str()) != last_project)
        })
        .unwrap_or(candidates[0]);
    Some(waiters.remove(index))
}

async fn wait_for_resume(control: &RunControl) -> bool {
    let mut paused = control.subscribe_paused();
    let mut cancelled = control.subscribe();
    loop {
        if control.is_cancelled() || control.is_preempted() {
            return false;
        }
        if !*paused.borrow() {
            return true;
        }
        tokio::select! {
            changed = paused.changed() => {
                if changed.is_err() {
                    return false;
                }
            }
            changed = cancelled.changed() => {
                if changed.is_err() || *cancelled.borrow() {
                    return false;
                }
            }
            _ = control.preempt.cancelled() => return false,
        }
    }
}

async fn wait_for_task_resume(
    engine: &Engine,
    session_id: &str,
    spec: &AgentSpec,
    control: &RunControl,
) -> Result<bool> {
    loop {
        if !wait_for_resume(control).await {
            return Ok(false);
        }
        if control.is_cancelled() || control.is_preempted() {
            return Ok(false);
        }
        let Some(task_id) = &spec.task_id else {
            return Ok(true);
        };
        match engine
            .plan_task_status(session_id, task_id)
            .await?
            .as_deref()
        {
            Some("cancelling" | "cancelled") => return Ok(false),
            Some("pausing") => {
                engine.mark_plan_task_paused(session_id, task_id).await?;
                continue;
            }
            Some("paused") => {
                let mut state = engine.scheduler().subscribe_state();
                // Re-check after subscribing so a resume between the first
                // status read and the subscription cannot be lost.
                if engine
                    .plan_task_status(session_id, task_id)
                    .await?
                    .as_deref()
                    != Some("paused")
                {
                    continue;
                }
                tokio::select! {
                    changed = state.changed() => {
                        if changed.is_err() {
                            return Ok(false);
                        }
                    }
                    _ = wait_for_cancel(control) => return Ok(false),
                }
            }
            _ => return Ok(true),
        }
    }
}

/// Event kind for a turn-boundary pause requested by the deterministic
/// resource governor. This is distinct from `session.auto_paused`, which means
/// the auto-budget controller itself paused the run.
pub(in crate::agent) const SESSION_RESOURCE_PAUSED_EVENT: &str = "session.resource.paused";

/// Map a governor decision to a bounded pause reason at a safe turn boundary.
/// Only block actions (`defer`, `pause`, `stop`) pause; `continue` and `warn`
/// never do.
pub(in crate::agent) fn resource_turn_pause_reason(
    decision: &crate::engine::resources::ResourceGovernorDecision,
    auto_budget_active: bool,
) -> Option<String> {
    if !decision.should_block() {
        return None;
    }
    // Readiness is the R2a new-work dispatch gate. An active run is already
    // subject to approval, effect, merge, Verifier, and land gates; pausing it
    // on readiness would deadlock normal approval flow and mutating MCP
    // receipts that the current run must be allowed to finish. New plan work
    // still defers through `resource_governor_decision(.., "dispatch")`.
    if decision.reason == "readiness_blocked" {
        return None;
    }
    // An Auto policy measures its completion reserve against the hard cap,
    // which is normally far above the current effective allowance. Applying
    // that reserve at every turn would pause a healthy fresh Auto session, so
    // the Auto controller's own runway protection owns that dimension. Fixed
    // budgets keep the full reserve gate.
    if auto_budget_active && decision.reason.starts_with("completion_reserve_") {
        return None;
    }
    let reason = decision.reason.trim();
    if reason.is_empty() {
        Some(format!("resource_{}", decision.action))
    } else {
        Some(reason.chars().take(160).collect())
    }
}

/// Verification and trusted internal repair runs protect already-produced work
/// (the completion reserve) and keep running so a blocked session can still
/// become mergeable. Everything that starts new work respects the turn-boundary
/// resource block.
pub(in crate::agent) fn resource_turn_pause_applies(role: AgentRole, auto_approve: bool) -> bool {
    !auto_approve && !matches!(role, AgentRole::Verifier)
}

/// Verification/Scout evidence work is not admitted by the critical-path
/// governor; it keeps department/session/project budgets and the completion
/// reserve. This preserves the pre-R3b no-deferral behavior after those roles
/// stopped consuming the implementation task envelope.
pub(in crate::agent) fn critical_path_gate_applies(role: AgentRole) -> bool {
    !matches!(role, AgentRole::Verifier | AgentRole::Scout)
}

/// R2b true turn-boundary resource pause. Every user-work role observes the
/// same deterministic session decision before a provider request. A block
/// preserves the worktree/commit and waits for an explicit operator
/// resume/top-up; it never runs a provider or tool call while paused. Returns
/// `false` when the run was cancelled or preempted instead of resumed.
pub(in crate::agent) async fn pause_for_resource_block(
    engine: &Engine,
    session: &Session,
    spec: &AgentSpec,
    control: &RunControl,
    budget: &SessionBudget,
    auto_budget_active: bool,
) -> Result<bool> {
    loop {
        if control.is_cancelled() || control.is_preempted() {
            return Ok(false);
        }
        let decision = engine.resource_governor_turn_decision(&session.id).await?;
        let Some(reason) = resource_turn_pause_reason(&decision, auto_budget_active) else {
            // The turn is not pausing, so an active rescue grant has done its
            // one job: release the completion reserve for this boundary. The
            // receipt is one-shot and idempotent. If the receipt cannot be
            // persisted, fail closed: continuing would leave the reserve
            // released for later boundaries without a durable one-shot
            // receipt. A turn that still pauses on a hard cap never reaches
            // this branch.
            if let Some(grant_id) = decision
                .details
                .get("rescue")
                .and_then(|rescue| rescue.get("grant_id"))
                .and_then(|value| value.as_str())
            {
                match engine.consume_rescue_grant(&session.id, grant_id).await {
                    Ok(true) => {}
                    // Another concurrent boundary consumed, or the grant
                    // expired/stopped matching after the decision was built.
                    // Re-evaluate the governor instead of proceeding on a
                    // released reserve without a one-shot receipt.
                    Ok(false) => continue,
                    Err(error) => {
                        tracing::error!(
                            %error,
                            session_id = %session.id,
                            grant_id,
                            "failed to persist rescue grant receipt; stopping the turn"
                        );
                        return Ok(false);
                    }
                }
            }
            return Ok(true);
        };
        // A project policy may release the completion reserve once at this
        // safe boundary. The helper is a no-op unless the pause is exactly on
        // `completion_reserve_*`, the session is eligible, and no rescue grant
        // was ever recorded. On success, re-evaluate immediately so the active
        // grant is consumed by the normal non-pausing branch above.
        if reason.starts_with("completion_reserve_") {
            match engine.maybe_auto_rescue(&session.id, &reason).await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(error) => tracing::warn!(
                    %error,
                    session_id = %session.id,
                    "auto rescue eligibility failed; keeping the normal resource pause"
                ),
            }
        }
        engine.record_resource_decision(&decision).await?;
        engine
            .append_event(
                &session.id,
                SESSION_RESOURCE_PAUSED_EVENT,
                json!({
                    "schema": "verlinpark.resource_pause/v1",
                    "phase": "turn",
                    "action": decision.action,
                    "reason": reason,
                    "bottleneck": decision.bottleneck,
                    "generated_at": decision.generated_at,
                    "role": spec.role.as_str(),
                    "agent_id": spec.id,
                    "task_id": spec.task_id,
                    "details": decision.details,
                }),
            )
            .await?;
        {
            let finalized = control.finalized.lock().await;
            if finalized.is_some() {
                return Ok(false);
            }
            control.pause();
            // Operator decision time must not consume the wall-clock budget or
            // race a preemption timer armed before the pause.
            if !budget.is_clock_paused() {
                budget.pause_clock();
            }
            control.arm_preemption_deadline(None, control.preemption_policy());
            engine.update_session_status(&session.id, "paused").await?;
        }
        let resumed = wait_for_task_resume(engine, &session.id, spec, control).await?;
        budget.resume_clock();
        control.arm_preemption_deadline(budget.wall_clock_deadline(), control.preemption_policy());
        if !resumed {
            return Ok(false);
        }
        // Repair the pause/resume status race: an operator resume can land
        // between `control.pause()` and the status write above.
        if !control.is_paused() && !control.is_cancelled() && !control.is_preempted() {
            engine.update_session_status(&session.id, "running").await?;
        }
        // Re-evaluate before the provider call. A resume without a resource
        // change (no top-up, unchanged attention cap) must not bypass the
        // block; a real resource change releases it. This loop is operator
        // driven and never spins on its own.
    }
}

async fn wait_for_cancel(control: &RunControl) {
    // Subscribe before checking the current value so a cancellation between
    // an initial check and subscribing cannot be lost. If it already fired,
    // the borrowed value is true immediately; otherwise the receiver was
    // registered before the check and will observe every later send.
    let mut cancelled = control.subscribe();
    let preempt = control.preempt.clone();
    if *cancelled.borrow() || control.is_cancelled() || control.is_preempted() {
        return;
    }
    tokio::select! {
        _ = async {
            loop {
                if cancelled.changed().await.is_err() {
                    break;
                }
                if *cancelled.borrow() || control.is_cancelled() {
                    break;
                }
            }
        } => {}
        _ = preempt.cancelled() => {}
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AgentRole {
    Leader,
    Manager,
    Worker,
    Verifier,
    Labour,
    /// Auxiliary read-only exploration agent. It is not part of the
    /// Leader → Manager → Worker → Labour delegation chain and never owns a
    /// task worktree, merge entry, or commit.
    Scout,
}

impl AgentRole {
    fn as_str(self) -> &'static str {
        match self {
            Self::Leader => "leader",
            Self::Manager => "manager",
            Self::Worker => "worker",
            Self::Verifier => "verifier",
            Self::Labour => "labour",
            Self::Scout => "scout",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "leader" => Some(Self::Leader),
            "manager" => Some(Self::Manager),
            "worker" => Some(Self::Worker),
            "verifier" => Some(Self::Verifier),
            "labour" => Some(Self::Labour),
            "scout" => Some(Self::Scout),
            _ => None,
        }
    }

    fn default_name(self) -> &'static str {
        match self {
            Self::Leader => "Leader",
            Self::Manager => "Manager",
            Self::Worker => "Worker",
            Self::Verifier => "Verifier",
            Self::Labour => "Labour",
            Self::Scout => "Scout",
        }
    }

    fn child_role(self) -> Option<Self> {
        match self {
            Self::Leader => Some(Self::Manager),
            Self::Manager => Some(Self::Worker),
            Self::Worker => Some(Self::Labour),
            Self::Verifier | Self::Labour | Self::Scout => None,
        }
    }

    /// Task-scoped agents receive `run/task` in the v3 head prefix. A Leader
    /// follow-up (and a Manager's department objective) must not turn the
    /// current prompt into a head system section.
    fn task_scoped(self) -> bool {
        matches!(
            self,
            Self::Worker | Self::Labour | Self::Verifier | Self::Scout
        )
    }

    pub(crate) fn allows_tool(self, profile: AgentProfile, name: &str) -> bool {
        if name == "wait_for_gate" && self == Self::Labour {
            return false;
        }
        match self {
            Self::Leader => true,
            Self::Manager => {
                matches!(
                    name,
                    "read_file"
                        | "list_dir"
                        | "grep"
                        | "find_files"
                        | "file_info"
                        | "read_files"
                        | "project_profile"
                        | "git"
                        | "repo_map"
                        | "find_symbol"
                        | "find_references"
                        | "dependency_graph"
                        | "build_context"
                        | "affected_tests"
                        | "lsp_query"
                        | "read_pdf"
                        | "read_image"
                        | "read_document"
                        | "archive_list"
                        | "media_info"
                        | "data_query"
                        | "read_tool_output"
                        | "wait_for_gate"
                        | "remote_read"
                        | "remote_list"
                        | "remote_git"
                ) || (profile == AgentProfile::Research
                    && matches!(name, "fetch_url" | "web_search"))
            }
            Self::Verifier => {
                matches!(
                    name,
                    "read_file"
                        | "list_dir"
                        | "grep"
                        | "find_files"
                        | "file_info"
                        | "read_files"
                        | "project_profile"
                        | "git"
                        | "repo_map"
                        | "find_symbol"
                        | "find_references"
                        | "dependency_graph"
                        | "build_context"
                        | "affected_tests"
                        | "lsp_query"
                        | "read_pdf"
                        | "read_image"
                        | "read_document"
                        | "archive_list"
                        | "media_info"
                        | "data_query"
                        | "read_tool_output"
                        | "shell"
                        | "run_project_task"
                        | "code_diagnostics"
                        | "process"
                        | "wait_for"
                        | "local_http"
                        | "remote_read"
                        | "remote_list"
                        | "remote_git"
                ) || (profile == AgentProfile::Research
                    && matches!(name, "fetch_url" | "web_search"))
            }
            Self::Scout => matches!(
                name,
                "read_file"
                    | "list_dir"
                    | "grep"
                    | "find_files"
                    | "file_info"
                    | "read_files"
                    | "git"
                    | "repo_map"
                    | "find_symbol"
                    | "find_references"
                    | "dependency_graph"
                    | "affected_tests"
                    | "code_diagnostics"
                    | "build_context"
                    | "archive_list"
                    | "media_info"
                    // Read-only context tools. There is deliberately no shell,
                    // write, process, delegation, merge, MCP, or network tool.
                    | "list_sources"
                    | "search_sources"
                    | "read_source"
                    | "read_tool_output"
                    | "recall"
                    | "team_status"
                    | "remote_read"
                    | "remote_list"
                    | "remote_git"
            ),
            Self::Worker | Self::Labour => match profile {
                AgentProfile::Coding => matches!(
                    name,
                    "read_file"
                        | "list_dir"
                        | "grep"
                        | "edit_file"
                        | "write_file"
                        | "shell"
                        | "fetch_url"
                        | "find_files"
                        | "file_info"
                        | "read_files"
                        | "apply_patch"
                        | "file_manage"
                        | "project_profile"
                        | "run_project_task"
                        | "git"
                        | "repo_map"
                        | "find_symbol"
                        | "find_references"
                        | "dependency_graph"
                        | "build_context"
                        | "affected_tests"
                        | "lsp_query"
                        | "read_pdf"
                        | "read_image"
                        | "read_document"
                        | "archive_list"
                        | "media_info"
                        | "archive_extract"
                        | "media_transcode"
                        | "data_query"
                        | "read_tool_output"
                        | "wait_for_gate"
                        | "code_diagnostics"
                        | "process"
                        | "wait_for"
                        | "local_http"
                        | "browser"
                        | "remote_read"
                        | "remote_write"
                        | "remote_list"
                        | "remote_exec"
                        | "remote_git"
                        | "remote_worktree"
                        | "computer"
                ),
                AgentProfile::Research => matches!(
                    name,
                    "read_file"
                        | "list_dir"
                        | "grep"
                        | "write_file"
                        | "fetch_url"
                        | "find_files"
                        | "file_info"
                        | "read_files"
                        | "project_profile"
                        | "git"
                        | "repo_map"
                        | "find_symbol"
                        | "find_references"
                        | "dependency_graph"
                        | "build_context"
                        | "affected_tests"
                        | "lsp_query"
                        | "read_pdf"
                        | "read_image"
                        | "read_document"
                        | "archive_list"
                        | "media_info"
                        | "archive_extract"
                        | "media_transcode"
                        | "data_query"
                        | "read_tool_output"
                        | "wait_for_gate"
                        | "web_search"
                        | "local_http"
                        | "remote_read"
                        | "remote_write"
                        | "remote_list"
                        | "remote_git"
                ),
                AgentProfile::Verification => matches!(
                    name,
                    "read_file"
                        | "list_dir"
                        | "grep"
                        | "shell"
                        | "fetch_url"
                        | "find_files"
                        | "file_info"
                        | "read_files"
                        | "project_profile"
                        | "run_project_task"
                        | "git"
                        | "repo_map"
                        | "find_symbol"
                        | "find_references"
                        | "dependency_graph"
                        | "build_context"
                        | "affected_tests"
                        | "lsp_query"
                        | "read_pdf"
                        | "read_image"
                        | "read_document"
                        | "archive_list"
                        | "media_info"
                        | "data_query"
                        | "read_tool_output"
                        | "wait_for_gate"
                        | "code_diagnostics"
                        | "process"
                        | "wait_for"
                        | "local_http"
                        | "remote_read"
                        | "remote_list"
                        | "remote_git"
                        | "remote_exec"
                ),
                AgentProfile::Generic => matches!(
                    name,
                    "read_file"
                        | "list_dir"
                        | "grep"
                        | "find_files"
                        | "file_info"
                        | "read_files"
                        | "project_profile"
                        | "git"
                        | "repo_map"
                        | "find_symbol"
                        | "find_references"
                        | "dependency_graph"
                        | "build_context"
                        | "affected_tests"
                        | "lsp_query"
                        | "read_pdf"
                        | "read_image"
                        | "read_document"
                        | "archive_list"
                        | "media_info"
                        | "data_query"
                        | "read_tool_output"
                        | "wait_for_gate"
                        | "remote_read"
                        | "remote_list"
                        | "remote_git"
                ),
            },
        }
    }
}

/// The complete role/profile policy surface, not only the advertised bundle.
/// Contract derivation uses this list so a tool that is temporarily omitted
/// from a frozen bundle remains authorized by the role policy and is still
/// recorded in `allowed_tools`.
pub(crate) fn role_tool_surface(role: AgentRole, profile: AgentProfile) -> Vec<String> {
    let mut names = crate::tool_bundle::BUNDLE_TOOL_CATALOG
        .iter()
        .map(|entry| entry.name.to_string())
        .filter(|name| role.allows_tool(profile, name))
        .collect::<Vec<_>>();
    if matches!(
        role,
        AgentRole::Leader | AgentRole::Worker | AgentRole::Labour
    ) && !names.iter().any(|name| name == "mcp")
    {
        names.push("mcp".to_string());
    }
    // Runtime-managed tools that are dispatched outside the registry role
    // filter. They are part of the effective role surface even when
    // `allows_tool` only covers registry tools. Scout is deliberately excluded
    // from every write/delegation/artifact surface.
    if role != AgentRole::Scout {
        for name in [
            "send_message",
            "read_mailbox",
            "publish_artifact",
            "publish_artifact_file",
            "list_artifacts",
            "read_artifact",
            "archive_list",
            "media_info",
            "team_status",
            "use_skill",
            "tool_help",
            "tool_search",
            "task_detail",
            "budget_status",
            "read_tool_output",
            "recall",
            "search_sources",
            "read_source",
            "list_sources",
            // Manager and Verifier use the same MCP bridge with a reduced
            // action set (inspect/read only, no call/cancel).
            "mcp",
        ] {
            names.push(name.to_string());
        }
        if role != AgentRole::Verifier {
            for name in ["ask_user", "coordinate", "remember"] {
                names.push(name.to_string());
            }
        }
    } else {
        for name in [
            "read_tool_output",
            "recall",
            "team_status",
            "search_sources",
            "read_source",
            "list_sources",
        ] {
            names.push(name.to_string());
        }
    }
    // The catalog is filtered by `allows_tool`, and Leader intentionally
    // allows every registry tool. Remove the two role-specific catalog entries
    // that the Leader schema does not advertise: delegation batches belong to
    // Managers, and verdicts belong to Verifiers.
    if role == AgentRole::Leader {
        names.retain(|name| name != "delegate_many" && name != "submit_verdict");
    }
    match role {
        AgentRole::Verifier => names.push("submit_verdict".to_string()),
        AgentRole::Leader => {
            names.push("todo_write".to_string());
            names.push("timer".to_string());
            names.push("report_progress".to_string());
            names.push("submit_team_plan".to_string());
            names.push("plan_fanout".to_string());
            names.push("revise_team_plan".to_string());
            names.push("run_team_plan".to_string());
            names.push("deliberate_team_plan".to_string());
        }
        AgentRole::Manager => {
            // Managers are read-only for workspace tools but may own
            // orchestration: delegate to Workers, delegate ACP work, run the
            // parallel batch, and scout. These are authority operations, not
            // workspace writes.
            for name in [
                "task_control",
                "delegate",
                "delegate_many",
                "delegate_acp",
                "scout",
                "report_progress",
            ] {
                names.push(name.to_string());
            }
        }
        AgentRole::Worker => {
            names.push("delegate".to_string());
        }
        _ => {}
    }
    if matches!(
        role,
        AgentRole::Leader | AgentRole::Manager | AgentRole::Worker
    ) {
        names.push("wait_for_gate".to_string());
    }
    if matches!(
        role,
        AgentRole::Leader | AgentRole::Worker | AgentRole::Labour
    ) {
        names.push("run_script".to_string());
    }
    names.sort();
    names.dedup();
    names
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentProfile {
    Coding,
    Research,
    Verification,
    Generic,
}

impl AgentProfile {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "coding" => Some(Self::Coding),
            "research" => Some(Self::Research),
            "verification" => Some(Self::Verification),
            "generic" => Some(Self::Generic),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Coding => "coding",
            Self::Research => "research",
            Self::Verification => "verification",
            Self::Generic => "generic",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContextStrategy {
    /// Provider summary followed by a rolling trim. Used for the Leader and
    /// Managers, where preserving intent and cross-task context matters.
    Summarize,
    /// Provider-free rolling trim. Used for Workers and Labour, where the
    /// current objective and recent tool results are more valuable than a
    /// verbose summary and the extra model call is avoidable.
    Trim,
}

fn context_strategy(role: AgentRole) -> ContextStrategy {
    match role {
        AgentRole::Leader | AgentRole::Manager => ContextStrategy::Summarize,
        AgentRole::Worker | AgentRole::Labour | AgentRole::Verifier | AgentRole::Scout => {
            ContextStrategy::Trim
        }
    }
}

#[derive(Default)]
struct CitationRegistry {
    by_chunk: HashMap<String, SourceCitation>,
    order: Vec<String>,
}

impl CitationRegistry {
    fn add_hit(&mut self, hit: &SourceSearchHit, origin: &str) -> String {
        if let Some(existing) = self.by_chunk.get(&hit.chunk_id) {
            return existing.key.clone();
        }
        let key = format!("c{}", self.order.len() + 1);
        let citation = SourceCitation {
            key: key.clone(),
            source_id: hit.source_id.clone(),
            source_title: hit.source_title.clone(),
            chunk_id: hit.chunk_id.clone(),
            chunk_no: hit.chunk_no,
            heading: hit.heading.clone(),
            excerpt: truncate_to(&hit.content, 320),
            score: hit.score,
            origin: origin.to_string(),
        };
        self.by_chunk.insert(hit.chunk_id.clone(), citation);
        self.order.push(hit.chunk_id.clone());
        key
    }

    fn list(&self) -> Vec<SourceCitation> {
        self.order
            .iter()
            .filter_map(|chunk_id| self.by_chunk.get(chunk_id).cloned())
            .collect()
    }
}

#[derive(Clone, Debug)]
struct AgentSpec {
    id: String,
    role: AgentRole,
    name: String,
    depth: u8,
    parent_name: Option<String>,
    title: Option<String>,
    task_id: Option<String>,
    department: Option<String>,
    /// Project identity that owns this run. Resolved once by the run loop for
    /// Leader/Manager/Worker; a Labour child inherits the Worker identity that
    /// owns its workspace so S6 attribution lands on the same component cell.
    identity_id: Option<String>,
    /// Generation of the owning identity at run start. Emitted on agent/tool
    /// events so OTel and diagnosis can attribute evidence without a DB read.
    identity_generation: Option<u64>,
    profile: AgentProfile,
    /// Plan task kind that selects the frozen tool bundle for a Worker or
    /// Labour run. `None` means the legacy full bundle for task agents and the
    /// role bundle for Leader/Manager/Verifier/Scout.
    task_kind: Option<String>,
    allow_delegation: bool,
    /// Skip routine tool prompts for an explicitly authorized internal run.
    /// Host-level operations are still denied, and the shell sandbox applies.
    auto_approve: bool,
    worktree: PathBuf,
    branch: String,
    session_worktree: PathBuf,
    session_branch: String,
    write_scope: Vec<String>,
    base_commit: String,
    /// Project workspace id when this Worker run is bound to a durable
    /// component workspace. `None` keeps the legacy task-worktree flow.
    workspace_id: Option<String>,
    /// Session workspace binding id. A Worker run owns the workspace worktree;
    /// a Labour run branches from it and merges back into it.
    session_workspace_id: Option<String>,
    /// Parent Worker session workspace binding id for a Labour child. `None`
    /// means the Labour run shares its parent worktree (legacy behavior).
    parent_workspace_id: Option<String>,
}

#[derive(Clone)]
struct McpToolBinding {
    exposed_name: String,
    server_id: String,
    tool_name: String,
    schema: ToolSchema,
    /// Resolved pin trust at discovery time. Only `Trusted` bindings are
    /// advertised/executable; unverified/drift rows remain visible through
    /// `tool_search` with `callable=false`.
    pin_trust: crate::contract::McpPinTrust,
}

const MAX_DYNAMIC_MCP_TOOLS: usize = 32;

const HARD_WORKER_CAP: usize = 10;

/// Concurrent read-only Scouts allowed per session run. Scout runs are cheap
/// but not free: the cap keeps a team from fanning out unbounded provider calls
/// while the session token budget and global Worker capacity still apply.
const SCOUT_CAP: usize = 3;

/// Hard bound on the final Scout brief returned to the parent. The full
/// transcript stays in the event stream; the parent receives this slice.
const SCOUT_SUMMARY_MAX_CHARS: usize = vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS;

include!("agent/budget.rs");

pub(crate) fn normalize_scope(scope: &str) -> String {
    scope
        .trim()
        .trim_start_matches("./")
        .trim_end_matches("/**")
        .trim_end_matches('/')
        .to_string()
}

pub(crate) fn path_in_scope(path: &str, scopes: &[String]) -> bool {
    if scopes.is_empty() {
        return true;
    }
    scopes.iter().any(|scope| {
        let scope = normalize_scope(scope);
        scope == "*" || scope == "**" || path == scope || path.starts_with(&format!("{scope}/"))
    })
}

pub(crate) fn scopes_overlap(left: &[String], right: &[String]) -> bool {
    if left.is_empty() || right.is_empty() {
        return true;
    }
    let is_unrestricted = |scope: &str| matches!(normalize_scope(scope).as_str(), "*" | "**");
    if left.iter().any(|scope| is_unrestricted(scope))
        || right.iter().any(|scope| is_unrestricted(scope))
    {
        return true;
    }
    left.iter().any(|a| {
        let a = normalize_scope(a);
        right.iter().any(|b| {
            let b = normalize_scope(b);
            a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
        })
    })
}

pub(crate) fn shell_secret_roots(data_dir: &std::path::Path) -> Vec<PathBuf> {
    let mut roots = vec![
        data_dir.join("verlinpark.db"),
        data_dir.join("verlinpark.db-wal"),
        data_dir.join("verlinpark.db-shm"),
        data_dir.join("verlinpark.db-journal"),
        data_dir.join("run"),
        data_dir.join("sessions"),
        data_dir.join("logs"),
        data_dir.join("artifacts"),
        // Daemon-owned runtime state that backs session-scoped APIs. Shell
        // must not read another session's spilled tool outputs, process logs,
        // verification clones, scratch, or derived archive/media scratch.
        data_dir.join("tool-outputs"),
        data_dir.join("processes"),
        data_dir.join("verify"),
        data_dir.join("sandbox"),
        data_dir.join("archive-extracts"),
        data_dir.join("media-transcode"),
        // Sibling session/task worktrees and daemon temp/import scratch. The
        // current agent's own worktree, scratch, and Git metadata are
        // re-allowed after the denies in `tools::sandboxed_command`.
        data_dir.join("worktrees"),
        data_dir.join("tmp"),
        // CUSTOS state, audit, notices, vault, ring heartbeats, and discovery.
        // Observer/Advanced must not be readable or signal-addressable by an
        // agent shell; root-owned Advanced state will use a separate root path
        // outside this data directory.
        data_dir.join("custos"),
        // Backup signing keyring; it is 0600 for the daemon, not for a shell.
        data_dir.join("backup-keys"),
        data_dir.join("projects.jsonl"),
        data_dir.join("projects.jsonl.tmp"),
    ];
    // Rebuild backups use a timestamped suffix; deny every sidecar/backup
    // rather than only the live database file.
    if let Ok(entries) = std::fs::read_dir(data_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("verlinpark.db.pre-rebuild-") {
                roots.push(entry.path());
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        for relative in [
            ".ssh",
            ".gnupg",
            ".aws",
            ".azure",
            ".config/gh",
            ".config/gcloud",
            ".config/op",
            ".config/1Password",
            ".kube",
            ".docker",
            ".password-store",
            "Library/Keychains",
            ".local/share/keyrings",
            ".netrc",
            ".git-credentials",
            ".npmrc",
            ".pypirc",
            ".cargo/credentials",
            ".cargo/credentials.toml",
        ] {
            roots.push(home.join(relative));
        }
    }
    roots
}

#[derive(Debug, Default, Clone)]
struct PlanBudgetScope {
    task_id: Option<String>,
    department: Option<String>,
    project_id: Option<String>,
    task_tokens: Option<u64>,
    task_cost: Option<f64>,
    department_tokens: Option<u64>,
    department_cost: Option<f64>,
    project_tokens: Option<u64>,
    project_cost: Option<f64>,
}

impl PlanBudgetScope {
    fn from_plan(
        plan: Option<&TeamPlan>,
        spec: &AgentSpec,
        project_budget: Option<&vp_protocol::types::ProjectBudget>,
        project_id: &str,
    ) -> Self {
        // Verification and Scout runs are necessary evidence work, not new
        // implementation. They keep department/session/project caps but do not
        // consume the implementation task's envelope, so a Worker that spent
        // its cap cannot make the task impossible to verify.
        let task = if matches!(spec.role, AgentRole::Verifier | AgentRole::Scout) {
            None
        } else {
            spec.task_id.as_deref().and_then(|task_id| {
                plan.and_then(|plan| plan.tasks.iter().find(|task| task.id == task_id))
            })
        };
        let department = spec.department.as_deref().and_then(|name| {
            plan.and_then(|plan| {
                plan.departments
                    .iter()
                    .find(|department| department.name == name)
            })
        });
        let project_tokens = project_budget.and_then(|budget| budget.token_budget);
        let project_cost = project_budget.and_then(|budget| budget.cost_budget_usd);
        Self {
            task_id: spec.task_id.clone(),
            department: spec.department.clone(),
            project_id: (project_tokens.is_some() || project_cost.is_some())
                .then(|| project_id.to_string()),
            task_tokens: task.and_then(|task| task.token_budget),
            task_cost: task.and_then(|task| task.cost_budget_usd),
            department_tokens: department.and_then(|department| department.token_budget),
            department_cost: department.and_then(|department| department.cost_budget_usd),
            project_tokens,
            project_cost,
        }
    }

    fn active(&self) -> bool {
        self.task_tokens.is_some()
            || self.task_cost.is_some()
            || self.department_tokens.is_some()
            || self.department_cost.is_some()
            || self.project_tokens.is_some()
            || self.project_cost.is_some()
    }

    fn project_active(&self) -> bool {
        self.project_tokens.is_some() || self.project_cost.is_some()
    }

    fn stop(
        &self,
        scope: &str,
        id: &str,
        reason: &str,
        limit_tokens: Option<u64>,
        spent: (u64, f64),
        limit_cost: Option<f64>,
    ) -> BudgetStop {
        BudgetStop {
            scope: scope.to_string(),
            reason: reason.to_string(),
            code: "BUDGET_EXHAUSTED".to_string(),
            id: Some(id.to_string()),
            limit_tokens,
            spent_tokens: spent.0,
            limit_cost,
            spent_cost: spent.1,
            reserved_tokens: 0,
            reserved_cost: 0.0,
            protected_tokens: 0,
            elapsed_secs: None,
        }
    }

    #[allow(dead_code)]
    fn requests(
        &self,
        session_id: &str,
        task: (u64, f64),
        department: (u64, f64),
        project: (u64, f64),
        input_price: f64,
        output_price: f64,
    ) -> Vec<ScopeRequest> {
        self.requests_with_prices(
            session_id,
            task,
            department,
            project,
            input_price,
            output_price,
            input_price,
            input_price,
        )
    }

    /// Scope reservations with the full input-side price set. Cache-read and
    /// cache-write tokens are billed separately by `usage_cost`; reservations
    /// conservatively price all input at the highest configured input-side
    /// price so a cache-writing call cannot overshoot a scope cost cap.
    #[allow(clippy::too_many_arguments)]
    fn requests_with_prices(
        &self,
        session_id: &str,
        task: (u64, f64),
        department: (u64, f64),
        project: (u64, f64),
        input_price: f64,
        output_price: f64,
        cache_read_price: f64,
        cache_write_price: f64,
    ) -> Vec<ScopeRequest> {
        let mut requests = Vec::new();
        if (self.task_tokens.is_some() || self.task_cost.is_some())
            && let Some(id) = &self.task_id
        {
            requests.push(ScopeRequest {
                pool_key: format!("session:{session_id}:task:{id}"),
                scope: "task",
                id: id.clone(),
                limit_tokens: self.task_tokens,
                limit_cost: self.task_cost,
                observed: Spend {
                    tokens: task.0,
                    cost_usd: task.1,
                },
                input_price_per_m: input_price,
                output_price_per_m: output_price,
                cache_read_price_per_m: cache_read_price,
                cache_write_price_per_m: cache_write_price,
                cache_read_tokens: None,
                cache_write_tokens: None,
            });
        }
        if (self.department_tokens.is_some() || self.department_cost.is_some())
            && let Some(id) = &self.department
        {
            requests.push(ScopeRequest {
                pool_key: format!("session:{session_id}:department:{id}"),
                scope: "department",
                id: id.clone(),
                limit_tokens: self.department_tokens,
                limit_cost: self.department_cost,
                observed: Spend {
                    tokens: department.0,
                    cost_usd: department.1,
                },
                input_price_per_m: input_price,
                output_price_per_m: output_price,
                cache_read_price_per_m: cache_read_price,
                cache_write_price_per_m: cache_write_price,
                cache_read_tokens: None,
                cache_write_tokens: None,
            });
        }
        if (self.project_tokens.is_some() || self.project_cost.is_some())
            && let Some(id) = &self.project_id
        {
            requests.push(ScopeRequest {
                pool_key: format!("project:{id}"),
                scope: "project",
                id: id.clone(),
                limit_tokens: self.project_tokens,
                limit_cost: self.project_cost,
                observed: Spend {
                    tokens: project.0,
                    cost_usd: project.1,
                },
                input_price_per_m: input_price,
                output_price_per_m: output_price,
                cache_read_price_per_m: cache_read_price,
                cache_write_price_per_m: cache_write_price,
                cache_read_tokens: None,
                cache_write_tokens: None,
            });
        }
        requests
    }

    fn project_warning(&self, project: (u64, f64)) -> Option<BudgetStop> {
        if let Some(limit) = self.project_tokens
            && project.0 >= limit.saturating_mul(8) / 10
        {
            return Some(self.stop(
                "project",
                self.project_id.as_deref().unwrap_or("?"),
                "tokens",
                Some(limit),
                project,
                self.project_cost,
            ));
        }
        if let Some(limit) = self.project_cost
            && project.1 >= limit * 0.8
        {
            return Some(self.stop(
                "project",
                self.project_id.as_deref().unwrap_or("?"),
                "cost",
                self.project_tokens,
                project,
                Some(limit),
            ));
        }
        None
    }

    fn after(
        &self,
        task: (u64, f64),
        department: (u64, f64),
        project: (u64, f64),
    ) -> Option<BudgetStop> {
        if let Some(limit) = self.project_tokens
            && project.0 >= limit
        {
            return Some(self.stop(
                "project",
                self.project_id.as_deref().unwrap_or("?"),
                "tokens",
                Some(limit),
                project,
                self.project_cost,
            ));
        }
        if let Some(limit) = self.project_cost
            && project.1 >= limit
        {
            return Some(self.stop(
                "project",
                self.project_id.as_deref().unwrap_or("?"),
                "cost",
                self.project_tokens,
                project,
                Some(limit),
            ));
        }
        if let Some(limit) = self.task_tokens
            && task.0 >= limit
        {
            return Some(self.stop(
                "task",
                self.task_id.as_deref().unwrap_or("?"),
                "tokens",
                Some(limit),
                task,
                self.task_cost,
            ));
        }
        if let Some(limit) = self.task_cost
            && task.1 >= limit
        {
            return Some(self.stop(
                "task",
                self.task_id.as_deref().unwrap_or("?"),
                "cost",
                self.task_tokens,
                task,
                Some(limit),
            ));
        }
        if let Some(limit) = self.department_tokens
            && department.0 >= limit
        {
            return Some(self.stop(
                "department",
                self.department.as_deref().unwrap_or("?"),
                "tokens",
                Some(limit),
                department,
                self.department_cost,
            ));
        }
        if let Some(limit) = self.department_cost
            && department.1 >= limit
        {
            return Some(self.stop(
                "department",
                self.department.as_deref().unwrap_or("?"),
                "cost",
                self.department_tokens,
                department,
                Some(limit),
            ));
        }
        None
    }
}

fn model_for(config: &AgentConfig, role: AgentRole) -> String {
    config
        .role_models
        .for_role(role.as_str())
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .unwrap_or(&config.model)
        .to_string()
}

fn context_window_for(config: &AgentConfig, role: AgentRole) -> u64 {
    config
        .role_models
        .for_role(role.as_str())
        .context_window
        .filter(|value| *value > 0)
        .unwrap_or(config.context_window)
        .min(10_000_000)
}

/// Derive the summarization threshold and the hard total-request limit from
/// the model window and output reserve. The caller's estimate includes the
/// system prompt and tool schemas, so they are not deducted a second time.
///
/// L4 replaces the old 75%-of-hard-limit default with the cache-lossless
/// window policy: 90% of the configured model window, bounded by the hard
/// limit. A 1M-token DeepSeek window therefore compacts around 943k tokens,
/// not around 786k, and not at a fixed 24k. `VERLINPARK_COMPACT_AFTER_TOKENS`
/// remains an explicit override and is only clamped to the hard limit.
fn context_limits(config: &AgentConfig, role: AgentRole) -> (u64, u64) {
    let policy = context_compaction_policy(config, role);
    (policy.threshold, policy.hard_limit)
}

fn context_compaction_policy(
    config: &AgentConfig,
    role: AgentRole,
) -> crate::context::CompactionPolicy {
    let window = context_window_for(config, role);
    let output = u64::from(config.max_tokens.unwrap_or(4096));
    let context_budget = config
        .role_models
        .for_role(role.as_str())
        .context_budget
        .filter(|budget| *budget > 0);
    crate::context::CompactionPolicy::derive_with_budget(
        window,
        output,
        config.compact_after_tokens,
        context_budget,
    )
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct RolePrices {
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
}

fn role_prices(config: &AgentConfig, role: AgentRole) -> RolePrices {
    let price = config.role_models.for_role(role.as_str());
    let input = price.input_usd_per_million.unwrap_or(0.0);
    RolePrices {
        input,
        output: price.output_usd_per_million.unwrap_or(0.0),
        // Unset cache prices fall back to the full input price. This keeps
        // existing configs conservative and preserves their previous cost.
        cache_read: price.cache_read_usd_per_million.unwrap_or(input),
        cache_write: price.cache_write_usd_per_million.unwrap_or(input),
    }
}

/// Price one provider call. `input` is the total input and `cache_read` /
/// `cache_write` are subsets of it. The cached and uncached portions are
/// disjoint, so no token is billed twice.
fn usage_cost(
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    prices: RolePrices,
) -> f64 {
    let cache_read = cache_read.min(input);
    let cache_write = cache_write.min(input.saturating_sub(cache_read));
    let uncached = input.saturating_sub(cache_read).saturating_sub(cache_write);
    let per_million = |tokens: u64, price: f64| (tokens as f64 / 1_000_000.0) * price;
    per_million(uncached, prices.input)
        + per_million(cache_read, prices.cache_read)
        + per_million(cache_write, prices.cache_write)
        + per_million(output, prices.output)
}

fn truncate(content: &str) -> String {
    const MAX: usize = 8_000;
    if content.len() > MAX {
        // Byte slicing at a fixed offset can split a UTF-8 character and
        // panic. Walk back to the nearest character boundary instead.
        let mut end = MAX;
        while end > 0 && !content.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}… (truncated)", &content[..end])
    } else {
        content.to_string()
    }
}

use context::*;
use delegation::*;
use dispatch::*;
use merge::*;
use plan::*;
use provider::*;
use run_loop::*;
use schemas::*;
use scout::*;
use script::*;
use support::*;
use tools::*;

#[cfg(test)]
#[path = "agent/auto_budget_runtime_tests.rs"]
mod auto_budget_runtime_tests;

#[cfg(test)]
#[path = "agent/tests.rs"]
mod tests;

#[cfg(test)]
mod budget_accounting_hardening {
    use super::*;

    fn caps() -> AgentCaps {
        AgentCaps {
            managers: 1,
            workers: 1,
            labour: 1,
        }
    }

    fn status(
        mode: vp_protocol::types::BudgetMode,
        effective_token: Option<u64>,
        hard_token: Option<u64>,
        spent_tokens: u64,
        unlimited: bool,
    ) -> SessionBudgetStatus {
        SessionBudgetStatus {
            session_id: "ses-budget".into(),
            mode,
            unlimited,
            effective_token_budget: effective_token,
            effective_cost_budget_usd: None,
            effective_time_budget_secs: None,
            hard_token_cap: hard_token,
            hard_cost_cap_usd: None,
            hard_wall_clock_secs: None,
            spent_tokens,
            spent_cost_usd: 0.0,
            elapsed_secs: 0,
            remaining_tokens: effective_token.map(|budget| budget.saturating_sub(spent_tokens)),
            remaining_cost_usd: None,
            remaining_secs: None,
            policy: None,
            state: None,
            forecast: Default::default(),
            updated_at: None,
        }
    }

    #[test]
    fn unlimited_spend_reconciles_when_switching_to_a_fixed_limit() {
        let budget = SessionBudget::new(None, 0, caps());
        budget.apply_status(&status(BudgetMode::Unlimited, None, None, 0, true));
        // Calls made while unlimited are persisted by the usage ledger but
        // never take a local reservation. The next status refresh reconciles
        // that persisted spend before a fixed limit is enforced.
        budget.apply_status(&status(BudgetMode::Unlimited, None, None, 500, true));
        assert_eq!(budget.spent(), 500);
        assert!(budget.available_tokens().is_none());

        budget.apply_status(&status(BudgetMode::Fixed, Some(600), None, 500, false));
        assert_eq!(budget.token_limit(), Some(600));
        assert_eq!(budget.available_tokens(), Some(100));
        assert!(budget.reserve_tokens(101).is_none());
        assert!(budget.reserve_tokens(100).is_some());
    }

    #[test]
    fn token_unbounded_fixed_spend_reconciles_when_a_limit_is_added() {
        let budget = SessionBudget::new(None, 0, caps());
        budget.apply_status(&status(BudgetMode::Fixed, None, None, 0, false));
        budget.apply_status(&status(BudgetMode::Fixed, None, None, 700, false));
        assert_eq!(budget.spent(), 700);
        budget.apply_status(&status(BudgetMode::Fixed, Some(1_000), None, 700, false));
        assert_eq!(budget.available_tokens(), Some(300));
        assert!(budget.reserve_tokens(301).is_none());
        assert!(budget.reserve_tokens(300).is_some());
    }

    #[test]
    fn hard_cap_is_an_independent_ceiling_for_fixed_and_hard_only_rows() {
        let budget = SessionBudget::new(None, 0, caps());
        budget.apply_status(&status(
            BudgetMode::Fixed,
            Some(100_000),
            Some(1_000),
            0,
            false,
        ));
        assert_eq!(budget.token_limit(), Some(1_000));
        budget.apply_status(&status(BudgetMode::Fixed, None, Some(800), 0, false));
        assert_eq!(budget.token_limit(), Some(800));
    }

    #[test]
    fn exact_fit_usage_is_not_treated_as_exceeded() {
        let budget = SessionBudget::new(None, 0, caps());
        budget.apply_status(&status(BudgetMode::Fixed, Some(100), None, 0, false));
        let reservation = budget.reserve_tokens(100).expect("exact fit admitted");
        assert!(
            !reservation.settle(100),
            "an exact-fit response is preserved; only the next call is blocked"
        );
        assert!(budget.exhausted(), "the next call boundary stops");
        assert!(budget.reserve_tokens(1).is_none());

        let cost_budget = SessionBudget::new(None, 0, caps()).with_cost(Some(10.0), 0.0);
        assert!(!cost_budget.add_cost(10.0));
        assert_eq!(cost_budget.exceeded_reason(), Some("cost"));
        assert!(cost_budget.add_cost(0.01));
    }
}

#[cfg(test)]
mod runtime_context_loop_tests {
    use super::*;

    #[tokio::test]
    async fn wait_for_cancel_never_loses_an_already_observed_cancellation() {
        let control = RunControl::new();
        control.cancel();
        tokio::time::timeout(Duration::from_millis(200), wait_for_cancel(&control))
            .await
            .expect("already-cancelled control must return immediately");

        // Repeatedly race a cancellation against a fresh waiter. The waiter
        // subscribes before checking the borrowed value, so every iteration
        // must complete promptly regardless of interleaving.
        for _ in 0..200 {
            let control = Arc::new(RunControl::new());
            let waiter_control = control.clone();
            let waiter = tokio::spawn(async move { wait_for_cancel(&waiter_control).await });
            tokio::task::yield_now().await;
            control.cancel();
            tokio::time::timeout(Duration::from_millis(500), waiter)
                .await
                .expect("wait_for_cancel lost a wakeup")
                .expect("waiter task panicked");
        }
    }
}
