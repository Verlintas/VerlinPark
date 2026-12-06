# ADR-0278: Read-only recipe promotion preview

- Status: Accepted
- Date: 2026-12-07

## Context

`session.recipes` mines repeated tool sequences, but a candidate is only a
sequence of tool names. It is not a script, a capability, or a tool pack.
Automatic registration would widen authority without tests, sandboxing, or
operator review.

The next safe step is a deterministic preview that validates the names against
the configured built-in registry and states the promotion gates.

## Decision

Add `agent.recipe_preview` / `vp recipe-preview`:

- Accept 2–8 unique tool names (empty/duplicates are rejected or collapsed).
- For each name report `known` (present in the configured built-in
  `ToolRegistry`), `control` (delegation/ask/gate/report/artifact/control
  tools), and a bounded description.
- Status is `candidate` only when every name is a known non-control built-in;
  otherwise `blocked` with missing/control/unconfigured reasons.
- Return a fixed six-item checklist: sandboxed implementation, schema/effect/
  egress declaration, deterministic tests, shadow mode, operator approval, and
  version/provenance pinning with drift quarantine.
- Always set `auto_register: false` and `requires_operator_approval: true`.
- The route is read-only, allowed in safe mode, and never writes a file,
  registers a tool, calls a provider, or runs a candidate.

## Limits

- A candidate preview is not a capability or a security review.
- Dynamic MCP tools are not built-in registry entries and are blocked.
- The preview does not inspect an implementation because none exists yet; it
  cannot prove sandbox/effect/network behavior.
- No tool-pack schema, versioned registry, shadow runner, or promotion apply
  endpoint exists. A future ADR must define those before any registration.

## Verification

Covered by an AgentService test (known candidate, control tool blocked, unknown
tool blocked, fewer-than-two rejected), a daemon route test with an unconfigured
registry (blocked, non-automatic), and CLI parse/render tests. No provider or
write is involved.
