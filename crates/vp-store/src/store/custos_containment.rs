//! Persistent CUSTOS containments: worktree/branch and merge-entry quarantine.
//!
//! These rows are active safety gates, not observations. Merge enqueue,
//! retry, and integration consult them before doing any Git work. Operators
//! clear a row explicitly after a health check.

use anyhow::{Result, bail};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde_json::json;
use uuid::Uuid;

use super::{Store, insert_event_tx};
use vp_protocol::custos::{
    CONTAINMENT_KIND_MERGE_ENTRY, CONTAINMENT_KIND_WORKTREE, CONTAINMENT_STATUS_ACTIVE,
    CustosContainment, CustosDaemonContainment, CustosProjectContainment,
};

const MAX_REASON_CHARS: usize = 512;
const MAX_TARGET_CHARS: usize = 512;

fn map_containment(row: &rusqlite::Row<'_>) -> rusqlite::Result<CustosContainment> {
    Ok(CustosContainment {
        id: row.get(0)?,
        project_id: row.get(1)?,
        session_id: row.get(2)?,
        kind: row.get(3)?,
        target: row.get(4)?,
        reason: row.get(5)?,
        status: row.get(6)?,
        intent_id: row.get(7)?,
        created_at: row.get(8)?,
        cleared_at: row.get(9)?,
    })
}

fn map_project_containment(row: &rusqlite::Row<'_>) -> rusqlite::Result<CustosProjectContainment> {
    Ok(CustosProjectContainment {
        project_id: row.get(0)?,
        mode: row.get(1)?,
        reason: row.get(2)?,
        status: row.get(3)?,
        intent_id: row.get(4)?,
        created_at: row.get(5)?,
        cleared_at: row.get(6)?,
    })
}

fn map_daemon_containment(row: &rusqlite::Row<'_>) -> rusqlite::Result<CustosDaemonContainment> {
    Ok(CustosDaemonContainment {
        scope: row.get(0)?,
        reason: row.get(1)?,
        status: row.get(2)?,
        intent_id: row.get(3)?,
        created_at: row.get(4)?,
        cleared_at: row.get(5)?,
    })
}

fn validate_containment(kind: &str, target: &str, reason: &str) -> Result<()> {
    if !matches!(
        kind,
        CONTAINMENT_KIND_WORKTREE | CONTAINMENT_KIND_MERGE_ENTRY
    ) {
        bail!("unsupported containment kind: {kind}");
    }
    if target.is_empty() || target.len() > MAX_TARGET_CHARS || target.chars().any(char::is_control)
    {
        bail!("containment target is empty, oversized, or contains control characters");
    }
    if reason.is_empty() || reason.len() > MAX_REASON_CHARS || reason.chars().any(char::is_control)
    {
        bail!("containment reason is empty, oversized, or contains control characters");
    }
    Ok(())
}

impl Store {
    /// Insert one active containment or return the existing active row.
    /// The insert and its session event commit together.
    #[allow(clippy::too_many_arguments)]
    pub fn set_custos_containment(
        &self,
        project_id: &str,
        session_id: &str,
        kind: &str,
        target: &str,
        reason: &str,
        intent_id: Option<&str>,
        now: &str,
    ) -> Result<CustosContainment> {
        validate_containment(kind, target, reason)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = active_containment_tx(&tx, project_id, kind, target)? {
            tx.commit()?;
            return Ok(existing);
        }
        let row = CustosContainment {
            id: Uuid::now_v7().to_string(),
            project_id: project_id.to_string(),
            session_id: session_id.to_string(),
            kind: kind.to_string(),
            target: target.to_string(),
            reason: reason.to_string(),
            status: CONTAINMENT_STATUS_ACTIVE.to_string(),
            intent_id: intent_id.map(str::to_string),
            created_at: now.to_string(),
            cleared_at: None,
        };
        tx.execute(
            "INSERT INTO custos_containments
             (id, project_id, session_id, kind, target, reason, status, intent_id,
              created_at, cleared_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL)",
            params![
                row.id,
                row.project_id,
                row.session_id,
                row.kind,
                row.target,
                row.reason,
                row.status,
                row.intent_id,
                row.created_at
            ],
        )?;
        let event = insert_event_tx(
            &tx,
            session_id,
            "custos.containment.applied",
            json!({
                "containment": row,
                "kind": kind,
                "target": target,
                "reason": reason,
            }),
        )?;
        tx.commit()?;
        if let Err(error) = self.append_event_mirror(&event) {
            tracing::warn!(%error, "failed to append CUSTOS containment event mirror");
        }
        Ok(row)
    }

