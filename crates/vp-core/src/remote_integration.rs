//! Local half of remote worktree integration.
//!
//! A remote helper exports a branch as a Git bundle; this module validates the
//! downloaded bytes, checks the advertised head, imports the bundle into a
//! private temporary ref namespace, and creates a local worktree for retry and
//! conflict handling. It never touches the session branch. Verification and
//! integration are performed by `agent.rs` using the same Verifier and
//! Integrator paths as a local Worker commit.
//!
//! The remote host is trusted infrastructure (ADR-0156). This module does not
//! sandbox it; it makes the *transport* bounded and the *local import*
//! fail-closed.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use vp_protocol::remote::{
    MAX_REMOTE_BRANCH_CHARS, REMOTE_VERIFICATION_ENVIRONMENT_CAVEAT, RemoteIntegrationPolicy,
};
use vp_protocol::types::MERGE_SOURCE_REMOTE;

use crate::tooling::errors::{ToolErrorCode, ToolFailure};

/// Version of the local import layout. Temporary refs include the session and
/// an import id, never a mutable branch name.
pub const REMOTE_IMPORT_REF_PREFIX: &str = "refs/verlinpark/remote";
pub const MAX_IMPORT_ID_CHARS: usize = 80;
pub const MIN_BUNDLE_BYTES: u64 = 1;

/// Typed failure used by the daemon RPC. The same object serializes through the
/// Q3 tool-error contract, so CLI and Swift receive a stable code, retryability,
/// hint, and safe evidence instead of parsing a prose error.
#[derive(Debug, Clone)]
pub struct RemoteIntegrationFailure {
    /// Boxed so the `Err` side of fallible Git helpers stays small; clippy's
    /// large-error lint catches an inline `ToolFailure` on every signature.
    pub failure: Box<ToolFailure>,
}

impl RemoteIntegrationFailure {
    pub fn new(code: ToolErrorCode, message: impl Into<String>) -> Self {
        let failure = ToolFailure::new(code, message).with_tool("remote_integrate");
        Self {
            failure: Box::new(failure),
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        let failure = *self.failure;
        self.failure = Box::new(failure.with_hint(hint));
        self
    }

    pub fn with_evidence(mut self, evidence: impl Into<String>) -> Self {
        let failure = *self.failure;
        self.failure = Box::new(failure.with_evidence(evidence));
        self
    }

    pub fn with_retryable(mut self, retryable: bool) -> Self {
        let failure = *self.failure;
        self.failure = Box::new(failure.with_retryable(retryable));
        self
    }

    pub fn code(&self) -> &'static str {
        self.failure.code.as_str()
    }

    pub fn data(&self) -> Value {
        serde_json::to_value(self.failure.as_ref()).unwrap_or_else(|_| {
            json!({
                "code": self.code(),
                "message": self.failure.message,
                "retryable": self.failure.retryable,
                "hint": self.failure.hint,
            })
        })
    }
}

impl std::fmt::Display for RemoteIntegrationFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "error[{}]: {}",
            self.code(),
            self.failure.message
        )
    }
}

impl std::error::Error for RemoteIntegrationFailure {}

fn failure<T>(
    code: ToolErrorCode,
    message: impl Into<String>,
) -> Result<T, RemoteIntegrationFailure> {
    Err(RemoteIntegrationFailure::new(code, message))
}

/// Convert an `anyhow` error that may wrap a typed remote-integration failure
/// into RPC error data. Other errors keep their ordinary message and no data.
pub fn failure_data(error: &anyhow::Error) -> Option<Value> {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<RemoteIntegrationFailure>())
        .map(RemoteIntegrationFailure::data)
}

/// Validate a branch name accepted from an operator or a plan task before it
/// becomes an argv element. This mirrors the helper's conservative rules but is
/// deliberately independent: the daemon must not rely on the remote host to
/// reject a bad local input.
pub fn validate_remote_branch(branch: &str) -> Result<String, RemoteIntegrationFailure> {
    let branch = branch.trim();
    if branch.is_empty() || branch.chars().count() > MAX_REMOTE_BRANCH_CHARS {
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_INVALID,
            format!("remote branch must be 1..={MAX_REMOTE_BRANCH_CHARS} characters"),
        ));
    }
    if branch.starts_with("refs/heads/") {
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_INVALID,
            "remote branch must omit the refs/heads/ prefix",
        ));
    }
    if branch.starts_with('-')
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.ends_with('.')
        || branch.ends_with(".lock")
        || branch.contains("..")
        || branch.contains("@{")
        || branch.contains("//")
        || branch.contains('\\')
        || branch.contains(':')
        || branch.contains('?')
        || branch.contains('*')
        || branch.contains('[')
        || branch.contains('~')
        || branch.contains('^')
        || branch.chars().any(char::is_control)
        || branch.chars().any(char::is_whitespace)
    {
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_INVALID,
            format!("unsafe remote branch name: {branch}"),
        ));
    }
    if branch.split('/').any(str::is_empty) {
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_INVALID,
            format!("unsafe remote branch name: {branch}"),
        ));
    }
    Ok(branch.to_string())
}

pub fn validate_import_id(value: &str) -> Result<(), RemoteIntegrationFailure> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > MAX_IMPORT_ID_CHARS {
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("import id must be 1..={MAX_IMPORT_ID_CHARS} characters"),
        ));
    }
    if !value
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
    {
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            "import id may contain only ASCII letters, digits, '-' and '_'",
        ));
    }
    Ok(())
}

fn validate_safe_component(value: &str, what: &str) -> Result<(), RemoteIntegrationFailure> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 80 {
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("{what} must be 1..=80 characters"),
        ));
    }
    if value == "."
        || value == ".."
        || value.contains("..")
        || value.starts_with('.')
        || value.contains('/')
        || value.contains('\\')
        || !value.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        })
    {
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("{what} is not safe for a local path or temporary Git ref"),
        ));
    }
    Ok(())
}

pub fn validate_session_id_component(session_id: &str) -> Result<String, RemoteIntegrationFailure> {
    let session = session_id.trim();
    if session.is_empty()
        || session.chars().count() > 80
        || !session
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
    {
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            "session id is not safe for a temporary Git ref",
        ));
    }
    Ok(session.to_string())
}

pub fn validate_project_id_component(project_id: &str) -> Result<String, RemoteIntegrationFailure> {
    validate_safe_component(project_id, "project id")?;
    Ok(project_id.trim().to_string())
}

/// Temporary ref for one import. It includes the session id and a bounded
/// import id so two sessions cannot collide and an operator can identify it.
pub fn import_ref(session_id: &str, import_id: &str) -> Result<String, RemoteIntegrationFailure> {
    validate_import_id(import_id)?;
    let session = validate_session_id_component(session_id)?;
    Ok(format!("{REMOTE_IMPORT_REF_PREFIX}/{session}/{import_id}"))
}

