//! CUSTOS Advanced installer CLI.
//!
//! `plan` is read-only. `install` requires exactly `--dry-run` or `--yes`; every
//! privileged command goes through `RealRunner` and every ownership change
//! through `RealOwnership`. `verify` and `uninstall` are explicit.

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use vp_custos_root::install::{
    InstallOptions, RealOwnership, RotateRoleOptions, UninstallOptions, VaultRepairOptions,
    install, repair_installation, restart_repaired_services, rotate_role_key, uninstall, unix_now,
    verify_installation,
};
use vp_custos_root::installer::{
    InstallFlags, InstallLocations, InstallerPlan, LAUNCH_DAEMONS_DIR, ROLE_STATE_ROOT,
    read_install_record,
};
use vp_custos_root::intent::Role;
use vp_custos_root::key_history;
use vp_custos_root::key_rotation::{RotateInstallKeyOptions, rotate_install_key};
use vp_custos_root::layout::RootLayout;
use vp_custos_root::marker::read_seed;
use vp_custos_root::peer_watch::{
    DEFAULT_COOLDOWN_SECS, DEFAULT_STALE_SECS, PeerAutoRestartConfig,
    write_config as write_peer_config,
};
use vp_custos_root::runner::RealRunner;
use vp_custos_root::vault_watch::{VaultAutoRepairConfig, write_config};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("custos-install: {error}");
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
        "plan" => plan_command(args),
        "install" => install_command(args),
        "verify" => verify_command(args),
        "vault-repair" => vault_repair_command(args),
        "vault-auto-repair" => vault_auto_repair_command(args),
        "peer-auto-restart" => peer_auto_restart_command(args),
        "rotate-role" => rotate_role_command(args),
        "rotate-install-key" => rotate_install_key_command(args),
        "key-history" => key_history_command(args),
        "revoke-role-key" => revoke_role_key_command(args),
        "revoke-install-key" => revoke_install_key_command(args),
        "enroll-daemon-key" => enroll_daemon_key_command(args),
        "uninstall" => uninstall_command(args),
        "help" | "--help" | "-h" => {
            print_help();
            Ok(())
        }
        other => Err(format!("unknown command {other:?}; use --help")),
    }
}

fn plan_command(mut args: Vec<String>) -> Result<(), String> {
    let json = take_switch(&mut args, "--json");
    let (layout, locations) = parse_common(&mut args)?;
    reject_leftovers(&args)?;
    let plan = InstallerPlan::advanced_with_locations(&layout, &locations)
        .map_err(|error| error.to_string())?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&plan).map_err(|error| error.to_string())?
        );
    } else {
        print!("{}", plan.render_dry_run());
    }
    Ok(())
}

fn install_command(mut args: Vec<String>) -> Result<(), String> {
    let dry_run = take_switch(&mut args, "--dry-run");
    let yes = take_switch(&mut args, "--yes");
    let upgrade = take_switch(&mut args, "--upgrade");
    let decision = InstallFlags { dry_run, yes }
        .resolve()
        .map_err(|error| error.to_string())?;
    let source_dir = take_value(&mut args, "--source-dir")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|path| path.parent().map(PathBuf::from))
        })
        .ok_or_else(|| {
            "--source-dir is required (cannot infer current binary directory)".to_string()
        })?;
    let (layout, locations) = parse_common(&mut args)?;
    reject_leftovers(&args)?;
    let options = InstallOptions {
        layout: layout.clone(),
        locations,
        source_dir,
        expected_uid: 0,
        upgrade,
        dry_run: decision == vp_custos_root::installer::InstallDecision::DryRun,
        now_unix: unix_now(),
    };
    let outcome =
        install(&options, &RealRunner, &RealOwnership).map_err(|error| error.to_string())?;
    if outcome.dry_run {
        print!("{}", outcome.plan.render_dry_run());
        return Ok(());
    }
    let record = outcome
        .record
        .as_ref()
        .ok_or_else(|| "install succeeded without an install record".to_string())?;
    println!("installed: true");
    println!("install-id: {}", record.install_id);
    println!("epoch: {}", record.epoch);
    println!("selftest-target: {}", record.selftest_target_hash);
    println!("install-record: {}", layout.install_record().display());
    println!("marker: not written (run SELFTEST-01 with custos-executor)");
    Ok(())
}

