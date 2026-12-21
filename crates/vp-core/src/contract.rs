//! Task contracts and argument-level intent authorization.
//!
//! A [`TaskContract`] is derived from **trusted** inputs only: the
//! Leader-authored `PlanTask` (`write_scope`, `acceptance`, `kind`, `profile`),
//! the session goal, the role/profile tool policy, and the project
//! `ContractPolicy`. It is never derived from tool output, retrieved source
//! content, model prose, or MCP descriptions.
//!
//! The same typed contract has two uses:
//!
//! 1. **Runtime authorization.** [`authorize`] runs before the existing
//!    approval broker. It checks tool membership, argument paths, URLs,
//!    shell argument shape, MCP pin trust, and the optional mutation budget.
//!    It returns `Allow`, `Escalate`, or `Deny`; it never executes a tool and
//!    never auto-approves a Destructive, HostState, remote, MCP, sensitive GUI,
//!    or unknown-risk call.
//! 2. **Prompt capsule.** [`TaskContract::capsule`] renders a small,
//!    deterministic, content-addressed `session/contract` head section so the
//!    model sees the same scope the runtime enforces.
//!
//! A contract can only narrow the existing policy. Approval, Seatbelt, path
//! jail, write scope, Verifier, Integrator, capacity, and budget gates remain
//! unchanged. In `advisory` mode the decision is recorded but not enforced.
//!
//! The shell check in this module is deliberately bounded and syntactic. It is
//! not a shell parser and does not claim to prove that an arbitrary command is
//! safe; it only escalates obvious contradictions with the declared contract.

mod implementation;
pub use implementation::*;
