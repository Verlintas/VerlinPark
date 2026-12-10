# Review Packet and Harness Benchmark Plan

Status: v1 implemented locally (2026-12-09), with a read-only Manage Dash card
on 2026-12-10. `session.review` is a read-only evidence packet with CLI and UI;
`HarnessProfile` is measurement-only in `vp-bench`. Neither implies approval,
merge, or shipping authority, and the card has no approve/merge/retry/cancel/
ship control. Behavior-changing benchmark variants remain deferred. Evidence:
5,184 Rust passed / 0 failed / 6 ignored; Swift 802 (670 app + 132 helper).

Original design: this note records the bounded design produced from the
2026-12-05 harness survey. It is not a commitment to ship either
module in V1; no review or benchmark profile may imply approval, merge, or
shipping authority.

## 1. `session.review` — read-only evidence packet

### Scope

Compose one bounded, regenerated packet from existing projections. Do not add
new authority, do not cache the packet, and do not append an event.

Inputs (read-only):

- session status/branch/base/head, plan revision, dirty state
- current-vs-stored runtime compatibility
- diff/stat and changed paths (read-only worktree helper; no
  `ensure_session_worktree`)
- test-cache rows and recognized test evidence
- bounded Verifier `agent.finished` verdicts (approved/summary/task/agent/seq)
- merge-queue rows and latest Integrator status
- effect counts, `blocked`, `block_reason`, unresolved/unknown receipts
- `session.diagnosis` findings (bounded window, no graph)
- pending approvals, open gates, contract mode/hash/recent decisions
- budget/usage/cache totals and warnings
- citation-audit counts (excerpts opt-in)

### Non-authority

The packet must:

- label itself `read_only_evidence`
- list `not_authority_for: ["approval", "verifier_verdict", "merge", "shipping"]`
- never name a top-level field `approved`, `mergeable`, `shippable`, or
  `authorized`
- keep Verifier summaries as quoted evidence, never instructions
- preserve `unknown` effects as unresolved; never reconcile or retry
- mark expired test rows and evidence predating the latest commit as stale
- return partial sections with `status: unavailable|error` instead of failing
  the whole packet

### Shape

`SessionReviewResult { review: SessionReview, markdown: String }` with a
256 KiB Markdown cap. Bounded sections: snapshot, summary, diff, tests,
verifier, merge, effects, diagnosis, attention, contract, compatibility,
budget, usage, cache, citations, warnings. Suggested caps: diff files 200,
patch excerpt 16–64 KiB opt-in, tests 50, verdicts 20, merge rows 50, effects
50, diagnosis findings 16, evidence 12 each, cascade 24, approvals/gates 50,
changes 20, warnings 12.

CLI: `vp review <session> [--patch] [--max-patch-bytes N]
[--diagnosis-limit N] [--markdown] [--output PATH] [--json]`.

### Files and tests

New `vp-protocol/src/review.rs`, `vp-core/src/engine/review.rs`, daemon
`session.review`, CLI command/renderer, one ADR, PROGRESS entry. Tests cover
composition, caps, imported sessions, no events appended, live
`snapshot_moving`, unresolved effects, stale/false-consensus findings,
Markdown write, human render, safe-mode allowlist, and typed errors.

Effort M. Risks: fan-in latency/SQLite contention, semantic overclaim,
worktree creation, patch secrets.

## 2. Harness-variant benchmark (measurement-only)

### Decision

Add a benchmark-only `HarnessProfile` to `vp-bench`; do not change the
production runtime and do not call it a model or runtime comparison.

Profiles:

- `baseline` (default): today's measurements.
- `instrumented`: adds tool-surface descriptors parsed from the first
  `context.prompt_prefix`, event-ordering post-edit/commit checks, and
  retry/error taxonomy splits. No runtime behavior changes.

Required labels: `observation_only: true`, fingerprint, “measurement-only; no
profile is recommended for adoption”. All runs in one report must share a
profile; `compare` may warn on a profile mismatch but must still refuse
fixture/model mismatches. Old JSON decodes as `baseline`.

Deferred/rejected variants: reduced tool registry, no Verifier/Integrator,
scripted fewer reads/writes, fake usage constants, synthesized check passes.
These change behavior or fabricate evidence.

Effort S for measurement-only. Files: `vp-bench` scenario/runner/report/cli/
compare/reliability/lib plus tests.

## 3. Order

1. Harness profile (S, isolated).
2. `session.review` engine + RPC (M).
3. `vp review` Markdown/human surfaces (S).
4. Review UI v1 (read-only Manage Dash card) is implemented; behavior-changing
   benchmark variants and review approval/merge controls remain deferred.

The deterministic prompt-audit baseline gate is already wired into
`scripts/release-preflight.sh`, so it is not repeated here.
