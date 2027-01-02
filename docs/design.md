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
| `type` | `summary`, `decision`, `needs_user`, `needs_orchestrator`, `topic_dormant`, `contaminated` or `holding`. A model writes any but `contaminated` and `holding`. A record stored as `flagged`, from before reasons, reads as `contaminated` with the reason `refusal`, its state `flagged` as `contaminated`, its `refusals` as `evidence`, and its topic as the reason's. |
| `topic` | A snake_case slug, up to 64. |
| `title`, `text`, `audience` | Non-empty strings. |
| `status` | Optional string. |
| `links` | Optional list of strings. |
| `continues`, `related` | Optional slug, and list of slugs. |
| `source` | Optional: `transcript`, and optionally `first` and `last`; from `drive`, also `after` and `end`, its window's cursors, and `session`, the session it read. |
| `as_of` | Optional, a time like `time` and not after it. |
| `backfill` | Optional, `true` for a record written while catching up. |
| `proposed_type` | Optional, on a `summary` only, and not an existing type. |
| `action` | Optional, on a `needs_*` record only: one non-empty line. |
| `blocking` | Optional, on a `needs_*` record only: `false` when the ask blocks nothing; absent when unknown. |
| `refused` | Optional, on a `needs_*` record only: one non-empty line, the tool call a permission check refused, which waits on the user's approval. |
| `session`, `reason`, `state` | On a `contaminated` record, and only there: the session it's about, the reason it's for, such as `refusal`, and `contaminated`, `looks_clean` or `cleared`. |
| `evidence` | Optional, on a `contaminated` record only: where its reason noticed what contaminates the session, never what, each a `message` ID, its `time` as the transcript holds it or `unknown` if it has none, its `transcript`, and its `kind`, the reason's word: for `refusal`, `reply` for a reply stopped in the session, `call` for a summary call stopped on it. |
| `by` | Optional, on a `contaminated` record only: the person whose decision it records, a clear or a hold. |
| `enforce_from` | On a `holding` record, and only there: when holding flagged sessions was switched on. |

A record keeps fields it doesn't know, and `to_json` leaves out optional fields
that aren't set. A string is stored without the space around it.

`append` takes one record per line and skips blank lines. A line that isn't a
valid record refuses the whole batch, with an error that gives its number.

`refused` is copied from transcript text, which isn't trusted. A reader shows
it and sends the user to the subject's own session to approve the pending
request there; it never runs or replays the recorded string.

## The stream

`supercompactor.Store` is the driver interface: `append` a batch and get the
cursor after it, `read` this writer's records after a cursor, list `subjects`,
and read one subject's `records` from every writer, or `read_own_records` from
this one. A cursor is opaque to readers.

### The git driver

`GitStore` keeps the stream in a local git repo:
- **Layout:** `<subject>/log.jsonl`, one record per line. Other files in the
  repo are ignored.
- **Branches:** each branch under `refs/heads/` is one writer's, such as one
  machine's, and a store appends to the branch checked out, or fails if there
  is none: `init --branch` names it, `main` by default, and refuses an existing
  store that writes another. A writer's branch is only appended to, never rebased or merged, so a
  reader that keeps a commit can read the branch from there. Copying branches
  between stores is left to the caller: since each branch has one writer,
  pushing one's own and fetching the others' never conflicts. A store can't see
  an answer it hasn't fetched, so a caller that fetches before each append, and
  pushes after one, keeps repeated asks to those made within a single sync.
- **Isolation:** git runs on the store's own `.git` and work tree, ignoring any
  enclosing repo and the environment variables that would point it elsewhere. A
  path without a `.git` directory isn't a store.
- **Append:** one commit per batch, or, for the batches a process appends
  while it's committing another, one commit for them all, each whole, so a
  slow git doesn't queue a commit per batch. The message lists each record as
  `<subject>: <type> <topic>`, separated by `; `. A backfilled record reads
  `<subject>: backfill <type> <topic>`, and a repeated ask
  `<subject>: still <type> <topic>`. A log whose committed content doesn't end
  in a newline is refused.
