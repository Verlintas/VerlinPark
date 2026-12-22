# Regression Review: Approvals, Permissions, Runtime, and Context

Review basis: committed diff `a75f5bd6..f38902b9`, requested ADRs 0292, 0293, 0300, 0304, 0307, 0310, 0314, and 0320, and the current scoped implementation. Uncommitted working-tree changes were not reviewed. No source, test, or configuration files were modified.

## 1. CRITICAL/HIGH findings

### RG-A1 — Parallel shell calls can mutate overlapping workspace state concurrently

**Severity:** HIGH  
**Location:** [crates/vp-core/src/agent/run_loop/body.rs:2327](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/agent/run_loop/body.rs:2327), [crates/vp-core/src/agent/run_loop/body.rs:2669](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/agent/run_loop/body.rs:2669)

**Evidence:** The new parallel eligibility rule accepts every shell call with `parallel: true` when its assessed risk is at most `WorkspaceWrite`. There is no write-scope extraction, pairwise disjointness check, or command-level conflict check. The calls are then spawned concurrently in the same worktree, up to four at a time. `ADR-0293` describes `parallel` as safe for non-host/non-destructive commands, while `ADR-0300` says shell calls are eligible at `WorkspaceWrite`; neither implementation path establishes that two workspace writes are non-overlapping.

For example, two provider calls in one turn can both set `parallel: true` and run `printf a > src/x` and `printf b > src/x`, or one can run `git add/commit` while another edits the same file. Both pass the current gate and execute concurrently. The later Verifier/Integrator checks cannot restore the lost write or make the result deterministic.

**Impact:** Data loss, nondeterministic file contents, corrupted generated output, and misleading journal/effect evidence. This also gives a shell command a concurrency capability that ordinary workspace write dispatch does not have. A shell command whose risk classifier remains `WorkspaceWrite` is not necessarily read-only or conflict-free.

**Fix:** Restrict the parallel shell fast path to commands proven read-only, or require a parsed, bounded write-scope declaration and reject any overlapping scopes before preparing any journal/effect state. Treat shell commands that can write, commit, spawn a background process, or use redirection as sequential unless a conservative parser can prove disjointness. Add a regression test with two parallel shell calls targeting the same file and assert that the batch falls back to sequential dispatch; add a second test for two explicitly disjoint workspace paths.

### RG-A2 — Supervisor denial resolution errors escape and leave the approval pending

**Severity:** HIGH  
**Location:** [crates/vp-core/src/agent/dispatch.rs:788](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/agent/dispatch.rs:788)

**Evidence:** In the `ReviewOutcome::Denied` branch, the code sets `supervisor_denial` and then calls `resolve_approval_as(..., "supervisor", ...)` with `?`. If the resolution write fails, `authorize_tool_call` returns an error before it reaches the later denial result. The approval row therefore remains pending unless the store operation happened to commit before returning the error. This contradicts ADR-0292’s requirement that resolution failures be handled fail-closed and that a supervisor denial short-circuit the wait. It also contradicts ADR-0314’s statement that approval resolution has one durable winner and later attempts observe the persisted status: on this failure path there may be no durable winner at all.

The approved branch handles an inability to record the decision by converting it to a fail-closed denial, but the denied branch does not have the equivalent handling.

**Impact:** A supervisor can deny a request, the provider call is aborted with an internal error, and the approval remains visible as pending. In Smart/Strict this can leave an operator-facing row that no longer corresponds to a live wait. In Unattended the same provider/store failure can escape the bounded “never leave a pending approval” contract and cause repeated retry or scheduler churn.

**Fix:** Handle the denial resolution result like the approval result: log the failure, keep the effective tool decision denied, and return a typed denial/failure outcome after attempting a fail-closed resolution. If the row cannot be resolved, emit an explicit unresolved-resolution diagnostic and ensure the caller does not wait on the receiver. Add a store-failure injection test covering supervisor denial, asserting the tool is denied and the approval state/result is explicit rather than silently left pending.

### RG-A3 — Bounded compaction reload selects the oldest 1,000 events, not the newest

