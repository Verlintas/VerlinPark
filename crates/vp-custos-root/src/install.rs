//! Executable Advanced install/uninstall engine.
//!
//! This is the only module that performs privileged mutations. Every command
//! goes through [`CommandRunner`] (argv only, no shell) and every ownership
//! change goes through [`Ownership`] (`std::os::unix::fs::chown` in production,
//! a recorder in tests). Paths are always supplied by [`InstallOptions`], so
//! tests use temporary roots and never `/Library`, `/var/db`, or real users.
//!
//! Install ordering is transactional in intent: directories, accounts, keys,
//! binaries, logs, and plists are created first; `install.json` and the epoch
//! are written only after all six services pass `launchctl print`. On any
//! failure the transaction boots out started labels and removes only paths and
//! accounts created by this run. The Advanced marker is never written here.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::audit::{AuditEvent, append_audit};
use crate::installer::{
    EXECUTOR_BINARY, INSTALL_RECORD_SCHEMA, INSTALLER_BINARY, InstallLocations, InstallRecord,
    InstalledLayout, InstalledRole, InstallerPlan, LaunchDaemonPlan, MONITOR_BINARY, ROLE_BINARY,
    read_install_record,
};
use crate::intent::{Ed25519Signer, Role};
use crate::layout::{
    DIR_BIN_MODE, DIR_PRIVATE_MODE, DIR_ROOT_MODE, FILE_MARKER_MODE, FILE_PRIVATE_MODE,
    FILE_PUBLIC_KEY_MODE, LayoutError, RootLayout, validate_existing_dir, validate_existing_file,
};
use crate::marker::{
    MarkerError, MarkerKey, build_hash, charter_hash, generate_seed, read_seed,
    selftest_target_hash,
};
use crate::runner::{CommandRequest, CommandRunner, RunnerError};
use crate::status::read_status;
use crate::vault::{self, VAULT_BLOB_MODE, VaultSource};

pub const DSCL: &str = "/usr/bin/dscl";
pub const PLUTIL: &str = "/usr/bin/plutil";
pub const LAUNCHCTL: &str = "/bin/launchctl";
pub const SW_VERS: &str = "/usr/bin/sw_vers";
pub const ID_BIN: &str = "/usr/bin/id";
pub const MIN_MACOS_MAJOR: u32 = 14;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
pub(crate) struct WriteSpec {
    pub(crate) mode: u32,
    pub(crate) uid: u32,
    pub(crate) gid: u32,
    pub(crate) context: &'static str,
}

/// Ownership mutation surface. Production uses `std::os::unix::fs::chown`;
/// tests use a recorder so no real uid/gid change occurs.
pub trait Ownership {
    fn chown(&self, path: &Path, uid: u32, gid: u32) -> io::Result<()>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RealOwnership;

impl Ownership for RealOwnership {
    fn chown(&self, path: &Path, uid: u32, gid: u32) -> io::Result<()> {
        std::os::unix::fs::chown(path, Some(uid), Some(gid))
    }
}

/// One install request. Production sets `expected_uid = 0`.
#[derive(Clone, Debug)]
pub struct InstallOptions {
    pub layout: RootLayout,
    pub locations: InstallLocations,
    pub source_dir: PathBuf,
    pub expected_uid: u32,
    pub upgrade: bool,
    pub dry_run: bool,
    pub now_unix: i64,
}

impl InstallOptions {
    pub fn production(layout: RootLayout, source_dir: impl Into<PathBuf>) -> Self {
        Self {
            layout,
            locations: InstallLocations::default(),
            source_dir: source_dir.into(),
            expected_uid: 0,
            upgrade: false,
            dry_run: false,
            now_unix: unix_now(),
        }
    }

    pub fn for_test(
        layout: RootLayout,
        locations: InstallLocations,
        source_dir: impl Into<PathBuf>,
        expected_uid: u32,
        now_unix: i64,
    ) -> Self {
        Self {
            layout,
            locations,
            source_dir: source_dir.into(),
            expected_uid,
            upgrade: false,
            dry_run: false,
            now_unix,
        }
    }
}

#[derive(Clone, Debug)]
pub struct InstallOutcome {
    pub plan: InstallerPlan,
    pub dry_run: bool,
    pub record: Option<InstallRecord>,
}

impl InstallOutcome {
    pub fn target_hash(&self) -> Option<&str> {
        self.record
            .as_ref()
            .map(|record| record.selftest_target_hash.as_str())
    }
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Run preflight and, unless `dry_run`, apply the installation.
pub fn install(
    options: &InstallOptions,
    runner: &dyn CommandRunner,
    ownership: &dyn Ownership,
) -> Result<InstallOutcome, InstallError> {
    let plan = preflight(options, runner)?;
    if options.dry_run {
        return Ok(InstallOutcome {
            plan,
            dry_run: true,
            record: None,
        });
    }
    let mut installer = Installer {
        options,
        plan,
        runner,
        ownership,
        tx: Transaction::default(),
        _install_lock: None,
    };
    match installer.apply() {
        Ok(record) => {
            installer.tx.commit();
            Ok(InstallOutcome {
                plan: installer.plan,
                dry_run: false,
                record: Some(record),
            })
        }
        Err(error) => {
            installer.tx.rollback(runner, ownership);
            Err(error)
        }
    }
}

fn preflight(
    options: &InstallOptions,
    runner: &dyn CommandRunner,
) -> Result<InstallerPlan, InstallError> {
    let plan = InstallerPlan::advanced_with_locations(&options.layout, &options.locations)
        .map_err(|error| InstallError::Preflight(format!("installer plan is invalid: {error}")))?;
    options
        .locations
        .validate()
        .map_err(|error| InstallError::Preflight(error.to_string()))?;

    let id = run_stdout(runner, ID_BIN, &["-u"], "check privileged uid")?;
    if id.trim() != "0" {
        return Err(InstallError::Preflight(format!(
            "installer must run as root (id -u returned {:?})",
            id.trim()
        )));
    }
    let product = run_stdout(runner, SW_VERS, &["-productName"], "check macOS")?;
    if !product.trim().eq_ignore_ascii_case("macOS") {
        return Err(InstallError::Preflight(format!(
            "unsupported OS: sw_vers -productName returned {:?}",
            product.trim()
        )));
    }
    let version = run_stdout(runner, SW_VERS, &["-productVersion"], "check macOS version")?;
    let major = version
        .trim()
        .split('.')
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .ok_or_else(|| {
            InstallError::Preflight(format!("cannot parse macOS version {:?}", version.trim()))
        })?;
    if major < MIN_MACOS_MAJOR {
        return Err(InstallError::Preflight(format!(
            "CUSTOS Advanced requires macOS {MIN_MACOS_MAJOR}+; found {}",
            version.trim()
        )));
    }

    let root_text = options.layout.root().to_string_lossy();
    if root_text.ends_with("/Library/Application Support/VerlinPark")
        || root_text.contains("/Library/Application Support/VerlinPark/")
    {
        return Err(InstallError::Preflight(
            "refusing to install inside ~/Library/Application Support/VerlinPark".to_string(),
        ));
    }
    if fs::symlink_metadata(options.layout.root()).is_ok() {
        options
            .layout
            .validate(options.expected_uid, false)
            .map_err(|error| InstallError::Preflight(error.to_string()))?;
    }
    if fs::symlink_metadata(&options.locations.launch_daemons_dir).is_ok() {
        validate_existing_dir(
            &options.locations.launch_daemons_dir,
            options.expected_uid,
            DIR_ROOT_MODE,
        )
        .map_err(|error| {
            InstallError::Preflight(format!(
                "launch daemons directory {} is unsafe: {error}",
                options.locations.launch_daemons_dir.display()
            ))
        })?;
    }
    let record_path = options.layout.install_record();
    if fs::symlink_metadata(&record_path).is_ok() {
        if !options.upgrade {
            return Err(InstallError::AlreadyInstalled);
        }
        read_install_record(&options.layout, options.expected_uid).map_err(|error| {
            InstallError::Preflight(format!("existing install is invalid: {error}"))
        })?;
    } else if options.upgrade {
        return Err(InstallError::UpgradeWithoutInstall);
    }
    for binary in [
        INSTALLER_BINARY,
        MONITOR_BINARY,
        EXECUTOR_BINARY,
        ROLE_BINARY,
    ] {
        let path = options.source_dir.join(binary);
        let metadata = fs::symlink_metadata(&path).map_err(|source| InstallError::Io {
            context: "inspect source binary",
            path: path.clone(),
            source,
        })?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(InstallError::Preflight(format!(
                "source binary is not a regular file: {}",
                path.display()
            )));
        }
    }
    if !options.upgrade {
        for path in install_target_paths(options, &plan) {
            if fs::symlink_metadata(&path).is_ok() {
                return Err(InstallError::PreExistingTarget(path));
            }
        }
    }
    Ok(plan)
}

fn install_target_paths(options: &InstallOptions, plan: &InstallerPlan) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    paths.extend(plan.files.iter().map(|file| file.path.clone()));
    paths.extend(plan.daemons.iter().map(|daemon| daemon.plist_path.clone()));
    paths.push(options.layout.advanced_marker());
    paths.push(options.layout.safe_mode_marker());
    paths.push(options.layout.observations_dir().join("monitor.json"));
    paths.sort();
    paths.dedup();
    paths
}

fn run_stdout(
    runner: &dyn CommandRunner,
    program: &str,
    args: &[&str],
    context: &str,
) -> Result<String, InstallError> {
    let request = CommandRequest::new(
        program,
        args.iter()
            .map(|arg| (*arg).to_string())
            .collect::<Vec<_>>(),
    );
    let output = runner
        .run(&request)
        .map_err(|source| InstallError::Command {
            context: context.to_string(),
            source: Box::new(source),
        })?;
    Ok(output.stdout_string())
}

fn run_ok(
    runner: &dyn CommandRunner,
    program: &str,
    args: Vec<String>,
    context: &str,
) -> Result<(), InstallError> {
    let output = runner
        .run(&CommandRequest::new(program, args))
        .map_err(|source| InstallError::Command {
            context: context.to_string(),
            source: Box::new(source),
        })?;
    let _ = output;
    Ok(())
}

#[derive(Default)]
struct Transaction {
    created_dirs: Vec<PathBuf>,
    created_roots: Vec<PathBuf>,
    created_files: Vec<PathBuf>,
    backup_root: Option<PathBuf>,
    backups: Vec<(PathBuf, PathBuf)>,
    restore_bootstrap: Vec<(String, PathBuf)>,
    bootstrapped_labels: Vec<String>,
    created_users: Vec<String>,
    created_groups: Vec<String>,
}

impl Transaction {
    fn commit(&mut self) {
        if let Some(root) = self.backup_root.take() {
            let _ = fs::remove_dir_all(root);
        }
        self.backups.clear();
        self.restore_bootstrap.clear();
    }

