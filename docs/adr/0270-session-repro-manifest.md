# ADR-0270: Session reproduction manifest

- Status: Accepted
- Date: 2026-12-06

## Context

An exported session bundle already carries events, usage, policy snapshots,
runtime snapshots, and effects, but there was no single bounded object that
identifies the deterministic inputs of a session: runtime build, policy and
prompt/tool hashes, plan revision, base commit, model/pricing configuration,
and budget limits. Operators and benchmark reports had to join several RPCs to
reconstruct that identity, and a shared bundle could be mistaken for a
deterministic replay.

## Decision

Add `session.repro` / `vp repro` and a `SessionReproManifest` wire object.

- The manifest is composed only from existing projections: the session row,
  `session.compatibility` (runtime snapshot), the latest
  `context.prompt_prefix` observation through `session.cache`, configured role
  models, and event/usage/artifact counts.
- It carries `inputs_only: true` (defaulting true on decode) and is documented
  as an input record, not replay authority. Provider sampling, live repository
  state, approvals, and external effects can still change.
- The objective is represented only by SHA-256. The manifest never contains the
  goal text, prompt bytes, file content, command text, absolute worktree path,
  provider keys, or raw prices. Per-role prices are reported as a boolean
  presence, not USD values.
- `SessionBundle` gains an optional additive `repro` field. `session.export`
  attaches it when the session is readable; older bundles decode without it,
  and archive import never treats it as execution evidence.
- The route is read-only and allowed during daemon-wide safe mode. It appends
  no event, creates no worktree, calls no provider, and changes no budget,
  approval, effect, verifier, or merge state.

## Consequences

- An exported archive or `vp repro` output has one stable place to see runtime,
  prompt, tool, plan, model, and budget identity.
- The manifest is honest about missing evidence: no prompt-prefix event,
  unavailable worktree head, unconfigured provider, missing prices, or an
  incompatible stored snapshot are reported as warnings, not fabricated values.
- A session without a TeamPlan is not reported as needing `plan.migrate` merely
  because `session.compatibility` has no stored plan snapshot.
- Limits: the manifest is local SQLite/event evidence, not a signature,
  attestation, or deterministic replay. It does not capture artifact bodies,
  full prompts, provider-side state, or cross-session context. Historical
  estimates are not vendor token counts.

## Verification

Covered by `vp-protocol` manifest round-trip/default tests, a `vp-core`
read-only/non-leak test, a daemon `session.repro` + `session.export` route test,
and a CLI parse/render test. No provider call or live run is involved.
