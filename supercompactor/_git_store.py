"""The git driver: a local repo with one log file per subject.

Each branch is one writer's, such as one machine's: its appends go to the branch
checked out. Each append is one commit, so a commit is a cursor across every
subject of its branch. Appends take a lock on the repo, so any number of
processes can append to the branch. ``subjects`` and ``records`` read every
branch, and ``read``, by cursor, the branch checked out. Copying branches between
repos is left to the caller: each has one writer, so pushing one's own and
fetching the others' never conflicts.
"""

import asyncio
import contextlib
import fcntl
import heapq
import json
import logging
import os
import time
from . import _record
from . import _store
from collections.abc import AsyncIterator
from collections.abc import Iterator
from collections.abc import Sequence
from datetime import UTC
from datetime import datetime
from pathlib import Path

LOG_NAME = 'log.jsonl'
"""Each subject's log, at ``<subject>/log.jsonl``."""

NEEDS_PREFIX = 'refs/needs/'
"""Where each branch's asks are: a chain of their own, ``refs/needs/<branch>``, one
commit per batch with a new ask, for a reader to wait on.

Each commit has an empty tree, a subject naming the batch's new asks, and a
``Commit:`` trailer naming the commit on the branch that holds them, so a reader
waiting on the ref is woken once per new ask, not for every commit the branch
got in between.
"""

_COMMIT_TRAILERS = ('Commit', 'Main')
"""The trailers on an asks commit naming its commit on the branch: the second is
how chains written when a store had one branch, ``main``, name it."""

_NEEDS_GREP = ': needs_'
"""How a commit message names a new ask (see ``_describe_record``)."""

_SEPARATOR = '; '
"""Between the records a commit message names."""

_LOG_PATHSPEC = f':(glob)*/{LOG_NAME}'

_LOCK_NAME = 'supercompactor.lock'
"""The append lock, in the repo's git directory."""

_STALE_LOCK_SECONDS = 60
"""A git lock file this old, seen under the append lock, is a dead writer's."""

_BRANCHES = 'refs/heads/'
"""Where the writers' branches are: every branch here is one."""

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
    ``_NEEDS_GREP`` and reaches the branch's asks; any other record reads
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


def _read_time(record: dict[str, object]) -> datetime | None:
    """When a record was written, if it says so in a form that can be read."""
    value = record.get('time')
    try:
        written = datetime.fromisoformat(value) if isinstance(value, str) else None
    except ValueError:
        written = None
    return written if written is not None and written.tzinfo is not None else None


