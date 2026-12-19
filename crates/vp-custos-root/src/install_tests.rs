//! Installer execution tests. All privileged effects use `FakeRunner` and a
//! recording `Ownership`; paths are temporary directories.

use std::fs;
use std::fs::OpenOptions;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use fs2::FileExt;
use tempfile::TempDir;

use crate::executor::{ExecutorConfig, MarkerContext, RootExecutor, SELFTEST_01};
use crate::install::{
    DSCL, ID_BIN, InstallOptions, LAUNCHCTL, Ownership, PLUTIL, RotateRoleOptions, SW_VERS,
    UninstallOptions, VaultRepairOptions, WriteSpec, atomic_write_file, install,
    repair_installation, restart_repaired_services, rotate_role_key, uninstall,
    verify_installation,
};
use crate::installer::{
    EXECUTOR_BINARY, INSTALLER_BINARY, InstallLocations, InstallerPlan, MONITOR_BINARY,
    ROLE_BINARY, read_install_record,
};
use crate::intent::{Ed25519Signer, IntentPayload, IntentVerifier, Role, SignedIntent, TrustStore};
use crate::layout::{FILE_MARKER_MODE, FILE_PRIVATE_MODE, FILE_PUBLIC_KEY_MODE, RootLayout};
use crate::marker::read_seed;
use crate::runner::{CommandRequest, FakeResponse, FakeRunner};
use crate::status::{AdvancedState, CustosTier, read_status};

const NOW: i64 = 1_800_000_000;

struct Fixture {
    _temp: TempDir,
    layout: RootLayout,
    locations: InstallLocations,
    source_dir: PathBuf,
    uid: u32,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let layout = RootLayout::new(temp.path().join("state")).expect("layout");
        let locations =
            InstallLocations::new(temp.path().join("LaunchDaemons"), temp.path().join("roles"));
        let source_dir = temp.path().join("source");
        fs::create_dir(&source_dir).expect("source dir");
        let mut manifest = String::new();
        for binary in [
            INSTALLER_BINARY,
            MONITOR_BINARY,
            EXECUTOR_BINARY,
            ROLE_BINARY,
        ] {
            fs::write(source_dir.join(binary), b"binary").expect("binary");
            manifest.push_str(&format!(
                "{}  {binary}\n",
                crate::canonical::sha256_hex(b"binary")
            ));
        }
        fs::write(source_dir.join("SHA256SUMS"), manifest).expect("checksum manifest");
        let uid = fs::metadata(temp.path()).expect("metadata").uid();
        Self {
            _temp: temp,
            layout,
            locations,
            source_dir,
            uid,
        }
    }

    fn options(&self, dry_run: bool) -> InstallOptions {
        let mut options = InstallOptions::for_test(
            self.layout.clone(),
            self.locations.clone(),
            self.source_dir.clone(),
            self.uid,
            NOW,
        );
        options.dry_run = dry_run;
        options
    }

    fn runner() -> FakeRunner {
        install_runner(None)
    }
}

#[derive(Default)]
struct RecordingOwnership {
    calls: Mutex<Vec<(PathBuf, u32, u32)>>,
}

impl Ownership for RecordingOwnership {
    fn chown(&self, path: &Path, uid: u32, gid: u32) -> std::io::Result<()> {
        self.calls
            .lock()
            .expect("ownership lock")
            .push((path.to_path_buf(), uid, gid));
        Ok(())
    }
}

fn role_ids(path: &str) -> (u32, u32) {
    if path.contains("_custos_core") {
        (450, 451)
    } else if path.contains("_custos_warden") {
        (452, 453)
    } else if path.contains("_custos_anchor") {
        (454, 455)
    } else if path.contains("_custos_sentinel") {
        (456, 457)
    } else {
        (0, 0)
    }
}

fn install_runner(fail_bootstrap_at: Option<usize>) -> FakeRunner {
    let bootstraps = Arc::new(AtomicUsize::new(0));
    FakeRunner::with_handler(
        move |request: &CommandRequest| match request.program.as_str() {
            ID_BIN => FakeResponse::ok(b"0\n".to_vec()),
            SW_VERS if request.args.iter().any(|arg| arg == "-productName") => {
                FakeResponse::ok(b"macOS\n".to_vec())
            }
            SW_VERS => FakeResponse::ok(b"14.6\n".to_vec()),
            DSCL if request.args.iter().any(|arg| arg == "-list") => {
                if request.args.iter().any(|arg| arg == "/Users") {
                    FakeResponse::ok(b"root 0\n".to_vec())
                } else {
                    FakeResponse::ok(b"wheel 0\n".to_vec())
                }
            }
            DSCL if request.args.iter().any(|arg| arg == "-read") => {
                let path = request.args.get(2).map(String::as_str).unwrap_or_default();
                let key = request.args.get(3).map(String::as_str);
                if path == "/Groups/admin" {
                    return FakeResponse::ok(b"GroupMembership: root\n".to_vec());
                }
                let (uid, gid) = role_ids(path);
                if key.is_none() {
                    return FakeResponse::ok(
                        format!(
                            "UniqueID: {uid}\nPrimaryGroupID: {gid}\nUserShell: /usr/bin/false\nNFSHomeDirectory: /var/empty\nIsHidden: 1\nAuthenticationAuthority: ;DisabledUser;\n"
                        )
                        .into_bytes(),
                    );
                }
                match key.unwrap_or_default() {
                    "UniqueID" => FakeResponse::ok(format!("UniqueID: {uid}\n").into_bytes()),
                    "PrimaryGroupID" => {
                        FakeResponse::ok(format!("PrimaryGroupID: {gid}\n").into_bytes())
                    }
                    _ => FakeResponse::ok(Vec::new()),
                }
            }
            LAUNCHCTL if request.args.first().is_some_and(|arg| arg == "bootstrap") => {
                let index = bootstraps.fetch_add(1, Ordering::SeqCst);
                if fail_bootstrap_at == Some(index) {
                    FakeResponse::failure(1, b"bootstrap denied\n".to_vec())
                } else {
                    FakeResponse::ok(Vec::new())
                }
            }
            _ => FakeResponse::ok(Vec::new()),
        },
    )
}

fn existing_account_runner(
    user_shell: &'static str,
    unique_id: u32,
    admin_member: bool,
) -> FakeRunner {
    FakeRunner::with_handler(
        move |request: &CommandRequest| match request.program.as_str() {
            ID_BIN => FakeResponse::ok(b"0\n".to_vec()),
            SW_VERS if request.args.iter().any(|arg| arg == "-productName") => {
                FakeResponse::ok(b"macOS\n".to_vec())
            }
            SW_VERS => FakeResponse::ok(b"14.6\n".to_vec()),
            DSCL if request.args.iter().any(|arg| arg == "-list") => {
                if request.args.iter().any(|arg| arg == "/Users") {
                    FakeResponse::ok(b"root 0\n_custos_core 450\n".to_vec())
                } else {
                    FakeResponse::ok(b"wheel 0\n_custos_core 451\n".to_vec())
                }
            }
            DSCL if request.args.iter().any(|arg| arg == "-read") => {
                let path = request.args.get(2).map(String::as_str).unwrap_or_default();
                let key = request.args.get(3).map(String::as_str);
                if path == "/Groups/admin" {
                    let members = if admin_member {
                        "GroupMembership: root _custos_core\n"
                    } else {
                        "GroupMembership: root\n"
                    };
                    return FakeResponse::ok(members.as_bytes().to_vec());
                }
                if path == "/Groups/_custos_core" {
                    return FakeResponse::ok(b"PrimaryGroupID: 451\n".to_vec());
                }
                let whole = format!(
                    "UniqueID: {unique_id}\nPrimaryGroupID: 451\nUserShell: {user_shell}\nNFSHomeDirectory: /var/empty\nIsHidden: 1\nAuthenticationAuthority: ;DisabledUser;\n"
                );
                match key {
                    None => FakeResponse::ok(whole.into_bytes()),
                    Some("UniqueID") => {
                        FakeResponse::ok(format!("UniqueID: {unique_id}\n").into_bytes())
                    }
                    Some("PrimaryGroupID") => FakeResponse::ok(b"PrimaryGroupID: 451\n".to_vec()),
                    Some("UserShell") => {
                        FakeResponse::ok(format!("UserShell: {user_shell}\n").into_bytes())
                    }
                    Some("NFSHomeDirectory") => {
                        FakeResponse::ok(b"NFSHomeDirectory: /var/empty\n".to_vec())
                    }
                    Some("IsHidden") => FakeResponse::ok(b"IsHidden: 1\n".to_vec()),
                    _ => FakeResponse::ok(Vec::new()),
                }
            }
            _ => FakeResponse::ok(Vec::new()),
        },
    )
}

fn sign_intent(record: &crate::installer::InstallRecord, uid: u32) -> (SignedIntent, TrustStore) {
    let core = signer_for(record, Role::Core, uid);
    let warden = signer_for(record, Role::Warden, uid);
    let anchor = signer_for(record, Role::Anchor, uid);
    let sentinel = signer_for(record, Role::Sentinel, uid);
    let payload = IntentPayload {
        version: 1,
        intent_id: format!("{:032x}", 42),
        action_id: SELFTEST_01.to_string(),
        epoch: record.epoch,
        issued_at_unix: NOW - 10,
        expires_at_unix: NOW + 60,
        target_hash: record.selftest_target_hash.clone(),
        nonce: format!("{:032x}", 43),
    };
    let signatures = vec![
        core.sign_payload(&payload).expect("core signature"),
        warden.sign_payload(&payload).expect("warden signature"),
    ];
    let trust = TrustStore::from_signers([&core, &warden, &anchor, &sentinel]).expect("trust");
    (SignedIntent::new(payload, signatures), trust)
}

fn signer_for(record: &crate::installer::InstallRecord, role: Role, uid: u32) -> Ed25519Signer {
    let installed = record.role(role).expect("role");
    let seed = read_seed(&installed.private_key_path, uid, 0o400).expect("role seed");
    Ed25519Signer::from_seed(role, seed).expect("signer")
}

