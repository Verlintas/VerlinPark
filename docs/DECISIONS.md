# VerlinPark 决策记录

> 最后更新：2026-12-04
> 格式：Architecture Decision Record（ADR）  
> 规则：已接受的决策不删除；如果改变，新增一条“Supersedes”记录。



---

## 决策总览

| ADR | 决策 | 状态 | 影响 |
|---|---|---|---|
| [0001](adr/0001-swiftui-rust-core.md) | SwiftUI + Rust Core | Accepted | 技术栈/构建/IPC |
| [0002](adr/0002-three-level-departments.md) | 三层部门制 | Superseded by 0011 | 产品/调度/UX |
| [0003](adr/0003-manual-model-budget.md) | 手动模型/预算配置 | Accepted | 产品/成本/UI |
| [0004](adr/0004-worktree-per-task.md) | 每任务 worktree + 集成分支 | Accepted | Git/合并/隔离 |
| [0005](adr/0005-typed-messages-artifacts.md) | typed message + artifact | Accepted | Agent 通信/存储 |
| [0006](adr/0006-event-sourcing.md) | 事件溯源 + SQLite 投影 | Accepted | 存储/回放/恢复 |
| [0007](adr/0007-websocket-jsonrpc.md) | WebSocket JSON-RPC over loopback | Accepted | IPC/安全 |
| [0008](adr/0008-gpl3-direct-distribution.md) | GPL-3.0-only + 直接分发 | Accepted | 许可/发布 |
| [0009](adr/0009-api-first-mlx-later.md) | API 优先，MLX 后置 | Accepted | 模型/路线图 |
| [0010](adr/0010-v01-scope.md) | v0.1 范围 | Accepted | 范围/里程碑 |
| [0011](adr/0011-four-level-org.md) | 四层组织 + 预算门控自动扩编 | Accepted | 产品/调度/UX |
| [0012](adr/0012-computer-lease.md) | Computer Lease 只串行 GUI/浏览器 | Accepted | 执行/并发 |
| [0013](adr/0013-glass-park-brand.md) | Glass Park UI + 可配置品牌 | Accepted | UI/品牌 |
| [0014](adr/0014-external-aviiya.md) | Aviiya 是 NovaBAIC 外部常驻 Agent | Accepted | 集成边界 |
| [0015](adr/0015-m1-leader-loop.md) | M1 单 Leader loop、审批与 Provider 配置 | Accepted | Agent runtime/安全/UI |
| [0016](adr/0016-session-worktree.md) | 每个 session 一个 Git worktree | Accepted | 隔离/Git/工具路径 |
| [0017](adr/0017-session-commit.md) | 从 Review 显式提交 worktree | Accepted | 审阅/Git/UX |
| [0018](adr/0018-budget-cancel.md) | Session token 预算 + 协作式取消 | Accepted | 成本/控制/可靠性 |
| [0019](adr/0019-four-tier-delegation.md) | 四层递归委派（串行、同 worktree） | Accepted | 组织/Agent runtime/隔离 |
| [0020](adr/0020-task-worktrees.md) | Worker 任务 worktree + 串行集成 | Accepted | 隔离/Git/审阅 |
| [0021](adr/0021-parallel-workers-scopes.md) | 并行 Worker + write scope 校验 | Accepted | 调度/并发/安全 |
| [0022](adr/0022-manager-titles.md) | Manager 必须有部门角色 title | Accepted | 组织/委派/UI |
| [0023](adr/0023-verifier-gate.md) | Verifier gate：审查通过才合并 Worker 分支 | Accepted | 质量/集成/安全 |
| [0024](adr/0024-team-plan-profiles.md) | Leader 定义 TeamPlan + AgentProfile/research | Accepted | 组织/平台化/工具 |
| [0025](adr/0025-team-plan-dispatch.md) | TeamPlan 自动派发 + 放宽固定 caps | Accepted; caps superseded by 0026 | 调度/效率/预算 |
| [0026](adr/0026-org-cap-right-sizing.md) | 默认小团队 + Manager 懒创建 | Accepted | 容量/成本/UX |
| [0027](adr/0027-manager-roundtable.md) | Manager 圆桌商讨（1–3 轮、只读） | Accepted | 组织协作/计划质量 |
| [0028](adr/0028-merge-queue-integrator.md) | 持久 merge queue + 确定性 Integrator gate | Accepted | 集成/质量/回滚 |
| [0029](adr/0029-local-landing.md) | 显式本地 landing；PR 后置 | Accepted | 交付/安全/UX |
| [0030](adr/0030-push-pr-flow.md) | 显式 push + GitHub PR（gh） | Accepted | 交付/集成/安全 |
| [0031](adr/0031-queue-recovery.md) | daemon 重启恢复 in-flight merge queue entry | Accepted | 可靠性/恢复/审计 |
| [0032](adr/0032-atomic-event-projections.md) | 关键状态 event + projection 原子写 | Accepted | 存储/审计/恢复 |
| [0033](adr/0033-session-import-archive.md) | Session bundle 导入为只读 archive | Accepted | 迁移/恢复/安全 |
| [0034](adr/0034-cooperative-pause-resume.md) | Session 协作式 pause/resume | Accepted | 控制/恢复/UX |
| [0035](adr/0035-shell-write-sandbox.md) | macOS Seatbelt shell 写入沙箱 | Accepted | 安全/隔离/工具执行 |
| [0036](adr/0036-project-shell-policy.md) | 项目级 shell permission policy | Accepted | 权限/网络/项目配置 |
| [0037](adr/0037-agent-assisted-conflict-resolution.md) | Merge queue agent-assisted conflict resolution | Accepted | 集成/冲突/恢复 |
| [0038](adr/0038-policy-gated-auto-resolve.md) | 项目级 opt-in 自动冲突解决 + caps | Accepted | 自动化/成本/审计 |
| [0039](adr/0039-global-session-cap-scope-locks.md) | 全局 session admission + 跨 session 写作用域锁 | Accepted | 调度/并发/隔离 |
| [0040](adr/0040-per-role-models-usd-time-budgets.md) | 分角色模型 + USD/时间预算 | Accepted | 模型/成本/控制 |
| [0041](adr/0041-typed-mailbox-artifact-store.md) | Session-scoped typed mailbox + text artifact store | Accepted | 协作/持久化/审计 |
| [0042](adr/0042-binary-artifacts-gc-retention.md) | Binary artifacts + retention GC | Accepted | 产物/磁盘/保留策略 |
| [0043](adr/0043-global-worker-labour-capacity.md) | Daemon-wide Worker/Labour capacity | Accepted | 调度/容量/可观测性 |
| [0044](adr/0044-per-call-usage-ledger.md) | Per-call usage ledger | Accepted | 成本/预算/可观测性 |
| [0045](adr/0045-task-department-budgets.md) | Task and department budgets | Accepted | 预算/调度/失败语义 |
| [0046](adr/0046-mailbox-retention-gc.md) | Mailbox retention GC | Accepted | 邮箱/磁盘/保留策略 |
| [0047](adr/0047-budget-reservations.md) | In-flight task/department budget reservations | Accepted | 预算/并发/正确性 |
| [0048](adr/0048-artifact-replay.md) | Artifact replay and repair | Accepted | 事件溯源/产物 |
| [0049](adr/0049-verifier-tracked-file-guard.md) | Verifier tracked-file guard | Accepted | 权限/验证/安全 |
| [0050](adr/0050-approval-events.md) | Atomic approval events and replay | Accepted | 事件溯源/审批 |
| [0051](adr/0051-event-mirror-restore.md) | Event mirror verification and restore | Accepted | 恢复/事件日志 |
| [0052](adr/0052-artifact-backfill.md) | Legacy artifact event backfill | Accepted | 迁移/事件溯源 |
| [0053](adr/0053-fair-capacity-queue.md) | Session-fair Worker/Labour capacity queue | Accepted | 调度/公平性 |
| [0054](adr/0054-artifact-compression.md) | Compressed content-addressed artifact blobs | Accepted | 产物/磁盘/兼容性 |
| [0055](adr/0055-direct-dmg-packaging.md) | Ad-hoc direct DMG packaging | Accepted | 发布/分发 |
| [0056](adr/0056-worktree-cleanup.md) | Explicit terminal worktree cleanup | Accepted | 运维/磁盘/安全 |
| [0057](adr/0057-project-budget-pool.md) | Project-wide shared budget pool | Accepted | 预算/跨 session |
| [0058](adr/0058-doctor-diagnostics.md) | Local doctor diagnostics | Accepted | 运维/诊断 |
| [0059](adr/0059-provider-probe.md) | Live provider probe | Accepted | Provider/诊断 |
| [0060](adr/0060-plan-task-priority.md) | Plan task priority | Accepted | 调度/规划 |
| [0061](adr/0061-provider-retry.md) | Transient provider retry | Accepted | Provider/可靠性 |
| [0062](adr/0062-session-search.md) | Session search | Accepted | 检索/UX |
| [0063](adr/0063-markdown-transcript.md) | Markdown transcript export | Accepted | 导出/UX |
| [0064](adr/0064-artifact-preview.md) | Artifact text and binary previews | Accepted | 产物/UX |
| [0065](adr/0065-plan-batch-abort.md) | Plan batch abort settlement | Accepted | 调度/一致性 |
| [0066](adr/0066-usage-csv.md) | Usage CSV export | Accepted | 成本/导出 |
| [0067](adr/0067-homebrew-cask.md) | Generated Homebrew cask | Accepted | 分发 |
| [0068](adr/0068-project-usage-report.md) | Project usage report | Accepted | 成本/可观测性 |
| [0069](adr/0069-worktree-retention-policy.md) | Opt-in worktree retention policy | Accepted | 运维/磁盘 |
| [0070](adr/0070-resumable-team-plan.md) | Resumable TeamPlan execution | Accepted | 调度/恢复 |
| [0071](adr/0071-provider-idle-timeout.md) | Provider stream idle timeout | Accepted | Provider/可靠性 |
| [0072](adr/0072-database-rebuild.md) | Database rebuild from manifests and event mirrors | Accepted | 恢复/事件溯源 |
| [0073](adr/0073-queued-session-recovery.md) | Queued session recovery across restarts | Accepted | 调度/恢复 |
| [0074](adr/0074-project-memory.md) | Explicit project memory | Accepted | 记忆/协作 |
| [0075](adr/0075-blocking-user-questions.md) | Blocking user questions | Accepted | 交互/运行时 |
| [0076](adr/0076-home-read-jail.md) | Opt-in home read jail | Accepted | 安全/沙箱 |
| [0077](adr/0077-mcp-stdio-client.md) | MCP stdio client | Accepted | 工具/集成 |
| [0078](adr/0078-memory-retention-and-fts.md) | Memory retention and FTS | Accepted | 记忆/存储 |
| [0079](adr/0079-priority-admission.md) | Priority-aware admission | Accepted | 调度 |
| [0080](adr/0080-sandboxed-console.md) | Sandboxed line-oriented console | Accepted | 终端/执行 |
| [0081](adr/0081-workspace-file-browser.md) | Read-only workspace file browser | Accepted | UI/文件 |
| [0082](adr/0082-workspace-text-editing.md) | Workspace text editing | Accepted | UI/文件 |
| [0083](adr/0083-git-history-viewer.md) | Read-only Git history viewer | Accepted | Git/UI |
| [0084](adr/0084-worker-auto-expansion.md) | Budget-gated Worker auto-expansion | Accepted | 调度/预算 |
| [0085](adr/0085-gitlab-merge-request.md) | GitLab merge-request adapter | Accepted | Git/发布 |
| [0086](adr/0086-mutable-session-priority.md) | Mutable session priority | Accepted | 调度 |
| [0087](adr/0087-pty-terminal.md) | PTY terminal with SwiftTerm | Accepted | 终端/UI |
| [0088](adr/0088-persistent-task-dag-and-leases.md) | Persistent task-DAG queue and write leases | Accepted | 调度/存储 |
| [0089](adr/0089-user-read-jail.md) | Opt-in user/volume read jail | Accepted | 安全 |
| [0090](adr/0090-optional-signing-notarization-tap.md) | Optional signing/notarization/tap publish | Accepted | 发布 |
| [0091](adr/0091-project-task-scheduler-policy.md) | Project-level automatic task resume policy | Accepted | 调度 |
| [0092](adr/0092-isolated-verifier-checkout.md) | Isolated Verifier checkout | Accepted | 验证/安全 |
| [0093](adr/0093-acp-external-agent-bridge.md) | ACP external-agent bridge | Accepted | 外部 Agent/集成 |
| [0094](adr/0094-provider-stream-resilience.md) | Provider stream retry and partial settlement | Accepted | Provider/可靠性 |
| [0095](adr/0095-per-task-dispatch.md) | Per-task dispatch mode | Accepted | 调度 |
| [0096](adr/0096-session-search-fts5.md) | FTS5 index for session search | Accepted | 搜索 |
| [0097](adr/0097-context-compaction.md) | Context compaction for long sessions | Accepted (revised by 0098) | Agent/上下文 |
| [0098](adr/0098-model-aware-context-budget.md) | Model-aware context budgets, rolling trim, and context usage observability | Accepted | Agent/上下文 |
| [0099](adr/0099-manual-context-compaction.md) | Manual context compaction for idle sessions | Accepted | Agent/上下文 |
| [0100](adr/0100-context-estimate-calibration.md) | Calibrate context estimates with provider usage | Accepted | Agent/上下文 |
| [0101](adr/0101-session-checkpoints-and-forks.md) | Session checkpoints and forks | Accepted | Session/Git |
| [0102](adr/0102-checkpoint-retention-and-deletion.md) | Checkpoint retention and deletion | Accepted | Session/Git |
| [0103](adr/0103-automatic-checkpoint-retention.md) | Automatic checkpoint retention policy | Accepted | Session/Git |
| [0104](adr/0104-fork-lineage-and-comparison.md) | Fork lineage and branch comparison | Accepted | Session/Git |
| [0105](adr/0105-fork-merge-back.md) | Explicit fork merge-back | Accepted | Session/Git |
| [0106](adr/0106-recursive-fork-tree.md) | Recursive fork tree | Accepted | Session/Git |
| [0107](adr/0107-release-update-check.md) | Manual release update check | Accepted | Distribution |
| [0108](adr/0108-project-fork-forest-and-audit.md) | Project fork forest, audit, and checkpoint stats | Accepted | Session/Git |
| [0109](adr/0109-model-preset-catalog.md) | Model preset catalog | Accepted | Models/Config |
| [0110](adr/0110-manage-dash-information-architecture.md) | Manage Dash information architecture | Accepted | UI |
| [0111](adr/0111-checkpoint-restore.md) | Restore a session worktree to a checkpoint | Accepted | Session/Git |
| [0112](adr/0112-cross-project-dashboard-snapshot.md) | Cross-project Manage Dash snapshot | Accepted | UI/API |
| [0113](adr/0113-mcp-http-and-sse-transports.md) | MCP HTTP and SSE transports | Accepted | MCP/Transport |
| [0114](adr/0114-motion-and-interaction-system.md) | Motion and interaction system | Accepted | UI/Design |
| [0115](adr/0115-warm-graphite-atelier-ui.md) | Warm graphite atelier UI | Accepted; refined by 0116 | UI/Design |
| [0116](adr/0116-black-crystal-glass-refinement.md) | Black crystal glass refinement | Accepted | UI/Design |
| [0117](adr/0117-runtime-localization.md) | Runtime English / Simplified Chinese localization | Accepted | UI/Localization |
| [0118](adr/0118-workspace-shell-and-command-inbox.md) | Workspace shell, command ranking, and notification inbox | Accepted | UI/State |
| [0119](adr/0119-risk-based-approval-and-transcript.md) | Risk-based approval, compact transcript, orchestration-only Collab | Accepted | Security/UI |
| [0120](adr/0120-dynamic-team-graph.md) | Dynamic team graph, task ownership, and coordination notes for Collab | Accepted | UI/Orchestration |
| [0121](adr/0121-deterministic-orchestration-controller.md) | Deterministic orchestration controller, retry policy, dependency failure, preview | Accepted | Orchestration |
| [0122](adr/0122-persisted-coordination-and-revision-safety.md) | Persisted coordination/decision projections, targeted delivery, revision inspection and task edit | Accepted | State/Orchestration |
| [0123](adr/0123-durable-session-leases-and-overview.md) | Durable runtime session leases and cross-session Mission Control | Accepted | Runtime/Operations |
| [0124](adr/0124-role-aware-context-and-memory.md) | Role-aware context strategies and automatic persistent team memory | Accepted | Runtime/Orchestration |
| [0125](adr/0125-approval-grants-and-routine-activity.md) | Path-scoped approval grants, substitution classification, quiet routine tools | Accepted | Permissions/UI |
| [0126](adr/0126-preview-tabs-showcase-and-setup.md) | Preview result board, file tabs/tree, essential Manage Dash, preset-first setup | Accepted | UI/Onboarding |
| [0127](adr/0127-task-inbox-autopilot.md) | Standalone task inbox, one-task plan bridge, default-on autonomous dispatch, dependency gates, retry reconciliation | Accepted | Runtime/Scheduling |
| [0128](adr/0128-lazy-workspace-browser-and-content-search.md) | Lazy directory listing, bounded literal content search, line-number editor, generous close targets | Accepted | UI/Workspace |
| [0129](adr/0129-project-knowledge-sources-and-citations.md) | Project source snapshots, deterministic chunking, FTS5 retrieval, read-only source tools, event-backed citations | Accepted | Knowledge/Runtime |
| [0130](adr/0130-project-skill-packs.md) | Project skill packs, SKILL.md import, explicit activation, narrowing tool policy | Accepted | Prompting/Runtime |
| [0131](adr/0131-artifact-versions-and-idempotent-publication.md) | Inline artifact versions, optimistic restore, session-scoped request-key idempotency | Accepted | Artifacts/Runtime |
| [0132](adr/0132-bounded-text-diff-and-citation-audit.md) | Bounded Myers text diff, artifact version comparison, event-derived citation audit, source collections, context-limit fix | Accepted | Runtime/Artifacts/Knowledge |
| [0133](adr/0133-unlimited-session-budget-mode.md) | Explicit, event-backed unlimited session budget mode; bypasses economic gates only | Accepted | Runtime/Budgets |
| [0134](adr/0134-deterministic-agent-tooling-wave.md) | Atomic patches, project tasks, Git reads, lexical code intelligence, parallel reads, processes, local HTTP, and structured results | Accepted | Runtime/Agent Tools |
| [0135](adr/0135-optional-lsp-search-media-and-runtime-tools.md) | Optional language servers, provider-backed search, PDF/image/data readers, runtime introspection, and deferred browser | Accepted | Runtime/Agent Tools/Knowledge |
| [0136](adr/0136-office-documents-and-media.md) | Bounded DOCX/PPTX/XLSX/ODF reader, OCR confidence, and PDF metadata/page counts | Accepted | Runtime/Agent Tools/Media |
| [0137](adr/0137-browser-helper-and-computer-lease.md) | Seatbelt-confined WKWebView browser helper and single-daemon ComputerLease | Accepted | Runtime/Agent Tools/MacOS |
| [0138](adr/0138-cache-usage-and-stable-prefix.md) | Provider cache usage accounting, per-role cache pricing, stable prompt prefixes, and Anthropic cache breakpoints | Accepted | Runtime/Providers/Budgets |
| [0139](adr/0139-steering-and-progress-ledger.md) | Operator steering at provider boundaries and operational plan-task progress/stall observations | Accepted | Runtime/Orchestration/CLI |
| [0140](adr/0140-stall-recovery.md) | Policy-gated escalation or same-task retry after repeated plan-task stall observations | Accepted | Runtime/Orchestration |
| [0141](adr/0141-deferred-session-continuations.md) | Persisted operator continuations that wake on watched tasks or a deadline and start through the normal run path | Accepted | Runtime/Scheduler/CLI |
| [0142](adr/0142-evidence-backed-memory.md) | Evidence-backed project memory with deterministic lexical/structural ranking, TTL verification, and atomic supersede | Accepted | Runtime/Storage |
| [0143](adr/0143-long-task-operator-console.md) | macOS surfaces for steering, continuations, stall recovery, and task progress, backed only by real RPCs | Accepted | macOS/Runtime |
| [0144](adr/0144-memory-conflicts-and-health.md) | Deterministic same-scope memory conflict review with explicit resolution and project memory health | Accepted | Runtime/Storage/macOS |
| [0145](adr/0145-verifier-and-integration-knowledge-capture.md) | Capture Verifier verdicts and successful conflict resolutions as evidence-backed project memories | Accepted | Runtime/Orchestration |
| [0146](adr/0146-daemon-metrics.md) | Bearer-token Prometheus metrics and a typed daemon metrics RPC with bounded labels | Accepted | Daemon/CLI |
| [0147](adr/0147-recurring-session-continuations.md) | Delivery-relative interval continuation series with a run cap and fail-closed children | Accepted | Runtime/Scheduler |
| [0148](adr/0148-gitea-forgejo-pull-requests.md) | Explicit Gitea/Forgejo PR provider through the `tea` CLI | Accepted | Runtime/CLI |
| [0149](adr/0149-rich-artifact-preview.md) | Local rich artifact previews with PDFKit, AVKit, QuickLook, and paged hex | Accepted | macOS |
| [0150](adr/0150-data-directory-backup-restore.md) | Checksummed offline data-directory backup and atomic restore | Accepted | Runtime/CLI |
| [0151](adr/0151-idempotent-session-operations.md) | Operation receipts for prompt/defer/steer replay, conflict, and fail-closed unknown outcomes | Accepted | Runtime/Protocol |
| [0152](adr/0152-read-only-scout-agent.md) | Read-only Scout agent for fresh-context exploration with no worktree or merge | Accepted | Runtime/Agent |
| [0153](adr/0153-cache-and-preamble-telemetry.md) | Derived cache hit ratio, session cache status, and heuristic preamble telemetry | Accepted | Runtime/Observability |
| [0154](adr/0154-efficiency-dashboard.md) | macOS Efficiency card and Stage cache-hit surface | Accepted | macOS |
| [0155](adr/0155-durable-run-journal.md) | Durable provider/tool journal, crash resume preflight, duplicate-write hard block, unknown-outcome reporting | Accepted | Runtime/Store/Protocol |
| [0156](adr/0156-remote-workspaces.md) | Explicit SSH/stdio remote workspaces with path jail, atomic writes, bounded exec, and remote worktrees | Accepted | Runtime/Protocol/Security |
| [0157](adr/0157-project-programs-and-milestones.md) | Project-scoped programs, deterministic milestone controller, dependency/budget/retry policy, Manage Dash ledger | Accepted | Runtime/Store/macOS |
| [0158](adr/0158-native-macos-computer-control.md) | Accessibility/CGEvent/ScreenCaptureKit helper and risk-classified `computer` tool under ComputerLease | Accepted | Runtime/macOS |
| [0159](adr/0159-tool-output-paging-and-store.md) | Spilled tool outputs with provider-facing markers, `read_tool_output` paging, bounds, and GC | Accepted | Runtime/Store/Protocol |
| [0160](adr/0160-compaction-budget-and-prepared-summaries.md) | Keep-token compaction, structured plan state, prepared summaries, and fallback metrics | Accepted | Runtime/Observability |
| [0161](adr/0161-cross-process-lease-fencing.md) | Fenced runtime leases, continuation claim/ack, and integration effect-boundary ownership | Accepted | Runtime/Store |
| [0162](adr/0162-optional-hybrid-memory.md) | Explicit per-project embedding policy, derived hybrid recall, lexical fallback, and health | Accepted | Runtime/Store/Protocol |
| [0163](adr/0163-cost-per-solved-task-benchmark.md) | Deterministic solved-task benchmark harness, metrics, reports, and comparison rules | Accepted | Tooling/Benchmark |
| [0164](adr/0164-context-checkpoints-and-restore.md) | Durable active-context checkpoints and restore-by-rewriting the compaction boundary | Accepted | Runtime/Protocol |
| [0165](adr/0165-acp-http-and-websocket-transport.md) | ACP Streamable HTTP and WebSocket remote transport with explicit remote trust | Accepted | Runtime/Protocol |
| [0166](adr/0166-ivf-ann-memory-index.md) | Opt-in deterministic IVF index for hybrid memory with exact-scan fallback | Accepted | Runtime/Store |
| [0167](adr/0167-encrypted-incremental-backup-repository.md) | Argon2id + ChaCha20-Poly1305 incremental backup repository with v1 ZIP compatibility | Accepted | Runtime/CLI/Security |
| [0168](adr/0168-cache-first-prompt-architecture.md) | Cache-first prompt sections, Anthropic automatic/explicit breakpoints and TTL, opt-in warm | Accepted | Runtime/Providers |
| [0169](adr/0169-gui-session-lease-and-snapshot-generations.md) | Unified GUI lease with grace/queue, snapshot generations, stale refs, and sensitive-target policy | Accepted | Runtime/GUI/Security |
| [0170](adr/0170-tool-error-contract-and-recipes.md) | Uniform tool failure contract, static recipes, and bounded tool activity metrics | Accepted | Runtime/Agent UX |
| [0171](adr/0171-lsp-first-code-intelligence.md) | Optional LSP backend for symbol/reference/diagnostic tools with labeled lexical/build fallback | Accepted | Runtime/Code Intelligence |
| [0172](adr/0172-deterministic-org-scaling.md) | Deterministic project scaling policy for Worker/Labour slots; Managers remain plan-owned | Accepted | Runtime/Orchestration |
| [0173](adr/0173-durable-process-supervisor.md) | Durable supervised processes with full-identity reattach, bounded output rotation, and explicit stop | Accepted | Runtime/Agent Tools |
| [0174](adr/0174-semantic-project-source-index.md) | Opt-in source embeddings with generation-scoped jobs and exact-cosine RRF hybrid retrieval | Accepted | Runtime/Store/Sources |
| [0175](adr/0175-remote-worktree-integration.md) | Bounded remote Git bundle import into the local Verifier and deterministic merge queue | Accepted | Runtime/Remote/Merge |
| [0176](adr/0176-budget-critical-path-governor.md) | Deterministic critical-path reserve and admission policy over plan-task budgets | Accepted | Runtime/Budget |
| [0177](adr/0177-approval-attention-optimizer.md) | Bounded approval templates, deduplication, attention policy, and batch resolution | Accepted | Runtime/Approvals |
| [0178](adr/0178-test-result-cache-and-impact-map.md) | Content-addressed test-result cache and labeled impact map | Accepted | Runtime/Tooling/Store |
| [0179](adr/0179-precise-preemption-and-deadlines.md) | Provider/tool preemption tokens, deadlines, and honest partial-use accounting | Accepted | Runtime/Providers/Tools |
| [0180](adr/0180-multi-path-budget-fairness.md) | Bounded multi-path allocation, department floors, and starvation aging | Accepted | Runtime/Budget |
| [0181](adr/0181-signed-backups-key-rotation-anti-rollback.md) | Ed25519-signed v3 backups, key rotation, and local anti-rollback anchor | Accepted | Runtime/CLI/Security |
| [0182](adr/0182-source-retrieval-ann-rerank-expansion.md) | Deterministic source IVF ANN, rerank, and lexical query expansion | Accepted | Runtime/Retrieval |
| [0183](adr/0183-safe-artifact-archives-and-media.md) | Bounded archive extraction and explicit media tools with ffprobe/ffmpeg availability | Accepted | Runtime/Artifacts |
| [0184](adr/0184-bitbucket-cloud-forge-provider.md) | Unified forge provider abstraction with Bitbucket Cloud REST and env-only credentials | Accepted | Runtime/Forge/CLI |
| [0185](adr/0185-backup-key-revocation-rekey-portable-anchor.md) | Backup key revocation, ciphertext-preserving rekey, and raise-only portable anchor | Accepted | Runtime/Security |
| [0186](adr/0186-boot-persistence-retention-and-preemption-polish.md) | User LaunchAgent lifecycle, opt-in boot restart, GUI retention, and per-tool deadlines | Accepted | Runtime/Lifecycle |
| [0187](adr/0187-remote-helper-bootstrap-and-test-evidence.md) | Checksummed remote helper bootstrap and supplemental remote test evidence | Accepted | Runtime/Remote |
| [0188](adr/0188-content-addressed-instruction-store-and-prompt-layout-v3.md) | Content-addressed instruction store and prompt layout v3 | Accepted | Runtime/Providers |
| [0189](adr/0189-append-only-conversation-and-canonical-provider-serialization.md) | Append-only conversation and canonical provider serialization | Accepted | Runtime/Providers |
| [0190](adr/0190-tool-bundle-partition-and-canonical-schemas.md) | Tool bundle partition and canonical schemas | Accepted | Runtime/Tooling |
| [0191](adr/0191-cache-epochs-compaction-and-cross-session-reuse.md) | Cache epochs, late compaction policy, and cross-session reuse | Accepted | Runtime/Cache |
| [0192](adr/0192-cache-telemetry-and-deepseek-benchmark.md) | Cache telemetry and DeepSeek benchmark | Accepted | Runtime/Observability |
| [0193](adr/0193-task-contract-and-argument-level-intent.md) | TaskContract, argument-level intent authorization, and MCP schema pins | Accepted | Runtime/Security/Providers |
| [0194](adr/0194-effect-receipts-and-postconditions.md) | Effect receipts, postcondition probes, and merge blocking for unknown effects | Accepted | Runtime/Effects |
| [0195](adr/0195-external-gates-and-durable-waits.md) | Durable external gates, one-shot tokens, and continuation-based waits | Accepted | Runtime/Orchestration |
| [0196](adr/0196-runtime-version-pinning-and-controller-replay.md) | Runtime identity pinning, compatibility/migration, and deterministic controller replay | Accepted | Runtime/Durability |
| [0197](adr/0197-reliability-metrics-and-otel-genai.md) | Reliability metrics, Lucky-Pass signals, and OTel GenAI projection | Accepted | Runtime/Observability |
| [0205](adr/0205-project-scoped-agent-identities.md) | Project-scoped Leader/Manager/Worker identity schema, lifecycle, policy, and migration | Accepted | Runtime/Orchestration |
| [0206](adr/0206-session-assignments-and-agent-inbox.md) | Session assignments, identity leases, project inbox, and optional wake | Accepted | Runtime/Orchestration |
| [0207](adr/0207-identity-prompts-and-worker-labour-role-contracts.md) | Identity prompt sections, Worker/Labour role contracts, and identity cache epochs | Accepted | Runtime/Prompts |
| [0208](adr/0208-worker-workspaces-and-two-level-integration.md) | Worker component workspaces, session worktrees, and two-level Labour→Worker→session integration | Accepted | Runtime/Git |
| [0209](adr/0209-identity-memory-and-bounded-briefs.md) | Identity/department/project memory, evidence/lifecycle, and bounded tail briefs | Accepted | Runtime/Memory |
| [0198](adr/0198-failure-attribution-and-cascade-ledger.md) | Bounded provenance DAG, earliest-unsupported-claim attribution, and cascade ledger | Accepted | Runtime/Diagnosis |
| [0210](adr/0210-agent-hiring-retirement-and-performance.md) | Hiring, promotion/transfer, evidence-based retirement, and performance ledger | Accepted | Runtime/Orchestration |
| [0211](adr/0211-project-org-chart-and-identity-console.md) | Project org chart, identity detail console, and lifecycle action sheets | Accepted | Runtime/GUI |
| [0212](adr/0212-portable-team-templates.md) | Portable content-addressed TeamTemplate/Team Charter export, preview, and apply | Accepted | Runtime/Orchestration |
| [0213](adr/0213-production-hardening-round.md) | Production hardening round: non-destructive repair, lease heartbeats, workspace bases/land, effect/gate/template isolation | Accepted | Runtime/Security |
| [0214](adr/0214-hardening-round-two.md) | Hardening round two: bounded replay, lock-free diagnosis decode, OTel paging/retryability, template snapshot hash/provenance, org truncation order | Accepted | Runtime/Observability |
| [0215](adr/0215-hardening-round-three.md) | Hardening round three: logical memory erasure, identity provenance, contract glob/URL, effect dispatch/truncation, gate payload/token, C6 evidence, S8 shape validation, old-DB migration | Accepted | Runtime/Security/Memory |
| [0216](adr/0216-bounded-dynamic-fanout.md) | Bounded dynamic fan-out: explicit template expansion, disjoint child scopes, shared join, dedupe/cap, approval, no recursion or automatic rewrite | Accepted | Runtime/Orchestration |
| [0217](adr/0217-tool-search-v2-and-delta-snapshots.md) | Tool search v2: BM25 + prerequisite closure, completeness/missing, turn-boundary schema promotion with priced cache epoch, delta browser snapshots with generation/STALE_REF | Accepted | Runtime/Observability |
| [0218](adr/0218-mcp-async-tasks-and-elicitation.md) | MCP async tasks: durable explicit task handles/get/result/cancel/list, TTL/effect evidence, form elicitation via question inbox, URL denial | Accepted | MCP/Runtime/Security |
| [0219](adr/0219-code-mode-run-script.md) | Code Mode `run_script`: QuickJS+oxc, 64 MiB/CPU/call budgets, frozen-bundle typed bindings, no ambient capabilities, inner calls re-enter contract/approval/effect/journal gates, read-only first with opt-in file writes | Accepted | Runtime/Security/Tooling |
| [0220](adr/0220-advisory-progress-ledger.md) | Advisory progress ledger: bounded Manager rounds, deterministic status/stall/in-loop assessment, event/projection/replay, `report_progress`, never selects/retries/replans | Accepted | Orchestration/Observability |
| [0221](adr/0221-loopback-a2a-facade.md) | Loopback-only A2A facade: bounded card/task/SSE library, one-time bearer token, explicit approved start, card-only inbound rejection, no local authority | Accepted | Interop/Security |
| [0222](adr/0222-store-domain-module-split.md) | `vp-store` structural split: 34,939-line `store.rs` → 6,611-line parent + 33 domain modules, unchanged SQL/public APIs | Accepted | Maintainability |
| [0223](adr/0223-core-module-split.md) | `vp-core` structural split: 29,496-line `agent.rs` → 2,738-line parent + 14 modules; 24,074-line `lib.rs` → 479-line parent + 23 `engine/` modules, unchanged behavior/public APIs | Accepted | Maintainability |
| [0224](adr/0224-second-level-module-split.md) | Second-level `vp-core` split: run_loop/service/service_run/runs/plans/sources into smaller parents and child modules; recursive 3k module budget | Accepted | Maintainability |
| [0225](adr/0225-cli-entrypoint-split.md) | `vp-cli` entrypoint split: clap model/dispatch/RPC-render helpers/tests into modules without changing CLI behavior | Accepted | Maintainability |
| [0226](adr/0226-store-second-level-module-split.md) | Second-level `vp-store` split: eight >2k domain modules into smaller parents and child modules; SQL/API unchanged | Accepted | Maintainability |
| [0227](adr/0227-daemon-entrypoint-split.md) | `vp-daemon` entrypoint split: dispatch/http/sweepers/errors/server/tests modules without changing RPC, auth, routes, or behavior | Accepted | Maintainability |
| [0228](adr/0228-dispatch-module-splits.md) | CLI render/dispatch and daemon dispatch split by output/command/route family; behavior and protocol unchanged | Accepted | Maintainability |
| [0229](adr/0229-live-provider-and-budget-estimation.md) | Live provider compatibility: omit empty `tool_calls`, context-aware budget preflight with 25% headroom, validate DeepSeek streaming and full agent flow | Accepted | Providers/Reliability |
| [0230](adr/0230-reliability-hardening-round.md) | Reliability hardening: persisted approval preview, cross-session ownership, non-consuming journal replay, plan/replay guards, manifest v2, provider finish reasons, CLI policy patches, GUI in-flight lease, Swift reconnect/gap handling | Accepted | Reliability/Security |
| [0231](adr/0231-auto-budget-and-adaptive-tooling.md) | Auto budget and adaptive tooling: fixed/auto/unlimited, deterministic extension/forecast/pause, cumulative wall clock, no-progress evidence, program reservations, capability gates and orchestrator bundle | Accepted | Runtime/Budget/Tooling |
| [0232](adr/0232-collab-agent-inspector-and-direct-channel.md) | Collab Agent Inspector + direct operator channel: bounded `agent.inspect`, agent-scoped event index, `agent.message.send` routing through steering/inbox with typed `AGENT_NOT_ACTIVE`, bounded/redacted Context/Conversation; steering now requires a live durable run | Accepted (2026-11-22, hardened 2026-11-23) | UI/Observability/Runtime |
| [0233](adr/0233-non-destructive-provider-reconnect.md) | Non-destructive provider reconnect: apply stored client provider only when the daemon is unconfigured or the provider identity matches; a mismatch requires an explicit Settings save | Accepted (2026-11-23) | Client/Provider/Data safety |
| [0234](adr/0234-run-contract-and-anytime-execution.md) | Run Contract + anytime execution: multi-resource governor (money/time/attention/risk/context/capacity/quality/progress), profiles, completion reserve, evidence-driven stopping, partial delivery, R3a allocation preview + one-shot auto rescue, R3b opt-in runtime envelope reallocation + explicit validated envelope persistence + opt-in pre-run auto-persist + opt-in cross-department sources, R4a trade-off/quality preview, no hidden routing or gate bypass | Accepted (2026-11-24, R3a/R3b/R4a 2026-11-25); automatic reallocation with reservation semantics/daily attention schedule open | Runtime/Resource Governance/Quality |
| [0235](adr/0235-custos-observe-only-foundation.md) | CUSTOS observe-only foundation: separate `vp-custos` crate, `custosd` + `custos`, 0600 Unix socket, read-only SQLite probes, pinned draft charter, capacity/score/ring modules, launchd installer/watchdog, local diagnostic bundles, normal SwiftUI window with ASCII wordmark only, no mutation/agent surface | Accepted (2026-11-26); real ring install/verification, notices, signed vault, and L2–L4 actions open | Guardian/Security/Observability |
| [0236](adr/0236-operator-owned-turn-budget.md) | Per-run turn ceiling is operator-owned (`Option<u32>`, default none); explicit env/CLI/Auto policy only, with budgets/no-progress/approvals/cancel as normal bounds | Accepted (2026-11-27) | Runtime/Budget/Reliability |
| [0237](adr/0237-task-aware-completion-reserve.md) | Completion reserve protects only unstarted critical-path work: running tasks finish, pending p90 drives the reserve, missing estimates fall back to proportional | Accepted (2026-11-27) | Runtime/Budget/Resource Governance |
| [0238](adr/0238-scratch-shell-aliases.md) | Bounded resolution of simple scratch/worktree shell aliases before permission/contract analysis; unknown variables and traversal stay conservative | Accepted (2026-11-27) | Security/Shell/Tooling |
| [0239](adr/0239-heredoc-aware-shell-analysis.md) | Heredoc bodies are data (quoted delimiters never expand); `$()`/backtick substitutions are skipped as a unit and assessed recursively, keeping the outer command name analyzable | Accepted (2026-11-28) | Security/Shell/Tooling |
| [0240](adr/0240-copy-source-shell-scope.md) | `cp`/`install`/`ln` write only their destination; earlier arguments are read-only sources, while `mv` keeps the conservative all-args rule | Accepted (2026-11-28) | Security/Shell/Tooling |
| [0241](adr/0241-find-root-shell-scope.md) | `find` roots are traversal scopes, not writes; `-exec` is assessed through the existing shell analyzer and `-delete` is a sandbox-confined write, while outside roots still escalate | Accepted (2026-11-28) | Security/Shell/Tooling |
| [0242](adr/0242-redirection-token-shell-analysis.md) | Shell redirection operators/targets are removed from contract argument checks; the separate redirect audit still enforces scope | Accepted (2026-11-28) | Security/Shell/Tooling |
| [0243](adr/0243-function-call-parentheses-shell.md) | Parentheses split shell segments only at a real boundary; function-call syntax in interpreter `-c` code is not misread as a command | Accepted (2026-11-28) | Security/Shell/Tooling |
| [0244](adr/0244-supervisor-delegated-approvals.md) | Routine non-asset approvals are reviewed by the nearest supervisor agent; hardware/account/host/destructive requests stay with the operator; reviewer is one bounded provider call with a decision tool and audit events | Accepted (2026-11-28) | Runtime/Approvals/Security |
| [0245](adr/0245-dead-process-lease-recovery.md) | Startup recovery releases unexpired session leases owned by a dead PID of the same daemon identity; live/foreign leases are preserved | Accepted (2026-11-28) | Runtime/Recovery/Leases |
| [0246](adr/0246-contract-cd-scope.md) | Contract shell analysis follows `cd`/`pushd`; scratch/TMPDIR sentinels allow relative sandbox writes, worktree subdirectories resolve to real scope, and absolute/`..` paths stay conservative | Accepted (2026-11-28) | Security/Shell/Contracts |
| [0247](adr/0247-custos-v2-local-guardian.md) | CUSTOS splits into Observer (default read-only) and Advanced (one admin install, local-only Tier C: root monitor/executor, 3 role users/2-of-3, L2–L4, root audit/vault); no Apple fee, no LLM, no network dependency; deterministic diagnosis + hard gate for unattended/high-value work | Accepted (2026-11-29) | CUSTOS/Guardian/Operations |
| [0248](adr/0248-custos-l2b-stale-claim-and-projection-repair.md) | CUSTOS L2b adds `RPR-02` exact stale plan-task claim release and `RPR-04` covered replay/repair for a quiescent session; both use scoped targets, install-key attestations, idempotency receipts, and the existing replay/repair path | Accepted (2026-11-30) | CUSTOS/Recovery/Operations |
| [0249](adr/0249-custos-l2c-scratch-and-process-restart.md) | CUSTOS L2c adds `RPR-06` bounded daemon-owned session scratch cleanup behind a maintenance session lease, and `RPR-07` policy-gated supervised-process restart that preserves the attempt counter and never overrides `restart_on_boot` | Accepted (2026-12-01) | CUSTOS/Recovery/Operations |
| [0250](adr/0250-custos-l2d-run-reattach-and-task-retry.md) | CUSTOS L2d adds `RPR-03` interrupted top-level run reattach under `auto_resume` and `RPR-05` interrupted/transient plan-task requeue under the orchestration cap; both use existing resume/retry paths and preserve attempt budgets | Accepted (2026-12-01) | CUSTOS/Recovery/Operations |
| [0251](adr/0251-custos-l3b-process-stop-and-gui-lease.md) | CUSTOS L3b adds `CTN-03` verified supervised-process-group stop through the existing supervisor and `CTN-07` expired GUI-lease release; neither signals an arbitrary PID nor releases a live lease | Accepted (2026-12-01) | CUSTOS/Containment/Operations |
| [0252](adr/0252-custos-l3c-persistent-quarantine.md) | CUSTOS L3c adds persistent worktree/branch and merge-entry quarantine (`CTN-04`/`CTN-05`), enforced at enqueue/retry/integration with bounded list/clear RPC/CLI | Accepted (2026-12-01) | CUSTOS/Containment/Operations |
| [0253](adr/0253-custos-l3d-project-dispatch-freeze.md) | CUSTOS L3d adds `CTN-06` project dispatch freeze enforced by all admission gates, new prompt runs, and durable run resume, with explicit list/clear RPC/CLI | Accepted (2026-12-01) | CUSTOS/Containment/Operations |
| [0254](adr/0254-custos-rec-03-project-safe-mode.md) | CUSTOS `REC-03` adds project safe mode: no new dispatch, no merge, and only read-only tools; explicit health-check clear; daemon-wide safe mode remains open | Accepted (2026-12-02) | CUSTOS/Recovery/Operations |
| [0255](adr/0255-custos-daemon-wide-safe-mode.md) | CUSTOS adds daemon-scope `REC-03`: one global safe-mode row, guard/merge/tool enforcement, and a conservative RPC read-only allowlist with explicit list/clear recovery | Accepted (2026-12-03) | CUSTOS/Recovery/Operations |
| [0256](adr/0256-custos-rec-04-stop-all-sessions.md) | CUSTOS `REC-04` requests cooperative preemption/cancel for every locally live session through the existing run-control paths, with a daemon receipt and `sessions_stop_requested` postcondition | Accepted (2026-12-03) | CUSTOS/Recovery/Operations |
| [0257](adr/0257-custos-marker-signature-verification.md) | CUSTOS `CustosGuard` and `vp-custos` verify the Advanced marker's install-key Ed25519 signature against the sibling `keys/install.pub`; unsigned/wrong-key markers are Observer | Accepted (2026-12-04) | CUSTOS/Security |
| [0258](adr/0258-custos-daemon-quorum-verification.md) | CUSTOS action RPC carries the root-signed intent; the daemon independently verifies the 2-of-3 voting-role Ed25519 quorum against published role keys before the install-key attestation | Accepted (2026-12-04) | CUSTOS/Security |
| [0259](adr/0259-custos-root-vault-and-anchor.md) | CUSTOS Advanced writes a signed root-owned content-addressed baseline vault and a local signed generation anchor; verification detects drift but does not self-heal | Accepted (2026-12-04) | CUSTOS/Security |
| [0260](adr/0260-custos-explicit-vault-repair.md) | CUSTOS `custos-install vault-repair --yes` restores drifted/missing baseline files from a verified vault under bounded roots; no automatic self-heal or service restart | Accepted (2026-12-04) | CUSTOS/Recovery/Security |
| [0261](adr/0261-custos-role-key-rotation.md) | CUSTOS `custos-install rotate-role --yes` replaces one role key, republishes `public/keys`, and audits the rotation; old intents fail closed and the role daemon needs a restart | Accepted (2026-12-04) | CUSTOS/Security |
| [0262](adr/0262-custos-install-key-rotation.md) | CUSTOS `custos-install rotate-install-key --yes` replaces the install key, bumps the epoch, removes the stale marker, rewrites the vault/anchor, republishes keys, and audits; SELFTEST-01 must re-sign the marker | Accepted (2026-12-04) | CUSTOS/Security |
| [0263](adr/0263-custos-post-repair-service-restart.md) | CUSTOS `vault-repair --restart-services` removes/reloads only the fixed CUSTOS services affected by repaired baseline files; no arbitrary PID/path or automatic self-heal | Accepted (2026-12-04) | CUSTOS/Recovery/Operations |
| [0264](adr/0264-custos-opt-in-auto-vault-repair.md) | CUSTOS root monitor can opt into automatic verified vault repair and fixed-service restart via a root-owned policy file, guarded by a shared install lock and audited | Accepted (2026-12-04) | CUSTOS/Recovery/Operations |
| [0265](adr/0265-custos-receipt-inspection-and-retention.md) | CUSTOS adds bounded receipt listing plus explicit retention pruning (dry-run/keep-latest/confirm); receipts remain non-event-backed operational state | Accepted (2026-12-04) | CUSTOS/Operations |
| [0266](adr/0266-custos-self-04-peer-service-restart.md) | CUSTOS `SELF-04` restarts one fixed CUSTOS peer service locally through the root executor; the executor itself is not a target | Accepted (2026-12-04) | CUSTOS/Recovery |
| [0267](adr/0267-custos-opt-in-peer-auto-restart.md) | CUSTOS root monitor can opt into restarting stale CUSTOS peer roles from fixed heartbeat checks and fixed launchctl labels, with in-memory cooldown and audit | Accepted (2026-12-04) | CUSTOS/Recovery |
| [0268](adr/0268-custos-key-history-grace-and-revocation.md) | CUSTOS publishes a signed key history; daemon/root accept only active or bounded in-grace retired keys, explicit revocation is local, and a missing history keeps the legacy fallback | Accepted (2026-12-04) | CUSTOS/Security |
| [0269](adr/0269-custos-receipt-evidence-mirror.md) | CUSTOS adds a hash-chained receipt evidence mirror, retention tombstones, startup reconciliation, `db-rebuild` replay, backup inclusion, and status/verify/reconcile surfaces; SQLite remains authoritative | Accepted (2026-12-04) | CUSTOS/Operations |
| [0270](adr/0270-session-repro-manifest.md) | `session.repro` and an optional bundle field expose a bounded read-only inputs manifest (runtime/policy/prompt/tool hashes, plan compatibility, model/pricing presence, budgets, counts); it is not replay or approval authority and never includes prompts, goals, paths, or raw prices | Accepted (2026-12-06) | Runtime/Protocol |
| [0271](adr/0271-read-only-adaptation-ledgers.md) | `session.insight` and `session.recipes` expose advisory-only deliberation/team health and repeated tool-sequence candidates; they append no events, register no tools, and do not prove causal ROI or authorize team/tool changes | Accepted (2026-12-06) | Runtime/Observability |
| [0272](adr/0272-deliberation-round-receipts.md) | Each roundtable round emits a hash-only receipt (proposal-set hash, changed flag, plan revision, per-round Manager usage); `session.insight` exposes per-round cost/change proxies, not causal adoption or quality | Accepted (2026-12-06) | Runtime/Observability |
| [0273](adr/0273-source-freshness-audit.md) | `source.freshness` reports local source age/class/stale and missing URI/hash from `updated_at` and labels; it does not fetch, re-hash, verify claims, or mutate sources | Accepted (2026-12-06) | Sources/Observability |
| [0274](adr/0274-explicit-project-claim-ledger.md) | A project-scoped explicit claim ledger (`claim.create/list/verify/supersede/archive`) records source-backed statements with dates/confidence/status and an audit table; it does not auto-extract, fetch, span-verify, or authorize work | Accepted (2026-12-06) | Claims/Observability |
| [0275](adr/0275-deterministic-adaptation-proposals.md) | `session.insight` adds fixed-rule advisory proposals (repeated rounds, missing plan decision, spend share, Verifier rejections, conflicts, blocked tasks, no merge evidence); every proposal is non-automatic and operator-approval-required | Accepted (2026-12-07) | Runtime/Observability |
| [0276](adr/0276-deterministic-claim-quote-check.md) | `claim.check` pages local source chunks and reports exact per-chunk quote presence with bounded scan/truncation; it does not fetch, re-hash, judge support, or modify the claim | Accepted (2026-12-07) | Claims/Observability |
| [0277](adr/0277-claim-conflict-audit.md) | `claim.conflicts` groups open claims by operator key into duplicate/competing groups with bounded evidence; it does not decide truth, resolve, verify, supersede, or mutate claims | Accepted (2026-12-07) | Claims/Observability |
| [0278](adr/0278-recipe-promotion-preview.md) | `agent.recipe_preview` validates 2–8 candidate tool names against the built-in registry, blocks unknown/control tools, and returns the six promotion gates; nothing is registered or executed | Accepted (2026-12-07) | Tooling/Safety |
| [0279](adr/0279-agent-focus-nudge.md) | Long Leader/Manager/Worker/Labour runs get a bounded tail `[focus]` reminder every N turns with objective/task/scope/acceptance, a session-level evidence snapshot, and an evidence rule; it adds no tool, provider call, or authority | Accepted (2026-12-08, revised 2026-12-10) | Runtime/Observability |
| [0280](adr/0280-leader-timer-tool.md) | Leader-only `timer` tool creates, lists, and cancels bounded deferred continuations (30s–7d, 8 active, label dedup, optional 1–100 recurring runs) instead of sleeping; delivery waits for idle and creates no plan task, budget, or authority | Accepted (2026-12-09, revised 2026-12-10) | Runtime/Tooling |
| [0281](adr/0281-review-packet-and-harness-profile.md) | Read-only `session.review` evidence packet and CLI plus measurement-only `HarnessProfile` in `vp-bench`; neither is an approval/merge/shipping authority and neither changes runtime behavior | Accepted (2026-12-09) | Review/Benchmark |
| [0282](adr/0282-project-consent-and-shell-trust.md) | `ProjectRunPolicy.experimental_tools` (default off) gates `computer`/`run_script` by explicit project consent; `project.add` records hardened-or-standard shell trust and defaults to hardened | Accepted (2026-12-10) | Security/Tooling |
| [0283](adr/0283-duplicate-persistence-redaction.md) | Journal result/error and effect note/external-id duplicate copies are redacted at persistence; A-class execution inputs, artifact/source bytes, and workspaces are explicitly not redacted, so SEC-PERSIST remains open | Accepted (2026-12-10) | Security/Persistence |
| [0284](adr/0284-execution-input-acknowledgement.md) | `session.secret_exposure` is a read-only pattern-only audit and `ProjectRunPolicy.acknowledge_execution_inputs` records the project decision; SEC-PERSIST closes for V1 scope with explicit non-goals, not a claim that secrets cannot persist | Accepted (2026-12-10) | Security/Persistence |
| [0285](adr/0285-in-run-plan-revision.md) | Leader-only `revise_team_plan` appends 1–5 bounded tasks to a running plan without rewriting active/completed tasks; HostState approval, normal scheduler/Verifier/Integrator gates, Leader target 53 | Accepted (2026-12-12) | Orchestration/Tooling |
| [0286](adr/0286-guided-effect-recovery-and-blob-cap.md) | Read-only effect guidance, Leader-only HostState `effect_reconcile` recording an explicit decision without retry, and a configurable 1–100000 blob-verification cap with a partial/anchor drill | Accepted (2026-12-12) | Effects/Backup |
| [0287](adr/0287-capability-first-text-bounds.md) | Authoritative text uses a 1M-char/8 MiB pathological guard; below it the full verdict, plan, memory, mailbox, delegation, prompt, delivery, and evidence text is preserved without silent truncation | Accepted (2026-12-12) | Reliability/Output |
| [0288](adr/0288-custos-presence-privacy-guard.md) | CUSTOS Presence locks the physical display on any unknown face after ~1s, keeps apps running, stores no raw/long-term images, forbids face unlock, and lets the Agent continue only in window-scoped mode behind the lock | Accepted (2026-12-15) | CUSTOS/Presence |
| [0289](adr/0289-recovery-effect-budget-pause.md) | An effect-blocked session under money/token/time pressure pauses at the turn boundary (`recovery_blocked_effect_unknown`) instead of burning to the hard cap; healthy budgets may still reconcile | Accepted (2026-12-16) | Runtime/Budget |
| [0290](adr/0290-custos-rec-01-daemon-restart.md) | CUSTOS `REC-01` restarts the daemon through a root-local `launchctl asuser kickstart` of `com.verlinpark.daemon` with a `daemon_restart_requested` receipt; L4 `REC-02` verified restore remains unimplemented and VM-gated | Accepted (2026-12-16) | CUSTOS/Recovery/Operations |
| [0291](adr/0291-custos-rec-02-verified-restore.md) | CUSTOS `REC-02` performs a root-local, 2-of-3 verified v1-ZIP restore into a fresh sibling dir, preserves the corrupt original, `chown`s to the daemon owner, and atomically swaps before restart; v2 repository/anchor wiring remains open | Accepted (2026-12-16) | CUSTOS/Recovery/Operations |
| [0292](adr/0292-unattended-supervisor-approvals.md) | Unattended External-risk requests go to one bounded supervisor review and never block on a human; HostState/Destructive/asset-risk/escalate deny immediately; asset-risk is fail-closed operator-owned; experimental-tool consent is enforced at execution | Accepted (2026-12-16) | Approvals/Security |
| [0293](adr/0293-shell-parallel-background.md) | `shell` accepts `background:true` (durable ProcessSupervisor child) and `parallel:true` (run-loop coordination); shell timeout/cancel and process supervision lifecycle/IO/cap bugs fixed, network tools enforce `network_allowed` | Accepted (2026-12-16) | Tooling/Process |
| [0294](adr/0294-merge-worktree-hardening.md) | Parallel workspace claims fall back to isolated worktrees; local Git is hook-disabled/sanitized; merge/rollback are lease+HEAD fenced; queue rows settle; write-scope checks committed diffs; Verifier approval is persisted and enforced; CUSTOS containment covers land | Accepted (2026-12-16) | Merge/Verifier/Worktrees |
| [0295](adr/0295-custos-root-action-hardening.md) | CUSTOS REC-01/REC-02 signed intents bind all restore parameters, local actions use pre-effect one-shot receipts/audit, restore failures roll back, daemon apply reserves receipts atomically, presence/rotation/helper discovery fail closed | Accepted (2026-12-16) | CUSTOS/Security |
| [0296](adr/0296-persistence-replay-hardening.md) | Repair/rebuild preserve identity/workspace bindings and artifact history; memory erasure rewrites the manifest with a durable erasure ledger; prune/mirror recovery is atomic and allows validated seq gaps; malformed events fail closed; crash recovery verifies the merge HEAD | Accepted (2026-12-16) | Persistence/Recovery |
| [0297](adr/0297-provider-remote-bounds-hardening.md) | Provider redirects are disabled and secrets redacted in JSON/headers/query; MCP/ACP/remote/archive/embedding reads and process outputs are bounded; stdio env uses `${ENV_VAR}` indirection; cleartext non-loopback MCP HTTP is rejected; tar.gz has a decompressed-byte budget | Accepted (2026-12-16) | Providers/Remote/Security |
| [0298](adr/0298-budget-accounting-hardening.md) | Effects-blocked pause is gated on `!unlimited`; persisted spend reconciles into the session budget; fixed pressure uses effective caps; rescue grant consumption is rechecked; scope cost reservations include cache prices; fixed hard caps are enforced and top-up never decreases | Accepted (2026-12-16) | Runtime/Budget |
| [0299](adr/0299-swift-presence-hardening.md) | Presence fails closed on camera stall/state-write failure and requires single-face enrollment; session-scoped events/transcript and reconnect/terminal races fixed; approval details are not persisted/notified raw; computer helper enforces target binding | Accepted (2026-12-16) | macOS Client/Presence |
| [0300](adr/0300-runtime-context-loop-hardening.md) | Child `conversation_ids` aligns with every append; only Leader compactions write session boundaries; cancel wait helpers are wake-loss free; Auto pause/resume is serialized; run-loop parallel batch supports `shell parallel:true` with full validation/effect/journal gates; compaction/cache usage and budgets settle | Accepted (2026-12-17) | Runtime/Context |
| [0301](adr/0301-store-backup-search-hardening.md) | Store schema v2 with a migration ledger, transactional convergence, private DB/mirror permissions; backup verify separates integrity/authenticity; v1 restore preserves the anchor and enforces archive caps; import is compensated; manifest snapshots and Unicode/merged search are hardened | Accepted (2026-12-19) | Persistence/Backup/Search |
| [0302](adr/0302-merge-queue-sweeps-delegate-scope.md) | Daemon sweeps stale merge-queue rows, verification checkouts, and remote integration orphans; single `delegate` holds the workspace lock through finish; coding plan tasks require an explicit write scope; remote integration Git is bounded | Accepted (2026-12-19) | Merge/Worktrees/Operations |
| [0303](adr/0303-budget-governor-leftovers.md) | Fixed-session run-clock time reaches governor/allocation/trade-off views; rescue rejects fixed looping work and revalidates under lock; effects pressure precedes readiness; decision dedup is locked; cost/time p90 and dead override probes are aligned/removed | Accepted (2026-12-19) | Runtime/Budget |
| [0304](adr/0304-runtime-tools-leftovers.md) | GUI helper waits are preemptible; browser snapshots revalidate generations under the lock; `run_script` observes pause/cancel and completes outer bookkeeping; effect context fails closed; instruction core is content-versioned; checkpoint ownership/bounds/order are validated | Accepted (2026-12-19) | Runtime/Tooling/Context |
| [0305](adr/0305-custos-security-leftovers.md) | CUSTOS diagnostics are rate-limited, root discovery/data ownership is checked, rotation rollback retains journals, hardened shell defaults apply in `Engine::add_project`, mirror failures surface, audit files use no-follow/inode checks, and test-only guard overrides are restricted | Accepted (2026-12-19) | CUSTOS/Security |
| [0306](adr/0306-release-gates-quality-governance.md) | Release tags require the full preflight quality gate and DMG verification; CI covers helper SwiftFormat, backup drill, harnesses, and Package.resolved; Browser helper has a test target; hardened runtime is enabled; workspace-wide module governance with a burn-down allowlist replaces partial scans | Accepted (2026-12-19) | Release/Quality |
| [0307](adr/0307-approval-broker-leftovers.md) | Supervisor review reserves/settles USD and records partial usage; strict JSON reply parsing; live/acyclic lineage selection (including legacy literal leader root); actor-attributed resolution; imported approvals read-only; timeout-race winner; manifest grant/template/audit validation; duplicate replay no longer masks denial | Accepted (2026-12-20) | Approvals/Security |
| [0308](adr/0308-store-replay-leftovers.md) | Merge-start writes `merge_queue.updated` in the same transaction; replay preserves legacy rollback targets; repair preserves legacy projection-only rows; SQLite synchronous mode is explicit (`VERLINPARK_SQLITE_SYNCHRONOUS`, default NORMAL, FULL opt-in, invalid fails closed) | Accepted (2026-12-20) | Persistence/Recovery |
| [0309](adr/0309-provider-remote-context-leftovers.md) | ACP notification/transport queues are bounded; ambiguous connect/timeout provider retries default off with explicit opt-in; MCP task metadata/expiry validation tightened; tool-output paging and per-turn shaping are bounded; web_search cache key and response bounds hardened | Accepted (2026-12-20) | Providers/Remote/Context |
| [0310](adr/0310-runtime-process-leftovers.md) | Effective 4,096 output cap is consistent across request/context/reservation; empty tool-call IDs normalize identically before journal repair; kernel file-size limit bounds process output; stop intent is persisted with nonce/command-hash fencing and reconcile only reports stopped when termination is observed | Accepted (2026-12-20) | Runtime/Process |
| [0311](adr/0311-custos-tools-leftovers.md) | Legacy projects default to hardened shell policy; read-jail/toolchain allowlists tightened; `fetch_url` output strips query/fragment; replayed CUSTOS action receipts require applied status and successful postcondition | Accepted (2026-12-20) | CUSTOS/Tools/Security |
| [0312](adr/0312-swift-leftovers-concurrency.md) | Swift client uses targeted strict concurrency; daemon launch uses explicit env allowlist and closes log handles; polling/overlap/input-shield/dashboard/onboarding/Presence-off/timeout handling hardened with regression test | Accepted (2026-12-20) | macOS Client |
| [0313](adr/0313-store-projection-leftovers.md) | Repair preserves legacy projection-only rows for questions, progress, plan tasks, steering, continuations, recoveries, artifacts, test cache, coordination/orchestration/scaling projections when their event families are absent; event-backed families still rebuild (including corrected orchestration decision/recovery kind predicates) | Accepted (2026-12-20) | Persistence/Recovery |
| [0314](adr/0314-approval-parallel-audit.md) | Parallel read-only approval evaluation emits the same `permission.allowed` audit as sequential dispatch for External+ risks and keeps the fail-closed second-pass policy check; supervisor lineage/strict parser tests expanded | Accepted (2026-12-20) | Approvals/Audit |
| [0315](adr/0315-merge-verifier-leftovers.md) | Integration commands carry session/agent/task attribution and the process supervisor, use a bounded 900s timeout shortened by an active preemption deadline; ambiguous remote bundle heads fail closed; Verifier isolation limits documented | Accepted (2026-12-20) | Merge/Verifier |
| [0316](adr/0316-provider-remote-context-leftovers2.md) | Media helper discovery rejects symlinks; Office extraction is bounded by a 30s timeout; remote operation ledger rejects duplicate completion overwrite; remaining parser/transport limits documented | Accepted (2026-12-20) | Providers/Remote/Tooling |
| [0317](adr/0317-custos-root-leftovers.md) | Launchctl postconditions fail closed on empty output and verify identity/PID; root daemon receipts match action/intent/target/session; discovery parent symlink and LaunchAgent plist checks hardened; Presence additive health fields fail closed; signed challenge-response remains open | Accepted (2026-12-20) | CUSTOS/Security |
| [0318](adr/0318-swift-appmodel-browser-generation.md) | Browser helper receives/validates `snapshot_generation` authoritatively (Rust wiring + helper tests); `AppModel.swift` reduced via CUSTOS policy/receipt extensions; Presence missing model is UNAVAILABLE/fail-closed with accessibility labels | Accepted (2026-12-20) | macOS Client/Browser |
| [0319](adr/0319-store-manifest-mappers.md) | Malformed program/milestone JSON and unknown statuses fail row conversion; bundle templates reject empty names/versions/departments; import rehydrate requires a usable base commit; manifest refresh covers project config and source collection/label mutators | Accepted (2026-12-21) | Persistence/Manifest |
| [0320](adr/0320-approval-review-accounting-tests.md) | Approval tests cover supervisor lineage ambiguity/cross-session cases, strict parser edge cases, and concurrent operator-vs-timeout resolution with a single winning event | Accepted (2026-12-21) | Approvals/Tests |
| [0321](adr/0321-provider-context-leftovers3.md) | ACP prompt and probe share protocol-version validation (probe fails closed); remote ledger malformed completion stays InProgress; remaining context/transport items documented | Accepted (2026-12-21) | Providers/Remote |
| [0322](adr/0322-verifier-isolation-sandbox.md) | Verifier shell/run_project_task contexts deny network/source reads/remote/process supervision/test-cache reuse/Git branch writes; verification clones use `--no-hardlinks --dissociate`; integration command polls persisted cancellation and triggers preemption/rollback | Accepted (2026-12-21) | Verifier/Runtime |
| [0323](adr/0323-custos-challenge-response.md) | Root launchctl verifies plist/program/owner identity; audit rejects torn tails/missing log with anchor; LaunchAgent plist/head checks no-follow; CUSTOS socket uses exclusive lock and stale-socket probe; daemon-signed response/challenge-response remains open | Accepted (2026-12-21) | CUSTOS/Security |
| [0324](adr/0324-swift-appmodel-localization.md) | `AppModel.swift` reduced via TerminalConsole/Events/Notices extensions; CUSTOS/Dashboard/Manage Dash/Presence localized strings and accessibility labels/values; localization resource tests added | Accepted (2026-12-21) | macOS Client/Localization |
| [0325](adr/0325-core-monolith-splits.md) | Split `tool_bundle`, `team_template`, `run_journal`, `prompt_cache`, `contract`, and `forge` into thin parents + cohesive child modules (all generated files <3,000 lines) and removed them from the workspace governance allowlist | Accepted (2026-12-21) | Code Quality/Governance |
| [0326](adr/0326-store-mappers-validation.md) | Store mappers fail closed with field/column context (intake/source/skill/template/scheduler/scaling/message/artifact/memory); imported template metadata/hash checks; remaining manifest durability tradeoff documented | Accepted (2026-12-22) | Persistence/Store |
| [0327](adr/0327-provider-context-leftovers4.md) | Compaction/warm cache-epoch before/after/changed computed from validated epoch; token estimation includes framing overhead; checkpoint char bounds use chars; remote ledger persists in-flight intents across restart | Accepted (2026-12-22) | Providers/Context/Remote |
| [0328](adr/0328-approval-review-accounting-e2e.md) | Supervisor review accounting tests cover reported partial usage + provider error, timeout estimated usage, USD cap preflight, and pending-approval fallback | Accepted (2026-12-22) | Approvals/Accounting |
| [0329](adr/0329-custos-signed-challenge.md) | Ed25519 daemon challenge + root response receipt binding (hash/action/target/intent/receipt/expiry/replay) implemented in root helpers; live RPC envelope remains a documented vp-protocol follow-up; launchd/plist/diagnostics hardening | Accepted (2026-12-22) | CUSTOS/Security |
| [0330](adr/0330-approvals-runtime-regression-fixes.md) | Regression fixes: parallel shell restricted to read-only allowlist; supervisor denial fail-closed; newest bounded event window; expired template rebuild allowed; parallel approval evaluation blocking | Accepted (2026-12-22) | Approvals/Runtime |
| [0331](adr/0331-store-backup-regression-fixes.md) | Regression fixes: v1 restore stages anchor before swap; synchronous validated before PRAGMAs; import resolves base_commit and verifies branches; complete source manifest mutators; replay snapshot RAII cleanup; progress JSON fail-closed | Accepted (2026-12-22) | Store/Backup |
| [0332](adr/0332-merge-process-regression-fixes.md) | Regression fixes: merge queue status attempt/prior-status CAS fence; marker-only stop recovery records unknown; ADR corrected for foreground integration shell runner | Accepted (2026-12-22) | Merge/Process |
| [0333](adr/0333-custos-swift-regression-fixes.md) | Regression fixes: root failure settlement surfaces receipt/audit failures; Presence publishes model_available/enrolled and refuses unenrolled activation; session/device-scoped notifications + interruption-ended; model teardown | Accepted (2026-12-22) | CUSTOS/Swift |
| [0334](adr/0334-provider-context-regression-fixes.md) | Regression fixes: OpenAI cumulative tool-arg snapshots replace partials; MCP SSE bounded data-line count/separators; manual compaction resolves real epoch; tests | Accepted (2026-12-22) | Providers/Context |
| [0335](adr/0335-remote-import-drainer-fences.md) | Durable expiring remote-import ownership records protect artifacts during import/enqueue; atomic durable merge-drain claims fence retry preparation; schema v3 migration | Accepted (2026-12-22) | Merge/Store/Operations |
| [0336](adr/0336-cache-reservation-acp-queue.md) | Scope cost reservations split uncached/cache-read/cache-write forecasts with conservative fallback; bounded 256-message ACP SDK handoff queue fails connection on overflow; tests | Accepted (2026-12-22) | Budget/ACP |
| [0337](adr/0337-remote-import-drainer-tests-schema-lock.md) | Serialize in-process Store open/migration (30s busy timeout) with concurrent-open stress test; remote-import ownership acquisition/replacement and merge-drain concurrent claim/release regression tests | Accepted (2026-12-26) | Store/Operations/Tests |
| [0338](adr/0338-parallel-authorization-parity-cancel-join.md) | Parallel admission applies Verifier/experimental/CUSTOS/contract-mutation checks (read-only shell remains parallel; mutating shell sequential); cancellation joins tasks before cleanup | Accepted (2026-12-26) | Runtime/Tooling |
| [0340](adr/0340-store-mappers-templates-backup.md) | Additional critical stored-JSON mappers fail closed; bundle import template/event/project checks and event caps; manifest refresh includes claim mutations | Accepted (2026-12-26) | Persistence/Store |
| [0341](adr/0341-provider-remote-media-leftovers5.md) | Remote ledger persists completion before releasing in-flight; ACP accepted-response body draining bounded; in-process PDF/Office parser concurrency capped at two per family | Accepted (2026-12-26) | Providers/Remote/Tooling |
| [0343](adr/0343-more-core-monolith-splits.md) | Split `process_supervisor`, `computer`, and `tooling/lsp` into thin parents + governed child modules; removed three allowlist entries | Accepted (2026-12-26) | Code Quality/Governance |
| [0344](adr/0344-custos-daemon-challenge-rpc.md) | CUSTOS daemon generates/loads 0600 Ed25519 challenge key and publishes pubkey; root `custos-install enroll-daemon-key` enrollment/replace; protocol optional challenge/challenge_response fields; live two-step action RPC integration remains documented follow-up | Accepted (2026-12-28) | CUSTOS/Security |
| [0345](adr/0345-swift-appmodel-localization-round2.md) | AppModel reduced to ~11.9k lines via Approvals/Workspace/Claims extensions; CUSTOS receipt/policy strings localized EN/ZH; accessibility labels + resource lookup tests | Accepted (2026-12-28) | macOS Client/Localization |
| [0346](adr/0346-more-core-store-monolith-splits.md) | Split `agent.rs`, `diagnosis.rs`, `tooling/code.rs`, and `store.rs` into thin parents + child modules (all <3,000 lines) and removed governance allowlist entries | Accepted (2026-12-28) | Code Quality/Governance |
| [0347](adr/0347-provider-remote-context-leftovers6.md) | Structured `ContentFiltered`/`Refused`/`UnknownCompletion` provider errors (non-retryable); MCP ack bounded body reader + diagnostics; remaining lifecycle/transport/context items documented | Accepted (2026-12-28) | Providers/Remote |
| [0348](adr/0348-store-search-backup-edges.md) | Deterministic search ordering/empty-query/FTS+LIKE merge; mirror error marker semantics/atomic writes and rebuild rejection; imported approval/merge rollback/project removal/manifest refresh edge hardening | Accepted (2026-12-28) | Store/Search/Backup |

