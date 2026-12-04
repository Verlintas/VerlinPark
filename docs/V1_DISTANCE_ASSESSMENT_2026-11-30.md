# V1 distance assessment (2026-11-30)

- Repository: `/Users/apple/orca/workspaces/VerlinPark/m3-round`
- HEAD: `0acaa47a135ca4cd58f2794be50b3705a58f461c` (2026-11-30 23:14 +0800)
- Review mode: read-only; no provider calls, installs, or root operations.
- Scope note: the owner has clarified that **the current CUSTOS design is V1
  scope**. The higher-level/future direction is the separate **VP Advanced**
  concept. CUSTOS is therefore not a post-V1 side project, and public-market
  validation is not a V1 requirement.
- Terminology is strict:
  - **CUSTOS Advanced** is the opt-in root guardian in this repository and is
    V1 work.
  - **VP Advanced** is the future private product/fork and is not V1.
  - Do not use "CUSTOS Guardian" as an alias in normative text; write the
    exact tier name. Do not shorten "CUSTOS Advanced" to "Advanced" where the
    other concept is in scope.

## Verdict

**Feature development is broadly enough. V1 delivery is not.**

The coding loop is a strong private release candidate: the daemon/app/CLI,
four-tier team, worktrees, Verifier, merge queue/Integrator, budgets,
approvals, recovery, and a very large test suite exist. Real DeepSeek runs
completed one-, two-, and ten-task plans, including crash recovery.

But under the project's own V1 plan:

- Phase 0 (target project/baseline), Phase 2 (scale/soak/performance), Phase 3
  (continuous dogfood), and Phase 4 (freeze/tag/archive) are **not done**.
- Only acceptance scenario 5 (crash/restart) has a narrow behavior-level pass;
  scenarios 1, 2, 3, 4, 6, 7, and 8 are **partial**.
- The S0/S1 ledger is not empty.
- CUSTOS Observer has never been installed/verified on the owner's real machine.
- CUSTOS Advanced is a VM-drilled slice, not the all-on guardian described by
  ADR-0247.

Do **not** tag V1 or call the project V1-ready yet.

## Scorecard

| Area | Current state | V1 status | Main gap |
|---|---|---|---|
| Core coding loop | Implemented; live 1/2/10-task evidence | **Near RC, partial acceptance** | live land, Verifier rejection/fix, conflict/retry, target-project evidence |
| Four-tier team / profiles | Implemented and tested | Strong | acceptance on real multi-Manager work |
| Verifier / Integrator / merge queue | Implemented; isolated Verifier; 10/10 merges | Strong | live conflict injection and operator land |
| Budgets / capacity / approvals | Implemented; many tests | Strong but partial | live Auto Budget across TeamPlan Workers; stale V1-D11 row |
| Recovery / crash | Live three `kill -9` restarts; no duplicate merges | **PASS (narrow)** | top-level run-journal resume; mid-merge kill; disk/network fault injection |
| GUI | Broad native UI; manual smoke | **Partial** | full scenario 6/8; pause/resume, diff/land, backup/restore, running-Worker send, identity inbox |
| Scale / performance | 10-task live; 100-task synthetic | **Partial** | live 50–100 tasks, one conflict, performance budgets, 10-Worker GUI |
| 72h soak | Not run | **Not done** | live soak with logs/cost/recovery |
| Dogfood | Intermittent smokes | **Not done** | continuous daily owner use on the real target |
| CUSTOS Observer | Read-only code, tests, DMG binaries | **Partial / V1 blocker** | real-machine LaunchAgent install/status/socket/diagnostics/vault/notice |
| CUSTOS Advanced | SELFTEST + full L2 + full L3 + project/daemon REC-03 safe mode + REC-04 stop-all + verified marker + independent 2-of-3 quorum + baseline vault/anchor + explicit vault repair/service restart + opt-in automatic repair + role/install-key rotation with signed key history/bounded grace/local revocation + receipt inspection/retention + hash-chained receipt mirror/tombstones/`db-rebuild` replay/backup inclusion/hash-verified bundle export-import/erase-compact + manual SELF-04 + opt-in automatic peer restart; L2b–L3d/REC-03/REC-04/marker/quorum/vault/rotation/key-history/receipts/SELF-04/peer-restart test-covered only | **Partial** | L4 restart/verified restore, automatic repair outside the baseline, signed/anchored receipt evidence and true cryptographic erasure, remote revocation/history anti-rollback, running-image/start-time-confirmed peer recovery, remaining VM drills (L2b–L3d/REC-03/REC-04/key-history/receipts/SELF-04/peer-restart), primary install |
| Release mechanics | Clean tree; tests green | **Not done** | tag, source archive, version decision, fresh preflight/DMG/root tar, doc freeze |

## Acceptance scenarios

