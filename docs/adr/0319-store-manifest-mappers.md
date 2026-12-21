# ADR-0319: Fail closed at store manifest and row boundaries

- Status: Accepted
- Date: 2026-12-21
- Scope: store row decoding, portable template import, and event mirror durability

## Context

Some stored JSON fields and enum values were decoded with empty/default fallbacks.
That made corrupt execution state look like intentionally empty configuration.
Project manifests already have bounded reads and atomic replacement, while event
mirrors intentionally avoid an fsync for every appended event.

## Decision

Critical program and milestone rows now return conversion errors for malformed
JSON or unknown status values. Bundle template validation checks portable shape
in addition to schema and content hash. Session rehydration refuses a missing
base commit instead of attempting an empty revision. Event mirror append keeps
flush-only durability: SQLite is authoritative and per-event fsync would reduce
throughput; sudden power loss can still lose the newest mirror bytes.

## Consequences

Corrupt critical rows are visible as errors and cannot silently become empty
plans or policies. Existing manifest line and total byte caps remain in force.
The recovery mirror retains its documented power-loss window.
