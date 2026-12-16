# ADR-0300: Runtime, Context, and Run-Loop Hardening

- **Status:** Accepted
- **Date:** 2026-12-17

## Context

The 2026-12-16 full code audit (`docs/audits/2026-12-16-full-code-audit/01-run-loop.md`
and `08-providers-cache-context.md`) found HIGH/MEDIUM defects in the agent
run loop and context subsystem:

- child-agent `conversation_ids` was empty while the child conversation was
  non-empty, misclassifying the child objective as a compaction summary and
  mutating the live conversation before any boundary was persisted (RL-1);
- cancellation waits could lose a wakeup between checking state and
  subscribing (RL-3), and the parallel read batch did not check cancellation
  during preparation;
- auto-budget pause/resume was not serialized with operator pause/resume, so a
  status write could leave a running session marked `paused` (RL-4);
- plan resume errors left the Leader `running`, skipped steering cleanup, and
  created no durable run record (RL-5);
- the parallel fast path skipped argument aliases/validation, the tool failure
  guard, and contract/effect/journal handling, and shell had no parallel
  eligibility path (RL-6/RL-21, parallel tools feature);
- manual compaction/warm/restore/plan-resume/resume ignored persisted effective
  budgets (RL-8), compaction/warm provider calls mishandled usage, cost caps,
  cancellation/preemption, and early text caps (RL-9/PC-8), failed/empty
  summarization retried every turn (PC-9), and the compaction transcript could
  exceed the summarizer window (PC-10);
- non-Leader compaction wrote session-global `context.compacted` events that
  shadowed the Leader's boundary (PC-2), the delivery-gate nudge desynchronized
  `conversation`/`conversation_ids` (PC-3), canonical and raw `message_prefix_hash`
  values collided in `context.cache` (PC-5), trim-mode structured state was
  dropped on reload/restore (PC-6), summary detection was content-spoofable
  (PC-11), and missing compaction boundaries failed open (RL-10);
- prompt identity selection ignored a run's bound `spec.identity_id` (RL-11)
  and session-less MCP preview/warm granted TOFU trust not present on the real
  run (RL-12).

## Decision

### Conversation id invariants

`conversation` and `conversation_ids` are always index-aligned. When
`conversation_ids` is `None` (child/delegated runs), it is initialized to
`vec![None; conversation.len()]`; an existing vector is padded/truncated to the
conversation length defensively. Every append — assistant, tool result,
steering, memory anchor, user/system notice, parallel batch result — pushes
exactly one id (`Some(stored id)` only when persisted in the top-level
conversation, otherwise `None`). Child-only finalize/focus/CustOS/truncation
notices are not persisted into the top-level transcript. Compaction summary and
structured-state messages are identified by an explicit summary marker
(`Earlier conversation summary (auto-compacted from …)` or the structured-state
start marker) plus a synthetic `None` id, never by raw content alone or by
`conversation_ids.first() == None`. Tool-call ids are normalized/synthesized
once on receipt before persistence so assistant history, journal, events, and
tool results agree on resume.

### Compaction boundary ownership and loading

Only a top-level Leader conversation (`role == Leader`, `depth == 0`) owns the
session-global `context.compacted` event and its durable context checkpoint.
Child/Worker/Manager/Scout/Labour compactions update only their in-memory
conversation, emit a `context.compaction` diagnostic with `scope: "agent"` and
`persistent: false`, and never create checkpoints or shadow the Leader summary.
Persistent events carry `scope: "session"`, `persistent: true`, and agent
fields; restores also carry an explicit session scope.

All compaction work is performed on private copies of the conversation and id
vectors; the caller's vectors are swapped only after a real boundary event
commits (or after the final in-memory child result is known). Early no-op
returns leave the live conversation byte-identical.

