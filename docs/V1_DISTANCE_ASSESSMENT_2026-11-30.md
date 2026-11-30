# V1 distance assessment (2026-11-30)

- Repository: `/Users/apple/orca/workspaces/VerlinPark/m3-round`
- HEAD: `0acaa47a135ca4cd58f2794be50b3705a58f461c` (2026-11-30 23:14 +0800)
- Review mode: read-only; no provider calls, installs, or root operations.
- Scope note: the owner has clarified that **CUSTOS is part of V1 delivery**.
  It is therefore not treated as a post-V1 side project.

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
| CUSTOS Advanced | SELFTEST + L2a RPR-01 + L3a CTN-01/02, VM only | **Partial** | rest of L2/L3/L4, safe mode, root vault/anchor, quorum verification, primary install |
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

### If V1 means Observer + Advanced preview

This is the shorter path, but still a V1 gate:

1. Install/verify the four-role user LaunchAgent ring on the owner's primary
   machine (no sudo), query status/health/charter/ping, generate and inspect a
   diagnostics ZIP, init/verify the vault, and deliver one sealed notice at an
   agent turn boundary.
2. Add CUSTOS to README/INSTALL and the V1 plan/DoD; explicitly label
   Advanced as preview and record L2–L4 as V1 non-goals.
3. Rebuild the root tar and DMG at the V1 tag; re-record checksums.
4. Keep the Observer acknowledgement gate for unattended/high-value work.

The current L2a evidence is a daemon action on a **draft** session that failed
to start (no provider configured), not a live agent run. L3a is stronger
(fake provider, live sessions, pause/preempt). Both are disposable VM drills.

### If V1 means full CUSTOS Advanced

Not close. Only `RPR-01`, `CTN-01`, and `CTN-02` are executable. The remaining
L2 repairs, process stop, GUI lease/input suspension, quarantine, dispatch
freeze, safe mode, L4 restart/restore, root-owned vault/anchor, daemon-side
marker/quorum verification, replayable receipts, GC, and action fault injection
are absent. This is a new CUSTOS implementation phase, not a release task.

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
  in the base. Rename one "Advanced" concept before freezing the DoD.

## Recommended sequence

Stop adding features. Pick one V1 scope, then close evidence in this order:

1. Amend the V1 plan/DoD to name CUSTOS and state whether Advanced is V1 or
   preview/non-goal.
2. Choose the real target project; write the Phase 0 profile and acceptance
   scripts; record three baseline tasks with latency/tokens/cost.
3. Close SEC-PERSIST and the other S0/S1 rows (or record explicit owner
   waivers/non-goals).
4. CUSTOS Observer primary-machine acceptance; if Advanced is V1, plan a
   separate CUSTOS phase and do not call the current slice delivered.
5. Run acceptance scenarios 1–8 on the target, then 72h soak and fault
   injection; fix findings.
6. Dogfood daily on the target for the stated period; keep the ledger current.
7. Freeze protocol/DB, refresh migration/known-limitations docs, run
   `just release-preflight` at the tag, rebuild DMG/root tar, tag and archive.

Public-release-only work (Developer ID/notarization, Sparkle, clean-Mac
stranger onboarding, broad provider matrix, signed charter/release key) is not
required for the personal V1 and should not delay it.

## Distance

- **Coding loop only**: near release candidate; remaining work is evidence,
  acceptance, soak/dogfood, S0/S1 closure, and release mechanics. Weeks, not
  days.
- **V1 including CUSTOS Observer + Advanced preview**: still weeks of evidence,
  CUSTOS primary install, doc freeze, acceptance, and dogfood. No new
  architecture phase required.
- **V1 including full CUSTOS Advanced L2–L4**: materially farther; this is a
  second implementation program (actions, safe mode, root vault/anchor,
  quorum, replayable receipts, fault injection), not a release checklist.

## Evidence sources

- `docs/V1_FINAL_PLAN.md` §2, §5–§9, §13
- `docs/V1_READINESS_LEDGER.md` live evidence, V1-D01–D12, CUSTOS sections
- `docs/CUSTOS_PLAN.md`, `docs/CUSTOS_CHARTER_V0.md`, ADR-0235/0247
- `docs/AUDIT.md`, `docs/STATUS.md`, `docs/PROGRESS.md`
- `scripts/release-preflight.sh`, `scripts/backup-restore-drill.sh`,
  `scripts/package-release.sh`
- `dist/` DMG/CUSTOS artifacts and recorded SHA-256 values
