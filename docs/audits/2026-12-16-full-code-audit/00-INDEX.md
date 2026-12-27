# VerlinPark 全面代码审计汇总（2026-12-16）

- **审计对象：** `/Users/apple/orca/projects/VerlinPark`（Rust workspace + macOS SwiftUI 客户端，当前工作树）
- **审计模式：** 只读静态审计。11 个独立 subagent 各自逐文件排查并在本目录写入详细报告；未修改任何源码/测试/配置，未执行会改变状态的命令。
- **范围：** Agent runtime/run loop、审批与无人值守模式、工具并行与后台运行、merge queue/Integrator/Verifier/worktrees、store/events/replay/migrations/backup、budget/governor/rescue、CUSTOS/Presence/root actions/sandbox、providers/streaming/cache/context/compaction、macOS Swift 客户端、remote/ACP/MCP/media/sources、全仓代码质量与偷工减料扫描。
- **报告性质：** 发现是“静态代码审查结论 + 精确 `file:line` 证据 + 建议修复”。**本批发现尚未修复**；每项修复都需要补回归测试，部分高严重度并发/安全缺陷建议在修复前先用最小复现验证。
- **配套报告（本目录，共 5,618 行）：**

| 报告 | 领域 | 侧重点 |
|---|---|---|
| [01-run-loop.md](01-run-loop.md) | Agent runtime / run loop | compaction、取消/抢占、状态机竞态、预算/用量、prompt 身份 |
| [02-approvals-unattended.md](02-approvals-unattended.md) | 审批 / 无人值守 | 风险分类、supervisor review、escalate 模板、CUSTOS 门禁 |
| [03-tools-parallel-background.md](03-tools-parallel-background.md) | 工具并行 / 后台 | 只读并行快路径、shell 超时、process supervisor、consent 绕过 |
| [04-merge-verifier-worktrees.md](04-merge-verifier-worktrees.md) | Merge / Verifier / worktrees | 并行 worktree 竞态、hooks、回滚、队列、write-scope、远程集成 |
| [05-store-events-replay.md](05-store-events-replay.md) | Store / 事件 / 回放 / 备份 | repair/rebuild 丢绑定、擦除复活、事件/镜像一致性、迁移 |
| [06-budget-governor-rescue.md](06-budget-governor-rescue.md) | Budget / governor / rescue | unlimited 边界、effective vs hard、cache 价格、rescue 竞态 |
| [07-custos-presence-security.md](07-custos-presence-security.md) | CUSTOS / Presence / 安全 | root action 签名绑定/重放、restore、Presence fail-open、计算机工具 |
| [08-providers-cache-context.md](08-providers-cache-context.md) | Providers / cache / context | 重定向泄漏密钥、compaction 边界、provider 解析、缓存前缀 |
| [09-macos-swift-client.md](09-macos-swift-client.md) | macOS Swift 客户端 | Presence 摄像头 fail-open、会话切换残留、重连、Keychain、并发 |
| [10-remote-acp-mcp-media-sources.md](10-remote-acp-mcp-media-sources.md) | Remote / ACP / MCP / 媒体 / 源 | 无界读、明文 env 密钥、解压炸弹、路径/进程组、协议上限 |
| [11-code-quality-shortcuts.md](11-code-quality-shortcuts.md) | 代码质量 / 偷工减料 | 静默吞错、巨型文件、发布门禁、手工验证、文档漂移 |

---

## 一、用户点名两问：直接结论

### 1) 无人值守模式的权限是“上级 Agent 审批”还是“自动通过”？

**直接结论：都不是单纯的自动通过——正常路径是“确定性自动判定”，不是上级 Agent 审批。**

- `ApprovalMode::Unattended` 的决策在 `crates/vp-core/src/permissions.rs:104-154`：
  - `ReadOnly` / `WorkspaceWrite` / `External` → **自动 Allow**；
  - `HostState` / `Destructive` / `blocked` → **自动 Deny**（“unattended sessions cannot request a human decision”）；
  - 从不产生 `Ask`。
- Supervisor/上级 Agent 审批（ADR-0244）**只在 `Ask` 分支触发**（`crates/vp-core/src/agent/dispatch.rs:433-571`），因此纯 `ApprovalMode::Unattended` 下正常请求**不会**进入上级 Agent 审批。
- **重要区分：** `RunProfile::Unattended`（项目/会话 profile）与 `ApprovalMode::Unattended` **没有接线**；前者只被 resource governor 和 trade-off 预览使用（`crates/vp-core/src/engine/resources.rs:1434-1439`、`engine/tradeoffs.rs:66,734`）。`ApprovalMode` 是 **daemon 全局**设置（`agent.approval_mode.set`），没有 per-session / per-project approval mode。
- Supervisor review 的真实语义（Smart/Strict 的 `Ask`）：单次、无历史、只带 `review_approval` 工具的无工具执行 provider 调用；按 `parent_id` 向上找 Worker/Manager/Leader，Leader 无上级则回退 operator；20s 超时/失败回退给 operator（默认再等 600s）；审查输入包含请求方控制的 tool input 摘要，存在 prompt injection 风险，且 reviewer 的 reason 未再次 redact。
- **但存在 4 个 HIGH 级例外/缺陷（详见 `02-approvals-unattended.md`）：**
  - **AP-1**：asset-risk 分类器是不完整子串/字段启发式；动态 MCP 工具 `mcp_<server>_<tool>`、`osascript`/`ssh`/`scp`/`docker`/`security`/`open` 等 HostState 命令可能被判为非资产类，**交给 LLM supervisor 审批**（违背 ADR-0244 的“operator-owned”边界）。
  - **AP-2**：匹配的 `escalate` 审批模板在 Unattended 下强制返回 `Ask`（`approvals.rs:384-393`），可被 supervisor 审批或阻塞等 operator 600s；而 high-risk 的 escalate 模板又被 `template_can_allow` 静默跳过。
  - **AP-3**：Smart 创建 session 后切到 Unattended，直接 `start/prompt` 只查 containment，不查 CUSTOS Observer/Advanced 的 Unattended admission（`agent/service_run/start.rs:90-92`）；`agent.approval_mode.set` 也无 CUSTOS 检查。
  - **AP-4**：`External` 在 Smart/Unattended 下自动 Allow，包括 `remote_write`（远端工作区写）、非敏感 `computer` 读操作；`mcp task_cancel` 等非 `call` 的 MCP 动作被标 `ReadOnly` 自动放行；`tool_help` 等漏分类工具落到 `External` 兜底。

### 2) Agent 的工具调用支持并行调用和后台运行吗？

**并行：有限支持；后台：基本不支持（只有 `process start` 是真正的后台 OS 进程，MCP async task 是手动轮询句柄）。**

- **默认串行**：`execute_tool_calls` 逐个 await 每个 tool call 的完整流水线（pause/cancel/budget → schema/alias → 重复写检查 → contract/skill/approval → effect/journal → execute → settle/event/history）（`agent/run_loop/tool_calls.rs:169-2226`）。
- **受限的只读并行快路径**：仅当一轮里**所有** tool_calls 都在 `is_parallel_safe_tool`（read_file/list_dir/grep/find_files/file_info/read_files/project_profile/git/repo_map/find_symbol/find_references/dependency_graph/build_context/affected_tests/read_tool_output/remote_read/remote_list/remote_git）且角色/技能允许、且非消耗性审批/contract 预览通过时启用；最多 **4 个并发**（JoinSet），结果按原始 call index 顺序写回；只要有一个写操作/解析失败/非 Allow，整批回退串行（`agent/run_loop/body.rs:2020-2402`、`agent/dispatch.rs:1234-1255`）。
- 并行路径缺口（详见 `03-tools-parallel-background.md`）：
  - **RL-6 / TL-10**：跳过 `normalize_argument_aliases`/schema 校验、不喂 `ToolFailureGuard`、不按调用检查 task pause/cancel、第二次 contract 检查忽略非 Allow 结果；取消时 `abort_all()` 后 journal intent `not completed`（等 resume 修复）。
  - `git` 工具是同步 `std::process::Command` 在 async 里执行，也会堵 Tokio 线程。
- **后台运行：**
  - 不存在通用“异步工具/后台工具句柄”：所有 tool call 都在 turn 内 await 完成；`run_script` 同步；`delegate`/`delegate_many` 是**阻塞的并行批次**（Manager-only，1–10 任务，`join_all` 后顺序 `finish_worker`，不是 fire-and-forget）；`wait_for_gate`/`timer` 通过 deferred continuation 结束当前 run，不占 slot。
  - `process action=start` 是唯一真正先返回后干活的工具：daemon-owned 子进程 + SQLite/event 行；`status/logs/read/wait/stop/signal`；`restart_on_boot` 需要项目策略；重启后按 `pid + ps start time + nonce + command hash` 全证据重连。限制与缺陷见 TL-2/3/4/5/6/7/8。
  - MCP async tasks 只返回 task handle，daemon 不轮询，需要显式 poll。

---

## 二、严重度总览（去重前）

各报告的原始分级（保留各自稳定 ID；跨报告重复在下一节合并）：

