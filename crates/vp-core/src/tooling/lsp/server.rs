//! Optional Language Server Protocol intelligence.
//!
//! Lexical tools work without extra dependencies. This module adds a real LSP
//! client for projects that already have a language server installed. Servers
//! are spawned under the same shell sandbox as other tools, are cached per
//! worktree/language, and are shut down after an idle period or when the
//! worktree is removed.
//!
//! The client is deliberately not an IDE runtime: it exposes bounded symbol,
//! definition, reference, hover, and diagnostic queries. It never installs a
//! server and never claims compiler accuracy when a server is unavailable.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdin;
use tokio::sync::{Mutex as AsyncMutex, Notify, oneshot};
use tokio::time::timeout;

use crate::tooling::code_intel::{
    Backend, BackendAttempt, CodeDiagnostic, CodeLocation, CodeRange, CodeSymbol,
    LSP_CONFIDENCE_DEFINITION, LSP_CONFIDENCE_DIAGNOSTIC, LSP_CONFIDENCE_REFERENCE,
    LSP_CONFIDENCE_SYMBOL, Status, backend_sentence, kind_group, prepare_diagnostics,
    prepare_locations, prepare_symbols, render_diagnostics, render_locations, render_symbols,
    score_name_match,
};
use crate::tools::{
    AgentTool, ToolContext, ToolOutput, safe_existing_path, sandboxed_command, truncate,
};

const LSP_REQUEST_TIMEOUT_SECS: u64 = 30;
const LSP_START_TIMEOUT_SECS: u64 = 60;
const LSP_DIAGNOSTIC_REQUEST_SECS: u64 = 12;
const LSP_DIAGNOSTIC_WAIT_MS: u64 = 4_000;
const LSP_DIAGNOSTIC_TOTAL_SECS: u64 = 20;
const LSP_IDLE_SECS: u64 = 900;
const MAX_LSP_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_LSP_DOCUMENT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_HOVER_CHARS: usize = 12_000;
const MAX_SYMBOLS: usize = 500;
const MAX_LOCATIONS: usize = 500;
const MAX_DOCUMENT_SYMBOL_FILES: usize = 24;
const MAX_LANGUAGES_PER_QUERY: usize = 3;
pub(crate) const MAX_DIAGNOSTIC_FILES: usize = 24;
const MAX_CACHED_DIAGNOSTIC_URIS: usize = 256;
const MAX_CACHED_DIAGNOSTICS_PER_URI: usize = 500;
const MAX_STATUS_LANGUAGES: usize = 16;
const RESTART_ATTEMPTS: usize = 1;

pub struct LspQuery;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LspLanguage {
    pub id: &'static str,
    pub display: &'static str,
    extensions: &'static [&'static str],
    candidates: &'static [(&'static str, &'static [&'static str])],
    pub install_hint: &'static str,
}

static LANGUAGES: &[LspLanguage] = &[
    LspLanguage {
        id: "rust",
        display: "Rust",
        extensions: &["rs"],
        candidates: &[("rust-analyzer", &[])],
        install_hint: "Install rust-analyzer (usually `rustup component add rust-analyzer`)",
    },
    LspLanguage {
        id: "typescript",
        display: "TypeScript",
        extensions: &["ts", "tsx", "mts", "cts"],
        candidates: &[("typescript-language-server", &["--stdio"])],
        install_hint: "Install typescript-language-server (`npm install -g typescript-language-server typescript`)",
    },
    LspLanguage {
        id: "javascript",
        display: "JavaScript",
        extensions: &["js", "jsx", "mjs", "cjs"],
        candidates: &[("typescript-language-server", &["--stdio"])],
        install_hint: "Install typescript-language-server (`npm install -g typescript-language-server typescript`)",
    },
    LspLanguage {
        id: "python",
        display: "Python",
        extensions: &["py", "pyi"],
        candidates: &[("pyright-langserver", &["--stdio"]), ("pylsp", &[])],
        install_hint: "Install pyright (`npm install -g pyright`) or python-lsp-server (`pip install python-lsp-server`)",
    },
    LspLanguage {
        id: "go",
        display: "Go",
        extensions: &["go"],
        candidates: &[("gopls", &[])],
        install_hint: "Install gopls (`go install golang.org/x/tools/gopls@latest`)",
    },
    LspLanguage {
        id: "swift",
        display: "Swift",
        extensions: &["swift"],
        candidates: &[("sourcekit-lsp", &[])],
        install_hint: "Install sourcekit-lsp with the Swift toolchain",
    },
    LspLanguage {
        id: "c",
        display: "C",
        extensions: &["c", "h"],
        candidates: &[("clangd", &[])],
        install_hint: "Install clangd (LLVM or `brew install llvm`)",
    },
    LspLanguage {
        id: "cpp",
        display: "C++",
        extensions: &["cc", "cpp", "cxx", "hpp", "hh"],
        candidates: &[("clangd", &[])],
        install_hint: "Install clangd (LLVM or `brew install llvm`)",
    },
    LspLanguage {
        id: "java",
        display: "Java",
        extensions: &["java"],
        candidates: &[("jdtls", &[])],
        install_hint: "Install Eclipse JDT Language Server (`jdtls`)",
    },
    LspLanguage {
        id: "kotlin",
        display: "Kotlin",
        extensions: &["kt", "kts"],
        candidates: &[("kotlin-language-server", &[])],
        install_hint: "Install kotlin-language-server",
    },
];

pub(crate) fn all_languages() -> &'static [LspLanguage] {
    LANGUAGES
}

pub(crate) fn language_for_path(path: &Path) -> Option<LspLanguage> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    LANGUAGES
        .iter()
        .copied()
        .find(|language| language.extensions.contains(&extension.as_str()))
}

