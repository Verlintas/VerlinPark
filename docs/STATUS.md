# VerlinPark Status

> 最后更新：2026-12-28（状态摘要；V1 距离复审见 [V1_DISTANCE_ASSESSMENT_2026-12-10.md](V1_DISTANCE_ASSESSMENT_2026-12-10.md)；全量代码审计及修复见 [2026-12-16 审计](audits/2026-12-16-full-code-audit/00-INDEX.md)）
> 当前主线：C1–C12 代码落地（C11 为 loopback + card-only，尚无 inbound 执行桥）；M3.1–M3.6 结构治理完成；CUSTOS Observer 与部分 CUSTOS Advanced 已实现（ADR-0235/0247–0269：SELFTEST-01、完整 L2 RPR-01–RPR-07、完整 L3、project/daemon REC-03 safe mode、REC-04 stop-all-sessions、daemon 侧 marker 签名与 2-of-3 quorum 验证、root-owned baseline vault + 本地 generation anchor + explicit/opt-in automatic vault repair + role/install-key rotation + signed key history/bounded grace/local revocation + signed key-rotation journal/recovery + history-generation anti-rollback + receipt inspection/retention + hash-chained receipt evidence mirror/`db-rebuild` replay/backup inclusion/bundle export-import/imported-bundle retention/erase-compact + read-only Manage Dash receipt card with filter/window/detail + SELF-04/opt-in automatic peer restart）；L4 REC-01/REC-02 已实现并在 disposable VM drill（ADR-0290/0291）；剩余 non-baseline automatic repair、signed/anchored receipt evidence + true cryptographic erasure、remote revocation/transparency、running-image/start-time-confirmed peer recovery 与主机验收。

## 1. 一句话

VerlinPark 已经是一个可运行的 macOS 原生多 Agent 开发区：Rust daemon 拥有状态与调度，SwiftUI 是客户端，四层组织、worktree、Verifier、merge queue、预算、审批、事件回放和关键长期运行能力已实现。当前最大的风险是 S0/S1 安全/一致性缺口、CUSTOS L4/主机验收与发布链路，而不是核心功能缺失。

## 2. 代码与验证

| 项 | 当前值 |
|---|---:|
| Rust crates | 12（含 `vp-custos`、`vp-custos-root`） |
| ADR | 0348 |
| 最近全量 Rust 测试 | 5,496 passed / 0 failed / 6 ignored（2026-12-28，全量 workspace） |
| 最近 release preflight | full passed（2026-12-13，3ae82cca；审计修复后仅复跑 fmt/clippy/全量测试，未复跑完整 preflight） |
| Swift | 847 passed（699 app + 10 browser helper + 138 computer helper），`xcodebuild test` 通过，SWIFT_STRICT_CONCURRENCY=targeted，ENABLE_HARDENED_RUNTIME=YES，SwiftFormat lint 通过 |
| Live provider | DeepSeek `deepseek-flash` 流式/provider-test/完整 Leader 写文件通过；小前缀 cache 97.1–97.4% |
| 当前分支 | `main`（含 2026-12-20 第三轮审计修复） |

## 3. 已完成路线

