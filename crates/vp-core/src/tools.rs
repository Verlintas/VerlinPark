use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use globset::{Glob, GlobSet, GlobSetBuilder};
use ignore::WalkBuilder;
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};

use crate::tooling::diff::render_diff;
use crate::tooling::fs::{atomic_write, sha256_hex, utf8_line_count};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::timeout;
use vp_providers::ToolSchema;

pub(crate) const MAX_TOOL_OUTPUT: usize = vp_protocol::types::AUTHORITATIVE_TEXT_MAX_CHARS;
/// Files above this size are not loaded into memory by read_file. The agent can
/// use shell tools (head/sed/grep) for targeted reads instead.
const MAX_READ_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// grep skips very large files rather than allocating their full contents.
const MAX_GREP_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Per-stream cap for shell output. The process is not killed when it exceeds
/// the cap; the remainder is drained and discarded so a chatty build cannot
/// block on a full pipe or exhaust daemon memory.
const MAX_SHELL_STREAM_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ToolContext {
    pub root: PathBuf,
    /// The repository the session was opened from. Used only to validate that
    /// shell Git metadata belongs to this project.
    pub project_root: PathBuf,
    /// Runtime-owned scratch space for shell caches and temporary files.
    pub sandbox_root: PathBuf,
    /// Credential/state paths that shell commands must not read.
    pub secret_roots: Vec<PathBuf>,
    /// Whether shell commands may open network connections.
    pub network_allowed: bool,
    /// The user's home directory, used by the optional home read jail.
    pub home: PathBuf,
    /// Deny reads under home except worktree/scratch/Git metadata/toolchains.
    pub restrict_home: bool,
    /// Deny reads under the home parent (normally `/Users`) and `/Volumes`
    /// outside the worktree/scratch/Git metadata/toolchain allowlist.
    pub read_jail: bool,
    /// The branch this agent is allowed to advance through Git metadata writes.
    /// `None` grants no common-ref writes.
    pub git_branch: Option<String>,
    /// Explicit remote workspace access for `remote_*` tools. `None` means the
    /// project has a local execution host; remote tools fail instead of
    /// falling back to local paths.
    pub remote: Option<Arc<crate::remote::RemoteToolAccess>>,
    /// The session this tool call belongs to. Durable process supervision is
    /// session-scoped; tools that do not run inside a session leave this unset.
    pub session_id: Option<String>,
    /// The agent that owns this tool call, when it belongs to a run.
    pub agent_id: Option<String>,
    /// The plan task that owns this tool call, when it belongs to one.
    pub task_id: Option<String>,
    /// Daemon-owned durable process supervisor. `None` only in contexts that
    /// cannot create durable processes (for example a one-shot integration
    /// command or an isolated tool unit test).
    pub process_supervisor: Option<Arc<crate::process_supervisor::ProcessSupervisor>>,
    /// Project-scoped test-result cache. `None` in isolated tool tests, the
    /// deterministic Integrator command, and any context that must never reuse
    /// an executed result.
    pub test_cache: Option<Arc<crate::test_cache::TestCacheAccess>>,
}

#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
    /// Optional machine-readable result for the event stream and UI. The
    /// provider still receives `content`; tools must keep that rendering
    /// concise and actionable.
    pub structured: Option<Value>,
    /// Uniform failure contract. Present for every `is_error` output; unknown
    /// errors are normalized to `TOOL_FAILED` at dispatch time.
    pub failure: Option<crate::tooling::errors::ToolFailure>,
    /// Daemon-owned handle created when the full output was spilled. It is
    /// never a workspace path and is only resolvable through the store.
    pub output_ref: Option<String>,
    /// True when `content` is a bounded preview rather than the full result.
    pub truncated: bool,
    /// Exact full result size before provider-facing shaping.
    pub total_bytes: u64,
    /// Number of bytes retained in `content` as the preview body.
    pub preview_bytes: u64,
    /// Number of logical lines in the full result.
    pub lines: u64,
    /// Tools that truncate internally can preserve the pre-truncation text
    /// here. The shaper consumes it and never exposes it to a provider or
    /// event.
    pub full_content: Option<String>,
}

impl ToolOutput {
    pub fn ok(content: impl Into<String>) -> Self {
        Self::new(content, false, None)
    }

    /// Legacy error constructor. It now emits a uniform `TOOL_FAILED` failure:
    /// unknown errors are not silently retryable and the provider sees the same
    /// stable prefix as coded failures.
    pub fn error(content: impl Into<String>) -> Self {
        Self::from_failure(crate::tooling::errors::ToolFailure::new(
            crate::tooling::errors::ToolErrorCode::TOOL_FAILED,
            content,
        ))
    }

    pub fn ok_structured(content: impl Into<String>, structured: Value) -> Self {
        Self::new(content, false, Some(structured))
    }

    pub fn error_structured(content: impl Into<String>, structured: Value) -> Self {
        let failure =
            crate::tooling::errors::ToolFailure::from_structured(content.into(), &structured, None);
        let enriched = failure.enrich_structured(&structured);
        Self::from_failure_with_structured(failure, enriched)
    }

    /// Construct a failure from the stable catalog. The provider text is
    /// rendered from the same object that enters `structured`.
    pub fn error_coded(
        tool: &str,
        code: crate::tooling::errors::ToolErrorCode,
        message: impl Into<String>,
    ) -> Self {
        Self::from_failure(crate::tooling::errors::ToolFailure::new(code, message).with_tool(tool))
    }

    /// Construct a failure from a fully populated contract object.
    pub fn error_failure(failure: crate::tooling::errors::ToolFailure) -> Self {
        Self::from_failure(failure)
    }

    pub fn with_failure_hint(mut self, hint: impl Into<String>) -> Self {
        if let Some(failure) = self.failure.take() {
            let rendered_only = self.content == failure.render();
            self.apply_failure_update(rendered_only, failure.with_hint(hint));
        }
        self
    }

    pub fn with_failure_retryable(mut self, retryable: bool) -> Self {
        if let Some(failure) = self.failure.take() {
            let rendered_only = self.content == failure.render();
            self.apply_failure_update(rendered_only, failure.with_retryable(retryable));
        }
        self
    }

    pub fn with_failure_evidence(mut self, evidence: impl Into<String>) -> Self {
        if let Some(failure) = self.failure.take() {
            let rendered_only = self.content == failure.render();
            self.apply_failure_update(rendered_only, failure.with_evidence(evidence));
        }
        self
    }

    pub fn with_failure_action(mut self, action: impl Into<String>) -> Self {
        if let Some(failure) = self.failure.take() {
            let rendered_only = self.content == failure.render();
            self.apply_failure_update(rendered_only, failure.with_action(action));
        }
        self
    }

    /// Mark an already-built non-zero/result-style output as a failure while
    /// preserving its body (for example a failed command's stdout/stderr). The
    /// provider body gets the stable failure prefix; the structured object is
    /// sanitized and enriched with the failure contract.
    pub fn mark_failure(
        mut self,
        tool: &str,
        code: crate::tooling::errors::ToolErrorCode,
        message: impl Into<String>,
    ) -> Self {
        let previous = self.structured.take().unwrap_or(Value::Null);
        let failure = crate::tooling::errors::ToolFailure::new(code, message).with_tool(tool);
        let structured = failure.enrich_structured(&previous);
        let prefix = failure.render();
        if !self.content.starts_with("error[") {
            self.content = if self.content.is_empty() {
                prefix
            } else {
                format!("{prefix}\n{}", self.content)
            };
        }
        self.is_error = true;
        self.failure = Some(failure);
        self.structured = Some(structured);
        self.total_bytes = self
            .full_content
            .as_ref()
            .map_or(self.content.len() as u64, |full| full.len() as u64);
        self.preview_bytes = self.content.len() as u64;
        self.lines =
            crate::tool_output::line_count(self.full_content.as_deref().unwrap_or(&self.content));
        self
    }

    fn apply_failure_update(
        &mut self,
        replace_content: bool,
        failure: crate::tooling::errors::ToolFailure,
    ) {
        let previous = self.structured.take();
        let structured = previous
            .as_ref()
            .map(|value| failure.enrich_structured(value))
            .unwrap_or_else(|| failure.to_structured());
        self.failure = Some(failure);
        self.structured = Some(structured);
        if replace_content {
            self.refresh_failure_text();
        } else {
            // Keep the original provider body; only the structured metadata
            // changed. This matters for command results whose body carries the
            // captured stdout/stderr but whose failure evidence must stay safe.
            self.preview_bytes = self.content.len() as u64;
        }
    }

    fn from_failure(failure: crate::tooling::errors::ToolFailure) -> Self {
        Self::from_failure_with_structured(failure.clone(), failure.to_structured())
    }

    fn from_failure_with_structured(
        failure: crate::tooling::errors::ToolFailure,
        structured: Value,
    ) -> Self {
        let content = failure.render();
        let mut output = Self::new(content, true, Some(structured));
        output.failure = Some(failure);
        output
    }

    fn refresh_failure_text(&mut self) {
        if let Some(failure) = &self.failure {
            self.content = failure.render();
            self.total_bytes = self.content.len() as u64;
            self.preview_bytes = self.total_bytes;
            self.lines = crate::tool_output::line_count(&self.content);
        }
    }

    /// Attach the concrete tool name and enforce the failure contract before
    /// shaping and event emission. This is the dispatch-time backstop for tools
    /// that returned a bare error or an unstructured error result.
    pub fn normalize_failure(&mut self, tool: &str) {
        if !self.is_error {
            return;
        }
        match self.failure.take() {
            Some(mut failure) => {
                if failure.tool.is_none() {
                    failure.tool = Some(tool.to_string());
                }
                if failure.code.as_str() == "TOOL_FAILED" && failure.hint.is_empty() {
                    failure.hint = failure.code.default_hint().to_string();
                }
                let failure = failure.sanitize();
                let structured = self
                    .structured
                    .as_ref()
                    .map(|value| failure.enrich_structured(value))
                    .unwrap_or_else(|| failure.to_structured());
                self.failure = Some(failure);
                self.structured = Some(structured);
                self.refresh_failure_text();
            }
            None => {
                let failure = crate::tooling::errors::ToolFailure::new(
                    crate::tooling::errors::ToolErrorCode::for_tool_fallback(tool),
                    self.content.clone(),
                )
                .with_tool(tool);
                let structured = self
                    .structured
                    .as_ref()
                    .map(|value| failure.enrich_structured(value))
                    .unwrap_or_else(|| failure.to_structured());
                self.failure = Some(failure);
                self.structured = Some(structured);
                self.refresh_failure_text();
            }
        }
    }

    /// Build a coded output from a dispatch error. A `ToolFailure` downcast
    /// keeps its specific code; every other error gets a conservative fallback.
    pub fn from_tool_error(tool: &str, error: &anyhow::Error) -> Self {
        Self::from_failure(crate::tooling::errors::failure_from_anyhow(tool, error))
    }

    fn new(content: impl Into<String>, is_error: bool, structured: Option<Value>) -> Self {
        let content = content.into();
        let total_bytes = content.len() as u64;
        let lines = crate::tool_output::line_count(&content);
        Self {
            content,
            is_error,
            structured,
            failure: None,
            output_ref: None,
            truncated: false,
            total_bytes,
            preview_bytes: total_bytes,
            lines,
            full_content: None,
        }
    }

    pub fn with_structured(mut self, structured: Value) -> Self {
        self.structured = Some(match &self.failure {
            Some(failure) if self.is_error => failure.enrich_structured(&structured),
            _ => structured,
        });
        self
    }

    /// Preserve an unbounded internal result for the shaper while keeping the
    /// provider-facing constructor bounded by the legacy cap. Tools that
    /// truncate before returning use this instead of `truncate`.
    pub fn ok_structured_preserving(full: String, structured: Value, is_error: bool) -> Self {
        let content = truncate(full.clone());
        // `is_error` here means "the operation result is a failure" (a command
        // exited non-zero), not necessarily "the tool call violated its
        // contract". Keep the command result structured data; call sites that
        // represent a failure normalize it with `normalize_failure` at
        // dispatch, which attaches the stable code without duplicating output.
        let mut output = Self::new(content, is_error, Some(structured));
        if full.len() as u64 > output.total_bytes {
            output.full_content = Some(full);
            output.total_bytes = output
                .full_content
                .as_ref()
                .map_or(0, |text| text.len() as u64);
            output.lines =
                crate::tool_output::line_count(output.full_content.as_deref().unwrap_or(""));
        }
        output
    }

    /// Merge the structural spill metadata into the event-facing structured
    /// object. The provider text is untouched.
    pub fn annotate_shape_metadata(&mut self) {
        let Some(value) = self.structured.take() else {
            self.structured = Some(serde_json::json!({
                "output_ref": self.output_ref,
                "truncated": self.truncated,
                "total_bytes": self.total_bytes,
                "preview_bytes": self.preview_bytes,
                "lines": self.lines,
            }));
            return;
        };
        if let serde_json::Value::Object(mut object) = value {
            object.insert("output_ref".into(), serde_json::json!(self.output_ref));
            object.insert("truncated".into(), serde_json::json!(self.truncated));
            object.insert("total_bytes".into(), serde_json::json!(self.total_bytes));
            object.insert(
                "preview_bytes".into(),
                serde_json::json!(self.preview_bytes),
            );
            object.insert("lines".into(), serde_json::json!(self.lines));
            self.structured = Some(serde_json::Value::Object(object));
        } else {
            self.structured = Some(value);
        }
    }
}

#[async_trait]
pub trait AgentTool: Send + Sync {
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn schema(&self) -> Value;
    async fn execute(&self, context: &ToolContext, input: Value) -> Result<ToolOutput>;
}

#[derive(Clone, Default)]
pub struct ToolRegistry {
    tools: Vec<Arc<dyn AgentTool>>,
}

impl ToolRegistry {
    pub fn default_tools() -> Self {
        Self {
            tools: vec![
                Arc::new(ReadFile),
                Arc::new(ListDir),
                Arc::new(Grep),
                Arc::new(EditFile),
                Arc::new(WriteFile),
                Arc::new(Shell),
                Arc::new(FetchUrl),
                Arc::new(crate::tooling::files::FindFiles),
                Arc::new(crate::tooling::files::FileInfo),
                Arc::new(crate::tooling::files::ReadFiles),
                Arc::new(crate::tooling::files::ApplyPatch),
                Arc::new(crate::tooling::files::FileManage),
                Arc::new(crate::tooling::project::ProjectProfile),
                Arc::new(crate::tooling::project::RunProjectTask),
                Arc::new(crate::tooling::git::GitQuery),
                Arc::new(crate::tooling::code::RepoMap),
                Arc::new(crate::tooling::code::FindSymbol),
                Arc::new(crate::tooling::code::FindReferences),
                Arc::new(crate::tooling::code::CodeDiagnostics),
                Arc::new(crate::tooling::code::AffectedTests),
                Arc::new(crate::tooling::code::DependencyGraph),
                Arc::new(crate::tooling::code::BuildContext),
                Arc::new(crate::tooling::process::ProcessTool),
                Arc::new(crate::tooling::process::WaitFor),
                Arc::new(crate::tooling::http::LocalHttp),
                Arc::new(crate::tooling::lsp::LspQuery),
                Arc::new(crate::tooling::web::WebSearch),
                Arc::new(crate::tooling::media::ReadPdf),
                Arc::new(crate::tooling::media::ReadImage),
                Arc::new(crate::tooling::office::ReadDocument),
                Arc::new(crate::tooling::data::DataQuery),
                Arc::new(crate::tooling::remote::RemoteRead),
                Arc::new(crate::tooling::remote::RemoteWrite),
                Arc::new(crate::tooling::remote::RemoteList),
                Arc::new(crate::tooling::remote::RemoteExec),
                Arc::new(crate::tooling::remote::RemoteGit),
                Arc::new(crate::tooling::remote::RemoteWorktree),
            ],
        }
    }

