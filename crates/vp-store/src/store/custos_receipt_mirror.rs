//! Durable CUSTOS action-receipt mirror.
//!
//! Receipts are operational idempotency rows, not session events. This module
//! keeps an append-only, hash-chained JSONL mirror under
//! `<data-dir>/custos/receipts/` so a database rebuild can reconstruct receipt
//! evidence without treating receipts as session projections.
//!
//! SQLite remains authoritative while it is healthy. The mirror is written
//! after the receipt transaction commits; a failed mirror append is repaired
//! from SQLite at startup. A mirror record that exists while SQLite has neither
//! the receipt nor a tombstone is reported as drift and preserved; startup and
//! `db-rebuild` replay it rather than deleting evidence.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use vp_protocol::custos::{
    CustosActionReceipt, CustosImportedReceiptBundleInfo, CustosReceiptBundle,
    CustosReceiptBundleImportResult, CustosReceiptMirrorStatus, CustosReceiptTombstone,
    RECEIPT_BUNDLE_SCHEMA,
};

use super::Store;
use super::lease::format_time;

const MIRROR_SCHEMA: &str = "verlinpark.custos_receipt_mirror/v1";
const MANIFEST_SCHEMA: &str = "verlinpark.custos_receipt_mirror_manifest/v1";
const MIRROR_DOMAIN: &[u8] = b"VP-CUSTOS-RECEIPT-MIRROR-V1\0";
const MAX_MIRROR_RECORDS: u64 = 100_000;
const MAX_MIRROR_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RECORD_BYTES: u64 = 1024 * 1024;
const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum MirrorState {
    Present,
    Erased,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MirrorBody {
    schema: String,
    seq: u64,
    intent_id: String,
    recorded_at_unix: i64,
    project_id: String,
    scope: String,
    state: MirrorState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt: Option<CustosActionReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    erased_at_unix: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MirrorRecord {
    #[serde(flatten)]
    body: MirrorBody,
    content_hash: String,
    prev_hash: String,
    hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MirrorManifest {
    schema: String,
    generation: u64,
    records: u64,
    tombstones: u64,
    head_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_head_hash: Option<String>,
    updated_at_unix: i64,
}

struct MirrorSnapshot {
    present: bool,
    records: Vec<MirrorRecord>,
    manifest: Option<MirrorManifest>,
    manifest_stale: bool,
}

struct ReceiptRow {
    created_at: String,
    project_id: String,
    scope: String,
    content_sha256: String,
    receipt: CustosActionReceipt,
}

struct TombstoneRow {
    erased_at_unix: i64,
    reason: String,
    content_sha256: String,
    mirrored: bool,
}

#[derive(Default)]
struct DbMirrorState {
    receipts: BTreeMap<String, ReceiptRow>,
    tombstones: BTreeMap<String, TombstoneRow>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(64);
    for byte in digest {
        output.push_str(&format!("{byte:02x}"));
    }
    output
}

fn receipt_content_hash(receipt: &CustosActionReceipt) -> Result<String> {
    let mut normalized = receipt.clone();
    normalized.replayed = false;
    let bytes =
        serde_json::to_vec(&normalized).context("serializing CUSTOS receipt for its mirror")?;
    Ok(sha256_hex(&bytes))
}

fn content_hash(body: &MirrorBody) -> Result<String> {
    Ok(sha256_hex(
        &serde_json::to_vec(body).context("serializing CUSTOS receipt mirror body")?,
    ))
}

fn record_hash(body: &MirrorBody, prev_hash: &str) -> Result<String> {
    let mut message = Vec::with_capacity(MIRROR_DOMAIN.len() + 128);
    message.extend_from_slice(MIRROR_DOMAIN);
    message.extend_from_slice(
        &serde_json::to_vec(body).context("serializing CUSTOS receipt mirror body")?,
    );
    message.extend_from_slice(prev_hash.as_bytes());
    Ok(sha256_hex(&message))
}

fn read_private_file(path: &Path, limit: u64) -> Result<Option<Vec<u8>>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        bail!(
            "CUSTOS receipt mirror path is not a regular file: {}",
            path.display()
        );
    }
    if metadata.mode() & 0o077 != 0 {
        bail!(
            "CUSTOS receipt mirror file is group/other accessible: {}",
            path.display()
        );
    }
    if metadata.len() > limit {
        bail!(
            "CUSTOS receipt mirror file exceeds the {limit} byte limit: {}",
            path.display()
        );
    }
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .with_context(|| format!("reading {}", path.display()))?;
    if bytes.len() as u64 > limit {
        bail!(
            "CUSTOS receipt mirror file exceeds the {limit} byte limit: {}",
            path.display()
        );
    }
    Ok(Some(bytes))
}

fn read_manifest(path: &Path) -> Result<Option<MirrorManifest>> {
    let Some(bytes) = read_private_file(path, 256 * 1024)? else {
        return Ok(None);
    };
    let manifest: MirrorManifest =
        serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?;
    if manifest.schema != MANIFEST_SCHEMA {
        bail!("unknown CUSTOS receipt mirror manifest schema");
    }
    Ok(Some(manifest))
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_record(record: &MirrorRecord, expected_seq: u64, prev_hash: &str) -> Result<()> {
    if record.body.schema != MIRROR_SCHEMA
        || record.body.seq != expected_seq
        || record.body.intent_id.trim().is_empty()
        || record.prev_hash != prev_hash
        || !valid_hash(&record.content_hash)
        || !valid_hash(&record.hash)
    {
        bail!("CUSTOS receipt mirror record {expected_seq} is malformed");
    }
    let expected_content = content_hash(&record.body)?;
    if expected_content != record.content_hash {
        bail!("CUSTOS receipt mirror record {expected_seq} content hash mismatch");
    }
    let expected_hash = record_hash(&record.body, prev_hash)?;
    if expected_hash != record.hash {
        bail!("CUSTOS receipt mirror record {expected_seq} chain hash mismatch");
    }
    match record.body.state {
        MirrorState::Present => {
            if record.body.receipt.is_none()
                || record.body.content_sha256.is_none()
                || record.body.erased_at_unix.is_some()
            {
                bail!("CUSTOS receipt mirror present record {expected_seq} is incomplete");
            }
            let receipt = record.body.receipt.as_ref().expect("checked above");
            if receipt.intent_id != record.body.intent_id
                || receipt_content_hash(receipt)?
                    != record.body.content_sha256.clone().unwrap_or_default()
            {
                bail!("CUSTOS receipt mirror record {expected_seq} receipt hash mismatch");
            }
        }
        MirrorState::Erased => {
            if record.body.receipt.is_some()
                || record.body.content_sha256.is_none()
                || record.body.reason.is_none()
            {
                bail!("CUSTOS receipt mirror erased record {expected_seq} is incomplete");
            }
        }
    }
    Ok(())
}

impl Store {
    fn receipt_mirror_dir(&self) -> PathBuf {
        self.data_dir.join("custos").join("receipts")
    }

    fn receipt_mirror_log(&self) -> PathBuf {
        self.receipt_mirror_dir().join("receipts.jsonl")
    }

    fn receipt_mirror_manifest(&self) -> PathBuf {
        self.receipt_mirror_dir().join("manifest.json")
    }

    fn receipt_mirror_error(&self) -> PathBuf {
        self.receipt_mirror_dir().join("mirror.error")
    }

    fn record_receipt_mirror_failure(&self, intent_id: &str, error: &str) {
        let path = self.receipt_mirror_error();
        let write = (|| -> Result<()> {
            self.ensure_receipt_mirror_dir()?;
            if let Ok(metadata) = fs::symlink_metadata(&path)
                && (metadata.file_type().is_symlink() || !metadata.file_type().is_file())
            {
                bail!("receipt mirror error marker path is unsafe");
            }
            let payload = serde_json::json!({
                "intent_id": intent_id,
                "error": error.chars().take(512).collect::<String>(),
                "recorded_at": vp_protocol::now_rfc3339(),
            });
            fs::write(&path, serde_json::to_vec(&payload)?)?;
            crate::paths::ensure_private_file(&path)?;
            Ok(())
        })();
        if let Err(marker_error) = write {
            tracing::error!(
                %marker_error,
                intent_id,
                "failed to write CUSTOS receipt mirror error marker"
            );
        }
    }

    fn clear_receipt_mirror_failure(&self) {
        let path = self.receipt_mirror_error();
        if let Err(error) = fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, path = %path.display(), "failed to clear CUSTOS receipt mirror error marker");
        }
    }

    fn receipt_mirror_failure_issue(&self) -> Option<String> {
        let path = self.receipt_mirror_error();
        let metadata = fs::symlink_metadata(&path).ok()?;
        if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
            return Some("receipt mirror append failure marker is not a regular file".to_string());
        }
        let detail = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|value| {
                value
                    .get("error")
                    .and_then(|error| error.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "unreadable marker".to_string());
        Some(format!(
            "previous receipt mirror append failed ({}); reconcile or verify the mirror",
            detail.chars().take(200).collect::<String>()
        ))
    }

    fn imported_bundles_dir(&self) -> PathBuf {
        self.receipt_mirror_dir().join("imported")
    }

    fn imported_bundle_path(&self, bundle_sha256: &str) -> PathBuf {
        self.imported_bundles_dir()
            .join(format!("{bundle_sha256}.json"))
    }

    fn ensure_receipt_mirror_dir(&self) -> Result<()> {
        let dir = self.receipt_mirror_dir();
        match fs::symlink_metadata(&dir) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    bail!(
                        "CUSTOS receipt mirror directory is unsafe: {}",
                        dir.display()
                    );
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
            }
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", dir.display()));
            }
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("setting permissions on {}", dir.display()))?;
        Ok(())
    }

    fn ensure_imported_bundles_dir(&self) -> Result<()> {
        self.ensure_receipt_mirror_dir()?;
        let dir = self.imported_bundles_dir();
        match fs::symlink_metadata(&dir) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    bail!(
                        "CUSTOS imported receipt bundle directory is unsafe: {}",
                        dir.display()
                    );
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
            }
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", dir.display()));
            }
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("setting permissions on {}", dir.display()))?;
        Ok(())
    }

    fn write_imported_bundle_file(&self, bundle_sha256: &str, payload: &[u8]) -> Result<()> {
        self.ensure_imported_bundles_dir()?;
        let path = self.imported_bundle_path(bundle_sha256);
        match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    bail!("CUSTOS imported bundle path is unsafe: {}", path.display());
                }
                let existing =
                    fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
                if existing != payload {
                    bail!("CUSTOS imported bundle {bundle_sha256} conflicts with its file");
                }
                return Ok(());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", path.display()));
            }
        }
        let temp = path.with_extension("json.tmp");
        let _ = fs::remove_file(&temp);
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temp)
            .with_context(|| format!("creating {}", temp.display()))?;
        file.write_all(payload)
            .with_context(|| format!("writing {}", temp.display()))?;
        file.sync_all()
            .with_context(|| format!("syncing {}", temp.display()))?;
        fs::rename(&temp, &path)
            .with_context(|| format!("renaming {} to {}", temp.display(), path.display()))?;
        if let Ok(dir) = File::open(self.imported_bundles_dir()) {
            let _ = dir.sync_all();
        }
        Ok(())
    }

    fn truncate_torn_mirror_tail(&self) -> Result<()> {
        let path = self.receipt_mirror_log();
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
        };
        if bytes.is_empty() || bytes.last() == Some(&b'\n') {
            return Ok(());
        }
        let end = bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        let file = OpenOptions::new()
            .write(true)
            .open(&path)
            .with_context(|| format!("opening {} for tail repair", path.display()))?;
        file.set_len(end as u64)
            .with_context(|| format!("truncating {} to {end}", path.display()))?;
        file.sync_all()
            .with_context(|| format!("syncing {}", path.display()))?;
        Ok(())
    }

    fn read_receipt_mirror(&self) -> Result<MirrorSnapshot> {
        let path = self.receipt_mirror_log();
        let manifest = read_manifest(&self.receipt_mirror_manifest())?;
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if manifest
                    .as_ref()
                    .is_some_and(|manifest| manifest.records > 0)
                {
                    bail!("CUSTOS receipt mirror manifest exists without a record log");
                }
                return Ok(MirrorSnapshot {
                    present: false,
                    records: Vec::new(),
                    manifest,
                    manifest_stale: false,
                });
            }
            Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
        };
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            bail!("CUSTOS receipt mirror log is not a regular file");
        }
        if metadata.mode() & 0o077 != 0 {
            bail!("CUSTOS receipt mirror log is group/other accessible");
        }
        if metadata.len() > MAX_MIRROR_BYTES {
            bail!("CUSTOS receipt mirror log exceeds {MAX_MIRROR_BYTES} bytes");
        }
        let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        // A crash during append can leave one unterminated trailing record.
        // Ignore that uncommitted tail; reconcile/compact rewrites the file.
        let torn_tail = !bytes.is_empty() && bytes.last() != Some(&b'\n');
        let valid_end = if torn_tail {
            bytes
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map(|index| index + 1)
                .unwrap_or(0)
        } else {
            bytes.len()
        };
        let mut records = Vec::new();
        let mut prev_hash = GENESIS_HASH.to_string();
        let mut seq = 1u64;
        for line in bytes[..valid_end].split(|byte| *byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            if line.len() as u64 > MAX_RECORD_BYTES {
                bail!("CUSTOS receipt mirror record {seq} exceeds its size bound");
            }
            if seq > MAX_MIRROR_RECORDS {
                bail!("CUSTOS receipt mirror exceeds {MAX_MIRROR_RECORDS} records");
            }
            let record: MirrorRecord = serde_json::from_slice(line)
                .with_context(|| format!("parsing CUSTOS receipt mirror record {seq}"))?;
            validate_record(&record, seq, &prev_hash)?;
            prev_hash = record.hash.clone();
            records.push(record);
            seq += 1;
        }
        let mut manifest_stale = torn_tail;
        if let Some(manifest) = &manifest {
            if manifest.records > records.len() as u64 {
                bail!("CUSTOS receipt mirror is truncated below its manifest");
            }
            let manifest_head = if manifest.records == 0 {
                GENESIS_HASH
            } else {
                &records[(manifest.records - 1) as usize].hash
            };
            if manifest.head_hash != manifest_head || manifest.records != records.len() as u64 {
                // Compaction writes the manifest before the log rename, and
                // append writes the log before the manifest. Either order can
                // leave a valid chain with a stale manifest.
                manifest_stale = true;
            }
        } else if !records.is_empty() {
            manifest_stale = true;
        }
        Ok(MirrorSnapshot {
            present: true,
            records,
            manifest,
            manifest_stale,
        })
    }

    fn write_receipt_mirror_manifest(
        &self,
        records: &[MirrorRecord],
        generation: u64,
        previous_head_hash: Option<String>,
    ) -> Result<()> {
        self.ensure_receipt_mirror_dir()?;
        let tombstones = records
            .iter()
            .filter(|record| record.body.state == MirrorState::Erased)
            .count() as u64;
        let head = records
            .last()
            .map(|record| record.hash.clone())
            .unwrap_or_else(|| GENESIS_HASH.to_string());
        let manifest = MirrorManifest {
            schema: MANIFEST_SCHEMA.to_string(),
            generation,
            records: records.len() as u64,
            tombstones,
            head_hash: head,
            previous_head_hash,
            updated_at_unix: OffsetDateTime::now_utc().unix_timestamp(),
        };
        let bytes = serde_json::to_vec_pretty(&manifest)
            .context("serializing CUSTOS receipt mirror manifest")?;
        let path = self.receipt_mirror_manifest();
        let temp = path.with_extension("json.tmp");
        let _ = fs::remove_file(&temp);
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temp)
            .with_context(|| format!("creating {}", temp.display()))?;
        file.write_all(&bytes)
            .with_context(|| format!("writing {}", temp.display()))?;
        file.sync_all()
            .with_context(|| format!("syncing {}", temp.display()))?;
        fs::rename(&temp, &path)
            .with_context(|| format!("renaming {} to {}", temp.display(), path.display()))?;
        if let Ok(dir) = File::open(self.receipt_mirror_dir()) {
            let _ = dir.sync_all();
        }
        Ok(())
    }

    fn append_receipt_mirror_record(&self, body: MirrorBody) -> Result<()> {
        self.append_receipt_mirror_records(vec![body])
    }

    fn append_receipt_mirror_records(&self, bodies: Vec<MirrorBody>) -> Result<()> {
        let _guard = self
            .receipt_mirror_lock
            .lock()
            .map_err(|_| anyhow!("CUSTOS receipt mirror lock poisoned"))?;
        self.append_receipt_mirror_records_locked(bodies)
    }

    fn append_receipt_mirror_records_locked(&self, mut bodies: Vec<MirrorBody>) -> Result<()> {
        if bodies.is_empty() {
            return Ok(());
        }
        let snapshot = self.read_receipt_mirror()?;
        if snapshot.manifest_stale {
            // A stale manifest can be repaired, but only by an explicit
            // reconcile. Refuse to extend an ambiguous chain here.
            bail!("CUSTOS receipt mirror manifest is stale; run receipt reconcile");
        }
        let mut records = snapshot.records;
        let mut latest: BTreeMap<String, MirrorRecord> = BTreeMap::new();
        for record in &records {
            latest.insert(record.body.intent_id.clone(), record.clone());
        }
        let mut prev_hash = records
            .last()
            .map(|record| record.hash.clone())
            .unwrap_or_else(|| GENESIS_HASH.to_string());
        let start = records.len();
        for body in &mut bodies {
            body.schema = MIRROR_SCHEMA.to_string();
            if let Some(existing) = latest.get(&body.intent_id)
                && existing.body.state == body.state
                && existing.body.content_sha256 == body.content_sha256
                && existing.body.erased_at_unix == body.erased_at_unix
            {
                continue;
            }
            body.seq = records.len() as u64 + 1;
            if body.seq > MAX_MIRROR_RECORDS {
                bail!("CUSTOS receipt mirror is full");
            }
            let content_hash = content_hash(body)?;
            let hash = record_hash(body, &prev_hash)?;
            let record = MirrorRecord {
                body: body.clone(),
                content_hash,
                prev_hash: prev_hash.clone(),
                hash: hash.clone(),
            };
            prev_hash = hash;
            latest.insert(body.intent_id.clone(), record.clone());
            records.push(record);
        }
        if records.len() == start {
            return Ok(());
        }
        self.ensure_receipt_mirror_dir()?;
        let path = self.receipt_mirror_log();
        let mut encoded = Vec::with_capacity(records.len() - start);
        let mut added_bytes = 0u64;
        for record in &records[start..] {
            let line =
                serde_json::to_vec(record).context("serializing CUSTOS receipt mirror record")?;
            if line.len() as u64 > MAX_RECORD_BYTES {
                bail!("CUSTOS receipt mirror record exceeds its size bound");
            }
            added_bytes = added_bytes
                .checked_add(line.len() as u64 + 1)
                .ok_or_else(|| anyhow!("CUSTOS receipt mirror byte count overflowed"))?;
            encoded.push(line);
        }
        let existing_bytes = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        if existing_bytes.saturating_add(added_bytes) > MAX_MIRROR_BYTES {
            bail!("CUSTOS receipt mirror would exceed {MAX_MIRROR_BYTES} bytes");
        }
        if records.len() as u64 > MAX_MIRROR_RECORDS {
            bail!("CUSTOS receipt mirror exceeds {MAX_MIRROR_RECORDS} records");
        }
        let mut options = OpenOptions::new();
        options.create(true).append(true).mode(0o600);
        let mut file = options
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .with_context(|| format!("setting permissions on {}", path.display()))?;
        for line in &encoded {
            file.write_all(line)
                .with_context(|| format!("writing {}", path.display()))?;
            file.write_all(b"\n")
                .with_context(|| format!("writing {}", path.display()))?;
        }
        file.sync_all()
            .with_context(|| format!("syncing {}", path.display()))?;
        let generation = snapshot
            .manifest
            .map(|manifest| manifest.generation.saturating_add(1))
            .unwrap_or(1);
        self.write_receipt_mirror_manifest(&records, generation, None)
    }

    /// Append one committed receipt to the mirror. Failure is logged and left
    /// for startup reconciliation; the receipt transaction already committed.
    pub(crate) fn append_custos_receipt_mirror(&self, receipt: &CustosActionReceipt) {
        let (project_id, scope) = match self.custos_receipt_scope(receipt) {
            Ok(value) => value,
            Err(error) => {
                self.record_receipt_mirror_failure(&receipt.intent_id, &format!("{error:#}"));
                tracing::warn!(%error, intent_id = %receipt.intent_id, "failed to resolve CUSTOS receipt scope for mirror");
                return;
            }
        };
        let content_sha256 = match receipt_content_hash(receipt) {
            Ok(content_sha256) => content_sha256,
            Err(error) => {
                self.record_receipt_mirror_failure(&receipt.intent_id, &format!("{error:#}"));
                tracing::warn!(%error, intent_id = %receipt.intent_id, "failed to hash CUSTOS receipt for mirror");
                return;
            }
        };
        let body = MirrorBody {
            schema: MIRROR_SCHEMA.to_string(),
            seq: 0,
            intent_id: receipt.intent_id.clone(),
            recorded_at_unix: OffsetDateTime::now_utc().unix_timestamp(),
            project_id,
            scope,
            state: MirrorState::Present,
            receipt: Some(receipt.clone()),
            created_at: Some(
                OffsetDateTime::from_unix_timestamp(receipt.applied_at_unix)
                    .ok()
                    .and_then(|time| format_time(time).ok())
                    .unwrap_or_default(),
            ),
            erased_at_unix: None,
            reason: None,
            content_sha256: Some(content_sha256),
        };
        if let Err(error) = self.append_receipt_mirror_record(body.clone()) {
            tracing::warn!(%error, intent_id = %receipt.intent_id, "failed to append CUSTOS receipt mirror");
            // A stale manifest or a mirror that is merely behind SQLite can be
            // repaired from the committed row. This is best-effort; the next
            // startup reconcile performs the same repair.
            if let Err(error) = self.reconcile_custos_receipt_mirror() {
                self.record_receipt_mirror_failure(&receipt.intent_id, &format!("{error:#}"));
                tracing::warn!(%error, "failed to reconcile CUSTOS receipt mirror after append failure");
            } else if let Err(error) = self.append_receipt_mirror_record(body) {
                self.record_receipt_mirror_failure(&receipt.intent_id, &format!("{error:#}"));
                tracing::warn!(%error, intent_id = %receipt.intent_id, "failed to append CUSTOS receipt mirror after reconcile");
            } else {
                self.clear_receipt_mirror_failure();
            }
        } else {
            self.clear_receipt_mirror_failure();
        }
    }

    /// Append a bounded batch of content-free tombstones under one mirror
    /// lock and one manifest write.
    pub(crate) fn append_custos_receipt_tombstones_mirror(
        &self,
        tombstones: &[(String, i64, String, String)],
    ) -> Result<()> {
        let _guard = self
            .receipt_mirror_lock
            .lock()
            .map_err(|_| anyhow!("CUSTOS receipt mirror lock poisoned"))?;
        self.append_custos_receipt_tombstones_mirror_locked(tombstones)
    }

    fn append_custos_receipt_tombstones_mirror_locked(
        &self,
        tombstones: &[(String, i64, String, String)],
    ) -> Result<()> {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let bodies = tombstones
            .iter()
            .map(
                |(intent_id, erased_at_unix, reason, content_sha256)| MirrorBody {
                    schema: MIRROR_SCHEMA.to_string(),
                    seq: 0,
                    intent_id: intent_id.clone(),
                    recorded_at_unix: now,
                    project_id: String::new(),
                    scope: "unknown".to_string(),
                    state: MirrorState::Erased,
                    receipt: None,
                    created_at: None,
                    erased_at_unix: Some(*erased_at_unix),
                    reason: Some(reason.clone()),
                    content_sha256: Some(content_sha256.clone()),
                },
            )
            .collect();
        self.append_receipt_mirror_records_locked(bodies)
    }

    fn custos_receipt_scope(&self, receipt: &CustosActionReceipt) -> Result<(String, String)> {
        let conn = self.lock()?;
        custos_receipt_scope_conn(&conn, receipt)
    }

    fn read_receipt_db_state(&self) -> Result<DbMirrorState> {
        let conn = self.lock()?;
        let mut state = DbMirrorState::default();
        let mut stmt = conn.prepare(
            "SELECT intent_id, created_at, project_id, scope, result_json
             FROM custos_action_receipts
             ORDER BY intent_id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        for row in rows {
            let (intent_id, created_at, project_id, scope, result_json) = row?;
            let receipt: CustosActionReceipt = serde_json::from_str(&result_json)
                .with_context(|| format!("stored CUSTOS receipt {intent_id} is not JSON"))?;
            let content_sha256 = receipt_content_hash(&receipt)?;
            state.receipts.insert(
                intent_id,
                ReceiptRow {
                    created_at,
                    project_id,
                    scope,
                    content_sha256,
                    receipt,
                },
            );
        }
        let mut stmt = conn.prepare(
            "SELECT intent_id, erased_at, reason, content_sha256, mirrored
             FROM custos_receipt_tombstones
             ORDER BY intent_id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })?;
        for row in rows {
            let (intent_id, erased_at, reason, content_sha256, mirrored) = row?;
            let erased_at_unix =
                OffsetDateTime::parse(&erased_at, &time::format_description::well_known::Rfc3339)
                    .map(|time| time.unix_timestamp())
                    .unwrap_or(0);
            state.tombstones.insert(
                intent_id,
                TombstoneRow {
                    erased_at_unix,
                    reason,
                    content_sha256,
                    mirrored: mirrored != 0,
                },
            );
        }
        Ok(state)
    }

    fn fold_receipt_mirror(snapshot: &MirrorSnapshot) -> BTreeMap<String, MirrorRecord> {
        let mut folded: BTreeMap<String, MirrorRecord> = BTreeMap::new();
        for record in &snapshot.records {
            folded.insert(record.body.intent_id.clone(), record.clone());
        }
        folded
    }

    /// Compare SQLite and the mirror without writing anything.
    pub fn custos_receipt_mirror_status(&self) -> Result<CustosReceiptMirrorStatus> {
        let _guard = self
            .receipt_mirror_lock
            .lock()
            .map_err(|_| anyhow!("CUSTOS receipt mirror lock poisoned"))?;
        let snapshot = match self.read_receipt_mirror() {
            Ok(snapshot) => snapshot,
            Err(error) => {
                let db = self.read_receipt_db_state().unwrap_or_default();
                let mut issues = vec![error.to_string()];
                if let Some(issue) = self.receipt_mirror_failure_issue() {
                    issues.push(issue);
                }
                return Ok(CustosReceiptMirrorStatus {
                    mirror_present: self.receipt_mirror_log().exists(),
                    mirror_valid: false,
                    manifest_stale: false,
                    records: 0,
                    tombstones: 0,
                    head_hash: None,
                    db_receipts: db.receipts.len() as u64,
                    db_tombstones: db.tombstones.len() as u64,
                    pending_tombstones: db
                        .tombstones
                        .values()
                        .filter(|tombstone| !tombstone.mirrored)
                        .count() as u64,
                    drift: 0,
                    issues,
                });
            }
        };
        let db = self.read_receipt_db_state()?;
        let folded = Self::fold_receipt_mirror(&snapshot);
        let mut issues = Vec::new();
        if let Some(issue) = self.receipt_mirror_failure_issue() {
            issues.push(issue);
        }
        if snapshot.manifest_stale {
            issues.push("mirror manifest is behind the record log".to_string());
        }
        let mut drift = 0u64;
        for (intent_id, row) in &db.receipts {
            match folded.get(intent_id) {
                Some(record)
                    if record.body.state == MirrorState::Present
                        && record.body.content_sha256.as_deref()
                            == Some(row.content_sha256.as_str()) => {}
                Some(record) if record.body.state == MirrorState::Erased => {
                    drift += 1;
                    issues.push(format!(
                        "receipt {intent_id} exists in SQLite after a mirror tombstone"
                    ));
                }
                Some(_) => {
                    drift += 1;
                    issues.push(format!(
                        "receipt {intent_id} differs from its mirror record"
                    ));
                }
                None => {
                    drift += 1;
                    issues.push(format!("receipt {intent_id} is missing from the mirror"));
                }
            }
        }
        for (intent_id, tombstone) in &db.tombstones {
            match folded.get(intent_id) {
                Some(record)
                    if record.body.state == MirrorState::Erased
                        && record.body.content_sha256.as_deref()
                            == Some(tombstone.content_sha256.as_str()) => {}
                _ => {
                    drift += 1;
                    issues.push(format!(
                        "tombstone {intent_id} is missing or differs in the mirror"
                    ));
                }
            }
        }
        for intent_id in folded.keys() {
            if !db.receipts.contains_key(intent_id) && !db.tombstones.contains_key(intent_id) {
                drift += 1;
                issues.push(format!(
                    "mirror contains {intent_id} but SQLite has neither receipt nor tombstone"
                ));
            }
        }
        Ok(CustosReceiptMirrorStatus {
            mirror_present: snapshot.present,
            mirror_valid: !snapshot.manifest_stale,
            manifest_stale: snapshot.manifest_stale,
            records: snapshot.records.len() as u64,
            tombstones: snapshot
                .records
                .iter()
                .filter(|record| record.body.state == MirrorState::Erased)
                .count() as u64,
            head_hash: snapshot.records.last().map(|record| record.hash.clone()),
            db_receipts: db.receipts.len() as u64,
            db_tombstones: db.tombstones.len() as u64,
            pending_tombstones: db
                .tombstones
                .values()
                .filter(|tombstone| !tombstone.mirrored)
                .count() as u64,
            drift,
            issues,
        })
    }

    /// Backfill missing mirror records from SQLite and drain pending
    /// tombstones. Mirror-only evidence fails closed rather than disappearing.
    pub fn reconcile_custos_receipt_mirror(&self) -> Result<CustosReceiptMirrorStatus> {
        let _guard = self
            .receipt_mirror_lock
            .lock()
            .map_err(|_| anyhow!("CUSTOS receipt mirror lock poisoned"))?;
        let snapshot = self.read_receipt_mirror()?;
        if snapshot.manifest_stale {
            self.truncate_torn_mirror_tail()?;
        }
        if snapshot.manifest_stale && !snapshot.records.is_empty() {
            self.write_receipt_mirror_manifest(
                &snapshot.records,
                snapshot
                    .manifest
                    .as_ref()
                    .map(|manifest| manifest.generation.saturating_add(1))
                    .unwrap_or(1),
                snapshot
                    .manifest
                    .as_ref()
                    .map(|manifest| manifest.head_hash.clone()),
            )?;
        }
        let db = self.read_receipt_db_state()?;
        let folded = Self::fold_receipt_mirror(&snapshot);
        // Mirror-only evidence is reported as drift and left intact. The
        // caller may replay it after a database loss; reconcile never deletes
        // it automatically.
        let mut present_batch = Vec::new();
        for (intent_id, row) in &db.receipts {
            if db.tombstones.contains_key(intent_id) {
                // An explicit tombstone is the barrier; replay removes the
                // matching live row rather than re-appending its payload.
                continue;
            }
            let needs_append = match folded.get(intent_id) {
                Some(record) if record.body.state == MirrorState::Present => {
                    record.body.content_sha256.as_deref() != Some(row.content_sha256.as_str())
                }
                Some(_) => true,
                None => true,
            };
            if needs_append {
                present_batch.push(MirrorBody {
                    schema: MIRROR_SCHEMA.to_string(),
                    seq: 0,
                    intent_id: intent_id.clone(),
                    recorded_at_unix: OffsetDateTime::now_utc().unix_timestamp(),
                    project_id: row.project_id.clone(),
                    scope: row.scope.clone(),
                    state: MirrorState::Present,
                    receipt: Some(row.receipt.clone()),
                    created_at: Some(row.created_at.clone()),
                    erased_at_unix: None,
                    reason: None,
                    content_sha256: Some(row.content_sha256.clone()),
                });
            }
        }
        self.append_receipt_mirror_records_locked(present_batch)?;
        let mut tombstone_batch = Vec::new();
        for (intent_id, tombstone) in &db.tombstones {
            let needs_append = match folded.get(intent_id) {
                Some(record) if record.body.state == MirrorState::Erased => {
                    record.body.content_sha256.as_deref() != Some(tombstone.content_sha256.as_str())
                }
                _ => true,
            };
            if needs_append {
                tombstone_batch.push((
                    intent_id.clone(),
                    tombstone.erased_at_unix,
                    tombstone.reason.clone(),
                    tombstone.content_sha256.clone(),
                ));
            }
        }
        self.append_custos_receipt_tombstones_mirror_locked(&tombstone_batch)?;
        let pending: Vec<String> = db
            .tombstones
            .iter()
            .filter(|(_, tombstone)| !tombstone.mirrored)
            .map(|(intent_id, _)| intent_id.clone())
            .collect();
        if !pending.is_empty() {
            let mut conn = self.lock()?;
            let tx = conn.transaction()?;
            for intent_id in &pending {
                tx.execute(
                    "UPDATE custos_receipt_tombstones SET mirrored = 1 WHERE intent_id = ?1",
                    params![intent_id],
                )?;
            }
            tx.commit()?;
        }
        let snapshot = self.read_receipt_mirror()?;
        if !snapshot.records.is_empty() && (snapshot.manifest_stale || snapshot.manifest.is_none())
        {
            self.write_receipt_mirror_manifest(
                &snapshot.records,
                snapshot
                    .manifest
                    .as_ref()
                    .map(|manifest| manifest.generation.saturating_add(1))
                    .unwrap_or(1),
                snapshot
                    .manifest
                    .as_ref()
                    .map(|manifest| manifest.head_hash.clone()),
            )?;
        }
        drop(_guard);
        self.clear_receipt_mirror_failure();
        self.custos_receipt_mirror_status()
    }

    /// Export a bounded, content-addressed receipt evidence bundle. The live
    /// receipt table is not changed. A bundle larger than the limit fails
    /// rather than silently truncating evidence.
    pub fn export_custos_receipt_bundle(&self, limit: u32) -> Result<CustosReceiptBundle> {
        if !(1..=5000).contains(&limit) {
            bail!("CUSTOS receipt bundle limit must be between 1 and 5000");
        }
        let db = self.read_receipt_db_state()?;
        let live: Vec<CustosActionReceipt> = db
            .receipts
            .iter()
            .filter(|(intent_id, _)| !db.tombstones.contains_key(*intent_id))
            .map(|(_, row)| row.receipt.clone())
            .collect();
        if live.len() > limit as usize || db.tombstones.len() > limit as usize {
            bail!(
                "CUSTOS receipt bundle would contain {} receipts and {} tombstones, above limit {}; prune or export in smaller batches",
                live.len(),
                db.tombstones.len(),
                limit
            );
        }
        let tombstones = db
            .tombstones
            .iter()
            .map(|(intent_id, tombstone)| CustosReceiptTombstone {
                intent_id: intent_id.clone(),
                erased_at_unix: tombstone.erased_at_unix,
                reason: tombstone.reason.clone(),
                content_sha256: tombstone.content_sha256.clone(),
            })
            .collect();
        let mut bundle = CustosReceiptBundle {
            schema: RECEIPT_BUNDLE_SCHEMA.to_string(),
            exported_at_unix: OffsetDateTime::now_utc().unix_timestamp(),
            receipts: live,
            tombstones,
            content_sha256: String::new(),
        };
        bundle.content_sha256 = bundle
            .content_hash()
            .context("hashing CUSTOS receipt bundle")?;
        if !bundle.verify_content_hash() {
            bail!("CUSTOS receipt bundle failed its own integrity check");
        }
        Ok(bundle)
    }

    /// Store an imported receipt bundle as isolated evidence. It never enters
    /// `custos_action_receipts`, so it cannot satisfy local idempotency.
    pub fn import_custos_receipt_bundle(
        &self,
        bundle: &CustosReceiptBundle,
    ) -> Result<CustosReceiptBundleImportResult> {
        if !bundle.verify_content_hash() {
            bail!("CUSTOS receipt bundle content hash is invalid");
        }
        let mut seen = BTreeSet::new();
        for receipt in &bundle.receipts {
            if !seen.insert(receipt.intent_id.as_str()) {
                bail!(
                    "CUSTOS receipt bundle contains duplicate intent {}",
                    receipt.intent_id
                );
            }
        }
        for tombstone in &bundle.tombstones {
            if !seen.insert(tombstone.intent_id.as_str()) {
                bail!(
                    "CUSTOS receipt bundle contains conflicting intent {}",
                    tombstone.intent_id
                );
            }
        }
        let bundle_sha256 = bundle.content_sha256.clone();
        let payload =
            serde_json::to_vec(bundle).context("serializing imported CUSTOS receipt bundle")?;
        self.write_imported_bundle_file(&bundle_sha256, &payload)?;
        let payload =
            String::from_utf8(payload).context("imported CUSTOS receipt bundle is not UTF-8")?;
        let conn = self.lock()?;
        let imported = conn.execute(
            "INSERT OR IGNORE INTO custos_imported_receipt_bundles
             (bundle_sha256, imported_at, exported_at_unix, receipts, tombstones, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                bundle_sha256,
                OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339)?,
                bundle.exported_at_unix,
                bundle.receipts.len() as u64,
                bundle.tombstones.len() as u64,
                payload
            ],
        )? > 0;
        Ok(CustosReceiptBundleImportResult {
            bundle_sha256,
            receipts: bundle.receipts.len() as u64,
            tombstones: bundle.tombstones.len() as u64,
            imported,
        })
    }

    /// Rewrite the mirror with only the latest record per intent. This removes
    /// older present payloads from the active log; it is not a secure wipe of
    /// filesystem free pages, WAL, or prior backups.
    pub fn compact_custos_receipt_mirror(&self) -> Result<CustosReceiptMirrorStatus> {
        let _guard = self
            .receipt_mirror_lock
            .lock()
            .map_err(|_| anyhow!("CUSTOS receipt mirror lock poisoned"))?;
        let snapshot = self.read_receipt_mirror()?;
        if snapshot.manifest_stale {
            self.truncate_torn_mirror_tail()?;
        }
        if snapshot.records.is_empty() {
            drop(_guard);
            return self.custos_receipt_mirror_status();
        }
        let mut latest: BTreeMap<String, MirrorRecord> = BTreeMap::new();
        for record in snapshot.records.iter().cloned() {
            latest.insert(record.body.intent_id.clone(), record);
        }
        let mut kept: Vec<MirrorRecord> = latest.into_values().collect();
        kept.sort_by_key(|record| record.body.seq);
        let mut records = Vec::with_capacity(kept.len());
        let mut prev_hash = GENESIS_HASH.to_string();
        for (index, mut record) in kept.into_iter().enumerate() {
            record.body.seq = index as u64 + 1;
            record.content_hash = content_hash(&record.body)?;
            record.prev_hash = prev_hash.clone();
            record.hash = record_hash(&record.body, &prev_hash)?;
            prev_hash = record.hash.clone();
            records.push(record);
        }
        self.ensure_receipt_mirror_dir()?;
        let path = self.receipt_mirror_log();
        let temp = path.with_extension("jsonl.tmp");
        let _ = fs::remove_file(&temp);
        let mut encoded = Vec::with_capacity(records.len());
        let mut total_bytes = 0u64;
        for record in &records {
            let line = serde_json::to_vec(record)
                .context("serializing compacted CUSTOS receipt mirror record")?;
            if line.len() as u64 > MAX_RECORD_BYTES {
                bail!("compacted CUSTOS receipt mirror record exceeds its size bound");
            }
            total_bytes = total_bytes
                .checked_add(line.len() as u64 + 1)
                .ok_or_else(|| anyhow!("compacted CUSTOS receipt mirror byte count overflowed"))?;
            encoded.push(line);
        }
        if total_bytes > MAX_MIRROR_BYTES {
            bail!("compacted CUSTOS receipt mirror would exceed {MAX_MIRROR_BYTES} bytes");
        }
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temp)
            .with_context(|| format!("creating {}", temp.display()))?;
        for line in &encoded {
            file.write_all(line)
                .with_context(|| format!("writing {}", temp.display()))?;
            file.write_all(b"\n")
                .with_context(|| format!("writing {}", temp.display()))?;
        }
        file.sync_all()
            .with_context(|| format!("syncing {}", temp.display()))?;
        let previous_head = snapshot.records.last().map(|record| record.hash.clone());
        // Manifest first: if the process dies before the log rename, the new
        // manifest is at most a stale head over the old, still-valid chain and
        // reconcile can rewrite it. The log rename is the atomic commit point.
        self.write_receipt_mirror_manifest(
            &records,
            snapshot
                .manifest
                .as_ref()
                .map(|manifest| manifest.generation.saturating_add(1))
                .unwrap_or(1),
            previous_head,
        )?;
        fs::rename(&temp, &path)
            .with_context(|| format!("renaming {} to {}", temp.display(), path.display()))?;
        if let Ok(dir) = File::open(self.receipt_mirror_dir()) {
            let _ = dir.sync_all();
        }
        drop(_guard);
        self.custos_receipt_mirror_status()
    }

    /// Explicitly erase one receipt: commit a content-free tombstone, delete
    /// the live row, append the tombstone, and compact the mirror. The
    /// tombstone still prevents a rebuild from resurrecting the receipt.
    pub fn erase_custos_receipt(&self, intent_id: &str) -> Result<CustosReceiptMirrorStatus> {
        if intent_id.trim().is_empty() {
            bail!("CUSTOS receipt intent id must not be empty");
        }
        let now = OffsetDateTime::now_utc();
        let now_text = format_time(now)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let row = tx
            .query_row(
                "SELECT result_json FROM custos_action_receipts WHERE intent_id = ?1",
                params![intent_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        let existing_tombstone = tx
            .query_row(
                "SELECT content_sha256 FROM custos_receipt_tombstones WHERE intent_id = ?1",
                params![intent_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        let content_sha256 = match (row.as_deref(), existing_tombstone.as_deref()) {
            (Some(result_json), _) => receipt_tombstone_content_sha256(result_json),
            (None, Some(content_sha256)) => content_sha256.to_string(),
            (None, None) => bail!("CUSTOS receipt or tombstone {intent_id} was not found"),
        };
        tx.execute(
            "INSERT OR REPLACE INTO custos_receipt_tombstones
             (intent_id, erased_at, reason, content_sha256, mirrored)
             VALUES (?1, ?2, 'operator_erase', ?3, 0)",
            params![intent_id, now_text, content_sha256],
        )?;
        tx.execute(
            "DELETE FROM custos_action_receipts WHERE intent_id = ?1",
            params![intent_id],
        )?;
        tx.commit()?;
        drop(conn);
        self.append_custos_receipt_tombstones_mirror(&[(
            intent_id.to_string(),
            now.unix_timestamp(),
            "operator_erase".to_string(),
            content_sha256,
        )])?;
        let conn = self.lock()?;
        conn.execute(
            "UPDATE custos_receipt_tombstones SET mirrored = 1 WHERE intent_id = ?1",
            params![intent_id],
        )?;
        drop(conn);
        self.compact_custos_receipt_mirror()
            .with_context(|| "receipt tombstone recorded but mirror compaction failed")
    }

    /// Restore content-addressed imported evidence bundles into the isolated
    /// bundle table after a rebuild. Invalid bundle files fail closed.
    pub fn restore_imported_custos_receipt_bundles(&self) -> Result<u64> {
        let dir = self.imported_bundles_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", dir.display()));
            }
        };
        let mut restored = 0u64;
        for entry in entries {
            let entry = entry?;
            let file_type = entry.file_type()?;
            if file_type.is_symlink() || !file_type.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(hash) = name.strip_suffix(".json") else {
                continue;
            };
            if !valid_hash(hash) {
                continue;
            }
            let meta = entry.metadata()?;
            if meta.len() > 8 * 1024 * 1024 || meta.mode() & 0o077 != 0 {
                bail!("CUSTOS imported bundle is oversized or group/other accessible: {name}");
            }
            let bytes = fs::read(entry.path())
                .with_context(|| format!("reading {}", entry.path().display()))?;
            let bundle: CustosReceiptBundle = serde_json::from_slice(&bytes)
                .with_context(|| format!("parsing imported bundle {name}"))?;
            if bundle.content_sha256 != hash || !bundle.verify_content_hash() {
                bail!("CUSTOS imported bundle {name} failed its content hash check");
            }
            self.import_custos_receipt_bundle(&bundle)?;
            restored += 1;
            if restored >= 10_000 {
                bail!("CUSTOS imported bundle directory exceeds its 10000-file bound");
            }
        }
        Ok(restored)
    }

    pub fn list_imported_custos_receipt_bundles(
        &self,
        limit: u32,
    ) -> Result<Vec<CustosImportedReceiptBundleInfo>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT bundle_sha256, imported_at, exported_at_unix, receipts, tombstones
             FROM custos_imported_receipt_bundles
             ORDER BY imported_at DESC, bundle_sha256 DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![i64::from(limit.clamp(1, 500))], |row| {
            Ok(CustosImportedReceiptBundleInfo {
                bundle_sha256: row.get(0)?,
                imported_at: row.get(1)?,
                exported_at_unix: row.get(2)?,
                receipts: row.get::<_, i64>(3)?.max(0) as u64,
                tombstones: row.get::<_, i64>(4)?.max(0) as u64,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Prune imported evidence bundles older than the retention window. Files
    /// are renamed aside before the DB delete and unlinked only after commit;
    /// a DB failure restores the renamed files.
    pub fn prune_imported_custos_receipt_bundles(
        &self,
        now: OffsetDateTime,
        older_than_days: u32,
        keep_latest: u32,
        dry_run: bool,
    ) -> Result<(u64, u64)> {
        if !(1..=3650).contains(&older_than_days) {
            bail!("older_than_days must be between 1 and 3650");
        }
        if keep_latest > 10_000 {
            bail!("keep_latest must not exceed 10000");
        }
        let cutoff = now
            .checked_sub(time::Duration::days(i64::from(older_than_days)))
            .ok_or_else(|| anyhow!("imported bundle retention cutoff is out of range"))?;
        let cutoff = format_time(cutoff)?;
        let mut conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT bundle_sha256 FROM custos_imported_receipt_bundles
             WHERE imported_at < ?1
               AND bundle_sha256 NOT IN (
                    SELECT bundle_sha256 FROM custos_imported_receipt_bundles
                    ORDER BY imported_at DESC, bundle_sha256 DESC LIMIT ?2
               )
             ORDER BY imported_at, bundle_sha256
             LIMIT 1000",
        )?;
        let rows = stmt.query_map(params![cutoff, i64::from(keep_latest)], |row| {
            row.get::<_, String>(0)
        })?;
        let mut hashes = Vec::new();
        for row in rows {
            hashes.push(row?);
        }
        drop(stmt);
        if dry_run || hashes.is_empty() {
            return Ok((hashes.len() as u64, 0));
        }
        self.ensure_imported_bundles_dir()?;
        let mut moved = Vec::new();
        for hash in &hashes {
            let path = self.imported_bundle_path(hash);
            match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
                    for (from, to) in moved.iter().rev() {
                        let _ = fs::rename(to, from);
                    }
                    bail!("imported bundle path is unsafe: {}", path.display());
                }
                Ok(_) => {
                    let aside = path.with_extension("json.deleting");
                    if let Err(source) = fs::rename(&path, &aside) {
                        for (from, to) in moved.iter().rev() {
                            let _ = fs::rename(to, from);
                        }
                        return Err(source).with_context(|| format!("renaming {}", path.display()));
                    }
                    moved.push((path, aside));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(source) => {
                    for (from, to) in moved.iter().rev() {
                        let _ = fs::rename(to, from);
                    }
                    return Err(source).with_context(|| format!("reading {}", path.display()));
                }
            }
        }
        let result: Result<u64> = (|| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let mut deleted = 0u64;
            for hash in &hashes {
                deleted += tx.execute(
                    "DELETE FROM custos_imported_receipt_bundles WHERE bundle_sha256 = ?1",
                    params![hash],
                )? as u64;
            }
            tx.commit()?;
            Ok(deleted)
        })();
        let deleted = match result {
            Ok(deleted) => deleted,
            Err(error) => {
                drop(conn);
                for (from, to) in moved.iter().rev() {
                    let _ = fs::rename(to, from);
                }
                return Err(error.context("pruning imported receipt bundles failed"));
            }
        };
        drop(conn);
        for (_, aside) in moved {
            if let Err(error) = fs::remove_file(&aside) {
                tracing::warn!(%error, path = %aside.display(), "failed to remove pruned imported bundle");
            }
        }
        Ok((hashes.len() as u64, deleted))
    }

    /// Replay the mirror into a rebuilt/short database. Existing receipts are
    /// compared, never overwritten. Used by `db-rebuild`.
    pub fn replay_custos_receipt_mirror(&self) -> Result<u64> {
        let snapshot = self.read_receipt_mirror()?;
        if snapshot.manifest_stale {
            bail!("CUSTOS receipt mirror manifest is stale; run receipt reconcile first");
        }
        let mut latest: BTreeMap<String, MirrorRecord> = BTreeMap::new();
        for record in &snapshot.records {
            latest.insert(record.body.intent_id.clone(), record.clone());
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let mut replayed = 0u64;
        for (intent_id, record) in latest {
            match record.body.state {
                MirrorState::Present => {
                    let receipt = record.body.receipt.as_ref().ok_or_else(|| {
                        anyhow!("present mirror record {intent_id} has no receipt")
                    })?;
                    let content = receipt_content_hash(receipt)?;
                    if record.body.content_sha256.as_deref() != Some(content.as_str()) {
                        bail!("present mirror record {intent_id} has a mismatched content hash");
                    }
                    let existing = tx
                        .query_row(
                            "SELECT result_json FROM custos_action_receipts WHERE intent_id = ?1",
                            params![intent_id],
                            |row| row.get::<_, String>(0),
                        )
                        .optional()?;
                    if let Some(existing) = existing {
                        let existing: CustosActionReceipt = serde_json::from_str(&existing)
                            .with_context(|| {
                                format!("stored CUSTOS receipt {intent_id} is not JSON")
                            })?;
                        if receipt_content_hash(&existing)? != content {
                            bail!("CUSTOS receipt {intent_id} conflicts with the mirror");
                        }
                        continue;
                    }
                    let tombstone = tx
                        .query_row(
                            "SELECT content_sha256 FROM custos_receipt_tombstones WHERE intent_id = ?1",
                            params![intent_id],
                            |row| row.get::<_, String>(0),
                        )
                        .optional()?;
                    if let Some(tombstone) = tombstone {
                        if tombstone != content {
                            bail!("CUSTOS receipt {intent_id} conflicts with a tombstone");
                        }
                        // An explicit tombstone wins over a re-created row.
                        tx.execute(
                            "DELETE FROM custos_action_receipts WHERE intent_id = ?1",
                            params![intent_id],
                        )?;
                        continue;
                    }
                    tx.execute(
                        "INSERT INTO custos_action_receipts
                         (intent_id, action_id, target_hash, session_id, status, result_json,
                          created_at, project_id, scope)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                        params![
                            receipt.intent_id,
                            receipt.action_id,
                            receipt.target_hash,
                            receipt.session_id,
                            receipt.status,
                            serde_json::to_string(receipt)?,
                            record.body.created_at.clone().unwrap_or_default(),
                            record.body.project_id,
                            record.body.scope
                        ],
                    )?;
                }
                MirrorState::Erased => {
                    let content = record.body.content_sha256.clone().ok_or_else(|| {
                        anyhow!("erased mirror record {intent_id} has no content hash")
                    })?;
                    tx.execute(
                        "INSERT OR IGNORE INTO custos_receipt_tombstones
                         (intent_id, erased_at, reason, content_sha256, mirrored)
                         VALUES (?1, ?2, ?3, ?4, 1)",
                        params![
                            intent_id,
                            OffsetDateTime::from_unix_timestamp(
                                record.body.erased_at_unix.unwrap_or(0)
                            )
                            .ok()
                            .and_then(|time| format_time(time).ok())
                            .unwrap_or_default(),
                            record.body.reason.as_deref().unwrap_or("retention"),
                            content
                        ],
                    )?;
                    let existing = tx
                        .query_row(
                            "SELECT result_json FROM custos_action_receipts WHERE intent_id = ?1",
                            params![intent_id],
                            |row| row.get::<_, String>(0),
                        )
                        .optional()?;
                    if let Some(existing) = existing {
                        let existing: CustosActionReceipt = serde_json::from_str(&existing)
                            .with_context(|| {
                                format!("stored CUSTOS receipt {intent_id} is not JSON")
                            })?;
                        if receipt_content_hash(&existing)? != content {
                            bail!("CUSTOS tombstone {intent_id} conflicts with a live receipt");
                        }
                        tx.execute(
                            "DELETE FROM custos_action_receipts WHERE intent_id = ?1",
                            params![intent_id],
                        )?;
                    }
                }
            }
            replayed += 1;
        }
        tx.commit()?;
        Ok(replayed)
    }
}

pub(super) fn custos_receipt_scope_conn(
    conn: &rusqlite::Connection,
    receipt: &CustosActionReceipt,
) -> Result<(String, String)> {
    if receipt.target_kind.as_deref() == Some("project_dispatch") {
        return Ok((
            receipt.target_ref.clone().unwrap_or_default(),
            "project".to_string(),
        ));
    }
    if receipt.target_kind.as_deref() == Some("daemon") {
        return Ok((String::new(), "daemon".to_string()));
    }
    if receipt.session_id.is_empty() {
        return Ok((String::new(), "unknown".to_string()));
    }
    let project_id = conn
        .query_row(
            "SELECT project_id FROM sessions WHERE id = ?1",
            params![receipt.session_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .unwrap_or_default();
    Ok((project_id, "session".to_string()))
}

pub(super) fn insert_custos_receipt_tx(
    tx: &Transaction<'_>,
    receipt: &CustosActionReceipt,
    created_at: &str,
) -> Result<()> {
    let (project_id, scope) = custos_receipt_scope_conn(tx, receipt)?;
    tx.execute(
        "INSERT INTO custos_action_receipts
         (intent_id, action_id, target_hash, session_id, status, result_json,
          created_at, project_id, scope)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            receipt.intent_id,
            receipt.action_id,
            receipt.target_hash,
            receipt.session_id,
            receipt.status,
            serde_json::to_string(receipt)?,
            created_at,
            project_id,
            scope
        ],
    )?;
    Ok(())
}

pub(super) fn receipt_tombstone_content_sha256(result_json: &str) -> String {
    sha256_hex(result_json.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::custos_project_action::CustosDaemonActionRequest;
    use tempfile::TempDir;
    use time::OffsetDateTime;
    use vp_protocol::custos::{ACTION_STATUS_APPLIED, CUSTOS_ACTION_REC_03};

    fn daemon_request(intent: &str, now_unix: i64) -> CustosDaemonActionRequest {
        CustosDaemonActionRequest {
            action_id: CUSTOS_ACTION_REC_03.to_string(),
            intent_id: intent.to_string(),
            intent_hash: "11".repeat(32),
            target_hash: "22".repeat(32),
            status: ACTION_STATUS_APPLIED.to_string(),
            postcondition: "daemon_safe_mode".to_string(),
            now_unix,
        }
    }

    #[test]
    fn receipt_mirror_failure_marker_is_reported_and_cleared_by_reconcile() {
        let temp = TempDir::new().unwrap();
        let store = Store::open(temp.path()).unwrap();
        store.record_receipt_mirror_failure("intent-failed", "disk full");
        let marker = store.receipt_mirror_error();
        assert!(marker.is_file(), "failure marker must be written");
        let status = store.custos_receipt_mirror_status().unwrap();
        assert!(
            status
                .issues
                .iter()
                .any(|issue| issue.contains("receipt mirror append failed")),
            "{:?}",
            status.issues
        );
        let reconciled = store.reconcile_custos_receipt_mirror().unwrap();
        assert!(!marker.exists(), "successful reconcile clears the marker");
        assert!(
            !reconciled
                .issues
                .iter()
                .any(|issue| issue.contains("receipt mirror append failed")),
            "{:?}",
            reconciled.issues
        );
    }

    #[test]
    fn receipt_mirror_records_committed_receipts_and_replays_after_db_loss() {
        let temp = TempDir::new().unwrap();
        let data = temp.path();
        let now = OffsetDateTime::now_utc();
        let store = Store::open(data).unwrap();
        store
            .record_custos_daemon_action(&daemon_request(&"aa".repeat(16), now.unix_timestamp()))
            .unwrap();
        let status = store.custos_receipt_mirror_status().unwrap();
        assert!(status.mirror_present);
        assert!(status.mirror_valid, "{:?}", status.issues);
        assert_eq!(status.records, 1);
        assert_eq!(status.db_receipts, 1);
        assert_eq!(status.drift, 0);
        let metadata = fs::metadata(store.receipt_mirror_log()).unwrap();
        assert_eq!(metadata.mode() & 0o777, 0o600);
        drop(store);

        fs::remove_file(data.join("verlinpark.db")).unwrap();
        let rebuilt = Store::open(data).unwrap();
        assert!(
            rebuilt
                .list_custos_action_receipts(10, None)
                .unwrap()
                .is_empty()
        );
        let empty_status = rebuilt.reconcile_custos_receipt_mirror().unwrap();
        assert_eq!(empty_status.records, 1);
        assert_eq!(empty_status.drift, 1);
        assert_eq!(rebuilt.replay_custos_receipt_mirror().unwrap(), 1);
        let receipts = rebuilt.list_custos_action_receipts(10, None).unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].intent_id, "aa".repeat(16));
        assert_eq!(rebuilt.custos_receipt_mirror_status().unwrap().drift, 0);
    }

    #[test]
    fn receipt_prune_writes_tombstones_and_replay_does_not_resurrect() {
        let temp = TempDir::new().unwrap();
        let store = Store::open(temp.path()).unwrap();
        let now = OffsetDateTime::now_utc();
        let old = now - time::Duration::days(10);
        store
            .record_custos_daemon_action(&daemon_request(&"bb".repeat(16), old.unix_timestamp()))
            .unwrap();
        store
            .record_custos_daemon_action(&daemon_request(&"cc".repeat(16), now.unix_timestamp()))
            .unwrap();
        let (candidates, deleted, mirror_pending) = store
            .prune_custos_action_receipts(now, 1, 0, false)
            .unwrap();
        assert_eq!((candidates, deleted, mirror_pending), (1, 1, 0));
        let receipts = store.list_custos_action_receipts(10, None).unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].intent_id, "cc".repeat(16));
        let status = store.custos_receipt_mirror_status().unwrap();
        assert_eq!(status.tombstones, 1);
        assert_eq!(status.pending_tombstones, 0);
        assert_eq!(status.drift, 0);

        store.replay_custos_receipt_mirror().unwrap();
        let receipts = store.list_custos_action_receipts(10, None).unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].intent_id, "cc".repeat(16));
    }

    #[test]
    fn receipt_mirror_tamper_fails_closed() {
        let temp = TempDir::new().unwrap();
        let store = Store::open(temp.path()).unwrap();
        store
            .record_custos_daemon_action(&daemon_request(
                &"dd".repeat(16),
                OffsetDateTime::now_utc().unix_timestamp(),
            ))
            .unwrap();
        let path = store.receipt_mirror_log();
        let mut bytes = fs::read(&path).unwrap();
        let index = bytes.iter().position(|byte| *byte == b'"').unwrap() + 1;
        bytes[index] = if bytes[index] == b'a' { b'b' } else { b'a' };
        fs::write(&path, bytes).unwrap();
        let status = store.custos_receipt_mirror_status().unwrap();
        assert!(!status.mirror_valid);
        assert!(!status.issues.is_empty());
        assert!(store.reconcile_custos_receipt_mirror().is_err());
        assert!(store.replay_custos_receipt_mirror().is_err());
    }

    #[test]
    fn receipt_mirror_reconcile_backfills_a_missing_record() {
        let temp = TempDir::new().unwrap();
        let store = Store::open(temp.path()).unwrap();
        store
            .record_custos_daemon_action(&daemon_request(
                &"ee".repeat(16),
                OffsetDateTime::now_utc().unix_timestamp(),
            ))
            .unwrap();
        drop(store);
        let log = temp.path().join("custos/receipts/receipts.jsonl");
        let manifest = temp.path().join("custos/receipts/manifest.json");
        fs::remove_file(&log).unwrap();
        fs::remove_file(&manifest).unwrap();
        let store = Store::open(temp.path()).unwrap();
        let status = store.reconcile_custos_receipt_mirror().unwrap();
        assert_eq!(status.records, 1);
        assert_eq!(status.drift, 0);
        assert!(status.mirror_valid);
    }

    #[test]
    fn stale_manifest_is_recoverable_without_losing_records() {
        let temp = TempDir::new().unwrap();
        let store = Store::open(temp.path()).unwrap();
        store
            .record_custos_daemon_action(&daemon_request(
                &"ac".repeat(16),
                OffsetDateTime::now_utc().unix_timestamp(),
            ))
            .unwrap();
        let manifest = store.receipt_mirror_manifest();
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        value["head_hash"] = serde_json::json!("00".repeat(32));
        fs::write(&manifest, serde_json::to_vec(&value).unwrap()).unwrap();
        let status = store.custos_receipt_mirror_status().unwrap();
        assert!(!status.mirror_valid);
        assert_eq!(status.records, 1);
        let recovered = store.reconcile_custos_receipt_mirror().unwrap();
        assert!(recovered.mirror_valid);
        assert_eq!(recovered.records, 1);
        assert_eq!(recovered.drift, 0);
    }

    #[test]
    fn receipt_mirror_scope_classifies_session_project_and_daemon() {
        let temp = TempDir::new().unwrap();
        let store = Store::open(temp.path()).unwrap();
        let project = store
            .add_project(temp.path().to_str().unwrap(), Some("receipt mirror"))
            .unwrap();
        let session = store.create_session(&project.id, "receipt mirror").unwrap();
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let receipt = CustosActionReceipt::new_scoped(
            &session.id,
            "session",
            Some(&session.id),
            "CTN-01",
            &"33".repeat(32),
            &"ff".repeat(16),
            "requested",
            "pause_requested",
            now,
        );
        let (project_id, scope) = store.custos_receipt_scope(&receipt).unwrap();
        assert_eq!(scope, "session");
        assert_eq!(project_id, project.id);
        let tunnel = CustosActionReceipt::new_scoped(
            "",
            "project_dispatch",
            Some(&project.id),
            CUSTOS_ACTION_REC_03,
            &"44".repeat(32),
            &"ab".repeat(16),
            ACTION_STATUS_APPLIED,
            "safe_mode",
            now,
        );
        let (project_id, scope) = store.custos_receipt_scope(&tunnel).unwrap();
        assert_eq!(scope, "project");
        assert_eq!(project_id, project.id);
        let daemon = CustosActionReceipt::new_scoped(
            "",
            "daemon",
            Some("daemon"),
            CUSTOS_ACTION_REC_03,
            &"55".repeat(32),
            &"cd".repeat(16),
            ACTION_STATUS_APPLIED,
            "safe_mode",
            now,
        );
        let (project_id, scope) = store.custos_receipt_scope(&daemon).unwrap();
        assert_eq!(scope, "daemon");
        assert!(project_id.is_empty());
    }
}

