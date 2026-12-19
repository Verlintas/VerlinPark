# ADR-0315: Merge and verifier audit leftovers

Status: Accepted

## Context

Integration commands and Verifier checks execute through the normal shell
Seatbelt path, but merge operations historically omitted their session/agent
attribution and used a fixed timeout. Verifier runs use a detached clone and a
tracked/untracked/HEAD guard, but shell and `run_project_task` still need to
remain available for test execution.

## Decision

Merge-queue integration commands carry the owning session, agent, and task
identifiers and use the daemon process supervisor. Their timeout is bounded by
a 900-second hard cap and, when an active preemption token has a deadline, by
the remaining session deadline. In the normal Worker → Integrator path the
Worker's run token has already ended, so persisted session/task cancellation is
observed at the integration boundary after the shell command; token-driven
mid-command cancellation requires a future operation-control handoff. Existing
rollback and postcondition checks are unchanged.

Verifier runs continue to use a detached clone and the existing post-run
HEAD/tracked/untracked guard. The remaining shell read-authority restriction
requires changing the shared run-loop ToolContext construction, which is
outside this change's file ownership. The strongest safe boundary available
without that shared change is the clone plus post-run guard; it does not stop
Verifier shell code from reading daemon-user files or using project-permitted
network. This remains open for a separately owned change. Even with the
project's optional home/volume read jail enabled, the current Seatbelt policy
allows system paths and configured toolchains for test execution, so it is
not a complete OS-level read-only or capability sandbox.

Remote temporary refs and worktrees remain protected when their age cannot be
proven, when refs are packed/ambiguous, or when a retryable queue row owns
them. Successful integrations prune their imported ref and report cleanup
failure rather than claiming complete cleanup; the orphan sweeper handles
leftovers after the configured threshold.
