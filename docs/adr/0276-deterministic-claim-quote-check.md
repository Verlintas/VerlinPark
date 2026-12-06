# ADR-0276: Deterministic claim quote check

- Status: Accepted
- Date: 2026-12-07

## Context

The claim ledger stores an optional quote and its SHA-256, but a hash only
proves what text the operator supplied; it does not show whether that text
appears in the local source. The research direction calls for deterministic
checks before any model-based support judgment.

Adding network re-fetch or semantic grading would introduce egress and
model-judgment concerns. A local exact-substring check is the smallest useful
next step.

## Decision

Add `claim.check` / `vp claim-check`:

- Load the claim, require a non-empty quote and a local `source_id`.
- Page local source chunks (200 per page, at most 2,000 chunks / 4,000,000
  scanned characters), checking for an exact substring **within each chunk**.
- Return `checked`, `found` (`true|false|none`), `quote_chars`,
  `scanned_chars`, `chunks_scanned`, `total_chunks`, `first_chunk_no`,
  `truncated`, and a stable reason (`exact_match`, `exact_match_not_found`,
  `no_quote`, `no_source_id`, `source_missing`, `source_has_no_chunks`,
  `truncated`).
- The route is read-only, allowed in safe mode, and never fetches a URL,
  re-hashes content, changes the claim, or calls a provider.
- A truncated scan reports `found: null`, not `false`.

## Limits

- This is presence, not support, factual truth, or approval. A quote can be
  present and still be misused.
- The check is per-chunk, so a quote spanning a chunk boundary can be a false
  negative. Chunk text is not concatenated because boundary joins could create
  false positives.
- No source URL fetch; a claim with only `source_url` reports `no_source_id`.
- No fuzzy/case-insensitive matching, semantic entailment, citation-span
  normalization, or contradiction detection.
- The scan is bounded; larger sources report truncation instead of a guess.

## Verification

Covered by an engine test with a real source chunk (found exact match, missing
quote, no quote, source URL only), a daemon route test (source with no chunks
reports `source_has_no_chunks`), and CLI parse/render tests. No network,
provider, or mutation is involved.
