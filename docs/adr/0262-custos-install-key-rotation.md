# ADR-0262 — CUSTOS explicit install-key rotation

Status: Accepted (2026-12-04). Superseded in part by ADR-0268: the old install
key may remain valid for a bounded grace window and can be explicitly revoked.

## Context

The Advanced install key signs the public marker and short-lived action
attestations. Role-key rotation exists (ADR-0261), but replacing the install key
still required hand-editing root state. The old key must be revoked promptly,
and the baseline vault/anchor must be re-signed for the new generation.

## Decision

Add `custos-install rotate-install-key --yes`.

### Rotation

1. Read the install record and require the existing install seed/public key to
   match the record key id.
2. Generate a new install key; bump the install epoch by one.
3. Write the new seed (`0400`, root), public key (`0444`, root), install record
   (`0644`), and epoch (`0600`) atomically.
4. Remove the now-stale Advanced marker. The next SELFTEST-01 must sign a new
   marker for the new install key/epoch.
5. Rewrite the baseline vault manifest and generation anchor signed by the new
   key; content-addressed blobs are reused when their hashes match.
6. Republish `public/keys/install.pub` and the role public keys so the daemon
   sees the new install key immediately.
7. Append a `install-key.rotated` audit entry with old/new key ids.

On a later failure, the captured seed/public/record/epoch/marker/vault files
are restored and the previous public keys are republished best-effort. Each file
write is individually atomic; rollback is not a filesystem transaction.

## Security properties

- With `--grace-secs 0`, the old install key is revoked for the daemon as soon
  as `public/keys` is republished. ADR-0268 permits a bounded grace window; the
  stale marker is still removed and fails signature verification until
  SELFTEST-01 re-signs it.
- The install epoch advances, so copies of the old marker/record fail epoch
  checks even if restored manually.
- The install seed never enters events, logs, RPC, or the vault.
- Role keys are unchanged.

## Limits

- SELFTEST-01 must be re-run; Advanced actions fail closed until the new marker
  exists. There is no automatic SELFTEST.
- ADR-0268 adds an explicit bounded online grace window for in-flight
  attestations and local revocation of retired keys.
- Remote revocation lists, transparency logs, hardware-backed keys, and escrow
  remain open.
- The command is an explicit admin CLI action, not a 2-of-3 signed intent.
- Test-covered only; no VM drill or primary-machine installation was performed.

## Consequences

An operator can replace the install key without hand-editing root state, and the
vault/anchor remain tied to the new key and epoch. ADR-0268 adds bounded overlap
and local revocation. SELFTEST automation and remote revocation remain open.