- Contracted Execution C1–C5：contracts/intent、effect receipts、external gates、runtime pinning、reliability/OTel。
- C6–C10：failure attribution、bounded fan-out、tool search v2/delta snapshots、MCP tasks/elicitation、Code Mode。
- C11：loopback-only A2A facade（card-only inbound，无本地执行权限）。
- C12：advisory progress ledger（bounded、event-backed、永不自动重排）。
- S1–S8：project-scoped identities、assignment/lease/inbox、identity prompts、Worker workspaces、memory、hiring/retirement、org chart、team templates。
- Hardening 1–3：identity/lease/effect/gate/template/evidence 等生产修复。
- E1–E8、R1–R4、C1–C4、D1–D4、Q1–Q4、F1–F5、H1–H5、I1–I6、L1–L5：效率、长任务、checkpoint/ACP/ANN/backup、cache、scaling、source/remote/budget、运行硬化、gap closure。
- M3.1：`vp-store/src/store.rs` 34,939 行 → 6,611 行 parent + 33 个 domain modules；SQL/API 行为不变，390 store tests 通过。
- M3.2：`vp-core/src/agent.rs` 29,496 行 → 2,738 行 parent + 14 个 modules；`vp-core/src/lib.rs` 24,074 行 → 479 行 parent + 23 个 `engine/` modules；行为/API 不变。
- M3.3：`run_loop`/`service`/`service_run`/`runs`/`plans`/`sources` 完成二级拆分；parent 最高 138 行，所有模块 < 3k；module-governance 改为递归扫描。
- M3.4：`vp-cli/src/main.rs` 27,823 行 → 1,160 行 parent + `cli`/`dispatch`/`render`/`rpc`/`tests` modules；CLI 行为不变。
- M3.5：`vp-store` 8 个大模块、`vp-core` plan/memory/service-merge、`vp-daemon/main.rs` 完成二级拆分；新增 store/CLI/daemon module-governance 测试。
- M3.6：`vp-cli/render.rs`、`vp-cli/dispatch.rs`、`vp-daemon/dispatch.rs` 按输出域/命令族/路由族拆分；行为与协议不变。
- CUSTOS：Observer 与部分 CUSTOS Advanced（含 ADR-0288 Presence MVP：摄像头人脸在场锁定、无本人脸解锁、内存低分辨率取证图、Custos 菜单暂停/录入 + 独立 CUSTOS Presence 设置窗口 + AppKit 硬核锁屏 + CGEventTap 逃逸拦截 + 嵌入式 LAAuthenticationView 指纹解锁 + ArcFace CoreML 512 维真 embedding + 多脸并列取证；主机 TCC/真实人脸/多屏/解锁 smoke 待做）。`vp-custos` crate 提供 `custosd`/`custos`、0600 Unix socket、只读 SQLite probe、四进程 heartbeat/launchd 安装器、只读进程 shadow 采样、本地 standard/forensic 诊断包、hash vault（显式 init/verify/repair，可选 local Ed25519 + pinned-key verification，opt-in plist/binary auto-repair）+ hash-chained audit + 单向 shadow notice、普通 SwiftUI 只读窗口（仅 wordmark 为字符艺术）。`vp-custos-root` 提供 SELFTEST-01、完整 L2（`RPR-01`–`RPR-07`）、完整 L3（`CTN-01` pause、`CTN-02` preempt、`CTN-03` verified process-group stop、`CTN-04` worktree/branch quarantine、`CTN-05` merge-entry quarantine、`CTN-06` project dispatch freeze、`CTN-07` expired GUI-lease release）、project/daemon `REC-03` safe mode、`REC-04` cooperative stop-all-sessions、daemon 侧 Advanced marker 签名验证与独立 2-of-3 quorum 验证、root-owned baseline vault + 本地 generation anchor + `custos-install vault-repair --yes` 显式恢复（可选 `--restart-services`）+ `vault-auto-repair --enable` opt-in monitor 自动修复 + `custos-install rotate-role --yes` role key rotation 与 `custos-install rotate-install-key --yes` install-key rotation（支持 bounded `--grace-secs`，并写入 signed `public/keys/key-history.json`；`key-history`/`revoke-role-key`/`revoke-install-key` 提供 inspection 与 explicit local revocation；rotation 前写入 signed root-only pending-rotation journal，下一次 `rotate-*` 自动完成/丢弃中断轮换；最新 history generation 写入 root-only `state/key-history.generation` 并签入 Advanced marker，status/daemon 拒绝旧 generation，ADR-0268），`custos.receipts.list/prune` / `vp custos-receipts*` receipt inspection/retention（ADR-0269：hash-chained `custos/receipts/` evidence mirror、retention tombstone、startup reconcile、`db-rebuild` replay、v1/v2/v3 backup inclusion、hash-verified bundle export/import、imported bundle list/prune retention、erase/compact、`custos.receipts.status/verify/reconcile/export/import/imported.list/imported.prune/erase/compact`；Manage Dash → Diagnostics 有只读 receipt card，支持 status filter、20/50/100/200 行窗口、metadata-only detail sheet 和 imported evidence bundle 列表，不提供 prune/repair 操作），manual `SELF-04` peer-service restart，以及 opt-in automatic peer-role restart；`REC-03`/`REC-04` 使用 daemon target 与 install-key attestation，daemon 同时验证 root-signed intent 的 voting-role 签名。L4 REC-01/REC-02 已实现并在 disposable VM drill（ADR-0290/0291）；其余 L2b–L3d/REC-03/REC-04/marker/quorum/vault-repair/auto-repair/key-rotation/receipts/SELF-04/peer-auto-restart 主要为测试覆盖。剩余 non-baseline automatic repair、signed/anchored receipt evidence 与 true cryptographic erasure、remote revocation/transparency、running-image/start-time-confirmed peer recovery 仍未实现；Observer 尚未在主机安装验收。