def _merge_logs(logs: Sequence[Sequence[dict[str, object]]]) -> list[dict[str, object]]:
    """One subject's records from several branches' logs, each given in its own order.

    Each branch keeps its order, and the branches are interleaved by when their
    records were written, ties going to the earlier branch. A record on more than
    one branch, as when one branch began as a copy of another, is kept as many
    times as one branch has it.
    """

    def sort_keys(
        index: int, log: Sequence[dict[str, object]]
    ) -> Iterator[tuple[datetime, int, dict[str, object]]]:
        # A running maximum keeps each branch's sequence sorted, so its order
        # holds; a record without a readable time stays beside the one before it.
        latest = datetime.min.replace(tzinfo=UTC)
        for record in log:
            written = _read_time(record)
            latest = max(latest, written) if written is not None else latest
            yield latest, index, record

    merged: list[dict[str, object]] = []
    seen: dict[tuple[str, int], int] = {}
    kept: dict[str, int] = {}
    for _, index, record in heapq.merge(
        *(sort_keys(index, log) for index, log in enumerate(logs)),
        key=lambda entry: entry[:2],
    ):
        key = json.dumps(record, sort_keys=True)
        seen[key, index] = seen.get((key, index), 0) + 1
        if seen[key, index] > kept.get(key, 0):
            kept[key] = seen[key, index]
            merged.append(record)
    return merged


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
    async def init(cls, path: Path, branch: str = 'main') -> 'GitStore':
        """Create a store at ``path``, writing ``branch``, or open the one already there."""
        path.mkdir(parents=True, exist_ok=True)
        store = cls(path)
        await store._run('git', '-C', str(store.path), 'init', '-q', '-b', branch)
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

    async def branch(self) -> str:
        """The branch this store's appends go to: the one checked out.

        Raises:
            StoreError: None is checked out.
        """
        try:
            ref = (await self._git('symbolic-ref', '-q', 'HEAD')).strip()
        except GitError as error:
            raise _store.StoreError(
                f'{self.path} has no branch checked out to append to',
            ) from error
        return ref.removeprefix(_BRANCHES)

    async def needs_ref(self) -> str:
        """The ref holding this store's branch's asks (see ``NEEDS_PREFIX``)."""
        return f'{NEEDS_PREFIX}{await self.branch()}'

    async def branches(self) -> dict[str, str]:
        """Each writer's branch, by name in order, with the commit at its tip."""
        listing = await self._git(
            'for-each-ref', '--format=%(refname) %(objectname)', _BRANCHES
        )
        tips = (line.partition(' ') for line in listing.splitlines())
        return {ref.removeprefix(_BRANCHES): commit for ref, _, commit in sorted(tips)}

    @contextlib.asynccontextmanager
    async def _locked(self) -> AsyncIterator[None]:
        git_dir = self._find_git_dir()
        branch = await self.branch()
        git_locks = (
            'index.lock',
            f'{_BRANCHES}{branch}.lock',
            f'{NEEDS_PREFIX}{branch}.lock',
        )
        with open(git_dir / _LOCK_NAME, 'w', encoding='utf-8') as lock:
            await asyncio.to_thread(fcntl.flock, lock, fcntl.LOCK_EX)
            for name in git_locks:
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

    async def _read_commit(self, tip: str) -> str:
        """The commit on the branch a chain commit names, or the tip itself.

        The ``Commit:`` line, or ``Main:`` in an older chain, is read from the
        body directly, so trailer config such as ``trailer.separators`` can't
        hide it. A tip without one is in the oldest form: a commit on the branch
        itself.
        """
        body = await self._git('log', '-1', '--format=%b', tip)
        lines = [
            line.partition(': ')[2].strip()
            for line in body.splitlines()
            if line.partition(': ')[0] in _COMMIT_TRAILERS
        ]
        return lines[-1] if lines else tip

    async def _find_asks(self, tip: str) -> list[tuple[str, str]]:
        """The commits on the branch with a new ask that the chain is missing.

        They're the ones after the commit the chain's tip names, oldest first.
        With no tip, or one naming a commit outside the branch's history, only
        the latest ask counts, so a chain doesn't replay old ones.

        Returns:
            Each ask's commit and its message's subject.
        """
        recorded = await self._read_commit(tip) if tip else ''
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
        """Add an asks commit for each batch with a new ask that the chain lacks.

        A failure is logged rather than raised, since the records it follows
        have landed; the next append adds what's missing.
        """
        needs_ref = await self.needs_ref()
        try:
            tip = (
                await self._git('for-each-ref', '--format=%(objectname)', needs_ref)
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
                        f'{_COMMIT_TRAILERS[0]}: {commit}',
                    )
                ).strip()
            if parent != tip:
                await self._git('update-ref', needs_ref, parent)
        except GitError as error:
            _LOGGER.warning(
                '%s not moved; the next append retries: %s', needs_ref, error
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
        """Every record after ``since`` on the branch checked out, or every one there.

        A cursor is a commit on that branch, so this reads that writer's stream;
        ``subjects`` and ``records`` read every branch.
        """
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

    async def _list_subjects(self, commit: str) -> set[str]:
        listing = await self._git('ls-tree', '-r', '--name-only', commit)
        return {
            path.removesuffix(f'/{LOG_NAME}')
            for path in listing.splitlines()
            if path.count('/') == 1 and path.endswith(f'/{LOG_NAME}')
        }

    async def subjects(self) -> list[str]:
        """The subjects with a log on any branch."""
        subjects: set[str] = set()
        for commit in (await self.branches()).values():
            subjects |= await self._list_subjects(commit)
        return sorted(subjects)

    async def records(self, subject: str) -> list[dict[str, object]]:
        """One subject's records from every branch, merged as ``_merge_logs`` says."""
        path = f'{subject}/{LOG_NAME}'
        logs = []
        for branch, commit in (await self.branches()).items():
            if subject in await self._list_subjects(commit):
                log = await self._git('show', f'{commit}:{path}')
                where = f'{path} on {branch}'
                logs.append(
                    [_parse_record(line, where) for line in log.split('\n') if line]
                )
        return logs[0] if len(logs) == 1 else _merge_logs(logs)
