use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use vp_providers::ToolSchema;

/// Version of the bundle partition and canonical schema format. It is folded
/// into `bundle_hash` so an intentional matrix change creates a new prefix.
pub const TOOL_BUNDLE_VERSION: u32 = 1;

/// Default Leader cap, down from the previous role-wide list (72 tools).
pub const LEADER_TOOL_LIMIT: usize = 55;
/// Target cap for the opt-in read-only Leader orchestration surface. It is
/// intentionally below [`LEADER_TOOL_LIMIT`]: an orchestrator plans, inspects,
/// delegates, reviews, and coordinates, but never writes the workspace.
pub const LEADER_ORCHESTRATOR_TOOL_LIMIT: usize = 44;
/// Default coding Worker/Labour cap, down from the previous list (64 tools).
pub const CODING_TOOL_LIMIT: usize = 40;
/// Minimal cap for a trivial one-file task.
pub const MINIMAL_TOOL_LIMIT: usize = 12;
/// Dynamic MCP schemas are appended with at most this many entries. This
/// matches the runtime collector's existing bound; the bundle layer never
/// widens it.
pub const MAX_BUNDLE_MCP_TOOLS: usize = 32;

/// Role/manager display names accepted by [`select_bundle`].
pub const ROLE_LEADER: &str = "leader";
pub const ROLE_MANAGER: &str = "manager";
pub const ROLE_WORKER: &str = "worker";
pub const ROLE_VERIFIER: &str = "verifier";
pub const ROLE_LABOUR: &str = "labour";
pub const ROLE_SCOUT: &str = "scout";

/// Profile display names accepted by [`select_bundle`].
pub const PROFILE_CODING: &str = "coding";
pub const PROFILE_RESEARCH: &str = "research";
pub const PROFILE_VERIFICATION: &str = "verification";
pub const PROFILE_GENERIC: &str = "generic";

/// One optional runtime capability that gates a conditional tool surface.
///
/// Capabilities describe whether the daemon can *usefully* service a tool, not
/// whether the calling role is authorized. Role policy, approvals, sandbox,
/// write scope, and effect gates remain authoritative.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCapability {
    /// At least one MCP server is enabled for the project.
    Mcp,
    /// A remote execution host is configured for the project.
    RemoteHost,
    /// The archive/media surface is available (archive readers enabled and
    /// `ffprobe`/`ffmpeg` present for the media tools).
    ArchiveMedia,
    /// The packaged WKWebView browser helper is installed.
    BrowserHelper,
    /// The packaged Accessibility/CGEvent computer helper is installed.
    ComputerHelper,
    /// The project explicitly opted into unsandboxed native execution
    /// (`computer` and `run_script`). This is consent, not a probe.
    ExperimentalTools,
    /// A `web_search` provider is configured.
    WebSearch,
    /// The content-addressed session artifact store accepts file-backed
    /// publishes. Inline text artifacts are a core surface and are not gated.
    Artifacts,
    /// At least one LSP server is configured or discoverable.
    Lsp,
}

impl ToolCapability {
    pub const ALL: &'static [ToolCapability] = &[
        Self::Mcp,
        Self::RemoteHost,
        Self::ArchiveMedia,
        Self::BrowserHelper,
        Self::ComputerHelper,
        Self::ExperimentalTools,
        Self::WebSearch,
        Self::Artifacts,
        Self::Lsp,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::RemoteHost => "remote_host",
            Self::ArchiveMedia => "archive_media",
            Self::BrowserHelper => "browser_helper",
            Self::ComputerHelper => "computer_helper",
            Self::ExperimentalTools => "experimental_tools",
            Self::WebSearch => "web_search",
            Self::Artifacts => "artifacts",
            Self::Lsp => "lsp",
        }
    }
}

/// Static gate for one conditional tool. A tool is advertised only when every
/// listed capability is available. Tools without an entry are unconditional.
#[derive(Debug, Clone, Copy)]
pub struct ToolCapabilityGate {
    pub tool: &'static str,
    pub requires: &'static [ToolCapability],
}

/// Complete gate table, sorted by tool name. This is a bounded allowlist: a
/// tool that is not listed here is never gated by capability state.
pub const TOOL_CAPABILITY_GATES: &[ToolCapabilityGate] = &[
    ToolCapabilityGate {
        tool: "archive_extract",
        requires: &[ToolCapability::ArchiveMedia, ToolCapability::Artifacts],
    },
    ToolCapabilityGate {
        tool: "archive_list",
        requires: &[ToolCapability::ArchiveMedia],
    },
    ToolCapabilityGate {
        tool: "browser",
        requires: &[ToolCapability::BrowserHelper],
    },
    ToolCapabilityGate {
        tool: "computer",
        requires: &[
            ToolCapability::ComputerHelper,
            ToolCapability::ExperimentalTools,
        ],
    },
    ToolCapabilityGate {
        tool: "lsp_query",
        requires: &[ToolCapability::Lsp],
    },
    ToolCapabilityGate {
        tool: "mcp",
        requires: &[ToolCapability::Mcp],
    },
    ToolCapabilityGate {
        tool: "media_info",
        requires: &[ToolCapability::ArchiveMedia],
    },
    ToolCapabilityGate {
        tool: "media_transcode",
        requires: &[ToolCapability::ArchiveMedia],
    },
    ToolCapabilityGate {
        tool: "publish_artifact_file",
        requires: &[ToolCapability::Artifacts],
    },
    ToolCapabilityGate {
        tool: "remote_exec",
        requires: &[ToolCapability::RemoteHost],
    },
    ToolCapabilityGate {
        tool: "remote_git",
        requires: &[ToolCapability::RemoteHost],
    },
    ToolCapabilityGate {
        tool: "remote_list",
        requires: &[ToolCapability::RemoteHost],
    },
    ToolCapabilityGate {
        tool: "remote_read",
        requires: &[ToolCapability::RemoteHost],
    },
    ToolCapabilityGate {
        tool: "remote_worktree",
        requires: &[ToolCapability::RemoteHost],
    },
    ToolCapabilityGate {
        tool: "remote_write",
        requires: &[ToolCapability::RemoteHost],
    },
    ToolCapabilityGate {
        tool: "run_script",
        requires: &[ToolCapability::ExperimentalTools],
    },
    ToolCapabilityGate {
        tool: "web_search",
        requires: &[ToolCapability::WebSearch],
    },
];

/// Look up the capability gate for a tool, if it is conditional.
pub fn capability_gate(tool: &str) -> Option<&'static ToolCapabilityGate> {
    TOOL_CAPABILITY_GATES.iter().find(|gate| gate.tool == tool)
}

/// Probed runtime capabilities for conditional tool advertisement.
///
/// These flags are **advertisement hints only**. They never grant authority:
/// a missing capability hides a schema, while a present capability still goes
/// through role policy, approvals, the write sandbox, contracts, and effect
/// receipts. A hidden tool stays in the role's policy surface, so `tool_search`
/// can still describe it; the runtime would have to advertise it again before
/// it is executable.
///
/// [`Default`] is deliberately **permissive** (every capability present). The
/// legacy `tool_schemas` builder delegates with this default so existing
/// callers and tests keep their exact schema bytes. A runtime that probed the
/// environment should start from [`ToolCapabilities::none`] and set flags
/// explicitly; otherwise an unconfigured MCP server or a missing GUI helper
/// keeps paying schema tokens on every call.
///
/// Serde uses the same semantics: missing fields read as present (permissive),
/// so an older event or config blob never accidentally strips a surface.
///
/// `read_pdf`, `read_image`, and `read_document` are intentionally **not**
/// gated. They are pure-Rust parsers that still return useful labeled metadata
/// when optional helpers (tesseract OCR) are absent, so hiding them would lose
/// function rather than save tokens. `read_image` reports OCR as skipped
/// instead of failing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", default)]
pub struct ToolCapabilities {
    pub mcp_configured: bool,
    pub remote_host_configured: bool,
    pub archive_media_available: bool,
    pub browser_helper_available: bool,
    pub computer_helper_available: bool,
    pub experimental_tools_enabled: bool,
    pub web_search_configured: bool,
    pub artifacts_enabled: bool,
    pub lsp_available: bool,
}

impl Default for ToolCapabilities {
    fn default() -> Self {
        Self::all()
    }
}

impl ToolCapabilities {
    /// Every capability present. This is the permissive compatibility default.
    pub const fn all() -> Self {
        Self {
            mcp_configured: true,
            remote_host_configured: true,
            archive_media_available: true,
            browser_helper_available: true,
            computer_helper_available: true,
            experimental_tools_enabled: true,
            web_search_configured: true,
            artifacts_enabled: true,
            lsp_available: true,
        }
    }

