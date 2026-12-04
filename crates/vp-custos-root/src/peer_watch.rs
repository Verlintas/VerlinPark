//! Opt-in automatic restart of stale CUSTOS peer roles.
//!
//! The root monitor reads a root-owned policy and watches the fixed role
//! heartbeat files. A missing, malformed, non-alive, or stale heartbeat leads
//! to a fixed `launchctl kickstart -k` for that role label. The root monitor and
//! executor are never restarted here.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::audit::{AuditEvent, append_audit};
use crate::canonical::sha256_hex;
use crate::install::{InstallError, Ownership, WriteSpec, atomic_write_file};
use crate::installer::read_install_record;
use crate::intent::Role;
use crate::layout::{FILE_PRIVATE_MODE, RootLayout, validate_existing_file};
use crate::runner::{CommandRequest, CommandRunner};

pub const PEER_AUTO_RESTART_SCHEMA: &str = "vp-custos-root-peer-auto-restart-v1";
pub const DEFAULT_STALE_SECS: u64 = 120;
pub const DEFAULT_COOLDOWN_SECS: u64 = 300;
pub const MIN_STALE_SECS: u64 = 30;
pub const MAX_STALE_SECS: u64 = 86_400;
pub const MIN_COOLDOWN_SECS: u64 = 10;
pub const MAX_COOLDOWN_SECS: u64 = 86_400;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerAutoRestartConfig {
    pub schema: String,
    pub enabled: bool,
    pub stale_secs: u64,
    pub cooldown_secs: u64,
    pub updated_at_unix: i64,
}

