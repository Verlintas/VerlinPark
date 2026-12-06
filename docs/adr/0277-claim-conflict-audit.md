# ADR-0277: Same-key claim conflict audit

- Status: Accepted
- Date: 2026-12-07

## Context

Claims are grouped by an operator-provided key. Multiple active claims under one
key can be exact duplicates, newer restatements, or genuinely competing
statements. Automatically deciding which is true would require semantic judgment
and would risk silently discarding evidence.

The safe first step is a deterministic grouping that surfaces the decision to an
operator.

## Decision

Add `claim.conflicts` / `vp claim-conflicts`:

- Load project claim rows and exclude stored `superseded` and `archived` rows.
- Derive `stale` from status/`valid_until` using the existing rule.
- Group by exact key; return only keys with at least two open claims.
- Classify a group as:
  - `duplicate` when every open statement hash is identical;
  - `competing` when at least two statement hashes differ.
- Return bounded group metadata (key, kind, newest/oldest update, up to 20
  claims per group) and short display statements (240 chars), status, stale,
  confidence, last verification, and source URL. The full quote and source
  content are never copied.
- Count `keys_with_multiple_active`, `duplicate_groups`, and
  `competing_groups`; cap groups at 200 and report truncation.
- The result is `advisory_only`, read-only, and allowed in safe mode. It does
  not resolve, archive, supersede, or verify any claim.

## Limits

- Grouping is by operator key, not semantic contradiction detection. Different
  statements under one key may be complementary.
- Duplicate means identical statement text, not identical evidence.
- No claim freshness sweep, TTL-based status rewrite, automatic supersede, or
  conflict-resolution UI.
- A missing project is an error; the audit does not enumerate other projects.

## Verification

Covered by the claim lifecycle engine test (competing and duplicate groups,
counts, no mutation), a daemon route test (competing group before supersede), and
CLI parse/render tests. No provider, network, or write is involved.