    /// No optional capability. Recommended starting point for a runtime that
    /// then sets probed flags.
    pub const fn none() -> Self {
        Self {
            mcp_configured: false,
            remote_host_configured: false,
            archive_media_available: false,
            browser_helper_available: false,
            computer_helper_available: false,
            experimental_tools_enabled: false,
            web_search_configured: false,
            artifacts_enabled: false,
            lsp_available: false,
        }
    }

    /// Builder-style flag set, so a detector can chain probes:
    /// `ToolCapabilities::none().with(ToolCapability::Mcp, mcp.is_some())`.
    pub fn with(mut self, capability: ToolCapability, available: bool) -> Self {
        self.set(capability, available);
        self
    }

    pub fn set(&mut self, capability: ToolCapability, available: bool) {
        match capability {
            ToolCapability::Mcp => self.mcp_configured = available,
            ToolCapability::RemoteHost => self.remote_host_configured = available,
            ToolCapability::ArchiveMedia => self.archive_media_available = available,
            ToolCapability::BrowserHelper => self.browser_helper_available = available,
            ToolCapability::ComputerHelper => self.computer_helper_available = available,
            ToolCapability::ExperimentalTools => self.experimental_tools_enabled = available,
            ToolCapability::WebSearch => self.web_search_configured = available,
            ToolCapability::Artifacts => self.artifacts_enabled = available,
            ToolCapability::Lsp => self.lsp_available = available,
        }
    }

    pub fn is_available(self, capability: ToolCapability) -> bool {
        match capability {
            ToolCapability::Mcp => self.mcp_configured,
            ToolCapability::RemoteHost => self.remote_host_configured,
            ToolCapability::ArchiveMedia => self.archive_media_available,
            ToolCapability::BrowserHelper => self.browser_helper_available,
            ToolCapability::ComputerHelper => self.computer_helper_available,
            ToolCapability::ExperimentalTools => self.experimental_tools_enabled,
            ToolCapability::WebSearch => self.web_search_configured,
            ToolCapability::Artifacts => self.artifacts_enabled,
            ToolCapability::Lsp => self.lsp_available,
        }
    }

    /// Whether a tool may be advertised. Unconditional tools always pass; a
    /// conditional tool passes only when every required capability is present.
    pub fn allows_tool(self, tool: &str) -> bool {
        capability_gate(tool).is_none_or(|gate| {
            gate.requires
                .iter()
                .all(|capability| self.is_available(*capability))
        })
    }

    /// Deterministically ordered names of unavailable capabilities. Useful for
    /// prompt telemetry and for a bounded "why is this tool missing?" answer.
    pub fn gated_off(self) -> Vec<&'static str> {
        ToolCapability::ALL
            .iter()
            .filter(|capability| !self.is_available(**capability))
            .map(|capability| capability.as_str())
            .collect()
    }

    pub fn payload(self) -> Value {
        serde_json::json!({
            "mcp_configured": self.mcp_configured,
            "remote_host_configured": self.remote_host_configured,
            "archive_media_available": self.archive_media_available,
            "browser_helper_available": self.browser_helper_available,
            "computer_helper_available": self.computer_helper_available,
            "experimental_tools_enabled": self.experimental_tools_enabled,
            "web_search_configured": self.web_search_configured,
            "artifacts_enabled": self.artifacts_enabled,
            "lsp_available": self.lsp_available,
            "gated_off": self.gated_off(),
        })
    }
}

/// A named tool partition. `Full` is the last-resort fallback for an unknown
/// role or an explicit preview and is not used for a known role's missing or
/// unknown task kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolBundleKind {
    Leader,
    /// Opt-in read-only Leader/Manager orchestration surface: inspect, plan,
    /// delegate, review, and coordinate without shell, writes, GUI, or remote
    /// write/exec.
    LeaderOrchestrator,
    Coding,
    Research,
    Verification,
    Minimal,
    Full,
}

impl ToolBundleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Leader => "leader",
            Self::LeaderOrchestrator => "leader_orchestrator",
            Self::Coding => "coding",
            Self::Research => "research",
            Self::Verification => "verification",
            Self::Minimal => "minimal",
            Self::Full => "full",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "leader" => Some(Self::Leader),
            "leader_orchestrator" | "orchestrator" => Some(Self::LeaderOrchestrator),
            "coding" => Some(Self::Coding),
            "research" => Some(Self::Research),
            "verification" => Some(Self::Verification),
            "minimal" => Some(Self::Minimal),
            "full" => Some(Self::Full),
            _ => None,
        }
    }

    /// Size target for the built-in schema set. Dynamic MCP schemas are
    /// reported separately and never silently counted as headroom.
    pub fn target_limit(self) -> Option<usize> {
        match self {
            Self::Leader => Some(LEADER_TOOL_LIMIT),
            Self::LeaderOrchestrator => Some(LEADER_ORCHESTRATOR_TOOL_LIMIT),
            Self::Coding => Some(CODING_TOOL_LIMIT),
            Self::Minimal => Some(MINIMAL_TOOL_LIMIT),
            Self::Research | Self::Verification | Self::Full => None,
        }
    }

    /// True for the explicit partitions. `Full` is the legacy fallback.
    pub fn is_partitioned(self) -> bool {
        !matches!(self, Self::Full)
    }

    /// Whether this bundle may append dynamic MCP schemas. Minimal deliberately
    /// stays tiny: a one-file task must not inherit a 32-tool MCP prefix.
    pub fn allows_dynamic_mcp(self) -> bool {
        !matches!(self, Self::Minimal)
    }
}

impl std::fmt::Display for ToolBundleKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Coarse category used by the read-only CLI surface and by tests. Categories
/// are descriptive only; they never affect permission decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    Files,
    Search,
    Shell,
    Process,
    Git,
    Code,
    Diagnostics,
    Project,
    External,
    Memory,
    Source,
    Mailbox,
    Artifact,
    Question,
    Team,
    Orchestration,
    Delegation,
    Task,
    Utility,
    Verifier,
    Mcp,
    Gui,
    Remote,
    Media,
    Archive,
    Document,
    Data,
}

impl ToolCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Search => "search",
            Self::Shell => "shell",
            Self::Process => "process",
            Self::Git => "git",
            Self::Code => "code",
            Self::Diagnostics => "diagnostics",
            Self::Project => "project",
            Self::External => "external",
            Self::Memory => "memory",
            Self::Source => "source",
            Self::Mailbox => "mailbox",
            Self::Artifact => "artifact",
            Self::Question => "question",
            Self::Team => "team",
            Self::Orchestration => "orchestration",
            Self::Delegation => "delegation",
            Self::Task => "task",
            Self::Utility => "utility",
            Self::Verifier => "verifier",
            Self::Mcp => "mcp",
            Self::Gui => "gui",
            Self::Remote => "remote",
            Self::Media => "media",
            Self::Archive => "archive",
            Self::Document => "document",
            Self::Data => "data",
        }
    }
}

/// Static metadata for one tool name. `workspace_write` means the tool can
/// modify the agent worktree (or start a process that can). It is used only to
/// audit the bundle matrix; dispatch policy remains authoritative.
#[derive(Debug, Clone, Copy)]
pub struct BundleToolSpec {
    pub name: &'static str,
    pub category: ToolCategory,
    pub workspace_write: bool,
    pub delegation: bool,
}

impl BundleToolSpec {
    const fn new(
        name: &'static str,
        category: ToolCategory,
        workspace_write: bool,
        delegation: bool,
    ) -> Self {
        Self {
            name,
            category,
            workspace_write,
            delegation,
        }
    }
}

