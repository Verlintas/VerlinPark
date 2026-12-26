//! Durable process supervisor.
//!
//! Long-lived processes (dev servers, watchers, one-off slow builds) are owned
//! by the daemon rather than by one provider run. A `supervised_processes` row
//! records the immutable spawn description, the process identity evidence, the
//! lifecycle state, and a daemon-owned bounded log. Lifecycle transitions are
//! event-backed; heartbeat, last-access, and output byte/line counters are
//! operational observation state and are updated without events.
//!
//! Restart adoption is deliberately conservative. A row is adopted only when
//! the recorded pid is still alive, its `ps` start time matches, and the child
//! environment carries the exact per-spawn nonce and command hash written at
//! spawn time. Partial evidence moves the row to `unknown`; an absent pid or a
//! reused pid moves it to `lost`. We never adopt a PID on partial evidence and
//! never restart a command automatically.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::process::CommandExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use regex::Regex;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use vp_protocol::custos::SupervisedProcessTarget;
use vp_protocol::types::{
    Event, ProcessLogsResult, ProcessStopResult, ProcessSupervisorStatus, SupervisedProcess,
};
use vp_store::Store;

use crate::tools::{ToolContext, safe_existing_path, sandboxed_command};

pub const PROCESS_STARTING_EVENT: &str = "process.starting";
pub const PROCESS_STARTED_EVENT: &str = "process.started";
pub const PROCESS_ADOPTED_EVENT: &str = "process.adopted";
pub const PROCESS_RESTARTING_EVENT: &str = "process.restarting";
pub const PROCESS_RESTARTED_EVENT: &str = "process.restarted";
pub const PROCESS_RESTART_BLOCKED_EVENT: &str = "process.restart_blocked";
pub const PROCESS_EXITED_EVENT: &str = "process.exited";
pub const PROCESS_LOST_EVENT: &str = "process.lost";
pub const PROCESS_UNKNOWN_EVENT: &str = "process.unknown";
pub const PROCESS_STOPPED_EVENT: &str = "process.stopped";
pub const PROCESS_PRUNED_EVENT: &str = "process.pruned";

/// Stable machine-readable boot-restart block reasons. They are persisted on
/// the row and emitted in `process.restart_blocked`; no command output or
/// environment value is ever included.
pub const RESTART_BLOCKED_ATTEMPTS: &str = "restart_attempts_exhausted";
pub const RESTART_BLOCKED_POLICY_OFF: &str = "restart_policy_disabled";
pub const RESTART_BLOCKED_IDENTITY: &str = "identity_unverified";
pub const RESTART_BLOCKED_ENV: &str = "restart_env_unavailable";
pub const RESTART_BLOCKED_WORKTREE: &str = "restart_worktree_unavailable";
pub const RESTART_BLOCKED_CWD: &str = "restart_cwd_unavailable";
pub const RESTART_BLOCKED_START: &str = "restart_spawn_failed";

const MAX_ENV_FILE_BYTES: u64 = 64 * 1024;

/// Per-session active-process cap. It matches the historical per-worktree cap.
pub const MAX_PROCESSES_PER_SESSION: u32 = 8;
pub const MAX_COMMAND_BYTES: usize = 16_384;
pub const MAX_EXPLICIT_ENV_ENTRIES: usize = 32;
pub const MAX_ENV_VALUE_BYTES: usize = 4_096;
pub const MIN_OUTPUT_BYTES: u64 = 4_096;
pub const MAX_OUTPUT_BYTES: u64 = 4 * 1024 * 1024;
pub const MIN_OUTPUT_LINES: u64 = 100;
pub const MAX_OUTPUT_LINES: u64 = 50_000;
pub const MAX_LOG_PAGE_BYTES: usize = 1024 * 1024;
pub const MAX_LOG_PAGE_LINES: usize = 20_000;
pub const MAX_LOG_READ_BYTES: usize = 8 * 1024 * 1024;

const MAX_IDLE_TTL_SECS: u64 = 86_400;
const DEFAULT_RETENTION_SECS: u64 = 86_400;
// Refresh frequently enough that a fast producer cannot grow an unbounded
// amount between output-cap checks. Rotation remains best effort because the
// child can append while the retained tail is being rewritten.
const MONITOR_INTERVAL: Duration = Duration::from_millis(100);
const REATTACH_INTERVAL: Duration = Duration::from_millis(1_000);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(2);
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(100);
const MAX_SIGNAL_NAME_CHARS: usize = 8;

const ENV_PROCESS_ID: &str = "VERLINPARK_PROCESS_ID";
const ENV_PROCESS_NONCE: &str = "VERLINPARK_PROCESS_NONCE";
const ENV_COMMAND_HASH: &str = "VERLINPARK_PROCESS_COMMAND_HASH";
const ENV_SUPERVISOR: &str = "VERLINPARK_SUPERVISED_PROCESS";

/// Immutable spawn request accepted by the supervisor. Field values are
/// validated before any row or file is created.
#[derive(Debug, Clone)]
pub struct StartSpec {
    pub command: String,
    pub name: Option<String>,
    pub cwd: Option<String>,
    pub env: BTreeMap<String, String>,
    pub idle_ttl_secs: u64,
    pub max_output_bytes: u64,
    pub max_output_lines: u64,
}

impl Default for StartSpec {
    fn default() -> Self {
        Self {
            command: String::new(),
            name: None,
            cwd: None,
            env: BTreeMap::new(),
            idle_ttl_secs: 3_600,
            max_output_bytes: 1_048_576,
            max_output_lines: 20_000,
        }
    }
}

/// Result of a bounded wait.
#[derive(Debug, Clone)]
pub struct ProcessWaitOutcome {
    pub process: SupervisedProcess,
    pub matched: bool,
    pub timed_out: bool,
    pub elapsed_ms: u64,
    pub evidence: String,
}

#[derive(Debug, Clone, Default)]
pub struct ReconcileReport {
    pub adopted: usize,
    pub lost: usize,
    pub unknown: usize,
    pub skipped_imported: usize,
    pub skipped_live: usize,
    /// Rows that entered `restarting` and were scheduled for a bounded respawn.
    /// The actual spawn is asynchronous, so this is a scheduling count.
    pub restart_scheduled: usize,
    /// Rows blocked synchronously because restart policy was off, attempts were
    /// exhausted, or identity evidence was ambiguous.
    pub restart_blocked: usize,
}

#[derive(Debug, Clone, Default)]
pub struct SweepReport {
    pub idle_stopped: usize,
    pub lost: usize,
    pub unknown: usize,
    pub pruned: usize,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
struct StopIntent {
    signal: i32,
}

/// Result of one blocking wait poll. Kept as an enum so the regex/tail work
/// happens inside spawn_blocking and only the decision returns to async code.
enum WaitPoll {
    Matched(SupervisedProcess, String),
    Terminal(SupervisedProcess, String),
    Pending(SupervisedProcess),
}

#[derive(Debug, Clone)]
struct OutputTracker {
    offset: u64,
    lines: u64,
    total_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Evidence {
    Match,
    Absent,
    PidReused,
    Partial(String),
}

#[derive(Debug, Clone)]
struct ProcessIdentity {
    start_time: Option<String>,
    argv: Vec<String>,
    nonce: Option<String>,
    command_hash: Option<String>,
}

type ChildSlot = Arc<StdMutex<Option<tokio::process::Child>>>;

#[derive(Debug, Clone)]
struct OutputRefreshResult {
    output_bytes: u64,
    output_lines: u64,
    total_output_bytes: u64,
    output_rotations: u64,
    tracker: OutputTracker,
}

pub struct ProcessSupervisor {
    store: Store,
    instance: String,
    data_dir: PathBuf,
    retention: Duration,
    children: StdMutex<HashMap<String, ChildSlot>>,
    monitored: StdMutex<HashSet<String>>,
    stop_intents: StdMutex<HashMap<String, StopIntent>>,
    output_trackers: StdMutex<HashMap<String, OutputTracker>>,
    /// Per-session start serialization so the active-process cap check and the
    /// `process.starting` insert are atomic across concurrent agents.
    start_locks: StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    #[cfg(test)]
    fail_next_started_update: std::sync::atomic::AtomicBool,
}

impl std::fmt::Debug for ProcessSupervisor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProcessSupervisor")
            .field("instance", &self.instance)
            .field("data_dir", &self.data_dir)
            .finish_non_exhaustive()
    }
}

