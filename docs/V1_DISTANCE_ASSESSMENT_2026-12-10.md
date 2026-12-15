# V1 distance reassessment (2026-12-10)

- Repository: `/Users/apple/orca/workspaces/VerlinPark/m3-round`
- HEAD: `2a23ce56` (2026-12-10), clean working tree, no git tags
- Review mode: read-only; no provider calls, GUI runs, installs, root
  operations, or full test-suite re-runs. Current recorded suite: **5,194 Rust
  passed / 0 failed / 6 ignored; 802 Swift (670 app + 132 helper)**.
- Supersedes the 2026-11-30 assessment as the current distance snapshot. That
  document remains useful for its detailed CUSTOS derivation but its HEAD,
  artifact, and scenario details are historical.
- Scope note: **CUSTOS Observer and CUSTOS Advanced are V1. VP Advanced is a
  future private product/fork and is not V1.** Do not shorten “CUSTOS
  Advanced” to “Advanced” in normative text.
- Target repo (owner clarification 2026-12-10): **V1 is VerlinPark itself**
  (`/Users/apple/orca/projects/VerlinPark`). There is no separate target
  project to choose; Phase 0 still needs the VerlinPark baseline, not a new
  repository. VP Advanced is a later copy of the V1 repository, not a V1
  target.

## Verdict

**The coding loop is near a private release candidate. V1 delivery is not
done.** The remaining distance is mostly evidence, safety gates, CUSTOS L4,
real-machine acceptance, soak/dogfood, and release mechanics — not another
large feature program. Do not tag V1 or call it V1-ready yet.

The strongest part is the single-project coding loop: four-tier team,
worktrees, Verifier, deterministic Integrator, budgets, approvals, recovery,
and a very large test suite. The weakest parts are the V1 Definition of Done:
the S0/S1 ledger is not empty, Phase 0/2/3/4 are not complete, CUSTOS Advanced
L4 does not exist, CUSTOS has never been installed on the primary machine, and
no acceptance scenario has run on the real VerlinPark repo with recorded V1
evidence.

## Scorecard

| Area | Current state | V1 status | Main gap |
|---|---|---|---|
| Core coding loop | Live 1-, 2-, 10-task runs; Verifier/Integrator; crash recovery | Near RC, partial acceptance | Live land on target, live rejection/fix, live conflict/retry |
| Four-tier team / profiles | Implemented and tested | Strong | Live multi-Manager work |
| Verifier / merge queue | Isolated Verifier, 10/10 live merges | Strong | Live conflict injection; operator land |
| Budgets / capacity / approvals | Implemented; R1–R4a previews | Strong but partial | Live Auto Budget multi-Worker proof; cost settlement/automatic reallocation |
| Recovery / crash | Three `kill -9`, no duplicate merges | **PASS (narrow)** | Top-level journal resume; mid-merge kill; disk/network fault injection |
| GUI | Broad native UI, manual smoke | Partial | Full acceptance scenarios 6 and 8 |
| Scale / performance | 10-task live; 100-task structural | Partial | Live 50–100 tasks, real conflict, performance budgets |
| 72h soak | Not run | **Not done** | Soak with logs/cost/recovery |
| Dogfood | Intermittent smokes | **Not done** | Continuous owner use on the target |
| CUSTOS Observer | Implemented/tested; isolated socket smoke | Partial / blocker | Primary-machine LaunchAgent install and acceptance |
| CUSTOS Advanced | L2/L3/REC-03/04 implemented and unit-tested; Presence MVP implemented (ADR-0288) | Partial / blocker | L4 REC-01/02 absent; Presence camera/TCC/lock manual smoke pending; only 3 actions VM-drilled; intelligence/bench/charter gaps |
| Docs / release | Tests green, clean tree | **Not done** | No tag; stale DMG/source archive; docs contradictory |

## What changed since 2026-11-30

