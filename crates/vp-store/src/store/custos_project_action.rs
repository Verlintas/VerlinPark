//! Project-scoped CUSTOS action receipts (dispatch freeze).
//!
//! The containment row lives in `custos_containment`; this module only records
//! the idempotency receipt, which has no session id and emits no session event.

use anyhow::{Result, anyhow, bail};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use time::OffsetDateTime;

use super::CustosActionStoreError;
use super::Store;
use super::lease::{format_time, load_custos_receipt_tx};
use vp_protocol::custos::{
    ACTION_STATUS_APPLIED, ACTION_STATUS_POSTCONDITION_FAILED, ACTION_STATUS_REQUESTED,
    CustosActionReceipt,
};

/// One project-scoped CUSTOS action (dispatch freeze). It has no session and
/// records only an idempotency receipt, not a session event.
#[derive(Debug, Clone)]
pub struct CustosProjectActionRequest {
    pub project_id: String,
    pub action_id: String,
    pub intent_id: String,
    pub intent_hash: String,
    pub target_hash: String,
    pub status: String,
    pub postcondition: String,
    pub now_unix: i64,
}

#[derive(Debug, Clone)]
pub struct CustosProjectActionOutcome {
    pub receipt: CustosActionReceipt,
    pub replayed: bool,
}

#[derive(Debug, Clone)]
pub struct CustosDaemonActionRequest {
    pub action_id: String,
    pub intent_id: String,
    pub intent_hash: String,
    pub target_hash: String,
    pub status: String,
    pub postcondition: String,
    pub now_unix: i64,
}