impl ProcessSupervisor {
    pub fn new(store: Store) -> Self {
        let retention_secs = std::env::var("VERLINPARK_PROCESS_RETENTION_SECS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(DEFAULT_RETENTION_SECS)
            .clamp(60, 30 * 86_400);
        let data_dir = store.data_dir().to_path_buf();
        if let Err(error) = vp_store::paths::ensure_private_dir(&data_dir.join("processes")) {
            tracing::warn!(%error, "failed to create supervised-process directory");
        }
        Self {
            instance: store.process_owner_instance(),
            store,
            data_dir,
            retention: Duration::from_secs(retention_secs),
            children: StdMutex::new(HashMap::new()),
            monitored: StdMutex::new(HashSet::new()),
            stop_intents: StdMutex::new(HashMap::new()),
            output_trackers: StdMutex::new(HashMap::new()),
            start_locks: StdMutex::new(HashMap::new()),
            #[cfg(test)]
            fail_next_started_update: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn session_start_lock(&self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        if let Ok(mut locks) = self.start_locks.lock() {
            if let Some(lock) = locks.get(session_id) {
                return Arc::clone(lock);
            }
            let lock = Arc::new(tokio::sync::Mutex::new(()));
            locks.insert(session_id.to_string(), Arc::clone(&lock));
            return lock;
        }
        Arc::new(tokio::sync::Mutex::new(()))
    }

    pub fn instance(&self) -> &str {
        &self.instance
    }

    pub fn retention(&self) -> Duration {
        self.retention
    }

    fn process_root(&self) -> PathBuf {
        self.data_dir.join("processes")
    }

    fn managed_output_path(&self, path: &str) -> Option<PathBuf> {
        if path.is_empty() {
            return None;
        }
        let base = self.process_root().canonicalize().ok()?;
        let candidate = PathBuf::from(path).canonicalize().ok()?;
        candidate.starts_with(&base).then_some(candidate)
    }

    /// Spawn a durable, sandboxed process and return its live row immediately.
    pub async fn start(
        self: &Arc<Self>,
        session_id: &str,
        context: &ToolContext,
        spec: &StartSpec,
    ) -> Result<SupervisedProcess> {
        let session = self
            .store
            .get_session(session_id)?
            .ok_or_else(|| anyhow!("session not found: {session_id}"))?;
        if session.status == "imported" {
            bail!("imported sessions are read-only archives");
        }
        if let Some(context_session) = context.session_id.as_deref()
            && context_session != session_id
        {
            bail!("process context belongs to a different session");
        }
        let policy = self.store.get_process_policy(&session.project_id)?;
        let mut effective = spec.clone();
        let (idle_ttl_secs, max_output_bytes, max_output_lines) = policy.clamp(
            spec.idle_ttl_secs,
            spec.max_output_bytes,
            spec.max_output_lines,
        );
        effective.idle_ttl_secs = idle_ttl_secs;
        effective.max_output_bytes = max_output_bytes;
        effective.max_output_lines = max_output_lines;
        validate_start_spec(&effective)?;
        let spec = &effective;
        let start_lock = self.session_start_lock(session_id);
        let start_guard = start_lock.lock().await;
        if self.store.count_active_supervised_processes(session_id)? >= policy.max_processes {
            bail!(
                "process limit is {} per session; stop an existing process first",
                policy.max_processes
            );
        }
        let worktree = context
            .root
            .canonicalize()
            .with_context(|| format!("resolving worktree {}", context.root.display()))?;
        let cwd = match spec.cwd.as_deref() {
            Some(relative) => {
                let path = safe_existing_path(&worktree, relative)?;
                if !path.is_dir() {
                    bail!("cwd must be a directory: {relative}");
                }
                path
            }
            None => worktree.clone(),
        };
        let id = format!("psup_{}", &Uuid::now_v7().simple().to_string()[..12]);
        let nonce = Uuid::now_v7().simple().to_string();
        let started_at = vp_protocol::now_rfc3339();
        let process_dir = self.process_root().join(session_id).join(&id);
        vp_store::paths::ensure_private_dir(&process_dir)?;
        let output_path = process_dir.join("output.log");
        {
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&output_path)
                .context("creating supervised-process output file")?;
            vp_store::paths::ensure_private_file(&output_path)?;
            drop(file);
        }
        // Explicit environment values are operational state, not event data.
        // A 0600 sidecar lets an opted-in boot restart reconstruct the exact
        // spawn without persisting any value in SQLite or the event stream.
        write_process_env_file(&process_dir.join("env.json"), &spec.env)?;

        let name = spec
            .name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| {
                spec.command
                    .split_whitespace()
                    .next()
                    .unwrap_or("process")
                    .to_string()
            });
        if name.chars().count() > 200 {
            bail!("process name exceeds 200 characters");
        }

        let mut command = sandboxed_command(context).await?;
        command
            .stdin(Stdio::null())
            .current_dir(&cwd)
            .kill_on_drop(false);
        for (key, value) in &spec.env {
            command.env(key, value);
        }
        let env_hash = effective_env_hash(&command, &spec.env);
        let command_hash = spawn_command_hash(
            &spec.command,
            &cwd,
            &env_hash,
            context.network_allowed,
            context.restrict_home,
            context.read_jail,
            context.git_branch.as_deref(),
        );
        // The trailing `exit $?` is deliberate: it prevents the shell from
        // exec-optimizing the final command, so the supervised pid keeps the
        // reserved nonce/command-hash positional parameters for its lifetime.
        // macOS hides the environment of platform binaries from
        // KERN_PROCARGS2, so argv is the portable identity carrier; the same
        // values are also written to the environment for non-platform children.
        command
            .arg("/bin/sh")
            .arg("-c")
            .arg(format!("{}\nexit $?", spec.command))
            .arg("verlinpark-process")
            .arg(format!("--verlinpark-nonce={nonce}"))
            .arg(format!("--verlinpark-command-hash={command_hash}"));
        // Bound the file at the kernel level so a fast producer cannot grow
        // the daemon-owned log between monitor ticks. Rotation still retains
        // the newest tail when the process remains below this hard ceiling.
        let output_limit = spec.max_output_bytes.saturating_add(8 * 1024);
        unsafe {
            command.as_std_mut().pre_exec(move || {
                let limit = libc::rlimit {
                    rlim_cur: output_limit,
                    rlim_max: output_limit,
                };
                if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let mut starting = SupervisedProcess {
            id: id.clone(),
            session_id: session_id.to_string(),
            name,
            command: spec.command.clone(),
            argv: vec![
                "/bin/sh".to_string(),
                "-c".to_string(),
                spec.command.clone(),
            ],
            cwd: cwd.to_string_lossy().to_string(),
            worktree: worktree.to_string_lossy().to_string(),
            env_hash,
            command_hash: command_hash.clone(),
            state: "starting".to_string(),
            pid: None,
            pgid: None,
            nonce: nonce.clone(),
            started_at: started_at.clone(),
            process_started_at: None,
            heartbeat_at: started_at.clone(),
            finished_at: None,
            exit_code: None,
            signal: None,
            output_path: output_path.to_string_lossy().to_string(),
            output_bytes: 0,
            output_lines: 0,
            total_output_bytes: 0,
            output_rotations: 0,
            max_output_bytes: spec.max_output_bytes,
            max_output_lines: spec.max_output_lines,
            owner_instance: self.instance.clone(),
            retention_deadline: None,
            idle_ttl_secs: spec.idle_ttl_secs,
            last_access_at: started_at.clone(),
            restart_attempts: 0,
            restart_blocked_reason: None,
            detail: None,
        };
        // Write the intent row before spawning so a crash cannot leave an
        // orphan process with no durable handle. It is reconciled to `lost` on
        // restart if the spawn never completed.
        self.store.insert_supervised_process_with_event(
            session_id,
            &starting,
            PROCESS_STARTING_EVENT,
        )?;
        drop(start_guard);
        if let Err(error) = self.store.set_supervised_process_owner(
            &id,
            session_id,
            context.agent_id.as_deref(),
            context.task_id.as_deref(),
        ) {
            tracing::warn!(%error, "failed to persist supervised-process owner");
        }

        let stdout_file = OpenOptions::new()
            .append(true)
            .open(&output_path)
            .context("opening supervised-process output file")?;
        let stderr_file = stdout_file
            .try_clone()
            .context("cloning supervised-process output file")?;
        command
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file))
            .env(ENV_SUPERVISOR, "1")
            .env(ENV_PROCESS_ID, &id)
            .env(ENV_PROCESS_NONCE, &nonce)
            .env(ENV_COMMAND_HASH, &command_hash);

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                let reason = format!("spawn failed: {error}");
                starting.state = "lost".to_string();
                starting.finished_at = Some(vp_protocol::now_rfc3339());
                starting.retention_deadline = Some(self.retention_deadline());
                starting.detail = Some(reason.clone());
                if let Err(update) = self
                    .store
                    .update_supervised_process_with_event(&starting, PROCESS_LOST_EVENT)
                {
                    tracing::warn!(%update, "failed to persist spawn failure");
                }
                let _ = std::fs::remove_dir_all(&process_dir);
                return Err(anyhow!("{reason}"));
            }
        };
        let Some(pid) = child.id().map(i64::from) else {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            let _ = std::fs::remove_dir_all(&process_dir);
            bail!("supervised process has no pid");
        };
        let identity = observe_process_identity(pid as i32);
        let mut running = starting.clone();
        running.state = "running".to_string();
        running.pid = Some(pid);
        running.pgid = Some(pid);
        running.process_started_at = identity.as_ref().and_then(|value| value.start_time.clone());
        running.heartbeat_at = vp_protocol::now_rfc3339();
        running.last_access_at = running.heartbeat_at.clone();
        if identity.is_none() {
            running.detail = Some("process identity was not observable at spawn".to_string());
        }
        let started_update = {
            #[cfg(test)]
            if self
                .fail_next_started_update
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                Err(anyhow!("injected process.started update failure"))
            } else {
                self.store
                    .update_supervised_process_with_event(&running, PROCESS_STARTED_EVENT)
            }
            #[cfg(not(test))]
            {
                self.store
                    .update_supervised_process_with_event(&running, PROCESS_STARTED_EVENT)
            }
        };
        if let Err(error) = started_update {
            // Never leave a spawned, untracked child behind if durable
            // registration fails: kill the whole process group, reap the
            // direct child, and best-effort mark the intent row lost.
            let _ = kill_group(Some(pid as i32), libc::SIGKILL);
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            let mut lost = starting.clone();
            lost.state = "lost".to_string();
            lost.finished_at = Some(vp_protocol::now_rfc3339());
            lost.retention_deadline = Some(self.retention_deadline());
            lost.detail = Some(format!("recording process start failed: {error}"));
            if let Err(update) = self
                .store
                .update_supervised_process_with_event(&lost, PROCESS_LOST_EVENT)
            {
                tracing::warn!(%update, "failed to persist aborted process start");
            }
            let _ = std::fs::remove_dir_all(&process_dir);
            return Err(error.context("recording supervised-process start failed"));
        }