fn install_fixture() -> (Fixture, RecordingOwnership, crate::installer::InstallRecord) {
    let fixture = Fixture::new();
    let ownership = RecordingOwnership::default();
    let outcome =
        install(&fixture.options(false), &Fixture::runner(), &ownership).expect("install succeeds");
    let record = outcome.record.expect("record");
    (fixture, ownership, record)
}

#[test]
fn atomic_write_replaces_symlink_without_following_it() {
    let temp = tempfile::tempdir().expect("tempdir");
    let sentinel = temp.path().join("sentinel");
    fs::write(&sentinel, b"sentinel").expect("sentinel");
    let destination = temp.path().join("advanced.json");
    std::os::unix::fs::symlink(&sentinel, &destination).expect("symlink");
    let uid = fs::metadata(temp.path()).expect("metadata").uid();
    atomic_write_file(
        &destination,
        temp.path(),
        b"replacement",
        crate::install::WriteSpec {
            mode: 0o644,
            uid,
            gid: 0,
            context: "test atomic write",
        },
        &RecordingOwnership::default(),
    )
    .expect("atomic write");
    assert_eq!(fs::read(&sentinel).expect("sentinel"), b"sentinel");
    let metadata = fs::symlink_metadata(&destination).expect("destination");
    assert!(!metadata.file_type().is_symlink());
    assert!(metadata.is_file());
    assert_eq!(metadata.mode() & 0o777, 0o644);
    assert_eq!(fs::read(&destination).expect("destination"), b"replacement");
}

#[test]
fn fresh_install_refuses_preexisting_plist_target() {
    let fixture = Fixture::new();
    fs::create_dir_all(&fixture.locations.launch_daemons_dir).expect("launch dir");
    fs::set_permissions(
        &fixture.locations.launch_daemons_dir,
        fs::Permissions::from_mode(0o755),
    )
    .expect("mode");
    let plist = fixture
        .locations
        .launch_daemons_dir
        .join("com.verlintas.custos-core.plist");
    fs::write(&plist, b"sentinel plist").expect("sentinel plist");
    fs::set_permissions(&plist, fs::Permissions::from_mode(0o644)).expect("plist mode");
    let error = install(
        &fixture.options(false),
        &Fixture::runner(),
        &RecordingOwnership::default(),
    )
    .expect_err("pre-existing plist must fail fresh install");
    assert!(matches!(
        error,
        crate::install::InstallError::PreExistingTarget(ref path) if path == &plist
    ));
    assert_eq!(fs::read(&plist).expect("plist"), b"sentinel plist");
    assert!(!fixture.layout.root().exists());
}

#[test]
fn preflight_requires_installer_binary() {
    let fixture = Fixture::new();
    fs::remove_file(fixture.source_dir.join(INSTALLER_BINARY)).expect("remove installer");
    let error = install(
        &fixture.options(true),
        &Fixture::runner(),
        &RecordingOwnership::default(),
    )
    .expect_err("missing installer binary must fail");
    assert!(error.to_string().contains("source binary"), "{error}");
    assert!(!fixture.layout.root().exists());
}

#[test]
fn existing_launch_directory_is_validated_not_mutated() {
    let fixture = Fixture::new();
    fs::create_dir_all(&fixture.locations.launch_daemons_dir).expect("launch dir");
    fs::set_permissions(
        &fixture.locations.launch_daemons_dir,
        fs::Permissions::from_mode(0o755),
    )
    .expect("mode");
    let ownership = RecordingOwnership::default();
    install(&fixture.options(false), &Fixture::runner(), &ownership)
        .expect("install with existing launch dir");
    let metadata = fs::metadata(&fixture.locations.launch_daemons_dir).expect("metadata");
    assert_eq!(metadata.mode() & 0o777, 0o755);
    assert!(
        !ownership
            .calls
            .lock()
            .expect("lock")
            .iter()
            .any(|(path, _, _)| path == &fixture.locations.launch_daemons_dir)
    );
}

#[test]
fn existing_launch_directory_with_broad_mode_fails_closed() {
    let fixture = Fixture::new();
    fs::create_dir_all(&fixture.locations.launch_daemons_dir).expect("launch dir");
    fs::set_permissions(
        &fixture.locations.launch_daemons_dir,
        fs::Permissions::from_mode(0o777),
    )
    .expect("mode");
    let error = install(
        &fixture.options(false),
        &Fixture::runner(),
        &RecordingOwnership::default(),
    )
    .expect_err("0777 launch dir must fail");
    assert!(
        error.to_string().contains("launch daemons directory"),
        "{error}"
    );
    assert!(!fixture.layout.root().exists());
    assert_eq!(
        fs::metadata(&fixture.locations.launch_daemons_dir)
            .expect("metadata")
            .mode()
            & 0o777,
        0o777
    );
}

#[test]
fn existing_launch_directory_with_wrong_owner_fails_closed() {
    let fixture = Fixture::new();
    fs::create_dir_all(&fixture.locations.launch_daemons_dir).expect("launch dir");
    let mut options = fixture.options(false);
    options.expected_uid = options.expected_uid.wrapping_add(1);
    let error = install(&options, &Fixture::runner(), &RecordingOwnership::default())
        .expect_err("wrong launch dir owner must fail");
    assert!(
        error.to_string().contains("launch daemons directory"),
        "{error}"
    );
    assert!(!fixture.layout.root().exists());
}

#[test]
fn dry_run_runs_only_read_only_preflight_and_creates_nothing() {
    let fixture = Fixture::new();
    let runner = Fixture::runner();
    let ownership = RecordingOwnership::default();
    let outcome = install(&fixture.options(true), &runner, &ownership).expect("dry run");
    assert!(outcome.dry_run);
    assert!(outcome.record.is_none());
    assert!(!fixture.layout.root().exists());
    assert!(!fixture.locations.launch_daemons_dir.exists());
    assert!(
        runner
            .calls()
            .iter()
            .all(|call| { call.program == ID_BIN || call.program == SW_VERS })
    );
    assert!(ownership.calls.lock().expect("lock").is_empty());
}

#[test]
fn existing_account_with_wrong_shell_is_refused() {
    let fixture = Fixture::new();
    let error = install(
        &fixture.options(false),
        &existing_account_runner("/bin/zsh", 450, false),
        &RecordingOwnership::default(),
    )
    .expect_err("wrong shell must fail");
    assert!(matches!(
        error,
        crate::install::InstallError::AccountMismatch { ref account, ref reason }
            if account == "_custos_core" && reason.contains("UserShell")
    ));
    assert!(!fixture.layout.root().exists());
}

#[test]
fn existing_account_with_wrong_uid_is_refused() {
    let fixture = Fixture::new();
    let error = install(
        &fixture.options(false),
        &existing_account_runner("/usr/bin/false", 999, false),
        &RecordingOwnership::default(),
    )
    .expect_err("wrong uid must fail");
    assert!(matches!(
        error,
        crate::install::InstallError::AccountMismatch { ref account, ref reason }
            if account == "_custos_core" && reason.contains("UniqueID")
    ));
}

#[test]
fn existing_account_in_admin_group_is_refused() {
    let fixture = Fixture::new();
    let error = install(
        &fixture.options(false),
        &existing_account_runner("/usr/bin/false", 450, true),
        &RecordingOwnership::default(),
    )
    .expect_err("admin membership must fail");
    assert!(matches!(
        error,
        crate::install::InstallError::AccountMismatch { ref account, ref reason }
            if account == "_custos_core" && reason.contains("admin")
    ));
}

#[test]
fn install_writes_expected_commands_and_no_marker() {
    let fixture = Fixture::new();
    let runner = Fixture::runner();
    let ownership = RecordingOwnership::default();
    let outcome = install(&fixture.options(false), &runner, &ownership).expect("install");
    let record = outcome.record.expect("record");
    let calls = runner.calls();

    assert_eq!(
        calls[0],
        CommandRequest::new(ID_BIN, vec!["-u".to_string()])
    );
    assert_eq!(
        calls[1],
        CommandRequest::new(SW_VERS, vec!["-productName".to_string()])
    );
    assert_eq!(
        calls[2],
        CommandRequest::new(SW_VERS, vec!["-productVersion".to_string()])
    );
    assert_eq!(
        calls[3],
        CommandRequest::new(
            DSCL,
            vec![
                ".".to_string(),
                "-list".to_string(),
                "/Users".to_string(),
                "UniqueID".to_string()
            ]
        )
    );
    assert!(
        calls.iter().all(|call| call.program != "/bin/sh"
            && call.program != "sh"
            && call.program != "sudo")
    );
    assert_eq!(
        calls.iter().filter(|call| call.program == PLUTIL).count(),
        6
    );
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.program == LAUNCHCTL
                && call.args.first().is_some_and(|arg| arg == "bootstrap"))
            .count(),
        6
    );
    assert!(
        calls
            .iter()
            .filter(|call| call.program == DSCL && call.args.iter().any(|arg| arg == "-create"))
            .count()
            == 52
    );
    assert_eq!(calls.len(), 75, "unexpected command sequence: {calls:#?}");
    assert!(calls.iter().any(|call| {
        call.program == DSCL
            && call.args.iter().any(|arg| arg == "AuthenticationAuthority")
            && call.args.iter().any(|arg| arg == ";DisabledUser;")
    }));
    assert!(fixture.layout.install_record().exists());
    assert!(fixture.layout.epoch_file().exists());
    assert!(!fixture.layout.advanced_marker().exists());
    assert_eq!(
        read_status(&fixture.layout, fixture.uid).state,
        AdvancedState::AwaitingSelfTest
    );
    assert_eq!(
        read_install_record(&fixture.layout, fixture.uid)
            .expect("record")
            .install_id,
        record.install_id
    );
    assert!(
        ownership
            .calls
            .lock()
            .expect("lock")
            .iter()
            .any(|(_, uid, gid)| *uid == 450 && *gid == 451)
    );
}

