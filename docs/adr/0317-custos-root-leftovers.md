# ADR-0317: CUSTOS root and daemon security leftovers

- Status: Accepted
- Date: 2026-12-20

## Context

The follow-up review found a few gaps after the CUSTOS root action hardening:
empty `launchctl print` output was accepted by local recovery actions, root-side
daemon receipts were only checked for their envelope, and Presence had begun to
publish additive camera/model/enrollment health fields that the daemon did not
consume.

## Decision

- Local `SELF-04` and `REC-01` launchd postconditions require non-empty output,
  the exact requested service identity, and a running indicator or positive pid.
  A restart also requires a changed pid when a pre-restart pid was observed.
- The root daemon client binds a returned receipt to the requested action,
  intent, target hash, and session. The daemon action path already verifies the
  terminal status and action-specific postcondition before recording the root
  audit entry.
- Root discovery additionally rejects symlinked parent components. LaunchAgent
  status uses no-follow metadata, so a symlink at the installed plist path is
  never reported as installed.
- Presence consumes the additive `camera_ok`, `fail_closed`,
  `model_available`, and `enrolled` fields. A reported failure remains denied
  after Presence was observed. Explicit `off` and `paused` states remain a
  deliberate disable path. Missing additive fields remain compatible with old
  publishers.

## Remaining architectural limits

Daemon action receipts are authenticated by the loopback discovery bearer,
root-owned discovery path and signed install-key attestation. There is no
separate daemon signing key or challenge-response nonce protocol yet. A root
attacker can therefore forge a local daemon response after compromising the
root action process; closing that case requires a daemon-held signing key and a
key lifecycle/rotation protocol shared with the root executor.

The launchd checks do not independently prove the executable path or owner
reported by `launchctl print` matches the installed plist. The fixed labels,
root-owned install records, generated plist contents, and install-time service
checks provide the current boundary; full launchd program/owner attestation is
left for a macOS-specific implementation and VM evidence.

Markerless recovery remains an explicit exception: an install record without an
Advanced marker is reported as `AwaitingSelfTest` so an interrupted install can
be diagnosed and the signed SELFTEST path can be rerun. It does not grant the
Advanced tier or bypass the marker gate.
