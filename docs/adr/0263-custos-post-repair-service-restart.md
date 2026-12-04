# ADR-0263 — CUSTOS explicit post-repair service restart

Status: Accepted (2026-12-04)

## Context

`custos-install vault-repair --yes` restores drifted baseline files, but a
repaired helper binary or LaunchDaemon plist does not affect the running
process. Operators had to remember which fixed CUSTOS service to restart.

## Decision

Add `custos-install vault-repair --yes --restart-services`.

After a successful repair, the command maps repaired paths to the closed CUSTOS
service catalog:

- `bin/custos-monitor` -> `com.verlintas.custos-root-monitor`;
- `bin/custos-executor` -> `com.verlintas.custos-root-executor`;
- `bin/custos-role` -> the four role daemons;
- an exact `com.verlintas.custos-*.plist` in the configured LaunchDaemons
  directory -> that label only;
- install record, epoch, and other files -> no service.

For a binary-only change it runs `launchctl kickstart -k system/<label>`. For a
changed plist it runs `bootout` (best-effort), `bootstrap system <plist>`, and
`print`. Labels are fixed, deduplicated, and never derived from arbitrary user
input. The command prints the restarted labels (or returns them in JSON).

## Limits

- This is explicit opt-in, not automatic self-heal.
- It restarts only CUSTOS root services, not the VerlinPark daemon, GUI
  helpers, or user LaunchAgents.
- A successful `kickstart`/`bootstrap` does not prove the new image is healthy
  or that it is the running image; `launchctl print` is the only post-check.
- A repair followed by restart failure leaves the repaired files in place.
- Root can rewrite the vault/anchor; no remote attestation.
- Test-covered only; no VM drill or primary-machine installation was performed.

## Consequences

Operators can repair a baseline file and reload the affected fixed CUSTOS
service in one explicit command. Automatic self-heal and broader daemon
restart remain open.
