//! Additive schema for the CUSTOS containment registry.
//!
//! Kept in its own module so the main ordered schema unit stays below the
//! structural-governance bound. `Store::open` is the only entry point that
//! creates tables.

use anyhow::Result;
use rusqlite::Connection;

pub(super) fn ensure_custos_containment_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS custos_containments (
            id          TEXT PRIMARY KEY,
            project_id  TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            kind        TEXT NOT NULL,
            target      TEXT NOT NULL,
            reason      TEXT NOT NULL,
            status      TEXT NOT NULL,
            intent_id   TEXT,
            created_at  TEXT NOT NULL,
            cleared_at  TEXT
        );
        CREATE UNIQUE INDEX IF NOT EXISTS idx_custos_containments_active
            ON custos_containments(project_id, kind, target)
            WHERE status = 'active';
        CREATE INDEX IF NOT EXISTS idx_custos_containments_project
            ON custos_containments(project_id, status, created_at);

        CREATE TABLE IF NOT EXISTS custos_project_containments (
            id          TEXT PRIMARY KEY,
            project_id  TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            mode        TEXT NOT NULL DEFAULT 'dispatch_freeze',
            reason      TEXT NOT NULL,
            status      TEXT NOT NULL,
            intent_id   TEXT,
            created_at  TEXT NOT NULL,
            cleared_at  TEXT
        );
        CREATE UNIQUE INDEX IF NOT EXISTS idx_custos_project_containments_active
            ON custos_project_containments(project_id)
            WHERE status = 'active';
        CREATE INDEX IF NOT EXISTS idx_custos_project_containments_project
            ON custos_project_containments(project_id, status, created_at);

        CREATE TABLE IF NOT EXISTS custos_daemon_containments (
            id          TEXT PRIMARY KEY,
            scope       TEXT NOT NULL DEFAULT 'daemon',
            reason      TEXT NOT NULL,
            status      TEXT NOT NULL,
            intent_id   TEXT,
            created_at  TEXT NOT NULL,
            cleared_at  TEXT
        );
        CREATE UNIQUE INDEX IF NOT EXISTS idx_custos_daemon_containments_active
            ON custos_daemon_containments(status)
            WHERE status = 'active';",
    )?;
    super::ensure_column(
        conn,
        "custos_project_containments",
        "mode",
        "TEXT NOT NULL DEFAULT 'dispatch_freeze'",
    )?;
    Ok(())
}
