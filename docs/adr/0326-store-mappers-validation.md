# ADR-0326: Fail-closed store mappers and manifest validation

Status: accepted

The SQLite store is a projection of event and manifest data, so malformed
stored JSON is corruption, not an optional value. Critical row mappers now
return a conversion error containing the column and logical field instead of
silently substituting an empty collection, `null`, or a default enum. This
keeps repair/rebuild/import callers fail-closed and makes the offending row
locatable from the query context.

Portable team-template records are validated before bundle import and manifest
rebuild. Validation covers the canonical body/hash, schema and bounded field
shape; record metadata and project links must agree with the body and current
project. This is structural validation only; it does not authorize a hire or
widen any local policy.

Manifest writes already use a private temporary file, `sync_all`, atomic rename,
and a best-effort directory sync. The default remains synchronous because this
is the critical project-state snapshot and the write is infrequent. SQLite
transaction durability and WAL checkpoint policy remain controlled by the
existing database configuration; the manifest is not a distributed or
power-loss proof. Future deployments may add an explicit durability profile,
but no environment switch is introduced here because silently weakening the
current manifest guarantee would be unsafe.
