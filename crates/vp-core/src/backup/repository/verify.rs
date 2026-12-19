//! Full repository verification without restoring.
//!
//! `vp backup-verify` answers one question: can this repository be trusted as
//! the generation it claims to be? It checks:
//!
//! - metadata MAC (encrypted repositories) and Ed25519 metadata signature;
//! - every snapshot manifest signature and its parent chain;
//! - the signed head against the actual latest snapshot;
//! - the prune-tombstone table and contiguous chain;
//! - every referenced blob, decrypting and hashing when a key is available;
//! - the local anti-rollback anchor, unless `--allow-rollback` is explicit.
//!
//! A successful verification records the observed generation in the anchor.
//! A verification that cannot write the anchor fails closed because otherwise
//! rollback protection would silently regress.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use vp_protocol::now_rfc3339;

use super::format::{self, ValidatedSnapshot};
use super::signing::{check_signed_head, signing_summary, verify_metadata_signature};
use super::{
    BLOB_VERIFY_CACHE_LIMIT, Compression, Passphrase, append_event, blob_path, open_for_read,
    push_issue, repository_root, scan_blob_hashes, scan_snapshots, verify_blob_file,
};
use crate::backup::anchor::{AnchorStore, AnchorUpdate, RollbackCheck};
use crate::backup::error::BackupSecurityError;
use crate::backup::repository::signing::SignatureCheck;
use crate::backup::signing::{Keyring, KeyringSummary};

/// Options for repository verification.
pub struct RepositoryVerifyOptions<'a> {
    pub passphrase: Option<&'a Passphrase>,
    pub keyring: Option<&'a Keyring>,
    pub anchor: Option<&'a AnchorStore>,
    pub allow_rollback: bool,
    /// Accept and report signatures made by keys marked revoked. Default false
    /// fails closed with `BACKUP_KEY_REVOKED`.
    pub allow_revoked: bool,
    /// Decrypt and hash every referenced blob. Presence is always checked.
    pub verify_blobs: bool,
    /// Maximum referenced blobs to decrypt/hash in one verification. The
    /// default matches the release cap; a smaller value is a deterministic
    /// partial-verification drill.
    pub blob_verify_limit: usize,
}

impl Default for RepositoryVerifyOptions<'_> {
    fn default() -> Self {
        Self {
            passphrase: None,
            keyring: None,
            anchor: None,
            allow_rollback: false,
            allow_revoked: false,
            verify_blobs: true,
            blob_verify_limit: BLOB_VERIFY_CACHE_LIMIT,
        }
    }
}

/// Result of full repository verification.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepositoryVerifyReport {
    pub repository: String,
    pub format_version: u32,
    pub encrypted: bool,
    pub signed: bool,
    /// `signed`, `unsigned`, or `mixed` (an upgraded v2 chain).
    pub authenticity: String,
    pub signing_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyring: Option<KeyringSummary>,
    pub metadata_signature: SignatureCheck,
    pub generation: u64,
    pub latest_snapshot_id: String,
    pub snapshot_count: usize,
    pub signed_snapshots: usize,
    pub unsigned_snapshots: usize,
    pub chain_valid: bool,
    pub tombstones_valid: bool,
    pub entries_valid: bool,
    pub signed_head_consistent: bool,
    pub head_issues: Vec<String>,
    pub blob_verification: String,
    pub blobs_present: usize,
    pub blobs_missing: usize,
    pub blobs_verified: usize,
    pub blobs_corrupt: usize,
    #[serde(default)]
    pub blobs_unverified: usize,
    /// Cap applied to blob decryption/hashing in this run.
    #[serde(default)]
    pub blob_verify_limit: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback: Option<RollbackCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_update: Option<AnchorUpdate>,
    /// Revoked-key signatures accepted because `allow_revoked` was explicit.
    #[serde(default)]
    pub revoked_signature_warnings: Vec<String>,
    /// Integrity-only verdict: chain, tombstones, blobs, and head all verify,
    /// regardless of whether the repository is signed/authentic (ST-14).
    #[serde(default)]
    pub integrity_valid: bool,
    /// True only when the repository and every snapshot are signed by a
    /// verified key (not unsigned or a mixed v2→v3 chain).
    #[serde(default)]
    pub authentic: bool,
    /// Overall verdict: `integrity_valid && authentic` and no remaining
    /// issues (including unsigned/mixed-chain issues). Unsigned and mixed
    /// repositories are never reported `valid` (ST-14).
    pub valid: bool,
    pub issues: Vec<String>,
    pub checked_at: String,
}

/// Verify a repository without restoring it.
fn blob_verification_mode(verify_blobs: bool, unverified: usize) -> &'static str {
    match (verify_blobs, unverified) {
        (false, _) => "presence",
        (true, 0) => "full",
        (true, _) => "partial",
    }
}