54 commits landed (`0acaa47..2a23ce56`): CUSTOS receipt/key lifecycle, claim
ledger/source freshness/insight/recipes, session repro, review packet + UI,
harness profile, focus nudge, timer. They are mostly read-only, advisory, or
operational surfaces. **None adds live acceptance evidence for scenarios 1–8,
a live Auto Budget multi-Worker run, a 72h soak, a primary-machine CUSTOS
install, or a V1 tag.** The prior assessment's acceptance table remains
materially accurate.

## Open S0/S1 blockers

V1 requires S0/S1 empty and S2 items affecting VerlinPark empty
(`docs/V1_FINAL_PLAN.md:685`). Current ledger:

| Item | Sev | Status | What closes it |
|---|---|---|---|
| SEC-PERSIST | **S0** | **Closed for V1 scope (2026-12-10)** | Duplicate journal/effect copies redacted; read-only `session.secret_exposure`; project `acknowledge_execution_inputs`. A-class execution inputs and artifact/source bytes remain raw by explicit non-goal; no encryption/historical scrub/bundle sanitization. ADR-0283/0284. |
| COMPUTER-CODE | S1 | Implemented locally (2026-12-10); live/VM acceptance pending | `ProjectRunPolicy.experimental_tools` defaults off and gates `computer`/`run_script`; helper/probe is not consent. ADR-0282. |
| SHELL-TRUST | S1 | Implemented locally (2026-12-10); live/VM acceptance pending | `project.add` records hardened (default) or standard trust; invalid values fail closed. ADR-0282. |
| BUDGET-TEAMPLAN | S1 | Closed (live, 2026-12-12) | A clean live Auto Budget two-Worker rerun ended `idle`: 87 calls, 1,265,068 input / 31,260 output / 1,128,960 cache read (89.24% hit), 2/2 completed and merged, 9 done / 0 unknown effects, 6 tests, all agents idle, no pause. The earlier 3-Worker run completed 3/3 under two extensions but paused before its summary; the plan-complete finish window and verdict-summary truncation fixed both observed causes. |
| PLAN-REVISE | S1 | Implemented locally (2026-12-12) | Leader-only `revise_team_plan` appends 1–5 tasks in-run; active/completed tasks protected; normal scheduler/Verifier/Integrator gates. ADR-0285. |
| BUDGET-PARTIAL | S1 | Partial | V1-D11 stale relative to R3b/R4a but not closed; cost-weighted settlement/live proof remains. |
| EFFECT-RECOVERY | S1 | Implemented locally (2026-12-12) | `session.effects.guide`/`vp effect-guide` gives deterministic probe and evidence guidance; Leader-only `effect_guide`/`effect_reconcile` tools, with HostState approval for the decision, record an explicit reconcile without retry. ADR-0286. |
| BACKUP-CAP | S1 (test) | Implemented locally (2026-12-12) | `blob_verify_limit`/`--blob-limit` and a real two-blob cap drill prove `partial` is invalid and does not advance the anchor, then a full run verifies and advances it. ADR-0286. |
| CUSTOS Observer real-machine | S1 | Open | Install/status/diagnostics/vault/notice on the owner's machine. |
| CUSTOS Advanced L4 | V1 blocker | Missing | REC-01 daemon restart and REC-02 verified restore are `implemented: false`. |

V1-D03/D05/D06/D11/D12 remain open or partial; D01/D02/D04/D07/D08/D09/D10 are
closed (D04/D07 local projection; live GUI visual pass still pending).
closed.

## Acceptance scenarios

