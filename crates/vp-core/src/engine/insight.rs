use super::*;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use vp_protocol::insight::{
    AdaptationProposal, DeliberationInsight, RecipeCandidate, RecipeStep, RoleUsageInsight,
    RoundReceiptInsight, SESSION_INSIGHT_SCHEMA, SESSION_RECIPE_SCHEMA, SessionInsightResult,
    SessionRecipesResult, TeamInsight,
};

const EVENT_SCAN_LIMIT: u32 = 5_000;
const VERIFIER_SCAN_LIMIT: u32 = 2_000;
const RECIPE_SCAN_LIMIT: u32 = 5_000;
const RECIPE_MAX_STEPS: usize = 5;
const RECIPE_MAX_ARGUMENT_KEYS: usize = 12;
const RECIPE_DEFAULT_LIMIT: u32 = 20;
const RECIPE_DEFAULT_MIN_SUPPORT: u32 = 2;

/// Control/interactive tools are not recipe material: they delegate, ask,
/// gate, or report rather than perform a repeatable workspace step.
const CONTROL_TOOLS: &[&str] = &[
    "delegate",
    "delegate_many",
    "delegate_acp",
    "scout",
    "submit_team_plan",
    "plan_fanout",
    "run_team_plan",
    "submit_verdict",
    "ask_user",
    "wait_for_gate",
    "report_progress",
    "task_control",
    "coordinate",
    "team_status",
    "send_message",
    "read_mailbox",
    "publish_artifact",
    "publish_artifact_file",
    "list_artifacts",
    "read_artifact",
    "tool_search",
    "tool_help",
    "budget_status",
    "task_detail",
    "use_skill",
    "mcp",
];

