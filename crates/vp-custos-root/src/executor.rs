//! Closed-action executor for the Advanced self-test.
//!
//! The action catalog also recognizes `RPR-01`–`RPR-07`, `CTN-01`–`CTN-07`,
//! and `REC-03`/`REC-04` for the scoped daemon bridge, but [`RootExecutor::execute`]
//! still accepts only [`SELFTEST_01`]. The executor verifies the signed intent and 2-of-3 quorum,
//! reserves the intent id against replay, writes a 0600 success receipt under
//! the root-owned receipts directory, and appends a hash-chained audit entry.
//! It never opens the VerlinPark database, event log, RPC socket, project
//! worktree, or any path outside the supplied [`RootLayout`].
//!
//! Ordering is deliberate:
//!
//! 1. verify the intent and quorum (pure);
//! 2. create the receipt with `create_new` (an existing receipt is a replay);
//! 3. record the replay marker;
//! 4. append and fsync the audit entry.
//!
//! A crash after step 2 but before step 4 leaves a receipt without an audit
//! entry and fails the next attempt closed as a replay; the caller sees the
//! error and can inspect the root-owned evidence. This slice does not implement
//! a recovery/repair path, and the self-test is not retried automatically.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::audit::{AuditEvent, AuditRecord, append_audit};
use crate::canonical::{canonical_json, sha256_hex};
use crate::intent::{
    IntentError, IntentPayload, IntentVerifier, ReplayCache, Role, SignedIntent, TrustStore,
    VerifiedIntent,
};
use crate::layout::{FILE_PRIVATE_MODE, LayoutError, RootLayout};
use crate::marker::{MarkerError, MarkerKey, new_marker, read_seed, write_marker};

/// The self-test action.
pub const SELFTEST_01: &str = "SELFTEST-01";
/// Scoped daemon action: reclaim one expired runtime lease.
pub const RPR_01: &str = vp_protocol::custos::CUSTOS_ACTION_RPR_01;
/// Scoped daemon action: release one stale plan-task claim.
pub const RPR_02: &str = vp_protocol::custos::CUSTOS_ACTION_RPR_02;
/// Scoped daemon action: reattach one interrupted top-level run.
pub const RPR_03: &str = vp_protocol::custos::CUSTOS_ACTION_RPR_03;
/// Scoped daemon action: replay/repair one quiescent session's projections.
pub const RPR_04: &str = vp_protocol::custos::CUSTOS_ACTION_RPR_04;
/// Scoped daemon action: requeue one interrupted/transient plan task.
pub const RPR_05: &str = vp_protocol::custos::CUSTOS_ACTION_RPR_05;
/// Scoped daemon action: remove one stale daemon-owned session scratch.
pub const RPR_06: &str = vp_protocol::custos::CUSTOS_ACTION_RPR_06;
/// Scoped daemon action: restart one policy-enabled supervised process.
pub const RPR_07: &str = vp_protocol::custos::CUSTOS_ACTION_RPR_07;
/// Scoped daemon action: cooperatively pause one live session.
pub const CTN_01: &str = vp_protocol::custos::CUSTOS_ACTION_CTN_01;
/// Scoped daemon action: cooperatively preempt one live session.
pub const CTN_02: &str = vp_protocol::custos::CUSTOS_ACTION_CTN_02;
/// Scoped daemon action: stop one verified supervised process group.
pub const CTN_03: &str = vp_protocol::custos::CUSTOS_ACTION_CTN_03;
/// Scoped daemon action: quarantine one session worktree/branch.
pub const CTN_04: &str = vp_protocol::custos::CUSTOS_ACTION_CTN_04;
/// Scoped daemon action: quarantine one merge-queue entry.
pub const CTN_05: &str = vp_protocol::custos::CUSTOS_ACTION_CTN_05;
/// Scoped daemon action: freeze all new dispatch/admission for one project.
pub const CTN_06: &str = vp_protocol::custos::CUSTOS_ACTION_CTN_06;
/// Scoped daemon action: release one expired GUI lease.
pub const CTN_07: &str = vp_protocol::custos::CUSTOS_ACTION_CTN_07;
/// Recovery action: enter project safe mode (no dispatch/merge, read-only tools).
pub const REC_03: &str = vp_protocol::custos::CUSTOS_ACTION_REC_03;
pub const REC_01: &str = vp_protocol::custos::CUSTOS_ACTION_REC_01;
pub const REC_02: &str = vp_protocol::custos::CUSTOS_ACTION_REC_02;
/// Recovery action: request cooperative preemption of all locally live sessions.
pub const REC_04: &str = vp_protocol::custos::CUSTOS_ACTION_REC_04;
/// Self-heal action: restart one fixed CUSTOS peer service.
pub const SELF_04: &str = vp_protocol::custos::CUSTOS_ACTION_SELF_04;

