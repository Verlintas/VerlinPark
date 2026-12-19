//! Installer plan and CLI contract.
//!
//! This module is data only: root LaunchDaemons, independent role users and
//! keys, state directories, plist ownership, and the explicit `--dry-run` /
//! `--yes` contract. Execution lives in [`mod@crate::install`] behind an injectable
//! command runner and ownership surface; nothing here spawns a process.
//!
//! The plan stays separate from execution so it can be reviewed before any
//! privileged mutation and exercised with temporary locations in tests.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::canonical::is_lower_hex;
use crate::intent::Role;
use crate::layout::{
    DIR_BIN_MODE, DIR_PRIVATE_MODE, DIR_ROOT_MODE, FILE_MARKER_MODE, FILE_PRIVATE_MODE,
    FILE_PUBLIC_KEY_MODE, LayoutError, RootLayout,
};

pub const LAUNCH_DAEMONS_DIR: &str = "/Library/LaunchDaemons";
pub const ROLE_STATE_ROOT: &str = "/var/db/verlinpark-custos";
pub const LABEL_PREFIX: &str = "com.verlintas.custos";
pub const MONITOR_BINARY: &str = "custos-monitor";
pub const EXECUTOR_BINARY: &str = "custos-executor";
pub const ROLE_BINARY: &str = "custos-role";
pub const INSTALLER_BINARY: &str = "custos-install";

/// System locations used by an installation. Tests replace both with temp
/// directories; production uses the defaults.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallLocations {
    pub launch_daemons_dir: PathBuf,
    pub role_state_root: PathBuf,
}

impl Default for InstallLocations {
    fn default() -> Self {
        Self {
            launch_daemons_dir: PathBuf::from(LAUNCH_DAEMONS_DIR),
            role_state_root: PathBuf::from(ROLE_STATE_ROOT),
        }
    }
}

impl InstallLocations {
    pub fn new(
        launch_daemons_dir: impl Into<PathBuf>,
        role_state_root: impl Into<PathBuf>,
    ) -> Self {
        Self {
            launch_daemons_dir: launch_daemons_dir.into(),
            role_state_root: role_state_root.into(),
        }
    }

    pub fn validate(&self) -> Result<(), LayoutError> {
        for path in [&self.launch_daemons_dir, &self.role_state_root] {
            if !path.is_absolute() || path == Path::new("/") {
                return Err(LayoutError::PlanInvalid(format!(
                    "install location must be an absolute non-root path: {}",
                    path.display()
                )));
            }
            if path
                .components()
                .any(|component| component == std::path::Component::ParentDir)
            {
                return Err(LayoutError::PlanInvalid(format!(
                    "install location must not contain '..': {}",
                    path.display()
                )));
            }
            crate::layout::validate_parent_components(path)?;
        }
        Ok(())
    }
}

/// One independent role account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleAccountPlan {
    pub role: Role,
    pub user_name: String,
    pub home_dir: PathBuf,
    pub private_key_path: PathBuf,
    pub public_key_path: PathBuf,
    pub launch_label: String,
}

/// Which OS user runs a LaunchDaemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceUser {
    Root,
    Role(Role),
}

impl std::fmt::Display for ServiceUser {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Root => formatter.write_str("root"),
            Self::Role(role) => formatter.write_str(role.as_str()),
        }
    }
}

/// One root LaunchDaemon plist. Execution is explicitly out of scope here; the
/// install executor writes and lints these through an injected runner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchDaemonPlan {
    pub label: String,
    pub run_as: ServiceUser,
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub plist_path: PathBuf,
    pub plist_owner: String,
    pub plist_mode: u32,
    pub keep_alive: bool,
    pub run_at_load: bool,
    pub throttle_interval_secs: u64,
    pub umask: u32,
    pub working_directory: PathBuf,
    pub stdout_path: PathBuf,
    pub stderr_path: PathBuf,
}