/// Complete catalog of tools that appear in any explicit bundle. Tools that
/// are only reachable through the `full` fallback still get metadata so the
/// audit can distinguish "deliberately unbundled" from "typo in a constant".
pub const BUNDLE_TOOL_CATALOG: &[BundleToolSpec] = &[
    // Files and search.
    BundleToolSpec::new("read_file", ToolCategory::Files, false, false),
    BundleToolSpec::new("list_dir", ToolCategory::Files, false, false),
    BundleToolSpec::new("grep", ToolCategory::Search, false, false),
    BundleToolSpec::new("find_files", ToolCategory::Search, false, false),
    BundleToolSpec::new("file_info", ToolCategory::Files, false, false),
    BundleToolSpec::new("read_files", ToolCategory::Files, false, false),
    BundleToolSpec::new("edit_file", ToolCategory::Files, true, false),
    BundleToolSpec::new("write_file", ToolCategory::Files, true, false),
    BundleToolSpec::new("apply_patch", ToolCategory::Files, true, false),
    BundleToolSpec::new("file_manage", ToolCategory::Files, true, false),
    // Shell and process.
    BundleToolSpec::new("shell", ToolCategory::Shell, true, false),
    BundleToolSpec::new("process", ToolCategory::Process, true, false),
    BundleToolSpec::new("wait_for", ToolCategory::Process, false, false),
    BundleToolSpec::new("local_http", ToolCategory::External, false, false),
    // Git and code intelligence.
    BundleToolSpec::new("git", ToolCategory::Git, false, false),
    BundleToolSpec::new("repo_map", ToolCategory::Code, false, false),
    BundleToolSpec::new("find_symbol", ToolCategory::Code, false, false),
    BundleToolSpec::new("find_references", ToolCategory::Code, false, false),
    BundleToolSpec::new("code_diagnostics", ToolCategory::Diagnostics, false, false),
    BundleToolSpec::new("affected_tests", ToolCategory::Diagnostics, false, false),
    BundleToolSpec::new("dependency_graph", ToolCategory::Code, false, false),
    BundleToolSpec::new("build_context", ToolCategory::Code, false, false),
    BundleToolSpec::new("lsp_query", ToolCategory::Diagnostics, false, false),
    // Project tasks.
    BundleToolSpec::new("project_profile", ToolCategory::Project, false, false),
    BundleToolSpec::new("run_project_task", ToolCategory::Project, true, false),
    // External network reads.
    BundleToolSpec::new("fetch_url", ToolCategory::External, false, false),
    BundleToolSpec::new("web_search", ToolCategory::External, false, false),
    // Memory and source retrieval.
    BundleToolSpec::new("recall", ToolCategory::Memory, false, false),
    BundleToolSpec::new("remember", ToolCategory::Memory, false, false),
    BundleToolSpec::new("list_sources", ToolCategory::Source, false, false),
    BundleToolSpec::new("search_sources", ToolCategory::Source, false, false),
    BundleToolSpec::new("read_source", ToolCategory::Source, false, false),
    // Mailbox and artifacts.
    BundleToolSpec::new("send_message", ToolCategory::Mailbox, false, false),
    BundleToolSpec::new("read_mailbox", ToolCategory::Mailbox, false, false),
    BundleToolSpec::new("publish_artifact", ToolCategory::Artifact, false, false),
    BundleToolSpec::new(
        "publish_artifact_file",
        ToolCategory::Artifact,
        false,
        false,
    ),
    BundleToolSpec::new("list_artifacts", ToolCategory::Artifact, false, false),
    BundleToolSpec::new("read_artifact", ToolCategory::Artifact, false, false),
    BundleToolSpec::new("archive_list", ToolCategory::Archive, false, false),
    BundleToolSpec::new("archive_extract", ToolCategory::Archive, false, false),
    BundleToolSpec::new("media_info", ToolCategory::Media, false, false),
    BundleToolSpec::new("media_transcode", ToolCategory::Media, false, false),
    // Questions, team coordination, and skills.
    BundleToolSpec::new("ask_user", ToolCategory::Question, false, false),
    BundleToolSpec::new("coordinate", ToolCategory::Team, false, false),
    BundleToolSpec::new("team_status", ToolCategory::Team, false, false),
    BundleToolSpec::new("use_skill", ToolCategory::Utility, false, false),
    BundleToolSpec::new("mcp", ToolCategory::Mcp, false, false),
    // Orchestration and delegation.
    BundleToolSpec::new("todo_write", ToolCategory::Orchestration, false, false),
    BundleToolSpec::new("timer", ToolCategory::Orchestration, false, false),
    BundleToolSpec::new("delegate", ToolCategory::Delegation, false, true),
    BundleToolSpec::new("delegate_many", ToolCategory::Delegation, false, true),
    BundleToolSpec::new("delegate_acp", ToolCategory::Delegation, false, true),
    BundleToolSpec::new(
        "submit_team_plan",
        ToolCategory::Orchestration,
        false,
        false,
    ),
    BundleToolSpec::new("plan_fanout", ToolCategory::Orchestration, false, false),
    BundleToolSpec::new(
        "revise_team_plan",
        ToolCategory::Orchestration,
        false,
        false,
    ),
    BundleToolSpec::new("effect_guide", ToolCategory::Orchestration, false, false),
    BundleToolSpec::new(
        "effect_reconcile",
        ToolCategory::Orchestration,
        false,
        false,
    ),
    BundleToolSpec::new("run_team_plan", ToolCategory::Orchestration, false, false),
    BundleToolSpec::new(
        "deliberate_team_plan",
        ToolCategory::Orchestration,
        false,
        false,
    ),
    BundleToolSpec::new("scout", ToolCategory::Orchestration, false, true),
    // Task inspection and utility.
    BundleToolSpec::new("budget_status", ToolCategory::Utility, false, false),
    BundleToolSpec::new("task_detail", ToolCategory::Task, false, false),
    BundleToolSpec::new("task_control", ToolCategory::Task, false, false),
    BundleToolSpec::new("report_progress", ToolCategory::Orchestration, false, false),
    BundleToolSpec::new("wait_for_gate", ToolCategory::Orchestration, false, false),
    BundleToolSpec::new("read_tool_output", ToolCategory::Utility, false, false),
    BundleToolSpec::new("tool_help", ToolCategory::Utility, false, false),
    BundleToolSpec::new("tool_search", ToolCategory::Utility, false, false),
    BundleToolSpec::new("run_script", ToolCategory::Utility, true, false),
    BundleToolSpec::new("submit_verdict", ToolCategory::Verifier, false, false),
    // GUI surfaces.
    BundleToolSpec::new("browser", ToolCategory::Gui, false, false),
    BundleToolSpec::new("computer", ToolCategory::Gui, false, false),
    // Remote workspace tools are full-bundle only.
    BundleToolSpec::new("remote_read", ToolCategory::Remote, false, false),
    BundleToolSpec::new("remote_write", ToolCategory::Remote, true, false),
    BundleToolSpec::new("remote_list", ToolCategory::Remote, false, false),
    BundleToolSpec::new("remote_exec", ToolCategory::Remote, true, false),
    BundleToolSpec::new("remote_git", ToolCategory::Remote, false, false),
    BundleToolSpec::new("remote_worktree", ToolCategory::Remote, true, false),
    // Document and structured-data readers.
    BundleToolSpec::new("read_pdf", ToolCategory::Document, false, false),
    BundleToolSpec::new("read_image", ToolCategory::Document, false, false),
    BundleToolSpec::new("read_document", ToolCategory::Document, false, false),
    BundleToolSpec::new("data_query", ToolCategory::Data, false, false),
];

/// A named bundle definition. The exact list is explicit; it is never derived
/// by subtracting a few names from the full registry.
#[derive(Debug, Clone, Copy)]
pub struct ToolBundleDefinition {
    pub kind: ToolBundleKind,
    pub title: &'static str,
    pub summary: &'static str,
    pub target_limit: Option<usize>,
    pub tools: &'static [&'static str],
}

/// The Leader bundle: orchestration, planning, delegation, files, shell,
/// Git/code intelligence, memory, artifacts, questions, and team surface.
/// Browser/computer are added only for a coding profile.
pub const LEADER_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "grep",
    "edit_file",
    "write_file",
    "find_files",
    "file_info",
    "read_files",
    "apply_patch",
    "shell",
    "process",
    "git",
    "repo_map",
    "find_symbol",
    "find_references",
    "code_diagnostics",
    "build_context",
    "lsp_query",
    "fetch_url",
    "web_search",
    "recall",
    "remember",
    "list_sources",
    "search_sources",
    "read_source",
    "send_message",
    "read_mailbox",
    "publish_artifact",
    "read_artifact",
    "ask_user",
    "coordinate",
    "team_status",
    "use_skill",
    "mcp",
    "todo_write",
    "timer",
    "delegate",
    "delegate_acp",
    "submit_team_plan",
    "plan_fanout",
    "revise_team_plan",
    "effect_guide",
    "effect_reconcile",
    "run_team_plan",
    "deliberate_team_plan",
    "scout",
    "task_control",
    "wait_for_gate",
    "budget_status",
    "read_tool_output",
    "tool_help",
    "tool_search",
    "run_script",
];