    pub fn schemas(&self) -> Vec<ToolSchema> {
        self.tools
            .iter()
            .map(|tool| ToolSchema {
                name: tool.name().to_string(),
                description: tool.description().to_string(),
                parameters: tool.schema(),
            })
            .collect()
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn AgentTool>> {
        self.tools.iter().find(|tool| tool.name() == name).cloned()
    }
}

struct ReadFile;
struct ListDir;
struct Grep;
struct EditFile;
struct WriteFile;
/// Bound one tool-call argument so a model that hits the provider output cap
/// gets a typed split hint instead of a truncated turn. Files can grow through
/// `append: true` across multiple calls.
const MAX_WRITE_FILE_BYTES: usize = vp_protocol::types::AUTHORITATIVE_TEXT_MAX_BYTES;
struct Shell;
struct FetchUrl;

/// Write confinement for the shell tool.
///
/// The Seatbelt profile allows normal reads, process execution, and network
/// access, but denies file writes outside the agent worktree, its Git metadata,
/// and a runtime-owned scratch directory.
/// Git metadata must stay writable for `git add`/`commit`/`status`; this is the
/// one intentional exception to "writes stay inside the worktree".
const SHELL_SANDBOX_PROFILE: &str = r#"(version 1)
(allow default)
(deny file-write* (require-not (require-any
  (subpath (param "WORKTREE"))
  (subpath (param "SCRATCH"))
  (subpath (param "GIT_DIR"))
  (subpath (param "COMMON_OBJECTS"))
  (subpath (param "COMMON_LOGS"))
  (literal (param "BRANCH_REF"))
  (literal (param "BRANCH_REF_LOCK"))
  (literal "/dev/null")
)))
(deny file-write* (literal (param "WORKTREE_GITFILE")))
(deny file-write* (literal (param "GIT_HEAD")))
(deny file-write* (literal (param "GIT_COMMONDIR")))
(deny file-write* (literal (param "COMMON_PACKED_REFS")))
(deny file-write* (subpath (param "COMMON_OBJECTS_INFO")))
(deny file-write* (subpath (param "COMMON_OBJECTS_PACK")))
(deny file-write* (subpath (param "COMMON_HOOKS")))
(deny file-write* (literal (param "COMMON_CONFIG")))
(deny file-write* (literal (param "WORKTREE_CONFIG")))
(deny appleevent-send)
"#;

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Variables that are safe and useful to pass into a build/test shell. Provider
/// keys, cloud credentials, tokens, and daemon configuration are deliberately
/// excluded; a command must set any extra project env explicitly.
pub(crate) const SHELL_ENV_PASSTHROUGH: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TZ",
    "CI",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "RUSTUP_HOME",
    "JAVA_HOME",
    "GOROOT",
    "GOPATH",
    "NVM_DIR",
    "NVM_BIN",
    "NVM_INC",
    "VOLTA_HOME",
    "ASDF_DIR",
    "ASDF_DATA_DIR",
    "PYENV_ROOT",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "CONDA_DEFAULT_ENV",
    "GEM_HOME",
    "GEM_PATH",
    "PNPM_HOME",
    "BUN_INSTALL",
    "HOMEBREW_PREFIX",
    "HOMEBREW_CELLAR",
    "HOMEBREW_REPOSITORY",
    "DEVELOPER_DIR",
    "SDKROOT",
    "MACOSX_DEPLOYMENT_TARGET",
    "CC",
    "CXX",
    "CFLAGS",
    "CXXFLAGS",
    "LDFLAGS",
    "PKG_CONFIG_PATH",
];

/// Evidence-safe URL: scheme, host, and path only. Query strings and
/// fragments frequently carry tokens and are never copied into an event.
fn sanitize_evidence_url(raw: &str) -> String {
    let without_fragment = raw.split('#').next().unwrap_or(raw);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    match without_query.split_once("://") {
        Some((scheme, rest)) => {
            let host_path = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
            format!("{scheme}://{host_path}")
        }
        None => without_query.chars().take(300).collect(),
    }
}

fn is_blocked_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_blocked_ipv4(ip),
        IpAddr::V6(ip) => is_blocked_ipv6(ip),
    }
}

fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let [a, b, c, _] = octets;
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || a == 0
        || (a == 100 && (64..=127).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && (b == 18 || b == 19))
        || (a == 203 && b == 0 && c == 113)
        || a >= 240
}

fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_blocked_ipv4(mapped);
    }
    let segments = ip.segments();
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_unique_local()
        || ip.is_unicast_link_local()
        || ip.is_multicast()
        || (segments[0] == 0x2001 && segments[1] == 0x0db8)
        || (segments[0] == 0x2001 && segments[1] == 0)
        || segments[0] == 0x2002
        || (segments[0] == 0x0064 && segments[1] == 0xff9b)
        || (segments[0] & 0xffc0) == 0xfec0
        || (segments[..6].iter().all(|segment| *segment == 0)
            && segments[6..].iter().any(|segment| *segment != 0))
}

async fn resolve_public_address(host: &str, port: u16) -> Result<SocketAddr> {
    let addresses = tokio::net::lookup_host((host, port))
        .await
        .with_context(|| format!("resolving {host}"))?
        .collect::<Vec<_>>();
    if addresses.is_empty() {
        return Err(anyhow!("host did not resolve: {host}"));
    }
    if addresses.iter().any(|address| is_blocked_ip(address.ip())) {
        return Err(anyhow!("host resolves to a private or local address"));
    }
    // Prefer IPv4 when both families are available; a v6-first address can
    // fail on machines without a working IPv6 route even though v4 works.
    Ok(addresses
        .iter()
        .find(|address| address.is_ipv4())
        .copied()
        .unwrap_or(addresses[0]))
}

#[derive(Debug, Clone)]
pub(crate) struct FetchedUrl {
    pub status: u16,
    pub content_type: String,
    pub text: String,
    pub truncated: bool,
    pub final_url: String,
    pub redirects: Vec<String>,
}

/// Fetch a public HTTP(S) URL with SSRF checks on every redirect hop. Callers
/// receive the decoded body and decide whether to render HTML or treat it as
/// text.
pub(crate) async fn fetch_public_url(
    raw_url: &str,
    max_chars: usize,
    max_bytes: usize,
) -> Result<FetchedUrl> {
    fetch_public_url_with(raw_url, max_chars, max_bytes, None).await
}

pub(crate) async fn fetch_public_url_with(
    raw_url: &str,
    max_chars: usize,
    max_bytes: usize,
    preempt: Option<vp_providers::PreemptToken>,
) -> Result<FetchedUrl> {
    let max_chars = max_chars.clamp(100, 4_000_000);
    let max_bytes = max_bytes.clamp(1_024, 8 * 1024 * 1024);
    let mut current = reqwest::Url::parse(raw_url).context("invalid URL")?;
    let mut redirects = Vec::new();
    for hop in 0..=5 {
        if let Some(token) = &preempt
            && token.is_preempted()
        {
            bail!("fetch was preempted");
        }
        validate_public_url(&current).await?;
        let host = current
            .host_str()
            .ok_or_else(|| anyhow!("URL has no host"))?
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let port = current.port_or_known_default().unwrap_or(80);
        let mut client_builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .user_agent("VerlinPark/0.1 research fetcher");
        if let Ok(ip) = host.parse::<IpAddr>() {
            if is_blocked_ip(ip) {
                bail!("private or local IP addresses are blocked");
            }
        } else {
            let address = resolve_public_address(&host, port).await?;
            client_builder = client_builder.resolve(&host, address);
        }
        let client = client_builder.build().context("building HTTP client")?;
        let request = client.get(current.clone()).send();
        let response = match &preempt {
            Some(token) => {
                tokio::select! {
                    _ = token.cancelled() => bail!("fetch was preempted"),
                    response = request => response,
                }
            }
            None => request.await,
        }
        .map_err(|error| anyhow!("fetch failed: {error}"))?;
        let status = response.status();
        if status.is_redirection() {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| anyhow!("redirect response has no Location header"))?;
            if hop >= 5 {
                bail!("too many redirects (max 5)");
            }
            let next = current
                .join(location)
                .map_err(|error| anyhow!("invalid redirect location: {error}"))?;
            redirects.push(next.to_string());
            current = next;
            continue;
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("unknown")
            .to_string();
        let mut body = Vec::new();
        let mut response = response;
        let mut truncated = false;
        loop {
            let chunk = match &preempt {
                Some(token) => {
                    tokio::select! {
                        _ = token.cancelled() => bail!("fetch was preempted"),
                        chunk = response.chunk() => chunk?,
                    }
                }
                None => response.chunk().await?,
            };
            let Some(chunk) = chunk else {
                break;
            };
            body.extend_from_slice(&chunk);
            if body.len() >= max_bytes {
                truncated = true;
                break;
            }
        }
        let text = String::from_utf8_lossy(&body).to_string();
        let mut chars = text.chars();
        let mut output = chars.by_ref().take(max_chars).collect::<String>();
        if chars.next().is_some() {
            truncated = true;
            output.push_str("\n… content truncated");
        }
        return Ok(FetchedUrl {
            status: status.as_u16(),
            content_type,
            text: output,
            truncated,
            final_url: current.to_string(),
            redirects,
        });
    }
    bail!("too many redirects (max 5)")
}

async fn validate_public_url(url: &reqwest::Url) -> Result<()> {
    match url.scheme() {
        "http" | "https" => {}
        other => bail!("unsupported URL scheme: {other}"),
    }
    if url.username() != "" || url.password().is_some() {
        bail!("URL credentials are not allowed");
    }
    let host = url
        .host_str()
        .ok_or_else(|| anyhow!("URL has no host"))?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if is_blocked_host(&host) {
        bail!("local hosts are blocked");
    }
    if let Ok(ip) = host.parse::<IpAddr>()
        && is_blocked_ip(ip)
    {
        bail!("private or local IP addresses are blocked");
    }
    Ok(())
}

fn html_title(html: &str) -> Option<String> {
    static TITLE: OnceLock<Regex> = OnceLock::new();
    let regex = TITLE.get_or_init(|| Regex::new(r"(?is)<title\b[^>]*>(.*?)</title\s*>").unwrap());
    let raw = regex.captures(html)?.get(1)?.as_str();
    let text = crate::sources::html_to_text(raw);
    let text = text.trim();
    (!text.is_empty()).then(|| text.chars().take(300).collect())
}

fn html_links(html: &str, base: &reqwest::Url) -> Vec<String> {
    static LINK: OnceLock<Regex> = OnceLock::new();
    let regex = LINK.get_or_init(|| Regex::new(r#"(?is)href\s*=\s*["']([^"']+)["']"#).unwrap());
    let mut links = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for captures in regex.captures_iter(html) {
        let Some(href) = captures.get(1).map(|value| value.as_str()) else {
            continue;
        };
        if href.starts_with('#') || href.starts_with("javascript:") || href.starts_with("mailto:") {
            continue;
        }
        let Ok(url) = base.join(href) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https")
            || url.username() != ""
            || url.password().is_some()
        {
            continue;
        }
        let value = url.to_string();
        if seen.insert(value.clone()) {
            links.push(value);
            if links.len() >= 50 {
                break;
            }
        }
    }
    links
}

#[async_trait]
impl AgentTool for FetchUrl {
    fn name(&self) -> &'static str {
        "fetch_url"
    }

    fn description(&self) -> &'static str {
        "Fetch a public HTTP(S) URL with redirects and SSRF protection. HTML is reduced to readable text with a title and links."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": {"type": "string", "description": "Public http(s) URL"},
                "max_chars": {"type": "integer", "minimum": 100, "maximum": 1000000},
                "include_links": {"type": "boolean", "description": "Return extracted links; default true"}
            },
            "required": ["url"]
        })
    }

    async fn execute(&self, context: &ToolContext, input: Value) -> Result<ToolOutput> {
        if !context.network_allowed {
            return Ok(ToolOutput::error_coded(
                "fetch_url",
                crate::tooling::errors::ToolErrorCode::NETWORK_DENIED,
                "network access is denied by the project shell policy",
            ));
        }
        let raw_url = input
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("url is required"))?;
        let max_chars = input
            .get("max_chars")
            .and_then(Value::as_u64)
            .unwrap_or(8000)
            .clamp(100, 1_000_000) as usize;
        let include_links = input
            .get("include_links")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let token = crate::preemption::current_token();
        match fetch_public_url_with(
            raw_url,
            max_chars,
            max_chars.saturating_mul(4),
            token.clone(),
        )
        .await
        {
            Ok(fetched) => {
                let content_type = fetched.content_type.to_ascii_lowercase();
                if content_type.starts_with("image/")
                    || content_type.starts_with("audio/")
                    || content_type.starts_with("video/")
                    || content_type.contains("pdf")
                    || content_type.contains("octet-stream")
                {
                    return Ok(ToolOutput::error_structured(
                        format!("binary content is not readable as text: {content_type}"),
                        json!({
                            "code": "UNSUPPORTED_CONTENT",
                            "content_type": fetched.content_type,
                            "final_url": fetched.final_url,
                        }),
                    ));
                }
                let is_html = content_type.contains("html")
                    || fetched.text.trim_start().starts_with("<!doctype")
                    || fetched.text.trim_start().starts_with("<html");
                let title = is_html.then(|| html_title(&fetched.text)).flatten();
                let links = if is_html && include_links {
                    html_links(
                        &fetched.text,
                        &reqwest::Url::parse(&fetched.final_url)
                            .unwrap_or_else(|_| reqwest::Url::parse("https://invalid").unwrap()),
                    )
                } else {
                    Vec::new()
                };
                let content = if is_html {
                    crate::sources::html_to_text(&fetched.text)
                } else {
                    fetched.text.clone()
                };
                let mut content_chars = content.chars();
                let mut visible = content_chars.by_ref().take(max_chars).collect::<String>();
                if content_chars.next().is_some() {
                    visible.push_str("\n… content truncated");
                }
                let hash = sha256_hex(fetched.text.as_bytes());
                let header = format!(
                    "GET {raw_url} -> {} ({}){}{}",
                    fetched.status,
                    fetched.content_type,
                    if fetched.redirects.is_empty() {
                        String::new()
                    } else {
                        format!(" · {} redirect(s)", fetched.redirects.len())
                    },
                    title
                        .as_ref()
                        .map(|title| format!(" · {title}"))
                        .unwrap_or_default()
                );
                Ok(ToolOutput::ok_structured_preserving(
                    format!("{header}\n{visible}"),
                    json!({
                        "ok": fetched.status < 400,
                        "status": fetched.status,
                        "content_type": fetched.content_type,
                        "final_url": fetched.final_url,
                        "redirects": fetched.redirects,
                        "title": title,
                        "links": links,
                        "text": visible,
                        "sha256": hash,
                        "truncated": fetched.truncated,
                    }),
                    false,
                ))
            }
            Err(error) => {
                if let Some(token) = &token
                    && token.is_preempted()
                {
                    return Ok(crate::preemption::tool_output(
                        "fetch_url",
                        &token.snapshot().unwrap_or_else(|| {
                            crate::preemption::fallback_snapshot(
                                crate::preemption::Phase::Tool,
                                Some("fetch_url"),
                            )
                        }),
                    ));
                }
                let message = error.to_string();
                let lower = message.to_ascii_lowercase();
                let code = if lower.contains("timed out") {
                    crate::tooling::errors::ToolErrorCode::FETCH_TIMEOUT
                } else if lower.contains("private or local")
                    || lower.contains("local hosts are blocked")
                    || lower.contains("credentials are not allowed")
                    || lower.contains("invalid url")
                    || lower.contains("unsupported url scheme")
                {
                    crate::tooling::errors::ToolErrorCode::FETCH_BLOCKED
                } else {
                    crate::tooling::errors::ToolErrorCode::FETCH_FAILED
                };
                Ok(ToolOutput::error_coded("fetch_url", code, message)
                    .with_failure_evidence(format!("url={}", sanitize_evidence_url(raw_url))))
            }
        }
    }
}

