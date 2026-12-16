//! Additive schema for the scoped CUSTOS action bridge.
//!
//! Kept in its own module so the main ordered schema unit stays below the
//! structural governance bound. `Store::open` is still the only entry point
//! that creates tables.

use anyhow::Result;
use rusqlite::Connection;

pub(super) fn ensure_custos_action_schema(conn: &Connection) -> Result<()> {
    // `intent_id` is the unique idempotency key. A same-payload retry returns
    // the stored receipt; a different payload conflicts. Rows are operational
    // state, not a session projection.
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS custos_action_receipts (
            intent_id    TEXT PRIMARY KEY,
            action_id    TEXT NOT NULL,
            target_hash  TEXT NOT NULL,
            session_id   TEXT NOT NULL,
            status       TEXT NOT NULL,
            result_json  TEXT NOT NULL,
            created_at   TEXT NOT NULL
        );",
    )?;
    super::ensure_column(
        conn,
        "custos_action_receipts",
        "project_id",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    super::ensure_column(
        conn,
        "custos_action_receipts",
        "scope",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_custos_action_receipts_status
            ON custos_action_receipts(status, created_at);
        CREATE INDEX IF NOT EXISTS idx_custos_action_receipts_project
            ON custos_action_receipts(project_id, created_at);
        CREATE TABLE IF NOT EXISTS custos_receipt_tombstones (
            intent_id      TEXT PRIMARY KEY,
            erased_at      TEXT NOT NULL,
            reason         TEXT NOT NULL,
            content_sha256 TEXT NOT NULL,
            mirrored       INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_custos_receipt_tombstones_pending
            ON custos_receipt_tombstones(mirrored);
        CREATE TABLE IF NOT EXISTS custos_imported_receipt_bundles (
            bundle_sha256  TEXT PRIMARY KEY,
            imported_at    TEXT NOT NULL,
            exported_at_unix INTEGER NOT NULL,
            receipts       INTEGER NOT NULL,
            tombstones     INTEGER NOT NULL,
            payload_json   TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS custos_action_reservations (
            intent_id     TEXT PRIMARY KEY,
            action_id     TEXT NOT NULL,
            target_hash   TEXT NOT NULL,
            intent_hash   TEXT NOT NULL,
            created_at_unix INTEGER NOT NULL
        );",
    )?;
    Ok(())
}