impl Store {
    /// Record one project-scoped dispatch-freeze action (`CTN-06`). The
    /// containment row is written separately; this method is the idempotency
    /// receipt only.
    pub fn record_custos_project_action(
        &self,
        request: &CustosProjectActionRequest,
    ) -> Result<CustosProjectActionOutcome, CustosActionStoreError> {
        if !matches!(
            request.action_id.as_str(),
            vp_protocol::custos::CUSTOS_ACTION_CTN_06 | vp_protocol::custos::CUSTOS_ACTION_REC_03
        ) {
            return Err(CustosActionStoreError::Internal(anyhow!(
                "unsupported CUSTOS project action {}",
                request.action_id
            )));
        }
        if !matches!(
            request.status.as_str(),
            ACTION_STATUS_APPLIED | ACTION_STATUS_POSTCONDITION_FAILED
        ) {
            return Err(CustosActionStoreError::Internal(anyhow!(
                "invalid CUSTOS project action status {}",
                request.status
            )));
        }
        if request.target_hash.len() != 64
            || !request
                .target_hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(CustosActionStoreError::TargetMismatch {
                reason: "target hash is not lowercase SHA-256 hex".into(),
            });
        }
        let now = OffsetDateTime::from_unix_timestamp(request.now_unix)
            .map_err(|error| CustosActionStoreError::Internal(anyhow!(error)))?;
        let now_text = format_time(now)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(stored) = load_custos_receipt_tx(&tx, &request.intent_id)? {
            let same = stored.receipt.action_id == request.action_id
                && stored.receipt.target_hash == request.target_hash
                && stored.receipt.session_id.is_empty()
                && stored.receipt.target_kind.as_deref() == Some("project_dispatch")
                && stored.receipt.target_ref.as_deref() == Some(request.project_id.as_str());
            if !same {
                return Err(CustosActionStoreError::Replayed);
            }
            tx.commit()?;
            return Ok(CustosProjectActionOutcome {
                receipt: stored.receipt,
                replayed: true,
            });
        }
        if tx
            .query_row(
                "SELECT 1 FROM projects WHERE id = ?1",
                params![request.project_id],
                |_| Ok(true),
            )
            .optional()?
            .is_none()
        {
            return Err(CustosActionStoreError::SessionUnavailable(
                "project not found".into(),
            ));
        }
        let mut receipt = CustosActionReceipt::new_scoped(
            "",
            "project_dispatch",
            Some(&request.project_id),
            &request.action_id,
            &request.target_hash,
            &request.intent_id,
            &request.status,
            &request.postcondition,
            request.now_unix,
        );
        if request.status == ACTION_STATUS_POSTCONDITION_FAILED {
            receipt.mark_postcondition_failed(request.now_unix);
        }
        tx.execute(
            "INSERT INTO custos_action_receipts
         (intent_id, action_id, target_hash, session_id, status, result_json, created_at)
         VALUES (?1, ?2, ?3, '', ?4, ?5, ?6)",
            params![
                request.intent_id,
                request.action_id,
                receipt.target_hash,
                receipt.status,
                serde_json::to_string(&receipt)?,
                now_text
            ],
        )?;
        tx.commit()?;
        Ok(CustosProjectActionOutcome {
            receipt,
            replayed: false,
        })
    }

    /// Record one daemon-scoped safe-mode action (`REC-03`). The global
    /// containment row is written separately; this is the idempotency receipt.
    pub fn record_custos_daemon_action(
        &self,
        request: &CustosDaemonActionRequest,
    ) -> Result<CustosProjectActionOutcome, CustosActionStoreError> {
        if !matches!(
            request.action_id.as_str(),
            vp_protocol::custos::CUSTOS_ACTION_REC_03 | vp_protocol::custos::CUSTOS_ACTION_REC_04
        ) {
            return Err(CustosActionStoreError::Internal(anyhow!(
                "unsupported CUSTOS daemon action {}",
                request.action_id
            )));
        }
        let status_allowed = matches!(
            request.status.as_str(),
            ACTION_STATUS_APPLIED | ACTION_STATUS_POSTCONDITION_FAILED
        ) || (request.action_id == vp_protocol::custos::CUSTOS_ACTION_REC_04
            && request.status == ACTION_STATUS_REQUESTED);
        if !status_allowed {
            return Err(CustosActionStoreError::Internal(anyhow!(
                "invalid CUSTOS daemon action status {}",
                request.status
            )));
        }
        if request.target_hash.len() != 64
            || !request
                .target_hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(CustosActionStoreError::TargetMismatch {
                reason: "target hash is not lowercase SHA-256 hex".into(),
            });
        }
        let now = OffsetDateTime::from_unix_timestamp(request.now_unix)
            .map_err(|error| CustosActionStoreError::Internal(anyhow!(error)))?;
        let now_text = format_time(now)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(stored) = load_custos_receipt_tx(&tx, &request.intent_id)? {
            let same = stored.receipt.action_id == request.action_id
                && stored.receipt.target_hash == request.target_hash
                && stored.receipt.session_id.is_empty()
                && stored.receipt.target_kind.as_deref() == Some("daemon")
                && stored.receipt.target_ref.as_deref() == Some("daemon");
            if !same {
                return Err(CustosActionStoreError::Replayed);
            }
            tx.commit()?;
            return Ok(CustosProjectActionOutcome {
                receipt: stored.receipt,
                replayed: true,
            });
        }
        let mut receipt = CustosActionReceipt::new_scoped(
            "",
            "daemon",
            Some("daemon"),
            &request.action_id,
            &request.target_hash,
            &request.intent_id,
            &request.status,
            &request.postcondition,
            request.now_unix,
        );
        if request.status == ACTION_STATUS_POSTCONDITION_FAILED {
            receipt.mark_postcondition_failed(request.now_unix);
        }
        tx.execute(
            "INSERT INTO custos_action_receipts
         (intent_id, action_id, target_hash, session_id, status, result_json, created_at)
         VALUES (?1, ?2, ?3, '', ?4, ?5, ?6)",
            params![
                request.intent_id,
                request.action_id,
                receipt.target_hash,
                receipt.status,
                serde_json::to_string(&receipt)?,
                now_text
            ],
        )?;
        tx.commit()?;
        Ok(CustosProjectActionOutcome {
            receipt,
            replayed: false,
        })
    }
}

