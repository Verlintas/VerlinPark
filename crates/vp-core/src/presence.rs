//! CUSTOS Presence lock state for GUI tools.
//!
//! CUSTOS Presence is a separate privacy surface. It publishes a small,
//! owner-only state file while it runs. This module never writes that file and
//! never unlocks or pauses Presence; it fails `computer` closed for actions
//! that would touch the physical screen or bypass the overlay.
//!
//! The daemon treats Presence as fail-closed once it has observed an enabled
//! state for a data directory: a corrupt, wrong-owner, group/other-readable,
//! symlinked, stale, generation-regressed, or vanished state file is denied
//! rather than silently unlocking GUI tools. A missing file that was never
//! observed is treated as Presence never enabled.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::Deserialize;
use time::OffsetDateTime;

/// A heartbeat older than this is stale. When Presence has been observed for
/// this data directory, stale state fails closed instead of returning to
/// normal GUI access.
const MAX_AGE_SECS: i64 = 20;
const PRESENCE_SCHEMA: &str = "verlinpark.custos_presence/v1";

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
    /// Additive app health signal. Older publishers may omit it.
    #[serde(default)]
    pub camera_ok: Option<bool>,
    /// Additive app safety signal. When true, the app has entered its own
    /// fail-closed posture and GUI access must remain denied.
    #[serde(default)]
    pub fail_closed: Option<bool>,
    /// Optional additive capability signals published by newer Presence
    /// clients. Missing fields remain compatible with older clients.
    #[serde(default)]
    pub model_available: Option<bool>,
    #[serde(default)]
    pub enrolled: Option<bool>,
    #[serde(default)]
    pub state: Option<String>,
}

#[derive(Debug, Clone)]
enum PresenceRead {
    NeverEnabled,
    Valid(PresenceState),
    FailClosed(String),
}

#[derive(Debug, Clone, Default)]
struct PresenceMemory {
    enabled: bool,
    max_generation: u64,
}

fn tracked() -> &'static Mutex<HashMap<PathBuf, PresenceMemory>> {
    static TRACKED: OnceLock<Mutex<HashMap<PathBuf, PresenceMemory>>> = OnceLock::new();
    TRACKED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn update_memory(
    data_dir: &Path,
    seen: Option<u64>,
    enabled: bool,
    fail_closed: bool,
) -> PresenceMemory {
    let mut guard = tracked()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let entry = guard.entry(data_dir.to_path_buf()).or_default();
    if enabled || fail_closed {
        entry.enabled = true;
    }
    if let Some(generation) = seen {
        entry.max_generation = entry.max_generation.max(generation);
    }
    entry.clone()
}

fn memory_for(data_dir: &Path) -> PresenceMemory {
    tracked()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(data_dir)
        .cloned()
        .unwrap_or_default()
}

pub fn state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("run").join("presence.json")
}

/// Read a valid, fresh, owner-only Presence state. Returns `None` for any
/// invalid or stale state; callers that gate security decisions must use
/// [`read_checked`] / [`locked_action_error`], which fail closed.
pub fn read(data_dir: &Path) -> Option<PresenceState> {
    match read_checked(data_dir) {
        PresenceRead::Valid(state) => Some(state),
        _ => None,
    }
}

