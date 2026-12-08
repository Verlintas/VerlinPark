//! Measurement-only harness profiles for benchmark reports.
//!
//! A profile selects what the benchmark *observes*. It never changes the
//! runtime: `baseline` keeps today's measurements, while `instrumented` adds
//! descriptors and event-ordering splits after a run has already completed.
//! Neither profile changes `AgentConfig`, the tool registry, acceptance,
//! approvals, budgets, model routing, or any runtime behavior.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use vp_protocol::types::Event;

use crate::metrics::sha256_hex;
use crate::reliability::{
    is_implementation_tool, is_test_tool, structured_exit_code, test_evidence,
};

/// The exact adoption label required on every profile surface.
pub const PROFILE_ADOPTION_LABEL: &str = "measurement-only; no profile is recommended for adoption";

/// The closed set of benchmark measurement profiles.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessProfileId {
    /// Today's measurements, unchanged.
    #[default]
    Baseline,
    /// Baseline plus additional read-only measurements.
    Instrumented,
}

impl HarnessProfileId {
    pub const ALL: [Self; 2] = [Self::Baseline, Self::Instrumented];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Instrumented => "instrumented",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Baseline => "Baseline",
            Self::Instrumented => "Instrumented measurement",
        }
    }

    /// Parse a profile name. Unknown names are a typed error, never a silent
    /// fallback to baseline.
    pub fn parse(value: &str) -> Result<Self, UnknownHarnessProfile> {
        match value {
            "baseline" => Ok(Self::Baseline),
            "instrumented" => Ok(Self::Instrumented),
            other => Err(UnknownHarnessProfile {
                value: other.to_string(),
            }),
        }
    }
}

impl fmt::Display for HarnessProfileId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for HarnessProfileId {
    type Err = UnknownHarnessProfile;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

/// Typed error for an unknown `--profile` or API value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownHarnessProfile {
    value: String,
}

impl UnknownHarnessProfile {
    pub fn value(&self) -> &str {
        &self.value
    }
}

impl fmt::Display for UnknownHarnessProfile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "unknown harness profile '{}'; expected baseline or instrumented",
            self.value
        )
    }
}

impl std::error::Error for UnknownHarnessProfile {}

/// A measurement this profile records. The enum is the closed list: profiles
/// cannot claim arbitrary measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessMeasure {
    SolvedAndAcceptance,
    VerifierAndMerge,
    TokensCostAndCache,
    ToolCallsAndErrors,
    Compactions,
    Retries,
    CoordinationOverhead,
    LuckyPassSignals,
    ToolSurfaceDescriptor,
    PostEditCommitOrdering,
    RetryAndToolErrorTaxonomy,
}

impl HarnessMeasure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SolvedAndAcceptance => "solved_and_acceptance",
            Self::VerifierAndMerge => "verifier_and_merge",
            Self::TokensCostAndCache => "tokens_cost_and_cache",
            Self::ToolCallsAndErrors => "tool_calls_and_errors",
            Self::Compactions => "compactions",
            Self::Retries => "retries",
            Self::CoordinationOverhead => "coordination_overhead",
            Self::LuckyPassSignals => "lucky_pass_signals",
            Self::ToolSurfaceDescriptor => "tool_surface_descriptor",
            Self::PostEditCommitOrdering => "post_edit_commit_ordering",
            Self::RetryAndToolErrorTaxonomy => "retry_and_tool_error_taxonomy",
        }
    }

    fn baseline() -> Vec<Self> {
        vec![
            Self::SolvedAndAcceptance,
            Self::VerifierAndMerge,
            Self::TokensCostAndCache,
            Self::ToolCallsAndErrors,
            Self::Compactions,
            Self::Retries,
            Self::CoordinationOverhead,
            Self::LuckyPassSignals,
        ]
    }
}

/// The persisted descriptor for one profile selection. `observation_only` is
/// always true; a report cannot turn measurement into a runtime claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessProfile {
    pub id: HarnessProfileId,
    pub label: String,
    pub description: String,
    pub observation_only: bool,
    pub adoption_note: String,
    pub measures: Vec<HarnessMeasure>,
    pub fingerprint: String,
}

impl Default for HarnessProfile {
    fn default() -> Self {
        Self::baseline()
    }
}

