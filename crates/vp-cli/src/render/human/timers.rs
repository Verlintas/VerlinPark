//! Human-readable timer continuation view.
//!
//! A timer is an ordinary deferred continuation whose body starts with
//! `[timer]` or `[timer:<label>]`. The daemon has no timer-specific RPC, so the
//! view calls `session.continuations` and filters client-side. Timer rows stay
//! on the normal continuation path: this module never creates, delivers, or
//! reschedules one, and `--cancel` uses `session.continuation.cancel`.

use super::*;

/// Longest note fragment rendered on the one-line timer row.
const NOTE_LIMIT: usize = 80;

/// True when a continuation body is a timer body.
fn is_timer_body(body: &str) -> bool {
    body.starts_with("[timer]") || body.starts_with("[timer:")
}

/// True when a timer status can still act (`pending`, `ready`, `delivering`).
fn is_active_timer_status(status: &str) -> bool {
    matches!(status, "pending" | "ready" | "delivering")
}

/// Label from `[timer:<label>] ...`, if the marker carries a non-empty label.
fn timer_label(body: &str) -> Option<&str> {
    let rest = body.strip_prefix("[timer:")?;
    let end = rest.find(']')?;
    let label = &rest[..end];
    (!label.is_empty()).then_some(label)
}

/// Note text after the timer marker, trimmed. A malformed marker without a
/// closing bracket keeps the remainder instead of panicking.
fn timer_note(body: &str) -> &str {
    let rest = if let Some(rest) = body.strip_prefix("[timer:") {
        match rest.find(']') {
            Some(end) => &rest[end + 1..],
            None => rest,
        }
    } else if let Some(rest) = body.strip_prefix("[timer]") {
        rest
    } else {
        body
    };
    rest.trim()
}

/// Filter a `session.continuations` result down to timer rows, preserving the
/// RPC envelope. `all` keeps terminal statuses; otherwise only active timers
/// remain. `limit` bounds the emitted rows after filtering.
pub(crate) fn timer_list_result(value: &Value, all: bool, limit: u32) -> Value {
    let Some(rows) = value.get("continuations").and_then(Value::as_array) else {
        return value.clone();
    };
    let filtered: Vec<Value> = rows
        .iter()
        .filter(|row| {
            row.get("body")
                .and_then(Value::as_str)
                .is_some_and(is_timer_body)
        })
        .filter(|row| {
            all || row
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(is_active_timer_status)
        })
        .take(limit as usize)
        .cloned()
        .collect();
    let mut result = value.clone();
    if let Some(object) = result.as_object_mut() {
        object.insert("continuations".to_string(), Value::Array(filtered));
    }
    result
}

/// Render the timer list (and the empty state). Returns `None` for unrelated
/// JSON so the shared renderer can keep trying.
fn timer_lines(value: &Value) -> Option<Vec<String>> {
    let continuations = value.get("continuations")?.as_array()?;
    if continuations.is_empty() {
        return Some(vec!["No timer continuations.".to_string()]);
    }
    let mut lines = Vec::with_capacity(continuations.len());
    for row in continuations {
        let id = row.get("id").and_then(Value::as_str).unwrap_or("?");
        let status = row.get("status").and_then(Value::as_str).unwrap_or("?");
        let body = row.get("body").and_then(Value::as_str).unwrap_or("");
        let mut parts = vec![short_id(id), status.to_string()];
        if let Some(label) = timer_label(body) {
            parts.push(format!("label={label}"));
        }
        let deadline = row
            .get("deadline_at")
            .and_then(Value::as_str)
            .unwrap_or("-");
        parts.push(format!("deadline={deadline}"));
        if let Some(every) = row.get("recurrence_every_secs").and_then(Value::as_u64) {
            let max = row
                .get("recurrence_max_runs")
                .and_then(Value::as_u64)
                .unwrap_or(1);
            parts.push(format!("every {every}s × {max}"));
        }
        let run_count = row.get("run_count").and_then(Value::as_u64).unwrap_or(0);
        let max_runs = row
            .get("recurrence_max_runs")
            .and_then(Value::as_u64)
            .unwrap_or(1);
        parts.push(format!("run {run_count}/{max_runs}"));
        let note = timer_note(body);
        if !note.is_empty() {
            parts.push(truncate(note, NOTE_LIMIT));
        }
        if let Some(error) = row
            .get("last_error")
            .and_then(Value::as_str)
            .filter(|error| !error.trim().is_empty())
        {
            parts.push(format!("error={}", truncate(error, NOTE_LIMIT)));
        }
        lines.push(parts.join("  "));
    }
    Some(lines)
}

/// Render one `session.continuation.cancel` result.
fn cancel_lines(value: &Value) -> Option<Vec<String>> {
    let cancelled = value.get("cancelled")?.as_bool()?;
    let continuation = value.get("continuation")?;
    let id = continuation
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("?");
    let status = continuation
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("?");
    Some(vec![format!(
        "cancelled={cancelled}  id={id}  status={status}"
    )])
}

/// Render a timer list or cancel result. Returns `false` for unrelated JSON.
pub(crate) fn print(value: &Value) -> bool {
    let Some(lines) = timer_lines(value).or_else(|| cancel_lines(value)) else {
        return false;
    };
    for line in lines {
        println!("{line}");
    }
    true
}

fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}

