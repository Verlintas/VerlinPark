# ADR-0316: Provider, remote, and context leftovers, round two

Status: Accepted
Date: 2026-12-20

This slice adds a 30-second response bound around in-process Office document
parsing, rejects symlinks during media helper discovery (including explicit
`VERLINPARK_FFPROBE`/`VERLINPARK_FFMPEG` paths), and prevents a completed remote
operation ledger entry from being overwritten by a duplicate completion.

The Office ZIP/XML parsers remain in-process. Tokio cannot cancel an already
running `spawn_blocking` closure, so timeout stops waiting and discards its
result; it does not terminate parser CPU work. PDF extraction and metadata
parsing also remain in-process and their timed-out blocking closure can finish
in the background. External media helpers keep their existing process-group,
output, and timeout bounds. This ADR does not claim a full parser sandbox.

Provider/cache epoch/checkpoint replay policy, MCP/ACP body-reader coverage,
ACP probe interoperability and the remaining remote ledger durability concerns
remain outside this local slice and are not claimed fixed here.
