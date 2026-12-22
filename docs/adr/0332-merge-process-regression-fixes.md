# ADR-0332: Fenced merge settlement and verified process-stop recovery

## Status

Accepted — 2026-12-22

## Context

Regression review RG-M1 found that a stale Integrator could write `failed` over
a replacement attempt. RG-M2 found that crash reattach treated a durable stop
request marker as proof that the child observed the requested signal.

## Decision

Integrator status settlement uses compare-and-set on the queue attempt and the
status observed by that Integrator. A failed compare-and-set emits
`merge_queue.reconciliation_required` and leaves the newer owner's row
untouched. Unfenced operator/recovery APIs remain available for explicit
administrative transitions.

After daemon restart, a stop marker is evidence of a request only. If the
process disappears without persisted matching signal observation, reattach
records `unknown` and retains the marker for reconciliation. The live child
monitor continues to record `stopped` only when its observed exit signal
matches the requested signal.

Integrator integration commands continue to use the bounded Seatbelt shell
runner with process-group cleanup and cancellation polling. The
`process_supervisor` field in the tool context supplies attribution and shared
policy plumbing; it does not make the foreground integration child a durable
`ProcessSupervisor` row. ADR-0315's stronger wording is not relied upon.

## Consequences

Replacement attempts cannot be overwritten by stale terminal writes, but a
CAS miss requires normal operator/reconciliation handling. Crash recovery no
longer claims an unverified stop as an operator stop. Durable active-operation
ownership for the remote import/ref-to-queue interval and durable drainer
claims remain follow-up work outside this ADR's owned store/schema boundary.