/// Opt-in read-only Leader orchestration bundle.
///
/// It keeps the inspection, planning, delegation, review, coordination,
/// memory/source, and artifact surfaces an orchestrator needs, and drops every
/// workspace/shell/process/GUI/remote-write surface:
///
/// - no `write_file`, `edit_file`, `apply_patch`, `file_manage`, `run_script`;
/// - no `shell`, `process`, `wait_for`, `run_project_task`, `project_profile`;
/// - no `browser`, `computer`, `local_http`;
/// - no `remote_write`, `remote_exec`, `remote_worktree`;
/// - no `mcp` bridge: the Leader action set can execute and cancel MCP tasks,
///   so it is not a read-only surface.
///
/// Delegation (`delegate`, `delegate_acp`, plan tools, `scout`) stays because
/// it is authority, not a workspace write: the child runs under its own task
/// worktree, Verifier, and merge gates. `task_control`, `report_progress`,
/// `budget_status`, and `wait_for_gate` stay because they are the operator
/// coordination surface. Managers additionally receive `delegate_many` through
/// [`bundle_tool_names`].
///
/// This list is opt-in through [`ToolBundleMode::LeaderOrchestrator`]; the
/// default Leader selection is unchanged.
pub const LEADER_ORCHESTRATOR_TOOLS: &[&str] = &[
    // Read-only workspace and code intelligence.
    "read_file",
    "list_dir",
    "grep",
    "find_files",
    "file_info",
    "read_files",
    "git",
    "repo_map",
    "find_symbol",
    "find_references",
    "dependency_graph",
    // External read-only retrieval.
    "fetch_url",
    "web_search",
    // Memory and project sources.
    "recall",
    "remember",
    "list_sources",
    "search_sources",
    "read_source",
    // Mailbox, inline artifacts, and skills.
    "send_message",
    "read_mailbox",
    "publish_artifact",
    "list_artifacts",
    "read_artifact",
    "ask_user",
    "coordinate",
    "team_status",
    "use_skill",
    "todo_write",
    "timer",
    // Delegation and plan authority.
    "delegate",
    "delegate_acp",
    "submit_team_plan",
    "plan_fanout",
    "run_team_plan",
    "deliberate_team_plan",
    "scout",
    "task_control",
    "task_detail",
    "report_progress",
    "wait_for_gate",
    "budget_status",
    // Bounded context and discovery utilities.
    "read_tool_output",
    "tool_help",
    "tool_search",
];

/// The coding bundle. It deliberately excludes project-level orchestration,
/// planning, task control, research sources, and the GUI surfaces unless the
/// profile is coding. `delegate` is appended only for a Worker, never Labour.
pub const CODING_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "grep",
    "edit_file",
    "write_file",
    "find_files",
    "file_info",
    "read_files",
    "apply_patch",
    "shell",
    "process",
    "wait_for",
    "git",
    "repo_map",
    "find_symbol",
    "find_references",
    "code_diagnostics",
    "dependency_graph",
    "build_context",
    "lsp_query",
    "run_project_task",
    "fetch_url",
    "recall",
    "remember",
    "send_message",
    "read_mailbox",
    "publish_artifact",
    "read_artifact",
    "coordinate",
    "use_skill",
    "mcp",
    "read_tool_output",
    "wait_for_gate",
    "tool_help",
    "tool_search",
    "run_script",
];

/// The research bundle. Read, search, fetch, web, source, memory, code map, and
/// Git read operations only. No workspace writes, shell, process, or delegation.
pub const RESEARCH_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "grep",
    "find_files",
    "file_info",
    "read_files",
    "git",
    "repo_map",
    "find_symbol",
    "find_references",
    "dependency_graph",
    "build_context",
    "affected_tests",
    "fetch_url",
    "web_search",
    "list_sources",
    "search_sources",
    "read_source",
    "recall",
    "remember",
    "read_pdf",
    "read_image",
    "read_document",
    "archive_list",
    "media_info",
    "data_query",
    "use_skill",
    "read_tool_output",
    "wait_for_gate",
    "tool_help",
    "tool_search",
    "team_status",
    "send_message",
    "read_mailbox",
];

/// The verification bundle. Read/search/Git/shell/process/LSP/diagnostics and
/// the verdict surface. No write/edit/commit/merge/delegation schemas.
pub const VERIFICATION_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "grep",
    "find_files",
    "file_info",
    "read_files",
    "git",
    "repo_map",
    "find_symbol",
    "find_references",
    "dependency_graph",
    "build_context",
    "lsp_query",
    "code_diagnostics",
    "affected_tests",
    "shell",
    "process",
    "wait_for",
    "local_http",
    "run_project_task",
    "project_profile",
    "read_pdf",
    "read_image",
    "read_document",
    "archive_list",
    "media_info",
    "data_query",
    "read_tool_output",
    "wait_for_gate",
    "tool_help",
    "tool_search",
    "send_message",
    "read_mailbox",
    "team_status",
    "recall",
    "mcp",
    "budget_status",
    "task_detail",
    "submit_verdict",
];

/// The minimal bundle for a trivial one-file task. Six schemas, not sixty.
pub const MINIMAL_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "write_file",
    "edit_file",
    "shell",
    "read_tool_output",
];

pub const TOOL_BUNDLE_DEFINITIONS: &[ToolBundleDefinition] = &[
    ToolBundleDefinition {
        kind: ToolBundleKind::Leader,
        title: "Leader",
        summary: "Orchestration, planning, delegation, workspace, code, memory, artifacts, and team coordination.",
        target_limit: Some(LEADER_TOOL_LIMIT),
        tools: LEADER_TOOLS,
    },
    ToolBundleDefinition {
        kind: ToolBundleKind::LeaderOrchestrator,
        title: "Leader Orchestrator",
        summary: "Opt-in read-only orchestration: inspect, plan, delegate, review, coordinate, memory/sources, and inline artifacts. No shell, workspace writes, GUI, or remote writes.",
        target_limit: Some(LEADER_ORCHESTRATOR_TOOL_LIMIT),
        tools: LEADER_ORCHESTRATOR_TOOLS,
    },
    ToolBundleDefinition {
        kind: ToolBundleKind::Coding,
        title: "Coding",
        summary: "Workspace editing, shell/process, Git, code intelligence, tests, and coordination.",
        target_limit: Some(CODING_TOOL_LIMIT),
        tools: CODING_TOOLS,
    },
    ToolBundleDefinition {
        kind: ToolBundleKind::Research,
        title: "Research",
        summary: "Read-only exploration, web/source retrieval, memory, and code mapping.",
        target_limit: None,
        tools: RESEARCH_TOOLS,
    },
    ToolBundleDefinition {
        kind: ToolBundleKind::Verification,
        title: "Verification",
        summary: "Read-only inspection plus shell/tests, diagnostics, and the verdict surface.",
        target_limit: None,
        tools: VERIFICATION_TOOLS,
    },
    ToolBundleDefinition {
        kind: ToolBundleKind::Minimal,
        title: "Minimal",
        summary: "Trivial one-file read/write/shell task.",
        target_limit: Some(MINIMAL_TOOL_LIMIT),
        tools: MINIMAL_TOOLS,
    },
    ToolBundleDefinition {
        kind: ToolBundleKind::Full,
        title: "Full",
        summary: "Backward-compatible fallback when no task kind is known.",
        target_limit: None,
        tools: &[],
    },
];

/// Look up a static definition.
pub fn definition(kind: ToolBundleKind) -> &'static ToolBundleDefinition {
    TOOL_BUNDLE_DEFINITIONS
        .iter()
        .find(|definition| definition.kind == kind)
        .unwrap_or(&TOOL_BUNDLE_DEFINITIONS[TOOL_BUNDLE_DEFINITIONS.len() - 1])
}

/// Metadata for one tool name, or `None` when it is not in the catalog. A
/// missing entry means a tool is full-bundle-only; it is never a reason to
/// admit a name into a named bundle.
pub fn catalog_entry(name: &str) -> Option<&'static BundleToolSpec> {
    BUNDLE_TOOL_CATALOG.iter().find(|entry| entry.name == name)
}

/// Why a bundle was selected. The reason is persisted in prompt telemetry, so
/// operators can tell an intentional partition from a fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolBundleSelection {
    pub kind: ToolBundleKind,
    pub role: String,
    pub profile: String,
    pub task_kind: Option<String>,
    pub reason: &'static str,
    /// True when no task-kind partition applied and a deterministic role or
    /// profile default was selected instead. `reason` distinguishes a missing
    /// task kind from an unknown one, and from the last-resort unknown-role
    /// `Full` fallback. `fallback` never means "all available tools".
    pub fallback: bool,
}

impl ToolBundleSelection {
    pub fn new(
        kind: ToolBundleKind,
        role: impl Into<String>,
        profile: impl Into<String>,
        task_kind: Option<String>,
        reason: &'static str,
        fallback: bool,
    ) -> Self {
        Self {
            kind,
            role: role.into(),
            profile: profile.into(),
            task_kind,
            reason,
            fallback,
        }
    }

    pub fn payload(&self) -> Value {
        serde_json::json!({
            "bundle": self.kind.as_str(),
            "role": self.role,
            "profile": self.profile,
            "task_kind": self.task_kind,
            "reason": self.reason,
            "fallback": self.fallback,
        })
    }
}