| # | Scenario | Status | Missing proof |
|---|---|---|---|
| 1 | Small bug fix + land | Pass (live, configured prices) | A live one-task TeamPlan with configured test role prices cost $0.14745 (61 calls; 1,014,593 input / 31,285 output / 903,936 cache read), completed and merged 1/1 with 5 done effects, then `vp land` advanced a real temp repo `main` to `6732830`; 6 unittest cases pass and the session is `landed`. Prices are configured test prices, not a vendor invoice. |
| 2 | Cross-module feature | Pass (live, 2026-12-14) | Two live Managers (Core + Integration); T1/T2 leaf modules, T3 composed service, 4/4 merged after replacing a scope-violating T4 with tests-only T5; 228 calls, 4,357,104 input / 112,929 output / 3,886,208 cache read (89.19% hit), 15 done / 0 unknown effects, 11 tests, land `602f2fc`, session `landed`. T4’s out-of-scope `app/service.py` debug edit + `out.txt` were correctly blocked; no gate was bypassed. |
| 3 | Large plan | Pass with documented limits (2026-12-15) | Live 50-task plan across five departments (5 Managers, 10-Worker batches): 50/50 merged, 223 done / 0 unknown effects, 60 unittest cases, land `a432049`, session `landed`; 1,647 calls, 28,700,018 input / 580,858 output / 23,608,704 cache read (82.26% hit), 3 pauses. The run was time-capped at 31/50, resumed to 34, then interrupted at 42/50 and resumed the last 8 to 50/50. No Git merge conflict was induced; retry was interruption/time-cap retry. |
| 4 | Long session | Pass with documented limits (2026-12-15) | 134 live calls / 3 tasks; 5 `context.compacted` events (3 `compact_failed` fallback trims, 6 prepare failures), 2 resource-governor pauses (budget cap + context hard limit), resume after raising the 24k window; stream `finish_reason=length` was kept partial and did not crash; 3/3 merged, 12 done / 0 unknown effects, 6 tests, land `a5d7803`, session `landed`. A daemon restart marked the run interrupted/failed after the plan was complete; land still succeeded. |
| 5 | Crash/restart | Pass (narrow, 2026-12-15) | Top-level journal resume; daemon restart during the long run marked it `interrupted`/`failed` with `session.run.interrupted`; the completed plan was still landable. Mid-merge kill and disk/network faults remain unproven. |
| 6 | GUI real-machine | Pass with documented GUI limits (2026-12-14) | Passed: isolated launch, GUI live session, team graph, resource-governor pause + Resume requested, blocked→completed, Verifier APPROVED, merged, diff (2 files/32 insertions), commit (`29d0b9c`), discard, land (`a414b54`), daemon kill → app auto-restarted a new daemon with updated discovery, and CLI backup/restore of the GUI data dir (2 sessions restored; restored daemon lists them). Settings shows read-only backup integrity and states backup/verify/rekey/restore are CLI operations. No visible reconnect-state capture; that is cosmetic. |
| 7 | Backup/restore | Pass with documented limits (2026-12-15) | Real Scenario 3 data dir backed up to an encrypted v2 repository (151 MB), verified with 3/3 blobs and `valid=true`, restored to a new dir with the same 1 session / 50 completed tasks / 50 merged entries / 1 project, and a daemon on the restored dir listed the landed session. v1 ZIP GUI-data restore, signed/encrypted preflight drill, and the 100k-blob partial/anchor drill also pass. This real restore is encrypted but unsigned v2; signed v3 evidence remains the preflight fixture. |
| 8 | Collab Inspector/Direct Channel | Pass with documented limits (2026-12-14) | AX-selectable graph nodes open the Worker inspector; the Direct Channel editor/Send are AX-addressable. A GUI send to a live Worker queued `PENDING` steering, then `steering.delivered` fired at the next provider boundary with the exact text. Idle agents refuse (`no live run`). Project Org shows Leader/Manager/Worker identities with `1 unread inbox` and their exact messages. A credential-like inbox payload key is rejected (`INBOX_PAYLOAD_INVALID`), and inbox bodies/payloads are bounded. Limits: inbox payload screening is key-name based, and A-class steering/inbox text is not redacted by design. |

No scenario has run on VerlinPark itself. Phase 0 was never completed; live
work used temp/isolated repos. The target is not a separate project: it is this
repository.

## Phases

