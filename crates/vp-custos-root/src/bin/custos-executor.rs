//! CUSTOS Advanced root executor.
//!
//! `verify` is read-only. `verify --execute --yes` runs only the closed
//! SELFTEST-01 action, writes the receipt and audit entry, and then writes the
//! signed public marker. `daemon` is a minimal root liveness loop and performs
//! no actions.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use vp_custos_root::audit::verify_audit_chain;
use vp_custos_root::executor::{ExecutorConfig, MarkerContext, RootExecutor, SELFTEST_01};
use vp_custos_root::installer::read_install_record;
use vp_custos_root::layout::{ADVANCED_ROOT, RootLayout};
use vp_custos_root::runtime::{load_intent, load_intent_file, load_trust_store};
use vp_custos_root::status::read_status;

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
    reject_leftovers(&args)?;
    if execute && !yes {
        return Err("--execute requires --yes".to_string());
    }
    let record = read_install_record(&layout, 0).map_err(|error| error.to_string())?;
    let trust = load_trust_store(&layout, 0).map_err(|error| error.to_string())?;
    let signed = match intent_file {
        Some(path) => load_intent_file(&path, 0),
        None => load_intent(&layout, 0, &intent_id),
    }
    .map_err(|error| error.to_string())?;
    if signed.payload.action_id != SELFTEST_01 {
        return Err(format!(
            "executor only accepts {SELFTEST_01}, not {:?}",
            signed.payload.action_id
        ));
    }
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
           audit-verify [--root DIR]\n\
           status [--root DIR]\n\
           daemon [--root DIR]\n\
         \n\
         Only SELFTEST-01 is accepted. --execute requires --yes and writes the\n\
         receipt, audit entry, and signed public marker. The daemon performs no actions."
    );
}