#[test]
fn uninstall_without_record_never_deletes_accounts() {
    let fixture = Fixture::new();
    let mut options = UninstallOptions::production(fixture.layout.clone());
    options.locations = fixture.locations.clone();
    options.expected_uid = fixture.uid;
    options.purge_users = true;
    options.now_unix = NOW;
    let runner = Fixture::runner();
    let outcome = uninstall(&options, &runner, &RecordingOwnership::default())
        .expect("uninstall without record");
    assert!(outcome.receipt.removed_users.is_empty());
    assert_eq!(outcome.receipt.skipped_users.len(), 4);
    assert!(
        !runner
            .calls()
            .iter()
            .any(|call| { call.program == DSCL && call.args.iter().any(|arg| arg == "-delete") })
    );
}

#[test]
fn uninstall_skips_account_when_record_uid_does_not_match() {
    let (fixture, _ownership, _record) = install_fixture();
    let path = fixture.layout.install_record();
    let mut record = read_install_record(&fixture.layout, fixture.uid).expect("record");
    record
        .roles
        .iter_mut()
        .find(|role| role.role == Role::Core)
        .expect("core role")
        .uid += 1;
    fs::write(
        &path,
        serde_json::to_vec_pretty(&record).expect("record JSON"),
    )
    .expect("rewrite record");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("record mode");
    let mut options = UninstallOptions::production(fixture.layout.clone());
    options.locations = fixture.locations.clone();
    options.expected_uid = fixture.uid;
    options.purge = true;
    options.purge_users = true;
    options.now_unix = NOW;
    let runner = Fixture::runner();
    let outcome = uninstall(&options, &runner, &RecordingOwnership::default())
        .expect("uninstall with mismatched record uid");
    assert!(
        !outcome
            .receipt
            .removed_users
            .iter()
            .any(|user| user == "_custos_core")
    );
    assert!(
        outcome
            .receipt
            .skipped_users
            .iter()
            .any(|user| user == "_custos_core")
    );
    assert_eq!(outcome.receipt.removed_users.len(), 3);
    assert!(!runner.calls().iter().any(|call| {
        call.program == DSCL
            && call.args.iter().any(|arg| arg == "/Users/_custos_core")
            && call.args.iter().any(|arg| arg == "-delete")
    }));
}

#[test]
fn uninstall_skips_account_when_record_gid_does_not_match() {
    let (fixture, _ownership, _record) = install_fixture();
    let path = fixture.layout.install_record();
    let mut record = read_install_record(&fixture.layout, fixture.uid).expect("record");
    record
        .roles
        .iter_mut()
        .find(|role| role.role == Role::Warden)
        .expect("warden role")
        .gid += 1;
    fs::write(
        &path,
        serde_json::to_vec_pretty(&record).expect("record JSON"),
    )
    .expect("rewrite record");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("record mode");
    let mut options = UninstallOptions::production(fixture.layout.clone());
    options.locations = fixture.locations.clone();
    options.expected_uid = fixture.uid;
    options.purge = true;
    options.purge_users = true;
    options.now_unix = NOW;
    let runner = Fixture::runner();
    let outcome = uninstall(&options, &runner, &RecordingOwnership::default())
        .expect("uninstall with mismatched record gid");
    assert!(
        !outcome
            .receipt
            .removed_users
            .iter()
            .any(|user| user == "_custos_warden")
    );
    assert!(
        outcome
            .receipt
            .skipped_users
            .iter()
            .any(|user| user == "_custos_warden")
    );
    assert!(!runner.calls().iter().any(|call| {
        call.program == DSCL
            && call.args.iter().any(|arg| arg == "/Users/_custos_warden")
            && call.args.iter().any(|arg| arg == "-delete")
    }));
}

#[test]
fn uninstall_purge_without_users_allows_reinstall() {
    let (fixture, _ownership, _record) = install_fixture();
    let mut uninstall_options = UninstallOptions::production(fixture.layout.clone());
    uninstall_options.locations = fixture.locations.clone();
    uninstall_options.expected_uid = fixture.uid;
    uninstall_options.purge = true;
    uninstall_options.purge_users = false;
    uninstall_options.now_unix = NOW;
    uninstall(
        &uninstall_options,
        &Fixture::runner(),
        &RecordingOwnership::default(),
    )
    .expect("uninstall with purge");
    assert!(!fixture.layout.install_record().exists());
    assert!(!fixture.layout.advanced_marker().exists());
    assert!(!fixture.layout.keys_dir().exists());
    assert!(!fixture.layout.published_key_history().exists());
    assert!(!fixture.layout.published_install_key_public().exists());
    assert!(!fixture.layout.audit_dir().exists());
    assert!(
        fixture
            .layout
            .root()
            .join("uninstall-receipt.json")
            .exists()
    );
    let outcome = install(
        &fixture.options(false),
        &Fixture::runner(),
        &RecordingOwnership::default(),
    )
    .expect("reinstall reuses retained accounts");
    assert_eq!(
        outcome.record.expect("record").epoch,
        1,
        "fresh reinstall starts a new epoch"
    );
}

#[test]
fn upgrade_without_record_is_refused() {
    let fixture = Fixture::new();
    let mut options = fixture.options(false);
    options.upgrade = true;
    let error = install(&options, &Fixture::runner(), &RecordingOwnership::default())
        .expect_err("upgrade without record must fail");
    assert!(matches!(
        error,
        crate::install::InstallError::UpgradeWithoutInstall
    ));
    assert!(!fixture.layout.root().exists());
}

#[test]
fn bootstrap_failure_rolls_back_installed_paths_and_accounts() {
    let fixture = Fixture::new();
    let runner = install_runner(Some(1));
    let ownership = RecordingOwnership::default();
    let error =
        install(&fixture.options(false), &runner, &ownership).expect_err("second bootstrap fails");
    assert!(error.to_string().contains("launchctl bootstrap"), "{error}");
    assert!(!fixture.layout.root().exists());
    assert!(!fixture.locations.launch_daemons_dir.exists());
    assert!(!fixture.locations.role_state_root.exists());
    let calls = runner.calls();
    assert!(
        calls.iter().any(|call| call.program == LAUNCHCTL
            && call.args.first().is_some_and(|arg| arg == "bootout"))
    );
    assert!(
        calls
            .iter()
            .any(|call| call.program == DSCL && call.args.iter().any(|arg| arg == "-delete"))
    );
}

#[test]
fn already_installed_requires_upgrade() {
    let (fixture, _ownership, _record) = install_fixture();
    let error = install(
        &fixture.options(false),
        &Fixture::runner(),
        &RecordingOwnership::default(),
    )
    .expect_err("second install must fail");
    assert!(matches!(
        error,
        crate::install::InstallError::AlreadyInstalled
    ));
}

#[test]
fn selftest_writes_signed_marker_after_install_only() {
    let (fixture, _ownership, record) = install_fixture();
    let (signed, trust) = sign_intent(&record, fixture.uid);
    let executor = RootExecutor::new(
        fixture.layout.clone(),
        trust,
        ExecutorConfig {
            expected_uid: fixture.uid,
            expected_epoch: record.epoch,
            expected_target_hash: record.selftest_target_hash.clone(),
        },
    )
    .expect("executor")
    .with_marker(MarkerContext {
        install_id: record.install_id.clone(),
        expected_key_id: Some(record.install_key_id.clone()),
        key_seed_path: fixture.layout.install_key_seed(),
        key_history_generation: 1,
    });
    let outcome = executor.execute(&signed, NOW).expect("selftest executes");
    assert_eq!(outcome.marker_path, Some(fixture.layout.advanced_marker()));
    assert!(fixture.layout.advanced_marker().exists());
    let status = read_status(&fixture.layout, fixture.uid);
    assert_eq!(status.tier, CustosTier::Advanced);
    assert!(status.advanced_marker_valid);
    assert_eq!(status.state, AdvancedState::Installed);
    assert_eq!(status.audit_entries, 1);

    let second = executor.execute(&signed, NOW).expect_err("replay");
    assert!(matches!(
        second,
        crate::executor::ExecuteError::Replay { .. }
    ));
}

#[test]
fn uninstall_uses_allowlist_and_retains_receipt() {
    let (fixture, _ownership, _record) = install_fixture();
    let sentinel = fixture._temp.path().join("outside-sentinel");
    fs::write(&sentinel, b"keep").expect("sentinel");
    let unknown_plist = fixture
        .locations
        .launch_daemons_dir
        .join("com.example.keep.plist");
    fs::write(&unknown_plist, b"keep").expect("unknown plist");
    let mut options = UninstallOptions::production(fixture.layout.clone());
    options.locations = fixture.locations.clone();
    options.expected_uid = fixture.uid;
    options.purge = true;
    options.purge_users = true;
    options.now_unix = NOW;
    let runner = Fixture::runner();
    let ownership = RecordingOwnership::default();
    let outcome = uninstall(&options, &runner, &ownership).expect("uninstall");
    assert!(outcome.receipt.purge);
    assert!(sentinel.exists());
    assert!(unknown_plist.exists());
    assert!(!fixture.layout.install_record().exists());
    assert!(!fixture.layout.advanced_marker().exists());
    assert!(!fixture.layout.keys_dir().exists());
    assert!(!fixture.layout.observations_dir().exists());
    assert!(!fixture.layout.bin_dir().exists());
    assert!(
        fixture
            .layout
            .root()
            .join("uninstall-receipt.json")
            .exists()
    );
    let calls = runner.calls();
    assert!(
        calls.iter().any(|call| call.program == LAUNCHCTL
            && call.args.first().is_some_and(|arg| arg == "bootout"))
    );
    assert!(
        calls
            .iter()
            .any(|call| call.program == DSCL && call.args.iter().any(|arg| arg == "-delete"))
    );
    assert_eq!(outcome.receipt.removed_users.len(), 4);
}