---

## 待定决策

以下问题在 M0 前需要确认，或先采用默认值：

| 问题 | 默认/倾向 | 何时决定 |
|---|---|---|
| Aviiya / NovaBAIC 桥接协议 | 不在 VerlinPark 实现 Aviiya；等 NovaBAIC 协议 | NovaBAIC 稳定后 |
| 四层扩编默认值 | 已定：1 Leader / 4 Managers / 6 Workers / 12 Labour；runtime caps 5 / 10 / 40；plan Worker 扩编已 opt-in/budget-gated，Manager/Labour 全面扩编与缩编仍未实现 | 已定（ADR-0026/0084） |
| 最低 macOS | 15+，Apple Silicon only | M0 |
| UI 语言 | 运行时 English / 简体中文切换，默认跟随系统 | 已定（ADR-0117） |
| Hero demo 仓库 | 自建 `fixtures/tiny-webapp` | M1 前 |
| Apple Developer 账号/公证 | 有则 v0.1 公证；没有则 ad-hoc | M4 |
| CLI 范围 | `run/status/attach/diff/logs` | M3 |
| 遥测 | 默认关闭，永不默认开启 | M0 |
| 插件许可边界 | 独立进程/IPC；v0.3 前定 | v0.3 |
| 官网/docs site | 本仓库 docs 先够用 | v0.2 |
| 自动更新 | Sparkle，v0.2 | v0.2 |

---

## 如何新增 ADR

1. 复制 [docs/adr/0000-template.md](adr/0000-template.md) 或任一现有 ADR。
2. 编号递增；文件名 `NNNN-short-title.md`。
3. 包含：状态、日期、背景、决策、理由、后果、备选。
4. 更新本文件总览。
5. 如果推翻旧决策，写 `Supersedes ADR-XXXX`，旧 ADR 状态改为 `Superseded`。

---

## 决策原则

- 优先可逆决策；不可逆决策要更慢、更多证据。
- 优先确定性代码，而不是 LLM 自由发挥。
- 优先本地/隐私，而不是云便利。
- 优先用户显式控制，而不是自动魔法。
- 优先开放协议，而不是私有耦合。
- 任何新功能都要问：它是否服务于“多 Agent 团队 + 玻璃盒 + 可合并”？
