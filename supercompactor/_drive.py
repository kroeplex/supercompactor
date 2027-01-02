"""``drive``: summarizers without a session, one stateless model call per window.

One long-running process drives every state directory under ``STATES`` that
holds a ``driver.yaml``, each in a task of its own:

1. **Wait** as ``wait`` does, writing ``watch.yaml`` when it's missing and
   re-arming it when the subject moves to a new transcript.
2. **Read** the turns after ``STATE/cursor``, up to ``max_chars``; or, without
   a cursor ``turns`` finds, the recent past, writing ``STATE/start`` on the
   first such read. An empty window makes no call.
3. **Call the model** once, with the subject's inputs, its open topics and the
   window.
4. **Validate the whole batch, then append it,** setting the fields that
   aren't the model's to judge.
5. **Save the cursor.** The next window is read at once after a read that
   said there's more, which was backfill, or when a turn ended after the saved
   cursor, as when a window read mid-turn sees the turn end during its call.

A reply the model's safeguards stopped is a flag on the subject's session, found
by its fields alone. Drive wakes on one, and appends a ``contaminated`` record on the
session's own topic whenever the flag changes, written from the session's
transcripts with no model call (:mod:`supercompactor._flagging`). While the flag
holds the session, drive calls the model on nothing of the session's: it moves
the cursor past each window unread, and after a clear reads on from the clear,
so the stopped turns are never summarized. A held session's summaries go into
no later call. A flag stays with its session: a subject that moves to another
session is summarized there.

A task holds an ``flock`` on ``STATE/driver`` while it runs, so one directory
has one writer. A failure moves no cursor: the task writes it to
``STATE/driver-error`` and retries with exponential backoff, and a failure
that's the account's backs off every task together. A call is retried only
after such a temporary failure: one the model's safeguards stopped, one cut off
mid-call, or one that failed for any other reason, is never sent again, since a
stop could be hiding in it. The task moves the cursor past its window, writes
``STATE/driver-stopped`` and ends, and no task drives the directory until a
person removes the file. A call that completed with an invalid batch skips its
window. Every write checks first
that the directory is still there, so a retired subject is never recreated.
"""

import asyncio
import contextlib
import fcntl
import functools
import json
import logging
import os
import pydantic
import re
import time
import yaml
from . import _call
from . import _flagging
from . import _prompt
from . import _record
from . import _snapshot
from . import _store
from . import _wait
from . import claude_code
from collections.abc import AsyncIterator
from collections.abc import Coroutine
from collections.abc import Sequence
from dataclasses import dataclass
from dataclasses import field
from datetime import UTC
from datetime import datetime
from pathlib import Path
from typing import Self

CONFIG_NAME = 'driver.yaml'
"""A driven subject's config, in its state directory."""

LOCK_NAME = 'driver'
"""The file a driver holds an ``flock`` on while it drives the directory."""

ERROR_NAME = 'driver-error'
"""The last failure and its time, while the subject is failing."""

FAILING_SINCE_NAME = 'driver-failing-since'
"""When the first failure in a row was. Version 1.0 writes it, and it's wrong
once this one has recovered from that."""

STOP_NAME = 'driver-stopped'
"""Why and when drive stopped driving the subject, until a person removes it."""

CALLING_NAME = 'driver-calling'
"""The cursor at the end of the window a call is on, from before the call until
its batch is resolved, so a call cut off by a crash or a stop isn't sent
again."""

USAGE_NAME = 'usage.jsonl'
"""A line per model call: its window, its records and its usage."""

SUMMARIZER_NAME = 'summarizer'
"""A summarizer session's ID, in a directory a session drives instead."""

REPLACED_STATUS = 143
"""A wait's exit status when a newer run on the same state file replaced it."""

_MAX_DOUBLINGS = 32
"""Past this many, a backoff's delay is at its cap anyway, and the doubling
stops before it overflows."""

_LOCK_TRIES = 5
"""How many times a task tries for its lock before skipping the directory."""

_LOCK_RETRY_SECONDS = 0.2

