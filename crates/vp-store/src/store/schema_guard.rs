use anyhow::Result;
use rusqlite::Connection;
use std::sync::{Mutex, MutexGuard, OnceLock};

static SCHEMA_OPEN_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// Process-local lock for the WAL negotiation + schema migration window.
/// SQLite still serializes independent processes through busy_timeout and
/// BEGIN IMMEDIATE; this avoids same-process WAL-mode upgrade races.
pub(super) fn lock_schema_open() -> MutexGuard<'static, ()> {
    SCHEMA_OPEN_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// On-disk schema generation.
///
/// Version history:
/// - v1: the original monolithic additive schema (all tables/columns created by
///   `CREATE TABLE IF NOT EXISTS` plus per-open `ensure_column` calls). Databases
///   created before the 2026-12 storage hardening report `user_version = 1`.
/// - v2: the transactional migration ledger (`schema_migrations`) and the
///   hardened open path (busy timeout before PRAGMAs, DDL/migrations inside one
///   `BEGIN IMMEDIATE` transaction, explicit 0600 database/mirror permissions).
///   Every additive migration is idempotent and is applied inside the
///   transaction on open, so an old v0/v1 database upgrades in place without
///   dropping data.
///
/// Future schema changes bump this constant and append an ordered ledger entry.
pub const STORE_SCHEMA_VERSION: i64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchemaMigration {
    pub version: i64,
    pub name: &'static str,
}

/// Ordered migration history. Version 2 is the first version that records its
/// own application in `schema_migrations`; opening an older database records
/// both v1 (implicit baseline) and v2 once the transactional convergence step
/// commits.
pub const SCHEMA_MIGRATIONS: &[SchemaMigration] = &[
    SchemaMigration {
        version: 1,
        name: "baseline_schema",
    },
    SchemaMigration {
        version: 2,
        name: "transactional_schema_migrations",
    },
    SchemaMigration {
        version: 3,
        name: "durable_remote_import_and_merge_drain_claims",
    },
];

/// Configure a freshly opened database connection and start the schema
/// transaction. ST-12: `busy_timeout` is installed before any PRAGMA that can
/// take a database lock; the downgrade guard runs before WAL/file changes.
pub fn prepare_connection(conn: &Connection, db_path: &std::path::Path) -> Result<i64> {
    // Opening may wait behind a checkpoint/backup or another process doing a
    // schema upgrade. Keep this finite and comfortably above normal migration
    // time; failures still propagate and migrations remain fail-closed.
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    let schema_version = check_downgrade(conn)?;
    // Validate configuration before any PRAGMA that can mutate SQLite state.
    // In particular, an invalid value must not leave WAL/SHM sidecars behind
    // after Store::open fails.
    let synchronous = std::env::var("VERLINPARK_SQLITE_SYNCHRONOUS")
        .unwrap_or_else(|_| "NORMAL".to_string())
        .to_ascii_uppercase();
    if !matches!(synchronous.as_str(), "NORMAL" | "FULL") {
        anyhow::bail!("VERLINPARK_SQLITE_SYNCHRONOUS must be NORMAL or FULL");
    }
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // NORMAL is the throughput default. Power-loss-sensitive deployments can
    // opt into FULL; unsupported values fail closed rather than being ignored.
    conn.pragma_update(None, "synchronous", synchronous.as_str())?;
    crate::paths::ensure_private_file(db_path)?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    Ok(schema_version)
}

/// Commit or roll back the schema migration transaction and enforce private
/// permissions on the database and its WAL/SHM sidecars.
pub fn complete_connection(
    conn: &Connection,
    db_path: &std::path::Path,
    result: Result<crate::store::lease::DaemonIdentity>,
) -> Result<crate::store::lease::DaemonIdentity> {
    let daemon_identity = match result {
        Ok(identity) => {
            conn.execute_batch("COMMIT")?;
            identity
        }
        Err(error) => {
            if let Err(rollback_error) = conn.execute_batch("ROLLBACK") {
                tracing::warn!(%rollback_error, "failed to roll back schema migration transaction");
            }
            return Err(error);
        }
    };
    for suffix in ["", "-wal", "-shm"] {
        let path = std::path::PathBuf::from(format!("{}{suffix}", db_path.display()));
        if path.exists()
            && let Err(error) = crate::paths::ensure_private_file(&path)
        {
            tracing::warn!(%error, path = %path.display(), "could not enforce private database permissions");
        }
    }
    Ok(daemon_identity)
}

pub fn ensure_migration_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version    INTEGER PRIMARY KEY,
            name       TEXT NOT NULL,
            applied_at TEXT NOT NULL
        );",
    )?;
    Ok(())
}

pub fn check_downgrade(conn: &Connection) -> Result<i64> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > STORE_SCHEMA_VERSION {
        anyhow::bail!(
            "database schema version {version} is newer than this build supports \
             ({STORE_SCHEMA_VERSION}); downgrade refused"
        );
    }
    let ledger_exists: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations'",
            [],
            |_| Ok(true),
        )
        .ok()
        .unwrap_or(false);
    if ledger_exists {
        let recorded: Option<i64> =
            conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })?;
        if let Some(recorded) = recorded
            && recorded > STORE_SCHEMA_VERSION
        {
            anyhow::bail!(
                "database schema migration ledger version {recorded} is newer than this build \
                 supports ({STORE_SCHEMA_VERSION}); downgrade refused"
            );
        }
    }
    Ok(version)
}

pub fn mark_current(conn: &Connection, current: i64) -> Result<()> {
    ensure_migration_table(conn)?;
    let applied_at = vp_protocol::now_rfc3339();
    for migration in SCHEMA_MIGRATIONS {
        if migration.version <= STORE_SCHEMA_VERSION {
            let already: bool = conn
                .query_row(
                    "SELECT 1 FROM schema_migrations WHERE version = ?1",
                    [migration.version],
                    |_| Ok(true),
                )
                .ok()
                .unwrap_or(false);
            if !already {
                conn.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at)
                     VALUES (?1, ?2, ?3)",
                    rusqlite::params![migration.version, migration.name, applied_at],
                )?;
            }
        }
    }
    if current < STORE_SCHEMA_VERSION {
        conn.pragma_update(None, "user_version", STORE_SCHEMA_VERSION)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_versions_fail_closed() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", STORE_SCHEMA_VERSION + 1)
            .unwrap();
        let error = check_downgrade(&conn).unwrap_err();
        assert!(error.to_string().contains("downgrade refused"), "{error}");
    }

    #[test]
    fn newer_migration_ledger_fails_closed() {
        let conn = Connection::open_in_memory().unwrap();
        ensure_migration_table(&conn).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations (version, name, applied_at)
             VALUES (?1, 'future', '2026-01-01T00:00:00Z')",
            [STORE_SCHEMA_VERSION + 1],
        )
        .unwrap();
        let error = check_downgrade(&conn).unwrap_err();
        assert!(error.to_string().contains("downgrade refused"), "{error}");
    }

    #[test]
    fn migration_history_is_ordered_and_reaches_current() {
        assert!(
            SCHEMA_MIGRATIONS
                .windows(2)
                .all(|pair| pair[0].version < pair[1].version)
        );
        assert_eq!(
            SCHEMA_MIGRATIONS.last().map(|migration| migration.version),
            Some(STORE_SCHEMA_VERSION)
        );
    }
}
