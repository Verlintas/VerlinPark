# ADR-0334: Provider, context, and transport regression fixes

Status: accepted

The OpenAI-compatible stream parser treats a valid cumulative tool-argument
snapshot as a replacement for the current partial snapshot, while preserving
concatenation for ordinary argument deltas. Repeated complete JSON snapshots
are ignored, including snapshots differing only in surrounding whitespace.

The MCP SSE decoder bounds both serialized data bytes (including inter-line
separators) and the number of `data:` lines. This prevents zero-byte empty
lines from bypassing the event bound and growing the line vector without
limit.

Manual compaction resolves the current cache epoch from the latest canonical
prompt-prefix event before recording compaction telemetry. If no valid epoch
is available, the source is `unavailable` and the change flag is false rather
than treating missing telemetry as an epoch invalidation.

The SDK-facing ACP channel and cache-price reservations remain explicit open
follow-ups: ACP still uses the SDK's unbounded channel boundary, and budget
reservations retain the conservative highest-input-price fallback until a
provider cache forecast is available at reservation time.