## 4. 本轮新增

### Full audit remediation round 8 (2026-12-28)

- CUSTOS: daemon Ed25519 challenge key lifecycle (0600 seed + public key), root `custos-install enroll-daemon-key` enrollment/replace, backward-compatible protocol challenge fields; live two-step action RPC enforcement remains documented follow-up (ADR-0344).
- Swift: AppModel reduced to ~11.9k lines via Approvals/Workspace/Claims extensions; CUSTOS receipt/policy localization and accessibility metadata; 699 app + 10 browser + 138 computer helper tests pass (ADR-0345).
- Quality: split `agent.rs`, `diagnosis.rs`, `tooling/code.rs`, and `store.rs` into thin parents + child modules; removed governance entries; fixed moved test wrappers and protocol custos test split (ADR-0346).
- Providers/remote: structured `ContentFiltered`/`Refused`/`UnknownCompletion` errors (non-retryable), MCP ack bounded reader diagnostics (ADR-0347).
- Store/search/backup: deterministic search ordering/empty query, mirror error marker semantics/rebuild rejection, imported approval/merge/project/manifest edge hardening (ADR-0348).
- Integration fixes: parallel shell contract check allows zero-delta read-only commands; template validation allows leader-only templates; store marker clears on successful append; daemon challenge test chmod fix.
- Verification: 5,496 Rust passed / 0 failed / 6 ignored; 847 Swift passed (699 app + 10 browser + 138 computer helper); fmt/clippy/SwiftFormat clean.

### Full audit remediation round 7 (2026-12-26)

- Store/ops: serialized in-process Store open/migration with 30s busy timeout + 12-thread open stress test; remote-import ownership acquisition/replacement and merge-drain concurrent claim/release regression tests; schema v3 stable.
- Runtime: parallel authorization parity (Verifier restrictions, experimental consent, CUSTOS containment, contract mutation delta fallback) and cancellation joins tasks before effect/journal cleanup; read-only parallel shell retained.
- Store: additional stored-JSON mappers fail closed; bundle import template/event/project checks + event caps; manifest refresh includes claim mutations.
- Providers/tooling: remote ledger persists completion before clearing in-flight; ACP accepted-response body draining bounded; PDF/Office in-process parser concurrency capped at two slots per family.
- Quality: split `process_supervisor.rs`, `computer.rs`, and `tooling/lsp.rs` into thin parents + child modules (all <3,000 lines), removed from governance allowlist; fixed moved test module wrappers and restored `process_supervisor/safety_suite.rs`.
- Not completed this round: live CUSTOS challenge RPC protocol wiring (agent stopped after finding no trusted daemon key publication path; ADR-0329 requirement remains), Swift notification seam/AppModel polish (agent declined camera-related work).
- Verification: 5,493 Rust passed / 0 failed / 6 ignored; Swift unchanged at 846 passed (698 app + 10 browser + 138 computer helper); fmt/clippy clean.

### Full audit remediation round 6 + regression review (2026-12-22)

