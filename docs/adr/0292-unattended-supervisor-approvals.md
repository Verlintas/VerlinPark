# ADR-0292: Unattended supervisor approvals, fail-closed asset-risk gate, escalate semantics, and execution-time consent

- **Status:** Accepted
- **Date:** 2026-12-16
- **Audit follow-up:** AP-1, AP-2, AP-3, AP-4, AP-5, AP-6, AP-9, TL-1, CS-3, RL-2, RL-3, RL-14

## Context

The 2026-12-16 full code audit found that the approval broker's Unattended
contract and the supervisor-delegated approval review (ADR-0244) did not match
the documented behavior:

- Unattended auto-allowed External-risk operations and only denied
  HostState/Destructive; it never used supervisor review for External
  candidates.
- The asset-risk gate was a free-form substring/key heuristic. HostState shell
  commands without matching markers (for example `osascript`, `ssh`, `docker`,
  `open`, `defaults` with indirection) and dynamic MCP tools named
  `mcp_<server>_<tool>` could be approved by the LLM supervisor.
- Escalate templates ignored `ApprovalMode::Unattended` (creating a blocking
  operator wait) and could be resolved by a supervisor in Smart/Strict. High-risk
  escalate templates were silently skipped by `template_can_allow`.
- `tool_help` fell through to the permissive External fallback; `mcp
  action=task_cancel` was ReadOnly; `remote_write` and native `computer` reads
  were External (auto-allowed in Smart/Unattended) despite ADR-0244's
  operator-owned summary.
- Project consent for experimental tools (`ProjectRunPolicy.experimental_tools`)
  was enforced only by schema advertisement; hidden direct `run_script` /
  `computer` calls could still execute.
- Cooperative cancel did not interrupt token-observing tools (shell, browser,
  computer, MCP, fetch, local HTTP, LSP); `wait_for_question` had a
  subscribe-after-check lost-wakeup race; approval resolution and question close
  errors were ignored; reviewer audit writes ignored errors and reviewer reason
  text was persisted without redaction.
- Direct `session.prompt`/start flows did not consistently enforce the CUSTOS
  Observer/Advanced Unattended admission gate after a mid-session mode switch.

## Decision

### 1. Unattended permission decisions

`permissions::decide(ApprovalMode::Unattended, assessment, false)` is now:

- `ReadOnly` / `WorkspaceWrite` → `Allow`
- `External` → `Ask` (a candidate for bounded supervisor review only)
- `HostState` / `Destructive` → `Deny` with an unattended reason
- `blocked` assessments remain `Deny` before mode logic

Internal `auto_approve` runs retain the Smart risk model and convert `Ask` to
`Deny`; they cannot block on a human or use the supervisor review path.

In `authorize_tool_call`'s `Ask` branch:

- Evaluation source is preserved instead of discarding it after
  `evaluate_tool_permission`.
- In Unattended mode the call **never** waits for a human:
  - Operator-only requests (escalate template, HostState/Destructive, or any
    asset-risk classification) are denied immediately with a clear reason and
    `permission.denied`. No approval row is created.
  - If no supervisor review route/budget is available, the call is denied
    immediately without creating a pending approval row.
  - If a supervisor route is available, one bounded review runs. `Approved`
    resolves the row `approved` and allows the call; `Denied`, `Failed`, or a
    failed/no-longer-pending resolution resolves the row `denied` and denies the
    call immediately. A pending approval can never be left behind in
    Unattended.
- In Smart/Strict the existing supervisor/operator behavior is preserved for
  supervisor-reviewable requests, with the following fail-closed changes:
  - Resolve errors are logged and handled instead of ignored (`let _ =`). A
    supervisor approval that cannot be recorded is denied fail-closed; a
    supervisor denial short-circuits the wait.
  - Supervisor review failure still falls back to the operator (pending row and
    bounded wait).
  - Operator-only requests (escalate, HostState/Destructive, asset risk) are
    routed directly to the operator and never to the supervisor.

### 2. Asset-risk gate is structural and fail-closed

`classify_asset_risk` (ADR-0244) is no longer the boundary for HostState or
Destructive reviews:

- Every `HostState` and `Destructive` assessment returns `Some(AssetRisk)`.
  Marker scanning only selects a more specific label (`Hardware` / `Account` /
  `System`); an empty or unmatched input defaults to `Some(AssetRisk::System)`.