#[async_trait]
impl AgentTool for ReadFile {
    fn name(&self) -> &'static str {
        "read_file"
    }

    fn description(&self) -> &'static str {
        "Read one UTF-8 text file from the project. Returns line-numbered content and the full sha256 for stale-read checks. Use read_files for two or more files; do not call read_file once per path."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path relative to the worktree root"},
                "offset": {"type": "integer", "minimum": 0, "description": "Zero-based starting line"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 2000, "description": "Maximum lines"}
            },
            "required": ["path"]
        })
    }

    async fn execute(&self, context: &ToolContext, input: Value) -> Result<ToolOutput> {
        let path = input
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("path is required"))?;
        let offset = input.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let limit = input.get("limit").and_then(Value::as_u64).unwrap_or(400) as usize;
        let path = safe_existing_path(&context.root, path)?;
        let metadata = tokio::fs::metadata(&path).await?;
        if metadata.len() > MAX_READ_FILE_BYTES {
            return Ok(ToolOutput::error_structured(
                format!(
                    "file is {} bytes; read_file is limited to {} bytes. Use a bounded offset read or shell sed/head.",
                    metadata.len(),
                    MAX_READ_FILE_BYTES
                ),
                json!({
                    "code": "FILE_TOO_LARGE",
                    "path": path,
                    "size_bytes": metadata.len(),
                    "limit_bytes": MAX_READ_FILE_BYTES,
                }),
            ));
        }
        let content = match tokio::fs::read_to_string(&path).await {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                return Ok(ToolOutput::error_coded(
                    "read_file",
                    crate::tooling::errors::ToolErrorCode::FILE_NOT_TEXT,
                    "file is not valid UTF-8 text",
                )
                .with_failure_evidence(format!("path={}", path.display())));
            }
            Err(error) => {
                return Err(error.into());
            }
        };
        let total_lines = content.lines().count();
        let lines = content
            .lines()
            .skip(offset)
            .take(limit)
            .enumerate()
            .map(|(index, line)| format!("{:>5} | {}", offset + index + 1, line))
            .collect::<Vec<_>>();
        let returned = lines.len();
        let truncated = offset > 0 || offset.saturating_add(returned) < total_lines;
        let hash = sha256_hex(content.as_bytes());
        let mut out = format!(
            "{} ({} lines, sha256 {})\n",
            path.display(),
            total_lines,
            hash
        );
        out.push_str(&lines.join("\n"));
        if truncated {
            out.push('\n');
            out.push_str(&format!(
                "… showing lines {}-{} of {}; next_offset={}",
                offset.saturating_add(1),
                offset.saturating_add(returned),
                total_lines,
                offset.saturating_add(returned)
            ));
        }
        Ok(ToolOutput::ok_structured_preserving(
            out,
            json!({
                "path": path,
                "sha256": hash,
                "total_lines": total_lines,
                "offset": offset,
                "lines": returned,
                "truncated": truncated,
                "next_offset": truncated.then_some(offset.saturating_add(returned)),
                "encoding": "utf-8",
            }),
            false,
        ))
    }
}

#[async_trait]
impl AgentTool for ListDir {
    fn name(&self) -> &'static str {
        "list_dir"
    }

    fn description(&self) -> &'static str {
        "List files and directories under a project-relative path. One level only; use find_files for recursive discovery."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path relative to the worktree root; default ."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 2000, "description": "Maximum entries; default 500"},
                "cursor": {"type": "integer", "minimum": 0, "description": "Zero-based entry offset for pagination"},
                "include_hidden": {"type": "boolean", "description": "Include dotfiles; default true"}
            }
        })
    }

    async fn execute(&self, context: &ToolContext, input: Value) -> Result<ToolOutput> {
        let relative = input.get("path").and_then(Value::as_str).unwrap_or(".");
        let include_hidden = input
            .get("include_hidden")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(500)
            .clamp(1, 2_000) as usize;
        let cursor = input.get("cursor").and_then(Value::as_u64).unwrap_or(0) as usize;
        let path = safe_existing_path(&context.root, relative)?;
        let mut entries = Vec::new();
        let mut reader = tokio::fs::read_dir(&path).await?;
        while let Some(entry) = reader.next_entry().await? {
            let metadata = entry.metadata().await?;
            let name = entry.file_name().to_string_lossy().to_string();
            if !include_hidden && name.starts_with('.') {
                continue;
            }
            entries.push((name, metadata.is_dir(), metadata.len()));
        }
        entries.sort_by(|left, right| {
            right
                .1
                .cmp(&left.1)
                .then_with(|| left.0.to_lowercase().cmp(&right.0.to_lowercase()))
        });
        let total = entries.len();
        let page = entries
            .iter()
            .skip(cursor)
            .take(limit)
            .map(|(name, is_dir, size)| {
                json!({
                    "name": name,
                    "type": if *is_dir { "dir" } else { "file" },
                    "size_bytes": size,
                })
            })
            .collect::<Vec<_>>();
        let lines = page
            .iter()
            .map(|entry| {
                let name = entry["name"].as_str().unwrap_or_default();
                if entry["type"] == "dir" {
                    format!("{name}/")
                } else {
                    format!(
                        "{name} ({} bytes)",
                        entry["size_bytes"].as_u64().unwrap_or(0)
                    )
                }
            })
            .collect::<Vec<_>>();
        let next_cursor = cursor.saturating_add(page.len());
        let truncated = next_cursor < total;
        let mut rendered = lines.join("\n");
        if truncated || cursor > 0 {
            rendered.push_str(&format!(
                "\n… showing entries {}-{} of {}; next_cursor={}",
                cursor.saturating_add(1),
                next_cursor,
                total,
                next_cursor
            ));
        }
        Ok(ToolOutput::ok_structured_preserving(
            rendered,
            json!({
                "path": path,
                "entries": page,
                "total": total,
                "cursor": cursor,
                "next_cursor": truncated.then_some(next_cursor),
                "truncated": truncated,
            }),
            false,
        ))
    }
}

#[async_trait]
impl AgentTool for Grep {
    fn name(&self) -> &'static str {
        "grep"
    }

    fn description(&self) -> &'static str {
        "Search project files with a regular expression. Returns path:line matches plus machine-readable context. Use this instead of shell rg/grep; use find_files to discover paths by glob."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": {"type": "string", "description": "Rust regex pattern"},
                "path": {"type": "string", "description": "Directory or file relative to the worktree root; default ."},
                "glob": {"type": "string", "description": "Optional glob such as **/*.rs"},
                "case_sensitive": {"type": "boolean", "description": "Default true"},
                "context": {"type": "integer", "minimum": 0, "maximum": 5, "description": "Context lines around each match"},
                "path_only": {"type": "boolean", "description": "Return one path per matching file"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 500}
            },
            "required": ["pattern"]
        })
    }

    async fn execute(&self, context: &ToolContext, input: Value) -> Result<ToolOutput> {
        let pattern = input
            .get("pattern")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("pattern is required"))?;
        let case_sensitive = input
            .get("case_sensitive")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let regex = RegexBuilder::new(pattern)
            .case_insensitive(!case_sensitive)
            .build()
            .context("invalid regex")?;
        let relative = input.get("path").and_then(Value::as_str).unwrap_or(".");
        let search_path = safe_existing_path(&context.root, relative)?;
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(100)
            .clamp(1, 500) as usize;
        let context_lines = input
            .get("context")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(5) as usize;
        let path_only = input
            .get("path_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let globset = input
            .get("glob")
            .and_then(Value::as_str)
            .map(build_globset)
            .transpose()?;

        let mut matches = Vec::new();
        let mut seen_paths = std::collections::HashSet::new();
        let mut files_scanned = 0usize;
        let mut truncated = false;
        let mut builder = WalkBuilder::new(&search_path);
        builder.hidden(false).git_ignore(true).require_git(false);
        'files: for entry in builder.build().flatten() {
            if matches.len() >= limit {
                truncated = true;
                break;
            }
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let path = entry.path();
            if let Some(globset) = &globset
                && !globset.is_match(path)
            {
                continue;
            }
            let Ok(metadata) = std::fs::metadata(path) else {
                continue;
            };
            if metadata.len() > MAX_GREP_FILE_BYTES {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(path) else {
                continue;
            };
            if content.contains('\0') {
                continue;
            }
            files_scanned = files_scanned.saturating_add(1);
            let lines = content.lines().collect::<Vec<_>>();
            let relative_path = path
                .strip_prefix(&context.root)
                .unwrap_or(path)
                .to_string_lossy()
                .to_string();
            for (line_index, line) in lines.iter().enumerate() {
                if !regex.is_match(line) {
                    continue;
                }
                if path_only {
                    if seen_paths.insert(relative_path.clone()) {
                        matches.push(json!({
                            "path": relative_path,
                            "line": line_index + 1,
                            "text": line,
                        }));
                    }
                    if matches.len() >= limit {
                        truncated = true;
                        break 'files;
                    }
                    continue;
                }
                let start = line_index.saturating_sub(context_lines);
                let end = (line_index + context_lines + 1).min(lines.len());
                let before = lines[start..line_index].to_vec();
                let after = lines[line_index + 1..end].to_vec();
                matches.push(json!({
                    "path": relative_path,
                    "line": line_index + 1,
                    "text": line,
                    "context_before": before,
                    "context_after": after,
                }));
                if matches.len() >= limit {
                    truncated = true;
                    break 'files;
                }
            }
        }
        let rendered = if path_only {
            let mut paths = matches
                .iter()
                .filter_map(|entry| entry["path"].as_str())
                .map(str::to_string)
                .collect::<Vec<_>>();
            paths.dedup();
            paths.join("\n")
        } else {
            matches
                .iter()
                .map(|entry| {
                    let mut block = String::new();
                    if let Some(before) = entry["context_before"].as_array() {
                        for line in before {
                            block.push_str(&format!("  {}\n", line.as_str().unwrap_or("")));
                        }
                    }
                    block.push_str(&format!(
                        "{}:{}: {}",
                        entry["path"].as_str().unwrap_or("?"),
                        entry["line"].as_u64().unwrap_or(0),
                        entry["text"].as_str().unwrap_or("")
                    ));
                    if let Some(after) = entry["context_after"].as_array() {
                        for line in after {
                            block.push_str(&format!("\n  {}", line.as_str().unwrap_or("")));
                        }
                    }
                    block
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        Ok(ToolOutput::ok_structured_preserving(
            rendered,
            json!({
                "matches": matches,
                "match_count": matches.len(),
                "files_scanned": files_scanned,
                "truncated": truncated,
            }),
            false,
        ))
    }
}

#[async_trait]
impl AgentTool for EditFile {
    fn name(&self) -> &'static str {
        "edit_file"
    }

    fn description(&self) -> &'static str {
        "Replace exact text in an existing UTF-8 file atomically. Returns a bounded diff and content hashes. Use write_file for a new file or a complete rewrite."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path relative to the worktree root"},
                "old_string": {"type": "string", "description": "Exact text to replace"},
                "new_string": {"type": "string", "description": "Replacement text"},
                "replace_all": {"type": "boolean", "description": "Replace every match; default false"},
                "expected_sha256": {"type": "string", "description": "Reject the edit if the current full 64-character sha256 differs; never pass the shortened display prefix"},
                "dry_run": {"type": "boolean", "description": "Validate and return a diff without writing"}
            },
            "required": ["path", "old_string", "new_string"]
        })
    }

    async fn execute(&self, context: &ToolContext, input: Value) -> Result<ToolOutput> {
        let path = input
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("path is required"))?;
        let old_string = input
            .get("old_string")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("old_string is required"))?;
        let new_string = input
            .get("new_string")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("new_string is required"))?;
        let replace_all = input
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let dry_run = input
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if old_string.is_empty() {
            return Ok(ToolOutput::error_structured(
                "old_string must not be empty",
                json!({"code": "INVALID_ARGUMENT", "path": path}),
            ));
        }
        let path = safe_existing_path(&context.root, path)?;
        if path_is_git_metadata(&context.root, &path) {
            return Ok(ToolOutput::error_structured(
                "refusing to edit Git metadata through a file tool",
                json!({"code": "PATH_ESCAPE", "path": path}),
            ));
        }
        let content = tokio::fs::read_to_string(&path).await?;
        let before_hash = sha256_hex(content.as_bytes());
        if let Some(expected) = input.get("expected_sha256").and_then(Value::as_str)
            && expected != before_hash
        {
            let truncated = expected.len() < before_hash.len() && before_hash.starts_with(expected);
            return Ok(ToolOutput::error_structured(
                if truncated {
                    "expected_sha256 is a truncated prefix, not the full content hash"
                } else {
                    "file hash does not match expected_sha256"
                },
                json!({
                    "code": "HASH_MISMATCH",
                    "path": path,
                    "expected_sha256": expected,
                    "actual_sha256": before_hash,
                    "hint": if truncated {
                        "Use the full 64-character sha256 from read_files/read_file, or pass actual_sha256 after re-reading; never copy the shortened display prefix."
                    } else {
                        "Re-read the file and pass its current full sha256 as expected_sha256."
                    },
                }),
            ));
        }
        let matches = content.matches(old_string).count();
        if matches == 0 {
            return Ok(ToolOutput::error_structured(
                "old_string was not found",
                json!({"code": "PATCH_CONFLICT", "path": path}),
            ));
        }
        if matches > 1 && !replace_all {
            return Ok(ToolOutput::error_structured(
                format!(
                    "old_string matched {matches} times; provide more context or set replace_all"
                ),
                json!({
                    "code": "PATCH_CONFLICT",
                    "path": path,
                    "matches": matches,
                }),
            ));
        }
        let replaced = if replace_all {
            content.replace(old_string, new_string)
        } else {
            content.replacen(old_string, new_string, 1)
        };
        let after_hash = sha256_hex(replaced.as_bytes());
        let diff = render_diff(&content, &replaced, 3);
        if !dry_run {
            atomic_write(&path, replaced.as_bytes())?;
            crate::tooling::code::invalidate_index(&context.root);
        }
        let content_text = format!(
            "{} {matches} occurrence(s) in {}\n{}",
            if dry_run { "would replace" } else { "replaced" },
            path.display(),
            diff
        );
        Ok(ToolOutput::ok_structured_preserving(
            content_text,
            json!({
                "path": path,
                "replacements": matches,
                "dry_run": dry_run,
                "before_sha256": before_hash,
                "after_sha256": after_hash,
                "diff": diff,
                "bytes": replaced.len(),
            }),
            false,
        ))
    }
}

