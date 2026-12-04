# ADR-0261 — CUSTOS explicit role-key rotation

Status: Accepted (2026-12-04). Superseded in part by ADR-0268: the old key may
remain valid for a bounded grace window and can be explicitly revoked.

## Context

The Advanced role keys (`core`, `warden`, `anchor`, `sentinel`) sign 2-of-3
action intents. There was no bounded way to replace a role key after suspected
compromise or routine rotation. Rewriting the seed by hand would bypass owner
checks, public-key publication, and the audit chain.

## Decision

Add `custos-install rotate-role --role <core|warden|anchor|sentinel> --yes`.

### Rotation

1. Read the install record and the selected role entry.
2. Validate the role state directory and read the existing private seed
   (`0400`, role owner). Load the existing root-owned public key and require it
   to match the seed.
3. Generate a new Ed25519 key pair, write the new seed atomically with `0400`
   and the role uid/gid, and write the new public key atomically with `0444`
   and `root:wheel`.
4. Republish `public/keys/install.pub` and all `public/keys/<role>.pub` files
   so the daemon and root executor use the new role key immediately.
5. Append a hash-chained audit entry (`kind=key.rotated`,
   `action_id=KEY-ROTATE-01`, target commitment over role/old-key-id/new-key-id,
   receipt hash of the new public key).
6. Return old/new key ids and `services_restart_required=true`.

On a public-key publication or audit failure, the previous seed and public key
are restored and publication is retried best-effort. The role daemon may still
hold the old seed in memory; it must be restarted to sign with the new key.

## Security properties

- The old role key is revoked immediately for new intents: published role
  signatures are checked against the new key file.
- The install key, Advanced marker, epoch, and install record key identity are
  unchanged. The command does not rotate the install key.
- The role private seed remains owned by the role account with mode `0400`; the
  public key remains root-owned `0444`.
- The audit entry is a root-owned CLI event, not a 2-of-3 signed intent.

## Limits

- The immediate-revocation behavior above is the `--grace-secs 0` case.
  ADR-0268 adds a bounded grace window and explicit local revocation; in-flight
  intents outside that window still fail closed.
- Install-key rotation is ADR-0262. Remote revocation lists, transparency logs,
  and hardware-backed keys remain open.
- Key rotation is an explicit admin CLI action and is not itself authorized by a
  2-of-3 intent.
- Service restart and running-image proof are not automated.
- Test-covered only; no VM drill or primary-machine installation was performed.

## Consequences

An operator can replace one compromised role key without hand-editing root
state, and the daemon immediately verifies the new published key. ADR-0268 adds
bounded overlap and local revocation; remote revocation remains open.
