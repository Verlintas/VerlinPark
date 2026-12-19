//! Durable active-context checkpoints.
//!
//! A context checkpoint is a bounded snapshot of the boundary produced by
//! `context.compacted`: mode, prefixed summary, through-message cursor, plan
//! revision, provider/model/prefix identity, worktree head, and the
//! authoritative structured task state. Rows are event-backed projections:
//! `context.checkpointed` carries the full row, `context.checkpoint.deleted`
//! tombstones it, and replay/repair rebuilds the table from those events.
//!
//! Restore is intentionally not a run resume. It appends a reconstructed
//! `context.compacted` event plus `context.restored`, so the ordinary
//! conversation loaders rewind to the checkpoint boundary. Original
//! `message.created` rows and worktree content are never modified.

use anyhow::{Result, anyhow, bail};
use vp_protocol::types::{ContextCheckpoint, ContextStructuredState, Event};

/// A checkpoint summary is the already-bounded compaction summary. This is a
/// defense-in-depth cap for hand-edited or third-party events.
pub const MAX_CONTEXT_CHECKPOINT_SUMMARY_BYTES: usize =
    vp_protocol::types::AUTHORITATIVE_TEXT_MAX_BYTES;
/// Serialized structured state is authoritative task metadata, not a prompt
/// transcript. It shares the 8 MiB authoritative-text event cap
/// (`AUTHORITATIVE_TEXT_MAX_BYTES`, currently 8 MiB), far above practical
/// plan-task fields; oversized states are shrunk deterministically before the
/// event is written.
pub const MAX_CONTEXT_CHECKPOINT_STRUCTURED_BYTES: usize =
    vp_protocol::types::AUTHORITATIVE_TEXT_MAX_BYTES;
pub const MAX_CONTEXT_CHECKPOINT_LABEL_CHARS: usize = 120;
pub const MAX_CONTEXT_CHECKPOINT_GOAL_CHARS: usize =
    vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS;
pub const MAX_CONTEXT_CHECKPOINT_ACCEPTANCE_ITEMS: usize = 20;
pub const MAX_CONTEXT_CHECKPOINT_WRITE_SCOPE_ITEMS: usize = 50;
pub const MAX_CONTEXT_CHECKPOINT_LIST_LIMIT: u32 = 200;
pub const MAX_CONTEXT_CHECKPOINT_POLICY_ITEMS: u32 = 100;
pub const MAX_CONTEXT_CHECKPOINT_POLICY_AGE_DAYS: u32 = 365;

pub const CONTEXT_CHECKPOINT_CREATED_EVENT: &str = "context.checkpointed";
pub const CONTEXT_CHECKPOINT_DELETED_EVENT: &str = "context.checkpoint.deleted";
pub const CONTEXT_RESTORED_EVENT: &str = "context.restored";

/// Default fraction of a model window used as the compaction threshold. The
/// cache-lossless plan deliberately compacts late: a 1M-token DeepSeek window
/// keeps roughly 900k tokens of append-only conversation before a boundary.
pub const DEFAULT_COMPACTION_WINDOW_RATIO_BASIS_POINTS: u32 = 9_000;
pub const MIN_COMPACTION_THRESHOLD_TOKENS: u64 = 512;
/// Provider framing and the final assistant turn need headroom even when the
/// configured output budget is small. This is a fixed safety reserve, not a
/// second deduction of the system/tool estimate.
pub const CONTEXT_FRAMING_SAFETY_TOKENS: u64 = 1_024;

/// Deterministic context-limit policy for one role/model window.
///
/// The threshold is `min(90% of the window, hard_limit)`:
///
/// - `hard_limit = window - output_reserve - framing_safety`;
/// - an explicit `compact_after_tokens` override still wins, but is clamped to
///   the hard limit so it cannot make a request impossible;
/// - `window == 0` disables automatic management and leaves the explicit
///   override untouched.
///
/// Compaction is still evaluated only when the *next* request is assembled.
/// Nothing here compacts because a session is old, and nothing shortens a
/// stable instruction prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionPolicy {
    pub window: u64,
    /// Optional early-compaction target. Present only when it is below the
    /// model window; the hard request limit stays `window`.
    pub context_budget: Option<u64>,
    pub output_reserve: u64,
    pub framing_safety: u64,
    pub hard_limit: u64,
    pub threshold: u64,
    pub override_tokens: u64,
    pub ratio_basis_points: u32,
}

impl CompactionPolicy {
    pub fn derive(window: u64, output_reserve: u64, override_tokens: u64) -> Self {
        Self::derive_with_budget(window, output_reserve, override_tokens, None)
    }

    /// Derive a policy with an optional soft context target. The target only
    /// moves the compaction threshold; an explicit `compact_after_tokens`
    /// override still wins, and the hard request limit remains the model
    /// window minus output/framing reserves.
    pub fn derive_with_budget(
        window: u64,
        output_reserve: u64,
        override_tokens: u64,
        context_budget: Option<u64>,
    ) -> Self {
        let output_reserve = output_reserve.max(1);
        let framing = CONTEXT_FRAMING_SAFETY_TOKENS;
        if window == 0 {
            return Self {
                window,
                context_budget: None,
                output_reserve,
                framing_safety: framing,
                hard_limit: u64::MAX,
                threshold: override_tokens,
                override_tokens,
                ratio_basis_points: 0,
            };
        }
        let hard_limit = window
            .saturating_sub(output_reserve.saturating_add(framing))
            .max(1_024)
            .min(window.saturating_sub(1).max(1));
        let soft = context_budget
            .filter(|budget| *budget > 0 && *budget < window)
            .map(|budget| budget.min(hard_limit));
        let ratio_window = soft.unwrap_or(window);
        let ratio_threshold = ratio_window
            .saturating_mul(u64::from(DEFAULT_COMPACTION_WINDOW_RATIO_BASIS_POINTS))
            / 10_000;
        let threshold = if override_tokens > 0 {
            // An explicit operator override is intentional and may be tiny in
            // tests or for a deliberately aggressive local setup. Only clamp
            // it to the hard limit and to a non-zero value.
            override_tokens.min(hard_limit).max(1)
        } else {
            ratio_threshold
                .max(MIN_COMPACTION_THRESHOLD_TOKENS.min(hard_limit))
                .min(hard_limit)
        };
        Self {
            window,
            context_budget: soft,
            output_reserve,
            framing_safety: framing,
            hard_limit,
            threshold,
            override_tokens,
            ratio_basis_points: if override_tokens > 0 {
                0
            } else {
                DEFAULT_COMPACTION_WINDOW_RATIO_BASIS_POINTS
            },
        }
    }

