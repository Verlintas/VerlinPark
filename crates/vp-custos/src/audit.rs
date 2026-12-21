//! Append-only, hash-chained Custos audit log.
//!
//! The audit is metadata only: probes, vault state, ring lifecycle, and
//! (later) notices/actions. Callers must never put prompts, messages, tool
//! output, file contents, screen data, or secrets in a payload.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const AUDIT_SCHEMA: &str = "verlinpark.custos_audit/v1";
pub const AUDIT_FILE: &str = "events.jsonl";
pub const AUDIT_HEAD_FILE: &str = "head.json";
const MAX_AUDIT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PAYLOAD_BYTES: usize = 8 * 1024;
const MAX_KIND_BYTES: usize = 80;

#[cfg(target_os = "macos")]
const O_NOFOLLOW: i32 = 0x0100;
#[cfg(target_os = "linux")]
const O_NOFOLLOW: i32 = 0x20000;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
const O_NOFOLLOW: i32 = 0;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AuditHead {
    schema: String,
    entries: u64,
    last_hash: Option<String>,
}

fn write_head(dir: &Path, entries: u64, last_hash: Option<String>) -> Result<()> {
    let head = AuditHead {
        schema: "verlinpark.custos_audit_head/v1".to_string(),
        entries,
        last_hash,
    };
    let path = dir.join(AUDIT_HEAD_FILE);
    let tmp = dir.join(format!(
        ".head-{}-{}.tmp",
        std::process::id(),
        vp_protocol::now_rfc3339()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(&tmp)
        .with_context(|| format!("creating {}", tmp.display()))?;
    set_mode(&tmp, 0o600)?;
    let bytes = serde_json::to_vec(&head)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    if let Err(error) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(error).with_context(|| format!("updating {}", path.display()));
    }
    set_mode(&path, 0o600)?;
    Ok(())
}

fn read_head(dir: &Path) -> Result<Option<AuditHead>> {
    let path = dir.join(AUDIT_HEAD_FILE);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() || metadata.len() > 4096
    {
        bail!("audit head anchor is not a bounded regular file");
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(O_NOFOLLOW);
    }
    let file = options
        .open(&path)
        .with_context(|| format!("reading {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let opened = file.metadata()?;
        if !opened.is_file()
            || opened.dev() != metadata.dev()
            || opened.ino() != metadata.ino()
            || opened.uid() != fs::symlink_metadata(dir)?.uid()
            || opened.mode() & 0o077 != 0
        {
            bail!("audit head has unsafe ownership, mode, or identity");
        }
    }
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes)?;
    if bytes.len() > 4096 {
        bail!("audit head exceeds size cap");
    }
    let head: AuditHead =
        serde_json::from_slice(&bytes).context("audit head anchor is malformed")?;
    if head.schema != "verlinpark.custos_audit_head/v1" {
        bail!("audit head anchor schema mismatch");
    }
    Ok(Some(head))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditEntry {
    pub schema: String,
    pub seq: u64,
    pub at: String,
    pub kind: String,
    pub payload: Value,
    pub prev_hash: String,
    pub hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditReport {
    pub schema: String,
    pub state: String,
    pub path: String,
    pub entries: u64,
    pub last_hash: Option<String>,
    pub errors: Vec<String>,
}

pub fn audit_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("custos").join("audit")
}

pub fn audit_path(data_dir: &Path) -> PathBuf {
    audit_dir(data_dir).join(AUDIT_FILE)
}

/// Append one entry with an exclusive file lock. The file is 0600 and the
/// directory is 0700. A full/oversized audit fails closed instead of silently
/// dropping history.
pub fn append(data_dir: &Path, kind: &str, payload: Value) -> Result<AuditEntry> {
    if kind.is_empty()
        || kind.len() > MAX_KIND_BYTES
        || !kind.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        })
    {
        bail!("invalid audit kind");
    }
    let payload_bytes = serde_json::to_vec(&payload)?;
    if payload_bytes.len() > MAX_PAYLOAD_BYTES {
        bail!("audit payload exceeds {MAX_PAYLOAD_BYTES} bytes");
    }
    let dir = audit_dir(data_dir);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    set_mode(&dir, 0o700)?;
    let path = audit_path(data_dir);
    if let Ok(metadata) = fs::symlink_metadata(&path)
        && (metadata.file_type().is_symlink() || !metadata.file_type().is_file())
    {
        bail!("audit log path is not a regular file: {}", path.display());
    }
    let mut options = OpenOptions::new();
    options.create(true).read(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600).custom_flags(O_NOFOLLOW);
    }
    let mut file = options
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let opened = file.metadata()?;
        let expected = fs::symlink_metadata(&path)?;
        if opened.dev() != expected.dev()
            || opened.ino() != expected.ino()
            || !opened.file_type().is_file()
        {
            bail!("audit log changed while opening: {}", path.display());
        }
    }
    set_mode(&path, 0o600)?;
    file.lock_exclusive()?;
    let result = (|| -> Result<AuditEntry> {
        let length = file.metadata()?.len();
        if length > MAX_AUDIT_BYTES {
            bail!("audit log exceeds {MAX_AUDIT_BYTES} bytes");
        }
        let mut report = verify_open_log(data_dir, &file, empty_report(data_dir))?;
        check_head(&dir, &mut report);
        if report.state == "invalid" {
            bail!(
                "refusing to append to an invalid audit log: {}",
                report.errors.join("; ")
            );
        }
        let seq = report.entries;
        let prev_hash = report.last_hash.unwrap_or_else(|| "genesis".to_string());
        let entry = AuditEntry {
            schema: AUDIT_SCHEMA.to_string(),
            seq: seq.saturating_add(1),
            at: vp_protocol::now_rfc3339(),
            kind: kind.to_string(),
            payload,
            prev_hash,
            hash: String::new(),
        };
        let hash = entry_hash(&entry)?;
        let entry = AuditEntry { hash, ..entry };
        let mut line = serde_json::to_vec(&entry)?;
        line.push(b'\n');
        if length.saturating_add(line.len() as u64) > MAX_AUDIT_BYTES {
            bail!("audit append would exceed {MAX_AUDIT_BYTES} bytes");
        }
        file.seek(SeekFrom::End(0))?;
        file.write_all(&line)?;
        file.sync_data()?;
        write_head(&dir, entry.seq, Some(entry.hash.clone()))?;
        Ok(entry)
    })();
    let _ = file.unlock();
    result
}