| # | Scenario | Status | Missing |
|---|---|---|---|
| 1 | Small bug fix + land | PARTIAL | live `session.land` into target default branch; priced USD cost; one acceptance record |
| 2 | Cross-module feature | PARTIAL | multiple Managers; live Verifier rejection → fix; live land |
| 3 | Large plan | PARTIAL | live 50–100 tasks, real conflict, retry; 100-task bench is structural |
| 4 | Long session | PARTIAL | live 50+ turns, live compaction/Auto Budget/pause/provider failure |
| 5 | Crash/restart | **PASS (narrow)** | top-level journal resume, mid-merge kill; no duplicate merge entries was checked |
| 6 | GUI real-machine | PARTIAL | pause/resume, diff, commit/discard, land, restart, backup/restore in GUI |
| 7 | Backup/restore | PARTIAL | restore real data dir and verify sessions/events/approvals/artifacts; 100k-blob cap drill |
| 8 | Collab Inspector/Direct Channel | PARTIAL | GUI send to running Worker, idle identity inbox, every role, redaction/bounds/cross-session live |

No scenario has been run on a confirmed V1 target project. Phase 0 never
confirmed one; live work used isolated/temp repos and `/Users/apple/orca/projects/TEST`.

## CUSTOS

### Resolved V1 scope: the current CUSTOS design

The owner's clarification means the full currently designed CUSTOS package is
V1, not a preview-only slice:

- Observer: four-role user LaunchAgent ring, read-only socket/status/health/
  charter/ping, diagnostics, notices, vault, sealed read-only GUI, and the
  admission gate.
- CUSTOS Advanced (root): SELFTEST-01, role users/keys, 2-of-3 signed
  intents, signed marker, root audit, L2 safe repairs, L3 containment
  (process stop, GUI lease/input suspension, quarantine, dispatch freeze,
  safe mode), L4 recovery (daemon restart, verified restore, safe mode),
  signed baseline vault/anchor, independent quorum/marker verification,
  automatic vault self-heal, key rotation/revocation, replayable receipts, and
  GC/retention.
- "VP Advanced" is the future product/fork and is explicitly **not** what this
  section means. It must not be used to defer the CUSTOS design above.

### Current implementation reality

Observer code is implemented and test-covered, but has never been installed,
started, queried, or diagnostics-tested on the owner's primary machine. Its
LaunchAgent lifecycle is tested with a fake `launchctl`.

CUSTOS Advanced is a VM-drilled slice: SELFTEST-01 (97 checks), kept-installed
(82 checks), L2a `RPR-01` (applied + replay), and L3a `CTN-01`/`CTN-02`
(cooperative pause/preempt). The L2a target session was a **draft** session
whose `agent.start` failed (no provider configured), so it proves lease reclaim
and replay, not an action against a live agent. L3a used a live fake provider
and is the stronger action evidence.

The full L2 repair catalog (`RPR-01`–`RPR-07`), `CTN-01`/`CTN-02` cooperative
containment, `CTN-03`/`CTN-07` process stop + expired GUI-lease release, and
`CTN-04`/`CTN-05` persistent worktree/merge-entry quarantine, `CTN-06` project
dispatch freeze, project/daemon `REC-03` safe mode, `REC-04` cooperative
stop-all-sessions, daemon-side Advanced marker verification, independent daemon
2-of-3 quorum verification, a signed root-owned baseline vault/local generation
anchor, explicit vault repair (with opt-in fixed-service restart), opt-in
automatic vault repair, explicit role/install-key rotation with signed key
history/bounded grace/local revocation, and receipt inspection/retention, manual
SELF-04 peer-service restart, and opt-in automatic peer-role restart are now
executable (2026-12-04 update;
L2b–L3d/REC-03/REC-04/marker/quorum/vault/rotation/key-history/receipts/SELF-04/peer-restart
are test-covered but not VM-drilled). L4 daemon restart/verified restore,
automatic repair outside the CUSTOS baseline, remote revocation/transparency,
history-generation anti-rollback, signed/anchored receipt evidence and true
cryptographic erasure, health-confirmed peer recovery, and deeper daemon-side
fault injection are absent. The hash-chained receipt mirror, retention
tombstones, startup reconcile, `db-rebuild` replay, and backup inclusion are
implemented (ADR-0269). This is a CUSTOS implementation
phase, not a release checklist.

### Consequence for V1

CUSTOS is not yet V1-deliverable. If the current design is V1 (as clarified),
V1 cannot be tagged until the remaining CUSTOS L4 restart/restore actions,
automatic repair outside the baseline, running-image/start-time-confirmed peer recovery, cross-host
key overlap/remote revocation, signed/anchored receipt evidence and true
cryptographic erasure, and primary-machine acceptance are implemented and drilled. The Observer real-machine pass is the
first CUSTOS gate; the Advanced/Guardian remainder is the larger one.

## Must-close S0/S1 before V1

1. **SEC-PERSIST (S0)**: file content, agent messages, artifacts/sources, and
   journal/effect inputs are not covered by the current tool/approval redactor.
   The plan's §6.1 explicitly included file content. Close or record an explicit
   owner-signed non-goal.
2. **COMPUTER-CODE (S1)**: native `computer` and `run_script` are still
   advertised by default; make them a project-level explicit opt-in or remove
   them from default bundles.
3. **SHELL-TRUST (S1)**: non-GUI `project.add` still gets permissive shell
   defaults without a recorded trust decision.