**Severity:** HIGH  
**Location:** [crates/vp-core/src/agent/context/state.rs:607](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/agent/context/state.rs:607), [crates/vp-store/src/store/events.rs:800](/Users/apple/orca/projects/VerlinPark/crates/vp-store/src/store/events.rs:800)

**Evidence:** `load_conversation` calls `recent_events_of_kind(..., 1_000)` and reverses the returned vector before passing it to `resolve_compaction_boundary`. The underlying query orders by `seq ASC LIMIT ?3`, so when a session has more than 1,000 `context.compacted` events, the returned rows are the oldest 1,000, not the latest 1,000. Reversing them makes the oldest event appear newest to the resolver. The same store method is used by checkpoint ownership selection in `agent/service_run/context.rs`.

The code comments and ADR-0300 describe a “newest bounded event window,” but the SQL does not implement that contract.

**Impact:** Long-lived sessions can reload an obsolete compaction boundary after the 1,000-event limit is crossed. The active conversation may include messages that the latest compaction summarized, or inject an old summary and discard the wrong message prefix. Checkpoint selection can likewise attach a new manual checkpoint to an old boundary. This defeats the fail-closed boundary work precisely on the sessions most likely to need bounded loading.

**Fix:** Query `ORDER BY seq DESC LIMIT ?`, then sort the bounded result ascending before consumers that expect chronological order, or add a store method with explicit newest-first semantics and use it consistently. Add a test with 1,001 compaction events whose newest boundary has a distinct `through_message_id`; reload must select that newest boundary.

### RG-A4 — Parallel shell calls bypass contract mutation accounting

**Severity:** HIGH  
**Location:** [crates/vp-core/src/agent/run_loop/body.rs:2465](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/agent/run_loop/body.rs:2465), [crates/vp-core/src/agent/run_loop/tool_calls.rs:501](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/agent/run_loop/tool_calls.rs:501)

**Evidence:** The sequential dispatcher obtains a `contract_mutation` delta from `authorize_tool_call` and records it with `record_intent_mutation` after the effect gate permits execution. The parallel preflight calls `contract::authorize` directly and records only the intent decision. It never computes or records `mutation_delta` for the candidate before spawning it. This is material for parallel shell calls: `mutation_delta` recognizes shell commands containing `git commit` and counts a commit, while the parallel path permits shell calls and executes them without updating `run_contract_usage`.

The parallel path therefore has different contract accounting from the sequential path, despite ADR-0300’s stated parity for contract/effect/journal handling.

**Impact:** A task with a contract commit cap can issue one or more parallel shell `git commit` calls without consuming the mutation budget. The runtime may then accept a sequence that sequential dispatch would deny or escalate. This is an authorization/accounting bypass rather than a cosmetic telemetry difference.

**Fix:** Reuse the same authorization helper and mutation-delta calculation for parallel calls, with a read-only preview followed by an authoritative per-call decision. Reserve or record each delta in deterministic provider order before spawning, and roll back/settle prepared deltas if batch preparation aborts. Add a test with a one-commit contract cap and two parallel shell commit calls; the second must be denied or the whole batch must fall back to sequential behavior.

## 2. MEDIUM/LOW findings

### RG-A5 — Rebuild rejects naturally expired approval templates

**Severity:** MEDIUM  
**Location:** [crates/vp-core/src/rebuild.rs:592](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/rebuild.rs:592), [crates/vp-core/src/approvals.rs:975](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/approvals.rs:975)

The rebuild path validates every manifest template with `validate_template_expiry`, which rejects any expiry at or before the current time. Expiry is a normal persisted state for a template; an expired template should stop matching while remaining inspectable/auditable. A daemon stopped overnight, followed by `vp db-rebuild`, can now fail the whole rebuild because a valid previously-created template has expired. The same strict check exists in the store restore helper.

Preserve expired rows during restore/rebuild and validate timestamp shape and maximum lifetime at creation/update time. If imported data must reject malformed future ranges, separate “structural restore validation” from “active template creation validation.” Add a fixture that creates a template, advances the fixture clock past expiry, and successfully rebuilds while the template remains disabled for matching.