#[test]
fn verify_installation_reports_missing_when_absent() {
    let fixture = Fixture::new();
    let mut options = UninstallOptions::production(fixture.layout.clone());
    options.locations = fixture.locations.clone();
    options.expected_uid = fixture.uid;
    let verification = verify_installation(&options).expect("verify");
    assert!(!verification.installed);
    assert!(!verification.issues.is_empty());
}

#[test]
fn install_writes_a_verified_baseline_vault_and_anchor() {
    let (fixture, _ownership, record) = install_fixture();
    assert!(fixture.layout.vault_manifest().exists());
    assert!(fixture.layout.anchor_file().exists());
    assert!(fixture.layout.vault_blobs_dir().is_dir());
    let key = crate::marker::load_public_key(&record.install_key_public, fixture.uid)
        .expect("install key");
    assert!(
        crate::vault::verify_vault(&fixture.layout, fixture.uid, &key).is_ok(),
        "vault/anchor verification failed"
    );
}

#[test]
fn vault_repair_restores_a_tampered_baseline_file() {
    let (fixture, _ownership, record) = install_fixture();
    let binary = fixture.layout.bin_dir().join(ROLE_BINARY);
    let original = fs::read(&binary).expect("original binary");
    fs::write(&binary, b"tampered").expect("tamper");
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).expect("mode");

    let options = VaultRepairOptions {
        layout: fixture.layout.clone(),
        locations: fixture.locations.clone(),
        expected_uid: fixture.uid,
    };
    let outcome = repair_installation(&options, &RecordingOwnership::default()).expect("repair");
    assert!(outcome.repaired.contains(&binary));
    assert_eq!(outcome.entries, 12);
    assert_eq!(fs::read(&binary).expect("restored"), original);
    let key = crate::marker::load_public_key(&record.install_key_public, fixture.uid)
        .expect("install key");
    assert!(crate::vault::verify_vault(&fixture.layout, fixture.uid, &key).is_ok());
}

#[test]
fn automatic_vault_repair_is_opt_in_and_restores_drift() {
    use crate::vault_watch;
    let (fixture, ownership, _record) = install_fixture();
    let runner = FakeRunner::new();
    let disabled =
        vault_watch::auto_repair_once(&fixture.layout, fixture.uid, NOW, &ownership, &runner)
            .expect("disabled");
    assert_eq!(disabled.skipped.as_deref(), Some("disabled"));

    vault_watch::write_config(
        &fixture.layout,
        &vault_watch::VaultAutoRepairConfig::new(true, true, NOW),
        fixture.uid,
        &ownership,
    )
    .expect("enable");
    let binary = fixture.layout.bin_dir().join(ROLE_BINARY);
    let original = fs::read(&binary).expect("binary");
    fs::write(&binary, b"tampered").expect("tamper");
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).expect("mode");
    let outcome =
        vault_watch::auto_repair_once(&fixture.layout, fixture.uid, NOW + 1, &ownership, &runner)
            .expect("auto repair");
    assert!(outcome.repaired.contains(&binary));
    assert_eq!(fs::read(&binary).expect("restored"), original);
    assert_eq!(outcome.restarted.len(), 4);
    assert!(!runner.calls().is_empty());
    crate::audit::verify_audit_chain(&fixture.layout, fixture.uid).expect("audit chain");
}

#[test]
fn automatic_vault_repair_skips_while_install_lock_is_held() {
    use crate::vault_watch;
    let (fixture, ownership, _record) = install_fixture();
    vault_watch::write_config(
        &fixture.layout,
        &vault_watch::VaultAutoRepairConfig::new(true, false, NOW),
        fixture.uid,
        &ownership,
    )
    .expect("enable");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(fixture.layout.install_lock())
        .expect("lock");
    lock.try_lock_exclusive().expect("exclusive");
    let outcome = vault_watch::auto_repair_once(
        &fixture.layout,
        fixture.uid,
        NOW,
        &ownership,
        &FakeRunner::new(),
    )
    .expect("skip");
    assert_eq!(outcome.skipped.as_deref(), Some("install_in_progress"));
    lock.unlock().expect("unlock");
}

#[test]
fn peer_auto_restart_is_opt_in_and_respects_cooldown() {
    use crate::peer_watch;
    let (fixture, ownership, _record) = install_fixture();
    let mut last = std::collections::HashMap::new();
    let disabled = peer_watch::restart_stale_peers(
        &fixture.layout,
        fixture.uid,
        NOW,
        &mut last,
        &FakeRunner::new(),
    )
    .expect("disabled");
    assert_eq!(disabled.skipped.as_deref(), Some("disabled"));

    peer_watch::write_config(
        &fixture.layout,
        &peer_watch::PeerAutoRestartConfig::new(true, 60, 300, NOW),
        fixture.uid,
        &ownership,
    )
    .expect("enable");
    for role in Role::ALL {
        let at = if role == Role::Core { NOW - 600 } else { NOW };
        let path = fixture
            .locations
            .role_state_root
            .join(role.as_str())
            .join("heartbeat.json");
        fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "schema": "verlinpark.custos_role_heartbeat/v1",
                "role": role.as_str(),
                "pid": 42,
                "unix": at,
                "state": "alive",
            }))
            .expect("heartbeat"),
        )
        .expect("write heartbeat");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("mode");
    }
    let runner = FakeRunner::new();
    let outcome =
        peer_watch::restart_stale_peers(&fixture.layout, fixture.uid, NOW, &mut last, &runner)
            .expect("restart stale");
    assert_eq!(
        outcome.restarted,
        vec!["com.verlintas.custos-core".to_string()]
    );
    assert!(outcome.confirmed.is_empty());
    assert_eq!(
        outcome.unconfirmed,
        vec!["com.verlintas.custos-core".to_string()]
    );
    assert!(runner.calls().iter().any(|call| {
        call.program == "/bin/launchctl"
            && call.args
                == vec![
                    "kickstart".to_string(),
                    "-k".to_string(),
                    "system/com.verlintas.custos-core".to_string(),
                ]
    }));
    crate::audit::verify_audit_chain(&fixture.layout, fixture.uid).expect("audit chain");

    let second =
        peer_watch::restart_stale_peers(&fixture.layout, fixture.uid, NOW + 10, &mut last, &runner)
            .expect("cooldown");
    assert!(second.restarted.is_empty());
}

#[test]
fn peer_auto_restart_confirms_a_new_heartbeat() {
    use crate::peer_watch;
    let (fixture, ownership, _record) = install_fixture();
    peer_watch::write_config(
        &fixture.layout,
        &peer_watch::PeerAutoRestartConfig::new(true, 60, 300, NOW),
        fixture.uid,
        &ownership,
    )
    .expect("enable");
    let core_path = fixture
        .locations
        .role_state_root
        .join("core")
        .join("heartbeat.json");
    for role in Role::ALL {
        let path = fixture
            .locations
            .role_state_root
            .join(role.as_str())
            .join("heartbeat.json");
        let at = if role == Role::Core { NOW - 600 } else { NOW };
        fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "schema": "verlinpark.custos_role_heartbeat/v1",
                "role": role.as_str(),
                "pid": 42,
                "unix": at,
                "state": "alive",
            }))
            .expect("heartbeat"),
        )
        .expect("write heartbeat");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("mode");
    }
    let write_path = core_path.clone();
    let runner = FakeRunner::with_handler(move |request: &CommandRequest| {
        if request.program == "/bin/launchctl"
            && request.args.first().is_some_and(|arg| arg == "kickstart")
        {
            fs::write(
                &write_path,
                serde_json::to_vec(&serde_json::json!({
                    "schema": "verlinpark.custos_role_heartbeat/v1",
                    "role": "core",
                    "pid": 99,
                    "unix": NOW,
                    "state": "alive",
                }))
                .expect("heartbeat"),
            )
            .expect("refresh heartbeat");
            let _ = fs::set_permissions(&write_path, fs::Permissions::from_mode(0o600));
        }
        FakeResponse::ok(Vec::new())
    });
    let mut last = std::collections::HashMap::new();
    let outcome =
        peer_watch::restart_stale_peers(&fixture.layout, fixture.uid, NOW, &mut last, &runner)
            .expect("restart stale");
    assert_eq!(
        outcome.confirmed,
        vec!["com.verlintas.custos-core".to_string()]
    );
    assert!(outcome.unconfirmed.is_empty());
}

#[test]
fn vault_repair_restarts_only_affected_fixed_services() {
    let (fixture, _ownership, _record) = install_fixture();
    let runner = FakeRunner::new();
    let options = VaultRepairOptions {
        layout: fixture.layout.clone(),
        locations: fixture.locations.clone(),
        expected_uid: fixture.uid,
    };
    let role_binary = fixture.layout.bin_dir().join(ROLE_BINARY);
    let labels = restart_repaired_services(&options, &[role_binary], &runner).expect("restart");
    assert_eq!(labels.len(), 4);
    let calls = runner.calls();
    assert!(calls.iter().any(|call| {
        call.program == LAUNCHCTL
            && call.args
                == vec![
                    "kickstart".to_string(),
                    "-k".to_string(),
                    "system/com.verlintas.custos-core".to_string(),
                ]
    }));
    assert!(calls.iter().any(|call| {
        call.program == LAUNCHCTL
            && call.args
                == vec![
                    "print".to_string(),
                    "system/com.verlintas.custos-sentinel".to_string(),
                ]
    }));

    let runner = FakeRunner::new();
    let plist = fixture
        .locations
        .launch_daemons_dir
        .join("com.verlintas.custos-root-monitor.plist");
    let labels = restart_repaired_services(&options, std::slice::from_ref(&plist), &runner)
        .expect("restart");
    assert_eq!(labels, vec!["com.verlintas.custos-root-monitor"]);
    let calls = runner.calls();
    assert!(calls.iter().any(|call| {
        call.program == LAUNCHCTL
            && call.args
                == vec![
                    "bootstrap".to_string(),
                    "system".to_string(),
                    plist.display().to_string(),
                ]
    }));
}

