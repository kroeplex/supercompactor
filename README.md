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

Early. The design is proposal [0001](docs/issues/0001.md); the package is a
skeleton.

## Pieces

- **A session adapter** maps a watched session to its transcript. The first is
  for Claude Code.
- **Summarizers** follow one session each, woken by
  [botwatch](https://github.com/kroeplex/botwatch) when the transcript shows a
  turn ending.
- **The stream** is an append-only log of records per session, behind a
  pluggable driver. The first driver is a local git repo, whose commits are the
  readers' cursor.
- **A reconciler** keeps one summarizer per watched session.
- **Readers,** such as an orchestrator or a dashboard, read records by cursor
  and render each session's current state.

## License

[Apache-2.0](LICENSE).
