# 主流编码 Agent 的系统提示词调研

日期：2026-11-30  
范围：OpenCode V2、OpenAI Codex CLI、Claude Code、Gemini CLI、Cline、Aider、Cursor、Windsurf/Devin Desktop。  
方法：公开源码 + 官方文档；专有产品不引用泄露提示词。所有开源快照记录 commit；详细证据见 `docs/research/agent-prompts/`。

## 0. 先回答：为什么我会“没被要求也保持诚实”

不是某一句“要诚实”的系统提示词单独造成的，至少有三层：

1. **模型训练/对齐**：承认不确定性、不伪造工具结果、不把猜测说成事实，是基础行为倾向。
2. **Harness 常驻提示词**：本轮会话开头就是 OpenCode V2 的 16 行 baseline `system.txt`（“You are an AI agent running in OpenCode, a coding agent harness…”），再叠加 Code Mode、skills、工具契约和输出规则。
3. **仓库级指令**：本仓库 `AGENTS.md` 明确写了 “open items must not be described as solved”“Do not pretend these are solved”，以及测试、ADR、安全、文档等约定。这部分是项目注入的，不是模型固有知识。

所以更准确的说法是：**训练提供倾向，harness 提供通用行为边界，仓库指令提供项目事实与验收标准**。这也是主流产品的共同做法——诚实/验证通常不是孤立条款，而是和“必须运行测试”“证据优先”“评审者不能相信执行者的自述”绑定。

## 1. 快照

| 产品 | 证据 | 版本/commit | 许可 |
|---|---|---|---|
| OpenCode V2 | 源码 | `45b0c952cf3b8baf857b250f5a620f247b5ac05c` | MIT |
| OpenAI Codex CLI | 源码 | `4999d8167b3c3c3204e3fd2c32779740952c5e9c` | Apache-2.0 |
| Claude Code | 官方文档（提示词不公开） | 文档检索 2026-11-30 | 专有 |
| Gemini CLI | 源码 | `60f8082b14ffa7f10b608270232f3f57b5abbec8` | Apache-2.0 |
| Cline | 源码（当前 4.1.28） | `d92f9393acec3f7f6d8b2bdf59f2c7e1d23ccb87` | Apache-2.0 |
| Aider | 源码（0.86.3.dev） | `5dc9490bb35f9729ef2c95d00a19ccd30c26339c` | Apache-2.0 |
| Cursor | 官方文档（提示词不公开） | 文档检索 2026-11-30 | 专有 |
| Windsurf / Devin Desktop | 官方文档（提示词不公开） | 文档检索 2026-11-30 | 专有 |

## 2. 各产品怎么写

### OpenCode V2：小 baseline + 模型 overlay + 可增量指令源

- 16 行 `packages/core/src/session/runner/prompt/system.txt` 是 baseline；`system-prompt.ts` 按是否存在 shell/write/edit 工具注入工具指引。
- `plugin/optimize.ts` 按模型 id 选择 `gpt.txt`、`gpt-6.2.txt`、`gpt-astra.txt`、`trinity.txt`，Claude/Meta 是 append。**没有 DeepSeek 专用文件；按源码推断，DeepSeek 落到 baseline。**
- `session/context.ts` 把指令源按“跨会话共享程度从高到低”排序：code-mode、MCP、references、skills、machines、AGENTS.md 发现、日期/环境、cwd、agent 指令。目标是让稳定前缀可缓存。
- `instruction-state.ts` 内容寻址保存 baseline，变化以 delta/update 事件追加，而不是每轮重写 head。
- 诚实/验证不是 baseline 的独立条款：`goal/judge.txt` 明确“assistant 声称完成不算证据”，`review.txt` 要求 “Be certain”，Muse overlay 有更强的 evidence-before-synthesis。

### OpenAI Codex CLI：模型 catalog 里的 base prompt + world-state 快照/差分

- 当前运行时 base prompt 主要来自 `codex-rs/models-manager/models.json` 的 `model_messages.instructions_template`，不是仓库里那些 `gpt_*_prompt.md`（当前代码未引用它们）。
- `session/world_state.rs` 把 AGENTS.md、permissions、environment、collaboration mode、multi-agent、tools 等拆成命名 section；`context/world_state/mod.rs` 为每个 section 保存 snapshot，只渲染变化部分。
- AGENTS.md 规则写得很具体：目录树作用域、嵌套文件优先、直接 system/developer/user 指令高于 AGENTS.md。
- 沙箱/审批非常“提示词可见”：动态 permissions fragment 会写明 sandbox mode、network、approval policy、writable roots、denied reads，以及如何用 `sandbox_permissions`/`justification`/`prefix_rule` 申请升级。
- review 是独立子代理，有 rubric 和 JSON schema；compaction 是独立模板。