/// Verify the complete chain. Missing file is `missing`; malformed or broken
/// chain is `invalid`; otherwise `ok`.
pub fn verify(data_dir: &Path) -> Result<AuditReport> {
    let path = audit_path(data_dir);
    let mut report = empty_report(data_dir);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            check_head(&audit_dir(data_dir), &mut report);
            return Ok(report);
        }
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        report.state = "invalid".to_string();
        report
            .errors
            .push("audit log is not a regular file (symlink rejected)".to_string());
        return Ok(report);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.permissions().mode() & 0o077 != 0 {
            report.state = "invalid".to_string();
            report
                .errors
                .push("audit log is group/other accessible".to_string());
            return Ok(report);
        }
        if let Ok(dir_metadata) = fs::symlink_metadata(audit_dir(data_dir))
            && dir_metadata.uid() != metadata.uid()
        {
            report.state = "invalid".to_string();
            report
                .errors
                .push("audit log owner differs from the audit directory owner".to_string());
            return Ok(report);
        }
    }
    if metadata.len() > MAX_AUDIT_BYTES {
        report.state = "invalid".to_string();
        report.errors.push("audit log exceeds size cap".to_string());
        return Ok(report);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(O_NOFOLLOW);
    }
    let file = options
        .open(&path)
        .with_context(|| format!("reading {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let opened = file.metadata()?;
        if opened.dev() != metadata.dev() || opened.ino() != metadata.ino() {
            report.state = "invalid".to_string();
            report
                .errors
                .push("audit log changed while opening".to_string());
            return Ok(report);
        }
    }
    file.lock_shared()?;
    let mut report = verify_open_log(data_dir, &file, report)?;
    check_head(&audit_dir(data_dir), &mut report);
    let _ = file.unlock();
    Ok(report)
}