- First regression review of committed remediation (`a75f5bd6..f38902b9`) produced 5 reports in `docs/audits/2026-12-22-regression-review/` plus `00-INDEX.md`; 12 HIGH regressions were fixed: parallel shell read-only restriction, supervisor denial fail-closed, newest bounded event windows, v1 restore pre-swap anchor staging, synchronous validation ordering, base-commit resolution, stale Integrator status CAS fence, marker-only stop → unknown, durable remote-import ownership + drainer claims (schema v3), root failure-settlement errors, Presence model_available/enrolled/publish fail-closed, OpenAI cumulative tool args, MCP SSE empty data-line cap.
- Round-6 remaining items also implemented: store fail-closed mappers/template checks, compaction epoch/token estimation/checkpoint bounds/remote ledger intents, AP-7 e2e accounting tests, CUSTOS Ed25519 challenge/receipt helpers + launchd/diagnostics hardening, approval AP-7 tests, cache-price segmented scope reservations, bounded ACP SDK queue.
- Verification: 5,481 Rust passed / 0 failed / 6 ignored; 846 Swift passed (698 app + 10 browser helper + 138 computer helper); fmt/clippy/SwiftFormat clean. Still open: RG-M3/RG-M6 end-to-end tests, RG-A7/RG-M5 coverage, schema concurrent-open intermittency, live/GUI/soak/VM drill/release preflight/signing.

### Full audit remediation round 5 (2026-12-21)

- Store: malformed program/milestone JSON and unknown statuses fail row conversion; bundle templates reject empty names/versions/departments; import rehydrate requires a usable base commit; manifest refresh covers project config and source collection/label mutators (with error-response tests).
- Approvals: lineage ambiguity/cross-session and strict-parser edge tests; concurrent operator-vs-timeout resolution has one winning transaction/event.
- Providers/remote: ACP probe shares prompt protocol-version validation and fails closed; malformed remote ledger completion stays InProgress.
- Verifier/runtime: Verifier shell/run_project_task contexts deny network/source reads/remote access/durable process supervision/test-cache reuse/Git branch writes; verification clones use `--no-hardlinks --dissociate`; integration commands poll persisted cancellation and trigger preemption/rollback.
- CUSTOS: launchctl verifies plist/program/owner identity; audit rejects torn tails and missing log with anchor; LaunchAgent plist/head checks are no-follow; CUSTOS socket uses an exclusive lock and stale-socket probe.
- Swift: AppModel reduced to ~12.8k lines via TerminalConsole/Events/Notices extensions; localized CUSTOS/Dashboard/Manage Dash/Presence strings and accessibility labels/values; localization tests added.
- Quality: split `tool_bundle`, `team_template`, `run_journal`, `prompt_cache`, `contract`, `forge` into thin parents + child modules (all <3,000 lines) and removed them from the governance allowlist.
- Verification: 5,466 Rust passed / 0 failed / 6 ignored; 844 Swift passed (696 app + 10 browser + 138 computer helper); fmt/clippy/SwiftFormat clean.

### Full audit remediation round 4 (2026-12-20)

- Store: repair preserves legacy projection-only questions, progress, plan tasks, steering, continuations, recoveries, artifacts, test cache, coordination/orchestration/scaling projections when event families are absent; corrected orchestration decision/recovery event-kind checks so event-backed rows still rebuild.
- Approvals: parallel authoritative evaluation emits `permission.allowed` for External+ with `parallel: true`; expanded supervisor lineage and strict parser tests.
- Merge/Verifier: integration commands carry session/agent/task attribution + process supervisor with bounded 900s timeout/preemption shortening; ambiguous remote bundle heads fail closed; Verifier isolation limits documented.
- Providers/tooling: media helper discovery rejects symlinks; Office extraction has a 30s timeout; remote ledger duplicate completion fails closed.
- CUSTOS: launchctl empty-output fail-closed and PID/identity checks; root daemon receipt binding; discovery/plist symlink checks; Presence additive health fields fail closed; signed challenge-response remains documented as open.
- Swift/browser: helper validates `snapshot_generation` authoritatively; AppModel extracted CUSTOS policy/receipt extensions; Presence missing model enters UNAVAILABLE/fail-closed with accessibility labels.
- Verification: 5,455 Rust passed / 0 failed / 6 ignored; 840 Swift passed (694 app + 8 browser + 138 computer helper); fmt/clippy/SwiftFormat clean.

