//! Root-owned hash-chained audit log.
//!
//! Each JSONL entry contains its sequence number, the previous entry hash, and
//! a SHA-256 over the domain-separated canonical entry. Verification walks the
//! whole chain, so a modified field, sequence, or previous hash fails closed.
//! Appends take an advisory lock on `audit/audit.lock` and are fsynced; this is
//! same-host, single-executor coordination, not a distributed lock.
//!
//! A separate local head file detects log-only truncation. A root/admin
//! attacker can rewrite both files; no external trust anchor is used.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::canonical::{canonical_json, is_lower_hex, sha256_hex};
use crate::intent::Role;
use crate::layout::{
    FILE_PRIVATE_MODE, LayoutError, RootLayout, validate_existing_dir, validate_existing_file,
};

/// Audit schema version.
pub const AUDIT_SCHEMA: &str = "vp-custos-root-audit-v1";
/// Domain separator for audit entry hashes.
pub const AUDIT_DOMAIN: &[u8] = b"VP-CUSTOS-ROOT-AUDIT-V1\0";
/// Genesis previous hash.
pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";
/// Bound on one JSONL record.
pub const MAX_AUDIT_LINE_BYTES: usize = 64 * 1024;
/// Bound on chain length for one verification pass.
pub const MAX_AUDIT_ENTRIES: u64 = 1_000_000;

#[cfg(target_os = "macos")]
const O_NOFOLLOW: i32 = 0x0100;
#[cfg(target_os = "linux")]
const O_NOFOLLOW: i32 = 0x20000;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
const O_NOFOLLOW: i32 = 0;

/// One audited event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditEntry {
    pub schema: String,
    pub seq: u64,
    pub prev_hash: String,
    pub recorded_at_unix: i64,
    pub kind: String,
    pub action_id: String,
    pub intent_id: String,
    pub epoch: u64,
    pub target_hash: String,
    pub signer_roles: Vec<Role>,
    pub receipt_file: String,
    pub receipt_sha256: String,
}

/// The persisted envelope: entry plus its canonical hash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditRecord {
    pub entry: AuditEntry,
    pub hash: String,
}

/// Result of verifying a chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditChain {
    pub entries: u64,
    pub head_hash: String,
}

/// Input for a new audit entry; sequence and previous hash are filled by
/// [`append_audit`].
#[derive(Clone, Debug)]
pub struct AuditEvent {
    pub recorded_at_unix: i64,
    pub kind: String,
    pub action_id: String,
    pub intent_id: String,
    pub epoch: u64,
    pub target_hash: String,
    pub signer_roles: Vec<Role>,
    pub receipt_file: String,
    pub receipt_sha256: String,
}

/// Append one entry after validating the existing chain.
pub fn append_audit(
    layout: &RootLayout,
    expected_uid: u32,
    event: AuditEvent,
) -> Result<AuditRecord, AuditError> {
    validate_existing_dir(
        &layout.audit_dir(),
        expected_uid,
        crate::layout::DIR_PRIVATE_MODE,
    )?;
    let lock = open_audit_lock(layout, expected_uid)?;
    fs2::FileExt::lock_exclusive(&lock).map_err(|source| AuditError::Io {
        path: layout.audit_lock(),
        source,
    })?;

    let result = append_locked(layout, expected_uid, event);
    let _ = fs2::FileExt::unlock(&lock);
    result
}

