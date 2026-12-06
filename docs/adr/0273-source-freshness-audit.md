# ADR-0273: Source freshness audit

- Status: Accepted
- Date: 2026-12-06

## Context

Project sources are indexed and retrievable, and search hits carry a recency
component derived from `updated_at`. There was no operator-facing audit of how
old a project's sources are, which sources lack a URI or hash, or which are
likely stale. Stale knowledge is a known failure mode; recency ranking alone is
not a truth guarantee.

Adding network re-fetching or claim verification at this stage would introduce
egress, credential, and mutation concerns. The smallest useful step is a local,
read-only age/category audit.

## Decision

Add `source.freshness` / `vp source-freshness`:

- Per-request thresholds: volatile (default 30 days) and stable (default 180
  days), clamped 1–3650. No project policy is persisted.
- Classification precedence:
  1. `freshness:volatile|stable|immutable` labels (case-insensitive)
  2. `http://`/`https://` URI or `web`/`url`/`http` kind → volatile
  3. everything else → stable
- Age comes from local `updated_at`, falling back to `created_at`. Unparsable
  timestamps produce `age_days: null` and `stale: null`, never a guessed age.
- Immutable sources are never stale by policy.
- Rows report title, kind, collection, labels, URI, SHA-256, status, class, age,
  threshold, stale flag, and missing-URI/hash flags. Counts and truncation are
  reported; the source list is capped at 1,000 rows.
- The result is `advisory_only`, appends no event, fetches nothing, does not
  verify a content hash or claim, and changes no source.
- A missing project is an error, not an empty audit.

## Consequences

- Operators can see which sources are old, unclassified, missing a URI, or
  missing a hash before trusting project retrieval.
- A “fresh” source can still be wrong; this is age/category reporting, not
  claim verification, citation-support checking, or re-ingestion.
- No automatic refresh, stale deletion, policy persistence, UI, or agent tool is
  added. A future claim ledger can build on this without changing source rows.

## Verification

Covered by classification/unit tests, an engine test with web/stable/immutable/
bad-date sources that asserts counts and that the store is unchanged, a daemon
route test (including a missing-project error), and a CLI parse/render test. No
network or provider call is involved.