#[cfg(test)]
mod bundle_tests {
    use super::*;
    use crate::store::custos_project_action::CustosDaemonActionRequest;
    use tempfile::TempDir;
    use time::OffsetDateTime;
    use vp_protocol::custos::{ACTION_STATUS_APPLIED, CUSTOS_ACTION_REC_03};

    fn request(intent: &str, now: i64) -> CustosDaemonActionRequest {
        CustosDaemonActionRequest {
            action_id: CUSTOS_ACTION_REC_03.to_string(),
            intent_id: intent.to_string(),
            intent_hash: "11".repeat(32),
            target_hash: "22".repeat(32),
            status: ACTION_STATUS_APPLIED.to_string(),
            postcondition: "daemon_safe_mode".to_string(),
            now_unix: now,
        }
    }

    #[test]
    fn receipt_bundle_round_trips_as_isolated_evidence() {
        let temp = TempDir::new().unwrap();
        let store = Store::open(temp.path()).unwrap();
        store
            .record_custos_daemon_action(&request(
                &"aa".repeat(16),
                OffsetDateTime::now_utc().unix_timestamp(),
            ))
            .unwrap();
        let mut bundle = store.export_custos_receipt_bundle(10).unwrap();
        assert!(bundle.verify_content_hash());
        assert_eq!(bundle.receipts.len(), 1);

        let target_temp = TempDir::new().unwrap();
        let target = Store::open(target_temp.path()).unwrap();
        let imported = target.import_custos_receipt_bundle(&bundle).unwrap();
        assert!(imported.imported);
        assert_eq!(imported.receipts, 1);
        assert!(
            target
                .list_custos_action_receipts(10, None)
                .unwrap()
                .is_empty()
        );
        let replay = target.import_custos_receipt_bundle(&bundle).unwrap();
        assert!(!replay.imported);
        drop(target);
        fs::remove_file(target_temp.path().join("verlinpark.db")).unwrap();
        let rebuilt = Store::open(target_temp.path()).unwrap();
        assert_eq!(
            rebuilt.restore_imported_custos_receipt_bundles().unwrap(),
            1
        );
        assert!(
            !rebuilt
                .import_custos_receipt_bundle(&bundle)
                .unwrap()
                .imported
        );

        bundle.receipts[0].status = "postcondition_failed".into();
        assert!(!bundle.verify_content_hash());
        assert!(rebuilt.import_custos_receipt_bundle(&bundle).is_err());
    }