_REPEATED_FAILURES = 5
"""Every this many failures in a row of one window, the driver logs an error."""

_LOGGER = logging.getLogger(__name__)


_FAILURES = (
    _call.CallError,
    _store.StoreError,
    LookupError,
    OSError,
    ValueError,
)
"""What a task retries after: a failed call, store, session or file, or an
invalid config or batch."""


class DriverConfig(pydantic.BaseModel):
    """A driven subject's inputs, from ``STATE/driver.yaml``."""

    model_config = pydantic.ConfigDict(extra='forbid', frozen=True)

    audience: dict[str, str]
    """The audience labels, each with a hint on when it applies."""

    skip: str | None = None
    """What the subject's routine replies match in full, for ``wait --skip``."""

    @pydantic.model_validator(mode='after')
    def _check(self) -> Self:
        if not self.audience:
            raise ValueError('audience needs at least one label')
        if self.skip is not None:
            try:
                re.compile(self.skip)
            except re.error as error:
                raise ValueError(f'skip isn\'t a regex: {error}') from error
        return self

    @property
    def skip_pattern(self) -> re.Pattern[str] | None:
        return re.compile(self.skip) if self.skip is not None else None


class _Retired(Exception):
    """The state directory has left ``STATES``."""


@dataclass(frozen=True)
class Options:
    """How ``drive`` runs."""

    store: _store.Store
    """The stream the records go to."""

    states: Path
    """The directory holding a state directory per subject."""

    call: tuple[str, ...]
    """The model call's command, before its placeholders are filled in."""

    max_chars: int = 100_000
    """The most a window holds, as ``turns --max-chars`` reads it."""

    concurrency: int = 4
    """The most model calls running at once, across every subject."""

    call_timeout: float = 600
    """How long a model call can run before it's ended and counted a failure."""

    rescan_seconds: float = 60
    """How often ``states`` is rescanned for subjects that came or went."""

    backoff_seconds: float = 30
    """The first retry's delay after a failure, doubling with each one after."""

    max_backoff_seconds: float = 3600
    """The longest a retry waits."""

    botwatch: str = _wait.BOTWATCH
    sessions_dir: Path | None = None
    projects_dir: Path | None = None
    poll_seconds: float = 60
    """How often a wait checks that its config watches the current transcript."""

    hooks: _flagging.Hooks = _flagging.Hooks()
    """Commands run on each new stop: see :class:`supercompactor._flagging.Hooks`."""


@dataclass
class Backoff:
    """Exponential backoff: each delay doubles, up to a cap, until a reset."""

    first: float
    cap: float
    failures: int = 0

    def take_delay(self) -> float:
        doublings = min(self.failures, _MAX_DOUBLINGS)
        delay = min(self.cap, self.first * 2.0**doublings)
        self.failures += 1
        return delay

    def reset(self) -> None:
        self.failures = 0


@dataclass
class Pause:
    """Every task's pause after a failure that's the account's."""

    backoff: Backoff
    until: float = 0

    async def wait(self) -> None:
        while (delay := self.until - time.monotonic()) > 0:
            await asyncio.sleep(delay)

    def extend(self) -> None:
        """Start a pause, unless one is on: failures during a pause are the same
        incident, so they don't lengthen it."""
        now = time.monotonic()
        if self.until <= now:
            self.until = now + self.backoff.take_delay()


@dataclass(frozen=True)
class _Window:
    """A window of turns to summarize, and where it was read from."""

    turns: claude_code.Turns
    after: str | None
    """The cursor the window was read after; None without one."""

    recent: bool
    """Whether it's the recent past, read without a cursor ``turns`` found."""

    session: str | None = None
    """The session it was read from."""

    @property
    def backfill(self) -> bool:
        return self.turns.more


def _check_dir(state: Path) -> None:
    """Check that the state directory is still there, as before a write.

    Raises:
        _Retired: It's gone.
    """
    if not state.is_dir():
        raise _Retired(f'{state} is gone')


def _save(state: Path, name: str, value: str) -> None:
    _check_dir(state)
    _wait.save_value(state / name, value)


