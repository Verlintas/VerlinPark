# ADR-0330: Approval, Parallel Runtime, and Context Regression Fixes

Date: 2026-12-22

Status: accepted

## Context

The regression review found that the parallel shell fast path admitted
workspace-mutating commands, bypassed mutation accounting, and evaluated the
authoritative approval broker on a Tokio worker. It also found that bounded
event loading selected the oldest window and that supervisor denial resolution
could leave an approval pending when persistence failed.

## Decision

Parallel shell execution is restricted to a bounded syntactic read-only
allowlist. Redirection, background execution, command substitution, chaining,
and mutation-capable commands remain sequential. This is deliberately
conservative because shell has no trusted disjoint write-scope declaration;
sequential dispatch therefore remains the path for all mutation accounting.

Authoritative parallel approval evaluation uses `spawn_blocking`, matching the
sequential broker boundary. Supervisor denial resolution is fail-closed: a
resolution failure emits a bounded diagnostic, keeps the effective decision
denied, and does not wait on the operator receiver.

Bounded event queries select the newest rows and return that bounded set in
chronological order, preserving existing consumer expectations. Rebuild
validates approval-template expiry timestamps and maximum lifetime but retains
naturally expired templates as inactive audit state.

## Consequences

Shell calls that mutate files, commit, or start background processes lose
parallel latency but retain deterministic journal, effect, and contract
accounting. Expired approval templates remain inspectable after rebuild and do
not become active merely because they were restored. The shell read-only gate
is syntactic and intentionally does not claim to prove arbitrary shell safety.
