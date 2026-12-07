"""The git driver: a local repo with one log file per subject.

Each append is one commit, so a commit is a cursor across every subject. Appends
take a lock on the repo, so any number of writers can share it; pushing to a
remote is left to a single pusher.
"""

import asyncio
import contextlib
import fcntl
import json
import logging
import os
import time
from . import _record
from . import _store
from collections.abc import AsyncIterator
from collections.abc import Sequence
from pathlib import Path

LOG_NAME = 'log.jsonl'
"""Each subject's log, at ``<subject>/log.jsonl``."""

NEEDS_REF = 'refs/heads/needs'
"""A chain of its own, one commit per batch with a new ask, for a reader to wait on.

Each commit has an empty tree, a subject naming the batch's new asks, and a
``Main:`` trailer naming the commit on ``main`` that holds them, so a reader
waiting on the ref is woken once per new ask, not for every commit ``main``
got in between.
"""

_MAIN_TRAILER = 'Main'
"""The trailer on a ``NEEDS_REF`` commit naming its commit on ``main``."""

_NEEDS_GREP = ': needs_'
"""How a commit message names a new ask (see ``_describe_record``)."""

_SEPARATOR = '; '
"""Between the records a commit message names."""

_LOG_PATHSPEC = f':(glob)*/{LOG_NAME}'

_LOCK_NAME = 'supercompactor.lock'
"""The append lock, in the repo's git directory."""

_STALE_LOCK_SECONDS = 60
"""A git lock file this old, seen under the append lock, is a dead writer's."""

_GIT_LOCKS = ('index.lock', 'refs/heads/main.lock', 'refs/heads/needs.lock')
"""The git lock files an append takes, relative to the git directory."""

_REPO_VARIABLES = frozenset(
    {
        'GIT_ALTERNATE_OBJECT_DIRECTORIES',
        'GIT_COMMON_DIR',
        'GIT_DIR',
        'GIT_INDEX_FILE',
        'GIT_NAMESPACE',
        'GIT_OBJECT_DIRECTORY',
        'GIT_WORK_TREE',
    },
)
"""Environment variables that would point git at another repo or index."""

_LOGGER = logging.getLogger(__name__)

_COMMIT_OPTIONS = ('-c', 'commit.gpgsign=false')
"""Store commits are machine-written, so a signing prompt has no one to answer it."""


class GitError(_store.StoreError):
    """A git command failed."""


def _describe_record(record: _record.Record, repeat: bool) -> str:
    """How a commit message names a record.

    A backfilled record reads ``<subject>: backfill <type> <topic>``, and a
    repeated ask ``<subject>: still <type> <topic>``, so neither matches
    ``_NEEDS_GREP`` and reaches ``NEEDS_REF``; any other record reads
    ``<subject>: <type> <topic>``.
    """
    if record.backfill:
        marker = 'backfill '
    elif repeat:
        marker = 'still '
    else:
        marker = ''
    return f'{record.subject}: {marker}{record.type} {record.topic}'


def _describe(
    records: Sequence[_record.Record],
    repeats: frozenset[int] = frozenset(),
) -> str:
    """A commit message naming each record; ``repeats`` holds repeated asks' indexes."""
    return _SEPARATOR.join(
        _describe_record(record, i in repeats) for i, record in enumerate(records)
    )


def _parse_record(line: str, where: str) -> dict[str, object]:
    try:
        record = json.loads(line)
    except json.JSONDecodeError as error:
        raise _store.StoreError(f'{where} holds a line that isn\'t JSON') from error
    if not isinstance(record, dict):
        raise _store.StoreError(f'{where} holds a line that isn\'t a JSON object')
    return record


def _parse_log(log: str) -> list[_store.Entry]:
    """The records added by each commit in ``git log -p --unified=0`` output."""
    entries: list[_store.Entry] = []
    commit = ''
    for line in log.split('\n'):
        if line.startswith('commit '):
            commit = line.removeprefix('commit ')
        elif line.startswith('+') and not line.startswith('+++ '):
            record = _parse_record(line[1:], f'commit {commit}')
            entries.append(_store.Entry(cursor=commit, record=record))
        elif line.startswith('-') and not line.startswith('--- '):
            raise _store.StoreError(
                f'commit {commit} rewrote a log; logs are append-only',
            )
    return entries


