# ADR-0333: CUSTOS Presence and root action failure settlement

## Status

Accepted

## Decision

Presence publishes `model_available` and `enrolled` on every state write. The
Swift client refuses activation without an enrolled face and marks camera or
model failures fail closed. The daemon treats an active state with either
health field false as unavailable; `off` and `paused` remain explicit disable
states.

Capture notifications are scoped to the owned capture session or device.
Interruption-ended notifications attempt one bounded session restart and report
failure through the existing fail-closed callback when recovery does not start.
Presence model teardown removes its application observer, cancels tasks,
finishes streams, and stops the camera.

When a local root action fails after its side effect begins, the executor tries
to write a failed receipt and append `action.failed`. If either evidence write
fails, the returned error preserves the original action error and includes each
evidence error. The replay reservation remains retained for operator
reconciliation, and the failed receipt remains discoverable whenever its write
succeeds.

## Consequences

Active Presence cannot advertise healthy protection without a model and owner
enrollment. Receipt evidence failures are visible to callers and status
inspection rather than being silently discarded.
