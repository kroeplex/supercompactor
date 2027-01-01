"""The git driver: a local repo with one log file per subject.

Each branch is one writer's, such as one machine's: its appends go to the branch
checked out. Each commit holds whole appends, so a commit is a cursor across
every subject of its branch: the appends a process makes while it's committing
another go in its next commit together. Appends take a lock on the repo, so any
number of processes can append to the branch. ``subjects`` and ``records`` read every
branch, and ``read``, by cursor, one branch. Copying branches between repos is
left to the caller: each has one writer, so pushing one's own and fetching the
others' never conflicts.
"""

import asyncio
import contextlib
import contextvars
import fcntl
import heapq
import json
import logging
import os
import time
from . import _json
from . import _record
from . import _store
from collections.abc import AsyncIterator
from collections.abc import Iterator
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import UTC
from datetime import datetime
from pathlib import Path
from typing import IO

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

_held_lock: contextvars.ContextVar[IO[str] | None] = contextvars.ContextVar(
    'held_lock',
    default=None,
)
"""The append lock's file while this task holds it, which its git commands then hold
too: if this process is killed, a commit that it started still runs to its end, and
the next writer has to wait for that."""

_STALE_LOCK_SECONDS = 60
"""A git lock file this old, seen under the append lock, is a dead writer's."""

_BROKEN_REF = 'ignoring broken ref'
"""In git's warning on a ref it leaves out, as one whose file holds no commit ID. It
still succeeds."""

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

_HOOK_EVENTS = (
    'pre-commit',
    'prepare-commit-msg',
    'commit-msg',
    'post-commit',
    'post-checkout',
    'post-index-change',
    'pre-auto-gc',
    'reference-transaction',
)
"""The events of the store's git commands that can run a hook."""

_NO_HOOKS = (
    '-c',
    'core.hooksPath=/dev/null',
    *(
        option
        for event in _HOOK_EVENTS
        for option in ('-c', f'hook.{event}.enabled=false')
    ),
)
"""Keeps git from running a hook, the user's or the repo's, in a directory or in git's
config: nobody is there to answer one, and a commit's message is read back."""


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


def _parse_record(line: str | bytes, where: str) -> dict[str, object]:
    try:
        record = _json.parse(line if isinstance(line, str) else line.decode())
    except ValueError as error:
        raise _store.StoreError(f'{where} isn\'t JSON') from error
    if not isinstance(record, dict):
        raise _store.StoreError(f'{where} isn\'t a JSON object')
    return record


def _parse_lines(log: bytes, where: str) -> list[dict[str, object]]:
    return [
        _parse_record(line, f'line {number} of {where}')
        for number, line in enumerate(log.split(b'\n'), start=1)
        if line
    ]


def _parse_legible(log: bytes) -> list[dict[str, object]]:
    """The records on the lines that hold one."""
    records = []
    for line in log.split(b'\n'):
        with contextlib.suppress(_store.StoreError):
            records.append(_parse_record(line, 'the log'))
    return records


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
        index: int,
        log: Sequence[dict[str, object]],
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
            record = _parse_record(line[1:], f'a line added in commit {commit}')
            entries.append(_store.Entry(cursor=commit, record=record))
        elif line.startswith('-') and not line.startswith('--- '):
            raise _store.StoreError(
                f'commit {commit} rewrote a log; logs are append-only',
            )
    return entries


@dataclass
class _Append:
    """An append waiting for its commit."""

    records: Sequence[_record.Record]
    done: asyncio.Future[str]
    """Settled with the commit's cursor, or why the records can't be appended."""


def _list_paths(records: Sequence[_record.Record]) -> list[str]:
    """The logs ``records`` go to, sorted."""
    return sorted({f'{record.subject}/{LOG_NAME}' for record in records})