    pub fn source(&self) -> &'static str {
        if self.window == 0 {
            "disabled"
        } else if self.override_tokens > 0 {
            "environment_override"
        } else if self.context_budget.is_some() {
            "context_budget"
        } else {
            "window_ratio"
        }
    }

    pub fn payload(&self) -> serde_json::Value {
        serde_json::json!({
            "window_tokens": self.window,
            "output_reserve_tokens": self.output_reserve,
            "framing_safety_tokens": self.framing_safety,
            "hard_limit_tokens": self.hard_limit,
            "threshold_tokens": self.threshold,
            "override_tokens": self.override_tokens,
            "ratio_basis_points": self.ratio_basis_points,
            "source": self.source(),
        })
    }
}

pub(crate) fn truncate_at_char_boundary(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

/// Character-count cap for fields whose contract is expressed in characters
/// (`*_CHARS`). Unlike `truncate_at_char_boundary`, CJK/emoji text is not
/// truncated early by UTF-8 byte width.
pub(crate) fn truncate_chars(value: &str, max_chars: usize) -> &str {
    if max_chars == 0 {
        return "";
    }
    match value.char_indices().nth(max_chars) {
        Some((byte_index, _)) => &value[..byte_index],
        None => value,
    }
}

/// Clamp one structured-state block to bounded, deterministic values. The
/// model summary is advisory, but this block is authoritative for recovery, so
/// truncation is explicit and stable rather than silent JSON loss.
pub(crate) fn bound_structured_state(mut state: ContextStructuredState) -> ContextStructuredState {
    state.goal = truncate_chars(state.goal.trim(), MAX_CONTEXT_CHECKPOINT_GOAL_CHARS).to_string();
    if let Some(task_id) = state.active_task_id.take() {
        let task_id = task_id.trim();
        state.active_task_id =
            (!task_id.is_empty()).then(|| truncate_at_char_boundary(task_id, 200).to_string());
    }
    state.active_task_title = state
        .active_task_title
        .map(|value| truncate_at_char_boundary(value.trim(), 300).to_string());
    state.active_task_department = state
        .active_task_department
        .map(|value| truncate_at_char_boundary(value.trim(), 200).to_string());
    state.active_task_acceptance = state
        .active_task_acceptance
        .into_iter()
        .take(MAX_CONTEXT_CHECKPOINT_ACCEPTANCE_ITEMS)
        .map(|item| truncate_at_char_boundary(item.trim(), 500).to_string())
        .filter(|item| !item.is_empty())
        .collect();
    state.active_task_write_scope = state
        .active_task_write_scope
        .into_iter()
        .take(MAX_CONTEXT_CHECKPOINT_WRITE_SCOPE_ITEMS)
        .map(|item| truncate_at_char_boundary(item.trim(), 300).to_string())
        .filter(|item| !item.is_empty())
        .collect();
    state.recent_completed_task_ids = state
        .recent_completed_task_ids
        .into_iter()
        .take(16)
        .map(|item| truncate_at_char_boundary(item.trim(), 200).to_string())
        .filter(|item| !item.is_empty())
        .collect();
    state.generated_at = truncate_at_char_boundary(state.generated_at.trim(), 64).to_string();
    state
}

fn clamp_list(items: &mut Vec<String>, max_items: usize, max_bytes: usize) {
    items.truncate(max_items);
    for item in items.iter_mut() {
        *item = truncate_at_char_boundary(item.trim(), max_bytes).to_string();
    }
    items.retain(|item| !item.is_empty());
}

/// Keep the authoritative block within its storage cap by dropping the least
/// important tail entries first. A pathological plan must not make compaction
/// fail or silently exceed the event-size budget.
fn shrink_structured_state(mut state: ContextStructuredState) -> Result<ContextStructuredState> {
    let mut encoded = serde_json::to_vec(&state)?;
    while encoded.len() > MAX_CONTEXT_CHECKPOINT_STRUCTURED_BYTES {
        let removed = state.active_task_write_scope.pop().is_some()
            || state.active_task_acceptance.pop().is_some()
            || state.recent_completed_task_ids.pop().is_some()
            || state.active_task_title.take().is_some()
            || state.active_task_department.take().is_some()
            || state.active_task_id.take().is_some();
        if !removed {
            if state.goal.is_empty() {
                break;
            }
            let keep = state.goal.len() / 2;
            state.goal = truncate_at_char_boundary(&state.goal, keep).to_string();
            if state.goal.is_empty() {
                break;
            }
        }
        encoded = serde_json::to_vec(&state)?;
    }
    if encoded.len() > MAX_CONTEXT_CHECKPOINT_STRUCTURED_BYTES {
        state = ContextStructuredState {
            plan_revision: state.plan_revision,
            generated_at: state.generated_at,
            ..ContextStructuredState::default()
        };
    }
    Ok(state)
}

fn bound_label(label: &str, checkpoint_id: &str) -> String {
    let normalized = label.split_whitespace().collect::<Vec<_>>().join(" ");
    let label = truncate_chars(&normalized, MAX_CONTEXT_CHECKPOINT_LABEL_CHARS);
    if label.trim().is_empty() {
        let suffix = checkpoint_id.chars().take(8).collect::<String>();
        format!("context checkpoint {suffix}")
    } else {
        label.to_string()
    }
}

/// Validate and bound a checkpoint before it reaches the event table. The
/// caller may pass an unbounded summary from an event; truncation is recorded
/// in the stored payload so the projection matches replay exactly.
pub(crate) fn bound_context_checkpoint(
    mut checkpoint: ContextCheckpoint,
) -> Result<ContextCheckpoint> {
    if checkpoint.session_id.trim().is_empty() {
        bail!("context checkpoint session id is required");
    }
    if checkpoint.project_id.trim().is_empty() {
        bail!("context checkpoint project id is required");
    }
    if checkpoint.id.trim().is_empty() {
        bail!("context checkpoint id is required");
    }
    checkpoint.id = checkpoint.id.trim().to_string();
    checkpoint.session_id = checkpoint.session_id.trim().to_string();
    checkpoint.project_id = checkpoint.project_id.trim().to_string();
    checkpoint.label = bound_label(&checkpoint.label, &checkpoint.id);
    if checkpoint.mode.trim().is_empty() {
        checkpoint.mode = "manual".to_string();
    }
    if !matches!(checkpoint.mode.as_str(), "summary" | "trim" | "manual") {
        bail!(
            "context checkpoint mode must be summary, trim, or manual; got {}",
            checkpoint.mode
        );
    }
    checkpoint.summary = checkpoint.summary.and_then(|summary| {
        let trimmed = summary.trim();
        if trimmed.is_empty() {
            return None;
        }
        let bounded = truncate_at_char_boundary(trimmed, MAX_CONTEXT_CHECKPOINT_SUMMARY_BYTES);
        Some(bounded.to_string())
    });
    if checkpoint.mode == "summary" && checkpoint.summary.is_none() {
        bail!("a summary checkpoint requires a non-empty summary");
    }
    if let Some(through) = checkpoint.through_message_id.as_mut() {
        *through = through.trim().to_string();
        if through.is_empty() {
            checkpoint.through_message_id = None;
        }
    }
    if checkpoint.message_cursor > 10_000_000 {
        bail!("context checkpoint message cursor is out of range");
    }
    checkpoint.provider = truncate_at_char_boundary(checkpoint.provider.trim(), 200).to_string();
    checkpoint.model = truncate_at_char_boundary(checkpoint.model.trim(), 200).to_string();
    checkpoint.prompt_prefix_hash =
        truncate_at_char_boundary(checkpoint.prompt_prefix_hash.trim(), 200).to_string();
    checkpoint.worktree_head =
        truncate_at_char_boundary(checkpoint.worktree_head.trim(), 200).to_string();
    if let Some(state) = checkpoint.structured_state.take() {
        let mut state = bound_structured_state(state);
        clamp_list(
            &mut state.active_task_acceptance,
            MAX_CONTEXT_CHECKPOINT_ACCEPTANCE_ITEMS,
            500,
        );
        clamp_list(
            &mut state.active_task_write_scope,
            MAX_CONTEXT_CHECKPOINT_WRITE_SCOPE_ITEMS,
            300,
        );
        checkpoint.structured_state = Some(shrink_structured_state(state)?);
    }
    let created_at = checkpoint.created_at.trim().to_string();
    if created_at.is_empty() {
        checkpoint.created_at = vp_protocol::now_rfc3339();
    } else {
        if time::OffsetDateTime::parse(&created_at, &time::format_description::well_known::Rfc3339)
            .is_err()
        {
            bail!("context checkpoint created_at must be a valid RFC3339 timestamp");
        }
        checkpoint.created_at = created_at;
    }
    Ok(checkpoint)
}

/// Project a full `context.checkpointed` event. Direct-row payloads are
/// preferred; the nested `checkpoint` form is accepted for forward/backward
/// compatibility with future producers.
pub(crate) fn context_checkpoint_from_event(event: &Event) -> Option<ContextCheckpoint> {
    if event.kind != CONTEXT_CHECKPOINT_CREATED_EVENT {
        return None;
    }
    serde_json::from_value::<ContextCheckpoint>(event.payload.clone())
        .ok()
        .or_else(|| {
            event
                .payload
                .get("checkpoint")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok())
        })
}

