//! Fenced cross-process runtime leases.
//!
//! The database row is the authority, not an in-process flag. Every
//! acquisition creates an unpredictable token and increments a monotonic
//! generation for the lease key. Renew, release, and diagnostic assertions are
//! conditional on `(owner, token, unexpired)`; zero rows means the caller lost
//! its critical section and must stop before performing an external effect.
//!
//! Two daemons can share one data directory. SQLite WAL still serializes
//! writers, so `BEGIN IMMEDIATE` makes acquisition a compare-and-set: one
//! process commits the row and every competitor observes a live lease. This is
//! local same-host coordination, not distributed consensus. Clock skew between
//! hosts is out of scope (`docs/adr/0161-cross-process-lease-fencing.md`).

use std::collections::HashSet;

use anyhow::{Context, Result, anyhow};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use super::Store;
use super::{
    RUNTIME_LEASE_COLUMNS, RuntimeLease, ScheduledTask, insert_event_tx, map_scheduled_task,
    now_rfc3339,
};
use vp_protocol::custos::{
    ACTION_STATUS_APPLIED, ACTION_STATUS_POSTCONDITION_FAILED, ACTION_STATUS_REQUESTED,
    CUSTOS_ACTION_CTN_01, CUSTOS_ACTION_CTN_02, CUSTOS_ACTION_RPR_01, CUSTOS_ACTION_RPR_02,
    CustosActionReceipt, PlanTaskClaimTarget, RuntimeLeaseTarget, STALE_TASK_CLAIM_SECS,
    SessionTarget, TASK_POSTCONDITION_PENDING,
};

fn parse_lease_time(value: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(value, &Rfc3339).ok()
}

/// Maximum accepted TTL for a runtime lease. Session and integration callers
/// currently use 180 and 900 seconds; the hard ceiling only prevents a
/// malformed caller from creating an effectively permanent row.
pub const MAX_RUNTIME_LEASE_TTL_SECS: u64 = 86_400;

const META_DAEMON_IDENTITY: &str = "daemon_instance";
const MAX_LEASE_KEY_CHARS: usize = 200;
const MAX_OWNER_ID_CHARS: usize = 320;
const MAX_OWNER_INSTANCE_CHARS: usize = 160;
const MAX_LEASE_KIND_CHARS: usize = 64;

/// Stable identity for the data directory's daemon installation.
///
/// `instance_id` is persisted in `store_meta` and is shared by every process
/// that opens the same directory. It is *not* a process id: two live daemons
/// distinguish themselves with `owner_instance = instance_id:pid` and with a
/// random nonce in each owner id. Keeping the id stable across restarts lets
/// operators correlate lease history with one installation while still making
/// every process incarnation distinguishable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonIdentity {
    /// Random UUID created with the data directory's first store.
    pub instance_id: String,
    /// Process id that first wrote the identity. Diagnostic only; it is not
    /// treated as proof that the process is alive.
    pub pid: u32,
    /// RFC3339 timestamp when the identity row was created.
    pub started_at: String,
}

impl DaemonIdentity {
    /// Process-scoped instance label stored on lease rows.
    pub fn process_instance(&self) -> String {
        format!("{}:{}", self.instance_id, std::process::id())
    }

    /// Fully qualified owner id for an Engine nonce.
    pub fn owner_id(&self, nonce: &str) -> String {
        format!("{}:{}:{nonce}", self.instance_id, std::process::id())
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct StoredDaemonIdentity {
    instance_id: String,
    pid: u32,
    started_at: String,
}

/// Load the persisted daemon identity or create it exactly once. A
/// concurrent first-open race is resolved with `INSERT OR IGNORE` followed by a
/// read, so both processes observe the same id.
pub(crate) fn load_or_create_daemon_identity(
    conn: &rusqlite::Connection,
) -> Result<DaemonIdentity> {
    if let Some(raw) = conn
        .query_row(
            "SELECT value FROM store_meta WHERE key = ?1",
            params![META_DAEMON_IDENTITY],
            |row| row.get::<_, String>(0),
        )
        .optional()?
    {
        let stored: StoredDaemonIdentity = serde_json::from_str(&raw)
            .with_context(|| "stored daemon identity is not valid JSON")?;
        validate_identity(&stored.instance_id)?;
        if stored.started_at.trim().is_empty() {
            return Err(anyhow!("stored daemon identity has an empty started_at"));
        }
        return Ok(DaemonIdentity {
            instance_id: stored.instance_id,
            pid: stored.pid,
            started_at: stored.started_at,
        });
    }

    let identity = DaemonIdentity {
        instance_id: Uuid::new_v4().to_string(),
        pid: std::process::id(),
        started_at: now_rfc3339(),
    };
    let stored = StoredDaemonIdentity {
        instance_id: identity.instance_id.clone(),
        pid: identity.pid,
        started_at: identity.started_at.clone(),
    };
    let raw = serde_json::to_string(&stored)?;
    conn.execute(
        "INSERT OR IGNORE INTO store_meta (key, value) VALUES (?1, ?2)",
        params![META_DAEMON_IDENTITY, raw],
    )?;
    // If another process won the insert race, use its row rather than the
    // identity we generated. This keeps every opener on one data dir aligned.
    let raw = conn.query_row(
        "SELECT value FROM store_meta WHERE key = ?1",
        params![META_DAEMON_IDENTITY],
        |row| row.get::<_, String>(0),
    )?;
    let stored: StoredDaemonIdentity =
        serde_json::from_str(&raw).with_context(|| "stored daemon identity is not valid JSON")?;
    validate_identity(&stored.instance_id)?;
    Ok(DaemonIdentity {
        instance_id: stored.instance_id,
        pid: stored.pid,
        started_at: stored.started_at,
    })
}

fn validate_identity(instance_id: &str) -> Result<()> {
    if instance_id.is_empty()
        || instance_id.len() > 128
        || instance_id.trim() != instance_id
        || instance_id.contains(':')
        || instance_id.chars().any(char::is_control)
    {
        return Err(anyhow!("daemon instance id is malformed"));
    }
    Ok(())
}

/// Unpredictable per-acquisition secret. It is never serialized, logged, or
/// returned through RPC. `Debug` redacts it so an accidental `{:?}` of an
/// acquisition or guard cannot leak the token into an audit transcript.
#[derive(Clone, PartialEq, Eq)]
pub struct RuntimeLeaseToken(String);

impl RuntimeLeaseToken {
    pub(crate) fn generate() -> Self {
        // Two independent v4 UUIDs give 244 random bits. No cryptographic RNG
        // dependency beyond `uuid` is needed for an unpredictable fence.
        Self(format!(
            "{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        ))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for RuntimeLeaseToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("RuntimeLeaseToken(redacted)")
    }
}

/// Result of a successful acquisition. The public lease projection holds no
/// token; only the caller's guard receives that.
#[derive(Debug, Clone)]
pub struct RuntimeLeaseAcquisition {
    pub lease: RuntimeLease,
    token: RuntimeLeaseToken,
}

impl RuntimeLeaseAcquisition {
    pub fn token(&self) -> &RuntimeLeaseToken {
        &self.token
    }

    pub fn fencing_token(&self) -> u64 {
        self.lease.fencing_token
    }

    pub fn into_parts(self) -> (RuntimeLease, RuntimeLeaseToken) {
        (self.lease, self.token)
    }
}

/// Why an operation on a previously held lease was rejected. `Busy` is a
/// normal acquisition race; `Lost` means a guard must stop its critical
/// section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeLeaseError {
    Busy {
        holder: Option<Box<RuntimeLease>>,
    },
    Lost {
        lease_key: String,
        owner_id: String,
        reason: LeaseLostReason,
    },
    Internal(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseLostReason {
    Missing,
    Expired,
    Released,
    OwnerMismatch,
    TokenMismatch,
    InvalidLease,
}

impl LeaseLostReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Expired => "expired",
            Self::Released => "released",
            Self::OwnerMismatch => "owner_mismatch",
            Self::TokenMismatch => "token_mismatch",
            Self::InvalidLease => "invalid_lease",
        }
    }
}

impl std::fmt::Display for RuntimeLeaseError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy {
                holder: Some(holder),
            } => write!(
                formatter,
                "runtime lease {} is busy (held by {} on {} until {})",
                holder.lease_key, holder.owner_id, holder.owner_instance, holder.expires_at
            ),
            Self::Busy { holder: None } => formatter.write_str("runtime lease is busy"),
            Self::Lost {
                lease_key,
                owner_id,
                reason,
            } => write!(
                formatter,
                "runtime lease {lease_key} was lost for {owner_id}: {}",
                reason.as_str()
            ),
            Self::Internal(message) => {
                write!(formatter, "runtime lease operation failed: {message}")
            }
        }
    }
}

impl std::error::Error for RuntimeLeaseError {}

impl From<anyhow::Error> for RuntimeLeaseError {
    fn from(error: anyhow::Error) -> Self {
        Self::Internal(format!("{error:#}"))
    }
}

impl From<rusqlite::Error> for RuntimeLeaseError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

/// Liveness is derived from the persisted expiry, not from a heartbeat flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeLeaseState {
    Live,
    Stale,
    Released,
}

impl RuntimeLeaseState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Stale => "stale",
            Self::Released => "released",
        }
    }
}

impl RuntimeLease {
    pub fn state_at(&self, now: OffsetDateTime) -> RuntimeLeaseState {
        if self.released_at.is_some() {
            return RuntimeLeaseState::Released;
        }
        match parse_lease_time(&self.expires_at) {
            Some(expires) if expires > now => RuntimeLeaseState::Live,
            _ => RuntimeLeaseState::Stale,
        }
    }

    pub fn state(&self) -> RuntimeLeaseState {
        self.state_at(OffsetDateTime::now_utc())
    }

    pub fn is_live_at(&self, now: OffsetDateTime) -> bool {
        self.state_at(now) == RuntimeLeaseState::Live
    }

    pub fn is_live(&self) -> bool {
        self.is_live_at(OffsetDateTime::now_utc())
    }
}

/// Token-free audit row for lease ownership transitions. The audit is
/// operational state: it is not a session event and is never used to reconstruct
/// a live lease. It exists so an operator can answer "who held this key, which
/// generation, and when did it move?" after tombstones are swept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeLeaseAuditEntry {
    pub id: i64,
    pub lease_key: String,
    pub kind: String,
    pub action: String,
    pub owner_id: String,
    pub owner_instance: String,
    pub fencing_token: u64,
    pub detail: Option<String>,
    pub occurred_at: String,
}

fn map_audit_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<RuntimeLeaseAuditEntry> {
    Ok(RuntimeLeaseAuditEntry {
        id: row.get(0)?,
        lease_key: row.get(1)?,
        kind: row.get(2)?,
        action: row.get(3)?,
        owner_id: row.get(4)?,
        owner_instance: row.get(5)?,
        fencing_token: row.get::<_, i64>(6)?.max(0) as u64,
        detail: row.get(7)?,
        occurred_at: row.get(8)?,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn insert_audit_tx(
    tx: &rusqlite::Transaction<'_>,
    lease_key: &str,
    kind: &str,
    action: &str,
    owner_id: &str,
    owner_instance: &str,
    fencing_token: u64,
    detail: Option<&str>,
    occurred_at: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO runtime_lease_audit
         (lease_key, kind, action, owner_id, owner_instance, fencing_token, detail, occurred_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            lease_key,
            kind,
            action,
            owner_id,
            owner_instance,
            fencing_token as i64,
            detail,
            occurred_at
        ],
    )?;
    Ok(())
}

struct LeaseRow {
    lease: RuntimeLease,
    token: String,
}

fn map_lease_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LeaseRow> {
    // Column order matches `RUNTIME_LEASE_COLUMNS` plus the token appended at
    // the end by `query_lease_row`.
    let lease = RuntimeLease {
        lease_key: row.get(0)?,
        owner_id: row.get(1)?,
        owner_instance: row.get(2)?,
        kind: row.get(3)?,
        session_id: row.get(4)?,
        fencing_token: row.get::<_, i64>(5)?.max(0) as u64,
        acquired_at: row.get(6)?,
        heartbeat_at: row.get(7)?,
        renewed_at: row.get(8)?,
        expires_at: row.get(9)?,
        released_at: row.get(10)?,
    };
    Ok(LeaseRow {
        lease,
        token: row.get(11)?,
    })
}

fn query_lease_row(conn: &rusqlite::Connection, lease_key: &str) -> Result<Option<LeaseRow>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {RUNTIME_LEASE_COLUMNS}, lease_token
                 FROM runtime_leases WHERE lease_key = ?1"
            ),
            params![lease_key],
            map_lease_row,
        )
        .optional()?)
}

