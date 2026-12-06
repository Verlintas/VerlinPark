use super::*;

use vp_protocol::claim::Claim;

const CLAIM_COLUMNS: &str = "id, project_id, claim_key, statement, source_id, source_url, \
     quote, quote_sha256, confidence, status, published_at, retrieved_at, \
     last_verified_at, valid_until, supersedes, superseded_by, created_by, \
     created_at, updated_at";

fn map_claim(row: &rusqlite::Row<'_>) -> rusqlite::Result<Claim> {
    let supersedes_raw: String = row.get(14)?;
    Ok(Claim {
        id: row.get(0)?,
        project_id: row.get(1)?,
        key: row.get(2)?,
        statement: row.get(3)?,
        source_id: row.get(4)?,
        source_url: row.get(5)?,
        quote: row.get(6)?,
        quote_sha256: row.get(7)?,
        confidence: row.get(8)?,
        status: row.get(9)?,
        published_at: row.get(10)?,
        retrieved_at: row.get(11)?,
        last_verified_at: row.get(12)?,
        valid_until: row.get(13)?,
        supersedes: serde_json::from_str(&supersedes_raw).unwrap_or_default(),
        superseded_by: row.get(15)?,
        created_by: row.get(16)?,
        created_at: row.get(17)?,
        updated_at: row.get(18)?,
        stale: false,
        source_freshness_class: None,
        source_age_days: None,
        source_stale: None,
    })
}

fn get_claim_tx(tx: &rusqlite::Transaction<'_>, id: &str) -> Result<Option<Claim>> {
    let mut statement = tx.prepare(&format!("SELECT {CLAIM_COLUMNS} FROM claims WHERE id = ?1"))?;
    let mut rows = statement.query(params![id])?;
    Ok(rows.next()?.map(map_claim).transpose()?)
}

fn insert_claim_event(
    tx: &rusqlite::Transaction<'_>,
    claim: &Claim,
    kind: &str,
    payload: &serde_json::Value,
    created_at: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO claim_events (claim_id, project_id, kind, payload, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            claim.id,
            claim.project_id,
            kind,
            serde_json::to_string(payload)?,
            created_at
        ],
    )?;
    Ok(())
}

