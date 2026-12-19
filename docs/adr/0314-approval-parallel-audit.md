# ADR-0314: Approval and Parallel Audit Hardening

## Status

Accepted

## Context

The read-only parallel tool path previews approval rules before preparing a
batch, then performs an authoritative broker evaluation. The authoritative
evaluation must remain visible in the same audit stream as sequential
dispatch, and a changed policy must prevent preparation from proceeding.
Supervisor approval review also has bounded, strict reply parsing and lineage
checks for legacy sessions.

## Decision

The parallel preparation pass emits `permission.allowed` for every
authoritatively allowed External or higher-risk call, with the parallel marker
and original call id. A non-Allow authoritative evaluation fails the batch
closed before effect or tool execution. Supervisor tests cover literal
`leader` roots, same-session uniqueness, live parent checks, cycle rejection,
unknown and duplicate reply fields, prose replies, empty reasons, and bounded
reply size.

Approval resolution remains transactional: only a pending row can transition
to approved or denied, so an operator resolution and timeout have one durable
winner and later attempts observe the persisted status.

## Verification

Targeted `vp-core` approval review, dispatch, approval, and rebuild tests pass;
the `vp-store` approval persistence test also passes. The parallel runtime
change compiles through the `vp-core` test build.

## Limits

The parallel policy-change race is fail-closed at the authoritative second
evaluation. Provider failure and timeout accounting remains covered by the
existing review runtime path and should be exercised with live mock-provider
integration fixtures when those fixtures are available.
