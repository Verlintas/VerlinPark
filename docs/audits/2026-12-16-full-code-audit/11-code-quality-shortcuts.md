# VerlinPark Full Code Quality & Shortcuts Audit

- **Report ID:** 11-code-quality-shortcuts
- **Date:** 2026-12-16
- **Repository:** `/Users/apple/orca/projects/VerlinPark`
- **Scope:** Read-only workspace-wide audit of Rust crates under `crates/` and Swift sources under `apps/macos/` (production sources, tests, build/CI configuration, dependencies, and operator documentation under `docs/`).
- **Constraints observed:** No source, test, configuration, or other file was modified during the audit; this report is the only artifact created.

---

## 1. Method

The audit combined broad automated scans with targeted manual reads of high-risk paths:

1. **Inventory scans**
   - `find`/`wc -l` for Rust (`.rs`) and Swift (`.swift`) file and line counts, excluding vendored `apps/macos/build/SourcePackages/` from source metrics.
   - `grep` for `unwrap()`, `expect(`, `panic!`, `todo!`, `unimplemented!`, `unreachable!`, `unsafe`, `TODO`/`FIXME`/`HACK`/`XXX`, `#[ignore]`, `#[allow(...)]`, `let _ =`, `.ok()`, `unwrap_or_default()`, fixed-duration `sleep`, and environment/configuration fallbacks.
   - Scripted Python scans that truncated each file at its first `#[cfg(test)]` marker and excluded `tests/`, `*_tests.rs`, `tests.rs`, and known test-only modules (e.g. `acp/transport_integration.rs`, `acp/transport_faults.rs`) to estimate production-only density. Counts are labeled as approximate/lower bounds where early `#[cfg(test)]` attributes (for example in `crates/vp-core/src/computer.rs`) can truncate the production slice.
2. **Targeted code reviews**
   - Approval dispatch, session/agent state transitions, merge queue/integrator, intake settlement, delegation audit emission, reservation settlement, GUI lease release, LSP lifecycle, schema migrations, store/bundle validation, backup import, process supervisor, and CUSTOS root installer/action paths.
   - Swift application model, protocol models, client, helper targets, and project/signing settings.
3. **Test and verification review**
   - Rust test attribute counts, assertion counts, ignored tests, weak/assertion-free tests, timing-based assertions, and test modules for oversized files.
   - Swift XCTest counts and assertion lines, test targets in `apps/macos/project.yml`, skipped/manual verification statements in `docs/V1_READINESS_LEDGER.md`.
4. **Process and dependency hygiene**
   - `.github/workflows/ci.yml`, `.github/workflows/release.yml`, `justfile`, `scripts/release-preflight.sh`, `scripts/package-release.sh`.
   - `Cargo.toml`, `crates/*/Cargo.toml`, `Cargo.lock` presence, `apps/macos/project.yml`, `.gitignore`, `git check-ignore`, `cargo tree -d`.
5. **Documentation consistency**
   - Cross-checked `README.md`, `AGENTS.md`, `docs/STATUS.md`, `docs/V1_READINESS_LEDGER.md`, `docs/AUDIT.md`, and crate-level module docs against the current tree and line counts.

No test suite or build was executed during this audit; findings are based on static inspection of the checked-out tree at the stated date.

---

## 2. Inventory & Quantitative Measurements

### 2.1 File and line counts

| Area | Files | Lines | Notes |
|---|---:|---:|---|
| Rust crates (all `.rs`) | 627 | 609,705 | Includes tests and inline test modules |
| Rust `crates/*/src` | ~577 | ~579,307 | Includes inline `#[cfg(test)]` modules |
| Rust integration tests (`crates/*/tests`) | 55 | 33,637 | Separate integration test files |
| Rust production slice (pre-first-`#[cfg(test)]`, non-test files) | — | ≥351,364 | Conservative lower bound; undercounts files with early `#[cfg(test)]` attributes |
| Swift app + tests + helpers (excluding `apps/macos/build`) | — | ~163,905 | App 133,525; app tests 23,545; helper modules ~6,835 |
| Swift all `.swift` under `apps/macos` including build checkouts | 462 | 204,407 | Includes vendored SwiftTerm/swift-argument-parser in ignored `build/` |
| Rust test attributes (`#[test]` / `#[tokio::test]`) | — | 5,200 | Across `src/` and `tests/` |
| Rust `assert*!` calls | — | 30,534 | Strong assertion density overall |
| Swift `func test...` functions | — | 676 | `apps/macos/VerlinParkTests` |
| Swift `XCTAssert*` lines | — | ~2,884 | Good unit-level assertion density |

### 2.2 Largest Rust files (total / production-before-test marker)

| Lines (total) | Production lines | File |
|---:|---:|---|
| 31,373 | test-only | `crates/vp-core/src/agent/tests.rs` |
| 28,822 | 19,538 | `crates/vp-protocol/src/types.rs` (1,115 `pub struct`/`pub enum` declarations) |
| 19,933 | test-only | `crates/vp-store/src/store/tests.rs` |
| 16,953 | test-only | `crates/vp-core/src/tests.rs` |
| 8,931 | test-only | `crates/vp-cli/src/tests.rs` |
| 6,820 | 6,817 | `crates/vp-store/src/store.rs` |
| 5,205 | ~1,700+ before test module | `crates/vp-core/src/tooling/lsp.rs` |
| 5,134 | ~2,515 before first test module | `crates/vp-core/src/process_supervisor.rs` |
| 5,007 | — (early `#[cfg(test)]` attrs make simple slicing inaccurate) | `crates/vp-core/src/computer.rs` |
| 4,838 | 4,838 | `crates/vp-cli/src/cli.rs` |
| 4,411 | 1,822 | `crates/vp-core/src/program.rs` |
| 4,384 | — | `crates/vp-core/src/agent.rs` |
| 4,274 | 3,462 | `crates/vp-core/src/diagnosis.rs` |
| 4,249 | 2,071 | `crates/vp-core/src/tool_bundle.rs` |
| 3,906 | 3,407 | `crates/vp-core/src/tooling/office.rs` |
| 3,904 | 3,448 | `crates/vp-core/src/tooling/code.rs` |
| 3,787 | 2,664 | `crates/vp-core/src/team_template.rs` |
| 3,000 | 3,000 | `crates/vp-store/src/store/schema.rs` (single `Store::open` function ≈ 2,991 lines) |
| 2,643 | — | `crates/vp-custos-root/src/install.rs` |
| 2,320 | 2,320 | `crates/vp-core/src/agent/run_loop/tool_calls.rs` |

### 2.3 Largest functions (brace-matched approximation)

| Approx. lines | Function | Location |
|---:|---|---|
| 2,991 | `Store::open` | `crates/vp-store/src/store/schema.rs:9` |
| 1,418 | `import_session_bundle` | `crates/vp-store/src/store/backup/import.rs:4` |
| 953 | `replay_report` | `crates/vp-core/src/engine/runs/replay.rs:4` |
| 903 | `validate_session_bundle` | `crates/vp-store/src/store.rs:1822` |
| 705 | `execute` (project tooling) | `crates/vp-core/src/tooling/project.rs:179` |
| 596 | `print` (orchestration human render) | `crates/vp-cli/src/render/human/orchestration.rs:5` |
| 576 | `rebuild_database` | `crates/vp-core/src/rebuild.rs:26` |
| 564 | `build_graph` | `crates/vp-core/src/diagnosis.rs:1564` |
| 549 | `render_review_markdown` | `crates/vp-core/src/engine/review.rs:1797` |
| 547 | `recover_state` | `crates/vp-store/src/store/backup/recover.rs:6` |
| 472 | `detect_profile` | `crates/vp-core/src/tooling/project.rs:1123` |
| 450 | `print` (memory human render) | `crates/vp-cli/src/render/human/memory.rs:5` |