pub fn validate_bundle_path(bundle_path: &Path) -> Result<(), RemoteIntegrationFailure> {
    let metadata = std::fs::symlink_metadata(bundle_path).map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!(
                "cannot inspect downloaded bundle {}: {error}",
                bundle_path.display()
            ),
        )
    })?;
    if !metadata.is_file() {
        return failure(
            ToolErrorCode::REMOTE_BUNDLE_INVALID,
            format!(
                "downloaded bundle is not a regular file: {}",
                bundle_path.display()
            ),
        );
    }
    if metadata.len() < MIN_BUNDLE_BYTES {
        return failure(
            ToolErrorCode::REMOTE_BUNDLE_INVALID,
            "downloaded bundle is empty",
        );
    }
    Ok(())
}

pub fn sha256_file(path: &Path) -> Result<String, RemoteIntegrationFailure> {
    let mut file = std::fs::File::open(path).map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("cannot open downloaded bundle {}: {error}", path.display()),
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|error| {
            RemoteIntegrationFailure::new(
                ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
                format!("cannot hash downloaded bundle: {error}"),
            )
        })?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

const LOCAL_GIT_TIMEOUT_SECS: u64 = 60;
const LOCAL_GIT_MAX_STDOUT_BYTES: usize = 4 * 1024 * 1024;
const LOCAL_GIT_MAX_STDERR_BYTES: usize = 64 * 1024;

#[derive(Debug)]
struct BoundedGitOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_truncated: bool,
    stderr_truncated: bool,
}

fn local_git_timeout() -> Duration {
    let seconds = std::env::var("VERLINPARK_LOCAL_GIT_TIMEOUT_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(LOCAL_GIT_TIMEOUT_SECS)
        .clamp(5, 600);
    Duration::from_secs(seconds)
}

fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    {
        // SAFETY: `process_group(0)` makes the child a process-group leader, so
        // killing `-pid` targets the child and every descendant it spawned.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
}

fn spawn_bounded_reader<R: Read + Send + 'static>(
    mut reader: R,
    limit: usize,
) -> std::sync::mpsc::Receiver<(Vec<u8>, bool)> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut truncated = false;
        let mut buffer = [0u8; 16 * 1024];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    if bytes.len() < limit {
                        let take = (limit - bytes.len()).min(count);
                        bytes.extend_from_slice(&buffer[..take]);
                        if take < count {
                            truncated = true;
                        }
                    } else {
                        truncated = true;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = sender.send((bytes, truncated));
    });
    receiver
}

fn receive_bounded_reader(
    receiver: std::sync::mpsc::Receiver<(Vec<u8>, bool)>,
    timeout: Duration,
) -> Option<(Vec<u8>, bool)> {
    receiver.recv_timeout(timeout).ok()
}

/// Run one local process with a timeout, process-group kill, and bounded
/// stdout/stderr capture. The child starts in its own process group so a
/// helper-like Git child cannot keep pipes open or outlive a timeout.
fn run_bounded_process(
    mut command: Command,
    timeout: Duration,
    stdout_limit: usize,
    stderr_limit: usize,
    context: &str,
) -> Result<BoundedGitOutput> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("spawning {context}"))?;
    let pid = child.id();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("{context}: stdout pipe unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow::anyhow!("{context}: stderr pipe unavailable"))?;
    let stdout_rx = spawn_bounded_reader(stdout, stdout_limit);
    let stderr_rx = spawn_bounded_reader(stderr, stderr_limit);
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_process_group(pid);
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = receive_bounded_reader(stdout_rx, Duration::from_millis(500));
                    let _ = receive_bounded_reader(stderr_rx, Duration::from_millis(500));
                    return Err(anyhow::anyhow!(
                        "{context} timed out after {}s",
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => {
                kill_process_group(pid);
                let _ = child.kill();
                let _ = child.wait();
                return Err(error).with_context(|| format!("waiting for {context}"));
            }
        }
    };
    // A descendant that inherited stdout/stderr can keep the pipes open after
    // the direct child exits. Kill the process group rather than blocking
    // forever on reader joins; surface that as an error instead of silently
    // returning partial output.
    let stdout = receive_bounded_reader(stdout_rx, Duration::from_secs(2));
    let stderr = receive_bounded_reader(stderr_rx, Duration::from_secs(2));
    if stdout.is_none() || stderr.is_none() {
        kill_process_group(pid);
        return Err(anyhow::anyhow!(
            "{context} left a descendant holding stdout/stderr open after exit"
        ));
    }
    let (stdout, stdout_truncated) = stdout.unwrap_or_default();
    let (stderr, stderr_truncated) = stderr.unwrap_or_default();
    Ok(BoundedGitOutput {
        status,
        stdout,
        stderr,
        stdout_truncated,
        stderr_truncated,
    })
}

fn run_git(root: &Path, args: &[&str]) -> Result<BoundedGitOutput> {
    let mut command = Command::new("git");
    let path = std::env::var_os("PATH")
        .unwrap_or_else(|| "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".into());
    let home = std::env::var_os("HOME");
    let tmpdir = std::env::var_os("TMPDIR");
    command
        .arg("-c")
        .arg("core.hooksPath=/dev/null")
        .arg("-c")
        .arg("core.fsmonitor=false")
        .arg("-c")
        .arg("core.pager=cat")
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::null())
        .env_clear()
        .env("PATH", path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_PAGER", "cat")
        .env("GIT_AUTHOR_NAME", "VerlinPark")
        .env("GIT_AUTHOR_EMAIL", "verlinpark@localhost")
        .env("GIT_COMMITTER_NAME", "VerlinPark")
        .env("GIT_COMMITTER_EMAIL", "verlinpark@localhost");
    if let Some(home) = home {
        command.env("HOME", home);
    }
    if let Some(tmpdir) = tmpdir {
        command.env("TMPDIR", tmpdir);
    }
    run_bounded_process(
        command,
        local_git_timeout(),
        LOCAL_GIT_MAX_STDOUT_BYTES,
        LOCAL_GIT_MAX_STDERR_BYTES,
        "local git",
    )
}

fn git_stdout(root: &Path, args: &[&str]) -> Result<String> {
    let output = run_git(root, args)?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    if output.stdout_truncated {
        bail!(
            "git {} output exceeded the {} byte bound",
            args.join(" "),
            LOCAL_GIT_MAX_STDOUT_BYTES
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn git_command(root: &Path, args: &[&str], context: &str) -> Result<(), RemoteIntegrationFailure> {
    let output = run_git(root, args).map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("{context}: {error}"),
        )
        .with_hint("verify that the local project is a Git repository")
    })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if stderr.is_empty() { stdout } else { stderr };
    let suffix = if output.stderr_truncated {
        " (stderr truncated)"
    } else {
        ""
    };
    Err(RemoteIntegrationFailure::new(
        ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
        format!("{context}: {}{suffix}", truncate_chars(&detail, 2_000)),
    ))
}

