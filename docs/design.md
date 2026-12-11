# supercompactor design

How supercompactor works, as built. The code wins any disagreement, and a PR
that changes what's described here updates it. For the design as a whole,
including the parts not yet built, see the proposal, [0001](issues/0001.md).

## Records

A record (`supercompactor.Record`) is one JSON object:

| Field | |
| --- | --- |
| `time` | UTC, to the second, such as `2026-12-01T14:02:10Z`. `append` fills in now. |
| `subject` | Letters, digits, `_` and `-`, up to 64; it names a directory. |
| `type` | `summary`, `decision`, `needs_user`, `needs_orchestrator` or `topic_dormant`. |
| `topic` | A snake_case slug, up to 64. |
| `title`, `text`, `audience` | Non-empty strings. |
| `status` | Optional string. |
| `links` | Optional list of strings. |
| `continues`, `related` | Optional slug, and list of slugs. |
| `source` | Optional: `transcript`, and optionally `first` and `last`. |
| `as_of` | Optional, a time like `time` and not after it. |
| `backfill` | Optional, `true` for a record written while catching up. |
| `proposed_type` | Optional, on a `summary` only, and not an existing type. |
| `action` | Optional, on a `needs_*` record only: one non-empty line. |
| `blocking` | Optional, on a `needs_*` record only: `false` when the ask blocks nothing; absent when unknown. |
| `refused` | Optional, on a `needs_*` record only: one non-empty line, the tool call a permission check refused, which waits on the user's approval. |

A record keeps fields it doesn't know, and `to_json` leaves out optional fields
that aren't set.

`refused` is copied from transcript text, which isn't trusted. A reader shows
it and sends the user to the subject's own session to approve the pending
request there; it never runs or replays the recorded string.

## The stream

`supercompactor.Store` is the driver interface: `append` a batch and get the
cursor after it, `read` every record after a cursor, list `subjects`, and read
one subject's `records`. A cursor is opaque to readers.

### The git driver

`GitStore` keeps the stream in a local git repo:
- **Layout:** `<subject>/log.jsonl`, one record per line. Other files in the
  repo are ignored.
- **Isolation:** git runs on the store's own `.git` and work tree, ignoring any
  enclosing repo and the environment variables that would point it elsewhere. A
  path without a `.git` directory isn't a store.
- **Append:** one commit per batch, whose message lists each record as
  `<subject>: <type> <topic>`, separated by `; `. A backfilled record reads
  `<subject>: backfill <type> <topic>`, and a repeated ask
  `<subject>: still <type> <topic>`. A log whose committed content doesn't end
  in a newline is refused.
- **Repeated asks:** a live `needs_*` record repeats an ask when its topic's
  latest record, by when it happened, backfilled ones included, committed or
  earlier in the batch, is a live record of the same type. Any other live
  `needs_*` record is a new ask: a topic entering a wait, switching between
  `needs_user` and `needs_orchestrator`, or picking a wait up after a
  catch-up. Only subjects with a live `needs_*` record in the batch are read
  for this, and a log that can't be read is logged and its asks count as new.
- **Asks:** `refs/heads/needs` is a chain of its own, with one commit for each
  batch on `main` with a new ask. Each has an empty tree, a subject listing the
  batch's new asks, and a `Main: <commit>` line naming the batch's commit on
  `main`, so a reader waiting on the ref sees one new commit per new ask. A chain continued from a ref
  in the previous form runs on into `main`'s history below the switch, so a
  reader tells asks by their `Main:` line.
  - After each append, the chain gains a commit for every such batch after the
    one its tip names, so a crash between the two heals at the next append.
    A failure is logged as a warning rather than failing the append, whose
    records have landed.
  - The `Main:` line is read from the commit body directly, whatever the
    user's trailer config. A tip without one is taken as a commit on `main`
    and continued from. With no tip, or one that names a commit outside
    `main`'s history, only the latest ask is added.
- **Concurrency:** appends hold an `flock` on `supercompactor.lock` in the git
  directory for the whole append, from writing the logs to extending the
  chain, so writers wait for each other.
- **Recovery,** under the lock: an `index.lock`, `main.lock` or `needs.lock`
  older than a minute is taken to be a dead writer's and removed, and
  uncommitted changes to the logs being written, such as a partial line, are
  undone.
- **Read:** the cursor is a commit. Reading after it lists the lines each later
  commit added to a log, in commit order, splitting on `\n` only. A cursor that
  isn't in `HEAD`'s history, a commit that removed a line, or a line that isn't
  a JSON object is an error.
- **Commits** skip hooks and signing, since nobody is there to answer a prompt,
  and logs are added even if an excludes pattern matches them.