        let slot: ChildSlot = Arc::new(StdMutex::new(Some(child)));
        if let Ok(mut children) = self.children.lock() {
            children.insert(id.clone(), slot.clone());
        }
        if let Ok(mut trackers) = self.output_trackers.lock() {
            trackers.insert(
                id.clone(),
                OutputTracker {
                    offset: 0,
                    lines: 0,
                    total_bytes: 0,
                },
            );
        }
        self.spawn_child_monitor(running.clone(), slot);
        Ok(running)
    }

    pub fn get(&self, session_id: &str, process_id: &str) -> Result<SupervisedProcess> {
        self.store
            .get_supervised_process(session_id, process_id)?
            .ok_or_else(|| anyhow!("unknown process id: {process_id}"))
    }

    pub fn list(
        &self,
        session_id: &str,
        include_finished: bool,
        limit: u32,
    ) -> Result<Vec<SupervisedProcess>> {
        self.store
            .list_supervised_processes(session_id, include_finished, limit)
    }

    pub fn active_count(&self, session_id: &str) -> Result<u32> {
        self.store.count_active_supervised_processes(session_id)
    }

    pub fn policy_for_session(&self, session_id: &str) -> vp_protocol::types::ProcessPolicy {
        self.store
            .get_session(session_id)
            .ok()
            .flatten()
            .and_then(|session| self.store.get_process_policy(&session.project_id).ok())
            .unwrap_or_default()
    }

    /// Send a signal to the process group without declaring a stop intent. The
    /// monitor records a natural exit as `exited`; use [`Self::stop`] when the
    /// operator intent is a stop.
    pub fn signal(&self, session_id: &str, process_id: &str, name: &str) -> Result<bool> {
        let row = self.get(session_id, process_id)?;
        if is_terminal(&row.state) {
            return Ok(false);
        }
        self.ensure_signal_evidence(&row)?;
        let signal = parse_signal(name)?;
        let pid = row.pgid.or(row.pid);
        Ok(kill_group(pid.map(|value| value as i32), signal))
    }

    fn child_owned(&self, process_id: &str) -> bool {
        self.children
            .lock()
            .map(|children| children.contains_key(process_id))
            .unwrap_or(false)
    }

    /// Explicit signals are only allowed on a process this daemon spawned or a
    /// process whose full restart identity still matches. Unknown/partial rows
    /// are never signaled.
    fn ensure_signal_evidence(&self, row: &SupervisedProcess) -> Result<()> {
        if self.child_owned(&row.id) {
            return Ok(());
        }
        match verify_row_identity(row) {
            Evidence::Match => Ok(()),
            Evidence::Absent => bail!(
                "process {} is already gone; its exit status is not observable",
                row.id
            ),
            Evidence::PidReused => bail!(
                "refusing to signal process {}: its pid was reused by another process",
                row.id
            ),
            Evidence::Partial(reason) => bail!(
                "refusing to signal process {}: identity evidence is incomplete ({reason})",
                row.id
            ),
        }
    }

    /// Mark operator/agent access for the idle TTL. This is telemetry only.
    pub fn touch(&self, row: &mut SupervisedProcess) {
        row.last_access_at = vp_protocol::now_rfc3339();
        if let Err(error) = self.store.record_supervised_process_telemetry(row) {
            tracing::debug!(%error, process_id = %row.id, "failed to record process access");
        }
    }

    pub fn read_logs(
        &self,
        session_id: &str,
        process_id: &str,
        offset: Option<u64>,
        max_bytes: Option<u32>,
        max_lines: Option<u32>,
        from_end: bool,
    ) -> Result<ProcessLogsResult> {
        let mut row = self.get(session_id, process_id)?;
        self.touch(&mut row);
        let max_bytes = max_bytes
            .map(|value| value as usize)
            .unwrap_or(65_536)
            .clamp(1, MAX_LOG_PAGE_BYTES);
        let max_lines = max_lines
            .map(|value| value as usize)
            .unwrap_or(MAX_LOG_PAGE_LINES)
            .clamp(1, MAX_LOG_PAGE_LINES);
        let mut bytes = Vec::new();
        let mut file_len = 0usize;
        if let Some(path) = self.managed_output_path(&row.output_path)
            && let Ok(mut file) = File::open(&path)
        {
            file_len = file.metadata().map(|meta| meta.len() as usize).unwrap_or(0);
            if file_len > MAX_LOG_READ_BYTES {
                let start = file_len - MAX_LOG_READ_BYTES;
                let _ = file.seek(SeekFrom::Start(start as u64));
                let mut bounded = Vec::new();
                file.take(MAX_LOG_READ_BYTES as u64)
                    .read_to_end(&mut bounded)?;
                bytes = bounded;
            } else {
                file.read_to_end(&mut bytes)?;
            }
        }
        if bytes.is_empty() {
            return Ok(ProcessLogsResult {
                session_id: session_id.to_string(),
                process_id: process_id.to_string(),
                state: row.state,
                content: String::new(),
                offset: 0,
                next_offset: 0,
                total_bytes: row.output_bytes,
                eof: true,
                truncated: false,
                rotated: row.output_rotations > 0,
            });
        }
        let start = if from_end {
            let requested = offset
                .map(|value| value as usize)
                .unwrap_or(max_bytes)
                .clamp(1, MAX_LOG_READ_BYTES);
            let candidate = bytes.len().saturating_sub(requested);
            let aligned = line_aligned_start(&bytes, candidate);
            if aligned < bytes.len() {
                aligned
            } else {
                candidate
            }
        } else {
            offset.unwrap_or(0).min(bytes.len() as u64) as usize
        };
        let (content, end, truncated) = take_log_page(&bytes[start..], max_bytes, max_lines);
        let next_offset = if from_end {
            bytes.len()
        } else {
            start.saturating_add(end)
        };
        Ok(ProcessLogsResult {
            session_id: session_id.to_string(),
            process_id: process_id.to_string(),
            state: row.state,
            content,
            offset: start as u64,
            next_offset: next_offset as u64,
            total_bytes: file_len as u64,
            eof: next_offset >= bytes.len(),
            truncated,
            rotated: row.output_rotations > 0,
        })
    }

    /// Explicit stop: SIGTERM to the process group, bounded wait, then SIGKILL.
    /// No command is ever restarted.
    pub async fn stop(
        &self,
        session_id: &str,
        process_id: &str,
        signal: Option<&str>,
        grace_secs: Option<u64>,
        reason: &str,
    ) -> Result<ProcessStopResult> {
        let session = self
            .store
            .get_session(session_id)?
            .ok_or_else(|| anyhow!("session not found: {session_id}"))?;
        if session.status == "imported" {
            bail!("imported sessions are read-only archives");
        }
        let mut row = self.get(session_id, process_id)?;
        if is_terminal(&row.state) {
            return Ok(ProcessStopResult {
                forced: row.signal == Some(libc::SIGKILL),
                process: row,
                waited_ms: 0,
            });
        }
        self.ensure_signal_evidence(&row)?;
        let signal = parse_signal(signal.unwrap_or("TERM"))?;
        let grace = Duration::from_secs(grace_secs.unwrap_or(5).clamp(1, 30));
        let pid = row
            .pgid
            .or(row.pid)
            .ok_or_else(|| anyhow!("process {process_id} has no pgid or pid"))?;
        self.persist_stop_intent(&row, signal, reason)?;
        self.set_stop_intent(process_id, signal);
        let started = Instant::now();
        let sent = kill_group(Some(pid as i32), signal);
        row.detail = Some(reason.to_string());
        let mut forced = signal == libc::SIGKILL;
        let mut terminal = wait_for_terminal(&self.store, session_id, process_id, grace).await?;
        if !terminal && !forced {
            self.set_stop_intent(process_id, libc::SIGKILL);
            kill_group(Some(pid as i32), libc::SIGKILL);
            forced = true;
            terminal =
                wait_for_terminal(&self.store, session_id, process_id, Duration::from_secs(2))
                    .await?;
        }
        let mut final_row = self.get(session_id, process_id)?;
        if !terminal {
            // The kill could not be confirmed. Do not pretend the process is
            // stopped; report the observed state and let the monitor resolve it.
            bail!(
                "process {process_id} did not stop within the bounded deadline; sent={sent} forced={forced} state={}",
                final_row.state
            );
        }
        if final_row.state == "stopped" {
            final_row.detail = Some(reason.to_string());
        }
        Ok(ProcessStopResult {
            forced,
            process: final_row,
            waited_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// Async helper: move blocking SQLite/log reads off the Tokio worker.
    pub async fn get_async(
        self: &Arc<Self>,
        session_id: &str,
        process_id: &str,
    ) -> Result<SupervisedProcess> {
        let supervisor = Arc::clone(self);
        let session_id = session_id.to_string();
        let process_id = process_id.to_string();
        tokio::task::spawn_blocking(move || supervisor.get(&session_id, &process_id))
            .await
            .map_err(|error| anyhow!("process lookup task failed: {error}"))?
    }

    /// Async helper: move blocking log reads off the Tokio worker.
    pub async fn read_logs_async(
        self: &Arc<Self>,
        session_id: &str,
        process_id: &str,
        offset: Option<u64>,
        max_bytes: Option<u32>,
        max_lines: Option<u32>,
        from_end: bool,
    ) -> Result<ProcessLogsResult> {
        let supervisor = Arc::clone(self);
        let session_id = session_id.to_string();
        let process_id = process_id.to_string();
        tokio::task::spawn_blocking(move || {
            supervisor.read_logs(
                &session_id,
                &process_id,
                offset,
                max_bytes,
                max_lines,
                from_end,
            )
        })
        .await
        .map_err(|error| anyhow!("process log read task failed: {error}"))?
    }

    /// Bounded wait for exit or a regex log match.
    pub async fn wait(
        self: &Arc<Self>,
        session_id: &str,
        process_id: &str,
        timeout_secs: u64,
        pattern: Option<&Regex>,
    ) -> Result<ProcessWaitOutcome> {
        let timeout_secs = timeout_secs.clamp(1, 3_600);
        let started = Instant::now();
        let deadline = started + Duration::from_secs(timeout_secs);
        loop {
            let supervisor = Arc::clone(self);
            let session = session_id.to_string();
            let id = process_id.to_string();
            let pattern_owned = pattern.cloned();
            let poll = tokio::task::spawn_blocking(move || -> Result<WaitPoll> {
                let row = supervisor.get(&session, &id)?;
                let match_tail = pattern_owned.as_ref().map(|pattern| {
                    let tail = supervisor.tail_text(&row, 256 * 1024);
                    (pattern.is_match(&tail), tail)
                });
                if let Some((true, tail)) = match_tail {
                    return Ok(WaitPoll::Matched(row, tail));
                }
                if is_terminal(&row.state) {
                    let evidence = supervisor.tail_text(&row, 4_000);
                    return Ok(WaitPoll::Terminal(row, evidence));
                }
                Ok(WaitPoll::Pending(row))
            })
            .await
            .map_err(|error| anyhow!("process wait poll task failed: {error}"))??;
            match poll {
                WaitPoll::Matched(mut row, tail) => {
                    self.touch(&mut row);
                    return Ok(ProcessWaitOutcome {
                        process: row,
                        matched: true,
                        timed_out: false,
                        elapsed_ms: started.elapsed().as_millis() as u64,
                        evidence: tail.chars().take(4_000).collect(),
                    });
                }
                WaitPoll::Terminal(mut row, evidence) => {
                    self.touch(&mut row);
                    return Ok(ProcessWaitOutcome {
                        process: row,
                        matched: false,
                        timed_out: false,
                        elapsed_ms: started.elapsed().as_millis() as u64,
                        evidence,
                    });
                }
                WaitPoll::Pending(mut row) => {
                    if Instant::now() >= deadline {
                        self.touch(&mut row);
                        return Ok(ProcessWaitOutcome {
                            process: row,
                            matched: false,
                            timed_out: true,
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            evidence: String::new(),
                        });
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn tail_text(&self, row: &SupervisedProcess, max_bytes: usize) -> String {
        let Some(path) = self.managed_output_path(&row.output_path) else {
            return String::new();
        };
        let Ok(metadata) = std::fs::metadata(&path) else {
            return String::new();
        };
        let len = metadata.len();
        let start = len.saturating_sub(max_bytes as u64);
        let Ok(mut file) = File::open(&path) else {
            return String::new();
        };
        if file.seek(SeekFrom::Start(start)).is_err() {
            return String::new();
        }
        let mut bytes = Vec::new();
        if file.take(max_bytes as u64).read_to_end(&mut bytes).is_err() {
            return String::new();
        }
        String::from_utf8_lossy(&bytes).to_string()
    }

    /// Reconcile unfinished rows after a daemon restart. Adoption requires the
    /// full identity tuple; partial evidence is `unknown`, absent/reused is
    /// `lost`. Imported archive sessions are never touched.
    pub async fn reconcile(self: &Arc<Self>) -> Result<ReconcileReport> {
        let mut report = ReconcileReport::default();
        let rows = self.store.list_unfinished_supervised_processes()?;
        for mut row in rows {
            if self.is_monitored(&row.id) {
                report.skipped_live += 1;
                continue;
            }
            let session = match self.store.get_session(&row.session_id)? {
                Some(session) => session,
                None => {
                    self.finalize_unobserved(&mut row, "lost", "session no longer exists")?;
                    report.lost += 1;
                    continue;
                }
            };
            if session.status == "imported" {
                report.skipped_imported += 1;
                continue;
            }
            if let Some(signal) = self.durable_stop_signal(&row) {
                // A stop marker survives a daemon crash between signaling and
                // the monitor's terminal write. Never restart such a row.
                let evidence = verify_row_identity(&row);
                if matches!(evidence, Evidence::Match) {
                    let pid = row.pgid.or(row.pid).map(|pid| pid as i32);
                    let _ = kill_group(pid, signal);
                    row.detail =
                        Some("stop intent recovered; awaiting confirmed process exit".into());
                    self.spawn_reattach_monitor(row.clone());
                    report.adopted += 1;
                    continue;
                }
                row.state = "unknown".to_string();
                row.heartbeat_at = vp_protocol::now_rfc3339();
                row.detail = Some(match evidence {
                    Evidence::Absent | Evidence::PidReused =>
                        "stop intent found after process disappearance; termination cause is unverified".into(),
                    _ => "stop intent found but process termination could not be verified".into(),
                });
                self.store
                    .update_supervised_process_with_event(&row, PROCESS_UNKNOWN_EVENT)?;
                report.unknown += 1;
                continue;
            }
            let policy = self.store.get_process_policy(&session.project_id)?;
            if row.state == "restarting" {
                // The daemon stopped during a bounded restart window. Continue
                // only if the project still opts in; otherwise block instead of
                // silently respawning after a policy change.
                if policy.restart_on_boot {
                    if self.schedule_boot_restart(row, &policy, false)? {
                        report.restart_scheduled += 1;
                    } else {
                        report.restart_blocked += 1;
                    }
                } else {
                    self.block_restart(
                        &mut row,
                        RESTART_BLOCKED_POLICY_OFF,
                        "restart policy was disabled before the retry window closed",
                    )?;
                    report.restart_blocked += 1;
                }
                continue;
            }
            if row.state == "unknown" {
                report.unknown += 1;
                continue;
            }
            if row.pid.is_none() {
                if row.state == "running" && policy.restart_on_boot {
                    if self.schedule_boot_restart(row, &policy, false)? {
                        report.restart_scheduled += 1;
                    } else {
                        report.restart_blocked += 1;
                    }
                } else {
                    self.finalize_unobserved(&mut row, "lost", "process never recorded a pid")?;
                    report.lost += 1;
                }
                continue;
            }
            match verify_row_identity(&row) {
                Evidence::Match => {
                    let identity = row.pid.and_then(|pid| observe_process_identity(pid as i32));
                    row.state = "running".to_string();
                    row.owner_instance = self.instance.clone();
                    row.process_started_at = identity
                        .as_ref()
                        .and_then(|value| value.start_time.clone())
                        .or_else(|| row.process_started_at.clone());
                    row.heartbeat_at = vp_protocol::now_rfc3339();
                    row.detail = Some("adopted after daemon restart".to_string());
                    self.store
                        .update_supervised_process_with_event(&row, PROCESS_ADOPTED_EVENT)?;
                    self.spawn_reattach_monitor(row.clone());
                    report.adopted += 1;
                }
                Evidence::Absent => {
                    if policy.restart_on_boot {
                        if self.schedule_boot_restart(row, &policy, false)? {
                            report.restart_scheduled += 1;
                        } else {
                            report.restart_blocked += 1;
                        }
                    } else {
                        self.finalize_unobserved(
                            &mut row,
                            "lost",
                            "process was already gone at daemon restart; exit status is not observable",
                        )?;
                        report.lost += 1;
                    }
                }
                Evidence::PidReused => {
                    if policy.restart_on_boot {
                        // The recorded pid now belongs to an unrelated process;
                        // the original child is definitively gone, so a fresh
                        // nonce is safe.
                        if self.schedule_boot_restart(row, &policy, false)? {
                            report.restart_scheduled += 1;
                        } else {
                            report.restart_blocked += 1;
                        }
                    } else {
                        self.finalize_unobserved(
                            &mut row,
                            "lost",
                            "pid was reused; refusing to adopt the new process",
                        )?;
                        report.lost += 1;
                    }
                }
                Evidence::Partial(reason) => {
                    if policy.restart_on_boot {
                        let detail = format!(
                            "refusing to restart over ambiguous identity evidence: {reason}"
                        );
                        self.block_restart(&mut row, RESTART_BLOCKED_IDENTITY, &detail)?;
                        report.restart_blocked += 1;
                    } else {
                        row.state = "unknown".to_string();
                        row.owner_instance = self.instance.clone();
                        row.heartbeat_at = vp_protocol::now_rfc3339();
                        row.detail = Some(reason);
                        self.store
                            .update_supervised_process_with_event(&row, PROCESS_UNKNOWN_EVENT)?;
                        self.spawn_reattach_monitor(row.clone());
                        report.unknown += 1;
                    }
                }
            }
        }
        Ok(report)
    }

    /// Enter `restarting` and schedule one bounded respawn attempt. Returns
    /// `true` when a task was scheduled, `false` when the row is blocked
    /// immediately (policy off or attempts exhausted). The caller must never
    /// interpret `false` as success.
    fn schedule_boot_restart(
        self: &Arc<Self>,
        mut row: SupervisedProcess,
        policy: &vp_protocol::types::ProcessPolicy,
        explicit: bool,
    ) -> Result<bool> {
        if !policy.restart_on_boot && !explicit {
            self.block_restart(
                &mut row,
                RESTART_BLOCKED_POLICY_OFF,
                "boot restart is disabled by the project process policy",
            )?;
            return Ok(false);
        }
        if row.restart_attempts >= policy.restart_max_attempts {
            let detail = format!(
                "boot restart attempts exhausted ({}/{}); the row will not be respawned",
                row.restart_attempts, policy.restart_max_attempts
            );
            self.block_restart(&mut row, RESTART_BLOCKED_ATTEMPTS, &detail)?;
            return Ok(false);
        }
        row.restart_attempts = row.restart_attempts.saturating_add(1);
        row.state = "restarting".to_string();
        row.pid = None;
        row.pgid = None;
        row.owner_instance = self.instance.clone();
        row.heartbeat_at = vp_protocol::now_rfc3339();
        row.restart_blocked_reason = None;
        row.finished_at = None;
        row.detail = Some(if explicit {
            format!(
                "explicit restart requested (attempt {}/{})",
                row.restart_attempts, policy.restart_max_attempts
            )
        } else {
            format!(
                "boot restart scheduled (attempt {}/{})",
                row.restart_attempts, policy.restart_max_attempts
            )
        });
        self.store
            .update_supervised_process_with_event(&row, PROCESS_RESTARTING_EVENT)?;
        let supervisor = Arc::clone(self);
        let policy = policy.clone();
        tokio::spawn(async move {
            supervisor.run_boot_restart(row, policy, explicit).await;
        });
        Ok(true)
    }

    /// Bounded asynchronous restart loop. It never runs in the daemon's startup
    /// critical path, never restarts a row that an operator stopped while the
    /// backoff was running, and stops permanently once attempts are exhausted.
    async fn run_boot_restart(
        self: Arc<Self>,
        mut row: SupervisedProcess,
        policy: vp_protocol::types::ProcessPolicy,
        explicit: bool,
    ) {
        loop {
            let delay = policy.restart_backoff(row.restart_attempts);
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let current = match self.store.get_supervised_process(&row.session_id, &row.id) {
                Ok(Some(current)) => current,
                Ok(None) => return,
                Err(error) => {
                    tracing::warn!(%error, process_id = %row.id, "failed to reload restart row");
                    return;
                }
            };
            if current.state != "restarting" || current.restart_attempts != row.restart_attempts {
                // An operator stop/prune or another reconciler won the race.
                return;
            }
            match self.respawn_boot_row(&current).await {
                Ok(restarted) => {
                    tracing::info!(
                        process_id = %restarted.id,
                        attempt = restarted.restart_attempts,
                        "restarted supervised process after daemon boot"
                    );
                    return;
                }
                Err((reason, message)) => {
                    if current.restart_attempts >= policy.restart_max_attempts {
                        let mut blocked = current;
                        if let Err(error) = self.block_restart(&mut blocked, &reason, &message) {
                            tracing::warn!(%error, "failed to persist blocked restart row");
                        }
                        return;
                    }
                    row = current;
                    row.restart_attempts = row.restart_attempts.saturating_add(1);
                    row.state = "restarting".to_string();
                    row.heartbeat_at = vp_protocol::now_rfc3339();
                    row.detail = Some(if explicit {
                        format!(
                            "explicit restart attempt failed ({reason}); retrying ({}/{})",
                            row.restart_attempts, policy.restart_max_attempts
                        )
                    } else {
                        format!(
                            "boot restart attempt failed ({reason}); retrying ({}/{})",
                            row.restart_attempts, policy.restart_max_attempts
                        )
                    });
                    if let Err(error) = self
                        .store
                        .update_supervised_process_with_event(&row, PROCESS_RESTARTING_EVENT)
                    {
                        tracing::warn!(%error, "failed to record restart retry");
                        return;
                    }
                }
            }
        }
    }

    fn block_restart(&self, row: &mut SupervisedProcess, reason: &str, detail: &str) -> Result<()> {
        let now = vp_protocol::now_rfc3339();
        row.state = "blocked".to_string();
        row.pid = None;
        row.pgid = None;
        row.heartbeat_at = now.clone();
        row.finished_at = Some(now);
        row.retention_deadline = Some(self.retention_deadline());
        row.restart_blocked_reason = Some(reason.to_string());
        row.detail = Some(bounded_reason(detail));
        self.store
            .update_supervised_process_with_event(row, PROCESS_RESTART_BLOCKED_EVENT)?;
        Ok(())
    }

    /// Explicit operator retry for a row that is not live. This is not a
    /// hidden restart path: it requires confirmation, refuses `running`,
    /// `starting`, `restarting`, and ambiguous `unknown` rows, resets the
    /// attempt counter, and still goes through the same env/cwd/identity checks
    /// and bounded retry loop. It may run even when `restart_on_boot` is off
    /// because the operator asked for this row explicitly.
    pub fn request_restart(
        self: &Arc<Self>,
        session_id: &str,
        process_id: &str,
        confirmed: bool,
    ) -> Result<vp_protocol::types::ProcessRestartResult> {
        if !confirmed {
            bail!("process restart requires explicit confirmation");
        }
        let mut row = self.get(session_id, process_id)?;
        if matches!(row.state.as_str(), "starting" | "running" | "restarting") {
            bail!("refusing to restart {} while it is {}", row.id, row.state);
        }
        if row.state == "unknown" {
            match verify_row_identity(&row) {
                Evidence::Absent | Evidence::PidReused => {}
                Evidence::Match => bail!(
                    "refusing to restart {}: its original process is still alive",
                    row.id
                ),
                Evidence::Partial(_) => bail!(
                    "refusing to restart {}: identity evidence is incomplete",
                    row.id
                ),
            }
        }
        let policy = self.policy_for_session(session_id);
        if policy.restart_max_attempts == 0 {
            bail!("process restart is disabled: restart_max_attempts is 0");
        }
        row.restart_attempts = 0;
        row.restart_blocked_reason = None;
        row.finished_at = None;
        let scheduled = self.schedule_boot_restart(row.clone(), &policy, true)?;
        let row = self.get(session_id, process_id)?;
        Ok(vp_protocol::types::ProcessRestartResult {
            detail: if scheduled {
                "explicit restart scheduled".to_string()
            } else {
                "explicit restart was blocked by policy".to_string()
            },
            process: row,
            scheduled,
        })
    }

    /// CUSTOS `RPR-07`: restart one exact supervised process only when the
    /// project policy explicitly enables `restart_on_boot`. Unlike the
    /// operator-owned explicit retry, this path never resets the attempt
    /// counter and never overrides a disabled policy.
    pub fn request_custos_restart(
        self: &Arc<Self>,
        target: &SupervisedProcessTarget,
    ) -> Result<vp_protocol::types::ProcessRestartResult> {
        let mut row = self.get(&target.session_id, &target.process_id)?;
        if row.state != target.state || row.command_hash != target.command_hash {
            bail!(
                "supervised process {} no longer matches the action target",
                target.process_id
            );
        }
        let session = self
            .store
            .get_session(&target.session_id)?
            .ok_or_else(|| anyhow!("session not found: {}", target.session_id))?;
        if session.status == "imported" {
            bail!("imported sessions are read-only archives");
        }
        let policy = self.policy_for_session(&target.session_id);
        if !policy.restart_on_boot {
            bail!("restart_on_boot is disabled by the project process policy");
        }
        if policy.restart_max_attempts == 0 {
            bail!("process restart is disabled: restart_max_attempts is 0");
        }
        if matches!(row.state.as_str(), "starting" | "running" | "restarting") {
            bail!("refusing to restart {} while it is {}", row.id, row.state);
        }
        if row.state == "unknown" {
            match verify_row_identity(&row) {
                Evidence::Absent | Evidence::PidReused => {}
                Evidence::Match => bail!(
                    "refusing to restart {}: its original process is still alive",
                    row.id
                ),
                Evidence::Partial(reason) => bail!(
                    "refusing to restart {}: identity evidence is incomplete: {reason}",
                    row.id
                ),
            }
        }
        if row.restart_attempts >= policy.restart_max_attempts {
            bail!(
                "restart attempts exhausted ({}/{}); the row will not be respawned",
                row.restart_attempts,
                policy.restart_max_attempts
            );
        }
        let scheduled = self.schedule_boot_restart(row.clone(), &policy, true)?;
        row = self.get(&target.session_id, &target.process_id)?;
        Ok(vp_protocol::types::ProcessRestartResult {
            detail: if scheduled {
                "CUSTOS restart scheduled".to_string()
            } else {
                "CUSTOS restart was blocked by policy".to_string()
            },
            process: row,
            scheduled,
        })
    }

    /// Reconstruct the original spawn under the current sandbox/policy and
    /// replace the row identity with a fresh nonce. The explicit environment
    /// comes only from the 0600 sidecar; values never enter SQLite or events.
    async fn respawn_boot_row(
        self: &Arc<Self>,
        row: &SupervisedProcess,
    ) -> std::result::Result<SupervisedProcess, (String, String)> {
        let session = self
            .store
            .get_session(&row.session_id)
            .map_err(|error| {
                (
                    RESTART_BLOCKED_WORKTREE.to_string(),
                    format!("restart session lookup failed: {error}"),
                )
            })?
            .ok_or_else(|| {
                (
                    RESTART_BLOCKED_WORKTREE.to_string(),
                    "restart session no longer exists".to_string(),
                )
            })?;
        if session.status == "imported" {
            return Err((
                RESTART_BLOCKED_POLICY_OFF.to_string(),
                "imported sessions are read-only archives".to_string(),
            ));
        }
        let project = self
            .store
            .get_project(&session.project_id)
            .map_err(|error| {
                (
                    RESTART_BLOCKED_WORKTREE.to_string(),
                    format!("restart project lookup failed: {error}"),
                )
            })?
            .ok_or_else(|| {
                (
                    RESTART_BLOCKED_WORKTREE.to_string(),
                    "restart project no longer exists".to_string(),
                )
            })?;
        let env_path = self.process_env_path(&row.session_id, &row.id);
        let env = read_process_env_file(&env_path).map_err(|error| {
            (
                RESTART_BLOCKED_ENV.to_string(),
                format!("restart environment sidecar is unavailable: {error}"),
            )
        })?;
        let worktree = PathBuf::from(&row.worktree)
            .canonicalize()
            .map_err(|error| {
                (
                    RESTART_BLOCKED_WORKTREE.to_string(),
                    format!("restart worktree is unavailable: {error}"),
                )
            })?;
        if !worktree.is_dir() {
            return Err((
                RESTART_BLOCKED_WORKTREE.to_string(),
                "restart worktree is not a directory".to_string(),
            ));
        }
        let cwd = PathBuf::from(&row.cwd).canonicalize().map_err(|error| {
            (
                RESTART_BLOCKED_CWD.to_string(),
                format!("restart cwd is unavailable: {error}"),
            )
        })?;
        if !cwd.starts_with(&worktree) || !cwd.is_dir() {
            return Err((
                RESTART_BLOCKED_CWD.to_string(),
                "restart cwd is outside the worktree or not a directory".to_string(),
            ));
        }
        let output_path = if row.output_path.trim().is_empty() {
            let dir = self.process_root().join(&row.session_id).join(&row.id);
            vp_store::paths::ensure_private_dir(&dir).map_err(|error| {
                (
                    RESTART_BLOCKED_START.to_string(),
                    format!("restart output directory failed: {error}"),
                )
            })?;
            self.managed_output_path(&dir.join("output.log").to_string_lossy())
                .unwrap_or_else(|| dir.join("output.log"))
        } else {
            // Never trust a stored path on respawn: it must resolve under the
            // daemon-owned process root, matching the confinement used by log
            // reads. A tampered/out-of-tree path blocks without creating dirs.
            self.managed_output_path(&row.output_path).ok_or_else(|| {
                (
                    RESTART_BLOCKED_START.to_string(),
                    "restart output path is outside the managed process root".to_string(),
                )
            })?
        };
        if let Some(parent) = output_path.parent() {
            vp_store::paths::ensure_private_dir(parent).map_err(|error| {
                (
                    RESTART_BLOCKED_START.to_string(),
                    format!("restart output directory failed: {error}"),
                )
            })?;
        }
        let shell_policy = self.store.get_shell_policy(&project.id).map_err(|error| {
            (
                RESTART_BLOCKED_START.to_string(),
                format!("restart shell policy lookup failed: {error}"),
            )
        })?;
        let mut secret_roots = crate::agent::shell_secret_roots(&self.data_dir);
        secret_roots.extend(shell_policy.read_deny.iter().map(PathBuf::from));
        let context = ToolContext {
            root: worktree.clone(),
            project_root: PathBuf::from(&project.root),
            sandbox_root: self
                .data_dir
                .join("sandbox")
                .join(&row.session_id)
                .join(format!("restart-{}", row.id)),
            secret_roots,
            network_allowed: shell_policy.network != "deny",
            home: std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default(),
            restrict_home: shell_policy.restrict_home,
            read_jail: shell_policy.read_jail,
            git_branch: session.branch.clone(),
            remote: None,
            session_id: Some(row.session_id.clone()),
            agent_id: None,
            task_id: None,
            process_supervisor: Some(Arc::clone(self)),
            test_cache: None,
        };
        let mut command = sandboxed_command(&context).await.map_err(|error| {
            (
                RESTART_BLOCKED_START.to_string(),
                format!("restart sandbox setup failed: {error}"),
            )
        })?;
        command
            .stdin(Stdio::null())
            .current_dir(&cwd)
            .kill_on_drop(false);
        for (key, value) in &env {
            command.env(key, value);
        }
        let env_hash = effective_env_hash(&command, &env);
        let nonce = Uuid::now_v7().simple().to_string();
        let command_hash = spawn_command_hash(
            &row.command,
            &cwd,
            &env_hash,
            context.network_allowed,
            context.restrict_home,
            context.read_jail,
            context.git_branch.as_deref(),
        );
        command
            .arg("/bin/sh")
            .arg("-c")
            .arg(format!("{}\nexit $?", row.command))
            .arg("verlinpark-process")
            .arg(format!("--verlinpark-nonce={nonce}"))
            .arg(format!("--verlinpark-command-hash={command_hash}"));
        let stdout_file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(&output_path)
            .map_err(|error| {
                (
                    RESTART_BLOCKED_START.to_string(),
                    format!("restart output file failed: {error}"),
                )
            })?;
        let stderr_file = stdout_file.try_clone().map_err(|error| {
            (
                RESTART_BLOCKED_START.to_string(),
                format!("restart output file clone failed: {error}"),
            )
        })?;
        command
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file))
            .env(ENV_SUPERVISOR, "1")
            .env(ENV_PROCESS_ID, &row.id)
            .env(ENV_PROCESS_NONCE, &nonce)
            .env(ENV_COMMAND_HASH, &command_hash);
        let child = command.spawn().map_err(|error| {
            (
                RESTART_BLOCKED_START.to_string(),
                format!("restart spawn failed: {error}"),
            )
        })?;
        let pid = child.id().map(i64::from);
        let pgid = pid;
        let process_started_at = pid.and_then(|pid| process_start_time(pid as i32));
        let mut restarted = row.clone();
        restarted.command_hash = command_hash.clone();
        restarted.env_hash = env_hash;
        restarted.state = "running".to_string();
        restarted.pid = pid;
        restarted.pgid = pgid;
        restarted.nonce = nonce;
        restarted.process_started_at = process_started_at;
        restarted.heartbeat_at = vp_protocol::now_rfc3339();
        restarted.last_access_at = restarted.heartbeat_at.clone();
        restarted.finished_at = None;
        restarted.exit_code = None;
        restarted.signal = None;
        restarted.owner_instance = self.instance.clone();
        restarted.retention_deadline = None;
        restarted.output_path = output_path.to_string_lossy().to_string();
        restarted.restart_blocked_reason = None;
        restarted.detail = Some(format!(
            "restarted after daemon boot (attempt {})",
            restarted.restart_attempts
        ));
        if let Err(error) = self
            .store
            .update_supervised_process_with_event(&restarted, PROCESS_RESTARTED_EVENT)
        {
            let _ = kill_group(pid.map(|value| value as i32), libc::SIGKILL);
            return Err((
                RESTART_BLOCKED_START.to_string(),
                format!("recording restart event failed: {error}"),
            ));
        }
        self.install_child(restarted.clone(), child);
        Ok(restarted)
    }

    fn process_env_path(&self, session_id: &str, process_id: &str) -> PathBuf {
        self.process_root()
            .join(session_id)
            .join(process_id)
            .join("env.json")
    }

    fn install_child(self: &Arc<Self>, row: SupervisedProcess, child: tokio::process::Child) {
        let slot: ChildSlot = Arc::new(StdMutex::new(Some(child)));
        if let Ok(mut children) = self.children.lock() {
            children.insert(row.id.clone(), Arc::clone(&slot));
        }
        // Start at the current end of the existing retained log: the row's
        // line/total counters already cover everything on disk. Starting at 0
        // would re-read and double-count retained bytes/lines on restart.
        let existing_len = self
            .managed_output_path(&row.output_path)
            .and_then(|path| std::fs::metadata(path).ok())
            .map(|metadata| metadata.len())
            .unwrap_or(row.output_bytes);
        if let Ok(mut trackers) = self.output_trackers.lock() {
            trackers.insert(
                row.id.clone(),
                OutputTracker {
                    offset: existing_len,
                    lines: row.output_lines,
                    total_bytes: row.total_output_bytes,
                },
            );
        }
        self.spawn_child_monitor(row, slot);
    }

    /// Stop live processes idle beyond their per-row TTL and prune terminal rows
    /// whose retention deadline has passed. A process is never killed unless its
    /// full identity still matches.
    pub async fn sweep(self: &Arc<Self>, idle_enabled: bool) -> Result<SweepReport> {
        let mut report = SweepReport::default();
        let now = vp_protocol::now_rfc3339();
        if idle_enabled {
            let live = self.store.list_live_supervised_processes()?;
            for mut row in live {
                let Some(idle_secs) = seconds_since(&row.last_access_at) else {
                    continue;
                };
                if idle_secs < row.idle_ttl_secs {
                    continue;
                }
                let policy = self.policy_for_session(&row.session_id);
                if row.state == "unknown" || row.state == "starting" {
                    self.finalize_unobserved(
                        &mut row,
                        "lost",
                        "unverified process idled out; no signal was sent",
                    )?;
                    report.lost += 1;
                    continue;
                }
                if !policy.idle_sweep_enabled {
                    continue;
                }
                match verify_row_identity(&row) {
                    Evidence::Match => {
                        match self
                            .stop(
                                &row.session_id,
                                &row.id,
                                Some("TERM"),
                                Some(5),
                                "idle sweep",
                            )
                            .await
                        {
                            Ok(_) => report.idle_stopped += 1,
                            Err(error) => report.errors.push(format!("{}: {error}", row.id)),
                        }
                    }
                    Evidence::Absent => {
                        self.finalize_unobserved(
                            &mut row,
                            "lost",
                            "process disappeared before the idle sweep",
                        )?;
                        report.lost += 1;
                    }
                    Evidence::PidReused => {
                        self.finalize_unobserved(
                            &mut row,
                            "lost",
                            "pid was reused before the idle sweep",
                        )?;
                        report.lost += 1;
                    }
                    Evidence::Partial(reason) => {
                        row.state = "unknown".to_string();
                        row.heartbeat_at = now.clone();
                        row.detail = Some(reason);
                        self.store
                            .update_supervised_process_with_event(&row, PROCESS_UNKNOWN_EVENT)?;
                        report.unknown += 1;
                    }
                }
            }
        }
        for row in self.store.list_expired_supervised_processes(&now)? {
            if let Some(path) = self.managed_output_path(&row.output_path)
                && let Some(parent) = path.parent()
            {
                let _ = std::fs::remove_dir_all(parent);
            }
            match self.store.prune_supervised_process_with_event(
                &row.session_id,
                &row.id,
                "retention",
            ) {
                Ok(Some(_)) => {
                    self.forget_stop_intent(&row.id);
                    report.pruned += 1;
                }
                Ok(None) => {}
                Err(error) => report.errors.push(format!("{}: {error}", row.id)),
            }
        }
        Ok(report)
    }

    /// Stop every live process owned by a session. Used before discarding a
    /// session or removing its worktree.
    pub async fn stop_session(&self, session_id: &str, reason: &str) -> usize {
        let rows = self
            .store
            .list_supervised_processes(session_id, false, 200)
            .unwrap_or_default();
        let mut stopped = 0;
        for row in rows {
            if self
                .stop(session_id, &row.id, Some("TERM"), Some(2), reason)
                .await
                .is_ok()
            {
                stopped += 1;
            } else {
                tracing::warn!(
                    process_id = %row.id,
                    "leaving a process running because its identity could not be verified"
                );
            }
        }
        stopped
    }

    pub fn status(&self) -> Result<ProcessSupervisorStatus> {
        let counts = self.store.supervised_process_counts()?;
        let count = |state: &str| {
            counts
                .iter()
                .find(|entry| entry.key == state)
                .map(|entry| entry.count as u32)
                .unwrap_or(0)
        };
        Ok(ProcessSupervisorStatus {
            instance: self.instance.clone(),
            running: count("running"),
            starting: count("starting"),
            unknown: count("unknown"),
            exited: count("exited"),
            stopped: count("stopped"),
            lost: count("lost"),
            restarting: count("restarting"),
            blocked: count("blocked"),
            output_bytes: self.store.supervised_process_output_bytes()?,
        })
    }

    /// All unfinished rows for diagnostics. Used by replay tests and the daemon
    /// startup log; never includes output bodies.
    pub fn unfinished(&self) -> Result<Vec<SupervisedProcess>> {
        self.store.list_unfinished_supervised_processes()
    }

    fn retention_deadline(&self) -> String {
        let finished = time::OffsetDateTime::now_utc()
            + time::Duration::seconds(self.retention.as_secs().min(i64::MAX as u64) as i64);
        finished
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_else(|_| vp_protocol::now_rfc3339())
    }

    fn set_stop_intent(&self, process_id: &str, signal: i32) {
        if let Ok(mut intents) = self.stop_intents.lock() {
            intents.insert(process_id.to_string(), StopIntent { signal });
        }
    }

    fn stop_marker_path(&self, row: &SupervisedProcess) -> PathBuf {
        self.managed_output_path(&row.output_path)
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| self.process_root().join(&row.session_id).join(&row.id))
            .join("stop.intent")
    }

    fn persist_stop_intent(
        &self,
        row: &SupervisedProcess,
        signal: i32,
        reason: &str,
    ) -> Result<()> {
        let path = self.stop_marker_path(row);
        let payload = format!(
            "{}\n{}\n{}\n{}\n",
            row.nonce,
            row.command_hash,
            signal,
            bounded_reason(reason)
        );
        let temp = path.with_extension(format!("intent.{}.tmp", Uuid::now_v7().simple()));
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)?;
        file.write_all(payload.as_bytes())?;
        file.sync_all()?;
        vp_store::paths::ensure_private_file(&temp)?;
        std::fs::rename(&temp, &path)?;
        if let Some(parent) = path.parent() {
            File::open(parent)?.sync_all()?;
        }
        Ok(())
    }

    fn durable_stop_signal(&self, row: &SupervisedProcess) -> Option<i32> {
        let path = self.stop_marker_path(row);
        std::fs::read_to_string(path)
            .ok()
            .and_then(|value| {
                let mut lines = value.lines();
                (lines.next()? == row.nonce && lines.next()? == row.command_hash)
                    .then(|| lines.next()?.trim().parse().ok())?
            })
            .filter(|signal: &i32| {
                matches!(
                    *signal,
                    libc::SIGTERM | libc::SIGKILL | libc::SIGINT | libc::SIGHUP
                )
            })
    }

    fn stop_signal(&self, process_id: &str) -> Option<i32> {
        self.stop_intents
            .lock()
            .ok()
            .and_then(|intents| intents.get(process_id).map(|intent| intent.signal))
    }

    fn is_monitored(&self, process_id: &str) -> bool {
        self.monitored
            .lock()
            .map(|monitored| monitored.contains(process_id))
            .unwrap_or(false)
    }

    fn mark_monitored(&self, process_id: &str) {
        if let Ok(mut monitored) = self.monitored.lock() {
            monitored.insert(process_id.to_string());
        }
    }

    fn unmark_monitored(&self, process_id: &str) {
        if let Ok(mut monitored) = self.monitored.lock() {
            monitored.remove(process_id);
        }
        if let Ok(mut children) = self.children.lock() {
            children.remove(process_id);
        }
        if let Ok(mut trackers) = self.output_trackers.lock() {
            trackers.remove(process_id);
        }
    }

    fn forget_stop_intent(&self, process_id: &str) {
        if let Ok(mut intents) = self.stop_intents.lock() {
            intents.remove(process_id);
        }
    }

    fn spawn_child_monitor(self: &Arc<Self>, mut row: SupervisedProcess, slot: ChildSlot) {
        self.mark_monitored(&row.id);
        let supervisor = Arc::clone(self);
        tokio::spawn(async move {
            let mut last_heartbeat = Instant::now();
            let mut last_rotation_check = Instant::now();
            loop {
                tokio::time::sleep(MONITOR_INTERVAL).await;
                let status = {
                    let Ok(mut guard) = slot.lock() else {
                        break;
                    };
                    let Some(child) = guard.as_mut() else {
                        break;
                    };
                    match child.try_wait() {
                        Ok(status) => status,
                        Err(_) => break,
                    }
                };
                if let Some(status) = status {
                    let intent = supervisor
                        .stop_signal(&row.id)
                        .or_else(|| supervisor.durable_stop_signal(&row));
                    // The tracked shell exited. Background descendants in the
                    // same process group must not survive untracked: terminate
                    // any remaining group members with bounded TERM -> KILL.
                    let terminated_descendants = supervisor.terminate_descendants(&row).await;
                    supervisor
                        .refresh_output(&mut row, last_rotation_check.elapsed())
                        .await;
                    let now = vp_protocol::now_rfc3339();
                    row.heartbeat_at = now.clone();
                    row.finished_at = Some(now.clone());
                    row.retention_deadline = Some(supervisor.retention_deadline());
                    row.exit_code = status.code();
                    row.signal = intent.or_else(|| status.signal());
                    let stop_signal_observed =
                        intent.is_some_and(|intent| status.signal() == Some(intent));
                    row.state = if stop_signal_observed {
                        "stopped".to_string()
                    } else {
                        "exited".to_string()
                    };
                    if stop_signal_observed {
                        let intent = intent.expect("stop signal observed implies intent");
                        row.detail = Some(format!("stopped by signal {intent}"));
                    } else if terminated_descendants {
                        row.detail = Some(
                            "background descendants were terminated after shell exit".to_string(),
                        );
                    }
                    let kind = if row.state == "stopped" {
                        PROCESS_STOPPED_EVENT
                    } else {
                        PROCESS_EXITED_EVENT
                    };
                    if let Err(error) = supervisor
                        .store
                        .update_supervised_process_with_event(&row, kind)
                    {
                        tracing::warn!(%error, process_id = %row.id, "failed to persist process exit");
                    }
                    if let Err(error) = std::fs::remove_file(supervisor.stop_marker_path(&row))
                        && error.kind() != std::io::ErrorKind::NotFound
                    {
                        tracing::debug!(%error, process_id = %row.id, "could not remove settled stop marker");
                    }
                    supervisor.forget_stop_intent(&row.id);
                    break;
                }
                supervisor
                    .refresh_output(&mut row, last_rotation_check.elapsed())
                    .await;
                last_rotation_check = Instant::now();
                if last_heartbeat.elapsed() >= HEARTBEAT_INTERVAL {
                    last_heartbeat = Instant::now();
                    row.heartbeat_at = vp_protocol::now_rfc3339();
                    if let Err(error) = supervisor.store.record_supervised_process_telemetry(&row) {
                        tracing::debug!(%error, process_id = %row.id, "process heartbeat failed");
                    }
                }
            }
            supervisor.unmark_monitored(&row.id);
        });
    }

    fn spawn_reattach_monitor(self: &Arc<Self>, mut row: SupervisedProcess) {
        self.mark_monitored(&row.id);
        let supervisor = Arc::clone(self);
        tokio::spawn(async move {
            let mut last_heartbeat = Instant::now();
            loop {
                tokio::time::sleep(REATTACH_INTERVAL).await;
                let current = match supervisor
                    .store
                    .get_supervised_process(&row.session_id, &row.id)
                {
                    Ok(Some(current)) => current,
                    _ => break,
                };
                if is_terminal(&current.state) {
                    break;
                }
                row = current;
                match verify_row_identity(&row) {
                    Evidence::Match => {
                        if row.state != "running" {
                            row.state = "running".to_string();
                            row.owner_instance = supervisor.instance.clone();
                            row.detail = Some("adopted after daemon restart".to_string());
                            if let Err(error) = supervisor
                                .store
                                .update_supervised_process_with_event(&row, PROCESS_ADOPTED_EVENT)
                            {
                                tracing::warn!(%error, process_id = %row.id, "failed to adopt process");
                            }
                        }
                        supervisor.refresh_output(&mut row, REATTACH_INTERVAL).await;
                        if last_heartbeat.elapsed() >= HEARTBEAT_INTERVAL {
                            last_heartbeat = Instant::now();
                            row.heartbeat_at = vp_protocol::now_rfc3339();
                            if let Err(error) =
                                supervisor.store.record_supervised_process_telemetry(&row)
                            {
                                tracing::debug!(%error, process_id = %row.id, "process heartbeat failed");
                            }
                        }
                    }
                    Evidence::Absent => {
                        let intent = supervisor
                            .stop_signal(&row.id)
                            .or_else(|| supervisor.durable_stop_signal(&row));
                        let now = vp_protocol::now_rfc3339();
                        row.heartbeat_at = now.clone();
                        row.finished_at = Some(now);
                        row.retention_deadline = Some(supervisor.retention_deadline());
                        if let Some(signal) = intent {
                            // A durable marker proves that a stop was requested,
                            // not that this process observed the signal. After a
                            // daemon restart the exit status is unobservable;
                            // preserve that ambiguity as `unknown` and retain
                            // the marker for later operator reconciliation.
                            row.state = "unknown".to_string();
                            row.signal = Some(signal);
                            row.detail = Some(format!(
                                "stop signal {signal} was requested, but process disappearance was not observed"
                            ));
                            let _ = supervisor
                                .store
                                .update_supervised_process_with_event(&row, PROCESS_UNKNOWN_EVENT);
                        } else {
                            row.state = "lost".to_string();
                            row.detail = Some(
                                "process disappeared while adopted; exit status is not observable"
                                    .to_string(),
                            );
                            let _ = supervisor
                                .store
                                .update_supervised_process_with_event(&row, PROCESS_LOST_EVENT);
                        }
                        break;
                    }
                    Evidence::PidReused => {
                        let now = vp_protocol::now_rfc3339();
                        row.state = "lost".to_string();
                        row.heartbeat_at = now.clone();
                        row.finished_at = Some(now);
                        row.retention_deadline = Some(supervisor.retention_deadline());
                        row.detail =
                            Some("pid was reused; refusing to signal the new process".to_string());
                        let _ = supervisor
                            .store
                            .update_supervised_process_with_event(&row, PROCESS_LOST_EVENT);
                        break;
                    }
                    Evidence::Partial(reason) => {
                        if row.state != "unknown" {
                            row.state = "unknown".to_string();
                            row.heartbeat_at = vp_protocol::now_rfc3339();
                            row.detail = Some(reason);
                            let _ = supervisor
                                .store
                                .update_supervised_process_with_event(&row, PROCESS_UNKNOWN_EVENT);
                        } else if last_heartbeat.elapsed() >= HEARTBEAT_INTERVAL {
                            last_heartbeat = Instant::now();
                            row.heartbeat_at = vp_protocol::now_rfc3339();
                            if let Err(error) =
                                supervisor.store.record_supervised_process_telemetry(&row)
                            {
                                tracing::debug!(%error, process_id = %row.id, "unknown process heartbeat failed");
                            }
                        }
                    }
                }
            }
            supervisor.unmark_monitored(&row.id);
        });
    }

    fn finalize_unobserved(
        &self,
        row: &mut SupervisedProcess,
        state: &str,
        reason: &str,
    ) -> Result<()> {
        let now = vp_protocol::now_rfc3339();
        row.state = state.to_string();
        row.heartbeat_at = now.clone();
        row.finished_at = Some(now);
        row.retention_deadline = Some(self.retention_deadline());
        row.detail = Some(reason.to_string());
        let kind = match state {
            "unknown" => PROCESS_UNKNOWN_EVENT,
            "lost" => PROCESS_LOST_EVENT,
            _ => PROCESS_LOST_EVENT,
        };
        self.store.update_supervised_process_with_event(row, kind)?;
        Ok(())
    }

    /// Read newly appended bytes, count lines, and rotate down to the retained
    /// caps. Rotation rewrites the append-only file with its tail; the child's
    /// O_APPEND descriptor continues at the new end. This is best-effort and
    /// can lose a few bytes that race the rewrite.
    /// Bounded TERM -> KILL cleanup for descendants left in a supervised
    /// process's group after its tracked shell has exited. Returns true when
    /// the group still had members and a signal was sent.
    async fn terminate_descendants(&self, row: &SupervisedProcess) -> bool {
        let Some(pgid) = row.pgid.or(row.pid).and_then(|pid| i32::try_from(pid).ok()) else {
            return false;
        };
        if !group_alive(pgid) {
            return false;
        }
        let _ = kill_group(Some(pgid), libc::SIGTERM);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
        while tokio::time::Instant::now() < deadline {
            if !group_alive(pgid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if group_alive(pgid) {
            let _ = kill_group(Some(pgid), libc::SIGKILL);
            let kill_deadline = tokio::time::Instant::now() + Duration::from_millis(250);
            while tokio::time::Instant::now() < kill_deadline {
                if !group_alive(pgid) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        true
    }

    async fn refresh_output(self: &Arc<Self>, row: &mut SupervisedProcess, _elapsed: Duration) {
        let Some(path) = self.managed_output_path(&row.output_path) else {
            return;
        };
        let existing = self
            .output_trackers
            .lock()
            .ok()
            .and_then(|trackers| trackers.get(&row.id).cloned());
        let row_lines = row.output_lines;
        let row_total = row.total_output_bytes;
        let row_rotations = row.output_rotations;
        let max_bytes = row.max_output_bytes;
        let max_lines = row.max_output_lines;
        let id = row.id.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            refresh_output_blocking(
                &path,
                max_bytes,
                max_lines,
                row_lines,
                row_total,
                row_rotations,
                existing,
            )
        })
        .await;
        let Ok(Some(result)) = outcome else {
            return;
        };
        row.output_bytes = result.output_bytes;
        row.output_lines = result.output_lines;
        row.total_output_bytes = result.total_output_bytes;
        row.output_rotations = result.output_rotations;
        if let Ok(mut trackers) = self.output_trackers.lock() {
            trackers.insert(id, result.tracker);
        }
    }
}

fn refresh_output_blocking(
    path: &Path,
    max_output_bytes: u64,
    max_output_lines: u64,
    row_lines: u64,
    row_total_bytes: u64,
    row_rotations: u64,
    existing: Option<OutputTracker>,
) -> Option<OutputRefreshResult> {
    let metadata = std::fs::metadata(path).ok()?;
    let len = metadata.len();
    let mut tracker = existing.unwrap_or(OutputTracker {
        offset: len,
        lines: row_lines,
        total_bytes: row_total_bytes,
    });
    if len < tracker.offset {
        tracker.offset = 0;
        tracker.lines = 0;
    }
    if len > tracker.offset
        && let Ok(mut file) = File::open(path)
        && file.seek(SeekFrom::Start(tracker.offset)).is_ok()
    {
        let mut read_total = 0usize;
        let mut buffer = [0u8; 8192];
        loop {
            match file.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    tracker.lines = tracker
                        .lines
                        .saturating_add(count_newlines(&buffer[..read]));
                    tracker.total_bytes = tracker.total_bytes.saturating_add(read as u64);
                    tracker.offset = tracker.offset.saturating_add(read as u64);
                    read_total += read;
                    if read_total >= MAX_LOG_READ_BYTES {
                        break;
                    }
                }
            }
        }
    }
    let mut result = OutputRefreshResult {
        output_bytes: len,
        output_lines: tracker.lines,
        total_output_bytes: tracker.total_bytes,
        output_rotations: row_rotations,
        tracker: tracker.clone(),
    };
    if len > max_output_bytes || tracker.lines > max_output_lines {
        match rotate_log(path, max_output_bytes, max_output_lines) {
            Ok((retained_bytes, retained_lines)) => {
                result.output_bytes = retained_bytes;
                result.output_lines = retained_lines;
                result.output_rotations = result.output_rotations.saturating_add(1);
                tracker.offset = retained_bytes;
                tracker.lines = retained_lines;
                result.tracker = tracker;
            }
            Err(error) => {
                tracing::debug!(%error, "process output rotation failed");
            }
        }
    }
    Some(result)
}

fn group_alive(pgid: i32) -> bool {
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

fn is_terminal(state: &str) -> bool {
    matches!(state, "exited" | "stopped" | "lost" | "blocked")
}

fn bounded_reason(reason: &str) -> String {
    reason.chars().take(300).collect()
}

/// Persist the explicit spawn environment next to the daemon-owned output log.
/// The file is 0600 and is never read by tools, events, or status calls. Its
/// only consumer is an opted-in boot restart, which needs the exact values to
/// reproduce the original process.
fn write_process_env_file(path: &Path, env: &BTreeMap<String, String>) -> Result<()> {
    let encoded = serde_json::to_vec(env).context("serializing process environment")?;
    if encoded.len() as u64 > MAX_ENV_FILE_BYTES {
        bail!("process environment exceeds the 64 KiB sidecar limit");
    }
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .with_context(|| format!("creating process environment sidecar {}", path.display()))?;
    file.write_all(&encoded)?;
    file.flush()?;
    vp_store::paths::ensure_private_file(path)?;
    Ok(())
}

fn read_process_env_file(path: &Path) -> Result<BTreeMap<String, String>> {
    let metadata = std::fs::metadata(path)
        .with_context(|| format!("reading process environment metadata {}", path.display()))?;
    if metadata.len() > MAX_ENV_FILE_BYTES {
        bail!("process environment sidecar exceeds the 64 KiB limit");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            bail!("process environment sidecar is not private (mode must be 0600)");
        }
    }
    let bytes = std::fs::read(path)
        .with_context(|| format!("reading process environment sidecar {}", path.display()))?;
    let env: BTreeMap<String, String> =
        serde_json::from_slice(&bytes).context("parsing process environment sidecar")?;
    if env.len() > MAX_EXPLICIT_ENV_ENTRIES {
        bail!("process environment sidecar exceeds the entry limit");
    }
    for (key, value) in &env {
        if !valid_env_key(key) || key.starts_with("VERLINPARK_") {
            bail!("process environment sidecar contains an invalid or reserved name");
        }
        if value.len() > MAX_ENV_VALUE_BYTES || value.contains('\0') {
            bail!("process environment sidecar contains an oversized or invalid value");
        }
    }
    Ok(env)
}

fn validate_start_spec(spec: &StartSpec) -> Result<()> {
    let command = spec.command.trim();
    if command.is_empty() {
        bail!("command is required");
    }
    if command.len() > MAX_COMMAND_BYTES {
        bail!("command exceeds the 16 KiB limit");
    }
    if command.chars().any(|ch| ch == '\0') {
        bail!("command must not contain NUL");
    }
    if spec.env.len() > MAX_EXPLICIT_ENV_ENTRIES {
        bail!("env accepts at most {MAX_EXPLICIT_ENV_ENTRIES} entries");
    }
    for (key, value) in &spec.env {
        if !valid_env_key(key) {
            bail!("invalid environment variable name: {key}");
        }
        if key.starts_with("VERLINPARK_") {
            bail!("environment variable {key} is reserved by the supervisor");
        }
        if value.len() > MAX_ENV_VALUE_BYTES || value.contains('\0') {
            bail!("environment variable {key} is too large or contains NUL");
        }
    }
    if spec.idle_ttl_secs == 0 || spec.idle_ttl_secs > MAX_IDLE_TTL_SECS {
        bail!("timeout_secs must be 1..{MAX_IDLE_TTL_SECS}");
    }
    if !(MIN_OUTPUT_BYTES..=MAX_OUTPUT_BYTES).contains(&spec.max_output_bytes) {
        bail!("max_output_bytes must be {MIN_OUTPUT_BYTES}..{MAX_OUTPUT_BYTES}");
    }
    if !(MIN_OUTPUT_LINES..=MAX_OUTPUT_LINES).contains(&spec.max_output_lines) {
        bail!("max_output_lines must be {MIN_OUTPUT_LINES}..{MAX_OUTPUT_LINES}");
    }
    Ok(())
}

fn valid_env_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        && key
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
}

fn effective_env_hash(
    command: &tokio::process::Command,
    explicit: &BTreeMap<String, String>,
) -> String {
    let mut entries = BTreeMap::new();
    for (key, value) in command.as_std().get_envs() {
        let key = key.to_string_lossy().to_string();
        let value = value
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_default();
        entries.insert(key, value);
    }
    for (key, value) in explicit {
        entries.insert(key.clone(), value.clone());
    }
    let mut hasher = Sha256::new();
    for (key, value) in entries {
        hasher.update(key.as_bytes());
        hasher.update(b"=");
        hasher.update(value.as_bytes());
        hasher.update(b"\n");
    }
    format!("{:x}", hasher.finalize())
}

fn spawn_command_hash(
    command: &str,
    cwd: &Path,
    env_hash: &str,
    network_allowed: bool,
    restrict_home: bool,
    read_jail: bool,
    git_branch: Option<&str>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"verlinpark-process-v1\n");
    hasher.update(command.as_bytes());
    hasher.update(b"\n");
    hasher.update(cwd.to_string_lossy().as_bytes());
    hasher.update(b"\n");
    hasher.update(env_hash.as_bytes());
    hasher.update(b"\n");
    hasher.update(if network_allowed {
        &b"network=allow"[..]
    } else {
        &b"network=deny"[..]
    });
    hasher.update(b"\n");
    hasher.update(if restrict_home {
        &b"home=jail"[..]
    } else {
        &b"home=open"[..]
    });
    hasher.update(b"\n");
    hasher.update(if read_jail {
        &b"read=jail"[..]
    } else {
        &b"read=open"[..]
    });
    hasher.update(b"\n");
    hasher.update(git_branch.unwrap_or("").as_bytes());
    format!("{:x}", hasher.finalize())
}

fn parse_signal(name: &str) -> Result<i32> {
    if name.chars().count() > MAX_SIGNAL_NAME_CHARS {
        bail!("unsupported signal: {name}");
    }
    match name.trim().to_ascii_uppercase().as_str() {
        "TERM" => Ok(libc::SIGTERM),
        "KILL" => Ok(libc::SIGKILL),
        "INT" => Ok(libc::SIGINT),
        "HUP" => Ok(libc::SIGHUP),
        other => bail!("unsupported signal: {other}"),
    }
}

fn kill_group(pid: Option<i32>, signal: i32) -> bool {
    let Some(pid) = pid else {
        return false;
    };
    #[cfg(unix)]
    unsafe {
        libc::kill(-pid, signal) == 0
    }
    #[cfg(not(unix))]
    {
        let _ = signal;
        false
    }
}

fn count_newlines(bytes: &[u8]) -> u64 {
    bytes.iter().filter(|byte| **byte == b'\n').count() as u64
}

fn seconds_since(timestamp: &str) -> Option<u64> {
    let parsed =
        time::OffsetDateTime::parse(timestamp, &time::format_description::well_known::Rfc3339)
            .ok()?;
    let now = time::OffsetDateTime::now_utc();
    let delta = now - parsed;
    u64::try_from(delta.whole_seconds().max(0)).ok()
}

async fn wait_for_terminal(
    store: &Store,
    session_id: &str,
    process_id: &str,
    deadline: Duration,
) -> Result<bool> {
    let started = Instant::now();
    loop {
        let Some(row) = store.get_supervised_process(session_id, process_id)? else {
            return Ok(true);
        };
        if is_terminal(&row.state) {
            return Ok(true);
        }
        if started.elapsed() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(STOP_POLL_INTERVAL).await;
    }
}

fn line_aligned_start(bytes: &[u8], candidate: usize) -> usize {
    if candidate == 0 || candidate >= bytes.len() {
        return candidate.min(bytes.len());
    }
    match bytes[candidate..].iter().position(|byte| *byte == b'\n') {
        Some(position) => candidate + position + 1,
        None => bytes.len(),
    }
}

fn take_log_page(bytes: &[u8], max_bytes: usize, max_lines: usize) -> (String, usize, bool) {
    let mut end = bytes.len().min(max_bytes);
    let mut lines = 0usize;
    for (index, byte) in bytes[..end].iter().enumerate() {
        if *byte == b'\n' {
            lines += 1;
            if lines >= max_lines {
                end = index + 1;
                break;
            }
        }
    }
    let truncated = end < bytes.len();
    (
        String::from_utf8_lossy(&bytes[..end]).to_string(),
        end,
        truncated,
    )
}

/// Keep the newest half-cap of bytes and lines. The file is rewritten in place
/// so the child's append descriptor continues writing at the new end.
fn rotate_log(path: &Path, max_bytes: u64, max_lines: u64) -> Result<(u64, u64)> {
    let metadata = std::fs::metadata(path)?;
    let len = metadata.len();
    let keep_bytes = (max_bytes / 2).max(MIN_OUTPUT_BYTES) as usize;
    let keep_lines = (max_lines / 2).max(MIN_OUTPUT_LINES).min(usize::MAX as u64) as usize;
    let start = len.saturating_sub(keep_bytes as u64);
    let mut data = Vec::new();
    {
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(start))?;
        file.take((len - start).min(MAX_LOG_READ_BYTES as u64))
            .read_to_end(&mut data)?;
    }
    if start > 0
        && let Some(position) = data.iter().position(|byte| *byte == b'\n')
    {
        let without_partial = data.split_off(position + 1);
        if !without_partial.is_empty() {
            data = without_partial;
        }
    }
    // Bound retained lines even when the byte cap is generous.
    let newline_positions = data
        .iter()
        .enumerate()
        .filter(|(_, byte)| **byte == b'\n')
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if newline_positions.len() > keep_lines {
        let cut = newline_positions[newline_positions.len() - keep_lines] + 1;
        data.drain(..cut.min(data.len()));
    }
    let mut file = OpenOptions::new().write(true).truncate(true).open(path)?;
    file.write_all(&data)?;
    file.flush()?;
    let bytes = data.len() as u64;
    let lines = count_newlines(&data);
    Ok((bytes, lines))
}

