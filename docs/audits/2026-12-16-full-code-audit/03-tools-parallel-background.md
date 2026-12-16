# Full Code Audit — Tool Execution, Parallel Calls, and Background Work

- **Date:** 2026-12-16
- **Repository:** `/Users/apple/orca/projects/VerlinPark`
- **Scope:** Agent tool execution and background work: `crates/vp-core/src/agent/tools.rs` and `crates/vp-core/src/agent/tools/*`, `crates/vp-core/src/agent/dispatch.rs`, `crates/vp-core/src/agent/run_loop/body.rs` (turn/tool loop), `crates/vp-core/src/agent/run_loop/tool_calls.rs`, `crates/vp-core/src/agent/schemas.rs`, `crates/vp-core/src/agent/script.rs` + `crates/vp-core/src/script.rs` (Code Mode), `crates/vp-core/src/agent/delegation.rs` (`delegate` / `delegate_many`), `crates/vp-core/src/agent/plan/worker.rs`, `crates/vp-core/src/process_supervisor.rs`, `crates/vp-core/src/tooling/process.rs` (`process`, `wait_for`), `crates/vp-core/src/tooling/http.rs` (`local_http`), `crates/vp-core/src/tooling/git.rs`, `crates/vp-core/src/tools.rs` (shell), `crates/vp-core/src/browser.rs`, `crates/vp-core/src/computer.rs`, and the capability gates in `crates/vp-core/src/tool_bundle.rs` / `crates/vp-core/src/agent/context/bundles.rs`.
- **Method:** Read-only static audit of the current tree. No source, test, configuration, or other files were modified; no tests or runtime commands that mutate state were executed. All references are `path:line` against the current working tree.

---

## Executive Summary

1. **Parallel tool calling** exists only as a **bounded read-only fast path** for turns where *every* provider-returned tool call is a known read-only repository tool and passes a non-consuming approval/contract preview. It runs at most **4** concurrent Tokio tasks, preserves original call order for results, and falls back to the sequential dispatcher if any call is unsafe, mutating, requires approval, or fails preparation. The sequential path remains the security/completeness reference.
2. **Background work** is narrow: `process action=start` is a genuine daemon-owned background OS child (with durable SQLite/event rows and restart reconciliation); MCP async tasks are **poll-only handles**, not daemon-driven background jobs; `delegate`/`delegate_many`/`run_script` are **synchronous/blocking** tool calls; `wait_for_gate` and `timer` hand off to deferred continuations rather than sleeping in a background tool. There is no generic background tool-execution handle.
3. **`delegate_many` is not fire-and-forget.** It is Manager-only, accepts 1–10 tasks, reserves per-session Worker slots, runs child `run_loop` futures concurrently with `join_all`, then performs `finish_worker` (commit/Verifier/merge queue/Integrator) sequentially before returning to the Manager.
4. **Release blockers found:** the project `experimental_tools` consent gate for `run_script`/`computer` is enforced only by schema advertisement and can be bypassed by a provider calling hidden tool names; the shell tool has two independent timeout/cancellation defects (reader-join hang; token-path timeout misclassification); the process supervisor can orphan a live child if the post-spawn store update fails, and can orphan background descendants after the tracked shell exits.

---

## 1. Parallel Tool Calling

### 1.1 Sequential path (default / reference behavior)

When a provider turn returns `tool_calls`, `run_loop_body` hands them to `execute_tool_calls` unless the all-safe parallel condition matches (`crates/vp-core/src/agent/run_loop/body.rs:2020-2028`, `2406-2442`). `execute_tool_calls` iterates one call at a time and awaits each call to completion before starting the next (`crates/vp-core/src/agent/run_loop/tool_calls.rs:169`).

For **each** sequential call, the dispatcher performs the full pipeline:

1. **Boundary gates:** wait for pause/task resume (`wait_for_task_resume`), check cancellation/preemption, check session budget exhaustion (`tool_calls.rs:170-180`).
2. **Progress observation:** best-effort `touch_task_progress` (`tool_calls.rs:181-192`).
3. **Argument parse:** empty/whitespace is `{}`; non-object or invalid JSON is rejected as typed `INVALID_ARGUMENT` without executing (`tool_calls.rs:198-223`, `dispatch.rs:48-60`).
4. **Aliases and schema validation:** `normalize_argument_aliases` then `validate_arguments` against the advertised schema; shape errors become typed tool failures (`tool_calls.rs:224-254`; alias implementation `tooling/schema.rs:325-348`).
5. **Known-tool check** and duplicate-write journal replay check (`tool_calls.rs:255-317`).
6. **Authorization:** `authorize_tool_call` performs risk assessment, safe-mode containment check, contract intent authorization, approval broker (including supervisor review and wait/approval timeout), mutation accounting, and active-skill denial (`dispatch.rs:249-608`; called at `tool_calls.rs:406-433`). Cancellation while waiting for approval returns `Cancelled` (`tool_calls.rs:434-436`).
7. **Effect/journal gate:** `prepare_tool_effect_gate` plans the effect, replays a completed effect, blocks an unresolved `unknown` effect, or writes the run-journal intent in the same transaction as the effect intent (`dispatch.rs:622-758`; called at `tool_calls.rs:446-469`).
8. **Execution token:** creates a per-tool child preemption token from the run token and optional project tool deadline (`tool_calls.rs:491-496`). Protocol-aware tools observe the token themselves; other tools are raced against `tool_cancel` / tool-token cancellation with an outer `select!` (`tool_calls.rs:2076-2108`; token-observing list `preemption.rs:351-364`).
9. **Completion:** normalizes failure, records preemption events/side-effect uncertainty, shapes/spills output, settles effect and journal completion with one `tool.finished` event, appends the tool message (`tool_calls.rs:2131-2226`; `dispatch.rs:766-823`, `1106-1171`).
10. **Deferred hand-off:** if a tool set `deferred_wait` (external gate wait), remaining sibling calls in that turn are **not executed** and each receives a synthesized `TOOL_FAILED` result so provider history remains valid (`tool_calls.rs:2221-2258`).

### 1.2 Parallel read-only fast path: eligibility and mechanics

**Eligibility gate** (`crates/vp-core/src/agent/run_loop/body.rs:2020-2028`):

- `tool_calls.len() > 1`, and
- **every** call satisfies `is_parallel_safe_tool(&call.name)`,
- role policy allows the tool (`spec.role.allows_tool(profile, name)`),
- active skill allows the tool (if one is active), and
- the tool is either in `config.tools` (registry) or is exactly `read_tool_output`.

**Parallel-safe allowlist** (`crates/vp-core/src/agent/dispatch.rs:1234-1255`):

`read_file`, `list_dir`, `grep`, `find_files`, `file_info`, `read_files`, `project_profile`, `git`, `repo_map`, `find_symbol`, `find_references`, `dependency_graph`, `build_context`, `affected_tests`, `read_tool_output`, `remote_read`, `remote_list`, `remote_git`.

`shell` and `fetch_url` are deliberately excluded (comment at `dispatch.rs:1232-1233`). Note that `remote_read`/`remote_list`/`remote_git` are remote/network operations despite the adjacent “network calls should not fan out” comment; they are schema-constrained to read-only actions (`tooling/remote.rs:478+`, `tooling/git.rs:1-84`).

**Preparation and fallback** (`body.rs:2033-2115`):

- Builds `prepared` in original call order. Each call is parsed (`body.rs:2041-2047`).
- Risk assessment is run with project GUI policy (`body.rs:2048-2053`).
- If a task contract exists, `contract::authorize` must return `Allow`; otherwise the **whole batch** is discarded and the turn uses the sequential dispatcher (`body.rs:2054-2074`). No intent decision is recorded on the abandoned preview.
- The persisted approval broker is previewed with a **non-consuming** template hook; only `ApprovalDecision::Allow` survives (`body.rs:2075-2101`; `dispatch.rs:199-240`). Any `Ask`/`Deny`/preview error discards the batch and falls back to sequential.
- A missing registry tool other than `read_tool_output` discards the batch (`body.rs:2102-2106`).

**Real decision recording** (`body.rs:2116-2172`):

- If at least one call survived, the path re-runs contract authorization and records `intent.decision` once per candidate (`body.rs:2122-2148`), then runs the real `evaluate_tool_permission` once per candidate (`body.rs:2149-2163`).
- If a concurrent policy change makes any real decision non-`Allow`, the whole run returns an error (`"approval policy changed while preparing a parallel read batch ..."`, `body.rs:2164-2171`) instead of falling back or emitting per-call denials. This fails closed but is a coarse run-level failure.

**Execution** (`body.rs:2173-2306`):

