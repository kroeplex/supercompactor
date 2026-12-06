# supercompactor design

How supercompactor works, as built. The code wins any disagreement, and a PR
that changes what's described here updates it. For the design as a whole,
including the parts not yet built, see the proposal, [0001](issues/0001.md).

## Records

A record (`supercompactor.Record`) is one JSON object:

| Field | |
| --- | --- |
| `time` | UTC, to the second, such as `2026-12-01T14:02:10Z`. Defaults to now. |
| `subject` | Letters, digits, `_` and `-`, up to 64; it names a directory. |
| `type` | `summary`, `decision`, `needs_user`, `needs_orchestrator` or `topic_dormant`. |
| `topic` | A snake_case slug, up to 64. |
| `title`, `text`, `audience` | Non-empty strings. |
| `status` | Optional string. |
| `links` | Optional list of strings. |
| `continues`, `related` | Optional slug, and list of slugs. |
| `source` | Optional: `transcript`, and optionally `first` and `last`. |
| `proposed_type` | Optional, on a `summary` only, and not an existing type. |

A record keeps fields it doesn't know, and `to_json` leaves out optional fields
that aren't set.

## The stream

`supercompactor.Store` is the driver interface: `append` a batch and get the
cursor after it, `read` every record after a cursor, list `subjects`, and read
one subject's `records`. A cursor is opaque to readers.

### The git driver

`GitStore` keeps the stream in a local git repo:
- **Layout:** `<subject>/log.jsonl`, one record per line. Other files in the
  repo are ignored.
- **Append:** one commit per batch, whose subject line lists each record as
  `<subject>: <type> <topic>`, separated by `; `. A batch with a `needs_*`
  record also moves `refs/heads/needs` to its commit.
- **Concurrency:** appends hold an `flock` on `supercompactor.lock` in the git
  directory from writing to committing, so writers wait for each other. A
  writer first undoes any uncommitted change to the logs it writes, which can
  only be a crashed writer's.
- **Read:** the cursor is a commit. Reading after it lists the lines each later
  commit added to a log, in commit order. A cursor that isn't in `HEAD`'s
  history, or a commit that removed a line, is an error.
- **Commits** skip hooks and signing, since nobody is there to answer a prompt.

## Snapshots

A subject's snapshot is built from its records. The latest record on a topic
decides the topic's state: `needs_user`, `needs_orchestrator`, `dormant` (from
`topic_dormant`), or `open` for any other type. Records of an unknown type, or
that fail validation, are skipped and counted. A list of audience labels limits
the snapshot to records with one of them.

Markdown renders topics needing the user first, then the orchestrator, then
open ones, in full, and dormant ones as a list.

## The Claude Code adapter

`supercompactor.claude_code` reads sessions:
- **Session records** are found as `*/*/<session ID>.json` under the desktop
  app's `claude-code-sessions` directory (on macOS, in `~/Library/Application
  Support/Claude`). If there's more than one, such as after an account switch,
  the one with the latest `lastActivityAt` wins.
- **Transcripts** are found as `*/<ID>.jsonl` under `$CLAUDE_CONFIG_DIR/projects`
  (`~/.claude/projects` by default), the most recently modified if there's more
  than one. A session's transcripts are its `priorCliSessionIds` that still
  exist, then its `cliSessionId`.
- **Turns** are a condensed view of a transcript after a message ID: the main
  thread's prompts, replies, tool calls and tool results, one line each,
  labelled by who spoke (the user, or another session for a peer message).
  Prompts and replies are cut to 4,000 characters, and tool inputs and results
  to 300. Thinking and subagents' own messages are left out, and so is a last
  line still being written. The cursor is the last message ID read.

## The command

`supercompactor` (`supercompactor._cli`):

| Command | |
| --- | --- |
| `init STORE` | Create a git store. |
| `append [--subject S]` | Append records from stdin as one batch; print the cursor. |
| `read [--since CURSOR] [--subject S]…` | Print `{"cursor", "record"}` lines. |
| `snapshot [--subject S]… [--audience A]… [--json]` | Render snapshots. |
| `claude-code transcript SESSION [--all]` | Print the current transcript's path, or all of them. |
| `claude-code turns SESSION [--after ID]` | Print the condensed turns, then `next: --after ID`. |

The store comes from `--store` or `$SUPERCOMPACTOR_STORE`. Exit status 2 means
a bad command line or input, and 1 that the store or a session couldn't do
what was asked.
