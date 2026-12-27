# ADR-0346: More Core and Store Monolith Splits

## Status

Accepted — 2026-12-27.

## Context

The workspace source-governance gate limits ordinary Rust source files to 3,000
lines. `vp-core` still had oversized `agent`, `diagnosis`, and code-intelligence
modules, while `vp-store/src/store.rs` remained a large mixed projection and
mapping unit. Large files made ownership, review, and future defect isolation
harder without adding runtime value.

## Decision

Keep the existing public paths and behavior, but partition the implementations
into same-domain child files. The parent files retain imports, API-facing
definitions, and direct `include!` boundaries so private item visibility and
existing call sites remain unchanged. Agent budget logic, diagnosis scanning and
graph logic, and code indexing/dependency logic have dedicated child files.
The store implementation body is divided into three ordered child chunks under
`crates/vp-store/src/store/`; the chunks are included directly in the parent so
the original module scope and private helpers are preserved.

The workspace governance allowlist no longer grandfathered the four split
parents. Child files remain subject to the normal 3,000-line cap.

## Consequences

The split is structural only: no scheduling, storage, authorization, protocol,
or tool behavior changes. Future edits have smaller ownership units and the
governance test prevents regression. The store chunks are intentionally ordered
because several private helpers share the parent module namespace.
