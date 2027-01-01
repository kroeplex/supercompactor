"""Copies of what ``compare`` runs both versions on, so that nothing real changes."""

import argparse
import contextlib
import json
import os
import shutil
import subprocess
import sys
import time
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path
from tests._differences import Json

_COPY_TRIES = 10


@dataclass(frozen=True)
class Subject:
    """A subject with a session, and the copies of its transcripts."""

    name: str
    session: str
    transcripts: tuple[Path, ...]
    """The current one last."""


@dataclass(frozen=True)
class Inputs:
    """The copies that both versions read."""

    store: Path
    states: Path
    sessions: Path
    projects: Path
    subjects: tuple[Subject, ...]

    @property
    def where(self) -> tuple[str, ...]:
        """The options that point a ``claude-code`` command at the copies."""
        return (
            f'--sessions-dir={self.sessions}',
            f'--projects-dir={self.projects}',
        )


def run_git(repo: Path, *args: str) -> str:
    return subprocess.run(
        ['git', '-C', str(repo), *args],
        capture_output=True,
        check=True,
        encoding='utf-8',
        env={**os.environ, 'GIT_OPTIONAL_LOCKS': '0'},
    ).stdout


def copy_files(source: Path, target: Path) -> None:
    """Copy a file or directory with its times, sharing its blocks with the original
    where the file system can, so that gigabytes of transcripts cost nothing.

    Links are followed, so that nothing in the copy leads back to the original.
    """
    target.parent.mkdir(parents=True, exist_ok=True)
    command = (
        ['/bin/cp', '-cRLp']
        if sys.platform == 'darwin'
        else ['cp', '-RLp', '--reflink=auto']
    )
    subprocess.run([*command, str(source), str(target)], check=True)


def _check_apart(store: Path) -> None:
    """Check that git, run in a copied store, would write only inside it, which isn't
    so for a worktree of another repo."""
    places = run_git(
        store,
        'rev-parse',
        '--path-format=absolute',
        '--git-dir',
        '--git-common-dir',
        '--show-toplevel',
    ).splitlines()
    if not all(Path(place).resolve().is_relative_to(store) for place in places):
        raise SystemExit('compare: the store shares its git directory with another')


def _copy_store(source: Path, target: Path) -> None:
    """Copy a store that may be in use: again, if an append was under way."""
    for _ in range(_COPY_TRIES):
        refs = run_git(source, 'for-each-ref')
        with contextlib.suppress(subprocess.CalledProcessError):
            copy_files(source, target)
            _check_apart(target)
            if (
                run_git(target, 'for-each-ref') == refs
                and not run_git(target, 'status', '--porcelain')
                and not (target / '.git' / 'index.lock').exists()
            ):
                break
        shutil.rmtree(target, ignore_errors=True)
        time.sleep(0.5)
    else:
        raise SystemExit(f'compare: {source} kept changing while it was copied')


def _list_sessions_dirs() -> list[Path]:
    base = (
        Path.home() / 'Library' / 'Application Support'
        if sys.platform == 'darwin'
        else Path(os.environ.get('XDG_CONFIG_HOME', Path.home() / '.config'))
    )
    return sorted(base.glob('Claude*/claude-code-sessions'))


def _get_activity(record: dict[str, Json]) -> float:
    value = record.get('lastActivityAt')
    return value if isinstance(value, int | float) else 0


def _copy_records(
    session: str, sessions_dirs: Sequence[Path], target: Path
) -> list[str]:
    """Copy a session's record in each profile that has one, and return the IDs of its
    transcripts, the current one last."""
    newest: dict[str, Json] = {}
    for i, sessions_dir in enumerate(sessions_dirs):
        for path in sessions_dir.glob(f'*/*/{session}.json'):
            account, organization = path.parts[-3:-1]
            copy = target / f'{i}-{account}' / organization / path.name
            copy_files(path, copy)
            record = json.loads(copy.read_bytes())
            if _get_activity(record) >= _get_activity(newest):
                newest = record
    prior = newest.get('priorCliSessionIds')
    names = [*(prior if isinstance(prior, list) else []), newest.get('cliSessionId')]
    return [name for name in names if isinstance(name, str)]


def _copy_transcripts(
    names: Sequence[str], projects: Path, target: Path
) -> tuple[Path, ...]:
    """Copy the transcripts with these IDs that still exist, with their subagents'."""
    copies = []
    for path in (path for name in names for path in projects.glob(f'*/{name}.jsonl')):
        copy = target / path.parent.name / path.name
        if not copy.exists():
            copy_files(path, copy)
            subagents = path.with_suffix('') / 'subagents'
            if subagents.is_dir():
                copy_files(subagents, copy.with_suffix('') / 'subagents')
        copies.append(copy)
    return tuple(copies)


def copy_inputs(args: argparse.Namespace, root: Path) -> Inputs:
    """Copy everything that the chosen subjects need.

    A subject whose session or transcript is gone stays in, since how that's reported
    counts too, but gets no case of its own.
    """
    _copy_store(args.store, root / 'store')
    (root / 'states').mkdir()
    for name in ('sessions', 'projects'):
        (root / name).mkdir()
    subjects = []
    for path in sorted(args.states.glob('*/session')):
        name = path.parent.name
        if not args.subject or name in args.subject:
            copy_files(path.parent, root / 'states' / name)
            session = path.read_text(encoding='utf-8').strip()
            names = _copy_records(
                session,
                [args.sessions_dir] if args.sessions_dir else _list_sessions_dirs(),
                root / 'sessions',
            )
            transcripts = _copy_transcripts(names, args.projects_dir, root / 'projects')
            if transcripts:
                subjects.append(Subject(name, session, transcripts))
    if not subjects:
        raise SystemExit('compare: none of these subjects has a transcript')
    return Inputs(
        store=root / 'store',
        states=root / 'states',
        sessions=root / 'sessions',
        projects=root / 'projects',
        subjects=tuple(subjects),
    )


def list_files(*directories: Path) -> set[tuple[str, int, int]]:
    """Each file, with its size and time, to see whether any has changed."""
    return {
        (str(path), path.stat().st_size, path.stat().st_mtime_ns)
        for directory in directories
        for path in directory.rglob('*')
        if path.is_file()
    }