- `Destructive` is always `System`.
- All `mcp` calls at HostState+ and every dynamic `mcp_`-prefixed tool name are
  `Account`.
- `computer` is always `System`; `browser` at HostState+ is `System`;
  remote ACP non-stdio and all `remote_*` tools are `Account`.
- Routine `ReadOnly`, `WorkspaceWrite`, and `External` non-asset requests (for
  example a Strict `write_file`) remain supervisor-reviewable (`None`).
- The dispatch layer independently forces `operator_only` when
  `risk.requires_human()` or the decision source is `TemplateEscalate`, so a
  classifier regression cannot route operator-owned work to the reviewer.

### 3. Escalate templates are operator-only and apply to all risk levels

- `evaluate_approval_rules` applies `template_can_allow` only to `allow`
  actions. `escalate` templates now match at every risk level (including
  HostState/Destructive) instead of being silently skipped.
- In Unattended mode an escalate template resolves to `Deny` immediately with
  `ApprovalDecisionSource::TemplateEscalate` and a reason stating that operator
  escalation is unavailable unattended. It never creates a blocking approval.
- In Smart/Strict an escalate template resolves to `Ask` with
  `ApprovalDecisionSource::TemplateEscalate`; dispatch routes it to the
  operator only (never the supervisor) and never waits off an LLM decision.
- Validation continues to allow deny/escalate templates to name high risks and
  continues to reject high risks for allow templates.

### 4. Classification corrections

- `tool_help` is explicitly `ReadOnly`, and a catalog-wide test iterates
  `BUNDLE_TOOL_CATALOG` against the explicit classifier so every built-in
  catalog tool has an explicit non-fallback classification.
- Generic `mcp` actions: `call` and `task_cancel` are `HostState`; inspection
  actions (`list`, `task_list`, `task_get`, `task_result`, `resources`,
  `read_resource`, `prompts`, `get_prompt`) are `ReadOnly`; unknown/missing
  actions fail closed as `HostState`.
- `remote_write` is `HostState` (operator-owned via the asset gate; Ask in
  Smart/Strict, Deny in Unattended), reconciling ADR-0156 with ADR-0244's
  remote-tools-stay-with-the-operator summary.
- Native `computer` reads/captures (`snapshot`, `permissions`, `apps`,
  `windows`, `displays`, `wait`, single-window `screenshot`) are `HostState`
  rather than silently auto-allowed `External`; sensitive targets remain
  blocked/Destructive per GUI policy, and input actions stay HostState with
  destructive chords Destructive. `close` remains ReadOnly helper lifecycle.
- The unknown-name External fallback is retained only for non-catalog tools
  (dynamic MCP bindings are separately forced to HostState by dispatch).
  Capability-gated built-ins that are not allowed on the current surface are
  rejected by `known_tool` before execution.

### 5. Experimental-tool consent is enforced at execution time

`ProjectRunPolicy.experimental_tools` (ADR-0282) is no longer advertisement-only:

- `execute_tool_calls` rejects a hidden `run_script`/`computer` call before the
  approval broker when the frozen surface capability is off, returning a typed
  `PERMISSION_DENIED` error that names the missing project opt-in. No
  `tool.started`, approval row, or execution occurs.
- `authorize_tool_call` independently reads
  `ProjectRunPolicy.experimental_tools` for `run_script`/`computer` and returns
  `Deny` (emitting `permission.denied`) if the policy is disabled or cannot be
  read. This is defense in depth for any path that bypasses the capability
  snapshot.
- `known_tool` now rejects catalog tools whose capability gate is off on this
  surface. Legitimate `tool_search` promotions still work because promoted
  built-ins are filtered through the same capability surface and become
  advertised on the next turn.
- Code Mode inner approvals receive the session budget (`Option<&SessionBudget>`)
  instead of `None`, so Strict inner writes can use the same supervisor review
  path as direct calls (AP-6).

### 6. Cancellation, waiting, and error fidelity

- Cooperative cancellation is raced against token-observing tools as well as
  ordinary registry tools in `execute_tool_calls`, converting cancel into
  `LoopOutcome::Cancelled`; preemption tokens still handle wall-clock/tool
  deadlines and explicit preemption.