- Emits `tool.started` and writes journal intents for all prepared calls in original order (`body.rs:2173-2202`).
- Creates a batch token child of the run token (`body.rs:2208-2209`), and computes the optional per-tool deadline from project preemption policy (`body.rs:2214`).
- Creates a `tokio::task::JoinSet` and initially spawns **4** tasks (`body.rs:2216-2244`). When a task joins, the next pending item is spawned (`body.rs:2275-2303`). **Concurrency limit is 4.**
- Each spawned task receives cloned `ToolContext`, `Engine`, `Session`, and its own per-tool child token under the batch token (`body.rs:2221-2226`). `execute_parallel_tool` races the tool future against the per-tool deadline token; on deadline it drops that tool future and returns a preemption `ToolOutput` (`dispatch.rs:1178-1230`).
- The driving `select!` (`body.rs:2250-2306`):
  - Session cancel (`cancel_rx.changed()`) → `set.abort_all()` and returns `LoopOutcome::Cancelled` (`2251-2254`).
  - Batch/run preemption token → `set.abort_all()`, emits a `tool.preempted` snapshot with `parallel_batch_aborted`, returns `Cancelled` (`2255-2266`).
  - Join error (panic/task failure) → returns a run-level `anyhow` error (`2270-2272`).

**Ordering and completion** (`body.rs:2307-2402`):

- Per-tool deadline snapshots are emitted individually; a tool deadline does not abort siblings (`body.rs:2308-2319`).
- Results are sorted by original call index (`body.rs:2307`), then shaped via `shape_tool_output_batch` (`body.rs:2332-2340`), journal-completed (`2341-2350`), emitted as `tool.finished` with per-call duration/risk (`2351-2370`), persisted/appended as tool messages in original order (`2371-2384`), and the turn is closed with `agent.turn_finished { parallel: true }` (`2385-2392`). Auto-budget turn accounting runs (`2393-2401`).
- Parallel results are read-only, so `prepare_tool_effect_gate` is not called and mutation accounting is not updated (for the listed read-only tools mutation delta is zero). Contract intent decisions are recorded, but contract mutation usage is not incremented in this path.

**Fallback rules summary:**

| Situation | Behavior |
|---|---|
| ≤ 1 tool call | Sequential path |
| Any call not in `is_parallel_safe_tool` (including mutating, shell, process, GUI, delegate, MCP, wait tools) | Entire turn sequential |
| Any call role-denied / skill-denied | Entire turn sequential |
| Any call not in registry (except `read_tool_output`) | Entire turn sequential |
| Any call has invalid JSON arguments | Entire turn sequential |
| Any contract decision is not `Allow` | Entire turn sequential |
| Any approval preview is not `Allow` | Entire turn sequential |
| Policy changes between preview and real broker evaluation | Run-level error (fail closed) |
| Per-tool deadline expires | Only that tool returns `DEADLINE_EXCEEDED`; siblings continue |
| Run/batch cancel or preemption | All batch tasks aborted; run returns `Cancelled` |

### 1.3 Gaps in the parallel fast path

1. **No schema validation or alias normalization** in the parallel path (`body.rs:2041-2114`). The sequential path normalizes `read_tool_output` aliases (`output_ref` → `handle`) and validates against the advertised schema (`tool_calls.rs:224-254`, `tooling/schema.rs:325-348`). Parallel `read_tool_output` with documented `output_ref` therefore fails only in batches.
2. **No pause/plan-task pause/resume checks per call.** Sequential path calls `wait_for_task_resume` before every tool (`tool_calls.rs:170-172`). Parallel path only observes session cancel/preemption tokens (`body.rs:2203-2266`); an operator pause or a plan-task pause/cancel arriving mid-batch waits until the whole batch completes.
3. **Cancellation leaves journal intents incomplete and emits no tool results.** On cancel/preemption, `set.abort_all()` returns immediately (`body.rs:2251-2266`) without completing the journal intents written at `body.rs:2173-2202`, without `tool.finished`, and without synthesizing skipped results. Resume-time normalization handles missing tool results for provider history (`agent/context/state.rs:288-347`, invoked by `load_conversation` around `state.rs:532-545`) and journal repair reports unfinished calls as unknown (`run_journal.rs:719-789`), but the persisted journal/events remain partial until resume.
4. **No failure-loop guard update.** Parallel results are not passed through `tool_failure_guard.observe` (only sequential path does at `tool_calls.rs:2200-2219`), so repeated failing parallel reads do not trigger `TOOL_FAILURE_LOOP`.
5. **No capability/advertisement check for registry tools.** The gate uses `config.tools.get(&call.name).is_some()` (`body.rs:2027`) rather than `tools` or `surface.capabilities`. Hidden gated registry tools (for example remote tools when no remote host is configured) can enter the parallel batch if role policy allows them; they will normally fail inside execution, but this is inconsistent with the advertisement contract.
6. **Batch shaping byte budget return value is discarded.** Parallel path ignores the updated `next_turn_bytes` returned by `shape_tool_output_batch` (`body.rs:2332`), though each parallel batch is the only tool batch in that turn, so practical impact is limited.
7. **Per-tool output order is preserved, but `tool.started` is emitted before spawning all calls while `tool.finished` is emitted in sorted order.** This is deterministic, but cancellation can leave started-without-finished records.

### 1.4 Other parallel-related races

- **Browser stale-ref TOCTOU:** `snapshot_generation` is checked before acquiring the GUI lease and before locking the helper (`browser.rs:458-479` vs `480-507`, `542`), and click/type/press/select params do not forward the expected generation to the helper (`browser.rs:746-786`). Concurrent actions can pass an old generation check, wait on the lease/mutex, and then send an old ref after another snapshot changed the tree. Computer attaches the generation to helper params (`computer.rs` attach/ref logic) and the helper is described as the authority (`computer.rs:112-120`); browser lacks the equivalent forward.
- **GUI helper mutex wait is not preemptible:** `helper.lock().await` is outside the token-cancel `select!` in both browser (`browser.rs:541-559`) and computer (`computer.rs:489-508`); a preemption while waiting for an in-flight helper action waits until that action's timeout (browser ~75s, computer ~15–30s).
- **Process cap TOCTOU:** multiple concurrent `process start` calls in one session can race the unlocked active-count check (`process_supervisor.rs:278-283`, insert at `407-411`).

---

## 2. Background Running

### 2.1 What is truly background vs not

| Mechanism | Returns before work completes? | Who owns lifecycle | Notes |
|---|---|---|---|
| `process action=start` | **Yes** — returns a running row after spawn | Daemon `ProcessSupervisor` + monitor task + SQLite/events | Genuine durable background OS child under shell sandbox; survives daemon restart with identity verification; optional bounded boot restart. |
| MCP async task (`tools/call` task handle) | The MCP call returns a task handle/status | MCP server; local `mcp_tasks` row stores handle metadata | Daemon does **not** poll; tool output instructs the model to poll explicitly (`tool_calls.rs:1109-1115`). Not an auto-completing background job. |
| `delegate` / `delegate_many` | **No** — tool call awaits child runs and `finish_worker` | Parent run loop | Synchronous nested run; see section 3. |
| `run_script` | **No** — tool call awaits QuickJS result | Blocking spawn_blocking QuickJS thread + async dispatch loop | Capability-limited composition of registry tools; synchronous only (`script.rs` PRELUDE/docs). |
| `wait_for_gate` | Tool returns quickly after creating a continuation; **run ends** | Deferred continuation / scheduler | Does not hold Worker slot; resumes through normal prompt path when gate resolves (`tool_calls.rs:1152-1208`). |
| `timer` | Tool call returns after creating/listing/cancelling a deferred continuation | Deferred continuation (`tools/timer.rs`) | No sleeping tool call, no Worker/Labour slot. |
| `process action=wait` | **No** — blocks tool call up to 3600s, but preemptible | Tool call / supervisor poll loop | `process.rs:408-509`, token-cancel select at `426-449`. |
| `wait_for` | **No** — polls up to 3600s | Tool call | Local TCP URL or process log regex (`tooling/process.rs:579-758`). |
| `local_http` | **No** — awaits request/response with token select | Tool call | Bounded 8 MiB response, localhost-only (`tooling/http.rs:22-350`). |

### 2.2 `process` tool and supervised processes

**Tool surface** (`crates/vp-core/src/tooling/process.rs:19-104`):

- Actions: `start`, `list`, `status`, `logs`, `read` (legacy), `wait`, `stop`, `signal`, `write`.
- `write` always returns `PROCESS_IO_FAILED` because durable processes have detached stdin (`process.rs:92-96`).
- Requires both a session id and a `ProcessSupervisor` in `ToolContext` (`process.rs:70-82`); otherwise returns typed `PROCESS_FAILED`.
- Preemption snapshot is checked at entry (`process.rs:60-65`).
- Schema caps: command 16 KiB, env max 32 keys, `max_bytes` log page 1 MiB, `max_output_bytes` 4 KiB–4 MiB, `max_output_lines` 100–50,000, timeout 1–3600s, signal TERM/KILL/INT/HUP, grace 1–30s, list limit 1–200 (`process.rs:32-58`).