pub fn verify_repository(
    repository: &Path,
    options: RepositoryVerifyOptions<'_>,
) -> Result<RepositoryVerifyReport> {
    let root = repository_root(repository, false)?;
    let trusted = options.keyring.map(|keyring| {
        keyring
            .clone()
            .with_revoked_keys_allowed(options.allow_revoked)
    });
    let session = open_for_read(&root, options.passphrase, trusted.as_ref())?;
    let snapshots = scan_snapshots(
        &session.root,
        &session.metadata,
        session.crypto.as_ref(),
        session.keyring.as_ref(),
    )?;
    let metadata_signature =
        verify_metadata_signature(&session.metadata, session.keyring.as_ref())?;
    let mut revoked_signature_warnings = Vec::new();
    for snapshot in &snapshots {
        if snapshot.signature_check.is_revoked() {
            push_issue(
                &mut revoked_signature_warnings,
                snapshot.signature_check.warning().unwrap_or_else(|| {
                    format!(
                        "snapshot {} is signed by a revoked key",
                        snapshot.manifest.snapshot_id
                    )
                }),
            );
        }
    }
    if metadata_signature.is_revoked()
        && let Some(warning) = metadata_signature.warning()
    {
        push_issue(&mut revoked_signature_warnings, warning);
    }
    let (signed, _, _) = signing_summary(&session.metadata);
    let signed_snapshots = snapshots
        .iter()
        .filter(|snapshot| snapshot.signature_check.is_verified())
        .count();
    let unsigned_snapshots = snapshots.len() - signed_snapshots;
    let authenticity = match (signed, signed_snapshots, unsigned_snapshots) {
        (false, _, _) => "unsigned",
        (true, _, 0) => "signed",
        (true, 0, _) => "unsigned",
        (true, _, _) => "mixed",
    }
    .to_string();
    let head_issues = check_signed_head(&session.metadata, &snapshots);
    let generation = snapshots
        .last()
        .map(ValidatedSnapshot::sequence)
        .unwrap_or(0);
    let latest_snapshot_id = snapshots
        .last()
        .map(|snapshot| snapshot.id().to_string())
        .unwrap_or_default();
    let mut issues = Vec::new();
    for issue in &head_issues {
        push_issue(&mut issues, issue.clone());
    }

    let on_disk = scan_blob_hashes(&session.root)?;
    let mut referenced: BTreeMap<String, (u64, Compression)> = BTreeMap::new();
    let mut entries_valid = true;
    for snapshot in &snapshots {
        for entry in &snapshot.manifest.entries {
            match referenced.get(&entry.sha256) {
                Some((size, compression)) => {
                    if *size != entry.size || *compression != entry.compression {
                        entries_valid = false;
                        push_issue(
                            &mut issues,
                            format!(
                                "snapshot {} entry {:?} disagrees with another snapshot for blob {}",
                                snapshot.id(),
                                entry.path,
                                entry.sha256
                            ),
                        );
                    }
                }
                None => {
                    referenced.insert(entry.sha256.clone(), (entry.size, entry.compression));
                }
            }
        }
    }
    let mut blobs_present = 0usize;
    let mut blobs_missing = 0usize;
    let mut blobs_verified = 0usize;
    let mut blobs_corrupt = 0usize;
    let blob_verify_limit = options.blob_verify_limit.clamp(1, BLOB_VERIFY_CACHE_LIMIT);
    let mut verified_cache = BTreeSet::new();
    for (hash, (size, compression)) in &referenced {
        match on_disk.get(hash) {
            Some(_) => {
                blobs_present += 1;
                if options.verify_blobs && verified_cache.len() < blob_verify_limit {
                    verified_cache.insert(hash.clone());
                    let blob = blob_path(&session.root, hash)?;
                    match verify_blob_file(
                        &blob,
                        hash,
                        *size,
                        *compression,
                        session.crypto.as_ref(),
                    ) {
                        Ok(_) => blobs_verified += 1,
                        Err(error) => {
                            blobs_corrupt += 1;
                            push_issue(
                                &mut issues,
                                format!("blob {hash} failed verification: {error:#}"),
                            );
                        }
                    }
                }
            }
            None => {
                blobs_missing += 1;
                push_issue(&mut issues, format!("blob {hash} is missing"));
            }
        }
    }
    let blobs_unverified = if options.verify_blobs {
        blobs_present.saturating_sub(blobs_verified.saturating_add(blobs_corrupt))
    } else {
        0
    };
    if blobs_unverified > 0 {
        push_issue(
            &mut issues,
            format!(
                "blob verification is partial: {blobs_unverified} referenced blob(s) were not \
                 decrypted/hashed (the {blob_verify_limit}-blob verification cap was reached); \
                 use a full verification or restore drill before relying on this result"
            ),
        );
        entries_valid = false;
    }
    if blobs_missing > 0 || blobs_corrupt > 0 {
        entries_valid = false;
    }

    let rollback = match options.anchor {
        // An empty repository has no generation to anchor yet.
        Some(_) if generation == 0 => None,
        Some(anchor) => match anchor.check(
            &session.metadata.repository_id,
            generation,
            options.allow_rollback,
        ) {
            Ok(check) => Some(check),
            Err(error) => {
                if error
                    .downcast_ref::<BackupSecurityError>()
                    .is_some_and(|error| {
                        matches!(error, BackupSecurityError::RollbackDetected { .. })
                    })
                    && let Err(event_error) = append_event(
                        &session.root,
                        "snapshot.rollback_rejected",
                        serde_json::json!({
                            "repository_id": session.metadata.repository_id,
                            "generation": generation,
                            "operation": "verify",
                            "allow_rollback": options.allow_rollback,
                            "issues": format!("{error:#}"),
                        }),
                    )
                {
                    tracing::warn!(%event_error, "rollback rejection audit event could not be appended");
                }
                return Err(error);
            }
        },
        None => None,
    };

    let tombstones_valid = session.metadata.validate_structure().is_ok();
    let chain_valid = format::validate_chain(&session.metadata, &snapshots).is_ok();
    let signed_head_consistent = head_issues.is_empty();
    let integrity_valid = issues.is_empty()
        && chain_valid
        && tombstones_valid
        && entries_valid
        && blobs_missing == 0
        && blobs_corrupt == 0
        && signed_head_consistent;
    // Record the anchor only after a structurally valid verification. A
    // corrupt repository must not advance the high-water mark and block a
    // later restore of the last known-good generation. An integrity-valid but
    // unsigned repository still records the observed generation because v2
    // repositories remain readable; the overall `valid` flag stays false.
    let mut anchor_update = None;
    if integrity_valid
        && generation > 0
        && let Some(anchor) = options.anchor
    {
        anchor_update = Some(
            anchor
                .record_verified(
                    &session.metadata.repository_id,
                    &session.root.to_string_lossy(),
                    snapshots.last().map(ValidatedSnapshot::id),
                    generation,
                    "verify",
                    options.allow_rollback,
                )
                .with_context(
                    || "verification succeeded but the anti-rollback anchor could not be updated",
                )?,
        );
    }
    if !signed && generation > 0 {
        push_issue(
            &mut issues,
            "repository format is unsigned; contents are encrypted/MACed but not authentic"
                .to_string(),
        );
    }
    if !revoked_signature_warnings.is_empty()
        && let Err(error) = append_event(
            &session.root,
            "snapshot.revoked_key_allowed",
            serde_json::json!({
                "repository_id": session.metadata.repository_id,
                "generation": generation,
                "operation": "verify",
                "allow_revoked": options.allow_revoked,
                "warnings": revoked_signature_warnings,
            }),
        )
    {
        tracing::warn!(%error, "revoked-key verification audit event could not be appended");
    }
    if authenticity == "mixed" {
        push_issue(
            &mut issues,
            format!(
                "{unsigned_snapshots} historical snapshot(s) are unsigned after the v3 upgrade"
            ),
        );
    }
    // ST-14: compute the overall verdict AFTER every issue (including the
    // unsigned/mixed-chain issues above) is known, and split authenticity out.
    let authentic =
        authenticity == "signed" && metadata_signature.is_verified() && signed_head_consistent;
    let valid = integrity_valid && authentic && issues.is_empty();
    Ok(RepositoryVerifyReport {
        repository: session.root.to_string_lossy().to_string(),
        format_version: session.metadata.format_version,
        encrypted: session.metadata.encryption.enabled,
        signed,
        authenticity,
        signing_status: if signed { "signed" } else { "unsigned" }.to_string(),
        keyring: session.keyring.as_ref().map(Keyring::summary),
        metadata_signature,
        generation,
        latest_snapshot_id,
        snapshot_count: snapshots.len(),
        signed_snapshots,
        unsigned_snapshots,
        chain_valid,
        tombstones_valid,
        entries_valid,
        signed_head_consistent,
        head_issues,
        blob_verification: blob_verification_mode(options.verify_blobs, blobs_unverified)
            .to_string(),
        blobs_present,
        blobs_missing,
        blobs_verified,
        blobs_corrupt,
        blobs_unverified,
        blob_verify_limit,
        rollback,
        anchor_update,
        revoked_signature_warnings,
        integrity_valid,
        authentic,
        valid,
        issues,
        checked_at: now_rfc3339(),
    })
}

#[cfg(test)]
mod tests {
    use super::blob_verification_mode;

    #[test]
    fn partial_blob_verification_is_not_reported_as_full() {
        assert_eq!(blob_verification_mode(true, 0), "full");
        assert_eq!(blob_verification_mode(true, 1), "partial");
        assert_eq!(blob_verification_mode(false, 99), "presence");
    }
}
