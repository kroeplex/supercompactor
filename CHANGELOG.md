# Changelog

<!--
  Do NOT hand-write `### Changes` - the release tooling generates it from merged
  PR titles. Other subsections like `### Deployment notes` are hand-written. Anything
  written under `## [Unreleased]` will be included in the next release.
  See https://github.com/kroeplex/dev-docs/blob/main/docs/changelog-convention.md
-->

## [Unreleased]

### Deployment notes

#### Look for the rest of a private key in each store

A private key that was shown with line numbers, or with a file's name before each
line, was only blanked up to its first line. Reading such a store with this version doesn't hide the rest, since the
header that tells it's a key is gone. For each store, run:

```bash
git -C STORE log --all -p | grep -E 'redacted private_key\](→|/|\.[0-9a-z]|\\+[tu/])'
```

If it finds a key, replace that key wherever it's used. A header that was only
mentioned can also match.

#### Upgrade every reader of a store before its writers

A session's mark is now a `contaminated` record, which a version from before
this one skips, holding nothing back for it. So upgrade every install that reads
a store, such as another machine's, before any that writes to it, such as
`drive`, starts writing new marks.

Update anything else that reads a store and matches `flagged`, a topic starting
`flagged_`, or `refusals`. New marks are `contaminated` records, on topics
starting `contaminated_`, with `evidence`. A store's logs and `read` keep records
already stored in their old form, but `snapshot --json` shows every mark in the
new form. `status`, `flag list` and `--on-flag` keep their output.

#### Move each store's asks to its branch's chain

A branch's asks are a chain of their own, one commit per ask, on
`refs/needs/<branch>`. Upgrade every install that writes a store together: an
older one moves `refs/heads/needs`, which readers no longer wait on.

With every writer of the store stopped, move the chain, so it carries on from
the last ask. Skip it if the store has no `refs/heads/needs`, as when it has
never had an ask:

```bash
git -C STORE update-ref --stdin <<'EOF'
start
create refs/needs/main refs/heads/needs
delete refs/heads/needs
commit
EOF
```

Point each reader waiting on `refs/heads/needs` at `refs/needs/main`, from the
commit it last saw: the move keeps the chain, so the reader sees each ask once.

To give a store's branch a name of its own, such as its machine's, rename it with
the writers stopped: `git -C STORE branch -m main NAME`, and then
`refs/needs/main` to `refs/needs/NAME` the same way, if it exists. The commits
stay as they are. Point each reader waiting on `refs/heads/main` or
`refs/needs/main` at the new names.

#### Shorten each summarizer's watch delay to 2s

In every `STATES/*/watch.yaml`, for session summarizers and driven subjects
alike, change `delay: 2m` or `delay: 15s` to `delay: 2s`:

```bash
perl -pi -e 's/^(\s*delay:) (2m|15s)$/$1 2s/' STATES/*/watch.yaml
```

It takes effect at each one's next wait.

#### Upgrade botwatch to 0.12 first

Summarizers need botwatch 0.12 or later: `supercompactor status` sees a watch
by the lock botwatch holds on its state file from 0.12, so a summarizer waiting
with an older botwatch reads as `stopped`. Upgrade botwatch before starting a
keeper, or it has each such summarizer start a second watch.

#### Keep `instructions.md` beside a copied brief

The summarizer brief's Records and Rules sections move to
`supercompactor/instructions.md`, which `docs/summarizer.md` links to by a
relative path. A summarizer given a copy of the brief, rather than its path in
a checkout, needs that file at the same relative path.