fn empty_report(data_dir: &Path) -> AuditReport {
    AuditReport {
        schema: "verlinpark.custos_audit_report/v1".to_string(),
        state: "missing".to_string(),
        path: audit_path(data_dir).to_string_lossy().to_string(),
        entries: 0,
        last_hash: None,
        errors: Vec::new(),
    }
}

fn verify_open_log(data_dir: &Path, file: &File, mut report: AuditReport) -> Result<AuditReport> {
    let mut text = String::new();
    let mut reader = file.try_clone()?;
    reader.seek(SeekFrom::Start(0))?;
    reader.take(MAX_AUDIT_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_AUDIT_BYTES || (!text.is_empty() && !text.ends_with('\n')) {
        report.state = "invalid".to_string();
        report
            .errors
            .push("audit log exceeds size cap or has an unterminated record".to_string());
        return Ok(report);
    }
    verify_text(data_dir, text, report)
}

fn check_head(dir: &Path, report: &mut AuditReport) {
    match read_head(dir) {
        Ok(Some(head)) => {
            if head.entries != report.entries || head.last_hash != report.last_hash {
                report.state = "invalid".to_string();
                report.errors.push(format!(
                    "audit head anchor mismatch: anchored {} entries ending {:?}, log has {} entries ending {:?}",
                    head.entries, head.last_hash, report.entries, report.last_hash
                ));
            }
        }
        Ok(None) if report.entries > 0 => {
            report.state = "invalid".to_string();
            report
                .errors
                .push("audit head anchor is missing for a non-empty audit log".to_string());
        }
        Ok(None) => {}
        Err(error) => {
            report.state = "invalid".to_string();
            report
                .errors
                .push(format!("audit head anchor invalid: {error}"));
        }
    }
}

fn verify_text(data_dir: &Path, text: String, mut report: AuditReport) -> Result<AuditReport> {
    let _ = data_dir;
    let mut expected_seq = 1u64;
    let mut prev = "genesis".to_string();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let entry: AuditEntry = match serde_json::from_str(line) {
            Ok(entry) => entry,
            Err(error) => {
                report.state = "invalid".to_string();
                report
                    .errors
                    .push(format!("line {} invalid: {error}", index + 1));
                return Ok(report);
            }
        };
        if entry.schema != AUDIT_SCHEMA {
            report.state = "invalid".to_string();
            report
                .errors
                .push(format!("line {} schema mismatch", index + 1));
            return Ok(report);
        }
        if entry.seq != expected_seq {
            report.state = "invalid".to_string();
            report.errors.push(format!(
                "line {} sequence {} != {}",
                index + 1,
                entry.seq,
                expected_seq
            ));
            return Ok(report);
        }
        if entry.prev_hash != prev {
            report.state = "invalid".to_string();
            report
                .errors
                .push(format!("line {} previous hash mismatch", index + 1));
            return Ok(report);
        }
        if entry_hash(&entry)? != entry.hash {
            report.state = "invalid".to_string();
            report
                .errors
                .push(format!("line {} hash mismatch", index + 1));
            return Ok(report);
        }
        prev = entry.hash.clone();
        expected_seq = expected_seq.saturating_add(1);
        report.entries = report.entries.saturating_add(1);
        report.last_hash = Some(entry.hash);
    }
    report.state = if report.entries == 0 {
        "missing".to_string()
    } else {
        "ok".to_string()
    };
    Ok(report)
}