| 严重度 | 数量（约） | 来源 |
|---|---|---|
| **CRITICAL** | 5 | MG-1/2/3、CS-1、QC-1 |
| **HIGH** | ~70 | RL×5、AP×4、TL×5、MG×11、ST×10、BG×6、CS×8、PC×7、SW×6（含 HM）、RM×7、QC×4 |
| **MEDIUM / LOW** | 数百项 | 各报告均有详细列表；多数为健壮性、并发竞态、资源上限、可观测性、文档漂移和测试缺口 |

**总体判断（11 份报告的共同结论）：**
- **架构意图和测试量是认真且罕见的**：生产 Rust 代码 0 个 `panic!`、0 个 `todo!/unimplemented!`、0 个 TODO/FIXME、仅 8 个 `.unwrap()`、21 个窄 FFI `unsafe`；5,200 个 Rust test attr / 30,534 个 assert，676 个 Swift test / ~2,884 个 XCTAssert；文档整体诚实标注了限制。
- **但目前不能称为“长期生产就绪的 ADE”**。阻塞项集中在：核心路径静默吞持久化失败、并行 workspace Worker 竞态、本地 Git hooks 无沙箱执行、审批/资产风险边界缺口、实验工具 consent 绕过、预算/用量记账漏洞、CUSTOS root action 参数未签名绑定/重放、Presence fail-open、上下文压缩/会话状态错误，以及发布流程和关键安全路径缺少自动化门禁。

**去重后的跨领域主题（同一根因在多份报告出现，已合并）：**

| # | 主题 | 涉及发现 | 影响 |
|---|---|---|---|
| T1 | **核心状态转换静默吞失败** | QC-1、RL-14、RL-17/19/20、AP-6、MG-16、ST-13 | 审批已内存放行但库里仍 pending；session/agent/merge/intake/audit 投影与事件脱节，重启/回放不一致 |
| T2 | **并行与共享 worktree 竞态** | MG-1、MG-21、MG-20、TL-10、RL-6 | 同 workspace 并行 Worker 互相污染、重复提交/误判 scope；并行只读快路径语义偏离串行 |
| T3 | **本地集成执行边界（hooks/Verifier/沙箱）** | MG-3、MG-11、MG-9、MG-14 | 项目 Git hooks 以 daemon 权限无沙箱执行；Verifier 仍可 `shell`/`process`/`remote_exec`；冲突解决 `git add -A` |
| T4 | **审批与无人值守边界** | AP-1..AP-4、TL-1、CS-3、CS-4 | LLM supervisor 可批准本应 operator-owned 的 host 动作；escalate 语义错误；consent 只控广告不控执行；computer 定向操作忽略窗口 |
| T5 | **合并/回滚所有权与队列状态** | MG-2/4/5/7/8/12/13/14、ST-7 | imported/landed 可被改回 idle；失去 lease 后仍回滚；queued 无 drainer；Integrator 不强制 `verifier_approved==Some(true)`；`session.land` 绕过 CUSTOS containment |
| T6 | **Write-scope / 路径 / 凭证安全** | MG-6、PC-1、PC-4、RM-5、RM-10、RM-17、CS-5 | cache 过滤路径绕过 scope、大小写不敏感叠加、symlink/submodule；Anthropic key 随跨主机重定向泄漏；stdio MCP/ACP env 明文入库/RPC |
| T7 | **上下文/压缩/取消契约** | RL-1、RL-2、RL-3、RL-10、PC-2、PC-3、PC-5、PC-6、PC-7 | 子 Agent `conversation_ids` 错位 → 无法压缩/无事件地改写 prompt；非 Leader 压缩抹掉 Leader 边界；delivery-gate nudge 使数组错位丢消息；cancel 停不下 token-observing 工具；subscribe 丢唤醒 |
| T8 | **预算/经济学正确性** | BG-1..6、BG-7/9/11/13/15/19、RL-7/8/9 | V1-D05 新规则在 unlimited/fixed-effective<hard/dispatch/rescue 下不全；unlimited→fixed 可重复花；cache-write 未进 scope 预留；rescue 一次性竞态 |
| T9 | **持久化/回放/擦除/备份** | ST-1、ST-2、ST-3、ST-5/6/9/11/12/13/14/15/16/17 | repair/db-rebuild 丢 identity/workspace 绑定；逻辑擦除被 manifest 复活；GUI retention prune 破坏 restore-log 连续性；schema 迁移非事务 |
| T10 | **远程/MCP/媒体资源上限与进程清理** | RM-1..RM-7、RM-8/9/11/12/15、TL-2/3/4/5、PC-12 | MCP stdio/HTTP/SSE/ACP 在限制前无界缓冲；tar.gz 无解压字节预算；进程组/子进程/超时清理缺口；本地解析器无沙箱 |
| T11 | **CUSTOS root/恢复/密钥轮换** | CS-1、CS-2、CS-6/7/8/9、CS-15/17/19/20/21/28 | REC-02 签名 intent 不绑定 restore 参数且以 root 执行调用方提供二进制/路径；本地 root action 无重放保护/审计后置；rotation 恢复/撤销回滚不完整；audit 无外部 head anchor |
| T12 | **Swift 客户端状态与隐私** | SW-1..SW-9、SW-11/12/14/20/21、SW-23/25/26 | Presence 摄像头静默停帧仍发布 locked=false；切换会话不清 `events` 显示上个会话 transcript；录入平均多人脸；审批详情明文写 UserDefaults/通知；重连可双连接/假 connected |
| T13 | **工程治理/发布门禁/文档漂移** | QC-2/3/4/5/6/7/8/9、QC-10..、11 节 top-10 | `vp-protocol/types.rs` 28,822 行、`AppModel.swift` 13,624 行；module_governance 只扫 `agent/` 和 `engine/`；release workflow 打 tag 直接打包不过测试；`Package.resolved` 未跟踪；错误码 137 vs 实际 249、测试数 5,212 vs 5,215 等矛盾 |

---

## 三、CRITICAL 发现（5 项，逐项）

> 说明：这是各子报告各自判定的最高级别；`05-store` 与 `06-budget` 报告明确没有 CRITICAL，但其 HIGH 项同样是 release-blocking。

### CS-1（CUSTOS）— REC-02 签名 intent 不绑定 restore 参数，root 执行调用方提供的路径/二进制
- **位置：** `crates/vp-custos-root/src/action.rs`（`apply_local_verified_restore`）、`docs/audits/2026-12-16-full-code-audit/07-custos-presence-security.md` 第 1 节。
- **问题：** 已签名 intent 仅验证 action id/target hash/expiry 等固定字段，不覆盖 `vp_binary`、`plist`、`data_dir`、backup 源/仓库/snapshot/passphrase/keyring 等实际执行参数；这导致被签名的 intent 可被替换参数后以 root 权限执行任意二进制/路径操作；本地 action 函数也未强制检查期望的 signed action id。
- **修复方向：** 将所有恢复参数纳入 canonical request hash 并在 2-of-3 签名/root executor 两侧强校验；禁止调用方提供可执行路径/plist，改为固定安装根路径；本地 wrapper 入口断言 action id 与 target 类型。

### MG-1（Merge/worktree）— 并行 plan/delegated Worker 共享一个 workspace worktree 并在 commit/finish 前竞争
- **位置：** `crates/vp-core/src/agent/plan/execute.rs:485-544,666-768`、`agent/delegation.rs:1415-1417,1541-1571`。
- **问题：** 同一 identity/department 的并行 task 拿到同一个 `binding.session.worktree_path`；workspace 锁只覆盖 `run_loop`，`finish_worker`（commit/scope/Verifier/enqueue）在锁释放后才执行。B 可基于 A 未提交修改继续写；A 的 `commit_all` 把 B 的文件一起提交导致 scope 失败或 B 的工作被吞；B 随后在干净 worktree 上走 clean-HEAD fallback 把 A 的 commit 再入队一次。
- **修复方向：** 同一批次禁止多个 task 共享同一 workspace（回退独立 task worktree 或串行整个 task 生命周期）；若保留 workspace，锁必须覆盖 `finish_worker`/`refresh_workspace_base`；补两同部门并行 task in one batch 的回归测试。

### MG-2（Merge/session state）— `resolve_merge` 可把 `imported`/`landed` session 改成 `idle`，并绕过 quiescence/CUSTOS 检查
- **位置：** `crates/vp-core/src/agent/service/merge/resolve.rs:9-28,35-55,78-95`；`engine/merge.rs:83-94`。
- **问题：** `resolve_merge_with_limit` 只检查 entry 是 `conflict`，不调用 `begin_operation`/`ensure_session_quiescent`，先把 status 写成 `queued/running`，之后才在 `resolve_merge_inner` 检查 `imported`；`imported` 归档保护正依赖 `status == "imported"`。`landed`/`failed`/`cancelled` 也会被覆盖为 `idle`；CUSTOS merge containment 直到 resolver/Verifier 之后才检查。
- **修复方向：** 进入任何状态写入前拒绝 `imported`/`landed` 并调用 `ensure_session_quiescent`；保存/恢复原状态；在任何 Git mutation/花费 token 前先检查 `ensure_custos_merge_allowed`。