    fn backed_up(&self, path: &Path) -> bool {
        self.backups.iter().any(|(original, _)| original == path)
    }

    fn backup_existing(&mut self, path: &Path) -> Result<(), InstallError> {
        let Some(root) = &self.backup_root else {
            return Ok(());
        };
        if self.backed_up(path) || fs::symlink_metadata(path).is_err() {
            return Ok(());
        }
        let backup = root.join(format!("backup-{}", self.backups.len()));
        fs::rename(path, &backup).map_err(|source| InstallError::Io {
            context: "backup existing install file",
            path: path.to_path_buf(),
            source,
        })?;
        self.backups.push((path.to_path_buf(), backup));
        Ok(())
    }

    fn rollback(&mut self, runner: &dyn CommandRunner, ownership: &dyn Ownership) {
        for label in self.bootstrapped_labels.drain(..).rev() {
            let _ = runner.run(&CommandRequest::new(
                LAUNCHCTL,
                vec!["bootout".to_string(), format!("system/{label}")],
            ));
        }
        for path in self.created_files.drain(..).rev() {
            let _ = fs::remove_file(&path);
        }
        for (original, backup) in self.backups.drain(..).rev() {
            if fs::symlink_metadata(&original).is_ok() {
                let _ = fs::remove_file(&original);
            }
            let _ = fs::rename(&backup, &original);
            if let Ok(metadata) = fs::symlink_metadata(&original) {
                use std::os::unix::fs::MetadataExt as _;
                let _ = ownership.chown(&original, metadata.uid(), metadata.gid());
            }
        }
        for (label, plist) in self.restore_bootstrap.drain(..).rev() {
            if fs::symlink_metadata(&plist).is_ok() {
                let _ = runner.run(&CommandRequest::new(
                    LAUNCHCTL,
                    vec![
                        "bootstrap".to_string(),
                        "system".to_string(),
                        plist.display().to_string(),
                    ],
                ));
                let _ = runner.run(&CommandRequest::new(
                    LAUNCHCTL,
                    vec!["print".to_string(), format!("system/{label}")],
                ));
            }
        }
        if let Some(root) = &self.backup_root {
            let _ = fs::remove_dir_all(root);
        }
        self.backup_root = None;
        for path in self.created_dirs.drain(..).rev() {
            let _ = fs::remove_dir(&path);
        }
        for path in self.created_roots.drain(..).rev() {
            if let Ok(metadata) = fs::symlink_metadata(&path)
                && metadata.is_dir()
                && !metadata.file_type().is_symlink()
            {
                let _ = fs::remove_dir_all(&path);
            }
        }
        for user in self.created_users.drain(..).rev() {
            let _ = runner.run(&CommandRequest::new(
                DSCL,
                vec![
                    ".".to_string(),
                    "-delete".to_string(),
                    format!("/Users/{user}"),
                ],
            ));
        }
        for group in self.created_groups.drain(..).rev() {
            let _ = runner.run(&CommandRequest::new(
                DSCL,
                vec![
                    ".".to_string(),
                    "-delete".to_string(),
                    format!("/Groups/{group}"),
                ],
            ));
        }
    }
}

struct Installer<'a> {
    options: &'a InstallOptions,
    plan: InstallerPlan,
    runner: &'a dyn CommandRunner,
    ownership: &'a dyn Ownership,
    tx: Transaction,
    _install_lock: Option<File>,
}

