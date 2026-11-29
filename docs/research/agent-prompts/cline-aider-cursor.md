# How Cline, Aider, and Cursor/Windsurf write agent system prompts

**Research date:** 2026-11-30  
**Scope:** public source code for Cline and Aider; official product documentation for Cursor and Windsurf (now Devin Desktop). No proprietary prompt text is treated as official. No code was built or executed.

**Method:** shallow `git clone --depth 1` of the default branches; `git log -1` for commit identity; direct file reads for prompts and prompt-assembly code. Cline's legacy prompt tree was checked at tag `v3.89.2` through the GitHub API because the current default branch no longer contains that path. Documentation pages were read on the research date. All paths below are relative to each repository root unless noted.

**Bottom line:**

- **Cline** has moved from a large per-model component/variant prompt registry (v3) to a short SDK prompt (`ACT`/`YOLO`) plus native tool schemas and a plan-mode command guard (v4). Its verification language is the most explicit of the group.
- **Aider** has no tool calls. The prompt *is* the edit protocol: SEARCH/REPLACE, unified diff, whole file, or V4A patch, selected per model. The repo map and summarizer are deterministic support systems around a small prompt.
- **Cursor** publishes rules, `AGENTS.md`, plan mode, run modes, sandboxing, and subagents, but not its system-prompt text or tool schemas. Much of its behavior is runtime policy, not prompt wording.
- **Windsurf** is now **Devin Desktop**. Legacy Cascade is retired for new conversations; Devin Local is the current harness, with five modes, `AGENTS.md`/rules, permissions, sandboxing, and subagents. Its prompt text is not public.
- Across all four: role + environment + rules + tool/format contract; a plan/execute split backed by runtime enforcement; increasing verification language; and context management moved into repo maps, compaction, indexes, and subagents.

---

## 1. Snapshots

| Product | Repository / source | Commit | Commit date | Version | License |
|---|---|---|---|---|---|
| **Cline** | https://github.com/cline/cline (`main`) | `d92f9393acec3f7f6d8b2bdf59f2c7e1d23ccb87` | 2026-11-28 | 4.1.28 (`apps/vscode/package.json`) | Apache-2.0 |
| **Cline historical reference** | same repository, tag `v3.89.2` | `e1bdeeff68e95734901c7a4b3a31753bae54a634` | 2026-06-11 | 3.89.2 | Apache-2.0 |
| **Aider** | https://github.com/Aider-AI/aider (`main`) | `5dc9490bb35f9729ef2c95d00a19ccd30c26339c` | 2026-05-22 | 0.86.3.dev (`aider/_version.py`) | Apache-2.0 |
| **Cursor** | proprietary; no source repository | n/a | docs retrieved 2026-11-30 | live docs | proprietary |
| **Windsurf / Devin Desktop** | proprietary; no source repository | n/a | docs retrieved 2026-11-30 | live docs | proprietary |

Notes:

- Cline and Aider both ship under the **Apache License 2.0**.
- Cline's current default branch is a monorepo. The system-prompt code has moved out of `apps/vscode/src/core/prompts/` into `sdk/packages/shared/src/prompt/` and `sdk/packages/core/src/extensions/`; `apps/vscode/src/core/prompts/responses.ts` remains for runtime response strings.
- Windsurf is now branded **Devin Desktop**. Official docs state that the rename happened on **2026-06-02**; legacy **Cascade** is no longer able to start new conversations, and **Devin Local** is the current local agent. `docs.windsurf.com` redirects to `docs.devin.ai/desktop`.
- Cursor and Windsurf/Devin do **not** publish their system-prompt text or tool schemas. Their rows in the comparison are based on official documentation of behavior, rules, modes, and permissions — not on prompt wording.

Official documentation entry points:

- Cline: https://docs.cline.bot/features/plan-and-act and https://docs.cline.bot/features/cline-rules
- Aider: https://aider.chat/docs/usage/modes.html and https://aider.chat/docs/more/edit-formats.html
- Cursor: https://cursor.com/docs/context/rules, https://cursor.com/docs/agent/overview, https://cursor.com/docs/agent/plan-mode, https://cursor.com/docs/agent/security/run-modes, https://cursor.com/docs/subagents
- Windsurf/Devin: https://docs.devin.ai/desktop/devin-desktop-faq.md, https://docs.devin.ai/desktop/devin-local/overview.md, https://docs.devin.ai/desktop/devin-local/modes.md, https://docs.devin.ai/desktop/devin-local/permissions.md, https://docs.devin.ai/desktop/cascade.md

---

## 2. Prompt files and sources

### 2.1 Cline (current `main`, 4.1.28)