def read_config(state: Path) -> DriverConfig:
    """A subject's config.

    Raises:
        OSError: It can't be read.
        ValueError: It isn't valid.
    """
    try:
        data = yaml.safe_load((state / CONFIG_NAME).read_text(encoding='utf-8'))
    except yaml.YAMLError as error:
        raise ValueError(f'{state / CONFIG_NAME} isn\'t YAML: {error}') from error
    return DriverConfig.model_validate(data)


def _read_session(state: Path) -> str:
    session = _wait.read_value(state / 'session')
    if session is None:
        raise LookupError(f'{state / 'session'} is missing')
    return claude_code.check_id(session)


def make_watch_config(transcript: Path) -> str:
    """The botwatch config a summarizer waits with, on a transcript's turn ends
    and stopped replies."""
    config = {
        'quiet_timeout': '6h',
        'sources': [
            {
                'type': 'file',
                'path': str(transcript),
                'include': [
                    *(
                        {
                            'type': 'assistant',
                            'message.stop_reason': stop_reason,
                            'isSidechain': False,
                        }
                        for stop_reason in ('end_turn', 'refusal')
                    ),
                    *(
                        {'type': 'system', 'subtype': subtype, 'isSidechain': False}
                        for subtype in claude_code.REFUSAL_SUBTYPES
                    ),
                ],
                'fields': ['uuid', 'timestamp'],
                'delay': '2s',
            },
        ],
    }
    return yaml.safe_dump(config, sort_keys=False)


def _write_watch_config(state: Path, transcript: Path) -> None:
    _save(state, 'watch.yaml', make_watch_config(transcript).rstrip('\n'))


def _write_error(state: Path, error: Exception) -> None:
    now = datetime.now(UTC).strftime('%Y-%m-%dT%H:%M:%SZ')
    message = ' '.join(str(error).split()) or type(error).__name__
    _save(state, ERROR_NAME, f'{now} {message}')


class _Stopped(Exception):
    """Drive stopped driving a subject, until a person removes its stop file."""


def _skip_window(state: Path) -> None:
    """Move the cursor past the window a call was on, as ``CALLING_NAME``
    names it, and forget the call."""
    end = _wait.read_value(state / CALLING_NAME)
    if end is not None:
        _save(state, 'cursor', end)
    with contextlib.suppress(FileNotFoundError):
        (state / CALLING_NAME).unlink()


def _stop(state: Path, reason: str) -> None:
    """Stop driving a subject, for ``reason``, which holds no window's text:
    write the stop file, then move past the window, so that resuming doesn't
    send it again.

    Raises:
        _Stopped: Always, even when a write fails.
    """
    now = datetime.now(UTC).strftime('%Y-%m-%dT%H:%M:%SZ')
    try:
        _save(state, STOP_NAME, f'{now} {reason}')
        _skip_window(state)
        _clear_error(state)
    except (OSError, _Retired) as error:
        _LOGGER.error('%s: couldn\'t record its stop: %s', state.name, error)
    raise _Stopped(reason)


def _clear_error(state: Path) -> None:
    with contextlib.suppress(FileNotFoundError):
        (state / ERROR_NAME).unlink()
    with contextlib.suppress(OSError):
        (state / FAILING_SINCE_NAME).unlink()


def _log_usage(
    state: Path,
    window: _Window,
    records: int,
    seconds: float,
    usage: _call.Usage | None,
) -> None:
    entry = json.dumps(
        {
            'time': datetime.now(UTC).strftime('%Y-%m-%dT%H:%M:%SZ'),
            'window': 'backfill' if window.backfill else 'live',
            'chars': sum(len(line) + 1 for line in window.turns.lines),
            'records': records,
            'seconds': round(seconds, 1),
            'usage': usage.model_dump() if usage is not None else None,
        },
    )
    _LOGGER.info('%s: called the model: %s', state.name, entry)
    _check_dir(state)
    with open(state / USAGE_NAME, 'a', encoding='utf-8') as file:
        file.write(f'{entry}\n')