impl Installer<'_> {
    fn apply(&mut self) -> Result<InstallRecord, InstallError> {
        if self.options.upgrade {
            for daemon in &self.plan.daemons {
                let _ = self.runner.run(&CommandRequest::new(
                    LAUNCHCTL,
                    vec!["bootout".to_string(), format!("system/{}", daemon.label)],
                ));
            }
        }
        self.create_base_directories()?;
        self.acquire_install_lock()?;
        if self.options.upgrade {
            let backup = self.options.layout.state_dir().join(format!(
                "install-backup-{}-{}",
                self.options.now_unix,
                std::process::id()
            ));
            self.ensure_dir(&backup, DIR_PRIVATE_MODE, self.options.expected_uid, 0)?;
            self.tx.backup_root = Some(backup);
        }
        let accounts = self.create_accounts()?;
        self.create_role_directories(&accounts)?;
        let (roles, install_key, install_seed) = self.create_keys(&accounts)?;
        crate::action::publish_public_keys(&self.options.layout, self.options.expected_uid)?;
        self.install_binaries()?;
        self.create_logs(&accounts)?;
        self.write_plists()?;
        self.bootstrap_services()?;
        let record = self.write_install_record(roles, install_key)?;
        self.write_vault_and_anchor(&record, install_seed)?;
        let history = crate::key_history::ensure_initial(
            &self.options.layout,
            &record,
            install_seed,
            self.options.expected_uid,
            self.options.now_unix,
            self.ownership,
        )
        .map_err(InstallError::KeyHistory)?;
        crate::key_history::bind_generation(
            &self.options.layout,
            history.generation,
            self.options.expected_uid,
            self.ownership,
        )
        .map_err(InstallError::KeyHistory)?;
        Ok(record)
    }

    fn acquire_install_lock(&mut self) -> Result<(), InstallError> {
        let path = self.options.layout.install_lock();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(FILE_PRIVATE_MODE)
            .open(&path)
            .map_err(|source| InstallError::Io {
                context: "open install lock",
                path: path.clone(),
                source,
            })?;
        file.set_permissions(fs::Permissions::from_mode(FILE_PRIVATE_MODE))
            .map_err(|source| InstallError::Io {
                context: "set install lock mode",
                path: path.clone(),
                source,
            })?;
        self.ownership
            .chown(&path, self.options.expected_uid, 0)
            .map_err(|source| InstallError::Io {
                context: "chown install lock",
                path: path.clone(),
                source,
            })?;
        fs2::FileExt::try_lock_exclusive(&file).map_err(|_| {
            InstallError::Preflight(
                "another CUSTOS install or vault repair is in progress".to_string(),
            )
        })?;
        self._install_lock = Some(file);
        Ok(())
    }

    fn create_base_directories(&mut self) -> Result<(), InstallError> {
        let root = self.options.layout.root().to_path_buf();
        let root_existed = fs::symlink_metadata(&root).is_ok();
        self.ensure_dir(&root, DIR_ROOT_MODE, self.options.expected_uid, 0)?;
        if !root_existed {
            self.tx.created_roots.push(root.clone());
        }
        for (path, mode) in [
            (self.options.layout.bin_dir(), DIR_BIN_MODE),
            (self.options.layout.public_dir(), DIR_ROOT_MODE),
            (self.options.layout.public_keys_dir(), DIR_ROOT_MODE),
            (self.options.layout.observations_dir(), DIR_ROOT_MODE),
            (self.options.layout.logs_dir(), DIR_ROOT_MODE),
            (self.options.layout.keys_dir(), DIR_PRIVATE_MODE),
            (self.options.layout.intents_dir(), DIR_PRIVATE_MODE),
            (self.options.layout.receipts_dir(), DIR_PRIVATE_MODE),
            (self.options.layout.audit_dir(), DIR_PRIVATE_MODE),
            (self.options.layout.state_dir(), DIR_PRIVATE_MODE),
            (self.options.layout.replay_dir(), DIR_PRIVATE_MODE),
            (self.options.layout.vault_dir(), DIR_PRIVATE_MODE),
            (self.options.layout.vault_blobs_dir(), DIR_PRIVATE_MODE),
            (
                self.options.locations.role_state_root.clone(),
                DIR_ROOT_MODE,
            ),
        ] {
            self.ensure_dir(&path, mode, self.options.expected_uid, 0)?;
        }
        let launch_dir = self.options.locations.launch_daemons_dir.clone();
        self.ensure_dir(&launch_dir, DIR_ROOT_MODE, self.options.expected_uid, 0)?;
        Ok(())
    }

    fn create_accounts(&mut self) -> Result<Accounts, InstallError> {
        let existing = self.list_accounts()?;
        let mut used: HashSet<u32> = existing
            .users
            .values()
            .chain(existing.groups.values())
            .copied()
            .collect();
        let mut next: u32 = 450;
        let mut accounts = Accounts::default();
        for role in Role::ALL {
            let user = role_user_name(role).to_string();
            let group = user.clone();
            let existing_uid = existing.users.get(&user).copied();
            let existing_gid = existing.groups.get(&group).copied();
            if existing_uid.is_some() != existing_gid.is_some() {
                return Err(InstallError::ExistingAccount(user));
            }
            if let (Some(uid), Some(gid)) = (existing_uid, existing_gid) {
                self.validate_existing_account(&user, &group, uid, gid)?;
            }
            let uid = match existing_uid {
                Some(uid) => uid,
                None => allocate_id(&mut next, &mut used),
            };
            let gid = match existing_gid {
                Some(gid) => gid,
                None => allocate_id(&mut next, &mut used),
            };
            accounts.roles.insert(
                role,
                Account {
                    user_name: user,
                    group_name: group,
                    uid,
                    gid,
                    created_user: existing_uid.is_none(),
                    created_group: existing_gid.is_none(),
                    home_dir: self.options.locations.role_state_root.join(role.as_str()),
                },
            );
        }
        for role in Role::ALL {
            let account = accounts.roles.get(&role).expect("account assigned");
            if account.created_group {
                self.create_group(account)?;
            }
            if account.created_user {
                self.create_user(account)?;
            }
        }
        Ok(accounts)
    }

    fn list_accounts(&self) -> Result<ExistingAccounts, InstallError> {
        let users = self.dscl_list("/Users", "UniqueID")?;
        let groups = self.dscl_list("/Groups", "PrimaryGroupID")?;
        Ok(ExistingAccounts { users, groups })
    }

    fn dscl_list(&self, record: &str, key: &str) -> Result<HashMap<String, u32>, InstallError> {
        let args = vec![
            ".".to_string(),
            "-list".to_string(),
            record.to_string(),
            key.to_string(),
        ];
        let output = self
            .runner
            .run(&CommandRequest::new(DSCL, args))
            .map_err(|source| InstallError::Command {
                context: format!("list {record}"),
                source: Box::new(source),
            })?;
        let mut values = HashMap::new();
        for line in output.stdout_string().lines() {
            let mut fields = line.split_whitespace();
            let Some(name) = fields.next() else {
                continue;
            };
            let Some(id) = fields.next().and_then(|value| value.parse::<u32>().ok()) else {
                continue;
            };
            values.insert(name.to_string(), id);
        }
        Ok(values)
    }

    fn validate_existing_account(
        &self,
        user: &str,
        group: &str,
        expected_uid: u32,
        expected_gid: u32,
    ) -> Result<(), InstallError> {
        let user_path = format!("/Users/{user}");
        let group_path = format!("/Groups/{group}");
        let uid = self.dscl_read_value(&user_path, "UniqueID", user)?;
        if uid.parse::<u32>().ok() != Some(expected_uid) {
            return Err(account_mismatch(user, "UniqueID does not match dscl -list"));
        }
        let gid = self.dscl_read_value(&user_path, "PrimaryGroupID", user)?;
        if gid.parse::<u32>().ok() != Some(expected_gid) {
            return Err(account_mismatch(
                user,
                "PrimaryGroupID does not match dscl -list",
            ));
        }
        if self.dscl_read_value(&user_path, "UserShell", user)? != "/usr/bin/false" {
            return Err(account_mismatch(user, "UserShell is not /usr/bin/false"));
        }
        if self.dscl_read_value(&user_path, "NFSHomeDirectory", user)? != "/var/empty" {
            return Err(account_mismatch(user, "NFSHomeDirectory is not /var/empty"));
        }
        if self.dscl_read_value(&user_path, "IsHidden", user)? != "1" {
            return Err(account_mismatch(user, "IsHidden is not 1"));
        }
        let auth = self.dscl_read_output(&user_path, user)?;
        if !auth.contains(";DisabledUser;") {
            return Err(account_mismatch(
                user,
                "AuthenticationAuthority lacks ;DisabledUser;",
            ));
        }
        let admin = self.dscl_read_output("/Groups/admin", user)?;
        if admin_members(&admin).iter().any(|member| member == user) {
            return Err(account_mismatch(user, "is a member of admin"));
        }
        let group_gid = self.dscl_read_value(&group_path, "PrimaryGroupID", user)?;
        if group_gid.parse::<u32>().ok() != Some(expected_gid) {
            return Err(account_mismatch(
                user,
                "group PrimaryGroupID does not match",
            ));
        }
        Ok(())
    }

    fn dscl_read_output(&self, path: &str, account: &str) -> Result<String, InstallError> {
        let args = vec![".".to_string(), "-read".to_string(), path.to_string()];
        self.runner
            .run(&CommandRequest::new(DSCL, args))
            .map(|output| output.stdout_string())
            .map_err(|source| InstallError::AccountMismatch {
                account: account.to_string(),
                reason: format!("dscl -read {path} failed: {source}"),
            })
    }

    fn dscl_read_value(
        &self,
        path: &str,
        key: &str,
        account: &str,
    ) -> Result<String, InstallError> {
        let output = self.dscl_read_output(path, account)?;
        parse_dscl_value(&output, key)
            .ok_or_else(|| account_mismatch(account, &format!("missing {key}")))
    }

    fn create_group(&mut self, account: &Account) -> Result<(), InstallError> {
        let path = format!("/Groups/{}", account.group_name);
        self.tx.created_groups.push(account.group_name.clone());
        self.run_batch(
            "create role group",
            vec![
                vec![".", "-create", &path],
                vec![
                    ".",
                    "-create",
                    &path,
                    "PrimaryGroupID",
                    &account.gid.to_string(),
                ],
                vec![".", "-create", &path, "RealName", "CUSTOS role group"],
                vec![".", "-create", &path, "Password", "*"],
            ],
        )?;
        Ok(())
    }

    fn create_user(&mut self, account: &Account) -> Result<(), InstallError> {
        let path = format!("/Users/{}", account.user_name);
        self.tx.created_users.push(account.user_name.clone());
        self.run_batch(
            "create role user",
            vec![
                vec![".", "-create", &path],
                vec![".", "-create", &path, "UniqueID", &account.uid.to_string()],
                vec![
                    ".",
                    "-create",
                    &path,
                    "PrimaryGroupID",
                    &account.gid.to_string(),
                ],
                vec![".", "-create", &path, "RealName", "CUSTOS role user"],
                vec![".", "-create", &path, "NFSHomeDirectory", "/var/empty"],
                vec![".", "-create", &path, "UserShell", "/usr/bin/false"],
                vec![".", "-create", &path, "IsHidden", "1"],
                vec![".", "-create", &path, "Password", "*"],
                vec![
                    ".",
                    "-create",
                    &path,
                    "AuthenticationAuthority",
                    ";DisabledUser;",
                ],
            ],
        )?;
        Ok(())
    }

    fn run_batch(&self, context: &str, batches: Vec<Vec<&str>>) -> Result<(), InstallError> {
        for args in batches {
            run_ok(
                self.runner,
                DSCL,
                args.into_iter().map(str::to_string).collect(),
                context,
            )?;
        }
        Ok(())
    }

    fn create_role_directories(&mut self, accounts: &Accounts) -> Result<(), InstallError> {
        for role in Role::ALL {
            let account = accounts.role(role);
            self.ensure_dir(
                &account.home_dir(),
                DIR_PRIVATE_MODE,
                account.uid,
                account.gid,
            )?;
        }
        Ok(())
    }

    fn create_keys(
        &mut self,
        accounts: &Accounts,
    ) -> Result<(Vec<InstalledRole>, InstallKeyRecord, [u8; 32]), InstallError> {
        let mut roles = Vec::with_capacity(4);
        for role in Role::ALL {
            let account = accounts.role(role);
            let private = self
                .options
                .locations
                .role_state_root
                .join(role.as_str())
                .join("intent.seed");
            let public = self.options.layout.public_key_file(role);
            let (seed, _reused) = self.role_seed(&private, account)?;
            let signer = Ed25519Signer::from_seed(role, seed)
                .map_err(|error| InstallError::Preflight(error.to_string()))?;
            self.write_file(
                &public,
                &signer.public_key_bytes(),
                FILE_PUBLIC_KEY_MODE,
                0,
                0,
                "write role public key",
            )?;
            roles.push(InstalledRole {
                role,
                user_name: account.user_name.clone(),
                group_name: account.group_name.clone(),
                uid: account.uid,
                gid: account.gid,
                private_key_path: private,
                public_key_path: public,
            });
        }
        let (install_key, seed) = self.install_key()?;
        let install_seed_path = self.options.layout.install_key_seed();
        if fs::symlink_metadata(&install_seed_path).is_err() {
            self.write_seed(
                &install_seed_path,
                &self.options.layout.keys_dir(),
                &seed,
                0,
                0,
            )?;
        }
        let key = MarkerKey::from_seed(seed).map_err(InstallError::Marker)?;
        let install_public = self.options.layout.install_key_public();
        self.write_public_key_owned(&install_public, key.public_key_bytes(), 0, 0)?;
        Ok((roles, install_key, seed))
    }

    fn role_seed(
        &mut self,
        path: &Path,
        account: &Account,
    ) -> Result<([u8; 32], bool), InstallError> {
        if fs::symlink_metadata(path).is_ok() {
            let seed =
                crate::marker::read_seed(path, account.uid, 0o400).map_err(InstallError::Marker)?;
            return Ok((seed, true));
        }
        let seed = generate_seed().map_err(InstallError::Marker)?;
        self.write_seed(
            path,
            &self.options.locations.role_state_root,
            &seed,
            account.uid,
            account.gid,
        )?;
        Ok((seed, false))
    }

    fn install_key(&mut self) -> Result<(InstallKeyRecord, [u8; 32]), InstallError> {
        let seed_path = self.options.layout.install_key_seed();
        if fs::symlink_metadata(&seed_path).is_ok() {
            let seed =
                crate::marker::read_seed(&seed_path, 0, 0o400).map_err(InstallError::Marker)?;
            let key = MarkerKey::from_seed(seed).map_err(InstallError::Marker)?;
            return Ok((
                InstallKeyRecord {
                    key_id: key.key_id().to_string(),
                    public_path: self.options.layout.install_key_public(),
                    seed_path,
                },
                seed,
            ));
        }
        let seed = generate_seed().map_err(InstallError::Marker)?;
        let key = MarkerKey::from_seed(seed).map_err(InstallError::Marker)?;
        Ok((
            InstallKeyRecord {
                key_id: key.key_id().to_string(),
                public_path: self.options.layout.install_key_public(),
                seed_path,
            },
            seed,
        ))
    }

    fn install_binaries(&mut self) -> Result<(), InstallError> {
        let expected = verify_binary_manifest(&self.options.source_dir)?;
        for binary in [
            INSTALLER_BINARY,
            MONITOR_BINARY,
            EXECUTOR_BINARY,
            ROLE_BINARY,
        ] {
            let source = self.options.source_dir.join(binary);
            let metadata =
                fs::symlink_metadata(&source).map_err(|source_error| InstallError::Io {
                    context: "inspect source binary",
                    path: source.clone(),
                    source: source_error,
                })?;
            if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
                return Err(InstallError::Preflight(format!(
                    "source binary must be a regular non-symlink file: {}",
                    source.display()
                )));
            }
            let bytes = fs::read(&source).map_err(|source_error| InstallError::Io {
                context: "read source binary",
                path: source.clone(),
                source: source_error,
            })?;
            let digest = crate::canonical::sha256_hex(&bytes);
            let expected_digest = expected.get(binary).ok_or_else(|| {
                InstallError::Preflight(format!("binary checksum manifest does not list {binary}"))
            })?;
            if &digest != expected_digest {
                return Err(InstallError::Preflight(format!(
                    "source binary {binary} does not match the checksum manifest"
                )));
            }
            let destination = self.options.layout.bin_dir().join(binary);
            self.write_file(&destination, &bytes, 0o755, 0, 0, "install helper binary")?;
        }
        Ok(())
    }

    fn create_logs(&mut self, accounts: &Accounts) -> Result<(), InstallError> {
        let mut paths: HashMap<PathBuf, crate::installer::ServiceUser> = HashMap::new();
        for daemon in &self.plan.daemons {
            paths.insert(daemon.stdout_path.clone(), daemon.run_as);
            paths.insert(daemon.stderr_path.clone(), daemon.run_as);
        }
        for (path, run_as) in paths {
            let (uid, gid) = match run_as {
                crate::installer::ServiceUser::Root => (0, 0),
                crate::installer::ServiceUser::Role(role) => {
                    let account = accounts.role(role);
                    (account.uid, account.gid)
                }
            };
            self.write_file(&path, b"", FILE_PRIVATE_MODE, uid, gid, "create daemon log")?;
        }
        Ok(())
    }

    fn write_plists(&mut self) -> Result<(), InstallError> {
        let plists: Vec<(PathBuf, String)> = self
            .plan
            .daemons
            .iter()
            .map(|daemon| (daemon.plist_path.clone(), render_plist(daemon)))
            .collect();
        for (path, text) in &plists {
            self.write_file(
                path,
                text.as_bytes(),
                FILE_MARKER_MODE,
                0,
                0,
                "write LaunchDaemon plist",
            )?;
        }
        let paths: Vec<PathBuf> = plists.into_iter().map(|(path, _)| path).collect();
        for path in paths {
            run_ok(
                self.runner,
                PLUTIL,
                vec!["-lint".to_string(), path.display().to_string()],
                "plutil lint",
            )?;
        }
        Ok(())
    }

    fn bootstrap_services(&mut self) -> Result<(), InstallError> {
        for daemon in &self.plan.daemons {
            run_ok(
                self.runner,
                LAUNCHCTL,
                vec![
                    "bootstrap".to_string(),
                    "system".to_string(),
                    daemon.plist_path.display().to_string(),
                ],
                "launchctl bootstrap",
            )?;
            self.tx.bootstrapped_labels.push(daemon.label.clone());
            run_ok(
                self.runner,
                LAUNCHCTL,
                vec!["print".to_string(), format!("system/{}", daemon.label)],
                "launchctl print",
            )?;
        }
        Ok(())
    }

    fn write_install_record(
        &mut self,
        roles: Vec<InstalledRole>,
        install_key: InstallKeyRecord,
    ) -> Result<InstallRecord, InstallError> {
        let existing = if self.options.upgrade {
            read_install_record(&self.options.layout, self.options.expected_uid).ok()
        } else {
            None
        };
        let install_id = match existing.as_ref() {
            Some(record) => record.install_id.clone(),
            None => random_install_id()?,
        };
        let epoch = existing
            .as_ref()
            .map(|record| record.epoch.saturating_add(1))
            .unwrap_or(1);
        let target_hash = selftest_target_hash(&install_id, epoch, &install_key.key_id);
        let record = InstallRecord {
            schema: INSTALL_RECORD_SCHEMA.to_string(),
            install_id,
            epoch,
            installed_at_unix: self.options.now_unix,
            build_hash: build_hash(),
            charter_hash: charter_hash(),
            selftest_target_hash: target_hash,
            install_key_id: install_key.key_id,
            install_key_public: install_key.public_path,
            install_key_seed: install_key.seed_path,
            layout: InstalledLayout {
                root: self.options.layout.root().to_path_buf(),
                launch_daemons_dir: self.options.locations.launch_daemons_dir.clone(),
                role_state_root: self.options.locations.role_state_root.clone(),
            },
            roles,
            upgraded_from_epoch: existing.map(|record| record.epoch),
        };
        let bytes = serde_json::to_vec_pretty(&record).map_err(|error| {
            InstallError::Preflight(format!("serialize install record: {error}"))
        })?;
        self.write_file(
            &self.options.layout.install_record(),
            &bytes,
            FILE_MARKER_MODE,
            0,
            0,
            "write install record",
        )?;
        self.write_file(
            &self.options.layout.epoch_file(),
            format!("{epoch}\n").as_bytes(),
            FILE_PRIVATE_MODE,
            0,
            0,
            "write epoch",
        )?;
        Ok(record)
    }

    fn write_vault_and_anchor(
        &mut self,
        record: &InstallRecord,
        install_seed: [u8; 32],
    ) -> Result<(), InstallError> {
        let audit_log = self.options.layout.audit_log();
        if fs::symlink_metadata(&audit_log).is_err() {
            self.write_file(
                &audit_log,
                b"",
                FILE_PRIVATE_MODE,
                self.options.expected_uid,
                0,
                "create audit log",
            )?;
        }
        let mut sources = Vec::new();
        for binary in [
            INSTALLER_BINARY,
            MONITOR_BINARY,
            EXECUTOR_BINARY,
            ROLE_BINARY,
        ] {
            sources.push(VaultSource::new(
                self.options.layout.bin_dir().join(binary),
                0o755,
            ));
        }
        for daemon in &self.plan.daemons {
            sources.push(VaultSource::new(&daemon.plist_path, FILE_MARKER_MODE));
        }
        sources.push(VaultSource::new(
            self.options.layout.install_record(),
            FILE_MARKER_MODE,
        ));
        sources.push(VaultSource::new(
            self.options.layout.epoch_file(),
            FILE_PRIVATE_MODE,
        ));
        // The audit log is append-only session evidence, not a baseline file.
        // It is created for the installed layout but never restored from the
        // vault; restoring it would erase audit entries.

        let rows = vault::read_sources(&sources, self.options.expected_uid)
            .map_err(InstallError::Vault)?;
        for (entry, bytes) in &rows {
            let blob = vault::blob_path(&self.options.layout, &entry.sha256);
            match fs::symlink_metadata(&blob) {
                Ok(_) => {
                    validate_existing_file(&blob, self.options.expected_uid, VAULT_BLOB_MODE)?;
                    let stored = fs::read(&blob).map_err(|source| InstallError::Io {
                        context: "read existing vault blob",
                        path: blob.clone(),
                        source,
                    })?;
                    if crate::canonical::sha256_hex(&stored) != entry.sha256 {
                        self.write_file(
                            &blob,
                            bytes,
                            VAULT_BLOB_MODE,
                            self.options.expected_uid,
                            0,
                            "repair vault blob",
                        )?;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    self.write_file(
                        &blob,
                        bytes,
                        VAULT_BLOB_MODE,
                        self.options.expected_uid,
                        0,
                        "write vault blob",
                    )?;
                }
                Err(source) => {
                    return Err(InstallError::Io {
                        context: "inspect vault blob",
                        path: blob,
                        source,
                    });
                }
            }
        }

        let key = MarkerKey::from_seed(install_seed).map_err(InstallError::Marker)?;
        let mut manifest = vault::build_manifest(
            &record.install_id,
            record.epoch,
            self.options.now_unix,
            rows.into_iter().map(|(entry, _)| entry).collect(),
        );
        vault::sign_manifest(&mut manifest, &key).map_err(InstallError::Vault)?;
        let manifest_bytes = vault::manifest_bytes(&manifest).map_err(InstallError::Vault)?;
        self.write_file(
            &self.options.layout.vault_manifest(),
            &manifest_bytes,
            FILE_PRIVATE_MODE,
            self.options.expected_uid,
            0,
            "write vault manifest",
        )?;
        let mut anchor = vault::build_anchor(
            record.epoch,
            record.epoch,
            &crate::canonical::sha256_hex(&manifest_bytes),
            self.options.now_unix,
        );
        vault::sign_anchor(&mut anchor, &key).map_err(InstallError::Vault)?;
        let anchor_bytes = vault::anchor_bytes(&anchor).map_err(InstallError::Vault)?;
        self.write_file(
            &self.options.layout.anchor_file(),
            &anchor_bytes,
            FILE_PRIVATE_MODE,
            self.options.expected_uid,
            0,
            "write generation anchor",
        )?;
        Ok(())
    }

    fn ensure_dir(
        &mut self,
        path: &Path,
        mode: u32,
        uid: u32,
        gid: u32,
    ) -> Result<(), InstallError> {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(InstallError::Layout(LayoutError::Symlink(
                    path.to_path_buf(),
                )));
            }
            Ok(metadata) if metadata.is_dir() => {
                validate_existing_dir(path, uid, mode)?;
                return Ok(());
            }
            Ok(_) => {
                return Err(InstallError::Layout(LayoutError::NotDirectory(
                    path.to_path_buf(),
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(InstallError::Io {
                    context: "inspect directory",
                    path: path.to_path_buf(),
                    source,
                });
            }
        }
        fs::create_dir(path).map_err(|source| InstallError::Io {
            context: "create directory",
            path: path.to_path_buf(),
            source,
        })?;
        self.tx.created_dirs.push(path.to_path_buf());
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|source| {
            InstallError::Io {
                context: "chmod new directory",
                path: path.to_path_buf(),
                source,
            }
        })?;
        self.ownership
            .chown(path, uid, gid)
            .map_err(|source| InstallError::Io {
                context: "chown new directory",
                path: path.to_path_buf(),
                source,
            })?;
        Ok(())
    }

    fn write_file(
        &mut self,
        path: &Path,
        bytes: &[u8],
        mode: u32,
        uid: u32,
        gid: u32,
        context: &'static str,
    ) -> Result<(), InstallError> {
        let staging = path.parent().ok_or_else(|| InstallError::Io {
            context,
            path: path.to_path_buf(),
            source: io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent"),
        })?;
        self.write_file_staged(
            path,
            staging,
            bytes,
            WriteSpec {
                mode,
                uid,
                gid,
                context,
            },
        )
    }

    fn write_file_staged(
        &mut self,
        path: &Path,
        staging_dir: &Path,
        bytes: &[u8],
        spec: WriteSpec,
    ) -> Result<(), InstallError> {
        let existed = match fs::symlink_metadata(path) {
            Ok(metadata) => {
                if metadata.is_dir() {
                    return Err(InstallError::Layout(LayoutError::NotRegularFile(
                        path.to_path_buf(),
                    )));
                }
                self.tx.backup_existing(path)?;
                true
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(source) => {
                return Err(InstallError::Io {
                    context: spec.context,
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        if !existed {
            self.tx.created_files.push(path.to_path_buf());
        }
        atomic_write_file(path, staging_dir, bytes, spec, self.ownership)?;
        Ok(())
    }

    fn write_seed(
        &mut self,
        path: &Path,
        staging_dir: &Path,
        seed: &[u8; 32],
        uid: u32,
        gid: u32,
    ) -> Result<(), InstallError> {
        self.write_file_staged(
            path,
            staging_dir,
            seed,
            WriteSpec {
                mode: 0o400,
                uid,
                gid,
                context: "write private Ed25519 seed",
            },
        )
    }

    fn write_public_key_owned(
        &mut self,
        path: &Path,
        key: [u8; 32],
        uid: u32,
        gid: u32,
    ) -> Result<(), InstallError> {
        self.write_file(
            path,
            &key,
            FILE_PUBLIC_KEY_MODE,
            uid,
            gid,
            "write public Ed25519 key",
        )
    }
}

#[derive(Default)]
struct Accounts {
    roles: HashMap<Role, Account>,
}

impl Accounts {
    fn role(&self, role: Role) -> &Account {
        self.roles.get(&role).expect("role account")
    }
}

struct Account {
    user_name: String,
    group_name: String,
    uid: u32,
    gid: u32,
    created_user: bool,
    created_group: bool,
    home_dir: PathBuf,
}

impl Account {
    fn home_dir(&self) -> PathBuf {
        self.home_dir.clone()
    }
}

struct ExistingAccounts {
    users: HashMap<String, u32>,
    groups: HashMap<String, u32>,
}

struct InstallKeyRecord {
    key_id: String,
    public_path: PathBuf,
    seed_path: PathBuf,
}

fn account_mismatch(account: &str, reason: &str) -> InstallError {
    InstallError::AccountMismatch {
        account: account.to_string(),
        reason: reason.to_string(),
    }
}

fn parse_dscl_value(output: &str, key: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix(&format!("{key}:")) {
            return Some(value.trim().to_string());
        }
    }
    None
}

fn admin_members(output: &str) -> Vec<String> {
    parse_dscl_value(output, "GroupMembership")
        .map(|value| value.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

fn read_dscl_output(runner: &dyn CommandRunner, path: &str) -> Result<String, InstallError> {
    runner
        .run(&CommandRequest::new(
            DSCL,
            vec![".".to_string(), "-read".to_string(), path.to_string()],
        ))
        .map(|output| output.stdout_string())
        .map_err(|source| InstallError::Command {
            context: format!("dscl -read {path}"),
            source: Box::new(source),
        })
}

fn read_dscl_value(runner: &dyn CommandRunner, path: &str, key: &str) -> Option<String> {
    read_dscl_output(runner, path)
        .ok()
        .and_then(|output| parse_dscl_value(&output, key))
}

fn remove_empty_dir(path: &Path, allowed_root: &Path, removed: &mut Vec<PathBuf>) {
    if !path.starts_with(allowed_root) || path == allowed_root {
        return;
    }
    let Ok(mut entries) = fs::read_dir(path) else {
        return;
    };
    if entries.next().is_none() && fs::remove_dir(path).is_ok() {
        removed.push(path.to_path_buf());
    }
}

pub(crate) fn atomic_write_file(
    path: &Path,
    staging_dir: &Path,
    bytes: &[u8],
    spec: WriteSpec,
    ownership: &dyn Ownership,
) -> Result<(), InstallError> {
    let mode = spec.mode;
    let uid = spec.uid;
    let gid = spec.gid;
    let context = spec.context;
    let staging = fs::symlink_metadata(staging_dir).map_err(|source| InstallError::Io {
        context: "inspect staging directory",
        path: staging_dir.to_path_buf(),
        source,
    })?;
    if staging.file_type().is_symlink() || !staging.is_dir() {
        return Err(InstallError::Layout(LayoutError::NotDirectory(
            staging_dir.to_path_buf(),
        )));
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let temp = staging_dir.join(format!(
        ".custos-tmp-{}-{}-{name}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|source| InstallError::Io {
                context,
                path: temp.clone(),
                source,
            })?;
        file.write_all(bytes).map_err(|source| InstallError::Io {
            context,
            path: temp.clone(),
            source,
        })?;
        file.sync_all().map_err(|source| InstallError::Io {
            context,
            path: temp.clone(),
            source,
        })?;
        file.set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|source| InstallError::Io {
                context,
                path: temp.clone(),
                source,
            })?;
        ownership
            .chown(&temp, uid, gid)
            .map_err(|source| InstallError::Io {
                context,
                path: temp.clone(),
                source,
            })?;
        drop(file);
        // The temp file was already chowned before the rename. Renaming
        // preserves ownership and mode; a second path-based chown would
        // reintroduce a symlink race in a role-owned destination directory.
        fs::rename(&temp, path).map_err(|source| InstallError::Io {
            context,
            path: path.to_path_buf(),
            source,
        })?;
        if let Ok(dir) = File::open(staging_dir) {
            let _ = dir.sync_all();
        }
        if let Some(parent) = path.parent()
            && parent != staging_dir
            && let Ok(dir) = File::open(parent)
        {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn allocate_id(next: &mut u32, used: &mut HashSet<u32>) -> u32 {
    while used.contains(next) {
        *next = next.saturating_add(1);
    }
    let value = *next;
    used.insert(value);
    *next = next.saturating_add(1);
    value
}

fn role_user_name(role: Role) -> &'static str {
    match role {
        Role::Core => "_custos_core",
        Role::Warden => "_custos_warden",
        Role::Anchor => "_custos_anchor",
        Role::Sentinel => "_custos_sentinel",
    }
}

fn random_install_id() -> Result<String, InstallError> {
    use crate::canonical::hex_encode;
    let seed = generate_seed().map_err(InstallError::Marker)?;
    Ok(hex_encode(&seed[..16]))
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn render_plist(daemon: &LaunchDaemonPlan) -> String {
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n");
    out.push_str("<plist version=\"1.0\">\n<dict>\n");
    out.push_str("  <key>Label</key>\n  <string>");
    out.push_str(&xml_escape(&daemon.label));
    out.push_str("</string>\n  <key>ProgramArguments</key>\n  <array>\n    <string>");
    out.push_str(&xml_escape(&daemon.program.display().to_string()));
    out.push_str("</string>\n");
    for arg in &daemon.arguments {
        out.push_str("    <string>");
        out.push_str(&xml_escape(arg));
        out.push_str("</string>\n");
    }
    out.push_str("  </array>\n");
    out.push_str("  <key>UserName</key>\n  <string>");
    out.push_str(&xml_escape(daemon.user_name()));
    out.push_str("</string>\n  <key>GroupName</key>\n  <string>");
    out.push_str(&xml_escape(daemon.group_name()));
    out.push_str("</string>\n  <key>Umask</key>\n  <integer>63</integer>\n");
    out.push_str("  <key>WorkingDirectory</key>\n  <string>");
    out.push_str(&xml_escape(&daemon.working_directory.display().to_string()));
    out.push_str("</string>\n  <key>StandardOutPath</key>\n  <string>");
    out.push_str(&xml_escape(&daemon.stdout_path.display().to_string()));
    out.push_str("</string>\n  <key>StandardErrorPath</key>\n  <string>");
    out.push_str(&xml_escape(&daemon.stderr_path.display().to_string()));
    out.push_str(
        "</string>\n  <key>RunAtLoad</key>\n  <true/>\n  <key>KeepAlive</key>\n  <true/>\n",
    );
    out.push_str("  <key>ThrottleInterval</key>\n  <integer>");
    out.push_str(&daemon.throttle_interval_secs.to_string());
    out.push_str("</integer>\n</dict>\n</plist>\n");
    out
}

/// One uninstall request.
#[derive(Clone, Debug)]
pub struct UninstallOptions {
    pub layout: RootLayout,
    pub locations: InstallLocations,
    pub expected_uid: u32,
    pub purge: bool,
    pub purge_users: bool,
    pub now_unix: i64,
}

impl UninstallOptions {
    pub fn production(layout: RootLayout) -> Self {
        Self {
            layout,
            locations: InstallLocations::default(),
            expected_uid: 0,
            purge: false,
            purge_users: false,
            now_unix: unix_now(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UninstallReceipt {
    pub schema: String,
    pub removed_at_unix: i64,
    pub install_id: Option<String>,
    pub purge: bool,
    pub purge_users: bool,
    pub removed_paths: Vec<String>,
    pub removed_users: Vec<String>,
    pub removed_groups: Vec<String>,
    #[serde(default)]
    pub skipped_users: Vec<String>,
    #[serde(default)]
    pub skipped_groups: Vec<String>,
    pub receipt_path: String,
}

#[derive(Clone, Debug)]
pub struct UninstallOutcome {
    pub receipt: UninstallReceipt,
}

/// Uninstall through the same runner/ownership injection. Without `purge`,
/// state keys/audit/receipts are retained; plists, binaries, the signed marker,
/// and install record are removed. With `purge`, allowlisted state directories
/// and role directories are removed, but the uninstall receipt is retained.
pub fn uninstall(
    options: &UninstallOptions,
    runner: &dyn CommandRunner,
    ownership: &dyn Ownership,
) -> Result<UninstallOutcome, InstallError> {
    let plan = InstallerPlan::advanced_with_locations(&options.layout, &options.locations)
        .map_err(|error| InstallError::Preflight(error.to_string()))?;
    if fs::symlink_metadata(options.layout.root()).is_ok() {
        options
            .layout
            .validate(options.expected_uid, false)
            .map_err(|error| InstallError::Preflight(format!("uninstall root: {error}")))?;
    }
    let record = read_install_record(&options.layout, options.expected_uid).ok();
    let mut removed_paths = Vec::new();
    for daemon in &plan.daemons {
        let _ = runner.run(&CommandRequest::new(
            LAUNCHCTL,
            vec!["bootout".to_string(), format!("system/{}", daemon.label)],
        ));
    }
    for daemon in &plan.daemons {
        remove_known_file(
            &daemon.plist_path,
            &options.locations.launch_daemons_dir,
            &mut removed_paths,
        );
    }
    for binary in [
        INSTALLER_BINARY,
        MONITOR_BINARY,
        EXECUTOR_BINARY,
        ROLE_BINARY,
    ] {
        remove_known_file(
            &options.layout.bin_dir().join(binary),
            &options.layout.bin_dir(),
            &mut removed_paths,
        );
    }
    remove_empty_dir(
        &options.layout.bin_dir(),
        options.layout.root(),
        &mut removed_paths,
    );
    remove_known_file(
        &options.layout.advanced_marker(),
        &options.layout.public_dir(),
        &mut removed_paths,
    );
    remove_known_file(
        &options.layout.safe_mode_marker(),
        &options.layout.public_dir(),
        &mut removed_paths,
    );
    remove_known_file(
        &options.layout.install_record(),
        options.layout.root(),
        &mut removed_paths,
    );
    remove_known_file(
        &options.layout.anchor_file(),
        &options.layout.state_dir(),
        &mut removed_paths,
    );
    remove_known_tree(
        &options.layout.vault_dir(),
        options.layout.root(),
        &mut removed_paths,
    );
    if options.purge {
        for path in [
            options.layout.public_dir(),
            options.layout.observations_dir(),
            options.layout.keys_dir(),
            options.layout.intents_dir(),
            options.layout.receipts_dir(),
            options.layout.audit_dir(),
            options.layout.state_dir(),
            options.layout.replay_dir(),
            options.layout.vault_dir(),
            options.layout.logs_dir(),
        ] {
            remove_known_tree(&path, options.layout.root(), &mut removed_paths);
        }
        for role in Role::ALL {
            remove_known_tree(
                &options.locations.role_state_root.join(role.as_str()),
                &options.locations.role_state_root,
                &mut removed_paths,
            );
        }
    }

    let mut removed_users = Vec::new();
    let mut removed_groups = Vec::new();
    let mut skipped_users = Vec::new();
    let mut skipped_groups = Vec::new();
    if options.purge_users {
        for role in Role::ALL {
            remove_known_tree(
                &options.locations.role_state_root.join(role.as_str()),
                &options.locations.role_state_root,
                &mut removed_paths,
            );
        }
        for role in Role::ALL {
            let user = role_user_name(role);
            let Some(record) = record.as_ref() else {
                skipped_users.push(user.to_string());
                skipped_groups.push(user.to_string());
                continue;
            };
            let Some(installed) = record.role(role) else {
                skipped_users.push(user.to_string());
                skipped_groups.push(user.to_string());
                continue;
            };
            let uid = read_dscl_value(runner, &format!("/Users/{user}"), "UniqueID")
                .and_then(|value| value.parse::<u32>().ok());
            let gid = read_dscl_value(runner, &format!("/Users/{user}"), "PrimaryGroupID")
                .and_then(|value| value.parse::<u32>().ok());
            let group_gid = read_dscl_value(runner, &format!("/Groups/{user}"), "PrimaryGroupID")
                .and_then(|value| value.parse::<u32>().ok());
            if uid != Some(installed.uid) || gid != Some(installed.gid) {
                skipped_users.push(user.to_string());
                skipped_groups.push(user.to_string());
                continue;
            }
            if group_gid != Some(installed.gid) {
                skipped_users.push(user.to_string());
                skipped_groups.push(user.to_string());
                continue;
            }
            if runner
                .run(&CommandRequest::new(
                    DSCL,
                    vec![
                        ".".to_string(),
                        "-delete".to_string(),
                        format!("/Users/{user}"),
                    ],
                ))
                .is_ok()
            {
                removed_users.push(user.to_string());
            }
            if runner
                .run(&CommandRequest::new(
                    DSCL,
                    vec![
                        ".".to_string(),
                        "-delete".to_string(),
                        format!("/Groups/{user}"),
                    ],
                ))
                .is_ok()
            {
                removed_groups.push(user.to_string());
            }
        }
    }

    let root = options.layout.root().to_path_buf();
    if fs::symlink_metadata(&root).is_err() {
        fs::create_dir_all(&root).map_err(|source| InstallError::Io {
            context: "create uninstall receipt root",
            path: root.clone(),
            source,
        })?;
        fs::set_permissions(&root, fs::Permissions::from_mode(DIR_ROOT_MODE)).map_err(
            |source| InstallError::Io {
                context: "chmod uninstall receipt root",
                path: root.clone(),
                source,
            },
        )?;
        ownership
            .chown(&root, 0, 0)
            .map_err(|source| InstallError::Io {
                context: "chown uninstall receipt root",
                path: root.clone(),
                source,
            })?;
    }
    let receipt_path = root.join("uninstall-receipt.json");
    let receipt = UninstallReceipt {
        schema: "verlinpark.custos_root_uninstall/v1".to_string(),
        removed_at_unix: options.now_unix,
        install_id: record.as_ref().map(|record| record.install_id.clone()),
        purge: options.purge,
        purge_users: options.purge_users,
        removed_paths: removed_paths
            .iter()
            .map(|path| path.display().to_string())
            .collect(),
        removed_users,
        removed_groups,
        skipped_users,
        skipped_groups,
        receipt_path: receipt_path.display().to_string(),
    };
    let bytes = serde_json::to_vec_pretty(&receipt).map_err(|error| {
        InstallError::Preflight(format!("serialize uninstall receipt: {error}"))
    })?;
    write_standalone_file(&receipt_path, &bytes, FILE_PRIVATE_MODE, 0, 0, ownership)?;
    Ok(UninstallOutcome { receipt })
}

fn remove_known_file(path: &Path, allowed_parent: &Path, removed: &mut Vec<PathBuf>) {
    if path.parent() != Some(allowed_parent) {
        return;
    }
    if fs::symlink_metadata(path).is_ok() && fs::remove_file(path).is_ok() {
        removed.push(path.to_path_buf());
    }
}

fn remove_known_tree(path: &Path, allowed_root: &Path, removed: &mut Vec<PathBuf>) {
    if !path.starts_with(allowed_root) || path == allowed_root {
        return;
    }
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if metadata.file_type().is_symlink() || metadata.is_file() {
        if fs::remove_file(path).is_ok() {
            removed.push(path.to_path_buf());
        }
    } else if metadata.is_dir() && fs::remove_dir_all(path).is_ok() {
        removed.push(path.to_path_buf());
    }
}

fn write_standalone_file(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    uid: u32,
    gid: u32,
    ownership: &dyn Ownership,
) -> Result<(), InstallError> {
    let staging = path.parent().ok_or_else(|| InstallError::Io {
        context: "write receipt",
        path: path.to_path_buf(),
        source: io::Error::new(io::ErrorKind::InvalidInput, "receipt has no parent"),
    })?;
    atomic_write_file(
        path,
        staging,
        bytes,
        WriteSpec {
            mode,
            uid,
            gid,
            context: "write receipt",
        },
        ownership,
    )
}

/// Read-only install verification result.
#[derive(Clone, Debug, Serialize)]
pub struct InstallVerification {
    pub installed: bool,
    pub epoch: Option<u64>,
    pub install_id: Option<String>,
    pub target_hash: Option<String>,
    pub status: crate::status::RootStatus,
    pub issues: Vec<String>,
}

/// Verify the installed file modes, record, audit chain, and status without
/// writing anything.
#[derive(Clone, Debug)]
pub struct RotateRoleOptions {
    pub layout: RootLayout,
    pub locations: InstallLocations,
    pub expected_uid: u32,
    pub role: Role,
    pub now_unix: i64,
    pub grace_secs: u64,
    /// Test-only owner override for fixtures that cannot chown role state.
    pub role_uid_override: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotateRoleOutcome {
    pub role: Role,
    pub old_key_id: String,
    pub new_key_id: String,
    pub public_path: PathBuf,
    pub private_path: PathBuf,
    pub services_restart_required: bool,
}

/// Rotate one role signing key. The old key is replaced in the root-owned role
/// state and the published `public/keys` copy; this immediately revokes old
/// intents signed by that role. The role daemon must be restarted to pick up
/// the new private seed. The install key, marker, and epoch are unchanged.
pub fn rotate_role_key(
    options: &RotateRoleOptions,
    ownership: &dyn Ownership,
) -> Result<RotateRoleOutcome, InstallError> {
    let record = read_install_record(&options.layout, options.expected_uid)?;
    let installed = record.role(options.role).ok_or_else(|| {
        InstallError::Preflight(format!("role {} is not installed", options.role))
    })?;
    if let crate::key_rotation_journal::RotationRecovery::Completed {
        old_key_id,
        new_key_id,
    } = crate::key_rotation_journal::recover_role_rotation(
        &options.layout,
        &record,
        options.role,
        options.role_uid_override,
        options.expected_uid,
        options.now_unix,
        ownership,
    )? {
        return Ok(RotateRoleOutcome {
            role: options.role,
            old_key_id,
            new_key_id,
            public_path: installed.public_key_path.clone(),
            private_path: installed.private_key_path.clone(),
            services_restart_required: true,
        });
    }
    let role_dir = installed
        .private_key_path
        .parent()
        .ok_or_else(|| InstallError::Preflight("role seed has no parent directory".into()))?;
    let role_uid = options.role_uid_override.unwrap_or(installed.uid);
    validate_existing_dir(role_dir, role_uid, DIR_PRIVATE_MODE)?;
    let old_seed = read_seed(&installed.private_key_path, role_uid, 0o400)?;
    let old_public =
        crate::marker::load_public_key(&installed.public_key_path, options.expected_uid)?;
    let old_signer = Ed25519Signer::from_seed(options.role, old_seed)
        .map_err(|error| InstallError::Preflight(error.to_string()))?;
    if old_signer.public_key_bytes() != old_public {
        return Err(InstallError::Preflight(
            "installed role seed does not match its public key".into(),
        ));
    }
    let install_seed = read_seed(
        &options.layout.install_key_seed(),
        options.expected_uid,
        0o400,
    )?;
    let old_history = crate::key_history::ensure_initial(
        &options.layout,
        &record,
        install_seed,
        options.expected_uid,
        options.now_unix,
        ownership,
    )?;
    let history_before = crate::key_history::snapshot(&options.layout)?;
    let generation_before =
        crate::key_history::read_generation(&options.layout, options.expected_uid)?;
    let record_before =
        fs::read(options.layout.install_record()).map_err(|source| InstallError::Io {
            context: "read install record before role rotation",
            path: options.layout.install_record(),
            source,
        })?;
    let marker_path = options.layout.advanced_marker();
    let marker_existing = match fs::symlink_metadata(&marker_path) {
        Ok(_) => {
            let marker = crate::marker::read_signed_marker(&options.layout, options.expected_uid)?;
            let bytes = fs::read(&marker_path).map_err(|source| InstallError::Io {
                context: "read Advanced marker before role rotation",
                path: marker_path.clone(),
                source,
            })?;
            Some((marker, bytes))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(source) => {
            return Err(InstallError::Io {
                context: "inspect Advanced marker before role rotation",
                path: marker_path,
                source,
            });
        }
    };
    let marker_before = marker_existing.as_ref().map(|(_, bytes)| bytes.as_slice());
    let old_key_id = crate::intent::key_id_for_public_key(&old_public);
    let new_seed = generate_seed().map_err(InstallError::Marker)?;
    let new_signer = Ed25519Signer::from_seed(options.role, new_seed)
        .map_err(|error| InstallError::Preflight(error.to_string()))?;
    let new_public = new_signer.public_key_bytes();
    let new_key_id = crate::intent::key_id_for_public_key(&new_public);
    crate::key_rotation_journal::write_journal(
        &options.layout,
        &record,
        crate::key_rotation_journal::RotationOperation::Role,
        Some(options.role),
        record.epoch,
        record.epoch,
        &old_public,
        &new_public,
        Some(old_history),
        options.grace_secs,
        old_seed,
        options.now_unix,
        options.expected_uid,
        ownership,
    )?;

    atomic_write_file(
        &installed.private_key_path,
        role_dir,
        &new_seed,
        WriteSpec {
            mode: 0o400,
            uid: role_uid,
            gid: installed.gid,
            context: "rotate role private seed",
        },
        ownership,
    )?;
    if let Err(error) = atomic_write_file(
        &installed.public_key_path,
        &options.layout.keys_dir(),
        &new_public,
        WriteSpec {
            mode: FILE_PUBLIC_KEY_MODE,
            uid: options.expected_uid,
            gid: 0,
            context: "rotate role public key",
        },
        ownership,
    ) {
        return Err(rollback_role_rotation_failure(
            options,
            installed,
            role_dir,
            &old_seed,
            role_uid,
            &old_public,
            history_before.as_deref(),
            generation_before,
            marker_before,
            &record_before,
            ownership,
            error,
        ));
    }
    if let Err(error) = crate::action::publish_public_keys(&options.layout, options.expected_uid) {
        return Err(rollback_role_rotation_failure(
            options,
            installed,
            role_dir,
            &old_seed,
            role_uid,
            &old_public,
            history_before.as_deref(),
            generation_before,
            marker_before,
            &record_before,
            ownership,
            error.into(),
        ));
    }
    let rotated_history = match crate::key_history::rotate_role(
        &options.layout,
        &record,
        install_seed,
        options.role,
        &new_public,
        options.grace_secs,
        options.expected_uid,
        options.now_unix,
        ownership,
    ) {
        Ok(history) => history,
        Err(error) => {
            return Err(rollback_role_rotation_failure(
                options,
                installed,
                role_dir,
                &old_seed,
                role_uid,
                &old_public,
                history_before.as_deref(),
                generation_before,
                marker_before,
                &record_before,
                ownership,
                error.into(),
            ));
        }
    };
    if let Err(error) = crate::key_history::bind_generation(
        &options.layout,
        rotated_history.generation,
        options.expected_uid,
        ownership,
    ) {
        return Err(rollback_role_rotation_failure(
            options,
            installed,
            role_dir,
            &old_seed,
            role_uid,
            &old_public,
            history_before.as_deref(),
            generation_before,
            marker_before,
            &record_before,
            ownership,
            error.into(),
        ));
    }
    if let Some((mut marker, _)) = marker_existing.as_ref().cloned() {
        let install_key = MarkerKey::from_seed(install_seed).map_err(InstallError::Marker)?;
        marker.key_history_generation = rotated_history.generation;
        install_key
            .sign_marker(&mut marker)
            .map_err(InstallError::Marker)?;
        if let Err(error) =
            crate::marker::write_marker(&options.layout, options.expected_uid, &marker)
        {
            return Err(rollback_role_rotation_failure(
                options,
                installed,
                role_dir,
                &old_seed,
                role_uid,
                &old_public,
                history_before.as_deref(),
                generation_before,
                marker_before,
                &record_before,
                ownership,
                error.into(),
            ));
        }
    }
    let target_hash = crate::canonical::sha256_hex(
        format!(
            "KEY-ROTATE-01\0{}\0{}\0{}",
            options.role.as_str(),
            old_key_id,
            new_key_id
        )
        .as_bytes(),
    );
    if let Err(error) = append_audit(
        &options.layout,
        options.expected_uid,
        AuditEvent {
            recorded_at_unix: options.now_unix,
            kind: "key.rotated".to_string(),
            action_id: "KEY-ROTATE-01".to_string(),
            intent_id: format!("key-rotate-{}-{}", options.role.as_str(), options.now_unix),
            epoch: record.epoch,
            target_hash,
            signer_roles: Vec::new(),
            receipt_file: format!("public/keys/{}.pub", options.role.as_str()),
            receipt_sha256: crate::canonical::sha256_hex(&new_public),
        },
    ) {
        return Err(rollback_role_rotation_failure(
            options,
            installed,
            role_dir,
            &old_seed,
            role_uid,
            &old_public,
            history_before.as_deref(),
            generation_before,
            marker_before,
            &record_before,
            ownership,
            error.into(),
        ));
    }
    crate::key_rotation_journal::clear_journal(&options.layout)?;
    Ok(RotateRoleOutcome {
        role: options.role,
        old_key_id,
        new_key_id,
        public_path: installed.public_key_path.clone(),
        private_path: installed.private_key_path.clone(),
        services_restart_required: true,
    })
}

#[allow(clippy::too_many_arguments)]
fn restore_role_keys(
    options: &RotateRoleOptions,
    private_path: &Path,
    role_dir: &Path,
    old_seed: &[u8; 32],
    role_uid: u32,
    role_gid: u32,
    public_path: &Path,
    old_public: &[u8; 32],
    ownership: &dyn Ownership,
) -> Result<(), Vec<String>> {
    let mut failures = Vec::new();
    if let Err(error) = atomic_write_file(
        private_path,
        role_dir,
        old_seed,
        WriteSpec {
            mode: 0o400,
            uid: role_uid,
            gid: role_gid,
            context: "restore role private seed",
        },
        ownership,
    ) {
        failures.push(format!("restore role private seed: {error}"));
    }
    if let Err(error) = atomic_write_file(
        public_path,
        &options.layout.keys_dir(),
        old_public,
        WriteSpec {
            mode: FILE_PUBLIC_KEY_MODE,
            uid: options.expected_uid,
            gid: 0,
            context: "restore role public key",
        },
        ownership,
    ) {
        failures.push(format!("restore role public key: {error}"));
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures)
    }
}

/// Best-effort rollback of a failed role rotation that accumulates every
/// failure. The journal is cleared only when every restore step succeeded; any
/// failure returns `InstallError::Rollback` and leaves the journal in place for
/// authenticated crash recovery and operator inspection.
#[allow(clippy::too_many_arguments)]
fn rollback_role_rotation_failure(
    options: &RotateRoleOptions,
    installed: &crate::installer::InstalledRole,
    role_dir: &Path,
    old_seed: &[u8; 32],
    role_uid: u32,
    old_public: &[u8; 32],
    history_before: Option<&[u8]>,
    generation_before: u64,
    marker_before: Option<&[u8]>,
    record_before: &[u8],
    ownership: &dyn Ownership,
    original: InstallError,
) -> InstallError {
    let mut failures = Vec::new();
    if let Err(error) = crate::key_history::restore(
        &options.layout,
        history_before,
        options.expected_uid,
        ownership,
    ) {
        failures.push(format!("restore key history: {error}"));
    }
    if let Err(error) = crate::key_history::restore_generation(
        &options.layout,
        generation_before,
        options.expected_uid,
        ownership,
    ) {
        failures.push(format!("restore key history generation: {error}"));
    }
    if let Err(error) = atomic_write_file(
        &options.layout.install_record(),
        options.layout.root(),
        record_before,
        WriteSpec {
            mode: FILE_MARKER_MODE,
            uid: options.expected_uid,
            gid: 0,
            context: "restore install record after role rotation failure",
        },
        ownership,
    ) {
        failures.push(format!("restore install record: {error}"));
    }
    if let Err(mut keys) = restore_role_keys(
        options,
        &installed.private_key_path,
        role_dir,
        old_seed,
        role_uid,
        installed.gid,
        &installed.public_key_path,
        old_public,
        ownership,
    ) {
        failures.append(&mut keys);
    }
    match marker_before {
        Some(bytes) => {
            if let Err(error) = atomic_write_file(
                &options.layout.advanced_marker(),
                &options.layout.public_dir(),
                bytes,
                WriteSpec {
                    mode: FILE_MARKER_MODE,
                    uid: options.expected_uid,
                    gid: 0,
                    context: "restore Advanced marker after role rotation failure",
                },
                ownership,
            ) {
                failures.push(format!("restore Advanced marker: {error}"));
            }
        }
        None => {
            if let Err(error) = fs::remove_file(options.layout.advanced_marker())
                && error.kind() != io::ErrorKind::NotFound
            {
                failures.push(format!("remove Advanced marker: {error}"));
            }
        }
    }
    if let Err(error) = crate::action::publish_public_keys(&options.layout, options.expected_uid) {
        failures.push(format!("republish public keys: {error}"));
    }
    if failures.is_empty()
        && let Err(error) = crate::key_rotation_journal::clear_journal(&options.layout)
    {
        failures.push(format!("clear rotation journal: {error}"));
    }
    if failures.is_empty() {
        original
    } else {
        InstallError::Rollback {
            original: original.to_string(),
            failures,
        }
    }
}

#[derive(Clone, Debug)]
pub struct VaultRepairOptions {
    pub layout: RootLayout,
    pub locations: InstallLocations,
    pub expected_uid: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultRepairOutcome {
    pub repaired: Vec<PathBuf>,
    pub unchanged: usize,
    pub entries: usize,
}

/// Explicitly restore drifted/missing baseline sources from the verified vault.
/// This never guesses a path: every manifest entry must remain under the
/// Advanced root, LaunchDaemon directory, or role state root. Symlinks and
/// directories are refused. Services are not restarted automatically.
pub fn repair_installation(
    options: &VaultRepairOptions,
    ownership: &dyn Ownership,
) -> Result<VaultRepairOutcome, InstallError> {
    let record = read_install_record(&options.layout, options.expected_uid)?;
    let public_key =
        crate::marker::load_public_key(&record.install_key_public, options.expected_uid)?;
    let roots = vec![
        options.layout.root().to_path_buf(),
        options.locations.launch_daemons_dir.clone(),
        options.locations.role_state_root.clone(),
    ];
    let plan =
        crate::vault::repair_candidates(&options.layout, options.expected_uid, &public_key, &roots)
            .map_err(InstallError::Vault)?;
    let mut repaired = Vec::with_capacity(plan.restores.len());
    for restore in &plan.restores {
        let parent = restore.path.parent().ok_or_else(|| InstallError::Io {
            context: "restore vault baseline",
            path: restore.path.clone(),
            source: io::Error::new(io::ErrorKind::InvalidInput, "baseline path has no parent"),
        })?;
        atomic_write_file(
            &restore.path,
            parent,
            &restore.bytes,
            WriteSpec {
                mode: restore.mode,
                uid: options.expected_uid,
                gid: 0,
                context: "restore vault baseline",
            },
            ownership,
        )?;
        repaired.push(restore.path.clone());
    }
    Ok(VaultRepairOutcome {
        repaired,
        unchanged: plan.entries.saturating_sub(plan.restores.len()),
        entries: plan.entries,
    })
}

/// Restart only the fixed CUSTOS LaunchDaemons affected by repaired baseline
/// files. No arbitrary command, PID, or plist path is accepted. Changed plists
/// are reloaded with bootout/bootstrap; binary-only changes use kickstart.
pub fn restart_repaired_services(
    options: &VaultRepairOptions,
    repaired: &[PathBuf],
    runner: &dyn CommandRunner,
) -> Result<Vec<String>, InstallError> {
    let mut labels = Vec::new();
    for path in repaired {
        if path == &options.layout.bin_dir().join(MONITOR_BINARY) {
            push_label(&mut labels, "com.verlintas.custos-root-monitor");
        } else if path == &options.layout.bin_dir().join(EXECUTOR_BINARY) {
            push_label(&mut labels, "com.verlintas.custos-root-executor");
        } else if path == &options.layout.bin_dir().join(ROLE_BINARY) {
            for role in Role::ALL {
                push_label(
                    &mut labels,
                    &format!("com.verlintas.custos-{}", role.as_str()),
                );
            }
        } else if let Some(name) = path.file_name().and_then(|name| name.to_str())
            && let Some(label) = name.strip_suffix(".plist")
            && path.parent() == Some(options.locations.launch_daemons_dir.as_path())
            && daemon_labels().iter().any(|known| known == label)
        {
            push_label(&mut labels, label);
        }
    }
    for label in &labels {
        let plist = options
            .locations
            .launch_daemons_dir
            .join(format!("{label}.plist"));
        if repaired.iter().any(|path| path == &plist) {
            let _ = runner.run(&CommandRequest::new(
                LAUNCHCTL,
                vec!["bootout".to_string(), format!("system/{label}")],
            ));
            run_ok(
                runner,
                LAUNCHCTL,
                vec![
                    "bootstrap".to_string(),
                    "system".to_string(),
                    plist.display().to_string(),
                ],
                "launchctl bootstrap repaired service",
            )?;
        } else {
            run_ok(
                runner,
                LAUNCHCTL,
                vec![
                    "kickstart".to_string(),
                    "-k".to_string(),
                    format!("system/{label}"),
                ],
                "launchctl kickstart repaired service",
            )?;
        }
        run_ok(
            runner,
            LAUNCHCTL,
            vec!["print".to_string(), format!("system/{label}")],
            "launchctl print repaired service",
        )?;
    }
    Ok(labels)
}

fn verify_binary_manifest(source_dir: &Path) -> Result<HashMap<String, String>, InstallError> {
    let mut candidates = vec![
        source_dir.join("SHA256SUMS"),
        source_dir.join("checksums.json"),
    ];
    if let Ok(entries) = fs::read_dir(source_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.ends_with(".sha256") && !candidates.iter().any(|path| path.ends_with(&*name)) {
                candidates.push(entry.path());
            }
        }
    }
    let manifest = candidates
        .into_iter()
        .find(|path| fs::symlink_metadata(path).is_ok())
        .ok_or_else(|| {
            InstallError::Preflight(
                "source binary checksum manifest is missing (expected SHA256SUMS or checksums.json)"
                    .into(),
            )
        })?;
    let metadata = fs::symlink_metadata(&manifest).map_err(|source| InstallError::Io {
        context: "inspect binary checksum manifest",
        path: manifest.clone(),
        source,
    })?;
    if metadata.file_type().is_symlink()
        || !metadata.file_type().is_file()
        || metadata.len() > 64 * 1024
    {
        return Err(InstallError::Preflight(format!(
            "binary checksum manifest is not a bounded regular file: {}",
            manifest.display()
        )));
    }
    let bytes = fs::read(&manifest).map_err(|source| InstallError::Io {
        context: "read binary checksum manifest",
        path: manifest.clone(),
        source,
    })?;
    let mut result = HashMap::new();
    if manifest.extension().and_then(|ext| ext.to_str()) == Some("json") {
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| {
            InstallError::Preflight(format!("binary checksum manifest is invalid JSON: {error}"))
        })?;
        let files = value
            .get("files")
            .and_then(|files| files.as_object())
            .ok_or_else(|| {
                InstallError::Preflight("binary checksum manifest requires a files object".into())
            })?;
        for (name, digest) in files {
            let digest = digest.as_str().ok_or_else(|| {
                InstallError::Preflight("binary checksum manifest digest must be a string".into())
            })?;
            if digest.len() != 64
                || !digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return Err(InstallError::Preflight(format!(
                    "binary checksum for {name} is not lowercase SHA-256 hex"
                )));
            }
            result.insert(name.clone(), digest.to_string());
        }
    } else {
        let text = String::from_utf8(bytes)
            .map_err(|_| InstallError::Preflight("binary checksum manifest is not UTF-8".into()))?;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split_whitespace();
            let digest = parts.next().unwrap_or_default();
            let name = parts.next().unwrap_or_default().trim_start_matches('*');
            if parts.next().is_some()
                || digest.len() != 64
                || !digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                || name.is_empty()
            {
                return Err(InstallError::Preflight(format!(
                    "invalid binary checksum manifest line: {line:?}"
                )));
            }
            result.insert(name.to_string(), digest.to_string());
        }
    }
    for binary in [
        INSTALLER_BINARY,
        MONITOR_BINARY,
        EXECUTOR_BINARY,
        ROLE_BINARY,
    ] {
        if !result.contains_key(binary) {
            return Err(InstallError::Preflight(format!(
                "binary checksum manifest does not list {binary}"
            )));
        }
    }
    Ok(result)
}

fn push_label(labels: &mut Vec<String>, label: &str) {
    if !labels.iter().any(|existing| existing == label) {
        labels.push(label.to_string());
    }
}

pub fn verify_installation(
    options: &UninstallOptions,
) -> Result<InstallVerification, InstallError> {
    let mut issues = Vec::new();
    let record = match read_install_record(&options.layout, options.expected_uid) {
        Ok(record) => Some(record),
        Err(error) => {
            issues.push(error.to_string());
            None
        }
    };
    if let Err(error) = options.layout.validate(options.expected_uid, true) {
        issues.push(error.to_string());
    }
    if let Some(record) = &record {
        for role in &record.roles {
            if let Err(error) = validate_existing_file(&role.private_key_path, role.uid, 0o400) {
                issues.push(format!("role {} private key: {error}", role.role));
            }
            if let Err(error) = validate_existing_file(
                &role.public_key_path,
                options.expected_uid,
                FILE_PUBLIC_KEY_MODE,
            ) {
                issues.push(format!("role {} public key: {error}", role.role));
            }
        }
        if let Err(error) = validate_existing_file(
            &record.install_key_public,
            options.expected_uid,
            FILE_PUBLIC_KEY_MODE,
        ) {
            issues.push(format!("install public key: {error}"));
        }
        if let Err(error) =
            validate_existing_file(&record.install_key_seed, options.expected_uid, 0o400)
        {
            issues.push(format!("install private seed: {error}"));
        }
        match crate::key_history::load(&options.layout, options.expected_uid) {
            Ok(Some(history)) => {
                if history.install_id != record.install_id {
                    issues.push("key history install id does not match the install record".into());
                }
                if history.active_install_key_id() != Some(record.install_key_id.as_str()) {
                    issues.push(
                        "key history active install key does not match the install record".into(),
                    );
                }
                for role in &record.roles {
                    match crate::marker::load_public_key(
                        &role.public_key_path,
                        options.expected_uid,
                    ) {
                        Ok(public) => {
                            let key_id = crate::intent::key_id_for_public_key(&public);
                            if history.active_role_key_id(role.role.as_str())
                                != Some(key_id.as_str())
                            {
                                issues.push(format!(
                                    "key history active {} key does not match the installed public key",
                                    role.role.as_str()
                                ));
                            }
                        }
                        Err(error) => {
                            issues.push(format!("role {} public key: {error}", role.role));
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(error) => issues.push(format!("key history: {error}")),
        }
        for binary in [
            INSTALLER_BINARY,
            MONITOR_BINARY,
            EXECUTOR_BINARY,
            ROLE_BINARY,
        ] {
            if let Err(error) = validate_existing_file(
                &options.layout.bin_dir().join(binary),
                options.expected_uid,
                0o755,
            ) {
                issues.push(format!("binary {binary}: {error}"));
            }
        }
        for label in daemon_labels() {
            if let Err(error) = validate_existing_file(
                &options
                    .locations
                    .launch_daemons_dir
                    .join(format!("{label}.plist")),
                options.expected_uid,
                FILE_MARKER_MODE,
            ) {
                issues.push(format!("plist {label}: {error}"));
            }
        }
        if crate::vault::vault_optional_present(&options.layout) {
            match crate::marker::load_public_key(&record.install_key_public, options.expected_uid) {
                Ok(public_key) => {
                    if let Err(error) = crate::vault::verify_vault(
                        &options.layout,
                        options.expected_uid,
                        &public_key,
                    ) {
                        issues.push(format!("baseline vault: {error}"));
                    }
                }
                Err(error) => issues.push(format!("baseline vault key: {error}")),
            }
        }
    }
    let status = read_status(&options.layout, options.expected_uid);
    issues.extend(status.issues.iter().cloned());
    if let Err(error) = crate::audit::verify_audit_chain(&options.layout, options.expected_uid) {
        issues.push(format!("audit chain: {error}"));
    }
    Ok(InstallVerification {
        installed: record.is_some() && issues.is_empty(),
        epoch: record.as_ref().map(|record| record.epoch),
        install_id: record.as_ref().map(|record| record.install_id.clone()),
        target_hash: record
            .as_ref()
            .map(|record| record.selftest_target_hash.clone()),
        status,
        issues,
    })
}

fn daemon_labels() -> [String; 6] {
    [
        "com.verlintas.custos-root-monitor".to_string(),
        "com.verlintas.custos-root-executor".to_string(),
        "com.verlintas.custos-core".to_string(),
        "com.verlintas.custos-warden".to_string(),
        "com.verlintas.custos-anchor".to_string(),
        "com.verlintas.custos-sentinel".to_string(),
    ]
}

/// Errors from install/preflight/uninstall.
#[derive(Debug, Error)]
pub enum InstallError {
    #[error("preflight failed: {0}")]
    Preflight(String),
    #[error("CUSTOS Advanced is already installed; pass --upgrade to replace it")]
    AlreadyInstalled,
    #[error("--upgrade requires an existing valid install record")]
    UpgradeWithoutInstall,
    #[error("role account or group exists only partially: {0}")]
    ExistingAccount(String),
    #[error("pre-existing install target must be upgraded explicitly: {0}")]
    PreExistingTarget(PathBuf),
    #[error("existing account {account} failed validation: {reason}")]
    AccountMismatch { account: String, reason: String },
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error(transparent)]
    Marker(#[from] MarkerError),
    #[error(transparent)]
    Vault(#[from] crate::vault::VaultError),
    #[error(transparent)]
    Action(#[from] crate::action::ActionError),
    #[error(transparent)]
    Audit(#[from] crate::audit::AuditError),
    #[error(transparent)]
    KeyHistory(#[from] crate::key_history::KeyHistoryError),
    #[error(transparent)]
    KeyRotationJournal(#[from] crate::key_rotation_journal::KeyRotationJournalError),
    #[error("{context}: {path}: {source}")]
    Io {
        context: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{context}: {source}")]
    Command {
        context: String,
        #[source]
        source: Box<RunnerError>,
    },
    #[error("rotation rollback incomplete (journal retained); original error: {original}; rollback failures: {}", failures.join("; "))]
    Rollback {
        original: String,
        failures: Vec<String>,
    },
}

#[cfg(test)]
mod tx_tests {
    use super::*;
    use crate::runner::FakeRunner;

    struct NoopOwnership;

    impl Ownership for NoopOwnership {
        fn chown(&self, _path: &Path, _uid: u32, _gid: u32) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn upgrade_backup_restores_existing_file_on_rollback() {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp.path().join("install.json");
        fs::write(&path, b"old").expect("old file");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("old mode");
        let backup_root = temp.path().join("backup");
        fs::create_dir(&backup_root).expect("backup root");
        let mut tx = Transaction {
            backup_root: Some(backup_root),
            ..Transaction::default()
        };
        tx.backup_existing(&path).expect("backup");
        fs::write(&path, b"new").expect("new file");
        tx.rollback(&FakeRunner::new(), &NoopOwnership);
        assert_eq!(fs::read(&path).expect("restored"), b"old");
        let metadata = fs::metadata(&path).expect("metadata");
        assert_eq!(
            std::os::unix::fs::MetadataExt::mode(&metadata) & 0o777,
            0o644
        );
    }
}