fn process_alive(pid: i32) -> bool {
    #[cfg(unix)]
    unsafe {
        if libc::kill(pid, 0) == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn process_start_time(pid: i32) -> Option<String> {
    let output = std::process::Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "lstart="])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!normalized.is_empty()).then_some(normalized)
}

fn observe_process_identity(pid: i32) -> Option<ProcessIdentity> {
    if !process_alive(pid) {
        return None;
    }
    let start_time = process_start_time(pid);
    let (argv, env) = process_argv_env(pid).unwrap_or_default();
    let nonce = env
        .get(ENV_PROCESS_NONCE)
        .cloned()
        .or_else(|| argv_marker(&argv, "--verlinpark-nonce="));
    let command_hash = env
        .get(ENV_COMMAND_HASH)
        .cloned()
        .or_else(|| argv_marker(&argv, "--verlinpark-command-hash="));
    Some(ProcessIdentity {
        start_time,
        argv,
        nonce,
        command_hash,
    })
}

fn argv_marker(argv: &[String], prefix: &str) -> Option<String> {
    argv.iter()
        .find_map(|arg| arg.strip_prefix(prefix).map(str::to_string))
}

/// Read the process argv and environment with `KERN_PROCARGS2`. Environment
/// values are never persisted; only the supervisor nonce and command hash are
/// compared.
#[cfg(target_os = "macos")]
fn process_argv_env(pid: i32) -> Option<(Vec<String>, HashMap<String, String>)> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    // SAFETY: the sysctl MIB and size pointer are valid for the duration of the
    // call. A zero size query is the documented way to size the buffer.
    unsafe {
        if libc::sysctl(
            mib.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        ) != 0
        {
            return None;
        }
    }
    if !(4..=1024 * 1024).contains(&size) {
        return None;
    }
    let mut buffer = vec![0u8; size];
    let mut actual = size;
    // SAFETY: `buffer` is writable for `actual` bytes and the MIB is unchanged.
    unsafe {
        if libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buffer.as_mut_ptr() as *mut libc::c_void,
            &mut actual,
            std::ptr::null_mut(),
            0,
        ) != 0
        {
            return None;
        }
    }
    buffer.truncate(actual);
    if buffer.len() < 8 {
        return None;
    }
    let argc = i32::from_ne_bytes(buffer[0..4].try_into().ok()?) as usize;
    let rest = &buffer[4..];
    let mut index = rest.iter().position(|byte| *byte == 0)? + 1;
    while index < rest.len() && rest[index] == 0 {
        index += 1;
    }
    let mut strings = Vec::new();
    let mut current = Vec::new();
    for byte in &rest[index..] {
        if *byte == 0 {
            if !current.is_empty() {
                strings.push(String::from_utf8_lossy(&current).to_string());
                current.clear();
            }
        } else {
            current.push(*byte);
        }
    }
    if !current.is_empty() {
        strings.push(String::from_utf8_lossy(&current).to_string());
    }
    let argv = strings.iter().take(argc).cloned().collect::<Vec<_>>();
    let env = strings
        .iter()
        .skip(argc)
        .filter_map(|entry| {
            entry
                .split_once('=')
                .map(|(key, value)| (key.to_string(), value.to_string()))
        })
        .collect::<HashMap<_, _>>();
    Some((argv, env))
}

