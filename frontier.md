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

**The commands that read and write a store:** `init`, `append`, `read` and `needs-refs`,
then `snapshot`, and then those for marks. Both versions write to the same store for a
while, so each has to read what the other wrote, and take the same locks.

## Next

The suite covers every command, and the library can read all that they need. What's left
is mostly to write to a store, and `drive`. From here to 1.0:

- **Tests for what only 1.0 promises,** each with the Rust that keeps the promise. They
  go into a file of their own in the suite, which the job that runs it against the
  Python leaves out.
- **The store,** and beside it **transcripts:** two people, one each. Each ends in
  an alpha.
- **Writing marks:** scanning a session's transcripts for stops, and a person's clears and
  holds.
- **`drive`** and its model call, then a beta.
- **A week on a real fleet,** then the switch and 1.0.0.

## Further out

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
  against the Python for every command.
- The `supercompactor` crate finds a session and its transcripts, subagents' included,
  and reads a transcript's line as the Python does. One module says what a line means.
- It reads and writes a store's records, and says what's wrong with one that isn't valid.
- It reads a subject's log from every branch of a store, and says what of it can't be read.
  From a single branch, it reads what was added since a cursor.
- It makes a store, and adds records to it in one commit, with one more on the branch's
  chain of asks if any is new. What was left by a process that died is cleared first.
- It judges which sessions a subject's marks hold, and over which times, by the log and by
  this machine's setting.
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
  `snapshot`, `blank` and `contamination scan`, and `claude-code`'s `transcript`, `stops`,
  `turns` and `call`. `turns` holds back a session that was stopped. The suite also runs
  against all of them but `contamination scan`, `transcript` and `turns`.
- It makes the records of a mark and of a switch-on, and a line that can't be read has a mark
  like a stopped reply's. The suite has no test of such a line yet, as only 1.0 promises that.
- It tells a command of each new stop, also if the program that recorded it died before that.
- It chooses what `drive` reads next of a session: on from a cursor, or the recent past. And
  it tells whether all that came since is routine.
- It tells the model what a window is about, with the subject's topics, makes the call by
  whatever command is given, and turns the answer into records.
- It reads and writes a subject's state directory, and tells whether a program drives it.
- It reads a subject's settings, and sets the order and the pace of the model calls.
- `scripts/release` releases the Rust version from `v1`, and GitHub builds the binaries for macOS
  and Linux.
