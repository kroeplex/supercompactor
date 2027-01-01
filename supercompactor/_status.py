"""Whether each subject's summarizer is keeping up.

A summarizer keeps its files in a state directory of its own, named for its
subject, under one directory for all of them:

- ``session``, its subject's session ID;
- ``summarizer``, its own session ID;
- ``cursor``, the last message it read;
- ``state.yaml``, the state file of its botwatch wait, whose lock sidecar,
  ``state.yaml.lock``, names the host and process ID of the run holding it
  (botwatch 0.12 or later).

A subject that ``drive`` summarizes has a ``driver.yaml`` instead of a
``summarizer``, and while a driver runs it, the driver holds an ``flock`` on
``driver``. The driver's last failure, while it's failing, is in
``driver-error``, and why it stopped driving the subject, until a person
resumes it, in ``driver-stopped``, which ``status`` shows in its place.

A subject's state is the first of these that applies: ``stopped`` when no run
on this machine holds the lock, or for a driven subject, no process holds the
driver's; ``failing`` when the driver's last attempt failed; ``behind`` when a
turn that ended more than a threshold ago is unread; ``unknown`` when the files
or the transcripts to tell are missing; and ``ok``.

A subject's flags are each session's latest ``contaminated`` record, which ``drive``
writes when a reply the model's safeguards stopped is in the session, and a
person ends with ``flag clear``. When its records can't be read, neither can
its flags, so its session is shown as held.

Apart from its state, a subject's latest turn can leave a task-list step in
progress, with what it waits on to wake it: a step left in progress with
nothing else to wake it is a subject that may have stalled.

A summarizer session is due to roll to a fresh session
once its own context reaches a cap, since every request re-reads that context.
A driven subject has no session to roll.
"""

import asyncio
import dataclasses
import os
import socket
from . import _drive
from . import _flagging
from . import _git_store
from . import _record
from . import _store
from . import _wait
from . import claude_code
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import datetime
from datetime import timedelta
from pathlib import Path
from typing import Literal

State = Literal['stopped', 'failing', 'behind', 'unknown', 'ok']

_LOCK_NAME = 'state.yaml.lock'
"""The lock sidecar of the botwatch state file ``state.yaml``."""

_TIME_FORMAT = '%Y-%m-%dT%H:%M:%SZ'


@dataclass(frozen=True)
class Options:
    stale: timedelta
    """How long a turn end can go unread before its subject is ``behind``."""

    roll_at: int
    """The context, in tokens, at which a summarizer is due to roll."""

    now: datetime
    sessions_dir: Path | None = None
    projects_dir: Path | None = None


@dataclass(frozen=True)
class Flag:
    """A session's latest ``contaminated`` record, as status shows it."""

    state: _record.ContaminationState
    session: str
    reason: str
    evidence: tuple[_record.Evidence, ...]
    first: str | None
    """When the first stopped reply was written."""

    last: str | None
    """When the latest was."""

    count: int
    """How many replies were stopped."""

    since: datetime
    """When the record was written."""

    held: bool
    """Whether the flag holds the session: see :mod:`supercompactor._flagging`."""

    unreadable: bool
    """Whether one of its records since its last clear can't be read, so it may
    say more than this."""

    transcripts: tuple[str, ...]
    """The session's transcripts' IDs: a record read from one and written
    during a hold stays out of view."""

    holds: tuple[_flagging.Hold, ...]
    """Each stretch over which the flag held the session, oldest first."""

    history: tuple[_record.Record, ...]
    """The session's ``contaminated`` records, oldest first."""


@dataclass(frozen=True)
class SubjectStatus:
    subject: str
    state: State
    watching: bool | None
    """Whether a botwatch run holds the lock on the summarizer's state file,
    or for a driven subject, a process holds the driver's lock; None without a
    state directory."""

    session: str | None
    summarizer: str | None
    last_turn_end: datetime | None
    cursor_at: datetime | None
    """When the message the summarizer last read was written."""

    oldest_unread: datetime | None
    """When the oldest turn end after the cursor was written."""

    last_record: datetime | None
    """When the summarizer last wrote a record."""

    context: int | None = None
    """How large the summarizer's context was at its latest request, in
    tokens; None without a summarizer file, or when it can't be read."""

    roll: bool = False
    """Whether the summarizer's context has reached ``roll_at``, so it's due to
    roll to a fresh session."""

    note: str | None = None
    """Why something is unknown, or what the state was judged without."""

    driven: bool = False
    """Whether ``drive`` summarizes the subject: it has a ``driver.yaml``, or a
    driver still holds its lock."""

    error: str | None = None
    """For a driven subject, the driver's last failure and its time, while
    it's failing."""

    open_step: str | None = None
    """The task-list step in progress when the subject's latest turn ended;
    None if none was, a turn is under way, or it can't be read."""

    waits_on: tuple[str, ...] = ()
    """The background tasks and scheduled prompts the subject started and
    hasn't heard back from."""

    flags: tuple[Flag, ...] = ()
    """Each of the subject's sessions' latest ``contaminated`` record, the latest
    first."""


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


