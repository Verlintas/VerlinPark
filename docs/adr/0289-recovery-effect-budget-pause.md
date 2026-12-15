# ADR-0289: Pause recovery when effect receipts block integration under budget pressure

- Status: Accepted (2026-12-16)
- Related: ADR-0194 (effect receipts), ADR-0237 (completion reserve), V1-D05

## Context

V1-D05 (Run C) showed that a session can burn its remaining allowance on
Leader recovery turns after an unresolved effect receipt blocks integration: no
mergeable result is possible until an operator reconciles the receipt, but the
resource governor only paused on hard caps and completion reserve. With no
pending work the completion reserve can be zero, so nothing stopped the run
before it hit the hard cap with no merged result.

## Decision

Add `effects_blocked` to the deterministic resource governor inputs and carry
it through both decision paths:

- `ResourceSnapshot` gains `effects_blocked` (serde default), populated from
  the effect read `session_resources` already performs.
- `resource_governor_turn_decision` sets it from `session_effects(..).blocked`;
  `resource_governor_decision` reuses the snapshot value.
- `resource_governor_action` returns `defer` / `recovery_blocked_effect_unknown`
  when `effects_blocked` is true and any of `money`, `tokens`, or `time` is at
  `soft_limit` or `hard_limit`. The rule is profile-independent and runs after
  the hard-cap and attention checks, before the completion-reserve block.

A healthy-budget session with blocked effects does **not** pause, so the Leader
can still attempt `effect_reconcile`. The existing turn-pause applicability
(Verifier and internal auto-approve repair excluded) is unchanged, and the pause
uses the existing `session.resource.paused` event with the new reason.

## Consequences

- An effect-blocked session under economic pressure pauses at the next turn
  boundary instead of spending down to the hard cap.
- The operator still must reconcile (`effect.reconcile` / `vp effect-reconcile`)
  or top up; the pause does not retry, merge, or bypass any gate.
- Repeated non-effect integration-block loops remain bounded by the merge-queue
  retry caps and the existing no-progress governor, not by this rule.
- This is a deterministic turn-boundary pause, not exactly-once accounting or a
  guarantee that no allowance is spent before the boundary is reached.
