# ADR-0255 — CUSTOS daemon-wide safe mode

Status: Accepted (2026-12-03)

## Context

ADR-0254 added project-scoped safe mode. The charter also permits a daemon
scope. A daemon-wide safe mode must stop writes across all projects, not only
the currently selected one, while still allowing read-only diagnosis and an
explicit recovery path.

## Decision

### State and action

Add `custos_daemon_containments` with one active row:

- `scope=daemon`, `reason`, `status`, `intent_id`, `created_at`, `cleared_at`.

`REC-03` now accepts a `daemon` target (empty canonical object). It writes the
daemon containment row and a daemon-scoped receipt with an empty session id and
`target_kind=daemon`. The project-scoped REC-03 target remains available.

### Enforcement

Daemon safe mode is checked in addition to project containment:

1. `CustosGuard::ensure_dispatch_allowed` rejects all project admissions with
   `CUSTOS_SAFE_MODE`.
2. `authorize_tool_call` rejects every tool whose assessment is not `ReadOnly`.
3. `ensure_custos_merge_allowed` refuses merge enqueue/retry/integration.
4. The daemon JSON-RPC dispatch boundary rejects every non-read-only method
   before routing. The allowlist covers status/list/get/search/usage/diagnosis/
   transcript/git-read/workspace-read methods, the containment list/clear
   methods, and `custos.action.apply` for a signed recovery action; unknown
   methods fail closed.
5. `session.pause`, `session.cancel`, and `session.run.cancel` remain allowed
   so an operator can stop active work.

The RPC gate is the daemon-wide read-only boundary. Internal schedulers also
use the same guard, so they cannot bypass it.

### Clear

`custos.daemon_containment.list/clear` and
`vp custos-daemon-containment` /
`vp custos-daemon-containment-clear --yes` inspect and clear the global row.
Clear is explicit and audit-visible; it never expires automatically.

## Limits

- The RPC allowlist is conservative and suffix-based; some read-only methods
  outside the list may be rejected during safe mode. Recovery remains possible
  through the explicit clear methods.
- The gate does not interrupt an in-flight provider stream or tool call; it
  applies at the next RPC/tool/turn boundary.
- Already-running shell/process/remote side effects are not undone.
- Daemon-wide safe mode is same-host SQLite state, not a distributed fence.
- L4 restart/restore, root-owned vault/anchor, and independent quorum
  verification remain open.

## Consequences

CUSTOS can now place the whole daemon into a deterministic read-only state,
while leaving a narrow, explicit recovery path. This closes the daemon-scope
safe-mode slice.