| Phase | Status |
|---|---|
| 0 — VerlinPark baseline | **Not done** |
| 1 — correctness/data safety/truthfulness | Partial (S0/S1 above) |
| 2 — scale/precision/Inspector | Partial (10-task live, 100-task structural, no soak) |
| 3 — personal dogfood | **Not done** |
| 4 — freeze/tag/archive | **Not done** (no tag, stale DMG, docs drift) |

## CUSTOS

Observer is code-ready but has never been installed on the primary machine.
CUSTOS Advanced implements L2 (RPR-01–07), L3 (CTN-01–07), REC-03/04,
marker/quorum verification, vault/anchor, rotation/key history, receipts, and
SELF-04/peer restart, all test-covered. But:

- **L4 REC-01 daemon restart and REC-02 verified restore are not implemented**
  (`crates/vp-custos/src/charter.rs:189-202`, `implemented: false`).
- Only SELFTEST-01, RPR-01, and CTN-01/02 have disposable-VM drill evidence;
  L2b–L3d/REC-03/04/key-history/receipts/SELF-04/peer-restart are not VM-drilled.
- Non-baseline automatic repair, remote revocation/transparency,
  signed/anchored receipt evidence, true cryptographic erasure, and
  running-image/start-time-confirmed peer recovery remain open.
- ADR-0247's deterministic diagnosis engine (`expected_loss`, `counterfactual`,
  EWMA/CUSUM) and `custos bench` are not implemented; the current surface is
  capacity + score + probes.
- `CUSTOS_CHARTER_V0.md` is still `UNSIGNED-DRAFT`.

If the current CUSTOS design is fully in V1, these are real implementation
gates, not documentation polish. The owner must either implement them or record
an explicit V1 de-scope ADR.

## Architecture / security residuals

- Shell writes are confined; **reads, network, and daemon-mediated writes are
  not**. Defaults are `network=allow`, `restrict_home=false`,
  `read_jail=false`. A prompt-injected command classified as safe can read or
  exfiltrate un-denylisted data. V1 §6.1 requires a safe first-run posture or
  explicit trust.
- Native `computer` and `run_script` now require explicit project consent
  (ADR-0282); live/VM acceptance is still pending. They remain unsandboxed
  surfaces, not OS sandboxes.
- Verifier “read-only” means no write/edit tools; it still has `shell`,
  `run_project_task`, `process`, `local_http`, and `remote_exec`, mitigated by a
  detached clone and post-run guard. The docs should state the exact guarantee.
- Event sourcing is audit + projections, not full replay; same-host SQLite
  leases are not distributed fencing; ACP/remote agents are trusted external
  services; Code Mode is not an OS sandbox. These are documented limits and
  must remain so.
- Identity/workspace worktrees are not included in worktree retention; a busy
  component falls back to a legacy task worktree whose commit is not
  automatically part of the component workspace.

## Documentation hygiene (must-fix before V1)

Applied in this commit: STATUS counts/date, README date/index/status fixes,
CUSTOS scope banner, identity/contracted plan status, and the ARCHITECTURE
target-only banner. Remaining:

1. `docs/STATUS.md:15-17`: fixed here (ADR 0281; latest run 5,190/802).
2. `docs/README.md`: dates (2026-12-04), STATUS/V1/ledger/TOOLS_MATRIX
   annotations, ADR index stops at 0234, REVIEW_PACKET still labeled Plan, and
   CUSTOS wordmark still “未实现”.
3. `docs/CUSTOS_PLAN.md` §15.1/§17.2: says a system-wide guardian is not planned
   for V1 / V1 remains no-sudo; this contradicts `V1_FINAL_PLAN.md` and the
   current implementation. The 2026-12-10 scope banner now marks those
   sections historical; finish the rewrite or keep the banner.
4. `docs/EFFICIENCY_PLAYBOOK.md`: E1–E4 checkboxes are unchecked while the
   same document says they are complete.
