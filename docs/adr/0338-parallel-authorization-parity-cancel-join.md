# ADR-0338: Parallel authorization parity and cancellation joins

## Status

Accepted

## Context

The bounded parallel tool path performs an admission preview before recording
effects and starting tool futures. That preview must preserve the same
execution restrictions as the sequential authorization path. In particular,
Verifier restrictions, CUSTOS safe mode, experimental-tool consent, task
contracts, and MCP pin trust must not be bypassed by batching.

Cancellation also cannot settle effect or run-journal state while a started
tool may still be running. Aborting an async task is not evidence that a
blocking subprocess has exited.

## Decision

Parallel admission fails closed for calls with role-sensitive or extra
execution authority. Verifier-only restricted surfaces and experimental tools
fall back to sequential authorization. CUSTOS daemon/project safe-mode checks
are applied before a parallel candidate is admitted. Contract-bound shell calls
use the sequential dispatcher so mutation accounting and commit/write caps are
identical to the ordinary path. Dynamic MCP calls remain excluded from the
parallel registry allowlist and use sequential MCP pin and contract checks.

Before execution, the parallel path re-evaluates persisted approval and
contract state. A changed or unavailable decision aborts the batch before any
tool starts. Cancellation signals each started tool through its preemption
token and joins all tasks before effect and journal settlement. Tool results
whose cancellation may have changed external or workspace state retain an
unknown-side-effect indication.

## Consequences

Some calls that could be read-only in a particular run execute sequentially.
This favors authorization parity over parallel throughput. Cancellation may
wait for a subprocess adapter to complete its bounded termination path; the
run does not record cleanup before that join completes.

## Verification

Regression coverage checks the parallel-safe registry set, tool deadline and
run cancellation behavior, subprocess-shaped cancellation join behavior,
approval-review accounting, and the runtime audit context suite.