fn truncate_chars(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_string();
    }
    let mut rendered = value.chars().take(limit).collect::<String>();
    rendered.push('…');
    rendered
}

fn validate_expected_head(head: &str) -> Result<String, RemoteIntegrationFailure> {
    let head = head.trim();
    if head.len() < 7
        || head.len() > 64
        || !head.chars().all(|character| character.is_ascii_hexdigit())
    {
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_HEAD_MISMATCH,
            format!("expected head is not a Git object id: {head}"),
        ));
    }
    Ok(head.to_ascii_lowercase())
}

#[derive(Debug, Clone)]
pub struct BundleHead {
    pub commit: String,
    pub reference: String,
}

/// Parse `git bundle list-heads` output. Lines are `<object> <ref>`.
pub fn parse_bundle_heads(output: &str) -> Vec<BundleHead> {
    output
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let commit = parts.next()?.to_ascii_lowercase();
            let reference = parts.next()?.to_string();
            if commit.len() < 7
                || commit.len() > 64
                || !commit
                    .chars()
                    .all(|character| character.is_ascii_hexdigit())
                || reference.is_empty()
            {
                return None;
            }
            Some(BundleHead { commit, reference })
        })
        .collect()
}

fn unique_head_for_commit<'a>(heads: &'a [BundleHead], commit: &str) -> Option<&'a BundleHead> {
    let mut matches = heads
        .iter()
        .filter(|head| head.commit.eq_ignore_ascii_case(commit));
    let first = matches.next()?;
    if matches.next().is_some() {
        None
    } else {
        Some(first)
    }
}

/// Verify the bundle, match its advertised head, and fetch exactly that commit
/// into a private ref. The session branch is never referenced.
#[derive(Debug, Clone)]
pub struct ImportedBundle {
    pub imported_ref: String,
    pub commit: String,
    pub bundle_sha256: String,
    pub bytes: u64,
    pub bundle_head_ref: String,
}

#[allow(clippy::too_many_arguments)]
pub fn import_bundle(
    project_root: &Path,
    bundle_path: &Path,
    expected_head: &str,
    expected_sha256: Option<&str>,
    session_id: &str,
    import_id: &str,
    keep_import_refs: bool,
) -> Result<ImportedBundle, RemoteIntegrationFailure> {
    validate_bundle_path(bundle_path)?;
    let expected_head = validate_expected_head(expected_head)?;
    let bytes = std::fs::metadata(bundle_path)
        .map_err(|error| {
            RemoteIntegrationFailure::new(
                ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
                format!("cannot inspect downloaded bundle: {error}"),
            )
        })?
        .len();
    let bundle_sha256 = sha256_file(bundle_path)?;
    if let Some(expected) = expected_sha256
        && !expected.trim().is_empty()
        && !expected.trim().eq_ignore_ascii_case(&bundle_sha256)
    {
        return failure(
            ToolErrorCode::REMOTE_BUNDLE_TAMPERED,
            format!(
                "downloaded bundle SHA-256 {} does not match the helper report {}",
                bundle_sha256,
                expected.trim()
            ),
        );
    }
    let root = project_root.canonicalize().map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!(
                "cannot resolve project root {}: {error}",
                project_root.display()
            ),
        )
    })?;
    let verify = run_git(
        &root,
        &[
            "bundle",
            "verify",
            "--quiet",
            &bundle_path.to_string_lossy(),
        ],
    )
    .map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_INVALID,
            format!("cannot run git bundle verify: {error}"),
        )
    })?;
    if !verify.status.success() {
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_INVALID,
            format!(
                "git bundle verify rejected the download: {}",
                truncate_chars(String::from_utf8_lossy(&verify.stderr).trim(), 2_000)
            ),
        )
        .with_hint("regenerate the bundle on the remote helper and retry"));
    }
    let heads_output = git_stdout(
        &root,
        &["bundle", "list-heads", &bundle_path.to_string_lossy()],
    )
    .map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_INVALID,
            format!("cannot list bundle heads: {error}"),
        )
    })?;
    let heads = parse_bundle_heads(&heads_output);
    let Some(head) = unique_head_for_commit(&heads, &expected_head) else {
        let advertised = heads
            .iter()
            .map(|head| head.commit.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return failure(
            ToolErrorCode::REMOTE_BUNDLE_HEAD_MISMATCH,
            format!(
                "bundle advertises [{advertised}], but the recorded remote head is {expected_head}"
            ),
        );
    };
    let reference = import_ref(session_id, import_id)?;
    let force_ref = format!("+{}:{reference}", head.reference);
    git_command(
        &root,
        &[
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            &bundle_path.to_string_lossy(),
            &force_ref,
        ],
        "importing the remote bundle into a temporary ref",
    )?;
    let commit = match git_stdout(
        &root,
        &["rev-parse", "--verify", &format!("{reference}^{{commit}}")],
    ) {
        Ok(commit) => commit.to_ascii_lowercase(),
        Err(error) => {
            if !keep_import_refs {
                let _ = delete_import_ref(&root, &reference);
            }
            return failure(
                ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
                format!("imported ref {reference} is not a commit: {error}"),
            );
        }
    };
    if commit != expected_head {
        let _ = delete_import_ref(&root, &reference);
        return failure(
            ToolErrorCode::REMOTE_BUNDLE_HEAD_MISMATCH,
            format!("imported commit {commit} does not match recorded head {expected_head}"),
        );
    }
    Ok(ImportedBundle {
        imported_ref: reference,
        commit,
        bundle_sha256,
        bytes,
        bundle_head_ref: head.reference.clone(),
    })
}

pub fn delete_import_ref(project_root: &Path, reference: &str) -> Result<()> {
    if !reference.starts_with(&format!("{REMOTE_IMPORT_REF_PREFIX}/")) {
        bail!("refusing to delete a ref outside {REMOTE_IMPORT_REF_PREFIX}: {reference}");
    }
    let root = project_root
        .canonicalize()
        .with_context(|| format!("resolving project root {}", project_root.display()))?;
    git_command(
        &root,
        &["update-ref", "-d", reference],
        "deleting temporary import ref",
    )
    .map_err(anyhow::Error::new)
}