fn truncate(value: &str, limit: usize) -> String {
    let trimmed = value.trim();
    let mut truncated: String = trimmed.chars().take(limit).collect();
    if trimmed.chars().count() > limit {
        truncated.push('…');
    }
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn timer_body_filter_accepts_marked_bodies_only() {
        assert!(is_timer_body("[timer] check the build"));
        assert!(is_timer_body("[timer:nightly] check the build"));
        assert!(is_timer_body("[timer:label]"));
        assert!(!is_timer_body("plain continuation body"));
        assert!(!is_timer_body("[timerish] no marker"));
        assert!(!is_timer_body(" [timer] leading space"));
        assert!(!is_timer_body(""));
    }

    #[test]
    fn timer_label_and_note_are_parsed_from_the_marker() {
        assert_eq!(timer_label("[timer:nightly] ping"), Some("nightly"));
        assert_eq!(timer_label("[timer] ping"), None);
        assert_eq!(timer_label("[timer:] empty label"), None);
        assert_eq!(
            timer_note("[timer] ping the operator "),
            "ping the operator"
        );
        assert_eq!(timer_note("[timer:nightly] ping"), "ping");
        // A malformed marker without a closing bracket keeps the remainder.
        assert_eq!(timer_note("[timer:nightly ping"), "nightly ping");
        assert_eq!(timer_note("plain"), "plain");
    }

    #[test]
    fn timer_filter_keeps_marked_rows_and_drops_unrelated_bodies() {
        let value = json!({
            "session_id": "ses-1",
            "continuations": [
                {"id": "t1", "body": "[timer] check", "status": "pending"},
                {"id": "t2", "body": "[timer:nightly] again", "status": "delivered"},
                {"id": "t3", "body": "[timer] later", "status": "delivering"},
                {"id": "c1", "body": "plain prompt", "status": "pending"}
            ]
        });

        let active = timer_list_result(&value, false, 100);
        let active_ids = row_ids(&active);
        assert_eq!(active_ids, ["t1", "t3"]);
        assert_eq!(active["session_id"], "ses-1");

        let all = timer_list_result(&value, true, 100);
        assert_eq!(row_ids(&all), ["t1", "t2", "t3"]);

        let limited = timer_list_result(&value, true, 2);
        assert_eq!(row_ids(&limited), ["t1", "t2"]);
    }

    #[test]
    fn timer_filter_is_inert_for_non_list_results() {
        let cancel = json!({"cancelled": true, "continuation": {"id": "t1"}});
        assert_eq!(timer_list_result(&cancel, false, 10), cancel);
    }

    #[test]
    fn timer_lines_show_active_terminal_and_recurring_rows() {
        let value = json!({
            "session_id": "ses-1",
            "continuations": [
                {
                    "id": "aaaaaaaa-1111-2222-3333-444444444444",
                    "body": "[timer:nightly] run the checks",
                    "status": "pending",
                    "deadline_at": "2026-12-10T01:00:00Z",
                    "recurrence_every_secs": 600,
                    "recurrence_max_runs": 5,
                    "run_count": 2
                },
                {
                    "id": "bbbbbbbb-1111-2222-3333-444444444444",
                    "body": "[timer] one shot",
                    "status": "delivered",
                    "deadline_at": "2026-12-09T01:00:00Z",
                    "recurrence_max_runs": 1,
                    "run_count": 1
                },
                {
                    "id": "cccccccc-1111-2222-3333-444444444444",
                    "body": "[timer:retry] retry the build",
                    "status": "cancelled",
                    "last_error": "operator cancelled"
                }
            ]
        });

        let lines = timer_lines(&value).expect("timer list");
        assert_eq!(lines.len(), 3);

        let active = &lines[0];
        assert!(active.starts_with("aaaaaaaa"));
        assert!(active.contains("pending"));
        assert!(active.contains("label=nightly"));
        assert!(active.contains("deadline=2026-12-10T01:00:00Z"));
        assert!(active.contains("every 600s × 5"));
        assert!(active.contains("run 2/5"));
        assert!(active.contains("run the checks"));

        let terminal = &lines[1];
        assert!(terminal.starts_with("bbbbbbbb"));
        assert!(terminal.contains("delivered"));
        assert!(terminal.contains("run 1/1"));
        assert!(!terminal.contains("every "));
        assert!(terminal.contains("one shot"));

        let cancelled = &lines[2];
        assert!(cancelled.contains("cancelled"));
        assert!(cancelled.contains("deadline=-"));
        assert!(cancelled.contains("error=operator cancelled"));
    }

    #[test]
    fn timer_lines_bound_long_notes() {
        let body = format!("[timer] {}", "x".repeat(200));
        let value = json!({
            "session_id": "ses-1",
            "continuations": [{"id": "t1", "body": body, "status": "pending"}]
        });
        let line = &timer_lines(&value).unwrap()[0];
        assert!(line.contains(&"x".repeat(NOTE_LIMIT)));
        assert!(!line.contains(&"x".repeat(NOTE_LIMIT + 1)));
        assert!(line.contains('…'));
    }

    #[test]
    fn timer_lines_show_the_empty_state_and_cancel_result() {
        let empty = json!({"session_id": "ses-1", "continuations": []});
        assert_eq!(
            timer_lines(&empty).unwrap(),
            vec!["No timer continuations.".to_string()]
        );
        assert!(timer_lines(&json!({"unrelated": true})).is_none());

        let cancel = json!({
            "cancelled": true,
            "continuation": {"id": "t1", "status": "cancelled"}
        });
        assert_eq!(
            cancel_lines(&cancel).unwrap(),
            vec!["cancelled=true  id=t1  status=cancelled".to_string()]
        );
        assert!(cancel_lines(&json!({"cancelled": true})).is_none());
    }

    fn row_ids(value: &Value) -> Vec<&str> {
        value["continuations"]
            .as_array()
            .expect("continuations array")
            .iter()
            .map(|row| row["id"].as_str().expect("row id"))
            .collect()
    }
}