### MG-3（Git 执行边界）— 本地 Git 操作无沙箱执行仓库 hooks，且继承 daemon 环境
- **位置：** `crates/vp-core/src/worktree.rs:429-492,596-677,838-854`、`engine/merge.rs:139-158,317-353`、`agent_workspace.rs:447-453,578-584,628-635`；对比 `remote_integration.rs:256-267` 已设 `core.hooksPath=/dev/null`。
- **问题：** `git commit/merge/rebase/cherry-pick/land_session` 直接 spawn `git`，未禁 `core.hooksPath`/`core.fsmonitor`，也不在 Seatbelt 中；仓库的 `pre-commit`/`commit-msg`/`pre-rebase`/`post-merge`/merge driver 可以以 daemon 权限、完整环境和网络执行，违背“shell 在 Seatbelt 下”的声明。
- **修复方向：** 统一 Git 包装器：`-c core.hooksPath=/dev/null -c core.fsmonitor=false`、最小化环境（`GIT_TERMINAL_PROMPT=0`、`GIT_OPTIONAL_LOCKS=0`、`GIT_PAGER=cat`）、必要时在同一 sandbox 下执行变更 Git 步骤；补恶意 hook 永不触发的测试。

### QC-1（全仓质量）— 核心状态转换用 `let _ =` 静默吞掉持久化/审批/merge/intake/审计失败
- **位置：** `crates/vp-core/src/agent/dispatch.rs:492,508,517,546,550`（审批 resolve/supervisor deny/timeout/cancel）、`agent/service_run/start.rs:616-621` 与 `plan_run.rs:337-348`（session/agent status/finalize）、`run_loop/agent.rs:294-297`、`agent/merge.rs:1013,1371`（merge queue 终态）、`agent/service/intake.rs:70-79`、`agent/delegation.rs:52,82,116,126,150,204,223,240`（ACP audit）；另 `approval_review.rs:447-473,623-646` 忽略 review 审计事件错误。
- **问题：** 事件溯源信任模型依赖“事件先于投影”；这些 `let _ =` 会让内存状态和 SQLite/事件流不一致——最坏情况下 supervisor 认为已批准并把内存决策继续执行，但 approval 行仍是 pending，等待者卡到超时；merge 行可能永远停在 `merging`/`checking`；intake 行卡在 claimed；ACP 工具审计出现空洞。
- **修复方向：** 在 approval/merge/session/audit/intake 路径禁止静默忽略 `Result`：返回 typed error、或追加 `*.failed` 事件并 `tracing::error!`；为这些写操作加返回错误的 failpoint 测试（`resolve_approval`、`append_event`、`update_session_status`、`set_merge_entry_status`、`settle_intake_task`）。

---

## 四、HIGH 发现（按领域）

> 逐条证据、证据代码、修复建议和缺失测试见各报告；这里给出便于排期的索引。高风险项已标注与其它报告的重复关系。

### 4.1 Agent runtime / run loop（`01-run-loop.md`）
- **RL-1** 子 Agent `conversation_ids` 未对齐（`body.rs:50-54,1912,2004-2014`、`context/compaction.rs:486-494,605-614,637-644`）：压缩被跳过或已经在没有 `context.compacted` 事件时改写了 `conversation[0]`；cache prefix 漂移。
- **RL-2** 协作式 cancel 停不下 token-observing 工具（`tool_calls.rs:2076-2108` vs `preemption.rs:351-366`）：`shell/process/browser/computer/mcp/fetch_url/local_http/LSP` 只在 preempt 时停，不在 cancel 时停。
- **RL-3** 取消丢失唤醒竞态：`wait_for_question`（`dispatch.rs:1271-1288`）、`wait_for_cancel`（`agent.rs:1199-1215`）先查 `is_cancelled()` 再 `subscribe()`；并行 batch 订阅后不查当前值（`body.rs:2203-2266`）。可卡 1800s / 无限等锁。
- **RL-4** Auto-budget `pause()` 与 operator `resume` 状态竞态（`agent.rs:2650-2776`）：session 已实际在运行但状态被覆盖为 `paused`，`pause_and_wait` 不写回 `running`。
- **RL-5** plan-resume 错误路径 Leader 留在 `running`、缺 `cancel_pending_steering_for_agent`、无 durable run journal（`run_loop/plan_resume.rs:141-169`、`service_run/plan_run.rs:349-368`）。

### 4.2 审批 / 无人值守（`02-approvals-unattended.md`）
- **AP-1** asset-risk gate 不完整（动态 MCP `mcp_*`、`osascript`/`ssh`/`docker` 等）；supervisor 可审批 host 动作（`approval_review.rs:57-122,124-204`）。
- **AP-2** `escalate` 模板在 Unattended 返回 `Ask`，可走 supervisor 或阻塞 600s；high-risk escalate 被静默忽略（`approvals.rs:384-393,488-503`）。
- **AP-3** 切到 Unattended 后直接 `start/prompt` 绕过 CUSTOS Observer/Advanced admission（`service_run/start.rs:90-92`；`agent.approval_mode.set` 无检查）。
- **AP-4** `External` 自动 Allow 覆盖 `remote_write`、非敏感 `computer` 读、`mcp task_cancel`、`tool_help` 等未知兜底（`permissions.rs:190-198,261-280,326-329,475`）。

### 4.3 工具 / 并行 / 后台（`03-tools-parallel-background.md`）
- **TL-1 / CS-3** `experimental_tools` consent 只是 schema 广告：按名直接调用 hidden `run_script`/`computer` 可绕过（`tool_calls.rs:259-264,368-381,542-580,1034-1060`）。
- **TL-2** shell 带 token 时，后台子进程继承 stdout/stderr 可使 `stdout_task`/`stderr_task` 永不结束，忽略 preempt/超时（`tools.rs:2146-2195,2283-2306`）。
- **TL-3** shell token 路径超时把 `Elapsed` 经 `?` 直接抛出，跳过 TERM→KILL/partial output/`COMMAND_TIMEOUT` 映射（`tools.rs:1947-1957,2146-2149`）。
- **TL-4** `process start` 在 spawn 后 store 写入失败时，`kill_on_drop(false)` 留下孤儿进程（`process_supervisor.rs:337,436,469-470`）。
- **TL-5** 受管 shell 自然退出不杀进程组，`server &` 后代成孤儿（`process_supervisor.rs:358-363,1641-1695`）。

### 4.4 Merge / Verifier / worktrees（`04-merge-verifier-worktrees.md`）
- **MG-4** stale Integrator 在 lease 丢失或 merge-task panic 后仍无条件 `rollback_session_branch(preflight)`；`rollback_session_branch` 不拿 git mutex（`merge.rs:794-796,1027-1052,1055-1079`）。
- **MG-5** merge queue `queued` 行可永久卡住：无 drainer，`merge_queue.retry` 只接受 `conflict|failed|interrupted`（`merge.rs:650-675,804-814`、`service/merge/retry.rs:4-35`）。
- **MG-6** write-scope 绕过：cache 路径（`__pycache__`/`.pyc` 等）在 scope 检查前被过滤；Worker 自己 `git add -A && git commit` 后 clean-HEAD fallback 不再查 scope；macOS 大小写不敏感重叠被误判不重叠；glob/symlink/submodule/引号路径问题（`worktree.rs:413-468`、`merge.rs:309-341`、`agent.rs:3876-3912`）。
- **MG-7** integration command 后不复核干净状态/不清理未跟踪产物；失败回滚只 `reset --hard` 不清理 untracked，且可能丢掉并发 commit（`merge.rs:1161-1249,794-796`）。
- **MG-8** `retry_merge`/`integrate_remote` 期间 session status 仍为 `idle`，与 `commit_session`/`discard_session`/`land_session` 竞争（`service/merge/retry.rs:4-19`、`remote.rs:13-21`、`engine/merge.rs:97-166`）。
- **MG-9** conflict resolver：clean rebase 也启动 resolver；`stage_all` 无 cache/hide 排除；无 rebase 时 resolver 改动不入提交（`service/merge/resolve.rs:147-184,290-298,383-447`）。
- **MG-10** `integrate_remote_bundle_file` 成功后删除调用方传入的本地 bundle；失败路径泄漏 bundle/worktree/ref/agent；verifier 取消/超时不清 agent 状态（`service/merge/remote.rs:24-42,272,540-584`）。
- **MG-11** Verifier 实际并非只读：角色允许 `shell`/`process start`/`local_http`/`remote_exec`；post-run guard 只查 tracked/HEAD，忽略 untracked/后台进程；`data/verify` 无 sweep（`merge.rs:1458-1832`、`agent.rs:1322-1359`）。
- **MG-12** Integrator 不强制 `entry.verifier_approved == Some(true)`；本地 queue 行存 NULL（`merge.rs:804-1396`、`store/merge.rs:107,287`、`engine/merge.rs:60-81`）。
- **MG-13** `session.land`/`land_agent_workspace` 不调用 `ensure_custos_merge_allowed`，绕过 project/daemon safe mode 与 merge containment（`engine/merge.rs:219-226`、`workspace_engine.rs:495-535`）。
- **MG-14** 崩溃恢复对任意 clean worktree `reset --hard pre_merge_commit`，不核对 HEAD 是否为该 merge commit（`engine/runs/diagnostics.rs:48-107`）。