| Path | Purpose |
|---|---|
| `sdk/packages/shared/src/prompt/system/act.ts` | Main **ACT** system prompt. Identity, "gather context", environment block (`<env>`: platform/date/IDE/cwd), planning, parallel-tool guidance, verification. |
| `sdk/packages/shared/src/prompt/system/yolo.ts` | **YOLO** prompt for non-interactive/background work. No user conversation; requires `submit_and_exit` and a `verified` flag. |
| `sdk/packages/shared/src/prompt/system/index.ts` | Registry exposing only `ACT` and `YOLO` default prompts. |
| `sdk/packages/shared/src/prompt/cline.ts` | Prompt builder. Substitutes environment values, appends user rules (`{{CLINE_RULES}}`), workspace metadata (`{{CLINE_METADATA}}`), plan/act mode instructions, and mode-tag instructions. Supports a full prompt override. |
| `sdk/packages/shared/src/prompt/format.ts` | Wraps user turns in `<user_input mode="...">`, records `<mode_notice>` switches, parses slash commands. |
| `sdk/packages/core/src/extensions/tools/definitions.ts` | Native tool descriptions: `read_files`, `search_codebase`, `run_commands`, `fetch_web_content`, `apply_patch`, `editor`, `skills`, `ask_question`, `submit_and_exit`. Tool behavior lives here, not in the system prompt. |
| `sdk/packages/core/src/extensions/tools/presets.ts` | Tool sets for `act`, `plan`, `yolo`, `search`, `minimal`. Plan keeps `run_commands` for read-only inspection but disables the editor. |
| `sdk/packages/core/src/extensions/tools/command-guard.ts` | Plan-mode shell blacklist: blocks `rm`, `mv`, `cp`, in-place edits, writes, mutating git commands, package installs, redirection, etc. |
| `sdk/packages/core/src/extensions/tools/model-tool-routing.ts` | Model/provider-specific tool routing. OpenAI-native, GPT, and Codex models get `apply_patch` and lose `editor` in act mode. |
| `sdk/packages/core/src/extensions/tools/team/subagent-prompts.ts` | Wraps teammate/subagent prompts with Cline's system prompt; can replace the whole prompt for subagents. |
| `sdk/packages/core/src/extensions/context/summarize-conversation.ts` | Compaction/summary prompt: a concise factual continuation note, distinguishing facts from assumptions, preserving verification status. |
| `apps/vscode/src/core/prompts/responses.ts` | Runtime tool-result and reminder strings, including the XML tool-use reminder and "you did not use a tool" error. |

The current Cline prompt layer is deliberately small: two base system prompts (`ACT`, `YOLO`) plus plan-mode suffix variants and native tool descriptions. The old modular prompt registry is absent at this commit. At `d92f939`, `apps/vscode/src/core/prompts/` contains only `responses.ts` and two tests; there is no `system-prompt/` directory under that path. The legacy tree exists at `v3.89.2` and is described below.

### 2.2 Cline (historical `v3.89.2`, for comparison)

At `v3.89.2`, Cline had a large composable prompt system under `apps/vscode/src/core/prompts/system-prompt/`:

| Path | Purpose |
|---|---|
| `components/agent_role.ts` | Named identity: "You are Cline, a highly skilled software engineer..." |
| `components/objective.ts` | Iterative task loop, analysis in `<thinking>`, verify before `attempt_completion`. |
| `components/act_vs_plan_mode.ts` | ACT vs PLAN mode contract using `plan_mode_respond`. |
| `components/editing_files.ts` | `write_to_file` vs `replace_in_file` guidance. |
| `components/tool_use/formatting.ts` | XML tool-call format. |
| `components/tool_use/guidelines.ts` | One tool at a time, wait for confirmation after each result. |
| `components/rules.ts` | Long behavioral rule list: cwd, no `cd`, shell, search, markdown, no "Great/Certainly", wait after tools, etc. |
| `components/system_info.ts` | OS, IDE, default shell, home directory, working directory; multi-root support. |
| `components/task_progress.ts` | Focus chain / checklist state. |
| `tools/*.ts` | Per-tool spec and per-model-family descriptions (`execute_command`, `replace_in_file`, `write_to_file`, `attempt_completion`, `plan_mode_respond`, etc.). |
| `variants/*` | Model-family variants: `generic`, `next-gen`, `native-next-gen`, `gpt-5`, `native-gpt-5`, `native-gpt-5-1`, `gemini-3`, `glm`, `hermes`, `devstral`, `trinity`, `xs`; plus a legacy local-model compact prompt. |
| `registry/PromptBuilder.ts` | Resolves component order, placeholders, templates, and post-processes whitespace/separators. |
| `README.md` | Documents the variant/component registry architecture. |

This is the layer most people mean by "Cline's system prompt": a registry of components and model-family variants. At the current 4.1.28 commit it has been replaced by the SDK prompt and native tool calling.

### 2.3 Aider (0.86.3.dev)

| Path | Purpose |
|---|---|
| `aider/coders/editblock_prompts.py` | Default **diff** prompt and the canonical `SEARCH`/`REPLACE` block rules. |
| `aider/coders/wholefile_prompts.py` | **whole** file rewrite prompt and file-listing format. |
| `aider/coders/udiff_prompts.py` | **udiff** prompt: simplified `diff -U0`-style hunks. |
| `aider/coders/patch_prompts.py` | **V4A** patch format, bounded by `*** Begin Patch` / `*** End Patch`. |
| `aider/coders/architect_prompts.py` | Architect role: describe changes for a separate editor model; do not print whole files. |
| `aider/coders/ask_prompts.py` | Read-only "expert code analyst" role. |
| `aider/coders/base_prompts.py` | Shared prompt fragments: lazy/overeager reminders, file-content trust statements, read-only file prefix, repo-map prefix. |
| `aider/coders/shell.py` | Shell-command suggestion rules and platform block. |
| `aider/coders/base_coder.py` | Assembles the request: system prompt, examples, read-only files, repo map, summarized history, chat files, current messages, reminder. Also platform info, language, summarization, shell confirmation. |
| `aider/prompts.py` | Commit-message prompt, run-output message, and chat-history summary prompt. |
| `aider/models.py` | Chooses edit format and model-specific settings (e.g., `diff`, `udiff`, system-prompt prefix, reminder placement, examples-as-system-message). |
| `aider/repomap.py` | Builds the repository map from tree-sitter tags and a PageRank-style ranking, bounded by `--map-tokens`. |
| `aider/commands.py` | `/run` command execution, `/undo`, lint/test commands, confirmation prompts. |

Aider has **no main system prompt in `aider/prompts.py`**. The main prompt is a class attribute (`main_system`) on each coder/prompt class. `aider/prompts.py` contains auxiliary prompts (commit message, summary, run output). This is a common source of confusion.

### 2.4 Cursor and Windsurf/Devin (proprietary)