### 2.4 Largest Swift files

| Lines | File |
|---:|---|
| 13,624 | `apps/macos/VerlinPark/Features/AppModel.swift` (503 `func` declarations) |
| 10,952 | `apps/macos/VerlinPark/Core/Models.swift` |
| 5,356 | `apps/macos/VerlinPark/Core/CoreClient.swift` |
| 3,950 | `apps/macos/VerlinPark/Core/ResourceGovernorModels.swift` |
| 3,612 | `apps/macos/VerlinPark/Features/DashboardTeamCards.swift` |
| 3,139 | `apps/macos/VerlinPark/Features/StudioView.swift` |
| 2,952 | `apps/macos/VerlinPark/Features/ResourceGovernorViews.swift` |
| 2,805 | `apps/macos/VerlinPark/Features/Collab/CollabOpsPanel.swift` |
| 2,367 | `apps/macos/VerlinParkTests/ProtocolCompatibilityTests.swift` |
| 2,199 | `apps/macos/VerlinPark/Features/SettingsView.swift` |
| 2,189 | `apps/macos/VerlinPark/Features/StageView.swift` |

### 2.5 Panic / unwrap / expect / unsafe / TODO counts

| Pattern | Raw total (including tests) | Production-only estimate | Notes |
|---|---:|---:|---|
| `.unwrap()` | 21,244 | **8** | All 8 are static regex initialization or a constant fallback URL: `crates/vp-core/src/tools.rs:798,807,907`; `crates/vp-core/src/sources.rs:480,481,482,485,487` |
| `.expect(` | 1,798 | **~36** (37 lines incl. a doc comment) | Mostly constant regex compilation (`tooling/project.rs:2348-2360`, `tooling/errors.rs:1118-1151`, `forge.rs:1275-1277`) and checked invariants (`agent.rs:396,413`, `tooling/files.rs:251,844`, `engine/review.rs:168`, `tooling/lsp.rs` etc.) |
| `panic!(` | 431 | **0** | All occurrences are in test code |
| `todo!(` / `unimplemented!(` | 0 | **0** | None |
| `unreachable!(` | 55 | **51** | 47 CLI dispatch-family guards (e.g. `crates/vp-cli/src/dispatch/backup.rs:11-60`, `dispatch/cache.rs:256`) plus 4 core invariants (`team_template.rs:1897`, `tooling/archive.rs:371`, `store/gate.rs:307`, `store/memory/conflicts.rs:195`) |
| `unsafe {` | — | **21 production blocks** | Process-group kill, `flock`, `getuid`, `sysctl(KERN_PROCARGS2)`, etc.; 4 lack a nearby `SAFETY:` comment |
| `TODO`/`FIXME`/`HACK`/`XXX` | 4 grep hits, **0 real markers** | **0** | Remaining hits are `mktemp ...XXXXXX` templates (`shell_alias.rs:264,276,322`) and the string `"TODO_INVALID"` (`tooling/errors.rs:557`) |
| `#[ignore]` | **6** | **6** | All environment/GUI-gated; see QC-5 |
| `#[allow(...)]` | 236 raw | **212 production** | 174 `clippy::too_many_arguments`, 12 `unused_imports`, 8 `result_large_err`, 6 `dead_code`, 3 `large_enum_variant`, 2 `type_complexity`, 1 `clippy::module_inception` etc. |
| `let _ =` (production slice) | — | **745** (69 with `.await`) | Includes benign `fmt::Write` ignores |
| `.ok()` (production slice) | — | **655** | Lower bound; includes fallible-but-intentional lookups and test-adjacent helpers |
| `unwrap_or_default()` (production slice) | — | **753** | Lower bound; includes option/string defaults and benign missing-field handling |

### 2.6 Swift hygiene measurements

- `Swift` forced checks: `try!` **1** (`apps/macos/VerlinPark/Core/Models.swift:7136`), `fatalError` **1** (`apps/macos/VerlinPark/Features/Workspace/WorkspaceCodeEditor.swift:178`), `as!` **1** (`apps/macos/VerlinParkComputerHelper/ComputerAccessibility.swift:844`), `preconditionFailure` **0**.
- `try?`: **277** occurrences in `apps/macos/VerlinPark`.
- `catch {` blocks: **387** in `apps/macos/VerlinPark` (no empty `catch {}` found, but many collapse to generic handling).
- Test references to `AppModel`: only **12** test files; `CoreClient` referenced in **1** test file; no UI test target in `apps/macos/project.yml:84-95`.
- Build settings: `SWIFT_VERSION: "6.0"`, `SWIFT_STRICT_CONCURRENCY: minimal`, `ENABLE_HARDENED_RUNTIME: NO`, `CODE_SIGNING_ALLOWED: NO` (`apps/macos/project.yml:10-17`).

### 2.7 Error-code/recipe documentation counts

| Item | Documented | Actual |
|---|---:|---:|
| Tool error codes | 137 (`README.md:83`, `AGENTS.md:100,108`) | **249** macro entries (`crates/vp-core/src/tooling/errors.rs:305-592`) |
| `ToolRecipe` entries | 23 (`README.md:83`, `AGENTS.md:100`) | **26** entries in `RECIPES` (`crates/vp-core/src/tooling/recipes.rs:61` block) |

### 2.8 Summary table

| Metric | Value | Worst/hotspot files |
|---|---:|---|
| Rust files / lines | 627 / 609,705 | `vp-protocol/src/types.rs` 28,822; `vp-core/src/agent/tests.rs` 31,373; `vp-store/src/store.rs` 6,820; `store/schema.rs` 3,000 |
| Swift files / lines (app + tests + helpers) | ~200+ / ~163,905 | `AppModel.swift` 13,624; `Models.swift` 10,952; `CoreClient.swift` 5,356 |
| Production unwrap/expect/panic/todo | 8 / ~36 / 0 / 0 | All unwraps static regex/fallback in `vp-core/src/tools.rs`, `sources.rs` |
| Production `unreachable!` | 51 | `vp-cli/src/dispatch/*.rs` (47 guards) + 4 invariants |
| Production `unsafe` blocks | 21 | `vp-core/src/process_supervisor.rs`, `computer.rs`, `tools.rs`; `vp-remote/src/exec.rs` |
| Production `#[allow]` | 212 | `vp-core/src/run_journal.rs` (10), `vp-store/src/store/sessions.rs` (6), `sources/ann.rs` (6), `vp-cli/src/render.rs` (10) |
| Production error-swallowing patterns | `let _=` 745 (69 await), `.ok()` 655, `unwrap_or_default()` 753 | `vp-core/src/engine/review.rs`, `vp-core/src/agent/*`, `vp-store/src/store.rs`, `vp-daemon/src/sweepers.rs` |
| Ignored tests | 6 | `vp-providers/tests/live.rs:78,100,124`, `vp-bench/tests/harness.rs:507`, `computer.rs:3366`, `tests.rs:6976` |
| Weak/no-assert tests | 2 concrete | `vp-cli/src/tests.rs:3537`, `vp-custos/src/launchd.rs:845` |
| Fixed sleeps in test-related files | 113 | Timing assertions 18; e.g. `vp-core/src/tools.rs:3121`, `tooling/http.rs:523` |
| TODO/FIXME markers in source | 0 | — |
| Release gate coverage | No tests/preflight on tag release | `.github/workflows/release.yml:1-6`; `scripts/package-release.sh:18-32` |