/// Rebuild the active checkpoint projection by applying checkpoint/deletion
/// events in sequence order. `None` means the stream contains a malformed
/// checkpoint event and the projection cannot be trusted.
pub(crate) fn checkpoints_from_events(events: &[Event]) -> Option<Vec<ContextCheckpoint>> {
    let mut rows: Vec<ContextCheckpoint> = Vec::new();
    for event in events {
        match event.kind.as_str() {
            CONTEXT_CHECKPOINT_CREATED_EVENT => {
                let checkpoint = context_checkpoint_from_event(event)?;
                if let Some(existing) = rows.iter_mut().find(|row| row.id == checkpoint.id) {
                    *existing = checkpoint;
                } else {
                    rows.push(checkpoint);
                }
            }
            CONTEXT_CHECKPOINT_DELETED_EVENT => {
                if let Some(checkpoint_id) = event
                    .payload
                    .get("checkpoint_id")
                    .and_then(serde_json::Value::as_str)
                {
                    rows.retain(|row| row.id != checkpoint_id);
                }
            }
            _ => {}
        }
    }
    rows.sort_by(|left, right| {
        checkpoint_time_key(&left.created_at)
            .cmp(&checkpoint_time_key(&right.created_at))
            .then_with(|| left.id.cmp(&right.id))
    });
    Some(rows)
}

/// RFC3339 strings are not lexicographically chronological when fractional
/// digits vary in length (`…23.9Z` sorts after `…23.10Z`). Replay must use the
/// same numeric ordering as the SQLite `julianday()` projection query:
/// SQLite `julianday()` returns NULL for an invalid timestamp, which sorts
/// before numeric values in the ascending oldest-first view (and SQLite's
/// `DESC, id DESC` + reverse yields id ascending for all NULL rows). We match
/// that by mapping invalid timestamps to `i128::MIN` and letting the id
/// tie-break decide, without comparing the raw timestamp string.
fn checkpoint_time_key(value: &str) -> i128 {
    time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
        .map(|timestamp| timestamp.unix_timestamp_nanos())
        .unwrap_or(i128::MIN)
}

