"""Whether each subject's summarizer is keeping up.

A summarizer keeps its files in a state directory of its own, named for its
subject, under one directory for all of them:

- ``session``, its subject's session ID;
- ``summarizer``, its own session ID;
- ``cursor``, the last message it read;
- ``state.yaml``, the state file of its botwatch wait, whose lock sidecar,
  ``state.yaml.lock``, names the host and process ID of the run holding it
  (botwatch 0.12 or later).

A subject's state is the first of these that applies: ``stopped`` when no run
on this machine holds the lock; ``behind`` when a turn that ended more than a
threshold ago is unread; ``unknown`` when the files or the transcripts to tell
are missing; and ``ok``.
"""

import asyncio
import os
import socket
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

_LOCK_NAME = 'state.yaml.lock'
"""The lock sidecar of the botwatch state file ``state.yaml``."""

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
    """Whether a botwatch run holds the lock on the summarizer's state file;
    None without a state directory."""

    session: str | None
    summarizer: str | None
    last_turn_end: datetime | None
    cursor_at: datetime | None
    """When the message the summarizer last read was written."""

    oldest_unread: datetime | None
    """When the oldest turn end after the cursor was written."""

    last_record: datetime | None
    """When the summarizer last wrote a record."""

    note: str | None = None
    """Why something is unknown, or what the state was judged without."""


def _is_alive(pid: int) -> bool:
    """Whether process ``pid`` exists, even if it's another user's."""
    try:
        os.kill(pid, 0)
        is_alive = True
    except PermissionError:
        is_alive = True
    except ProcessLookupError:
        is_alive = False
    return is_alive


def is_watching(state_dir: Path) -> bool:
    """Whether a botwatch run on this machine holds the lock on the state file
    in ``state_dir``: its sidecar names this host and a live process. A run
    clears the sidecar as it releases the lock.

    Raises:
        OSError: The sidecar exists but can't be read.
    """
    try:
        holder = (state_dir / _LOCK_NAME).read_text(encoding='utf-8', errors='replace')
    except FileNotFoundError:
        holder = ''
    host, _, pid = holder.strip().rpartition(' ')
    return host == socket.gethostname() and pid.isdigit() and _is_alive(int(pid))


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


def _describe_times(cursor: str | None, times: claude_code.Times) -> list[str]:
    """Notes on what the times lack."""
    notes: list[str] = []
    if cursor is None:
        notes.append('no cursor')
    elif not times.found:
        notes.append('cursor not found')
    if times.last_turn_end is None:
        notes.append('no turn end yet')
    return notes


def _read_times(
    session_id: str,
    cursor: str | None,
    options: Options,
) -> tuple[claude_code.Times | None, list[str]]:
    """The subject's times, or None; and notes on them."""
    times: claude_code.Times | None = None
    try:
        session = claude_code.find_session(session_id, options.sessions_dir)
        transcripts = claude_code.list_transcripts(session, options.projects_dir)
        times = claude_code.read_times(transcripts, cursor)
        notes = _describe_times(cursor, times)
    except (LookupError, ValueError, OSError) as error:
        notes = [str(error)]
    return times, notes


def _find_pending(times: claude_code.Times) -> datetime | None:
    """The unread turn end a subject is behind by, if it's old enough: the
    oldest after the cursor, or the latest if the cursor wasn't found."""
    return times.oldest_unread if times.found else times.last_turn_end


def judge(
    watching: bool | None,
    times: claude_code.Times | None,
    options: Options,
) -> State:
    """A subject's state, the first that applies of ``stopped``, ``behind``,
    ``unknown`` and ``ok``."""
    pending = _find_pending(times) if times is not None else None
    if watching is False:
        state: State = 'stopped'
    elif pending is not None and options.now - pending > options.stale:
        state = 'behind'
    elif times is None:
        state = 'unknown'
    else:
        state = 'ok'
    return state


async def check_subject(
    store: _git_store.GitStore,
    subject: str,
    state_dir: Path,
    options: Options,
) -> SubjectStatus:
    """One subject's status."""
    has_state = state_dir.is_dir()
    session = _read_value(state_dir / 'session')
    cursor = _read_value(state_dir / 'cursor')
    if not has_state:
        times, notes = None, ['no state directory']
    elif session is None:
        times, notes = None, ['no session file']
    else:
        times, notes = _read_times(session, cursor, options)
    watching = is_watching(state_dir) if has_state else None
    return SubjectStatus(
        subject=subject,
        state=judge(watching, times, options),
        watching=watching,
        session=session,
        summarizer=_read_value(state_dir / 'summarizer'),
        last_turn_end=times.last_turn_end if times else None,
        cursor_at=times.message if times else None,
        oldest_unread=times.oldest_unread if times else None,
        last_record=await _find_last_record(store, subject),
        note='; '.join(notes) or None,
    )


async def check(
    store: _git_store.GitStore,
    states: Path,
    options: Options,
    subjects: Sequence[str] = (),
    *,
    all_subjects: bool = False,
) -> list[SubjectStatus]:
    """The status of ``subjects``, read concurrently.

    Args:
        subjects: The subjects to show; by default, those with a state
            directory in ``states``.
        all_subjects: Without ``subjects``, also show the store's subjects
            that have no state directory.
    """
    if subjects:
        chosen = set(subjects)
    else:
        chosen = {path.name for path in states.iterdir() if path.is_dir()}
        if all_subjects:
            chosen |= set(await store.subjects())
    return await asyncio.gather(
        *(
            check_subject(store, subject, states / subject, options)
            for subject in sorted(chosen)
        )
    )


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
            'oldest_unread': _format_time(status.oldest_unread),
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
        'oldest unread',
        'last record',
    )
    rows = [header] + [
        (
            status.subject,
            status.state,
            {True: 'yes', False: 'no', None: '?'}[status.watching],
            *(
                time.strftime('%m-%d %H:%MZ') if time else '-'
                for time in (
                    status.last_turn_end,
                    status.cursor_at,
                    status.oldest_unread,
                    status.last_record,
                )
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