fn verify_command(mut args: Vec<String>) -> Result<(), String> {
    let (layout, locations) = parse_common(&mut args)?;
    reject_leftovers(&args)?;
    let mut options = UninstallOptions::production(layout);
    options.locations = locations;
    options.expected_uid = 0;
    let verification = verify_installation(&options).map_err(|error| error.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&verification).map_err(|error| error.to_string())?
    );
    if !verification.installed {
        return Err("verification failed; see issues".to_string());
    }
    Ok(())
}

fn vault_repair_command(mut args: Vec<String>) -> Result<(), String> {
    let yes = take_switch(&mut args, "--yes");
    let json = take_switch(&mut args, "--json");
    let restart_services = take_switch(&mut args, "--restart-services");
    if !yes {
        return Err("vault-repair requires --yes".to_string());
    }
    let (layout, locations) = parse_common(&mut args)?;
    reject_leftovers(&args)?;
    let options = VaultRepairOptions {
        layout,
        locations,
        expected_uid: 0,
    };
    let outcome =
        repair_installation(&options, &RealOwnership).map_err(|error| error.to_string())?;
    let restarted = if restart_services {
        restart_repaired_services(&options, &outcome.repaired, &RealRunner)
            .map_err(|error| error.to_string())?
    } else {
        Vec::new()
    };
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "repair": outcome,
                "restarted_services": restarted,
            }))
            .map_err(|error| error.to_string())?
        );
    } else {
        println!("entries: {}", outcome.entries);
        println!("repaired: {}", outcome.repaired.len());
        println!("unchanged: {}", outcome.unchanged);
        for path in &outcome.repaired {
            println!("repaired-path: {}", path.display());
        }
        if restart_services {
            for label in &restarted {
                println!("restarted-service: {label}");
            }
        } else {
            println!("services: not restarted automatically");
        }
    }
    Ok(())
}

fn vault_auto_repair_command(mut args: Vec<String>) -> Result<(), String> {
    let yes = take_switch(&mut args, "--yes");
    let json = take_switch(&mut args, "--json");
    let enable = take_switch(&mut args, "--enable");
    let disable = take_switch(&mut args, "--disable");
    let restart_services = take_switch(&mut args, "--restart-services");
    if !yes {
        return Err("vault-auto-repair requires --yes".to_string());
    }
    if enable == disable {
        return Err("choose exactly one of --enable or --disable".to_string());
    }
    let (layout, _locations) = parse_common(&mut args)?;
    reject_leftovers(&args)?;
    let config = VaultAutoRepairConfig::new(enable, restart_services, unix_now());
    write_config(&layout, &config, 0, &RealOwnership).map_err(|error| error.to_string())?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&config).map_err(|error| error.to_string())?
        );
    } else {
        println!("enabled: {}", config.enabled);
        println!("restart-services: {}", config.restart_services);
        println!("path: {}", layout.vault_auto_repair_config().display());
    }
    Ok(())
}

fn peer_auto_restart_command(mut args: Vec<String>) -> Result<(), String> {
    let yes = take_switch(&mut args, "--yes");
    let json = take_switch(&mut args, "--json");
    let enable = take_switch(&mut args, "--enable");
    let disable = take_switch(&mut args, "--disable");
    let stale_secs = take_value(&mut args, "--stale-secs")
        .map(|value| {
            value
                .parse::<u64>()
                .map_err(|_| "--stale-secs must be u64".to_string())
        })
        .transpose()?
        .unwrap_or(DEFAULT_STALE_SECS);
    let cooldown_secs = take_value(&mut args, "--cooldown-secs")
        .map(|value| {
            value
                .parse::<u64>()
                .map_err(|_| "--cooldown-secs must be u64".to_string())
        })
        .transpose()?
        .unwrap_or(DEFAULT_COOLDOWN_SECS);
    if !yes {
        return Err("peer-auto-restart requires --yes".to_string());
    }
    if enable == disable {
        return Err("choose exactly one of --enable or --disable".to_string());
    }
    let (layout, _locations) = parse_common(&mut args)?;
    reject_leftovers(&args)?;
    let config = PeerAutoRestartConfig::new(enable, stale_secs, cooldown_secs, unix_now());
    write_peer_config(&layout, &config, 0, &RealOwnership).map_err(|error| error.to_string())?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&config).map_err(|error| error.to_string())?
        );
    } else {
        println!("enabled: {}", config.enabled);
        println!("stale-secs: {}", config.stale_secs);
        println!("cooldown-secs: {}", config.cooldown_secs);
        println!("path: {}", layout.peer_auto_restart_config().display());
    }
    Ok(())
}

