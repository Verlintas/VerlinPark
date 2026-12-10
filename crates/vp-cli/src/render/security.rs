use super::*;

/// Read-only secret-exposure summary. It never prints entry field values beyond
/// the surface/row/field names and counts.
pub(crate) fn secret_exposure_lines(value: &Value) -> Option<Vec<String>> {
    if value.get("pattern_only").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let session = value
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("?");
    let acknowledged = value
        .get("acknowledged")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut lines = vec![format!(
        "secret exposure: session={session} · findings={} · acknowledged={}",
        value.get("findings").and_then(Value::as_u64).unwrap_or(0),
        if acknowledged { "yes" } else { "no" }
    )];
    lines.push(format!(
        "  scanned: messages={} events={} effects={} · pattern-only/read-only",
        value
            .get("scanned_messages")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        value
            .get("scanned_events")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        value
            .get("scanned_effects")
            .and_then(Value::as_u64)
            .unwrap_or(0)
    ));
    if let Some(counts) = value.get("counts").and_then(Value::as_array) {
        for count in counts {
            lines.push(format!(
                "  surface {}: {}",
                count.get("surface").and_then(Value::as_str).unwrap_or("?"),
                count.get("count").and_then(Value::as_u64).unwrap_or(0)
            ));
        }
    }
    if let Some(entries) = value.get("entries").and_then(Value::as_array) {
        for entry in entries.iter().take(8) {
            lines.push(format!(
                "  {} row={} field={} kind={}",
                entry.get("surface").and_then(Value::as_str).unwrap_or("?"),
                entry.get("row_id").and_then(Value::as_str).unwrap_or("?"),
                entry.get("field").and_then(Value::as_str).unwrap_or("?"),
                entry
                    .get("match_kind")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
            ));
        }
        if entries.len() > 8
            || value
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            lines.push("  … more findings omitted".to_string());
        }
    }
    if let Some(caveat) = value.get("caveat").and_then(Value::as_str) {
        lines.push(format!("  caveat: {caveat}"));
    }
    Some(lines)
}
