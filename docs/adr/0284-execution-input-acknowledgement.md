# ADR-0284: Execution-input acknowledgement and secret-exposure audit

- Status: Accepted
- Date: 2026-12-10
- Completes: ADR-0283 (duplicate-copy redaction)

## Context

ADR-0283 closed the safe duplicate-copy slice but left the V1 S0 question:
A-class execution inputs (messages, tool calls, artifact/source bytes, spill
output, mailbox/steering/questions/memory/compaction summaries) persist raw
because the provider, retrieval, or resume path reads them. Redacting them would
change runtime behavior or corrupt user data.

The honest V1 closure is therefore: filter duplicate copies, make the remaining
surfaces explicit, give the operator a read-only detector, and record the
project acknowledgement. It is not a claim that secrets cannot persist, that
the database is encrypted, or that historical rows/bundles/backups are clean.

## Decision

- Add `ProjectRunPolicy.acknowledge_execution_inputs` (default `false`). It is a
  project-scoped, persisted acknowledgement that A-class execution inputs remain
  raw by design. It is available through
  `project-run-policy-set --acknowledge-execution-inputs` and the Manage Dash
  Project RunPolicy sheet.
- Add read-only `session.secret_exposure` / `vp secret-exposure`. It scans a
  bounded window of messages, events, and effect receipts with the existing
  deterministic pattern/key redactor and reports only surface, row id, field,
  coarse match kind, and counts. It never returns the matched value, appends no
  event, mutates no row, and is allowed in daemon safe mode.
- Caps: 1–5,000 messages and events per scan, 200 returned entries, default
  1,000. A truncated scan says so.
- Keep workspace file contents, artifact/source bytes, spill output, and
  historical rows/bundles/backups outside the redactor. They are user data or
  execution inputs; scanning/rewriting them is either corrupting or expensive.
  The acknowledgement covers their persistence, not their secrecy.
- The audit is pattern-only. It is not an entropy classifier, a secret
  guarantee, or a cryptographic erasure mechanism.

## V1 interpretation

This closes SEC-PERSIST **for the V1 personal-coding scope** only in the
following sense:

1. Duplicate audit copies are redacted at write (ADR-0283).
2. A-class surfaces are enumerated and acknowledged per project.
3. A read-only operator detector reports credential-shaped content without
   exposing it.
4. Docs and the UI state the non-goals (no DB encryption, no historical scrub,
   no bundle/backup sanitization, no artifact/source byte redaction).

It does **not** claim that a secret echoed into an A-class surface cannot
persist. If the owner wants at-rest encryption or historical scrubbing, that is
a separate future program.

## Limits

- The audit scans messages/events/effects, not artifact/source bytes or spill
  bodies; their exposure is covered by the acknowledgement and non-goal list.
- Matching is key/pattern based; novel credential formats can pass.
- The acknowledgement is a project policy field, not a signed waiver or
  per-secret classification.
- Historical rows, bundles, mirrors, and backups are not rewritten.
- `secret_exposure` is evidence only; it cannot approve, merge, redact, erase,
  or change a policy.

## Verification

- Engine tests: a seeded message/event secret is reported with surface/field
  metadata, the serialized result does not echo the secret, and the audit
  appends no events.
- Project policy tests: acknowledgement defaults false, round-trips, and is
  reported by the audit.
- Daemon test: route works, safe-mode allowlist includes it, and no event is
  appended.
- CLI/Swift tests: command parse/render, policy decode/encode, and toggle.
- Full workspace/Swift counts are recorded in the next preflight.