#[async_trait]
impl AgentTool for WriteFile {
    fn name(&self) -> &'static str {
        "write_file"
    }

    fn description(&self) -> &'static str {
        "Create, overwrite, or append to a UTF-8 file atomically in the worktree. Prefer edit_file for a targeted change to an existing file. Use append:true for bounded chunks when a file is too large for one provider turn. Returns the content hash and a bounded diff."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path relative to the worktree root"},
                "content": {"type": "string", "description": "Content to write; at most 48 KiB per call"},
                "append": {"type": "boolean", "description": "Append to an existing file instead of overwriting it"},
                "expected_sha256": {"type": "string", "description": "Reject the write if the current full 64-character sha256 differs; never pass the shortened display prefix"},
                "dry_run": {"type": "boolean", "description": "Validate and return a diff without writing"}
            },
            "required": ["path", "content"]
        })
    }

    async fn execute(&self, context: &ToolContext, input: Value) -> Result<ToolOutput> {
        let path = input
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("path is required"))?;
        let incoming = input
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("content is required"))?;
        if incoming.len() > MAX_WRITE_FILE_BYTES {
            return Ok(ToolOutput::error_coded(
                "write_file",
                crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
                format!(
                    "write_file content is {} bytes; the per-call limit is {} bytes",
                    incoming.len(),
                    MAX_WRITE_FILE_BYTES
                ),
            )
            .with_failure_evidence("write_too_large")
            .with_failure_hint(format!(
                "Split the file into chunks of at most {} bytes. Use append:true for each chunk after the first, or use edit_file to insert a section."
            , MAX_WRITE_FILE_BYTES)));
        }
        let append = input
            .get("append")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let dry_run = input
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let path = safe_write_path(&context.root, path)?;
        let old_content = match tokio::fs::read_to_string(&path).await {
            Ok(text) => Some(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let content = if append {
            let Some(old) = old_content.as_deref() else {
                return Ok(ToolOutput::error_coded(
                    "write_file",
                    crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
                    "append:true requires an existing file",
                )
                .with_failure_evidence("append_target_missing")
                .with_failure_hint(
                    "Create the file with append:false first, then use append:true for later chunks.",
                ));
            };
            format!("{old}{incoming}")
        } else {
            incoming.to_string()
        };
        let mut before_hash = None;
        if let Some(old) = &old_content {
            let hash = sha256_hex(old.as_bytes());
            before_hash = Some(hash.clone());
            if let Some(expected) = input.get("expected_sha256").and_then(Value::as_str)
                && expected != hash
            {
                let truncated = expected.len() < hash.len() && hash.starts_with(expected);
                return Ok(ToolOutput::error_structured(
                    if truncated {
                        "expected_sha256 is a truncated prefix, not the full content hash"
                    } else {
                        "file hash does not match expected_sha256"
                    },
                    json!({
                        "code": "HASH_MISMATCH",
                        "path": path,
                        "expected_sha256": expected,
                        "actual_sha256": hash,
                        "hint": if truncated {
                            "Use the full 64-character sha256 from read_files/read_file, or pass actual_sha256 after re-reading; never copy the shortened display prefix."
                        } else {
                            "Re-read the file and pass its current full sha256 as expected_sha256."
                        },
                    }),
                ));
            }
        } else if input.get("expected_sha256").is_some() {
            return Ok(ToolOutput::error_structured(
                "expected_sha256 was provided but the file does not exist",
                json!({
                    "code": "HASH_MISMATCH",
                    "path": path,
                    "hint": "Omit expected_sha256 when creating a new file."
                }),
            ));
        }
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        if !dry_run {
            atomic_write(&path, content.as_bytes())?;
            crate::tooling::code::invalidate_index(&context.root);
        }
        let after_hash = sha256_hex(content.as_bytes());
        let diff = old_content
            .as_deref()
            .map(|old| render_diff(old, &content, 3))
            .unwrap_or_default();
        let created = old_content.is_none();
        let content_text = format!(
            "{} {} bytes to {}\n{}",
            if dry_run { "would write" } else { "wrote" },
            content.len(),
            path.display(),
            diff
        );
        Ok(ToolOutput::ok_structured_preserving(
            content_text,
            json!({
                "path": path,
                "bytes": content.len(),
                "created": created,
                "appended": append,
                "dry_run": dry_run,
                "sha256": after_hash,
                "before_sha256": before_hash,
                "diff": diff,
                "line_count": utf8_line_count(&content),
            }),
            false,
        ))
    }
}

pub(crate) async fn sandboxed_command(context: &ToolContext) -> Result<Command> {
    if !Path::new(SANDBOX_EXEC).is_file() {
        bail!("shell sandbox is unavailable on this platform; refusing to run unsandboxed shell");
    }
    let root = context.root.canonicalize().context("resolving worktree")?;
    tokio::fs::create_dir_all(&context.sandbox_root).await?;
    let scratch = context
        .sandbox_root
        .canonicalize()
        .context("resolving shell scratch directory")?;
    let tmp = scratch.join("tmp");
    tokio::fs::create_dir_all(&tmp).await?;
    let project_root = context
        .project_root
        .canonicalize()
        .unwrap_or_else(|_| root.clone());
    let (git_dir, common_dir) = git_metadata_dirs(&root, &project_root)?;
    let mut profile = String::from(SHELL_SANDBOX_PROFILE);
    if !context.network_allowed {
        profile.push_str("(deny network*)\n");
    }
    let secret_roots = context
        .secret_roots
        .iter()
        .map(|secret| secret.canonicalize().unwrap_or_else(|_| secret.clone()))
        .collect::<Vec<_>>();
    let mut allowed_paths = Vec::new();
    if context.restrict_home || context.read_jail {
        let home = context
            .home
            .canonicalize()
            .unwrap_or_else(|_| context.home.clone());
        if context.restrict_home {
            profile.push_str("(deny file-read* (subpath (param \"HOME\")))\n");
        }
        if context.read_jail {
            if let Some(parent) = home.parent()
                && parent != Path::new("/")
            {
                profile.push_str("(deny file-read* (subpath (param \"READ_ROOT\")))\n");
            }
            profile.push_str("(deny file-read* (subpath \"/Volumes\"))\n");
        }
        if context.restrict_home {
            profile.push_str("(allow file-read-metadata (subpath (param \"HOME\")))\n");
        }
        profile.push_str(
                "(allow file-read* (subpath (param \"WORKTREE\")) (subpath (param \"SCRATCH\")) (subpath (param \"GIT_DIR\")) (subpath (param \"COMMON_DIR\")))\n",
            );
        let mut candidates = vec![
            home.join(".cargo"),
            home.join(".rustup"),
            home.join(".nvm"),
            home.join(".volta"),
            home.join(".asdf"),
            home.join(".pyenv"),
            home.join(".bun"),
            home.join(".local"),
            home.join("Library/Developer"),
        ];
        for key in [
            "RUSTUP_HOME",
            "CARGO_HOME",
            "NVM_DIR",
            "VOLTA_HOME",
            "ASDF_DIR",
            "ASDF_DATA_DIR",
            "PYENV_ROOT",
            "VIRTUAL_ENV",
            "CONDA_PREFIX",
            "GEM_HOME",
            "GEM_PATH",
            "PNPM_HOME",
            "BUN_INSTALL",
            "HOMEBREW_PREFIX",
            "HOMEBREW_CELLAR",
            "HOMEBREW_REPOSITORY",
            "JAVA_HOME",
            "GOROOT",
            "GOPATH",
            "DEVELOPER_DIR",
            "SDKROOT",
        ] {
            if let Ok(value) = std::env::var(key) {
                for part in value.split(':') {
                    if !part.is_empty() {
                        candidates.push(PathBuf::from(part));
                    }
                }
            }
        }
        for candidate in candidates {
            let candidate = candidate.canonicalize().unwrap_or(candidate);
            if candidate.is_dir() && !allowed_paths.contains(&candidate) {
                allowed_paths.push(candidate);
            }
        }
        for path in [
            home.join(".gitconfig"),
            home.join(".ssh/config"),
            home.join(".ssh/known_hosts"),
        ] {
            if path.is_file() && !allowed_paths.contains(&path) {
                allowed_paths.push(path);
            }
        }
        for (index, path) in allowed_paths.iter().enumerate() {
            let rule = if path.is_dir() { "subpath" } else { "literal" };
            profile.push_str(&format!(
                "(allow file-read* ({rule} (param \"ALLOW{index}\")))\n"
            ));
        }
    }
    for (index, _) in secret_roots.iter().enumerate() {
        profile.push_str(&format!(
            "(deny file-read* (subpath (param \"SECRET{index}\")))\n"
        ));
    }
    // The daemon data-directory denies above include the `worktrees` and
    // `sandbox` roots. Re-allow only this agent's own worktree, runtime
    // scratch, and Git metadata after the denies so sibling worktrees and
    // scratch stay unreadable without breaking normal shell use.
    profile.push_str(
        "(allow file-read* (subpath (param \"WORKTREE\")) (subpath (param \"SCRATCH\")) (subpath (param \"GIT_DIR\")) (subpath (param \"COMMON_DIR\")))\n",
    );
    let mut process = Command::new(SANDBOX_EXEC);
    process.env_clear();
    for key in SHELL_ENV_PASSTHROUGH {
        if let Some(value) = std::env::var_os(key) {
            process.env(key, value);
        }
    }
    let branch = context
        .git_branch
        .as_deref()
        .filter(|branch| !branch.trim().is_empty())
        .unwrap_or("__no_branch__");
    let branch_ref = common_dir.join("refs").join("heads").join(branch);
    let branch_ref_lock = PathBuf::from(format!("{}.lock", branch_ref.display()));
    let common_objects = common_dir.join("objects");
    let worktree_gitfile = root.join(".git");
    let params = [
        ("WORKTREE", root.clone()),
        ("SCRATCH", scratch.clone()),
        ("GIT_DIR", git_dir.clone()),
        ("COMMON_DIR", common_dir.clone()),
        ("COMMON_OBJECTS", common_objects.clone()),
        ("COMMON_OBJECTS_INFO", common_objects.join("info")),
        ("COMMON_OBJECTS_PACK", common_objects.join("pack")),
        ("COMMON_LOGS", common_dir.join("logs")),
        ("COMMON_HOOKS", common_dir.join("hooks")),
        ("COMMON_CONFIG", common_dir.join("config")),
        ("COMMON_PACKED_REFS", common_dir.join("packed-refs")),
        ("BRANCH_REF", branch_ref.clone()),
        ("BRANCH_REF_LOCK", branch_ref_lock),
        ("WORKTREE_GITFILE", worktree_gitfile),
        ("GIT_HEAD", git_dir.join("HEAD")),
        ("GIT_COMMONDIR", git_dir.join("commondir")),
        ("WORKTREE_CONFIG", git_dir.join("config.worktree")),
    ];
    for (name, value) in params {
        process.arg("-D").arg(format!("{name}={}", value.display()));
    }
    for (index, secret) in secret_roots.iter().enumerate() {
        process
            .arg("-D")
            .arg(format!("SECRET{index}={}", secret.display()));
    }
    if context.restrict_home || context.read_jail {
        let home = context
            .home
            .canonicalize()
            .unwrap_or_else(|_| context.home.clone());
        process.arg("-D").arg(format!("HOME={}", home.display()));
        if context.read_jail
            && let Some(parent) = home.parent()
            && parent != Path::new("/")
        {
            process
                .arg("-D")
                .arg(format!("READ_ROOT={}", parent.display()));
        }
        for (index, path) in allowed_paths.iter().enumerate() {
            process
                .arg("-D")
                .arg(format!("ALLOW{index}={}", path.display()));
        }
    }
    process
        .arg("-p")
        .arg(&profile)
        .current_dir(&root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("TMPDIR", &tmp)
        .env("TMP", &tmp)
        .env("TEMP", &tmp)
        // Stable, documented paths for Agent commands. The shell already starts
        // in the worktree; scratch is the only writable throwaway area outside
        // it. Keeping the names stable avoids `cd $(git rev-parse ...)` wrappers
        // and keeps verification copies out of the worktree diff.
        .env("VERLINPARK_WORKTREE", &root)
        .env("VERLINPARK_SCRATCH", &scratch)
        .env("XDG_CACHE_HOME", scratch.join("cache"))
        .env("CARGO_HOME", scratch.join("cargo"))
        .env("GOCACHE", scratch.join("go-build"))
        .env("GOMODCACHE", scratch.join("go-mod"))
        .env("npm_config_cache", scratch.join("npm"))
        .env("YARN_CACHE_FOLDER", scratch.join("yarn"))
        .env("PIP_CACHE_DIR", scratch.join("pip"))
        .env("CLANG_MODULE_CACHE_PATH", scratch.join("clang-modules"))
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "gc.auto")
        .env("GIT_CONFIG_VALUE_0", "0")
        .kill_on_drop(true);
    if context.restrict_home || context.read_jail {
        process
            .env("HOME", &context.home)
            .env("XDG_CONFIG_HOME", scratch.join("config"))
            .env("XDG_DATA_HOME", scratch.join("data"));
    }
    #[cfg(unix)]
    process.process_group(0);

    Ok(process)
}

/// Start a shell command as a durable daemon-supervised background process.
/// This delegates to the same `ProcessSupervisor` used by `process action=start`
/// so the row, Seatbelt sandbox, output caps, identity evidence, and restart
/// reconciliation are identical.
async fn execute_background_shell(
    context: &ToolContext,
    command: &str,
    input: &Value,
) -> Result<ToolOutput> {
    if let Some(snapshot) = crate::preemption::current_token().and_then(|token| token.snapshot()) {
        return Ok(crate::preemption::tool_output("shell", &snapshot));
    }
    let (Some(session_id), Some(supervisor)) = (
        context.session_id.as_deref(),
        context.process_supervisor.as_ref(),
    ) else {
        return Ok(ToolOutput::error_coded(
            "shell",
            crate::tooling::errors::ToolErrorCode::PROCESS_FAILED,
            "background shell requires an agent session with durable process supervision; run it from an agent turn or use background:false",
        ));
    };
    if command.trim().is_empty() {
        return Ok(ToolOutput::error_coded(
            "shell",
            crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
            "command is required",
        ));
    }
    let name = input
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string);
    if let Some(name) = name.as_deref()
        && name.chars().count() > 200
    {
        return Ok(ToolOutput::error_coded(
            "shell",
            crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT,
            "background process name exceeds 200 characters",
        ));
    }
    let spec = crate::process_supervisor::StartSpec {
        command: command.to_string(),
        name,
        ..crate::process_supervisor::StartSpec::default()
    };
    match supervisor.start(session_id, context, &spec).await {
        Ok(row) => {
            let id = row.id.clone();
            let next_actions = vec![
                format!("process action=status process_id={id}"),
                format!("process action=logs process_id={id}"),
                format!("process action=wait process_id={id} pattern=<ready>"),
                format!("process action=stop process_id={id}"),
                format!("process action=signal process_id={id} signal=TERM"),
            ];
            Ok(ToolOutput::ok_structured(
                format!(
                    "started background {} ({}) · {} · pid {}\nUse process action=status|logs|wait|stop|signal with process_id={}",
                    row.id,
                    row.name,
                    row.state,
                    row.pid.unwrap_or(0),
                    row.id
                ),
                json!({
                    "background": true,
                    "process_id": row.id,
                    "name": row.name,
                    "command": row.command,
                    "pid": row.pid,
                    "status": row.state,
                    "state": row.state,
                    "started_at": row.started_at,
                    "idle_ttl_secs": row.idle_ttl_secs,
                    "max_output_bytes": row.max_output_bytes,
                    "max_output_lines": row.max_output_lines,
                    "process": row,
                    "instructions": format!(
                        "Use the process tool with process_id={id}: action=status|logs|wait|stop|signal. The process runs under the same sandbox and durable supervision as process action=start."
                    ),
                    "next_actions": next_actions,
                }),
            ))
        }
        Err(error) => {
            let message = error.to_string();
            let code = if message.contains("process limit") {
                crate::tooling::errors::ToolErrorCode::PROCESS_LIMIT
            } else if message.contains("is required")
                || message.contains("must be")
                || message.contains("exceeds")
                || message.contains("environment variable")
                || message.contains("invalid environment")
                || message.contains("reserved")
            {
                crate::tooling::errors::ToolErrorCode::INVALID_ARGUMENT
            } else if message.contains("imported sessions") {
                crate::tooling::errors::ToolErrorCode::PROCESS_FAILED
            } else {
                crate::tooling::errors::ToolErrorCode::PROCESS_SPAWN_FAILED
            };
            Ok(ToolOutput::error_coded("shell", code, message))
        }
    }
}

