# ADR-0288: CUSTOS Presence privacy guard

- Status: Accepted
- Date: 2026-12-15

## Context

The owner wants a local anti-shoulder-surfing guard: while working in public or
shared spaces, an unauthorized face looking at the screen should cover the
display, while the Agent continues working behind the screen. System lock is a
poor fit: its API is not a stable public contract, it can suspend or disturb
running apps, and its unlock path adds 1–3 seconds of friction.

The guard is a privacy screen, not a hardened security boundary. It must fail
honestly: it cannot stop a determined local attacker from killing the helper,
covering the camera, or using a photo. It must not use face recognition to
unlock, and an authorized face must never authorize an unknown face.

## Decision

Add **CUSTOS Presence** as a CUSTOS Advanced module. It is a menu-bar helper
surface, not part of the observe-only `custosd` core.

### Detection and lock

- Front camera at low resolution/frame rate; local Vision face detection plus a
  local feature embedding for the enrolled owner. No cloud call, no raw image
  upload.
- **Any unknown face** for about one second locks the display. An authorized
  face does not suppress an unknown face; owner + unknown still locks.
- A menu-bar Custos menu exposes enable, pause 15 minutes, pause 1 hour,
  disable, enroll owner, and a lock-screen preview. A separate **CUSTOS
  Presence** setup window (opened from the Custos menu) shows camera
  authorization, owner enrollment, protection state, the same controls, and the
  privacy boundaries. It is never part of the sealed CUSTOS instrument window.
- Pause/disable/enroll require Touch ID or password (`LAContext`
  `deviceOwnerAuthentication`). The camera indicator remains visible while the
  camera runs.

### Lock surface

- One borderless black window per screen at `.screenSaver` level, joining all
  Spaces and full-screen apps. The underlying screen is not shown.
- Pure red on pure black: `UNAUTHORIZED`, `未授权访问`, lock time, and an
  optional low-resolution red/black pixelated crop of the largest unknown face.
- The crop is kept in memory only, never written to disk, and is dropped on
  unlock. No continuous recording. No network.
- Unlock uses Touch ID/password only. Face detection never unlocks.
- Running apps, builds, downloads, and background audio are not paused.

### Agent behind the lock (implemented gate)

Presence publishes a heartbeat state file at `run/presence.json` (0600, schema
`verlinpark.custos_presence/v1`). The `computer` tool reads it and, while
locked, returns `PRESENCE_LOCKED` unless the action is window-scoped: a window
snapshot/screenshot with `window_id`, window/ref input, or a bundle/pid-scoped
window list. Full-screen screenshots, global points without a window, focus,
launch, quit, and desktop/app enumeration are refused. The gate never unlocks or
pauses Presence.

- The lock covers the physical display and captures physical input; it does not
  stop Agent work.
- In the locked state, `computer`/`browser` may continue only in
  **window-scoped** mode: capture a specific window (ScreenCaptureKit
  `desktopIndependentWindow`), use AX snapshots/actions, and post synthetic
  input to the target PID (`CGEventPostToPid`).
- Full-screen/desktop screenshots, global-coordinate clicks, app activation,
  menu bar/Dock/Mission Control, unlock, and pause are refused while locked.
  Unsupported actions return typed errors rather than clicking through the
  overlay.
- Window capture and synthetic input are best-effort: minimized windows,
  full-screen games, DRM/Secure Input, and apps that reject synthetic events
  may fail; the helper reports that instead of pretending success.

### Persistence

- Only the owner's feature embedding is persisted, in the login Keychain. No
  raw enrollment images. No long-term incident images.

## Non-goals

- Not a system lock, kiosk mode, or defense against a determined local
  attacker; the helper can be killed and the camera covered.
- Not liveness-proof against photos/video without depth or a challenge.
- Not a replacement for FileVault, screen locking on walk-away, or device
  management.
- No face unlock, no remote/cloud face service, no continuous video retention.
- No guarantee that every app accepts synthetic input while its window is
  occluded.
- CUSTOS Advanced L4 (REC-01/REC-02) is separate and still requires the
  disposable-VM decision.

## Consequences

- Presence is a V1 Advanced feature with explicit privacy boundaries.
- The `gui` lease learns a `presence_locked` state and a window-scoped mode;
  this is an additive protocol change, not a bypass of approvals/contracts.
