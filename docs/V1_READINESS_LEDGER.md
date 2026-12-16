# VerlinPark V1 readiness ledger

## CUSTOS L2/L3 daemon-bridge VM drill (2026-12-16)

Disposable `tart` macOS Sequoia VM: SELFTEST-01 82 checks, Advanced daemon, a
local stub OpenAI-compatible provider, and a real idle session/project. Root
2-of-3 (core+warden) intents were applied through the install-key attestation to
`custos.action.apply`, with these receipts:

- `RPR-04` applied / `projections_consistent`
- `RPR-06` applied / `scratch_cleaned`
- `CTN-04` applied / `worktree_quarantined`
- `CTN-06` applied / `project_dispatch_frozen`
- `REC-03` (project) applied / `project_safe_mode`
- `REC-03` (daemon) applied / `daemon_safe_mode`
- `REC-04` requested / `sessions_stop_requested`

This validates the root→daemon bridge and daemon-side verification for L2/L3 and
recovery classes with real state. Not VM-drilled in this round: `RPR-01/02/03/05/07`
and `CTN-01/02/03/05/07`, which need seeded expired leases, plan-task claims,
interrupted runs, supervised processes, merge entries, or GUI leases; those remain
engine-tested.


## CUSTOS REC-01 VM drill (2026-12-16)

- Disposable `tart` macOS Sequoia VM; ring installed via
  `scripts/custos-advanced-selftest.sh --skip-build --keep-installed` (82 checks).
- User LaunchAgent `com.verlinpark.daemon` installed for uid 501; a 2-of-3
  (core+warden) REC-01 intent applied as root reported
  `daemon_restart_requested`, receipt + audit seq 3, and the daemon pid changed
  1746 -> 1797 with `state = running`.
- The drill found and fixed four defects the fake-runner test missed: root install
  uid vs daemon owner uid, `--daemon-uid` parsed after leftover rejection,
  `launchctl asuser ... kickstart` treating `kickstart` as an executable, and a
  redundant `--daemon-uid` parse consuming the flag to 0.
- REC-02 verified restore remains unimplemented and VM-gated.


## Release preflight (full) — 2026-12-16

`scripts/release-preflight.sh full` passed on a clean tree (development version
0.1.0-dev, marketing 0.1.0; explicitly not a signed/notarized release):

- `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` pass.
- Rust workspace: 5,212 passed / 0 failed / 6 ignored.
- `swiftformat --lint` and `xcodebuild test` (805 passed).
- Backup/restore drill: v1 ZIP + signed encrypted repository (no live provider).
- `vp bench scale` PASS (100 tasks / 10-worker cap, 17/17 checks), `vp bench fault`
  PASS (5/5 cases, 27/27 checks), `vp bench prompt-audit` PASS.
- Release binaries built: verlinpadd, vp, custosd, custos, vp-remote-agent.

This does not claim Developer ID signing/notarization, a DMG, a V1 tag, the 72h
soak, or the live GUI acceptance.


## CUSTOS Presence real face embedding (2026-12-16)

- Replaced the generic image descriptor with a real local ArcFace-R100 CoreML
  embedding (512-D) via `VNCoreMLRequest`; model fetched by
  `scripts/fetch-face-model.sh` (hf-mirror). Missing model disables face
  recognition; Touch ID still unlocks.
- Incident capture takes every unknown face (up to four), per-face auto-contrast,
  four-level red/black at 128x128, shown side by side; the owner is not captured
  when a stranger triggers the lock.
- Still RGB-only: a video/deepfake can defeat liveness; Touch ID is the security
  gate.


## CUSTOS Presence hardening (2026-12-16)

- The lock overlay is now pure AppKit (no SwiftUI `NSHostingView`); the SwiftUI
  overlay crashed the main view graph on lock.
- `PresenceInputShield` swallows the private DockSwipe gesture events (29/30,
  field 110 == 23) plus app-switch/Mission Control chords and horizontal
  scroll while locked, with a watchdog re-enable. Requires Accessibility.
- Unlock uses the embedded `LAAuthenticationView`
  (`.deviceOwnerAuthenticationWithBiometrics`), so no system Touch ID/password
  alert is raised. The bottom UNLOCK button is gone; click re-arms.
- Camera preset raised to `.high`. Verified: swipe blocked and embedded Touch ID
  unlock works on this machine (owner-confirmed).
- Not a security boundary; system lock/power button/privileged attacker remain.


- Status: Active
- Date: 2026-12-10
- Owner: Verlintas
- Scope: single-project coding V1
- Plan: [V1_FINAL_PLAN.md](V1_FINAL_PLAN.md)

This ledger is the current defect and evidence index for V1. Every new finding
from real use, review, or a failed run enters here before it is fixed or
explicitly classified as a non-goal. A closed row needs a regression test or a
reproducible check; live evidence is labelled with the exact run, not with a
claim that a test did not make.

The carried must-fix list in [V1_FINAL_PLAN.md](V1_FINAL_PLAN.md) §6 remains
authoritative for items discovered before the live round. Those rows are not
silently re-marked here without a new audit; they are tracked as `OPEN (carried)`
until their own evidence closes them.

## Live round evidence (2026-12-10)

Real provider: `deepseek-v4.1-flash-1017` (single model) at
`https://www.zhongkeyunx.com/v1` via an environment-only key. The key is stored
outside the repository in a 0600 file for explicit test runs; it was not written
to the repository, events, logs, UI, or this document. The data directory and
repository were temporary test fixtures, not the owner's live daemon data.

| Run | Result |
|---|---|
| Provider stream | 27 chunks; 65 input / 233 output; completion contained `DONE` |
| Tool-calling probe | `tool_calling=true`, tool `probe_echo`, latency 2,618 ms |
| Cache bench (4 turns, small prefix) | 19,298 input / 14,208 cache read / 5,090 miss; 73.62% hit; p50 96.79% / p95 98.63%; $0.002029. Scenario is explicitly unrealistic/small-prefix and does **not** claim the 99.5% long-prefix acceptance target. |
| Full Leader E2E | 6 provider calls; 83,025 input / 1,683 output / 68,224 cache read; 82.17% hit; session ended `idle`; exact `write_file` content passed; no key persisted |
| Post-S1-gates live smoke | 3 provider calls; 39,076 input / 283 output / 0 cache read; session ended `idle`; exact `write_file` content passed with the default hardened project policy; native `computer`/`run_script` remained opted out. Cache hit was 0 because the provider missed; no cache-quality claim. |
| Two-task TeamPlan live smoke (2026-12-10/11) | 110 provider calls; 1,870,560 input / 48,224 output / 1,721,216 cache read; 92.02% hit; 2/2 tasks completed; 2/2 merge entries `merged` with `diff check passed`; 8 done effects, 0 unknown; 11 unittest cases pass; both Worker/Verifier rows returned `idle`; `agent.updated` shows 2 `verifying` and 2 `merging` transitions. This validates the D04/D07 status projection and the default hardened project policy in a two-task Worker/Verifier/Integrator run. |

The smoke script now acknowledges CUSTOS Observer for its temporary project
only, because unattended approvals are gated by the CUSTOS policy. No CUSTOS
install, root action, VM drill, or primary-machine operation was performed.

This is a baseline provider/tool-loop run, not the Phase 2 multi-Worker/Auto
Budget, 50–100-task, conflict/retry, 72h soak, or acceptance-scenario evidence.

## V1 S1 safety gates (2026-12-10)

- **COMPUTER-CODE**: `ProjectRunPolicy.experimental_tools` defaults off and
  gates `computer` (helper + consent) and `run_script` (consent) through
  `ToolCapability::ExperimentalTools` in every budget mode. A helper/probe is
  not consent. CLI and Manage Dash expose the toggle. Implementation and
  local tests are recorded below; live/VM acceptance is still pending.
- **SHELL-TRUST**: `project.add` now records `shell_trust`; omitted trust
  defaults to hardened (`network=deny`, `restrict_home`, `read_jail`),
  `standard` is explicit, unknown values fail closed with
  `SHELL_TRUST_INVALID`, and a failed policy write removes the new project
  row. `vp project-add` defaults hardened and supports `--standard-shell`.
- Evidence: **5,188 Rust passed / 0 failed / 6 ignored**; Swift **802 passed
  (670 app + 132 helper)**. This closes the implementation gap, not a
  live/VM acceptance run; VR-03/REC-03 continue to apply. ADR-0282.

## CUSTOS Presence MVP (2026-12-15)

- ADR-0288 adds a CUSTOS Advanced Presence module: local front-camera face
  detection, owner feature print in Keychain, lock on any unknown face after
  ~1 second, no face unlock, black/red per-screen overlay, memory-only
  pixelated incident crop, Touch ID/password pause/disable/unlock, and a
  Custos menu-bar surface and a separate CUSTOS Presence setup window (opened
  from the Custos menu; not part of the sealed instrument).
- The Custos window was redesigned as a hard console (pure-black grid, sharp
  panels, red hazard bands, bracket HUD, read-only telemetry); only the
  wordmark is ASCII.
- Presence writes a 0600 `run/presence.json` heartbeat (5s) and the `computer`
  tool enforces `PRESENCE_LOCKED` for non-window-scoped actions: window
  snapshots/screenshots/input with `window_id`/`ref` are allowed, while
  full-screen shots, global points, focus/launch/quit, and desktop enumeration
  are denied. An end-to-end unit test exercises the denial before helper spawn
  and the allowed locked window snapshot.
- Manual macOS smoke is pending for camera TCC, owner enrollment, real
  authorized/unknown faces, lock coverage, unlock, and camera contention.
  CUSTOS Advanced L4 REC-01/REC-02 are implemented and VM-drilled; this
  MVP does not de-scope it.
- Swift tests: 805 passed. Rust remains 5,205 passed.

## Real-data v2 repository restore (2026-12-15)

- Backed up the Scenario 3 data dir to an encrypted v2 repository
  (`151,387,916` bytes, 3 blobs, 1 session). `vp backup-verify` reported
  `valid=true`, `blob_verification=full`, 3/3 blobs verified, generation 1;
  authenticity was `unsigned` (encrypted, not signed).
- Restored snapshot `01a27872-5751-7170-9154-3f093506000e` to a new data dir;
  the restored DB had the same 1 session, 50 completed tasks, 50 merged queue
  entries, and 1 project. A daemon started on the restored dir listed the
  `landed` session.
- Scenario 7 is pass with documented limits: this real restore is unsigned v2;
  signed/encrypted v3 evidence remains the preflight fixture, and the
  100k-blob partial/anchor drill is ADR-0286.

## Live 50-task Scenario 3 (2026-12-15)

- Five departments (Core1–Core5), five Managers, ten-Worker batches, 50
  independent file+test tasks. The first Leader plan had only 10 tasks; an
  operator revision replaced it with the 50-task plan.
- The run was time-capped at 31/50 merged, top-up/resumed to 34, then
  interrupted at 42/50; retrying the last 8 tasks reached 50/50 merged.
- Final: 50/50 merged, 223 `done` effects / 0 `unknown`, 60 unittest cases,
  land `a432049`, session `landed`; 1,647 calls, 28,700,018 input / 580,858
  output / 23,608,704 cache read (82.26% hit), 3 pauses, 0 auto-extensions.
- This closes Scenario 3 scale/retry with a limit: retries were
  interruption/time-cap retries, not a forced Git merge conflict.

## 1M-context live run (2026-12-15)

- Per operator instruction, the test context window is now 1,000,000. A 3-task
  live run completed 3/3 with 107 calls, 1,694,390 input / 49,767 output /
  1,412,480 cache read (83.36% hit), no compactions and no pauses; 3/3 merged,
  land `a92aa75`, 9 tests.
- Per-role hits: Leader 89.95%, Labour 85.97%, Verifier 81.66%, Worker 77.28%.
  Provider cache misses, not compaction alone, dominate: 24k/5-compaction was
  81.69%, 32k/0-compaction 88.05%, and 1M/0-compaction 83.36%. Do not infer a
  monotonic context→hit relationship or a universal high-hit guarantee.

## Cache-hit analysis for the long session (2026-12-15)

- 81.69% overall (`1,749,120 / 2,141,198` input tokens) is not a single
  regression. Per role: verifier 90.86%, labour 81.74%, worker 75.53%, Leader
  54.07%, compaction summarizer 22.84%.
- Miss reasons: `provider_cache_miss` 294,846 tokens (85 calls),
  `compaction_reset` 71,400 (5 resets), `tail_delta` 23,237, first call 10,546.
  Four role epochs; tool schemas were stable.
- The Leader is idle while Workers verify, so its 5m cache TTL expires between
  calls. A 1h TTL A/B on a shorter 2-task run raised Leader from 54.07% to
  82.92%, but the overall run was 77.55% because first-call/compaction resets
  are amortized over fewer calls (61 vs 134). TTL 1h is recommended for long
  sessions but is not a universal guarantee.
- Compaction resets remain a real cache cost; no claim that 99% is reachable on
  a 24k-window run with five compactions.

## Live long-session Scenario 4 (2026-12-15)

- 3-task live plan with a 24k context window and Auto Budget: 134 provider
  calls, 2,141,198 input / 57,090 output / 1,749,120 cache read (81.69% hit).
- Compaction ran 5 times (`context.compacted`; 3 `compact_failed` fell back to
  rolling trim, 6 prepare failures). The summarizer stream hit
  `finish_reason=length`; partial output was kept and the run did not crash.
- Two resource-governor pauses: budget cap and context `hard_limit` (24k minus
  output reserve). Raising the session/window and resuming completed all 3
  tasks; 3/3 merged, 12 done / 0 unknown effects, 6 tests, land `a5d7803`,
  session `landed`.
- A daemon restart during the run emitted `session.run.interrupted` and marked
  the run failed after the plan was complete; the completed plan was still
  landable. This adds narrow Scenario 5 crash/restart evidence but is not a
  clean resume of the in-flight provider turn.

## Live two-Manager cross-module Scenario 2 (2026-12-14)

- Two live Managers (Core and Integration) ran four tasks: T1
  `app/core_math.py`, T2 `app/core_strings.py`, T3 composed `app/service.py`,
  and T4 `tests/test_service.py`.
- T1-T3 merged. T4's Worker committed only the tests but left an out-of-scope
  debug edit (`app/service.py` appending `"X"`) and `out.txt` uncommitted; the
  integration scope guard correctly rejected it. No merge or gate was bypassed.
- Operator plan revision 1 replaced failed T4 with tests-only T5; T5 passed,
  verified, and merged. 4/4 tasks merged, 15 `done` effects / 0 `unknown`,
  11 unittest cases pass.
- 228 provider calls; 4,357,104 input / 112,929 output / 3,886,208 cache read
  (89.19% hit). `vp land` advanced `main` to `602f2fc`; session `landed`.
- This closes acceptance Scenario 2's multi-Manager cross-module + live land
  path, with the scope-violation/revision behavior recorded rather than hidden.

## GUI idle identity inbox and bounds (2026-12-14)

- Created a Leader identity plus an approved Manager under it and a Worker
  under the Manager through the CLI, sent one inbox message to each, and
  refreshed the GUI Project Org.
- The chart showed `Acceptance Leader`, `Core Manager`, and `Core Worker`, each
  with `1 unread inbox`, and the Project inbox listed the exact `[message]`,
  `[handoff]`, and `[task]` bodies.
- Bounds: an inbox payload with `api_key` was rejected with
  `INBOX_PAYLOAD_INVALID` and "use Keychain for secrets"; the guard is key-name
  based, not a secret classifier. A-class steering/inbox text remains raw by
  design (no redaction).
- Scenario 8 is pass with documented limits.

## GUI Collab direct-channel accessibility (2026-12-14)

- Collab graph nodes are now accessibility elements with stable ids
  (`collab-node-<agent>`), labels (`worker Core · ...`), and an Inspect action.
  Selecting a running Worker via AX opened the Agent inspector.
- The inspector showed `DIRECT CHANNEL`, `Active run · this is queued as
  steering and delivered before the Agent's next provider request`,
  `0/4000`, and a `发送` button; an idle Worker correctly showed `no live run`
  and refused the message.
- Added `accessibilityLabel`/`accessibilityIdentifier` to the Direct Channel
  editor and Send button (`collab-direct-message` / `collab-direct-send`).
  A GUI send to a live Worker set 54 characters, queued `PENDING`, and the
  daemon emitted `steering.created` then `steering.delivered` at the Worker's
  next provider boundary with the exact body. Idle agents still refuse with
  `no live run`.
- Scenario 8 remains partial: idle identity inbox (requires an assigned project
  identity) and redaction/bounds proof.

## GUI segmented-control accessibility gap (2026-12-13)

- The Studio `Collab/Preview` and `PreviewMode` custom segmented controls render
  icon/title buttons without an accessibility label in the AX tree. Automation
  can see the buttons but not which one is `Changes`, `Files`, or `Preview`, so
  GUI diff/land automation cannot target them reliably.