### RG-A6 — Parallel authoritative approval evaluation still runs synchronously on the async worker

**Severity:** LOW/MEDIUM  
**Location:** [crates/vp-core/src/agent/run_loop/body.rs:2428](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/agent/run_loop/body.rs:2428)

ADR-0304 moves approval broker reads/writes to `spawn_blocking` in `authorize_tool_call`, but the new parallel second pass directly calls the synchronous `engine.evaluate_tool_permission`. That function reads templates/grants and can consume a template and write an audit row under the SQLite mutex. A large or contended approval store can block a Tokio worker, undermining the remediation’s runtime hardening and making cancellation less prompt during batch setup.

Use the same blocking boundary as sequential authorization, or provide an async engine wrapper. Add a contention test that holds the store lock while a parallel batch prepares and verifies that unrelated async work remains schedulable.

### RG-A7 — Parallel preflight does not use the same authorization inputs as execution

**Severity:** LOW/MEDIUM  
**Location:** [crates/vp-core/src/agent/run_loop/body.rs:2321](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/agent/run_loop/body.rs:2321), [crates/vp-core/src/agent/run_loop/body.rs:2422](/Users/apple/orca/projects/VerlinPark/crates/vp-core/src/agent/run_loop/body.rs:2422)

The preflight and second pass reconstruct a bare permission assessment and call the approval broker directly. They do not run the full `authorize_tool_call` path, so verifier restrictions, experimental-tool consent, CUSTOS containment probes, dynamic MCP forcing, and the same contract tool/MCP trust inputs are not represented in the parallel candidate decision. Most of these tools are excluded from the safe set, but shell and the newly eligible remote/read tools still rely on this reduced path. The code is therefore vulnerable to future eligibility additions silently diverging from sequential policy.

Centralize the shared authorization/preview inputs and add a parity test that exercises every tool admitted by `is_parallel_safe_tool` under changed project policy, role restrictions, and CUSTOS safe mode.

## 3. Test weaknesses and documentation mismatches introduced

- The committed parallel-shell test only proves overlap and result order ([crates/vp-core/tests/audit_runtime_context.rs:306](/Users/apple/orca/projects/VerlinPark/crates/vp-core/tests/audit_runtime_context.rs:306)). It does not test overlapping write targets, write-scope disjointness, contract mutation caps, effect/journal cleanup after a concurrent write, or a policy change during the authoritative second pass.
- The approval race test covers concurrent operator versus timeout resolution, but there is no failure-injection test for supervisor resolution. The unhandled `?` at [dispatch.rs:796] is therefore not covered by ADR-0292/0320’s fail-closed claim.
- Context tests cover a small in-memory event vector and a missing boundary, but do not cover the store’s bounded query semantics at more than 1,000 events. The “recent events” naming and ADR-0300 wording claim newest-window behavior that the SQL does not provide.
- Instruction tests cover content changes for core sections, but the scoped changes do not add a full prompt rebuild test proving that a changed shipped recipe/safety section is selected after an existing pinned row is loaded through the real session prompt path. The implementation appears directionally correct, but the persistence/reload boundary remains under-tested.
- ADR-0300 says parallel batches preserve contract handling and that shell calls retain approval/contract/effect/journal parity. RG-A1 and RG-A4 show that the current shell path does not satisfy those statements for overlapping writes and mutation accounting.
- ADR-0307 says supervisor selection requires a live related acyclic lineage, and the lineage tests are good for malformed records, but the resolution transaction failure path is not covered. Lineage validity does not guarantee resolution durability.

## 4. Verdict

**Remediation introduced regressions in this area.** The most consequential are the parallel shell fast path: it enables concurrent workspace mutation without a conflict/scope gate and omits contract mutation accounting. The context hardening also contains a direct newest-versus-oldest query mismatch that can select stale compaction state after the bounded window is exceeded. Approval review is mostly fail-closed, but supervisor denial resolution still has an error-propagation hole that can leave a pending approval. These should be fixed before treating the approvals/runtime/context remediation as regression-free.
