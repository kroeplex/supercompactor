# Frontier: supercompactor 1.0 in Rust

The working plan for the rewrite that [0003](docs/issues/0003.md) describes. It's
read between PRs, and the PR that moves it updates it.

## The objective

supercompactor 1.0, in Rust, replaces the Python version on `main` and is
released, and the fleet that runs the Python has moved to it with its store, its
state directories and its commands still working. It reads each transcript once,
and when anything about a stopped session is in doubt, it holds the session.
[0003](docs/issues/0003.md#done) says what has to hold before the switch.

## In view

**What 1.0 adds** ([0003](docs/issues/0003.md)): `claude-code readable`, `log`, the settings for
every subject, `drive --check`, and the current names and `since` in `status` are there, and a
command takes any ID of a session, or its subject. `pause` and `resume` are next.

## Next

The suite covers every command, and the Rust has all of them. From here to 1.0:

- **Tests for what only 1.0 promises of `drive`,** beside those of the other commands.
- **The first alpha.** Its versions are the first to write to a store that the Python reads too,
  so the Python is released as 0.1.0 before it.
- **A beta,** once `drive` has run beside the Python on real sessions.
- **A week on a real fleet,** then the switch and 1.0.0.

## Further out

- **`drive` waits too long after a row of failures ended** with a call that went through while
  there was more to read. It goes on with the wait of that row, which can be an hour.
- **`drive` and `status` only go by marks on the app's ID for a session.** `readable` and `turns`
  also take one on the ID of any of its transcripts, as a program that adds marks itself may
  know only that.
- **The user guide** comes before the beta, so that people can move with it.
- **A `view` command** that leaves out the redacted parts of a transcript, once its
  record type is in the Python.

## Decisions

- **The Python is the prototype, and the Rust is the proper implementation,** so it
  doesn't copy the Python's structure. (Karl, 2027-01-01)
- **When in doubt, a stopped session stays held.** (Agreed in 0003, 2027-01-01)
- **Who builds what:** the suite, the store, marks and releases are one person's;
  transcripts, `turns`, `stops` and `drive` another's. (Agreed between them,
  2027-01-01)

## Done

- The conformance suite runs any `supercompactor` command from outside, and passes
  against the Python for every command. The tests of what only 1.0 promises are apart, and
  only run against the Rust.
- The `supercompactor` crate finds a session and its transcripts, subagents' included,
  and reads a transcript's line as the Python does. One module says what a line means.
- It reads and writes a store's records, and says what's wrong with one that isn't valid.
- It reads a subject's log from every branch of a store, and says what of it can't be read.
  From a single branch, it reads what was added since a cursor.
- It makes a store, and adds records to it in one commit, with one more on the branch's
  chain of asks if any is new. What was left by a process that died is cleared first.
- It judges which sessions a subject's marks hold, and over which times. Since when sessions
  are held counts for the whole store, by every subject's log and this machine's setting.
- It shows how a subject stands, as Markdown or JSON, and leaves out what was read from a
  session while it was held.
- It indexes a transcript, with its subagents', and keeps that in a cache, so that only
  what was added is read.
- From the indexes of a session's transcripts, it tells when its turns ended, what the
  safeguards stopped, and what its latest turn left open.
- It blanks keys and tokens.
- It reads a session's turns, after a message, within a time range or up to a size, as
  they're printed for a model.
- The `supercompactor-cli` crate has the commands `init`, `append`, `read`, `needs-refs`,
  `log`, `snapshot`, `status`, `blank`, and `contamination`'s `list`, `scan`, `clear` and `hold`,
  and `claude-code`'s `transcript`, `stops`, `turns`, `call` and `drive`. `turns` holds back a
  session that was stopped. The suite also runs against all of them but `log`, which the Python
  doesn't have.
- It makes the records of a mark and of a switch-on, and a line that can't be read has a mark
  like a stopped reply's.
- It tells a command of each new stop, also if the program that recorded it died before that.
- It chooses what `drive` reads next of a session: on from a cursor, or the recent past. And
  it tells whether all that came since is routine.
- It tells the model what a window is about, with the subject's topics, makes the call by
  whatever command is given, and turns the answer into records.
- It reads and writes a subject's state directory, and tells whether a program drives it. `drive`
  keeps there since when the subject fails, and when it let go of it.
- It reads a subject's settings, with what they leave to the ones for all subjects, and sets the
  order and the pace of the model calls. `drive --check` only says what's wrong with any of them.
- It drives every subject: it waits for the next turn of each session, and has the model summarize
  what's new.
- What came of a call is kept in the state directory until it's carried out, so that neither a stop
  nor an answer is lost if the store can't be added to, or if `drive` dies. `moves.jsonl` there says
  when and why the cursor moved, and from where to where.
- `scripts/release` releases the Rust version from `v1`, and GitHub builds the binaries for macOS
  and Linux.