- Added `accessibilityLabel`/`accessibilityIdentifier` to every `VPSegment`
  button and rebuilt the Debug app. The native AX API exposes the labels and ids
  (`vp-segment-Collab/Preview/Showcase/变更/文件/Sources/计划`), but the Orca
  `treeText` renderer omits them; automation must query AX descriptions/ids
  directly.
- Using AX identifiers, the GUI switched to Preview → Changes, showed the
  2-file/32-insertion diff, pressed `落地`, confirmed `Land into main`, and the
  temp repo `main` advanced to `a414b54`; session is `landed`.
- Killing the daemon caused the app to spawn a new daemon (new pid/discovery)
  without operator action; this is partial GUI restart evidence.
- GUI commit/discard also pass: with an uncommitted fixture, Changes showed
  Commit (`提交`) and Discard (`删除`); Commit opened `Commit worktree`, applied
  `29d0b9c`, and left the worktree clean. A second untracked fixture plus the
  Discard confirmation removed it and left the worktree clean again.
- Note: macOS AX `AXPress` may return `-25205` after the action already fired;
  verify by the resulting repo/session state, not only the press return code.
- Backup/restore: `vp backup` on the GUI data dir wrote a v1 ZIP (2 sessions),
  `vp restore` recreated the data dir, the restored DB had the same 2 sessions
  (landed + failed) and 1 project, and a daemon started on the restored dir
  listed both. GUI Settings shows read-only backup integrity, "no signing key",
  "no verified anchor", and explicitly states backup signing/verification/
  rekey/restore are CLI operations. A visible reconnect-state capture is still
  missing but cosmetic; Scenario 6 is now pass with documented GUI limits.

## GUI real-machine acceptance pass (2026-12-13)

- Launched the built Debug app against an isolated `VERLINPARK_DATA_DIR` and
  pre-created project; the existing owner app instance was left untouched.
- Used the GUI composer to start a live one-task TeamPlan. The Stage showed the
  live team graph (Leader/Manager/Worker/Labour/Verifier), running status, task
  progress, token/context cards, and the Verifier's `APPROVED` result.
- The run hit the resource governor's `completion_reserve_tokens` pause; the
  GUI displayed `PAUSED BY RESOURCE GOVERNOR`, the completion-reserve reason,
  and accepted `Resume requested`. After an operator top-up/retry/resume, the
  task completed and merged 1/1 (5 done effects, no unknown).
- This is partial Scenario 6/8 evidence: GUI session creation, live run, team
  graph, pause banner/resume request, blocked→completed transition, Verifier
  approval, and merged state. GUI diff selection, commit/discard dialogs, land,
  daemon restart, backup/restore, and direct Worker/inbox messaging remain
  unverified.

## Live priced one-task TeamPlan + land (2026-12-13)

- Configured test role prices through `agent.configure`
  ($0.50/M input, $1.50/M output, $0.05/M cache read, $0.50/M cache write)
  and ran a live one-task TeamPlan on a temp repo.
- Result: 61 provider calls; 1,014,593 input / 31,285 output / 903,936 cache
  read; `cost_spent_usd = 0.1474528`; T1 completed and merged 1/1; 5 `done`
  effects, 0 `unknown`; 6 unittest cases pass.
- `vp land` advanced the temp repo `main` to `6732830`; the session is `landed`
  and the repo is clean with `app/math_utils.py` and
  `tests/test_math_utils.py`.
- This closes acceptance scenario 1's live priced-cost + land evidence.
  The prices are configured test prices, not a provider invoice.

## Live session.land after the clean Auto run (2026-12-13)

- Restarted the daemon on the retained clean two-Worker data directory, removed
  only generated `__pycache__` from the session worktree, and ran
  `vp land` on the idle session.
- Result: `landed into the project default branch`; target `main` advanced to
  `408e3aa` (`land verlinpark/...`), the temp repo has `app/calc.py`,
  `app/greet.py`, `tests/test_calc.py`, `tests/test_greet.py`, `git status` is
  clean, and `python3 -m unittest discover -s tests -v` passes 6/6.
- Session status is `landed`. This is live `session.land` evidence for
  acceptance scenario 1; priced cost still requires configured role prices.

## Live Auto Budget three-Worker run (2026-12-12)

- Live `deepseek-v4.1-flash-1017` three-task TeamPlan under Auto Budget:
  3 Workers started concurrently, 2 automatic budget extensions, effective
  token budget 3,814,699, 181 provider calls, 2,985,324 input / 86,570 output /
  2,758,784 cache read (92.41% hit).
- 3/3 plan tasks completed, 3/3 merge entries `merged`, 13 `done` effects and
  0 `unknown`, 16 unittest cases pass. No hard-cap or completion-reserve stop.
- After all tasks merged, the no-progress policy paused the Leader at turn 11
  (`turns_without_progress = 6`) before its final summary, so the session ended
  `paused`, not `idle`. This is the intended read-only no-progress guard, not a
  task failure, but it is not a clean Auto Budget completion flow.
- A plan Worker pause now marks the acting agent row `paused`, and a successful
  resume returns it to `running`; tests assert the Leader row is `paused` at a
  no-progress pause and `idle` after operator top-up/resume. The live run
  predates this projection fix.
- A completed stored plan (all tasks `completed`/`skipped`) now gives a
  top-level Leader a bounded 3-turn finish window before the normal
  no-progress pause. The live run predates this grace, so a clean live
  idle/summary rerun is still required.
- `scripts/live-team-smoke.sh` now supports `SMOKE_AUTO=1`, `SMOKE_TASKS=3`,
  and treats `paused` as a stop state so the task/queue assertions still run.
- Clean Auto Budget rerun (2026-12-12): 2 Workers, 87 calls, 1,265,068 input /
  31,260 output / 1,128,960 cache read (89.24% hit), 2/2 completed, 2/2 merged,
  9 `done` effects / 0 `unknown`, 6 unittest cases, all agents `idle`, session
  `idle`, no `session.auto_paused`. This closes BUDGET-TEAMPLAN's clean-finish
  evidence.
- Live defect found in the first Auto rerun: a Verifier produced valid-looking
  `submit_verdict` summaries of 3,389/2,449/2,113 chars and the 2,000-char bound
  rejected all three, failing T1 after a retry loop. A non-empty long summary is
  now truncated to 2,000 chars instead of rejected; the schema advertises the
  bound. The clean rerun proves the fix. Missing/empty summaries still fail.

## Full release preflight after the cap sweep (2026-12-13)

- `./scripts/release-preflight.sh full` passed on `3ae82cca`: fmt, clippy,
  backup drill, scale/fault/prompt bench, Xcode tests, release binaries.
- Caught and fixed an `items_after_test_module` clippy failure in
  `engine/effects.rs`; behavior unchanged.

## Capability-first authoritative text bounds (2026-12-12)

- Live Verifier failure: three valid `submit_verdict` summaries of 3,389/2,449/
  2,113 chars were rejected by a 2,000-char schema bound before dispatch; the
  retry loop failed T1. The same class existed for `write_file` (48 KiB), plan
  acceptance (300 chars), coordination (2,000), delegation (4,000 bytes with a
  silent instruction drop), scoped memory (2,000), mailbox (20,000 bytes),
  structured tool output (32 KiB), and pre-spill HTTP/Git/integration output.
- Fixed with one pathological guard: 1,000,000 chars / 8 MiB. Below it, text is
  preserved; above it, an explicit error names the guard. Verifier summaries
  are preserved in full (50,000 tested). Task Inbox now carries the complete
  instructions into plan acceptance and the session goal; `run_project_task`
  returns its spill `output_ref`.
- Downstream alignment: artifacts 8 MiB, Task Inbox instructions 1M, legacy
  memory 1M, inbox body 1M, gate notes 1M, memory-conflict/erasure/program/
  preemption reasons 1M, run-journal result 1M. Oversized goals/objectives are
  clamped only in the prompt section with a visible marker; the stored value is
  unchanged.
- Evidence: **5,205 Rust passed / 0 failed / 6 ignored**; Swift 802. ADR-0287.
- Remaining: some display/prompt digests stay short by design; structured tool
  payloads still have a 1 MB event bound; no live 1M-character provider call.

## Guided effect recovery and blob-cap drill (2026-12-12)

- Added read-only `Engine::effect_guide` / `session.effects.guide` /
  `vp effect-guide`: bounded unresolved receipts with a deterministic probe,
  what it establishes, how to choose `done`/`failed`, and the explicit next
  action. It appends no event and never retries.
- Added Leader-only `effect_guide` (read-only) and `effect_reconcile`
  (HostState approval). `effect_reconcile` requires `confirm: true` plus a
  terminal decision and bounded evidence; it records `agent:<role>` and never
  retries the original action, a task, or a merge entry.
- `RepositoryVerifyOptions.blob_verify_limit` (default 100,000) and
  `vp backup-verify --blob-limit` expose the cap. A new real two-blob drill
  proves `partial` is invalid with `anchor_update = None`, and a full follow-up
  verification with the same anchor is valid and advances it.
- Evidence: **5,203 Rust passed / 0 failed / 6 ignored**; Swift 802. ADR-0286.

## Bounded in-run plan revision (2026-12-12)

- Leader-only `revise_team_plan` appends 1–5 tasks to a running plan without
  quiescence or rewriting active/completed tasks. New ids must be unique, write
  scopes must not overlap non-terminal tasks, and fan-out metadata is rejected.
- HostState approval; one `team_plan.revised` event (`author=leader`), pinned
  runtime snapshot, scheduler sync. New tasks use the normal Worker/Verifier/
  Integrator and budget/capacity gates; no gate is bypassed.
- Leader bundle target 53; orchestrator remains 44; Manager filters the tool.
- Evidence: **5,197 Rust passed / 0 failed / 6 ignored**; Swift 802. ADR-0285.

## SEC-PERSIST closure (2026-12-10)

- Duplicate audit copies are redacted at write: run-journal result/error and
  effect `external_id`/`note` (ADR-0283).
- `session.secret_exposure` / `vp secret-exposure` is a read-only, bounded,
  pattern-only detector over messages, events, and effect receipts. It returns
  surface/row/field/match-kind/counts, never the matched value, appends no
  event, and is allowed in safe mode.
- `ProjectRunPolicy.acknowledge_execution_inputs` (default off) records the
  project acknowledgement that A-class execution inputs persist raw because the
  provider/resume path reads them. CLI and Manage Dash expose it.
- **Closed for V1 personal-coding scope** with explicit non-goals: no database
  encryption, no historical/row/bundle/backup scrub, no artifact/source byte
  redaction, no entropy classifier, and no guarantee that a secret echoed into
  an A-class surface cannot persist. The detector is evidence, not approval.
- Evidence: **5,194 Rust passed / 0 failed / 6 ignored**; Swift **802 passed
  (670 app + 132 helper)**. ADR-0283/0284.

## Live round evidence (2026-11-23)

Real provider: DeepSeek `deepseek-flash` at `https://api.deepseek.com` via an
environment-only key; no key was written to the repository, events, logs, UI,
or this document. Data directory was a temporary test directory, not the
owner's live daemon data.

| Run | Goal | Budget | Input | Output | Cache read | Hit ratio | Result |
|---|---|---|---:|---:|---:|---:|---|
| A | 3 independent tasks (calc, CLI, README) | 2,000,000 | 1,926,836 | 70,848 | 1,753,088 | 90.98% | Failed honestly at the budget boundary before verification; no merged work |
| B | 1 task (multiply/divide + tests) | 1,500,000 | 531,916 | 11,393 | 471,552 | 88.65% | Completed: Worker → Labour → Verifier → merge queue → Integrator, merge `c7244f7`, 4 tests passed |
| C | 1 task (power/modulo + tests) | 1,500,000 | 1,456,885 | 39,496 | not recorded | — | Worker commit `2d47d49` verified; integration blocked by an unprobed raw-shell receipt; budget exhausted during Leader recovery |

Provider prices were not configured, so `cost_usd` remained `0.0`; no USD
savings claim is made. Cache-read tokens are a subset of input and are still
billed. Run A recorded 3 append-only breaks; run B recorded 0.

GUI evidence:

- The Collab node inspector opened for an ephemeral Manager and rendered the
  Overview, Context, and Messages views; the Conversation and Activity tabs
  were present but their content was not individually captured in this round.
- The Messages tab showed the truthful `AGENT_NOT_ACTIVE` state for an idle
  ephemeral Manager, with the composer disabled and no optimistic reply.
- A real running Labour received operator steering (`pending` → `delivered`)
  and the Labour committed the work.
- The team graph showed Leader, Manager, Worker, Verifier, and Labour activity
  while a real run progressed.
- The app reconnect test launched the app with stale local defaults
  (`http://127.0.0.1:11434/v1`, `qwen2.5-coder`) while the daemon was
  configured with DeepSeek; after reconnect `provider-test` still returned
  `deepseek-flash`.

Verification gaps:

- The GUI composer was not used to send to a live Worker during this round; the
  running-Agent steering path was exercised through the same
  `agent.message.send` route from the CLI. A manual GUI running-Worker send is
  still required by acceptance scenario 8.
- An idle **identity** inbox send was not reproduced in the GUI in this round;
  the existing engine/Swift tests cover it, but the live GUI evidence is for
  the ephemeral `AGENT_NOT_ACTIVE` path.

## New findings

| ID | Severity | Finding | Status | Evidence / test |
|---|---|---|---|---|
| V1-D01 | S1 | Steering trusted an Agent row's `running` status and queued a row even after the durable provider run had completed (`session.steer` as well as `agent.message.send`). The message stayed `pending` forever because no future provider boundary could consume it. | **CLOSED** | Shared `steer_session_inner` now uses `Store::has_live_agent_run`; the direct-message route additionally routes a completed-run identity Agent to inbox and an ephemeral Agent to typed `AGENT_NOT_ACTIVE`. Engine tests cover live-run steering, completed-run ephemeral/identity, and the daemon RPC test covers the typed error and no extra pending row. |
| V1-D02 | S0 | On reconnect, the macOS client could overwrite a daemon configured outside the app with stale local provider defaults (including a keyless localhost endpoint). | **CLOSED** | `ProviderSyncRules`; four Swift regression tests; live DeepSeek daemon check after launching with localhost defaults; ADR-0233 |
| V1-D03 | S1 | A raw-shell git commit produced an `EFFECT_UNKNOWN` receipt that blocked integration. The agent has no reconciliation tool, so the Leader retried with a new manual run and burned the remaining budget; the operator had to reconcile through the CLI. This is fail-closed C2 behavior, but the recovery path is expensive and not guided. | **MITIGATED** | P0 now marks the task `blocked` with an operator reconciliation reason instead of a normal `failed` retry (`integration_blocked_by_effect_unknown` + test). The operator reconcile path is still explicit; R2 pause/attention is still open (V1-D05). |
| V1-D04 | S2 | A plan Worker row can remain `running` after its provider run completes while the task is committed, verified, and merged. Messaging is now safe, but status surfaces still show the Worker as running. | **CLOSED (local projection)** | The Worker row moves to `verifying` after commit and `merging` before the Integrator, then `idle`/`changes_requested`/`failed`; `blocks_integration_when_the_verifier_rejects` asserts the `agent.updated verifying` event. Live GUI visual pass still pending. |
| V1-D05 | S2 | Session budget exhaustion during post-failure recovery has no automatic pause/escalation for `EFFECT_UNKNOWN` or repeated integration blocks. Run C failed at the hard budget with no merged result. | **CLOSED (effect-unknown recovery pause)** | `effects_blocked` + money/token/time soft/hard pressure now returns `defer`/`recovery_blocked_effect_unknown` at the turn boundary (both dispatch and turn decisions; ADR-0289). Healthy budgets may still reconcile. Repeated non-effect integration loops stay bounded by merge-queue retry caps + the no-progress governor. 4 governor tests + full workspace 5,212 passed. |
| V1-D06 | S2 | The GUI direct-message path to a **running Worker** and the idle **identity** inbox path were not both captured live in the same round. | **OPEN (verification)** | Refreshed 2026-12-16: steering 8 tests and daemon operator-RPC 3 tests pass; `agent.inspect` RPC and the Swift `CollabAgentInspectorPanel`/`AgentInspectModels` (per-agent context, not only session transcript) exist. Remaining: one live multi-role GUI pass (click Leader/Manager/Worker/Labour/Verifier, message a running Worker pending→delivered, message an idle identity + ephemeral agent) is the owner's manual acceptance step. |
| V1-D07 | S2 | A plan Worker's first-class run can be committing/verifying while the agent row is shown as `running`; the UI has no distinct "verifying/merging" state. | **CLOSED (local projection)** | Same status transitions as V1-D04; Collab already treats `verifying`/`merging` as active states. A live GUI pass is still required by acceptance scenario 8. |
| V1-D08 | S1 | `read_files` rendered a 12-character sha256 prefix while `edit_file`/`write_file` required the full hash; the resulting `HASH_MISMATCH` looked like a concurrent edit and caused repeated re-read loops. | **CLOSED** | `read_files` now prints the full hash; write/edit errors include `actual_sha256`, a truncation-specific message, and an actionable hint; tool tests cover both paths |
| V1-D09 | S1 | A bare Python `unittest` project without pyproject/pytest metadata was reported as `PROJECT_UNSUPPORTED`, pushing Agent runs into shell guessing. | **CLOSED** | `project_profile` detects `tests/test_*.py` and proposes `python3 -m unittest discover -s tests -v`; regression test covers the bare fixture |
| V1-D10 | S1 | Contract analysis treated scratch verification writes and absolute read-only git commands as host-state/scope violations, creating repeated approvals and `.scratch-proof` artifacts in the worktree. | **CLOSED (P0)** | Shell exports `$VERLINPARK_WORKTREE`/`$VERLINPARK_SCRATCH`; prompts/recipes say cwd is the worktree; contract allows the stable scratch/TMPDIR prefixes; absolute read-only git (`status/diff/log/show/rev-parse/...`) is ReadOnly; `clean`/`reset --hard` remains Destructive. Tests cover all paths. |
| V1-D11 | S1 | Fixed token budgets charged cache-read input at full weight, ignored missing prices, starved verification, and failed solvable runs; the dashboard could not show the difference between cheap-but-stuck and expensive-near-completion. | **PARTIAL (R2a)** | R1 exposes raw vs weighted tokens, money with `pricing_source`, time, attention, risk, context, capacity, quality, and progress plus readiness/forecast. R2a adds operator top-up (clamped to caps) and pre-dispatch completion-reserve deferral. Raw token caps remain authoritative; cost-weighted settlement/automatic reallocation is R2b/R3. |
| V1-D12 | S2 | Operator attention had no budget or governor: repeated host-state approvals could consume the run without triggering a policy decision. | **PARTIAL (R2b)** | Pre-dispatch deferral and a true turn-boundary pause (`session.resource.paused`) now stop new work at the attention cap; a bare resume re-pauses until the cap/policy changes. The pause carries a bounded attention batch (risk groups + at most 8 approval metadata rows, no raw input) and the Stage banner opens Inbox or Policies. The existing approval queue, coalescing, and batch resolve remain the only decision path; no automatic grant/template/profile. Explicit partial delivery is event-only and available; rescue reserve, opt-in R3b runtime task-envelope reallocation, and explicit operator-confirmed persistence of one recorded overlay, and opt-in pre-run auto-persistence are implemented; automatic reallocation with reservation semantics remains open. |

