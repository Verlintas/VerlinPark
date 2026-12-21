# ADR-0322: Verifier isolation sandbox

Status: Accepted  
Date: 2026-12-21

## Context

Verifier checks run in a detached checkout and already reject HEAD changes,
tracked edits, and untracked files after the run. The old shell context still
inherited the project shell policy, however. A Verifier could therefore use
project-permitted network, inspect the daemon user's HOME, start a durable
background process, or reuse test-cache evidence.

## Decision

The run loop marks every `AgentRole::Verifier` `ToolContext` as
verification-only. This mode:

- denies network and remote workspace access;
- enables the existing HOME/volume read jail and keeps the source project root
  in the denied secret roots;
- removes the Git branch grant and durable process supervisor;
- disables test-result cache reuse;
- preserves reads of the detached checkout, its private Git metadata, scratch,
  and the existing configured toolchain allowlist.

Verification clones use `git clone --no-hardlinks --dissociate`, so their object
database does not share mutable hardlinks with the source repository. Clone
setup cleanup reports a cleanup failure instead of silently swallowing it.

## Limits

This is still a same-user Seatbelt sandbox, not a separate OS account or VM.
System/toolchain reads remain available so normal tests can run, and shell
syntax is not a proof of all possible reads. The detached checkout and the
post-run full status/HEAD guard remain mandatory defense in depth. Verifier
tool-surface removals owned by other modules are unchanged.
