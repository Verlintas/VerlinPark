# ADR-0254 — CUSTOS REC-03: project safe mode

Status: Accepted (2026-12-02); daemon scope added by ADR-0255 (2026-12-03)

## Context

`CTN-06` freezes new project dispatch while leaving existing runs and their
tool calls alone. Safe mode is stricter: it must stop new dispatch and merge,
and restrict an already running agent to read-only tools until a health-check
clear.

The charter lists this as `REC-03` (`enter safe mode | project/daemon | integrity
unresolved | read-only/no dispatch`). This slice implements the project scope.
Daemon-wide safe mode remains open.

## Decision

### Storage and action

`custos_project_containments` gains a `mode` column:

- `dispatch_freeze` (CTN-06 default);
- `safe_mode` (REC-03).

`REC-03` uses the existing `project_dispatch` target and the same project-scoped
receipt path. Entering safe mode on an existing dispatch-freeze row upgrades the
row in place and preserves one active row per project. The action records
`project_safe_mode`; clearing uses the existing explicit
`custos.project_containment.clear` / CLI clear path.

### Enforcement

Safe mode is enforced at three layers:

1. **Admission** — `CustosGuard::ensure_dispatch_allowed` treats an active
   safe-mode row as `CUSTOS_SAFE_MODE`; all policy gates, new prompt starts,
   and durable run resumes fail closed.
2. **Tools** — `authorize_tool_call` denies any assessment whose risk is not
   `ReadOnly` while the project is in safe mode. This covers workspace writes,
   shell, process/browser/computer, mutating MCP, remote operations, external
   calls, and host-state/destructive actions. Read-only tools remain available
   for diagnosis.
3. **Merge** — `ensure_custos_merge_allowed` refuses enqueue/retry/integration
   with `CUSTOS_SAFE_MODE` before any Git mutation.

Existing provider streams are not interrupted; the restriction applies at the
next tool boundary. CTN-01/02/03 remain the explicit containment paths for live
sessions/processes.

### Clear

Safe mode never expires automatically. An operator clears it through
`custos.project_containment.clear` with `confirm: true` or
`vp custos-project-containment-clear --project ... --yes` after a health check.
Clearing restores normal admission, merge, and tool policy.

## Limits

- Project scope only in this ADR; daemon-wide safe mode is added by ADR-0255.
- Safe mode is not a filesystem sandbox. It denies new tool calls through the
  runtime; already-running shell/processes or external side effects are not
  retroactively undone.
- Read-only classification is the existing static/dynamic permission
  assessment, not a formal information-flow proof.
- `custos_project_containments` is operational SQLite state, not rebuilt by
  `db-rebuild` or bundle import in this slice.
- Root-owned vault/anchor, independent quorum verification, and L4
  restart/verified-restore remain open.

## Consequences

CUSTOS can now place a project into a deterministic read-only containment state
that blocks dispatch, merge, and mutating tools while preserving diagnostics.
This closes the project-level REC-03 slice.
