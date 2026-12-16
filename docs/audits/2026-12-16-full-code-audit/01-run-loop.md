# Full Code Audit — Agent Runtime & Run Loop

- **Report ID:** `01-run-loop`
- **Date:** 2026-12-16
- **Repository:** `/Users/apple/orca/projects/VerlinPark`
- **Mode:** Read-only production code audit (no source/test/config edits)
- **Auditor:** Subagent audit (OpenCode / DeepSeek V4.1 Flash)

## Scope

Files and modules audited line-by-line:

- `crates/vp-core/src/agent.rs`
- `crates/vp-core/src/agent/run_loop.rs`
- `crates/vp-core/src/agent/run_loop/agent.rs`
- `crates/vp-core/src/agent/run_loop/body.rs`
- `crates/vp-core/src/agent/run_loop/entry.rs`
- `crates/vp-core/src/agent/run_loop/governor.rs`
- `crates/vp-core/src/agent/run_loop/identity.rs`
- `crates/vp-core/src/agent/run_loop/plan_resume.rs`
- `crates/vp-core/src/agent/run_loop/preemption.rs`
- `crates/vp-core/src/agent/run_loop/tool_calls.rs`
- `crates/vp-core/src/agent/run_loop/tool_failures.rs`
- `crates/vp-core/src/agent/dispatch.rs`
- `crates/vp-core/src/agent/context.rs`
- `crates/vp-core/src/agent/context/bundles.rs`
- `crates/vp-core/src/agent/context/compaction.rs`
- `crates/vp-core/src/agent/context/prompts.rs`
- `crates/vp-core/src/agent/context/state.rs`
- `crates/vp-core/src/agent/context/support.rs`
- `crates/vp-core/src/agent/service_run.rs`
- `crates/vp-core/src/agent/service_run/cache.rs`
- `crates/vp-core/src/agent/service_run/checkpoints.rs`
- `crates/vp-core/src/agent/service_run/compaction.rs`
- `crates/vp-core/src/agent/service_run/context.rs`
- `crates/vp-core/src/agent/service_run/operations.rs`
- `crates/vp-core/src/agent/service_run/plan.rs`
- `crates/vp-core/src/agent/service_run/plan_run.rs`
- `crates/vp-core/src/agent/service_run/preemption.rs`
- `crates/vp-core/src/agent/service_run/recipe.rs`
- `crates/vp-core/src/agent/service_run/repro.rs`
- `crates/vp-core/src/agent/service_run/stall.rs`
- `crates/vp-core/src/agent/service_run/start.rs`
- `crates/vp-core/src/agent/service_run/tool_bundle.rs`

Cross-referenced where needed to confirm impact: `crates/vp-core/src/preemption.rs`, `crates/vp-core/src/run_journal.rs`, `crates/vp-core/src/permissions.rs`, `crates/vp-core/src/approvals.rs`, `crates/vp-core/src/identity_prompt.rs`, `crates/vp-core/src/engine/*`, `crates/vp-core/src/worktree.rs`, `crates/vp-store/src/store/*`, `crates/vp-providers/src/*`, and `crates/vp-core/src/agent/tests.rs`.

## Method

Read-only static review of the production Rust code in the listed files. I traced call paths across the run loop, dispatch, compaction/context assembly, budget/Auto-Budget controller, service operations, run journal, preemption token, and approval/contract/effect gates. I checked for: panics/`unwrap`/`expect` in library paths; ignored `Result`s and `let _ =`; unbounded loops and unbounded memory/token growth; cancellation/preemption correctness and lost-wakeup races; duplicate-write/journal/resume correctness; concurrency and state-machine races; blocking work in async; secret persistence boundaries; missing tests; and TODO/FIXME/shortcut patterns. No tests or binaries were executed; findings are code-derived with exact citations. `rg` was unavailable in the shell, so grep/read tools were used.

Counts in audited files: `agent.rs` 4,384 lines; `run_loop/**` 6,729 lines; `dispatch.rs` 1,330 lines; `context/**` 3,973 lines; `service_run/**` 3,218 lines. No `TODO`, `FIXME`, `HACK`, `unimplemented!`, `todo!`, or `unreachable!` markers exist in the audited scope. The only `expect(...)` calls in `agent.rs` are on non-empty collections inside `FairCapacity::grant_waiters`/`take_admission_waiter` invariants (`agent.rs:396`, `agent.rs:413`); no `unwrap()`/`expect()` occurs in production run-loop paths. The defects below are mostly semantic/concurrency defects rather than panics.

---

## Findings by Severity

## CRITICAL

No defect was verified that immediately grants unauthorized privilege escalation, leaks credentials, or corrupts external state by itself without preconditions. The highest-impact runtime correctness bugs are classified HIGH below (they can silently corrupt prompts/state, lose operator cancellation control, or leave sessions stuck).

---

## HIGH

### RL-1 — Child-agent `conversation_ids` is uninitialized/misaligned; compaction breaks and mutates the live prompt without persisting a boundary

- **Severity:** HIGH
- **Files/lines:**
  - `crates/vp-core/src/agent/run_loop/body.rs:50-54`
  - `crates/vp-core/src/agent/run_loop/body.rs:1108-1113`
  - `crates/vp-core/src/agent/run_loop/body.rs:1129-1133`
  - `crates/vp-core/src/agent/run_loop/body.rs:1161-1165`
  - `crates/vp-core/src/agent/run_loop/body.rs:1912`
  - `crates/vp-core/src/agent/run_loop/body.rs:2004-2014`
  - `crates/vp-core/src/agent/run_loop/body.rs:2371-2383`
  - `crates/vp-core/src/agent/context/prompts.rs:471-480`
  - `crates/vp-core/src/agent/context/compaction.rs:486-494`, `:505-523`, `:591-614`, `:637-644`

**What breaks / impact**

Delegate child runs pass `conversation_ids = None` with a non-empty starting conversation (`crates/vp-core/src/agent/run_loop/tool_calls.rs:1758-1800`: `vec![ChatMessage::user(child_objective)]`). In `run_loop_body`, `None` is replaced with an empty `Vec` (`body.rs:50-54`). From that point on:

1. Non-top-level assistant messages are appended to `conversation` but **never** pushed to `conversation_ids` (`body.rs:1902-1916`, only `if top_level` pushes an ID; same for parallel tool results at `body.rs:2371-2383`).
2. `ensure_memory_anchor` pushes a system memory-anchor message into `conversation` and pushes `None` into `conversation_ids` even when `top_level` is false (`prompts.rs:471-480`), offsetting the vectors by one entry.
3. Focus nudge (`body.rs:1161-1165`), finalize nudge (`body.rs:1108-1113`), and Custos notice (`body.rs:1129-1133`) push system messages and `Some(stored.id)` IDs into the child conversation even when the child is not the top-level conversation, further desynchronizing indices and also persisting child system messages into the top-level session transcript.

Compaction assumes `conversation_ids[i]` corresponds to `conversation[i]`:

- `summary_text` is inferred from `conversation_ids.first().is_some_and(Option::is_none)` (`compaction.rs:490`). For a child with a memory anchor, the first user objective is misclassified as a loaded summary; if `conversation_ids` is empty, later insertion/drain still leaves the vectors misaligned.
- `conversation_ids.get(cut-1).cloned().flatten()` yields `None` for nearly every child cut (`compaction.rs:515-523`), so the model-summary path is skipped or the trim loop hits `if !conversation_ids.is_empty() && through.is_none() { if retention > 2 { retention = 2; continue; } break; }` (`compaction.rs:637-644`) and exits without trimming.
- Before returning, the trim fallback mutates `summary_text`/`conversation.first_mut().content` with `refresh_structured_state(existing, &state_block)` (`compaction.rs:605-614`). For a misclassified first message this rewrites the child’s first user objective in memory. If no messages were summarized or dropped, `compact_context_if_needed` returns `Ok(false)` at `compaction.rs:658-660` **without persisting a `context.compacted` event**, leaving the live prompt mutated only in memory.