def _to_flag(
    raw_records: Sequence[dict[str, object]],
    record: _record.Record,
    enforce_from: datetime | None,
    sessions_dir: Path | None,
    projects_dir: Path | None,
) -> Flag:
    times = _flagging.sort_stop_times(record.evidence)
    history = _flagging.read_history(raw_records, record.session or '')
    return Flag(
        state=record.state or 'contaminated',
        session=record.session or '',
        reason=record.reason or _record.REFUSAL,
        evidence=record.evidence,
        first=times[0] if times else None,
        last=times[-1] if times else None,
        count=len(record.evidence),
        since=record.time,
        held=_flagging.is_held(history, enforce_from),
        unreadable=_flagging.has_unreadable(history),
        holds=tuple(_flagging.find_holds(history, enforce_from)),
        history=tuple(history),
        transcripts=tuple(
            _flagging.list_transcript_ids(
                record.session or '', raw_records, sessions_dir, projects_dir
            )
        ),
    )


def read_flags(
    raw_records: Sequence[dict[str, object]],
    sessions_dir: Path | None = None,
    projects_dir: Path | None = None,
) -> tuple[Flag, ...]:
    """A subject's flags, latest first, from its records, with the transcripts
    of its sessions on this machine."""
    enforce_from = _flagging.find_enforce_from(raw_records)
    return tuple(
        _to_flag(raw_records, record, enforce_from, sessions_dir, projects_dir)
        for record in _flagging.list_flags(raw_records)
    )


_HOLD_ALL = _flagging.Hold(_flagging.UNKNOWN_TIME, None)
"""A hold over everything a session did."""


def _hold_legible(flag: Flag) -> Flag:
    """A flag as it's shown when another of the subject's records can't be read,
    which may be a later one on the same session."""
    standing = flag.state in _record.STANDING_STATES
    return dataclasses.replace(
        flag,
        state=flag.state if standing else 'contaminated',
        held=True,
        unreadable=True,
        holds=(_HOLD_ALL,),
    )


def _hold_all(
    legible: Sequence[dict[str, object]], session: str | None, options: Options
) -> tuple[Flag, ...]:
    """The flags shown for a subject whose records can't all be read: any of its
    sessions may have one, so ``session``, its current one, and each that its
    ``legible`` records name are held, from before everything they did."""
    dirs = (options.sessions_dir, options.projects_dir)
    named = _flagging.leave_out_nameless(legible)
    flags = tuple(map(_hold_legible, read_flags(named, *dirs)))
    sessions = _flagging.list_sessions(named) | ({session} if session else set())
    return (
        *flags,
        *(
            Flag(
                state='contaminated',
                session=other,
                reason=_record.REFUSAL,
                evidence=(),
                first=None,
                last=None,
                count=0,
                since=_flagging.UNKNOWN_TIME,
                held=True,
                unreadable=True,
                transcripts=tuple(_flagging.list_transcript_ids(other, named, *dirs)),
                holds=(_HOLD_ALL,),
                history=(),
            )
            for other in sorted(sessions - {flag.session for flag in flags})
        ),
    )


@dataclass(frozen=True)
class _Records:
    """What status tells from a subject's records."""

    last: datetime | None
    """When the summarizer last wrote one."""

    flags: tuple[Flag, ...]
    notes: list[str]
    """What can't be read."""


async def _read_records(
    store: _git_store.GitStore, subject: str, session: str | None, options: Options
) -> _Records:
    """What the subject's records tell."""
    try:
        raw = await store.records(subject)
        flags = read_flags(raw, options.sessions_dir, options.projects_dir)
        notes = [
            f'a flag on {flag.session} can\'t be read'
            for flag in flags
            if flag.unreadable
        ]
    except _store.StoreError as error:
        raw = await store.read_legible(subject)
        flags = _hold_all(raw, session, options)
        notes = [f'records can\'t be read: {error}']
    stored = (_record.parse_stored(record) for record in raw)
    times = [record.time for record in stored if record is not None]
    return _Records(max(times, default=None), flags, notes)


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


def _find_transcripts(
    session_id: str, options: Options
) -> tuple[list[Path] | None, list[str]]:
    """The subject's transcripts, or None; and why not."""
    try:
        session = claude_code.find_session(session_id, options.sessions_dir)
        transcripts = claude_code.list_transcripts(session, options.projects_dir)
        notes: list[str] = []
    except (LookupError, ValueError, OSError) as error:
        transcripts, notes = None, [str(error)]
    return transcripts, notes


