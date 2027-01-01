# CLAUDE.md — supercompactor

## Kroeplex shared agent instructions

Conventions common to all Kroeplex repos live in **dev-docs**, imported at the
end of this file via the committed `.dev-docs` symlink, which chains up to a
one-time per-machine link beside the repo clones.

Everything below is specific to this repo and wins over the common guide on
conflict.

## What this repo is

`supercompactor` compacts agent sessions, without touching them, into a stream
of typed records per session, for an orchestrator and a dashboard to read. See
the [README](README.md) and the design proposal, [0001](docs/issues/0001.md).

## Repo-specific notes

- **This repo is public.** Write everything (code, docs, issues, commit
  messages, PR descriptions) for a public audience. The design is generic:
  nothing specific to one consumer goes in, such as its session-naming scheme,
  its chat channels or its people. A consumer's own adoption notes live in its
  own repo and link here. The traceability header an agent puts at the top of a
  PR description is exempt.
- **Test data is synthetic.** Transcripts hold other people's words, so no real
  transcript, session record or store goes into a fixture.
- **Terms:** a *subject* is a watched session; a *summarizer* (σ) follows one
  subject; a *record* (δ) is one typed entry; the *stream* (Σ) is all records.
- **Version 1.0 is a rewrite in Rust,** on the `v1` branch, beside the Python
  that it will replace ([0003](docs/issues/0003.md)). [`frontier.md`](frontier.md)
  says where it stands. `main` takes only fixes to the Python.
- **The conformance suite** (`crates/supercompactor-conformance`) runs a
  `supercompactor` command from outside, and both versions have to pass it. Run
  it with `scripts/conformance`. A promise that someone outside the program relies
  on is tested there.
- **Issue tracker:** [`docs/issues/`](docs/issues/); regenerate its index with
  `scripts/render_issues`.

## Common agent guide (auto-imported once `.dev-docs` is linked)

@.dev-docs/docs/agent-guide/README.md