pub(crate) fn language_by_name(name: &str) -> Option<LspLanguage> {
    let name = name.trim();
    LANGUAGES.iter().copied().find(|language| {
        language.id.eq_ignore_ascii_case(name) || language.display.eq_ignore_ascii_case(name)
    })
}

/// Choose the languages present in a file set, ordered by file count and then
/// language id. The cap prevents a polyglot repository from spawning every
/// server at once.
pub(crate) fn languages_for_files(files: &[PathBuf], limit: usize) -> Vec<LspLanguage> {
    let mut counts: HashMap<&'static str, (LspLanguage, usize)> = HashMap::new();
    for file in files {
        if let Some(language) = language_for_path(file) {
            counts
                .entry(language.id)
                .and_modify(|(_, count)| *count += 1)
                .or_insert((language, 1));
        }
    }
    let mut languages = counts.into_values().collect::<Vec<_>>();
    languages.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.id.cmp(right.0.id)));
    languages
        .into_iter()
        .take(limit.clamp(1, MAX_LANGUAGES_PER_QUERY))
        .map(|(language, _)| language)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ServerKey {
    root: PathBuf,
    language: String,
}

#[derive(Debug, Clone)]
struct ConnectFailure {
    failures: u32,
    retry_at: Instant,
    message: String,
}

static LSP_CONNECT_FAILURES: OnceLock<Mutex<HashMap<ServerKey, ConnectFailure>>> = OnceLock::new();

fn connect_failures() -> &'static Mutex<HashMap<ServerKey, ConnectFailure>> {
    LSP_CONNECT_FAILURES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn failure_backoff(failures: u32) -> Duration {
    let exponent = failures.saturating_sub(1).min(5);
    Duration::from_secs(5u64.saturating_mul(1u64 << exponent).min(60))
}

fn clear_connect_failure(key: &ServerKey) {
    if let Ok(mut failures) = connect_failures().lock() {
        failures.remove(key);
    }
}

fn cooldown_for(key: &ServerKey) -> Option<(u64, String)> {
    let now = Instant::now();
    let mut failures = connect_failures().lock().ok()?;
    if let Some(failure) = failures.get(key) {
        if failure.retry_at > now {
            return Some((
                failure.retry_at.duration_since(now).as_secs().max(1),
                failure.message.clone(),
            ));
        }
        failures.remove(key);
    }
    None
}

fn record_connect_failure(key: &ServerKey, message: &str) {
    if let Ok(mut failures) = connect_failures().lock() {
        let failures_count = failures
            .get(key)
            .map(|failure| failure.failures)
            .unwrap_or(0)
            + 1;
        failures.insert(
            key.clone(),
            ConnectFailure {
                failures: failures_count,
                retry_at: Instant::now() + failure_backoff(failures_count),
                message: message.chars().take(500).collect(),
            },
        );
    }
}

type PendingMap = Arc<Mutex<HashMap<i64, oneshot::Sender<Result<Value, LspError>>>>>;
type DiagnosticsMap = Arc<Mutex<HashMap<String, PublishedDiagnostic>>>;
type PullCache = Arc<Mutex<HashMap<String, PulledDiagnostic>>>;

#[derive(Debug, Clone)]
struct PublishedDiagnostic {
    params: Value,
    version: Option<i64>,
    received: Instant,
}

#[derive(Debug, Clone)]
struct PulledDiagnostic {
    value: Value,
    received: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LspServerInfo {
    pub name: String,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PositionEncoding {
    #[default]
    Utf16,
    Utf8,
    Utf32,
}

impl PositionEncoding {
    fn from_capabilities(capabilities: &Value) -> Self {
        match capabilities
            .get("positionEncoding")
            .and_then(Value::as_str)
            .unwrap_or("utf-16")
            .to_ascii_lowercase()
            .as_str()
        {
            "utf-8" => Self::Utf8,
            "utf-32" => Self::Utf32,
            _ => Self::Utf16,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Utf16 => "utf-16",
            Self::Utf8 => "utf-8",
            Self::Utf32 => "utf-32",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LspCapabilities {
    pub definition: bool,
    pub references: bool,
    pub hover: bool,
    pub document_symbols: bool,
    pub workspace_symbols: bool,
    pub pull_diagnostics: bool,
    /// The protocol has no server capability for push diagnostics. Opening a
    /// document may still produce `textDocument/publishDiagnostics`; this flag
    /// records that the client accepts them.
    pub publish_diagnostics: bool,
    pub position_encoding: PositionEncoding,
}

impl LspCapabilities {
    fn from_initialize(result: &Value) -> Self {
        let capabilities = result.get("capabilities").unwrap_or(&Value::Null);
        Self {
            definition: provider_enabled(capabilities.get("definitionProvider")),
            references: provider_enabled(capabilities.get("referencesProvider")),
            hover: provider_enabled(capabilities.get("hoverProvider")),
            document_symbols: provider_enabled(capabilities.get("documentSymbolProvider")),
            workspace_symbols: provider_enabled(capabilities.get("workspaceSymbolProvider")),
            pull_diagnostics: provider_enabled(capabilities.get("diagnosticProvider")),
            publish_diagnostics: true,
            position_encoding: PositionEncoding::from_capabilities(capabilities),
        }
    }

    pub(crate) fn supports(&self, method: &str) -> bool {
        match method {
            "textDocument/definition" => self.definition,
            "textDocument/references" => self.references,
            "textDocument/hover" => self.hover,
            "textDocument/documentSymbol" => self.document_symbols,
            "workspace/symbol" => self.workspace_symbols,
            "textDocument/diagnostic" => self.pull_diagnostics,
            "textDocument/publishDiagnostics" => self.publish_diagnostics,
            _ => false,
        }
    }

    pub(crate) fn names(&self) -> Vec<&'static str> {
        let mut names = Vec::new();
        if self.definition {
            names.push("definition");
        }
        if self.references {
            names.push("references");
        }
        if self.hover {
            names.push("hover");
        }
        if self.document_symbols {
            names.push("document_symbols");
        }
        if self.workspace_symbols {
            names.push("workspace_symbols");
        }
        if self.pull_diagnostics {
            names.push("pull_diagnostics");
        }
        if self.publish_diagnostics {
            names.push("publish_diagnostics");
        }
        names
    }

    pub(crate) fn summary(&self) -> Value {
        json!({
            "definition": self.definition,
            "references": self.references,
            "hover": self.hover,
            "document_symbols": self.document_symbols,
            "workspace_symbols": self.workspace_symbols,
            "pull_diagnostics": self.pull_diagnostics,
            "publish_diagnostics": self.publish_diagnostics,
            "position_encoding": self.position_encoding.as_str(),
        })
    }
}

fn provider_enabled(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)) | Some(Value::Object(_)))
}

struct LspServer {
    key: ServerKey,
    language: LspLanguage,
    program: String,
    args: Vec<String>,
    pid: Option<u32>,
    stdin: Arc<AsyncMutex<ChildStdin>>,
    pending: PendingMap,
    next_id: AtomicI64,
    diagnostics: DiagnosticsMap,
    diagnostics_notify: Arc<Notify>,
    pull_cache: PullCache,
    open_docs: Arc<Mutex<HashMap<String, i64>>>,
    alive: Arc<AtomicBool>,
    capabilities: LspCapabilities,
    server_info: Option<LspServerInfo>,
    last_used: Mutex<Instant>,
}

type SharedServer = Arc<LspServer>;

static LSP_SERVERS: OnceLock<Mutex<HashMap<ServerKey, SharedServer>>> = OnceLock::new();

fn registry() -> &'static Mutex<HashMap<ServerKey, SharedServer>> {
    LSP_SERVERS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone)]
