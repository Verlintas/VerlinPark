use super::*;

use std::collections::BTreeMap;

const TIMER_MIN_SECS: u64 = 30;
const TIMER_MAX_SECS: u64 = 7 * 24 * 60 * 60;
const TIMER_MAX_ACTIVE: usize = 8;
const TIMER_MAX_NOTE_CHARS: usize = vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS;
const TIMER_MAX_LABEL_CHARS: usize = 100;
const TIMER_MAX_ID_CHARS: usize = 200;
const TIMER_MAX_LIST: usize = 50;
const TIMER_DEFAULT_MAX_RUNS: u32 = 10;
const TIMER_MAX_RUNS: u32 = 100;

#[derive(Debug, PartialEq, Eq)]
struct TimerRequest {
    seconds: u64,
    note: String,
    label: Option<String>,
    every_secs: Option<u64>,
    max_runs: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
enum TimerAction {
    Set(TimerRequest),
    List,
    Cancel {
        timer_id: Option<String>,
        label: Option<String>,
    },
}

pub(in crate::agent) async fn run_timer_tool(
    engine: &Engine,
    session: &Session,
    _spec: &AgentSpec,
    input: &Value,
) -> ToolOutput {
    let action = match parse_timer_action(input) {
        Ok(action) => action,
        Err(error) => {
            return ToolOutput::error_coded(
                "timer",
                crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
                error,
            );
        }
    };
    let continuations = match load_timer_continuations(engine, &session.id).await {
        Ok(continuations) => continuations,
        Err(error) => {
            return ToolOutput::error_coded(
                "timer",
                crate::tooling::errors::ToolErrorCode::TOOL_FAILED,
                format!("could not inspect timers: {error}"),
            );
        }
    };
    match action {
        TimerAction::List => list_timers(continuations),
        TimerAction::Cancel { timer_id, label } => {
            cancel_timer(engine, session, continuations, timer_id, label).await
        }
        TimerAction::Set(request) => set_timer(engine, session, continuations, request).await,
    }
}

async fn set_timer(
    engine: &Engine,
    session: &Session,
    continuations: Vec<vp_protocol::types::SessionContinuation>,
    request: TimerRequest,
) -> ToolOutput {
    let active = active_timers(&continuations);
    if active.len() >= TIMER_MAX_ACTIVE {
        return ToolOutput::error_coded(
            "timer",
            crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
            format!("at most {TIMER_MAX_ACTIVE} timers may be active in one session"),
        );
    }
    if let Some(label) = request.label.as_deref()
        && active
            .iter()
            .any(|continuation| timer_label(&continuation.body) == Some(label))
    {
        return ToolOutput::error_coded(
            "timer",
            crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
            format!("a timer with label '{label}' is already active"),
        );
    }
    let body = match request.label.as_deref() {
        Some(label) => format!("[timer:{label}] {}", request.note),
        None => format!("[timer] {}", request.note),
    };
    let recurring = request.every_secs.is_some();
    match engine
        .defer_session(
            &session.id,
            &body,
            Vec::new(),
            None,
            None,
            Some(request.seconds),
            Some(3),
            request.every_secs,
            request
                .every_secs
                .map(|_| request.max_runs.unwrap_or(TIMER_DEFAULT_MAX_RUNS)),
            None,
        )
        .await
    {
        Ok(result) => {
            let message = if let Some(every_secs) = request.every_secs {
                format!(
                    "repeating timer set for {} seconds (every {} seconds, up to {} runs); it will wake the session when idle",
                    request.seconds, every_secs, result.continuation.recurrence_max_runs
                )
            } else {
                format!(
                    "timer set for {} seconds; it will wake the session when idle",
                    request.seconds
                )
            };
            ToolOutput::ok_structured(
                message,
                serde_json::json!({
                    "action": "set",
                    "timer_id": result.continuation.id,
                    "deadline_at": result.continuation.deadline_at,
                    "seconds": request.seconds,
                    "label": request.label,
                    "recurring": recurring,
                    "every_secs": request.every_secs,
                    "max_runs": if recurring {
                        serde_json::json!(result.continuation.recurrence_max_runs)
                    } else {
                        Value::Null
                    },
                }),
            )
        }
        Err(error) => ToolOutput::error_coded(
            "timer",
            crate::tooling::errors::ToolErrorCode::TOOL_FAILED,
            format!("could not set timer: {error}"),
        ),
    }
}

fn list_timers(continuations: Vec<vp_protocol::types::SessionContinuation>) -> ToolOutput {
    let timers = continuations
        .iter()
        .filter(|continuation| is_timer_body(&continuation.body))
        .collect::<Vec<_>>();
    let active_count = timers.iter().filter(|timer| is_active(timer)).count();
    let truncated = timers.len() > TIMER_MAX_LIST;
    let rows = timers
        .iter()
        .take(TIMER_MAX_LIST)
        .map(|continuation| timer_summary(continuation))
        .collect::<Vec<_>>();
    let message = format!(
        "{} timer(s), {} active{}",
        timers.len(),
        active_count,
        if truncated {
            format!("; showing the first {TIMER_MAX_LIST}")
        } else {
            String::new()
        }
    );
    ToolOutput::ok_structured(
        message,
        serde_json::json!({
            "action": "list",
            "count": timers.len(),
            "active_count": active_count,
            "truncated": truncated,
            "timers": rows,
        }),
    )
}

async fn cancel_timer(
    engine: &Engine,
    session: &Session,
    continuations: Vec<vp_protocol::types::SessionContinuation>,
    timer_id: Option<String>,
    label: Option<String>,
) -> ToolOutput {
    let matches = continuations
        .iter()
        .filter(|continuation| {
            is_timer_body(&continuation.body)
                && timer_id.as_deref().is_none_or(|id| continuation.id == id)
                && label
                    .as_deref()
                    .is_none_or(|label| timer_label(&continuation.body) == Some(label))
        })
        .collect::<Vec<_>>();
    let Some(timer) = matches
        .iter()
        .copied()
        .find(|continuation| is_active(continuation))
        .or_else(|| matches.first().copied())
    else {
        return ToolOutput::error_coded(
            "timer",
            crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
            "no timer matches the requested id or label",
        );
    };
    if !is_active(timer) {
        return ToolOutput::error_coded(
            "timer",
            crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
            format!(
                "timer {} is {} and can no longer be cancelled",
                timer.id, timer.status
            ),
        );
    }
    match engine
        .cancel_session_continuation_with_reason(&timer.id, "cancelled by the Leader timer tool")
        .await
    {
        Ok(Some(_)) => {
            let id = timer.id.clone();
            let label = timer_label(&timer.body).map(str::to_string);
            ToolOutput::ok_structured(
                format!("timer cancelled (session {})", session.id),
                serde_json::json!({
                    "action": "cancel",
                    "timer_id": id,
                    "label": label,
                    "status": "cancelled",
                }),
            )
        }
        Ok(None) => ToolOutput::error_coded(
            "timer",
            crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
            format!("timer {} is no longer cancellable", timer.id),
        ),
        Err(error) => ToolOutput::error_coded(
            "timer",
            crate::tooling::errors::ToolErrorCode::TOOL_FAILED,
            format!("could not cancel timer: {error}"),
        ),
    }
}

fn timer_summary(continuation: &vp_protocol::types::SessionContinuation) -> Value {
    serde_json::json!({
        "timer_id": continuation.id,
        "label": timer_label(&continuation.body),
        "note": timer_note(&continuation.body),
        "status": continuation.status,
        "deadline_at": continuation.deadline_at,
        "created_at": continuation.created_at,
        "recurring": continuation.recurrence_every_secs.is_some(),
        "every_secs": continuation.recurrence_every_secs,
        "max_runs": continuation.recurrence_max_runs,
        "run_count": continuation.run_count,
        "attempts": continuation.attempts,
    })
}

fn is_timer_body(body: &str) -> bool {
    body.starts_with("[timer]") || body.starts_with("[timer:")
}

fn is_active(continuation: &vp_protocol::types::SessionContinuation) -> bool {
    matches!(
        continuation.status.as_str(),
        "pending" | "ready" | "delivering"
    )
}

/// Load a deterministic timer view. The store returns the oldest page first, so
/// query each active status separately: a long history of delivered rows must
/// not hide a live timer outside the default page.
async fn load_timer_continuations(
    engine: &Engine,
    session_id: &str,
) -> Result<Vec<vp_protocol::types::SessionContinuation>> {
    let mut by_id = BTreeMap::new();
    for status in [None, Some("pending"), Some("ready"), Some("delivering")] {
        let page = engine
            .session_continuations(session_id, status, Some(2_000))
            .await?;
        for continuation in page.continuations {
            by_id.insert(continuation.id.clone(), continuation);
        }
    }
    let mut continuations = by_id.into_values().collect::<Vec<_>>();
    continuations.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(continuations)
}

fn active_timers(
    continuations: &[vp_protocol::types::SessionContinuation],
) -> Vec<&vp_protocol::types::SessionContinuation> {
    continuations
        .iter()
        .filter(|continuation| is_timer_body(&continuation.body) && is_active(continuation))
        .collect()
}

/// Body format is `[timer] note` or `[timer:<label>] note`.
fn timer_label(body: &str) -> Option<&str> {
    let rest = body.strip_prefix("[timer:")?;
    let (label, _) = rest.split_once(']')?;
    (!label.is_empty()).then_some(label)
}

fn timer_note(body: &str) -> &str {
    body.split_once(']')
        .map(|(_, note)| note.trim())
        .unwrap_or_default()
}

fn parse_timer_action(input: &Value) -> std::result::Result<TimerAction, String> {
    let action = input
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|action| !action.is_empty())
        .unwrap_or("set")
        .to_ascii_lowercase();
    match action.as_str() {
        "set" => parse_set_timer(input).map(TimerAction::Set),
        "list" => Ok(TimerAction::List),
        "cancel" => {
            let timer_id = bounded_string(input, "timer_id", TIMER_MAX_ID_CHARS)?;
            let label = bounded_string(input, "label", TIMER_MAX_LABEL_CHARS)?;
            if timer_id.is_none() && label.is_none() {
                return Err("cancel requires timer_id or label".to_string());
            }
            Ok(TimerAction::Cancel { timer_id, label })
        }
        other => Err(format!(
            "action must be set, list, or cancel; got '{other}'"
        )),
    }
}