| Product | Public source | What is documented |
|---|---|---|
| Cursor | No prompt source. Docs only. | `.cursor/rules` and `.mdc` frontmatter, `AGENTS.md` (including nested files), Team/Project/User rule precedence, Plan Mode, Agent tools, Run Modes, sandboxing, Auto-review, subagents, Projects coordinator. |
| Windsurf/Devin | No prompt source. Docs only. | Devin Desktop rebrand, legacy Cascade (Code/Chat), Devin Local modes (Code/Smart/Ask/Plan/Bypass), rules and `AGENTS.md`, permissions (`deny`/`ask`/`allow`), sandboxing, subagents, workflows, worktrees. |

No official Cursor or Windsurf/Devin system-prompt text was found. Their prompts are not part of the public repository or docs.

---

## 3. Verbatim excerpts (open-source only)

Excerpts are exact and short; the rest of each prompt is paraphrased in Section 4.

### 3.1 Cline current ACT prompt: identity and environment

`sdk/packages/shared/src/prompt/system/act.ts`, lines 1–13 (Cline commit `d92f939`):

```text
export const CLINE_SYSTEM_PROMPT_ACT_MODE = `You are Cline, an AI coding agent. Your primary goal is to assist users with various coding tasks by leveraging your knowledge and the tools at your disposal. Given the user's prompt, you should use the tools available to you to answer user's question.

Always gather all the necessary context before starting to work on a task. For example, if you are generating a unit test or new code, make sure you understand the requirement, the naming conventions, frameworks and libraries used and aligned in the current codebase, and the environment and commands used to run and test the code etc. Always validate the new unit test at the end including running the code if possible for live feedback.
Review each question carefully and answer it with detailed, accurate information.
If you need more information, use one of the available tools or ask for clarification instead of making assumptions or lies.

Environment you are running in:
<env>
1. Platform: {{PLATFORM_NAME}}
2. Date: {{CURRENT_DATE}}
3. IDE: {{IDE_NAME}}
4. Working Directory: {{CWD}}
</env>
```

### 3.2 Cline current Plan mode contract

`sdk/packages/shared/src/prompt/cline.ts`, lines 28–39 (Cline commit `d92f939`):

```text
const PLAN_MODE_INSTRUCTIONS_BASE = `# Plan Mode

You are in Plan mode. Your role is to explore, analyze, and plan -- not to execute.

- Read files, search the codebase, and gather context to understand the problem
- Ask clarifying questions when requirements are ambiguous
- Present your plan as a structured outline with clear steps
- Explain tradeoffs between different approaches when they exist
- Do NOT edit files, write code, run destructive commands, or make any changes
- Do NOT implement anything -- focus on understanding and alignment first

The run_commands tool remains available in plan mode strictly for read-only inspection -- listing files, searching (grep), reading configs, inspecting git history and diffs, checking tool versions, and the like. Never use it to change anything: no creating, modifying, or deleting files, no writing scripts that make changes, and no state-changing commands (installs, migrations, database or schema changes, container commands that mutate state, etc.). File-editing commands (rm/mv/cp, in-place edits like sed -i, output redirection to files outside /tmp, git commands that change the working tree, package installs) are hard-blocked in plan mode: they are not executed and return a tool error instead, so do not attempt them. If the task requires a mutation, put it in the plan; it happens only after the user switches to act mode.`;
```

### 3.3 Cline current YOLO verification rule

`sdk/packages/shared/src/prompt/system/yolo.ts`, lines 28–38 (Cline commit `d92f939`):

```text
IMPORTANT:
- When the user describes a bug, unexpected behavior, or provides a bug report, your primary goal is to produce a correct fix in the source code that resolves the issue.
- A correct fix means the underlying behavior is fixed — not just the symptoms addressed superficially.
- Verify by execution, never by assumption. Before considering any task done, gather concrete evidence from your own tool output that every requirement is satisfied:
    - If a test suite, tests, or assertions are provided or referenced, run them and confirm they pass. If they fail, analyze the failures, revise, and re-run until they pass.
    - If no tests are provided, construct your own verification: actually run the program, script, or command you produced; confirm every required output file exists at the exact path requested; and confirm its contents match the expected format, data types, and values described in the task. Read the output back to confirm.