---

## 3. Findings by Severity

### CRITICAL

#### QC-1 — Silent persistence failures in approval, session/agent status, merge-queue, and audit paths

**Severity:** CRITICAL  
**Locations:**
- `crates/vp-core/src/agent/dispatch.rs:492` (approval-intent failure rollback)
- `crates/vp-core/src/agent/dispatch.rs:508` (supervisor auto-approve)
- `crates/vp-core/src/agent/dispatch.rs:517` (supervisor deny)
- `crates/vp-core/src/agent/dispatch.rs:546` (timeout deny)
- `crates/vp-core/src/agent/dispatch.rs:550` (cancel deny)
- `crates/vp-core/src/agent/service_run/start.rs:616-621` (`append_event("agent.cancelled")`, `finalize_session`, `update_session_status`)
- `crates/vp-core/src/agent/service_run/plan_run.rs:337-348` (same pattern for plan resume)
- `crates/vp-core/src/agent/run_loop/agent.rs:294-297` (failure to mark failed agent)
- `crates/vp-core/src/agent/service/merge/resolve.rs:66,75,94` (session idle status writes)
- `crates/vp-core/src/agent/merge.rs:1013` and `crates/vp-core/src/agent/merge.rs:1371` (merge queue terminal status writes)
- `crates/vp-core/src/agent/service/intake.rs:70-79` (claimed intake task settlement failure)
- `crates/vp-core/src/agent/delegation.rs:52,82,116,126,150,204,223,240` (ACP `tool.started`/`tool.finished` audit events)

**Evidence:**
```rust
// crates/vp-core/src/agent/dispatch.rs:506-519
match &review {
    super::approval_review::ReviewOutcome::Approved => {
        let _ = engine.resolve_approval(&approval.id, true).await;
    }
    super::approval_review::ReviewOutcome::Denied { reason: review_reason } => {
        ...
        let _ = engine.resolve_approval(&approval.id, false).await;
    }
```
```rust
// crates/vp-core/src/agent/service_run/start.rs:616-621
let status = if control.is_paused() { "paused" } else { "running" };
let _ = engine.update_session_status(&session_id, status).await;
let result = run_agent(...).await;
```
```rust
// crates/vp-core/src/agent/merge.rs:1012-1013
// A merge that did not produce a commit leaves the branch at the
// pre-merge base; a failed or conflicting row is terminal.
let _ = set_merge_entry_status(engine, &entry.id, status, Some(detail.clone())).await;
```
```rust
// crates/vp-core/src/agent/service/intake.rs:70-79
if let Err(error) = validate_team_plan(&plan, config.max_managers) {
    let next = self.intake_retry_at(&claimed).await;
    let _ = self.engine.settle_intake_task(...).await;
    return Err(error);
}
```
There are no failure-injection tests covering `resolve_approval`, `append_event`, `update_session_status`, `settle_intake_task`, or `set_merge_entry_status` returning errors (searches across `crates/vp-core`/`vp-store` found no matching tests).

**Impact:**
- A supervisor auto-approve/deny or operator timeout/cancel can fail to persist while the in-memory wait path proceeds or times out. The DB can retain a pending approval, waiters can diverge from the approval record, and the audit trail records no failure.
- A session run can continue while its status remains `queued`/previous, or a finished/cancelled run can stay `running` after restart; replay/repair may later report drift rather than the runtime preventing it.
- A merge queue row can remain `merging`/`checking` after a failed persistent update, stalling the queue and operator surfaces.
- A cancelled/validated-out intake item can remain claimed, blocking re-dispatch and attempt accounting.
- External ACP tool activity can be missing from the event log while the UI/audit assumes completeness.

**Why it matters:** VerlinPark’s trust model is an append-only event log with durable approvals, effects, and merge queue projections. Silently discarding `Result` values on exactly those mutations undermines replayability, approval safety, and operator diagnosis—the core promises of the product.

**Concrete fixes:**
1. Replace every `let _ =` on store/engine mutations in these paths with `?` where the caller can fail, or an explicit helper that logs structured errors and emits a typed failure event (`approval.resolution_failed`, `session.status_update_failed`, `merge.status_update_failed`, `intake.settle_failed`) before returning/continuing.
2. For approval resolution, make a failed persistence an explicit tool-authorization failure (deny/abort) rather than a silent continuation, so execution cannot proceed on an undecided approval.
3. Add fault-injection tests (inject a store failure or wrapper) asserting approval resolution failure blocks/denies execution, session status failure surfaces an error event/reconciliation state, and merge queue status failure marks the entry for reconciliation without leaving it `merging`.
4. Add a static review rule/lint (or CI grep) disallowing `let _ = .*\.await` in `vp-core/src/agent`, `vp-core/src/engine`, `vp-store/src`, and `vp-daemon/src` except allowlisted benign cases.

---

### HIGH

#### QC-2 — Monolithic protocol/store/runtime files and incomplete module-governance coverage

**Severity:** HIGH  
**Locations:**
- `crates/vp-protocol/src/types.rs` — 28,822 lines total / 19,538 before its tests module; 1,115 `pub struct`/`pub enum` declarations.
- `crates/vp-store/src/store.rs` — 6,820 lines, still a large parent module (governance threshold 8,000).
- `crates/vp-store/src/store/schema.rs:9` — `Store::open` is a single ~2,991-line function containing 290 `CREATE/ALTER TABLE/INDEX` statements and ad-hoc `ensure_column` migrations (`schema.rs:2960-3000`).
- `crates/vp-core/src/tooling/lsp.rs` 5,205; `crates/vp-core/src/process_supervisor.rs` 5,134; `crates/vp-core/src/computer.rs` 5,007; `crates/vp-cli/src/cli.rs` 4,838; `crates/vp-core/src/program.rs` 4,411; `crates/vp-core/src/agent.rs` 4,384; `crates/vp-core/src/diagnosis.rs` 4,274; `crates/vp-core/src/tool_bundle.rs` 4,249; `crates/vp-core/src/tooling/code.rs` 3,904; `office.rs` 3,906; `team_template.rs` 3,787.
- Giant functions: `crates/vp-store/src/store/backup/import.rs:4` `import_session_bundle` (1,418 lines); `crates/vp-core/src/engine/runs/replay.rs:4` `replay_report` (953); `crates/vp-store/src/store.rs:1822` `validate_session_bundle` (903); `crates/vp-core/src/tooling/project.rs:179` `execute` (705); `crates/vp-core/src/engine/review.rs:1797` `render_review_markdown` (549); `crates/vp-core/src/tooling/project.rs:1123` `detect_profile` (472).
- Governance coverage: `crates/vp-core/tests/module_governance.rs:60-78` only walks `src/agent` and `src/engine`; `crates/vp-store/tests/module_governance.rs:6-7` allows parents up to 8,000 lines; there is no governance test for `vp-protocol`, `vp-custos-root`, `vp-remote`, or top-level `vp-core/src/*` / `tooling/` / `backup/` / `acp/`.
- Documentation overstatement:
  - `AGENTS.md:80`: “the largest core module is `agent/run_loop/body.rs` at 1,954.” Current `body.rs` is 2,623 lines total, and ungoverned modules are much larger (`tooling/lsp.rs` 5,205 etc.).
  - `AGENTS.md:84`: governance “now walks nested module directories and enforces parent files under 8k lines and every domain module under 3k.” It only walks `agent/` and `engine/`; `tooling/lsp.rs` (5,205) is outside that walk.

