//! Read-only Run Contract, resource, and readiness views.
//!
//! R1 is deliberately observe-only: it derives bounded snapshots from the
//! existing budget, usage, approval, task, merge, effect, and worktree state.
//! It does not pause, spend, approve, merge, or route anything.

use super::*;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use vp_protocol::types::{
    AutoBudgetCaps, AutoBudgetExtension, BudgetMode, MergeQueueEntry, ProjectRunPolicy,
    ReadinessSnapshot, ResourceAttention, ResourceCount, ResourceDimension, ResourceSnapshot,
    ResourceSoftTargets, RunContractOverride, RunContractView, SESSION_RESOURCE_DECISION_EVENT,
    SESSION_RUN_CONTRACT_UPDATED_EVENT, SessionAllocationParams, SessionBudgetStatus,
    SetRunContractParams, SetSessionBudgetParams, TopUpSessionResourcesParams,
};

const READINESS_CACHE_TTL: Duration = Duration::from_secs(2);
const READINESS_CACHE_MAX_ENTRIES: usize = 64;

/// Completion reserve is a protection for the final verification/commit/merge
/// turn, not a fraction of a very large session that must be parked indefinitely.
/// The proportional reserve is capped so a 4M-token session does not hold back
/// 800k tokens for a small static artifact. The cap is intentionally generous
/// for the final provider calls and the deterministic Integrator is exempt.
pub(crate) const COMPLETION_RESERVE_TOKEN_CAP: f64 = 200_000.0;
pub(crate) const COMPLETION_RESERVE_TIME_CAP_SECS: f64 = 300.0;
pub(crate) const COMPLETION_RESERVE_COST_CAP_USD: f64 = 0.75;

pub(crate) fn completion_reserve(hard: f64, ratio: f64, cap: f64) -> f64 {
    if !hard.is_finite() || !ratio.is_finite() || hard <= 0.0 || ratio <= 0.0 {
        return 0.0;
    }
    (hard * ratio).min(cap).max(0.0)
}

/// Fixed sessions are enforced against their effective allowance. A hard cap
/// is only an independent ceiling for that allowance (and the absolute ceiling
/// for Auto sessions). Keeping the cap choice in one helper ensures the
/// governor dimensions, contract view, allocation preview, trade-off preview,
/// and runtime SessionBudget agree on the enforced basis.
pub(crate) fn enforced_token_cap(budget: &SessionBudgetStatus) -> Option<u64> {
    let effective = budget.effective_token_budget;
    let hard = budget.hard_token_cap;
    if budget.mode == BudgetMode::Fixed {
        match (effective, hard) {
            (Some(effective), Some(hard)) => Some(effective.min(hard)),
            (Some(effective), None) => Some(effective),
            (None, Some(hard)) => Some(hard),
            (None, None) => None,
        }
    } else {
        hard.or(effective)
    }
}

pub(crate) fn enforced_cost_cap(budget: &SessionBudgetStatus) -> Option<f64> {
    let effective = budget.effective_cost_budget_usd;
    let hard = budget.hard_cost_cap_usd;
    if budget.mode == BudgetMode::Fixed {
        match (effective, hard) {
            (Some(effective), Some(hard)) => Some(effective.min(hard)),
            (Some(effective), None) => Some(effective),
            (None, Some(hard)) => Some(hard),
            (None, None) => None,
        }
    } else {
        hard.or(effective)
    }
}

pub(crate) fn enforced_time_cap(budget: &SessionBudgetStatus) -> Option<u64> {
    let effective = budget.effective_time_budget_secs;
    let hard = budget.hard_wall_clock_secs;
    if budget.mode == BudgetMode::Fixed {
        match (effective, hard) {
            (Some(effective), Some(hard)) => Some(effective.min(hard)),
            (Some(effective), None) => Some(effective),
            (None, Some(hard)) => Some(hard),
            (None, None) => None,
        }
    } else {
        hard.or(effective)
    }
}

/// Optional critical-path-aware replacement for the proportional completion
/// reserve. It is computed only when the proportional rule would already pause.
#[derive(Debug, Clone, Copy, Default)]
struct CompletionReserveOverride {
    tokens: Option<f64>,
    cost_usd: Option<f64>,
    /// `proportional`, `critical_path_p90`, or `critical_path_unavailable`.
    source: &'static str,
    p90_tokens: Option<u64>,
    p90_cost_usd: Option<f64>,
}

fn pick_completion_reserve(proportional: f64, p90: Option<f64>) -> f64 {
    p90.filter(|value| value.is_finite() && *value >= 0.0)
        .unwrap_or(proportional)
}

fn completion_reserve_under_pressure(
    hard_caps: &AutoBudgetCaps,
    dimensions: &[ResourceDimension],
    ratio: f64,
) -> bool {
    if ratio <= 0.0 {
        return false;
    }
    for (key, hard, cap) in [
        (
            "tokens",
            hard_caps.token.map(|value| value as f64),
            COMPLETION_RESERVE_TOKEN_CAP,
        ),
        (
            "time",
            hard_caps.wall_clock_secs.map(|value| value as f64),
            COMPLETION_RESERVE_TIME_CAP_SECS,
        ),
        ("money", hard_caps.cost_usd, COMPLETION_RESERVE_COST_CAP_USD),
    ] {
        let Some(hard) = hard else { continue };
        let Some(remaining) =
            resource_dimension(dimensions, key).and_then(|dimension| dimension.remaining)
        else {
            continue;
        };
        if remaining < completion_reserve(hard, ratio, cap) {
            return true;
        }
    }
    false
}

fn readiness_cache_hit(cached: &CachedReadiness, seq: u64, now: Instant) -> bool {
    cached.seq == seq && now.saturating_duration_since(cached.cached_at) <= READINESS_CACHE_TTL
}

/// Keep only the latest merge-queue attempt for each task. A failed first
/// attempt followed by a successful retry must not keep readiness or program
/// evidence blocked forever. Untasked rows are unique and retained.
pub(crate) fn latest_merge_entries(queue: &[MergeQueueEntry]) -> Vec<&MergeQueueEntry> {
    let mut latest = HashMap::<String, &MergeQueueEntry>::new();
    for entry in queue {
        let key = entry
            .task_id
            .clone()
            .unwrap_or_else(|| format!("entry:{}", entry.id));
        let replace = latest.get(&key).is_none_or(|current| {
            (entry.attempt, &entry.created_at) >= (current.attempt, &current.created_at)
        });
        if replace {
            latest.insert(key, entry);
        }
    }
    latest.into_values().collect()
}

impl Engine {
    async fn resource_session(&self, session_id: &str) -> Result<Session> {
        let store = self.store.clone();
        let id = session_id.to_string();
        tokio::task::spawn_blocking(move || store.get_session(&id))
            .await??
            .ok_or_else(|| anyhow::anyhow!("session not found: {session_id}"))
    }

    async fn latest_session_seq(&self, session_id: &str) -> Result<u64> {
        let store = self.store.clone();
        let id = session_id.to_string();
        tokio::task::spawn_blocking(move || store.latest_session_seq(&id)).await?
    }

    /// Budget status with the active fixed-run clock applied. Auto sessions
    /// already persist cumulative elapsed time in their state; fixed sessions
    /// use a per-run window whose latest elapsed value lives on the durable run
    /// checkpoint (`RunBudgetSnapshot.elapsed_secs`) and excludes operator
    /// pause intervals because it comes from the run-local clock.
    pub(crate) async fn session_budget_with_run_clock(
        &self,
        session_id: &str,
    ) -> Result<SessionBudgetStatus> {
        let mut status = self.session_budget(session_id).await?;
        if status.mode == BudgetMode::Fixed
            && !status.unlimited
            && let Some(elapsed) = self.fixed_session_run_elapsed_secs(session_id).await?
        {
            crate::auto_budget::apply_reported_elapsed(&mut status, elapsed);
        }
        Ok(status)
    }

