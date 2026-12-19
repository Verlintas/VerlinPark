//! Explicit install-key rotation for CUSTOS Advanced.
//!
//! The install key signs the Advanced marker and short-lived action
//! attestations. Rotating it bumps the install epoch, replaces the root-owned
//! seed/public key, removes the now-stale marker, republishes `public/keys`,
//! rewrites the baseline vault/anchor with the new key, and appends an audit
//! entry. The next SELFTEST-01 run must sign a new marker for the new epoch.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::canonical::sha256_hex;
use crate::install::{InstallError, Ownership, WriteSpec, atomic_write_file};
use crate::installer::{
    EXECUTOR_BINARY, INSTALLER_BINARY, InstallLocations, InstallRecord, MONITOR_BINARY,
    ROLE_BINARY, read_install_record,
};
use crate::layout::{
    DIR_PRIVATE_MODE, FILE_MARKER_MODE, FILE_PRIVATE_MODE, FILE_PUBLIC_KEY_MODE, RootLayout,
    validate_existing_dir,
};
use crate::marker::{
    MarkerKey, build_hash, charter_hash, generate_seed, read_seed, selftest_target_hash,
};
use crate::vault::{self, VAULT_BLOB_MODE, VaultSource};

#[derive(Clone, Debug)]
pub struct RotateInstallKeyOptions {
    pub layout: RootLayout,
    pub locations: InstallLocations,
    pub expected_uid: u32,
    pub now_unix: i64,
    pub grace_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotateInstallKeyOutcome {
    pub old_key_id: String,
    pub new_key_id: String,
    pub old_epoch: u64,
    pub new_epoch: u64,
    pub marker_invalidated: bool,
    pub selftest_required: bool,
}

struct Snapshot {
    seed: Vec<u8>,
    public: Vec<u8>,
    record: Vec<u8>,
    epoch: Vec<u8>,
    marker: Option<Vec<u8>>,
    vault_manifest: Option<Vec<u8>>,
    anchor: Option<Vec<u8>>,
    key_history: Option<Vec<u8>>,
}

/// Rotate the install key. The operation is individually atomic per file; on a
/// later failure it restores the captured files and republishes the old key.
pub fn rotate_install_key(
    options: &RotateInstallKeyOptions,
    ownership: &dyn Ownership,
) -> Result<RotateInstallKeyOutcome, InstallError> {
    let record = read_install_record(&options.layout, options.expected_uid)?;
    if let crate::key_rotation_journal::RotationRecovery::Completed {
        old_key_id,
        new_key_id,
    } = crate::key_rotation_journal::recover_install_rotation(
        &options.layout,
        &record,
        options.expected_uid,
        options.now_unix,
        ownership,
    )? {
        return Ok(RotateInstallKeyOutcome {
            old_key_id,
            new_key_id,
            old_epoch: record.epoch.saturating_sub(1),
            new_epoch: record.epoch,
            marker_invalidated: true,
            selftest_required: true,
        });
    }
    // Legacy installs may not have `public/keys`; publish the still-current
    // keys before any history fallback needs that directory.
    crate::action::publish_public_keys(&options.layout, options.expected_uid)?;
    validate_existing_dir(
        &options.layout.keys_dir(),
        options.expected_uid,
        DIR_PRIVATE_MODE,
    )?;
    let old_seed = read_seed(&record.install_key_seed, options.expected_uid, 0o400)?;
    let old_public =
        crate::marker::load_public_key(&record.install_key_public, options.expected_uid)?;
    let old_key = MarkerKey::from_seed(old_seed).map_err(InstallError::Marker)?;
    if old_key.public_key_bytes() != old_public || old_key.key_id() != record.install_key_id {
        return Err(InstallError::Preflight(
            "install seed/public key does not match the install record".into(),
        ));
    }
    let snapshot = snapshot(&options.layout)?;
    let generation_before =
        crate::key_history::read_generation(&options.layout, options.expected_uid)?;
    let old_history = match crate::key_history::load(&options.layout, options.expected_uid)? {
        Some(history) => history,
        None => crate::key_history::ensure_initial(
            &options.layout,
            &record,
            old_seed,
            options.expected_uid,
            options.now_unix,
            ownership,
        )?,
    };
    let old_key_id = old_key.key_id().to_string();
    let new_seed = generate_seed().map_err(InstallError::Marker)?;
    let new_key = MarkerKey::from_seed(new_seed).map_err(InstallError::Marker)?;
    let new_public = new_key.public_key_bytes();
    let new_key_id = new_key.key_id().to_string();
    let new_epoch = record.epoch.saturating_add(1);
    let mut updated = record.clone();
    updated.epoch = new_epoch;
    updated.installed_at_unix = options.now_unix;
    updated.build_hash = build_hash();
    updated.charter_hash = charter_hash();
    updated.install_key_id = new_key_id.clone();
    updated.selftest_target_hash = selftest_target_hash(&record.install_id, new_epoch, &new_key_id);
    updated.upgraded_from_epoch = Some(record.epoch);
    let record_bytes = serde_json::to_vec_pretty(&updated)
        .map_err(|error| InstallError::Preflight(format!("serialize install record: {error}")))?;
    crate::key_rotation_journal::write_journal(
        &options.layout,
        &record,
        crate::key_rotation_journal::RotationOperation::Install,
        None,
        record.epoch,
        new_epoch,
        &old_public,
        &new_public,
        Some(old_history.clone()),
        options.grace_secs,
        old_seed,
        options.now_unix,
        options.expected_uid,
        ownership,
    )?;

    let result = (|| -> Result<(), InstallError> {
        write(
            &options.layout.install_key_seed(),
            &new_seed,
            0o400,
            options.expected_uid,
            0,
            "write rotated install seed",
            ownership,
        )?;
        write(
            &options.layout.install_key_public(),
            &new_public,
            FILE_PUBLIC_KEY_MODE,
            options.expected_uid,
            0,
            "write rotated install public key",
            ownership,
        )?;
        write(
            &options.layout.install_record(),
            &record_bytes,
            FILE_MARKER_MODE,
            options.expected_uid,
            0,
            "write rotated install record",
            ownership,
        )?;
        write(
            &options.layout.epoch_file(),
            format!("{new_epoch}\n").as_bytes(),
            FILE_PRIVATE_MODE,
            options.expected_uid,
            0,
            "write rotated epoch",
            ownership,
        )?;
        remove_if_exists(&options.layout.advanced_marker())?;
        write_vault_snapshot(options, &updated, new_seed, ownership)?;
        crate::action::publish_public_keys(&options.layout, options.expected_uid)?;
        let history = crate::key_history::rotate_install_key(
            &options.layout,
            &updated,
            Some(old_history.clone()),
            &old_public,
            old_seed,
            &new_public,
            new_seed,
            options.grace_secs,
            options.expected_uid,
            options.now_unix,
            ownership,
        )
        .map_err(InstallError::KeyHistory)?;
        crate::key_history::bind_generation(
            &options.layout,
            history.generation,
            options.expected_uid,
            ownership,
        )
        .map_err(InstallError::KeyHistory)?;
        crate::audit::append_audit(
            &options.layout,
            options.expected_uid,
            crate::audit::AuditEvent {
                recorded_at_unix: options.now_unix,
                kind: "install-key.rotated".to_string(),
                action_id: "KEY-ROTATE-02".to_string(),
                intent_id: format!("install-key-rotate-{}", options.now_unix),
                epoch: new_epoch,
                target_hash: sha256_hex(
                    format!("KEY-ROTATE-02\0{old_key_id}\0{new_key_id}").as_bytes(),
                ),
                signer_roles: Vec::new(),
                receipt_file: "keys/install.seed".to_string(),
                receipt_sha256: sha256_hex(&new_public),
            },
        )?;
        Ok(())
    })();

    if let Err(error) = result {
        let mut failures = restore(&options.layout, &snapshot, options.expected_uid, ownership);
        if let Err(rollback) = crate::key_history::restore_generation(
            &options.layout,
            generation_before,
            options.expected_uid,
            ownership,
        ) {
            failures.push(format!("restore key history generation: {rollback}"));
        }
        if let Err(rollback) =
            crate::action::publish_public_keys(&options.layout, options.expected_uid)
        {
            failures.push(format!("republish public keys: {rollback}"));
        }
        if failures.is_empty()
            && let Err(rollback) = crate::key_rotation_journal::clear_journal(&options.layout)
        {
            failures.push(format!("clear rotation journal: {rollback}"));
        }
        if failures.is_empty() {
            return Err(error);
        }
        return Err(InstallError::Rollback {
            original: error.to_string(),
            failures,
        });
    }
    crate::key_rotation_journal::clear_journal(&options.layout)?;
    Ok(RotateInstallKeyOutcome {
        old_key_id,
        new_key_id,
        old_epoch: record.epoch,
        new_epoch,
        marker_invalidated: snapshot.marker.is_some(),
        selftest_required: true,
    })
}

fn snapshot(layout: &RootLayout) -> Result<Snapshot, InstallError> {
    let read = |path: &Path| -> Result<Vec<u8>, InstallError> {
        fs::read(path).map_err(|source| InstallError::Io {
            context: "read install-key rotation state",
            path: path.to_path_buf(),
            source,
        })
    };
    let optional = |path: &Path| fs::read(path).ok();
    Ok(Snapshot {
        seed: read(&layout.install_key_seed())?,
        public: read(&layout.install_key_public())?,
        record: read(&layout.install_record())?,
        epoch: read(&layout.epoch_file())?,
        marker: optional(&layout.advanced_marker()),
        vault_manifest: optional(&layout.vault_manifest()),
        anchor: optional(&layout.anchor_file()),
        key_history: optional(&layout.published_key_history()),
    })
}

fn restore(
    layout: &RootLayout,
    snapshot: &Snapshot,
    expected_uid: u32,
    ownership: &dyn Ownership,
) -> Vec<String> {
    let mut failures = Vec::new();
    let mut record = |context: &str, result: Result<(), InstallError>| {
        if let Err(error) = result {
            failures.push(format!("{context}: {error}"));
        }
    };
    record(
        "restore install seed",
        write(
            &layout.install_key_seed(),
            &snapshot.seed,
            0o400,
            expected_uid,
            0,
            "restore install seed",
            ownership,
        ),
    );
    record(
        "restore install public key",
        write(
            &layout.install_key_public(),
            &snapshot.public,
            FILE_PUBLIC_KEY_MODE,
            expected_uid,
            0,
            "restore install public key",
            ownership,
        ),
    );
    record(
        "restore install record",
        write(
            &layout.install_record(),
            &snapshot.record,
            FILE_MARKER_MODE,
            expected_uid,
            0,
            "restore install record",
            ownership,
        ),
    );
    record(
        "restore epoch",
        write(
            &layout.epoch_file(),
            &snapshot.epoch,
            FILE_PRIVATE_MODE,
            expected_uid,
            0,
            "restore epoch",
            ownership,
        ),
    );
    if let Some(bytes) = &snapshot.marker {
        record(
            "restore Advanced marker",
            write(
                &layout.advanced_marker(),
                bytes,
                FILE_MARKER_MODE,
                expected_uid,
                0,
                "restore Advanced marker",
                ownership,
            ),
        );
    } else {
        record(
            "remove Advanced marker",
            remove_if_exists(&layout.advanced_marker()),
        );
    }
    match &snapshot.vault_manifest {
        Some(bytes) => record(
            "restore vault manifest",
            write(
                &layout.vault_manifest(),
                bytes,
                FILE_PRIVATE_MODE,
                expected_uid,
                0,
                "restore vault manifest",
                ownership,
            ),
        ),
        None => record(
            "remove vault manifest",
            remove_if_exists(&layout.vault_manifest()),
        ),
    }
    match &snapshot.anchor {
        Some(bytes) => record(
            "restore generation anchor",
            write(
                &layout.anchor_file(),
                bytes,
                FILE_PRIVATE_MODE,
                expected_uid,
                0,
                "restore generation anchor",
                ownership,
            ),
        ),
        None => record(
            "remove generation anchor",
            remove_if_exists(&layout.anchor_file()),
        ),
    }
    match &snapshot.key_history {
        Some(bytes) => record(
            "restore key history",
            write(
                &layout.published_key_history(),
                bytes,
                FILE_MARKER_MODE,
                expected_uid,
                0,
                "restore key history",
                ownership,
            ),
        ),
        None => record(
            "remove key history",
            remove_if_exists(&layout.published_key_history()),
        ),
    }
    failures
}

fn write(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    uid: u32,
    gid: u32,
    context: &'static str,
    ownership: &dyn Ownership,
) -> Result<(), InstallError> {
    let parent = path.parent().ok_or_else(|| InstallError::Io {
        context,
        path: path.to_path_buf(),
        source: std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no parent"),
    })?;
    atomic_write_file(
        path,
        parent,
        bytes,
        WriteSpec {
            mode,
            uid,
            gid,
            context,
        },
        ownership,
    )
}

fn remove_if_exists(path: &Path) -> Result<(), InstallError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || metadata.is_file() => {
            fs::remove_file(path).map_err(|source| InstallError::Io {
                context: "remove rotation file",
                path: path.to_path_buf(),
                source,
            })
        }
        Ok(_) => Err(InstallError::Preflight(format!(
            "refusing to remove non-file: {}",
            path.display()
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(InstallError::Io {
            context: "inspect rotation file",
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn write_vault_snapshot(
    options: &RotateInstallKeyOptions,
    record: &InstallRecord,
    seed: [u8; 32],
    ownership: &dyn Ownership,
) -> Result<(), InstallError> {
    let sources = vault_sources(&options.layout, &options.locations);
    let rows = vault::read_sources(&sources, options.expected_uid).map_err(InstallError::Vault)?;
    for (entry, bytes) in &rows {
        let blob = vault::blob_path(&options.layout, &entry.sha256);
        if fs::symlink_metadata(&blob).is_ok() {
            crate::layout::validate_existing_file(&blob, options.expected_uid, VAULT_BLOB_MODE)?;
            let stored = fs::read(&blob).map_err(|source| InstallError::Io {
                context: "read existing vault blob",
                path: blob.clone(),
                source,
            })?;
            if sha256_hex(&stored) == entry.sha256 {
                continue;
            }
        }
        write(
            &blob,
            bytes,
            VAULT_BLOB_MODE,
            options.expected_uid,
            0,
            "write rotated vault blob",
            ownership,
        )?;
    }
    let key = MarkerKey::from_seed(seed).map_err(InstallError::Marker)?;
    let mut manifest = vault::build_manifest(
        &record.install_id,
        record.epoch,
        options.now_unix,
        rows.into_iter().map(|(entry, _)| entry).collect(),
    );
    vault::sign_manifest(&mut manifest, &key).map_err(InstallError::Vault)?;
    let manifest_bytes = vault::manifest_bytes(&manifest).map_err(InstallError::Vault)?;
    write(
        &options.layout.vault_manifest(),
        &manifest_bytes,
        FILE_PRIVATE_MODE,
        options.expected_uid,
        0,
        "write rotated vault manifest",
        ownership,
    )?;
    let mut anchor = vault::build_anchor(
        record.epoch,
        record.epoch,
        &sha256_hex(&manifest_bytes),
        options.now_unix,
    );
    vault::sign_anchor(&mut anchor, &key).map_err(InstallError::Vault)?;
    write(
        &options.layout.anchor_file(),
        &vault::anchor_bytes(&anchor).map_err(InstallError::Vault)?,
        FILE_PRIVATE_MODE,
        options.expected_uid,
        0,
        "write rotated generation anchor",
        ownership,
    )?;
    Ok(())
}

fn vault_sources(layout: &RootLayout, locations: &InstallLocations) -> Vec<VaultSource> {
    let mut sources = Vec::new();
    for binary in [
        INSTALLER_BINARY,
        MONITOR_BINARY,
        EXECUTOR_BINARY,
        ROLE_BINARY,
    ] {
        sources.push(VaultSource::new(layout.bin_dir().join(binary), 0o755));
    }
    for label in [
        "com.verlintas.custos-root-monitor",
        "com.verlintas.custos-root-executor",
        "com.verlintas.custos-core",
        "com.verlintas.custos-warden",
        "com.verlintas.custos-anchor",
        "com.verlintas.custos-sentinel",
    ] {
        sources.push(VaultSource::new(
            locations.launch_daemons_dir.join(format!("{label}.plist")),
            FILE_MARKER_MODE,
        ));
    }
    sources.push(VaultSource::new(layout.install_record(), FILE_MARKER_MODE));
    sources.push(VaultSource::new(layout.epoch_file(), FILE_PRIVATE_MODE));
    sources
}