**Evidence (representative excerpt)**

```rust
// body.rs:50-54
let mut empty_ids = Vec::new();
let conversation_ids: &mut Vec<Option<String>> = match conversation_ids {
    Some(ids) => ids,
    None => &mut empty_ids,
};
```

```rust
// body.rs:1902-1916 (only top-level appends an id)
let stored_id = if top_level {
    let stored = engine.append_message(...).await?;
    conversation_ids.push(Some(stored.id.clone()));
    Some(stored.id)
} else {
    None
};
```

```rust
// compaction.rs:486-494
let mut has_model_summary = conversation
    .first()
    .is_some_and(|message| message.content.starts_with("Earlier conversation summary"));
let mut summary_text = if conversation_ids.first().is_some_and(Option::is_none) {
    conversation.first().map(|message| message.content.clone())
} else {
    None
};
```

```rust
// compaction.rs:605-614 (mutates before knowing whether anything is persisted)
if let Some(existing) = summary_text.as_mut() {
    *existing = refresh_structured_state(existing, &state_block);
    if let Some(first) = conversation.first_mut() {
        first.content = existing.clone();
    }
}
```

**Recommended fix**

- When `conversation_ids` is `None`, initialize it as `vec![None; conversation.len()]` so it is index-aligned with the supplied conversation.
- Push `None` (or the stored ID if the message is actually persisted) for **every** conversation append in child runs: assistant messages, tool results (sequential and parallel), system nudges, memory anchors, custody notices.
- Do not persist child-agent-only system prompts into top-level session messages (gate `append_message` by `top_level` or route child messages to child-local events only).
- Detect an existing compaction summary by an explicit structured marker/content prefix paired with aligned IDs, never by `ids[0].is_none()`. Do not mutate `conversation` until a compaction event is guaranteed to be appended, or roll back/avoid mutation when `summarized == 0 && dropped == 0` returns early.
- Add regression tests: child run with non-empty initial conversation + memory anchor + compaction trigger; verify compaction event, aligned IDs, no rewrite of the user objective, and after-summary trim behavior on a second compaction.

---

### RL-2 — Cooperative cancel does not interrupt tools that observe the preemption token (shell/browser/computer/MCP/fetch/LSP)

- **Severity:** HIGH
- **Files/lines:**
  - `crates/vp-core/src/agent/run_loop/tool_calls.rs:2076-2108`
  - `crates/vp-core/src/agent.rs:728-730` (`RunControl::cancel`)
  - `crates/vp-core/src/preemption.rs:351-366` (`tool_observes_token`)

**What breaks / impact**

`RunControl::cancel()` only sends `true` on the `cancelled` watch channel (`agent.rs:728-730`); it does not trigger the `preempt` token. In `execute_tool_calls`:

- All registry tools create `cancel_rx = control.subscribe()` and check `control.is_cancelled()` (`tool_calls.rs:2076-2079`).
- For tools where `tool_observes_token(&call.name)` is true — `shell`, `process`, `browser`, `computer`, `mcp`, `fetch_url`, `local_http`, `find_symbol`, `find_references`, `code_diagnostics`, `build_context` (`preemption.rs:351-366`) — dispatch takes the `observes_token` branch (`tool_calls.rs:2081-2088`):

```rust
let result = if observes_token {
    let name = call.name.clone();
    let context = tool_context.clone();
    tool_token
        .scoped(Box::pin(async move { tool.execute(&context, input).await }))
        .await
        .map_err(|error| (name, error))
} else {
    // ... tokio::select! on cancel_rx.changed(), tool_token.cancelled(), tool execution
}
```

- `tool_token` is derived from `control.preempt` plus the optional per-tool deadline (`tool_calls.rs:494-496`). Cooperative `cancel()` never cancels `control.preempt`, and `cancel_rx` is completely ignored in the `observes_token` branch.
- For non-token-observing tools, the `else` branch *does* race `cancel_rx.changed()` and drops the future (`tool_calls.rs:2090-2107`).

**Impact:** `session.run.cancel` / cooperative cancellation cannot stop a long-running or hung `shell` command, `browser`/`computer` action, MCP call, `fetch_url`, or LSP query. Such a tool continues mutating workspace/remote state until it finishes or its tool deadline fires (and no deadline exists when the preemption policy has no tool deadline). Only `session.preempt` stops them. This contradicts the behavior of all other tools and is a safety/operator-control hazard: an agent can keep executing side effects after cancellation, and cancellation latency is unbounded by cancel itself.

**Recommended fix**

- Race `cancel_rx.changed()` (after subscribing and checking `*cancel_rx.borrow()` to avoid lost wakeups, see RL-3) around the `observes_token` execution too, converting cancellation into `LoopOutcome::Cancelled` and relying on the tool's own token-aware cancellation if the future is dropped, or explicitly trigger a cooperative child token on `cancel()`.
- Ensure side-effect-unknown semantics are recorded when a mutating tool is interrupted by cancel (currently only preemption sets `side_effects_unknown` via `tool_token`).
- Add tests: cooperative cancel during a slow fake shell/MCP/fetch tool; assert the tool stops, events record `agent.cancelled`, and side-effect unknown state is handled consistently.

---

### RL-3 — Lost-wakeup cancellation races in wait helpers and parallel batch

- **Severity:** HIGH
- **Files/lines:**
  - `crates/vp-core/src/agent/dispatch.rs:1271-1288` (`wait_for_question`)
  - `crates/vp-core/src/agent.rs:1199-1215` (`wait_for_cancel`)
  - `crates/vp-core/src/agent.rs:518-569` (`ScopeLocks::acquire`)
  - `crates/vp-core/src/agent/dispatch.rs:328-379`, `:356-378` (capacity/admission)
  - `crates/vp-core/src/agent/run_loop/body.rs:2203-2266` (parallel read batch)
  - Contrast correct pattern: `crates/vp-core/src/agent/dispatch.rs:1305-1322` (`wait_for_approval_with` checks `*cancel_rx.borrow()` after subscribe)

**What breaks / impact**

Multiple wait loops check cancellation **before** subscribing to the watch channel, then wait for `changed()` without re-checking the current value:

```rust
// dispatch.rs:1276-1288
if control.is_cancelled() || control.is_preempted() {
    return QuestionOutcome::Cancelled;
}
let mut cancel_rx = control.subscribe();
tokio::select! {
    _ = cancel_rx.changed() => QuestionOutcome::Cancelled,
    _ = control.preempt.cancelled() => QuestionOutcome::Cancelled,
    result = timeout(Duration::from_secs(timeout_secs), receiver) => ...
}
```

```rust
// agent.rs:1199-1215
async fn wait_for_cancel(control: &RunControl) {
    if control.is_cancelled() || control.is_preempted() { return; }
    let mut cancelled = control.subscribe();
    let preempt = control.preempt.clone();
    tokio::select! {
        _ = async {
            loop {
                if cancelled.changed().await.is_err() || control.is_cancelled() { break; }
            }
        } => {}
        _ = preempt.cancelled() => {}
    }
}
```

If cancellation fires between the `is_cancelled()` check and `subscribe()`, the newly created watch receiver has already marked the `true` value as seen, so `changed()` never resolves. The same pattern appears in the parallel read batch:

```rust
// body.rs:2203-2266 (abridged)
let mut cancel_rx = control.subscribe();
// ... loop spawning tools ...
tokio::select! {
    _ = cancel_rx.changed() => { set.abort_all(); return Ok(LoopOutcome::Cancelled); }
    _ = batch_token.cancelled() => { ... }
    joined = set.join_next() => { ... }
}
```

The parallel batch does not even do an initial `is_cancelled()` check after subscribing; preparation involves multiple awaits (journal intents, `tool.started`, task progress) so a cancel arriving during preparation after the last turn-boundary check is lost until the next watch change (which may never happen) or the batch tools finish.