**`start` path** (`process.rs:106-213`; supervisor `process_supervisor.rs:248-488`):

- Validates request, clamps output/TTL limits against project `ProcessPolicy`, validates start spec (`process.rs:112-169`, `process_supervisor.rs:266-277`, `1957-1999`).
- Refuses imported sessions and mismatched context session (`process_supervisor.rs:254-265`).
- Enforces per-session active process cap (`max_processes`, default constant `MAX_PROCESSES_PER_SESSION = 8`, `process_supervisor.rs:65`, check `278-283`) — **non-atomic**.
- Canonicalizes worktree and path-jails `cwd` via `safe_existing_path`; requires existing directory (`process_supervisor.rs:284-297`; `tools.rs:2402-2444`).
- Generates `psup_<12>` id + nonce, creates daemon-owned `processes/<session>/<id>/output.log`, writes a 0600 `env.json` sidecar for explicit env (values never enter SQLite/events) (`process_supervisor.rs:298-316`, `1906-1924`).
- Builds a sandboxed command with the same Seatbelt/Env policy as shell, sets stdin null, cwd, `kill_on_drop(false)` (`process_supervisor.rs:333-340`), runs `/bin/sh -c "<command>\nexit $?"` with positional `--verlinpark-nonce`/`--verlinpark-command-hash` identity markers (`351-363`). Trailing `exit $?` prevents shell exec optimization from erasing identity args.
- Inserts a `process.starting` row/event **before** spawn (`process_supervisor.rs:404-411`), sets owner agent/task best-effort (`412-419`), opens output file, spawns child (`421-453`).
- After spawn, records observed pid/process start time (via `ps`/sysctl identity observation; see `process_supervisor.rs:2225-2337`), updates row to `running` with `process.started` (`454-470`), registers child slot + output tracker, starts 500ms child monitor (`471-488`), and returns the running row immediately (`process.rs:170-195` prints `started ... running ... pid`).

**Inspection/logs/wait**:

- `list`: bounded session rows + active count + policy max (`process.rs:215-262`; store query `count_active_supervised_processes` counts `starting|running|restarting|unknown`, `vp-store/src/store/processes.rs:394-403`).
- `status`: fetches row, touches last-access telemetry (`process.rs:264-304`).
- `logs`: offset/from-end, max bytes/lines, returns content, offset/next_offset/eof/truncated/rotated (`process.rs:306-356`). Reads are bounded to `MAX_LOG_READ_BYTES` 8 MiB (`process_supervisor.rs:595-650`, `75`); path is canonicalized under the daemon process root (`239-245`).
- `wait`: timeout 1–3600s, optional regex compiled by `regex` crate; polls every 100ms; preemption `select!` returns a typed preemption output and marks side effects unknown false (`process.rs:408-509`, supervisor `722-771`). On match returns evidence; timed out returns `WAIT_TIMEOUT`; exited/stopped returns `PROCESS_EXITED`; other non-match terminal-ish states return `PROCESS_LOST` (`450-509`).
- `wait_for`: local TCP port probe, localhost URL check (2s per request timeout, no redirects), or process log regex (256 KiB tail, touches row); polls every `interval_ms` 50–5000ms; caps timeout 3600s (`process.rs:579-758`).

**Stop/signal**:

- `stop`: session-scoped lookup; refuses imported sessions; terminal rows return immediately; verifies identity evidence unless child-owned (`process_supervisor.rs:659-683`, `540-560`); sends requested signal (default TERM) to the **negative process-group id** (`683-691`; `kill_group` `2098-2111` uses `libc::kill(-pid, sig)`); sets an in-memory stop intent; polls SQLite every 100ms for terminal state up to grace (default 5s, clamp 1–30s); escalates to SIGKILL and waits 2s; if still unconfirmed, returns error and does not claim success (`689-719`, `2111-2130`).
- `signal`: sends TERM/KILL/INT/HUP without declaring stop intent; refuses terminal rows; verifies identity evidence (`process_supervisor.rs:522-560`).

**Monitor, output caps, rotation**:

- Child monitor wakes every 500ms (`MONITOR_INTERVAL`, `process_supervisor.rs:79`, `1636-1699`), locks child slot, calls `try_wait`, refreshes output counters/rotation, records exit (`exited` vs `stopped` from stop intent), heartbeat every 2s (`1689-1695`). `try_wait`/slot errors break the monitor (`1645-1654`).
- Output retention is bounded per row (4 KiB–4 MiB bytes, 100–50,000 lines, defaults 1 MiB/20,000 lines; `process_supervisor.rs:65-75`, `process.rs:151-160`). Rotation triggers when file len > `max_output_bytes` or lines > `max_output_lines` and rewrites the file to the newest half-cap (`process_supervisor.rs:1826-1905`, `2164-2211`). The code explicitly documents that rotation is best-effort and can lose bytes racing the rewrite (`1826-1829`). Between 500ms monitor ticks, output can grow without an immediate bound.

**Daemon restart / `restart_on_boot` / reattach**:

- Daemon startup calls `engine.reconcile_supervised_processes().await` (`crates/vp-daemon/src/main.rs:156`); periodic sweeper calls `sweep_supervised_processes(idle_enabled)` (`crates/vp-daemon/src/sweepers.rs:174`).
- `reconcile` (`process_supervisor.rs:795-928`) walks unfinished rows:
  - Skips rows already monitored in this process, skips imported sessions (`802-817`).
  - `restarting` rows: if policy still has `restart_on_boot`, schedule bounded retry; otherwise mark blocked (`819-838`).
  - `unknown` rows remain unknown (`839-842`).
  - No-pid rows: `running` + policy → schedule restart; else mark `lost` (`843-855`).
  - Identity match → update to `running` via `process.adopted`, start 1s reattach monitor (`856-871`; monitor `1700-1803`).
  - Absent / pid reused / partial evidence → `lost` / `unknown` or bounded restart depending on policy; partial evidence + restart_on_boot is blocked rather than guessed (`872-925`).
- Identity is **PID alive + `ps` lstart start-time match + supervisor nonce + command hash** (`verify_row_identity`, `process_supervisor.rs:2343-2375`). On macOS argv/env are read via `KERN_PROCARGS2` (`2225-2337`); on non-macOS env/argv are unavailable (`2338-2341`).
- Boot restart is opt-in per project `ProcessPolicy`; attempts bounded by `restart_max_attempts`, backoff via policy, asynchronous task loop, never restarts a row stopped/pruned meanwhile; blocks when env sidecar/worktree/cwd missing or spawn fails, never resets attempts (`process_supervisor.rs:930-1069`, `1187-1413`; `request_restart` explicit confirmed operator retry resets attempts at `1070-1120`; CUSTOS path `1122-1185`).
- Respawn opens the stored output path, re-reads env from the 0600 sidecar, validates worktree/cwd/session/project, rebuilds sandbox context from current shell policy, spawns with the original command and a fresh nonce, kills group if event persistence fails (`process_supervisor.rs:1190-1412`).

**Limits and known defects (detailed in findings):**

- Spawn-success + store-update-failure orphan (TL-4).
- Background descendants survive after the tracked shell exits and are never reaped/stopped by the row (TL-5).
- Output tracker double counts existing output after boot respawn and can prematurely rotate (TL-6).
- `respawn_boot_row` trusts stored `output_path` without the managed-root check used on reads (TL-7).
- Per-session cap check is TOCTOU across concurrent agents (TL-8).
- Synchronous filesystem/SQLite I/O in async monitor/read/wait loops (TL-9).
- Rotation loss window and transient unbounded growth between ticks (TL-17).
- Env sidecar >64 KiB or other failure after process-dir/output creation can leak an orphan directory/file (TL-16).
- Stop intent is in-memory only; a daemon crash during stop can lose the stopped-vs-exited classification on reconcile (TL-20).

### 2.3 Async MCP tasks

- Dynamic MCP tool calls and generic `mcp` calls return `ToolOutput`; if the MCP server returns a task handle (`result.task`), the dispatcher appends a text instruction telling the model the task id/status and to poll with `mcp action=task_result task_id=...` at the reported interval (`tool_calls.rs:1078-1122`, especially `1108-1116`).
- There is no daemon-side polling task or automatic continuation; the model must explicitly poll. The tool call itself is still awaited under the MCP capability/sandbox/approval path (`tool_calls.rs:1099-1106`). This is a “background task on the remote MCP server with an explicit handle,” not local background execution.

### 2.4 Delegates, `wait_for_gate`, `timer`

