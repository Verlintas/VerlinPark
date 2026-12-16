//! Project-scoped CUSTOS action receipts (dispatch freeze).
//!
//! The containment row lives in `custos_containment`; this module only records
//! the idempotency receipt, which has no session id and emits no session event.

use anyhow::{Result, anyhow, bail};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use time::OffsetDateTime;

use super::CustosActionStoreError;
use super::Store;
use super::custos_receipt_mirror::{insert_custos_receipt_tx, receipt_tombstone_content_sha256};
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
    /// Atomically reserve one CUSTOS action intent before any side effect.
    ///
    /// Returns `Ok(Some(receipt))` when the intent already completed with the
    /// same action and target hash (safe replay), `Ok(None)` when this caller
    /// owns the new reservation, and a typed error for a conflicting target or
    /// a concurrent in-progress call. Duplicate concurrent callers never both
    /// proceed to side effects.
    pub fn reserve_custos_action_intent(
        &self,
        intent_id: &str,
        action_id: &str,
        target_hash: &str,
        intent_hash: &str,
        now_unix: i64,
    ) -> Result<Option<CustosActionReceipt>, CustosActionStoreError> {
        if target_hash.len() != 64
            || !target_hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(CustosActionStoreError::TargetMismatch {
                reason: "target hash is not lowercase SHA-256 hex".into(),
            });
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(stored) = load_custos_receipt_tx(&tx, intent_id)? {
            let same =
                stored.receipt.action_id == action_id && stored.receipt.target_hash == target_hash;
            if !same {
                return Err(CustosActionStoreError::Replayed);
            }
            tx.commit()?;
            return Ok(Some(stored.receipt));
        }
        let existing: Option<String> = tx
            .query_row(
                "SELECT action_id FROM custos_action_reservations WHERE intent_id = ?1",
                params![intent_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(reserved_action) = existing {
            if reserved_action != action_id {
                return Err(CustosActionStoreError::Replayed);
            }
            return Err(CustosActionStoreError::Internal(anyhow!(
                "CUSTOS action intent is already in progress"
            )));
        }
        tx.execute(
            "INSERT INTO custos_action_reservations
             (intent_id, action_id, target_hash, intent_hash, created_at_unix)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![intent_id, action_id, target_hash, intent_hash, now_unix],
        )?;
        tx.commit()?;
        Ok(None)
    }

    /// Release an in-progress reservation only when the action failed before
    /// recording any terminal receipt or side effect.
    pub fn release_custos_action_reservation(
        &self,
        intent_id: &str,
    ) -> Result<(), CustosActionStoreError> {
        let conn = self.lock()?;
        conn.execute(
            "DELETE FROM custos_action_reservations WHERE intent_id = ?1",
            params![intent_id],
        )?;
        Ok(())
    }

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
        insert_custos_receipt_tx(&tx, &receipt, &now_text)?;
        tx.commit()?;
        drop(conn);
        self.append_custos_receipt_mirror(&receipt);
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
        insert_custos_receipt_tx(&tx, &receipt, &now_text)?;
        tx.commit()?;
        drop(conn);
        self.append_custos_receipt_mirror(&receipt);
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
    /// newest `keep_latest` rows. Returns `(candidates, deleted, mirror_pending)`.
    pub fn prune_custos_action_receipts(
        &self,
        now: OffsetDateTime,
        older_than_days: u32,
        keep_latest: u32,
        dry_run: bool,
    ) -> Result<(u64, u64, u64)> {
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
        let erased_at = format_time(now)?;
        let predicate = "created_at < ?1
            AND status != 'requested'
            AND intent_id NOT IN (
                SELECT intent_id FROM custos_action_receipts
                ORDER BY created_at DESC, intent_id DESC LIMIT ?2
            )";
        let mut conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT intent_id, result_json FROM custos_action_receipts
             WHERE {predicate} LIMIT 1000"
        ))?;
        let rows = stmt.query_map(params![cutoff, i64::from(keep_latest)], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut candidates = Vec::new();
        for row in rows {
            candidates.push(row?);
        }
        if dry_run || candidates.is_empty() {
            return Ok((candidates.len() as u64, 0, 0));
        }
        let tombstones: Vec<(String, String)> = candidates
            .iter()
            .map(|(intent_id, result_json)| {
                (
                    intent_id.clone(),
                    receipt_tombstone_content_sha256(result_json),
                )
            })
            .collect();
        drop(stmt);
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for ((intent_id, _), (_, content_sha256)) in candidates.iter().zip(&tombstones) {
            tx.execute(
                "INSERT OR REPLACE INTO custos_receipt_tombstones
                 (intent_id, erased_at, reason, content_sha256, mirrored)
                 VALUES (?1, ?2, 'retention', ?3, 0)",
                params![intent_id, erased_at, content_sha256],
            )?;
        }
        for (intent_id, _) in &candidates {
            tx.execute(
                "DELETE FROM custos_action_receipts WHERE intent_id = ?1",
                params![intent_id],
            )?;
        }
        tx.commit()?;
        drop(conn);
        let batch: Vec<(String, i64, String, String)> = tombstones
            .iter()
            .map(|(intent_id, content_sha256)| {
                (
                    intent_id.clone(),
                    now.unix_timestamp(),
                    "retention".to_string(),
                    content_sha256.clone(),
                )
            })
            .collect();
        let mirrored = match self.append_custos_receipt_tombstones_mirror(&batch) {
            Ok(()) => tombstones
                .iter()
                .map(|(intent_id, _)| intent_id.clone())
                .collect::<Vec<_>>(),
            Err(error) => {
                tracing::warn!(%error, "failed to append CUSTOS receipt tombstone batch mirror");
                Vec::new()
            }
        };
        let mirror_pending = candidates.len() as u64 - mirrored.len() as u64;
        if !mirrored.is_empty() {
            let mut conn = self.lock()?;
            let tx = conn.transaction()?;
            for intent_id in &mirrored {
                tx.execute(
                    "UPDATE custos_receipt_tombstones SET mirrored = 1 WHERE intent_id = ?1",
                    params![intent_id],
                )?;
            }
            tx.commit()?;
        }
        Ok((
            candidates.len() as u64,
            candidates.len() as u64,
            mirror_pending,
        ))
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
            (2, 0, 0)
        );
        assert_eq!(
            store
                .prune_custos_action_receipts(now, 1, 1, false)
                .unwrap(),
            (2, 2, 0)
        );
        let remaining = store.list_custos_action_receipts(10, None).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].intent_id, "intent-3");
    }

    #[test]
    fn concurrent_reservations_allow_exactly_one_owner() {
        let temp = TempDir::new().unwrap();
        let store = Store::open(temp.path()).unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let store = store.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                store.reserve_custos_action_intent(
                    "intent-concurrent",
                    "RPR-02",
                    &"11".repeat(32),
                    &"22".repeat(32),
                    1_800_000_000,
                )
            }));
        }
        let mut reserved = 0;
        let mut in_progress = 0;
        let mut other = 0;
        for handle in handles {
            match handle.join().unwrap() {
                Ok(None) => reserved += 1,
                Err(CustosActionStoreError::Internal(error))
                    if error.to_string().contains("already in progress") =>
                {
                    in_progress += 1;
                }
                Ok(Some(_)) => other += 1,
                Err(_) => other += 1,
            }
        }
        assert_eq!(reserved, 1, "exactly one caller may reserve the intent");
        assert_eq!(in_progress, 7);
        assert_eq!(other, 0);
        // A conflicting action for the same intent id still fails closed.
        assert!(matches!(
            store.reserve_custos_action_intent(
                "intent-concurrent",
                "RPR-03",
                &"11".repeat(32),
                &"22".repeat(32),
                1_800_000_001,
            ),
            Err(CustosActionStoreError::Replayed)
        ));
        // Cleanly exercise replay using an allowed daemon action.
        let temp = TempDir::new().unwrap();
        let store = Store::open(temp.path()).unwrap();
        assert!(
            store
                .reserve_custos_action_intent(
                    "intent-replay",
                    "REC-03",
                    &"33".repeat(32),
                    &"44".repeat(32),
                    1_800_000_000,
                )
                .unwrap()
                .is_none()
        );
        store
            .record_custos_daemon_action(&CustosDaemonActionRequest {
                action_id: "REC-03".into(),
                intent_id: "intent-replay".into(),
                intent_hash: "44".repeat(32),
                target_hash: "33".repeat(32),
                status: "applied".into(),
                postcondition: vp_protocol::custos::DAEMON_POSTCONDITION_SAFE_MODE.into(),
                now_unix: 1_800_000_002,
            })
            .unwrap();
        let replay = store
            .reserve_custos_action_intent(
                "intent-replay",
                "REC-03",
                &"33".repeat(32),
                &"44".repeat(32),
                1_800_000_003,
            )
            .unwrap()
            .expect("terminal receipt replays");
        assert_eq!(replay.intent_id, "intent-replay");
    }
}