- Tests must cover: owner-only no lock, unknown after ~1s, owner+unknown still
  locks, no face unlock, Touch ID/password fallback, multi-screen coverage,
  memory-only incident image deleted on unlock, camera-busy/permission-denied
  states, and window-scoped Agent actions with the overlay present.

## Implementation update (2026-12-16)

Live validation changed several implementation choices:

- The lock surface is now **pure AppKit** (`NSPanel`-style borderless
  `NSWindow` + `NSStackView`), not a SwiftUI `NSHostingView`. The earlier
  SwiftUI overlay crashed the main window's view graph (a `swift_getObjectType`
  use-after-free in `RootView.inspectorBinding`) on lock; moving the overlay out
  of the SwiftUI graph removed the crash.
- `NSApplication.presentationOptions` (kiosk mode) is **not** used: setting it
  crashed the app on this macOS. It would also not block Mission Control/Space
  swipes anyway.
- Escape inputs are swallowed by a `CGEventTap` at `.cgSessionEventTap` while
  locked: the private DockSwipe gesture events (type 29/30, field 110 == 23,
  axis 1/2/3) for Spaces / Mission Control / pinch, `Cmd+Tab`/`Cmd+`` /`Cmd+Q/H`/
  `Cmd+Space`/`Cmd+M`/`Cmd+Option+Esc`, `F3`, `Ctrl+arrow`, and continuous
  horizontal scroll. This needs the Accessibility TCC grant; the tap can only
  stop the person at the keyboard, not a determined local attacker.
- The camera preset is `.high` (the earlier `.low`/192x144 made face detection
  and feature prints unreliable, which looked like "never triggers").
- Unlock uses the public `LocalAuthenticationEmbeddedUI`
  `LAAuthenticationView` embedded in the overlay with
  `.deviceOwnerAuthenticationWithBiometrics`; a match no longer raises the
  system Touch ID/password alert. `localizedFallbackTitle = ""` hides the
  password button on the remaining dialog paths (enroll/pause/disable/preview).
- The overlay no longer has a bottom `UNLOCK` button: it arms Touch ID
  automatically on lock, and a click anywhere on the overlay re-arms it after a
  cancel. `canJoinAllSpaces` windows are re-asserted on
  `activeSpaceDidChangeNotification` as defense in depth.
- Because the lock overlay covers the screen, the operator cannot read the
  CHAT/other apps while it is up; unlocking still requires Touch ID (the
  fingerprint sensor is not an input event, so the tap does not block it).

### Real face-embedding replacement (2026-12-16)

The generic `VNGenerateImageFeaturePrint` descriptor was replaced with a real
ArcFace-family face embedding: Apple exposes no public face-identity API, and
the generic descriptor is not identity-capable (owner 0.92–0.98 vs another
person 0.66–0.91 overlapped, so tuning could not separate them).

- Detection: `VNDetectFaceLandmarksRequest` (revision 3).
- Alignment: roll-corrected square face crop (20% padding) scaled to 112x112.
- Embedding: a local CoreML ArcFace-R100 model (Apache-2.0, ~48 MB int8 / ~110 MB
  fp16) run via `VNCoreMLRequest`; 512-D output, L2-normalised. Loaded from the
  app bundle, `<data_dir>/models`, or
  `~/Library/Application Support/VerlinPark/models`.
  `scripts/fetch-face-model.sh` downloads it from the hf-mirror mirror and
  compiles it. If missing, Presence reports the model unavailable and face
  recognition is disabled (Touch ID still unlocks).
- Matching: cosine vs a 512-D average of enrolled frames; default threshold
  0.40, calibrated locally from the live MATCH diagnostic. The owner embedding
  moved to an `owner-embedding-v2` Keychain account, so the old descriptor
  enrollment is ignored and the owner re-enrolls once.
- Incident capture: every face classified unknown is captured (largest first,
  up to four) as a 128x128, per-face auto-contrast, four-level red/black image
  and shown side by side as `SUBJECT 01..04`. The owner is no longer captured
  when a stranger triggers the lock.

This is still a privacy guard: RGB-only liveness cannot stop a video/deepfake, so
Touch ID remains the security gate and the face lock is a convenience.