**Impact:**
- `types.rs` is the single shared dependency for daemon, CLI, store, core, and Swift protocol compatibility; 19.5k production lines and 1,115 public types in one module maximize merge conflicts and force broad recompilation/review.
- A 3,000-line schema `open()` function makes additive migrations hard to reason about, order-sensitive, and risky to test in isolation; there is no per-migration test structure visible for the 290 DDL operations.
- Multiple agents editing `tooling/lsp.rs`, `process_supervisor.rs`, `computer.rs`, or `store.rs` will collide frequently—directly harmful to an Agentic Development Environment relying on parallel workers.
- Governance tests create false assurance because they do not cover the actual largest files.

**Concrete fixes:**
1. Split `crates/vp-protocol/src/types.rs` into domain modules (sessions, plans, agents, artifacts, approvals, gates, policy, etc.), re-export from `types` for backward compatibility, and add a `vp-protocol` module-governance test.
2. Break `store/schema.rs::open` into an ordered migration pipeline (`migrations/` with explicit versions and per-step tests), while preserving `PRAGMA user_version` and the existing downgrade guard.
3. Extend `module_governance` tests recursively across every crate and directory with realistic thresholds (e.g. <2,000–3,000 lines per module, with an explicit exception list that is burned down).
4. Split the largest functions (`import_session_bundle`, `replay_report`, `validate_session_bundle`, `render_review_markdown`, `detect_profile`) along validation/execution/rendering stages.
5. Correct `AGENTS.md:80,84` (and similar status claims) so module-size assertions match the actual repository state.

---

#### QC-3 — Release workflow can publish without running quality gates

**Severity:** HIGH  
**Locations:**
- `.github/workflows/release.yml:1-6`: triggers on any `v*` tag and proceeds directly to release steps; no `cargo test`, `clippy`, `fmt`, Swift tests, `scripts/release-preflight.sh`, or `scripts/verify-dmg.sh` invocation in the workflow.
- `.github/workflows/ci.yml:3-9`: CI runs only on pushes to `main` and pull requests—not tags.
- `scripts/package-release.sh:18-32`: builds release binaries/app and packages; no test/preflight invocation.
- `.github/workflows/ci.yml:28`: `swiftformat --lint apps/macos/VerlinPark apps/macos/VerlinParkTests` misses helper directories, whereas `justfile:50` includes `VerlinParkBrowserHelper`, `VerlinParkComputerHelper`, `VerlinParkComputerHelperCore`, and `VerlinParkComputerHelperTests`.
- Floating toolchain/action references: `.github/workflows/ci.yml:19-21` and `.github/workflows/release.yml:15-19` use `actions/checkout@v4`, `Swatinem/rust-cache@v2`, `dtolnay/rust-toolchain@stable` (no pinned SHA or `rust-toolchain.toml`).

**Impact:**
- A tag can be pushed on a commit that never passed unit/integration tests, clippy, formatting, backup/restore drill, scale/fault harness, or DMG verification.
- Gradual CI drift is possible because `swiftformat --lint` misses helper sources that are shipped in the app (`scripts/package-release.sh` copies both browser and computer helpers into `Contents/Helpers`).
- Floating actions/toolchain make release builds non-reproducible and expose supply-chain risk.

**Concrete fixes:**
1. Add a required release workflow job (or gate) running `just lint`, `cargo test --workspace --locked`, SwiftFormat + `xcodebuild test`, `scripts/release-preflight.sh full`, and `scripts/verify-dmg.sh` before publish/upload.
2. Run CI on tags (or use `workflow_run` requiring success of CI on the tagged commit) and add a scheduled run for backup drill/scale/fault harness.
3. Pin GitHub Actions to full commit SHAs and add `rust-toolchain.toml` specifying an exact stable toolchain/version; align `package-release.sh` cargo builds with `--locked`.
4. Align CI SwiftFormat paths with `justfile:50` and add a check that `just lint` and CI lint lists stay in sync.

---

#### QC-4 — Large Swift monolith with weakened concurrency/hardening settings and thin UI-level verification

**Severity:** HIGH  
**Locations:**
- `apps/macos/VerlinPark/Features/AppModel.swift` — 13,624 lines, 503 `func` declarations.
- `apps/macos/VerlinPark/Core/Models.swift` — 10,952 lines.
- `apps/macos/VerlinPark/Core/CoreClient.swift` — 5,356 lines.
- `apps/macos/project.yml:10-18`: `SWIFT_VERSION: "6.0"`, `SWIFT_STRICT_CONCURRENCY: minimal`, `ENABLE_HARDENED_RUNTIME: NO`, `CODE_SIGNING_ALLOWED: NO`, `DEVELOPMENT_TEAM: ""`.
- `apps/macos/VerlinPark`: 277 `try?` occurrences; 387 `catch` blocks; e.g. `AppModel.swift:1600-1602`, `1980-1982` route into generic `handle(error)`.
- Only 12 of the Swift test files reference `AppModel`; `CoreClient` appears in 1 test file; `project.yml:84-95` defines only unit-test bundles (`VerlinParkTests`, `VerlinParkComputerHelperTests`) and no UI test target.
- Manual acceptance gap recorded in `docs/V1_READINESS_LEDGER.md:515` (`V1-D06` still `OPEN (verification)` pending a live multi-role GUI pass).

**Impact:**
- A single `@MainActor`-style application model with 500+ methods concentrates navigation, state, refresh, and command side effects in one file; parallel agents or humans cannot safely modify it without conflicts.
- `SWIFT_STRICT_CONCURRENCY: minimal` leaves actor-isolation/race errors to runtime under Swift 6 language mode.
- `ENABLE_HARDENED_RUNTIME: NO` weakens the shipped app’s runtime security posture; even if Developer ID signing is optional, the default project configuration should not disable hardening for release-capable builds without an explicit, documented decision.
- `try?` and generic catches can turn server/RPC failures into silent stale UI state, especially with no UI-level integration tests.

**Concrete fixes:**
1. Split `AppModel` into feature-scoped observable stores/controllers (Stage, Preview, Dash, Settings, Collab, Efficiency, Custos) with `AppModel` reduced to composition/navigation; extract pure state-transition logic into testable structs.
2. Raise `SWIFT_STRICT_CONCURRENCY` stepwise (`targeted`/`complete`) and fix actor-isolation diagnostics.
3. Re-enable hardened runtime for release builds (or set it per-configuration in `project.yml`/xcconfig) while keeping ad-hoc local builds workable.
4. Replace `try?` in user-visible load paths with explicit error state, logging, and retry affordances; add at least one automated UI/snapshot/integration test per primary workflow (session start, approval, plan view, merge/land, CUSTOS window) plus daemon-backed test doubles where possible.

