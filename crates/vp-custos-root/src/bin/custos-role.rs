//! CUSTOS Advanced role signer and liveness daemon.
//!
//! No network, no model, no actions. `sign` only signs a SELFTEST-01-shaped
//! intent with the role's 0400 seed; `daemon` only writes a heartbeat.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::Serialize;

use vp_custos_root::canonical::{hex_encode, is_lower_hex};
use vp_custos_root::executor::RootAction;
use vp_custos_root::installer::{InstallLocations, ROLE_STATE_ROOT};
use vp_custos_root::intent::{Ed25519Signer, IntentPayload, Role, SignedIntent};
use vp_custos_root::layout::ADVANCED_ROOT;
use vp_custos_root::marker::generate_seed;
use vp_custos_root::runtime::{load_own_role_seed, role_key_path, write_private_json};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("custos-role: {error}");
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
        "keygen" => keygen(args),
        "sign" => sign(args),
        "combine" => combine(args),
        "pubkey" => pubkey(args),
        "daemon" => daemon(args),
        "help" | "--help" | "-h" => {
            print_help();
            Ok(())
        }
        other => Err(format!("unknown command {other:?}")),
    }
}

fn keygen(mut args: Vec<String>) -> Result<(), String> {
    let role = parse_role(&take_required(&mut args, "--role")?)?;
    let out = PathBuf::from(take_required(&mut args, "--out")?);
    reject_leftovers(&args)?;
    let seed = generate_seed().map_err(|error| error.to_string())?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(&out)
        .map_err(|error| format!("create {}: {error}", out.display()))?;
    file.set_permissions(fs::Permissions::from_mode(0o400))
        .map_err(|error| format!("chmod {}: {error}", out.display()))?;
    file.write_all(&seed)
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("write {}: {error}", out.display()))?;
    let signer = Ed25519Signer::from_seed(role, seed).map_err(|error| error.to_string())?;
    println!("role: {role}");
    println!("key-id: {}", signer.key_id());
    println!("public-key: {}", BASE64.encode(signer.public_key_bytes()));
    Ok(())
}

fn sign(mut args: Vec<String>) -> Result<(), String> {
    let role = parse_role(&take_required(&mut args, "--role")?)?;
    let action = take_required(&mut args, "--action")?;
    validate_action(&action)?;
    let intent_id = take_required(&mut args, "--intent")?;
    if !is_lower_hex(&intent_id, 32, 64) {
        return Err("--intent must be 32..=64 lowercase hex characters".to_string());
    }
    let epoch = take_required(&mut args, "--epoch")?
        .parse::<u64>()
        .map_err(|_| "--epoch must be u64".to_string())?;
    let target = take_required(&mut args, "--target")?;
    if !is_lower_hex(&target, 64, 64) {
        return Err("--target must be 64 lowercase hex characters".to_string());
    }
    let ttl = take_optional(&mut args, "--ttl-secs")
        .unwrap_or_else(|| "120".to_string())
        .parse::<i64>()
        .map_err(|_| "--ttl-secs must be i64".to_string())?;
    let issued = take_optional(&mut args, "--issued-at")
        .unwrap_or_else(|| unix_now().to_string())
        .parse::<i64>()
        .map_err(|_| "--issued-at must be i64".to_string())?;
    let nonce = match take_optional(&mut args, "--nonce") {
        Some(nonce) => {
            if !is_lower_hex(&nonce, 32, 64) {
                return Err("--nonce must be 32..=64 lowercase hex characters".to_string());
            }
            nonce
        }
        None => {
            let seed = generate_seed().map_err(|error| error.to_string())?;
            hex_encode(&seed)
        }
    };
    let out = PathBuf::from(take_required(&mut args, "--out")?);
    let key_path = match take_optional(&mut args, "--key") {
        Some(path) => PathBuf::from(path),
        None => {
            let locations = parse_locations(&mut args)?;
            role_key_path(&locations, role)
        }
    };
    reject_leftovers(&args)?;
    let seed = load_own_role_seed(role, &key_path).map_err(|error| error.to_string())?;
    let signer = Ed25519Signer::from_seed(role, seed).map_err(|error| error.to_string())?;
    let payload = IntentPayload {
        version: 1,
        intent_id,
        action_id: action,
        epoch,
        issued_at_unix: issued,
        expires_at_unix: issued.saturating_add(ttl),
        target_hash: target,
        nonce,
    };
    let signature = signer
        .sign_payload(&payload)
        .map_err(|error| error.to_string())?;
    let signed = SignedIntent::new(payload, vec![signature]);
    write_private_json(&out, &signed).map_err(|error| error.to_string())?;
    println!("signed: {}", out.display());
    println!("role: {role}");
    println!("intent: {}", signed.payload.intent_id);
    Ok(())
}