#[test]
fn install_writes_signed_key_history_and_rotation_grace() {
    let (fixture, ownership, record) = install_fixture();
    let history = crate::key_history::load(&fixture.layout, fixture.uid)
        .expect("history")
        .expect("present");
    assert_eq!(history.generation, 1);
    let install_key = crate::marker::load_public_key(&record.install_key_public, fixture.uid)
        .expect("install key");
    assert!(vp_protocol::custos::key_history_signature_valid(
        &history,
        &install_key
    ));
    assert!(
        history
            .install_public_key(&record.install_key_id, NOW)
            .is_some()
    );

    let old_public = fs::read(&record.role(Role::Core).unwrap().public_key_path).unwrap();
    let old_key: [u8; 32] = old_public.as_slice().try_into().expect("32-byte key");
    let old_key_id = crate::intent::key_id_for_public_key(&old_key);
    let rotate = rotate_role_key(
        &RotateRoleOptions {
            layout: fixture.layout.clone(),
            locations: fixture.locations.clone(),
            expected_uid: fixture.uid,
            role: Role::Core,
            now_unix: NOW,
            grace_secs: 3600,
            role_uid_override: Some(fixture.uid),
        },
        &RecordingOwnership::default(),
    )
    .expect("rotate core");
    let history = crate::key_history::load(&fixture.layout, fixture.uid)
        .unwrap()
        .unwrap();
    assert!(history.role_public_key("core", &old_key_id, NOW).is_some());
    assert!(
        history
            .role_public_key("core", &old_key_id, NOW + 3601)
            .is_none()
    );
    assert!(
        history
            .role_public_key("core", &rotate.new_key_id, NOW)
            .is_some()
    );

    let seed = crate::marker::read_seed(&record.install_key_seed, fixture.uid, 0o400).unwrap();
    let revoked = crate::key_history::revoke_role(
        &fixture.layout,
        &record,
        seed,
        Role::Core,
        &old_key_id,
        fixture.uid,
        NOW,
        &ownership,
    )
    .unwrap();
    assert!(revoked.role_public_key("core", &old_key_id, NOW).is_none());
}

#[test]
fn root_trust_store_accepts_rotated_role_key_only_in_grace() {
    let (fixture, _ownership, record) = install_fixture();
    let old_public = crate::marker::load_public_key(
        &record.role(Role::Core).unwrap().public_key_path,
        fixture.uid,
    )
    .unwrap();
    let old_id = crate::intent::key_id_for_public_key(&old_public);
    let rotate = rotate_role_key(
        &RotateRoleOptions {
            layout: fixture.layout.clone(),
            locations: fixture.locations.clone(),
            expected_uid: fixture.uid,
            role: Role::Core,
            now_unix: NOW,
            grace_secs: 60,
            role_uid_override: Some(fixture.uid),
        },
        &RecordingOwnership::default(),
    )
    .expect("rotate core");

    let trust = crate::runtime::load_trust_store_at(
        &fixture.layout,
        fixture.uid,
        Some(record.install_id.as_str()),
        NOW,
    )
    .expect("trust during grace");
    assert!(trust.get(&old_id).is_some());
    assert!(trust.get(&rotate.new_key_id).is_some());

    let expired = crate::runtime::load_trust_store_at(
        &fixture.layout,
        fixture.uid,
        Some(record.install_id.as_str()),
        NOW + 61,
    )
    .expect("trust after grace");
    assert!(expired.get(&old_id).is_none());
    assert!(expired.get(&rotate.new_key_id).is_some());
}

#[test]
fn root_intent_verifier_accepts_old_role_signature_only_in_grace() {
    let (fixture, _ownership, record) = install_fixture();
    let core = record.role(Role::Core).unwrap();
    let warden = record.role(Role::Warden).unwrap();
    let core_seed = read_seed(&core.private_key_path, fixture.uid, 0o400).unwrap();
    let warden_seed = read_seed(&warden.private_key_path, fixture.uid, 0o400).unwrap();
    rotate_role_key(
        &RotateRoleOptions {
            layout: fixture.layout.clone(),
            locations: fixture.locations.clone(),
            expected_uid: fixture.uid,
            role: Role::Core,
            now_unix: NOW,
            grace_secs: 60,
            role_uid_override: Some(fixture.uid),
        },
        &RecordingOwnership::default(),
    )
    .expect("rotate core");
    let payload = IntentPayload {
        version: 1,
        intent_id: "11".repeat(16),
        action_id: "RPR-01".into(),
        epoch: record.epoch,
        issued_at_unix: NOW - 10,
        expires_at_unix: NOW + 60,
        target_hash: "ab".repeat(32),
        nonce: "22".repeat(16),
    };
    let signatures = [
        Ed25519Signer::from_seed(Role::Core, core_seed)
            .unwrap()
            .sign_payload(&payload)
            .unwrap(),
        Ed25519Signer::from_seed(Role::Warden, warden_seed)
            .unwrap()
            .sign_payload(&payload)
            .unwrap(),
    ];
    let intent = SignedIntent::new(payload, signatures.to_vec());
    let trust = crate::runtime::load_trust_store_at(
        &fixture.layout,
        fixture.uid,
        Some(record.install_id.as_str()),
        NOW,
    )
    .expect("trust during grace");
    let verifier = IntentVerifier::new(trust, record.epoch, "ab".repeat(32)).unwrap();
    assert!(verifier.verify(&intent, NOW).is_ok());

    let expired = crate::runtime::load_trust_store_at(
        &fixture.layout,
        fixture.uid,
        Some(record.install_id.as_str()),
        NOW + 61,
    )
    .expect("trust after grace");
    let verifier = IntentVerifier::new(expired, record.epoch, "ab".repeat(32)).unwrap();
    assert!(verifier.verify(&intent, NOW + 61).is_err());
}

#[test]
fn install_key_rotation_retires_old_key_with_grace() {
    let (fixture, _ownership, record) = install_fixture();
    let old_id = record.install_key_id.clone();
    let outcome = crate::key_rotation::rotate_install_key(
        &crate::key_rotation::RotateInstallKeyOptions {
            layout: fixture.layout.clone(),
            locations: fixture.locations.clone(),
            expected_uid: fixture.uid,
            now_unix: NOW,
            grace_secs: 60,
        },
        &RecordingOwnership::default(),
    )
    .expect("rotate install key");
    let history = crate::key_history::load(&fixture.layout, fixture.uid)
        .expect("history")
        .expect("present");
    assert!(history.install_public_key(&old_id, NOW).is_some());
    assert!(history.install_public_key(&old_id, NOW + 61).is_none());
    assert!(
        history
            .install_public_key(&outcome.new_key_id, NOW)
            .is_some()
    );
    assert_eq!(
        history.active_install_key_id(),
        Some(outcome.new_key_id.as_str())
    );
    crate::audit::verify_audit_chain(&fixture.layout, fixture.uid).expect("audit chain");
}

#[test]
fn invalid_key_history_is_not_silently_reinitialized() {
    let (fixture, ownership, record) = install_fixture();
    fs::write(fixture.layout.published_key_history(), b"not a key history").unwrap();
    let seed = read_seed(&record.install_key_seed, fixture.uid, 0o400).unwrap();
    let error = crate::key_history::ensure_initial(
        &fixture.layout,
        &record,
        seed,
        fixture.uid,
        NOW,
        &ownership,
    )
    .expect_err("invalid history must fail closed");
    assert!(matches!(
        error,
        crate::key_history::KeyHistoryError::Invalid(_)
    ));
    assert_eq!(
        fs::read(fixture.layout.published_key_history()).unwrap(),
        b"not a key history"
    );
}

#[test]
fn verify_reports_invalid_key_history_as_degraded() {
    let (fixture, _ownership, _record) = install_fixture();
    fs::write(fixture.layout.published_key_history(), b"tampered").unwrap();
    let mut options = UninstallOptions::production(fixture.layout.clone());
    options.locations = fixture.locations.clone();
    options.expected_uid = fixture.uid;
    let verification = verify_installation(&options).expect("verification");
    assert!(!verification.installed);
    assert_eq!(verification.status.state, AdvancedState::Degraded);
    assert!(
        verification
            .issues
            .iter()
            .any(|issue| issue.contains("key history")),
        "{:?}",
        verification.issues
    );
}

#[test]
fn revoked_role_key_cannot_be_reactivated() {
    let (fixture, ownership, record) = install_fixture();
    let old_public = crate::marker::load_public_key(
        &record.role(Role::Core).unwrap().public_key_path,
        fixture.uid,
    )
    .unwrap();
    let old_id = crate::intent::key_id_for_public_key(&old_public);
    rotate_role_key(
        &RotateRoleOptions {
            layout: fixture.layout.clone(),
            locations: fixture.locations.clone(),
            expected_uid: fixture.uid,
            role: Role::Core,
            now_unix: NOW,
            grace_secs: 60,
            role_uid_override: Some(fixture.uid),
        },
        &RecordingOwnership::default(),
    )
    .expect("rotate core");
    let seed = read_seed(&record.install_key_seed, fixture.uid, 0o400).unwrap();
    crate::key_history::revoke_role(
        &fixture.layout,
        &record,
        seed,
        Role::Core,
        &old_id,
        fixture.uid,
        NOW,
        &ownership,
    )
    .expect("revoke old core key");
    let error = crate::key_history::rotate_role(
        &fixture.layout,
        &record,
        seed,
        Role::Core,
        &old_public,
        60,
        fixture.uid,
        NOW,
        &ownership,
    )
    .expect_err("revoked key must not be reused");
    assert!(matches!(
        error,
        crate::key_history::KeyHistoryError::Invalid(_)
    ));
    crate::audit::verify_audit_chain(&fixture.layout, fixture.uid).expect("audit chain");
}