## Run Contract R1/R2a/R2b (2026-11-24)

Implemented the observe/operator slice from ADR-0234:

- `session.resources` returns a bounded multi-resource snapshot (money, raw and
  cache-weighted tokens, time, attention, risk, context, capacity, quality,
  progress), forecast, bottleneck, warnings, and nested readiness.
- `session.readiness` returns the conservative `none/dirty/committed/tests_passed/
  verified/merged/partial/blocked` level, shippable/mergeable flags, latest
  commit/verifier/merge, bounded changed paths, remaining work, and blockers.
- `session.run_contract.get` returns the derived profile, hard/soft targets,
  completion reserve, attention cap, acceptance, stop policy, and warnings.
- `vp resources`, `vp readiness`, and `vp run-contract` use the same RPCs; the
  macOS Stage has a resource strip/card backed only by `session.resources`.
- R2a adds `session.run_contract.set` (event-backed profile/reserve/attention/
  stop-policy override), `session.resources.top_up` (fixed/auto budgets clamped
  to existing caps; optional resume), CLI `run-contract-set` / `top-up`, and a
  Stage profile menu. A pre-dispatch governor defers new plan work when
  readiness is blocked, the attention cap is reached, or the completion
  reserve is insufficient, and records `session.resource.decision`.
- R2a itself does not pause an active run, rebalance/rescue, approve, reconcile,
  merge, or route. It does not remove caps or select unlimited. Missing prices
  are labeled `unconfigured`; readiness does not infer tests from raw shell
  output.
- R2b core adds a true provider-turn boundary pause (`session.resource.paused`)
  for Leader/Manager/Worker/Labour/Scout when the governor blocks; the same run
  waits for operator resume/top-up and re-pauses if the resource cap is
  unchanged. Verifier and trusted internal repair runs are exempt so
  already-produced work can still be verified/integrated. `readiness_blocked`
  remains a new-work dispatch gate, not a turn pause, to avoid deadlocking
  approvals/effects that the active run must finish. The turn path is lean: it
  does not run readiness/`git status`, task queue, merge queue, or the agent
  roster, and dispatch/turn share one action ladder.
- Auto Budget request-fit now runs for every role: tokens for all roles, plus
  cost/time for child runs using the recent per-call forecast and a minimum
  time runway. Only the top-level Leader advances cumulative turns/no-progress;
  child runtimes never overwrite Leader-owned progress state and pause instead
  of crossing an unextendable hard cap.
- macOS adds a Top Up sheet, capped/resumed truth, readiness caveats, bounded
  report copy, a project RunPolicy editor, and an event-derived resource-pause
  banner with Resume/Top Up/Approvals/Policy actions. The banner also shows the
  bounded attention batch from the pause details. It never removes a cap,
  infers a pause from a bottleneck, or claims a resume/merge the daemon did not
  report.
- The turn pause carries a bounded `attention_batch` with pending/interrupts/
  cap, risk groups, and up to 8 approval metadata rows (tool/risk/task/
  priority/waiters/reason). Raw tool input, command text, and file contents are
  excluded; approvals still resolve only through the existing queue/batch.
- Explicit partial delivery is an event-only `session.partial_delivery` record
  with bounded summary, remaining work, readiness level, commit, uncommitted
  paths, and blockers. `session.delivery` / `session.delivery.partial`, CLI
  `delivery` / `partial-delivery`, and the Stage record row/sheet surface it.
  `--yes` / `confirm=true` is required; running/queued/imported/empty/
  already-complete sessions are refused with typed `DELIVERY_*` codes. It never
  commits, merges, approves, completes, resumes, changes budgets/capacity, or
  bypasses the Verifier/Integrator; export/import preserves the record and a
  newer record wins. It is advisory evidence and can become stale as newer work
  lands.
- Rescue reserve + allocation preview: `session.rescue.status` returns
  daemon-validated eligibility, reserve headroom, near-completion/looping
  candidates, and bounded recommendations. `session.rescue` records a
  30-minute event-only grant for fixed-budget, clean near-completion work with
  zero no-progress turns; running/queued/imported/dirty/blocked/looping/auto/
  unlimited/no-headroom sessions are refused with typed `RESCUE_*` codes. The
  next non-pausing turn boundary releases only the completion-reserve ratio and
  appends one `session.resource.rescue.used` receipt; hard caps, attention,
  context, approvals, Verifier, and Integrator remain authoritative. CLI and
  the Stage confirmation sheet surface it. Reallocation recommendations are
  advisory only; R3a adds per-task envelopes and R3b adds opt-in runtime
  reallocation, while automatic persisted plan-budget mutation remains open.
- Readiness snapshot cache: `session_resources` reuses readiness for 2 seconds,
  keyed by the newest session event sequence, bounded to 64 sessions. Any new
  event invalidates it. `session.readiness`, partial-delivery/rescue actions,
  and all state-changing paths remain uncached; the lean turn governor never
  reads this cache.
- Project-level RunPolicy adds persisted defaults (profile/reserve/attention/
  stop), manifest recording and `db-rebuild` restore, RPC
  `project.run_policy.get/set`, and CLI `project-run-policy` /
  `project-run-policy-set`. Session overrides win field-by-field; source is
  `session_override` / `project_policy` / `derived`. It cannot widen any safety
  or capacity gate. Stop-policy fields are bounded-validated, and the CLI human
  renderer no longer mistakes a RunPolicy for an effect policy.
- GUI smoke found and fixed a first-selection loading bug: `loadSessions`
  assigned the first session id directly instead of using the normal selection
  path, so budget/resources/plan/diff/checkpoint/lineage/mailbox state never
  loaded for the auto-selected session and the Stage resource strip stayed
  empty. The resource failure state is now visible with an explicit Retry
  instead of silently hiding the strip.
- The live GUI smoke (temp daemon, no provider) keeps the resident launch,
  shows the resource card when the project/session is opened, and shows the
  Manage Dash Project RunPolicy card/editor with the daemon-reported policy;
  the pause banner itself was not triggered by a live pause in this smoke and
  remains covered by Swift event tests plus core pause tests. A second smoke
  injected real user/agent transcript events and verified the default display
  (user plain, agent Markdown) plus the Settings → General → Transcript switch
  to user Markdown / agent plain text applying immediately.

Tests: R2b targeted: 27 auto-budget runtime tests, 368 `agent::tests`, 14
resource tests, 2 project-policy/rebuild tests, 2 protocol stop-policy tests,
434 store tests, 54 daemon tests, 194 CLI tests, 35 targeted Swift
`ResourceGovernorTests`, 6 Swift `MarkdownTranscriptTests`, 3 partial-delivery
protocol tests, 6 delivery-engine tests, 3 rescue protocol tests, 6
rescue-engine tests, and 651 full Swift tests (519 app + 132 helper); P0 tests
remain. Final full workspace after the last R2b slice is recorded below; the
readiness-cache run is **4,598 passed, 0 failed, 6 ignored**; clippy exit 0.
R2b project policy was 4,559; R2b core before it 4,554; R2a 4,551. A live
temp-daemon CLI smoke exercised `run-contract-set`, `resources`, `top-up`, and
`readiness` end to end; a temp-daemon GUI smoke exercised first-selection
resource loading and the Project RunPolicy card/editor.

## Run Contract R3a/R3b/R4a (2026-11-25)

R3/R4 now have read-only allocation and trade-off previews plus two explicit
project opt-ins: one-shot completion-reserve rescue and runtime envelope
reallocation. No preview mutates stored state; R3b uses a runtime-only plan
copy and never rewrites the stored TeamPlan, budget, model route, approval,
effect, Verifier, or merge row. A separate explicit operator RPC can persist
one validated recorded overlay into a normal plan revision while the session
is quiescent.

- `session.allocation` / `vp allocation` reconciles the session envelope,
  stored TeamPlan DAG/critical path, task queue, bounded project usage history
  (newest 1,000 rows), readiness, approvals, effects, failure diagnosis, and
  stall observations. Per-task estimate precedence is session actuals, plan
  task envelope, project department actuals (nearest-rank p50/p90), department
  envelope, then an explicit unknown prior. An unknown estimate is `None`, not
  zero; a path with no estimate is `insufficient_estimate`, a partly estimated
  path is `partial_estimate` (with `estimated_tasks`/`total_tasks`), and an
  unestimated task is not feasible. Zero-token/zero-cost history falls through
  to the department envelope. Token, cost, and time reserve pressure is exposed
  as `pressure_dimensions`; per-task feasibility checks token/cost estimates
  against the task budget and session remaining (cost-only estimates are not
  treated as unestimated). Critical-path failure reports
  `critical_path_available=false` plus a bounded reason instead of silently
  presenting the all-task fallback as the path. Each task reports stored and
  runtime effective budgets plus `envelope_reallocated` when an R3b event
  applies.
- `session.tradeoffs` / `vp tradeoffs` returns the five documented profile
  postures, the current profile, the **active contract reserve and its source**
  (profile rows are labeled posture, not an implicit reserve change), the
  existing session turn/cost forecast (repeated, not a per-profile guarantee),
  a bounded quality/reviewability review, and a heuristic calibrated
  confidence score. Test evidence comes from the test cache with a pass/fail
  flag; a failing test lowers reviewability/confidence, and a queued or
  conflicting merge entry is not labeled merged and does not add merge
  confidence. A different profile is badged recommended only for deterministic
  evidence (quality for risk/blockers/blocked effects, cost under token/cost/
  time completion-reserve pressure); the current profile is never double-badged
  by the client and no profile is switched.
- `ProjectRunPolicy.auto_rescue` is off by default. When enabled, at most one
  automatic completion-reserve grant is appended per session, only when the
  turn pause is exactly `completion_reserve_*`, the session is fixed-budget and
  near-completion eligible (latest commit, zero no-progress turns, token/cost
  headroom, no prior grant). Manual and automatic grants and consumption share
  one in-process lock; eligibility reads run outside it. A manual grant consumes
  the automatic allowance; concurrent boundaries cannot append two grants or
  consume one grant twice. An auto-rescue store/readiness error is logged and
  the normal resource pause is kept, while a failure to persist the one-shot
  consumption receipt fails closed and stops the turn. The grant releases only
  the completion reserve for its 30-minute TTL.
- The dispatch/turn governors and wall-clock preemption ignore retained
  token/cost/time caps when `Session.unlimited` is on, while attention,
  readiness, risk, context, approvals, and verification still gate work. This
  keeps the plan path consistent with the prompt path.
- The completion reserve is measured against the effective allowance, not a
  separate hard cap; Auto sessions leave that reserve to the Auto controller,
  matching the turn-boundary exemption. Resolved/denied approvals no longer
  count as operator attention or risk (only pending approvals and unresolved
  effects do).
- A gate or task-scope budget deferral settles only its task/batch; unrelated
  siblings stay pending for the scheduler. A session-scope budget stop and an
  explicit cancellation still settle the remaining plan.
- `sync_plan_tasks` resets a task's projection when a plan revision added that
  id after it had been removed, so a re-added task starts pending with zero
  attempts instead of inheriting an old failed/cancelled row.
- A landed program session can still complete an already-completed,
  integration-clean milestone. A cancelled intake item can be manually
  dispatched again without a separate retry command.
- `ProjectRunPolicy.auto_reallocate_envelopes` is off by default. When enabled,
  a Worker/Labour run gets a runtime-only effective task budget from unused
  token/cost capacity of already-completed tasks in the same department.
  Sources are consumed independently per token/cost dimension; only capacity
  that fits under the department cap is applied and recorded. A prior target
  event replays idempotently, a completed target can become a source with its
  effective budget, and a per-target plan fingerprint over the target task and its
  department budgets invalidates an old override instead of widening the new
  plan; unrelated task edits do not. `auto_reallocate_cross_department`
  (default off) additionally lets completed tasks in other departments supply
  capacity, but the target department cap still bounds what is applied. The stored
  TeamPlan and every department, session, and project cap are unchanged;
  Verifier/Scout see the recorded read-only overlay but are not bound by the
  implementation task envelope (they keep department/session/project caps and
  the completion reserve); only non-auto-approve Worker/Labour runs may append,
  and a per-session same-daemon lock serializes event read/append. The
  allocation preview reports stored/effective budgets and uses effective values
  for estimates and critical-path weight.
- `ProjectRunPolicy.auto_persist_envelopes` is off by default. Before the next
  plan run, still-valid recorded overlays are written into one normal plan
  revision. It records budgets the runtime already allowed, skips
  protected/terminal tasks, never changes task status or creates capacity, is
  idempotent because the revision makes old events stale, and a failure logs
  without blocking the run. The project policy RPC/CLI and macOS editor expose
  the toggle.
- Program milestone completion accepts the latest merge attempt's
  deterministic Integrator `merged` status (legacy `integrated` rows remain
  accepted) and ignores older failed attempts, so a successful retry does not
  look like failed integration and burn the remaining program allowance.
  An explicitly skipped milestone task blocks instead of completing.
  Auto-resolution only considers the latest plan revision and skips a conflict
  whose task was removed or whose latest row is
  `skipped`/`cancelled`/`completed`; an explicit operator resolve can still
  act on it.
- `session.envelope.persist` / `vp envelope-persist --task <id> --yes` writes
  the latest still-valid recorded runtime overlay for one task into a normal
  plan revision. It requires a quiescent session and re-folds the event through
  the same fingerprint/old-budget validator that the runtime uses; a stale
  overlay fails closed. It supports an optional expected revision, does not
  create new capacity, and no scheduler/controller/model path calls it.
  Engine and daemon RPC tests cover persistence, stale-overlay rejection, and
  the required confirmation; it was not exercised live because the live plan
  produced no reallocation event before its deadline.
- macOS: Project RunPolicy toggles for completion-reserve rescue and runtime
  envelope reallocation, with the fixed-budget/no-bypass and
  stored-plan/caps-unchanged caveats, and Manage Dash → Usage & Budget Allocation
  insight and Trade-offs & quality cards. The cards load only when visible or
  explicitly refreshed, reject responses for another session, and fail closed to
  a visible error.
