# ADR-0287: Capability-first bounds for authoritative text

- Status: Accepted
- Date: 2026-12-12

## Context

A live Verifier failed a task because three legitimate `submit_verdict`
summaries (3,389 / 2,449 / 2,113 characters) exceeded a 2,000-character schema
bound. The bound rejected the call before dispatch, the retry loop tripped, and
the task failed. The same pattern existed across agent output: 48 KiB
`write_file`, 300-character acceptance items, 2,000-character coordination
messages, 4,000-byte delegation briefs (with silent instruction drops), 2,000
character scoped memory, 20,000-byte mailbox bodies, 32 KiB structured tool
results, and pre-spill truncation in HTTP/Git/integration output.

These are quality/cost limits applied to authoritative content. They should not
decide whether legitimate work can be expressed.

## Decision

1. Authoritative operator/agent text gets a single pathological guard:
   `AUTHORITATIVE_TEXT_MAX_CHARS = 1_000_000` and
   `AUTHORITATIVE_TEXT_MAX_BYTES = 8 MiB`.
2. Below the guard, the full value is preserved. Do not silently truncate a
   verdict, plan criterion, memory, mailbox message, delegation brief, prompt,
   steering/defer body, tool summary, delivery record, or evidence note.
3. Above the guard, return an explicit typed error naming the field and the
   pathological bound. Never fail by silently dropping content.
4. Display previews, list renderings, briefs, and provider-context shaping may
   stay short, but the full authoritative value must remain retrievable from its
   store (mailbox, artifact, memory, event, `read_tool_output`, paging).
5. A file or transport may keep a pathological byte guard. `write_file` is
   raised from 48 KiB to 8 MiB; `publish_artifact` text from 100 KB to 8 MiB;
   session goal/prompt admission from 32/64 KiB to 8 MiB; HTTP body, Git patch,
   script stdout, browser/computer input, remote write, workspace editor, and
   gate payload are raised to the same pathological class.
6. Task Inbox dispatch carries the complete operator instructions: the
   synthesized plan acceptance contains the full brief and the session goal is
   no longer a first-line preview.
7. `run_project_task` returns its spill `output_ref` in both text and structured
   output (fresh and cache-hit), so a 12 KB tail no longer hides the full test
   log.
8. Agent scoped memory, recall, plan/verification/integration memory, progress
   rounds, partial delivery, review packet, transcript export, claims, program
   text, and context checkpoints follow the same rule. Progress items/text,
   skill instructions/files, todo titles, Scout summaries, coordination
   ack/list text, and supervisor review reasons are preserved to the same
   guard rather than cut to 200/1k/6k/240-character previews.
9. Downstream layers are aligned with the guard: inline artifacts 8 MiB, Task
   Inbox instructions 1M, legacy project memory 1M, project inbox `body` 1M,
   gate resolve/cancel notes 1M, memory-conflict notes 1M, erasure reasons 1M,
   program cancellation/milestone reasons 1M, preemption reasons 1M, and the
   durable run-journal result 1M.
10. Prompt sections remain context-shaped: a session goal or task objective
    above the 64 KiB prompt-section budget is clamped with a visible
    `full value remains stored` marker instead of failing every provider call.
    The full stored value is unchanged and remains the authority.

`submit_verdict` now accepts up to 1,000,000 characters and preserves the full
summary. Missing/empty summaries still fail. `effect_reconcile` evidence notes
are stored in full up to the guard.

## Limits

- The 1,000,000-character / 8 MiB guards are hard limits; a pathological
  payload above them still fails explicitly.
- Some display or prompt digests deliberately remain short (for example the
  420-character memory brief item, 500-character mailbox digest, 300-character
  coordination list preview); the full value is available through its direct
  read surface.
- Provider context windows, output-token limits, and context compaction still
  shape what one model call can see. This ADR does not promise unlimited prompt
  size or unlimited provider output.
- Structured tool payloads still have a 1 MB event bound and are not spilled;
  tool text has the existing spill/paging path.
- This was verified by unit/integration tests, not a live 1M-character provider
  call.

## Verification

- `submit_verdict`: a 50,000-character summary is preserved; 1,000,001 fails.
- Task Inbox plan acceptance and session goal contain instructions after line 1.
- Existing caps are raised through shared constants; tests that asserted low
  caps were updated to the pathological bounds.
- Full workspace: 5,205 Rust passed / 0 failed / 6 ignored; Swift 802.
