# ADR-0266 — CUSTOS SELF-04 fixed peer-service restart

Status: Accepted (2026-12-04)

## Context

The charter lists `SELF-04` (restart a peer role) but the root executor had no
local service-restart action. Reusing the daemon action bridge was wrong: the
VerlinPark daemon does not control CUSTOS LaunchDaemons, and restarting the root
executor from inside itself is unsafe.

## Decision

Add `SELF-04` with a closed `service` target:

```json
{"kind":"service","service":"core"}
```

Allowed services are `root-monitor`, `core`, `warden`, `anchor`, and `sentinel`.
The root executor itself is deliberately not representable.

`custos-executor apply --action SELF-04 --service ... --target ... --yes`
verifies the 2-of-3 intent and target commitment, then runs:

1. `launchctl kickstart -k system/<fixed-label>`;
2. `launchctl print system/<fixed-label>`;
3. a local `requested` receipt (`target_kind=service`,
   `postcondition=service_restart_requested`);
4. one root audit entry.

No daemon RPC, network transport, arbitrary PID, or arbitrary label is used.
`apply_action` rejects SELF-04 because it is a local action; the CLI has a
dedicated branch.

## Limits

- `kickstart`/`print` is not a health check or new-PID/start-time proof. The
  receipt says the restart was requested, not that the service is healthy.
- The root executor cannot restart itself (no `root-executor` service target).
- This is an explicitly signed 2-of-3 operator action, not the automatic
  peer-watchdog trigger.
- It does not restart the VerlinPark daemon, GUI helpers, or user LaunchAgents.
- Test-covered only; no VM drill or primary-machine installation was performed.

## Consequences

Operators can restart one fixed CUSTOS peer service through the same signed
action path as other containments, without adding a general launchctl or PID
primitive. Automatic peer recovery and health-confirmed restart remain open.