    pub fn active_custos_containment(
        &self,
        project_id: &str,
        kind: &str,
        target: &str,
    ) -> Result<Option<CustosContainment>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, project_id, session_id, kind, target, reason, status, intent_id,
                    created_at, cleared_at
             FROM custos_containments
             WHERE project_id = ?1 AND kind = ?2 AND target = ?3 AND status = ?4",
            params![project_id, kind, target, CONTAINMENT_STATUS_ACTIVE],
            map_containment,
        )
        .optional()
        .map_err(Into::into)
    }

    /// First active containment that blocks this merge attempt. Worktree
    /// quarantine is keyed by the exact session/branch pair; merge-entry
    /// quarantine is keyed by the queue entry id.
    pub fn custos_merge_block(
        &self,
        project_id: &str,
        session_id: &str,
        branch: &str,
        entry_id: Option<&str>,
    ) -> Result<Option<CustosContainment>> {
        let worktree_target = format!("{session_id}:{branch}");
        if let Some(row) =
            self.active_custos_containment(project_id, CONTAINMENT_KIND_WORKTREE, &worktree_target)?
        {
            return Ok(Some(row));
        }
        if let Some(entry_id) = entry_id
            && let Some(row) =
                self.active_custos_containment(project_id, CONTAINMENT_KIND_MERGE_ENTRY, entry_id)?
        {
            return Ok(Some(row));
        }
        Ok(None)
    }

    pub fn list_custos_containments(
        &self,
        project_id: Option<&str>,
        active_only: bool,
        limit: u32,
    ) -> Result<Vec<CustosContainment>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT id, project_id, session_id, kind, target, reason, status, intent_id,
                    created_at, cleared_at
             FROM custos_containments
             WHERE (?1 IS NULL OR project_id = ?1)
               AND (?2 = 0 OR status = 'active')
             ORDER BY created_at DESC, id DESC
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![
                project_id,
                i64::from(active_only),
                i64::from(limit.clamp(1, 500))
            ],
            map_containment,
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Explicit operator clear. Unknown/cleared rows return `None`; a cleared
    /// row never blocks a later merge attempt.
    pub fn clear_custos_containment(
        &self,
        id: &str,
        now: &str,
        reason: &str,
    ) -> Result<Option<CustosContainment>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE custos_containments
             SET status = 'cleared', cleared_at = ?1, reason = ?2
             WHERE id = ?3 AND status = 'active'",
            params![now, reason, id],
        )?;
        if changed == 0 {
            tx.commit()?;
            return Ok(None);
        }
        let row = tx
            .query_row(
                "SELECT id, project_id, session_id, kind, target, reason, status, intent_id,
                        created_at, cleared_at
                 FROM custos_containments WHERE id = ?1",
                params![id],
                map_containment,
            )
            .optional()?;
        let Some(row) = row else {
            tx.commit()?;
            return Ok(None);
        };
        let event = insert_event_tx(
            &tx,
            &row.session_id,
            "custos.containment.cleared",
            json!({
                "containment": row,
                "reason": reason,
            }),
        )?;
        tx.commit()?;
        if let Err(error) = self.append_event_mirror(&event) {
            tracing::warn!(%error, "failed to append CUSTOS containment clear mirror");
        }
        Ok(Some(row))
    }
}

fn active_containment_tx(
    tx: &rusqlite::Transaction<'_>,
    project_id: &str,
    kind: &str,
    target: &str,
) -> Result<Option<CustosContainment>> {
    tx.query_row(
        "SELECT id, project_id, session_id, kind, target, reason, status, intent_id,
                created_at, cleared_at
         FROM custos_containments
         WHERE project_id = ?1 AND kind = ?2 AND target = ?3 AND status = ?4",
        params![project_id, kind, target, CONTAINMENT_STATUS_ACTIVE],
        map_containment,
    )
    .optional()
    .map_err(Into::into)
}