- CLI: `project-run-policy-set --auto-rescue/--no-auto-rescue`,
  `--auto-reallocate-envelopes/--no-auto-reallocate-envelopes`, `allocation`,
  and `tradeoffs`. The project RunPolicy human renderer includes both automatic
  states with short caveats.
- A temp-daemon CLI smoke exercised `project-run-policy-set --auto-rescue`,
  `project-run-policy`, `allocation`, and `tradeoffs` against a real daemon and
  temporary repository. A temp-daemon GUI smoke exercised the two cards and the
  policy toggle: the trade-off card showed `active reserve 20% · project
  policy · profile rows are documented posture`, profile rows showed `posture
  25%` rather than an implied contract change, the allocation card showed
  `0/0 task(s) estimated`, and CURRENT was not duplicated by RECOMMENDED. The
  policy editor also showed `AUTO ENVELOPES ON`, saved both opt-ins, and the
  daemon reported `auto_rescue=true` and
  `auto_reallocate_envelopes=true`. No provider was configured, so no live
  turn-boundary auto rescue or runtime envelope reallocation was triggered
  (unit/daemon tests cover both paths).
- Tests: targeted allocation, trade-off, auto-rescue, envelope-persist,
  protocol, CLI, and daemon tests; full workspace
  **4,679 passed / 0 failed / 6 ignored**;
  Swift **659 passed (527 app + 132 helper)**; fmt, clippy,
  SwiftFormat, and `xcodebuild test` pass.
- Live DeepSeek evidence (2026-11-25): the explicit smoke passed with
  `deepseek-flash` at `https://api.deepseek.com` using an environment-only key;
  the key was never written to the repository, events, logs, or UI (the
  temporary 0600 env file was deleted). Provider stream passed. The small live
  cache-bench (4 turns, ~4k stable prefix) reported 19,290 input / 18,560
  cache-read / 730 miss / 96.2157% hit, cost $0.000858; it is not the 200k
  long-prefix acceptance run. A full agent E2E reached idle with 3 calls,
  36,126 input / 337 output / 24,192 cache-read / 66.97% hit. A second live
  session (4 calls, 49,907 input / 1,119 output / 75.92% hit) exercised
  `allocation` and `tradeoffs`: allocation returned no remaining tasks because
  the Leader completed the simple goal without storing a TeamPlan; tradeoffs
  returned 5 profiles, active reserve 20% from `project_policy`, no recommended
  profile, dirty/watch quality, low confidence (0.29, 4 samples), and honest
  warnings. Per-task effective/reallocation was not exercised by that live
  session; unit/daemon tests cover it. A two-task live plan attempt with
  30k/30k task budgets exposed a real hot retry loop: T1 wrote the file but
  exhausted its task budget at 24,877 spent before the next 12k request, then
  the orchestration stale-block cleanup unblocked it 43 times because its
  dependencies were complete; the controller now only releases dependency/legacy
  blocks, and the scheduler/claim path only dispatches pending/interrupted
  rows; failed work waits for the controller retry transition, while
  budget/gate blocks stay blocked. Abort/no-ready batches now preserve an
  existing `blocked` reason instead of rewriting it into a releasable
  dependency block, while an explicit session cancellation (including a
  mid-batch abort) still settles it; a pending retry whose `next_attempt_at`
  has not arrived stays pending instead of being settled blocked. A terminal
  gate resolve/cancel/expiry explicitly unblocks its recorded plan task only
  after the current row and latest block event still match; the dispatch
  resource and critical-path guards run before queue/lease/plan-resume events
  with the effective Auto budget and deduplicated decision/admission events,
  so a terminal block does not append a full resume cycle on every scheduler
  cooldown. Readiness and program evidence use the latest merge attempt per
  task, so an older failed attempt does not permanently block a successful
  retry. Auto pause now writes `session.auto_paused` before the paused status
  projection, so a dropped or cancelled run cannot leave a paused session
  without its event. Program and intake dispatches that the governor defers
  now report not-started, cancel the empty session, and retry instead of
  leaving a Running milestone or a fake started intake. A second
  attempt with 80k/80k budgets completed T1 and started the Verifier, but the
  session hit its 900s wall-clock budget before T2; 24 calls, 317,308 input /
  7,367 output / 87.66% cache hit, T1 completed, T2 blocked. No
  `session.envelope.reallocated` event was emitted before the deadline; the
  runtime reallocation path remains unit/daemon-tested rather than live-proven.
- Limits: automatic reallocation with reservation semantics,
  cross-session/project pooling, reservation redistribution, and the daily
  attention schedule remain open. Explicit one-task and opt-in pre-run
  auto-persistence record existing overlays, but R3b remains an event-derived
  runtime overlay by default, not an automatic reallocation controller; it
  scans the newest 1,000 reallocation events, so source single-use memory can
  be forgotten after very heavy plan revision (department/session/project caps
  still bound actual spend). A target/department budget revision invalidates an
  old overlay; a Worker retry may then need a top-up or plan edit, while
  Verifier/Scout are not task-cap bound. Reallocation events are schema v2 with
  source fingerprints; pre-v2/legacy events without a matching fingerprint are
  ignored (their sources remain consumed). R3b binds sources before the first
  governor/approval gate; a run denied at admission leaves the event for its
  retry. Estimates are sparse historical heuristics, not vendor token counts; task feasibility is a plan-envelope
  forecast, not a next-call reservation; test-cache evidence may predate the
  latest commit;
  confidence is not a calibrated probability; profile forecasts are not
  per-profile; profile reserves are documented posture, not automatic contract
  changes; rescue is same-daemon and envelope serialization is per-session
  same-daemon; project RunPolicy saves remain a whole-policy read-modify-write
  without a compare-and-set precondition, so concurrent editors can lose the
  other field.

## V1 Phase 1 closure batch (2026-11-26)

The following carried items have closure evidence; the backup cap drill
remains partial, and this is not a claim that Phase 1 is complete.

- **Approval mode fail-open**: an invalid `VERLINPARK_APPROVAL_MODE` now resolves
  to `strict` (fail closed) instead of silently becoming `smart`; unset keeps
  the normal default. Test: `agent::service::constructors::approval_mode_tests`.
- **Remote ACP cleartext/credentials**: remote `http`/`ws` ACP endpoints are
  rejected; cleartext is allowed only for loopback (`localhost`/loopback IP),
  redirects are disabled, and credential-like header values must be an exact
  `${ENV_VAR}` reference (an optional Bearer/Basic prefix is allowed) or use
  `auth_header_env`. Tests: `endpoint_schemes_match_the_profile`,
  `literal_credential_headers_are_rejected`.
- **Schema downgrade guard**: `Store::open` records `PRAGMA user_version` and
  refuses to open a database written by a newer schema. Test:
  `refuses_a_newer_database_schema_version` and `schema_guard::tests`.
- **Imported archive repair**: `repair_session`/`rebuild_session`/event-log
  restore now reject `imported` sessions through the shared quiescence guard.
  Test: import/repair assertion in the bundle round-trip test.
- **Backup verification cap (PARTIAL)**: blob verification reports `partial`
  and fails `valid` when the 100k blob cap leaves referenced blobs unverified;
  the anti-rollback anchor is not advanced by a partial verification. The list
  report uses the same classification. Only the mode mapping has a unit test;
  the 100k cap/valid/list/anchor drill still needs a fixture or configurable
  limit.
- **Backup scope truthfulness**: CLI human output and Settings now state that
  backup covers VerlinPark data/optional artifacts, not Git worktrees or
  source, and recommend landing/pushing plus encrypted repository backups.
- **db-rebuild malformed sources**: `read_project_manifest` already fails closed
  on malformed/truncated manifest lines and version-capped streams. Missing or
  empty session mirrors and mirrors without a valid `session.created` now reach
  the `skipped` report; malformed JSON lines still abort the rebuild rather than
  being silently ignored. Regression coverage: the rebuild round-trip test adds
  an orphan session directory.

Tests: **4,686 Rust passed / 0 failed / 6 ignored**; `vp-store` 436; Swift
659; clippy/fmt/SwiftFormat/xcodebuild pass. Remaining carried groups are
listed below; Phase 0/2 live and scale evidence is still required.

## CUSTOS v2 direction and Phase 1 (2026-12-04 update)

ADR-0247 splits CUSTOS into **Observer** (default, no admin, read-only) and
**CUSTOS Advanced** (one explicit admin install, all capabilities at once).
Observer remains the default and no Advanced protection is claimed. The
admission gate, Manage Dash setup card, root SELFTEST-01 installer, the full
L2 catalog (L2a `RPR-01`, L2b `RPR-02`/`RPR-04`, L2c `RPR-06`/`RPR-07`, L2d
`RPR-03`/`RPR-05`), L3a CTN-01/CTN-02 cooperative pause/preempt, L3b
CTN-03/CTN-07 process stop + expired GUI-lease release, L3c persistent
worktree/merge-entry quarantine, L3d project dispatch freeze, project/daemon
`REC-03` safe mode, `REC-04` cooperative stop-all-sessions, daemon-side
Advanced marker signature verification, independent daemon 2-of-3 quorum
verification, a signed root-owned baseline vault/local generation anchor,
explicit vault repair (including opt-in fixed-service restart), opt-in
automatic vault repair, explicit role-key rotation, explicit install-key
rotation, receipt inspection/retention, manual SELF-04 peer-service restart,
and opt-in automatic peer-role restart are implemented. A disposable macOS 15
arm64 VM installed the ring (97 checks), kept it installed
for the L2a/L3a drills (82 checks), live-applied RPR-01 (`applied` then
`replayed: true`, lease released, receipt/events/root audit), live-paused one
running session and preempted another, and uninstalled it. No primary-machine
install was performed; L4 REC-01/REC-02 are implemented
actions, automatic repair outside the CUSTOS baseline, remote
revocation/transparency remain open.
Explicit role/install-key rotation, bounded local grace overlap, and explicit
local revocation are implemented (ADR-0268).

Direction:

- Advanced is a local-only Tier C guardian: root monitor/executor,
  `_custos_core/_warden/_anchor/_sentinel` independent users/keys, 2-of-3
  signed intents, L2–L4, root-owned audit/vault, safe mode, and a local
  monotonic generation anchor.
- No Apple Developer ID/notarization, no local/generative LLM, and no network
  dependency. Ad-hoc/source distribution with a documented Gatekeeper warning.
- Intelligence is deterministic: evidence quality tiers, project/session
  graph, statistical baselines, differential diagnosis, counterfactual
  dependency closure, expected-loss decisions, cooldown/quorum, local incident
  memory, and fixed-template explanations.
- Unattended/large/high-value work is gated on Advanced or an explicit
  acknowledgement of Observer limits.
- Threat model: AI loss of control, prompt injection, agent mistakes, daemon
  bugs, resource exhaustion, state/worktree corruption. Root/admin, kernel
  compromise, and Apple supply-chain trust are explicit non-goals.

Phase 1 backend slice implemented now:

- agent shell `kill`/`pkill`/`killall` are always blocked (not user-approvable);
  `process` remains the owned-process path;
- mutating `launchctl` is blocked; `launchctl list/print/version` stays
  read-only;
- interpreter markers reject `os.kill`, `killpg`, and `process.kill`;
- `custos/` is added to the shell secret/read-deny roots;
- tests cover the permission decisions, shell read roots, and an end-to-end
  smart-mode denial with no approval request;
- the shared `CustosTier`/`ProjectCustosPolicy` gate model is implemented
  (unattended, scheduler, large plan, high-value; Observer ack; Advanced
  required for high-value) and the CUSTOS window shows the read-only tier;
- the admission gate is enforced at Unattended session creation, scheduler
  auto-dispatch, plan dispatch/resume, `run_team_plan`, one-task dispatch,
  intake, `delegate`/`delegate_many`/`delegate_acp`/`scout`, deferred
  continuations, program milestones, and opt-in stall recovery;
  `ProjectCustosPolicy` is persisted in SQLite and the project manifest,
  rebuilt by `db-rebuild`, and exposed through `project.custos_policy.*` /
  `project.custos.status`, `vp custos-policy*`, and `vp custos-status`;
- Manage Dash → Policies has a project CUSTOS setup card (tier, policy, gate
  matrix, operator-run install command copy; no auto-elevation); the sealed
  CUSTOS window remains read-only;
- `vp-custos-root` now contains an executable SELFTEST-01 installer and the
  L2a RPR-01 bridge: root layout/no-follow ownership checks, `_custos_*`
  users/groups with `DisabledUser`, Ed25519 2-of-3 intents with
  expiry/epoch/target/replay, atomic symlink-safe writes, a closed executor
  with receipt and hash-chained audit, a signed Advanced marker, six root
  LaunchDaemons, monitor/role liveness, allowlisted uninstall with
  record-fenced `--purge-users`, and a disposable-VM drill script. 72 lib + 2
  bin tests pass without root/sudo;
- L2a adds `RPR-01` through a closed daemon bridge: the root executor verifies
  the 2-of-3 intent, signs a short-lived install-key attestation, publishes the
  role/install public keys, and calls only `custos.action.apply`; the daemon
  verifies the attestation/marker install id/epoch/root key id/target/expiry,
  reclaims exactly one expired runtime lease with a receipt/replay and
  postcondition, and never uses the global sweep. The daemon initially verified
  only the root install-key attestation; ADR-0258 later added independent
  2-of-3 quorum verification;
- L3a adds cooperative `CTN-01` pause and `CTN-02` preempt through the same
  bridge: the root executor signs the session-target attestation after
  verifying the 2-of-3 intent; the daemon verifies the action/target pairing
  (separate session-target domain), requires a live same-daemon run, calls the
  existing pause/preempt run-control paths, and writes an honest `requested`
  receipt + `custos.action.applied`. `agent.paused`/`session.preempted` are
  appended when the run loop observes the boundary. It never kills a process,
  never waits indefinitely, and replay returns the stored receipt;
- L2b adds `RPR-02` and `RPR-04` (ADR-0248, implemented and test-covered, not
  VM-drilled): `RPR-02` releases exactly one stale `plan_task_claim` target
  back to `pending` only when the session is quiescent, no agent/run/lease
  still owns the task, and the claim is at least 600s old; attempts are not
  reset, and the row update, `plan_task.retried`, `custos.action.applied`, and
  idempotency receipt commit together. `RPR-04` replays a quiescent session,
  runs the existing covered repair only on drift, requires a clean follow-up
  replay, and records `projections_consistent`/`projections_repaired` or
  `postcondition_failed`. Receipts now carry optional `target_kind`/
  `target_ref`; the root catalog, role signing allowlist, CLI target builder,
  daemon-client receipt check, and charter action view include both actions;
- L2c adds `RPR-06` and `RPR-07` (ADR-0249, implemented and test-covered, not
  VM-drilled). `RPR-06` removes only `data_dir/sandbox/<session>` after the
  session is terminal, no supervised process remains, a maintenance
  `session:<id>` lease blocks a concurrent run, warm computer/browser helpers
  are stopped, the sandbox root/path are regular directories, the mtime is at
  least 3,600s old, and traversal stays under 100k entries/20 GiB; missing
  scratch records `scratch_absent`. `RPR-07` uses an exact
  `supervised_process` target (`session`, process id, state, command hash),
  requires `restart_on_boot`, refuses live/ambiguous rows, never resets the
  attempt counter, and records honest `restart_scheduled` only after the
  existing bounded restart path accepts the request. The root catalog, role
  allowlist, CLI target builder, daemon-client receipt check, and charter view
  include both;
- L2d adds `RPR-03` and `RPR-05` (ADR-0250, implemented and test-covered, not
  VM-drilled). `RPR-03` targets one exact `session_run`
  (`session`, run id, status `interrupted`, attempt), requires project
  `SessionRunPolicy.auto_resume`, refuses active sessions, live runs, and
  cancelled/superseded/preempted failures, and calls the existing resume
  preflight with the CUSTOS intent id as the operation id. `RPR-05` targets one
  exact `plan_task_retry` (`session`, plan revision, task id, status,
  attempts), requires `auto_retry_failed` and `max_attempts`, accepts only
  interrupted or clearly transient failed tasks, never resets attempts, and
  calls the normal plan retry path. The full L2 catalog is now implemented;
- L3b adds `CTN-03` and `CTN-07` (ADR-0251, implemented and test-covered, not
  VM-drilled). `CTN-03` reuses the exact `supervised_process` target, requires
  a non-terminal row, and calls the existing `ProcessSupervisor::stop` path
  (TERM, 3s grace, existing KILL escalation), which verifies child ownership or
  full PID/start-time/nonce/command-hash identity before signaling. `CTN-07`
  targets one exact `gui_lease` row, refuses an unexpired lease, clears the
  in-memory holder and deletes the SQLite row through the normal GUI release
  path, and verifies the row is gone. The root catalog, role allowlist, CLI,
  daemon-client receipt check, and charter view include both;