fn rotate_role_command(mut args: Vec<String>) -> Result<(), String> {
    let yes = take_switch(&mut args, "--yes");
    let json = take_switch(&mut args, "--json");
    if !yes {
        return Err("rotate-role requires --yes".to_string());
    }
    let role =
        take_value(&mut args, "--role").ok_or_else(|| "rotate-role requires --role".to_string())?;
    let role = parse_role(&role)?;
    let grace_secs = parse_grace(&mut args)?;
    let (layout, locations) = parse_common(&mut args)?;
    reject_leftovers(&args)?;
    let outcome = rotate_role_key(
        &RotateRoleOptions {
            layout,
            locations,
            expected_uid: 0,
            role,
            now_unix: unix_now(),
            grace_secs,
            role_uid_override: None,
        },
        &RealOwnership,
    )
    .map_err(|error| error.to_string())?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&outcome).map_err(|error| error.to_string())?
        );
    } else {
        println!("role: {}", outcome.role.as_str());
        println!("old-key-id: {}", outcome.old_key_id);
        println!("new-key-id: {}", outcome.new_key_id);
        println!("private: {}", outcome.private_path.display());
        println!("public: {}", outcome.public_path.display());
        println!(
            "services-restart-required: {}",
            outcome.services_restart_required
        );
    }
    Ok(())
}

fn rotate_install_key_command(mut args: Vec<String>) -> Result<(), String> {
    let yes = take_switch(&mut args, "--yes");
    let json = take_switch(&mut args, "--json");
    if !yes {
        return Err("rotate-install-key requires --yes".to_string());
    }
    let grace_secs = parse_grace(&mut args)?;
    let (layout, locations) = parse_common(&mut args)?;
    reject_leftovers(&args)?;
    let outcome = rotate_install_key(
        &RotateInstallKeyOptions {
            layout,
            locations,
            expected_uid: 0,
            now_unix: unix_now(),
            grace_secs,
        },
        &RealOwnership,
    )
    .map_err(|error| error.to_string())?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&outcome).map_err(|error| error.to_string())?
        );
    } else {
        println!("old-key-id: {}", outcome.old_key_id);
        println!("new-key-id: {}", outcome.new_key_id);
        println!("old-epoch: {}", outcome.old_epoch);
        println!("new-epoch: {}", outcome.new_epoch);
        println!("marker-invalidated: {}", outcome.marker_invalidated);
        println!("selftest-required: {}", outcome.selftest_required);
    }
    Ok(())
}

fn parse_grace(args: &mut Vec<String>) -> Result<u64, String> {
    let grace = take_value(args, "--grace-secs")
        .map(|value| {
            value
                .parse::<u64>()
                .map_err(|_| "--grace-secs must be u64".to_string())
        })
        .transpose()?
        .unwrap_or(0);
    if grace > vp_protocol::custos::MAX_KEY_GRACE_SECS {
        return Err(format!(
            "--grace-secs must not exceed {}",
            vp_protocol::custos::MAX_KEY_GRACE_SECS
        ));
    }
    Ok(grace)
}

fn key_history_command(mut args: Vec<String>) -> Result<(), String> {
    let json = take_switch(&mut args, "--json");
    let (layout, _locations) = parse_common(&mut args)?;
    reject_leftovers(&args)?;
    let history = key_history::load(&layout, 0)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "CUSTOS key history is not installed".to_string())?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&history).map_err(|error| error.to_string())?
        );
    } else {
        println!("generation: {}", history.generation);
        println!("key-id: {}", history.key_id);
        for record in &history.install_keys {
            println!(
                "install-key: {} {}",
                record.key_id,
                format!("{:?}", record.status).to_lowercase()
            );
        }
        for (role, records) in &history.role_keys {
            for record in records {
                println!(
                    "role-key: {role} {} {}",
                    record.key_id,
                    format!("{:?}", record.status).to_lowercase()
                );
            }
        }
    }
    Ok(())
}

