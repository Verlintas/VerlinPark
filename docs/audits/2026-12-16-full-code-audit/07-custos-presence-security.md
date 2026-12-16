# VerlinPark Full Code Audit — CUSTOS, Presence, Root Actions, and Sandbox Security

- **Date:** 2026-12-16
- **Audit type:** Read-only production code audit
- **Repository:** `/Users/apple/orca/projects/VerlinPark`
- **Scope:**
  - `crates/vp-custos/src/**`
  - `crates/vp-custos-root/src/**` (actions, executor, installer/install, intents, key history, key rotation/journal, audit, runner, receipts)
  - `crates/vp-core/src/custos_guard.rs`
  - `crates/vp-core/src/custos_action.rs`
  - `crates/vp-core/src/presence.rs`
  - `crates/vp-core/src/computer.rs` (Presence gating, helper discovery, target handling)
  - `crates/vp-core/src/tools.rs` (shell sandbox profile), `crates/vp-core/src/agent/context/bundles.rs`, `crates/vp-core/src/agent/run_loop/tool_calls.rs`, `crates/vp-core/src/agent/script.rs`, `crates/vp-core/src/tool_bundle.rs`
  - `crates/vp-store/src/store/custos_*.rs`, `schema_custos_*.rs`, `lease.rs` (CUSTOS action/receipt paths)
  - `crates/vp-protocol/src/custos.rs`
  - `apps/macos/VerlinPark/Features/Custos/CustosPresence.swift`
  - `apps/macos/VerlinPark/Features/Custos/CustosInputShield.swift`
  - `apps/macos/VerlinPark/Features/Custos/CustosFaceEmbedder.swift`
  - `apps/macos/VerlinPark/Features/Custos/CustosPresenceSetupView.swift`
  - `apps/macos/VerlinPark/Features/Custos/CustosWindowView.swift`
  - Related computer-helper Swift code used by the Rust `computer` tool: `apps/macos/VerlinParkComputerHelper/**` and `apps/macos/VerlinParkComputerHelperCore/ComputerCore.swift`
- **Method:** Static source inspection only. No source files, tests, configuration, or other files were modified; no destructive commands were run. Findings were validated by tracing verification, authorization, replay, filesystem, and UI-control flows across Rust and Swift boundaries. Where the code itself explicitly documents a limitation, that admission is cited rather than treated as mitigation.

---

## 1. CRITICAL / HIGH Findings

### CS-1 (CRITICAL) — `REC-02` signed intent binds no restore parameters; root restore executes caller-supplied binary/plist/data directory/backup
**Title:** L4 verified-restore authorization is not bound to the operation it authorizes, and arbitrary paths/binaries are executed as root.

**Citations:**
- `crates/vp-protocol/src/custos.rs:1228-1246` — `DaemonTarget {}` is empty; its `target_hash_for_action` hashes only the action-domain/action-id plus empty body.
- `crates/vp-custos-root/src/action.rs:470-480` — `RestoreRequest` contains `data_dir`, `vp_binary`, `plist`, `backup_zip`/`repository`, `snapshot`, `passphrase_file`, `keyring_dir`.
- `crates/vp-custos-root/src/action.rs:483-500` — `apply_local_verified_restore` verifies only the intent against `Daemon(_)`; no parameter commitment.
- `crates/vp-custos-root/src/action.rs:539-543`, `573-629`, `645-677` — uses `request.vp_binary` as the program to execute, `request.plist` in `launchctl bootstrap`, `request.data_dir` as rename target, and `request.backup_zip`/`repository`/`snapshot`/`passphrase_file` directly.
- `crates/vp-custos-root/src/bin/custos-executor.rs:202-209`, `263-294` — restore fields come from CLI flags at apply time (`--backup-zip`, `--repository`, `--snapshot`, `--passphrase-file`, `--keyring-dir`, `--vp-binary`, `--plist`, `--daemon-uid`), and are not part of the signed intent.
- `crates/vp-custos-root/src/action.rs:92-149` — `verify_action_intent` checks the action id against the target kind and signature quorum/epoch/target hash only; it does not bind RESTORE inputs.
- `crates/vp-custos-root/src/action.rs:398-414`, `496-500` — local action functions match `CustosActionTarget::Daemon(_)` without asserting the expected signed action id (`REC-02` accepts any Daemon-target action; `DaemonTarget` matches REC-01, REC-02, REC-03, REC-04 per `crates/vp-protocol/src/custos.rs:1763-1775`).

**Impact:** A valid 2-of-3 `REC-02` intent authorizes a root operation whose `vp_binary` is executed as root and whose `plist` is bootstrapped via launchctl. If an automation layer, wrapper script, or operator-attended workflow passes attacker-influenced CLI values alongside a signed restore intent, the result is arbitrary root code execution and arbitrary data-directory replacement/bootstrap. Even without an attacker in the CLI path, the quorum does not authorize the concrete restore target or backup artifact, so an old signed intent can be paired with a different backup archive/snapshot, data dir, or binary. Separately, a signed `REC-01`/`REC-03`/`REC-04` Daemon intent passed to the public `apply_local_verified_restore` library API performs a restore because only the target kind is checked, not the action id.

**Evidence:**
```rust
// crates/vp-custos-root/src/action.rs:539-543
if !request.vp_binary.is_file() {
    return Err(ActionError::Target("REC-02 vp binary is missing".into()));
}
if !request.plist.is_file() {
    return Err(ActionError::Target("REC-02 daemon plist is missing".into()));
}
```
```rust
// crates/vp-custos-root/src/action.rs:496-500
let CustosActionTarget::Daemon(_) = target else {
    return Err(ActionError::Target("REC-02 requires a daemon target".into()));
};
```
```rust
// crates/vp-custos-root/src/action.rs:626-629
let restore = runner.run(&CommandRequest::new(
    request.vp_binary.display().to_string(),
    restore_args,
));
```
The signed `target_hash` for all Daemon-target actions is independent of `RestoreRequest` fields (`vp-protocol/src/custos.rs:1239-1246`).

**Fix:**
1. Extend the signed target/payload for `REC-02` with a canonical commitment covering all restore inputs: resolved absolute `data_dir`, `vp_binary` path and content SHA-256 (or signed binary id), `plist` path and SHA-256, backup artifact identity (ZIP SHA-256, or repository identity + exact snapshot id/generation/anchor), and `owner_uid`.
2. Verify the executed `vp_binary` and `plist` are root-owned, non-symlink, and match the signed hash/signature before running.
3. Assert `signed.payload.action_id == CUSTOS_ACTION_REC_02` inside `apply_local_verified_restore`; do the same action-id assertion in `apply_local_daemon_restart` (`REC_01`) and `apply_local_service_restart` (`SELF_04`).
4. Add tests where a signed REC-02 intent is paired with different backup paths, `--vp-binary`, `--plist`, `--data-dir`, or passed to the wrong local action function, and require rejection.

---

### CS-2 (HIGH) — Local root actions (`SELF-04`, `REC-01`, `REC-02`) lack replay protection and durable receipts; side effects precede audit
**Title:** Replayable signed intents can re-run privileged local actions; no receipt evidence exists for them.

**Citations:**
- `crates/vp-custos-root/src/action.rs:323-389` — `apply_local_service_restart`: verifies intent, runs `launchctl kickstart`/`print`, builds in-memory receipt, appends audit last; no replay check.
- `crates/vp-custos-root/src/action.rs:398-462` — `apply_local_daemon_restart`: same pattern for `com.verlinpark.daemon`.
- `crates/vp-custos-root/src/action.rs:483-711` — `apply_local_verified_restore`: same pattern plus destructive directory swap and service restart.
- `crates/vp-custos-root/src/executor.rs:265`, `295-328` — `ReplayCache` is created on `RootExecutor`, checked only in `execute`, and `execute` explicitly rejects every action except `SELFTEST-01` (`executor.rs:295-306`).
- `crates/vp-custos-root/src/bin/custos-executor.rs:230-345` — CLI `apply` branches call the three local functions directly without consulting a replay cache.
- `crates/vp-protocol/src/custos.rs:2045` — `MAX_CUSTOS_INTENT_TTL_SECS = 300`; a signed intent can be replayed during its validity window.
- `crates/vp-custos-root/src/action.rs:369-383`, `442-456`, `691-705` — audit `receipt_file` values like `"local-service:{label}"` / `"local-daemon:{LABEL}"` are not real files, and receipt bytes are never persisted under the root-owned `receipts/` directory.

**Impact:** Replaying a valid signed intent (for example via script retry, operator re-run, or duplicated job) can repeat destructive `REC-02` restores, repeated daemon restarts, or repeated service kicks within up to 300 seconds. If `append_audit` fails after the side effect, the operation returns an error without durable audit/receipt; a retry re-executes the side effect. The root evidence model is incomplete: `receipt_sha256` is recorded for a receipt that cannot be recovered from disk.

**Evidence:**
- `apply_local_service_restart` runs the launchctl commands (`action.rs:340-355`) before constructing the receipt (`356-368`) and appending audit (`369-383`).
- No `ReplayCache` import or use exists in `action.rs`; only `executor.rs:34,265,309,323` uses it.
- `custos-executor.rs:230-262` immediately dispatches `SELF_04` to `apply_local_service_restart` with no idempotency lookup.