pub fn update_import_ref(project_root: &Path, reference: &str, commit: &str) -> Result<()> {
    if !reference.starts_with(&format!("{REMOTE_IMPORT_REF_PREFIX}/")) {
        bail!("refusing to update a ref outside {REMOTE_IMPORT_REF_PREFIX}: {reference}");
    }
    let commit = validate_expected_head(commit).map_err(anyhow::Error::new)?;
    let root = project_root
        .canonicalize()
        .with_context(|| format!("resolving project root {}", project_root.display()))?;
    git_command(
        &root,
        &["update-ref", reference, &commit],
        "updating temporary import ref",
    )
    .map_err(anyhow::Error::new)
}

pub fn import_ref_exists(project_root: &Path, reference: &str) -> bool {
    let Ok(root) = project_root.canonicalize() else {
        return false;
    };
    run_git(&root, &["rev-parse", "--verify", "--quiet", reference])
        .map(|output| output.status.success())
        .unwrap_or(false)
}

pub fn prune_import_refs(
    project_root: &Path,
    references: &[String],
    keep: bool,
) -> Result<usize, RemoteIntegrationFailure> {
    if keep {
        return Ok(0);
    }
    let mut removed = 0usize;
    for reference in references {
        if reference.is_empty() {
            continue;
        }
        match delete_import_ref(project_root, reference) {
            Ok(()) => removed += 1,
            Err(error) => {
                return Err(RemoteIntegrationFailure::new(
                    ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
                    format!("cannot delete temporary import ref {reference}: {error:#}"),
                ));
            }
        }
    }
    Ok(removed)
}

#[derive(Debug, Clone)]
pub struct RemoteWorktree {
    pub path: PathBuf,
    pub branch: String,
    pub base_commit: String,
}

/// Create or reattach the local worktree that represents an imported remote
/// branch. Conflict retry rebases this worktree and then updates the imported
/// ref to the rebased commit, so the Integrator always merges the exact ref.
pub fn create_remote_worktree(
    project_root: &Path,
    data_dir: &Path,
    project_id: &str,
    session_id: &str,
    import_id: &str,
    imported_ref: &str,
) -> Result<RemoteWorktree, RemoteIntegrationFailure> {
    validate_import_id(import_id)?;
    let project_id = validate_project_id_component(project_id)?;
    let session_id = validate_session_id_component(session_id)?;
    let root = project_root.canonicalize().map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("cannot resolve project root: {error}"),
        )
    })?;
    let branch = format!("verlinpark/{session_id}--remote-{import_id}");
    let path = data_dir
        .join("worktrees")
        .join(&project_id)
        .join(&session_id)
        .join(format!("remote-{import_id}"));
    let base_commit = git_stdout(
        &root,
        &[
            "rev-parse",
            "--verify",
            &format!("{imported_ref}^{{commit}}"),
        ],
    )
    .map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("imported ref {imported_ref} is missing: {error}"),
        )
    })?;
    if path.join(".git").is_file() {
        return Ok(RemoteWorktree {
            path,
            branch,
            base_commit,
        });
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            RemoteIntegrationFailure::new(
                ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
                format!(
                    "cannot create remote worktree parent {}: {error}",
                    parent.display()
                ),
            )
        })?;
    }
    let path_string = path.to_string_lossy().to_string();
    git_command(
        &root,
        &["worktree", "add", "-B", &branch, &path_string, imported_ref],
        "creating a local worktree for the imported remote branch",
    )?;
    Ok(RemoteWorktree {
        path,
        branch,
        base_commit,
    })
}

/// Validate a remote integration worktree/branch name. Sweeps and cleanup only
/// touch `verlinpark/<session>--remote-<import>` branches.
pub fn validate_remote_worktree_branch(branch: &str) -> Result<(), RemoteIntegrationFailure> {
    let valid = branch.starts_with("verlinpark/")
        && branch.contains("--remote-")
        && crate::worktree::validate_git_ref(branch).is_ok();
    if !valid {
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("refusing to clean up non-remote branch: {branch}"),
        ));
    }
    Ok(())
}

fn worktree_registered(root: &Path, worktree: &Path) -> bool {
    let Ok(output) = run_git(root, &["worktree", "list", "--porcelain"]) else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let target = worktree
        .canonicalize()
        .unwrap_or_else(|_| worktree.to_path_buf());
    String::from_utf8_lossy(&output.stdout).lines().any(|line| {
        let Some(path) = line.strip_prefix("worktree ") else {
            return false;
        };
        let path = PathBuf::from(path.trim());
        let candidate = path.canonicalize().unwrap_or(path);
        candidate == target
    })
}

/// Remove a remote integration worktree and its local branch. Used when the
/// Verifier rejects before any queue entry exists and by the orphan sweeper.
/// The imported ref is removed separately. Cleanup failures are surfaced
/// instead of silently ignored; an already-absent worktree/branch is fine.
pub fn remove_remote_worktree(
    project_root: &Path,
    worktree: &Path,
    branch: &str,
) -> Result<(), RemoteIntegrationFailure> {
    validate_remote_worktree_branch(branch)?;
    let file_name = worktree
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if !file_name.starts_with("remote-") {
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!(
                "refusing to remove non-remote worktree path {}",
                worktree.display()
            ),
        ));
    }
    let root = project_root.canonicalize().map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("cannot resolve project root: {error}"),
        )
    })?;
    let mut problems = Vec::new();
    let existed = worktree.exists() || worktree_registered(&root, worktree);
    if existed {
        let output = run_git(
            &root,
            &["worktree", "remove", "--force", &worktree.to_string_lossy()],
        )
        .map_err(|error| {
            RemoteIntegrationFailure::new(
                ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
                format!("cannot remove remote worktree: {error}"),
            )
        })?;
        if !output.status.success() {
            problems.push(format!(
                "git worktree remove failed: {}",
                truncate_chars(String::from_utf8_lossy(&output.stderr).trim(), 500)
            ));
        } else if worktree.exists() {
            problems.push(format!(
                "git worktree remove left {} behind",
                worktree.display()
            ));
        }
    }
    let branch_ref = format!("refs/heads/{branch}");
    let branch_exists = run_git(&root, &["rev-parse", "--verify", "--quiet", &branch_ref])
        .map(|output| output.status.success())
        .unwrap_or(false);
    if branch_exists {
        let output = run_git(&root, &["branch", "-D", branch]);
        match output {
            Ok(output) if output.status.success() => {}
            Ok(output) => problems.push(format!(
                "git branch -D failed: {}",
                truncate_chars(String::from_utf8_lossy(&output.stderr).trim(), 500)
            )),
            Err(error) => problems.push(format!("git branch -D failed: {error}")),
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("remote cleanup failed: {}", problems.join("; ")),
        ))
    }
}