pub(crate) struct LspConnection {
    server: SharedServer,
}

impl LspConnection {
    #[cfg(test)]
    pub(crate) fn capabilities(&self) -> LspCapabilities {
        self.server.capabilities.clone()
    }

    pub(crate) fn info(&self) -> LspConnectionInfo {
        LspConnectionInfo {
            language: self.server.language.id.to_string(),
            display_language: self.server.language.display.to_string(),
            server: self
                .server
                .server_info
                .as_ref()
                .map(|info| info.name.clone()),
            server_version: self
                .server
                .server_info
                .as_ref()
                .and_then(|info| info.version.clone()),
            capabilities: self.server.capabilities.clone(),
        }
    }

    pub(crate) fn root(&self) -> PathBuf {
        self.server.key.root.clone()
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn is_alive(&self) -> bool {
        self.server.alive.load(Ordering::SeqCst)
    }

    pub(crate) async fn open_document(&self, path: &Path) -> Result<OpenDocument, LspError> {
        self.server.open_or_update_versioned(path).await
    }

    #[cfg(test)]
    pub(crate) async fn open_or_update(&self, path: &Path) -> Result<String, LspError> {
        Ok(self.server.open_or_update_versioned(path).await?.uri)
    }

    pub(crate) async fn request(&self, method: &str, params: Value) -> Result<Value, LspError> {
        self.server.request(method, params).await
    }

    pub(crate) async fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        wait: Duration,
    ) -> Result<Value, LspError> {
        self.server.request_with_timeout(method, params, wait).await
    }

    #[cfg(test)]
    pub(crate) async fn hover(
        &self,
        path: &Path,
        line: u64,
        column: u64,
    ) -> Result<Value, LspError> {
        let (line, character) = position_for(
            path,
            line,
            column,
            self.server.capabilities.position_encoding,
        )
        .map_err(|error| LspError::Message(error.to_string()))?;
        let uri = self.open_document(path).await?.uri;
        self.request(
            "textDocument/hover",
            json!({
                "textDocument": {"uri": uri},
                "position": {"line": line, "character": character},
            }),
        )
        .await
    }

    fn published_diagnostic(&self, uri: &str) -> Option<PublishedDiagnostic> {
        self.server.published_diagnostic(uri)
    }

    async fn wait_for_publish(
        &self,
        documents: &[OpenDocument],
        wait: Duration,
    ) -> Vec<(OpenDocument, Value)> {
        self.server.wait_for_publish(documents, wait).await
    }

    fn store_pull(&self, uri: &str, value: Value) {
        self.server.store_pull(uri, value);
    }
}

#[derive(Debug, Clone)]
pub(crate) struct LspConnectionInfo {
    pub language: String,
    pub display_language: String,
    pub server: Option<String>,
    pub server_version: Option<String>,
    pub capabilities: LspCapabilities,
}

#[derive(Debug, Clone)]
pub(crate) struct OpenDocument {
    pub uri: String,
    pub version: i64,
}

/// Typed low-level failures. Keeping the JSON-RPC code lets callers distinguish
/// "method not supported" from a transport crash without parsing strings.
#[derive(Debug, Clone, Error)]
pub(crate) enum LspError {
    #[error("language server is not running")]
    NotRunning,
    #[error("language server transport error: {0}")]
    Transport(String),
    #[error("language server did not respond to {method} within {secs}s")]
    Timeout { method: String, secs: u64 },
    #[error("language server exited during {method}")]
    Closed { method: String },
    #[error("language server error {code}: {message}")]
    Rpc {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    #[error("language server request {method} was preempted")]
    Preempted { method: String },
    #[error("language server protocol error: {0}")]
    Protocol(String),
    #[error("{0}")]
    Message(String),
}

impl LspError {
    pub(crate) fn is_transport(&self) -> bool {
        matches!(
            self,
            Self::NotRunning | Self::Transport(_) | Self::Closed { .. }
        )
    }

    pub(crate) fn is_method_not_found(&self) -> bool {
        matches!(self, Self::Rpc { code: -32601, .. })
    }