**Fix:**
1. Add a shared local-action reservation step for `SELF-04`/`REC-01`/`REC-02`: create an exclusive 0600 record under `layout.replay_dir()` keyed by `intent_id` before any side effect; on duplicate return a stored receipt (or typed `CUSTOS_ACTION_REPLAYED` conflict).
2. Persist a canonical `SuccessReceipt`/local receipt JSON under `layout.receipts_dir()` and set audit `receipt_file` to that real basename; fsync receipt and audit.
3. Record failure/partial outcomes as well; if audit write fails after a side effect, leave an explicit journal/recovery marker rather than an unrecorded mutated state.
4. Add replay tests: call each local action twice with the same signed intent within TTL, assert one side effect and a replayed receipt; simulate audit/write failure and verify retry does not duplicate destructive work.

---

### CS-3 (HIGH) — `computer` and `run_script` project consent (`ProjectRunPolicy.experimental_tools`) is enforced only by prompt schema hiding, not execution
**Title:** Project-level opt-in for unsandboxed native execution is bypassable by emitting a hidden tool name.

**Citations:**
- `crates/vp-core/src/tool_bundle.rs:104-106` — `ExperimentalTools` capability describes explicit consent for `computer` and `run_script`.
- `crates/vp-core/src/tool_bundle.rs:218-219`, `345-351` — capability gate associates `run_script`/`computer` with `ExperimentalTools`; `allows_tool` is used for schema filtering.
- `crates/vp-core/src/agent/context/bundles.rs:476-486`, `488-526` — missing/failed policy read hides native execution from advertisement only.
- `crates/vp-core/src/agent/schemas.rs:1157-1161` — `retain_available_capabilities` removes tools from the schema list.
- `crates/vp-core/src/agent/run_loop/tool_calls.rs:259-263` — tool name is considered `known_tool` if it is in the current `tools` list **or** `crate::tool_bundle::catalog_entry(&call.name).is_some()` (catalog membership ignores capability gating) or registry/MCP.
- `crates/vp-core/src/agent/run_loop/tool_calls.rs:380-381`, `1034-1058` — `is_computer` is true for allowed roles regardless of project `experimental_tools`; dispatch calls `engine.computer_action(...)`.
- `crates/vp-core/src/agent/run_loop/tool_calls.rs:542-580` — `is_run_script` calls `run_script_tool(...)` regardless of project consent.
- `crates/vp-core/src/agent/script.rs:24-84` — `run_script_tool` checks role and filters inner bindings using `surface.capabilities`, but never rejects the outer `run_script` invocation when `experimental_tools_enabled` is false.

**Impact:** A project that never opted into `experimental_tools` can still have `computer` or `run_script` executed if the model emits the tool name (e.g., hallucinated/forged tool call, prompt injection, cached/replayed provider output, or a provider that allows undeclared tools). Approval risk still applies to some computer actions (`snapshot`/`windows` are `External`, read-only scripts may be bounded), but the explicit project consent boundary documented in ADR-0282/`bundles.rs` is not enforced. This is a security contract violation.

**Evidence:**
```rust
// crates/vp-core/src/agent/run_loop/tool_calls.rs:259-263
let known_tool = tools.iter().any(|tool| tool.name == call.name)
    || crate::tool_bundle::catalog_entry(&call.name).is_some()
    || config.tools.get(&call.name).is_some()
    || dynamic_mcp_tools.iter().any(|binding| binding.exposed_name == call.name);
```
```rust
// crates/vp-core/src/agent/run_loop/tool_calls.rs:380-381
let is_computer =
    call.name == "computer" && spec.role.allows_tool(spec.profile, "computer");
```

**Fix:**
1. In `authorize_tool_call` (or immediately after parsing the tool call, before approval/effect work), load `ProjectRunPolicy` and return a typed denial (`TOOL_NOT_AVAILABLE`/`PERMISSION_DENIED`) for `computer` and `run_script` when `experimental_tools` is false. Do not rely on schema advertisement.
2. Mirror the check in `run_script_tool` and any direct RPC/GUI path that invokes `ComputerManager::action`.
3. Add tests invoking `computer` and `run_script` by name with `experimental_tools=false` and assert denial with no helper spawn and no script execution.

---

### CS-4 (HIGH) — `computer` `type` / `key` / `scroll` accept a target but ignore it in the helper, bypassing Presence window-scoping and sensitive-target classification
**Title:** Window-scoped input claims are not enforced for keyboard/scroll actions; events go to the focused application instead of the named target.

**Citations:**
- `crates/vp-core/src/presence.rs:67-95` — while locked, `click|type|key|scroll|wait` are allowed if `window_id` is present or `ref` is non-empty (`scoped = window_id.is_some() || has_ref`).
- `crates/vp-core/src/computer.rs:845-904`, `1847-1870` — `params_for` for `type`, `key`, `scroll`, `drag` calls `apply_window_target`, adding `window_id`/`bundle_id`/`pid` params.
- `apps/macos/VerlinParkComputerHelper/ComputerInput.swift:99-145` — `typeText` only focuses a `ref`; it never resolves/focuses/verifies a `window_id`/`bundle_id`/`pid` target and posts keyboard events at `.cghidEventTap`.
- `apps/macos/VerlinParkComputerHelper/ComputerInput.swift:147-171` — `key` posts a global key event; no target resolution.
- `apps/macos/VerlinParkComputerHelper/ComputerInput.swift:173-215` — `scroll` calls `accessibility.prepareTarget(bundleID: nil, pid: nil, windowID: nil)` (line 186), ignoring `window_id`/app targets; it scrolls the frontmost/focused window.
- `apps/macos/VerlinParkComputerHelperCore/ComputerCore.swift:1173`, `1300`, `1321` — `KeySpec`, `TypeSpec`, and `ScrollSpec` do not parse target fields, so target params are silently ignored.
- `apps/macos/VerlinParkComputerHelper/ComputerHelperMain.swift:131-132`, `193-195`, `233-290` — `sensitiveTarget(for:policy:)` classifies the supplied target info (`targetInfo` with supplied `window_id`/`bundle_id`/`pid`/`ref`) before dispatch, but for `type`/`key`/`scroll` dispatch the events are not delivered to that target.

**Impact:** While Presence is locked, an agent can submit `computer key` or `computer type` or `computer scroll` with an arbitrary `window_id` (e.g. `1`) or a stale/arbitrary `ref` to pass the Presence gate. Because the helper posts events globally, the action affects whichever window is key/focused rather than the named window. This violates the stated Presence boundary ("Agent may continue only with window-scoped snapshots/input", `CustosPresenceSetupView.swift:170`) and can also defeat sensitive-target approval/policy classification: a benign supplied window can be classified as non-sensitive while the actual keyboard input lands in the frontmost sensitive app. `key` can also emit global chords (e.g., app switching) that the Presence gate intended to restrict while locked.

**Fix:**
1. In the helper, resolve the target window for every input action; verify it is the active/key/frontmost target before posting, or explicitly focus/raise the target and check focus, failing closed if the target cannot be bound.
2. For `type` without `ref`, require a target window and ensure key events go only to that target; reject unknown target fields where the action cannot honor them.
3. In the daemon Presence gate, do not treat an unverified `window_id`/`ref` as sufficient scoping; require helper-side target enforcement or a fresh window-scoped snapshot ref tied to the action.
4. Add helper tests with two apps/windows where `type`/`key`/`scroll` includes a non-focused `window_id` and assert refusal/no delivery to the focused window; add Swift helper protocol tests for rejected target fields.

---

### CS-5 (HIGH) — Presence lock is fail-open and bypassable via stale/user-writable state, missing Accessibility, and check-before-lease
**Title:** The daemon Presence gate trusts an unauthenticated user-writable JSON file, unlocks on stale/corrupt/missing state, and the input shield silently does nothing without Accessibility.

**Citations:**
- `crates/vp-core/src/presence.rs:13-15` — `MAX_AGE_SECS = 20`; comment: old heartbeat means Presence may have crashed, so GUI tools return to normal.
- `crates/vp-core/src/presence.rs:33-53` — `read()` returns `None` on missing file, symlink, >4096 bytes, read error, parse error, wrong schema, invalid timestamp, or age outside `-5..=20` seconds; no owner/mode validation, no generation authenticity.
- `crates/vp-core/src/presence.rs:58-66` — `locked_action_error` returns `None` (allow) whenever `read` returns `None`; only a valid recent file with `locked == true` blocks anything.
- `crates/vp-core/src/computer.rs:371-407` — Presence check runs before `params_for` and before `gui_begin_action_with_policy`; there is no re-check after waiting on the GUI lease or before `run_action`.
- `apps/macos/VerlinPark/Features/Custos/CustosInputShield.swift:16-17`, `42-43` — input shield is a no-op when Accessibility is not granted (`guard !active, Self.hasAccessibility else { return }`); the screen overlay still appears.
- `apps/macos/VerlinPark/Features/Custos/CustosPresence.swift:1032-1047` — `showLock` starts `inputShield.start()` without verifying Accessibility; `showLock` publishes locked state and starts heartbeat.
- `apps/macos/VerlinPark/Features/Custos/CustosPresence.swift:1129-1137`, `1144-1166` — heartbeat every 5s; if the app is killed, hung, or the main actor stalls beyond 20s, the daemon's file becomes stale and all non-window-scoped actions are allowed. `publishState` writes to user-writable `<data_dir>/run/presence.json` with `.atomic` and then chmods 0600, but an existing directory's permissions are not corrected (`createDirectory` attributes only apply on creation, lines 1154-1160).
- `apps/macos/VerlinPark/Features/Custos/CustosPresence.swift:1047-1050`, `1062-1086`, `1168-1190` — autocalls `attemptUnlock()` 200ms after lock; biometric failure/unavailability can fall back to system password dialog (`unlockViaDialog`), and the auto-call shares the embedded `LAContext`.
- `apps/macos/VerlinPark/Features/Custos/CustosPresence.swift:1106-1112`, `1016-1030` — `handleCameraError` and `clearAuthorizedFaces` do not call `publishState()`, leaving stale file state until the next heartbeat or indefinitely if heartbeat stopped.