impl Store {
    pub fn insert_claim(&self, claim: &Claim, event: &serde_json::Value) -> Result<Claim> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO claims
             (id, project_id, claim_key, statement, source_id, source_url, quote,
              quote_sha256, confidence, status, published_at, retrieved_at,
              last_verified_at, valid_until, supersedes, superseded_by, created_by,
              created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                     ?15, ?16, ?17, ?18, ?19)",
            params![
                claim.id,
                claim.project_id,
                claim.key,
                claim.statement,
                claim.source_id,
                claim.source_url,
                claim.quote,
                claim.quote_sha256,
                claim.confidence,
                claim.status,
                claim.published_at,
                claim.retrieved_at,
                claim.last_verified_at,
                claim.valid_until,
                serde_json::to_string(&claim.supersedes)?,
                claim.superseded_by,
                claim.created_by,
                claim.created_at,
                claim.updated_at,
            ],
        )?;
        insert_claim_event(&tx, claim, "created", event, &claim.created_at)?;
        let stored = get_claim_tx(&tx, &claim.id)?
            .ok_or_else(|| anyhow!("claim disappeared after insert"))?;
        tx.commit()?;
        Ok(stored)
    }

    pub fn get_claim(&self, id: &str) -> Result<Option<Claim>> {
        let conn = self.lock()?;
        let mut statement =
            conn.prepare(&format!("SELECT {CLAIM_COLUMNS} FROM claims WHERE id = ?1"))?;
        let mut rows = statement.query(params![id])?;
        Ok(rows.next()?.map(map_claim).transpose()?)
    }

    /// All project claims, newest first. The engine filters and derives counts
    /// so stale/expiring semantics stay in one place. Projects hold explicit
    /// operator claims, not bulk-extracted rows.
    pub fn claim_rows(&self, project_id: &str) -> Result<Vec<Claim>> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(&format!(
            "SELECT {CLAIM_COLUMNS} FROM claims
             WHERE project_id = ?1
             ORDER BY updated_at DESC, id DESC"
        ))?;
        let rows = statement.query_map(params![project_id], map_claim)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn verify_claim(
        &self,
        id: &str,
        verified_at: &str,
        valid_until: Option<&str>,
        event: &serde_json::Value,
    ) -> Result<Option<Claim>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let Some(mut claim) = get_claim_tx(&tx, id)? else {
            return Ok(None);
        };
        claim.last_verified_at = Some(verified_at.to_string());
        if let Some(valid_until) = valid_until {
            claim.valid_until = Some(valid_until.to_string());
        }
        if claim.status == vp_protocol::claim::CLAIM_STATUS_STALE {
            claim.status = vp_protocol::claim::CLAIM_STATUS_ACTIVE.to_string();
        }
        claim.updated_at = verified_at.to_string();
        tx.execute(
            "UPDATE claims SET last_verified_at = ?1, valid_until = ?2, status = ?3,
                    updated_at = ?4 WHERE id = ?5",
            params![
                claim.last_verified_at,
                claim.valid_until,
                claim.status,
                claim.updated_at,
                claim.id
            ],
        )?;
        insert_claim_event(&tx, &claim, "verified", event, verified_at)?;
        tx.commit()?;
        Ok(Some(claim))
    }

    pub fn supersede_claim(
        &self,
        claim_id: &str,
        replacement_id: &str,
        now: &str,
        event: &serde_json::Value,
    ) -> Result<Option<(Claim, Claim)>> {
        if claim_id == replacement_id {
            anyhow::bail!("a claim cannot supersede itself");
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let Some(mut old) = get_claim_tx(&tx, claim_id)? else {
            return Ok(None);
        };
        let Some(mut replacement) = get_claim_tx(&tx, replacement_id)? else {
            return Ok(None);
        };
        if old.project_id != replacement.project_id {
            anyhow::bail!("claims belong to different projects");
        }
        if old.key != replacement.key {
            anyhow::bail!("a replacement claim must use the same key");
        }
        if old.status == vp_protocol::claim::CLAIM_STATUS_SUPERSEDED
            || old.status == vp_protocol::claim::CLAIM_STATUS_ARCHIVED
        {
            anyhow::bail!("only an active or stale claim can be superseded");
        }
        if replacement.status != vp_protocol::claim::CLAIM_STATUS_ACTIVE {
            anyhow::bail!("the replacement claim must be active");
        }
        old.status = vp_protocol::claim::CLAIM_STATUS_SUPERSEDED.to_string();
        old.superseded_by = Some(replacement.id.clone());
        old.updated_at = now.to_string();
        replacement.supersedes.push(old.id.clone());
        replacement.supersedes.sort();
        replacement.supersedes.dedup();
        replacement.updated_at = now.to_string();
        tx.execute(
            "UPDATE claims SET status = ?1, superseded_by = ?2, updated_at = ?3 WHERE id = ?4",
            params![old.status, old.superseded_by, old.updated_at, old.id],
        )?;
        tx.execute(
            "UPDATE claims SET supersedes = ?1, updated_at = ?2 WHERE id = ?3",
            params![
                serde_json::to_string(&replacement.supersedes)?,
                replacement.updated_at,
                replacement.id
            ],
        )?;
        insert_claim_event(&tx, &old, "superseded", event, now)?;
        insert_claim_event(&tx, &replacement, "supersedes", event, now)?;
        tx.commit()?;
        Ok(Some((old, replacement)))
    }

    pub fn archive_claim(
        &self,
        id: &str,
        now: &str,
        event: &serde_json::Value,
    ) -> Result<Option<Claim>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let Some(mut claim) = get_claim_tx(&tx, id)? else {
            return Ok(None);
        };
        if claim.status == vp_protocol::claim::CLAIM_STATUS_ARCHIVED {
            return Ok(Some(claim));
        }
        if claim.status == vp_protocol::claim::CLAIM_STATUS_SUPERSEDED {
            anyhow::bail!("a superseded claim cannot be archived");
        }
        claim.status = vp_protocol::claim::CLAIM_STATUS_ARCHIVED.to_string();
        claim.updated_at = now.to_string();
        tx.execute(
            "UPDATE claims SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![claim.status, claim.updated_at, claim.id],
        )?;
        insert_claim_event(&tx, &claim, "archived", event, now)?;
        tx.commit()?;
        Ok(Some(claim))
    }
}