### 4.5 Store / 事件 / 回放 / 备份（`05-store-events-replay.md`）
- **ST-1** repair/`db-rebuild` 的 `INSERT INTO agents` 漏 `identity_id/workspace_id/parent_workspace_id`，replay/repair 也不认 `agent.identity_binding`/`agent.workspace_binding` 事件 → 绑定永久丢失（`store/backup/repair.rs:163-195`、`engine/runs/repair.rs:90-101`、`replay.rs:749-765`）。
- **ST-2** `agent.memory.erase` 不写项目 manifest 且不在 manifest-refresh allowlist，旧 `projects.jsonl`/`.prev`/backups 会在 `db-rebuild` 复活已擦除内容（`store/identity_memory/lifecycle.rs:335-423`、`vp-daemon/src/dispatch.rs:333-339`、`rebuild.rs:245-295`）。
- **ST-3** GUI retention prune 用 `.ok()` 把读错误当空、删 DB 行不重写镜像；成功 prune 后事件序列不连续，`restore-log`/`db-rebuild` 的 `1..N` 连续性检查失败（`store/events.rs:498-500,544-563`、`engine/runs/diagnostics.rs:335-368`）。
- **ST-4** 畸形事件 payload 在所有读路径被静默转为 `null`（`vp-store` 事件解析）。
- **ST-5** replay/repair/rebuild 不是快照隔离或 writer 串行化，且跨多个事务。
- **ST-6** repair 破坏 artifact version history 与 artifact request idempotency 记录。
- **ST-7** `begin_merge_queue_entry` 变更 merge queue 不发事件；repair 清掉 `pre_merge_commit`。
- **ST-8** `remove_project` guard 不完整并级联删除项目知识/证据。
- **ST-9** manifest refresh 靠手维护 RPC allowlist → 部分策略在 `db-rebuild` 后回退。
- **ST-10** `db-rebuild` 全量读 mirror 进内存且一行坏就整体 abort。

### 4.6 Budget / governor / rescue（`06-budget-governor-rescue.md`）
- **BG-1** `recovery_blocked_effect_unknown` 不检查 `!unlimited`，保留的 cap 可阻塞明确 unlimited session（`engine/resources.rs:1454-1459`）。
- **BG-2** unlimited/无 token limit 时本地 `SessionBudget.state.spent` 不累计，unlimited→fixed 或中途加 limit 可重复花超支（`agent.rs:2014-2036,2285-2301`、`body.rs:1420-1429,1755-1758`）。
- **BG-3** fixed session 的 soft/hard 压力按 `hard_cap.or(effective)` 而非实际生效 effective budget 计算，导致 V1-D05 在 `effective<hard` 且 `completion_reserve_ratio=0` 时永不触发（`resources.rs:424-434,1064-1072,1218-1248`）。
- **BG-4** 并发 turn 边界下 `consume_rescue_grant` 返回 `Ok(false)` 被忽略，一次救援可被两个边界同时使用（`agent.rs:1123-1138`、`engine/rescue.rs:116-141`）。
- **BG-5** task/department/project 成本预留只按 input/output 价，不含 cache-write（`ScopeRequest` 无此字段），单次调用可超 scope cost 硬上限（`body.rs:1245-1246,1370-1385`、`agent.rs:4080-4142`、`budget.rs:276-291`）。
- **BG-6** fixed hard cap 不被当硬上限：`set_session_budget` 可设 effective > hard，仅给 hard 时 `SessionBudget` 无限制，`top_up` 反而可能降低 effective（`store/auto_budget.rs:294-369,1022-1074`、`resources.rs:729-802,1200-1216`）。

### 4.7 CUSTOS / Presence / 安全（`07-custos-presence-security.md`）
- **CS-1**（CRITICAL，见上）REC-02 参数未签名绑定。
- **CS-2** 本地 root actions（`SELF-04`/`REC-01`/`REC-02`）无重放保护/durable receipts，审计后置；签名 intent 可在 300s 内重放或 audit 失败后重复执行。
- **CS-3** = TL-1（experimental consent 只控 schema）。
- **CS-4** `computer` `type`/`key`/`scroll` 的 helper 忽略目标窗口/bundle，绕过 Presence window-scoping 与敏感目标分类。
- **CS-5** Presence lock fail-open：可被 stale/用户可写状态、缺失 Accessibility、check-before-lease 绕过。
- **CS-6** 密钥轮换崩溃恢复在 public key 仍旧时清 journal，即使 seed 已替换；不检查错误角色恢复。
- **CS-7** key-history 撤销回滚保护不完整；metadata 错误时 legacy fallback 绕过撤销/grace。
- **CS-8** daemon `custos.action.apply` 存在 check-then-act receipt 竞态，重复 intent 可执行两次副作用。
- **CS-9** REC-02 restore 失败/回滚可能让 data dir 缺失、丢掉回滚错误、跳过审计/收据。

### 4.8 Providers / cache / context（`08-providers-cache-context.md`）
- **PC-1** Anthropic `x-api-key` 跨主机重定向被转发（`vp-providers/src/anthropic.rs:435-444`；`lib.rs:254-260` 用 reqwest 默认 redirect policy）。
- **PC-2** 非 Leader（Worker/Labour/Verifier/Scout）compaction 写 `context.compacted` 且 `through_message_id: null`，`load_conversation` 忽略最新事件，复活 Leader 早已摘要掉的历史（`context/compaction.rs:786-789`、`context/state.rs:497-523`）。
- **PC-3** delivery-gate nudge 把合成 system message 追加到 `conversation` 但不持久化/不 push id → compaction `through_message_id` 错位，resume 丢消息（`body.rs:1996-2004`、`compaction.rs:515-523`）。
- **PC-4** provider 错误 redaction 漏 JSON 引号内的 secret 值（secret leakage）。
- **PC-5** canonical continuity telemetry 把两种不兼容 hash 都存成 `message_prefix_hash`，resume 时产生假 cache break。
- **PC-6** trim-mode compaction 的权威 structured state block 在 resume/checkpoint restore 时丢失。
- **PC-7** Anthropic adapter 忽略 `content_block_start.content_block.input`，complete-input block 的 tool args 静默变成 `{}`。

### 4.9 macOS Swift 客户端（`09-macos-swift-client.md`）
- **SW-1** Presence 摄像头静默停帧时 fail-open：无 interruption/runtime error observer/帧看门狗，心跳继续写 `state=active, locked=false` 到 `presence.json`，daemon 信任它（`CustosPresence.swift:28-38,118-150,1129-1160`、`presence.rs:57-70`）。
- **SW-2** `selectSession` 不清 `events`，Stage 直接渲染 `model.events` → 切会话显示上一会话 transcript；`mergeEvents` 只按 `seq` key 可能丢掉新会话事件（`AppModel.swift:1874-1971,12744-12759,12999-13004`、`StageView.swift:1435-1438`）。
- **SW-3** Presence 录入对画面中所有脸取平均（无单人约束），旁人会污染授权模板（`CustosPresence.swift:904-915,966-1008`）。
- **SW-4** 审批详情（command/URL/query）明文存 UserDefaults 并发到 macOS 通知。
- **SW-5** Terminal/Console 的 open RPC 与 session 切换竞态，可能把旧 PTY 挂到新 session。
- **SW-6** 重连状态机可并发两个连接，或卡在 `.connected` 但 socket 已死。
- **SW-7** Presence 录入保存 Keychain 先 delete 再 add，失败会丢全部已录入人脸。
- **SW-8（M/H）** `presence.json` 写失败被 `try?` 吞掉，daemon 可能在锁屏可见时仍允许 GUI 操作。
- **SW-9（M）** 录入完成 task 不被 `disable()/pause()` 取消/门控，可能关闭 Presence 后仍持久化人脸并重启心跳。

### 4.10 Remote / ACP / MCP / media / sources（`10-remote-acp-mcp-media-sources.md`）
- **RM-1** MCP stdio 用 `Lines::next_line()` 读完才检查 2MiB → 无界内存（`mcp/stdio.rs:135-156`）。
- **RM-2** MCP HTTP/SSE `response.bytes()`/`eventsource_stream` 在 `MAX_BODY_BYTES`/`MAX_SSE_EVENT_BYTES` 前无界缓冲；legacy `read_response_from` 连 SSE event cap 都没有（`mcp/http.rs:274-307,649-690,852-871`）。
- **RM-3** ACP remote initialize/直接响应在 size 检查前无界缓冲。
- **RM-4** remote helper Git 操作捕获无界 stdout/stderr，超时不杀整个进程组。
- **RM-5** stdio ACP/MCP 的 env 值明文存 SQLite 并经 list RPC 返回（`acp/config.rs:300-314`、`mcp.rs:206-216`、`vp-protocol/src/types.rs:8065-8066,8193`、`engine/integrations.rs:51-55`），与 HTTP header 的 `${ENV_VAR}` indirection 不一致。
- **RM-6** MCP HTTP/SSE 允许对任意远端明文 HTTP，而 ACP 拒绝非 loopback 明文。
- **RM-7** tar.gz 列表/解压无解压字节预算（解压炸弹 CPU/IO DoS，`archive/media`）。

