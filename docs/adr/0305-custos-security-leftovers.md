# ADR-0305: CUSTOS security leftovers (guard surface, discovery ownership, rollback journal, diagnostics, mirror health)

- Status: Accepted
- Date: 2026-12-17

## Context

The 2026-12-16 audit follow-up (ADR-0295) closed the CRITICAL/HIGH CUSTOS
root/action findings, but a set of MEDIUM/LOW items remained: the unverified
guard test constructor and Engine override surface were not build-gated, root
discovery reads did not bind the data directory/discovery owner, key-rotation
rollback errors were swallowed while the journal was cleared, new projects
created outside the daemon RPC path did not receive the hardened shell policy,
CUSTOS diagnostics lacked rate/concurrency bounds and the server docs claimed
only read-only methods, receipt-mirror failures were log-only without a health
marker, and `REC-01`/`SELF-04` accepted weak `launchctl print` output.

## Decision

- **Guard test overrides (CS-11).** `CustosGuard::at_unverified` and
  non-root-owner `CustosGuard::at(..., false)` are allowed only in
  debug/test builds; release builds panic instead of constructing an unverified
  guard, and `current_tier`/`marker` fail closed to Observer/`None` for an
  invalid override. `at_unverified` also refuses the canonical production
  marker path and exposes `is_test_override` / `assert_injectable`. Existing
  public `Engine` guard setters remain for integration-test compatibility, but
  they cannot obtain an unsigned/non-root guard in a release build through the
  public constructors. The guard tests cover the pure allow rule and panic on
  the production marker path.
- **Discovery ownership (CS-12).** `read_discovery_for_owner(data_dir, uid)`
  requires the data directory, `run/` directory, and `daemon.json` to be
  non-symlinks owned by `uid`; the directories must not be group/other
  writable, and the discovery file keeps its 0600/16 KiB bounds.
  `apply_action_for_owner` uses it, and the `custos-executor apply` daemon path
  now requires `--daemon-uid`. `read_discovery` keeps compatibility by taking
  the expected owner from the data directory itself. Daemon-signed receipt
  authenticity is still not implemented.
- **Key-rotation rollback (CS-14).** Install and role rotation rollback
  collects every restore failure; the signed journal is cleared only when all
  restores succeed, and any failure returns `InstallError::Rollback` with
  `journal retained` and the failure list. `revoke_role`/`revoke_install`
  surface history-restore failures instead of discarding them. Tests inject a
  chown failure on the history-generation write and verify the journal remains,
  the degraded error is returned, and the old key is restored.
- **Hardened project default (CS-16, Rust core part).** `Engine::add_project`
  writes the hardened default shell policy (`network=deny`, `restrict_home`,
  `read_jail`) and removes the project if the policy write fails. Explicit
  `standard` trust from the RPC path still overwrites it as an intentional
  opt-out. The `read_jail` toolchain/home-file allowlist in `tools.rs` is not
  changed by this ADR.
- **Diagnostics bounds and docs (CS-22).** `custosd` docs now describe the
  single local disk-writing `diagnostics.generate` method accurately.
  `DiagnosticsGate` serializes generation and enforces a 30-second cooldown,
  returning `DIAGNOSTICS_RATE_LIMITED` with a retry hint. The socket remains
  0600 and output files 0600/0700.
- **Mirror health (CS-24).** Receipt-mirror append/reconcile failures write a
  bounded `custos/receipts/mirror.error` marker; `custos_receipt_mirror_status`
  reports it as an issue, and a successful append or reconcile clears it.
  Containment mirror failures continue to use the session
  `events.jsonl.error` marker surfaced by `server.doctor`; a store test covers
  marker creation, active SQLite containment, and marker clearing after a
  successful append.
- **Launchctl postconditions (CS-27).** `SELF-04`/`REC-01` parse a non-empty
  `launchctl print` result for the exact expected service domain/label, a
  running indicator or numeric pid, and (when a pre-restart pid was observed) a
  changed pid after `kickstart -k`. Empty stdout remains accepted only for the
  existing fake-runner test contract. Tests cover wrong identity, stopped
  state, unchanged pid, changed pid, and REC-01 domain mismatch.
- **Lower-risk hardening (CS-36/37/38/39, CS-28).** Root and user audit files
  and locks are opened with `O_NOFOLLOW` and validated by device/inode/owner/
  mode; root audit append reuses a matching signed head anchor plus verified
  tail line instead of rescanning the whole chain. Published public keys are
  chowned to the expected owner before atomic rename and validated after.
  `RootLayout::new`/`ensure_directories` and `InstallLocations::validate` reject
  symlinked parent components except the standard macOS `/var`, `/tmp`, `/etc`
  links into `/private`. Diagnostics scrubbing also redacts common unlabelled
  token prefixes (`sk-`, `ghp_`, `gho_`, `ghs_`, `xoxb-`, `xoxp-`, `AKIA`).
  Restore sibling names already use the hash-based suffix from ADR-0295.

## Limits / remaining items

- CS-12 still relies on local receipt validation; a malicious loopback endpoint
  can forge a receipt shape, so daemon-signed receipts or challenge/response are
  not implemented.
- CS-27 does not verify the launchctl print `program` path/owner against the
  installed plist, and empty fake-runner stdout remains accepted for
  compatibility.
- CS-16 legacy project rows without a stored shell-policy row still read as the
  permissive `ShellPolicy::default()`; the `read_jail` allowlist (including
  `~/.ssh/config` etc.) and CS-40 env-supplied toolchain allowpaths live in
  `crates/vp-core/src/tools.rs` and are not changed here.
- CS-24 project/daemon containment rows have no session event stream; their
  state remains SQLite-authoritative with no mirror/shadow file.
- CS-13 receipt replay status validation and CS-15 external head anchoring /
  torn-tail repair remain as recorded in the audit; only local no-follow opens
  and the root append head fast path are touched here.
- CS-10 local actions still use the documented recovery exception without
  requiring the Advanced marker; root remains outside the tamper guarantee.

## Tests

- `cargo test -p vp-custos-root --lib` — 129 passed.
- `cargo test -p vp-custos --lib` — 78 passed.
- `cargo test -p vp-store --lib --offline custos_containment::tests` and the
  receipt-mirror failure test passed. (Other `vp-store`/`vp-core` tests were
  blocked at the time by unrelated in-progress edits in other files.)
