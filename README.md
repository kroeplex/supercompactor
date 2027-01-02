# supercompactor

**Know what every agent session is doing, without reading them all.**

An agent that oversees other long-running agent sessions, an *orchestrator*,
needs a rough picture of who is on what. Reading every transcript is too much,
and being woken at the end of every turn of every session is worse: most wakes
carry nothing, and each one re-reads the orchestrator's whole context.

supercompactor gives each watched session a *summarizer*: a session on a
smaller model that follows the transcript and writes short, typed records about
it, such as "decided X", "waiting on the user", "this topic is done". The
watched sessions are left untouched. The orchestrator reads the records since
its last cursor, gets woken only for the ones that need it, and leaves the rest
for when it chooses to look.

Like a delta-sigma converter, which encodes a signal as a stream of small
changes and recovers it by summing them, each summarizer (σ) emits records (δ),
and readers sum the stream (Σ) into each session's current state.

## Status

Early. The stream, the git driver, the Claude Code adapter and a summarizer
brief are built, and so is `drive`, which summarizes subjects with one model
call per window instead of a session each ([0002](docs/issues/0002.md)); the
reconciler isn't yet. The design is proposal
[0001](docs/issues/0001.md), and what's built is described in
[the design doc](docs/design.md).

## Quick start

Requires Python 3.14 and git. `claude-code drive` and `claude-code wait` also need
[botwatch](https://github.com/kroeplex/botwatch), 0.12 or later. They use the one in
supercompactor's virtual environment, or else the one on the `PATH`, and `--botwatch` names
another. `drive` also needs Claude Code's `claude`, with a login of its own: see
[Setting it up](docs/summarizer.md#setting-it-up).

```console
$ pip install git+https://github.com/kroeplex/supercompactor.git
$ supercompactor init ~/fleet
$ export SUPERCOMPACTOR_STORE=~/fleet

$ supercompactor append --subject docs <<'EOF'
{"type": "needs_user", "topic": "release_notes", "title": "Release notes for 2.0", "text": "Asked whether the migration steps go in the notes or the upgrade guide.", "audience": "team"}
EOF
3f1c0a9e5b…

$ supercompactor read --since 1d2e…
{"cursor": "3f1c0a9e5b…", "record": {"time": "2026-12-01T14:20:45Z", "subject": "docs", "type": "needs_user", …}}

$ supercompactor snapshot
# docs

Updated 2026-12-01 14:20Z

## Needs the user

### release_notes: Release notes for 2.0
…
```

A summarizer is a Claude Code session given the
[summarizer brief](docs/summarizer.md). It finds its subject's transcript and
reads it with the adapter:

```console
$ supercompactor claude-code transcript local_1234…
/Users/me/.claude/projects/-Users-me-src-app/5f0e….jsonl
$ supercompactor claude-code turns local_1234… --after 8c1d…
--- transcript 5f0e… ---
[2026-12-01T14:19:02.113Z] user: Can you draft the 2.0 release notes?
[2026-12-01T14:19:05.870Z] assistant: Drafting them from the merged PRs.
  → Bash {"command": "gh pr list --state merged --limit 50"}
…
next: --after 0b7a…
```

## Pieces

- **A session adapter** maps a watched session to its transcript. The first is
  for Claude Code.
- **Summarizers** follow one session each, woken by
  [botwatch](https://github.com/kroeplex/botwatch) when the transcript shows a
  turn ending.
- **The stream** is an append-only log of records per session, behind a
  pluggable driver. The first driver is a local git repo, whose commits are the
  readers' cursor. Its branches let several machines share one stream, each
  writing a branch of its own.
- **A reconciler** keeps one summarizer per watched session.
- **Readers,** such as an orchestrator or a dashboard, read records by cursor,
  one per branch, and render each session's current state.
- **Blanking** replaces each key or token in a few formats that are rarely
  anything else, such as private keys and cloud API keys, with
  `[redacted <kind>]`. It runs before text is cut to length, on what `append`
  stores, in what `turns`, `read`, `snapshot` and `status` print, and in every
  summary call. `supercompactor blank` does it to stdin, for other programs that
  pass text on.

## License

[Apache-2.0](LICENSE).
