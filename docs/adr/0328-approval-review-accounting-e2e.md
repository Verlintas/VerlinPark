# ADR-0328: Approval-review accounting end-to-end coverage

Date: 2026-12-22

Status: Accepted

## Decision

Keep supervisor approval review accounting on the normal `SessionBudget` path
and cover it with provider-backed end-to-end tests. The tests assert that:

- a provider failure after reporting usage settles the reported token and USD
  usage, records an `agent.usage` row, emits `approval.review.failed` with
  `fallback: user`, and leaves the approval pending for the operator;
- a review timeout settles estimated usage and has the same operator fallback;
- a cost reservation failure emits the budget failure audit before calling the
  provider, without spending or leaking a reservation; and
- the successful supervisor-review path persists provider-reported usage,
  including cache-read tokens, as before.

The timeout test uses the existing timeout-parameterized review implementation
through a test-only wrapper so it remains fast while exercising the production
reservation and settlement logic.

## Scope and limitations

These tests verify local reservation and persistence accounting. They do not
claim exactly-once provider execution or remote billing reconciliation. A
failed review remains an operator decision: the approval row is deliberately
left pending unless the surrounding unattended policy explicitly resolves it.
