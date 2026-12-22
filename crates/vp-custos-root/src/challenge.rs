//! Detached daemon/root challenge receipts for the CUSTOS action bridge.
//!
//! This is the wire-ready cryptographic slice for CS-40. The current
//! `vp-protocol` `CustosActionReceipt` schema has `deny_unknown_fields` and no
//! signature slot, so `action::apply_action` cannot attach these fields without
//! breaking protocol compatibility. Callers may use this module to verify a
//! detached receipt while the protocol extension is staged. The future shared
//! schema must carry `challenge` and `root_receipt` objects (or equivalent
//! fields) and bind both hashes to the existing action receipt.

use std::collections::BTreeSet;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::canonical::{canonical_json, sha256_hex};
use crate::marker::MarkerKey;

pub const CHALLENGE_SCHEMA: &str = "verlinpark.custos_daemon_challenge/v1";
pub const ROOT_RECEIPT_SCHEMA: &str = "verlinpark.custos_root_response_receipt/v1";
const CHALLENGE_DOMAIN: &[u8] = b"VP-CUSTOS-DAEMON-CHALLENGE-V1\0";
const ROOT_RECEIPT_DOMAIN: &[u8] = b"VP-CUSTOS-ROOT-RESPONSE-RECEIPT-V1\0";
pub const MAX_CHALLENGE_TTL_SECS: i64 = 120;
const MAX_NONCE_CHARS: usize = 256;
const MAX_DIGEST_CHARS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonChallenge {
    pub schema: String,
    pub nonce: String,
    pub action_id: String,
    pub target_hash: String,
    pub intent_digest: String,
    pub expires_at_unix: i64,
    pub daemon_key_id: String,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootResponseReceipt {
    pub schema: String,
    pub challenge_hash: String,
    pub action_id: String,
    pub target_hash: String,
    pub intent_digest: String,
    pub receipt_hash: String,
    pub expires_at_unix: i64,
    pub root_key_id: String,
    pub signature: String,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ChallengeError {
    #[error("challenge schema mismatch")]
    Schema,
    #[error("challenge field is invalid")]
    Field,
    #[error("challenge is expired or outside the clock-skew window")]
    Expired,
    #[error("challenge signature is invalid")]
    Signature,
    #[error("challenge was already used")]
    Replay,
    #[error("challenge and receipt do not bind the same action")]
    Binding,
    #[error("challenge encoding failed: {0}")]
    Encoding(String),
}

fn signed_bytes<T: Serialize>(domain: &[u8], value: &T) -> Result<Vec<u8>, ChallengeError> {
    let body =
        canonical_json(value).map_err(|error| ChallengeError::Encoding(error.to_string()))?;
    let mut message = Vec::with_capacity(domain.len() + body.len());
    message.extend_from_slice(domain);
    message.extend_from_slice(&body);
    Ok(message)
}

fn challenge_unsigned(challenge: &DaemonChallenge) -> DaemonChallenge {
    let mut value = challenge.clone();
    value.signature.clear();
    value
}

fn receipt_unsigned(receipt: &RootResponseReceipt) -> RootResponseReceipt {
    let mut value = receipt.clone();
    value.signature.clear();
    value
}

pub fn challenge_hash(challenge: &DaemonChallenge) -> Result<String, ChallengeError> {
    Ok(sha256_hex(&signed_bytes(
        CHALLENGE_DOMAIN,
        &challenge_unsigned(challenge),
    )?))
}

pub fn issue_challenge(
    daemon_key: &MarkerKey,
    nonce: impl Into<String>,
    action_id: impl Into<String>,
    target_hash: impl Into<String>,
    intent_digest: impl Into<String>,
    expires_at_unix: i64,
    now_unix: i64,
) -> Result<DaemonChallenge, ChallengeError> {
    if expires_at_unix < now_unix || expires_at_unix - now_unix > MAX_CHALLENGE_TTL_SECS {
        return Err(ChallengeError::Expired);
    }
    let mut challenge = DaemonChallenge {
        schema: CHALLENGE_SCHEMA.to_string(),
        nonce: nonce.into(),
        action_id: action_id.into(),
        target_hash: target_hash.into(),
        intent_digest: intent_digest.into(),
        expires_at_unix,
        daemon_key_id: daemon_key.key_id().to_string(),
        signature: String::new(),
    };
    validate_challenge_fields(&challenge, false)?;
    challenge.signature = daemon_key.sign_bytes(&signed_bytes(
        CHALLENGE_DOMAIN,
        &challenge_unsigned(&challenge),
    )?);
    Ok(challenge)
}

pub fn verify_challenge(
    challenge: &DaemonChallenge,
    daemon_public_key: &[u8; 32],
    now_unix: i64,
) -> Result<String, ChallengeError> {
    validate_challenge_fields(challenge, true)?;
    if challenge.expires_at_unix < now_unix
        || challenge.expires_at_unix - now_unix > MAX_CHALLENGE_TTL_SECS
    {
        return Err(ChallengeError::Expired);
    }
    let signature = BASE64
        .decode(&challenge.signature)
        .map_err(|_| ChallengeError::Signature)?;
    UnparsedPublicKey::new(&ED25519, daemon_public_key)
        .verify(
            &signed_bytes(CHALLENGE_DOMAIN, &challenge_unsigned(challenge))?,
            &signature,
        )
        .map_err(|_| ChallengeError::Signature)?;
    challenge_hash(challenge)
}

pub fn issue_root_receipt(
    root_key: &MarkerKey,
    challenge: &DaemonChallenge,
    challenge_digest: &str,
    receipt_hash: impl Into<String>,
) -> Result<RootResponseReceipt, ChallengeError> {
    if challenge_digest != challenge_hash(challenge)? {
        return Err(ChallengeError::Binding);
    }
    let receipt = RootResponseReceipt {
        schema: ROOT_RECEIPT_SCHEMA.to_string(),
        challenge_hash: challenge_digest.to_string(),
        action_id: challenge.action_id.clone(),
        target_hash: challenge.target_hash.clone(),
        intent_digest: challenge.intent_digest.clone(),
        receipt_hash: receipt_hash.into(),
        expires_at_unix: challenge.expires_at_unix,
        root_key_id: root_key.key_id().to_string(),
        signature: String::new(),
    };
    let mut signed = receipt;
    signed.signature = root_key.sign_bytes(&signed_bytes(
        ROOT_RECEIPT_DOMAIN,
        &receipt_unsigned(&signed),
    )?);
    Ok(signed)
}

pub fn verify_root_receipt(
    receipt: &RootResponseReceipt,
    challenge: &DaemonChallenge,
    challenge_digest: &str,
    root_public_key: &[u8; 32],
    now_unix: i64,
) -> Result<(), ChallengeError> {
    if receipt.schema != ROOT_RECEIPT_SCHEMA
        || challenge_digest != receipt.challenge_hash
        || receipt.challenge_hash != challenge_hash(challenge)?
        || receipt.action_id != challenge.action_id
        || receipt.target_hash != challenge.target_hash
        || receipt.intent_digest != challenge.intent_digest
        || receipt.expires_at_unix != challenge.expires_at_unix
        || receipt.expires_at_unix < now_unix
    {
        return Err(ChallengeError::Binding);
    }
    let signature = BASE64
        .decode(&receipt.signature)
        .map_err(|_| ChallengeError::Signature)?;
    UnparsedPublicKey::new(&ED25519, root_public_key)
        .verify(
            &signed_bytes(ROOT_RECEIPT_DOMAIN, &receipt_unsigned(receipt))?,
            &signature,
        )
        .map_err(|_| ChallengeError::Signature)
}

/// Bounded nonce replay tracker for a daemon action bridge instance.
#[derive(Debug, Default)]
pub struct ChallengeReplay {
    seen: BTreeSet<String>,
    capacity: usize,
}

impl ChallengeReplay {
    pub fn new(capacity: usize) -> Self {
        Self {
            seen: BTreeSet::new(),
            capacity: capacity.max(1),
        }
    }

    pub fn accept(&mut self, digest: &str) -> Result<(), ChallengeError> {
        if self.seen.contains(digest) {
            return Err(ChallengeError::Replay);
        }
        if self.seen.len() >= self.capacity
            && let Some(oldest) = self.seen.iter().next().cloned()
        {
            self.seen.remove(&oldest);
        }
        self.seen.insert(digest.to_string());
        Ok(())
    }
}

fn validate_challenge_fields(
    challenge: &DaemonChallenge,
    require_signature: bool,
) -> Result<(), ChallengeError> {
    if challenge.schema != CHALLENGE_SCHEMA
        || challenge.nonce.is_empty()
        || challenge.nonce.len() > MAX_NONCE_CHARS
        || challenge.action_id.is_empty()
        || challenge.target_hash.len() > MAX_DIGEST_CHARS
        || challenge.intent_digest.len() > MAX_DIGEST_CHARS
        || challenge.daemon_key_id.is_empty()
        || (require_signature && challenge.signature.is_empty())
    {
        return Err(ChallengeError::Field);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> (MarkerKey, MarkerKey) {
        (
            MarkerKey::from_seed([7; 32]).unwrap(),
            MarkerKey::from_seed([9; 32]).unwrap(),
        )
    }

    #[test]
    fn challenge_round_trip_binds_and_replays() {
        let (daemon, root) = keys();
        let challenge = issue_challenge(
            &daemon,
            "fresh-nonce",
            "RPR-01",
            "a".repeat(64),
            "b".repeat(64),
            110,
            100,
        )
        .unwrap();
        let digest = verify_challenge(&challenge, &daemon.public_key_bytes(), 100).unwrap();
        let receipt = issue_root_receipt(&root, &challenge, &digest, "c".repeat(64)).unwrap();
        verify_root_receipt(&receipt, &challenge, &digest, &root.public_key_bytes(), 100).unwrap();
        let mut replay = ChallengeReplay::new(2);
        replay.accept(&digest).unwrap();
        assert_eq!(replay.accept(&digest), Err(ChallengeError::Replay));
    }

    #[test]
    fn tamper_and_expiry_fail_closed() {
        let (daemon, root) = keys();
        let mut challenge = issue_challenge(
            &daemon,
            "nonce",
            "RPR-02",
            "a".repeat(64),
            "b".repeat(64),
            110,
            100,
        )
        .unwrap();
        challenge.target_hash = "f".repeat(64);
        assert_eq!(
            verify_challenge(&challenge, &daemon.public_key_bytes(), 100),
            Err(ChallengeError::Signature)
        );
        assert_eq!(
            issue_challenge(&daemon, "nonce", "RPR-02", "a", "b", 221, 100),
            Err(ChallengeError::Expired)
        );
        let challenge = issue_challenge(
            &daemon,
            "nonce",
            "RPR-02",
            "a".repeat(64),
            "b".repeat(64),
            110,
            100,
        )
        .unwrap();
        let digest = verify_challenge(&challenge, &daemon.public_key_bytes(), 100).unwrap();
        let receipt = issue_root_receipt(&root, &challenge, &digest, "c").unwrap();
        assert_eq!(
            verify_root_receipt(
                &receipt,
                &challenge,
                &"0".repeat(64),
                &root.public_key_bytes(),
                100
            ),
            Err(ChallengeError::Binding)
        );
    }
}