impl LaunchDaemonPlan {
    pub fn user_name(&self) -> &'static str {
        match self.run_as {
            ServiceUser::Root => "root",
            ServiceUser::Role(role) => role_user_name(role),
        }
    }

    pub fn group_name(&self) -> &'static str {
        match self.run_as {
            ServiceUser::Root => "wheel",
            ServiceUser::Role(role) => role_user_name(role),
        }
    }
}

/// One directory the installer would create/chown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryPlan {
    pub path: PathBuf,
    pub mode: u32,
    pub owner: String,
    pub purpose: String,
}

/// One file the installer would create/install.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePlan {
    pub path: PathBuf,
    pub mode: u32,
    pub owner: String,
    pub purpose: String,
}

/// The complete plan. It is descriptive only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallerPlan {
    pub root: PathBuf,
    pub locations: InstallLocations,
    pub role_accounts: Vec<RoleAccountPlan>,
    pub daemons: Vec<LaunchDaemonPlan>,
    pub directories: Vec<DirectoryPlan>,
    pub files: Vec<FilePlan>,
    pub contract: InstallContract,
    pub steps: Vec<String>,
}

/// Explicit installer contract. There is no implicit apply path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallContract {
    pub requires_root: bool,
    pub dry_run_flag: String,
    pub apply_flag: String,
    pub apply_requires_explicit_confirmation: bool,
    pub default_without_flags: String,
}

impl Default for InstallContract {
    fn default() -> Self {
        Self {
            requires_root: true,
            dry_run_flag: "--dry-run".to_string(),
            apply_flag: "--yes".to_string(),
            apply_requires_explicit_confirmation: true,
            default_without_flags: "refuse".to_string(),
        }
    }
}

/// Install record schema.
pub const INSTALL_RECORD_SCHEMA: &str = "verlinpark.custos_root_install/v1";

/// One installed role identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledRole {
    pub role: Role,
    pub user_name: String,
    pub group_name: String,
    pub uid: u32,
    pub gid: u32,
    pub private_key_path: PathBuf,
    pub public_key_path: PathBuf,
}

/// Installed locations captured for uninstall and verification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledLayout {
    pub root: PathBuf,
    pub launch_daemons_dir: PathBuf,
    pub role_state_root: PathBuf,
}

/// Root-owned installation record. It contains no secret key material, only
/// paths and public identifiers. Written only after all services start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRecord {
    pub schema: String,
    pub install_id: String,
    pub epoch: u64,
    pub installed_at_unix: i64,
    pub build_hash: String,
    pub charter_hash: String,
    pub selftest_target_hash: String,
    pub install_key_id: String,
    pub install_key_public: PathBuf,
    pub install_key_seed: PathBuf,
    pub layout: InstalledLayout,
    pub roles: Vec<InstalledRole>,
    #[serde(default)]
    pub upgraded_from_epoch: Option<u64>,
}

impl InstallRecord {
    pub fn role(&self, role: Role) -> Option<&InstalledRole> {
        self.roles.iter().find(|entry| entry.role == role)
    }
}

/// Read the install record with no-follow ownership/mode checks.
pub fn read_install_record(
    layout: &RootLayout,
    expected_uid: u32,
) -> Result<InstallRecord, LayoutError> {
    use std::fs;
    let path = layout.install_record();
    let metadata = crate::layout::validate_existing_file(
        &path,
        expected_uid,
        crate::layout::FILE_MARKER_MODE,
    )?;
    if metadata.len() > 64 * 1024 {
        return Err(LayoutError::InvalidMarker(path));
    }
    let bytes = fs::read(&path).map_err(|source| LayoutError::Io {
        path: path.clone(),
        source,
    })?;
    let record: InstallRecord =
        serde_json::from_slice(&bytes).map_err(|_| LayoutError::InvalidMarker(path))?;
    let roles_ok = record.roles.len() == Role::ALL.len()
        && Role::ALL
            .iter()
            .all(|role| record.roles.iter().any(|entry| entry.role == *role));
    if record.schema != INSTALL_RECORD_SCHEMA
        || !is_lower_hex(&record.install_id, 32, 64)
        || !is_lower_hex(&record.selftest_target_hash, 64, 64)
        || record.epoch == 0
        || record.install_key_id.is_empty()
        || !roles_ok
    {
        return Err(LayoutError::InvalidMarker(layout.install_record()));
    }
    Ok(record)
}