    #[test]
    fn receipt_bundle_refuses_to_truncate_evidence() {
        let temp = TempDir::new().unwrap();
        let store = Store::open(temp.path()).unwrap();
        store
            .record_custos_daemon_action(&request(
                &"bb".repeat(16),
                OffsetDateTime::now_utc().unix_timestamp(),
            ))
            .unwrap();
        assert!(store.export_custos_receipt_bundle(0).is_err());
        let bundle = store.export_custos_receipt_bundle(1).unwrap();
        assert_eq!(bundle.receipts.len(), 1);
        assert!(
            store
                .export_custos_receipt_bundle(1)
                .unwrap()
                .tombstones
                .is_empty()
        );
    }
}

#[cfg(test)]
mod erase_tests {
    use super::*;
    use crate::store::custos_project_action::CustosDaemonActionRequest;
    use tempfile::TempDir;
    use time::OffsetDateTime;
    use vp_protocol::custos::{ACTION_STATUS_APPLIED, CUSTOS_ACTION_REC_03};

    #[test]
    fn explicit_erase_removes_receipt_payload_and_keeps_a_tombstone() {
        let temp = TempDir::new().unwrap();
        let store = Store::open(temp.path()).unwrap();
        let intent = "aa".repeat(16);
        store
            .record_custos_daemon_action(&CustosDaemonActionRequest {
                action_id: CUSTOS_ACTION_REC_03.to_string(),
                intent_id: intent.clone(),
                intent_hash: "11".repeat(32),
                target_hash: "22".repeat(32),
                status: ACTION_STATUS_APPLIED.to_string(),
                postcondition: "daemon_safe_mode".to_string(),
                now_unix: OffsetDateTime::now_utc().unix_timestamp(),
            })
            .unwrap();
        assert_eq!(
            store.list_custos_action_receipts(10, None).unwrap().len(),
            1
        );
        let status = store.erase_custos_receipt(&intent).unwrap();
        assert_eq!(status.db_receipts, 0);
        assert_eq!(status.db_tombstones, 1);
        assert_eq!(status.tombstones, 1);
        assert_eq!(status.drift, 0);
        assert!(
            store
                .list_custos_action_receipts(10, None)
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .record_custos_daemon_action(&CustosDaemonActionRequest {
                    action_id: CUSTOS_ACTION_REC_03.to_string(),
                    intent_id: intent.clone(),
                    intent_hash: "11".repeat(32),
                    target_hash: "22".repeat(32),
                    status: ACTION_STATUS_APPLIED.to_string(),
                    postcondition: "daemon_safe_mode".to_string(),
                    now_unix: OffsetDateTime::now_utc().unix_timestamp(),
                })
                .is_err(),
            "an erased intent id must not be reusable"
        );
        let log = fs::read_to_string(store.receipt_mirror_log()).unwrap();
        assert!(!log.contains("target_hash"));
        assert!(log.contains(&intent));
        assert_eq!(store.replay_custos_receipt_mirror().unwrap(), 1);
        assert!(
            store
                .list_custos_action_receipts(10, None)
                .unwrap()
                .is_empty()
        );
    }
}

