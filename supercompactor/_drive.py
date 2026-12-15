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
5. **Save the cursor.** A read that said there's more was backfill, and the
   next window is read at once.

A task holds an ``flock`` on ``STATE/driver`` while it runs, so one directory
has one writer. A failure moves no cursor: the task writes it to
``STATE/driver-error`` and retries with exponential backoff, and a failure
that's the account's backs off every task together. Every write checks first
that the directory is still there, so a retired subject is never recreated.
"""

import asyncio
import contextlib
import fcntl
import json
import logging
import os
import pydantic
import re
import tempfile
import time
import yaml
from . import _call
from . import _prompt
from . import _record
from . import _snapshot
from . import _store
from . import _wait
from . import claude_code
from collections.abc import Iterator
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

USAGE_NAME = 'usage.jsonl'
"""A line per model call: its window, its records and its usage."""

SUMMARIZER_NAME = 'summarizer'
"""A summarizer session's ID, in a directory a session drives instead."""

REPLACED_STATUS = 143
"""A wait's exit status when a newer run on the same state file replaced it."""

_MAX_DOUBLINGS = 32
"""Past this many, a backoff's delay is at its cap anyway, and the doubling
stops before it overflows."""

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
    store: _store.Store
    states: Path
    """The directory holding a state directory per subject."""

    call: tuple[str, ...]
    """The model call's command, before its placeholders are filled in."""

    max_chars: int = 100_000
    """The most a window holds, as ``turns --max-chars`` reads it."""

    concurrency: int = 4
    """The most model calls running at once, across every subject."""

    call_timeout: float = 600
    rescan_seconds: float = 60
    backoff_seconds: float = 30
    """The first retry's delay after a failure, doubling with each one after."""

    max_backoff_seconds: float = 3600
    botwatch: str = _wait.BOTWATCH
    sessions_dir: Path | None = None
    projects_dir: Path | None = None
    poll_seconds: float = 60
    """How often a wait checks that its config watches the current transcript."""


@dataclass
class _Backoff:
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
class _Pause:
    """Every task's pause after a failure that's the account's."""

    backoff: _Backoff
    until: float = 0

    async def wait(self) -> None:
        while (delay := self.until - time.monotonic()) > 0:
            await asyncio.sleep(delay)

    def extend(self) -> None:
        self.until = max(self.until, time.monotonic() + self.backoff.take_delay())


@dataclass(frozen=True)
class _Window:
    turns: claude_code.Turns
    after: str | None
    """The cursor the window was read after; None without one."""

    recent: bool
    """Whether it's the recent past, read without a cursor ``turns`` found."""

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
    """The botwatch config a summarizer waits with, on a transcript's turn ends."""
    config = {
        'quiet_timeout': '6h',
        'sources': [
            {
                'type': 'file',
                'path': str(transcript),
                'include': [
                    {
                        'type': 'assistant',
                        'message.stop_reason': 'end_turn',
                        'isSidechain': False,
                    },
                ],
                'fields': ['uuid', 'timestamp'],
                'delay': '15s',
            },
        ],
    }
    return yaml.safe_dump(config, sort_keys=False)


def _write_watch_config(state: Path, transcript: Path) -> None:
    _check_dir(state)
    temporary = state / f'.watch.yaml.{os.getpid()}'
    temporary.write_text(make_watch_config(transcript), encoding='utf-8')
    os.replace(temporary, state / 'watch.yaml')


def _write_error(state: Path, error: Exception) -> None:
    now = datetime.now(UTC).strftime('%Y-%m-%dT%H:%M:%SZ')
    message = ' '.join(str(error).split()) or type(error).__name__
    _save(state, ERROR_NAME, f'{now} {message}')


def _clear_error(state: Path) -> None:
    with contextlib.suppress(FileNotFoundError):
        (state / ERROR_NAME).unlink()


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
    cursor."""
    latest = _record.parse_stored(raw_records[-1]) if raw_records else None
    source = latest.source if latest is not None else None
    return (
        source.end
        if source is not None
        and source.end is not None
        and source.end != cursor
        and source.after == cursor
        else None
    )


def _read_window(
    transcripts: Sequence[Path], cursor: str | None, max_chars: int
) -> _Window:
    """The turns after the cursor, or the recent past without one ``turns``
    finds."""
    turns = None
    if cursor is not None:
        with contextlib.suppress(LookupError):
            turns = claude_code.read_turns(transcripts, cursor, max_chars=max_chars)
    return _Window(
        turns=(
            turns
            if turns is not None
            else claude_code.read_recent(transcripts, max_chars)
        ),
        after=cursor,
        recent=turns is None,
    )


def _parse_time(text: str) -> datetime:
    """A message's time; one with no offset is taken as UTC."""
    parsed = datetime.fromisoformat(text)
    return parsed if parsed.tzinfo is not None else parsed.replace(tzinfo=UTC)