/// Closed action catalog for the root executor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootAction {
    Selftest01,
    Rpr01,
    Rpr02,
    Rpr03,
    Rpr04,
    Rpr05,
    Rpr06,
    Rpr07,
    Ctn01,
    Ctn02,
    Ctn03,
    Ctn04,
    Ctn05,
    Ctn06,
    Ctn07,
    Rec03,
    Rec04,
    Rec01,
    Rec02,
    Self04,
}

impl RootAction {
    pub fn from_id(action_id: &str) -> Option<Self> {
        match action_id {
            SELFTEST_01 => Some(Self::Selftest01),
            RPR_01 => Some(Self::Rpr01),
            RPR_02 => Some(Self::Rpr02),
            RPR_03 => Some(Self::Rpr03),
            RPR_04 => Some(Self::Rpr04),
            RPR_05 => Some(Self::Rpr05),
            RPR_06 => Some(Self::Rpr06),
            RPR_07 => Some(Self::Rpr07),
            CTN_01 => Some(Self::Ctn01),
            CTN_02 => Some(Self::Ctn02),
            CTN_03 => Some(Self::Ctn03),
            CTN_04 => Some(Self::Ctn04),
            CTN_05 => Some(Self::Ctn05),
            CTN_06 => Some(Self::Ctn06),
            CTN_07 => Some(Self::Ctn07),
            REC_03 => Some(Self::Rec03),
            REC_04 => Some(Self::Rec04),
            REC_01 => Some(Self::Rec01),
            REC_02 => Some(Self::Rec02),
            SELF_04 => Some(Self::Self04),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Selftest01 => SELFTEST_01,
            Self::Rpr01 => RPR_01,
            Self::Rpr02 => RPR_02,
            Self::Rpr03 => RPR_03,
            Self::Rpr04 => RPR_04,
            Self::Rpr05 => RPR_05,
            Self::Rpr06 => RPR_06,
            Self::Rpr07 => RPR_07,
            Self::Ctn01 => CTN_01,
            Self::Ctn02 => CTN_02,
            Self::Ctn03 => CTN_03,
            Self::Ctn04 => CTN_04,
            Self::Ctn05 => CTN_05,
            Self::Ctn06 => CTN_06,
            Self::Ctn07 => CTN_07,
            Self::Rec03 => REC_03,
            Self::Rec04 => REC_04,
            Self::Rec01 => REC_01,
            Self::Rec02 => REC_02,
            Self::Self04 => SELF_04,
        }
    }

    /// Whether this action is served by the scoped daemon bridge.
    pub fn is_daemon_action(self) -> bool {
        matches!(
            self,
            Self::Rpr01
                | Self::Rpr02
                | Self::Rpr03
                | Self::Rpr04
                | Self::Rpr05
                | Self::Rpr06
                | Self::Rpr07
                | Self::Ctn01
                | Self::Ctn02
                | Self::Ctn03
                | Self::Ctn04
                | Self::Ctn05
                | Self::Ctn06
                | Self::Ctn07
                | Self::Rec03
                | Self::Rec04
        )
    }

    /// Whether this action is executed locally by the root executor (no daemon
    /// RPC).
    pub fn is_local_action(self) -> bool {
        matches!(self, Self::Self04 | Self::Rec01 | Self::Rec02)
    }