**Impact:**

- `wait_for_question` (`ask_user`) can block for the full `question_timeout_secs` (default 1800s from `service/constructors.rs:151-155`) after `session.cancel`.
- `wait_for_cancel` backs `ScopeLocks::acquire` (Cross-session write-scope waits), `FairCapacity::acquire` / `AdmissionGate::acquire` (global run admission), and scheduler waits. A lost wakeup can leave a Worker or queued run blocked indefinitely in the lock/admission wait when no further events occur and preemption has no deadline.
- The parallel read batch continues executing tools after cancellation, contrary to cooperative-cancel expectations, and emits dangling `tool.started`/journal `intent` rows without tool results if aborted.

**Recommended fix**

- Always subscribe first and immediately check `*rx.borrow()` (or use a helper that returns a ready future if the current value is `true`). For `wait_for_cancel`, prefer `tokio::sync::watch` borrowed-value check inside a loop, or use a `CancellationToken` that is cancel-safe on subscribe.
- In the parallel batch, check cancellation both immediately after `let mut cancel_rx = control.subscribe();` and inside the loop; do not rely solely on `changed()`.
- Add tests that deterministically trigger cancel between the check and subscribe (or use a controlled hook/synchronization barrier) for `wait_for_question`, `wait_for_cancel`, scope-lock waiting, and a parallel read batch during preparation.

---

### RL-4 — Auto-budget pause vs. operator resume status race leaves sessions marked `paused` while running

- **Severity:** HIGH
- **Files/lines:**
  - `crates/vp-core/src/agent.rs:2650-2711` (`pause_and_wait`)
  - `crates/vp-core/src/agent.rs:2716-2776` (`AutoBudgetRuntime::pause`)
  - `crates/vp-core/src/agent/service_run/preemption.rs:154-195` (operator pause/resume)
  - Contrast repair logic: `crates/vp-core/src/agent.rs:1175-1191` (`pause_for_resource_block`)

**What breaks / impact**

`AutoBudgetRuntime::pause()` does:

```rust
// agent.rs:2733-2774
control.pause();
// ... state computation, update_session_auto_budget_state_with_event(...).await? ...
engine.update_session_status(&session.id, "paused").await?;
```

There is no serialization with operator `AgentService::resume` (which locks `control.finalized` but `AutoBudgetRuntime::pause` does not take that lock, and it updates status after multiple awaits). Race sequence:

1. Auto pause sets `control.pause()` (paused=true).
2. Operator calls `session.resume` → `AgentService::resume` (`preemption.rs:169-195`) sees paused, acquires `finalized` lock (which pause doesn't hold), calls `control.resume()` (paused=false), writes session status `running`, emits `agent.resumed`.
3. Auto pause then resumes execution at `engine.update_session_status(&session.id, "paused").await?` and overwrites status back to `paused`.
4. `wait_for_task_resume` → `wait_for_resume` sees `!*paused.borrow()` and returns `true`; `pause_and_wait` continues (`agent.rs:2689-2710`), clears the pause marker, updates agent status `running`, but **never sets session status back to `running`** (`clear_paused_after_operator_resume` only updates auto-budget state/events).

**Evidence / contrast:** `pause_for_resource_block` explicitly comments and repairs this exact race:

```rust
// agent.rs:1189-1191
// Repair the pause/resume status race: an operator resume can land
// between `control.pause()` and the status write above.
engine.update_session_status(&session.id, "running").await?;
```

`pause_and_wait` has no equivalent repair.

**Impact:** Session status remains `paused` while the run actively makes provider/tool calls. This breaks UI/scheduler/operator assumptions, can cause confusing `pause`/`resume` semantics (`control.is_paused()` is false yet status is paused), and can leave `list_sessions`/Manage Dash reporting wrong state for the remainder of the run. A concurrent `AgentService::pause` can also generate duplicate `agent.paused` events/status flapping because pause does not take `finalized`.

**Recommended fix**

- Serialize auto-budget pause/resume transitions using `control.finalized` (or a dedicated lifecycle mutex shared with `AgentService::pause/resume`) and reorder so the status write happens with the control state under the same guard.
- After `wait_for_task_resume` returns `true`, re-assert `session.status` = `running` (and emit the appropriate event) when the run is not currently paused, matching `pause_for_resource_block`.
- Add a concurrency regression test that forces an operator resume between `control.pause()` and the status write.

---

### RL-5 — Plan resume error path leaves the Leader agent stuck `running`; plan resume omits steering cleanup and durable run journal

- **Severity:** HIGH (state corruption) / MEDIUM-HIGH (durability)
- **Files/lines:**
  - `crates/vp-core/src/agent/run_loop/plan_resume.rs:141-169`
  - `crates/vp-core/src/agent/service_run/plan_run.rs:349-368`
  - Contrast: `crates/vp-core/src/agent/run_loop/agent.rs:293-297` (leader failure status)
  - Contrast: `crates/vp-core/src/agent/run_loop/entry.rs:58-70` (steering cleanup at run end)

**What breaks / impact**

1. `run_plan_resume` sets the Leader agent status `running` at `plan_resume.rs:141-143`, then calls `execute_team_plan` at `:165-168` and `match result?`. If `execute_team_plan` returns `Err`, `?` returns the error without updating the leader agent status or finalizing the session. The spawn wrapper in `plan_run.rs:357-368` only appends `agent.failed` and calls `control.finalize_session`; it never calls `engine.update_agent_status(leader_id, "failed")` (unlike `run_agent` which does this at `agent.rs:293-297`). The Leader agent row therefore remains `running` indefinitely after a plan-resume error.
2. `entry.rs:58-70` explicitly cancels pending steering at every agent run boundary because “anything still pending was not consumed at a turn boundary and must not leak into a later run that reuses this agent row.” `run_plan_resume` has no `cancel_pending_steering_for_agent` call on either success or error. Steering addressed to the Leader during a plan resume can leak into a subsequent prompt run reusing the Leader row.
3. Plan resume (`run_plan_resume` / `start_plan_run`) creates no top-level `session_runs` journal row (`RunJournal` is only created by `run_agent` / `resume_run_inner`). If the daemon crashes mid-plan-resume, there is no durable top-level run to resume via `session.run.resume` or `auto_resume_interrupted_runs`; recovery relies only on session/task-level state and/or daemon startup sweeps.

**Evidence**

```rust
// plan_resume.rs:141-168
if let Some(agent_id) = &leader_id {
    emit(engine, ...) ...
}
let result = execute_team_plan(...).await;
match result? { ... }
```

```rust
// plan_run.rs:357-368 (error path)
if let Err(error) = &result {
    let _ = engine.append_event(&session_id, "agent.failed", ...).await;
    let _ = control.finalize_session(&engine, &session_id, "failed").await;
}
```

**Recommended fix**

- On the plan-resume error path, update the Leader agent status to `failed` and log failures (`run_agent` does this; share the helper).
- Call `cancel_pending_steering_for_agent` on every exit of `run_plan_resume`, mirroring `entry.rs`.
- Consider creating/finishing a top-level run journal for plan resumes (or explicitly document/encode plan-resume crash recovery via session state), and test a crash/error during plan resume.

---

## MEDIUM

### RL-6 — Parallel read-batch fast path diverges from sequential dispatch (argument validation/aliases, failure guard, contract decision check)

- **Severity:** MEDIUM
- **Files/lines:**
  - `crates/vp-core/src/agent/run_loop/body.rs:2035-2114` (parallel preparation)
  - `crates/vp-core/src/agent/run_loop/body.rs:2140-2147` (second contract pass)
  - `crates/vp-core/src/agent/run_loop/body.rs:2332-2402` (parallel result handling)
  - Contrast sequential path: `crates/vp-core/src/agent/run_loop/tool_calls.rs:224-254`, `:2200-2219`

**What breaks / impact**

1. **No alias normalization or schema validation on the parallel path.** Sequential calls normalize documented aliases and validate the parsed arguments against the advertised schema (`tool_calls.rs:224-254`). The parallel preparation loop (`body.rs:2034-2114`) only parses JSON (`parse_tool_arguments`); it never calls `normalize_argument_aliases` or `validate_arguments`. The same provider tool call can therefore succeed when issued alone and fail when issued alongside a sibling read call, or bypass the early shape-rejection error path (the tool's own validation remains authoritative, but behavior and error contract differ by batching).
2. **`ToolFailureGuard` is never updated for parallel results.** Sequential calls call `tool_failure_guard.observe(&call.name, &output)` and abort the run after 3/6 consecutive failures (`tool_calls.rs:2200-2219`, `tool_failures.rs:12-54`). The parallel result loop (`body.rs:2332-2402`) emits events, journals completion, appends messages, and updates Auto-Budget, but never observes the outputs. A model repeatedly emitting batches of failing read tools (e.g., two `read_file` calls on missing paths) bypasses the loop stop entirely. Since `max_turns` is `u32::MAX` when unset (`body.rs:644`) and child roles do not own the no-progress tracker, a Worker/Child run with no budget cap can loop indefinitely on provider responses.
3. **Second contract pass ignores non-`Allow` outcomes.** In `body.rs:2140-2147`, the second-pass contract authorization records the intent decision but does not inspect `decision.outcome`; only the later approval check can fail the batch (`body.rs:2164-2171`). Today the contract and policy are immutable locals and the first preview already checked `is_allow()` (`body.rs:2068-2073`), so this is currently not exploitable, but it is a latent fail-open if contract authorization becomes stateful (usage/mutation counters) or changes between passes.

**Recommended fix**

- Factor one preprocessing helper used by both parallel and sequential paths: parse JSON, normalize aliases, validate against `tools` schema, and produce typed rejections per call.
- Have the parallel result loop call `tool_failure_guard.observe` for every shaped output and return `Err("TOOL_FAILURE_LOOP...")` consistently with sequential dispatch.
- Explicitly check and handle the contract decision outcome in the second pass (fail closed on Deny/Escalate).

---

### RL-7 — Auto-Budget request-fit skips cost/time for top-level Leader; compaction skipped before Auto extension

- **Severity:** MEDIUM
- **Files/lines:**
  - `crates/vp-core/src/agent.rs:3075-3153` (`ensure_request_fits`, `if !self.owns_turns`)
  - `crates/vp-core/src/agent/run_loop/body.rs:983-1006`, `:1210-1224`
  - `crates/vp-core/src/agent/context/compaction.rs:346-348`
  - `crates/vp-core/src/agent/run_loop/body.rs:1430-1458` (cost/token reservation failure)

**What breaks / impact**

1. `ensure_request_fits` only performs cost and wall-clock request-fit checks when `!self.owns_turns` (`agent.rs:3075`). The comment states the top-level Leader’s per-turn runway extension owns those dimensions, but the before-turn runway logic depends on a forecast (`avg_cost_usd_per_call` / `auto_budget_extension_request`). For the first call of an Auto session the forecast average is `0.0`, so cost runway returns `None` (`auto_cost_runway_turns`, `agent.rs:3531-3539`) and `auto_budget_needs_extension` may not request a cost extension. The later `budget.reserve_cost(...)` in `body.rs:1430-1438` can then return `Err(())` and the run terminates with `BudgetExceeded(BudgetStop::session_cost(...))` instead of pausing/extending. The same happens for time near the cap when the cumulative clock advances between checks.
2. Compaction runs at `body.rs:983-1006` before the Auto request-fit/extension call at `body.rs:1210-1224`. `compact_context_if_needed` returns `Ok(false)` immediately when `budget.exhausted()` (`compaction.rs:346-348`). In an Auto session that is momentarily at its current effective budget, compaction is skipped; then `ensure_request_fits` extends the budget and the provider request proceeds with an oversized context instead of compacting—potentially hitting the provider context limit or violating the context hard-limit gate.

**Recommended fix**

- Perform the same request-fit/extension/pause gate for all roles, including cost and time dimensions for `owns_turns`.
- Move the budget refresh/extension decision before compaction/context-limit finalization, or re-run compaction after extension if the context exceeds the threshold/hard limit.

---

### RL-8 — Manual compaction/warm/restore and plan resume ignore persisted effective budget state

- **Severity:** MEDIUM
- **Files/lines:**
  - `crates/vp-core/src/agent/service_run/compaction.rs:60-77`
  - `crates/vp-core/src/agent/service_run/cache.rs:186-203`
  - `crates/vp-core/src/agent/service_run/context.rs:308-319`
  - `crates/vp-core/src/agent/run_loop/plan_resume.rs:77-106` (non-Auto branch)
  - `crates/vp-core/src/agent/service_run/start.rs:436-443` (resume journal budget snapshot)

**What breaks / impact**

`run_agent` explicitly builds `SessionBudget` from `session` and then calls `budget.apply_status(&budget_status)` for every role (`agent.rs:55-92`), and refreshes it every turn (`body.rs:7-15`, `:707`). Several other entry points instead build `SessionBudget::new(session.token_budget, session.tokens_in + session.tokens_out, ...)` from the raw `Session` row only:

- manual context compaction (`compaction.rs:60-77`);
- explicit cache warm (`cache.rs:186-203`);
- context restore preflight (`context.rs:308-319`);
- plan resume when `auto_runtime` is `None` (`plan_resume.rs:97-106` skips `apply_status` entirely in the non-Auto branch);
- session-run resume journal snapshot (`start.rs:436-443` uses raw session values and `session.unlimited` rather than effective status/unlimited flag).

`Session` rows do not necessarily reflect Auto effective budgets, operator `session.budget.set` effective/hard caps, or runtime unlimited flag state. `SessionBudget::exhausted` therefore can disagree with the controller: manual compact/warm/restore can falsely refuse as exhausted, or permit calls beyond the effective cap; resume journal budget snapshots record incorrect limits.

**Recommended fix**

- Create a single budget-construction helper that loads `engine.session_budget(session_id)` and applies `apply_status`, cumulative elapsed, remaining time, unlimited flag, and scaling slots; use it in `run_agent`, `plan_resume`, manual compaction, cache warm, restore preflight, and resume snapshot creation.
- Add tests where Auto effective budget differs from the session row and where an operator top-up/unlimited switch occurs before these operations.

---

### RL-9 — Compaction and cache-warm provider calls mishandle usage, cost caps, early stream breaks, and cancellation/preemption

- **Severity:** MEDIUM
- **Files/lines:**
  - `crates/vp-core/src/agent/context/compaction.rs:50-109` (`collect_compaction_completion`)
  - `crates/vp-core/src/agent/context/compaction.rs:209-312` (`run_compaction_summary`)
  - `crates/vp-core/src/agent/context/bundles.rs:88-188` (`warm_prompt_cache`)

**What breaks / impact**

1. **No preemption observation.** `collect_compaction_completion` only watches `control.subscribe()` cancellation (`compaction.rs:60-81`) and does not select on `control.preempt.cancelled()`; `warm_prompt_cache` does not observe cancel or preempt at all (`bundles.rs:98-141`) — only per-chunk timeouts. A wall-clock/explicit preemption during these provider calls is not honored until the stream ends or goes idle.
2. **Text-size break discards usage/final state, single delta unbounded.** Both loops do `text.push_str(&delta); if text.len() >= 32_768/4_096 { break; }` (`compaction.rs:86-91`, `bundles.rs:119-126`). The check is after appending the entire delta, so one large delta is not bounded; breaking before `Done` drops the provider's final `Usage` stream event (often only emitted on completion). The code then estimates usage/cost. In `run_compaction_summary`, a stream error drops the reservation and returns `Err` without recording any partial usage already received (`compaction.rs:248-254`); an empty summary also drops usage without recording (`:255-259`). Provider-billed tokens/cost can be omitted from the usage ledger.
3. **No cost reservation and ignored cost-exceeded result.** `run_compaction_summary` only reserves tokens (`compaction.rs:233-240`), and `warm_prompt_cache` only reserves tokens when a token limit exists (`bundles.rs:88-96`). Neither calls `budget.reserve_cost`. Both call `budget.add_cost(cost)` and ignore the returned boolean (`compaction.rs:305`, `bundles.rs:188`), so cost-capped sessions can exceed the cap through compaction/warm and continue.

**Recommended fix**

- Race cancel and preempt tokens in both loops; bound per-delta append to the configured byte cap before pushing (or truncate safely at a UTF-8 boundary).
- On early break/error/empty summary, drain or account for any received usage and record partial usage/cost with `estimated` when provider usage is unavailable.
- Reserve and settle cost alongside tokens, and honor `add_cost`/`settle` exceeded results consistently with the run loop.

---

### RL-10 — Missing compaction `through_message_id` fails open and reloads pre-compaction history

- **Severity:** MEDIUM
- **Files/lines:**
  - `crates/vp-core/src/agent/context/state.rs:377-400` (`conversation_from_events`)
  - `crates/vp-core/src/agent/context/state.rs:497-523` (`load_conversation`)
  - Contrast fail-closed preflight: `crates/vp-core/src/agent/service_run/context.rs:327-334`

**What breaks / impact**

When reconstructing active conversation after a `context.compacted` event, both `conversation_from_events` and `load_conversation` do:

```rust
if let Some(through) = through
    && let Some(index) = messages.iter().position(|message| message.id == through)
{
    start = index + 1;
    if mode == "summary" { summary = text.map(str::to_string); }
}
```

If `through_message_id` is present but no stored message matches (deleted/corrupt/imported mismatch/trim race/edited payload), the condition is skipped, `start` stays `0`, and `summary` remains `None`. The entire pre-compaction history is loaded silently, losing the authoritative structured summary. A resumed run can therefore send an enormous stale conversation to the provider and diverge from the compaction checkpoint. The restore preflight explicitly reports this as an error (`restored_active_messages` returns `through_found = false`; `service_run/context.rs:329-334`), so runtime reconstruction and restore preflight disagree.

**Recommended fix**

- If the latest `context.compacted` event has a non-empty `through_message_id` that cannot be resolved in the stored message stream, fail closed (return an error or explicitly surface a warning and refuse resume) instead of silently reverting to the full history. Add tests for missing/through-id mismatch and ensure `conversation_from_events` and `load_conversation` behave identically.

---

### RL-11 — Prompt identity selection ignores the run’s bound identity and can render another identity’s prompt/memory

- **Severity:** MEDIUM-HIGH
- **Files/lines:**
  - `crates/vp-core/src/agent/context/prompts.rs:770-777`
  - `crates/vp-core/src/engine/agents.rs:781-847` (`prompt_identity_for_run`)
  - `crates/vp-core/src/identity_prompt.rs:392-447` (`prefer_identity_assignment`)
  - `crates/vp-core/src/agent/run_loop/identity.rs:6-24`

**What breaks / impact**

For layout v3, `build_prompt_sections` resolves the identity with:

```rust
let prompt_identity = engine
    .prompt_identity_for_run(
        &session.id,
        spec.role.as_str(),
        spec.title.as_deref(),
        spec.department.as_deref(),
    )
    .await?;
```

`prompt_identity_for_run` selects among active session assignments by role, then exact title, then exact department, then deterministic `assigned_at`/`identity_id` order (`prefer_identity_assignment`, `identity_prompt.rs:418-447`). It never receives `spec.identity_id`, even though Worker runs bind `spec.identity_id` from the workspace/child identity (`tool_calls.rs:1548-1586`) and `resolve_run_identity` also resolves by role/title/department (`identity.rs:11-24`).

If two active identities share the same role and title/department (or have no title while the Worker is bound to workspace identity A), the prompt identity can be identity B while the run’s events, workspace, and journal attribution use identity A (or vice versa). The `agent/identity` head section and `agent/memory` tail brief then describe another identity, mixing memory/role context across agents and producing wrong cache-epoch identity hashes.

**Recommended fix**

- Extend `prompt_identity_for_run` / `prefer_identity_assignment` to accept a preferred `identity_id` (from `spec.identity_id`) and prefer that exact active assignment when present, falling back to current heuristics only if absent.
- Ensure `resolve_run_identity` uses the same preferred-ID logic so event attribution and prompt identity match.
- Add a test with two same-title Worker identities in one session bound to different workspaces; assert each run’s prompt identity/hash matches its bound `spec.identity_id`.

---

### RL-12 — MCP preview/warm TOFU can advertise a different tool bundle than the real run

- **Severity:** MEDIUM
- **Files/lines:**
  - `crates/vp-core/src/agent/dispatch.rs:987-1003` (`tofu_pending`)
  - `crates/vp-core/src/agent/context/prompts.rs:587-606` (`build_prompt_and_bundle` `mcp_session_id`)
  - `crates/vp-core/src/agent/dispatch.rs:926-1043` (`collect_dynamic_mcp_tools`)

**What breaks / impact**

`collect_dynamic_mcp_tools` treats `None` session id as a preview/TOFU case:

```rust
// dispatch.rs:985-1003
// TOFU is only valid for a session-less preview. ...
let tofu_pending = pin_by_tool.is_empty() && session_id.is_none() && !pin_sync_failed;
...
let trust = match pin {
    Some(pin) if pin_is_callable(pin) => Trusted,
    ...
    None if tofu_pending => Trusted,
    None => Unverified,
};
if trust != Trusted { continue; }
```

`build_prompt_and_bundle` is called with `mcp_session_id = None` for cache warm, cache plan, context checkpoint/restore prompt context, and some previews (`prompts.rs:591-606` and call sites in `service_run/cache.rs`, `service_run/context.rs`). For an enabled MCP server with no pins yet, preview/warm marks discovered tools `Trusted` and includes their schemas in the frozen bundle/prefix hash. A real run passes `Some(&session.id)` (`body.rs:211-224`), calls `sync_mcp_pins`, creates `unverified` pins, and excludes those tools. The warmed prefix/plan/hash therefore does not match the first real run, defeating cache warm and causing checkpoint prefix-hash comparisons to fail; `tool_bundle_now` has the same preview mismatch.

**Recommended fix**

- Make session-less preview/warm compute the same non-mutating trust verdict as a real run (new tools = Unverified unless a project policy explicitly trusts them), or use a read-only pin check that excludes unverified tools consistently; never mark preview TOFU tools `Trusted` if the real run won’t advertise them.
- Add a test: enabled MCP server with tools and no pins — compare cache plan/warm bundle hash and tool list with the first real run’s `context.prompt_prefix`/`context.tool_bundle`.

---

### RL-13 — Blocking git/SQLite/filesystem work on async executor threads

- **Severity:** MEDIUM
- **Files/lines:**
  - `crates/vp-core/src/agent/context/state.rs:433-441` (`context_worktree_head` calls `worktree::head_commit` synchronously)
  - `crates/vp-core/src/agent/context/compaction.rs:777` (called from run loop)
  - `crates/vp-core/src/agent/service_run/context.rs:260-299` (`status_porcelain`, `head_commit`, `commit_exists`, `git_output` directly in async preflight)
  - `crates/vp-core/src/agent/dispatch.rs:217-220` (`list_approval_templates`/`list_approval_grants` sync store in async), `:302-307` (sync containment queries in `authorize_tool_call`)
  - `crates/vp-core/src/agent.rs:3950` via `crates/vp-core/src/agent/run_loop/body.rs:161` (`std::fs::read_dir` in async run start)

**What breaks / impact**

The codebase consistently moves SQLite and git subprocess work into `tokio::task::spawn_blocking` elsewhere (e.g., `checkpoints.rs:131-139`, `run_journal.rs`, `engine`), but these paths execute synchronous git processes, `std::fs::read_dir`, and SQLite store operations directly on Tokio worker tasks:

- `context_worktree_head` calls `worktree::head_commit(path)` synchronously; `worktree::head_commit` invokes `git rev-parse HEAD` via `std::process::Command` (`crates/vp-core/src/worktree.rs:683-685`). It runs on every automatic compaction boundary and manual context checkpoint, inside the main run-loop turn path (`body.rs:777` before provider call).
- `context_restore_preflight` runs up to four git subprocess commands (`status_porcelain`, `head_commit`, `commit_exists`, `merge-base`) directly in async code.
- `preview_tool_permission` and `authorize_tool_call` call synchronous store methods (SQLite lock/IO) while holding no blocking guard; the store uses a mutex, so under heavy parallel Workers these calls can block a Tokio worker thread and delay other sessions.

**Impact:** Latency spikes across sessions and possible Tokio starvation under git/SQLite contention; inconsistent with daemon responsiveness goals. Not a data-corruption bug by itself.

**Recommended fix**

- Move `context_worktree_head`/compaction/checkpoint git checks and `context_restore_preflight` git commands into `tokio::task::spawn_blocking`.
- Move synchronous store reads in `preview_tool_permission` / `authorize_tool_call` to `spawn_blocking` or an async store wrapper; avoid `std::fs::read_dir` in async run startup.

---

### RL-14 — Ignored approval/question resolution errors and lost typed tool errors

- **Severity:** MEDIUM
- **Files/lines:**
  - `crates/vp-core/src/agent/dispatch.rs:492`, `:508`, `:517`, `:546`, `:550`
  - `crates/vp-core/src/agent/run_loop/tool_calls.rs:1268`, `:1276`
  - `crates/vp-core/src/agent/run_loop/tool_calls.rs:2111`

**What breaks / impact**

- In `authorize_tool_call`, supervisor review outcomes resolve approvals with `let _ = engine.resolve_approval(&approval.id, true/false).await;` (`dispatch.rs:508`, `:517`), and timeout/cancel paths similarly ignore errors (`:546`, `:550`, `:492`). If resolution fails (store error, concurrent state change), the approval row can remain pending even though the supervisor decided; `wait_for_approval` then waits for the operator until `approval_timeout_secs` (default 600s) unless cancelled. The operator sees a stale pending approval, and the waiting agent stalls.
- `is_question_tool` ignores `close_question` failures on cancel/timeout (`tool_calls.rs:1268-1269`, `:1276-1277`). A failed close leaves a pending question in the Manage Dash inbox after the run is cancelled/timed out.
- Registry tool errors are converted with `ToolOutput::error(format!("tool error: {error}"))` (`tool_calls.rs:2111`) instead of `ToolOutput::from_tool_error(&call.name, &error)`, losing the structured `{code,message,retryable,hint,...}` failure contract used by every other branch (e.g., mailbox, task_control, MCP).

**Recommended fix**

- Log and emit telemetry/events when `resolve_approval` or `close_question` fails; retry or reconcile pending approvals/questions at run end.
- Replace the registry error conversion with `ToolOutput::from_tool_error(&call.name, &error)` and preserve `normalize_failure`.

---

### RL-15 — Effect duplicate-replay bypasses `Blocked` handling; contract mutation counted before effect gate; silent empty effect context on git failure

- **Severity:** MEDIUM
- **Files/lines:**
  - `crates/vp-core/src/agent/dispatch.rs:682-705` (duplicate branch matches all `EffectPrepare` variants identically)
  - `crates/vp-core/src/agent/run_loop/tool_calls.rs:498-507` (duplicate output returned)
  - `crates/vp-core/src/agent/dispatch.rs:591-597` (contract mutation recorded before effect gate)
  - `crates/vp-core/src/agent/dispatch.rs:666-672` (`head_commit` error -> `unwrap_or_default()` empty string)

**What breaks / impact**

1. For a journaled duplicate write, `prepare_tool_effect_gate` executes:

```rust
if let Some(plan) = &planned_effect
    && let crate::effect::EffectPrepare::Replay(receipt)
    | crate::effect::EffectPrepare::Blocked(receipt)
    | crate::effect::EffectPrepare::Proceed(receipt) = engine.prepare_tool_effect(...).await?
{
    effect_duplicate = Some(receipt);
}
```

All three outcomes collapse to `effect_duplicate`; `tool_calls.rs:503-507` returns the journaled output (usually success) and only annotates the effect summary. If the receipt is in `unknown` state (`Blocked`), the normal path would return `effect_blocked_output` requiring reconciliation; the duplicate path instead reports the journaled success (though merge remains blocked by the receipt). This weakens the effect-block contract for resumed writes.
2. `authorize_tool_call` records `contract_usage = engine.record_intent_mutation(...)` (`dispatch.rs:591-597`) before `prepare_tool_effect_gate` runs (`tool_calls.rs:446-463`). If the effect gate returns a replay/blocked/classification failure and the tool does not execute, a mutation has already been counted against the task contract budget.
3. If `worktree::head_commit` fails in `prepare_tool_effect_gate`, `.await?.unwrap_or_default()` yields an empty `effect_context` instead of surfacing the error. Effect identity scoping by `(agent, worktree head)` then collapses to empty head, potentially conflating effect receipts from different tree states.

**Recommended fix**

- Distinguish `EffectPrepare::Blocked` in the duplicate branch and surface `effect_blocked_output` (or at least an explicit blocked/unknown status in the tool result) while still preserving the journal replay semantics; add a test with a resumed write whose receipt is `unknown`.
- Record contract mutation only after the effect gate allows actual execution/proceed (not for replay/blocked).
- Propagate/log `head_commit` failure (fail closed or record unknown effect context) rather than silently using an empty string.

---

## LOW

### RL-16 — `request.max_tokens` can remain `None` while reservations/context policy assume 4,096 output tokens

- **Severity:** LOW (constructors currently default `Some(4096)`, so mostly embedder/test/latent)
- **Files/lines:**
  - `crates/vp-core/src/agent/run_loop/body.rs:1203-1204`, `:1439-1441`
  - `crates/vp-core/src/agent.rs:4290-4306`
  - `crates/vp-providers/src/openai.rs:350-352`
- **What breaks:** `configured_output = config.max_tokens.unwrap_or(4096)`. `request.max_tokens` is initialized to `config.max_tokens` (`body.rs:1192`); it is only overwritten when `output_budget < configured_output` (`body.rs:1439-1441`). If `config.max_tokens == None`, the provider request omits `max_tokens` (OpenAI adapter only sets it when `Some`), while budget reservation, `desired_output`, and `context_compaction_policy`'s output reserve assume 4,096. The provider default output limit can exceed the reserved output and context reserve, overshooting a single-call budget/context limit before post-settlement detects it.
- **Recommended fix:** Always set `request.max_tokens = Some(output_budget.min(configured_output)... as u32)` (or set `config.max_tokens` default once at config construction) so request cap and reservation/context reserve always agree. Add a test with `max_tokens: None`.

### RL-17 — Auto-budget pause clears agent status with swallowed errors and does not verify running-state restoration

- **Severity:** LOW
- **Files/lines:**
  - `crates/vp-core/src/agent.rs:2665-2678`
  - `crates/vp-core/src/agent.rs:2695-2702`
- **What breaks:** `pause_and_wait` ignores the error from `engine.update_agent_status(&spec.id, "failed")` when pause fails (`let _ = ...` at line 2677) and updates agent status to `running` after resume only if the agent row exists, without checking whether another state transition (cancel/preempt or operator pause) raced it. Combined with RL-4, stale agent/session states can persist. This is mostly an error-observability/state-race cleanup item.
- **Recommended fix:** Log the failed status update (or emit a diagnostic event), re-read agent status under the lifecycle lock after resume, and restore `running` only if the run was not cancelled/preempted/paused.

### RL-18 — Partial provider output is dropped on cooperative stream cancellation

- **Severity:** LOW-MEDIUM
- **Files/lines:**
  - `crates/vp-core/src/agent/run_loop/body.rs:1760-1788` (preempted path emits partial text)
  - `crates/vp-core/src/agent/run_loop/body.rs:1789-1798` (cancelled path returns without emitting/storing partial)
  - `crates/vp-core/src/agent/run_loop/body.rs:1799-1815` (error path emits partial)
- **What breaks:** When `stream_turn.cancelled` is true, the body settles usage (`record_usage` already ran) and returns `Cancelled` without emitting `agent.message { partial: true }` for any text received before cancel. Preemption and stream-error paths persist partial text. If cancellation semantics require preserving observed partial output (consistent with the adapter's claim that partial turns preserve output/usage), this loses transcript/audit evidence of what the provider produced.
- **Recommended fix:** Emit/store partial text for cancelled streams (with `partial: true`, `cancelled: true`) consistent with preempted/error handling, or explicitly document that cooperative cancel discards partial assistant text. Test again.

### RL-19 — Early budget-exhausted path skips `finalize_session` cleanup

- **Severity:** LOW
- **Files/lines:**
  - `crates/vp-core/src/agent/run_loop/agent.rs:120-150`
  - `crates/vp-core/src/agent.rs:712-726` (`finalize_session`)
- **What breaks:** When `budget.exhausted() && !auto_active` at run start, `run_agent` emits `agent.budget_exceeded` and calls `engine.update_session_status(session_id, "failed")`, then returns `Ok(())`. It does not call `control.finalize_session`, which also does `budget_registry().clear_session(session_id)`, `clear_unlimited_flag(session_id)`, and `interrupt_running_plan_tasks(session_id)` (status update itself releases session workspaces). Stale in-memory budget reservations/flag state could persist for the session if any existed.
- **Recommended fix:** Route the early budget-exhausted exit through `control.finalize_session(&engine, session_id, "failed")` after appending the event, logging any error.

### RL-20 — Run-journal terminal write failure only warns, leaving a `running` run row

- **Severity:** LOW
- **Files/lines:**
  - `crates/vp-core/src/agent/run_loop/entry.rs:116-118`
  - `crates/vp-core/src/run_journal.rs:656-711` (finish retries then returns Err)
  - `crates/vp-core/src/run_journal.rs:892-898` (resume accepts only interrupted/failed)
- **What breaks:** If `journal.finish_completed/failed/interrupted/deferred` fails after its 3 retries, `entry.rs` only logs a `tracing::warn!`. The `session_runs` row stays `running`, which `resume_run_inner`/preflight rejects until a daemon restart marks running runs interrupted. A transient SQLite/event failure at run end can make a completed run unresumable for the daemon's lifetime and leave misleading `running` status in run diagnostics.
- **Recommended fix:** Emit a durable failure/recovery event or mark the session actionable for a periodic recovery sweep; surface the failed terminal write to the caller/operator instead of only warning; add a recovery sweep that reconciles `running` rows whose in-memory control is gone.

### RL-21 — Dangling journal intents/started events on parallel-batch abort

- **Severity:** LOW
- **Files/lines:**
  - `crates/vp-core/src/agent/run_loop/body.rs:2173-2202` (intents + `tool.started` for all prepared calls)
  - `crates/vp-core/src/agent/run_loop/body.rs:2250-2266` (abort/return on cancel without completing journal or emitting results)
  - `crates/vp-core/src/agent/run_loop/body.rs:2267-2274` (join error returns Err without cleanup)
- **What breaks:** If a parallel read batch is cancelled/preempted or a spawned task join fails, `set.abort_all()` and early `return Ok(Cancelled)` / `Err(...)` occur after every prepared call has a journal `tool_call` intent row and a `tool.started` event, with no `tool.finished`/journal terminal rows. Read-only tools are re-runnable, and resume repair synthesizes unknown results, but projections/Telemetry show permanently dangling started calls and `tool.started` without matching `tool.finished`; pending journal intents linger in the current running row until superseded/repair. The `deferred_wait` path in sequential dispatch carefully synthesizes results for remaining calls (`tool_calls.rs:2221-2263`), but the parallel path does not.
- **Recommended fix:** On abort/join failure, emit bounded synthetic `tool.finished`/journal completion (or explicit interrupted rows) for all prepared calls or avoid emitting started/intents until the batch is committed to run; make cancellation cleanup deterministic.

### RL-22 — `load_conversation` and `conversation_from_events` drop tool-call results for synthesized/empty call IDs differently

- **Severity:** LOW
- **Files/lines:**
  - `crates/vp-core/src/agent/run_loop/body.rs:2036-2040`, `:193-197` (synthesize `call_{turn}_{index}` when provider id empty)
  - `crates/vp-core/src/agent/context/state.rs:294-348` (`normalize_tool_history` matches by `call.id`)
  - `crates/vp-core/src/agent/context/state.rs:410-420` (stored assistant `tool_calls`)
- **What breaks:** When a provider omits a tool-call `id`, dispatch synthesizes `call_{turn}_{index}` for the tool result and tool message, but the stored assistant `agent.message`/message event retains the original empty `call.id` (`body.rs:1900-1930`). On resume, `normalize_tool_history` looks up results by `call.id` (empty) and cannot match the stored tool result with ID `call_turn_index`; it synthesizes an error result for the assistant call and drops the real tool result as an orphan (`state.rs:320-345`). The model then sees "did not complete" and may re-issue work, and providers that require non-empty IDs may reject the empty assistant tool-call ID.
- **Recommended fix:** Normalize/synthesize tool-call IDs once before persisting the assistant message and emitting `agent.message`, and use the same IDs for journaling, conversation, events, and provider requests. Add a regression test with empty tool call IDs and a resume.

### RL-23 — `wait_for_approval_with` treats any watch change as cancellation and lacks cancellation reason

- **Severity:** LOW
- **Files/lines:**
  - `crates/vp-core/src/agent/dispatch.rs:1321-1328`
  - `crates/vp-core/src/agent/dispatch.rs:1279-1287` (`wait_for_question` similar)
- **What breaks:** `_ = cancel_rx.changed() => ApprovalOutcome::Cancelled` does not inspect `*cancel_rx.borrow()`; if the watch value toggles false (currently `RunControl::cancel` only sets true, but future pause/resume reuse of the channel or sender drop) the wait would cancel incorrectly. The cancel sender is held by `RunControl`, so sender drop isn't expected, but the pattern is brittle compared with checking the value. Also cancellation during approval wait is reported as cancelled without distinct reason, losing whether it was operator cancel vs preempt in journal outcome (`approval_completed` records `"cancelled"` for both).
- **Recommended fix:** On `changed()`, verify `*cancel_rx.borrow()` is true (else continue); distinguish `Cancelled` vs `Preempted` in the journal outcome/telemetry if needed.

---

## Cutting Corners / TODOs / Missing Tests

### Shortcuts / structural observations (not all are defects, but are long-term ADE risks)

1. **No `TODO`/`FIXME`/`unimplemented!` shortcuts in the audited files.** The code is heavily documented with ADR-style comments and explicit invariants. The shortcuts are structural:
   - `run_loop/body.rs` is a ~2,600-line monolithic loop with ~20 inline branches and many `#[allow(clippy::too_many_arguments)]` calls; `execute_tool_calls` (`tool_calls.rs:120-152`) takes 31 parameters, `run_loop_body` takes 14. The parallel fast path was added alongside sequential dispatch rather than sharing preprocessing/result/failure helpers, producing RL-6/RL-21.
   - `service_run/start.rs:542-647` (`spawn_run`) and `service_run/plan_run.rs:287-373` duplicate spawn/admission/cancel/finalize logic; the plan-resume variant already diverged (missing leader failure status, steering cleanup, top-level journal — RL-5).
   - `run_loop/plan_resume.rs` has no durable top-level run journal and no steering-boundary cancellation; plan resume crash/recovery is weaker than prompt-run recovery.
   - **No hard child-run safety ceiling:** `max_turns = explicit_max_turns.unwrap_or(u32::MAX)` (`body.rs:644`), `owns_turns = top_level && spec.role == Leader` (`body.rs:630`), no-progress tracking only for top-level Leader; child roles have no turn cap when `config.max_turns` is None and rely on session budget/guard/operator cancel. Combined with RL-6's parallel failure-guard bypass, an unbounded-budget child can loop indefinitely on model responses. The code comments call “no hidden turn ceiling” intentional, but a production ADE needs a bounded per-run safety valve for child agents or a resource-governor/loop detector at a lower layer.
   - Several budget paths construct `SessionBudget` ad hoc from raw session rows rather than one shared factory (RL-8), and several manual/foreground operations use `begin_manual_operation`/`begin_operation` with only an in-memory `runs` map (no durable lease, no session status transition), while long runs use `session_runs` + lease; serialization relies on process-local mutex only.
   - `service_run/context.rs` and `context/state.rs` mix sync git/SQLite work into async paths (RL-13).
   - Error observability uses `let _ =` in several runtime paths (`start.rs`, `plan_run.rs`, `dispatch.rs`, `tool_calls.rs`, `entry.rs`) where failures are only logged at most; see RL-14/RL-20/RL-21. `let _ =` at `body.rs:1519` is acceptable (diagnostic emit failure does not discard provider accounting) but the pattern is widespread.

### Specific missing regression tests to add

1. **Child/compaction integrity (RL-1):**
   - Child run (`top_level = false`, `conversation_ids = None`) with non-empty initial user objective, memory brief/anchor present, and context > hard limit; assert `context.compacted` event is emitted, IDs remain aligned, user objective is not rewritten when compaction returns false, and subsequent compaction trims correctly.
   - Child assistant/tool messages and parallel read tool results keep `conversation_ids` aligned.

2. **Cancellation semantics (RL-2, RL-3, RL-18, RL-21):**
   - Cooperative `session.run.cancel` during a slow fake `shell`/`mcp`/`fetch_url` tool; assert tool stops before tool deadline, cancellation is recorded, and side-effect-unknown handling is consistent. Existing tests cover `session.preempt` for shell (`agent/tests.rs:23557`) but not cooperative cancel for token-observing tools.
   - Deterministic lost-wakeup tests: cancel immediately before/after subscribe for `wait_for_question` (using a fake `ask_user` tool), `wait_for_cancel` via scope-lock contention and admission/capacity queue, and parallel batch preparation.
   - Cancel during a multi-tool assistant turn (serial and parallel): assert every assistant tool call gets a corresponding tool result/journal row or cleanup event.
   - Cooperative provider-stream cancel: assert partial text behavior and usage settlement are as intended.

3. **Auto-budget state machine (RL-4, RL-7, RL-8, RL-9):**
   - Auto pause vs operator resume race: resume lands between `control.pause()` and `update_session_status("paused")`; assert final session status is `running` and no stuck `paused`.
   - Top-level Leader Auto session with first-call cost/time estimate near cap (zero forecast) and hard caps; assert it extends or pauses via Auto state rather than terminating `BudgetExceeded(session_cost/time)`.
   - Auto session momentarily exhausted at turn start with context above hard limit; assert compaction occurs after extension before the provider request.
   - Manual compact/warm/restore preflight with Auto effective budget different from raw `Session` row and with operator top-up/unlimited; assert effective budget used.
   - Compaction summary provider error/early size break/empty summary; assert usage/cost is recorded and reservations released correctly; cost-capped compaction/warm asserts no overshoot.
   - `max_tokens: None` request; assert request explicitly caps output to the reserved/configured budget.

4. **Parallel dispatch parity (RL-6, RL-21):**
   - Alias parameter (`file_path` etc.) and invalid-shape arguments run alone vs in a parallel read batch; assert identical validation/normalization behavior.
   - Repeated failing read tools in parallel batches hit `ToolFailureGuard` and stop the run (`agent.tool_failure_loop`), matching sequential behavior.
   - Contract decision non-Allow in second parallel pass fails closed (test harness with mutable/contract-usage check).
   - Parallel batch cancel/join failure leaves consistent journal/events (no dangling started/intent rows after cleanup).

5. **Plan resume (RL-5):**
   - `execute_team_plan` returns Err after leader marked running; assert leader agent status becomes `failed`, session finalized `failed`.
   - Pending steering exists when plan resume ends; assert it is cancelled and does not leak into a subsequent Leader prompt run.
   - Crash/resume behavior for plan resume (document/verify whether recoverable via scheduler/session state or add run journal).

6. **Conversation/resume/duplicate-write (RL-10, RL-15, RL-22):**
   - `context.compacted.through_message_id` missing from stored messages: assert runtime reconstruction fails closed or warns rather than reloading full pre-compaction history (match restore preflight).
   - Resumed write whose effect receipt is `unknown`/`Blocked`: assert effect-blocked result semantics are preserved on duplicate replay.
   - Effect-context `head_commit` failure behavior.
   - Provider tool calls with empty `id` persisted then resumed: assert normalized IDs match assistant message, tool results, events, and journal; no synthetic “did not complete” for completed work.

7. **Identity/MCP prompt parity (RL-11, RL-12):**
   - Two same-title/role Worker identities in one session, each bound to different workspace identity; assert prompt `agent/identity` and memory tail correspond to `spec.identity_id` and prompt hash/identity telemetry matches.
   - First-use MCP server with no pins: compare preview/warm bundle/tools/hash with actual first run after pin sync; assert no TOFU-only tools in warm/plan/checkpoint that the real run excludes.

8. **Approval/question/error fidelity (RL-14, RL-17, RL-19, RL-20):**
   - Simulate failure resolving supervisor-approved/denied approval or closing timed-out/cancelled question; assert pending rows are reconciled and errors are logged/emitted, not silently swallowed.
   - Registry tool returning typed error; assert `tool.finished`/tool result carries original error code/retryability.
   - Journal `finish_*` persistent failure: assert recovery sweep/event surfaces `running` row, not just log.
   - Early budget-exhausted run start: assert budget registry/unlimited flag/plan task cleanup matches `finalize_session`.

---

## Production-Readiness Verdict

**Not production-ready yet as an ADE runtime, despite a strong architecture and extensive integration test suite.** The audited area has mature mechanisms on paper (durable run journals, preemption tokens with partial-usage settlement, effect receipts, task contracts, approval broker, identity/workspace bindings, Auto-Budget, prompt-prefix/cache-epoch accounting, and many end-to-end tests in `agent/tests.rs`), and I found no panics/`unwrap`/`expect` in the run-loop library paths and no TODO/FIXME/unimplemented shortcuts. However, several concrete correctness defects survive in the exact paths that matter for long-lived autonomous sessions: child-agent compaction is structurally broken and can mutate the live prompt without a persisted boundary (RL-1); cooperative cancellation cannot interrupt the highest-risk tools and has lost-wakeup races that can stall waits/handle cancel incorrectly (RL-2/RL-3); an operator resume can leave an actively running Auto session marked `paused` (RL-4); plan-resume errors leave the Leader stuck `running` and skip steering/durable-run boundaries (RL-5); and the parallel read fast path diverges from sequential validation/failure-guard/cleanup behavior (RL-6). These should be fixed with the regression tests listed above before calling the runtime production-ready; medium issues (budget/Auto state holes, prompt identity/TOFU mismatch, blocking git/SQLite on async threads, swallowed approval/question errors, effect replay semantics) should be scheduled immediately after. The core design is sound enough that targeted fixes, not a rewrite, are warranted.

---

*Report generated read-only for `docs/audits/2026-12-16-full-code-audit/01-run-loop.md`; no source, test, or configuration files were modified.*
