"""A summarizer's wait on its subject, sleeping through routine turns.

A summarizer waits with ``botwatch run`` on the config and state file in its
state directory, and each exit wakes it for a model turn. Some of a subject's
turns are routine, such as a heartbeat that only restarts its own wait and
prints a status line, and a wake for them teaches the summarizer nothing. Given
a pattern for such replies, :func:`wait` moves the summarizer's cursor past a
stretch of routine turns, acknowledges botwatch's output and waits again, so
only a wake with something else in it reaches the summarizer.
"""

import asyncio
import contextlib
import json
import os
import re
import shutil
import sys
from . import claude_code
from dataclasses import dataclass
from pathlib import Path

BOTWATCH = 'botwatch'
"""botwatch's command name."""

_SIGNAL_STATUS = 128
"""A process ended by signal N exits 128 + N, as a shell reports it."""


@dataclass(frozen=True)
class Run:
    """How a botwatch run ended."""

    status: int
    """Its exit status; 128 plus the signal for one a signal ended."""

    output: bytes
    """What it printed on stdout."""


@dataclass(frozen=True)
class Options:
    session_id: str
    """The subject's desktop session ID."""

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


def find_botwatch() -> str:
    """botwatch beside the running Python, as in the same virtual environment,
    or else the one on ``PATH``."""
    return shutil.which(BOTWATCH, path=str(Path(sys.executable).parent)) or BOTWATCH


async def _run_botwatch(options: Options, ack: int | None) -> Run:
    """Run botwatch once, with the caller's stdin and stderr. Cancelling it
    kills and reaps the run."""
    process = await asyncio.create_subprocess_exec(
        options.botwatch,
        'run',
        '--config',
        str(options.state / 'watch.yaml'),
        '--state',
        str(options.state / 'state.yaml'),
        *(('--ack', str(ack)) if ack is not None else ()),
        stdout=asyncio.subprocess.PIPE,
    )
    try:
        output, _ = await process.communicate()
    finally:
        if process.returncode is None:
            with contextlib.suppress(ProcessLookupError):
                process.kill()
            await process.wait()
    status = await process.wait()
    return Run(status=status if status >= 0 else _SIGNAL_STATUS - status, output=output)


def _find_last_seq(output: bytes) -> int | None:
    """The ``seq`` of the last line of botwatch's output, if it has one."""
    lines = output.strip().splitlines()
    try:
        record = json.loads(lines[-1]) if lines else None
    except ValueError:
        record = None
    seq = record.get('seq') if isinstance(record, dict) else None
    return seq if isinstance(seq, int) else None


def _read_cursor(path: Path) -> str | None:
    try:
        cursor = path.read_text(encoding='utf-8').strip() or None
    except FileNotFoundError:
        cursor = None
    return cursor


def _save_cursor(path: Path, cursor: str) -> None:
    """Replace the cursor file at once, so a reader never sees half of it."""
    temporary = path.with_name(f'.{path.name}.{os.getpid()}')
    temporary.write_text(f'{cursor}\n', encoding='utf-8')
    os.replace(temporary, path)


def _find_routine_end(
    options: Options,
    skip: re.Pattern[str],
    cursor: str,
) -> str | None:
    """The last turn end after the cursor, if everything since is routine; None
    if anything isn't, or the session or the cursor can't be found."""
    try:
        session = claude_code.find_session(options.session_id, options.sessions_dir)
        transcripts = claude_code.list_transcripts(session, options.projects_dir)
        end = claude_code.find_routine_end(transcripts, cursor, skip)
    except LookupError, OSError:
        end = None
    return end


def _judge(run: Run, options: Options) -> tuple[int, str] | None:
    """For a run that woke for routine turns only, the ``seq`` to acknowledge
    and the cursor to save; None for a run whose exit goes to the caller."""
    seq = _find_last_seq(run.output) if run.status == 0 else None
    cursor = _read_cursor(options.state / 'cursor')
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
    at its quiet timeout, is returned as it is.
    """
    run = await _run_botwatch(options, options.ack)
    while (skipped := _judge(run, options)) is not None:
        seq, cursor = skipped
        _save_cursor(options.state / 'cursor', cursor)
        run = await _run_botwatch(options, seq)
    return run