- `delegate` is a synchronous tool call: parses role/objective/profile, reserves a role slot, creates agent/workspace/task worktree, emits `agent.spawned`, awaits child `run_loop`, then calls `finish_worker` for Worker/Labour (commit/Verifier/Integrator) before returning (`tool_calls.rs:1482-2000`; role constraints `parse_delegate` `delegation.rs:893-1006`).
- `wait_for_gate`: creates gate watch/continuation and returns a tool result with `waiting: true`; sets `deferred_wait`, run ends after result, no Worker slot held, remaining sibling calls get synthesized not-executed results (`tool_calls.rs:1152-1208`, `2221-2258`).
- `timer`: Leader-only `tools/timer.rs` manages `session.defer` continuations; no tool sleeps in-process and no Worker/Labour slot is consumed.
- `run_script` is synchronous; see TL-13 and TL-1 for pause/cancel and consent issues.

---

## 3. `delegate_many` Concurrency and Blocking Semantics

- **Who can call it:** only `AgentRole::Manager` with `allow_delegation` (`run_loop/tool_calls.rs:322-324`). Advertised only for Manager + delegation (`agent/schemas.rs:1115-1149`); prompt and tests keep it off Leader/Worker/Labour/Verifier/Scout.
- **Input validation:** 1–10 tasks (`delegation.rs:1058-1060`; schema `minItems: 1`, `maxItems: 10` at `schemas.rs:1122-1126`; description says “Run 1-5 Workers” at `schemas.rs:1118` — stale doc). Each task requires a 1,000,000-char-bounded objective and optional instructions; scopes max 20 entries; paths reject `..`, absolute `~`/`/` (`delegation.rs:1062-1121`, `1008-1034`). Multiple tasks require non-empty write_scope on every task (`1110-1114`) and pairwise non-overlapping scopes (`1122-1132`; overlap function `agent.rs:3895-3912`).
- **Setup / capacity reservation:** snapshots existing agents/worktrees/session head for rollback (`delegation.rs:1136-1178`), then for each task reserves a per-session Worker slot via `budget.reserve_slot(AgentRole::Worker)` (`1395-1400`; `SessionBudget::reserve_slot` at `agent.rs:2346-2371`), creates agent, attaches workspace or task worktree, sets profile/scope/base). If a slot is unavailable mid-batch, it returns an error and `rollback_batch_setup` removes only newly created clean worktrees, marks new agents failed, releases acquired workspace leases (`1391-1399`, `1520-1539`, `1184-1373`).
- **Concurrent execution:** constructs one future per prepared worker and awaits `futures_util::future::join_all(futures).await` (`delegation.rs:1541-1571`). All child `run_loop` futures run cooperatively in the same async task (Tokio polls them concurrently); each still passes through `run_loop` capacity admission/department/global Worker capacity, session budget reservations, and write-scope locks. If a child binds to a shared `workspace_id`, `workspace_run_lock(workspace_id)` serializes that child (`1544-1553`). A single Worker-type child is not spawned on a separate OS thread; blocking calls inside tools can stall peers.
- **Blocking semantics:** the Manager's `delegate_many` tool call does not return until all child runs complete (or cancel/budget/defer). Then results are processed in original order; for every `Final(summary)` it calls `finish_worker` **sequentially** (commit → Verifier → merge queue → deterministic Integrator), appending reports and accumulating `all_success` (`delegation.rs:1671-1781`; `finish_worker` `plan/worker.rs:19+`). Cancellation/budget propagation terminalizes remaining agents (`1642-1666`, `1690-1725`). A deferred gate wait from a worker is returned as `ParallelResult::Deferred` (`1735-1785`).
- **Concurrency limits:** max 10 tasks; per-session Worker cap (`SessionBudget::reserve_slot`, default `max_workers` 10 in service constructors, `crates/vp-core/src/agent/service/constructors.rs:244`, env-configurable at `127`); daemon-wide Worker cap default 12 (`agent.rs:99-108`); per-workspace lock may serialize workers sharing a workspace; global CapacityController in `run_loop` adds cross-session fairness. Labour slots inside Workers are similarly capped (`max_labour`, global default 24 via `agent.rs:110-118`).
- **Not fire-and-forget:** there is no handle/continuation returned for later polling; the Manager cannot continue until the batch and its verifier/merge/integration work finish. `delegate` single-call behaves the same for its single child.

---

## Findings by Severity

### CRITICAL

No issue was confirmed that bypasses all containment and approval gates to achieve unmediated arbitrary host write/command execution. The consent-gate bypass below (TL-1) is rated HIGH because a hidden `computer` call can reach the unsandboxed helper when installed and a hidden read-only `run_script` call can execute without project opt-in, although approvals/sandbox/contract/effect gates still apply to subsequent writes/host actions.

### HIGH

#### TL-1 — Project `experimental_tools` consent gate for `run_script`/`computer` is advertisement-only and bypassable by direct hidden tool call

- **Location:** `crates/vp-core/src/tool_bundle.rs:162-171`, `217-220`, `232-244`, `343-351`; `crates/vp-core/src/agent/context/bundles.rs:420-439`, `475-486`, `513`; `crates/vp-core/src/agent/run_loop/tool_calls.rs:231-264`, `368-381`, `542-580`, `1034-1060`; `crates/vp-core/src/agent/script.rs:45-93`; `crates/vp-core/src/computer.rs:342-440`; `crates/vp-core/src/agent.rs:1284-1290`.
- **Evidence:** `ToolCapabilities` says capability gates are “advertisement hints only” and that a hidden tool “would have to be advertised again before it is executable” (`tool_bundle.rs:234-239`). Gates require `ExperimentalTools` for `computer` and `run_script` (`tool_bundle.rs:166-171`, `217-220`). `experimental_tools_enabled` only affects the advertised bundle (`context/bundles.rs:425-427`, `478-486`). In dispatch, `known_tool` accepts any built-in `catalog_entry` even if the frozen `tools` list does not contain it (`tool_calls.rs:259-264`), and schema validation is skipped when no schema is advertised (`tool_calls.rs:231-254`). The `run_script` branch only checks role (`tool_calls.rs:368-372`, `542-580`; `script.rs:45-54`), then builds bindings from advertised read-only tools and runs if bindings are non-empty (`script.rs:81-93`). The `computer` branch only checks role (`tool_calls.rs:380-381`, `1034-1060`), and `ComputerManager::action` never checks `ProjectRunPolicy.experimental_tools` (`computer.rs:350-440`). Leader `allows_tool` returns `true` for all tools (`agent.rs:1288-1290`); Worker/Labour Coding includes `computer` (`agent.rs:1390-1436`). Risk classification marks read-only `run_script` ReadOnly (`permissions.rs:376-389`), auto-allowed in `smart` (`permissions.rs:126-133`).
- **Impact:** an agent hallucinating/prompt-injected with a hidden tool name can execute read-only Code Mode scripts without project opt-in, or invoke the packaged unsandboxed computer helper for actions permitted by role + GUI policy + approval mode, even though the project never enabled `experimental_tools`. This contradicts the S1 safety-gate claim and the module comment that hidden tools are not executable. `allow_write` script still requires HostState approval and inner gates; `computer` mutating actions still pass through risk/approval and GUI lease, but host screen/AX reads (External) may be allowed under `smart`.
- **Fix:** enforce capability/consent authoritatively in dispatch before any special branch (for `run_script` and `computer` check `surface.capabilities.allows_tool` or directly read project policy, fail closed with typed `PERMISSION_DENIED`/`EXPERIMENTAL_TOOLS_DISABLED`); make `known_tool` reject names not in the advertised frozen `tools` (except approved dynamic MCP bindings) or have a separate `executable_tool` check; add tests that emit hidden `run_script`/`computer` calls with `experimental_tools=false` and assert no execution/events/approval prompt.

#### TL-2 — `shell` tool can hang indefinitely and ignore preemption/deadline when a background child inherits stdout/stderr

- **Location:** `crates/vp-core/src/tools.rs:2099-2123` (spawn, reader tasks), `2146-2189` (token select only around `child.wait()`), `2190-2195` (unbounded reader joins), `2283-2306` (group guard), `2123` (token retrieval).
- **Evidence:** stdout/stderr pipes are read by spawned tasks (`tools.rs:2105-2122`). In the `Some(token)` branch, `tokio::select!` races `token.cancelled()` only against `timeout(timeout_duration, child.wait())` (`2146-2173`). After `child.wait()` completes it unconditionally awaits `stdout_task.await` and `stderr_task.await` (`2190-2195`) with no token select, timeout, or cancel check. `ProcessGroupGuard` only sends SIGKILL to the process group in `Drop` (`2294-2305`), i.e., after the function returns.
- **Impact:** a shell command such as `long-lived-child &` where the shell exits quickly but the child inherits stdout/stderr keeps the pipes open; the reader tasks never see EOF, so the `shell` tool future never completes. A tool deadline or operator preemption token is not observed during these awaits (and for token-observing tools the dispatcher relies on the tool to observe the token; `preemption.rs:351-364`). The process group guard cannot drop, so the background child is also not killed. This can permanently wedge a Worker/Leader run and resist cancellation/preemption until the child exits.
- **Fix:** race the reader joins against `tool_token.cancelled()` and the timeout; on timeout/cancel call `terminate_shell_group` (TERM→KILL) before aborting/draining readers; make the process-group kill guard explicit on all exits; consider not awaiting reader EOF after the main child exits (drain bounded captured output, then abort readers and kill the group, or return immediately after terminating remaining group processes). Add a test with a real preemption token and `(sleep 60) &` / `sleep 60 &` that asserts completion under deadline and no surviving child.

