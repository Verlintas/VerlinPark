//! Small runtime/operations tables created before the main schema batch.

use super::*;

pub(super) fn ensure_runtime_tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS remote_import_operations (
            operation_id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            imported_ref TEXT,
            branch TEXT,
            worktree TEXT,
            owner_id TEXT NOT NULL,
            lease_token TEXT NOT NULL,
            expires_at TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_remote_import_operations_expiry
            ON remote_import_operations(expires_at);
        CREATE TABLE IF NOT EXISTS merge_drain_claims (
            entry_id TEXT PRIMARY KEY REFERENCES merge_queue(id) ON DELETE CASCADE,
            attempt INTEGER NOT NULL,
            owner_id TEXT NOT NULL,
            lease_token TEXT NOT NULL,
            expires_at TEXT NOT NULL,
            acquired_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS store_meta (
            key   TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        "#,
    )?;
    Ok(())
}