fn read_checked(data_dir: &Path) -> PresenceRead {
    let path = state_path(data_dir);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let memory = memory_for(data_dir);
            if memory.enabled {
                return PresenceRead::FailClosed(
                    "presence state file disappeared after Presence was enabled".into(),
                );
            }
            return PresenceRead::NeverEnabled;
        }
        Err(error) => {
            update_memory(data_dir, None, false, true);
            return PresenceRead::FailClosed(format!(
                "presence state metadata unreadable: {error}"
            ));
        }
    };
    if metadata.file_type().is_symlink() {
        update_memory(data_dir, None, false, true);
        return PresenceRead::FailClosed("presence state must not be a symlink".into());
    }
    if !metadata.file_type().is_file() || metadata.len() > 4_096 {
        update_memory(data_dir, None, false, true);
        return PresenceRead::FailClosed("presence state is not a bounded regular file".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mode = metadata.mode() & 0o777;
        if metadata.mode() & 0o077 != 0 {
            update_memory(data_dir, None, false, true);
            return PresenceRead::FailClosed(format!(
                "presence state has group/other permission bits ({mode:04o})"
            ));
        }
        let expected_uid = match std::fs::symlink_metadata(data_dir) {
            Ok(dir) => dir.uid(),
            Err(error) => {
                update_memory(data_dir, None, false, true);
                return PresenceRead::FailClosed(format!(
                    "presence data directory metadata unreadable: {error}"
                ));
            }
        };
        if metadata.uid() != expected_uid {
            update_memory(data_dir, None, false, true);
            return PresenceRead::FailClosed(format!(
                "presence state owner uid {} does not match the data directory owner {}",
                metadata.uid(),
                expected_uid
            ));
        }
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            update_memory(data_dir, None, false, true);
            return PresenceRead::FailClosed(format!("presence state is unreadable: {error}"));
        }
    };
    let state: PresenceState = match serde_json::from_str(&text) {
        Ok(state) => state,
        Err(error) => {
            update_memory(data_dir, None, false, true);
            return PresenceRead::FailClosed(format!("presence state is malformed: {error}"));
        }
    };
    if state.schema != PRESENCE_SCHEMA {
        update_memory(data_dir, None, false, true);
        return PresenceRead::FailClosed("presence state schema is not supported".into());
    }
    let explicitly_inactive = matches!(state.state.as_deref(), Some("off" | "paused"));
    if state.fail_closed == Some(true)
        || (!explicitly_inactive
            && (state.camera_ok == Some(false)
                || state.model_available == Some(false)
                || state.enrolled == Some(false)))
    {
        update_memory(data_dir, Some(state.generation), true, false);
        return PresenceRead::FailClosed(
            "presence publisher reports an unavailable camera or fail-closed posture".into(),
        );
    }
    let updated = match OffsetDateTime::parse(
        state.updated_at.trim(),
        &time::format_description::well_known::Rfc3339,
    ) {
        Ok(updated) => updated,
        Err(_) => {
            update_memory(data_dir, Some(state.generation), true, false);
            return PresenceRead::FailClosed("presence timestamp is invalid".into());
        }
    };
    let age = OffsetDateTime::now_utc().unix_timestamp() - updated.unix_timestamp();
    if !(-5..=MAX_AGE_SECS).contains(&age) {
        update_memory(data_dir, Some(state.generation), true, false);
        return PresenceRead::FailClosed(
            "presence heartbeat is stale or from the future; lock state cannot be trusted".into(),
        );
    }
    let memory = update_memory(data_dir, Some(state.generation), true, false);
    if memory.max_generation > state.generation {
        return PresenceRead::FailClosed(
            "presence state generation regressed below the highest observed generation".into(),
        );
    }
    PresenceRead::Valid(state)
}

