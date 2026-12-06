//! Read-only session insight ledger: deliberation/team health and recipe
//! candidates mined from existing tool events.
//!
//! Both surfaces are advisory. They append no events, change no policy, and
//! never include prompt text, tool inputs, file content, or secrets.

use serde::{Deserialize, Serialize};

pub const SESSION_INSIGHT_SCHEMA: &str = "verlinpark.session_insight/v1";
pub const SESSION_RECIPE_SCHEMA: &str = "verlinpark.session_recipes/v1";

fn default_advisory_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct SessionInsightParams {
    pub session_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SessionRecipesParams {
    pub session_id: String,
    /// Candidate cap, clamped to 1..=50. Default 20.
    #[serde(default)]
    pub limit: Option<u32>,
    /// Minimum occurrences of one tool sequence, clamped to 2..=10.
    #[serde(default)]
    pub min_support: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RoleUsageInsight {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub calls: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cost_usd: f64,
}

/// One bounded roundtable round receipt. Hashes cover proposal text; raw
/// positions stay in the `manager.roundtable` events, not this ledger.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RoundReceiptInsight {
    #[serde(default)]
    pub round: u64,
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub managers: u64,
    #[serde(default)]
    pub position_chars: u64,
    #[serde(default)]
    pub proposal_set_hash: String,
    /// True for round 1 and for any later round whose proposal set differs
    /// from the previous round.
    #[serde(default)]
    pub changed_from_previous: bool,
    #[serde(default)]
    pub plan_revision: u64,
    #[serde(default)]
    pub calls: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cost_usd: f64,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub finished_at: Option<String>,
    /// Derived by `session.insight`: a plan event exists after this receipt.
    /// Temporal ordering only, not proof this round's proposal was adopted.
    #[serde(default)]
    pub plan_submitted_after: bool,
}

/// Deliberation/research activity. Counts show that rounds happened; they do
/// not prove those rounds improved the outcome.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeliberationInsight {
    #[serde(default)]
    pub roundtable_events: u64,
    #[serde(default)]
    pub roundtable_rounds: u64,
    #[serde(default)]
    pub roundtable_managers: u64,
    #[serde(default)]
    pub progress_rounds: u64,
    #[serde(default)]
    pub progress_rounds_with_blockers: u64,
    #[serde(default)]
    pub progress_rounds_with_in_loop: u64,
    /// Latest deterministic progress assessment (`progressing`, `in_loop`,
    /// `stalled`, `blocked`, `completed`, `insufficient_evidence`).
    #[serde(default)]
    pub progress_assessment: String,
    #[serde(default)]
    pub scout_completed: u64,
    #[serde(default)]
    pub plan_revisions: u64,
    /// True when the latest plan revision is newer than the earliest observed
    /// deliberation event. Temporal ordering only, never a causal claim.
    #[serde(default)]
    pub plan_revised_after_deliberation: bool,
    /// Usage for Manager and Scout roles only; the Leader's overall planning
    /// cost is shown in `usage_by_role` but not counted as deliberation.
    #[serde(default)]
    pub deliberation_tokens: u64,
    #[serde(default)]
    pub deliberation_cost_usd: f64,
    /// Deliberation tokens divided by all role input+output tokens.
    #[serde(default)]
    pub deliberation_token_share: f64,
    #[serde(default)]
    pub usage_by_role: Vec<RoleUsageInsight>,
    #[serde(default)]
    pub round_receipts: Vec<RoundReceiptInsight>,
    #[serde(default)]
    pub receipt_rounds: u64,
    #[serde(default)]
    pub rounds_with_new_proposals: u64,
    #[serde(default)]
    pub repeated_proposal_rounds: u64,
    #[serde(default)]
    pub receipt_tokens: u64,
    #[serde(default)]
    pub receipt_cost_usd: f64,
    /// Tokens spent on rounds whose proposal set repeated the previous round.
    /// A potential-waste proxy, not proof the round was useless.
    #[serde(default)]
    pub repeated_round_tokens: u64,
    /// Receipt tokens divided by changed-proposal rounds.
    #[serde(default)]
    pub tokens_per_changed_round: Option<f64>,
    #[serde(default)]
    pub plan_submitted_after_last_round: bool,
    #[serde(default)]
    pub observations: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TeamInsight {
    #[serde(default)]
    pub merged_tasks: u64,
    #[serde(default)]
    pub failed_tasks: u64,
    #[serde(default)]
    pub blocked_tasks: u64,
    #[serde(default)]
    pub retries: u64,
    #[serde(default)]
    pub verifier_approvals: u64,
    #[serde(default)]
    pub verifier_rejections: u64,
    #[serde(default)]
    pub merge_conflicts: u64,
    /// Total session usage cost divided by merged tasks, when any task merged.
    #[serde(default)]
    pub cost_per_merged_task_usd: Option<f64>,
    #[serde(default)]
    pub health_flags: Vec<String>,
}

/// One deterministic, advisory adaptation proposal derived from the ledger.
/// No proposal is executed; every row requires operator review.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AdaptationProposal {
    /// Stable rule code, e.g. `deliberation.repeated_round`.
    #[serde(default)]
    pub id: String,
    /// `deliberation`, `verification`, `workflow`, or `team`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub rationale: String,
    #[serde(default)]
    pub evidence: Vec<String>,
    /// `low`, `medium`, or `high`.
    #[serde(default)]
    pub risk: String,
    /// Always false in v1. Kept explicit so a client cannot assume automation.
    #[serde(default)]
    pub auto_applicable: bool,
    /// Always true. Policy/team/tool changes need an operator decision.
    #[serde(default)]
    pub requires_operator_approval: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionInsightResult {
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub project_id: String,
    /// Always true. These are derived observations, not policy or approval.
    #[serde(default = "default_advisory_true")]
    pub advisory_only: bool,
    #[serde(default)]
    pub event_count: u64,
    #[serde(default)]
    pub tool_calls: u64,
    #[serde(default)]
    pub deliberation: DeliberationInsight,
    #[serde(default)]
    pub team: TeamInsight,
    #[serde(default)]
    pub proposals: Vec<AdaptationProposal>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeStep {
    #[serde(default)]
    pub tool: String,
    /// Observed argument key names only; values and content are never copied.
    #[serde(default)]
    pub argument_keys: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RecipeCandidate {
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub steps: Vec<RecipeStep>,
    #[serde(default)]
    pub support: u64,
    /// `(steps - 1) * support`. A ranking hint, not an expected saving.
    #[serde(default)]
    pub score: f64,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub first_seq: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionRecipesResult {
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub session_id: String,
    /// Always true. Candidates are proposals only; nothing is registered.
    #[serde(default = "default_advisory_true")]
    pub advisory_only: bool,
    #[serde(default)]
    pub scanned_tool_calls: u64,
    /// The bounded scan hit its limit; older calls were not examined.
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub min_support: u32,
    #[serde(default)]
    pub candidates: Vec<RecipeCandidate>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn insight_and_recipe_results_decode_with_fail_safe_defaults() {
        let insight: SessionInsightResult = serde_json::from_value(json!({
            "session_id": "ses-1"
        }))
        .unwrap();
        assert!(insight.advisory_only);
        assert!(insight.proposals.is_empty());
        assert_eq!(insight.deliberation.roundtable_events, 0);
        assert_eq!(insight.team.merged_tasks, 0);

        let recipes: SessionRecipesResult = serde_json::from_value(json!({
            "session_id": "ses-1"
        }))
        .unwrap();
        assert!(recipes.advisory_only);
        assert!(recipes.candidates.is_empty());
        assert_eq!(recipes.min_support, 0);
    }

    #[test]
    fn round_receipt_round_trips() {
        let receipt = RoundReceiptInsight {
            round: 2,
            seq: 17,
            managers: 2,
            position_chars: 120,
            proposal_set_hash: "a".repeat(64),
            changed_from_previous: true,
            plan_revision: 1,
            calls: 2,
            input_tokens: 30,
            output_tokens: 20,
            cache_read_tokens: 10,
            cost_usd: 0.05,
            started_at: Some("2026-12-06T00:00:00Z".into()),
            finished_at: Some("2026-12-06T00:00:01Z".into()),
            plan_submitted_after: true,
        };
        let value = serde_json::to_value(&receipt).unwrap();
        let decoded: RoundReceiptInsight = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, receipt);
    }

    #[test]
    fn recipe_candidate_round_trips_without_input_values() {
        let result = SessionRecipesResult {
            schema: SESSION_RECIPE_SCHEMA.into(),
            generated_at: "2026-12-06T00:00:00Z".into(),
            session_id: "ses-1".into(),
            advisory_only: true,
            scanned_tool_calls: 6,
            truncated: false,
            min_support: 2,
            candidates: vec![RecipeCandidate {
                tools: vec!["read_file".into(), "edit_file".into()],
                steps: vec![
                    RecipeStep {
                        tool: "read_file".into(),
                        argument_keys: vec!["path".into()],
                    },
                    RecipeStep {
                        tool: "edit_file".into(),
                        argument_keys: vec!["content".into(), "path".into()],
                    },
                ],
                support: 3,
                score: 3.0,
                roles: vec!["worker".into()],
                first_seq: 4,
            }],
            warnings: vec!["proposals only".into()],
        };
        let value = serde_json::to_value(&result).unwrap();
        let decoded: SessionRecipesResult = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, result);
        let serialized = serde_json::to_string(&decoded).unwrap();
        assert!(!serialized.contains("content_value"));
    }
}