**Impact:**
1. **Gate bypass:** Any same-user process (or a write path into the data dir) can write `presence.json` with `"locked": false`; the daemon accepts it without owner/mode/authentication checks. Deleting/corrupting the file or moving the clock forward opens all GUI actions. The daemon cannot distinguish the real Presence app from an arbitrary JSON writer.
2. **No Accessibility = no escape protection:** Without Accessibility, Cmd+Tab/Mission Control/Cmd+Q/force quit are not swallowed even though Presence writes `locked: true` and shows the overlay. An unauthorized user can leave the overlay/app; after quitting or stalling, the daemon unlocks after 20 seconds.
3. **TOCTOU:** A `computer` action can pass the Presence check at line 371, wait in the bounded FIFO GUI lease queue (`gui_begin_action_with_policy`), and execute after Presence locks. The helper is never told the lock state.
4. **Stale state recovery:** A crashed/hung app removes the real privacy overlay but the daemon only sees stale state and then allows actions. Conversely, app crash while locked opens the gate after 20s even if the user expected a persistent lock.
5. **TCC/UX inconsistency:** lock behaves differently depending on whether Accessibility was granted, with no blocking warning at lock creation; the 200ms auto-prompt can surface system auth UI contrary to the embedded-view design comment at `CustosPresence.swift:1060-1061`.

**Fix:**
- Make `presence.json` integrity-protected and non-forgeable: e.g., daemon-issued/validated token or HMAC, 0600 owner check (`metadata.uid() == daemon uid` and no group/other bits), reject symlink and wrong owner, enforce monotonic generation, and decide explicitly whether stale/missing state is fail-closed while a lock session was active (persist last-lock in daemon memory/store, or have helper query daemon state rather than raw file).
- Re-check Presence after acquiring the GUI lease and immediately before helper dispatch; ideally pass a daemon lock token/generation to the helper and reject actions while locked except verified window-scoped operations.
- Require `AXIsProcessTrusted()` before enabling/claiming locked protection or set `NSApp.presentationOptions`/other lock protections when absent; warn visibly that without Accessibility/CGEvent tap, hotkeys and app switching are not blocked.
- Do not auto-call `evaluatePolicy` 200ms after lock; let the embedded `LAAuthenticationView` drive auth or use a distinct context; define password fallback clearly.
- Always `publishState()` on camera error, face clearing, enable/pause/disable, and ensure existing run-directory permissions are normalized.

---

### CS-6 (HIGH) — Key-rotation crash recovery clears the journal when public key is old even if seed was already replaced; wrong-role recovery not checked
**Title:** Crash between seed write and public-key write leaves an unrecoverable seed/public mismatch after recovery discards the journal.

**Citations:**
- `crates/vp-custos-root/src/key_rotation.rs:150-167` — install-key rotation writes new install seed first (lines 150-158), then new install public key (159-167), then record/epoch/marker/vault/history.
- `crates/vp-custos-root/src/key_rotation_journal.rs:292-318` — `recover_install_rotation` reads current `public/keys/install.pub`; if `current_id == journal.old_key_id` it clears the journal (lines 314-318) and returns `NotCommitted` without inspecting `keys/install.seed`.
- `crates/vp-custos-root/src/install.rs:2036-2047` — role rotation writes `installed.private_key_path` first, then `installed.public_key_path`.
- `crates/vp-custos-root/src/key_rotation_journal.rs:375-414` — `recover_role_rotation` similarly clears journal if installed public key equals old key id (lines 409-414), without checking whether the role seed was already replaced.
- `crates/vp-custos-root/src/install.rs:1948-1969` — `rotate_role_key` calls `recover_role_rotation` without passing `options.role`; `key_rotation_journal.rs:395-405` recovers whatever role the journal names and returns `Completed { old_key_id, new_key_id }`.
- `crates/vp-custos-root/src/install.rs:1956-1969` — returned `RotateRoleOutcome` uses `options.role` with key ids from the recovered (possibly different) role.

**Impact:**
- A `kill -9`/power loss after seed write but before public-key write leaves `seed = new`, `public = old`, and a pending journal. On next rotation, recovery sees old public, clears the journal, and leaves install/role with a seed that does not match its public key/install record. Subsequent `sign_action_attestation` / `custos-role sign` fail (`InstallKeyMismatch` / key-id mismatch), or the install enters an unrecoverable state requiring manual key restoration; the journal evidence is destroyed.
- Running `rotate-role --role core` while a `warden` journal exists silently completes/reports the warden rotation under the core role outcome, leaving core unrotated and producing misleading audit/operator output.

**Fix:**
1. In both recovery paths, inspect the seed file as well as the public key. If the seed matches the pending new key but the public key is still old, either complete the public/record write transactionally or restore the old seed before clearing the journal; only return `NotCommitted` when both seed and public are old.
2. Pass `options.role` into `recover_role_rotation` and fail closed if the journal role differs.
3. Add crash-point tests for every write ordering state (old/old, new/old, old/new, new/new) for install and role rotations, plus wrong-role recovery.

---

### CS-7 (HIGH) — Key-history revocation rollback protection is incomplete; legacy fallback on metadata errors bypasses revocation/grace
**Title:** Daemon generation check is tied to a stale marker generation, legacy markers skip it, and key-history stat errors silently fall back to per-role public keys.

**Citations:**
- `crates/vp-core/src/custos_action.rs:822-839` — `verify_history_generation`: `if marker.key_history_generation == 0 { return Ok(()); }`; otherwise only checks `history.generation < marker.key_history_generation`.
- `crates/vp-custos-root/src/install.rs:1948-2244` — `rotate_role_key` updates history via `key_history::rotate_role`/`bind_generation`, but never rewrites the signed Advanced marker with the new generation.
- `crates/vp-custos-root/src/key_history.rs:8-13` — module doc: “An older signed copy of the history is still a rollback risk until a future anchor binds its generation”.
- `crates/vp-custos-root/src/key_history.rs:83-100` — `load()`: `if fs::symlink_metadata(&path).is_err() { return Ok(None); }` treats *any* metadata error (not just `NotFound`) as missing history, then legacy fallback returns role keys.
- `crates/vp-core/src/custos_action.rs:672` — role key resolution: `if fs::symlink_metadata(&history_path).is_ok()` uses verified history; otherwise falls back to `<role>.pub` current keys, ignoring deleted/unreadable revocation history.
- `crates/vp-custos-root/src/key_history.rs:539-606` — `state/key-history.generation` root-only monotonic anchor exists (`read_generation`, `bind_generation`, `restore_generation`), but neither daemon action verification nor `load_trust_store_at` consults it.
- `crates/vp-custos-root/src/runtime.rs:38-83` — `load_trust_store_at` loads history and expands usable role keys, but has no generation bound check against a trusted marker/anchor.

**Impact:** After a role-key rotation (which retires/revokes the old role key in signed history but leaves marker generation stale), an older signed history file (e.g., restored from backup or written by a privileged/rollback event) is accepted by the daemon if its generation >= the stale marker generation, reviving a retired/revoked role key and allowing new quorum signatures from it. Legacy markers with `key_history_generation == 0` disable the check entirely. Any error making the history unreadable is treated as “no history exists,” falling back to legacy per-role public keys and bypassing revocation/grace semantics. The root-only generation anchor is not part of the daemon decision, so it does not prevent this.

**Fix:**
1. Treat only `ErrorKind::NotFound` as legacy-missing; any permission/I/O error on `key-history.json` must fail closed.
2. Ensure role rotation updates the signed marker (or signs the current history generation/hash into a verifier-visible bound) so the marker always reflects the latest generation; reject `0` once history has been initialized/revocations exist.
3. Publish a daemon-readable monotonic generation/head (e.g., include it in the signed marker or a root-owned world-readable signed checkpoint) and enforce it in `role_public_key`, `attestation_public_key`, and `load_trust_store_at`.
4. Add tests restoring an older signed history after role rotation/revocation, corrupting history permissions, and using a legacy marker; assert fail-closed.

---

### CS-8 (HIGH) — Daemon `custos.action.apply` has a check-then-act receipt race; concurrent duplicate intents can execute side effects twice
**Title:** Idempotency receipt lookup happens before side effects while receipt insertion happens after, so concurrent requests with the same valid attestation both execute.

**Citations:**
- `crates/vp-core/src/custos_action.rs:1103-1126` — `prepare_session_action` checks `custos_action_receipt(intent_id)` and returns `Replayed` or `Live`.
- `crates/vp-core/src/custos_action.rs:1229-1271` — `apply_session_action` performs `has_live_run`, pause/preempt after prepare.
- `crates/vp-core/src/custos_action.rs:1276-1304` — receipt is recorded after side effect; `record_custos_session_action` called only here.
- Same pattern in:
  - `apply_projection_repair` `1332-1354` then `1394-1458`
  - `apply_scratch_cleanup` `1666-1688` then `1692-1775`
  - `apply_process_restart` `1809-1831` then `1859-1882`
  - `apply_run_reattach` `1916-1938` then `1992-2015`
  - `apply_task_retry` `2058-2080` then `2128-2149`
  - `apply_process_stop` `2167-2189` then `2215-2243`
  - `apply_gui_lease_release` `2259-2281` then `2310-2337`
  - `apply_worktree_quarantine` `2363-2400`
  - `apply_merge_entry_quarantine` `2438-2478`
  - `apply_project_dispatch_freeze` `2516-2539`
  - `apply_project_safe_mode` `2593-2612`
  - `apply_daemon_safe_mode` `2668-2686`
  - `apply_daemon_stop_sessions` `2740-2782`
