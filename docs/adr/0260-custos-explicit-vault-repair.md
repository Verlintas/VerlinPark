# ADR-0260 — CUSTOS explicit vault repair

Status: Accepted (2026-12-04)

## Context

ADR-0259 added a signed root-owned baseline vault and a verification path.
Verification detects drift, but an operator had no bounded way to restore a
tampered or missing installed baseline file from the vault.

## Decision

Add an explicit `custos-install vault-repair --yes` command backed by
`repair_installation`.

### Preconditions and scope

1. Read and validate the install record and install public key.
2. Verify the signed vault manifest and local generation anchor, and verify
   every content-addressed blob hash before touching any source.
3. Build restore candidates only for sources that are missing or whose current
   SHA-256 differs from the manifest.
4. Every manifest path must be absolute, contain no `..`, and start with the
   Advanced root, the LaunchDaemon directory, or the role state root.
5. A symlink, directory, or other non-file target is refused rather than
   replaced.

### Repair

Each candidate is restored from the verified blob with the manifest mode and
`root:wheel` ownership through the existing atomic write path (temporary file,
fsync, rename, chmod/chown). The command reports entries, repaired paths, and
unchanged count. It never restarts a service automatically; a repaired binary
or plist requires an explicit service restart.

A blob-corrupt vault fails before any write. Each file is individually atomic;
a later failure can leave earlier files repaired, and rerunning the command is
idempotent.

## Limits

- This is explicit operator repair, not automatic self-heal. The monitor does
  not invoke it.
- It verifies the vault and anchor with the install key; root can still rewrite
  both, and there is no remote transparency log or escrow.
- It does not repair the SQLite database, Git worktrees, audit chain, or any
  file outside the three allowed roots.
- It does not restart LaunchDaemons or prove the repaired binary is the
  currently running image.
- Test-covered only; no VM drill or primary-machine installation was performed.

## Consequences

An operator can now recover a drifted installed helper, plist, install record,
epoch, or audit-log baseline from the signed vault without granting a general
file-write primitive. Automatic self-heal and service restart remain open.
