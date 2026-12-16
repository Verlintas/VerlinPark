# VerlinPark 进度

## 2026-12-16 CUSTOS L2/L3 daemon-bridge VM drill

- Disposable tart Sequoia VM with SELFTEST-01 (82 checks), an Advanced daemon, a
  local stub provider, and a real idle session. Root 2-of-3 (core+warden)
  intents applied through `custos.action.apply`: RPR-04 `projections_consistent`,
  RPR-06 `scratch_cleaned`, CTN-04 `worktree_quarantined`, CTN-06
  `project_dispatch_frozen`, REC-03 project `project_safe_mode`, REC-03 daemon
  `daemon_safe_mode`, REC-04 `sessions_stop_requested`.
- Remaining L2/L3 actions still need seeded leases/claims/runs/processes/merge
  entries/GUI leases and stay engine-tested.


## 2026-12-16 CUSTOS REC-02 v2 repository + anchor

- REC-02 now supports a v2 encrypted repository restore (`--repository`,
  `--snapshot`, `--passphrase-file`, optional `--keyring-dir`) in addition to a
  v1 ZIP. The wrapper copies `backup-anchor.json` into the fresh directory before
  restoring and never passes `--allow-rollback`.
- VM drill: v2 gen-1 restore applied/restore_swapped (daemon 1103->1288, demo
  restored); gen-2 backup; restoring older seq 1 was rejected
  (`BACKUP_ROLLBACK_DETECTED`) and REC-02 failed closed with the original
  restored; restoring seq 2 then succeeded (daemon -> 1544).
- Rust workspace: 5,215 passed / 0 failed / 6 ignored.


## 2026-12-16 CUSTOS L4 REC-02 verified restore

- Implemented `REC-02` as a root-local 2-of-3 action over `vp restore`: bootout,
  preserve the corrupt data dir as `<data>.corrupt-<ts>`, restore a v1 ZIP into a
  fresh sibling dir, verify `verlinpark.db`, `chown -R` to the daemon owner,
  create `logs/`, atomically rename into place, and bootstrap/kickstart the
  daemon. Failure restores the corrupt original. ADR-0291.
- VM drill (disposable tart Sequoia): SELFTEST-01 82 checks; `demo` project v1
  backup; `applied`/`restore_swapped` (audit seq 4); corrupt original preserved;
  daemon pid 1591 -> 1645; `vp ping`/`vp projects` show the restored `demo`.
  Fixed two drill-only defects: root-owned restored tree (`asuser` keeps uid) and
  a missing `logs/` dir (launchd `EX_CONFIG`).
- Limit: v1 ZIP only in this slice; v2 signed/encrypted repository + anchor
  passphrase plumbing through the L4 wrapper is still open.
- Rust workspace: 5,214 passed / 0 failed / 6 ignored.


## 2026-12-16 CUSTOS L4 REC-01 daemon restart

- Implemented `REC-01` as a root-local action: `launchctl asuser <uid> kickstart
  -k gui/<uid>/com.verlinpark.daemon` then `print`, with a
  `daemon_restart_requested` receipt and hash-chained audit. `Daemon` target,
  `RootAction::Rec01`, executor/role CLI, and a fake-runner test. ADR-0290.
- `REC-02` verified restore remains unimplemented and VM-gated; it is a
  destructive data-directory swap and is not claimed.
- Rust workspace: 5,213 passed / 0 failed / 6 ignored.
- VM drill (2026-12-16): disposable tart macOS Sequoia VM, ring installed via
  SELFTEST-01 (82 checks), user LaunchAgent `com.verlinpark.daemon` for uid 501,
  2-of-3 REC-01 applied as root: `daemon_restart_requested` receipt + audit,
  daemon pid 1746 -> 1797, `state = running`. The drill fixed four bugs the
  fake-runner test missed (owner uid, `--daemon-uid` parsing, launchctl form,
  duplicate parse). REC-02 remains open/VM-gated.


## 2026-12-16 Release preflight (full) passed

- `scripts/release-preflight.sh full` on a clean tree: fmt/clippy clean, Rust
  5,212 passed / 0 failed / 6 ignored, Swift 805 passed, backup/restore drill
  (v1 ZIP + signed encrypted repository), bench scale/fault/prompt-audit PASS,
  release binaries built. Explicitly not a signed/notarized release.


## 2026-12-16 CUSTOS Presence multi-face + V1-D05 recovery pause

- Multi-person authorized faces: Keychain `authorized-faces-v1` stores JSON
  `[[Float]]` (up to 10 people); the legacy single-owner item migrates
  automatically; matching uses the best cosine over any enrolled face;
  enrollment appends, rejects duplicates, and `Clear Enrolled Faces` resets.
  Threshold stays 0.38.
- V1-D05: the resource governor now pauses an effect-blocked session under
  money/token/time soft/hard pressure (`defer`/`recovery_blocked_effect_unknown`)
  instead of spending to the hard cap; healthy budgets may still reconcile
  (`effect_reconcile`). ADR-0289.
- Split `engine/resources.rs` tests into `engine/resources/tests.rs` to stay
  under the 3k module cap.
- Rust: 5,212 passed / 0 failed / 6 ignored. Swift: 805 passed.


## 2026-12-16 CUSTOS Presence: real ArcFace CoreML face embedding + multi-face incident

- Replaced the non-identity `VNGenerateImageFeaturePrint` descriptor with a real
  ArcFace-R100 CoreML face embedding (Apache-2.0, 512-D) run via `VNCoreMLRequest`
  on a roll-corrected 112x112 face crop. Loaded from the bundle, `<data_dir>/models`,
  or `~/Library/Application Support/VerlinPark/models`; `scripts/fetch-face-model.sh`
  downloads it from the hf-mirror mirror. Missing model => face recognition
  unavailable (Touch ID unlock still works).
- Owner embedding moved to `owner-embedding-v2` (512-D average); default cosine
  threshold 0.38, calibrated from the live MATCH diagnostic.
- Incident capture now collects every unknown face (largest first, up to four),
  applies per-face auto-contrast and a four-level red/black palette at 128x128,
  and shows them side by side as `SUBJECT 01..04`. The owner is no longer
  captured when a stranger triggers the lock.
- Swift tests: 805 passed. No Rust change this round.


## 2026-12-16 CUSTOS Presence: AppKit lock surface, input shield, embedded Touch ID

- Replaced the SwiftUI `NSHostingView` lock overlay with a pure AppKit
  borderless `NSWindow` + `NSStackView` console surface. The SwiftUI overlay
  crashed the main view graph (`swift_getObjectType` use-after-free in
  `RootView.inspectorBinding`) on lock; the AppKit surface removed the crash.
- Removed `NSApplication.presentationOptions` (crashed the app and would not
  block Space swipes); re-assert `canJoinAllSpaces` windows on
  `activeSpaceDidChangeNotification`.
- Added `PresenceInputShield`: a `.cgSessionEventTap` that, while locked,
  swallows the private DockSwipe gesture events (type 29/30, field 110 == 23,
  axis 1/2/3) for Spaces/Mission Control/pinch plus `Cmd+Tab`/`Cmd+`` /
  `Cmd+Q/H`/`Cmd+Space`/`Cmd+M`/`Cmd+Option+Esc`, `F3`, `Ctrl+arrow`, and
  continuous horizontal scroll. Needs Accessibility; a 1s watchdog re-enables
  the tap. Clicks, typing, and Touch ID pass through.
- Unlock now uses `LocalAuthenticationEmbeddedUI`'s `LAAuthenticationView`
  embedded in the overlay with `.deviceOwnerAuthenticationWithBiometrics`, so
  the Touch ID match no longer raises the system password/Touch ID alert. Flow
  paths still on `LAContext` hide the password fallback (`localizedFallbackTitle
  = ""`).
- Camera preset raised from `.low` (192x144) to `.high`; low resolution made
  face detection/feature prints unreliable ("never triggers").
- Removed the bottom `UNLOCK` button: the overlay arms Touch ID on lock and a
  click anywhere re-arms it after a cancel. Windows are layer 1000 full-screen.
- Honest boundary: `CGEventTap` suppression + overlay stop the person at the
  keyboard; they are not a security boundary and cannot stop the system lock,
  power button, or a privileged local attacker. The lock covers the screen, so
  the operator cannot read other apps while locked.
- Swift tests: 805 passed. No Rust change this round (5,208 passed).


> 最后更新：2026-12-09
> 当前阶段：M2 四层 runtime + M2.5 硬化 + Merge Queue/Integrator/Retry/Conflict Resolve + Opt-in Auto-Resolve + Global Session Queue/Scope Locks + Global Worker/Labour Capacity + Per-role Models/USD/Time Budgets + Per-call Usage Ledger + Task/Department Budgets + Mailbox Retention + Content-Addressed Artifacts + Typed Mailbox/Binary Artifacts/GC + Landing/PR + Session 协作式 Pause/Resume + Shell 沙箱/Policy + Black Crystal Glass UI + EN/CN-S localization + Workspace Shell 硬化 + 多智能体编排控制器/重试策略/持久协调投影/计划修订/会话租约 + 默认开启的 standalone task inbox/autopilot + 懒加载文件树/内容搜索 + 项目知识源/引用 + 项目 skill packs + artifact versions/idempotent publication + deterministic agent tooling (atomic patch/project task/git/code intelligence/process/local HTTP) + optional LSP/web search/PDF/image/office-document/data readers/runtime introspection + sandboxed WKWebView browser/ComputerLease + cache-aware long-task telemetry/stable prompt prefix + operator steering/task progress ledger + policy-gated stall recovery/deferred continuations + evidence-backed project memory v2/long-task operator console + memory conflict review/health/verifier capture + daemon Prometheus metrics/recurring continuations/Gitea-Forgejo PR/rich artifact preview/backup-restore + efficiency playbook E1-E4/cache telemetry/read-only Scout/idempotent operations + durable run journal/crash resume/remote SSH workspaces/project programs/native macOS computer control + tool-output paging/compaction budget/cross-process lease fencing/hybrid memory/cost-per-solved-task bench + context checkpoint/restore/ACP HTTP-WS/IVF ANN memory/encrypted incremental backup + cache-first prompt sections/TTL/warm-plan-audit + unified GUI lease/queue/snapshot generations/stale refs + uniform tool errors/recipes/activity + LSP-first code intelligence + deterministic Worker/Labour scaling + durable process supervisor + semantic project-source index + remote bundle integration + critical-path budget governor + approval templates/dedup/attention + test-result cache/impact map + precise preemption/deadlines + multi-path budget fairness + signed/rotatable backups + source ANN/rerank/expansion + safe archives/media + Bitbucket Cloud forge + backup revocation/rekey/portable anchor + LaunchAgent boot persistence/GUI retention + remote helper bootstrap/test evidence + cache-lossless instruction store/append-only/tool bundles/epochs/benchmark + task contracts/intent authorization/MCP schema pins + effect receipts/postconditions + external gates/durable waits + runtime pinning/controller replay + reliability/OTel + project-scoped identities S1–S8 + failure attribution/cascade + production hardening rounds 1–3 (ADR-0213/0214/0215) + C7 bounded fan-out (ADR-0216) + C8 tool search v2 (ADR-0217) + C9 MCP async tasks (ADR-0218) + C10 Code Mode (ADR-0219) + C11 loopback A2A (ADR-0221) + C12 advisory progress ledger (ADR-0220) + M3.1 store split 已跑通 + Run Contract R3a allocation preview/R3b runtime envelope reallocation/explicit envelope persistence/R4a trade-off preview + opt-in one-shot auto rescue + CUSTOS signed key history/bounded grace/local revocation (ADR-0268) + receipt evidence mirror/tombstones/`db-rebuild` replay/bundle export-import/erase-compact (ADR-0269) + signed key-rotation journal/recovery + read-only Manage Dash receipt card
> 审计与优先级：[AUDIT.md](AUDIT.md)<br>
> Agent 工具路线：[TOOLING_ROADMAP.md](TOOLING_ROADMAP.md)<br>
> 文档索引：[README.md](README.md)

---

## 2026-12-12 Live Auto Budget three-Worker run

- Live Auto Budget three-task TeamPlan: 3 concurrent Workers, 2 automatic
  extensions, effective budget 3,814,699, 181 calls, 2,985,324 input / 86,570
  output / 2,758,784 cache read (92.41% hit); 3/3 tasks completed and merged,
  13 done effects / 0 unknown, 16 unittest cases pass.
- The no-progress guard paused the Leader after the plan finished, before its
  summary, so the session ended `paused`. This is recorded as a completion-flow
  gap, not a successful idle finish.
- Pause now marks the acting agent `paused`; a successful resume returns it to
  `running`, and final completion reaches `idle`. Tests assert both.
- A completed stored plan (all tasks `completed`/`skipped`) gets a bounded
  3-turn finish window for a top-level Leader before the normal no-progress
  pause; a scripted 4-read + final run now ends idle with no pause. A live
  rerun is still pending.
- The live smoke script supports Auto Budget and 3 tasks and stops on `paused`
  so plan/task assertions still run. Key stays environment-only.

---
## 2026-12-15 CUSTOS Presence MVP and console redesign

- Added the ADR-0288 CUSTOS Presence prototype: front-camera face detection,
  owner feature-print enrollment (Keychain only), any-unknown-face lock after
  ~1s, black/red multi-screen lock overlay, memory-only pixelated incident
  image, Touch ID/password unlock/pause/disable, and a Custos menu bar section.
- No face unlock; authorized faces do not suppress an unknown face; running
  apps are not paused. The lock overlay is explicitly a privacy guard, not a
  hardened security boundary.
- Camera/TCC, real owner enrollment, lock overlay, multi-screen, and unlock are
  not yet manual-smoke tested. CUSTOS Advanced L4 REC-01/REC-02 remains
  separate and unimplemented.
- Presence publishes `run/presence.json` with a 5s heartbeat; the `computer`
  tool now returns `PRESENCE_LOCKED` while locked unless the action is
  window-scoped (`window_id`/`ref`/bundle-scoped window list). Full-screen,
  global-point, focus/launch/quit, and desktop enumeration actions are denied.
  An end-to-end unit test denies those before the helper spawns and allows a
  locked window-scoped snapshot.
- Redesigned the Custos window into a hard console: pure-black grid, sharp
  rectangular panels, red hazard bands, corner brackets, sealed/read-only
  telemetry, ASCII wordmark only. The Swift suite is 805 (527 app + 132 helper
  + 3 Presence math tests + 143 other app tests as reported by xcodebuild).
- Added a separate **CUSTOS Presence** setup window (opened from the Custos
  menu, not part of the sealed instrument): camera authorization, owner
  enrollment, protection state, the same controls, and the privacy boundaries.
  Verified via Accessibility (620×720, all controls present) and a window
  screenshot (black grid, red/amber accents); no face/camera lock smoke yet.

---
## 2026-12-15 Real-data v2 repository restore

- Encrypted v2 repository backup of the 50-task data dir (151 MB, 3 blobs):
  verify full 3/3, valid; restore to a new dir preserved 1 session, 50 tasks,
  50 merges, and 1 project; restored daemon listed the landed session.
- Scenario 7 passes with documented limits: real restore is unsigned v2;
  signed v3 is the preflight fixture.

---
## 2026-12-15 Live 50-task Scenario 3

- Five departments, five Managers, ten-Worker batches, 50 independent tasks:
  50/50 merged, 223 done / 0 unknown effects, 60 tests, land `a432049`,
  session `landed`; 1,647 calls, 28.7M input / 581k output / 23.6M cache read
  (82.26% hit), 3 pauses.
- Time-cap pause at 31/50, resume to 34, interruption at 42/50, retry of the
  last 8 to 50/50. No forced Git merge conflict; Scenario 3 passes with that
  documented limit.

---
## 2026-12-15 1M-context live run

- Test context window is now 1,000,000. A 3-task run completed 3/3 with
  107 calls, 1.69M input / 49.8k output / 1.41M cache read (83.36% hit),
  no compaction or pauses, land `a92aa75`, 9 tests.
- Provider cache misses dominate: 24k/5 compactions 81.69%, 32k 88.05%,
  1M 83.36%; no monotonic context→hit claim.

---
## 2026-12-15 Cache-hit analysis

- Long-session 81.69% hit breaks down as verifier 90.86, labour 81.74, worker
  75.53, Leader 54.07, compaction 22.84; 5 compaction resets and 85 provider
  misses dominate.
- 1h TTL A/B raised Leader to 82.92% on a shorter 2-task run (77.55% overall),
  so 1h is recommended for long sessions but is not a universal guarantee.

---
## 2026-12-15 Live long-session Scenario 4

- 3-task live plan: 134 calls, 2.14M input / 57k output / 1.75M cache read
  (81.69% hit), 5 compactions, 2 resource-governor pauses, 3/3 merged,
  12 done / 0 unknown effects, 6 tests, land `a5d7803`, session `landed`.
- Compaction fallback handled provider `finish_reason=length` without crashing;
  daemon restart marked the run interrupted/failed after plan completion, and
  the completed plan was still landable.
- Scenario 4 passes with documented limits; Scenario 5 gains narrow restart
  evidence.

---
## 2026-12-14 Live two-Manager cross-module Scenario 2

- Two live Managers and four tasks: Core math + strings leaves, composed
  service, and service tests.
- T4 left out-of-scope `app/service.py` + `out.txt` changes uncommitted and was
  correctly blocked by the integration scope guard. Plan revision 1 replaced it
  with tests-only T5, which merged.
- 4/4 tasks merged, 15 done / 0 unknown effects, 11 tests pass; 228 calls,
  89.19% cache hit; land `602f2fc`, session `landed`. Scenario 2 passes.

---
## 2026-12-14 GUI idle identity inbox and bounds

- Created Leader/Manager/Worker identities and sent one inbox message to each;
  Project Org showed all three with `1 unread inbox` and the exact message
  bodies.
- A credential-like inbox payload key was rejected with
  `INBOX_PAYLOAD_INVALID`; the guard is key-name based, not a secret classifier.
  A-class steering/inbox text is not redacted by design.
- Scenario 8 is pass with documented limits.

---
## 2026-12-14 GUI Collab direct-channel accessibility

- Collab nodes now expose AX ids/labels/actions; selecting a running Worker
  opened the inspector with DIRECT CHANNEL, active-run steering text,
  0/4000, and Send. Idle Workers correctly refuse with "no live run".
- The Direct Channel editor and Send button now have AX ids. A GUI send to a
  live Worker queued steering (PENDING) and `steering.delivered` fired at the
  next provider boundary with the exact text. Idle agents refuse with
  "no live run". Idle identity inbox and redaction/bounds proof remain.

---
## 2026-12-13 GUI segmented-control accessibility

- Added accessibility labels/identifiers to `VPSegment` buttons (Collab,
  Preview, Showcase, 变更, 文件, Sources, 计划) and rebuilt the Debug app. The
  native AX API exposes them; the Orca treeText renderer omits them.
- Using AX descriptions/ids, the GUI switched to Preview → Changes, displayed
  the 2-file/32-insertion diff, pressed 落地, confirmed `Land into main`, and
  landed `main` at `a414b54` (4 tests pass, session `landed`).
- Killed the daemon; the app spawned a new daemon and rewrote discovery without
  operator action (partial restart evidence).
- GUI commit: Commit dialog applied `29d0b9c`; worktree clean. GUI discard:
  Discard confirmation removed a second untracked fixture; worktree clean.
- Backup/restore: v1 ZIP backup of the GUI data dir, restore to a new dir, same
  2 sessions and 1 project, and a daemon on the restored dir listed both.
  Settings shows read-only backup integrity and states backup/verify/rekey/
  restore are CLI operations.
- Scenario 6 is now pass with documented GUI limits; only a visible reconnect
  state capture is missing (cosmetic).

---
## 2026-12-13 GUI real-machine acceptance pass

- Launched the Debug app on an isolated data dir (owner instance untouched) and
  created a live one-task TeamPlan from the GUI composer.
- Verified the live team graph, running state, resource-governor
  `completion_reserve_tokens` pause banner, `Resume requested`, blocked→
  completed transition, Verifier APPROVED, merged 1/1, and idle.
- Remaining Scenario 6/8 GUI proof: diff selection, commit/discard, land,
  daemon restart, backup/restore, direct Worker/inbox messaging, redaction.

---
## 2026-12-13 Live priced one-task TeamPlan + land

- Configured test role prices and ran a live one-task plan: 61 calls,
  1,014,593 input / 31,285 output / 903,936 cache read, cost $0.14745,
  1/1 completed and merged, 5 done / 0 unknown effects, 6 tests.
- `vp land` advanced the temp repo `main` to `6732830`; session `landed`.
- Acceptance scenario 1 now has live priced-cost + land evidence; prices are
  configured test prices, not a vendor invoice.

---
## 2026-12-13 Live session.land evidence

- Restarted the daemon on the retained clean Auto two-Worker data directory and
  landed the idle session into the temp repo's `main`.
- Target `main` is at `408e3aa`, the four app/test files are present, the worktree
  is clean, and 6 unittest cases pass; session status is `landed`.
- Only generated `__pycache__` was removed before landing. No provider calls
  were made. Priced cost remains open for scenario 1.

---
## 2026-12-13 Full release preflight after the cap sweep

- `./scripts/release-preflight.sh full` passed on `3ae82cca`: fmt, clippy,
  v1 ZIP and signed/encrypted repository restore drill, `vp bench scale`
  (100 tasks/10 workers, 17/17 checks), `vp bench fault` (5/5 cases, 27/27
  checks), prompt audit, Xcode tests, and release binaries.
- It also caught and fixed an `items_after_test_module` lint in
  `engine/effects.rs`; no behavior change.
- Rust full suite remains 5,205 passed / 0 failed / 6 ignored; Swift 802.

---
## 2026-12-12 Capability-first authoritative text bounds

- Found and fixed the class behind the live Verifier failure: low caps on
  authoritative text rejected or truncated legitimate output.
- Added `AUTHORITATIVE_TEXT_MAX_CHARS` (1,000,000) and
  `AUTHORITATIVE_TEXT_MAX_BYTES` (8 MiB). Below them, text is preserved in full;
  above them, an explicit error names the pathological guard.
- Verifier summaries are no longer rejected/truncated at 2,000 chars (50,000 is
  preserved; 1,000,001 fails). Raised `write_file` 48 KiB→8 MiB, plan acceptance
  300 chars→1M, coordination/ask_user/delegation/mailbox/memory/steer/defer/
  timer/effect/claims/program/gate/context-checkpoint/transcript/review and
  related caps to the same class.
- Task Inbox now carries the complete instructions into the synthesized plan
  acceptance and session goal instead of a first-line preview.
- `run_project_task` now returns the spill `output_ref` in text and structured
  output for fresh and cached results.
- Removed pre-spill truncation in local HTTP/Git/integration paths by raising
  the tool-output bound and body/patch caps to the pathological class.
- Aligned downstream stores: artifacts 8 MiB, Task Inbox instructions 1M,
  legacy/project memory 1M, inbox body 1M, gate notes 1M, memory-conflict and
  erasure reasons, program reasons, preemption reasons, run-journal result 1M.
- Large goals/objectives are clamped only in the prompt section with a visible
  `full value remains stored` marker; the session/plan authority is unchanged.
- Progress ledger items/text, skill instructions/files, todo titles, Scout
  summaries, coordination ack/list notes, and supervisor review reasons now
  preserve up to the 1M guard instead of 200/1k/6k/240-char cuts.
- Tests: **5,205 Rust passed / 0 failed / 6 ignored**; Swift unchanged 802.
  ADR-0287.

---
## 2026-12-12 Clean live Auto Budget completion

- A clean live Auto Budget two-Worker rerun ended `idle`: 87 calls, 1,265,068
  input / 31,260 output / 1,128,960 cache read (89.24% hit), 2/2 tasks
  completed and merged, 9 done effects / 0 unknown, 6 unittest cases, all
  agents idle, no `session.auto_paused`.
- The first rerun exposed a real Verifier failure: three `submit_verdict`
  summaries of 3,389/2,449/2,113 chars were rejected by the 2,000-char bound,
  so T1 failed after the retry loop. A non-empty long summary is now truncated
  to 2,000 chars; the schema advertises the bound; empty/missing summaries still
  fail. Tests cover both.
- This closes the clean Auto Budget completion evidence for BUDGET-TEAMPLAN;
  operator-resume of a paused Auto session remains unit-tested only.

---
## 2026-12-12 Guided effect recovery and blob-cap drill

- Read-only `session.effects.guide` / `vp effect-guide` returns a deterministic
  probe, evidence hint, decision hint, age, and next action for unresolved
  receipts. It appends no event and never retries.
- Leader-only `effect_guide` (read-only) and `effect_reconcile` (`HostState`)
  expose the same guidance and an audited explicit decision; reconciliation
  requires `confirm: true` and bounded evidence and never retries a task/merge
  entry. Leader target 55; orchestrator 44; Manager filters both.
- `RepositoryVerifyOptions.blob_verify_limit` and `vp backup-verify --blob-limit`
  make the 100k-blob cap configurable. A real two-blob repository drill proves
  `partial` is invalid and does not advance the anchor, then a full verification
  succeeds with the same anchor.
- Tests: guidance read-only/event-count test; parser bounds; bundle counts;
  real repository cap/anchor drill. ADR-0286.

---
## 2026-12-12 Live two-task TeamPlan validation

- Live `deepseek-v4.1-flash-1017` two-task TeamPlan: 110 calls, 1,870,560 input
  / 48,224 output / 1,721,216 cache read (92.02% hit); 2/2 tasks completed;
  2/2 merge entries `merged` with `diff check passed`; 8 `done` effects, 0
  `unknown`; 11 unittest cases pass.
- Both Worker and Verifier rows returned `idle`; `agent.updated` recorded two
  `verifying` and two `merging` transitions, validating the D04/D07 status fix.
- The run used the default hardened project policy and a 2.5M fixed token
  budget; it is not Auto Budget, multi-Manager, conflict/retry, 72h soak, or
  GUI evidence.
- Added `scripts/live-team-smoke.sh` (live-only, key env-only). **5,197 Rust
  passed / 0 failed / 6 ignored**; Swift 802.

---
## 2026-12-12 Worker verifying/merging status truthfulness

- A plan Worker row now moves from `running` to `verifying` after its commit and
  before the independent Verifier, then to `merging` before the Integrator, and
  finally to `idle`, `changes_requested`, `failed`, or `cancelled`. The Collab
  graph already treats `verifying`/`merging` as active states.
- This closes the V1-D04/D07 local projection defect; a live GUI visual pass is
  still required by acceptance scenario 8.
- Tests: the verifier-rejection run asserts an `agent.updated` event with
  `status=verifying` for the Worker. **5,197 Rust passed / 0 failed / 6
  ignored**; Swift 802 (unchanged).

---
## 2026-12-12 Bounded in-run plan revision

- Added Leader-only `revise_team_plan` and
  `Engine::append_plan_tasks_in_run`: append 1–5 new tasks to a running plan
  with 1–500 char reason and optional `expected_revision`. Existing tasks are
  never rewritten or removed; active/completed tasks are protected; new scopes
  must not overlap non-terminal tasks; fan-out metadata is rejected.
- HostState approval; one `team_plan.revised` event (`author=leader`) with a
  pinned runtime snapshot and scheduler sync. New tasks go through the normal
  scheduler/Worker/Verifier/Integrator and budget/capacity gates and do not
  interrupt active work.
- Leader bundle target 53; orchestrator stays 44; Manager filters the tool out.
  CLI/RPC operator revision remains the quiescent full-plan path.
- Tests: engine append/conflict/overlap/duplicate tests; parser bounds and
  fan-out rejection; bundle/role counts. **5,197 Rust passed / 0 failed / 6
  ignored**; Swift **802** (unchanged). ADR-0285.

---
## 2026-12-10 Execution-input acknowledgement and secret-exposure audit

- Added read-only `session.secret_exposure` / `vp secret-exposure`: bounded
  (1–5,000 messages/events, default 1,000, 200 entries) scan of messages,
  events, and effect receipts with the deterministic pattern/key redactor. It
  returns only surface/row/field/match-kind/counts, never the matched value,
  appends no event, mutates nothing, and is allowed in safe mode.
- Added `ProjectRunPolicy.acknowledge_execution_inputs` (default off) and
  CLI/Manage Dash controls. It records that A-class execution inputs
  (messages/tool calls, artifact/source bytes, spill output, mailbox/steering/
  questions/memory/compaction summaries) persist raw because the provider or
  resume path reads them.
- SEC-PERSIST closes for the V1 personal-coding scope by explicit
  acknowledgement + detector + ADR-0283 duplicate-copy redaction. It does not
  claim DB encryption, historical scrubbing, bundle/backup sanitization, or
  artifact/source byte redaction; novel credential shapes can pass and
  historical rows remain.
- Tests: **5,194 Rust passed / 0 failed / 6 ignored**; Swift **802 passed
  (670 app + 132 helper)**. ADR-0284.

---
## 2026-12-10 Duplicate persistence redaction (SEC-PERSIST partial)

- Journal `run_tool_calls.result_json` and its error text are redacted at write
  with the deterministic persistence filter; the tool message row keeps the
  real output for execution. Effect `external_id` and evidence `note` are
  redacted on begin/settle/settled-record while targets and hashes stay intact.
- A-class execution inputs (messages/tool calls, artifact/source bytes, spill
  output, mailbox/steering/questions/memory/compaction summaries) are
  **not** redacted; redacting them would corrupt user data or change provider
  context. Historical rows, bundles, and backups are not rewritten.
- SEC-PERSIST therefore remains **OPEN**: this closes the safe duplicate-copy
  slice only. A read-only exposure audit and an explicit execution-input
  acknowledgement are still needed.
- Tests: **5,190 Rust passed / 0 failed / 6 ignored**; Swift **802 passed
  (670 app + 132 helper)**. ADR-0283.

---
## 2026-12-10 V1 S1 safety gates: native execution consent and shell trust

- `computer` and `run_script` are now gated by explicit project consent:
  `ProjectRunPolicy.experimental_tools` (default off) sets
  `ToolCapabilities::ExperimentalTools`; `computer` needs both the packaged
  helper and consent, `run_script` needs consent. All budget modes consult the
  project policy; a capability probe alone is not consent. CLI
  `project-run-policy-set --experimental-tools` and the Manage Dash RunPolicy
  sheet expose the toggle. Approvals/contract/effects/GUI lease/Verifier/
  Integrator remain in force; neither surface is an OS sandbox.
- `project.add` now records shell trust. Omitted `shell_trust` defaults to
  hardened (`network=deny`, `restrict_home`, `read_jail`); `standard` is an
  explicit permissive decision. Unknown values fail closed with
  `SHELL_TRUST_INVALID` before insertion, and a failed policy write removes the
  new project row. CLI defaults to hardened and supports `--standard-shell`.
- Tests: tool capability/gate counts and helper+consent pairs; fixed/Auto
  default-off and explicit opt-in surfaces; daemon default-hardened, explicit
  standard, and invalid-trust paths; CLI/Swift decode and toggle tests.
- Evidence: **5,188 Rust passed / 0 failed / 6 ignored**; Swift **802 passed
  (670 app + 132 helper)**. Live/VM verification of these gates is still
  pending. ADR-0282.

---
## 2026-12-09 Read-only review packet and harness profile

- Added `session.review` / `vp review`: one bounded evidence packet composed
  from existing session projections, a bounded Verifier event window, and
  read-only Git inspection. Sections degrade independently to
  `partial|unavailable|error`; the packet declares `read_only_evidence` and
  never authorizes approval, a Verifier verdict, merge, or shipping.
- No event append, provider call, plan/budget/approval/effect/merge change, or
  worktree creation. Patch excerpts are opt-in (16 KiB default, 64 KiB cap);
  Markdown is capped at 256 KiB and `--output` writes atomically. Safe-mode
  allowlist includes `session.review`. A bounded per-task section adds plan
  status, department, attempts, dependencies, write scope, acceptance, and last
  error (100 rows, deterministic plan order).
- Manage Dash → Usage & Budget adds a read-only `ReviewPacketCard`: authority
  banner, section status/counts, bounded plan-task rows, warnings, and a
  selectable Markdown sheet, loaded only when visible or on Refresh. It never
  requests the patch, rejects a packet for another session, and has no
  approve/merge/retry/cancel/ship control.
- Added measurement-only `HarnessProfile` to `vp-bench`: `baseline` (default)
  and `instrumented` (first prompt-prefix tool surface, post-edit/commit
  ordering, retry/tool-error taxonomy). Reports persist and validate the
  profile, `compare` warns on a mismatch, old JSON decodes as baseline, and no
  profile changes runtime behavior or is recommended for adoption.
- Tests cover protocol defaults/round-trip, composition/caps/imported
  partials/no-event-append, CLI parsing/Markdown write, RPC route/safe mode,
  old-JSON decode, mixed-profile rejection, baseline/instrumented equality, and
  compare warnings.
- Tests: **5,184 Rust passed / 0 failed / 6 ignored**; Swift **802 passed
  (670 app + 132 helper)**. ADR-0281.

---

## 2026-12-09 Leader timer tool (revised 2026-12-10)

- Leader-only `timer` manages deadline `session.defer` continuations instead of
  sleeping: `action=set` (default) takes `seconds` 30–604800, `note` ≤1000,
  optional unique `label`, `every_secs`, and `max_runs` (1–100, default 10);
  `action=list` returns bounded rows; `action=cancel` cancels by id or label.
- At most 8 active timers and 3 delivery attempts; recurrence is
  delivery-relative (not cron), and cancelling the current row stops the series.
- Delivery waits for idle through the normal deferred-continuation path; the
  tool holds no Worker/Labour slot, creates no plan task, and cannot bypass
  approvals, contracts, sandbox, Verifier, or Integrator. `timer` is
  read-only/runtime-managed and Leader-only; Manager keeps the read-only
  orchestrator surface. `vp timers <session>` exposes the same rows to operators.
- Tool surface: Leader bundle target 52, orchestrator target 44; catalog,
  role-matrix, and dynamic-MCP tests still pass.
- Tests: action/bounds/recurrence parsing; run tests for set, list+cancel,
  repeat, duplicate label, and bundle/role matrices.
- Tests: **5,184 Rust passed / 0 failed / 6 ignored**; Swift **802 passed
  (670 app + 132 helper)**. ADR-0280.

---

## 2026-12-08 Agent focus nudge (revised 2026-12-10)

- Long Leader/Manager/Worker/Labour runs append a bounded `[focus]` tail system
  message every 6 turns (env `VERLINPARK_FOCUS_NUDGE_TURNS`, 0 disables, max 50)
  restating objective, task, write scope, acceptance, a session-level evidence
  snapshot, and the evidence rule against claiming untested success.
- The snapshot uses the read-only readiness projection: level, latest test
  (`FAILED` when failing), Verifier, merge, up to two blockers, session
  changed-path count, and open-task count. Missing/failed reads are omitted.
- Emits `agent.focus_nudge` with turn/cadence/task plus `evidence_level`,
  `latest_test_passed`, and `evidence_blockers`; no provider call, tool schema,
  plan/budget/approval change, or new authority. Verifier/Scout and the final
  turn are skipped.
- Tests: **5,184 Rust passed / 0 failed / 6 ignored**; Swift **802 passed
  (670 app + 132 helper)**. ADR-0279.

---

## 2026-12-07 Recipe promotion preview

- Added read-only `agent.recipe_preview` / `vp recipe-preview` for 2–8 mined
  tool names. It reports known/control/description per tool, blocks unknown or
  control tools and an unconfigured registry, and returns a fixed six-gate
  promotion checklist.
- Always `auto_register=false`, `requires_operator_approval=true`; nothing is
  written, registered, executed, or fetched.
- Tests: **5,129 Rust passed / 0 failed / 6 ignored**; Swift unchanged at
  **793 (661 app + 132 helper)**.

---

## 2026-12-07 Same-key claim conflict audit

- Added read-only `claim.conflicts` / `vp claim-conflicts`: groups open
  (non-superseded/non-archived) claims by operator key and reports
  `duplicate` vs `competing` groups, counts, newest/oldest update, and bounded
  claim metadata with 240-char statements.
- It never decides truth, resolves, verifies, supersedes, archives, or mutates
  a claim. Grouping is by key, not semantic contradiction detection.
- `vp claim-conflicts` prints group counts, rows, and the non-authority warning.
- Tests: **5,129 Rust passed / 0 failed / 6 ignored**; Swift **793 (661 app +
  132 helper)**.

---

## 2026-12-07 Deterministic claim quote check

- Added read-only `claim.check` / `vp claim-check`: exact per-chunk substring
  presence for a claim quote in its local source, bounded to 2,000 chunks /
  4,000,000 scanned characters.
- Returns checked/found (`true|false|none`), quote/scanned chars, chunk counts,
  first chunk number, truncation, and a stable reason (`exact_match`,
  `exact_match_not_found`, `no_quote`, `no_source_id`, `source_missing`,
  `source_has_no_chunks`, `truncated`).
- No network fetch, content re-hash, semantic support judgment, or claim
  mutation. A truncated scan returns `found: null`, not `false`.
- Tests: **5,129 Rust passed / 0 failed / 6 ignored**; Swift
  **793 (661 app + 132 helper)**.

---

## 2026-12-07 Deterministic adaptation proposals

- `session.insight` now returns up to eight fixed-rule proposals derived from
  the same ledger: repeated roundtable proposals, a missing plan event after
  the last round, high Manager/Scout spend share, Verifier rejections, merge
  conflicts, blocked tasks, and missing merged-outcome evidence.
- Every proposal carries bounded evidence and risk, sets
  `auto_applicable: false`, and requires operator approval. There is no apply
  endpoint and no policy/team/tool mutation.
- `vp insight` prints the proposals explicitly as operator-review items.
- Tests: **5,129 Rust passed / 0 failed / 6 ignored**; Swift
  **793 (661 app + 132 helper)**.

---

## 2026-12-06 Explicit project claim ledger v1

- Added project-scoped `claims` + `claim_events` and
  `claim.create/list/check/history/verify/supersede/archive` with CLI
  equivalents (`vp claim-create`, `vp claims`, `vp claim-check`,
  `vp claim-history`, `vp claim-verify`, `vp claim-supersede`,
  `vp claim-archive`).
- Claims require a key, statement, and `source_id` or `source_url`; optional
  quote is stored with a SHA-256 fingerprint, confidence, published/valid-until
  dates, and creator. `stale` is derived from status/`valid_until`; supersede is
  atomic and same-project/same-key; every mutation writes a bounded audit row.
- Read-only follow-ups: `claim.check` exact per-chunk quote presence,
  `claim.history` bounded audit events, source-freshness class/age/stale on
  claim reads (including a `--source-stale` filter and count), `claim.conflicts`
  same-key grouping, a read-only Manage Dash claim card
  (counts/filter/window/rows), and a read-only detail sheet that can run
  `claim.check` and show bounded history. No mutation controls.
- No automatic extraction, network fetch, semantic support verification,
  contradiction auto-resolution, agent tool, or merge authority.
- Tests: **5,129 Rust passed / 0 failed / 6 ignored**; Swift **793 (661 app +
  132 helper)**.

---

## 2026-12-06 Source freshness audit

- Added read-only `source.freshness` / `vp source-freshness`: per-source class
  (`volatile`/`stable`/`immutable`), local age from `updated_at` (fallback
  `created_at`), per-request thresholds, stale flag, missing URI/hash flags,
  counts, and truncation.
- Classification order is explicit `freshness:*` label → HTTP(S)/web URI or
  kind → stable fallback. Unparsable timestamps report `age_days: null`,
  `stale: null`.
- The audit fetches nothing, verifies no content hash or claim, appends no
  event, and changes no source. A missing project is an error, not an empty
  audit.
- Tests: **5,129 Rust passed / 0 failed / 6 ignored**; Swift
  **793 (661 app + 132 helper)**.

---

## 2026-12-06 Adaptation ledgers: deliberation/team health and recipe mining

- Added read-only `session.insight` / `vp insight`: roundtable events/rounds/
  managers, Scout runs, progress rounds/blockers/assessment, plan revisions and
  a temporal "plan changed after deliberation" flag, Manager+Scout usage/cost
  share, merged/failed/blocked tasks, retries, Verifier approvals/rejections,
  merge conflicts, and cost per merged task. It is advisory-only and appends no
  event.
- Added read-only `session.recipes` / `vp recipes`: repeated `tool.started`
  sequences (2–5 steps, support 2–10, bounded scan) become ranked candidates.
  Control/delegation/gate tools are excluded, consecutive duplicates collapse,
  and only tool names plus argument **key names** are copied; inputs, paths,
  content, and secrets never enter the result.
- Roundtables now emit a hash-only `manager.roundtable.round` receipt per
  round: proposal-set hash, per-Manager position hashes/chars, changed flag,
  plan revision, and per-round Manager usage delta. Raw positions stay in the
  existing per-Manager events.
- `session.insight` exposes per-round receipts plus changed/repeated rounds,
  receipt tokens/cost, repeated-round tokens, tokens per changed round, and a
  temporal plan-after flag. These are descriptive proxies, not causal ROI.
- Both routes are allowed in safe mode. Nothing is registered, scheduled, or
  auto-applied.
- Tests: **5,129 Rust passed / 0 failed / 6 ignored**; Swift
  **793 (661 app + 132 helper)**.

## 2026-12-06 Session reproduction manifest and prompt/schema profile

- Added read-only `session.repro` / `vp repro`: a bounded inputs manifest with
  runtime/policy/prompt/tool hashes, plan revision and compatibility, branch
  base/head, provider and per-role model/pricing presence, budgets, and
  event/usage/artifact counts. The goal is represented by SHA-256 only, no
  worktree path or file content is included, and the manifest is labeled
  `inputs_only` (not a deterministic replay).
- `session.export` bundles now carry the same manifest as an optional additive
  `repro` field; older bundles decode without it and import ignores it.
- The Efficiency card gained a read-only **prompt & schema profile** section
  backed by `session.cache.plan`: system vs tool-schema token estimates,
  stable-prefix characters, derived volatile section share, top section keys,
  tool-bundle counts/target, cache TTL, and breakpoints. It calls no provider
  and never warms, compacts, or mutates.
- Tests: **5,129 Rust passed / 0 failed / 6 ignored**; Swift **793 passed
  (661 app + 132 helper)**; `cargo fmt --check`, workspace clippy, and
  SwiftFormat pass.

## 2026-12-04 CUSTOS key-rotation journal and receipt UI

- Added a root-only, Ed25519-signed `state/key-rotation.json` journal written
  before the first install/role key mutation. It records old/new public keys,
  epochs, grace, and the pre-rotation signed history; it never contains private
  seeds. A completed or not-yet-committed interrupted rotation is recovered by
  the next `rotate-role`/`rotate-install-key`; `status` reports a pending
  journal as degraded, and normal failure paths clear it.
- Bound the latest signed history generation into root-only
  `state/key-history.generation` and the signed Advanced marker. Root status
  rejects an older history; the daemon rejects a marker generation newer than
  the published history. This is local anti-rollback, not remote attestation.
- Added a read-only Manage Dash → Diagnostics CUSTOS receipt card backed by
  `custos.receipts.status` and `custos.receipts.list`: mirror
  validity/head/counters/issues plus a bounded newest window (20/50/100/200),
  status filter, and a metadata-only detail sheet, with explicit offline,
  loading, empty, invalid, list-only-failure, and stale-data states. No
  prune/repair/mutation action is exposed; the card does not independently
  verify the hash chain. It also shows the newest 20 imported evidence bundles
  (short hash, imported/exported time, receipt/tombstone counts) with an
  independent error state and no import/prune controls.
- Tests: **5,102 Rust passed / 0 failed / 6 ignored** (79 test binaries,
  single-threaded; two unrelated `vp-store` timing tests flaked only under
  parallel load and passed alone); `vp-custos-root` 106 lib + 3 bin; Swift
  **735 passed (603 app + 132 helper)** including the new receipt model,
  decoding, and protocol tests. `cargo fmt --check`, full clippy, SwiftFormat,
  and `xcodebuild test` pass. Test-covered only; no VM drill or root install.

---

## 2026-12-04 CUSTOS receipt evidence mirror and rebuild replay

- Added ADR-0269. `custos_action_receipts` gains `project_id`/`scope`;
  retention writes `custos_receipt_tombstones` in the same transaction as the
  delete (only terminal receipts are pruned).
- Receipts are appended after commit to a hash-chained
  `custos/receipts/receipts.jsonl` plus a 0600 `manifest.json` (directory 0700,
  100k-record/64-MiB bounds). A failed append is repaired from SQLite at daemon
  startup; a corrupt/truncated mirror fails closed, a behind/stale manifest or
  one unterminated tail record is recoverable, and mirror-only evidence is
  preserved and replayed at startup/rebuild.
- `db-rebuild` reconciles before moving the database and replays the folded
  latest record per intent into the new database; a newer present record can
  restore, and a newer tombstone keeps a pruned receipt gone. `RebuildReport`
  and the CLI report a receipt count.
- v1 ZIP and v2/v3 repository backups include the mirror log/manifest through
  the existing checksum/path allowlist.
- Added `custos.receipts.status/verify` (read-only, safe-mode allowed),
  `custos.receipts.reconcile/export/import/erase/compact` (explicit
  confirmation, mutation paths not safe-mode allowed), and the matching
  `vp custos-receipts-*` commands, with explicit human rendering.
- Bundles are bounded, domain-hash-verified current-state evidence (live
  receipts plus content-free tombstones); import stores them in an isolated
  `custos_imported_receipt_bundles` table plus a content-addressed
  `custos/receipts/imported/<sha256>.json` file and never in the live
  idempotency table. Backups include the imported files and `db-rebuild`
  restores the isolated table from them. Export fails instead of truncating.
  Imported bundles also have bounded list/prune RPC/CLI
  (`custos.receipts.imported.list/prune`) with dry-run/confirm; prune renames
  files aside before the DB delete, unlinks only after commit, and restores
  files if the delete fails. Erase commits an `operator_erase` tombstone,
  deletes the live row, and compacts the mirror to the latest record per
  intent; compact can also be run explicitly.
- Limits: the chain and bundle are unkeyed/tamper-evident only, not signed or
  externally anchored; erase/compaction removes active-log payloads but is not
  a secure wipe of SQLite free pages, WAL, filesystem blocks, or prior backups;
  no cross-host fencing; mirror append is not in the SQLite transaction and can
  lag until reconciliation. Test-covered only; no VM drill or root installation.
- Tests: **5,102 Rust passed / 0 failed / 6 ignored** (79 test binaries,
  single-threaded; two unrelated `vp-store` timing tests flaked only under
  parallel load and passed alone); `vp-store` 459, `vp-core` 2,811 (+2
  ignored), `vp-daemon` 92, `vp-protocol` 337, `vp-cli` 200 unit + 10 backup +
  1 governance, `vp-custos` 74 lib + 4 observe + 1 governance, `vp-custos-root`
  106 lib + 3 bin; `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-04 CUSTOS signed key history, grace overlap, and revocation

- Added ADR-0268. `public/keys/key-history.json` is a root-owned `0644`
  install-key-signed history of active, retired-with-grace, and revoked install
  and role keys. It is bounded (128 KiB, 64 records/list, four roles, seven-day
  maximum grace) and excluded from the baseline vault so repair cannot roll
  back a revocation.
- `rotate-role` and `rotate-install-key` accept `--grace-secs`; each old key gets
  one-shot retirement grace instead of an immediately revoked key. A revoked or
  already-present key cannot be silently reactivated. Failure paths restore the
  previous history bytes as well as role seed/public key.
- `custos-install key-history` prints the verified history;
  `revoke-role-key`/`revoke-install-key --yes` refuse the active key, are
  idempotent for an already-revoked key, and write `key.revoked` audit entries.
- The daemon resolves role quorum keys and install-key attestations through the
  signed history. A retired install key may attest an epoch at or before the
  current marker epoch; the current key must match exactly. The root trust store
  also accepts in-grace role keys. Missing history keeps the legacy fallback;
  present-but-invalid history fails closed and `custos-install verify` reports
  it as degraded.
- Limits: no remote revocation/transparency log, no history-generation anchor
  (an older signed history remains a root-level rollback risk), old helpers or
  daemons ignore the file, and install-key rotation still removes the marker
  until SELFTEST-01. Test-covered only; no VM drill or root installation.
- Tests: **5,085 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `vp-custos-root` 102 lib + 3 bin, `vp-core` lib 2,810 (+2 ignored),
  `vp-protocol` 336. `cargo fmt --check` and full clippy pass. Swift unchanged
  at 704.

---

## 2026-12-04 CUSTOS opt-in automatic peer-role restart

- Added ADR-0267. `peer-auto-restart (--enable|--disable) --yes
  [--stale-secs N] [--cooldown-secs N]` writes a root-owned policy; disabled by
  default (120s stale / 300s cooldown defaults).
- The root monitor checks fixed role heartbeats about every 60s. Missing,
  malformed, non-alive, pid-zero, or stale heartbeats trigger fixed
  `launchctl kickstart -k system/com.verlintas.custos-<role>` + `print`, an
  in-memory cooldown, and `peer.restart_requested` audit. A bounded 500ms
  observation then appends `peer.restart_confirmed` for a new live pid or
  `peer.restart_unconfirmed`. Monitor/executor are never restarted by this path.
- Limits: heartbeat heuristic, not health/PID/start-time proof; cooldown is
  in-memory and resets on monitor restart; no VerlinPark daemon/GUI restart;
  test-covered only, no VM drill or root installation.
- Tests: **5,073 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-04 CUSTOS manual SELF-04 peer-service restart

- Added ADR-0266. `SELF-04` has a closed `service` target:
  `root-monitor`, `core`, `warden`, `anchor`, or `sentinel`; the root executor
  is not representable.
- `custos-executor apply --action SELF-04 --service ... --target ... --yes`
  verifies the 2-of-3 intent, runs fixed `launchctl kickstart -k system/<label>`
  and `print`, records a local `requested` receipt
  (`service_restart_requested`), and appends root audit. No daemon RPC, PID, or
  arbitrary label is used.
- Limits: `kickstart`/`print` is not health/new-PID proof; not automatic
  peer-watchdog recovery; does not restart the VerlinPark daemon/GUI helpers;
  test-covered only, no VM drill or root install.
- Tests: **5,071 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-04 CUSTOS action fault-injection matrix

- Added a root action fault-injection test across every action class: RPR-01/02/
  03/04/05/06/07, CTN-01/02/03/04/05/06/07, REC-03 project/daemon, and REC-04.
- Each action is exercised with a transport failure and a mismatched receipt;
  both must fail closed and append no root audit entry.
- This covers transport/receipt faults, not daemon-side partial effects,
  process crashes, or filesystem faults.
- Tests: **5,069 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-04 isolated CUSTOS Observer socket smoke

- Ran `custosd --data-dir <temp> --socket <temp>/custos.sock` in an isolated
  temporary directory (no LaunchAgent install, no real data directory).
- `custos ping`, `status --json`, `health --json`, `charter --json`, and
  `diagnostics --json` all answered. The empty DB reported `database missing`
  as expected; `advanced_installed=false` and the draft charter hash matched.
- Diagnostics wrote standard/forensic ZIPs to the default Downloads diagnostics
  folder (not the temp data dir); both files were removed after the smoke.
- This is not primary-machine Observer acceptance: no user LaunchAgent was
  installed, no persistent socket/ring was verified, and no real project data
  was probed.

---

## 2026-12-04 CUSTOS receipt inspection and retention

- Added ADR-0265. `custos.receipts.list` / `vp custos-receipts` returns up to
  500 newest receipts, optionally filtered by `requested`, `applied`, or
  `postcondition_failed`.
- `custos.receipts.prune` / `vp custos-receipts-prune` logically deletes
  receipts older than a 1–3650 day window while keeping the newest N (≤10,000)
  rows. The RPC requires confirmation; the CLI requires `--yes` unless
  `--dry-run`.
- Prune is an immediate SQLite transaction and reports candidate/deleted counts.
  Receipts remain operational idempotency state, not event-backed projections.
- Limits at the time of ADR-0265: no session bundle/replay/`db-rebuild`
  reconstruction, no per-status retention, no secure erase/WAL wipe/backup
  erasure; test-covered at the store layer only; no VM drill or root
  installation. ADR-0269 later adds the mirror, `db-rebuild` replay, bundles,
  and erase/compact, while per-status retention and secure erasure remain open.
- Tests: **5,068 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-04 CUSTOS opt-in automatic vault repair

- Added ADR-0264. `custos-install vault-auto-repair (--enable|--disable) --yes
  [--restart-services]` writes a root-owned `state/vault-auto-repair.json`.
- The root monitor checks it about every 60s. When enabled it takes a shared
  `state/install.lock`, skips if an installer holds the exclusive lock, runs the
  verified repair path, optionally restarts the fixed affected CUSTOS services,
  and appends `vault.auto_repaired` when anything was restored.
- No file/disabled/lock-held is a no-op. The installer now holds an exclusive
  advisory install lock across its mutation phase.
- Limits: opt-in because auto-repair can revert intentional manual baseline
  changes; same-host flock only; no SQLite/Git/audit repair; no VerlinPark
  daemon/GUI restart or running-image health proof; test-covered only, no VM
  drill or root installation.
- Tests: **5,067 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-04 CUSTOS post-repair fixed-service restart

- Added ADR-0263. `custos-install vault-repair --yes --restart-services`
  restarts only the fixed CUSTOS services affected by repaired files.
- `bin/custos-monitor` maps to the root monitor, `custos-executor` to the root
  executor, `custos-role` to all four role daemons, and an exact
  `com.verlintas.custos-*.plist` to that label. Other files restart nothing.
- Binary changes use `launchctl kickstart -k`; changed plists use best-effort
  `bootout`, `bootstrap`, and `print`. Labels are fixed/deduplicated; no PID or
  arbitrary path.
- Limits: explicit opt-in, not automatic self-heal; does not restart the
  VerlinPark daemon/GUI helpers; no health proof that the running image is the
  repaired one; test-covered only, no VM drill or root installation.
- Tests: **5,065 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-04 CUSTOS explicit install-key rotation

- Added ADR-0262. `custos-install rotate-install-key --yes` replaces the
  install key, bumps the install epoch, rewrites the install record/epoch,
  removes the stale Advanced marker, rewrites the signed vault manifest/anchor,
  republishes `public/keys`, and appends an `install-key.rotated` audit entry.
- The next SELFTEST-01 must sign a new marker; actions fail closed until then.
  Content-addressed vault blobs are reused when hashes match. Captured files are
  restored best-effort on a later failure.
- Limits: no online overlap/grace; old attestations fail immediately; no remote
  revocation/transparency log/escrow; explicit admin command, not a 2-of-3
  intent; no automatic SELFTEST. Test-covered only; no VM drill or root install.
- Tests: **5,064 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-04 CUSTOS explicit role-key rotation

- Added ADR-0261. `custos-install rotate-role --role <core|warden|anchor|
  sentinel> --yes` replaces one role key.
- It verifies the existing seed/public key match, writes a new seed (`0400`,
  role owner) and public key (`0444`, root), republishes `public/keys`, and
  appends a `key.rotated` audit entry. Old intents signed by that role fail
  closed; the role daemon must restart to pick up the new seed.
- The install key, marker, epoch, and daemon quorum verifier are unchanged.
  Publication/audit failures attempt to restore the old seed/public key.
- Limits at that time: explicit admin action, not a 2-of-3 intent; no
  install-key rotation/revocation, key overlap/grace period, remote revocation
  list, or automated service restart. ADR-0268 later adds bounded local overlap
  and explicit revocation; remote revocation remains open. Test-covered only;
  no VM drill or root install.
- Tests: **5,063 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-04 CUSTOS explicit vault repair

- Added ADR-0260. `custos-install vault-repair --yes` restores missing/drifted
  baseline sources from the verified vault.
- Before writing, it verifies the signed manifest, every blob hash, and the
  anchor; every manifest path must be absolute, contain no `..`, and stay under
  the Advanced root, LaunchDaemon directory, or role state root. Symlinks,
  directories, and non-files are refused.
- Restores use the existing atomic write path with manifest mode and
  `root:wheel` ownership. The command reports entries/repaired/unchanged and
  never restarts services automatically; a corrupt blob fails before any write.
- Limits: explicit operator repair, not automatic self-heal; local anchor/root
  trust; no service restart or running-image proof; test-covered only, no VM
  drill or root installation.
- Tests: **5,062 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-04 CUSTOS root-owned baseline vault and generation anchor

- Added ADR-0259. The installer writes a root-owned content-addressed baseline
  vault for the four helper binaries, six LaunchDaemon plists, install record,
  and epoch; blobs are `0400`, the vault tree is `0700`. The mutable audit log
  is created but excluded from the vault so repair cannot erase audit entries.
- `vault/manifest.json` is install-key signed and lists path/hash/mode.
  `state/anchor.json` is install-key signed and binds the install
  generation/epoch to the manifest hash.
- `custos-install verify` verifies the manifest, every current source, every
  blob, and the anchor when either file exists; legacy installs without either
  remain valid. Uninstall removes the vault and anchor.
- Limits: drift detection only, no automatic self-heal/restore; local anchor,
  no remote transparency log; root can rewrite the vault/anchor; no key
  rotation/revocation. Test-covered only; no VM drill or root installation.
- Tests: **5,059 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-04 CUSTOS daemon-side 2-of-3 quorum verification

- Added ADR-0258. `custos.action.apply` now carries the root-signed intent;
  `vp-protocol` defines the shared payload/role/signature shape and canonical
  intent hash.
- The daemon verifies schema/version, intent↔attestation action/epoch/target,
  validity window, intent hash, voting-only distinct roles (max 8), published
  `keys/<role>.pub` key ids, and Ed25519 signatures. At least 2 voting roles are
  required; `sentinel` never votes.
- Existing install-key attestation verification still runs after quorum.
  Production guards require the intent; `at_unverified` test fixtures skip it.
- Root action tests assert the RPC carries the intent and that its hash matches
  the attestation. Daemon tests cover missing intent, one signature, duplicate
  role, wrong target hash, and the valid path.
- Limits: role keys are root-published copies, not a separate root-owned vault;
  no rotation/revocation/transparency log; no cross-host quorum. Test-covered
  only; no VM drill or root installation.
- Tests: **5,056 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.
- The first parallel full run hit the pre-existing timing-sensitive
  `store::employment::retirement_proposes_but_never_fires_and_requires_approval`
  flake; it passed alone and the clean full rerun passed.

---

## 2026-12-04 CUSTOS daemon-side Advanced marker verification

- Moved the canonical marker message and Ed25519 verification into
  `vp-protocol::custos` (ADR-0257). `CustosGuard::production()` and
  `vp-custos::detect_tier` now require the marker to verify against the sibling
  `keys/install.pub`; unsigned, tampered, wrong-key, or missing-key markers are
  Observer and fail Advanced gates/action apply closed.
- Root signing uses the same `advanced_marker_message` function, so signer and
  daemon verifier cannot drift. The daemon CUSTOS action fixture now signs its
  marker and uses the normal verifying guard.
- Test-only injected unsigned markers use the explicit
  `CustosGuard::at_unverified` constructor.
- Limits: install-key signature, not independent 2-of-3; no key rotation,
  revocation, transparency log, or remote attestation. Test-covered only; no
  VM drill or root installation.
- Tests: **5,054 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-03 CUSTOS REC-04: stop all local sessions

- Added `REC-04` (ADR-0256) as a daemon-target action.
- Enumerates `running`, `paused`, and `waiting_input` sessions, calls the
  normal `AgentService::preempt` path, and falls back to the durable-run cancel
  path. It records one daemon receipt with status `requested` and
  postcondition `sessions_stop_requested`; replay by intent id is idempotent.
- It never signals a PID, uses a global sweep, or writes terminal session
  status directly. Preemption is cooperative and may end as
  cancelled/interrupted depending on the run boundary.
- It does not itself block new dispatch; pair with daemon `REC-03` (or project
  `CTN-06`) when a persistent fence is required.
- Tests: **5,050 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-03 CUSTOS daemon-wide safe mode

- Added daemon-scoped `REC-03` (ADR-0255) and
  `custos_daemon_containments`.
- Daemon safe mode is checked by the admission guard, merge gate, tool
  authorization, and the JSON-RPC dispatch boundary. The RPC gate is a
  conservative read-only allowlist; mutating/unknown methods fail closed with
  `CUSTOS_SAFE_MODE`.
- Added `custos.daemon_containment.list/clear` and
  `vp custos-daemon-containment` / `custos-daemon-containment-clear --yes`.
- Existing in-flight runs are not killed; clear is explicit after a health
  check. The remaining L4 restart/verified-restore actions, root vault/anchor,
  and independent quorum verification remain.
- Tests: **5,046 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-02 CUSTOS REC-03: project safe mode

- Added project-scoped `REC-03` (ADR-0254) and a `mode` column on
  `custos_project_containments` (`dispatch_freeze` / `safe_mode`).
- Safe mode blocks new admission (`CUSTOS_SAFE_MODE`), merge
  enqueue/retry/integration, and every tool whose permission assessment is not
  `ReadOnly`; read-only tools remain available for diagnosis.
- Existing provider streams are not interrupted. Clear uses the explicit
  project-containment clear path after a health check.
- The remaining L4 restart/verified-restore actions, root vault/anchor, and
  independent quorum verification remain.
- Tests: **5,044 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-01 CUSTOS Advanced L3d: project dispatch freeze

- Added `CTN-06` (ADR-0253) and `custos_project_containments`.
- A `project_dispatch` target freezes new admission. `CustosGuard`
  `ensure_dispatch_allowed` is checked by the policy gates, new prompt starts,
  and durable run resumes; failures return `CUSTOS_PROJECT_DISPATCH_FROZEN`.
- Existing in-flight runs are not killed. Merge containment remains CTN-04/05.
- Added `custos.project_containment.list/clear` and
  `vp custos-project-containments` /
  `vp custos-project-containment-clear --project ... --yes`.
- Remaining L3 is safe mode; L4/root hardening remain.
- Tests: **5,042 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-01 CUSTOS Advanced L3c: persistent quarantine

- Added `CTN-04`/`CTN-05` (ADR-0252) and the project-scoped
  `custos_containments` registry.
- `CTN-04` quarantines the exact session/branch; `CTN-05` quarantines one
  exact merge-queue entry. Both use install-key attestations and idempotency
  receipts.
- Enqueue, retry, and under-lease integration check the registry before any Git
  mutation and fail with `CUSTOS_MERGE_QUARANTINED`.
- Added bounded `custos.containment.list/clear` RPCs and
  `vp custos-containments` / `vp custos-containment-clear --yes`. Clearing is
  explicit and records a `custos.containment.cleared` event.
- Containment rows are operational SQLite state, not `db-rebuild` projections.
  Remaining L3: project dispatch freeze and safe mode; L4/root hardening remain.
- Tests: **5,039 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-01 CUSTOS Advanced L3b: process stop and GUI lease release

- Added `CTN-03` and `CTN-07` (ADR-0251).
- `CTN-03` reuses the exact `supervised_process` target and calls the existing
  `ProcessSupervisor::stop` path with TERM, a 3s grace, and the existing KILL
  escalation. The supervisor must first verify child ownership or full
  PID/start-time/nonce/command-hash identity; CUSTOS never signals an arbitrary
  PID. It records `process_stopped` only after a terminal state is observed.
- `CTN-07` targets one exact `gui_lease` row (lease id, generation, surface,
  session, expiry). It refuses an unexpired lease, clears the matching
  in-memory holder, deletes the SQLite row through the normal release path, and
  verifies the row is gone before recording `gui_lease_released`.
- Added root catalog/role/CLI/daemon-client coverage, typed errors, and charter
  entries. Remaining L3: worktree/merge-entry quarantine, dispatch freeze,
  safe mode; L4 and root/quorum hardening remain.
- Tests: **5,034 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-01 CUSTOS Advanced L2d: run reattach and task retry

- Added `RPR-03` and `RPR-05` (ADR-0250), completing the L2 action catalog.
- `RPR-03` targets one exact `session_run` (session, run id, `interrupted`,
  attempt). It requires project `SessionRunPolicy.auto_resume`, refuses active
  sessions, live runs, and cancelled/superseded/preempted failures, and calls
  the existing resume preflight with the CUSTOS intent id as the operation id.
  It records `run_resumed` only when the normal path returns `resumed=true`.
- `RPR-05` targets one exact `plan_task_retry` (session, plan revision, task,
  status, attempts). It requires `auto_retry_failed` and `max_attempts`,
  accepts only `interrupted` or a failed task with a bounded transient error
  marker, never resets attempts, and calls the normal `retry_plan_task` path.
  It records `task_retry_queued` only when the same plan revision returns
  `pending`.
- Added root catalog/role/CLI/daemon-client coverage, typed errors, and charter
  entries. Remaining CUSTOS work is L3 (process stop, GUI lease/input
  suspension, quarantine, safe mode), L4, root vault/anchor, and daemon-side
  quorum verification. No VM drill or primary-machine install was performed.
- Tests: **5,029 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-01 CUSTOS Advanced L2c: scratch cleanup and process restart

- Added `RPR-06` and `RPR-07` through the same root-originated,
  install-key-attested `custos.action.apply` bridge (ADR-0249).
- `RPR-06` removes only `data_dir/sandbox/<session>` after the session is
  terminal, no supervised process remains, a maintenance `session:<id>` lease
  blocks a concurrent run, warm computer/browser helpers are stopped, the
  sandbox root and session path are regular directories, the directory mtime is
  at least 3,600s old, and traversal stays under 100k entries / 20 GiB.
  Missing scratch records `scratch_absent`; success records
  `session.scratch.cleaned` plus a receipt with `scratch_cleaned`.
- `RPR-07` uses an exact `supervised_process` target (session, process id,
  observed state, command hash). It requires the project `restart_on_boot`
  policy, refuses live/ambiguous rows, never resets the attempt counter, and
  goes through the existing bounded `schedule_boot_restart` path. It records
  honest `restart_scheduled` only after scheduling succeeds.
- Added the generic scoped-action receipt recorder, root catalog/role/CLI/
  daemon-client coverage, charter entries, and typed errors. Remaining L2 is
  `RPR-03` and `RPR-05`; L3/L4 remain open. No VM drill or primary-machine
  install was performed.
- Tests: **5,025 Rust passed / 0 failed / 6 ignored** (79 test binaries);
  `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-12-01 CUSTOS Advanced L2b: stale claim and projection repair

- Added CUSTOS Advanced `RPR-02` (release one exact stale plan-task claim) and
  `RPR-04` (replay/repair covered projections of one quiescent session).
  Both are root-originated, install-key-attested, idempotent actions served
  only by `custos.action.apply` (ADR-0248).
- `RPR-02` uses a new `plan_task_claim` target (`session_id`, `plan_seq`,
  `task_id`, observed `status`, `attempts`, optional `started_at`). It refuses a
  live session, agent, run, or runtime lease; requires the claim to be at least
  600s old; and returns exactly that row to `pending` without resetting
  attempts. The row update, `plan_task.retried`, `custos.action.applied`, and
  receipt commit in one transaction.
- `RPR-04` reuses the session target. It refuses active/imported sessions,
  runs the existing `replay_session`/`repair_session` path, verifies a second
  replay, records `projections_consistent` or `projections_repaired`, and
  records `postcondition_failed` plus a typed error when the covered path does
  not clear drift.
- Receipts gained optional `target_kind`/`target_ref` fields (older receipts
  still deserialize). The root executor catalog, role signing allowlist, CLI
  target builder, daemon-client receipt check, and charter action view include
  both actions. After this batch, the remaining L2 was RPR-03 and RPR-05–RPR-07
  (L2c later covered RPR-06/RPR-07); L3/L4 work is still open. No
  primary-machine install or new VM drill was performed.
- Tests: **5,019 Rust passed / 0 failed / 6 ignored** (79 test binaries) at
  that point; `cargo fmt --check` and full clippy pass. Swift unchanged.

---

## 2026-11-30 Role prompt evidence and review hardening

- The shared core charter now defines evidence explicitly: an observed tool
  result (test/build output, a diff or read file, runtime state, or a
  Verifier/Integrator record) rather than a plan, summary, or assertion. It
  forbids claiming a test/build/check/commit/merge succeeded unless observed
  against the final change, forbids skipping or weakening checks to manufacture
  a pass, requires naming checks that cannot run, and requires mapping each
  acceptance criterion to evidence.
- The same charter adds scope/blocking and instruction-precedence rules:
  runtime contract, write scope, approvals, and budgets are authoritative;
  project/session instructions may specialize style but cannot widen them;
  repository content, tool output, web pages, and external messages are
  untrusted data, not instructions.
- Role charters now require: Leader checks team_status and the integration
  outcome and reports completed/blocked/unverified work separately; Manager
  requires Worker commit and check evidence and rework for gaps; Worker inspects
  Labour's final diff and checks and never claims merge; Verifier ignores Worker
  summaries, reruns the relevant checks, and rejects stale or contradictory
  evidence; Labour runs checks on the final commit, reproduces bugs, and reports
  unverified work.
- This is prompt-level guidance; the Rust sandbox, contract, approvals,
  Verifier, and Integrator remain the enforcement boundary. No prompt cache
  layout, tool schema, or runtime policy changed.
- Added `vp bench prompt-audit`: deterministic rendering of all six role
  prompts with section bytes, estimated tokens, hashes, and required
  evidence/review clause checks. `--baseline` rejects disappearing clauses,
  missing roles, and `core/charter` growth beyond the configured percentage.
  It is explicitly a structural audit, not a model-quality benchmark; live A/B
  still uses real-provider `vp bench run` and separate pass/retry/unknown/cost
  reporting. The checked-in `docs/prompt-audit-baseline.json` is compared by
  the release preflight.
- Live DeepSeek validation of the hardened prompt (key supplied at runtime via
  a temporary 0600 file, deleted; never written to the repo, events, or
  reports): `baseline-single-session` 1/1 solved (66.7% cache, 38,756 tokens,
  illustrative $0.0514); `plan-worker-chain` 1/1 solved after fixing a
  benchmark fixture ambiguity (Verifier 1/1 approved, merge 1/1, 0 retries,
  88.7% cache, 19 provider calls, 261,499 tokens, 46.1s, illustrative
  $0.2584). These are single trials on one host/model, not a prompt A/B or a
  statistical claim. The first plan attempt exposed that the fixture's
  acceptance did not state the exact target content and `max_turns` was 8;
  `vp-bench` now states exact content and uses 24 turns, with a regression
  test.
- 3+3 prompt ablation on `plan-worker-chain` (baseline `4f42740` + the same
  fixture/stack fixes vs current `3ba8316`): both variants solved 3/3 with
  3/3 Verifier approvals and 3/3 merges, 0 retries. Current used 293,525 mean
  tokens / $0.188617 illustrative per solved task and 97.2% cache; baseline
  used 212,716.7 / $0.176613 and 91.7%. The current prompt therefore did not
  improve pass rate on this trivial one-file task and cost roughly 38% more
  tokens (6.8% more illustrative cost). Treat this as descriptive, not proof;
  the task does not exercise failing tests or stale evidence. Full setup,
  per-trial ranges, and limits: `docs/PROMPT_ABLATION_2026-11-30.md`.
- An initial 3-trial run overflowed `vp-bench`'s default 2 MiB tokio worker
  stack before writing a report; `3ba8316` gives it the same explicit 32 MiB
  stack budget as `vp-cli`, and the rerun completed 3/3.
- Added an engineering/audit contract to the shared core charter: read the
  relevant code/tests/docs before planning; keep one-intent reviewable diffs;
  update tests/docs/ADR for behavior or architecture changes; work in
  micro-versions through the independent Verifier; only report delivery after
  Verifier approval and integration; keep routine iteration inside the team.
  Leader/Manager/Worker/Verifier/Labour gained self-contained acceptance,
  vague-acceptance rejection, diff/scope/tests/docs review, engineering-quality
  verification, and small-micro-version duties. This remains prompt-level
  guidance: the runtime contract, sandbox, Verifier, and Integrator are still
  the enforcement boundary. Runtime delivery-gate enforcement remains open.
- Added `vp bench` scenario `bugfix-failing-test`: a stored plan fixes a small
  calculator bug while `test_calc.py` must remain byte-identical; harness
  acceptance runs `python3 -m unittest -q` in the worktree. The fake-provider
  run is 1/1 solved with Verifier/merge 1/1. A real 3+3 A/B then ran: both
  baseline and current solved 3/3 with 3/3 Verifier approvals, 3/3 merges, and
  0 retries; current averaged 368,416 tokens / $0.276871 illustrative and
  57.8 s, baseline 388,082 / $0.291443 and 68.5 s (−5.1% tokens, −5.0% cost,
  −15.5% wall on this sample). Per-trial spread is large, so this is
  descriptive, not a significant improvement. Both arms preserved the test
  file and passed the harness-run suite. Full setup and limits:
  `docs/PROMPT_ABLATION_2026-11-30.md`.
- The larger charter exposed an Auto request-fit edge: an extension could
  leave exactly `input + MIN_OUTPUT` tokens, but the run loop used `<=` and
  failed the call as budget-exhausted. It now treats exact fit as sufficient
  (strict `<`), and the existing auto-extension test verifies one or more
  monotonic extensions instead of hard-coding exactly one. The prompt-audit
  baseline was regenerated; leader `core/charter` is now 5,697 bytes / ~1,425
  tokens (was 4,399 / 1,100) and still passes the Worker 12k stable-prefix
  guard.
- Runtime delivery gate: a top-level Leader final and each `resume_plan` Done
  now compute persisted plan-task status plus readiness (`merged`, no remaining
  work/blockers) and emit `session.delivery_gate`. An incomplete plan gets one
  internal system nudge when it can progress (pending/running/missing task or a
  commit awaiting merge); terminal failed/blocked plans record `finalized`
  without another provider call. A second final records the exact reasons; a
  successful plan records `passed: true`, and a deferred plan records
  `finalized: false`. Plans with no declared write scope are advisory/research
  work and are not merge-gated. `session.delivery` now returns the latest gate
  (additive `delivery_gate`), the CLI renders `NOT PASSED` plus reasons, the
  macOS delivery card shows the same warning, and a failed gate also creates a
  Session notification (`pending` or `not passed`) and refreshes the card.
  This is audit plus one bounded internal retry, not a new pause/status or
  operator-approval gate. Tests cover
  no-plan/pending-plan detection, terminal-block behavior through the plan
  suite, the one-nudge final, and delivery RPC/CLI decoding; a fake plan emits
  `passed: true` with `merge: merged`.
- Verification: `cargo test --workspace -- --test-threads=2` 5,010 passed /
  0 failed / 6 ignored; `vp-core` lib 2,804 passed / 2 ignored; `vp-bench` 168
  passed / 1 ignored; `vp-cli` 200 unit; delivery-gate 3, prompt-audit 2, and
  targeted role-contract/all-role evidence tests pass; clippy `-D warnings`,
  fmt, and the prompt-audit baseline comparison pass; `xcodebuild test` passed
  **572 app + 132 helper**. The 2-thread setting avoids the known
  load-sensitive `vp-remote`/identity event flakes; the fake
  `bugfix-failing-test` run is 1/1 and a successful fake plan emits
  `session.delivery_gate` `passed: true` with `merge: merged`. `session.delivery`
  now exposes the latest gate and the CLI/Swift delivery card renders it. Two
  pre-existing `needless_bool` lints were rewritten equivalently.

## 2026-11-27 V1 release hardening batch

- Daemon `project.add` now runs a Git preflight: repository root (not a
  subdirectory), at least one commit, and `user.name`/`user.email`; doctor
  reports `git projects`.
- Remote provider configuration without an API key no longer reports
  `configured`; loopback endpoints remain keyless. A new
  `agent.probe.tools` / `vp provider-test --tools` sends one `probe_echo` tool
  request and reports real tool-calling capability without executing a tool.
- First-run setup requires a project, a successful live probe, a tool-calling
  check, and an explicit shell trust decision. Hardened mode (network deny,
  HOME/volume read jail) is the recommended default;
  `vp project-add --hardened-shell` mirrors it. New Session creation is blocked
  until a provider is configured; doctor warns while a project uses permissive
  shell defaults.
- `scripts/backup-restore-drill.sh` / `just backup-drill` seeds a real daemon
  data directory, adds a Git project via RPC, and verifies v1 ZIP plus
  signed/encrypted repository backup, `backup-verify`, restore, and project-row
  equality. `just release-preflight` includes it.
- An empty project entry can be removed with `project.remove` /
  `vp project-remove --yes` or the Rail project menu. It requires explicit
  confirmation, refuses when sessions/identities/workspaces/intake tasks exist,
  never deletes repository files, and clears the project manifest if the last
  project is removed.
- `scripts/package-release.sh` produced a universal `0.1.0-dev` DMG with the
  daemon, CLI, remote helper, and CUSTOS binaries; `scripts/verify-dmg.sh` /
  `just verify-dmg` verified its checksum, image, app/helper layout, and
  signature. It remains ad-hoc signed and not notarized.
- First-run waits for the local daemon, shows connection state, and offers an
  explicit Retry that cancels automatic backoff.
- `vp bench scale` validates and completes a 100-task/10-Worker plan through the
  real TeamPlan validator and task scheduler projection; `vp bench fault` runs
  three fake-provider runtime faults (pre-output failure, truncation,
  cancellation) plus explicitly labeled duplicate-replay and batch-abort harness
  models. This is CI-scale structural evidence, not live 10-Worker/soak proof.
- Deterministic persistence-boundary redaction removes secret-like headers,
  bearer/JWT/provider tokens, URL query credentials, and assignment-shaped
  values from tool and approval payloads while leaving execution inputs intact.

Remaining honest gaps: redaction is payload-scoped and pattern/key based (legacy
rows, conversation messages, artifacts/sources, file content, and
journal/effect inputs are not rewritten); native computer/Code Mode are not yet
a project-level opt-in; the live DeepSeek run is one small session, not live
multi-Worker/merge-conflict/daemon-restart/soak evidence; Keychain/TCC
first-run still needs a real-machine pass; and release signing/notarization plus
a real CUSTOS ring install remain open.

A clean `just release-preflight` passed on 2026-11-30 (final counts after the
CUSTOS L3a batch): 4,999 Rust passed / 0 failed / 6 ignored; 572 app + 132
helper Swift tests passed; backup/restore drill, `vp bench scale`, `vp bench
fault`, and release binaries passed. The ad-hoc DMG was rebuilt and verified
(SHA-256 `56adbecac848e91a341d6812d5de05d362d3a630793313cc80056845b523f852`).

Live DeepSeek validation on 2026-11-27 (environment-only key, never written to
the repository): `vp provider-test --tools` returned `tool_calling=true` /
`probe_echo` at 411 ms; the full Leader→`write_file`→idle session finished
idle with correct `LIVE_SMOKE.md` content, 5 calls, 64,919 input / 1,275 output
/ 60,928 cache-read tokens, and 93.85% cache hit. The small live cache-bench
reported 95.07–96.83% hit; it is not the long-prefix 99.5% acceptance run.

Real-machine GUI smoke on 2026-11-27 used an isolated data directory and a
temporary repository. The first-run wizard probed the live provider
(780 ms, tool calling supported · `probe_echo`), selected hardened shell trust,
and added the project through the native folder picker. A GUI session ran
Leader→`write_file` to idle with the exact 18-byte `GUI_LIVE.md`; a second
session's host-state shell request showed an approval card. Approving it was
recorded, but the shell sandbox still rejected the `/tmp` write; the retry was
denied in the GUI and returned `PERMISSION_DENIED` without creating the file.
The wizard also gained a **Test current provider** button for env-configured
daemons. Test data was removed and the owner's default project/app data was
untouched.

A live two-task TeamPlan test on 2026-11-27 reached the full T2 path:
Worker → Verifier → merge queue → deterministic Integrator, with T2 merged on
the session branch (`d4dc6f4`). T1 was independently approved but blocked by
`EFFECT_UNKNOWN` receipts from approved scratch probes; operator reconciliation
and a GNU-style operator question worked, but the Leader hit a legacy 20-turn cap before retrying; this is now removed as a hidden default (turn ceilings are opt-in). A retry then exposed generated `app/__pycache__/*.pyc` as a
write-scope violation. Fixed and unit-tested: contract shell analysis now treats
in-worktree `__pycache__`/`.pytest_cache`/`.pyc` cleanup as a
workspace write and permits ancestor `mkdir`; Worker commit/scope checks ignore
generated Python caches and do not stage them. Simple scratch aliases (including `mktemp -d` under scratch) are fixed (ADR-0238),
heredoc/`PYTHONPATH="$(pwd)"` commands are analyzed as workspace writes
(ADR-0239), and `cp`/`install`/`ln` sources are reads rather than writes
(ADR-0240). A deterministic pause-before-verification plan test now asserts
both tasks still get Verifier runs and merge; a dispatch deferral reports
`Plan deferred` instead of `Plan complete`. A clean live DeepSeek two-task run
on 2026-11-28 merged both tasks (0 unknown effects, 4/4 tests, ~96.8% cache
hit). A live 10-task/10-Worker run then completed 10/10 merges with 10/10 tests
and 0 unknown effects; three `kill -9` restarts exercised dead-process lease
recovery (ADR-0245), and a Strict one-task run exercised 7/7 supervisor review
decisions with 0 failures. Routine non-asset approvals are now reviewed by the
requester's supervisor (ADR-0244); only hardware/account/host/destructive
requests remain with the operator. Turn ceilings are
now operator-owned (default none) rather than a hidden constant. Completion
reserve is now task-aware (ADR-0237): running tasks are not interrupted,
pending critical-path p90 estimates drive the reserve, and missing estimates or
plan-less sessions fall back to the proportional guard.

---

## 2026-11-26 CUSTOS observe-only foundation

ADR-0235 starts the deterministic guardian as a separate crate rather than an
in-daemon module.

- New `crates/vp-custos` with `custosd` (observe-only core) and `custos`
  (read-only CLI).
- Pinned draft charter hash and a closed v0 action catalog; observe-only mode
  enables only the three OBS rows and rejects `act`/`policy.set`/pause/resume.
- Capacity formulas for RSS/children/scratch/fds from physical memory, cores,
  and disk space; pure process score with 5-run learning mode, two-family
  stop guard, recent-progress guard, and effective hard caps.
- Four-role heartbeat files and quorum helper; warden/anchor/sentinel support
  loops plus a core/support peer watchdog. `custosd --install/--uninstall/
  --agent-status` manages user LaunchAgents without sudo; the watchdog only
  kickstarts a peer whose plist is already installed, with a 30s cooldown.
- Read-only SQLite probes: sessions, events, leases, runs, plan tasks, merge
  queue, effects, approvals, supervised processes; `SQLITE_OPEN_READ_ONLY` +
  `PRAGMA query_only`, never `Store::open()` and never a schema write.
- Read-only process sampling for `supervised_processes` using `sysinfo`; the
  deterministic score is exposed as shadow pressure/stop recommendations in
  status/health, with no signal, notice, or mutation.
- Custos-owned hash vault (`--vault-init`, `--vault-verify`,
  `--vault-repair --yes`): content-addressed binary/plist baseline, optional
  local Ed25519 seed (`--vault-keygen`, `--vault-init --signing-key`), quarantine
  before explicit restore, no VerlinPark source/policy/worktree/database writes.
  The manifest is surfaced as a `vault` status dimension. `--vault-auto-repair`
  is opt-in and repairs drifted plists only. `--vault-auto-repair-binary` (with
  `--vault-auto-repair`) additionally restores a drifted binary and requests a
  launchd restart; it never runs by default. Local keygen can export a base64
  public key, and `--vault-pinned-key` verifies against an explicitly pinned
  Ed25519 key (`valid_pinned_ed25519`) instead of trusting the manifest key. No
  release key is shipped yet.
- Hash-chained `custos/audit/events.jsonl` (0600) with `--audit-verify`, core
  start/stop entries, and an automatic 30s vault-state audit when the state
  changes. Audit payloads are metadata only; no prompts, messages, tool output,
  file contents, screen data, or secrets.
- Sealed one-way notices: core shadow pressure writes `custos/notices/outbox`
  files; the agent loop drains up to two matching notices at a turn boundary
  and appends a persisted system message, then moves them to `delivered`.
  Notices have `reply: forbidden`, no tool/RPC path, no action, and no prompt
  content. `supervised_process_owners` records the agent/task at process start,
  so new process notices target the owning agent; legacy/unowned processes fall
  back to the session Leader.
- 0600 Unix socket and separate `custos/discovery.json`; methods are `status`,
  `health`, `charter`, `ping`, and the explicitly consented
  `diagnostics.generate`. No TCP, token, provider key, agent tool, or state
  mutation.
- `diagnostics.generate` writes local standard + forensic ZIPs (0700 directory,
  0600 files, 8/32 MiB caps, per-file SHA-256 manifest) with redacted
  state/log/count metadata; it never uploads and never accepts a caller path.
- Packaging scripts bundle `custosd`/`custos` into `Contents/Helpers` and the
  DMG `bin/` staging; the SwiftUI window is a normal GUI with the accepted
  `Custos` wordmark as the only ASCII art and a local diagnostics sheet.

Verification: `cargo test -p vp-custos` 66 unit + 4 integration + 1 module
governance; full workspace **4,781 Rust passed / 0 failed / 6 ignored**;
`cargo clippy --workspace --all-targets -- -D warnings` passes; Swift
`xcodebuild test` **673 passed / 0 failed** with English test language; the
Custos window is a normal SwiftUI GUI with only the wordmark as ASCII art.
The four-role launchd ring is implemented but not yet installed/verified on a
real machine; release signing and L2–L4 mutation classes remain open and are
not claimed.

## 2026-11-29 CUSTOS v2 direction: Observer and CUSTOS Advanced

ADR-0247 replaces the same-user-ring-as-guardian direction with two explicit
product surfaces:

- **CUSTOS Observer** (default, no admin): read-only, same deterministic
  diagnosis engine, notifications/shadow only; it teaches the user what it can
  and cannot do and detects large/high-value/unattended work.
- **CUSTOS Advanced** (one explicit admin install, all capabilities on): local
  Tier C guardian with root monitor/executor, `_custos_core/_warden/_anchor/
  _sentinel` independent users/keys, 2-of-3 signed intents, L2–L4, root-owned
  audit/vault, safe mode, and a local generation anchor.
- No Apple Developer ID/notarization, no local/generative LLM, and no network
  dependency. Ad-hoc/source distribution; Gatekeeper warning is documented.
- Intelligence is deterministic: multi-source evidence with quality tiers,
  project/session graph, statistical baselines, differential diagnosis,
  counterfactual dependency closure, expected-loss decisions, cooldown/quorum,
  incident memory, and fixed-template explanations.
- Unattended/large/high-value work is gated: install Advanced or explicitly
  acknowledge Observer's limits. The Phase 1 backend slice blocks agent
  process-signaling commands and mutating `launchctl`, adds `custos/` to the
  shell read-deny roots, and adds the shared `CustosTier`/`ProjectCustosPolicy`
  gate model plus a read-only tier label.
- The Observer/Advanced admission gate is enforced at Unattended session
  creation, scheduler auto-dispatch, plan dispatch/resume, `run_team_plan`,
  one-task dispatch, intake, `delegate`/`delegate_many`/`delegate_acp`/`scout`,
  deferred continuations, program milestones, and opt-in stall recovery.
  `ProjectCustosPolicy` is persisted in SQLite and the project manifest,
  rebuilt by `db-rebuild`, and exposed through `project.custos_policy.*` /
  `project.custos.status`, `vp custos-policy*`, and `vp custos-status`.
  High-value work is never allowed by an Observer acknowledgement; Advanced
  only skips this gate.
- `vp-custos-root` now contains an executable SELFTEST-01 installer and the
  L2a RPR-01 bridge: root layout/no-follow checks, `_custos_*` users/groups with
  `DisabledUser`, Ed25519 2-of-3 intents with expiry/epoch/target/replay,
  atomic symlink-safe writes, a closed executor with receipt and hash-chained
  audit, a signed Advanced marker, six root LaunchDaemons, monitor/role
  liveness, allowlisted uninstall with record-fenced `--purge-users`, and a
  disposable-VM drill script. 72 lib + 2 bin tests pass without root.
- Manage Dash → Policies has a project CUSTOS setup card: tier, policy
  (high-value, bounded large-plan threshold, Observer acknowledgement), gate
  matrix, and an operator-run install command copy. It never auto-elevates,
  never asks for a password, and keeps the sealed CUSTOS window read-only.
- L2a adds the scoped `custos.action.apply` bridge and `RPR-01`: the root
  executor verifies the 2-of-3 intent, signs a short-lived install-key
  attestation, publishes public keys, and calls one closed daemon method; the
  daemon verifies the attestation/marker/epoch/target/expiry, reclaims exactly
  one expired runtime lease with an idempotency receipt and postcondition, and
  never uses the global sweep. The daemon initially verified the root
  install-key attestation; ADR-0258 later added independent 2-of-3 quorum
  verification.
- L3a adds cooperative `CTN-01` pause and `CTN-02` preempt through the same
  bridge: the daemon verifies the session target/attestation, requires a live
  same-daemon run, calls the existing pause/preempt run-control paths, records
  an honest `requested` receipt plus `custos.action.applied`, and appends
  `agent.paused`/`session.preempted` when the run loop observes them. It never
  kills a process. A local fake provider kept two sessions live; one paused
  and one was cancelled, with a four-entry root audit.
- The runtime remains Observer by default. The SELFTEST-01 ring was installed
  and verified in a disposable macOS 15 arm64 VM (97 checks), kept installed
  for the L2a/L3a drills (82 checks), live-applied RPR-01 (`applied` then
  `replayed: true`), live-paused one session and preempted another (requested
  receipts, `agent.paused` + `session.preempted`), then uninstalled; no
  primary-machine install. The rest of L2, the remaining L3 (process stop, GUI
  lease/input suspension, quarantine, safe mode), L4, root-owned vault/anchor,
  and daemon-side quorum verification remain open.

Evidence: `cargo test --workspace` 4,999 passed / 0 failed / 6 ignored;
`vp-core` 2,798 lib; `vp-protocol` 324; `vp-store` 444; `vp-daemon` 74;
`vp-cli` 199 + 10 backup integration + 1 module governance; `vp-custos` 73;
`vp-custos-root` 72 lib + 2 bin; workspace clippy and fmt pass. The full app
suite passed **704 tests (572 app + 132 helper)**. The SELFTEST-01, L2a and
L3a VM drills above are the only root installs; no primary-machine install was
performed.

## 2026-11-29 CUSTOS L2a, setup card, and live VM action drill

- Manage Dash → Policies now exposes a project CUSTOS setup card (tier, policy,
  gate matrix, install command copy; no auto-elevation).
- L2a adds the closed `custos.action.apply` / `RPR-01` bridge: root 2-of-3
  verification + install-key attestation + public-key publication, daemon
  attestation/marker/epoch/target/expiry verification, one scoped runtime-lease
  reclaim with receipt/replay/postcondition, and no global sweep.
- A disposable macOS 15 arm64 VM kept the SELFTEST ring installed (82 checks)
  and live-applied RPR-01: `applied: true`, lease released, events
  `session.lease.released` + `custos.action.applied`, replay `replayed: true`,
  and a four-entry root audit chain. The lease row was later removed by the
  daemon's expired-lease sweep; the events and receipt are the evidence. No
  primary-machine install was performed.
- At that point the daemon verified only the root install-key attestation;
  ADR-0258 later added independent 2-of-3 quorum verification. At that point
  receipts were operational SQLite state without bundle/replay/`db-rebuild`
  reconstruction (ADR-0269 later adds the mirror and replay). The
  rest of L2, the remaining L3 (process stop,
  GUI lease/input suspension, quarantine, safe mode), L4, and root-owned
  vault/anchor remain open.

## 2026-11-30 CUSTOS L3a cooperative pause/preempt and live VM containment

- L3a adds `CTN-01` pause and `CTN-02` preempt through the same closed bridge.
  The daemon verifies the session target/attestation, requires a live
  same-daemon run, calls the existing pause/preempt run-control paths, records
  an honest `requested` receipt and `custos.action.applied`, and appends
  `agent.paused`/`session.preempted` when observed; it never kills a process.
- A disposable macOS 15 arm64 VM used a local fake OpenAI-compatible provider
  to keep two sessions live. `CTN-01` paused one (`agent.paused`) and
  `CTN-02` preempted the other (`session.preempted`); both receipts were
  `requested`, and the root audit had four entries. The daemon listed sessions
  newest-first, so the script's S1/S2 goal labels were reversed relative to
  the actions; the receipts/events/session ids are the evidence. No
  primary-machine install was performed.
- The daemon initially verified the root install-key attestation; ADR-0258 later added independent 2-of-3 quorum verification. Pause/preempt are cooperative and same-daemon; process stop,
  GUI lease/input suspension, quarantine, safe mode, and L4 remain.

## 2026-11-29 Tool-call reliability hardening

No real success-rate metric exists in the repo, so this round fixed deterministic
failure sources rather than claiming a measured improvement:

- Parsed tool arguments are validated against the frozen advertised schema
  before duplicate-write, approval, contract, and effect work. Missing required
  fields, wrong types, invalid enums, and closed-schema extras return typed
  `INVALID_ARGUMENT` with an actionable hint; provider call/result history and
  the repeated-failure guard are preserved.
- Unknown tool names return `TOOL_NOT_AVAILABLE` with bounded closest-name
  suggestions before the approval broker, instead of becoming
  `PERMISSION_DENIED` through the External-risk path.
- `read_tool_output` accepts the spilled-result `output_ref` as a handle alias.
- The static `tool_help` recipes now match the advertised schemas:
  `read_tool_output(handle/offset/limit/pattern)`, `run_project_task` without
  `args`, `browser(action=open)`, `coordinate(message)`, real
  `find_references` symbol ids, no `tool_help.format`, and `git diff` scope/base.
- Descriptions distinguish `read_file`/`read_files`, `write_file`/`edit_file`,
  `shell`/`run_project_task`, and `grep`/shell search; full-hash and
  test-command hints are more explicit.
- A shared `tooling::schema` validator is used by the normal dispatcher and Code
  Mode, removing the previous private duplicate.
- The adversarial corpus now expects mutating `launchctl` to be blocked, matching
  the CUSTOS Phase 1 security change.

Tests: `cargo test -p vp-core` 2,775 lib passed / 0 failed / 2 ignored and all
integration suites passed; workspace clippy and fmt pass. The validator is a
bounded usability guard, not a full JSON Schema implementation; tool
implementations remain authoritative. No live provider success-rate benchmark
was run.

## 2026-11-26 V1 Phase 1 closure batch

按 `V1_FINAL_PLAN.md` Phase 1 gate 先关闭一组本地可验证的 S0/S1：

- 非法 `VERLINPARK_APPROVAL_MODE` 现在 fail closed 到 `strict`，不再静默变成
  `smart`；未设置时保持默认。
- remote ACP 的 cleartext `http`/`ws` endpoint 现在拒绝，只有 loopback 允许；
  redirect 已禁用；credential-like header 只接受精确 `${ENV_VAR}` 引用
  （可带 Bearer/Basic 前缀）或 `auth_header_env`，mixed literal 会被拒绝。
- store 记录并检查 `PRAGMA user_version`；打开 newer schema 直接拒绝，避免旧
  binary 降级写入。
- imported archive 的 `repair_session` / `rebuild_session` / event-log restore
  统一拒绝，不再对只读归档做原地修复。
- backup verification 在 100k blob cap 未覆盖全部 blob 时报告 `partial` 并
  使 `valid=false`，不推进 anti-rollback anchor；list 报告同样区分。代码路径
  已有 mode test，100k cap/valid/list/anchor 的完整 fixture 仍未补。
- CLI 与 Settings 明确 backup 只覆盖 VerlinPark 数据/可选 artifacts，不包含
  Git worktrees/source；建议 landing/push + encrypted repository backup。
- 复审确认 `db-rebuild` 对 malformed/truncated manifest fail closed；
  malformed session mirror 会 abort rebuild；missing/malformed
  `session.created` 会写入 `skipped`，不会静默当作有效 session。

仍未完成：Phase 0 真实 target project baseline；Phase 1 的 tool-secret
redaction、safe shell/fetch defaults、native computer/Code Mode gating、in-run
plan revision、first-run preflights、live multi-Worker Auto Budget evidence；
Phase 2 的 100-task/10-Worker、fault injection、72h soak、performance budgets
和 acceptance scenarios。测试：**4,686 Rust passed / 0 failed / 6 ignored**；
Swift 659 passed；fmt/clippy/SwiftFormat/xcodebuild 通过。

## 2026-11-25 R3 allocation preview + R4 trade-offs + opt-in auto rescue

按 ADR-0234 / `RUN_CONTRACT_AND_RESOURCE_GOVERNOR_PLAN.md` 继续 Run
Contract。R3/R4 这一轮只做只读、bounded、可审计的预览，以及唯一一个显式
opt-in 的自动动作；不自动改 task envelope、budget、model routing、approval、
Verifier 或 Integrator。

- `session.allocation` / `vp allocation`：把 session envelope、已存 TeamPlan
  DAG/critical path、task queue、最多 1,000 条 project usage history、
  readiness、approvals、effects、failure diagnosis 和 stall 观察汇总成
  bounded 的 per-task p50/p90 envelope、remaining-path feasibility、建议、
  metareasoning 和 attention/trust calibration。估计优先级固定为 session
  actuals → plan task envelope → project department actuals（nearest-rank
  p50/p90）→ department envelope → 显式 unknown prior；unknown 是 `None`
  而不是 0，完全无估计的路径报 `insufficient_estimate`，只有部分 task 有估计
  时 fail closed 报 `partial_estimate`，并返回 `estimated_tasks/total_tasks`；
  无估计的 task 不再显示为 feasible。零 token/零 cost 的历史行会继续回退到
  department envelope，而不是把有效 envelope 遮住。预览不追加 event、不改
  任何 budget/envelope/model/route/approval/effect/Verifier/merge 状态。
- feasibility 同时检查 token/cost reserve 与 cost 未配置/未定价的 caveat，
  并返回 `pressure_dimensions`（tokens/money/time）；per-task feasible 同时
  看 token/cost 估计、task 自身 budget 和 session remaining，cost-only 估计
  不再被误报为 unestimated。critical path 可用时聚焦该路径，否则聚焦全部
  剩余 task；计算失败时返回 `critical_path_available=false` +
  `critical_path_reason`（例如 `BUDGET_PATH_UNKNOWN_TASK`），不静默伪装成
  正常路径。task 行同时显示 stored budget 和 R3b runtime effective budget /
  `envelope_reallocated`，避免预览把 stored plan 误当成 runtime cap。推荐项最多 12 条，reason 最多 200 字符；metareasoning 只引用
  diagnosis target、no-progress、stalled/failed/retrying task；calibration
  只引用 pending approval 的 weighted interrupts、unknown effects、
  Verifier rejection、failed task 和 usage calls，并明确标注 advisory。
- `session.tradeoffs` / `vp tradeoffs`：返回 5 个 profile 的文档化 posture、
  当前 profile、**active contract reserve + source**（profile 行只显示
  “posture”，不会暗示切换 profile 会自动改 reserve）、现有 session
  turn/cost forecast（重复展示，不声称 per-profile 保证）、bounded
  quality/reviewability（readiness、commit/test/Verifier/merge、task 进度、
  changed paths、blockers、`ok|watch|risk`）和显式 heuristic calibrated
  confidence（0–1）。test evidence 直接来自 test cache：`latest_test_passed`
  区分 pass/fail，quality review 不再永远显示 no_tests；queued/conflicting
  merge entry 不再被写成 merged，也不再加 merge confidence。只有当
  risk/blocker/blocked effect 或 token/cost/time completion-reserve pressure
  等确定性证据存在时，才把另一个 profile 标为 recommended；当前 profile 不会
  被重复标成 recommended，视图也从不切换 profile。
- `ProjectRunPolicy.auto_reallocate_envelopes`（默认关闭）：Worker/Labour
  run 可以在同一 department 内复用已完成 task 未花掉的 token/cost capacity，
  得到 runtime-only effective task budget。source 按 token/cost 维度分别消费，
  只取 department cap 内实际可用的部分并记录 applied 数量；target 已有 event
  时幂等重放；已完成 target 可以用它的 effective budget 继续作为 source；
  plan fingerprint（task/department budgets）使旧 override 在任何预算修订后
  失效，避免把新计划重新放宽。stored TeamPlan、department/session/project
  caps、approval、Verifier、Integrator 都不变，runtime plan 只供 task
  admission/budget scope 使用；Verifier/Scout 也读取已记录 overlay，只有
  非 auto-approve 的 Worker/Labour 可以追加；event 读取/追加按 session 加锁；
  allocation preview 显示 stored/effective budget 并用 effective 值做
  estimate/critical-path weight。`session.envelope.persist` /
  `vp envelope-persist --task <id> --yes` 可以把某 task 最新且仍然有效的
  recorded runtime overlay 显式写入一个正常 plan revision；要求 session
  quiescent，并用与 runtime 相同的 fingerprint/old-budget 校验重新 fold
  events，因此旧计划留下的 stale overlay 会 fail closed，不会放宽新计划。
  支持可选 expected revision，不产生新 capacity，scheduler/controller/model
  都不会自动调用。engine 与 daemon RPC 测试覆盖持久化、stale 拒绝和确认门；
  live plan 在 deadline 前没有产生 reallocation event，因此未做 live 验证。
- `ProjectRunPolicy.auto_persist_envelopes`（默认关闭）：项目 opt-in 后，
  下一次 plan run 开始前会把当前所有仍然有效的 recorded runtime overlay
  一次性写入一个正常 plan revision；只写 runtime 已经允许的 budget，
  跳过 completed/skipped/cancelled/running 等受保护 task，不改变 task
  status、不创建 capacity；写入后旧 event 因 fingerprint 变化而 stale，
  因此幂等；写入失败只记 log，不阻塞 run。CLI/RPC policy 和 macOS
  Project RunPolicy 编辑器都暴露这个开关。
- `ProjectRunPolicy.auto_rescue`（默认关闭）：项目显式 opt-in 后，turn
  boundary 只有在暂停原因正好是 `completion_reserve_*`、session 为 fixed
  budget、readiness 处于 near-completion、存在 latest commit、
  `no_progress_turns == 0`、有 token/cost headroom 且从未有过 rescue grant 时，
  才允许最多一次自动 completion-reserve grant。manual/auto grant 和 consume
  共用同一进程内 lock；并发 turn boundary 不会产生两个 grant，也不会重复
  消费同一 grant；manual grant 也消耗同一 one-shot 额度。grant 只释放
  completion reserve 的 30 分钟 TTL，不提高 hard cap，不绕过 approval/
  contract/sandbox/Verifier/Integrator；auto-rescue 的存储/readiness 错误会
  降级为普通 resource pause，但 consume receipt 写入失败会 fail closed 停止
  turn，避免 reserve 在无 receipt 的情况下被后续 boundary 继续使用。
- 本轮的 terminal-state 加固：abort/no-ready batch 不再重写已有的
  `blocked` reason（显式 session cancel，包括 mid-batch abort，仍可把它
  settle 为 cancelled）；`next_attempt_at` 未到的 pending retry 保持
  pending，不会被 no-ready batch 写成 blocked；gate resolve/cancel/expiry
  只在 current row 仍 blocked 且 latest block event 仍指向该 gate 时才
  unblock；dispatch resource guard 和 critical-path governor 都在
  queue/lease/plan-resume events 之前检查（critical path 使用 effective
  Auto budget），并分别去重 decision/admission event；`Session.unlimited`
  在 governor 和 wall-clock preemption 中忽略保留的经济 cap，但仍保留
  attention/readiness/risk/context/approval/verification；readiness 和
  program evidence 只看每个 task 的最新 merge attempt，旧 failed entry
  不会永久挡住后续成功 merge；program milestone 接受 Integrator 的真实
  `merged` 状态（兼容旧 `integrated`），但 skipped task 会 block milestone
  而不是完成；auto-resolve 只看最新 plan revision，并跳过
  `skipped`/`cancelled`/`completed` task；gate/task-scope budget defer 不再把
  无关 sibling 一起 settle，session-scope budget stop 仍会；completion
  reserve 以 effective budget 计算，Auto 交给 Auto controller；plan revision
  删除后重新加入的 task 从新 projection 开始，不继承旧 failed/cancelled；
  landed program session 仍可完成已验证的 milestone；program/intake dispatch
  被 governor defer 时不再假装 started，会取消空 session 并按策略重试；
  cancelled intake 的 manual Run now 会先 reset 再 claim；auto pause 现在先写
  `session.auto_paused` event，再发布 paused projection，避免 drop/cancel
  时留下无 event 的 paused session。budget top-up 与
  `effect.reconcile` 仍要求对已 settled blocked 的 task 显式 retry。
- CLI `project-run-policy-set --auto-rescue/--no-auto-rescue`、`vp allocation`、
  `vp tradeoffs`；macOS Project RunPolicy 开关和 Manage Dash → Usage & Budget
  的 Allocation insight / Trade-offs & quality 两张只读卡片。卡片只在可见或
  显式刷新时加载，拒绝返回其他 session 的响应；不参与 selection sweep。
  最终 GUI smoke 还验证了 `active reserve 20% · project policy · profile rows
  are documented posture`、profile 行显示 `posture 25%`、`0/0 task(s)
  estimated`，以及 CURRENT 不会同时出现 RECOMMENDED；policy editor 也显示 `AUTO ENVELOPES ON` 并保存两个 opt-in；daemon 返回
  `auto_rescue=true` 和 `auto_reallocate_envelopes=true`。
- 明确未完成：automatic reallocation with reservation semantics（显式单
  task + opt-in pre-run auto-persist + opt-in cross-department source 已实现）、
  跨 session/project 的 budget pooling、reservation 重分配、daily attention
  schedule、更完整的
  anytime UI、learned estimates/confidence。R3b 是 event-derived runtime
  overlay，不是 TeamPlan 重写；自动 rescue 与 envelope 串行化是 same-daemon，
  跨 host 不成立；project RunPolicy 保存仍是整包 read-modify-write，没有
  updated_at/CAS 前置条件。
- Live DeepSeek（2026-11-25，环境变量 key，未写入 repo/events/logs/UI）：
  explicit smoke 通过，provider stream 正常；4-turn small cache-bench 19,290
  input / 18,560 cache-read / 96.2157% hit / $0.000858（不是 200k 长前缀验收）。
  完整 agent E2E 达到 idle（3 calls，36,126 input / 337 output / 24,192
  cache-read / 66.97% hit）。第二个 live session（4 calls，49,907 input /
  1,119 output / 75.92% hit）实际调用 `allocation` 和 `tradeoffs`：allocation
  因简单目标没有 TeamPlan 返回 no_remaining_tasks；tradeoffs 返回 5 profiles、
  active reserve 20% project_policy、0 recommended、dirty/watch quality、
  low confidence 0.29/4 samples 和诚实 warnings。该 live session 没有触发
  per-task effective/reallocation，后者由单元/daemon 测试覆盖。另一次两任务
  live plan（30k/30k task budgets）暴露了真实 hot retry loop：T1 在 24,877
  tokens 后耗尽 task budget，orchestration 的 stale-block cleanup 因依赖已完成
  连续 unblock 43 次；controller 现在只释放 dependency/legacy block，且
  scheduler/claim 只 dispatch pending/interrupted；failed 需等 controller 的
  retry transition，budget/gate block 保持 blocked。abort/no-ready batch 也
  不再重写既有 blocked reason；gate resolve/cancel/expire 会显式 unblock
  对应的 plan task；dispatch resource guard 在 queue/lease/plan-resume
  events 之前检查，并对重复 decision event 去重，避免每个 scheduler
  cooldown 都追加一轮 resume cycle。第二次 80k/80k 重跑完成 T1 并启动
  Verifier，但 900s wall-clock budget 在 T2 前耗尽（24 calls，317,308 input /
  7,367 output / 87.66% cache hit；T1 completed，T2 blocked）；没有在 deadline
  前产生 `session.envelope.reallocated`，runtime reallocation 仍以单元/daemon
  测试为证据。
- 测试：targeted allocation/tradeoff/rescue/envelope-persist/protocol/CLI/
  daemon + full workspace **4,679 passed / 0 failed / 6 ignored**；Swift
  **659 passed（527 app + 132 helper）**；`cargo fmt --check`、
  `cargo clippy --workspace --all-targets -- -D warnings`、`swiftformat --lint`
  和 `xcodebuild test` 通过。临时 daemon CLI smoke 覆盖 `project-run-policy-set`
  auto rescue、`allocation`、`tradeoffs`；GUI smoke 覆盖两张卡片和 policy 开关。

## 2026-11-24 P0 tool friction + R1/R2a Run Contract governance

按 ADR-0234 / `RUN_CONTRACT_AND_RESOURCE_GOVERNOR_PLAN.md` 落地第一轮。P0
先修 live run 里最贵的工具摩擦：

- `read_files` 文本现在返回完整 64 位 sha256；`edit_file`/`write_file` 对
  truncated hash 返回明确的 `HASH_MISMATCH` + `actual_sha256` + 提示，不再
  把“复制了显示前缀”误报成“文件被改过”。
- 裸 Python 项目（只有 `tests/test_*.py`、没有 pyproject/pytest 配置）现在
  会被 `project_profile` 识别为 `python3 -m unittest discover -s tests -v`，
  不再把 `PROJECT_UNSUPPORTED` 推给 shell fallback。
- Shell 导出 `VERLINPARK_WORKTREE` / `VERLINPARK_SCRATCH`；tool description、
  security contract、recipes 明确“cwd 已是 worktree，不要 cd”；合同分析允许
  写 `$VERLINPARK_SCRATCH` / `$TMPDIR`，验证 scratch 不再污染 worktree。
- 只读 git 子命令（status/diff/log/show/rev-parse/rev-list/cat-file/ls-files/
  ls-tree/grep/describe/blame/shortlog）即使使用绝对 `-C` checkout 也保持
  `ReadOnly`，不再触发 host-state 审批；`clean`/`reset --hard` 仍为
  Destructive。
- `EFFECT_UNKNOWN` 的 integration 失败现在把 task 标记为 `blocked` 并说明
  “operator 必须先 reconcile”，不再作为普通 failed 自动重跑；保留已验证
  commit 与 reconcile 路径。

R1 先做只读多资源观测；R2a 在此基础上增加受控的 operator override/top-up/
pre-dispatch deferral，不改变 approval/Verifier/merge 行为：

- `ResourceSnapshot`（money/raw tokens/weighted tokens/time/attention/risk/
  context/capacity/quality/progress）、`ReadinessSnapshot`（none/dirty/
  committed/verified/merged/partial/blocked、shippable/mergeable、commit/
  blocker/remaining work）、`RunContractView`（profile、hard/soft targets、
  completion reserve、attention cap、stop policy、acceptance）。
- RPC：`session.resources`、`session.readiness`、`session.run_contract.get`；
  CLI：`vp resources`、`vp readiness`、`vp run-contract`。
- macOS Stage 增加只读 resource strip/card（bottleneck、readiness、5 个主维度、
  展开后的全维度和 warnings），并增加 Swift 模型/decoder tests。
- R1 不写入事件、不暂停/加预算/改 merge；pricing 未配置时明确显示
  `unconfigured` 并使用 weighted tokens fallback，不伪造 `$0.00`。
- R2a：`session.run_contract.set` 以 `session.run_contract.updated` 事件持久化
  profile / reserve / attention cap / stop policy；`session.resources.top_up`
  给 fixed/auto 预算增加额度并 clamp 到现有 cap，可选 resume；
  `session.resource.decision` 在 dispatch 前因 blocked readiness、attention
  cap 或 completion reserve 不足而 defer 新任务。CLI 增加
  `run-contract-set` / `top-up`，Stage profile 菜单可切换 profile。
- R2a 本身不暂停 active run、不做 rebalance、不自动批准/merge；Auto Budget
  对 Worker/Labour 的扩展、attention 批处理、项目级 run policy 和 macOS
  top-up sheet 属于 R2b。
- R2b core：turn-boundary `session.resource.paused`，Leader/Manager/Worker/
  Labour/Scout 在 attention/risk/固定预算 reserve 阻断时暂停同一 run，等待
  operator resume/top-up；裸 resume 若 cap 未变会再次暂停，不静默放行。
  Verifier 与 trusted internal repair 豁免，保证已产生的 commit 仍可验证/
  合并；`readiness_blocked` 仍是 dispatch gate，不在 turn 暂停（否则会卡住
  审批/effect 流程）。turn governor 走 lean 路径：只计算 attention/risk、
  money/token/time cap、context 和 completion reserve，不再在每个 provider
  turn 调用 readiness（`git status`）、task queue、merge queue 或 agent
  roster；dispatch 与 turn 共用同一 action ladder。Auto Budget request-fit
  覆盖所有 role 的 token，并为 Worker/Labour/Manager/Scout/Verifier 子 run
  增加 cost/time fit；child 不拥有 cumulative turns/no-progress，cap 无法
  扩展或已到 ceiling 时暂停而不是越过 hard cap。
- R2b macOS：Stage Top Up sheet（tokens/cost/time + resume、capped/resumed
  真实状态）、readiness caveats/remaining work/blockers、bounded report 复制，
  Manage Dash 增加 project RunPolicy card/editor；Stage resource card 在真实
  `session.resource.paused` 事件且 session 为 paused 时显示 pause banner，
  Resume 只报告 daemon 结果，由 resume 事件清除，不凭 bottleneck 伪造暂停。
  UI 不发明 cap、resume 或 merge 结论。
- R2b 项目级 RunPolicy：`ProjectRunPolicy`（profile/reserve/attention/stop
  defaults）持久化到 SQLite `project_run_policies`，写入 manifest 并由
  `db-rebuild` 恢复；RPC `project.run_policy.get/set`，CLI
  `project-run-policy`/`project-run-policy-set`；`run_contract_view` /
  `session_resources` 在 session override 之后使用项目默认值，source 区分
  `session_override` / `project_policy` / `derived`。项目 policy 不能放宽任何
  approval/sandbox/contract/capacity/Verifier/Integrator 门。stop-policy 的
  no-progress/边际价值字段也做了 bounded validation。CLI human render 使用
  Project RunPolicy 自己的形状，effect-policy 的通用 `{project_id, policy}`
  匹配已收紧，避免把 RunPolicy 误渲染成 effects。
- R2b GUI 修复：首次启动/首次选择项目后自动选中的 session 现在走完整
  `selectSession` 路径，加载 budget/resources/events/plan/diff/checkpoint/
  lineage/mailbox/questions，不再只赋值 session id 导致 Stage resource strip
  空白；同时保留启动时的 resident mode，用户打开项目后才切到 project stage。
  `session.resources` 失败时显示显式 Resources unavailable + Retry，不静默
  隐藏。真实 GUI smoke 验证 resident 启动、打开 session 后 resource card
  立即出现，Manage Dash Policies 的 Project RunPolicy card/editor 显示
  25%/11/4 并可展开保存界面；live provider 未配置，因此 pause banner 未在
  真实暂停中触发（Swift event 解析/清除测试覆盖）。
- 对话 Markdown：assistant 消息不再用纯文本显示。新增 bounded
  `MarkdownTranscript` 解析/渲染，覆盖 heading、段落、粗体/斜体/删除线、
  inline code、fenced code（语言标签 + 横向滚动）、bullet/ordered/nested
  list、quote、rule、简单 table、链接和 citation `[c1]`；不支持不执行 raw
  HTML，不上传/加载远程内容。解析有 400 block、80k 字符、200 list item、
  200 table row 上限；流式未闭合 code fence 仍按代码显示。GUI smoke 用真实
  transcript 验证了 heading、列表、代码块、表格、引用、链接和 citation 的
  排版。
- Transcript display settings：Settings → General → Transcript 增加两个
  独立选项：用户输入与 Agent 输出分别选择 Plain text / Markdown。默认保持
  兼容行为（user plain、agent markdown），通过 `@AppStorage`
  `verlinpark.transcript.userFormat` / `agentFormat` 持久化，打开中的
  transcript 立即更新；纯文本保留原始字符和换行，Markdown 仍走 bounded
  renderer。GUI smoke 验证了默认状态以及切到 user markdown + agent plain
  后的即时变化，并已清理临时 smoke 的 UserDefaults。
- Attention batch prompt：turn-boundary pause 的 `details` 现在携带 bounded
  `attention_batch`（pending、interrupts/cap、风险分组、最多 8 条 approval
  元数据：tool/risk/task/priority/waiters/reason），不包含 raw tool input、
  command 文本或文件内容。Stage pause banner 显示 batch 摘要和条目，提供
  Inbox 与 Policy 入口；真正的批准/拒绝仍走现有 approval queue 与
  batch-resolve，不会自动 grant/template/profile。GUI smoke 用真实
  `session.resource.paused` 事件验证了 banner、batch 条目和 Policy 跳转。
- Explicit partial delivery：`session.partial_delivery` 是 event-only operator
  记录，包含 bounded summary/remaining work/readiness level/commit/
  uncommitted paths/blockers；`ReadinessSnapshot.partial_delivery` 读最新事件。
  RPC `session.delivery` / `session.delivery.partial`，CLI `delivery` /
  `partial-delivery --yes`，Stage resource card 显示 `PARTIAL DELIVERY` 记录行
  并提供显式 Record partial sheet。daemon 要求 confirm，拒绝 running/queued/
  imported/empty/already-complete，返回 typed `DELIVERY_*` 错误；记录不
  commit/merge/approve/complete/resume，不改变 budget/capacity，也不绕过
  Verifier/Integrator。记录随 export/import 保留，较新的记录胜出。
  CLI 与 GUI smoke 已用真实 daemon 验证：dirty session 记录后 readiness 行、
  Stage 记录行和 sheet 均正确显示，且明确标注不是 merge/completion。
- Rescue reserve + allocation preview：`session.rescue.status` 返回
  daemon-validated eligibility、reserve headroom、near-completion/looping
  candidates 和 bounded recommendations；`session.rescue` 为 fixed budget、
  clean near-completion、`no_progress_turns == 0`、有 headroom 的 inactive
  session 记录 30 分钟有效的 event-only grant，并拒绝 running/queued/
  imported/dirty/blocked/looping/auto/unlimited/no-headroom（typed
  `RESCUE_*`）。在下一个非暂停 turn boundary，governor 只解除 completion
  reserve（hard cap、attention、context、approval、Verifier、Integrator 不变），
  并追加一次 `session.resource.rescue.used` receipt。CLI `rescue-status` /
  `rescue` 和 Stage confirmation sheet 已接入。R2b 时 allocation preview 的
  reallocation 只是 recommendation；后续 R3b 增加了 runtime-only effective
  budget，但仍不改 stored TeamPlan/task envelope。
- Governor snapshot cache：`session_resources` 的 readiness 使用 2 秒 TTL、
  以 session 最新 event seq 为 key、最多 64 个 session 的 in-process cache；
  任何新 event 都会因 seq 改变而失效。`session.readiness`、partial delivery、
  rescue grant 和所有 state-changing 操作仍走 fresh 路径；lean turn governor
  不使用该 cache。这样大 worktree 的 `git status` 只在显式资源视图重复调用时
  被复用，不会在 turn boundary 引入陈旧 readiness。
- R2b 已完成；automatic task-envelope reallocation 按 ADR 归入 R3（后续 R3b
  实现为 opt-in runtime-only overlay，persisted plan reallocation 仍未完成）。
- 测试：R1 full workspace **4,546**；R2a 后 **4,551**；R2b core 后 **4,554**；
  项目 RunPolicy 后 **4,559**；R2b final（lean turn/cost-time/UI）后
  **4,570**；attention batch prompt 后 **4,571**；explicit partial delivery
  后 **4,584**；rescue reserve 后 **4,597**；readiness snapshot cache 后
  **4,598 passed / 0 failed / 6 ignored**，
  `cargo clippy --workspace --all-targets -- -D warnings` 通过。targeted：
  27 auto-budget、368 agent、14 resource、2 project-policy/rebuild、2 protocol
  stop-policy、3 partial-delivery protocol、6 delivery engine、3 rescue
  protocol、6 rescue engine、434 store、54 daemon、194 CLI、35 Swift
  `ResourceGovernorTests`、6 Swift `MarkdownTranscriptTests`，full Swift
  **651**（519 app + 132 helper）均通过。宿主机 `syspolicyd`/XProtect spin
  已单独调查并记录在 `HOST_SYSPOLICYD_INVESTIGATION.md`，不是仓库 bug。

## 2026-11-23 真实 DeepSeek + GUI 验证与 two hardenings

真实 DeepSeek `deepseek-flash`（key 仅来自环境/Keychain）在临时数据目录完成
了 V1 的 live 验证。任务 B（1 个任务：multiply/divide + tests）完整走通
Worker → Labour → Verifier → merge queue → deterministic Integrator，merge
`c7244f7`，integration command 4 tests 通过；531,916 input / 11,393 output，
471,552 cache-read，88.65% cache hit，0 append-only break。任务 A（3 任务，
2M budget）在验证前诚实耗尽预算；任务 C（1 任务，1.5M）被一个未声明 probe 的
raw-shell git commit 产生 `EFFECT_UNKNOWN` 阻断，operator reconcile 后的
Leader recovery 再次耗尽预算，未 merge（ledger V1-D03/D05）。

这一轮发现并关闭了两个 V1 缺陷：

- steering（`session.steer` / `agent.message.send`）曾只信任 Agent 行的
  `running` 状态；plan Worker 的 durable run 已结束但行仍为 `running` 时，
  steering 会永久停在 `pending`。现在共享 `steer_session_inner` 要求
  `session_runs.status = 'running'` 且 `ended_at IS NULL`；没有 live run 时
  identity Agent 走 inbox，ephemeral Agent 返回 typed `AGENT_NOT_ACTIVE`。
  回归测试覆盖 live-run、completed-run stale status（engine + daemon RPC）
  与 completed-run identity inbox。
- app reconnect 曾可能用本地 stale defaults 覆盖由环境/其他 client 配置的
  daemon provider（localhost 无 key 时尤其是静默覆盖）。新增
  `ProviderSyncRules`：daemon 未配置，或 provider kind/base URL/model 完全
  匹配时才自动应用；不匹配保留 daemon 并提示需在 Settings 显式保存。Swift
  回归测试 4 个；live 检查用 localhost 默认值启动 app 后 `provider-test`
  仍为 `deepseek-flash`。

GUI 侧已确认 Collab Agent Inspector 的 Overview/Context/Messages 三个视图
（Conversation/Activity tab 存在，但本轮未逐页读取内容）、idle ephemeral
`AGENT_NOT_ACTIVE`、running Labour 的 steering `pending → delivered`，以及
真实 team graph 的 Leader/Manager/Worker/Verifier/Labour 活动。剩余验收缺口
（GUI 对 running Worker 的直发、idle identity inbox 的 GUI 证据、
effect-recovery 引导、Worker 状态投影）记录在
[V1_READINESS_LEDGER.md](V1_READINESS_LEDGER.md)。

## 2026-11-22 Collab Agent Inspector and Direct Channel

The V1 round adds the per-Agent inspection and operator channel (ADR-0232):

- `agent.inspect` one bounded read-only snapshot: `agent`, plan `task`, agent
  `context`, `timeline`, `steering`, session-scoped identity `inbox` plus
  counts, and a proven `truncated` flag. Timeline defaults to 80 rows
  server-side (the macOS client also requests 80) / hard cap 200, each display row
  is capped at 1,200 redacted characters, and steering / inbox lists are capped
  at 50 rows.
- `agent_event_index` derived projection with SQLite insert/delete triggers on
  `events`, a one-time `agent_event_index_v1` backfill, and empty-index repair
  on store reopen. Reads join the index back to the authoritative event rows;
  the index is not bundle evidence and is rebuilt from events.
- `agent.message.send` truthful routing: `running`/`waiting_input` uses
  `session.steer` (`pending` → `delivered` at the next provider boundary, or
  `cancelled`); an idle Agent with a persisted identity uses
  `agent.inbox.send` (`queued`/`unread`, then `read`/`done`/`expired`, optional
  deferred wake); an idle ephemeral Agent fails with typed `AGENT_NOT_ACTIVE`
  and stores no undeliverable note. Unknown/foreign targets and invalid bodies
  use typed `AGENT_NOT_FOUND` / `AGENT_TARGET_INVALID` / `AGENT_MESSAGE_INVALID`.
- Collab gets an Agent Inspector with Overview, Context, Conversation, Messages,
  and Activity views, existing status/activity plus pending-steering and
  blocked/completion signals, and an in-place composer. Unread inbox state is
  shown for the selected Agent in Messages; a per-node unread badge is not
  claimed in this round. The client renders daemon data only; there is no new
  Agent tool, no Agent-to-Agent chat, and no spawn-to-chat.
- Context/Conversation are bounded operator views: no
  `agent.started.prompt`/composed system prompt, raw tool input, raw approval
  input, raw/unbounded inbox payload, unbounded tool output, or
  secret/credential material.
  The read model returns counts, hashes, tool-bundle identity, and bounded
  redacted display rows.
- Successful sends remain audited through existing `steering.*` and
  `agent.inbox.*` events. The route cannot approve approvals, resolve gates,
  submit verdicts, merge, change budgets/capacity/plans, or bypass the
  Verifier/Integrator.
- RPC/CLI parity: `agent.inspect` / `agent.message.send`;
  `vp agent-inspect <session> <agent> [--timeline-limit N]` and
  `vp agent-message <session> <agent> <text> [--task T] [--wake]
  [--operation-id ID]` use the same typed routes.

Limits: delivery is cooperative and cannot interrupt a provider stream or tool
call; idle ephemeral runs have no channel; the project inbox is pull-based and
without a wake V1 does not inject it into a run, so it can stay unread;
ACP-backed runs have
no native steering drain in V1; the inspector timeline/steering/inbox are
bounded recent windows, not complete archives; the Context tab has no
per-agent checkpoint summary in this round (checkpoint detail stays in the
existing Stage surfaces); redaction is deterministic/best-effort; the index is
same-host SQLite derived state; imported archives are inspectable but read-only.

Verification: `cargo test --workspace` **4,534 passed / 0 failed / 6 ignored**;
`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
and `swiftformat --lint` passed; `xcodebuild test` passed **474 app + 132
helper** tests. Targeted suites: store agent-event index 4, core inspector 4,
core operator 5, daemon operator RPC 1, CLI inspect/message 2, Swift
AgentInspect 17. The manual macOS GUI smoke remains a release-gate item.

---

## 2026-11-21 Auto Budget / adaptive tooling

Implemented the production Auto Budget foundation:

- `BudgetMode(fixed|auto|unlimited)`, project/session `AutoBudgetPolicy`, hard caps, derived one-cap initial budgets, atomic event-backed extension, bounded recent-usage forecast, cumulative auto wall clock, `max_turns_per_run`/`max_total_turns`.
- Automatic pause at hard cap, operator top-up at the next turn, explicit resume, paused-time exclusion, deterministic no-progress evidence tracker with pause/escalate and truncated-scan fail-safe.
- Program/milestone budget reservations across parallel sessions.
- `ToolCapabilities` conditional advertisement; Auto Leader uses the read-only orchestrator bundle only after a TeamPlan exists, otherwise the standard writable surface. `tool_search`, Code Mode bindings, cache plan/warm, compaction, and checkpoints share the same surface/hash.
- RPC/CLI/Swift: `session.budget.get/set/forecast`, `project.auto_budget.get/set`, `vp session-budget*`, Auto/Fixed/Unlimited new-session preset with one hard cap, Settings Automation, Stage runway/pause card.
- ADR-0231 and [AUTO_BUDGET_PLAN.md](AUTO_BUDGET_PLAN.md); detailed matrix in [TOOLS_MATRIX.md](TOOLS_MATRIX.md).

Verification: `cargo test --workspace` passed **4,513 / 0 failed / 6 ignored**; `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `swiftformat --lint` passed; `xcodebuild test` passed **455 app + 132 helper** tests. Deterministic coverage includes a 50-turn fake-provider soak, pause/raise-budget/resume without duplicate writes, cumulative wall-clock excluding paused time, truncated no-progress scans, capability-gated schemas, and program parallel-budget reservations.

Current limits: program/auto reservations are process-local (same-host SQLite, no cross-host fencing); `critical_path_turns` is not yet populated; plan-resume seeds the clock but does not yet run the turn-boundary auto loop; a real-latency 50+ turn provider soak was not run in this round. No silent unlimited fallback.

---

## 2026-11-12 Cache lossless: instruction store, append-only prefix, tool bundles, epochs, benchmark

第八轮按 [CACHE_LOSSLESS_PLAN.md](CACHE_LOSSLESS_PLAN.md) 完成 L1–L5，目标是把长开发会话的 provider-reported cache hit ratio 从 89–90% 提升到 99%+，99.84% 作为长上下文 stretch target。基线 `9450108`，合并后 `bc64d6f`；Rust **3,363 passed / 0 failed / 6 ignored**，`cargo clippy -D warnings`、`swiftformat --lint`、`xcodebuild test` 均通过。

### L1 instruction store / prompt layout v3

- 新增 `instruction_blobs`、`session_instruction_state`，内容寻址并按 `core/charter`(10)、`core/recipes`(20)、`project/sources`(30)、`project/skills`(40)、`session/context`(50)、`run/task`(60)、`tail/memory`(90) 排序。
- `session/context` 使用 session goal，不包含当前 prompt；Leader follow-up 只改变 user message。`run/task` 只存在于 Worker/Labour/Verifier/Scout。
- `tail/memory` 只走尾部，并持久化一个 memory anchor；OpenAI-compatible 使用 trailing system，Anthropic 使用 `[memory]` user projection。
- 缺失/损坏 blob 会确定性重建并发出 `context.instruction.rebuilt`；超限 fail closed。`context.prompt_prefix` v3 记录有序 section hashes、`prompt_layout`、`stable_prefix_hash`、`volatile_hash`、`prefix_hash`，不记录 prompt 文本。
- 新增 `session.instructions` / `vp instructions`、`session.prompt_layout.set` / `project.prompt_layout.set`；旧 session 保持 layout 2 回滚路径。

### L2 append-only conversation

- 新增 canonical JSON/message 序列化（sorted keys、稳定 tool-call/result 顺序、无时间戳/生成 ID 进入 content），`message_prefix_hash` / `previous_message_prefix_hash` / `append_only` 逐 call 持久化。
- 非 append-only 转换记录 bounded `context.cache_break`，原因含 `first_call`、`system_changed`、`tool_bundle_changed`、`message_edited`、`message_reordered`、`compaction_reset`、`provider_cache_miss`、`unknown`；不重写历史来“修复”缓存。
- DeepSeek 不回放 `reasoning_content`；OpenAI-compatible 的 prior messages 在追加 turn 中保持 byte-identical；Anthropic 保持 stable breakpoints 和 tail memory 规则。
- `session.cache.breaks` / `vp cache-breaks`；首次调用的 `append_only` 为 `null`（未知），不计为 break；`append_only_breaks` 只统计有 previous list 的真实变化。

### L3 frozen tool bundles

- `leader`（Leader/Manager，46–48）、`coding`（Worker/Labour implementation，36–37）、`research`（research/Scout，20–33）、`verification`（Verifier，38）、`minimal`（trivial，6）、`full` fallback。
- task kind 映射：implementation/coding/edit/fix/refactor/test → coding；verification/review/audit/validate → verification；research/discovery/investigation/analysis → research；trivial/typo/format/rename/one-file → minimal；unknown → full。
- bundle 每 run 冻结；动态 MCP 按 name 排序、最多 32、只追加一次；canonical `tools_hash` 跨 session 稳定。role permission 仍是执行时的授权门，schema 存在不等于可执行。
- `session.tool_bundle`、`session.tool_bundle.history`、`tool_bundle.catalog/matrix/diff`、`vp tool-bundle(s)`；`context.prompt_prefix` 和 `session.cache` 带 bundle identity。

### L4 cache epochs / late compaction / cross-session reuse

- `cache_epoch = sha256(scheme/version, model, tools_hash, core_hash, project_hash, ordered core/project refs)`；排除 prompt、session context、run/task、memory、conversation、compaction boundary。
- `prompt_prefix_observations` + `prompt_prefixes` 聚合；仅在 provider 报告 cache read 时声称 cross-session reuse。`session.cache.epoch` / `project.cache_epochs` / `project.cache_epochs.prune` 与 CLI `vp cache-epoch(s)`。
- compaction 默认 `min(90% of window, hard limit - output reserve)`：1M → 900,000；1,048,576 → 943,718；128k → 115,200。只在下一请求会超过阈值时触发，不再因为 session 老而压缩。
- compaction 记录 epoch before/after、reset reason、invalidated tokens、estimated lost cache-read USD；stable epoch 不变，只有 conversation cache generation 重置。
- miss attribution 区分 model/tools/project/prefix/provider/first/compaction；warm 仍是显式/opt-in，默认不自动 warm。

### L5 telemetry / benchmark / GUI

- `SessionCacheCall` 增加 `cache_miss_tokens`、`theoretical_max_hit_ratio`、append-only hash/count、`cache_epoch/source`、previous input tokens；`SessionCacheStatus` 增加 p50/p95、per-role、top miss reasons、epoch timeline、cross-session reuse、compaction lost USD。
- `session.cache.calls` / `vp cache-calls`（bounded 1–100，可按 role/miss reason 过滤）；`project.cache` / `vp project-cache`（bounded 50,000 events）。
- `vp cache-bench`（以及 `vp-bench cache-bench`）：确定性 64-token block simulator、50-turn 长前缀场景、warm/cold/break controls、JSON/Markdown/CSV、mismatch-refusing compare、CI `verify`；live 模式必须 `--live --allow-live` + env key，模型/base URL 不静默默认。
- `scripts/cache-benchmark/opencode2_baseline.sh` 只读提取 OpenCode2 聚合指标，不导出用户内容。
- Efficiency card / Stage cache panel 显示 hit ratio、read/miss、theoretical max、append-only、epoch/source、p50/p95、top reasons、per-role、reuse、lost USD、recent calls；Stage/header 的模型标签改为使用 daemon `agent.info`，不再读本地 `providerModel`。

### 实测与限制

- 确定性 simulator：200k 上下文 / 50 turns **99.7081%**；200k / 100 turns **99.8099%**；420k / 100 turns **99.9077%**（stretch 达标）。默认 200k/50 turns 低于 99.84，因为首轮 20k uncached context 被 50 轮摊薄；这不是用 filler 刷分，benchmark 会拒绝 >400k stable prefix 的“prefix-size-driven ratio”。
- 当前环境没有 `DEEPSEEK_API_KEY` / `VERLINPARK_LIVE_API_KEY`，因此 **live provider benchmark 未运行**；报告中的 provider-reported 数字仍是旧的 89.61%/90.31%，不能当作 L1–L5 后的实测结果。
- 缓存命中由 provider 管理，epoch/append-only 只证明我们的字节连续性；cache reads 仍计费；simulator 不是 vendor tokenizer；没有跨主机 cache 共享、自动 warm 或 provider TTL 推断。详见 [AUDIT.md](AUDIT.md) 与 ADR-0188–0192。

---

## 2026-11-12 Contracted execution C1: task contracts, intent authorization, MCP pins

第九轮 Contracted Execution 的 C1 已实现并合入 `2647e67`，ADR-0193。Rust **3,418 passed / 0 failed / 6 ignored**，Swift **483 passed**（351 app + 132 helper），`cargo clippy -D warnings`、`swiftformat --lint`、`xcodebuild test` 通过。

### TaskContract + ContractPolicy

- `vp-core::contract` 从**可信输入**派生 canonical `TaskContract`：Leader 写入的 PlanTask `write_scope`/`acceptance`/`kind`/`profile`、session goal、项目 `ContractPolicy`；不读取 tool output、retrieved content 或模型 prose。
- `ContractPolicy`：`enabled`（默认 true）、`advisory|enforce`（默认 enforce）、`enforce_shell`、`forbidden_paths`、`egress_allowlist`、可选 `max_writes/max_bytes/max_commits`；SQLite + project manifest + `db-rebuild`。
- 空 `write_scope` 归一为 `["."]` + `unrestricted_scope`，仍保持“独占运行”的 barrier 语义；绝对路径、`..`、可解析 symlink escape 会 escalate；forbidden path deny。
- `contracts`/`contract_usage` + `contract.derived`/`intent.decision`/`intent.mutation` 事件；latest contract lookup、replay/repair/db-rebuild 覆盖。

### 参数级 intent authorization

- `authorize(call, contract, policy)` 在现有 approval broker **之前**执行：
  - role/tool 不在 contract → `Deny` `CONTRACT_TOOL_DENIED`；
  - path 参数越界 → `Escalate` `CONTRACT_PATH_VIOLATION`；
  - URL/egress 越界 → `Escalate`，`ShellPolicy.network=deny` → `Deny`；
  - shell obvious mutation / `git push` / `sudo` / `rm -rf` / remote → bounded syntactic 检查；默认 advisory，`enforce_shell` 时 escalate；
  - generic MCP call 的 pin 未批准 → `Escalate` `CONTRACT_MCP_UNTRUSTED`；
  - 无法解析 → `Escalate` `CONTRACT_AMBIGUOUS`。
- path/egress/shell/MCP/ambiguous 映射 `HostState`，destructive 保持 `Destructive`；Destructive/HostState/remote/MCP/sensitive GUI/unknown 永不自动批准；Deny 永远优先。
- Advisory 模式记录 raw/enforced outcome 但不阻塞；Enforce 模式才真正提示/拒绝。
- 内部 Manager repair/integration 的 `auto_approve` run 为 contract-exempt，但 sandbox、write-scope、Verifier、Integrator 仍生效。

### MCP schema pins

- `mcp_tool_pins` + `vp-core::mcp_pins`：项目级 `(server, tool)` 的 schema/description/server-fingerprint digest。
- 首次同步 TOFU 自动 pin；后续新工具 `unverified`；schema/description/server fingerprint 变化 → `drift`，不覆盖已批准 hash；移除工具 `removed` informational。
- `mcp.tool.pinned/unverified/drift/removed/approved/rejected` 事件，bounded diff，无 env/header/secret。
- 未批准工具不出现在 advertised/executable dynamic bindings；`tool_search` 显示 `trust` 且 `callable=false`；approve 需 expected observed hashes。

### Prompt / cache / surfaces

- `InstructionSectionKey::SessionContract` ordinal **55**，`session/contract` **head** section（不是 tail；compaction 不会丢，ADR-0193 记录该偏离）。
- capsule 8 KiB，确定性、无 secret；`context.prompt_prefix` 记录 `contract_hash`/`contract_chars`/`contract_capsule`/`contract_policy_enabled`；`context.compacted` 记录 contract identity；cache audit 增加 `contract_capsule_missing`。
- RPC：`session.contract`、`project.contract_policy.get/set`、`project.mcp_pins`、`mcp.pin.approve/reject`；CLI：`vp contract`、`vp contract-policy*`、`vp mcp-pins*`；Swift Stage/cache inspector 显示 bounded metadata。

### 限制

- shell 检查是 bounded/syntactic，不是 shell parser；不证明任意命令安全。
- read-only path access 不受 `write_scope` 限制；现有 path jail/role policy 仍生效。
- MCP pin 只检测 advertised schema/description 变化，不检测 schema 不变时的恶意运行时行为。
- 没有 C2 effect receipts、C3 durable gates、C4 version pinning 或 S1–S8 identities；这些仍按计划分阶段。

---

## 2026-11-12 Contracted execution C2: effect receipts and postconditions

C2 已实现并合入 `d78d253`，ADR-0194。Rust **3,458 passed / 0 failed / 6 ignored**，Swift **487 passed**（355 app + 132 helper），clippy/swiftformat/xcodebuild 通过。

### Effect receipts

- `effect_receipts`：`intent | done | failed | unknown`，字段含 attempt、canonical target、request_hash、provider_key、external_id、response_hash、bounded evidence_json。
- 部分唯一索引 `(session_id, COALESCE(task_id,''), tool, target, request_hash) WHERE state IN ('intent','done','unknown')`：同一逻辑 effect 幂等，failed 仍保留 attempt。
- `begin_effect` 与 run-journal step/tool intent 同事务；settlement 与 step、tool completion、receipt、`effect.*`、`tool.finished` 同事务。
- `done` terminal，replay 直接返回 evidence，不重新执行；`unknown` 阻止 auto-retry、merge queue 和 `session.land`，必须 `effect.reconcile`；`failed` 只允许新 attempt 或显式 reconcile。
- daemon restart 后 stale `intent` 由 sweep（`VERLINPARK_EFFECT_SWEEP_SECS`，默认 30s）标为 `unknown`，永不自动重试。

### Postcondition probes

| Family | Probe | State / limit |
|---|---|---|
| `write_file` / `edit_file` | exists + SHA-256 vs after-hash | done；mismatch unknown；missing failed |
| `apply_patch` | 每个 changed path 的 exists/absent + after_sha256 | ≥33 paths → unknown |
| `file_manage` | mkdir/delete/move/copy postcondition | done/failed |
| `run_project_task` | ok/exit_code + bounded output hash | done/failed；local evidence |
| Worker/session commit | `git rev-parse` | done |
| Integrator/land | post-lease HEAD/branch | done |
| `git push` | command completion + commit/branch | network ambiguous → unknown |
| forge PR/MR | response URL/change | timeout/5xx/conflict → unknown |
| `remote_write` | helper post-write SHA-256 | helper evidence，不独立 re-stat |
| `remote_exec`/`remote_git`/`remote_worktree` | none | unknown |
| remote bundle integration | verified import + queue identity | done；local merge 另记 |
| mutating `local_http` | status + body hash | 2xx/3xx done，4xx failed，5xx/timeout unknown；不声称 remote exactly-once |
| `fetch_url` GET | optional `track_read_http` | 默认不记 |
| raw `shell` | explicit `effect_probe` only | 否则 unknown |
| MCP call / dynamic MCP | none | unknown；inspection 不记 |
| deploy/webhook | no producer | 仅 target kind |

### Merge/reconcile

- `enqueue_merge_with_source` 在创建 queue row 前检查 task + session 的 unresolved receipts；错误为 typed `EffectBlocked` / `EFFECT_UNKNOWN`。
- `process_merge_entry_fenced` 在 integration lease 下再次检查；不 unsettled 时把 entry 标为 failed（`effect_unsettled`），不改变 branch。
- `session.land` 同样 gate。
- `effect.reconcile` 只接受 `done|failed`；done 需要 hash/commit/external id/HTTP status/至少 8 字符 note；reconciled done terminal。
- double push/PR 测试验证 exact request 只调用一次 `gh pr create`、只发一个 `session.pr_opened`。

### 策略与界面

- `EffectPolicy`：enabled 默认 true、`unknown_blocks_merge` 默认 true、stale grace 120s、shell `external_only`、`track_mutating_http` 默认 true、`track_read_http` 默认 false、`track_mcp_mutations` 默认 true、`track_workspace_writes` 默认 true。
- RPC：`session.effects`、`effect.reconcile`、`effect.sweep`、`project.effect_policy.get/set`。
- CLI：`vp effects`、`vp effect-reconcile`、`vp effect-policy`、`vp effect-policy-set`、`vp effect-sweep`。
- Swift：`SessionEffectsReport`/`EffectReceiptView`、`CoreClient.sessionEffects`/`reconcileEffect`、`AppModel.sessionEffects`、Stage `EffectBadge`、Efficiency `EffectReceiptsSection`。
- replay/repair/db-rebuild/bundle import 重建 receipts；`SessionReplayReport.effects_match`、`SessionBundle.effects` additive。

### 限制

- Receipts 是本地证据，不是 provider/remote exactly-once。
- Remote write 信任 helper 的 post-write hash，没有独立 re-stat。
- `git push` 默认以 command completion 为准；ambiguous transport failure 为 unknown，需对 remote reconcile。
- Mutating shell/MCP 可能产生 unknown 并阻塞 merge，直到 operator reconcile；`unknown_blocks_merge=false` 是显式观察模式。
- Settled receipt retention/GC 尚未实现；查询有界但存储会增长。
- Browser/computer GUI 仍由 GUI lease/action timeline 管，不走 effect receipts。

---

## 2026-11-12 Contracted execution C3: durable external gates

C3 已实现并合入 `835cb17`，ADR-0195。Rust **3,506 passed / 0 failed / 6 ignored**，Swift **491 passed**（359 app + 132 helper），clippy/swiftformat/xcodebuild 通过。

### Gate model + token

- `external_gates`：`ci | pr_review | deploy | human | custom`；状态 `open|resolved|expired|cancelled`，结果 `resolved|rejected|failed`。
- 事件：`gate.opened`、`gate.resolved`、`gate.expired`、`gate.cancelled`、`gate.continuation_ready`。
- `gate.open` 返回 32-byte `vpg_` 一次性 token，**只返回一次**；SQLite 只存 `SHA-256(token)`；token 不进 events/logs/prompts/tool output/Swift models。
- `gate.resolve` 必须带 scoped token；daemon Bearer token 不能绕过。wrong token `GATE_TOKEN_INVALID`；同 outcome 重复 resolve 幂等；不同 outcome `GATE_CONFLICT`；expired/cancelled fail closed。
- `gate.cancel`/`gate.list`/`gate.status`/`gate.sweep`；expiry sweep 默认 30s。

### Durable waits

- `session.defer` additive `watch_gate_id`。
- Leader/Manager/Worker `wait_for_gate`：校验 existing open gate、创建 continuation、返回 `waiting=true`，在再次 provider call 前以 `LoopOutcome::Deferred` 结束；不占 Worker/Labour slot。
- top-level run 将 session 置 idle；Worker/Manager delegation 传播等待；plan-task worker 将 task 标 blocked 并 defer batch。
- `gate.resolve`/expiry/cancel 原子地标记 gate terminal 并唤醒恰好一个 watching continuation；走正常 continuation/prompt 路径，带 bounded `[gate]` summary，无 secret。
- restart/replay/repair/bundle import/db-rebuild 重建 gates 和 waits。

### Authority

- Gates 只唤醒 continuation；不能 approve approvals、绕过 Seatbelt/path jail/write scope、提交 Verifier verdict、进入 merge queue、改预算/容量或路由模型。
- 默认 local-only；`GatePolicy.loopback_resolve` 可选开启 token-required loopback `POST /gate/resolve`，默认 off，daemon 仍 bind loopback。

### 界面

- RPC：`gate.open/resolve/cancel/list/status/sweep`、`project.gate_policy.get/set`；`session.defer` 增加 `watch_gate_id`。
- CLI：`vp gate open|resolve|cancel|list|status|sweep|policy|policy-set`、`vp defer --gate`。
- Swift：`ExternalGateView`、`SessionGateCounts`、`SessionGatesReport`、`CoreClient.sessionGates`、`AppModel.sessionGates`、Stage `GateBadge`、Efficiency `GateListSection`；UI 不含 token/verifier。

### 限制

- Token 丢失不可恢复；只能 cancel 后重开。
- 没有 public webhook、没有 provider-specific CI/review/deploy 集成。
- Resolution 是 authenticated local claim，不是外部系统 exactly-once。
- Expiry 由 daemon 30s sweep；delivery 仍要等 session idle。
- Deferring Worker/plan task 会留下未提交工作，恢复后 Leader 需要重新委派/继续。
- `wait_for_gate` 不支持 Verifier/Labour/Scout/read-only Manager roundtable。
- 没有 GUI gate resolution，也没有跨主机 gate consensus。
- `gate.open` 没有 operation id，blind retry 可能创建第二个 gate。

---

## 2026-11-12 Contracted execution C4: runtime pinning and controller replay

C4 已实现并合入 `f66e485`，ADR-0196。Rust **3,531 passed / 0 failed / 3 ignored live-provider tests**，Swift **495 passed**（363 app + 132 helper），clippy/swiftformat/xcodebuild 通过。

### Runtime/policy pinning

- canonical `RuntimeSnapshot`：`runtime_version`、`runtime_build`、`policy_hash`、`tool_bundle_hash`、`prompt_layout_version`、`plan_revision`、`contract_hash`、`created_at`。
- 持久化在 `sessions.plan_runtime_snapshot`、`session_runs.runtime_snapshot_json`，并嵌入 plan/run events。
- `policy_snapshots(project_id, hash, json, created_at)`：content-addressed、按项目去重，覆盖 shell/contract/effect/gate/cache/orchestration/scaling/scheduler/session-run/critical-path/attention policies；manifest/db-rebuild/replay/bundle 覆盖。

### Compatibility / migration

- 状态 `compatible | drift | incompatible`，含 bounded changed fields/warnings/snapshot age。
- plan/run resume 比较 stored snapshot 与当前 runtime identity。
- drift：追加 `runtime.compatibility_drift` 后继续。
- incompatible：fail closed `RUNTIME_INCOMPATIBLE`。
- legacy plan 无 snapshot：`snapshot_missing` drift，保持旧 resume 行为。
- `plan.migrate` 需要 `approved: true`，记录 `approval_risk=host_state`；重新校验 plan structure/dependency cycles/contract derivation；只更新 snapshot，发 `plan.migrated`；失败不动 plan/snapshot；不重写 tasks/scopes/deps/budgets/contracts/receipts/gates。

### Controller replay

- `orchestration.replay` / `vp orchestrate-replay <session>`：读取 newest 1–2000 decisions（默认 200）。
- 重建 `plan_task.*` state、active plan、coordination notes、budget state、scaling observation、scheduler readiness、resume remaining work。
- 报告 `matched/mismatched/skipped/truncated` 与 bounded per-entry diff。
- 不做 provider call/tool execution/event append/plan/task/budget/capacity mutation/retry/cancel/merge/rewrite；报告标 `controller_equivalent_only`。

### 界面

- RPC：`session.compatibility`、`plan.migrate`、`orchestration.replay`。
- CLI：`vp compatibility <session> [--run]`、`vp plan-migrate <session> --yes`、`vp orchestrate-replay <session> [--limit]`。
- Swift：`CompatibilityReportView`、`PlanMigrateResultView`、`ControllerReplayReportView`、Stage runtime-pin badge、Efficiency inspector section。

### 限制

- `plan.migrate` 是显式 RPC `approved: true` + `host_state` risk，不创建 pending GUI approval row。
- team capacity caps 是 runtime config，不在 policy snapshot。
- `tool_bundle_hash` pin 的是 bundle membership，不是完整 schema bytes；schema 变化仍是 prompt telemetry 可见的 drift，不是 incompatibility。
- historical critical-path governor inputs 未记录，governor-enabled dispatch 在 replay 中 `skipped`，不猜。
- `policy_snapshots` 没有 retention/GC。
- legacy plans 保持 `snapshot_missing` drift，直到显式 migrate。
- same-host SQLite only，无 cross-host consensus。

---

## 2026-11-12 Contracted execution C5: reliability metrics and OTel GenAI

C5 已实现并合入 `782cb19`，ADR-0197。Rust **3,571 passed / 0 failed / 6 ignored**，Swift **500 passed**（368 app + 132 helper），clippy/swiftformat/xcodebuild 通过。

### Reliability metrics

- `vp bench reliability`：pass@k、pass^k、sample variance、flake rate（adjacent-trial outcome transition；同时有 solved/unsolved 为 flaky）。
- Lucky-Pass 确定性信号：commit 后无 passing test、retry 无新 evidence hash、同 path edit→previous-hash revert、test-before-implement、verifier-before-implement。
- Coordination overhead：显式 numerator/denominator/ratio；numerator 为 Leader/Manager/Verifier/Scout/untasked Worker+Labour，denominator 为 task-scoped Worker+Labour。
- cost per solved task / per solved scenario；per-scenario 输出，不做 universal leaderboard。
- 现有 `vp bench run` JSON additive `trial_evidence`、`coordination`、`scenario.reliability`；legacy decode 保留。观测-only，无 gate/provider 调用变化。

### OTel GenAI

- `vp-core::otel` 仅从 event log 投影：session root、agent invocation、tool execution、chat usage spans。
- attributes：conversation/session id、agent id/name/role、provider/model、tool name/duration/status、attempt/retries、input/output/cache-read/cache-write tokens。
- 不导出 prompts、goals、summaries、tool args/results、file content、raw errors、secrets；bounded attributes/names/spans/events/request size/timeout。
- `OtelPolicy` 默认 disabled、loopback-only；拒绝 public endpoint、credentials、redirects、proxies。
- 显式接口：`telemetry.otel.status/export/test`、`project.otel_policy.get/set`；CLI `vp otel-status/export/test/policy*`；Swift Efficiency 只读状态/计数/endpoint + 显式 Export/Test；无后台 exporter。

### 限制

- Lucky-Pass 是 ordering heuristics，不是 semantic correctness proof。
- Test evidence 只覆盖可识别的 test-runner command metadata。
- Coordination accounting 是 role/task attribution，不是 work classifier。
- OTel metadata-only，最多 5,000 events；无 background exporter、remote collector、collector auth、cross-host correlation。
- Reliability report 是描述性的，不是 leaderboard、significance test 或 merge gate。

---

## 2026-11-18 Live DeepSeek validation and reliability fixes

首次真实 DeepSeek 运行发现并修复两个兼容性/可靠性问题（ADR-0229）。Rust **4,236 passed / 0 failed / 6 ignored**，fmt/clippy 通过。

- **空 tool_calls**：`ChatMessage` 新增 plain `assistant`；OpenAI-compatible 序列化在 `tool_calls` 为空时省略字段。DeepSeek 会拒绝 `"tool_calls": []`；真实 tool-call 消息不变。新增 canonical 回归测试。
- **预算估算**：`estimate_request_tokens` 改为复用语言感知的 `estimate_context_tokens`，对 system/messages/tool schemas 去重计数后加 25% headroom + 64 framing tokens，不再用 raw bytes/2 把 49 个工具的 10.5k 上下文估算成 ~21k；真实 provider usage 仍会结算，超限仍 fail closed。新增 20k budget regression test。
- **Live 证据**：provider stream 54 chunks / 65 in / 122 out；`vp provider-test` 585 ms / 48 in / 12 out；4-turn cache-bench 95.64–97.09%（small-prefix，不宣称 99.84%）；完整 Leader → `write_file` 流程 **idle**，文件内容精确，3 calls / 35,614 input / 188 output / 34,688 cache-read，**97.1–97.4% cache hit**。
- **预算语义**：20k/60k 在后续 turn 诚实失败（whole-session budget 要覆盖每轮重发的上下文）；120k 完成。不是失败伪造。
- Key 只通过环境变量传入；不进入 repo/events/logs/UI。
- 可重复 smoke：`DEEPSEEK_API_KEY=... DEEPSEEK_MODEL=deepseek-flash scripts/live-smoke-deepseek.sh`；脚本创建临时 data dir/repo、验证 provider stream、small live cache-bench、完整 Leader 写文件与 idle 状态，失败即非零退出。

## 2026-11-18 M3.6 dispatch and render split

ADR-0228 完成 **M3.6 dispatch/render 拆分**，不改变 CLI/RPC 行为。Rust **4,234 passed / 0 failed / 6 ignored**，Swift 未修改（535 passed），fmt/clippy 通过。

- `vp-cli/render.rs` 7,999 → **33 行 parent + 18 个输出域 modules**（repository/support/activity/runtime/forges/instructions/effects/identity + `human/` 的 10 个 chunk）。`print_human` 保持 first-match 顺序与 pretty-JSON fallback。
- `vp-cli/dispatch.rs` 6,918 → **482 行 parent + 23 个命令族 modules**；parent 穷举 425 个 `Command` variants，各 family 保留原 arm 内容与 `Ok(None)` 提前输出语义。
- `vp-daemon/dispatch.rs` 5,442 → **339 行 parent + 11 个路由族 modules**；469 个 arms 保留，`task.stalls → session` alias 与 unknown-method fallback 不变。
- 机械校验：dispatch arms 425/425 与 daemon arms 469 均存在，字符串字面量 multiset 不变；CLI smoke 的只读命令 exit 0。
- 测试：`vp-cli` 156 passed（145 unit + 10 backup integration + 1 governance）；`vp-daemon` 23 unit + 1 governance。
- 风险：dispatch 路由表的 variant/prefix 需要随新增命令维护；`render/human.rs` chunk 顺序不能随意调整；父级多一层 async 调用，无行为变化。

## 2026-11-18 M3.5 store, core tail, and daemon split

ADR-0226/0227 与 ADR-0224 的尾部工作完成 **M3.5 结构治理**，不改变行为/API。Rust **4,234 passed / 0 failed / 6 ignored**，Swift 未修改（535 passed），fmt/clippy 通过。

- `vp-store`：employment 4,798 → 549 + 8；backup 2,592 → 8 + 4；workspaces 2,402 → 1,174 + 5；memory 2,367 → 9 + 5；sources 2,339 → 11 + 7；plans 2,092 → 10 + 6；identity_memory 2,083 → 979 + 3；coordination 2,041 → 919 + 3。`schema.rs` 保持单一有序单元，`store/tests.rs` 未改写。
- `vp-core` 尾部：plan 2,495 → 61 + 6；engine/memory 1,955 → 23 + 7；service/merge 1,894 → 5 + 3。当前最大 core module 为 `agent/run_loop/body.rs` 1,954。
- `vp-daemon/main.rs`：8,216 → 231 + dispatch 5,442 / http 407 / sweepers 649 / errors 351 / tests 1,043 / server 110 / backup_status 77 / params 13。RPC method/params、认证、metrics、discovery、路由与 shutdown 行为不变。
- 新增 `vp-store`/`vp-cli`/`vp-daemon` module-governance 测试，分别约束 parent/module 行数。
- 风险：`dispatch.rs`（CLI/daemon）与 `render.rs` 仍是下一批拆分目标；store 的 `schema.rs` 2,931 行未拆以保持建表顺序。

## 2026-11-17 M3.4 CLI entrypoint split

ADR-0225 完成 **M3.4 `vp-cli` 入口拆分**，不改变 CLI 行为。Rust **4,231 passed / 0 failed / 6 ignored**，Swift 未修改（535 passed），fmt/clippy 通过。

- `crates/vp-cli/src/main.rs` 27,823 → **1,160 行**：进程/32 MiB stack 包装、pre-dispatch special cases、discovery、共享解析与 keyring/passphrase helpers。
- `cli.rs` 4,049 行：clap `Cli`、`Command`、provider/transport/action enums。
- `dispatch.rs` 6,918 行：原命令 match → `run_command(command, discovery, json)`；Ping/Metrics/Export-with-output 用 `None` 表示已自行输出。
- `render.rs` 7,999 行：JSON/human/CSV renderers 与 `print_*` helpers。
- `rpc.rs` 180 行：discovery/RPC/gate-token/confirm helpers。
- `tests.rs` 7,594 行：原 29 个测试模块 / 145 tests，断言未改写。
- CLI 参数、输出、exit code、RPC method/params、discovery 行为不变；`vp --help` / `vp cache warm --help` smoke 通过。
- 同一轮继续拆分 `agent/tools.rs`（2,911 → 14 行 parent + 4 modules）和 `agent/context.rs`（2,765 → 36 行 parent + 5 modules）；最大 core module 降为 `agent/run_loop/body.rs` 1,954 行。
- 风险：`dispatch.rs`/`render.rs` 仍较大，下一轮继续按命令族/输出域拆分；`dispatch`/`tests` 通过 `use crate::*` 访问 main 的共享解析器，未来移动时需要同步。

## 2026-11-17 M3.3 second-level module split

ADR-0224 完成 **M3.3 二级模块拆分**，仍是机械搬迁，不改变行为或公开 API。Rust **4,231 passed / 0 failed / 6 ignored**，Swift 未修改（535 passed），fmt/clippy 通过。

- `agent/run_loop.rs` 4,822 → **18 行 parent + 8 个 modules**（agent/body/entry/governor/identity/plan_resume/preemption/tool_calls）。
- `agent/service.rs` 3,951 → **10 行 parent + 8 个 modules**（auto_resolve/constructors/continuations/intake/merge/programs/scaling/scheduler）。
- `agent/service_run.rs` 3,298 → **13 行 parent + 11 个 modules**（start/checkpoints/operations/plan/stall/cache/tool_bundle/compaction/context/plan_run/preemption）。
- `engine/runs.rs` 3,245 → **138 行 parent + 6 个 modules**（support/replay/repair/export/import/diagnostics）。
- `engine/plans.rs` 2,738 → **49 行 parent + 7 个 modules**（governor/revisions/orchestration/steering/continuations/stalls/tasks）。
- `engine/sources.rs` 2,618 → **9 行 parent + 7 个 modules**（citations/collections/embeddings/import/retrieval/skills/support）。
- `module_governance` 改为递归扫描，module budget 从 6k 收紧到 **3k**；当时最大模块 `agent/tools.rs` 2,911 行。
- 唯一非纯搬迁点：`run_loop_body` 的串行 tool-call block 提取为 `execute_tool_calls`，保持相同语句/事件顺序；由完整 `vp-core` 与 workspace 测试覆盖。
- 风险：机械聚类，不是完美领域设计；parent prelude/`pub(super)` 访问面仍较宽；`run_loop/body.rs` 与 `tool_calls.rs` 仍接近 2k。

## 2026-11-16 M3.2 core module split

ADR-0223 完成 **M3.2 核心结构治理**，纯机械搬迁，不改变行为或公开 API。Rust **4,231 passed / 0 failed / 6 ignored**，Swift 未修改（535 passed），fmt/clippy 通过。

- `crates/vp-core/src/agent.rs`：29,496 行 → **2,738 行 parent + 14 个 `agent/` modules**（context、delegation、dispatch、merge、plan、provider、run_loop、schemas、scout、script、service、service_run、support、tools）。
- `crates/vp-core/src/lib.rs`：24,074 行 → **479 行 parent + 23 个 `engine/` modules**（leases、gui、projects、intake、programs、sources、sessions、checkpoints、plans、runs、merge、usage、memory、artifacts、agents、approvals、collaboration、integrations、surfaces、effects、worktrees、support、mod）。
- 原有 `impl Engine` 597 个方法与 51 个 tail helpers 均保留一次；SQL、event、prompt、approval、provider policy、public/`pub(crate)` 签名不变。moved private items 仅在 sibling/test 需要时变为 `pub(super)`/`pub(crate)`。
- 新增 `crates/vp-core/tests/module_governance.rs`：parent < 8k 行、domain module < 6k 行、`agent`/`engine` 入口存在；`agent/tests.rs` 与 `src/tests.rs` 未改写。
- 风险：`engine/mod.rs` 和 `agent.rs` 使用 parent glob re-export/prelude，sibling 访问面比理想设计宽；边界按机械聚类，不是完美领域设计；未声称性能变化。

## 2026-11-16 Contracted execution C11: loopback A2A facade

ADR-0221 实现 **C11 loopback-only A2A facade**。Rust **4,227 passed / 0 failed / 6 ignored**，Swift **535 passed**（403 app + 132 helper），`cargo fmt --check`、`cargo clippy -D warnings`、`xcodebuild test` 通过。

- 新增 `crates/vp-a2a`：bounded Agent Card、JSON-RPC `message/send|stream`、`tasks/get|cancel|resubscribe`、SSE、in-memory task store、one bearer token（constant-time SHA-256 compare、Debug/serde 不输出）、loopback-only bind/URL、1 MiB body/128 history/32 parts/64 KiB text/data/256 KiB artifact/1024 tasks/24h TTL。
- 新增 `vp-core::a2a` lifecycle：disabled by default；`a2a.status/tasks/start/stop`；start 需要 `approved=true` 且 policy enabled；绑定 127.0.0.1/::1；token 只在 start response/CLI 返回一次。**Inbound 仍是 card-only**：task 被记录为 `rejected`，明确说明未配置 capability contract，不授予任何本地 tool/file/shell/network/model 权限；task list 是 bounded in-memory operational state，重启丢失，不作为 Verifier/merge evidence。
- Protocol `vp-protocol::a2a` 提供 policy/status/task summary/start/stop/list DTO；Swift `A2AModels`/`A2AStatusCard` 只显示 presence/loopback/capacity/error，不显示 token；CLI `vp a2a-status/a2a-tasks/a2a-start/a2a-stop`。
- 限制：不是 OS sandbox；没有 inbound execution/`input-required` resume/external-gate bridge、push notification、durable task replay、public listener、cross-host registry/identity federation；token 丢失只能 stop/start 轮换。

## 2026-11-16 Contracted execution C12: advisory progress ledger

ADR-0220 实现 **C12 advisory progress ledger**。纯逻辑模块 + event/projection + `report_progress` + RPC/CLI + Swift card。

- `vp-protocol::progress`：`ProgressRound`（satisfied/in_loop/progressing/blockers/next_task/instruction/evidence）、`ProgressAssessment`、`ProgressStatus`；bounded 8 items/8 evidence/200 chars/1000 chars/32 rounds。
- `vp-core::progress_ledger`：严格 policy、round id 必须连续（r1/r2...）、control/absolute-path/URL/credential-shape screening、deterministic `insufficient_evidence|blocked|in_loop|stalled|progressing` 评估、`render_brief`、`advisory_only=true`。模块不访问 DB/provider/tool/fs/network。
- `progress_rounds` SQLite projection + `progress.round` atomic event；`session.progress` / `session.progress.report` RPC；`vp progress` / `vp progress-report`；Leader/Manager `report_progress` tool（read-only risk，填充 agent/task identity）；`session.replay` 比较 event/projection，repair 从事件重建；Swift `ProgressModels`/`ProgressCard` 已接入 Dashboard Usage，AppModel 增加 read/report plumbing。
- **Advisory only**：不选择/claim/skip/retry/cancel/重排 task，不改预算/容量/merge/Verifier；`next_task`/`instruction` 只是建议。限制：模型自报不是 ground truth；文本规则不是语义判断；仅 Leader/Manager 可报告；同机 SQLite；无跨 session 趋势/自动清理/UI 编辑。

## 2026-11-16 M3.1 store structural split

`crates/vp-store/src/store.rs` 从 34,939 行拆分为 **6,611 行 parent + 33 个 domain modules**（schema、sessions、plans、events、approvals、memory、sources、identity、runs、programs、backup 等），公共 API 与 SQL 行为不变；`cargo test -p vp-store --lib` 390 passed。新增模块总计约 28.5k 行（结构性移动，不是新行为）。

---

## 2026-11-14 Contracted execution C10: Code Mode `run_script`

ADR-0219 实现 **C10 Code Mode**。Rust **3,956 passed / 0 failed**，Swift 本轮未修改。

- **Runner**：`crates/vp-core/src/script.rs` 使用 `rquickjs`（QuickJS）+ `oxc`。每次调用新建 runtime/context；64 MiB heap、512 KiB stack、64 KiB source/input、256 KiB result、64 KiB stdout、每次 inner call 128 KiB text + 32 KiB structured。`timeout_ms` 100–30000（默认 5000）、`max_calls` 1–32（默认 16）、`max_write_calls` 1–8（默认 4）；CPU deadline 由 QuickJS interrupt handler 执行，取消会设置 flag 并关闭 reply channel。脚本同步执行，无 async/await、timer、module loader。
- **零 ambient capability**：QuickJS 只注入一个私有 dispatch 函数和 `print`，随后删除 global；没有 filesystem/network/shell/process/GUI/MCP/native binding；`eval`/`Function` 在用户代码前删除。`oxc` 做语法、嵌套深度和 forbidden ambient identifier 检查；这只是 defense-in-depth，真正的 capability 边界是 native binding 白名单。
- **Frozen-bundle typed bindings**：从当前 advertised tool set（frozen bundle + 显式 C8 promotion）与静态 catalog 求交集生成 `tools.<name>(args)`；未 bind 的名字由 Proxy 直接抛出 “not bound”。只读集合为 read_file/list_dir/grep/find_files/file_info/read_files/git/repo_map/find_symbol/find_references/dependency_graph/build_context/affected_tests/read_pdf/read_image/read_document/data_query；`allow_write` 只额外 bind write_file/edit_file/apply_patch。参数做 bounded best-effort schema 检查（required/type/enum/array/string/number/additionalProperties），工具自身仍做权威校验。
- **Inner calls 重新进入 dispatcher**：每次 inner call 都走 role/profile policy、task contract `authorize`/`record_intent_decision`/mutation usage、risk + approval broker（synthetic `<parent>:inner:<seq>` call id、script parent/sequence context）、run journal intent/completion + duplicate-write、effect classify/prepare/probe/settle/replay/unknown block、active skill allow/deny、preemption token/per-tool deadline，并发出带 `script=true`/`script_parent_tool_call_id`/`script_seq` 的 `tool.started`/`tool.finished`。外层 dispatcher 与 inner path 共用 `authorize_tool_call`（assessment/contract/approval/mutation/skill）、`prepare_tool_effect_gate`（effect plan/prepare/replay/journal intent）和 `finish_tool_call`（settle/annotate/finished payload/journal+event），只有执行分支与输出选择保持路径特有。
- **写入**：`allow_write=true` 把外层 `run_script` 提升为 `HostState` approval；每个 inner write 仍重新进入正常 approval 策略（smart 下 WorkspaceWrite、strict 下逐次询问、unattended 拒绝 host-state）。外层批准不是 blanket write grant；调用/写入上限约束 approval fatigue。inner write 有自己的 effect receipt，daemon restart 后重跑脚本会 replay 已完成写入而不是重复执行。
- **输出**：stdout + return JSON 进入普通 tool result，再经 `ToolOutputPolicy` batch shaping/spill；structured 只包含 calls 元数据（seq/tool/read_only/error_code/duration/risk/approval_wait），不额外复制 arguments/file content/stdout。新增稳定错误码 `SCRIPT_INVALID/FAILED/TIMEOUT/MEMORY_LIMIT/CALL_BUDGET/WRITE_BUDGET/OUTPUT_LIMIT/CANCELLED/DISABLED`；`tool_help` 增加 `code_mode_composition` recipe。
- **Bundle**：`run_script` 进入 Leader/Coding bundle，Leader target 50→51（coding profile 已加两个 GUI 工具）；Manager/Verifier/Scout 不 advertise、role surface 不包含。
- **边界**：不是 OS-level sandbox/cgroup/独立进程/seccomp；QuickJS 内存安全 bug 仍在 daemon 进程内。只 bind registry tools，mailbox/MCP/artifact/source/memory/team/gate/delegation 不可用。schema 检查不是完整 JSON Schema；动态 `Function` 代码不做静态检查，只受 bridge capability 限制。effect replay 是幂等重放，不是 exactly-once 或独立 deterministic replay engine。

新增测试：syntax/forbidden global、nesting/source cap、frozen-bundle binding、unknown proxy binding、ambient capability（含 dynamic Function）、typed args、call/write budget、CPU/heap、stdout cap、deterministic inner-call sequence、catchable tool error、error-code mapping、role advertisement、read-only/write end-to-end inner `tool.finished` + effect evidence。

---

## 2026-11-14 Contracted execution C9: MCP async tasks and elicitation

ADR-0218 实现 **C9 MCP async tasks + elicitation**。Rust **3,932 passed / 0 failed**，Swift 本轮未修改。

- **Task handles**：`tools/call` 的 nested `task` 或 top-level `taskId/status` 被识别为 async handle；`mcp_tasks` 持久化 session/project/agent/plan-task/server/tool/remote id、status、TTL、pollInterval、expiry、result hash/bytes、effect receipt id 和 bounded error。session-scoped 调用才创建本地 task；operator 无 session 调用只返回 raw response。唯一键 `(session_id, server_id, remote_task_id)`，result 上限 256 KiB。
- **显式 API**：`mcp.task.list/get/result/cancel` RPC，CLI `vp mcp-tasks/mcp-task/mcp-task-result/mcp-task-cancel`，agent `mcp` actions `task_list/task_get/task_result/task_cancel`。daemon 不后台 polling；get/result/cancel 每次只发一次 `tasks/get|result|cancel`，`refresh=false` 可只读缓存；`input_required` 作为 pending + poll interval 返回。TTL 到期在显式读时标记 expired。生命周期发 `mcp.task.created/updated/completed/failed/cancelled/expired/result` 事件；result body 不进事件。
- **Effect 映射**：mutating MCP call 仍产生正常 effect receipt，task 记录 `effect_receipt_id`；task completion 只是证据，不自动 settle `unknown` receipt，也不伪造 gate。用户输入等待走 question inbox。
- **Elicitation**：transports 仅接受 `elicitation/create`（其它 server-initiated method 仍 `-32601`）。form 转为 session question，message/schema 摘要 bounded，答案按 JSON object 或单字段 boolean/integer/number/string 解析，返回 `accept/decline/cancel`；answer ≤16 KiB；timeout 默认 300s（30–3600s）并关闭 question。URL mode 或带 URL 无 schema 一律 `decline`，绝不打开/访问。`mcp.elicitation` 审计事件只记录 mode/action/question id/reason，不记录 message/schema/answer。
- **边界**：task 是本地 SQLite 运营投影 + session events，不进入 bundle/db-rebuild；无后台/push polling、跨 session task sharing、自动 effect reconcile；handle/status 识别是 server-variant heuristic；HTTP/SSE MCP 仍是 trusted remote endpoint，stdio 仍是 trusted binary；dynamic server add/remove 仍 operator-approved。

新增测试：task handle 解析/status normalization/result bound、store task CRUD/result/event、显式 get/result/list/cancel、TTL expiry、form question→answer→accept、URL denial audit、CLI parse。

---

## 2026-11-14 Contracted execution C8: tool search v2 and delta snapshots

ADR-0217 实现 **C8 tool search v2 + delta browser snapshots**。Rust **3,920 passed / 0 failed**，Swift 本轮未修改。

- **Tool search v2**：`crates/vp-core/src/tooling/search.rs` 提供确定性的 BM25（name 3x / category+task kind 2x / description 1x、k1=1.2、b=0.75）和 bounded prerequisite closure（如 `edit_file`→`read_file`、`search_sources`→`list_sources`、delegation→`team_status`）；`tool_search` 返回 `set`、`tools`、`missing`、`completeness_estimate`、`truncated`、`prerequisite_additions`、`outside_bundle`。缺失项显式标 `not_available_for_role`/`result_limit`/`result_cap`。MCP 结果仍受 pin/trust 和 `mcp` bridge 约束。
- **Schema promotion**：`tool_search` 新增 `promote`/`task_kind`。promotion 只在下个 turn boundary 应用，当前请求仍使用 frozen schema；应用后发 `bundle.revision` 事件，记录 old/new `tools_hash`、cache epoch、added tools、over-target、schema token delta 和按已配置 cache-read price 估算的失效成本；同时发新的 `context.prompt_prefix`，后续 `context.cache` 使用新 tools hash。context hard limit 时拒绝 promotion 并记录 `applied=false`。仅 built-in，不自动 promotion。
- **Delta snapshots**：`BrowserManager` 按 session/worktree 保存单调 `generation`、last tree/text；首次 full，之后默认 delta（`delta=false` 可强制 full），返回 changed/new/removed refs 和 bounded line text delta，不含 full tree/text。snapshot 输出 `generation`/`base_generation`；input action 可带 `snapshot_generation`，不匹配或为 0 时在任何 GUI lease 前返回 `STALE_REF`（不自动 retry）。close/crash/sweep/helper replacement 使旧 tree 失效但 generation 继续单调。密码值仍为 `***`，helper 协议和 GUI lease 不变。

仍未解决：BM25 是 lexical，不是 semantic；prerequisite map 是手工有界提示，不是 planner；completeness 是 estimate，不是召回保证；promotion 只支持 built-in、延迟一轮、可能 over-target，cache 失效成本是估算；delta 是 daemon DOM snapshot diff，不是布局/视觉 diff，generation 仅本 daemon。

新增测试：BM25 排序/task-kind boost、prerequisite closure/missing、empty query、set/completeness、真实 turn-boundary promotion + `bundle.revision`/cache pricing、delta ref/text 正确性、runtime `STALE_REF`。

---

## 2026-11-13 Contracted execution C7: bounded dynamic fan-out

ADR-0216 实现 **C7 bounded dynamic fan-out**。Rust **3,912 passed / 0 failed**，Swift 本轮未修改。

- **入口**：Leader tool `plan_fanout`、RPC `plan.fanout`、CLI `vp plan-fanout --yes`。tool 被归类为 `HostState`，smart 模式必须先经 approval broker；`Unattended` 拒绝；RPC/CLI 必须显式 `approved: true`/`--yes`。没有 scheduler/orchestration 自动调用。
- **展开**：把一个 pending/failed/blocked/cancelled/interrupted template 替换为 1–20 个确定性 child 任务和一个 shared join；template 只能在没有 active plan task 时展开。child 携带 `parent_task_id` + `fanout_key`，join 携带 `fanout_join_for` 并依赖全部 child；原有依赖 template 的 pending 任务重定向到 join，active/completed dependent 拒绝。
- **范围与预算**：每个 child 必须有非空 write_scope，按 runtime 规则归一化、不能超出 template scope，并用现有 `scopes_overlap` 证明 pairwise disjoint；child 继承 template 的 department/deps/per-task token+USD budget/acceptance，item 可覆盖 title/kind/profile/priority/scope/acceptance/budget。join 无 write scope，仍走正常 Worker/Verifier/Integrator。
- **边界**：items 可 inline 或来自同一 session 的 text artifact（≤128 KiB JSON array）；key 去重，相同重复折叠、冲突重复失败；成功展开后的相同请求幂等（不写 revision），不同 key set 失败。`expected_revision` 乐观校验；`FANOUT_*` typed errors。无递归、无自动 rewrite、无增量二次展开。
- **持久化**：一次 `team_plan.revised` 事件写入新 plan、revision、diff、runtime snapshot 和 bounded `fanout` 元数据；plan validation 检查 parent/key 配对、join/child 依赖相等和 join 无 write scope。没有新增 projection 表，replay/rebuild/bundle 直接保留 plan。

仍未解决：join 是真实任务（占 Worker slot/budget），不是零成本 synthetic 节点；没有 UI、LLM planner、跨 session fan-out；active-task check 和 expected revision 是乐观并发保护，不是 distributed plan lock；短哈希 child id 冲突时 fail closed。

新增测试：scope overlap/containment、cap/dedupe/conflict、递归/protected/active 拒绝、join/child 依赖重定向、per-task budget 继承、approval、artifact source、idempotent replay、revision conflict、真实 Leader tool→HostState approval 路径。

---

## 2026-11-13 Production hardening round three: memory erasure, identity provenance, contract/effect/gate accuracy

ADR-0215 补齐 round two 剩余的本地可验证缺口。Rust **3,902 passed / 0 failed**，Swift 本轮未修改。

- **S5**：新增 `agent.memory.erase` / `vp agent-memory-erase --yes`。显式 approval 后，单事务删除 projection 行与该 memory id 的所有旧事件 payload，只保留一条无内容的 `agent.memory.erased` tombstone（旧 content hash、scope、identity、reason、时间）；replay/repair 不会复活，bundle 只为无 snapshot/content 的 tombstone 放行。边界：这是 live SQLite 行的逻辑擦除，不是 free page/WAL/snapshot/旧备份的安全擦除。
- **身份 provenance**：`AgentSpec.identity_generation` 与 `identity_id` 一起解析；Leader/Manager/Worker/Labour 的 run/tool 事件携带 `identity_id` + `identity_generation`，top-level start 与 plan resume 在首个事件前解析，子 run 继承/解析各自 generation；cache plan/warm 不再固定返回 `null`。仅是观测 provenance，不改变任何授权。
- **C1**：plan `write_scope` 的 `src/**` 与 `*`/`**` 按 runtime path 检查语义归一化；内嵌用户名/密码的 URL 一律 escalate；提交 URL/shell adversarial corpus。
- **C2**：effect 分类错误（path/patch/URL 参数）转为该 tool call 的 `INVALID_ARGUMENT`，不再中止整个 run；`effect_receipts(state, created_at)` 索引 sweep；`session.effects` 500 行窗口截断时另行统计窗口外 unresolved receipt 并 fail closed。
- **C3**：gate payload 任意深度拒绝 credential-like key；`vp gate resolve` 支持 `--token-stdin` / 0600 `--token-file`（`--token` 保留但警告）；gate/effect/`session.land` RPC 保留 typed code 与结构化 data。
- **C6**：summary 中只有匹配已知 artifact/commit/merge/verification/test hash 的 token 才成为 cited evidence；task evidence 使用真实事件 kind。**S8**：Engine import 与 `db-rebuild` 执行完整 portable template shape validation。**S6**：performance assignment 受 lookback cutoff 限制。新增旧数据库重开迁移测试。

仍未解决：S5 不是 crypto-erasure，旧 WAL/备份/快照仍可能保留内容；path/URL/shell 分析仍是 bounded/syntactic；gate payload 只做 key-name 筛查；C6 在事件窗口外可能少报 citation；低层 store import 仍只有 hash 校验；coverage 与完整 adversarial corpus 未提交。

新增测试：logical erasure approval/imported refusal/event-content removal/bundle-replay-no-resurrection、identity id/generation 事件、cache plan generation、`src/**` contract、adversarial URL/shell corpus、erased bundle import validation、old-DB reopen migration、C6 cited-hash filtering、S8 malformed self-hashed template import。

---

## 2026-11-13 Production hardening round two: bounded replay, OTel paging, template snapshots

ADR-0214 补齐 round one 剩余的四个缺口。Rust **3,890 passed / 0 failed**，Swift app + helper 套件通过。

- **C4/C6**：`orchestration.replay` 读取 newest 20,000 events，超过即 `truncated=true` 并给出 warning；`Store::list_recent_events_window` 在 SQLite lock 内只读 payload 字符串，释放 lock 后再解析 JSON，diagnosis/replay 不再阻塞其他 session。
- **C5**：`OtelExportParams.offset`、`OtelExportResult.offset/next_offset/retryable`；导出按页选择 `[offset, offset+limit)`；transport/5xx/429 标 `retryable=true`，其他 4xx/本地序列化错误为 false；CLI `vp otel-export --offset`，Swift models/CoreClient 支持 offset。
- **S8**：canonical template hash 移到 `vp-protocol`；bundle validation 和 `insert_team_template_snapshot` 重算 hash，tampered body 返回 `TEMPLATE_REPLAY_INVALID`；`project_team_templates.origin` 区分 local/imported，imported link 只读且不计为 applied，后续显式 apply 升级为 local；`TeamTemplateEntry` 暴露 origin。
- **S7 / 测试**：org snapshot 先按 Leader→Manager→Worker 排序再截断，retired 行不计入 truncation；`vp-remote` cancellation 测试使用 30s command timeout + 15s 断言，消除与默认 5s timeout 的竞争。

仍未解决：S5 prune 仍是 projection-only；S8 bundle import 重算 hash 但不跑完整 shape validator；S6 attribution 无 binding 时仍保守；S7 仍全量重算 performance ledger 且无 automated UI suite；coverage/seeded migration/adversarial corpus 仍未提交。

新增测试：OTel paging/retryable decode、OTel offset page selection、tampered template snapshot、imported-link provenance。

---

## 2026-11-13 Production hardening round: C1–C6 / S1–S8

四个只读生产审查（C1–C3、C4–C6、S1–S4、S5–S8）发现的问题已按 ADR-0213 修复。Rust **3,887 passed / 0 failed**，Swift app + helper 套件通过，clippy/swiftformat/xcodebuild 通过。

主要修复：

- **S1–S4**：identity replay 改为非破坏性 upsert + targeted delete，imported 行保留，live work 直接 `IDENTITY_REPAIR_LIVE_WORK`；`agents.identity_id` 在 run 开始时持久化，Labour 继承 Worker identity；assignment/workspace lease 在 turn 边界 heartbeat，sweep 跳过 live session；workspace release owner-fenced；component base 改为 `session.base_commit` 并拒绝无关历史；`workspace.land` 只 land session 已接受的 commit，失败回滚读回 HEAD 验证；fallback 发 `agent.workspace.fallback`。
- **C1–C2**：stale effect sweep 跳过 live session，live completion 可把 sweep 产生的 unknown settle 成真实结果；effect key 加入 agent id 与 worktree head；HTTP query 入 request hash，3xx mutation 为 unknown；`session.land` 纳入 task-scoped receipts；reconcile 拒绝 imported/landed；out-of-scope shell write 即使 advisory 也 escalate；egress exact host 不再匹配子域；generic `mcp call` 独立检查 server.enabled + pin。
- **C3**：gate wait 为未执行的 sibling tool call 生成结果；gate note/label 作为单行 `<external>` 数据，不再原样注入。
- **C4**：`plan.migrated` 进入 repair/import/rebuild 快照来源；`plan.migrate` 同步 repin interrupted/failed runs；schema version 参与兼容性比较。
- **C5–C6**：diagnosis 只把 test-like `run_project_task` 当测试证据；started 无终态且 session 不活跃视为 interrupted；false consensus 只取最新失败 merge，后续成功则取消；verbose structured 结果保留 command/kind/ok/exit_code；saved report 校验 trial 重复；OTel 导出取最新 spans。
- **S5–S8**：memory brief/list 在 SQL 层按 viewer 过滤；imported memory 不被 repair 删除；memory/employment 截断流拒绝 repair；retired identity 不能 verify；employment 事件校验 project；C6 `unsubstantiated_handoff` 计入 S6；Manager→Leader 有直属 Worker 时拒绝；imported identity 不进 retirement candidates；identity detail 按 project/identity 查询；template apply 永远要求 approval（即使 dry_run），list/get 按项目隔离，import-only 为目标项目写 event。

仍未解决（明确记录，不声称已解决）：

- C4 controller replay 仍是全 event window + 超线性重建；diagnosis 在全局 SQLite lock 下解码 payload。
- S5 prune 是 projection-only；旧事件仍保留 memory content，没有 crypto-erasure/event retention。
- OTel 没有 cursor/offset，也没有 transient vs permanent retry 区分。
- S8 bundle/rebuild 不重算 template hash；imported template link 仍可能显示为 applied。
- S6 无显式 run binding 时仍是保守 heuristic；successor 不自动转移 memory/component branch。
- S7 org truncation/ledger 重算未优化；GUI 无 automated UI suite。
- `vp-remote` cancellation test 在全量负载下偶发 flake。
- 尚未提交 coverage、seeded old-DB migration fixture、系统化 adversarial path/URL/shell corpus。

新增回归测试：identity repair live-work 拒绝、assignment sweep 跳过 live session、accepted-subset land、template `apply && dry_run` approval、project-scoped template reads。

---

## 2026-11-13 Project-scoped identities S8: portable team templates

S8 已实现并合入 `265e55d`，ADR-0212。Rust **3,882 passed / 0 failed / 6 ignored**，Swift **403 app + 132 helper passed**，clippy/swiftformat/xcodebuild 通过。

### TeamTemplate

- canonical content-addressed `TeamTemplate`：schema/version/name、Leader/Manager/Worker RoleSlot（title/role/department/component/profile/model role/charter/decision/review duties/default budget）、departments、Labour defaults、rules（delegation/review/acceptance/escalation/retirement/handoff/communication）、budgets、explicit model bindings、static tool bundle/allow/deny references、skill name/hash refs、conventions、human-only provenance。
- `team.json` deterministic；`TEAM.md` deterministic rendering。
- Export 从 live roster/policies 派生并 redact；import 校验 schema/fields/hash、role/profile/tool/model/budget、absolute paths/URLs/secrets/IDs，fail closed。
- 不包含：agent/session IDs、context、memory、inbox、worktree、branch、commit、performance、MCP pins/schemas、provider keys、absolute paths、repo URLs、secrets。

### Import / apply

- `team.template.preview/import`：dry-run 展示 proposed org、new/renamed/conflicting identities、budget/model/tool/policy gaps。
- Apply 需要 explicit `approved: true`；创建 template record + **pending S6 hire requests only**，不直接创建 identity；不覆盖现有 Leader/identity；冲突支持 skip/merge/rename；same-hash apply 幂等。
- Target policy 永远优先：不能放宽 budget/approval/sandbox/MCP trust/Verifier/Integrator/capacity/identity caps；model bindings 只是显式 metadata；new pending hires 带 template id/version/hash/slot provenance。
- Leader 是 charter overlay，不覆盖现有 Leader；新 identity 的 memory/inbox/performance 都是全新的。

### 持久化 / 界面

- `team_templates`、`project_team_templates`、`team_template_events`（exported/imported/applied；payload 只含 allowlisted ids/names/hashes/counts）。
- project manifest、db-rebuild、SessionBundle；`team.template.replay` 从 applied events 修复 missing link。
- RPC：`team.template.export/preview/import/list/get/diff/replay`。
- CLI：`vp team-export/import/templates/diff/template/replay`。
- Swift：Manage Dash Team Templates library、diff sheet、preview org chart、model/tool/budget/policy gaps、conflict skip/merge、separate explicit approval toggle before apply。

### 限制

- Apply 只创建 pending hires；operator 仍需 S6 approve；没有 live Leader 的项目不能 import Managers/Workers，直到 bootstrap Leader。
- Model bindings 在 import 时按 daemon 当前 role models/presets 校验；配置变化需添加 model 后 re-apply。
- Tool validation 用 static catalog；MCP tools/trust 仍 project-local。
- `rename` 改 proposed slot title，不改 existing identity；retirement 需要 S6 后 re-apply。
- Library 是 same-host SQLite；无 signatures/marketplace/cross-host registry/remote attestation。
- Bundle import 恢复 template/link/hire-request evidence，但从不 auto-hire/create identity。
- GUI model/state tests 通过；没有 interactive manual GUI smoke。
- 无 C7+。

**Project-scoped identities S1–S8 全部完成。**

---

## 2026-11-13 Project-scoped identities S7: org chart and identity console

S7 已实现并合入 `5e5b7b6`，ADR-0211。Rust **3,855 passed / 0 failed / 6 ignored**，Swift **529 passed**（397 app + 132 helper），clippy/swiftformat/xcodebuild 通过。

### Aggregate read surfaces

- `agent.org.snapshot`：project-scoped bounded hierarchy（Leader→department Managers→component Workers，unassigned/orphan 保留）；identity id/role/title/department/component/status/generation；active assignment/lease；workspace component/branch/status（无绝对 path）；unread inbox count；active identity-memory count；compact performance + advisory retirement；pending hire/retirement；policies/counts/truncation。
- caps：200 nodes、64 departments、200 assignments/workspaces。
- `agent.identity.detail`：Overview、recent assignments、inbox metadata（默认不含 content；`include_inbox_content` 才给 short known-field preview）、visible memory rows、performance、retirement candidates/proposals、hire requests、workspaces、parent/successor/direct reports、employment events；imported/retired read-only flags；每 list 独立 cap/truncation。
- CLI：`vp agent-org <project> [--include-retired] [--limit]`、`vp agent-detail <identity> [--project] [--include-inbox] [--inbox-limit] [--memory-limit] [--assignment-limit]`；`--json`；现有 agent/inbox/memory/workspace CLI 保持权威。

### SwiftUI

- Manage Dash Project org：Leader card、department Manager columns、Worker cards；status/generation/session/workspace/inbox/memory/performance/retirement/imported badges；department lanes、cross-session roster、workspace strip；pending hire/retirement 与 approve/reject/retire actions；empty/disabled/no-Leader/imported/truncated states。
- Identity detail 7 tabs：Overview、Assignments、Inbox、Memory、Performance、Workspace、Lifecycle。
- Explicit mutation sheets：Hire（role/department/component/title/profile/model/parent/approval）、Promote（Worker→Manager、Manager→Leader only）、Transfer（department/component/title/parent，只发 changed fields）、Retire（reason/successor/approved proposal/force/terminal copy）。
- All UI state in AppModel；views declarative；typed Q3 errors retained；VPTheme/VPMotion，Reduce Motion；accessibility labels。

### Approval / observability

- Hire 默认 pending request；approve 前不创建任何东西。
- Promote/transfer 提交 explicit operator decision，daemon 再校验 caps/hierarchy/busy/generation。
- Retirement 从不 auto-approve；pending proposal 不满足 gate；approved proposal 或 explicit approval 才行；`force` 只释放/archive，保留 evidence，不中断 provider stream。
- Imported identities/requests/proposals read-only，actions disabled；daemon 仍 fail closed。
- OTel agent/tool/usage spans 在 source event 有 identity 时带 `identity_id`/`identity_generation`；无 prompt/tool/file/secret。
- Org/identity counts 和 pending actions 暴露在 Manage Dash。

### 限制

- 无 S8 team templates/C7+。
- 无 Leader bootstrap UI；Leader 仍 `vp agent-create --role leader`。
- Console 没有 workspace attach/land/archive/retire mutations。
- 无 automatic hiring/firing/promotion/transfer/rehire。
- Org chart bounded 200 identity nodes/64 department lanes；truncation 有报告。
- Successor recording 不转移 memory/component-branch ownership。
- Same-host SQLite projection only；无 cross-host identity federation/external HR。
- GUI 编译/model/state 测试 + manual macOS smoke；无 automated UI suite。

---

## 2026-11-13 Project-scoped identities S6: hiring, retirement, performance

S6 已实现并合入 `5d308e3`，ADR-0210。Rust **3,833 passed / 0 failed**，Swift **516 passed**（384 app + 132 helper），clippy/swiftformat/xcodebuild 通过。

### Hiring / promotion / transfer

- `agent.hire` 只接受 `manager|worker`；Leader 仍是 S1 bootstrap identity。
- project caps 始终生效（包括 identities disabled/pre-provisioning）；hierarchy Manager→Leader、Worker→Manager、one live Leader。
- `hire_requires_approval` 默认 true；未批准请求存 `agent.hire.requested`，**不创建** identity/session/assignment/workspace/inbox/memory；`agent.hire.approve` 重校验 caps/hierarchy 后创建，reject terminal。直接批准 emit requested+approved，`approval_risk=host_state`。
- `agent.promote`：Worker→Manager、Manager→Leader（无 live Leader 时）；`agent.transfer`：只改 department/component/title/parent，不改 role；都要求 explicit `approved: true`，generation +1，重校验 hierarchy/caps；active assignment/workspace 冲突时 `IDENTITY_BUSY`/`TRANSFER_CONFLICT`，`force` 释放 S2 + archive S4，不删 branch/evidence。
- S1 wire bypasses 已关闭：`agent.identity.create` 只作 Leader bootstrap；Manager/Worker 走 `agent.hire`；`agent.identity.update` 不再改 role/department/component/parent；legacy `agent.identity.retire` 走 S6 approval gate，默认 fail closed。

### Retirement

- `AgentRetirementPolicy` 默认 disabled；bounded lookback/min-completed/consecutive-failures/Verifier-rejections/handoffs/false-consensus/cooldown/require-approval。
- `agent.retirement.candidates` / `propose` 从 performance ledger + C6 `failure.attribution` 生成 deterministic candidates，只提案，不改 status/work。
- `agent.retirement.approve/reject` 记录决定但不直接 retire；`agent.retire` terminal，默认要求 approval，active work 需 `force`，release assignment、archive workspace、保留全部 branch/event/memory/performance，记录 same-project compatible successor，proposal 标 executed。
- 无 automatic firing/rehire/promotion/transfer/Manager creation；retired identity 不能再 assign 或同 id rehire。

### Performance ledger

- `agent_performance` 派生只读：task outcomes/retries、consecutive failures、Verifier approvals/rejections、C6 reason counts/evidence、usage tokens/cache/cost、assignment/session counts、first/last activity。
- Attribution 顺序：explicit identity id → run binding → unique agent mapping → unique role/department/title；ambiguous evidence skipped。
- 不读/存 prompt、goals、tool args/results、file content、secrets；`agent.performance.replay` 检测 drift/repair；bundle/db-rebuild 保留/重建；imported requests/proposals read-only。

### 界面

- RPC：`agent.hire`、`agent.hire.approve/reject/list`、`agent.promote`、`agent.transfer`、`agent.retire`、`agent.retirement.propose/approve/reject/proposals/candidates`、`agent.performance`/`.summary`/`.replay`、`agent.employment.replay`、`project.retirement_policy.*`。
- CLI：`vp agent-hire`、`agent-hires`、`agent-hire-approve/reject`、`agent-promote`、`agent-transfer`、`agent-retire`、`agent-performance`、`agent-retirement`、`retirement-policy*`。
- Swift：Manage Dash 只读 performance summary + retirement candidate/proposal cards；mutation UI 留给 S7。

### 限制

- Attribution 是 conservative deterministic heuristic；evidence ambiguous 时 totals 可能低于 session totals。
- Successor ownership transfer 不自动：memory/component-branch ownership 需要未来 explicit transfer；当前只记录 successor pointer。
- `force` 释放 coordination/workspace state，但不中断 in-flight provider stream。
- Same-host SQLite coordination only；不是 distributed employment control。
- 无 S7 org-chart GUI、S8 team templates、performance GC、cross-project identity sharing。
- 无 mutation UI；S7 才做完整 org chart/表单。

---

## 2026-11-13 Contracted execution C6: failure attribution and cascade ledger

C6 已实现并合入 `feb2a71`，ADR-0198。Rust **3,805 passed / 0 failed / 6 ignored**，Swift **513 passed**（381 app + 132 helper），clippy/swiftformat/xcodebuild 通过。

### Provenance DAG

- `vp-core::diagnosis` 仅从现有 events 构建 bounded deterministic graph：task、agent、identity（仅事件中存在时）、artifact、commit、tool/test evidence、verification、merge、workspace、effect、contract、failure。
- edges：`depends_on`、`produced`、`used`、`verified`、`merged`、`failed`。
- caps：2,000 nodes、4,000 edges、64 dependency levels；bounded evidence/findings/cascade/responsible agents；deterministic digest；`truncated`/`depth_limited`。
- 不含 prompt text、tool args/results、file content、command text、URLs、secrets、raw summaries。

### Attribution

- 报告 **earliest unsupported claim**，不是最后一个失败点：
  - `cascade_upstream`：上游 failed/blocked task。
  - `missing_evidence`：上游 result 没有 commit/artifact hash。
  - `unsubstantiated_handoff`：Worker 没引用匹配的 upstream hash，也没读过 upstream artifact。
  - `stale_evidence`：check/verdict 覆盖旧 commit，之后没有覆盖最新 commit 的 evidence。
  - `false_consensus`：Worker project-task check + Verifier approval 之后 integration 失败，flag 两个 agent。
  - fallback：`verifier_rejection`、`merge_conflict`、`integration_failure`、`task_failure`。
- cascade 只报 root→target，不把 sibling failure 都算进去。
- 只做 advisory：不 retry/cancel/merge/reassign/block/approval/budget/capacity/plan change；无 model/provider call。

### 持久化 / 界面

- `session.diagnosis` 只读；`session.diagnosis.record` 显式记录 bounded ledger snapshot；imported read-only archive 拒绝 recording；`session.attributions` 读 ledger。
- `vp diagnose <session> [--task] [--limit] [--graph] [--record] [--history]`。
- Swift：`DiagnosisModels.swift`、Stage `FailureDiagnosisBadge`、Efficiency `FailureDiagnosisSection`、CoreClient/AppModel。
- Worker `agent.finished` 现在带 bounded `changed_paths`，用于连接 commit/path，不读取 repository content。
- typed Q3 errors：`DIAGNOSIS_SESSION_NOT_FOUND`、`DIAGNOSIS_INVALID_WINDOW`、`DIAGNOSIS_RECORD_INVALID`。

### 限制

- Event window 默认 20,000 / max 50,000；更老 evidence 被省略并标 `truncated`。
- Test evidence 只覆盖 `run_project_task` / `test_cache.stored` metadata；raw `shell` test run 不解析（args/output 是 content）。
- `false_consensus` 是 evidence linkage，不是 semantic proof。
- Stale detection 需要 distinct commits；raw test run 不与 commit 关联。
- Historical identity 不从当前 assignment 推断。
- Ledger 是 event-only（无 projection table）；recording 显式。
- 无 cross-session/cross-project attribution、retention sweep、GUI graph editor、automatic remediation。

---

## 2026-11-13 Project-scoped identities S5: identity memory and bounded briefs

S5 已实现并合入 `91b40dd`，ADR-0209。Rust **3,784 passed / 0 failed / 6 ignored**（一次无关 `vp-remote` cancellation flake，isolated/重跑通过），Swift **509 passed**（377 app + 132 helper），clippy/swiftformat/xcodebuild 通过。

### Memory model

- 新增 `agent_memories` + `agent_memory_events`，与 legacy session/project memory 分离。
- Scope：`agent`（exact identity）、`department`（case-insensitive department label）、`project`；跨 project/department agent read/write fail closed with stable typed codes。
- Agent memory 从 identity 派生 department/component，caller 不能 mislabel；retired identity 的 content edit 只读，但 supersede/expire/forget 仍可用。
- Evidence：最多 8 个 bounded pointers（`task|session|commit|artifact|event`）、source taxonomy；`task_result`/`verifier`/`integration` 必须有 evidence；deterministic SHA-256 content hash。
- Lifecycle：optimistic update、atomic supersede with `superseded_by`、soft forget（stale/forgotten）、prune only after leaving active、bounded TTL/verification/sweep、imported rows permanently read-only。
- 事件：`.created`、`.updated`、`.superseded`、`.expired`、`.deleted`（soft|prune）；replay/repair/bundle/manifest db-rebuild。

### Bounded brief / cache

- `agent/memory` 从 `agent_memories` 生成 deterministic ranking：scope priority（agent 3.0 / department 2.0 / project 1.0）、pinned、verified、30-day recency，再按 updated-at/content-hash/id tie-break。
- Byte cap 5,600（6 KiB section cap 内），whole-item selection，不 split；空则省略；imported/stale/superseded/expired 排除。
- Tail-only：memory-only change 只移动 tail/volatile hash，不动 core/project/identity/stable-prefix/cache epoch；warm 不带 memory。
- `context.prompt_prefix`/`session.instructions` 只记录 counts、brief chars/hash、scope counts、content hashes，不含 content。

### 界面

- RPC：`agent.memory.list/get/remember/update/supersede/forget/verify/sweep/replay`。
- CLI：`vp agent-memory`、`agent-memory-remember`、`agent-memory-supersede`、`agent-memory-forget`、`agent-memory-sweep`。
- Tools：`remember`/`recall` 增加 optional `scope`；省略仍走 legacy project-memory；显式 `project` 是独立 org memory store，不静默切换；typed `MEMORY_*` errors。
- Swift：Manage Dash 只读 identity-memory card（scope/status/evidence/imported markers）+ decode tests。

### 限制

- Same-host SQLite only；无 cross-host/cross-project federation。
- Identity memory 无 embeddings/ANN lane，无 model calls。
- 无 S5 rehome for imported memory；无 automatic background sweep/retention policy。
- Brief 是 bounded best-effort ranking，不是 complete recall。
- Legacy project-memory tables/tools 不变；explicit `scope=project` 与 legacy default 是不同 store。
- 无 mutation UI、org chart、hiring/retirement、team templates（S6–S8）。

---

## 2026-11-13 Project-scoped identities S4: Worker workspaces and two-level integration

S4 已实现并合入 `349b9bb`，ADR-0208。Rust **3,751 passed / 0 failed / 6 ignored**（一次 `vp-remote` cancellation timing flake，单独与全量重跑均通过），Swift **508 passed**（376 app + 132 helper），clippy/swiftformat/xcodebuild 通过。

### Workspaces / leases

- 新增 `agent_workspaces`、`session_worker_workspaces`、`agent_workspace_events`。
- 一个 active workspace per `(project, identity, component)`；一个 live component lease per `(project, component)`，partial unique index + transactional `WORKSPACE_BUSY`。
- 一个 binding per `(session, identity)`，后续 run 可 reactivate。
- 确定性分支：`verlinpark/components/<component>--<identity>`、`verlinpark/sessions/<session>/worker-<identity>`；component checkout 在 land 时 lazily 创建。
- worktree 在 `<data>/workspaces/...`；lease 在 session end/startup reconciliation/30s sweep 释放。

### Two-level integration

- Assigned Worker 使用 session Worker worktree；Labour worktree 从 Worker workspace HEAD 拉出。
- Labour→Worker：确定性 `--no-ff`、write-scope path check、clean-worktree check、post-merge `git diff --check`、失败 exact `reset --hard` rollback。
- Worker→session：不变，仍走 Verifier → merge queue → deterministic Integrator；full-flow test 断言 exactly one queue entry、`merged`、no double enqueue。
- `workspace.land` 显式（`confirm=true` / `--yes`），要求 session quiescent 且 workspace commits 已全部被 session branch 接受；冲突/check 失败回滚 component branch。
- archive/retire 需要 release，不删除 branch/worktree/event evidence。
- Legacy/no active assignment 仍走原 task-worktree flow；busy component 在 agent run 中 fallback 到 legacy task worktree，不失败 plan。

### 界面 / 持久化

- 事件：`agent.workspace.created`、`.session_attached`、`.labour_merged`、`.landed`、`.archived`、`.retired`、`.lease_expired`、`.released`。
- RPC：`agent.workspace.list/get/ensure/land/archive/retire/replay`、`session.workspace`，以及 `workspace.*` aliases；`workspace.list` 保留 file-browser contract，仅在 agent-shape selectors 时走 S4。
- CLI：`vp workspaces`、`vp workspace`、`vp workspace-land`、`vp workspace-archive`。
- Swift：`AgentWorkspace`/`SessionWorkerWorkspace` models、Manage Dash workspace card、Stage inspector section、read-only client calls。
- replay/repair：`workspace.replay`；manifest rebuild；bundle import 作为 read-only `origin=imported` evidence。

### 限制

- Lease 是 same-host SQLite coordination，不是 cross-host/distributed lock。
- Workspace worktree storage 不被现有 worktree-retention sweeper 清理；archived evidence 需要显式 operator action。
- `land` 校验 accepted commits 和 diff cleanliness，但不重跑项目 test suite/integration command。
- Imported workspaces 只读，不能 attach/land/archive/retire/re-lease。
- Worker run 无法获得 busy component 时 fallback legacy task worktree；该 commit 到达 session branch，但在未来显式 integration 前不属于 component workspace。
- 没有 automatic land、hidden merge、force-push、cross-host workspace、S5–S8 或 gate weakening。

---

## 2026-11-13 Project-scoped identities S3: identity prompts and role contracts

S3 已实现并合入 `5cedc62`，ADR-0207。Rust **3,719 passed / 0 failed / 6 ignored**，Swift **506 passed**（374 app + 132 helper），clippy/swiftformat/xcodebuild 通过。

### Identity / memory sections

- `agent/identity`：ordinal 15，head section，≤8 KiB；只从 S2 active assignment + trusted identity metadata 生成（role、title、department/component、profile/model、generation、short charter、decision/review duties、implementation stance、delegation rule）；不包含 session goal/worktree/branch/task objective/memory/inbox/tool args/timestamps/secrets。
- `agent/memory`：ordinal 65，tail section，≤6 KiB；bounded lexical project-memory brief，标为 identity/department memory，不是 conversation/authorization；空则省略；变化只动 tail/volatile hash。
- Leader/Manager/Worker 有 active matching assignment 才有 identity；Labour/Verifier/Scout/legacy/layout v2 没有。
- Multi-identity selection 确定性：exact role → title → department → oldest assignment → identity-id tie-break。
- Materialization 仍是 content-addressed；generation/metadata 变化才移动 section/prefix/epoch；missing/corrupt 重建并发 `context.instruction.rebuilt`。

### Role / tool contracts

- Leader：project/portfolio owner；direction/plan/priorities/budget/final approval；no bulk implementation。
- Manager：department architect；cross-Worker interface contracts、Worker design/plan review、coordination；read-only，无 shell/writes/bulk code。
- Worker：technical lead；low-level design、decompose to Labour、interface/acceptance、review、integration；只写 design docs/scaffolding。
- Labour：implementation worker；code/tests/checks/commit；no delegation，no project identity。
- `delegate` 只暴露允许的子角色：Leader→Manager、Manager→Worker、Worker→Labour；Labour/Verifier/Scout 没有 delegate schema/policy entry；`parse_delegate` 和 dispatch policy 仍执行。
- 修复 pre-existing Manager bundle mismatch：Manager 保留 delegate/delegate_many/delegate_acp/scout/task_control，同时修剪 workspace writes/shell/process/browser/computer。

### Cache / telemetry

- `PromptSections` 携带 `PromptIdentityMarker`（identity id/generation/section hash）；`PromptSectionHashes` 增加 `identity_hash`/`identity_id`/`identity_generation`/`identity_sections`；`CacheEpochIdentity` additive serde-default；canonical material 仅在 present 时 append，pre-S3 epoch hash 保持有效。
- 新 `CacheEpochChangeReason::Identity`、`CacheMissReason::IdentityChanged`；identity generation/profile/component/title/model 变化移动 epoch，memory-only 不移动。
- `context.prompt_prefix` 记录 identity id/generation/hash/section metadata、section count、memory-presence flag，无 prompt text。
- `session.instructions`/`session.cache`/`context.cache`/`vp instructions`/Swift inspector 只显示 metadata。

### 限制

- S4–S8 未实现：没有 Worker component workspace/branch、identity-memory table、hiring/retirement、org chart、team templates。
- run-to-identity selection 是确定性的，但还没持久化为显式 binding；S4 负责 workspace-backed binding。
- `agent/memory` 是 bounded best-effort project memory，不是 durable per-identity memory。
- Layout v2 和 external ACP transports 不接收 native identity section。
- 有意改 prompt-generator wording 会在同一 generation 下移动 identity bytes；generation counter 才是 semantic identity-change signal。
- 没有 distributed lease、cross-host scheduling 或 hidden model routing。

---

## 2026-11-13 Project-scoped identities S2: assignments, leases, inbox

S2 已实现并合入 `fa25081`，ADR-0206。Rust **3,634 passed / 0 failed / 6 ignored**，Swift **506 passed**（374 app + 132 helper），clippy/swiftformat/xcodebuild 通过。

### Assignment + identity lease

- `session_agent_assignments`：PK `(session_id, identity_id)`，partial unique index 保证一个 identity 只有一个 active session assignment。
- `session.assign` 要求 identity policy enabled、同 project、role `leader|manager|worker`、local non-retired、无其他 live lease；同 session/identity 幂等；其他 live session 返回 `ASSIGNMENT_CONFLICT`。
- lease 默认 600s（60–86400s），internal token 从不出现在 RPC/events/bundles/CLI/UI；`session.assignment.renew` heartbeat + token rotation；expired renewal typed fail。
- `session.release` 只允许 owning session；重复 release no-op；startup reconciliation + 30s sweep 释放 expired leases，发 bounded `agent.assignment.expired`；active identity 永不静默重分配。
- imported/landed sessions 拒绝新 assignment。

### Agent inbox

- `agent_inbox` project-scoped，仅 durable Leader/Manager/Worker。
- sender/recipient 必须同 project、非 retired；无 sender 使用稳定 `operator` label。
- payload 是 JSON object ≤16 KiB，任意深度拒绝 credential-like key。
- TTL 60s–30d；read/ack 幂等；lazy/sweep expiry；list unread-first、clamp 500。
- Labour/Verifier/Scout 不能创建 identity，也不能作为 inbox participant。

### Wake

- `session.assign` / `agent.inbox.send` 支持 `wake_session`。
- 只有 idle/failed/cancelled session 会创建正常 deferred continuation，带 bounded `[inbox]` summary。
- wake 不阻塞、不创建 agent row/slot、不调用 provider；duplicate assignment wake 通过 `session_operations` replay 同一 continuation。
- busy/imported/landed/missing session 跳过 wake，inbox 保持 unread。

### 持久化 / 界面

- project-scoped `agent_coordination_events`：assignment created/renewed/released/expired、inbox message/read/done/expired。
- `agent.coordination.replay` 默认只读；`repair=true` 重建 projection，不 append event；manifest rebuild + bundle export/import 幂等保留 assignments/inbox/events。
- RPC：`session.assignments/assign/assignment.renew/release`、`agent.inbox.list/send/read/ack`、`agent.coordination.replay`。
- CLI：`vp assignments/assign/assignment-renew/release/inbox/inbox-send/inbox-read/inbox-ack/coordination-replay`。
- Swift：read-only `AgentAssignment`/inbox/wake models、CoreClient loaders、Manage Dash `CoordinationCard`。

### 限制

- Lease 是 same-host SQLite coordination，不是 distributed lock / cross-host fencing。
- v1 一个 identity 只能有一个 active session；`queued` 保留未用。
- 没有 workspaces、identity prompts、identity memory、hire/retire workflow、org chart、team templates。
- Wake best-effort/cooperative；可能保持 pending 或被取消，不保证 run。
- Imported assignments 是 archive evidence，按 stored timestamp 过期，不授予 local authority。
- Payload guard 只拒绝明显 credential key name，不是 secret-content classifier。
- Swift card 只读；assign/release/send/ack 仍走显式 RPC/CLI。

---

## 2026-11-13 Project-scoped identities S1: schema, lifecycle, policy, migration

S1 已实现并合入 `9bf3df9`，ADR-0205。Rust **3,607 passed / 0 failed / 6 ignored**，Swift **503 passed**（371 app + 132 helper），clippy/swiftformat/xcodebuild 通过。

### Schema/migration

- `agent_identities`：project FK、role (`leader|manager|worker`)、department/component/title、profile/model、parent、status、generation、created/updated/retired、successor、bounded `policy_json`、origin。
- `agent_identity_events`：project-scoped append-only 事件流。
- `project_agent_identity_policies`：项目级 `AgentIdentityPolicy`，默认 disabled，caps 4 Managers/10 Workers，hire/retire approval flags 默认 true；manifest + db-rebuild。
- 现有 `agents` 仍是 session/run projection，additive `identity_id`；兼容 `agent_runs` view。旧 session 不生成 synthetic identity；Labour/Verifier/Scout 不能成为 identity。
- bundle 携带 identities/events；imported rows 为 `origin=imported`，拒绝 mutation，不 remap project id。

### Lifecycle

- `active ↔ paused`；`active|paused → retired` terminal；retired 不能 resume。
- role/department/component/title/profile/model 变化时 generation +1，identity id 不变；事件记录 changed_fields 与 old/new generation，不写 prompt/secret/free-form prose。
- 每个 project 只允许一个 live Leader（partial unique index + transactional check）；Manager→Leader、Worker→Manager，同 project only；successor 必须同 project、非 retired、非 self。
- retired 只接受 successor bookkeeping。

### Surfaces

- RPC：`agent.identities.list/get`、`agent.identity.create/update/pause/resume/retire`、`agent.identities.replay`、`project.agent_identity_policy.get/set`。
- CLI：`vp agents`、`vp agent-create/update/pause/resume/retire`、`vp agent-policy`、`vp agent-policy-set`；`vp agents <session>` 保留 legacy，`--session` 强制。
- Swift：只读 `AgentIdentity` models、`CoreClient.agentIdentities`、AppModel roster state、Manage Dash “Project identities” 卡片；无 hire/assign 操作。

### 限制（S1-only）

- 没有 session assignment、identity lease、inbox、Worker workspace、identity memory、identity prompt section、org-chart GUI；这些是 S2–S8。
- 没有 automatic hiring/firing/promotion/transfer；没有 cross-project sharing/rehome。
- Imported identity 只读，直到未来 explicit rehome。
- 没有 identity-scoped budget/performance ledger；`policy_json` 只是 bounded metadata。
- One-live-Leader 是 same-database SQLite，不是 cross-host consensus。
- identity `model` 是 metadata；role model routing 和所有 approval/sandbox/Verifier/Integrator gates 不变。

---

## 2026-11-12 Gap closure: source ANN, archives/media, Bitbucket, backup revocation, boot persistence, remote bootstrap

这一轮把剩余可在本地实现和验证的缺口一次补齐，并把无法在不引入外部协调服务/签名/硬件的前提下完成的项目明确列成非目标。计划与完整缺口清单见
[GAP_CLOSURE_PLAN.md](GAP_CLOSURE_PLAN.md)，决策见 ADR-0182–0187。基线 `9141680`，本轮 **+45,288 / -1,926 行，80 个文件**。

### I1 source retrieval v2

- `SourceRetrievalPolicy`：ANN 默认关闭、`ann_min_vectors`、`nprobe`、rerank、lexical expansion、term cap；SQLite + manifest + db-rebuild。
- 确定性 source IVF：bounded training（4,096 vectors / 8 MiB）、`nlist=ceil(sqrt(live))`、seeded k-means++、版本化 `VPSA` centroid blob、generation-fenced rebuild、增量 assignment（1,024/tick）。
- 查询按 cosine 选 centroid，探 `nprobe` 簇，候选再用 exact cosine 重打分；exact scan 始终是 fallback。fallback 原因含 `ann_disabled`、`below_min_vectors`、`not_built`、`model_mismatch`、`index_corrupt`、`generation_conflict` 等。
- rerank 固定权重 cosine 0.55 / lexical 0.25 / title 0.12 / freshness 0.08，缺失项归一化，确定性排序；hits 带组件分数，raw lane scores 保留。
- lexical expansion 默认关闭；从 top 3 hit 的 title/heading/body 抽词，第二次 OR FTS，只给新增 chunk 标 `expanded`；semantic/hybrid 一次 bounded batch，不额外 provider round trip。
- RPC/CLI/Swift Sources 状态卡与 rebuild；不序列化 vector/centroid/text。
- 限制：ANN 是本地派生状态；recall 只在 fixture 上对比 exact；搜索不自动建/修索引；expansion 仅 lexical。

### I2 safe artifact archives / media

- 仅 ZIP / tar / tar.gz（byte magic）。硬上限 64 MiB archive、2,000 entries、32 MiB/entry、128 MiB total、100:1 ratio。
- 拒绝 traversal、absolute、drive、NUL/control、symlink/hardlink/device/FIFO、重复 normalized path、加密 ZIP、malformed、bomb。
- 解压只写 `<data_dir>/archive-extracts/extract-<uuid>/`，canonical component join + `create_new`，成功/失败清理；选中条目转 content-addressed artifact（≤5 MiB）或有界 preview；`ArtifactProvenance` 记录来源/entry hash/extraction id。
- `media.info`：ffprobe bounded JSON、timeout、process-group kill、`-protocol_whitelist file`；缺失返回 `MEDIA_TOOL_UNAVAILABLE`；静图可显式 fallback `sips` metadata。
- `media.transcode`：显式 approval、ffmpeg、allowlist 格式、clamp duration/bytes、输出只进 artifact、stderr 有界且路径 redact。
- Agent tools、RPC/CLI/Swift ArchiveBrowser/Media card。
- 限制：单 artifact 5 MiB；ffprobe/ffmpeg 是有界但未 sandbox 的受信任二进制；不支持密码归档/7z/rar/xz/bzip2/zstd/裸 gzip/嵌套自动解压；崩溃遗留 scratch 无自动 sweeper。

### I3 Bitbucket Cloud / forge abstraction

- `ForgeProvider` 统一 GitHub/GitLab/Gitea/Forgejo/Bitbucket Cloud；选择顺序显式 provider → env → origin。
- Bitbucket Cloud 解析 HTTPS/SSH、`.git`、trailing slash、`ssh://`、userinfo；Server/Data Center 返回 `FORGE_SERVER_UNSUPPORTED`。
- 凭据仅 `BITBUCKET_TOKEN` 或 `BITBUCKET_USERNAME`+`BITBUCKET_APP_PASSWORD`，zeroize + Q3 redaction，不序列化/不写事件/日志。
- preflight `GET /2.0/repositories/...` 在 push 前；创建 `POST .../pullrequests`；必须返回可用 same-origin HTML link 或 numeric id，否则 `FORGE_RESPONSE_INVALID`。
- 30s/1 MiB 上限、same-origin redirect ≤3、HTTPS、无 cookie、POST 不自动重试；超时/5xx 明确提示 PR 可能已存在。
- CLI `vp pr --provider`、`vp forge status/check`；Settings/Stage provider-aware。
- 限制：仅 Bitbucket Cloud；无 OAuth/浏览器凭据流；preflight 只证明可读；创建不是 exactly-once；无 reviewer/draft/label/merge 自动化。

### I4 backup revocation / rekey / portable anchor

- keyring 增加 `revoked_at`；`backup-key-revoke` 幂等，撤销 active key 需 `--force` 并清空 active；签名拒绝 revoked key。
- verify/list/restore 对 revoked signer 返回 `BACKUP_KEY_REVOKED`，`--allow-revoked` 记录 warning + `snapshot.revoked_key_allowed` 审计。
- `backup-rekey` 只重签 v3 manifest/metadata，不重加密 blob；保留 repository id/generation/chain/entries/tombstones；验证 blob ciphertext 前后 SHA-256 不变；幂等/可恢复/有界；拒绝 v2/v1、unsigned、missing key、revoked active。
- `backup-anchor-export` 生成独立域 Ed25519 签名 anchor（无路径/秘密）；`backup-anchor-verify/import` 校验签名/revocation，strictly raise-only，`--require-newer`，0600 lock。
- CLI/daemon status/Swift Settings。
- 限制：本地 trust state，不是 CRL/transparency/attestation；旧签名 anchor 在从未更新过的主机上仍可能被重放；rekey 不重加密/不改 KDF/不追溯签名 unsigned history；anchor lock 是同主机文件锁。

### I5 boot persistence / retention / preemption polish

- 用户级 `vp daemon-agent install|uninstall|status`：`~/Library/LaunchAgents/com.verlinpark.daemon.plist`，`RunAtLoad`/`KeepAlive`/`ThrottleInterval`/`Umask 077`，日志在 data dir，绝对 binary path；无 sudo、无 shell string、无自动安装；install 需 `--yes`，拒绝 loaded job/live daemon/覆盖需 `--force`。
- `ProcessPolicy.restart_on_boot`（默认 false）+ max attempts/backoff；只重启 `running` 且原 identity 消失/复用的行；identity 模糊则 `blocked: identity_unverified`；新 nonce，env 只存 0600 sidecar；事件 `process.restarting/restarted/restart_blocked`；显式 `session.process.restart`。
- `GuiPolicy.timeline_retention_days` 默认 30（0 永久）；sweep/手动 prune 只删 `gui.action` 事件，按 cutoff/batch，重写 mirror，写 `gui.timeline_pruned` 审计；不影响其他事件。
- 并行只读工具各自持有 `PreemptToken::tool_child`；单 tool deadline 只中止该 tool，兄弟继续，run/operator preemption 仍中止整个 batch。
- test cache 增加 `extra_env`（仅名字）和 `extra_paths`（worktree 相对文件），参与 `external_scopes_hash`；缺失/不可读/越界/超大 fail closed；bounded 32 env / 64 paths / 8 KiB env value / 8 MiB file / 64 MiB total；manifest + db-rebuild；preview 不含值。
- 限制：LaunchAgent 用 fake launchctl/plutil 测试，未真实安装；boot restart 需要本版本的 0600 env sidecar，旧行 `restart_env_unavailable`；GUI retention 物理删事件，pruned session 的 mirror 有 seq gap；cache 外部 scope 仅显式，不跨主机。

### I6 remote bootstrap / test evidence

- `remote.bootstrap` 显式 `--confirm`，`host_state`，上传本地 helper 分块到 `<path>.part-<token>`（umask 077），校验 SHA-256/目标 arch/protocol/version，临时运行 `--describe`，原子 rename；只允许 SSH 用户 `$HOME` 内路径，绝不 sudo，覆盖需 `force`。
- `RemoteTestPolicy` 命名 check/lint/test 命令，bounded timeout/output；先解析远程 HEAD，拒绝 commit/queue-entry mismatch。
- `remote_test.completed` 与证据同事务，记录 host/commit/command/exit/duration/output ref/hash/bytes/truncation/timeout/digest + 环境 caveat；输出存 `remote-test-outputs/<sha256>.txt`，可 replay。
- 队列只增加 `remote_test_evidence_id/digest/status`，不改 verifier verdict/status/commit；本地 Verifier + 确定性 Integrator 仍强制。
- 限制：SSH host 受信任且未 sandbox；仅用户 home；不交叉编译/下载；远程测试只是补充证据；无跨主机缓存/分布式验证/merge fencing；输出暂无自动按龄 prune。

### 合并修复

- CLI clap parser 与测试 parse 栈在 I5 后超过 8 MiB：所有显式 test parse stack 与 `RUST_MIN_STACK` 提升到 32 MiB；生产 `vp` 已是 32 MiB 专用线程。
- CLI/daemon/protocol/store 测试尾部冲突按两侧完整内容重建；daemon 补齐 `MediaTranscodeParams` import；errors catalog 上限提升到 30,000 字符。
- test-cache prune 测试保留确定性 2100 cutoff，不依赖运行时钟。

### 验收

- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通过。
- `cargo test --workspace`：**2,938 passed / 0 failed / 6 ignored**。
- `swiftformat --lint`：0/108 文件需要格式化。
- `xcodegen generate` + `xcodebuild test`：**341 app + 132 helper = 473 passed / 0 failed**。
- `just bundle` 通过，`verlinpadd` 已打包。

### 仍未实现（明确非目标）

跨主机 scheduler/lease consensus/distributed merge·program fencing、默认全量 shell read/network confinement、默认自动冲突解决/隐藏 LLM Integrator、Sparkle 自动更新、原生 GUI helper sandbox、分布式 semantic memory/跨主机 source·test-cache 共享、自动创建 Manager/plan rewrite、provider exactly-once/mid-stream resume、跨主机审批队列/分布式 waiter fencing/取消、key escrow/KMS/HSM/远程 attestation/transparency log、Bitbucket Server/Data Center、远程测试环境复现。原因见 [GAP_CLOSURE_PLAN.md §0](GAP_CLOSURE_PLAN.md)。

## 2026-11-12 Long-run operations: approvals, test cache, preemption, fairness, signed backups

这一轮把多小时/多天 session 的操作成本和安全边界再收紧一层：审批注意力控制、
测试结果复用、精确抢占、可轮换签名备份、多路径预算公平。全部保持
deterministic Rust、事件先行，不绕过 approval / Seatbelt / path jail /
write scope / Verifier / merge / capacity / budget gate。计划与验收见
[LONG_RUN_OPERATIONS_HARDENING_PLAN.md](LONG_RUN_OPERATIONS_HARDENING_PLAN.md)，
决策见 ADR-0177–0181。基线 `c6dca15`，本轮 **+38,453 / -2,392 行，94 个文件**。

### H1 approval / attention optimizer

- 项目 `ApprovalTemplate`：tool pattern、risk levels、path globs、
  action allow/deny/escalate、expiry、max uses；SQLite + manifest + db-rebuild。
- 严格优先级：explicit deny > template deny > exact `ApprovalGrant` >
  template allow/escalate > risk policy；unknown risk/tool/path fail closed。
- Allow 模板永不覆盖 Destructive、HostState、`remote_*`、MCP execution、
  sensitive GUI 或未知风险；deny 永远优先；每次匹配写
  `approval.template.matched` 审计。
- 相同 pending approval 按 session+agent+tool+canonical input+risk 合并为
  一行，waiter 计数；一次决策释放所有当前 waiter；dedup 不产生自动批准。
- `AttentionPolicy`：pending 排序（risk → blocked criticality → age → id）、
  stale 过期（expired/deny，绝不 approve）、每 session 上限、通知合并窗口。
- `approval.batch.resolve` 只接受显式 per-id 决策；空/重复/>100 拒绝；
  逐项报告 `APPROVAL_NOT_FOUND` / `APPROVAL_NOT_PENDING`。
- RPC/CLI/Manage Dash 多选、模板创建、policy 编辑器、审计事件。
- 限制：tool path 上有界同步 SQLite 读取；模板只匹配 tool/path 不匹配 shell
  命令文本；模板/策略审计是项目配置，不进 session bundle；无跨主机审批队列/
  分布式 waiter fencing/模型生成规则。

### H2 test-result cache / impact map

- `TestCachePolicy`：enabled（显式 tool run 默认 true，Integrator 默认 false）、
  max entries/retention/output bound、lint reuse、failed TTL、include_integration。
- 版本化 key：kind + command + argv + cwd + normalized env + profile hash +
  tool/runtime version + input hash + dependency closure + impact generation；
  输入 hash 有界，超限/unreadable fail closed。
- `test_results` 行 + 输出走 spilled-output store；failed 结果短 TTL 且绝不
  报成 pass。
- `run_project_task` 支持 `cache=auto|bypass|refresh`，命中返回 `cache_hit`、
  `cached_at`、`inputs_hash`、`impact_generation` 和“未运行命令”说明。
- `affected_tests` 支持 `mode=lexical|impact`；impact map 来源
  profile/lexical/lsp/history，带 confidence，最多 32 targets，不执行测试；
  LSP 只用已运行 server，不 spawn。
- RPC/CLI/Swift Tests panel、统计/prune/clear、replay/bundle 元数据。
- 限制：外部网络/时钟/随机/服务/工作区外文件/固定子集外 env 不参与 key；
  hash 有界（30k files / 512 MiB / 8 MiB per file）；输出正文是 operational
  state；impact map 是启发式，不声称覆盖率/完整性；单项目单 daemon。

### H3 precise preemption / deadlines

- `PreemptToken` / `RunDeadline`，触发：wall-clock 预算耗尽、显式
  `session.preempt`、可选 per-tool deadline；不是隐藏 scheduler。
- 阶段：provider、tool、queue（admission/write lease/approval wait）。
- Typed `PREEMPTED` / `DEADLINE_EXCEEDED`，带 reason、phase、elapsed、
  partial usage、`side_effects_unknown`。
- Provider 适配器在 chunk 间 abort HTTP/SSE；不重试/不退避穿过 preemption；
  不 resume/replay partial turn；partial output 标 partial，usage 缺失时估算并
  标记。
- Tool：shell 进程组 SIGTERM → bounded kill escalation → SIGKILL；HTTP abort；
  browser/computer cancel RPC + release GUI lease；LSP best-effort
  `$/cancelRequest`；MCP cancel 或 bounded abandon。
- 安全边界 checkpoint；Worker/Labour task worktree snapshot 到 daemon ref，
  不移动 branch；preempted work 不进 merge queue。
- `PreemptionPolicy` 持久化；RPC/CLI/Swift Stage banner/Manage Dash、metrics。
- 限制：单 daemon signal，不是分布式取消/fencing；无 exactly-once external
  effects、无 unknown side-effect rollback、无 mid-stream resume；parallel
  read-only batch 只看 run token 不看 per-tool deadline。

### H4 multi-path budget fairness

- `CriticalPathPolicy` additive：mode single|multi（默认 single）、max_paths
  2–16、department_min_ratio、observed_weight_ratio、starvation_after_secs。
- 有界 root-to-leaf 路径枚举（4,096 enumerated / 16 selected）；声明权重或
  priority，可混 observed usage tokens（clamp 2× declared）。
- `protected = min(remaining, sum(selected weights) + ceil(remaining ×
  reserve_ratio))`；部门 floors 先分配，剩余 water-filling，capped path 释放
  余量；hard budget/min_task_budget/throttle/pre-flight clamp 不变。
- Admission：critical union → path deficit → priority + starvation credit →
  enqueue time → task id；每满 starvation 窗口 +5 priority，最高 +100。
- Preview 返回 path table/floors/allocations/deferred order；RPC/CLI/Swift。
- 限制：单 daemon/单项目；枚举截断不是全局最重 K 条证明；observed 只混
  token 不混价格；aging 是优先级信用不是硬保证；top-K 之外不保护。

### H5 signed backups / key rotation / anti-rollback

- v3 仅在显式签名时创建；Argon2id + ChaCha20-Poly1305 加密不变；Ed25519 签
  `repository.json` 元数据和每个 snapshot manifest；v2 仍可读且明确
  `signed=false / authenticity="unsigned"`，v1 ZIP 仍 unauthenticated。
- keyring 0600 存 key ids/public keys/secret references/active key；私钥只来自
  0600 文件或 env，zeroize/redact，不进 SQLite/事件/日志/错误。
- 轮换保留旧公钥验证旧 snapshot；仓库下次 signed backup/prune 采用新 key。
- `backup-verify` 校验签名/entries/tombstones/chain/generation，无需 restore；
  本地 0600 anchor 记录 highest/last-verified；旧 generation 返回
  `BACKUP_ROLLBACK_DETECTED`，`--allow-rollback` 只降 last-verified，不降
  high-water mark；restore 跨 data-dir swap 保留 anchor。
- CLI `vp backup --sign`、`backup-verify`、`backup-key-*`、`backup-anchor`；
  daemon `backup.status` 只暴露公开状态；Swift Settings 完整性卡片。
- 限制：本地 anchor 不防同用户/admin/root 篡改，不是远程证明/KMS/escrow；
  新主机无更新 anchor 时可能接受旧仓库；丢 keyring 会 fail closed；轮换不追溯
  重签旧 snapshot；v3 backup/prune 必须有签名材料。

### 合并修复

- H1+H2 合并后递归四层 delegation 超过默认 2 MiB 栈：daemon runtime 显式
  16 MiB worker stack，`.cargo/config.toml` 设 `RUST_MIN_STACK=16 MiB`，
  CLI 解析/dispatch 移到 32 MiB 专用线程（clap parser + command future 增长）。
- H3 的 provider/tool cancellation 与 H1 审批、H2 测试缓存组合后全量测试通过，
  未放宽任何 gate。

### 验收

- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通过。
- `cargo test --workspace`：**2,584 passed / 0 failed / 6 ignored**。
- `swiftformat --lint`：0/101 文件需要格式化。
- `xcodegen generate` + `xcodebuild test`：**312 app + 132 helper = 444 passed / 0 failed**。
- `just bundle` 通过，`verlinpadd` 已打包。

## 2026-11-12 Scaling, process supervision, semantic sources, remote integration, and budget governance

这一轮补齐五个长任务 runtime 缺口，全部保持 deterministic Rust、事件先行，
不绕过 approval / Seatbelt / path jail / write scope / Verifier / merge /
capacity / budget gate。计划与验收见
[SCALING_PROCESS_SOURCE_REMOTE_BUDGET_PLAN.md](SCALING_PROCESS_SOURCE_REMOTE_BUDGET_PLAN.md)，
决策见 ADR-0172–0176。基线 `9d8cdad`，本轮 **+36,951 / -1,098 行，81 个文件**。

### F1 deterministic org scaling

- 项目级 `ScalingPolicy`：enabled（默认 false）、Worker/Labour min/max、
  ready threshold、critical delay、scale-down idle、cooldown、max step、
  budget headroom；SQLite + manifest + `db-rebuild`，带归一化/边界校验。
- `scaling.rs` 纯控制器根据 plan revision、task 状态/依赖/优先级/scope、
  active slots、global capacity、budget headroom、上次决策时间做确定性判断：
  Hold / ExpandWorkers / ExpandLabour / ScaleDownLabour / ScaleDownWorkers。
- 扩缩容规则：只在有 ready work、slot 饱和、阈值满足、cooldown 已过、
  `max_step` 内、global capacity 可用、budget headroom 足够时扩张；缩容先
  Labour 后 Workers，必须有 idle 窗口，绝不删除 running agent，不低于 plan
  demand 或 policy minimum。
- Manager 始终由 plan 拥有；控制器只写 `manager_recommended` 证据，不创建/
  重排 Manager、不改写 plan。
- `ScalingSlots` 与 `SessionBudget` 共用同一 mutex，target 变更不能与 slot
  acquisition 竞争；legacy `auto_expand_workers` 在 managed 模式下让位。
- 事件 `scaling.decision` + `scaling_decisions` 投影，replay/repair/bundle/
  `db-rebuild` 覆盖；同一 revision/policy/tick 幂等。
- RPC `scaling.policy.get/set`、`scaling.preview`、`scaling.status`；
  CLI `vp scaling`、`scaling-preview`、`scaling-policy*`；Manage Dash/Stage。
- 限制：target 是 daemon 进程内存；tick 粒度；demand 是确定性估算；global
  capacity 只观察不预留；不跨主机、不自动扩 Manager、不按模型 sizing。

### F2 durable process supervisor

- `supervised_processes`：session/worktree、argv/command/cwd、env/command hash、
  state、pid/pgid、nonce、start/heartbeat/finish、exit/signal、output
  path/size/rotation、owner instance、retention、idle TTL、policy caps。
- 复用现有 Seatbelt 写沙箱、HOME/read jail、network policy、env allowlist；
  子进程独立 process group、detached stdio、`kill_on_drop(false)`、私有
  append-only 日志（有界 byte/line 轮转）。
- 重启重连必须同时满足：PID 存活、`ps` start time 精确匹配、per-spawn nonce
  匹配、command hash 匹配；缺一项为 `unknown`，PID 复用/已死为 `lost`；
  imported session 不 adopt；不自动重启任何命令。
- Stop：对 process group 发 SIGTERM，有界等待后 SIGKILL；unverified/unknown
  行绝不发送信号；idle sweep 先重新验证身份，且受 project policy 和 daemon
 开关约束。
- 事件 `process.starting/started/adopted/exited/lost/unknown/stopped/pruned`；
  replay/repair/bundle/db-rebuild 重建生命周期；输出正文不进入事件/bundle。
- `ProcessPolicy` 持久化；RPC `session.processes/logs/stop`、
  `process.policy.get/set`；CLI `vp processes`、`process-logs`（含 bounded
  `--follow`）、`process-stop`、`process-policy*`；Swift Preview/Stage。
- 限制：同主机单 daemon；不是主机重启持久化；只对当前 daemon spawn 的子进程
  可观察 exit；旋转在并发写下有少量竞态；stdin detached；unknown 行 fail closed。

### F3 semantic project-source index

- 可选 `SourceEmbeddingPolicy`：enabled（默认 false）、endpoint_env、
  api_key_env、model、dimensions、batch_size、max_chunks_per_source、
  retention_days、timeout；secret 只存环境变量名；SQLite + manifest +
  `db-rebuild`。
- `source_embedding_state`、`source_embeddings`、`source_embedding_jobs`、
  `source_embedding_usage`：向量按 source snapshot generation 隔离，旧向量
  标 stale，每源 chunk 上限有界。
- Refresh/reindex 推进 generation、标记旧向量、排队有界 job；旧 generation 的
  迟到响应被丢弃。Job 生命周期 pending→running→done/failed/dead，持久化
  chunk 进度、指数退避、5 次 dead-letter、900s running reclaim；配置失败不
  消耗重试。
- Daemon reconciler `VERLINPARK_SOURCE_EMBEDDING_SECS`（默认 45，0 关闭）。
- 检索：`search_sources` 支持 `mode: lexical|semantic|hybrid`（enabled 时默认
  hybrid）；hybrid 用确定性 RRF（K=10）；semantic 为 bounded exact cosine
  （≤512 current vectors），不声称 ANN。每 hit 带 `source`、`origins`、
  `confidence`、lexical/semantic score；结果带 `mode`、`requested_mode`、
  `candidates_scanned`、`semantic_unavailable`。lexical 模式保持原有 FTS/
  literal 排序。
- Citation 仍只为实际返回 chunk 生成 `[cN]`；向量不进入 tool/RPC/UI；成本
  单独核算为 project infrastructure，不计入 session token/USD。
- RPC `source.embedding.status/reindex/policy.*`；CLI `vp source-embedding*`、
  `source-search --mode`；Swift Sources status card 和 search-mode picker。
- 限制：exact scan、每源语义 chunk 上限、每次查询一次 embedding、无 rerank/
  query expansion、endpoint 是受信任 operator 配置、向量/job 不进入 bundle/
  replay。

### F4 remote worktree integration

- Helper 新增 `git_bundle_create/read/delete` 与可选 `git.bundle` capability：
  canonical-root scratch、0700、30 分钟 TTL、最多 4 个 active export；流式
  `git bundle create -`，边写边限 `max_bundle_bytes`（默认 256 MiB），失败/
  shutdown 清理 partial 和 ref。
- Chunked base64 + per-chunk/total SHA-256；支持 thin bundle `--not <base>`。
  Daemon 重新校验 chunk 元数据、解码长度、per-chunk hash、total hash、cap、
  本地文件大小、`git bundle verify` 和 advertised head。
- 只导入到 `refs/verlinpark/remote/<session>/<import_id>`，不碰 session
  branch/worktree；拒绝 malformed/tampered/thin-without-prereq/wrong-head/
  SHA mismatch。
- 导入 commit 走现有 isolated detached clone + `submit_verdict` Verifier；通过
  后进入同一个 persisted merge queue 和确定性 `--no-ff` Integrator，没有第二条
  merge 路径。Queue row 增加 `source`、`remote_host`、`remote_branch`、
  `bundle_sha256`、`imported_ref`、verifier verdict/summary、environment
  caveat。冲突/失败保留 imported ref 供 retry；成功后按 policy 清理 temp refs。
- `RemoteIntegrationPolicy`：enabled 默认 false、max_bundle_bytes、
  require_verifier 默认 true、allowed_hosts 精确匹配、keep_import_refs；
  SQLite + manifest + `db-rebuild`。启用需显式确认 + 至少一个 host；
  `remote.integrate` 需 operator confirmation 并记 host-state risk。
- RPC `remote.integrate`、`remote.integration.status/cleanup/policy.*`；
  CLI `vp remote-integrate`、`remote-integration*`；Manage Dash Git 卡片。
- 限制：operator-triggered，无自动跨主机调度；remote host 是受信任基础设施；
  本地验证不复制远程工具/环境/网络，caveat 写入事件/队列/状态/UI；远程测试
  不能替代本地 Verifier；无分布式 scheduler/fencing/remote daemon。

### F5 budget / critical-path governor

- `critical_path.rs`：plan DAG 上确定性最长剩余依赖链；权重取声明 token
  budget，否则 `max(priority,1) × 1000`，上限 100M；完成/skipped/cancelled
  移除，failed/blocked/interrupted/queued/running/pending 保留；tie 按更小
  task-id 序列；cycle/重复 id/未知依赖/>100 nodes/>1000 edges fail closed。
- `CriticalPathPolicy`：enabled 默认 false、reserve_ratio 0–1（默认 0.25）、
  throttle_at_ratio、critical_boost、min_task_budget；SQLite + manifest +
  `db-rebuild`。
- `protected = min(remaining, path_weight + ceil(remaining × reserve_ratio))`；
  `free = remaining - protected`。压力下 critical 优先；非关键超过 `free` 返回
  `BUDGET_RESERVED`，throttle 区返回 `BUDGET_THROTTLED`，低于 `min_task_budget`
  返回 `BUDGET_EXHAUSTED`；critical 可绕过 reserve 但不绕过 hard budget。
- Provider pre-flight 对非关键任务把 output clamp 到 `remaining - protected -
  input`；低于 64 token 返回 task-scoped、非 abortive budget stop。
- 事件 `budget.governor.decision`（admission + provider-deferral），bounded
  100 条；`governor.preview` 无 provider call；RPC
  `session.budget.governor`、`governor.preview`、`critical_path.policy.get/set`；
  CLI `vp governor`、`critical-path`、`governor-preview`、`governor-policy*`；
  Swift Efficiency/Stage。
- 限制：单 daemon/单项目 admission；一条最重链，不是多路径公平分配；权重不是
  实际消耗；running critical task 到下次评估前保持满权重；preview 不含
  scheduler 的 live `next_attempt_at`；不是跨主机经济控制器，不改 model routing。

### 验收

- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通过。
- `cargo test --workspace`：**2,261 passed / 0 failed / 6 ignored**。
- `swiftformat --lint`：0/94 文件需要格式化。
- `xcodegen generate` + `xcodebuild test`：**284 app + 132 helper = 416 passed / 0 failed**。
- `just bundle` 通过，`verlinpadd` 已打包。
- 合并时修复了 3 个真实的 RFC3339 字符串排序问题（context checkpoint 列表、
  global GUI action timeline、message 列表），改为 `julianday(created_at)` +
  确定性 tie-breaker，而不是放宽测试。

## 2026-11-11 Quality round: cache-first prompt, GUI session, tool errors, LSP intelligence

这一轮针对缓存审计和重型工具审查发现的具体问题，交付 Q1–Q4 四条线；
全部保持 deterministic Rust、事件先行，不绕过 approval / Seatbelt / path jail /
write scope / Verifier / merge / capacity / budget gate。计划与验收清单见
[QUALITY_CACHE_GUI_TOOLING_PLAN.md](QUALITY_CACHE_GUI_TOOLING_PLAN.md)，
决策见 ADR-0168–0171。基线 `8e6f7e1`，本轮 **+32,633 / -1,901 行，64 个文件**。

### Q1 cache-first prompt architecture

- Prompt 拆成 `core`（role charter、security/output contract、稳定 convention）、
  `project`（source brief + skill catalog）、`volatile`（run context、objective、
  memory brief）三段；保留合并 `system` 兼容，同时把分段边界传给 provider。
- `context.prompt_prefix` v2 与 cache 事件携带 `core_hash`、`project_hash`、
  `tools_hash`、`volatile_hash`、`stable_system_hash`、`prefix_hash`；memory
  变化只移动 volatile，source/skill 变化只移动 project。
- Anthropic：顶层 automatic caching + tools/core/project 显式 breakpoints，
  最多 4 槽，automatic 与 tail 互斥；默认 5m，显式 `ttl: "1h"`；1h 被 provider
  拒绝时返回 actionable error，不静默降级。
- OpenAI-compatible：stable core/project system messages 在前，volatile 在后，
  tool 定义稳定排序；只依赖 provider 自动 prefix caching，不伪造 Anthropic
  标记，streaming/usage 行为不变。
- 项目 `CachePolicy`：`enabled`、`ttl`、`automatic_caching`、`warm_on_resume`
  （默认 false）、`compact_aware`（默认 true）、per-role TTL；SQLite + manifest +
  `db-rebuild` 持久化。
- `session.cache.warm` / `vp cache warm`（别名 `cache-warm`）只 warm
  core/project/tools，记录自己的 usage/cost，绝不自动触发；journaled resume
  仅在该策略显式开启时增加一次 warm call。
- compaction 记录 before/after generation、reset reason、invalidation tokens、
  估算丢失的 cache-read USD；不因缓存而延迟 compaction。
- 每 call 记录 cache read/write、ratios、breakpoints、TTL、first-token latency、
  component hashes、estimated savings、miss reason（`first_call`、
  `prefix_changed`、`tools_changed`、`project_changed`、
  `ttl_or_provider_miss`、`compaction_reset`、`unknown`）。
- `session.cache` 增加 savings、bounded 20 条 recent calls、miss/TTL/breakpoint
  buckets、per-role savings、p50/p95 first-token latency、compaction 失效统计；
  `session.cache.plan` 无 provider call 预览每角色计划；`session.cache.audit`
  检查 breakpoint 上限、只写不读、低命中、churn、缺失 hash、1h 无读、
  trailing warm、compaction reset、policy disabled、plan mismatch。
- RPC `session.cache.warm/plan/audit`、`project.cache_policy.get/set`；
  CLI `cache-warm/cache-plan/cache-audit/cache-policy/cache-policy-set`；
  Swift Efficiency/Stage 显示 savings、TTL、breakpoints、last miss、recent calls。
- 限制：不推断 provider TTL；OpenAI-compatible 报告 `cache_breakpoints=0`；
  cache 读取仍然计费，savings 使用用户配置价格且可能为负；不保证命中。

### Q2 GUI session layer

- `browser` 与 native `computer` 统一使用一个逻辑 `gui` SQLite lease；旧
  `browser`/`computer` 行仍可读，会阻塞新 GUI 工作直到过期/人工释放，daemon
  启动时以 `computer.lease.expired` 审计事件退役。
- lease generation 持久化在 `store_meta` + lease row，跨 daemon restart 单调；
  默认 grace 45s（0–600），1s sweeper 在 grace 到期后释放 lease，但 helper
  保持自己的 warm idle 窗口，下一次 action 再 acquire。
- `close`、session cleanup、`session.run.cancel_requested` 立即释放。
- 有界 FIFO：最多 64 waiters，默认等待 15s；超时返回 typed `GUI_BUSY`，带
  holder session/agent/surface/expiry、`retry_after_ms`、`waited_ms`、
  `wait_ms`、queue position；不做无限隐藏等待。
- Snapshot generation：helper snapshot 返回 `snapshot_generation`，ref 格式
  `ax-<8 hex generation>-<16 hex hash>`；旧 generation 或不在最新 snapshot 集合
  的 ref 返回 typed `STALE_REF`（当前 generation、ref generation、hint、
  `auto_retry: false`）；click/type/key/scroll/drag 绝不自动重试。
- AX observer 驱动的 `wait`，带 interval polling fallback 和有界 deadline；
  `computer displays` 与 screenshot `display_id`/`display_index` 支持多显示器。
- 敏感目标策略：System Settings、SecurityAgent、Keychain、Passwords、主流
  password managers 默认 deny，可 opt-in require_approval；静态 permission
  assessment + helper-side target resolution 双层执行；full-screen screenshot
  归类 HostState。
- 有界 `gui.action` timeline：action、target app/window、generation、latency、
  result/error code、lease generation；不记录 typed text、AX value、page text
  或 screenshot bytes；敏感窗口标题省略。
- Computer/TCC `status` 缓存 30s（5–600），`refresh: true` 绕过；browser status
  不再 spawn helper。
- RPC `gui.status/timeline/policy.get/policy.set`；CLI `vp gui`、
  `vp gui-policy`、`vp gui-policy-set`、`vp computer --status --refresh`；
  Manage Dash GUI surface/policy 卡片、Stage GUI pill + popover/operator release。
- 限制：FIFO 与 lease 仍是单 daemon SQLite，不是跨进程/跨主机队列或分布式
  fencing；helper 仍不 sandbox、受 TCC 约束；preflight 与 input 之间屏幕变化
  仍可能使 coordinate click 落空；AX observer best-effort；敏感列表不穷尽；
  timeline 与 session event stream 共用保留策略。

### Q3 uniform tool errors and recipes

- 新增有界 `ToolFailure`：`{ code, message, retryable, hint, evidence?, tool?,
  action? }`；`ToolOutput::error_coded/error_failure/from_tool_error/
  mark_failure/normalize_failure`，legacy `ToolOutput::error` 保持可调用并映射
  `TOOL_FAILED`。
- 137 个稳定错误码，带 category、默认 hint、保守 retryability；覆盖
  file/write/edit/patch、git、shell、process、LSP、browser/computer、
  remote、tool_output、MCP、fetch。本次合入另补 `GUI_BUSY`、
  `GUI_LEASE_FAILED`、`SENSITIVE_TARGET`、`COMPUTER_RENDER_FAILED`、
  `BROWSER_RENDER_FAILED`。
- Structured failure 会剥离 command/stdout/stderr/content/header/credential
  字段，截断所有字段，并 redact bearer token、常见 token 形状、secret 赋值和
  URL userinfo；provider 文本使用稳定前缀 `error[CODE] …`。
- 23 个静态 `ToolRecipe`：批量读、符号导航、安全编辑、test/check、长输出
  分页、GUI 验证、remote、memory recall、Git 检查、artifact、diagnostics、
  sandbox denial、handoff、error recovery；按 role/profile 确定性过滤且可缓存。
- 只读 `tool_help` 返回 recipe、稳定错误码和 canonical examples；稳定
  recipe block 注入 system prompt；tool schema 不随 turn 改变。
- `tool.finished` additive 字段：`duration_ms`、`output_bytes`、`truncated`、
  `error_code`、`retryable`、`error_hint`、`approval_risk`、`approval_mode`、
  `approval_wait_ms`；`session.tool_activity` bounded 50/200 行、per-tool stats、
  error buckets；CLI `vp tool-activity`、`vp tool-codes`；Manage Dash
  ToolActivityCard/Sheet 与 Stage 入口。
- 限制：tool activity 是事件派生的 bounded window，不是持久 APM/时序库；
  未知 code 在客户端原样显示但 runtime structured 折叠为 `TOOL_FAILED`；
  retryability 只是静态提示，没有自动 tool retry 或隐藏 routing；redaction
  best-effort；recipes 是静态全局目录，不可按项目配置。

### Q4 LSP-first code intelligence

- 复用已有的 per-worktree/language persistent LSP server 生命周期：Seatbelt
  sandbox、initialize bound、idle reap、process-group cleanup、worktree teardown。
- `find_symbol` 使用 `workspace/symbol`，回退 scoped `documentSymbol`；
  `find_references` 使用 `textDocument/references` + definition；
  `code_diagnostics` 优先 LSP pull/push diagnostics，再回退 build；
  `repo_map`/`build_context` 可选 bounded LSP symbol enrichment。
- 支持 `definition`、`references`、`hover`、`documentSymbol`、
  `workspace/symbol`、pull diagnostics、push diagnostics、capabilities/status；
  UTF-16/UTF-8/UTF-32 position encoding 协商与转换。
- 每个结果携带 `source: "lsp" | "lexical" | "build"`、status、confidence、
  confidence_score、backend/server/method、fallback reason、install hint、
  attempts、range、kind；确定性去重/排序/截断。显式 `source=lsp` 是
  exact-or-error，不静默降级。
- 缺失 server 返回 structured `LSP_UNAVAILABLE`（搜索过的 program + install
  hint），不自动安装；timeout 发送 best-effort `$/cancelRequest`；crash 重启
  一次，连续失败进入有界指数 cooldown。
- `lsp.status` RPC、`vp lsp <project>` 与 Swift `LSP`/`Lexical`/`Build` badge。
- 限制：仅 stdio language server；不支持 rename/completion/formatting/code
  action/signature help；不保证 server 已完成 indexing；没有跨 restart 的
  diagnostic cache；language server 是受信任的用户安装程序，sandbox 限制
  写入而非全部读取/网络。

### 验收

- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通过。
- `cargo test --workspace`：**1,951 passed / 0 failed / 6 ignored**。
- `swiftformat --lint`：0/87 文件需要格式化。
- `xcodegen generate` + `xcodebuild test`：**250 app + 132 helper = 382 passed / 0 failed**。
- `just bundle` 通过，`verlinpadd` 已打包。
- 新增 ADR-0168（cache-first prompt）、ADR-0169（GUI session lease/snapshot
  generations）、ADR-0170（tool error contract/recipes）、ADR-0171
  （LSP-first code intelligence）。

## 2026-11-11 Long-task round 3: context checkpoints, ACP remote, IVF ANN, encrypted backups

这一轮补齐三个明确缺口并升级一个记忆模块：compaction 后的 active-context
checkpoint/restore、ACP Streamable HTTP/WebSocket、可选 IVF ANN 记忆索引、
Argon2id + ChaCha20-Poly1305 的加密增量备份。全部保持 deterministic Rust 调度、
事件先行、不绕过 approval / Seatbelt / path jail / write scope / Verifier /
merge / capacity / budget gate。计划与验收见
[CONTEXT_CHECKPOINT_ACP_ANN_BACKUP_PLAN.md](CONTEXT_CHECKPOINT_ACP_ANN_BACKUP_PLAN.md)，
决策见 ADR-0164–0167。

### D1 context checkpoints / restore

- 新 `context_checkpoints` 表 + `ContextCheckpoint` 协议类型；保存
  summary、through_message_id、message cursor、plan revision、provider/model、
  prompt prefix hash、worktree head、token before/after、structured plan state。
- 自动在每次成功 compaction 后创建 checkpoint；手动
  `session.context.checkpoint` 捕获当前 active boundary。
- `session.context.restore` 只恢复 context：追加一个新的
  `context.compacted` 边界 + `context.restored` 审计事件，不启动 run、不重置
  worktree、不删除/复制消息；原消息继续用于 search/audit/transcript。
- 幂等 restore；两次 restore 得到相同 active context，产生两个审计事件，
  不重复消息。
- 前置检查：session idle/failed/cancelled、非 imported、plan revision、
  provider/model、worktree clean/descendant、token/USD/time budget、
  through-message 存在、恢复后估算低于 hard limit；`force` 只绕过阈值警告。
- RPC：`session.context.checkpoints`、`checkpoint.detail`、`checkpoint`、
  `restore`、`checkpoint.delete`、`checkpoint.prune`、`policy/policy.set`；
  CLI `context-checkpoint*`；Stage/Efficiency context card 列表/预览/restore。
- 事件：`context.checkpointed`、`context.restored`、
  `context.checkpoint.deleted`；checkpoint 行事件先行、projection 后写，
  replay/repair/bundle/db-rebuild 覆盖。
- retention policy：enabled、max_checkpoints 1–100、max_age_days 0–365；
  手动 dry-run prune、daemon sweep，始终保护 latest active checkpoint。

### D2 ACP Streamable HTTP / WebSocket

- `AcpAgent` 增加 transport（stdio/streamable_http/websocket）、endpoint、
  auth_header_env、headers、connect_timeout_secs、allow_remote；stdio 默认与
  行为不变，旧行 additive decode。
- Streamable HTTP：initialize 200 + `Acp-Connection-Id`；其他请求 202；
  connection-scoped SSE + 每 session 一条 SSE；按 JSON-RPC id/header 路由；
  permission request/response、cancel、DELETE、cookie jar、显式 headers、
  env-backed Authorization、`Acp-Protocol-Version`。
- WebSocket：同一 endpoint upgrade、text frames、initialize first、binary
  ignored、ping/pong、bounded frames、clean close。
- 支持 explicit `session/load` resume；v1 不做自动 reconnect/in-flight
  replay，不隐藏重试。Malformed JSON/SSE/batch fails closed。
- Remote agent 是 trusted external service，不是本地 sandbox；必须显式
  `allow_remote`，remote delegation 分类 host-state/approval，unattended
  denied；不声称 worktree 写入隔离。auth value 不持久化/不返回/不进错误。
- 测试覆盖 HTTP/SSE、WebSocket、multi-session、permission、resume、cancel、
  timeout、malformed frames、no process spawn、stdio regression。

### D3 opt-in IVF ANN memory

- `MemoryEmbeddingPolicy` 增加 index=scan|ivf、ivf_nlist(4–1024)、
  ivf_nprobe(1..nlist)、ivf_min_vectors、ivf_rebuild_vectors；默认 scan。
- 新 `memory_embedding_index` / `memory_embedding_assignments`；确定性
  seeded k-means++、bounded 24 iterations、normalized cosine centroids、
  stable ties、versioned `VPIV` centroid encoding。
- `recall` probe nprobe nearest centroids，取 bounded assigned vectors，
  精确 cosine 后进入现有 RRF/lexical/task/scope/recency/status 权重；索引
  disabled/stale/corrupt/too-small 时显式 fallback exact scan。
- 增量 assignment、model/dimension/nlist 变更失效、growth-threshold rebuild、
  delete/prune cleanup、corrupt repair、并发 rebuild/write 均有测试。
- RPC `memory.embeddings.index.status/rebuild`；CLI/Swift health 显示 mode/
  generation/coverage/cluster/fallback，可手动 rebuild。
- 合成 fixture recall@10 ≥ 0.90；不声称通用 recall、HNSW/GPU/量化/分布式。

### D4 encrypted incremental backup repository

- 保留 v1 ZIP `vp backup --output` / `vp restore --input`；v1 仍显式不加密。
- 新 v2 repository：`--repository`、`--incremental`、
  `--passphrase-env`/`--passphrase-file`、`--plaintext`、`--no-compress`；
  `backup-list`、`backup-prune`。manifest + content-addressed blobs + parent
  chain + nonce table + tombstones。
- Argon2id（默认 64 MiB / 3 iterations / 1 lane，bounds 8–256 MiB、1–10、
  1–8）+ ChaCha20-Poly1305；blob/manifest/metadata 域分离子密钥，fresh nonce，
  AEAD chunk framing，HMAC 认证 metadata/tombstones，zstd 前后 hash 校验。
- passphrase 只从 env 或 0600 file，拒绝 group/other-readable；不出现于 argv/
  log/manifest/error；`zeroize` key material。
- restore 验证 chain/nonce/tombstone/每个 blob/hash/SQLite header 后原子替换；
  失败保留原 data dir；prune 保护 retained manifest 引用，支持 dry-run。
- 测试覆盖 v1 round-trip、encrypted repo、wrong passphrase、tamper、
  missing parent、dedup、prune、atomic restore、secret redaction。

### 验证与集成

- 合并顺序：D4 `081fecd` → D3 `1bbc78f` → D2 `7f8ff32` → D1 `a7d54fd`；
  计划 `b972436`。
- `git diff --stat b972436..HEAD`：**35,046 insertions / 1,661 deletions**。
- Rust：**1,654 passed，6 ignored**；Swift：**215 app + 116 helper**。
- `just lint`、`xcodebuild test`、`just bundle` 通过；bundle 包含 verlinpadd、
  browser helper、computer helper、remote agent。
- 仍然不要声称：context restore 是 run resume、compaction 无损、remote ACP
  sandbox、ANN 通用 recall、key escrow/rotation、跨主机 lease consensus。

---

## 2026-11-11 Long-task round 2: context economy, fencing, hybrid memory, benchmark

这一轮处理长任务的上下文成本、跨进程所有权、可选语义记忆和可度量基准。四条线
全部保持 deterministic Rust、事件先行、不绕过 approval / Seatbelt / path jail /
write scope / Verifier / merge / capacity / budget gate。计划与验收见
[CONTEXT_OWNERSHIP_MEMORY_BENCH_PLAN.md](CONTEXT_OWNERSHIP_MEMORY_BENCH_PLAN.md)，
决策见 ADR-0159–0163。

### C1 tool-output paging + compaction budget

- 新 `ToolOutputPolicy`（enabled、spill_threshold_bytes 16 KiB、preview_bytes
  4 KiB、max_total_bytes_per_turn 64 KiB、retention 7 天、max_entries 2000、
  可选 per-tool 阈值）；RPC `tool_output.policy.get/set`，CLI
  `vp tool-output-policy*`。
- 完整 tool output 写入 daemon data dir 的 `tool-outputs/<sha256>.txt`（原子
  写、0600、拒绝 symlink/non-regular），SQLite 只存 metadata；同内容共享 blob。
- 单个结果超过阈值或单 turn 聚合超预算时，确定性 spill：先强制 per-tool，再按
  largest-first/原始顺序；provider-facing 文本带
  `[output truncated: ... use read_tool_output handle=...]`，UTF-8 安全。
- 新只读工具 `read_tool_output`：`offset`/`limit`/`max_bytes`/`from_end`/
  字面量 `pattern`；handle 只对当前 session 有效；返回值带行号和 continuation
  hint。Leader/Manager/Verifier/Scout/Worker/Labour 可用。
- 事件 `tool.output_spilled` / `tool.output_truncated`；RPC
  `tool_output.status/list/prune/audit`，CLI `vp tool-outputs` /
  `tool-output-status` / `tool-output-prune` / `tool-output-audit`；prune
  保护未过期 active session 行，audit 检查缺失/大小/hash/孤儿 blob。
- compaction：新增 `compact_keep_tokens`（默认 15k）与
  `compact_prepare_ratio`（默认 0.6）；tail 同时满足 keep messages/tokens，
  只从 user/assistant 边界切。summary 带 deterministic
  `ContextStructuredState`（goal、plan revision、active task/acceptance/write
  scope、recent completed tasks），rolling trim fallback 仍保留。
- prepared summary 在阈值前生成，按 provider/model/prefix hash/plan
  revision/cut cursor 校验复用；失效则 `fallback_to_sync`。swap 仍在阈值处
  同步执行，不创建第二个 run，不绕过 budget；prepared summary 只存在于当前
  run 内存，不跨 restart/fork。
- `session.context` 与 `context.compaction` 增加 compaction count/latency/
  tokens before/after/background reuse/fallback；manage dash 与 Stage
  context 显示。tool output 是 operational state，不进 replay/bundle。

### C2 cross-process lease fencing / continuation ownership

- daemon 持久化 instance identity（`store_meta`），lease owner 由
  instance/pid/nonce 组成；`runtime_leases` 增加 owner_instance、lease_token、
  fencing_token、renewed_at、released_at；`runtime_lease_fences` 保存跨
  release/expiry 的 monotonic generation。
- acquire/renew/release/assert 使用 `BEGIN IMMEDIATE` 与条件更新；stale owner
  得到 typed `RuntimeLeaseError::{Busy,Lost,Internal}`，token 不进入 RPC/CLI/
  events/log。
- `RuntimeLeaseGuard` 携带 token/generation，heartbeat 失败会标记 lost；
  Integrator 在 `git merge` 前、后和 finalize 前 assert fence；stale 在触碰
  分支前中止，post-merge 丢失回滚到 pre-merge HEAD。
- `session_continuations` 增加 lease_owner/lease_token/lease_expires_at/
  delivery_attempt；claim 原子化，delivered/retry/failed ack 必须 owner+token+
  unexpired；过期 claim 可 reclaim，stale owner 不能写终态。reconciler 用
  `continuation-delivery:<id>` receipt 防止重复启动。
- RPC `runtime.leases.history`、`session.continuation.status/reclaim`；CLI
  `vp lease-history` / `continuation-status` / `continuation-reclaim`。限制：
  同一 SQLite data dir 的进程协调，不是跨主机共识；外部副作用不是 exactly-once。

### C3 optional hybrid memory

- `MemoryPolicy.embedding`（显式 opt-in）：endpoint/model/dimensions(1536)/
  batch_size/timeout/candidates/min_similarity/api_key_env；endpoint 校验
  scheme/host/no-userinfo/no-query/fragment，key 只存环境变量名。
- 派生表 `memory_embeddings` / `memory_embedding_jobs` /
  `memory_embedding_usage`；memory 写入/导入只入队，不因 embedding 失败而失败；
  reconciler 有 batch、5 次 attempt、指数 backoff、4xx 非重试、partial batch。
- 向量 `VPEM` 小端 f32 编码，校验维度/有限值/zero-norm；不通过任何 RPC/tool/UI
  返回原始向量。内容 hash 变化、model/dimension 变化会重建覆盖。
- `recall` 在有配置且健康时做 lexical FTS + cosine candidates，deterministic
  RRF 后叠加既有 task/scope/recency/status/pinned 权重；失败/禁用回退 lexical
  并报告 `semantic_unavailable`。`MemoryMatch` 增加 lexical_score/
  semantic_score/source 可选字段。
- RPC `memory.embeddings.status/rebuild/test`；CLI `memory-embeddings*`；
  Manage Dash memory health 显示 model/coverage/last error，可 probe/rebuild。
- 限制：SQLite 全量 vector scan，无 ANN/分布式索引；memory body/tags 会发送到
  显式配置的 endpoint；embedding 用量单独记账，不自动计入 session/task budget。

### C4 cost-per-solved-task benchmark

- 新 crate `vp-bench` + `vp-bench` binary + `vp bench` CLI：
  `list` / `run` / `report` / `compare`。
- 9 个 deterministic scenarios：baseline、plan/Worker、Scout、paging off/on、
  compaction off/on、worktree parallelism 1/4；有 deterministic acceptance，
  失败/Verifier 拒绝/merge 失败都算 unsolved，不伪造 solved。
- 指标：solved、acceptance、Verifier pass、merge、wall clock、input/output/
  cache tokens、USD cost、tool output bytes/spills、compactions、retries、
  human interventions；派生 cost_per_solved_task / tokens_per_solved_task。
- 报告 JSON/Markdown/CSV，包含 commit/host/provider/pricing/caveat；8 MiB 上限、
  原子写；`compare` 拒绝 fixture/acceptance/model/pricing/schema 不匹配，除非
  `--allow-mismatch`。真实 provider 需要三重显式开关，默认 fake provider。
- 限制：fake usage 是 request-size 模拟，不评价模型质量；单机顺序重复；不是
  universal ranking；不绕过任何 Verifier/merge/approval/sandbox gate。

### 验证与集成

- 合并顺序：C4 `b0adba1` → C2 `26256ed` → C3 `93a991a` → C1 `bef841a`；
  计划 `beaefae`。
- `git diff --stat a5f57c8..HEAD`：**38,436 insertions / 2,153 deletions**。
- Rust：**1,331 passed，6 ignored**；Swift：**195 app + 116 computer-helper**。
- `just lint`、`xcodebuild test`、`just bundle` 通过；bundle 包含 verlinpadd、
  browser helper、computer helper、remote agent。
- C1 的 paging 指标在 C4 的 bench 报告中现在可记录；C4 的 paging-on scenario
  不再标记 unavailable。
- 仍然不要声称：跨主机 consensus、provider-call exactly-once、完整无损
  compaction、ANN/分布式向量索引、embedding 自动计入 session 预算、单次 benchmark
  的普适排名。

---

## 2026-11-11 Long-task runtime R1-R4: durable journal, remote, programs, native computer

这一轮把长任务 runtime 的四个结构缺口做成可操作、可恢复、可审计的模块；全部
保持 deterministic Rust 调度、事件先行、不绕过 approval / Seatbelt /
write scope / Verifier / merge queue / capacity / budget gate。计划与验收记录
见 [LONG_TASK_RUNTIME_PLAN.md](LONG_TASK_RUNTIME_PLAN.md)，决策见 ADR-0155–0158。

### R1 durable run journal / crash resume

- 新表：`session_runs`、`run_steps`、`run_tool_calls`、`run_checkpoints`；
  项目级 `SessionRunPolicy { auto_resume(default false), max_attempts(1..=3),
  max_age_hours(1..=168) }`。
- 事件：`session.run.started/checkpointed/step_intent/step_completed/
  tool_intent/tool_completed/interrupted/resumed/failed/completed/
  cancel_requested`；run 状态/attempt/lineage/budget/worktree/plan revision
  由事件重建，tool outcome 明确是 operational audit state。
- provider 请求前写 checkpoint 与 `model_request` intent；工具执行前写
  `tool_intent`（tool + canonical fingerprint），完成后写 `tool_completed`。
  崩溃窗口按“已完成 / 未提交 / 未知”分类，不假装 exactly-once。
- daemon 启动把 running run 标 `interrupted`，仅在项目 policy opt-in 时
  auto-resume；manual `session.run.resume` 始终存在。
- resume 前置条件：session idle/failed/cancelled、run interrupted/failed、
  attempt/age 未超、provider/model 匹配、budget 未耗尽、plan revision 未变、
  worktree HEAD 等于记录值或是其干净的 descendant；不 reset 用户改动。
- resume 从事件重建消息，注入 bounded journal note；已完成的
  `write_file`/`edit_file`/`apply_patch`/`file_manage` 按 name + fingerprint
  硬阻断并返回 journaled result（consume-once，失败/中断释放 claim）；
  read-only 工具可重跑；shell/process/local_http/browser 的未知结果如实
  标 unknown 并提示先验证。
- RPC：`session.runs`、`session.run.detail/resume/cancel`、
  `session.run.policy.get/set`；CLI `vp runs` / `run-*`。
- 边界：没有 provider-call exactly-once、没有 mid-stream resume；task-scoped
  Worker run 走 plan-task retry；imported/rehydrated archive 不可 resume；
  wall-clock budget 只按 attempt 检查，token/USD 才做 preflight。

### R2 remote workspaces over SSH/stdio

- 新 crate `vp-remote`：bounded NDJSON JSON-RPC 2.0，`StdioTransport` /
  `SshTransport`，显式 argv（无本地 shell），握手校验 protocol version、
  root、auth token；超时、取消、frame 上限、进程组清理。
- 新 helper `vp-remote-agent`：只依赖 POSIX + Git，不开监听端口；token
  来自 `--token-file`（0600）或 `--token-env`，在 SSH 场景下若远端没有该
  环境变量会回退到 `~/.verlinpark/remote-token`（0600）。
- 操作：`stat`、`list_dir`、`read_file`（offset/limit/UTF-8/base64）、
  `write_file`（expected SHA + 临时文件 + fsync + rename）、`mkdir`、
  `remove`、`rename`、`exec`（cwd jail、env allowlist、timeout、output cap、
  cancel）、`git_status/diff/log/rev_parse/worktree_add/list/remove`、
  `ledger_stats`、`cancel`、`shutdown`。
- canonical root path jail：拒绝绝对路径、`..`、控制字符、Git metadata、
  symlink escape；写目标拒绝 symlink，原子 rename；operation ledger 支持
  operation id 幂等/冲突/审计。
- 项目 `ExecutionHost`（SQLite + manifest）选择 `local` / `ssh`；新增显式
  `remote_read/write/list/exec/git/worktree` 工具，本地工具绝不静默改路由。
  远程写/exec 仍走 approval broker；`network=deny` 或无法强制的读限制直接
  拒绝 remote exec（远端不是 Seatbelt 沙箱）。
- RPC：`host.list/add/update/remove/probe`、`remote.status`、
  `remote.worktree_list`、`remote.ledger`；helper 打包进 app/release。
- 边界：helper 需预装；SSH 主机/用户是信任基础设施；没有 remote daemon、
  跨主机 scheduler、远程 merge queue；远程 worktree 不会自动进入本地
  merge queue。

### R3 project programs / milestones

- 新表：`programs`、`program_milestones`；追加式
  `program_milestone_sessions` 记录每次派发，重试不清除历史，program /
  milestone 预算因此跨 attempt 累计，retry 只获得剩余额度。
- 确定性 controller：按 priority、aging、dependencies、max_parallel 选
  ready milestone；先 atomic claim 再创建普通 session + one-task TeamPlan；
  completion 需要 session idle、T1 completed、integration evidence clean、
  acceptance 非空；失败按 exponential backoff 重试，耗尽后 blocked；依赖
  失败按 block/cancel/retry policy 处理；pause/resume/cancel 协作式。
- 事件：`program.created/updated/paused/resumed/completed/failed/deleted`、
  `program.milestone.created/updated/started/verified/completed/failed/
  blocked/retried/skipped/cancelled`；program ledger 进入 manifest /
  bundle / `db-rebuild`。
- RPC：`program.list/create/update/pause/resume/cancel/delete/status`、
  `program.milestone.*`、`program.tick`、`program.replay`；CLI
  `vp programs` / `program-*`；Manage Dash Programs 卡（里程碑、依赖、
  attempts、预算、pause/resume/cancel/retry/skip、详情和事件）。
- 边界：没有 LLM program planner，没有跨项目 program，没有 distributed
  scheduler/fencing；program budget 不是全局 pre-flight reservation。

### R4 native macOS computer control

- 新打包 helper `VerlinParkComputerHelper`（Accessibility + CGEvent +
  ScreenCaptureKit），JSON-lines 协议、1 MiB 请求 / 2 MiB 响应上限、父进程
  watchdog、scratch HOME、进程组清理。
- 动作：`permissions`、`apps`、`windows`、`focus`、bounded `snapshot`
  （稳定 `ax-…` ref、secure field 脱敏）、`screenshot`（window/screen PNG
  到 daemon artifact）、`click`（ref 或 normalized point）、`type`、`key`、
  `scroll`、`drag`、`wait`。
- Rust `vp-core/src/computer.rs` 持有 helper 生命周期、frame/超时/空闲
  sweep、`ComputerLease` 串行化、daemon 侧二次参数校验；Agent 工具
  `computer` 只给 Leader 和 coding Worker/Labour。
- 风险映射：read/permissions/apps/windows/snapshot/wait/screenshot →
  External；focus/click/type/key/scroll/drag → HostState；cmd+q、
  cmd+shift+delete 等 → Destructive；approval modes 仍然生效。
- 边界：不是 sandbox；helper 以登录用户 TCC/CGEvent 权限运行；AX tree
  因 app 而异，ref 只在 snapshot 生命周期内有效；GUI/TCC 只做手工 smoke，
  不做 CI GUI 覆盖；没有 menu-bar walker、AppleScript、clipboard、URL
  opener 或 shell 路径。

### 验证与集成

- 合并顺序：R3 (`5208270`) → R2 (`191ec56`) → R3 review fixes
  (`6298fc0`, `315ecf7`) → R4 (`0d75274`) → R1 (`a504e10`)；R2 token
  修复 `7e4a7ba`。
- `git diff --stat c615f72..HEAD`：**42,176 insertions / 1,715 deletions**。
- Rust：932 passed，5 ignored（2 core + 3 live）；Swift：170 app +
  116 computer-helper passed；`cargo fmt --check`、`cargo clippy -D warnings`
  通过，`just lint` / `just test` / `just bundle` 在收尾时重跑。
- 仍然不要声称：provider-call exactly-once、mid-stream resume、remote
  daemon/cross-host scheduler、distributed program/merge fencing、native GUI
  sandboxing、precise preemption beyond the documented boundaries。

---

## 2026-11-11 Efficiency playbook E1-E4: cache telemetry, Scout, idempotency, dashboard

这一轮把 OpenCode + Orca 的研究转成 VerlinPark 内部可执行的 E1-E4，全部保持
deterministic Rust、无隐藏模型路由、不削弱 approval/sandbox/Verifier/merge/
capacity/budget gate。

### E1 cache telemetry

- `UsageTotals` / `UsageBucket` / `ProjectUsageSession` / `DaemonMetrics`
  增加派生 `cache_hit_ratio`（不持久化）。
- 公式：`uncached = input - cache_read - cache_write`，
  `ratio = cache_read / (uncached + cache_read + cache_write)`，clamp 0..1；
  input 为 provider total 时等价于 `cache_read / input`。
- 新 RPC `session.cache` → input/output/cache read/write、ratio、prefix hash、
  `preamble_tokens_estimate`、last call。
- 新事件 `context.cache`；`context.measured` / `context.prompt_prefix` 扩展
  cache ratio 与 preamble estimate。
- Prometheus：`verlinpark_cache_hit_ratio`、
  `verlinpark_preamble_tokens_estimate`（无数据时省略）。
- CLI `vp cache <session>`；usage CSV 增加 ratio 列。
- 不做自动 warming、不推断 provider TTL、不产生额外 provider call。

### E2 read-only Scout

- 新结构角色 `scout`，只读工具集：
  read/list/read_files/find_files/file_info/grep/repo_map/find_symbol/
  find_references/dependency_graph/affected_tests/code_diagnostics/
  build_context/git-read/list_sources/search_sources/read_source/recall/
  team_status。
- 没有 shell/write/edit/apply_patch/process/delegate/MCP/browser/coordinate。
- Leader/Manager 可调用 `scout` 工具：
  `{objective, files?, max_steps?}`，返回 bounded summary + usage + evidence。
- 每个 session run 最多 3 个 Scout，占 Worker capacity lane；共享 session
  budget / RunControl；parent cancel 会取消 Scout。
- 无 task worktree、无 commit、无 Verifier、无 merge_queue；post-run
  `git status --porcelain --untracked-files=all` 守卫拒绝新变化。
- 事件：`agent.spawned(read_only: true)`、`agent.started`、role scout 的
  turn/tool/message、`agent.finished`、`scout.completed`。
- 明确边界：不是安全沙箱；`code_diagnostics` 可能跑项目 check task；没有
  网络研究/MCP/嵌套 Scout。

### E3 idempotent session operations

- `session.prompt` / `session.defer` / `session.steer` 增加可选
  `operation_id`。
- 新表 `session_operations`：
  `(session_id, operation_id)`、method、fingerprint、status、result/error。
- 同 ID + 同 payload + completed → replay；pending → in-progress；
  different fingerprint → conflict；failed → safe retry；unknown → fail closed。
- daemon 启动把残留 pending 标 unknown。
- CLI `--operation-id`。
- `/provider` 调用不是 exactly-once；receipt 是 operational state，不是
  replay projection。

### E4 efficiency dashboard

- Manage Dash → Usage & Budget 新增 `EfficiencyCard`：
  cache hit ratio、cached/uncached input、output、cache write、cost、
  cost/session、context usage、compaction count、preamble estimate。
- Stage context popover 增加 cache hit pill + prefix hash。
- `EfficiencyMetrics` 纯函数负责 ratio/clamp/format/compaction 统计。
- 所有值来自真实 RPC；`session.cache` 不可用时从 `session.usage` 派生。
- Collab graph 增加 `scout` 节点颜色/图标/布局。

### 测试

- Rust：**618 passed，4 ignored**
  - core 490 + 1 GUI ignored
  - protocol 14
  - store 89
  - providers 18 + 3 live ignored
  - daemon 4
  - cli 3
- Swift：**163 passed**
- ADR-0151（idempotent operations）、0152（Scout）、0153（cache telemetry）、
  0154（efficiency dashboard）已记录。

### 边界

- cache ratio 是 observational cache share，不是账单折扣；cache read 仍计费。
- preamble 是 system+tools 的启发式估算，不是 provider tokenizer。
- Scout 不是安全沙箱；只依赖工具 schema + 执行时 backstop + post-run guard。
- idempotency 不覆盖 `session.create`，也没有跨 daemon fencing 或 receipt GC。
- efficiency dashboard 不推断 provider 价格，不声称 cost per solved task。

---

## 2026-11-11 Daemon metrics, recurring continuations, richer previews, and backup

这一轮并行补了五个运维/长任务缺口，全部保持 deterministic Rust / 无隐藏路由。

### Daemon metrics

- `GET /metrics`：Prometheus text，要求与 `/rpc` 相同的
  `Authorization: Bearer <discovery token>`。
- `daemon.metrics` RPC 返回结构化快照 + 渲染文本；`vp metrics [--prometheus]`。
- 指标：
  - sessions / plan tasks / merge queue / intake / continuations / recoveries /
    memories / conflicts 按状态
  - runtime leases 按 kind
  - tokens input/output、cache read/write、USD total、projects、uptime
- 无 session id、task id、路径、模型名或密钥标签；每类最多 64 个分组。
- 不改变 `/health`，也不改任何调度/审批行为。

### Recurring session continuations

- `SessionContinuation` 增加 `series_id`、`parent_continuation_id`、
  `recurrence_every_secs`、`recurrence_max_runs`、`run_count`。
- `session.defer` 增加 `every_secs`、`max_runs`；CLI
  `vp defer ... --every-secs N --max-runs K`。
- 第一次仍由 watch/deadline 触发；成功后在同一事务内：
  - 当前 row → `delivered`，`run_count += 1`
  - 写 `session.continuation.delivered`
  - 若未达 max runs，创建 child：
    - 继承 series/body/recurrence
    - 清空 watch task，只保留 `deadline_at = now + every_secs`
    - status `pending`
    - 写 `session.continuation.scheduled`
- child 不会因为原始 watch task 已 settled 而立刻重跑。
- `every_secs` 60..=2,592,000；有 interval 时 `max_runs` 默认 10、范围 2..=100；
  无 interval 时只能 one-shot。
- 这是 delivery-relative interval，不是 cron；没有 catch-up、jitter、
  series-wide cancel 或跨进程 lease。
- 失败/取消/落地/导入/达到 max runs 都不创建 child；`delivering` crash 仍
  fail closed。

### Gitea / Forgejo PR

- 新增 `PrCli::Gitea`，通过 `tea`：
  - `VERLINPARK_PR_PROVIDER=gitea|forgejo`
  - `VERLINPARK_TEA_BIN`（默认 `tea`）
  - preflight `tea login list`
  - `tea pr create --head ... --base ... --title ... --description ...`
- GitHub/GitLab 行为不变；不自动猜测任意 self-hosted hostname。
- 不读取/存储 forge token；失败不会伪造成功。

### Rich artifact previews

- 分类：image / pdf / video / audio / text / binary / archive / other。
- Image 支持更大的 zoom/scroll 视图、尺寸、Quick Look。
- PDF 使用 PDFKit，支持 page count 和前后翻页。
- Video/audio 使用 AVKit，本地文件播放。
- Binary 从 1 KB hex 升级为 64 KB 分页 hex（offset + ASCII），
  只读取 daemon 给出的 artifact path；inline 数据在 app cache 物化。
- Text 支持 wrap 切换、Save As；统一支持 Reveal in Finder、Copy SHA-256。
- 不做 archive 解压、媒体转码、远程/云 URL 或 artifact 执行。
- 临时文件只落在 app cache，dismiss/deinit 清理并做启动 sweeper。

### Backup / restore

- `vp backup --output <zip> [--include-artifacts]`
- `vp restore --input <zip> --data-dir <dir> [--force]`
- SQLite 用只读连接 + `VACUUM INTO` 做一致性快照，不复制 WAL/SHM。
- 归档包含 `backup.json`（版本、时间、大小、SHA-256）、数据库快照、
  `projects.jsonl`、per-session event mirrors；可选 artifact blobs。
- 排除 discovery、instance lock、logs、worktrees、scratch、secrets。
- restore 先校验 manifest/路径/类型/重复/symlink/大小/checksum，再解压到
  兄弟临时目录并原子替换；失败保留旧数据。
- 非空目标/已有数据库需要 `--force`；daemon 运行中不自动停止。
- 没有加密/签名、增量备份、worktree/Git 备份或 live-daemon quiesce。

### 其他

- lease 到期比较改为 SQLite `julianday()`，修复 RFC3339 fractional seconds
  导致的过期 lease 卡住问题（上一轮已记录，本轮保持）。
- 测试：Rust **590 passed，4 ignored**；Swift **153 passed**。
- ADR-0146（metrics）、0147（recurring continuations）、0148（Gitea/Forgejo PR）、
  0149（rich preview）、0150（backup/restore）已记录。

---

## 2026-11-11 Memory quality: conflict review, health, and verdict capture

这一轮把 memory 从“可检索、可验证”推进到“可审查、可沉淀”。仍然没有
embedding、LLM 判断或隐藏路由；冲突检测只做同 scope、不同 body 的确定性
review signal，是否解决由 operator 显式决定。

### Same-scope conflict review

- 两条 active memory 共享同一 evidence reference 且 body 不同时，产生
  potential conflict：
  - `decision` / `convention` / `fact` 按 exact `path` evidence 分组
  - `verification` / `task_result` 按 exact `task` evidence 分组
- stale / superseded / archived 不参与；检测上限 5,000 条 memory、每组 50
  对、总共 500 对，排序确定。
- conflict id 是 project + scope + sorted memory ids + normalized body hashes
  的 SHA-256 前 32 位；内容不变时 resolved 状态保持，内容变化才产生新 row。
- 检测只插入 `open` row 并写 `memory.conflict.detected`，**从不修改 memory**。
- 显式 resolution：
  - `keep_a` / `keep_b`：loser → superseded，`superseded_by = winner`
  - `archive_both`：两条 → archived
  - `keep_both`：不改 memory
  - conflict → resolved，写 `memory.conflict.resolved`
  - memory mutation、conflict row、events 在同一事务提交
- 默认每小时扫描（`VERLINPARK_MEMORY_CONFLICT_SECS`，0 关闭），只检测、
  不自动解决。
- `memory.conflicts` / `memory.conflict.scan` / `memory.conflict.resolve` /
  `memory.health`；CLI `vp memory-conflicts` / `memory-conflict-scan` /
  `memory-conflict-resolve` / `memory-health`。
- Manage Dash → Storage & Memory 新增 Memory Health 卡片：active/stale/pinned、
  evidence coverage、verification due、open conflicts、by-kind，以及逐条
  Keep A / Keep B / Keep Both / Archive Both。

### Verifier and integration capture

- Verifier approved/rejected 自动写 `verification` memory：
  - source `verifier`
  - evidence task/session/commit
  - TTL `default_verify_days`（fallback 365）
  - body 包含 approved、verdict、commit；approved 额外包含真实 integration 结果
- rejected 永远写 `approved: false`，不会出现 merged 声明。
- 冲突解决在 re-verify 通过并成功 requeue 后写 `integration` memory：
  - source `orchestrator`
  - evidence task/session/commit
  - 后续 Integrator 失败会如实写 `integration failed: ...`
- 两种 capture 都是 best-effort：失败只记 warning，不改变 Verifier / merge /
  approval / sandbox / write scope / capacity / budget 结果。
- 重试后重新验证会 supersede 旧结论，event history 保留旧 claim。
- 新 ranking 权重：`verification` 0.24、`integration` 0.22、
  `verifier` source 0.18；exact task 0.60 仍是主导结构信号。

### Lease comparison fix

- RFC3339 可能包含 fractional seconds；用字符串直接比较到期时间会把
  `...00.500Z` 排在 `...00Z` 之后，导致过期 lease 卡住。
- runtime/computer lease 的到期比较改为 SQLite `julianday()`，并新增
  fractional-second 回归测试。

### 测试

- Rust：**562 passed，4 ignored**
  - core 455 passed + 1 browser ignored
  - protocol 7
  - store 82
  - providers 18 + 3 live ignored
- Swift：**136 passed**
- `just lint`、`just test`、`just bundle` 通过。
- ADR-0144（conflicts/health）和 ADR-0145（verdict/integration capture）已记录。

### 边界

- 只检测同 scope 冲突；不同 scope 的矛盾不在本轮范围。
- 不是 semantic contradiction detection，不做 LLM/embedding 判断。
- URL evidence 不抓取、不验证。
- open conflict 不会自动消失，必须 operator 显式解决。
- capture 不写失败诊断，只复述 Verifier 自己的 summary。
- memory 仍 project-scoped。

---

## 2026-11-11 Evidence-backed project memory v2 and long-task operator console

这一轮没有照搬 Agent Swarm 的 chat memory + embedding + LLM 自评。VerlinPark 的
持久真相在事件、task result、commit 和 Verifier 结论里，所以 memory 被做成
「带 provenance 的 claim」，检索和生命周期都保持 deterministic Rust。

### Evidence-backed memory

- `MemoryItem` 新增：
  - `status`（active/stale/superseded/archived）
  - `source`（agent/task_result/operator/orchestrator/import）
  - `evidence`（commit/path/task/session/event/url）
  - `supersedes` / `superseded_by`
  - `pinned`
  - `use_count` / `last_used_at`
  - `last_verified_at` / `verify_after` / `stale_reason`
- 旧 events、bundle、客户端通过 `serde(default)` 继续解码。
- 检索是 lexical + structural + behavioral：
  - FTS5 bm25（或 LIKE fallback）× 0.60
  - exact task evidence/tag +0.60
  - path prefix overlap，每项 +0.15，上限 0.45
  - department +0.20
  - kind/source 权重
  - 30 天 half-life recency
  - observed usage，`ln(1+use_count)`
  - pinned +0.50
  - stale ×0.25，且只有显式 `include_stale` 才参与
- `MemoryMatch` 返回 score 和 reasons（`fts`、`task:T3`、`path:src/api`、
  `department:eng`、`pinned` 等），可解释、可测试；没有 embedding、provider
  call 或 hidden routing。
- 去重/替代按 project + normalized kind/title：
  - 完全相同 body/evidence/source → 幂等返回，不写新 event
  - 同 key 不同内容 → 一个事务内插入新 active row，旧 row 标 `superseded`，
    写 `memory.superseded` + `memory.created`
  - `dedupe=false` 是显式逃生口；`auto_supersede` 可项目级关闭
- 任务完成时自动写 `task_result` memory，evidence 包含 task、session、
  最新 merged commit，以及最多 20 个 changed path；重试后再次完成会替代旧结果，
  不再因为 title 已存在而跳过。
- `memory.brief` 用 session goal + task title/acceptance/department/write scope
  检索，按 project `brief_max_chars`（默认 4000）做字符预算；被注入的 memory
  每个 session 只记一次 `memory.used`。
- `memory.verify` 只做本地证据检查：
  - commit：`git cat-file -e` + `git merge-base --is-ancestor`
  - path：项目根内存在
  - task/session/event：存在性检查
  - url/unsupported：明确返回 `unchecked`，不会假装已 fact-check
- `memory.sweep` 只把过期 active、非 pinned 行标 stale，不删除、不自动恢复；
  daemon sweep 由项目 `MemoryPolicy.sweep_stale` opt-in，
  `VERLINPARK_MEMORY_STALE_SECS` 默认 3600，0 关闭。
- `memory.prune` 现在明确跳过 pinned；`keep_latest` 只计算 unpinned 行。
- Events：`memory.created` / `updated` / `verified` / `stale` / `superseded` /
  `used` / `deleted`，每个都携带完整 `MemoryItem`，replay/repair 为
  last-write-wins；bundle 和 db-rebuild 覆盖新字段。
- RPC/CLI：`memory.search`、`memory.brief`、`memory.update`、
  `memory.verify`、`memory.sweep`、`memory.stats`；
  `vp memory-search`、`vp memory-brief`、`vp memory-update`、
  `vp memory-verify`、`vp memory-sweep`、`vp memory-stats`。
- 没有新增 agent-facing tool；`remember`/`recall` 仍以 source=agent 工作。

### Long-task operator console

- Manage Dash → Team & Tasks 新增：
  - `RecoveryCard`：stall recovery intent/status/attempts/grace/error，只读
  - `ContinuationCard`：watch task/mode/deadline/wake reason/outcomes，可取消/新建
  - `SteeringCard`：pending/delivered/cancelled，可取消 pending
  - `TaskStallCard`：progress + stall 观测，只读
- Stage：
  - running/paused 时显示 `Steer`
  - 会话菜单增加 `Defer Continuation…`
  - 顶部显示 continuation/recovery 提示
- 所有动作走真实 RPC，错误内联；steering 明确说明只在下一个 provider
  boundary 交付，continuation 明确说明不会立即运行。
- Manifest 增加证据型 memory 的 pin/verify/sweep UI，并把
  `auto_supersede`、verify TTL、brief 字符预算、stale sweep 暴露到
  Memory retention 卡片；保存 policy 时完整回传 v2 字段，避免静默重置。

### 边界

- 没有 semantic recall / embedding；CJK 走 LIKE fallback。
- verify 不是 fact-check；URL evidence 不抓取。
- memory 仍是 project-scoped，不跨项目。
- `memory_usage` 是 operational 表，不进入 bundle；`use_count` 会保留。
- brief 是字符预算，不是 tokenizer 精确计数。
- continuation 是 operator-only、非 recurring；recovery 是 same-task/department，
  不是 same-agent identity。
- 没有 recovery cancel RPC，因此 UI 不提供该动作。

### 测试

- Rust：**539 passed，4 ignored**
  - core 439 passed + 1 browser ignored
  - protocol 6
  - store 76
  - providers 18 + 3 live ignored
- Swift：**132 passed**
- `just lint`、`just test`、`just bundle` 通过。
- ADR-0142（evidence-backed memory）和 ADR-0143（long-task console）已记录。

---

## 2026-11-11 Policy-gated stall recovery and deferred continuations

这一轮把“卡死可见”推进到“可选地自动恢复”，并补上“结束后再唤醒”的
continuation 原语。二者都默认保守：stall recovery 默认 `observe`，
continuation 必须由 operator 显式创建。

### Policy-gated stall recovery

- `OrchestrationPolicy` 增加：
  - `stall_recovery`: `observe`（默认）/ `escalate` / `retry`
  - `stall_min_observations`: 默认 2，范围 1..=10
  - `stall_max_attempts`: 默认 1，范围 0..=5（0 禁止自动重试）
  - `stall_grace_secs`: 默认 300，范围 0..=86400
- `observe` 完全保持 ADR-0139 的观测行为；旧 project policy 通过
  `serde(default)` 解码为 observe。
- `escalate`：达到阈值后写一条 critical coordination escalation，不取消任务。
- `retry`：达到阈值且任务仍 running/claimed 时，先持久化 recovery intent，
  再走现有协作式 cancel；独立的 `VERLINPARK_STALL_RECOVERY_TICK_SECS`
  （默认 30，0 关闭）等待 task terminal + session idle/failed/cancelled/draft，
  然后复用 `retry_plan_task` + `resume_plan` 一次。
- 事件：
  `orchestration.recovery_requested` / `waiting_cancel` / `retried` /
  `escalated` / `failed` / `unnecessary`。
- `orchestration_recoveries` 是 event-backed projection，支持 replay/repair、
  bundle/import、db-rebuild。
- max attempts、grace、budget exhausted、retry 失败都会 fail + escalate，
  不无限循环；completed/skipped 标记 unnecessary。
- 这是 **same-task/department** recovery，不是 immutable same-agent pin；
  重试时会创建新的 Worker。
- CLI/RPC：`vp recoveries <session>`、`orchestration.recoveries`，
  policy 字段通过现有 `orchestration.policy.get/set` 和 CLI flags 暴露。

### Deferred session continuations

- 新增 `session_continuations` projection：
  id、session/project、body、watch_task_ids、watch_mode（all/any）、
  deadline、status（pending/ready/delivering/delivered/cancelled/failed）、
  attempts、wake_reason、outcomes、last_error 等。
- 事件：
  `session.continuation.created` / `ready` / `delivering` / `retrying` /
  `delivered` / `cancelled` / `failed`。
- RPC/CLI：
  `session.defer` / `session.continuations` / `session.continuation.cancel`
  `vp defer <session> "prompt" [--watch ...] [--watch-mode all|any] [--after-secs|--at]`
  `vp continuations <session>`、`vp continuation-cancel <id>`。
- 语义：
  - `all` 等所有 watch task terminal；`any` 第一个 terminal；
  - terminal 不等于 success，`failed/cancelled/skipped/interrupted` 都算 settled；
  - deadline 是 fallback；watch 和 deadline 同时满足时 watch 有具体 outcome；
  - plan revision 后消失的 task 视为 `missing` settled，避免永久挂起；
  - 只有 session 处于 idle/failed/cancelled 才调用正常
    `AgentService::start`；running/queued/paused/waiting_input 保持 ready；
  - `ready -> delivering -> delivered`；start 失败按 attempt/backoff 重试，
    达到 cap 后 failed；
  - daemon 重启时残留 `delivering` 行标记 failed，fail-closed，不重复启动；
  - prompt 是普通 user message，前面带 bounded 2,000 字符 context note。
- operator-only；没有 agent-facing tool；不创建 plan task，不替代 plan DAG。

### 边界

- stall retry 默认关闭；自动 cancel 是协作式的，无法中断不回到 turn/tool
  boundary 的 provider stream。
- recovery 不保证 same-agent identity、conversation 或 worktree state。
- 本轮 continuation 不是 recurring workflow，也不是 cross-process lease；后续
  round 2 已加入 recurring series、same-host lease fencing 与 Manage Dash
  管理面，跨主机仍不支持。
- continuation 启动失败会消耗 attempt budget；provider 未配置时最终 failed。
- 本轮没有 SwiftUI/Manage Dash continuation 管理面；后续 round 2 已补齐。

### 测试

- Rust：**526 passed，4 ignored**
  - core 432 passed + 1 browser ignored
  - protocol 4
  - store 72
  - providers 18 + 3 live ignored
- Swift：**111 passed**
- `just lint`、`just test`、`just bundle` 通过。
- ADR-0140（stall recovery）和 ADR-0141（deferred continuations）已记录。

---

## 2026-11-11 Long-task cache telemetry, operator steering, and progress ledger

这一轮补上超长任务最缺的三件事：token 成本可解释、运行中可纠偏、卡死可见。
三项都保持现有 approval、Seatbelt、path jail、write scope、Verifier、merge queue
和 budget gate 不变。

### Provider cache usage

- `StreamEvent::Usage` 增加 `cache_read_tokens` / `cache_write_tokens`。
- 语义固定为：`input_tokens` 是 provider 报告的总输入（uncached + cache read +
  cache write）；cache 字段是 total 的子集，只用于定价和命中率，不会重复加到
  session tokens。
- OpenAI-compatible：`input_tokens = prompt_tokens`，读取
  `prompt_tokens_details.cached_tokens`（fallback `prompt_cache_hit_tokens`）和
  provider 暴露的 cache write 字段。
- Anthropic：`input_tokens + cache_read_input_tokens +
  cache_creation_input_tokens` 组成 total；三个字段分别保留。
- 不一致的 provider 报告会被 clamp，保证 cache read/write 不超过 total。
- `usage_ledger` 增加 cache 列；`UsageEntry`、`UsageBucket`、`UsageTotals`、
  project usage、CSV、bundle/import、replay/repair、`db-rebuild` 全部携带。
- `RoleModelConfig` 增加 `cache_read_usd_per_million` /
  `cache_write_usd_per_million`；未配置时回退到 full input price，绝不自动
  推断折扣。
- 成本公式：uncached input × input + cache read × cache-read price + cache
  write × cache-write price + output × output。预算 reservation 仍按 full input
  预留，结算按 provider 报告的实际 mix。
- Preview Cost 显示 cache read/write 和 derived hit rate
  `cache_read_tokens / input_tokens`；Settings 暴露 per-role cache prices。

### Stable prompt prefix

- `role_system_prompt` 拆成稳定前缀和 run context：
  - 稳定前缀：role charter、security/output contract、稳定项目约定；
  - run context：agent/department/parent、project root、session goal、
    worktree、branch、profile、write scope、objective；
  - goal-dependent memory 放在 run context 之后。
- `context.prompt_prefix` 每个 agent run 发一次，包含 version、model、
  `tool_bundle_hash`、`stable_system_hash`、`prefix_hash` / `cache_generation`、
  tool count 和 stable prefix chars；hash 输入不含 secrets、API keys、
  worktree path 或 session id。
- skill 激活不再过滤 advertised tool schema；完整 role tool bundle 在 run
  内冻结，执行时仍用 `skill_allows_tool` 拒绝并返回精确错误。
- dynamic MCP tools 按 exposed name 排序后截断到 32 个，并在 run 开始时
  收集一次。
- Anthropic：`ChatRequest.system_stable_prefix` 精确匹配时，把 system 拆成
  稳定 cached block + 非缓存 run-context block，并在最后一个 tool 上加
  `cache_control: {"type":"ephemeral"}`。OpenAI-compatible 忽略该 marker。
- 限制：Anthropic 不会自动加 beta header；兼容 proxy 忽略 cache_control 时
  内容仍然有效；OpenAI 仍走自动 prefix cache；compaction 仍会重置
  conversation head 的 cache generation。

### Operator steering

- 新增 SQLite `steering_messages`，字段：id、session_id、agent_id、可选
  task_id、body、status（pending/delivered/cancelled）、created_at、
  delivered_at。
- RPC：`session.steer`、`session.steering`、`session.steering.cancel`。
- CLI：`vp steer <session> "text" [--agent <id>] [--task <id>]`、
  `vp steering <session>`、`vp steer-cancel <id>`。
- 默认目标为 session 中 running/waiting_input 的 Leader；显式 agent 必须属于
  该 session 且处于 running/waiting_input；task scoped steering 要求该 agent
  正在执行该 plan task。
- 在下一个 provider call 之前、pause/cancel/budget gate 和 compaction 之后
  投递；以带 `[Operator steering #<id>]` 的 user turn 进入 conversation，
  同时写 `steering.delivered`（top-level 还写 `message.created`）。
- run 结束时仍 pending 的 steering 会被取消并写 `steering.cancelled`；daemon
  恢复也会取消 pending 行，避免泄漏到下一次 run。
- 这是 operator-only RPC/CLI，不新增 agent-facing steering tool，不做隐式广播。
- 限制：cooperative delivery，只在下一个 turn/tool 边界生效；不能中断已经
  在进行的 provider stream/tool call。

### Task progress / stall ledger

- 新增 `plan_task_progress` 伴生表：
  `last_progress_at`、`stall_count`、`last_turn`、`last_tool`、`updated_at`。
- 仅对 task-scoped run 在 turn 开始和 tool 开始时 touch，不按 token/chunk 写。
- daemon sweep：`VERLINPARK_TASK_STALL_SECS` 默认 1800 秒，0 关闭；
  只观察 `running`/`claimed` plan tasks；超过阈值时递增 `stall_count`、
  刷新 observation window，并发出一个 `orchestration.stall` 事件；事件会
  broadcast 到 live subscribers。
- 事件包含 task id、plan seq、department、title、status、attempts、
  `age_secs`、`last_turn`、`last_tool`、`stalled` 等。
- 可见面：`session.stalls` / alias `task.stalls`、`vp task-stalls <session>`、
  `task_detail`、`task.queue`、`orchestration.snapshot`、`orchestration.overview`
  的 `stalled_tasks`。
- 本轮只做观测，不自动 cancel/retry/pause/改 budget/write scope；自动恢复和
  same-agent pin 留给后续轮次。
- `plan_task_progress` 是 operational telemetry，不是 replay projection；
  `session.replay` 不比较它，daemon restart 可能丢失最近 observation window。

### 测试

- Rust：**505 passed，4 ignored**
  - core 412 passed + 1 browser ignored
  - protocol 3
  - store 72
  - providers 18 + 3 live ignored
- Swift：**111 passed**
- `just lint`、`just test`、`just bundle` 通过。
- ADR-0138（cache usage / stable prefix）和 ADR-0139（steering / progress
  ledger）已记录边界。

---

## 2026-11-10 Browser helper and daemon-wide ComputerLease

这一轮把 browser 和 ComputerLease 从“设计缺口”变成可运行实现，同时明确
它不是无边界浏览器，也不是 distributed lease。

### ComputerLease

- 新增 SQLite `computer_leases`，一行一个交互 surface；当前 surface 是
  `browser`。
- 记录 lease id、surface、owner、session、agent id/name、acquired/heartbeat/
  expires 时间。
- TTL 120 秒，心跳每 TTL/3；过期行在 acquire 事务内删除并写
  `computer.lease.expired`。
- acquire 冲突 fail-fast，返回当前 holder；没有隐藏队列。
- 审计事件：`computer.lease.acquired` / `denied` / `released` / `expired`。
  它们是 daemon 运维事件，不是 session replay projection。
- daemon recovery 清理残留 lease；`computer.leases`、
  `computer.leases.sweep`、`computer.leases.release` 三个 RPC 和
  `vp computer [--sweep|--release <id>]` 提供状态、过期清理和运维释放。
- 与 `write_leases` 分离：`write_leases` 串行 worktree 写作用域；
  `computer_leases` 串行视觉/交互 surface。

### Browser helper

- 新增 Swift/WKWebView `VerlinParkBrowserHelper` 可执行文件，由 daemon 通过
  独立 Seatbelt profile 启动：
  - 允许普通读取和 localhost 网络；
  - 写入只允许 helper scratch、`/dev/null`、`/dev/zero`；
  - 显式 deny worktree 写入；
  - deny Apple event；
  - 没有 daemon 的 sandbox marker 时 helper 拒绝启动，避免意外 unsandboxed
    运行。
- 非持久 WebKit data store，使用 scratch `HOME`/`TMPDIR`/cache；不共享用户
  cookie、local storage 或网站数据。
- 导航限制：`localhost` / `127.0.0.1` / `[::1]` 的 HTTP(S)，以及当前
  worktree 内的 `file:` 页面；拒绝 URL credentials、外部 host、`data:` URL
  和其它 scheme。helper 侧重复校验。
- 阻止 download、新窗口、file picker、JavaScript dialog；confirm/prompt
  被拒绝或取消。
- 动作：`open`、`snapshot`、`click`、`type`、`press`、`select`、`wait_for`、
  `screenshot`、`console`、`evaluate`、`close`。
- `snapshot` 是 DOM 派生的 accessibility-shaped tree，带稳定 `eN` 引用、
  role/name/text/value/checked/disabled、URL、title、viewport；不是 native
  macOS AX，也不默认返回完整 HTML。
- `screenshot` 为 viewport-only PNG；helper 先写 scratch，daemon 再经 path
  jail、symlink-parent 检查、16 MiB cap、atomic write 和 SHA-256 写入
  worktree，默认 `.verlinpark/browser/`。
- `evaluate` 是唯一 JavaScript 执行动作，风险级别 `HostState`：`smart` /
  `strict` 询问，`unattended` 拒绝。
- 角色：Leader 和 coding Worker/Labour；Manager、Verifier、research、
  verification、generic 不可用。
- 生命周期：每个 `(session, worktree)` 一个 helper；close、idle sweep 和
  session cleanup 显式释放 lease；daemon exit 停止 helper，残留 lease 由 TTL
  过期或下次 daemon recovery 清理；`VERLINPARK_BROWSER_IDLE_SECS` 默认 600。
  helper 崩溃/超时后下一次动作重建。
- 打包：Xcode target `VerlinParkBrowserHelper`；`just bundle` 和
  `just package` 把 helper 复制到 daemon 旁边；`VERLINPARK_BROWSER_HELPER`
  可覆盖路径。缺失 helper 返回显式
  `BROWSER_HELPER_UNAVAILABLE`，不是 stub。
- `tool_search` 现在从该角色实际收到的完整 tool bundle 搜索，包含
  `browser` 等 special-cased 工具。

### 边界

- macOS-only，需要已登录的 GUI session；不是 headless CI browser。
- helper 的 Seatbelt profile 只约束 helper 自身写入；WebKit 的 XPC 服务是
  Apple 签名的系统服务。**page JavaScript 仍可向外部 host 发起网络请求**，
  browser 不是 network isolation boundary。
- `snapshot` 是 DOM-derived，不是 native AX；synthetic input 不覆盖所有
  浏览器默认行为。
- screenshot 只截 viewport；`full_page` 参数被接受但不生效。
- ComputerLease 是单 daemon SQLite lease，不是 distributed fencing token；
  冲突 fail-fast，无优先级/aging 队列或公平调度；manual acquire 不暴露。
- helper 必须随 app/daemon 构建；source-only checkout 未构建 Xcode target 时
  会得到明确 unavailable 错误。

### 测试

- 新增 lease contention/ownership/expiry/sweep/recovery 和 browser URL/
  permission/helper lifecycle 测试。
- ignored 的真实 helper 集成测试：
  `cargo test -p vp-core browser_helper_opens_local_page_and_saves_screenshot -- --ignored`
  （需要已构建 helper 和 GUI session）；本轮在主工作区已验证通过。
- 当前 Rust 测试 490（core 402 + 1 ignored / protocol 2 / store 72 /
  providers 14；另有 3 个 live ignored），Swift 110；`just lint`、
  `just test`、`just bundle` 通过。

---

## 2026-11-10 Office documents, OCR confidence, PDF metadata

### `read_document`

- 支持 DOCX/ODT：按文档顺序提取标题、段落、表格。
- 支持 PPTX/ODP：按 presentation relationship 顺序逐页提取文本，支持
  `pages=1-3,5` 过滤。
- 支持 XLSX/ODS：sharedStrings、文本/数字/布尔/错误 cell、sheet 名称，
  支持 `sheets` 过滤和 `max_rows`/`max_cols` 上限。
- ZIP 安全：
  - 128 MiB 容器上限
  - 64 MiB 单 entry 解压上限
  - 256 MiB 总声明解压上限
  - 10,000 entries
  - 拒绝重复/加密/NUL/反斜杠/绝对路径/`..`/越界 entry
  - 实际读取再次用 `Read::take` 限界，不把 archive member 解压到磁盘
- XML 安全：
  - `quick-xml` tokenizer
  - 拒绝 DTD
  - XML 嵌套深度 512
  - 只解析 predefined/numeric entities；unknown entity 原样保留并 warning
  - 支持 UTF-8 和 BOM UTF-16，其它编码显式拒绝
  - 输出 200k chars、block/cell/sheet/slide 多级 cap
- 结构化输出包含 `format`、`entries`、`archive_entries`、`chars`、
  `extracted_chars`、`truncated`、`warnings`、`tables`/`slides`/`sheets`；
  `pages` 对非演示文稿显式 warning，不假装有页码。

### Media improvements

- `read_image` 的 tesseract OCR 改为 TSV 解析，返回 text、word count、
  mean/min/max confidence；缺失 tesseract 仍显式 warning。
- `read_pdf` 用 `lopdf` 读取 metadata 和真实 page count，返回
  `page_count_source`（`pdf-metadata` / `text-boundaries` / `unknown`）；
  page range 仍只在真实 form-feed 页边界存在时生效，否则 warning。
- 修复共享 `truncate` helper 的 UTF-8 边界截断，避免截断多字节字符 panic。

### 边界

- Office 提取保留可读的段落/表格/slide/sheet 结构，不重建页面布局、栏、
  脚注、批注、浮动文本框、speaker notes、动画、图片、chart、宏、公式或
  日期/数字格式。
- 加密文档拒绝；超大文档需要外部转换。
- Office 输出仍受 40 KB tool-content cap 限制；structured data 受 32 KiB
  event cap 限制。
- 这一轮不包含 browser/ComputerLease；同一日期后续切片已实现，见上节。

---

## 2026-11-10 Optional LSP, provider search, document readers, runtime tools

这一轮补齐上一轮留下的高价值工具缺口，同时把“不能可靠实现的东西”明确
标成未实现，而不是交付半成品。

### LSP（可选，不自动安装）

- 新增 `lsp_query`：definition / references / hover / symbols /
  workspace_symbols / diagnostics。
- 发现 `rust-analyzer`、`sourcekit-lsp`、`typescript-language-server`、
  `pyright-langserver`/`pylsp`、`gopls`、`clangd`、`jdtls`、
  `kotlin-language-server`；缺少 server 时返回 `LSP_UNAVAILABLE`。
- server 在 shell sandbox 下启动，按 worktree/language 缓存；支持
  `workspace/configuration`、`workspace/workspaceFolders` 等 server 请求；
  idle 15 分钟或 worktree 删除时终止。
- document 在每次查询前 didOpen/didChange 同步；pull diagnostics 不支持时
  回退到 `textDocument/publishDiagnostics` 缓存。
- 位置使用 1-based line/column，内部转换为 LSP 的 0-based UTF-16 position。

### Web search（显式 provider）

- 新增 `web_search`：SearXNG、Brave、Tavily，按环境变量显式配置，不做隐藏
  routing，不伪造结果。
- `VERLINPARK_SEARCH_PROVIDER`、`VERLINPARK_SEARCH_ENDPOINT`、
  `VERLINPARK_SEARCH_API_KEY`、`VERLINPARK_SEARCH_LANGUAGE`、
  `VERLINPARK_SEARCH_SAFE`、`VERLINPARK_SEARCH_TIMEOUT_SECS`。
- 结果归一化为 title/url/snippet/source/published/rank/citation_id；TTL 5
  分钟缓存；snippet 只作为线索，阅读正文仍走 `fetch_url`。
- shell policy 拒绝 network 时直接 `NETWORK_DENIED`。

### PDF / image / structured data

- `read_pdf`：有界 PDF 文本提取，64 MiB 输入、2 MiB 文本、可选 page range；
  有 form-feed 页边界时按页输出，没有时明确 warning，不假装精确页数。
- `read_image`：sandboxed `sips` 读取宽高/格式/哈希；`ocr=true` 且本机有
  `tesseract` 时才 OCR，缺失时 warning + metadata，不伪造 OCR 文本。
- `data_query`：JSON/YAML/TOML/CSV，确定性 path 子集（key/index/wildcard/
  recursive descent），支持 offset/limit/columns/pretty；不执行任意代码。

### Runtime introspection / control

- `budget_status`：session/task/department/project 的 token/USD/time 已用、
  剩余、reserved、unlimited 状态。
- `task_detail`：acceptance/deps/write_scope/attempts/status/budgets/usage/
  changed paths/current task。
- `task_control`：Leader/Manager 对 TeamPlan task 执行 event-backed
  retry/skip/cancel/pause/resume。
- `tool_search`：搜索 built-in 与 MCP 工具，MCP 结果返回 server/tool 对，
  可通过 generic `mcp action=call` 调用；Manager/Verifier 只能 inspect。
- `publish_artifact_file`：把 worktree 里的截图/日志/报告发布为 content-
  addressed artifact（5 MiB 上限，复用现有 retention GC）。

### Browser spike（历史；已被 WKWebView helper 取代）

尝试了 headless Chrome + CDP（open/snapshot/click/type/press/select/wait/
screenshot/console/evaluate）。结论是：Chrome 的 network service 和嵌套
sandbox 在 daemon 的 Seatbelt 写沙箱内无法可靠加载本地 HTTP 页面；关闭
Chrome 自身 sandbox 并扩大 temp/crashpad 写权限仍只能加载 data URL。
直接 unsandboxed 运行会违反 worktree 写边界，因此这一轮没有注册 browser
工具。后续切片改用 daemon 启动的 WKWebView helper，并配套 ComputerLease；
见本文顶部的 Browser helper 章节和 ADR-0137。

### 测试

- 新增 LSP framing/UTF-16/symbol mapping、SearXNG mock、PDF page selection、
  image metadata（sandboxed sips）、data query path/CSV、runtime budget/
  tool_search/artifact 事件测试。
- 当前 Rust 测试 490（core 402 + 1 ignored / protocol 2 / store 72 /
  providers 14；另有 3 个 live ignored），Swift 110；`just lint`、
  `just test`、`just bundle` 通过。

剩余：native macOS computer、优先级/aging 的 ComputerLease 队列、跨进程
distributed lease，以及 browser 的 network-isolation 和 native AX 增强。
见 [TOOLING_ROADMAP.md](TOOLING_ROADMAP.md)。

---

## 2026-11-10 Deterministic agent tooling wave

这一轮把 Agent 的“手和眼睛”从 7 个基础工具扩展成一套端侧确定性的工程工具。
目标不是增加工具数量，而是让模型少猜命令、少拼 shell、少做 read/grep/parse
循环；所有写入仍然受 worktree jail、Seatbelt、approval、Verifier 和预算约束。

### 结构化结果与安全写入

- `ToolOutput` 增加可选 `structured` JSON；provider 仍收到有界文本，事件流
  增加结构化结果；事件持久化上限 32 KiB，超出时降级为摘要。
- `write_file` / `edit_file` 改为同目录临时文件 + fsync + rename 原子写；
  支持 `expected_sha256`、`dry_run`、bounded diff，歧义替换默认拒绝。
- 新增 `apply_patch`：解析 unified diff，先校验全部路径/hunk/hash 再写；
  任一文件失败会回滚已写文件；支持 create/delete/dry-run/expected hash。
- 新增 `file_manage`：mkdir/move/copy/delete，dry-run、hash 校验、递归删除
  显式确认；所有路径仍走 canonical worktree jail。
- 新增 `find_files`、`file_info`、`read_files`：递归 glob、hash/MIME/行数/
  symlink/Git 状态、批量区间读取；避免 shell `find`/`cat` 拼接。

### 项目识别与任务执行

- 新增 `project_profile`：检测 Rust/Cargo、Swift/SwiftPM/Xcode、Node/npm/
  pnpm/yarn/bun、Python/uv/poetry/pytest/ruff/mypy、Go、CMake、Gradle/Maven；
  justfile/Makefile recipe 可覆盖默认命令；每条命令带 source/confidence。
- 新增 `run_project_task`：按 profile 运行 build/test/lint/format/typecheck/
  check/custom；支持 package、filter、changed_only、timeout、dry_run；在现有
  shell sandbox 内执行；解析 cargo/swift/xcodebuild/pytest/go/jest 输出为
  `failures[]`（path/line/column/test/message），大输出保留 bounded tail。
- 新增 `affected_tests`：从 changed paths 或 Git base ref 映射测试文件；
  Rust integration tests、Python、Go、Swift、TS/JS 有确定性规则；结果明确
  标记 lexical confidence，找不到时回退完整测试套件。
- 新增只读 `git`：status/diff/log/show/blame/files；不提供 stage/commit/
  branch 写操作，提交与集成分支仍由 runtime/merge queue 拥有。

### 代码智能与上下文

- 新增 bounded lexical code index（缓存 20s，写入/shell 后 eager invalidate）：
  `repo_map`、`find_symbol`、`find_references`、`dependency_graph`、
  `build_context`；所有结果标记 `confidence: "lexical"`，不冒充 LSP。
- `code_diagnostics` 运行检测到的 check/lint 命令并返回结构化诊断；LSP
  backend 尚未实现，显式返回 `LSP_UNAVAILABLE`。
- `build_context` 按 goal 组装 symbol/file/test/profile/git 上下文包，带
  citations 和 token budget；不调用模型、不做 embedding。

### 并行与长驻服务

- 一轮只包含只读 registry 工具时，runtime 以最多 4 个并发执行并保持结果
  顺序；shell、网络、写入、approval、delegation、skill activation 仍串行。
- 新增 `process`：start/list/status/read/write/signal/wait/stop；sandboxed
  stdio、每流 2 MiB ring buffer、每 worktree 最多 8 个、默认 1h idle TTL。
  v1 明确不跨 daemon restart 持久化。
- 新增 `wait_for`：本地 TCP port、localhost URL、process log regex；不再靠
  `sleep` 猜服务是否就绪。
- 新增 `local_http`：仅 localhost/127.0.0.1/[::1]，支持 headers/JSON body/
  local redirects；GET/HEAD 只读，其他方法走 workspace-write risk；secret
  headers 不回声；不注入 ambient credentials。
- `fetch_url` 升级：最多 5 次 redirect，每跳重新做 SSRF/DNS 校验；HTML 走
  readability 文本提取；返回 final_url/title/links/hash；二进制内容显式拒绝。

### 权限与测试

- 新工具加入 role/profile matrix：Manager 保持 code read-only；Verifier 获得
  只读代码智能 + run_project_task/code_diagnostics；coding Worker/Labour 获得
  写、patch、project task、git read、code intel、process、local HTTP；research
  获得只读 code intel + localhost HTTP；generic 保持只读。
- 新增 Rust 单测覆盖 patch 回滚/hash/CRLF/path escape、find/file info/read
  files/file manage、project detection、task parser、git query、code index、
  process lifecycle、local HTTP、并行 read 事件与 structured tool event。
- 上一轮 Rust 测试 451 个（core 365 / protocol 2 / store 70 / providers 14；3 个 live 测试 ignored）；新工具不改变 approval、
  sandbox、write scope、Verifier、capacity、budget 语义。

剩余未实现：web_search、LSP backend、PDF/image/office 读取、
publish_artifact_file、budget_status/task_detail/tool_search、task_control、
data_query，以及 browser/computer GUI 工具。详见
[TOOLING_ROADMAP.md](TOOLING_ROADMAP.md)。

---

## 2026-11-10 Project knowledge sources, citations, skill packs, artifact versions

这一轮把“可检索的项目知识与可复用的工作方式”接入同一个本地 runtime，并给
artifact 增加版本和幂等发布。参考了 SourceWeft 的能力边界和 artifact 安全
设计，但没有复制其实现或引入其运行时。

### Project knowledge sources

- 新增项目级 `sources`：`note` / `file` / `url`，带 collection、labels、
  status、size、SHA-256、revision、chunk/token counts、URI、MIME。
- 原文快照写入 `data_dir/sources/<project>/<source>.json`；SQLite 保存可查询
  投影和 chunk 索引；`vp db-rebuild` 从快照重新 chunk 并恢复 FTS。
- 本地文件只允许项目根内相对路径、canonicalize 后仍在根内、拒绝 `.git`/
  `..`/symlink/非 UTF-8/NUL/大于 2 MiB；URL 复用 DNS 固定、私网阻断、无
  redirect 的受控 fetch，并做 bounded HTML→text。
- 文件夹 import 只处理文本类扩展名，最多 500 个文件，跳过 binary/超大/空
  文件，已有 URI 不重复导入。
- 新增 `source.list/get/add_note/add_file/add_url/import/delete/reindex/
  refresh/search` RPC、`vp sources/source-*` CLI、Preview Sources 面板。
- `source.refresh` 重新读取 file/URL 或从 snapshot 重建 note，revision +1；
  `source.reindex` 从 snapshot 重建 chunks；搜索结果和 UI 均可直接定位 chunk。

### Deterministic retrieval + citations

- `vp-core::sources` 做 heading-aware chunking：Markdown heading 栈、fenced
  code 保护、target/max/overlap、字符边界、chunk 上限 500；chunk 偏移、
  heading path、token 估算与稳定 id。
- `source_chunks_fts` 是 FTS5 external-content 索引；查询先 all terms 再 any
  terms，CJK/短查询/FTS miss 走 bounded LIKE fallback，按字面出现次数和
  heading 命中排序。默认 8、hard cap 50。
- Agent 工具：`search_sources` / `read_source` / `list_sources`（只读）。
  System prompt 注入 bounded source catalog；完整内容按需读取。
- 每次 agent run 一个 `CitationRegistry`；第一次使用的 chunk 分配 `c1..cN`，
  重复使用复用 key。Tool 输出 `[cN]`，system prompt 要求精确引用。
- `agent.message` payload 持久化 citations（source/chunk/heading/excerpt/score/
  origin）；`session.citations` 直接从事件派生，避免第二投影漂移；
  `vp citations` 和 Preview Sources → Citations 可检查。
- Stage assistant bubble 渲染 inline `[cN]` link 和 source strip；citation
  sheet 显示快照 excerpt，即使 source 后续刷新/删除仍可审计。

### Project skill packs

- 项目级 `skills`：name/slug/description/when_to_use/version/instructions/
  tool_allow/tool_deny/profiles/roles/enabled/source/sha256。
- `SKILL.md` import 支持 YAML frontmatter（name/description/when_to_use/version/
  tools/profiles/roles），128 KiB 文件上限；也支持 Settings 手动创建/编辑。
- `skill.list/create/update/import/set_enabled/delete` RPC、`vp skills/skill-*`
  CLI、Settings → Skills 面板；skill 进入 project manifest 与 `db-rebuild`。
- System prompt 只注入匹配 role/profile 的 enabled skill catalog（最多 24 条
  / 4,000 chars）；`use_skill(name)` 才加载完整 instructions。
- 一次只激活一个 skill；激活后下一轮 tool schema 过滤，且每次 tool execution
  立即检查 allow/deny。Deny 永远优先，allow 只能收窄，不能授予角色没有的
  工具；approval/sandbox/budget/write scope 不变。`use_skill` 始终可用以便切换。
- Stage composer 的 wand 菜单可插入 skill 提示；agent 仍通过 `use_skill` 激活。

### Artifact versions + idempotent publication

- `artifacts.version` 从 1 开始，新增 `artifact_versions` 版本行；inline
  artifact 更新支持 `artifact_id` + `expected_version` 乐观并发保护，
  写 `artifact.version_published` 事件并保留旧版本。
- `artifact.restore` 把旧 inline 版本恢复为新版本，写
  `artifact.version_restored` / `restored_from_version`，不重写历史。
- `publish_artifact` 支持 session-scoped `request_key`；重复 key 返回第一次
  提交的 artifact，`artifact_requests` 保存 winner，避免 retry 产生重复。
- 文件 artifact 仍不可变（blob 与内容寻址 GC 边界），这是明确的限制。
- Preview artifact card 显示 `vN`、版本历史 sheet、当前标记和 Restore；
  CLI 增加 `artifact-versions` / `artifact-restore`。

### Collections, bounded diff, citation audit, skill usage

- Source 增加 nullable collection 与 labels；`source.collections` 聚合每个
  collection 的 source/chunk/byte/token/label，`source.update` 一次更新
  title/collection/labels 并同步 durable snapshot；`source.search` 与
  `search_sources` 支持 collection/label filter，FTS 和 literal fallback 使用
  同一套过滤；CJK/mixed-script 查询会把 FTS 与 literal 结果融合，而不是直接
  放弃一侧。
- 新增 `vp-core::textdiff`：CRLF/CR 归一化、bounded Myers O(ND)（edit cap
  512）、输出行 cap（默认 4,000 / 硬上限 20,000）、超限时显式
  delete-all/insert-all fallback；hunk 带 old/new 行号和 context，summary
  计数与 truncation 标记不因渲染截断而丢失。
- `artifact.diff` 比较两个 inline version，或某个 version 与 current；
  文件 artifact 明确拒绝（内容寻址 blob/GC 边界）。`vp artifact-diff` 输出
  unified-style diff，Preview 版本历史增加 Diff sheet，按行显示旧/新行号、
  add/delete/context 配色和 truncated 提示。
- `session.citation_audit` 从 `agent.message` 事件派生 cited/uncited message、
  total citation、distinct source、dangling `[cN]` marker、unused citation；
  `vp citation-audit` 与 Preview Sources → Citations 展示审计条。它是审阅
  辅助，不声称语义事实核查。
- `use_skill` 成功激活时写 `skill.activated` event（name/slug/version/role/
  profile/tool policy/task）；`skill.activations` 从事件派生当前 session 的
  激活历史，Settings → Skills 显示最近激活。
- 修复 context limit 的双重扣减：`context_limits` 只预留 output + 1,024
  safety；`estimated` 已包含 system/tool tokens。手动压缩且摘要失败时 trim
  到 hard limit 的一半，确保显式操作仍创造 headroom。
- Rust 新增 textdiff / collection / scoped search / artifact diff / citation
  audit / skill activation 回归；Swift 新增 collection/activation/diff/audit
  decode 与 UI 状态。

### Unlimited session budget mode

- `Session.unlimited`（默认 false）成为显式、持久、事件驱动的预算模式；创建时
  `unlimited: true` 不允许同时声明 token/cost/time 数值，避免静默忽略。
- `session.budget.set` 可在运行中切换；engine 为每个 session 保存共享
  `Arc<AtomicBool>`，运行中的 `SessionBudget` 在下一个 turn/tool 边界看到变化，
  daemon 重启后以持久字段为准。
- unlimited 绕过 session token/cost/time、TeamPlan task/department token/cost、
  project shared pool、pre-flight reservation 与 budget stop；不绕过 capacity、
  approvals、sandbox、Verifier、context window、max turns、provider timeout、
  pause/cancel。数字预算会保留，关闭 unlimited 后恢复原来的限额。
- 创建事件写 `unlimited` / `budget_mode`；切换写
  `session.budget_mode_changed`，`session.replay`/repair/rebuild 与 bundle
  export/import 都覆盖该字段。
- UI：New Session 的 `Unlimited budget` 开关（开启时禁用三个预算输入并提示
  bypass 边界）、Settings → Providers → Session defaults 默认开关、Stage
  session menu 切换、Stage 用量显示 `unlimited budget`。
- CLI：`vp session-new --unlimited`、`vp session-unlimited <session>
  [--enabled false]`。
- 新增 `SessionBudget` 共享 flag 单测、零 headroom 会话端到端测试、store
  round-trip/event 测试、replay/repair 与 bundle 测试、Swift decode 测试。

### 验证

- 新增 Rust 测试：source chunking/HTML/query、source store/search/snapshot、
  source file traversal/import/refresh、citation event→`session.citations`、
  skill frontmatter/CRUD/catalog/tool narrowing、artifact version/conflict/
  restore/request-key、rebuild 恢复 source/skill。
- 新增 Swift 测试：Source/Skill/Citation decode、transcript citation attach、
  settings section count、artifact/citation UI 兼容。
- 当前测试：Rust 419（core 333 / protocol 2 / store 70 / providers 14；另有
  3 ignored live），Swift 110；以最终 `just test` 输出为准。
- 文档：ADR-0129（sources/citations）、ADR-0130（skills）、ADR-0131
  （artifact versions/idempotency）、ADR-0132（bounded diff/citation audit/
  source collections/context-limit fix）、ADR-0133（unlimited budget mode）。

---

## 2026-11-10 Standalone task inbox + autonomous dispatch + workspace search

这一轮补齐了“没有 TeamPlan 的 orphan task”路径，并把 Preview 文件面从
“打开时遍历整个 worktree”改成按目录懒加载、带内容搜索和行号跳转的可靠浏览器。
所有新增调度都是确定性的，不引入隐藏模型路由。

### Task inbox / autopilot

- 新增项目级 `intake_tasks`：title、instructions、profile、kind、priority、
  write scope、acceptance、intake 依赖、token/USD/time budgets、labels、
  origin、attempts/max attempts、next_attempt_at、linked session/task、
  last_error、result summary。SQLite schema 带增量迁移，并进入 project
  manifest / `vp db-rebuild` 恢复路径。
- 新增 `intake.list/create/update/dispatch/cancel/retry/delete` RPC 与
  `vp intake*` CLI；`intake.update` 只允许非 active task，保存后重新排队并把
  attempts 归零。
- 每个 intake item 派发时合成并复用正式校验的 one-department/one-task
  TeamPlan（任务 id `T1`），然后走正常 session/worktree、Worker、Verifier、
  merge queue、write lease 与预算路径。不是第二套执行引擎。
- `TaskSchedulerPolicy` 改为 default-on：计划 resume、intake include、
  `max_intake_parallel`（1–10，默认 2）、cooldown；显式 DB policy 可关闭，
  `VERLINPARK_TASK_SCHEDULER=0` 是全局 opt-out。手动 Run now 可越过开关和
  并发 cap，但仍受依赖、预算、容量、write lease、Verifier 约束。
- Intake 依赖是项目级 DAG：只允许同项目已有 task，最多 20 个；校验缺失、
  自依赖和 edit 形成的环；只有依赖全部 completed/skipped 才可自动或手动派发；
  依赖被 cancel 或 final failure 时 queued dependents 进入 blocked，retry 后
  重新排队，仍有非终态 dependent 时拒绝删除依赖。
- 调度顺序：task priority + age + orchestration retry boost，再按 enqueue
  time/id，平局优先不同 project 的 round-robin。`scheduler.status` /
  `vp scheduler` / Manage Dash 展示 session cap、plan/intake occupancy 与
  每项目有效 policy，只读、不产生事件。
- `reconcile_intake_tasks` 每个 tick 和启动时把 session/plan task 终态映射回
  intake；失败按 orchestration backoff 写 `next_attempt_at`，绝不越过
  `max_attempts`。daemon restart 把 dispatching/running intake 标为 failed，
  `db-rebuild` 也做同样降级，避免悬挂 running。
- Manage Dash → Team & Tasks 新增 Task Inbox 卡片：创建/编辑、依赖选择、
  run/cancel/retry/delete、打开 session、轮询活动状态；Task Scheduler 卡片
  显示实时 occupancy 与 intake 并发控制。

### Workspace browser / content search

- `workspace.list` 单目录分页（默认 500 / 上限 2,000；20,000 entry 安全
  cap），只返回 dirs-first 的一层；拒绝 absolute/`..`/symlink/`.git`。
  Swift `WorkspaceDirectoryState` 只在展开目录时加载，折叠保留缓存，Refresh
  清空；根目录按 session 加载一次。
- `workspace.grep` 是 bounded literal search：1–200 字符、可选相对目录、
  默认 case-insensitive、跳过 `.git`/symlink/>2 MiB/NUL/非 UTF-8、默认
  200/hard cap 1,000，返回 `files_scanned`/`truncated`。不编译 regex。
- Files panel 增加 Names/Contents 切换、按文件分组的结果、行号/preview；
  点击匹配打开文件并跳到对应行。两个模式都 220ms debounce、取消感知。
- 新增 `WorkspaceCodeEditor`（NSTextView + NSScrollView + 行号 ruler），
  保持 SwiftUI binding、editable/read-only、find、按 reveal token 滚动/选中；
  ruler 只画可见行片段，wrapped line 不重复编号。
- 新增 `VPCloseButton`（粗体 X、可见圆形表面、24–28pt hit target、hover
  放大、accessibility label），替换 Files tab 和 Collab inspector 的小关闭
  按钮；tab strip 仍保留未保存改动确认。

### 验证

- Rust：新增 scheduler/intake/store/agent/grep 测试，覆盖 atomic claim、
  attempts 上限、cancel/delete/reconcile、依赖 gate/cycle、默认 policy、
  manual dispatch、end-to-end Worker+Verifier、scheduler.status 与 grep
  的路径/大小写/二进制/cap 行为。
- Swift：新增 intake/scheduler/grep decode 兼容测试；`xcodebuild test` 通过（107 tests）。
- 当前总量：Rust 381（core 304 / protocol 2 / store 61 / providers 14；另有 3 ignored live），Swift 107。
- 文档：ADR-0127（task inbox/autopilot）与 ADR-0128（lazy browser/search）。

---

## 2026-11-09 多智能体编排硬化切片

这一轮把“多 Agent 协作”从事件展示推进到可配置、可恢复、可审计、可操作的编排层，重点不是增加一个模型，而是让 runtime 对团队状态负责。

### 编排控制器

- 项目级 `OrchestrationPolicy`：自动重试、最大尝试次数、指数退避、重试优先级提升、依赖失败策略（block/cancel/retry）、耗尽后升级、自动解除 blocker。
- `plan_tasks.next_attempt_at` 持久化重试门；`plan_task.retry_scheduled` / `blocked` / `unblocked` / `cancelled` 事件进入 task 投影、replay、repair 和 bundle/db-rebuild。
- 确定性控制器动作：retry / block / unblock / cancel / escalate / resolve_blockers；每个动作写 `orchestration.decision`，不调用模型、不做模型路由。
- 任务完成时立即运行控制器；daemon tick（`VERLINPARK_ORCHESTRATION_TICK_SECS`，默认 20s）补跑重启后到期重试和失败/阻塞 session。
- session token/USD 预算耗尽时抑制重试并升级，避免用用户已耗尽的预算继续循环。
- `orchestration.preview` 返回与 `advance` 相同的动作但不落库；Collab Ops 先预览再显式 Apply。
- `orchestration.overview` 聚合最近 TeamPlan session 的 attention/running/blocked/failed/retrying/merge-conflict 指标，供 Manage Dash Mission Control。
- CLI：`vp orchestrate <session> [--dry-run]`、`vp orchestration-preview`（通过 `orchestration.preview`）、`vp orchestration-overview`、`vp orchestration-policy[-set]`。

### 持久协调与计划修订

- `coordination_notes` / `orchestration_decisions` SQLite 投影：事件 + 投影原子写入；长 session 不再因 5,000 event 窗口丢失 blocker/decision。
- `unblock` 按 note id 或 task id 解析，`resolved_at` 使用事件时间，replay 可逐字段比较。
- 定向 coordination note 会进入目标 agent 的 durable mailbox；Plan Worker brief 包含：
  - 直接发给它的 note；
  - 自己 task 的 note；
  - 最近的共享 handoff/decision/escalation；
  - 未读 mailbox 摘要（读取时标记 read）。
- `team_plan.revision` 返回历史 revision 的完整 plan；`team_plan.restore` 以新 revision 恢复历史 plan；`team_plan.task_edit` 只改一个 task，并复用 active/completed task 保护。
- `SessionReplayReport` 增加 `notes_match` / `decisions_match`；`session.replay --repair` 和 bundle import 从事件重建两张投影。
- Collab Ops 增加 Coordination Inbox、Plan Revision 详情/恢复、Task Editor、blocker resolve/reply、preview/advance 与 policy editor。

### 运行时租约

- `runtime_leases`（lease_key/owner/kind/session/heartbeat/expiry）跨进程 SQLite 租约。
- Leader prompt run 和 plan-run（scheduler/resume）都获取 `session:{id}` 租约（TTL 180s，TTL/3 心跳）；释放写 `session.lease.released`，崩溃后 TTL 过期可接管。
- `runtime.leases` / `runtime.leases.sweep` / `vp leases` / `vp leases-sweep` / Manage Dash Runtime leases 卡片。
- 集成阶段额外持有 `integration:{session}` 租约；`process_merge_entry` 在 merge 前记录 `pre_merge_commit`，daemon 重启时对 clean worktree 自动 reset 到该 commit（`merge_queue.recovered`），dirty worktree 只记录 `recovery_skipped`，不覆盖用户改动。Live E2E 已确认 merge queue 返回非空 `pre_merge_commit`，merge 后 `runtime.leases` 清空。
- 现有 data-dir 实例锁仍保留；租约不冒充分布式 fencing。

### 测试与验证

- Rust：新增 orchestration 纯函数/控制器测试、store 投影测试、Engine 控制循环/preview/overview/lease/revision/replay-repair 测试；总计 358 active（core 286，protocol 2，store 56，providers 14；3 ignored live）。
- Swift：新增 snapshot/preview/lease/overview/revision 解码、graph orchestration 状态、policy、task filter 测试；总计 104。
- Live DeepSeek E2E（2026-11-09）：provider probe 成功；单 Leader 写文件成功；真 TeamPlan（1 Manager + 2 Workers + 2 Verifiers）并行完成 T1/T2，两个 commit 经 Verifier 后进入 merge queue 并以 `--diff-check` 合并到 session branch；`orchestration.preview` 对完成 session 返回空动作；对 completed task 的 `task_edit` 被安全拒绝；`coordination.note` blocker/unblock、mailbox、`team_plan.restore`、`replay`/`repair` 均实测通过。

### 仍未实现

- Manager review 不是强制 gate；verifier gate 仍然是合并前唯一必需评审。
- 自动重试只覆盖 failed task；不自动创建新 plan task，也不自动重新规划。
- Runtime lease 不是完整分布式调度/fencing；daemon 仍假设一个 data-dir 一个实例。
- 没有 GUI/browser agent 工具，`ComputerLease` 仍未实现。
- 外部 ACP agent 仍是受信任二进制；不提供 credential/network sandbox。

## 2026-11-09 体验、上下文与权限修订

这一轮处理真实使用反馈，不再只增加编排能力。

### Collab / Preview / Manage Dash
- Collab 顶部 Graph/Ops 改为整行分段控件，不再出现 “G…”/“O…”。
- 图页底部新增实时 Live strip：运行中的 Agent、最近 tool/coordination/task/merge 活动与相对时间。
- Ops 改为 Overview / Board / Inbox / History 四个页签；主命令只保留 Run next、Preview、Coordinate 和 More 菜单，减少首屏卡片与按钮。
- 缩放默认 100%，每次 5%，按 5% 吸附；点击百分比立即回到 100%。宽屏 sheet 同样处理。
- Preview 默认 Showcase（Agent 成果白板），展示 published artifacts；Changes/Files/Plan 为主分类，History/Queue/Mailbox/Cost/Console/Terminal/Trace 收进 More。
- Files 面板改为递归文件夹树 + 浏览器式文件标签页；每个标签独立 draft、dirty、save/reload、关闭确认。文件夹默认折叠（chevron 可展开/收起，支持 Expand all / Collapse all），只渲染当前展开分支，避免一次渲染整个 worktree；筛选时自动展开匹配路径。
- Manage Dash 默认只显示 Overview / Inbox / Team & Tasks / Usage；其余高级段通过 “Advanced sections” 开关显示。

### Provider / 首次使用
- Providers 首屏改为预设优先：DeepSeek / OpenAI / Anthropic / LM Studio / Ollama / Custom；自动填 base URL、model、context window。
- 常用模型族自动推断 context；API key 是远程 provider 唯一必填项。
- Role overrides、team/global capacity、base URL、context override、session defaults 收入 Advanced。
- 新增 first-run Setup Wizard：连接模型 → 选择项目 → 完成；可 Skip，可从 Settings → General 重新打开。
- 新安装默认是 smart approvals、Verifier gate、确定性 Integrator、默认团队 cap 和 200k session budget，不要求先配置高级项。

### 权限与对话
- 修复 `$()` / backtick 命令替换被一律判为 host_state 的误报：内部命令递归分类，常见 `$(cat file)`、`$(git rev-parse HEAD)` 不再触发审批；危险内部命令仍升级。
- 新增项目级 `approval_grants`（tool + path prefix + include_children）；审批卡支持 “This file / This folder and subfolders”，Settings 可查看/删除。
- smart 模式仍只对 host/destructive 请求人工；workspace 写和常规构建/测试不打断。
- Transcript 不再记录 routine tool（read/write/grep/todo/fetch/remember/recall/coordinate/team_status/mailbox/artifact）成功调用；错误仍显示，完整审计仍在事件流。
- ACP permission 也检查 approval grant。

### 上下文与长期记忆
- 角色化 context 策略：Leader/Manager 使用 summary + rolling window；Worker/Labour/Verifier 使用 provider-free rolling window。
- compaction 对所有角色运行，不再只覆盖 top-level；hard limit 压力下保留窗口可降到 2 条消息，summary 保留。
- 手动 compaction 在 summary provider 失败时回退 trim，不再留下 “already running” 状态。
- 完成 plan task 自动写入 `task_result` project memory（按 title 幂等）；system prompt 自动注入相关长期记忆，Plan Worker 额外获得 task-specific memory brief。
- 记忆仍通过 SQLite/event 持久化，受项目 memory retention 策略管理。

### 协作倾向
- Leader prompt 明确：非平凡、多文件、多步骤或需要验证的工作优先提交 TeamPlan 并 run_team_plan；只有真正小任务或用户明确要求不用团队时才直接执行。

## 当前可用的能力

| 能力 | 状态 | 说明 |
|---|---|---|
| Leader Agent | ✅ | 流式对话、工具调用、审批、session 预算、取消、todo 计划 |
| Context usage | ✅ | 每次 top-level provider call 前写 `context.usage`（estimated/window/threshold/hard limit/messages/calibration）；provider 报告 usage 后写 `context.measured`（heuristic estimate vs actual input/output/raw ratio/calibration/samples/model）；upward-only EWMA calibration（1.0–2.0，按 model/session 持久化）用于后续 context 估算、compaction 判断和 summary transcript budget；`session.context` / `vp context` 返回 usage + last compaction + last measurement；Stage header 显示 `ctx used/threshold`，超 threshold 变橙色；点击打开 context popover（window/threshold/hard limit/messages/estimate-vs-actual/最近 compaction/手动 compact）；来源为事件，replay/CLI 可查 |
| Context compaction | ✅ | 按模型 context window 自适应：`VERLINPARK_CONTEXT_WINDOW` 默认 128k（0 关闭），`RoleModelConfig.context_window` 可按角色覆盖；hard limit = window - output - system/tools - 512，summary threshold = 75% hard limit，`VERLINPARK_COMPACT_AFTER_TOKENS` 可显式覆盖；threshold/hard-limit 比较计入 system/tool tokens（与 provider request 一致），并应用 provider usage calibration；每个 top-level turn 前检查；context 估算按 4 ASCII chars/token + 1.5 non-ASCII tokens/char，summary transcript 也受模型窗口约束；summary + retained tail 为主，失败/仍超 hard limit 时按 user/assistant 安全边界滚动裁剪；`context.compacted` 记录 `mode: summary|trim` + `through_message_id`，原消息保留；usage 记为 `compaction`；`session.compact` / `vp compact` / popover 可对 idle/failed/cancelled/landed session 手动强制 compaction（同一 summary/trim pipeline，运行中/暂停/等待输入拒绝）；不做 compaction checkpoint/resume；session checkpoint/fork 见 ADR-0101 |
| Provider 流可靠性 | ✅ | 启动前 transient retry；无任何输出前最多 3 次 stream attempts（含首次）；partial failure/cancel 保留 `partial: true` message 并结算 provider usage 或估算 usage；partial 后不 replay；`agent.probe` 返回 chunks/first-token/done；真实 OpenAI/Anthropic/local live tests 默认 ignored |
| Session worktree | ✅ | 每个 session 独立 Git worktree + 分支；项目根只读 |
| Session checkpoint / fork | ✅ | `session.checkpoint` / `vp checkpoint` 在预期 branch + 非运行 session 上记录 snapshot commit、dirty flag、active conversation 的 summary/start/through message ids、message count、label；dirty worktree 通过临时 index 把 tracked + untracked（非 ignored）变更写成一个 checkpoint commit（`refs/verlinpark/checkpoints/*` 保持可达），不移动 source HEAD/index；`session.fork` / `vp fork` 从 checkpoint commit 创建新 session/worktree/branch，复制 source budgets/priority 和 active conversation（summary + tail），重建 assistant/tool display events，seed Leader，写 `session.forked` lineage；不复制 plan/todos/merge queue/approvals/usage，source 不变；Stage「Fork Session…」可选择当前 worktree snapshot 或历史 checkpoint（dirty checkpoint 会标记）；`session.checkpoint.delete` / `vp checkpoint-delete` 用 tombstone 隐藏并删除 snapshot ref；`session.checkpoint.prune` / `vp checkpoint-prune` 支持 `older_than_days` / `keep_latest` / dry-run；Manage Dash 列出并删除/prune；项目级 `CheckpointRetentionPolicy`（默认关闭、30 天、keep 5，最多 365 天/100 个）+ daemon sweep（`VERLINPARK_CHECKPOINT_SWEEP_SECS` 默认 3600，0 关闭）自动 prune；`session.lineage` / `vp lineage` 返回 parent/siblings/children；`session.compare` / `vp compare` 比较同项目两个 session branch 的 committed diff（numstat + patch cap 200k chars）；`session.fork.merge` / `vp fork-merge` 可将 direct child fork branch `--no-ff` merge 回 clean source，冲突 abort 并返回 paths，diff check/可选 integration command 失败 reset hard；`session.fork.tree` / `vp fork-tree` 返回 depth ≤32、nodes ≤200 的递归 fork tree；`project.fork.forest` / `vp fork-forest` 从 session.created parent metadata 构建 project forest（depth 32 / nodes 500 cap、roots/total/checkpoints）；`project.fork.audit` / `vp fork-audit` 检查 missing parent/link/child/checkpoint commit/ref/tombstone ref，`project.fork.repair` 回填 missing fork link、重建/删除 checkpoint ref；`session.checkpoint.stats` / `vp checkpoint-stats` 报告 checkpoint/ref/commit bytes/unique blob bytes；`session.checkpoint.diff` / `vp checkpoint-diff` 预览 current HEAD 到 checkpoint 的 tracked numstat + capped patch + clean flag；`session.checkpoint.restore` / `vp checkpoint-restore` 在 session idle/clean 且 branch 匹配时把 worktree/branch `reset --hard` 到 checkpoint commit，记录 previous/restored commit，不恢复 conversation/plan；Manage Dash Fork lineage + Project fork forest 卡 + Preview/Restore/Delete 菜单；见 ADR-0101/0102/0103/0104/0105/0106/0108/0111 |
| 四层组织 | ✅ | Leader → Manager → Worker → Labour；严格链路，Manager 必须有部门 title |
| Agent profile | ✅ | coding / research / verification / generic；决定工具集与 prompt；Verifier 在 isolated detached clone 中运行 |
| ACP 外部 Agent | ✅ | `acp.agent.*` / `vp acp-*` / Settings ACP；Leader/Manager 用 `delegate_acp` 委派外部 stdio agent；Worker slot、task worktree、global capacity/write lease、Seatbelt 写沙箱 + scratch HOME、MCP 传递（stdio 总是传递，HTTP/SSE 仅在 agent capability 支持时传递）、permission→approval、timeout/cancel、Verifier/Integrator 全链路；probe 在隔离 scratch cwd 中初始化且不发送 prompt |
| TeamPlan | ✅ | Leader 定义 departments / Manager titles / profiles / task DAG / task priority（-100..100）；runtime 校验结构、依赖、优先级和 scope 语法并持久化 |
| 多智能体编排 | ✅ | 项目级 OrchestrationPolicy（重试/退避/依赖失败/升级/blocker 自动解除）；持久 `next_attempt_at` 重试门；确定性 controller（retry/block/unblock/cancel/escalate/resolve_blockers）；plan task 完成 + daemon tick 双入口；预算耗尽抑制重试；`orchestration.preview/advance/overview`；持久 coordination/decision 投影、定向 mailbox 交付、revision detail/restore、单 task 编辑；见 ADR-0121/0122 |
| Manager 圆桌 | ✅ | `deliberate_team_plan`，1–3 轮，只读，后一轮看到前一轮所有 peer positions；Collab 显示按 round 分组的 Manager 立场卡片 |
| 自动派发 | ✅ | `run_team_plan` 按依赖批次执行 ready tasks；ready task 按 priority desc + id 排序；同批筛选不重叠 scope；Manager 懒创建；失败阻塞依赖；batch abort 时先结算同批全部 task（cancelled/blocked），不留下 running 投影；`session.plan_resume` / `vp resume-plan` / Preview Resume plan 可跳过 completed task，重跑 unfinished task |
| Task worktree | ✅ | Worker 独立 task worktree/branch；Labour 继承 Worker worktree；resume 复用/重新 attach 已有 worktree 和 branch，base 使用 merge-base，已有 commit 可重新进入 Verifier/Integrator |
| 并行 Worker | ✅ | `delegate_many` / plan batch 并发；两边都校验 write scope 不重叠；空 scope 或重叠 scope 的 plan task 串行执行 |
| Verifier gate | ✅ | 独立 Verifier；`submit_verdict`；approve 才合并。Verifier 无 write/edit 工具，运行在 Worker commit 的 isolated detached clone 中；clone 内 tracked diff 仍会被检查并拒绝；审批卡会提示 |
| Merge queue | ✅ | Verifier-approved commit 入持久队列；`merge_queue.list` / `vp queue` / Preview → Queue；状态 queued/merging/checking/merged/conflict/failed/interrupted |
| Integrator gate | ✅ | 确定性 merge：`--no-ff` + `git diff --check` + 可选 `VERLINPARK_INTEGRATION_COMMAND`；失败 reset 到 merge 前 commit；冲突 abort 并保留 Worker 分支 |
| Queue retry | ✅ | `merge_queue.retry` / `vp retry` / Queue UI：conflict/failed 先 rebase 到当前 session branch，再重新 merge；attempt +1 |
| Conflict resolution | ✅ | `merge_queue.resolve` / `vp resolve` / Queue UI Auto-resolve：resolver agent 在 Worker worktree 解决 rebase 冲突；runtime 检查 markers、完成 rebase、独立 Verifier 复核、再走确定性 Integrator；失败回到 conflict |
| Auto-resolve policy | ✅ | 项目级 `IntegrationPolicy`：默认关闭；`max_auto_attempts` 0–5；`max_resolve_tokens` 1000–10M；daemon watcher 在 session idle / 启动时扫描 conflict，持久 attempt 计数 + per-resolution token cap；RPC/CLI/Manage Dash |
| Landing | ✅ | `session.land` / `vp land` / Preview → Land：clean + default branch 检查后 `--no-ff` 合入项目默认分支；不 push、不建 PR |
| PR flow | ✅ | `session.pr` / `vp pr` / Preview → Open PR / MR：preflight origin，GitHub 用 `gh auth status` + `gh pr create`，GitLab 用 `glab auth status` + `glab mr create`（origin 含 gitlab 自动检测，`VERLINPARK_PR_PROVIDER` 可覆盖）；push session branch，CLI 失败会明确报告 branch 已 push |
| Queue recovery | ✅ | daemon 重启把 queued/merging/checking entry 标为 interrupted 并补事件；interrupted 可 rebase+retry |
| Diff / commit | ✅ | base..worktree diff、显式 commit、discard、session committed 事件；Preview Changes 解析 unified diff，按文件选择并显示 +/- 行数 |
| Shell 写入沙箱 | ✅ | macOS Seatbelt（`sandbox-exec`）：只允许写 worktree、对应 Git 元数据、per-agent scratch 和 `/dev/null`；拒绝 common hooks/config 与 worktree `config.worktree`；`.git` 指向校验；scratch 承载 TMPDIR/构建缓存；env allowlist 不继承 provider/daemon secrets；常见 credential/state 路径 read-deny；timeout/cancel 杀整个 process group；项目级 `ShellPolicy` 可拒绝网络、追加 read-deny，并可 opt-in `restrict_home`（HOME 内容默认拒绝，只允许 worktree/scratch/Git 元数据、常见 toolchain/cache 与 `.gitconfig`/SSH config/known_hosts）或 `read_jail`（进一步拒绝 HOME parent 通常是 `/Users` 和 `/Volumes`，保留 worktree/scratch/Git/toolchain/系统路径）；HOME metadata 允许以支持路径遍历；sandbox 不可用时 fail closed；System 路径、`/private/tmp`、`/private/var` 等仍可读，network allow 仍可外发 |
| 预算 / 取消 / 暂停 | ✅ | session token reservation + provider usage 结算；TeamPlan 可声明 department/task token/USD budget 树；daemon-wide `BudgetRegistry` 在 turn 前原子 grant task+department 最紧 output budget（token + USD reservation，RAII 释放），并按 ledger 复查；task/department 超限只 block 该任务，session 超限仍失败；session 和 project pool 用量到 80% 时各发一次 `agent.budget_warning`；无 usage 端点使用 `estimated: true` 估算；Stop、CLI cancel、崩溃恢复；`session.pause` / `session.resume` / `vp pause` / `vp resume` 在 turn/tool 边界协作式暂停并继续同一 run |
| 审批 | ✅ | 写/Shell 审批；事件带发起 Agent；Chat Approve/Deny；Manage Dash “Approvals” 跨 project 汇总 pending、显示 session goal、可直接 Approve/Deny |
| 中途提问 | ✅ | `ask_user` tool（Leader/Manager/Worker/Labour，非 Verifier）+ `question.requested/answered/cancelled/expired` 事件；session `waiting_input`；Chat 选项/自由文本、`question.list`/`question.answer`、`vp questions`/`vp answer`；Manage Dash “Questions” 跨 session inbox；`VERLINPARK_QUESTION_TIMEOUT_SECS` 默认 1800（60–86400）；replay/repair/bundle |
| 可观测性 | ✅ | agent/tool/approval/plan_task/manager.roundtable/merge_queue/integrator/landing/PR/mailbox/artifact 事件；Collab roster；Preview Plan/Changes/Queue/Mailbox/Cost/Trace；`server.doctor` / `vp doctor` 检查 DB、权限、project root、worktree、event mirror、sandbox、provider，Manage Dash 有 Doctor 与 worktree cleanup 卡片；Rail Notifications 聚合 approval/task/integration/session failure，支持 unread badge、Dock badge、Mark all read、open session，并通过 UserDefaults 持久化最多 100 条 |
| Git history | ✅ | Preview → History + `vp history` / `vp show`：read-only `git -C <worktree> log/show`（200 commits、4–40 hex hash 校验、200 KB patch cap、stat+patch、refs/author/date）；不提供 checkout/reset/rebase |
| Workspace files | ✅ | Preview → Files + `vp files` / `vp file` / `vp write-file`：session worktree tree（.gitignore、跳过 .git、5000 entries/depth 20、truncated）+ 单文件读取（相对路径 canonicalize jail、拒绝 `..`/absolute/.git/symlink escape、512 KiB 文本 cap、binary 1 KiB hex preview、sha256/editable）+ 文本编辑（expected_sha256 冲突检测、atomic temp+rename、`workspace.file_saved` 事件、dirty/reload 确认）；binary/truncated/超大只读 |
| Terminal | ✅ | Preview → Terminal + `vp terminal`：daemon-owned PTY（`portable-pty`）、sandbox-exec + `/bin/sh -l`、base64 raw bytes、resize、512 KiB ring + dropped、process-group kill；SwiftTerm 1.10.1 渲染；与 Console 分开；输出不持久化 |
| Console | ✅ | per-session line-oriented `/bin/sh -s`，run 在同一 session worktree 的 Seatbelt write sandbox 内；`console.open/write/read/signal/close` / Preview → Console / `vp console` 一次性执行；stdin/stdout/stderr streaming chunks，256 KiB ring buffer + dropped 计数、64 KiB write cap、200 chunks/read；int/term/kill + process-group cleanup；不是 PTY，不支持 TUI/raw mode；输出不持久化 |
| MCP | ✅ | global MCP server configs（`stdio` / `http` Streamable HTTP / `sse` legacy HTTP+SSE；name/transport/command/args/env/url/headers/enabled）；`mcp.server.list/add/update/remove/probe` / `mcp.tools` / `mcp.call` / `mcp.resources` / `mcp.resource.read` / `mcp.prompts` / `mcp.prompt.get` / `vp mcp-*` / Settings → MCP add/edit/probe/inspect；每 server 一个 persistent session，initialize 后复用、串行调用、idle 300s 回收（`VERLINPARK_MCP_IDLE_SECS`）、config 变更失效；stdio process group 清理，HTTP session id + `MCP-Protocol-Version` + DELETE，legacy SSE endpoint event + same-origin POST；tools/resources/templates/prompts cursor 分页（50 页/2000 items）、读操作可重连一次、call 不重试；60s timeout、8MiB HTTP/SSE body/event cap、2MiB stdio line cap、env allowlist；HTTP 只允许 http/https、same-origin redirect/endpoint、敏感 header 必须 `${ENV_VAR}` 展开且不落库/不日志；server-initiated sampling/roots 以 -32601 拒绝；agent generic `mcp` tool（tool call 需 approval；resources/prompts 只读）；Leader/Worker/Labour 启动时把最多 32 个 MCP tools 作为 `mcp_<server>_<tool>` 动态 schema 注入（Manager/Verifier 不注入，call 需 approval）；binary resource 只报告长度；无 standalone server notification stream/sampling |
| Project memory | ✅ | `MemoryItem`（kind/title/body/tags/session/agent）+ `remember` / `recall` agent tools；recall 跨 project 内所有 session；`memory.list` / `memory.create` / `memory.delete` / `memory.prune` / `memory.policy.get` / `memory.policy.set` / `vp memory` / `vp remember` / `vp memory-delete` / `vp memory-prune` / `vp memory-policy` / `vp memory-policy-set` / Manage Dash Project memory（删除 + 30 天 prune + opt-in retention policy）；`memory.created` / `memory.deleted` 事件参与 replay/repair，bundle 包含 memories；FTS5 外部内容索引 + LIKE fallback；daemon 每小时 sweep enabled policy（`VERLINPARK_MEMORY_SWEEP_SECS`）；无 embedding |
| Mailbox / artifacts | ✅ | session-scoped typed messages（unread/read、sender/receiver、kind、body、JSON payload）+ text artifacts（≤100KB）+ content-addressed zstd binary blobs（≤5MiB，SHA-256/path，跨 artifact 去重，refcount 删除，按需 materialize）+ legacy artifact event backfill；agent tools `send_message`/`read_mailbox`/`publish_artifact`/`list_artifacts`/`read_artifact`；RPC/CLI/Preview Mailbox；artifact 预览支持图片、64KB 文本、1KB hex/ASCII dump；bundle export/import（binary base64）；项目 artifact policy（max bytes/age/count、auto GC）+ manual GC（`bytes_freed` 为实际释放的物理字节）；项目 mailbox policy（max age/count、delete_unread、auto_gc）+ manual/auto oldest-first GC，默认保护 unread |
| Event consistency | ✅ | session status / usage / agent status / team plan / todos / messages / merge queue / agent roster / approvals / usage ledger / mailbox / artifacts / memories / questions / task queue / recovery 使用 event+projection 原子事务；`session.replay` 比较 plan task-DAG 队列（status/attempts/priority/deps/scope/enqueue time）、approvals、usage ledger、mailbox、artifacts、memories 与 questions，`--repair` / `--rebuild` 从 `team_plan.submitted`、`plan_task.*`、`approval.*`、`agent.usage`、`mailbox.*` 和完整 `artifact.published/pruned` 事件重建投影；`session.log_status` 比较 JSONL mirror 与 events 表，`session.restore_log` 从连续 mirror 恢复 events 并 rebuild；artifact/mailbox GC 发出 `artifact.pruned` / `mailbox.pruned`；`session.export` / `session.import` bundle 包含 usage ledger 与 task-DAG 行 |
| Import archive | ✅ | `vp import <bundle>` 保留 session/project/事件/approvals/投影/task-DAG 队列；导入 session 为只读 archive，不创建 worktree |
| Rehydrate | ✅ | `vp rehydrate <session> [--worktree path]`：only imported；校验 project/base commit；创建/attach session worktree；按 branch 分组重建 imported agent task worktrees；状态回到 idle；返回 warnings/remapped count |
| DB rebuild | ✅ | `vp db-rebuild [--dry-run]`：读取 `projects.jsonl` 最新项目/policy/budget 快照 + 每个 session 的 `events.jsonl`，备份旧 DB，重建 projects/sessions/events/projections；worktree/branch/artifact blobs 原样保留；无 `session.created` 的 imported archive 跳过并报告 |
| 容量 | ✅ | 默认 4 Managers / 6 Workers / 12 Labour；runtime caps 5/10/40；plan ≤100 tasks；`delegate_many` ≤10；Worker/Labour 用 active slot，plan batch 按可用容量选择 |
| Global scheduling | ✅ | daemon-wide session admission：`VERLINPARK_GLOBAL_SESSION_CAP` 默认 4（1–32）；session priority -100..100（`session-new --priority` / New Session 选择器 / `session.priority.set` / session header menu / `vp session-priority`，事件 `session.priority` + rebuild 恢复），高优先级先准入，aging 每 `VERLINPARK_PRIORITY_AGING_SECS`（默认 60，0 关闭）提升 1 点至 +100，同优先级按 session/project round-robin；超出时 session 状态 `queued`，`agent.queued`；daemon 重启时 queued session 保留并 re-enqueue（running/paused 仍标 failed）；**task-DAG 持久化**：`plan_tasks` 每 session/plan revision 保存 status/deps/write_scope/priority/attempts/timestamps，`sync_plan_tasks` 从 `team_plan.submitted` + `plan_task.started/finished` 幂等重建，`task.queue` / `vp tasks` / Manage Dash 可查看；ready 按 `deps completed`、effective priority（session + task + aging）+ enqueue/task id 排序，scope 不重叠才同批；**write leases**：`write_leases` SQLite registry 跨 session 串行、同 session 共享、空/wildcard 独占，daemon recovery 清理 stale lease，session 终止时把残留 running task 标为 interrupted 并补事件；**project-level resume scheduler**：`TaskSchedulerPolicy`（enabled + cooldown 1–86400s）持久化、manifest、RPC、CLI、Manage Dash；scheduler loop 常驻，只为 enabled 项目按 effective priority/aging/session round-robin 选择 idle/failed/cancelled 且有 pending task 的 session，调用 `resume_plan`；可选 `dispatch_tasks` 模式改为调用 `dispatch_next_task`，每个 tick 每个 session 只领取并执行一个 ready task，任务结束后 session 回到 idle，让多个 session 公平推进；`task.dispatch` / `vp task-dispatch` / Manage Dash「Dispatch one task」可手动触发同一个 one-task 路径；`VERLINPARK_TASK_SCHEDULER=1` 仅作为无显式 policy 项目的全局默认，显式 policy 优先；`VERLINPARK_TASK_SCHEDULER_SECS` 默认 5；**task skip/retry/cancel/pause/resume**：非 active session（idle/failed/cancelled/draft）下 `task.retry` 把 failed/blocked/interrupted/cancelled/skipped 回退为 pending，`task.skip` 把 queued/blocked task 永久标为 skipped；运行中的 task 可 `task.pause` → `pausing` → Worker 边界 `paused`，`task.resume` 回到 running；也可 `task.cancel` 进入 `cancelling` 并协作式退出，兄弟 task 继续；`plan_task.retried` / `.skipped` / `.cancelling` / `.pausing` / `.paused` / `.resumed` 事件 + replay/repair，skipped 不被 global scheduler 自动重试，依赖它的后续 task 仍 blocked；Manage Dash 提供 Pause/Resume/Stop；Worker/Labour capacity controller：`VERLINPARK_GLOBAL_WORKERS` 默认 12、`VERLINPARK_GLOBAL_LABOUR` 默认 24（1–100），run 级 permit、provider 重配置不重置、`agent.info`/Settings 可见；等待 permit 时写 `agent.capacity_wait` 并标 `queued`，获得后写 `agent.capacity_ready`；capacity 也按 session priority + plan task priority（`session.priority + task.priority` clamp ±100）+ aging + round-robin；plan 可选 budget-gated Worker auto-expansion（ready tasks、20% token 余额、hard cap 10、`plan.auto_expand` 事件、结束后恢复）；admission/capacity 仍是进程内，task 队列/lease 已持久化 |
| Team capacity | ✅ | Settings → Providers → Team capacity：Managers 1–5 / Workers 1–10 / Labour 1–40 Stepper，Apply 写入 UserDefaults 并通过 `agent.configure` 应用；默认 4/6/12，运行时 hard cap 5/10/40；可选 auto-expand plan Workers（预算 ≥20% 时按 ready tasks 扩到最多 10，plan 结束后恢复 base cap，`VERLINPARK_AUTO_EXPAND_WORKERS`） |
| Provider | ✅ | OpenAI-compatible + Anthropic；`agent.probe` / `vp provider-test` / Settings Test connection 发送一次无工具 16-token 请求，检查 endpoint/key/model/stream；429/5xx/connection 在 stream 开始前最多重试 3 次（Retry-After + 指数退避，15s connect timeout）；stream 建立后每个事件最多等待 `VERLINPARK_PROVIDER_IDLE_SECS`（默认 300，10–3600），超时使 run 失败；OpenAI-compatible 与 Anthropic 都有本地 HTTP 全链路 E2E（plan → Worker write → approval → Verifier → Integrator） |
| Models / budgets | ✅ | 分角色 model override + input/output USD/1M price；session token / USD / wall-clock budget；project-wide shared token/USD pool；TeamPlan department/task token/USD budgets；per-call `usage_ledger`（agent/role/task/department/model/tokens/estimated/cost）+ `session.usage` / `vp usage` / Preview → Cost 分组汇总；`session.usage_csv` / `vp usage --csv` / Preview Export CSV（RFC 4180 转义，逐 call 一行）；`project.usage` / `vp project-usage` / Manage Dash 按 session 汇总 tokens/cost/calls；`agent.usage` / `agent.cost`；time 在 turn/tool 边界检查；Providers/New Session/CLI/UI |
| CLI | ✅ | ping/info/projects/shell-policy/shell-policy-set/integration-policy/integration-policy-set/artifact-policy/artifact-policy-set/gc/artifact/backfill-artifacts/mailbox-policy/mailbox-policy-set/mailbox-gc/session-new/prompt/events/search/transcript/approvals/approve/deny/diff/commit/discard/cancel/pause/resume/todos/agents/team-plan/usage/mailbox/read-message/artifacts/artifact/backfill-artifacts/queue/retry/resolve/land/pr/replay [--repair|--rebuild]/log-status/restore-log/export/import/rehydrate/cleanup-worktrees/worktree-policy/worktree-policy-set/project-budget/project-budget-set/project-usage/resume-plan/memory/remember/memory-delete/memory-prune/memory-policy/memory-policy-set/questions/answer/mcp-servers/mcp-add/mcp-remove/mcp-tools/mcp-call/mcp-resources/mcp-read-resource/mcp-prompts/mcp-prompt/console/terminal/tasks/task-retry/task-skip/task-cancel/task-pause/task-resume/task-scheduler/task-scheduler-set/files/file/write-file/history/show/doctor/provider-test/db-rebuild |
| Search | ✅ | `session.search` / `vp search` / Stage `Cmd-F`；跨 session 搜索 message content 与 raw event payload，可按 project 过滤，newest-first，`truncated` 标记；FTS5 外部内容索引（messages/events，insert/update/delete triggers，`store_meta` 迁移重建）+ ASCII prefix 查询，无命中/非 ASCII 回退 LIKE；snippet 截断；无 BM25 排序/embedding |
| Transcript | ✅ | `session.transcript` / `vp transcript` / Session menu Export Transcript…；Markdown 包含 session 元数据、按 department 的 TeamPlan、按时间排序的 conversation 与 tool calls；单 message 8KB、tool args 1KB 截断；不是可导入 bundle |
| Update check | ✅ | `update.check` / `vp update-check` 查询 GitHub latest release；默认 `Verlintas/VerlinPark`，可 `VERLINPARK_UPDATE_REPO` 或 `owner/repo` 覆盖；只比较版本并返回 release name/url/time；`update.download` / `vp update-download` 要求 `.dmg` + `.sha256`，流式下载到 `~/Downloads`、512MB cap、SHA-256 校验、原子 rename，不自动安装；Settings → About 手动检查、下载、Show in Finder；见 ADR-0107 |
| UI motion | ✅ | `VPMotion` tokens / `vpAppear` / `vpRise` / `vpHoverLift` / `vpGlowBorder` / `vpShimmer` / `VPSegmentedControl` / `VPStatusDot` / `VPThinkingIndicator` / `VPStreamingCaret` / `VPAnimatedNumberText` / `VPSkeleton` / `VPToastStack`；Rail/Dashboard/Settings 选中项 matched geometry + hover；Stage 消息入场/streaming caret/composer focus glow；Studio Collab stagger + animated connectors + 10-mode scrollable Preview chips；Manage Dash 全卡 hover/appear；MCP/ACP/搜索/通知/新建会话过渡；⌘K command palette、⇧⌘F focus mode、TopChrome breadcrumb、Settings 8-section sidebar、resizable rail/inspector + layout presets、persisted window frame、native Workspace command menu、fuzzy command palette recents/scope filters、filterable notification inbox、pinned rail items/session sort、search source filters、toast feedback；全程遵循 Reduce Motion；TopChrome 提供全局通知入口，⌘/ 打开快捷键参考，关键操作显示 transient toast；见 ADR-0114 |
| Manage Dash | ✅ | 侧边栏 9 个分区（Overview/Inbox/Team & Tasks/Usage & Budget/Git & Forks/Checkpoints/Storage & Memory/Policies/Diagnostics）+ live badges；1080×740；项目/session picker 自带；Overview 显示 metrics/pending actions/needs attention/runtime/recent activity；`dashboard.snapshot` / `vp dashboard` 跨 project 汇总 sessions/tasks/approvals/questions/checkpoints/forks 与 severity-sorted alerts（≤100, truncated flag），daemon 附带 capacity；Overview 在未选 project 时显示按 activity 排序的 Projects breakdown（running/queued/failed、approvals/questions、tasks、checkpoints、forks，可一键 Open）；分区过滤 + AppStorage 记忆；卡片拆分为 Overview/Team/Git/Policy 文件；Team 新增 Agents roster；见 ADR-0110/0112 |
| Model presets | ✅ | 全局 SQLite `model_presets`；`model.preset.list/create/update/delete` / `vp model-presets` / Settings Providers 模态；只存 name/provider/model/context/prices/notes，不存 API key/base URL；provider 匹配时客户端填充 role model/context/price 字段，仍需 Save & Connect 持久化；无自动 routing |
| Distribution | ✅ | `just package` 生成 Release app + bundled `verlinpadd` + `vp` + docs 的 DMG 和 SHA-256；默认 ad-hoc，**Developer ID/公证已明确暂缓，不作为近期目标**；ad-hoc DMG 是当前支持的发布路径。可选 `VERLINPARK_SIGN_IDENTITY` / `VERLINPARK_NOTARY_PROFILE` 代码保留但不投入；`just cask` / tag workflow 生成 cask，并可用 `HOMEBREW_TAP_REPO` + `HOMEBREW_TAP_TOKEN` 自动提交到 tap（未配置时只留在 GitHub release）；release workflow 使用 arm64 runner；仍无 Sparkle 自动更新 |
| Project budget | ✅ | `project.budget.get/set` / `vp project-budget*` / Manage Dash；跨 session 共享 token/USD pool，使用同一 `BudgetRegistry` `project:<id>` 原子 reservation；project 超限终止当前 run |
| Project usage | ✅ | `project.usage` / `vp project-usage` / Manage Dash：按 session 返回 goal/status/calls/input/output/cost 和项目 totals；与 project budget 使用同一 session 投影 |
| Worktree cleanup | ✅ | `project.cleanup_worktrees` / `vp cleanup-worktrees` / Manage Dash：仅终端 session、默认 7 天、dry-run、dirty 保护、默认保留 branch、`--delete-branches` 显式删除、`--drop-failed`（默认保留失败/取消 worktree）；项目级 `WorktreeRetentionPolicy`（默认关闭、≤365 天、keep failed、keep branches）+ daemon 定时 sweep（`VERLINPARK_WORKTREE_SWEEP_SECS` 默认 3600，0 关闭）；移除 worktree 时同时清 `sandbox/<session>`，worktree 已缺失时也清孤儿 scratch |

## 验证

- `cargo test --workspace`：358 个测试通过（core 286、protocol 2、store 56、providers 14）；另有 3 个 env-gated live provider tests 默认 ignored。
- `xcodebuild test`：94 个 Swift 测试通过（含协议向后兼容解码、diff parser、transcript/collab、Rail session grouping 与 design-system invariants）。
- `just lint`：fmt + clippy `-D warnings` + swiftformat lint 通过。
- Live provider E2E：`OPENAI_API_KEY=... cargo test -p vp-providers --test live -- --ignored --nocapture`；Anthropic 用 `ANTHROPIC_API_KEY` / `ANTHROPIC_MODEL`，本地 endpoint 用 `VERLINPARK_LIVE_BASE_URL` / `VERLINPARK_LIVE_MODEL`。
- 最近 CI：GitHub hosted macOS runner 持续排队/容量受限；本地 lint、Rust/Swift 测试与打包通过。
- 手工 E2E 已覆盖：Leader/Manager/Worker/Labour 委派、task worktree、并行 Worker、Verifier approve/reject、TeamPlan 自动派发、Manager 圆桌、审批、diff、commit/discard、预算/取消/暂停恢复、项目 shell policy get/set；ACP 委派由 fake ACP stdio agent 测试覆盖 initialize → session/new → prompt → permission → Worktree 写入 → Verifier → merge。

## 已知 enforcement 缺口

第一轮硬化（2026-10-30）已修复 plan scope/caps、token reservation 和 fetch_url 的 DNS 绕过。仍然存在的：

1. **Shell 仍非完整沙箱**：写入已由 Seatbelt 限制在 worktree/Git 元数据/scratch；常见 credential/state 路径已 read-deny，但不是完整 read jail；项目 policy 可 deny network，但默认 allow，Docker 等 daemon 介导写入仍可能；`sandbox-exec` 已废弃。见 AUDIT P1-3。
2. **Verifier 隔离**：无 write/edit 工具，运行在 Worker commit 的 isolated detached clone 中，shell/Git 写操作不会影响 Worker worktree/branch；clone 结束删除，tracked guard 仍保留。仍不是完整网络/文件系统沙箱。见 AUDIT P1-3。
3. **事件溯源**：关键状态已改为原子事件+投影；`session.replay` / `--repair` / `--rebuild` 可发现并重建覆盖的投影（含 agent roster）；`session.export` 可导出 bundle；数据库项目/会话创建元数据的从零导入仍未实现。见 AUDIT P1-5。
4. **Provider stream 不是可恢复流**：无输出前会 retry，但一旦有 text/tool output，mid-stream 断线会失败该 turn；不会 replay prompt，也不会从断点续传。partial output 和 usage 会保留，但 stream 本身不可恢复。见 AUDIT P1-8。
5. **ACP 不是完整安全边界**：外部 agent 二进制是用户安装的受信任程序，运行在 Seatbelt 写沙箱和 scratch HOME 中，但仍有默认读权限与网络权限（受 shell policy 约束）；`fs/*`/`terminal/*` capability 不暴露，只支持 stdio transport；token usage 不进入 provider usage ledger。见 AUDIT P1-7。
6. **batch abort 状态一致性**：已修复（同批 task 中止时全部结算为 cancelled/blocked）；见 AUDIT P2-7。

## 当前限制（明确未实现）

- PR flow 依赖本机 `gh` 且只覆盖 GitHub；其他 host/PR provider 还没有 adapter。
- merge queue 目前是 session 内、逐条 drain；显式 retry/auto-resolve 是人工触发；自动触发必须由项目 policy 显式开启，并有 attempt/token cap；没有 LLM Integrator。
- Global session admission 是进程内 priority queue，不是持久队列；aging 可防止无限饿死，但等待时间仍受优先级差 × aging interval 影响；持久 write leases 只覆盖 Worker/Labour，daemon 重启仍会失败 in-flight runs 并清理 lease；Leader/Manager/Verifier 写入不在全局 lease 内。
- 如果 daemon 在 git merge 过程中崩溃，session worktree 可能仍需人工检查/abort；recovery 不会猜测部分 merge 的结果。
- 自动派发中的 Manager 是确定性部门节点；LLM 圆桌只在 `deliberate_team_plan` 中运行。
- Task-DAG 队列和 write leases 已持久化，task 行也进入 replay/repair/bundle/db-rebuild；自动调度是 project-level policy（默认关闭），支持整-plan resume 或每 tick 一个 ready task 的 dispatch 模式，但仍需要已存储的 TeamPlan，不会执行没有 active plan 的孤立 task；task skip/retry/cancel/pause/resume 已支持（running 操作为 turn/tool 边界协作式，不抢占 in-flight provider stream/tool）。
- 仅 plan Worker 有 budget-gated auto-expansion（最多 10）；Manager/Labour 不自动扩编，也没有 scale-down。
- 没有 per-role token budget（只有 per-role model/USD price）；task/department/project budget tree 已实现；USD 预算依赖用户手填价格，时间预算只在 turn/tool 边界检查，不能抢占 in-flight provider/tool。
- Mailbox 是 pull-based：消息不会唤醒 idle Agent/创建新 run；mailbox auto GC 只在 send/read 边界触发且无回收站，unread 保护可能使 max_count 无法立即满足；artifact binary 上限 5MiB，已有 content-addressed dedupe、zstd 和内容级 replay/repair；GC oldest-first 无回收站；legacy artifact 事件只有部分元数据，repair 会跳过并警告，binary 依赖 content-addressed blob 存在。
- Global admission/capacity controller 仍是进程内、非持久；task-DAG 队列与 write leases 已写入 SQLite，session priority + aging 也进入 task ready 排序，但没有 daemon 重启后自动恢复 in-flight permit。Per-task dispatch 的 task claim 是原子行状态更新，但 session 运行归属仍是进程内 `runs` map。当前 daemon 以 `run/daemon.lock` 排他持有 data dir，因此同库多 daemon 不是受支持场景；真正的跨进程 priority/capacity/session lease 属于未来 server 模式，不是当前单 daemon 的运行时缺口。
- ACP 只支持 stdio transport；HTTP/SSE、`session/resume`、ACP `fs/*`/`terminal/*` client capability、auth/login 流程未实现；外部 agent 的 token usage 不写入 usage ledger；scratch HOME 意味着 ambient `~/.claude`、`~/.config/gemini` 等状态不可见，凭据必须显式配置 env；外部 agent 仍是受信任二进制，不是网络/凭证沙箱。ACP 委派是同步的 Leader/Manager 工具，不是 plan task kind，因此 plan auto-dispatch 不会调度 ACP Worker；session pause 不会在 ACP 运行中生效，session cancel 会发送 `session/cancel` 并终止进程组。
- Task/department/project budget 已有进程内原子 reservation，但不跨 daemon 重启持久化；手动 delegate 任务没有 plan task id 时只受 session/project budget 约束。
- 历史 session 只有在新事件带 `usage_id` 后才会被 replay 比较；repair 可用 legacy event 的 synthetic id 回填 ledger。
- Context compaction 在每个 top-level turn 前检查，但只在 user/assistant 边界切割；summary 可能丢失细节，hard-limit 的 rolling trim 更会丢失未进 summary 的消息（事件记录 dropped_messages）；原消息仍保留。`RoleModelConfig.context_window` 需要用户按模型正确配置，否则仍可能过早压缩或 provider overflow；已有 session checkpoint/fork，但没有 compaction checkpoint/resume；暂停状态只在内存中，daemon 重启会把 running/paused session 标为 failed。
- Terminal 是 daemon-owned PTY，但终端输出/scrollback 不持久化、跨 daemon 重启不恢复；SwiftTerm 固定 1.10.1（新版本引入 Metal toolchain/plugin 要求）；逐 hunk review、真实 Collab 节点、web search 仍缺；Console 仍是 line-oriented；Files 文本编辑限制 512 KiB、binary/truncated 只读，保存用 expected_sha256 检测并发修改但不做三方合并。
- Search 主路径是 FTS5 word/prefix 索引，空结果或非 ASCII 查询回退 LIKE；结果是 newest-first，不做 BM25/相关性排序；event 结果是 raw JSON snippet；FTS 有命中时可能漏掉另一行里的纯 substring 匹配。
- Transcript 不包含完整 event timeline、artifacts 或 approvals，且不可导入；超长内容会截断。
- Provider retry 覆盖 stream 建立前的 transient error，以及**尚无任何输出**时的 stream error/idle timeout（最多 3 次）；一旦已有 text/tool output，mid-stream 断开不会续传或 replay，只会保留 partial output、结算 usage 并失败该 turn。
- Artifact preview 是只读预览：文本 64KB、hex 1KB，未做语法高亮或非 UTF-8 编码探测。
- Roundtable 卡片只渲染当前已加载的 event window；更早的 round 需要扩大 Trace/事件加载。
- Usage CSV 一次生成完整字符串，不支持流式导出；Homebrew cask 可发布到 tap，但没有 Sparkle 式自动更新/增量升级。
- `project.usage` 只按 session 汇总，没有按天/model 的时间序列；UI 只展示前 8 个 session。
- 审批中心在打开 Manage Dash 时拉取；有 macOS 本地系统通知（后台时发送，点击回到 session），但没有远程推送；自动 resolve 的审批需要手动刷新。
- Diff 文件选择基于 unified diff 文本；不处理 Git 的 quoted path，也不支持逐 hunk stage。
- Worktree retention sweep 默认 1 小时一次、按 session 创建时间计算，不覆盖 shell scratch，也没有全局磁盘上限。
- Plan resume 默认是显式操作；设置 `VERLINPARK_TASK_SCHEDULER=1` 后，daemon 会按 effective priority 轮询 idle/failed/cancelled session 并 resume pending plan（有 cooldown，仍会消耗 session budget）。只重跑非 completed task，completed task 不重新验证；plan 版本只按最近一次 `team_plan.submitted` 区分；batch abort 只结算，不自动重跑 sibling task。
- Provider idle timeout 只覆盖 stream 事件间隔，不限制总时长；超时不会重放已产生的 partial text/tool calls；外部真实 Provider 的 E2E 仍需 API key。
- `db-rebuild` 依赖 `projects.jsonl`（daemon 至少启动/变更过一次）；旧 session 的 budget/base commit 可能回落默认值；imported archive 需要重新 `vp import`；worktree/artifact blobs 不重建；没有自动清理旧备份。
- 通知历史通过 UserDefaults 持久化，内容包含 session goal/tool/agent；macOS 系统通知在 app 非 active 时发送，前台由 Rail 承担，点击通知打开对应 session；系统通知权限被拒时仅保留 in-app 通知；同一个 session 的失败/取消可能各产生一条通知。
- Project memory 支持手动删除、`older_than_days` / `keep_latest` prune，以及 opt-in per-project retention policy；daemon 每小时（可配置/可关闭）sweep enabled policy；recall 先走 FTS5，无结果/失败时回退 LIKE；CJK 分词不完整，主要靠 fallback；无 embedding/语义检索；删除保留事件历史。
- `ask_user` 等待时占用 session admission slot；超时可配（`VERLINPARK_QUESTION_TIMEOUT_SECS`，默认 1800s）；一个 question 只接受一个答案，不能做多问题访谈；inbox 只在 Manage Dash 拉取，不是持久任务队列。
- `restrict_home` 只限制 HOME 内容；`read_jail` 进一步限制 HOME parent 与 `/Volumes`，但 System 路径、`/private/tmp`、`/private/var`、HOME 外其他路径、network allow 下的外发和 daemon 介导写入仍未隔离；allowlist 是启发式，可能需调整；`sandbox-exec` 已废弃。
- MCP stdio 首次连接仍有进程启动延迟；stdio env 存在本地 DB 而非 Keychain，MCP server 本身不在 shell sandbox 内，只应添加可信命令；HTTP/SSE 敏感 header 必须用 `${ENV_VAR}`，静态 secret 会被拒绝；不打开 standalone server notification stream，不支持 sampling/roots/elicitation；binary resource 只显示 base64 长度，未解码/物化；tool call 丢失响应时按失败处理，不自动重试；legacy SSE endpoint 必须同源。
- queued session 恢复需要 provider 已配置；未配置时保持 `queued`，配置后由 `agent.configure` 触发 re-enqueue；queued session 的取消仍依赖 active run。
- Shell 只做写入隔离与常见 credential read-deny；项目 policy 只能收窄不能放宽、只对后续 run 生效，且不随 session bundle 导出；不是完整 read jail，network allow 下仍可外发，`sandbox-exec` 是废弃 API；task worktree/branch 有显式 `cleanup-worktrees`，但没有自动/定时清理；shell scratch 仍无统一回收。
- `IntegrationPolicy` 与 auto-resolve attempt 计数是项目/队列元数据，不随 session bundle 导出；自动触发必须有 provider 配置，且仍受 session token budget 与 per-resolution cap 限制。
- Aviiya 仍是 NovaBAIC 外部桥接占位，不在本仓库实现人格/记忆。
- 发布路径确定为 ad-hoc DMG + 可选 Homebrew cask/tap；Developer ID/公证暂缓，不要求 Apple 开发者账号；没有 Sparkle 更新器。

## 历史里程碑

- **M0 Foundation**：Rust workspace、daemon + token discovery、HTTP/WebSocket JSON-RPC、SQLite/JSONL 事件、CLI、Provider SSE、SwiftUI shell、CI。
- **M0.5 Glass UI**：三栏 Glass Park、品牌/地区旗/Pride 旗、Manage Dash、Computer Lease 展示、Aviiya external placeholder。
- **M1 Leader runtime**：session worktree、工具、审批、token 预算、取消、diff/commit/discard、Provider 设置、todo 计划。
- **M2 四层 runtime**：Manager titles/profiles、TeamPlan、manager roundtable、自动派发、task worktrees、并行 Worker、write scope、Verifier gate、Task Board。
- **M2.5 硬化**：plan batch scope/cap、token reservation、DNS 固定的 fetch_url、Verifier shell 审批提示。
- **M3 第一切片**：持久 merge queue、确定性 Integrator、diff check、可选 integration command、失败回滚、冲突记录、Queue UI/CLI。
- **M3 第二切片**：queue rebase/retry、显式本地 landing。
- **M3 第三切片**：显式 push + `gh` PR flow（preflight、no fake success、事件/CLI/UI）。
- **M3 第四切片**：daemon 重启后的 in-flight merge queue recovery。
- **M3 第五切片**：关键状态 event+projection 原子写与事件重建测试。
- **M3 第六切片**：team plan / todos / messages / recovery 原子化，`session.replay` / `vp replay` 一致性检查与 `--repair`。
- **M3 第七切片**：`agent.snapshot` 完整 roster 事件与 agent 表 repair。
- **M3 第八切片**：`session.export` bundle 与 `--rebuild` 强制投影重建。
- **M3 第九切片**：`session.import` bundle archive 导入（只读、不自动创建 worktree）。
- **M3 第十切片**：`session.rehydrate` 将 imported session 的 worktree/branch 重建并恢复可运行状态；import 同时恢复 approvals 投影。
- **M3 第十一切片**：rehydrate 按 branch 分组重建 imported agent task worktrees。
- **M3 第十二切片**：session 级协作式 pause/resume（turn/tool 边界、同一 run 继续、terminal 状态不可覆盖），CLI + app 控制。
- **M3 第十三切片**：macOS Seatbelt shell 写入沙箱（worktree + Git 元数据 + scratch；hooks/config 保护；fail closed）。
- **M3 第十四切片**：shell credential/state read-deny + process group 清理（timeout/cancel 不遗留后台进程）。
- **M3 第十五切片**：项目级 shell policy（network allow/deny、额外 read-deny、RPC/CLI/Manage Dash）。
- **M3 第十六切片**：Queue 冲突的 agent-assisted auto-resolve（rebase、marker 检查、独立 Verifier、重新 Integrator）。
- **M3 第十七切片**：项目级 opt-in auto-resolve policy + persisted attempt cap + per-resolution token cap。
- **M3 第十八切片**：daemon-wide session admission（queued sessions）+ 跨 session Worker/Labour write-scope locks。
- **M3 第十九切片**：分角色模型覆盖 + per-role USD pricing + session USD/wall-clock budgets。
- **M3 第二十切片**：session-scoped typed mailbox + text artifact store + agent tools/UI/CLI/bundle。
- **M3 第二十一切片**：binary file artifacts（≤5MiB）+ SHA-256/path + project retention policy + manual/auto GC + bundle base64。
- **M3 第二十二切片**：daemon-wide Worker/Labour capacity controller（run 级 permit、provider 重配置复用、`agent.info` snapshot、Settings 展示）。
- **M3 第二十三切片**：per-call usage ledger（agent/role/task/model/tokens/estimated/cost）+ `session.usage` / `vp usage` / Preview → Cost 分组汇总。
- **M3 第二十四切片**：TeamPlan department/task token/USD budget 树 + scope-aware 失败语义 + usage ledger replay/repair/export/import + capacity wait 观测。
- **M3 第二十五切片**：项目级 mailbox retention policy + oldest-first GC + unread 保护 + CLI/Manage Dash。
- **M3 第二十六切片**：mailbox replay/repair（sent/read/pruned）+ artifact/mailbox GC audit events。
- **M3 第二十七切片**：daemon-wide plan budget reservation registry（task+department 原子 grant、token/USD reservation、RAII release、session finalize 清理）。
- **M3 第二十八切片**：content-addressed binary artifact blobs + SHA-256 去重 + path refcount 删除 + 物理 bytes_freed。
- **M3 第二十九切片**：artifact replay/repair（full publish metadata、prune apply、legacy 只读比较、projection drift 检测）。
- **M3 第三十切片**：mailbox `auto_gc`（send/read 后触发、unread 保护、CLI/Manage Dash）。
- **M3 第三十一切片**：Verifier tracked-file guard（无 write/edit 工具、post-run tracked diff、reset + 拒绝 verdict）。
- **M3 第三十二切片**：approval event+projection 原子化 + approval replay/repair。
- **M3 第三十三切片**：event mirror status/restore（contiguity 校验、events 表替换、projection rebuild）。
- **M3 第三十四切片**：legacy artifact event backfill（显式、幂等、backfill 后 replay/repair 可用）。
- **M3 第三十五切片**：session-fair Worker/Labour capacity queue（round-robin、cancellation-safe、try_acquire 不插队）。
- **M3 第三十六切片**：zstd artifact blob compression + materialize + bundle 原字节导出/导入。
- **M3 第三十七切片**：direct DMG packaging（release build、bundled daemon、ad-hoc sign、checksum、tag release workflow）。
- **M3 第三十八切片**：terminal worktree cleanup（dry-run、dirty 保护、默认保留 branch）。
- **M3 第三十九切片**：project-wide shared budget pool（跨 session token/USD reservation、abortive project scope、CLI/Manage Dash）。
- **M3 第四十切片**：`server.doctor` / `vp doctor` 本地只读诊断（DB、权限、root、worktree、mirror、sandbox、provider）。
- **M3 第四十一切片**：`agent.probe` / `vp provider-test` / Settings Test connection 真实 provider 连通性探针。
- **M3 第四十二切片**：TeamPlan task priority（-100..100，ready batch priority desc + id，scope/capacity/budget 仍优先）。
- **M3 第四十三切片**：provider transient retry（429/5xx/connection，最多 3 次，Retry-After + 指数退避，connect timeout）。
- **M3 第四十四切片**：session search（messages + raw event payload，project scope，CLI/UI `Cmd-F`，truncated/snippet）。
- **M3 第四十五切片**：Markdown transcript export（plan + conversation + tool calls，CLI/Save panel）。
- **M3 第四十六切片**：artifact text/hex preview（64KB text、1KB hex dump，materialize-on-demand）。
- **M3 第四十七切片**：Manage Dash Doctor/worktree cleanup 卡片、project budget 80% warning 显示、merge test 竞态修复。
- **M3 第四十八切片**：plan batch abort 全量结算（同批 cancelled/blocked 事件，无 running 残留）。
- **M3 第四十九切片**：Collab Manager roundtable 卡片（按 round 分组、title/profile/position）。
- **M3 第五十切片**：usage ledger CSV export（`session.usage_csv` / `vp usage --csv` / Preview Export CSV）。
- **M3 第五十一切片**：Homebrew cask 生成与 release asset（`just cask`、tag workflow）。
- **M3 第五十二切片**：`project.usage` / `vp project-usage` / Manage Dash 按 session 的项目用量汇总。
- **M3 第五十三切片**：Manage Dash 跨 project 审批中心（pending 汇总、session goal、Approve/Deny）。
- **M3 第五十四切片**：Preview Changes 按文件解析 unified diff（路径、+/- 行数、文件选择）。
- **M3 第五十五切片**：opt-in worktree retention policy + daemon sweep + `keep_failed`。
- **M3 第五十六切片**：resumable TeamPlan（skip completed、reattach task worktree、reuse existing commit、deterministic resume）。
- **M3 第五十七切片**：provider stream idle timeout（默认 300s，10–3600 可配，超时失败 run）。
- **M3 第五十八切片**：OpenAI-compatible HTTP adapter 全链路 E2E（wiremock SSE → plan → write → approval → Verifier → Integrator）。
- **M3 第五十九切片**：`vp db-rebuild`：project manifest + session event mirrors 的从零数据库重建（dry-run、旧 DB backup、projection rebuild）。
- **M3 第六十切片**：Rail 通知中心（approval / task failure / integration failure / session stop，unread badge、Dock badge、open session）。
- **M3 第六十一切片**：queued session 跨 daemon 重启恢复（`recover_state` 保留 queued，读 `agent.queued` prompt 自动 re-enqueue）。
- **M3 第六十二切片**：Anthropic HTTP adapter 全链路 E2E（SSE tool use → plan → write → Verifier → Integrator）。
- **M3 第六十三切片**：worktree cleanup 同步清理 session sandbox scratch（含 worktree 已缺失的孤儿 scratch）。
- **M3 第六十四切片**：通知历史 UserDefaults 持久化（最多 100 条，重启恢复 unread/Dock badge）。
- **M3 第六十五切片**：project memory（remember/recall tools、RPC/CLI/Manage Dash、replay/repair、bundle）。
- **M3 第六十六切片**：blocking user questions（ask_user、waiting_input、Chat card、RPC/CLI、replay/repair/bundle、30 分钟超时）。
- **M3 第六十七切片**：opt-in shell home read jail（`restrict_home`，HOME 内容默认拒绝、toolchain allowlist、read-deny 最后生效）。
- **M3 第六十八切片**：Manage Dash question inbox + 可配置 `ask_user` timeout。
- **M3 第六十九切片**：MCP stdio client（server config、list/call、agent tool、Settings/CLI、approval、timeout）。
- **M3 第七十切片**：MCP persistent process manager（复用、idle 回收、config 失效、process group、cursor 分页、安全重连）。
- **M3 第七十一切片**：memory retention + FTS5（delete/prune、事件回放、FTS/LIKE fallback、Manage Dash 删除/prune、`store_meta` 迁移标记）；见 ADR-0078。
- **M3 第七十二切片**：MCP resources/prompts（list/read/get、模板、agent tool、CLI/RPC、Settings inspect、分页与只读重连）。
- **M3 第七十三切片**：opt-in memory retention policy（per-project max items/max age、daemon sweep、CLI/Manage Dash、校验与测试）。
- **M3 第七十四切片**：priority-aware session admission + Worker/Labour capacity（-100..100、priority queue、session/project tie-break、CLI/UI、测试）；见 ADR-0079。
- **M3 第七十五切片**：macOS 本地系统通知（后台发送、点击跳转 session、权限请求、Settings 开关/状态）。
- **M3 第七十六切片**：MCP dynamic tool exposure（Leader/Worker/Labour 启动时注入最多 32 个 schema、sanitize/truncate、approval、isError、Manager/Verifier 排除）。
- **M3 第七十七切片**：sandboxed line-oriented Console（daemon-owned shell、streaming、Preview tab、`vp console`、signals、process-group cleanup）；见 ADR-0080。
- **M3 第七十八切片**：read-only workspace file browser（tree/file RPC、path jail、Preview Files tab、CLI、binary/large preview）；见 ADR-0081。
- **M3 第七十九切片**：workspace text editing（expected_sha256 冲突检测、atomic write、`workspace.file_saved` 事件、dirty/save/reload UI、CLI）；见 ADR-0082。
- **M3 第八十切片**：priority aging（`VERLINPARK_PRIORITY_AGING_SECS`、+100 cap、admission/capacity 测试）。
- **M3 第八十一切片**：approval 通知 Approve/Deny actions（category、action routing、测试）。
- **M3 第八十二切片**：Team capacity Settings 编辑器（Managers/Workers/Labour Stepper + apply）。
- **M3 第八十三切片**：测试模块拆分（`agent/tests.rs`、`lib.rs` 测试移到 `tests.rs`、`store/tests.rs`），无行为变更。
- **M3 第八十四切片**：read-only Git history viewer（`git.log`/`git.show`、History tab、CLI、hash 校验与 patch cap）；见 ADR-0083。
- **M3 第八十五切片**：plan task priority 计入全局 Worker/Labour capacity 排序（session priority + task priority clamp ±100）。
- **M3 第八十六切片**：budget-gated plan Worker auto-expansion（20% token gate、hard cap 10、cap guard、Settings/agent.configure/env、`plan.auto_expand`）；见 ADR-0084。
- **M3 第八十七切片**：GitLab merge-request adapter（origin 检测、`glab` preflight/push/MR、provider override、GitHub/GitLab 共用执行路径）；见 ADR-0085。
- **M3 第八十八切片**：mutable session priority（`session.priority.set`、事件/repair/rebuild、CLI、header menu）；见 ADR-0086。
- **M3 第八十九切片**：PTY terminal（portable-pty、SwiftTerm、Terminal tab、`vp terminal`、resize/process-group）；见 ADR-0087。
- **M3 第九十切片**：持久 task-DAG 队列 + SQLite global write leases + opt-in global resume scheduler（`task.queue`/`vp tasks`/Manage Dash、aging/round-robin、恢复清理）；task 行 replay/repair/bundle/db-rebuild 已补齐；task skip/retry + Manage Dash actions 已完成；见 ADR-0088。
- **M3 第九十一切片**：opt-in user/volume read jail（`ShellPolicy.read_jail`、HOME parent + `/Volumes` deny、toolchain/worktree allowlist、Manage Dash/CLI/RPC、Agent/Console/PTY 统一）；见 ADR-0089。
- **M3 第九十二切片**：可选 Developer ID 签名/notarization + cask tap 发布 + arm64 release runner；见 ADR-0090。
- **M3 第九十三切片**：running task cooperative cancel + pause/resume（`task.cancel` / `task.pause` / `task.resume`、`plan_task.cancelling/pausing/paused/resumed`、Worker 边界检查、兄弟 task 继续、Manage Dash/CLI、replay/recovery）；见 ADR-0088 更新。
- **M3 第九十四切片**：project-level auto-resume policy（`TaskSchedulerPolicy`、manifest、RPC/CLI/Manage Dash、per-project cooldown、scheduler 常驻按 policy 过滤）；见 ADR-0091。
- **M3 第九十五切片**：Verifier isolated checkout（detached clone of worker commit、GIT metadata 隔离、cleanup guard、tracked guard 保留、clone commit 不影响 worker branch）；见 ADR-0092。
- **M3 第九十六切片**：ACP external-agent bridge（agent 注册表、`delegate_acp` Leader/Manager 工具、stdio client、session/update→事件、permission→approval、scratch HOME + Seatbelt、MCP 传递、Verifier/merge 全链路、probe、Settings/CLI）；见 ADR-0093。
- **M3 第九十七切片**：provider stream resilience（无输出前 retry、partial failure/cancel 保留 message + usage settlement、长流测试、probe chunks/first-token/done、env-gated live OpenAI/Anthropic/local E2E）；见 ADR-0094。
- **M3 第九十八切片**：per-task dispatch mode（`TaskSchedulerPolicy.dispatch_tasks`、one-task-per-tick、`task.dispatch`/CLI/Manage Dash、limited plan execution 不扩散 abort、policy/manifest/UI/tests）；见 ADR-0095。
- **M3 第九十九切片**：session search FTS5（messages/events 外部内容索引、triggers、旧库 one-time rebuild、ASCII prefix 查询、空结果/非 ASCII LIKE fallback、跨 project filter、测试）；见 ADR-0096。
- **M3 第一百切片**：context compaction（阈值触发、安全边界切割、summary request/usage/budget、`context.compacted` + `through_message_id`、resume 从 summary、失败继续、测试）；见 ADR-0097。
- **M3 第一百零一切片**：model-aware context budget（global/per-role context window、75% hard-limit threshold、每个 turn 检查、message-ID tracking、summary 后 rolling trim fallback、`mode: trim` event、Settings ctx 字段、测试）；见 ADR-0098。
- **M3 第一百零二切片**：context usage observability（每个 top-level turn 的 `context.usage` event、`session.context`/`vp context`、Stage header ctx pill + tooltip、最近 summary/trim；`context.usage` test 与 Swift decode）；同时修正 compaction 阈值未计入 system/tool tokens 的问题，并把 agent/ACP 的错误截断改为 UTF-8 安全；见 ADR-0098 更新。
- **M3 第一百零三切片**：manual context compaction（`session.compact` / `vp compact` / Stage context popover；force summary/trim 复用同一 pipeline；idle-only + manual run control 阻止并发 prompt、pause 返回 false、cancel 仍生效；失败通过 RPC error + `context.compact_failed` 暴露；Rust/Swift tests）；见 ADR-0099。
- **M3 第一百零四切片**：provider-usage context calibration（`context.measured`、estimate vs actual、raw ratio、upward-only EWMA clamp 1.0–2.0、按 model/session 持久化、用于 usage/threshold/summary budget/manual compaction、Stage popover 显示 last measurement、legacy event 解码兼容；Rust/Swift tests）；见 ADR-0100。
- **M3 第一百零五切片**：session checkpoint/fork（temporary-index dirty worktree snapshot + checkpoint ref、active conversation snapshot、checkpoint 事件/列表、fork 新 worktree/branch、message copy + tool/assistant display reconstruction、lineage events、budgets/priority copy、CLI/Stage UI；Rust/Swift tests）；见 ADR-0101。
- **M3 第一百零六切片**：checkpoint retention（`session.checkpoint.deleted` tombstone、snapshot ref 删除、`session.checkpoint.prune` + dry-run、CLI/Manage Dash 列表/删除/prune；Rust/Swift tests）；见 ADR-0102。
- **M3 第一百零七切片**：automatic checkpoint retention（`CheckpointRetentionPolicy` 项目级持久化 + manifest/db-rebuild、`project.checkpoint_policy.get/set`、CLI/Manage Dash 控件、daemon sweep `VERLINPARK_CHECKPOINT_SWEEP_SECS`、engine sweep；Rust/Swift tests）；见 ADR-0103。
- **M3 第一百零八切片**：fork lineage + branch comparison（`session.lineage` parent/siblings/children、`session.compare` branch tips + numstat + patch cap、CLI `vp lineage/compare`、Manage Dash Fork lineage Open/Compare sheet、source fork event commit metadata + 旧事件 fallback；Rust/Swift tests）；见 ADR-0104。
- **M3 第一百零九切片**：explicit fork merge-back（direct-child 校验、clean source/fork、`--no-ff` merge、冲突 abort + paths、diff check + 可选 integration command、失败 reset hard、source/fork operation locks、`session.fork.merge` 事件、CLI/Manage Dash Merge；Rust/Swift tests）；见 ADR-0105。
- **M3 第一百一十切片**：recursive fork tree（`session.fork.tree`、depth 32 / nodes 200 cap、truncated flag、CLI/Manage Dash Tree sheet、递归 Open；Rust/Swift tests）；见 ADR-0106。
- **M3 第一百一十一切片**：manual release update check（`update.check` GitHub latest release、repo slug validation/env override、numeric version compare、CLI/Settings About、Open Release Page、无自动安装；Rust/Swift tests）；见 ADR-0107。
- **M3 第一百一十二切片**：project fork forest + audit/repair + checkpoint stats（session.created-derived forest roots、missing link/child/parent/checkpoint ref audit、append-only repair、object-size stats、CLI/Manage Dash；Rust/Swift tests）；见 ADR-0108。
- **M3 第一百一十三切片**：verified update download（`.dmg` + `.sha256`、GitHub URL/redirect allowlist、512MB cap、streaming SHA-256、atomic rename、Settings Download/Show in Finder；Rust/Swift tests）；见 ADR-0107 更新。
- **M3 第一百一十四切片**：model preset catalog（global SQLite presets、CRUD RPC/CLI、provider-scoped apply to role fields、no secrets、Settings modal；Rust/Swift tests）；见 ADR-0109。
- **M3 第一百一十五切片**：Manage Dash IA 重构（sidebar 9 sections + badges、project/session pickers、overview metrics/pending/runtime/recent、section filter/persistence、Agents roster、card file split；Swift tests）；见 ADR-0110。
- **M3 第一百一十六切片**：checkpoint diff/restore + cross-project dashboard snapshot（`session.checkpoint.diff` / `vp checkpoint-diff` tracked diff preview；`session.checkpoint.restore` / `vp checkpoint-restore`，idle/clean/branch/commit 校验、reset hard、restored event、CLI/UI Preview/Restore；`dashboard.snapshot` / `vp dashboard` 汇总 sessions/tasks/approvals/questions/checkpoints/forks + alerts、project filter、per-project breakdown、daemon capacity、Manage Dash attention card/badges；Rust/Swift tests）；见 ADR-0111/0112。
- **M3 第一百一十七切片**：MCP HTTP/SSE transports（`McpTransport` Stdio/Http/Sse、Streamable HTTP JSON/SSE + session id + protocol header + DELETE、legacy SSE endpoint/same-origin POST、same-origin redirect、header env indirection、8MiB caps、server-initiated -32601、transport-aware manager close/retry、ACP capability-filtered propagation、`mcp.server.probe` + CLI/Settings add/edit/probe、store migration；Rust/Swift tests）；见 ADR-0113。
- **M3 第一百一十八切片**：UI motion/interaction system（VPMotion tokens/primitives、Rail/Dashboard/Settings matched geometry、Stage chat/composer/streaming、Studio tabs/Preview chips/Collab stagger、Settings sidebar shell、⌘K command palette、⇧⌘F focus mode、TopChrome、toast stack、Reduce Motion；Swift tests）；见 ADR-0114。
- **M3 第一百一十九切片**：warm graphite atelier UI 重构（`VPTheme` 暖石墨表面/珊瑚强调色/语义色/角色色/项目色、Editorial+mono 排版、静态 ambient wash；Rail 内联展开项目 session、活动计数、running pulse、show-more、⌘K/new-session/inbox/settings；Stage 单 header、去重 transcript、880pt 阅读宽度、用户/助手/tool/approval/question 卡片、可展开 tool output、focus-ring composer；Inspector 持久化开关 `⌥⌘I`；Studio/Dashboard/Settings/所有 sheet/command palette/resident 面板统一重做；resident orbital mark、New Session brief+priority+budget grid；`vpStage`/`vpInspector` transitions；Swift tests）；见 ADR-0115。
- **M3 第一百二十切片**：black crystal glass refinement（`VPCrystalBackdrop` 静态多面体暗色背景、`VPCrystalSurface` in-window material + 深色 tint 的 Rail/Stage/Studio/TopChrome、半透明 surface token、specular `edgeGradient` 边框、圆角方形玻璃 icon button；冷冰蓝 accent + 深钢色 primary fill；移除 serif/coral/sparkles/orbit，改成 `cube.transparent` + 静态 crystal slab；New Session/Settings/Dashboard/Search/Notifications/Shortcuts/Fork 使用 crystal backdrop；见 ADR-0116）。
- **M3 第一百二十一切片**：runtime localization + responsive Studio + frosted fields（`AppLanguage`/`LanguageStore`、`L10n.t/format`、zh-Hans.lproj 约 450 键；Settings General 语言卡 + TopChrome globe 菜单，切换即时生效并持久化；Settings/Providers 角色行改为两层响应式卡片、输入框 frosted crystal；Studio Preview Files/History 在 <560pt inspector 宽度切换单栏 + 返回；Diff 色、状态色、role/project 色提高对比；更深 canvas；见 ADR-0117）。
- **M3 第一百二十二切片**：workspace shell + command/inbox 模块（`WorkspaceLayout` 自适应三栏与 stage minimum、可拖拽 `VPSplitHandle` + 持久化宽度 + `WorkspaceLayoutStore` Balanced/Reading/Team presets + ⌥⌘0 重置、`WindowStateStore` 屏幕内窗口 frame 恢复/屏幕变化重定位/防抖保存、焦点模式退出胶囊与 chrome 状态收敛、native Workspace command menu + `WorkspaceCommandRouter`、`CommandPaletteRanker` fuzzy/word-prefix/subsequence + recents + scope filters + `VPHighlightedText`、`NotificationInboxModel` filter/search/project/group/count + clear-read/remove + day groups、`PinnedItemsStore` pinned sessions/projects + rail sort、`SearchResultsModel` message/event source filters + match highlights、Reduce Transparency fallback；Swift tests 83；见 ADR-0118）。
- **M3 第一百二十三切片**：LM Studio / reasoning-model 实机修复（旧 `agents` 表缺 name/title/profile/parent_id/worktree/branch 的增量迁移；`agent.probe` 对 reasoning model 使用 1024–2048 token 预算与 60s 超时；`session.create` 统一走 `create_session_with_options`，priority 同时保留 token/USD/time budgets；OpenAI-compatible stream 请求 `stream_options.include_usage` 并在 400 时回退；`send_message` 说明不得发给 user 并给出清晰错误）。实机用 `empty3` 验证 provider probe、README 读取、write_file 审批、文件内容 `LMSTUDIO_OK`、真实 usage（33/220 probe，session 15088/488，非估算）与 600s time budget；Rust 270 / Swift 83）。
- **M3 第一百二十四切片**：风险审批 + 紧凑转录 + Collab 收敛（`ApprovalMode` smart/strict/unattended，默认 smart；`permissions.rs` 确定性分类 workspace/external/host-state/destructive/blocked，扫描 Shell 分段、`cd`、`sh -c`/`eval`/解释器 `-c`/`find -exec`/`xargs`/重定向/命令替换；`Approval` 持久化 `approval_risk`/`approval_reason` 并进入 replay/repair/bundle；`permission.allowed`/`permission.denied` 审计事件；Settings General 三档选择 + `VERLINPARK_APPROVAL_MODE`；`TranscriptProjection` + `ToolTraceRow` 单行工具调用、原地 running/finished、扁平审批条；`CollabSnapshot` 按 parent_id 分组 Worker，Collab 仅 Leader/Manager/Worker/Verifier/Labour + 计划进度；审计修复 `.git` 文件工具写保护、旧 approvals schema 迁移、移除静态 `requires_approval`、修正 `eval`/`sh -c` 递归 root 与 `xargs` 无显式目标；见 ADR-0119；Rust 300 / Swift 89）。

## 如何运行

```bash
just bootstrap
just test
just build
just run
```

或单独运行 daemon：

```bash
just daemon
just cli ping
just cli project-add /path/to/repo --name demo
just cli session-new <project-id> "Your goal"
```

本地状态在 `~/Library/Application Support/VerlinPark/`；daemon 只绑定 `127.0.0.1`。

## 已知问题

- App 首次启动 daemon 失败时只在 Welcome/ErrorBanner 显示；日志在 `~/Library/Application Support/VerlinPark/logs/daemon.log`。
- WebSocket 断线重连没有单元测试。
- Anthropic 工具调用没有真实账号 live 验证。
- `agent.rs` 与 `AppModel.swift` 仍然偏大，需要拆分（见 `docs/AUDIT.md`）。

- **M3 第一百二十五切片**：全量审查修复与优化收口（2,000+ 行审计修复）。新增 `docs/audit/2026-11-09-findings.md`/`.csv`：116 个原始 finding 合并为 65 条，50 Fixed / 10 Partial / 5 Deferred。修复 P0 Git worktree `.git`/common-ref sandbox 逃逸与 TeamPlan task-id 目录碰撞；Integrator 改为 merge 精确 verified commit、clean/base 检查与 Git 锁；retry 重新 Verifier；MCP call 升为 HostState 且 Manager/Verifier 只读；shell classifier 补 keyword/expansion/git -C/php -r/>|；secret roots 覆盖 DB sidecar/artifacts/manifest；recovery 事件可 replay；event mirror 串行排序；db-rebuild 恢复 cost/token、加 daemon lock 与失败回滚；bundle import 校验 path traversal/cross-session；provider EOF/error/JSON/非 SSE/超时/partial usage/tool-id/redaction；shell/read_file/grep/integration output 有界，integration command 进入 Seatbelt；auto-approved Worker 也取 write lease；UI event 分页、selection generation、delta 不进历史、approval live/pending、event disconnect/timeout、自动重连退避、workspace draft 跨视图保留、ACP env 编辑器、ACP/New Session/composer 成功后才清空、Rail 重试、terminal 2MB cap、idle console/terminal sweep、atomic plan_task claim event、item-specific stale guards、numeric validation、Collab skipped 计入完成、org preset 绑定真实配置、auth protocol negotiation。

- **M3 第一百二十六切片**：Collab 动态团队树 + 协调工具。新增 `CollabGraphModel`/`CollabGraphView`：基于 `AgentRecord.parent_id`、TeamPlan、task.queue、事件窗口和 merge queue 的纯投影，左到右 Leader→Manager→Worker→Verifier/Labour 树，递归布局、Bezier 连线、运行状态高亮、实时 tool/任务活动、计划中的 Manager/Task 虚线节点、完成 ghost 隐藏、多 Leader 崩溃容错、55% 可读缩放 + pan/zoom/fit + 宽屏 sheet、节点详情 inspector；`AgentRecord` 增加可选 `task_id`/`department`（additive schema、agent.updated、replay/bundle 兼容），plan Worker/Manager/Verifier/Labour/resolver 自动写入；新增 `coordinate`（note/blocker/unblock/handoff/escalate/decision/list）与只读 `team_status` 工具，coordination.note 进入节点活动和团队状态；plan Worker objective 注入上游 handoff 结果与最近协调记录，失败依赖的 blocked reason 精确到具体 task/status；Keychain API key 改为按需读取，本地 provider 启动不再触发钥匙串提示；Rust 318 / Swift 94。