    pub(crate) fn is_preempted(&self) -> bool {
        matches!(self, Self::Preempted { .. })
    }

    pub(crate) fn status(&self) -> Status {
        match self {
            Self::Timeout { .. } => Status::Timeout,
            Self::Preempted { .. } => Status::Unavailable,
            Self::NotRunning | Self::Transport(_) | Self::Closed { .. } => Status::Crashed,
            Self::Rpc { code: -32601, .. } => Status::Unsupported,
            _ => Status::Unavailable,
        }
    }

    pub(crate) fn reason(&self) -> &'static str {
        match self {
            Self::Timeout { .. } => "lsp_timeout",
            Self::Preempted { .. } => "preempted",
            Self::NotRunning | Self::Transport(_) | Self::Closed { .. } => "lsp_crashed",
            Self::Rpc { code: -32601, .. } => "lsp_unsupported_method",
            Self::Rpc { .. } => "lsp_error",
            _ => "lsp_error",
        }
    }

    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Timeout { .. } => "LSP_TIMEOUT",
            Self::Preempted { .. } => "LSP_PREEMPTED",
            Self::NotRunning | Self::Transport(_) | Self::Closed { .. } => "LSP_CRASHED",
            Self::Rpc { code: -32601, .. } => "LSP_METHOD_UNAVAILABLE",
            Self::Rpc { .. } => "LSP_ERROR",
            _ => "LSP_ERROR",
        }
    }
}

impl From<std::io::Error> for LspError {
    fn from(error: std::io::Error) -> Self {
        Self::Transport(error.to_string())
    }
}

impl From<serde_json::Error> for LspError {
    fn from(error: serde_json::Error) -> Self {
        Self::Protocol(error.to_string())
    }
}

#[derive(Debug, Clone, Error)]
pub(crate) enum LspConnectError {
    #[error("no {display} language server found on PATH; searched {searched}; {hint}")]
    NotInstalled {
        language: String,
        display: String,
        searched: String,
        hint: String,
    },
    #[error("language server {program} for {display} failed to start: {message}")]
    StartFailed {
        language: String,
        display: String,
        program: String,
        message: String,
    },
    #[error(
        "language server for {display} is cooling down after {message}; retry in {retry_after_secs}s"
    )]
    Cooldown {
        language: String,
        display: String,
        retry_after_secs: u64,
        message: String,
    },
}