impl PeerAutoRestartConfig {
    pub fn new(enabled: bool, stale_secs: u64, cooldown_secs: u64, now_unix: i64) -> Self {
        Self {
            schema: PEER_AUTO_RESTART_SCHEMA.to_string(),
            enabled,
            stale_secs,
            cooldown_secs,
            updated_at_unix: now_unix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerRestartOutcome {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
    pub restarted: Vec<String>,
    pub stale: Vec<String>,
    #[serde(default)]
    pub confirmed: Vec<String>,
    #[serde(default)]
    pub unconfirmed: Vec<String>,
}

#[derive(Deserialize)]
struct Heartbeat {
    role: String,
    pid: u32,
    unix: i64,
    state: String,
}

pub fn read_config(
    layout: &RootLayout,
    expected_uid: u32,
) -> Result<Option<PeerAutoRestartConfig>, InstallError> {
    let path = layout.peer_auto_restart_config();
    match fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(InstallError::Io {
                context: "inspect peer auto-restart policy",
                path,
                source,
            });
        }
    }
    validate_existing_file(&path, expected_uid, FILE_PRIVATE_MODE)?;
    let bytes = fs::read(&path).map_err(|source| InstallError::Io {
        context: "read peer auto-restart policy",
        path: path.clone(),
        source,
    })?;
    let config: PeerAutoRestartConfig = serde_json::from_slice(&bytes)
        .map_err(|error| InstallError::Preflight(format!("peer auto-restart policy: {error}")))?;
    if config.schema != PEER_AUTO_RESTART_SCHEMA {
        return Err(InstallError::Preflight(
            "peer auto-restart policy schema is invalid".into(),
        ));
    }
    Ok(Some(config))
}

pub fn write_config(
    layout: &RootLayout,
    config: &PeerAutoRestartConfig,
    expected_uid: u32,
    ownership: &dyn Ownership,
) -> Result<(), InstallError> {
    let bytes = serde_json::to_vec_pretty(config)
        .map_err(|error| InstallError::Preflight(format!("serialize peer policy: {error}")))?;
    atomic_write_file(
        &layout.peer_auto_restart_config(),
        &layout.state_dir(),
        &bytes,
        WriteSpec {
            mode: FILE_PRIVATE_MODE,
            uid: expected_uid,
            gid: 0,
            context: "write peer auto-restart policy",
        },
        ownership,
    )
}

/// Check each fixed role heartbeat and restart stale roles. `last_restarts`
/// persists cooldown across monitor ticks in memory; it is keyed by role label.
pub fn restart_stale_peers(
    layout: &RootLayout,
    expected_uid: u32,
    now_unix: i64,
    last_restarts: &mut HashMap<String, i64>,
    runner: &dyn CommandRunner,
) -> Result<PeerRestartOutcome, InstallError> {
    let Some(config) = read_config(layout, expected_uid)? else {
        return Ok(skipped("disabled"));
    };
    if !config.enabled {
        return Ok(skipped("disabled"));
    }
    if !(MIN_STALE_SECS..=MAX_STALE_SECS).contains(&config.stale_secs)
        || !(MIN_COOLDOWN_SECS..=MAX_COOLDOWN_SECS).contains(&config.cooldown_secs)
    {
        return Err(InstallError::Preflight(
            "peer auto-restart thresholds are out of range".into(),
        ));
    }
    let record = read_install_record(layout, expected_uid)?;
    let mut restarted = Vec::new();
    let mut stale = Vec::new();
    let mut confirmed = Vec::new();
    let mut unconfirmed = Vec::new();
    for role in Role::ALL {
        let label = format!("com.verlintas.custos-{}", role.as_str());
        if let Some(last) = last_restarts.get(&label)
            && now_unix.saturating_sub(*last) < config.cooldown_secs as i64
        {
            continue;
        }
        let path = record
            .layout
            .role_state_root
            .join(role.as_str())
            .join("heartbeat.json");
        let heartbeat = read_heartbeat(&path);
        let old_pid = heartbeat
            .as_ref()
            .map(|heartbeat| heartbeat.pid)
            .unwrap_or(0);
        let (is_stale, observed_at, reason) = match heartbeat {
            Some(heartbeat)
                if heartbeat.role == role.as_str()
                    && heartbeat.pid != 0
                    && heartbeat.state == "alive"
                    && now_unix.saturating_sub(heartbeat.unix) <= config.stale_secs as i64 =>
            {
                (false, heartbeat.unix, "fresh")
            }
            Some(heartbeat) => (
                true,
                heartbeat.unix,
                if now_unix.saturating_sub(heartbeat.unix) > config.stale_secs as i64 {
                    "stale"
                } else {
                    "unhealthy"
                },
            ),
            None => (true, 0, "missing"),
        };
        if !is_stale {
            continue;
        }
        stale.push(label.clone());
        if let Err(error) = runner.run(&CommandRequest::new(
            "/bin/launchctl",
            vec![
                "kickstart".to_string(),
                "-k".to_string(),
                format!("system/{label}"),
            ],
        )) {
            return Err(InstallError::Preflight(format!(
                "peer restart {label} failed: {error}"
            )));
        }
        let _ = runner.run(&CommandRequest::new(
            "/bin/launchctl",
            vec!["print".to_string(), format!("system/{label}")],
        ));
        let target_hash = sha256_hex(
            format!(
                "PEER-AUTO-RESTART\0{}\0{}\0{observed_at}",
                role.as_str(),
                reason
            )
            .as_bytes(),
        );
        append_audit(
            layout,
            expected_uid,
            AuditEvent {
                recorded_at_unix: now_unix,
                kind: "peer.restart_requested".to_string(),
                action_id: "SELF-04".to_string(),
                intent_id: format!("peer-auto-{}-{now_unix}", role.as_str()),
                epoch: record.epoch,
                target_hash,
                signer_roles: Vec::new(),
                receipt_file: path.display().to_string(),
                receipt_sha256: String::new(),
            },
        )?;

        // One bounded observation pass after kickstart. A fresh heartbeat with
        // a new pid confirms the role restarted; otherwise it stays
        // unconfirmed. This is not a running-image hash or a liveness proof.
        std::thread::sleep(Duration::from_millis(500));
        let observed = read_heartbeat(&path);
        let new_pid = observed
            .as_ref()
            .map(|heartbeat| heartbeat.pid)
            .unwrap_or(0);
        let is_confirmed = observed.as_ref().is_some_and(|heartbeat| {
            heartbeat.role == role.as_str()
                && heartbeat.pid != 0
                && heartbeat.pid != old_pid
                && heartbeat.state == "alive"
                && heartbeat.unix >= now_unix.saturating_sub(5)
        });
        let observation_kind = if is_confirmed {
            "peer.restart_confirmed"
        } else {
            "peer.restart_unconfirmed"
        };
        let observation_hash = sha256_hex(
            format!(
                "PEER-AUTO-RESTART-OBSERVED\0{}\0{old_pid}\0{new_pid}\0{is_confirmed}",
                role.as_str()
            )
            .as_bytes(),
        );
        append_audit(
            layout,
            expected_uid,
            AuditEvent {
                recorded_at_unix: now_unix,
                kind: observation_kind.to_string(),
                action_id: "SELF-04".to_string(),
                intent_id: format!("peer-auto-{}-{now_unix}-observed", role.as_str()),
                epoch: record.epoch,
                target_hash: observation_hash,
                signer_roles: Vec::new(),
                receipt_file: path.display().to_string(),
                receipt_sha256: String::new(),
            },
        )?;
        last_restarts.insert(label.clone(), now_unix);
        if is_confirmed {
            confirmed.push(label.clone());
        } else {
            unconfirmed.push(label.clone());
        }
        restarted.push(label);
    }
    Ok(PeerRestartOutcome {
        skipped: None,
        restarted,
        stale,
        confirmed,
        unconfirmed,
    })
}

fn read_heartbeat(path: &Path) -> Option<Heartbeat> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() > 16 * 1024 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn skipped(reason: &str) -> PeerRestartOutcome {
    PeerRestartOutcome {
        skipped: Some(reason.to_string()),
        restarted: Vec::new(),
        stale: Vec::new(),
        confirmed: Vec::new(),
        unconfirmed: Vec::new(),
    }
}