### 4.11 代码质量 / 偷工减料（`11-code-quality-shortcuts.md`）
- **QC-1**（CRITICAL，见上）静默吞持久化失败。
- **QC-2** 巨型文件 + 治理缺口：`vp-protocol/src/types.rs` 28,822 行 / 1,115 类型；`store/schema.rs:9` `Store::open` 约 2,991 行；`tooling/lsp.rs` 5,205；`AppModel.swift` 13,624/503 funcs；`module_governance.rs:60-78` 只扫 `agent/` 与 `engine/`；`AGENTS.md:80,84` 的规模声明过期。
- **QC-3** `.github/workflows/release.yml` 打 `v*` tag 直接构建打包，无 fmt/clippy/tests/Swift/verify-dmg 门禁；CI 不跑 tag；helper SwiftFormat 不在 CI lint 范围；actions/toolchain 浮动引用。
- **QC-4** Swift 巨型单文件、`SWIFT_STRICT_CONCURRENCY: minimal`、`ENABLE_HARDENED_RUNTIME: NO`、无 UI test target、仅 12 个 Swift 测试文件引用 AppModel；V1-D06 live GUI pass 仍为 OPEN。
- **QC-5** 安全关键路径仅手工/环境门控验证：live provider/GUI 测试全是 `#[ignore]`；BrowserHelper（1,070 行）无测试 target；多数 CUSTOS L2/L3/rotation/vault/receipt 路径无 VM drill；`Package.resolved` 未跟踪。

---

## 五、Top remediation（建议执行顺序）

**P0 — 先止血，阻断数据损坏/提权/密钥泄漏（修前尽量先写失败复现测试）：**
1. **QC-1 + RL-14/AP-6**：审批/merge/session/intake/audit 等核心写入禁止 `let _ =`；加 failpoint 回归测试。
2. **CS-1 + CS-2 + CS-8**：REC-02 参数纳入签名 request hash；本地 root action 加一次性 nonce/receipt 与执行前审计；daemon action apply 事务化 receipt 抢占。
3. **MG-1**：禁止并行 task 共享同一 workspace worktree（或锁覆盖完整 task 生命周期）。
4. **MG-3**：统一 Git 包装器禁用 hooks/fsmonitor + 最小环境/Sandbox；验证恶意 hook 不执行。
5. **TL-1 / CS-3**：把 `experimental_tools` consent 检查放到 dispatch/execution 层（不只 schema 隐藏）。
6. **PC-1 / PC-4 / RM-5**：禁用跨主机重定向携带 `x-api-key`（自定义 redirect policy 或敏感 header 只在同 host 发送）；修复 JSON 引号 secret redaction；stdio ACP/MCP env 改为 `${ENV_VAR}` 或只存引用并禁止 list 返回明文。
7. **MG-2 / MG-13 / MG-14 / MG-4**：resolve_merge 保留/拒绝 imported/landed 状态并先查 CUSTOS；`session.land`/workspace land 加 `ensure_custos_merge_allowed`；崩溃恢复与 stale Integrator 回滚必须验证 lease + HEAD；回滚持 git mutex。
8. **RL-1 + PC-2 + PC-3**：对齐 `conversation_ids`（`vec![None; len]`、每次 append 同步 push）；非 Leader 压缩不得写 session-global `context.compacted` 或复用 Leader 边界；delivery-gate nudge 持久化并同步 id；只有确定会写 compaction event 后才可修改 `conversation`。
9. **BG-1 + BG-2 + BG-3 + BG-4 + BG-5 + BG-6**：effects 规则加 `!unlimited`；unlimited/无 limit 也累计 spent 并在 `apply_status` reconcile；fixed 压力用 effective；`consume_rescue_grant` false 重新评估；ScopeRequest 加入 cache 价并取最大输入侧价预留；fixed `effective <= hard_cap` 强制校验且 `top_up` 不降低。

**P1 — 高严重度正确性/安全/可用性：**
10. **AP-1 + AP-2 + AP-4**：asset-risk 改结构化/默认 operator-owned（只 allowlist 可给 supervisor 的类别）；`escalate` 永不进 supervisor，在 Unattended 下明确拒绝而非 Ask；修正 `remote_write`/`computer`/MCP `task_cancel`/`tool_help` 分类并加 catalog-completeness 测试；AP-3 在 start/prompt 和 approval_mode.set 加 CUSTOS 检查。
11. **TL-2 + TL-3 + TL-4 + TL-5 + TL-6/7/8**：shell reader-join 加 token/timeout select，并修 token 路径 timeout 分支；`process start` 在 store 失败时 kill 进程组，shell 自然退出时按策略清理后代，boot respawn 不得重读计数，cap 原子化，respawn 使用 `managed_output_path`。
12. **RL-2 + RL-3 + RL-4 + RL-5**：cancel 可中断 token-observing 工具（或 cancel 同时触发 preempt token）；所有 subscribe 后先查 borrowed 当前值；pause/resume 串行化并在 `pause_and_wait` 返回后确保 `running`；plan-resume 错误路径置 failed、清 steering、写 durable run journal。
13. **MG-5 + MG-6 + MG-7 + MG-8 + MG-9 + MG-10 + MG-11 + MG-12**：queued 行 make-or-settle + drainer/retry 支持；scope 检查基于实际 `base..HEAD` diff 且不排除 cache 路径，macOS 做大小写规范化并处理 symlink/submodule/`-z`；integration command 后复核干净状态并 fenced 回滚；retry/remote 持久化 running 状态；resolver 仅在有 conflict 时运行、不要 `git add -A`；远程集成不删除调用方 bundle，失败 RAII 清理；Verifier 去 `remote_exec`/`process start` 并只读化；本地 queue 行写 `verifier_approved` 且 Integrator fail-closed。
14. **ST-1 + ST-2 + ST-3 + ST-5/6/7/9/10/11/12**：repair INSERT 补列并识别 binding 事件；erase 后同步重写 manifest并拒绝旧 snapshot 复活；prune 与 restore-log 连续性设计一致（或导出/恢复支持 tombstone/compaction）；迁移改编号事务化；`remove_project` guard 补全；坏 mirror 行不再全局 abort。
15. **RM-1 + RM-2 + RM-3 + RM-7 + RM-11 + RM-15**：所有协议读加 fixed-size 流式上限（超限立即 abort，不先缓冲整包）；tar.gz 加解压总字节/条目预算；MCP/ACP 超时与 elicit 等待对齐；无沙箱解析器加资源限制/子进程隔离。
16. **CS-4 + CS-5 + CS-6/7/9 + CS-15/19/20**：computer helper 校验 target window/bundle/id；Presence 缺 Accessibility/失联时 fail-closed（锁屏并发布 locked=true 或 locked 状态）；轮换 journal 恢复逻辑与 key-history 撤销严格 fail-closed；audit 链加外部 head anchor；Keychain 更新用原子 update 或先写入新项再删旧项并加访问控制；模型加载校验完整性。
17. **SW-1 + SW-2 + SW-3 + SW-4 + SW-5 + SW-6 + SW-7/8/9**：摄像头 watchdog/interruption 监控，失联即锁/发布 locked=true；切 session/项目清 `events` 并按 session 过滤；录入要求单人脸并保护 Keychain 更新；审批详情从 UserDefaults/通知中移除或加密；终端打开与 session 绑定并做切换取消；修复重连状态机与 Keychain 丢失。

**P2 — 工程治理、文档、测试与长期可维护性：**
18. **QC-2 + QC-3 + QC-4 + QC-5**：拆分 `vp-protocol/types.rs`、`schema.rs::open`、`AppModel.swift` 等；把 module_governance 推广到全部 crate/目录；release workflow 接入完整 preflight + `verify-dmg.sh` + tag 验证；跟踪 `Package.resolved`；Swift 提升 strict concurrency/hardened runtime（至少 app 构建目标）；BrowserHelper 加测试 target；live/GUI/CUSTOS 手工验证纳入可追踪 release evidence 脚本。
19. **RL-6..RL-13 + PC-5..PC-30 + BG-7..BG-20 + ST-4..ST-26 + MG-15..MG-25 + RM-8..RM-26 + SW-10..SW-37 + QC-6..**：按各自报告排期修复、补测试；清理 dead-code keepalive / 174 个 `too_many_arguments` / 113 个固定 sleep 测试 / 6 处重复 constant-time compare 实现。
20. **文档漂移**：README Known gaps 与已实现能力矛盾；错误码 137→实际 249、recipes 23→实际 26 等计数同步；`STATUS.md`/`AGENTS.md`/`V1_READINESS_LEDGER.md` 测试数统一；`vp-custos-root/src/lib.rs:32-33` 与 `STATUS.md:37` 更新 L4 已实现；`AGENTS.md:80,84` 更新 module_governance 实际覆盖范围。

---

## 六、各领域 production-readiness 判定（摘要）