fn entry_hash(entry: &AuditEntry) -> Result<String> {
    let body = serde_json::json!({
        "schema": entry.schema,
        "seq": entry.seq,
        "at": entry.at,
        "kind": entry.kind,
        "payload": entry.payload,
        "prev_hash": entry.prev_hash,
    });
    let digest = Sha256::digest(serde_json::to_vec(&body)?);
    Ok(format!("sha256:{}", hex(&digest)))
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn set_mode(path: &Path, mode: u32) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_and_verify_chain() {
        let dir = tempfile::TempDir::new().unwrap();
        assert_eq!(verify(dir.path()).unwrap().state, "missing");
        append(
            dir.path(),
            "custos.start",
            serde_json::json!({"role":"core"}),
        )
        .unwrap();
        append(dir.path(), "vault.check", serde_json::json!({"state":"ok"})).unwrap();
        let report = verify(dir.path()).unwrap();
        assert_eq!(report.state, "ok");
        assert_eq!(report.entries, 2);
        assert!(report.last_hash.unwrap().starts_with("sha256:"));
    }

    #[test]
    fn tampering_breaks_the_chain() {
        let dir = tempfile::TempDir::new().unwrap();
        append(dir.path(), "one", serde_json::json!({})).unwrap();
        append(dir.path(), "two", serde_json::json!({})).unwrap();
        let path = audit_path(dir.path());
        let text = fs::read_to_string(&path).unwrap();
        let tampered = text.replacen("\"kind\":\"one\"", "\"kind\":\"bad\"", 1);
        fs::write(&path, tampered).unwrap();
        let report = verify(dir.path()).unwrap();
        assert_eq!(report.state, "invalid");
    }

    #[test]
    fn oversized_payload_is_rejected() {
        let dir = tempfile::TempDir::new().unwrap();
        let payload = serde_json::json!({"blob": "x".repeat(MAX_PAYLOAD_BYTES + 1)});
        assert!(append(dir.path(), "too.big", payload).is_err());
    }

    #[test]
    fn suffix_truncation_and_symlinked_audit_are_rejected() {
        let dir = tempfile::TempDir::new().unwrap();
        append(dir.path(), "one", serde_json::json!({})).unwrap();
        append(dir.path(), "two", serde_json::json!({})).unwrap();
        append(dir.path(), "three", serde_json::json!({})).unwrap();
        let path = audit_path(dir.path());
        let text = fs::read_to_string(&path).unwrap();
        let truncated: String = text.lines().take(2).map(|l| format!("{l}\n")).collect();
        fs::write(&path, truncated).unwrap();
        let report = verify(dir.path()).unwrap();
        assert_eq!(report.state, "invalid");
        assert!(
            report.errors.iter().any(|e| e.contains("head anchor")),
            "{:?}",
            report.errors
        );

        let dir2 = tempfile::TempDir::new().unwrap();
        append(dir2.path(), "one", serde_json::json!({})).unwrap();
        let real = dir2.path().join("real.jsonl");
        fs::rename(audit_path(dir2.path()), &real).unwrap();
        std::os::unix::fs::symlink(&real, audit_path(dir2.path())).unwrap();
        let report = verify(dir2.path()).unwrap();
        assert_eq!(report.state, "invalid");
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.contains("symlink") || e.contains("regular file")),
            "{:?}",
            report.errors
        );
    }

    #[test]
    fn torn_tail_refuses_append_and_verify_reports_invalid() {
        let dir = tempfile::tempdir().unwrap();
        append(dir.path(), "one", serde_json::json!({"ok": true})).unwrap();
        let path = audit_path(dir.path());
        let mut bytes = fs::read(&path).unwrap();
        bytes.pop();
        fs::write(&path, bytes).unwrap();
        let report = verify(dir.path()).unwrap();
        assert_eq!(report.state, "invalid");
        assert!(append(dir.path(), "two", serde_json::json!({})).is_err());
        fs::remove_file(path).unwrap();
        assert_eq!(verify(dir.path()).unwrap().state, "invalid");
    }
}
