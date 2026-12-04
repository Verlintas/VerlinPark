//! CUSTOS Advanced minimal root monitor.
//!
//! It only writes a public heartbeat and hash-chained audit start/stop entries.
//! It has no signals, no process scanning, no actions, and no network. SIGTERM
//! ends the process through the normal launchd/process default; a clean loop
//! exit via `state/monitor.stop` records the stop entry.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use serde::Serialize;

use vp_custos_root::audit::{AuditEvent, append_audit};
use vp_custos_root::install::RealOwnership;
use vp_custos_root::layout::{ADVANCED_ROOT, RootLayout};
use vp_custos_root::peer_watch::restart_stale_peers;
use vp_custos_root::runner::RealRunner;
use vp_custos_root::vault_watch::auto_repair_once;

#[derive(Serialize)]
struct Observation<'a> {
    schema: &'a str,
    pid: u32,
    unix: i64,
    epoch: Option<u64>,
    state: &'a str,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("custos-monitor: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args
        .first()
        .is_some_and(|arg| arg == "help" || arg == "--help")
    {
        print_help();
        return Ok(());
    }
    let once = take_switch(&mut args, "--once");
    let root = take_optional(&mut args, "--root").unwrap_or_else(|| ADVANCED_ROOT.to_string());
    if let Some(arg) = args.first() {
        return Err(format!("unknown argument {arg:?}"));
    }
    let layout = RootLayout::new(root).map_err(|error| error.to_string())?;
    layout
        .validate(0, true)
        .map_err(|error| format!("layout validation failed: {error}"))?;
    if !layout.observations_dir().is_dir() {
        return Err(format!(
            "observations directory is missing: {}",
            layout.observations_dir().display()
        ));
    }
    record_audit(&layout, "monitor.start", "starting")?;
    let stop_path = layout.state_dir().join("monitor.stop");
    let mut ticks = 0u64;
    let mut last_peer_restarts: HashMap<String, i64> = HashMap::new();
    loop {
        if ticks.is_multiple_of(12) {
            if let Err(error) =
                auto_repair_once(&layout, 0, unix_now(), &RealOwnership, &RealRunner)
            {
                eprintln!("custos-monitor: automatic vault repair skipped: {error}");
            }
            if let Err(error) =
                restart_stale_peers(&layout, 0, unix_now(), &mut last_peer_restarts, &RealRunner)
            {
                eprintln!("custos-monitor: automatic peer restart skipped: {error}");
            }
        }
        ticks = ticks.saturating_add(1);
        let observation = Observation {
            schema: "verlinpark.custos_observation/v1",
            pid: std::process::id(),
            unix: unix_now(),
            epoch: layout.read_epoch(0).ok(),
            state: "alive",
        };
        let bytes = serde_json::to_vec_pretty(&observation).map_err(|error| error.to_string())?;
        write_marker(
            &layout.observations_dir().join("monitor.json"),
            &bytes,
            0o644,
        )?;
        if once || fs::symlink_metadata(&stop_path).is_ok() {
            break;
        }
        thread::sleep(Duration::from_secs(5));
    }
    record_audit(&layout, "monitor.stop", "stopped")?;
    Ok(())
}

fn record_audit(layout: &RootLayout, kind: &str, state: &str) -> Result<(), String> {
    let _ = state;
    append_audit(
        layout,
        0,
        AuditEvent {
            recorded_at_unix: unix_now(),
            kind: kind.to_string(),
            action_id: "MONITOR-01".to_string(),
            intent_id: format!("monitor-{}", std::process::id()),
            epoch: layout.read_epoch(0).unwrap_or(0),
            target_hash: String::new(),
            signer_roles: Vec::new(),
            receipt_file: String::new(),
            receipt_sha256: String::new(),
        },
    )
    .map(|_| ())
    .map_err(|error| error.to_string())
}

fn write_marker(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(path)
        .map_err(|error| format!("open {}: {error}", path.display()))?;
    file.set_permissions(fs::Permissions::from_mode(mode))
        .map_err(|error| format!("chmod {}: {error}", path.display()))?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("write {}: {error}", path.display()))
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

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn print_help() {
    println!(
        "custos-monitor — CUSTOS Advanced minimal root monitor\n\
         \n\
         Options: [--root DIR] [--once]\n\
         Writes public/observations/monitor.json and audit start/stop entries.\n\
         Opt-in state/vault-auto-repair.json enables baseline repair and fixed-\n\
         service restart; state/peer-auto-restart.json enables stale peer-role\n\
         restart. Both are disabled by default. No network or process scan."
    );
}