fn combine(mut args: Vec<String>) -> Result<(), String> {
    let out = PathBuf::from(take_required(&mut args, "--out")?);
    if args.iter().any(|arg| arg.starts_with("--")) {
        return Err(format!("unknown argument {:?}", args[0]));
    }
    if args.is_empty() {
        return Err("combine requires at least one intent file".to_string());
    }
    let mut combined: Option<SignedIntent> = None;
    for input in args {
        let bytes = fs::read(&input).map_err(|error| format!("read {input}: {error}"))?;
        let signed: SignedIntent =
            serde_json::from_slice(&bytes).map_err(|error| format!("parse {input}: {error}"))?;
        match &mut combined {
            Some(existing) => {
                if existing.payload != signed.payload {
                    return Err(format!("intent payload differs in {input}"));
                }
                existing.signatures.extend(signed.signatures);
            }
            None => combined = Some(signed),
        }
    }
    let combined = combined.expect("combined intent");
    write_private_json(&out, &combined).map_err(|error| error.to_string())?;
    println!("combined: {}", out.display());
    println!("signatures: {}", combined.signatures.len());
    Ok(())
}

fn pubkey(mut args: Vec<String>) -> Result<(), String> {
    let role = parse_role(&take_required(&mut args, "--role")?)?;
    let key_path = match take_optional(&mut args, "--key") {
        Some(path) => PathBuf::from(path),
        None => {
            let locations = parse_locations(&mut args)?;
            role_key_path(&locations, role)
        }
    };
    reject_leftovers(&args)?;
    let metadata = fs::metadata(&key_path)
        .map_err(|error| format!("inspect {}: {error}", key_path.display()))?;
    let seed = load_own_role_seed(role, &key_path).map_err(|error| error.to_string())?;
    let signer = Ed25519Signer::from_seed(role, seed).map_err(|error| error.to_string())?;
    println!("role: {role}");
    println!("key-id: {}", signer.key_id());
    println!("uid: {}", metadata.uid());
    println!("public-key: {}", BASE64.encode(signer.public_key_bytes()));
    Ok(())
}

#[derive(Serialize)]
struct Heartbeat<'a> {
    schema: &'a str,
    role: &'a str,
    pid: u32,
    unix: i64,
    state: &'a str,
}