---

#### QC-5 — Security-critical surfaces rely on ignored or manual-only tests

**Severity:** HIGH  
**Locations:**
- Ignored live-provider tests: `crates/vp-providers/tests/live.rs:78,100,124`; `crates/vp-bench/tests/harness.rs:507`.
- Ignored GUI integration tests: `crates/vp-core/src/computer.rs:3366`; `crates/vp-core/src/tests.rs:6976`.
- Browser helper: `apps/macos/VerlinParkBrowserHelper/BrowserHelperMain.swift` is 1,070 lines; `apps/macos/project.yml:53-62` defines the tool target but no test target, and `project.yml:91-94` test targets list only `VerlinParkTests` and `VerlinParkComputerHelperTests`.
- CUSTOS privileged coverage: `docs/V1_READINESS_LEDGER.md:19-22` states only `RPR-04`, `RPR-06`, `CTN-04`, `CTN-06`, `REC-03`, `REC-04` were VM-drilled; `RPR-01/02/03/05/07` and `CTN-01/02/03/05/07` remain engine-tested only. `AGENTS.md:128` notes no primary-machine install was performed; `docs/V1_READINESS_LEDGER.md:1177` repeats that remaining items are test-covered only and not VM-drilled.
- `crates/vp-custos-root/src/lib.rs:32-33` still documents “L4 daemon restart and verified restore remain out of scope”, contradicting newer implementation/VM-drill claims.

**Impact:**
- Provider streaming/caching/auth against real APIs, WKWebView browser automation, native computer control, and root-level recovery actions are exactly the places where mocks/fakes diverge from reality.
- The browser helper has no automated tests at all, while being shipped inside the app and exposed as an agent tool.
- Release claims about CUSTOS recovery/rotation/quorum/vault behavior rest on unit tests plus partial disposable-VM runs, not a continuously exercised matrix.

**Concrete fixes:**
1. Add a test target for `VerlinParkBrowserHelper` covering protocol handling, navigation policy, DOM snapshot serialization, and failure modes.
2. Convert key live-provider and GUI checks into an explicit, scripted, recorded acceptance suite (nightly/release-candidate) that logs environment, commit, provider/model, and outcomes; track results as release evidence.
3. For CUSTOS root actions, expand the disposable-VM drill script to cover all L2/L3/REC actions and key rotation/vault/receipt paths, and run it before tagging.
4. Update `vp-custos-root/src/lib.rs:32-33` and stale docs to reflect implemented vs VM-drilled state accurately.

---

### MEDIUM

#### QC-6 — Widespread error suppression beyond the critical paths

**Severity:** MEDIUM  
**Locations / evidence:**
- Production lower-bound counts: `let _ =` 745 (69 with `.await`), `.ok()` 655, `unwrap_or_default()` 753.
- `crates/vp-core/src/agent/context/bundles.rs:186` and `crates/vp-core/src/agent/context/compaction.rs:303`: `let _ = reservation.settle(...)` ignores the “limit reached” boolean and settlement failure path.
- `crates/vp-core/src/agent/delegation.rs:52,82,116,126,150,204,223,240`: repeated ignored `emit` results.
- `crates/vp-core/src/workspace_engine.rs:277,306,308`: workspace release/cleanup errors ignored on error paths.
- `crates/vp-core/src/process_supervisor.rs:450,1512`: ignored cleanup errors.
- `crates/vp-core/src/auto_budget.rs:395`: `let _ = (session, record);` keeps unused parameters instead of tightening the signature.
- `crates/vp-core/src/gui.rs:831`: `let _ = lease_id;` after destructuring.
- `crates/vp-core/src/tooling/code.rs:2860`: `let _ = path;` after switch over language.
- Many `let _ = writeln!(String, …)` calls (e.g. `crates/vp-core/src/engine/review.rs` 85 occurrences; `vp-cli/src/render/*`, `vp-core/src/tooling/office.rs:422-682`) are benign because `fmt::Write` to `String` is infallible, but they inflate suppression counts and hide real swallows from review.

**Impact:**
- Auxiliary state, audit events, and cleanup failures are invisible in logs/telemetry; degraded budgets/workspaces/process cleanup can accumulate silently and only surface as later replay/state inconsistencies.

**Concrete fixes:**
1. Define explicit helpers for infallible `fmt::Write` formatting so `let _ = write!` is replaced by `use std::fmt::Write; writeln!(...).expect("String write is infallible")` or `let _ =` is confined to a tiny allowlisted module, making real ignores visible.
2. Audit every `let _ = *.await` in `vp-core/src/agent`, `vp-core/src/engine`, and `vp-daemon/src`; log or propagate failures for persistence, audit, and resource release paths.
3. Add tracing spans/events for cleanup failures in workspace/process/GUI paths.
4. Remove stale parameters via signature cleanup instead of `let _ = (session, record)` / `let _ = lease_id`.

---

#### QC-7 — Duplicated security primitives instead of one audited implementation

**Severity:** MEDIUM  
**Locations:**
- Constant-time comparisons implemented six times:
  - `crates/vp-a2a/src/policy.rs:91` (`constant_time_eq` for `[u8; 32]`)
  - `crates/vp-core/src/gate.rs:938` (`constant_time_eq` for `&str`)
  - `crates/vp-core/src/backup/crypto.rs:795` (`constant_time_eq` for `&[u8]`)
  - `crates/vp-daemon/src/server.rs:37` (`constant_time_eq` for `&str`)
  - `crates/vp-remote/src/server.rs:401` (`constant_time_eq` for `&[u8]`)
  - `crates/vp-store/src/store/gate.rs:581` (`constant_time_hash_eq` for `&str`)
- Secret redaction logic spread across:
  - `crates/vp-core/src/tooling/errors.rs:1104` (`redact_secrets`), `:1171` (`redact_secrets_for_display`)
  - `crates/vp-core/src/tooling/redaction.rs:39-58` (`redact_persisted_payload/value/text`)
  - `crates/vp-core/src/memory_embedding.rs:345` (`sanitize_embedding_error`)
  - `crates/vp-core/src/tooling/media.rs:954,1502`, `archive.rs:660`, `forge.rs:332,2210`, `mcp_pins.rs:323`, etc.

**Impact:**
- All six constant-time implementations currently use equal-length checks and OR-accumulation loops, so no immediate bug was found, but independent copies invite divergence (e.g. adding early returns, length handling, or compiler optimizations without `black_box`). Broad redaction duplication risks inconsistent coverage of new secret shapes.
- There is no shared crate/helper with a single test corpus and documented threat model for these primitives.

**Concrete fixes:**
1. Introduce one shared crate/module (e.g. `vp-protocol::secret` or a small `vp-crypto-util` crate) with `constant_time_eq` for byte slices/arrays/strings and redaction helpers, and route all six call sites through it.
2. Add property/unit tests covering fixed-size arrays, unequal lengths, non-UTF8 bytes (where applicable), and redaction of bearer tokens, URL userinfo/query secrets, JWT-looking strings, and key-value credentials.
3. Consolidate redaction entry points and document which persistence boundaries use each.

---

#### QC-8 — Dead code, keepalive shims, and an unwired LSP cleanup path

