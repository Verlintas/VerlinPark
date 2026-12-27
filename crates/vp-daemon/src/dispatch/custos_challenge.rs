//! Daemon-owned challenge signing key lifecycle.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair as _};

pub const PRIVATE_KEY_FILE: &str = "daemon-challenge.seed";
pub const PUBLIC_KEY_FILE: &str = "daemon-challenge.pub";

pub fn key_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("custos")
}
pub fn private_key_path(data_dir: &Path) -> PathBuf {
    key_dir(data_dir).join(PRIVATE_KEY_FILE)
}
pub fn public_key_path(data_dir: &Path) -> PathBuf {
    key_dir(data_dir).join(PUBLIC_KEY_FILE)
}

pub fn ensure_daemon_challenge_key(data_dir: &Path) -> Result<[u8; 32]> {
    let dir = key_dir(data_dir);
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let private_path = private_key_path(data_dir);
    let seed = if private_path.exists() {
        validate_private_file(&private_path)?
    } else {
        let mut seed = [0u8; 32];
        SystemRandom::new()
            .fill(&mut seed)
            .map_err(|_| anyhow!("secure randomness unavailable"))?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&private_path)?;
        file.write_all(&seed)?;
        file.sync_all()?;
        seed
    };
    fs::set_permissions(&private_path, fs::Permissions::from_mode(0o600))?;
    let pair = Ed25519KeyPair::from_seed_unchecked(&seed)
        .map_err(|_| anyhow!("invalid daemon challenge seed"))?;
    let public_path = public_key_path(data_dir);
    if public_path.exists() {
        if fs::read(&public_path)? != pair.public_key().as_ref() {
            return Err(anyhow!(
                "daemon challenge public key does not match private key"
            ));
        }
    } else {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o444)
            .open(&public_path)?;
        file.write_all(pair.public_key().as_ref())?;
        file.sync_all()?;
    }
    fs::set_permissions(&public_path, fs::Permissions::from_mode(0o444))?;
    let mut public = [0u8; 32];
    public.copy_from_slice(pair.public_key().as_ref());
    Ok(public)
}

fn validate_private_file(path: &Path) -> Result<[u8; 32]> {
    let link = fs::symlink_metadata(path)?;
    let metadata = fs::metadata(path)?;
    if !link.file_type().is_file()
        || link.file_type().is_symlink()
        || metadata.len() != 32
        || metadata.permissions().mode() & 0o077 != 0
    {
        return Err(anyhow!("invalid daemon challenge private key file"));
    }
    fs::read(path)?
        .try_into()
        .map_err(|_| anyhow!("invalid daemon challenge private key length"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn generates_loads_and_rejects_mismatched_public_key() {
        let temp = TempDir::new().unwrap();
        let first = ensure_daemon_challenge_key(temp.path()).unwrap();
        assert_eq!(first, ensure_daemon_challenge_key(temp.path()).unwrap());
        assert_eq!(
            fs::metadata(private_key_path(temp.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(fs::read(public_key_path(temp.path())).unwrap(), first);
        fs::set_permissions(
            public_key_path(temp.path()),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        fs::write(public_key_path(temp.path()), [9u8; 32]).unwrap();
        assert!(ensure_daemon_challenge_key(temp.path()).is_err());
    }
}