    async fn fixed_session_run_elapsed_secs(&self, session_id: &str) -> Result<Option<u64>> {
        let store = self.store.clone();
        let id = session_id.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<u64>> {
            let runs = store.list_session_runs(&id, 100)?;
            let Some(run) = runs
                .iter()
                .find(|run| run.top_level && run.status == "running")
                .or_else(|| runs.iter().find(|run| run.status == "running"))
            else {
                return Ok(None);
            };
            let checkpoints = store.list_run_checkpoints(&run.run_id)?;
            let elapsed = checkpoints
                .last()
                .map(|checkpoint| checkpoint.budget.elapsed_secs)
                .unwrap_or(run.budget.elapsed_secs);
            Ok(Some(elapsed))
        })
        .await?
    }

    fn cache_readiness(&self, session_id: &str, seq: u64, snapshot: &ReadinessSnapshot) {
        let Ok(mut cache) = self.readiness_cache.lock() else {
            return;
        };
        let now = Instant::now();
        cache.retain(|_, cached| {
            now.saturating_duration_since(cached.cached_at) <= READINESS_CACHE_TTL
        });
        if cache.len() >= READINESS_CACHE_MAX_ENTRIES
            && !cache.contains_key(session_id)
            && let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, cached)| cached.cached_at)
                .map(|(key, _)| key.clone())
        {
            cache.remove(&oldest);
        }
        cache.insert(
            session_id.to_string(),
            CachedReadiness {
                seq,
                cached_at: now,
                snapshot: snapshot.clone(),
            },
        );
    }

    async fn project_run_policy_record(
        &self,
        project_id: &str,
    ) -> Result<(ProjectRunPolicy, Option<String>)> {
        let store = self.store.clone();
        let project_id = project_id.to_string();
        tokio::task::spawn_blocking(move || store.get_project_run_policy_record(&project_id))
            .await?
    }

    /// Bounded, newest-first readiness projection. It is intentionally
    /// conservative: `verified`/`merged` come from the merge queue and effect
    /// receipts, not from an agent's prose claim.
    /// Fresh readiness. Explicit reads and state-changing operations use this
    /// path; a direct worktree edit is reflected immediately.
    pub async fn session_readiness(&self, session_id: &str) -> Result<ReadinessSnapshot> {
        self.compute_session_readiness(session_id).await
    }

    /// Short-lived readiness cache for the read-only resource card. It is keyed
    /// by the newest event sequence and a 2-second TTL, so any appended event
    /// invalidates it. An explicit external worktree edit can lag by the TTL;
    /// callers that need exact freshness use `session_readiness`.
    pub(crate) async fn session_readiness_cached(
        &self,
        session_id: &str,
    ) -> Result<ReadinessSnapshot> {
        let seq = self.latest_session_seq(session_id).await?;
        if let Ok(cache) = self.readiness_cache.lock()
            && let Some(cached) = cache.get(session_id).cloned()
            && readiness_cache_hit(&cached, seq, Instant::now())
        {
            return Ok(cached.snapshot);
        }
        let snapshot = self.compute_session_readiness(session_id).await?;
        self.cache_readiness(session_id, seq, &snapshot);
        Ok(snapshot)
    }

    async fn compute_session_readiness(&self, session_id: &str) -> Result<ReadinessSnapshot> {
        let session = self.resource_session(session_id).await?;
        let effects = self.session_effects(session_id, None, false, 200).await?;
        let queue = self.list_merge_queue(session_id).await?;
        let active_queue = latest_merge_entries(&queue);
        let tasks = self
            .task_queue(None, Some(session_id.to_string()))
            .await?
            .tasks;
        let approvals = self.list_approvals(Some(session_id.to_string())).await?;
        // Test evidence is supplementary: a test-cache read failure must not
        // fail readiness. Only `kind=test` counts; lint/check entries are not
        // tests. Expired cache rows still prove that the run happened.
        let latest_test_result = {
            let store = self.store.clone();
            let project_id = session.project_id.clone();
            let session_id = session_id.to_string();
            let now = vp_protocol::now_rfc3339();
            tokio::task::spawn_blocking(move || {
                store.list_test_results(
                    &project_id,
                    Some(&session_id),
                    Some("test"),
                    None,
                    true,
                    1,
                    &now,
                )
            })
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|rows| rows.into_iter().next())
        };
        let (latest_test, latest_test_passed) = match latest_test_result {
            Some(entry) => {
                let passed = entry.status == "passed";
                let label = format!("{} {} · {}", entry.kind, entry.status, entry.created_at);
                (Some(label.chars().take(200).collect()), Some(passed))
            }
            None => (None, None),
        };

        let base_commit = session.base_commit.clone().unwrap_or_default();
        let (head, status) = match session.worktree.as_deref() {
            Some(path) if !path.trim().is_empty() => {
                let path = PathBuf::from(path);
                let task = tokio::task::spawn_blocking(move || {
                    let head = crate::worktree::head_commit(&path).ok();
                    let status = crate::worktree::status_porcelain_all(&path).unwrap_or_default();
                    (head, status)
                });
                task.await.unwrap_or((None, String::new()))
            }
            _ => (None, String::new()),
        };
        let dirty = !status.trim().is_empty();
        let changed_paths = status
            .lines()
            .filter_map(|line| {
                let mut parts = line.split_whitespace();
                let _code = parts.next()?;
                let path = parts.collect::<Vec<_>>().join(" ");
                (!path.is_empty()).then_some(path)
            })
            .take(50)
            .collect::<Vec<_>>();

        let remaining_work = tasks
            .iter()
            .filter(|task| !matches!(task.status.as_str(), "completed" | "skipped"))
            .map(|task| format!("{}: {}", task.task_id, task.status))
            .take(100)
            .collect::<Vec<_>>();

        let mut blockers = Vec::new();
        if let Some(reason) = effects.block_reason.clone() {
            blockers.push(reason);
        }
        for entry in &active_queue {
            if matches!(entry.status.as_str(), "conflict" | "failed" | "interrupted") {
                blockers.push(format!(
                    "merge queue {} {}: {}",
                    entry.task_id.as_deref().unwrap_or("untasked"),
                    entry.status,
                    entry.detail.as_deref().unwrap_or("no detail")
                ));
            }
        }
        let pending_approvals = approvals.iter().filter(|a| a.status == "pending").count();
        if pending_approvals > 0 {
            blockers.push(format!(
                "{pending_approvals} pending approval(s) require operator attention"
            ));
        }
        blockers.truncate(20);

        let any_merged = active_queue.iter().any(|entry| entry.status == "merged");
        let any_verified = active_queue
            .iter()
            .any(|entry| matches!(entry.status.as_str(), "queued" | "merging" | "merged"));
        let level = if effects.blocked
            || active_queue
                .iter()
                .any(|entry| matches!(entry.status.as_str(), "conflict" | "failed" | "interrupted"))
        {
            "blocked"
        } else if any_merged && remaining_work.is_empty() {
            "merged"
        } else if any_merged {
            "partial"
        } else if any_verified {
            "verified"
        } else if dirty {
            "dirty"
        } else if head.as_deref().is_some_and(|head| head != base_commit) {
            "committed"
        } else {
            "none"
        };
        let latest_commit = active_queue
            .iter()
            .filter(|entry| entry.status == "merged")
            .max_by_key(|entry| entry.created_at.as_str())
            .map(|entry| entry.commit.clone())
            .or(head);
        let verifier = active_queue
            .iter()
            .filter(|entry| matches!(entry.status.as_str(), "queued" | "merging" | "merged"))
            .max_by_key(|entry| entry.created_at.as_str())
            .map(|entry| {
                if entry.status == "merged" {
                    "approved · merged".to_string()
                } else {
                    "approved · queue entry".to_string()
                }
            });
        let merge = active_queue
            .iter()
            .max_by_key(|entry| entry.created_at.as_str())
            .map(|entry| entry.status.clone());
        let partial_delivery = self.latest_partial_delivery(session_id).await?;

        let snapshot = ReadinessSnapshot {
            session_id: session_id.to_string(),
            level: level.to_string(),
            shippable: matches!(level, "verified" | "merged") && blockers.is_empty(),
            mergeable: matches!(level, "verified" | "merged") && blockers.is_empty(),
            latest_commit,
            latest_test,
            latest_test_passed,
            verifier,
            merge,
            changed_paths,
            remaining_work,
            blockers,
            partial_delivery,
            generated_at: now_rfc3339(),
        };
        Ok(snapshot)
    }

    /// Bounded multi-resource snapshot. All values are derived; a missing
    /// price or test signal is reported as unavailable, never fabricated.
    pub async fn session_resources(&self, session_id: &str) -> Result<ResourceSnapshot> {
        let session = self.resource_session(session_id).await?;
        let readiness = self.session_readiness_cached(session_id).await?;
        let (project_run_policy, _) = self.project_run_policy_record(&session.project_id).await?;
        let contract_override = self.run_contract_override(session_id).await?;
        let profile = contract_override
            .as_ref()
            .map(|value| value.profile)
            .unwrap_or(project_run_policy.default_profile);
        let attention_cap = contract_override
            .as_ref()
            .and_then(|value| value.attention_cap)
            .unwrap_or(project_run_policy.attention_cap);
        let budget = self.session_budget_with_run_clock(session_id).await?;
        let usage = self.usage_totals(session_id).await?;
        let context = self.session_context_status(session_id).await?;
        let approvals = self.list_approvals(Some(session_id.to_string())).await?;
        let tasks = self
            .task_queue(None, Some(session_id.to_string()))
            .await?
            .tasks;
        let queue = self.list_merge_queue(session_id).await?;
        let effects = self.session_effects(session_id, None, false, 200).await?;
        let agents = self.list_agents(session_id).await?;

        let totals = usage;
        let cache_read = totals.cache_read_tokens.min(totals.input_tokens);
        let cache_write = totals
            .cache_write_tokens
            .min(totals.input_tokens.saturating_sub(cache_read));
        let uncached = totals
            .input_tokens
            .saturating_sub(cache_read)
            .saturating_sub(cache_write);
        let weighted_tokens = uncached as f64
            + (cache_read as f64 * 0.10)
            + (cache_write as f64 * 1.25)
            + totals.output_tokens as f64;
        let raw_tokens = totals.input_tokens.saturating_add(totals.output_tokens);
        let cost = budget.spent_cost_usd.max(totals.cost_usd);
        let pricing_source = if cost > 0.0 {
            "configured"
        } else {
            "unconfigured"
        };

        let pending_questions = self
            .list_questions(Some(session_id.to_string()))
            .await?
            .questions
            .into_iter()
            .filter(|question| question.status == "pending")
            .count() as u32;
        let (attention, risk_used) =
            resource_attention(&approvals, effects.counts.unknown, pending_questions);
        let no_progress = budget
            .state
            .as_ref()
            .map(|state| state.turns_without_progress)
            .unwrap_or(0);
        let completed_tasks = tasks
            .iter()
            .filter(|task| task.status == "completed")
            .count();
        let total_tasks = tasks.len();
        let merged = queue
            .iter()
            .filter(|entry| entry.status == "merged")
            .count();
        let quality_score = if total_tasks > 0 {
            (completed_tasks as f64 / total_tasks as f64) * 100.0
        } else {
            0.0
        };

        let mut dimensions = vec![
            resource_money(&budget, cost, pricing_source),
            resource_tokens(
                "tokens",
                "Raw tokens",
                raw_tokens as f64,
                budget.remaining_tokens,
                enforced_token_cap(&budget),
                "usage_ledger",
                "Cumulative input + output tokens; includes cache-read/write subsets.",
            ),
            resource_tokens(
                "weighted_tokens",
                "Weighted tokens",
                weighted_tokens,
                None,
                None,
                "usage_ledger",
                "Cache-aware equivalent (cache read 0.1x, cache write 1.25x, output 1x). Not a hard cap.",
            ),
            resource_time(&budget),
            resource_attention_dim(&attention, attention_cap),
        ];
        dimensions.push(resource_risk(risk_used, effects.blocked));
        dimensions.push(resource_context(
            context.usage.as_ref(),
            context.compaction_count,
        ));
        let active_agents = agents
            .iter()
            .filter(|agent| matches!(agent.status.as_str(), "running" | "waiting_input"))
            .count();
        dimensions.push(ResourceDimension {
            key: "capacity".to_string(),
            label: "Active agents".to_string(),
            unit: "agents".to_string(),
            used: active_agents as f64,
            remaining: None,
            soft_target: None,
            hard_cap: None,
            forecast_p50: None,
            forecast_p90: None,
            state: "ok".to_string(),
            source: "agents".to_string(),
            note: Some(format!(
                "{active_agents} active / {} total session agents",
                agents.len()
            )),
        });
        dimensions.push(ResourceDimension {
            key: "quality".to_string(),
            label: "Task completion".to_string(),
            unit: "%".to_string(),
            used: quality_score,
            remaining: None,
            soft_target: Some(100.0),
            hard_cap: Some(100.0),
            forecast_p50: None,
            forecast_p90: None,
            state: if effects.blocked {
                "hard_limit"
            } else if total_tasks > 0 && completed_tasks == total_tasks {
                "ok"
            } else {
                "watch"
            }
            .to_string(),
            source: "task queue/Verifier/Integrator".to_string(),
            note: Some(format!(
                "{completed_tasks}/{total_tasks} tasks completed; {merged} merge(s); test evidence comes from the test cache when available, never from prose"
            )),
        });
        dimensions.push(ResourceDimension {
            key: "progress".to_string(),
            label: "Progress".to_string(),
            unit: "evidence".to_string(),
            used: (completed_tasks + merged) as f64,
            remaining: None,
            soft_target: None,
            hard_cap: None,
            forecast_p50: None,
            forecast_p90: None,
            state: if no_progress > 0 { "watch" } else { "ok" }.to_string(),
            source: "run journal/auto budget state".to_string(),
            note: Some(format!(
                "{no_progress} turn(s) without progress; {completed_tasks} completed task(s), {merged} merged entry/entries"
            )),
        });

        let bottleneck = resource_bottleneck(
            &dimensions,
            attention.pending,
            no_progress,
            effects.blocked,
            !readiness.blockers.is_empty(),
        );
        let mut warnings = Vec::new();
        if contract_override.is_some() {
            warnings.push("Session Run Contract override is active.".to_string());
        }
        if pricing_source == "unconfigured" {
            warnings.push(
                "Provider prices are not configured; USD is unavailable and weighted tokens are the fallback economic view."
                    .to_string(),
            );
        }
        if readiness.latest_test.is_none() && total_tasks > 0 {
            warnings.push(
                "R1 does not infer test pass/fail from raw shell output; readiness stops at committed/verified/merged evidence."
                    .to_string(),
            );
        }
        if attention.pending > 0 {
            warnings.push(format!(
                "{} pending approval(s) are consuming operator attention.",
                attention.pending
            ));
        }
        if effects.blocked {
            warnings.push(
                "Unresolved effect receipts block merge; reconcile them explicitly before retrying."
                    .to_string(),
            );
        }
        warnings.push(
            "Run Contract governance: pre-dispatch deferral, profile/contract overrides, bounded top-up, and turn-boundary pause. It cannot approve, merge, rebalance, or route models."
                .to_string(),
        );

        Ok(ResourceSnapshot {
            session_id: session_id.to_string(),
            generated_at: now_rfc3339(),
            profile: profile.as_str().to_string(),
            dimensions,
            bottleneck,
            effects_blocked: effects.blocked,
            attention,
            readiness: Some(readiness),
            forecast: Some(budget.forecast.clone()),
            warnings,
            sample_calls: totals.calls.min(u32::MAX as u64) as u32,
            pricing_source: pricing_source.to_string(),
        })
    }

    /// Derived, read-only contract view. R2 adds persisted operator overrides
    /// and governor actions; R1 only exposes the effective envelope.
    pub async fn run_contract_view(&self, session_id: &str) -> Result<RunContractView> {
        let session = self.resource_session(session_id).await?;
        let budget = self.session_budget_with_run_clock(session_id).await?;
        let plan = self.get_team_plan(session_id).await?;
        let effects = self.session_effects(session_id, None, false, 200).await?;
        let (project_run_policy, project_run_policy_updated_at) =
            self.project_run_policy_record(&session.project_id).await?;
        let contract_override = self.run_contract_override(session_id).await?;
        let profile = contract_override
            .as_ref()
            .map(|value| value.profile)
            .unwrap_or(project_run_policy.default_profile);
        let completion_reserve_ratio = contract_override
            .as_ref()
            .and_then(|value| value.completion_reserve_ratio)
            .unwrap_or(project_run_policy.completion_reserve_ratio);
        let attention_cap = contract_override
            .as_ref()
            .and_then(|value| value.attention_cap)
            .unwrap_or(project_run_policy.attention_cap);
        let stop_policy = contract_override
            .as_ref()
            .and_then(|value| value.stop_policy.clone())
            .unwrap_or_else(|| project_run_policy.stop_policy.clone());
        let hard_token = enforced_token_cap(&budget);
        let hard_cost = enforced_cost_cap(&budget);
        let hard_time = enforced_time_cap(&budget);
        let mut warnings = Vec::new();
        if contract_override.is_some() {
            warnings.push("Session Run Contract override is active.".to_string());
        }
        if hard_cost.is_none() {
            warnings.push(
                "No USD cap is configured; the contract cannot make a cost-based stop decision."
                    .to_string(),
            );
        }
        if plan.is_none() {
            warnings.push("No TeamPlan is stored; acceptance evidence is empty.".to_string());
        }
        if effects.blocked {
            warnings.push("Unresolved effect receipts block merge.".to_string());
        }
        let acceptance = plan
            .as_ref()
            .map(|plan| {
                plan.tasks
                    .iter()
                    .flat_map(|task| task.acceptance.iter().cloned())
                    .take(100)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        Ok(RunContractView {
            session_id: session_id.to_string(),
            project_id: session.project_id.clone(),
            profile: profile.as_str().to_string(),
            source: if contract_override.is_some() {
                "session_override".to_string()
            } else if project_run_policy_updated_at.is_some() {
                "project_policy".to_string()
            } else {
                "derived".to_string()
            },
            goal: session.goal.clone(),
            acceptance,
            risk_ceiling: "approval-managed".to_string(),
            autonomy: "operator-configured".to_string(),
            hard_caps: AutoBudgetCaps {
                token: hard_token,
                cost_usd: hard_cost,
                wall_clock_secs: hard_time,
            },
            soft_targets: ResourceSoftTargets {
                cost_usd: hard_cost.map(|cap| cap * 0.8),
                time_secs: hard_time.map(|cap| (cap as f64 * 0.8) as u64),
                attention: Some((attention_cap as f64 * 0.8).max(1.0) as u32),
            },
            completion_reserve_ratio,
            attention_cap,
            stop_policy,
            warnings,
            generated_at: now_rfc3339(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ResourceGovernorDecision {
    pub session_id: String,
    pub phase: String,
    /// `continue`, `warn`, `defer`, `pause`, or `stop`.
    pub action: String,
    pub reason: String,
    pub bottleneck: Option<String>,
    pub details: serde_json::Value,
    pub generated_at: String,
}

impl ResourceGovernorDecision {
    pub fn should_block(&self) -> bool {
        matches!(self.action.as_str(), "defer" | "pause" | "stop")
    }
}

impl Engine {
    /// Latest operator Run Contract override, if any. The override is an
    /// event-only state: the newest `session.run_contract.updated` payload is
    /// the durable source, so replay/import preserve it without a projection.
    pub async fn run_contract_override(
        &self,
        session_id: &str,
    ) -> Result<Option<RunContractOverride>> {
        let Some(event) = self
            .latest_event_of_kind(session_id, SESSION_RUN_CONTRACT_UPDATED_EVENT)
            .await?
        else {
            return Ok(None);
        };
        let parsed: RunContractOverride = serde_json::from_value(event.payload)
            .context("session.run_contract.updated payload is invalid")?;
        parsed.validate()?;
        Ok(Some(parsed))
    }

    pub async fn set_run_contract(&self, params: SetRunContractParams) -> Result<RunContractView> {
        let session = self.resource_session(&params.session_id).await?;
        if session.status == "imported" {
            bail!("imported sessions are read-only archives");
        }
        let contract_override = RunContractOverride {
            profile: params.profile,
            completion_reserve_ratio: params.completion_reserve_ratio,
            attention_cap: params.attention_cap,
            stop_policy: params.stop_policy,
            updated_at: now_rfc3339(),
            updated_by: params
                .updated_by
                .map(|value| value.chars().take(120).collect::<String>()),
        };
        contract_override.validate()?;
        self.append_event(
            &session.id,
            SESSION_RUN_CONTRACT_UPDATED_EVENT,
            serde_json::to_value(&contract_override)?,
        )
        .await?;
        self.run_contract_view(&session.id).await
    }

    /// Add to the effective budget without removing caps or switching to
    /// unlimited. Auto sessions use the existing atomic extension path; fixed
    /// sessions set a new effective budget clamped to the existing hard caps.
    /// The caller decides whether to resume a paused session.
    pub async fn top_up_session_budget(
        &self,
        params: TopUpSessionResourcesParams,
    ) -> Result<(SessionBudgetStatus, bool)> {
        let has_add = params.add_tokens.is_some()
            || params.add_cost_usd.is_some()
            || params.add_time_secs.is_some();
        if !has_add {
            bail!("top-up requires at least one positive token, cost, or time increment");
        }
        if params.add_tokens == Some(0) || params.add_time_secs == Some(0) {
            bail!("top-up increments must be greater than zero");
        }
        if let Some(cost) = params.add_cost_usd
            && (!cost.is_finite() || cost <= 0.0)
        {
            bail!("top-up cost must be a positive finite USD amount");
        }
        let status = self.session_budget(&params.session_id).await?;
        if status.unlimited {
            return Ok((status, false));
        }
        match status.mode {
            BudgetMode::Auto => {
                let request = AutoBudgetExtension {
                    requested_token_extension: params.add_tokens,
                    requested_cost_extension_usd: params.add_cost_usd,
                    requested_wall_clock_extension_secs: params.add_time_secs,
                    reason: Some(
                        params
                            .reason
                            .unwrap_or_else(|| "operator top-up".to_string())
                            .chars()
                            .take(200)
                            .collect(),
                    ),
                    forecast: Some(status.forecast.clone()),
                };
                let result = self
                    .extend_session_auto_budget(&params.session_id, request)
                    .await?;
                Ok((result.budget, !result.extended))
            }
            BudgetMode::Fixed => {
                let (new_token, token_capped) = top_up_u64(
                    status.effective_token_budget,
                    params.add_tokens,
                    status.hard_token_cap,
                );
                let (new_cost, cost_capped) = top_up_f64(
                    status.effective_cost_budget_usd,
                    params.add_cost_usd,
                    status.hard_cost_cap_usd,
                )?;
                let (new_time, time_capped) = top_up_u64(
                    status.effective_time_budget_secs,
                    params.add_time_secs,
                    status.hard_wall_clock_secs,
                );
                let result = self
                    .set_session_budget(SetSessionBudgetParams {
                        session_id: params.session_id.clone(),
                        mode: Some(BudgetMode::Fixed),
                        token_budget: new_token,
                        cost_budget_usd: new_cost,
                        time_budget_secs: new_time,
                        ..SetSessionBudgetParams::default()
                    })
                    .await?;
                Ok((result.budget, token_capped || cost_capped || time_capped))
            }
            BudgetMode::Unlimited => Ok((status, false)),
        }
    }

    /// Compute a critical-path p90 replacement for the proportional completion
    /// reserve only when that proportional rule would already pause. Missing
    /// estimates or an unavailable path fall back to the proportional reserve.
    async fn critical_path_completion_reserve(
        &self,
        session_id: &str,
        hard_caps: &AutoBudgetCaps,
        ratio: f64,
        dimensions: &[ResourceDimension],
        unlimited: bool,
    ) -> CompletionReserveOverride {
        let fallback = CompletionReserveOverride {
            source: "proportional",
            ..CompletionReserveOverride::default()
        };
        if unlimited
            || ratio <= 0.0
            || !completion_reserve_under_pressure(hard_caps, dimensions, ratio)
        {
            return fallback;
        }
        // A direct (no-plan) session still needs the proportional finalization
        // reserve. Once a plan exists, only work that has not started needs a
        // reserve; the currently running task must be allowed to reach a clean
        // commit instead of being interrupted mid-edit.
        match self.get_team_plan(session_id).await {
            Ok(Some(_)) => {}
            Ok(None) => return fallback,
            Err(error) => {
                tracing::warn!(%error, session_id, "completion reserve plan probe failed; using proportional reserve");
                return CompletionReserveOverride {
                    source: "critical_path_unavailable",
                    ..CompletionReserveOverride::default()
                };
            }
        }
        let queue = match self.task_queue(None, Some(session_id.to_string())).await {
            Ok(queue) => queue.tasks,
            Err(error) => {
                tracing::warn!(%error, session_id, "completion reserve task probe failed; using proportional reserve");
                return CompletionReserveOverride {
                    source: "critical_path_unavailable",
                    ..CompletionReserveOverride::default()
                };
            }
        };
        let pending = queue.iter().any(|task| {
            task.status != "running" && crate::critical_path::is_remaining_status(&task.status)
        });
        if !pending {
            return CompletionReserveOverride {
                tokens: Some(0.0),
                cost_usd: Some(0.0),
                source: "no_pending_work",
                p90_tokens: Some(0),
                p90_cost_usd: Some(0.0),
            };
        }
        let preview = match self
            .session_allocation(SessionAllocationParams {
                session_id: session_id.to_string(),
            })
            .await
        {
            Ok(preview) => preview,
            Err(error) => {
                tracing::warn!(%error, session_id, "critical-path reserve probe failed; using proportional reserve");
                return CompletionReserveOverride {
                    source: "critical_path_unavailable",
                    ..CompletionReserveOverride::default()
                };
            }
        };
        let statuses = queue
            .iter()
            .map(|task| (task.task_id.clone(), task.status.clone()))
            .collect::<HashMap<_, _>>();
        let critical_available = preview.feasibility.critical_path_available;
        let mut tokens = 0u64;
        let mut token_complete = true;
        let mut selected = 0usize;
        let mut selected_ids = Vec::new();
        for task in &preview.tasks {
            let status = statuses
                .get(&task.task_id)
                .map(String::as_str)
                .unwrap_or(task.status.as_str());
            if status == "running" || !crate::critical_path::is_remaining_status(status) {
                continue;
            }
            if critical_available && !task.critical_path {
                continue;
            }
            selected += 1;
            selected_ids.push(task.task_id.clone());
            match task.p90_tokens.filter(|value| *value > 0) {
                Some(value) => tokens = tokens.saturating_add(value),
                None => token_complete = false,
            }
        }
        if selected == 0 {
            return CompletionReserveOverride {
                source: "critical_path_unavailable",
                ..CompletionReserveOverride::default()
            };
        }
        let cost_estimates = match self.allocation_task_cost_p90(session_id).await {
            Ok(estimates) => estimates,
            Err(error) => {
                tracing::warn!(%error, session_id, "completion reserve cost probe failed; using proportional reserve");
                return CompletionReserveOverride {
                    source: "critical_path_unavailable",
                    ..CompletionReserveOverride::default()
                };
            }
        };
        let mut cost = 0.0f64;
        let mut cost_complete = true;
        for task_id in &selected_ids {
            match cost_estimates
                .get(task_id)
                .copied()
                .flatten()
                .filter(|value| value.is_finite() && *value > 0.0)
            {
                Some(value) => cost += value,
                None => cost_complete = false,
            }
        }
        let tokens = token_complete.then_some(tokens as f64);
        let cost = cost_complete.then_some(cost);
        if tokens.is_none() && cost.is_none() {
            return CompletionReserveOverride {
                source: "critical_path_unavailable",
                ..CompletionReserveOverride::default()
            };
        }
        CompletionReserveOverride {
            tokens,
            cost_usd: cost,
            source: "critical_path_p90",
            p90_tokens: tokens.map(|value| value.max(0.0) as u64),
            p90_cost_usd: cost,
        }
    }

    /// Deterministic R2a resource guard. It never spends, approves, merges, or
    /// routes; it only returns a bounded decision for dispatch/turn boundaries.
    ///
    /// Dispatch keeps the full readiness gate. Turn boundaries use the lean
    /// method below: an active run is already subject to approval, effect,
    /// merge, and Verifier gates, and must not pay for a `git status`,
    /// task-queue, merge-queue, and agent-roster scan before every provider
    /// call.
    pub async fn resource_governor_decision(
        &self,
        session_id: &str,
        phase: &str,
    ) -> Result<ResourceGovernorDecision> {
        if phase == "turn" {
            return self.resource_governor_turn_decision(session_id).await;
        }
        let snapshot = self.session_resources(session_id).await?;
        let contract = self.run_contract_view(session_id).await?;
        let budget = self.session_budget_with_run_clock(session_id).await?;
        let unlimited = budget.unlimited;
        // The completion reserve is a fraction of the current effective
        // allowance, not the hard cap that may be far above it. Auto sessions
        // deliberately leave reserve management to the Auto controller, as the
        // turn path already does.
        let reserve_caps = AutoBudgetCaps {
            token: budget.effective_token_budget,
            cost_usd: budget.effective_cost_budget_usd,
            wall_clock_secs: budget.effective_time_budget_secs,
        };
        let reserve_ratio = if budget.mode == BudgetMode::Auto {
            0.0
        } else {
            contract.completion_reserve_ratio
        };
        let reserve_override = self
            .critical_path_completion_reserve(
                session_id,
                &reserve_caps,
                reserve_ratio,
                &snapshot.dimensions,
                unlimited,
            )
            .await;
        let inputs = ResourceGovernorInputs {
            profile: &contract.profile,
            attention_cap: contract.attention_cap,
            attention_interrupts: snapshot.attention.interrupts,
            completion_reserve_ratio: reserve_ratio,
            hard_caps: &reserve_caps,
            dimensions: &snapshot.dimensions,
            token_reserve_override: reserve_override.tokens,
            cost_reserve_override: reserve_override.cost_usd,
            readiness_blocked: snapshot
                .readiness
                .as_ref()
                .is_some_and(|readiness| readiness.level == "blocked"),
            effects_blocked: snapshot.effects_blocked,
            unlimited,
        };
        let (action, reason) = resource_governor_action(&inputs);
        let mut details = resource_governor_details(
            phase,
            &contract.profile,
            snapshot.bottleneck.as_deref(),
            contract.attention_cap,
            contract.completion_reserve_ratio,
            &snapshot.dimensions,
        );
        details["completion_reserve_source"] = serde_json::json!(reserve_override.source);
        details["completion_reserve_p90_tokens"] = serde_json::json!(reserve_override.p90_tokens);
        details["completion_reserve_p90_cost_usd"] =
            serde_json::json!(reserve_override.p90_cost_usd);
        Ok(ResourceGovernorDecision {
            session_id: session_id.to_string(),
            phase: phase.to_string(),
            action,
            reason,
            bottleneck: snapshot.bottleneck,
            details,
            generated_at: now_rfc3339(),
        })
    }

    /// Lean R2b turn-boundary decision. It computes only the dimensions the
    /// governor can act on at a safe provider boundary: attention/risk,
    /// money/token/time hard limits, active context, and the completion
    /// reserve. It deliberately does not call `session_readiness` (git status),
    /// the task queue, the merge queue, or the agent roster; readiness remains
    /// a dispatch-only new-work gate, while an active run must be able to
    /// finish approval/effect/MCP flows.
    pub(crate) async fn resource_governor_turn_decision(
        &self,
        session_id: &str,
    ) -> Result<ResourceGovernorDecision> {
        let session = self.resource_session(session_id).await?;
        let budget = self.session_budget_with_run_clock(session_id).await?;
        let usage = self.usage_totals(session_id).await?;
        let (project_run_policy, _) = self.project_run_policy_record(&session.project_id).await?;
        let contract_override = self.run_contract_override(session_id).await?;
        let profile = contract_override
            .as_ref()
            .map(|value| value.profile)
            .unwrap_or(project_run_policy.default_profile);
        let attention_cap = contract_override
            .as_ref()
            .and_then(|value| value.attention_cap)
            .unwrap_or(project_run_policy.attention_cap);
        let completion_reserve_ratio = contract_override
            .as_ref()
            .and_then(|value| value.completion_reserve_ratio)
            .unwrap_or(project_run_policy.completion_reserve_ratio);
        // A rescue grant releases only the completion reserve for this safe
        // turn boundary. It never removes a hard cap, attention limit, or
        // context limit: those still pause the run.
        let active_rescue = self.active_rescue_grant(session_id).await?;
        let effective_completion_reserve_ratio = if active_rescue.is_some() {
            0.0
        } else {
            completion_reserve_ratio
        };
        let context = self.session_context_status(session_id).await?;
        let approvals = self.list_approvals(Some(session_id.to_string())).await?;
        let questions = self
            .list_questions(Some(session_id.to_string()))
            .await?
            .questions;
        let pending_questions = questions
            .iter()
            .filter(|question| question.status == "pending")
            .count() as u32;
        let effects = self.session_effects(session_id, None, false, 200).await?;
        let (attention, risk_used) =
            resource_attention(&approvals, effects.counts.unknown, pending_questions);

        let hard_token = enforced_token_cap(&budget);
        let raw_tokens = usage.input_tokens.saturating_add(usage.output_tokens);
        let cost = budget.spent_cost_usd.max(usage.cost_usd);
        let pricing_source = if cost > 0.0 {
            "configured"
        } else {
            "unconfigured"
        };
        let dimensions = vec![
            resource_money(&budget, cost, pricing_source),
            resource_tokens(
                "tokens",
                "Raw tokens",
                raw_tokens as f64,
                budget.remaining_tokens,
                hard_token,
                "usage_ledger",
                "Cumulative input + output tokens; includes cache-read/write subsets.",
            ),
            resource_time(&budget),
            resource_attention_dim(&attention, attention_cap),
            resource_risk(risk_used, effects.blocked),
            resource_context(context.usage.as_ref(), context.compaction_count),
        ];
        let no_progress = budget
            .state
            .as_ref()
            .map(|state| state.turns_without_progress)
            .unwrap_or(0);
        let bottleneck = resource_bottleneck(
            &dimensions,
            attention.pending,
            no_progress,
            effects.blocked,
            false,
        );
        let reserve_caps = AutoBudgetCaps {
            token: budget.effective_token_budget,
            cost_usd: budget.effective_cost_budget_usd,
            wall_clock_secs: budget.effective_time_budget_secs,
        };
        let gate_reserve_ratio = if budget.mode == BudgetMode::Auto {
            0.0
        } else {
            effective_completion_reserve_ratio
        };
        let reserve_override = self
            .critical_path_completion_reserve(
                session_id,
                &reserve_caps,
                gate_reserve_ratio,
                &dimensions,
                budget.unlimited,
            )
            .await;
        let profile = profile.as_str();
        let inputs = ResourceGovernorInputs {
            profile,
            attention_cap,
            attention_interrupts: attention.interrupts,
            completion_reserve_ratio: gate_reserve_ratio,
            hard_caps: &reserve_caps,
            dimensions: &dimensions,
            token_reserve_override: reserve_override.tokens,
            cost_reserve_override: reserve_override.cost_usd,
            readiness_blocked: false,
            effects_blocked: effects.blocked,
            unlimited: budget.unlimited,
        };
        let (action, reason) = resource_governor_action(&inputs);
        let mut details = resource_governor_details(
            "turn",
            profile,
            bottleneck.as_deref(),
            attention_cap,
            effective_completion_reserve_ratio,
            &dimensions,
        );
        details["attention_batch"] =
            attention_batch_details(&approvals, &questions, &attention, attention_cap);
        details["completion_reserve_source"] = serde_json::json!(reserve_override.source);
        details["completion_reserve_p90_tokens"] = serde_json::json!(reserve_override.p90_tokens);
        details["completion_reserve_p90_cost_usd"] =
            serde_json::json!(reserve_override.p90_cost_usd);
        if let Some(grant) = &active_rescue {
            details["rescue"] = serde_json::json!({
                "grant_id": grant.id.clone(),
                "expires_at": grant.expires_at.clone(),
                "original_completion_reserve_ratio": completion_reserve_ratio,
            });
        }
        Ok(ResourceGovernorDecision {
            session_id: session_id.to_string(),
            phase: "turn".to_string(),
            action,
            reason,
            bottleneck,
            details,
            generated_at: now_rfc3339(),
        })
    }

    pub async fn record_resource_decision(
        &self,
        decision: &ResourceGovernorDecision,
    ) -> Result<()> {
        // Serialize the read-check-append sequence across all concurrent turn
        // boundaries in this daemon. Without this lock two identical deferral
        // evaluations can both observe the prior event and append duplicates.
        let _decision_guard = resource_decision_lock().lock().await;
        if decision.action == "continue" {
            // A prior defer/pause decision needs an explicit clear transition
            // when the governor resumes continuing; repeated continues stay
            // event-free.
            let Some(previous) = self
                .latest_event_of_kind(&decision.session_id, SESSION_RESOURCE_DECISION_EVENT)
                .await?
            else {
                return Ok(());
            };
            if let Ok(previous) =
                serde_json::from_value::<ResourceGovernorDecision>(previous.payload)
                && previous.action == "continue"
            {
                return Ok(());
            }
            self.append_event(
                &decision.session_id,
                SESSION_RESOURCE_DECISION_EVENT,
                serde_json::to_value(decision)?,
            )
            .await?;
            return Ok(());
        }
        // A scheduler tick can re-evaluate the same terminal resource block
        // repeatedly. Keep one event until something else happens in the
        // session; otherwise an unresolved approval/readiness block would grow
        // the event log on every cooldown tick.
        if let Some(previous) = self
            .latest_event_of_kind(&decision.session_id, SESSION_RESOURCE_DECISION_EVENT)
            .await?
        {
            let previous_seq = previous.seq;
            if let Ok(previous) =
                serde_json::from_value::<ResourceGovernorDecision>(previous.payload)
                && previous.phase == decision.phase
                && previous.action == decision.action
                && previous.reason == decision.reason
                && previous.bottleneck == decision.bottleneck
                && previous.details == decision.details
            {
                let store = self.store.clone();
                let session_id = decision.session_id.clone();
                let latest =
                    tokio::task::spawn_blocking(move || store.latest_session_seq(&session_id))
                        .await??;
                if latest == previous_seq {
                    return Ok(());
                }
            }
        }
        self.append_event(
            &decision.session_id,
            SESSION_RESOURCE_DECISION_EVENT,
            serde_json::to_value(decision)?,
        )
        .await?;
        Ok(())
    }
}

fn resource_decision_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn top_up_u64(current: Option<u64>, add: Option<u64>, hard: Option<u64>) -> (Option<u64>, bool) {
    let Some(add) = add else {
        return (current, false);
    };
    let proposed = current.unwrap_or(0).saturating_add(add);
    let capped = hard.is_some_and(|cap| proposed > cap);
    let clamped = hard.map_or(proposed, |cap| cap.min(proposed));
    // A top-up is monotonic: legacy/corrupt rows above a cap must never be
    // silently reduced by a positive increment. Store validation rejects the
    // invalid result instead of shrinking the effective allowance.
    let next = match current {
        Some(current) => clamped.max(current),
        None => clamped,
    };
    (Some(next), capped)
}

fn top_up_f64(
    current: Option<f64>,
    add: Option<f64>,
    hard: Option<f64>,
) -> Result<(Option<f64>, bool)> {
    let Some(add) = add else {
        return Ok((current, false));
    };
    let proposed = current.unwrap_or(0.0) + add;
    if !proposed.is_finite() {
        bail!("top-up cost must remain a finite USD amount");
    }
    let capped = hard.is_some_and(|cap| proposed > cap);
    let clamped = hard.map_or(proposed, |cap| cap.min(proposed));
    let next = match current {
        Some(current) => clamped.max(current),
        None => clamped,
    };
    if !next.is_finite() {
        bail!("top-up cost must remain a finite USD amount");
    }
    Ok((Some(next), capped))
}

fn resource_money(
    budget: &vp_protocol::types::SessionBudgetStatus,
    cost: f64,
    pricing_source: &str,
) -> ResourceDimension {
    let hard = enforced_cost_cap(budget);
    let soft = hard.map(|cap| cap * 0.8);
    ResourceDimension {
        key: "money".to_string(),
        label: "Provider cost".to_string(),
        unit: "usd".to_string(),
        used: cost,
        remaining: budget.remaining_cost_usd,
        soft_target: soft,
        hard_cap: hard,
        forecast_p50: budget.forecast.runway_cost_usd,
        forecast_p90: None,
        state: resource_state(Some(cost), soft, hard).to_string(),
        source: if pricing_source == "configured" {
            "usage_ledger".to_string()
        } else {
            "unconfigured".to_string()
        },
        note: (pricing_source == "unconfigured").then(|| {
            "No configured prices; this value is 0.00 and must not be read as a cost measurement."
                .to_string()
        }),
    }
}

fn resource_tokens(
    key: &str,
    label: &str,
    used: f64,
    remaining: Option<u64>,
    hard: Option<u64>,
    source: &str,
    note: &str,
) -> ResourceDimension {
    let hard = hard.map(|value| value as f64);
    let soft = hard.map(|value| value * 0.8);
    ResourceDimension {
        key: key.to_string(),
        label: label.to_string(),
        unit: "tokens".to_string(),
        used,
        remaining: remaining.map(|value| value as f64),
        soft_target: soft,
        hard_cap: hard,
        forecast_p50: None,
        forecast_p90: None,
        state: resource_state(Some(used), soft, hard).to_string(),
        source: source.to_string(),
        note: Some(note.to_string()),
    }
}

fn resource_time(budget: &vp_protocol::types::SessionBudgetStatus) -> ResourceDimension {
    let hard = enforced_time_cap(budget).map(|value| value as f64);
    let used = budget.elapsed_secs as f64;
    let soft = hard.map(|value| value * 0.8);
    ResourceDimension {
        key: "time".to_string(),
        label: "Wall clock".to_string(),
        unit: "seconds".to_string(),
        used,
        remaining: budget.remaining_secs.map(|value| value as f64),
        soft_target: soft,
        hard_cap: hard,
        forecast_p50: budget.forecast.runway_secs.map(|value| value as f64),
        forecast_p90: None,
        state: resource_state(Some(used), soft, hard).to_string(),
        source: "run journal".to_string(),
        note: None,
    }
}

fn resource_attention_dim(attention: &ResourceAttention, cap: u32) -> ResourceDimension {
    let hard = cap as f64;
    let soft = hard * 0.8;
    ResourceDimension {
        key: "attention".to_string(),
        label: "Operator attention".to_string(),
        unit: "interrupts".to_string(),
        used: attention.interrupts as f64,
        remaining: Some((cap.saturating_sub(attention.interrupts)) as f64),
        soft_target: Some(soft),
        hard_cap: Some(hard),
        forecast_p50: None,
        forecast_p90: None,
        state: resource_state(Some(attention.interrupts as f64), Some(soft), Some(hard))
            .to_string(),
        source: "approvals".to_string(),
        note: Some(format!(
            "{} pending, {} approved, {} denied, {} expired; read-only/scratch operations are excluded",
            attention.pending, attention.approved, attention.denied, attention.expired
        )),
    }
}

fn resource_context(
    usage: Option<&vp_protocol::types::ContextUsage>,
    compaction_count: u64,
) -> ResourceDimension {
    let Some(usage) = usage else {
        return ResourceDimension {
            key: "context".to_string(),
            label: "Active context".to_string(),
            unit: "tokens".to_string(),
            used: 0.0,
            remaining: None,
            soft_target: None,
            hard_cap: None,
            forecast_p50: None,
            forecast_p90: None,
            state: "unavailable".to_string(),
            source: "context.usage".to_string(),
            note: Some("No context.usage event is recorded for this session.".to_string()),
        };
    };
    let used = usage.estimated_tokens as f64;
    let hard = usage.hard_limit_tokens as f64;
    let soft = usage.threshold_tokens as f64;
    ResourceDimension {
        key: "context".to_string(),
        label: "Active context".to_string(),
        unit: "tokens".to_string(),
        used,
        remaining: Some(
            (usage
                .hard_limit_tokens
                .saturating_sub(usage.estimated_tokens)) as f64,
        ),
        soft_target: Some(soft),
        hard_cap: Some(hard),
        forecast_p50: None,
        forecast_p90: None,
        state: resource_state(Some(used), Some(soft), Some(hard)).to_string(),
        source: "context.usage".to_string(),
        note: Some(format!(
            "window {}; {} compaction(s); threshold {}",
            usage.context_window, compaction_count, usage.threshold_tokens
        )),
    }
}

fn resource_risk(risk_used: u64, effects_blocked: bool) -> ResourceDimension {
    let risk_state = if effects_blocked {
        "hard_limit"
    } else if risk_used > 0 {
        "watch"
    } else {
        "ok"
    };
    ResourceDimension {
        key: "risk".to_string(),
        label: "Risk".to_string(),
        unit: "units".to_string(),
        used: risk_used as f64,
        remaining: None,
        soft_target: Some(20.0),
        hard_cap: None,
        forecast_p50: None,
        forecast_p90: None,
        state: risk_state.to_string(),
        source: "approvals/effects".to_string(),
        note: Some(
            "Risk is a ceiling, not a budget: host-state/destructive/external actions and unresolved effects cannot be purchased away."
                .to_string(),
        ),
    }
}

fn resource_dimension<'a>(
    dimensions: &'a [ResourceDimension],
    key: &str,
) -> Option<&'a ResourceDimension> {
    dimensions.iter().find(|dimension| dimension.key == key)
}

/// Shared decision inputs for the dispatch and lean turn phases. The action
/// ladder is shared so the two paths cannot drift; only `readiness_blocked` and
/// the dimension list differ between them.
struct ResourceGovernorInputs<'a> {
    profile: &'a str,
    attention_cap: u32,
    attention_interrupts: u32,
    completion_reserve_ratio: f64,
    hard_caps: &'a AutoBudgetCaps,
    dimensions: &'a [ResourceDimension],
    token_reserve_override: Option<f64>,
    cost_reserve_override: Option<f64>,
    readiness_blocked: bool,
    /// Unresolved effect receipts (`session_effects(..).blocked`). They are a
    /// correctness gate: no merge is possible, so a recovery run must not burn
    /// the remaining allowance under budget pressure.
    effects_blocked: bool,
    /// `Session.unlimited` bypasses session/plan/project economic gates. It
    /// does not bypass attention, readiness, risk, context, approvals, or any
    /// verification/merge gate.
    unlimited: bool,
}

fn resource_governor_action(inputs: &ResourceGovernorInputs<'_>) -> (String, String) {
    if inputs.attention_interrupts >= inputs.attention_cap {
        return ("defer".to_string(), "attention_cap".to_string());
    }
    if inputs.profile == "unattended"
        && resource_dimension(inputs.dimensions, "risk")
            .is_some_and(|dimension| dimension.used > 0.0)
    {
        return ("defer".to_string(), "unattended_risk".to_string());
    }
    for key in ["money", "time", "context", "tokens"] {
        if inputs.unlimited && key != "context" {
            continue;
        }
        if resource_dimension(inputs.dimensions, key)
            .is_some_and(|dimension| dimension.state == "hard_limit")
        {
            return ("defer".to_string(), format!("resource_cap_{key}"));
        }
    }
    // Unresolved effect receipts block integration, so continuing to spend a
    // scarce allowance on recovery cannot produce a mergeable result. Pause at
    // the turn boundary only when the budget is actually under pressure; a
    // healthy-budget session may still reconcile (`effect_reconcile`). Checked
    // before readiness so dispatch reports the effect-specific reason instead
    // of the readiness level that the same blocked effects produced, while
    // hard caps still report their own resource reason first.
    if !inputs.unlimited
        && inputs.effects_blocked
        && effects_block_budget_pressure(inputs.dimensions)
    {
        return (
            "defer".to_string(),
            "recovery_blocked_effect_unknown".to_string(),
        );
    }
    if inputs.readiness_blocked {
        return ("defer".to_string(), "readiness_blocked".to_string());
    }
    if !inputs.unlimited {
        for (key, hard) in [
            ("tokens", inputs.hard_caps.token.map(|value| value as f64)),
            (
                "time",
                inputs.hard_caps.wall_clock_secs.map(|value| value as f64),
            ),
        ] {
            let Some(hard) = hard else { continue };
            let Some(remaining) = resource_dimension(inputs.dimensions, key)
                .and_then(|dimension| dimension.remaining)
            else {
                continue;
            };
            let cap = match key {
                "tokens" => COMPLETION_RESERVE_TOKEN_CAP,
                "time" => COMPLETION_RESERVE_TIME_CAP_SECS,
                _ => f64::INFINITY,
            };
            let proportional = completion_reserve(hard, inputs.completion_reserve_ratio, cap);
            let reserve = match key {
                "tokens" => pick_completion_reserve(proportional, inputs.token_reserve_override),
                _ => proportional,
            };
            if remaining < reserve {
                return ("defer".to_string(), format!("completion_reserve_{key}"));
            }
        }
        if let (Some(hard), Some(remaining)) = (
            inputs.hard_caps.cost_usd,
            resource_dimension(inputs.dimensions, "money")
                .and_then(|dimension| dimension.remaining),
        ) && remaining
            < pick_completion_reserve(
                completion_reserve(
                    hard,
                    inputs.completion_reserve_ratio,
                    COMPLETION_RESERVE_COST_CAP_USD,
                ),
                inputs.cost_reserve_override,
            )
        {
            return ("defer".to_string(), "completion_reserve_money".to_string());
        }
    }
    if inputs.dimensions.iter().any(|dimension| {
        matches!(
            dimension.key.as_str(),
            "money" | "time" | "attention" | "context" | "tokens"
        ) && !(inputs.unlimited && matches!(dimension.key.as_str(), "money" | "time" | "tokens"))
            && matches!(dimension.state.as_str(), "soft_limit" | "watch")
    }) {
        return ("warn".to_string(), "soft_resource_limit".to_string());
    }
    ("continue".to_string(), String::new())
}

/// Money, token, or wall-clock pressure is the only case where an unresolved
/// effect receipt stops a recovery turn: without pressure the run may still
/// reconcile (`effect_reconcile`), and with pressure it cannot merge anyway.
fn effects_block_budget_pressure(dimensions: &[ResourceDimension]) -> bool {
    ["money", "tokens", "time"].iter().any(|key| {
        resource_dimension(dimensions, key).is_some_and(|dimension| {
            matches!(dimension.state.as_str(), "soft_limit" | "hard_limit")
        })
    })
}

fn resource_governor_details(
    phase: &str,
    profile: &str,
    bottleneck: Option<&str>,
    attention_cap: u32,
    completion_reserve_ratio: f64,
    dimensions: &[ResourceDimension],
) -> serde_json::Value {
    serde_json::json!({
        "phase": phase,
        "profile": profile,
        "bottleneck": bottleneck,
        "attention_cap": attention_cap,
        "completion_reserve_ratio": completion_reserve_ratio,
        "states": dimensions.iter().map(|dimension| {
            serde_json::json!({"key": dimension.key, "state": dimension.state, "used": dimension.used})
        }).collect::<Vec<_>>(),
    })
}

fn resource_state(used: Option<f64>, soft: Option<f64>, hard: Option<f64>) -> &'static str {
    let used = used.unwrap_or(0.0);
    if hard.is_some_and(|cap| cap > 0.0 && used >= cap) {
        "hard_limit"
    } else if soft.is_some_and(|cap| cap > 0.0 && used >= cap) {
        "soft_limit"
    } else if hard.is_some_and(|cap| cap > 0.0 && used >= cap * 0.9) {
        "watch"
    } else {
        "ok"
    }
}

fn resource_bottleneck(
    dimensions: &[ResourceDimension],
    pending: u32,
    no_progress: u32,
    effects_blocked: bool,
    readiness_blocked: bool,
) -> Option<String> {
    if effects_blocked || readiness_blocked {
        return Some("risk".to_string());
    }
    if pending > 0 {
        return Some("attention".to_string());
    }
    if no_progress > 0 {
        return Some("progress".to_string());
    }
    for key in ["context", "time", "money", "tokens"] {
        if dimensions
            .iter()
            .find(|dimension| dimension.key == key)
            .is_some_and(|dimension| {
                matches!(dimension.state.as_str(), "soft_limit" | "hard_limit")
            })
        {
            return Some(key.to_string());
        }
    }
    None
}

/// Bounded operator prompt carried by a turn-boundary pause. It includes only
/// approval metadata; raw tool input, command text, and file contents are
/// deliberately excluded. The existing approval queue and batch-resolve path
/// remain the only decision surfaces.
fn attention_batch_details(
    approvals: &[Approval],
    questions: &[vp_protocol::types::Question],
    attention: &ResourceAttention,
    attention_cap: u32,
) -> serde_json::Value {
    let pending = approvals
        .iter()
        .filter(|approval| approval.status == "pending")
        .collect::<Vec<_>>();
    let mut by_risk: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    for approval in &pending {
        let risk = approval
            .approval_risk
            .clone()
            .unwrap_or_else(|| "unknown".to_string());
        let weight = approval_risk_weight(approval.approval_risk.as_deref());
        let entry = by_risk.entry(risk).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = entry.1.saturating_add(weight);
    }
    let items = pending
        .iter()
        .take(8)
        .map(|approval| {
            serde_json::json!({
                "approval_id": approval.id,
                "tool": bounded_text(&approval.tool, 80),
                "risk": approval.approval_risk.as_deref().unwrap_or("unknown"),
                "task_id": approval.task_id.as_deref(),
                "priority": approval.priority,
                "waiters": approval.waiter_count,
                "reason": approval.approval_reason.as_deref().map(|reason| bounded_text(reason, 160)),
            })
        })
        .collect::<Vec<_>>();
    let by_risk = by_risk
        .into_iter()
        .map(|(risk, (count, weight))| {
            serde_json::json!({"risk": risk, "count": count, "weight": weight})
        })
        .collect::<Vec<_>>();
    let pending_questions = questions
        .iter()
        .filter(|question| question.status == "pending")
        .collect::<Vec<_>>();
    let question_items = pending_questions
        .iter()
        .take(8)
        .map(|question| {
            serde_json::json!({
                "question_id": question.id,
                "agent": bounded_text(&question.agent_name, 80),
                "status": question.status,
                "question": bounded_text(&question.question, 160),
            })
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "schema": "verlinpark.attention_batch/v1",
        "pending": pending.len(),
        "pending_questions": pending_questions.len(),
        "interrupts": attention.interrupts,
        "cap": attention_cap,
        "by_risk": by_risk,
        "items": items,
        "questions": question_items,
        "truncated": pending.len() > 8 || pending_questions.len() > 8,
    })
}

fn bounded_text(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn resource_attention(
    approvals: &[Approval],
    unknown_effects: u64,
    pending_questions: u32,
) -> (ResourceAttention, u64) {
    let mut attention = ResourceAttention::default();
    let mut by_risk: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    let mut risk = unknown_effects.saturating_mul(5);
    for approval in approvals {
        let weight = approval_risk_weight(approval.approval_risk.as_deref());
        match approval.status.as_str() {
            "pending" => attention.pending = attention.pending.saturating_add(1),
            "approved" => attention.approved += 1,
            "denied" => attention.denied += 1,
            "expired" => attention.expired += 1,
            _ => {}
        }
        if approval.status == "pending" {
            attention.interrupts = attention.interrupts.saturating_add(weight);
            let entry = by_risk
                .entry(
                    approval
                        .approval_risk
                        .clone()
                        .unwrap_or_else(|| "unknown".to_string()),
                )
                .or_insert((0, 0));
            entry.0 = entry.0.saturating_add(1);
            entry.1 = entry.1.saturating_add(weight);
            risk = risk.saturating_add(weight as u64);
        }
    }
    if pending_questions > 0 {
        // Pending ask_user questions are operator attention too: weight 2 per
        // the ResourceAttention protocol contract.
        let weight = pending_questions.saturating_mul(2);
        attention.pending = attention.pending.saturating_add(pending_questions);
        attention.interrupts = attention.interrupts.saturating_add(weight);
        risk = risk.saturating_add(weight as u64);
        let entry = by_risk.entry("question".to_string()).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(pending_questions);
        entry.1 = entry.1.saturating_add(weight);
    }
    attention.by_risk = by_risk
        .into_iter()
        .map(|(key, (count, weight))| ResourceCount { key, count, weight })
        .collect();
    (attention, risk)
}

pub(crate) fn approval_risk_weight(risk: Option<&str>) -> u32 {
    match risk {
        Some("workspace_write") => 1,
        Some("external") => 2,
        Some("host_state") => 3,
        Some("destructive") => 5,
        Some("mcp") | Some("sensitive_gui") => 3,
        _ => 1,
    }
}

#[cfg(test)]
mod tests;