#[cfg(not(target_os = "macos"))]
fn process_argv_env(_pid: i32) -> Option<(Vec<String>, HashMap<String, String>)> {
    None
}

fn verify_row_identity(row: &SupervisedProcess) -> Evidence {
    let Some(pid) = row.pid else {
        return Evidence::Absent;
    };
    let Ok(pid) = i32::try_from(pid) else {
        return Evidence::Partial("pid is out of range".to_string());
    };
    if !process_alive(pid) {
        return Evidence::Absent;
    }
    let Some(identity) = observe_process_identity(pid) else {
        return Evidence::Partial("process identity is not observable".to_string());
    };
    let (Some(expected_start), Some(actual_start)) = (
        row.process_started_at.as_deref(),
        identity.start_time.as_deref(),
    ) else {
        return Evidence::Partial("process start time is unavailable".to_string());
    };
    if expected_start != actual_start {
        return Evidence::PidReused;
    }
    if identity.nonce.as_deref() != Some(row.nonce.as_str()) {
        return Evidence::Partial("process nonce is missing or mismatched".to_string());
    }
    if identity.command_hash.as_deref() != Some(row.command_hash.as_str()) {
        return Evidence::Partial("process command hash is missing or mismatched".to_string());
    }
    if identity.argv.is_empty() {
        return Evidence::Partial("process argv is unavailable".to_string());
    }
    Evidence::Match
}
/// Rebuild supervised-process lifecycle rows from `process.*` events. Returns
/// `None` when any lifecycle payload is malformed so repair fails closed instead
/// of silently deleting rows.
pub fn processes_from_events(events: &[Event]) -> Option<Vec<SupervisedProcess>> {
    let mut rows: BTreeMap<String, SupervisedProcess> = BTreeMap::new();
    for event in events {
        match event.kind.as_str() {
            PROCESS_STARTING_EVENT
            | PROCESS_STARTED_EVENT
            | PROCESS_ADOPTED_EVENT
            | PROCESS_RESTARTING_EVENT
            | PROCESS_RESTARTED_EVENT
            | PROCESS_RESTART_BLOCKED_EVENT
            | PROCESS_EXITED_EVENT
            | PROCESS_LOST_EVENT
            | PROCESS_UNKNOWN_EVENT
            | PROCESS_STOPPED_EVENT => {
                let row =
                    serde_json::from_value::<SupervisedProcess>(event.payload.clone()).ok()?;
                rows.insert(row.id.clone(), row);
            }
            PROCESS_PRUNED_EVENT => {
                let id = event.payload.get("process_id")?.as_str()?;
                rows.remove(id);
            }
            _ => {}
        }
    }
    let mut rows = rows.into_values().collect::<Vec<_>>();
    rows.sort_by(|left, right| {
        left.started_at
            .cmp(&right.started_at)
            .then_with(|| left.id.cmp(&right.id))
    });
    Some(rows)
}