- Both registry-tool branches subscribe to the cancellation watch before
  checking `*cancel_rx.borrow()` so a cancellation cannot be lost between check
  and select.
- `wait_for_question` and `wait_for_approval_with` subscribe/check the current
  watcher value first (and check the preemption token) to remove the
  lost-wakeup race.
- Approval resolution failures are logged and handled fail-closed (supervisor
  approval that cannot be recorded denies; timeout/cancel resolution failures
  are logged). Question close failures on cancel/timeout are logged. Registry
  tool errors use `ToolOutput::from_tool_error` to preserve the typed failure
  contract.
- `review_approval` fails closed if the start or decision audit event cannot be
  persisted; failure audit append errors are logged. Reviewer reason text is
  redacted with the persistence boundary helper and bounded to 4,000 chars
  before storage/return. Contract fields in the reviewer prompt are bounded, and
  the serialized JSON escapes angle brackets so untrusted input cannot close
  the `<request>` delimiter.
- Reviewer token reservations are settled on every exit path; if provider
  error/timeout occurs after usage was emitted, partial usage is recorded and
  charged (estimated usage is still used only when no provider usage was
  emitted). Cost reservation remains unimplemented.

### 7. CUSTOS Unattended admission

- `agent.approval_mode.set` and `agent.runtime_config.set` require every
  project to pass `CustosGuard::ensure_project_allowed(..., Unattended, 0)`
  before switching the daemon-wide mode to Unattended.
- `session.prompt` and `session.run.resume` check the session's project against
  the same gate when the current mode is Unattended, closing the "created while
  Smart, switched to Unattended, then prompted/resumed" bypass without
  `agent.configure` changing its existing admission behavior (session creation
  and dispatch remain gated).
- The remaining gap is in `AgentService::start_inner` and
  `AgentService::resume_run_inner`
  (`crates/vp-core/src/agent/service_run/start.rs`): direct in-process
  `AgentService::start`/`start_with_operation`/`resume_session_run` calls (not
  through the daemon RPC) still check only `ensure_dispatch_allowed` and need
  the same `ensure_project_allowed(..., CustosGateReason::Unattended, 0)` check
  when the effective config mode is Unattended. That file was outside this
  change's ownership.

## Consequences

- Unattended never blocks waiting for a human, including with escalate
  templates, HostState tool calls, or unreviewed External actions. It may deny
  more often than before; External actions now need a supervisor (or are denied)
  and native computer/remote writes require an operator decision outside
  Unattended.
- Smart/Strict supervisor approval is narrower and structurally bounded:
  HostState/Destructive and dynamic MCP work always routes to the operator, and
  escalate templates never reach the supervisor.
- Experimental tools are actually gated by project consent at execution time.
- Cancellation interrupts long-running token-observing tools promptly; wait
  helpers no longer have subscribe-after-check lost wakeups.
- Direct in-process start/resume still needs the tiny `start_inner` /
  `resume_run_inner` CUSTOS additions noted above; the daemon RPC paths are
  covered.
- Existing Code Mode tests in `crates/vp-core/src/agent/tests.rs` that call the
  formerly hidden `run_script` tool without project opt-in now receive
  `PERMISSION_DENIED`; those tests need `ProjectRunPolicy.experimental_tools =
  true` on their project fixture (that test file was outside this change's
  ownership).

## Tests

- `crates/vp-core/src/permissions.rs`: Unattended External Ask / HostState deny,
  tool catalog completeness, `tool_help`, MCP `task_cancel`/unknown action,
  `remote_write` HostState, native `computer` HostState updates.
- `crates/vp-core/src/approvals/tests.rs`: Unattended escalate immediate deny,
  high-risk escalate template evaluation in Smart/Unattended.
- `crates/vp-core/src/agent/approval_review.rs`: adversarial HostState/dynamic
  MCP asset-risk matrix, routine reviewable requests, reviewer reason redaction
  and bounds, prompt delimiter escaping.
- `crates/vp-core/tests/audit_unattended_approvals.rs`: end-to-end Unattended
  HostState denial, External-without-supervisor immediate denial, escalate
  template immediate denial, hidden experimental tool consent denial, and
  cooperative cancel interrupting a token-observing shell tool.
