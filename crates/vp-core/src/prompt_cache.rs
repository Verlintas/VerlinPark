//! Cache-first prompt assembly and attribution.
//!
//! The runtime splits the system prompt into three deterministic sections:
//!
//! - `core`: role charter, security/output contract, and stable project
//!   conventions. Shared by every agent with the same role/profile/project.
//! - `project`: indexed source brief and skill catalog. Semi-stable; a source
//!   or skill edit invalidates this section without moving `core`.
//! - `volatile`: run context, objective, and the retrieved memory brief. It is
//!   always last and never receives an explicit cache breakpoint.
//!
//! This module contains no provider I/O. It owns hashes, breakpoint plans,
//! miss-reason attribution, savings math, and compaction cache generations so
//! the agent loop and protocol projections can share one deterministic model.

mod implementation;
pub use implementation::*;