impl Store {
    /// Freeze new dispatch/admission for one project. Existing active rows are
    /// returned unchanged; the project must exist.
    pub fn set_custos_project_containment(
        &self,
        project_id: &str,
        reason: &str,
        intent_id: Option<&str>,
        now: &str,
    ) -> Result<CustosProjectContainment> {
        if reason.is_empty()
            || reason.len() > MAX_REASON_CHARS
            || reason.chars().any(char::is_control)
        {
            bail!("project containment reason is empty, oversized, or contains control characters");
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = tx
            .query_row(
                "SELECT project_id, mode, reason, status, intent_id, created_at, cleared_at
                 FROM custos_project_containments
                 WHERE project_id = ?1 AND status = ?2",
                params![project_id, CONTAINMENT_STATUS_ACTIVE],
                map_project_containment,
            )
            .optional()?
        {
            tx.commit()?;
            return Ok(existing);
        }
        if tx
            .query_row(
                "SELECT 1 FROM projects WHERE id = ?1",
                params![project_id],
                |_| Ok(true),
            )
            .optional()?
            .is_none()
        {
            bail!("project not found: {project_id}");
        }
        let row = CustosProjectContainment {
            project_id: project_id.to_string(),
            mode: vp_protocol::custos::PROJECT_CONTAINMENT_MODE_DISPATCH_FREEZE.to_string(),
            reason: reason.to_string(),
            status: CONTAINMENT_STATUS_ACTIVE.to_string(),
            intent_id: intent_id.map(str::to_string),
            created_at: now.to_string(),
            cleared_at: None,
        };
        tx.execute(
            "INSERT INTO custos_project_containments
             (id, project_id, mode, reason, status, intent_id, created_at, cleared_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)",
            params![
                Uuid::now_v7().to_string(),
                row.project_id,
                row.mode,
                row.reason,
                row.status,
                row.intent_id,
                row.created_at
            ],
        )?;
        tx.commit()?;
        Ok(row)
    }

    /// Enter project safe mode. An existing dispatch freeze is upgraded to the
    /// stricter safe-mode row in place; the project must exist.
    pub fn set_custos_project_safe_mode(
        &self,
        project_id: &str,
        reason: &str,
        intent_id: Option<&str>,
        now: &str,
    ) -> Result<CustosProjectContainment> {
        if reason.is_empty()
            || reason.len() > MAX_REASON_CHARS
            || reason.chars().any(char::is_control)
        {
            bail!("project safe-mode reason is empty, oversized, or contains control characters");
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(mut existing) = tx
            .query_row(
                "SELECT project_id, mode, reason, status, intent_id, created_at, cleared_at
                 FROM custos_project_containments
                 WHERE project_id = ?1 AND status = ?2",
                params![project_id, CONTAINMENT_STATUS_ACTIVE],
                map_project_containment,
            )
            .optional()?
        {
            existing.mode = vp_protocol::custos::PROJECT_CONTAINMENT_MODE_SAFE_MODE.to_string();
            existing.reason = reason.to_string();
            existing.intent_id = intent_id.map(str::to_string);
            tx.execute(
                "UPDATE custos_project_containments
                 SET mode = ?1, reason = ?2, intent_id = ?3
                 WHERE project_id = ?4 AND status = 'active'",
                params![
                    existing.mode,
                    existing.reason,
                    existing.intent_id,
                    project_id
                ],
            )?;
            tx.commit()?;
            return Ok(existing);
        }
        if tx
            .query_row(
                "SELECT 1 FROM projects WHERE id = ?1",
                params![project_id],
                |_| Ok(true),
            )
            .optional()?
            .is_none()
        {
            bail!("project not found: {project_id}");
        }
        let row = CustosProjectContainment {
            project_id: project_id.to_string(),
            mode: vp_protocol::custos::PROJECT_CONTAINMENT_MODE_SAFE_MODE.to_string(),
            reason: reason.to_string(),
            status: CONTAINMENT_STATUS_ACTIVE.to_string(),
            intent_id: intent_id.map(str::to_string),
            created_at: now.to_string(),
            cleared_at: None,
        };
        tx.execute(
            "INSERT INTO custos_project_containments
             (id, project_id, mode, reason, status, intent_id, created_at, cleared_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)",
            params![
                Uuid::now_v7().to_string(),
                row.project_id,
                row.mode,
                row.reason,
                row.status,
                row.intent_id,
                row.created_at
            ],
        )?;
        tx.commit()?;
        Ok(row)
    }

    pub fn active_custos_project_containment(
        &self,
        project_id: &str,
    ) -> Result<Option<CustosProjectContainment>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT project_id, mode, reason, status, intent_id, created_at, cleared_at
             FROM custos_project_containments
             WHERE project_id = ?1 AND status = ?2",
            params![project_id, CONTAINMENT_STATUS_ACTIVE],
            map_project_containment,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_custos_project_containments(
        &self,
        project_id: Option<&str>,
        active_only: bool,
        limit: u32,
    ) -> Result<Vec<CustosProjectContainment>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT project_id, mode, reason, status, intent_id, created_at, cleared_at
             FROM custos_project_containments
             WHERE (?1 IS NULL OR project_id = ?1)
               AND (?2 = 0 OR status = 'active')
             ORDER BY created_at DESC, project_id ASC
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![
                project_id,
                i64::from(active_only),
                i64::from(limit.clamp(1, 500))
            ],
            map_project_containment,
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn clear_custos_project_containment(
        &self,
        project_id: &str,
        now: &str,
        reason: &str,
    ) -> Result<Option<CustosProjectContainment>> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE custos_project_containments
             SET status = 'cleared', cleared_at = ?1, reason = ?2
             WHERE project_id = ?3 AND status = 'active'",
            params![now, reason, project_id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        Ok(Some(conn.query_row(
            "SELECT project_id, mode, reason, status, intent_id, created_at, cleared_at
             FROM custos_project_containments
             WHERE project_id = ?1
             ORDER BY created_at DESC, id DESC LIMIT 1",
            params![project_id],
            map_project_containment,
        )?))
    }
}

impl Store {
    pub fn set_custos_daemon_containment(
        &self,
        reason: &str,
        intent_id: Option<&str>,
        now: &str,
    ) -> Result<CustosDaemonContainment> {
        if reason.is_empty()
            || reason.len() > MAX_REASON_CHARS
            || reason.chars().any(char::is_control)
        {
            bail!("daemon containment reason is empty, oversized, or contains control characters");
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = tx
            .query_row(
                "SELECT scope, reason, status, intent_id, created_at, cleared_at
                 FROM custos_daemon_containments
                 WHERE status = ?1 LIMIT 1",
                params![CONTAINMENT_STATUS_ACTIVE],
                map_daemon_containment,
            )
            .optional()?
        {
            tx.commit()?;
            return Ok(existing);
        }
        let row = CustosDaemonContainment {
            scope: "daemon".to_string(),
            reason: reason.to_string(),
            status: CONTAINMENT_STATUS_ACTIVE.to_string(),
            intent_id: intent_id.map(str::to_string),
            created_at: now.to_string(),
            cleared_at: None,
        };
        tx.execute(
            "INSERT INTO custos_daemon_containments
             (id, scope, reason, status, intent_id, created_at, cleared_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
            params![
                Uuid::now_v7().to_string(),
                row.scope,
                row.reason,
                row.status,
                row.intent_id,
                row.created_at
            ],
        )?;
        tx.commit()?;
        Ok(row)
    }

    pub fn active_custos_daemon_containment(&self) -> Result<Option<CustosDaemonContainment>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT scope, reason, status, intent_id, created_at, cleared_at
             FROM custos_daemon_containments
             WHERE status = ?1 LIMIT 1",
            params![CONTAINMENT_STATUS_ACTIVE],
            map_daemon_containment,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_custos_daemon_containments(
        &self,
        active_only: bool,
        limit: u32,
    ) -> Result<Vec<CustosDaemonContainment>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT scope, reason, status, intent_id, created_at, cleared_at
             FROM custos_daemon_containments
             WHERE (?1 = 0 OR status = 'active')
             ORDER BY created_at DESC, id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(
            params![i64::from(active_only), i64::from(limit.clamp(1, 500))],
            map_daemon_containment,
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn clear_custos_daemon_containment(
        &self,
        now: &str,
        reason: &str,
    ) -> Result<Option<CustosDaemonContainment>> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE custos_daemon_containments
             SET status = 'cleared', cleared_at = ?1, reason = ?2
             WHERE status = 'active'",
            params![now, reason],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        Ok(Some(conn.query_row(
            "SELECT scope, reason, status, intent_id, created_at, cleared_at
             FROM custos_daemon_containments
             WHERE status = 'cleared'
             ORDER BY created_at DESC, id DESC LIMIT 1",
            [],
            map_daemon_containment,
        )?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;
    use vp_protocol::custos::CONTAINMENT_STATUS_CLEARED;

    #[test]
    fn containment_mirror_failure_writes_and_recovers_marker() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("containment mirror"))
            .unwrap();
        let session = store.create_session(&project.id, "mirror").unwrap();
        let now = vp_protocol::now_rfc3339();
        let mirror = data
            .path()
            .join("sessions")
            .join(&session.id)
            .join("events.jsonl");
        if mirror.is_file() {
            fs::remove_file(&mirror).unwrap();
        }
        fs::create_dir_all(mirror.parent().unwrap()).unwrap();
        fs::create_dir(&mirror).unwrap();
        let row = store
            .set_custos_containment(
                &project.id,
                &session.id,
                CONTAINMENT_KIND_WORKTREE,
                &format!("{}:branch", session.id),
                "test quarantine",
                Some("intent-mirror"),
                &now,
            )
            .unwrap();
        let marker = data
            .path()
            .join("sessions")
            .join(&session.id)
            .join("events.jsonl.error");
        assert!(
            marker.is_file(),
            "containment mirror failure must leave a doctor-visible marker"
        );
        assert!(
            fs::read_to_string(&marker)
                .unwrap()
                .contains("custos.containment.applied")
        );
        // SQLite remains authoritative and the containment is active.
        assert!(
            store
                .active_custos_containment(
                    &project.id,
                    CONTAINMENT_KIND_WORKTREE,
                    &format!("{}:branch", session.id)
                )
                .unwrap()
                .is_some()
        );
        // Once the mirror path is repaired, the next successful event append
        // clears the failure marker (log_status/doctor still compare content).
        fs::remove_dir(&mirror).unwrap();
        store
            .append_event(
                &session.id,
                "message.created",
                serde_json::json!({"ok": true}),
            )
            .unwrap();
        assert!(
            !marker.exists(),
            "marker must clear after a successful append"
        );
        let cleared = store
            .clear_custos_containment(&row.id, &now, "health check")
            .unwrap();
        assert!(cleared.is_some());
    }

    #[test]
    fn set_list_block_and_clear_are_exact() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        let store = Store::open(data.path()).unwrap();
        let project = store
            .add_project(repo.path().to_str().unwrap(), Some("containment"))
            .unwrap();
        let session = store.create_session(&project.id, "containment").unwrap();
        let branch = "verlinpark/sessions/test".to_string();
        let now = vp_protocol::now_rfc3339();
        let row = store
            .set_custos_containment(
                &project.id,
                &session.id,
                CONTAINMENT_KIND_WORKTREE,
                &format!("{}:{branch}", session.id),
                "test quarantine",
                Some("intent-1"),
                &now,
            )
            .unwrap();
        assert_eq!(row.status, CONTAINMENT_STATUS_ACTIVE);
        let again = store
            .set_custos_containment(
                &project.id,
                &session.id,
                CONTAINMENT_KIND_WORKTREE,
                &format!("{}:{branch}", session.id),
                "duplicate",
                None,
                &now,
            )
            .unwrap();
        assert_eq!(again.id, row.id);
        let block = store
            .custos_merge_block(&project.id, &session.id, &branch, None)
            .unwrap()
            .expect("block");
        assert_eq!(block.id, row.id);
        assert_eq!(
            store
                .list_custos_containments(Some(&project.id), true, 10)
                .unwrap()
                .len(),
            1
        );
        assert!(
            store
                .clear_custos_containment(&row.id, &now, "health check")
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .custos_merge_block(&project.id, &session.id, &branch, None)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .list_custos_containments(Some(&project.id), false, 10)
                .unwrap()[0]
                .status,
            CONTAINMENT_STATUS_CLEARED
        );

        let block = store
            .set_custos_project_containment(&project.id, "dispatch freeze", Some("intent-2"), &now)
            .unwrap();
        assert_eq!(block.status, CONTAINMENT_STATUS_ACTIVE);
        assert!(
            store
                .active_custos_project_containment(&project.id)
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .clear_custos_project_containment(&project.id, &now, "health check")
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .active_custos_project_containment(&project.id)
                .unwrap()
                .is_none()
        );

        let daemon = store
            .set_custos_daemon_containment("daemon safe mode", Some("intent-3"), &now)
            .unwrap();
        assert_eq!(daemon.status, CONTAINMENT_STATUS_ACTIVE);
        assert!(store.active_custos_daemon_containment().unwrap().is_some());
        assert!(
            store
                .clear_custos_daemon_containment(&now, "health check")
                .unwrap()
                .is_some()
        );
        assert!(store.active_custos_daemon_containment().unwrap().is_none());
    }
}
