//! Read-only CUSTOS Presence lock state for GUI tools.
//!
//! CUSTOS Presence is a separate privacy surface. It publishes a small,
//! owner-only state file while it runs. This module never writes that file and
//! never unlocks or pauses Presence; it only makes `computer` fail closed for
//! actions that would touch the physical screen or bypass the overlay.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use time::OffsetDateTime;

/// A heartbeat older than this means Presence may have crashed; the overlay is
/// gone, so GUI tools return to normal rather than blocking forever.
const MAX_AGE_SECS: i64 = 20;

#[derive(Debug, Clone, Deserialize)]
pub struct PresenceState {
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub generation: u64,
}

pub fn state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("run").join("presence.json")
}

pub fn read(data_dir: &Path) -> Option<PresenceState> {
    let path = state_path(data_dir);
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if metadata.file_type().is_symlink() || metadata.len() > 4_096 {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let state: PresenceState = serde_json::from_str(&text).ok()?;
    if state.schema != "verlinpark.custos_presence/v1" {
        return None;
    }
    let updated = OffsetDateTime::parse(
        state.updated_at.trim(),
        &time::format_description::well_known::Rfc3339,
    )
    .ok()?;
    let age = OffsetDateTime::now_utc().unix_timestamp() - updated.unix_timestamp();
    if !(-5..=MAX_AGE_SECS).contains(&age) {
        return None;
    }
    Some(state)
}

/// Returns a bounded denial message when the action is not allowed while the
/// physical screen is locked. `None` means the action may proceed.
pub fn locked_action_error(
    data_dir: &Path,
    action: &str,
    input: &serde_json::Value,
) -> Option<String> {
    let state = read(data_dir)?;
    if !state.locked {
        return None;
    }
    let window_id = input.get("window_id").and_then(serde_json::Value::as_u64);
    let has_ref = input
        .get("ref")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|value| !value.trim().is_empty());
    let target = input
        .get("target")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("window")
        .to_ascii_lowercase();
    let scoped = window_id.is_some() || has_ref;
    let reason = match action {
        "permissions" => return None,
        "windows" => {
            if input.get("bundle_id").is_some() || input.get("pid").is_some() {
                return None;
            }
            "Presence is locked; `windows` must be scoped with bundle_id or pid."
        }
        "snapshot" if window_id.is_some() => return None,
        "snapshot" => "Presence is locked; `snapshot` requires window_id.",
        "screenshot" if target == "window" && window_id.is_some() => return None,
        "screenshot" => "Presence is locked; `screenshot` requires target=window and window_id.",
        "click" | "type" | "key" | "scroll" | "wait" if scoped => return None,
        "click" | "type" | "key" | "scroll" | "wait" => {
            "Presence is locked; input requires a window_id or a ref from a window-scoped snapshot."
        }
        "drag" if window_id.is_some() => return None,
        "drag" => "Presence is locked; `drag` requires window_id.",
        "focus" | "launch" | "quit" | "apps" | "displays" | "close" => {
            "Presence is locked; app/window activation and desktop enumeration are unavailable."
        }
        _ => "Presence is locked; this computer action is not window-scoped.",
    };
    Some(reason.to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;

    fn write_state(dir: &Path, locked: bool, updated_at: &str) {
        std::fs::create_dir_all(dir.join("run")).unwrap();
        std::fs::write(
            state_path(dir),
            serde_json::to_vec(&json!({
                "schema": "verlinpark.custos_presence/v1",
                "locked": locked,
                "updated_at": updated_at,
                "generation": 3,
            }))
            .unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn locked_state_allows_only_window_scoped_actions() {
        let dir = TempDir::new().unwrap();
        write_state(dir.path(), true, &vp_protocol::now_rfc3339());
        assert!(locked_action_error(dir.path(), "focus", &json!({})).is_some());
        assert!(locked_action_error(dir.path(), "apps", &json!({})).is_some());
        assert!(
            locked_action_error(
                dir.path(),
                "screenshot",
                &json!({"target": "screen", "window_id": 7})
            )
            .is_some()
        );
        assert!(
            locked_action_error(dir.path(), "screenshot", &json!({"target": "window"})).is_some()
        );
        assert!(
            locked_action_error(
                dir.path(),
                "screenshot",
                &json!({"target": "window", "window_id": 7})
            )
            .is_none()
        );
        assert!(locked_action_error(dir.path(), "click", &json!({"x": 0.5, "y": 0.5})).is_some());
        assert!(
            locked_action_error(
                dir.path(),
                "click",
                &json!({"x": 0.5, "y": 0.5, "window_id": 7})
            )
            .is_none()
        );
        assert!(
            locked_action_error(dir.path(), "type", &json!({"ref": "ax-1", "text": "ok"}))
                .is_none()
        );
        assert!(locked_action_error(dir.path(), "windows", &json!({})).is_some());
        assert!(
            locked_action_error(
                dir.path(),
                "windows",
                &json!({"bundle_id": "com.apple.finder"})
            )
            .is_none()
        );
    }

    #[test]
    fn unlocked_or_stale_state_does_not_block() {
        let dir = TempDir::new().unwrap();
        write_state(dir.path(), false, &vp_protocol::now_rfc3339());
        assert!(locked_action_error(dir.path(), "focus", &json!({})).is_none());
        write_state(dir.path(), true, "2020-01-01T00:00:00Z");
        assert!(locked_action_error(dir.path(), "focus", &json!({})).is_none());
    }
}
