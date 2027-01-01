"""A summarizer's wait on its subject, sleeping through routine turns.

A summarizer waits with ``botwatch run`` on the config and state file in its
state directory, and each exit wakes it for a model turn. Some of a subject's
turns are routine, such as a heartbeat that only restarts its own wait and
prints a status line, and a wake for them teaches the summarizer nothing. Given
a pattern for such replies, :func:`wait` moves the summarizer's cursor past a
stretch of routine turns, acknowledges botwatch's output and waits again, so
only a wake with something else in it reaches the summarizer.

A wait on a transcript the subject no longer writes to would never wake, as
when the subject starts a new transcript, or the state directory moves to a new
subject session. So :func:`wait` ends with :data:`STALE_STATUS` once the config
watches one of Claude Code's transcripts but not the subject's current one, and
the summarizer's wake re-arms it.
"""

import asyncio
import json
import os
import pydantic
import re
import shutil
import sys
import yaml
from . import _process
from . import claude_code
from dataclasses import dataclass
from pathlib import Path

BOTWATCH = 'botwatch'
"""botwatch's command name."""

_SIGNAL_STATUS = 128
"""A process ended by signal N exits 128 + N, as a shell reports it."""

STALE_STATUS = 75
"""The exit status when the config watches a transcript the subject has left:
``EX_TEMPFAIL``, which botwatch doesn't use."""


@dataclass(frozen=True)
class Run:
    """How a botwatch run ended."""

    status: int
    """Its exit status; 128 plus the signal for one a signal ended."""

    output: bytes
    """What it printed on stdout."""

    transcript: Path | None = None
    """For a stale config, the subject's current transcript, to re-arm on."""


@dataclass(frozen=True)
class Options:
    session_id: str
    """The subject's desktop session ID; the fallback while ``session_file``
    has no value."""

    state: Path
    """The summarizer's state directory, holding ``watch.yaml``, ``state.yaml``
    and ``cursor``."""

    skip: re.Pattern[str] | None
    """What a routine reply matches in full; None to wake on every exit."""

    botwatch: str = BOTWATCH
    ack: int | None = None
    """The ``seq`` of the last line the summarizer handled, for the first run."""

    sessions_dir: Path | None = None
    projects_dir: Path | None = None

    poll_seconds: float = 60
    """How often a run checks that the config still watches the subject's
    current transcript."""

    session_file: Path | None = None
    """A file naming the subject's session, read at each check in place of
    ``session_id`` while it has a value, for a subject that can move to a new
    session."""


def find_botwatch() -> str:
    """botwatch beside the running Python, as in the same virtual environment,
    or else the one on ``PATH``."""
    return shutil.which(BOTWATCH, path=str(Path(sys.executable).parent)) or BOTWATCH


async def _run_botwatch(options: Options, ack: int | None) -> Run:
    """Run botwatch once, with the caller's stdin and stderr. Cancelling it
    kills and reaps the run."""
    command = [
        options.botwatch,
        'run',
        '--config',
        str(options.state / 'watch.yaml'),
        '--state',
        str(options.state / 'state.yaml'),
        *(('--ack', str(ack)) if ack is not None else ()),
    ]
    async with _process.start(command, stdout=asyncio.subprocess.PIPE) as process:
        output, _ = await process.communicate()
    status = await process.wait()
    return Run(status=status if status >= 0 else _SIGNAL_STATUS - status, output=output)


def read_value(path: Path) -> str | None:
    """A one-line file's value, such as a cursor; None if it's missing or empty."""
    try:
        value = path.read_text(encoding='utf-8').strip() or None
    except FileNotFoundError:
        value = None
    return value


def _read_session_id(options: Options) -> str:
    """The subject's session ID, from ``session_file`` if it names one."""
    found = (
        read_value(options.session_file) if options.session_file is not None else None
    )
    return found or options.session_id


def _find_transcript(options: Options) -> Path | None:
    """The subject's current transcript; None if it can't be found.

    Raises:
        OSError: It could be in what can't be read, so a wait might never wake.
    """
    try:
        session = claude_code.find_session(
            _read_session_id(options), options.sessions_dir
        )
        transcript = claude_code.find_current_transcript(session, options.projects_dir)
    except LookupError:
        transcript = None
    return transcript


class _Source(pydantic.BaseModel):
    """A botwatch source, as far as a wait reads it."""

    type: str
    path: str | None = None


class _Config(pydantic.BaseModel):
    """A botwatch config, as far as a wait reads it."""

    sources: list[_Source] = pydantic.Field(default_factory=list)