#### TL-3 — Shell timeout under the real agent token path is misclassified and skips graceful kill / partial output

- **Location:** `crates/vp-core/src/tools.rs:1947-1957` (error string classification), `2146-2149` (`result??`), `2175-2188` (correct no-token timeout branch).
- **Evidence:** in the `Some(token)` branch, `timeout(timeout_duration, child.wait())` is evaluated with `result??` (`tools.rs:2148`). On timeout, Tokio returns `Elapsed`; `?` returns from `run_sandboxed_shell_with_captured` with `anyhow` message “deadline has elapsed” before `stdout_task.abort()` / `stderr_task.abort()`, before partial-output snapshots, and without calling `terminate_shell_group` (which performs TERM→bounded wait→SIGKILL, `2213-2233`). `Shell::execute` converts errors to `COMMAND_TIMEOUT` only if the message contains `"timed out"` (`1948-1952`); `Elapsed` does not, so the call is reported as `COMMAND_FAILED`. The `None` token branch explicitly formats `"command timed out after {}s"` and returns `COMMAND_TIMEOUT` (`2175-2187`).
- **Impact:** in normal agent executions a shell timeout is reported with the wrong stable error code/hint/retryability semantics, loses captured partial output, uses immediate SIGKILL via `ProcessGroupGuard` instead of the bounded TERM→KILL escalation, and can leak stdout/stderr reader tasks if a descendant holds the pipe. Existing test `shell_timeout_kills_background_processes` calls `Shell.execute` directly without a token scope (`tools.rs:3086-3124`), so it only covers the `None` branch.
- **Fix:** explicitly match the timeout result (`Err(_)`) in the token branch; call `terminate_shell_group`, abort/snapshot readers, and return a `ShellCapture`/typed timeout error with `COMMAND_TIMEOUT`; remove string-matching on error text. Add a regression test running `Shell.execute` inside `preemption::scope_token(Token::child(..., None), ...)` with `timeout_secs` and asserting `COMMAND_TIMEOUT`, partial stdout/stderr retention, and process-group cleanup.

#### TL-4 — Orphan process leak when the store update fails after `process start` spawns the child

- **Location:** `crates/vp-core/src/process_supervisor.rs:333-337` (`kill_on_drop(false)`), `436-453` (spawn), `454-470` (`child.id()?`, then `update_supervised_process_with_event(...)?`), `471-488` (slot registration/monitor only after update).
- **Evidence:** `command.kill_on_drop(false)` is set before spawn (`337`). After `command.spawn()` (`436`), `child.id()...ok_or_else(...)?` (`454-457`) and `self.store.update_supervised_process_with_event(&running, PROCESS_STARTED_EVENT)?` (`469-470`) both return early on error. At that point no child slot owns the `Child` and no monitor task exists; dropping the `Child` does **not** kill it because kill-on-drop is disabled.
- **Impact:** if SQLite/event persistence fails after spawn, the spawned sandboxed process continues running untracked: only a `starting` row exists, no heartbeat/monitor, no in-memory child ownership. Even reconcile will treat it as never-started (`starting` with no pid unless pid recorded in DB failed) and may mark lost, leaving a live orphan. A process-row validation error has the same effect.
- **Fix:** after `spawn()` succeeds, either (a) hold `child` in a guard that kills the process group unless disarmed after durable registration/monitor start, or (b) on any error after spawn call `libc::kill(-pid, SIGKILL)`/`child.kill().await` and clean up the row/output dir. Move slot/monitor registration before the fallible update or wrap the post-spawn section in a cleanup guard. Add a fault-injection test that fails the `process.started` update and asserts the child is killed and no orphan remains.

#### TL-5 — Supervised process shell can orphan background descendants after the tracked shell exits

- **Location:** `crates/vp-core/src/process_supervisor.rs:351-363` (`/bin/sh -c "<command>\nexit $?"`), `1636-1699` (monitor only waits on direct child `try_wait`), `1656-1686` (marks row exited and stops monitoring), `659-686` (terminal row stops immediately).
- **Evidence:** each supervised process is launched through `/bin/sh -c` with a trailing `exit $?` (`351-363`). The monitor only calls `try_wait()` on the direct shell handle and, once that exits, writes `exited` and breaks out of the monitor loop (`1651-1686`) without checking or signaling the process group (`pgid` is stored as the shell pid). Background children created by the command (for example `server &`) remain in the same process group but are no longer tracked; a later `process stop` sees a terminal row and returns immediately (`675-681`).
- **Impact:** orphaned background processes can keep running indefinitely (holding worktree files, ports, and output file descriptors) even though the UI/tool says the process exited; session cleanup/stop only lists unfinished rows (`stop_session` uses `list_supervised_processes(..., false, 200)`, `1532-1550`) so an exited row's descendants are not stopped. This is also a path to escaping the process cap/supervision expectations.
- **Fix:** on direct-shell exit, determine whether the process group still has members (`kill(-pgid, 0)`) and either keep the row `running`/`exited-with-descendants` while monitoring group liveness, or terminate the process group per policy and record cleanup; ensure `stop_session`/session cleanup also scans groups of terminal rows when applicable. Document that background commands must use `process` tool directly, and test a command like `(sleep 60) &` followed by checking no descendant survives after row termination/cleanup.

### MEDIUM

#### TL-6 — Boot-restart output tracker double-counts existing log lines/bytes and can prematurely rotate logs

- **Location:** `crates/vp-core/src/process_supervisor.rs:1419-1434` (`install_child` initializes `offset: 0`, `lines: row.output_lines`, `total_bytes: row.total_output_bytes`), `1830-1895` (`refresh_output` reads from tracker.offset and adds counts), compare adopted fallback `1838-1847` (`offset: len`).
- **Evidence:** `install_child` sets `OutputTracker { offset: 0, lines: row.output_lines, total_bytes: row.total_output_bytes }` (`1424-1432`). On the next `refresh_output`, `len > tracker.offset` is true for any non-empty existing output, so the whole existing file is read from byte 0 and its newlines/bytes are **added** to the old `std::fs` counters (`1852-1874`), then written back as `row.output_lines`/`row.total_output_bytes` (`1875-1877`). If old lines already near `max_output_lines`, this can trigger rotation immediately (`1878-1886`).
- **Impact:** after an opted-in boot restart with existing output, line and total-byte telemetry is inflated (roughly doubled for retained content), `total_output_bytes` is inaccurate, and retained logs can be rotated/lost earlier than configured. `output_bytes` is set to file length separately (`1875`), so only line/total counters and rotation decision are wrong.
- **Fix:** initialize the restart tracker consistently: either set `offset` to current file length (and keep counts at previous totals), or set `offset: 0` with `lines: 0, total_bytes: 0` and re-count the retained file; prefer matching the adopted-row fallback (`offset: len, lines: row.output_lines, total_bytes: row.total_output_bytes`). Add a test that writes preexisting output, performs boot restart, and asserts exact `output_lines`/`total_output_bytes`/rotation count after more output.

#### TL-7 — `respawn_boot_row` trusts stored `output_path` without managed-path confinement

- **Location:** `crates/vp-core/src/process_supervisor.rs:1263-1282` (uses `PathBuf::from(&row.output_path)`, creates parent dirs), `239-245` (`managed_output_path` canonical-root check used by reads), `190-245` (process root helper).
- **Evidence:** reads of output use `managed_output_path` to canonicalize and require `candidate.starts_with(canonical process_root)` (`239-245`). `respawn_boot_row` instead takes `row.output_path` verbatim if non-empty, ensures its parent directory, and later opens it append (`1263-1282`, `1380-1395`). There is no `managed_output_path` check before creating directories/writing on restart.
- **Impact:** a tampered/corrupted row or imported/event-injected row (even if imported sessions are skipped, a non-imported session row could be altered via DB/event repair seams) can direct boot restart to create directories/open an arbitrary path for append outside the daemon process root. This breaks the path confinement invariant used elsewhere for process logs.
- **Fix:** canonicalize/validate `row.output_path` under the process root (allow only paths that resolve under `processes/<session>/<id>/` or create the canonical managed path from session+id), reject otherwise with `RESTART_BLOCKED_START`. Add a unit test with an out-of-tree output_path asserting block and no file/directory creation.