def _read_times(
    transcripts: list[Path], cursor: str | None
) -> tuple[claude_code.Times | None, list[str]]:
    """The subject's times, or None; and notes on them."""
    times: claude_code.Times | None = None
    try:
        times = claude_code.read_times(transcripts, cursor)
        notes = _describe_times(cursor, times)
    except (LookupError, ValueError, OSError) as error:
        notes = [str(error)]
    return times, notes


def _read_work(transcripts: list[Path]) -> claude_code.Work:
    """What the subject's latest turn left open; nothing if it can't be
    read, as the times then say."""
    try:
        work = claude_code.read_work(transcripts)
    except ValueError, OSError:
        work = claude_code.Work()
    return work


def _read_session(
    session: str | None, cursor: str | None, has_state: bool, options: Options
) -> tuple[claude_code.Times | None, claude_code.Work, list[str]]:
    """The subject's times, or None, and the work its latest turn left open;
    and notes on them."""
    transcripts, notes = (
        _find_transcripts(session, options)
        if has_state and session is not None
        else (None, ['no state directory' if not has_state else 'no session file'])
    )
    times, time_notes = (
        _read_times(transcripts, cursor) if transcripts is not None else (None, [])
    )
    work = _read_work(transcripts) if transcripts is not None else claude_code.Work()
    return times, work, [*notes, *time_notes]


def _read_context(summarizer: str, options: Options) -> tuple[int | None, list[str]]:
    """The summarizer's context, or None; and notes on it."""
    try:
        session = claude_code.find_session(summarizer, options.sessions_dir)
        transcripts = claude_code.list_transcripts(session, options.projects_dir)
        context = claude_code.read_context(transcripts)
        notes = [] if context is not None else ['context unknown: no request yet']
    except (LookupError, ValueError, OSError) as error:
        context, notes = None, [f'context unknown: {error}']
    return context, notes


def _find_pending(times: claude_code.Times) -> datetime | None:
    """The unread turn end a subject is behind by, if it's old enough: the
    oldest after the cursor, or the latest if the cursor wasn't found."""
    return times.oldest_unread if times.found else times.last_turn_end


def judge(
    watching: bool | None,
    times: claude_code.Times | None,
    options: Options,
    *,
    failing: bool = False,
) -> State:
    """A subject's state, the first that applies of ``stopped``, ``failing``,
    ``behind``, ``unknown`` and ``ok``."""
    pending = _find_pending(times) if times is not None else None
    if watching is False:
        state: State = 'stopped'
    elif failing:
        state = 'failing'
    elif pending is not None and options.now - pending > options.stale:
        state = 'behind'
    elif times is None:
        state = 'unknown'
    else:
        state = 'ok'
    return state


@dataclass(frozen=True)
class _Watch:
    """What keeps a subject's records current, as far as status tells."""

    watching: bool | None
    """Whether a botwatch run or, for a driven subject, a driver holds its
    lock; None without a state directory."""

    driven: bool = False
    error: str | None = None
    """A driven subject's last failure."""


def _read_driver_error(state_dir: Path) -> str | None:
    """Why drive stopped driving the subject, or else its last failure."""
    path = state_dir / _drive.STOP_NAME
    stop = _wait.read_value(path)
    return (
        f'stopped{f' {stop}' if stop else ''}; remove {path} to resume after its'
        ' window'
        if path.exists()
        else _wait.read_value(state_dir / _drive.ERROR_NAME)
    )


def _check_watch(state_dir: Path) -> _Watch:
    """Whether a subject with a state directory is driven, and its watch.

    Raises:
        OSError: A lock file exists but can't be read.
    """
    driving = _drive.is_driving(state_dir)
    driven = driving or (state_dir / _drive.CONFIG_NAME).is_file()
    return (
        _Watch(
            watching=driving,
            driven=True,
            error=_read_driver_error(state_dir),
        )
        if driven
        else _Watch(watching=is_watching(state_dir))
    )