def _read_config(path: Path) -> _Config | None:
    """A botwatch config; None if it can't be read."""
    try:
        config = _Config.model_validate(yaml.safe_load(path.read_text('utf-8')))
    except OSError, ValueError, yaml.YAMLError:
        config = None
    return config


def _list_watched_transcripts(options: Options) -> set[Path]:
    """The config's file sources on Claude Code's transcripts, resolved."""
    config = _read_config(options.state / 'watch.yaml')
    sources = config.sources if config is not None else []
    projects_dir = (options.projects_dir or claude_code.find_projects_dir()).resolve()
    paths = {
        Path(source.path).resolve()
        for source in sources
        if source.type == 'file' and source.path is not None
    }
    return {path for path in paths if path.parent.parent == projects_dir}


def _find_stale(options: Options) -> Path | None:
    """The subject's current transcript, if the config watches one of Claude
    Code's transcripts but not it."""
    watched = _list_watched_transcripts(options)
    current = _find_transcript(options) if watched else None
    return None if current is None or current.resolve() in watched else current


async def _wait_until_stale(options: Options) -> Path:
    """Check the config every :attr:`Options.poll_seconds` until it's stale, and
    return the transcript to re-arm on."""
    transcript = None
    while transcript is None:
        await asyncio.sleep(options.poll_seconds)
        transcript = _find_stale(options)
    return transcript


async def _run_until_stale(options: Options, ack: int | None) -> Run:
    """Run botwatch once, unless the config is stale, and end the run if it
    goes stale meanwhile. Events the run reported then are left unacknowledged,
    so the next run reports them again."""
    transcript = _find_stale(options)
    run = Run(status=STALE_STATUS, output=b'', transcript=transcript)
    if transcript is None:
        botwatch = asyncio.create_task(_run_botwatch(options, ack))
        stale = asyncio.create_task(_wait_until_stale(options))
        try:
            await asyncio.wait({botwatch, stale}, return_when=asyncio.FIRST_COMPLETED)
        finally:
            for task in (botwatch, stale):
                task.cancel()
            await asyncio.gather(botwatch, stale, return_exceptions=True)
        run = (
            Run(status=STALE_STATUS, output=b'', transcript=stale.result())
            if botwatch.cancelled()
            else botwatch.result()
        )
    return run


def find_last_seq(output: bytes) -> int | None:
    """The ``seq`` of the last line of botwatch's output, if it has one."""
    lines = output.strip().splitlines()
    try:
        record = json.loads(lines[-1]) if lines else None
    except ValueError:
        record = None
    seq = record.get('seq') if isinstance(record, dict) else None
    return seq if isinstance(seq, int) else None


def save_value(path: Path, value: str) -> None:
    """Replace a file, such as the cursor, with ``value`` and a newline, at
    once, so a reader never sees half of it."""
    temporary = path.with_name(f'.{path.name}.{os.getpid()}')
    temporary.write_text(f'{value}\n', encoding='utf-8')
    os.replace(temporary, path)


def _find_routine_end(
    options: Options,
    skip: re.Pattern[str],
    cursor: str,
) -> str | None:
    """The last turn end after the cursor, if everything since is routine; None
    if anything isn't, or the session or the cursor can't be found."""
    try:
        session = claude_code.find_session(
            _read_session_id(options), options.sessions_dir
        )
        transcripts = claude_code.list_transcripts(session, options.projects_dir)
        end = claude_code.find_routine_end(transcripts, cursor, skip)
    except LookupError, OSError:
        end = None
    return end


def _judge(run: Run, options: Options) -> tuple[int, str] | None:
    """For a run that woke for routine turns only, the ``seq`` to acknowledge
    and the cursor to save; None for a run whose exit goes to the caller."""
    seq = find_last_seq(run.output) if run.status == 0 else None
    cursor = read_value(options.state / 'cursor')
    end = None
    if options.skip is not None and seq is not None and cursor is not None:
        end = _find_routine_end(options, options.skip, cursor)
    return (seq, end) if seq is not None and end is not None else None


async def wait(options: Options) -> Run:
    """Wait as ``botwatch run`` does, sleeping through wakes for routine turns.

    A run that prints events is skipped when the session's messages after the
    one in ``STATE/cursor`` are routine (see
    :func:`claude_code.find_routine_end`): the cursor moves to their last turn
    end, and botwatch runs again, acknowledging the output. A run that turns
    something else up, fails, is ended by a signal, or ends with no output, as
    at its quiet timeout, is returned as it is. So is a stale config, as a run
    with :data:`STALE_STATUS`.
    """
    run = await _run_until_stale(options, options.ack)
    while (skipped := _judge(run, options)) is not None:
        seq, cursor = skipped
        save_value(options.state / 'cursor', cursor)
        run = await _run_until_stale(options, seq)
    return run