- `crates/vp-store/src/store/lease.rs:1844`, `1998` — receipt rows are written by `record_custos_scoped_action`/`record_custos_session_action` only at recording time.
- `crates/vp-store/src/store/schema_custos_action.rs:11-26` — `custos_action_receipts` uses `intent_id` primary key but no pre-execution reservation/in-progress state.

**Impact:** Two concurrent RPC requests carrying the same signed intent + install-key attestation can both pass receipt lookup and both execute side effects before either writes a receipt; the second request only sees `Replayed` after completion or a conflict depending on target state. Duplicate effects include repeated preempt/cancel of sessions, duplicate process stop/restart, duplicate task retry attempts, duplicate projection repair, quarantine writes, and repeated stop-all-sessions loops. Receipt idempotency is not a real exactly-once guard during an in-flight action. For `RPR-01`/`store` lease reclaim the transaction may serialize on the lease row, but the other actions lack that protection.

**Fix:**
- Reserve `intent_id` atomically before side effect: insert a receipt row with status `in_progress` (or a dedicated reservation table) in an `IMMEDIATE` transaction. On duplicate, return typed in-progress/conflict or wait for completion; update to terminal status/postcondition after the action.
- For local root actions, share the same reservation semantics (see CS-2).
- Add concurrency tests spawning two `custos.action.apply` calls with identical attestation for each action class and asserting side effect count is one and second result is replayed or in-progress denial.

---

### CS-9 (HIGH) — `REC-02` restore rollback/failure handling can leave data dir missing, loses rollback errors, and skips audit/receipt
**Title:** L4 restore post-swap failures and ignored rollback renames can corrupt/drop the daemon data directory.

**Citations:**
- `crates/vp-custos-root/src/action.rs:545-553` — `fresh` and `original` paths are `data_dir.restore-{now_unix}` / `data_dir.corrupt-{now_unix}`; predictable timestamp suffix, collision check.
- `crates/vp-custos-root/src/action.rs:557-570` — `restart` closure discards `bootstrap` and `kickstart` errors with `let _ = runner.run(...)`.
- `crates/vp-custos-root/src/action.rs:578-581` — rename data dir to `original`; rollback calls `restart(runner)`.
- `crates/vp-custos-root/src/action.rs:586-598` — anchor copied from `original/backup-anchor.json` using `is_file()`/`fs::copy` (follows symlinks); rollback renames ignore errors.
- `crates/vp-custos-root/src/action.rs:630-640`, `645-660` — restore failure and missing `verlinpark.db` rollback via `let _ = std::fs::rename(&original, &request.data_dir);`.
- `crates/vp-custos-root/src/action.rs:657-677` — after `rename(fresh, data_dir)` succeeds, `bootstrap`/`kickstart` failures return `Err` without restoring original or recording receipt/audit.
- `crates/vp-custos-root/src/action.rs:645-656` — `chown -R` passes only `owner_uid` (no group) and follows path semantics of `/usr/sbin/chown -R`; restored content is not symlink-checked before chown.
- `crates/vp-custos-root/src/action.rs:635` — `fresh.join("verlinpark.db").is_file()` follows symlinks.

**Impact:** If service bootstrap fails after the atomic directory swap, the function returns an error while the new data directory is in place, the `.corrupt-*` original remains, and no audit/receipt is recorded; a same-second retry hits the existing-path guard (`549-552`). If a rollback `rename(original, data_dir)` fails, the error is ignored and the daemon data directory remains missing. `restart` swallows launchctl failures in every recovery branch. Predictable sibling names create collision/cleanup problems and symlink-following checks/copies leave a path for attacker-controlled data-dir symlinks (operator-run recovery). This is a reliability/integrity blocker for L4 recovery.

**Fix:**
- Check and surface every rollback rename/chown/launchctl result; if rollback fails, return a distinct error with paths and preserve evidence.
- Generate collision-resistant sibling names (random suffix) and clean partial `fresh` directories on failure.
- After swap, either confirm service start before finalizing or record a durable recovery receipt/state and restore original when startup fails.
- Use `symlink_metadata`/no-follow opens for `verlinpark.db` and anchor checks/copies; pass uid/gid and avoid recursive chown following symlinks (or validate tree).
- Write an audit/receipt entry for failed/partial restore attempts.

---

## 2. MEDIUM Findings

### CS-10 (MEDIUM) — Local root actions do not verify marker/install-key binding and public local action functions do not assert signed action id
**Citations:** `crates/vp-custos-root/src/action.rs:92-149`, `398-414`, `483-500`, `crates/vp-custos-root/src/installer.rs:248-282`, `crates/vp-protocol/src/custos.rs:1763-1775`, `crates/vp-core/src/custos_action.rs:822-839`, `865-945`.
- `verify_action_intent` loads role trust store (`load_trust_store_at(layout, expected_uid, Some(record.install_id), now_unix)`) and install record epoch, but does not call `read_signed_marker`, does not verify `record.install_key_id` matches `keys/install.pub`, and does not compare record epoch with `state/epoch`. Local SELF-04/REC-01/REC-02 execute with role quorum even with no valid Advanced marker; this may be intended recovery behavior but is inconsistent with daemon actions which require `guard.current_tier() == Advanced`, marker install/epoch/root-key binding.
- `apply_local_verified_restore` accepts any Daemon target/action (see CS-1), and `apply_local_daemon_restart` likewise does not assert `REC_01`.
- **Fix:** Add explicit marker/install-key/epoch validation to local actions (or document and enforce a narrow recovery exception that still binds action ids and parameters); assert action id inside each local function.

### CS-11 (MEDIUM) — `CustosGuard::at_unverified` and `Engine` guard setters are public production APIs
**Citations:** `crates/vp-core/src/custos_guard.rs:121-132`, `crates/vp-core/src/lib.rs:452-459`.
- `at_unverified` disables signature verification and quorum requirement (`verify_signature: false, require_quorum: false`) and is only `#[doc(hidden)]`, not `#[cfg(test)]`/`pub(crate)`. `Engine::with_custos_guard` / `set_custos_guard` are public. Any future production code path (or internal crate consumer) could inject an unsigned guard and turn Advanced gates into Observer/allow paths.
- **Fix:** Gate test constructors/setters behind `#[cfg(test)]` or `pub(crate)` and prevent production construction except `CustosGuard::production()`/verified `at`.

### CS-12 (MEDIUM) — Root `read_discovery` does not verify owner of discovery file/data dir; root client can be redirected to local endpoint
**Citations:** `crates/vp-custos-root/src/action.rs:244-275`, `crates/vp-custos-root/src/daemon_client.rs:189-260`, `crates/vp-custos-root/src/action.rs:796-1068`.
- `read_discovery` rejects symlink/non-file/oversize and requires `mode & 0o077 == 0`, but does not check owner uid equals expected user/root or that `data_dir` is trusted. Running `custos-executor` as root with `--data-dir` pointing to a user directory reads user-controlled `run/daemon.json`, potentially connecting to an attacker-chosen loopback port; the signed install-key attestation is sent to that endpoint, and `validate_receipt` only checks receipt fields (not a daemon signature), so a fake daemon can report success without the real daemon applying the action.
- **Fix:** Validate discovery file/data-dir ownership/mode against the expected daemon uid and/or bind root actions to the installed/recorded data directory; consider daemon-signed receipts or an install-key-authenticated challenge/response for receipt authenticity.

### CS-13 (MEDIUM) — Replayed action receipts do not consistently validate terminal status/postcondition; failed receipts may be returned as success
**Citations:** `crates/vp-core/src/custos_action.rs:1047-1051` (RPR-02 returns replayed receipt without status check), `1173-1190` (observe_preempt), `1298-1304`, `1453-1458`, `1644-1650`, `1878-1887`, `1992-2015`, `2131-2149`, `2215-2243`, `2310-2337`, `2422`, `2500`, `2575-2577`, `2648-2650`, `2721-2723`, `2839-2841`; `crates/vp-store/src/store/custos_project_action.rs:78-103`, `177-227`.
- RPR-01 explicitly checks `receipt.status != ACTION_STATUS_APPLIED` on replay (`1008-1020`), but most other branches return any stored receipt with `replayed=true` without asserting `status`/`postcondition` matches the action's required terminal state. Project/daemon action replay comparisons also ignore status/postcondition. An intent whose first attempt recorded `postcondition_failed` or `requested` (for actions expecting `applied`) can be reported as a normal replayed result.
- **Fix:** On replay validate expected `status` and `postcondition` for the specific action and return a typed postcondition/failed error if it does not match; add replay tests for failed/requested receipts.

### CS-14 (MEDIUM) — Key rotation rollback ignores errors and can leave mixed state while clearing journal
**Citations:** `crates/vp-custos-root/src/key_rotation.rs:230-241`, `274-372`; `crates/vp-custos-root/src/install.rs:2036-2069`, `2097-2244`; `crates/vp-custos-root/src/key_history.rs:460-477`, `516-534`.
- `key_rotation::restore` uses `let _ = write(...)` for every restored file and ignores failures; the error path then calls `clear_journal` ignoring error (`key_rotation.rs:239-240`). If rollback writes fail partially, seed/public/record/history can be mixed while the journal is removed. `rotate_role_key` similarly ignores rollback write/restore_generation/publish_public_keys failures in multiple error branches (`install.rs:2050-2069`, `2097-2244`), as do `revoke_role`/`revoke_install` restore calls (`key_history.rs:460-477`, `516-534`).
- **Fix:** Accumulate rollback errors, retain the rotation journal when rollback fails, and surface explicit degraded state; test injected write failures at each rollback step.

