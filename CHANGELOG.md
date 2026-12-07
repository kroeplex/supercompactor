# Changelog

<!--
  Do NOT hand-write `### Changes` - the release tooling generates it from merged
  PR titles. Other subsections like `### Deployment notes` are hand-written. Anything
  written under `## [Unreleased]` will be included in the next release.
  See https://github.com/kroeplex/dev-docs/blob/main/docs/changelog-convention.md
-->

## [Unreleased]

### Deployment notes

`refs/heads/needs` becomes a chain of its own, one commit per ask. Upgrade
every install that writes a store together: an older one moves the ref back
onto `main`, which a reader sees as a forced move. A reader waiting on the ref
needs no change; at the switch it sees one new commit.
