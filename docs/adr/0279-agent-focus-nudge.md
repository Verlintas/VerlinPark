# ADR-0279: Bounded agent focus nudge

- Status: Accepted
- Date: 2026-12-08

## Context

Long tool-heavy runs can drift: the agent may forget the active task, write
scope, acceptance evidence, or the rule against claiming untested success.
Existing finalize and Custos notices cover turn exhaustion and external
containment, but there is no periodic, deterministic reorientation.

A model-generated reminder would add cost and could itself drift. A small
runtime message with trusted run context is safer.

## Decision

Before a provider call, on a bounded cadence, append a tail system message
`[focus]` for Leader/Manager/Worker/Labour runs:

- Cadence: every 6 turns by default; `VERLINPARK_FOCUS_NUDGE_TURNS` sets 0
  (disable) or a value clamped to 50. The first turn and the final turn are
  skipped.
- Content: session objective (truncated), task id/title when present, contract
  write scope (or spec scope), up to five acceptance items, and a fixed
  evidence rule: use tools before claiming results; never claim tests, commits,
  or merges that were not run or created.
- Bound: 1,200 characters.
- Emit `agent.focus_nudge` with turn, cadence, and task id; the prompt text is
  in the persisted system message, not the event.
- No provider call, plan change, budget/capacity change, approval, tool schema,
  or authority is added. Verifier and Scout runs are excluded.

## Limits

- The nudge is a reminder, not a correctness or hallucination guarantee.
- The cadence is a heuristic; it adds tail tokens and can be disabled.
- It does not verify claims, inspect evidence, or change task state.
- It is not a timer and does not wake an idle session. Scheduled wake/reminder
  remains a separate deferred-continuation design.

## Verification

Covered by an AgentService run test: eight tool turns produce exactly one
`agent.focus_nudge` at turn 7 with cadence 6, and the persisted system message
contains `[focus]` and the evidence rule. No provider, plan, budget, or tool
schema change is involved.
