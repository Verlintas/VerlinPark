# ADR-0318: Swift browser generation validation

## Status

Accepted

## Decision

The browser helper receives the daemon-selected `snapshot_generation` on every
snapshot and every ref-bearing action. The helper stores the latest generation,
requires snapshots to advance it, and rejects click, type, press, and select
requests whose generation is missing, malformed, or stale before resolving a
DOM ref. The daemon continues to validate generations before acquiring and
dispatching the GUI lease.

Presence also fails closed before entering `ACTIVE` when the face embedding
model is unavailable. It reports `UNAVAILABLE` and keeps the published lock
state asserted until the model is available.

## Rationale

The helper is an independent process and must not trust that a request passed
through the daemon's earlier checks. A helper-side check closes the stale-ref
window created by queued requests and makes the helper protocol authoritative
for DOM actions. Presence cannot provide identity protection without its model,
so the UI must show a degraded state instead of an active claim.
