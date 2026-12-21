//! Forge provider abstraction and Bitbucket Cloud pull-request creation.
//!
//! PR/MR creation used to be a GitHub/GitLab/Gitea CLI special case inside
//! `Engine::open_pull_request`. This module keeps those CLI providers behind one
//! small interface and adds an explicit Bitbucket Cloud REST provider.
//!
//! Design invariants:
//!
//! - Forge credentials come only from the daemon environment. They are never
//!   serialized, persisted, logged, or placed in an event/error payload.
//! - A pull request is reported as opened only after the provider returns a
//!   success status **and** a usable URL (or an API-issued id that lets us build
//!   the canonical URL).
//! - Bitbucket Server/Data Center is a typed non-goal. Only `bitbucket.org`
//!   Cloud origins are accepted.
//! - HTTP requests are bounded: explicit timeout, bounded body, same-origin
//!   redirects only, no automatic POST retry.
//! - Failures use the Q3 `FORGE_*` catalog codes and never contain secrets.

mod implementation;
pub use implementation::*;
