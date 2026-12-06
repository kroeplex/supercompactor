"""The git driver: a local repo with one log file per subject.

Each append is one commit, so a commit is a cursor across every subject. Appends
take a lock on the repo, so any number of writers can share it; pushing to a
remote is left to a single pusher.
"""

import asyncio
import contextlib
import fcntl
import json
from . import _store
from ._record import Record
from collections.abc import AsyncIterator
from collections.abc import Sequence
from pathlib import Path

LOG_NAME = 'log.jsonl'
"""Each subject's log, at ``<subject>/log.jsonl``."""

NEEDS_REF = 'refs/heads/needs'
"""Moved to each commit with a ``needs_*`` record, for a reader to wait on."""

_LOG_PATHSPEC = f':(glob)*/{LOG_NAME}'

_LOCK_NAME = 'supercompactor.lock'
"""The append lock, in the repo's git directory."""

_COMMIT_OPTIONS = ('-c', 'commit.gpgsign=false')
"""Store commits are machine-written, so a signing prompt has no one to answer it."""


class GitError(_store.StoreError):
    """A git command failed."""


class GitStore:
    """The stream in a local git repo."""

    def __init__(self, path: Path) -> None:
        self.path = path

    @classmethod
    async def init(cls, path: Path) -> 'GitStore':
        """Create a store at ``path``, or open the one already there."""
        path.mkdir(parents=True, exist_ok=True)
        store = cls(path)
        await store._git('init', '-q', '-b', 'main')
        return store

    async def _git(self, *args: str) -> str:
        process = await asyncio.create_subprocess_exec(
            'git',
            '-C',
            str(self.path),
            *args,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
        )
        stdout, stderr = await process.communicate()
        if process.returncode != 0:
            raise GitError(f'git {args[0]}: {stderr.decode().strip()}')
        return stdout.decode()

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
        git_dir = Path((await self._git('rev-parse', '--absolute-git-dir')).strip())
        with open(git_dir / _LOCK_NAME, 'w', encoding='utf-8') as lock:
            await asyncio.to_thread(fcntl.flock, lock, fcntl.LOCK_EX)
            yield

    async def _restore(self, paths: Sequence[str]) -> None:
        """Undo a writer's uncommitted changes to ``paths``, such as a partial line.

        Only called under the lock, so the changes are a crashed writer's.
        """
        status = await self._git(
            'status',
            '--porcelain',
            '--untracked-files=all',
            '--',
            *paths,
        )
        dirty = [line[3:] for line in status.splitlines()]
        if dirty:
            committed = set()
            if await self._has_head():
                listing = await self._git(
                    'ls-tree', '--name-only', 'HEAD', '--', *dirty
                )
                committed = set(listing.splitlines())
            if committed:
                await self._git('checkout', 'HEAD', '--', *sorted(committed))
            for path in set(dirty) - committed:
                await self._git('rm', '-q', '--cached', '--ignore-unmatch', '--', path)
                (self.path / path).unlink(missing_ok=True)

    async def append(self, records: Sequence[Record]) -> str:
        if not records:
            raise ValueError('nothing to append')
        lines: dict[str, list[str]] = {}
        for record in records:
            lines.setdefault(f'{record.subject}/{LOG_NAME}', []).append(
                record.to_json(),
            )
        paths = sorted(lines)
        message = '; '.join(
            f'{record.subject}: {record.type} {record.topic}' for record in records
        )
        needs = any(record.type.startswith('needs_') for record in records)
        async with self._locked():
            await self._restore(paths)
            for path, new_lines in lines.items():
                log = self.path / path
                log.parent.mkdir(exist_ok=True)
                with open(log, 'a', encoding='utf-8') as file:
                    file.writelines(f'{line}\n' for line in new_lines)
            await self._git('add', '--', *paths)
            await self._git(
                *_COMMIT_OPTIONS,
                'commit',
                '-q',
                '--no-verify',
                '-m',
                message,
                '--',
                *paths,
            )
            cursor = (await self._git('rev-parse', 'HEAD')).strip()
            if needs:
                await self._git('update-ref', NEEDS_REF, cursor)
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
        if await self._has_head():
            if since is not None:
                await self._check_cursor(since)
            log = await self._git(
                'log',
                '--reverse',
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
            log = await self._git('show', f'HEAD:{subject}/{LOG_NAME}')
            records = [json.loads(line) for line in log.splitlines() if line]
        return records


def _parse_log(log: str) -> list[_store.Entry]:
    """The records added by each commit in ``git log -p --unified=0`` output."""
    entries: list[_store.Entry] = []
    commit = ''
    for line in log.splitlines():
        if line.startswith('commit '):
            commit = line.removeprefix('commit ')
        elif line.startswith('+') and not line.startswith('+++ '):
            entries.append(_store.Entry(cursor=commit, record=json.loads(line[1:])))
        elif line.startswith('-') and not line.startswith('--- '):
            raise _store.StoreError(
                f'commit {commit} rewrote a log; logs are append-only'
            )
    return entries
