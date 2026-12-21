# ADR-0324: Swift AppModel feature boundaries and localized operator surfaces

- Status: Accepted
- Date: 2026-12-21
- Scope: macOS Swift client

## Context

`AppModel.swift` is the client state coordinator and has grown large enough
that cohesive stateful features were difficult to review in one file. The
newer CUSTOS, Presence, and Manage Dash surfaces also contain dynamic labels
that are plain `String` values; those values do not automatically use
SwiftUI's localized-string lookup.

## Decision

Keep `AppModel` as the single observable client model and preserve its API, but
move cohesive implementation extensions into feature-scoped files. The
terminal/console/process lifecycle lives in `AppModel+TerminalConsole.swift`,
session event loading and transcript projections live in
`AppModel+Events.swift`, and notification persistence/routing lives in
`AppModel+Notices.swift`. These extensions use the existing model state and
`CoreClient`; they do not introduce a second state owner or change daemon
protocol behavior.

Dynamic Presence action labels use `L10n.t`, and newer CUSTOS/Manage Dash
controls expose explicit accessibility labels/values. English remains the
fallback, while Simplified Chinese is loaded from the existing
`zh-Hans.lproj` table and selected through the existing `LanguageStore` /
SwiftUI locale environment path.

## Testing and limits

Language metadata, session isolation, event projections, approval redaction,
and Presence state behavior remain unit-tested in `VerlinParkTests`. The
existing macOS unit-test target is preferred over a new UI-test target because
these changes are state/localization behavior and the repository's helper/UI
test setup already exercises the full app scheme. Manual VoiceOver and
real-camera/TCC smoke testing remain machine-dependent.