- **Repeated asks:** a live `needs_*` record repeats an ask when its topic's
  latest record, by when it happened, backfilled ones included, committed or
  earlier in the batch, is a live record of the same type, both on the branch
  checked out and on every branch merged. Any other live `needs_*` record is a
  new ask: a topic entering a wait, switching between `needs_user` and
  `needs_orchestrator`, or picking a wait up after a catch-up. Neither view
  alone can hide an ask: another branch's copy can lag, and the branch checked
  out can lag an answer given on another, as when a subject comes back to a
  machine. A subject that moves with a wait open asks again on its new branch.
  Only subjects with a live `needs_*` record in the batch are read for this,
  and a log that can't be read is logged and its asks count as new.
- **Asks:** each branch's asks are a chain of their own, `refs/needs/<branch>`,
  with one commit for each batch on the branch with a new ask. Each has an empty
  tree, a subject listing the batch's new asks, and a `Commit: <commit>` line
  naming the batch's commit on the branch, so a reader waiting on the ref sees
  one new commit per new ask. A reader of every writer's asks waits on each
  branch's chain: `needs-refs` lists them with their tips, for the reader to
  run whenever its waits might be out of date, such as after copying in other
  branches, and start a wait on each chain it lacks. A chain continued from a
  ref in the oldest form runs on into
  the branch's history below the switch, so a reader tells asks by their
  `Commit:` line, or `Main:` in a chain from when a store had one branch.
  - After each append, the chain gains a commit for every such batch after the
    one its tip names, so a crash between the two heals at the next append.
    A failure is logged as a warning rather than failing the append, whose
    records have landed.
  - The `Commit:` or `Main:` line is read from the commit body directly,
    whatever the user's trailer config. A tip without one is taken as a
    commit on the branch and continued from. With no tip, or one that names a
    commit outside the branch's history, only the latest ask is added.
- **Concurrency:** appends hold an `flock` on `supercompactor.lock` in the git
  directory for the whole append, from writing the logs to extending the
  chain, so writers wait for each other. The git commands that change the store
  for one hold it too, so if it's killed, the next writer waits until they have
  ended.
- **Recovery,** under the lock: an `index.lock`, or a lock on the branch or its
  asks, older than a minute is taken to be a dead writer's and removed, and
  uncommitted changes to the logs being written, such as a partial line, are
  undone.
- **Read:** the cursor is a commit on one branch, the one checked out unless
  `--branch` names another, so a reader of several branches keeps a cursor for
  each. Reading after it lists the lines each later commit added to a log, in
  commit order, splitting on `\n` only. An unknown branch, a cursor that isn't
  in the branch's history, a commit that removed a line, or a line that isn't a
  JSON object is an error.
- **Subjects and records** come from every branch's tip, so `snapshot`,
  `status` and `drive` see a subject whose records are on several branches,
  as when it moved between machines, as one. Its records are merged by when
  they were written, each branch keeping its own order, with ties going to the
  branch first by name. A record on several branches, as when one began as a
  copy of another, is kept as many times as one branch has it. One
  `git cat-file --batch` reads a subject's log on every branch. A branch whose
  ref is broken is an error, though git only warns as it leaves it out.
- **Commits** skip signing, and every git command skips hooks, since nobody is
  there to answer a prompt. Logs are added even if an excludes pattern matches
  them.

## Snapshots

