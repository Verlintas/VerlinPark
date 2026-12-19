# ADR-0311: CUSTOS and tool-surface audit leftovers

## Status

Accepted

## Context

The December 2026 security audit identified boundaries in legacy shell-policy
loading, shell read-jail exceptions, environment-provided toolchain paths,
fetch URL reporting, and CUSTOS action receipt replay.

## Decision

Legacy projects without a persisted shell policy use the hardened baseline:
network denied, home restricted, and the read jail enabled. The shell sandbox
does not allow SSH configuration or known-host files as toolchain exceptions.
Environment-provided toolchain paths are accepted only when they resolve under
the daemon user's home or a fixed system toolchain root. Fetch output reports
scheme, host, and path only; query and fragment values are excluded from both
human and structured success output. Replayed CUSTOS receipts must have an
applied terminal status and a non-empty successful postcondition.

## Limits

This slice does not make root local actions daemon-authenticated, does not add
launchd service health attestation, and does not change the macOS Presence UI
or helper target enforcement. Those boundaries remain documented audit work.