- L3c adds `CTN-04`/`CTN-05` (ADR-0252, implemented and test-covered, not
  VM-drilled) and the persistent `custos_containments` registry. `CTN-04`
  quarantines the exact session/branch; `CTN-05` quarantines one exact
  merge-queue entry. Enqueue, retry, and under-lease integration all check the
  registry before Git mutation and fail with `CUSTOS_MERGE_QUARANTINED`.
  `custos.containment.list/clear` and `vp custos-containments` /
  `vp custos-containment-clear --yes` provide bounded inspection and explicit
  operator clearing. Containment rows are operational SQLite state, not
  `db-rebuild` projections;
- L3d adds `CTN-06` (ADR-0253, implemented and test-covered, not VM-drilled)
  and `custos_project_containments`. The `project_dispatch` target freezes new
  admission: `CustosGuard` gates, new prompt starts, and durable run resumes
  return `CUSTOS_PROJECT_DISPATCH_FROZEN`. `custos.project_containment.list/clear`
  and `vp custos-project-containments` /
  `vp custos-project-containment-clear --project ... --yes` provide bounded
  inspection and explicit clearing. Existing in-flight runs are not killed;
  use CTN-01/02/03 for containment;
- project-scoped `REC-03` safe mode (ADR-0254, implemented and test-covered,
  not VM-drilled) upgrades the project containment row to `safe_mode`. It
  blocks admission (`CUSTOS_SAFE_MODE`), merge enqueue/retry/integration, and
  any tool whose permission assessment is not `ReadOnly`; read-only tools stay
  available. It never expires automatically and is cleared through the same
  explicit project-containment clear path;
- daemon-scoped `REC-03` (ADR-0255, implemented and test-covered, not
  VM-drilled) adds one global containment row. It is enforced at the same
  guard/merge/tool points and at the daemon JSON-RPC dispatch boundary, which
  rejects every method outside a conservative read-only allowlist. The
  containment list/clear methods, `custos.action.apply` for signed recovery
  actions, pause/cancel, status/list/get/search/transcript/git-read/
  workspace-read methods remain available. Clear is explicit through
  `custos.daemon_containment.clear` /
  `vp custos-daemon-containment-clear --yes`;
- `REC-04` (ADR-0256, implemented and test-covered, not VM-drilled) takes the
  same daemon target. It lists locally live sessions and calls the normal
  preempt path, falling back to the durable-run cancel path, then records one
  daemon receipt with `status=requested` and
  `postcondition=sessions_stop_requested`. It never signals
  a PID or writes terminal status directly and does not itself block new
  dispatch; pair it with daemon `REC-03` for a persistent fence. Replay by
  intent id is idempotent;
- daemon-side Advanced marker verification (ADR-0257, implemented and
  test-covered, not VM-drilled) moves the canonical marker message and
  signature rule into `vp-protocol`. `CustosGuard::production()` and
  `vp-custos::detect_tier` verify the marker against the sibling
  `keys/install.pub`; an unsigned, tampered, wrong-key, or missing-key marker is
  Observer. The root installer signs through the same function. Test-only
  unsigned fixtures use `CustosGuard::at_unverified`;
- daemon quorum verification (ADR-0258, implemented and test-covered, not
  VM-drilled) carries the root-signed intent in `custos.action.apply`. The
  daemon checks payload↔attestation bindings, validity, canonical intent hash,
  1–8 voting-only distinct roles, published `keys/<role>.pub` key ids, and
  Ed25519 signatures, requiring at least 2 voting roles. The install-key
  attestation is still verified afterward. Role keys are root-published copies;
  ADR-0268 adds a signed `public/keys/key-history.json`, bounded retired-key
  grace overlap, and explicit local revocation. Remote revocation/transparency
  remain open;
- root-owned baseline vault and local generation anchor (ADR-0259, implemented
  and test-covered, not VM-drilled): the installer stores the four helper
  binaries, six plists, install record, and epoch as `0400` content-addressed
  blobs under `vault/blobs`; the mutable audit log is excluded so repair cannot
  erase audit entries, plus a signed
  `vault/manifest.json` and signed `state/anchor.json`. `custos-install verify`
  checks manifest signature, entry path/mode/hash, current source, blob hash,
  anchor generation/epoch, and anchor manifest hash. Legacy installs without
  either file remain valid;
- explicit vault repair (ADR-0260, implemented and test-covered, not
  VM-drilled): `custos-install vault-repair --yes` verifies the manifest, every
  blob, and the anchor before writing, restricts every path to the Advanced
  root/LaunchDaemon/role-state roots, refuses symlinks/directories/non-files,
  and atomically restores drifted/missing sources with manifest mode and
  `root:wheel` ownership. A corrupt blob fails before any write;
- post-repair fixed-service restart (ADR-0263, implemented and test-covered,
  not VM-drilled): `vault-repair --restart-services` maps repaired files to the
  closed CUSTOS service catalog, uses `kickstart` for binaries and
  `bootout`/`bootstrap`/`print` for changed plists, and never accepts an
  arbitrary PID/path. Explicit opt-in, not automatic self-heal; it does not
  restart the VerlinPark daemon/GUI helpers or prove the running image;
- opt-in automatic vault repair (ADR-0264, implemented and test-covered, not
  VM-drilled): `vault-auto-repair --enable` writes a root-owned policy; the
  monitor takes a shared install lock (skipping while an installer holds the
  exclusive lock), runs the verified repair path, optionally restarts fixed
  services, and audits `vault.auto_repaired`. Disabled by default; it can revert
  intentional manual baseline changes. No SQLite/Git/audit repair, no
  VerlinPark daemon/GUI restart, no running-image health proof;
- explicit role-key rotation (ADR-0261, implemented and test-covered, not
  VM-drilled): `custos-install rotate-role --role ... --yes` validates the
  existing seed/public key, writes a new role seed (`0400`, role owner) and
  public key (`0444`, root), republishes `public/keys`, and appends a
  `key.rotated` audit entry. With `--grace-secs 0` old intents fail closed
  immediately; ADR-0268 permits a bounded overlap and writes the signed key
  history. The role daemon needs a restart. The install key/marker/epoch are
  unchanged. Remote revocation/transparency and history-generation
  anti-rollback remain open;
- explicit install-key rotation (ADR-0262/0268, implemented and test-covered,
  not VM-drilled): `custos-install rotate-install-key --yes` replaces the
  install seed/public key, bumps the epoch, rewrites the install record/epoch,
  removes the stale marker, rewrites the signed vault/anchor, republishes
  `public/keys`, writes the signed key history with an optional bounded grace
  window, and audits `install-key.rotated`. SELFTEST-01 must re-sign the marker;
  actions fail closed until then. Remote revocation/transparency and escrow remain open;
  local history-generation anti-rollback checks are implemented;
- isolated Observer socket smoke (2026-12-04): `custosd` ran in a temporary
  data dir with a temporary Unix socket; `custos ping/status/health/charter/
  diagnostics` answered, the empty DB reported `database missing`, and
  `advanced_installed=false`. Diagnostics wrote to the default Downloads
  diagnostics folder and both ZIPs were removed after the smoke. No LaunchAgent
  install, persistent socket/ring, or real project probe was performed, so this
  is not primary-machine Observer acceptance;
- receipt inspection/retention (ADR-0265, implemented and test-covered at the
  store layer, not VM-drilled): `custos.receipts.list` / `vp custos-receipts`
  returns bounded newest receipts with a status filter; `custos.receipts.prune`
  / `vp custos-receipts-prune` deletes older receipts while keeping the newest
  N, with confirm/dry-run. Receipts remain non-event-backed operational state;
  ADR-0269 later adds the evidence mirror, tombstones, `db-rebuild` replay,
  backup inclusion, bundles, and erase/compact; per-status retention and
  secure cryptographic erase remain open;
- manual SELF-04 peer-service restart (ADR-0266, implemented and test-covered,
  not VM-drilled): a signed action targets one of the fixed CUSTOS services
  except the root executor, runs `launchctl kickstart -k` + `print`, records a
  local `requested` receipt and audit. It does not prove health/new PID and does
  not restart the VerlinPark daemon/GUI helpers;
- opt-in automatic peer-role restart (ADR-0267, implemented and test-covered,
  not VM-drilled): the root monitor checks fixed role heartbeats about every
  60s and restarts missing/malformed/non-alive/stale roles with fixed
  `launchctl kickstart -k`/`print`, in-memory cooldown, and
  `peer.restart_requested` audit. A bounded 500ms observation appends
  `peer.restart_confirmed` for a new live pid or `peer.restart_unconfirmed`.
  Heartbeat is a heuristic and confirmation is not a running-image hash or
  start-time proof; cooldown resets on monitor restart;
- the disposable macOS 15 arm64 VM installed the ring (97 checks), kept it
  installed (82 checks), live-applied RPR-01 (`applied` then `replayed:
  true`, lease released, events `session.lease.released` +
  `custos.action.applied`), and live-paused/preempted two sessions with a local
  fake OpenAI-compatible provider (`agent.paused` + `session.preempted`,
  requested receipts, root audit 4 entries); the lease row was later removed by
  the daemon's expired-lease sweep, with the events/receipt as evidence. No
  primary-machine install was performed.

Still open: L4 REC-01/REC-02 are implemented actions,
automatic repair outside the CUSTOS baseline and remote anchoring, a
primary-machine install (not recommended), remote revocation/transparency and
signed/anchored receipt evidence and true
cryptographic erasure (the receipt mirror, retention tombstones, startup
reconcile, and `db-rebuild` replay are implemented by ADR-0269),
running-image/start-time-confirmed peer recovery, deeper daemon-side action
fault injection beyond the implemented transport/receipt matrix, and a live
tool-call success-rate measurement. CTN-01/CTN-02
and REC-04 are cooperative same-daemon actions, not process kills or
distributed containment; REC-04 does not by itself prevent new dispatch. These
are not claimed as implemented.

Verification: `cargo test --workspace --no-fail-fast -- --test-threads=1`
5,129 passed / 0 failed / 6 ignored (79 test binaries); `vp-core` 2,822 lib
(2 ignored); `vp-protocol` 341; `vp-store` 461; `vp-daemon` 97; `vp-cli` 205
+ 10 backup integration + 1 module governance; `vp-custos` 74 lib + 4
observe-CLI + 1 module governance; `vp-custos-root` 106 lib + 3 bin; workspace
clippy and fmt pass. The key-history batch added signed history, bounded
role/install-key grace, explicit local revocation, and daemon/root history
verification (ADR-0268). The receipt batch added scope columns, retention
tombstones, a hash-chained mirror, startup reconcile, `db-rebuild` replay,
backup inclusion, hash-verified bundle export/import, erase/compact, and
status/verify/reconcile surfaces (ADR-0269). The full app
suite passed 793 tests (661 app + 132 helper). The SELFTEST-01, L2a and L3a
drills above were executed in a disposable macOS 15 arm64 VM; the
L2b–L3d/REC-03/REC-04, key-history, receipt, SELF-04, and peer-restart actions
are test-covered only, not VM-drilled, and no primary-machine install was
performed.

## Tool-call reliability hardening (2026-11-29)

The repository has no measured live tool success-rate metric, so this round fixed
deterministic avoidable failures instead of claiming a statistic:

- frozen-schema argument validation runs before duplicate-write/approval/
  contract/effect work; missing required fields, wrong types, invalid enums, and
  closed-schema extras return typed `INVALID_ARGUMENT` with a hint while
  preserving provider history and the repeated-failure guard;
- unknown tool names return `TOOL_NOT_AVAILABLE` with bounded closest-name
  suggestions instead of falling through the External approval path;
- `read_tool_output.output_ref` is accepted as a handle alias;
- `tool_help` recipes/examples were corrected to match the schemas
  (`read_tool_output` paging fields, `run_project_task` no `args`,
  `browser.open`, `coordinate.message`, real `find_references` ids, no
  `tool_help.format`, `git diff` scope/base);
- sibling-tool descriptions and hash/test/path hints were tightened;
- the adversarial corpus now expects mutating `launchctl` blocked.

Verification: `cargo test -p vp-core` 2,775 lib passed / 0 failed / 2 ignored
plus all integration suites; workspace clippy/fmt pass. Limits: the validator is
not a full JSON Schema engine (`oneOf`/`$ref`/`pattern`/`format` are ignored);
tool implementations remain authoritative; no live provider benchmark was run.

## Carried findings from the V1 plan

The following groups are carried from [V1_FINAL_PLAN.md](V1_FINAL_PLAN.md) §6.
They stay `OPEN (carried)` until a dedicated audit records evidence. This
ledger does not claim they are fixed.

- **Data safety/security**: tool-secret redaction; safe shell/fetch defaults
  (shell trust now recorded on project add, ADR-0282); native computer/Code
  Mode experimental gating (implemented as project consent, ADR-0282; live/VM
  acceptance pending).
- **Core runtime**: Auto Budget across TeamPlan Workers/Labour (R2b adds
  token/cost/time request-fit, but first-call pricing, parallel reservation
  accuracy, and live multi-Worker evidence remain open); in-run plan revision;
  source rebuild regression coverage.
- **First-run/local usability**: provider configured without a key; text-only
  probe; wizard without a project; non-Git project add; Git identity preflight;
  New Session Auto cap/provider gate; project removal; wizard/daemon startup
  race; real-machine Keychain/TCC verification.
- **Scale/precision**: 100+ task plans, 8–10 Workers, long DAGs, parallel write
  scopes, merge pressure, conflict handling; long sessions, compaction,
  checkpoint/resume, daemon restart, provider stream failure; performance
  budgets; state-transition fault injection; diagnosability from events.
- **Public release** (after personal V1 stability): version alignment, release
  preflight, signing/verification, clean-Mac install, provider matrix, notices,
  dependency audit, claim reconciliation.

## Verification commands

Rust targeted final (after the last steering guard and P0/R1/R2a/R2b):

```bash
cargo test -p vp-core --lib steering
# 8 passed, 0 failed (includes the 7 operator-route tests and the inspector test)
cargo test -p vp-daemon --bin verlinpadd tests::agent_operator_rpc_tests
# 3 passed, 0 failed (operator route, read-only snapshots, contract override/top-up RPCs)
cargo test -p vp-core --lib engine::resources::tests
# 14 passed, 0 failed (snapshot/readiness/attention/governor/override/top-up/project defaults/lean turn/readiness-dispatch-only/attention batch/cache TTL)
cargo test -p vp-core --lib project_run_policy
# 2 passed, 0 failed (project defaults/override precedence + manifest rebuild)
cargo test -p vp-protocol run_stop_policy
cargo test -p vp-protocol project_and_session_run_policies
# 2 passed, 0 failed (bounded stop policy and project/session rejection)
cargo test -p vp-protocol partial_delivery
# 3 passed, 0 failed (params/record/result round-trip and additive defaults)
cargo test -p vp-core --lib engine::delivery::tests
# 6 passed, 0 failed (confirm/active/imported/empty/complete/bounds/export-import)
cargo test -p vp-protocol rescue
# 3 passed, 0 failed (grant/status params and stable error codes)
cargo test -p vp-core --lib engine::rescue::tests
# 6 passed, 0 failed (eligibility, one-shot reserve release, expiry, bounds)
cargo test -p vp-store --lib
# 436 passed, 0 failed (incl. project RunPolicy round-trip/validation and schema guard)
cargo test -p vp-core --lib agent::auto_budget_runtime_tests
# 27 passed, 0 failed (token/cost/time child request-fit, turn pause/resume, no-progress, wall clock)
cargo test -p vp-core --lib agent::tests
# 368 passed, 0 failed (agent/daemon-agent integration filter)
cargo test -p vp-core --lib 'tools::tests'
# 28 passed, 0 failed (incl. full-hash, scratch env, shell confinement)
cargo test -p vp-core --lib 'permissions::tests::read_only_git'
# 2 passed, 0 failed (absolute read-only git vs clean destructive)
cargo test -p vp-core --lib 'tooling::project::tests'
# 16 passed, 0 failed (incl. bare Python unittest detection)
cargo test -p vp-core --lib 'tooling::files::tests'
# 8 passed, 0 failed (incl. full-hash display)
cargo test -p vp-core --lib 'contract::tests::shell_scratch'
# 1 passed, 0 failed
cargo test -p vp-core --lib 'agent::plan::execute::tests'
# 1 passed, 0 failed (EFFECT_UNKNOWN blocked classification)
cargo test -p vp-daemon
# 54 unit + 1 governance passed
cargo test -p vp-daemon partial_delivery
# 1 passed, 0 failed (RPC record/read/typed confirmation error)
cargo test -p vp-daemon rescue
# 1 passed, 0 failed (RPC preview/grant/typed confirmation error)
cargo test -p vp-cli
# 194 unit + 10 integration + 1 governance passed
cargo test -p vp-cli --bin vp delivery
# 3 passed, 0 failed (CLI parse/--yes/human render)
cargo test -p vp-cli --bin vp rescue
# 3 passed, 0 failed (CLI parse/--yes/human render)
```