A subject's snapshot is built from its records. A topic's latest record, by
when what it describes happened (`as_of`, or else `time`, with ties going to
the later append), decides the topic's state: `needs_user`,
`needs_orchestrator`, `dormant` (from `topic_dormant`), or `open` for any other
type. A `contaminated` topic needs the user while its state is `contaminated` or
`looks_clean`, and is dormant once it's `cleared`. Topics are ordered the same way, most recent first. Records of an unknown type, or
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
  Support/Claude`), and those of any other profile of the app, in a `Claude*`
  directory beside it, such as one started with its own `--user-data-dir`. If
  there's more than one, such as after an account switch, the one with the
  latest `lastActivityAt` wins. One that can't be read or parsed, or whose
  transcript IDs aren't IDs, is an error, since it could be the latest.
- **Transcripts** are found as `*/<ID>.jsonl` under `$CLAUDE_CONFIG_DIR/projects`
  (`~/.claude/projects` by default), the most recently modified if there's more
  than one. A session's transcripts are its `priorCliSessionIds` that still
  exist, then its `cliSessionId`. One that isn't found, when a directory it could
  be in can't be read, is an error, and so is a directory of its subagents'
  transcripts that can't be read: either could hide a stopped reply. A workflow's
  subagents have a directory of their own, below the others'. A link to a file or a
  directory that isn't there counts as one that can't be read, since it could be on
  a disk that's gone for now. When a transcript is found, a directory that can't be
  read is ignored, though it could have a newer copy, so that it doesn't stop every
  session. What needs only the current one, as `transcript` without `--all` does,
  doesn't look for the others.
- **Rewinds:** rewinding a session starts a new transcript that copies the old
  one up to the rewind point and lists it among the earlier ones. A message
  after the last one a later transcript copies was undone, and `turns`,
  `status` and flags read none of an earlier transcript's messages past it. Only
  the open step and what the subject waits on come from undone messages too, as a
  background task goes on running. A transcript a later one copies nothing from is
  read whole.
- **Turns** are a condensed view of a session's transcripts after a message ID,
  which is looked up in each transcript, oldest first; the read goes on from
  there through the current one. Without a message ID, only the current
  transcript is read, unless a start time is given. A `--- transcript <ID> ---`
  line starts each transcript's part.
  - **A time range** keeps the messages within it, judged one by one, since a
    session's transcripts aren't always in time order: one moved into a
    session can hold older messages than the one it replaced. A message without a
    time counts as from when the one before it in its transcript is. Without one
    before it either, no range with a start has it. A start time without a message
    ID reads every transcript.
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
  - **The recent past,** for a read without a cursor, is the current
    transcript from its start or just after a turn end, the earliest from
    which the rest fits in a size limit, header included. When none fits, it
    starts after the latest turn end that leaves something to print.
  - A read also lists each message it printed with a timestamp: that
    timestamp, its transcript and its ID, for `drive` to resolve a record's
    `last`.
- **Contamination:** a session is contaminated when its context holds something
  its readers shouldn't read, for a reason. Each reason has its own
  `contaminated` record per session. The one reason so far, `refusal`, is
  below.
- **Refusals:** a reply the model's safeguards stopped is an `assistant` entry
  with the stop reason `refusal`, or a `system` entry
  whose subtype starts with `model_refusal`, in the session's transcripts or its
  subagents'. It's found by those fields alone, never by text. A session's mark
  is `contaminated` while one is in its live context or a subagent's, and
  `looks_clean` once a rewind undid every one; a compaction or a new
  transcript doesn't change it. Every stop is listed, undone ones included, and
  stays listed when its transcript goes.
- **Holding** is switched on by a time, in `$SUPERCOMPACTOR_ENFORCE_FLAGS_FROM`
  or else `~/.config/supercompactor/enforce-flags-from` (under
  `$XDG_CONFIG_HOME` when set), and off without one. drive and `flag scan`,
  `clear` and `hold` record it in a subject's records as a `holding` record, on
  topic `holding`, so a machine with the records has it. A subject's switch-on
  is the earliest its `holding` records and this machine's setting name, and a
  setting earlier than every recorded one is recorded too. A record or a
  setting that can't be read holds every flag, as does a setting whose file could
  be in a directory that can't be read. Such a setting is never recorded, and
  `drive` retries until it can be read, without moving past what only it holds.
  `snapshot` and prompts leave `holding` records out. A flag holds its session
  while it stands and either a stop it doesn't cover came at or after that
  time, or a person held it (`flag hold`) since its last clear. A flag from
  before the switch-on holds nothing until a person decides. A `contaminated`
  record that can't be read, such as one from a newer version, stands, and holds
  its session until a person clears it. One that doesn't name its session makes
  the subject's records unreadable, as a line that isn't JSON does. To repair
  that, commit the log without the line or the record that the error names:
  `read --since` that commit works, while a read from before it still fails. Two
  records list the same stop when its message is the same or, if a message can't
  be read, its time and transcript. Each hold runs from an hour before its first
  stop, or from 1970 if a stop has no time that can be read, until the clear that
  ends it. A record read from one of the session's transcripts and written during a
  hold stays out of view for good: out of `snapshot` and drive's prompts, even
  after the clear. The session's transcripts are those that its records on this
  machine name, as far as they can be read, even ones whose files can't be found,
  its flag's stops' transcripts, and those its records name as read from it.
  While a flag holds its session, `claude-code turns` prints only when it was
  first stopped, and once it's cleared, nothing from before the clear. It reads
  the flag from the subject's records in the store (`--subject`, and `--store`
  or `$SUPERCOMPACTOR_STORE`). Without them, while holding is on, any stop holds
  the session, since a person's decisions aren't known.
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
the store's other subjects too, reading them concurrently. A subject is
**driven** when its state directory has a `driver.yaml` or a process holds the
driver's lock, `STATE/driver`, which `status` tests by taking a shared lock
without waiting and releasing it. For each:

- **watching:** whether a botwatch run on this machine holds the lock on the
  state file: from botwatch 0.12, the lock's sidecar, `state.yaml.lock`, names
  the host and process ID of the run holding it, and is cleared on release. A
  missing or cleared sidecar, or one naming another host or a process that has
  ended, isn't a watch. A sidecar that can't be read fails the command. For a
  driven subject, it's whether a process holds the driver's lock.
- **last turn end:** the latest main-thread turn end in the subject's
  transcripts; **cursor at,** when the message in `cursor` was written; and
  **oldest unread,** the oldest of the main-thread turn ends after it, in the
  order `turns` reads them: the transcripts oldest first, from the cursor
  message's first copy on, a replayed one counted once. Each transcript is read
  once, parsing only the lines that could be a turn end or the cursor message.
- **last record:** when the summarizer last wrote a record.
- **flags:** each of the subject's sessions' latest `contaminated` record, the
  latest first, with its state, its session, the times of its first and last
  stop, how many there are, when it was written, whether it holds the session,
  its holds, its history of decisions, and the session's transcripts: a reader
  leaves out a record read from one and written during a hold. `unreadable` says
  that a record of the flag can't be read, so it may say more than is shown. When
  the subject's records can't all be read, the session in `session`, and each that
  the readable ones name, is shown as held since 1970, whether holding is on or
  not, and a note says why. The text output notes each that stands. Neither changes the state.
- **error:** for a driven subject, `STATE/driver-error`, shown as a note.
- **context:** the context of the summarizer's own session, the one in
  `summarizer`, as the adapter reads it, unless the subject is driven; none,
  with a note, when it can't be read. Every request re-reads that context, so
  a summarizer is due to **roll** to a fresh session once it reaches
  `--roll-at` (200k tokens by default, given as `200k`, `1m` or a plain
  number). The text table shows it in thousands, such as `212k`, marked
  `212k roll` when it's due. Neither changes the state.
- **open step:** the step of the desktop app's task list, kept through its
  `update_plan` tool, that was in progress when the subject's latest
  main-thread turn ended: by a final reply, an API error or an interrupt.
  None while a turn is under way, or if the turn ended with `wrap_up`.
  **Waits on:** the background tasks the subject started, a `Bash` command run
  or moved to the background or a subagent run asynchronously or resumed by
  `SendMessage`, until a task notification names it or `TaskStop` stops it; and its scheduled prompts, a
  one-shot one until its prompt arrives and a recurring one until its last
  run, the first after it expires, unless `CronDelete` removes it or a
  snapshot of the scheduled prompts that the app writes at a compaction leaves
  it out. A `Monitor`, and prompts or tasks that ended with their process,
  aren't read. A step left in progress
  with nothing else to wake the subject may mean it stalled; the text
  output notes the step with what it waits on. Neither changes the state.
- **state,** the first that applies: `stopped` without a watch; `failing`
  with an error; `behind` when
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
session or current transcript it can't find, isn't stale; any other error in
the check, such as on a session's record that can't be read, ends the wait with
it.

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

## Driving

`supercompactor claude-code drive` (`supercompactor._drive`) summarizes
subjects without a summarizer session, as [0002](issues/0002.md) proposes. One
process drives each state directory in `--states` that holds a `driver.yaml`,
in a task of its own:

- **Config:** `driver.yaml` holds `audience`, a map from each label to a hint,
  and optionally `skip`, a regex as for `wait --skip`; other keys are refused.
  The subject is the directory's name, and its session is in `session`. Both
  are read again on every wake.
- **Tasks:** every minute (`--rescan`), a directory with a config gets a task
  unless it has one, has a `summarizer` file, or its task stopped for being
  replaced; a task whose directory or config has gone is cancelled, killing
  its botwatch run. A task that ends with an error is logged, and the next
  rescan starts another.
- **One writer:** a task holds an `flock` on `STATE/driver`, tried five times
  over a second, so a brief hold, such as `status` testing it, doesn't skip
  the directory. A directory whose lock stays held is skipped, and each reason
  for skipping one is logged once. Version 1.0 writes into the file when it let
  go, so a task empties it once it has the lock.
- **A wake** reads windows until one doesn't say there's more. Each reads the
  subject's records first: if the latest one on the branch checked out, whose
  writer this is, has a `source.after` equal to
  `STATE/cursor` and its `source.end` is set and differs, its window was
  appended but its cursor wasn't saved, so the cursor becomes `end` and the
  wake reads on, without a call. Otherwise it reads the turns after the cursor
  as `turns` does, up to `--max-chars` (100,000 by default), or the recent past
  without a cursor `turns` finds, writing that window's first timestamp to
  `STATE/start` if there's none. A window that prints nothing makes no call.
  The batch is appended, then the cursor saved; once the append has started,
  a cancelled task finishes both before it ends and releases its lock. A
  window says there's more when `turns` did, or when a turn ended after the
  cursor just saved, as `status` reads it: a window read mid-turn takes its
  last message as its cursor, and the turn can end during the call, before a
  wait would see it.
- **The wait** follows a wake, as `wait` runs it, with the config's `skip`
  and, after the first, `--ack` the last `seq` printed. The task writes
  `watch.yaml` on the session's current transcript when it's missing, in the
  brief's form, and again on the one a stale wait names. Each stale check
  reads the session in `session` afresh, so a subject moved to a new session
  re-arms without a restart. A wait that exits 143
  stops the task until the process restarts.
- **Failure:** a failed wake, or a wait that fails otherwise, writes the error
  and its time to `STATE/driver-error`, on one line, and retries after a delay
  doubling from 30 seconds (`--retry-delay`) up to an hour (`--max-retry-delay`).
  A wake that succeeds removes the file, and `STATE/driver-failing-since`, in
  which version 1.0 keeps when the first failure in a row was. Every fifth
  failure in a row of the same window logs an error. A failed call that's the
  account's also pauses every call not yet started, queued ones included, by
  the same doubling, until a call succeeds; failures during a pause don't
  lengthen it.
- **A call is retried only after a failure that's the account's,** which is
  temporary: Claude Code's own error for a login, quota, rate limit,
  overload, 502 or 503, or a connection that failed. A call the model's
  safeguards stopped, one cut off before it finished, or one that failed for
  any other reason, is never sent again, since a stop could be hiding in it.
  `STATE/driver-calling` holds the end of the window a call is on, from before
  the call until its batch is resolved, so a task that finds it after a crash
  or a stop knows a call was cut off. The task writes why and when to
  `STATE/driver-stopped`, moves the cursor past the window, logs an error and
  ends. No task drives the directory until a person removes the file, and
  none restarts it in that process even when the file couldn't be written.
  `status` shows the file in place of the error. No error drive writes or logs
  holds the call's output, which may be the model's.
- **An invalid batch:** a call that completed with a batch that isn't valid,
  such as a `last` outside the window or an unknown audience, skips its
  window, writing the error to `STATE/driver-error`.
- **Retirement:** each write, the lock file's included, first checks that the
  directory is still there, and a task whose directory has gone ends.
- **Flags:** the wait also wakes on a stopped reply. Each window reads the
  session's flag, and when its state or stops differ from the latest `contaminated`
  record on the session's topic, `contaminated_`, the reason and the session's ID in snake case,
  appends one, its title and text fixed by its state, with no model call, in
  the config's first audience. A clear covers the stops it lists, so a new one
  flags the session again. A summary call the model's safeguards stopped is
  recorded on the flag as a stop of kind `call`. While the flag holds the
  session, no call is made on it; once cleared, its windows are read from the
  clear on, a cursor a rewind undid included. The flag is judged after the
  window is read, so a stop written as it's read holds it. No call's prompt shows a record written during a hold, nor any
  `contaminated` record. `--on-contamination COMMAND` runs once for each `contaminated` record that
  adds a stop, held or not, given on stdin a JSON object of the subject, the
  session, the reason, the state, the count, the first and last stop times, and `held`,
  whether the mark holds the session, with none of the session's text; its
  failure is logged. `--on-flag COMMAND` runs as it does, given the mark as
  before reasons: no reason, and the state `flagged` for `contaminated`. A session's first scan adds its stops in one record, so it
  runs once for them all. A flag stays with its session: a subject moved
  to another session is summarized there.

### The model call

The call is `--call`, a command split as a shell would but run without one.
`{instructions}` and `{schema}` in an argument become the paths of the
packaged instructions (`supercompactor/instructions.md`) and the output's JSON
schema, written for each call into a temporary directory of its own and
removed when it returns, so a command reads them during the call. It gets the
prompt on stdin and prints `{"records": [...]}`, optionally with `usage`, of
`input`, `cache_read`, `cache_write` and `output` tokens; other keys, there or
in `usage`, are ignored. An exit other than 0, output that isn't that, or a
run past `--call-timeout` (10 minutes by default) is a failure, an exit of 75
says it's the account's, and an exit of 77 that the model's safeguards stopped
it. The call runs in a process group of its own; one
that's ended, on a timeout or the driver's stop, gets `SIGTERM` with its group,
then `SIGKILL` 5 seconds on, so its children end with it. At most
`--concurrency` calls (4 by default) run at once, taken in the order tasks
ask, so a catch-up takes turns with the other subjects. Each call's window,
record count, time and usage go to stderr and a line of `STATE/usage.jsonl`.

The default call is `supercompactor claude-code call`, which runs `claude -p`
with no tools, MCP servers or slash commands, the instructions as the whole
system prompt and the schema's text as `--json-schema`, in an empty temporary
working directory, under `CLAUDE_CONFIG_DIR` set to `--config-dir`, or
`$SUPERCOMPACTOR_CLAUDE_CONFIG_DIR`, or `supercompactor/claude` in the user's
config directory, without `CLAUDECODE`, `CLAUDE_CODE_*` or `ANTHROPIC_*` in
its environment, and with `switchModelsOnFlag` off in `--settings`, so a
stopped reply isn't run again on another model. A result envelope whose
`safety_stops` is above 0, or whose `stop_reason` is `refusal`, exits 77
with none of its text. Otherwise it takes the output from the result envelope's
`structured_output`, or else its result text as JSON, and maps the envelope's
usage onto the contract's. Any exit other than 0 is a failure. An error result,
or the stderr of a failure that printed nothing, that names authentication,
OAuth, a login, an API key, a quota, a usage or rate limit, a credit balance
or an overload, a dropped connection, or `API Error:` 401, 403, 429, 502, 503
or 529, exits 75; the model's output is never matched. `SIGTERM` or `SIGINT`
ends `claude` and removes the working directory before it exits.

### The prompt and the batch

The prompt holds the subject, the audience labels with their hints, whether
the window is live or backfill, each open or waiting topic's latest record in
full but for `subject` and `source`, the slugs and titles of the 20 most
recently dormant topics, and the window as one JSON string. A live window
also lists the open or waiting topics whose latest record is backfilled, to
re-assert those still current.

Each record the model returns has `type`, `topic`, `title`, `text`,
`audience` and `last`, and optionally `links`, `continues`, `related`,
`status`, `proposed_type`, `action`, `blocking` and `refused`; any other field
fails the batch. The driver sets the rest:

- **`subject`** is the directory's name, **`time`** now, and **`backfill`**
  whether the read said there's more.
- **`source`:** `last` has to be the time of a timestamp the window printed,
  however it's written, and resolves to the last message at that time.
  `source` names that message's transcript and ID, the first message the
  window printed from the same transcript, and the window's cursors, `after`
  (left out for a read without one) and `end`.
- **`as_of`,** on a backfill record only, is `last`'s time, or now if that's
  later.
- **`audience`** has to be one of the configured labels.

Any record that fails these, or `Record`'s own validation, fails the whole
batch, and nothing is appended.

## The command

`supercompactor` (`supercompactor._cli`):

| Command | |
| --- | --- |
| `init STORE` | Create a git store. |
| `append [--subject S]` | Append records from stdin as one batch; print the cursor. |
| `read [--since CURSOR] [--subject S]…` | Print `{"cursor", "record"}` lines. |
| `snapshot [--subject S]… [--audience A]… [--json]` | Render snapshots. |
| `claude-code transcript SESSION [--all]` | Print the current transcript's path, or all of them. |
| `claude-code stops SESSION [--last N]` | Print, as JSON, the last N turns (100 by default), each with its stopped replies' IDs, whether the model replied in it and whether it has ended, and every stopped reply in the session's subagents. |
| `contamination clear --subject S --session SESSION [--by WHO] [--since TIME]` | Clear a session's standing mark; without `--by`, only from a terminal. With `--since`, only if the mark's `since` is still that, as no stop has landed since. |
| `contamination list [--subject S]… [--json]` | List each session's latest mark from the store alone, with its subject, reason, the reason's `label`, and its `evidence`. |
| `flag list\|scan\|clear\|hold …` | The `contamination` commands by their earlier name. `flag list` shows only `refusal` marks, as `status` shows them: with the state `flagged` for `contaminated`, and no reason, label or evidence. |
| `contamination scan --subject S --session SESSION [--audience A] [--on-contamination COMMAND] [--on-flag COMMAND]` | Record where a session's mark stands, and the switch-on, as drive does, with no model call: for a session that's paused, stopped or not summarized. A session not on this machine has nothing to record. |
| `contamination hold --subject S --session SESSION [--by WHO] [--since TIME]` | Hold a session on its standing mark, as a stop after the switch-on would; without `--by`, only from a terminal. |
| `claude-code turns SESSION [--after ID] [--from TIME] [--until TIME] [--max-chars N] [--subject S]` | Print the condensed turns, then `next: --after ID`; a read cut short by the size limit says so, and a held session prints only when it was stopped. |
| `claude-code wait SESSION --state STATE [--skip REGEX] [--ack SEQ] [--botwatch PATH]` | Wait with botwatch as a summarizer does, sleeping through routine turns, and exit 75 once the config watches a transcript the subject has left. |
| `claude-code drive [--states DIR] [--call COMMAND] [--max-chars N] [--concurrency N] [--call-timeout DURATION] [--rescan DURATION] [--retry-delay DURATION] [--max-retry-delay DURATION] [--botwatch PATH] [--on-contamination COMMAND] [--on-flag COMMAND]` | Summarize every subject whose state directory has a `driver.yaml`, one model call per window, until stopped. |
| `claude-code call --instructions FILE --schema FILE [--model M] [--claude PATH] [--config-dir DIR]` | Make `drive`'s model call with Claude Code in print mode; exit 75 for a failure that's the account's, and 77 for a call the model's safeguards stopped. |
| `status [--states DIR] [--subject S… \| --all] [--stale DURATION] [--roll-at TOKENS] [--json]` | Show whether each subject's summarizer is keeping up, and whether it's due to roll to a fresh session. |

The store comes from `--store` or `$SUPERCOMPACTOR_STORE`, and the states
from `--states` or `$SUPERCOMPACTOR_STATES`. Exit status 2 means
a bad command line or input on stdin, and 1 that the store, a session or the
file system couldn't do what was asked; `claude-code wait` otherwise exits as
botwatch did, or 75 for a stale config. `claude-code drive` runs until a
signal (`SIGINT` or `SIGTERM`) stops it, ending its tasks, their botwatch runs
and their model calls' process groups.