### Full audit remediation round 3 (2026-12-20)

- Approvals: supervisor review reserves/settles USD and records partial usage; strict JSON reply parser; live/acyclic lineage validation (legacy literal `leader` root tolerated when no Leader row exists); actor-attributed resolution; imported approvals read-only; timeout race winner; manifest rebuild validates grants/templates/audits; duplicate replay no longer masks current denial.
- Store/runtime: merge-start writes a transactional `merge_queue.updated` event; repair preserves legacy projection-only rows; `VERLINPARK_SQLITE_SYNCHRONOUS=NORMAL|FULL`; 4,096 output cap is consistent; empty tool-call IDs normalize before journal repair; process output has a kernel size bound and persisted nonce-fenced stop intent.
- Providers/CUSTOS/tools: ACP queues bounded; ambiguous provider retries default off; MCP task metadata/expiry tightened; tool-output paging/turn shaping bounded; web_search cache key/response bounded; legacy projects default hardened shell policy; read-jail/toolchain paths tightened; `fetch_url` strips query/fragment; replayed CUSTOS receipts require applied status + postcondition.
- Swift: targeted strict concurrency; daemon env allowlist/log handle cleanup; polling/overlap/input-shield/dashboard/onboarding/Presence-off/connection-timeout fixes; new regression test.
- Verification: 5,448 Rust passed / 0 failed / 6 ignored; 839 Swift passed (693 app + 8 browser + 138 computer helper); fmt/clippy/SwiftFormat clean. Still open: remaining MEDIUM/LOW audit items, live-provider/72h soak/GUI acceptance, CUSTOS root-action VM drill for new signature/receipt changes, full release preflight/DMG/signing, AppModel split/localization/accessibility.

### Full audit remediation round 2 (2026-12-19)

- Store: schema v2 + ordered migration ledger, transactional convergence, private DB/WAL/SHM/mirror modes; verify separates `integrity_valid`/`authentic` and never marks unsigned v2 valid; v1 ZIP restore preserves the anti-rollback anchor and enforces entry/size caps before extraction; import compensates partial writes; manifest capture uses a read-only WAL snapshot; search uses Unicode-safe snippets and merges FTS+LIKE hits.
- Merge/ops: daemon sweeps stale merge-queue rows, verification checkouts, and remote orphans; single `delegate` holds the workspace lock through finish; coding tasks require explicit write scope; remote local-Git helpers are timeout/process-group/output bounded.
- Budget/runtime: fixed run-clock time reaches governor views; rescue rejects fixed looping work and revalidates under lock; effects pressure precedes readiness; GUI helper waits are preemptible; browser generation is rechecked under the lock; `run_script` pause/cancel bookkeeping is complete; instruction core is content-versioned; checkpoint ownership/bounds/order are validated.
- CUSTOS: diagnostics rate-limited; root discovery/data ownership checked; rotation rollback retains journals; `Engine::add_project` records hardened shell policy; mirror failures surface; audit no-follow/inode checks; test-only guard overrides restricted.
- Release/quality: release tags now require `scripts/release-preflight.sh full` and `verify-dmg.sh`; CI covers helper SwiftFormat, backup drill, harnesses, and `Package.resolved`; Browser helper has 8 tests; hardened runtime is enabled; workspace-wide module governance scans all Rust sources with a burn-down allowlist.
- Verification: 5,435 Rust passed / 0 failed / 6 ignored; 838 Swift passed (692 app + 8 browser + 138 computer helper); fmt/clippy/SwiftFormat clean. Still open: many MEDIUM/LOW audit items, live-provider/72h soak/GUI acceptance, CUSTOS root-action VM drill for the new signature/receipt changes, and full release preflight/DMG/signing.