def _find_resume(
    raw_records: Sequence[dict[str, object]], cursor: str | None
) -> str | None:
    """The end of a window whose records were appended but whose cursor wasn't
    saved: the latest record's ``source.end``, if its ``source.after`` is the
    cursor. ``raw_records`` are this writer's own."""
    latest = _record.parse_stored(raw_records[-1]) if raw_records else None
    source = latest.source if latest is not None else None
    end = None
    if source is not None and source.after == cursor and source.end != cursor:
        end = source.end
    return end


def _read_window(
    transcripts: Sequence[Path],
    cursor: str | None,
    max_chars: int,
    since: datetime | None = None,
    session: str | None = None,
) -> _Window:
    """The turns after the cursor, or the recent past without one ``turns``
    finds; from ``since`` on, if it's set, with or without the cursor."""
    turns = None
    if cursor is not None:
        with contextlib.suppress(LookupError):
            turns = claude_code.read_turns(
                transcripts, cursor, since=since, max_chars=max_chars
            )
    if turns is None and since is not None:
        turns = claude_code.read_turns(
            transcripts, None, since=since, max_chars=max_chars
        )
    return _Window(
        turns=(
            claude_code.read_recent(transcripts, max_chars) if turns is None else turns
        ),
        after=cursor,
        recent=turns is None,
        session=session,
    )


def _has_unread_turn_end(transcripts: Sequence[Path], cursor: str) -> bool:
    """Whether a main-thread turn ended after the cursor, as ``status`` finds
    one."""
    return claude_code.read_times(transcripts, cursor).oldest_unread is not None


def _parse_time(text: str) -> datetime | None:
    """A message's time, or None if it isn't one; one with no offset is taken
    as UTC."""
    try:
        parsed: datetime | None = datetime.fromisoformat(text)
    except ValueError:
        parsed = None
    if parsed is not None and parsed.tzinfo is None:
        parsed = parsed.replace(tzinfo=UTC)
    return parsed


_NEEDS_ONLY = frozenset({'action', 'blocking', 'refused'})
"""The fields that go only on a ``needs_*`` record."""


def _drop_needs_only(subject: str, fields: dict[str, object]) -> dict[str, object]:
    """A model's record without the fields that go only on a ``needs_*`` record,
    unless it's one, logging any dropped."""
    is_needs = str(fields['type']).startswith('needs_')
    stray = sorted(fields.keys() & _NEEDS_ONLY) if not is_needs else []
    if stray:
        _LOGGER.info(
            '%s: dropped %s from a %s record', subject, ', '.join(stray), fields['type']
        )
    return {key: value for key, value in fields.items() if key not in stray}


def _resolve_record(
    model_record: _call.ModelRecord,
    subject: str,
    window: _Window,
    now: datetime,
) -> _record.Record:
    """A record from the model's, with the fields that are the driver's, and
    without those that go only on a ``needs_*`` record, unless it's one.

    ``last`` matches a printed timestamp at the same time, however it's
    written, and the last such message wins.

    Raises:
        ValueError: ``last`` isn't a timestamp the window printed, or the
            record isn't valid.
    """
    stamps = window.turns.stamps
    wanted = _parse_time(model_record.last)
    matches = [
        stamp
        for stamp in stamps
        if wanted is not None and _parse_time(stamp.time) == wanted
    ]
    if not matches:
        raise ValueError(
            f'last: {model_record.last!r} isn\'t a timestamp in the window'
        )
    last = matches[-1]
    first = next(stamp for stamp in stamps if stamp.transcript == last.transcript)
    source = _record.Source(
        transcript=last.transcript,
        first=first.uuid,
        last=last.uuid,
        after=window.after,
        end=window.turns.cursor,
        session=window.session,
    )
    fields = _drop_needs_only(
        subject, model_record.model_dump(exclude={'last'}, exclude_none=True)
    )
    as_of = min(wanted, now) if window.backfill and wanted is not None else None
    return _record.Record.model_validate(
        {
            **fields,
            'time': now,
            'subject': subject,
            'backfill': window.backfill,
            'source': source,
            'as_of': as_of,
        },
    )


