# Regression review index — remediation rounds (2026-12-22)

Scope: committed remediation diff `a75f5bd6..f38902b9` (ADRs 0292–0325), reviewed by
five read-only regression auditors before round-6 fixes. Purpose: detect defects
introduced by fixes, not re-score old open audit findings.

| Report | Area | Verdict before fixes |
|---|---|---|
| [01-approvals-runtime-context.md](01-approvals-runtime-context.md) | Approvals/runtime/context/parallel | Regressions introduced |
| [02-store-persistence-backup.md](02-store-persistence-backup.md) | Store/schema/backup/replay | Conditional |
| [03-merge-verifier-process.md](03-merge-verifier-process.md) | Merge/verifier/process/shell | Not ready for closure |
| [04-custos-swift.md](04-custos-swift.md) | CUSTOS root/Presence/Swift | Needs follow-up |
| [05-providers-budget.md](05-providers-budget.md) | Providers/context/budget | Changes requested |

## HIGH findings and resolution status

| ID | Finding | Status |
|---|---|---|
| RG-A1 | Parallel shell allowed overlapping workspace mutations | Fixed — conservative read-only shell allowlist; mutating shell falls back sequential (ADR-0330) |
| RG-A2 | Supervisor denial resolution error escaped leaving pending approval | Fixed — fail-closed denial + `approval.resolution_failed` diagnostic (ADR-0330) |
| RG-A3 | Bounded compaction reload selected oldest 1,000 events | Fixed — bounded queries select newest rows then chronological order (ADR-0330) |
| RG-A4 | Parallel shell bypassed contract mutation accounting | Closed conservatively — mutable shell excluded from parallel path (ADR-0330) |
| RG-S1 | v1 restore swapped data dir before anchor restore | Fixed — anchor/log staged before swap transaction (ADR-0331) |
| RG-M1 | Stale Integrator could overwrite newer queue state | Fixed — attempt + prior-status CAS fencing + reconciliation evidence (ADR-0332) |
| RG-M2 | Crash recovery turned unverified stop into `stopped` | Fixed — marker-only disappearance becomes `unknown` (ADR-0332) |
| RG-M3 | Remote orphan sweep could delete active import before queue row | Fixed — durable expiring remote import ownership record; end-to-end paused-import test still open (ADR-0335) |
| RG-C1 | Root failure settlement ignored receipt/audit write failures | Fixed — structured error preserves reservation + evidence failures (ADR-0333) |
| RG-C2 | Swift Presence omitted `model_available`/`enrolled` fields | Fixed — fields published, unenrolled activation refused/fail-closed (ADR-0333) |
| RG-P1 | OpenAI cumulative tool argument snapshots concatenated into invalid JSON | Fixed — cumulative snapshot replacement + tests (ADR-0334) |
| RG-P2 | MCP SSE accepted unlimited empty `data:` lines | Fixed — line-count + separator-inclusive bounded buffer + tests (ADR-0334) |

## MEDIUM/LOW resolved in round 6

- RG-A5 expired-template rebuild (structural restore validation), RG-A6 parallel evaluation moved to `spawn_blocking`, RG-S2 synchronous validation ordering, RG-S3 base-commit resolution + branch base check, RG-S4 complete source manifest mutators, RG-S5 replay snapshot RAII cleanup, RG-S6 progress JSON fail-closed.
- RG-M4 ADR/implementation alignment for ProcessSupervisor claim, RG-M6 atomic durable merge-drain claims, RG-C3 owned notification scoping + interruption-ended handling, RG-C4 Presence teardown, RG-P3 manual compaction epoch telemetry, RG-P4 cache-price segmented reservations, RG-P5 bounded ACP SDK notification queue.

## Still open after round 6

- End-to-end regression tests for RG-M3 (paused import vs sweep) and RG-M6 (concurrent drainers) not yet added; core durable paths are implemented.
- RG-A7 parallel preflight/authorization parity coverage and RG-M5 cancellation join proof remain limited; RG-C3 owned-vs-unrelated AVFoundation notification tests depend on real capture/TCC plumbing.
- `vp-store` schema concurrent-open test intermittently reports `database is locked` in isolated runs; investigate before closing schema v3.
- Existing old-audit open items (live provider/72h soak/live GUI, CUSTOS root-action VM drill for new signature/receipt/challenge changes, release preflight/DMG/signing, AppModel/localization/UI automation) remain as listed in section 12 of the main audit index.

Verification after round-6 fixes: **5,481 Rust passed / 0 failed / 6 ignored**; **846 Swift passed**
(698 app + 10 browser helper + 138 computer helper); fmt, clippy `-D warnings`, SwiftFormat and xcodebuild test passed.


## Round-7 follow-up (2026-12-26)

- RG-M3/RG-M6 end-to-end regression tests added (ADR-0337); schema concurrent-open stress test added with serialized open window + 30s busy timeout.
- RG-A7 authorization parity and RG-M5 cancellation join implemented/tested (ADR-0338).
- CUSTOS live challenge RPC wiring remains open pending a trusted daemon public-key publication/verification path (root helpers and ADR-0329 remain).
- Swift RG-C3 notification seam tests / AppModel polish remain open.