**Severity:** MEDIUM  
**Locations:**
- `crates/vp-core/src/agent/tools/effects.rs:143-148`: `#[allow(dead_code)] fn _guide_type(result: EffectGuideResult) -> EffectGuideResult { result }`—a no-op function purely to keep a type referenced.
- `crates/vp-core/src/backup/repository/mod.rs:2279-2285`: `#[allow(dead_code)] fn _format_symbols()` references constants/imports only to silence warnings.
- `crates/vp-core/src/tooling/git.rs:586-592`: `GitOutput.stderr` and `exit_code` are `#[allow(dead_code)]` even though the code captures and checks exit statuses in `run_git` (`git.rs:613-631`); error details in `stderr` are only used in one path (`git.rs:703`).
- `crates/vp-core/src/tooling/lsp.rs:934-947`: `disconnect` is marked `#[allow(dead_code)]` and never called; `cached_pull` at `lsp.rs:1326` is also `#[allow(dead_code)]`; `blob_hash_from_path` at `crates/vp-core/src/backup/repository/blob.rs:874` is dead; `seal_blob_file` at `blob.rs:178-179` is `cfg_attr(not(test), allow(dead_code))`. LSP server reaping depends on later requests (`lsp.rs:687-703`), so unused language servers can linger if no further LSP request occurs.
- Other `dead_code` allowances: `crates/vp-core/src/tooling/media.rs:1927` (test helper), `tooling/lsp.rs:456,934,1326`, `backup/repository/blob.rs:178,874`, `backup/repository/mod.rs:2280`, `tooling/git.rs:588,590`, `agent/tools/effects.rs:145`.

**Impact:**
- Keepalive shims hide unused API surface and make dead-code detection unreliable across the codebase.
- Unwired `disconnect` suggests incomplete lifecycle management for LSP processes and potentially leaked child processes/resources in long-lived daemons.
- Ignored `GitOutput.stderr` suggests error diagnostics may not be surfaced consistently.

**Concrete fixes:**
1. Delete `_guide_type`, `_format_symbols`, and any unused re-exports; replace `#[allow(dead_code)]` with removal or actual use.
2. Wire `disconnect` into session/worktree teardown and daemon shutdown, and add a test that killing a worktree/session tears down its LSP process; ensure idle reaping is also triggered by a periodic maintenance task or explicit close path.
3. In `run_git`, include bounded `stderr` in error results where available and either remove `exit_code`/`stderr` fields or surface them in a typed `GitFailure`.
4. Add a CI `cargo udeps`/dead-code review or at least track `#[allow(dead_code)]` count with a budget.

---

#### QC-9 — Test quality: weak tests, timing-sensitive assertions, and fixed sleeps

**Severity:** MEDIUM  
**Locations:**
- Assertion-free test: `crates/vp-cli/src/tests.rs:3537-3552` calls `print_human(&value)` with no assertion (only verifies no panic; output is not captured/checked).
- Weak test: `crates/vp-custos/src/launchd.rs:845-847` calls `uid().unwrap();` and asserts nothing.
- Timing-sensitive tests/assertions: 113 fixed-duration sleeps in test-related files; 18 elapsed-time assertions; e.g. `crates/vp-core/src/tools.rs:3119-3122` (`sleep 2s` shell command with 1s timeout, then 2.2s sleep and marker-absence assert, plus `started.elapsed() < 3s` near line 3117), `crates/vp-core/src/tooling/http.rs:523-530` (30s server sleep, 80ms preemption trigger), `crates/vp-cli/src/dispatch/runtime.rs:327` (400ms poll sleep in production), `crates/vp-cli/src/dispatch/preview.rs:127,228` (100ms poll).
- 197 test sites spawn real processes/`git`; these rely on host tool availability and can be slower/flaky under CI load.

**Impact:**
- Fixed sleeps and wall-clock thresholds can flake on loaded CI runners and hide real races (or pass by luck).
- Assertion-free tests provide no regression protection and inflate test counts.
- Process/git-spawning tests are realistic but may be flaky in constrained sandboxes unless timeouts/cleanup are explicit.

**Concrete fixes:**
1. Rewrite `approval_queue_human_output_includes_attention_fields` to capture output (return string from render path or helper) and assert attention fields; strengthen `uid_uses_the_fixed_id_command` to assert uid output matches expectation/parseability.
2. Replace timing waits with event/signal synchronization (channels, `tokio::sync::Notify`, polling with generous bounded timeout on a condition) rather than fixed sleeps; keep a small number of deliberate timing tests with wide margins and retry/diagnostic capture.
3. Audit the 18 elapsed assertions and convert to ordering/observable-state assertions where possible.
4. Add per-test diagnostics on timeout (log process output/temp path) to speed triage.

---

#### QC-10 — 174 `clippy::too_many_arguments` suppressions hide parameter-bloat debt

**Severity:** MEDIUM  
**Locations / counts:**
- Production `#[allow(...)]` total 212, dominated by `clippy::too_many_arguments` (174).
- Top files: `crates/vp-core/src/run_journal.rs` (10), `crates/vp-store/src/store/sources/ann.rs` (6), `vp-store/src/store/sessions.rs` (6), `vp-core/src/engine/artifacts.rs` (6), `vp-core/src/agent/dispatch.rs` (5), `vp-store/src/store/merge.rs` (4), `vp-store/src/store/memory/records.rs` (4), `vp-core/src/engine/memory/records.rs` (4), `vp-core/src/agent.rs` (4), `vp-store/src/store/sources/embedding.rs` (3), `vp-store/src/store/memory/embeddings.rs` (3), `vp-store/src/store/memory/embedding_index.rs` (3), `vp-custos-root/src/key_history.rs` (3), `vp-custos-root/src/action.rs` (3), `vp-core/src/tooling/lsp.rs` (3).
- Other suppressions: `unused_imports` 12 (mostly `crates/vp-cli/src/render.rs:18-37` facade re-exports), `result_large_err` 8 (`crates/vp-core/src/tools.rs:2401,2446` etc.), `dead_code` 6, `large_enum_variant` 3, `type_complexity` 2.

**Impact:**
- Repeated 8–12 argument functions make call sites error-prone (silent swaps of same-typed parameters like token/cost counts or hash/id strings) and hard to evolve; suppressions prevent compiler-assisted cleanup.
- `unused_imports` facade re-exports in `render.rs` deliberately exist for backward-compatible module surface, but should be documented or generated to avoid masking genuinely unused imports.

**Concrete fixes:**
1. Convert high-argument functions in `run_journal.rs`, `sources/ann.rs`, `sessions.rs`, `engine/artifacts.rs`, and `stores/merge.rs` to `*Request`/`*Params` structs with named fields and `Default` where appropriate; remove suppressions as they are migrated.
2. Replace facade `#[allow(unused_imports)]` blocks with explicit `pub use` lists or module-level re-export documentation; ensure clippy remains `-D warnings`.
3. Track suppression count in a governance test or allowlist file with owners.

---

#### QC-11 — Documentation drift and internal contradictions