def resolve(
    reply: _call.Reply,
    subject: str,
    config: DriverConfig,
    window: _Window,
) -> list[_record.Record]:
    """The batch to append from a call's reply, every record valid, or none.

    Raises:
        CallError: A record isn't valid, or its audience isn't a configured
            label.
    """
    now = datetime.now(UTC)
    records = []
    for number, model_record in enumerate(reply.records, start=1):
        try:
            record = _resolve_record(model_record, subject, window, now)
        except pydantic.ValidationError as error:
            raise _call.CallError(
                f'record {number}: {_record.describe_errors(error)}', invalid=True
            ) from error
        except ValueError as error:
            raise _call.CallError(f'record {number}: {error}', invalid=True) from error
        if record.audience not in config.audience:
            raise _call.CallError(
                f'record {number}: audience {record.audience!r} isn\'t one of'
                f' {', '.join(config.audience)}',
                invalid=True,
            )
        records.append(record)
    return records


def _describe_call(window: _Window) -> _record.Evidence:
    """A stopped summary call, named by its window's first message."""
    first = window.turns.stamps[0] if window.turns.stamps else None
    return _record.Evidence(
        message=first.uuid if first is not None else window.after or 'start',
        time=datetime.now(UTC).strftime('%Y-%m-%dT%H:%M:%SZ'),
        transcript=first.transcript if first is not None else 'unknown',
        kind='call',
    )


def _try_lock(descriptor: int) -> bool:
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
        locked = True
    except BlockingIOError:
        locked = False
    return locked


@contextlib.asynccontextmanager
async def _hold_lock(state: Path) -> AsyncIterator[bool]:
    """Hold an ``flock`` on ``STATE/driver``, if no other process does; yields
    whether it's held. Closing the file releases it, as a process's end does.

    A lock held only briefly, as by ``status`` testing it or a task still
    ending, is tried again for :data:`_LOCK_TRIES` tries.
    """
    _check_dir(state)
    descriptor = os.open(state / LOCK_NAME, os.O_RDWR | os.O_CREAT, 0o644)
    try:
        locked = _try_lock(descriptor)
        tries = 1
        while not locked and tries < _LOCK_TRIES:
            await asyncio.sleep(_LOCK_RETRY_SECONDS)
            locked = _try_lock(descriptor)
            tries += 1
        if locked:
            # Version 1.0 leaves there when it let go of the subject, which is
            # wrong once this one has driven it.
            with contextlib.suppress(OSError):
                os.ftruncate(descriptor, 0)
        yield locked
    finally:
        os.close(descriptor)


async def _finish(subject: str, coroutine: Coroutine[object, object, None]) -> None:
    """Run ``coroutine`` to its end even if the caller is cancelled meanwhile,
    then pass the cancellation on, so the caller ends only once it's done.

    A failure of the coroutine after a cancellation is logged, and the
    cancellation passed on.
    """
    task = asyncio.create_task(coroutine)
    cancelled = False
    while not task.done():
        try:
            await asyncio.shield(task)
        except asyncio.CancelledError:
            cancelled = True
    if cancelled:
        if not task.cancelled() and task.exception() is not None:
            _LOGGER.error(
                '%s: failed while cancelled', subject, exc_info=task.exception()
            )
        raise asyncio.CancelledError
    task.result()


