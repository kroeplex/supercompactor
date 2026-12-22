# Changelog

<!--
  Do NOT hand-write `### Changes` - the release tooling generates it from merged
  PR titles. Other subsections like `### Deployment notes` are hand-written. Anything
  written under `## [Unreleased]` will be included in the next release.
  See https://github.com/kroeplex/dev-docs/blob/main/docs/changelog-convention.md
-->

## [Unreleased]

### Deployment notes

#### Move each store's asks to its branch's chain

A branch's asks are now on `refs/needs/<branch>`, not `refs/heads/needs`. With
every writer of the store stopped, move the chain, so it carries on from the
last ask:

```bash
git -C STORE update-ref --stdin <<'EOF'
start
create refs/needs/main refs/heads/needs
delete refs/heads/needs
commit
EOF
```

Point each reader waiting on `refs/heads/needs` at `refs/needs/main`, from its
current commit: the move keeps the chain, so the reader sees no new commit.

To give a store's branch a name of its own, such as its machine's, rename it with
the writers stopped: `git -C STORE branch -m main NAME`, and then
`refs/needs/main` to `refs/needs/NAME` the same way. The commits stay as they
are.

#### Upgrade every store writer together

`refs/heads/needs` becomes a chain of its own, one commit per ask. Upgrade
every install that writes a store together: an older one moves the ref back
onto `main`, which a reader sees as a forced move. A reader waiting on the ref
needs no change; at the switch it sees one new commit.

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
