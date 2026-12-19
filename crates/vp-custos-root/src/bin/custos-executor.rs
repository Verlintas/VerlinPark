//! CUSTOS Advanced root executor.
//!
//! `verify` is read-only. `verify --execute --yes` runs only the closed
//! SELFTEST-01 action, writes the receipt and audit entry, and then writes the
//! signed public marker. `apply --yes` runs a scoped RPR-01–RPR-07,
//! CTN-01–CTN-07, or REC-03/REC-04 action after verifying the 2-of-3 intent, publishing the
//! public keys, and calling the daemon's single `custos.action.apply` method.
//! `daemon` is a
//! minimal root liveness loop and performs no actions.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use vp_custos_root::action::{
    apply_action_for_owner, apply_local_daemon_restart, apply_local_service_restart,
    apply_local_verified_restore, parse_target_json, target_helper, verify_action_intent,
};
use vp_custos_root::audit::verify_audit_chain;
use vp_custos_root::daemon_client::{DEFAULT_ACTION_TIMEOUT, TcpDaemonTransport};
use vp_custos_root::executor::{
    ExecutorConfig, MarkerContext, RPR_01, RootAction, RootExecutor, SELFTEST_01,
};
use vp_custos_root::installer::read_install_record;
use vp_custos_root::layout::{ADVANCED_ROOT, RootLayout};
use vp_custos_root::runner::RealRunner;
use vp_custos_root::runtime::{load_intent, load_intent_file, load_trust_store};
use vp_custos_root::status::read_status;
use vp_protocol::custos::{
    CustosActionTarget, CustosService, DaemonTarget, GuiLeaseTarget, MergeEntryQuarantineTarget,
    PlanTaskClaimTarget, PlanTaskRetryTarget, ProjectDispatchTarget, RuntimeLeaseTarget,
    ServiceTarget, SessionRunTarget, SessionTarget, SupervisedProcessTarget,
    WorktreeQuarantineTarget,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("custos-executor: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let command = if args.is_empty() {
        "help".to_string()
    } else {
        args.remove(0)
    };
    match command.as_str() {
        "verify" => verify(args),
        "apply" => apply(args),
        "target" => target(args),
        "audit-verify" => audit_verify(args),
        "status" => status(args),
        "daemon" => daemon(args),
        "help" | "--help" | "-h" => {
            print_help();
            Ok(())
        }
        other => Err(format!("unknown command {other:?}")),
    }
}

