# ADR-0281: Read-only review packet and measurement-only harness profile

- Status: Accepted
- Date: 2026-12-09

## Context

Operators and agents need one bounded, regenerated view of a session's evidence
for review. Existing read surfaces are split across readiness, diff, test-cache,
Verifier, merge-queue, effect, diagnosis, attention, contract, compatibility,
budget, usage, cache, and citation RPCs. A composed packet is useful, but it
must not become a hidden approval, Verifier verdict, merge gate, or shipping
authority.

Benchmark reports also need a way to compare harness instrumentation without
changing the runtime. A profile that alters the tool registry, acceptance, or
runtime behavior would confound the measurement and could fabricate evidence.

## Decision

### `session.review` / `vp review`

Add a read-only evidence packet composed from existing projections and bounded
read-only Git inspection:

- Every section carries `ok|partial|unavailable|error`; a missing source never
  fails the whole packet. The packet declares
  `authority: "read_only_evidence"` and
  `not_authority_for: ["approval","verifier_verdict","merge","shipping"]`.
- Composition reads the session, plan revision, task queue, event count,
  readiness, test cache, bounded Verifier `agent.finished` window, merge queue,
  unresolved effects, bounded diagnosis, approvals/open gates, contract,
  compatibility, budget, usage, cache, citation audit, and bounded per-task
  plan/scheduler evidence (id, title, status, department, attempts,
  dependencies, write scope, acceptance, last error). The diff uses
  read-only `git rev-parse`/`diff` helpers and never calls
  `ensure_session_worktree`; imported or missing worktrees are `partial`.
- Caps: 200 diff files, 64 KiB opt-in patch (16 KiB default), 50 tests, 20
  verdicts from a 2,000-event window, 50 merge rows, 50 effects, 16 diagnosis
  findings, 50 approvals/gates, 20 contract/compatibility/usage rows, 100 task
  rows (with bounded deps/scope/acceptance), 12 warnings, and 256 KiB
  Markdown. Stale test/verifier evidence is labeled.
- No event is appended, no provider is called, and no plan, budget, approval,
  effect, merge, or worktree state changes. The RPC is allowed in safe mode.
- CLI: `vp review <session> [--patch] [--max-patch-bytes N]
  [--diagnosis-limit N] [--markdown] [--output PATH]`; Markdown output uses an
  atomic write. Human output repeats the non-authority warning.
- Manage Dash → Usage & Budget renders a `ReviewPacketCard` for the selected
  session. It calls `session.review` with `include_patch=false`, rejects a
  packet for another session, shows section status/counts, per-task plan
  evidence, warnings, and the Markdown in a read-only sheet, and exposes no
  approve/merge/retry/cancel/ship control. It loads when visible or on explicit
  Refresh, never by polling.

### `HarnessProfile` in `vp-bench`

Add a benchmark-only measurement profile:

- `baseline` (default) keeps existing measurements. `instrumented` additionally
  parses the first `context.prompt_prefix` tool-surface descriptor, computes
  post-edit/commit event-ordering checks (`pass|fail|unknown`), and splits
  retry and tool-error taxonomy. It never changes `AgentConfig`, the tool
  registry, acceptance, budgets, approvals, model routing, or runtime behavior.
- Reports persist the profile on runs, aggregates, selections, and reliability
  reports; all runs in one report must share a profile. Old JSON decodes as
  baseline. `compare` warns on a profile mismatch but still refuses fixture or
  model mismatches. Markdown/CSV/human output carries
  “measurement-only; no profile is recommended for adoption” and states that a
  profile difference is not a model or runtime comparison.
- CLI: `--profile baseline|instrumented` on `bench run` and `bench reliability`;
  `--from-report` uses the saved report's profile and rejects an explicit one.

## Limits

- The review packet is derived evidence, not a semantic fact-check. It quotes
  Verifier summaries and does not replace the Verifier, Integrator, approvals,
  effects, or a human review. Patch excerpts may contain secrets; they are
  opt-in and capped.
- Diagnosis is bounded to the requested event window and can under-report older
  evidence. Git diff/stat runs in the stored worktree; a missing or imported
  worktree yields partial evidence.
- Instrumentation reads only persisted events and only the first prompt-prefix
  record; later bundle changes are not tracked. Error-code buckets are capped at
  32 with `other` overflow. `baseline` and `instrumented` measure the same runs;
  no profile is recommended for adoption.
- The review UI is read-only: no approval, Verifier, merge, retry, cancel, or
  shipping control, and no automatic refresh loop. There is no packet cache,
  review approval flow, behavior-changing benchmark variant, reduced tool
  registry, synthetic check pass, or fake usage constant.

## Verification

- `vp-protocol` tests cover parameter defaults, round-trip, absent sections, and
  the absence of top-level `approved`/`mergeable`/`shippable`/`authorized`.
- `vp-core` tests cover composition, caps/truncation, imported/no-worktree
  partials, no appended events, stale evidence, unresolved effects, and
  deterministic per-task rows/acceptance without a plan.
- `vp-cli` tests cover command parsing, Markdown rendering, and atomic output.
- `vp-daemon` tests cover the RPC route, missing sessions, safe-mode allowlist,
  and no event append.
- `vp-bench` tests cover old JSON decode, mixed-profile rejection, baseline vs
  instrumented solved/acceptance/token equality, descriptor presence/absence,
  ordering outcomes, compare warning, and typed unknown-profile errors.
- Swift tests cover packet decoding, authority labels, absent sections,
  degraded statuses, stale-session rejection, and the Markdown sheet model;
  `xcodebuild test` builds and runs the full app/helper suites.
- Full workspace: **5,184 Rust passed / 0 failed / 6 ignored**; Swift **802
  passed (670 app + 132 helper)**. Targeted `vp-bench` run: 182 passed, 0
  failed, 1 ignored (real-provider smoke).