### Collab Agent Inspector and Direct Channel (2026-11-22)

- Clicking a live Agent node opens a bounded inspector with Overview/Context/Conversation/Messages/Activity.
- `agent.inspect` exposes agent-scoped task/context/usage/timeline/steering/inbox data without raw prompts, tool payloads, or secrets.
- `agent_event_index` is a derived SQLite index rebuilt from events.
- `agent.message.send` routes running/waiting Agents to steering, idle identity Agents to the project inbox, and idle ephemeral Agents to typed `AGENT_NOT_ACTIVE`; it never fabricates instant delivery or approval.
- Rust 4,534 / 0 failed / 6 ignored; Swift 474 app + 132 helper; fmt/clippy/swiftformat/xcodebuild pass.

### Live DeepSeek validation

- 真实 provider 验证：stream、`provider-test`、4-turn live cache-bench、完整 Leader → `write_file` → idle。
- 完整流程：3 calls / 35,614 input / 188 output / 34,688 cache-read，cache hit **97.1–97.4%**；文件内容精确。
- 修复空 `tool_calls` 兼容性和预算估算过度保守；20k/60k/120k budget 的行为均已实测（后两者不是伪造成功）。
- 小前缀 smoke 不宣称 99.84%；200k 长前缀 live acceptance 仍未运行。

### M3.6 dispatch and render split

- `vp-cli/render.rs` 7,999 → 33 行 parent + 18 个输出域 modules；`print_human` 保持原 first-match 顺序。
- `vp-cli/dispatch.rs` 6,918 → 482 行 parent + 23 个命令族 modules；425 个 `Command` variants 穷举路由，arm 内容保持。
- `vp-daemon/dispatch.rs` 5,442 → 339 行 parent + 11 个路由族 modules；469 个 top-level match arms 保持，`task.stalls → session` alias 保留。
- 新增 ADR-0228；CLI/daemon 行为、RPC method/params、输出、认证、路由不变。

### M3.5 store, core tail, and daemon split

- `vp-store`: employment 4,798 → 549 + 8 modules；backup 2,592 → 8 + 4；workspaces 2,402 → 1,174 + 5；memory 2,367 → 9 + 5；sources 2,339 → 11 + 7；plans 2,092 → 10 + 6；identity_memory 2,083 → 979 + 3；coordination 2,041 → 919 + 3。
- `vp-core`: plan 2,495 → 61 + 6；engine/memory 1,955 → 23 + 7；service/merge 1,894 → 5 + 3。当前最大 core module 为 `agent/run_loop/body.rs` 1,954。
- `vp-daemon/main.rs` 8,216 → 231 + dispatch/http/sweepers/errors/server/backup_status/params/tests；RPC/认证/路由不变。
- 新增 `vp-store`/`vp-cli`/`vp-daemon` 的 module-governance 测试；store parent < 8k、module < 3k。
- 新增 ADR-0226/0227。

### M3.4 CLI entrypoint split

- `vp-cli/src/main.rs` 27,823 → 1,160 行。
- `cli.rs` 4,049 行：clap model 与参数枚举。
- `dispatch.rs` 6,918 行：命令 match，`run_command(command, discovery, json)`。
- `render.rs` 7,999 行：JSON/human/CSV 输出。
- `rpc.rs` 180 行：RPC/discovery helpers。
- `tests.rs` 7,594 行：原 29 个测试模块 / 145 tests，不改写断言。
- 命令行参数、输出、exit code、RPC method/params、discovery 行为不变。
- 同一轮继续拆分 `agent/tools.rs`（2,911 → 14 行 parent + 4 modules）与 `agent/context.rs`（2,765 → 36 行 parent + 5 modules）；当前最大 core module 为 `agent/run_loop/body.rs` 1,954 行。

### M3.3 second-level module split

