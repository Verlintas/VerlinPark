# ADR-0274: Explicit project claim ledger v1

- Status: Accepted
- Date: 2026-12-06

## Context

Source freshness reports age and category, but it does not record what the team
believes, which source supports it, when it was last checked, or when it should
be rechecked. The research direction for stale-knowledge control is a claim
ledger with timestamps and a contradiction/supersede path.

Automatically extracting claims from model output would add prompt-injection and
overclaim risk. The first slice is an explicit operator ledger: a human or
operator-facing client creates each claim with evidence, and no agent tool is
exposed yet.

## Decision

Add project-scoped `claims` and `claim_events` tables plus RPC/CLI surfaces:

- `claim.create`: requires project, key, statement, and `source_id` or
  `source_url`; optional quote (SHA-256 fingerprint stored), confidence
  (`low|medium|high`), `published_at`, `valid_until`, `created_by`. When both
  `source_id` and `source_url` are supplied, the URL must match the selected
  source's URI.
- `claim.list`: bounded 1–500 rows, optional stored-status filter, key prefix,
  optional derived `source_stale` filter, derived `stale`, counts for
  active/stale/superseded/archived/unverified/expiring-soon/source-stale, and
  truncation.
- `claim.verify`: sets `last_verified_at`, optionally extends `valid_until`
  (future only), reactivates a stale row, and records a bounded note in the
  event.
- `claim.supersede`: atomically requires the same project/key, an active/stale
  old row, and an active replacement; sets `superseded`/`superseded_by` and
  appends `supersedes` to the replacement.
- `claim.archive`: terminal archive for active/stale rows; idempotent.
- `claim.history`: bounded 1–200 audit events, newest first; payloads are
  metadata only, never the statement, quote, or source content.
- `claim.list` and lifecycle reads derive `source_freshness_class`,
  `source_age_days`, and `source_stale` from the linked source's `updated_at`
  with the default source-freshness thresholds. This is local age metadata,
  not a fetch or truth check.
- Every mutation inserts a bounded `claim_events` row (`created`, `verified`,
  `superseded`, `supersedes`, `archived`). Claim rows and events are
  project-scoped SQLite data, included in normal backups.
- `stale` is derived from `status = stale` or an active claim whose
  `valid_until` is past. It is never written by a background job.
- The CLI mirrors the RPCs (`vp claim-create`, `vp claims`, `vp claim-check`,
  `vp claim-history`, `vp claim-verify`, `vp claim-supersede`,
  `vp claim-archive`). A read-only Swift list card shows counts and rows; it
  has no mutation or history controls. No agent tool is added.

## Explicit non-goals and limits

- No automatic claim extraction from conversations, sources, or model output.
- No network fetch, re-ingestion, content-hash verification, quote-span
  presence check, citation-support check, or contradiction auto-resolution.
  `quote_sha256` is only a fingerprint.
- A claim is not a fact or an authorization. Status/confidence are operator
  metadata; the ledger does not block merges, change budgets, or route models.
- No cross-project claims, FTS, embeddings, scheduled verification, retention
  sweep, import/export bundle, or `db-rebuild` replay. Claims and their audit
  events live in SQLite and normal backups; `db-rebuild` does not reconstruct
  them.
- Keys are operator-provided strings; the ledger does not normalize entities or
  enforce one active claim per key.

## Verification

Covered by store tests (project isolation, supersede transaction, verify/archive
idempotency, event rows), engine tests (create/list/verify/supersede/archive,
quote hash, derived stale without rewriting stored status, validation failures),
a daemon route test, CLI parse/render tests, and the read-only Swift card
tests. No provider, network, or filesystem effect is involved.
