//! Read-only Advanced status model.
//!
//! This is the shape a future `custos`/GUI read surface can consume. It reads
//! the root-owned install record, signed public marker, safe-mode marker,
//! epoch, and audit chain; it never creates a directory, writes a file, starts
//! a service, or repairs state.
//!
//! `Observer` is reported when neither a signed marker nor an install record
//! exists. An install record without a marker is `Advanced` /
//! `AwaitingSelfTest`; a present-but-invalid marker, or a valid marker without
//! its install record, is `Advanced` / `Degraded` rather than silently
//! claiming Installed or Observer.

use std::fs;

use serde::{Deserialize, Serialize};

use crate::audit::verify_audit_chain;
use crate::installer::read_install_record;
use crate::layout::{FILE_MARKER_MODE, LayoutError, RootLayout, validate_existing_file};
use crate::marker::{MarkerError, read_signed_marker};
pub use vp_protocol::custos::CustosAdvancedMarker as AdvancedMarker;
pub use vp_protocol::custos::CustosTier;

/// Read-only Advanced state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdvancedState {
    NotInstalled,
    AwaitingSelfTest,
    Installed,
    Degraded,
    SafeMode,
    Unknown,
}

/// Read-only status snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootStatus {
    pub tier: CustosTier,
    pub advanced_marker: bool,
    pub advanced_marker_valid: bool,
    pub install_record_present: bool,
    pub state: AdvancedState,
    pub epoch: Option<u64>,
    pub audit_entries: u64,
    pub audit_head: Option<String>,
    pub issues: Vec<String>,
}

/// Read status without following symlinks or mutating anything.
pub fn read_status(layout: &RootLayout, expected_uid: u32) -> RootStatus {
    let marker_path = layout.advanced_marker();
    let marker_present = fs::symlink_metadata(&marker_path).is_ok();
    let record_path = layout.install_record();
    let record_present = fs::symlink_metadata(&record_path).is_ok();
    if !marker_present && !record_present {
        return RootStatus {
            tier: CustosTier::Observer,
            advanced_marker: false,
            advanced_marker_valid: false,
            install_record_present: false,
            state: AdvancedState::NotInstalled,
            epoch: None,
            audit_entries: 0,
            audit_head: None,
            issues: Vec::new(),
        };
    }

    let mut issues = Vec::new();
    if let Err(error) = layout.validate(expected_uid, true) {
        issues.push(error.to_string());
    }
    if fs::symlink_metadata(layout.pending_key_rotation()).is_ok() {
        issues.push(
            "an interrupted key rotation journal is pending; re-run rotate-role or rotate-install-key to recover"
                .to_string(),
        );
    }
    let record = match read_install_record(layout, expected_uid) {
        Ok(record) => Some(record),
        Err(LayoutError::Missing { .. }) if !record_present => None,
        Err(error) => {
            if record_present {
                issues.push(format!("install record is invalid: {error}"));
            }
            None
        }
    };
    if let Some(record) = &record {
        match crate::key_history::load(layout, expected_uid) {
            Ok(Some(history)) => {
                if history.install_id != record.install_id {
                    issues.push("key history install id does not match the install record".into());
                }
                if history.active_install_key_id() != Some(record.install_key_id.as_str()) {
                    issues.push(
                        "key history active install key does not match the install record".into(),
                    );
                }
                match crate::key_history::read_generation(layout, expected_uid) {
                    Ok(generation) if history.generation < generation => {
                        issues.push(format!(
                            "key history generation {} is older than the recorded generation {}",
                            history.generation, generation
                        ));
                    }
                    Ok(_) => {}
                    Err(error) => issues.push(format!("key history generation: {error}")),
                }
            }
            Ok(None) => {}
            Err(error) => issues.push(format!("key history: {error}")),
        }
    }
    let marker = match read_signed_marker(layout, expected_uid) {
        Ok(marker) => Some(marker),
        Err(error) if !marker_present => {
            let _ = error;
            None
        }
        Err(error) => {
            issues.push(format!("advanced marker is invalid: {error}"));
            None
        }
    };
    let marker_valid = marker.is_some();
    if marker_valid && record.is_none() {
        issues.push("signed Advanced marker exists without an install record".to_string());
    }

    let epoch = match layout.read_epoch(expected_uid) {
        Ok(epoch) => {
            if let Some(record) = &record
                && record.epoch != epoch
            {
                issues.push(format!(
                    "install record epoch {} does not match root epoch {epoch}",
                    record.epoch
                ));
            }
            if let Some(parsed) = &marker {
                if let Some(marker_epoch) = parsed.epoch
                    && marker_epoch != epoch
                {
                    issues.push(format!(
                        "marker epoch {marker_epoch} does not match root epoch {epoch}"
                    ));
                }
                if let Some(record) = &record
                    && parsed.install_id != record.install_id
                {
                    issues.push("marker install id does not match install record".to_string());
                }
                if let Some(record) = &record
                    && parsed.root_key_id != record.install_key_id
                {
                    issues.push("marker root key id does not match install record".to_string());
                }
                if let Some(record) = &record
                    && parsed.charter_hash != record.charter_hash
                {
                    issues.push("marker charter hash does not match install record".to_string());
                }
                if let Some(record) = &record
                    && parsed.build_hash != record.build_hash
                {
                    issues.push("marker build hash does not match install record".to_string());
                }
            }
            Some(epoch)
        }
        Err(error) => {
            issues.push(error.to_string());
            None
        }
    };

    let mut audit_entries = 0;
    let mut audit_head = None;
    match verify_audit_chain(layout, expected_uid) {
        Ok(chain) => {
            audit_entries = chain.entries;
            if chain.entries > 0 {
                audit_head = Some(chain.head_hash);
            }
        }
        Err(error) => issues.push(format!("audit chain is invalid: {error}")),
    }

    let safe_mode_path = layout.safe_mode_marker();
    let safe_mode_present = fs::symlink_metadata(&safe_mode_path).is_ok();
    let mut safe_mode_valid = false;
    if safe_mode_present {
        match validate_existing_file(&safe_mode_path, expected_uid, FILE_MARKER_MODE) {
            Ok(_) => safe_mode_valid = true,
            Err(error) => issues.push(format!("safe-mode marker is invalid: {error}")),
        }
    }

    let state = if safe_mode_valid {
        AdvancedState::SafeMode
    } else if marker_valid && record.is_some() && issues.is_empty() {
        AdvancedState::Installed
    } else if record.is_some() && !marker_present && issues.is_empty() {
        AdvancedState::AwaitingSelfTest
    } else {
        AdvancedState::Degraded
    };

    RootStatus {
        tier: CustosTier::Advanced,
        advanced_marker: marker_present,
        advanced_marker_valid: marker_valid,
        install_record_present: record_present,
        state,
        epoch,
        audit_entries,
        audit_head,
        issues,
    }
}

/// Convenience validation for callers that need the verified marker fields.
pub fn read_marker(layout: &RootLayout, expected_uid: u32) -> Result<AdvancedMarker, MarkerError> {
    read_signed_marker(layout, expected_uid)
}
