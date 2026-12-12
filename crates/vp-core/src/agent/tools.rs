use super::*;

mod artifacts;
mod coordination;
mod discovery;
mod effects;
mod integrations;
mod plan_revision;
mod timer;

// Flat sibling visibility, unchanged from the pre-split single module. The
// agent parent glob-imports this module, so these re-exports keep the existing
// `crate::agent::...` call sites working without widening any API.
pub(super) use artifacts::*;
pub(super) use coordination::*;
pub(super) use discovery::*;
pub(super) use effects::*;
pub(super) use integrations::*;
pub(super) use plan_revision::*;
pub(super) use timer::*;