impl LspConnectError {
    #[cfg(test)]
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::NotInstalled { .. } | Self::Cooldown { .. } => "LSP_UNAVAILABLE",
            Self::StartFailed { .. } => "LSP_START_FAILED",
        }
    }

    #[cfg(test)]
    pub(crate) fn install_hint(&self) -> Option<String> {
        match self {
            Self::NotInstalled { hint, .. } => Some(hint.clone()),
            Self::StartFailed { .. } | Self::Cooldown { .. } => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn searched(&self) -> Vec<String> {
        match self {
            Self::NotInstalled { searched, .. } => searched
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect(),
            Self::StartFailed { program, .. } => vec![program.clone()],
            Self::Cooldown { .. } => Vec::new(),
        }
    }
}

/// Stop all language servers for a worktree. Called when the worktree is
/// removed; idle servers are also reaped on each LSP request.
pub(crate) fn stop_lsp_servers(root: &Path) {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let Ok(mut servers) = registry().lock() else {
        return;
    };
    let keys = servers
        .iter()
        .filter(|(key, _)| key.root == root)
        .map(|(key, _)| key.clone())
        .collect::<Vec<_>>();
    for key in keys {
        if let Some(server) = servers.remove(&key) {
            kill_server(&server);
        }
    }
    drop(servers);
    if let Ok(mut failures) = connect_failures().lock() {
        failures.retain(|key, _| key.root != root);
    }
}

fn kill_server(server: &LspServer) {
    server.alive.store(false, Ordering::SeqCst);
    if let Some(pid) = server.pid
        && let Ok(pid) = i32::try_from(pid)
    {
        #[cfg(unix)]
        unsafe {
            libc::kill(-pid, libc::SIGTERM);
        }
    }
    if let Ok(mut pending) = server.pending.lock() {
        for (_, sender) in pending.drain() {
            let _ = sender.send(Err(LspError::Closed {
                method: "shutdown".to_string(),
            }));
        }
    }
    server.diagnostics_notify.notify_waiters();
}

fn reap_idle_servers() {
    let Ok(mut servers) = registry().lock() else {
        return;
    };
    let now = Instant::now();
    let stale = servers
        .iter()
        .filter_map(|(key, server)| {
            let idle = server
                .last_used
                .lock()
                .map(|last| now.duration_since(*last) > Duration::from_secs(LSP_IDLE_SECS))
                .unwrap_or(false);
            idle.then_some(key.clone())
        })
        .collect::<Vec<_>>();
    for key in stale {
        if let Some(server) = servers.remove(&key) {
            kill_server(&server);
        }
    }
}

async fn start_server(
    context: &ToolContext,
    key: &ServerKey,
    language: LspLanguage,
    program: &str,
    args: &[String],
) -> Result<SharedServer> {
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    start_server_with(context, key, language, program, &args).await
}

async fn get_server(
    context: &ToolContext,
    language: LspLanguage,
) -> Result<SharedServer, LspConnectError> {
    reap_idle_servers();
    let root = context
        .root
        .canonicalize()
        .map_err(|error| LspConnectError::StartFailed {
            language: language.id.to_string(),
            display: language.display.to_string(),
            program: "<workspace>".to_string(),
            message: error.to_string(),
        })?;
    let key = ServerKey {
        root: root.clone(),
        language: language.id.to_string(),
    };
    if let Some((retry_after_secs, message)) = cooldown_for(&key) {
        return Err(LspConnectError::Cooldown {
            language: language.id.to_string(),
            display: language.display.to_string(),
            retry_after_secs,
            message,
        });
    }
    let mut previous = None;
    if let Some(server) = registry()
        .lock()
        .ok()
        .and_then(|servers| servers.get(&key).cloned())
    {
        if server.alive.load(Ordering::SeqCst) {
            if let Ok(mut last) = server.last_used.lock() {
                *last = Instant::now();
            }
            return Ok(server);
        }
        previous = Some((server.program.clone(), server.args.clone()));
        if let Ok(mut servers) = registry().lock() {
            servers.remove(&key);
        }
        kill_server(&server);
    }
    let discovered = discover_server(language).map(|(program, args)| {
        (
            program,
            args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>(),
        )
    });
    let (program, args) = discovered
        .or(previous)
        .ok_or_else(|| LspConnectError::NotInstalled {
            language: language.id.to_string(),
            display: language.display.to_string(),
            searched: language
                .candidates
                .iter()
                .map(|(program, _)| *program)
                .collect::<Vec<_>>()
                .join(", "),
            hint: language.install_hint.to_string(),
        })?;
    let server = match start_server(context, &key, language, &program, &args).await {
        Ok(server) => server,
        Err(error) => {
            let message = error.to_string();
            record_connect_failure(&key, &message);
            return Err(LspConnectError::StartFailed {
                language: language.id.to_string(),
                display: language.display.to_string(),
                program,
                message,
            });
        }
    };
    clear_connect_failure(&key);
    if let Ok(mut servers) = registry().lock() {
        servers.insert(key, server.clone());
    }
    Ok(server)
}

async fn restart_language(
    context: &ToolContext,
    language: LspLanguage,
) -> Result<LspConnection, LspConnectError> {
    let root = context
        .root
        .canonicalize()
        .map_err(|error| LspConnectError::StartFailed {
            language: language.id.to_string(),
            display: language.display.to_string(),
            program: "<workspace>".to_string(),
            message: error.to_string(),
        })?;
    let key = ServerKey {
        root,
        language: language.id.to_string(),
    };
    let previous = registry()
        .lock()
        .ok()
        .and_then(|mut servers| servers.remove(&key))
        .map(|server| {
            let previous = (server.program.clone(), server.args.clone());
            kill_server(&server);
            previous
        });
    let discovered = discover_server(language).map(|(program, args)| {
        (
            program,
            args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>(),
        )
    });
    let (program, args) = discovered
        .or(previous)
        .ok_or_else(|| LspConnectError::NotInstalled {
            language: language.id.to_string(),
            display: language.display.to_string(),
            searched: language
                .candidates
                .iter()
                .map(|(program, _)| *program)
                .collect::<Vec<_>>()
                .join(", "),
            hint: language.install_hint.to_string(),
        })?;
    let server = start_server(context, &key, language, &program, &args)
        .await
        .map_err(|error| LspConnectError::StartFailed {
            language: language.id.to_string(),
            display: language.display.to_string(),
            program: program.clone(),
            message: error.to_string(),
        })?;
    clear_connect_failure(&key);
    if let Ok(mut servers) = registry().lock() {
        servers.insert(key, server.clone());
    }
    Ok(LspConnection { server })
}

pub(crate) async fn connect(
    context: &ToolContext,
    language: LspLanguage,
) -> Result<LspConnection, LspConnectError> {
    get_server(context, language)
        .await
        .map(|server| LspConnection { server })
}

pub(crate) fn running_connection(
    context: &ToolContext,
    language: LspLanguage,
) -> Option<LspConnection> {
    let root = context.root.canonicalize().ok()?;
    let key = ServerKey {
        root,
        language: language.id.to_string(),
    };
    let server = registry().lock().ok()?.get(&key).cloned()?;
    if !server.alive.load(Ordering::SeqCst) {
        return None;
    }
    if let Ok(mut last) = server.last_used.lock() {
        *last = Instant::now();
    }
    Some(LspConnection { server })
}

#[allow(dead_code)]
fn disconnect(context: &ToolContext, language: LspLanguage) {
    let Ok(root) = context.root.canonicalize() else {
        return;
    };
    let key = ServerKey {
        root,
        language: language.id.to_string(),
    };
    if let Ok(mut servers) = registry().lock()
        && let Some(server) = servers.remove(&key)
    {
        kill_server(&server);
    }
}

async fn start_server_with(
    context: &ToolContext,
    key: &ServerKey,
    language: LspLanguage,
    program: &str,
    args: &[&str],
) -> Result<SharedServer> {
    let mut command = sandboxed_command(context).await?;
    command
        .arg(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .with_context(|| format!("spawning language server {program}"))?;
    let pid = child.id();
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("language server stdin is unavailable"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("language server stdout is unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow!("language server stderr is unavailable"))?;
    let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
    let stdin = Arc::new(AsyncMutex::new(stdin));
    let diagnostics = Arc::new(Mutex::new(HashMap::new()));
    let diagnostics_notify = Arc::new(Notify::new());
    let pull_cache = Arc::new(Mutex::new(HashMap::new()));
    let open_docs = Arc::new(Mutex::new(HashMap::new()));
    let alive = Arc::new(AtomicBool::new(true));
    let root_uri = file_uri(&key.root)?;
    let root_name = key
        .root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("workspace")
        .to_string();
    let reader_pending = pending.clone();
    let reader_diagnostics = diagnostics.clone();
    let reader_notify = diagnostics_notify.clone();
    let reader_alive = alive.clone();
    let reader_stdin = stdin.clone();
    let reader_root_uri = root_uri.clone();
    tokio::spawn(reader_loop(
        stdout,
        reader_stdin,
        reader_pending,
        reader_diagnostics,
        reader_notify,
        reader_alive,
        reader_root_uri,
        root_name,
    ));
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if line.len() > 4_000 {
                        line.truncate(4_000);
                    }
                }
            }
        }
    });
    let mut server = LspServer {
        key: key.clone(),
        language,
        program: program.to_string(),
        args: args.iter().map(|arg| arg.to_string()).collect(),
        pid,
        stdin,
        pending,
        next_id: AtomicI64::new(1),
        diagnostics,
        diagnostics_notify,
        pull_cache,
        open_docs,
        alive,
        capabilities: LspCapabilities::default(),
        server_info: None,
        last_used: Mutex::new(Instant::now()),
    };
    let init_params = json!({
        "processId": null,
        "clientInfo": {"name": "VerlinPark", "version": "0.1"},
        "rootUri": root_uri,
        "capabilities": {
            "workspace": {
                "workspaceFolders": true,
                "configuration": true,
                "workspaceEdit": {"documentChanges": true},
                "symbol": {"symbolKind": {"valueSet": [1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26]}}
            },
            "textDocument": {
                "synchronization": {"dynamicRegistration": false, "didSave": true},
                "definition": {"linkSupport": true},
                "references": {},
                "hover": {"contentFormat": ["markdown", "plaintext"]},
                "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                "publishDiagnostics": {"relatedInformation": true, "versionSupport": true},
                "diagnostic": {"dynamicRegistration": false}
            },
            "window": {"workDoneProgress": true}
        },
        "workspaceFolders": [{"uri": root_uri, "name": key.root.file_name().and_then(|name| name.to_str()).unwrap_or("workspace")}],
        "initializationOptions": {}
    });
    let initialized = server
        .request_with_timeout(
            "initialize",
            init_params,
            Duration::from_secs(LSP_START_TIMEOUT_SECS),
        )
        .await;
    let initialized = match initialized {
        Ok(value) => value,
        Err(error) => {
            kill_server(&server);
            return Err(anyhow!("language server initialize failed: {error}"));
        }
    };
    server.capabilities = LspCapabilities::from_initialize(&initialized);
    server.server_info = initialized.get("serverInfo").and_then(|info| {
        info.get("name")
            .and_then(Value::as_str)
            .map(|name| LspServerInfo {
                name: name.to_string(),
                version: info
                    .get("version")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            })
    });
    if let Err(error) = server.notify("initialized", json!({})).await {
        kill_server(&server);
        return Err(anyhow!("sending initialized notification: {error}"));
    }
    Ok(Arc::new(server))
}