impl HarnessProfile {
    pub fn baseline() -> Self {
        Self::for_id(HarnessProfileId::Baseline)
    }

    pub fn instrumented() -> Self {
        Self::for_id(HarnessProfileId::Instrumented)
    }

    pub fn for_id(id: HarnessProfileId) -> Self {
        let mut measures = HarnessMeasure::baseline();
        if id == HarnessProfileId::Instrumented {
            measures.extend([
                HarnessMeasure::ToolSurfaceDescriptor,
                HarnessMeasure::PostEditCommitOrdering,
                HarnessMeasure::RetryAndToolErrorTaxonomy,
            ]);
        }
        let description = match id {
            HarnessProfileId::Baseline => {
                "Today's benchmark measurements, unchanged. No additional instrumentation is recorded."
            }
            HarnessProfileId::Instrumented => {
                "Adds read-only measurements only: the first context.prompt_prefix tool-surface \
                 descriptor, post-edit/commit event-ordering checks, and retry/tool-error taxonomy \
                 splits. It does not change AgentConfig, the tool registry, acceptance, budgets, \
                 approvals, model routing, or runtime behavior."
            }
        };
        let mut profile = Self {
            id,
            label: id.label().to_string(),
            description: description.to_string(),
            observation_only: true,
            adoption_note: PROFILE_ADOPTION_LABEL.to_string(),
            measures,
            fingerprint: String::new(),
        };
        profile.fingerprint = profile.compute_fingerprint();
        profile
    }

    /// Deterministic content hash over the descriptor's semantic fields.
    pub fn compute_fingerprint(&self) -> String {
        let measures = self
            .measures
            .iter()
            .map(|measure| measure.as_str())
            .collect::<Vec<_>>()
            .join(",");
        sha256_hex(
            format!(
                "id={}\nlabel={}\ndescription={}\nobservation_only={}\nadoption_note={}\nmeasures={measures}",
                self.id.as_str(),
                self.label,
                self.description,
                self.observation_only,
                self.adoption_note
            )
            .as_bytes(),
        )
    }

    /// A descriptor is canonical only when it matches the closed definition
    /// for its id, including the fingerprint.
    pub fn is_canonical(&self) -> bool {
        *self == Self::for_id(self.id)
    }
}

/// `true`, `false`, or `unknown` for an event-ordering check. `unknown` means
/// the ordering premise (an edit, a commit, or a test) was not observed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckOutcome {
    #[default]
    Unknown,
    Pass,
    Fail,
}

impl CheckOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Pass => "pass",
            Self::Fail => "fail",
        }
    }

    fn from_ordering(premise: bool, ordered: bool) -> Self {
        if !premise {
            Self::Unknown
        } else if ordered {
            Self::Pass
        } else {
            Self::Fail
        }
    }
}

/// Event-ordering checks over implementation edits, passing tests, and commits.
/// These are descriptive flags, never a Verifier verdict or merge gate.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventOrderingChecks {
    pub edits: u64,
    pub passing_tests: u64,
    pub commits: u64,
    /// Whether a passing test followed the latest implementation edit.
    pub passing_test_after_latest_edit: CheckOutcome,
    /// Whether a commit followed the latest implementation edit.
    pub commit_after_latest_edit: CheckOutcome,
    /// Whether a passing test followed the latest commit.
    pub passing_test_after_latest_commit: CheckOutcome,
}

/// Tool-surface descriptor parsed from the first `context.prompt_prefix` event.
/// Absent fields are recorded as `None`, never guessed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSurfaceDescriptor {
    pub event_seq: u64,
    pub tool_bundle: Option<String>,
    pub tool_bundle_hash: Option<String>,
    pub tool_bundle_tool_count: Option<u64>,
    pub tool_bundle_mcp_count: Option<u64>,
    pub tool_bundle_total_tool_count: Option<u64>,
    pub tool_bundle_schema_bytes: Option<u64>,
    pub tool_bundle_tokens_estimate: Option<u64>,
    pub tool_bundle_within_target: Option<bool>,
}

