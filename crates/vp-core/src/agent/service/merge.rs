use super::*;

mod remote;
mod resolve;
mod retry;

impl AgentService {
    /// Persist a `running` status for the full duration of a merge service
    /// operation. Returns the exact prior status so callers can restore it on
    /// every exit path. Imported and landed sessions are rejected before any
    /// write.
    pub(super) async fn begin_persisted_operation_status(
        &self,
        session_id: &str,
        action: &str,
    ) -> Result<String> {
        let (session, _) = load_session_project(self.engine.store().clone(), session_id).await?;
        if session.status == "imported" {
            anyhow::bail!("imported sessions are read-only archives");
        }
        if session.status == "landed" {
            anyhow::bail!("session is already landed");
        }
        crate::ensure_session_quiescent(&session, action)?;
        // A never-run draft session returns to idle after a merge operation,
        // matching the historical resolve/retry behavior; every quiescent
        // terminal status is otherwise restored exactly.
        let previous = if session.status == "draft" {
            "idle".to_string()
        } else {
            session.status.clone()
        };
        self.engine
            .update_session_status(session_id, "running")
            .await?;
        Ok(previous)
    }

    pub(super) async fn restore_operation_status(&self, session_id: &str, previous: &str) {
        if let Err(error) = self
            .engine
            .update_session_status(session_id, previous)
            .await
        {
            tracing::error!(%error, session_id, previous, "failed to restore session status after merge operation");
            if let Err(emit_error) = self
                .engine
                .append_event(
                    session_id,
                    "session.status_restore_failed",
                    serde_json::json!({
                        "previous_status": previous,
                        "detail": format!("{error:#}"),
                    }),
                )
                .await
            {
                tracing::error!(%emit_error, session_id, "failed to emit session.status_restore_failed");
            }
        }
    }
}
