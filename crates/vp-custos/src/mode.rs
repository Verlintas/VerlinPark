//! CUSTOS product tier detection.
//!
//! Observer is the default. Advanced is recognized only from a root-owned
//! public marker under `/Library/Application Support/VerlinParkCustos/`.
//! The bounded reader and metadata checks live in `vp-protocol::custos` so the
//! daemon, CLI, and this binary agree on exactly one rule. This module is
//! read-only and does not verify the marker signature itself; the root
//! installation owns that stronger check.

use std::path::Path;

pub use vp_protocol::custos::{
    ADVANCED_MARKER_RELATIVE, ADVANCED_STATE_ROOT, CustosAdvancedMarker, CustosTier,
    MAX_ADVANCED_MARKER_BYTES, advanced_marker_path, detect_tier_at, read_advanced_marker,
};

/// Detect the active tier from the default root-owned marker path.
pub fn detect_tier() -> CustosTier {
    detect_tier_at(&advanced_marker_path(), true)
}

/// Read and validate the bounded marker. A missing, oversized, non-root-owned,
/// group/other-writable, symlink, or malformed marker is treated as absent.
pub fn read_marker(path: &Path, require_root_owner: bool) -> Option<CustosAdvancedMarker> {
    read_advanced_marker(path, require_root_owner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use vp_protocol::custos::ADVANCED_MARKER_SCHEMA;

    fn marker() -> CustosAdvancedMarker {
        CustosAdvancedMarker {
            schema: ADVANCED_MARKER_SCHEMA.into(),
            install_id: "install-1".into(),
            build_hash: "build-1".into(),
            charter_hash: "charter-1".into(),
            root_key_id: "key-1".into(),
            created_at: "2026-11-29T00:00:00Z".into(),
            tier: Some("advanced".into()),
            epoch: Some(1),
            installed_at_unix: Some(1_764_460_800),
            signature: Some("sig".into()),
        }
    }

    fn write_marker(path: &Path, value: &CustosAdvancedMarker) {
        let mut file = std::fs::File::create(path).unwrap();
        file.write_all(&serde_json::to_vec(value).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
    }

    fn temp_path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("vp-custos-mode-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn missing_marker_is_observer() {
        let dir = temp_path();
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            detect_tier_at(&dir.join("missing.json"), false),
            CustosTier::Observer
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn compatible_marker_is_advanced_in_an_injected_root() {
        let dir = temp_path();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("advanced.json");
        write_marker(&path, &marker());
        assert_eq!(detect_tier_at(&path, false), CustosTier::Advanced);
        assert!(read_marker(&path, false).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn incompatible_or_writable_marker_is_observer() {
        let dir = temp_path();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("advanced.json");
        let mut broken = marker();
        broken.charter_hash.clear();
        write_marker(&path, &broken);
        assert_eq!(detect_tier_at(&path, false), CustosTier::Observer);

        write_marker(&path, &marker());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
            assert_eq!(detect_tier_at(&path, false), CustosTier::Observer);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