pub(crate) fn context_checkpoints_match(
    projected: &[ContextCheckpoint],
    expected: &[ContextCheckpoint],
) -> bool {
    projected.len() == expected.len()
        && projected
            .iter()
            .zip(expected.iter())
            .all(|(left, right)| left == right)
}

/// The checkpoint whose boundary is currently active, if the latest
/// compaction event carries a checkpoint reference. Older compactions predate
/// checkpoints and return `None`.
/// The compaction mode a restore must append. A `trim` checkpoint can still
/// carry the authoritative structured-state block in `summary`; the loader
/// deliberately does not inject a summary for trim mode, so the checkpoint
/// must restore the same way.
pub(crate) fn context_checkpoint_restore_mode(checkpoint: &ContextCheckpoint) -> &'static str {
    match checkpoint.mode.as_str() {
        "summary" => "summary",
        "trim" => "trim",
        "manual" if checkpoint.summary.is_some() => "summary",
        _ => "trim",
    }
}

pub(crate) fn active_context_checkpoint_id(events: &[Event]) -> Option<String> {
    let compaction = events
        .iter()
        .rev()
        .find(|event| event.kind == "context.compacted")?;
    compaction
        .payload
        .get("context_checkpoint_id")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            compaction
                .payload
                .get("restored_from_checkpoint")
                .and_then(serde_json::Value::as_str)
        })
        .map(str::to_string)
}

/// Summary preview for UI/CLI. It keeps the first line and a bounded suffix
/// without exposing more prompt text than the stored summary already contains.
pub(crate) fn context_checkpoint_preview(summary: Option<&str>, max_chars: usize) -> String {
    let Some(summary) = summary else {
        return String::new();
    };
    let normalized = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= max_chars {
        return normalized;
    }
    let mut preview = normalized.chars().take(max_chars).collect::<String>();
    preview.push('…');
    preview
}

pub(crate) fn validate_context_checkpoint_policy(
    policy: &vp_protocol::types::ContextCheckpointPolicy,
) -> Result<()> {
    if policy.max_checkpoints == 0 || policy.max_checkpoints > MAX_CONTEXT_CHECKPOINT_POLICY_ITEMS {
        bail!(
            "context checkpoint max_checkpoints must be between 1 and {}",
            MAX_CONTEXT_CHECKPOINT_POLICY_ITEMS
        );
    }
    if policy.max_age_days > MAX_CONTEXT_CHECKPOINT_POLICY_AGE_DAYS {
        bail!(
            "context checkpoint max_age_days must be at most {}",
            MAX_CONTEXT_CHECKPOINT_POLICY_AGE_DAYS
        );
    }
    Ok(())
}

