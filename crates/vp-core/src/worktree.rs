use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use uuid::Uuid;

/// Structured merge-conflict signal. The Integrator inspects the error chain
/// for this type instead of classifying failures by substring matching.
#[derive(Debug, Clone)]
pub struct GitMergeConflict {
    pub paths: Vec<String>,
}

impl std::fmt::Display for GitMergeConflict {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "merge conflict in {} path(s): {}",
            self.paths.len(),
            self.paths.join(", ")
        )
    }
}

impl std::error::Error for GitMergeConflict {}

/// Build a `git` command with repository hooks/fsmonitor/pager disabled and a
/// minimal sanitized environment. Every local Git mutation in the daemon goes
/// through this helper so a repository hook or inherited provider/daemon
/// secret cannot execute with daemon authority.
pub(crate) fn git_command(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    let path = std::env::var_os("PATH")
        .unwrap_or_else(|| "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".into());
    let home = std::env::var_os("HOME");
    let tmpdir = std::env::var_os("TMPDIR");
    let lang = std::env::var_os("LANG");
    let lc_all = std::env::var_os("LC_ALL");
    command
        .arg("-c")
        .arg("core.hooksPath=/dev/null")
        .arg("-c")
        .arg("core.fsmonitor=false")
        .arg("-c")
        .arg("core.pager=cat")
        .arg("-C")
        .arg(root)
        .args(args);
    command.env_clear();
    command.env("PATH", path);
    if let Some(home) = home {
        command.env("HOME", home);
    }
    if let Some(tmpdir) = tmpdir {
        command.env("TMPDIR", tmpdir);
    }
    if let Some(lang) = lang {
        command.env("LANG", lang);
    }
    if let Some(lc_all) = lc_all {
        command.env("LC_ALL", lc_all);
    }
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_PAGER", "cat")
        .env("GIT_AUTHOR_NAME", "VerlinPark")
        .env("GIT_AUTHOR_EMAIL", "verlinpark@localhost")
        .env("GIT_COMMITTER_NAME", "VerlinPark")
        .env("GIT_COMMITTER_EMAIL", "verlinpark@localhost")
        .stdin(Stdio::null());
    command
}

/// Build a sanitized/hook-free Git command with an alternate index file.
pub(crate) fn git_command_with_index(root: &Path, index: &Path, args: &[&str]) -> Command {
    let mut command = git_command(root, args);
    command.env("GIT_INDEX_FILE", index);
    command
}

/// Sanitized/hook-free Git runner returning the raw process output. Callers
/// that need NUL-delimited or binary output use this directly.
pub(crate) fn git_output_raw(root: &Path, args: &[&str]) -> Result<Output> {
    git_command(root, args).output().context("running git")
}

