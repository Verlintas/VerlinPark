//! Durable run journal and crash resume.
//!
//! A run is journaled before a provider request or tool invocation (intent)
//! and again after its outcome is durable (completion). The run/step/checkpoint
//! projections are rebuilt from events. Tool outcome rows are deliberately
//! operational: they make resume safe but are not replayed as authoritative
//! state, because a tool may have changed the world even though the daemon died
//! before committing the row.
//!
//! The exactly-once boundary is narrow and explicit:
//! - a provider call is never exactly-once; a completed response is only
//!   replayed when the assistant message itself was persisted;
//! - a completed write tool is hard-blocked by name + canonical input
//!   fingerprint within a resume lineage and returns the journaled result;
//!   the replay is journaled as its own completed row in the resuming attempt
//!   so a failure after the replay cannot cause a later attempt to execute the
//!   write again;
//! - shell/process/local_http outcomes are never assumed; an interrupted call
//!   is reported as unknown and the model must verify state;
//! - a durable external-gate wait ends the attempt as `deferred`, an explicit
//!   terminal run state that restart recovery and resume preflight both
//!   refuse. The gate continuation owns the next attempt;
//! - the opt-in `warm_on_resume` prompt-cache warm is a provider call outside
//!   this journal. It is documented as recoverable (a crash can re-pay for one
//!   warm for the same cache epoch) rather than duplicate-write-protected;
//! - tool outcomes are not rebuilt by replay/repair. Losing that table loses
//!   the duplicate-write gate for old runs, so the daemon fails closed on an
//!   unreadable journal before resuming a run.

mod implementation;
pub(crate) use implementation::*;
