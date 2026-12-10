//! Read-only session review packet wire types.
//!
//! A review packet is a bounded, freshly composed summary of evidence that
//! already exists in the session's projections and event stream. It is
//! explicitly **not** an approval record, a Verifier verdict, a merge decision,
//! or shipping authorization. Every section is optional and carries its own
//! `status` (`ok`, `partial`, `unavailable`, or `error`) so one unavailable
//! source never fails the whole packet.
//!
//! The packet never includes prompts, tool arguments, file contents, secrets,
//! or provider keys. The only opt-in content field is the bounded diff patch,
//! which is generated from the session worktree and capped by
//! [`SessionReviewParams::max_patch_bytes`].

use serde::{Deserialize, Serialize};

use crate::diagnosis::{AttributionAgent, AttributionFinding, CascadeStep, DiagnosisTarget};
use crate::runtime::CompatibilityChange;
use crate::types::{EffectCounts, IntentDecisionRecord};

/// Stable schema marker for the review packet.
pub const SESSION_REVIEW_SCHEMA: &str = "verlinpark.session_review/v1";

/// The packet describes evidence only. This value is not configurable.
pub const SESSION_REVIEW_AUTHORITY: &str = "read_only_evidence";

/// Fixed list of decisions this packet never authorizes.
pub const SESSION_REVIEW_NOT_AUTHORITY_FOR: [&str; 4] =
    ["approval", "verifier_verdict", "merge", "shipping"];

/// Default opt-in patch excerpt size.
pub const REVIEW_DEFAULT_MAX_PATCH_BYTES: u32 = 16_384;
/// Hard cap on one patch excerpt.
pub const REVIEW_MAX_PATCH_BYTES: u32 = 65_536;
/// Default diagnosis event window.
pub const REVIEW_DEFAULT_DIAGNOSIS_LIMIT: u32 = 5_000;
/// Minimum accepted diagnosis event window.
pub const REVIEW_MIN_DIAGNOSIS_LIMIT: u32 = 500;
/// Maximum accepted diagnosis event window.
pub const REVIEW_MAX_DIAGNOSIS_LIMIT: u32 = 20_000;
/// Hard cap on the generated Markdown, in bytes.
pub const REVIEW_MAX_MARKDOWN_BYTES: usize = 256 * 1024;

/// Section status values. Unknown future values decode as strings in clients.
pub mod section_status {
    pub const OK: &str = "ok";
    pub const PARTIAL: &str = "partial";
    pub const UNAVAILABLE: &str = "unavailable";
    pub const ERROR: &str = "error";
}

fn default_unavailable_status() -> String {
    section_status::UNAVAILABLE.to_string()
}