fn git_output_text(root: &Path, args: &[&str]) -> Result<String> {
    let output = git_output_raw(root, args)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        bail!("git {} failed: {detail}", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn parse_nul_paths(bytes: &[u8]) -> Result<Vec<String>> {
    let mut paths = Vec::new();
    for part in bytes.split(|byte| *byte == 0) {
        if part.is_empty() {
            continue;
        }
        let path = std::str::from_utf8(part)
            .map_err(|_| anyhow!("git returned a path that is not valid UTF-8"))?;
        paths.push(path.to_string());
    }
    Ok(paths)
}

/// Validate a branch/ref argument before it is passed to Git argv. Generated
/// `verlinpark/...` refs plus normal user branches pass; option-like or
/// malformed refs fail closed.
pub fn validate_git_ref(reference: &str) -> Result<()> {
    if reference.is_empty()
        || reference.len() > 240
        || reference.starts_with('-')
        || reference.starts_with('/')
        || reference.ends_with('/')
        || reference.ends_with('.')
        || reference.ends_with(".lock")
        || reference.contains("..")
        || reference.contains("@{")
        || reference.contains("//")
        || reference.contains('\\')
        || reference.chars().any(|ch| {
            ch.is_control() || ch.is_whitespace() || matches!(ch, '~' | '^' | ':' | '?' | '*' | '[')
        })
    {
        bail!("unsafe git ref: {reference}");
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct WorktreeInfo {
    pub path: PathBuf,
    pub branch: String,
    pub base_commit: String,
}

/// Create (or reattach) the Leader worktree for a session.
///
/// Layout: `<data>/worktrees/<project>/<session>/leader`, branch
/// `verlinpark/<session-id>`. The worktree lives outside the repository so it
/// is never picked up by the user's search or commits.
pub fn create(
    project_root: &Path,
    data_dir: &Path,
    project_id: &str,
    session_id: &str,
) -> Result<WorktreeInfo> {
    let root = project_root
        .canonicalize()
        .with_context(|| format!("resolving project root {}", project_root.display()))?;
    // UUIDv7 prefixes encode the creation timestamp, so two sessions created
    // close together can share the first 8 characters. Use the full id.
    let branch = format!("verlinpark/{session_id}");
    let path = data_dir
        .join("worktrees")
        .join(project_id)
        .join(session_id)
        .join("leader");
    let base_commit = git_output(&root, &["rev-parse", "HEAD"])?;

    if path.join(".git").is_file() {
        let current = git_output(&path, &["branch", "--show-current"]).unwrap_or_default();
        if current.trim() != branch {
            return Err(anyhow!(
                "existing worktree {} is on branch '{}', expected '{}'",
                path.display(),
                current.trim(),
                branch
            ));
        }
        return Ok(WorktreeInfo {
            path,
            branch,
            base_commit,
        });
    }

    run_git(&root, &["worktree", "prune"])?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating worktree directory {}", parent.display()))?;
    }

    if branch_exists(&root, &branch)? {
        run_git(
            &root,
            &[
                "worktree",
                "add",
                path.to_str()
                    .ok_or_else(|| anyhow!("worktree path is not valid UTF-8"))?,
                &branch,
            ],
        )?;
    } else {
        run_git(
            &root,
            &[
                "worktree",
                "add",
                "-b",
                &branch,
                path.to_str()
                    .ok_or_else(|| anyhow!("worktree path is not valid UTF-8"))?,
                "HEAD",
            ],
        )?;
    }

    Ok(WorktreeInfo {
        path,
        branch,
        base_commit,
    })
}

/// Create a session worktree at an exact commit. Used by session forks so the
/// new branch starts from the checkpoint's committed tree, not current HEAD.
pub fn create_from_commit(
    project_root: &Path,
    data_dir: &Path,
    project_id: &str,
    session_id: &str,
    commit: &str,
) -> Result<WorktreeInfo> {
    let root = project_root
        .canonicalize()
        .with_context(|| format!("resolving project root {}", project_root.display()))?;
    let branch = format!("verlinpark/{session_id}");
    let path = data_dir
        .join("worktrees")
        .join(project_id)
        .join(session_id)
        .join("leader");
    let resolved = git_output(
        &root,
        &["rev-parse", "--verify", &format!("{commit}^{{commit}}")],
    )
    .with_context(|| format!("resolving checkpoint commit {commit}"))?;

    if path.join(".git").is_file() {
        return Ok(WorktreeInfo {
            path,
            branch,
            base_commit: resolved,
        });
    }

    run_git(&root, &["worktree", "prune"])?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating worktree directory {}", parent.display()))?;
    }
    if branch_exists(&root, &branch)? {
        bail!("fork branch already exists: {branch}");
    }
    run_git(
        &root,
        &[
            "worktree",
            "add",
            "-b",
            &branch,
            path.to_str()
                .ok_or_else(|| anyhow!("worktree path is not valid UTF-8"))?,
            &resolved,
        ],
    )?;
    Ok(WorktreeInfo {
        path,
        branch,
        base_commit: resolved,
    })
}

/// Porcelain status for a worktree. Ignored files do not appear, so normal
/// build outputs do not block checkpoints.
pub fn status_porcelain(worktree: &Path) -> Result<String> {
    git_output(worktree, &["status", "--porcelain"])
}

/// Full porcelain status, including every untracked file. Used by bounded
/// readiness/change summaries; callers must cap the displayed rows.
pub fn status_porcelain_all(worktree: &Path) -> Result<String> {
    git_output(worktree, &["status", "--porcelain", "-uall"])
}

/// Current branch name for a session worktree.
pub fn current_branch(worktree: &Path) -> Result<String> {
    git_output(worktree, &["rev-parse", "--abbrev-ref", "HEAD"])
}

/// Whether a dirty-snapshot checkpoint ref currently exists.
pub fn checkpoint_ref_exists(project_root: &Path, session_id: &str, checkpoint_id: &str) -> bool {
    let Ok(root) = project_root.canonicalize() else {
        return false;
    };
    let reference = format!("refs/verlinpark/checkpoints/{session_id}/{checkpoint_id}");
    git_command(&root, &["rev-parse", "--verify", "--quiet", &reference])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Recreate a checkpoint ref after an interrupted deletion or manual cleanup.
pub fn ensure_checkpoint_ref(
    project_root: &Path,
    session_id: &str,
    checkpoint_id: &str,
    commit: &str,
) -> Result<()> {
    let root = project_root
        .canonicalize()
        .with_context(|| format!("resolving project root {}", project_root.display()))?;
    let reference = format!("refs/verlinpark/checkpoints/{session_id}/{checkpoint_id}");
    run_git(&root, &["update-ref", &reference, commit])
}

/// Whether a commit-ish exists in the repository object database.
pub fn commit_exists(project_root: &Path, commit: &str) -> bool {
    let Ok(root) = project_root.canonicalize() else {
        return false;
    };
    let verify = format!("{commit}^{{commit}}");
    git_command(&root, &["rev-parse", "--verify", "--quiet", &verify])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Delete the checkpoint ref that keeps a dirty snapshot commit reachable.
/// Clean checkpoints point at the session branch commit and have no ref.
pub fn delete_checkpoint_ref(
    project_root: &Path,
    session_id: &str,
    checkpoint_id: &str,
) -> Result<()> {
    let root = project_root
        .canonicalize()
        .with_context(|| format!("resolving project root {}", project_root.display()))?;
    let reference = format!("refs/verlinpark/checkpoints/{session_id}/{checkpoint_id}");
    let status = git_command(&root, &["rev-parse", "--verify", "--quiet", &reference])
        .stdout(Stdio::null())
        .status()
        .context("checking for an existing checkpoint ref")?;
    if status.success() {
        run_git(&root, &["update-ref", "-d", &reference])?;
    }
    Ok(())
}

/// Snapshot the worktree, including uncommitted tracked changes and untracked
/// non-ignored files, into a commit object without touching the real index or
/// HEAD. The commit stays reachable through a checkpoint ref so Git GC cannot
/// prune it before a fork.
pub fn snapshot_worktree(
    worktree: &Path,
    data_dir: &Path,
    session_id: &str,
    checkpoint_id: &str,
    label: &str,
) -> Result<String> {
    let head = head_commit(worktree)?;
    let temp_dir = data_dir.join("tmp");
    std::fs::create_dir_all(&temp_dir)
        .with_context(|| format!("creating {}", temp_dir.display()))?;
    let index_path = temp_dir.join(format!("checkpoint-{checkpoint_id}.index"));
    let _ = std::fs::remove_file(&index_path);
    let result = (|| -> Result<String> {
        git_output_with_index(worktree, &index_path, &["read-tree", "HEAD"])?;
        git_output_with_index(worktree, &index_path, &["add", "-A"])?;
        let tree = git_output_with_index(worktree, &index_path, &["write-tree"])?;
        let head_tree = git_output(worktree, &["rev-parse", "HEAD^{tree}"])?;
        if tree == head_tree {
            return Ok(head);
        }
        let message = format!("VerlinPark checkpoint {checkpoint_id}: {label}");
        let commit = git_output_with_index(
            worktree,
            &index_path,
            &["commit-tree", &tree, "-p", &head, "-m", &message],
        )?;
        let reference = format!("refs/verlinpark/checkpoints/{session_id}/{checkpoint_id}");
        git_output_with_index(worktree, &index_path, &["update-ref", &reference, &commit])?;
        Ok(commit)
    })();
    let _ = std::fs::remove_file(&index_path);
    result
}

fn git_output_with_index(root: &Path, index: &Path, args: &[&str]) -> Result<String> {
    let output = git_command_with_index(root, index, args)
        .output()
        .context("running git")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if stderr.is_empty() { stdout } else { stderr };
        bail!("git {} failed: {detail}", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Validate a plan task ID before it becomes a worktree directory or branch
/// suffix. Task IDs are user/model supplied, so they must be a single safe path
/// component and must not collide with the Leader worktree or reserved names.
pub fn validate_task_id(task_id: &str) -> Result<()> {
    let id = task_id.trim();
    if id.is_empty() || id.len() > 40 {
        return Err(anyhow!("task id must be 1-40 chars"));
    }
    if id != task_id {
        return Err(anyhow!(
            "task id must not have leading or trailing whitespace"
        ));
    }
    if matches!(id, "leader" | "console" | "terminal" | "sandbox" | "tasks") {
        return Err(anyhow!("task id '{id}' is reserved"));
    }
    if id == "." || id == ".." || id.starts_with('.') || id.starts_with('-') {
        return Err(anyhow!("task id '{id}' is not a safe path component"));
    }
    if !id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(anyhow!(
            "task id '{id}' may only contain ASCII letters, digits, '-', '_', and '.'"
        ));
    }
    Ok(())
}

/// Create a Worker worktree based on the session branch.
pub fn create_task(
    project_root: &Path,
    data_dir: &Path,
    project_id: &str,
    session_id: &str,
    task_id: &str,
    base_branch: &str,
) -> Result<WorktreeInfo> {
    validate_task_id(task_id)?;
    let root = project_root
        .canonicalize()
        .with_context(|| format!("resolving project root {}", project_root.display()))?;
    // A slash would make the task branch a child ref of the session branch,
    // which Git refuses (a ref cannot be both a file and a directory).
    let branch = format!("verlinpark/{session_id}--{task_id}");
    let path = data_dir
        .join("worktrees")
        .join(project_id)
        .join(session_id)
        .join(task_id);
    let base_commit = if path.join(".git").is_file() {
        git_output(&root, &["merge-base", base_branch, &branch])
            .or_else(|_| git_output(&root, &["rev-parse", base_branch]))?
    } else {
        git_output(&root, &["rev-parse", base_branch])?
    };

    if path.join(".git").is_file() {
        let current = git_output(&path, &["branch", "--show-current"]).unwrap_or_default();
        if current.trim() != branch {
            return Err(anyhow!(
                "existing task worktree {} is on branch '{}', expected '{}'",
                path.display(),
                current.trim(),
                branch
            ));
        }
        return Ok(WorktreeInfo {
            path,
            branch,
            base_commit,
        });
    }

    run_git(&root, &["worktree", "prune"])?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating worktree directory {}", parent.display()))?;
    }

    if branch_exists(&root, &branch)? {
        run_git(
            &root,
            &[
                "worktree",
                "add",
                path.to_str()
                    .ok_or_else(|| anyhow!("worktree path is not valid UTF-8"))?,
                &branch,
            ],
        )?;
    } else {
        run_git(
            &root,
            &[
                "worktree",
                "add",
                "-b",
                &branch,
                path.to_str()
                    .ok_or_else(|| anyhow!("worktree path is not valid UTF-8"))?,
                base_branch,
            ],
        )?;
    }

    Ok(WorktreeInfo {
        path,
        branch,
        base_commit,
    })
}

/// All paths changed in the worktree relative to `base`, including generated
/// cache artifacts and untracked non-ignored files. Write-scope enforcement
/// consumes this full list; only automatic staging filters caches.
pub fn changed_paths(worktree: &Path, base: &str) -> Result<Vec<String>> {
    let tracked = git_output_raw(worktree, &["diff", "--name-only", "-z", base])?;
    let untracked = git_output_raw(
        worktree,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?;
    let mut paths = Vec::new();
    paths.extend(parse_nul_paths(&tracked.stdout)?);
    paths.extend(parse_nul_paths(&untracked.stdout)?);
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// Paths touched by the actual committed diff `base..head`. This is the
/// authoritative write-scope check input, including cache paths and commits
/// made by the Worker's own shell.
pub fn committed_diff_paths(worktree: &Path, base: &str, head: &str) -> Result<Vec<String>> {
    let output = git_output_raw(worktree, &["diff", "--name-only", "-z", base, head])?;
    let mut paths = parse_nul_paths(&output.stdout)?;
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// Detect symlink (120000) or gitlink/submodule (160000) entries introduced or
/// changed by `base..head`. Scope checks are lexical, so these entries fail
/// closed instead of bypassing path ownership.
pub fn unsafe_commit_entries(worktree: &Path, base: &str, head: &str) -> Result<Vec<String>> {
    let output = git_output_raw(worktree, &["diff", "--raw", "-z", base, head])?;
    let mut parts = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|p| !p.is_empty())
        .peekable();
    let mut unsafe_paths = Vec::new();
    while let Some(meta) = parts.next() {
        let meta = std::str::from_utf8(meta)
            .map_err(|_| anyhow!("git diff --raw returned non-UTF-8 metadata"))?;
        let fields = meta.split_whitespace().collect::<Vec<_>>();
        let Some(old_mode) = fields.first().map(|value| value.trim_start_matches(':')) else {
            continue;
        };
        let new_mode = fields.get(1).copied().unwrap_or_default();
        let status = fields.get(4).copied().unwrap_or_default();
        // Renames/copies carry two paths in the NUL stream.
        let first_path = parts.next();
        let second_path = if status.starts_with('R') || status.starts_with('C') {
            parts.next()
        } else {
            None
        };
        let touched =
            matches!(new_mode, "120000" | "160000") || matches!(old_mode, "120000" | "160000");
        if touched {
            for raw in [first_path, second_path].into_iter().flatten() {
                if let Ok(path) = std::str::from_utf8(raw)
                    && !path.is_empty()
                {
                    unsafe_paths.push(path.to_string());
                }
            }
        }
    }
    unsafe_paths.sort();
    unsafe_paths.dedup();
    Ok(unsafe_paths)
}

/// Case-insensitive scope match used by local write-scope enforcement on
/// case-insensitive filesystems (macOS/Windows). Globs are intentionally not
/// supported; exact `*`/`**` means unrestricted.
pub fn path_in_scope_normalized(path: &str, scopes: &[String]) -> bool {
    if scopes.is_empty() {
        return true;
    }
    let path = path.trim_start_matches("./").to_lowercase();
    scopes.iter().any(|scope| {
        let scope = scope
            .trim()
            .trim_start_matches("./")
            .trim_end_matches("/**")
            .trim_end_matches('/')
            .to_lowercase();
        scope == "*" || scope == "**" || path == scope || path.starts_with(&format!("{scope}/"))
    })
}

/// Reject unsupported glob scope semantics. Exact `*`/`**` is the explicit
/// unrestricted form; any other wildcard is unsupported by the lexical matcher
/// and fails closed at task/delegation setup.
pub fn validate_scope_entries(scopes: &[String], require_non_empty: bool) -> Result<()> {
    if require_non_empty && scopes.is_empty() {
        bail!("coding tasks require an explicit non-empty write_scope");
    }
    for scope in scopes {
        let normalized = scope.trim().trim_start_matches("./");
        if normalized.is_empty()
            || normalized.contains("..")
            || normalized.starts_with('/')
            || normalized.starts_with('~')
        {
            bail!("invalid write scope: {scope}");
        }
        let stripped = normalized.trim_end_matches("/**").trim_end_matches('/');
        if matches!(stripped, "*" | "**") {
            continue;
        }
        if stripped.contains('*')
            || stripped.contains('?')
            || stripped.contains('[')
            || stripped.contains(']')
        {
            bail!("unsupported glob write scope: {scope}");
        }
    }
    Ok(())
}

pub fn commit_all(worktree: &Path, message: &str) -> Result<Option<String>> {
    let status = git_output(worktree, &["status", "--porcelain"])?;
    if status.trim().is_empty() {
        return Ok(None);
    }
    // Python/pytest caches are generated artifacts, not task output. Keep
    // them out of the automatic commit and leave them untracked. Enforcement
    // still inspects the full commit diff if a Worker stages them manually.
    run_git(
        worktree,
        &[
            "add",
            "-A",
            "--",
            ".",
            ":(exclude)**/__pycache__/**",
            ":(exclude)**/*.pyc",
            ":(exclude)**/.pytest_cache/**",
            ":(exclude)**/.mypy_cache/**",
            ":(exclude)**/.ruff_cache/**",
        ],
    )?;
    let staged = git_output_raw(worktree, &["diff", "--cached", "--name-only", "-z"])?;
    if parse_nul_paths(&staged.stdout)?.is_empty() {
        return Ok(None);
    }
    run_git(worktree, &["commit", "--no-verify", "-m", message])?;
    Ok(Some(git_output(worktree, &["rev-parse", "HEAD"])?))
}

/// Merge an exact commit, not a mutable branch name. Callers should use this
/// for verified commits so a branch moved after verification cannot change
/// what the Integrator integrates.
pub fn is_clean(worktree: &Path) -> Result<bool> {
    Ok(tracked_changes(worktree)?.is_empty())
}

fn abort_merge_result(worktree: &Path, cause: anyhow::Error, context: &str) -> anyhow::Error {
    let conflicts = conflicted_paths(worktree).unwrap_or_default();
    let abort_error = run_git(worktree, &["merge", "--abort"]).err();
    let error = if !conflicts.is_empty() {
        anyhow!(GitMergeConflict { paths: conflicts })
    } else {
        cause
    };
    match abort_error {
        Some(abort_error) => error.context(format!(
            "{context}; merge --abort also failed: {abort_error}"
        )),
        None => error.context(context.to_string()),
    }
}

pub fn merge_commit(session_worktree: &Path, commit: &str, message: &str) -> Result<()> {
    let commit = commit.trim();
    if commit.len() < 7 || commit.len() > 64 || !commit.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err(anyhow!("invalid commit id: {commit}"));
    }
    match run_git(
        session_worktree,
        &["merge", "--no-ff", commit, "-m", message],
    ) {
        Ok(()) => Ok(()),
        Err(error) => Err(abort_merge_result(
            session_worktree,
            error,
            "integrating verified commit",
        )),
    }
}

pub fn merge_branch(session_worktree: &Path, branch: &str, message: &str) -> Result<()> {
    validate_git_ref(branch)?;
    match run_git(
        session_worktree,
        &["merge", "--no-ff", branch, "-m", message],
    ) {
        Ok(()) => Ok(()),
        Err(error) => Err(abort_merge_result(
            session_worktree,
            error,
            "integrating task branch",
        )),
    }
}

#[derive(Debug, Clone)]
pub struct ForkMergeOutcome {
    pub merged: bool,
    pub conflicts: Vec<String>,
    pub detail: String,
}

/// Merge a fork branch into a session worktree. Conflicts are returned as a
/// normal outcome after aborting the merge; branch/checkout failures remain
/// errors. This keeps conflict reporting separate from infrastructure errors.
pub fn merge_fork_branch(
    session_worktree: &Path,
    branch: &str,
    message: &str,
) -> Result<ForkMergeOutcome> {
    validate_git_ref(branch)?;
    let output = git_command(
        session_worktree,
        &["merge", "--no-ff", branch, "-m", message],
    )
    .output()
    .context("merging fork branch")?;
    if output.status.success() {
        return Ok(ForkMergeOutcome {
            merged: true,
            conflicts: Vec::new(),
            detail: String::new(),
        });
    }
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let detail = if stderr.is_empty() { stdout } else { stderr };
    let error = abort_merge_result(session_worktree, anyhow!(detail), "merging fork branch");
    if let Some(conflict) = error.downcast_ref::<GitMergeConflict>() {
        // An abort failure must not be reported as a cleanly aborted conflict.
        if merge_in_progress(session_worktree)? {
            return Err(error);
        }
        Ok(ForkMergeOutcome {
            merged: false,
            conflicts: conflict.paths.clone(),
            detail: format!("{error:#}"),
        })
    } else {
        Err(error)
    }
}

fn merge_in_progress(root: &Path) -> Result<bool> {
    let path = git_output(root, &["rev-parse", "--git-path", "MERGE_HEAD"])?;
    let path = PathBuf::from(path);
    Ok(if path.is_absolute() {
        path
    } else {
        root.join(path)
    }
    .exists())
}

/// Create a worktree for an imported session at an explicit path. If the
/// session branch already exists it is attached; otherwise it is created at the
/// bundle's base commit.
pub fn rehydrate(
    project_root: &Path,
    worktree: &Path,
    branch: &str,
    base_commit: &str,
) -> Result<()> {
    let root = project_root
        .canonicalize()
        .with_context(|| format!("resolving project root {}", project_root.display()))?;
    if worktree.exists() {
        anyhow::bail!("worktree path already exists: {}", worktree.display());
    }
    let resolved_base = if base_commit.trim().is_empty() {
        None
    } else {
        let reference = format!("{}^{{commit}}", base_commit.trim());
        Some(
            git_output(&root, &["rev-parse", "--verify", &reference])
                .with_context(|| format!("resolving imported base commit {base_commit:?}"))?,
        )
    };
    if let Some(parent) = worktree.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating worktree directory {}", parent.display()))?;
    }
    run_git(&root, &["worktree", "prune"])?;
    let path = worktree
        .to_str()
        .ok_or_else(|| anyhow!("worktree path is not valid UTF-8"))?;
    if branch_exists(&root, branch)? {
        if let Some(base) = resolved_base.as_deref() {
            let relationship =
                git_command(&root, &["merge-base", "--is-ancestor", base.trim(), branch])
                    .status()
                    .context("checking imported branch/base relationship")?;
            if !relationship.success() {
                anyhow::bail!(
                    "existing branch {branch:?} does not contain imported base commit {}",
                    base.trim()
                );
            }
        }
        run_git(&root, &["worktree", "add", path, branch])?;
    } else if base_commit.trim().is_empty() {
        run_git(&root, &["worktree", "add", "-b", branch, path, "HEAD"])?;
    } else {
        run_git(
            &root,
            &[
                "worktree",
                "add",
                "-b",
                branch,
                path,
                resolved_base.as_deref().unwrap_or(base_commit),
            ],
        )?;
    }
    Ok(())
}

pub fn rebase_onto(worktree: &Path, onto: &str) -> Result<()> {
    validate_git_ref(onto)?;
    match run_git(worktree, &["rebase", onto]) {
        Ok(()) => Ok(()),
        Err(error) => {
            let abort = abort_rebase(worktree);
            match abort {
                Ok(_) => Err(error.context("rebasing task branch")),
                Err(abort_error) => Err(error.context(format!(
                    "rebasing task branch; rebase --abort also failed: {abort_error}"
                ))),
            }
        }
    }
}

/// Start a rebase and leave conflicts in the worktree for an agent to resolve.
pub fn rebase_onto_keep_conflicts(worktree: &Path, onto: &str) -> Result<()> {
    validate_git_ref(onto)?;
    run_git(worktree, &["rebase", onto]).context("rebasing task branch")
}

pub fn rebase_in_progress(worktree: &Path) -> bool {
    for name in ["rebase-merge", "rebase-apply"] {
        if let Ok(path) = git_output(worktree, &["rev-parse", "--git-path", name]) {
            let path = PathBuf::from(path.trim());
            let path = if path.is_absolute() {
                path
            } else {
                worktree.join(path)
            };
            if path.is_dir() {
                return true;
            }
        }
    }
    false
}

pub fn conflicted_paths(worktree: &Path) -> Result<Vec<String>> {
    let output = git_output_raw(worktree, &["diff", "--name-only", "--diff-filter=U", "-z"])?;
    let mut paths = parse_nul_paths(&output.stdout)?;
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// Stage only tracked modifications/deletions. Conflict resolution uses
/// [`stage_paths`] for the exact conflicted paths and must not sweep arbitrary
/// untracked files into the rebased commit.
pub fn stage_all(worktree: &Path) -> Result<()> {
    run_git(worktree, &["add", "-u"])
}

/// Stage only the listed paths (used for the resolved conflict paths).
pub fn stage_paths(worktree: &Path, paths: &[String]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut args: Vec<&str> = vec!["add", "--"];
    args.extend(paths.iter().map(String::as_str));
    run_git(worktree, &args)
}

/// Paths that differ from HEAD, including staged, unstaged, and untracked
/// non-ignored files. Used to reject resolver edits outside conflicted paths.
pub fn status_paths(worktree: &Path) -> Result<Vec<String>> {
    let output = git_output_raw(worktree, &["status", "--porcelain", "-z", "-uall"])?;
    let mut paths = Vec::new();
    let mut fields = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|p| !p.is_empty());
    while let Some(entry) = fields.next() {
        if entry.len() < 3 {
            continue;
        }
        let status = &entry[..2];
        let path = std::str::from_utf8(&entry[3..])
            .map_err(|_| anyhow!("git status returned a path that is not valid UTF-8"))?;
        paths.push(path.to_string());
        if (status.contains(&b'R') || status.contains(&b'C'))
            && let Some(original) = fields.next()
        {
            let original = std::str::from_utf8(original)
                .map_err(|_| anyhow!("git status returned a path that is not valid UTF-8"))?;
            paths.push(original.to_string());
        }
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// Detect leftover conflict markers in files staged for the in-progress rebase.
/// Scans every staged file streamingly (including large and non-UTF-8 files) so
/// a large file cannot bypass marker detection.
pub fn conflict_markers(worktree: &Path) -> Result<Vec<String>> {
    let output = git_output_raw(worktree, &["diff", "--cached", "--name-only", "-z"])?;
    let mut markers = Vec::new();
    for path in parse_nul_paths(&output.stdout)? {
        let file = worktree.join(&path);
        let Ok(file_handle) = std::fs::File::open(&file) else {
            continue;
        };
        let mut has_start = false;
        let mut has_sep = false;
        let mut has_end = false;
        let mut reader = BufReader::new(file_handle);
        let mut line = Vec::new();
        let mut oversized = false;
        let mut bytes = 0usize;
        loop {
            line.clear();
            let count = reader.read_until(b'\n', &mut line)?;
            if count == 0 {
                break;
            }
            bytes = bytes.saturating_add(count);
            if bytes > 64 * 1024 * 1024 {
                oversized = true;
                break;
            }
            if line.starts_with(b"<<<<<<<") {
                has_start = true;
            } else if line.starts_with(b"=======") {
                has_sep = true;
            } else if line.starts_with(b">>>>>>>") {
                has_end = true;
            }
            if has_start && has_sep && has_end {
                break;
            }
        }
        if oversized {
            return Err(anyhow!(
                "staged file {path} exceeds the 64 MiB conflict-marker scan bound"
            ));
        }
        if has_start && has_sep && has_end {
            markers.push(path);
        }
    }
    Ok(markers)
}

pub fn continue_rebase(worktree: &Path) -> Result<()> {
    run_git(
        worktree,
        &["-c", "core.editor=true", "rebase", "--continue"],
    )
    .context("continuing rebase")
}

/// Abort an in-progress rebase and verify the repository is no longer in a
/// rebase state. Returns `Ok(false)` when no rebase was in progress.
pub fn abort_rebase(worktree: &Path) -> Result<bool> {
    if !rebase_in_progress(worktree) {
        return Ok(false);
    }
    let output = git_output_raw(worktree, &["rebase", "--abort"])?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!("git rebase --abort failed: {stderr}");
    }
    if rebase_in_progress(worktree) {
        bail!("git rebase --abort returned but a rebase is still in progress");
    }
    Ok(true)
}

pub fn head_commit(worktree: &Path) -> Result<String> {
    git_output(worktree, &["rev-parse", "HEAD"])
}

/// True when `ancestor` is reachable from `descendant`. Used by crash resume to
/// accept a worktree whose HEAD advanced only through commits layered on top of
/// the recorded safe boundary. A missing object is an error, not a false.
pub fn is_ancestor(worktree: &Path, ancestor: &str, descendant: &str) -> Result<bool> {
    let status = git_command(
        worktree,
        &["merge-base", "--is-ancestor", ancestor, descendant],
    )
    .status()
    .context("checking git ancestry")?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(anyhow!(
            "git merge-base --is-ancestor failed for {ancestor} -> {descendant}"
        )),
    }
}

pub fn reset_hard(worktree: &Path, commit: &str) -> Result<()> {
    run_git(worktree, &["reset", "--hard", commit])
}

/// Check the merge result for whitespace errors and conflict markers before it
/// becomes the session branch. This is deliberately language-agnostic; projects
/// can add a real test command through `VERLINPARK_INTEGRATION_COMMAND`.
pub fn check_merged_diff(worktree: &Path, base_commit: &str) -> Result<()> {
    match git_output(worktree, &["diff", "--check", base_commit, "HEAD"]) {
        Ok(output) if output.trim().is_empty() => Ok(()),
        Ok(output) => Err(anyhow!("integration diff check failed:\n{output}")),
        Err(error) => Err(error.context("integration diff check failed")),
    }
}

/// Remove only the worktree, keeping its branch. Used by explicit cleanup so
/// unlanded commits remain recoverable.
pub fn remove_worktree(project_root: &Path, worktree: &Path) -> Result<()> {
    let root = project_root
        .canonicalize()
        .with_context(|| format!("resolving project root {}", project_root.display()))?;
    run_git(
        &root,
        &["worktree", "remove", "--force", &worktree.to_string_lossy()],
    )
}

pub fn delete_branch(project_root: &Path, branch: &str) -> Result<()> {
    validate_git_ref(branch)?;
    let root = project_root
        .canonicalize()
        .with_context(|| format!("resolving project root {}", project_root.display()))?;
    run_git(&root, &["branch", "-D", branch])
}

pub fn has_uncommitted_changes(worktree: &Path) -> Result<bool> {
    Ok(!git_output(worktree, &["status", "--porcelain"])?
        .trim()
        .is_empty())
}

pub fn remove(project_root: &Path, worktree: &Path, branch: &str) {
    let _ = validate_git_ref(branch);
    if let Ok(root) = project_root.canonicalize() {
        let _ = run_git(
            &root,
            &["worktree", "remove", "--force", &worktree.to_string_lossy()],
        );
        let _ = run_git(&root, &["branch", "-D", branch]);
    }
}

pub fn branch_exists(root: &Path, branch: &str) -> Result<bool> {
    let reference = format!("refs/heads/{branch}");
    let status = git_command(root, &["rev-parse", "--verify", "--quiet", &reference])
        .status()
        .context("checking for an existing branch")?;
    Ok(status.success())
}

/// Tracked files changed in a worktree. Untracked build/test outputs are
/// ignored so a read-only Verifier can still run tests.
/// Create an isolated detached clone of one committed task tree for Verifier
/// runs. The clone has its own refs/Git metadata and is discarded afterwards, so
/// Verifier shell activity cannot mutate the Worker worktree or branch.
pub fn create_verification_checkout(
    project_root: &Path,
    data_dir: &Path,
    session_id: &str,
    commit: &str,
) -> Result<PathBuf> {
    let root = project_root
        .canonicalize()
        .with_context(|| format!("resolving project root {}", project_root.display()))?;
    let path = data_dir
        .join("verify")
        .join(session_id)
        .join(Uuid::now_v7().to_string());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating verification directory {}", parent.display()))?;
    }
    let output = git_command(
        &root,
        &[
            "clone",
            "--no-hardlinks",
            "--dissociate",
            "--no-checkout",
            &root.to_string_lossy(),
            &path.to_string_lossy(),
        ],
    )
    .output()
    .context("cloning verification checkout")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(verification_setup_error(
            &path,
            anyhow!("git clone verification checkout failed: {stderr}"),
        ));
    }
    if let Err(error) = git_output(&path, &["checkout", "--detach", commit]) {
        return Err(verification_setup_error(
            &path,
            error.context("checking out verification commit"),
        ));
    }
    Ok(path)
}

fn verification_setup_error(path: &Path, error: anyhow::Error) -> anyhow::Error {
    match remove_verification_dir(path) {
        Ok(()) => error,
        Err(cleanup) => error.context(format!(
            "also failed to clean verification checkout {}: {cleanup}",
            path.display()
        )),
    }
}

/// Maximum entries scanned by one verification-checkout sweep.
pub const VERIFY_CHECKOUT_SWEEP_MAX_SCANNED: usize = 2_000;

/// Remove a verification checkout directory, relaxing owner permissions on
/// nested entries (without following symlinks) and retrying once. A verifier
/// can chmod a nested directory to 000; exhausting the retry returns the
/// original error for the sweeper/drop log.
pub fn remove_verification_dir(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(first) => {
            if first.kind() == std::io::ErrorKind::NotFound {
                return Ok(());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fn relax(parent: &Path) {
                    let Ok(entries) = std::fs::read_dir(parent) else {
                        return;
                    };
                    for entry in entries.flatten() {
                        let path = entry.path();
                        let Ok(meta) = std::fs::symlink_metadata(&path) else {
                            continue;
                        };
                        if meta.file_type().is_symlink() {
                            continue;
                        }
                        if meta.is_dir() {
                            let _ = std::fs::set_permissions(
                                &path,
                                std::fs::Permissions::from_mode(0o700),
                            );
                            relax(&path);
                        } else {
                            let _ = std::fs::set_permissions(
                                &path,
                                std::fs::Permissions::from_mode(0o600),
                            );
                        }
                    }
                }
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
                relax(path);
            }
            std::fs::remove_dir_all(path).map_err(|_| first)
        }
    }
}

/// Sweep stale verification checkout directories under `<data>/verify`.
/// Only direct `<session>/<checkout>` directories under the canonical verify
/// root are considered: symlinks and non-directories are skipped, active
/// session ids are excluded, entries younger than `older_than_secs` are kept,
/// and the scan/removal count is bounded.
pub fn sweep_stale_verification_checkouts(
    data_dir: &Path,
    older_than_secs: u64,
    skip_sessions: &HashSet<String>,
    max_remove: usize,
) -> Result<usize> {
    let raw_root = data_dir.join("verify");
    let root_meta = match std::fs::symlink_metadata(&raw_root) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("inspecting verification root {}", raw_root.display()));
        }
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Ok(0);
    }
    let root = raw_root
        .canonicalize()
        .with_context(|| format!("resolving verification root {}", raw_root.display()))?;
    let now = std::time::SystemTime::now();
    let mut scanned = 0usize;
    let mut removed = 0usize;
    let sessions = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error).with_context(|| "reading verification root"),
    };
    for session_entry in sessions.flatten() {
        if scanned >= VERIFY_CHECKOUT_SWEEP_MAX_SCANNED || removed >= max_remove {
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
        if skip_sessions.contains(&session_name) {
            continue;
        }
        let Ok(canonical_session) = session_path.canonicalize() else {
            continue;
        };
        if !canonical_session.starts_with(&root) || canonical_session == root {
            continue;
        }
        let Ok(children) = std::fs::read_dir(&canonical_session) else {
            continue;
        };
        for child_entry in children.flatten() {
            if scanned >= VERIFY_CHECKOUT_SWEEP_MAX_SCANNED || removed >= max_remove {
                break;
            }
            scanned += 1;
            let child_path = child_entry.path();
            let Ok(child_meta) = std::fs::symlink_metadata(&child_path) else {
                continue;
            };
            if child_meta.file_type().is_symlink() || !child_meta.is_dir() {
                continue;
            }
            let Some(child_name) = child_entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let candidate = canonical_session.join(&child_name);
            if !candidate.starts_with(&root) || candidate == root {
                continue;
            }
            let modified = child_meta.modified().unwrap_or(now);
            let age = now.duration_since(modified).unwrap_or_default().as_secs();
            if age < older_than_secs {
                continue;
            }
            match remove_verification_dir(&candidate) {
                Ok(()) => removed += 1,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        path = %candidate.display(),
                        "stale verification checkout cleanup failed"
                    );
                }
            }
        }
        // Remove the session directory only when it is now empty.
        let _ = std::fs::remove_dir(&canonical_session);
    }
    Ok(removed)
}