- `agent/run_loop.rs` 4,822 → 18 行 parent + 8 modules。
- `agent/service.rs` 3,951 → 10 行 parent + 8 modules。
- `agent/service_run.rs` 3,298 → 13 行 parent + 11 modules。
- `engine/runs.rs` 3,245 → 138 行 parent + 6 modules。
- `engine/plans.rs` 2,738 → 49 行 parent + 7 modules。
- `engine/sources.rs` 2,618 → 9 行 parent + 7 modules。
- `module_governance` 改为递归扫描，module budget 从 6k 收紧到 3k；当时最大模块 `agent/tools.rs` 2,911 行。

### M3.2 core module split

- `vp-core/src/agent.rs` 29,496 行 → 2,738 行 parent + 14 个 `agent/` modules。
- `vp-core/src/lib.rs` 24,074 行 → 479 行 parent + 23 个 `engine/` modules。
- 597 个 `impl Engine` 方法与 51 个 tail helpers 各保留一次；行为/API 不变。
- 新增 `module_governance` 测试：parent < 8k 行、domain module < 6k 行。
- 剩余较大模块：`agent/run_loop.rs` 4,822、`engine/runs.rs` 3,245、`engine/plans.rs` 2,738、`engine/sources.rs` 2,618。

### C11 A2A

- `vp-a2a` crate：bounded Agent Card/task/SSE、JSON-RPC lifecycle、in-memory store、constant-time bearer token、loopback-only URL/bind。
- daemon `a2a.status/tasks/card/start/stop/policy.set`、CLI、`a2a.start` explicit approval。
- Inbound 仍是 card-only rejected：没有 capability contract 就不给本地 tool/file/shell/network/model 权限。
- task list 是 bounded operational memory，重启丢失，不作为 Verifier/merge evidence。

### C12 progress ledger

- `vp-protocol::progress` + `vp-core::progress_ledger`：bounded rounds、严格 r1/r2 序列、deterministic status、`render_brief`、advisory-only。
- `progress_rounds` event/projection、`session.progress(.report)`、`vp progress`、Leader/Manager `report_progress`、replay/repair。
- Swift ProgressCard/AppModel/Dashboard 接入。
- 永不选择/claim/skip/retry/cancel/replan/merge，不改预算/容量。

## 5. 已知边界

| 边界 | 影响 | 下一步 |
|---|---|---|
| A2A card-only | 不能真正接收/恢复外部任务 | capability contract + external gate bridge（需要 partner） |
| A2A in-memory | 重启/停止丢 task list | 若需要，DB projection + replay |
| store 拆分 | 纯移动，无行为变化 | 继续拆 `agent.rs`/`lib.rs` |
| 发布 | 仅 ad-hoc DMG，无签名/公证/Sparkle | 发布链路生产化 |
| 分布式 | 同机 SQLite lease，无跨主机调度/merge ownership | 独立分布式项目 |
| 沙箱 | Shell 写入隔离，读取/网络/daemon 写入未完全隔离 | 读取/网络策略 |
| 事件溯源 | audit stream + projections，不是完整 replay | 补 projection/archive rebuild |
| Code Mode | 仅 registry tools、best-effort schema、非 exactly-once | 保持约束，补边缘测试 |
| Swift UI | 无完整自动化 UI 套件 | 关键窗口 smoke/UI tests |

## 6. 推荐下一阶段

1. **可用性优先**：把本次 live smoke 固化为可重复的 opt-in 测试/脚本，继续验证首次使用、恢复、备份与真实 provider 失败路径；结构拆分降为按需。
2. **发布生产化**：Developer ID、notarization、Sparkle/自动更新、干净 Mac smoke。
3. **C11 partner gated**：只有有真实 partner 时接 inbound execution/gate bridge。
4. **分布式 runtime**：跨主机 lease/fencing、merge ownership、远程环境复现。
5. **持续质量**：live provider/cache benchmark、Swift UI automation、adversarial corpus 扩展。

## 7. 非目标

- 自由 swarm / 群聊。
- 无 partner 的公网 A2A。
- OS-level Code Mode sandbox 宣称。
- exactly-once provider/remote 宣称。
- 用 attribution/replay/progress ledger 自动合并。
- 隐藏模型路由或自动 DAG 重写。

