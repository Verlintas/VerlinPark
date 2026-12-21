# ADR-0325: Split six `vp-core` monoliths

- Status: Accepted
- Date: 2026-12-21

## Context

Six `vp-core` modules exceeded the workspace's 3,000-line source governance limit. Most of the excess was concentrated in inline tests, while the production implementation also combined cohesive concerns in one source file.

## Decision

Each module now has a same-named directory and a thin parent that re-exports the existing API. Production implementation is in `implementation.rs`; inline test modules moved intact to `tests.rs`. This keeps call sites stable and makes both implementation and test source independently visible to workspace size governance.

The six modules are `tool_bundle`, `team_template`, `run_journal`, `prompt_cache`, `contract`, and `forge`. Their allowlist entries are removed because each parent is now below 3,000 lines. No behavior or public protocol is intentionally changed.

## Consequences

The source files are smaller and tests remain colocated with each module. Future work should split `implementation.rs` further if it exceeds 3,000 lines. Rust tests and workspace checks validate the mechanical move.