fn daemon(mut args: Vec<String>) -> Result<(), String> {
    let role = parse_role(&take_required(&mut args, "--role")?)?;
    parse_root(&mut args)?;
    let locations = parse_locations(&mut args)?;
    reject_leftovers(&args)?;
    let path = locations
        .role_state_root
        .join(role.as_str())
        .join("heartbeat.json");
    let parent = path
        .parent()
        .ok_or_else(|| "heartbeat path has no parent".to_string())?;
    if !parent.is_dir() {
        return Err(format!(
            "role state directory is missing: {}",
            parent.display()
        ));
    }
    let stop = role_stop_path(parent);
    loop {
        let heartbeat = Heartbeat {
            schema: "verlinpark.custos_role_heartbeat/v1",
            role: role.as_str(),
            pid: std::process::id(),
            unix: unix_now(),
            state: "alive",
        };
        let bytes = serde_json::to_vec(&heartbeat).map_err(|error| error.to_string())?;
        write_private_file(&path, &bytes)?;
        if fs::symlink_metadata(&stop).is_ok() {
            break;
        }
        thread::sleep(Duration::from_secs(5));
    }
    Ok(())
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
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

fn parse_root(args: &mut Vec<String>) -> Result<vp_custos_root::layout::RootLayout, String> {
    let root = take_optional(args, "--root").unwrap_or_else(|| ADVANCED_ROOT.to_string());
    vp_custos_root::layout::RootLayout::new(root).map_err(|error| error.to_string())
}

fn parse_locations(args: &mut Vec<String>) -> Result<InstallLocations, String> {
    let role_state =
        take_optional(args, "--role-state-root").unwrap_or_else(|| ROLE_STATE_ROOT.to_string());
    let locations = InstallLocations::new("/Library/LaunchDaemons", role_state);
    locations.validate().map_err(|error| error.to_string())?;
    Ok(locations)
}

fn role_stop_path(role_dir: &Path) -> PathBuf {
    role_dir.join("stop")
}

fn validate_action(action: &str) -> Result<(), String> {
    match RootAction::from_id(action) {
        Some(
            RootAction::Selftest01
            | RootAction::Rpr01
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
            | RootAction::Self04,
        ) => Ok(()),
        _ => Err(
            "only SELFTEST-01, RPR-01–RPR-07, CTN-01–CTN-07, REC-01/REC-03/REC-04, or SELF-04 may be signed by this slice"
                .to_string(),
        ),
    }
}

fn parse_role(value: &str) -> Result<Role, String> {
    match value {
        "core" => Ok(Role::Core),
        "warden" => Ok(Role::Warden),
        "anchor" => Ok(Role::Anchor),
        "sentinel" => Ok(Role::Sentinel),
        other => Err(format!("unknown role {other:?}")),
    }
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
        "custos-role — CUSTOS Advanced role tool\n\
         \n\
         Commands:\n\
           keygen --role <core|warden|anchor|sentinel> --out <seed>\n\
           sign --role R --action <SELFTEST-01|RPR-01..RPR-07|CTN-01..CTN-07|REC-03|REC-04|SELF-04> --intent HEX --epoch N --target HEX \\\n\
                --ttl-secs N --out FILE [--key SEED] [--role-state-root DIR]\n\
           combine --out FILE INPUT...\n\
           pubkey --role R [--key SEED] [--role-state-root DIR]\n\
           daemon --role R [--root DIR] [--role-state-root DIR]\n\
         \n\
         RPR-01–RPR-07, CTN-01–CTN-07, REC-01/REC-03/REC-04, and SELF-04 targets are produced by\n\
         `custos-executor target`. No network, no actions, no model. SIGTERM ends the daemon via\n\
         the normal launchd/process default; a clean stop file also exits the\n\
         heartbeat loop."
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_catalog_actions_are_accepted() {
        assert!(validate_action("SELFTEST-01").is_ok());
        assert!(validate_action("RPR-01").is_ok());
        assert!(validate_action("RPR-02").is_ok());
        assert!(validate_action("RPR-03").is_ok());
        assert!(validate_action("RPR-04").is_ok());
        assert!(validate_action("RPR-05").is_ok());
        assert!(validate_action("RPR-06").is_ok());
        assert!(validate_action("RPR-07").is_ok());
        assert!(validate_action("CTN-01").is_ok());
        assert!(validate_action("CTN-02").is_ok());
        assert!(validate_action("CTN-03").is_ok());
        assert!(validate_action("CTN-04").is_ok());
        assert!(validate_action("CTN-05").is_ok());
        assert!(validate_action("CTN-06").is_ok());
        assert!(validate_action("CTN-07").is_ok());
        assert!(validate_action("REC-01").is_ok());
        assert!(validate_action("REC-02").is_ok());
        assert!(validate_action("REC-03").is_ok());
        assert!(validate_action("REC-04").is_ok());
        assert!(validate_action("SELF-04").is_ok());
        assert!(validate_action("SELFTEST-02").is_err());
        assert!(validate_action("REBOOT").is_err());
        assert_eq!(parse_role("core").expect("core"), Role::Core);
        assert_eq!(parse_role("sentinel").expect("sentinel"), Role::Sentinel);
        assert!(parse_role("root").is_err());
    }

    #[test]
    fn role_stop_file_is_inside_the_role_directory() {
        let path = role_stop_path(Path::new("/var/db/verlinpark-custos/core"));
        assert_eq!(path, Path::new("/var/db/verlinpark-custos/core/stop"));
        assert!(!path.starts_with("/Library/Application Support/VerlinParkCustos/state"));
    }
}