/// Compare replay-reconstructed lifecycle state with the live projection.
/// Heartbeat, last-access, and output counters are operational telemetry and
/// are deliberately excluded.
pub fn processes_match(projected: &[SupervisedProcess], expected: &[SupervisedProcess]) -> bool {
    if projected.len() != expected.len() {
        return false;
    }
    let mut projected = projected
        .iter()
        .map(|row| (&row.id, row))
        .collect::<HashMap<_, _>>();
    for expected in expected {
        let Some(projected) = projected.remove(&expected.id) else {
            return false;
        };
        if projected.session_id != expected.session_id
            || projected.name != expected.name
            || projected.command != expected.command
            || projected.argv != expected.argv
            || projected.cwd != expected.cwd
            || projected.worktree != expected.worktree
            || projected.env_hash != expected.env_hash
            || projected.command_hash != expected.command_hash
            || projected.state != expected.state
            || projected.pid != expected.pid
            || projected.pgid != expected.pgid
            || projected.nonce != expected.nonce
            || projected.started_at != expected.started_at
            || projected.process_started_at != expected.process_started_at
            || projected.finished_at != expected.finished_at
            || projected.exit_code != expected.exit_code
            || projected.signal != expected.signal
            || projected.output_path != expected.output_path
            || projected.max_output_bytes != expected.max_output_bytes
            || projected.max_output_lines != expected.max_output_lines
            || projected.owner_instance != expected.owner_instance
            || projected.retention_deadline != expected.retention_deadline
            || projected.idle_ttl_secs != expected.idle_ttl_secs
            || projected.restart_attempts != expected.restart_attempts
            || projected.restart_blocked_reason != expected.restart_blocked_reason
            || projected.detail != expected.detail
        {
            return false;
        }
    }
    projected.is_empty()
}

