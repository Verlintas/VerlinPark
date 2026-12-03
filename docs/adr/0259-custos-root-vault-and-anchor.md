# ADR-0259 — CUSTOS root-owned baseline vault and local generation anchor

Status: Accepted (2026-12-04)

## Context

The Advanced installer already creates root-owned helper binaries, LaunchDaemon
plists, keys, audit state, and a monotonic epoch. There was no root-owned
baseline copy for a future self-heal path, and no signed binding between the
installed generation and those files. The `vp-custos` hash vault is user-owned
and protects the Observer/launchd files; it is not a root Advanced baseline.

## Decision

### Baseline vault

The installer now writes a root-owned content-addressed vault:

- `vault/` and `vault/blobs/` are `0700 root:wheel`;
- each installed helper binary, each LaunchDaemon plist, `install.json`, and
  the epoch file are read after installation; the mutable audit log is created
  but deliberately excluded, because restoring it would erase audit entries;
- each source is stored as `vault/blobs/<sha256>` with mode `0400`;
- `vault/manifest.json` (`0600`) lists `{path, sha256, mode}` entries, install
  id, epoch, creation time, install key id, and an install-key Ed25519
  signature over canonical manifest JSON.

The manifest is bounded (64 entries, 64 KiB). Verification checks the manifest
signature/key id, every entry's path/mode, the current source hash, and the
content-addressed blob hash. This detects drift but never restores it.

### Local generation anchor

`state/anchor.json` (`0600`) records the install generation (`epoch`), the
manifest SHA-256, the update time, install key id, and an install-key Ed25519
signature. Verification requires the anchor generation/epoch to equal the
manifest epoch and the anchor manifest hash to equal the manifest bytes.
Upgrades rewrite the vault manifest and anchor with the new epoch; blobs are
content-addressed and reused when unchanged.

### Verification and removal

`custos-install verify` verifies the vault/anchor when either exists. A legacy
installation with neither file remains valid; a partial vault/anchor is an
issue. Uninstall removes the anchor and the whole vault tree, so a later
reinstall does not see stale pre-existing targets.

## Limits

- This is baseline storage and drift detection, not automatic self-heal or
  restore. No action rewrites a drifted binary/plist from the vault yet.
- The anchor is local and signed by the install key. Root can rewrite the vault,
  anchor, and audit; ADR-0247 treats root as outside the guarantee. There is no
  remote transparency log or escrow.
- The anchor does not cover the audit head; audit rollback remains detectable
  only within the hash chain itself.
- No key rotation/revocation or cross-host replication.
- Test-covered only; no VM drill or primary-machine installation was performed.

## Consequences

A successful install now leaves a signed, root-owned baseline and a signed
generation anchor that later verification can check without trusting the
installer process. This closes the root-vault/anchor wiring gap while leaving
self-heal and external anchoring open.