### CS-15 (MEDIUM) — Audit chains have no external head anchor/truncation detection; `vp-custos` verify lacks lock and follows symlinks
**Citations:**
- `crates/vp-custos-root/src/audit.rs:6-11` (explicit no external anchor; root/admin can rewrite), `86-105`, `140-190`, `193-224`, `242-319`.
- `crates/vp-custos/src/audit.rs:55-106`, `110-189`, `191-206`.
- `crates/vp-custos/src/audit.rs:130` uses `fs::read_to_string(&path)` without shared lock or symlink rejection; `110-189` verify does not lock. A concurrent append can expose a partial line and report invalid; a symlinked audit file is followed. `read_tail` (`191-206`) reads the entire file into memory per append, and a crash-torn final line makes later appends fail permanently because `read_tail` errors on malformed tail (`serde_json::from_str` context `"audit tail is malformed"`).
- Root audit `open_audit_lock` validates path then reopens (`audit.rs:107-138`) (TOCTOU, mitigated by 0700 root dir), and `append_locked` rescans the full chain on each append (`140-190`) up to 1M entries.
- **Impact:** Truncating a suffix of either JSONL chain leaves a hash-consistent shorter chain that verifies `ok`; no signed head/generation is anchored outside the writable log. Concurrency/partial-tail issues affect audit availability/integrity.
- **Fix:** Persist periodic signed head/length checkpoints (e.g., in root marker/vault or a separate trusted anchor), verify against them, take shared lock in `vp-custos::audit::verify`, reject symlinks/verify ownership, and add torn-tail recovery strategy (explicit repair with evidence).

### CS-16 (MEDIUM) — `CustosGuard` / safe-mode protection has observability and API-boundary gaps; shell consent policy default is permissive outside `project.add`
**Citations:**
- `crates/vp-core/src/custos_guard.rs:341-379` — status `marker_valid` is computed from marker only, not history generation/role trust; may report valid while action verification rejects.
- `crates/vp-custos-guard.rs` status/evaluation generally fail closed on missing/invalid marker (`164-172`, `276-285`) and store query errors propagate; containment checks are present (`221-303`). These are positives.
- `crates/vp-daemon/src/dispatch/project.rs:9-47` — hardened shell default (`network=deny`, `restrict_home=true`, `read_jail=true`) is applied only in RPC `project.add`.
- `crates/vp-core/src/engine/projects.rs:12-15` — `Engine::add_project` does not apply hardened shell policy.
- `crates/vp-protocol/src/types.rs:19-48` — `ShellPolicy::default()` is `network="allow"`, `restrict_home=false`, `read_jail=false`.
- `crates/vp-core/src/tools.rs:1738-1775` — hardened `read_jail` still explicitly allows reading `~/.ssh/config`, `~/.ssh/known_hosts`, `~/.gitconfig`, and toolchain/cache dirs from env.
- **Impact:** Non-RPC/legacy project creation paths get permissive shell policy; `read_jail` is not complete home read confinement; `CustosGuard` status can mislead operators about verifier readiness.
- **Fix:** Move hardened default to shared engine/store creation path (with explicit opt-out), include trust/history verification in status, and document/limit `read_jail` allowlist (especially `~/.ssh/config`).

### CS-17 (MEDIUM) — Computer helper discovery trusts environment/cwd/PATH paths without ownership/signature verification
**Citations:** `crates/vp-core/src/computer.rs:2448-2515`, `2517-2530`.
- `find_helper_binary` considers `VERLINPARK_COMPUTER_HELPER`, sibling paths of `current_exe`, relative `current_dir/apps/macos/build/...`, `CARGO_MANIFEST_DIR` paths, and every `PATH` directory; `is_executable` checks only `is_file` (follows symlink) and any execute bit. The helper runs with the user's Accessibility/CGEvent/ScreenCapture authority (not sandboxed).
- **Impact:** If env/cwd/PATH can be influenced (launch context, local user process, writable PATH dir), a different binary runs with GUI/TCC authority and receives daemon protocol input; hijack risk.
- **Fix:** Restrict production lookup to the signed app-bundle helper path, verify code signature/team identifier and owner/mode, disallow `PATH`/cwd search in production, and test tampered path/symlink rejection.

### CS-18 (MEDIUM) — Presence face enrollment averages multiple faces and ends early; absent model/enrollment leaves Presence “ACTIVE” without lock
**Citations:** `apps/macos/VerlinPark/Features/Custos/CustosPresence.swift:874-893`, `904-915`, `966-1010`, `813-834`, `917-921`, `CustosFaceEmbedder.swift:17-21`, `51-66`, `76-102`.
- During enrollment `handle` appends `face.embedding` for every face in every frame (up to 4) to one `enrollSamples` array; `finishEnrollment` averages all samples without requiring single-face samples. `enroll()` schedules `finishEnrollment` after 2s (`889-893`) but capture can finish earlier once `enrollSamples.count >= 20` (`909-914`). Multi-person or transient face frames can contaminate the authorized template.
- `enable()` still enters `.active` and publishes `locked:false` when the face model is unavailable or no face is enrolled (`813-834`, `917-921`), with only status text warning; face lock will never trigger.
- **Fix:** Require exactly one face of sufficient area/quality per sample for enrollment, collect for a minimum duration/quality gate, discard multi-face frames; do not advertise active protection when model/enrollment is absent (or clearly separate watch-only mode and ensure daemon gate does not claim protection).

### CS-19 (MEDIUM) — Keychain storage of face embeddings uses delete-then-add and `AfterFirstUnlock` without access control/biometric ACL
**Citations:** `apps/macos/VerlinPark/Features/Custos/CustosPresence.swift:1267-1277`, `1288-1311`, `1253-1265`, `730-732`.
- `saveAuthorizedFaces` deletes existing `authorized-faces-v1` item then `SecItemAdd`; a transient add failure loses all enrolled faces (in-memory state may keep current run, next launch has none). `kSecAttrAccessibleAfterFirstUnlock` with no `SecAccessControl`/`kSecAttrAccess` means face templates are accessible after first unlock by same-user processes with matching keychain access, without user-presence/biometric gate; legacy migration `_ = saveAuthorizedFaces(migrated)` ignores failure. The legacy fallback reads raw Float bytes (`1314-1320`).
- **Fix:** Use transactional update/add (do not delete until replacement succeeds), `WhenUnlockedThisDeviceOnly` plus `SecAccessControl` if feasible, and explicit keychain error handling; migrate only after successful persistence.

### CS-20 (MEDIUM) — Face model is loaded from user-writable paths without integrity verification and failed load is never retried
**Citations:** `apps/macos/VerlinPark/Features/Custos/CustosFaceEmbedder.swift:13-21`, `51-66`, `68-102`, `CustosPresence.swift:44-46`, `824-826`.
- `modelURL()` prefers bundle model if present, otherwise loads `FaceEmbedding.mlmodelc`/`.mlpackage` from `VERLINPARK_DATA_DIR/models` or `~/Library/Application Support/VerlinPark/models`; no hash/signature/owner validation. `loadAttempted = true` before load means a later-installed or temporarily unavailable model is never retried until app relaunch. A user-writable model can be replaced to emit constant/matching embeddings and defeat face locking; `.mlpackage` is compiled at runtime (`95-99`).
- **Fix:** Ship and verify signed/hashed model in app bundle (or validate hash before `MLModel(contentsOf:)`), reject user-writable model locations in production, and allow explicit retry on load failure.

### CS-21 (MEDIUM) — `Custos` vault verification accepts unsigned manifests by default and repair trusts manifest names/symlinks
**Citations:** `crates/vp-custos/src/vault.rs:278-393`, `394-441`, `459-506`, `529-539`, `546-550`.
- `verify_inner` sets `signature = "unsigned_dev"` when no signature and no pinned key (`383-392`), and returns `VaultState::Ok` when file hashes match; `verify_pinned` is opt-in only and no release key is shipped/required. Any same-user modification of `custos/vault/manifest.json` can define expected state (and auto-repair decisions in server) as `unsigned_dev`.
- `repair` reads manifest again via `fs::read(manifest_path(data_dir))` (`474-478`) after verification without a shared lock; `root.join(&file.name)` and `quarantine.join(&file.name)` (`494`, `501`) do not reject `..`/separators in manifest keys; `verify_inner`/`hash_file`/`repair` use `fs::read`/`fs::copy` which follow symlinks. This is user-level (not root), but can be weaponized against a tampered manifest to read/write outside vault paths.
- **Fix:** Require signed vault for auto-repair (or explicit `--allow-unsigned-dev`), validate every manifest key is a plain filename contained under vault roots, use no-follow file operations and lock manifest read, verify signature immediately before applying repairs.

### CS-22 (MEDIUM) — `Custos` diagnostics method contradicts read-only server docs; rate/concurrency unbounded
**Citations:** `crates/vp-custos/src/server.rs:1-6`, `372`, `408+`, `884-900`; `crates/vp-custos/src/diagnostics.rs:1385-1441`.
- Module docs state only `status`, `health`, `charter`, `ping`, no mutation method, yet `dispatch` exposes `diagnostics.generate` which writes ZIP archives to `~/Downloads/VerlinPark Diagnostics`. Socket is 0600 (`set_socket_mode`, `893-900`) and files/dirs are chmod 0600/0700 (`diagnostics.rs:1428-1441`), so access is owner-only; however repeated calls from any same-user process can fill disk, and docs mislead audit/operators. `read_bounded` rejects symlinks (`diagnostics.rs:1239-1258`), which is good.
- **Fix:** Update docs/threat model, add rate limiting/size/retention bounds and explicit user confirmation if invoked through UI; keep socket 0600.

