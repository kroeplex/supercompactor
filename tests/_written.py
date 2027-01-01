"""What a command did to a store, in words that two versions can be compared by."""

import contextlib
import re
import subprocess
from collections.abc import Mapping
from pathlib import Path
from tests import _copies

_NEEDS = 'refs/needs/'

_DIFF_OPTIONS = (
    *('--no-color', '--no-ext-diff', '--no-textconv', '--no-renames', '--text'),
    *('--unified=0', '--src-prefix=a/', '--dst-prefix=b/'),
)
"""What keeps the user's git config from changing how a diff looks."""

_LOG_OPTIONS = ('--no-color', '--no-show-signature')
"""The same for a log."""

_NO_NEWLINE = '\\'
"""How git starts the line that says a file doesn't end in a newline."""


def read_refs(store: Path) -> dict[str, str]:
    """The commit that each ref of a store is at, ``HEAD`` among them."""
    refs = _copies.run_git(store, 'for-each-ref', '--format=%(refname) %(objectname)')
    return {
        'HEAD': _copies.run_git(store, 'rev-parse', 'HEAD').strip(),
        **dict(line.split(' ') for line in refs.splitlines()),
    }


def _list_records(store: Path, before: str) -> dict[str, list[str]]:
    """The lines that each file got since a commit."""
    records: dict[str, list[str]] = {}
    path = ''
    for line in _copies.run_git(
        store, 'diff', *_DIFF_OPTIONS, before, 'HEAD'
    ).splitlines():
        if line.startswith(('--- a/', '+++ b/')):
            path = line[len('+++ b/') :]
        elif line.startswith(('--- ', '+++ ')):
            pass
        elif line.startswith(('+', _NO_NEWLINE)):
            records.setdefault(path, []).append(line.removeprefix('+'))
        elif line.startswith('-'):
            records.setdefault(path, []).append('a record was removed')
    return records


def _list_named(store: Path, *commits: str) -> list[str]:
    """Each record that these commits' titles name. Which commit a record went in is a
    matter of timing, so that isn't told."""
    titles = _copies.run_git(
        store, 'log', *_LOG_OPTIONS, '--format=%s', *commits
    ).splitlines()
    return sorted(name for title in titles for name in title.split('; ') if name)


def _list_asks(store: Path, commit: str) -> list[str]:
    """The asks that a commit of a chain names, and whether the commit that it says has
    them does."""
    body = _copies.run_git(store, 'log', *_LOG_OPTIONS, '-1', '--format=%b', commit)
    holder = body.partition('Commit: ')[2].split()
    held: list[str] = []
    with contextlib.suppress(subprocess.CalledProcessError):
        held = _list_named(store, '-1', *holder) if holder else []
    return [
        ask if ask in held else f'{ask}, which the commit it names lacks'
        for ask in _list_named(store, '-1', commit)
    ]


def _describe_ref(
    store: Path,
    before: str | None,
    after: str | None,
) -> str:
    if after is None:
        description = 'is gone'
    elif before is None:
        description = 'is new'
    elif before == after:
        description = 'is as it was'
    elif _copies.run_git(store, 'rev-list', '--max-count=1', before, f'^{after}'):
        description = 'was rewritten'
    else:
        description = 'moved on'
    return description


def _list_locks(store: Path) -> list[str]:
    """The files that keep git from writing. Its upkeep in the background can have one
    among the objects, and the store's own lock stays there by design."""
    directory = store / '.git'
    return sorted(
        str(path.relative_to(directory))
        for path in directory.rglob('*.lock')
        if path.name != 'supercompactor.lock' and 'objects' not in path.parts
    )


def _list_uncommitted(store: Path) -> list[str]:
    lines = _copies.run_git(
        store, 'status', '--porcelain', '--untracked-files=all', '--ignored'
    ).splitlines()
    # Whether an untracked file is ignored is up to the user's git config.
    return [re.sub('^!!', '??', line) for line in lines]


def describe_changes(store: Path, before: Mapping[str, str]) -> dict[str, str]:
    """What a store got since its refs were as ``before``, each part by a name."""
    after = read_refs(store)
    chains = {
        ref: _copies.run_git(
            store, 'rev-list', commit, *([f'^{before[ref]}'] if ref in before else [])
        ).split()
        for ref, commit in after.items()
        if ref.startswith(_NEEDS)
    }
    parts = {
        **{
            f'records of {path}': lines
            for path, lines in _list_records(store, before['HEAD']).items()
        },
        'commits': _list_named(store, f'{before['HEAD']}..HEAD'),
        **{
            f'asks on {ref}': sorted(
                ask for commit in commits for ask in _list_asks(store, commit)
            )
            for ref, commits in chains.items()
        },
        'number of commits': [
            _copies.run_git(
                store, 'rev-list', '--count', f'{before['HEAD']}..HEAD'
            ).strip()
        ],
        'refs': [
            f'{ref} {_describe_ref(store, before.get(ref), after.get(ref))}'
            for ref in sorted({*before, *after})
        ],
        'files that differ from the last commit': _list_uncommitted(store),
        'locks left': _list_locks(store),
    }
    return {name: '\n'.join(lines) for name, lines in parts.items()}