impl ToolSurfaceDescriptor {
    fn from_first_prompt_prefix(events: &[Event]) -> Option<Self> {
        let event = events
            .iter()
            .find(|event| event.kind == "context.prompt_prefix")?;
        let payload = &event.payload;
        Some(Self {
            event_seq: event.seq,
            tool_bundle: string_field(payload, "tool_bundle"),
            tool_bundle_hash: string_field(payload, "tool_bundle_hash"),
            tool_bundle_tool_count: u64_field(payload, "tool_bundle_tool_count"),
            tool_bundle_mcp_count: u64_field(payload, "tool_bundle_mcp_count"),
            tool_bundle_total_tool_count: u64_field(payload, "tool_bundle_total_tool_count"),
            tool_bundle_schema_bytes: u64_field(payload, "tool_bundle_schema_bytes"),
            tool_bundle_tokens_estimate: u64_field(payload, "tool_bundle_tokens_estimate"),
            tool_bundle_within_target: payload
                .get("tool_bundle_within_target")
                .and_then(serde_json::Value::as_bool),
        })
    }
}

/// Retry events split by source. `total` counts only the named retry event
/// kinds; it is not a success or failure judgment.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryTaxonomy {
    pub total: u64,
    pub stream_retries: u64,
    pub plan_task_retries: u64,
    pub merge_queue_retries: u64,
}

/// Tool-error events split by stable error code and retryability.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolErrorTaxonomy {
    pub calls: u64,
    pub successful_calls: u64,
    pub error_calls: u64,
    pub uncoded_errors: u64,
    pub retryable_errors: u64,
    pub non_retryable_errors: u64,
    ///Bounded to [`MAX_ERROR_CODE_BUCKETS`] entries; overflow is `other`.
    pub error_codes: BTreeMap<String, u64>,
}

/// Hard cap on distinct error-code buckets in a report row.
pub const MAX_ERROR_CODE_BUCKETS: usize = 32;

/// The additive measurements recorded only by the `instrumented` profile.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunInstrumentation {
    #[serde(default)]
    pub tool_surface: Option<ToolSurfaceDescriptor>,
    #[serde(default)]
    pub ordering: EventOrderingChecks,
    #[serde(default)]
    pub retries: RetryTaxonomy,
    #[serde(default)]
    pub tool_errors: ToolErrorTaxonomy,
}

impl RunInstrumentation {
    /// Measure a completed run's event stream. This reads existing events only;
    /// it never calls a provider, mutates state, or influences solving.
    pub fn measure(events: &[Event]) -> Self {
        let mut instrumentation = Self {
            tool_surface: ToolSurfaceDescriptor::from_first_prompt_prefix(events),
            ..Self::default()
        };
        let mut last_edit: Option<u64> = None;
        let mut last_passing_test: Option<u64> = None;
        let mut last_commit: Option<u64> = None;
        let mut error_codes = BTreeMap::new();

        for event in events {
            match event.kind.as_str() {
                "tool.finished" => {
                    let name = event
                        .payload
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    let is_error = event
                        .payload
                        .get("is_error")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    instrumentation.tool_errors.calls =
                        instrumentation.tool_errors.calls.saturating_add(1);
                    if is_error {
                        instrumentation.tool_errors.error_calls =
                            instrumentation.tool_errors.error_calls.saturating_add(1);
                        if event
                            .payload
                            .get("retryable")
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(false)
                        {
                            instrumentation.tool_errors.retryable_errors = instrumentation
                                .tool_errors
                                .retryable_errors
                                .saturating_add(1);
                        } else {
                            instrumentation.tool_errors.non_retryable_errors = instrumentation
                                .tool_errors
                                .non_retryable_errors
                                .saturating_add(1);
                        }
                        match string_field(&event.payload, "error_code") {
                            Some(code) if !code.trim().is_empty() => {
                                let code = code.chars().take(64).collect::<String>();
                                *error_codes.entry(code).or_insert(0) += 1;
                            }
                            _ => {
                                instrumentation.tool_errors.uncoded_errors =
                                    instrumentation.tool_errors.uncoded_errors.saturating_add(1);
                            }
                        }
                    } else {
                        instrumentation.tool_errors.successful_calls = instrumentation
                            .tool_errors
                            .successful_calls
                            .saturating_add(1);
                    }

                    if is_implementation_event(event, name) {
                        instrumentation.ordering.edits =
                            instrumentation.ordering.edits.saturating_add(1);
                        last_edit = Some(event.seq);
                    }
                    if !is_error
                        && structured_exit_code(event) == Some(0)
                        && is_test_tool(name)
                        && test_evidence(event, name)
                    {
                        instrumentation.ordering.passing_tests =
                            instrumentation.ordering.passing_tests.saturating_add(1);
                        last_passing_test = Some(event.seq);
                    }
                }
                "session.committed" | "merge_queue.enqueued" => {
                    instrumentation.ordering.commits =
                        instrumentation.ordering.commits.saturating_add(1);
                    last_commit = Some(event.seq);
                }
                "agent.stream_retry" => {
                    instrumentation.retries.stream_retries =
                        instrumentation.retries.stream_retries.saturating_add(1);
                    instrumentation.retries.total = instrumentation.retries.total.saturating_add(1);
                }
                "plan_task.retry_scheduled" => {
                    instrumentation.retries.plan_task_retries =
                        instrumentation.retries.plan_task_retries.saturating_add(1);
                    instrumentation.retries.total = instrumentation.retries.total.saturating_add(1);
                }
                "merge_queue.retry" => {
                    instrumentation.retries.merge_queue_retries = instrumentation
                        .retries
                        .merge_queue_retries
                        .saturating_add(1);
                    instrumentation.retries.total = instrumentation.retries.total.saturating_add(1);
                }
                _ => {}
            }
        }

        let ordering = &mut instrumentation.ordering;
        ordering.passing_test_after_latest_edit = CheckOutcome::from_ordering(
            last_edit.is_some(),
            matches!((last_edit, last_passing_test), (Some(edit), Some(test)) if test > edit),
        );
        ordering.commit_after_latest_edit = CheckOutcome::from_ordering(
            last_edit.is_some(),
            matches!((last_edit, last_commit), (Some(edit), Some(commit)) if commit > edit),
        );
        ordering.passing_test_after_latest_commit = CheckOutcome::from_ordering(
            last_commit.is_some(),
            matches!((last_commit, last_passing_test), (Some(commit), Some(test)) if test > commit),
        );
        instrumentation.tool_errors.error_codes = bounded_error_codes(error_codes);
        instrumentation
    }
}

