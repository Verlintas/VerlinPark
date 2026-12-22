# ADR-0335: Durable remote import and merge drainer fences

Status: Accepted
Date: 2026-12-22

Remote bundle import now owns a durable, expiring operation row before writing
its imported Git ref. The row is updated with the ref and worktree identity and
is removed after queue enqueue or on normal error/drop cleanup. Orphan sweeping
protects artifacts recorded by non-expired operation rows; expired rows no
longer grant protection and startup needs no special cleanup beyond this TTL
recovery. The queue row assumes protection after the operation row is released.

Stale merge queue retries use an atomic SQLite claim keyed by queue entry and
attempt, with an owner, opaque token, and expiry. Concurrent drainers can only
prepare/retry after one wins the claim. Release is owner/token fenced and an
expired claim can be replaced. This is same-database coordination; it is not a
cross-host consensus protocol. Existing `VERLINPARK_SQLITE_SYNCHRONOUS`
validation and NORMAL/FULL behavior are unchanged.
