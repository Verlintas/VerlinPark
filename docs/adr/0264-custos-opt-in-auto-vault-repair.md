# ADR-0264 — CUSTOS opt-in automatic vault repair

Status: Accepted (2026-12-04)

## Context

Explicit `vault-repair` and fixed-service restart exist, but the root monitor
did not repair drift on its own. The design calls for an opt-in self-heal path;
making it automatic by default would let CUSTOS overwrite an intentional
operator upgrade.

## Decision

Add a root-owned policy file `state/vault-auto-repair.json` (`0600`):

```json
{"schema":"vp-custos-root-vault-auto-repair-v1","enabled":false,
 "restart_services":false,"updated_at_unix":0}
```

`custos-install vault-auto-repair (--enable|--disable) --yes
[--restart-services]` writes it atomically. No file means disabled.

The root monitor checks the policy every 12 ticks (about 60 seconds). When
enabled it:

1. opens `state/install.lock` and takes a shared lock; if an installer holds the
   exclusive lock, it reports `install_in_progress` and skips;
2. reads the install record and uses its LaunchDaemon/role-state locations;
3. runs the same verified explicit repair path (manifest, blobs, anchor,
   bounded roots, symlink refusal);
4. optionally calls the fixed-service restart mapping (ADR-0263);
5. appends a `vault.auto_repaired` audit entry when anything was restored.

No policy file, `enabled=false`, or a held install lock is a no-op.

## Limits

- Automatic repair can revert an intentional manual change to a baseline
  helper/plist/record/epoch. It is opt-in for that reason.
- The install lock is advisory same-host `flock`; it prevents a concurrent
  `custos-install` from racing the monitor but is not a distributed lock.
- It does not repair the SQLite database, Git worktrees, audit chain, or files
  outside the allowed roots.
- It does not restart the VerlinPark daemon/GUI helpers and does not prove the
  running service image is healthy.
- Root can rewrite the vault, anchor, and policy; no remote attestation.
- Test-covered only; no VM drill or primary-machine installation was performed.

## Consequences

Operators can opt into bounded, audited self-heal of the CUSTOS baseline while
installers remain protected by the advisory lock. Automatic repair of non-CUSTOS
state and health-confirmed restart remain open.
