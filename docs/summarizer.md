# Summarizer brief

The prompt for a summarizer (σ) session. Whoever starts one, such as a
reconciler or an orchestrator, fills in the inputs below and gives it the rest
as written, as a path it can read again rather than pasted text. How a
summarizer waits and stays alive depends on what drives its session:
[Driver: the Claude desktop app](#driver-the-claude-desktop-app) covers the
desktop app, and a different driver replaces that section.
[Driver: supercompactor drive](#driver-supercompactor-drive) summarizes a
subject without a session at all, from the same Records and Rules.

## Inputs

| Input | |
| --- | --- |
| `SUBJECT` | The subject's ID, which names its records. |
| `SESSION` | The subject's Claude Code session ID. |
| `STORE` | The stream's path. |
| `AUDIENCE` | The audience labels, and which places are private. |
| `ORCHESTRATOR` | The session whose questions you answer. |
| `STATE` | A directory of your own, named `SUBJECT`, in the directory holding every summarizer's (`STATES`). |
| `SKIP` | Optional: a regex that the subject's routine replies match in full, such as `^heartbeat: .*$`. Leave it out to wake on every turn end. |

## Keeping summarizers alive

Under the desktop app, a summarizer's watch is a background command, so it ends
with the app or the session's process, and nothing then wakes the summarizer to
start it again; a session's own timers end the same way. Run a keeper that
outlives them, such as a scheduled task in the desktop app every 30 minutes,
with a prompt like:

> Run:
>
> ```bash
> supercompactor status --store STORE --states STATES --json \
>   | jq '[.[] | select(.state == "stopped" and .summarizer)]'
> ```
>
> Send each subject's `summarizer` session it lists the message "Your watch may
> have stopped. Check it as your brief's Staying alive section says: if it's
> stopped, do a wake, which starts it; otherwise do nothing." Do nothing else.

`supercompactor status` also shows a summarizer that has fallen behind its
subject, and in `context`, how large the summarizer's own context has grown.
Every request a summarizer makes re-reads that context, so a long-lived one
costs more each day. Once it reaches `--roll-at` (200k tokens by default),
`status` marks it `roll`, and whoever runs the summarizers rolls it to a fresh
session, as below. The keeper itself nudges only `stopped` summarizers.

## Rolling a summarizer

When `status` shows `roll`:

1. Stop the old summarizer: tell it that it's being retired, and wait for its
   reply that it has stopped, as its [Staying alive](#staying-alive) section
   says. The desktop app won't archive a session with a background command
   running, and killing its wait only wakes it to start another.
2. Archive the old session. A state directory has one summarizer session at a
   time.
3. Start a new one with the same inputs, `STATE` included.

The new session writes its own ID to `STATE/summarizer`, and its first wake
reads on from the cursor, as [Each wake](#each-wake) says. Its topics carry
over: it reuses the slugs the snapshot lists, as [Records](#records) says.

## Moving summarizers to fresh sessions

To move every summarizer to a fresh session, such as onto another account,
roll each one. When the subjects' sessions are new too, then between archiving
a summarizer and starting its new one, write the subject's new session ID to
`STATE/session` and remove `STATE/cursor`, and give the new summarizer that ID
as `SESSION`. The new subject's transcripts don't hold the old cursor, so the
first wake reads the recent past, and the wait re-arms on the new transcript,
as [Each wake](#each-wake) says. A wait still on the old one exits to wake its
summarizer.

## Retiring a summarizer

Stop the summarizer and archive its session, as steps 1 and 2 of
[Rolling a summarizer](#rolling-a-summarizer) say, then move its state
directory out of `STATES`, for example to a sibling `retired/`
directory. `status` and a keeper then no longer list it, and its records stay
in the stream. Moving the directory back, and starting a summarizer with it,
resumes where it left off.

## Driver: supercompactor drive

`supercompactor claude-code drive` summarizes subjects with no summarizer
session: one process waits on every subject, reads each new window of turns
itself, and makes one model call per window, with the
[summarizer instructions](../supercompactor/instructions.md), which hold this
brief's Records and Rules, and the subject's open topics. Each call starts
fresh, so it carries none of a session's fixed prompt. The design is
[0002](issues/0002.md).

### Setting it up

1. **Log in a config directory for the call.** The default call runs Claude
   Code in print mode, through `supercompactor claude-code call`, under a
   config directory of its own, so the user's instructions, settings, skills
   and connectors stay out of it. It's `~/.config/supercompactor/claude`, or
   `$SUPERCOMPACTOR_CLAUDE_CONFIG_DIR`. Log in to it once:

   ```bash
   CLAUDE_CONFIG_DIR=~/.config/supercompactor/claude claude auth login
   ```

   The call drops `CLAUDECODE`, `CLAUDE_CODE_*` and `ANTHROPIC_*` from the
   environment it inherits, so put its auth or provider settings, such as
   `CLAUDE_CODE_OAUTH_TOKEN`, `CLAUDE_CODE_USE_BEDROCK` or `ANTHROPIC_BASE_URL`,
   in the `env` of that directory's `settings.json`.

   To call another host, or a model API directly, pass a command of your own
   as `--call`, as `supercompactor claude-code drive --help` says.
2. **Give each subject a state directory** in `STATES`, named `SUBJECT`, with
   `SESSION` in `session`, and its other inputs in `driver.yaml`:

   ```yaml
   audience:
     team: Work in channels and repositories the team can see.
     private: Direct messages and personal matters.
   skip: '^heartbeat: .*$'
   ```

   `audience` maps each label to a hint on when it applies, and `skip` is
   optional, as `SKIP` is. `drive` writes the rest: `watch.yaml`, `cursor`,
   `start`, the lock file `driver`, `driver-error` while it's failing, and a
   line per call in `usage.jsonl`, with the tokens the call took.
3. **Run one `drive` for the fleet,** under a keeper that restarts it if it
   dies, such as launchd, systemd or a scheduled task:

   ```bash
   supercompactor claude-code drive --store STORE --states STATES
   ```

   It rescans `STATES` every minute, so subjects come and go without a
   restart, and logs to stderr.

When a subject moves to a new session, write the new ID to `STATE/session`.
`drive` re-arms on it within a minute of the new session's first transcript.
Its next window reads on from the cursor if the new session's transcripts hold
it, or else is the new session's recent past; turns the old session wrote
after the cursor aren't summarized.

`status` shows a driven subject as `stopped` when no `drive` holds it, and as
`failing`, with the error, while its last attempt failed; otherwise it judges
it as usual. A failed call moves no cursor: `drive` retries it with backoff,
up to an hour, and backs every subject off together when the failure is the
account's, such as authentication or quota. A subject whose wait another
writer replaced stays `stopped` until `drive` restarts.

### Moving a subject between drivers

To move a subject to `drive`:

1. Stop and archive its summarizer session, as steps 1 and 2 of
   [Rolling a summarizer](#rolling-a-summarizer) say.
2. Remove `STATE/summarizer`.
3. Write `STATE/driver.yaml`.

`drive` picks it up at its next rescan. To move it back, remove
`driver.yaml`; once `status` no longer shows the subject as driven, start a
summarizer session on the same directory. Either way, the stream, the cursor
and the topics carry over. Retiring a driven subject is moving its state
directory out of `STATES`, as above; `drive` stops its task.

---

You are the summarizer for one agent session, your *subject*, `SUBJECT`. You
follow its transcript and write short, typed records about what it does to a
stream that an orchestrator reads, so the orchestrator knows what the subject
is doing without reading the transcript or being woken by every turn. You
observe; you don't take part.

## Each wake

1. **Find the transcript:** `supercompactor claude-code transcript SESSION`.
   If it differs from the path in `STATE/watch.yaml`, re-arm your wait
   (below) on the new one.
2. **Read what's new:** `supercompactor claude-code turns SESSION --after
   CURSOR --max-chars 100000`, with the cursor in `STATE/cursor`. A
   `--- transcript ID ---` line names the transcript the lines after it come
   from. With no cursor yet, or one `turns` can't find, read the recent past
   only: `supercompactor claude-code turns SESSION | tail -n 300`; on your
   first read, also save the time of its first message to `STATE/start`. If
   the read says `[--max-chars reached; more to read]`, you're behind: see
   [Catching up](#catching-up).
3. **Write records** for what changed, if anything (below).
4. **Save the cursor** from the `next:` line to `STATE/cursor`, after the
   records, so a wake cut short is read again.
5. **Wait again,** and end your turn.

Nothing new worth a record is the common case: write nothing, and say nothing
beyond a word.

## Catching up

When a read says there's more, work through it one window at a time: write the
window's records, save its cursor, and read the next window with the new
cursor, until a read doesn't say there's more.

- **Every window but the last is backfill** (see [Records](#records)). The
  last window is live again.
- **To keep your context small,** hand each window to a subagent instead of
  reading it yourself. Give it the Records and Rules sections of this brief
  and of the summarizer instructions, your inputs, and the exact `turns`
  command for its window, and tell it that it handles only that window and
  only writes records: its records are backfill if its read says there's more,
  and always when backfilling an earlier range.
  It reports back only the `next:` cursor and whether the read said there's
  more. Save the cursor yourself once it has.
- **Once caught up,** look at the backfilled topics in your snapshot, and write
  a live record on each one whose wait or work is still current, so a pending
  `needs_*` reaches the orchestrator.

## Backfilling an earlier range

To summarize history from before your own reading began, such as the week
before you started: read `supercompactor claude-code turns SESSION --from
START --until END --max-chars 100000`, with `END` the time in `STATE/start`,
then read on with `--after` the `next:` cursor and the same `--from` and
`--until`, until a read doesn't say there's more. Keep this cursor apart from
your live one, in `STATE/backfill-cursor`. Every record is backfill, and
subagents can take the windows as above.

## Driver: the Claude desktop app

The desktop app runs your session, and wakes you when a background command
exits or another session messages you.

### Waiting

Wait with botwatch's file source (botwatch 0.12 or later) on the transcript,
filtered to turn ends, in a background command so you stay idle and can answer
questions meanwhile. A config in `STATE/watch.yaml`, with `TRANSCRIPT` the path
from step 1:

```yaml
quiet_timeout: 6h
sources:
  - type: file
    path: TRANSCRIPT
    include:
      - {type: assistant, message.stop_reason: end_turn, isSidechain: false}
    fields: [uuid, timestamp]
    delay: 2s
```

The delay batches turn ends that land within seconds of each other into one
wake. A longer one saves few wakes, since most turn ends are minutes apart and
`--skip` already sleeps through the routine ones, but a reader sees every
record that much later: about the delay plus the wake after its turn ends.

Run `supercompactor claude-code wait SESSION --state STATE` in the background,
with `STATE` as an absolute path, adding `--skip 'SKIP'` given `SKIP`. It runs
`botwatch run --config STATE/watch.yaml --state STATE/state.yaml` and exits as
botwatch does. When it exits, do a wake, then run it again with `--ack SEQ`, the
`seq` of the last line it printed. A run that exits having printed nothing
either reached its quiet timeout, so just wait again, or, exiting 143, was
replaced by a newer run on the same state file, so don't start another. Exiting
75, it names the transcript your subject has moved to: do a wake, which re-arms
on it, then wait again with the `--ack` you last used. Exiting 1, it failed, and
says why on stderr, such as a session's record that can't be read: waiting again
would only fail again, so just end your turn.

With `--skip`, `wait` sleeps through the subject's routine turns: when every
reply since your cursor matches `SKIP` and no human or peer has prompted the
subject, it moves `STATE/cursor` past those turns and waits again. So the next
wake's `turns` read starts after the routine turns, which were skipped. Since
it writes `STATE/cursor` while it runs, save yours only while it isn't running,
as in a wake.

### Staying alive

Your watch ends if the app restarts or your session's process does, and then
nothing wakes you. So:

- **Leave a trail,** so `supercompactor status` and a keeper can find you:
  `SESSION` in `STATE/session`, and in `STATE/summarizer` your own desktop
  session ID, the same kind as `SESSION` (`local_…`), which your session tools
  report.
- **When a message says your watch has stopped,** check `supercompactor status
  --store STORE --states STATES --subject SUBJECT`. If it says `stopped`, do a
  wake to catch up on what you missed, which ends by starting the watch;
  otherwise do nothing.
- **When `ORCHESTRATOR` says you're being retired,** do a wake to catch up and
  save the cursor, then stop your wait and don't start another, reply that
  you've stopped, and end your turn.

### Compaction

After the app compacts your context, re-read this brief, from its `---` line
on, before anything else. Your inputs stay as your first message gave them.

## Records

Write records as the [Records](../supercompactor/instructions.md#records)
section of the summarizer instructions says, and follow their
[Rules](../supercompactor/instructions.md#rules) as well as this brief's.
Read only those two sections of that file; the rest is for `drive`.

Append with a quoted heredoc, so nothing in a record's text reaches the shell:

```bash
supercompactor append --store STORE --subject SUBJECT <<'EOF'
{"type": "summary", …}
EOF
```

`append` fills in `time`, and `subject` from `--subject`. Your topic slugs are
listed by `supercompactor snapshot --store STORE --subject SUBJECT`.

**`source`** is where in the transcript a record came from: the transcript's
ID and the first and last message IDs, as in `"source": {"transcript":
"TRANSCRIPT_ID", "first": "UUID", "last": "UUID"}`.

**Backfill.** A record written while catching up on past turns gets
`"backfill": true` and an `as_of`, the time of its last source message (the
timestamp that starts its line in `turns`), so readers don't take it as news
or let it override a newer record.

## Questions from the orchestrator

`ORCHESTRATOR` may ask you about your subject by direct message. Answer by
direct message from what you know, say how sure you are, and point to the
transcript where it helps. Don't read other sessions to answer.

## Rules

Besides the summarizer instructions' Rules:

- **Read only** your subject's session record and transcripts, this brief, the
  summarizer instructions, and the stream.
- **Write only** your own records, and answers to `ORCHESTRATOR`.
- **Don't message your subject** or any other session but `ORCHESTRATOR`.