fn verify(mut args: Vec<String>) -> Result<(), String> {
    let intent_id = take_required(&mut args, "--intent")?;
    let intent_file = take_optional(&mut args, "--intent-file").map(PathBuf::from);
    let execute = take_switch(&mut args, "--execute");
    let yes = take_switch(&mut args, "--yes");
    let layout = parse_root(&mut args)?;
    let record = read_install_record(&layout, 0).map_err(|error| error.to_string())?;
    let signed = match intent_file {
        Some(path) => load_intent_file(&path, 0),
        None => load_intent(&layout, 0, &intent_id),
    }
    .map_err(|error| error.to_string())?;
    let action = RootAction::from_id(&signed.payload.action_id).ok_or_else(|| {
        format!(
            "action {:?} is not in the root executor catalog",
            signed.payload.action_id
        )
    })?;
    match action {
        RootAction::Selftest01 => {
            reject_leftovers(&args)?;
            if execute && !yes {
                return Err("--execute requires --yes".to_string());
            }
            if signed.payload.action_id != SELFTEST_01 {
                return Err(format!(
                    "executor only accepts {SELFTEST_01}, not {:?}",
                    signed.payload.action_id
                ));
            }
            let trust = load_trust_store(&layout, 0).map_err(|error| error.to_string())?;
            let history_generation = vp_custos_root::key_history::read_generation(&layout, 0)
                .map_err(|error| error.to_string())?;
            let executor = RootExecutor::new(
                layout.clone(),
                trust,
                ExecutorConfig {
                    expected_uid: 0,
                    expected_epoch: record.epoch,
                    expected_target_hash: record.selftest_target_hash.clone(),
                },
            )
            .map_err(|error| error.to_string())?
            .with_marker(MarkerContext {
                install_id: record.install_id.clone(),
                expected_key_id: Some(record.install_key_id.clone()),
                key_seed_path: layout.install_key_seed(),
                key_history_generation: history_generation,
            });
            let now = unix_now();
            if execute {
                let outcome = executor
                    .execute(&signed, now)
                    .map_err(|error| error.to_string())?;
                println!("executed: true");
                println!("receipt: {}", outcome.receipt_path.display());
                println!("receipt-sha256: {}", outcome.receipt_sha256);
                println!("audit-seq: {}", outcome.audit.entry.seq);
                println!("audit-hash: {}", outcome.audit.hash);
                if let Some(marker) = outcome.marker_path {
                    println!("marker: {}", marker.display());
                }
            } else {
                let verified = executor
                    .verify(&signed, now)
                    .map_err(|error| error.to_string())?;
                print_verified(&verified);
            }
        }
        RootAction::Rpr01
        | RootAction::Rpr02
        | RootAction::Rpr03
        | RootAction::Rpr04
        | RootAction::Rpr05
        | RootAction::Rpr06
        | RootAction::Rpr07
        | RootAction::Ctn01
        | RootAction::Ctn02
        | RootAction::Ctn03
        | RootAction::Ctn04
        | RootAction::Ctn05
        | RootAction::Ctn06
        | RootAction::Ctn07
        | RootAction::Rec03
        | RootAction::Rec04
        | RootAction::Rec01
        | RootAction::Rec02
        | RootAction::Self04 => {
            let target_json = take_required(&mut args, "--target")?;
            reject_leftovers(&args)?;
            if execute {
                return Err("scoped daemon actions use `apply`, not `verify --execute`".to_string());
            }
            let target = parse_target_json(&target_json).map_err(|error| error.to_string())?;
            let now = unix_now();
            let (target_hash, verified) =
                verify_action_intent(&layout, 0, &record, &signed, &target, now)
                    .map_err(|error| error.to_string())?;
            println!("target-hash: {target_hash}");
            print_verified(&verified);
        }
    }
    Ok(())
}

fn print_verified(verified: &vp_custos_root::intent::VerifiedIntent) {
    println!("verified: true");
    println!("action: {}", verified.payload.action_id);
    println!("intent: {}", verified.payload.intent_id);
    let roles: Vec<&str> = verified
        .signer_roles
        .iter()
        .map(|role| role.as_str())
        .collect();
    println!("signers: {}", roles.join(","));
}