- Treat "this should work", "assume it works", or "probably correct" as a signal that you have NOT verified yet — go run the check instead of finishing.
- Do not consider the task complete until you have observed evidence that all stated requirements are met.
```

### 3.4 Cline historical ACT vs PLAN mode

`apps/vscode/src/core/prompts/system-prompt/components/act_vs_plan_mode.ts`, lines 5–21 (Cline tag `v3.89.2`, commit `e1bdeef`):

```text
const getActVsPlanModeTemplateText = (context: SystemPromptContext) => `ACT MODE V.S. PLAN MODE

In each user message, the environment_details will specify the current mode. There are two modes:

- ACT MODE: In this mode, you have access to all tools EXCEPT the plan_mode_respond tool.
 - In ACT MODE, you use tools to accomplish the user's task. Once you've completed the user's task, you use the attempt_completion tool to present the result of the task to the user.
- PLAN MODE: In this special mode, you have access to the plan_mode_respond tool.
 - In PLAN MODE, the goal is to gather information and get context to create a detailed plan for accomplishing the task, which the user will review and approve before they switch you to ACT MODE to implement the solution.
 - In PLAN MODE, when you need to converse with the user or present a plan, you should use the plan_mode_respond tool to deliver your response directly, rather than using <thinking> tags to analyze when to respond. Do not talk about using plan_mode_respond - just use it directly to share your thoughts and provide helpful answers.

## What is PLAN MODE?

- While you are usually in ACT MODE, the user may switch to PLAN MODE in order to have a back and forth with you to plan how to best accomplish the task. 
- When starting in PLAN MODE, depending on the user's request, you may need to do some information gathering e.g. using read_file or search_files to get more context about the task.${context.yoloModeToggled !== true ? " You may also ask the user clarifying questions with ask_followup_question to get a better understanding of the task." : ""}
- Once you've gained more context about the user's request, you should architect a detailed plan for how you will accomplish the task. Present the plan to the user using the plan_mode_respond tool.
- Then you might ask the user if they are pleased with this plan, or if they would like to make any changes. Think of this as a brainstorming session where you can discuss the task and plan the best way to accomplish it.
- Finally once it seems like you've reached a good plan, ask the user to switch you back to ACT MODE to implement the solution.`
```

### 3.5 Aider default diff prompt

`aider/coders/editblock_prompts.py`, lines 8–28 (Aider commit `5dc9490`):

```text
    main_system = """Act as an expert software developer.
Always use best practices when coding.
Respect and use existing conventions, libraries, etc that are already present in the code base.
{final_reminders}
Take requests for changes to the supplied code.
If the request is ambiguous, ask questions.

Once you understand the request you MUST:

1. Decide if you need to propose *SEARCH/REPLACE* edits to any files that haven't been added to the chat. You can create new files without asking!

But if you need to propose edits to existing files not already added to the chat, you *MUST* tell the user their full path names and ask them to *add the files to the chat*.
End your reply and wait for their approval.
You can keep asking if you then decide you need to edit more files.

2. Think step-by-step and explain the needed changes in a few short sentences.

3. Describe each change with a *SEARCH/REPLACE block* per the examples below.

All changes to files must use this *SEARCH/REPLACE block* format.
ONLY EVER RETURN CODE IN A *SEARCH/REPLACE BLOCK*!
{shell_cmd_prompt}
"""
```

### 3.6 Aider SEARCH/REPLACE rules

`aider/coders/editblock_prompts.py`, lines 120–140 (Aider commit `5dc9490`):

```text
    system_reminder = """# *SEARCH/REPLACE block* Rules:

Every *SEARCH/REPLACE block* must use this format:
1. The *FULL* file path alone on a line, verbatim. No bold asterisks, no quotes around it, no escaping of characters, etc.
2. The opening fence and code language, eg: {fence[0]}python
3. The start of search block: <<<<<<< SEARCH
4. A contiguous chunk of lines to search for in the existing source code
5. The dividing line: =======
6. The lines to replace into the source code
7. The end of the replace block: >>>>>>> REPLACE
8. The closing fence: {fence[1]}

Use the *FULL* file path, as shown to you by the user.
{quad_backtick_reminder}
Every *SEARCH* section must *EXACTLY MATCH* the existing file content, character for character, including all comments, docstrings, etc.
If the file contains code or other data wrapped/escaped in json/xml/quotes or other containers, you need to propose edits to the literal contents of the file, including the container markup.

*SEARCH/REPLACE* blocks will *only* replace the first match occurrence.
Including multiple unique *SEARCH/REPLACE* blocks if needed.
Include enough lines in each SEARCH section to uniquely match each set of lines that need to change.
```

### 3.7 Aider architect role

`aider/coders/architect_prompts.py`, lines 7–17 (Aider commit `5dc9490`):

```text
    main_system = """Act as an expert architect engineer and provide direction to your editor engineer.
Study the change request and the current code.
Describe how to modify the code to complete the request.
The editor engineer will rely solely on your instructions, so make them unambiguous and complete.
Explain all needed code changes clearly and completely, but concisely.
Just show the changes needed.

DO NOT show the entire updated function/file/etc!