#[cfg(test)]
mod imported_prune_tests {
    use super::*;
    use crate::store::custos_project_action::CustosDaemonActionRequest;
    use tempfile::TempDir;
    use time::OffsetDateTime;
    use vp_protocol::custos::{ACTION_STATUS_APPLIED, CUSTOS_ACTION_REC_03};

    fn bundle(source: &TempDir, intent: &str) -> CustosReceiptBundle {
        let store = Store::open(source.path()).unwrap();
        store
            .record_custos_daemon_action(&CustosDaemonActionRequest {
                action_id: CUSTOS_ACTION_REC_03.to_string(),
                intent_id: intent.to_string(),
                intent_hash: "11".repeat(32),
                target_hash: "22".repeat(32),
                status: ACTION_STATUS_APPLIED.to_string(),
                postcondition: "daemon_safe_mode".to_string(),
                now_unix: OffsetDateTime::now_utc().unix_timestamp(),
            })
            .unwrap();
        store.export_custos_receipt_bundle(10).unwrap()
    }

    #[test]
    fn imported_bundle_prune_removes_rows_and_files_only_after_confirmation() {
        let source_a = TempDir::new().unwrap();
        let source_b = TempDir::new().unwrap();
        let first = bundle(&source_a, &"aa".repeat(16));
        let second = bundle(&source_b, &"bb".repeat(16));
        let target_temp = TempDir::new().unwrap();
        let target = Store::open(target_temp.path()).unwrap();
        target.import_custos_receipt_bundle(&first).unwrap();
        target.import_custos_receipt_bundle(&second).unwrap();
        assert_eq!(
            target
                .list_imported_custos_receipt_bundles(10)
                .unwrap()
                .len(),
            2
        );
        {
            let conn = target.lock().unwrap();
            conn.execute(
                "UPDATE custos_imported_receipt_bundles SET imported_at = '2020-01-01T00:00:00Z'
                 WHERE bundle_sha256 = ?1",
                params![first.content_sha256],
            )
            .unwrap();
        }
        let now = OffsetDateTime::now_utc();
        let (candidates, deleted) = target
            .prune_imported_custos_receipt_bundles(now, 1, 0, true)
            .unwrap();
        assert_eq!((candidates, deleted), (1, 0));
        assert!(target.imported_bundle_path(&first.content_sha256).exists());
        let (candidates, deleted) = target
            .prune_imported_custos_receipt_bundles(now, 1, 0, false)
            .unwrap();
        assert_eq!((candidates, deleted), (1, 1));
        assert!(!target.imported_bundle_path(&first.content_sha256).exists());
        assert!(target.imported_bundle_path(&second.content_sha256).exists());
        assert_eq!(
            target
                .list_imported_custos_receipt_bundles(10)
                .unwrap()
                .len(),
            1
        );
    }
}
