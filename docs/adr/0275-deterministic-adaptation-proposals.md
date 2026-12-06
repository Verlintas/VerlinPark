# ADR-0275: Deterministic adaptation proposals

- Status: Accepted
- Date: 2026-12-07

## Context

`session.insight` now reports deliberation cost/change and team health, but the
operator still has to interpret it. Turning that ledger into automatic policy,
team, or tool changes would create feedback loops and authority widening. The
next safe step is a deterministic set of advisory proposals derived only from
recorded evidence.

## Decision

Add `AdaptationProposal` rows to `SessionInsightResult.proposals`:

- Rules are fixed and deterministic; no model call is involved.
- Rules cover repeated roundtable proposals, a plan event missing after the
  last round, high deliberation share, Verifier rejections, merge conflicts,
  blocked tasks, and the absence of merged-outcome evidence.
- Each proposal carries a stable id, kind, title, rationale, bounded evidence
  strings, and risk (`low|medium|high`).
- Every proposal sets `auto_applicable: false` and
  `requires_operator_approval: true`. There is no apply endpoint, no policy
  write, no team mutation, and no tool registration.
- At most eight proposals are returned. Evidence values are metric snapshots,
  not causal proof.

## Explicit non-goals and limits

- No automatic hiring, retirement, promotion, transfer, model change, budget
  change, round-count change, tool creation, or prompt change.
- The “high deliberation share” threshold (25%) is a heuristic, not a
  calibrated optimum.
- A repeated proposal set does not prove the round was useless; it only shows
  the text did not change.
- There is no cross-session portfolio optimizer, A/B experiment runner,
  Goodhart check, UI, or agent tool.
- Proposals are advisory and never block or approve work.

## Verification

Covered by the insight engine test (repeated round, Verifier rejection, no
merged tasks produce the expected proposal ids; all are non-automatic and
operator-approval-required; at most eight) and CLI render assertions. No
provider call, event write, or policy mutation is involved.
