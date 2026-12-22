# ADR-0331: Store and Backup Regression Fixes

## Status

Accepted

## Context

The 2026-12-22 regression review identified six persistence hardening gaps. A
v1 restore could replace the live data directory before preserved rollback
state was written, invalid SQLite synchronous configuration could mutate WAL
state before failing, imported sessions accepted unusable base commits and
could attach unrelated existing branches, source mutators were omitted from
manifest refresh, replay snapshots relied on one best-effort cleanup call, and
progress projection JSON corruption was silently converted to empty values.

## Decision

Preserved anchor files are staged in the extracted restore directory before
the directory swap. SQLite synchronous configuration is validated before any
mutating PRAGMA. Rehydration resolves `base_commit^{commit}` in the canonical
repository and an existing branch must contain that commit before attachment.
The manifest predicate covers the mutating `source.*` family while excluding
read, search, freshness, and status methods. Replay snapshot directories have
an RAII cleanup guard. Progress JSON projection fields are decoded through the
fail-closed stored-JSON helper with column context.

## Consequences

Restore failures during anchor staging leave the target untouched. Invalid
synchronous configuration has no WAL setup side effect. Imported worktrees
cannot be created from missing or non-commit objects and cannot silently use an
unrelated existing branch. Successful source mutations update the project
manifest. Panic and early-return paths attempt snapshot cleanup. Corrupt
progress rows surface errors to list and repair callers instead of being
treated as empty evidence.