pub(crate) fn empty_context_checkpoint_error(checkpoint_id: &str) -> anyhow::Error {
    anyhow!("context checkpoint not found: {checkpoint_id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use vp_protocol::types::Event;

    fn checkpoint(id: &str) -> ContextCheckpoint {
        ContextCheckpoint {
            id: id.into(),
            session_id: "ses-1".into(),
            project_id: "prj-1".into(),
            label: format!("checkpoint {id}"),
            mode: "summary".into(),
            summary: Some("Earlier conversation summary\n\nstate".into()),
            through_message_id: Some("msg-3".into()),
            message_cursor: 3,
            plan_revision: 1,
            provider: "openai-compatible".into(),
            model: "test".into(),
            prompt_prefix_hash: "abc".into(),
            worktree_head: "deadbeef".into(),
            tokens_before: 10_000,
            tokens_after: 2_000,
            structured_state: None,
            source_compaction_seq: Some(7),
            automatic: true,
            created_at: format!("2026-11-11T00:00:0{}Z", id.len() % 10),
        }
    }

    fn event(seq: u64, kind: &str, payload: serde_json::Value) -> Event {
        Event {
            session_id: "ses-1".into(),
            seq,
            kind: kind.into(),
            payload,
            created_at: format!("2026-11-11T00:00:{seq:02}Z"),
        }
    }

    #[test]
    fn checkpoint_bounds_labels_summaries_and_structured_state() {
        let mut value = checkpoint("ctx-1");
        value.label = "  too   many\nspaces  ".into();
        value.summary = Some("x".repeat(MAX_CONTEXT_CHECKPOINT_SUMMARY_BYTES + 100));
        value.structured_state = Some(ContextStructuredState {
            goal: "g".repeat(MAX_CONTEXT_CHECKPOINT_GOAL_CHARS + 100),
            plan_revision: 2,
            active_task_acceptance: (0..100).map(|index| format!("item {index}")).collect(),
            active_task_write_scope: (0..100).map(|index| format!("path/{index}")).collect(),
            recent_completed_task_ids: (0..100).map(|index| format!("T{index}")).collect(),
            ..ContextStructuredState::default()
        });
        let bounded = bound_context_checkpoint(value).unwrap();
        assert_eq!(bounded.label, "too many spaces");
        assert_eq!(
            bounded.summary.as_ref().unwrap().len(),
            MAX_CONTEXT_CHECKPOINT_SUMMARY_BYTES
        );
        let state = bounded.structured_state.unwrap();
        assert_eq!(state.goal.len(), MAX_CONTEXT_CHECKPOINT_GOAL_CHARS);
        assert_eq!(
            state.active_task_acceptance.len(),
            MAX_CONTEXT_CHECKPOINT_ACCEPTANCE_ITEMS
        );
        assert_eq!(
            state.active_task_write_scope.len(),
            MAX_CONTEXT_CHECKPOINT_WRITE_SCOPE_ITEMS
        );
        assert_eq!(state.recent_completed_task_ids.len(), 16);
        assert!(
            serde_json::to_vec(&state).unwrap().len() <= MAX_CONTEXT_CHECKPOINT_STRUCTURED_BYTES
        );
    }

    #[test]
    fn checkpoint_validation_rejects_modes_and_empty_summaries() {
        let mut value = checkpoint("ctx-1");
        value.mode = "unknown".into();
        assert!(bound_context_checkpoint(value).is_err());

        let mut value = checkpoint("ctx-1");
        value.summary = Some("   ".into());
        assert!(bound_context_checkpoint(value).is_err());

        let mut value = checkpoint("ctx-1");
        value.mode = "trim".into();
        value.summary = None;
        assert!(bound_context_checkpoint(value).is_ok());

        let mut value = checkpoint("ctx-1");
        value.session_id.clear();
        assert!(bound_context_checkpoint(value).is_err());
    }

    #[test]
    fn checkpoint_events_rebuild_and_delete_projection() {
        let first = checkpoint("ctx-1");
        let second = checkpoint("ctx-2");
        let events = vec![
            event(
                1,
                CONTEXT_CHECKPOINT_CREATED_EVENT,
                serde_json::to_value(&first).unwrap(),
            ),
            event(
                2,
                CONTEXT_CHECKPOINT_CREATED_EVENT,
                serde_json::to_value(&second).unwrap(),
            ),
            event(
                3,
                CONTEXT_CHECKPOINT_DELETED_EVENT,
                serde_json::json!({"checkpoint_id": "ctx-1"}),
            ),
        ];
        let rebuilt = checkpoints_from_events(&events).unwrap();
        assert_eq!(rebuilt.len(), 1);
        assert_eq!(rebuilt[0].id, "ctx-2");
        assert!(context_checkpoints_match(&rebuilt, &[second]));
    }

    #[test]
    fn malformed_checkpoint_event_fails_replay_closed() {
        let events = vec![event(
            1,
            CONTEXT_CHECKPOINT_CREATED_EVENT,
            serde_json::json!({"id": "ctx-1"}),
        )];
        assert!(checkpoints_from_events(&events).is_none());
    }

    #[test]
    fn restores_show_the_active_checkpoint_reference() {
        let events = vec![
            event(
                1,
                "context.compacted",
                serde_json::json!({"context_checkpoint_id": "ctx-1"}),
            ),
            event(
                2,
                "context.compacted",
                serde_json::json!({"restored_from_checkpoint": "ctx-2"}),
            ),
        ];
        assert_eq!(
            active_context_checkpoint_id(&events).as_deref(),
            Some("ctx-2")
        );
        assert!(
            active_context_checkpoint_id(&[event(1, "context.compacted", serde_json::json!({}))])
                .is_none()
        );
    }

    #[test]
    fn preview_is_single_line_and_bounded() {
        let preview = context_checkpoint_preview(Some("a\nb\t c"), 20);
        assert_eq!(preview, "a b c");
        let long = "x".repeat(100);
        let preview = context_checkpoint_preview(Some(&long), 10);
        assert_eq!(preview.chars().count(), 11);
        assert!(preview.ends_with('…'));
        assert!(context_checkpoint_preview(None, 10).is_empty());
    }

    #[test]
    fn policies_are_bounded() {
        let mut policy = vp_protocol::types::ContextCheckpointPolicy::default();
        assert!(validate_context_checkpoint_policy(&policy).is_ok());
        policy.max_checkpoints = 0;
        assert!(validate_context_checkpoint_policy(&policy).is_err());
        policy.max_checkpoints = 101;
        assert!(validate_context_checkpoint_policy(&policy).is_err());
        policy.max_checkpoints = 10;
        policy.max_age_days = 366;
        assert!(validate_context_checkpoint_policy(&policy).is_err());
        policy.max_age_days = 0;
        assert!(validate_context_checkpoint_policy(&policy).is_ok());
    }

    #[test]
    fn nested_checkpoint_payloads_are_accepted() {
        let value = checkpoint("ctx-9");
        let event = event(
            1,
            CONTEXT_CHECKPOINT_CREATED_EVENT,
            serde_json::json!({"checkpoint": value}),
        );
        let decoded = context_checkpoint_from_event(&event).unwrap();
        assert_eq!(decoded.id, "ctx-9");
    }

    #[test]
    fn non_checkpoint_events_are_ignored() {
        let event = event(1, "message.created", serde_json::json!({}));
        assert!(context_checkpoint_from_event(&event).is_none());
    }

    #[test]
    fn restore_mode_follows_the_recorded_boundary_not_summary_presence() {
        let mut summary = checkpoint("ctx-summary");
        assert_eq!(context_checkpoint_restore_mode(&summary), "summary");

        let mut trim = checkpoint("ctx-trim");
        trim.mode = "trim".into();
        // A trim checkpoint can carry the authoritative structured-state
        // block in `summary`; the loader must not inject it as a summary.
        assert_eq!(context_checkpoint_restore_mode(&trim), "trim");

        let mut manual = checkpoint("ctx-manual");
        manual.mode = "manual".into();
        manual.summary = None;
        assert_eq!(context_checkpoint_restore_mode(&manual), "trim");

        manual.summary = Some("summary".into());
        assert_eq!(context_checkpoint_restore_mode(&manual), "summary");
        summary.summary = None;
        assert_eq!(context_checkpoint_restore_mode(&summary), "summary");
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;

    fn base_checkpoint() -> ContextCheckpoint {
        ContextCheckpoint {
            id: "ctx-boundary".into(),
            session_id: "ses-1".into(),
            project_id: "prj-1".into(),
            label: "boundary".into(),
            mode: "manual".into(),
            summary: None,
            through_message_id: None,
            message_cursor: 0,
            plan_revision: 0,
            provider: "queue".into(),
            model: "test".into(),
            prompt_prefix_hash: "prefix".into(),
            worktree_head: "head".into(),
            tokens_before: 0,
            tokens_after: 0,
            structured_state: None,
            source_compaction_seq: None,
            automatic: false,
            created_at: String::new(),
        }
    }

    #[test]
    fn unicode_truncation_never_splits_a_code_point() {
        let value = "aé中🎯z";
        for limit in 0..value.len() {
            let truncated = truncate_at_char_boundary(value, limit);
            assert!(value.starts_with(truncated));
            assert!(truncated.is_char_boundary(truncated.len()));
        }
        assert_eq!(truncate_at_char_boundary(value, value.len()), value);
        assert_eq!(truncate_at_char_boundary(value, value.len() + 1), value);
    }

    #[test]
    fn char_limits_do_not_truncate_cjk_by_byte_width() {
        let mut checkpoint = base_checkpoint();
        checkpoint.label = "中".repeat(MAX_CONTEXT_CHECKPOINT_LABEL_CHARS + 10);
        checkpoint.structured_state = Some(ContextStructuredState {
            goal: "中".repeat(200),
            ..ContextStructuredState::default()
        });
        let bounded = bound_context_checkpoint(checkpoint).unwrap();
        assert_eq!(
            bounded.label.chars().count(),
            MAX_CONTEXT_CHECKPOINT_LABEL_CHARS
        );
        assert_eq!(
            bounded
                .structured_state
                .as_ref()
                .unwrap()
                .goal
                .chars()
                .count(),
            200
        );
        assert_eq!(truncate_chars(&"中".repeat(10), 4).chars().count(), 4);
    }

    #[test]
    fn invalid_created_at_is_rejected_and_invalid_events_sort_deterministically() {
        let mut checkpoint = base_checkpoint();
        checkpoint.created_at = "not-a-timestamp".into();
        assert!(
            bound_context_checkpoint(checkpoint)
                .unwrap_err()
                .to_string()
                .contains("RFC3339")
        );

        let mut invalid_b = base_checkpoint();
        invalid_b.id = "ctx-b".into();
        invalid_b.created_at = "not-a-timestamp".into();
        let mut invalid_a = base_checkpoint();
        invalid_a.id = "ctx-a".into();
        invalid_a.created_at = "also-not-a-timestamp".into();
        let mut valid = base_checkpoint();
        valid.id = "ctx-valid".into();
        valid.created_at = "2026-11-11T00:00:01Z".into();
        let events = vec![
            Event {
                session_id: "ses-1".into(),
                seq: 1,
                kind: CONTEXT_CHECKPOINT_CREATED_EVENT.into(),
                payload: serde_json::to_value(&invalid_b).unwrap(),
                created_at: "2026-11-11T00:00:01Z".into(),
            },
            Event {
                session_id: "ses-1".into(),
                seq: 2,
                kind: CONTEXT_CHECKPOINT_CREATED_EVENT.into(),
                payload: serde_json::to_value(&invalid_a).unwrap(),
                created_at: "2026-11-11T00:00:02Z".into(),
            },
            Event {
                session_id: "ses-1".into(),
                seq: 3,
                kind: CONTEXT_CHECKPOINT_CREATED_EVENT.into(),
                payload: serde_json::to_value(&valid).unwrap(),
                created_at: "2026-11-11T00:00:03Z".into(),
            },
        ];
        let rows = checkpoints_from_events(&events).unwrap();
        // Invalid timestamps share the lowest key; tie-break by id, then valid.
        let ids = rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids, vec!["ctx-a", "ctx-b", "ctx-valid"]);
    }

    #[test]
    fn checkpoint_defaults_created_at_mode_and_label() {
        let mut checkpoint = base_checkpoint();
        checkpoint.label = "   ".into();
        checkpoint.created_at.clear();
        checkpoint.mode.clear();
        let bounded = bound_context_checkpoint(checkpoint).unwrap();
        assert!(bounded.label.starts_with("context checkpoint "));
        assert_eq!(bounded.mode, "manual");
        assert!(!bounded.created_at.is_empty());
    }

    #[test]
    fn checkpoint_trims_empty_through_and_identity_fields() {
        let mut checkpoint = base_checkpoint();
        checkpoint.through_message_id = Some("   ".into());
        checkpoint.provider = "  queue  ".into();
        checkpoint.model = "  test  ".into();
        checkpoint.prompt_prefix_hash = "  prefix  ".into();
        checkpoint.worktree_head = "  head  ".into();
        let bounded = bound_context_checkpoint(checkpoint).unwrap();
        assert!(bounded.through_message_id.is_none());
        assert_eq!(bounded.provider, "queue");
        assert_eq!(bounded.model, "test");
        assert_eq!(bounded.prompt_prefix_hash, "prefix");
        assert_eq!(bounded.worktree_head, "head");
    }

    #[test]
    fn message_cursor_upper_bound_is_enforced() {
        let mut checkpoint = base_checkpoint();
        checkpoint.message_cursor = 10_000_001;
        assert!(
            bound_context_checkpoint(checkpoint)
                .unwrap_err()
                .to_string()
                .contains("out of range")
        );
    }

    #[test]
    fn structured_state_lists_are_filtered_and_clamped() {
        let mut checkpoint = base_checkpoint();
        checkpoint.structured_state = Some(ContextStructuredState {
            goal: "  goal  ".into(),
            plan_revision: 4,
            active_task_id: Some("   ".into()),
            active_task_title: Some("  title  ".into()),
            active_task_department: Some(" dept ".into()),
            active_task_acceptance: vec!["  keep  ".into(), "   ".into(), "x".repeat(1_000)],
            active_task_write_scope: vec!["  src  ".into(), "   ".into()],
            recent_completed_task_ids: vec!["  T1  ".into(), " ".into()],
            generated_at: "  now  ".into(),
        });
        let bounded = bound_context_checkpoint(checkpoint).unwrap();
        let state = bounded.structured_state.unwrap();
        assert_eq!(state.goal, "goal");
        assert!(state.active_task_id.is_none());
        assert_eq!(state.active_task_title.as_deref(), Some("title"));
        assert_eq!(state.active_task_department.as_deref(), Some("dept"));
        assert_eq!(
            state.active_task_acceptance,
            vec!["keep".to_string(), "x".repeat(500)]
        );
        assert_eq!(state.active_task_write_scope, vec!["src".to_string()]);
        assert_eq!(state.recent_completed_task_ids, vec!["T1".to_string()]);
        assert_eq!(state.generated_at, "now");
    }

    #[test]
    fn checkpoint_events_apply_latest_row_and_unknown_deletes() {
        let first = base_checkpoint();
        let mut updated = first.clone();
        updated.label = "updated".into();
        let events = vec![
            Event {
                session_id: "ses-1".into(),
                seq: 1,
                kind: CONTEXT_CHECKPOINT_CREATED_EVENT.into(),
                payload: serde_json::to_value(&first).unwrap(),
                created_at: "2026-11-11T00:00:01Z".into(),
            },
            Event {
                session_id: "ses-1".into(),
                seq: 2,
                kind: CONTEXT_CHECKPOINT_CREATED_EVENT.into(),
                payload: serde_json::to_value(&updated).unwrap(),
                created_at: "2026-11-11T00:00:02Z".into(),
            },
            Event {
                session_id: "ses-1".into(),
                seq: 3,
                kind: CONTEXT_CHECKPOINT_DELETED_EVENT.into(),
                payload: serde_json::json!({"checkpoint_id": "unknown"}),
                created_at: "2026-11-11T00:00:03Z".into(),
            },
        ];
        let rows = checkpoints_from_events(&events).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "updated");
        assert!(context_checkpoints_match(&rows, &[updated]));
        assert!(!context_checkpoints_match(&rows, &[first]));
    }

    #[test]
    fn checkpoint_projection_comparison_is_order_sensitive() {
        let first = base_checkpoint();
        let mut second = first.clone();
        second.id = "ctx-2".into();
        second.created_at = "2026-11-11T00:00:01Z".into();
        assert!(!context_checkpoints_match(
            &[second.clone(), first.clone()],
            &[first.clone(), second.clone()]
        ));
        assert!(context_checkpoints_match(
            &[first.clone(), second.clone()],
            &[first, second]
        ));
    }

    #[test]
    fn active_checkpoint_reference_uses_the_latest_compaction() {
        let events = vec![
            Event {
                session_id: "ses-1".into(),
                seq: 1,
                kind: "context.compacted".into(),
                payload: serde_json::json!({"context_checkpoint_id": "ctx-1"}),
                created_at: "2026-11-11T00:00:01Z".into(),
            },
            Event {
                session_id: "ses-1".into(),
                seq: 2,
                kind: "context.compacted".into(),
                payload: serde_json::json!({"context_checkpoint_id": "ctx-2"}),
                created_at: "2026-11-11T00:00:02Z".into(),
            },
            Event {
                session_id: "ses-1".into(),
                seq: 3,
                kind: "context.restored".into(),
                payload: serde_json::json!({"checkpoint_id": "ctx-1"}),
                created_at: "2026-11-11T00:00:03Z".into(),
            },
        ];
        assert_eq!(
            active_context_checkpoint_id(&events).as_deref(),
            Some("ctx-2")
        );
    }

    #[test]
    fn empty_checkpoint_error_is_actionable() {
        let error = empty_context_checkpoint_error("ctx-missing");
        assert!(error.to_string().contains("ctx-missing"));
    }

    #[test]
    fn policy_boundaries_are_inclusive() {
        let ok = vp_protocol::types::ContextCheckpointPolicy {
            enabled: true,
            max_checkpoints: MAX_CONTEXT_CHECKPOINT_POLICY_ITEMS,
            max_age_days: MAX_CONTEXT_CHECKPOINT_POLICY_AGE_DAYS,
        };
        assert!(validate_context_checkpoint_policy(&ok).is_ok());
        let zero = vp_protocol::types::ContextCheckpointPolicy {
            enabled: true,
            max_checkpoints: 1,
            max_age_days: 0,
        };
        assert!(validate_context_checkpoint_policy(&zero).is_ok());
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    #[test]
    fn preview_collapses_whitespace_and_preserves_short_unicode() {
        assert_eq!(
            context_checkpoint_preview(Some("  one\ttwo\nthree  "), 80),
            "one two three"
        );
        assert_eq!(context_checkpoint_preview(Some("中🎯é"), 80), "中🎯é");
        let long = "中".repeat(100);
        let preview = context_checkpoint_preview(Some(&long), 10);
        assert_eq!(preview.chars().count(), 11);
        assert!(preview.starts_with("中中"));
        assert!(preview.ends_with('…'));
    }
}

#[cfg(test)]
mod structured_state_shrink_tests {
    use super::*;

    #[test]
    fn oversized_authoritative_state_is_shrunk_to_the_event_budget() {
        let checkpoint = ContextCheckpoint {
            id: "ctx-large-state".into(),
            session_id: "ses-1".into(),
            project_id: "prj-1".into(),
            label: "large".into(),
            mode: "manual".into(),
            summary: None,
            through_message_id: None,
            message_cursor: 0,
            plan_revision: 7,
            provider: "queue".into(),
            model: "test".into(),
            prompt_prefix_hash: "prefix".into(),
            worktree_head: "head".into(),
            tokens_before: 0,
            tokens_after: 0,
            structured_state: Some(ContextStructuredState {
                goal: "g".repeat(MAX_CONTEXT_CHECKPOINT_GOAL_CHARS),
                plan_revision: 7,
                active_task_id: Some("T7".into()),
                active_task_title: Some("t".repeat(300)),
                active_task_department: Some("d".repeat(200)),
                active_task_acceptance: (0..MAX_CONTEXT_CHECKPOINT_ACCEPTANCE_ITEMS)
                    .map(|index| format!("{index}-{}", "a".repeat(500)))
                    .collect(),
                active_task_write_scope: (0..MAX_CONTEXT_CHECKPOINT_WRITE_SCOPE_ITEMS)
                    .map(|index| format!("{index}-{}", "w".repeat(300)))
                    .collect(),
                recent_completed_task_ids: (0..16)
                    .map(|index| format!("{index}-{}", "r".repeat(200)))
                    .collect(),
                generated_at: "2026-11-11T00:00:00Z".into(),
            }),
            source_compaction_seq: None,
            automatic: false,
            created_at: String::new(),
        };
        let bounded = bound_context_checkpoint(checkpoint).unwrap();
        let state = bounded.structured_state.unwrap();
        assert_eq!(state.plan_revision, 7);
        assert_eq!(state.generated_at, "2026-11-11T00:00:00Z");
        assert!(
            serde_json::to_vec(&state).unwrap().len() <= MAX_CONTEXT_CHECKPOINT_STRUCTURED_BYTES
        );
    }
}

#[cfg(test)]
mod compaction_policy_tests {
    use super::*;

    #[test]
    fn one_megabyte_window_compacts_at_ninety_percent() {
        let policy = CompactionPolicy::derive(1_048_576, 4_096, 0);
        assert_eq!(policy.threshold, 943_718);
        assert_eq!(policy.hard_limit, 1_043_456);
        assert_eq!(policy.source(), "window_ratio");
        assert_eq!(
            policy.ratio_basis_points,
            DEFAULT_COMPACTION_WINDOW_RATIO_BASIS_POINTS
        );
        assert!(
            policy.threshold > policy.hard_limit * 3 / 4,
            "must not compact at the old 75% default"
        );
    }

    #[test]
    fn soft_context_budget_moves_threshold_not_the_hard_window() {
        let policy = CompactionPolicy::derive_with_budget(1_048_576, 4_096, 0, Some(65_536));
        assert_eq!(policy.window, 1_048_576);
        assert_eq!(policy.context_budget, Some(65_536));
        assert_eq!(policy.hard_limit, 1_043_456);
        assert_eq!(policy.threshold, 58_982);
        assert_eq!(policy.source(), "context_budget");

        let overridden =
            CompactionPolicy::derive_with_budget(1_048_576, 4_096, 10_000, Some(65_536));
        assert_eq!(overridden.threshold, 10_000);
        assert_eq!(overridden.source(), "environment_override");

        let ignored = CompactionPolicy::derive_with_budget(1_048_576, 4_096, 0, Some(2_000_000));
        assert_eq!(ignored.context_budget, None);
        assert_eq!(ignored.source(), "window_ratio");
    }

    #[test]
    fn one_hundred_twenty_eight_k_window_is_also_ninety_percent() {
        let policy = CompactionPolicy::derive(128_000, 4_096, 0);
        assert_eq!(policy.threshold, 115_200);
        assert_eq!(policy.hard_limit, 122_880);
        assert!(policy.threshold < policy.hard_limit);
    }

    #[test]
    fn small_windows_are_bounded_by_the_output_reserve() {
        let policy = CompactionPolicy::derive(8_000, 2_048, 0);
        assert_eq!(policy.hard_limit, 4_928);
        assert_eq!(policy.threshold, 4_928);
        assert!(policy.threshold <= policy.hard_limit);
    }

    #[test]
    fn explicit_override_wins_and_is_clamped_only_by_the_hard_limit() {
        let override_policy = CompactionPolicy::derive(1_000_000, 4_096, 10_000);
        assert_eq!(override_policy.threshold, 10_000);
        assert_eq!(override_policy.source(), "environment_override");
        assert_eq!(override_policy.ratio_basis_points, 0);

        let tiny = CompactionPolicy::derive(8_000, 2_048, 1);
        assert_eq!(
            tiny.threshold, 1,
            "tests and deliberate operators may force compaction"
        );

        let huge = CompactionPolicy::derive(8_000, 2_048, 99_999_999);
        assert_eq!(huge.threshold, tiny.hard_limit.max(1));
        assert_eq!(huge.threshold, huge.hard_limit);
    }

    #[test]
    fn zero_window_disables_automatic_management_and_keeps_the_override() {
        let disabled = CompactionPolicy::derive(0, 4_096, 50_000);
        assert_eq!(disabled.hard_limit, u64::MAX);
        assert_eq!(disabled.threshold, 50_000);
        assert_eq!(disabled.source(), "disabled");
        assert_eq!(disabled.ratio_basis_points, 0);
    }

    #[test]
    fn threshold_table_matches_the_lossless_plan() {
        for (window, output, expected_threshold, expected_source) in [
            (4_096u64, 1_024u64, 2_048u64, "window_ratio"),
            (16_384, 2_048, 13_312, "window_ratio"),
            (32_768, 4_096, 27_648, "window_ratio"),
            (65_536, 4_096, 58_982, "window_ratio"),
            (131_072, 8_192, 117_964, "window_ratio"),
            (262_144, 8_192, 235_929, "window_ratio"),
        ] {
            let policy = CompactionPolicy::derive(window, output, 0);
            assert_eq!(
                policy.threshold, expected_threshold,
                "window {window} output {output}"
            );
            assert_eq!(policy.source(), expected_source);
            assert!(policy.threshold <= policy.hard_limit);
        }
    }

    #[test]
    fn payload_is_bounded_and_deterministic() {
        let policy = CompactionPolicy::derive(128_000, 4_096, 0);
        let payload = policy.payload();
        assert_eq!(payload["window_tokens"], 128_000);
        assert_eq!(payload["threshold_tokens"], 115_200);
        assert_eq!(payload["source"], "window_ratio");
        assert!(payload.get("summary").is_none());
    }
}

#[cfg(test)]
mod tiny_window_bound_tests {
    use super::*;

    #[test]
    fn hard_limit_never_exceeds_a_positive_window() {
        for window in [1u64, 2, 16, 500, 1_024, 4_096] {
            let policy = CompactionPolicy::derive(window, 4_096, 0);
            assert!(
                policy.hard_limit <= window,
                "window {window} hard_limit {}",
                policy.hard_limit
            );
            assert!(policy.threshold <= policy.hard_limit);
        }
    }
}