fn revoke_role_key_command(mut args: Vec<String>) -> Result<(), String> {
    let yes = take_switch(&mut args, "--yes");
    let json = take_switch(&mut args, "--json");
    if !yes {
        return Err("revoke-role-key requires --yes".to_string());
    }
    let role = take_value(&mut args, "--role")
        .ok_or_else(|| "revoke-role-key requires --role".to_string())?;
    let role = parse_role(&role)?;
    let key_id = take_value(&mut args, "--key-id")
        .ok_or_else(|| "revoke-role-key requires --key-id".to_string())?;
    let (layout, _locations) = parse_common(&mut args)?;
    reject_leftovers(&args)?;
    let record = read_install_record(&layout, 0).map_err(|error| error.to_string())?;
    let seed = read_seed(&record.install_key_seed, 0, 0o400).map_err(|error| error.to_string())?;
    let history = key_history::revoke_role(
        &layout,
        &record,
        seed,
        role,
        &key_id,
        0,
        unix_now(),
        &RealOwnership,
    )
    .map_err(|error| error.to_string())?;
    key_history::bind_generation(&layout, history.generation, 0, &RealOwnership)
        .map_err(|error| error.to_string())?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&history).map_err(|error| error.to_string())?
        );
    } else {
        println!("revoked: {key_id}");
        println!("generation: {}", history.generation);
    }
    Ok(())
}

fn revoke_install_key_command(mut args: Vec<String>) -> Result<(), String> {
    let yes = take_switch(&mut args, "--yes");
    let json = take_switch(&mut args, "--json");
    if !yes {
        return Err("revoke-install-key requires --yes".to_string());
    }
    let key_id = take_value(&mut args, "--key-id")
        .ok_or_else(|| "revoke-install-key requires --key-id".to_string())?;
    let (layout, _locations) = parse_common(&mut args)?;
    reject_leftovers(&args)?;
    let record = read_install_record(&layout, 0).map_err(|error| error.to_string())?;
    let seed = read_seed(&record.install_key_seed, 0, 0o400).map_err(|error| error.to_string())?;
    let history = key_history::revoke_install(
        &layout,
        &record,
        seed,
        &key_id,
        0,
        unix_now(),
        &RealOwnership,
    )
    .map_err(|error| error.to_string())?;
    key_history::bind_generation(&layout, history.generation, 0, &RealOwnership)
        .map_err(|error| error.to_string())?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&history).map_err(|error| error.to_string())?
        );
    } else {
        println!("revoked: {key_id}");
        println!("generation: {}", history.generation);
    }
    Ok(())
}

fn enroll_daemon_key_command(mut args: Vec<String>) -> Result<(), String> {
    let json = take_switch(&mut args, "--json");
    let replace = take_switch(&mut args, "--replace");
    let yes = take_switch(&mut args, "--yes");
    if replace && !yes {
        return Err("replacing an enrolled daemon key requires --yes".to_string());
    }
    let source = take_value(&mut args, "--pubkey")
        .ok_or_else(|| "enroll-daemon-key requires --pubkey PATH".to_string())?;
    let (layout, _locations) = parse_common(&mut args)?;
    reject_leftovers(&args)?;
    let bytes = fs::read(&source).map_err(|error| format!("read daemon public key: {error}"))?;
    let public_key: [u8; 32] = bytes
        .try_into()
        .map_err(|_| "daemon public key must be exactly 32 raw bytes".to_string())?;
    let destination = layout.published_daemon_challenge_key();
    vp_custos_root::enroll_daemon_key(&destination, &public_key, replace)
        .map_err(|error| error.to_string())?;
    if json {
        println!(
            "{}",
            serde_json::json!({"enrolled": true, "path": destination, "bytes": 32})
        );
    } else {
        println!("enrolled daemon challenge key: {}", destination.display());
    }
    Ok(())
}