Loaders (`conversation_from_events`, `load_conversation`,
`restored_active_messages`) select the newest session-scoped boundary, ignore
legacy agent-only/null-boundary trim events so they cannot hide an earlier
Leader summary, and fail closed when a non-empty `through_message_id` is not
found in stored messages. Trim-mode events inject only the authoritative
structured-state block (`[structured task state - authoritative]`), never an
unverified model summary; summary events inject the stored prefixed summary.
Full-history session restores with a null through boundary explicitly reset to
message zero.

Manual checkpoints only consider session-scoped compaction events, and
checkpoint detail/restore preflight uses prompt assembly in `Preview` mode so a
read-only inspection does not materialize instruction state or emit events.

### Compaction/warm provider call handling

Compaction summaries and cache warms pass the run preemption token to
`stream_chat_preemptible` and race cooperative cancel, preemption, and the idle
timeout around setup and every stream item. Text accumulation is bounded before
append at UTF-8 boundaries (32 KiB compaction / 4 KiB warm); after the cap the
stream continues draining ignored text events to capture provider usage/Done.
Any partial usage (or a stream that started before error/cancel/preempt/empty
output) is settled to the usage ledger with estimated usage when provider usage
is absent. Both paths reserve and settle token and cost budgets, honor
reservation/add-cost cap-exceeded results, and surface exceeded caps. A
failed/empty sync summary is remembered in `CompactionRuntime` (including a
run-level cooldown marker) and falls back to trimming at the compaction
threshold instead of calling the summarizer every turn; the transcript builder
bounds each tool-call argument and enforces the total token budget even for the
newest message.

### Parallel tool eligibility and shell semantics

The parallel fast path expands read-only eligible tools to include
`fetch_url`, `web_search`, `search_sources`, `data_query`, `read_pdf`,
`read_image`, `read_document`, `archive_list`, `media_info`, and `tool_help` in
addition to the existing read/git/code/output tools. `shell` is eligible only
when every shell call in the batch sets input `parallel: true`, its risk
assessment is at most `WorkspaceWrite`, and every sibling is also
parallelizable; otherwise the entire batch falls back to sequential dispatch.
Background shell (`background: true`) remains a normal shell call and returns
its supervised process id immediately.

Before any parallel call executes, the run loop performs the same parse,
documented alias normalization, schema validation, role/skill/config checks,
risk assessment, contract preview, and non-consuming approval preview as the
sequential path. Any shape/eligibility failure falls back to sequential before
mutating state. Journal duplicate-write checks run read-only; if any call is a
journal replay, the entire batch falls back to sequential. The second pass
evaluates the real approval broker and contract authorization once per call and
fails closed on a non-Allow outcome. Each call then runs
`prepare_tool_effect_gate` (journal intent, effect replay/blocked/proceed) and
its output is settled/completed with `finish_tool_call`, preserving effect
receipts, journal completion, `tool.finished` payloads, and agent fields. Shell
calls are not exempt from effects or journaling.

The batch subscribes to cancellation before asynchronous preparation, checks
the borrowed cancellation value after subscribing and again before spawning,
honors task pause/cancel checks, and on cancellation/preemption/join error
aborts and cleans up every prepared journal intent/effect receipt with a
synthetic bounded `tool.finished` result. Results are shaped as one turn batch
and processed in original provider call order; shaped parallel outputs feed
`ToolFailureGuard` and emit the same `agent.tool_failure_loop` stop. Pre-gate
override outputs (effect replay/blocked/classification failure) are returned in
order without execution; an UNKNOWN effect receipt on a duplicate journal
replay keeps the blocked-effect error contract. `turn_tool_bytes` shaping is
applied to the batch.

### Budget wiring and shared construction

