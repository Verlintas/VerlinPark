# ADR-0321: Provider, remote, and context leftovers, round three

- **Status:** Accepted
- **Date:** 2026-12-21

## Decision

- Reject unsupported ACP protocol versions consistently in both prompt runs and
  connectivity probes.
- Keep a remote operation's in-flight marker when completion validation fails,
  so a malformed completion cannot make a concurrent duplicate appear fresh.
- Preserve the byte-based semantics of `truncate_at_char_boundary`; fields
  whose contracts are expressed in characters continue to use `truncate_chars`.

## Remaining audit items

Cache epoch changes during compaction, larger continuity seed windows, token
estimator calibration, compaction metric atomicity, broader provider error
classification, checkpoint replay policy, ACP response/body-reader coverage,
and persistent ledger crash recovery need additional runtime or transport
coordination. They are not claimed closed by this ADR.
