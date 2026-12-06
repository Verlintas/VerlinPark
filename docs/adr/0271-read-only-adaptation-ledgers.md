# ADR-0271: Read-only adaptation ledgers

- Status: Accepted
- Date: 2026-12-06

## Context

The runtime can already collect identity performance, usage, plan/task outcomes,
Verifier verdicts, merge results, progress rounds, and tool events. Before the
team is allowed to change its own composition, deliberation policy, or tool
surface, it needs a bounded, honest measurement surface. Two questions are
immediate:

1. What did deliberation/research cost, and is there any evidence it changed
   the plan or outcome?
2. Which repeated tool sequences look like reusable recipes?

Adding either as an automatic controller now would create feedback loops,
Goodharting, and authority widening. The first step is read-only evidence.

## Decision

Add two read-only RPCs and CLI surfaces:

- `session.insight` / `vp insight`: composes `manager.roundtable`,
  `scout.completed`, `progress.round`, plan revisions, role usage, task-queue
  status, Verifier `agent.finished` verdicts, and merge-queue rows into a
  bounded deliberation/team ledger.
- `session.recipes` / `vp recipes`: mines repeated `tool.started` sequences
  into candidate recipes.

Both results set `advisory_only: true` (defaulting true on decode). They append
no event, call no provider, create no worktree, register no tool, and change no
budget, plan, task, approval, effect, Verifier, or merge state. Both routes are
allowed during daemon-wide safe mode.

Definitions and limits:

- Deliberation tokens are **Manager + Scout** input+output tokens. The Leader's
  overall planning usage appears in `usage_by_role` but is not counted as
  deliberation.
- `plan_revised_after_deliberation` compares the latest plan event sequence with
  the earliest roundtable/scout/progress event. It is temporal ordering only,
  never a causal claim.
- Team health counts distinct merged task ids, failed/interrupted tasks, blocked
  tasks, retry slots (`attempts - 1`), Verifier approvals/rejections by the
  `agent_role` field, and merge conflicts. `cost_per_merged_task_usd` is total
  session usage cost divided by merged tasks.
- Recipe mining collapses consecutive duplicate tools, excludes
  delegation/ask/gate/report/artifact/control tools, scans at most 5,000
  `tool.started` events, supports 2–5 step sequences with support 2–10 and a
  1–50 candidate cap, and copies only tool names and argument **key names**.
  Inputs, paths, content, and secrets are never copied.
- Event windows are bounded; truncation is reported. Older sessions are not
  backfilled.

## Consequences

- The team now has a reproducible baseline for deliberation cost, health
  signals, and repeated workflows before any self-optimization is allowed.
- Recipes are proposals, not capabilities. Promotion requires a separate,
  explicit tool-pack design with sandboxing, versioning, tests, and operator
  approval (not implemented here).
- The ledger does not prove that deliberation improved outcomes, that a recipe
  saves tokens, or that a team change is safe. Those require per-round outcome
  attribution and controlled comparisons.
- No cross-session or cross-project mining, no UI, no scheduling, no automatic
  proposal application, and no claim-ledger/freshness fields yet.

## Verification

Covered by protocol default/round-trip tests, pure recipe-extraction tests
(control-tool exclusion, duplicate collapsing, argument-key-only output), an
engine test asserting the RPCs append no events and compute the expected
counts, a daemon route test, and CLI parse/render tests. No provider or live run
is involved.