## 8. Capability matrix

| 能力 | 状态 | 主要入口 | 备注 |
|---|---|---|---|
| Session/worktree | 完成 | `session.*`, worktree | 每 session 独立 branch；diff 基于 base commit |
| 四层组织 | 完成 | TeamPlan/delegate | Leader→Manager→Worker→Labour |
| Verifier | 完成 | `submit_verdict` | 独立 detached clone；无 write/edit |
| Merge queue/Integrator | 完成 | `merge_queue.*` | `--no-ff`、diff check、失败回滚 |
| 预算/容量 | 完成 | `session.budget.*`, `agent.info` | token/USD/time + 全局容量 + reservations |
| 审批 | 完成 | `approval.*` | smart/strict/unattended；模板/去重/attention |
| Shell sandbox | 部分 | shell/process | 写入 Seatbelt；读取/网络/daemon 写入未完全隔离 |
| 事件/回放 | 部分 | `session.replay`, `db-rebuild` | audit + projections；不是完整 event sourcing |
| MCP | 完成 | `mcp.*` | stdio/HTTP/SSE；pins；async tasks；elicitation |
| ACP | 完成 | `delegate_acp` | stdio + HTTP/WS；远程是 trusted external |
| Code Mode | 完成 | `run_script` | QuickJS+oxc；无 ambient capability；不是 OS sandbox |
| A2A | 部分 | `a2a.*` | loopback card-only；无 inbound execution |
| Progress ledger | 完成 | `report_progress`, `session.progress` | advisory only；无自动动作 |
| Identities S1–S8 | 完成 | `agent.*` | org chart/team templates/retirement |
| Programs | 完成 | `program.*` | milestone controller；无 LLM planner |
| Remote workspace | 部分 | `remote_*` | SSH helper；不复现远程环境 |
| Backups | 完成 | `backup.*` | v1 ZIP + v2 encrypted + v3 signed |
| Updates | 部分 | `update.*` | 检查/下载；无 Sparkle 自动安装 |
| UI | 完成（手动 smoke） | SwiftUI | 无完整自动化 UI 套件 |

## 9. Architecture debt

1. `vp-core` 的 `lib.rs`/`agent.rs` 与主要领域模块已完成 M3.2/M3.3/M3.5 拆分；parent 最高 138 行。
2. `vp-cli` 入口、render、dispatch 已完成 M3.4/M3.6 拆分；剩余最大 CLI 文件是 `cli.rs` 4,049（clap model）与 `tests.rs` 7,594（测试）。
3. `vp-daemon/main.rs` 与 dispatch 已完成 M3.5/M3.6 拆分；最大 route family 为 `dispatch/session.rs` 1,122。
4. 当前最大 core modules：`agent/run_loop/body.rs`（1,954）、`agent/run_loop/tool_calls.rs`（1,923）、`engine/checkpoints.rs`（1,558）、`engine/usage.rs`（1,319）、`engine/agents.rs`（1,249）。下一轮可拆 `body`/`tool_calls`/`checkpoints`/`usage`。
5. `store` 已完成 8 个大模块二级拆分；`schema.rs` 2,931 仍是单一有序单元，`team_template`/`programs` 等仍 >1.5k。
6. 事件投影覆盖仍以关键 session 状态为主；plan_task_progress、A2A task list 等是操作状态。
7. 审批/契约/effect 的门控顺序已共享 `authorize_tool_call`/`prepare_tool_effect_gate`/`finish_tool_call`；新增 gate 必须改共享 helper。
8. `module_governance` 覆盖 core/store/CLI/daemon：parent < 8k 行、domain module < 3k（CLI/daemon 使用各自预算）。

## 10. Release checklist

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`
- `xcodebuild test` against generated project
- Clean Mac install + first-run wizard
- DMG checksum + notarization
- Live provider probe (env key required)
- Backup/restore smoke on a copy of the data directory
- Worktree cleanup / target size check