impl Store {
    /// List bounded CUSTOS action receipts, newest first.
    pub fn list_custos_action_receipts(
        &self,
        limit: u32,
        status: Option<&str>,
    ) -> Result<Vec<CustosActionReceipt>> {
        if let Some(status) = status
            && !matches!(status, "requested" | "applied" | "postcondition_failed")
        {
            bail!("unknown CUSTOS receipt status {status:?}");
        }
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT result_json FROM custos_action_receipts
             WHERE (?1 IS NULL OR status = ?1)
             ORDER BY created_at DESC, intent_id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![status, i64::from(limit.clamp(1, 500))], |row| {
            row.get::<_, String>(0)
        })?;
        let mut receipts = Vec::new();
        for row in rows {
            let text = row?;
            receipts.push(serde_json::from_str::<CustosActionReceipt>(&text)?);
        }
        Ok(receipts)
    }

    /// Delete terminal receipts older than the retention window, keeping the
    /// newest `keep_latest` rows. Returns `(candidates, deleted)`.
    pub fn prune_custos_action_receipts(
        &self,
        now: OffsetDateTime,
        older_than_days: u32,
        keep_latest: u32,
        dry_run: bool,
    ) -> Result<(u64, u64)> {
        if !(1..=3650).contains(&older_than_days) {
            bail!("older_than_days must be between 1 and 3650");
        }
        if keep_latest > 10_000 {
            bail!("keep_latest must not exceed 10000");
        }
        let cutoff = now
            .checked_sub(time::Duration::days(i64::from(older_than_days)))
            .ok_or_else(|| anyhow!("receipt retention cutoff is out of range"))?;
        let cutoff = format_time(cutoff)?;
        let predicate = "created_at < ?1
            AND intent_id NOT IN (
                SELECT intent_id FROM custos_action_receipts
                ORDER BY created_at DESC, intent_id DESC LIMIT ?2
            )";
        let mut conn = self.lock()?;
        let candidates: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM custos_action_receipts WHERE {predicate}"),
            params![cutoff, i64::from(keep_latest)],
            |row| row.get(0),
        )?;
        if dry_run || candidates == 0 {
            return Ok((candidates.max(0) as u64, 0));
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let deleted = tx.execute(
            &format!("DELETE FROM custos_action_receipts WHERE {predicate}"),
            params![cutoff, i64::from(keep_latest)],
        )?;
        tx.commit()?;
        Ok((candidates.max(0) as u64, deleted as u64))
    }
}

#[cfg(test)]
mod receipt_tests {
    use super::*;
    use tempfile::TempDir;
    use time::OffsetDateTime;

    #[test]
    fn receipts_list_and_prune_keep_the_newest_rows() {
        let temp = TempDir::new().unwrap();
        let store = Store::open(temp.path()).unwrap();
        let now = OffsetDateTime::now_utc();
        for (index, days) in [(1u8, 10i64), (2, 5), (3, 0)] {
            let at = now - time::Duration::days(days);
            store
                .record_custos_daemon_action(&CustosDaemonActionRequest {
                    action_id: vp_protocol::custos::CUSTOS_ACTION_REC_03.to_string(),
                    intent_id: format!("intent-{index}"),
                    intent_hash: "22".repeat(32),
                    target_hash: "11".repeat(32),
                    status: "applied".to_string(),
                    postcondition: vp_protocol::custos::DAEMON_POSTCONDITION_SAFE_MODE.to_string(),
                    now_unix: at.unix_timestamp(),
                })
                .unwrap();
        }
        assert_eq!(
            store.list_custos_action_receipts(10, None).unwrap().len(),
            3
        );
        assert_eq!(
            store
                .list_custos_action_receipts(10, Some("applied"))
                .unwrap()
                .len(),
            3
        );
        assert_eq!(
            store.prune_custos_action_receipts(now, 1, 1, true).unwrap(),
            (2, 0)
        );
        assert_eq!(
            store
                .prune_custos_action_receipts(now, 1, 1, false)
                .unwrap(),
            (2, 2)
        );
        let remaining = store.list_custos_action_receipts(10, None).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].intent_id, "intent-3");
    }
}
