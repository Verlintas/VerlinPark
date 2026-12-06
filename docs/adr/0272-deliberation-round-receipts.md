# ADR-0272: Deliberation round receipts

- Status: Accepted
- Date: 2026-12-06

## Context

ADR-0271 added a read-only deliberation ledger, but it could only count
roundtable events and roles. It could not answer: did a later round actually
change the proposal set, what did that round cost, and which round preceded the
accepted plan? Without per-round evidence, "deliberation ROI" remains activity
reporting.

The roundtable already runs Managers in rounds and emits one
`manager.roundtable` event per Manager with the full position text. The missing
piece is a bounded, hash-only receipt per round.

## Decision

Emit one additive `manager.roundtable.round` event at the end of each round:

- `round`, `managers`, `position_chars`
- `proposal_set_hash`: SHA-256 over sorted `title \0 position_hash` lines
- `position_hashes`: bounded per-Manager `{title, hash}` rows
- `changed_from_previous`: true for round 1 or when the proposal set hash
  differs from the previous round
- `plan_revision` at round end
- `usage`: calls, input/output/cache-read tokens, and cost **for the roundtable
  Manager agents**, computed as an after-minus-before delta from the usage
  ledger. Best-effort: a ledger read failure records zeros rather than aborting
  deliberation.
- `started_at`/`finished_at`

The event uses the Leader spec for agent fields; it contains hashes and counts,
never raw positions. Raw position text remains in the existing per-Manager
events.

`session.insight` parses up to 1,000 receipts into per-round rows and adds:

- `receipt_rounds`, `rounds_with_new_proposals`, `repeated_proposal_rounds`
- `receipt_tokens`, `receipt_cost_usd`, `repeated_round_tokens`
- `tokens_per_changed_round` (receipt tokens / changed-proposal rounds)
- `plan_submitted_after_last_round`
- per-receipt `plan_submitted_after` (a plan event exists later)

These are descriptive proxies. A changed proposal is not necessarily a better
proposal, and a plan event after a round does not prove adoption.

## Consequences

- Operators can see whether round 2 repeated round 1 and what the repeat cost.
- The ledger can flag legacy roundtables that have no receipts instead of
  fabricating per-round data.
- The receipt is not a gate, not a quality score, and not a causal estimate.
  It does not change round counts, budgets, models, or plan validation.
- Limits: no per-round test/Verifier outcome linkage yet; no proposal-to-task
  attribution; usage delta depends on the local ledger and may include other
  calls by the same Manager agents during the round; receipts are bounded by the
  scan window; no UI.

## Verification

Covered by the roundtable integration test (two rounds, two Manager positions,
64-character proposal hashes, round-2 `changed_from_previous` true, receipt
usage calls), the engine insight test (receipt aggregation, repeated-round
tokens, tokens per changed round, plan-after flag, no events appended), protocol
round-trip, and CLI render tests.
