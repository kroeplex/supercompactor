"""Whether each subject's summarizer is keeping up.

A summarizer keeps its files in a state directory of its own, named for its
subject, under one directory for all of them:

- ``watch.yaml``, the botwatch config its wait runs with;
- ``session``, its subject's session ID;
- ``summarizer``, its own session ID;
- ``cursor``, the last message it read.

A subject's state is ``stopped`` when no botwatch process runs that config,
``behind`` when a turn ended more than a threshold ago and the summarizer's
cursor is older, ``unknown`` when the files or the transcripts to tell are
missing, and ``ok`` otherwise.
"""

import asyncio
import os
from . import _git_store
from . import _record
from . import _store
from . import claude_code
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import datetime
from datetime import timedelta
from pathlib import Path
from typing import Literal

State = Literal['stopped', 'behind', 'unknown', 'ok']

_TIME_FORMAT = '%Y-%m-%dT%H:%M:%SZ'


@dataclass(frozen=True)
class Options:
    stale: timedelta
    """How long a turn end can go unread before its subject is ``behind``."""

    now: datetime
    sessions_dir: Path | None = None
    projects_dir: Path | None = None


@dataclass(frozen=True)
class SubjectStatus:
    subject: str
    state: State
    watching: bool | None
    """Whether a botwatch process runs the summarizer's config; None if unknown."""

    session: str | None
    summarizer: str | None
    last_turn_end: datetime | None
    cursor_at: datetime | None
    """When the message the summarizer last read was written."""

    last_record: datetime | None
    """When the summarizer last wrote a record."""

    note: str | None = None
    """Why something is unknown."""


def _parse_command(command: str) -> str | None:
    """The config of a botwatch process, as given on its command line, or None.

    A botwatch process runs ``botwatch`` as its program or script, or as
    ``python -m botwatch``; a shell running a command line that names it isn't
    one.
    """
    words = command.split()
    config = None
    is_botwatch = any(
        word == 'botwatch' or word.endswith('/botwatch') for word in words[:2]
    ) or any(
        words[i] == '-m' and words[i + 1] == 'botwatch'
        for i in range(min(len(words) - 1, 4))
    )
    if is_botwatch:
        for i, word in enumerate(words):
            if word == '--config' and i + 1 < len(words):
                config = words[i + 1]
            elif word.startswith('--config='):
                config = word.removeprefix('--config=')
    return config


async def _run(*command: str) -> str:
    process = await asyncio.create_subprocess_exec(
        *command,
        stdin=asyncio.subprocess.DEVNULL,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.DEVNULL,
    )
    stdout, _ = await process.communicate()
    return stdout.decode(errors='replace')


async def _find_working_dirs(pids: Sequence[str]) -> dict[str, Path]:
    """Processes' working directories, from ``lsof``, by process ID."""
    output = await _run('lsof', '-a', '-d', 'cwd', '-Fn', '-p', ','.join(pids))
    working_dirs: dict[str, Path] = {}
    pid = ''
    for line in output.splitlines():
        if line.startswith('p'):
            pid = line[1:]
        elif line.startswith('n') and pid:
            working_dirs[pid] = Path(line[1:])
    return working_dirs


async def find_watched_configs() -> frozenset[Path]:
    """The configs that running botwatch processes on this machine were given.

    A config given as a relative path is resolved against its process's
    working directory.
    """
    given: dict[str, Path] = {}
    for line in (await _run('ps', '-axww', '-o', 'pid=,command=')).splitlines():
        pid, _, command = line.strip().partition(' ')
        config = _parse_command(command)
        if config is not None:
            given[pid] = Path(os.path.expanduser(config))
    relative = [pid for pid, config in given.items() if not config.is_absolute()]
    working_dirs = await _find_working_dirs(relative) if relative else {}
    return frozenset(
        (working_dirs.get(pid, Path.cwd()) / config).resolve()
        for pid, config in given.items()
        if config.is_absolute() or pid in working_dirs
    )


def _read_value(path: Path) -> str | None:
    try:
        value = path.read_text(encoding='utf-8').strip() or None
    except FileNotFoundError:
        value = None
    return value


