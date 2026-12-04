# ADR-0267 — CUSTOS opt-in automatic peer-role restart

Status: Accepted (2026-12-04)

## Context

Manual `SELF-04` can restart one fixed CUSTOS service, but the root monitor did
not detect stale peer-role heartbeats or restart them. The charter expects a
peer watchdog; doing this by default would let CUSTOS restart roles during
intentional maintenance.

## Decision

Add a root-owned policy `state/peer-auto-restart.json` (`0600`):

```json
{"schema":"vp-custos-root-peer-auto-restart-v1","enabled":false,
 "stale_secs":120,"cooldown_secs":300,"updated_at_unix":0}
```

`custos-install peer-auto-restart (--enable|--disable) --yes
[--stale-secs N] [--cooldown-secs N]` writes it atomically. Defaults are 120s
stale and 300s cooldown; bounds are 30–86400s stale and 10–86400s cooldown.

The root monitor checks about every 60 seconds. For each role (`core`, `warden`,
`anchor`, `sentinel`) it reads the fixed heartbeat
`<role_state_root>/<role>/heartbeat.json` and restarts the fixed label when the
heartbeat is missing/malformed, not `alive`, has pid 0, or is older than
`stale_secs`. Cooldown state is in-memory per monitor process. A restart runs
only `launchctl kickstart -k system/com.verlintas.custos-<role>` and `print`,
then appends `peer.restart_requested` audit. After a bounded 500ms observation
it rereads the heartbeat: a new non-zero pid, `alive` state, and fresh timestamp
append `peer.restart_confirmed`; otherwise `peer.restart_unconfirmed`. The root
monitor/executor are never restarted by this path.

## Limits

- Heartbeat age/state is a heuristic, not proof that the role is hung or that a
  restarted process is healthy. Confirmation only means a new live heartbeat was
  observed; it is not a running-image hash or a process start-time proof.
- Cooldown is not persisted across monitor restarts; a monitor restart can
  retry a role sooner.
- It restarts only CUSTOS role LaunchDaemons, not the VerlinPark daemon, GUI
  helpers, or user LaunchAgents.
- No peer-uid/token check or new-PID/start-time proof in this slice.
- Disabled by default; test-covered only, no VM drill or primary-machine
  installation was performed.

## Consequences

Operators can opt into bounded, audited peer-role recovery using fixed labels.
Health-confirmed restart, persisted cooldown, and automatic recovery outside the
CUSTOS role ring remain open.