Final full workspace after the R2b readiness-cache slice (2026-11-25, healthy
boot):

```bash
cargo test --workspace
# 4,598 passed, 0 failed, 6 ignored
cargo clippy --workspace --all-targets -- -D warnings
# exit 0
```

R2b project policy was 4,559, R2b core before it 4,554, R2a 4,551, R1 4,546.
Full Swift after the slice: 651 (519 app + 132 helper), including the Markdown
transcript renderer, display preferences, attention batch prompt, partial
delivery sheet, rescue reserve surface, and readiness cache path.

The earlier full run before P0/R1 also passed every crate except the daemon
operator test, which was fixed and is covered above. The host XProtect/
`syspolicyd` spin is intermittent and documented separately in
[HOST_SYSPOLICYD_INVESTIGATION.md](HOST_SYSPOLICYD_INVESTIGATION.md); it is a
macOS 27 host defect, not a code failure. The final green run above was taken
on a healthy boot after the recommended conditions.

Swift:

```bash
cd apps/macos && xcodegen generate
xcodebuild -project VerlinPark.xcodeproj -scheme VerlinPark \
  -destination 'platform=macOS,arch=arm64' \
  -only-testing:VerlinParkTests/ResourceGovernorTests test
# 11 passed, 0 failed (top-up decoding/validation, readiness caveats/report)
xcodebuild -project VerlinPark.xcodeproj -scheme VerlinPark \
  -destination 'platform=macOS,arch=arm64' \
  -only-testing:VerlinParkTests/RuntimeReliabilityTests test
# 31 passed, 0 failed (earlier round)
```

Live provider smoke (key from the daemon environment/Keychain only):

```bash
vp --data-dir "$TEMP_DATA" provider-test
```

The live runs are recorded above. They are not a substitute for the full
Rust/Swift suites or for the remaining acceptance scenarios.

### 2026-11-26 runtime efficiency P0

The first live spatial run exposed four runtime costs that are now fixed or
bounded locally:

- **Budget refresh for every role.** `SessionBudget` was built from a run-start
  session snapshot; `before_turn`/`ensure_request_fits` only applied persisted
  top-ups while the Auto runtime was active. Fixed/unlimited Worker/Labour runs
  could therefore keep an old limit and report `session tokens budget exhausted`
  after an operator top-up or `unlimited`. `run_loop_body` now refreshes the
  persisted effective limits at every turn boundary for all roles, and
  `run_agent` applies the starting status to every role. Test:
  `fixed_budget_refreshes_from_operator_top_up_and_unlimited`.
- **Completion reserve cap.** The proportional reserve (default 20%) could park
  a 4M-token session at 3.2M for 800k tokens. Token/time/cost reserves are now
  capped at 200k tokens / 300s / $0.75, so the reserve protects the final
  commit/verify/merge calls without blocking a healthy task. Test:
  `large_fixed_budget_completion_reserve_is_capped`.
- **Delta coalescing.** Provider text deltas were persisted one event per token,
  making the SQLite event log fall minutes behind operator polling. The first
  non-empty delta is flushed immediately for stream-start observability; later
  deltas are coalesced at 8 KiB or 120 ms, and the final `agent.message` remains
  complete. Test: `coalesces_stream_deltas_into_bounded_events`.
- **Output-limit recovery.** A provider `finish_reason=length` used to fail the
  whole task and replay its context. It is now a bounded same-run recovery:
  the runtime emits `agent.output_truncated`, persists a split instruction, and
  continues up to two times. Test:
  `recovers_once_from_a_provider_output_limit_without_failing_the_task`.
- **Bounded writes.** `write_file` rejects a single content payload above 48 KiB
  with a typed `INVALID_ARGUMENT` split hint and supports `append:true` for
  chunked files. Test:
  `write_file_caps_one_call_and_append_builds_chunks`.
- **Finalize window.** Leader/Worker/Labour runs receive one persisted
  `agent.finalize_nudge` message during the last 3–6 turns, asking them to stop
  exploring, run the bounded check, and commit. This is advisory; it does not
  auto-commit. Test: `injects_a_finalize_nudge_before_the_turn_limit`.

- **Soft context budget.** `RoleModelConfig.context_budget` (optional) now
  moves the compaction threshold to 90% of that soft target while the hard
  request limit remains the model window minus output/framing reserves. This
  lets a 1M-token model keep its capability but have Worker/Labour sessions
  compact around 59k instead of growing a 70k active context across hundreds of
  calls. Test:
  `soft_context_budget_moves_threshold_not_the_hard_window`. The field is
  optional and default-off, so operators must set it per role.
- **Plan scope cap.** `validate_team_plan` now rejects more than 8 acceptance
  items per task (and empty/over-300-character items); the schema advertises
  the same bound. This prevents a single task from carrying the 22-item scope
  that made the live T1 run so expensive. Test:
  `rejects_plans_with_more_than_eight_acceptance_items`.
- **Optional-lock noise.** Worktree and `git` tool commands now set
  `GIT_OPTIONAL_LOCKS=0`; the shell sandbox already disabled `gc.auto`. This
  removes the non-fatal `packed-refs.lock: Operation not permitted` warning on
  a read-only project root.

A small live smoke after the slice used a fresh temp daemon and the `PDfuji`
project: one task `smoke-file`, a Worker `write_file` of
`site/xeno-smoke/hello.txt`, a Verifier approval, and an Integrator merge
(`cc3cbed` worker commit, `dcdcbc1` merge). The task completed; session cost was
about 287k tokens, and the session reached idle after a top-up. This confirms
the new runtime path still completes a real four-tier task; it does not
exercise the 64k context target or a mid-run budget top-up by itself. The
`packed-refs.lock` stderr warning still appeared even with
`GIT_OPTIONAL_LOCKS=0`/`gc.auto=0`; it remains cosmetic here but needs a
focused Git-ref test.

Local verification after this slice: `cargo test --workspace` 4,702 passed /
0 failed / 6 ignored; Swift `xcodebuild test` 659 passed / 0 failed;
`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
and `swiftformat --lint` pass. The reserve caps are constants for this slice
rather than project-configurable; the finalize nudge is not a hard finalize;
event deltas still persist in SQLite but are bounded; and per-task tool-call
budgets, the deterministic browser probe, and default per-role context budgets
remain open.

### 2026-11-26 live DeepSeek PDfuji retry: harness fixes, partial E2E

A real `deepseek-flash` run against the `PDfuji` project exposed four harness
defects and one still-open budget/governor problem. The fixes in this round are
locally test-covered but the live acceptance path is not complete.

- The daemon was configured to a 1,000,000-token context window, 16,384 output
  tokens, 40 turns, and unattended approvals. A new
  `agent.runtime_config.set` RPC (and `vp runtime-config-set`) changes these
  without rebuilding the provider, so an env-only or Keychain-backed key is not
  lost. The GUI approval-mode action also uses a dedicated RPC now instead of
  re-running provider configuration.
- `submit_team_plan` validation errors are now typed `INVALID_ARGUMENT` with a
  field-specific hint, and the schema explains that writing tasks need
  `profile="coding"` while verification tasks are read-only with an empty
  `write_scope`. The live Leader submitted a valid one-department plan on the
  first attempt of the retry.
- A repeated-tool-failure guard stops a run after three consecutive
  deterministic plan/verdict failures (six for general tools) and records
  `agent.tool_failure_loop`; a regression test covers three invalid
  `submit_team_plan` calls.
- Resume now normalizes incomplete provider tool history: missing results for
  an interrupted assistant `tool_calls` turn are synthesized in memory and
  orphan tool messages are dropped. This unblocked a session that had been
  poisoned by a cancellation and then rejected by the provider with HTTP 400.
- Live plan execution started, the Worker wrote the four `site/xeno/` files,
  passed a bounded local check, and committed exactly those four files
  (`2e30b38`). The Verifier then started but failed at the session budget
  boundary; no merge queue entry or session-branch integration was produced.
- The run still burned far more input tokens than a small static site should
  need, and the finalize loop repeatedly hit completion-reserve pauses. Setting
  the session budget or unlimited mode during an active plan run did not
  reliably take effect for that run; the site was preserved and visually
  reviewed, but the live Verifier/Integrator path remains open. Do not claim a
  successful four-tier merge from this run.

Local verification for the harness fixes: `cargo test --workspace` 4,694
passed / 0 failed / 6 ignored; Swift `xcodebuild test` 659 passed / 0 failed;
`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
and `swiftformat --lint` passed. The built site was copied to the target
project's `site/xeno/` for visual review and is not part of this repository's
commit.

### 2026-11-26 live PDfuji spatial-instrument run (completed E2E)

A second real `deepseek-flash` run on the `PDfuji` test project completed the
four-tier path with a deliberately non-human spatial output.

- Session `01a21441-936c-728a-8f90-232468cfffa1`, temporary data dir
  `vp-live-xeno2`. Runtime was 1,000,000 context tokens, 32,768 output tokens,
  60 turns, unattended approvals, and session-unlimited after the completion
  reserve paused the run.
- Plan: one Manager department `xeno-spatial` and one coding task `T1`
  (`write_scope: site/xeno/`). No separate verification plan task.
- The Manager/Worker produced the chamber, core, spine, console, CSS, and
  seven strata. A Labour agent (`xeno-instrument-js`) wrote the 30 KB
  behavioural script and browser-tested language switching, keyboard digits,
  and linear mode. The final Worker hit max turns before committing the last
  three files, so the task was revised to a finalize-only objective; the next
  Worker committed them without rewriting the design.
- Commits: `40efe88` (script.js), `bdce113` (index.html, style.css,
  README.md), merge `c5ae960` into the session branch. The Verifier returned
  `APPROVED` with `merged: true`; the deterministic Integrator recorded
  `merged; diff check passed`; task `T1` is `completed`.
- A visual review found two responsive issues: the fixed mobile console could
  cover the last line of a stratum at 360px, and the English facet values
  collapsed into narrow stacks on desktop. A second plan revision added task
  `T2` (dependency `T1`, same write scope); it changed only `style.css`
  (commit `dc14a34`, merge `42eba28`) and the Verifier again returned
  `APPROVED` with `merged: true`. `T2` is `completed`. The final desktop
  (1400×900) and narrow (460/360px) reviews show the single-viewport model
  preserved, the bilingual toggle persisting, the linear fallback working, and
  the dossier links returning HTTP 200 when served beside the existing tree.
- An automated headless-Chrome CDP smoke test at 320×568, 360×800, and
  1400×900 passed: no console errors, 7 strata, 137/137 `data-en`/`data-zh`
  nodes, mobile lens `overflow-y: auto` with the bottom scroll position reached
  (348/448px of scroll room at 320/360), EN/中文 persisted under `xeno.lang`
  across reload, linear mode exposed all 7 strata, desktop facet values stayed
  on one line (138–207px wide, 18px high), and `scrollWidth == viewport` at
  320 and 1400. Linear mode is intentionally session-scoped rather than
  persisted; the README only promises language persistence.
- Output: single-viewport irregular lens, orbital core/canvas field, numbered
  glyph spine, floating console; seven strata (Signal, Profile, Mechanism,
  Containment, Lattice, Log, Provenance); EN/中文 copy with 137/137
  `data-en`/`data-zh` pairs; spatial and linear modes; native `<details>` log;
  no external fonts, images, CDNs, trackers, or network requests. The five
  host-relative dossier links returned HTTP 200 when served beside the
  existing `site/dossier.html` tree.
- Live cost was very high: about 15.1M input / 266.7K output tokens across
  T1 and T2. Most of it was exploratory browser testing, repeated budget
  pauses, and the finalize retry. This run is evidence that the path can
  complete, not an efficiency claim.
- The target project `/Users/apple/orca/projects/TEST` was not modified in
  this round; the successful output lives in the VerlinPark session worktree
  and session branch, not in the target repository.
- The initial Verifier flagged narrow desktop facet wrapping and the mobile
  console overlap; `T2` fixed both. Remaining non-blocking notes: the skip
  link, noscript note, and four aria labels are English-only; dossier
  fact-to-source tracing was not re-checkable from the task worktree. These
  are open polish items, not completion claims.

## Release hardening (2026-11-27)

### Closed in this batch

- **Project add accepted non-Git/empty directories.** `Engine::preflight_project`
  now requires a canonical Git repository root, at least one commit, and
  configured `user.name`/`user.email`; the daemon `project.add` RPC runs it
  before inserting a row. Tests: four `vp-core` preflight tests plus
  `project_add_rejects_a_non_git_directory_before_insert`.
- **Remote provider without a key appeared configured.** `AgentService::from_env`
  now trims/filters empty keys and returns `unconfigured` for a non-loopback
  endpoint with no API key; loopback endpoints remain usable without one.
  Tests: `identifies_loopback_endpoints` and
  `remote_provider_requires_an_api_key`.
- **Text connectivity did not prove tool calling.** `agent.probe.tools` /
  `vp provider-test --tools` sends one explicit `probe_echo` tool request and
  reports whether the model emitted the expected call. It performs no local
  tool execution. Tests: `tool_probe_requires_the_expected_tool_call` and
  `tool_probe_reports_text_only_providers`. Live DeepSeek validation
  (2026-11-27) returned `tool_calling=true`, `tool_name=probe_echo`, 411 ms;
  the key came from the environment and was never written to disk.
- **Doctor lacked Git and shell-trust readiness checks.** `server.doctor` now
  reports `git projects` and `shell trust` rows; the latter warns while a
  project still uses the permissive default (`network=allow`, no read jail).
- **First-run setup could claim connected without a project or a probe.** The
  wizard now requires an added project, an explicit shell trust decision
  (hardened recommended), and a successful live `agent.probe` before Continue.
  It also runs the one-call `agent.probe.tools` check and labels tool calling
  as verified or unverified; unsupported tool calling is never silently called
  "connected". A daemon configured from the environment can be probed with
  **Test current provider** without rewriting its key. Session creation is also
  blocked until a provider is configured.
- **Wizard startup raced the daemon.** First-run now waits a bounded time for
  the local daemon, shows connection state, and provides an explicit Retry that
  cancels automatic backoff; setup controls stay disabled until connected.
- **The first-run shell decision was implicit.** The wizard offers hardened
  shell access (network deny plus HOME/volume read jail) by default and standard
  access as an explicit opt-in; the policy is applied as soon as the project is
  added, and again on finish if the toggle changed. `vp project-add
  --hardened-shell` applies the same policy from the CLI.
- **No scripted backup/restore drill.** `scripts/backup-restore-drill.sh` seeds
  a real daemon data directory, adds a Git project with `--hardened-shell`,
  checks the persisted shell policy, then proves v1 ZIP and signed/encrypted
  repository (v3) restore round trips and project-row equality. Run with
  `just backup-drill`; `just release-preflight` includes it.
- **Tool/approval secrets could be persisted.** A deterministic,
  persistence-boundary redactor now sanitizes `tool.started`/`tool.finished`
  payloads (including the journal path), approval event/row input, URL query
  credentials, cookie headers, bearer/JWT/provider token shapes, and
  assignment-shaped secrets. Execution arguments, effect probes, contract
  checks, and journal fingerprints still use the real input. Tests:
  `crates/vp-core/tests/secret_redaction.rs` plus the redaction unit tests.
- **No packaged DMG verification.** `scripts/package-release.sh` produced a
  universal (x86_64/arm64) `0.1.0-dev` DMG with the bundled daemon, CLI,
  remote helper, and CUSTOS binaries, ad-hoc signed. `scripts/verify-dmg.sh` /
  `just verify-dmg` verified its checksum, image, app/helper layout, packaged
  `vp`/`verlinpadd`/`custos`/`custosd` entrypoints, and code signature without
  installing it. The final DMG was rebuilt after the Python-cache, operator-owned
  turn ceiling, task-aware completion-reserve, shell-analysis, clean live
  two-task validation, supervisor-delegated approvals, live 10-task scale/crash
  recovery, contract-cwd/lease-recovery, CUSTOS Observer gate/root-selftest,
  tool-call schema-hardening, the CUSTOS admission-gate/SELFTEST-installer,
  L2a RPR-01, L3a CTN-01/CTN-02, and setup-card changes and reverified; SHA-256
  `56adbecac848e91a341d6812d5de05d362d3a630793313cc80056845b523f852`.
  This is not Developer ID signing or notarization.
- **A bad project entry could not be removed.** `project.remove` /
  `vp project-remove --yes` removes only an empty project (no sessions,
  identities, workspaces, or intake tasks), refuses without explicit
  confirmation, never deletes repository files, and clears the manifest when
  the last project is removed. The Rail project menu exposes the same action
  with a confirmation alert. Tests:
  `removing_an_empty_project_clears_the_manifest`,
  `removing_a_project_with_sessions_fails_closed`, and
  `project_remove_requires_explicit_confirmation`.