def is_driving(state: Path) -> bool:
    """Whether a process holds the driver's lock on ``state``.

    Raises:
        OSError: The lock file exists but can't be opened.
    """
    try:
        descriptor = os.open(state / LOCK_NAME, os.O_RDONLY)
    except FileNotFoundError:
        descriptor = None
    held = False
    if descriptor is not None:
        try:
            fcntl.flock(descriptor, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            held = True
        finally:
            os.close(descriptor)
    return held


@dataclass
class Driver:
    """The process-wide state: the call slots, the account's pause, and a task
    per subject.

    A call slot is taken per window, in the order tasks ask for one, so a long
    catch-up takes turns with the other subjects rather than starving them.
    """

    options: Options
    _slots: asyncio.Semaphore = field(init=False)
    _pause: Pause = field(init=False)
    _tasks: dict[str, asyncio.Task[None]] = field(default_factory=dict, init=False)
    _stopped: set[str] = field(default_factory=set, init=False)
    """Subjects whose wait a newer writer replaced, left stopped until the
    process restarts."""
    _halted: set[str] = field(default_factory=set, init=False)
    """Subjects stopped for a call, until their stop file is seen, which guards
    them from then on, so a stop file that couldn't be written still stops
    them."""

    _skipped: dict[str, str] = field(default_factory=dict, init=False)
    """Why each skipped subject was last skipped, to report each reason once."""

    def __post_init__(self) -> None:
        self._slots = asyncio.Semaphore(self.options.concurrency)
        self._pause = Pause(self._make_backoff())

    def _make_backoff(self) -> Backoff:
        return Backoff(self.options.backoff_seconds, self.options.max_backoff_seconds)

    def _skip(self, subject: str, reason: str) -> None:
        if self._skipped.get(subject) != reason:
            _LOGGER.warning('%s: skipped: %s', subject, reason)
            self._skipped[subject] = reason

    async def _call(
        self,
        state: Path,
        config: DriverConfig,
        raw_records: Sequence[dict[str, object]],
        window: _Window,
    ) -> list[_record.Record]:
        """Call the model on a window, log the call's usage, and return the
        batch to append."""
        snapshot = _snapshot.build(state.name, raw_records)
        prompt = _prompt.build(
            state.name,
            config.audience,
            snapshot.topics if snapshot is not None else (),
            '\n'.join(window.turns.lines),
            backfill=window.backfill,
        )
        async with self._slots:
            await self._pause.wait()
            _save(state, CALLING_NAME, window.turns.cursor or '')
            with _call.written_files() as files:
                command = _call.make_command(self.options.call, files)
                started = time.monotonic()
                try:
                    reply = await _call.call(command, prompt, self.options.call_timeout)
                except _call.CallError as error:
                    if error.account:
                        (state / CALLING_NAME).unlink()
                    raise
                seconds = time.monotonic() - started
        self._pause.backoff.reset()
        _log_usage(state, window, len(reply.records), seconds, reply.usage)
        records = resolve(reply, state.name, config, window)
        (state / CALLING_NAME).unlink()
        return records

    async def _report_flag(
        self,
        flag: _record.Record,
        history: Sequence[_record.Record],
        judgement: _flagging.Judgement,
    ) -> None:
        await _flagging.report(
            flag, history, judgement.enforce_from, self.options.hooks
        )

    async def _commit(
        self, state: Path, records: Sequence[_record.Record], cursor: str | None
    ) -> None:
        """Append the batch, then save the cursor."""
        if records:
            _check_dir(state)
            await self.options.store.append(records)
        if cursor is not None:
            _save(state, 'cursor', cursor)

    async def _summarize(
        self,
        state: Path,
        config: DriverConfig,
        raw_records: Sequence[dict[str, object]],
        cursor: str | None,
    ) -> bool:
        """Read the next window, call the model on it unless it's empty or the
        session's flag stands, and append what comes back, after any change to
        the flag. Returns whether there's more to read: the read said so, or a
        turn ended after the cursor it moved to, which a wait that starts now
        wouldn't see. If nothing holds the session but a setting that can't be
        read, the window stays unread, and what's wrong with the setting is raised."""
        session_id = _read_session(state)
        session = claude_code.find_session(session_id, self.options.sessions_dir)
        transcripts = claude_code.list_transcripts(session, self.options.projects_dir)
        judge = functools.partial(
            _flagging.judge,
            state.name,
            session_id,
            transcripts,
            raw_records,
            next(iter(config.audience)),
        )
        window = _read_window(
            transcripts, cursor, self.options.max_chars, judge().since, session_id
        )
        judgement = judge()  # after the read, so a stop the window holds holds it
        if window.recent and window.turns.stamps and not (state / 'start').exists():
            _save(state, 'start', window.turns.stamps[0].time)
        try:
            summaries = (
                await self._call(
                    state,
                    config,
                    judgement.show(raw_records, self.options.sessions_dir),
                    window,
                )
                if window.turns.lines and not judgement.held
                else []
            )
        except _call.CallError as error:
            if error.stopped:
                records = judgement.record_stopped_call(_describe_call(window))
                await _finish(state.name, self._commit(state, records, None))
                await self._report_flag(records[-1], judgement.history, judgement)
            raise
        end = window.turns.cursor if window.turns.cursor != cursor else None
        if judgement.doubt is not None:
            end = None
        await _finish(
            state.name,
            self._commit(state, [*judgement.new_records, *summaries], end),
        )
        if judgement.new_flag is not None:
            await self._report_flag(judgement.new_flag, judgement.earlier, judgement)
        if judgement.doubt is not None:
            raise judgement.doubt
        return window.backfill or (
            end is not None and _has_unread_turn_end(transcripts, end)
        )

    async def handle_window(self, state: Path) -> bool:
        """Handle the next window. Returns whether there's more to read.

        If the latest record's window was appended but its cursor wasn't saved,
        as after a crash, this saves the cursor and makes no call.
        """
        _check_dir(state)
        if (state / CALLING_NAME).exists():
            raise _call.CallError('a call was cut off before it finished')
        config = read_config(state)
        raw_records = await self.options.store.records(state.name)
        cursor = _wait.read_value(state / 'cursor')
        end = _find_resume(
            await self.options.store.read_own_records(state.name),
            cursor,
        )
        if end is not None:
            _LOGGER.info('%s: resumed after a window already appended', state.name)
            _save(state, 'cursor', end)
            more = True
        else:
            more = await self._summarize(state, config, raw_records, cursor)
        return more

    async def wake(self, state: Path) -> None:
        """Handle windows until one doesn't say there's more."""
        more = True
        while more:
            more = await self.handle_window(state)

    async def _fail(self, state: Path, error: Exception, backoff: Backoff) -> None:
        """Report a failure, and back off before the retry."""
        _LOGGER.warning('%s: %s', state.name, error)
        _write_error(state, error)
        if isinstance(error, _call.CallError) and error.account:
            self._pause.extend()
        await asyncio.sleep(backoff.take_delay())

    async def _wake_until_done(self, state: Path) -> None:
        """Wake until a wake succeeds, logging an error each time the same
        window has failed another :data:`_REPEATED_FAILURES` times in a row.

        Raises:
            _Stopped: A call failed for a reason not known to be temporary,
                such as the model's safeguards stopping it.
        """
        backoff = self._make_backoff()
        failures = 0
        failed_after: str | None = None
        done = False
        while not done:
            try:
                await self.wake(state)
                done = True
            except _FAILURES as error:
                cursor = _wait.read_value(state / 'cursor')
                window = f'the window after {cursor or 'no cursor'}'
                if isinstance(error, _call.CallError) and error.invalid:
                    _LOGGER.error('%s: skipped %s: %s', state.name, window, error)
                    _write_error(state, error)
                    _skip_window(state)
                    continue
                if isinstance(error, _call.CallError) and not error.account:
                    self._halted.add(state.name)
                    _stop(
                        state,
                        (
                            f'the model\'s safeguards stopped the call on {window}'
                            if error.stopped
                            else f'the call on {window} failed: {error}'
                        ),
                    )
                failures = failures + 1 if failures and cursor == failed_after else 1
                failed_after = cursor
                if failures % _REPEATED_FAILURES == 0:
                    _LOGGER.error(
                        '%s: %s has failed %d times in a row',
                        state.name,
                        window,
                        failures,
                    )
                await self._fail(state, error, backoff)
        _clear_error(state)

    async def _wait(
        self, state: Path, ack: int | None, backoff: Backoff
    ) -> tuple[int | None, bool]:
        """Wait once. Returns the ``seq`` to acknowledge next, and whether a
        newer writer replaced the wait."""
        replaced = False
        try:
            config = read_config(state)
            session = _read_session(state)
            if not (state / 'watch.yaml').exists():
                found = claude_code.find_session(session, self.options.sessions_dir)
                transcripts = claude_code.list_transcripts(
                    found, self.options.projects_dir
                )
                _write_watch_config(state, transcripts[-1])
            run = await _wait.wait(
                _wait.Options(
                    session_id=session,
                    state=state,
                    session_file=state / 'session',
                    skip=config.skip_pattern,
                    botwatch=self.options.botwatch,
                    ack=ack,
                    sessions_dir=self.options.sessions_dir,
                    projects_dir=self.options.projects_dir,
                    poll_seconds=self.options.poll_seconds,
                ),
            )
            if run.status == REPLACED_STATUS:
                replaced = True
            elif run.transcript is not None:
                _write_watch_config(state, run.transcript)
            elif run.status != 0:
                raise OSError(f'botwatch exited {run.status}')
            seq = _wait.find_last_seq(run.output)
            ack = seq if seq is not None else ack
            backoff.reset()
        except _FAILURES as error:
            await self._fail(state, error, backoff)
        return ack, replaced

    async def _loop(self, state: Path) -> None:
        backoff = self._make_backoff()
        ack: int | None = None
        replaced = False
        while not replaced:
            await self._wake_until_done(state)
            ack, replaced = await self._wait(state, ack, backoff)
        _LOGGER.warning('%s: stopped: a newer writer replaced its wait', state.name)
        self._stopped.add(state.name)

    async def drive_subject(self, state: Path) -> None:
        """Drive one subject until its task is cancelled, its directory leaves,
        or a newer writer replaces its wait."""
        try:
            async with _hold_lock(state) as locked:
                if locked:
                    self._skipped.pop(state.name, None)
                    _LOGGER.info('%s: driving', state.name)
                    await self._loop(state)
                else:
                    self._skip(state.name, f'its lock, {state / LOCK_NAME}, is held')
        except _Retired:
            _LOGGER.info('%s: stopped: its state directory is gone', state.name)
        except _Stopped as stopped:
            _LOGGER.error(
                '%s: stopped: %s; remove %s to resume after its window',
                state.name,
                stopped,
                state / STOP_NAME,
            )

    def _report_end(self, task: asyncio.Task[None]) -> None:
        if not task.cancelled() and task.exception() is not None:
            _LOGGER.error('%s: failed', task.get_name(), exc_info=task.exception())

    def rescan(self) -> None:
        """Start a task for each state directory with a config that has none,
        and stop each one whose directory or config has gone."""
        found = {
            path.name: path
            for path in self.options.states.iterdir()
            if (path / CONFIG_NAME).is_file()
        }
        for subject in [subject for subject in self._tasks if subject not in found]:
            self._tasks.pop(subject).cancel()
        for subject, state in sorted(found.items()):
            task = self._tasks.get(subject)
            if subject in self._stopped:
                pass
            elif (state / SUMMARIZER_NAME).exists():
                self._skip(subject, f'a session drives it ({state / SUMMARIZER_NAME})')
            elif (state / STOP_NAME).exists():
                self._halted.discard(subject)
                self._skip(subject, f'stopped: remove {state / STOP_NAME} to resume')
            elif subject in self._halted:
                self._skip(
                    subject, 'stopped, though its stop file couldn\'t be written'
                )
            elif task is None or task.done():
                task = asyncio.create_task(self.drive_subject(state), name=subject)
                task.add_done_callback(self._report_end)
                self._tasks[subject] = task

    async def run(self) -> None:
        """Rescan every ``rescan_seconds``, until cancelled."""
        try:
            while True:
                try:
                    self.rescan()
                except OSError as error:
                    _LOGGER.warning('rescan failed: %s', error)
                await asyncio.sleep(self.options.rescan_seconds)
        finally:
            tasks = list(self._tasks.values())
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)


async def drive(options: Options) -> None:
    """Drive every subject under ``options.states`` that has a config, until
    cancelled."""
    await Driver(options).run()
