# ADR-0295: CUSTOS root action, presence, and helper hardening

- Status: Accepted
- Date: 2026-12-16

## Context

The 2026-12-16 full audit (CS-1, CS-2, CS-4–CS-9, CS-15, CS-17, CS-21, CS-25,
CS-26, CS-27, CS-28) found that local CUSTOS root actions did not bind their
parameters, were replayable, and could leave the daemon data directory missing
after a failed `REC-02` restore. The daemon action bridge had a receipt
check-then-act race; key-rotation recovery could discard a pending journal after
a partial seed write; key-history checks fell back to legacy keys on metadata
errors and did not reject zero marker generations; Presence decoding returned
unlocked on stale/corrupt state; the `computer` daemon accepted keyboard/scroll
targets without requiring a target binding; the local audit verifier followed
symlinks and could not detect suffix truncation; the vault accepted unsafe
manifest names and followed symlinks; the helper lookup searched PATH/cwd and
accepted symlinks; and the root installer copied unverified source binaries.

## Decision

### Signed local action bindings and replay receipts (CS-1, CS-2, CS-9, CS-27)

- `REC-02` signs a canonical target commitment (`restore_target_hash`) covering
  the daemon target hash, `owner_uid`, resolved absolute `data_dir`,
  `vp_binary` path + SHA-256, `plist` path + SHA-256, backup ZIP path + SHA-256
  or repository path + recursive directory digest, `snapshot`, `passphrase_file`
  path + SHA-256, and `keyring_dir`. `verify_restore_intent` verifies the signed
  intent against this commitment; changing any bound field, owner uid, or
  artifact is rejected before any root side effect.
- `REC-01` binds `owner_uid` (`daemon_restart_target_hash`) and its CLI now
  requires an explicit `--daemon-uid`; `REC-02` CLI also requires
  `--daemon-uid`.
- Each local entrypoint asserts its exact signed action id before verifying the
  target; a signed `REC-01`/`SELF-04` intent cannot invoke the restore function
  (and vice versa).
- `vp_binary` and `plist` must be regular, non-symlink, expected-owner,
  non-group/other-writable files; restore inputs reject symlinks.
- A one-shot reservation is created with `create_new` under `replay/` before
  any side effect. A final receipt is written under `receipts/` with `create_new`
  and the audit entry is appended **before** the side effect; audit failure
  aborts the action. Success paths use the real receipt basename in
  `receipt_file`. Duplicate intents return `ActionError::Replay`. Failures after
  side effects (or after starting restore) rewrite the receipt to status
  `failed` and append an `action.failed` audit entry.
- `REC-02` validates every command result, uses collision-resistant
  `restore-<ts>-<hash>`/`corrupt-<ts>-<hash>` sibling names, checks the anchor
  and database with `symlink_metadata`, passes `-hR` to `chown`, and rolls back
  with surfaced errors. If startup after the swap fails, the restored directory
  is moved aside and the original data directory is restored; rollback rename
  failures are reported with the preserved path.
- `SELF-04`/`REC-01` validate non-empty `launchctl print` output for a running
  state (`state = running` or `pid =`) when the runner returns stdout; empty
  test runner output is accepted only as the existing fake-runner contract.
- Verified-command signing tools expose `daemon_restart_target_hash` and
  `restore_target_hash`; `custos-executor target --action REC-01|REC-02`
  computes these bound hashes.

### Key lifecycle fail-closed recovery (CS-6, CS-7, CS-26)

- `key_history::load` treats only `NotFound` as legacy-missing; other metadata
  errors fail closed.
- Install/role rotation recovery inspects the seed as well as the public key.
  `seed new / public old` returns an explicit error and retains the journal;
  only `seed old / public old` returns `NotCommitted` and clears it.
- `recover_role_rotation` requires the expected role and role uid override and
  rejects a journal for a different role.
- Successful role rotation rewrites an existing signed Advanced marker with the
  new `key_history_generation`; failures roll the marker back.
- Daemon `verify_history_generation` rejects a marker generation of `0` once a
  verified history exists and rejects a non-zero marker generation when the
  history file is missing. `role_public_key` fails closed on any history
  metadata error instead of falling back to legacy per-role keys.