class GitStore:
    """The stream in a local git repo."""

    def __init__(self, path: Path) -> None:
        self.path = path.absolute()

    @classmethod
    async def init(cls, path: Path) -> 'GitStore':
        """Create a store at ``path``, or open the one already there."""
        path.mkdir(parents=True, exist_ok=True)
        store = cls(path)
        await store._run('git', '-C', str(store.path), 'init', '-q', '-b', 'main')
        return store

    async def _run(self, *command: str) -> str:
        environment = {
            name: value
            for name, value in os.environ.items()
            if name not in _REPO_VARIABLES
        }
        process = await asyncio.create_subprocess_exec(
            *command,
            stdin=asyncio.subprocess.DEVNULL,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
            env=environment,
        )
        stdout, stderr = await process.communicate()
        if process.returncode != 0:
            raise GitError(f'git failed: {stderr.decode().strip()}')
        return stdout.decode()

    def _find_git_dir(self) -> Path:
        git_dir = self.path / '.git'
        if not git_dir.is_dir():
            raise _store.StoreError(
                f'{self.path} is not a store; create it with `supercompactor init`',
            )
        return git_dir

    async def _git(self, *args: str) -> str:
        """Run git on this store's repo only, whatever repo encloses it."""
        return await self._run(
            'git',
            '-C',
            str(self.path),
            f'--git-dir={self._find_git_dir()}',
            f'--work-tree={self.path}',
            *args,
        )

    async def _has_head(self) -> bool:
        try:
            await self._git('rev-parse', '--verify', '-q', 'HEAD')
        except GitError:
            has_head = False
        else:
            has_head = True
        return has_head

    @contextlib.asynccontextmanager
    async def _locked(self) -> AsyncIterator[None]:
        git_dir = self._find_git_dir()
        with open(git_dir / _LOCK_NAME, 'w', encoding='utf-8') as lock:
            await asyncio.to_thread(fcntl.flock, lock, fcntl.LOCK_EX)
            for name in _GIT_LOCKS:
                with contextlib.suppress(FileNotFoundError):
                    git_lock = git_dir / name
                    if time.time() - git_lock.stat().st_mtime > _STALE_LOCK_SECONDS:
                        git_lock.unlink()
            yield

    async def _restore(self, paths: Sequence[str]) -> None:
        """Undo uncommitted changes to ``paths``, such as a partial line.

        Called under the lock, so the changes are a crashed writer's.
        """
        status = await self._git(
            'status',
            '--porcelain',
            '--untracked-files=all',
            '--ignored',
            '--',
            *paths,
        )
        dirty = [line[3:] for line in status.splitlines()]
        if dirty:
            committed = set()
            if await self._has_head():
                listing = await self._git(
                    'ls-tree',
                    '--name-only',
                    'HEAD',
                    '--',
                    *dirty,
                )
                committed = set(listing.splitlines())
            if committed:
                await self._git('checkout', 'HEAD', '--', *sorted(committed))
            for path in set(dirty) - committed:
                await self._git('rm', '-q', '--cached', '--ignore-unmatch', '--', path)
                (self.path / path).unlink(missing_ok=True)

    def _check_ends_in_newline(self, path: str) -> None:
        log = self.path / path
        if log.exists() and log.stat().st_size:
            with open(log, 'rb') as file:
                file.seek(-1, os.SEEK_END)
                if file.read(1) != b'\n':
                    raise _store.StoreError(
                        f'{path} doesn\'t end in a newline, so it can\'t be appended to',
                    )

    async def _is_ancestor(self, commit: str) -> bool:
        try:
            await self._git('merge-base', '--is-ancestor', commit, 'HEAD')
        except GitError:
            is_ancestor = False
        else:
            is_ancestor = True
        return is_ancestor

    async def _read_main(self, tip: str) -> str:
        """The commit on ``main`` a chain commit names, or the tip itself.

        The ``Main:`` line is read from the body directly, so trailer config
        such as ``trailer.separators`` can't hide it. A tip without one is in
        the previous form: a commit on ``main`` itself.
        """
        body = await self._git('log', '-1', '--format=%b', tip)
        lines = [
            line.removeprefix(f'{_MAIN_TRAILER}: ').strip()
            for line in body.splitlines()
            if line.startswith(f'{_MAIN_TRAILER}: ')
        ]
        return lines[-1] if lines else tip

    async def _find_asks(self, tip: str) -> list[tuple[str, str]]:
        """The commits on ``main`` with a new ask that the chain is missing.

        They're the ones after the commit the chain's tip names, oldest first.
        With no tip, or one naming a commit outside ``main``'s history, only
        the latest ask counts, so a chain doesn't replay old ones.

        Returns:
            Each ask's commit and its message's subject.
        """
        recorded = await self._read_main(tip) if tip else ''
        if recorded and await self._is_ancestor(recorded):
            since: tuple[str, ...] = ('--reverse', f'{recorded}..HEAD')
        else:
            since = ('-1', 'HEAD')
        log = await self._git(
            'log',
            *since,
            '--format=%H %s',
            '--fixed-strings',
            f'--grep={_NEEDS_GREP}',
        )
        return [
            (commit, subject)
            for commit, _, subject in (line.partition(' ') for line in log.splitlines())
        ]

    async def _sync_needs(self) -> None:
        """Add a ``NEEDS_REF`` commit for each batch with a new ask it lacks.

        A failure is logged rather than raised, since the records it follows
        have landed; the next append adds what's missing.
        """
        try:
            tip = (
                await self._git('for-each-ref', '--format=%(objectname)', NEEDS_REF)
            ).strip()
            asks = await self._find_asks(tip)
            parent = tip
            for commit, subject in asks:
                ask = _SEPARATOR.join(
                    part for part in subject.split(_SEPARATOR) if _NEEDS_GREP in part
                )
                parent = (
                    await self._git(
                        *_COMMIT_OPTIONS,
                        'commit-tree',
                        (await self._git('mktree')).strip(),
                        *(('-p', parent) if parent else ()),
                        '-m',
                        ask,
                        '-m',
                        f'{_MAIN_TRAILER}: {commit}',
                    )
                ).strip()
            if parent != tip:
                await self._git('update-ref', NEEDS_REF, parent)
        except GitError as error:
            _LOGGER.warning(
                '%s not moved; the next append retries: %s', NEEDS_REF, error
            )

    async def _find_repeats(self, records: Sequence[_record.Record]) -> frozenset[int]:
        """Which live ``needs_*`` records repeat their topic's current ask.

        A live ``needs_*`` record repeats an ask when its topic's latest record,
        backfilled ones included, committed or earlier in the batch, is a live
        one of the same type. So a topic entering a wait, switching between the
        two, or picking up again after a catch-up is a new ask. A log that
        can't be read for this is logged, and its asks all count as new.

        Returns:
            The repeats' indexes in ``records``.
        """
        asking = {
            record.subject
            for record in records
            if record.type.startswith('needs_') and not record.backfill
        }
        latest: dict[str, dict[str, _record.Record]] = {}
        for subject in asking:
            try:
                stored = map(_record.parse_stored, await self.records(subject))
                latest[subject] = _record.find_latest(
                    record for record in stored if record is not None
                )
            except _store.StoreError as error:
                _LOGGER.warning('%s: every ask counts as new: %s', subject, error)
        repeats = set()
        for i, record in enumerate(records):
            topics = latest.get(record.subject)
            previous = topics.get(record.topic) if topics is not None else None
            if (
                record.type.startswith('needs_')
                and not record.backfill
                and previous is not None
                and not previous.backfill
                and previous.type == record.type
            ):
                repeats.add(i)
            if topics is not None and (
                previous is None or record.happened >= previous.happened
            ):
                topics[record.topic] = record
        return frozenset(repeats)

    async def append(self, records: Sequence[_record.Record]) -> str:
        if not records:
            raise ValueError('nothing to append')
        lines: dict[str, list[str]] = {}
        for record in records:
            lines.setdefault(f'{record.subject}/{LOG_NAME}', []).append(
                record.to_json(),
            )
        paths = sorted(lines)
        async with self._locked():
            await self._restore(paths)
            repeats = await self._find_repeats(records)
            for path in paths:
                self._check_ends_in_newline(path)
            for path, new_lines in lines.items():
                log = self.path / path
                log.parent.mkdir(exist_ok=True)
                with open(log, 'a', encoding='utf-8') as file:
                    file.writelines(f'{line}\n' for line in new_lines)
            await self._git('add', '-f', '--', *paths)
            await self._git(
                *_COMMIT_OPTIONS,
                'commit',
                '-q',
                '--no-verify',
                '-m',
                _describe(records, repeats),
                '--',
                *paths,
            )
            cursor = (await self._git('rev-parse', 'HEAD')).strip()
            await self._sync_needs()
        return cursor

    async def _check_cursor(self, since: str) -> None:
        try:
            await self._git('rev-parse', '--verify', '-q', f'{since}^{{commit}}')
            await self._git('merge-base', '--is-ancestor', since, 'HEAD')
        except GitError as error:
            raise _store.StoreError(
                f'{since!r} is not a commit in this store\'s history',
            ) from error

    async def read(self, since: str | None = None) -> list[_store.Entry]:
        entries: list[_store.Entry] = []
        if since is not None:
            await self._check_cursor(since)
        if await self._has_head():
            log = await self._git(
                'log',
                '--reverse',
                '--root',
                '--format=commit %H',
                '-p',
                '--unified=0',
                '--no-color',
                '--no-renames',
                '--no-ext-diff',
                'HEAD' if since is None else f'{since}..HEAD',
                '--',
                _LOG_PATHSPEC,
            )
            entries = _parse_log(log)
        return entries

    async def subjects(self) -> list[str]:
        subjects: list[str] = []
        if await self._has_head():
            listing = await self._git('ls-tree', '-r', '--name-only', 'HEAD')
            subjects = sorted(
                path.removesuffix(f'/{LOG_NAME}')
                for path in listing.splitlines()
                if path.count('/') == 1 and path.endswith(f'/{LOG_NAME}')
            )
        return subjects

    async def records(self, subject: str) -> list[dict[str, object]]:
        records: list[dict[str, object]] = []
        if subject in await self.subjects():
            path = f'{subject}/{LOG_NAME}'
            log = await self._git('show', f'HEAD:{path}')
            records = [_parse_record(line, path) for line in log.split('\n') if line]
        return records
