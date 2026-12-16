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
  target, and runs
  `launchctl asuser <uid> kickstart -k gui/<uid>/com.verlinpark.daemon`, then
  `launchctl asuser <uid> print gui/<uid>/com.verlinpark.daemon`. It records a
  `daemon_restart_requested` receipt and a hash-chained audit entry.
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
