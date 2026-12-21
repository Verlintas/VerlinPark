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

mod network_policy;
use network_policy::*;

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

impl ToolContext {
    /// Verifiers check a disposable, self-contained checkout. They cannot
    /// borrow project Git metadata, network access, or durable processes.
    pub(crate) fn restrict_for_verification(&mut self) {
        self.secret_roots.push(self.project_root.clone());
        self.project_root = self.root.clone();
        self.network_allowed = false;
        self.restrict_home = true;
        self.read_jail = true;
        self.git_branch = None;
        self.remote = None;
        self.process_supervisor = None;
        // Do not accept evidence from a run under a different execution policy.
        self.test_cache = None;
    }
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

fn sanitize_fetch_output_url(raw: &str) -> String {
    sanitize_evidence_url(raw)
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
                            "final_url": sanitize_fetch_output_url(&fetched.final_url),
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
                    "GET {} -> {} ({}){}{}",
                    sanitize_fetch_output_url(raw_url),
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
                        "final_url": sanitize_fetch_output_url(&fetched.final_url),
                        "redirects": fetched
                            .redirects
                            .iter()
                            .map(|url| sanitize_fetch_output_url(url))
                            .collect::<Vec<_>>(),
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
            if !allowed_toolchain_path(&candidate, &home) {
                continue;
            }
            let candidate = candidate.canonicalize().unwrap_or(candidate);
            if candidate.is_dir() && !allowed_paths.contains(&candidate) {
                allowed_paths.push(candidate);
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
mod test_suite;

#[cfg(test)]
mod verifier_context_tests {
    use super::*;

    #[test]
    fn verification_context_disables_external_and_durable_capabilities() {
        let mut context = ToolContext {
            root: PathBuf::from("/clone"),
            project_root: PathBuf::from("/source"),
            sandbox_root: PathBuf::from("/scratch"),
            secret_roots: Vec::new(),
            network_allowed: true,
            home: PathBuf::from("/home/user"),
            restrict_home: false,
            read_jail: false,
            git_branch: Some("worker".to_string()),
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        context.restrict_for_verification();
        assert_eq!(context.project_root, context.root);
        assert_eq!(context.secret_roots, vec![PathBuf::from("/source")]);
        assert!(!context.network_allowed);
        assert!(context.restrict_home && context.read_jail);
        assert!(context.git_branch.is_none());
        assert!(context.remote.is_none() && context.process_supervisor.is_none());
        assert!(context.test_cache.is_none());
    }
}

#[cfg(all(test, target_os = "macos"))]
mod verifier_sandbox_tests {
    use super::*;

    #[tokio::test]
    async fn verifier_shell_denies_source_home_network_and_host_writes() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().join("clone");
        let source = dir.path().join("source");
        let home = dir.path().join("home");
        for path in [&root, &source, &home] {
            std::fs::create_dir(path).unwrap();
            std::fs::write(path.join("visible"), "fixture").unwrap();
        }
        let mut context = ToolContext {
            root: root.clone(),
            project_root: source,
            home,
            sandbox_root: dir.path().join("scratch"),
            secret_roots: vec![],
            network_allowed: true,
            restrict_home: false,
            read_jail: false,
            git_branch: Some("worker".into()),
            remote: None,
            session_id: None,
            agent_id: None,
            task_id: None,
            process_supervisor: None,
            test_cache: None,
        };
        context.restrict_for_verification();
        assert_eq!(context.project_root, root);
        assert!(!context.network_allowed && context.restrict_home && context.read_jail);
        assert!(context.git_branch.is_none() && context.process_supervisor.is_none());
        let allowed = Shell
            .execute(
                &context,
                json!({"command":
                    "cat visible; cat /etc/hosts >/dev/null; echo ok >$VERLINPARK_SCRATCH/probe"
                }),
            )
            .await
            .unwrap();
        assert!(!allowed.is_error, "{}", allowed.content);
        for command in [
            "cat ../source/visible",
            "cat ../home/visible",
            "echo bad >../escaped",
            "curl --noproxy '*' -sS --max-time 1 http://127.0.0.1:9",
        ] {
            let denied = Shell
                .execute(&context, json!({"command": command}))
                .await
                .unwrap();
            assert!(denied.is_error, "{command}: {}", denied.content);
        }
        let denied = Shell
            .execute(&context, json!({"command": "sleep 10", "background": true}))
            .await
            .unwrap();
        assert!(denied.is_error);
        assert!(!dir.path().join("escaped").exists());
    }
}