fn open_validated_file(
    path: &Path,
    expected_uid: u32,
    allowed_mode: u32,
    write: bool,
) -> Result<File, AuditError> {
    let before = validate_existing_file(path, expected_uid, allowed_mode)?;
    let mut options = OpenOptions::new();
    options.read(true).write(write).custom_flags(O_NOFOLLOW);
    let file = options.open(path).map_err(|source| AuditError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let after = file.metadata().map_err(|source| AuditError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !after.file_type().is_file()
        || after.uid() != expected_uid
        || (after.mode() & 0o7777) & !allowed_mode != 0
        || after.dev() != before.dev()
        || after.ino() != before.ino()
    {
        return Err(AuditError::PathChanged(path.to_path_buf()));
    }
    Ok(file)
}

fn open_audit_lock(layout: &RootLayout, expected_uid: u32) -> Result<File, AuditError> {
    let path = layout.audit_lock();
    let create = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(FILE_PRIVATE_MODE)
        .open(&path);
    let file = match create {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            open_validated_file(&path, expected_uid, FILE_PRIVATE_MODE, true)?
        }
        Err(source) => {
            return Err(AuditError::Io {
                path: path.clone(),
                source,
            });
        }
    };
    file.set_permissions(fs::Permissions::from_mode(FILE_PRIVATE_MODE))
        .map_err(|source| AuditError::Io { path, source })?;
    Ok(file)
}

fn scan_chain_for_append(layout: &RootLayout, expected_uid: u32) -> Result<AuditChain, AuditError> {
    if let Some(anchor) = read_head_anchor(layout, expected_uid)?
        && let Some(chain) = chain_tail_matches_anchor(layout, expected_uid, &anchor)?
    {
        return Ok(chain);
    }
    scan_chain(layout, expected_uid)
}

fn chain_tail_matches_anchor(
    layout: &RootLayout,
    expected_uid: u32,
    anchor: &AuditHeadAnchor,
) -> Result<Option<AuditChain>, AuditError> {
    let path = layout.audit_log();
    match fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((anchor.entries == 0).then(empty_chain));
        }
        Err(source) => {
            return Err(AuditError::Io {
                path: path.clone(),
                source,
            });
        }
    }
    let file = open_validated_file(&path, expected_uid, FILE_PRIVATE_MODE, false)?;
    let length = file
        .metadata()
        .map_err(|source| AuditError::Io {
            path: path.clone(),
            source,
        })?
        .len();
    if anchor.entries == 0 {
        return Ok((length == 0).then(empty_chain));
    }
    if length == 0 {
        return Ok(None);
    }
    use std::io::{Read as _, Seek as _, SeekFrom};
    let window = (MAX_AUDIT_LINE_BYTES as u64).saturating_add(1).min(length);
    let mut reader = file;
    reader
        .seek(SeekFrom::Start(length - window))
        .map_err(|source| AuditError::Io {
            path: path.clone(),
            source,
        })?;
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|source| AuditError::Io {
            path: path.clone(),
            source,
        })?;
    if bytes.last() != Some(&b'\n') {
        return Ok(None);
    }
    let trimmed = &bytes[..bytes.len().saturating_sub(1)];
    let start = match trimmed
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map(|i| i + 1)
    {
        Some(start) => start,
        None if length > window => return Ok(None),
        None => 0,
    };
    let Some(last_line) = trimmed.get(start..) else {
        return Ok(None);
    };
    let Ok(record) = serde_json::from_slice::<AuditRecord>(last_line) else {
        return Ok(None);
    };
    if record.entry.schema != AUDIT_SCHEMA
        || record.entry.seq != anchor.entries
        || record.hash != anchor.head_hash
    {
        return Ok(None);
    }
    let recomputed = match audit_hash(&record.entry) {
        Ok(hash) => hash,
        Err(_) => return Ok(None),
    };
    if recomputed != record.hash {
        return Ok(None);
    }
    Ok(Some(AuditChain {
        entries: anchor.entries,
        head_hash: anchor.head_hash.clone(),
    }))
}