### CS-23 (MEDIUM) — `Custos` notice writer uses fixed temp filename without lock; concurrent writes can clobber
**Citations:** `crates/vp-custos/src/notice.rs:34-70`.
- `write_notice` uses `dir.join(".notice.tmp")` with `File::create` (truncating, no `create_new`) and `rename` to final path; concurrent notices overwrite the same temp file/interleave. Also `read_notice` follows symlinks. User-level availability/integrity issue.
- **Fix:** Use unique temp file (`create_new` with nonce) + fsync + atomic rename; reject symlinks/verify mode; serialize per outbox if concurrent producers exist.

### CS-24 (MEDIUM) — Event mirror failures are logged-only for CUSTOS containment/action projections
**Citations:** `crates/vp-store/src/store/custos_containment.rs:126-142`, `251-263`; `crates/vp-store/src/store/lease.rs:1998+` (event+projection transactions where applicable); `crates/vp-store/src/store/custos_receipt_mirror.rs` (SQLite authoritative, mirror best effort).
- `set_custos_containment` commits SQLite transaction then `append_event_mirror` logs warning on error; `clear_custos_containment` same. Operational mirror drift is recovered only by startup/replay if covered; audit evidence may be incomplete until repair. This is intentional per docs (SQLite authoritative), but should be tested/reconciled explicitly.
- **Fix:** Ensure background/startup reconciliation covers containment/mirror failures and surface health alerts; add tests for mirror write failure + recovery.

### CS-25 (MEDIUM) — Root installer does not verify source helper binary integrity before installing root services
**Citations:** `crates/vp-custos-root/src/install.rs:921-939`, `crates/vp-custos-root/src/installer.rs:628-642`.
- Installer plan steps mention verifying bundle checksum, but `install_binaries` simply reads each `source_dir/<binary>` and copies it as root-owned 0755 into `bin/`. If `--source-dir` or source bundle is tampered, arbitrary root daemons are installed; baseline vault is computed afterward from those bytes so drift detection won't flag the initial compromise.
- **Fix:** Require a signed/checksummed manifest for the four binaries and verify before copying; fail closed on mismatch; add tamper test.

### CS-26 (MEDIUM) — `rotate_role_key` wrong-role journal recovery reports misleading outcome and leaves desired role unrotated
**Citations:** `crates/vp-custos-root/src/install.rs:1948-1969`, `crates/vp-custos-root/src/key_rotation_journal.rs:395-405`.
- Covered partly in CS-6; additionally the returned `RotateRoleOutcome.role = options.role` while old/new key ids belong to journal role; audit/operator record is wrong. Fix included in CS-6 role check.

### CS-27 (MEDIUM) — `REC-01`/`SELF-04` launchctl postconditions are weak; service identity/ownership not verified
**Citations:** `crates/vp-custos-root/src/action.rs:323-389`, `398-462`; `crates/vp-custos-root/src/bin/custos-executor.rs:389-559`.
- `SELF-04` runs fixed-label `launchctl kickstart -k system/<label>` and `print` (exit 0 treated as success; output not checked for running state). `REC-01` runs `launchctl kickstart -k gui/<owner_uid>/com.verlinpark.daemon` and `print`, default owner_uid 0 if omitted (`custos-executor.rs:210-217`). Labels are fixed/closed enums (no injection), but preconditions (service installed/system vs gui domain; correct uid; not stuck throttling) and postconditions (new PID/health) are not checked. Receipt postcondition is `requested`, not verified running.
- **Fix:** Validate target service belongs to installed layout/uid, parse `launchctl print` or query health before reporting applied; require `--daemon-uid` explicitly (fail if omitted) and record actual observed state.

### CS-28 (MEDIUM) — `CUSTOS` L4 restore / backup anchor propagation uses predictable sibling paths and can be blocked by old failed attempts
**Citations:** `crates/vp-custos-root/src/action.rs:545-553`; see CS-9. Also `crates/vp-core/src/backup.rs:229-390` restore path handling is robust (rejects directories/symlinks/traversal/duplicates/checksums/extra entries, atomic sibling swap; tests at `1326-1363`), which is noted as positive. `action.rs:586-598` copies anchor with `fs::copy`; if `data_dir` has a prior failed `.restore-*`/`.corrupt-*` same timestamp, action fails closed rather than cleaning stale artifacts.
- **Fix:** Included in CS-9 (random suffix, cleanup, no-follow anchor copy).

---

## 3. LOW Findings

### CS-29 (LOW) — Root local audit `receipt_file` values and audit ordering
**Citations:** `crates/vp-custos-root/src/action.rs:380`, `453`, `702`.
- Values like `"local-service:core"` / `"local-daemon:com.verlinpark.daemon"` are not files under `receipts/`; consumers expecting `receipt_file` to name a stored receipt cannot retrieve it. Covered by CS-2 fix (persist real receipt), recorded here as audit-evidence mismatch.

### CS-30 (LOW) — `PresenceInputShield` hotkey/gesture coverage and private API brittleness
**Citations:** `apps/macos/VerlinPark/Features/Custos/CustosInputShield.swift:25-31`, `49-57`, `74-80`, `113-172`; `CustosPresence.swift:1032-1047`.
- Uses hardcoded private CGEvent field raw values 110/132; swallows every type-29 gesture unconditionally (`127-129`); misses some escape/system shortcuts (e.g., F4 Launchpad, Cmd+Ctrl+F, media/display keys, other Dock gestures depending on macOS); `tapDisabledByTimeout`/`ByUserInput` callback returns without immediately re-enabling (watchdog re-enables within 1s, leaving a permissive window); `start()` silently no-ops when Accessibility missing (`42-43`). Overlay uses `.screenSaver` window + `orderFrontRegardless` but no `NSApp.presentationOptions` lockdown; `PresenceLockOverlayView.mouseDown` (`CustosPresence.swift:606-609`) triggers unlock attempt on any click.
- **Fix:** Re-enable tap immediately in callback; test `shouldSwallow` against table of event/key/modifier/gesture inputs; add `presentationOptions`/`applicationShouldTerminate` guards if stronger containment desired; use public APIs where possible and document private event-type reliance.

### CS-31 (LOW) — Presence doc/UI inconsistencies and state cleanup
**Citations:** `apps/macos/VerlinPark/Features/Custos/CustosPresenceSetupView.swift:169`, `apps/macos/VerlinPark/Features/Custos/CustosPresence.swift:381`, `1192-1193`, `109-...`, `1016-1030`, `1052-1058`.
- Setup view says incident crop is 64×64, code uses 128 (`CustosPresence.swift:1193`). Overlay says "TOUCH ID ONLY / NO FACE UNLOCK" (`381`) while password fallback `.deviceOwnerAuthentication` exists in `authenticate` (`1168-1190`) and `unlockViaDialog` (`1088-1091`); setup controls say touch ID/password required. `clearAuthorizedFaces` and `handleCameraError` don't publish updated state (`1016-1030`, `1106-1112`); `disable()` doesn't reset `isEnrolling`/`enrollSamples` (`858-872`). `PresencePresenceModel.enroll` uses `authenticate` for enrollment but `enable()` can be invoked without local auth (not a weakening; note).
- **Fix:** Align labels/docs; call `publishState` on every state transition; clear enrollment state on disable/cancel; show explicit fallback wording.

### CS-32 (LOW) — Face threshold and similarity math limitations
**Citations:** `apps/macos/VerlinPark/Features/Custos/CustosPresence.swift:672-686`, `747`, `926-931`.
- Fixed cosine threshold `0.38` without calibration/liveness or per-model metadata; `bestMatch` starts at `0.0`, so negative cosine similarities are reported as `0.0`; no anti-spoofing (photo/screen can match authorized face and suppress unknown-face lock). `isUnknown` treats empty embedding as unknown (good), but `PresenceCamera.analyze` skips non-face frames and lock requires 1s of unknown detection (`932-947`) giving deliberate delay.
- **Fix:** Document as non-liveness privacy guard; expose/calibrate threshold, preserve actual negative similarity for diagnostics, consider liveness/anti-spoof if used for security.

### CS-33 (LOW) — `PresenceCamera`/model unavailable fail-open paths
**Citations:** `apps/macos/VerlinPark/Features/Custos/CustosPresence.swift:131-167`, `813-834`, `917-921`; `CustosFaceEmbedder.swift:23-25`, `51-66`.
- If model missing, `analyze` calls `onFrame` with empty faces (`132-135`), `enable` stays `.active` (only warning), and no lock occurs. If no enrollment, active state never locks. Camera errors set `.unavailable` only when active (`1106-1112`) and don't stop heartbeat/publish state. `loadAttempted` prevents model retry until relaunch.
- **Fix:** Fail closed / surface non-protecting state; retry model load; stop or update presence state on camera failure.

### CS-34 (LOW) — `Custos` launchd plist temp file mode and user path handling
**Citations:** `crates/vp-custos/src/launchd.rs:543-583`, `234-293`, `295-430`.
- `write_plist_atomic` creates temp with default umask mode then chmods 0644; LaunchAgents dir/parent symlinks not validated; user-level only. `SystemLaunchctl` uses fixed `/bin/launchctl` argv only (no shell) and plist values are XML-escaped (good). `uninstall` removes plist after bootout; fine.
- **Fix:** Create temp with explicit `mode(0o600)` before rename (not security-critical since plist is non-secret, but consistent), validate agents dir ownership/no symlink for defense in depth.

