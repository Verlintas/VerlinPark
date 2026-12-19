# ADR-0309: Provider, remote, and context audit leftovers

Status: Accepted
Date: 2026-12-20

This remediation records boundedness and trust assumptions for the remaining
provider/remote/MCP/ACP/context audit work. MCP stdio processes are configured
external binaries launched with a scratch HOME, but they are trusted user
processes and are not an OS-level credential or network sandbox. Remote ACP
Streamable HTTP/WebSocket agents are trusted external services and are not
locally sandboxed; remote workspace execution runs under the configured SSH
user on the remote host and the helper's path jail is not a boundary against
that user's own remote execution. These surfaces retain normal approval,
contract, effect, and Verifier/Integrator gates where applicable.

Completed in this slice:

- ACP notification and transport event queues are bounded and use drop-on-full
  backpressure; a remote notification flood cannot grow an unbounded daemon
  queue.
- Tool-output paging scans/retains only bounded selected lines, and legacy
  shaping applies the configured per-turn byte cap.
- Web-search cache identity includes project/config/provider dimensions and
  provider JSON bodies have a 4 MiB streaming cap.
- MCP task expiry metadata is parsed and clamped to the locally-derived TTL;
  malformed or extending remote timestamps are ignored. Async-task detection
  requires an explicit task shape.
- Ambiguous provider connect/timeout failures are not retried by default because
  the request may have been accepted and billed. Set
  `VERLINPARK_RETRY_AMBIGUOUS_PROVIDER_REQUESTS=1` only when duplicate billing
  is acceptable for the configured endpoint.

Known remaining items in the owned audit scope include full bounded SSE/direct
body readers in every MCP/ACP path, durable in-flight remote ledger intents,
remote bundle scratch placement for linked worktrees, complete cache-epoch
telemetry propagation, and checkpoint replay policy. Those require broader
transport/store/runtime coordination and are not claimed closed here.
