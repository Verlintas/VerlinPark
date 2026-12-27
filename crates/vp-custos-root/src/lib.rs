//! Root-owned foundation for CUSTOS Advanced (ADR-0247).
//!
//! This crate is a deliberately small, testable slice:
//!
//! - the root state layout under
//!   `/Library/Application Support/VerlinParkCustos` (parameterized for tests);
//! - no-follow path, ownership, and mode validation using safe `std::fs`
//!   metadata (no `unsafe`, no syscall wrapper yet);
//! - Ed25519 role intents with canonical JSON, domain separation, distinct
//!   voting roles (`core`, `warden`, `anchor`; `sentinel` has no vote), a
//!   2-of-3 quorum, expiry, epoch, target-hash, and replay checks;
//! - one closed SELFTEST-01 action, [`SELFTEST-01`](executor::SELFTEST_01),
//!   which writes a root-owned-style success receipt and appends a hash-chained
//!   audit entry, plus the scoped L2 actions `RPR-01`–`RPR-07` (lease reclaim,
//!   stale claim release, interrupted-run reattach, covered projection repair,
//!   transient task retry, stale scratch cleanup, policy-gated process restart)
//!   and `CTN-01`/`CTN-02` cooperative session containment actions
//!   ([`action::apply_action`]) that verify the 2-of-3 intent, sign an
//!   install-key attestation, publish public keys, and call only
//!   `custos.action.apply`;
//! - an installer plan plus transactional execution with an explicit
//!   `--dry-run`/`--yes` contract, safe rollback, and uninstall;
//! - four argv-only binaries (`custos-install`, `custos-role`,
//!   `custos-executor`, `custos-monitor`) with a read-only status model.
//!
//! Privileged commands go through an injectable [`CommandRunner`] (argv only,
//! no shell) and ownership changes through an injectable [`Ownership`] trait.
//! Tests use temp directories plus fakes; nothing in this crate requires a
//! network, language model, Apple signing, or VerlinPark state mutation.
//! `CTN-01`/`CTN-02` request the existing cooperative pause/preempt paths; they
//! are not process kills. Later ADRs add process stop, GUI-lease release,
//! quarantine, safe mode, and key rotation/history/revocation; L4 daemon
//! restart (REC-01) and verified restore (REC-02) are implemented with
//! signed parameter binding, pre-effect receipts, and VM drills; non-baseline
//! automatic repair and remote attestation remain out of scope. The root executor verifies
//! the 2-of-3 quorum and the daemon independently verifies both the carried
//! quorum and the install-key attestation against the published key history.
//!
//! The SELFTEST-01 receipt is evidence that signing, quorum, replay, and audit
//! plumbing worked. It is not merge evidence, an approval, or a VerlinPark
//! session event.

#![forbid(unsafe_code)]

pub mod action;
pub mod audit;
pub mod canonical;
pub mod challenge;
pub mod daemon_client;
pub mod executor;
pub mod install;
pub mod installer;
pub mod intent;
pub mod key_history;
pub mod key_rotation;
pub mod key_rotation_journal;
pub mod layout;
pub mod marker;
pub mod peer_watch;
pub mod runner;
pub mod runtime;
pub mod status;
pub mod vault;
pub mod vault_watch;

#[cfg(test)]
mod action_tests;
#[cfg(test)]
mod install_tests;
#[cfg(test)]
mod tests;

pub use action::{
    ActionError, ActionOutcome, apply_action, apply_action_for_owner, daemon_restart_target_hash,
    parse_target_json, publish_public_keys, read_discovery, read_discovery_for_owner,
    restore_target_hash, sign_action_attestation, target_helper, verify_action_intent,
    verify_restore_intent,
};
pub use audit::{
    AuditChain, AuditEntry, AuditEvent, AuditRecord, append_audit, verify_audit_chain,
};
pub use challenge::{
    ChallengeError, ChallengeReplay, DaemonChallenge, RootResponseReceipt, challenge_hash,
    enroll_daemon_key, issue_challenge, issue_root_receipt, read_enrolled_daemon_key,
    verify_challenge, verify_root_receipt,
};
pub use daemon_client::{
    ActionClientError, DaemonTransport, HttpRequest, HttpResponse, TcpDaemonTransport,
    TransportError, call_apply,
};
pub use executor::{
    ExecutionOutcome, ExecutorConfig, MarkerContext, RootAction, RootExecutor, SELFTEST_01,
    SuccessReceipt,
};
pub use install::{
    InstallError, InstallOptions, InstallOutcome, InstallVerification, Ownership, RealOwnership,
    UninstallOptions, UninstallOutcome, UninstallReceipt, install, uninstall, verify_installation,
};
pub use installer::{
    InstallContract, InstallContractError, InstallDecision, InstallFlags, InstallLocations,
    InstallRecord, InstalledLayout, InstalledRole, InstallerPlan, LaunchDaemonPlan,
    RoleAccountPlan, read_install_record,
};
pub use intent::{
    Ed25519Signer, IntentPayload, IntentVerifier, Role, RoleSignature, SignedIntent, TrustStore,
    TrustedKey, VerifiedIntent,
};
pub use layout::{
    ADVANCED_ROOT, DIR_PRIVATE_MODE, DIR_ROOT_MODE, FILE_MARKER_MODE, FILE_PRIVATE_MODE,
    FILE_PUBLIC_KEY_MODE, ROOT_UID, RootLayout, validate_existing_dir, validate_existing_file,
};
pub use marker::{
    MarkerKey, build_hash, charter_hash, read_signed_marker, selftest_target_hash, verify_marker,
    write_marker,
};
pub use runner::{
    CommandOutput, CommandRequest, CommandRunner, FakeResponse, FakeRunner, RealRunner, RunnerError,
};
pub use runtime::{
    RuntimeError, load_intent, load_intent_file, load_own_role_seed, load_trust_store,
    load_trust_store_at, role_key_path,
};
pub use status::{AdvancedMarker, AdvancedState, CustosTier, RootStatus, read_status};
