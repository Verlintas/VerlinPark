//! S8 portable team templates / team charter export, validation, preview, and
//! import.
//!
//! A template travels as structure, rules, conventions, budget suggestions,
//! explicit model role bindings, tool-policy references, and skill references.
//! It never contains an agent identity, a session, a message, project memory,
//! an inbox row, a worktree, a branch, a commit, tool output, performance
//! evidence, an MCP schema/pin, a provider key, an absolute path, a repository
//! URL, or a secret.
//!
//! Import is two-stage. Preview is read-only. Apply requires explicit approval,
//! stores a content-addressed template and an apply link, and creates only
//! **pending S6 hire requests**. It never creates an identity, approves a hire,
//! overwrites an existing identity or Leader, widens a budget, changes an
//! approval/sandbox/MCP/Verifier/Integrator policy, or selects a model route.

mod implementation;
pub use implementation::*;