fn append_locked(
    layout: &RootLayout,
    expected_uid: u32,
    event: AuditEvent,
) -> Result<AuditRecord, AuditError> {
    let chain = scan_chain_for_append(layout, expected_uid)?;
    if chain.entries >= MAX_AUDIT_ENTRIES {
        return Err(AuditError::TooManyEntries);
    }
    let entry = AuditEntry {
        schema: AUDIT_SCHEMA.to_string(),
        seq: chain.entries + 1,
        prev_hash: if chain.entries == 0 {
            GENESIS_HASH.to_string()
        } else {
            chain.head_hash
        },
        recorded_at_unix: event.recorded_at_unix,
        kind: event.kind,
        action_id: event.action_id,
        intent_id: event.intent_id,
        epoch: event.epoch,
        target_hash: event.target_hash,
        signer_roles: event.signer_roles,
        receipt_file: event.receipt_file,
        receipt_sha256: event.receipt_sha256,
    };
    let hash = audit_hash(&entry)?;
    let record = AuditRecord { entry, hash };
    let mut line = serde_json::to_vec(&record).map_err(AuditError::Json)?;
    line.push(b'\n');
    let path = layout.audit_log();
    if fs::symlink_metadata(&path).is_ok() {
        validate_existing_file(&path, expected_uid, FILE_PRIVATE_MODE)?;
    }
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(FILE_PRIVATE_MODE)
        .custom_flags(O_NOFOLLOW)
        .open(&path)
        .map_err(|source| AuditError::Io {
            path: path.clone(),
            source,
        })?;
    let metadata = file.metadata().map_err(|source| AuditError::Io {
        path: path.clone(),
        source,
    })?;
    if !metadata.file_type().is_file()
        || metadata.uid() != expected_uid
        || (metadata.mode() & 0o7777) & !FILE_PRIVATE_MODE != 0
    {
        return Err(AuditError::PathChanged(path));
    }
    let mut file = file;
    file.set_permissions(fs::Permissions::from_mode(FILE_PRIVATE_MODE))
        .map_err(|source| AuditError::Io {
            path: path.clone(),
            source,
        })?;
    file.write_all(&line)
        .and_then(|()| file.sync_all())
        .map_err(|source| AuditError::Io {
            path: path.clone(),
            source,
        })?;
    drop(file);
    write_head_anchor(layout, expected_uid, record.entry.seq, &record.hash)?;
    Ok(record)
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AuditHeadAnchor {
    schema: String,
    entries: u64,
    head_hash: String,
}

fn write_head_anchor(
    layout: &RootLayout,
    expected_uid: u32,
    entries: u64,
    head_hash: &str,
) -> Result<(), AuditError> {
    validate_existing_dir(
        &layout.audit_dir(),
        expected_uid,
        crate::layout::DIR_PRIVATE_MODE,
    )?;
    let anchor = AuditHeadAnchor {
        schema: "vp-custos-root-audit-head-v1".to_string(),
        entries,
        head_hash: head_hash.to_string(),
    };
    let bytes = serde_json::to_vec(&anchor).map_err(AuditError::Json)?;
    let path = layout.audit_head();
    let dir = layout.audit_dir();
    let temp = dir.join(format!(
        ".audit-head-tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0)
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_PRIVATE_MODE)
        .open(&temp)
        .map_err(|source| AuditError::Io {
            path: temp.clone(),
            source,
        })?;
    let result = (|| -> Result<(), AuditError> {
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|source| AuditError::Io {
                path: temp.clone(),
                source,
            })?;
        file.set_permissions(fs::Permissions::from_mode(FILE_PRIVATE_MODE))
            .map_err(|source| AuditError::Io {
                path: temp.clone(),
                source,
            })?;
        drop(file);
        fs::rename(&temp, &path).map_err(|source| AuditError::Io {
            path: path.clone(),
            source,
        })?;
        if let Ok(dir_file) = File::open(&dir) {
            let _ = dir_file.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn read_head_anchor(
    layout: &RootLayout,
    expected_uid: u32,
) -> Result<Option<AuditHeadAnchor>, AuditError> {
    let path = layout.audit_head();
    match fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(AuditError::Io { path, source });
        }
    }
    let mut file = open_validated_file(&path, expected_uid, FILE_PRIVATE_MODE, false)?;
    let metadata = file.metadata().map_err(|source| AuditError::Io {
        path: path.clone(),
        source,
    })?;
    if metadata.len() > 4096 {
        return Err(AuditError::InvalidHead("head anchor is too large".into()));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut bytes).map_err(|source| AuditError::Io {
        path: path.clone(),
        source,
    })?;
    let anchor: AuditHeadAnchor = serde_json::from_slice(&bytes).map_err(AuditError::Json)?;
    if anchor.schema != "vp-custos-root-audit-head-v1" {
        return Err(AuditError::InvalidHead(
            "head anchor schema mismatch".into(),
        ));
    }
    Ok(Some(anchor))
}

/// Verify the complete audit chain. A missing log is a valid empty chain.
pub fn verify_audit_chain(
    layout: &RootLayout,
    expected_uid: u32,
) -> Result<AuditChain, AuditError> {
    if let Err(error) = fs::symlink_metadata(layout.audit_dir()) {
        return if error.kind() == io::ErrorKind::NotFound {
            Ok(empty_chain())
        } else {
            Err(AuditError::Io {
                path: layout.audit_dir(),
                source: error,
            })
        };
    }
    validate_existing_dir(
        &layout.audit_dir(),
        expected_uid,
        crate::layout::DIR_PRIVATE_MODE,
    )?;
    let lock = existing_lock(layout, expected_uid)?;
    if let Some(lock) = &lock {
        fs2::FileExt::lock_shared(lock).map_err(|source| AuditError::Io {
            path: layout.audit_lock(),
            source,
        })?;
    }
    let result = scan_chain(layout, expected_uid);
    if let Some(lock) = &lock {
        let _ = fs2::FileExt::unlock(lock);
    }
    result
}

fn existing_lock(layout: &RootLayout, expected_uid: u32) -> Result<Option<File>, AuditError> {
    let path = layout.audit_lock();
    match fs::symlink_metadata(&path) {
        Ok(_) => Ok(Some(open_validated_file(
            &path,
            expected_uid,
            FILE_PRIVATE_MODE,
            false,
        )?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(AuditError::Io { path, source }),
    }
}

fn scan_chain(layout: &RootLayout, expected_uid: u32) -> Result<AuditChain, AuditError> {
    let path = layout.audit_log();
    match fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return match read_head_anchor(layout, expected_uid)? {
                Some(anchor) if anchor.entries != 0 || anchor.head_hash != GENESIS_HASH => {
                    Err(AuditError::InvalidHead(
                        "audit log is missing but an audit head remains".into(),
                    ))
                }
                _ => Ok(empty_chain()),
            };
        }
        Err(source) => return Err(AuditError::Io { path, source }),
    }
    let file = open_validated_file(&path, expected_uid, FILE_PRIVATE_MODE, false)?;

    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut expected_seq = 1u64;
    let mut previous = GENESIS_HASH.to_string();
    let mut line_number = 0u64;
    loop {
        line.clear();
        let read = std::io::Read::take(&mut reader, (MAX_AUDIT_LINE_BYTES + 1) as u64)
            .read_until(b'\n', &mut line)
            .map_err(|source| AuditError::Io {
                path: path.clone(),
                source,
            })?;
        if read == 0 {
            break;
        }
        line_number += 1;
        if line.len() > MAX_AUDIT_LINE_BYTES {
            return Err(AuditError::LineTooLong { line: line_number });
        }
        if line.last() != Some(&b'\n') {
            return Err(AuditError::InvalidHead(format!(
                "unterminated audit record on line {line_number}"
            )));
        }
        if line_number > MAX_AUDIT_ENTRIES {
            return Err(AuditError::TooManyEntries);
        }
        let record: AuditRecord =
            serde_json::from_slice(&line).map_err(|source| AuditError::JsonAt {
                line: line_number,
                source,
            })?;
        if record.entry.schema != AUDIT_SCHEMA {
            return Err(AuditError::InvalidSchema {
                line: line_number,
                schema: record.entry.schema,
            });
        }
        if record.entry.seq != expected_seq {
            return Err(AuditError::Sequence {
                line: line_number,
                expected: expected_seq,
                actual: record.entry.seq,
            });
        }
        if record.entry.prev_hash != previous {
            return Err(AuditError::PreviousHash {
                line: line_number,
                expected: previous,
                actual: record.entry.prev_hash,
            });
        }
        let recomputed = audit_hash(&record.entry)?;
        if record.hash != recomputed {
            return Err(AuditError::HashMismatch {
                line: line_number,
                stored: record.hash,
                computed: recomputed,
            });
        }
        previous = record.hash;
        expected_seq += 1;
    }
    let entries = expected_seq - 1;
    match read_head_anchor(layout, expected_uid)? {
        Some(anchor) => {
            if anchor.entries != entries || anchor.head_hash != previous {
                return Err(AuditError::InvalidHead(format!(
                    "head anchor mismatch: anchored {} entries ending {}, log has {} entries ending {}",
                    anchor.entries, anchor.head_hash, entries, previous
                )));
            }
        }
        None if entries > 0 => {
            return Err(AuditError::InvalidHead(
                "head anchor is missing for a non-empty audit log".into(),
            ));
        }
        None => {}
    }
    Ok(AuditChain {
        entries,
        head_hash: previous,
    })
}

fn empty_chain() -> AuditChain {
    AuditChain {
        entries: 0,
        head_hash: GENESIS_HASH.to_string(),
    }
}

/// Domain-separated canonical hash of an audit entry.
pub fn audit_hash(entry: &AuditEntry) -> Result<String, AuditError> {
    let body = canonical_json(entry)?;
    let mut message = Vec::with_capacity(AUDIT_DOMAIN.len() + body.len());
    message.extend_from_slice(AUDIT_DOMAIN);
    message.extend_from_slice(&body);
    Ok(sha256_hex(&message))
}

/// True when `hash` is a well-formed audit hash.
pub fn valid_audit_hash(hash: &str) -> bool {
    is_lower_hex(hash, 64, 64)
}

/// Typed audit failures.
#[derive(Debug, Error)]
pub enum AuditError {
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error("canonical audit hash error: {0}")]
    Canonical(#[from] crate::canonical::CanonicalError),
    #[error("audit JSON error: {0}")]
    Json(#[source] serde_json::Error),
    #[error("audit JSON error on line {line}: {source}")]
    JsonAt {
        line: u64,
        #[source]
        source: serde_json::Error,
    },
    #[error("audit I/O failed: {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("audit line {line} exceeds {MAX_AUDIT_LINE_BYTES} bytes")]
    LineTooLong { line: u64 },
    #[error("audit chain exceeds {MAX_AUDIT_ENTRIES} entries")]
    TooManyEntries,
    #[error("audit line {line} has schema {schema:?}")]
    InvalidSchema { line: u64, schema: String },
    #[error("audit sequence mismatch on line {line}: expected {expected}, got {actual}")]
    Sequence {
        line: u64,
        expected: u64,
        actual: u64,
    },
    #[error("audit previous-hash mismatch on line {line}: expected {expected}, got {actual}")]
    PreviousHash {
        line: u64,
        expected: String,
        actual: String,
    },
    #[error("audit hash mismatch on line {line}: stored {stored}, computed {computed}")]
    HashMismatch {
        line: u64,
        stored: String,
        computed: String,
    },
    #[error("audit head anchor invalid: {0}")]
    InvalidHead(String),
    #[error("audit path changed or is not safe: {0}")]
    PathChanged(std::path::PathBuf),
}