class GitStore:
    """The stream in a local git repo."""

    def __init__(self, path: Path) -> None:
        self.path = path.absolute()
        self._queue: list[_Append] = []
        self._turn = asyncio.Lock()

    @classmethod
    async def init(
        cls,
        path: Path,
        branch: str | None = None,
    ) -> 'GitStore':
        """Create a store at ``path``, writing ``branch``, ``main`` by default, or
        open the one already there.

        Raises:
            StoreError: The store already there writes another branch.
        """
        path.mkdir(parents=True, exist_ok=True)
        store = cls(path)
        await store._run(
            'git',
            '-C',
            str(store.path),
            *_NO_HOOKS,
            'init',
            '-q',
            '-b',
            branch or 'main',
        )
        if branch is not None and (current := await store.read_branch()) != branch:
            raise _store.StoreError(
                f'{store.path} writes {current}, not {branch}: rename the branch and'
                ' its asks with every writer stopped',
            )
        return store

    async def _run_process(
        self,
        *command: str,
        stdin: bytes = b'',
    ) -> tuple[bytes, str]:
        """What a command that succeeds prints, and its warnings, in English. Without
        ``stdin``, it holds the append lock if this task does."""
        lock = None if stdin else _held_lock.get()
        environment = {
            name: value
            for name, value in os.environ.items()
            if name not in _REPO_VARIABLES
        } | {'LC_ALL': 'C'}
        process = await asyncio.create_subprocess_exec(
            *command,
            stdin=lock or asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
            env=environment,
        )
        stdout, stderr = await process.communicate(None if lock else stdin)
        if process.returncode != 0:
            raise GitError(f'git failed: {stderr.decode().strip()}')
        return stdout, stderr.decode(errors='replace')

    async def _run(self, *command: str) -> str:
        return (await self._run_process(*command))[0].decode()

    def _find_git_dir(self) -> Path:
        git_dir = self.path / '.git'
        if not git_dir.is_dir():
            raise _store.StoreError(
                f'{self.path} is not a store; create it with `supercompactor init`',
            )
        return git_dir

    async def _git_process(
        self,
        *args: str,
        stdin: bytes = b'',
    ) -> tuple[bytes, str]:
        """Run git on this store's repo only, whatever repo encloses it."""
        return await self._run_process(
            'git',
            '-C',
            str(self.path),
            f'--git-dir={self._find_git_dir()}',
            f'--work-tree={self.path}',
            *_NO_HOOKS,
            *args,
            stdin=stdin,
        )

    async def _git_bytes(self, *args: str, stdin: bytes = b'') -> bytes:
        return (await self._git_process(*args, stdin=stdin))[0]

    async def _git(self, *args: str) -> str:
        return (await self._git_bytes(*args)).decode()

    async def _has_commit(self, revision: str) -> bool:
        try:
            await self._git(
                'rev-parse',
                '--verify',
                '-q',
                f'{revision}^{{commit}}',
            )
        except GitError:
            has_commit = False
        else:
            has_commit = True
        return has_commit

    async def read_branch(self) -> str:
        """The branch this store's appends go to: the one checked out.

        Raises:
            StoreError: None is checked out.
        """
        try:
            ref = (
                await self._git(
                    'symbolic-ref',
                    '-q',
                    'HEAD',
                )
            ).strip()
        except GitError as error:
            raise _store.StoreError(
                f'{self.path} has no branch checked out to append to',
            ) from error
        return ref.removeprefix(_BRANCHES)

    async def find_needs_ref(self) -> str:
        """The ref holding this store's branch's asks (see ``NEEDS_PREFIX``)."""
        return f'{NEEDS_PREFIX}{await self.read_branch()}'

    async def _list_refs(self, prefix: str) -> tuple[dict[str, str], list[str]]:
        """The refs under ``prefix``, by name in order without it, with their
        commits; and git's warning on each that it leaves out as broken."""
        listing, warnings = await self._git_process(
            'for-each-ref',
            '--format=%(refname) %(objectname)',
            prefix,
        )
        tips = (line.partition(' ') for line in listing.decode().splitlines())
        refs = {ref.removeprefix(prefix): commit for ref, _, commit in sorted(tips)}
        return refs, [line for line in warnings.splitlines() if _BROKEN_REF in line]

    async def list_branches(self) -> dict[str, str]:
        """Each writer's branch, by name in order, with the commit at its tip.

        Raises:
            StoreError: One of them is broken.
        """
        branches, broken = await self._list_refs(_BRANCHES)
        if broken:
            raise _store.StoreError(f'git can\'t read a branch: {'; '.join(broken)}')
        return branches

    async def list_needs_refs(self) -> dict[str, str]:
        """Each branch's asks ref that exists, in order, with the commit at its tip.

        A reader of every writer's asks waits on each, and runs this when its set
        of waits might be out of date, such as after copying in other branches.
        """
        chains, _ = await self._list_refs(NEEDS_PREFIX)
        return {f'{NEEDS_PREFIX}{branch}': tip for branch, tip in chains.items()}

    @contextlib.asynccontextmanager
    async def _locked(self) -> AsyncIterator[None]:
        git_dir = self._find_git_dir()
        branch = await self.read_branch()
        git_locks = (
            'index.lock',
            f'{_BRANCHES}{branch}.lock',
            f'{NEEDS_PREFIX}{branch}.lock',
        )
        # For reading too, as git reads the end of it as its stdin.
        with open(git_dir / _LOCK_NAME, 'w+', encoding='utf-8') as lock:
            await asyncio.to_thread(fcntl.flock, lock, fcntl.LOCK_EX)
            for name in git_locks:
                with contextlib.suppress(FileNotFoundError):
                    git_lock = git_dir / name
                    if time.time() - git_lock.stat().st_mtime > _STALE_LOCK_SECONDS:
                        git_lock.unlink()
            _held_lock.set(lock)
            try:
                yield
            finally:
                _held_lock.set(None)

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
            if await self._has_commit('HEAD'):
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
        needs_ref = await self.find_needs_ref()
        try:
            tip = (
                await self._git(
                    'for-each-ref',
                    '--format=%(objectname)',
                    needs_ref,
                )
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
                await self._git(
                    'update-ref',
                    needs_ref,
                    parent,
                )
        except GitError as error:
            _LOGGER.warning(
                '%s not moved; the next append retries: %s',
                needs_ref,
                error,
            )

    async def _read_views(self, subject: str) -> list[dict[str, _record.Record]]:
        """Each of ``subject``'s topics' latest record, as the branch checked out
        has it, and as every branch merged has it."""
        views = []
        for log in (await self.read_own_records(subject), await self.records(subject)):
            stored = map(_record.parse_stored, log)
            views.append(
                _record.find_latest(record for record in stored if record is not None),
            )
        return views

    async def _find_repeats(self, records: Sequence[_record.Record]) -> frozenset[int]:
        """Which live ``needs_*`` records repeat their topic's current ask.

        A live ``needs_*`` record repeats an ask when its topic's latest record,
        backfilled ones included, committed or earlier in the batch, is a live
        one of the same type, both on the branch checked out and on every branch
        merged. So a topic entering a wait, switching between the two, or picking
        up again after a catch-up is a new ask. Neither view alone can hide one:
        another branch's copy can lag, and this branch can lag an answer given on
        another, as when a subject comes back to a machine. A log that can't be
        read for this is logged, and its asks all count as new.

        Returns:
            The repeats' indexes in ``records``.
        """
        asking = {
            record.subject
            for record in records
            if record.type.startswith('needs_') and not record.backfill
        }
        latest: dict[str, list[dict[str, _record.Record]]] = {}
        for subject in asking:
            try:
                latest[subject] = await self._read_views(subject)
            except _store.StoreError as error:
                _LOGGER.warning('%s: every ask counts as new: %s', subject, error)
        repeats = set()
        for i, record in enumerate(records):
            views = latest.get(record.subject, [])
            previous = [view.get(record.topic) for view in views]
            if (
                record.type.startswith('needs_')
                and not record.backfill
                and views
                and all(
                    before is not None
                    and not before.backfill
                    and before.type == record.type
                    for before in previous
                )
            ):
                repeats.add(i)
            for view, before in zip(views, previous, strict=True):
                if before is None or record.happened >= before.happened:
                    view[record.topic] = record
        return frozenset(repeats)

    async def _commit(self, group: Sequence[_Append]) -> None:
        """Append every append in ``group`` that can be, in one commit, settling
        each: with the commit, or, if one of its logs can't be appended to, with
        why."""
        async with self._locked():
            await self._restore(_list_paths([r for a in group for r in a.records]))
            accepted = []
            for append in group:
                try:
                    for path in _list_paths(append.records):
                        self._check_ends_in_newline(path)
                except _store.StoreError as error:
                    append.done.set_exception(error)
                else:
                    accepted.append(append)
            if accepted:
                records = [record for append in accepted for record in append.records]
                repeats = await self._find_repeats(records)
                paths = _list_paths(records)
                for record in records:
                    log = self.path / record.subject / LOG_NAME
                    log.parent.mkdir(exist_ok=True)
                    with open(log, 'a', encoding='utf-8') as file:
                        file.write(f'{record.to_json()}\n')
                await self._git('add', '-f', '--', *paths)
                await self._git(
                    *_COMMIT_OPTIONS,
                    'commit',
                    '-q',
                    # For git 2.54, whose config can set a hook but not turn off an event.
                    '--no-verify',
                    '-m',
                    _describe(records, repeats),
                    '--',
                    *paths,
                )
                cursor = (await self._git('rev-parse', 'HEAD')).strip()
                for append in accepted:
                    append.done.set_result(cursor)
                await self._sync_needs()

    async def append(self, records: Sequence[_record.Record]) -> str:
        """Append records as one batch, and return the cursor after it.

        A batch appended while this store is committing another waits for that
        commit, then goes in the next with every other batch waiting, each whole
        and in the order appended.
        """
        if not records:
            raise ValueError('nothing to append')
        append = _Append(records, asyncio.get_running_loop().create_future())
        self._queue.append(append)
        async with self._turn:
            self._queue = [
                waiting for waiting in self._queue if not waiting.done.done()
            ]
            if not append.done.done():
                group = list(self._queue)
                try:
                    await self._commit(group)
                except Exception as error:  # pylint: disable=broad-exception-caught
                    for waiting in group:
                        if not waiting.done.done():
                            waiting.done.set_exception(error)
        return append.done.result()

    async def _check_cursor(
        self,
        since: str,
        tip: str,
    ) -> None:
        try:
            await self._git('rev-parse', '--verify', '-q', f'{since}^{{commit}}')
            await self._git(
                'merge-base',
                '--is-ancestor',
                since,
                tip,
            )
        except GitError as error:
            raise _store.StoreError(
                f'{since!r} is not a commit in the history of {tip}',
            ) from error

    async def read(
        self,
        since: str | None = None,
        branch: str | None = None,
    ) -> list[_store.Entry]:
        """Every record after ``since`` on ``branch``, or every one there.

        A cursor is a commit on one branch, so a reader of several keeps one for
        each; ``subjects`` and ``records`` read every branch.

        Args:
            branch: The branch to read, by default the one checked out.

        Raises:
            StoreError: The store has no such branch, or ``since`` isn't on it.
        """
        tip = 'HEAD' if branch is None else f'{_BRANCHES}{branch}'
        if branch is not None and not await self._has_commit(tip):
            raise _store.StoreError(f'{self.path} has no branch {branch}')
        entries: list[_store.Entry] = []
        if since is not None:
            await self._check_cursor(since, tip)
        if await self._has_commit(tip):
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
                tip if since is None else f'{since}..{tip}',
                '--',
                _LOG_PATHSPEC,
            )
            entries = _parse_log(log)
        return entries

    async def _list_subjects(self, commit: str) -> set[str]:
        listing = await self._git(
            'ls-tree',
            '-r',
            '--name-only',
            commit,
        )
        return {
            path.removesuffix(f'/{LOG_NAME}')
            for path in listing.splitlines()
            if path.count('/') == 1 and path.endswith(f'/{LOG_NAME}')
        }

    async def subjects(self) -> list[str]:
        """The subjects with a log on any branch."""
        subjects: set[str] = set()
        for commit in (await self.list_branches()).values():
            subjects |= await self._list_subjects(commit)
        return sorted(subjects)

    async def _is_listed(self, commit: str, path: str) -> bool:
        """Whether ``commit`` has a file at ``path``, even one whose object is
        lost."""
        return bool(await self._git('ls-tree', commit, '--', path))

    async def _read_logs(
        self, subject: str, tips: dict[str, str]
    ) -> dict[str, bytes | None]:
        """``subject``'s log on each branch in ``tips``, by name, at its commit,
        for those with one, read with one ``git cat-file --batch``; None for one
        that git can't read."""
        path = f'{subject}/{LOG_NAME}'
        if '\n' in subject:
            raise _store.StoreError(f'{subject!r} is not a subject')
        output = await self._git_bytes(
            'cat-file',
            '--batch',
            stdin=''.join(f'{commit}:{path}\n' for commit in tips.values()).encode(),
        )
        logs: dict[str, bytes | None] = {}
        start = 0
        for branch, commit in tips.items():
            header_end = output.index(b'\n', start)
            header = output[start:header_end].decode().split(' ')
            start = header_end + 1
            if header[-1] != 'missing':
                if header[1] != 'blob':
                    raise _store.StoreError(f'{path} on {branch} is not a file')
                end = start + int(header[2])
                logs[branch] = output[start:end]
                start = end + 1
            elif await self._is_listed(commit, path):
                logs[branch] = None
        return logs

    async def _read_records(
        self, subject: str, tips: dict[str, str]
    ) -> list[list[dict[str, object]]]:
        """``subject``'s records on each branch in ``tips`` that has a log."""
        records = []
        for branch, log in (await self._read_logs(subject, tips)).items():
            where = f'{subject}/{LOG_NAME} on {branch}'
            if log is None:
                raise _store.StoreError(f'git can\'t read {where}')
            records.append(_parse_lines(log, where))
        return records

    async def records(self, subject: str) -> list[dict[str, object]]:
        """One subject's records from every branch, merged as ``_merge_logs`` says."""
        logs = await self._read_records(subject, await self.list_branches())
        return logs[0] if len(logs) == 1 else _merge_logs(logs)

    async def read_legible(self, subject: str) -> list[dict[str, object]]:
        """What can be read of a subject's records when :meth:`records` can't
        read them all, merged as it merges them."""
        logs: list[bytes | None] = []
        with contextlib.suppress(_store.StoreError):
            branches, _ = await self._list_refs(_BRANCHES)
            for branch, tip in branches.items():
                with contextlib.suppress(_store.StoreError):
                    logs.extend(
                        (await self._read_logs(subject, {branch: tip})).values()
                    )
        return _merge_logs([_parse_legible(log) for log in logs if log])

    async def read_own_records(self, subject: str) -> list[dict[str, object]]:
        """One subject's records on the branch checked out, in append order."""
        tips = {'HEAD': 'HEAD'} if await self._has_commit('HEAD') else {}
        logs = await self._read_records(subject, tips)
        return logs[0] if logs else []