`load_session_budget` is the single constructor for run/manual entry paths:
it loads `Engine::session_budget`, applies effective token/cost/time limits
(including hard-cap ceilings), unlimited flag, scaling slots, cumulative
elapsed time, and persisted remaining wall clock. `run_agent`,
`run_plan_resume`, manual compaction, manual cache warm, context restore
preflight, and the resumed-run journal snapshot all use it. Auto request-fit
(`ensure_request_fits`) applies token, cost, and time checks to every role,
including the top-level Leader; cost fitting uses a conservative request-cost
estimate before a forecast exists, and the Leader's request-fit time guard only
protects the last second because `before_turn` owns the cumulative runway
extension. Auto request-fit/extension runs before automatic compaction so an
extended budget is available to compaction in the same turn.

### Pause/resume and run-lifecycle serialization

Auto-budget pause takes `RunControl.finalized` around its control-state,
event, and persisted `paused` status write, matching operator
`AgentService::pause`/`resume` and `finalize_session`. After a pause/resume wait
returns, the run re-asserts session (and acting-agent) status `running` when the
control is not paused/cancelled/preempted, repairing any operator resume race.
Pause failures log status-update errors instead of swallowing them. Plan resume
marks the Leader failed on errors, cancels pending steering on every exit,
records a durable run journal for plan execution, and finalizes it according to
the outcome. Early budget-exhausted exits route through `finalize_session`.
Run-journal terminal write failures emit a diagnostic event and surface as an
error to the caller when the run otherwise succeeded. Service/plan spawn
wrappers log/record status, event, finalize, and journal-completion failures
instead of discarding `let _ =` results. Unattended sessions are checked
against the CUSTOS `Unattended` gate at `start_inner` and `resume_run_inner`
after the dispatch gate.

### Identity, MCP preview, and continuity telemetry

Prompt identity resolution and `resolve_run_identity` prefer a valid bound
`spec.identity_id` (active/idle, same project/role, non-imported, live
assignment when assignments exist) before falling back to role/title/
department selection, so same-title identities cannot swap prompts/memory.
Session-less MCP discovery for cache plan/warm/checkpoint previews reads
existing project pins without syncing or creating pins and treats unpinned
tools as `Unverified` (excluded), matching the first real run's synced
unverified result.

`context.cache` uses `message_prefix_hash`/`previous_message_prefix_hash`/
`append_only` for the canonical chain snapshot required by
`MessagePrefixSnapshot::from_event_payload`; the legacy raw-list tracker values
are stored under `raw_message_prefix_hash`/`raw_previous_message_prefix_hash`/
`raw_append_only` (and raw counts). The legacy cache tracker is seeded from the
raw field when present, preserving both continuity proofs across resume.
Continuity seeding scans a larger bounded cache-event window (1,000), compaction
cache-epoch telemetry records the before/after comparison explicitly, metrics
events after a committed boundary are best-effort, cache-audit ordinary-call
totals/findings exclude warm calls, and prompt section store errors propagate
(fail closed) rather than silently dropping sources, skills, or memory.

## Consequences

- Compaction boundaries, child conversations, and resumed prompts are
  consistent and index-aligned; no child trim can hide the Leader summary.
- Parallel read/shell batches retain approval, contract, effect, journal,
  cancellation, failure-guard, ordering, and cleanup parity with sequential
  dispatch. `shell` with `parallel: true` can overlap with eligible siblings;
  non-parallel or higher-risk batches remain sequential.
- Budget gates use persisted effective state across manual and resume paths;
  provider calls for compaction/warm account partial usage and respect
  cancellation/preemption and cost caps.
- Remaining audit items outside this change: provider-side PC-1/PC-4/PC-7/
  PC-12–PC-17/PC-27/PC-28, dispatch sync-store/contract-mutation/head-commit
  effect-context details in `agent/dispatch.rs` (outside the parallel-helper
  ownership boundary), legacy tool-pin/instruction invalidation (PC-19 usage
  versioning), some low-priority context checkpoint ordering/CHAR-vs-BYTE
  cleanup (PC-29/PC-30), and full failpoint injection tests for every service
  error branch. Existing reservation equality tests and the unattended
  `run_team_plan` gate fixture need coordinator alignment with the budget
  settle hardening and the new start/resume CUSTOS gate.