### CS-35 (LOW) — `Custos` server stale-socket/connect check and `diagnostics.generate` error path
**Citations:** `crates/vp-custos/src/server.rs:873-891`, `408-450`.
- `remove_stale_socket` checks `UnixStream::connect(path).is_ok()` before removing; socket path parent is chmod 0700 (`set_dir_mode`), bind follows; if a live server is slow/unresponsive to connect it may remove active socket (race). Diagnostics spawn failure returns error text; no rate limit. Owner-only socket limits impact.
- **Fix:** Use `lstat`/socket probe with timeout and exclusive lock file; test stale-vs-active socket race.

### CS-36 (LOW) — Root audit lock path TOCTOU and O(n) chain rescan
**Citations:** `crates/vp-custos-root/src/audit.rs:107-138`, `140-190`, `242-319`.
- `open_audit_lock` validates existing lock file then calls `OpenOptions::open` (follows if swapped between; mitigated by root 0700 parent), and `append_locked` fully scans the chain on each append under exclusive lock (1M entry cap; DoS/latency at scale). `audit_hash`/domain separation and sequence/prev-hash verification are otherwise sound.
- **Fix:** Use `O_NOFOLLOW`/`openat`-style open on validated path and cache/checkpoint chain head to avoid full rescan.

### CS-37 (LOW) — Root `publish_public_keys` writes copies without explicit chown, relies on euid root and atomic rename
**Citations:** `crates/vp-custos-root/src/action.rs:196-240`, `crates/vp-custos-root/src/marker.rs:249-308`.
- `write_mode_file` uses `create_new` 0600 temp, writes/fsyncs/chmods then rename in parent, fsyncs dir; atomic and symlink-safe on destination. It does not explicitly `chown` temp to root; production executor runs euid 0 so created root-owned. If privileges are unusual, ownership check on later reads catches it. Good implementation overall; low note to explicitly assert/chown root ownership.

### CS-38 (LOW) — `InstallLocations::validate` and `RootLayout` validate final components only; parent-dir symlinks not checked
**Citations:** `crates/vp-custos-root/src/installer.rs:59-78`, `crates/vp-custos-root/src/layout.rs:46-63`, `264-317`, `344-410`, `412-437`; `install.rs:1193-1245`.
- `RootLayout::new` rejects relative/`..`/`/`, and checked paths use `symlink_metadata`; `ensure_dir` checks final path but not existing parent components (e.g., custom `--root` under a symlinked parent). Production `/Library/Application Support` is not symlink-controlled; tests deliberately use temp dirs. Low defense-in-depth gap; add canonical parent checks/`openat`-style no-follow traversal for custom roots.

### CS-39 (LOW) — `vp-custos` `read_daemon_version` reads daemon discovery JSON and scrubs; diagnostics scrubbing is regex-based
**Citations:** `crates/vp-custos/src/diagnostics.rs:1227-1258`, `1464-1560`, tests `1947-2008`.
- Diagnostics reads `run/daemon.json` to extract `version` with symlink rejection and bounded read, and scrubs URLs/absolute paths/tokens from logs. Regex-based scrubbing is best-effort (could miss secret formats), though metadata-only design and 0600 output limit risk. Low; add corpus tests for new secret patterns if diagnostics expanded.

### CS-40 (LOW) — Missing `Config`/installer expectations around environment-provided toolchain allowpaths
**Citations:** `crates/vp-core/src/tools.rs:1729-1775`, `1789-1795`, `1848-1886`.
- Shell sandbox allowlists env-supplied toolchain directories (`RUSTUP_HOME`, `HOMEBREW_*`, `GOPATH`, etc.) under hardened `read_jail`; these are daemon environment values, not project-scoped. If daemon env is polluted, broad read allowpaths can be added. Construction uses `-D` params (`1804-1844`) so no profile injection. Low; constrain to expected user toolchain paths or configure via project policy.

---

## 4. Verified Positive Controls / Areas Without Findings

These are not findings, but are relevant to the scoped audit and should be preserved:

- **2-of-3 intent verification is strict:** `crates/vp-custos-root/src/intent.rs:232-345` checks schema, version, lower-hex `intent_id`/`nonce`/`target_hash`, exact epoch (`259-270`), expiry/skew/TTL (`271-288`), signature count, role voting eligibility (`305-307`), duplicate roles (`308-310`), key-id→role binding (`311-322`), fixed 64-byte Ed25519 signatures (`323-333`), and quorum >= 2 (`335-340`). `ReplayCache::record` (`470-492`) uses `create_new` with 0600 + fsync. The gap is wire-up for local actions (CS-2), not the verifier itself.
- **Daemon attestation/quorum verification (for actions that reach it) covers install marker, install id, history generation check (with CS-7 limitation), target kind/hash, intent/attestation matching, expiry/skew/TTL, quorum signatures, current/retired install key resolution with grace, epoch binding, and signature:** `crates/vp-core/src/custos_action.rs:633-945`, production guard sets `verify_signature=true`, `require_quorum=true` (`custos_guard.rs:104-119`).
- **No shell/launchctl argument injection found:** `crates/vp-custos-root/src/runner.rs:129-182` uses `Command` argv only, `env_clear`, minimal PATH, stdout/stderr caps; `action.rs` SELF-04/REC-01 use literal `/bin/launchctl`, fixed labels/enum (`CustosService::launch_label`, `vp-protocol/src/custos.rs:1547-1580`); installer renders plists with `xml_escape` (`install.rs:1553-1600`); `InstallLocations::validate` rejects relative/`..`/root (`installer.rs:59-78`); `layout.rs` checks no symlink/uid/mode final paths (`344-410`). `custos-executor` rejects unknown args/values (`custos-executor.rs:631-660` take_remaining/reject_leftovers) and validates `--timeout-secs` range (`198-200`). CS-1/CS-12 identify the remaining path-binding issues.
- **Backup ZIP restore is path-traversal/symlink resistant:** `crates/vp-core/src/backup.rs:229-390` rejects directory entries, symlink entries, duplicate names, unlisted entries, bad manifest/hash/size, wrong SQLite header, symlinked data dir; `390-405` validates entry names; `533-580` checks source type/size/hash during extraction; `322-343` atomically swaps with rollback; tests `1326-1363` cover traversal and symlink entries. `REC-02` can rely on this after CS-1/CS-9 fixes.
- **`CustosGuard` fails closed on missing/invalid/writable Advanced marker and policy load errors:** `custos_guard.rs:164-183`, `276-303`, tests `461-622`; `vp-protocol/src/custos.rs:322-340,448-476` verifies marker metadata/signature and key-file owner/mode using no-follow metadata. `CustosGuard::at_unverified` exposure is CS-11.
- **CUSTOS containment and receipt tables are transactionally sound at the store layer:** `custos_containment.rs:81-143` uses immediate transaction + active partial unique index; schema `schema_custos_containment.rs:10-55`; `custos_receipt_mirror.rs` validates hash chain, manifest, file ownership/mode, truncation (`142-250`, `389-455`); SQLite remains authoritative. Replay race at the daemon action layer is CS-8.
- **Shell sandbox profile is parameterized and write-confined:** `crates/vp-core/src/tools.rs:490-519`, `1670-1890`; writes denied outside worktree/scratch/git metadata with params; `env_clear` + explicit passthrough allowlist (`514-570`, `1796-1889`); `sandbox-exec` missing fails closed (`1672-1673`, `1931-1934`); network deny uses `(deny network*)` when policy says deny (`1688-1689`). Default policy migration gap is CS-16; no profile interpolation injection found.
- **Presence math has basic unit tests** (`PresenceMath` cosine/unknown/average) in `apps/macos/VerlinParkTests/CustosPresenceTests.swift:4-23`; Rust `presence.rs:127-182` covers basic locked window-scoping and stale/unlocked pass. Test gaps remain enumerated below.
- **`CustosWindowView.swift` is a read-only console** (no privileged buttons/control paths in audited view; diagnostics sheet is separate) and Presence controls that mutate state (`pause`, `disable`, `enroll`, `clearAuthorizedFaces`, `testLock`) invoke `authenticate` (`CustosPresence.swift:840-893`, `1016-1030`), subject to CS-5/CS-18/CS-31 details.

---

## 5. Cutting Corners / TODOs / Missing Tests

### 5.1 Explicit admitted shortcuts / TODO-like gaps in code
1. **Key-history rollback explicitly deferred:** `crates/vp-custos-root/src/key_history.rs:8-13` says an older signed copy is still a rollback risk until a future anchor binds its generation; `state/key-history.generation` exists but the daemon does not consume it (CS-7).
2. **Root audit not externally anchored:** `crates/vp-custos-root/src/audit.rs:6-11` admits root/admin can rewrite the whole file and future portable anchor is separate work (CS-15).
3. **Presence crash/stale fail-open explicit design:** `crates/vp-core/src/presence.rs:13-15` states stale heartbeat means GUI tools return to normal; CS-5 flags this as a bypass for lock semantics.
4. **Presence is explicitly not hardened:** `apps/macos/VerlinPark/Features/Custos/CustosPresenceSetupView.swift:157-175` says “privacy guard, not a hard lock”, “helper can be killed and camera covered”; still, the daemon gate and auto-lock behavior should not rely on an unauthenticated JSON file.
5. **Input shield Accessibility no-op documented:** `CustosInputShield.swift:16-17` says without Accessibility tap cannot be created and is a no-op; lock creation does not enforce or visibly block on this (CS-5).
6. **No model integrity/authentication:** `CustosFaceEmbedder.swift:5-12` treats model as optional asset in user application support; no signature/hash verification (CS-20).
7. **Root installer plan mentions checksum verification not implemented in execution:** `crates/vp-custos-root/src/installer.rs:628-642` step text vs `install.rs:921-939` raw copy (CS-25).
8. **`vp-custos/src/server.rs:1-6` doc says no mutation method while exposing `diagnostics.generate`** (CS-22).
9. **Presence setup docs mismatch 64×64 vs code 128** (`CustosPresenceSetupView.swift:169` vs `CustosPresence.swift:1192-1193`) (CS-31).
10. **`rotate_install_key`/role key rotation error paths ignore rollback writes/journal clear errors** (`key_rotation.rs:274-372`, `install.rs:2050-2069`), relying on best-effort recovery (CS-14).
11. **`CustosGuard` unverified test constructor is not cfg(test)** (`custos_guard.rs:121-132`), leaving a footgun API (CS-11).
12. **`Custos` diagnostics scrubbing is regex/heuristic** (`diagnostics.rs:1464-1560`) with no exhaustive corpus; acceptable for metadata-only but add tests when formats change.

