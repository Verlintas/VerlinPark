# ADR-0268 — CUSTOS signed key history, grace overlap, and revocation

Status: Accepted (2026-12-04)

Supersedes the immediate-revocation and no-overlap limits in ADR-0261 and
ADR-0262. Adds the missing key lifecycle to ADR-0257/0258.

## Context

Role-key rotation and install-key rotation existed, but the daemon could only
read the current `public/keys/<role>.pub` and `public/keys/install.pub` files.
Rotation therefore revoked the old key at once: any in-flight intent or
attestation signed before the rotation was rejected. There was also no explicit
revocation path for a retired key and no durable evidence of which keys had been
active.

The Advanced trust root is intentionally local and root-owned. This ADR does
not introduce a remote revocation service, transparency log, hardware-backed
key, or escrow.

## Decision

Publish a signed `public/keys/key-history.json` alongside the current public
keys, and make the daemon/root trust store read it.

### Record model

`CustosKeyHistory` (in `vp-protocol`) carries:

- `schema`, `install_id`, monotonically increasing `generation`, and
  `updated_at_unix`;
- `install_keys` and per-role `role_keys` records;
- each record has `key_id`, base64 public key bytes, `status`, and an optional
  `not_after_unix`;
- `key_id`/`signature` of the install key that signed the history.

The status rules are strict:

- `active`: no `not_after_unix`; exactly one active key per install/role list;
- `retired`: `not_after_unix` is required and is the end of a one-shot grace
  window;
- `revoked`: no usable `not_after_unix` and never accepted;
- duplicate key ids and unknown role names are rejected;
- the active install key must equal the signing `key_id`, and the history must
  contain all four roles;
- the history is bounded to 128 KiB and 64 records per list.

Grace is capped at seven days (`MAX_KEY_GRACE_SECS`). A later rotation never
extends or revives an earlier grace window.

### Signing and storage

The history is written atomically as root-owned `0644` (no symlink, no
group/other write) and signed with the current install key over a domain-
separated canonical body (`VP-CUSTOS-KEY-HISTORY-V1\0`). The signature covers
status and grace deadlines.

The install and role key metadata are public; no seed, discovery token, lease
token, or audit body enters the history. The history is deliberately excluded
from the baseline vault so `vault-repair` cannot roll back a revocation. It is
verified separately by `custos-install verify`, `custos-install key-history`,
the root trust store, and the daemon.

### Lifecycle operations

- Fresh/upgrade install writes generation 1 after the keys and install record
  exist and binds it to the root-only generation anchor.
- `custos-install rotate-role --grace-secs N` retires the old role key for at
  most seven days, adds the new active key, bumps the generation, re-signs, and
  audits `KEY-ROTATE-01`. Failure paths restore the previous history bytes,
  generation anchor, and role seed/public key. Normal generation binds are
  monotonic; only those explicit rollback paths may lower the anchor.
- `custos-install rotate-install-key --grace-secs N` retires the old install
  key under the same rules, adds the new active key, bumps the epoch, re-signs
  with the new key, and audits `KEY-ROTATE-02`. The old Advanced marker is still
  removed; SELFTEST-01 must write a new marker before any action is accepted.
- `custos-install revoke-role-key/revoke-install-key --key-id ... --yes`
  refuses to revoke an active key, is idempotent for an already-revoked key, and
  writes a content-free `key.revoked` audit entry.
- A key id that already exists cannot be reused by rotation; a revoked key
  cannot be silently reactivated.
- A present-but-invalid history fails closed and is never silently
  reinitialized.

### Verification

The daemon reads the history only when it exists:

- role quorum signatures resolve through the history and accept only active or
  unexpired retired keys;
- install-key attestations resolve through the history; a retired install key
  may attest an epoch at or before the current marker epoch, while the current
  key must match the marker epoch exactly;
- a history whose `install_id` does not match the marker/attestation fails;
- a missing history preserves the legacy current-key behavior.

The root executor's trust store loads active and in-grace role keys instead of
only the current files, so the root does not reject a valid old signature before
the daemon can apply the grace rule. `custos-install verify` reports a missing
history as legacy-compatible, but an invalid history as a degraded install.

## Security properties

- Rotation has a bounded overlap instead of an unbounded multi-generation
  trust set.
- Retired keys are usable only until their explicit deadline; revoked keys are
  never usable.
- Status changes and deadlines are signed, so editing the JSON corrupts the
  signature.
- The root and daemon use the same history and fail closed on malformed,
  unsigned, wrong-key, wrong-install, duplicate, or internally inconsistent
  data.
- Grace acceptance only broadens which already-authorized signature verifies.
  It does not approve approvals, bypass contracts/sandbox/write scope, submit
  Verifier verdicts, enter the merge queue, or change budgets/capacity.

## Limits

- Remote revocation, a transparency log, cross-host key consensus, hardware
  backing, key escrow, and online key overlap across hosts are not implemented.
- The latest generation is recorded in a root-only
  `state/key-history.generation` file and carried in the signed Advanced marker.
  Root status rejects a history older than the recorded generation, and the
  daemon rejects a marker whose generation is newer than the published history.
  This is local anti-rollback evidence, not a remote monotonic anchor: a
  root-level attacker who can restore both the history and the generation file
  can still roll back local state.
- An old root helper or old daemon ignores the history. Grace applies only when
  both the root tooling and daemon understand it.
- Install-key rotation removes the marker, so actions fail closed until
  SELFTEST-01 runs and writes a new marker.
- Install/role rotation writes a signed root-only journal before the first key
  mutation. The next `rotate-*` call verifies the journal and either completes
  the interrupted history rewrite (including the generation bind) or discards a
  not-yet-committed attempt. The journal contains public keys and the old signed
  history only, never a private seed. A crash before the journal is durable, or during an external vault/audit
  write, can still leave a state that requires an explicit root restore; the
  journal is not a full multi-file filesystem transaction.
- The current key is accepted without reading the history; quorum verification
  still reads it in production. A deployment that disables quorum loses that
  additional consistency check.
- Test-covered only; no VM drill or primary-machine installation was performed
  for this key-lifecycle batch.

## Consequences

Operators can rotate a role or install key, keep a bounded overlap for in-flight
work, and explicitly revoke a retired key without hand-editing root state. The
daemon and root executor share one signed history and reject invalid lifecycle
data, with local generation anti-rollback checks on both sides. Remote
revocation remains separate work.