#[async_trait]
impl AgentTool for Shell {
    fn name(&self) -> &'static str {
        "shell"
    }

    fn description(&self) -> &'static str {
        "Run a non-interactive shell command in the agent worktree. Prefer typed tools for file reads/writes/search, git inspection, and detected project checks; use shell for commands that have no typed tool. The command already starts in the worktree; do not cd to the git root. Writes are confined to the worktree, its Git metadata, and runtime scratch; use $VERLINPARK_SCRATCH for throwaway verification copies, never a scratch directory inside the worktree. Host-level commands may require permission."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": {"type": "string", "description": "Command to run with the user's shell"},
                "timeout_secs": {"type": "integer", "minimum": 1, "maximum": 900, "description": "Foreground command timeout; applies to foreground shell only (not background processes)"},
                "background": {"type": "boolean", "description": "Start the command as a durable daemon-supervised background process and return immediately with its id; inspect/stop it with the process tool."},
                "name": {"type": "string", "description": "Optional short name for a background process"},
                "parallel": {"type": "boolean", "description": "Allow this shell call to run concurrently with other shell calls in the same turn when every sibling also sets parallel:true. Only valid for non-host/destructive commands; results are returned in original call order."},
                "effect_probe": {
                    "type": "object",
                    "description": "Optional explicit postcondition probe. A raw shell command settles as unknown unless this is declared. Supported kinds: file_hash {path, sha256}, file_absent {path}, git_head {commit}, git_branch {branch}."
                }
            },
            "required": ["command"]
        })
    }

    async fn execute(&self, context: &ToolContext, input: Value) -> Result<ToolOutput> {
        let command = input
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("command is required"))?;
        if input
            .get("background")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return execute_background_shell(context, command, &input).await;
        }
        if !Path::new(SANDBOX_EXEC).is_file() {
            return Ok(ToolOutput::error_coded(
                "shell",
                crate::tooling::errors::ToolErrorCode::SHELL_SANDBOX_FAILED,
                "shell sandbox is unavailable on this platform; refusing to run unsandboxed shell",
            ));
        }
        let timeout_secs = input
            .get("timeout_secs")
            .and_then(Value::as_u64)
            .unwrap_or(120)
            .min(900);
        let started = std::time::Instant::now();
        let mut captured =
            match run_sandboxed_shell_captured(context, command, Duration::from_secs(timeout_secs))
                .await
            {
                Ok(captured) => captured,
                Err(error) => {
                    if let Some(timeout) = error.downcast_ref::<ShellTimeoutError>() {
                        let mut text = format!("{}\n", timeout);
                        if !timeout.stdout.is_empty() {
                            text.push_str("[partial output before timeout]\n");
                            text.push_str(&timeout.stdout);
                            if !timeout.stdout.ends_with('\n') {
                                text.push('\n');
                            }
                        }
                        if !timeout.stderr.is_empty() {
                            text.push_str("[stderr]\n");
                            text.push_str(&timeout.stderr);
                            if !timeout.stderr.ends_with('\n') {
                                text.push('\n');
                            }
                        }
                        let output = ToolOutput::error_coded(
                            "shell",
                            crate::tooling::errors::ToolErrorCode::COMMAND_TIMEOUT,
                            timeout.to_string(),
                        )
                        .with_structured(json!({
                            "ok": false,
                            "command": command,
                            "exit_code": -1,
                            "timed_out": true,
                            "timeout_secs": timeout.timeout_secs,
                            "stdout": timeout.stdout,
                            "stderr": timeout.stderr,
                            "stdout_truncated": timeout.stdout_truncated,
                            "stderr_truncated": timeout.stderr_truncated,
                            "elapsed_ms": timeout.duration_ms,
                        }))
                        .with_failure_evidence(format!(
                            "elapsed_ms={}; timeout_secs={}",
                            timeout.duration_ms, timeout.timeout_secs
                        ));
                        let mut output = output;
                        output.content = format!("{}\n{}", output.content, text);
                        return Ok(output);
                    }
                    return Ok(ToolOutput::error_coded(
                        "shell",
                        crate::tooling::errors::ToolErrorCode::COMMAND_FAILED,
                        error.to_string(),
                    )
                    .with_failure_evidence(format!(
                        "elapsed_ms={}",
                        started.elapsed().as_millis() as u64
                    )));
                }
            };
        if let Some(snapshot) = captured.preempted.take() {
            let mut output = crate::preemption::tool_output("shell", &snapshot);
            if let Some(serde_json::Value::Object(object)) = output.structured.as_mut() {
                object.insert("stdout".into(), json!(captured.stdout));
                object.insert("stderr".into(), json!(captured.stderr));
                object.insert("stdout_truncated".into(), json!(captured.stdout_truncated));
                object.insert("stderr_truncated".into(), json!(captured.stderr_truncated));
                object.insert("exit_code".into(), json!(captured.exit_code));
                object.insert("command".into(), json!(command));
            }
            if !captured.stdout.is_empty() || !captured.stderr.is_empty() {
                output
                    .content
                    .push_str("\n[partial output before termination]\n");
                if !captured.stdout.is_empty() {
                    output.content.push_str(&captured.stdout);
                }
                if !captured.stderr.is_empty() {
                    output.content.push_str("[stderr]\n");
                    output.content.push_str(&captured.stderr);
                }
            }
            return Ok(output);
        }
        crate::tooling::code::invalidate_index(&context.root);
        let mut warnings = Vec::new();
        if captured.stdout_truncated {
            warnings.push("stdout capped at 1 MiB");
        }
        if captured.stderr_truncated {
            warnings.push("stderr capped at 1 MiB");
        }
        let mut text = format!("exit {}\n", captured.exit_code);
        if !warnings.is_empty() {
            text.push_str(&format!("[{}]\n", warnings.join("; ")));
        }
        if !captured.stdout.is_empty() {
            text.push_str(&captured.stdout);
            if !captured.stdout.ends_with('\n') {
                text.push('\n');
            }
        }
        if !captured.stderr.is_empty() {
            text.push_str("[stderr]\n");
            text.push_str(&captured.stderr);
            if !captured.stderr.ends_with('\n') {
                text.push('\n');
            }
        }
        let structured = json!({
            "ok": captured.exit_code == 0,
            "command": command,
            "exit_code": captured.exit_code,
            "stdout": captured.stdout,
            "stderr": captured.stderr,
            "stdout_truncated": captured.stdout_truncated,
            "stderr_truncated": captured.stderr_truncated,
            "elapsed_ms": captured.duration_ms,
            "warnings": warnings,
        });
        let output = ToolOutput::ok_structured_preserving(text, structured, false);
        if captured.exit_code != 0 {
            Ok(output.mark_failure(
                "shell",
                crate::tooling::errors::ToolErrorCode::COMMAND_FAILED,
                format!(
                    "command exited with status {}; inspect stdout/stderr, fix the first real error, then rerun the smallest check",
                    captured.exit_code
                ),
            ))
        } else {
            Ok(output)
        }
    }
}

/// Structured shell capture used by the shell and project-task tools.
#[derive(Debug, Clone)]
pub(crate) struct ShellCapture {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub duration_ms: u64,
    /// Set when the shell was stopped by a hard preemption or tool deadline.
    pub preempted: Option<vp_providers::PreemptSnapshot>,
}

pub(crate) async fn run_sandboxed_shell_captured(
    context: &ToolContext,
    command: &str,
    timeout_duration: Duration,
) -> Result<ShellCapture> {
    run_sandboxed_shell_with_captured(context, "/bin/sh", &["-c"], command, timeout_duration).await
}

/// Login-shell variant used by the Integrator command for compatibility with
/// project setup scripts. It still runs under the same Seatbelt profile and
/// environment allowlist.
pub(crate) async fn run_sandboxed_login_shell(
    context: &ToolContext,
    command: &str,
    timeout_duration: Duration,
) -> Result<(i32, String)> {
    let captured =
        run_sandboxed_shell_with_captured(context, "/bin/sh", &["-lc"], command, timeout_duration)
            .await?;
    if let Some(snapshot) = &captured.preempted {
        return Err(anyhow!(
            "integration command was preempted during {} ({})",
            snapshot.phase.as_str(),
            snapshot.reason.as_str()
        ));
    }
    let mut text = captured.stdout;
    if !captured.stderr.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&captured.stderr);
    }
    Ok((captured.exit_code, text))
}

/// Typed foreground-shell timeout. Callers that only need an error string see
/// `command timed out after Ns`; `Shell::execute` downcasts to keep partial
/// output and map the failure to `COMMAND_TIMEOUT` without string matching.
#[derive(Debug)]
pub(crate) struct ShellTimeoutError {
    pub timeout_secs: u64,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub duration_ms: u64,
}

impl std::fmt::Display for ShellTimeoutError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "command timed out after {}s", self.timeout_secs)
    }
}

impl std::error::Error for ShellTimeoutError {}

/// How long the reader tasks may take to reach EOF after the tracked shell has
/// exited. Descendants that inherit stdout/stderr keep the pipes open; we never
/// wait on them indefinitely.
const SHELL_READER_DRAIN_GRACE: Duration = Duration::from_millis(500);

