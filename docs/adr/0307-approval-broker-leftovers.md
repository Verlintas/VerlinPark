# ADR-0307: Approval broker leftovers

## Status

Accepted — 2026-12-20

## Decision

Supervisor reviews reserve token and USD budget before the provider call and
settle observed or bounded estimated usage on success, failure, and timeout.
Reviewer output is redacted and bounded, and must be one strict JSON object
with a non-empty reason. Resolution events carry additive actor and reviewer
identity fields while preserving the existing protocol shape.

Imported sessions are read-only for approval creation/resolution and are
excluded from the pending approval queue. Manifest restore validates approval
grant/template/audit bounds before replacing the projection. Current approval
denials take precedence over duplicate journal replay, Scout policy violations
are explicit denials, and supervisor selection requires a live, related,
acyclic parent lineage.

Parallel read-only eligibility explicitly permits bounded remote reads; the
normal approval, contract, effect, and deadline checks remain authoritative.

## Limits

These guarantees are local SQLite/runtime guarantees. Provider calls are not
exactly-once. A failure without provider usage is charged a bounded estimate
only after streaming begins. Parallel batches still abort closed when policy
changes between preview and real evaluation.