/// Map a plan task `kind` to a bundle deterministically. The mapping is a
/// deliberate allowlist: unknown kinds return `None`, and the caller uses the
/// role/profile default from [`default_bundle_for_profile`] instead of `Full`.
pub fn task_kind_bundle(task_kind: &str) -> Option<ToolBundleKind> {
    let normalized = task_kind
        .trim()
        .to_ascii_lowercase()
        .replace([' ', '-'], "_");
    match normalized.as_str() {
        "implementation" | "implement" | "implementing" | "coding" | "code" | "edit" | "fix"
        | "bugfix" | "bug_fix" | "refactor" | "feature" | "test" | "testing" | "build"
        | "integration" | "integrate" => Some(ToolBundleKind::Coding),
        "verification" | "verify" | "review" | "audit" | "validate" | "validation" | "check"
        | "quality" | "quality_gate" => Some(ToolBundleKind::Verification),
        "research" | "investigate" | "investigation" | "discovery" | "explore" | "exploration"
        | "spike" | "analysis" | "analyze" | "design" | "docs" | "documentation" => {
            Some(ToolBundleKind::Research)
        }
        "minimal" | "trivial" | "typo" | "format" | "formatting" | "rename" | "comment"
        | "comments" | "lint" | "one_file" | "onefile" | "small" | "chore" => {
            Some(ToolBundleKind::Minimal)
        }
        _ => None,
    }
}

/// Explicit selection mode. The default is [`ToolBundleMode::Standard`], which
/// preserves the historical per-role partition. `LeaderOrchestrator` is an
/// opt-in surface for a Leader/Manager that only plans and delegates.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum ToolBundleMode {
    /// Existing role/task-kind selection.
    #[default]
    Standard,
    /// Read-only Leader/Manager orchestration partition. It applies only to
    /// Leader/Manager roles; every other role keeps its standard selection.
    LeaderOrchestrator,
}

impl ToolBundleMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::LeaderOrchestrator => "leader_orchestrator",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "standard" | "default" => Some(Self::Standard),
            "leader_orchestrator" | "orchestrator" => Some(Self::LeaderOrchestrator),
            _ => None,
        }
    }
}

/// Deterministic default when a Worker/Labour task kind is missing or unknown.
/// A known role never silently promotes to the `Full` catalog; the profile
/// picks the smallest surface that can still do the role's work.
pub fn default_bundle_for_profile(profile: &str) -> ToolBundleKind {
    match profile {
        PROFILE_CODING => ToolBundleKind::Coding,
        PROFILE_RESEARCH => ToolBundleKind::Research,
        PROFILE_VERIFICATION => ToolBundleKind::Verification,
        // Generic work is usually not code, so it gets the six-tool surface.
        PROFILE_GENERIC => ToolBundleKind::Minimal,
        _ => ToolBundleKind::Minimal,
    }
}

/// Role-aware default for a Worker/Labour run with no known task kind.
///
/// A Worker is a technical lead: it must be able to inspect, design, review,
/// and delegate Labour even when the plan did not label the task kind. The
/// generic/unknown profile therefore keeps the Coding surface for Workers;
/// Labour and every other role use the profile default. This is still a named
/// partition, never `Full`.
pub fn default_bundle_for_role_profile(role: &str, profile: &str) -> ToolBundleKind {
    let normalized_role = role.trim().to_ascii_lowercase();
    if normalized_role == ROLE_WORKER {
        return match profile.trim().to_ascii_lowercase().as_str() {
            PROFILE_RESEARCH => ToolBundleKind::Research,
            PROFILE_VERIFICATION => ToolBundleKind::Verification,
            _ => ToolBundleKind::Coding,
        };
    }
    default_bundle_for_profile(profile)
}

/// Choose the bundle for one run. Role decides the surface family; task kind
/// only partitions Worker/Labour work. A Leader remains Leader for every task,
/// and read-only roles never inherit a writable bundle.
///
/// A missing or unknown Worker/Labour task kind falls back to the role-aware
/// deterministic default ([`default_bundle_for_role_profile`]), not to `Full`.
/// The
/// selection keeps `fallback = true` and a distinct reason so telemetry shows
/// that the run is not task-partitioned.
///
/// Tradeoff: the default is smaller and more cache-stable than the whole
/// registry, but it is not tuned to the task. A run that needs a tool outside
/// the partition can still discover it through `tool_search`; promotion is
/// explicit and turn-boundary scoped. That is preferable to paying for the
/// full catalog on every unknown kind, and it never silently widens the
/// advertised surface back to `Full`.
pub fn select_bundle(role: &str, profile: &str, task_kind: Option<&str>) -> ToolBundleSelection {
    let role = role.trim().to_ascii_lowercase();
    let profile = profile.trim().to_ascii_lowercase();
    let task_kind = task_kind
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .map(|kind| kind.to_string());
    match role.as_str() {
        ROLE_LEADER | ROLE_MANAGER => ToolBundleSelection::new(
            ToolBundleKind::Leader,
            role,
            profile,
            task_kind,
            "role_leader",
            false,
        ),
        ROLE_VERIFIER => ToolBundleSelection::new(
            ToolBundleKind::Verification,
            role,
            profile,
            task_kind,
            "role_verifier",
            false,
        ),
        ROLE_SCOUT => ToolBundleSelection::new(
            ToolBundleKind::Research,
            role,
            profile,
            task_kind,
            "role_scout_read_only",
            false,
        ),
        ROLE_WORKER | ROLE_LABOUR => match task_kind.as_deref() {
            Some(kind) => match task_kind_bundle(kind) {
                Some(bundle) => ToolBundleSelection::new(
                    bundle,
                    role,
                    profile,
                    Some(kind.to_string()),
                    "task_kind",
                    false,
                ),
                None => ToolBundleSelection::new(
                    default_bundle_for_role_profile(&role, &profile),
                    role,
                    profile,
                    Some(kind.to_string()),
                    "task_kind_unknown_role_default",
                    true,
                ),
            },
            None => ToolBundleSelection::new(
                default_bundle_for_role_profile(&role, &profile),
                role,
                profile,
                None,
                "no_task_kind_role_default",
                true,
            ),
        },
        _ => ToolBundleSelection::new(
            ToolBundleKind::Full,
            role,
            profile,
            task_kind,
            "unknown_role_full",
            true,
        ),
    }
}

/// Role/task-kind selection with an explicit mode. `Standard` is exactly
/// [`select_bundle`]. `LeaderOrchestrator` replaces the Leader/Manager surface
/// with [`LEADER_ORCHESTRATOR_TOOLS`]; other roles ignore the mode so a
/// Worker/Verifier/Scout can never be promoted or downgraded by it.
pub fn select_bundle_with_mode(
    role: &str,
    profile: &str,
    task_kind: Option<&str>,
    mode: ToolBundleMode,
) -> ToolBundleSelection {
    if mode == ToolBundleMode::Standard {
        return select_bundle(role, profile, task_kind);
    }
    let normalized_role = role.trim().to_ascii_lowercase();
    if !matches!(normalized_role.as_str(), ROLE_LEADER | ROLE_MANAGER) {
        return select_bundle(role, profile, task_kind);
    }
    ToolBundleSelection::new(
        ToolBundleKind::LeaderOrchestrator,
        normalized_role,
        profile.trim().to_ascii_lowercase(),
        task_kind
            .map(str::trim)
            .filter(|kind| !kind.is_empty())
            .map(str::to_string),
        "mode_leader_orchestrator",
        false,
    )
}