async def check_subject(
    store: _git_store.GitStore,
    subject: str,
    state_dir: Path,
    options: Options,
) -> SubjectStatus:
    """One subject's status."""
    has_state = state_dir.is_dir()
    session = _wait.read_value(state_dir / 'session')
    summarizer = _wait.read_value(state_dir / 'summarizer')
    cursor = _wait.read_value(state_dir / 'cursor')
    watch = _check_watch(state_dir) if has_state else _Watch(None)
    records = await _read_records(store, subject, session, options)
    times, work, notes = _read_session(session, cursor, has_state, options)
    context, context_notes = (
        _read_context(summarizer, options)
        if summarizer is not None and not watch.driven
        else (None, [])
    )
    return SubjectStatus(
        subject=subject,
        state=judge(watch.watching, times, options, failing=watch.error is not None),
        watching=watch.watching,
        session=session,
        summarizer=summarizer,
        last_turn_end=times.last_turn_end if times else None,
        cursor_at=times.message if times else None,
        oldest_unread=times.oldest_unread if times else None,
        last_record=records.last,
        context=context,
        roll=context is not None and context >= options.roll_at,
        note='; '.join([*notes, *context_notes, *records.notes]) or None,
        driven=watch.driven,
        error=watch.error,
        open_step=work.step,
        waits_on=work.waits_on,
        flags=records.flags,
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


def mark_to_json(flag: Flag, *, legacy: bool) -> dict[str, object]:
    """A mark as `contamination list --json` shows it, with its reason, the
    reason's label, the evidence, and whether it can't be read; or, ``legacy``, as
    `flag list --json` shows it, by the names from before reasons: none of those,
    and ``flagged`` for the ``contaminated`` state."""

    def name_state(state: str | None) -> str | None:
        return _record.name_legacy_state(state) if legacy else state

    named: dict[str, object] = (
        {}
        if legacy
        else {
            'reason': flag.reason,
            'label': _flagging.name_reason(flag.reason),
            'evidence': [evidence.model_dump() for evidence in flag.evidence],
            'unreadable': flag.unreadable,
        }
    )
    return {
        'state': name_state(flag.state),
        'session': flag.session,
        'first': flag.first,
        'last': flag.last,
        'count': flag.count,
        'since': _format_time(flag.since),
        'held': flag.held,
        'transcripts': list(flag.transcripts),
        'holds': [
            {'start': _format_time(hold.start), 'end': _format_time(hold.end)}
            for hold in flag.holds
        ],
        'history': [
            {
                'time': _format_time(record.time),
                'state': name_state(record.state),
                'by': record.by,
            }
            for record in flag.history
        ],
        **named,
    }


def describe_mark(flag: Flag, *, legacy: bool) -> str:
    """Where a mark stands, in a few words, its state by the name from before
    reasons if ``legacy``."""
    state = _record.name_legacy_state(flag.state) if legacy else flag.state
    notes = [
        str(state),
        *(['held'] if flag.held else []),
        *(['can\'t be read'] if flag.unreadable else []),
    ]
    return ', '.join(notes)


def describe_stops(flag: Flag) -> str:
    """How many stops a mark lists, and when the first was, if it says."""
    first = f', the first at {flag.first}' if flag.first is not None else ''
    return f'{flag.count} stopped{first}'


def _describe_flags(status: SubjectStatus) -> list[str]:
    """A note on each flag that stands."""
    return [
        f'flagged ({describe_mark(flag, legacy=True)}): session {flag.session},'
        f' {describe_stops(flag)}'
        for flag in status.flags
        if flag.state in _record.STANDING_STATES
    ]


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
            'context': status.context,
            'roll': status.roll,
            'note': status.note,
            'driven': status.driven,
            'error': status.error,
            'open_step': status.open_step,
            'waits_on': list(status.waits_on),
            'flags': [
                {**mark_to_json(flag, legacy=True), 'unreadable': flag.unreadable}
                for flag in status.flags
            ],
        }
        for status in statuses
    ]


def _format_context(status: SubjectStatus) -> str:
    """The context in thousands of tokens, such as ``212k``, marked ``roll``
    when it's due to."""
    size = f'{status.context // 1000}k' if status.context is not None else '-'
    return f'{size} roll' if status.roll else size


def _describe_open_step(status: SubjectStatus) -> str | None:
    """A note on the step the subject left in progress, with what may wake it
    to carry on; None if it left none."""
    waits = '; '.join(status.waits_on) or 'nothing'
    return (
        f'left in progress: {status.open_step} (waiting on: {waits})'
        if status.open_step is not None
        else None
    )


def render_text(statuses: Sequence[SubjectStatus]) -> str:
    """A table, one subject a line."""
    header = (
        'subject',
        'state',
        'driven',
        'watching',
        'last turn end',
        'cursor at',
        'oldest unread',
        'last record',
        'context',
    )
    rows = [header] + [
        (
            status.subject,
            status.state,
            'yes' if status.driven else 'no',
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
            _format_context(status),
        )
        for status in statuses
    ]
    widths = [max(len(row[i]) for row in rows) for i in range(len(header))]
    lines = [
        '  '.join(cell.ljust(width) for cell, width in zip(row, widths)).rstrip()
        for row in rows
    ]
    notes = [
        f'{status.subject}: {note}'
        for status in statuses
        for note in (
            *_describe_flags(status),
            status.error,
            status.note,
            _describe_open_step(status),
        )
        if note
    ]
    return '\n'.join([*lines, *([''] if notes else []), *notes]) + '\n'