**Severity:** MEDIUM  
**Locations / evidence:**
- `README.md:173` (“Known gaps at this milestone”) contradicts current implementation and other README bullets:
  - says source semantic search is a bounded exact cosine scan “with no ANN/rerank/query expansion”, while `README.md:95` documents “opt-in deterministic source IVF ANN … exact-scan fallback … fixed-weight deterministic rerank, and bounded lexical query expansion”.
  - says PR flow uses `gh`/`glab` only, while `README.md:97` documents GitHub/GitLab/Gitea-Forgejo/Bitbucket Cloud.
  - says supervised processes “do not survive host reboot”, while `README.md:99` documents `restart_on_boot`.
  - says backup signing has “no key revocation limits”, while `README.md:98` documents key revocation/rekey/anchor behavior.
- Error/recipe counts: `README.md:83` and `AGENTS.md:100,108` say 137 stable error codes and 23 recipes; current code has 249 codes (`crates/vp-core/src/tooling/errors.rs:305-592`) and 26 recipes (`crates/vp-core/src/tooling/recipes.rs:61`).
- Test totals: `docs/STATUS.md:16` says 5,215 Rust passed; `AGENTS.md:444,447` and `docs/V1_READINESS_LEDGER.md:46` say 5,212; current tree contains 5,200 `#[test]`/`#[tokio::test]` attributes.
- CUSTOS status: `docs/STATUS.md:37` says remaining L4 daemon restart/verified restore “仍未实现”; `AGENTS.md:128` says REC-01/REC-02 are implemented and VM-drilled; `crates/vp-custos-root/src/lib.rs:32-33` says L4 daemon restart and verified restore “remain out of scope”.
- `README.md:40` says general Manager/Labour expansion and scale-down remain future work, while later bullets describe deterministic Worker/Labour scaling implemented; verify intended scope wording.
- `AGENTS.md:80,84` module-size claims are stale (see QC-2).

**Impact:**
- Readers (operators, contributors, future agents) get contradictory statements about security guarantees, implemented features, and test status; this undermines trust in the otherwise candid documentation and can cause wrong assumptions about safety boundaries or coverage.
- Hardcoded counts drift every round of development without enforcement.

**Concrete fixes:**
1. Update `README.md:173` to align with the detailed bullets (source ANN/rerank/query expansion, forge support, revocation/rekey, `restart_on_boot`, etc.) or clearly mark the “Known gaps” blurb as historical.
2. Replace hardcoded counts (137/23, test totals) with links to generated/current outputs or update them in the same change that adds tests/codes; add a CI check that compares `ToolErrorCode::ALL.len()` / `RECIPES.len()` with documented values or avoids hardcoding.
3. Make `STATUS.md` and `vp-custos-root/src/lib.rs` reflect the current CUSTOS L4 status consistently.
4. Update `AGENTS.md:80,84` after structural changes; consider a docs consistency script for module-size claims.

---

### LOW

#### QC-12 — Narrow but inconsistently documented `unsafe` blocks

**Severity:** LOW  
**Locations:**
- 21 production `unsafe` blocks, all focused on FFI: process-group `libc::kill` (`crates/vp-core/src/computer.rs:270,295`; `tools.rs:2219,2228,2301`; `terminal.rs:150`; `console.rs:152,279`; `acp.rs:850`; `mcp/stdio.rs:251`; `tooling/media.rs:922`; `tooling/lsp.rs:715`; `vp-remote/src/exec.rs:110`), `flock` (`backup.rs:1015,1019`), `getuid` (`daemon_agent.rs:220`), `sysctl(KERN_PROCARGS2)` (`process_supervisor.rs:2268,2287`), `process_alive` kill-0 (`process_supervisor.rs:2206`), `signal_process_group` (`process_supervisor.rs:2088`), `daemon_agent.rs:617`.
- Missing nearby `SAFETY:` comment: `crates/vp-core/src/tooling/media.rs:922`, `crates/vp-core/src/tooling/lsp.rs:715`, `crates/vp-core/src/process_supervisor.rs:2088,2206`.
- Positive: `crates/vp-custos-root/src/lib.rs` has `#![forbid(unsafe_code)]`; no broad unsafe abstractions found.

**Impact:**
- Low immediate risk because each is a small libc wrapper, but missing safety rationale for process-group signaling and liveness checks makes future maintenance riskier.

**Concrete fixes:**
- Add `SAFETY:` comments explaining process-group invariants and ESRCH behavior to the four blocks; keep unsafe confined to small wrappers with unit tests.

---

#### QC-13 — Dependency, build-reproducibility, and signing-config hygiene gaps

**Severity:** LOW  
**Locations:**
- `apps/macos/Package.resolved` exists but is untracked/ignored: `.gitignore:35` ignores `apps/macos/*.xcodeproj/`, overriding the intended comment “Commit Package.resolved for reproducible app builds”; only `apps/macos/project.yml` is tracked, which pins SwiftTerm `exactVersion: 1.10.1` (`project.yml:20-24`).
- CI/release floating references: `.github/workflows/ci.yml:19-21`, `.github/workflows/release.yml:15-19` (`@v4`, `@v2`, `@stable`), no `rust-toolchain.toml`.
- `Cargo.toml` workspace `tokio = { version = "1", features = ["full"] }` (broad feature set); no wildcard dependencies found; `Cargo.lock` is tracked.
- `cargo tree -d` reports only an expected duplicate `base64` (0.22.1 and 0.23.1 via `hyper-util`) — minor binary/build duplication.
- `.cargo/config.toml` sets `RUST_MIN_STACK = "33554432"` as a workaround for deep recursive delegation futures (documented in `.cargo/config.toml`); signals stack-depth fragility in recursive tool/delegation frames.

**Impact:**
- SwiftPM resolution is not fully pinned at the checkout level even though direct dependency version is exact; CI toolchain/actions can change underneath the repo; broad tokio features increase build size/surface.

**Concrete fixes:**
- Unignore and commit `Package.resolved` (adjust `.gitignore` to ignore only `.xcodeproj` project files, not the shared SwiftPM resolved file), or add it alongside `project.yml`.
- Add `rust-toolchain.toml` with exact version/components and pin action SHAs; align release build commands with `--locked`.
- Narrow `tokio` features per crate if feasible; ensure `RUST_MIN_STACK` workaround is paired with a task to reduce recursive future stack usage or make it explicit in runtime documentation.

---

#### QC-14 — Polling sleeps, `synchronous = NORMAL`, and minor installer noise

**Severity:** LOW  
**Locations:**
- Fixed polling sleeps in production paths: `crates/vp-cli/src/dispatch/runtime.rs:327` (400ms `std::thread::sleep`), `crates/vp-cli/src/dispatch/preview.rs:127,228` (100ms), `crates/vp-core/src/tooling/media.rs:882` (20ms), `crates/vp-core/src/process_supervisor.rs:769` (100ms), `crates/vp-cli/src/dispatch/preview.rs:228`; retry backoff sleeps `crates/vp-core/src/agent/merge.rs:723`, `crates/vp-core/src/run_journal.rs:701`.
- `crates/vp-store/src/store/schema.rs:21` sets SQLite `synchronous = NORMAL` under WAL — a common durability/perf tradeoff, but it means recent “durable” writes can be lost on OS crash/power loss; not explicitly documented alongside the event-sourcing claims.
- `crates/vp-custos-root/src/install.rs:322-336`: `run_ok` acknowledges `output` only with `let _ = output;`. Real `RealRunner` validates exit status (`runner.rs:154-170`), so this is not a correctness bug today, but it hides output and can mislead on future runner implementations.

**Impact:**
- Polling loops add latency/CPU and can hide wakeup races; `synchronous = NORMAL` is a durability tradeoff for an audit-oriented store; `let _ = output` is a maintainability smell.