### Claude Code：专有 preset + CLAUDE.md 作为 user message

- 官方文档确认有 `claude_code` preset（身份、工具指引、安全/权限指令、编码指令），但正文不公开。
- `CLAUDE.md` **不是**系统提示词的一部分，而是系统提示词之后的 user message，并由 system-reminder 提示“覆盖默认行为”；官方明确说它是 context，不是强制配置。
- 环境（cwd/platform/shell/OS）、git status、文件变更、skills、subagent 列表等也放在对话里，以保持系统提示词缓存稳定。
- 运行时强约束在 permission modes、deny rules、sandbox、hooks、auto-mode classifier；文档反复强调“提示词不是执行边界”。
- 验证更多是 harness/工作流：给 pass/fail 命令、要求证据、`/verify`、独立 review subagent、Stop hook。

### Gemini CLI：开源 section 组合 + 分级 GEMINI.md

- `promptProvider.ts` 根据 interactive、approval mode、tools、skills、subagents、git、sandbox、模型族选择 section；`snippets.ts` 负责实际文本。
- section 顺序：preamble → coreMandates → subAgents → agentSkills → hookContext → primaryWorkflows/planningWorkflow → taskTracker → operationalGuidelines → yolo → sandbox → gitRepo。
- 明确写了 `Research -> Strategy -> Execution` 和每个子任务的 `Plan -> Act -> Validate`；有很强的一句：“Validation is the only path to finality.”
- 环境是第一条 user message（`<session_context>`），Tier 1 全局/私有项目记忆进 system instruction，Tier 2 项目/扩展记忆进第一条 user message，Tier 3 子目录 `GEMINI.md` 在工具触及时 JIT 注入。
- 上下文优先级明确：子目录 > workspace root > extensions > global；项目规则可覆盖默认行为，但不能覆盖 Core Mandates 的安全/完整性。
- 压缩是独立 XML `<state_snapshot>` 提示词，并带 prompt-injection 防护。

### Cline：从大型 variant registry 转向短 prompt + 原生工具 schema

- 当前 4.1.28 只有 `ACT`/`YOLO` 两个主 prompt，工具行为主要放在原生 tool descriptions（`read_files`、`run_commands`、`apply_patch`、`editor` 等）。
- 历史 v3.89.2 是组件/变体注册表：`agent_role`、`objective`、`act_vs_plan_mode`、`editing_files`、`tool_use/formatting`、`rules`、`system_info`、`task_progress`，以及 GPT-5/Gemini 3/GLM/Hermes/Devstral 等模型变体。
- 当前 Plan mode 是“prompt 合同 + runtime command guard”：`run_commands` 仍可用于只读检查，但 rm/mv/sed -i/重定向/改 git 工作树等被硬阻断。
- 验证语言是这群里最明确的：YOLO prompt 写 “Verify by execution, never by assumption”，要求跑测试或自建检查，把 “should work / probably correct” 视为未验证。

### Aider：没有工具调用，提示词就是编辑协议

- 主 prompt 不在 `aider/prompts.py`，而在各 coder 的 `main_system`（`editblock_prompts.py`、`wholefile_prompts.py`、`udiff_prompts.py`、`patch_prompts.py` 等）。
- 默认 diff 提示词是 “Act as an expert software developer…”，核心是 SEARCH/REPLACE 语法、完整路径、精确匹配、只改已加入 chat 的文件。
- 没有 tool calling；模型输出文本补丁，Aider 解析并应用；shell 命令只是建议，需用户确认。
- 上下文靠显式加入的文件 + tree-sitter/PageRank repo map + 历史摘要；没有自动读取整个仓库。
- 验证主要靠 lint/test 命令、git auto-commit 和用户 review，不是提示词里的强制协议。

### Cursor / Windsurf（现 Devin Desktop）：提示词不公开，规则和运行时策略公开

- Cursor：Team Rules → Project Rules → User Rules 的优先级；支持 `AGENTS.md` 和嵌套文件；Plan Mode 先研究/写计划再构建；Run Modes 提供 allowlist、Seatbelt/Landlock 沙箱、Auto-review classifier；subagents 有独立上下文。
- Windsurf 已更名 Devin Desktop（2026-06-02）；当前本地代理是 Devin Local，模式 Code/Smart/Ask/Plan/Bypass，权限规则 `deny > ask > allow`，支持 `AGENTS.md`、`.devin/rules/`、旧 `.windsurf/rules`、沙箱和 subagents。
- 两者都不公开系统提示词/工具 schema；公开的是规则加载、模式、权限和沙箱行为。不要拿社区“泄露提示词”当官方事实。

