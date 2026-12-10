# ADR-0283: Persistence redaction for duplicate audit copies

- Status: Accepted
- Date: 2026-12-10

## Context

V1 S0 SEC-PERSIST remains open: the runtime persists raw secret-shaped text in
several surfaces. The full audit (2026-12-10) split them into:

- **A-class execution inputs**: `messages.content`/`tool_calls`,
  `message.created`, artifact/source bytes, spill output, mailbox/steering/
  questions/memory/compaction summaries. The persisted row is what the provider,
  retrieval, or resume reads. Redacting it changes runtime behavior or corrupts
  user data.
- **B-class duplicate/audit copies**: `run_tool_calls.result_json`/`error`,
  effect `note`/`external_id`, and some event copies. Execution does not read
  these back except as resume substitution/audit.

This ADR closes the safe duplicate-copy slice. It does not claim the A-class
gap is solved.

## Decision

- Redact the journal tool result (`bounded_tool_result`) and journal error text
  with the deterministic persistence redactor before
  `record_run_step_completed_with_effect`. The provider/tool message row keeps
  the real output; the journal copy is for resume substitution and audit.
- Redact `EffectReceipt.external_id` and `EffectEvidence.note` on begin, settle,
  and settled-record writes. Targets, request hashes, response hashes, and
  state stay intact.
- This uses the existing pattern/key redactor. It is not an entropy classifier,
  not a secret guarantee, and not a rewrite of historical rows.
- Workspace file contents, artifact bytes, source chunks, and A-class execution
  inputs are explicitly **not** redacted. Redacting them would corrupt user
  data or change the model's context.
- Bundles, event mirrors, and backups inherit A-class content; docs must keep
  saying that. No cryptographic erasure or WAL/free-page wipe is introduced.

## Limits

- A secret echoed into an A-class surface can still persist; the S0 item stays
  open until the A/B split is acknowledged and a read-only exposure audit is
  added.
- The redactor matches key names and known credential shapes; novel formats can
  pass.
- Historical rows, exported bundles, and existing backups are not rewritten.
- `artifact.published` event content and `agent.message` event text remain
  candidates for a later slice, after drift/citation behavior is verified.
- The journal copy is redacted but not content-addressed for replay comparison;
  resume substitution still returns the redacted duplicate. Execution already
  consumed the real message row.

## Verification

- Journal test: a secret-shaped tool failure is redacted while
  `is_error`/`error_code` survive.
- Effect test: `external_id` and `note` are redacted while the target label and
  request hash survive.
- Existing run-journal resume/repair and effect tests still pass; full
  workspace counts are recorded after the batch.
