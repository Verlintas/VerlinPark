# ADR-0306: Release Quality Gates and Workspace Quality Governance

- **Status:** Accepted
- **Date:** 2026-12-17
- **Context:** 2026-12-16 full code quality/shortcuts audit (QC-2, QC-3,
  QC-4, QC-5, QC-7, QC-8, QC-9, QC-10, QC-11, QC-13) and the macOS client
  build-hardening notes in `docs/audits/2026-12-16-full-code-audit/`.

## Context

The audit found that a `v*` tag could trigger `.github/workflows/release.yml`
and publish a DMG without running Rust/Swift tests, lint, backup drills, or
DMG verification. CI linted only the app and app-test directories, missing the
shipped helper targets, and the Rust/macOS toolchain and actions were floating.
Module-governance tests covered only selected `vp-core`/`vp-store` directories,
so ungoverned monoliths such as `vp-protocol/src/types.rs` could grow silently.
The browser helper had no automated tests, `Package.resolved` was untracked
because it lives under the ignored generated `.xcodeproj`, and the Xcode
project disabled hardened runtime. README "Known gaps" contradicted detailed
feature bullets and the tool error-code/recipe counts had drifted.

## Decision

### Release and CI gates (QC-3)

- `.github/workflows/release.yml` has a required `quality-gate` job that runs
  `./scripts/release-preflight.sh full` (version alignment, clean tree, script
  binary references, `cargo fmt --check`, `cargo clippy --workspace
  --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`,
  SwiftFormat lint over every shipped source directory, `xcodebuild test`,
  backup/restore drill, scale/fault/prompt-audit harness, and locked release
  binaries). The `dmg` job declares `needs: quality-gate` and cannot start if
  any gate fails.
- The `dmg` job runs `scripts/verify-dmg.sh` after `just package` and before
  the Homebrew cask and GitHub release upload steps. `verify-dmg.sh` now also
  requires the packaged `VerlinParkBrowserHelper` and
  `VerlinParkComputerHelper` executables, and `package-release.sh` signs those
  helpers alongside the Rust binaries when present (Developer ID with runtime
  options, or ad-hoc).
- `.github/workflows/ci.yml` runs the same locked Rust checks plus the
  backup/restore drill and scale/fault/prompt-audit harness; the macOS job
  runs the shared SwiftFormat wrapper and verifies `Package.resolved` is
  tracked, then runs `xcodebuild test` (English/US locale). CI macOS timeout
  is raised to 45 minutes for the added test target/drill.
- `scripts/swiftformat.sh [lint|format]` is the single source of truth for the
  SwiftFormat directory list (app, app tests, browser helper, browser-helper
  tests, computer helper, computer-helper core/tests). `justfile`, CI, and
  release preflight all call it so helper lint paths cannot drift.
- The Rust compiler is pinned to `1.100.1` (matching the local release
  toolchain) in both workflows via the `dtolnay/rust-toolchain` `toolchain`
  input. Actions remain version-tag refs (`actions/checkout@v4`,
  `Swatinem/rust-cache@v2`, `dtolnay/rust-toolchain@stable`); full commit-SHA
  pinning is a follow-up because offline SHA verification was not available.
  `package-release.sh` release builds use `--locked`.

### Package and lockfile hygiene (QC-13)

- `.gitignore` keeps ignoring generated `apps/macos/*.xcodeproj/*` entries
  except the shared SwiftPM lockfile at
  `apps/macos/VerlinPark.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved`,
  which is now tracked. `xcodegen generate` preserves the lockfile (verified),
  `just clean` preserves it while removing the rest of the generated project,
  and CI/release preflight fail if the lockfile is missing or untracked.

### Workspace source-size governance (QC-2)

- New `crates/vp-core/tests/workspace_module_governance.rs` scans every
  `crates/*/src/**/*.rs` file (excluding test-only `tests.rs` files). Ordinary
  source files must be at or below 3,000 lines.
- Existing files above the threshold are listed in a sorted, duplicate-free
  burn-down allowlist with an adoption ceiling. Stable entries record the exact
  measured line count; files under concurrent audit remediation carry a small
  ceiling above the measured count so in-flight fixes can land. A grandfathered
  file that grows past its ceiling fails until it is split; an allowlist entry
  that disappears or falls to/below the threshold fails so the list is burned
  down rather than retained forever. The test prints the scanned/allowlisted
  inventory when run with `--nocapture`.