fn parse_set_timer(input: &Value) -> std::result::Result<TimerRequest, String> {
    let seconds = input
        .get("seconds")
        .and_then(Value::as_u64)
        .ok_or_else(|| "seconds must be an integer".to_string())?;
    if !(TIMER_MIN_SECS..=TIMER_MAX_SECS).contains(&seconds) {
        return Err(format!(
            "seconds must be between {TIMER_MIN_SECS} and {TIMER_MAX_SECS}"
        ));
    }
    let note = input
        .get("note")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|note| !note.is_empty())
        .ok_or_else(|| "note is required".to_string())?;
    if note.chars().count() > TIMER_MAX_NOTE_CHARS {
        return Err(format!("note exceeds {TIMER_MAX_NOTE_CHARS} characters"));
    }
    let label = bounded_string(input, "label", TIMER_MAX_LABEL_CHARS)?;
    let every_secs = match input.get("every_secs") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let every_secs = value
                .as_u64()
                .ok_or_else(|| "every_secs must be an integer".to_string())?;
            if !(TIMER_MIN_SECS..=TIMER_MAX_SECS).contains(&every_secs) {
                return Err(format!(
                    "every_secs must be between {TIMER_MIN_SECS} and {TIMER_MAX_SECS}"
                ));
            }
            Some(every_secs)
        }
    };
    let max_runs = match input.get("max_runs") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let max_runs = value
                .as_u64()
                .ok_or_else(|| "max_runs must be an integer".to_string())?;
            if !(1..=u64::from(TIMER_MAX_RUNS)).contains(&max_runs) {
                return Err(format!("max_runs must be between 1 and {TIMER_MAX_RUNS}"));
            }
            Some(max_runs as u32)
        }
    };
    if max_runs.is_some() && every_secs.is_none() {
        return Err("max_runs requires every_secs".to_string());
    }
    Ok(TimerRequest {
        seconds,
        note: note.to_string(),
        label,
        every_secs,
        max_runs,
    })
}