- **No bounded scale/fault harness.** `vp bench scale` validates and completes a
  100-task/10-Worker plan through the real TeamPlan validator and task
  scheduler projection, and `vp bench fault` covers two real fake-provider
  runtime faults (pre-output stream failure, truncation, cancellation) plus two
  explicitly labeled harness models (duplicate-call replay and batch abort).
  This is CI-scale structural evidence, not the Phase 2 live 10-Worker/soak
  proof.

SEC-PERSIST is closed for V1 personal-coding scope by ADR-0283/0284 with
explicit non-goals: A-class execution inputs (provider-facing messages, tool
calls, artifact/source bytes, spill output, mailbox/steering/questions/memory/
compaction summaries) are not redacted because they are read back by the
provider or resume path; legacy rows, bundles, and backups are not rewritten;
and matching is pattern/key based, not entropy detection. The read-only
exposure audit reports credential-shaped content without returning it; the
project acknowledgement records the residual. Native computer and Code Mode
require explicit project consent (ADR-0282; live/VM acceptance pending), and
`project.add` records hardened-or-standard shell trust (ADR-0282). Keychain/TCC
first-run still needs a real-machine pass, and the scale/fault harness does not
replace live multi-Worker, merge-conflict, daemon restart, or 72-hour soak
evidence. The live DeepSeek run is one small session, not that scale/soak
evidence.

### Evidence run (2026-11-29/30)

| Check | Result |
|---|---|
| `cargo test -p vp-core --lib` | 2,798 passed / 0 failed / 2 ignored |
| `cargo test -p vp-core --test secret_redaction` | 3 passed |
| `cargo test -p vp-bench` | 160 passed / 1 ignored |
| `cargo test -p vp-cli` | unit + integration suites passed |
| `cargo test -p vp-daemon` | 74 passed plus module governance |
| `cargo test -p vp-protocol` | 324 passed |
| `cargo test -p vp-store` | 444 passed plus module governance |
| `cargo test -p vp-custos` | 73 passed |
| `cargo test -p vp-custos-root` | 72 lib + 2 bin passed |
| `just backup-drill` | v1 ZIP plus signed/encrypted repository restore passed |
| `vp bench scale` | PASS, 100/100 tasks, 10 batches, peak 10 |
| `vp bench fault` | PASS, 5/5 cases, 3 real fake-provider runtime cases |
| CUSTOS SELFTEST + L2a + L3a archive | `dist/custos-advanced-selftest-0.1.0-dev-arm64.tar.gz` (SHA-256 `ce08fe17b576ebc5401b0f938ca2782f9d85a2ae863c3ceedede4203b03c9660`); macOS 14.0 target; `--keep-installed` |
| CUSTOS SELFTEST-01 VM drill | PASS 97 checks / 0 failed in a disposable macOS 15 arm64 VM; installed and uninstalled; evidence `dist/custos-selftest-evidence.tgz` (SHA-256 `27698572c90f5897210baf46dd73861e07acc923f91949e537e985b62cc7cac7`); no primary-machine install |
| CUSTOS L2a RPR-01 VM drill | ring kept installed (82 checks), then live `applied` + `replayed: true`, lease released, events `session.lease.released` + `custos.action.applied`, root audit 4 entries; evidence `dist/custos-l2-evidence.tgz` (SHA-256 `07fef1ccde334719df0b64da6639d18a3f7c815066a69d3fa3873a20bfd93b5e`); no primary-machine install |
| CUSTOS L3a CTN-01/CTN-02 VM drill | ring kept installed (82 checks), local fake OpenAI-compatible provider kept two sessions live; `CTN-01` paused one (`agent.paused`) and `CTN-02` preempted the other (`session.preempted`), both receipts `requested`, root audit 4 entries; evidence `dist/custos-l3-evidence.tgz` (SHA-256 `2f56bd4bf65754fdfa07983e663cc813063075505cad9d67cdb28adb986b38c4`); no primary-machine install |
| `cargo clippy ... -D warnings` | passed |
| `swiftformat --lint` | passed |
| `just release-preflight full` | passed after the CUSTOS L3a batch (4,999 Rust; 572 app + 132 helper Swift) |
| `cargo test --workspace` | 4,999 passed / 0 failed / 6 ignored |
| `xcodebuild test` | 572 app + 132 helper passed |
| `scripts/package-release.sh` | DMG created (universal, ad-hoc signed) |
| `just verify-dmg` | checksum, image, helpers, layout, signature passed |
| live DeepSeek smoke | provider probe + `tool_calling=true`; full E2E idle; 93.85% cache hit |
| live GUI smoke | wizard probe/tool calling, hardened trust, write_file idle, denied host-state shell |
| live multi-agent plan | T2 merged via Verifier/Integrator; T1 verified but blocked by effect receipts; cache fixes added |

### Evidence run (2026-12-04, CUSTOS L2b–L3d/REC-03/REC-04/marker/quorum)

| Check | Result |
|---|---|
| `cargo test --workspace --no-fail-fast -- --test-threads=1` | 5,129 passed / 0 failed / 6 ignored (79 test binaries); two unrelated `vp-store` timing tests flaked only under parallel load and pass alone |
| `vp-core` lib | 2,822 passed / 2 ignored |
| `vp-protocol` | 341 passed |
| `vp-store` | 461 passed plus module governance |
| `vp-daemon` | 97 passed plus module governance |
| `vp-cli` | 205 unit + 10 backup integration + 1 module governance |
| `vp-custos` | 74 lib + 4 observe-CLI + 1 module governance |
| `vp-custos-root` | 106 lib + 3 bin passed |
| `xcodebuild test` | 661 app + 132 helper passed, including 31 receipt model/protocol/imported-bundle tests and 9 prompt/schema profile tests; SwiftFormat passed |
| CUSTOS L2b–L3d/REC-03/REC-04/marker/quorum/vault/rotation/key-history/receipts/faults/SELF-04 | `RPR-02`–`RPR-07`, `CTN-03`–`CTN-07`, project+daemon `REC-03`, `REC-04`, verified Advanced marker, independent daemon 2-of-3 quorum, baseline vault/anchor, explicit vault repair + fixed-service restart, opt-in automatic repair, explicit role/install-key rotation with signed key history/bounded grace/local revocation/signed pending-rotation journal recovery/history-generation anti-rollback, receipt inspection/retention plus the hash-chained evidence mirror/tombstones/startup reconcile/`db-rebuild` replay/backup inclusion/hash-verified bundle export-import with content-addressed imported files/imported list-prune retention/erase-compact and the read-only Manage Dash receipt card with filter/window/detail, a transport/receipt fault-injection matrix, manual SELF-04 peer-service restart, and opt-in automatic peer-role restart implemented and test-covered; no VM drill, no primary-machine install |
| `cargo fmt --check` / full clippy | passed |

Earlier batches hit a pre-existing timing flake in
`tool_output_prune_dry_run_preserves_rows_and_blobs`; this batch's first
parallel run hit
`store::employment::retirement_proposes_but_never_fires_and_requires_approval`
(`Option::unwrap` on a missing performance row). Both passed alone and the
clean full rerun above passed. No production behavior was changed for these
flakes.

The first preflight run exposed one load-sensitive ACP WebSocket timeout
(20s) and two locale-dependent Swift assertions. The timeout was raised to 60s
and the assertions now compare localized strings; the clean rerun above passed.
This is still not Developer ID signing/notarization or a live soak run.

### Live DeepSeek validation (2026-11-27)

Environment-only key; no key was written to the repository, events, logs, UI,
or this document. `scripts/live-smoke-deepseek.sh` now also runs the explicit
tool-calling probe.

- Provider stream and full Leader→`write_file`→idle session passed.
- `vp provider-test --tools`: `tool_calling=true`, `tool_name=probe_echo`,
  latency 411 ms, first token 411 ms.
- Small live cache-bench (4 turns, ~4.7k–4.9k input tokens): 95.07–96.83% hit;
  this is a small-prefix smoke, not the 99.5% long-prefix acceptance target.
- Full session usage: 5 calls, 64,919 input, 1,275 output, 60,928 cache-read
  tokens, **93.85%** cache hit; final status `idle`; `LIVE_SMOKE.md` matched
  `live provider smoke ok`.
- The small cache-bench was capped at $0.05; the full session used the script's
  120k token / 300s budget.

### Live GUI validation (2026-11-27)

Real Debug app instance with an isolated `VERLINPARK_DATA_DIR` and a temporary
Git repository; the existing app instance and owner data were untouched. The
API key was passed only in the daemon/app process environment, never stored by
this test.

- First-run wizard: **Test current provider** (new button added from this
  smoke) completed the live text probe at 780 ms / 1 chunk / 737 ms first
  token and reported **Tool calling supported · probe_echo**.
- Project selection through the native `NSOpenPanel` succeeded; the project
  preflight rejected the parent folder and accepted the actual Git root.
- Hardened shell trust was selected and shown in the final setup summary.
- GUI session 1: Leader used `write_file` and finished `idle`; the worktree
  `GUI_LIVE.md` contained exactly `gui live smoke ok` (18 bytes, SHA-256
  `1b6db0b8…399731`), and the source checkout stayed unmodified.
- GUI session 2: a shell command writing outside the worktree raised a
  `HOST_STATE` approval card. The first approval was recorded as `approved`,
  but the shell sandbox still blocked the `/tmp` write, proving approval does
  not widen the sandbox. The Leader retried with a modified command; that retry
  was denied in the GUI, the UI showed `DENIED` and `PERMISSION_DENIED`, the
  command did not run, and the session returned to `idle`.
- Temp app data/repository were removed and the onboarding preference was
  restored after the test.

### Live multi-agent plan validation (2026-11-27)

A real DeepSeek two-task plan was created through the GUI in an isolated repo.
This is partial evidence, not a clean two-task merge:

- **T2 merged end-to-end**: Worker commit → independent Verifier approval →
  `merge_queue.enqueued` → `integrator.started` → `merge_queue.updated` and
  `plan_task.finished` with `merged: true` (session branch commit `d4dc6f4`).
- **T1 verified, not merged**: the Verifier approved the isolated T1 commit
  (`60d4a32`) with the correct `app/calc.py` diff, but integration was blocked
  by `EFFECT_UNKNOWN` receipts from approved scratch shell probes. The Leader
  asked the operator with bounded options; effect reconciliation and an answer
  were recorded, then the Leader hit a legacy **20-turn cap** before retrying T1. That hidden default is now removed; turn ceilings are opt-in.
- A fresh T1 retry exposed generated `app/__pycache__/calc*.pyc` as a
  write-scope violation. Two bounded fixes were added and unit-tested:
  - Contract shell analysis no longer treats `rm -rf` of `__pycache__` /
    `.pytest_cache` / `.mypy_cache` / `.ruff_cache` / `.pyc` inside the
    worktree as destructive or out-of-scope, and permits `mkdir` of an
    ancestor directory of an allowed path.
  - Worker commit/scope checks ignore generated Python caches; `git add` no
    longer stages them, so a test-generated `.pyc` cannot fail integration.
- **Scratch aliases, heredocs, and copy sources are fixed locally.**
  ADR-0238 resolves chained `NAME="$VERLINPARK_SCRATCH/..."` aliases and
  `D=$(mktemp -d "$VERLINPARK_SCRATCH/...")`. ADR-0239 strips quoted heredoc
  bodies (fixture data is not a command), keeps unquoted bodies for the
  substitution scan, and skips `$()`/backtick substitutions as a unit so
  `PYTHONPATH="$(pwd)" python3 ...` classifies as a workspace write. ADR-0240
  treats `cp`/`install`/`ln` sources as reads and only the destination as a
  write, so `cp -R app tests "$VERLINPARK_SCRATCH/..."` is not an out-of-scope
  write; `mv` keeps the conservative all-args rule. Unknown variables, `$HOME`,
  traversal, and arbitrary host paths remain conservative. A 200k live rerun
  confirmed the heredoc/PYTHONPATH verification command is a workspace write
  with no approval; it then failed honestly at the hard token cap before
  commit, not through a false reserve pause. A 1M live run is the next check.
  A subsequent 1M attempt surfaced the `cp` source/destination false positive
  and was stopped before deciding its approval. ADR-0240 was then exercised by
  the clean two-task rerun below. A further 1M attempt surfaced
  that `find . ... -exec rm -rf {} +` was classified as a worktree-root
  host-state write; ADR-0241 now treats the find root as a traversal scope,
  assesses `-exec` through the normal shell analyzer, and keeps outside roots
  escalated. The next 1M attempt then surfaced `rm ... 2>&1` being parsed with
  `2>&1` as a path target; ADR-0242 strips redirection tokens from contract
  argument checks while the separate redirect audit still enforces scope. The
  next attempt used `D=$(mktemp -d)` without a template; plain `mktemp` now
  resolves to the exported `$TMPDIR` (ADR-0238 follow-up). A later attempt
  surfaced `python3 -c "print(repr(open(...)))"` being misread as the `open`
  host launcher; ADR-0243 now splits parentheses only at shell boundaries. A
  Verifier `for` loop then exposed interpreter `-c` code being re-parsed as
  shell (`print('$variant', ...)`); ADR-0243's follow-up skips that re-parse
  and keeps the bounded interpreter markers. The clean two-task rerun above
  exercised all of these paths.
- **Mid-plan pause/verification loss was not reproduced in the deterministic
  path.** `a_paused_plan_worker_still_verifies_and_merges_completed_work`
  pauses a two-task plan while a Worker is between its write and final turns,
  resumes, and asserts both tasks are verified by distinct Verifier agents and
  merged. The reported live sequence could not be replayed because that
  isolated data directory was removed, so this is a regression test for the
  invariant, not proof that the original live state is fully explained. A plan
  run that defers new work at dispatch now reports `Plan deferred: N task(s)
  remain undispatched` instead of `Plan complete`; the pending rows stay for
  the project scheduler or an explicit resume-plan. The legacy hidden 20-turn
  cap was removed in ADR-0236: per-run ceilings are now operator-owned
  (`VERLINPARK_MAX_TURNS`, `runtime-config-set --max-turns`, or Auto Budget)
  and default to none. Completion reserve is task-aware (ADR-0237): active work
  may finish and pending critical-path p90 drives the reserve.
- The plan run used the live key in the daemon environment only; the key was
  never stored in the repo or session data.

### Supervisor-delegated approvals (2026-11-28)

Routine approval fatigue is now handled by the requesting agent's supervisor
instead of the operator (ADR-0244):

- **Asset-risk gate first.** `Destructive`, hardware/disk/firmware/power,
  keychain/credentials/cloud logins, force-push, host-system commands, native
  `computer`, sensitive browser, mutating MCP, remote ACP, and `remote_*`
  requests always create a normal pending operator approval.
- **Hierarchy.** Non-asset requests route to the nearest ancestor agent
  (Labour→Worker, Worker→Manager, Manager→Leader; Verifier/Scout to their
  manager). Leader, missing parent, lookup failure, or disabled delegation
  falls back to the operator.
- **Bounded reviewer.** One tool-less provider call, `temperature=0`, 256
  output tokens, 20s timeout, redacted/bounded input preview, JSON
  `{decision,reason}`. The reviewer cannot execute the action or approve a
  blocked/denied request. Insufficient budget, provider failure, timeout, or
  invalid JSON leaves the approval pending for the operator.
- **Audit.** `approval.review.started|decided|failed` events carry
  reviewer/decision/tokens/latency without raw input or secrets; review usage
  is recorded as untasked coordination cost. The approval reason includes
  `[delegated to <role> <name>]`.
- **Default on.** `VERLINPARK_DELEGATE_APPROVALS=0/false/off/no/disabled`
  restores user-only approvals; `agent.info` exposes the setting. Test harnesses
  set it off so scripted providers are unaffected.
- **Dialectical reasoning.** The reviewer prompt requires the strongest
  counterargument; the shared agent prompt now asks every agent to consider the
  task owner, operator/asset owner, security, maintainability, and failure
  modes, and to report dissenting evidence.
- **Tests.** Asset classification, supervisor selection, reply parsing, prompt
  safety, and a real Leader→Manager→Worker Strict-mode write that the Manager
  approves, after which the Worker is verified and merged without operator
  action.

Limits: the reviewer is an LLM and can be wrong or prompt-injected; the asset
classifier is a bounded heuristic; reviewer identity is in events and the
approval reason, not a dedicated approval row column/UI; ACP permission
bridges and remote approvals remain user-owned; review adds one provider call per delegated approval; this
does not replace the sandbox, contract, effect, Verifier, or Integrator gates.

### Live 10-task scale and crash recovery (2026-11-28)

