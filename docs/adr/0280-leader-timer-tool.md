# ADR-0280: Leader timer tool over deferred continuations

- Status: Accepted
- Date: 2026-12-09
- Revised: 2026-12-10 (management actions and recurrence)

## Context

Agents often need to wait for an external condition: a deploy, a CI run, a
remote job, or a wall-clock deadline. Sleeping inside a tool call wastes a
Worker/Labour slot, blocks the run loop, and can hit shell/tool timeouts. The
runtime already has persisted session continuations (`session.defer`) that wake
an idle session on a deadline or watched plan-task settlement. An agent also
needs to inspect and cancel its own reminders without asking the operator.

## Decision

Add a Leader-only `timer` tool over deadline continuations:

- `action=set` (default) creates a timer. Input: `seconds` (30–604800), `note`
  (1–1000 characters), optional `label` (≤100), optional `every_secs`
  (30–604800), and optional `max_runs` (1–100, default 10, requires
  `every_secs`).
- `action=list` returns bounded timer rows (up to 50) with id, label, note,
  status, deadline, recurrence, and run count. It reads existing continuation
  rows and never changes state.
- `action=cancel` cancels one active timer by `timer_id` or `label`; both may be
  supplied and must match. Terminal rows cannot be cancelled.
- Body: `[timer] <note>` or `[timer:<label>] <note>`; the label is the
  idempotence key for active timers.
- Limits: at most 8 active (`pending|ready|delivering`) timer continuations per
  session; a duplicate active label is rejected; attempts are bounded to 3.
- The tool never sleeps, never holds a Worker/Labour slot, and never creates a
  plan task. Delivery uses the normal deferred-continuation path: the session
  must be idle, the continuation is persisted and event-backed, and delivery is
  cooperative (a live run is not interrupted).
- A repeating timer creates one deadline-only child after each successful
  delivery, up to `max_runs`. Cancelling the current row stops the series
  because no child exists until delivery.
- Permission classification is read-only/runtime-managed, consistent with
  `todo_write`; it creates no workspace write and no external effect.
- The tool is Leader-only. Manager keeps the read-only orchestrator surface and
  does not receive it; Worker/Labour/Verifier/Scout do not receive it.
- `timer` is part of the Leader tool bundle and the runtime role surface, so
  task contracts and the frozen bundle see the same membership. The Leader
  bundle target is 52 tools.

## Limits

- A timer is a reminder, not a scheduler guarantee: delivery waits for the
  session to become idle and can be delayed, cancelled, or fail after bounded
  retries.
- Recurrence is delivery-relative, not cron: the next deadline is scheduled from
  the delivery transaction, missed intervals are not replayed, and there is no
  project-wide or cross-session schedule.
- It does not allocate budget or capacity and cannot bypass approvals,
  contracts, the sandbox, the Verifier, or the Integrator.
- The active-timer count and label check are same-host SQLite reads; they are
  not a cross-host lock. Concurrent creates can briefly exceed the soft active
  count by one. `list` is capped at 50 rows and reports truncation.
- Timers are session-scoped; project-wide or cross-session reminders are not
  implemented.
- `vp timers <session>` / `vp continuations` expose timer rows to the operator;
  there is no separate timer inbox.

## Verification

- Unit tests: action parsing (set/list/cancel), timer id/label cancellation,
  input bounds (30–604800 seconds, note ≤1000, label ≤100), recurrence bounds,
  `max_runs` requires `every_secs`, unknown action rejection, body/label/note
  parsing, and active-row filtering.
- Agent run tests: a Leader `timer` call creates a pending `[timer:deploy]`
  continuation with the note; list/cancel produces structured `set`/`list`/
  `cancel` results and leaves one cancelled row; a repeating timer records
  `every_secs`/`max_runs`; a duplicate active label is rejected with
  `INVALID_ARGUMENT`; a due timer continuation is marked ready and delivered
  as a deferred user prompt, not a sleeping tool call.
- Tool bundle tests pin the Leader/orchestrator membership, catalog ordering,
  and target limits; the role-surface matrix includes `timer` for Leader only.