    /// Closed target pairing. A lease target is only valid for RPR-01, a plan
    /// task claim only for RPR-02, a plan-task retry only for RPR-05, a session
    /// run only for RPR-03, a process target only for RPR-07/CTN-03, a worktree
    /// only for CTN-04, a merge entry only for CTN-05, a project dispatch
    /// target only for CTN-06/REC-03, a daemon target for REC-03/REC-04, a
    /// service target only for SELF-04, a GUI lease only for CTN-07, and a
    /// session target only for RPR-04/RPR-06 or CTN-01/CTN-02.
    pub fn accepts_target(self, target: &vp_protocol::custos::CustosActionTarget) -> bool {
        target.matches_action(self.id())
    }
}

/// Static executor configuration. The target hash is the 32-byte commitment the
/// self-test expects; pid/start-time/code-signature resolution is not part of
/// this slice.
#[derive(Clone, Debug)]
pub struct ExecutorConfig {
    pub expected_uid: u32,
    pub expected_epoch: u64,
    pub expected_target_hash: String,
}

/// Successful self-test evidence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuccessReceipt {
    pub schema: String,
    pub receipt_id: String,
    pub action_id: String,
    pub intent_id: String,
    pub epoch: u64,
    pub target_hash: String,
    pub signer_roles: Vec<Role>,
    pub executed_at_unix: i64,
    pub tier: String,
    pub effect: String,
}

/// Optional post-SELFTEST-01 marker signing. The install key seed is read with
/// the executor's expected uid and 0400 mode; the marker is written only after
/// the receipt and audit entry succeed.
#[derive(Clone, Debug)]
pub struct MarkerContext {
    pub install_id: String,
    pub expected_key_id: Option<String>,
    pub key_seed_path: PathBuf,
    pub key_history_generation: u64,
}

/// Result of one successful execution.
#[derive(Clone, Debug)]
pub struct ExecutionOutcome {
    pub receipt: SuccessReceipt,
    pub receipt_path: PathBuf,
    pub receipt_sha256: String,
    pub audit: AuditRecord,
    pub marker_path: Option<PathBuf>,
}

/// Root executor. It owns no global state beyond the supplied layout and trust
/// store; every call revalidates the layout.
pub struct RootExecutor {
    layout: RootLayout,
    verifier: IntentVerifier,
    config: ExecutorConfig,
    replay: ReplayCache,
    marker: Option<MarkerContext>,
}

impl RootExecutor {
    pub fn new(
        layout: RootLayout,
        trust: TrustStore,
        config: ExecutorConfig,
    ) -> Result<Self, IntentError> {
        let verifier = IntentVerifier::new(
            trust,
            config.expected_epoch,
            config.expected_target_hash.clone(),
        )?;
        let replay = ReplayCache::new(layout.replay_dir());
        Ok(Self {
            layout,
            verifier,
            config,
            replay,
            marker: None,
        })
    }

    /// Write a signed `public/advanced.json` after a successful execution.
    pub fn with_marker(mut self, marker: MarkerContext) -> Self {
        self.marker = Some(marker);
        self
    }

    pub fn layout(&self) -> &RootLayout {
        &self.layout
    }

    /// Verify only; no receipt, replay marker, audit entry, or marker write.
    pub fn verify(
        &self,
        signed: &SignedIntent,
        now_unix: i64,
    ) -> Result<VerifiedIntent, IntentError> {
        self.verifier.verify(signed, now_unix)
    }

