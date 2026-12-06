use anyhow::Result;
use rusqlite::Connection;

/// Additive project claim-ledger schema. Kept separate so `schema.rs` stays
/// under the module-governance limit.
pub(super) fn ensure_claim_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
CREATE TABLE IF NOT EXISTS claims (
    id               TEXT PRIMARY KEY,
    project_id       TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    claim_key        TEXT NOT NULL,
    statement        TEXT NOT NULL,
    source_id        TEXT,
    source_url       TEXT,
    quote            TEXT,
    quote_sha256     TEXT,
    confidence       TEXT NOT NULL DEFAULT 'medium',
    status           TEXT NOT NULL DEFAULT 'active',
    published_at     TEXT,
    retrieved_at     TEXT NOT NULL,
    last_verified_at TEXT,
    valid_until      TEXT,
    supersedes       TEXT NOT NULL DEFAULT '[]',
    superseded_by    TEXT,
    created_by       TEXT NOT NULL,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_claims_project_status
    ON claims(project_id, status, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_claims_project_key
    ON claims(project_id, claim_key);

CREATE TABLE IF NOT EXISTS claim_events (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    claim_id   TEXT NOT NULL,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL,
    payload    TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_claim_events_project
    ON claim_events(project_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_claim_events_claim
    ON claim_events(claim_id, id);
        "#,
    )?;
    Ok(())
}