fn discover_server(language: LspLanguage) -> Option<(String, &'static [&'static str])> {
    for (program, args) in language.candidates {
        if find_on_path(program).is_some() {
            return Some(((*program).to_string(), *args));
        }
    }
    None
}

fn find_on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(program);
        if candidate.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if candidate
                    .metadata()
                    .ok()
                    .is_some_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
                {
                    return Some(candidate);
                }
            }
            #[cfg(not(unix))]
            {
                return Some(candidate);
            }
        }
    }
    None
}

impl LspServer {
    async fn request(&self, method: &str, params: Value) -> Result<Value, LspError> {
        self.request_with_timeout(
            method,
            params,
            Duration::from_secs(LSP_REQUEST_TIMEOUT_SECS),
        )
        .await
    }

    async fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        wait: Duration,
    ) -> Result<Value, LspError> {
        if !self.alive.load(Ordering::SeqCst) {
            return Err(LspError::NotRunning);
        }
        let token = crate::preemption::current_token();
        if let Some(token) = &token
            && token.is_preempted()
        {
            return Err(LspError::Preempted {
                method: method.to_string(),
            });
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = oneshot::channel();
        if let Ok(mut pending) = self.pending.lock() {
            pending.insert(id, sender);
        }
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(error) = write_message(&self.stdin, &message).await {
            if let Ok(mut pending) = self.pending.lock() {
                pending.remove(&id);
            }
            return Err(error);
        }
        let response = match &token {
            Some(token) => {
                tokio::select! {
                    _ = token.cancelled() => None,
                    response = timeout(wait, receiver) => Some(response),
                }
            }
            None => Some(timeout(wait, receiver).await),
        };
        let Some(response) = response else {
            if let Ok(mut pending) = self.pending.lock() {
                pending.remove(&id);
            }
            // Best-effort protocol cancellation. The request is never replayed.
            let _ = self.notify("$/cancelRequest", json!({"id": id})).await;
            return Err(LspError::Preempted {
                method: method.to_string(),
            });
        };
        match response {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(error))) => Err(error),
            Ok(Err(_)) => Err(LspError::Closed {
                method: method.to_string(),
            }),
            Err(_) => {
                if let Ok(mut pending) = self.pending.lock() {
                    pending.remove(&id);
                }
                // Best-effort cancellation so a slow server stops work it can
                // no longer deliver a useful answer for. The request is still
                // reported as timed out and is never replayed.
                let _ = self.notify("$/cancelRequest", json!({"id": id})).await;
                Err(LspError::Timeout {
                    method: method.to_string(),
                    secs: wait.as_secs(),
                })
            }
        }
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), LspError> {
        let message = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        write_message(&self.stdin, &message).await
    }

    async fn open_or_update_versioned(&self, path: &Path) -> Result<OpenDocument, LspError> {
        let canonical = resolve_within_root(&self.key.root, path).ok_or_else(|| {
            LspError::Message("LSP document path escapes the workspace root".to_string())
        })?;
        let metadata = tokio::fs::metadata(&canonical).await.map_err(|error| {
            LspError::Message(format!("reading {} for LSP: {error}", canonical.display()))
        })?;
        if metadata.len() > MAX_LSP_DOCUMENT_BYTES {
            return Err(LspError::Message(format!(
                "{} is larger than the {} MiB LSP document cap",
                canonical.display(),
                MAX_LSP_DOCUMENT_BYTES / 1024 / 1024
            )));
        }
        let uri = file_uri(&canonical)?;
        let text = tokio::fs::read_to_string(&canonical)
            .await
            .with_context(|| format!("reading {} for LSP", canonical.display()))
            .map_err(|error| LspError::Message(error.to_string()))?;
        let (was_open, version) = {
            let mut docs = self
                .open_docs
                .lock()
                .map_err(|_| LspError::Message("LSP document map lock poisoned".to_string()))?;
            let was_open = docs.contains_key(&uri);
            let version = docs.get(&uri).copied().unwrap_or(0) + 1;
            docs.insert(uri.clone(), version);
            (was_open, version)
        };
        if was_open {
            self.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": {"uri": uri, "version": version},
                    "contentChanges": [{"text": text}],
                }),
            )
            .await?;
        } else {
            self.notify(
                "textDocument/didOpen",
                json!({
                    "textDocument": {
                        "uri": uri,
                        "languageId": self.key.language,
                        "version": version,
                        "text": text,
                    }
                }),
            )
            .await?;
        }
        Ok(OpenDocument { uri, version })
    }

    fn published_diagnostic(&self, uri: &str) -> Option<PublishedDiagnostic> {
        self.diagnostics
            .lock()
            .ok()
            .and_then(|diagnostics| diagnostics.get(uri).cloned())
            .filter(|diagnostic| diagnostic.received.elapsed() < Duration::from_secs(LSP_IDLE_SECS))
    }

    async fn wait_for_publish(
        &self,
        documents: &[OpenDocument],
        wait: Duration,
    ) -> Vec<(OpenDocument, Value)> {
        let deadline = Instant::now() + wait;
        loop {
            let found = documents
                .iter()
                .filter_map(|document| {
                    let diagnostic = self.published_diagnostic(&document.uri)?;
                    let fresh = match diagnostic.version {
                        Some(version) => version >= document.version,
                        None => diagnostic.received.elapsed() < Duration::from_secs(30),
                    };
                    fresh.then_some((document.clone(), diagnostic.params))
                })
                .collect::<Vec<_>>();
            if found.len() == documents.len() || Instant::now() >= deadline {
                return found;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if timeout(remaining, self.diagnostics_notify.notified())
                .await
                .is_err()
            {
                return found;
            }
        }
    }

    #[allow(dead_code)]
    fn cached_pull(&self, uri: &str) -> Option<Value> {
        self.pull_cache
            .lock()
            .ok()
            .and_then(|cache| cache.get(uri).cloned())
            .filter(|cached| cached.received.elapsed() < Duration::from_secs(30))
            .map(|cached| cached.value)
    }

    fn store_pull(&self, uri: &str, value: Value) {
        if let Ok(mut cache) = self.pull_cache.lock() {
            if cache.len() >= MAX_CACHED_DIAGNOSTIC_URIS && !cache.contains_key(uri) {
                cache.clear();
            }
            cache.insert(
                uri.to_string(),
                PulledDiagnostic {
                    value,
                    received: Instant::now(),
                },
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn reader_loop(
    stdout: tokio::process::ChildStdout,
    stdin: Arc<AsyncMutex<ChildStdin>>,
    pending: PendingMap,
    diagnostics: DiagnosticsMap,
    diagnostics_notify: Arc<Notify>,
    alive: Arc<AtomicBool>,
    root_uri: String,
    root_name: String,
) {
    let mut reader = BufReader::new(stdout);
    while let Ok(message) = read_message(&mut reader).await {
        if let Some(id) = message.get("id").and_then(Value::as_i64) {
            if message.get("result").is_some() || message.get("error").is_some() {
                if let Ok(mut pending) = pending.lock()
                    && let Some(sender) = pending.remove(&id)
                {
                    let result = if let Some(error) = message.get("error") {
                        Err(LspError::Rpc {
                            code: error.get("code").and_then(Value::as_i64).unwrap_or(-32603),
                            message: error
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("language server error")
                                .to_string(),
                            data: error.get("data").cloned(),
                        })
                    } else {
                        Ok(message.get("result").cloned().unwrap_or(Value::Null))
                    };
                    let _ = sender.send(result);
                }
            } else if let Some(method) = message.get("method").and_then(Value::as_str) {
                let response = match method {
                    "workspace/configuration" => {
                        let count = message
                            .get("params")
                            .and_then(|params| params.get("items"))
                            .and_then(Value::as_array)
                            .map(Vec::len)
                            .unwrap_or(0);
                        json!(vec![Value::Null; count])
                    }
                    "workspace/workspaceFolders" => {
                        json!([{"uri": root_uri, "name": root_name}])
                    }
                    "window/workDoneProgress/create" => Value::Null,
                    "window/showMessageRequest" => Value::Null,
                    _ => Value::Null,
                };
                let reply = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": response,
                });
                let _ = write_message(&stdin, &reply).await;
            }
        } else if let Some(method) = message.get("method").and_then(Value::as_str)
            && method == "textDocument/publishDiagnostics"
            && let Some(params) = message.get("params")
            && let Some(uri) = params.get("uri").and_then(Value::as_str)
        {
            let version = params.get("version").and_then(Value::as_i64);
            let diagnostic = PublishedDiagnostic {
                params: params.clone(),
                version,
                received: Instant::now(),
            };
            if let Ok(mut diagnostics) = diagnostics.lock() {
                let stale = diagnostics
                    .get(uri)
                    .and_then(|existing| existing.version)
                    .zip(version)
                    .is_some_and(|(existing, new)| new < existing);
                if !stale {
                    if diagnostics.len() >= MAX_CACHED_DIAGNOSTIC_URIS
                        && !diagnostics.contains_key(uri)
                    {
                        diagnostics.clear();
                    }
                    let item_count = params
                        .get("diagnostics")
                        .and_then(Value::as_array)
                        .map(Vec::len)
                        .unwrap_or(0);
                    if item_count <= MAX_CACHED_DIAGNOSTICS_PER_URI {
                        diagnostics.insert(uri.to_string(), diagnostic);
                    }
                }
            }
            diagnostics_notify.notify_waiters();
        }
    }
    alive.store(false, Ordering::SeqCst);
    diagnostics_notify.notify_waiters();
    if let Ok(mut pending) = pending.lock() {
        for (_, sender) in pending.drain() {
            let _ = sender.send(Err(LspError::Closed {
                method: "reader".to_string(),
            }));
        }
    }
}

async fn write_message(
    stdin: &Arc<AsyncMutex<ChildStdin>>,
    message: &Value,
) -> Result<(), LspError> {
    let body = serde_json::to_vec(message)?;
    if body.len() > MAX_LSP_MESSAGE_BYTES {
        return Err(LspError::Message("LSP message exceeds 16 MiB".to_string()));
    }
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let mut stdin = stdin.lock().await;
    stdin.write_all(header.as_bytes()).await?;
    stdin.write_all(&body).await?;
    stdin.flush().await?;
    Ok(())
}

async fn read_message<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> Result<Value, LspError> {
    let mut content_length = None;
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            return Err(LspError::Transport(
                "language server closed stdout".to_string(),
            ));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some(value) = trimmed.strip_prefix("Content-Length:") {
            let value = value
                .trim()
                .parse::<usize>()
                .map_err(|error| LspError::Protocol(format!("invalid Content-Length: {error}")))?;
            if value > MAX_LSP_MESSAGE_BYTES {
                return Err(LspError::Protocol(
                    "language server sent an oversized message".to_string(),
                ));
            }
            content_length = Some(value);
        }
    }
    let length = content_length
        .ok_or_else(|| LspError::Protocol("LSP message has no Content-Length".to_string()))?;
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}

fn file_uri(path: &Path) -> Result<String, LspError> {
    reqwest::Url::from_file_path(path)
        .map(|url| url.to_string())
        .map_err(|_| {
            LspError::Message(format!(
                "path cannot be converted to a file URI: {}",
                path.display()
            ))
        })
}

/// Resolve a path and prove it is inside the workspace root. Existing symlinks
/// are canonicalized, so a link pointing outside the worktree is rejected.
fn resolve_within_root(root: &Path, path: &Path) -> Option<PathBuf> {
    let root = root.canonicalize().ok()?;
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let resolved = if candidate.exists() {
        candidate.canonicalize().ok()?
    } else {
        let parent = candidate.parent()?.canonicalize().ok()?;
        parent.join(candidate.file_name()?)
    };
    resolved.starts_with(&root).then_some(resolved)
}

fn uri_to_path(root: &Path, uri: &str) -> Option<PathBuf> {
    let url = reqwest::Url::parse(uri).ok()?;
    if url.scheme() != "file" {
        return None;
    }
    let path = url.to_file_path().ok()?;
    resolve_within_root(root, &path)
}

fn relative_path(root: &Path, path: &Path) -> String {
    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    path.strip_prefix(&canonical_root)
        .or_else(|_| path.strip_prefix(root))
        .unwrap_or(path)
        .to_string_lossy()
        .to_string()
}

/// Convert a 1-based character column into the 0-based offset used by the
/// server's negotiated position encoding. UTF-16 is the LSP default; UTF-8 and
/// UTF-32 are supported because some servers negotiate them.
fn position_for(
    path: &Path,
    line: u64,
    column: u64,
    encoding: PositionEncoding,
) -> Result<(u64, u64)> {
    if line == 0 || column == 0 {
        bail!("line and column are 1-based and must be positive");
    }
    let text = std::fs::read_to_string(path)?;
    let line_text = text
        .lines()
        .nth(line.saturating_sub(1) as usize)
        .ok_or_else(|| anyhow!("line {line} is beyond the end of {}", path.display()))?;
    let character = match encoding {
        PositionEncoding::Utf16 => line_text
            .chars()
            .take(column.saturating_sub(1) as usize)
            .map(char::len_utf16)
            .sum::<usize>(),
        PositionEncoding::Utf8 => line_text
            .chars()
            .take(column.saturating_sub(1) as usize)
            .map(char::len_utf8)
            .sum::<usize>(),
        PositionEncoding::Utf32 => column.saturating_sub(1) as usize,
    };
    Ok((line - 1, character as u64))
}

/// Convert a 0-based server offset back to a 1-based character column. A
/// position inside a multi-unit character resolves to that character rather
/// than a bogus column past the end of the line.
fn character_column(line: &str, offset: u64, encoding: PositionEncoding) -> u64 {
    let target = usize::try_from(offset).unwrap_or(usize::MAX);
    if encoding == PositionEncoding::Utf32 {
        let count = line.chars().count();
        return (target.min(count) as u64).saturating_add(1);
    }
    let mut units = 0usize;
    let mut characters = 0usize;
    for ch in line.chars() {
        if units >= target {
            break;
        }
        units = units.saturating_add(match encoding {
            PositionEncoding::Utf16 => ch.len_utf16(),
            PositionEncoding::Utf8 => ch.len_utf8(),
            PositionEncoding::Utf32 => 1,
        });
        characters = characters.saturating_add(1);
    }
    (characters as u64).saturating_add(1)
}

fn raw_range_parts(range: &Value) -> Option<(u64, u64, u64, u64)> {
    Some((
        range.get("start")?.get("line")?.as_u64()?,
        range.get("start")?.get("character")?.as_u64()?,
        range.get("end")?.get("line")?.as_u64()?,
        range.get("end")?.get("character")?.as_u64()?,
    ))
}

#[path = "query.rs"]
mod query;
pub(crate) use query::*;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
