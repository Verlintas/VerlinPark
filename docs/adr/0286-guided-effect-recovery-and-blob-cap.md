# ADR-0286: Guided effect recovery and a configurable blob-verification cap

- Status: Accepted
- Date: 2026-12-12

## Context

V1's EFFECT-RECOVERY gap: an unresolved `intent`/`unknown` effect receipt
correctly blocks merge and landing, but the only reconciliation surface was the
operator RPC/CLI. A Leader could see `EFFECT_UNKNOWN` but had no bounded,
read-only explanation of what to probe or how to decide, and no audited way to
record an operator-confirmed decision from inside the run.

The BACKUP-CAP gap: repository verification stops decrypting/hashing blobs at a
hard-coded 100,000-blob cap and reports `partial`. The behavior was covered by
a mode unit test, but no fixture exercised a real repository with the cap
reached, so the claim that a partial run does not advance the anti-rollback
anchor was untested.

## Decision

### Effect guidance and reconciliation

- Add a read-only `Engine::effect_guide` / `session.effects.guide` /
  `vp effect-guide` surface. It returns, for up to 100 unresolved receipts, the
  receipt id, tool, canonical target, task, attempt, state, merge-blocking
  flag, age, a deterministic probe identifier, what the probe establishes, how
  to choose `done`/`failed`, and the explicit next action.
- The guide appends no event, changes no receipt, and never retries a task or
  merge entry. Probe identifiers are static (`workspace_sha256`,
  `git_rev_parse`, `git_ls_remote`, `forge_get_change`, `remote_stat`,
  `http_get`, `operator_reconcile`), not executed by the daemon.
- Add Leader-only agent tools: `effect_guide` (read-only) and
  `effect_reconcile` (`HostState` approval). `effect_reconcile` requires
  `confirm: true`, `decision` `done`/`failed`, and bounded evidence; it records
  `operator = agent:<role>` and never retries the original action, a task, or
  a merge entry. Reconciliation remains explicit; the operator/agent must retry
  the blocked path separately.
- Manager filters both tools out. The Leader bundle target rises from 53 to 55;
  the read-only orchestrator bundle stays at 44.

### Blob-verification cap

- `RepositoryVerifyOptions.blob_verify_limit` (default 100,000, clamped to
  1..=100,000) controls how many referenced blobs are decrypted/hashed. The
  report exposes the applied cap and keeps `blob_verification = partial` plus a
  cap-specific issue when unverified blobs remain.
- `vp backup-verify --blob-limit <N>` exposes the same knob for a deterministic
  partial-verification drill.
- The drill fixture creates a real plaintext repository with two blobs, verifies
  with a limit of 1, asserts `partial`/invalid/`blobs_unverified > 0`/
  `anchor_update = None`, then runs a full verification with the same anchor,
  asserts `full`/valid/anchor advanced, and therefore proves the partial run
  recorded no high-water mark.

## Limits

- Guidance is advisory and based on receipt metadata, not a live probe; a
  probe's observation is not proof of remote exactly-once execution.
- `effect_reconcile` is a recorded operator/approved-agent claim. It does not
  auto-retry a settled blocked task or merge row.
- The blob cap remains a local resource guard. A `partial` verification is
  invalid and must not be treated as a restore drill; a small cap proves the
  code path, not that a 100k-blob production repository was fully verified.

## Verification

- Engine: guidance reports one unresolved `remote_write` receipt with probe
  `remote_stat`, `blocks_merge = true`, and the event count is unchanged.
- Tool parser: confirm/decision/effect-id validation.
- Bundle/role tests: Leader-only membership, Manager exclusion, target 55.
- Backup: real two-blob repository cap drill as above.
- Full workspace and Swift counts are recorded in the next preflight.