/// Flags parsed from the future installer CLI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InstallFlags {
    pub dry_run: bool,
    pub yes: bool,
}

/// What the flags authorize. Returning `Apply` does not execute anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallDecision {
    DryRun,
    Apply,
}

impl InstallFlags {
    /// Parse only `--dry-run` and `--yes`; unknown flags fail closed.
    pub fn from_args<I, S>(args: I) -> Result<Self, InstallContractError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut flags = Self::default();
        for argument in args {
            match argument.into().as_str() {
                "--dry-run" => flags.dry_run = true,
                "--yes" => flags.yes = true,
                other => return Err(InstallContractError::UnknownArgument(other.to_string())),
            }
        }
        Ok(flags)
    }

    /// Resolve the mutually exclusive contract.
    pub fn resolve(self) -> Result<InstallDecision, InstallContractError> {
        match (self.dry_run, self.yes) {
            (true, false) => Ok(InstallDecision::DryRun),
            (false, true) => Ok(InstallDecision::Apply),
            (true, true) => Err(InstallContractError::ConflictingMode),
            (false, false) => Err(InstallContractError::MissingMode),
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum InstallContractError {
    #[error("choose exactly one of --dry-run or --yes")]
    MissingMode,
    #[error("--dry-run and --yes are mutually exclusive")]
    ConflictingMode,
    #[error("unsupported installer argument {0:?}")]
    UnknownArgument(String),
}

impl InstallerPlan {
    /// Build the Advanced plan for a layout root. No path is created or read.
    pub fn advanced(layout: &RootLayout) -> Result<Self, LayoutError> {
        Self::advanced_with_locations(layout, &InstallLocations::default())
    }

    /// Build the plan with injected system locations for tests or a disposable
    /// VM rehearsal. No path is created or read.
    pub fn advanced_with_locations(
        layout: &RootLayout,
        locations: &InstallLocations,
    ) -> Result<Self, LayoutError> {
        locations.validate()?;
        let root = layout.root().to_path_buf();
        let monitor_program = layout.bin_dir().join(MONITOR_BINARY);
        let executor_program = layout.bin_dir().join(EXECUTOR_BINARY);
        let role_program = layout.bin_dir().join(ROLE_BINARY);
        let installer_program = layout.bin_dir().join(INSTALLER_BINARY);
        let mut role_accounts = Vec::with_capacity(4);
        for role in Role::ALL {
            let state_dir = locations.role_state_root.join(role.as_str());
            role_accounts.push(RoleAccountPlan {
                role,
                user_name: role_user_name(role).to_string(),
                home_dir: state_dir.clone(),
                private_key_path: state_dir.join("intent.seed"),
                public_key_path: layout.public_key_file(role),
                launch_label: format!("{LABEL_PREFIX}-{}", role.as_str()),
            });
        }

        let log_path = |label: &str| layout.logs_dir().join(format!("{label}.log"));
        let plist_path = |label: &str| locations.launch_daemons_dir.join(format!("{label}.plist"));
        let mut daemons = Vec::with_capacity(6);
        for (label, run_as, program, arguments) in [
            (
                format!("{LABEL_PREFIX}-root-monitor"),
                ServiceUser::Root,
                monitor_program.clone(),
                vec!["--root".to_string(), root.display().to_string()],
            ),
            (
                format!("{LABEL_PREFIX}-root-executor"),
                ServiceUser::Root,
                executor_program.clone(),
                vec![
                    "daemon".to_string(),
                    "--root".to_string(),
                    root.display().to_string(),
                ],
            ),
        ] {
            daemons.push(LaunchDaemonPlan {
                plist_path: plist_path(&label),
                stdout_path: log_path(&label),
                stderr_path: log_path(&label),
                label,
                run_as,
                program,
                arguments,
                plist_owner: "root:wheel".to_string(),
                plist_mode: FILE_MARKER_MODE,
                keep_alive: true,
                run_at_load: true,
                throttle_interval_secs: 10,
                umask: 0o077,
                working_directory: layout.state_dir(),
            });
        }
        for account in &role_accounts {
            let label = account.launch_label.clone();
            daemons.push(LaunchDaemonPlan {
                plist_path: plist_path(&label),
                stdout_path: log_path(&label),
                stderr_path: log_path(&label),
                label: label.clone(),
                run_as: ServiceUser::Role(account.role),
                program: role_program.clone(),
                arguments: vec![
                    "daemon".to_string(),
                    "--role".to_string(),
                    account.role.as_str().to_string(),
                    "--root".to_string(),
                    root.display().to_string(),
                    "--role-state-root".to_string(),
                    locations.role_state_root.display().to_string(),
                ],
                plist_owner: "root:wheel".to_string(),
                plist_mode: FILE_MARKER_MODE,
                keep_alive: true,
                run_at_load: true,
                throttle_interval_secs: 10,
                umask: 0o077,
                working_directory: account.home_dir.clone(),
            });
        }

        let mut all_directories = vec![
            directory(&root, DIR_ROOT_MODE, "root:wheel", "Advanced root state"),
            directory(
                &layout.bin_dir(),
                DIR_BIN_MODE,
                "root:wheel",
                "root-owned helper binaries",
            ),
            directory(
                &layout.public_dir(),
                DIR_ROOT_MODE,
                "root:wheel",
                "public signed Advanced marker",
            ),
            directory(
                &layout.public_keys_dir(),
                DIR_ROOT_MODE,
                "root:wheel",
                "published verification keys and signed key history",
            ),
            directory(
                &layout.observations_dir(),
                DIR_ROOT_MODE,
                "root:wheel",
                "public monitor observations",
            ),
            directory(
                &layout.logs_dir(),
                DIR_ROOT_MODE,
                "root:wheel",
                "root-owned daemon logs",
            ),
            directory(
                &layout.keys_dir(),
                DIR_PRIVATE_MODE,
                "root:wheel",
                "role and install signing keys",
            ),
            directory(
                &layout.intents_dir(),
                DIR_PRIVATE_MODE,
                "root:wheel",
                "verified-intent staging",
            ),
            directory(
                &layout.receipts_dir(),
                DIR_PRIVATE_MODE,
                "root:wheel",
                "success receipts",
            ),
            directory(
                &layout.audit_dir(),
                DIR_PRIVATE_MODE,
                "root:wheel",
                "hash-chained audit",
            ),
            directory(
                &layout.state_dir(),
                DIR_PRIVATE_MODE,
                "root:wheel",
                "epoch and installation state",
            ),
            directory(
                &layout.replay_dir(),
                DIR_PRIVATE_MODE,
                "root:wheel",
                "replay markers",
            ),
            directory(
                &layout.vault_dir(),
                DIR_PRIVATE_MODE,
                "root:wheel",
                "root-owned baseline vault",
            ),
            directory(
                &layout.vault_blobs_dir(),
                DIR_PRIVATE_MODE,
                "root:wheel",
                "content-addressed baseline blobs",
            ),
        ];
        all_directories.push(directory(
            &locations.role_state_root,
            0o755,
            "root:wheel",
            "role account state root",
        ));
        for account in &role_accounts {
            all_directories.push(directory(
                &account.home_dir,
                DIR_PRIVATE_MODE,
                &account.user_name,
                "role-private signing state",
            ));
        }

        let mut files = vec![
            file(
                &layout.audit_log(),
                FILE_PRIVATE_MODE,
                "root:wheel",
                "append-only audit chain",
            ),
            file(
                &layout.epoch_file(),
                FILE_PRIVATE_MODE,
                "root:wheel",
                "monotonic generation epoch",
            ),
            file(
                &layout.vault_manifest(),
                FILE_PRIVATE_MODE,
                "root:wheel",
                "signed baseline vault manifest",
            ),
            file(
                &layout.anchor_file(),
                FILE_PRIVATE_MODE,
                "root:wheel",
                "signed local generation anchor",
            ),
            file(
                &layout.install_record(),
                FILE_MARKER_MODE,
                "root:wheel",
                "installer record",
            ),
            file(
                &layout.install_key_public(),
                FILE_PUBLIC_KEY_MODE,
                "root:wheel",
                "trusted marker-signing public key",
            ),
            file(
                &layout.published_key_history(),
                FILE_MARKER_MODE,
                "root:wheel",
                "signed role and install key lifecycle history",
            ),
            file(
                &layout.install_key_seed(),
                0o400,
                "root:wheel",
                "marker-signing private seed",
            ),
            file(&monitor_program, 0o755, "root:wheel", "root monitor daemon"),
            file(
                &executor_program,
                0o755,
                "root:wheel",
                "root executor daemon",
            ),
            file(
                &role_program,
                0o755,
                "root:wheel",
                "role signer/daemon binary",
            ),
            file(
                &installer_program,
                0o755,
                "root:wheel",
                "installer, verifier, and uninstaller binary",
            ),
        ];
        for daemon in &daemons {
            let owner = match daemon.run_as {
                ServiceUser::Root => "root:wheel".to_string(),
                ServiceUser::Role(role) => {
                    format!("{}:{}", role_user_name(role), role_user_name(role))
                }
            };
            files.push(file(
                &daemon.stdout_path,
                FILE_PRIVATE_MODE,
                &owner,
                "daemon-private log",
            ));
        }
        for account in &role_accounts {
            files.push(file(
                &account.public_key_path,
                FILE_PUBLIC_KEY_MODE,
                "root:wheel",
                "trusted role public key",
            ));
            files.push(file(
                &account.private_key_path,
                0o400,
                &account.user_name,
                "role-private Ed25519 seed",
            ));
        }

        let steps = vec![
            "verify the installer bundle checksum and display this plan".to_string(),
            "require explicit --yes; --dry-run never mutates state".to_string(),
            "create the independent _custos_* role users and primary groups with no login shell"
                .to_string(),
            "create root-owned state directories and role-private key directories".to_string(),
            "generate one Ed25519 key per role and one root marker-signing key".to_string(),
            "install the installer, monitor, executor, and role binaries and root-owned logs"
                .to_string(),
            "write and lint six root LaunchDaemon plists with no Aqua limit".to_string(),
            "bootstrap the root monitor, root executor, and four role daemons".to_string(),
            "write install.json and the monotonic epoch only after all services start".to_string(),
            "run SELFTEST-01 separately; only the executor may write public/advanced.json"
                .to_string(),
        ];

        let plan = Self {
            root,
            locations: locations.clone(),
            role_accounts,
            daemons,
            directories: all_directories,
            files,
            contract: InstallContract::default(),
            steps,
        };
        plan.validate()?;
        Ok(plan)
    }

    /// Structural validation only. It never touches `/Library`.
    pub fn validate(&self) -> Result<(), LayoutError> {
        if !self.root.is_absolute() || self.root == Path::new("/") {
            return Err(LayoutError::PlanInvalid(
                "plan root must be an absolute non-root path".to_string(),
            ));
        }
        if !self.contract.requires_root
            || !self.contract.apply_requires_explicit_confirmation
            || self.contract.dry_run_flag != "--dry-run"
            || self.contract.apply_flag != "--yes"
            || self.contract.default_without_flags != "refuse"
        {
            return Err(LayoutError::PlanInvalid(
                "installer contract must require root, --dry-run, --yes, and refuse without flags"
                    .to_string(),
            ));
        }
        if self.role_accounts.len() != Role::ALL.len() {
            return Err(LayoutError::PlanInvalid(
                "expected exactly four role accounts".to_string(),
            ));
        }
        self.locations.validate()?;
        let mut labels = std::collections::HashSet::new();
        for daemon in &self.daemons {
            if !labels.insert(daemon.label.clone()) {
                return Err(LayoutError::PlanInvalid(format!(
                    "duplicate daemon label {}",
                    daemon.label
                )));
            }
            if daemon.plist_path.parent() != Some(self.locations.launch_daemons_dir.as_path()) {
                return Err(LayoutError::PlanInvalid(format!(
                    "plist outside {}: {}",
                    self.locations.launch_daemons_dir.display(),
                    daemon.plist_path.display()
                )));
            }
            if daemon.plist_mode != FILE_MARKER_MODE || daemon.plist_owner != "root:wheel" {
                return Err(LayoutError::PlanInvalid(format!(
                    "plist ownership/mode is not root:wheel 0644: {}",
                    daemon.plist_path.display()
                )));
            }
            if daemon.umask != 0o077 {
                return Err(LayoutError::PlanInvalid(format!(
                    "daemon {} must set Umask 077",
                    daemon.label
                )));
            }
            if daemon.stdout_path.parent() != Some(self.root.join("logs").as_path())
                || daemon.stderr_path.parent() != Some(self.root.join("logs").as_path())
            {
                return Err(LayoutError::PlanInvalid(format!(
                    "daemon {} logs must be root-owned under {}/logs",
                    daemon.label,
                    self.root.display()
                )));
            }
        }
        for role in Role::ALL {
            if !self
                .daemons
                .iter()
                .any(|daemon| daemon.run_as == ServiceUser::Role(role))
            {
                return Err(LayoutError::PlanInvalid(format!(
                    "missing launchd service for role {role}"
                )));
            }
        }
        if !self
            .daemons
            .iter()
            .any(|daemon| daemon.run_as == ServiceUser::Root)
        {
            return Err(LayoutError::PlanInvalid(
                "missing root monitor/executor service".to_string(),
            ));
        }
        for directory in &self.directories {
            if directory.mode & 0o022 != 0 {
                return Err(LayoutError::PlanInvalid(format!(
                    "directory plan is group/other writable: {}",
                    directory.path.display()
                )));
            }
        }
        for file in &self.files {
            if file.mode & 0o022 != 0 {
                return Err(LayoutError::PlanInvalid(format!(
                    "file plan is group/other writable: {}",
                    file.path.display()
                )));
            }
        }
        Ok(())
    }

    /// Stable human-readable plan. It says explicitly that nothing was changed.
    pub fn render_dry_run(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "CUSTOS Advanced installer plan (dry run)");
        let _ = writeln!(out, "root: {}", self.root.display());
        let _ = writeln!(out, "requires root: yes");
        let _ = writeln!(
            out,
            "apply contract: {} (no changes) or {} (explicit apply); no flags refuses",
            self.contract.dry_run_flag, self.contract.apply_flag
        );
        let _ = writeln!(out, "role users:");
        for account in &self.role_accounts {
            let _ = writeln!(
                out,
                "  {} -> {} (key {})",
                account.user_name,
                account.home_dir.display(),
                account.private_key_path.display()
            );
        }
        let _ = writeln!(out, "services:");
        for daemon in &self.daemons {
            let _ = writeln!(
                out,
                "  [{}] {} -> {}",
                daemon.run_as,
                daemon.label,
                daemon.plist_path.display()
            );
        }
        let _ = writeln!(out, "steps:");
        for (index, step) in self.steps.iter().enumerate() {
            let _ = writeln!(out, "  {}. {step}", index + 1);
        }
        let _ = writeln!(out, "No files, users, plists, or services were changed.");
        out
    }
}

fn role_user_name(role: Role) -> &'static str {
    match role {
        Role::Core => "_custos_core",
        Role::Warden => "_custos_warden",
        Role::Anchor => "_custos_anchor",
        Role::Sentinel => "_custos_sentinel",
    }
}

fn directory(path: &Path, mode: u32, owner: &str, purpose: &str) -> DirectoryPlan {
    DirectoryPlan {
        path: path.to_path_buf(),
        mode,
        owner: owner.to_string(),
        purpose: purpose.to_string(),
    }
}

fn file(path: &Path, mode: u32, owner: &str, purpose: &str) -> FilePlan {
    FilePlan {
        path: path.to_path_buf(),
        mode,
        owner: owner.to_string(),
        purpose: purpose.to_string(),
    }
}