#### TL-8 — Per-session process limit check is a non-atomic TOCTOU across concurrent agents

- **Location:** `crates/vp-core/src/process_supervisor.rs:266-283` (count query + compare), `404-411` (insert row later); store count query `crates/vp-store/src/store/processes.rs:394-403`.
- **Evidence:** `start` reads `count_active_supervised_processes(session_id)? >= policy.max_processes` (`278-283`) then performs several async/sync steps (worktree canonicalize, dir/file creation, env sidecar, sandbox command build, spawn) before inserting the `process.starting` row (`407-411`). `insert_supervised_process_with_event` does not re-check the count in a transaction (`vp-store/src/store/processes.rs:126-153`).
- **Impact:** two or more agents in the same session (Leader + delegated Workers, or multiple parallel Workers with tool calls) calling `process start` concurrently can both observe a below-cap count and exceed `max_processes` (default 8). This defeats the bounded process cap and can cause resource exhaustion.
- **Fix:** reserve a slot atomically in the store/supervisor (transactional count+insert under a per-session lock, or an in-memory per-session counter guarded by a mutex that reserves before spawn and releases on spawn failure/terminal transition); re-check after insert or use a store transaction with `BEGIN IMMEDIATE`. Add a concurrency test spawning N concurrent `start` calls against a cap and asserting active count never exceeds cap.

#### TL-9 — Synchronous filesystem/SQLite/subprocess I/O inside async execution paths

- **Location:** `crates/vp-core/src/process_supervisor.rs:1636-1695` (monitor calls `refresh_output` every 500ms), `1830-1895` (`std::fs::metadata`, `File::open`, `file.read`, and full-file `rotate_log` rewrite), `595-650`/`735-790` (sync reads/`tail_text`/polling), `722-771` (100ms store polling); `crates/vp-core/src/tooling/process.rs:640-758` (`wait_for` loop constructs a new `reqwest::Client` per poll and calls sync `supervisor.get`/`read_logs`); `crates/vp-core/src/tooling/git.rs:595-625` (`std::process::Command` + blocking pipe reads); `crates/vp-core/src/agent/dispatch.rs:1234-1255` includes `git` in the 4-way parallel batch.
- **Evidence:** monitor `refresh_output` is a synchronous function doing blocking file reads and replacing the file on rotation; it is called directly from the async monitor task (`process_supervisor.rs:1658,1687,1732`). `process_supervisor::wait` does `self.get()` (SQLite) and `tail_text` (sync file) in a loop with `tokio::time::sleep(100ms)` (`734-770`). `read_logs` performs blocking file reads in an async-facing method (`595-650`). `wait_for` builds a new HTTP client every poll iteration (`process.rs:668-672`). Git tool runs blocking `Command` output/pipe reads on the async worker thread (`git.rs:595-620`), and parallel read batches can spawn up to 4 at once (`dispatch.rs:1234-1255`, `body.rs:2216-2244`).
- **Impact:** a slow filesystem, large log rotation (up to 2 MiB rewrite), SQLite lock contention, or a slow `git` read can stall Tokio worker threads, delaying timers, cancellation checks, provider streams, and other sessions/agents. The 500ms monitor × up to 8 processes/session can amplify this.
- **Fix:** move blocking file/dir/SQLite/subprocess work to `tokio::task::spawn_blocking` (or use async fs where appropriate); bound rotation work and avoid rewriting while holding runtime threads; reuse a single reqwest client in `wait_for`; run `git` via `tokio::process::Command` and asynchronous pipe reads or spawn_blocking. Add a test using a slow fake filesystem/large rotation or concurrent long `git` calls to assert runtime ticker responsiveness.

#### TL-10 — Parallel read batch has parity gaps versus the sequential dispatcher

- **Location:** `crates/vp-core/src/agent/run_loop/body.rs:2041-2114` (no `normalize_argument_aliases`/`validate_arguments`), `2203-2306` (no `wait_for_task_resume`), `2250-2266` (abort without journal completion/synthesized results), `2320-2402` (no `tool_failure_guard`), `2332` (discarded turn byte count); compare sequential `tool_calls.rs:170-180`, `224-254`, `2200-2219`; alias table `tooling/schema.rs:325-348`; resume normalization `agent/context/state.rs:288-347`, `run_journal.rs:719-789`.
- **Evidence/Impact:**
  - Parallel candidates bypass alias normalization and schema validation, so e.g. `read_tool_output` with `output_ref` behaves differently in a batch (fails) than sequential (normalizes to `handle`). Hidden schemas are not checked here either.
  - Pause and plan-task pause/cancel are only checked before/after the batch, not between calls (sequential checks before each call), so a paused/cancelled task can continue running up to its batch completion for long-running read tools.
  - Aborting on cancel/preemption leaves journal intents (`tool_intent` written at `body.rs:2185-2189`) unfinished and tool results unrecorded; resume handles history synth/journal unknown, but events/journals are inconsistent until then.
  - Parallel failures do not feed `TOOL_FAILURE_LOOP`; repeated failing read loops are only caught in sequential turns.
  - Turn output budget return value is ignored (`let (mut shaped, _) = ...`, `body.rs:2332`), though each parallel path ends the turn.
- **Fix:** extract a shared per-call preflight helper used by both parallel and sequential paths (alias normalization, schema validation, `surface.capabilities` check, contract/approval preview); add `wait_for_task_resume` checks before dispatching each batch item or fall back to sequential when a task-scoped plan task is active; on cancellation complete/settle journals and append synthesized tool results for all prepared ids before returning; update `tool_failure_guard` and `turn_tool_bytes`. Add tests for parallel `read_tool_output` alias, invalid args, pause mid-batch, task cancel mid-batch, cancellation event/journal state, and repeated failures.

#### TL-11 — Browser stale-snapshot generation check is TOCTOU-prone and not forwarded to the helper

- **Location:** `crates/vp-core/src/browser.rs:458-479` (check), `480-507` (GUI lease acquisition), `509-559` (helper acquisition/lock), `746-786` (`params_for` click/type/press/select omits generation); compare computer helper generation authority comment `computer.rs:112-120`.
- **Evidence:** `snapshot_generation` is only checked if the caller supplies it, and only before obtaining the GUI lease and helper mutex (`browser.rs:458-479`). The click/type/press/select params contain only `ref`/`selector`/action fields (`746-786`), with no expected generation passed to the helper. A second concurrent action (or same-session agents) can change the browser page snapshot between the check and the helper request; the helper then acts on old refs.
- **Impact:** stale refs can click/type into the wrong element after concurrent snapshot/navigation, violating the documented stale-ref fail-closed contract. The check also does nothing when `snapshot_generation` is omitted.
- **Fix:** revalidate under the helper mutex/GUI lease immediately before sending, and forward the expected snapshot generation to the helper so the helper rejects stale refs authoritatively; consider requiring `snapshot_generation` for input actions or returning it in every snapshot result as already done. Add a concurrent-action test (or fake helper test) that simulates a snapshot bump between check and input.

#### TL-12 — Browser/computer helper mutex acquisition is not preemptible

- **Location:** `crates/vp-core/src/browser.rs:541-559` (`helper.lock().await` before token select), `645-687` (`ensure_helper`/`existing_helper` locks); `crates/vp-core/src/computer.rs:460-508` (`helper.lock().await` before token select), `637-687` (helper locks).
- **Evidence:** In both `BrowserManager::action` and `ComputerManager::run_action`, `let mut helper = helper.lock().await;` happens before entering the `tokio::select!` that observes `token.cancelled()` (`browser.rs:542-559`, `computer.rs:490-508`). `existing_helper` also awaits the helper mutex (`browser.rs:665-680`, `computer.rs:669-680`). If another action holds the helper for up to its timeout (browser ACTION_TIMEOUT ~75s, computer ~15–30s), a preempted second action waits on the lock before noticing cancellation.
- **Impact:** operator preemption/wall-clock deadline can be delayed significantly while waiting for a helper lock; the GUI lease/queue may also remain tied up longer than intended.
- **Fix:** wrap lock acquisition in `tokio::select!` against `token.cancelled()` (and avoid holding the helper while applying sensitive/lease decisions where possible); on preemption remove/invalidate helper state as appropriate and return typed preemption. Add a fake slow-helper test where a second call is preempted while the first holds the helper.

#### TL-13 — `run_script` does not observe pause/task pause between inner calls and cancellation skips outer completion bookkeeping