/// The exact advertised name list for a bundle, role, and profile before it is
/// intersected with the schemas the runtime actually built. Output is sorted so
/// membership is reproducible. `Full` returns an empty list: its membership is
/// "everything currently available", which the freeze step resolves.
pub fn bundle_tool_names(kind: ToolBundleKind, role: &str, profile: &str) -> Vec<&'static str> {
    if kind == ToolBundleKind::Full {
        return Vec::new();
    }
    let role = role.trim().to_ascii_lowercase();
    let profile = profile.trim().to_ascii_lowercase();
    let mut names = definition(kind).tools.to_vec();
    match kind {
        ToolBundleKind::Leader => {
            if role == ROLE_MANAGER {
                // Managers are read-only for workspace tools but own the
                // delegation/coordination surface: Worker batches, ACP
                // delegation, Scout, and blocker/task control.
                names.push("delegate_many");
                // The timer tool is Leader-only; Manager keeps the read-only
                // orchestration surface otherwise.
                names.retain(|name| {
                    !matches!(
                        *name,
                        "timer" | "revise_team_plan" | "effect_guide" | "effect_reconcile"
                    )
                });
            }
            if profile == PROFILE_CODING {
                names.push("browser");
                names.push("computer");
            }
        }
        ToolBundleKind::LeaderOrchestrator => {
            // Orchestrator mode is read-only by construction, so profile never
            // adds GUI tools. Managers still get the parallel Worker batch.
            if role == ROLE_MANAGER {
                names.push("delegate_many");
                // The timer tool is Leader-only; Manager keeps the read-only
                // orchestration surface otherwise.
                names.retain(|name| {
                    !matches!(
                        *name,
                        "timer" | "revise_team_plan" | "effect_guide" | "effect_reconcile"
                    )
                });
            }
        }
        ToolBundleKind::Coding => {
            // A Worker may delegate Labour; Labour itself is a leaf. This is
            // the only role-conditional delegation in the coding bundle.
            if role == ROLE_WORKER {
                names.push("delegate");
            }
            if profile == PROFILE_CODING {
                names.push("browser");
                names.push("computer");
            }
            if role != ROLE_WORKER {
                names.retain(|name| *name != "wait_for_gate");
            }
        }
        ToolBundleKind::Research => {
            // Scout is the only research-family role allowed to inspect
            // compiler diagnostics; a research Worker has no such policy.
            if role == ROLE_SCOUT {
                names.push("code_diagnostics");
                names.retain(|name| *name != "wait_for_gate");
            } else if role != ROLE_WORKER {
                names.retain(|name| *name != "wait_for_gate");
            }
        }
        ToolBundleKind::Verification => {
            if role != ROLE_WORKER {
                names.retain(|name| *name != "wait_for_gate");
            }
        }
        ToolBundleKind::Minimal | ToolBundleKind::Full => {}
    }
    // Read-only roles never even request write, shell, process, or delegation
    // schemas. Role policy remains the enforcement point, but pruning the
    // request here keeps `omitted` diagnostics and the read-only CLI view
    // honest instead of listing tools the role can never execute.
    names.retain(|name| !forbidden_for_read_only_role(&role, name));
    names.sort_unstable();
    names.dedup();
    names
}

fn forbidden_for_read_only_role(role: &str, name: &str) -> bool {
    let Some(spec) = catalog_entry(name) else {
        return false;
    };
    match role {
        ROLE_MANAGER => {
            // Managers own authority operations (Worker/ACP delegation,
            // delegation batches, Scout, task control) but never workspace
            // writes, shell, process, or GUI execution.
            spec.workspace_write || matches!(name, "shell" | "process" | "browser" | "computer")
        }
        ROLE_SCOUT => {
            spec.workspace_write
                || spec.delegation
                || matches!(
                    name,
                    "shell" | "process" | "browser" | "computer" | "use_skill"
                )
        }
        ROLE_VERIFIER => {
            spec.delegation
                || matches!(
                    name,
                    "write_file"
                        | "edit_file"
                        | "apply_patch"
                        | "file_manage"
                        | "archive_extract"
                        | "media_transcode"
                        | "publish_artifact_file"
                        | "remember"
                        | "todo_write"
                        | "submit_team_plan"
                        | "run_team_plan"
                        | "deliberate_team_plan"
                        | "delegate_many"
                        | "delegate_acp"
                )
        }
        _ => false,
    }
}

/// Metadata for every tool an explicit bundle would request. Keeps the CLI
/// surface readable without shipping full schemas.
pub fn bundle_tool_specs(
    kind: ToolBundleKind,
    role: &str,
    profile: &str,
) -> Vec<&'static BundleToolSpec> {
    bundle_tool_names(kind, role, profile)
        .into_iter()
        .filter_map(catalog_entry)
        .collect()
}

/// Per-category summary used by the read-only CLI and protocol surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolBundleCategoryCount {
    pub category: &'static str,
    pub tools: usize,
    pub schema_bytes: u64,
}

/// A warning produced while freezing a bundle. Warnings are diagnostic only and
/// never mutate permissions or schemas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolBundleWarning {
    pub code: &'static str,
    pub message: String,
}

impl ToolBundleWarning {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn payload(&self) -> Value {
        serde_json::json!({"code": self.code, "message": self.message})
    }
}

/// The frozen, canonical tool prefix for one run.
#[derive(Debug, Clone)]
pub struct FrozenToolBundle {
    pub selection: ToolBundleSelection,
    /// Built-in schemas in advertised order (sorted by name).
    pub builtin_tools: Vec<ToolSchema>,
    /// Dynamic MCP schemas appended once, sorted by name.
    pub mcp_tools: Vec<ToolSchema>,
    /// Final advertised list: built-ins followed by MCP tools, both sorted and
    /// deduplicated. Provider requests and hashes use this order.
    pub tools: Vec<ToolSchema>,
    /// Sorted unique names requested by the named bundle before resolution.
    pub requested: Vec<String>,
    /// Requested names that the runtime did not produce (for example a
    /// delegation schema withheld by `allow_delegation`).
    pub omitted: Vec<String>,
    pub warnings: Vec<ToolBundleWarning>,
    pub bundle_hash: String,
    pub tools_hash: String,
    pub target_limit: Option<usize>,
}

impl FrozenToolBundle {
    pub fn kind(&self) -> ToolBundleKind {
        self.selection.kind
    }

    pub fn tool_names(&self) -> Vec<String> {
        self.tools.iter().map(|tool| tool.name.clone()).collect()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.tools.iter().any(|tool| tool.name == name)
    }

    pub fn tool_count(&self) -> usize {
        self.tools.len()
    }

    pub fn builtin_count(&self) -> usize {
        self.builtin_tools.len()
    }

    pub fn mcp_count(&self) -> usize {
        self.mcp_tools.len()
    }

    pub fn within_target(&self) -> Option<bool> {
        self.target_limit
            .map(|limit| self.builtin_tools.len() <= limit)
    }

    /// Exact canonical schema bytes for the final advertised list. This is the
    /// provider-facing prefix size before a specific adapter applies its own
    /// framing.
    pub fn schema_bytes(&self) -> u64 {
        canonical_tools_json(&self.tools).len() as u64
    }

    /// Character/4 schema-token estimate. Diagnostic only; context limits use
    /// the agent-loop estimator.
    pub fn estimated_tokens(&self) -> u64 {
        self.schema_bytes() / 4
    }