fn default_snapshot_section() -> ReviewSnapshotSection {
    ReviewSnapshotSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_summary_section() -> ReviewSummarySection {
    ReviewSummarySection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_diff_section() -> ReviewDiffSection {
    ReviewDiffSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_tests_section() -> ReviewTestsSection {
    ReviewTestsSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_verifier_section() -> ReviewVerifierSection {
    ReviewVerifierSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_merge_section() -> ReviewMergeSection {
    ReviewMergeSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_effects_section() -> ReviewEffectsSection {
    ReviewEffectsSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_diagnosis_section() -> ReviewDiagnosisSection {
    ReviewDiagnosisSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_attention_section() -> ReviewAttentionSection {
    ReviewAttentionSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_contract_section() -> ReviewContractSection {
    ReviewContractSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_compatibility_section() -> ReviewCompatibilitySection {
    ReviewCompatibilitySection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_budget_section() -> ReviewBudgetSection {
    ReviewBudgetSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_usage_section() -> ReviewUsageSection {
    ReviewUsageSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_cache_section() -> ReviewCacheSection {
    ReviewCacheSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_citations_section() -> ReviewCitationsSection {
    ReviewCitationsSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_warnings_section() -> ReviewWarningsSection {
    ReviewWarningsSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_tasks_section() -> ReviewTasksSection {
    ReviewTasksSection {
        status: default_unavailable_status(),
        ..Default::default()
    }
}

fn default_max_patch_bytes() -> u32 {
    REVIEW_DEFAULT_MAX_PATCH_BYTES
}

fn default_diagnosis_limit() -> u32 {
    REVIEW_DEFAULT_DIAGNOSIS_LIMIT
}

fn default_authority() -> String {
    SESSION_REVIEW_AUTHORITY.to_string()
}

fn default_not_authority_for() -> Vec<String> {
    SESSION_REVIEW_NOT_AUTHORITY_FOR
        .iter()
        .map(|value| (*value).to_string())
        .collect()
}

fn default_schema() -> String {
    SESSION_REVIEW_SCHEMA.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionReviewParams {
    pub session_id: String,
    /// Include a bounded diff patch excerpt. The stat and file list are always
    /// included; the patch body is opt-in because it can contain secrets.
    #[serde(default)]
    pub include_patch: bool,
    /// Patch excerpt cap. Defaults to 16 KiB and is clamped to
    /// `1..=65_536` by the engine.
    #[serde(default = "default_max_patch_bytes")]
    pub max_patch_bytes: u32,
    /// Diagnosis event window. Defaults to 5,000 and is clamped to
    /// `500..=20_000` by the engine.
    #[serde(default = "default_diagnosis_limit")]
    pub diagnosis_limit: u32,
}

impl Default for SessionReviewParams {
    fn default() -> Self {
        Self {
            session_id: String::new(),
            include_patch: false,
            max_patch_bytes: REVIEW_DEFAULT_MAX_PATCH_BYTES,
            diagnosis_limit: REVIEW_DEFAULT_DIAGNOSIS_LIMIT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionReviewResult {
    pub review: SessionReview,
    /// Bounded Markdown rendering of the same packet.
    pub markdown: String,
}

/// One bounded file row from the diff.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewDiffFile {
    /// `modified`, `added`, `deleted`, `renamed`, `untracked`, or `unknown`.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub additions: Option<u64>,
    #[serde(default)]
    pub deletions: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReviewSnapshotSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub session_status: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub base_commit: Option<String>,
    #[serde(default)]
    pub worktree_head: Option<String>,
    #[serde(default)]
    pub actual_branch: Option<String>,
    #[serde(default)]
    pub dirty: bool,
    #[serde(default)]
    pub worktree_present: bool,
    #[serde(default)]
    pub imported: bool,
    #[serde(default)]
    pub prompt_layout: u32,
    #[serde(default)]
    pub plan_revision: u32,
    #[serde(default)]
    pub task_total: u32,
    #[serde(default)]
    pub task_completed: u32,
    #[serde(default)]
    pub task_failed: u32,
    #[serde(default)]
    pub task_blocked: u32,
    #[serde(default)]
    pub event_count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReviewSummarySection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    /// Existing derived readiness label. It is descriptive evidence, not a
    /// merge or shipping decision.
    #[serde(default)]
    pub readiness_level: String,
    #[serde(default)]
    pub headline: String,
    #[serde(default)]
    pub latest_commit: Option<String>,
    #[serde(default)]
    pub latest_test: Option<String>,
    #[serde(default)]
    pub latest_test_passed: Option<bool>,
    /// Existing Verifier evidence label, not an approval authority.
    #[serde(default)]
    pub verifier_label: Option<String>,
    /// Existing merge evidence label, not an Integrator decision.
    #[serde(default)]
    pub merge_label: Option<String>,
    #[serde(default)]
    pub changed_paths: Vec<String>,
    #[serde(default)]
    pub remaining_work: Vec<String>,
    #[serde(default)]
    pub blockers: Vec<String>,
    #[serde(default)]
    pub pending_approvals: u32,
    #[serde(default)]
    pub open_gates: u32,
    #[serde(default)]
    pub unresolved_effects: u64,
    #[serde(default)]
    pub verifier_rejections: u32,
    #[serde(default)]
    pub merge_conflicts: u32,
    #[serde(default)]
    pub diagnosis_reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReviewDiffSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub worktree: Option<String>,
    #[serde(default)]
    pub base_commit: Option<String>,
    #[serde(default)]
    pub head_commit: Option<String>,
    #[serde(default)]
    pub stat: String,
    #[serde(default)]
    pub files: Vec<ReviewDiffFile>,
    #[serde(default)]
    pub file_count: u32,
    #[serde(default)]
    pub files_truncated: bool,
    #[serde(default)]
    pub untracked_count: u32,
    #[serde(default)]
    pub patch_included: bool,
    #[serde(default)]
    pub patch: Option<String>,
    #[serde(default)]
    pub patch_bytes: u64,
    #[serde(default)]
    pub patch_limit_bytes: u32,
    #[serde(default)]
    pub patch_truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewTestEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub status: String,
    /// The stored test command, bounded by the engine.
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub expires_at: String,
    #[serde(default)]
    pub expired: bool,
    /// True when the row expired or predates the latest commit.
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub exit_code: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewTestsSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub entries: Vec<ReviewTestEntry>,
    #[serde(default)]
    pub count: u32,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub latest_test: Option<String>,
    #[serde(default)]
    pub latest_test_passed: Option<bool>,
    #[serde(default)]
    pub latest_commit: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewVerifierVerdict {
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub at: String,
    /// Quoted evidence from the Verifier event. Never an approval authority.
    #[serde(default)]
    pub approved: bool,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub agent_name: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub remote_host: Option<String>,
    #[serde(default)]
    pub environment_caveat: Option<String>,
    /// True when the verdict predates the latest commit.
    #[serde(default)]
    pub stale: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewVerifierSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub verdicts: Vec<ReviewVerifierVerdict>,
    #[serde(default)]
    pub count: u32,
    #[serde(default)]
    pub approvals: u32,
    #[serde(default)]
    pub rejections: u32,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub scanned_events: u64,
    #[serde(default)]
    pub window_limit: u32,
    /// Fixed evidence note. It never claims the Verifier approved a merge.
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewMergeEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub attempt: u32,
    #[serde(default)]
    pub commit: String,
    #[serde(default)]
    pub base_commit: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub remote_host: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewMergeSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub entries: Vec<ReviewMergeEntry>,
    #[serde(default)]
    pub count: u32,
    #[serde(default)]
    pub total: u32,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub latest_status: Option<String>,
    #[serde(default)]
    pub latest_detail: Option<String>,
    #[serde(default)]
    pub merged: u32,
    #[serde(default)]
    pub conflicts: u32,
    #[serde(default)]
    pub failed: u32,
    #[serde(default)]
    pub pending: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewEffectEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewEffectsSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub blocked: bool,
    #[serde(default)]
    pub block_reason: Option<String>,
    #[serde(default)]
    pub counts: EffectCounts,
    #[serde(default)]
    pub unresolved: Vec<ReviewEffectEntry>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewDiagnosisSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub diagnosis_status: String,
    #[serde(default)]
    pub target: Option<DiagnosisTarget>,
    #[serde(default)]
    pub earliest: Option<AttributionFinding>,
    #[serde(default)]
    pub findings: Vec<AttributionFinding>,
    #[serde(default)]
    pub responsible_agents: Vec<AttributionAgent>,
    #[serde(default)]
    pub cascade: Vec<CascadeStep>,
    #[serde(default)]
    pub other_failures: u32,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewApprovalEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub risk: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub agent_name: Option<String>,
    #[serde(default)]
    pub agent_role: Option<String>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewGateEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub outcome: Option<String>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewAttentionSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub pending_approvals: u32,
    #[serde(default)]
    pub total_approvals: u32,
    #[serde(default)]
    pub open_gates: u32,
    #[serde(default)]
    pub total_gates: u32,
    #[serde(default)]
    pub approvals: Vec<ReviewApprovalEntry>,
    #[serde(default)]
    pub gates: Vec<ReviewGateEntry>,
    #[serde(default)]
    pub approvals_truncated: bool,
    #[serde(default)]
    pub gates_truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewContractSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub contract_hash: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub plan_revision: u64,
    #[serde(default)]
    pub allowed_tools_count: u64,
    #[serde(default)]
    pub allowed_paths_count: u64,
    #[serde(default)]
    pub forbidden_paths_count: u64,
    #[serde(default)]
    pub egress: Option<String>,
    #[serde(default)]
    pub unrestricted_scope: bool,
    #[serde(default)]
    pub writes_used: u64,
    #[serde(default)]
    pub bytes_used: u64,
    #[serde(default)]
    pub commits_used: u64,
    #[serde(default)]
    pub recent_decisions: Vec<IntentDecisionRecord>,
    #[serde(default)]
    pub decisions_truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewCompatibilitySection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub compatibility_status: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub plan_revision: u32,
    #[serde(default)]
    pub snapshot_age_secs: u64,
    #[serde(default)]
    pub migration_required: bool,
    #[serde(default)]
    pub changed: Vec<CompatibilityChange>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub changes_truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReviewBudgetSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub unlimited: bool,
    #[serde(default)]
    pub effective_token_budget: Option<u64>,
    #[serde(default)]
    pub effective_cost_budget_usd: Option<f64>,
    #[serde(default)]
    pub effective_time_budget_secs: Option<u64>,
    #[serde(default)]
    pub hard_token_cap: Option<u64>,
    #[serde(default)]
    pub hard_cost_cap_usd: Option<f64>,
    #[serde(default)]
    pub hard_wall_clock_secs: Option<u64>,
    #[serde(default)]
    pub spent_tokens: u64,
    #[serde(default)]
    pub spent_cost_usd: f64,
    #[serde(default)]
    pub elapsed_secs: u64,
    #[serde(default)]
    pub remaining_tokens: Option<u64>,
    #[serde(default)]
    pub remaining_cost_usd: Option<f64>,
    #[serde(default)]
    pub remaining_secs: Option<u64>,
    #[serde(default)]
    pub runway_turns: Option<u32>,
    #[serde(default)]
    pub runway_cost_usd: Option<f64>,
    #[serde(default)]
    pub runway_secs: Option<u64>,
    #[serde(default)]
    pub forecast_source: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReviewRoleUsage {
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
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReviewUsageSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub calls: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub cache_hit_ratio: f64,
    #[serde(default)]
    pub cost_usd: f64,
    #[serde(default)]
    pub by_role: Vec<ReviewRoleUsage>,
    #[serde(default)]
    pub roles_truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReviewCacheSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub cache_epoch: Option<String>,
    #[serde(default)]
    pub cache_epoch_source: Option<String>,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub cache_hit_ratio: f64,
    #[serde(default)]
    pub provider_cache_misses: u64,
    #[serde(default)]
    pub prefix_changes: u64,
    #[serde(default)]
    pub compaction_cache_resets: u64,
    #[serde(default)]
    pub compaction_lost_cache_usd: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewCitationMessage {
    #[serde(default)]
    pub message_id: String,
    #[serde(default)]
    pub agent_name: Option<String>,
    #[serde(default)]
    pub citation_count: u32,
    #[serde(default)]
    pub referenced_keys: Vec<String>,
    #[serde(default)]
    pub dangling_keys: Vec<String>,
    #[serde(default)]
    pub unused_keys: Vec<String>,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewCitationsSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub messages_with_citations: u32,
    #[serde(default)]
    pub messages_without_citations: u32,
    #[serde(default)]
    pub total_citations: u32,
    #[serde(default)]
    pub unique_sources: u32,
    #[serde(default)]
    pub dangling_key_count: u32,
    #[serde(default)]
    pub unused_citation_count: u32,
    #[serde(default)]
    pub messages: Vec<ReviewCitationMessage>,
    #[serde(default)]
    pub messages_truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewTaskEntry {
    #[serde(default)]
    pub task_id: String,
    /// Plan task title, bounded by the engine.
    #[serde(default)]
    pub title: String,
    /// Scheduler status: `pending`, `running`, `completed`, `failed`, and so on.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub department: String,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub attempts: u32,
    /// Plan dependency task ids, bounded by the engine.
    #[serde(default)]
    pub dependencies: Vec<String>,
    /// Plan write scopes, bounded by the engine.
    #[serde(default)]
    pub write_scope: Vec<String>,
    /// Stored TeamPlan acceptance items. Empty when the plan is unavailable.
    #[serde(default)]
    pub acceptance: Vec<String>,
    /// Latest recorded scheduler failure detail, bounded by the engine.
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewTasksSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub entries: Vec<ReviewTaskEntry>,
    /// Rows included in `entries`.
    #[serde(default)]
    pub count: u32,
    /// Rows the scheduler queue reported before caps.
    #[serde(default)]
    pub total: u32,
    #[serde(default)]
    pub truncated: bool,
}

impl Default for ReviewTasksSection {
    fn default() -> Self {
        Self {
            status: default_unavailable_status(),
            error: None,
            entries: Vec::new(),
            count: 0,
            total: 0,
            truncated: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewWarningsSection {
    #[serde(default = "default_unavailable_status")]
    pub status: String,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub truncated: bool,
}

/// The complete packet. No top-level field authorizes an approval, Verifier
/// verdict, merge, or shipping decision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionReview {
    #[serde(default = "default_schema")]
    pub schema: String,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub project_id: String,
    /// Always [`SESSION_REVIEW_AUTHORITY`].
    #[serde(default = "default_authority")]
    pub authority: String,
    /// Always [`SESSION_REVIEW_NOT_AUTHORITY_FOR`].
    #[serde(default = "default_not_authority_for")]
    pub not_authority_for: Vec<String>,
    #[serde(default = "default_snapshot_section")]
    pub snapshot: ReviewSnapshotSection,
    #[serde(default = "default_summary_section")]
    pub summary: ReviewSummarySection,
    #[serde(default = "default_diff_section")]
    pub diff: ReviewDiffSection,
    #[serde(default = "default_tests_section")]
    pub tests: ReviewTestsSection,
    #[serde(default = "default_verifier_section")]
    pub verifier: ReviewVerifierSection,
    #[serde(default = "default_merge_section")]
    pub merge: ReviewMergeSection,
    #[serde(default = "default_effects_section")]
    pub effects: ReviewEffectsSection,
    #[serde(default = "default_diagnosis_section")]
    pub diagnosis: ReviewDiagnosisSection,
    #[serde(default = "default_attention_section")]
    pub attention: ReviewAttentionSection,
    #[serde(default = "default_contract_section")]
    pub contract: ReviewContractSection,
    #[serde(default = "default_compatibility_section")]
    pub compatibility: ReviewCompatibilitySection,
    #[serde(default = "default_budget_section")]
    pub budget: ReviewBudgetSection,
    #[serde(default = "default_usage_section")]
    pub usage: ReviewUsageSection,
    #[serde(default = "default_cache_section")]
    pub cache: ReviewCacheSection,
    #[serde(default = "default_citations_section")]
    pub citations: ReviewCitationsSection,
    #[serde(default = "default_tasks_section")]
    pub tasks: ReviewTasksSection,
    #[serde(default = "default_warnings_section")]
    pub warnings: ReviewWarningsSection,
}

impl Default for SessionReview {
    fn default() -> Self {
        Self {
            schema: default_schema(),
            generated_at: String::new(),
            session_id: String::new(),
            project_id: String::new(),
            authority: default_authority(),
            not_authority_for: default_not_authority_for(),
            snapshot: default_snapshot_section(),
            summary: default_summary_section(),
            diff: default_diff_section(),
            tests: default_tests_section(),
            verifier: default_verifier_section(),
            merge: default_merge_section(),
            effects: default_effects_section(),
            diagnosis: default_diagnosis_section(),
            attention: default_attention_section(),
            contract: default_contract_section(),
            compatibility: default_compatibility_section(),
            budget: default_budget_section(),
            usage: default_usage_section(),
            cache: default_cache_section(),
            citations: default_citations_section(),
            tasks: default_tasks_section(),
            warnings: default_warnings_section(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn review_params_default_to_bounded_read_only_values() {
        let params: SessionReviewParams =
            serde_json::from_value(json!({"session_id": "ses-1"})).unwrap();
        assert_eq!(params.session_id, "ses-1");
        assert!(!params.include_patch);
        assert_eq!(params.max_patch_bytes, REVIEW_DEFAULT_MAX_PATCH_BYTES);
        assert_eq!(params.diagnosis_limit, REVIEW_DEFAULT_DIAGNOSIS_LIMIT);
        assert_eq!(SessionReviewParams::default().max_patch_bytes, 16_384);
    }

    #[test]
    fn review_result_round_trips_with_required_authority_labels() {
        let review = SessionReview {
            generated_at: "2026-12-09T00:00:00Z".into(),
            session_id: "ses-1".into(),
            project_id: "prj-1".into(),
            snapshot: ReviewSnapshotSection {
                status: section_status::OK.into(),
                task_total: 2,
                ..ReviewSnapshotSection::default()
            },
            diff: ReviewDiffSection {
                status: section_status::PARTIAL.into(),
                file_count: 1,
                files: vec![ReviewDiffFile {
                    status: "modified".into(),
                    path: "src/lib.rs".into(),
                    additions: Some(2),
                    deletions: Some(1),
                }],
                patch: Some("diff --git a/src/lib.rs b/src/lib.rs\n".into()),
                ..ReviewDiffSection::default()
            },
            ..SessionReview::default()
        };
        let result = SessionReviewResult {
            review: review.clone(),
            markdown: "# review\n".into(),
        };
        let encoded = serde_json::to_value(&result).unwrap();
        let decoded: SessionReviewResult = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, result);
        assert_eq!(decoded.review.schema, SESSION_REVIEW_SCHEMA);
        assert_eq!(decoded.review.authority, SESSION_REVIEW_AUTHORITY);
        assert_eq!(
            decoded.review.not_authority_for,
            vec!["approval", "verifier_verdict", "merge", "shipping"]
        );
        assert_eq!(decoded.review.diff.files[0].additions, Some(2));
    }

    #[test]
    fn review_defaults_decode_without_sections_and_add_no_authority_fields() {
        let decoded: SessionReview = serde_json::from_value(json!({
            "session_id": "ses-1",
            "project_id": "prj-1"
        }))
        .unwrap();
        assert_eq!(decoded.authority, SESSION_REVIEW_AUTHORITY);
        assert_eq!(decoded.not_authority_for.len(), 4);
        assert_eq!(decoded.snapshot.status, section_status::UNAVAILABLE);
        assert_eq!(decoded.diff.file_count, 0);

        let encoded = serde_json::to_value(&decoded).unwrap();
        for forbidden in ["approved", "mergeable", "shippable", "authorized"] {
            assert!(
                encoded.get(forbidden).is_none(),
                "top-level field {forbidden} must not exist"
            );
        }
    }

    #[test]
    fn review_sections_accept_unavailable_and_error_statuses() {
        let decoded: SessionReview = serde_json::from_value(json!({
            "session_id": "ses-1",
            "diff": {"status": "unavailable", "error": "imported archive"},
            "tests": {"status": "error", "error": "store read failed"},
            "diagnosis": {"status": "unavailable"}
        }))
        .unwrap();
        assert_eq!(decoded.diff.status, "unavailable");
        assert_eq!(decoded.tests.status, "error");
        assert_eq!(decoded.diagnosis.status, "unavailable");
    }

    #[test]
    fn review_tasks_section_defaults_are_unavailable_and_empty() {
        let section = ReviewTasksSection::default();
        assert_eq!(section.status, section_status::UNAVAILABLE);
        assert_eq!(section.error, None);
        assert!(section.entries.is_empty());
        assert_eq!(section.count, 0);
        assert_eq!(section.total, 0);
        assert!(!section.truncated);

        let review = SessionReview::default();
        assert_eq!(review.tasks.status, section_status::UNAVAILABLE);
        assert!(review.tasks.entries.is_empty());
    }

    #[test]
    fn review_tasks_section_round_trips() {
        let review = SessionReview {
            session_id: "ses-1".into(),
            project_id: "prj-1".into(),
            tasks: ReviewTasksSection {
                status: section_status::OK.into(),
                error: None,
                entries: vec![ReviewTaskEntry {
                    task_id: "T2".into(),
                    title: "Wire the parser".into(),
                    status: "completed".into(),
                    department: "impl".into(),
                    priority: 3,
                    attempts: 2,
                    dependencies: vec!["T1".into()],
                    write_scope: vec!["src/parser.rs".into()],
                    acceptance: vec!["parser tests pass".into()],
                    last_error: Some("previous attempt failed".into()),
                }],
                count: 1,
                total: 4,
                truncated: true,
            },
            ..SessionReview::default()
        };
        let encoded = serde_json::to_value(&review).unwrap();
        let decoded: SessionReview = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, review);
        assert_eq!(decoded.tasks.entries[0].priority, 3);
        assert_eq!(decoded.tasks.entries[0].dependencies, vec!["T1"]);
        assert_eq!(decoded.tasks.total, 4);
        assert!(decoded.tasks.truncated);
    }

    #[test]
    fn old_review_json_without_tasks_decodes() {
        let decoded: SessionReview = serde_json::from_value(json!({
            "schema": "verlinpark.session_review/v1",
            "session_id": "ses-old",
            "project_id": "prj-old",
            "snapshot": {"status": "ok"},
            "warnings": {"status": "ok", "warnings": []}
        }))
        .unwrap();
        assert_eq!(decoded.tasks.status, section_status::UNAVAILABLE);
        assert!(decoded.tasks.entries.is_empty());
        assert_eq!(decoded.tasks.count, 0);
        assert_eq!(decoded.tasks.total, 0);
        assert!(!decoded.tasks.truncated);
    }
}
