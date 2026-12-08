# ADR-0280: Leader timer tool over deferred continuations

- Status: Accepted
- Date: 2026-12-09

## Context

Agents often need to wait for an external condition: a deploy, a CI run, a
remote job, or a wall-clock deadline. Sleeping inside a tool call wastes a
Worker/Labour slot, blocks the run loop, and can hit shell/tool timeouts. The
runtime already has persisted session continuations (`session.defer`) that wake
an idle session on a deadline or watched plan-task settlement.

## Decision

Add a Leader-only `timer` tool that creates one deadline continuation:

- Input: `seconds` (integer, 30–604800), `note` (1–1000 characters), optional
  `label` (≤100 characters).
- Body: `[timer] <note>` or `[timer:<label>] <note>`; the label is the
  idempotence key for active timers.
- Limits: at most 8 active (`pending|ready|delivering`) timer continuations per
  session; a duplicate active label is rejected; attempts are bounded to 3.
- The tool never sleeps, never holds a Worker/Labour slot, and never creates a
  plan task. Delivery uses the normal deferred-continuation path: the session
  must be idle, the continuation is persisted and event-backed, and delivery is
  cooperative (a live run is not interrupted).
- Permission classification is read-only/runtime-managed, consistent with
  `todo_write`; it creates no workspace write and no external effect.
- The tool is Leader-only. Manager keeps the read-only orchestrator surface and
  does not receive it; Worker/Labour/Verifier/Scout do not receive it.
- `timer` is part of the Leader tool bundle and the runtime role surface, so
  task contracts and the frozen bundle see the same membership. The Leader
  bundle target rises from 51 to 52 tools.

## Limits

- A timer is a reminder, not a scheduler guarantee: delivery waits for the
  session to become idle and can be delayed, cancelled, or fail after bounded
  retries.
- It does not survive as a cron job, does not repeat by default, does not
  allocate budget or capacity, and cannot bypass approvals, contracts, the
  sandbox, the Verifier, or the Integrator.
- The active-timer count and label check are same-host SQLite reads; they are
  not a cross-host lock. Concurrent creates can briefly exceed the soft active
  count by one.
- Timers are session-scoped; project-wide or cross-session reminders are not
  implemented.
- Lost timers are visible through `session.continuations`/`vp continuations`
  and can be cancelled; there is no separate timer inbox.

## Verification

- Unit test: input bounds (30–604800 seconds, non-empty note ≤1000, label
  ≤100) and label parsing.
- Agent run test: a Leader `timer` call creates a pending `[timer:deploy]`
  continuation with the note, and `tool.finished` records success.
- Tool bundle tests pin the Leader/orchestrator membership, catalog ordering,
  and target limits; the role-surface matrix includes `timer` for Leader only.
