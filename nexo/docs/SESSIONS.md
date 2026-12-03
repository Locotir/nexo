# Session storage

A session is an append-only JSON-lines log, rewritten atomically for rewind and history repair.
Messages, usage, goals and tool outputs remain available on resume. The Markdown export and the
curator sidecar are separate derived views; neither replaces the complete conversation.

## Safe snapshots and writes

A persistent `.transaction` sidecar is an operating-system file lock, distinct from the existing
process ownership marker. Readers take it while opening a snapshot; writers hold it across checking
the snapshot revision, tail recovery, appending, or replacing and reopening the log. It must not be
unlinked while a process could still use the session. A stale snapshot refuses to write: reopen it
instead of overwriting newer records. Append failures roll back partial bytes when possible and
successful appends are synced. Old cut lines are still skipped on load. Invalid tool-call/result
relationships are repaired in the stored history at resume, not repeatedly in each request view.

## Compact tool presentation

Tool-result text already lives in the user result message: `result_chars` on a `tool_output` line
references that text instead of writing it twice. Output text is retained independently whenever a
summary changes the result. Large presentation payloads (file contents, rendered tool cards) may
now use `display_deflate` on the output line: base64 of raw DEFLATE-compressed JSON for `ToolDisplay`.
The inline display becomes `plain`; the loader restores the full display before use. Compression
is lossless and only used when it saves space. It uses the already-locked `miniz_oxide` dependency.
Old inline displays remain readable. Older binaries ignore the new field and show a plain tool
card; use the updated binary to preserve the detailed card on a subsequent rewrite.

Message text stays plain JSON for search, curator input and exports. Rewind, fork and resume use
the restored display. No whole-session or curator-sidecar compression is done: changing those
random-access formats is deferred. New logs and existing logs rewritten by rewind or repair use
the compact display representation; files are not migrated automatically in the background.

## Context indicator

The last main request's input, including cache reads and writes, is restored from usage records
on resume. Side-model, curator and sub-agent usage contributes to cost, not the context indicator.
Retained history is not the size of the next curated request.
