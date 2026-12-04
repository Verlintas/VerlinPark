# ADR-0257 — CUSTOS daemon-side Advanced marker verification

Status: Accepted (2026-12-04)

## Context

The root installer signs `public/advanced.json` with the install key and
publishes `public/keys/install.pub`. The daemon previously treated any
root-owned, compatible marker as Advanced without checking the Ed25519
signature. A forged marker could therefore select Advanced even though the
installer had never signed it; the install-key attestation used by
`custos.action.apply` was verified, but the tier decision itself was not.

## Decision

### Shared verification

`vp-protocol::custos` now owns the canonical marker message and the signature
rule:

- `ADVANCED_MARKER_SIGNATURE_DOMAIN` is the domain separator
  (`VP-CUSTOS-ROOT-MARKER-V1\0`);
- `advanced_marker_message` serializes the marker with `signature=None` through
  canonical JSON and prefixes the domain;
- `advanced_marker_signature_valid` checks the marker schema/compatibility,
  `root_key_id`, base64 length, and Ed25519 signature;
- `read_install_public_key` reads the bounded 32-byte sibling
  `keys/install.pub` with the same regular-file/owner/mode rules as the marker;
- `read_verified_advanced_marker` and `detect_verified_tier_at` return
  Advanced only when both the marker and key are valid and the signature
  verifies.

The root installer now signs through the same `advanced_marker_message`
function, so the signer and verifier cannot drift. `vp-custos-root` still
performs its explicit error-specific checks and writes the marker only after
signing.

### Enforcement

- `CustosGuard::production()` verifies the signature for `current_tier()`,
  `marker()`, status, gates, admission, scheduler decisions, and
  `custos.action.apply`.
- `vp-custos` tier detection verifies the signature for status and the
  `custosd` socket.
- A missing, malformed, unsigned, wrong-key, writable, or missing-key marker is
  Observer. Observer policy gates and the root action bridge therefore fail
  closed.
- Test fixtures that inject an unsigned marker use the explicit
  `CustosGuard::at_unverified` constructor. Production code never calls it.
  The daemon CUSTOS action fixture now signs its marker and uses the normal
  verifying constructor.

## Limits

- This verifies the install key's marker signature, not the independent 2-of-3
  role quorum. ADR-0258 later adds daemon-side quorum verification.
- The install public key is trusted because it is root-owned and
  non-group/other-writable; ADR-0261/0262 add explicit rotation and ADR-0268
  adds local grace overlap/revocation. There is still no transparency log,
  remote attestation, or cross-host revocation.
- The signature covers the marker fields, not the build binary or charter
  contents; those remain hash references.
- Root-owned vault/anchor wiring, L4 daemon restart/verified restore, and
  primary-machine installation remain open.
- Test-covered only; no VM drill or root installation was performed.

## Consequences

The Advanced tier now requires a marker signature that the daemon verifies
independently of the root executor's RPC response. This closes the documented
daemon-side marker signature gap without granting the daemon any new mutation
authority.
