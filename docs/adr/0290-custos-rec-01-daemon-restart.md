# ADR-0290: CUSTOS REC-01 daemon restart (root-local launchctl)

- Status: Accepted (2026-12-16)
- Related: ADR-0247 (CUSTOS v2), CUSTOS charter REC-01/REC-02, ADR-0289

## Context

The CUSTOS charter defines L4 `REC-01` (restart the daemon through launchd and
expect a healthy/new pid) and `REC-02` (restore a verified backup with an atomic
fresh-directory swap). Both were unimplemented. `REC-02` is destructive and
explicitly VM-validated; a wrong implementation could destroy operator data.

## Decision

Implement `REC-01` as a closed root-local action, mirroring `SELF-04`:

- Add `CUSTOS_ACTION_REC_01 = "REC-01"`; the `Daemon` target accepts it and
  `RootAction::Rec01` is a local action (no daemon RPC).
- `apply_local_daemon_restart` verifies the 2-of-3 intent, requires a `Daemon`
  target, and runs `launchctl kickstart -k gui/<owner_uid>/com.verlinpark.daemon`
  then `launchctl print ...` as root (root may target the GUI domain directly).
  The daemon owner uid is a separate `--daemon-uid` input, not the root install
  uid. It records a `daemon_restart_requested` receipt and a hash-chained audit
  entry.
- `custos-executor apply --action REC-01 --daemon ... --target ... --yes` and
  `custos-role sign --action REC-01` accept it. Arbitrary launchd labels are not
  targetable; the label is the fixed `com.verlinpark.daemon`.

`REC-02` remains **unimplemented**. It needs backup-repository and anchor
verification, an atomic data-directory swap that preserves the corrupt original,
and a VM drill. It stays an explicit V1 blocker rather than a rushed, untested
data-destructive path.

## Consequences and limits

- `REC-01` requests a launchd restart; it does not itself prove the new process is
  healthy. Health/new-pid is the operator/VM postcondition, matching `SELF-04`.
- No VM drill was performed in this slice; root actions are unit-tested with a
  fake runner but not host-validated.
- `REC-02` still requires the disposable-VM decision; V1 does not claim L4 is
  complete.

## VM drill (2026-12-16)

A disposable `tart` macOS Sequoia VM was cloned from
`ghcr.io/cirruslabs/macos-sequoia-base` and the ring installed via
`scripts/custos-advanced-selftest.sh --skip-build --keep-installed` (82 checks).
The user LaunchAgent `com.verlinpark.daemon` was installed for uid 501, then a
2-of-3 (core+warden) REC-01 intent was signed, combined, and applied:

- receipt `status: requested`, `target_kind: daemon`,
  `postcondition: daemon_restart_requested`, receipt + audit seq 3.
- daemon pid changed 1746 -> 1797 and reported `state = running`.

The drill found four defects that the fake-runner unit test did not: REC-01 used
the root install uid instead of the daemon owner uid; `--daemon-uid` was parsed
after leftover rejection; `launchctl asuser <uid> kickstart` treated `kickstart`
as an executable; and a redundant `--daemon-uid` parse consumed the flag to 0.
All four are fixed and the drill now passes. REC-02 remains open and VM-gated.
