# ADR-0279: Bounded agent focus nudge

- Status: Accepted
- Date: 2026-12-08
- Revised: 2026-12-10 (session evidence snapshot)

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
  write scope (or spec scope), up to five acceptance items, a fixed evidence
  rule (use tools before claiming results; never claim tests, commits, or
  merges that were not run or created), and a deterministic session-level
  evidence snapshot.
- Evidence snapshot: readiness level, latest test kind/status with `FAILED`
  for a failing test, Verifier label, latest merge status, up to two blockers,
  session changed-path count, and open-task count. It comes from the existing
  read-only `session_readiness` projection. A readiness read failure omits the
  snapshot; a missing field is omitted rather than guessed.
- Bound: 1,200 characters.
- Emit `agent.focus_nudge` with turn, cadence, task id, `evidence_level`,
  `latest_test_passed`, and `evidence_blockers` count; the prompt text is in
  the persisted system message, not the event.
- No provider call, plan change, budget/capacity change, approval, tool schema,
  or authority is added. Verifier and Scout runs are excluded.

## Limits

- The nudge is a reminder, not a correctness or hallucination guarantee.
- The cadence is a heuristic; it adds tail tokens and can be disabled.
- It does not verify claims or change task state. The snapshot is session-level
  readiness evidence, not a task-local view: Worker/Labour changed paths are
  not represented, and a stale test-cache row may lag the latest commit.
- The snapshot is best-effort read-only context; a readiness error or missing
  source silently omits fields and never fails the run.
- It is not a timer and does not wake an idle session. Scheduled wake/reminder
  remains a separate deferred-continuation design.

## Verification

Covered by an AgentService run test: eight tool turns produce exactly one
`agent.focus_nudge` at turn 7 with cadence 6, the event carries evidence
metadata, and the persisted system message contains `[focus]`, the session
evidence snapshot, and the evidence rule. Unit tests pin `FAILED` test labeling,
blocker/open-task counts, absent-field omission, and the 1,200-character bound.
No provider, plan, budget, or tool schema change is involved.