fn query_lease_row_tx(tx: &rusqlite::Transaction<'_>, lease_key: &str) -> Result<Option<LeaseRow>> {
    Ok(tx
        .query_row(
            &format!(
                "SELECT {RUNTIME_LEASE_COLUMNS}, lease_token
                 FROM runtime_leases WHERE lease_key = ?1"
            ),
            params![lease_key],
            map_lease_row,
        )
        .optional()?)
}

fn lost(
    lease_key: &str,
    owner_id: &str,
    reason: LeaseLostReason,
) -> Result<RuntimeLease, RuntimeLeaseError> {
    Err(RuntimeLeaseError::Lost {
        lease_key: lease_key.to_string(),
        owner_id: owner_id.to_string(),
        reason,
    })
}

fn classify_lost(
    row: &LeaseRow,
    owner_id: &str,
    token: &RuntimeLeaseToken,
    now: OffsetDateTime,
) -> LeaseLostReason {
    if row.lease.released_at.is_some() {
        LeaseLostReason::Released
    } else if row.lease.owner_id != owner_id {
        LeaseLostReason::OwnerMismatch
    } else if row.token != token.as_str() {
        LeaseLostReason::TokenMismatch
    } else if !row.lease.is_live_at(now) {
        LeaseLostReason::Expired
    } else {
        // The row looked valid when queried but the conditional update matched
        // zero rows. Treat it as lost rather than guessing.
        LeaseLostReason::InvalidLease
    }
}

pub(super) fn format_time(value: OffsetDateTime) -> Result<String> {
    value
        .format(&Rfc3339)
        .map_err(|error| anyhow!("formatting lease timestamp: {error}"))
}

fn validate_acquire(
    lease_key: &str,
    owner_id: &str,
    owner_instance: &str,
    kind: &str,
) -> Result<()> {
    if lease_key.is_empty()
        || lease_key.len() > MAX_LEASE_KEY_CHARS
        || lease_key.trim() != lease_key
        || lease_key.chars().any(char::is_control)
    {
        anyhow::bail!("runtime lease key must be 1-{MAX_LEASE_KEY_CHARS} non-padded characters");
    }
    if owner_id.is_empty()
        || owner_id.len() > MAX_OWNER_ID_CHARS
        || owner_id.trim() != owner_id
        || owner_id.chars().any(char::is_control)
    {
        anyhow::bail!("runtime lease owner must be 1-{MAX_OWNER_ID_CHARS} non-padded characters");
    }
    if owner_instance.is_empty()
        || owner_instance.len() > MAX_OWNER_INSTANCE_CHARS
        || owner_instance.trim() != owner_instance
        || owner_instance.chars().any(char::is_control)
    {
        anyhow::bail!(
            "runtime lease owner instance must be 1-{MAX_OWNER_INSTANCE_CHARS} characters"
        );
    }
    if kind.is_empty() || kind.len() > MAX_LEASE_KIND_CHARS || kind.trim() != kind {
        anyhow::bail!("runtime lease kind must be 1-{MAX_LEASE_KIND_CHARS} non-padded characters");
    }
    Ok(())
}

fn bump_fence_tx(
    tx: &rusqlite::Transaction<'_>,
    lease_key: &str,
    existing: u64,
    now_text: &str,
) -> Result<u64> {
    let stored: Option<i64> = tx
        .query_row(
            "SELECT fencing_token FROM runtime_lease_fences WHERE lease_key = ?1",
            params![lease_key],
            |row| row.get(0),
        )
        .optional()?;
    let next = existing
        .max(stored.unwrap_or(0).max(0) as u64)
        .saturating_add(1);
    tx.execute(
        "INSERT INTO runtime_lease_fences (lease_key, fencing_token, updated_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(lease_key) DO UPDATE SET
            fencing_token = excluded.fencing_token,
            updated_at = excluded.updated_at",
        params![lease_key, next as i64, now_text],
    )?;
    Ok(next)
}

impl Store {
    /// Stable daemon identity for this data directory.
    pub fn daemon_identity(&self) -> &DaemonIdentity {
        &self.daemon_identity
    }

    /// Process-scoped instance label used on lease rows.
    pub fn process_owner_instance(&self) -> String {
        self.daemon_identity.process_instance()
    }

    /// Fully qualified owner id for an Engine/process nonce.
    pub fn owner_id_for_nonce(&self, nonce: &str) -> String {
        self.daemon_identity.owner_id(nonce)
    }

    /// Acquire a fenced runtime lease using the current clock.
    pub fn acquire_runtime_lease(
        &self,
        lease_key: &str,
        owner_id: &str,
        owner_instance: &str,
        kind: &str,
        session_id: Option<&str>,
        ttl_secs: u64,
    ) -> Result<RuntimeLeaseAcquisition, RuntimeLeaseError> {
        self.acquire_runtime_lease_at(
            lease_key,
            owner_id,
            owner_instance,
            kind,
            session_id,
            ttl_secs,
            OffsetDateTime::now_utc(),
        )
    }