fn is_implementation_event(event: &Event, name: &str) -> bool {
    let is_error = event
        .payload
        .get("is_error")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let dry_run = event
        .payload
        .get("structured")
        .and_then(|structured| structured.get("dry_run"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    is_implementation_tool(name) && !is_error && !dry_run
}

fn bounded_error_codes(counts: BTreeMap<String, u64>) -> BTreeMap<String, u64> {
    if counts.len() <= MAX_ERROR_CODE_BUCKETS {
        return counts;
    }
    let mut entries = counts.into_iter().collect::<Vec<(String, u64)>>();
    entries.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    let mut bounded = BTreeMap::new();
    let mut overflow = 0u64;
    for (index, (code, count)) in entries.into_iter().enumerate() {
        if index + 1 < MAX_ERROR_CODE_BUCKETS {
            bounded.insert(code, count);
        } else {
            overflow = overflow.saturating_add(count);
        }
    }
    if overflow > 0 {
        bounded.insert("other".to_string(), overflow);
    }
    bounded
}

fn string_field(payload: &serde_json::Value, field: &str) -> Option<String> {
    payload
        .get(field)
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

fn u64_field(payload: &serde_json::Value, field: &str) -> Option<u64> {
    payload.get(field).and_then(serde_json::Value::as_u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(seq: u64, kind: &str, payload: serde_json::Value) -> Event {
        Event {
            session_id: "ses-profile".to_string(),
            seq,
            kind: kind.to_string(),
            payload,
            created_at: format!("2026-12-09T00:00:{seq:02}Z"),
        }
    }

    fn edit(seq: u64) -> Event {
        event(
            seq,
            "tool.finished",
            json!({
                "name": "write_file",
                "is_error": false,
                "structured": {
                    "path": "src/lib.rs",
                    "before_sha256": "aaaa",
                    "sha256": "bbbb",
                    "dry_run": false
                }
            }),
        )
    }

    fn passing_test(seq: u64) -> Event {
        event(
            seq,
            "tool.finished",
            json!({
                "name": "run_project_task",
                "is_error": false,
                "structured": {"command": "cargo test", "exit_code": 0}
            }),
        )
    }

    fn commit(seq: u64) -> Event {
        event(seq, "session.committed", json!({"commit": "abc"}))
    }

    #[test]
    fn profile_ids_are_snake_case_and_default_to_baseline() {
        assert_eq!(
            serde_json::to_string(&HarnessProfileId::Baseline).unwrap(),
            "\"baseline\""
        );
        assert_eq!(
            serde_json::to_string(&HarnessProfileId::Instrumented).unwrap(),
            "\"instrumented\""
        );
        assert_eq!(HarnessProfileId::default(), HarnessProfileId::Baseline);
        assert_eq!(
            HarnessProfileId::from_str("instrumented").unwrap(),
            HarnessProfileId::Instrumented
        );
    }

    #[test]
    fn unknown_profile_is_a_typed_error() {
        let error = HarnessProfileId::parse("future").unwrap_err();
        assert_eq!(error.value(), "future");
        assert!(error.to_string().contains("unknown harness profile"));
        assert!(HarnessProfileId::from_str("Baseline").is_err());
    }

    #[test]
    fn descriptors_are_deterministic_closed_and_observation_only() {
        let baseline = HarnessProfile::baseline();
        let instrumented = HarnessProfile::instrumented();
        assert_eq!(baseline, HarnessProfile::baseline());
        assert_eq!(instrumented, HarnessProfile::instrumented());
        assert_eq!(baseline.fingerprint.len(), 64);
        assert_ne!(baseline.fingerprint, instrumented.fingerprint);
        assert!(baseline.observation_only);
        assert!(instrumented.observation_only);
        assert_eq!(baseline.adoption_note, PROFILE_ADOPTION_LABEL);
        assert_eq!(instrumented.adoption_note, PROFILE_ADOPTION_LABEL);
        assert!(baseline.is_canonical());
        assert!(instrumented.is_canonical());
        for measure in HarnessMeasure::baseline() {
            assert!(instrumented.measures.contains(&measure));
        }
        assert!(
            instrumented
                .measures
                .contains(&HarnessMeasure::ToolSurfaceDescriptor)
        );
        assert!(
            instrumented
                .measures
                .contains(&HarnessMeasure::PostEditCommitOrdering)
        );
        assert!(
            instrumented
                .measures
                .contains(&HarnessMeasure::RetryAndToolErrorTaxonomy)
        );
        let mut tampered = instrumented.clone();
        tampered.measures.pop();
        assert!(!tampered.is_canonical());
        tampered.fingerprint = tampered.compute_fingerprint();
        assert!(!tampered.is_canonical());
    }

    #[test]
    fn tool_surface_is_parsed_from_the_first_prompt_prefix_or_absent() {
        let events = vec![
            event(1, "agent.started", json!({"agent_role": "leader"})),
            event(
                2,
                "context.prompt_prefix",
                json!({
                    "tool_bundle": "leader",
                    "tool_bundle_hash": "bundle-hash",
                    "tool_bundle_tool_count": 49,
                    "tool_bundle_mcp_count": 2,
                    "tool_bundle_total_tool_count": 51,
                    "tool_bundle_schema_bytes": 12_345,
                    "tool_bundle_tokens_estimate": 3_456,
                    "tool_bundle_within_target": true
                }),
            ),
            event(
                3,
                "context.prompt_prefix",
                json!({
                    "tool_bundle": "other",
                    "tool_bundle_tool_count": 1
                }),
            ),
        ];
        let instrumentation = RunInstrumentation::measure(&events);
        let surface = instrumentation.tool_surface.unwrap();
        assert_eq!(surface.event_seq, 2);
        assert_eq!(surface.tool_bundle.as_deref(), Some("leader"));
        assert_eq!(surface.tool_bundle_hash.as_deref(), Some("bundle-hash"));
        assert_eq!(surface.tool_bundle_tool_count, Some(49));
        assert_eq!(surface.tool_bundle_mcp_count, Some(2));
        assert_eq!(surface.tool_bundle_total_tool_count, Some(51));
        assert_eq!(surface.tool_bundle_schema_bytes, Some(12_345));
        assert_eq!(surface.tool_bundle_tokens_estimate, Some(3_456));
        assert_eq!(surface.tool_bundle_within_target, Some(true));

        let absent = RunInstrumentation::measure(&[event(
            1,
            "tool.finished",
            json!({"name": "read_file", "is_error": false}),
        )]);
        assert!(absent.tool_surface.is_none());
    }

    #[test]
    fn post_edit_ordering_reports_pass_fail_and_unknown() {
        let passes =
            RunInstrumentation::measure(&[edit(1), passing_test(2), commit(3), passing_test(4)]);
        assert_eq!(
            passes.ordering.passing_test_after_latest_edit,
            CheckOutcome::Pass
        );
        assert_eq!(passes.ordering.commit_after_latest_edit, CheckOutcome::Pass);
        assert_eq!(
            passes.ordering.passing_test_after_latest_commit,
            CheckOutcome::Pass
        );

        let fails = RunInstrumentation::measure(&[edit(1), commit(2)]);
        assert_eq!(
            fails.ordering.passing_test_after_latest_edit,
            CheckOutcome::Fail
        );
        assert_eq!(fails.ordering.commit_after_latest_edit, CheckOutcome::Pass);
        assert_eq!(
            fails.ordering.passing_test_after_latest_commit,
            CheckOutcome::Fail
        );

        let commit_before_edit = RunInstrumentation::measure(&[commit(1), edit(2)]);
        assert_eq!(
            commit_before_edit.ordering.commit_after_latest_edit,
            CheckOutcome::Fail
        );

        let unknown = RunInstrumentation::measure(&[passing_test(1)]);
        assert_eq!(
            unknown.ordering.passing_test_after_latest_edit,
            CheckOutcome::Unknown
        );
        assert_eq!(
            unknown.ordering.commit_after_latest_edit,
            CheckOutcome::Unknown
        );
        assert_eq!(
            unknown.ordering.passing_test_after_latest_commit,
            CheckOutcome::Unknown
        );
    }

    #[test]
    fn retries_and_tool_errors_are_split_without_changing_runtime_metrics() {
        let events = vec![
            event(1, "agent.stream_retry", json!({"attempt": 1})),
            event(2, "plan_task.retry_scheduled", json!({"task_id": "T1"})),
            event(3, "merge_queue.retry", json!({"entry_id": "m1"})),
            event(
                4,
                "tool.finished",
                json!({
                    "name": "write_file",
                    "is_error": true,
                    "retryable": false,
                    "error_code": "PATCH_CONFLICT"
                }),
            ),
            event(
                5,
                "tool.finished",
                json!({
                    "name": "read_file",
                    "is_error": true,
                    "retryable": true,
                    "error_code": "TOOL_BUSY"
                }),
            ),
            event(
                6,
                "tool.finished",
                json!({"name": "read_file", "is_error": true}),
            ),
            event(
                7,
                "tool.finished",
                json!({"name": "read_file", "is_error": false}),
            ),
        ];
        let instrumentation = RunInstrumentation::measure(&events);
        assert_eq!(instrumentation.retries.total, 3);
        assert_eq!(instrumentation.retries.stream_retries, 1);
        assert_eq!(instrumentation.retries.plan_task_retries, 1);
        assert_eq!(instrumentation.retries.merge_queue_retries, 1);
        assert_eq!(instrumentation.tool_errors.calls, 4);
        assert_eq!(instrumentation.tool_errors.successful_calls, 1);
        assert_eq!(instrumentation.tool_errors.error_calls, 3);
        assert_eq!(instrumentation.tool_errors.uncoded_errors, 1);
        assert_eq!(instrumentation.tool_errors.retryable_errors, 1);
        assert_eq!(instrumentation.tool_errors.non_retryable_errors, 2);
        assert_eq!(
            instrumentation
                .tool_errors
                .error_codes
                .get("PATCH_CONFLICT"),
            Some(&1)
        );
        assert_eq!(
            instrumentation.tool_errors.error_codes.get("TOOL_BUSY"),
            Some(&1)
        );
    }

    #[test]
    fn error_code_buckets_are_bounded() {
        let mut counts = BTreeMap::new();
        for index in 0..(MAX_ERROR_CODE_BUCKETS + 5) {
            counts.insert(format!("CODE_{index:02}"), (index + 1) as u64);
        }
        let bounded = bounded_error_codes(counts);
        assert_eq!(bounded.len(), MAX_ERROR_CODE_BUCKETS);
        assert!(bounded.contains_key("other"));
    }
}
