# ADR-0291: CUSTOS REC-02 verified restore (root-local, atomic swap)

- Status: Accepted (2026-12-16)
- Related: ADR-0247 (CUSTOS v2), ADR-0290 (REC-01), CUSTOS charter REC-02

## Context

The charter defines L4 `REC-02` (restore a verified backup into the data dir with
an atomic fresh-directory swap and preserve the corrupt original). The root
executor had no such action. `vp restore` already validates a v1 ZIP/ v2
repository and performs the data-directory restore offline; the missing piece was
the 2-of-3 root gate and atomic swap orchestration.

## Decision

Implement `REC-02` as a root-local action over the existing `vp restore`:

- `CUSTOS_ACTION_REC_02` maps to the `Daemon` target; `RootAction::Rec02` is a
  local action. A new `DAEMON_POSTCONDITION_RESTORE_SWAPPED` = `restore_swapped`.
- `apply_local_verified_restore` (2-of-3 intent) stops the daemon
  (`launchctl bootout`), renames the current data dir to
  `<data_dir>.corrupt-<unix>`, runs `<vp> restore --input <zip> --data-dir
  <fresh> --force` into a sibling `<data_dir>.restore-<unix>`, verifies
  `verlinpark.db` exists, `chown -R <owner_uid>` the restored tree, creates
  `logs/`, then atomically renames `<fresh>` into place and bootstraps/kickstarts
  the daemon. Any failure renames the corrupt original back and restarts it.
- `custos-executor apply --action REC-02 --daemon --backup-zip <zip>
  --vp-binary <vp> --plist <plist> --daemon-uid <uid> --confirm-restore --yes`
  and `custos-role sign --action REC-02` accept it.

## Limits

- Restores a **v1 ZIP** or a **v2 encrypted repository** (`--repository`,
  `--snapshot`, `--passphrase-file`, optional `--keyring-dir`). The wrapper
  carries the data dir's `backup-anchor.json` into the fresh directory before
  restoring, so `vp restore` still rejects an older generation; it never passes
  `--allow-rollback`. A v3 signed repository works through the same `vp restore`
  flags plus `--keyring-dir`, but was not separately drilled.
- The restore runs as root before `chown`; `launchctl asuser` does not change the
  uid, which is why ownership is corrected explicitly.
- Postcondition is `restore_swapped`; it does not prove application-level data
  correctness beyond `vp restore` validation and `verlinpark.db` presence.

## VM drill (2026-12-16)

Disposable `tart` macOS Sequoia VM: SELFTEST-01 82 checks; daemon LaunchAgent
for uid 501; a `demo` project and a v1 ZIP backup; 2-of-3 REC-02 applied as root
reported `applied` / `restore_swapped` (audit seq 4), preserved
`VerlinPark.corrupt-<ts>`, restarted the daemon (pid 1591 -> 1645), and
`vp ping`/`vp projects` confirmed the restored database still lists `demo`. The
drill found two defects the unit test missed: a root-owned restored tree (`asuser`
does not switch uid) and a missing `logs/` directory that made launchd exit 78
`EX_CONFIG`; both are fixed.

## v2 repository and anchor drill (2026-12-16)

The same disposable VM was used to validate the v2 encrypted-repository path:

- A v2 encrypted repository was created with a 0600 passphrase file (anchor
  generation 1). A REC-02 repository restore of snapshot seq 1 was applied as
  root (`applied` / `restore_swapped`, audit seq 3); the daemon restarted
  (pid 1103 -> 1288) and `vp ping` / `vp projects` showed the restored `demo`.
- A second backup produced generation 2. A REC-02 restore of the older seq 1
  snapshot was then **rejected** by the anchor:
  `backup rollback rejected: ... generation 1 is older than the local anchor
  generation 2 [BACKUP_ROLLBACK_DETECTED]`. The action failed closed, restored
  the corrupt original, restarted the daemon, and `vp ping` / `vp projects` still
  showed `demo`.
- Restoring the current seq 2 snapshot then succeeded again
  (`applied` / `restore_swapped`, pid -> 1544), with the corrupt originals
  preserved.

The anchor is `backup-anchor.json` in the data directory; the wrapper copies it
into the fresh directory before restoring so the renamed-away data dir cannot
hide it. It remains local state, not remote attestation.