/// Remove stale temporary bundles under `<data>/tmp/remote-bundles`. Only
/// regular files older than the threshold are touched; symlinks and
/// directories are skipped.
pub fn sweep_stale_remote_bundles(
    data_dir: &Path,
    stale_after_secs: u64,
    max_remove: usize,
) -> Result<usize, RemoteIntegrationFailure> {
    let root = data_dir.join("tmp").join("remote-bundles");
    let metadata = match std::fs::symlink_metadata(&root) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => {
            return failure(
                ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
                format!("cannot inspect remote bundle directory: {error}"),
            );
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Ok(0);
    }
    let canonical = root.canonicalize().map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("cannot resolve remote bundle directory: {error}"),
        )
    })?;
    let now = std::time::SystemTime::now();
    let mut removed = 0usize;
    let entries = std::fs::read_dir(&canonical).map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("cannot read remote bundle directory: {error}"),
        )
    })?;
    for entry in entries.flatten() {
        if removed >= max_remove {
            break;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        if !path.starts_with(&canonical) {
            continue;
        }
        let modified = meta.modified().unwrap_or(now);
        let age = now.duration_since(modified).unwrap_or_default().as_secs();
        if age < stale_after_secs {
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => removed += 1,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {}
        }
    }
    Ok(removed)
}

fn ref_file_age_secs(root: &Path, reference: &str, now: std::time::SystemTime) -> Option<u64> {
    let output = run_git(root, &["rev-parse", "--git-path", reference]).ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let path = PathBuf::from(raw);
    let path = if path.is_absolute() {
        path
    } else {
        root.join(path)
    };
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let modified = meta.modified().ok()?;
    Some(now.duration_since(modified).unwrap_or_default().as_secs())
}

/// Delete stale orphan temporary import refs under
/// `refs/verlinpark/remote/`. Refs in `protected_refs` are never touched, and a
/// ref whose age cannot be proven from its loose ref file is left alone.
pub fn sweep_orphan_import_refs(
    project_root: &Path,
    protected_refs: &std::collections::HashSet<String>,
    stale_after_secs: u64,
    max_remove: usize,
) -> Result<usize, RemoteIntegrationFailure> {
    let root = project_root.canonicalize().map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("cannot resolve project root: {error}"),
        )
    })?;
    let prefix = format!("{REMOTE_IMPORT_REF_PREFIX}/");
    let output = run_git(
        &root,
        &[
            "for-each-ref",
            "--format=%(refname)",
            REMOTE_IMPORT_REF_PREFIX,
        ],
    )
    .map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("cannot list temporary import refs: {error}"),
        )
    })?;
    if !output.status.success() {
        return Err(RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!(
                "cannot list temporary import refs: {}",
                truncate_chars(String::from_utf8_lossy(&output.stderr).trim(), 500)
            ),
        ));
    }
    let now = std::time::SystemTime::now();
    let mut removed = 0usize;
    for reference in String::from_utf8_lossy(&output.stdout).lines() {
        if removed >= max_remove {
            break;
        }
        let reference = reference.trim();
        if !reference.starts_with(&prefix) || protected_refs.contains(reference) {
            continue;
        }
        let Some(age) = ref_file_age_secs(&root, reference, now) else {
            continue;
        };
        if age < stale_after_secs {
            continue;
        }
        if delete_import_ref(&root, reference).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Remove stale `data/worktrees/<project>/<session>/remote-*` worktrees and
/// their `verlinpark/<session>--remote-*` branches. Protected branches (rows
/// still retryable) are never touched. Returns the number of worktrees/refs
/// removed.
pub fn sweep_orphan_remote_worktrees(
    project_root: &Path,
    data_dir: &Path,
    project_id: &str,
    protected_branches: &std::collections::HashSet<String>,
    stale_after_secs: u64,
    max_remove: usize,
) -> Result<usize, RemoteIntegrationFailure> {
    let project_id = validate_project_id_component(project_id)?;
    let root = project_root.canonicalize().map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("cannot resolve project root: {error}"),
        )
    })?;
    let project_root = data_dir.join("worktrees").join(&project_id);
    let project_meta = match std::fs::symlink_metadata(&project_root) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => {
            return failure(
                ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
                format!("cannot inspect project worktrees: {error}"),
            );
        }
    };
    if project_meta.file_type().is_symlink() || !project_meta.is_dir() {
        return Ok(0);
    }
    let canonical_project = project_root.canonicalize().map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("cannot resolve project worktrees: {error}"),
        )
    })?;
    let now = std::time::SystemTime::now();
    let mut removed = 0usize;
    let sessions = match std::fs::read_dir(&canonical_project) {
        Ok(entries) => entries,
        Err(error) => {
            return failure(
                ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
                format!("cannot read project worktrees: {error}"),
            );
        }
    };
    for session_entry in sessions.flatten() {
        if removed >= max_remove {
            break;
        }
        let session_path = session_entry.path();
        let Ok(session_meta) = std::fs::symlink_metadata(&session_path) else {
            continue;
        };
        if session_meta.file_type().is_symlink() || !session_meta.is_dir() {
            continue;
        }
        let Some(session_name) = session_entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if validate_session_id_component(&session_name).is_err() {
            continue;
        }
        let Ok(canonical_session) = session_path.canonicalize() else {
            continue;
        };
        if !canonical_session.starts_with(&canonical_project)
            || canonical_session == canonical_project
        {
            continue;
        }
        let children = match std::fs::read_dir(&canonical_session) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for child in children.flatten() {
            if removed >= max_remove {
                break;
            }
            let child_path = child.path();
            let Ok(child_meta) = std::fs::symlink_metadata(&child_path) else {
                continue;
            };
            if child_meta.file_type().is_symlink() || !child_meta.is_dir() {
                continue;
            }
            let Some(dir_name) = child.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Some(import_id) = dir_name.strip_prefix("remote-") else {
                continue;
            };
            if validate_import_id(import_id).is_err() {
                continue;
            }
            let branch = format!("verlinpark/{session_name}--remote-{import_id}");
            if protected_branches.contains(&branch) {
                continue;
            }
            if validate_remote_worktree_branch(&branch).is_err() {
                continue;
            }
            let modified = child_meta.modified().unwrap_or(now);
            let age = now.duration_since(modified).unwrap_or_default().as_secs();
            if age < stale_after_secs {
                continue;
            }
            match remove_remote_worktree(&root, &child_path, &branch) {
                Ok(()) => removed += 1,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        path = %child_path.display(),
                        "stale remote worktree cleanup failed"
                    );
                }
            }
        }
    }
    // Branches whose worktree directory is already gone but which still match
    // the private remote namespace are swept only when old enough.
    let branch_output = run_git(
        &root,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads/verlinpark/",
        ],
    )
    .map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_IMPORT_FAILED,
            format!("cannot list remote worktree branches: {error}"),
        )
    })?;
    if branch_output.status.success() {
        for reference in String::from_utf8_lossy(&branch_output.stdout).lines() {
            if removed >= max_remove {
                break;
            }
            let Some(branch) = reference.trim().strip_prefix("refs/heads/") else {
                continue;
            };
            if !branch.contains("--remote-") || protected_branches.contains(branch) {
                continue;
            }
            if validate_remote_worktree_branch(branch).is_err() {
                continue;
            }
            let Some(age) = ref_file_age_secs(&root, &format!("refs/heads/{branch}"), now) else {
                continue;
            };
            if age < stale_after_secs {
                continue;
            }
            // A branch still checked out by a live worktree must not be force
            // deleted; leave it for the next sweep.
            let full_branch = format!("refs/heads/{branch}");
            if let Ok(output) = run_git(&root, &["worktree", "list", "--porcelain"])
                && output.status.success()
                && String::from_utf8_lossy(&output.stdout).lines().any(|line| {
                    line.strip_prefix("branch ").map(str::trim) == Some(full_branch.as_str())
                })
            {
                continue;
            }
            if run_git(&root, &["branch", "-D", branch])
                .map(|output| output.status.success())
                .unwrap_or(false)
            {
                removed += 1;
            }
        }
    }
    Ok(removed)
}

