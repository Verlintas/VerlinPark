//! Human-readable `session.review` packet and Markdown export confirmation.

use super::*;

pub(crate) fn print(value: &Value) -> bool {
    let Some(lines) = review_lines(value) else {
        return false;
    };
    for line in lines {
        println!("{line}");
    }
    true
}

pub(crate) fn review_lines(value: &Value) -> Option<Vec<String>> {
    if let Some(review) = value.get("review").filter(|value| value.is_object()) {
        return Some(packet_lines(review));
    }
    if value.get("written").and_then(Value::as_bool) == Some(true)
        && let Some(output) = value.get("output").and_then(Value::as_str)
    {
        let bytes = value.get("bytes").and_then(Value::as_u64).unwrap_or(0);
        let session = value
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or("-");
        return Some(vec![format!(
            "review: wrote {bytes} byte(s) of Markdown for session {session} to {output}"
        )]);
    }
    None
}

fn packet_lines(review: &Value) -> Vec<String> {
    let session_id = review
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("?");
    let snapshot = review.get("snapshot").filter(|value| value.is_object());
    let summary = review.get("summary").filter(|value| value.is_object());
    let mut lines = vec![format!(
        "review: session={session_id} project={} authority={} generated={}",
        review
            .get("project_id")
            .and_then(Value::as_str)
            .unwrap_or("?"),
        review
            .get("authority")
            .and_then(Value::as_str)
            .unwrap_or("?"),
        review
            .get("generated_at")
            .and_then(Value::as_str)
            .unwrap_or("?")
    )];
    let not_authority = review
        .get("not_authority_for")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_else(|| "-".to_string());
    lines.push(format!(
        "  not authority for: {not_authority} · read-only evidence only"
    ));

    if let Some(snapshot) = snapshot {
        lines.push(format!(
            "  snapshot: status={} session={} branch={} base={} head={} dirty={} worktree={} imported={} plan_rev={} events={}",
            section_status(snapshot),
            snapshot
                .get("session_status")
                .and_then(Value::as_str)
                .unwrap_or("?"),
            snapshot
                .get("branch")
                .and_then(Value::as_str)
                .unwrap_or("-"),
            short_hash(snapshot.get("base_commit")),
            short_hash(snapshot.get("worktree_head")),
            boolean(snapshot.get("dirty")),
            boolean(snapshot.get("worktree_present")),
            boolean(snapshot.get("imported")),
            number(snapshot.get("plan_revision")),
            number(snapshot.get("event_count"))
        ));
        lines.push(format!(
            "    tasks: {} total · {} completed · {} failed · {} blocked",
            number(snapshot.get("task_total")),
            number(snapshot.get("task_completed")),
            number(snapshot.get("task_failed")),
            number(snapshot.get("task_blocked"))
        ));
    }
    if let Some(summary) = summary {
        if let Some(headline) = summary.get("headline").and_then(Value::as_str) {
            lines.push(format!("  summary: {headline}"));
        }
        if let Some(diagnosis) = summary.get("diagnosis_reason").and_then(Value::as_str) {
            lines.push(format!("  diagnosis: {diagnosis}"));
        }
        if let Some(blockers) = summary.get("blockers").and_then(Value::as_array)
            && !blockers.is_empty()
        {
            lines.push(format!(
                "  blockers: {}",
                blockers
                    .iter()
                    .filter_map(Value::as_str)
                    .take(6)
                    .collect::<Vec<_>>()
                    .join(" · ")
            ));
        }
    }

    for name in [
        "diff",
        "tests",
        "verifier",
        "merge",
        "effects",
        "diagnosis",
        "attention",
        "contract",
        "compatibility",
        "budget",
        "usage",
        "cache",
        "citations",
        "tasks",
    ] {
        let Some(section) = review.get(name).filter(|value| value.is_object()) else {
            lines.push(format!("  {name}: unavailable"));
            continue;
        };
        let mut line = format!("  {name}: {}", section_status(section));
        if let Some(error) = section.get("error").and_then(Value::as_str)
            && !error.is_empty()
        {
            line.push_str(&format!(" · {error}"));
        }
        lines.push(line);
    }
    if let Some(attention) = review.get("attention").filter(|value| value.is_object()) {
        lines.push(format!(
            "    attention: {} pending approval(s) · {} open gate(s)",
            number(attention.get("pending_approvals")),
            number(attention.get("open_gates"))
        ));
    }
    if let Some(merge) = review.get("merge").filter(|value| value.is_object()) {
        lines.push(format!(
            "    merge queue: {} total · {} merged · {} conflict(s) · latest {}",
            number(merge.get("total")),
            number(merge.get("merged")),
            number(merge.get("conflicts")),
            merge
                .get("latest_status")
                .and_then(Value::as_str)
                .unwrap_or("-")
        ));
    }
    if let Some(verifier) = review.get("verifier").filter(|value| value.is_object()) {
        lines.push(format!(
            "    verifier evidence: {} verdict(s) · {} approved · {} rejected",
            number(verifier.get("count")),
            number(verifier.get("approvals")),
            number(verifier.get("rejections"))
        ));
    }
    if let Some(tasks) = review.get("tasks").filter(|value| value.is_object()) {
        let mut line = format!(
            "    plan tasks: {} shown of {} total",
            number(tasks.get("count")),
            number(tasks.get("total"))
        );
        if boolean(tasks.get("truncated")) {
            line.push_str(" · truncated");
        }
        lines.push(line);
        let pairs = tasks
            .get("entries")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .take(5)
                    .filter_map(|entry| {
                        let task_id = entry.get("task_id").and_then(Value::as_str)?;
                        let status = entry.get("status").and_then(Value::as_str).unwrap_or("?");
                        Some(format!("{task_id}={status}"))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if !pairs.is_empty() {
            lines.push(format!("    task rows: {}", pairs.join(" · ")));
        }
    }
    if let Some(effects) = review.get("effects").filter(|value| value.is_object()) {
        lines.push(format!(
            "    effects: blocked={} · intent={} · unknown={}",
            boolean(effects.get("blocked")),
            effects
                .get("counts")
                .map(|counts| number(counts.get("intent")))
                .unwrap_or_else(|| "0".to_string()),
            effects
                .get("counts")
                .map(|counts| number(counts.get("unknown")))
                .unwrap_or_else(|| "0".to_string())
        ));
    }
    if let Some(warnings) = review
        .get("warnings")
        .and_then(|warnings| warnings.get("warnings"))
        .and_then(Value::as_array)
    {
        for warning in warnings.iter().filter_map(Value::as_str).take(12) {
            lines.push(format!("  warning: {warning}"));
        }
        if review
            .get("warnings")
            .and_then(|warnings| warnings.get("truncated"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            lines.push("  warning: … more warnings omitted".to_string());
        }
    }
    lines.push(
        "  evidence only: this view does not approve work, replace a Verifier verdict, merge, or authorize shipping"
            .to_string(),
    );
    lines
}

fn section_status(section: &Value) -> &str {
    section
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unavailable")
}

fn short_hash(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|value| value.chars().take(12).collect::<String>())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "-".to_string())
}

fn number(value: Option<&Value>) -> String {
    value
        .and_then(|value| value.as_u64().map(|value| value.to_string()))
        .unwrap_or_else(|| "0".to_string())
}

fn boolean(value: Option<&Value>) -> bool {
    value.and_then(Value::as_bool).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn review_human_lines_render_sections_and_authority() {
        let value = json!({
            "review": {
                "schema": "verlinpark.session_review/v1",
                "session_id": "ses-1",
                "project_id": "prj-1",
                "generated_at": "2026-12-09T00:00:00Z",
                "authority": "read_only_evidence",
                "not_authority_for": ["approval", "verifier_verdict", "merge", "shipping"],
                "snapshot": {
                    "status": "partial",
                    "session_status": "imported",
                    "branch": "verlinpark/session",
                    "base_commit": "aaaaaaaaaaaaaaaa",
                    "dirty": false,
                    "worktree_present": false,
                    "imported": true,
                    "task_total": 1
                },
                "summary": {"status": "partial", "headline": "session imported · readiness unavailable"},
                "diff": {"status": "partial", "error": "imported archive: worktree not restored"},
                "attention": {"status": "ok", "pending_approvals": 2, "open_gates": 1},
                "merge": {"status": "ok", "total": 2, "merged": 1, "conflicts": 0, "latest_status": "merged"},
                "verifier": {"status": "ok", "count": 1, "approvals": 1, "rejections": 0},
                "effects": {"status": "ok", "blocked": false, "counts": {"intent": 0, "unknown": 0}},
                "warnings": {"status": "ok", "warnings": ["imported archive"], "truncated": false}
            },
            "markdown": "# Session review\n"
        });
        let lines = review_lines(&value).expect("review lines");
        assert!(lines[0].contains("authority=read_only_evidence"));
        assert!(lines.iter().any(|line| line.contains("not authority for")));
        assert!(lines.iter().any(|line| line.contains("diff: partial")));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("attention: 2 pending"))
        );
        assert!(lines.iter().any(|line| line.contains("evidence only")));
    }

    #[test]
    fn review_human_lines_render_plan_task_summary() {
        let value = json!({
            "review": {
                "schema": "verlinpark.session_review/v1",
                "session_id": "ses-1",
                "project_id": "prj-1",
                "generated_at": "2026-12-10T00:00:00Z",
                "authority": "read_only_evidence",
                "not_authority_for": ["approval", "verifier_verdict", "merge", "shipping"],
                "summary": {"status": "ok", "headline": "session idle"},
                "tasks": {
                    "status": "ok",
                    "count": 2,
                    "total": 5,
                    "truncated": true,
                    "entries": [
                        {"task_id": "T1", "status": "completed"},
                        {"task_id": "T2", "status": "running"}
                    ]
                }
            },
            "markdown": "# Session review\n"
        });
        let lines = review_lines(&value).expect("review lines");
        assert!(lines.iter().any(|line| line == "  tasks: ok"));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("plan tasks: 2 shown of 5 total · truncated"))
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("task rows: T1=completed · T2=running"))
        );
        assert!(
            !lines
                .iter()
                .any(|line| line.contains("title") || line.contains("acceptance")),
            "human summary must not dump per-task detail"
        );
    }

    #[test]
    fn review_output_confirmation_renders() {
        let lines = review_lines(&json!({
            "session_id": "ses-1",
            "output": "/tmp/review.md",
            "bytes": 42,
            "written": true
        }))
        .expect("confirmation");
        assert!(lines[0].contains("wrote 42 byte(s)"));
        assert!(lines[0].contains("/tmp/review.md"));
    }
}
