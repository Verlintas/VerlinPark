# ADR-0299: Swift client and Presence hardening

- Status: Accepted
- Date: 2026-12-16

## Context

The 2026-12-16 full code audit (`docs/audits/2026-12-16-full-code-audit/09-macos-swift-client.md`
and `07-custos-presence-security.md` CS-4) found several client-side safety gaps:
CUSTOS Presence failed open when the camera stopped delivering frames, enrollment
averaged every face in frame, Keychain replacement deleted the previous item
before adding a new one, state-file write failures were swallowed, enrollment
completion survived disable/pause, approval commands/URLs/queries were persisted
in UserDefaults and posted in notification bodies, session switches left the
old transcript in `events`, terminal/console open RPCs could attach an old PTY
to a new session, reconnect could race/duplicate connections or leave stale
`agent.info`, and the computer helper posted `type`/`key`/`scroll` to whichever
application was focused while ignoring the supplied window target.

## Decision

Harden the Swift client without changing the Rust daemon's authority model:

- **Presence camera liveness (SW-1/SW-8/SW-14):** `PresenceCamera` observes
  `AVCaptureSession.wasInterruptedNotification`,
  `interruptionEndedNotification`, `runtimeErrorNotification`, and
  `AVCaptureDevice.wasDisconnectedNotification`, tracks the last delivered
  sample buffer under a lock, and guards callbacks under a lock. Frames/errors
  flow through `AsyncStream` with `.bufferingNewest(1)` to a single MainActor
  consumer. A watchdog fails closed when no frame arrives (8 s startup grace,
  3 s while active). Camera failures transition to `unavailable` with
  `failClosedActive = true`, stop enrollment/camera, keep the heartbeat alive,
  and publish `locked: true` plus additive `camera_ok`, `fail_closed`, and
  `last_frame_at` fields. State writes throw/surface `stateWriteError`, show
  status, and retry every second instead of swallowing `try?`.
- **Presence enrollment (SW-3/SW-7/SW-9):** enrollment accepts exactly one
  detected face per frame; multi-face frames clear samples and report a visible
  error. The enrollment task is stored and cancelled/reset by disable, pause,
  and cancellation; `finishEnrollment` refuses to save unless `state == .active`
  and only starts the heartbeat for an active state. Keychain replacement uses
  atomic `SecItemUpdate` with `SecItemAdd` fallback (no delete-before-add), and
  legacy embedding decoding checks 4-byte alignment and copies bytes safely.
- **Presence data path and observability (SW-15/SW-16/SW-21/SW-22/SW-28):**
  Presence uses the shared `CustosPaths.dataDirectory()`; camera/accessibility
  permission state and `inputShieldActive` are observable and refreshed via
  `refreshCameraAuthorization()` and app activation notifications; unlock
  attempts are single-flight; the face embedder retries model loading with a
  bounded negative-result cache and reload hook; clearing faces publishes state.
- **Session transcript isolation (SW-2):** `selectSession` synchronously clears
  `events` and related selection state; `mergeEvents` keys by `(sessionId, seq)`
  and filters to the target session; `refreshPlanTaskStatuses` and
  `SessionChatView` filter by session.
- **Terminal/console races (SW-5/SW-20):** selection changes bump terminal/console
  generations and detach local state synchronously, closing the old daemon IDs
  best-effort. Every open/poll/close/input path carries session/generation
  checks across awaits; a stale open response closes its newly-opened terminal
  or console; a failed close clears local state; trimmed terminal data is
  rebased to zero-based `Data`.
- **Reconnect state machine (SW-6/SW-10/SW-11/SW-12/SW-37):** `connectIfNeeded`
  is single-flight through a stored connect task; the disconnect handler is
  installed before `core.connect`, the client exposes `connectionIsEstablished`,
  `agentInfo` is cleared before connecting and an `agent.info` failure fails the
  connection instead of being swallowed; reconnect tasks use a generation so a
  cancelled task cannot clear a newer handle. `createSession` treats create
  success as authoritative and only warns when the follow-up list fails.
  `addProject`/`removeProject` use the full `selectProject` reset path.
  Connection-class `CoreError`s while connected transition to failed and
  schedule reconnect.
- **Approval/notification privacy and delivery (SW-4/SW-13/SW-23):** approval
  notices persist only tool, agent, risk, and a redacted target (URL host or
  path basename); commands/queries/full URLs/paths are never copied.
  Historical approval notice details are scrubbed on load. Notification banners
  for approvals show a generic review prompt instead of the detail. Persisted
  inline Approve/Deny decisions and pending session opens are replayed after
  connect; notification categories are registered once.
- **Projection/model safety (SW-17/SW-18/SW-19/SW-29):** socket timeouts convert
  fractional seconds to `timeval.tv_usec`, check `setsockopt`, and enforce the
  1 MiB cap before returning a line. `AgentInfo` decodes optional `max_turns`,
  `agent.configure` preserves `max_turns` and an existing context window unless
  the UI supplies a value; `Dictionary(uniqueKeysWithValues:)` in client
  projections is replaced with `uniquingKeysWith`; `ProgramMilestoneCounts.empty`
  no longer uses `try!`.
- **Computer helper target enforcement (CS-4):** `InputTarget` is parsed by
  `TypeSpec`, `ScrollSpec`, and `KeySpec.parse`; `type`/`scroll` require a `ref`
  or explicit target and `key` requires an explicit target. The helper resolves
  and raises the target window/app, waits boundedly for it to become frontmost,
  validates supplied pid/bundle/window against the resolved target and
  frontmost application (`TARGET_MISMATCH`/`TARGET_NOT_FOCUSED`/`TARGET_NOT_FOUND`),
  rechecks before posting, and includes the resolved target in results. Pure
  binding validation lives in `ComputerCore` and is unit-tested.

Build hardening (`SWIFT_STRICT_CONCURRENCY`, hardened runtime/signing) is not
changed in this round; the existing pinned `Package.resolved` remains the
dependency record.

## Consequences

The daemon continues to enforce pairing/contract/sandbox/Verifier gates, and
Presence locks now fail closed on camera failure with additive state fields.
Daemon-side `presence.rs` should continue to fail closed on stale/unavailable
Presence and may consume `camera_ok`/`fail_closed`; daemon-side `computer.rs`
should require/validate explicit target parameters for `type`/`key`/`scroll`
and not treat an arbitrary `window_id` as sufficient for Presence-locked
scoping without helper-side target enforcement. Remaining audit items not
addressed here (strict concurrency/signing/notarization, localization copy,
some low-severity state/UI polish, and a full fake-transport test seam for
AppModel) remain open and must not be described as solved.