### 5.2 Concrete test cases to add
1. **CS-1 / CS-3 / CS-2 root actions:**
   - `local_actions_reject_replayed_intent_within_ttl`: sign SELF-04/REC-01/REC-02 intents with a fake runner; call twice; assert one launchctl invocation / one restore and second returns replay result or typed conflict.
   - `rec02_rejects_mismatched_vp_binary_plist_data_dir_backup_snapshot`: sign REC-02 for one target/parameter commitment; vary each `RestoreRequest` field; assert rejection before any `launchctl`/rename/chown.
   - `rec02_action_id_is_enforced_in_library_api`: pass an REC-01 signed intent to `apply_local_verified_restore` and assert error before target checks.
   - `rec02_post_swap_bootstrap_failure_preserves_or_reports_recovery`: fake runner fails bootstrap after swap; assert rollback/restore outcome, original preserved, audit/receipt recorded, no silent error.
   - `rec02_ignored_rollback_failure_is_surfaced`: inject rename failure and assert error mentions recovery failure and original/corrupt paths.
   - `audit_write_failure_does_not_replay_local_side_effect`: make audit append fail after side effect; retry must not execute second restore/restart (requires reservation/recovery design).

2. **CS-3 experimental consent:**
   - `hidden_computer_and_run_script_are_denied_when_experimental_tools_disabled`: project with `experimental_tools=false`; call `computer` and `run_script` tool names directly through run loop; assert typed denial, no helper spawn (`warm_helpers()==0` / fake helper not called), no script bindings executed.
   - `experimental_tools_true_allows_after_normal_gates`: verify consent still subject to approval/write scope/contract.

3. **CS-4 computer target enforcement:**
   - Swift helper test: two static/fake window targets; issue `type`, `key`, `scroll` with `window_id` of non-frontmost window; assert helper rejects or activates target and does not post to previously focused app; unknown target fields rejected.
   - Daemon/computer test with fake helper verifying params reject invalid `window_id=0`/missing binding; Presence-locked integration: lock file + `type`/`key` with arbitrary `window_id` rejected (not merely checked for field presence).
   - `sensitive_target_policy_cannot_be_bypassed_by_mismatched_window_id`: policy denies password manager; supply benign window_id while focused target is sensitive; assert action denied/no event posted.

4. **CS-5 Presence gate/integrity:**
   - Rust `presence`: corrupt JSON, wrong schema, future timestamp, symlink, file owned by another uid, mode 0644/0666, missing file while prior lock active, stale >20s while locked, generation regression / older unlocked write; assert fail-closed or expected policy per explicit contract.
   - `presence_rechecked_after_gui_lease_wait`: acquire/hold lease, flip presence.json to locked while an action waits, then release; assert action re-checks and returns `PRESENCE_LOCKED` before helper dispatch.
   - `presence_heartbeat_stall_does_not_silently_unlock_when_lock_active`: assert daemon denies/stops or surfaces degraded state on stale locked state.
   - Swift manual/unit tests for `publishState` owner/mode/generation; `input shield` no-op when Accessibility denied must block enabling lock or show explicit non-protection state; simulate app termination/hang and verify daemon behavior.

5. **CS-6 / CS-7 / CS-14 key lifecycle:**
   - Crash-point simulation between every write in `rotate_install_key` and `rotate_role_key`: seed new/public old, seed old/public new, record/epoch/marker/history mismatches; run recovery twice; assert convergence or explicit failure without journal loss.
   - `rotate_role_recovers_wrong_role_journal_rejected`: pending warden journal then `rotate-role --role core`; assert error/no role outcome lie.
   - `older_signed_history_after_role_rotation_rejected`: rotate role/revoke key, replace `key-history.json` with prior valid signed copy; daemon/action verifier must reject; test legacy marker `key_history_generation=0` after history initialization; test history permission denied vs NotFound fail-closed.
   - `rollback_write_failure_preserves_journal`: inject failures in restore writes and assert journal preserved + degraded status reported.

6. **CS-8 concurrency:**
   - Spawn N concurrent `custos.action.apply` calls with identical attestation/intent for RPR-02, RPR-03, RPR-05, RPR-07, CTN-01/02/03/07, REC-04; assert at most one side effect and others return in-progress/replayed/typed conflict; test store reservation row transitions.

7. **CS-15 / audit:**
   - Truncate suffix of root and custos audit logs; verify anchored head/generation rejects; concurrent verify while append in progress returns valid or retries without false invalid; torn-tail append recovery behavior; symlinked audit log rejected; lock-file swap TOCTOU test (using test uid temp layout).

8. **CS-17 / CS-18 / CS-19 / CS-20 / CS-21 Swift & observer:**
   - `computer_helper_lookup_rejects_path/env/symlink hijack`: set `VERLINPARK_COMPUTER_HELPER`, PATH dir, cwd candidate to a fake executable; assert production path validation rejects non-bundle/unowned/invalid-signature helper.
   - Cognitive/keychain tests: multi-face frame during enrollment is rejected/ignored; `saveAuthorizedFaces` add failure preserves existing keychain item; keychain attributes asserted; model load failure retries and rejects hash mismatch/user-writable model; vault unsigned manifest cannot drive auto-repair and `../` manifest name rejected; concurrent diagnostics/notice writes bounded/atomic.
   - Swift `PresenceInputShield.shouldSwallow`: table tests for Cmd+Tab, Cmd+Space, Cmd+Opt+Esc, Cmd+Q, Cmd+Shift+Q, Cmd+Ctrl+Q, Cmd+H/M/`, Ctrl+arrows, F3, F4, DockSwipe types 29/30 with phases, continuous scroll axes; tap-disabled callback immediate re-enable behavior (where testable with fake event/tap abstraction).

9. **CS-27 / CS-28 / CS-16 policy:**
   - `REC-01`/`SELF-04` failed `launchctl print`/stopped service postcondition returns non-success; `--daemon-uid` omitted fails; hardened shell default asserted for all project creation APIs and legacy policy migration test; `read_jail` test that `~/.ssh/config`/known_hosts/gitconfig policy is intentional or denied.

---

## 6. Production-Readiness Verdict

**Verdict: NOT PRODUCTION-READY for the stated CUSTOS Advanced / L4 / Presence security guarantees.**

**Blocking reasons (must fix before claiming production readiness):**
1. **CS-1 (CRITICAL):** `REC-02` signed intents do not commit to restore parameters and the restore path executes caller-supplied root binary/plist/data directory/backup; a valid signed intent can authorize arbitrary root execution/restoration, and action-id binding is missing at the library API.
2. **CS-2:** Local SELF-04/REC-01/REC-02 actions are replayable within 300s and lack durable receipts; audit occurs after destructive side effects.
3. **CS-3:** Project `experimental_tools` consent for unsandboxed `computer`/`run_script` is schema-only and bypassable at execution.
4. **CS-4 / CS-5:** Presence window-scoped controls are not actually enforced by the helper for type/key/scroll, and the Presence lock gate is fail-open/forgeable/stale/no-Accessibility-dependent. Presence is at best a best-effort privacy overlay and should not be sold or relied on as an enforcement boundary until redesigned.
5. **CS-6 / CS-7:** Key rotation crash recovery can destroy identity state, and history rollback/revocation enforcement is incomplete; key trust state is not yet robust for a root guardian.
6. **CS-8 / CS-9:** Daemon action idempotency has a concurrency race, and L4 restore failure handling can lose/leave data dir inconsistent without audit.

**What is in reasonable shape once those are fixed:**
- Ed25519 intent verification (schema/epoch/target/expiry/quorum/role binding) is implemented carefully (`intent.rs:232-345`).
- Daemon marker/attestation/quorum validation for the actions that reach it is careful (`custos_action.rs:633-945`), subject to history-generation and receipt-race fixes.
- Shell Seatbelt rendering is parameterized, argv-only runner avoids command injection, root layout checks use no-follow owner/mode checks, and backup ZIP restore rejects traversal/symlink entries with checksum validation.
- CustosGuard missing/invalid marker/policy handling fails closed; containment store transactions and indexes are sound; audit hash chains detect modification (but not truncation without CS-15 anchoring).

**Recommended release gate:** Close all CRITICAL/HIGH (CS-1 through CS-9), add the concrete tests in §5.2 (especially root-action replay/RC-02 parameter binding, experimental-tools execution, helper window-target enforcement, Presence stale/forgeability/re-check, key-rotation crash points, history rollback, concurrent action calls, and restore rollback), and rerun a focused threat-model review of root recovery, Presence trust boundaries, and computer-helper target enforcement before describing CUSTOS Advanced/L4 or Presence as production-grade security controls.
