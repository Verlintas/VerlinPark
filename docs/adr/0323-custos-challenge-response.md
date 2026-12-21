# ADR-0323: CUSTOS local action authenticity boundary

Status: Partial hardening implemented; authenticated daemon responses proposed

The root executor authenticates an action request with the installed Ed25519
install key. The request binds the intent id, action id, canonical target hash,
install epoch, issue time, and bounded expiry. The daemon validates that signed
attestation before reserving the intent, and the SQLite reservation is a replay
fence. Root validates every returned receipt against the same action, intent,
target, and session fields before recording it.

These are request authorization and idempotency controls, not mutual
authentication. The response is unsigned. A same-UID endpoint can fabricate a
matching receipt if it can replace discovery, and the owner check does not
prevent this. Do not use matching receipt fields as cryptographic evidence of
daemon identity. A follow-up should pin a daemon public key through explicit
root-controlled enrollment (not trust-on-first-use through discovery), bind a
fresh per-call nonce and expiry to the signed request, and sign the full
receipt plus request binding. Root should reject missing, mismatched, expired,
and replayed proofs. Key rotation and mixed-version behavior must fail closed
for privileged calls that require the proof.

The security tests cover tampered request fields, expired requests, replayed
intents, receipt/request mismatch, and transport failure. Discovery opening
also uses no-follow file descriptors and device/inode revalidation to close the
local path race.

No VM drill flags or key material change in this slice. A future VM drill must
exercise real signed success and idempotent replay under a fresh nonce, reject
stale or altered signed receipts, and confirm the root audit does not record an
unauthenticated response as an authenticated one.