impl Store {
    /// Bounded claim audit history, newest first. Payloads are metadata only.
    pub fn list_claim_events(
        &self,
        claim_id: &str,
        limit: u32,
    ) -> Result<(Vec<vp_protocol::claim::ClaimEvent>, bool)> {
        let limit = limit.clamp(1, 200) as usize;
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT id, claim_id, project_id, kind, payload, created_at
             FROM claim_events WHERE claim_id = ?1
             ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![claim_id, (limit + 1) as i64], |row| {
            let payload: String = row.get(4)?;
            let id: i64 = row.get(0)?;
            Ok(vp_protocol::claim::ClaimEvent {
                id: id.max(0) as u64,
                claim_id: row.get(1)?,
                project_id: row.get(2)?,
                kind: row.get(3)?,
                payload: serde_json::from_str(&payload).unwrap_or_default(),
                created_at: row.get(5)?,
            })
        })?;
        let mut events = rows.collect::<Result<Vec<_>, _>>()?;
        let truncated = events.len() > limit;
        events.truncate(limit);
        Ok((events, truncated))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn claim(id: &str, project_id: &str, key: &str) -> Claim {
        Claim {
            id: id.into(),
            project_id: project_id.into(),
            key: key.into(),
            statement: "statement".into(),
            source_id: None,
            source_url: Some("https://example.com".into()),
            quote: None,
            quote_sha256: None,
            confidence: "medium".into(),
            status: vp_protocol::claim::CLAIM_STATUS_ACTIVE.into(),
            published_at: None,
            retrieved_at: "2026-12-06T00:00:00Z".into(),
            last_verified_at: None,
            valid_until: None,
            supersedes: Vec::new(),
            superseded_by: None,
            created_by: "operator".into(),
            created_at: "2026-12-06T00:00:00Z".into(),
            updated_at: "2026-12-06T00:00:00Z".into(),
            stale: false,
            source_freshness_class: None,
            source_age_days: None,
            source_stale: None,
        }
    }

    #[test]
    fn claims_round_trip_and_supersede_transactionally() {
        let dir = TempDir::new().unwrap();
        let other_dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let project = store
            .add_project(dir.path().to_str().unwrap(), Some("claims"))
            .unwrap();
        let other = store
            .add_project(other_dir.path().to_str().unwrap(), Some("other"))
            .unwrap();
        let first = claim("claim-1", &project.id, "api.ttl");
        store.insert_claim(&first, &json!({"k": "v"})).unwrap();
        let replacement = claim("claim-2", &project.id, "api.ttl");
        store
            .insert_claim(&replacement, &json!({"k": "v"}))
            .unwrap();
        assert_eq!(store.claim_rows(&project.id).unwrap().len(), 2);
        assert_eq!(store.claim_rows(&other.id).unwrap().len(), 0);
        assert_eq!(
            store.get_claim("claim-1").unwrap().unwrap().status,
            "active"
        );

        let (old, new) = store
            .supersede_claim(
                "claim-1",
                "claim-2",
                "2026-12-07T00:00:00Z",
                &json!({"reason": "newer"}),
            )
            .unwrap()
            .unwrap();
        assert_eq!(old.status, "superseded");
        assert_eq!(old.superseded_by.as_deref(), Some("claim-2"));
        assert_eq!(new.supersedes, vec!["claim-1"]);
        assert_eq!(new.status, "active");
        assert!(
            store
                .supersede_claim("claim-1", "claim-2", "2026-12-07T00:00:00Z", &json!({}))
                .is_err()
        );
        assert_eq!(store.claim_rows(&project.id).unwrap().len(), 2);
    }

    #[test]
    fn verify_and_archive_are_idempotent_with_events() {
        let dir = TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let project = store
            .add_project(dir.path().to_str().unwrap(), Some("claims"))
            .unwrap();
        store
            .insert_claim(&claim("claim-1", &project.id, "api.ttl"), &json!({}))
            .unwrap();
        let verified = store
            .verify_claim(
                "claim-1",
                "2026-12-07T00:00:00Z",
                Some("2027-01-01T00:00:00Z"),
                &json!({"note": "checked"}),
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            verified.last_verified_at.as_deref(),
            Some("2026-12-07T00:00:00Z")
        );
        assert_eq!(
            verified.valid_until.as_deref(),
            Some("2027-01-01T00:00:00Z")
        );
        let archived = store
            .archive_claim("claim-1", "2026-12-08T00:00:00Z", &json!({}))
            .unwrap()
            .unwrap();
        assert_eq!(archived.status, "archived");
        let archived_again = store
            .archive_claim("claim-1", "2026-12-09T00:00:00Z", &json!({}))
            .unwrap()
            .unwrap();
        assert_eq!(archived_again.status, "archived");
        let (history, truncated) = store.list_claim_events("claim-1", 10).unwrap();
        assert!(!truncated);
        assert!(history.len() >= 3);
        assert_eq!(history[0].kind, "archived");
        assert!(history.iter().any(|event| event.kind == "verified"));
        let conn = store.lock().unwrap();
        let events: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM claim_events WHERE claim_id = 'claim-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(events >= 3, "created + verified + archived events");
    }
}