- Isolated DeepSeek `deepseek-flash` run: one department `impl`, exact 10-task
  TeamPlan T01–T10, 10 disjoint write scopes, 8M fixed budget, hardened shell,
  task scheduler off.
- Initial batch: **10 concurrent Workers** (peak 10 before the first crash).
  Result: **10/10 plan tasks completed, 10/10 merge-queue entries merged, 10
  merge commits, 10/10 unit tests passing, 0 unknown effect receipts** (41
  done). 343 provider calls, 5,462,152 input / 115,961 output tokens,
  5,060,864 cache-read (92.65%); 2.42M of 8M budget remained.
- 21 Worker spawns across retries, 5 durable runs interrupted, wall clock
  2,784s including three `kill -9` restarts and operator decisions. This is not
  a clean uninterrupted throughput benchmark.
- Crash path: the first `kill -9` left the session `running` because its
  unexpired lease looked foreign and `resume-plan` refused. ADR-0245 releases
  an unexpired lease only when its `instance_id:pid` matches the persisted
  daemon identity and the PID is dead. After that fix, restarts marked the
  session failed, plan tasks interrupted, and `resume-plan` completed the
  remaining tasks with no duplicate merge entries.
- 10 approvals were denied during the run: malformed comma-separated cleanup,
  `/tmp` copies, `${VERLINPARK_SCRATCH:-$TMPDIR}`/chained-mktemp/cwd shapes
  before the fixes, and approval timeouts. The asset gate correctly kept these
  out of delegated review; this is model/tooling friction, not a merge failure.
- Limits: one host, one session; no live merge-conflict injection, no 72h soak,
  and no 10-Worker GUI observation. The wall clock is not a throughput claim.

### Live supervisor approval validation (2026-11-28)

- Strict-mode one-task plan (1.5M budget, hardened shell, scheduler off): T1
  merged commit `65ac7f8`, tests passing.
- **7/7 supervisor reviews returned a valid decision, 0 failed** (5 approve,
  2 deny). Reviewer latency 984–3,804ms (average 2,185ms); 7,477 input / 2,560
  output reviewer tokens. Whole run: 33 calls, 361,344 input / 11,644 output,
  87.46% cache hit.
- The Manager denied a Worker's `git status` through shell (narrower `git` tool)
  and a Verifier inline-code command; both agents adapted and the task still
  merged. One Leader Strict approval had no supervisor and was manually
  approved, demonstrating the user fallback.
- The 10-task run's two review failures were the pre-fix 256-token truncation;
  the 768-token + `review_approval` tool-call path has now been exercised live
  with zero failures.

### Clean live two-task plan rerun (2026-11-28)

After the shell-analysis fixes above, an isolated DeepSeek `deepseek-flash`
run completed both tasks end-to-end:

- Fixed 1.5M token / 1800s session budget, hardened shell, task scheduler
  disabled; provider key was environment-only.
- T1 (`app/calc.py` + `tests/test_calc.py`) and T2 (`app/greet.py` +
  `tests/test_greet.py`) ran as Workers, each delegating to Labour; two
  distinct Verifiers approved, and the deterministic Integrator merged both:
  T1 commit `0da7953`, integration `4eee490`; T2 commit `2154a65`, integration
  `4809f77`.
- Merge queue: 2/2 `merged` with `diff check passed`; plan tasks: 2/2
  `completed`; all agents idle; the session worktree has both modules and both
  test files, and `python3 -m unittest discover -s tests -v` passes 4/4 tests.
- Effect receipts: 0 `unknown`, 9 `done`; no merge block. Exactly one approval
  was denied: a Verifier's `mktemp -d /tmp/t1verify...` copy. `/tmp` is outside
  the shell sandbox and the Verifier adapted to complete T2.
- 67 provider calls, 941,744 tokens spent of 1.5M (558,256 remaining), 895,232
  cache-read input tokens (~96.8% cache hit).
- The run exercised the heredoc/`PYTHONPATH`, `cp` source, `find -exec`,
  `2>&1`, plain `mktemp`, `open(...)` one-liner, and Verifier `$variant`
  fixes with no host-state approval loop and no unknown-effect merge block.
- This is a clean two-task merge, not Phase 2 10-Worker/soak/performance
  evidence, and this run did not use the GUI.
- **The completion reserve was blind to remaining work.** ADR-0237 makes it
  task-aware: a session with no pending non-running task gets a zero
  future-work reserve so the active task can finish; pending critical-path p90
  estimates drive the token/cost reserve; missing estimates or no TeamPlan
  fall back to the proportional reserve. The allocation preview is computed
  only when the proportional rule would already pause, and decision details
  expose the reserve source and p90. Tests:
  `pending_critical_path_p90_can_drive_the_completion_reserve`,
  `running_work_does_not_pause_on_the_completion_reserve`, and
  `critical_path_p90_can_replace_or_tighten_the_proportional_reserve`.

### Session repro manifest and prompt/schema profile (2026-12-06)

- `session.repro` / `vp repro` composes a bounded read-only inputs manifest
  from existing projections: runtime/policy/prompt/tool hashes and
  compatibility, branch base/head, provider and per-role model plus
  pricing-presence booleans, budgets, event/usage/artifact counts, and the
  objective SHA-256. It appends no event, calls no provider, creates no
  worktree, and never includes the goal text, prompt, file content, absolute
  worktree path, or raw prices.
- `session.export` bundles carry the same optional `repro` field; older bundles
  decode without it, and the manifest is labeled `inputs_only`, not replay
  authority.
- The Efficiency card renders the read-only `session.cache.plan` profile
  (system vs tool-schema token estimates, stable-prefix chars, derived volatile
  section share, top sections, tool-bundle counts/target, TTL, breakpoints)
  without a provider call or mutation.
- Limits: prompt hashes exist only when `context.prompt_prefix` was observed;
  role pricing is reported as presence only; a worktree head can be
  unavailable; there is no deterministic replay, full artifact capture,
  cross-session manifest, or signed attestation.
- Evidence: 5,129 Rust passed / 0 failed / 6 ignored; `vp-protocol` 341;
  `vp-core` 2,822 lib (2 ignored); `vp-cli` 205 unit; `vp-daemon` 97; Swift
  793 (661 app + 132 helper).

### Read-only adaptation ledgers (2026-12-06)

- `session.insight` / `vp insight` composes roundtable, Scout, progress,
  plan-revision, usage, task, Verifier, and merge evidence into an advisory
  deliberation/team health ledger. Deliberation tokens are Manager+Scout
  input+output; the plan-after-deliberation flag is temporal only.
- Each roundtable round emits a hash-only `manager.roundtable.round` receipt
  with proposal-set hash, changed-from-previous, plan revision, position chars,
  and the Manager usage delta for that round. `session.insight` exposes
  per-round change/repeat counts, receipt tokens/cost, repeated-round tokens,
  tokens per changed round, and a temporal plan-after flag. These are
  descriptive proxies; a changed proposal is not necessarily better.
- `session.recipes` / `vp recipes` mines repeated `tool.started` sequences
  (2–5 steps, support 2–10, 5,000-event scan) into ranked candidates. It
  excludes control/delegation/gate tools, collapses consecutive duplicates, and
  copies only tool names and argument key names. Nothing is registered.
- Both routes are read-only, append no event, are allowed in safe mode, and set
  `advisory_only: true`. Event windows are bounded and truncation is reported.
- Limits: no per-round outcome attribution, no causal ROI, no cross-session
  mining, no recipe promotion/tool pack, no claim/freshness ledger, no UI, and
  no automatic team or tool change.
- Evidence: 5,129 Rust passed / 0 failed / 6 ignored; `vp-protocol` 341;
  `vp-core` 2,822 lib (2 ignored); `vp-cli` 205 unit; `vp-daemon` 97; Swift
  793 (661 app + 132 helper).

### Source freshness audit (2026-12-06)

- `source.freshness` / `vp source-freshness` reports per-source class
  (`volatile`/`stable`/`immutable` from a `freshness:*` label, then HTTP(S)/web
  URI or kind, then stable fallback), local age from `updated_at` (fallback
  `created_at`), per-request thresholds, stale/unknown-age flags, missing
  URI/hash flags, counts, and truncation.
- The audit fetches nothing, verifies no content hash or claim, appends no
  event, and changes no source. A missing project is an error; the row list is
  capped at 1,000.
- Limits: local timestamps are not publication dates; categories are
  heuristics; there is no claim ledger, quote-span support check, scheduled
  refresh, policy persistence, UI, or agent tool.
- Evidence: 5,129 Rust passed / 0 failed / 6 ignored; `vp-protocol` 341;
  `vp-core` 2,822 lib (2 ignored); `vp-cli` 205 unit; `vp-daemon` 97; Swift
  793 (661 app + 132 helper).

### Explicit project claim ledger v1 (2026-12-06)

- Project-scoped `claims` + `claim_events` back
  `claim.create/list/verify/supersede/archive` and the matching CLI. A claim
  requires a key, statement, and `source_id` or `source_url`; an optional quote
  stores only a SHA-256 fingerprint, plus confidence and published/valid-until
  dates.
- `stale` is derived from status or a past `valid_until`; stored status is not
  rewritten by a background job. Supersede is atomic and same-project/same-key;
  verify extends `valid_until` (future only); archive is terminal. Mutations
  write bounded audit rows.
- Read-only follow-ups: `claim.check` exact per-chunk quote presence,
  `claim.history` bounded audit events, source-freshness class/age/stale on
  claim reads (including a source-stale filter/count), `claim.conflicts`
  same-key grouping, a read-only Manage Dash card, and a
  detail sheet with `claim.check`/bounded history. No mutation controls.
- Limits: no automatic extraction, network fetch, semantic support
  verification, contradiction auto-resolution, FTS/embeddings, retention sweep,
  bundle export/import, `db-rebuild` reconstruction, agent tool, or merge
  authority. Claims live in SQLite and normal backups; keys are operator
  strings.
- Evidence: 5,129 Rust passed / 0 failed / 6 ignored; `vp-protocol` 341;
  `vp-core` 2,822 lib (2 ignored); `vp-store` 461; `vp-cli` 205 unit;
  `vp-daemon` 97; Swift 793 (661 app + 132 helper).

### Deterministic adaptation proposals (2026-12-07)

- `session.insight` adds up to eight fixed-rule proposals: repeated roundtable
  proposals, missing plan event after the last round, high Manager/Scout spend
  share, Verifier rejections, merge conflicts, blocked tasks, and missing
  merged-outcome evidence.
- Every proposal carries bounded evidence and risk, is non-automatic, and
  requires operator approval. No apply endpoint, policy write, team mutation,
  or tool registration exists. Thresholds are heuristics.
- Evidence: 5,129 Rust passed / 0 failed / 6 ignored; `vp-protocol` 341;
  `vp-core` 2,822 lib (2 ignored); `vp-store` 461; `vp-cli` 205 unit;
  `vp-daemon` 97; Swift 793 (661 app + 132 helper).

### Read-only review packet and harness profile (2026-12-09)

- `session.review` / `vp review` composes a bounded read-only evidence packet
  (snapshot, summary, diff, tests, Verifier quotes, merge, effects, diagnosis,
  attention, contract, compatibility, budget, usage, cache, citations,
  warnings, plus bounded per-task plan status/acceptance). Sections degrade
  independently; `authority=read_only_evidence` and `not_authority_for` exclude
  approval, Verifier verdict, merge, and shipping. No event append, provider
  call, worktree creation, or state change.
- Caps: 200 files, 64 KiB patch (16 KiB default, opt-in), 50 tests, 20 verdicts
  from a 2,000-event window, 50 merge/effect rows, 16 diagnosis findings,
  50 approvals/gates, 100 task rows, 12 warnings, 256 KiB Markdown.
  Imported/missing worktrees are `partial`; stale test/Verifier evidence is
  labeled.
- `vp-bench --profile baseline|instrumented` adds measurement only: first
  prompt-prefix tool surface, post-edit/commit ordering, retry/tool-error
  taxonomy. Reports validate one shared profile, old JSON decodes as baseline,
  `compare` warns on mismatch, and no profile is recommended for adoption.
- Manage Dash → Usage & Budget has a read-only `ReviewPacketCard`: authority
  banner, section status/counts, bounded task rows, warnings, and a Markdown
  sheet. It never requests the patch, rejects another session's packet, and has
  no approve/merge/retry/cancel/ship control or polling.
- Evidence: **5,184 Rust passed / 0 failed / 6 ignored**; `vp-protocol` 348;
  `vp-core` 2,843 lib (2 ignored); `vp-store` 461; `vp-cli` 217 unit (+10
  integration +1 governance); `vp-daemon` 98; `vp-bench` 166 lib + 12 harness +
  4 scale/fault (1 ignored); Swift 802 (670 app + 132 helper).

### Leader timer tool (2026-12-09, revised 2026-12-10)

- Leader-only `timer` manages deadline `session.defer` continuations: set
  (30s–7d, note ≤1000, unique label, optional `every_secs` and `max_runs`
  1–100), list (bounded rows), or cancel by id/label. ≤8 active and 3 delivery
  attempts. Delivery waits for idle; no Worker/Labour slot or plan task is held.
  Recurrence is delivery-relative, not cron. Read-only/runtime-managed risk;
  Manager and lower roles do not receive it.
- Operator surface: `vp timers <session> [--all] [--limit N] [--cancel ID]`
  filters existing continuation rows and uses the existing cancel RPC.
- Tool surface: Leader bundle target 52, orchestrator target 44; catalog,
  role-surface, dynamic MCP, and adversarial bundle tests updated.
- Evidence: **5,184 Rust passed / 0 failed / 6 ignored**; `vp-core` 2,843 lib
  (2 ignored); `vp-cli` 217 unit; Swift 802 (670 app + 132 helper).

### Agent focus nudge (2026-12-08, revised 2026-12-10)

- Long Leader/Manager/Worker/Labour runs append a bounded `[focus]` tail system
  message every 6 turns (env override 0/2..50) with objective, task, write
  scope, acceptance, a session-level evidence snapshot, and an evidence rule.
  The snapshot uses read-only readiness: level, latest test (`FAILED` when
  failing), Verifier, merge, up to two blockers, session changed-path count,
  and open-task count; missing/failed reads are omitted.
- Emits `agent.focus_nudge` with turn/cadence/task plus `evidence_level`,
  `latest_test_passed`, and `evidence_blockers`; no provider call, tool schema,
  plan/budget/approval, or authority change.
- Verifier/Scout and the final turn are skipped; it is a reminder, not a
  correctness guarantee or a timer. The snapshot is session-level, not
  task-local.
- Evidence: **5,184 Rust passed / 0 failed / 6 ignored**; `vp-protocol` 348;
  `vp-core` 2,843 lib (2 ignored); `vp-store` 461; `vp-cli` 217 unit;
  `vp-daemon` 98; Swift 802 (670 app + 132 helper).

### Recipe promotion preview (2026-12-07)

- `agent.recipe_preview` / `vp recipe-preview` validates 2–8 tool names against
  the built-in registry, blocks unknown/control tools, and returns a fixed
  six-gate promotion checklist with `auto_register=false` and
  `requires_operator_approval=true`. Nothing is registered or executed.
- Evidence: 5,129 Rust passed / 0 failed / 6 ignored; `vp-protocol` 341;
  `vp-core` 2,822 lib (2 ignored); `vp-store` 461; `vp-cli` 205 unit;
  `vp-daemon` 97; Swift 793 (661 app + 132 helper).

### Same-key claim conflict audit (2026-12-07)

- `claim.conflicts` / `vp claim-conflicts` groups open claims by operator key,
  classifies duplicate vs competing groups, and returns bounded statements and
  metadata. It is read-only and never resolves, verifies, supersedes, or
  mutates a claim; grouping is not semantic contradiction detection.
- Evidence: 5,129 Rust passed / 0 failed / 6 ignored; `vp-protocol` 341;
  `vp-core` 2,822 lib (2 ignored); `vp-store` 461; `vp-cli` 205 unit;
  `vp-daemon` 97; Swift 793 (661 app + 132 helper).

### Deterministic claim quote check (2026-12-07)

- `claim.check` / `vp claim-check` pages local source chunks and reports exact
  per-chunk quote presence, bounded to 2,000 chunks / 4,000,000 chars. It
  returns checked/found (`true|false|none`), scanned counts, first chunk,
  truncation, and a stable reason.
- It fetches no URL, re-hashes nothing, judges no semantic support, and changes
  no claim. Per-chunk matching can miss boundary-spanning quotes; presence is
  not truth or approval.
- Evidence: 5,129 Rust passed / 0 failed / 6 ignored; `vp-protocol` 341;
  `vp-core` 2,822 lib (2 ignored); `vp-store` 461; `vp-cli` 205 unit;
  `vp-daemon` 97; Swift 793 (661 app + 132 helper).
