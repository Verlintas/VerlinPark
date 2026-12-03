//! Project-scoped CUSTOS action receipts (dispatch freeze).
//!
//! The containment row lives in `custos_containment`; this module only records
//! the idempotency receipt, which has no session id and emits no session event.

use anyhow::{Result, anyhow};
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