4. **BUDGET-TEAMPLAN (S1)**: no live Auto Budget multi-Worker evidence; the
   live plans used fixed budgets.
5. **PLAN-REVISE (S1)**: only `plan_fanout` + operator RPC/CLI; no general
   in-run bounded revision.
6. **BUDGET-PARTIAL (S1)**: V1-D11 remains `PARTIAL`; the row is stale relative
   to R3b/R4a but not closed.
7. **EFFECT-RECOVERY (S1)**: V1-D03 remains `MITIGATED`; no agent/guided
   reconcile tool; expensive operator-only recovery.
8. **BACKUP-CAP (S1 test)**: the 100k-blob cap/anchor/list drill still needs a
   fixture or configurable limit.
9. **CUSTOS Observer real-machine pass (S1)** and, if in scope, the CUSTOS
   Advanced blockers.
10. **V1-D04/D05/D06/D07/D12 (S2)** and the scale/soak/performance/fault/
    baseline/Keychain/acceptance gates.

## Release mechanics

- No git tag; Cargo is `0.1.0-dev`, app is `0.1.0`; `v1.0.0` vs `v0.1.0` is
  still undecided.
- No source archive.
- The DMG (`56adbec…`) was built at `4f42740`, 11 commits before HEAD; the
  recorded full preflight is not at HEAD.
- CUSTOS root tar (`ce08fe17…`) is code-current for CUSTOS but pre-tag.
- Docs are stale/contradictory: STATUS counts/dates, AUDIT framing, DMG
  "universal" wording (Rust binaries are arm64-only), `custos bench` claimed but
  absent, CUSTOS charter status, ledger date, and the V1 plan omitting CUSTOS.
- V1 §13 says "No Advanced/VATL/Lab code"; `vp-custos-root` is CUSTOS Advanced
  in the base. The DoD must say "No VP Advanced/VATL/Lab code" and add
  CUSTOS Advanced as an explicit V1 deliverable.

## Recommended sequence

Stop adding unrelated features. Freeze the resolved V1 scope, then close evidence in this order:

1. Amend the V1 plan/DoD to name CUSTOS and the full current design as V1;
   keep "CUSTOS Advanced" and "VP Advanced" strictly separate; remove public
   market/release gates from the personal V1 critical path.
2. Choose the real target project; write the Phase 0 profile and acceptance
   scripts; record three baseline tasks with latency/tokens/cost.
3. Close SEC-PERSIST and the other S0/S1 rows (or record explicit owner
   waivers/non-goals).
4. CUSTOS Observer primary-machine acceptance. Then implement the remaining
   CUSTOS design as its own phase: L4 daemon restart/verified restore,
   automatic repair outside the baseline, running-image/start-time-confirmed peer recovery,
   remote revocation/transparency and history-generation anti-rollback,
   signed/anchored receipt evidence, secure erase, and deeper daemon-side
   fault injection. Do not call the current slice delivered.
5. Run acceptance scenarios 1–8 on the target, then 72h soak and fault
   injection; fix findings.
6. Dogfood daily on the target for the stated period; keep the ledger current.
7. Freeze protocol/DB, refresh migration/known-limitations docs, run
   `just release-preflight` at the tag, rebuild DMG/root tar, tag and archive.

Public-release-only work (Developer ID/notarization, Sparkle, clean-Mac
stranger onboarding, broad provider matrix, signed charter/release key) is not
required for the personal V1 and should not delay it.

## Distance

- **Coding loop**: near private release candidate; remaining work is evidence,
  acceptance, soak/dogfood, S0/S1 closure, and release mechanics. Weeks, not
  days.
- **CUSTOS Observer**: code-ready, but needs a real-machine install/status/
  diagnostics/vault/notice pass and documentation. Weeks of evidence, not a
  new architecture phase.
- **Full CUSTOS design (V1 scope)**: materially farther. The remaining L4
  restart/restore actions, default-on/non-baseline automatic repair, remote
  revocation/transparency and history anti-rollback, signed/anchored receipt
  evidence, secure erase, remaining VM drills, and broader daemon-side action
  fault injection are a
  second implementation program. Explicit repair, opt-in automatic repair,
  role/install-key rotation with bounded local grace/revocation, receipt
  retention, and the L2/L3 actions are implemented. Do not call V1 close until
  the remaining program is planned and executed.
- **Public/market release**: not a V1 gate. Developer ID/notarization,
  Sparkle, stranger onboarding, market testing, and public distribution can be
  deferred without blocking the owner's V1.

## Evidence sources

- `docs/V1_FINAL_PLAN.md` §2, §5–§9, §13
- `docs/V1_READINESS_LEDGER.md` live evidence, V1-D01–D12, CUSTOS sections
- `docs/CUSTOS_PLAN.md`, `docs/CUSTOS_CHARTER_V0.md`, ADR-0235/0247
- `docs/AUDIT.md`, `docs/STATUS.md`, `docs/PROGRESS.md`
- `scripts/release-preflight.sh`, `scripts/backup-restore-drill.sh`,
  `scripts/package-release.sh`
- `dist/` DMG/CUSTOS artifacts and recorded SHA-256 values
