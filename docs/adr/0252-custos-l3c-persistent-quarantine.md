# ADR-0252 — CUSTOS L3c: persistent worktree and merge-entry quarantine

Status: Accepted (2026-12-01)

## Context

`CTN-04` (quarantine worktree/branch) and `CTN-05` (quarantine merge entry) are
the first CUSTOS containment actions that must persist and block later work,
not just record an event. The merge queue is the only integration path, so the
enforcement point is deterministic: enqueue, retry, and under-lease integration
all consult the containment registry before any Git mutation.

A quarantine must also be clearable by an operator after a health check;
otherwise a false positive permanently blocks a session.

## Decision

### Registry

`custos_containments` is project-scoped operational SQLite state:

- `id`, `project_id`, `session_id`
- `kind`: `worktree` or `merge_entry`
- `target`: worktree key `<session_id>:<branch>` or merge-entry id
- `reason`, `status` (`active|cleared`), `intent_id`, `created_at`, `cleared_at`
- one active row per `(project, kind, target)` via a partial unique index.

Creating a row and its `custos.containment.applied` session event commit
together. Clearing writes `custos.containment.cleared`. Rows are not merge
evidence and are not rebuilt by `db-rebuild` in this slice.

### Actions

`CTN-04` uses a `worktree` target (`session_id`, `branch`). It requires the
target branch to equal the session branch, then inserts the worktree row.

`CTN-05` uses a `merge_entry` target (`session_id`, `entry_id`). It requires the
entry to belong to the session and not be already `merged`, then inserts the
merge-entry row.

Both use install-key attestations, the generic scoped-action idempotency
receipt, and record `worktree_quarantined` / `merge_entry_quarantined`.

### Enforcement

`Engine::ensure_custos_merge_allowed` checks the active worktree target and,
when supplied, the active merge-entry target. It is called:

- before `enqueue_merge` creates a queue row;
- at the start of `process_merge_entry_fenced`, under the integration lease;
- at the start of `retry_merge_inner`.

A blocked attempt fails with `CUSTOS_MERGE_QUARANTINED` and the containment
id/kind/target/reason. No Git mutation occurs after the check fails.

### Operator clear

`custos.containment.list` and `custos.containment.clear` expose bounded
list/clear RPCs. Clear requires `confirm: true`; the CLI exposes
`vp custos-containments` and `vp custos-containment-clear --yes`. Clearing is
explicit, idempotent for already-cleared rows (returns `None`), and never
auto-clears on a timer.

## Limits

- The registry is same-host SQLite, not a distributed quarantine.
- Worktree quarantine is keyed by exact session/branch; renaming or moving the
  worktree does not inherit the row.
- Merge-entry quarantine covers queue integration and retry, not a merge that
  was already in flight before the row was created.
- Containment rows are not rebuilt by `db-rebuild` or bundle import in this
  slice; they are operational state like action receipts.
- The daemon still verifies the install-key attestation and marker, not the
  2-of-3 quorum itself.
- `CTN-06` dispatch freeze, safe mode, L4, and root/quorum hardening remain
  open.

## Consequences

CUSTOS now has a real, persistent merge gate. The next L3 step is the
project-level dispatch freeze, which needs a project-scoped containment row and
admission checks rather than a merge-path check.