- Grandfathered files (line cap):
  - `crates/vp-cli/src/cli.rs` (4838)
  - `crates/vp-core/src/agent.rs` (5000)
  - `crates/vp-core/src/computer.rs` (5600)
  - `crates/vp-core/src/contract.rs` (3193)
  - `crates/vp-core/src/custos_action.rs` (3415)
  - `crates/vp-core/src/diagnosis.rs` (4274)
  - `crates/vp-core/src/forge.rs` (3267)
  - `crates/vp-core/src/process_supervisor.rs` (5621)
  - `crates/vp-core/src/program.rs` (4411)
  - `crates/vp-core/src/prompt_cache.rs` (3368)
  - `crates/vp-core/src/run_journal.rs` (3564)
  - `crates/vp-core/src/team_template.rs` (3787)
  - `crates/vp-core/src/tool_bundle.rs` (4249)
  - `crates/vp-core/src/tooling/code.rs` (3904)
  - `crates/vp-core/src/tooling/lsp.rs` (5205)
  - `crates/vp-core/src/tooling/office.rs` (3906)
  - `crates/vp-core/src/tooling/project.rs` (3333)
  - `crates/vp-core/src/tools.rs` (4159)
  - `crates/vp-protocol/src/custos.rs` (3798)
  - `crates/vp-protocol/src/types.rs` (28822)
  - `crates/vp-store/src/store.rs` (7500)
  - `crates/vp-store/src/store/schema.rs` (3400)
- Swift monolith governance/splitting (`AppModel.swift`, `Models.swift`,
  `CoreClient.swift`) remains an explicit follow-up; this ADR only adds the
  Rust workspace gate.

### Browser helper tests and Swift build hardening (QC-4/QC-5)

- `apps/macos/VerlinParkBrowserHelper/BrowserHelperCore.swift` extracts the
  Foundation-only `HelperError`, `ConsoleRing`, `BrowserJSON` sanitizer,
  `BrowserURLPolicy` (localhost/file-worktree confinement), and
  `BrowserProtocol` request decoder from the WKWebView controller. The helper
  target and a new `VerlinParkBrowserHelperTests` unit-test target both
  compile this same file; the new tests cover protocol decode errors/defaults,
  URL/navigation policy (credentials, remote hosts, schemes, worktree escape,
  symlink escape, `.git`, directories/missing files), console ring bounds and
  clear/dropped counters, JSON finite/non-finite/string bounds, and error
  codes. `VerlinParkBrowserHelperTests` is part of the `VerlinPark` scheme's
  test targets and the shared SwiftFormat wrapper.
- `ENABLE_HARDENED_RUNTIME` is enabled in `apps/macos/project.yml`. On
  2026-12-17 `xcodegen generate` plus `xcodebuild ... CODE_SIGNING_ALLOWED=NO
  test` passed with hardened runtime enabled: 692 app tests, 8 new browser
  helper tests, and 138 computer helper tests (838 total, 0 failures).
  Developer ID/notarization remains deferred and `package-release.sh` still
  ad-hoc signs unless a signing identity is configured; the ad-hoc codesign
  path does not pass `--options runtime`, while the Developer ID path does for
  the helpers and app.
- `SWIFT_STRICT_CONCURRENCY` remains `minimal`; raising it (`targeted` or
  `complete`) was not attempted in this change because the audit predicts
  broad actor-isolation churn and the task scope did not include Swift app
  source refactors. This remains open with the UI-test target and AppModel
  split.

### Documentation drift (QC-11)

README was updated to remove contradictions: current error-code count 249 and
recipe count 26 (verified against `ToolErrorCode::ALL`/`RECIPES`), source
IVF ANN/rerank/query expansion, GitHub/GitLab/Gitea/Forgejo/Bitbucket Cloud
PR/MR flows, backup key revocation/rekey/portable anchor, supervised process
`restart_on_boot` with LaunchAgent caveat, deterministic Worker/Labour
scaling with Managers remaining plan-owned, implemented skill packs,
implemented S2–S8 identity phases, and the late 90%-of-window compaction
threshold (previously stale as 75%).

## Consequences

- A release tag always waits for the full quality gate and DMG verification;
  the workflow takes longer and duplicates the release build between preflight
  and packaging jobs.
- The browser helper gains real unit coverage, but WKWebView navigation/DOM
  behavior still requires live/ignored GUI validation.
- The governance test makes existing monolith debt visible and prevents growth
  in both ordinary and grandfathered files; the allowlist must be updated when
  a large module is legitimately split or when concurrent work changes a
  grandfathered file's size.
- Remaining audit items are explicitly not closed here: QC-1 silent persistence
  failures, QC-4 AppModel split/strict concurrency/UI tests, QC-5 live-provider
  and full CUSTOS VM-drill coverage, QC-6 error suppression burn-down, QC-7
  shared security primitives, QC-8 dead code/LSP cleanup, QC-9 weak/timing
  tests, QC-10 parameter-bloat suppressions, QC-12 `SAFETY:` comments, and
  QC-13 full action SHA pinning/tokio feature narrowing.
