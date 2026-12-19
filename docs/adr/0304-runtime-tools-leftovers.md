# ADR-0304: Runtime, Tool, and Context Audit Leftovers

- **Status:** Accepted
- **Date:** 2026-12-17

## Context

The 2026-12-16 full code audit left several MEDIUM/LOW items open after
ADR-0300: browser/computer helper locks were not preemptible (TL-12), browser
snapshot-generation validation raced the GUI lease/helper mutex (TL-11),
`run_script` did not observe pause/task pause between host calls and skipped
outer completion bookkeeping on cancellation (TL-13), approval/effect dispatch
had sync store reads, pre-gate contract mutation accounting, silent empty
effect context on git failure, duplicate `Blocked` receipts collapsing to
journal success, and watch-value-less cancellation (RL-14/15/23 leftovers),
pinned core instructions never picked up shipped safety/recipe changes
(PC-19), manual checkpoint/restore ownership checks were incomplete (PC-20),
`*_CHARS` context fields were byte-truncated with a stale 16 KiB comment
(PC-29), and checkpoint timestamp ordering/validation had malformed-event edge
cases (PC-30).

## Decision

- Browser and computer helper acquisition (`ensure_helper`, existing-helper
  liveness checks, and the helper mutex) no longer blocks a preempted action.
  `existing_helper` uses `try_lock` and treats a busy helper as alive;
  `ensure_helper` and helper-mutex waits are raced against the current tool
  preemption token, returning typed preemption, releasing the GUI lease, and
  never shutting down a helper owned by another action. Browser snapshot
  generation is revalidated under the GUI lease and helper mutex immediately
  before dispatch, and snapshot state is updated while the helper mutex is
  still held. The browser helper protocol does not carry an expected generation
  field, so daemon-side validation under the lock remains authoritative; a
  Swift helper protocol extension would be a separate change.
- `run_script` checks cooperative pause/task-pause/cancellation/preemption
  before each inner host call through a shared boundary gate. When a script is
  cancelled, the outer dispatcher completes effect/journal/`tool.finished`
  bookkeeping with a typed `SCRIPT_CANCELLED` result before returning
  `Cancelled`.
- `authorize_tool_call` runs CUSTOS containment probes and the approval broker
  on `spawn_blocking`; the bounded non-consuming parallel preview remains
  documented as a deliberately bounded synchronous read. Contract mutation
  deltas are returned from authorization and recorded only after the effect
  gate allows execution (not replay/blocked/denial). A worktree head
  lookup failure fails closed instead of using an empty effect context.
  Duplicate journal replays preserve `EffectPrepare::Blocked` receipts as the
  blocked-effect error contract, including within Code Mode inner calls.
  `wait_for_approval_with`/`wait_for_question` inspect the watch value on
  `changed()` and ignore stray false transitions.
- Built-in core instruction sections (`core/charter`, `core/recipes`) are
  content-versioned: unchanged candidate bytes reuse the pinned blob and keep
  the prefix stable with zero blob writes; changed built-in bytes replace the
  pinned section and record a bounded `core_instruction_changed` rebuild
  diagnostic. No schema change is required and existing rows remain compatible.
- Manual checkpoint selection and restore preflight reject agent-scoped or
  legacy non-Leader compaction boundaries when the source compaction event is
  observable; checkpoints also verify session ownership. Preflight/detail stay
  in `Preview` mode and do not materialize instruction state.
- Context checkpoint `*_CHARS` fields (label, goal) are character-truncated;
  byte-bounded fields keep byte caps, and the structured-state comment matches
  the 8 MiB authoritative-text cap. Checkpoint `created_at` is validated as
  RFC3339 at write boundaries; replay ordering maps invalid timestamps to the
  same `i128::MIN` key as SQLite `julianday()` NULLs with an id tie-break, and
  malformed checkpoint events still fail rebuild/replay closed.

## Consequences

- GUI preemption is prompt even while another action holds a helper, and stale
  browser refs fail closed after queuing. Tests cover stale-generation
  revalidation under the helper lock and preemption while waiting on both
  browser and computer helper mutexes.
- Script pause/cancel boundaries and cancelled outer bookkeeping are explicit;
  script boundary behavior has unit regression tests.
- Contract mutation budgets no longer leak on replay/blocked effects, effect
  scope never collapses to an empty head silently, and approval waits ignore
  non-cancelling watch updates.
- Shipped safety-rule changes reach long-lived sessions on the next run while
  unchanged sessions remain cache-stable.
- Remaining limits: browser helper protocol still lacks authoritative
  generation validation (daemon lock revalidation is used); checkpoint
  ownership inference depends on the source compaction event remaining in the
  bounded recent-event window and protocol checkpoint rows still have no
  explicit agent/role field; malformed legacy checkpoint events remain
  fail-closed rather than partially skipped.