## 3. 对比矩阵

| 维度 | OpenCode | Codex | Claude Code | Gemini CLI | Cline | Aider | Cursor/Devin |
|---|---|---|---|---|---|---|---|
| 身份 | baseline + 模型 overlay | 每模型 catalog prompt | 专有 preset | 显式 `You are Gemini CLI` | 显式 `You are Cline` | 按 coder 角色 | 产品身份，文本未知 |
| 环境 | `<env>` + 日期 | `<environment_context>` | 对话内 reminder | 第一条 user message | `<env>` + metadata | 平台块 + repo map | 索引/`@`/rules |
| 规则层级 | 指令源排序，隐式 | AGENTS.md 显式 spec | CLAUDE.md 作为 user msg | GEMINI.md 明确优先级 | base + rules + mode | 文件信任语句 | Team/Project/User；deny/ask/allow |
| 计划 | plan mode + todowrite | update_plan + persistent mode | Plan mode + Plan subagent | Plan mode + todos | Plan/Act + YOLO | Ask/Architect/Code | Plan mode + coordinator |
| 编辑契约 | 专用 write/edit + patch | apply_patch + shell 规则 | 专有工具 + Edit 规则 | 工具 schema + prompt 规则 | 原生工具 + plan guard | SEARCH/REPLACE 等格式 | 原生工具，schema 未知 |
| 验证 | goal judge/overlay | 模型相关 + review rubric | harness/证据/`/verify` | “Validation is the only path” | “Verify by execution” | lint/test + 用户 | verifier subagent/Quick Review |
| 安全 | 权限引擎为主 | prompt 可见 + 运行时 | permission modes/sandbox/hooks | approval/policy/sandbox | tool policy/guard | shell 确认 | Run Modes/sandbox/classifier |
| 上下文 | 指令 delta + compaction | world-state 差分 | 对话内 context + compaction | 分级 memory + XML 压缩 | compaction summary | repo map + 摘要 | 索引/RAG + 摘要 |
| 子代理 | subagent/explore | 一等 multi-agent | 一等 subagents | 工具化 subagents | team/subagent | 无（architect/editor） | subagents/Projects |

## 4. 共同模式

1. **稳定 head + 易变 tail**：身份/工具契约放前面，环境/仓库规则/记忆放后面或以 delta 追加。OpenCode 按共享度排序，Codex 做 world-state 差分，Gemini 把环境放第一条 user message，Claude 把 CLAUDE.md/环境放对话。
2. **角色 + 环境 + 规则 + 工具/编辑契约**：即使提示词很短，这四块都在；Aider 把“工具契约”换成“编辑格式契约”。
3. **模式既是提示词也是运行时**：Plan/Act、approval modes、sandbox 不是一句“请不要改文件”，而是权限/命令 guard/沙箱共同执行。
4. **工具指引分两层**：schema 描述“怎么调用”，prompt 描述“何时用、能否并行、失败怎么办、输出怎么呈现”。
5. **验证语言差异很大**：Cline 最 explicit；Gemini 把验证写成生命周期；Codex 放在模型相关 prompt/review rubric；OpenCode 放在 goal judge/review；Aider 交给 lint/test + 用户；专有产品更多靠 harness。
6. **评审者独立于执行者**：OpenCode goal judge 把 assistant 自述当非证据；Codex review subagent 有 rubric；Claude 用 fresh subagent `/code-review`；Cursor 文档推荐 verifier subagent。
7. **压缩与规则再注入分离**：压缩摘要只保留任务状态，不重复 AGENTS.md/环境；下一轮重新注入当前规则。OpenCode 明确这样做，Codex 用 world-state 分离。
8. **安全主要在模型外**：权限、沙箱、deny rules、hooks、classifier 是执行边界；prompt 负责解释和申请升级，不负责真正阻止。
9. **模型特定 overlay 是常态**：OpenCode 的 gpt/trinity 文件、Codex 的 model catalog、Cline 的历史 variant registry、Aider 的 per-model edit format。
10. **规则文件成为可移植单元**：AGENTS.md / CLAUDE.md / GEMINI.md / `.cursor/rules` / `.devin/rules` 相互兼容；系统提示词越来越像产品胶水。

## 5. 关键差异

