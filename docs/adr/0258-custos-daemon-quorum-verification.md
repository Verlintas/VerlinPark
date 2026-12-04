# ADR-0258 — CUSTOS daemon-side independent quorum verification

Status: Accepted (2026-12-04)

## Context

The root executor verifies a 2-of-3 role intent before it signs the short-lived
install-key attestation. The daemon verified that attestation, the marker, the
target hash, and expiry, but it did not receive or verify the original role
signatures. A compromised or buggy root executor could therefore ask the daemon
to apply an action without the daemon independently checking the quorum.

## Decision

### Carried intent

`vp-protocol::custos` now defines the shared signed-intent shape:

- `CUSTOS_INTENT_SCHEMA` and `CUSTOS_INTENT_DOMAIN`;
- `CustosIntentRole` (lowercase JSON, matching the root `Role`), with `Sentinel`
  explicitly non-voting;
- `CustosIntentPayload`, `CustosRoleSignature`, and `CustosSignedIntent`;
- the canonical signing message and `custos_intent_hash`.

`CustosActionApplyParams` gains an optional `intent`. The root executor always
populates it and keeps the existing install-key attestation. The attestation's
`intent_hash` is the SHA-256 of canonical signed-intent JSON, binding the
attestation to the exact payload and signatures.

### Daemon verification

`verify_request` now runs, before the install-key attestation signature:

1. schema/version and intent/attestation id, action, epoch, and target hash
   equality;
2. bounded validity (`expires > issued`, not expired, not future-dated);
3. canonical intent hash equality with the attestation;
4. 1–8 signatures, voting roles only, no duplicate role
   (`Sentinel` cannot vote);
5. for each signature, the published `public/keys/<role>.pub` regular file is
   read with the same root-owner/mode checks as the marker, its key id must
   match, and its Ed25519 signature over the canonical payload must verify;
6. at least `CUSTOS_QUORUM_REQUIRED` (2) distinct voting roles.

Production guards require the intent. `CustosGuard::at_unverified` disables
both marker-signature and quorum requirements for isolated unit fixtures that
never claim production authority. Existing install-key attestation checks still
run after the quorum, so both layers must pass.

## Limits

- The daemon now verifies the role quorum independently, but the role public
  keys are still published by the root executor into a root-owned directory.
  The daemon does not have a separate root-owned vault or key registry.
- ADR-0261/0262 add explicit rotation and ADR-0268 adds local grace
  overlap/revocation. There is no transparency log or remote attestation
  in this slice.
- The root executor remains the first verifier and the source of the action
  request; this is defense in depth, not a second independent transport.
- Same-host SQLite/process assumptions remain. No cross-host quorum.
- Test-covered only; no VM drill or primary-machine installation was performed.

## Consequences

A valid install-key attestation is no longer sufficient by itself: the daemon
also needs the root-signed intent and the published role signatures to meet the
2-of-3 quorum. This closes the documented independent-quorum gap without
changing action authority, approval policy, sandbox, Verifier, Integrator,
budget, or capacity.
