use super::*;

const TIMER_MIN_SECS: u64 = 30;
const TIMER_MAX_SECS: u64 = 7 * 24 * 60 * 60;
const TIMER_MAX_ACTIVE: usize = 8;
const TIMER_MAX_NOTE_CHARS: usize = 1_000;
const TIMER_MAX_LABEL_CHARS: usize = 100;

#[derive(Debug, PartialEq, Eq)]
struct TimerRequest {
    seconds: u64,
    note: String,
    label: Option<String>,
}

pub(in crate::agent) async fn run_timer_tool(
    engine: &Engine,
    session: &Session,
    _spec: &AgentSpec,
    input: &Value,
) -> ToolOutput {
    let request = match parse_timer_input(input) {
        Ok(request) => request,
        Err(error) => {
            return ToolOutput::error_coded(
                "timer",
                crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
                error,
            );
        }
    };
    let continuations = match engine
        .session_continuations(&session.id, None, Some(200))
        .await
    {
        Ok(result) => result.continuations,
        Err(error) => {
            return ToolOutput::error_coded(
                "timer",
                crate::tooling::errors::ToolErrorCode::TOOL_FAILED,
                format!("could not inspect timers: {error}"),
            );
        }
    };
    let active = continuations
        .iter()
        .filter(|continuation| {
            matches!(
                continuation.status.as_str(),
                "pending" | "ready" | "delivering"
            ) && continuation.body.starts_with("[timer")
        })
        .collect::<Vec<_>>();
    if active.len() >= TIMER_MAX_ACTIVE {
        return ToolOutput::error_coded(
            "timer",
            crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
            format!("at most {TIMER_MAX_ACTIVE} timers may be active in one session"),
        );
    }
    if let Some(label) = request.label.as_deref() {
        let prefix = format!("[timer:{label}]");
        if active
            .iter()
            .any(|continuation| continuation.body.starts_with(&prefix))
        {
            return ToolOutput::error_coded(
                "timer",
                crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
                format!("a timer with label '{label}' is already active"),
            );
        }
    }
    let body = match request.label.as_deref() {
        Some(label) => format!("[timer:{label}] {}", request.note),
        None => format!("[timer] {}", request.note),
    };
    match engine
        .defer_session(
            &session.id,
            &body,
            Vec::new(),
            None,
            None,
            Some(request.seconds),
            Some(3),
            None,
            None,
            None,
        )
        .await
    {
        Ok(result) => ToolOutput::ok_structured(
            format!(
                "timer set for {} seconds; it will wake the session when idle",
                request.seconds
            ),
            serde_json::json!({
                "timer_id": result.continuation.id,
                "deadline_at": result.continuation.deadline_at,
                "seconds": request.seconds,
                "label": request.label,
            }),
        ),
        Err(error) => ToolOutput::error_coded(
            "timer",
            crate::tooling::errors::ToolErrorCode::TOOL_FAILED,
            format!("could not set timer: {error}"),
        ),
    }
}

fn parse_timer_input(input: &Value) -> std::result::Result<TimerRequest, String> {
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
    let label = input
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .map(str::to_string);
    if let Some(label) = label.as_deref()
        && label.chars().count() > TIMER_MAX_LABEL_CHARS
    {
        return Err(format!("label exceeds {TIMER_MAX_LABEL_CHARS} characters"));
    }
    Ok(TimerRequest {
        seconds,
        note: note.to_string(),
        label,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_input_is_bounded_and_labeled() {
        assert!(parse_timer_input(&serde_json::json!({"seconds": 30, "note": "check"})).is_ok());
        assert_eq!(
            parse_timer_input(&serde_json::json!({
                "seconds": 60,
                "note": "check deploy",
                "label": "deploy"
            }))
            .unwrap(),
            TimerRequest {
                seconds: 60,
                note: "check deploy".into(),
                label: Some("deploy".into())
            }
        );
        assert!(parse_timer_input(&serde_json::json!({"seconds": 29, "note": "x"})).is_err());
        assert!(parse_timer_input(&serde_json::json!({"seconds": 604801, "note": "x"})).is_err());
        assert!(parse_timer_input(&serde_json::json!({"seconds": 30, "note": " "})).is_err());
        assert!(
            parse_timer_input(&serde_json::json!({
                "seconds": 30,
                "note": "x",
                "label": "y".repeat(101)
            }))
            .is_err()
        );
    }
}