5. `docs/PROJECT_SCOPED_AGENT_IDENTITIES_PLAN.md:3` and
   `docs/CONTRACTED_EXECUTION_PLAN.md:3`: fixed here (status now implemented).
6. `docs/ARCHITECTURE.md`: many stale target/current claims (roles, plan caps,
   prompt layout, artifact cap, idle timeout, PR adapters, parallel tools).
   Mark it clearly as target-only or refresh it.
7. `AGENTS.md` CUSTOS status paragraph, `CUSTOS_PLAN.md` status/counts, and
   `V1_FINAL_PLAN.md:529`: historical counts are presented near “current”;
   label them with their dates.

## Shortest credible path

1. **Phase 0**: baseline the VerlinPark repo itself; record languages/build/
   test/duration; run 3 baseline tasks on it; freeze scope and choose `v1.0.0`
   vs `v0.1.0`.
2. **Close S1**: run the COMPUTER-CODE/SHELL-TRUST live/VM acceptance, then
   BACKUP-CAP and live Auto Budget evidence already landed 2026-12-12; SEC-PERSIST
   is closed for V1 scope by ADR-0283/0284.
3. **CUSTOS**: primary-machine Observer acceptance; implement/VM-drill L4
   REC-01/02; drill the remaining L2b–L3d/REC-03/04; decide whether the
   deterministic diagnosis engine/`custos bench` are V1 or explicitly
   de-scoped.
4. **Acceptance**: run scenarios 1–8 on the target, then 72h soak and fault
   injection; fix findings.
5. **Dogfood** daily on the target; keep the ledger current.
6. **Freeze/release**: refresh docs, run `just release-preflight` at the tag,
   rebuild DMG/root evidence, tag and archive.

## Distance estimate

The V1 plan's own baseline is **12–18 focused weeks for one engineer**, or
roughly **9–14 weeks with parallel subagents**. Given how much code exists, the
residual is dominated by evidence/drills/dogfood/release rather than new
features: approximately **9–14 focused weeks** if CUSTOS deterministic
intelligence and remote proofs are explicitly de-scoped, and **12–18 weeks** if
the full current CUSTOS design and remote evidence remain in scope.

## Top blockers, in order

1. **Phase 0 VerlinPark baseline** — gates every acceptance scenario.
2. **COMPUTER-CODE + SHELL-TRUST (S1)** — implementation landed 2026-12-10;
   run the live/VM acceptance that proves default-off and hardened project-add.
3. **Operator-resume proof for a paused Auto Budget session** — the clean live
   run finished idle; the paused-path resume is unit-tested but not live-run.
   EFFECT-RECOVERY and BACKUP-CAP are implemented locally (ADR-0286).
4. **CUSTOS Observer primary-machine acceptance + CUSTOS Advanced L4
   (REC-01/02)** — Observer never installed; L4 absent; only three VM drills.
5. **Live acceptance scenarios + 72h soak + Auto Budget multi-Worker + release
   tag/artifacts** — no target-project proof, no soak, no tag, stale DMG.

## Evidence sources

- `docs/V1_FINAL_PLAN.md` §2, §5–§9, §12b, §13
- `docs/V1_READINESS_LEDGER.md` V1-D01–D12, CUSTOS sections, live-evidence tail
- `docs/V1_DISTANCE_ASSESSMENT_2026-11-30.md` (prior snapshot)
- `docs/CUSTOS_PLAN.md`, `docs/CUSTOS_CHARTER_V0.md`, ADR-0235/0247/0268/0269
- `docs/ARCHITECTURE.md`, `docs/AUDIT.md`, `docs/DECISIONS.md`, AGENTS.md
- `crates/vp-custos/src/charter.rs` (REC-01/02 `implemented: false`)
- `scripts/release-preflight.sh`, `package-release.sh`,
  `backup-restore-drill.sh`; `dist/` artifacts dated 2026-11-30
- Current recorded suite: 5,205 Rust / 0 failed / 6 ignored; 802 Swift.