    /// Execute the closed self-test action.
    pub fn execute(
        &self,
        signed: &SignedIntent,
        now_unix: i64,
    ) -> Result<ExecutionOutcome, ExecuteError> {
        let action = RootAction::from_id(&signed.payload.action_id)
            .ok_or_else(|| ExecuteError::UnsupportedAction(signed.payload.action_id.clone()))?;
        if action != RootAction::Selftest01 {
            return Err(ExecuteError::UnsupportedAction(
                signed.payload.action_id.clone(),
            ));
        }
        self.layout.validate(self.config.expected_uid, true)?;
        let verified = self.verifier.verify(signed, now_unix)?;
        if self.replay.contains(&verified.payload.intent_id) {
            return Err(ExecuteError::Replay {
                intent_id: verified.payload.intent_id,
            });
        }

        let receipt = build_receipt(&verified.payload, &verified.signer_roles, now_unix);
        let receipt_bytes = canonical_json(&receipt)?;
        let receipt_path = self.layout.receipt_file(&receipt.intent_id);
        write_new_private(&receipt_path, &receipt_bytes)?;
        let receipt_sha256 = sha256_hex(&receipt_bytes);

        if !self
            .replay
            .record(&receipt.intent_id, verified.payload.expires_at_unix)?
        {
            return Err(ExecuteError::Replay {
                intent_id: receipt.intent_id,
            });
        }

        let audit = append_audit(
            &self.layout,
            self.config.expected_uid,
            AuditEvent {
                recorded_at_unix: now_unix,
                kind: "selftest.success".to_string(),
                action_id: receipt.action_id.clone(),
                intent_id: receipt.intent_id.clone(),
                epoch: receipt.epoch,
                target_hash: receipt.target_hash.clone(),
                signer_roles: receipt.signer_roles.clone(),
                receipt_file: receipt_path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| receipt.intent_id.clone()),
                receipt_sha256: receipt_sha256.clone(),
            },
        )?;

        let marker_path = if let Some(context) = &self.marker {
            let seed = read_seed(&context.key_seed_path, self.config.expected_uid, 0o400)?;
            let key = MarkerKey::from_seed(seed)?;
            if let Some(expected) = &context.expected_key_id
                && key.key_id() != expected
            {
                return Err(MarkerError::KeyIdMismatch.into());
            }
            let mut marker = new_marker(
                context.install_id.clone(),
                self.config.expected_epoch,
                context.key_history_generation,
                now_unix,
            );
            key.sign_marker(&mut marker)?;
            write_marker(&self.layout, self.config.expected_uid, &marker)?;
            Some(self.layout.advanced_marker())
        } else {
            None
        };

        Ok(ExecutionOutcome {
            receipt,
            receipt_path,
            receipt_sha256,
            audit,
            marker_path,
        })
    }
}

fn build_receipt(payload: &IntentPayload, signer_roles: &[Role], now_unix: i64) -> SuccessReceipt {
    SuccessReceipt {
        schema: "vp-custos-root-receipt-v1".to_string(),
        receipt_id: payload.intent_id.clone(),
        action_id: SELFTEST_01.to_string(),
        intent_id: payload.intent_id.clone(),
        epoch: payload.epoch,
        target_hash: payload.target_hash.clone(),
        signer_roles: signer_roles.to_vec(),
        executed_at_unix: now_unix,
        tier: "advanced".to_string(),
        effect: "none; no VerlinPark state was touched".to_string(),
    }
}

fn write_new_private(path: &std::path::Path, bytes: &[u8]) -> Result<(), ExecuteError> {
    let mut file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_PRIVATE_MODE)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(ExecuteError::Replay {
                intent_id: path
                    .file_stem()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "<unknown>".to_string()),
            });
        }
        Err(source) => {
            return Err(ExecuteError::ReceiptIo {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    file.set_permissions(fs::Permissions::from_mode(FILE_PRIVATE_MODE))
        .map_err(|source| ExecuteError::ReceiptIo {
            path: path.to_path_buf(),
            source,
        })?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|source| ExecuteError::ReceiptIo {
            path: path.to_path_buf(),
            source,
        })
}

/// Typed execution failures. No variant carries a private key or file content.
#[derive(Debug, Error)]
pub enum ExecuteError {
    #[error("action {0:?} is not in the root executor catalog")]
    UnsupportedAction(String),
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error(transparent)]
    Intent(#[from] IntentError),
    #[error(transparent)]
    Audit(#[from] crate::audit::AuditError),
    #[error(transparent)]
    Marker(#[from] MarkerError),
    #[error("canonical receipt error: {0}")]
    Canonical(#[from] crate::canonical::CanonicalError),
    #[error("intent {intent_id} was already executed (replay)")]
    Replay { intent_id: String },
    #[error("write receipt {path}: {source}")]
    ReceiptIo {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("record replay marker: {0}")]
    ReplayIo(#[from] io::Error),
}