    /// Deterministic-clock acquisition. A zero TTL is deliberately allowed:
    /// callers use it to force an immediately stale row in tests and recovery
    /// diagnostics. Normal Engine callers clamp TTL to at least ten seconds.
    #[allow(clippy::too_many_arguments)]
    pub fn acquire_runtime_lease_at(
        &self,
        lease_key: &str,
        owner_id: &str,
        owner_instance: &str,
        kind: &str,
        session_id: Option<&str>,
        ttl_secs: u64,
        now: OffsetDateTime,
    ) -> Result<RuntimeLeaseAcquisition, RuntimeLeaseError> {
        validate_acquire(lease_key, owner_id, owner_instance, kind)
            .map_err(|error| RuntimeLeaseError::Internal(format!("{error:#}")))?;
        let now_text = format_time(now).map_err(|_| RuntimeLeaseError::Busy { holder: None })?;
        let expires_text = format_time(
            now + time::Duration::seconds(ttl_secs.min(MAX_RUNTIME_LEASE_TTL_SECS) as i64),
        )
        .map_err(|_| RuntimeLeaseError::Busy { holder: None })?;
        let poison = || RuntimeLeaseError::Busy { holder: None };
        let mut conn = self.lock().map_err(|_| poison())?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| poison())?;
        let existing = query_lease_row_tx(&tx, lease_key).map_err(|_| poison())?;
        if let Some(row) = &existing
            && row.lease.released_at.is_none()
            && row.lease.is_live_at(now)
            && row.lease.owner_id != owner_id
        {
            return Err(RuntimeLeaseError::Busy {
                holder: Some(Box::new(row.lease.clone())),
            });
        }
        let existing_fence = existing
            .as_ref()
            .map(|row| row.lease.fencing_token)
            .unwrap_or(0);
        let fencing_token =
            bump_fence_tx(&tx, lease_key, existing_fence, &now_text).map_err(|_| poison())?;
        let (audit_action, audit_detail) = match &existing {
            Some(row) if row.lease.released_at.is_some() => (
                "reacquired",
                Some(format!(
                    "released tombstone generation {}",
                    row.lease.fencing_token
                )),
            ),
            Some(row) if row.lease.is_live_at(now) => (
                "reacquired",
                Some(format!(
                    "live same-owner generation {}",
                    row.lease.fencing_token
                )),
            ),
            Some(row) => (
                "acquired",
                Some(format!(
                    "expired predecessor generation {}",
                    row.lease.fencing_token
                )),
            ),
            None => ("acquired", None),
        };
        let token = RuntimeLeaseToken::generate();
        tx.execute(
            "INSERT INTO runtime_leases
             (lease_key, owner_id, owner_instance, kind, session_id, lease_token,
              fencing_token, acquired_at, heartbeat_at, renewed_at, expires_at, released_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?8, ?9, NULL)
             ON CONFLICT(lease_key) DO UPDATE SET
                owner_id = excluded.owner_id,
                owner_instance = excluded.owner_instance,
                kind = excluded.kind,
                session_id = excluded.session_id,
                lease_token = excluded.lease_token,
                fencing_token = excluded.fencing_token,
                acquired_at = excluded.acquired_at,
                heartbeat_at = excluded.heartbeat_at,
                renewed_at = excluded.renewed_at,
                expires_at = excluded.expires_at,
                released_at = NULL",
            params![
                lease_key,
                owner_id,
                owner_instance,
                kind,
                session_id,
                token.as_str(),
                fencing_token as i64,
                now_text,
                expires_text
            ],
        )
        .map_err(|_| poison())?;
        insert_audit_tx(
            &tx,
            lease_key,
            kind,
            audit_action,
            owner_id,
            owner_instance,
            fencing_token,
            audit_detail.as_deref(),
            &now_text,
        )
        .map_err(|_| poison())?;
        let row = query_lease_row_tx(&tx, lease_key)
            .map_err(|_| poison())?
            .ok_or_else(poison)?;
        tx.commit().map_err(|_| poison())?;
        Ok(RuntimeLeaseAcquisition {
            lease: row.lease,
            token,
        })
    }

    /// Renew a held lease. The update is conditional on owner, token, not
    /// released, and an unexpired row. A zero-row result means another process
    /// owns the next generation and the caller must stop.
    pub fn renew_runtime_lease(
        &self,
        lease_key: &str,
        owner_id: &str,
        token: &RuntimeLeaseToken,
        ttl_secs: u64,
    ) -> Result<RuntimeLease, RuntimeLeaseError> {
        self.renew_runtime_lease_at(
            lease_key,
            owner_id,
            token,
            ttl_secs,
            OffsetDateTime::now_utc(),
        )
    }

    pub fn renew_runtime_lease_at(
        &self,
        lease_key: &str,
        owner_id: &str,
        token: &RuntimeLeaseToken,
        ttl_secs: u64,
        now: OffsetDateTime,
    ) -> Result<RuntimeLease, RuntimeLeaseError> {
        let now_text = format_time(now).map_err(|_| RuntimeLeaseError::Busy { holder: None })?;
        let expires_text = format_time(
            now + time::Duration::seconds(ttl_secs.min(MAX_RUNTIME_LEASE_TTL_SECS) as i64),
        )
        .map_err(|_| RuntimeLeaseError::Busy { holder: None })?;
        let mut conn = self
            .lock()
            .map_err(|_| RuntimeLeaseError::Busy { holder: None })?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| RuntimeLeaseError::Busy { holder: None })?;
        let changed = tx.execute(
            "UPDATE runtime_leases
             SET heartbeat_at = ?1, renewed_at = ?1, expires_at = ?2
             WHERE lease_key = ?3 AND owner_id = ?4 AND lease_token = ?5
               AND released_at IS NULL
               AND julianday(expires_at) > julianday(?1)",
            params![now_text, expires_text, lease_key, owner_id, token.as_str()],
        )?;
        if changed == 0 {
            let row = query_lease_row_tx(&tx, lease_key)?;
            let reason = row
                .as_ref()
                .map(|row| classify_lost(row, owner_id, token, now))
                .unwrap_or(LeaseLostReason::Missing);
            return lost(lease_key, owner_id, reason);
        }
        let row = query_lease_row_tx(&tx, lease_key)?
            .ok_or_else(|| anyhow!("runtime lease disappeared during renewal"))?;
        tx.commit()?;
        Ok(row.lease)
    }

    /// Release leases owned by a dead process of this same daemon identity.
    ///
    /// A `kill -9` leaves an unexpired session lease. Startup recovery would
    /// otherwise treat that row as a live foreign process and keep the session
    /// `running` until the TTL. The owner instance is `instance_id:pid`; only a
    /// canonical UUID instance and a dead PID are reclaimed. A live process
    /// (including another daemon sharing the data directory) and any
    /// non-canonical/foreign owner label are preserved.
    pub fn release_dead_process_runtime_leases(&self) -> Result<usize> {
        let identity = self.daemon_identity.instance_id.clone();
        let now = now_rfc3339();
        let conn = self.lock()?;
        let rows = {
            let mut stmt = conn.prepare(
                "SELECT lease_key, owner_instance FROM runtime_leases WHERE released_at IS NULL",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let mut released = 0usize;
        for (id, owner_instance) in rows {
            let Some((instance, pid)) = owner_instance.rsplit_once(':') else {
                continue;
            };
            if instance != identity || Uuid::parse_str(instance).is_err() {
                continue;
            }
            let Ok(pid) = pid.parse::<u32>() else {
                continue;
            };
            if process_alive(pid) {
                continue;
            }
            let changed = conn.execute(
                "UPDATE runtime_leases
                 SET released_at = ?1, heartbeat_at = ?1, expires_at = ?1
                 WHERE lease_key = ?2 AND released_at IS NULL",
                params![now, id],
            )?;
            released = released.saturating_add(changed);
        }
        Ok(released)
    }

    /// Release a held lease. Release is token-fenced but intentionally allowed
    /// after expiry: if nobody has reacquired the key, cleaning up an expired
    /// row is harmless. A stale token can never delete a newer generation.
    pub fn release_runtime_lease(
        &self,
        lease_key: &str,
        owner_id: &str,
        token: &RuntimeLeaseToken,
    ) -> Result<bool, RuntimeLeaseError> {
        self.release_runtime_lease_at(lease_key, owner_id, token, OffsetDateTime::now_utc())
    }

    pub fn release_runtime_lease_at(
        &self,
        lease_key: &str,
        owner_id: &str,
        token: &RuntimeLeaseToken,
        now: OffsetDateTime,
    ) -> Result<bool, RuntimeLeaseError> {
        let now_text = format_time(now).map_err(|_| RuntimeLeaseError::Busy { holder: None })?;
        let mut conn = self
            .lock()
            .map_err(|_| RuntimeLeaseError::Busy { holder: None })?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| RuntimeLeaseError::Busy { holder: None })?;
        let changed = tx.execute(
            "UPDATE runtime_leases
             SET released_at = ?1, heartbeat_at = ?1, expires_at = ?1
             WHERE lease_key = ?2 AND owner_id = ?3 AND lease_token = ?4
               AND released_at IS NULL",
            params![now_text, lease_key, owner_id, token.as_str()],
        )?;
        if changed == 0 {
            let row = query_lease_row_tx(&tx, lease_key)?;
            let reason = row
                .as_ref()
                .map(|row| classify_lost(row, owner_id, token, now))
                .unwrap_or(LeaseLostReason::Missing);
            return Err(RuntimeLeaseError::Lost {
                lease_key: lease_key.to_string(),
                owner_id: owner_id.to_string(),
                reason,
            });
        }
        let row = query_lease_row_tx(&tx, lease_key)?
            .ok_or_else(|| anyhow!("runtime lease disappeared during release"))?;
        insert_audit_tx(
            &tx,
            lease_key,
            &row.lease.kind,
            "released",
            owner_id,
            &row.lease.owner_instance,
            row.lease.fencing_token,
            None,
            &now_text,
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Diagnostic/effect-boundary assertion. It returns the public lease
    /// projection when the caller still owns an unexpired generation. The
    /// integration path calls this immediately before mutating the session
    /// branch.
    pub fn assert_runtime_lease(
        &self,
        lease_key: &str,
        owner_id: &str,
        token: &RuntimeLeaseToken,
    ) -> Result<RuntimeLease, RuntimeLeaseError> {
        self.assert_runtime_lease_at(lease_key, owner_id, token, OffsetDateTime::now_utc())
    }

    pub fn assert_runtime_lease_at(
        &self,
        lease_key: &str,
        owner_id: &str,
        token: &RuntimeLeaseToken,
        now: OffsetDateTime,
    ) -> Result<RuntimeLease, RuntimeLeaseError> {
        let conn = self
            .lock()
            .map_err(|_| RuntimeLeaseError::Busy { holder: None })?;
        let row = query_lease_row(&conn, lease_key)
            .map_err(|_| RuntimeLeaseError::Busy { holder: None })?;
        let Some(row) = row else {
            return lost(lease_key, owner_id, LeaseLostReason::Missing);
        };
        if row.lease.released_at.is_some() {
            return lost(lease_key, owner_id, LeaseLostReason::Released);
        }
        if row.lease.owner_id != owner_id {
            return lost(lease_key, owner_id, LeaseLostReason::OwnerMismatch);
        }
        if row.token != token.as_str() {
            return lost(lease_key, owner_id, LeaseLostReason::TokenMismatch);
        }
        if !row.lease.is_live_at(now) {
            return lost(lease_key, owner_id, LeaseLostReason::Expired);
        }
        Ok(row.lease)
    }

    /// Public projection for the current row. Released tombstones are hidden.
    /// Expired rows remain visible until swept or reacquired so operators see
    /// stale ownership instead of a silent gap.
    pub fn runtime_lease_owner(&self, lease_key: &str) -> Result<Option<RuntimeLease>> {
        let conn = self.lock()?;
        let row = query_lease_row(&conn, lease_key)?;
        Ok(row.and_then(|row| {
            if row.lease.released_at.is_some() {
                None
            } else {
                Some(row.lease)
            }
        }))
    }

    pub fn list_runtime_leases(&self) -> Result<Vec<RuntimeLease>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {RUNTIME_LEASE_COLUMNS}
             FROM runtime_leases
             WHERE released_at IS NULL
             ORDER BY acquired_at ASC, lease_key ASC"
        ))?;
        let rows = stmt.query_map([], super::map_runtime_lease)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Audit view that includes released tombstones. No token is mapped.
    pub fn list_runtime_leases_including_released(&self) -> Result<Vec<RuntimeLease>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {RUNTIME_LEASE_COLUMNS}
             FROM runtime_leases
             ORDER BY acquired_at ASC, lease_key ASC"
        ))?;
        let rows = stmt.query_map([], super::map_runtime_lease)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Monotonic generation currently reserved for a key, even if the live row
    /// has been swept. Useful for diagnostics and tests.
    pub fn runtime_lease_fencing_token(&self, lease_key: &str) -> Result<Option<u64>> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT fencing_token FROM runtime_lease_fences WHERE lease_key = ?1",
                params![lease_key],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .map(|value| value.max(0) as u64))
    }

    pub fn clear_expired_runtime_leases(&self) -> Result<usize> {
        self.clear_expired_runtime_leases_at(OffsetDateTime::now_utc())
    }

    pub fn clear_expired_runtime_leases_at(&self, now: OffsetDateTime) -> Result<usize> {
        let now_text = format_time(now)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expired = {
            let mut stmt = tx.prepare(&format!(
                "SELECT {RUNTIME_LEASE_COLUMNS}
                 FROM runtime_leases
                 WHERE released_at IS NULL
                   AND julianday(expires_at) <= julianday(?1)
                 ORDER BY lease_key ASC"
            ))?;
            let rows = stmt.query_map(params![now_text], super::map_runtime_lease)?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        for lease in &expired {
            insert_audit_tx(
                &tx,
                &lease.lease_key,
                &lease.kind,
                "expired",
                &lease.owner_id,
                &lease.owner_instance,
                lease.fencing_token,
                Some("swept after expiry"),
                &now_text,
            )?;
        }
        let changed = tx.execute(
            "DELETE FROM runtime_leases
             WHERE julianday(expires_at) <= julianday(?1) OR released_at IS NOT NULL",
            params![now_text],
        )?;
        tx.commit()?;
        Ok(changed)
    }

    /// Delete audit rows older than `before`. Returns the number removed.
    /// The live lease and fence tables are unaffected.
    pub fn prune_runtime_lease_audit(&self, before: OffsetDateTime) -> Result<usize> {
        let before_text = format_time(before)?;
        let conn = self.lock()?;
        let changed = conn.execute(
            "DELETE FROM runtime_lease_audit WHERE julianday(occurred_at) < julianday(?1)",
            params![before_text],
        )?;
        Ok(changed)
    }

    /// Token-free lease audit history, newest first. `lease_key` filters one
    /// key; `None` returns the most recent transitions across all keys.
    pub fn list_runtime_lease_audit(
        &self,
        lease_key: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Vec<RuntimeLeaseAuditEntry>> {
        let conn = self.lock()?;
        let limit = limit.unwrap_or(500).clamp(1, 5_000) as i64;
        let mut stmt = conn.prepare(
            "SELECT id, lease_key, kind, action, owner_id, owner_instance,
                    fencing_token, detail, occurred_at
             FROM runtime_lease_audit
             WHERE (?1 IS NULL OR lease_key = ?1)
             ORDER BY id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![lease_key, limit], map_audit_entry)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Startup cleanup is process-scoped. It never deletes a live lease owned
    /// by another process sharing the data directory. Empty `owner_instance`
    /// rows predate fencing and are safe to remove: no fenced guard can renew
    /// them.
    pub fn clear_own_process_runtime_leases(&self) -> Result<usize> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "DELETE FROM runtime_leases
             WHERE owner_instance = ?1 OR owner_instance = ''",
            params![self.process_owner_instance()],
        )?;
        Ok(changed)
    }

    /// Lease keys with a live foreign lease. Used by startup recovery so one
    /// process does not fail another process's running session or partially
    /// merged worktree.
    pub fn live_foreign_lease_keys(&self) -> Result<HashSet<String>> {
        let now_text = now_rfc3339();
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT lease_key FROM runtime_leases
             WHERE released_at IS NULL
               AND owner_instance <> ''
               AND owner_instance <> ?1
               AND julianday(expires_at) > julianday(?2)",
        )?;
        let rows = stmt.query_map(params![self.process_owner_instance(), now_text], |row| {
            row.get::<_, String>(0)
        })?;
        Ok(rows.collect::<Result<HashSet<_>, _>>()?)
    }
}

/// One scoped reclaim requested by the CUSTOS action bridge.
#[derive(Debug, Clone)]
pub struct CustosActionReclaimRequest {
    pub target: RuntimeLeaseTarget,
    pub action_id: String,
    pub intent_id: String,
    pub intent_hash: String,
    /// The acting daemon's process-scoped owner instance. A target owned by
    /// this exact process is never reclaimed.
    pub current_daemon_id: String,
    pub now_unix: i64,
}