pub fn tracked_changes(root: &Path) -> Result<Vec<String>> {
    let output = git_output_raw(
        root,
        &["status", "--porcelain", "-z", "--untracked-files=no"],
    )?;
    let mut entries = Vec::new();
    for field in output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|p| !p.is_empty())
    {
        entries.push(String::from_utf8_lossy(field).to_string());
    }
    entries.sort();
    Ok(entries)
}

/// Full worktree status including untracked paths. Used by read-only agents to
/// prove that a run did not add tracked or untracked changes.
pub(crate) fn status_snapshot(root: &Path) -> Result<Vec<String>> {
    let output = git_output(root, &["status", "--porcelain", "--untracked-files=all"])?;
    Ok(output
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

/// Untracked non-ignored files in the worktree, NUL-delimited parsing.
pub fn untracked_files(root: &Path) -> Result<HashSet<String>> {
    let output = git_output_raw(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    Ok(parse_nul_paths(&output.stdout)?.into_iter().collect())
}

/// Remove untracked files created after `before` was snapshotted. Only paths
/// under the worktree are touched; symlinks are removed as links, never
/// followed. Bounded to 500 paths.
pub fn remove_new_untracked_files(root: &Path, before: &HashSet<String>) -> Result<Vec<String>> {
    let after = untracked_files(root)?;
    let mut removed = Vec::new();
    for path in after {
        if before.contains(&path) {
            continue;
        }
        if removed.len() >= 500 {
            return Err(anyhow!("more than 500 new untracked files to clean"));
        }
        let candidate = root.join(&path);
        if candidate
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            bail!("refusing to clean untracked path outside the worktree: {path}");
        }
        match std::fs::symlink_metadata(&candidate) {
            Ok(metadata) if metadata.is_dir() => {
                std::fs::remove_dir_all(&candidate)
                    .with_context(|| format!("removing untracked directory {path}"))?;
            }
            Ok(_) => {
                std::fs::remove_file(&candidate)
                    .with_context(|| format!("removing untracked file {path}"))?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| format!("inspecting {path}")),
        }
        removed.push(path);
    }
    Ok(removed)
}

/// Discard tracked modifications made by a Verifier. Untracked files are left
/// alone because they may be legitimate test artifacts.
pub fn reset_tracked_changes(root: &Path) -> Result<()> {
    run_git(root, &["reset", "--hard", "HEAD"])
}

pub(crate) fn git_output(root: &Path, args: &[&str]) -> Result<String> {
    git_output_text(root, args)
}

fn run_git(root: &Path, args: &[&str]) -> Result<()> {
    git_output(root, args).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use tempfile::TempDir;

    fn init_repo(path: &Path) {
        Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["init", "-q"])
            .status()
            .unwrap();
        Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["config", "user.email", "test@verlinpark.local"])
            .status()
            .unwrap();
        Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["config", "user.name", "VerlinPark Test"])
            .status()
            .unwrap();
        std::fs::write(path.join("README.md"), "hello\n").unwrap();
        Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["add", "."])
            .status()
            .unwrap();
        Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["commit", "-q", "-m", "initial"])
            .status()
            .unwrap();
    }

    #[test]
    fn creates_an_isolated_verification_checkout() {
        let repo = TempDir::new().unwrap();
        let data = TempDir::new().unwrap();
        init_repo(repo.path());
        std::fs::write(repo.path().join("tracked.txt"), "committed\n").unwrap();
        run_git(repo.path(), &["add", "tracked.txt"]).unwrap();
        run_git(repo.path(), &["commit", "-q", "-m", "tracked"]).unwrap();
        let commit = head_commit(repo.path()).unwrap();
        let checkout =
            create_verification_checkout(repo.path(), data.path(), "session-verify", &commit)
                .unwrap();
        assert_eq!(
            std::fs::read_to_string(checkout.join("tracked.txt")).unwrap(),
            "committed\n"
        );
        std::fs::write(checkout.join("verifier-only.txt"), "ephemeral\n").unwrap();
        assert!(!repo.path().join("verifier-only.txt").exists());
        assert!(checkout.join("verifier-only.txt").exists());
        run_git(&checkout, &["add", "verifier-only.txt"]).unwrap();
        run_git(&checkout, &["commit", "-q", "-m", "verifier mutation"]).unwrap();
        assert_eq!(head_commit(repo.path()).unwrap(), commit);
        assert_ne!(head_commit(&checkout).unwrap(), commit);
        std::fs::remove_dir_all(checkout).unwrap();
    }

    #[test]
    fn creates_a_session_worktree_and_branch() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let info = create(repo.path(), data.path(), "project-1", "session-1").unwrap();
        assert!(info.path.join("README.md").is_file());
        assert!(info.branch.starts_with("verlinpark/"));
        assert_eq!(info.base_commit.len(), 40);
        let branch = Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["branch", "--show-current"])
            .output()
            .unwrap();
        assert_ne!(String::from_utf8_lossy(&branch.stdout).trim(), info.branch);
    }

    #[test]
    fn validates_task_ids_as_safe_components() {
        for valid in ["T1", "task-1", "task_2", "v1.2"] {
            validate_task_id(valid).unwrap();
        }
        for invalid in [
            "",
            ".",
            "..",
            "../leader",
            "/tmp/task",
            "a/b",
            "leader",
            "console",
            "terminal",
            "sandbox",
            "tasks",
            ".hidden",
            "-flag",
            "has space",
            "任务",
        ] {
            assert!(
                validate_task_id(invalid).is_err(),
                "task id {invalid:?} should be rejected"
            );
        }
    }

    #[test]
    fn create_task_rejects_a_leader_worktree_collision() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let session = create(repo.path(), data.path(), "project-1", "session-1").unwrap();
        let error = create_task(
            repo.path(),
            data.path(),
            "project-1",
            "session-1",
            "leader",
            &session.branch,
        )
        .unwrap_err();
        assert!(error.to_string().contains("reserved"));
        assert_eq!(
            std::fs::read_to_string(session.path.join("worker.txt")).ok(),
            None
        );
    }

    #[test]
    fn generated_python_caches_are_excluded_from_auto_staging_but_not_enforcement_paths() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let session = create(repo.path(), data.path(), "project-1", "session-1").unwrap();
        let task = create_task(
            repo.path(),
            data.path(),
            "project-1",
            "session-1",
            "task-1",
            &session.branch,
        )
        .unwrap();
        std::fs::create_dir_all(task.path.join("app/__pycache__")).unwrap();
        std::fs::write(
            task.path.join("app/calc.py"),
            "def add(a, b):\n    return a + b\n",
        )
        .unwrap();
        std::fs::write(task.path.join("app/__pycache__/calc.pyc"), b"generated").unwrap();
        // Enforcement sees the full working-tree change set including cache
        // artifacts; only automatic staging filters them.
        let paths = changed_paths(&task.path, &task.base_commit).unwrap();
        assert!(paths.contains(&"app/calc.py".to_string()), "{paths:?}");
        assert!(
            paths.contains(&"app/__pycache__/calc.pyc".to_string()),
            "{paths:?}"
        );
        let commit = commit_all(&task.path, "task work").unwrap().unwrap();
        let tree = git_output(&task.path, &["ls-tree", "-r", "--name-only", "HEAD"]).unwrap();
        assert!(tree.contains("app/calc.py"));
        assert!(!tree.contains("__pycache__"));
        assert!(!tree.contains(".pyc"));
        assert_eq!(
            tree.lines().filter(|line| *line == "app/calc.py").count(),
            1
        );
        assert!(task.path.join("app/__pycache__/calc.pyc").exists());
        assert_eq!(commit.len(), 40);
        let committed = committed_diff_paths(&task.path, &task.base_commit, &commit).unwrap();
        assert_eq!(committed, vec!["app/calc.py".to_string()]);
    }

    #[test]
    fn repository_hooks_are_never_executed_by_commit_or_merge() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let sentinel = data.path().join("hook-fired");
        let hooks = repo.path().join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        for hook in ["pre-commit", "commit-msg", "post-merge", "pre-rebase"] {
            let path = hooks.join(hook);
            std::fs::write(
                &path,
                format!("#!/bin/sh\necho fired >> '{}'\n", sentinel.display()),
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let session = create(repo.path(), data.path(), "project-1", "session-1").unwrap();
        let task = create_task(
            repo.path(),
            data.path(),
            "project-1",
            "session-1",
            "task-1",
            &session.branch,
        )
        .unwrap();
        std::fs::write(task.path.join("hook-check.txt"), "safe\n").unwrap();
        let commit = commit_all(&task.path, "hook check").unwrap().unwrap();
        assert_eq!(commit.len(), 40);
        merge_branch(&session.path, &task.branch, "merge hook check").unwrap();
        assert!(
            !sentinel.exists(),
            "repository hooks must never execute during daemon Git operations"
        );
    }

    #[test]
    fn write_scope_matching_is_case_insensitive_and_rejects_unsupported_globs() {
        let scope = vec!["src/App.tsx".to_string()];
        assert!(path_in_scope_normalized("src/app.tsx", &scope));
        assert!(path_in_scope_normalized("SRC/APP.TSX", &scope));
        assert!(!path_in_scope_normalized("src/app.tsx.bak", &scope));
        assert!(validate_scope_entries(&["src/*".to_string()], false).is_err());
        assert!(validate_scope_entries(&["src/**/*.rs".to_string()], false).is_err());
        assert!(validate_scope_entries(&["*".to_string()], false).is_ok());
        // Empty scope remains the documented legacy unrestricted form.
        assert!(validate_scope_entries(&[], false).is_ok());
    }

    #[test]
    fn symlink_and_gitlink_entries_in_a_commit_are_flagged_unsafe() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let session = create(repo.path(), data.path(), "project-1", "session-1").unwrap();
        let task = create_task(
            repo.path(),
            data.path(),
            "project-1",
            "session-1",
            "task-1",
            &session.branch,
        )
        .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("../outside-target", task.path.join("escape")).unwrap();
        let commit = commit_all(&task.path, "symlink change").unwrap().unwrap();
        let unsafe_paths = unsafe_commit_entries(&task.path, &task.base_commit, &commit).unwrap();
        assert_eq!(unsafe_paths, vec!["escape".to_string()]);
    }

    #[test]
    fn conflict_markers_are_detected_in_large_files() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let session = create(repo.path(), data.path(), "project-1", "session-1").unwrap();
        let task = create_task(
            repo.path(),
            data.path(),
            "project-1",
            "session-1",
            "task-1",
            &session.branch,
        )
        .unwrap();
        let mut content = String::new();
        content.push_str("<<<<<<< HEAD\n");
        content.push_str(&"a".repeat(2 * 1024 * 1024 + 128));
        content.push_str("\n=======\ntheirs\n>>>>>>> task\n");
        std::fs::write(task.path.join("large.txt"), content).unwrap();
        stage_paths(&task.path, &["large.txt".to_string()]).unwrap();
        assert_eq!(
            conflict_markers(&task.path).unwrap(),
            vec!["large.txt".to_string()]
        );
    }

    #[test]
    fn creates_and_integrates_a_task_worktree() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let session = create(repo.path(), data.path(), "project-1", "session-1").unwrap();
        let task = create_task(
            repo.path(),
            data.path(),
            "project-1",
            "session-1",
            "task-1",
            &session.branch,
        )
        .unwrap();
        std::fs::write(task.path.join("worker.txt"), "from worker\n").unwrap();
        let commit = commit_all(&task.path, "task work").unwrap().unwrap();
        assert_eq!(commit.len(), 40);
        merge_branch(&session.path, &task.branch, "merge task").unwrap();
        assert_eq!(
            std::fs::read_to_string(session.path.join("worker.txt")).unwrap(),
            "from worker\n"
        );
    }

    #[test]
    fn reattaches_an_existing_task_branch_and_keeps_the_branch_point() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let session = create(repo.path(), data.path(), "project-1", "session-1").unwrap();
        let task = create_task(
            repo.path(),
            data.path(),
            "project-1",
            "session-1",
            "task-1",
            &session.branch,
        )
        .unwrap();
        std::fs::write(
            task.path.join("worker.txt"),
            "from worker
",
        )
        .unwrap();
        commit_all(&task.path, "task work").unwrap();
        let branch_point = git_output(repo.path(), &["rev-parse", &session.branch]).unwrap();
        remove_worktree(repo.path(), &task.path).unwrap();
        assert!(!task.path.exists());
        assert!(branch_exists(repo.path(), &task.branch).unwrap());

        let reattached = create_task(
            repo.path(),
            data.path(),
            "project-1",
            "session-1",
            "task-1",
            &session.branch,
        )
        .unwrap();
        assert!(reattached.path.join(".git").is_file());
        assert_eq!(reattached.branch, task.branch);
        assert_eq!(reattached.base_commit, branch_point);
        assert_eq!(
            std::fs::read_to_string(reattached.path.join("worker.txt")).unwrap(),
            "from worker\n"
        );
    }

    #[test]
    fn resolves_a_rebase_conflict_with_staged_files() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let session = create(repo.path(), data.path(), "project-1", "session-1").unwrap();
        let task = create_task(
            repo.path(),
            data.path(),
            "project-1",
            "session-1",
            "task-1",
            &session.branch,
        )
        .unwrap();
        std::fs::write(task.path.join("README.md"), "worker\n").unwrap();
        commit_all(&task.path, "worker change").unwrap();
        std::fs::write(session.path.join("README.md"), "session\n").unwrap();
        commit_all(&session.path, "session change").unwrap();

        assert!(rebase_onto_keep_conflicts(&task.path, &session.branch).is_err());
        assert!(rebase_in_progress(&task.path));
        assert_eq!(
            conflicted_paths(&task.path).unwrap(),
            vec!["README.md".to_string()]
        );

        std::fs::write(task.path.join("README.md"), "resolved\n").unwrap();
        stage_all(&task.path).unwrap();
        assert!(conflict_markers(&task.path).unwrap().is_empty());
        continue_rebase(&task.path).unwrap();
        assert!(!rebase_in_progress(&task.path));
        assert_eq!(
            std::fs::read_to_string(task.path.join("README.md")).unwrap(),
            "resolved\n"
        );
    }

    #[test]
    fn detects_conflict_markers_in_staged_files() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        init_repo(repo.path());
        let session = create(repo.path(), data.path(), "project-1", "session-1").unwrap();
        let task = create_task(
            repo.path(),
            data.path(),
            "project-1",
            "session-1",
            "task-1",
            &session.branch,
        )
        .unwrap();
        std::fs::write(task.path.join("conflict.txt"), "before\n").unwrap();
        commit_all(&task.path, "add conflict file").unwrap();
        std::fs::write(
            task.path.join("conflict.txt"),
            "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> task\n",
        )
        .unwrap();
        stage_all(&task.path).unwrap();
        assert_eq!(
            conflict_markers(&task.path).unwrap(),
            vec!["conflict.txt".to_string()]
        );
    }

    #[test]
    fn sweeps_only_stale_verification_directories_under_the_verify_root() {
        let data = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        std::fs::write(outside.path().join("keep.txt"), "keep\n").unwrap();
        let session_dir = data.path().join("verify/session-1");
        let stale = session_dir.join("stale-checkout");
        std::fs::create_dir_all(stale.join("nested")).unwrap();
        std::fs::write(stale.join("nested/file.txt"), "tmp\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(stale.join("nested"), std::fs::Permissions::from_mode(0o000))
                .unwrap();
        }
        let fresh = session_dir.join("fresh-checkout");
        std::fs::create_dir_all(&fresh).unwrap();
        std::fs::write(fresh.join("file.txt"), "fresh\n").unwrap();
        // A symlink under the verify root must never be followed to an
        // outside directory.
        let link_session = data.path().join("verify/session-link");
        std::fs::create_dir_all(&link_session).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), link_session.join("escape")).unwrap();
        let active = data.path().join("verify/active-session/active-checkout");
        std::fs::create_dir_all(&active).unwrap();

        let mut skip = HashSet::new();
        skip.insert("active-session".to_string());
        let removed = sweep_stale_verification_checkouts(data.path(), 0, &skip, 10).unwrap();
        assert_eq!(
            removed, 2,
            "both stale checkouts are removed while the active one and symlink target stay"
        );
        assert!(!stale.exists());
        assert!(!fresh.exists());
        assert!(active.exists(), "active session checkout is skipped");
        assert!(outside.path().join("keep.txt").exists());

        // With a high age threshold, a new checkout is retained.
        let fresh = session_dir.join("new-fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let removed = sweep_stale_verification_checkouts(data.path(), 3_600, &skip, 10).unwrap();
        assert_eq!(removed, 0);
        assert!(fresh.exists());
        assert!(active.exists());
        assert!(outside.path().join("keep.txt").exists());
    }

    #[test]
    fn fails_for_a_non_git_directory() {
        let data = TempDir::new().unwrap();
        let repo = TempDir::new().unwrap();
        let error = create(repo.path(), data.path(), "project-1", "session-1").unwrap_err();
        assert!(error.to_string().contains("git"));
    }
}