async fn run_sandboxed_shell_with_captured(
    context: &ToolContext,
    program: &str,
    args: &[&str],
    command: &str,
    timeout_duration: Duration,
) -> Result<ShellCapture> {
    let started = std::time::Instant::now();
    let mut process = sandboxed_command(context).await?;
    process
        .arg(program)
        .args(args)
        .arg(command)
        .stdin(Stdio::null());
    let mut child = process.spawn().context("spawning sandboxed shell")?;
    let pid = child
        .id()
        .and_then(|pid| i32::try_from(pid).ok())
        .ok_or_else(|| anyhow!("sandboxed shell has no process id"))?;
    let _group = ProcessGroupGuard::new(Some(pid as u32));
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("shell stdout pipe is unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow!("shell stderr pipe is unavailable"))?;
    let stdout_buffer = Arc::new(Mutex::new(ShellBuffer::default()));
    let stderr_buffer = Arc::new(Mutex::new(ShellBuffer::default()));
    let mut stdout_task = tokio::spawn(read_capped_stream_shared(
        stdout,
        Arc::clone(&stdout_buffer),
    ));
    let mut stderr_task = tokio::spawn(read_capped_stream_shared(
        stderr,
        Arc::clone(&stderr_buffer),
    ));
    let token = crate::preemption::current_token();
    let timeout_error = |stdout_buffer: &Arc<Mutex<ShellBuffer>>,
                         stderr_buffer: &Arc<Mutex<ShellBuffer>>|
     -> anyhow::Error {
        let stdout = snapshot_shell_buffer(stdout_buffer);
        let stderr = snapshot_shell_buffer(stderr_buffer);
        ShellTimeoutError {
            timeout_secs: timeout_duration.as_secs(),
            stdout: stdout.text,
            stderr: stderr.text,
            stdout_truncated: stdout.truncated,
            stderr_truncated: stderr.truncated,
            duration_ms: started.elapsed().as_millis() as u64,
        }
        .into()
    };
    let status = match token.as_ref() {
        Some(token) if token.is_preempted() => {
            terminate_shell_group(&mut child, pid, token.grace()).await;
            stdout_task.abort();
            stderr_task.abort();
            let stdout = snapshot_shell_buffer(&stdout_buffer);
            let stderr = snapshot_shell_buffer(&stderr_buffer);
            return Ok(ShellCapture {
                exit_code: -1,
                stdout: stdout.text,
                stderr: stderr.text,
                stdout_truncated: stdout.truncated,
                stderr_truncated: stderr.truncated,
                duration_ms: started.elapsed().as_millis() as u64,
                preempted: Some(token.snapshot().unwrap_or_else(|| {
                    crate::preemption::fallback_snapshot(
                        crate::preemption::Phase::Tool,
                        Some("shell"),
                    )
                })),
            });
        }
        Some(token) => {
            tokio::select! {
                result = timeout(timeout_duration, child.wait()) => match result {
                    Ok(status) => status?,
                    Err(_) => {
                        // Graceful TERM -> KILL on the whole group, then keep the
                        // partial output already captured in the shared buffers.
                        terminate_shell_group(&mut child, pid, token.grace()).await;
                        stdout_task.abort();
                        stderr_task.abort();
                        return Err(timeout_error(&stdout_buffer, &stderr_buffer));
                    }
                },
                _ = token.cancelled() => {
                    let grace = token.grace();
                    terminate_shell_group(&mut child, pid, grace).await;
                    stdout_task.abort();
                    stderr_task.abort();
                    let stdout = snapshot_shell_buffer(&stdout_buffer);
                    let stderr = snapshot_shell_buffer(&stderr_buffer);
                    return Ok(ShellCapture {
                        exit_code: -1,
                        stdout: stdout.text,
                        stderr: stderr.text,
                        stdout_truncated: stdout.truncated,
                        stderr_truncated: stderr.truncated,
                        duration_ms: started.elapsed().as_millis() as u64,
                        preempted: Some(
                            token.snapshot().unwrap_or_else(|| {
                                crate::preemption::fallback_snapshot(
                                    crate::preemption::Phase::Tool,
                                    Some("shell"),
                                )
                            }),
                        ),
                    });
                }
            }
        }
        None => match timeout(timeout_duration, child.wait()).await {
            Ok(status) => status?,
            Err(_) => {
                terminate_shell_group(&mut child, pid, vp_providers::ToolGrace::default()).await;
                stdout_task.abort();
                stderr_task.abort();
                return Err(timeout_error(&stdout_buffer, &stderr_buffer));
            }
        },
    };
    // The tracked shell exited. Descendants may still hold stdout/stderr open
    // (for example `sleep 60 &`), so reader joins are bounded and observe the
    // preemption token. If they do not finish, terminate the whole process
    // group and abort the readers instead of hanging the tool future.
    let drain_deadline = tokio::time::Instant::now() + SHELL_READER_DRAIN_GRACE;
    let readers_finished;
    if let Some(token) = token.as_ref() {
        tokio::select! {
            joined = tokio::time::timeout_at(drain_deadline, async {
                let _ = tokio::join!(&mut stdout_task, &mut stderr_task);
            }) => {
                readers_finished = joined.is_ok();
            }
            _ = token.cancelled() => {
                terminate_descendant_group(pid, token.grace()).await;
                stdout_task.abort();
                stderr_task.abort();
                let stdout = snapshot_shell_buffer(&stdout_buffer);
                let stderr = snapshot_shell_buffer(&stderr_buffer);
                return Ok(ShellCapture {
                    exit_code: -1,
                    stdout: stdout.text,
                    stderr: stderr.text,
                    stdout_truncated: stdout.truncated,
                    stderr_truncated: stderr.truncated,
                    duration_ms: started.elapsed().as_millis() as u64,
                    preempted: Some(token.snapshot().unwrap_or_else(|| {
                        crate::preemption::fallback_snapshot(
                            crate::preemption::Phase::Tool,
                            Some("shell"),
                        )
                    })),
                });
            }
        }
    } else {
        readers_finished = tokio::time::timeout_at(drain_deadline, async {
            let _ = tokio::join!(&mut stdout_task, &mut stderr_task);
        })
        .await
        .is_ok();
    }
    if !readers_finished {
        let grace = token
            .as_ref()
            .map(|token| token.grace())
            .unwrap_or_default();
        terminate_descendant_group(pid, grace).await;
        stdout_task.abort();
        stderr_task.abort();
    }
    let stdout = snapshot_shell_buffer(&stdout_buffer);
    let stderr = snapshot_shell_buffer(&stderr_buffer);
    Ok(ShellCapture {
        exit_code: status.code().unwrap_or(-1),
        stdout: stdout.text,
        stderr: stderr.text,
        stdout_truncated: stdout.truncated,
        stderr_truncated: stderr.truncated,
        duration_ms: started.elapsed().as_millis() as u64,
        preempted: None,
    })
}

/// Terminate processes remaining in a shell's process group after the tracked
/// shell itself has exited: bounded TERM -> KILL. No-op when the group is gone.
async fn terminate_descendant_group(pid: i32, grace: vp_providers::ToolGrace) {
    #[cfg(unix)]
    {
        if !process_group_alive(pid) {
            return;
        }
        // SAFETY: negative pid targets the process group created with
        // process_group(0).
        unsafe {
            libc::kill(-pid, libc::SIGTERM);
        }
        let escalation = grace
            .kill_escalation
            .min(Duration::from_millis(500))
            .max(Duration::from_millis(50));
        let deadline = tokio::time::Instant::now() + escalation;
        while tokio::time::Instant::now() < deadline {
            if !process_group_alive(pid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if process_group_alive(pid) {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        let kill_deadline = tokio::time::Instant::now()
            + grace
                .grace
                .min(Duration::from_millis(500))
                .max(Duration::from_millis(50));
        while tokio::time::Instant::now() < kill_deadline {
            if !process_group_alive(pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (pid, grace);
    }
}

fn process_group_alive(pgid: i32) -> bool {
    #[cfg(unix)]
    unsafe {
        if libc::kill(-pgid, 0) == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pgid;
        false
    }
}

/// Bounded TERM → KILL escalation for one shell process group. `grace` is the
/// final wait for the child to be reaped after SIGKILL; `kill_escalation` is
/// the TERM → KILL window. Both are clamped by the project policy before they
/// reach this function and can never be infinite.
async fn terminate_shell_group(
    child: &mut tokio::process::Child,
    pid: i32,
    grace: vp_providers::ToolGrace,
) {
    #[cfg(unix)]
    unsafe {
        // SAFETY: a negative pid targets the process group created with
        // process_group(0). ESRCH is the expected no-op when it already exited.
        libc::kill(-pid, libc::SIGTERM);
    }
    if timeout(grace.kill_escalation, child.wait()).await.is_ok() {
        return;
    }
    #[cfg(unix)]
    unsafe {
        // SAFETY: see above; SIGKILL is the bounded escalation step.
        libc::kill(-pid, libc::SIGKILL);
    }
    let _ = timeout(grace.grace, child.wait()).await;
}

#[derive(Default)]
struct ShellBuffer {
    bytes: Vec<u8>,
    truncated: bool,
}

fn snapshot_shell_buffer(buffer: &Mutex<ShellBuffer>) -> CappedStream {
    let buffer = buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    CappedStream {
        text: String::from_utf8_lossy(&buffer.bytes).to_string(),
        truncated: buffer.truncated,
    }
}

async fn read_capped_stream_shared<R>(mut reader: R, buffer: Arc<Mutex<ShellBuffer>>)
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(read) => {
                let mut buffer = buffer
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let remaining = MAX_SHELL_STREAM_BYTES.saturating_sub(buffer.bytes.len());
                if remaining > 0 {
                    buffer
                        .bytes
                        .extend_from_slice(&chunk[..read.min(remaining)]);
                }
                if read > remaining {
                    buffer.truncated = true;
                }
            }
            Err(_) => break,
        }
    }
}

pub(crate) struct CappedStream {
    text: String,
    truncated: bool,
}

/// Kills the command's process group when dropped. `kill_on_drop` only kills the
/// direct sandbox-exec child; a shell can spawn background processes that would
/// otherwise survive cancellation or timeout.
struct ProcessGroupGuard(Option<i32>);

impl ProcessGroupGuard {
    fn new(pid: Option<u32>) -> Self {
        Self(pid.and_then(|pid| i32::try_from(pid).ok()))
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.0 {
            // SAFETY: kill(2) with a negative pid targets the process group we
            // created with process_group(0). ESRCH is the expected no-op when
            // the group has already exited.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
}

/// Return the worktree-specific Git directory and the shared common directory.
/// Linked worktrees keep only a `.git` file in the checkout; both paths are
/// needed so normal Git writes (index, refs, objects, logs) keep working.
fn git_metadata_dirs(root: &Path, project_root: &Path) -> Result<(PathBuf, PathBuf)> {
    // A checked-out verification clone (or any standalone repository) owns its
    // own `.git` directory. It must never fall back to the source project's Git
    // metadata, otherwise a supposedly read-only shell can rewrite source refs.
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        let git_dir = dot_git
            .canonicalize()
            .with_context(|| format!("resolving Git directory {}", dot_git.display()))?;
        let common_dir = resolve_common_dir(&git_dir);
        return Ok((git_dir, common_dir));
    }
    if !dot_git.exists() {
        // A probe/scratch directory that is not a repository. It gets a
        // non-existent Git parameter so the sandbox grants no project metadata.
        let placeholder = root.join(".git");
        return Ok((placeholder.clone(), placeholder));
    }

    let project_git = resolve_git_dir(project_root).unwrap_or_else(|| project_root.join(".git"));
    let resolved_common = resolve_common_dir(&project_git);
    let project_common = if is_git_dir(&resolved_common) {
        resolved_common
    } else {
        project_root.join(".git")
    };
    let worktrees_root = project_common.join("worktrees");
    let Some(git_dir) = resolve_git_dir(root) else {
        return Err(anyhow!(
            "refusing to run shell with an invalid Git pointer in {}",
            root.display()
        ));
    };
    if !git_dir.starts_with(&worktrees_root) {
        return Err(anyhow!(
            "refusing to run shell with Git metadata outside {}",
            worktrees_root.display()
        ));
    }
    let common_dir = resolve_common_dir(&git_dir);
    if common_dir != project_common {
        return Err(anyhow!(
            "refusing to run shell with unexpected Git common directory {}",
            common_dir.display()
        ));
    }
    Ok((git_dir, common_dir))
}

fn is_git_dir(path: &Path) -> bool {
    path.is_dir() && path.join("HEAD").is_file() && path.join("objects").is_dir()
}

fn resolve_git_dir(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return dot_git.canonicalize().ok();
    }
    let content = std::fs::read_to_string(&dot_git).ok()?;
    let path = content.lines().next()?.strip_prefix("gitdir:")?.trim();
    let path = PathBuf::from(path);
    let path = if path.is_absolute() {
        path
    } else {
        root.join(path)
    };
    path.canonicalize().ok()
}

fn resolve_common_dir(git_dir: &Path) -> PathBuf {
    std::fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .and_then(|content| {
            let path = PathBuf::from(content.trim());
            let path = if path.is_absolute() {
                path
            } else {
                git_dir.join(path)
            };
            path.canonicalize().ok()
        })
        .unwrap_or_else(|| git_dir.to_path_buf())
}

pub(crate) fn build_globset(pattern: &str) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    builder.add(Glob::new(pattern)?);
    Ok(builder.build()?)
}

#[allow(clippy::result_large_err)] // the typed failure carries the stable contract
pub(crate) fn safe_existing_path(
    root: &Path,
    relative: &str,
) -> std::result::Result<PathBuf, crate::tooling::errors::ToolFailure> {
    use crate::tooling::errors::{ToolErrorCode, ToolFailure};
    let root = root.canonicalize().map_err(|error| {
        ToolFailure::new(
            ToolErrorCode::READ_FAILED,
            format!("cannot resolve worktree root: {error}"),
        )
    })?;
    let path = Path::new(relative);
    if path.is_absolute() {
        return Err(ToolFailure::new(
            ToolErrorCode::PATH_ESCAPE,
            "absolute paths are not allowed",
        ));
    }
    let path = root
        .join(path)
        .canonicalize()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => ToolFailure::new(
                ToolErrorCode::FILE_NOT_FOUND,
                format!("path does not exist: {relative}"),
            ),
            std::io::ErrorKind::PermissionDenied => ToolFailure::new(
                ToolErrorCode::PERMISSION_DENIED,
                format!("permission denied while resolving: {relative}"),
            ),
            _ => ToolFailure::new(
                ToolErrorCode::READ_FAILED,
                format!("cannot resolve path: {relative}"),
            ),
        })?;
    if !path.starts_with(&root) {
        return Err(ToolFailure::new(
            ToolErrorCode::PATH_ESCAPE,
            "path escapes the project root",
        ));
    }
    Ok(path)
}

#[allow(clippy::result_large_err)] // the typed failure carries the stable contract
pub(crate) fn safe_write_path(
    root: &Path,
    relative: &str,
) -> std::result::Result<PathBuf, crate::tooling::errors::ToolFailure> {
    use crate::tooling::errors::{ToolErrorCode, ToolFailure};
    let root = root.canonicalize().map_err(|error| {
        ToolFailure::new(
            ToolErrorCode::WRITE_FAILED,
            format!("cannot resolve worktree root: {error}"),
        )
    })?;
    let path = Path::new(relative);
    if path.is_absolute() {
        return Err(ToolFailure::new(
            ToolErrorCode::PATH_ESCAPE,
            "absolute paths are not allowed",
        ));
    }
    if path.components().any(|component| {
        !matches!(
            component,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    }) {
        return Err(ToolFailure::new(
            ToolErrorCode::PATH_ESCAPE,
            "path must stay inside the project root",
        ));
    }
    if path.file_name().is_none() {
        return Err(ToolFailure::new(
            ToolErrorCode::INVALID_ARGUMENT,
            "file name is required",
        ));
    }
    if path.components().any(|component| {
        component
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(".git")
    }) {
        return Err(ToolFailure::new(
            ToolErrorCode::PATH_ESCAPE,
            "refusing to write Git metadata through a file tool",
        ));
    }
    let target = root.join(path);
    let mut ancestor = target
        .parent()
        .ok_or_else(|| {
            ToolFailure::new(
                ToolErrorCode::INVALID_ARGUMENT,
                "parent directory is required",
            )
        })?
        .to_path_buf();
    while !ancestor.exists() {
        ancestor = ancestor
            .parent()
            .ok_or_else(|| {
                ToolFailure::new(ToolErrorCode::PATH_ESCAPE, "no existing ancestor for path")
            })?
            .to_path_buf();
    }
    let canonical_ancestor = ancestor.canonicalize().map_err(|error| {
        ToolFailure::new(
            ToolErrorCode::WRITE_FAILED,
            format!("cannot resolve parent directory: {error}"),
        )
    })?;
    if !canonical_ancestor.starts_with(&root) {
        return Err(ToolFailure::new(
            ToolErrorCode::PATH_ESCAPE,
            "path escapes the project root",
        ));
    }
    if target
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return Err(ToolFailure::new(
            ToolErrorCode::SYMLINK_REFUSED,
            "refusing to write through a symlink",
        ));
    }
    Ok(target)
}

pub(crate) fn path_is_git_metadata(root: &Path, path: &Path) -> bool {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    path.strip_prefix(root)
        .ok()
        .and_then(|relative| relative.components().next())
        .is_some_and(|component| {
            component
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(".git")
        })
}

/// Cap machine-readable tool payloads before they enter the event stream. The
/// provider-facing text is already bounded; this prevents a verbose structured
/// result from bloating persisted events.
pub(crate) fn bounded_structured(value: Option<Value>) -> Option<Value> {
    const MAX_STRUCTURED_BYTES: usize = 1_000_000;
    let value = value?;
    let text = serde_json::to_string(&value).ok()?;
    if text.len() <= MAX_STRUCTURED_BYTES {
        return Some(value);
    }
    let summary = value
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or("structured result exceeded the event cap");
    // Test/test-cache evidence relies on these small fields. Dropping them
    // from a verbose result made a real passing test look like no evidence.
    let source = value.get("result").unwrap_or(&value);
    Some(json!({
        "truncated": true,
        "summary": summary,
        "original_bytes": text.len(),
        "command": source.get("command"),
        "kind": source.get("kind"),
        "ok": source.get("ok"),
        "exit_code": source.get("exit_code"),
        "output_ref": value.get("output_ref").or_else(|| source.get("output_ref")),
        "total_bytes": value.get("total_bytes").or_else(|| source.get("total_bytes")),
        "preview_bytes": value.get("preview_bytes").or_else(|| source.get("preview_bytes")),
        "lines": value.get("lines").or_else(|| source.get("lines")),
        "note": "full result is available in the tool text; structured data was capped at 32 KiB",
    }))
}

