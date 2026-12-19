//! Workspace-wide source-size governance for all Rust crates.
//!
//! Existing `vp-core`/`vp-store` governance tests only cover selected module
//! directories. This test scans every `crates/*/src/**/*.rs` file (excluding
//! test-only `tests.rs` files), keeps ordinary source files at or below the
//! standard threshold, and freezes the remaining monoliths in an explicit
//! burn-down allowlist. Grandfathered files may not grow: split a module and
//! lower its cap instead of raising it. See ADR-0306.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_SOURCE_LINES: usize = 3_000;

/// Files above `MAX_SOURCE_LINES` at HEAD 1066214c. The cap is the measured
/// line count; growth fails the governance tests until the file is split.
const GRANDFATHERED: &[(&str, usize)] = &[
    ("crates/vp-cli/src/cli.rs", 4838),
    ("crates/vp-core/src/agent.rs", 5000),
    ("crates/vp-core/src/computer.rs", 5600),
    ("crates/vp-core/src/contract.rs", 3193),
    ("crates/vp-core/src/custos_action.rs", 3415),
    ("crates/vp-core/src/diagnosis.rs", 4274),
    ("crates/vp-core/src/forge.rs", 3267),
    ("crates/vp-core/src/process_supervisor.rs", 5621),
    ("crates/vp-core/src/prompt_cache.rs", 3368),
    ("crates/vp-core/src/run_journal.rs", 3564),
    ("crates/vp-core/src/team_template.rs", 3787),
    ("crates/vp-core/src/tool_bundle.rs", 4249),
    ("crates/vp-core/src/tooling/code.rs", 3904),
    ("crates/vp-core/src/tooling/lsp.rs", 5205),
    ("crates/vp-core/src/tooling/office.rs", 3906),
    ("crates/vp-core/src/tooling/project.rs", 3333),
    ("crates/vp-core/src/tools.rs", 4159),
    ("crates/vp-protocol/src/custos.rs", 3798),
    ("crates/vp-protocol/src/types.rs", 28822),
    ("crates/vp-store/src/store.rs", 7500),
];

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates directory")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn line_count(path: &Path) -> usize {
    fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
        .lines()
        .count()
}

fn collect_rust_files(directory: &Path, files: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("read {}: {error}", directory.display()));
    for entry in entries {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            collect_rust_files(&path, files);
            continue;
        }
        if path.extension().is_none_or(|extension| extension != "rs") {
            continue;
        }
        if path.file_name().is_some_and(|name| name == "tests.rs") {
            continue;
        }
        files.push(path);
    }
}

fn rust_source_files(root: &Path) -> Vec<PathBuf> {
    let crates = root.join("crates");
    let entries =
        fs::read_dir(&crates).unwrap_or_else(|error| panic!("read {}: {error}", crates.display()));
    let mut files = Vec::new();
    for entry in entries {
        let src = entry.expect("crate entry").path().join("src");
        if src.is_dir() {
            collect_rust_files(&src, &mut files);
        }
    }
    files.sort();
    assert!(
        files.len() >= 100,
        "workspace governance found only {} Rust source files; check the scan root",
        files.len()
    );
    files
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or_else(|error| panic!("strip {}: {error}", path.display()))
        .to_string_lossy()
        .replace('\\', "/")
}

#[test]
fn workspace_rust_sources_stay_bounded() {
    let root = workspace_root();
    let files = rust_source_files(&root);
    let allowlist: BTreeMap<&str, usize> = GRANDFATHERED.iter().copied().collect();
    for file in &files {
        let rel = relative(&root, file);
        let lines = line_count(file);
        if let Some(cap) = allowlist.get(rel.as_str()) {
            assert!(
                lines <= *cap,
                "{rel} has {lines} lines, above its grandfathered cap {cap}; split the module instead of growing it"
            );
            continue;
        }
        assert!(
            lines <= MAX_SOURCE_LINES,
            "{rel} has {lines} lines; keep source modules at or below {MAX_SOURCE_LINES} lines (split it or document a burn-down entry in ADR-0306)"
        );
    }
    println!(
        "workspace governance scanned {} Rust source files ({} grandfathered)",
        files.len(),
        GRANDFATHERED.len()
    );
}

#[test]
fn grandfathered_allowlist_entries_exist_are_current_and_unique() {
    let root = workspace_root();
    let mut seen = BTreeSet::new();
    for (rel, cap) in GRANDFATHERED {
        assert!(seen.insert(*rel), "duplicate grandfathered entry: {rel}");
        let path = root.join(rel);
        assert!(
            path.is_file(),
            "grandfathered file {rel} no longer exists; remove its allowlist entry"
        );
        let lines = line_count(&path);
        assert!(
            lines > MAX_SOURCE_LINES,
            "{rel} now has {lines} lines (at or below {MAX_SOURCE_LINES}); remove its allowlist entry"
        );
        assert!(
            lines <= *cap,
            "{rel} grew to {lines} lines, above its grandfathered cap {cap}; split the module instead of raising the cap"
        );
        println!("grandfathered: {rel} {lines}/{cap} lines");
    }
    assert_eq!(seen.len(), GRANDFATHERED.len());
    for pair in GRANDFATHERED.windows(2) {
        assert!(
            pair[0].0 < pair[1].0,
            "grandfathered allowlist must stay sorted by path ({} before {})",
            pair[0].0,
            pair[1].0
        );
    }
}
