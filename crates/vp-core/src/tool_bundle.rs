//! Tool bundle partition, freeze, and canonical schema serialization.
//!
//! The tool schema prefix is the largest part of an agent's stable prompt. A
//! single role-wide list is simple, but it makes every trivial task pay for
//! orchestration, GUI, media, remote, and document tools that it cannot use.
//! This module partitions the advertised schemas into a small number of named
//! bundles and freezes the chosen one for the whole run.
//!
//! The bundle is an **advertisement and cache-prefix optimization**, not an
//! authorization boundary. Role/profile policy is still enforced at dispatch
//! in `agent.rs`; a tool that is absent from the bundle but present in the
//! role policy can be recovered through `tool_search` and executed manually.
//! That keeps the reduction safe while preventing per-turn schema churn.
//!
//! Two additional controls are opt-in and never change the historical default:
//!
//! - [`ToolCapabilities`] gates conditional surfaces (`mcp`, `remote_*`,
//!   archive/media, GUI helpers, web search, LSP, file-backed artifact
//!   publishing). The runtime passes the probed flags to
//!   `agent::schemas::tool_schemas_with_capabilities`; the legacy
//!   `tool_schemas` builder uses the permissive default so unrelated callers
//!   keep identical bytes.
//! - [`ToolBundleMode::LeaderOrchestrator`] selects the read-only Leader
//!   orchestration partition ([`LEADER_ORCHESTRATOR_TOOLS`]). The default
//!   [`select_bundle`] path still returns the existing `Leader` partition
//!   until the runtime opts in through [`select_bundle_with_mode`].
//!
//! Capability flags and the orchestrator mode affect **advertisement only**.
//! They never widen role policy, approvals, sandboxing, write scope, Verifier
//! or merge rules, and they never route a model.
//!
//! Canonicalization rules:
//!
//! - tools are sorted by name;
//! - the serialized fields are `name`, `description`, `parameters` in that
//!   order;
//! - parameter objects are recursively key-sorted;
//! - no session, worktree, agent, timestamp, or other run data is included.
//!
//! `bundle_hash` covers the selected built-in schemas and the selection
//! identity. `tools_hash` covers the final advertised list including dynamic
//! MCP schemas. Two runs of the same bundle with the same available schemas
//! therefore produce identical bytes and hashes.

mod implementation;
pub use implementation::*;