- **Location:** `crates/vp-core/src/agent/script.rs:107-116` (outer select only session cancel/tool token, no pause or task-resume check), `195-245` (inner calls executed sequentially in outer loop), `crates/vp-core/src/script.rs:538-590` (QuickJS CPU deadline only); `crates/vp-core/src/agent/run_loop/tool_calls.rs:542-580` (`Cancelled` returns directly without `finish_tool_call`).
- **Evidence:** `run_script_tool` subscribes only to `control.cancelled` and `tool_token.cancelled` (`agent/script.rs:107-116`); it does not call `wait_for_task_resume` or observe session pause/plan-task pause/cancel between inner tool calls. The QuickJS wall deadline is enforced by an interrupt handler on the QuickJS execution thread (`script.rs:538-590`), not while awaiting host tool calls. When `ScriptToolOutcome::Cancelled` is returned, the dispatcher returns `LoopOutcome::Cancelled` immediately without completing the outer `run_script` effect/journal row or emitting `tool.finished` (`tool_calls.rs:577-580`).
- **Impact:** a long script with many host calls can continue through pause/cancel boundaries until the next event-loop select (or until a host call returns), and cancellation leaves the outer journal entry incomplete/unknown until resume. Inner writes are separately journaled/effect-tracked so duplicate-write protection covers completed inner writes, but outer accounting/events are inconsistent.
- **Fix:** check pause/task cancel before each inner call (or before/after host execution), bound total script wall time including host calls, and on cancellation/settlement complete or fail the outer journal/effect and emit `tool.finished` with a typed cancelled result (or explicitly document outer intent as unknown and synthesize result). Add tests for pause during a script with host calls, cancellation between inner calls, and journal state.

### LOW

#### TL-14 — `wait_for` URL validator does not reject embedded credentials

- **Location:** `crates/vp-core/src/tooling/process.rs:762-776` vs `crates/vp-core/src/tooling/http.rs:398-416`.
- **Evidence:** `local_http` rejects `url.username() != "" || url.password().is_some()` (`http.rs:405-407`). `wait_for` checks only scheme and host (`process.rs:762-776`), accepting `http://user:pass@localhost:PORT/...` and sending it via reqwest.
- **Impact:** credentials embedded in URL may be transmitted/retained in inputs/events; host is still restricted to localhost literal.
- **Fix:** share one `is_local_url` helper with userinfo rejection and tests.

#### TL-15 — `delegate_many` schema description is inconsistent with accepted task count

- **Location:** `crates/vp-core/src/agent/schemas.rs:1118` (“Run 1-5 Workers”) vs `schemas.rs:1125` (`maxItems: 10`) and `crates/vp-core/src/agent/delegation.rs:1058-1060` (“1 to 10 tasks”).
- **Impact:** stale prompt/schema guidance can mislead the Manager and underuse or misjudge concurrency limits; no runtime bug.
- **Fix:** update description/prompt/test expectation to “1–10” or tighten both schema and parser to 5 if 5 was intended.

#### TL-16 — Process env/output setup can leave orphan directories/files on validation failure

- **Location:** `crates/vp-core/src/process_supervisor.rs:301-316` (creates process_dir/output.log before `write_process_env_file`), `1910-1924` (64 KiB sidecar check after output file created).
- **Evidence:** `ensure_private_dir(process_dir)` and `output.log` are created at `301-312`, then `write_process_env_file` may fail on serialization/64 KiB limit at `316`/`1910-1914`. No cleanup removes `process_dir` on that failure (only spawn failure removes it at `450`).
- **Impact:** bounded but repeatable disk directory/file leak under `processes/<session>/` for oversized env/failed sidecar writes; no row references them.
- **Fix:** validate/encode env before creating dirs/files, or wrap setup in cleanup-on-error; enforce combined env size up front in `validate_start_spec` so tool and supervisor agree.

#### TL-17 — Process output can grow unbounded between 500ms ticks; rotation can lose racing bytes

- **Location:** `crates/vp-core/src/process_supervisor.rs:79` (`MONITOR_INTERVAL` 500ms), `1636-1695` (monitor), `1826-1895` (refresh/rotate), `2164-2211` (`rotate_log` truncate+rewrite).
- **Evidence:** output is only checked/rotated on the 500ms monitor tick and `refresh_output` exits early if `managed_output_path` cannot resolve. Rotation reads the tail and rewrites with `truncate(true)` while the child still has an O_APPEND descriptor; the comment admits racing bytes can be lost (`1826-1829`). A fast writer can exceed caps substantially between ticks; `refresh_output` reads at most `MAX_LOG_READ_BYTES` per loop (`1868-1870`) before rotation.
- **Impact:** transient disk growth, possible dropped output lines/bytes at rotation boundaries, and line counters may not reflect all data written during the race. Bounded by retention but still a reliability gap for log-sensitive workflows.
- **Fix:** consider a bounded reader pipe/task per process or a more frequent/dirty-triggered monitor; rotate to a new file and rename/unlink old rather than rewriting the child's O_APPEND inode; document loss window or reserve headroom in counters.

#### TL-18 — Browser evaluate size error reports 64 KiB while the actual limit is 8 MiB

- **Location:** `crates/vp-core/src/browser.rs:41` (`MAX_EVALUATE_BYTES = AUTHORITATIVE_TEXT_MAX_BYTES`), `browser.rs:827-835` (check and error message).
- **Evidence:** `MAX_EVALUATE_BYTES` is the protocol authoritative text max (8 MiB), but the bail text says “browser evaluate script exceeds 64 KiB”.
- **Impact:** misleading model-facing error/hint when a large script is rejected; no security impact.
- **Fix:** use a dedicated 64 KiB constant or correct the message to match the actual limit, and add schema/limit tests.

#### TL-19 — Process tool error mapping collapses distinct failure types

- **Location:** `crates/vp-core/src/tooling/process.rs:196-210` (`start` only distinguishes message containing “process limit”, else `PROCESS_SPAWN_FAILED`), `process.rs:496-508` (`wait_process` returns `PROCESS_LOST` for any non-exited/non-stopped/non-timed-out state), `process.rs:541-545` (`stop` maps every error to `PROCESS_STOP_TIMEOUT`).
- **Evidence:** the supervisor returns typed/anyhow errors for unknown process id, imported session, invalid signal, cwd escape, env validation, sandbox failure, identity mismatch, and unconfirmed stop; the tool wrapper maps most of them to one code.
- **Impact:** agents lose actionable typed guidance (e.g., unknown process id vs timeout vs policy denial) and may retry or report incorrect failure reasons; observability is degraded.
- **Fix:** define typed supervisor error enum/codes and map them 1:1 in the tool boundary; add table-driven tests for each action/error class.

#### TL-20 — Process stop intent is in-memory only and races natural exit classification

- **Location:** `crates/vp-core/src/process_supervisor.rs:689-701` (set in-memory intent before signal), `1592-1605` (`stop_intents` map), `1656-1684` (monitor classifies stopped vs exited from in-memory intent before forget).
- **Evidence:** stop intent is stored only in `StdMutex<HashMap<...>>`; if the daemon crashes after signaling/kill but before the monitor persists a terminal row, reconcile sees an unfinished row with an absent/reused PID and marks lost/restart per policy (`800-925`). During normal operation, if a natural exit races stop intent insertion, monitor can mark a natural exit as `stopped` with the requested signal.
- **Impact:** after a crash the row may be `lost`/restart-scheduled instead of `stopped`, and exit reason telemetry can be misclassified in a narrow race.
- **Fix:** persist a stop intent/requested signal on the row (or event) before sending the signal and clear/retain it on terminal transition; on reconcile treat persisted stop intent as authoritative for stopped vs lost/restart decisions. Tighten monitor ordering around intent lookup/exit status.

#### TL-21 — Parallel-safe list includes remote network operations contrary to its own comment

- **Location:** `crates/vp-core/src/agent/dispatch.rs:1232-1255` (`remote_read`, `remote_list`, `remote_git` in allowlist; comment says “network calls should not fan out”).
- **Evidence:** comment excludes `fetch_url` for network fan-out but the allowlist includes three remote SSH/network read tools.
- **Impact:** up to 4 concurrent remote operations per batch; may overload remote hosts/SSH multiplexing or stall on network I/O while blocking the batch. Not a security boundary issue (they are read-only roles/scope), but behavior contradicts comment and could cause latency spikes.
- **Fix:** decide explicitly: either remove remote tools from parallel fast path or update the comment/owner policy and bound concurrent remote calls (e.g., separate lower concurrency limit or remote mutex).

---

## Cutting Corners and Missing Tests

### Observed shortcuts / gaps