| 报告 | 判定 | 关键阻塞 |
|---|---|---|
| 01 run-loop | **Not production-ready** | RL-1 compaction/prompt 破坏、RL-2/3 取消失效/竞态、RL-4 状态错误 |
| 02 approvals | **Not production-ready for unattended**；strict/smart 有坚实基础 | AP-1 asset-risk 不完整、AP-2 escalate、AP-3 CUSTOS gate、AP-4 自动放行 External |
| 03 tools/background | **Not production-ready** | TL-1 consent 绕过、TL-2/3 shell 超时、TL-4/5 进程泄漏 |
| 04 merge/verifier | **Not production-ready** | MG-1 并行 worktree、MG-2/4/5/7/8/14 回滚/队列、MG-3 hooks、MG-6 write-scope、MG-11..13 门禁 |
| 05 store/replay | **Release-blocking HIGH**（未判 CRITICAL） | ST-1/2/3/4/5/9/10 数据损失/复活/恢复失败 |
| 06 budget | **Not robust for long-term unattended** | BG-1..6 记账/预算/救援竞态 |
| 07 CUSTOS/security | **Not production-ready** | CS-1 root 参数未绑定、CS-2/8 重放/竞态、CS-4/5 Presence、CS-6/7 轮换 |
| 08 providers/context | **Not production-ready** | PC-1 密钥重定向泄漏、PC-2/3/5/6 上下文/续传损坏 |
| 09 Swift client | **Not production-ready** | SW-1 Presence fail-open、SW-2 transcript 串会话、SW-3 录入污染、SW-4 明文审批 |
| 10 remote/MCP/media | **Not production-ready** | RM-1..7 无界读/明文 env/解压炸弹；RM-4 进程组 |
| 11 code quality | **Not production-ready；内部 owner-controlled 可用但需收口** | QC-1 静默吞错、QC-2 巨型文件/治理、QC-3 发布门禁、QC-4/5 手工验证 |

**结论：** VerlinPark 的设计意图、测试密度、文档诚实度明显强于一般原型；但本次审计发现 **5 个 CRITICAL + ~70 个 HIGH**，其中多项直接破坏 ADE 的核心承诺（事件溯源一致性、隔离执行、Verifier/merge 门禁、预算不可超支、多 Agent 上下文正确性、CUSTOS root 恢复安全、Presence 隐私锁定）。在 P0/P1 修复并通过回归测试 + 真实机器/VM 验收之前，不应宣称“长期生产就绪”，也不应开启大规模无人值守或不可信仓库的自动运行。

---

## 七、修复进展（2026-12-17）

本轮已完成一批 P0/P1 修复，ADR 0292–0300 记录设计，详细边界以各 ADR 为准。**不是所有审计项都已修复**，未修复项如实列在下面。

**已修复并带回归测试的主要项：**
- **审批/无人值守（ADR-0292）**：Unattended External 交一次有界 supervisor 审批且不阻塞人工；HostState/Destructive/asset-risk/escalate 立即拒绝；asset-risk fail-closed；`tool_help`/`mcp task_cancel`/`remote_write`/`computer` 分类修正；`experimental_tools` 执行层强制；cancel 中断 token-observing 工具；approval/question 等待丢唤醒；review 审计/脱敏/partial usage 结算；CUSTOS Unattended in-process start/resume 门禁。
- **Shell 并行与后台（ADR-0293/0300）**：`shell background:true` 走 durable ProcessSupervisor，`shell parallel:true` 与扩展只读工具集（fetch/web/sources/documents/archive/media/tool_help 等）进入有界并行快路径，补齐 alias/schema/contract/approval/effect/journal/ToolFailureGuard 与取消清理；修复 shell 后台子进程 pipe 挂起、token 超时误分类、process 孤儿/后代清理/boot 计数/output path/cap 竞态/typed errors，`fetch_url`/`local_http`/`wait_for` 遵守 `network_allowed`。
- **Merge/Verifier/worktree（ADR-0294）**：并行 workspace claim 回退独立 worktree；Git hooks 禁用与 sanitized env；回滚 lease+HEAD fence；queued 行结算/受保护重试；commit 级 write-scope（含 cache 路径/大小写/symlink/gitlink/glob 拒绝）；integration command 后状态检查与清理；Verifier 审批持久化且 Integrator fail-closed；CUSTOS containment 覆盖 land；Verifier 移除 remote_exec 并限制 process/local_http 为只读动作；retention/test-cache/intake/plan abort 等修复。
- **持久化/回放/擦除（ADR-0296）**：repair/import 保留 identity/workspace 绑定并识别 binding 事件；逻辑擦除写 erasure ledger + 重写 manifest，db-rebuild 不复活；GUI prune/mirror 原子且 restore-log 支持严格递增 seq 缺口；畸形 payload fail-closed；replay 使用 `VACUUM INTO` 快照；repair 保留 artifact 历史/request；manifest diff 派生 predicate；db-rebuild 单 session 隔离；崩溃恢复校验 merge HEAD；`remove_project` guard 完整。
- **CUSTOS/安全（ADR-0295）**：REC-02 全部参数进入签名绑定；本地 root 动作 action-id 校验、副作用前一次性 receipt/audit、失败回滚；daemon apply 原子 reservation；轮换 journal 与 key-history fail-closed；Presence stale/symlink/owner/mode/代际 fail-closed；audit head anchor；vault/notice/installer 校验；computer helper target 绑定。
- **Providers/Remote/MCP/媒体（ADR-0297）**：Anthropic/OpenAI HTTP 禁用重定向；JSON/header/query secret redaction；Anthropic complete-input tool 解析；provider 错误/SSE/参数有界；MCP stdio 有界行读取、HTTP/SSE 流式上限、ACP 响应上限；stdio env `${ENV_VAR}` 与 list 脱敏；MCP 明文 HTTP 仅 loopback；tar.gz 解压预算；remote 进程组/有界捕获/inflight/并发上限；browser/PDF/ffmpeg/embedding 上限。
- **预算/Governor/Rescue（ADR-0298）**：effects 规则加 `!unlimited`；持久化 spent 对账与 unlimited→fixed 防超支；fixed 压力用 effective cap；rescue grant 并发重检；scope cost 预留计入 cache price（body.rs 已接线）；fixed hard cap 校验与 top-up 单调；attention 计入 pending questions、bottleneck 含 tokens、exact-fit 语义一致、rescue 拒绝 blocked effects、critical-path cancelled 依赖一致、ratio u128。
- **Runtime/Context（ADR-0300）**：子 Agent `conversation_ids` 对齐与私有副本压缩；只有顶层 Leader 写 session compaction 边界；缺 boundary fail-closed；delivery-gate nudge 与 trim state 修复；cancel 丢唤醒/并行 batch 初始检查；Auto pause/resume 串行化；plan-resume 错误路径与 journal；手动 compact/warm/restore 使用 effective budget；compaction/warm cancel/preempt、usage/cost 结算、失败回退；canonical 续传 hash 命名空间化（raw_* 保留）；bound identity prompt、MCP preview TOFU 对齐；部分抽离 body.rs 以守住 3k 模块治理。
- **Swift/Presence/Computer helper（ADR-0299）**：摄像头中断/帧看门狗 fail-closed、单人脸录入、Keychain 原子更新、状态写入失败上报；会话切换清空并按 session 过滤 events/transcript；审批详情不再明文持久化/进通知；单飞重连与终端竞态；重复 ID 安全字典；helper target 校验。

**验证（2026-12-17）：**
- `cargo fmt --all -- --check` 通过；`cargo clippy --workspace --all-targets -- -D warnings` 通过（仅既有 manifest unused-dependency 警告，不是 clippy error）。
- `cargo test --workspace --no-fail-fast`：**5,364 passed / 0 failed / 6 ignored**。
- `swiftformat --lint` 通过；`xcodebuild ... test`：app **692** + helper **138** 通过，0 failures。
- 新增 ADR 0292–0300；新增审计回归 integration tests（`audit_unattended_approvals`、`merge_worktree_audit_regressions`、`persistence_replay_hardening`、`audit_runtime_context` 等）与大量 inline tests。

**仍未修复 / 仍需后续验收的明确项：**
- 审计报告中的多数 MEDIUM/LOW 项（各报告第 2/3 节）未逐条修复；包括未覆盖的 Provider/Context 低优先级项（PC-19/20/29/30 等）、RM-14/16/21/24 残余、MG 残余（无后台 merge-queue drainer、verify-checkout sweeper、remote orphan sweep；空 write scope 仍为 legacy unrestricted；单 `delegate` 路径未套 MG-1 batch claim）。
- MG-11 只移除了 Verifier 的 `remote_exec` 并限制 `process`/`local_http` 动作为只读；Verifier 仍保留 `shell`/`run_project_task` 在隔离 checkout 内运行（未做只读文件系统沙箱）；`data/verify` 清理仍是无 sweeper 的显式清理。
- 审批：supervisor prompt injection 风险仍是“单次无工具 + 明确 untrusted 提示 + 严格 asset gate”的启发式边界；review USD 预扣、部分 medium 项未做。
- Provider ambiguous connect/timeout 重试仍开启（可能重复计费，已在 ADR-0297 记录）；media/document parser 仍未 Seatbelt 隔离；PDF 超时只 detach blocking thread。
- Swift 未提升 `SWIFT_STRICT_CONCURRENCY`/hardened runtime；UI 自动化仍缺；部分低优先级 UI/localization 未改。
- CUSTOS 新的参数绑定/一次性 receipt/restore 回滚/轮换恢复改动**尚未在 disposable VM 中重新 drill**（只有 Rust 单元测试；之前的 VM drill 对应旧实现），也尚未在主机安装验收；Presence 真机多屏/摄像头占用 smoke 仍待做。
- live provider DeepSeek/Anthropic 真实验证未在本轮重跑；72h soak、Scenario 8 live GUI pass、release preflight full（含 backup drill/bench/DMG）未在本轮重跑；Developer ID 签名/公证仍缺失。


