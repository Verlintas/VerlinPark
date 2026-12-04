//! Opt-in automatic vault repair for the root monitor.
//!
//! The monitor reads a root-owned policy file and, when enabled, takes a shared
//! install lock, verifies/restores the baseline vault, and optionally restarts
//! the fixed affected CUSTOS services. This is explicit opt-in: no config file
//! means disabled.

use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;

use serde::{Deserialize, Serialize};

use crate::audit::{AuditEvent, append_audit};
use crate::canonical::sha256_hex;
use crate::install::{
    InstallError, Ownership, VaultRepairOptions, WriteSpec, atomic_write_file, repair_installation,
    restart_repaired_services,
};
use crate::installer::{InstallLocations, read_install_record};
use crate::layout::{FILE_PRIVATE_MODE, RootLayout, validate_existing_file};
use crate::runner::CommandRunner;

pub const VAULT_AUTO_REPAIR_SCHEMA: &str = "vp-custos-root-vault-auto-repair-v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaultAutoRepairConfig {
    pub schema: String,
    pub enabled: bool,
    pub restart_services: bool,
    pub updated_at_unix: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoRepairOutcome {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
    pub entries: usize,
    pub unchanged: usize,
    pub repaired: Vec<std::path::PathBuf>,
    pub restarted: Vec<String>,
}

impl VaultAutoRepairConfig {
    pub fn new(enabled: bool, restart_services: bool, now_unix: i64) -> Self {
        Self {
            schema: VAULT_AUTO_REPAIR_SCHEMA.to_string(),
            enabled,
            restart_services,
            updated_at_unix: now_unix,
        }
    }
}

pub fn read_config(
    layout: &RootLayout,
    expected_uid: u32,
) -> Result<Option<VaultAutoRepairConfig>, InstallError> {
    let path = layout.vault_auto_repair_config();
    match fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(InstallError::Io {
                context: "inspect vault auto-repair policy",
                path,
                source,
            });
        }
    }
    validate_existing_file(&path, expected_uid, FILE_PRIVATE_MODE)?;
    let bytes = fs::read(&path).map_err(|source| InstallError::Io {
        context: "read vault auto-repair policy",
        path: path.clone(),
        source,
    })?;
    let config: VaultAutoRepairConfig = serde_json::from_slice(&bytes)
        .map_err(|error| InstallError::Preflight(format!("vault auto-repair policy: {error}")))?;
    if config.schema != VAULT_AUTO_REPAIR_SCHEMA {
        return Err(InstallError::Preflight(
            "vault auto-repair policy schema is invalid".into(),
        ));
    }
    Ok(Some(config))
}

pub fn write_config(
    layout: &RootLayout,
    config: &VaultAutoRepairConfig,
    expected_uid: u32,
    ownership: &dyn Ownership,
) -> Result<(), InstallError> {
    let bytes = serde_json::to_vec_pretty(config)
        .map_err(|error| InstallError::Preflight(format!("serialize vault policy: {error}")))?;
    atomic_write_file(
        &layout.vault_auto_repair_config(),
        &layout.state_dir(),
        &bytes,
        WriteSpec {
            mode: FILE_PRIVATE_MODE,
            uid: expected_uid,
            gid: 0,
            context: "write vault auto-repair policy",
        },
        ownership,
    )
}

/// Run one opt-in automatic repair pass. The caller (root monitor) invokes this
/// on its own schedule; tests call it directly.
pub fn auto_repair_once(
    layout: &RootLayout,
    expected_uid: u32,
    now_unix: i64,
    ownership: &dyn Ownership,
    runner: &dyn CommandRunner,
) -> Result<AutoRepairOutcome, InstallError> {
    let Some(config) = read_config(layout, expected_uid)? else {
        return Ok(skipped("disabled"));
    };
    if !config.enabled {
        return Ok(skipped("disabled"));
    }
    let lock_path = layout.install_lock();
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(FILE_PRIVATE_MODE)
        .open(&lock_path)
        .map_err(|source| InstallError::Io {
            context: "open install lock for auto repair",
            path: lock_path,
            source,
        })?;
    if lock.try_lock_shared().is_err() {
        return Ok(skipped("install_in_progress"));
    }
    let record = read_install_record(layout, expected_uid)?;
    let options = VaultRepairOptions {
        layout: layout.clone(),
        locations: InstallLocations::new(
            record.layout.launch_daemons_dir.clone(),
            record.layout.role_state_root.clone(),
        ),
        expected_uid,
    };
    let repair = repair_installation(&options, ownership)?;
    let restarted = if config.restart_services && !repair.repaired.is_empty() {
        restart_repaired_services(&options, &repair.repaired, runner)?
    } else {
        Vec::new()
    };
    if !repair.repaired.is_empty() {
        let target_hash = sha256_hex(
            format!(
                "VAULT-AUTO-REPAIR\0{}\0{}",
                repair.repaired.len(),
                repair.entries
            )
            .as_bytes(),
        );
        append_audit(
            layout,
            expected_uid,
            AuditEvent {
                recorded_at_unix: now_unix,
                kind: "vault.auto_repaired".to_string(),
                action_id: "VAULT-AUTO-REPAIR".to_string(),
                intent_id: format!("vault-auto-{now_unix}"),
                epoch: record.epoch,
                target_hash,
                signer_roles: Vec::new(),
                receipt_file: "state/vault-auto-repair.json".to_string(),
                receipt_sha256: String::new(),
            },
        )?;
    }
    Ok(AutoRepairOutcome {
        skipped: None,
        entries: repair.entries,
        unchanged: repair.unchanged,
        repaired: repair.repaired,
        restarted,
    })
}

fn skipped(reason: &str) -> AutoRepairOutcome {
    AutoRepairOutcome {
        skipped: Some(reason.to_string()),
        entries: 0,
        unchanged: 0,
        repaired: Vec::new(),
        restarted: Vec::new(),
    }
}