1. **Capability gates are advisory at dispatch.** Docs claim hidden tools cannot execute without being advertised (`tool_bundle.rs:236-239`), but dispatch accepts catalog names directly and never re-checks `surface.capabilities` in the sequential special branches (TL-1). Tests only assert schema visibility (`bundles.rs:1120-1174`), not call rejection.
2. **Shell timeout tests exercise only the no-token branch.** `shell_timeout_kills_background_processes` invokes `Shell.execute` without `preemption::scope_token` (`tools.rs:3086-3124`), leaving the real agent token path (TL-2/TL-3) untested.
3. **No process-supervisor failure injection around spawn/store.** Tests cover happy start, cwd escape, wait preemption (`tooling/process.rs:819-935`), immediate return (`process_supervisor.rs:2654+`), adoption/reconcile/restart (`process_supervisor.rs:2900+`, `4518+`), but not post-spawn store failure, concurrent cap race, background descendants after shell exit, output tracker after restart, or out-of-tree output path on respawn.
4. **Parallel batch tests are thin on state transitions.** Existing tests cover basic parallel reads + patch tool, metrics, deny-template fallback (`agent/tests.rs:15165, 15632, 15696`), and token-helper deadline/preemption (`24216, 24257`), but not full loop pause/task pause mid-batch, cancellation journal/event completion, `read_tool_output` alias/schema validation, failure-loop guard, or hidden gated registry tools.
5. **No `delegate_many` schema/behavior tests for 10-task limit, mid-setup capacity failure rollback, shared-workspace serialization, or error/cancel handling.** Only a happy-path two-worker concurrency test appears (`agent/tests.rs:3840`, `agent/tests.rs:708` provider setup).
6. **No GUI/browser concurrency stale-ref test or helper-lock preemption test.** Browser snapshot generation tests exist but not TOCTOU/re-generation forwarding (`browser.rs` tests around generation).
7. **`run_script` tests do not cover pause/cancel between inner calls or outer journal completion on cancellation.** Existing tests cover read-only composition, write approval/effects, cancel basic, replay (`agent/tests.rs:29345, 29430, 29536, 29695`); no pause/task-pause or outer journal assertions.
8. **No `wait_for` URL credential rejection test** (only local/external tests in `http.rs`; `process.rs` has no URL userinfo case).
9. **No TODO/FIXME markers found** in the audited files, but the above shortcuts and stale schema text (`delegate_many` 1–5 vs 10, browser 64 KiB message) remain.

### Concrete test cases to add (especially hooks/parallel/process)

1. **Experimental consent hook test (TL-1):** configure project `experimental_tools=false`; provider emits `ToolCall { name: "run_script", arguments: {"script":"return 1"} }` (Leader and Coding Worker) and `ToolCall { name: "computer", arguments: {"action":"snapshot"} }`. Assert typed denial before `tool.started`/execution, no script/helper spawn, no approval prompt, and same result when tool was hidden from `tools`. Repeat with `experimental_tools=true` to assert allowed path.
2. **Shell reader-hang / preemption hook test (TL-2):** inside `preemption::scope_token(Token::child(..., Some(Deadline)), Shell.execute(...))`, run `sh -c 'sleep 30 & echo started'` or `(sleep 30) & wait` with a short `timeout_secs` and separately trigger token cancellation while the background child holds stdout. Assert completion well under child lifetime, `PREEMPTED`/`COMMAND_TIMEOUT` marker, partial stdout retained where applicable, and no surviving process group/marker file.
3. **Shell token timeout classification test (TL-3):** run a simple `sleep 5` under a token scope with `timeout_secs: 1`; assert `failure.code == COMMAND_TIMEOUT`, message contains timeout, captured partial output present when command wrote before sleeping, and process group killed via TERM→KILL path (fake command trapping TERM writes a marker before exit).
4. **Process spawn/store-failure orphan test (TL-4):** inject failure into `update_supervised_process_with_event` for `PROCESS_STARTED_EVENT` (or store wrapper) while starting `sleep 60`; assert `supervisor.start` returns error and the spawned child PID is gone (process group empty, no orphan row/slot); also test `child.id()` failure path if injectable.
5. **Process descendant orphan test (TL-5):** start `sh -c 'sleep 60 & exit 0'` or `(sleep 60) &` via `ProcessTool`; wait for row to reach `exited`; assert background `sleep` is not left running (or is tracked/terminated per chosen semantic); also call `stop_session`/cleanup and assert no descendants.
6. **Process cap race test (TL-8):** configure `max_processes=2`; concurrently invoke `ProcessSupervisor::start` from N tasks using the same session (different contexts/agents); assert successful spawns ≤ 2 and active count never exceeds cap; verify failures are `PROCESS_LIMIT`.
7. **Process restart tracker test (TL-6):** create process row with existing output file containing known lines/bytes, simulate boot restart/respawn and new output; assert `output_lines`, `total_output_bytes`, `output_bytes`, `output_rotations` are exactly expected (no double count/premature rotation).
8. **Process respawn output path test (TL-7):** construct a row with `output_path` outside `data_dir/processes/<session>/<id>/` and call restart/reconcile; assert `RESTART_BLOCKED_START` and no directory/file created outside root.
9. **Process blocking/rotation responsiveness test (TL-9/TL-17):** fake slow filesystem or large output writer at high rate; assert runtime ticker/other session tool calls stay responsive, caps are enforced promptly, and rotation does not corrupt/unbounded-grow the output path.
10. **Parallel fast-path pause/task-cancel test (TL-10):** provider returns two parallel-safe calls (or fake slow read tools registered as safe); trigger `session.pause` and plan-task cancel while first batch runs; assert no further batch work starts after pause, task cancellation stops promptly, and every assistant tool_call id gets a persisted/synthesized result and settled journal entry.
11. **Parallel alias/schema/failure-loop test (TL-10):** batch two `read_tool_output` calls, one using `output_ref`; assert behavior matches sequential path; batch invalid extra field and assert typed `INVALID_ARGUMENT` with no execution; repeat failing read batch above threshold and assert `TOOL_FAILURE_LOOP` event/error.
12. **Browser stale generation concurrent test (TL-11):** with fake helper, action A passes `snapshot_generation=1` then blocks waiting on lease/helper while action B takes a snapshot (generation 2) and releases; assert A is rejected `STALE_REF` (helper validates forwarded generation), not executed against stale ref.
13. **GUI helper mutex preemption test (TL-12):** fake browser/computer helper holds lock for long action; second call gets token cancelled while waiting on `helper.lock()`; assert second call returns `PREEMPTED`/`DEADLINE_EXCEEDED` promptly without waiting for first's full timeout.
14. **`run_script` pause/cancel hook test (TL-13):** script calls a slow host tool; trigger pause/task pause and cancellation between calls; assert pause is honored at inner-call boundary, cancellation returns typed outcome, outer `tool.finished` and journal state reflect cancelled/unknown honestly, and inner effects remain consistent.
15. **`delegate_many` capacity/rollback tests:** with Worker cap 1 and 2 tasks assert no partial agent/worktree leak after rollback and proper typed error/denial; with 10 tasks assert parser/schema alignment (or chosen limit); shared workspace id test asserts serialization; cancellation during batch asserts all terminal events and no stuck `running` agents; gate-wait child test asserts `ParallelResult::Deferred` and no held slots.
16. **`wait_for` URL credential test (TL-14):** `http://user:pass@127.0.0.1:port` returns `NETWORK_DENIED`, matching `local_http` behavior.
17. **Process stop crash/reconcile test (TL-20):** simulate persisted `stopped` intent/row or crash between signal and monitor write and assert reconcile classification matches intended semantics; also natural exit racing stop intent.

---

## Production-Readiness Verdict

**Not production-ready for the audited tool/background surface until the HIGH findings are fixed and regression-tested.** Strengths: the sequential tool dispatcher has a coherent, layered pipeline (argument validation → contract/approval/skill → effect/journal → preemption token → output shaping → event/effect/journal completion), output spill/caps are broadly bounded, Code Mode routes inner calls through the shared policy stack, `process` supervision has unusually careful identity-verified adoption/restart boundaries, and `delegate_many` has bounded input, rollback, and capacity reservation.

Blocking issues:

- **TL-1** breaks an explicit default-off project consent control for unsandboxed native computer control and Code Mode via hidden tool calls; capability gating must be enforced in dispatch, not only schema advertisement.
- **TL-2/TL-3** allow shell commands to wedge runs past cancellation/deadlines or to report timeouts incorrectly while skipping graceful group cleanup; the agent loop always provides a preemption token, so the untested token branch is the normal path.
- **TL-4/TL-5** create real orphan-process paths in the durable process supervisor (post-spawn store failure; background descendants after tracked shell exit), undermining process lifecycle guarantees and cleanup.
- **TL-6–TL-10** need follow-up: restart telemetry corruption, unconfined respawn output path, process cap race, blocking async I/O, and parallel-path parity/cancellation/journal gaps.

Recommended gating: fix TL-1 through TL-5, add the corresponding hook/parallel/process regression tests above, then re-audit the concurrent/parallel and process-lifecycle paths before treating tool execution as production-ready.