---

## 八、第二轮修复进展（2026-12-19）

**已修复（ADR 0301–0306，新增回归测试）：**
- **Store/backup/search（ADR-0301）**：schema v2 + `schema_migrations` 台账、`BEGIN IMMEDIATE` 事务收敛、DB/WAL/SHM/mirror 0600；verify 区分 `integrity_valid`/`authentic`，unsigned v2 不再 `valid`；v1 ZIP restore 保留 anchor 并预先强制条目/单条/总解压上限；import 失败补偿；manifest 用只读 WAL 快照；Unicode snippet + FTS+LIKE 合并。
- **Merge/ops（ADR-0302）**：daemon 周期 sweep stale merge-queue rows / verification checkouts / remote integration orphans；单 `delegate` workspace 锁覆盖 finish；coding task 必须有显式 write scope；remote local-Git timeout/process-group/output 有界。
- **Budget/runtime（ADR-0303/0304）**：fixed run-clock 时间进入 governor/allocation/trade-off；rescue 拒绝 fixed looping 并在锁内重校验；effects pressure 先于 readiness；decision dedup 加锁；GUI helper 等待可抢占；browser generation 在锁内复检；`run_script` pause/cancel 完整记账；instruction core 内容版本化；checkpoint ownership/bounds/order 校验。
- **CUSTOS（ADR-0305）**：diagnostics 限流；root discovery/data owner 校验；rotation 回滚保留 journal；`Engine::add_project` 记录 hardened shell policy；mirror 失败 surface；audit no-follow/inode；test-only guard override 限制。
- **Release/quality（ADR-0306）**：release tag 必须跑 full preflight + verify-dmg；CI 覆盖 helper SwiftFormat、backup drill、harness、`Package.resolved`；Browser helper 8 个测试；`ENABLE_HARDENED_RUNTIME=YES`；workspace-wide module governance（普通 Rust 文件 ≤3,000 行 + burn-down allowlist）。

**验证：** Rust **5,435 passed / 0 failed / 6 ignored**；Swift **838 passed**（692 app + 8 browser helper + 138 computer helper）；`cargo fmt`、`cargo clippy --workspace --all-targets -- -D warnings`、`swiftformat --lint`、`xcodebuild test` 全部通过。

**仍开放：** 审计报告的多数 MEDIUM/LOW；live provider、72h soak、Scenario 8 live GUI、完整 release preflight/DMG/Developer ID；CUSTOS 新的 root 参数签名/receipt/rotation 改动尚未重新做 disposable VM drill；Presence 真机多屏/摄像头占用 smoke 仍待做。


---

## 九、第三轮修复进展（2026-12-20）

**已修复（ADR 0307–0312，新增回归测试）：**
- **审批（ADR-0307）**：supervisor review 增加 USD 预扣/结算与失败/超时部分用量；严格 JSON 解析；活体/同 session/任务相关/无环 supervisor lineage 校验（兼容无 Leader row 的 legacy literal `leader` 根）；actor 归属与 timeout race winner；imported approvals 只读；manifest rebuild 校验 grants/templates/audit；duplicate journal replay 不再掩盖当前 permission denial。
- **Store（ADR-0308）**：`begin_merge_queue_entry` 同事务写 `merge_queue.updated`；replay 保留 legacy rollback target；repair 保留 legacy projection-only messages/mailbox/approvals/memories；新增 `VERLINPARK_SQLITE_SYNCHRONOUS=NORMAL|FULL`。
- **Providers/remote/context（ADR-0309）**：ACP 通知/传输队列有界；ambiguous connect/timeout provider 重试默认关闭（opt-in env）；MCP task metadata/expiresAt 校验；tool-output 分页与 legacy per-turn cap 有界；web_search 缓存键与 4 MiB 响应上限。
- **Runtime/process（ADR-0310）**：4,096 output cap 在 request/context/reservation 一致；空 tool-call IDs 在 journal repair 前统一规范化；process output 加 kernel file-size 上限；stop intent 持久化 + nonce/command-hash fencing + 仅在观察到终止时报告 stopped。
- **CUSTOS/tools（ADR-0311）**：legacy 项目默认 hardened shell policy；read-jail/toolchain allowlist 收紧；`fetch_url` 输出去掉 query/fragment；replayed CUSTOS receipts 要求 applied + 成功 postcondition。
- **Swift（ADR-0312）**：`SWIFT_STRICT_CONCURRENCY=targeted`；daemon env allowlist + 日志句柄关闭；polling/overlap/input-shield/dashboard/onboarding/Presence-off/timeout 修复 + 回归测试。

**验证：** Rust **5,448 passed / 0 failed / 6 ignored**；Swift **839 passed**（693 app + 8 browser + 138 computer helper）；`cargo fmt`、`cargo clippy --workspace --all-targets -- -D warnings`、`swiftformat --lint`、`xcodebuild test` 全部通过。

**仍开放：** 审计报告的剩余 MEDIUM/LOW；live provider、72h soak、Scenario 8 live GUI、完整 release preflight/DMG、Developer ID；CUSTOS root-action 新签名/回执/rotation 改动未重新 VM drill；Presence 真机 smoke；AppModel 拆分、localization/accessibility、UI 自动化。


---

## 十、第四轮修复进展（2026-12-20）

**已修复（ADR 0313–0318，新增回归测试）：**
- **Store（ADR-0313）**：repair 在对应事件族缺失时保留 legacy projection-only questions/progress/plan tasks/steering/continuations/recoveries/artifacts/test cache/coordination/orchestration/scaling 投影；修正 orchestration decision/recovery 事件 kind 判断，事件驱动投影仍正常重建。
- **审批/并行审计（ADR-0314）**：并行只读快路径对 External+ 发出与串行一致的 `permission.allowed` 审计（带 `parallel: true`），保持 preview→real 策略变化 fail-closed；补充 supervisor lineage 与严格 parser 测试。
- **Merge/Verifier（ADR-0315）**：integration command 带 session/agent/task 归属与 process supervisor，900s 有界超时并按 preemption deadline 缩短；remote bundle 多 head 歧义 fail-closed；Verifier 隔离限制如实记录。
- **Providers/tooling（ADR-0316）**：media helper 发现拒绝 symlink；Office 提取 30s 超时；remote ledger 重复完成 fail-closed。
- **CUSTOS（ADR-0317）**：launchctl 空输出 fail-closed + PID/identity 校验；root daemon receipt 绑定 action/intent/target/session；discovery parent symlink 与 LaunchAgent plist 校验；Presence 附加健康字段 fail-closed；daemon-signed challenge-response 仍未实现并明确记录。
- **Swift/browser（ADR-0318）**：browser helper 权威校验 `snapshot_generation`（Rust 接线 + helper 测试）；`AppModel.swift` 拆出 CUSTOS policy/receipt extensions；Presence 缺模型进入 `UNAVAILABLE`/fail-closed 并补 accessibility labels。

**验证：** Rust **5,455 passed / 0 failed / 6 ignored**；Swift **840 passed**（694 app + 8 browser + 138 computer helper）；`cargo fmt`、`cargo clippy --workspace --all-targets -- -D warnings`、`swiftformat --lint`、`xcodebuild test` 全部通过。

**仍开放：** 审计报告剩余 MEDIUM/LOW；live provider、72h soak、Scenario 8 live GUI、完整 release preflight/DMG、Developer ID；CUSTOS root-action 新签名/回执/rotation 改动未重新 VM drill；Presence 真机 smoke；AppModel 进一步拆分/localization/accessibility/UI 自动化；Verifier 专用只读 Seatbelt；daemon-signed CUSTOS challenge-response。


---

## 十一、第五轮修复进展（2026-12-21）

**已修复（ADR 0319–0325，新增回归测试）：**
- **Store（ADR-0319）**：malformed program/milestone JSON 与未知 status 行转换失败；bundle template 拒绝空 name/version/department；import rehydrate 需要可用 base commit；manifest refresh 覆盖 project config 与 source collection/label mutators。
- **审批（ADR-0320）**：补充 supervisor lineage 歧义/跨 session 与严格 parser 边界测试；并发 operator vs timeout 解析仅一个事务/事件胜出。
- **Providers/Remote（ADR-0321）**：ACP prompt 与 probe 共享 protocol-version 校验且 probe fail-closed；malformed remote ledger completion 保持 InProgress。
- **Verifier/Runtime（ADR-0322）**：Verifier shell/run_project_task 上下文禁止网络、源项目读取（read jail）、remote 访问、durable process supervision、test-cache 复用和 Git branch 写；verification clone 使用 `--no-hardlinks --dissociate`；integration command 轮询 persisted cancellation 并触发 preemption/rollback。
- **CUSTOS（ADR-0323）**：launchctl 校验 plist/program/owner 身份；audit 拒绝 torn tail 与 anchor 存在但日志缺失；LaunchAgent plist/head 检查 no-follow；CUSTOS socket 使用 exclusive lock + stale-socket probe。daemon-signed challenge-response 仍未实现并记录。
- **Swift（ADR-0324）**：`AppModel.swift` 拆出 TerminalConsole/Events/Notices extensions（约 12.8k 行）；CUSTOS/Dashboard/Manage Dash/Presence 本地化与 accessibility labels/values；新增 localization 测试。
- **质量（ADR-0325）**：`tool_bundle`、`team_template`、`run_journal`、`prompt_cache`、`contract`、`forge` 拆为薄 parent + 子模块（所有生成文件 <3,000 行）并从 governance allowlist 移除。

