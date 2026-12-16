use super::*;

/// Bounded reorientation reminder cadence. `0` disables the nudge. The default
/// is deliberately conservative; the message is tail-only and appends no plan,
/// budget, or approval authority.
pub(super) fn focus_nudge_turns() -> u32 {
    std::env::var("VERLINPARK_FOCUS_NUDGE_TURNS")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(6)
        .min(50)
}

pub(super) fn focus_nudge_text(
    session: &Session,
    spec: &AgentSpec,
    contract: Option<&crate::contract::TaskContract>,
    readiness: Option<&vp_protocol::types::ReadinessSnapshot>,
) -> String {
    let goal = truncate_chars(session.goal.trim(), 300);
    let mut text = format!("[focus] Reorient before the next action. Objective: {goal}");
    if let Some(task_id) = spec.task_id.as_deref() {
        text.push_str(&format!(" Task: {task_id}"));
        if let Some(title) = spec.title.as_deref() {
            text.push_str(&format!(" ({title})"));
        }
    }
    let paths = contract
        .map(|contract| {
            contract
                .allowed_paths
                .iter()
                .take(6)
                .cloned()
                .collect::<Vec<_>>()
        })
        .filter(|paths| !paths.is_empty())
        .unwrap_or_else(|| spec.write_scope.iter().take(6).cloned().collect());
    if !paths.is_empty() {
        text.push_str(&format!(" Write scope: {}.", paths.join(", ")));
    }
    if let Some(contract) = contract {
        let acceptance = contract
            .acceptance
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>();
        if !acceptance.is_empty() {
            text.push_str(&format!(" Acceptance evidence: {}.", acceptance.join("; ")));
        }
    }
    if let Some(readiness) = readiness {
        text.push_str(&focus_evidence_text(readiness));
    }
    text.push_str(
        " Evidence rule: use tools before claiming results; never claim tests, commits, or merges you did not run or create. Next: state the current evidence, the next concrete action, and any blocker.",
    );
    truncate_chars(&text, 1_200)
}

/// Compact, deterministic evidence summary for the focus nudge. It is derived
/// read-only state: a missing field is omitted rather than guessed, and a
/// failed test is stated as `FAILED` so the agent cannot accidentally treat a
/// stale or failing check as success.
pub(super) fn focus_evidence_text(readiness: &vp_protocol::types::ReadinessSnapshot) -> String {
    let mut parts = vec![format!("level={}", readiness.level)];
    if let Some(test) = readiness.latest_test.as_deref() {
        let verdict = match readiness.latest_test_passed {
            Some(true) => "passed",
            Some(false) => "FAILED",
            None => "unknown",
        };
        parts.push(format!("tests={verdict} ({})", truncate_chars(test, 80)));
    }
    if let Some(verifier) = readiness.verifier.as_deref() {
        parts.push(format!("verifier={}", truncate_chars(verifier, 60)));
    }
    if let Some(merge) = readiness.merge.as_deref() {
        parts.push(format!("merge={}", truncate_chars(merge, 40)));
    }
    if !readiness.blockers.is_empty() {
        let blockers = readiness
            .blockers
            .iter()
            .take(2)
            .map(|blocker| truncate_chars(blocker, 120))
            .collect::<Vec<_>>()
            .join("; ");
        parts.push(format!("blockers={blockers}"));
    }
    if !readiness.changed_paths.is_empty() {
        parts.push(format!(
            "session_changed_paths={}",
            readiness.changed_paths.len()
        ));
    }
    if !readiness.remaining_work.is_empty() {
        parts.push(format!("open_tasks={}", readiness.remaining_work.len()));
    }
    format!(" Evidence snapshot (session-level): {}.", parts.join("; "))
}

pub(super) fn truncate_chars(value: &str, limit: usize) -> String {
    let mut chars = value.chars();
    let truncated = chars.by_ref().take(limit).collect::<String>();
    if chars.next().is_some() {
        format!("{truncated}…")
    } else {
        truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn readiness() -> vp_protocol::types::ReadinessSnapshot {
        vp_protocol::types::ReadinessSnapshot {
            session_id: "ses-1".into(),
            level: "blocked".into(),
            shippable: false,
            mergeable: false,
            latest_commit: Some("abc123".into()),
            latest_test: Some("test failed · 2026-12-10T00:00:00Z".into()),
            latest_test_passed: Some(false),
            verifier: Some("approved · queue entry".into()),
            merge: Some("conflict".into()),
            changed_paths: vec!["src/lib.rs".into(), "src/main.rs".into()],
            remaining_work: vec!["T1: running".into(), "T2: pending".into()],
            blockers: vec![
                "merge queue T1 conflict: rebase required".into(),
                "1 pending approval(s) require operator attention".into(),
            ],
            partial_delivery: None,
            generated_at: "2026-12-10T00:00:00Z".into(),
        }
    }

    #[test]
    fn focus_evidence_marks_failed_tests_and_blockers() {
        let text = focus_evidence_text(&readiness());
        assert!(text.contains("Evidence snapshot (session-level): level=blocked"));
        assert!(text.contains("tests=FAILED"));
        assert!(text.contains("verifier=approved"));
        assert!(text.contains("merge=conflict"));
        assert!(text.contains("blockers=merge queue T1 conflict"));
        assert!(text.contains("session_changed_paths=2"));
        assert!(text.contains("open_tasks=2"));
        assert!(text.chars().count() <= 1_000, "{text}");
    }

    #[test]
    fn focus_evidence_omits_absent_fields() {
        let mut snapshot = readiness();
        snapshot.level = "none".into();
        snapshot.latest_test = None;
        snapshot.latest_test_passed = None;
        snapshot.verifier = None;
        snapshot.merge = None;
        snapshot.changed_paths.clear();
        snapshot.remaining_work.clear();
        snapshot.blockers.clear();
        let text = focus_evidence_text(&snapshot);
        assert_eq!(text, " Evidence snapshot (session-level): level=none.");
        assert!(!text.contains("tests="));
        assert!(!text.contains("blockers="));
    }
}
