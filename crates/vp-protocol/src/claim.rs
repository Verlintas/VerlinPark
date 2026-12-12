//! Project-scoped claim ledger (v1).
//!
//! A claim is an explicit, source-backed statement. It is not extracted
//! automatically, is not a truth oracle, and never authorizes work. Creating,
//! verifying, superseding, and archiving are operator actions; the first slice
//! exposes no agent tool.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const CLAIM_STATUS_ACTIVE: &str = "active";
pub const CLAIM_STATUS_STALE: &str = "stale";
pub const CLAIM_STATUS_SUPERSEDED: &str = "superseded";
pub const CLAIM_STATUS_ARCHIVED: &str = "archived";

pub const CLAIM_CONFIDENCE_LOW: &str = "low";
pub const CLAIM_CONFIDENCE_MEDIUM: &str = "medium";
pub const CLAIM_CONFIDENCE_HIGH: &str = "high";

pub const CLAIM_MAX_KEY_CHARS: usize = 200;
pub const CLAIM_MAX_STATEMENT_CHARS: usize = crate::types::AUTHORITATIVE_TEXT_MAX_CHARS;
pub const CLAIM_MAX_QUOTE_CHARS: usize = crate::types::AUTHORITATIVE_TEXT_MAX_CHARS;
pub const CLAIM_MAX_URL_CHARS: usize = 2_048;
pub const CLAIM_MAX_NOTE_CHARS: usize = crate::types::AUTHORITATIVE_TEXT_MAX_CHARS;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub project_id: String,
    /// Operator-provided topic key, e.g. `deepseek.cache_ttl` or
    /// `macos.seatbelt.write_scope`. It is not auto-normalized beyond trimming.
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub statement: String,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub quote: Option<String>,
    /// SHA-256 of the quote, when a quote was supplied. This is a content
    /// fingerprint, not proof that the quote appears in the source.
    #[serde(default)]
    pub quote_sha256: Option<String>,
    #[serde(default = "default_confidence")]
    pub confidence: String,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub retrieved_at: String,
    #[serde(default)]
    pub last_verified_at: Option<String>,
    #[serde(default)]
    pub valid_until: Option<String>,
    #[serde(default)]
    pub supersedes: Vec<String>,
    #[serde(default)]
    pub superseded_by: Option<String>,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    /// Derived: `valid_until` is in the past or the stored status is `stale`.
    #[serde(default)]
    pub stale: bool,
    /// Derived from the linked source's `updated_at` with the default
    /// volatile/stable thresholds. `None` when there is no local source.
    #[serde(default)]
    pub source_freshness_class: Option<String>,
    #[serde(default)]
    pub source_age_days: Option<u64>,
    #[serde(default)]
    pub source_stale: Option<bool>,
}

fn default_status() -> String {
    CLAIM_STATUS_ACTIVE.to_string()
}

fn default_confidence() -> String {
    CLAIM_CONFIDENCE_MEDIUM.to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClaimCreateParams {
    pub project_id: String,
    pub key: String,
    pub statement: String,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub quote: Option<String>,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub valid_until: Option<String>,
    #[serde(default)]
    pub confidence: Option<String>,
    /// Operator label; defaults to `operator`.
    #[serde(default)]
    pub created_by: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClaimListParams {
    pub project_id: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub key_prefix: Option<String>,
    /// 1..=500. Default 100.
    #[serde(default)]
    pub limit: Option<u32>,
    /// Filter by derived source freshness. `None` keeps all rows.
    #[serde(default)]
    pub source_stale: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClaimVerifyParams {
    pub claim_id: String,
    #[serde(default)]
    pub valid_until: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClaimSupersedeParams {
    pub claim_id: String,
    pub replacement_claim_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClaimArchiveParams {
    pub claim_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClaimCheckParams {
    pub claim_id: String,
}

/// Deterministic per-chunk quote-presence check. It does not fetch the source,
/// verify semantic support, or change the claim.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClaimCheckResult {
    #[serde(default)]
    pub claim_id: String,
    #[serde(default)]
    pub source_id: Option<String>,
    /// False when the claim has no quote or no local source id.
    #[serde(default)]
    pub checked: bool,
    /// `None` when the check was truncated before a conclusion.
    #[serde(default)]
    pub found: Option<bool>,
    #[serde(default)]
    pub quote_chars: u64,
    #[serde(default)]
    pub scanned_chars: u64,
    #[serde(default)]
    pub chunks_scanned: u64,
    #[serde(default)]
    pub total_chunks: u64,
    #[serde(default)]
    pub first_chunk_no: Option<u32>,
    #[serde(default)]
    pub truncated: bool,
    /// `exact_match`, `exact_match_not_found`, `no_quote`, `no_source_id`,
    /// `source_missing`, `source_has_no_chunks`, or `truncated`.
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClaimConflictsParams {
    pub project_id: String,
    /// Group cap, 1..=200. Default 100.
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClaimConflictRow {
    #[serde(default)]
    pub id: String,
    /// Short display statement; never the full quote or source content.
    #[serde(default)]
    pub statement: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub confidence: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub last_verified_at: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub source_stale: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClaimConflictGroup {
    #[serde(default)]
    pub key: String,
    /// `duplicate` when every active statement hash matches; `competing`
    /// when at least two differ. Grouping is by operator key, not semantics.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub claims: Vec<ClaimConflictRow>,
    #[serde(default)]
    pub newest_at: String,
    #[serde(default)]
    pub oldest_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimConflictCounts {
    #[serde(default)]
    pub keys_with_multiple_active: u64,
    #[serde(default)]
    pub duplicate_groups: u64,
    #[serde(default)]
    pub competing_groups: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClaimConflictsResult {
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub generated_at: String,
    /// Always true. Grouping is not semantic contradiction detection.
    #[serde(default)]
    pub advisory_only: bool,
    #[serde(default)]
    pub total_claims: u64,
    #[serde(default)]
    pub active_claims: u64,
    #[serde(default)]
    pub counts: ClaimConflictCounts,
    #[serde(default)]
    pub conflicts: Vec<ClaimConflictGroup>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClaimHistoryParams {
    pub claim_id: String,
    /// 1..=200. Default 50.
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClaimEvent {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub claim_id: String,
    #[serde(default)]
    pub project_id: String,
    /// `created`, `verified`, `superseded`, `supersedes`, or `archived`.
    #[serde(default)]
    pub kind: String,
    /// Bounded metadata only; never the statement, quote, or source content.
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClaimHistoryResult {
    #[serde(default)]
    pub claim_id: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub events: Vec<ClaimEvent>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimCounts {
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub active: u64,
    #[serde(default)]
    pub stale: u64,
    #[serde(default)]
    pub superseded: u64,
    #[serde(default)]
    pub archived: u64,
    #[serde(default)]
    pub unverified: u64,
    /// Active claims whose `valid_until` is within the next 30 days or already
    /// past.
    #[serde(default)]
    pub expiring_soon: u64,
    /// Open claims whose linked source is stale by the default freshness rule.
    #[serde(default)]
    pub source_stale: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClaimListResult {
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub claims: Vec<Claim>,
    #[serde(default)]
    pub counts: ClaimCounts,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClaimSupersedeResult {
    #[serde(default)]
    pub superseded: Claim,
    #[serde(default)]
    pub replacement: Claim,
}
