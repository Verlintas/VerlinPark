# ADR-0343: Further `vp-core` monolith splits

- Status: Accepted
- Date: 2026-12-26
- Scope: structural Rust module organization only

## Context

The durable process supervisor, native computer control, and LSP implementation
had grown beyond the workspace's 3,000-line source-file budget. Their behavior
and public entry points are already relied on throughout the workspace.

## Decision

Split the three modules into same-named child directories while preserving
entry points through re-exports:

- `process_supervisor.rs` becomes a thin public module; implementation and
  inline test modules live under `process_supervisor/`.
- `computer.rs` becomes a thin public module; implementation and inline test
  modules live under `computer/`.
- `tooling/lsp.rs` becomes a thin public module; protocol/server code and the
  query implementation/tests live under `tooling/lsp/`.

No runtime behavior, protocol, event, permission, or process semantics are
intended to change. The workspace module governance allowlist drops these three
paths; all extracted source files must remain at or below 3,000 lines.

## Consequences

- Existing imports continue to resolve through `pub use` / `pub(crate) use`.
- Tests remain in their original Rust module scopes and retain access to private
  implementation details.
- Future changes can be organized by module responsibility without enlarging a
  monolith.