/// Store-level outcome. Replay is a success that did not touch any lease.
#[derive(Debug, Clone)]
pub enum CustosActionReclaimOutcome {
    Applied {
        lease: Box<RuntimeLease>,
        events: Vec<super::Event>,
        receipt: CustosActionReceipt,
    },
    Replayed {
        receipt: CustosActionReceipt,
    },
}

/// One cooperative session containment action recorded by the L3a bridge.
/// The daemon has already verified the root install-key attestation, checked
/// the live run, and signalled the existing operator pause/preempt path. This
/// request only records the event and idempotency receipt.
#[derive(Debug, Clone)]
pub struct CustosSessionActionRequest {
    pub target: SessionTarget,
    pub action_id: String,
    pub intent_id: String,
    pub intent_hash: String,
    pub target_hash: String,
    pub status: String,
    pub postcondition: String,
    pub now_unix: i64,
}

#[derive(Debug, Clone)]
pub enum CustosSessionActionOutcome {
    Applied {
        receipt: CustosActionReceipt,
        event: super::Event,
    },
    Replayed {
        receipt: CustosActionReceipt,
    },
}

/// One non-lease CUSTOS action whose target validation and side effect have
/// already run in the daemon (scratch cleanup, supervised process restart).
#[derive(Debug, Clone)]
pub struct CustosScopedActionRequest {
    pub session_id: String,
    pub target_kind: String,
    pub target_ref: Option<String>,
    pub action_id: String,
    pub intent_id: String,
    pub intent_hash: String,
    pub target_hash: String,
    pub status: String,
    pub postcondition: String,
    pub now_unix: i64,
}

/// One exact stale plan-task claim release (`RPR-02`). The daemon has already
/// verified the root install-key attestation and the target commitment.
#[derive(Debug, Clone)]
pub struct CustosTaskClaimReleaseRequest {
    pub target: PlanTaskClaimTarget,
    pub intent_id: String,
    pub intent_hash: String,
    pub target_hash: String,
    pub now_unix: i64,
}

#[derive(Debug, Clone)]
pub enum CustosTaskClaimReleaseOutcome {
    Applied {
        task: Box<ScheduledTask>,
        events: Vec<super::Event>,
        receipt: CustosActionReceipt,
    },
    Replayed {
        receipt: CustosActionReceipt,
    },
}

#[derive(Debug)]
pub enum CustosActionStoreError {
    TargetMissing,
    TargetLive { reason: String },
    TargetMismatch { reason: String },
    TaskClaimMissing,
    TaskClaimLive { reason: String },
    TaskClaimNotStale { age_secs: i64, required_secs: i64 },
    Replayed,
    SessionImported,
    SessionUnavailable(String),
    PostconditionFailed,
    Internal(anyhow::Error),
    Database(rusqlite::Error),
    Json(serde_json::Error),
}

impl std::fmt::Display for CustosActionStoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TargetMissing => {
                formatter.write_str("target runtime lease is missing or already released")
            }
            Self::TargetLive { reason } => {
                write!(formatter, "target runtime lease is live: {reason}")
            }
            Self::TargetMismatch { reason } => {
                write!(formatter, "the action target does not match: {reason}")
            }
            Self::TaskClaimMissing => {
                formatter.write_str("the plan-task claim is missing or was re-claimed")
            }
            Self::TaskClaimLive { reason } => {
                write!(formatter, "the plan-task claim is still live: {reason}")
            }
            Self::TaskClaimNotStale {
                age_secs,
                required_secs,
            } => write!(
                formatter,
                "the plan-task claim is {age_secs}s old; {required_secs}s is required"
            ),
            Self::Replayed => {
                formatter.write_str("the intent id was already used for a different action target")
            }
            Self::SessionImported => {
                formatter.write_str("imported sessions are read-only archives")
            }
            Self::SessionUnavailable(reason) => {
                write!(formatter, "session is unavailable: {reason}")
            }
            Self::PostconditionFailed => {
                formatter.write_str("postcondition failed: the target lease is still active")
            }
            Self::Internal(error) => write!(formatter, "{error}"),
            Self::Database(error) => write!(formatter, "{error}"),
            Self::Json(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for CustosActionStoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Internal(error) => Some(error.as_ref()),
            Self::Database(error) => Some(error),
            Self::Json(error) => Some(error),
            _ => None,
        }
    }
}

impl From<anyhow::Error> for CustosActionStoreError {
    fn from(error: anyhow::Error) -> Self {
        Self::Internal(error)
    }
}

impl From<rusqlite::Error> for CustosActionStoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error)
    }
}

impl From<serde_json::Error> for CustosActionStoreError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

pub(super) struct StoredCustosActionReceipt {
    pub(super) receipt: CustosActionReceipt,
}