/// Returns a bounded denial message when the action is not allowed while the
/// physical screen is locked or Presence state cannot be trusted. `None`
/// means the action may proceed.
pub fn locked_action_error(
    data_dir: &Path,
    action: &str,
    input: &serde_json::Value,
) -> Option<String> {
    let state = match read_checked(data_dir) {
        PresenceRead::NeverEnabled => return None,
        PresenceRead::FailClosed(reason) => {
            if action == "permissions" {
                return None;
            }
            return Some(format!(
                "Presence state is unavailable ({reason}); GUI tools fail closed. Restore or explicitly disable Presence to recover."
            ));
        }
        PresenceRead::Valid(state) => state,
    };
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
        // Keyboard/scroll input is only allowed against a snapshot ref that
        // the helper binds to a specific element/window. An arbitrary
        // window_id alone is not proof the helper will target that window.
        "type" | "scroll" if has_ref => return None,
        "type" | "scroll" => {
            "Presence is locked; type/scroll require a snapshot ref bound to a window-scoped target."
        }
        "key" => "Presence is locked; global key input is not window-scoped and is unavailable.",
        "click" | "wait" if scoped => return None,
        "click" | "wait" => {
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
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    use super::*;

    fn write_state_with_generation(dir: &Path, locked: bool, updated_at: &str, generation: u64) {
        std::fs::create_dir_all(dir.join("run")).unwrap();
        let path = state_path(dir);
        std::fs::write(
            &path,
            serde_json::to_vec(&json!({
                "schema": "verlinpark.custos_presence/v1",
                "locked": locked,
                "updated_at": updated_at,
                "generation": generation,
                "camera_ok": true,
                "fail_closed": false,
                "model_available": true,
                "enrolled": true,
            }))
            .unwrap(),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    fn write_state(dir: &Path, locked: bool, updated_at: &str) {
        write_state_with_generation(dir, locked, updated_at, 3);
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
        // Arbitrary window_id alone is not sufficient for type/key/scroll.
        assert!(
            locked_action_error(dir.path(), "type", &json!({"window_id": 7, "text": "ok"}))
                .is_some()
        );
        assert!(locked_action_error(dir.path(), "key", &json!({"key": "tab"})).is_some());
        assert!(
            locked_action_error(dir.path(), "scroll", &json!({"dy": 1, "window_id": 7})).is_some()
        );
        assert!(
            locked_action_error(dir.path(), "scroll", &json!({"dy": 1, "ref": "ax-1"})).is_none()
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
    fn unlocked_state_does_not_block() {
        let dir = TempDir::new().unwrap();
        write_state(dir.path(), false, &vp_protocol::now_rfc3339());
        assert!(locked_action_error(dir.path(), "focus", &json!({})).is_none());
    }

    #[test]
    fn stale_corrupt_or_missing_state_fails_closed_once_presence_was_enabled() {
        let dir = TempDir::new().unwrap();
        // Never enabled: missing file is allowed.
        assert!(locked_action_error(dir.path(), "focus", &json!({})).is_none());
        write_state(dir.path(), true, &vp_protocol::now_rfc3339());
        assert!(locked_action_error(dir.path(), "focus", &json!({})).is_some());

        // Stale heartbeat fails closed rather than silently unlocking.
        write_state(dir.path(), false, "2020-01-01T00:00:00Z");
        assert!(locked_action_error(dir.path(), "focus", &json!({})).is_some());

        // Corrupt JSON fails closed.
        std::fs::write(state_path(dir.path()), b"not json").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                state_path(dir.path()),
                std::fs::Permissions::from_mode(0o600),
            )
            .unwrap();
        }
        assert!(locked_action_error(dir.path(), "focus", &json!({})).is_some());

        // Missing file after Presence was observed fails closed.
        std::fs::remove_file(state_path(dir.path())).unwrap();
        assert!(locked_action_error(dir.path(), "focus", &json!({})).is_some());
    }

    #[test]
    fn wrong_mode_symlink_and_generation_regression_fail_closed() {
        let dir = TempDir::new().unwrap();
        write_state_with_generation(dir.path(), true, &vp_protocol::now_rfc3339(), 10);
        assert!(locked_action_error(dir.path(), "focus", &json!({})).is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                state_path(dir.path()),
                std::fs::Permissions::from_mode(0o644),
            )
            .unwrap();
        }
        assert!(locked_action_error(dir.path(), "focus", &json!({})).is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                state_path(dir.path()),
                std::fs::Permissions::from_mode(0o600),
            )
            .unwrap();
        }
        // Generation regression from a previously observed higher generation.
        write_state_with_generation(dir.path(), false, &vp_protocol::now_rfc3339(), 5);
        assert!(locked_action_error(dir.path(), "focus", &json!({})).is_some());

        // Symlink is rejected.
        let dir2 = TempDir::new().unwrap();
        std::fs::create_dir_all(dir2.path().join("run")).unwrap();
        let target = dir2.path().join("other.json");
        std::fs::write(&target, b"{}").unwrap();
        std::os::unix::fs::symlink(&target, state_path(dir2.path())).unwrap();
        assert!(locked_action_error(dir2.path(), "focus", &json!({})).is_some());
    }

    #[test]
    fn additive_publisher_health_fields_fail_closed() {
        let dir = TempDir::new().unwrap();
        write_state(dir.path(), false, &vp_protocol::now_rfc3339());
        for field in ["camera_ok", "fail_closed", "model_available", "enrolled"] {
            write_state(dir.path(), false, &vp_protocol::now_rfc3339());
            let path = state_path(dir.path());
            let mut value: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            value[field] = if field == "fail_closed" {
                serde_json::json!(true)
            } else {
                serde_json::json!(false)
            };
            std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
            #[cfg(unix)]
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert!(
                locked_action_error(dir.path(), "focus", &json!({})).is_some(),
                "{field}"
            );
        }
    }
}
