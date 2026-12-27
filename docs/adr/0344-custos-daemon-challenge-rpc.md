# ADR-0344: CUSTOS daemon challenge trust boundary

- Status: accepted (foundational slice; live RPC enforcement deferred)
- Date: 2026-12-27

## Context

The CUSTOS root executor signs actions with a root-owned install key and
quorum-backed role intent. A daemon challenge can additionally prove that the
request is being presented to the intended daemon instance. Challenge and
response protocol values already existed as root-library-only detached helpers;
they were not part of the shared action request.

## Decision

- `CustosActionApplyParams` has optional `challenge` and `challenge_response`
  values. They are omitted when absent and old requests deserialize unchanged.
- The daemon creates/loads an Ed25519 seed at
  `<data-dir>/custos/daemon-challenge.seed` with mode 0600 and publishes its
  raw 32-byte public key at `<data-dir>/custos/daemon-challenge.pub` (0444).
  Startup rejects a symlink, malformed private key, or public/private mismatch.
  The private seed is not logged, put in discovery, or written to events.
- An operator explicitly enrolls the public key at the root-owned
  `public/keys/daemon-challenge.pub` using
  `custos-install enroll-daemon-key --pubkey PATH`. Enrollment refuses to
  overwrite an existing key. Rotation requires `--replace --yes`; the operator
  must first establish the new daemon key through a trusted local path and then
  re-enroll it. This enrollment is a local trust ceremony, not remote
  attestation. Root enrollment writes mode 0444 and rejects unsafe existing
  paths.
- Root challenge verification requires the enrolled key path; missing,
  malformed, writable, wrong-owner (when configured), or symlinked key files
  fail closed. Existing challenge signatures bind nonce, action, target,
  intent digest, daemon key id, and expiry; the root response binds the same
  values and challenge hash.

## Not yet implemented

The live two-step transport is intentionally not enabled by this ADR. The
current root executor still sends the action request directly, and the daemon
does not issue challenges or require a root response before applying an action.
Consequently, optional protocol fields alone do not add runtime security. The
remaining integration must add a challenge RPC (or a safe challenge phase to
`custos.action.apply`), make the root client request and verify a fresh signed
challenge using the enrolled key, sign a response receipt with the root install
key, and make the daemon verify expiry, action/target/intent binding, root key,
and nonce replay before any receipt reservation or side effect. Challenge
replay state must be bounded and survive daemon restart (or challenges must be
instance-bound and invalidated on restart). The daemon's public-key file also
needs a documented operator-visible export path in the packaged install.

## Consequences

The key lifecycle and wire representation can be tested independently without
changing action execution semantics. This is a trust-boundary foundation only,
not an end-to-end challenge-response guarantee. Daemon-key rotation currently
has no grace overlap or signed key history; replacing the root-enrolled key
invalidates challenges made with the prior key immediately.