    /// Category for an advertised tool. Dynamic MCP schemas are labeled `mcp`
    /// even though they are not in the static catalog.
    pub fn category_for(&self, name: &str) -> &'static str {
        if self.mcp_tools.iter().any(|tool| tool.name == name) {
            "mcp"
        } else {
            catalog_entry(name)
                .map(|entry| entry.category.as_str())
                .unwrap_or("unbundled")
        }
    }

    /// Deterministic category histogram. Categories are sorted by name; tool
    /// counts and canonical schema bytes sum to the advertised list.
    pub fn category_counts(&self) -> Vec<ToolBundleCategoryCount> {
        let mut counts: BTreeMap<&'static str, (usize, u64)> = BTreeMap::new();
        for tool in &self.tools {
            let category = self.category_for(&tool.name);
            let entry = counts.entry(category).or_insert((0, 0));
            entry.0 += 1;
            entry.1 += canonical_tool_json(tool).len() as u64;
        }
        counts
            .into_iter()
            .map(
                |(category, (tools, schema_bytes))| ToolBundleCategoryCount {
                    category,
                    tools,
                    schema_bytes,
                },
            )
            .collect()
    }

    /// Prompt-prefix telemetry. No schema text or session data is included.
    pub fn telemetry_payload(&self) -> Value {
        serde_json::json!({
            "tool_bundle": self.selection.kind.as_str(),
            "tool_bundle_hash": self.bundle_hash,
            "tool_bundle_tools_hash": self.tools_hash,
            "tool_bundle_tool_count": self.builtin_tools.len(),
            "tool_bundle_mcp_count": self.mcp_tools.len(),
            "tool_bundle_total_tool_count": self.tools.len(),
            "tool_bundle_schema_bytes": self.schema_bytes(),
            "tool_bundle_tokens_estimate": self.estimated_tokens(),
            "tool_bundle_target_limit": self.target_limit,
            "tool_bundle_within_target": self.within_target(),
            "tool_bundle_fallback": self.selection.fallback,
            "tool_bundle_reason": self.selection.reason,
            "tool_bundle_role": self.selection.role,
            "tool_bundle_profile": self.selection.profile,
            "tool_bundle_task_kind": self.selection.task_kind,
            "tool_bundle_omitted": self.omitted,
            "tool_bundle_warnings": self.warnings.iter().map(ToolBundleWarning::payload).collect::<Vec<_>>(),
            "tool_bundle_frozen": true,
        })
    }

    /// Durable per-run manifest for `context.tool_bundle`. It contains names,
    /// categories, flags, and per-tool schema hashes, but never description or
    /// parameter text. The list is bounded by the bundle caps.
    pub fn manifest_payload(&self) -> Value {
        let tools = self
            .tools
            .iter()
            .map(|tool| {
                let spec = catalog_entry(&tool.name);
                serde_json::json!({
                    "name": tool.name,
                    "category": self.category_for(&tool.name),
                    "workspace_write": spec.map(|spec| spec.workspace_write).unwrap_or(false),
                    "delegation": spec.map(|spec| spec.delegation).unwrap_or(false),
                    "schema_hash": tool_schema_hash(tool),
                })
            })
            .collect::<Vec<_>>();
        serde_json::json!({
            "bundle": self.selection.kind.as_str(),
            "bundle_hash": self.bundle_hash,
            "tools_hash": self.tools_hash,
            "role": self.selection.role,
            "profile": self.selection.profile,
            "task_kind": self.selection.task_kind,
            "reason": self.selection.reason,
            "fallback": self.selection.fallback,
            "builtin_count": self.builtin_tools.len(),
            "mcp_count": self.mcp_tools.len(),
            "total_count": self.tools.len(),
            "schema_bytes": self.schema_bytes(),
            "tokens_estimate": self.estimated_tokens(),
            "target_limit": self.target_limit,
            "within_target": self.within_target(),
            "omitted": self.omitted,
            "warnings": self.warnings.iter().map(ToolBundleWarning::payload).collect::<Vec<_>>(),
            "tools": tools,
            "frozen": true,
        })
    }

    /// Human/CLI summary without schema bodies.
    pub fn summary_payload(&self, include_tools: bool) -> Value {
        let tools = if include_tools {
            self.tools
                .iter()
                .map(|tool| {
                    let spec = catalog_entry(&tool.name);
                    serde_json::json!({
                        "name": tool.name,
                        "category": self.category_for(&tool.name),
                        "workspace_write": spec.map(|spec| spec.workspace_write).unwrap_or(false),
                        "delegation": spec.map(|spec| spec.delegation).unwrap_or(false),
                        "schema_hash": tool_schema_hash(tool),
                        "description_chars": tool.description.chars().count(),
                        "parameter_fields": tool.parameters
                            .get("properties")
                            .and_then(Value::as_object)
                            .map_or(0, Map::len),
                    })
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        serde_json::json!({
            "bundle": self.selection.kind.as_str(),
            "title": definition(self.selection.kind).title,
            "role": self.selection.role,
            "profile": self.selection.profile,
            "task_kind": self.selection.task_kind,
            "reason": self.selection.reason,
            "fallback": self.selection.fallback,
            "bundle_hash": self.bundle_hash,
            "tools_hash": self.tools_hash,
            "builtin_count": self.builtin_tools.len(),
            "mcp_count": self.mcp_tools.len(),
            "total_count": self.tools.len(),
            "schema_bytes": self.schema_bytes(),
            "estimated_tokens": self.estimated_tokens(),
            "target_limit": self.target_limit,
            "within_target": self.within_target(),
            "requested": self.requested,
            "omitted": self.omitted,
            "warnings": self.warnings.iter().map(ToolBundleWarning::payload).collect::<Vec<_>>(),
            "tools": tools,
        })
    }
}

/// Recursively canonicalize a JSON value by sorting object keys. Arrays keep
/// their order; tool parameter arrays are semantically ordered.
fn canonical_value(value: &Value) -> Value {
    match value {
        Value::Object(object) => {
            let sorted: BTreeMap<&str, Value> = object
                .iter()
                .map(|(key, value)| (key.as_str(), canonical_value(value)))
                .collect();
            let mut canonical = Map::new();
            for (key, value) in sorted {
                canonical.insert(key.to_string(), value);
            }
            Value::Object(canonical)
        }
        Value::Array(values) => Value::Array(values.iter().map(canonical_value).collect()),
        other => other.clone(),
    }
}

/// Wire shape of one canonical tool. Field order is declaration order and is
/// part of the prefix identity.
#[derive(Debug, Serialize)]
struct CanonicalTool<'a> {
    name: &'a str,
    description: &'a str,
    parameters: Value,
}

fn canonical_tool<'a>(tool: &'a ToolSchema, parameters: Value) -> CanonicalTool<'a> {
    CanonicalTool {
        name: &tool.name,
        description: &tool.description,
        parameters,
    }
}

/// Canonical JSON for one tool schema. Useful for a bounded per-tool hash with
/// no session data.
pub fn canonical_tool_json(tool: &ToolSchema) -> String {
    let canonical = canonical_tool(tool, canonical_value(&tool.parameters));
    serde_json::to_string(&canonical).unwrap_or_else(|_| "{}".to_string())
}

/// Canonical JSON for a tool list. The input is sorted by name and
/// deduplicated by first occurrence; callers should not rely on input order.
pub fn canonical_tools_json(tools: &[ToolSchema]) -> String {
    let mut sorted: Vec<&ToolSchema> = tools.iter().collect();
    sorted.sort_by(|left, right| left.name.cmp(&right.name));
    let mut seen = BTreeSet::new();
    let canonical = sorted
        .into_iter()
        .filter(|tool| seen.insert(tool.name.as_str()))
        .map(|tool| canonical_tool(tool, canonical_value(&tool.parameters)))
        .collect::<Vec<_>>();
    serde_json::to_string(&canonical).unwrap_or_else(|_| "[]".to_string())
}

/// SHA-256 of [`canonical_tools_json`].
pub fn canonical_tools_hash(tools: &[ToolSchema]) -> String {
    crate::sha256_hex(canonical_tools_json(tools).as_bytes())
}

/// SHA-256 of one canonical tool schema.
pub fn tool_schema_hash(tool: &ToolSchema) -> String {
    crate::sha256_hex(canonical_tool_json(tool).as_bytes())
}

/// Bundle identity hash. It includes the format version and the selection
/// identity so two different partitions that happen to share a schema for one
/// role still have distinct prefix bytes.
pub fn bundle_hash(selection: &ToolBundleSelection, builtin_tools: &[ToolSchema]) -> String {
    let schema = canonical_tools_json(builtin_tools);
    crate::sha256_hex(
        format!(
            "{TOOL_BUNDLE_VERSION}\n{}\n{}\n{}\n{}\n{}",
            selection.kind.as_str(),
            selection.role,
            selection.profile,
            selection.task_kind.as_deref().unwrap_or(""),
            schema
        )
        .as_bytes(),
    )
}

/// Identity hash of a bundle's advertised **membership**, independent of the
/// dynamic schema bytes. Runtime pinning uses this to detect that a plan or run
/// was created under a different tool partition without forcing a provider or
/// MCP schema read during resume. The exact frozen schema bytes are still
/// recorded in `context.prompt_prefix` as `tools_hash`.
pub fn bundle_contract_hash(selection: &ToolBundleSelection) -> String {
    let names = bundle_tool_names(selection.kind, &selection.role, &selection.profile);
    crate::sha256_hex(
        format!(
            "vp.tool_bundle_contract/v1\n{TOOL_BUNDLE_VERSION}\n{}\n{}\n{}\n{}\n{}\n{}",
            selection.kind.as_str(),
            selection.role,
            selection.profile,
            selection.task_kind.as_deref().unwrap_or(""),
            selection.fallback,
            names.join(",")
        )
        .as_bytes(),
    )
}

/// Rough schema-token estimate used only for reporting. The agent loop keeps
/// its own estimator for hard context limits.
pub fn estimate_tool_tokens(tools: &[ToolSchema]) -> u64 {
    (canonical_tools_json(tools).chars().count() as u64) / 4
}

fn sort_tools(tools: Vec<ToolSchema>) -> Vec<ToolSchema> {
    let mut tools = tools;
    tools.sort_by(|left, right| left.name.cmp(&right.name));
    tools
}

fn dedup_tools(tools: Vec<ToolSchema>) -> Vec<ToolSchema> {
    let mut seen = BTreeSet::new();
    tools
        .into_iter()
        .filter(|tool| seen.insert(tool.name.clone()))
        .collect()
}

fn read_only_role(role: &str) -> bool {
    matches!(role, ROLE_MANAGER | ROLE_VERIFIER | ROLE_SCOUT)
}

