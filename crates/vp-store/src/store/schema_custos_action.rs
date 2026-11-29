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
        );
        CREATE INDEX IF NOT EXISTS idx_custos_action_receipts_status
            ON custos_action_receipts(status, created_at);",
    )?;
    Ok(())
}