pub fn environment_caveat() -> &'static str {
    REMOTE_VERIFICATION_ENVIRONMENT_CAVEAT
}

pub fn remote_source_label(host: &str, branch: &str) -> String {
    format!("{MERGE_SOURCE_REMOTE}:{host}:{branch}")
}

/// Validate that the project policy is enabled and the configured host is
/// explicitly allowed before any network or Git operation happens. Kept pure
/// so the daemon, CLI, and tests share exactly one decision.
pub fn authorize(
    policy: &RemoteIntegrationPolicy,
    config: &vp_protocol::remote::ExecutionHost,
    confirm: bool,
) -> Result<(), RemoteIntegrationFailure> {
    policy.validate().map_err(|error| {
        RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_INTEGRATION_DISABLED,
            format!("remote integration policy is invalid: {error}"),
        )
    })?;
    if !policy.enabled {
        return failure(
            ToolErrorCode::REMOTE_INTEGRATION_DISABLED,
            "remote integration is disabled for this project",
        );
    }
    if !confirm {
        return failure(
            ToolErrorCode::REMOTE_INTEGRATION_APPROVAL_REQUIRED,
            "remote integration requires explicit operator confirmation",
        );
    }
    if !config.is_remote() {
        return failure(
            ToolErrorCode::REMOTE_INTEGRATION_HOST_NOT_ALLOWED,
            "remote integration requires an ssh execution host for this project",
        );
    }
    if !policy.allows_host(config) {
        return failure(
            ToolErrorCode::REMOTE_INTEGRATION_HOST_NOT_ALLOWED,
            format!(
                "host {} is not in the project remote integration allowlist",
                config.host
            ),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::Command as StdCommand;

    use tempfile::TempDir;

    use super::*;

    fn git(root: &Path, args: &[&str]) {
        let status = StdCommand::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    fn repo() -> TempDir {
        let dir = TempDir::new().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        git(dir.path(), &["add", "a.txt"]);
        git(dir.path(), &["commit", "-q", "-m", "first"]);
        dir
    }

    fn head(root: &Path) -> String {
        git_stdout(root, &["rev-parse", "HEAD"]).unwrap()
    }

    fn bundle_from(source: &Path, branch: &str) -> (TempDir, PathBuf, String) {
        let dir = TempDir::new().unwrap();
        let bundle = dir.path().join("branch.bundle");
        git(
            source,
            &["bundle", "create", bundle.to_str().unwrap(), branch],
        );
        let head = head(source);
        (dir, bundle, head)
    }

    #[test]
    fn imports_a_bundle_into_a_private_ref_and_cleans_up() {
        let origin = repo();
        let project = repo();
        // Make the project share the origin's object graph, then add a remote
        // branch commit to export.
        fs::write(origin.path().join("remote.txt"), "remote\n").unwrap();
        git(origin.path(), &["add", "remote.txt"]);
        git(origin.path(), &["commit", "-q", "-m", "remote change"]);
        git(
            project.path(),
            &["remote", "add", "origin", origin.path().to_str().unwrap()],
        );
        git(project.path(), &["fetch", "-q", "origin", "main"]);
        let (_dir, bundle, remote_head) = bundle_from(origin.path(), "main");
        let imported = import_bundle(
            project.path(),
            &bundle,
            &remote_head,
            None,
            "session-1",
            "import-1",
            false,
        )
        .unwrap();
        assert_eq!(imported.commit, remote_head);
        assert!(imported.imported_ref.starts_with(REMOTE_IMPORT_REF_PREFIX));
        assert!(import_ref_exists(project.path(), &imported.imported_ref));
        let local_head = head(project.path());
        assert_ne!(local_head, remote_head);
        let removed = prune_import_refs(
            project.path(),
            std::slice::from_ref(&imported.imported_ref),
            false,
        )
        .unwrap();
        assert_eq!(removed, 1);
        assert!(!import_ref_exists(project.path(), &imported.imported_ref));
    }

    #[test]
    fn rejects_malformed_and_empty_bundles() {
        let project = repo();
        let dir = TempDir::new().unwrap();
        let malformed = dir.path().join("bad.bundle");
        fs::write(&malformed, b"this is not a bundle\n").unwrap();
        let error = import_bundle(
            project.path(),
            &malformed,
            &"a".repeat(40),
            None,
            "session-1",
            "import-1",
            false,
        )
        .unwrap_err();
        assert_eq!(error.code(), "REMOTE_BUNDLE_INVALID");
        let empty = dir.path().join("empty.bundle");
        fs::write(&empty, b"").unwrap();
        let error = import_bundle(
            project.path(),
            &empty,
            &"a".repeat(40),
            None,
            "session-1",
            "import-1",
            false,
        )
        .unwrap_err();
        assert_eq!(error.code(), "REMOTE_BUNDLE_INVALID");
    }

    #[test]
    fn rejects_a_sha_mismatch_before_invoking_git() {
        let project = repo();
        let (_dir, bundle, remote_head) = bundle_from(project.path(), "main");
        let error = import_bundle(
            project.path(),
            &bundle,
            &remote_head,
            Some(&"0".repeat(64)),
            "session-1",
            "import-1",
            false,
        )
        .unwrap_err();
        assert_eq!(error.code(), "REMOTE_BUNDLE_TAMPERED");
        assert!(!import_ref_exists(
            project.path(),
            &import_ref("session-1", "import-1").unwrap()
        ));
    }

    #[test]
    fn rejects_a_head_mismatch_and_leaves_no_ref() {
        let project = repo();
        let (_dir, bundle, _remote_head) = bundle_from(project.path(), "main");
        let error = import_bundle(
            project.path(),
            &bundle,
            &"1".repeat(40),
            None,
            "session-1",
            "import-1",
            false,
        )
        .unwrap_err();
        assert_eq!(error.code(), "REMOTE_BUNDLE_HEAD_MISMATCH");
        assert!(!import_ref_exists(
            project.path(),
            &import_ref("session-1", "import-1").unwrap()
        ));
    }

    #[test]
    fn creates_a_local_worktree_for_conflict_retry() {
        let origin = repo();
        let project = repo();
        let data = TempDir::new().unwrap();
        fs::write(origin.path().join("remote.txt"), "remote\n").unwrap();
        git(origin.path(), &["add", "remote.txt"]);
        git(origin.path(), &["commit", "-q", "-m", "remote change"]);
        git(
            project.path(),
            &["remote", "add", "origin", origin.path().to_str().unwrap()],
        );
        git(project.path(), &["fetch", "-q", "origin", "main"]);
        let (_dir, bundle, remote_head) = bundle_from(origin.path(), "main");
        let imported = import_bundle(
            project.path(),
            &bundle,
            &remote_head,
            None,
            "session-1",
            "import-1",
            true,
        )
        .unwrap();
        let worktree = create_remote_worktree(
            project.path(),
            data.path(),
            "project-1",
            "session-1",
            "import-1",
            &imported.imported_ref,
        )
        .unwrap();
        assert_eq!(head(&worktree.path), remote_head);
        assert!(worktree.branch.contains("remote-import-1"));
        fs::write(worktree.path.join("local.txt"), "local\n").unwrap();
        git(&worktree.path, &["add", "local.txt"]);
        git(&worktree.path, &["commit", "-q", "-m", "retry commit"]);
        let retried = head(&worktree.path);
        update_import_ref(project.path(), &imported.imported_ref, &retried).unwrap();
        let stored = git_stdout(project.path(), &["rev-parse", &imported.imported_ref]).unwrap();
        assert_eq!(stored, retried);
        remove_remote_worktree(project.path(), &worktree.path, &worktree.branch).unwrap();
        assert!(!worktree.path.exists());
    }

    #[test]
    fn rejects_a_thin_bundle_whose_prerequisite_is_missing() {
        let origin = repo();
        fs::write(origin.path().join("thin.txt"), "thin\n").unwrap();
        git(origin.path(), &["add", "thin.txt"]);
        git(origin.path(), &["commit", "-q", "-m", "thin commit"]);
        let base = git_stdout(origin.path(), &["rev-parse", "HEAD~1"]).unwrap();
        let dir = TempDir::new().unwrap();
        let bundle_path = dir.path().join("thin.bundle");
        git(
            origin.path(),
            &[
                "bundle",
                "create",
                bundle_path.to_str().unwrap(),
                "main",
                "--not",
                &base,
            ],
        );
        let unrelated = TempDir::new().unwrap();
        git(unrelated.path(), &["init", "-q", "-b", "main"]);
        fs::write(unrelated.path().join("other.txt"), "other\n").unwrap();
        git(unrelated.path(), &["add", "other.txt"]);
        git(unrelated.path(), &["commit", "-q", "-m", "unrelated"]);
        let remote_head = head(origin.path());
        let error = import_bundle(
            unrelated.path(),
            &bundle_path,
            &remote_head,
            None,
            "session-1",
            "import-1",
            false,
        )
        .unwrap_err();
        assert_eq!(error.code(), "REMOTE_BUNDLE_INVALID");
        assert!(!import_ref_exists(
            unrelated.path(),
            &import_ref("session-1", "import-1").unwrap()
        ));
    }

    #[test]
    fn ref_cleanup_is_confined_to_the_remote_namespace() {
        let project = repo();
        let error = delete_import_ref(project.path(), "refs/heads/main").unwrap_err();
        assert!(format!("{error:#}").contains("refusing to delete"));
        assert!(
            update_import_ref(project.path(), "refs/heads/main", &head(project.path())).is_err()
        );
        let (_dir, bundle, _head) = bundle_from(project.path(), "main");
        let short = import_bundle(
            project.path(),
            &bundle,
            "not-a-commit",
            None,
            "session-1",
            "import-1",
            false,
        )
        .unwrap_err();
        assert_eq!(short.code(), "REMOTE_BUNDLE_HEAD_MISMATCH");
    }

    #[test]
    fn keep_import_refs_preserves_the_temporary_ref() {
        let project = repo();
        let (dir, bundle, remote_head) = bundle_from(project.path(), "main");
        let imported = import_bundle(
            project.path(),
            &bundle,
            &remote_head,
            None,
            "session-1",
            "keep-1",
            true,
        )
        .unwrap();
        let pruned = prune_import_refs(
            project.path(),
            std::slice::from_ref(&imported.imported_ref),
            true,
        )
        .unwrap();
        assert_eq!(pruned, 0);
        assert!(import_ref_exists(project.path(), &imported.imported_ref));
        let _ = dir;
    }

    #[test]
    fn duplicate_bundle_heads_for_expected_commit_fail_closed() {
        let heads = parse_bundle_heads(
            "0123456789abcdef0123456789abcdef01234567 refs/heads/main\n0123456789abcdef0123456789abcdef01234567 refs/heads/alias\n",
        );
        assert!(unique_head_for_commit(&heads, &heads[0].commit).is_none());
    }

    #[test]
    fn branch_and_import_ids_are_conservative() {
        assert!(validate_remote_branch("feature/remote-1").is_ok());
        assert!(validate_remote_branch("main").is_ok());
        for branch in [
            "",
            "--upload-pack=x",
            "a..b",
            "a b",
            "refs/heads/main",
            "feature\\evil",
            "a:b",
            "a~1",
            "a^2",
        ] {
            assert!(validate_remote_branch(branch).is_err(), "{branch:?}");
        }
        assert!(import_ref("session-1", "import-1").is_ok());
        assert!(import_ref("../escape", "import-1").is_err());
        assert!(import_ref("session-1", "a/b").is_err());
    }

    #[test]
    fn policy_authorization_is_explicit_and_allowlisted() {
        use vp_protocol::remote::{ExecutionHost, ExecutionHostMode};
        let config = ExecutionHost {
            mode: ExecutionHostMode::Ssh,
            host: "build.example.com".into(),
            user: Some("agent".into()),
            root: "/srv/project".into(),
            token_env: Some("TOKEN".into()),
            ..ExecutionHost::default()
        };
        let policy = RemoteIntegrationPolicy::default();
        let error = authorize(&policy, &config, true).unwrap_err();
        assert_eq!(error.code(), "REMOTE_INTEGRATION_DISABLED");
        let policy = RemoteIntegrationPolicy {
            enabled: true,
            allowed_hosts: vec!["agent@build.example.com".into()],
            ..RemoteIntegrationPolicy::default()
        };
        let error = authorize(&policy, &config, false).unwrap_err();
        assert_eq!(error.code(), "REMOTE_INTEGRATION_APPROVAL_REQUIRED");
        let mut other = config.clone();
        other.host = "other.example.com".into();
        let error = authorize(&policy, &other, true).unwrap_err();
        assert_eq!(error.code(), "REMOTE_INTEGRATION_HOST_NOT_ALLOWED");
        assert!(authorize(&policy, &config, true).is_ok());
        assert!(authorize(&policy, &ExecutionHost::default(), true).is_err());
    }

    #[test]
    fn failures_use_the_q3_error_contract() {
        let failure = RemoteIntegrationFailure::new(
            ToolErrorCode::REMOTE_BUNDLE_TAMPERED,
            "chunk hash mismatch",
        )
        .with_hint("regenerate the bundle")
        .with_evidence("offset=1024");
        let data = failure.data();
        assert_eq!(data["code"], "REMOTE_BUNDLE_TAMPERED");
        assert_eq!(data["retryable"], false);
        assert_eq!(data["hint"], "regenerate the bundle");
        assert_eq!(data["evidence"], "offset=1024");
        assert_eq!(data["tool"], "remote_integrate");
        assert!(
            failure
                .to_string()
                .starts_with("error[REMOTE_BUNDLE_TAMPERED]")
        );
        let wrapped: anyhow::Error = failure.into();
        let rpc_data = failure_data(&wrapped).unwrap();
        assert_eq!(rpc_data["code"], "REMOTE_BUNDLE_TAMPERED");
    }

    #[test]
    fn rejects_unsafe_project_and_session_ids_when_creating_remote_worktrees() {
        let project = repo();
        let data = TempDir::new().unwrap();
        let (_dir, bundle, remote_head) = bundle_from(project.path(), "main");
        let imported = import_bundle(
            project.path(),
            &bundle,
            &remote_head,
            None,
            "session-1",
            "import-1",
            true,
        )
        .unwrap();
        for (project_id, session_id) in [
            ("../escape", "session-1"),
            ("project-1", "../escape"),
            ("project-1", "session/escape"),
            ("project-1", ".hidden"),
        ] {
            let error = create_remote_worktree(
                project.path(),
                data.path(),
                project_id,
                session_id,
                "import-1",
                &imported.imported_ref,
            )
            .unwrap_err();
            assert_eq!(error.code(), "REMOTE_BUNDLE_IMPORT_FAILED");
        }
    }

    #[test]
    fn remove_remote_worktree_surfaces_failures_instead_of_swallowing_them() {
        let project = repo();
        let data = TempDir::new().unwrap();
        let bogus = data.path().join("remote-not-a-worktree");
        std::fs::create_dir_all(&bogus).unwrap();
        std::fs::write(bogus.join("file.txt"), "x").unwrap();
        let error = remove_remote_worktree(
            project.path(),
            &bogus,
            "verlinpark/session-1--remote-import-1",
        )
        .unwrap_err();
        assert_eq!(error.code(), "REMOTE_BUNDLE_IMPORT_FAILED");
        assert!(error.to_string().contains("remote cleanup failed"));
        // Non-remote branches or paths are rejected without touching Git.
        let error = remove_remote_worktree(project.path(), &bogus, "refs/heads/main").unwrap_err();
        assert!(error.to_string().contains("non-remote branch"));
    }

    #[test]
    fn bounded_local_git_times_out_and_caps_output() {
        let mut sleeper = Command::new("/bin/sh");
        sleeper.args(["-c", "sleep 30"]);
        let started = std::time::Instant::now();
        let error = run_bounded_process(
            sleeper,
            Duration::from_millis(150),
            1024,
            1024,
            "test sleeper",
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("timed out"), "{error:#}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "timeout must kill the process group promptly"
        );

        let mut noisy = Command::new("/bin/sh");
        noisy.args(["-c", "printf '%0100d' 0"]);
        let output =
            run_bounded_process(noisy, Duration::from_secs(5), 16, 16, "test noisy").unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout.len(), 16);
        assert!(output.stdout_truncated);
        assert!(!output.stderr_truncated);
    }

    #[test]
    fn sweeps_orphan_import_refs_bundles_and_worktrees_with_bounds() {
        let project = repo();
        let data = TempDir::new().unwrap();
        let (_dir, bundle, remote_head) = bundle_from(project.path(), "main");
        let orphan = import_bundle(
            project.path(),
            &bundle,
            &remote_head,
            None,
            "session-1",
            "import-orphan",
            true,
        )
        .unwrap();
        let kept = import_bundle(
            project.path(),
            &bundle,
            &remote_head,
            None,
            "session-1",
            "import-kept",
            true,
        )
        .unwrap();
        let worktree = create_remote_worktree(
            project.path(),
            data.path(),
            "project-1",
            "session-1",
            "import-orphan",
            &orphan.imported_ref,
        )
        .unwrap();
        let bundle_dir = data.path().join("tmp/remote-bundles");
        std::fs::create_dir_all(&bundle_dir).unwrap();
        let stale_bundle = bundle_dir.join("stale.bundle");
        std::fs::write(&stale_bundle, b"bundle").unwrap();
        let protected = std::collections::HashSet::from([kept.imported_ref.clone()]);
        let removed_refs = sweep_orphan_import_refs(project.path(), &protected, 0, 10).unwrap();
        assert_eq!(removed_refs, 1);
        assert!(!import_ref_exists(project.path(), &orphan.imported_ref));
        assert!(import_ref_exists(project.path(), &kept.imported_ref));
        let removed_bundles = sweep_stale_remote_bundles(data.path(), 0, 10).unwrap();
        assert_eq!(removed_bundles, 1);
        assert!(!stale_bundle.exists());

        let protected_branches = std::collections::HashSet::from([worktree.branch.clone()]);
        let removed = sweep_orphan_remote_worktrees(
            project.path(),
            data.path(),
            "project-1",
            &protected_branches,
            0,
            10,
        )
        .unwrap();
        assert_eq!(removed, 0, "protected retry worktree must stay");
        assert!(worktree.path.exists());
        let removed = sweep_orphan_remote_worktrees(
            project.path(),
            data.path(),
            "project-1",
            &std::collections::HashSet::new(),
            0,
            10,
        )
        .unwrap();
        assert_eq!(removed, 1);
        assert!(!worktree.path.exists());
    }

    #[test]
    fn bundle_heads_parse_and_ignore_malformed_lines() {
        let heads = parse_bundle_heads(
            "0123456789012345678901234567890123456789 refs/heads/main\n\
             not-a-hash refs/heads/x\n",
        );
        assert_eq!(heads.len(), 1);
        assert_eq!(heads[0].reference, "refs/heads/main");
    }
}