## Snapshots

A subject's snapshot is built from its records. A topic's latest record, by
when what it describes happened (`as_of`, or else `time`, with ties going to
the later append), decides the topic's state: `needs_user`,
`needs_orchestrator`, `dormant` (from `topic_dormant`), or `open` for any other
type. Topics are ordered the same way, most recent first. Records of an unknown type, or
that fail validation, are skipped and counted. A list of audience labels limits
the snapshot to topics whose latest record has one of them, so neither a
record's content nor the state it set reaches a broader view.

Markdown renders topics needing the user first, then the orchestrator, then
open ones, in full, and dormant ones as a list. A waiting topic's `action` is a
`**Action:** …` line under its title, ending `(not blocking)` when `blocking`
is `false`; with no action, that note stands alone. A `refused` call follows as
a `**Refused:**` line, in a code span. Topics whose latest record is backfilled
are listed last, apart, with their type, since they may be stale.

## The Claude Code adapter

`supercompactor.claude_code` reads sessions:
- **Session records** are found as `*/*/<session ID>.json` under the desktop
  app's `claude-code-sessions` directory (on macOS, in `~/Library/Application
  Support/Claude`). If there's more than one, such as after an account switch,
  the one with the latest `lastActivityAt` wins; one that can't be parsed, or
  whose transcript IDs aren't IDs, is skipped.
- **Transcripts** are found as `*/<ID>.jsonl` under `$CLAUDE_CONFIG_DIR/projects`
  (`~/.claude/projects` by default), the most recently modified if there's more
  than one. A session's transcripts are its `priorCliSessionIds` that still
  exist, then its `cliSessionId`.
- **Turns** are a condensed view of a session's transcripts after a message ID,
  which is looked up in each transcript, oldest first; the read goes on from
  there through the current one. Without a message ID, only the current
  transcript is read, unless a start time is given. A `--- transcript <ID> ---`
  line starts each transcript's part.
  - **A time range** keeps the messages within it, judged one by one, since a
    session's transcripts aren't always in time order: one moved into a
    session can hold older messages than the one it replaced. A start time
    without a message ID reads every transcript.
  - **A repeated message ID** is read once: a transcript can replay a span
    with the same IDs, so a read skips any ID it has already seen, and a
    cursor is always a message's first copy. A message with no offset on its
    time is taken as UTC.
  - **A size limit** ends the read once the next message would take the output
    past it, cut back to the last turn end if the read has one, and says
    there's more. The first message that prints anything is kept whatever its
    size.
  - Each prompt, reply, tool call and tool result is a line, including a
    prompt that arrives while a turn is running, which a transcript holds as a
    `queued_command` attachment. A reply is labelled `assistant`; a prompt by
    its origin's kind, or failing that its turn's: `user` for a human,
    `peer <name>` for another session's message, and the kind itself
    otherwise, such as `task-notification` or `scheduled`. A queued task
    notification with no origin is labelled `task-notification`, and a
    compaction summary `compacted`.
  - `<system-reminder>` text, meta prompts with no origin, other attachments,
    thinking, subagents' own messages and a last line still being written are
    left out.
  - Prompts, replies and subagents' results are cut to 4,000 characters, and
    other tool inputs and results to 300.
  - The cursor is the last message ID read.
- **Context** is how large a session's context was at its latest main-thread
  model request: the `input_tokens`, `cache_creation_input_tokens` and
  `cache_read_input_tokens` in the `usage` of the last main-thread reply that
  has one, in the current transcript only, since that's the one the session's
  next request continues. A reply Claude Code writes itself, whose `model` is
  `<synthetic>`, such as an API error, isn't a request. The transcript is read
  from its end, parsing only the lines that could hold a usage.

## Status

`supercompactor status` tells whether each subject's summarizer is keeping up.
It reads a directory holding a state directory per summarizer, named for its
subject, with its subject's session ID (`session`), its own session ID
(`summarizer`), its cursor (`cursor`) and its botwatch state file
(`state.yaml`). It shows the subjects with a state directory, so moving a
retired summarizer's directory out of `--states` drops it, and with `--all`
the store's other subjects too, reading them concurrently. For each:

- **watching:** whether a botwatch run on this machine holds the lock on the
  state file: from botwatch 0.12, the lock's sidecar, `state.yaml.lock`, names
  the host and process ID of the run holding it, and is cleared on release. A
  missing or cleared sidecar, or one naming another host or a process that has
  ended, isn't a watch. A sidecar that can't be read fails the command.
- **last turn end:** the latest main-thread turn end in the subject's
  transcripts; **cursor at,** when the message in `cursor` was written; and
  **oldest unread,** the oldest of the main-thread turn ends after it, in the
  order `turns` reads them: the transcripts oldest first, from the cursor
  message's first copy on, a replayed one counted once. Each transcript is read
  once, parsing only the lines that could be a turn end or the cursor message.
- **last record:** when the summarizer last wrote a record.
- **context:** the context of the summarizer's own session, the one in
  `summarizer`, as the adapter reads it; none, with a note, when it can't be
  read. Every request re-reads that context, so a summarizer is due to **roll**
  to a fresh session once it reaches `--roll-at` (200k tokens by default,
  given as `200k`, `1m` or a plain number). The text table shows it in
  thousands, such as `212k`, marked `212k roll` when it's due. Neither changes
  the state.
- **state,** the first that applies: `stopped` without a watch; `behind` when
  the oldest unread turn end is older than `--stale` (15 minutes by default),
  or, with no cursor or one that isn't found, the last turn end is; `unknown`
  when the files or transcripts to tell are missing; and `ok`, which includes a
  subject with no turn end yet. A note says why a state is `unknown`, and when
  there's no cursor, it isn't found, or there's no turn end yet.

## Waiting

`supercompactor claude-code wait` (`supercompactor._wait`) is a summarizer's
wait on its subject that sleeps through routine turns. It runs `botwatch run
--config STATE/watch.yaml --state STATE/state.yaml`, passing `--ack` on, with
the caller's stdin and stderr: the botwatch beside the running Python, as in
the same virtual environment, or else the one on `PATH`, unless `--botwatch`
names one. Cancelling it kills and reaps the run.

A wait on a transcript the subject has left would never wake, as when the
subject starts a new transcript or the state directory moves to a new subject
session. So before each run, and every minute during one, it checks the
config's `file` sources, comparing resolved paths: when one is a Claude Code
transcript and none is the session's current transcript, it ends the run and
exits 75 (`EX_TEMPFAIL`), naming that transcript, for the summarizer to wake
and re-arm. Events the ended run reported stay unacknowledged, so the next run
reports them again. A config with no transcript source, one it can't read, or a
session whose current transcript isn't on disk yet, isn't stale; any other
error in the check ends the wait with it.

A run's output is printed as it is and its exit status passed on, a signal's as
128 plus its number, unless `--skip` is given and the run ended normally,
printing events for a routine stretch:
- **The stretch** is the session's messages after the one in `STATE/cursor`,
  as `turns` reads them, up to the end of the transcripts.
- **It's routine** when it holds a main-thread turn end, no prompt labelled
  `user` or `peer …`, queued ones included, and no main-thread reply text
  that, stripped, `--skip` doesn't match in full. Tool calls, tool results and
  empty text don't count. A missing cursor, one that isn't found, or a session
  that can't be read makes it not routine.
- **Skipping it** writes its last turn end to `STATE/cursor`, through a
  temporary file and a rename, and runs botwatch again with `--ack` the `seq`
  of the last line printed. A turn still running after that turn end is judged
  again with what follows it.

The summarizer saves the cursor only while `wait` isn't running, so the two
don't write it at once.

## The command

`supercompactor` (`supercompactor._cli`):

| Command | |
| --- | --- |
| `init STORE` | Create a git store. |
| `append [--subject S]` | Append records from stdin as one batch; print the cursor. |
| `read [--since CURSOR] [--subject S]…` | Print `{"cursor", "record"}` lines. |
| `snapshot [--subject S]… [--audience A]… [--json]` | Render snapshots. |
| `claude-code transcript SESSION [--all]` | Print the current transcript's path, or all of them. |
| `claude-code turns SESSION [--after ID] [--from TIME] [--until TIME] [--max-chars N]` | Print the condensed turns, then `next: --after ID`; a read cut short says so first. |
| `claude-code wait SESSION --state STATE [--skip REGEX] [--ack SEQ] [--botwatch PATH]` | Wait with botwatch as a summarizer does, sleeping through routine turns, and exit 75 once the config watches a transcript the subject has left. |
| `status [--states DIR] [--subject S… \| --all] [--stale DURATION] [--roll-at TOKENS] [--json]` | Show whether each subject's summarizer is keeping up, and whether it's due to roll to a fresh session. |

The store comes from `--store` or `$SUPERCOMPACTOR_STORE`, and the states
from `--states` or `$SUPERCOMPACTOR_STATES`. Exit status 2 means
a bad command line or input on stdin, and 1 that the store, a session or the
file system couldn't do what was asked; `claude-code wait` otherwise exits as
botwatch did, or 75 for a stale config.