fn bounded_string(
    input: &Value,
    key: &str,
    max_chars: usize,
) -> std::result::Result<Option<String>, String> {
    let value = input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    if let Some(value) = value.as_deref()
        && (value.chars().count() > max_chars || value.chars().any(char::is_control))
    {
        return Err(format!(
            "{key} must be at most {max_chars} characters and contain no control characters"
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_input_is_bounded_and_labeled() {
        assert!(parse_timer_action(&serde_json::json!({"seconds": 30, "note": "check"})).is_ok());
        assert_eq!(
            parse_timer_action(&serde_json::json!({
                "seconds": 60,
                "note": "check deploy",
                "label": "deploy"
            }))
            .unwrap(),
            TimerAction::Set(TimerRequest {
                seconds: 60,
                note: "check deploy".into(),
                label: Some("deploy".into()),
                every_secs: None,
                max_runs: None,
            })
        );
        assert!(parse_timer_action(&serde_json::json!({"seconds": 29, "note": "x"})).is_err());
        assert!(parse_timer_action(&serde_json::json!({"seconds": 604801, "note": "x"})).is_err());
        assert!(parse_timer_action(&serde_json::json!({"seconds": 30, "note": " "})).is_err());
        assert!(
            parse_timer_action(&serde_json::json!({
                "seconds": 30,
                "note": "x",
                "label": "y".repeat(101)
            }))
            .is_err()
        );
    }

    #[test]
    fn timer_action_supports_list_cancel_and_repeat() {
        assert_eq!(
            parse_timer_action(&serde_json::json!({"action": "list"})).unwrap(),
            TimerAction::List
        );
        assert_eq!(
            parse_timer_action(&serde_json::json!({"action": "cancel", "label": "deploy"}))
                .unwrap(),
            TimerAction::Cancel {
                timer_id: None,
                label: Some("deploy".into())
            }
        );
        assert_eq!(
            parse_timer_action(&serde_json::json!({
                "action": "cancel",
                "timer_id": "timer-1"
            }))
            .unwrap(),
            TimerAction::Cancel {
                timer_id: Some("timer-1".into()),
                label: None
            }
        );
        assert!(
            parse_timer_action(&serde_json::json!({"action": "cancel"})).is_err(),
            "cancel needs an id or label"
        );
        assert_eq!(
            parse_timer_action(&serde_json::json!({
                "seconds": 60,
                "note": "check",
                "every_secs": 120,
                "max_runs": 3
            }))
            .unwrap(),
            TimerAction::Set(TimerRequest {
                seconds: 60,
                note: "check".into(),
                label: None,
                every_secs: Some(120),
                max_runs: Some(3),
            })
        );
        assert!(
            parse_timer_action(&serde_json::json!({
                "seconds": 60,
                "note": "check",
                "max_runs": 3
            }))
            .is_err(),
            "max_runs without every_secs is invalid"
        );
        assert!(
            parse_timer_action(&serde_json::json!({
                "seconds": 60,
                "note": "check",
                "every_secs": 120,
                "max_runs": 101
            }))
            .is_err()
        );
        assert!(
            parse_timer_action(&serde_json::json!({"action": "future"})).is_err(),
            "unknown action is rejected"
        );
    }

    #[test]
    fn timer_body_helpers_parse_labels_and_notes() {
        assert!(is_timer_body("[timer] check"));
        assert!(is_timer_body("[timer:deploy] check"));
        assert!(!is_timer_body("check the deploy"));
        assert_eq!(timer_label("[timer:deploy] check"), Some("deploy"));
        assert_eq!(timer_label("[timer] check"), None);
        assert_eq!(
            timer_note("[timer:deploy] check the deploy"),
            "check the deploy"
        );
        assert_eq!(timer_note("[timer] check"), "check");
    }
}