async def _find_last_record(
    store: _git_store.GitStore, subject: str
) -> datetime | None:
    try:
        stored = map(_record.parse_stored, await store.records(subject))
        times = [record.time for record in stored if record is not None]
    except _store.StoreError:
        times = []
    return max(times, default=None)


def _read_times(
    session_id: str,
    cursor: str | None,
    options: Options,
) -> tuple[claude_code.Times | None, str | None]:
    """The subject's times, or None and why not."""
    try:
        session = claude_code.find_session(session_id, options.sessions_dir)
        transcripts = claude_code.list_transcripts(session, options.projects_dir)
        times = claude_code.read_times(transcripts, cursor)
        note = None if cursor is None or times.message else 'cursor not found'
    except (LookupError, ValueError, OSError) as error:
        times = None
        note = str(error)
    return times, note


def _judge(
    watching: bool | None,
    times: claude_code.Times | None,
    options: Options,
) -> State:
    behind = (
        times is not None
        and times.last_turn_end is not None
        and (times.message is None or times.message < times.last_turn_end)
        and options.now - times.last_turn_end > options.stale
    )
    if watching is False:
        state: State = 'stopped'
    elif behind:
        state = 'behind'
    elif watching is None or times is None or times.last_turn_end is None:
        state = 'unknown'
    else:
        state = 'ok'
    return state


async def check_subject(
    store: _git_store.GitStore,
    subject: str,
    state_dir: Path,
    watched: frozenset[Path],
    options: Options,
) -> SubjectStatus:
    """One subject's status."""
    has_state = state_dir.is_dir()
    session = _read_value(state_dir / 'session')
    cursor = _read_value(state_dir / 'cursor')
    times, note = (
        _read_times(session, cursor, options) if session else (None, 'no session file')
    )
    watching = (state_dir / 'watch.yaml').resolve() in watched if has_state else None
    return SubjectStatus(
        subject=subject,
        state=_judge(watching, times, options),
        watching=watching,
        session=session,
        summarizer=_read_value(state_dir / 'summarizer'),
        last_turn_end=times.last_turn_end if times else None,
        cursor_at=times.message if times else None,
        last_record=await _find_last_record(store, subject),
        note=note if has_state else 'no state directory',
    )


async def check(
    store: _git_store.GitStore,
    states: Path,
    options: Options,
    subjects: Sequence[str] = (),
) -> list[SubjectStatus]:
    """The status of ``subjects``, or of every subject in the store or ``states``."""
    known = set(await store.subjects()) | {
        path.name for path in states.iterdir() if path.is_dir()
    }
    watched = await find_watched_configs()
    return [
        await check_subject(store, subject, states / subject, watched, options)
        for subject in sorted(subjects or known)
    ]


def _format_time(time: datetime | None) -> str | None:
    return time.strftime(_TIME_FORMAT) if time else None


def to_json(statuses: Sequence[SubjectStatus]) -> list[dict[str, object]]:
    return [
        {
            'subject': status.subject,
            'state': status.state,
            'watching': status.watching,
            'session': status.session,
            'summarizer': status.summarizer,
            'last_turn_end': _format_time(status.last_turn_end),
            'cursor_at': _format_time(status.cursor_at),
            'last_record': _format_time(status.last_record),
            'note': status.note,
        }
        for status in statuses
    ]


def render_text(statuses: Sequence[SubjectStatus]) -> str:
    """A table, one subject a line."""
    header = (
        'subject',
        'state',
        'watching',
        'last turn end',
        'cursor at',
        'last record',
    )
    rows = [header] + [
        (
            status.subject,
            status.state,
            {True: 'yes', False: 'no', None: '?'}[status.watching],
            *(
                time.strftime('%m-%d %H:%MZ') if time else '-'
                for time in (status.last_turn_end, status.cursor_at, status.last_record)
            ),
        )
        for status in statuses
    ]
    widths = [max(len(row[i]) for row in rows) for i in range(len(header))]
    lines = [
        '  '.join(cell.ljust(width) for cell, width in zip(row, widths)).rstrip()
        for row in rows
    ]
    notes = [f'{status.subject}: {status.note}' for status in statuses if status.note]
    return '\n'.join([*lines, *([''] if notes else []), *notes]) + '\n'
