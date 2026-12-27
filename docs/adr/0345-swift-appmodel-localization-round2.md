# ADR-0345: Swift AppModel and CUSTOS Localization Round Two

- **Status:** Accepted
- **Date:** 2026-12-27
- **Scope:** macOS Swift client only

## Decision

Extract workspace browsing, project claim evidence, and approval-center behavior
from AppModel.swift into feature-scoped extension AppModel files. The extensions
retain existing state and RPC interfaces; no runtime behavior or authority
changes are intended.

Move newer CUSTOS receipt and project-policy user-facing strings through the
existing L10n lookup path, add English and Simplified Chinese resource entries,
and provide accessibility labels for principal refresh, filter, and action controls.

## Verification

Resource tests cover the newly localized CUSTOS keys in both supported languages.
Full app, browser-helper, and computer-helper test execution remains the final
validation gate for this round.

## Non-goals

This change does not modify CUSTOS camera, face recognition, presence locking, or
input-shield operational behavior.