### Daemon action reservation (CS-8)

- `custos_action_reservations` reserves `intent_id` atomically in an `IMMEDIATE`
  transaction before any action side effect. A concurrent duplicate returns
  `CUSTOS_ACTION_IN_PROGRESS`; a completed duplicate returns the stored receipt
  marked `replayed`; a conflicting action/target fails as a replay conflict; a
  stored `postcondition_failed` receipt replays as `CUSTOS_POSTCONDITION_FAILED`
  rather than success. Reservations are durable and never released after a
  side-effect-capable call.

### Presence fail-closed and computer target enforcement (CS-4, CS-5)

- `presence::read_checked` validates regular file, no symlink, ≤4 KiB, owner
  matching the data directory owner, mode with no group/other bits, schema,
  RFC3339 timestamp within `-5..=20s`, and monotonic generation. Once Presence
  has been observed for a data directory, missing, corrupt, stale, wrong-owner,
  broad-mode, symlinked, or generation-regressed state fails closed (GUI tools
  denied except the read-only `permissions` probe). A missing state file that
  was never observed keeps GUI tools available (Presence never enabled).
- While locked, `type`/`scroll` require a snapshot `ref`; global `key` input and
  arbitrary `window_id`-only input are denied. The computer action re-checks
  Presence after acquiring the GUI lease and again immediately before helper
  dispatch.
- Daemon `params_for` requires `type`/`scroll` to carry a `ref` or an explicit
  target (`window_id`, `bundle_id`, `pid`, `window_title`) and requires `key` to
  carry an explicit target; invalid `window_id=0`/`pid=0` remain rejected.
- Helper protocol expectation (coordinate with the Swift helper): `type`, `key`,
  and `scroll` must parse `window_id`/`bundle_id`/`pid`/`window_title` plus
  `ref`, fail closed when no binding is supplied, resolve the target, raise/
  verify it is frontmost and matches the supplied fields, and refuse
  (`TARGET_NOT_FOUND`/`TARGET_MISMATCH`/`TARGET_NOT_FOCUSED`) rather than posting
  globally. The Swift presence publisher must keep `schema`, `locked`,
  `updated_at` RFC3339, monotonically increasing `generation`, and 0600 file
  mode, and should publish `locked: true` on stale/camera/accessibility
  fail-closed states.

### Helper discovery, audit/vault, installer integrity (CS-15, CS-17, CS-21, CS-25)

- Production helper discovery only checks the daemon executable's sibling and
  `Contents/Helpers` style locations plus an explicit
  `VERLINPARK_COMPUTER_HELPER`; it no longer searches `PATH`, cwd, or the
  source tree. Candidate files must be non-symlink regular files owned by the
  daemon euid with no group/other write bits and an execute bit.
- Both the root and user CUSTOS audit logs write a separate head anchor
  (`audit/head.json`, 0600) under the exclusive append lock; verification takes
  a shared lock on the user log, rejects symlinks/broad modes/wrong owners, and
  rejects missing or mismatched head anchors (suffix truncation detection).
- Vault verification rejects manifest names that are not plain filenames
  (`..`, separators, leading dot), reads/hashes files without following
  symlinks, treats symlinked targets as not-ok, re-validates names/signatures
  before repair, and automatic server repair only runs for a valid signed
  manifest (`valid_local_ed25519`/`valid_pinned_ed25519`); explicit operator
  CLI repair remains available for unsigned dev vaults.
- Root install requires a bounded `SHA256SUMS` (or `checksums.json`) manifest in
  `--source-dir` listing all four binaries and rejects source symlinks or any
  digest mismatch before copying.

### Limits

- Root remains outside the tamper guarantee (ADR-0247). Local action receipts
  are local files, not remote exactly-once evidence. The Presence fail-closed
  gate relies on the Swift publisher maintaining a fresh, 0600, monotonic state
  file; losing the file after Presence was observed locks GUI tools until the
  state is restored or the daemon restarts with no observation. The vault and
  audit head anchors are local files, not remote attestation. The helper is not
  code-signature verified by Rust beyond owner/mode/path restrictions; the
  packaged app helper and Swift target enforcement remain required.
