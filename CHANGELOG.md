# Changelog

<!--
  Do NOT hand-write `### Changes` - the release tooling generates it from merged
  PR titles. Other subsections like `### Deployment notes` are hand-written. Anything
  written under `## [Unreleased]` will be included in the next release.
  See https://github.com/kroeplex/dev-docs/blob/main/docs/changelog-convention.md
-->

## [Unreleased]

## <span id="0-1-0" /> [0.1.0](https://github.com/kroeplex/supercompactor/releases/tag/0.1.0) - 2027-01-02

### Changes

* Propose a summarizer per agent session, keeping an orchestrator aware without turn reports ([#1](https://github.com/kroeplex/supercompactor/pull/1))
* Append, read and render records in a git store, and read Claude Code transcripts ([#2](https://github.com/kroeplex/supercompactor/pull/2))
* Keep a summarizer's read cursor in its state directory ([#3](https://github.com/kroeplex/supercompactor/pull/3))
* Catch up on past turns in windows, with backfilled records that readers order by when they happened ([#4](https://github.com/kroeplex/supercompactor/pull/4))
* Wake a needs reader once per ask, with a needs chain of its own ([#5](https://github.com/kroeplex/supercompactor/pull/5))
* Wake a needs reader for new asks only, not for a wait that continues ([#6](https://github.com/kroeplex/supercompactor/pull/6))
* Show whether each summarizer is keeping up, and keep summarizers alive across restarts ([#7](https://github.com/kroeplex/supercompactor/pull/7))
* Show prompts that arrive mid-turn in a summarizer's view of a transcript ([#9](https://github.com/kroeplex/supercompactor/pull/9))
* Say what a needs record asks for, in an action line a dashboard can show ([#10](https://github.com/kroeplex/supercompactor/pull/10))
* Name the refused command a needs record waits on, for an approve-in-session button ([#11](https://github.com/kroeplex/supercompactor/pull/11))
* Put every pull request, issue or thread a record names into its links ([#12](https://github.com/kroeplex/supercompactor/pull/12))
* Let a summarizer sleep through its subject's routine turns ([#13](https://github.com/kroeplex/supercompactor/pull/13))
* Say how to retire a summarizer: archive it, then move its state directory aside ([#14](https://github.com/kroeplex/supercompactor/pull/14))
* Bound a summarizer's cost by rolling it to a fresh session past a context cap ([#15](https://github.com/kroeplex/supercompactor/pull/15))
* Have a summarizer stop its own wait when it's retired, before its session is archived ([#16](https://github.com/kroeplex/supercompactor/pull/16))
* Wake a summarizer whose wait is on a transcript its subject has left ([#17](https://github.com/kroeplex/supercompactor/pull/17))
* Have a summarizer re-read its brief after its context is compacted ([#18](https://github.com/kroeplex/supercompactor/pull/18))
* Reserve RFC 0002 - Drive a summarizer with one stateless headless call per wake
* RFC: drive a summarizer with one stateless headless call per wake ([#19](https://github.com/kroeplex/supercompactor/pull/19))
* Keep a summarizer's records within about a minute of its subject's turns ([#20](https://github.com/kroeplex/supercompactor/pull/20))
* Summarize subjects without a session: one model call per window ([#21](https://github.com/kroeplex/supercompactor/pull/21))
* Re-arm drive on a subject's moved session ([#22](https://github.com/kroeplex/supercompactor/pull/22))
* Show the task-list step a subject's latest turn left in progress ([#23](https://github.com/kroeplex/supercompactor/pull/23))
* Summarize a turn 2 seconds after it ends, not 15 ([#24](https://github.com/kroeplex/supercompactor/pull/24))
* Write each call's instructions and schema fresh, so a long-running drive keeps working ([#25](https://github.com/kroeplex/supercompactor/pull/25))
* Find sessions in the desktop app's other profiles, not only the default one ([#26](https://github.com/kroeplex/supercompactor/pull/26))
* Share a store between machines, a branch per machine, read as one ([#27](https://github.com/kroeplex/supercompactor/pull/27))
* Read a turn end that lands during drive's model call ([#28](https://github.com/kroeplex/supercompactor/pull/28))
* Keep drive summarizing under a slow git: commit queued appends together, and drop stray needs-only fields ([#29](https://github.com/kroeplex/supercompactor/pull/29))
* Never re-send a call the model's safeguards stopped ([#30](https://github.com/kroeplex/supercompactor/pull/30))
* Flag sessions the model's safeguards stopped, and hold them once switched on ([#31](https://github.com/kroeplex/supercompactor/pull/31))
* Hold the same sessions on every machine reading a store, and record flags of sessions drive doesn't summarize ([#32](https://github.com/kroeplex/supercompactor/pull/32))
* Skip a session not on this machine in flag scan ([#33](https://github.com/kroeplex/supercompactor/pull/33))
* Report every new stop to --on-flag, held or not ([#34](https://github.com/kroeplex/supercompactor/pull/34))
* Note that a cancellation can lose a stop's on-flag notice ([#35](https://github.com/kroeplex/supercompactor/pull/35))
* Mark a session as contaminated, for a reason, rather than flagged ([#36](https://github.com/kroeplex/supercompactor/pull/36))
* Blank keys and tokens in what supercompactor passes on and stores ([#37](https://github.com/kroeplex/supercompactor/pull/37))
* Move the command line's parser into a module of its own ([#38](https://github.com/kroeplex/supercompactor/pull/38))
* Report which of a session's turns had a reply stopped ([#39](https://github.com/kroeplex/supercompactor/pull/39))
* Count a subagent resumed by SendMessage as something a session waits on ([#40](https://github.com/kroeplex/supercompactor/pull/40))
* Look for stopped replies without parsing whole transcripts ([#41](https://github.com/kroeplex/supercompactor/pull/41))
* Read a long session's newest messages in under a second, not 17 ([#42](https://github.com/kroeplex/supercompactor/pull/42))
* Compare two versions of supercompactor on real sessions ([#43](https://github.com/kroeplex/supercompactor/pull/43))
* Read a message that was cut in the middle of an emoji ([#46](https://github.com/kroeplex/supercompactor/pull/46))
* Hold a session whose mark or records can't be read ([#45](https://github.com/kroeplex/supercompactor/pull/45))
* Run none of the user's git hooks in the store ([#49](https://github.com/kroeplex/supercompactor/pull/49))
* Let drive's wait before a retry be set ([#50](https://github.com/kroeplex/supercompactor/pull/50))
* Hold back a session whose directories can't be read ([#48](https://github.com/kroeplex/supercompactor/pull/48))
* Find stopped replies in workflows' subagents, and refuse a broken session record ([#56](https://github.com/kroeplex/supercompactor/pull/56))
* Hold a session whose stop has no time, and when the switch-on can't be reached ([#58](https://github.com/kroeplex/supercompactor/pull/58))
* Blank GitHub's new app tokens, and keys shown with line numbers ([#64](https://github.com/kroeplex/supercompactor/pull/64))
* Keep the commit of a killed append from undoing the next one ([#77](https://github.com/kroeplex/supercompactor/pull/77))
* Clear the times that version 1.0 keeps for a subject once they're out of date ([#98](https://github.com/kroeplex/supercompactor/pull/98))
* Propose rewriting supercompactor in Rust, reading each transcript once ([#44](https://github.com/kroeplex/supercompactor/pull/44))
* Say in the README that drive and wait need botwatch ([#103](https://github.com/kroeplex/supercompactor/pull/103))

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
