# ADR-0293: Shell Background/Parallel Inputs, Timeout/Cancel Fixes, and Process Supervision Hardening

- **Status:** Accepted
- **Date:** 2026-12-16

## Context

The 2026-12-16 full code audit (`docs/audits/2026-12-16-full-code-audit/03-tools-parallel-background.md`)
found two shell timeout/cancellation defects (TL-2, TL-3), several durable process
supervisor lifecycle gaps (TL-4 through TL-9), and network tools that ignored the
project `ToolContext.network_allowed` policy (RM-10). Product work also requested
more tools that can run in parallel or background, starting with `shell`.

## Decision

### Shell background and parallel inputs

`shell` accepts three additive optional inputs:

- `background: boolean` — start the command as a durable daemon-supervised
  background process and return immediately with its process id. Implementation
  delegates to the existing `ProcessSupervisor::start` with the same durable
  SQLite/event row, Seatbelt sandbox, environment allowlist, output caps,
  identity evidence, reattach semantics, and optional boot restart as
  `process action=start`.
- `name: string` — optional short name for that background process (bounded to
  200 characters; the supervisor defaults to the first command word).
- `parallel: boolean` — declares that this shell call may run concurrently with
  sibling shell calls in the same provider turn when every sibling also sets
  `parallel: true`. The shell tool only advertises and accepts the field; the
  run loop owns eligibility (non-host/non-destructive commands), coordination,
  original-call-order result assembly, and fallback to sequential execution.

`timeout_secs` applies to foreground shell only. Background processes use the
supervisor idle-TTL policy (`StartSpec` default 3600s, clamped by project
`ProcessPolicy`) and are inspected/stopped with `process action=status|logs|wait|stop|signal`.

Background shell requires `ToolContext.session_id` and
`ToolContext.process_supervisor`. Missing context returns a typed
`PROCESS_FAILED` failure and never runs the command unsandboxed. The command is
still present in the tool call as `command`, so existing approval/risk and
shell-policy assessment apply unchanged. Effect classification is unchanged:
the tool name remains `shell`, so a background spawn follows the same shell
effect rules as a foreground command (raw/external shell commands may still
settle as `unknown` unless `effect_probe` is declared; `process` tool spawns
remain unclassified by the existing effect classifier). This ADR does not edit
or invent new effect-probe semantics.

The background response includes structured `background: true`, `process_id`,
`name`, `command`, `pid`, `status`/`state`, TTL/output caps, the full `process`
row, and explicit next actions using `process` with that id.

### Shell timeout, preemption, and descendant handling (TL-2/TL-3)

Foreground shell execution (`run_sandboxed_shell_with_captured`) now:

- Matches the timeout result explicitly on both the token and no-token paths.
  It never relies on string matching to classify an elapsed deadline.
- On timeout runs bounded `TERM -> KILL` group cleanup and returns a typed
  `ShellTimeoutError`. `Shell::execute` downcasts it to `COMMAND_TIMEOUT` while
  preserving captured partial stdout/stderr in both content and structured
  output. Other callers still see the error text `command timed out after Ns`.
- On preemption uses the token grace for bounded group cleanup, aborts reader
  tasks, snapshots partial buffers, and returns the existing preemption result.
- After the tracked `/bin/sh` exits, never awaits stdout/stderr readers to EOF
  indefinitely. Reader joins are bounded (`SHELL_READER_DRAIN_GRACE`, 500ms) and
  raced against token cancellation. If a background descendant still holds the
  pipes open, the whole process group is terminated (bounded `TERM -> KILL`) and
  the readers are aborted before returning.

### Durable process supervisor hardening

- **Spawn-failure orphan (TL-4):** after `command.spawn()`, any failure to read
  the pid or persist `process.started` kills the process group, reaps the direct
  child, best-effort marks the row `lost`, removes the process output directory,
  and returns the error. A test-only fault injection hook verifies cleanup.
- **Natural-exit descendants (TL-5):** when the monitor observes the tracked
  shell exit, it terminates any remaining members of the process group with
  bounded `TERM -> KILL` before recording `exited`/`stopped`. Background commands
  must be launched as supervised processes (for example via `shell` with
  `background: true` or `process action=start`) rather than backgrounded inside
  a short-lived shell.
- **Boot-restart output telemetry (TL-6):** restart tracker initialization uses
  the current retained output file length as its offset while keeping the
  row's existing line/total counters, so retained bytes/lines are not
  double-counted or prematurely rotated.
- **Restart output confinement (TL-7):** `respawn_boot_row` validates a stored
  non-empty `output_path` through `managed_output_path` under the daemon process
  root and blocks with `restart_spawn_failed` (`RESTART_BLOCKED_START`) without
  creating directories for an out-of-tree path.
- **Per-session cap atomicity (TL-8):** `ProcessSupervisor` keeps a per-session
  async start lock from the active-count check through the `process.starting`
  insert, so concurrent agent starts cannot exceed `max_processes`.
- **Blocking I/O (TL-9):** monitor output refresh/rotation, async process wait
  polling, async log reads, and `wait_for` supervisor reads run in
  `tokio::task::spawn_blocking`. `wait_for` reuses one local HTTP client across
  polls instead of rebuilding per iteration.
- **Typed errors and URL safety:** process start/stop/wait/signal/log/status
  failures map to stable process codes (`PROCESS_NOT_FOUND`, `PROCESS_LIMIT`,
  `PROCESS_STOP_TIMEOUT`, `PROCESS_UNKNOWN`, `PROCESS_LOST`,
  `INVALID_ARGUMENT`, `PROCESS_SPAWN_FAILED`, `PROCESS_FAILED`) where
  distinguishable. The `wait_for` localhost URL validator rejects embedded
  userinfo credentials to match `local_http`.

### Network policy (RM-10)

`fetch_url`, `local_http`, and `wait_for`'s URL/port probes check
`ToolContext.network_allowed`. When the project shell policy denies network
(`network = deny`), they return typed `NETWORK_DENIED` without making a request.
Preemption snapshot handling remains first so a preempted call still reports
its preemption state.

## Consequences

- `shell` can start durable background work and can be coordinated by the run
  loop for safe parallel batches without changing its execution sandbox.
- Shell timeouts under the real token path are correctly typed and keep partial
  output; descendants holding stdio pipes cannot wedge a run past notice.
- Supervised process rows no longer leak orphans on persistence failure or
  leave untracked background descendants after a natural shell exit.
- Remaining audit findings outside this change: browser/computer helper mutex
  preemption (TL-12), `run_script` pause/cancel handling (TL-13), and the
  run-loop parallel fast-path parity/cancellation work (TL-10) belong to their
  respective owners. Process output rotation racing child writes (TL-17) and
  persisted stop-intent classification (TL-20) remain open.
- Tests cover background shell start/stop, missing supervision context, token
  timeout classification and partial output, pipe-holding child preemption,
  fetch/local HTTP network denial, concurrent process cap enforcement,
  post-spawn failure cleanup, natural-exit descendant termination, restart
  output tracker offset, out-of-tree respawn output rejection, process error
  mapping, and `wait_for` credential/network checks.