/// Convert a set of status counts into a compact diagnostic row.
pub fn status_line(status: &ProcessSupervisorStatus) -> String {
    format!(
        "processes: {} running, {} starting, {} restarting, {} unknown, {} exited, {} stopped, {} lost, {} blocked, {} bytes",
        status.running,
        status.starting,
        status.restarting,
        status.unknown,
        status.exited,
        status.stopped,
        status.lost,
        status.blocked,
        status.output_bytes
    )
}

/// Small deterministic helper used by the tool to report a bounded list.
pub fn process_ids(rows: &[SupervisedProcess]) -> BTreeSet<String> {
    rows.iter().map(|row| row.id.clone()).collect()
}

/// Exposed for tests and diagnostics: does the row still match its full
/// identity evidence?
pub fn identity_matches(row: &SupervisedProcess) -> bool {
    verify_row_identity(row) == Evidence::Match
}

/// Exposed for tests: classify a row without mutating it.
pub fn identity_state(row: &SupervisedProcess) -> &'static str {
    match verify_row_identity(row) {
        Evidence::Match => "match",
        Evidence::Absent => "absent",
        Evidence::PidReused => "pid_reused",
        Evidence::Partial(_) => "partial",
    }
}

/// Test/diagnostic helper: JSON view of a supervisor row without output bodies.
pub fn process_summary(row: &SupervisedProcess) -> serde_json::Value {
    json!({
        "process_id": row.id,
        "state": row.state,
        "pid": row.pid,
        "exit_code": row.exit_code,
        "signal": row.signal,
        "output_bytes": row.output_bytes,
        "output_lines": row.output_lines,
        "rotations": row.output_rotations,
        "owner_instance": row.owner_instance,
        "retention_deadline": row.retention_deadline,
        "restart_attempts": row.restart_attempts,
        "restart_blocked_reason": row.restart_blocked_reason,
    })
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[cfg(test)]
#[path = "replay_tests.rs"]
mod replay_tests;

#[cfg(test)]
#[path = "supervisor_edge_tests.rs"]
mod supervisor_edge_tests;

#[cfg(test)]
#[path = "safety_suite.rs"]
mod safety_suite;

#[cfg(test)]
#[path = "lifecycle_replay_tests.rs"]
mod lifecycle_replay_tests;

#[cfg(test)]
#[path = "reattach_monitor_tests.rs"]
mod reattach_monitor_tests;

#[cfg(test)]
#[path = "process_policy_tests.rs"]
mod process_policy_tests;

#[cfg(test)]
#[path = "i5_status_tests.rs"]
mod i5_status_tests;