#[test]
fn rotate_install_key_replaces_key_epoch_vault_and_publication() {
    let (fixture, _ownership, record) = install_fixture();
    let old_seed = fs::read(&record.install_key_seed).expect("old seed");
    let old_public = fs::read(&record.install_key_public).expect("old public");
    let outcome = crate::key_rotation::rotate_install_key(
        &crate::key_rotation::RotateInstallKeyOptions {
            layout: fixture.layout.clone(),
            locations: fixture.locations.clone(),
            expected_uid: fixture.uid,
            now_unix: NOW,
            grace_secs: 0,
        },
        &RecordingOwnership::default(),
    )
    .expect("rotate install key");
    let rotated = read_install_record(&fixture.layout, fixture.uid).expect("record");
    assert_ne!(rotated.install_key_id, record.install_key_id);
    assert_eq!(rotated.epoch, record.epoch + 1);
    assert!(
        crate::key_history::read_generation(&fixture.layout, fixture.uid).unwrap() > 1,
        "install rotation must bind the new history generation"
    );
    assert_ne!(
        fs::read(&rotated.install_key_seed).expect("new seed"),
        old_seed
    );
    let new_public = fs::read(&rotated.install_key_public).expect("new public");
    assert_ne!(new_public, old_public);
    assert_eq!(
        fs::read(fixture.layout.published_install_key_public()).expect("published"),
        new_public
    );
    let new_key =
        crate::marker::load_public_key(&rotated.install_key_public, fixture.uid).expect("new key");
    assert!(crate::vault::verify_vault(&fixture.layout, fixture.uid, &new_key).is_ok());
    let old_key: [u8; 32] = old_public.try_into().expect("old key bytes");
    assert!(crate::vault::verify_vault(&fixture.layout, fixture.uid, &old_key).is_err());
    assert!(!fixture.layout.pending_key_rotation().exists());
    crate::audit::verify_audit_chain(&fixture.layout, fixture.uid).expect("audit chain");
    assert!(outcome.new_epoch > outcome.old_epoch);
}

#[test]
fn rotate_role_replaces_seed_public_key_and_published_copy() {
    let (fixture, _ownership, record) = install_fixture();
    let installed = record.role(Role::Core).expect("core role");
    let old_seed = fs::read(&installed.private_key_path).expect("old seed");
    let old_public = fs::read(&installed.public_key_path).expect("old public");
    let outcome = rotate_role_key(
        &RotateRoleOptions {
            layout: fixture.layout.clone(),
            locations: fixture.locations.clone(),
            expected_uid: fixture.uid,
            role: Role::Core,
            now_unix: NOW,
            grace_secs: 0,
            role_uid_override: Some(fixture.uid),
        },
        &RecordingOwnership::default(),
    )
    .expect("rotate");
    assert_eq!(outcome.role, Role::Core);
    assert_ne!(outcome.old_key_id, outcome.new_key_id);
    let new_seed = fs::read(&installed.private_key_path).expect("new seed");
    let new_public = fs::read(&installed.public_key_path).expect("new public");
    assert_ne!(old_seed, new_seed);
    assert_ne!(old_public, new_public);
    let signer = Ed25519Signer::from_seed(Role::Core, new_seed.try_into().expect("32-byte seed"))
        .expect("signer");
    assert_eq!(signer.public_key_bytes().as_slice(), new_public.as_slice());
    assert_eq!(
        fs::read(fixture.layout.published_role_key(Role::Core)).expect("published"),
        new_public
    );
    assert!(!fixture.layout.pending_key_rotation().exists());
    crate::audit::verify_audit_chain(&fixture.layout, fixture.uid).expect("audit chain");
}

#[test]
fn status_detects_an_older_signed_key_history_generation() {
    let (fixture, _ownership, _record) = install_fixture();
    assert_eq!(
        crate::key_history::read_generation(&fixture.layout, fixture.uid).unwrap(),
        1
    );
    let old_history = fs::read(fixture.layout.published_key_history()).unwrap();
    rotate_role_key(
        &RotateRoleOptions {
            layout: fixture.layout.clone(),
            locations: fixture.locations.clone(),
            expected_uid: fixture.uid,
            role: Role::Core,
            now_unix: NOW,
            grace_secs: 60,
            role_uid_override: Some(fixture.uid),
        },
        &RecordingOwnership::default(),
    )
    .expect("rotate core");
    assert!(
        crate::key_history::read_generation(&fixture.layout, fixture.uid).unwrap() > 1,
        "role rotation must bind the new history generation"
    );
    fs::write(fixture.layout.published_key_history(), old_history).unwrap();
    let status = read_status(&fixture.layout, fixture.uid);
    assert!(
        status
            .issues
            .iter()
            .any(|issue| issue.contains("older than the recorded generation")),
        "{:?}",
        status.issues
    );
}

#[test]
fn generation_bind_is_monotonic_and_explicit_rollback_is_allowed() {
    let (fixture, ownership, _record) = install_fixture();
    assert_eq!(
        crate::key_history::read_generation(&fixture.layout, fixture.uid).unwrap(),
        1
    );
    let error = crate::key_history::bind_generation(&fixture.layout, 0, fixture.uid, &ownership)
        .expect_err("generation must not move backwards");
    assert!(
        error.to_string().contains("cannot move backwards"),
        "{error}"
    );
    crate::key_history::bind_generation(&fixture.layout, 2, fixture.uid, &ownership)
        .expect("forward bind");
    assert_eq!(
        crate::key_history::read_generation(&fixture.layout, fixture.uid).unwrap(),
        2
    );
    crate::key_history::restore_generation(&fixture.layout, 1, fixture.uid, &ownership)
        .expect("explicit rollback");
    assert_eq!(
        crate::key_history::read_generation(&fixture.layout, fixture.uid).unwrap(),
        1
    );
}

#[test]
fn interrupted_role_rotation_is_recovered_from_the_signed_journal() {
    let (fixture, ownership, record) = install_fixture();
    let installed = record.role(Role::Core).expect("core role");
    let old_seed = read_seed(&installed.private_key_path, fixture.uid, 0o400).unwrap();
    let old_public =
        crate::marker::load_public_key(&installed.public_key_path, fixture.uid).unwrap();
    let old_history = crate::key_history::load(&fixture.layout, fixture.uid)
        .unwrap()
        .expect("history");
    let new_public = crate::marker::MarkerKey::from_seed([9u8; 32])
        .unwrap()
        .public_key_bytes();
    crate::key_rotation_journal::write_journal(
        &fixture.layout,
        &record,
        crate::key_rotation_journal::RotationOperation::Role,
        Some(Role::Core),
        record.epoch,
        record.epoch,
        &old_public,
        &new_public,
        Some(old_history),
        60,
        old_seed,
        NOW,
        fixture.uid,
        &ownership,
    )
    .unwrap();
    atomic_write_file(
        &installed.private_key_path,
        installed.private_key_path.parent().unwrap(),
        &[9u8; 32],
        WriteSpec {
            mode: 0o400,
            uid: fixture.uid,
            gid: installed.gid,
            context: "simulate interrupted role seed write",
        },
        &ownership,
    )
    .unwrap();
    atomic_write_file(
        &installed.public_key_path,
        &fixture.layout.keys_dir(),
        &new_public,
        WriteSpec {
            mode: FILE_PUBLIC_KEY_MODE,
            uid: fixture.uid,
            gid: 0,
            context: "simulate interrupted role public write",
        },
        &ownership,
    )
    .unwrap();
    assert!(fixture.layout.pending_key_rotation().exists());
    let recovery = crate::key_rotation_journal::recover_role_rotation(
        &fixture.layout,
        &record,
        Role::Core,
        Some(fixture.uid),
        fixture.uid,
        NOW,
        &ownership,
    )
    .unwrap();
    assert!(matches!(
        recovery,
        crate::key_rotation_journal::RotationRecovery::Completed { .. }
    ));
    let history = crate::key_history::load(&fixture.layout, fixture.uid)
        .unwrap()
        .expect("history");
    assert_eq!(
        history.active_role_key_id("core"),
        Some(crate::intent::key_id_for_public_key(&new_public).as_str())
    );
    assert!(
        history
            .role_public_key(
                "core",
                &crate::intent::key_id_for_public_key(&old_public),
                NOW
            )
            .is_some()
    );
    assert_eq!(
        crate::key_history::read_generation(&fixture.layout, fixture.uid).unwrap(),
        history.generation,
        "recovery must bind the recovered history generation"
    );
    assert!(!fixture.layout.pending_key_rotation().exists());
}