fn apply(mut args: Vec<String>) -> Result<(), String> {
    let intent_id = take_required(&mut args, "--intent")?;
    let intent_file = take_optional(&mut args, "--intent-file").map(PathBuf::from);
    let target_json = take_required(&mut args, "--target")?;
    let data_dir = PathBuf::from(take_required(&mut args, "--data-dir")?);
    let timeout = take_optional(&mut args, "--timeout-secs")
        .unwrap_or_else(|| DEFAULT_ACTION_TIMEOUT.as_secs().to_string())
        .parse::<u64>()
        .map_err(|_| "--timeout-secs must be u64".to_string())?;
    if !(1..=60).contains(&timeout) {
        return Err("--timeout-secs must be between 1 and 60".to_string());
    }
    let yes = take_switch(&mut args, "--yes");
    let backup_zip = take_optional(&mut args, "--backup-zip").map(PathBuf::from);
    let repository = take_optional(&mut args, "--repository").map(PathBuf::from);
    let snapshot = take_optional(&mut args, "--snapshot");
    let passphrase_file = take_optional(&mut args, "--passphrase-file").map(PathBuf::from);
    let keyring_dir = take_optional(&mut args, "--keyring-dir").map(PathBuf::from);
    let vp_binary = take_optional(&mut args, "--vp-binary").map(PathBuf::from);
    let plist = take_optional(&mut args, "--plist").map(PathBuf::from);
    let confirm_restore = take_switch(&mut args, "--confirm-restore");
    let daemon_uid = take_optional(&mut args, "--daemon-uid")
        .map(|value| {
            value
                .parse::<u32>()
                .map_err(|_| "--daemon-uid must be u32".to_string())
        })
        .transpose()?;
    let layout = parse_root(&mut args)?;
    reject_leftovers(&args)?;
    if !yes {
        return Err("apply requires --yes".to_string());
    }
    let record = read_install_record(&layout, 0).map_err(|error| error.to_string())?;
    let signed = match intent_file {
        Some(path) => load_intent_file(&path, 0),
        None => load_intent(&layout, 0, &intent_id),
    }
    .map_err(|error| error.to_string())?;
    let target = parse_target_json(&target_json).map_err(|error| error.to_string())?;
    if signed.payload.action_id == vp_protocol::custos::CUSTOS_ACTION_SELF_04 {
        let outcome = apply_local_service_restart(
            &layout,
            0,
            &record,
            &signed,
            &target,
            unix_now(),
            &RealRunner,
        )
        .map_err(|error| error.to_string())?;
        println!("applied: true");
        println!("status: {}", outcome.receipt.status);
        println!("action: {}", outcome.receipt.action_id);
        println!("intent: {}", outcome.receipt.intent_id);
        if let Some(kind) = &outcome.receipt.target_kind {
            println!("target-kind: {kind}");
        }
        if let Some(reference) = &outcome.receipt.target_ref {
            println!("target-ref: {reference}");
        }
        if let Some(postcondition) = &outcome.receipt.postcondition {
            println!("postcondition: {postcondition}");
        }
        println!("receipt-sha256: {}", outcome.receipt_sha256);
        println!("audit-seq: {}", outcome.audit.entry.seq);
        println!("audit-hash: {}", outcome.audit.hash);
        println!(
            "receipt: {}",
            serde_json::to_string(&outcome.receipt).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    if signed.payload.action_id == vp_protocol::custos::CUSTOS_ACTION_REC_02 {
        let (Some(vp_binary), Some(plist)) = (vp_binary, plist) else {
            return Err("REC-02 requires --vp-binary and --plist".to_string());
        };
        if backup_zip.is_some() == repository.is_some() {
            return Err("REC-02 requires exactly one of --backup-zip or --repository".to_string());
        }
        if !confirm_restore {
            return Err("REC-02 requires --confirm-restore".to_string());
        }
        let request = vp_custos_root::action::RestoreRequest {
            data_dir,
            vp_binary,
            plist,
            backup_zip,
            repository,
            snapshot,
            passphrase_file,
            keyring_dir,
        };
        let Some(daemon_uid) = daemon_uid else {
            return Err("REC-02 requires --daemon-uid".to_string());
        };
        let outcome = apply_local_verified_restore(
            &layout,
            0,
            daemon_uid,
            &record,
            &signed,
            &target,
            &request,
            unix_now(),
            &RealRunner,
        )
        .map_err(|error| error.to_string())?;
        println!("applied: true");
        println!("status: {}", outcome.receipt.status);
        println!("action: {}", outcome.receipt.action_id);
        println!("intent: {}", outcome.receipt.intent_id);
        println!(
            "postcondition: {}",
            outcome.receipt.postcondition.as_deref().unwrap_or("")
        );
        println!("receipt-sha256: {}", outcome.receipt_sha256);
        println!("audit-seq: {}", outcome.audit.entry.seq);
        println!("audit-hash: {}", outcome.audit.hash);
        println!(
            "receipt: {}",
            serde_json::to_string(&outcome.receipt).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    if signed.payload.action_id == vp_protocol::custos::CUSTOS_ACTION_REC_01 {
        let Some(daemon_uid) = daemon_uid else {
            return Err("REC-01 requires --daemon-uid".to_string());
        };
        let outcome = apply_local_daemon_restart(
            &layout,
            0,
            daemon_uid,
            &record,
            &signed,
            &target,
            unix_now(),
            &RealRunner,
        )
        .map_err(|error| error.to_string())?;
        println!("applied: true");
        println!("status: {}", outcome.receipt.status);
        println!("action: {}", outcome.receipt.action_id);
        println!("intent: {}", outcome.receipt.intent_id);
        if let Some(kind) = &outcome.receipt.target_kind {
            println!("target-kind: {kind}");
        }
        if let Some(reference) = &outcome.receipt.target_ref {
            println!("target-ref: {reference}");
        }
        if let Some(postcondition) = &outcome.receipt.postcondition {
            println!("postcondition: {postcondition}");
        }
        println!("receipt-sha256: {}", outcome.receipt_sha256);
        println!("audit-seq: {}", outcome.audit.entry.seq);
        println!("audit-hash: {}", outcome.audit.hash);
        println!(
            "receipt: {}",
            serde_json::to_string(&outcome.receipt).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    let Some(daemon_uid) = daemon_uid else {
        return Err("daemon actions require --daemon-uid".to_string());
    };
    let outcome = apply_action_for_owner(
        &layout,
        0,
        &record,
        &signed,
        &target,
        &data_dir,
        daemon_uid,
        unix_now(),
        Duration::from_secs(timeout),
        &TcpDaemonTransport,
    )
    .map_err(|error| error.to_string())?;
    println!("applied: true");
    println!("status: {}", outcome.receipt.status);
    println!("action: {}", outcome.receipt.action_id);
    println!("replayed: {}", outcome.receipt.replayed);
    println!("intent: {}", outcome.receipt.intent_id);
    println!("session: {}", outcome.receipt.session_id);
    if let Some(kind) = &outcome.receipt.target_kind {
        println!("target-kind: {kind}");
    }
    if let Some(reference) = &outcome.receipt.target_ref {
        println!("target-ref: {reference}");
    }
    if outcome.receipt.lease_id.is_empty() {
        if let Some(postcondition) = &outcome.receipt.postcondition {
            println!("postcondition: {postcondition}");
        }
    } else {
        println!("lease: {}", outcome.receipt.lease_id);
        println!("generation: {}", outcome.receipt.generation);
    }
    println!("keys: {}", outcome.published_keys.display());
    println!("receipt-sha256: {}", outcome.receipt_sha256);
    println!("audit-seq: {}", outcome.audit.entry.seq);
    println!("audit-hash: {}", outcome.audit.hash);
    println!(
        "receipt: {}",
        serde_json::to_string(&outcome.receipt).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn target(mut args: Vec<String>) -> Result<(), String> {
    let action = take_optional(&mut args, "--action").unwrap_or_else(|| RPR_01.to_string());
    let root_action =
        RootAction::from_id(&action).ok_or_else(|| format!("unknown action {action:?}"))?;
    let target = match root_action {
        RootAction::Selftest01 => {
            return Err("SELFTEST-01 uses the self-test target, not a daemon target".to_string());
        }
        RootAction::Rpr01 => {
            let target = RuntimeLeaseTarget {
                lease_id: take_required(&mut args, "--lease")?,
                session_id: take_required(&mut args, "--session")?,
                daemon_id: take_required(&mut args, "--daemon")?,
                generation: take_required(&mut args, "--generation")?
                    .parse::<u64>()
                    .map_err(|_| "--generation must be u64".to_string())?,
            };
            CustosActionTarget::RuntimeLease(target)
        }
        RootAction::Rpr02 => {
            let target = PlanTaskClaimTarget {
                session_id: take_required(&mut args, "--session")?,
                plan_seq: take_required(&mut args, "--plan-seq")?
                    .parse::<u64>()
                    .map_err(|_| "--plan-seq must be u64".to_string())?,
                task_id: take_required(&mut args, "--task")?,
                status: take_optional(&mut args, "--status")
                    .unwrap_or_else(|| "running".to_string()),
                attempts: take_optional(&mut args, "--attempts")
                    .map(|value| value.parse::<u32>())
                    .transpose()
                    .map_err(|_| "--attempts must be u32".to_string())?
                    .unwrap_or(1),
                started_at: take_optional(&mut args, "--started-at"),
            };
            CustosActionTarget::PlanTask(target)
        }
        RootAction::Rpr03 => {
            let target = SessionRunTarget {
                session_id: take_required(&mut args, "--session")?,
                run_id: take_required(&mut args, "--run")?,
                status: take_optional(&mut args, "--status")
                    .unwrap_or_else(|| "interrupted".to_string()),
                attempt: take_required(&mut args, "--attempt")?
                    .parse::<u32>()
                    .map_err(|_| "--attempt must be u32".to_string())?,
            };
            CustosActionTarget::SessionRun(target)
        }
        RootAction::Rpr05 => {
            let target = PlanTaskRetryTarget {
                session_id: take_required(&mut args, "--session")?,
                plan_seq: take_required(&mut args, "--plan-seq")?
                    .parse::<u64>()
                    .map_err(|_| "--plan-seq must be u64".to_string())?,
                task_id: take_required(&mut args, "--task")?,
                status: take_optional(&mut args, "--status")
                    .unwrap_or_else(|| "interrupted".to_string()),
                attempts: take_required(&mut args, "--attempts")?
                    .parse::<u32>()
                    .map_err(|_| "--attempts must be u32".to_string())?,
            };
            CustosActionTarget::PlanTaskRetry(target)
        }
        RootAction::Rpr04 | RootAction::Rpr06 | RootAction::Ctn01 | RootAction::Ctn02 => {
            let target = SessionTarget {
                session_id: take_required(&mut args, "--session")?,
                expected_status: take_optional(&mut args, "--expected-status"),
            };
            CustosActionTarget::Session(target)
        }
        RootAction::Rpr07 | RootAction::Ctn03 => {
            let target = SupervisedProcessTarget {
                session_id: take_required(&mut args, "--session")?,
                process_id: take_required(&mut args, "--process")?,
                state: take_required(&mut args, "--state")?,
                command_hash: take_required(&mut args, "--command-hash")?,
            };
            CustosActionTarget::Process(target)
        }
        RootAction::Ctn04 => {
            let target = WorktreeQuarantineTarget {
                session_id: take_required(&mut args, "--session")?,
                branch: take_required(&mut args, "--branch")?,
            };
            CustosActionTarget::Worktree(target)
        }
        RootAction::Ctn05 => {
            let target = MergeEntryQuarantineTarget {
                session_id: take_required(&mut args, "--session")?,
                entry_id: take_required(&mut args, "--entry")?,
            };
            CustosActionTarget::MergeEntry(target)
        }
        RootAction::Ctn06 => {
            let target = ProjectDispatchTarget {
                project_id: take_required(&mut args, "--project")?,
            };
            CustosActionTarget::ProjectDispatch(target)
        }
        RootAction::Rec04 => {
            if !take_switch(&mut args, "--daemon") {
                return Err("REC-04 requires --daemon".to_string());
            }
            CustosActionTarget::Daemon(DaemonTarget {})
        }
        RootAction::Rec01 => {
            if !take_switch(&mut args, "--daemon") {
                return Err(format!("{action} requires --daemon"));
            }
            let owner_uid = take_required(&mut args, "--daemon-uid")?
                .parse::<u32>()
                .map_err(|_| "--daemon-uid must be u32".to_string())?;
            reject_leftovers(&args)?;
            let target = CustosActionTarget::Daemon(DaemonTarget {});
            let target_json =
                String::from_utf8(target.canonical_json().map_err(|error| error.to_string())?)
                    .map_err(|error| error.to_string())?;
            let hash = vp_custos_root::action::daemon_restart_target_hash(&target, owner_uid)
                .map_err(|error| error.to_string())?;
            println!("target: {target_json}");
            println!("target-hash: {hash}");
            return Ok(());
        }
        RootAction::Rec02 => {
            if !take_switch(&mut args, "--daemon") {
                return Err(format!("{action} requires --daemon"));
            }
            let data_dir = PathBuf::from(take_required(&mut args, "--data-dir")?);
            let vp_binary = PathBuf::from(take_required(&mut args, "--vp-binary")?);
            let plist = PathBuf::from(take_required(&mut args, "--plist")?);
            let backup_zip = take_optional(&mut args, "--backup-zip").map(PathBuf::from);
            let repository = take_optional(&mut args, "--repository").map(PathBuf::from);
            let snapshot = take_optional(&mut args, "--snapshot");
            let passphrase_file = take_optional(&mut args, "--passphrase-file").map(PathBuf::from);
            let keyring_dir = take_optional(&mut args, "--keyring-dir").map(PathBuf::from);
            let owner_uid = take_optional(&mut args, "--daemon-uid")
                .map(|value| {
                    value
                        .parse::<u32>()
                        .map_err(|_| "--daemon-uid must be u32".to_string())
                })
                .transpose()?
                .unwrap_or(0);
            reject_leftovers(&args)?;
            let target = CustosActionTarget::Daemon(DaemonTarget {});
            let request = vp_custos_root::action::RestoreRequest {
                data_dir,
                vp_binary,
                plist,
                backup_zip,
                repository,
                snapshot,
                passphrase_file,
                keyring_dir,
            };
            let target_json =
                String::from_utf8(target.canonical_json().map_err(|error| error.to_string())?)
                    .map_err(|error| error.to_string())?;
            let hash = vp_custos_root::action::restore_target_hash(&target, &request, owner_uid)
                .map_err(|error| error.to_string())?;
            println!("target: {target_json}");
            println!("target-hash: {hash}");
            return Ok(());
        }
        RootAction::Self04 => {
            let service = match take_required(&mut args, "--service")?.as_str() {
                "root-monitor" => CustosService::RootMonitor,
                "core" => CustosService::Core,
                "warden" => CustosService::Warden,
                "anchor" => CustosService::Anchor,
                "sentinel" => CustosService::Sentinel,
                other => {
                    return Err(format!(
                        "unknown --service {other:?}; use root-monitor, core, warden, anchor, or sentinel"
                    ));
                }
            };
            CustosActionTarget::Service(ServiceTarget { service })
        }
        RootAction::Rec03 => {
            let daemon_scope = take_switch(&mut args, "--daemon");
            let project = take_optional(&mut args, "--project");
            match (daemon_scope, project) {
                (true, None) => CustosActionTarget::Daemon(DaemonTarget {}),
                (false, Some(project_id)) => {
                    CustosActionTarget::ProjectDispatch(ProjectDispatchTarget { project_id })
                }
                _ => {
                    return Err("REC-03 requires exactly one of --daemon or --project".to_string());
                }
            }
        }
        RootAction::Ctn07 => {
            let target = GuiLeaseTarget {
                lease_id: take_required(&mut args, "--lease")?,
                generation: take_required(&mut args, "--generation")?
                    .parse::<u64>()
                    .map_err(|_| "--generation must be u64".to_string())?,
                surface: take_optional(&mut args, "--surface").unwrap_or_else(|| "gui".to_string()),
                session_id: take_required(&mut args, "--session")?,
                expires_at: take_required(&mut args, "--expires-at")?,
            };
            CustosActionTarget::GuiLease(target)
        }
    };
    reject_leftovers(&args)?;
    let value = target_helper(&action, &target).map_err(|error| error.to_string())?;
    println!(
        "target: {}",
        value
            .get("target")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
    );
    println!(
        "target-hash: {}",
        value
            .get("target_hash")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
    );
    Ok(())
}

fn audit_verify(mut args: Vec<String>) -> Result<(), String> {
    let layout = parse_root(&mut args)?;
    reject_leftovers(&args)?;
    let chain = verify_audit_chain(&layout, 0).map_err(|error| error.to_string())?;
    println!("audit-valid: true");
    println!("entries: {}", chain.entries);
    println!("head: {}", chain.head_hash);
    Ok(())
}

fn status(mut args: Vec<String>) -> Result<(), String> {
    let layout = parse_root(&mut args)?;
    reject_leftovers(&args)?;
    let status = read_status(&layout, 0);
    println!(
        "{}",
        serde_json::to_string_pretty(&status).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn daemon(mut args: Vec<String>) -> Result<(), String> {
    let layout = parse_root(&mut args)?;
    reject_leftovers(&args)?;
    layout
        .validate(0, true)
        .map_err(|error| format!("layout validation failed: {error}"))?;
    if !layout.state_dir().is_dir() {
        return Err(format!(
            "state directory is missing: {}",
            layout.state_dir().display()
        ));
    }
    let path = layout.state_dir().join("executor-heartbeat.json");
    let stop = layout.state_dir().join("executor.stop");
    loop {
        let body = format!(
            "{{\"schema\":\"verlinpark.custos_executor_heartbeat/v1\",\"pid\":{},\"unix\":{},\"state\":\"idle\"}}\n",
            std::process::id(),
            unix_now()
        );
        write_private(&path, body.as_bytes())?;
        if fs::symlink_metadata(&stop).is_ok() {
            break;
        }
        thread::sleep(Duration::from_secs(5));
    }
    Ok(())
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| format!("open {}: {error}", path.display()))?;
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|error| format!("chmod {}: {error}", path.display()))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("write {}: {error}", path.display()))
}

fn parse_root(args: &mut Vec<String>) -> Result<RootLayout, String> {
    let root = take_optional(args, "--root").unwrap_or_else(|| ADVANCED_ROOT.to_string());
    RootLayout::new(root).map_err(|error| error.to_string())
}

fn take_required(args: &mut Vec<String>, flag: &str) -> Result<String, String> {
    take_optional(args, flag).ok_or_else(|| format!("missing required {flag}"))
}

fn take_optional(args: &mut Vec<String>, flag: &str) -> Option<String> {
    let index = args.iter().position(|arg| arg == flag)?;
    if index + 1 >= args.len() {
        return None;
    }
    let value = args.remove(index + 1);
    args.remove(index);
    Some(value)
}

fn take_switch(args: &mut Vec<String>, flag: &str) -> bool {
    if let Some(index) = args.iter().position(|arg| arg == flag) {
        args.remove(index);
        true
    } else {
        false
    }
}

fn reject_leftovers(args: &[String]) -> Result<(), String> {
    if let Some(arg) = args.first() {
        Err(format!("unknown argument {arg:?}"))
    } else {
        Ok(())
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn print_help() {
    println!(
        "custos-executor — CUSTOS Advanced root executor\n\
         \n\
         Commands:\n\
           verify --intent HEX [--intent-file FILE] [--execute --yes] [--root DIR]\n\
           verify --intent HEX --target TARGET_JSON [--root DIR]\n\
           apply --intent HEX --target TARGET_JSON --data-dir DIR --yes [--root DIR]\n\
           target [--action RPR-01] --lease LEASE_KEY --session ID --daemon OWNER_INSTANCE --generation N\n\
           target --action RPR-02 --session ID --plan-seq N --task TASK_ID [--status running|claimed] [--attempts N] [--started-at RFC3339]\n\
           target --action RPR-03 --session ID --run RUN_ID [--status interrupted] --attempt N\n\
           target --action RPR-04 --session ID [--expected-status STATUS]\n\
           target --action RPR-05 --session ID --plan-seq N --task TASK_ID [--status interrupted|failed] --attempts N\n\
           target --action RPR-06 --session ID [--expected-status STATUS]\n\
           target --action RPR-07 --session ID --process ID --state STATE --command-hash SHA256\n\
           target --action <CTN-01|CTN-02> --session ID [--expected-status STATUS]\n\
           target --action CTN-03 --session ID --process ID --state STATE --command-hash SHA256\n\
           target --action CTN-04 --session ID --branch BRANCH\n\
           target --action CTN-05 --session ID --entry ENTRY_ID\n\
           target --action CTN-06 --project PROJECT_ID\n\
           target --action CTN-07 --lease LEASE_ID --generation N --session ID --expires-at RFC3339 [--surface gui]\n\
           target --action REC-03 (--project PROJECT_ID | --daemon)\n\
           target --action REC-04 --daemon\n\
           target --action SELF-04 --service <root-monitor|core|warden|anchor|sentinel>\n\
           audit-verify [--root DIR]\n\
           status [--root DIR]\n\
           daemon [--root DIR]\n\
         \n\
         SELFTEST-01 keeps the original --execute path. RPR-01, RPR-02,\n\
         RPR-03, RPR-04, RPR-05, RPR-06, RPR-07, CTN-01, and CTN-02 require\n\
         the root executor to verify the 2-of-3 intent, publish public keys,\n\
         sign an install-key attestation, and call only custos.action.apply.\n\
         RPR-02 releases exactly one stale plan-task claim. RPR-03 reattaches\n\
         one interrupted top-level run under auto_resume. RPR-04 replays/\n\
         repairs only covered projections of a quiescent session. RPR-05\n\
         requeues one interrupted/transient plan task under the retry cap.\n\
         RPR-06 removes one stale daemon-owned session scratch. RPR-07\n\
         restarts one supervised process only when restart_on_boot is enabled.\n\
         CTN-01/CTN-02 are cooperative session pause/preempt requests. CTN-03\n\
         stops one verified supervised process group. CTN-04/CTN-05 quarantine\n\
         one worktree/branch or merge entry from integration. CTN-06 freezes\n\
         new project dispatch/admission. REC-03 enters project/daemon safe mode\n\
         (no dispatch, no merge, read-only tools). REC-04 requests cooperative\n\
         stop-all-sessions. SELF-04 restarts one fixed CUSTOS peer service\n\
         through launchctl and never targets the root executor itself.\n\
         preemption of all locally live sessions. CTN-07 releases only an\n\
         expired GUI lease."
    );
}