/// Freeze one bundle for the run.
///
/// `available` is the complete schema set the runtime built for the role,
/// including special tools. `mcp` is the already server/tool-sorted dynamic
/// list. Named bundles keep only their explicit names; `Full` keeps everything.
/// The result is sorted, deduplicated, and hashed exactly once.
pub fn freeze(
    selection: ToolBundleSelection,
    available: Vec<ToolSchema>,
    mcp: Vec<ToolSchema>,
) -> FrozenToolBundle {
    let kind = selection.kind;
    let requested = if kind.is_partitioned() {
        bundle_tool_names(kind, &selection.role, &selection.profile)
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut warnings = Vec::new();
    let (builtin_tools, omitted) = if kind.is_partitioned() {
        let requested_set: BTreeSet<&str> = requested.iter().map(String::as_str).collect();
        let mut selected = Vec::new();
        let mut present = BTreeSet::new();
        for tool in available {
            if requested_set.contains(tool.name.as_str()) {
                present.insert(tool.name.clone());
                selected.push(tool);
            }
        }
        let omitted = requested
            .iter()
            .filter(|name| !present.contains(name.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        (sort_tools(selected), omitted)
    } else {
        (sort_tools(available), Vec::new())
    };

    if !omitted.is_empty() {
        warnings.push(ToolBundleWarning::new(
            "tool_bundle_omitted",
            format!(
                "requested tools are not available for this role/profile: {}",
                omitted.join(", ")
            ),
        ));
    }

    let builtin_tools = dedup_tools(builtin_tools);
    if builtin_tools.is_empty() {
        warnings.push(ToolBundleWarning::new(
            "tool_bundle_empty",
            "the selected bundle produced no schemas; check role policy and bundle constants",
        ));
    }

    if let Some(limit) = kind.target_limit()
        && builtin_tools.len() > limit
    {
        warnings.push(ToolBundleWarning::new(
            "tool_bundle_over_target",
            format!(
                "bundle '{}' has {} built-in tools, above the target of {limit}",
                kind.as_str(),
                builtin_tools.len()
            ),
        ));
    }

    let mut mcp_tools = if kind.allows_dynamic_mcp() {
        sort_tools(mcp)
    } else {
        if !mcp.is_empty() {
            warnings.push(ToolBundleWarning::new(
                "tool_bundle_mcp_excluded",
                "the minimal bundle deliberately excludes dynamic MCP schemas",
            ));
        }
        Vec::new()
    };
    mcp_tools.truncate(MAX_BUNDLE_MCP_TOOLS);

    // A dynamic tool must never shadow a built-in schema or another dynamic
    // name. Sorting first makes the winner deterministic across runs.
    let builtin_names: BTreeSet<String> =
        builtin_tools.iter().map(|tool| tool.name.clone()).collect();
    let mut seen = builtin_names;
    mcp_tools.retain(|tool| seen.insert(tool.name.clone()));
    let mut tools = builtin_tools.clone();
    tools.extend(mcp_tools.iter().cloned());

    for tool in &tools {
        if forbidden_for_read_only_role(&selection.role, &tool.name) {
            warnings.push(ToolBundleWarning::new(
                "tool_bundle_read_only_violation",
                format!(
                    "read-only role '{}' would receive tool '{}'",
                    selection.role, tool.name
                ),
            ));
        }
    }
    if kind.is_partitioned() {
        let catalog_names: BTreeSet<&str> =
            BUNDLE_TOOL_CATALOG.iter().map(|entry| entry.name).collect();
        let missing = tools
            .iter()
            .filter(|tool| !catalog_names.contains(tool.name.as_str()))
            .map(|tool| tool.name.clone())
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            warnings.push(ToolBundleWarning::new(
                "tool_bundle_unclassified",
                format!(
                    "selected tools without bundle metadata: {}",
                    missing.join(", ")
                ),
            ));
        }
    }

    let target_limit = kind.target_limit();
    let bundle_hash = bundle_hash(&selection, &builtin_tools);
    let tools_hash = canonical_tools_hash(&tools);
    FrozenToolBundle {
        selection,
        builtin_tools,
        mcp_tools,
        tools,
        requested,
        omitted,
        warnings,
        bundle_hash,
        tools_hash,
        target_limit,
    }
}

/// A static catalog row for the read-only CLI surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolBundleCatalogEntry {
    pub kind: ToolBundleKind,
    pub title: &'static str,
    pub summary: &'static str,
    pub target_limit: Option<usize>,
    /// Requested count for the representative role/profile, before runtime
    /// filtering.
    pub requested_count: usize,
    pub representative_role: &'static str,
    pub representative_profile: &'static str,
    pub allows_dynamic_mcp: bool,
}

/// Bundle catalog with a representative role/profile per kind. This is a
/// static planning view; `session.tool_bundle` reports the actual runtime set.
pub fn catalog_entries() -> Vec<ToolBundleCatalogEntry> {
    TOOL_BUNDLE_DEFINITIONS
        .iter()
        .map(|definition| {
            let (role, profile) = match definition.kind {
                ToolBundleKind::Leader => (ROLE_LEADER, PROFILE_GENERIC),
                ToolBundleKind::LeaderOrchestrator => (ROLE_LEADER, PROFILE_GENERIC),
                ToolBundleKind::Coding => (ROLE_WORKER, PROFILE_CODING),
                ToolBundleKind::Research => (ROLE_WORKER, PROFILE_RESEARCH),
                ToolBundleKind::Verification => (ROLE_VERIFIER, PROFILE_VERIFICATION),
                ToolBundleKind::Minimal => (ROLE_WORKER, PROFILE_CODING),
                ToolBundleKind::Full => (ROLE_WORKER, PROFILE_CODING),
            };
            let requested_count = if definition.kind == ToolBundleKind::Full {
                0
            } else {
                bundle_tool_names(definition.kind, role, profile).len()
            };
            ToolBundleCatalogEntry {
                kind: definition.kind,
                title: definition.title,
                summary: definition.summary,
                target_limit: definition.target_limit,
                requested_count,
                representative_role: role,
                representative_profile: profile,
                allows_dynamic_mcp: definition.kind.allows_dynamic_mcp(),
            }
        })
        .collect()
}

/// Audit the static matrix. Production calls this only in tests and in the
/// read-only bundle surface; a failure is a programming error, not a runtime
/// permission decision.
pub fn audit_matrix() -> Vec<ToolBundleWarning> {
    let mut warnings = Vec::new();
    let mut catalog = BTreeSet::new();
    for entry in BUNDLE_TOOL_CATALOG {
        if !catalog.insert(entry.name) {
            warnings.push(ToolBundleWarning::new(
                "tool_bundle_catalog_duplicate",
                format!("duplicate catalog entry '{}'", entry.name),
            ));
        }
    }
    for definition in TOOL_BUNDLE_DEFINITIONS {
        if definition.kind == ToolBundleKind::Full {
            continue;
        }
        let mut seen = BTreeSet::new();
        for name in definition.tools {
            if !seen.insert(*name) {
                warnings.push(ToolBundleWarning::new(
                    "tool_bundle_definition_duplicate",
                    format!(
                        "bundle '{}' lists '{}' more than once",
                        definition.kind.as_str(),
                        name
                    ),
                ));
            }
            if !catalog.contains(name) {
                warnings.push(ToolBundleWarning::new(
                    "tool_bundle_definition_unknown",
                    format!(
                        "bundle '{}' references uncatalogued tool '{}'",
                        definition.kind.as_str(),
                        name
                    ),
                ));
            }
        }
        for (role, profile) in [
            (ROLE_LEADER, PROFILE_GENERIC),
            (ROLE_LEADER, PROFILE_CODING),
            (ROLE_MANAGER, PROFILE_CODING),
            (ROLE_WORKER, PROFILE_CODING),
            (ROLE_WORKER, PROFILE_RESEARCH),
            (ROLE_WORKER, PROFILE_VERIFICATION),
            (ROLE_LABOUR, PROFILE_CODING),
            (ROLE_VERIFIER, PROFILE_VERIFICATION),
            (ROLE_SCOUT, PROFILE_RESEARCH),
        ] {
            let names = bundle_tool_names(definition.kind, role, profile);
            if let Some(limit) = definition.target_limit
                && names.len() > limit
            {
                warnings.push(ToolBundleWarning::new(
                    "tool_bundle_definition_over_target",
                    format!(
                        "bundle '{}' for {role}/{profile} requests {} tools, target {limit}",
                        definition.kind.as_str(),
                        names.len()
                    ),
                ));
            }
            for name in &names {
                if read_only_role(role) && forbidden_for_read_only_role(role, name) {
                    warnings.push(ToolBundleWarning::new(
                        "tool_bundle_definition_read_only_violation",
                        format!(
                            "bundle '{}' requests write/delegation tool '{}' for read-only role {role}",
                            definition.kind.as_str(),
                            name
                        ),
                    ));
                }
            }
        }
    }
    warnings
}

/// Count of distinct tools covered by the static catalog. Used by tests and the
/// diagnostics surface to catch a forgotten entry.
pub fn catalog_size() -> usize {
    BUNDLE_TOOL_CATALOG.len()
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
