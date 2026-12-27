# ADR-0348: Store, search, and manifest edge hardening

- Status: Accepted
- Date: 2026-12-27

The store search regression coverage now checks that a substring-only hit is
retained when another result also matches the FTS prefix path. This protects
the merged FTS and LIKE search contract for mid-token matches.

Event mirror error markers remain until an explicit reconciliation operation
clears them. A later successful append does not prove that the event associated
with an earlier failed append was recovered.

The daemon manifest refresh predicate includes mutating model preset, MCP
server, ACP agent, and team-template replay operations. Read-only methods and
failed responses remain excluded.
