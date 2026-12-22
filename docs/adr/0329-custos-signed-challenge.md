# ADR-0329: Detached CUSTOS daemon challenge response

## Status

Accepted as a cryptographic preparation slice. Wire integration is pending a
major-version-compatible `vp-protocol` change.

## Context

The root CUSTOS action executor currently sends `custos.action.apply` with a
`CustosActionApplyParams` value. The shared action receipt has
`#[serde(deny_unknown_fields)]` and has no daemon signature, nonce, or challenge
field. Adding fields only in `vp-custos-root` would cause the daemon response to
fail deserialization and would not provide an interoperable verification path.

## Decision

`vp-custos-root::challenge` provides a bounded detached protocol slice:

- the daemon signs a fresh nonce, action id, target hash, intent digest, and
  short expiry with an Ed25519 daemon key;
- the root verifies the daemon signature and expiry, then signs a receipt that
  binds the challenge hash, action, target, intent digest, and action receipt
  hash with the root install key;
- the daemon can verify the root receipt and a bounded replay tracker rejects a
  challenge digest more than once;
- canonical JSON and separate domain separators prevent cross-message signing;
- tampering, wrong bindings, invalid signatures, and expired challenges fail
  closed.

The helper is deliberately detached from `action::apply_action` until the
shared protocol can carry it. No current action gains authority from this
module, and the existing install-key attestation remains the active bridge.

## Required follow-up protocol change

`vp-protocol::custos` must add a versioned challenge/response envelope to
`CustosActionApplyParams` or introduce a new `custos.action.apply.v2` method.
The envelope needs fields equivalent to:

```text
challenge: { schema, nonce, action_id, target_hash, intent_digest,
             expires_at_unix, daemon_key_id, signature }
root_receipt: { schema, challenge_hash, action_id, target_hash,
                intent_digest, receipt_hash, expires_at_unix,
                root_key_id, signature }
```

The daemon must issue and persist a nonce before executing the action, verify
the root response before accepting the action result, and bind the response to
the existing receipt row. The protocol migration must retain old clients for
major version 1 or negotiate a new method explicitly. The daemon public key
publication/attestation source and nonce persistence scope must also be defined
in that change; this detached slice does not guess either wire policy.

## Consequences

The cryptographic rules and failure cases are testable now without silently
changing the live RPC schema. A future protocol update can reuse the canonical
message and verification helpers, but it must still add daemon-side nonce
persistence and call-site enforcement before this is described as an active
challenge-response boundary.