fn parse_role(text: &str) -> Result<Role, String> {
    Role::ALL
        .into_iter()
        .find(|role| role.as_str() == text)
        .ok_or_else(|| format!("unknown role {text:?}; use core, warden, anchor, or sentinel"))
}

fn uninstall_command(mut args: Vec<String>) -> Result<(), String> {
    let yes = take_switch(&mut args, "--yes");
    let purge = take_switch(&mut args, "--purge");
    let purge_users = take_switch(&mut args, "--purge-users");
    if !yes {
        return Err("uninstall requires --yes".to_string());
    }
    let (layout, locations) = parse_common(&mut args)?;
    reject_leftovers(&args)?;
    let mut options = UninstallOptions::production(layout);
    options.locations = locations;
    options.expected_uid = 0;
    options.purge = purge;
    options.purge_users = purge_users;
    options.now_unix = unix_now();
    let outcome =
        uninstall(&options, &RealRunner, &RealOwnership).map_err(|error| error.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&outcome.receipt).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn parse_common(args: &mut Vec<String>) -> Result<(RootLayout, InstallLocations), String> {
    let root = take_value(args, "--root")
        .unwrap_or_else(|| vp_custos_root::layout::ADVANCED_ROOT.to_string());
    let launch =
        take_value(args, "--launch-daemons").unwrap_or_else(|| LAUNCH_DAEMONS_DIR.to_string());
    let role_state =
        take_value(args, "--role-state-root").unwrap_or_else(|| ROLE_STATE_ROOT.to_string());
    let layout = RootLayout::new(root).map_err(|error| error.to_string())?;
    let locations = InstallLocations::new(launch, role_state);
    locations.validate().map_err(|error| error.to_string())?;
    Ok((layout, locations))
}

fn take_value(args: &mut Vec<String>, flag: &str) -> Option<String> {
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

fn print_help() {
    println!(
        "custos-install — CUSTOS Advanced installer\n\
         \n\
         Commands:\n\
           plan [--root PATH] [--launch-daemons PATH] [--role-state-root PATH] [--json]\n\
           install (--dry-run|--yes) [--upgrade] [--source-dir DIR] [paths...]\n\
           verify [paths...]\n\
           vault-repair --yes [--restart-services] [--json] [paths...]\n\
           vault-auto-repair (--enable|--disable) [--restart-services] --yes [--json] [paths...]\n\
           peer-auto-restart (--enable|--disable) [--stale-secs N] [--cooldown-secs N] --yes [--json] [paths...]\n\
           rotate-role --role <core|warden|anchor|sentinel> --yes [--grace-secs N] [--json] [paths...]\n\
           rotate-install-key --yes [--grace-secs N] [--json] [paths...]\n\
           key-history [--json] [paths...]\n\
           revoke-role-key --role R --key-id ID --yes [--json] [paths...]\n\
            revoke-install-key --key-id ID --yes [--json] [paths...]\n\
            enroll-daemon-key --pubkey PATH [--replace --yes] [--json] [paths...]\n\
           uninstall --yes [--purge] [--purge-users] [paths...]\n\
         \n\
         install refuses without exactly one of --dry-run or --yes. --dry-run runs\n\
         read-only preflight and writes nothing. No command touches ~/Library."
    );
}

#[cfg(test)]
mod tests {
    use super::parse_grace;

    #[test]
    fn grace_flag_is_bounded_and_optional() {
        let mut args = Vec::new();
        assert_eq!(parse_grace(&mut args).unwrap(), 0);
        let mut args = vec!["--grace-secs".to_string(), "3600".to_string()];
        assert_eq!(parse_grace(&mut args).unwrap(), 3600);
        assert!(args.is_empty());
        let mut args = vec![
            "--grace-secs".to_string(),
            vp_protocol::custos::MAX_KEY_GRACE_SECS.to_string(),
        ];
        assert_eq!(
            parse_grace(&mut args).unwrap(),
            vp_protocol::custos::MAX_KEY_GRACE_SECS
        );
        let mut args = vec!["--grace-secs".to_string(), "604801".to_string()];
        assert!(parse_grace(&mut args).is_err());
        let mut args = vec!["--grace-secs".to_string(), "soon".to_string()];
        assert!(parse_grace(&mut args).is_err());
    }
}