#[test]
fn interrupted_install_rotation_is_recovered_from_the_signed_journal() {
    let (fixture, ownership, record) = install_fixture();
    let old_seed = read_seed(&record.install_key_seed, fixture.uid, 0o400).unwrap();
    let old_public =
        crate::marker::load_public_key(&record.install_key_public, fixture.uid).unwrap();
    let old_history = crate::key_history::load(&fixture.layout, fixture.uid)
        .unwrap()
        .expect("history");
    let new_seed = [10u8; 32];
    let new_key = crate::marker::MarkerKey::from_seed(new_seed).unwrap();
    let new_public = new_key.public_key_bytes();
    let new_key_id = new_key.key_id().to_string();
    let new_epoch = record.epoch + 1;
    let mut updated = record.clone();
    updated.epoch = new_epoch;
    updated.installed_at_unix = NOW;
    updated.build_hash = crate::marker::build_hash();
    updated.charter_hash = crate::marker::charter_hash();
    updated.install_key_id = new_key_id.clone();
    updated.selftest_target_hash =
        crate::marker::selftest_target_hash(&record.install_id, new_epoch, &new_key_id);
    updated.upgraded_from_epoch = Some(record.epoch);
    crate::key_rotation_journal::write_journal(
        &fixture.layout,
        &record,
        crate::key_rotation_journal::RotationOperation::Install,
        None,
        record.epoch,
        new_epoch,
        &old_public,
        &new_public,
        Some(old_history),
        60,
        old_seed,
        NOW,
        fixture.uid,
        &ownership,
    )
    .unwrap();
    atomic_write_file(
        &fixture.layout.install_key_seed(),
        &fixture.layout.keys_dir(),
        &new_seed,
        WriteSpec {
            mode: 0o400,
            uid: fixture.uid,
            gid: 0,
            context: "simulate interrupted install seed write",
        },
        &ownership,
    )
    .unwrap();
    atomic_write_file(
        &fixture.layout.install_key_public(),
        &fixture.layout.keys_dir(),
        &new_public,
        WriteSpec {
            mode: FILE_PUBLIC_KEY_MODE,
            uid: fixture.uid,
            gid: 0,
            context: "simulate interrupted install public write",
        },
        &ownership,
    )
    .unwrap();
    atomic_write_file(
        &fixture.layout.install_record(),
        fixture.layout.root(),
        &serde_json::to_vec_pretty(&updated).unwrap(),
        WriteSpec {
            mode: FILE_MARKER_MODE,
            uid: fixture.uid,
            gid: 0,
            context: "simulate interrupted install record write",
        },
        &ownership,
    )
    .unwrap();
    atomic_write_file(
        &fixture.layout.epoch_file(),
        &fixture.layout.state_dir(),
        format!("{new_epoch}\n").as_bytes(),
        WriteSpec {
            mode: FILE_PRIVATE_MODE,
            uid: fixture.uid,
            gid: 0,
            context: "simulate interrupted epoch write",
        },
        &ownership,
    )
    .unwrap();
    let recovery = crate::key_rotation_journal::recover_install_rotation(
        &fixture.layout,
        &updated,
        fixture.uid,
        NOW,
        &ownership,
    )
    .unwrap();
    assert!(matches!(
        recovery,
        crate::key_rotation_journal::RotationRecovery::Completed { .. }
    ));
    let history = crate::key_history::load(&fixture.layout, fixture.uid)
        .unwrap()
        .expect("history");
    assert_eq!(history.active_install_key_id(), Some(new_key_id.as_str()));
    assert!(
        history
            .install_public_key(&record.install_key_id, NOW)
            .is_some()
    );
    assert_eq!(
        crate::key_history::read_generation(&fixture.layout, fixture.uid).unwrap(),
        history.generation,
        "recovery must bind the recovered history generation"
    );
    assert!(!fixture.layout.pending_key_rotation().exists());
}

#[test]
fn audit_growth_does_not_create_vault_drift() {
    let (fixture, _ownership, record) = install_fixture();
    crate::audit::append_audit(
        &fixture.layout,
        fixture.uid,
        crate::audit::AuditEvent {
            recorded_at_unix: NOW,
            kind: "test.audit".into(),
            action_id: "TEST-01".into(),
            intent_id: "test-intent".into(),
            epoch: record.epoch,
            target_hash: "00".repeat(32),
            signer_roles: Vec::new(),
            receipt_file: String::new(),
            receipt_sha256: String::new(),
        },
    )
    .expect("audit append");
    let key = crate::marker::load_public_key(&record.install_key_public, fixture.uid)
        .expect("install key");
    assert!(crate::vault::verify_vault(&fixture.layout, fixture.uid, &key).is_ok());
}

#[test]
fn vault_repair_refuses_a_corrupt_blob() {
    let (fixture, _ownership, record) = install_fixture();
    let key = crate::marker::load_public_key(&record.install_key_public, fixture.uid)
        .expect("install key");
    let blob = fs::read_dir(fixture.layout.vault_blobs_dir())
        .expect("blobs")
        .next()
        .expect("one blob")
        .expect("entry")
        .path();
    fs::set_permissions(&blob, fs::Permissions::from_mode(0o600)).expect("write mode");
    fs::write(&blob, b"corrupt").expect("corrupt blob");
    fs::set_permissions(&blob, fs::Permissions::from_mode(0o400)).expect("mode");
    let options = VaultRepairOptions {
        layout: fixture.layout.clone(),
        locations: fixture.locations.clone(),
        expected_uid: fixture.uid,
    };
    let error =
        repair_installation(&options, &RecordingOwnership::default()).expect_err("corrupt blob");
    assert!(error.to_string().contains("blob"));
    assert!(crate::vault::verify_vault(&fixture.layout, fixture.uid, &key).is_err());
}

#[test]
fn install_record_status_before_and_after_marker() {
    let (fixture, _ownership, record) = install_fixture();
    let before = read_status(&fixture.layout, fixture.uid);
    assert_eq!(before.tier, CustosTier::Advanced);
    assert!(before.install_record_present);
    assert!(!before.advanced_marker);
    assert_eq!(before.state, AdvancedState::AwaitingSelfTest);
    let (signed, trust) = sign_intent(&record, fixture.uid);
    let executor = RootExecutor::new(
        fixture.layout.clone(),
        trust,
        ExecutorConfig {
            expected_uid: fixture.uid,
            expected_epoch: record.epoch,
            expected_target_hash: record.selftest_target_hash.clone(),
        },
    )
    .expect("executor")
    .with_marker(MarkerContext {
        install_id: record.install_id.clone(),
        expected_key_id: Some(record.install_key_id.clone()),
        key_seed_path: fixture.layout.install_key_seed(),
        key_history_generation: 1,
    });
    executor.execute(&signed, NOW).expect("selftest");
    let after = read_status(&fixture.layout, fixture.uid);
    assert!(after.advanced_marker);
    assert!(after.advanced_marker_valid);
    assert_eq!(after.state, AdvancedState::Installed);
}

#[test]
fn installer_plan_can_use_injected_locations() {
    let fixture = Fixture::new();
    let plan =
        InstallerPlan::advanced_with_locations(&fixture.layout, &fixture.locations).expect("plan");
    assert_eq!(plan.locations, fixture.locations);
    assert!(plan.daemons.iter().all(|daemon| {
        daemon
            .plist_path
            .starts_with(&fixture.locations.launch_daemons_dir)
    }));
    assert!(plan.role_accounts.iter().all(|account| {
        account
            .home_dir
            .starts_with(&fixture.locations.role_state_root)
    }));
}

#[test]
fn marker_key_cannot_verify_wrong_public_key() {
    let (fixture, _ownership, record) = install_fixture();
    let (signed, trust) = sign_intent(&record, fixture.uid);
    let executor = RootExecutor::new(
        fixture.layout.clone(),
        trust,
        ExecutorConfig {
            expected_uid: fixture.uid,
            expected_epoch: record.epoch,
            expected_target_hash: record.selftest_target_hash.clone(),
        },
    )
    .expect("executor")
    .with_marker(MarkerContext {
        install_id: record.install_id.clone(),
        expected_key_id: Some(record.install_key_id.clone()),
        key_seed_path: fixture.layout.install_key_seed(),
        key_history_generation: 1,
    });
    executor.execute(&signed, NOW).expect("selftest");
    let marker = crate::marker::read_signed_marker(&fixture.layout, fixture.uid).expect("marker");
    assert!(crate::marker::verify_marker(&marker, &[7u8; 32]).is_err());
}

#[test]
fn plists_are_root_daemon_plists_without_aqua_limit() {
    let (fixture, _ownership, _record) = install_fixture();
    let plan =
        InstallerPlan::advanced_with_locations(&fixture.layout, &fixture.locations).expect("plan");
    for daemon in &plan.daemons {
        let text = fs::read_to_string(&daemon.plist_path).expect("plist");
        assert!(text.contains("<key>UserName</key>"));
        assert!(text.contains(&format!("<string>{}</string>", daemon.user_name())));
        assert!(text.contains("<key>GroupName</key>"));
        assert!(text.contains("<key>Umask</key>"));
        assert!(text.contains("<integer>63</integer>"));
        assert!(text.contains("<key>WorkingDirectory</key>"));
        assert!(!text.contains("LimitLoadToSessionType"));
        assert!(!text.contains("Aqua"));
    }
}

#[test]
fn logs_are_0600_and_owned_by_the_daemon_user() {
    let (fixture, ownership, record) = install_fixture();
    let plan =
        InstallerPlan::advanced_with_locations(&fixture.layout, &fixture.locations).expect("plan");
    let calls = ownership.calls.lock().expect("ownership lock").clone();
    for daemon in &plan.daemons {
        let metadata = fs::metadata(&daemon.stdout_path).expect("log metadata");
        assert_eq!(metadata.mode() & 0o777, 0o600);
        let (uid, gid) = match daemon.run_as {
            crate::installer::ServiceUser::Root => (0, 0),
            crate::installer::ServiceUser::Role(role) => {
                let installed = record.role(role).expect("role record");
                (installed.uid, installed.gid)
            }
        };
        // The atomic writer owns/chowns a `create_new` temp before renaming it
        // over the log; the final path inherits that ownership without a
        // second path-based chown (which would reintroduce a symlink race).
        assert!(
            calls.iter().any(|(path, call_uid, call_gid)| {
                path.parent() == daemon.stdout_path.parent()
                    && path
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().contains(".custos-tmp-"))
                    && *call_uid == uid
                    && *call_gid == gid
            }),
            "missing atomic ownership for {}",
            daemon.stdout_path.display()
        );
    }
}

#[test]
fn role_rotation_recovery_rejects_seed_new_public_old_and_retains_journal() {
    let (fixture, ownership, record) = install_fixture();
    let installed = record.role(Role::Core).expect("core role");
    let old_seed = read_seed(&installed.private_key_path, fixture.uid, 0o400).unwrap();
    let old_public =
        crate::marker::load_public_key(&installed.public_key_path, fixture.uid).unwrap();
    let old_history = crate::key_history::load(&fixture.layout, fixture.uid)
        .unwrap()
        .expect("history");
    let new_seed = [11u8; 32];
    let new_public = crate::intent::Ed25519Signer::from_seed(Role::Core, new_seed)
        .unwrap()
        .public_key_bytes();
    crate::key_rotation_journal::write_journal(
        &fixture.layout,
        &record,
        crate::key_rotation_journal::RotationOperation::Role,
        Some(Role::Core),
        record.epoch,
        record.epoch,
        &old_public,
        &new_public,
        Some(old_history),
        60,
        old_seed,
        NOW,
        fixture.uid,
        &ownership,
    )
    .unwrap();
    // Simulate a crash after the seed write but before the public-key write.
    atomic_write_file(
        &installed.private_key_path,
        installed.private_key_path.parent().unwrap(),
        &new_seed,
        WriteSpec {
            mode: 0o400,
            uid: fixture.uid,
            gid: installed.gid,
            context: "simulate interrupted role seed write",
        },
        &ownership,
    )
    .unwrap();
    let error = crate::key_rotation_journal::recover_role_rotation(
        &fixture.layout,
        &record,
        Role::Core,
        Some(fixture.uid),
        fixture.uid,
        NOW,
        &ownership,
    )
    .expect_err("seed/public mismatch must fail closed");
    assert!(error.to_string().contains("seed was replaced"), "{error}");
    assert!(
        fixture.layout.pending_key_rotation().exists(),
        "journal must be retained for recovery"
    );
}