impl Engine {
    /// Read-only deliberation/team health ledger. It composes existing
    /// projections and event windows; it appends no event and changes no
    /// budget, plan, task, approval, or merge state.
    pub async fn session_insight(&self, session_id: &str) -> Result<SessionInsightResult> {
        let store = self.store.clone();
        let id = session_id.to_string();
        let session = tokio::task::spawn_blocking(move || store.get_session(&id))
            .await??
            .ok_or_else(|| anyhow!("session not found: {session_id}"))?;

        let (roundtable_total, roundtable_events) = self
            .recent_by_kind(session_id, "manager.roundtable", EVENT_SCAN_LIMIT)
            .await?;
        let (scout_total, scout_events) = self
            .recent_by_kind(session_id, "scout.completed", EVENT_SCAN_LIMIT)
            .await?;
        let (progress_event_total, progress_events) = self
            .recent_by_kind(session_id, "progress.round", EVENT_SCAN_LIMIT)
            .await?;
        let (receipt_total, receipt_events) = self
            .recent_by_kind(session_id, "manager.roundtable.round", 1_000)
            .await?;
        let progress = self.session_progress(session_id, None, Some(500)).await?;
        let usage = self.usage_ledger(session_id).await?;
        let plan_revision = self.current_plan_revision(session_id).await?;
        let (_, revised_events) = self
            .recent_by_kind(session_id, "team_plan.revised", 1)
            .await?;
        let (_, submitted_events) = self
            .recent_by_kind(session_id, "team_plan.submitted", 1)
            .await?;
        let store = self.store.clone();
        let id = session_id.to_string();
        let (event_count, tool_calls) = tokio::task::spawn_blocking(move || {
            Ok::<_, anyhow::Error>((
                store.event_count(&id)?,
                store.event_count_by_kind(&id, "tool.started")?,
            ))
        })
        .await??;

        let mut warnings = Vec::new();
        if roundtable_total > u64::from(EVENT_SCAN_LIMIT) {
            warnings.push(
                "roundtable scan hit its bounded window; manager/round counts are partial".into(),
            );
        }
        if scout_total > u64::from(EVENT_SCAN_LIMIT) {
            warnings.push("scout scan hit its bounded window; counts are partial".into());
        }
        if progress_event_total > u64::from(EVENT_SCAN_LIMIT) {
            warnings.push("progress scan hit its bounded window; round counts are partial".into());
        }
        if receipt_total > 1_000 {
            warnings.push(
                "round-receipt scan hit its bounded window; per-round data is partial".into(),
            );
        }

        let mut rounds = BTreeSet::new();
        let mut managers = BTreeSet::new();
        let mut earliest_deliberation = roundtable_events.iter().map(|event| event.seq).min();
        for event in &roundtable_events {
            if let Some(round) = event.payload.get("round").and_then(Value::as_u64) {
                rounds.insert(round);
            }
            if let Some(title) = event.payload.get("title").and_then(Value::as_str) {
                managers.insert(title.to_string());
            } else if let Some(name) = event.payload.get("agent_name").and_then(Value::as_str) {
                managers.insert(name.to_string());
            }
        }
        for event in &scout_events {
            earliest_deliberation =
                Some(earliest_deliberation.map_or(event.seq, |current| current.min(event.seq)));
        }
        for event in &progress_events {
            earliest_deliberation =
                Some(earliest_deliberation.map_or(event.seq, |current| current.min(event.seq)));
        }

        let latest_plan_event = revised_events
            .iter()
            .chain(submitted_events.iter())
            .map(|event| event.seq)
            .max();
        let plan_revised_after_deliberation = match (earliest_deliberation, latest_plan_event) {
            (Some(deliberation), Some(plan)) => plan > deliberation,
            _ => false,
        };

        let mut round_receipts = receipt_events
            .iter()
            .map(|event| {
                let usage = event.payload.get("usage");
                RoundReceiptInsight {
                    round: event
                        .payload
                        .get("round")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    seq: event.seq,
                    managers: event
                        .payload
                        .get("managers")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    position_chars: event
                        .payload
                        .get("position_chars")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    proposal_set_hash: event
                        .payload
                        .get("proposal_set_hash")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    changed_from_previous: event
                        .payload
                        .get("changed_from_previous")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    plan_revision: event
                        .payload
                        .get("plan_revision")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    calls: usage
                        .and_then(|usage| usage.get("calls"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    input_tokens: usage
                        .and_then(|usage| usage.get("input_tokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    output_tokens: usage
                        .and_then(|usage| usage.get("output_tokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    cache_read_tokens: usage
                        .and_then(|usage| usage.get("cache_read_tokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    cost_usd: usage
                        .and_then(|usage| usage.get("cost_usd"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0),
                    started_at: event
                        .payload
                        .get("started_at")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    finished_at: event
                        .payload
                        .get("finished_at")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    plan_submitted_after: latest_plan_event
                        .is_some_and(|plan_seq| plan_seq > event.seq),
                }
            })
            .collect::<Vec<_>>();
        round_receipts.sort_by_key(|receipt| (receipt.round, receipt.seq));
        let changed_receipts = round_receipts
            .iter()
            .filter(|receipt| receipt.changed_from_previous)
            .count() as u64;
        let receipt_tokens = round_receipts
            .iter()
            .map(|receipt| receipt.input_tokens.saturating_add(receipt.output_tokens))
            .sum::<u64>();
        let receipt_cost = round_receipts
            .iter()
            .map(|receipt| receipt.cost_usd)
            .sum::<f64>();
        let repeated_round_tokens = round_receipts
            .iter()
            .filter(|receipt| !receipt.changed_from_previous)
            .map(|receipt| receipt.input_tokens.saturating_add(receipt.output_tokens))
            .sum::<u64>();
        let changed_tokens = round_receipts
            .iter()
            .filter(|receipt| receipt.changed_from_previous)
            .map(|receipt| receipt.input_tokens.saturating_add(receipt.output_tokens))
            .sum::<u64>();
        let tokens_per_changed_round =
            (changed_receipts > 0).then(|| changed_tokens as f64 / changed_receipts as f64);
        let plan_submitted_after_last_round = round_receipts
            .last()
            .is_some_and(|receipt| receipt.plan_submitted_after);
        let receipt_rounds = round_receipts.len() as u64;
        let repeated_proposal_rounds = receipt_rounds - changed_receipts;

        let mut usage_by_role = Vec::new();
        let mut deliberation_tokens = 0u64;
        let mut deliberation_cost = 0f64;
        let mut all_tokens = 0u64;
        for bucket in &usage.totals.by_role {
            let tokens = bucket.input_tokens.saturating_add(bucket.output_tokens);
            all_tokens = all_tokens.saturating_add(tokens);
            if bucket.key == "manager" || bucket.key == "scout" {
                deliberation_tokens = deliberation_tokens.saturating_add(tokens);
                deliberation_cost += bucket.cost_usd;
            }
            usage_by_role.push(RoleUsageInsight {
                role: bucket.key.clone(),
                calls: bucket.calls,
                input_tokens: bucket.input_tokens,
                output_tokens: bucket.output_tokens,
                cache_read_tokens: bucket.cache_read_tokens,
                cost_usd: bucket.cost_usd,
            });
        }

        let mut observations = Vec::new();
        if roundtable_total > 0 {
            observations.push(format!(
                "manager roundtable: {} events, {} rounds, {} managers",
                roundtable_total,
                rounds.len(),
                managers.len()
            ));
        } else {
            observations.push("no manager roundtable observed".into());
        }
        if scout_total > 0 {
            observations.push(format!("scout: {scout_total} completed run(s)"));
        }
        if progress.rounds.is_empty() {
            observations.push("no Manager progress rounds observed".into());
        } else {
            observations.push(format!(
                "progress: {} round(s), assessment={}",
                progress.rounds.len(),
                progress.assessment.status.as_str()
            ));
        }
        if plan_revised_after_deliberation {
            observations.push(
                "latest plan event is newer than the earliest deliberation event (temporal order only, not causal)".into(),
            );
        } else if earliest_deliberation.is_some() {
            observations.push("no plan event newer than deliberation was observed".into());
        }
        if !round_receipts.is_empty() {
            observations.push(format!(
                "round receipts: {} round(s), {} changed proposal set, {} repeated",
                round_receipts.len(),
                changed_receipts,
                round_receipts.len() as u64 - changed_receipts
            ));
            observations.push(format!(
                "roundtable round usage: {receipt_tokens} tokens, ${receipt_cost:.4}; repeated rounds used {repeated_round_tokens} tokens"
            ));
            if let Some(per_round) = tokens_per_changed_round {
                observations.push(format!(
                    "tokens per changed-proposal round: {per_round:.0} (descriptive, not causal)"
                ));
            }
            observations.push(if plan_submitted_after_last_round {
                "a plan event exists after the last recorded round (temporal only)".into()
            } else {
                "no plan event exists after the last recorded round".into()
            });
        } else if roundtable_total > 0 {
            observations.push("legacy roundtable events have no round receipts".into());
        }
        if deliberation_tokens > 0 {
            let share = if all_tokens > 0 {
                deliberation_tokens as f64 / all_tokens as f64
            } else {
                0.0
            };
            observations.push(format!(
                "Manager/Scout usage: {deliberation_tokens} tokens, ${deliberation_cost:.4}, {:.1}% of session tokens",
                share * 100.0
            ));
        } else {
            observations.push("no Manager/Scout usage recorded".into());
        }
        observations
            .push("advisory only: activity and cost, not a causal quality measurement".into());

        let team = self.team_insight(session_id, usage.totals.cost_usd).await?;
        if team.verifier_rejections > 0 || team.merge_conflicts > 0 {
            warnings.push(
                "team health flags describe recorded outcomes only; they do not block or approve work"
                    .into(),
            );
        }

        let deliberation = DeliberationInsight {
            roundtable_events: roundtable_total,
            roundtable_rounds: rounds.len() as u64,
            roundtable_managers: managers.len() as u64,
            progress_rounds: progress.rounds.len() as u64,
            progress_rounds_with_blockers: progress
                .rounds
                .iter()
                .filter(|round| !round.blockers.is_empty())
                .count() as u64,
            progress_rounds_with_in_loop: progress
                .rounds
                .iter()
                .filter(|round| !round.in_loop.is_empty())
                .count() as u64,
            progress_assessment: progress.assessment.status.as_str().to_string(),
            scout_completed: scout_total,
            plan_revisions: u64::from(plan_revision),
            plan_revised_after_deliberation,
            deliberation_tokens,
            deliberation_cost_usd: deliberation_cost,
            deliberation_token_share: if all_tokens > 0 {
                deliberation_tokens as f64 / all_tokens as f64
            } else {
                0.0
            },
            usage_by_role,
            round_receipts,
            receipt_rounds,
            rounds_with_new_proposals: changed_receipts,
            repeated_proposal_rounds,
            receipt_tokens,
            receipt_cost_usd: receipt_cost,
            repeated_round_tokens,
            tokens_per_changed_round,
            plan_submitted_after_last_round,
            observations,
        };
        let proposals = adaptation_proposals(&deliberation, &team);
        Ok(SessionInsightResult {
            schema: SESSION_INSIGHT_SCHEMA.to_string(),
            generated_at: vp_protocol::now_rfc3339(),
            session_id: session.id.clone(),
            project_id: session.project_id.clone(),
            advisory_only: true,
            event_count,
            tool_calls,
            deliberation,
            team,
            proposals,
            warnings,
        })
    }

    /// Read-only recipe candidates mined from `tool.started` event ordering.
    /// Tool names and argument key names only; inputs, paths, and content are
    /// never copied. Nothing is registered.
    pub async fn session_recipes(
        &self,
        session_id: &str,
        limit: Option<u32>,
        min_support: Option<u32>,
    ) -> Result<SessionRecipesResult> {
        let limit = limit.unwrap_or(RECIPE_DEFAULT_LIMIT).clamp(1, 50) as usize;
        let min_support = min_support
            .unwrap_or(RECIPE_DEFAULT_MIN_SUPPORT)
            .clamp(2, 10);
        let store = self.store.clone();
        let id = session_id.to_string();
        let session = tokio::task::spawn_blocking(move || store.get_session(&id))
            .await??
            .ok_or_else(|| anyhow!("session not found: {session_id}"))?;

        let (total, events) = self
            .recent_by_kind(&session.id, "tool.started", RECIPE_SCAN_LIMIT)
            .await?;
        let mut warnings = Vec::new();
        if total > u64::from(RECIPE_SCAN_LIMIT) {
            warnings.push("tool scan hit its bounded window; older calls were not examined".into());
        }
        let candidates = recipe_candidates(&events, min_support, limit);
        if candidates.is_empty() {
            warnings.push(format!(
                "no repeated non-control tool sequence met min_support={min_support}"
            ));
        }
        warnings.push(
            "candidates are proposals only; nothing was registered, and tool inputs/content are not copied"
                .into(),
        );

        Ok(SessionRecipesResult {
            schema: SESSION_RECIPE_SCHEMA.to_string(),
            generated_at: vp_protocol::now_rfc3339(),
            session_id: session.id,
            advisory_only: true,
            scanned_tool_calls: events.len() as u64,
            truncated: total > u64::from(RECIPE_SCAN_LIMIT),
            min_support,
            candidates,
            warnings,
        })
    }

    async fn recent_by_kind(
        &self,
        session_id: &str,
        kind: &str,
        limit: u32,
    ) -> Result<(u64, Vec<vp_protocol::types::Event>)> {
        let store = self.store.clone();
        let id = session_id.to_string();
        let kind = kind.to_string();
        let (count, mut events) = tokio::task::spawn_blocking(move || {
            Ok::<_, anyhow::Error>((
                store.event_count_by_kind(&id, &kind)?,
                store.list_recent_events_by_kind(&id, &kind, limit)?,
            ))
        })
        .await??;
        events.reverse();
        Ok((count, events))
    }

    async fn team_insight(&self, session_id: &str, total_cost_usd: f64) -> Result<TeamInsight> {
        let tasks = self
            .task_queue(None, Some(session_id.to_string()))
            .await?
            .tasks;
        let merge_queue = self.list_merge_queue(session_id).await?;
        let (verifier_total, verifier_events) = self
            .recent_by_kind(session_id, "agent.finished", VERIFIER_SCAN_LIMIT)
            .await?;

        let mut completed = 0u64;
        let mut failed = 0u64;
        let mut blocked = 0u64;
        let mut retries = 0u64;
        for task in &tasks {
            match task.status.as_str() {
                "completed" => completed = completed.saturating_add(1),
                "failed" | "interrupted" => failed = failed.saturating_add(1),
                "blocked" => blocked = blocked.saturating_add(1),
                _ => {}
            }
            retries = retries.saturating_add(u64::from(task.attempts.saturating_sub(1)));
        }

        let mut verifier_approvals = 0u64;
        let mut verifier_rejections = 0u64;
        for event in &verifier_events {
            if event.payload.get("agent_role").and_then(Value::as_str) != Some("verifier") {
                continue;
            }
            match event.payload.get("approved").and_then(Value::as_bool) {
                Some(true) => verifier_approvals = verifier_approvals.saturating_add(1),
                Some(false) => verifier_rejections = verifier_rejections.saturating_add(1),
                None => {}
            }
        }

        let mut merged = BTreeSet::new();
        let mut merge_conflicts = 0u64;
        for entry in &merge_queue {
            match entry.status.as_str() {
                "merged" => {
                    merged.insert(entry.task_id.clone().unwrap_or_else(|| entry.id.clone()));
                }
                "conflict" => merge_conflicts = merge_conflicts.saturating_add(1),
                _ => {}
            }
        }
        let merged_tasks = merged.len() as u64;
        let cost_per_merged_task = (merged_tasks > 0)
            .then(|| (total_cost_usd / merged_tasks as f64 * 10_000.0).round() / 10_000.0);

        let mut health_flags = Vec::new();
        if merged_tasks == 0 {
            health_flags.push("no merged tasks yet".into());
        }
        if failed > 0 {
            health_flags.push(format!("{failed} failed/interrupted task(s)"));
        }
        if blocked > 0 {
            health_flags.push(format!("{blocked} blocked task(s)"));
        }
        if retries > 0 {
            health_flags.push(format!("{retries} task retry slot(s) used"));
        }
        if verifier_rejections > 0 {
            health_flags.push(format!("{verifier_rejections} Verifier rejection(s)"));
        }
        if merge_conflicts > 0 {
            health_flags.push(format!("{merge_conflicts} merge conflict(s)"));
        }
        if verifier_total > u64::from(VERIFIER_SCAN_LIMIT) {
            health_flags.push("verifier scan window truncated".into());
        }
        if health_flags.is_empty() {
            health_flags.push("no negative health signals in the recorded window".into());
        }

        Ok(TeamInsight {
            merged_tasks,
            failed_tasks: failed,
            blocked_tasks: blocked,
            retries,
            verifier_approvals,
            verifier_rejections,
            merge_conflicts,
            cost_per_merged_task_usd: cost_per_merged_task,
            health_flags,
        })
    }
}

#[derive(Debug, Clone)]
struct ToolCall {
    name: String,
    seq: u64,
    role: String,
    argument_keys: BTreeSet<String>,
}

#[derive(Debug)]
struct RecipeAccumulator {
    tools: Vec<String>,
    support: u64,
    first_seq: u64,
    roles: BTreeSet<String>,
    step_keys: Vec<BTreeSet<String>>,
}

pub(crate) fn is_control_tool(name: &str) -> bool {
    CONTROL_TOOLS.contains(&name)
}

/// Pure candidate extraction over chronological `tool.started` events.
pub(crate) fn recipe_candidates(
    events: &[vp_protocol::types::Event],
    min_support: u32,
    limit: usize,
) -> Vec<RecipeCandidate> {
    let mut calls = Vec::new();
    for event in events {
        let Some(name) = event.payload.get("name").and_then(Value::as_str) else {
            continue;
        };
        if name.trim().is_empty() || is_control_tool(name) {
            continue;
        }
        let role = event
            .payload
            .get("agent_role")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let mut argument_keys = BTreeSet::new();
        if let Some(input) = event.payload.get("input").and_then(Value::as_object) {
            for key in input.keys().take(RECIPE_MAX_ARGUMENT_KEYS) {
                argument_keys.insert(key.clone());
            }
        }
        calls.push(ToolCall {
            name: name.to_string(),
            seq: event.seq,
            role,
            argument_keys,
        });
    }
    // Consecutive duplicates are usually polling/re-reading, not a recipe.
    let mut collapsed: Vec<ToolCall> = Vec::new();
    for call in calls {
        if collapsed
            .last()
            .is_some_and(|previous| previous.name == call.name)
        {
            continue;
        }
        collapsed.push(call);
    }

    let mut accumulators: BTreeMap<String, RecipeAccumulator> = BTreeMap::new();
    for step_count in 2..=RECIPE_MAX_STEPS.min(collapsed.len()) {
        for window in collapsed.windows(step_count) {
            let key = window
                .iter()
                .map(|call| call.name.as_str())
                .collect::<Vec<_>>()
                .join("\u{1f}");
            let entry = accumulators
                .entry(key)
                .or_insert_with(|| RecipeAccumulator {
                    tools: window.iter().map(|call| call.name.clone()).collect(),
                    support: 0,
                    first_seq: window[0].seq,
                    roles: BTreeSet::new(),
                    step_keys: vec![BTreeSet::new(); step_count],
                });
            entry.support = entry.support.saturating_add(1);
            entry.first_seq = entry.first_seq.min(window[0].seq);
            for (index, call) in window.iter().enumerate() {
                entry.roles.insert(call.role.clone());
                for key in &call.argument_keys {
                    if entry.step_keys[index].len() < RECIPE_MAX_ARGUMENT_KEYS {
                        entry.step_keys[index].insert(key.clone());
                    }
                }
            }
        }
    }

    let mut candidates = accumulators
        .into_values()
        .filter(|candidate| candidate.support >= u64::from(min_support))
        .map(|candidate| RecipeCandidate {
            score: (candidate.tools.len().saturating_sub(1) as f64) * candidate.support as f64,
            tools: candidate.tools.clone(),
            steps: candidate
                .tools
                .iter()
                .zip(candidate.step_keys.iter())
                .map(|(tool, keys)| RecipeStep {
                    tool: tool.clone(),
                    argument_keys: keys.iter().cloned().collect(),
                })
                .collect(),
            support: candidate.support,
            roles: candidate.roles.into_iter().collect(),
            first_seq: candidate.first_seq,
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| {
        right
            .score
            .partial_cmp(&left.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| right.support.cmp(&left.support))
            .then_with(|| left.tools.cmp(&right.tools))
            .then_with(|| left.first_seq.cmp(&right.first_seq))
    });
    candidates.truncate(limit);
    candidates
}

fn adaptation_proposals(
    deliberation: &DeliberationInsight,
    team: &TeamInsight,
) -> Vec<AdaptationProposal> {
    let mut proposals = Vec::new();
    if deliberation.repeated_proposal_rounds > 0 {
        proposals.push(proposal(
            "deliberation.repeated_round",
            "deliberation",
            "Stop roundtables when proposals repeat",
            format!(
                "{} round(s) repeated the previous proposal set while consuming {} tokens.",
                deliberation.repeated_proposal_rounds, deliberation.repeated_round_tokens
            ),
            vec![
                format!("receipt_rounds={}", deliberation.receipt_rounds),
                format!(
                    "repeated_proposal_rounds={}",
                    deliberation.repeated_proposal_rounds
                ),
                format!(
                    "repeated_round_tokens={}",
                    deliberation.repeated_round_tokens
                ),
            ],
            "low",
        ));
    }
    if deliberation.receipt_rounds > 0
        && !deliberation.plan_submitted_after_last_round
        && deliberation.plan_revisions > 0
    {
        proposals.push(proposal(
            "deliberation.plan_decision",
            "deliberation",
            "Record a plan decision after the final round",
            "A plan exists, but no plan event is newer than the last recorded roundtable round."
                .to_string(),
            vec![
                format!("receipt_rounds={}", deliberation.receipt_rounds),
                format!("plan_revisions={}", deliberation.plan_revisions),
                "plan_submitted_after_last_round=false".to_string(),
            ],
            "low",
        ));
    }
    if deliberation.receipt_tokens > 0 && deliberation.deliberation_token_share > 0.25 {
        proposals.push(proposal(
            "deliberation.spend_share",
            "deliberation",
            "Review deliberation spend",
            format!(
                "Manager/Scout usage is {:.1}% of session tokens; use Scout or fewer rounds if the plan is already stable.",
                deliberation.deliberation_token_share * 100.0
            ),
            vec![
                format!("deliberation_tokens={}", deliberation.deliberation_tokens),
                format!(
                    "receipt_tokens={}",
                    deliberation.receipt_tokens
                ),
                format!(
                    "deliberation_token_share={:.4}",
                    deliberation.deliberation_token_share
                ),
            ],
            "medium",
        ));
    }
    if team.verifier_rejections > 0 {
        proposals.push(proposal(
            "verification.rejections",
            "verification",
            "Tighten acceptance criteria before the next Verifier run",
            format!(
                "{} Verifier rejection(s) were recorded in the bounded window.",
                team.verifier_rejections
            ),
            vec![
                format!("verifier_rejections={}", team.verifier_rejections),
                format!("merged_tasks={}", team.merged_tasks),
            ],
            "medium",
        ));
    }
    if team.merge_conflicts > 0 {
        proposals.push(proposal(
            "workflow.merge_conflicts",
            "workflow",
            "Partition write scopes or serialize conflicting tasks",
            format!(
                "{} merge conflict(s) were recorded; parallel writers may share mutable paths.",
                team.merge_conflicts
            ),
            vec![format!("merge_conflicts={}", team.merge_conflicts)],
            "medium",
        ));
    }
    if team.blocked_tasks > 0 {
        proposals.push(proposal(
            "workflow.blocked_tasks",
            "workflow",
            "Resolve blocked tasks before adding capacity",
            format!(
                "{} task(s) are blocked; more Workers do not remove the blocker.",
                team.blocked_tasks
            ),
            vec![format!("blocked_tasks={}", team.blocked_tasks)],
            "medium",
        ));
    }
    if team.merged_tasks == 0 {
        proposals.push(proposal(
            "team.no_merge_evidence",
            "team",
            "Do not optimize team composition without merged outcomes",
            "No merged task is recorded, so team changes would lack outcome evidence.".to_string(),
            vec![
                format!("merged_tasks={}", team.merged_tasks),
                format!("failed_tasks={}", team.failed_tasks),
            ],
            "low",
        ));
    }
    proposals.truncate(8);
    proposals
}

fn proposal(
    id: &str,
    kind: &str,
    title: &str,
    rationale: String,
    evidence: Vec<String>,
    risk: &str,
) -> AdaptationProposal {
    AdaptationProposal {
        id: id.to_string(),
        kind: kind.to_string(),
        title: title.to_string(),
        rationale,
        evidence,
        risk: risk.to_string(),
        auto_applicable: false,
        requires_operator_approval: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn tool_event(seq: u64, name: &str, role: &str, keys: &[&str]) -> vp_protocol::types::Event {
        let mut input = serde_json::Map::new();
        for key in keys {
            input.insert((*key).to_string(), json!("REDACTED_VALUE"));
        }
        vp_protocol::types::Event {
            session_id: "ses-test".into(),
            seq,
            kind: "tool.started".into(),
            payload: json!({
                "name": name,
                "agent_role": role,
                "input": input,
            }),
            created_at: "2026-12-06T00:00:00Z".into(),
        }
    }

    #[test]
    fn recipe_candidates_exclude_control_tools_and_copy_only_argument_keys() {
        let events = vec![
            tool_event(1, "read_file", "worker", &["path"]),
            tool_event(2, "edit_file", "worker", &["path", "content"]),
            tool_event(3, "run_project_task", "worker", &["command"]),
            tool_event(4, "delegate", "worker", &["title"]),
            tool_event(5, "read_file", "worker", &["path"]),
            tool_event(6, "edit_file", "worker", &["path", "content"]),
            tool_event(7, "run_project_task", "worker", &["command"]),
        ];
        let candidates = recipe_candidates(&events, 2, 10);
        let top = candidates.first().expect("top candidate");
        assert_eq!(
            top.tools,
            vec!["read_file", "edit_file", "run_project_task"]
        );
        assert_eq!(top.support, 2);
        assert_eq!(top.score, 4.0);
        assert!(top.roles.iter().any(|role| role == "worker"));
        assert!(top.steps[0].argument_keys.iter().any(|key| key == "path"));
        assert!(
            candidates
                .iter()
                .all(|candidate| !candidate.tools.contains(&"delegate".to_string()))
        );
        let serialized = serde_json::to_string(&candidates).unwrap();
        assert!(!serialized.contains("REDACTED_VALUE"));
    }

    #[test]
    fn recipe_candidates_collapse_consecutive_duplicates() {
        let events = vec![
            tool_event(1, "read_file", "worker", &["path"]),
            tool_event(2, "read_file", "worker", &["path"]),
            tool_event(3, "read_file", "worker", &["path"]),
            tool_event(4, "edit_file", "worker", &["path"]),
        ];
        assert!(recipe_candidates(&events, 2, 10).is_empty());
    }

    #[tokio::test]
    async fn session_insight_and_recipes_are_read_only_and_bounded() {
        let dir = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        for args in [
            vec!["init", "-b", "main"],
            vec!["add", "."],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-m",
                "init",
            ],
        ] {
            let status = std::process::Command::new("git")
                .args(&args)
                .current_dir(repo.path())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
            if args[0] == "init" {
                std::fs::write(repo.path().join("README.md"), "insight test\n").unwrap();
            }
        }
        let store = vp_store::Store::open(dir.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("insight"))
            .unwrap();
        let engine = Engine::new(store.clone());
        let session = engine
            .create_session(project.id.clone(), "insight".into(), None)
            .await
            .unwrap();

        engine
            .append_event(
                &session.id,
                "manager.roundtable",
                json!({"round": 1, "title": "Alpha", "position": "plan A"}),
            )
            .await
            .unwrap();
        engine
            .append_event(
                &session.id,
                "manager.roundtable",
                json!({"round": 2, "title": "Beta", "position": "plan B"}),
            )
            .await
            .unwrap();
        engine
            .append_event(&session.id, "scout.completed", json!({"status": "done"}))
            .await
            .unwrap();
        engine
            .append_event(
                &session.id,
                "manager.roundtable.round",
                json!({
                    "round": 1,
                    "managers": 2,
                    "position_chars": 100,
                    "proposal_set_hash": "a".repeat(64),
                    "changed_from_previous": true,
                    "plan_revision": 0,
                    "started_at": "2026-12-06T00:00:00Z",
                    "finished_at": "2026-12-06T00:00:01Z",
                    "usage": {
                        "calls": 2,
                        "input_tokens": 30,
                        "output_tokens": 20,
                        "cache_read_tokens": 10,
                        "cost_usd": 0.05
                    }
                }),
            )
            .await
            .unwrap();
        engine
            .append_event(
                &session.id,
                "manager.roundtable.round",
                json!({
                    "round": 2,
                    "managers": 2,
                    "position_chars": 90,
                    "proposal_set_hash": "a".repeat(64),
                    "changed_from_previous": false,
                    "plan_revision": 0,
                    "started_at": "2026-12-06T00:00:02Z",
                    "finished_at": "2026-12-06T00:00:03Z",
                    "usage": {
                        "calls": 2,
                        "input_tokens": 10,
                        "output_tokens": 5,
                        "cache_read_tokens": 4,
                        "cost_usd": 0.02
                    }
                }),
            )
            .await
            .unwrap();
        engine
            .append_event(&session.id, "team_plan.submitted", json!({"revision": 1}))
            .await
            .unwrap();
        engine
            .record_progress_round(
                &session.id,
                vp_protocol::progress::ProgressRound {
                    round_id: "r1".into(),
                    blockers: vec!["missing fixture".into()],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        engine
            .record_agent_usage(
                &session.id,
                "mgr-1",
                "Manager",
                "manager",
                None,
                None,
                "test-model",
                100,
                50,
                false,
                0.1,
            )
            .await
            .unwrap();
        engine
            .record_agent_usage(
                &session.id,
                "scout-1",
                "Scout",
                "scout",
                None,
                None,
                "test-model",
                200,
                100,
                false,
                0.2,
            )
            .await
            .unwrap();
        engine
            .record_agent_usage(
                &session.id,
                "worker-1",
                "Worker",
                "worker",
                None,
                None,
                "test-model",
                1000,
                500,
                false,
                1.0,
            )
            .await
            .unwrap();
        engine
            .append_event(
                &session.id,
                "agent.finished",
                json!({"agent_role": "verifier", "approved": true}),
            )
            .await
            .unwrap();
        engine
            .append_event(
                &session.id,
                "agent.finished",
                json!({"agent_role": "verifier", "approved": false}),
            )
            .await
            .unwrap();
        for (seq, name) in [
            (100, "read_file"),
            (101, "edit_file"),
            (102, "run_project_task"),
            (103, "read_file"),
            (104, "edit_file"),
            (105, "run_project_task"),
        ] {
            engine
                .append_event(
                    &session.id,
                    "tool.started",
                    json!({
                        "name": name,
                        "agent_role": "worker",
                        "input": {"path": "secret-value"},
                    }),
                )
                .await
                .unwrap();
            let _ = seq;
        }

        let before = store.event_count(&session.id).unwrap();
        let insight = engine.session_insight(&session.id).await.unwrap();
        let recipes = engine
            .session_recipes(&session.id, Some(10), Some(2))
            .await
            .unwrap();
        let after = store.event_count(&session.id).unwrap();
        assert_eq!(before, after, "insight and recipes must not append events");

        assert_eq!(insight.schema, SESSION_INSIGHT_SCHEMA);
        assert!(insight.advisory_only);
        assert_eq!(insight.deliberation.roundtable_events, 2);
        assert_eq!(insight.deliberation.roundtable_rounds, 2);
        assert_eq!(insight.deliberation.roundtable_managers, 2);
        assert_eq!(insight.deliberation.scout_completed, 1);
        assert_eq!(insight.deliberation.progress_rounds, 1);
        assert_eq!(insight.deliberation.progress_rounds_with_blockers, 1);
        assert!(insight.deliberation.plan_revised_after_deliberation);
        assert_eq!(insight.deliberation.receipt_rounds, 2);
        assert_eq!(insight.deliberation.rounds_with_new_proposals, 1);
        assert_eq!(insight.deliberation.repeated_proposal_rounds, 1);
        assert_eq!(insight.deliberation.receipt_tokens, 65);
        assert!((insight.deliberation.receipt_cost_usd - 0.07).abs() < 1e-9);
        assert_eq!(insight.deliberation.repeated_round_tokens, 15);
        assert_eq!(insight.deliberation.tokens_per_changed_round, Some(50.0));
        assert!(insight.deliberation.plan_submitted_after_last_round);
        assert_eq!(insight.deliberation.round_receipts.len(), 2);
        assert_eq!(
            insight.deliberation.round_receipts[1].proposal_set_hash,
            "a".repeat(64)
        );
        assert!(
            insight
                .deliberation
                .round_receipts
                .iter()
                .all(|receipt| receipt.plan_submitted_after)
        );
        assert_eq!(insight.deliberation.deliberation_tokens, 450);
        assert!((insight.deliberation.deliberation_cost_usd - 0.3).abs() < 1e-9);
        assert_eq!(insight.team.verifier_approvals, 1);
        assert_eq!(insight.team.verifier_rejections, 1);
        assert_eq!(insight.team.merged_tasks, 0);
        assert!(
            insight
                .team
                .health_flags
                .iter()
                .any(|flag| flag.contains("no merged tasks"))
        );
        assert!(
            insight
                .proposals
                .iter()
                .any(|proposal| proposal.id == "deliberation.repeated_round")
        );
        assert!(
            insight
                .proposals
                .iter()
                .any(|proposal| proposal.id == "verification.rejections")
        );
        assert!(
            insight
                .proposals
                .iter()
                .any(|proposal| proposal.id == "team.no_merge_evidence")
        );
        assert!(insight.proposals.len() <= 8);
        assert!(insight.proposals.iter().all(|proposal| {
            !proposal.auto_applicable
                && proposal.requires_operator_approval
                && !proposal.evidence.is_empty()
        }));

        assert_eq!(recipes.schema, SESSION_RECIPE_SCHEMA);
        assert!(recipes.advisory_only);
        assert_eq!(recipes.min_support, 2);
        let top = recipes.candidates.first().expect("recipe candidate");
        assert_eq!(top.support, 2);
        let serialized = serde_json::to_string(&recipes).unwrap();
        assert!(!serialized.contains("secret-value"));
    }
}