pub(crate) fn truncate(mut content: String) -> String {
    if content.len() > MAX_TOOL_OUTPUT {
        let mut end = MAX_TOOL_OUTPUT;
        while end > 0 && !content.is_char_boundary(end) {
            end -= 1;
        }
        content.truncate(end);
        content.push_str("\n… output truncated");
    }
    content
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn ctx() -> (TempDir, ToolContext) {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("hello.txt"), "hello\nworld\n").unwrap();
        let root = dir.path().to_path_buf();
        let sandbox_root = dir.path().join(".sandbox");
        let home = dir.path().join("home");
        (
            dir,
            ToolContext {
                root: root.clone(),
                project_root: root,
                sandbox_root,
                home,
                restrict_home: false,
                read_jail: false,
                git_branch: None,
                secret_roots: Vec::new(),
                network_allowed: true,
                remote: None,
                session_id: None,
                agent_id: None,
                task_id: None,
                process_supervisor: None,
                test_cache: None,
            },
        )
    }

    #[tokio::test]
    async fn reads_files_and_rejects_escape() {
        let (_dir, context) = ctx();
        let output = ReadFile
            .execute(&context, json!({"path": "hello.txt"}))
            .await
            .unwrap();
        assert!(output.content.contains("hello"));
        let error = ReadFile
            .execute(&context, json!({"path": "../../etc/passwd"}))
            .await;
        assert!(error.is_err());
    }

    #[tokio::test]
    async fn shell_exposes_the_worktree_and_scratch_paths() {
        let (dir, context) = ctx();
        let output = Shell
            .execute(
                &context,
                json!({"command": "printf '%s\\n%s\\n' \"$VERLINPARK_WORKTREE\" \"$VERLINPARK_SCRATCH\""}),
            )
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        let root = dir.path().canonicalize().unwrap();
        let scratch = context.sandbox_root.canonicalize().unwrap();
        assert!(output.content.contains(root.to_str().unwrap()));
        assert!(output.content.contains(scratch.to_str().unwrap()));
    }

    #[tokio::test]
    async fn truncated_hash_errors_explain_the_full_hash_requirement() {
        let (_dir, context) = ctx();
        let full = sha256_hex(b"hello\nworld\n");
        let truncated = &full[..12];

        let edit = EditFile
            .execute(
                &context,
                json!({
                    "path": "hello.txt",
                    "old_string": "world",
                    "new_string": "there",
                    "expected_sha256": truncated,
                }),
            )
            .await
            .unwrap();
        assert!(edit.is_error);
        let structured = edit.structured.unwrap();
        assert_eq!(structured["code"], "HASH_MISMATCH");
        assert_eq!(structured["actual_sha256"], full);
        assert!(
            structured["hint"]
                .as_str()
                .unwrap_or_default()
                .contains("full 64-character")
        );

        let write = WriteFile
            .execute(
                &context,
                json!({
                    "path": "hello.txt",
                    "content": "replacement\n",
                    "expected_sha256": truncated,
                }),
            )
            .await
            .unwrap();
        assert!(write.is_error);
        assert_eq!(write.structured.unwrap()["code"], "HASH_MISMATCH");
    }

    #[tokio::test]
    async fn greps_files() {
        let (_dir, context) = ctx();
        let output = Grep
            .execute(&context, json!({"pattern": "world", "path": "."}))
            .await
            .unwrap();
        assert!(output.content.contains("hello.txt:2"));
    }

    #[test]
    fn registry_tool_names_are_unique_and_cover_the_tooling_wave() {
        let registry = ToolRegistry::default_tools();
        let names = registry
            .schemas()
            .into_iter()
            .map(|schema| schema.name)
            .collect::<Vec<_>>();
        let unique = names.iter().collect::<std::collections::HashSet<_>>();
        assert_eq!(names.len(), unique.len(), "duplicate tool names: {names:?}");
        for expected in [
            "apply_patch",
            "find_files",
            "project_profile",
            "run_project_task",
            "git",
            "repo_map",
            "lsp_query",
            "web_search",
            "read_pdf",
            "read_image",
            "read_document",
            "data_query",
            "process",
            "local_http",
        ] {
            assert!(
                names.iter().any(|name| name == expected),
                "missing {expected}"
            );
        }
    }

    #[test]
    fn extracts_html_title_and_links() {
        let html = r##"<html><head><title>Example &amp; Docs</title></head><body>
            <a href="/guide">Guide</a><a href="https://example.com/x">X</a>
            <a href="#local">skip</a></body></html>"##;
        assert_eq!(html_title(html).as_deref(), Some("Example & Docs"));
        let base = reqwest::Url::parse("https://example.com/docs/").unwrap();
        let links = html_links(html, &base);
        assert!(links.contains(&"https://example.com/guide".to_string()));
        assert!(links.contains(&"https://example.com/x".to_string()));
        assert!(!links.iter().any(|link| link.contains("#local")));
    }

    #[tokio::test]
    async fn writes_files_and_runs_shell() {
        let (_dir, context) = ctx();
        let written = WriteFile
            .execute(&context, json!({"path": "new.txt", "content": "new"}))
            .await
            .unwrap();
        assert!(!written.is_error);
        let nested = WriteFile
            .execute(
                &context,
                json!({"path": "src/deep/new.txt", "content": "nested"}),
            )
            .await
            .unwrap();
        assert!(!nested.is_error);
        assert!(context.root.join("src/deep/new.txt").exists());
        let shell = Shell
            .execute(&context, json!({"command": "cat new.txt"}))
            .await
            .unwrap();
        assert!(shell.content.contains("new"));
        let escape = WriteFile
            .execute(&context, json!({"path": "../outside.txt", "content": "x"}))
            .await;
        assert!(escape.is_err());
    }

    #[tokio::test]
    async fn refuses_to_write_git_metadata_through_file_tools() {
        let (_dir, context) = ctx();
        std::fs::create_dir_all(context.root.join(".git")).unwrap();
        std::fs::write(context.root.join(".git/config"), "[core]\n").unwrap();
        let write = WriteFile
            .execute(&context, json!({"path": ".git/config", "content": "x"}))
            .await;
        assert!(write.is_err());
        let case_variant = WriteFile
            .execute(&context, json!({"path": ".GIT/config", "content": "x"}))
            .await;
        assert!(case_variant.is_err());
        let edit = EditFile
            .execute(
                &context,
                json!({"path": ".git/config", "old_string": "[core]", "new_string": "x"}),
            )
            .await
            .unwrap();
        assert!(edit.is_error);
        assert_eq!(
            std::fs::read_to_string(context.root.join(".git/config")).unwrap(),
            "[core]\n"
        );
    }

    #[tokio::test]
    async fn edits_files_with_exact_unique_matches() {
        let (_dir, context) = ctx();
        let edited = EditFile
            .execute(
                &context,
                json!({"path": "hello.txt", "old_string": "world", "new_string": "park"}),
            )
            .await
            .unwrap();
        assert!(!edited.is_error);
        let content = std::fs::read_to_string(context.root.join("hello.txt")).unwrap();
        assert_eq!(content, "hello\npark\n");

        std::fs::write(context.root.join("dup.txt"), "same same\n").unwrap();
        let ambiguous = EditFile
            .execute(
                &context,
                json!({"path": "dup.txt", "old_string": "same", "new_string": "x"}),
            )
            .await
            .unwrap();
        assert!(ambiguous.is_error);
        let replaced = EditFile
            .execute(
                &context,
                json!({
                    "path": "dup.txt",
                    "old_string": "same",
                    "new_string": "x",
                    "replace_all": true
                }),
            )
            .await
            .unwrap();
        assert!(!replaced.is_error);
        assert_eq!(
            std::fs::read_to_string(context.root.join("dup.txt")).unwrap(),
            "x x\n"
        );
    }

    #[test]
    fn blocks_private_and_special_ip_ranges() {
        for address in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "198.18.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "::1",
            "::",
            "fc00::1",
            "fe80::1",
            "2001:db8::1",
            "2001::1",
            "2002:7f00:1::1",
            "::192.168.1.1",
            "::ffff:127.0.0.1",
        ] {
            let ip = address.parse().unwrap();
            assert!(is_blocked_ip(ip), "{address} should be blocked");
        }
        for address in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111"] {
            let ip = address.parse().unwrap();
            assert!(!is_blocked_ip(ip), "{address} should be public");
        }
        assert!(is_blocked_host("localhost"));
        assert!(is_blocked_host("printer.local."));
        assert!(is_blocked_host("metadata.internal"));
        assert!(!is_blocked_host("example.com"));
    }

    #[tokio::test]
    async fn rejects_hostnames_that_resolve_to_loopback() {
        assert!(resolve_public_address("localhost", 80).await.is_err());
    }

    #[tokio::test]
    async fn blocks_local_fetches() {
        let (_dir, context) = ctx();
        let output = FetchUrl
            .execute(&context, json!({"url": "http://127.0.0.1:1/"}))
            .await
            .unwrap();
        assert!(output.is_error);
        let output = FetchUrl
            .execute(&context, json!({"url": "file:///etc/passwd"}))
            .await
            .unwrap();
        assert!(output.is_error);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_confines_writes_to_worktree_and_scratch() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("worktree");
        std::fs::create_dir(&root).unwrap();
        let context = ToolContext {
            root: root.clone(),
            project_root: root.clone(),
            sandbox_root: dir.path().join("sandbox"),
            home: dir.path().join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: None,
            secret_roots: Vec::new(),
            network_allowed: true,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let inside = Shell
            .execute(&context, json!({"command": "echo inside > inside.txt"}))
            .await
            .unwrap();
        assert!(!inside.is_error, "{}", inside.content);
        assert!(root.join("inside.txt").exists());

        let outside = dir.path().join("outside.txt");
        let escaped = Shell
            .execute(
                &context,
                json!({"command": format!("echo bad > {}", outside.display())}),
            )
            .await
            .unwrap();
        assert!(escaped.is_error, "{}", escaped.content);
        assert!(!outside.exists());

        let scratch = Shell
            .execute(
                &context,
                json!({"command": "mktemp >/dev/null; echo tmp-ok"}),
            )
            .await
            .unwrap();
        assert!(!scratch.is_error, "{}", scratch.content);
        assert!(scratch.content.contains("tmp-ok"));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_home_read_jail_denies_secrets_but_allows_worktree() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("worktree");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("visible.txt"), "worktree\n").unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join("secret.txt"), "secret\n").unwrap();
        let context = ToolContext {
            root: root.clone(),
            project_root: root.clone(),
            sandbox_root: dir.path().join("sandbox"),
            secret_roots: Vec::new(),
            network_allowed: true,
            home: home.clone(),
            restrict_home: true,
            read_jail: false,
            git_branch: None,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let visible = Shell
            .execute(&context, json!({"command": "cat visible.txt"}))
            .await
            .unwrap();
        assert!(!visible.is_error, "{}", visible.content);
        assert!(visible.content.contains("worktree"));

        let secret = Shell
            .execute(&context, json!({"command": "cat $HOME/secret.txt"}))
            .await
            .unwrap();
        assert!(secret.is_error, "{}", secret.content);
        assert!(secret.content.contains("Operation not permitted"));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_read_jail_denies_home_siblings_but_allows_worktree() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("worktree");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("visible.txt"), "worktree\n").unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join("secret.txt"), "secret\n").unwrap();
        let context = ToolContext {
            root: root.clone(),
            project_root: root.clone(),
            sandbox_root: dir.path().join("sandbox"),
            secret_roots: Vec::new(),
            network_allowed: true,
            home,
            restrict_home: false,
            read_jail: true,
            git_branch: None,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let visible = Shell
            .execute(&context, json!({"command": "cat visible.txt"}))
            .await
            .unwrap();
        assert!(!visible.is_error, "{}", visible.content);
        assert!(visible.content.contains("worktree"));

        let secret = Shell
            .execute(&context, json!({"command": "cat ../home/secret.txt"}))
            .await
            .unwrap();
        assert!(secret.is_error, "{}", secret.content);
        assert!(secret.content.contains("Operation not permitted"));

        let system = Shell
            .execute(&context, json!({"command": "cat /etc/hosts >/dev/null"}))
            .await
            .unwrap();
        assert!(!system.is_error, "{}", system.content);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_network_policy_can_deny_access() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("worktree");
        std::fs::create_dir(&root).unwrap();
        let context = ToolContext {
            root: root.clone(),
            project_root: root,
            sandbox_root: dir.path().join("sandbox"),
            home: dir.path().join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: None,
            secret_roots: Vec::new(),
            network_allowed: false,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let output = Shell
            .execute(
                &context,
                json!({"command": "curl -sS --max-time 2 https://example.com >/dev/null"}),
            )
            .await
            .unwrap();
        assert!(output.is_error, "{}", output.content);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_timeout_kills_background_processes() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("worktree");
        std::fs::create_dir(&root).unwrap();
        let context = ToolContext {
            root: root.clone(),
            project_root: root.clone(),
            sandbox_root: dir.path().join("sandbox"),
            home: dir.path().join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: None,
            secret_roots: Vec::new(),
            network_allowed: true,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let started = std::time::Instant::now();
        let result = Shell
            .execute(
                &context,
                json!({
                    "command": "(sleep 2; echo survived > marker) & wait",
                    "timeout_secs": 1
                }),
            )
            .await;
        let result = result.unwrap();
        assert!(result.is_error, "{}", result.content);
        assert!(result.content.contains("timed out"));
        assert!(started.elapsed() < Duration::from_secs(3));
        tokio::time::sleep(Duration::from_millis(2200)).await;
        assert!(!root.join("marker").exists());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_schema_exposes_background_parallel_and_name() {
        let schema = Shell.schema();
        let properties = &schema["properties"];
        assert_eq!(properties["background"]["type"], "boolean");
        assert_eq!(properties["parallel"]["type"], "boolean");
        assert_eq!(properties["name"]["type"], "string");
        assert!(
            properties["timeout_secs"]["description"]
                .as_str()
                .unwrap_or_default()
                .contains("foreground")
        );
        let (dir, context) = ctx();
        let output = Shell
            .execute(
                &context,
                json!({"command": "printf 'parallel-ok\\n'", "parallel": true}),
            )
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        assert!(output.content.contains("parallel-ok"), "{}", output.content);
        drop(dir);
    }

    #[tokio::test]
    async fn fetch_url_respects_network_denied_policy() {
        let (_dir, mut context) = ctx();
        context.network_allowed = false;
        let output = FetchUrl
            .execute(&context, json!({"url": "https://example.com"}))
            .await
            .unwrap();
        assert!(output.is_error);
        assert!(
            output.content.contains("NETWORK_DENIED"),
            "{}",
            output.content
        );
        let failure = output.failure.expect("typed failure");
        assert_eq!(
            failure.code,
            crate::tooling::errors::ToolErrorCode::NETWORK_DENIED
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_background_without_supervision_context_is_a_typed_error() {
        let (_dir, context) = ctx();
        let output = Shell
            .execute(
                &context,
                json!({"command": "printf 'must-not-run > marker'", "background": true}),
            )
            .await
            .unwrap();
        assert!(output.is_error);
        let failure = output.failure.expect("typed failure");
        assert_eq!(
            failure.code,
            crate::tooling::errors::ToolErrorCode::PROCESS_FAILED
        );
        assert!(!context.root.join("marker").exists());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_background_starts_supervised_process_and_can_be_stopped() {
        use crate::process_supervisor::ProcessSupervisor;
        use crate::tooling::process::ProcessTool;
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("worktree");
        std::fs::create_dir(&root).unwrap();
        let data = TempDir::new().unwrap();
        let store = vp_store::Store::open(data.path()).unwrap();
        let project = store
            .add_project(root.to_string_lossy().as_ref(), None)
            .unwrap();
        let session = store
            .create_session(&project.id, "background shell test")
            .unwrap();
        let supervisor = std::sync::Arc::new(ProcessSupervisor::new(store.clone()));
        let context = ToolContext {
            root: root.clone(),
            project_root: root.clone(),
            sandbox_root: data.path().join("sandbox").join(&session.id),
            secret_roots: Vec::new(),
            network_allowed: true,
            home: dir.path().join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: None,
            remote: None,
            session_id: Some(session.id.clone()),
            agent_id: None,
            task_id: None,
            process_supervisor: Some(supervisor.clone()),
            test_cache: None,
        };
        let started = std::time::Instant::now();
        let output = Shell
            .execute(
                &context,
                json!({
                    "command": "printf 'bg-ready\\n'; sleep 30",
                    "background": true,
                    "name": "bg-test"
                }),
            )
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "background shell blocked for {:?}",
            started.elapsed()
        );
        let structured = output.structured.expect("structured");
        assert_eq!(structured["background"], true);
        let id = structured["process_id"].as_str().unwrap().to_string();
        assert_eq!(structured["status"], "running");
        assert!(
            output.content.contains("process action=status")
                && output.content.contains(&format!("process_id={id}")),
            "{}",
            output.content
        );
        let row = supervisor.get(&session.id, &id).unwrap();
        assert_eq!(row.state, "running");
        assert!(row.pid.unwrap() > 0);
        let stopped = ProcessTool
            .execute(
                &context,
                json!({"action": "stop", "process_id": id, "grace_secs": 2}),
            )
            .await
            .unwrap();
        assert!(!stopped.is_error, "{}", stopped.content);
        let row = supervisor.get(&session.id, &id).unwrap();
        assert_eq!(row.state, "stopped");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_token_timeout_returns_command_timeout_with_partial_output() {
        let (dir, context) = ctx();
        let token = crate::preemption::Token::disabled();
        let output = crate::preemption::scope_token(
            token,
            Shell.execute(
                &context,
                json!({
                    "command": "printf 'partial-line\\n'; sleep 5",
                    "timeout_secs": 1
                }),
            ),
        )
        .await
        .unwrap();
        assert!(output.is_error, "{}", output.content);
        let failure = output.failure.expect("typed failure");
        assert_eq!(
            failure.code,
            crate::tooling::errors::ToolErrorCode::COMMAND_TIMEOUT
        );
        assert!(output.content.contains("timed out"), "{}", output.content);
        assert!(
            output.content.contains("partial-line"),
            "partial output retained: {}",
            output.content
        );
        let structured = output.structured.unwrap();
        assert_eq!(structured["timed_out"], true);
        assert_eq!(structured["timeout_secs"], 1);
        drop(dir);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_preemption_does_not_hang_on_pipe_holding_background_child() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("worktree");
        std::fs::create_dir(&root).unwrap();
        let context = ToolContext {
            root: root.clone(),
            project_root: root.clone(),
            sandbox_root: dir.path().join("sandbox"),
            home: dir.path().join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: None,
            secret_roots: Vec::new(),
            network_allowed: true,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let token = crate::preemption::Token::disabled();
        let trigger = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            trigger.trigger(
                crate::preemption::Reason::Explicit,
                crate::preemption::Phase::Tool,
                true,
            );
        });
        let started = std::time::Instant::now();
        let output = crate::preemption::scope_token(
            token,
            Shell.execute(
                &context,
                json!({
                    "command": "(sleep 1; echo survived > marker) & printf 'started\\n'; exit 0",
                    "timeout_secs": 30
                }),
            ),
        )
        .await
        .unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "shell waited on a pipe-holding child for {:?}",
            started.elapsed()
        );
        assert!(output.is_error, "{}", output.content);
        assert!(output.content.contains("PREEMPTED"), "{}", output.content);
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(
            !root.join("marker").exists(),
            "background child survived shell preemption"
        );
    }

    #[tokio::test]
    async fn shell_output_is_bounded() {
        let (dir, context) = ctx();
        std::fs::write(dir.path().join("large.txt"), vec![b'x'; 3_000_000]).unwrap();
        let output = Shell
            .execute(&context, json!({"command": "cat large.txt"}))
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        assert!(output.content.contains("stdout capped at 1 MiB"));
        assert!(output.content.len() < MAX_SHELL_STREAM_BYTES + 4_000);
        drop(dir);
    }

    #[tokio::test]
    async fn read_file_rejects_oversized_files() {
        let (dir, context) = ctx();
        let path = dir.path().join("large.bin");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_READ_FILE_BYTES + 1).unwrap();
        let output = ReadFile
            .execute(&context, json!({"path": "large.bin"}))
            .await
            .unwrap();
        assert!(output.is_error);
        assert!(output.content.contains("read_file is limited"));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_allows_git_writes_in_a_linked_worktree() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        run_std_git(&repo, &["init", "-q"]);
        run_std_git(&repo, &["config", "user.email", "test@example.com"]);
        run_std_git(&repo, &["config", "user.name", "Test"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        run_std_git(&repo, &["add", "a.txt"]);
        run_std_git(&repo, &["commit", "-qm", "init"]);
        let worktree = dir.path().join("task");
        run_std_git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                worktree.to_str().unwrap(),
                "-b",
                "task",
            ],
        );
        let context = ToolContext {
            root: worktree.clone(),
            project_root: repo.clone(),
            sandbox_root: dir.path().join("sandbox"),
            home: dir.path().join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: Some("task".to_string()),
            secret_roots: Vec::new(),
            network_allowed: true,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let output = Shell
            .execute(
                &context,
                json!({
                    "command": "echo two > b.txt && git add b.txt && git -c user.email=test@example.com -c user.name=Test commit -qm task && git log --oneline -1"
                }),
            )
            .await
            .unwrap();
        assert!(!output.is_error, "{}", output.content);
        assert!(worktree.join("b.txt").exists());
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(&worktree)
            .args(["status", "--porcelain"])
            .output()
            .unwrap();
        assert!(status.status.success());
        assert!(status.stdout.is_empty());

        let common = repo.join(".git");
        for target in [common.join("config"), common.join("hooks/pre-commit")] {
            let output = Shell
                .execute(
                    &context,
                    json!({"command": format!("echo hacked >> {}", target.display())}),
                )
                .await
                .unwrap();
            assert!(output.is_error, "{} was writable", target.display());
        }

        let pristine_gitfile = std::fs::read_to_string(worktree.join(".git")).unwrap();
        let output = Shell
            .execute(&context, json!({"command": "echo hacked > .git"}))
            .await
            .unwrap();
        assert!(output.is_error, "{}", output.content);
        assert_eq!(
            std::fs::read_to_string(worktree.join(".git")).unwrap(),
            pristine_gitfile
        );

        let output = Shell
            .execute(
                &context,
                json!({"command": "git update-ref refs/heads/main HEAD"}),
            )
            .await
            .unwrap();
        assert!(output.is_error, "{}", output.content);

        let output = Shell
            .execute(
                &context,
                json!({"command": "echo hacked > \"$(git rev-parse --git-dir)/HEAD\""}),
            )
            .await
            .unwrap();
        assert!(output.is_error, "{}", output.content);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn shell_does_not_trust_a_tampered_git_file() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        run_std_git(&repo, &["init", "-q"]);
        let worktree = dir.path().join("task");
        std::fs::create_dir(&worktree).unwrap();
        let target = dir.path().join("outside");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", target.display()),
        )
        .unwrap();
        let context = ToolContext {
            root: worktree,
            project_root: repo,
            sandbox_root: dir.path().join("sandbox"),
            home: dir.path().join("home"),
            restrict_home: false,
            read_jail: false,
            git_branch: None,
            secret_roots: Vec::new(),
            network_allowed: true,
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        let output = Shell
            .execute(
                &context,
                json!({"command": format!("echo pwn > {}/file", target.display())}),
            )
            .await
            .unwrap();
        assert!(output.is_error, "{}", output.content);
        assert!(!target.join("file").exists());
    }

    #[tokio::test]
    async fn missing_read_path_returns_a_coded_failure() {
        let (_dir, context) = ctx();
        let error = ReadFile
            .execute(&context, json!({"path": "does-not-exist.txt"}))
            .await
            .expect_err("missing file must fail");
        let failure = error
            .downcast_ref::<crate::tooling::errors::ToolFailure>()
            .expect("safe_existing_path returns a coded failure");
        assert_eq!(
            failure.code,
            crate::tooling::errors::ToolErrorCode::FILE_NOT_FOUND
        );
        assert!(!failure.retryable);
    }

    #[tokio::test]
    async fn core_tool_failures_map_to_stable_codes() {
        use crate::tooling::errors::{ToolErrorCode, failure_from_anyhow};

        let (_dir, context) = ctx();

        let error = ReadFile
            .execute(&context, json!({"path": "missing.txt"}))
            .await
            .expect_err("missing read");
        assert_eq!(
            error
                .downcast_ref::<crate::tooling::errors::ToolFailure>()
                .expect("typed failure")
                .code,
            ToolErrorCode::FILE_NOT_FOUND
        );

        let error = WriteFile
            .execute(&context, json!({"path": "../escape.txt", "content": "x"}))
            .await
            .expect_err("path escape");
        assert_eq!(
            error
                .downcast_ref::<crate::tooling::errors::ToolFailure>()
                .expect("typed failure")
                .code,
            ToolErrorCode::PATH_ESCAPE
        );

        let edit = EditFile
            .execute(
                &context,
                json!({"path": "hello.txt", "old_string": "", "new_string": "x"}),
            )
            .await
            .unwrap();
        assert_eq!(edit.structured.unwrap()["code"], "INVALID_ARGUMENT");

        let patch = crate::tooling::files::ApplyPatch
            .execute(&context, json!({"patch": "not a patch"}))
            .await
            .unwrap();
        assert!(patch.is_error);
        let patch_code = patch.structured.unwrap()["code"].clone();
        assert!(
            patch_code == "PATCH_CONFLICT" || patch_code == "INVALID_ARGUMENT",
            "unexpected patch code: {patch_code}"
        );

        let git = crate::tooling::git::GitQuery
            .execute(&context, json!({"action": "not-an-action"}))
            .await
            .unwrap();
        assert_eq!(git.structured.unwrap()["code"], "INVALID_ARGUMENT");

        let error = Shell
            .execute(&context, json!({}))
            .await
            .expect_err("missing command");
        let failure = failure_from_anyhow("shell", &error);
        assert_eq!(failure.code, ToolErrorCode::INVALID_ARGUMENT);

        let error = crate::tooling::process::ProcessTool
            .execute(
                &context,
                json!({"action": "status", "process_id": "proc-missing"}),
            )
            .await
            .expect("process tool returns a typed failure without a session supervisor");
        let failure = error.failure.expect("typed process failure");
        assert_eq!(failure.code, ToolErrorCode::PROCESS_FAILED);

        let remote = crate::tooling::remote::RemoteRead
            .execute(&context, json!({"path": "README.md"}))
            .await
            .expect_err("remote not configured");
        let failure = failure_from_anyhow("remote_read", &remote);
        assert_eq!(failure.code, ToolErrorCode::REMOTE_NOT_CONFIGURED);

        let fetch = FetchUrl
            .execute(&context, json!({"url": "http://127.0.0.1:1/secret"}))
            .await
            .unwrap();
        assert!(fetch.is_error);
        assert_eq!(fetch.structured.unwrap()["code"], "FETCH_BLOCKED");
    }

    #[test]
    fn registry_schemas_are_deterministic_and_well_formed() {
        let registry = ToolRegistry::default_tools();
        let first = serde_json::to_string(&registry.schemas()).unwrap();
        let second = serde_json::to_string(&registry.schemas()).unwrap();
        assert_eq!(first, second);
        let schemas = registry.schemas();
        assert!(schemas.len() >= 30);
        let mut names = std::collections::HashSet::new();
        for schema in &schemas {
            assert!(!schema.name.is_empty());
            assert!(!schema.description.is_empty());
            assert_eq!(schema.parameters["type"], "object", "{}", schema.name);
            assert!(
                names.insert(schema.name.clone()),
                "duplicate {}",
                schema.name
            );
        }
        for required in [
            "read_file",
            "write_file",
            "edit_file",
            "apply_patch",
            "git",
            "shell",
            "process",
            "wait_for",
            "lsp_query",
            "fetch_url",
            "remote_read",
            "remote_exec",
        ] {
            assert!(names.contains(required), "missing {required}");
        }
        assert!(registry.get("tool_help").is_none());
    }

    #[test]
    fn error_structured_enriches_every_legacy_code_shape() {
        for code in [
            "INVALID_ARGUMENT",
            "PATCH_CONFLICT",
            "HASH_MISMATCH",
            "PATH_ESCAPE",
            "FILE_TOO_LARGE",
            "PROCESS_EXITED",
            "WAIT_TIMEOUT",
            "LSP_UNAVAILABLE",
            "STALE_REF",
            "MCP_FAILED",
            "REMOTE_FAILED",
            "TOOL_OUTPUT_INVALID",
        ] {
            let output = ToolOutput::error_structured(
                "legacy failure",
                json!({"code": code, "path": "src/lib.rs", "exit_code": 2}),
            );
            assert!(output.content.starts_with(&format!("error[{code}]")));
            let structured = output.structured.unwrap();
            assert_eq!(structured["code"], code);
            assert_eq!(structured["tool"], serde_json::Value::Null);
            assert!(structured["retryable"].is_boolean());
            assert!(structured["hint"].as_str().is_some());
            assert_eq!(structured["path"], "src/lib.rs");
            assert_eq!(structured["exit_code"], 2);
        }
    }

    #[test]
    fn bare_error_outputs_normalize_to_safe_tool_specific_codes() {
        for (tool, expected) in [
            ("read_file", "READ_FAILED"),
            ("write_file", "WRITE_FAILED"),
            ("git", "GIT_FAILED"),
            ("shell", "COMMAND_FAILED"),
            ("process", "PROCESS_FAILED"),
            ("lsp_query", "LSP_ERROR"),
            ("browser", "BROWSER_ERROR"),
            ("computer", "COMPUTER_ERROR"),
            ("mcp", "MCP_FAILED"),
            ("fetch_url", "FETCH_FAILED"),
            ("read_tool_output", "TOOL_OUTPUT_FAILED"),
            ("remote_exec", "REMOTE_FAILED"),
            ("future_tool", "TOOL_FAILED"),
        ] {
            let mut output = ToolOutput::ok_structured(
                "failed body",
                json!({"detail": "safe detail", "command": "not allowed"}),
            );
            output.is_error = true;
            output.normalize_failure(tool);
            assert!(output.is_error);
            assert!(output.content.starts_with(&format!("error[{expected}]")));
            let structured = output.structured.unwrap();
            assert_eq!(structured["code"], expected);
            assert_eq!(structured["tool"], tool);
            assert_eq!(structured["retryable"], false);
            assert_eq!(structured["detail"], "safe detail");
            assert!(structured.get("command").is_none());
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn failed_shell_keeps_body_but_structured_failure_is_safe() {
        let (_dir, context) = ctx();
        let output = Shell
            .execute(
                &context,
                json!({"command": "echo visible-output && printf 'secret-token=abc123' >&2 && exit 3"}),
            )
            .await
            .unwrap();
        assert!(output.is_error);
        assert!(output.content.starts_with("error[COMMAND_FAILED]"));
        assert!(output.content.contains("visible-output"));
        let structured = output.structured.unwrap();
        assert_eq!(structured["code"], "COMMAND_FAILED");
        assert_eq!(structured["exit_code"], 3);
        assert_eq!(structured["retryable"], false);
        assert!(structured.get("command").is_none());
        assert!(structured.get("stdout").is_none());
        assert!(structured.get("stderr").is_none());
        let rendered = serde_json::to_string(&structured).unwrap();
        assert!(!rendered.contains("secret-token=abc123"));
    }

    #[tokio::test]
    async fn write_file_caps_one_call_and_append_builds_chunks() {
        let (dir, context) = ctx();
        let over = "x".repeat(MAX_WRITE_FILE_BYTES + 1);
        let rejected = WriteFile
            .execute(&context, json!({"path": "large.txt", "content": over}))
            .await
            .unwrap();
        assert!(rejected.is_error);
        let structured = rejected.structured.unwrap();
        assert_eq!(structured["code"], "INVALID_ARGUMENT");
        assert!(
            structured["hint"]
                .as_str()
                .unwrap_or_default()
                .contains("append")
        );

        let half = MAX_WRITE_FILE_BYTES / 2;
        let first = "a".repeat(half);
        let second = "b".repeat(half);
        let created = WriteFile
            .execute(&context, json!({"path": "chunked.txt", "content": first}))
            .await
            .unwrap();
        assert!(!created.is_error, "{}", created.content);
        let appended = WriteFile
            .execute(
                &context,
                json!({"path": "chunked.txt", "content": second, "append": true}),
            )
            .await
            .unwrap();
        assert!(!appended.is_error, "{}", appended.content);
        assert_eq!(appended.structured.unwrap()["appended"], true);
        let text = std::fs::read_to_string(dir.path().join("chunked.txt")).unwrap();
        assert_eq!(text.len(), half * 2);
        assert!(text.starts_with('a'));
        assert!(text.ends_with('b'));
    }

    #[test]
    fn truncation_respects_utf8_boundaries() {
        let mut content = "a".repeat(MAX_TOOL_OUTPUT - 1);
        content.push('é');
        let truncated = truncate(content);
        assert!(truncated.ends_with("… output truncated"));
        assert!(truncated.is_char_boundary(truncated.len()));
        assert!(!truncated.contains('é'));
    }

    #[cfg(target_os = "macos")]
    fn run_std_git(root: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
