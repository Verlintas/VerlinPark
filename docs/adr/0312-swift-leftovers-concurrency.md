# ADR-0312: Swift client leftover audit fixes and concurrency trial

- Status: Accepted
- Date: 2026-12-20

## Context

The remaining macOS client audit items SW-22 through SW-37 were reviewed after
ADR-0299 and ADR-0306. Most of the safety-critical Presence, transcript,
terminal, reconnect, notification privacy, and path fixes were already present.

## Decision

Close the safe residual client issues in the owned Swift surface: prevent
unbounded Custos and memory polling, make polling cancellation-aware, close the
daemon log handle and pass an explicit environment allowlist, preserve a valid
Dashboard selection on launch, honor onboarding cancellation, surface input
shield degradation, avoid arbitrary lock-overlay clicks starting authentication,
and classify timeout errors as connection health failures.

Presence remains explicitly opt-in across app launches. `start()` publishes an
off state and does not silently re-enable camera/TCC access; the UI must make
that state visible. The input shield remains a best-effort privacy guard rather
than a hardened boundary.

`SWIFT_STRICT_CONCURRENCY` remains `minimal` unless the targeted experiment
builds cleanly; this client still contains broad AppKit/AVFoundation callback
and legacy model isolation that requires a larger dedicated refactor.

## Consequences

The daemon receives only known runtime/configuration variables, so unrelated
GUI-process secrets are not inherited. A diagnostic poll stops promptly when
its model is released or stopped. The remaining AppModel monolith and full
strict-concurrency migration remain explicit follow-ups.