- **提示词所有权**：OpenCode/Cline/Aider/Gemini 在仓库里可检查；Codex 主要在可远程刷新的 model catalog；Claude/Cursor/Devin 完全不公开。
- **单体 vs 模块化**：Aider 是“短 prompt + 编辑协议”；Cline v3/Gemini 是大型 section 组合；OpenCode/Codex 是“小 base + 结构化状态”。
- **执行边界**：Aider 没有沙箱，靠确认和 git undo；Claude/Cursor/Devin/Codex 把 sandbox/permission 做成运行时核心。
- **验证责任**：Cline/Gemini 把“必须验证”写进 prompt；Claude/Codex 更多用 harness、review subagent、stop hook；Aider 把最终判断交给用户。
- **子代理**：Codex/Claude/Cursor/Devin 是一等公民；OpenCode/Gemini/Cline 是工具化 subagent；Aider 刻意不做自治委派。

## 6. 对本项目的启示

VerlinPark 现有的 `core / project / volatile`、`agent/identity`、`session/contract`、`agent/memory` 分层，和主流方向一致：**稳定身份与契约在前，项目/运行上下文在后，记忆只进 tail**。可以从这轮调研借用四点：

1. **不要用一句“要诚实”解决验证**：把“完成”定义为可观察证据（测试、命令输出、diff、Verifier verdict），并让评审者不能只信执行者的自述。我们已经有 Verifier/Integrator/diagnosis，这比单纯 prompt 条款更强。
2. **规则与执行分离**：`AGENTS.md`、contract、approval policy 是上下文/策略；真正的边界仍在 Rust 的 sandbox、write scope、approval broker、Verifier/merge gates。不要让 prompt 承担它无法强制执行的承诺。
3. **压缩时排除可再注入内容**：摘要保留目标、决策、未完成工作、验证状态；AGENTS.md/环境/工具 schema 下一轮重新注入。这与现有 prompt 分层和 compaction 设计一致。
4. **模型 overlay 要有测量门槛**：OpenCode/Codex 都有模型特定 prompt，但这也增加维护和缓存复杂度。除非有 benchmark/真实失败证据，否则优先保持统一 baseline + 少量确定性 overlay。

本轮已落地第一批：`core/charter` 增加证据/完成合同、范围/阻塞规则和指令优先级；Leader/Manager/Worker/Verifier/Labour 的评审与完成职责加了独立证据要求。实现与测试见 `docs/PROGRESS.md` 的 2026-11-30 条目。

同时新增 `vp bench prompt-audit`：确定性渲染六个角色 prompt，输出 bytes/估算 tokens/hash/必需条款，并支持 baseline 对比（条款消失、角色消失或 `core/charter` 增长超阈值则失败）。它明确只是结构回归审计，不是模型质量 benchmark；live A/B 仍需真实 provider 的 `vp bench run`，分别看 pass/retry/unknown/cost。

## 7. 不确定性与边界

- 本报告是源码/文档级调研，不是 live prompt capture；provider 端可能还有隐藏 system 注入。
- Codex 的 model catalog 可远程刷新，仓库快照不保证等于线上 prompt；仓库里的 `gpt_*_prompt.md` 当前未被代码引用。
- Claude Code、Cursor、Devin 的提示词正文未知；本报告只描述官方文档化的架构/行为，不引用泄露文本。
- 没有测量“哪种写法更有效”；这是架构对比，不是 benchmark 或安全证明。
- 开源摘录遵循 MIT/Apache-2.0，详细报告保留文件路径、行号和 commit。

## 8. 来源与详细报告

- [OpenCode / Codex 详细报告](research/agent-prompts/opencode-codex.md)
- [Claude Code / Gemini CLI 详细报告](research/agent-prompts/claude-gemini.md)
- [Cline / Aider / Cursor / Devin 详细报告](research/agent-prompts/cline-aider-cursor.md)

关键入口：

- OpenCode: <https://github.com/anomalyco/opencode/tree/45b0c952cf3b8baf857b250f5a620f247b5ac05c>
- Codex: <https://github.com/openai/codex/tree/4999d8167b3c3c3204e3fd2c32779740952c5e9c>
- Gemini CLI: <https://github.com/google-gemini/gemini-cli/tree/60f8082b14ffa7f10b608270232f3f57b5abbec8>
- Cline: <https://github.com/cline/cline/tree/d92f9393acec3f7f6d8b2bdf59f2c7e1d23ccb87>
- Aider: <https://github.com/Aider-AI/aider/tree/5dc9490bb35f9729ef2c95d00a19ccd30c26339c>
- Claude Code docs: <https://code.claude.com/docs/>
- Cursor docs: <https://cursor.com/docs/context/rules>
- Devin Desktop docs: <https://docs.devin.ai/desktop>