**Concrete fixes:**
- Prefer event-driven wakeups/channels or server-side long-poll for CLI console/process streaming; centralize polling intervals and cancellation.
- Document the WAL `synchronous = NORMAL` tradeoff in storage/backup docs or use `FULL` for critical audit/approval writes if crash durability is required.
- Change `run_ok` to validate/record output explicitly (e.g. debug log or assert empty) rather than `let _ = output`.

---

#### QC-15 — Minor test/build environment quirks

**Severity:** LOW  
**Locations:**
- `.cargo/config.toml` `RUST_MIN_STACK = "33554432"` (32 MiB) and `crates/vp-cli/src/tests.rs:3563-3567` spawns a 32 MiB stack thread for CLI parse tests; `docs/AUDIT.md` history mentions recursive delegation stack fixes.
- 113 fixed sleeps and 197 real-process/git test sites (counted across `src`/`tests`); test environment must have `git` configured and macOS GUI helpers for ignored tests.
- `crates/vp-core/src/computer.rs:3366` and `crates/vp-core/src/tests.rs:6976` ignored tests require built helpers and a logged-in GUI session.

**Impact:**
- Stack requirements and external process assumptions make tests environment-sensitive; deep recursion remains a latent stack-risk if code paths grow.

**Concrete fixes:**
- Track/limit recursion depth in delegation/tool dispatch or convert to explicit loops; keep stack requirement documented in `CONTRIBUTING.md`/test docs.
- Provide a scripted preflight for ignored tests (build helpers, report skipped reasons, run when GUI available).

---

## 4. Top-10 Remediation List

1. **Eliminate silent persistence failures in critical paths (QC-1).** Replace `let _ =` on approval resolution, event append, session/agent status, intake settlement, merge queue status, and ACP audit events with propagated/logged errors plus typed failure events; add fault-injection tests proving approvals cannot proceed after failed persistence and queues cannot silently remain in transient states.
2. **Break up structural monoliths and close governance gaps (QC-2).** Split `vp-protocol/src/types.rs` (1,115 types / 19.5k production lines) by domain; decompose `store/schema.rs::open` (2,991 lines) into ordered migrations; split `store.rs` and the largest functions; extend `module_governance` to every crate/directory with realistic thresholds; correct `AGENTS.md:80,84`.
3. **Gate releases on full verification (QC-3).** Require fmt/clippy/tests, SwiftFormat + `xcodebuild test`, `scripts/release-preflight.sh full`, and `scripts/verify-dmg.sh` in `.github/workflows/release.yml`; run CI on tags or enforce validated-commit ancestry; align SwiftFormat paths with `justfile:50`; pin toolchain and actions.
4. **Decompose `AppModel.swift` and harden Swift build settings (QC-4).** Split the 13.6k-line / 503-function state object into feature models; raise `SWIFT_STRICT_CONCURRENCY`; re-enable hardened runtime for release configurations; replace `try?` on user-visible paths with explicit error state; add automated tests for primary GUI workflows.
5. **Close manual/ignored security verification gaps (QC-5).** Add a test target for the 1,070-line Browser helper; script and record live-provider, GUI, and full CUSTOS L2/L3 VM-drill acceptance runs before releases; make ignored tests part of a documented release-candidate suite; fix stale CUSTOS L4 documentation.
6. **Consolidate security primitives and redaction (QC-7).** Create one audited constant-time compare and secret-redaction module/crate and migrate all six `constant_time_eq` copies plus scattered redaction helpers; add property/unit coverage for token/URL/JWT/header redaction.
7. **Burn down error suppression systematically (QC-6).** Audit `let _ = *.await` in `vp-core/src/agent`, `vp-core/src/engine`, `vp-daemon/src`; replace benign `fmt::Write` ignores with an infallible helper; propagate/log store, audit, cleanup, and release errors; remove placeholder `let _ = (param)` patterns.
8. **Remove dead code and unwire the LSP cleanup path (QC-8).** Delete `_guide_type`, `_format_symbols`, and dead fields/functions; wire `disconnect` into worktree/session/daemon teardown and test LSP process cleanup; surface `git` stderr/exit details or drop unused fields.
9. **Strengthen test quality and remove timing flake sources (QC-9, QC-10).** Add assertions to the no-assert CLI test and weak `uid` test; replace fixed sleeps/elapsed thresholds with event synchronization where possible; convert 174 `too_many_arguments` functions to request structs starting with `run_journal`, `sessions`, `sources/ann`, `engine/artifacts`.
10. **Fix documentation drift and dependency hygiene (QC-11, QC-13, QC-14).** Reconcile `README.md:173` with implemented features; update stale counts (249 error codes, 26 recipes; consistent test totals; CUSTOS L4 status); track `Package.resolved`; add `rust-toolchain.toml`; document or harden SQLite `synchronous = NORMAL`; replace polling sleeps where event-driven alternatives exist.

---

## 5. Production-Readiness Verdict

**Verdict: NOT PRODUCTION-READY as a general ADE release today; usable as an owner/internal tool with explicit gaps.**

The codebase has genuine strengths:
- Production Rust is remarkably free of panic-style shortcuts: **0 `panic!`, 0 `todo!`/`unimplemented!`, 0 TODO/FIXME markers, only 8 production `.unwrap()` calls** (all constant regex/fallback URL initializations), and ~36 `.expect` calls dominated by constant regex compilation and checked invariants.
- Unsafe usage is narrow FFI (process-group signals, flock, sysctl, getuid), with CUSTOS root crate forbidding unsafe entirely.
- Test volume and assertion density are high: 5,200 Rust test attributes / 30,534 assertions; 676 Swift test functions / ~2,884 assertion lines; only 6 ignored tests, all environment/GUI-gated.
- Security/limits documentation is unusually candid; many known constraints and non-goals are explicitly recorded in `README.md`, `AGENTS.md`, `docs/AUDIT.md`, and `docs/V1_READINESS_LEDGER.md`.

However, production readiness is blocked by systemic quality risks:
1. **Silent persistence failures in approval, session/agent, merge-queue, and audit paths (QC-1)** directly threaten the event-sourced trust model and can cause undecided approvals to proceed or queues/sessions to become silently inconsistent.
2. **Monolithic protocol/store/runtime files with incomplete governance (QC-2)** will amplify merge conflicts and change risk in a multi-agent development environment, and the governance tests/claims give false assurance.
3. **The release workflow lacks quality gates (QC-3)** and can publish from unvalidated tags, while CI misses helper lint paths and uses floating toolchain/actions.
4. **The Swift client is a 13.6k-line state monolith with minimal strict concurrency, hardened runtime disabled, and thin UI-level automated coverage (QC-4).**
5. **Security-critical provider, browser/GUI, and CUSTOS root behaviors rely on ignored/manual-only verification (QC-5).**
6. **Pervasive `let _`/`.ok()`/`unwrap_or_default()` suppression (QC-6), duplicated security primitives (QC-7), dead code/LSP cleanup gaps (QC-8), weak/timing-sensitive tests (QC-9), and documentation contradictions (QC-11)** add ongoing maintenance and trust-erosion risk.

I would not sign off a production release until items 1–5 of the remediation list are implemented and enforced in CI/release workflow, with documentation brought back into consistency with code.
