use super::*;

#[derive(Debug, Clone)]
pub struct RemoteImportOperation {
    pub operation_id: String,
    pub project_id: String,
    pub session_id: String,
    pub imported_ref: Option<String>,
    pub branch: Option<String>,
    pub worktree: Option<String>,
    pub owner_id: String,
    pub lease_token: String,
    pub expires_at: String,
}

impl Store {
    pub fn begin_remote_import_operation(
        &self,
        operation_id: &str,
        project_id: &str,
        session_id: &str,
        owner_id: &str,
        ttl: std::time::Duration,
    ) -> Result<RemoteImportOperation> {
        let conn = self.lock()?;
        let now = now_rfc3339();
        let expires = (OffsetDateTime::now_utc()
            + time::Duration::seconds(ttl.as_secs().min(i64::MAX as u64) as i64))
        .format(&Rfc3339)?;
        let token = Uuid::now_v7().to_string();
        let changed = conn.execute(
            "INSERT INTO remote_import_operations
             (operation_id, project_id, session_id, owner_id, lease_token, expires_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
             ON CONFLICT(operation_id) DO UPDATE SET project_id = excluded.project_id,
             session_id = excluded.session_id, owner_id = excluded.owner_id,
             lease_token = excluded.lease_token, expires_at = excluded.expires_at,
             imported_ref = NULL, branch = NULL, worktree = NULL,
             created_at = excluded.created_at, updated_at = excluded.updated_at
             WHERE remote_import_operations.expires_at <= excluded.created_at",
            params![operation_id, project_id, session_id, owner_id, token, expires, now],
        )?;
        if changed == 0 {
            anyhow::bail!("remote import operation is already owned by a live lease");
        }
        Ok(RemoteImportOperation {
            operation_id: operation_id.to_string(),
            project_id: project_id.to_string(),
            session_id: session_id.to_string(),
            imported_ref: None,
            branch: None,
            worktree: None,
            owner_id: owner_id.to_string(),
            lease_token: token,
            expires_at: expires,
        })
    }

    pub fn update_remote_import_operation(
        &self,
        operation_id: &str,
        lease_token: &str,
        imported_ref: Option<&str>,
        branch: Option<&str>,
        worktree: Option<&str>,
    ) -> Result<bool> {
        let conn = self.lock()?;
        let now = now_rfc3339();
        Ok(conn.execute(
            "UPDATE remote_import_operations SET imported_ref = COALESCE(?1, imported_ref),
             branch = COALESCE(?2, branch), worktree = COALESCE(?3, worktree), updated_at = ?4
             WHERE operation_id = ?5 AND lease_token = ?6 AND expires_at > ?4",
            params![
                imported_ref,
                branch,
                worktree,
                now,
                operation_id,
                lease_token
            ],
        )? != 0)
    }

    pub fn release_remote_import_operation(
        &self,
        operation_id: &str,
        lease_token: &str,
    ) -> Result<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "DELETE FROM remote_import_operations WHERE operation_id = ?1 AND lease_token = ?2",
            params![operation_id, lease_token],
        )? != 0)
    }

    pub fn list_active_remote_import_operations(&self) -> Result<Vec<RemoteImportOperation>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT operation_id, project_id, session_id, imported_ref, branch, worktree,
                    owner_id, lease_token, expires_at
             FROM remote_import_operations WHERE expires_at > ?1",
        )?;
        let rows = stmt.query_map([now_rfc3339()], |row| {
            Ok(RemoteImportOperation {
                operation_id: row.get(0)?,
                project_id: row.get(1)?,
                session_id: row.get(2)?,
                imported_ref: row.get(3)?,
                branch: row.get(4)?,
                worktree: row.get(5)?,
                owner_id: row.get(6)?,
                lease_token: row.get(7)?,
                expires_at: row.get(8)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }
}
