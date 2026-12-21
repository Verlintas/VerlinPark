# ADR-0320: Approval review accounting and resolution tests

## Status

Accepted

## Context

Supervisor approval review is a bounded provider call. It reserves token and
cost budget before the call, settles the reservation with provider usage (or a
bounded estimate when usage is absent), records review usage, and falls back to
the operator on provider failure, timeout, invalid replies, or budget denial.
Approval resolution is also raced by operator decisions and timeout expiry.

## Decision

Keep the review accounting and resolution paths deterministic and fail closed.
Regression coverage must verify strict review reply parsing, supervisor lineage
rejection for cross-session and duplicate identity records, and SQLite's
conditional pending-row update under concurrent operator and timeout attempts.
Provider usage, budget reservation, and failure-audit end-to-end coverage stays
with the existing agent test harness because `AgentConfig` and `SessionBudget`
are private to the agent module.

## Evidence

The owned tests assert that malformed or ambiguous review replies are rejected,
lineage cannot cross sessions or reuse an identity, and exactly one concurrent
resolution wins with one matching `approval.resolved` event. Existing agent
tests cover the live supervisor approval path and review audit decision event.