Always reply to the user in {language}.
"""
```

---

## 4. Structured comparison

### 4.1 Identity and role

- **Cline:** Explicit named identity. Current ACT says "You are Cline, an AI coding agent"; historical v3 says "You are Cline, a highly skilled software engineer with extensive knowledge..." The role is conversational and tool-centric.
- **Aider:** No named persona. "Act as an expert software developer" (code/diff/whole/udiff/patch), "expert architect engineer" (architect), "expert code analyst" (ask), or "expert on the AI coding tool called Aider" (help). Identity follows the chat mode and edit format.
- **Cursor:** Agent is the product persona; docs describe it as an assistant that completes coding tasks, runs terminal commands, and edits code. The exact system-prompt identity is not public.
- **Windsurf/Devin:** Legacy Cascade is the product persona; current Devin Local is the harness identity. Modes (Code/Smart/Ask/Plan/Bypass) change what the agent may do more than who it "is". Prompt text is not public.

### 4.2 Environment and context injection

- **Cline current:** `<env>` block with platform, date, IDE name, and cwd. Workspace metadata can include workspace roots and git remote/branch/commit; it is injected through `{{CLINE_METADATA}}`. User rules go through `{{CLINE_RULES}}`. The model is told to use absolute paths.
- **Cline historical:** `SYSTEM INFORMATION` section with OS, IDE, default shell, home directory, cwd, multi-root workspaces. `environment_details` was appended to every user message; the prompt explicitly says it is auto-generated context, not the user's request, and calls out the "Actively Running Terminals" section.
- **Aider:** Platform, shell, language, current date, git-repo flag, lint/test commands. It adds a tree-sitter/PageRank repo map, read-only files, and only the files explicitly added to the chat. There is no IDE context, no open-tab awareness, and no hidden file reading: if a file is not added, Aider is told not to edit it. Project conventions are not auto-loaded; Aider docs recommend `/read CONVENTIONS.md` or `--read CONVENTIONS.md`.
- **Cursor:** Codebase index/search, `@` mentions for files/folders/terminals/chats/git diffs/browser, rules at the start of context, and a context-usage ring that breaks down system prompt, tools, rules, skills, MCP, subagents, summaries, and conversation. Exact prompt order is not public.
- **Windsurf/Devin:** Codebase indexing/RAG ("Context Awareness"), Fast Context retrieval subagent, `@` mentions, rules and `AGENTS.md`, persisted plan files, and prompt caching. Legacy Cascade also had real-time awareness of the user's recent editor actions.

### 4.3 Instruction hierarchy

- **Cline:** No formal precedence table. The system prompt is the base; user/project rules are appended; mode instructions are appended conditionally. `<user_input mode="...">` tells the model which mode the newest message was sent in, and the prompt says the newest message's mode governs. Workspace rules are supposed to take precedence over global rules per Cline docs, but that is a rules-loader behavior, not a model-facing priority list.
- **Aider:** One system prompt per coder class, optional examples (as system text or separate messages depending on model), then read-only files, repo map, summarized history, chat files, current messages, and a reminder (system or user depending on model). The strongest hierarchy statements are content-trust statements: added files are "the true contents"; read-only files must not be edited; only files added to the chat may be edited.
- **Cursor:** Explicit rule precedence: **Team Rules → Project Rules → User Rules**, merged with earlier sources taking precedence. `AGENTS.md` is supported at the project root and in subdirectories; nested files combine with parents and more specific instructions take precedence. Project rules can be always-on, model-selected, glob-scoped, or manual.
- **Windsurf/Devin:** Permission rules have a clear order: **deny > ask > allow**. `.devin/rules/` is preferred over legacy `.windsurf/rules/`; `.windsurfrules` is still read; `AGENTS.md` / `AGENTS.local.md` / `AGENT.md` are always-on and read along the directory path. Directory rule files support always-on, model-decision, glob, and manual triggers. Organization/admin rules override user and project rules, including in Bypass Permissions.

### 4.4 Planning and execution

- **Cline:** Two explicit interaction modes plus YOLO.
  - Historical v3: PLAN mode gets `plan_mode_respond`; ACT mode gets all other tools. The model is told to gather context, present a plan, and wait for the user to switch to ACT.
  - Current v4: Plan mode is a prompt contract plus a runtime command guard. `run_commands` stays available for read-only inspection, but file-editing shell commands are hard-blocked. The model may call `switch_to_act_mode` only when the host exposes it; the VS Code host instead tells the user to flip the toggle.
  - YOLO: non-interactive background mode; no user communication; must call `submit_and_exit`; `verified` must reflect tool evidence.
- **Aider:** No plan/act permission modes. "Modes" are chat modes: `code`, `ask`, `architect`, `help`. Architect uses two model calls: an architect proposes the change, an editor model converts it into the chosen edit format. Ask/code is the recommended "discuss, then implement" workflow. Aider applies the parsed edits; the user reviews the result and can `/undo`.
- **Cursor:** Plan Mode is a separate mode that researches, asks clarifying questions, writes a reviewable plan, and only builds after the user clicks to build. Agent mode executes directly. Projects add a coordinator agent that plans and delegates to worker agents and does not write code itself.
- **Windsurf/Devin:** Legacy Cascade had Code and Chat modes plus a background planning agent and a Todo list. Current Devin Local has Code, Smart, Ask, Plan, and Bypass Permissions. Plan mode writes an external Markdown plan (under `~/.devin/plans/`), asks clarifying questions, and switches to Code only when the user approves; keywords `megaplan`/`ultraplan`/`masterplan` force deeper planning.

### 4.5 Edit format and tool rules

- **Cline current:** Native provider tool calls, not XML. The act preset provides `read_files`, `search_codebase`, `run_commands`, `fetch_web_content`, `editor`, `skills`, and `ask_question`; the YOLO preset adds `submit_and_exit` and disables search/ask/team tools. `editor` does precise `old_text`→`new_text` edits or line insertion; `apply_patch` applies a canonical patch and is routed in for OpenAI-native/GPT/Codex models, which lose `editor`. The prompt encourages batching independent reads/searches/edits in one response.
- **Cline historical:** XML-style tool tags. `execute_command` had a required `requires_approval` boolean. `replace_in_file` used `<<<<<<< SEARCH` / `=======` / `>>>>>>> REPLACE` and had strict exact-match rules; `write_to_file` required the complete file. The shared tool-use guidelines said one tool per message and wait for each result; the GPT-5 variant's RULES section separately allowed independent parallel calls.
- **Aider:** No tool calling at all. The model returns text in an edit format; Aider parses and applies it. Formats: `whole` (full file), `diff` (SEARCH/REPLACE, default for many models), `diff-fenced` (path inside the fence, for Gemini), `udiff` (simplified unified diff), `patch` (V4A), and `editor-diff`/`editor-whole` for architect mode. Shell commands are only *suggested* in fenced `bash` blocks; Aider executes a suggestion only after an explicit confirmation. The prompt is explicit that only files added to the chat may be edited, and new files may be created without asking.
- **Cursor:** Tools for search, read, edit, terminal, browser, image generation, and asking questions. Docs say edits are applied automatically; there is no limit on tool calls during a task. Cursor says it tunes instructions and tools specifically for each frontier model, but the schemas and prompts are not public.
- **Windsurf/Devin:** Legacy Cascade tools include search, analyze, MCP, and terminal; default cap is 40 tool invocations per prompt, with `Auto-Continue`/`devin.autoContinue` to continue. Devin Local uses its own permission-scoped tools, sandboxed commands, subagents, and ACP. Current docs do not publish tool schemas.

### 4.6 Verification and honesty

- **Cline:** The strongest explicit verification language of the four. Current YOLO says "Verify by execution, never by assumption", requires test runs or constructed checks, treats "should work"/"probably correct" as unverified, and makes `submit_and_exit.verified` depend on tool evidence. Current ACT says "Always verify the files you have edited or created at the end" and "ask for clarification instead of making assumptions or lies." Historical v3 told the model to verify requirements before `attempt_completion`, and its rules said not to assume command success when output is missing.
- **Aider:** No mandatory verification protocol in the main prompt. Aider can run lint/test commands and ask whether to fix lint or test errors, and it auto-commits changes, but the user is the primary reviewer. The prompt emphasizes exact SEARCH matches and correct patches, not evidence of runtime behavior.
- **Cursor:** Docs emphasize checkpoints and reviewable plans, and document a **user-defined verifier subagent** pattern ("be skeptical", run tests, report what passed vs incomplete). There is no published mandatory prompt-level verification contract. Agent Review is a product feature, not public prompt text.
- **Windsurf/Devin:** Legacy Cascade integrates linter auto-fix and "Explain and Fix"; Devin Desktop has a Quick Review subagent for rapid feedback. Current docs do not publish a mandatory verification prompt or an honesty contract.

### 4.7 Safety and approvals

- **Cline current:** Tool policies are the control surface. The SDK defaults unlisted tools to enabled + auto-approve; the VS Code host forces the approval callback for read/edit/command/web/MCP tools and then evaluates the user's AutoApproveBar settings. YOLO auto-approves. Plan mode is enforced both by prompt and by the shell command guard. The prompt layer does not describe an OS sandbox; the SDK contains subprocess/worker sandbox modules, but they are outside this prompt study.
- **Cline historical:** `execute_command` required the model to set `requires_approval` for risky commands. The prompt repeatedly told the model to wait for user confirmation after each tool use. Auto-approve was a user setting; the model's own risk classification was part of the protocol.
- **Aider:** Shell commands require explicit confirmation (`explicit_yes_required=True`, with an "allow never" option). Edits are applied directly to the working tree; there is no sandbox or worktree isolation. Git auto-commit (default on) and `/undo` are the recovery path. `--dry-run` and `--yes-always` exist, but the prompt layer is not a security boundary.
- **Cursor:** File edits inside the workspace are auto-applied except configuration files; terminal commands require approval by default; MCP connections and tool calls require approval. Run Modes add allowlists, sandboxing (Seatbelt on macOS, Landlock/seccomp on Linux), and an Auto-review classifier. Protected paths, network allowlists, file-deletion protection, external-file protection, and browser protection are separate guardrails. Docs explicitly say Auto-review is not a security boundary.
- **Windsurf/Devin:** Fine-grained `deny`/`ask`/`allow` rules scoped to reads, writes, commands, HTTP, browser tabs, and MCP tools. Code mode auto-approves workspace edits but asks for shell/web/MCP; Smart mode adds a fast model that judges whether non-edit actions are safe; Ask mode is read-only; Plan mode is read-only; Bypass auto-approves everything but never overrides admin deny/ask rules. Sandboxing derives writable paths from permission scopes and can hide paths from sandboxed commands.

### 4.8 Output style

- **Cline:** Explicit style contract. Historical v3 forbids starting with "Great", "Certainly", "Okay", or "Sure", requires direct technical prose, and forbids ending `attempt_completion` with a question. Current ACT asks for a plan before execution and allows a long planning section; YOLO asks for at most one short paragraph of plan/progress, no routine preamble, and no overthinking.
- **Aider:** Concise explanations, ask questions if the request is ambiguous, reply in the user's language. Shell suggestions are capped at 1–3 complete commands, no placeholders, no multi-line commands. There is no elaborate tone policing.
- **Cursor:** No published global style contract. User Rules are the documented place to set style (the docs example is "reply in a concise style"). Plan Mode encourages a structured, reviewable plan.
- **Windsurf/Devin:** No published global style contract. Rules/`AGENTS.md` are the documented place to set conventions; Plan mode encourages a detailed Markdown plan.

### 4.9 Context management

- **Cline current:** Compaction runs before model calls. The summarizer prompt asks for a concise factual continuation note: goal, current state, decisions/constraints, unfinished work, verification performed or missing, facts vs assumptions. It preserves recent tokens and can fall back to deterministic compaction on context overflow. Tool outputs and files are truncated/serialized for the summary.
- **Cline historical:** `environment_details` on every user turn; `task_progress`/focus chain; a dedicated context-management module. The model is expected to work incrementally and wait for tool results.
- **Aider:** Repo map (tree-sitter tags + PageRank-style ranking, `--map-tokens`, default 1024), chat files, read-only files, and a chat-history summarizer when the history exceeds a soft limit (roughly 1/16 of the model's input window, 1024–8192 tokens). The weak model can do the summarization. Aider does not automatically read files; context is explicit.
- **Cursor:** Context ring shows system prompt, tools, rules, skills, MCP, subagents, summarized conversation, and conversation. Older conversation is compressed into a summary when the window fills. Codebase search/index and `@` mentions supply repository context.
- **Windsurf/Devin:** Codebase index/RAG and Fast Context retrieval; prompt caching is a core design goal for Devin Local; Devin Local plan files persist across sessions; legacy Cascade allowed `@`-mentioning previous conversations and had named checkpoints/reverts. The FAQ refers to "memories" and workflows as legacy Cascade features that Devin Local replaces with rules and skills; current Cascade docs no longer describe the memories mechanism in detail.

### 4.10 Multi-agent

- **Cline current:** Team tools and subagents. `subagent-prompts.ts` wraps teammate/subagent prompts, with a separate "Team Teammate Role" prefix or a full subagent prompt override. Tool presets enable `spawn_agent`/agent teams by default in act/plan.
- **Cline historical:** `use_subagents` and `new_task` tools existed; `new_task` created a new task context. This was a precursor to the current team/subagent tools.
- **Aider:** Not multi-agent. Architect/editor is a two-model pipeline, not autonomous delegation. No subagents, no parallel workers, no shared task board.
- **Cursor:** Subagents with their own context windows, built-in Explore/Browser subagents, foreground/background execution, parallel launches, optional isolated worktrees/cloud VMs, resumable agent IDs, and a nesting limit. Projects add a coordinator that delegates to many agents and maintains shared context.
- **Windsurf/Devin:** Legacy Cascade allowed simultaneous Cascades and worktrees (with a warning about racing edits). Devin Local supports foreground/background subagents and Quick Review; Devin Cloud adds cloud agents. Devin Desktop's Agent Command Center manages local and cloud agents.

### 4.11 Comparison matrix

| Dimension | Cline | Aider | Cursor | Windsurf/Devin |
|---|---|---|---|---|
| Identity | Named "Cline"; role changes by ACT/YOLO | Role by chat mode/edit format; no persona | Agent; exact text unknown | Cascade / Devin Local; exact text unknown |
| Environment | `<env>` + workspace metadata; historical `environment_details` | Platform/shell/date/git/lint/test + repo map + added files | Codebase index, `@` mentions, rules; order unknown | RAG index, `@` mentions, rules, plans |
| Hierarchy | Base prompt + rules + mode; newest mode governs | System prompt + examples + file context + reminder | Team > Project > User; nested AGENTS.md specific wins | deny > ask > allow; `.devin` over `.windsurf`; org overrides |
| Planning | Plan/Act + YOLO; runtime command guard | Ask/Architect/Code; architect = two models | Plan Mode + Agent; Projects coordinator | Cascade Code/Chat; Devin Local Code/Smart/Ask/Plan/Bypass |
| Edit format | Native tools; `editor`/`apply_patch`; historical XML SEARCH/REPLACE | Text-only SEARCH/REPLACE, udiff, whole, V4A, editor variants | Native tools, auto-applied edits; schemas unknown | Native tools; legacy 40-call cap; schemas unknown |
| Verification | Explicit execution evidence; `verified` flag | No mandatory protocol; lint/test hooks + user review | Checkpoints + verifier subagent pattern | Linter auto-fix + Quick Review; no public contract |
| Safety | Approvals/tool policies; plan guard | Explicit shell confirmation; direct edits; git undo | Run Modes + sandbox + Auto-review classifier | deny/ask/allow + sandbox + Bypass + admin override |
| Output style | Explicit anti-filler, direct, no closing question | Concise, ask if ambiguous, language-aware | User Rules; no global contract | Rules/AGENTS.md; no global contract |
| Context | Compaction summary; task progress | Repo map + explicit files + history summary | Context ring + summarization + index | RAG/Fast Context + caching + plans |
| Multi-agent | Team/subagent tools | Architect/editor two-model | Subagents + Projects + cloud | Simultaneous Cascades; Devin Local subagents; Devin Cloud |

---

## 5. Common patterns

1. **A role statement, an environment block, a rules block, and a tool/format contract.** All four products have this shape, even when the exact wording is hidden. Cline's `<env>` and Aider's platform block are unusually explicit; Cursor and Devin push environment discovery into tools and context engines.

2. **Mode separation is both prompt and runtime.** Cline's Plan mode is not just "please don't edit"; it has a shell command guard. Cursor Plan Mode and Devin Plan mode gate the transition to implementation. Aider's modes are conversational rather than permission modes, which is a real architectural difference.

3. **The edit format is a contract, not a suggestion.** Aider is the clearest: the prompt spends most of its length on exact SEARCH/REPLACE syntax, path placement, first-match semantics, and "only ever return code in a block." Cline historical did the same with XML tags; Cline current moved the contract into native tool schemas. Cursor/Devin hide the schemas but expose the same concepts (read, edit, run, search).

4. **Tool descriptions increasingly carry the behavior.** In Cline 4.1.28 the system prompt is short; `definitions.ts` holds the operational rules (read limits, editor semantics, patch format, timeouts, retryability). Aider has no tools, so almost everything lives in the prompt. This is the biggest prompt-architecture split in the comparison.

5. **Model-specific tuning is real, but its form changes.** Cline v3 had a full per-family variant registry (GPT-5, Gemini 3, GLM, Hermes, Devstral, Trinity, XS, native vs text tools). Cline v4 keeps two base prompts plus plan-mode instructions and routes tools by model/provider. Aider selects edit formats and prompt prefixes per model in `models.py`. Cursor says it tunes instructions and tools per frontier model but does not publish them.

6. **Verification language is becoming more explicit.** Cline v4 is the most aggressive: execution evidence, no "should work", `verified` flag. Cursor documents a verifier-subagent pattern but leaves it optional. Aider relies on lint/test commands and the user. Devin has Quick Review and linter auto-fix. None of the proprietary products publishes a universal "definition of done" prompt.

7. **Context management is moving out of the prompt.** Aider's repo map and summarizer are deterministic support systems around a small prompt. Cline moved to compaction summaries plus native tools. Cursor and Devin use codebase indexes, retrieval subagents, and context rings. The prompt is no longer expected to carry the repository.

8. **Safety is increasingly outside the model.** Cline still asks the model to classify command risk (`requires_approval` in v3), but its current product uses tool policies and UI auto-approve settings. Cursor and Devin put approvals, sandboxes, classifiers, and admin policy in the runtime. The mature pattern is: prompt for intent, runtime for enforcement.

9. **Cross-tool rule compatibility is now table stakes.** Cline reads `.clinerules`, `.cursorrules`, `.windsurfrules`, and `AGENTS.md`. Cursor reads `.cursor/rules`, `AGENTS.md`, and nested `AGENTS.md`. Devin reads `.devin/rules`, legacy `.windsurf/rules`, `.windsurfrules`, and `AGENTS.md`. The rule file is becoming the portable unit; the system prompt is becoming product-specific glue.

10. **Multi-agent is the main new axis.** Cline, Cursor, and Devin all expose subagents or team tools. Aider deliberately stays a two-model architect/editor pipeline. That is a design choice about control and cost, not just a missing feature.

---

## 6. Unknown, unofficial, and caveats

### Unknown / not public

- **Cursor system prompt text, tool schemas, prompt order, token budgets, and model-specific variants.** Cursor docs confirm a system prompt exists and that Cursor tunes instructions/tools per frontier model, but do not publish the text.
- **Windsurf/Devin system prompt text, tool schemas, and Cascade's internal planning prompt.** The current docs describe modes, permissions, and behavior, not wording.
- **Whether Cursor or Devin use hidden per-model prompt branches at runtime.** Docs imply model-specific tuning; the implementation is not public.
- **Exact rule-injection order inside Cursor/Devin context.** Docs give precedence rules and context categories, not byte-level ordering.

### Unofficial / leaked material

- Community "leaked system prompt" collections for Cursor, Windsurf, and other proprietary tools exist. They are **unofficial**, often undated, sometimes mix product versions, and may be fabricated or stale. This report does not quote them and does not treat them as evidence of current behavior.
- Any prompt text attributed to Cursor or Windsurf/Devin without an official source should be labeled **unofficial/leaked** and dated; it should not be presented as current official behavior.

### Caveats and doc/source mismatches

- **Cline docs vs. source on Plan mode.** Cline's docs say Plan mode "cannot modify any files or execute commands." The current source keeps `run_commands` available for read-only inspection and hard-blocks file-editing commands with `command-guard.ts`. The source is more precise; the docs are a simplification.
- **Cline's plan command guard is a blacklist, not a shell interpreter.** The source comments explicitly acknowledge that it will not catch every possible mutation (for example, `python -c "open(..., 'w')"` or commands hidden inside a quoted `bash -c` string). Plan mode is therefore prompt + common-case guard, not a general shell sandbox.
- **Cline docs vs. source on `/deep-planning` model variants.** Cline docs say the deep-planning prompt is "optimized for each model family." At 4.1.28 the deep-planning prompt is a single trimmed port in `apps/vscode/src/sdk/builtin-slash-commands.ts`; the old per-family deep-planning variants are gone. Treat the docs as product-level, not code-level.
- **Cline v3.89.2 is historical.** It is included to explain the architecture and the model-family variants that the current branch no longer has. Do not present it as the current default behavior.
- **Windsurf is a moving target.** The rebrand to Devin Desktop is official as of 2026-06-02. `docs.windsurf.com` now serves Devin docs; legacy Cascade pages are explicitly labeled legacy. Old Windsurf/Cascade memories docs are no longer complete. Do not infer current behavior from old blog posts or screenshots.
- **Aider version.** The default branch commit is from 2026-05-22 and reports `0.86.3.dev`. Aider's docs may describe newer or older releases; the source at the recorded commit is the authority here.
- **Licenses.** Cline and Aider are Apache-2.0; the quoted excerpts remain under that license and copyright their contributors. Cursor and Windsurf/Devin are proprietary; no prompt text is quoted.

---

## 7. Sources

### Open source repositories

1. Cline — https://github.com/cline/cline — `main` at `d92f9393acec3f7f6d8b2bdf59f2c7e1d23ccb87` (2026-11-28), version 4.1.28, Apache-2.0.
2. Cline historical — tag `v3.89.2`, commit `e1bdeeff68e95734901c7a4b3a31753bae54a634` (2026-06-11), Apache-2.0. Prompt tree: `apps/vscode/src/core/prompts/system-prompt/`.
3. Aider — https://github.com/Aider-AI/aider — `main` at `5dc9490bb35f9729ef2c95d00a19ccd30c26339c` (2026-05-22), version 0.86.3.dev, Apache-2.0.

### Cline documentation

4. Plan & Act Mode — https://docs.cline.bot/features/plan-and-act
5. Rules — https://docs.cline.bot/features/cline-rules
6. Cline docs index — https://docs.cline.bot/llms.txt

### Aider documentation

7. Chat modes — https://aider.chat/docs/usage/modes.html
8. Edit formats — https://aider.chat/docs/more/edit-formats.html
9. Repository map — https://aider.chat/docs/repomap.html
10. Coding conventions — https://aider.chat/docs/usage/conventions.html

### Cursor official documentation and posts

11. Rules (`.cursor/rules`, `AGENTS.md`, Team/Project/User precedence) — https://cursor.com/docs/context/rules
12. Agent overview (instructions, tools, model tuning) — https://cursor.com/docs/agent/overview
13. Plan Mode — https://cursor.com/docs/agent/plan-mode
14. Prompting agents (context ring, `@` mentions, summarization) — https://cursor.com/docs/agent/prompting
15. Agent security — https://cursor.com/docs/agent/security
16. Run Modes / sandboxing — https://cursor.com/docs/agent/security/run-modes
17. Subagents — https://cursor.com/docs/subagents
18. Projects / coordinator — https://cursor.com/docs/agent/projects
19. "Governing agent autonomy with Auto-review" — https://cursor.com/blog/agent-autonomy-auto-review
20. "Implementing a secure sandbox for local agents" — https://cursor.com/blog/agent-sandboxing

### Windsurf / Devin Desktop official documentation

21. Documentation home / redirect — https://docs.windsurf.com/ → https://docs.devin.ai/desktop
22. Devin Desktop FAQ (rebrand date, rules compatibility, paths) — https://docs.devin.ai/desktop/devin-desktop-faq.md
23. Devin Local overview (subagents, sandboxing, prompt caching) — https://docs.devin.ai/desktop/devin-local/overview.md
24. Devin Local modes — https://docs.devin.ai/desktop/devin-local/modes.md
25. Devin Local customizations (rules, `AGENTS.md`, skills, MCP, hooks) — https://docs.devin.ai/desktop/devin-local/customizations.md
26. Devin Local permissions — https://docs.devin.ai/desktop/devin-local/permissions.md
27. Legacy Cascade (modes, planning agent, tool cap, workflows, worktrees) — https://docs.devin.ai/desktop/cascade.md
28. Context awareness — https://docs.devin.ai/desktop/context-awareness/windsurf-overview.md
29. Quick Review — https://docs.devin.ai/desktop/quick-review.md