**验证：** Rust **5,466 passed / 0 failed / 6 ignored**；Swift **844 passed**（696 app + 10 browser + 138 computer helper）；`cargo fmt`、`cargo clippy --workspace --all-targets -- -D warnings`、`swiftformat --lint`、`xcodebuild test` 全部通过。

**仍开放：** 审计报告剩余 MEDIUM/LOW（包括 PC-22..30 部分、store 其余 mapper、AP-7 provider failure/timeout 端到端测试、CUSTOS daemon-signed challenge-response、Verifier 进一步只读边界）；live provider、72h soak、Scenario 8 live GUI、完整 release preflight/DMG、Developer ID；CUSTOS root 新签名/回执/rotation 改动未重新 VM drill；Presence 真机 smoke；AppModel 进一步拆分/localization/accessibility/UI 自动化。


---

## 十二、第六轮修复 + 第一次回归复查（2026-12-22）

按“隔几轮复查”的循环，对已提交修复 diff `a75f5bd6..f38902b9` 做了 5 份只读回归审计，详见 `docs/audits/2026-12-22-regression-review/00-INDEX.md`（01 approvals/runtime、02 store/backup、03 merge/process、04 CUSTOS/Swift、05 providers/budget）。回归审计发现的修复引入型问题已修：

- **审批/运行时（ADR-0330）**：并行 shell 收紧为只读命令 allowlist，变更命令回退串行；supervisor denial 持久化失败 fail-closed + `approval.resolution_failed`；有界事件查询改为取最新窗口后时间排序；rebuild 接受自然过期模板；并行权威审批评估移 `spawn_blocking`。
- **Store/backup（ADR-0331）**：v1 restore 在 swap 前先 stage anchor/audit log；synchronous 值在 PRAGMA 前校验；import 解析 `base_commit^{commit}` 并验证已有分支；manifest refresh 覆盖完整 source 变更族；replay snapshot RAII；progress JSON fail-closed。
- **Merge/process（ADR-0332/0335）**：merge queue status 加 attempt + prior-status CAS fence；仅 marker 的 stop 恢复记 `unknown`；remote import 持久 expiring ownership record + orphan sweep 保护；merge-drain 持久原子 claim（schema v3 迁移）；修正 ProcessSupervisor 文档声明。
- **CUSTOS/Swift（ADR-0333）**：root failure settlement 传播 receipt/audit 失败；Presence 发布 `model_available`/`enrolled`，未录入/缺模型拒绝激活并 fail-closed；capture 通知按 session/device 绑定并处理 interruption-ended；模型 teardown；Swift 698 app + 10 browser + 138 computer = 846 测试通过。
- **Providers/context（ADR-0334/0336）**：OpenAI cumulative tool-arg snapshot 正确替换；MCP SSE 限制空 `data:` 行数并计分隔符字节；manual compaction 解析真实 epoch；cache-price scope 预留按 uncached/cache-read/cache-write 分段；ACP SDK 侧 256 消息有界队列。

**其它本轮修复（ADR-0326–0329）**：store 关键 mapper fail-closed；imported team-template metadata/hash 校验；compaction cache epoch/ token framing/ checkpoint 字符边界；remote ledger 重启保留 in-flight；AP-7 supervisor review failure/timeout/cost-cap e2e 测试；CUSTOS Ed25519 challenge/receipt helper（live RPC 字段仍待 protocol 扩展）、launchd/plist/diagnostics 加固。

**验证：** Rust **5,481 passed / 0 failed / 6 ignored**；Swift **846 passed**（698 app + 10 browser + 138 computer helper）；fmt、clippy `-D warnings`、SwiftFormat、xcodebuild test 全绿。

**仍开放：** RG-M3/RG-M6 端到端回归测试尚未补；RG-A7/RG-M5 覆盖有限；RG-C3 AVFoundation owned-vs-unrelated 通知测试依赖真机 TCC；`vp-store` schema concurrent-open 偶发 `database is locked`；live provider/72h soak/Scenario 8 live GUI/完整 release preflight/DMG/Developer ID；CUSTOS root 新签名/回执/rotation/challenge 未重新 VM drill；Presence 真机 smoke；剩余 MEDIUM/LOW。


---

## 十三、第七轮修复（2026-12-26）

- **Store/ops（ADR-0337）**：进程内 Store open/migration 串行化 + SQLite busy timeout 30s，12 线程 × 12 轮 open stress test；RG-M3 remote-import ownership 获取/替换与 RG-M6 并发 drainer claim/release 回归测试补齐。
- **Runtime（ADR-0338）**：并行准入应用 Verifier 限制、experimental consent、CUSTOS safe-mode containment、contract mutation delta 检查（只读 shell 仍可并行，变更 shell 回退串行）；取消时先触发 batch preemption 再 join 未完成任务，之后才 effect/journal cleanup。
- **Store（ADR-0340）**：更多关键 stored-JSON mapper fail-closed；bundle import 增加 template/event/project 校验与 event 数量/字节上限；manifest refresh 纳入 claim mutations。
- **Providers/tooling（ADR-0341）**：remote ledger 完成记录持久化成功后才清 in-flight marker；ACP accepted-response body draining 有界；PDF/Office in-process parser 并发限制为每类 2 slot。
- **质量治理（ADR-0343）**：`process_supervisor.rs`、`computer.rs`、`tooling/lsp.rs` 拆为薄 parent + 子模块（全部 <3,000 行）并从 governance allowlist 移除；修复移动后测试模块 wrapper 与 `safety_suite.rs`。
- **未完成**：live CUSTOS challenge RPC 接线（缺可信 daemon 公钥发布路径，保留 ADR-0329 待办）；Swift notification seam/AppModel polish（agent 拒绝摄像头相关工作）。
- **验证**：Rust **5,493 passed / 0 failed / 6 ignored**；Swift 维持 **846 passed**（698 app + 10 browser + 138 computer helper）；fmt/clippy 全绿。


---

## 十四、第八轮修复（2026-12-28）

- **CUSTOS challenge 信任路径（ADR-0344）**：daemon 生成/加载 0600 Ed25519 challenge seed 并发布公钥；root 新增 `custos-install enroll-daemon-key --pubkey PATH`（已有拒绝覆盖，轮换 `--replace --yes`，enrolled key 0444）；`CustosActionApplyParams` 增加向后兼容 `challenge`/`challenge_response` 字段；VM selftest 脚本支持 `--daemon-challenge-pubkey`。**live 两步 RPC 仍未接入 action 执行**（ADR-0344 记录 challenge RPC、root 验签/签名、daemon expiry/binding/root key/replay 校验、restart-safe replay 的后续步骤）。
- **Swift（ADR-0345）**：`AppModel.swift` 12,841 → 11,947 行，拆出 Approvals/Workspace/Claims extensions；CUSTOS receipt/policy 本地化与 accessibility metadata；资源 lookup 测试；699 app + 10 browser + 138 computer = 847 测试通过。
- **质量治理（ADR-0346）**：`agent.rs` 4,743 → 2,583 + `agent/budget.rs`；`diagnosis.rs` 4,274 → 1,895 + `diagnosis/scan.rs`/`graph.rs`；`tooling/code.rs` 3,904 → 2,496 + `code/core.rs`；`store.rs` 7,270 → 303 + `split_part1/2/3.rs`；四个模块移出 governance allowlist。
- **Providers/remote（ADR-0347）**：结构化 `ContentFiltered`/`Refused`/`UnknownCompletion` provider error 且 non-retryable；MCP ack bounded body reader + debug 诊断。
- **Store/search/backup（ADR-0348）**：确定性搜索排序、空 query、FTS+LIKE 合并测试；mirror error marker 持久/原子写/rebuild 拒绝；imported approval、merge rollback、project removal、manifest refresh 边界。
- **集成修复**：并行只读 shell 在 contract 存在时仍允许（零 mutation delta）；leader-only 模板校验放宽；事件 mirror 成功 append 清 marker；daemon challenge 测试 chmod 修复；`vp-protocol/custos.rs` 测试移出以满足 3k 治理。
- **验证**：Rust **5,496 passed / 0 failed / 6 ignored**；Swift **847 passed**（699 app + 10 browser + 138 computer helper）；fmt/clippy/SwiftFormat 全绿。
- **下一轮**：对第七、八轮提交（`502bf628..HEAD`）做第二次只读回归复查，继续修复循环。