#[test]
fn role_rotation_recovery_rejects_a_different_requested_role() {
    let (fixture, ownership, record) = install_fixture();
    let installed = record.role(Role::Core).expect("core role");
    let old_seed = read_seed(&installed.private_key_path, fixture.uid, 0o400).unwrap();
    let old_public =
        crate::marker::load_public_key(&installed.public_key_path, fixture.uid).unwrap();
    let old_history = crate::key_history::load(&fixture.layout, fixture.uid)
        .unwrap()
        .expect("history");
    let new_public = crate::intent::Ed25519Signer::from_seed(Role::Core, [12u8; 32])
        .unwrap()
        .public_key_bytes();
    crate::key_rotation_journal::write_journal(
        &fixture.layout,
        &record,
        crate::key_rotation_journal::RotationOperation::Role,
        Some(Role::Core),
        record.epoch,
        record.epoch,
        &old_public,
        &new_public,
        Some(old_history),
        60,
        old_seed,
        NOW,
        fixture.uid,
        &ownership,
    )
    .unwrap();
    let error = crate::key_rotation_journal::recover_role_rotation(
        &fixture.layout,
        &record,
        Role::Warden,
        None,
        fixture.uid,
        NOW,
        &ownership,
    )
    .expect_err("wrong role recovery must fail closed");
    assert!(
        error.to_string().contains("requested for warden"),
        "{error}"
    );
    assert!(fixture.layout.pending_key_rotation().exists());
}

#[test]
fn install_rotation_recovery_rejects_seed_new_public_old_and_retains_journal() {
    let (fixture, ownership, record) = install_fixture();
    let old_seed = read_seed(&record.install_key_seed, fixture.uid, 0o400).unwrap();
    let old_public =
        crate::marker::load_public_key(&record.install_key_public, fixture.uid).unwrap();
    let old_history = crate::key_history::load(&fixture.layout, fixture.uid)
        .unwrap()
        .expect("history");
    let new_seed = [13u8; 32];
    let new_public = crate::marker::MarkerKey::from_seed(new_seed)
        .unwrap()
        .public_key_bytes();
    let new_epoch = record.epoch + 1;
    crate::key_rotation_journal::write_journal(
        &fixture.layout,
        &record,
        crate::key_rotation_journal::RotationOperation::Install,
        None,
        record.epoch,
        new_epoch,
        &old_public,
        &new_public,
        Some(old_history),
        60,
        old_seed,
        NOW,
        fixture.uid,
        &ownership,
    )
    .unwrap();
    atomic_write_file(
        &fixture.layout.install_key_seed(),
        &fixture.layout.keys_dir(),
        &new_seed,
        WriteSpec {
            mode: 0o400,
            uid: fixture.uid,
            gid: 0,
            context: "simulate interrupted install seed write",
        },
        &ownership,
    )
    .unwrap();
    let error = crate::key_rotation_journal::recover_install_rotation(
        &fixture.layout,
        &record,
        fixture.uid,
        NOW,
        &ownership,
    )
    .expect_err("seed/public mismatch must fail closed");
    assert!(error.to_string().contains("seed was replaced"), "{error}");
    assert!(fixture.layout.pending_key_rotation().exists());
}

#[test]
fn role_rotation_updates_the_signed_marker_history_generation() {
    let (fixture, ownership, record) = install_fixture();
    let install_seed = read_seed(&record.install_key_seed, fixture.uid, 0o400).unwrap();
    let key = crate::marker::MarkerKey::from_seed(install_seed).unwrap();
    let mut marker = crate::marker::new_marker(
        record.install_id.clone(),
        record.epoch,
        crate::key_history::read_generation(&fixture.layout, fixture.uid).unwrap(),
        NOW,
    );
    key.sign_marker(&mut marker).unwrap();
    crate::marker::write_marker(&fixture.layout, fixture.uid, &marker).unwrap();
    rotate_role_key(
        &RotateRoleOptions {
            layout: fixture.layout.clone(),
            locations: fixture.locations.clone(),
            expected_uid: fixture.uid,
            role: Role::Core,
            now_unix: NOW,
            grace_secs: 60,
            role_uid_override: Some(fixture.uid),
        },
        &ownership,
    )
    .expect("rotate core");
    let history = crate::key_history::load(&fixture.layout, fixture.uid)
        .unwrap()
        .expect("history");
    let marker = crate::marker::read_signed_marker(&fixture.layout, fixture.uid).expect("marker");
    assert_eq!(marker.key_history_generation, history.generation);
    assert!(history.generation > 1);
}

#[test]
fn installer_rejects_a_tampered_source_binary_against_checksum_manifest() {
    let fixture = Fixture::new();
    fs::write(fixture.source_dir.join(ROLE_BINARY), b"tampered").expect("tamper");
    let error = install(
        &fixture.options(false),
        &Fixture::runner(),
        &RecordingOwnership::default(),
    )
    .expect_err("tampered source binary must fail closed");
    assert!(error.to_string().contains("checksum"), "{error}");
    assert!(
        !fixture.layout.bin_dir().join(ROLE_BINARY).exists(),
        "no binary may be installed after a manifest mismatch"
    );
}

#[test]
fn installer_rejects_missing_checksum_manifest() {
    let fixture = Fixture::new();
    fs::remove_file(fixture.source_dir.join("SHA256SUMS")).expect("remove manifest");
    let error = install(
        &fixture.options(false),
        &Fixture::runner(),
        &RecordingOwnership::default(),
    )
    .expect_err("missing checksum manifest must fail closed");
    assert!(error.to_string().contains("checksum manifest"), "{error}");
}

#[test]
fn installed_file_modes_are_restrictive() {
    let (fixture, _ownership, record) = install_fixture();
    let receipt_assert = |path: &Path, mode: u32| {
        let metadata = fs::metadata(path).expect("metadata");
        assert_eq!(metadata.uid(), fixture.uid);
        assert_eq!(metadata.mode() & 0o777, mode);
    };
    receipt_assert(&fixture.layout.install_record(), 0o644);
    receipt_assert(&fixture.layout.epoch_file(), 0o600);
    receipt_assert(&record.install_key_public, 0o444);
    receipt_assert(&record.install_key_seed, 0o400);
    for role in &record.roles {
        receipt_assert(&role.private_key_path, 0o400);
        receipt_assert(&role.public_key_path, 0o444);
    }
    for binary in [
        INSTALLER_BINARY,
        MONITOR_BINARY,
        EXECUTOR_BINARY,
        ROLE_BINARY,
    ] {
        receipt_assert(&fixture.layout.bin_dir().join(binary), 0o755);
    }
}

struct FailOnPathOwnership {
    needle: &'static str,
}

impl Ownership for FailOnPathOwnership {
    fn chown(&self, path: &Path, _uid: u32, _gid: u32) -> std::io::Result<()> {
        if path.to_string_lossy().contains(self.needle) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "injected ownership failure",
            ));
        }
        Ok(())
    }
}

#[test]
fn rotate_install_key_rollback_failure_retains_journal_and_reports_degraded() {
    let (fixture, _ownership, record) = install_fixture();
    let old_public = fs::read(&record.install_key_public).expect("old public");
    let error = crate::key_rotation::rotate_install_key(
        &crate::key_rotation::RotateInstallKeyOptions {
            layout: fixture.layout.clone(),
            locations: fixture.locations.clone(),
            expected_uid: fixture.uid,
            now_unix: NOW,
            grace_secs: 0,
        },
        &FailOnPathOwnership {
            needle: "key-history.generation",
        },
    )
    .expect_err("injected generation failure must fail");
    assert!(
        matches!(error, crate::install::InstallError::Rollback { .. }),
        "{error}"
    );
    assert!(error.to_string().contains("journal retained"), "{error}");
    assert!(
        fixture.layout.pending_key_rotation().exists(),
        "journal must be retained when rollback is incomplete"
    );
    assert_eq!(
        fs::read(&record.install_key_public).expect("restored public"),
        old_public,
        "rollback restores the old public key while surfacing degraded generation"
    );
}

#[test]
fn rotate_role_key_rollback_failure_retains_journal_and_reports_degraded() {
    let (fixture, _ownership, record) = install_fixture();
    let installed = record.role(Role::Core).expect("core role");
    let old_public = fs::read(&installed.public_key_path).expect("old public");
    let error = rotate_role_key(
        &RotateRoleOptions {
            layout: fixture.layout.clone(),
            locations: fixture.locations.clone(),
            expected_uid: fixture.uid,
            role: Role::Core,
            now_unix: NOW,
            grace_secs: 0,
            role_uid_override: Some(fixture.uid),
        },
        &FailOnPathOwnership {
            needle: "key-history.generation",
        },
    )
    .expect_err("injected generation failure must fail");
    assert!(
        matches!(error, crate::install::InstallError::Rollback { .. }),
        "{error}"
    );
    assert!(error.to_string().contains("journal retained"), "{error}");
    assert!(
        fixture.layout.pending_key_rotation().exists(),
        "journal must be retained when rollback is incomplete"
    );
    assert_eq!(
        fs::read(&installed.public_key_path).expect("restored public"),
        old_public,
        "rollback restores the old role public key while surfacing degraded generation"
    );
}