pub(super) fn load_custos_receipt_tx(
    tx: &rusqlite::Transaction<'_>,
    intent_id: &str,
) -> Result<Option<StoredCustosActionReceipt>> {
    let row = tx
        .query_row(
            "SELECT status, result_json FROM custos_action_receipts WHERE intent_id = ?1",
            params![intent_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    let Some((status, result_json)) = row else {
        return Ok(None);
    };
    let receipt: CustosActionReceipt = serde_json::from_str(&result_json)
        .with_context(|| "stored CUSTOS action receipt is not valid JSON")?;
    if receipt.status != status {
        return Err(anyhow!(
            "stored CUSTOS action receipt status {status:?} disagrees with its payload"
        ));
    }
    Ok(Some(StoredCustosActionReceipt { receipt }))
}

fn owner_instance_pid(owner_instance: &str) -> Option<u32> {
    let (_, pid) = owner_instance.rsplit_once(':')?;
    pid.parse::<u32>().ok().filter(|pid| *pid > 0)
}

impl Store {
    /// Reclaim exactly one expired runtime lease for `RPR-01`.
    ///
    /// This is deliberately not [`Store::clear_expired_runtime_leases_at`]: only
    /// the exact `(lease_key, owner_instance, generation, session)` target is
    /// updated. The lease update, audit row, session events, and idempotency
    /// receipt commit in one transaction.
    pub fn reclaim_runtime_lease_for_custos_action(
        &self,
        request: &CustosActionReclaimRequest,
    ) -> Result<CustosActionReclaimOutcome, CustosActionStoreError> {
        if request.action_id != CUSTOS_ACTION_RPR_01 {
            return Err(CustosActionStoreError::Internal(anyhow!(
                "unsupported CUSTOS action {}",
                request.action_id
            )));
        }
        request
            .target
            .validate()
            .map_err(|reason| CustosActionStoreError::TargetMismatch { reason })?;
        let target_hash = request
            .target
            .target_hash()
            .map_err(|error| CustosActionStoreError::Internal(anyhow!(error)))?;
        let now = OffsetDateTime::from_unix_timestamp(request.now_unix)
            .map_err(|error| CustosActionStoreError::Internal(anyhow!(error)))?;
        let now_text = format_time(now)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        if let Some(stored) = load_custos_receipt_tx(&tx, &request.intent_id)? {
            let same = stored.receipt.action_id == request.action_id
                && stored.receipt.target_hash == target_hash
                && stored.receipt.session_id == request.target.session_id;
            if !same {
                return Err(CustosActionStoreError::Replayed);
            }
            tx.commit()?;
            return Ok(CustosActionReclaimOutcome::Replayed {
                receipt: stored.receipt,
            });
        }

        let status: Option<String> = tx
            .query_row(
                "SELECT status FROM sessions WHERE id = ?1",
                params![request.target.session_id],
                |row| row.get(0),
            )
            .optional()?;
        match status.as_deref() {
            None => {
                return Err(CustosActionStoreError::SessionUnavailable(
                    "session not found".into(),
                ));
            }
            Some("imported") => return Err(CustosActionStoreError::SessionImported),
            Some(_) => {}
        }

        let Some(row) = query_lease_row_tx(&tx, &request.target.lease_id)? else {
            return Err(CustosActionStoreError::TargetMissing);
        };
        if row.lease.released_at.is_some() {
            return Err(CustosActionStoreError::TargetMissing);
        }
        if row.lease.session_id.as_deref() != Some(request.target.session_id.as_str()) {
            return Err(CustosActionStoreError::TargetMismatch {
                reason: "session id differs from the stored lease".into(),
            });
        }
        if row.lease.owner_instance != request.target.daemon_id {
            return Err(CustosActionStoreError::TargetMismatch {
                reason: "daemon id differs from the stored lease".into(),
            });
        }
        if row.lease.fencing_token != request.target.generation {
            return Err(CustosActionStoreError::TargetMismatch {
                reason: "generation differs from the stored lease".into(),
            });
        }
        if row.lease.owner_instance == request.current_daemon_id {
            return Err(CustosActionStoreError::TargetLive {
                reason: "the lease is owned by the acting daemon".into(),
            });
        }
        if row.lease.is_live_at(now) {
            return Err(CustosActionStoreError::TargetLive {
                reason: "the lease expiry has not elapsed".into(),
            });
        }
        let Some(owner_pid) = owner_instance_pid(&row.lease.owner_instance) else {
            return Err(CustosActionStoreError::TargetLive {
                reason: "the recorded owner has no verifiable pid".into(),
            });
        };
        if process_alive(owner_pid) {
            return Err(CustosActionStoreError::TargetLive {
                reason: format!("the recorded owner pid {owner_pid} is still alive"),
            });
        }

        let changed = tx.execute(
            "UPDATE runtime_leases
             SET released_at = ?1, heartbeat_at = ?1, expires_at = ?1
             WHERE lease_key = ?2 AND owner_instance = ?3 AND fencing_token = ?4
               AND session_id = ?5 AND released_at IS NULL
               AND julianday(expires_at) <= julianday(?1)",
            params![
                now_text,
                request.target.lease_id,
                request.target.daemon_id,
                request.target.generation as i64,
                request.target.session_id
            ],
        )?;
        if changed != 1 {
            return Err(CustosActionStoreError::TargetMismatch {
                reason: "the lease changed before the scoped update".into(),
            });
        }
        let released = query_lease_row_tx(&tx, &request.target.lease_id)?
            .ok_or_else(|| anyhow!("runtime lease disappeared during scoped reclaim"))?;
        insert_audit_tx(
            &tx,
            &released.lease.lease_key,
            &released.lease.kind,
            "reclaimed",
            &released.lease.owner_id,
            &released.lease.owner_instance,
            released.lease.fencing_token,
            Some(&format!(
                "custos action {} intent {}",
                request.action_id, request.intent_id
            )),
            &now_text,
        )?;
        let released_event = insert_event_tx(
            &tx,
            &request.target.session_id,
            "session.lease.released",
            serde_json::json!({
                "lease_key": released.lease.lease_key,
                "owner_id": released.lease.owner_id,
                "owner_instance": released.lease.owner_instance,
                "fencing_token": released.lease.fencing_token,
                "lease_lost": false,
                "reclaimed": true,
                "reason": "custos.action:RPR-01",
            }),
        )?;
        let receipt = CustosActionReceipt::new(
            &request.target,
            &target_hash,
            &request.intent_id,
            request.now_unix,
        );
        let applied_event = insert_event_tx(
            &tx,
            &request.target.session_id,
            "custos.action.applied",
            serde_json::json!({
                "action_id": request.action_id,
                "intent_id": request.intent_id,
                "intent_hash": request.intent_hash,
                "target_hash": target_hash,
                "lease_id": request.target.lease_id,
                "generation": request.target.generation,
                "status": receipt.status,
            }),
        )?;
        tx.execute(
            "INSERT INTO custos_action_receipts
             (intent_id, action_id, target_hash, session_id, status, result_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                request.intent_id,
                request.action_id,
                receipt.target_hash,
                receipt.session_id,
                receipt.status,
                serde_json::to_string(&receipt)?,
                now_text
            ],
        )?;
        tx.commit()?;
        let events = vec![released_event, applied_event];
        for event in &events {
            if let Err(error) = self.append_event_mirror(event) {
                tracing::warn!(%error, "failed to append CUSTOS action event mirror");
            }
        }
        Ok(CustosActionReclaimOutcome::Applied {
            lease: Box::new(released.lease),
            events,
            receipt,
        })
    }

    /// Re-read the target after commit. A newer generation or a released row is
    /// success; a still-active exact generation records `postcondition_failed`
    /// and fails closed.
    pub fn finalize_custos_reclaim_postcondition(
        &self,
        intent_id: &str,
        target: &RuntimeLeaseTarget,
        now_unix: i64,
    ) -> Result<CustosActionReceipt, CustosActionStoreError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(stored) = load_custos_receipt_tx(&tx, intent_id)? else {
            return Err(CustosActionStoreError::Internal(anyhow!(
                "CUSTOS action receipt is missing"
            )));
        };
        let target_hash = target
            .target_hash()
            .map_err(|error| CustosActionStoreError::Internal(anyhow!(error)))?;
        if stored.receipt.target_hash != target_hash
            || stored.receipt.session_id != target.session_id
        {
            return Err(CustosActionStoreError::TargetMismatch {
                reason: "postcondition target differs from the recorded receipt".into(),
            });
        }
        if stored.receipt.status != ACTION_STATUS_APPLIED {
            return Err(CustosActionStoreError::PostconditionFailed);
        }
        let active = match query_lease_row_tx(&tx, &target.lease_id)? {
            Some(row) => {
                row.lease.released_at.is_none() && row.lease.fencing_token == target.generation
            }
            None => false,
        };
        if !active {
            tx.commit()?;
            return Ok(stored.receipt);
        }
        let mut receipt = stored.receipt;
        receipt.mark_postcondition_failed(now_unix);
        tx.execute(
            "UPDATE custos_action_receipts
             SET status = ?1, result_json = ?2
             WHERE intent_id = ?3",
            params![
                ACTION_STATUS_POSTCONDITION_FAILED,
                serde_json::to_string(&receipt)?,
                intent_id
            ],
        )?;
        let failed_event = insert_event_tx(
            &tx,
            &target.session_id,
            "custos.action.postcondition_failed",
            serde_json::json!({
                "action_id": CUSTOS_ACTION_RPR_01,
                "intent_id": intent_id,
                "lease_id": target.lease_id,
                "generation": target.generation,
                "status": ACTION_STATUS_POSTCONDITION_FAILED,
            }),
        )?;
        tx.commit()?;
        if let Err(error) = self.append_event_mirror(&failed_event) {
            tracing::warn!(%error, "failed to append CUSTOS postcondition failure mirror");
        }
        Err(CustosActionStoreError::PostconditionFailed)
    }

    /// Release one exact stale plan-task claim for `RPR-02`.
    ///
    /// The target must still match the stored claim (`status`, `attempts`,
    /// `started_at`), the session must be quiescent, no live agent/run/lease may
    /// still own the claim, and the claim must be older than
    /// [`STALE_TASK_CLAIM_SECS`]. Only then does the row return to `pending`.
    /// The task update, both events, and the idempotency receipt commit in one
    /// transaction. Attempts are intentionally not reset.
    pub fn release_stale_plan_task_for_custos_action(
        &self,
        request: &CustosTaskClaimReleaseRequest,
    ) -> Result<CustosTaskClaimReleaseOutcome, CustosActionStoreError> {
        request
            .target
            .validate()
            .map_err(|reason| CustosActionStoreError::TargetMismatch { reason })?;
        let target_hash = request
            .target
            .target_hash()
            .map_err(|error| CustosActionStoreError::Internal(anyhow!(error)))?;
        if request.target_hash != target_hash {
            return Err(CustosActionStoreError::TargetMismatch {
                reason: "target hash does not match the supplied claim target".into(),
            });
        }
        let now = OffsetDateTime::from_unix_timestamp(request.now_unix)
            .map_err(|error| CustosActionStoreError::Internal(anyhow!(error)))?;
        let now_text = format_time(now)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        if let Some(stored) = load_custos_receipt_tx(&tx, &request.intent_id)? {
            let same = stored.receipt.action_id == CUSTOS_ACTION_RPR_02
                && stored.receipt.target_hash == target_hash
                && stored.receipt.session_id == request.target.session_id
                && stored.receipt.target_ref.as_deref() == Some(request.target.task_id.as_str());
            if !same {
                return Err(CustosActionStoreError::Replayed);
            }
            tx.commit()?;
            return Ok(CustosTaskClaimReleaseOutcome::Replayed {
                receipt: stored.receipt,
            });
        }

        let status: Option<String> = tx
            .query_row(
                "SELECT status FROM sessions WHERE id = ?1",
                params![request.target.session_id],
                |row| row.get(0),
            )
            .optional()?;
        match status.as_deref() {
            None => {
                return Err(CustosActionStoreError::SessionUnavailable(
                    "session not found".into(),
                ));
            }
            Some("imported") => return Err(CustosActionStoreError::SessionImported),
            Some("idle" | "failed" | "cancelled" | "landed" | "interrupted" | "draft") => {}
            Some(other) => {
                return Err(CustosActionStoreError::TaskClaimLive {
                    reason: format!("the session is {other:?}"),
                });
            }
        }

        let row: Option<(String, i64, u32, Option<String>, String)> = tx
            .query_row(
                "SELECT status, plan_seq, attempts, started_at, updated_at
                 FROM plan_tasks
                 WHERE session_id = ?1 AND plan_seq = ?2 AND task_id = ?3",
                params![
                    request.target.session_id,
                    request.target.plan_seq as i64,
                    request.target.task_id
                ],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get::<_, i64>(2)?.max(0) as u32,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((row_status, row_plan_seq, row_attempts, row_started_at, row_updated_at)) = row
        else {
            return Err(CustosActionStoreError::TaskClaimMissing);
        };
        if row_plan_seq.max(0) as u64 != request.target.plan_seq
            || row_status != request.target.status
            || row_attempts != request.target.attempts
            || row_started_at != request.target.started_at
        {
            return Err(CustosActionStoreError::TargetMismatch {
                reason: "the stored plan-task claim differs from the target".into(),
            });
        }
        if !matches!(row_status.as_str(), "running" | "claimed") {
            return Err(CustosActionStoreError::TaskClaimMissing);
        }

        let live_agent: bool = tx
            .query_row(
                "SELECT 1 FROM agents
                 WHERE session_id = ?1 AND task_id = ?2
                   AND status IN ('running', 'waiting_input', 'active')
                 LIMIT 1",
                params![request.target.session_id, request.target.task_id],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if live_agent {
            return Err(CustosActionStoreError::TaskClaimLive {
                reason: "an active agent still owns the task".into(),
            });
        }
        let live_run: bool = tx
            .query_row(
                "SELECT 1 FROM session_runs
                 WHERE session_id = ?1 AND task_id = ?2 AND status = 'running'
                 LIMIT 1",
                params![request.target.session_id, request.target.task_id],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if live_run {
            return Err(CustosActionStoreError::TaskClaimLive {
                reason: "a running session run still owns the task".into(),
            });
        }

        {
            let mut stmt = tx.prepare(
                "SELECT owner_instance FROM runtime_leases
                 WHERE session_id = ?1 AND released_at IS NULL",
            )?;
            let owners = stmt
                .query_map(params![request.target.session_id], |row| {
                    row.get::<_, String>(0)
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for owner in owners {
                let Some(pid) = owner_instance_pid(&owner) else {
                    return Err(CustosActionStoreError::TaskClaimLive {
                        reason: "a runtime lease owner has no verifiable pid".into(),
                    });
                };
                if process_alive(pid) {
                    return Err(CustosActionStoreError::TaskClaimLive {
                        reason: format!("runtime lease owner pid {pid} is still alive"),
                    });
                }
            }
        }

        let reference = row_started_at.as_deref().unwrap_or(&row_updated_at);
        let reference =
            parse_lease_time(reference).ok_or_else(|| CustosActionStoreError::TargetMismatch {
                reason: "the stored claim time is not RFC3339".into(),
            })?;
        let age_secs = (now - reference).whole_seconds().max(0);
        if age_secs < STALE_TASK_CLAIM_SECS {
            return Err(CustosActionStoreError::TaskClaimNotStale {
                age_secs,
                required_secs: STALE_TASK_CLAIM_SECS,
            });
        }

        let changed = tx.execute(
            "UPDATE plan_tasks
             SET status = 'pending', finished_at = NULL,
                 last_error = 'stale claim released by custos.action:RPR-02',
                 next_attempt_at = NULL, updated_at = ?1
             WHERE session_id = ?2 AND plan_seq = ?3 AND task_id = ?4
               AND status = ?5 AND attempts = ?6
               AND COALESCE(started_at, '') = ?7",
            params![
                now_text,
                request.target.session_id,
                request.target.plan_seq as i64,
                request.target.task_id,
                request.target.status,
                request.target.attempts as i64,
                request.target.started_at.clone().unwrap_or_default(),
            ],
        )?;
        if changed != 1 {
            return Err(CustosActionStoreError::TargetMismatch {
                reason: "the plan-task claim changed before the scoped update".into(),
            });
        }
        let task = tx.query_row(
            "SELECT session_id, project_id, plan_seq, task_id, department, title, priority,
                    status, deps, write_scope, attempts, enqueued_at, started_at, finished_at,
                    last_error, next_attempt_at
             FROM plan_tasks WHERE session_id = ?1 AND plan_seq = ?2 AND task_id = ?3",
            params![
                request.target.session_id,
                request.target.plan_seq as i64,
                request.target.task_id
            ],
            map_scheduled_task,
        )?;
        let retried_event = insert_event_tx(
            &tx,
            &request.target.session_id,
            "plan_task.retried",
            serde_json::json!({
                "task_id": request.target.task_id,
                "task_status": "pending",
                "retry_reason": "custos.action:RPR-02",
                "claim_age_secs": age_secs,
            }),
        )?;
        let receipt = CustosActionReceipt::new_plan_task(
            &request.target,
            &target_hash,
            &request.intent_id,
            ACTION_STATUS_APPLIED,
            TASK_POSTCONDITION_PENDING,
            request.now_unix,
        );
        let applied_event = insert_event_tx(
            &tx,
            &request.target.session_id,
            "custos.action.applied",
            serde_json::json!({
                "action_id": CUSTOS_ACTION_RPR_02,
                "intent_id": request.intent_id,
                "intent_hash": request.intent_hash,
                "target_hash": target_hash,
                "plan_seq": request.target.plan_seq,
                "task_id": request.target.task_id,
                "status": receipt.status,
                "postcondition": TASK_POSTCONDITION_PENDING,
                "claim_age_secs": age_secs,
            }),
        )?;
        tx.execute(
            "INSERT INTO custos_action_receipts
             (intent_id, action_id, target_hash, session_id, status, result_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                request.intent_id,
                CUSTOS_ACTION_RPR_02,
                receipt.target_hash,
                receipt.session_id,
                receipt.status,
                serde_json::to_string(&receipt)?,
                now_text
            ],
        )?;
        tx.commit()?;
        let events = vec![retried_event, applied_event];
        for event in &events {
            if let Err(error) = self.append_event_mirror(event) {
                tracing::warn!(%error, "failed to append CUSTOS claim release event mirror");
            }
        }
        Ok(CustosTaskClaimReleaseOutcome::Applied {
            task: Box::new(task),
            events,
            receipt,
        })
    }

    /// Read one stored action receipt (test/diagnostic surface).
    pub fn custos_action_receipt(&self, intent_id: &str) -> Result<Option<CustosActionReceipt>> {
        let conn = self.lock()?;
        let row = conn
            .query_row(
                "SELECT result_json FROM custos_action_receipts WHERE intent_id = ?1",
                params![intent_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        row.map(|raw| serde_json::from_str::<CustosActionReceipt>(&raw))
            .transpose()
            .map_err(Into::into)
    }

    /// Record one already-applied scoped action (`RPR-06`/`RPR-07`). The
    /// caller has validated the exact target and performed the side effect.
    /// The event and idempotency receipt commit together; replay returns the
    /// stored receipt without appending a second event.
    pub fn record_custos_scoped_action(
        &self,
        request: &CustosScopedActionRequest,
    ) -> Result<CustosSessionActionOutcome, CustosActionStoreError> {
        if !matches!(
            request.action_id.as_str(),
            vp_protocol::custos::CUSTOS_ACTION_RPR_03
                | vp_protocol::custos::CUSTOS_ACTION_RPR_05
                | vp_protocol::custos::CUSTOS_ACTION_RPR_06
                | vp_protocol::custos::CUSTOS_ACTION_RPR_07
                | vp_protocol::custos::CUSTOS_ACTION_CTN_03
                | vp_protocol::custos::CUSTOS_ACTION_CTN_04
                | vp_protocol::custos::CUSTOS_ACTION_CTN_05
                | vp_protocol::custos::CUSTOS_ACTION_CTN_07
        ) {
            return Err(CustosActionStoreError::Internal(anyhow!(
                "unsupported CUSTOS scoped action {}",
                request.action_id
            )));
        }
        if !matches!(
            request.status.as_str(),
            ACTION_STATUS_APPLIED | ACTION_STATUS_POSTCONDITION_FAILED
        ) {
            return Err(CustosActionStoreError::Internal(anyhow!(
                "invalid CUSTOS scoped action status {}",
                request.status
            )));
        }
        let expected_kind = match request.action_id.as_str() {
            vp_protocol::custos::CUSTOS_ACTION_RPR_03 => "session_run",
            vp_protocol::custos::CUSTOS_ACTION_RPR_05 => "plan_task_retry",
            vp_protocol::custos::CUSTOS_ACTION_RPR_06 => "session",
            vp_protocol::custos::CUSTOS_ACTION_RPR_07
            | vp_protocol::custos::CUSTOS_ACTION_CTN_03 => "supervised_process",
            vp_protocol::custos::CUSTOS_ACTION_CTN_07 => "gui_lease",
            vp_protocol::custos::CUSTOS_ACTION_CTN_04 => "worktree_quarantine",
            vp_protocol::custos::CUSTOS_ACTION_CTN_05 => "merge_entry_quarantine",
            _ => {
                return Err(CustosActionStoreError::Internal(anyhow!(
                    "unsupported CUSTOS scoped action {}",
                    request.action_id
                )));
            }
        };
        if request.target_kind != expected_kind || request.target_ref.is_none() {
            return Err(CustosActionStoreError::TargetMismatch {
                reason: "target kind/reference does not match the action".into(),
            });
        }
        if request.postcondition.is_empty()
            || request.postcondition.len() > 64
            || request.postcondition.chars().any(char::is_control)
        {
            return Err(CustosActionStoreError::Internal(anyhow!(
                "invalid CUSTOS scoped action postcondition"
            )));
        }
        if request.target_hash.len() != 64
            || !request
                .target_hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(CustosActionStoreError::TargetMismatch {
                reason: "target hash is not lowercase SHA-256 hex".into(),
            });
        }
        let now = OffsetDateTime::from_unix_timestamp(request.now_unix)
            .map_err(|error| CustosActionStoreError::Internal(anyhow!(error)))?;
        let now_text = format_time(now)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        if let Some(stored) = load_custos_receipt_tx(&tx, &request.intent_id)? {
            let same = stored.receipt.action_id == request.action_id
                && stored.receipt.target_hash == request.target_hash
                && stored.receipt.session_id == request.session_id
                && stored.receipt.target_kind.as_deref() == Some(request.target_kind.as_str())
                && stored.receipt.target_ref == request.target_ref;
            if !same {
                return Err(CustosActionStoreError::Replayed);
            }
            tx.commit()?;
            return Ok(CustosSessionActionOutcome::Replayed {
                receipt: stored.receipt,
            });
        }

        let status: Option<String> = tx
            .query_row(
                "SELECT status FROM sessions WHERE id = ?1",
                params![request.session_id],
                |row| row.get(0),
            )
            .optional()?;
        match status.as_deref() {
            None => {
                return Err(CustosActionStoreError::SessionUnavailable(
                    "session not found".into(),
                ));
            }
            Some("imported") => return Err(CustosActionStoreError::SessionImported),
            Some(_) => {}
        }

        let mut receipt = CustosActionReceipt::new_scoped(
            &request.session_id,
            &request.target_kind,
            request.target_ref.as_deref(),
            &request.action_id,
            &request.target_hash,
            &request.intent_id,
            &request.status,
            &request.postcondition,
            request.now_unix,
        );
        let event_kind = if request.status == ACTION_STATUS_POSTCONDITION_FAILED {
            receipt.mark_postcondition_failed(request.now_unix);
            "custos.action.postcondition_failed"
        } else {
            "custos.action.applied"
        };
        let event = insert_event_tx(
            &tx,
            &request.session_id,
            event_kind,
            serde_json::json!({
                "action_id": request.action_id,
                "intent_id": request.intent_id,
                "intent_hash": request.intent_hash,
                "target_hash": request.target_hash,
                "target_kind": request.target_kind,
                "target_ref": request.target_ref,
                "session_id": request.session_id,
                "status": receipt.status,
                "postcondition": request.postcondition,
                "session_status": status,
            }),
        )?;
        tx.execute(
            "INSERT INTO custos_action_receipts
             (intent_id, action_id, target_hash, session_id, status, result_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                request.intent_id,
                request.action_id,
                receipt.target_hash,
                receipt.session_id,
                receipt.status,
                serde_json::to_string(&receipt)?,
                now_text
            ],
        )?;
        tx.commit()?;
        if let Err(error) = self.append_event_mirror(&event) {
            tracing::warn!(%error, "failed to append CUSTOS scoped action event mirror");
        }
        Ok(CustosSessionActionOutcome::Applied { receipt, event })
    }

    /// Record one cooperative session containment action (`CTN-01`/`CTN-02`).
    /// The event and idempotency receipt commit together. Replay returns the
    /// stored receipt without appending a second event; a different target for
    /// the same intent id fails closed.
    pub fn record_custos_session_action(
        &self,
        request: &CustosSessionActionRequest,
    ) -> Result<CustosSessionActionOutcome, CustosActionStoreError> {
        if !matches!(
            request.action_id.as_str(),
            CUSTOS_ACTION_CTN_01 | CUSTOS_ACTION_CTN_02 | vp_protocol::custos::CUSTOS_ACTION_RPR_04
        ) {
            return Err(CustosActionStoreError::Internal(anyhow!(
                "unsupported CUSTOS session action {}",
                request.action_id
            )));
        }
        let valid_status = match request.action_id.as_str() {
            CUSTOS_ACTION_CTN_01 | CUSTOS_ACTION_CTN_02 => {
                matches!(
                    request.status.as_str(),
                    ACTION_STATUS_REQUESTED | ACTION_STATUS_APPLIED
                )
            }
            _ => matches!(
                request.status.as_str(),
                ACTION_STATUS_APPLIED | ACTION_STATUS_POSTCONDITION_FAILED
            ),
        };
        if !valid_status {
            return Err(CustosActionStoreError::Internal(anyhow!(
                "invalid CUSTOS session action status {}",
                request.status
            )));
        }
        if request.postcondition.is_empty()
            || request.postcondition.len() > 64
            || request.postcondition.chars().any(char::is_control)
        {
            return Err(CustosActionStoreError::Internal(anyhow!(
                "invalid CUSTOS session action postcondition"
            )));
        }
        request
            .target
            .validate()
            .map_err(|reason| CustosActionStoreError::TargetMismatch { reason })?;
        let expected_hash = request
            .target
            .target_hash_for_action(&request.action_id)
            .map_err(|error| CustosActionStoreError::Internal(anyhow!(error)))?;
        if request.target_hash != expected_hash {
            return Err(CustosActionStoreError::TargetMismatch {
                reason: "target hash does not match the supplied session target".into(),
            });
        }
        let now = OffsetDateTime::from_unix_timestamp(request.now_unix)
            .map_err(|error| CustosActionStoreError::Internal(anyhow!(error)))?;
        let now_text = format_time(now)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        if let Some(stored) = load_custos_receipt_tx(&tx, &request.intent_id)? {
            let same = stored.receipt.action_id == request.action_id
                && stored.receipt.target_hash == request.target_hash
                && stored.receipt.session_id == request.target.session_id;
            if !same {
                return Err(CustosActionStoreError::Replayed);
            }
            tx.commit()?;
            return Ok(CustosSessionActionOutcome::Replayed {
                receipt: stored.receipt,
            });
        }

        let status: Option<String> = tx
            .query_row(
                "SELECT status FROM sessions WHERE id = ?1",
                params![request.target.session_id],
                |row| row.get(0),
            )
            .optional()?;
        match status.as_deref() {
            None => {
                return Err(CustosActionStoreError::SessionUnavailable(
                    "session not found".into(),
                ));
            }
            Some("imported") => return Err(CustosActionStoreError::SessionImported),
            Some(_) => {}
        }

        let mut receipt = CustosActionReceipt::new_session(
            &request.target,
            &request.action_id,
            &request.target_hash,
            &request.intent_id,
            &request.status,
            &request.postcondition,
            request.now_unix,
        );
        let event_kind = if request.status == ACTION_STATUS_POSTCONDITION_FAILED {
            receipt.mark_postcondition_failed(request.now_unix);
            "custos.action.postcondition_failed"
        } else {
            "custos.action.applied"
        };
        let event = insert_event_tx(
            &tx,
            &request.target.session_id,
            event_kind,
            serde_json::json!({
                "action_id": request.action_id,
                "intent_id": request.intent_id,
                "intent_hash": request.intent_hash,
                "target_hash": request.target_hash,
                "session_id": request.target.session_id,
                "status": receipt.status,
                "postcondition": request.postcondition,
                "session_status": status,
            }),
        )?;
        tx.execute(
            "INSERT INTO custos_action_receipts
             (intent_id, action_id, target_hash, session_id, status, result_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                request.intent_id,
                request.action_id,
                receipt.target_hash,
                receipt.session_id,
                receipt.status,
                serde_json::to_string(&receipt)?,
                now_text
            ],
        )?;
        tx.commit()?;
        if let Err(error) = self.append_event_mirror(&event) {
            tracing::warn!(%error, "failed to append CUSTOS session action event mirror");
        }
        Ok(CustosSessionActionOutcome::Applied { receipt, event })
    }
}

#[cfg(test)]
mod custos_action_tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Store, String) {
        let data = tempfile::TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(data.path().to_str().unwrap(), Some("custos action"))
            .unwrap();
        let session = store.create_session(&project.id, "custos action").unwrap();
        (data, store, session.id)
    }

    fn dead_pid() -> u32 {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }

    fn expired_lease(
        store: &Store,
        session_id: &str,
        lease_key: &str,
        owner_instance: &str,
    ) -> RuntimeLease {
        store
            .acquire_runtime_lease_at(
                lease_key,
                &format!("{owner_instance}:nonce"),
                owner_instance,
                "session",
                Some(session_id),
                0,
                OffsetDateTime::now_utc() - time::Duration::seconds(120),
            )
            .unwrap()
            .lease
    }

    fn target(lease: &RuntimeLease) -> RuntimeLeaseTarget {
        RuntimeLeaseTarget {
            lease_id: lease.lease_key.clone(),
            session_id: lease.session_id.clone().unwrap(),
            daemon_id: lease.owner_instance.clone(),
            generation: lease.fencing_token,
        }
    }

    fn request(target: RuntimeLeaseTarget, intent_id: &str) -> CustosActionReclaimRequest {
        CustosActionReclaimRequest {
            target,
            action_id: CUSTOS_ACTION_RPR_01.into(),
            intent_id: intent_id.into(),
            intent_hash: "22".repeat(32),
            current_daemon_id: "acting-instance:1".into(),
            now_unix: OffsetDateTime::now_utc().unix_timestamp(),
        }
    }

    #[test]
    fn scoped_reclaim_updates_only_the_target_and_replays_idempotently() {
        let (_data, store, session_id) = fixture();
        let owner = format!("foreign-instance:{}", dead_pid());
        let lease = expired_lease(&store, &session_id, "session:s1", &owner);
        let other = expired_lease(&store, &session_id, "session:s2", &owner);
        let request = request(target(&lease), &"11".repeat(16));

        let outcome = store
            .reclaim_runtime_lease_for_custos_action(&request)
            .unwrap();
        let CustosActionReclaimOutcome::Applied {
            lease: released,
            events,
            receipt,
        } = outcome
        else {
            panic!("expected applied");
        };
        assert_eq!(released.lease_key, "session:s1");
        assert!(released.released_at.is_some());
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, "session.lease.released");
        assert_eq!(events[1].kind, "custos.action.applied");
        assert!(receipt.is_applied());
        assert_eq!(receipt.generation, lease.fencing_token);

        let stored = store
            .custos_action_receipt(&request.intent_id)
            .unwrap()
            .expect("receipt");
        assert_eq!(stored.target_hash, receipt.target_hash);
        assert!(store.runtime_lease_owner("session:s1").unwrap().is_none());
        let untouched = store
            .runtime_lease_owner("session:s2")
            .unwrap()
            .expect("other");
        assert_eq!(untouched.fencing_token, other.fencing_token);
        assert!(untouched.released_at.is_none());

        let events_before = store.latest_session_seq(&session_id).unwrap();
        let replay = store
            .reclaim_runtime_lease_for_custos_action(&request)
            .unwrap();
        let CustosActionReclaimOutcome::Replayed { receipt: replayed } = replay else {
            panic!("expected replay");
        };
        assert_eq!(replayed.intent_id, request.intent_id);
        assert_eq!(
            store.latest_session_seq(&session_id).unwrap(),
            events_before,
            "replay must not append events"
        );

        let mut different = request.clone();
        different.target.generation = different.target.generation.saturating_add(1);
        assert!(matches!(
            store.reclaim_runtime_lease_for_custos_action(&different),
            Err(CustosActionStoreError::Replayed)
        ));
    }

    #[test]
    fn live_missing_mismatch_current_daemon_and_imported_fail_typed() {
        let (_data, store, session_id) = fixture();
        let owner = format!("foreign-instance:{}", dead_pid());
        let live = store
            .acquire_runtime_lease(
                "session:live",
                &format!("{owner}:nonce"),
                &owner,
                "session",
                Some(&session_id),
                60,
            )
            .unwrap()
            .lease;
        assert!(matches!(
            store.reclaim_runtime_lease_for_custos_action(&request(target(&live), "11")),
            Err(CustosActionStoreError::TargetLive { .. })
        ));

        let missing = RuntimeLeaseTarget {
            lease_id: "session:missing".into(),
            session_id: session_id.clone(),
            daemon_id: owner.clone(),
            generation: 1,
        };
        assert!(matches!(
            store.reclaim_runtime_lease_for_custos_action(&request(missing, "12")),
            Err(CustosActionStoreError::TargetMissing)
        ));

        let lease = expired_lease(&store, &session_id, "session:mismatch", &owner);
        let mut wrong = target(&lease);
        wrong.generation = wrong.generation.saturating_add(1);
        assert!(matches!(
            store.reclaim_runtime_lease_for_custos_action(&request(wrong, "13")),
            Err(CustosActionStoreError::TargetMismatch { .. })
        ));

        let lease = expired_lease(&store, &session_id, "session:own", &owner);
        let mut own = request(target(&lease), "14");
        own.current_daemon_id = owner.clone();
        assert!(matches!(
            store.reclaim_runtime_lease_for_custos_action(&own),
            Err(CustosActionStoreError::TargetLive { .. })
        ));

        store
            .update_session_status(&session_id, "imported")
            .unwrap();
        let lease = expired_lease(&store, &session_id, "session:imported", &owner);
        assert!(matches!(
            store.reclaim_runtime_lease_for_custos_action(&request(target(&lease), "15")),
            Err(CustosActionStoreError::SessionImported)
        ));
    }

    #[test]
    fn alive_owner_pid_is_never_reclaimed() {
        let (_data, store, session_id) = fixture();
        let owner = format!("foreign-instance:{}", std::process::id());
        let lease = expired_lease(&store, &session_id, "session:alive", &owner);
        let error = store
            .reclaim_runtime_lease_for_custos_action(&request(target(&lease), "16"))
            .unwrap_err();
        assert!(matches!(error, CustosActionStoreError::TargetLive { .. }));
        assert!(
            store
                .runtime_lease_owner("session:alive")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn postcondition_failure_is_recorded_and_fails_closed() {
        let (_data, store, session_id) = fixture();
        let owner = format!("foreign-instance:{}", dead_pid());
        let lease = expired_lease(&store, &session_id, "session:post", &owner);
        let target = target(&lease);
        let request = request(target.clone(), &"11".repeat(16));
        store
            .reclaim_runtime_lease_for_custos_action(&request)
            .unwrap();
        {
            let conn = store.lock().unwrap();
            conn.execute(
                "UPDATE runtime_leases
                 SET released_at = NULL, expires_at = '2999-01-01T00:00:00Z'
                 WHERE lease_key = ?1 AND fencing_token = ?2",
                params![target.lease_id, target.generation as i64],
            )
            .unwrap();
        }
        assert!(matches!(
            store.finalize_custos_reclaim_postcondition(
                &request.intent_id,
                &target,
                OffsetDateTime::now_utc().unix_timestamp(),
            ),
            Err(CustosActionStoreError::PostconditionFailed)
        ));
        let stored = store
            .custos_action_receipt(&request.intent_id)
            .unwrap()
            .expect("receipt");
        assert_eq!(stored.status, ACTION_STATUS_POSTCONDITION_FAILED);
        assert!(stored.failed_at_unix.is_some());
        let events = store.list_events(&session_id, 0, 100).unwrap();
        assert!(
            events
                .iter()
                .any(|event| event.kind == "custos.action.postcondition_failed")
        );
    }

    fn session_target(session_id: &str) -> SessionTarget {
        SessionTarget {
            session_id: session_id.to_string(),
            expected_status: Some("running".into()),
        }
    }

    fn session_request(
        target: SessionTarget,
        action_id: &str,
        intent_id: &str,
        target_hash: &str,
        status: &str,
    ) -> CustosSessionActionRequest {
        CustosSessionActionRequest {
            target,
            action_id: action_id.into(),
            intent_id: intent_id.into(),
            intent_hash: "22".repeat(32),
            target_hash: target_hash.into(),
            status: status.into(),
            postcondition: "pause_requested".into(),
            now_unix: OffsetDateTime::now_utc().unix_timestamp(),
        }
    }

    #[test]
    fn session_action_records_event_receipt_and_replays_idempotently() {
        let (_data, store, session_id) = fixture();
        let target = session_target(&session_id);
        let target_hash = target.target_hash_for_action(CUSTOS_ACTION_CTN_01).unwrap();
        let request = session_request(
            target.clone(),
            CUSTOS_ACTION_CTN_01,
            &"41".repeat(16),
            &target_hash,
            ACTION_STATUS_REQUESTED,
        );
        let CustosSessionActionOutcome::Applied { receipt, event } =
            store.record_custos_session_action(&request).unwrap()
        else {
            panic!("expected applied");
        };
        assert_eq!(receipt.action_id, CUSTOS_ACTION_CTN_01);
        assert_eq!(receipt.status, ACTION_STATUS_REQUESTED);
        assert_eq!(receipt.postcondition.as_deref(), Some("pause_requested"));
        assert!(receipt.lease_id.is_empty());
        assert_eq!(receipt.generation, 0);
        assert_eq!(event.kind, "custos.action.applied");
        assert_eq!(event.payload["postcondition"], "pause_requested");
        assert_eq!(event.payload["action_id"], CUSTOS_ACTION_CTN_01);

        let seq = store.latest_session_seq(&session_id).unwrap();
        let CustosSessionActionOutcome::Replayed { receipt: replayed } =
            store.record_custos_session_action(&request).unwrap()
        else {
            panic!("expected replay");
        };
        assert_eq!(replayed.intent_id, request.intent_id);
        assert_eq!(store.latest_session_seq(&session_id).unwrap(), seq);

        let changed = target.target_hash_for_action(CUSTOS_ACTION_CTN_02).unwrap();
        let mut conflict = request;
        conflict.action_id = CUSTOS_ACTION_CTN_02.into();
        conflict.target_hash = changed;
        assert!(matches!(
            store.record_custos_session_action(&conflict),
            Err(CustosActionStoreError::Replayed)
        ));
    }

    fn insert_claim(
        store: &Store,
        session_id: &str,
        plan_seq: u64,
        task_id: &str,
        status: &str,
        attempts: u32,
        started_at: &str,
    ) -> PlanTaskClaimTarget {
        let project_id = store
            .get_session(session_id)
            .unwrap()
            .expect("session")
            .project_id;
        let updated_at = started_at;
        {
            let conn = store.lock().unwrap();
            conn.execute(
                "INSERT INTO plan_tasks
                 (session_id, plan_seq, task_id, project_id, department, title, priority,
                  status, deps, write_scope, attempts, enqueued_at, started_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 'impl', ?3, 0, ?5, '[]', '[]', ?6, ?7, ?8, ?9)",
                params![
                    session_id,
                    plan_seq as i64,
                    task_id,
                    project_id,
                    status,
                    attempts as i64,
                    started_at,
                    started_at,
                    updated_at
                ],
            )
            .unwrap();
        }
        PlanTaskClaimTarget {
            session_id: session_id.to_string(),
            plan_seq,
            task_id: task_id.to_string(),
            status: status.to_string(),
            attempts,
            started_at: Some(started_at.to_string()),
        }
    }

    fn claim_request(
        target: PlanTaskClaimTarget,
        intent_id: &str,
    ) -> CustosTaskClaimReleaseRequest {
        CustosTaskClaimReleaseRequest {
            target_hash: target.target_hash().unwrap(),
            target,
            intent_id: intent_id.into(),
            intent_hash: "22".repeat(32),
            now_unix: OffsetDateTime::now_utc().unix_timestamp(),
        }
    }

    #[test]
    fn stale_claim_release_is_exact_idempotent_and_keeps_attempts() {
        let (_data, store, session_id) = fixture();
        let started = (OffsetDateTime::now_utc()
            - time::Duration::seconds(STALE_TASK_CLAIM_SECS + 60))
        .format(&Rfc3339)
        .unwrap();
        let target = insert_claim(&store, &session_id, 1, "T1", "running", 1, &started);
        let request = claim_request(target.clone(), &"61".repeat(16));

        let CustosTaskClaimReleaseOutcome::Applied {
            task,
            events,
            receipt,
        } = store
            .release_stale_plan_task_for_custos_action(&request)
            .unwrap()
        else {
            panic!("expected applied");
        };
        assert_eq!(task.status, "pending");
        assert_eq!(task.attempts, 1);
        assert_eq!(
            task.last_error.as_deref(),
            Some("stale claim released by custos.action:RPR-02")
        );
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, "plan_task.retried");
        assert_eq!(events[1].kind, "custos.action.applied");
        assert!(receipt.is_applied());
        assert_eq!(receipt.action_id, CUSTOS_ACTION_RPR_02);
        assert_eq!(receipt.target_ref.as_deref(), Some("T1"));
        assert_eq!(
            receipt.postcondition.as_deref(),
            Some(TASK_POSTCONDITION_PENDING)
        );

        let seq = store.latest_session_seq(&session_id).unwrap();
        let CustosTaskClaimReleaseOutcome::Replayed { receipt: replayed } = store
            .release_stale_plan_task_for_custos_action(&request)
            .unwrap()
        else {
            panic!("expected replay");
        };
        assert_eq!(replayed.intent_id, request.intent_id);
        assert_eq!(store.latest_session_seq(&session_id).unwrap(), seq);

        let mut conflict = request.clone();
        conflict.target.task_id = "T2".into();
        conflict.target_hash = conflict.target.target_hash().unwrap();
        assert!(matches!(
            store.release_stale_plan_task_for_custos_action(&conflict),
            Err(CustosActionStoreError::Replayed)
        ));
    }

    #[test]
    fn fresh_live_and_mismatched_claims_fail_closed() {
        let (_data, store, session_id) = fixture();
        let fresh = OffsetDateTime::now_utc().format(&Rfc3339).unwrap();
        let target = insert_claim(&store, &session_id, 1, "T1", "running", 1, &fresh);
        assert!(matches!(
            store.release_stale_plan_task_for_custos_action(&claim_request(
                target.clone(),
                &"62".repeat(16)
            )),
            Err(CustosActionStoreError::TaskClaimNotStale { .. })
        ));

        let mut wrong = target.clone();
        wrong.attempts = 2;
        assert!(matches!(
            store
                .release_stale_plan_task_for_custos_action(&claim_request(wrong, &"63".repeat(16))),
            Err(CustosActionStoreError::TargetMismatch { .. })
        ));

        let started = (OffsetDateTime::now_utc()
            - time::Duration::seconds(STALE_TASK_CLAIM_SECS + 60))
        .format(&Rfc3339)
        .unwrap();
        let target = insert_claim(&store, &session_id, 1, "T2", "running", 1, &started);
        store.update_session_status(&session_id, "running").unwrap();
        assert!(matches!(
            store.release_stale_plan_task_for_custos_action(&claim_request(
                target,
                &"64".repeat(16)
            )),
            Err(CustosActionStoreError::TaskClaimLive { .. })
        ));
        store.update_session_status(&session_id, "idle").unwrap();

        let target = insert_claim(&store, &session_id, 1, "T3", "running", 1, &started);
        store
            .acquire_runtime_lease(
                "session:live-claim",
                "foreign:1:nonce",
                &format!("foreign:{}", std::process::id()),
                "session",
                Some(&session_id),
                60,
            )
            .unwrap();
        assert!(matches!(
            store.release_stale_plan_task_for_custos_action(&claim_request(
                target,
                &"65".repeat(16)
            )),
            Err(CustosActionStoreError::TaskClaimLive { .. })
        ));
    }

    fn scoped_request(
        session_id: &str,
        target_kind: &str,
        target_ref: Option<&str>,
        action_id: &str,
        intent_id: &str,
        postcondition: &str,
    ) -> CustosScopedActionRequest {
        CustosScopedActionRequest {
            session_id: session_id.to_string(),
            target_kind: target_kind.to_string(),
            target_ref: target_ref.map(str::to_string),
            action_id: action_id.to_string(),
            intent_id: intent_id.to_string(),
            intent_hash: "22".repeat(32),
            target_hash: "33".repeat(32),
            status: ACTION_STATUS_APPLIED.to_string(),
            postcondition: postcondition.to_string(),
            now_unix: OffsetDateTime::now_utc().unix_timestamp(),
        }
    }

    #[test]
    fn scoped_action_records_receipt_event_and_replays_without_a_second_event() {
        let (_data, store, session_id) = fixture();
        let request = scoped_request(
            &session_id,
            "session",
            Some(&session_id),
            vp_protocol::custos::CUSTOS_ACTION_RPR_06,
            &"71".repeat(16),
            "scratch_cleaned",
        );
        let CustosSessionActionOutcome::Applied { receipt, event } =
            store.record_custos_scoped_action(&request).unwrap()
        else {
            panic!("expected applied");
        };
        assert_eq!(receipt.action_id, vp_protocol::custos::CUSTOS_ACTION_RPR_06);
        assert_eq!(receipt.target_kind.as_deref(), Some("session"));
        assert_eq!(event.kind, "custos.action.applied");
        let seq = store.latest_session_seq(&session_id).unwrap();
        let CustosSessionActionOutcome::Replayed { receipt: replayed } =
            store.record_custos_scoped_action(&request).unwrap()
        else {
            panic!("expected replay");
        };
        assert_eq!(replayed.intent_id, request.intent_id);
        assert_eq!(store.latest_session_seq(&session_id).unwrap(), seq);

        let process = scoped_request(
            &session_id,
            "supervised_process",
            Some("proc-1"),
            vp_protocol::custos::CUSTOS_ACTION_RPR_07,
            &"72".repeat(16),
            "restart_scheduled",
        );
        let CustosSessionActionOutcome::Applied { receipt, .. } =
            store.record_custos_scoped_action(&process).unwrap()
        else {
            panic!("expected applied");
        };
        assert_eq!(receipt.target_ref.as_deref(), Some("proc-1"));

        for (kind, reference, action_id, postcondition, intent) in [
            (
                "session_run",
                "run-1",
                vp_protocol::custos::CUSTOS_ACTION_RPR_03,
                "run_resumed",
                "73".repeat(16),
            ),
            (
                "plan_task_retry",
                "T1",
                vp_protocol::custos::CUSTOS_ACTION_RPR_05,
                "task_retry_queued",
                "74".repeat(16),
            ),
        ] {
            let request = scoped_request(
                &session_id,
                kind,
                Some(reference),
                action_id,
                intent.as_str(),
                postcondition,
            );
            let CustosSessionActionOutcome::Applied { receipt, .. } =
                store.record_custos_scoped_action(&request).unwrap()
            else {
                panic!("expected applied");
            };
            assert_eq!(receipt.target_kind.as_deref(), Some(kind));
            assert_eq!(receipt.target_ref.as_deref(), Some(reference));
        }

        let mut mismatch = process;
        mismatch.target_ref = Some("proc-2".into());
        assert!(matches!(
            store.record_custos_scoped_action(&mismatch),
            Err(CustosActionStoreError::Replayed)
        ));
    }

    #[test]
    fn session_action_rejects_imported_missing_and_bad_targets() {
        let (_data, store, session_id) = fixture();
        let target = session_target(&session_id);
        let target_hash = target.target_hash_for_action(CUSTOS_ACTION_CTN_01).unwrap();
        let mut bad_hash = session_request(
            target.clone(),
            CUSTOS_ACTION_CTN_01,
            &"51".repeat(16),
            &"33".repeat(32),
            ACTION_STATUS_REQUESTED,
        );
        assert!(matches!(
            store.record_custos_session_action(&bad_hash),
            Err(CustosActionStoreError::TargetMismatch { .. })
        ));

        bad_hash.target_hash = target_hash.clone();
        bad_hash.action_id = CUSTOS_ACTION_RPR_01.into();
        assert!(matches!(
            store.record_custos_session_action(&bad_hash),
            Err(CustosActionStoreError::Internal(_))
        ));

        let missing = session_target("missing-session");
        let request = session_request(
            missing.clone(),
            CUSTOS_ACTION_CTN_01,
            &"52".repeat(16),
            &missing
                .target_hash_for_action(CUSTOS_ACTION_CTN_01)
                .unwrap(),
            ACTION_STATUS_REQUESTED,
        );
        assert!(matches!(
            store.record_custos_session_action(&request),
            Err(CustosActionStoreError::SessionUnavailable(_))
        ));

        store
            .update_session_status(&session_id, "imported")
            .unwrap();
        let request = session_request(
            target.clone(),
            CUSTOS_ACTION_CTN_01,
            &"53".repeat(16),
            &target_hash,
            ACTION_STATUS_REQUESTED,
        );
        assert!(matches!(
            store.record_custos_session_action(&request),
            Err(CustosActionStoreError::SessionImported)
        ));
    }
}

fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` performs only an existence/permission check and
    // does not send a signal.
    let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if result == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_identity_and_owner_ids_distinguish_processes() {
        let identity = DaemonIdentity {
            instance_id: "instance-a".into(),
            pid: 42,
            started_at: "2026-11-11T00:00:00Z".into(),
        };
        let owner = identity.owner_id("nonce");
        assert!(owner.starts_with("instance-a:"));
        assert!(owner.ends_with(":nonce"));
        assert_eq!(
            identity.process_instance(),
            format!("instance-a:{}", std::process::id())
        );
    }

    #[test]
    fn token_debug_is_redacted() {
        let token = RuntimeLeaseToken::generate();
        let debug = format!("{token:?}");
        assert_eq!(debug, "RuntimeLeaseToken(redacted)");
        assert!(!debug.contains(token.as_str()));
    }

    #[test]
    fn lease_state_is_derived_from_expiry_and_release() {
        let mut lease = RuntimeLease {
            lease_key: "session:s1".into(),
            owner_id: "daemon-a".into(),
            owner_instance: "instance:1".into(),
            kind: "session".into(),
            session_id: Some("s1".into()),
            fencing_token: 3,
            acquired_at: "2026-11-11T00:00:00Z".into(),
            heartbeat_at: "2026-11-11T00:00:00Z".into(),
            renewed_at: "2026-11-11T00:00:00Z".into(),
            expires_at: "2026-11-11T00:01:00Z".into(),
            released_at: None,
        };
        let now = OffsetDateTime::parse("2026-11-11T00:00:30Z", &Rfc3339).unwrap();
        assert_eq!(lease.state_at(now), RuntimeLeaseState::Live);
        let later = now + time::Duration::seconds(60);
        assert_eq!(lease.state_at(later), RuntimeLeaseState::Stale);
        lease.released_at = Some("2026-11-11T00:00:40Z".into());
        assert_eq!(lease.state_at(now), RuntimeLeaseState::Released);
    }

    #[test]
    fn malformed_expiry_fails_closed_as_stale() {
        let lease = RuntimeLease {
            lease_key: "session:s1".into(),
            owner_id: "daemon-a".into(),
            owner_instance: "instance:1".into(),
            kind: "session".into(),
            session_id: None,
            fencing_token: 1,
            acquired_at: "not-a-time".into(),
            heartbeat_at: "not-a-time".into(),
            renewed_at: String::new(),
            expires_at: "not-a-time".into(),
            released_at: None,
        };
        assert_eq!(
            lease.state_at(OffsetDateTime::now_utc()),
            RuntimeLeaseState::Stale
        );
    }
}