def _resolve_record(
    model_record: _call.ModelRecord,
    subject: str,
    window: _Window,
    now: datetime,
) -> _record.Record:
    """A record from the model's, with the fields that are the driver's.

    Raises:
        ValueError: ``last`` isn't a timestamp the window printed, or the
            record isn't valid.
    """
    stamps = window.turns.stamps
    matches = [stamp for stamp in stamps if stamp.time == model_record.last]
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
    )
    fields = model_record.model_dump(exclude={'last'}, exclude_none=True)
    as_of = min(_parse_time(last.time), now) if window.backfill else None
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
                f'record {number}: {_record.describe_errors(error)}'
            ) from error
        except ValueError as error:
            raise _call.CallError(f'record {number}: {error}') from error
        if record.audience not in config.audience:
            raise _call.CallError(
                f'record {number}: audience {record.audience!r} isn\'t one of'
                f' {', '.join(config.audience)}',
            )
        records.append(record)
    return records


@contextlib.contextmanager
def _hold_lock(state: Path) -> Iterator[bool]:
    """Hold an ``flock`` on ``STATE/driver``, if no other process does; yields
    whether it's held. Closing the file releases it, as a process's end does."""
    _check_dir(state)
    descriptor = os.open(state / LOCK_NAME, os.O_RDWR | os.O_CREAT, 0o644)
    try:
        try:
            fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
            locked = True
        except BlockingIOError:
            locked = False
        yield locked
    finally:
        os.close(descriptor)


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
    files: _call.Files
    _slots: asyncio.Semaphore = field(init=False)
    _pause: _Pause = field(init=False)
    _tasks: dict[str, asyncio.Task[None]] = field(default_factory=dict, init=False)
    _stopped: set[str] = field(default_factory=set, init=False)
    """Subjects whose wait a newer writer replaced, left stopped until the
    process restarts."""

    _skipped: dict[str, str] = field(default_factory=dict, init=False)
    """Why each skipped subject was last skipped, to report each reason once."""

    def __post_init__(self) -> None:
        self._slots = asyncio.Semaphore(self.options.concurrency)
        self._pause = _Pause(self._make_backoff())

    def _make_backoff(self) -> _Backoff:
        return _Backoff(self.options.backoff_seconds, self.options.max_backoff_seconds)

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
        command = _call.make_command(self.options.call, self.files)
        await self._pause.wait()
        async with self._slots:
            started = time.monotonic()
            reply = await _call.call(command, prompt, self.options.call_timeout)
            seconds = time.monotonic() - started
        self._pause.backoff.reset()
        _log_usage(state, window, len(reply.records), seconds, reply.usage)
        return resolve(reply, state.name, config, window)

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
        """Read the next window, call the model on it unless it's empty, and
        append what comes back. Returns whether there's more to read."""
        session = claude_code.find_session(
            _read_session(state), self.options.sessions_dir
        )
        transcripts = claude_code.list_transcripts(session, self.options.projects_dir)
        window = _read_window(transcripts, cursor, self.options.max_chars)
        if window.recent and window.turns.stamps and not (state / 'start').exists():
            _save(state, 'start', window.turns.stamps[0].time)
        records = (
            await self._call(state, config, raw_records, window)
            if window.turns.lines
            else []
        )
        end = window.turns.cursor if window.turns.cursor != cursor else None
        await asyncio.shield(self._commit(state, records, end))
        return window.backfill

    async def handle_window(self, state: Path) -> bool:
        """Handle the next window. Returns whether there's more to read.

        If the latest record's window was appended but its cursor wasn't saved,
        as after a crash, this saves the cursor and makes no call.
        """
        _check_dir(state)
        config = read_config(state)
        raw_records = await self.options.store.records(state.name)
        cursor = _wait.read_value(state / 'cursor')
        end = _find_resume(raw_records, cursor)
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

    async def _fail(self, state: Path, error: Exception, backoff: _Backoff) -> None:
        """Report a failure, and back off before the retry."""
        _LOGGER.warning('%s: %s', state.name, error)
        _write_error(state, error)
        if isinstance(error, _call.CallError) and error.account:
            self._pause.extend()
        await asyncio.sleep(backoff.take_delay())

    async def _wake_until_done(self, state: Path) -> None:
        backoff = self._make_backoff()
        done = False
        while not done:
            try:
                await self.wake(state)
                done = True
            except _FAILURES as error:
                await self._fail(state, error, backoff)
        _clear_error(state)

    async def _wait(
        self, state: Path, ack: int | None, backoff: _Backoff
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
            with _hold_lock(state) as locked:
                if locked:
                    self._skipped.pop(state.name, None)
                    _LOGGER.info('%s: driving', state.name)
                    await self._loop(state)
                else:
                    self._skip(state.name, f'another process holds {state / LOCK_NAME}')
        except _Retired:
            _LOGGER.info('%s: stopped: its state directory is gone', state.name)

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
    with tempfile.TemporaryDirectory(prefix='supercompactor-drive-') as directory:
        files = _call.write_files(Path(directory))
        await Driver(options, files).run()
