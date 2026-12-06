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
"""The latest commit with a live ``needs_*`` record, for a reader to wait on."""

_NEEDS_GREP = ': needs_'
"""How a commit message names a live ``needs_*`` record (see ``_describe``)."""

_LOG_PATHSPEC = f':(glob)*/{LOG_NAME}'

_LOCK_NAME = 'supercompactor.lock'
"""The append lock, in the repo's git directory."""

_STALE_INDEX_LOCK_SECONDS = 60
"""An ``index.lock`` this old, seen under the append lock, is a dead writer's."""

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


def _describe(records: Sequence[_record.Record]) -> str:
    """A commit message naming each record, which ``NEEDS_REF`` relies on.

    A backfilled record reads ``<subject>: backfill <type> <topic>``, so a
    backfilled ``needs_*`` record doesn't move ``NEEDS_REF``.
    """
    return '; '.join(
        f'{record.subject}: {'backfill ' if record.backfill else ''}'
        f'{record.type} {record.topic}'
        for record in records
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
            index_lock = git_dir / 'index.lock'
            with contextlib.suppress(FileNotFoundError):
                age = time.time() - index_lock.stat().st_mtime
                if age > _STALE_INDEX_LOCK_SECONDS:
                    index_lock.unlink()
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

    async def _sync_needs(self) -> None:
        """Move ``NEEDS_REF`` to the latest commit with a live ``needs_*`` record.

        A failure is logged rather than raised, since the records it follows
        have landed; the next append tries again.
        """
        latest = await self._git(
            'log',
            '-1',
            '--format=%H',
            '--fixed-strings',
            f'--grep={_NEEDS_GREP}',
            'HEAD',
        )
        current = await self._git('for-each-ref', '--format=%(objectname)', NEEDS_REF)
        if latest.strip() and latest.strip() != current.strip():
            try:
                await self._git('update-ref', NEEDS_REF, latest.strip())
            except GitError as error:
                _LOGGER.warning(
                    '%s not moved; the next append retries: %s', NEEDS_REF, error
                )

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
                _describe(records),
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
