"""Compare two versions of ``supercompactor`` on real sessions, changing nothing:

    python -m tests.compare OLD NEW --store STORE --states STATES [--subject S]...

``OLD`` and ``NEW`` are the commands to run, each split as a shell would. A script that
wraps one has to ``exec`` it, or its exit status and memory are the script's. Every
command that a consumer depends on runs with both, side by side, and what they print,
how they exit and what they write has to match. What goes by the marks on sessions runs
once more with marked sessions held.

**It doesn't try everything.** It leaves out ``claude-code wait`` and ``claude-code
call``, the commands that a new stop is handed to, and options such as ``snapshot
--audience`` and ``read --branch``. The conformance suite is for those that 1.0 has.

**Nothing real changes.** Everything runs on a copy of the store, the state
directories and the sessions' transcripts, which also keeps a live session from growing
between the two. A command that writes gets a copy for each version. ``drive`` calls no
model: ``_digesting_model.py`` stands in for one, and answers each window with a record
that holds a digest of its prompt. So the two stores match only if all the prompts did.

**The report is safe to share.** It says which command, subject and place differ, such
as ``$[0].topics[2].state`` or ``line 14``, and quotes nothing unless asked to with
``--show``. JSON is compared by value, so its spacing and its keys' order don't count. A
field that only ``NEW`` prints or writes is a difference, unless ``--new-field`` names it.

It exits 0 if everything matched, and 1 if anything didn't.
"""

import argparse
import collections
import contextlib
import functools
import json
import os
import re
import shlex
import signal
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Callable
from collections.abc import Collection
from collections.abc import Iterator
from collections.abc import Mapping
from collections.abc import Sequence
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from dataclasses import field
from dataclasses import replace
from datetime import UTC
from datetime import datetime
from datetime import timedelta
from pathlib import Path
from tests import _copies
from tests import _differences
from tests import _outcomes
from tests import _written
from tests._copies import Inputs
from tests._copies import Subject
from tests._differences import Json
from tests._outcomes import Comparison
from tests._outcomes import Outcome
from typing import IO
from typing import Self

_TIME = r'\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|\+00:00)'

_STAND_IN = Path(__file__).with_name('_digesting_model.py')
"""What answers ``drive``'s calls."""

_APPENDED: tuple[dict[str, Json], ...] = (
    {
        'time': '2026-12-01T12:00:00+05:30',
        'type': 'summary',
        'topic': 'compared',
        'title': 'Compare',
        'text': 'Café 🚀',
        'audience': 'team',
        'links': ['https://example.com/1'],
    },
    {
        'type': 'needs_user',
        'topic': 'compared',
        'title': 'Compare',
        'text': 'Which one?',
        'audience': 'team',
        'action': 'Say which one.',
        'blocking': False,
    },
)
"""The records for ``append``, one of them without a time."""

_PERSON = 'compare'
"""Who clears and holds marks."""

_MARK = ('subject', 'session', 'reason')
"""The fields that name a mark."""

_JUDGED = (*_MARK, 'state', 'held', 'since', 'unreadable', 'history', 'holds')
"""What both versions have to make of a mark that either of them wrote. That leaves out
its stops, as ``NEW`` can know of more."""

_HELD_SINCE = '2000-01-01T00:00:00Z'
"""A time from before any stop."""

_MAX_AHEAD = timedelta(seconds=5)
"""How far past the clock a version can write a time, as after one of the same second."""

_GOING_BY_MARKS = (
    'status',
    'snapshot',
    'contamination',
    'flag',
    'claude-code turns',
    'claude-code drive',
)
"""How the commands start that do something else if a session is held."""

_MAX_CHARS = 100_000
"""The most a window holds, as ``drive`` reads one by default."""

_BLANKED_BYTES = 2_000_000
"""How much of a transcript's end ``blank`` is tried on."""

_DRIVEN_MESSAGES = 300
"""How many messages before its transcript's end ``drive`` starts each subject."""

_IDLE_SECONDS = 3.0
"""How long ``drive`` has to be idle before it counts as waiting."""

_IDLE_CHECK_SECONDS = 0.5

_IDLE_SHARE = 0.1
"""The most of a processor that idle processes use, as to poll."""

_STOP_SECONDS = 30
"""How long ``drive`` can take to stop."""


@dataclass(frozen=True)
class Version:
    name: str
    command: tuple[str, ...]

    def hold(self, since: str = _HELD_SINCE) -> Self:
        """The same version, with sessions held that had a stop after this time."""
        setting = f'SUPERCOMPACTOR_ENFORCE_FLAGS_FROM={since}'
        return replace(self, command=('env', setting, *self.command))


@dataclass(frozen=True)
class Case:
    """Something to do with both versions."""

    command: str
    perform: Callable[[Version], Outcome]
    subject: str | None = None


# ---------------------------------------------------------------------- Running


@dataclass(frozen=True)
class Message:
    """A message that a read can start from."""

    uuid: str
    time: str


def find_message(transcript: Path, back: float | int) -> Message | None:
    """The main thread's last message before a place in a transcript: a number of lines
    before its end, or a share of them."""
    lines = transcript.read_bytes().splitlines()
    skipped = int(len(lines) * back) if isinstance(back, float) else back
    found = None
    for line in reversed(lines[: max(1, len(lines) - skipped)]):
        entry = _differences.parse(line.decode('utf-8', 'replace'))
        if (
            isinstance(entry, dict)
            and entry.get('type') in ('user', 'assistant')
            and not entry.get('isSidechain')
            and isinstance(uuid := entry.get('uuid'), str)
            and isinstance(stamp := entry.get('timestamp'), str)
        ):
            found = Message(uuid, stamp)
            break
    return found


def _make_environment() -> dict[str, str]:
    """The environment to run in: the caller's, without a store or states of its own,
    and with no git hook to act on what's written to a copy."""
    return {
        **{
            key: value
            for key, value in os.environ.items()
            if key not in ('SUPERCOMPACTOR_STORE', 'SUPERCOMPACTOR_STATES')
        },
        'GIT_CONFIG_COUNT': '1',
        'GIT_CONFIG_KEY_0': 'core.hooksPath',
        'GIT_CONFIG_VALUE_0': '/dev/null',
    }


def _to_bytes(memory: int) -> int:
    """A process's peak memory in bytes, which Linux counts in kilobytes."""
    return memory if sys.platform == 'darwin' else memory * 1024


def _read_group(group: int) -> dict[int, float]:
    """The processor time, in seconds, of each process that's running in a group."""
    times = {}
    for line in subprocess.run(
        ['ps', '-A', '-o', 'pid=,pgid=,stat=,cputime='],
        capture_output=True,
        check=True,
        encoding='utf-8',
    ).stdout.splitlines():
        pid, pgid, state, used = line.split()
        if int(pgid) == group and not state.startswith('Z'):
            seconds = 0.0
            for part in used.replace('-', ':').split(':'):
                seconds = seconds * 60 + float(part)
            times[int(pid)] = seconds
    return times


class StoppedError(Exception):
    """A command was to start after ``Bench.stop``."""


@dataclass
class Bench:
    """Runs either version on the copies."""

    inputs: Inputs
    root: Path
    timeout: float
    versions: tuple[Version, ...] = ()
    botwatch: str | None = None
    started: datetime = field(default_factory=lambda: datetime.now(UTC))
    running: set[int] = field(default_factory=set)
    """The process groups it has started that haven't ended."""

    _is_stopped: bool = field(default=False, init=False)

    _starting: threading.Lock = field(default_factory=threading.Lock, init=False)
    """Taken to start a process, so that none can while ``stop`` ends them."""

    def stop(self) -> None:
        """End whatever is running, and start nothing from then on."""
        with self._starting:
            self._is_stopped = True
            for group in tuple(self.running):
                with contextlib.suppress(ProcessLookupError, PermissionError):
                    os.killpg(group, signal.SIGKILL)

    def start(
        self,
        command: Sequence[str],
        stdin: IO[bytes] | int = subprocess.DEVNULL,
        stdout: IO[bytes] | int = subprocess.DEVNULL,
        stderr: IO[bytes] | int = subprocess.DEVNULL,
    ) -> subprocess.Popen[bytes]:
        """Start a process in a group of its own, for ``finish`` to wait for."""
        with self._starting:
            if self._is_stopped:
                raise StoppedError
            process = subprocess.Popen(  # pylint: disable=consider-using-with
                command,
                stdin=stdin,
                stdout=stdout,
                stderr=stderr,
                env=_make_environment(),
                start_new_session=True,
            )
            self.running.add(process.pid)
        return process

    def make_home(self, version: Version) -> Path:
        """A directory of a version's own, for what it writes."""
        return Path(tempfile.mkdtemp(prefix=f'{version.name}-', dir=self.root))

    def _hide_now(self, match: re.Match[str]) -> str:
        try:
            stamp = datetime.fromisoformat(match[0])
        except ValueError:
            # It only looks like a time, as in a session about parsing them.
            stamp = datetime.min.replace(tzinfo=UTC)
        latest = datetime.now(UTC) + _MAX_AHEAD
        is_new = self.started.replace(microsecond=0) <= stamp <= latest
        return re.sub(r'\d', '0', match[0]) if is_new else match[0]

    def normalize(self, output: bytes, home: Path | None = None) -> bytes:
        """An output without what has to differ: a version's own directory, and the
        digits of any time between when this began and now. A time's format stays."""
        if home is not None:
            output = output.replace(os.fsencode(home), b'$HOME')
        text = output.decode('utf-8', 'surrogateescape')
        return re.sub(_TIME, self._hide_now, text).encode('utf-8', 'surrogateescape')

    def finish(
        self, outcome: Outcome, process: subprocess.Popen[bytes], timeout: float
    ) -> int:
        """Wait for a process, ending it after a time, and count what it used, which
        ``os.wait4`` says. Returns its exit status. Any child it left is ended too."""
        timer = threading.Timer(timeout, process.kill)
        timer.start()
        _, status, usage = os.wait4(process.pid, 0)
        timer.cancel()
        process.returncode = os.waitstatus_to_exitcode(status)
        with contextlib.suppress(ProcessLookupError, PermissionError):
            os.killpg(process.pid, signal.SIGKILL)
        self.running.discard(process.pid)
        outcome.seconds += usage.ru_utime + usage.ru_stime
        outcome.memory = max(outcome.memory, _to_bytes(usage.ru_maxrss))
        return process.returncode

    def _capture(
        self,
        outcome: Outcome,
        command: Sequence[str],
        stdin: bytes = b'',
    ) -> tuple[int, bytes, bytes]:
        """Run a command to its end, counting what it used. Returns its exit status, and
        what it printed to stdout and stderr."""
        with (
            tempfile.TemporaryFile() as source,
            tempfile.TemporaryFile() as stdout,
            tempfile.TemporaryFile() as stderr,
        ):
            source.write(stdin)
            source.seek(0)
            process = self.start(command, source, stdout, stderr)
            status = self.finish(outcome, process, self.timeout)
            stdout.seek(0)
            stderr.seek(0)
            captured = status, stdout.read(), stderr.read()
        return captured

    def run(
        self,
        outcome: Outcome,
        version: Version,
        *args: str,
        prefix: str = '',
        home: Path | None = None,
        stdin: bytes = b'',
    ) -> None:
        """Run a command to its end, and add what it printed and how it exited."""
        status, stdout, stderr = self._capture(
            outcome, [*version.command, *args], stdin
        )
        outcome.outputs |= {
            f'{prefix}exit status': str(status).encode(),
            f'{prefix}stdout': self.normalize(stdout, home),
            f'{prefix}stderr': self.normalize(stderr, home),
        }

    def read(self, *args: str, version: Version, stdin: bytes = b'') -> Outcome:
        outcome = Outcome()
        self.run(outcome, version, *args, stdin=stdin)
        return outcome

    def init(self, version: Version) -> Outcome:
        """Create a store."""
        outcome = Outcome()
        home = self.make_home(version)
        store = home / 'store'
        self.run(outcome, version, 'init', '--branch=main', str(store), home=home)
        if (store / '.git').exists():
            files = [
                path.relative_to(store)
                for path in store.rglob('*')
                if '.git' not in path.parts
            ]
            outcome.outputs['files'] = '\n'.join(sorted(map(str, files))).encode()
            branch = _copies.run_git(store, 'symbolic-ref', 'HEAD')
            outcome.outputs['branch'] = branch.encode()
        return outcome

    def _add_changes(
        self,
        outcome: Outcome,
        store: Path,
        before: Mapping[str, str],
        prefix: str = '',
    ) -> None:
        """Add what a store got since its refs were as ``before``."""
        for name, text in _written.describe_changes(store, before).items():
            outcome.outputs[f'{prefix}{name}'] = self.normalize(text.encode())

    def _write(
        self,
        outcome: Outcome,
        version: Version,
        store: Path,
        *args: str,
        prefix: str = '',
        stdin: bytes = b'',
    ) -> None:
        """Run a command that adds to a store of the version's own, and prints the
        store's new commit."""
        home = store.parent
        args = (*args, f'--store={store}')
        self.run(outcome, version, *args, prefix=prefix, home=home, stdin=stdin)
        head = _copies.run_git(store, 'rev-parse', 'HEAD').strip().encode()
        printed = f'{prefix}stdout'
        outcome.outputs[printed] = outcome.outputs[printed].replace(head, b'$HEAD')

    def _copy_own_store(self, version: Version) -> Path:
        store = self.make_home(version) / 'store'
        _copies.copy_files(self.inputs.store, store)
        return store

    def append(self, version: Version) -> Outcome:
        """Add two records at once."""
        outcome = Outcome()
        store = self._copy_own_store(version)
        before = _written.read_refs(store)
        subject = f'--subject={self.inputs.subjects[0].name}'
        lines = '\n'.join(map(json.dumps, _APPENDED)).encode()
        self._write(outcome, version, store, 'append', subject, stdin=lines)
        self._add_changes(outcome, store, before)
        return outcome

    def scan(self, name: str, version: Version) -> Outcome:
        """Record every subject's mark, by the command's current name or its earlier
        one."""
        outcome = Outcome()
        store = self._copy_own_store(version)
        for subject in self.inputs.subjects:
            before = _written.read_refs(store)
            prefix = f'{subject.name}: '
            self._write(
                outcome,
                version,
                store,
                *(name, 'scan'),
                f'--subject={subject.name}',
                f'--session={subject.session}',
                *self.inputs.where,
                prefix=prefix,
            )
            self._add_changes(outcome, store, before, prefix)
        return outcome

    def _add_marks(
        self,
        outcome: Outcome,
        version: Version,
        store: Path,
        name: str,
    ) -> list[dict[str, Json]]:
        """Add what a version makes of the marks in a store. Returns all that it says of
        them."""
        # What this costs isn't part of what the case does.
        status, stdout, _ = self._capture(
            Outcome(),
            [*version.command, 'contamination', 'list', '--json', f'--store={store}'],
        )
        listed = _differences.parse(stdout.decode('utf-8', 'replace'))
        # The list has the latest first, and which that is can be a matter of timing.
        marks = sorted(
            (
                mark
                for mark in (listed if isinstance(listed, list) else [])
                if isinstance(mark, dict)
            ),
            key=lambda mark: [str(mark.get(key)) for key in _MARK],
        )
        judged = [{key: mark.get(key) for key in _JUDGED} for mark in marks]
        outcome.outputs[name] = self.normalize(json.dumps(judged).encode())
        outcome.outputs[f'{name}: exit status'] = str(status).encode()
        return marks

    def decide(self, name: str, version: Version) -> Outcome:
        """Clear or hold every mark that stands, as a person. Then both versions read what
        this one wrote."""
        outcome = Outcome()
        # A clear is for a session that's held, and a hold for one that isn't.
        held_since = (
            _HELD_SINCE
            if name == 'clear'
            else self.started.strftime('%Y-%m-%dT%H:%M:%SZ')
        )
        version = version.hold(held_since)
        store = self._copy_own_store(version)
        marks = self._add_marks(outcome, version, store, 'the marks')
        standing = [mark for mark in marks if mark.get('state') != 'cleared']
        for i, mark in enumerate(standing, start=1):
            prefix = f'mark {i}: '
            before = _written.read_refs(store)
            self._write(
                outcome,
                version,
                store,
                *('contamination', name, f'--by={_PERSON}'),
                *(
                    f'--{key}={mark.get(key)}'
                    for key in ('subject', 'session', 'since')
                ),
                prefix=prefix,
            )
            self._add_changes(outcome, store, before, prefix)
            _set_stops_apart(outcome, prefix)
        for reader in (reader.hold(held_since) for reader in self.versions):
            who = (
                'the version that wrote them'
                if reader == version
                else 'the other version'
            )
            self._add_marks(outcome, reader, store, f'the marks as {who} reads them')
        outcome.had_nothing_to_do = not standing and not outcome.list_failures()
        outcome.notes.append(f'{len(standing)} marks')
        return outcome

    def _rewind(self, states: Path) -> dict[str, int]:
        """Start each subject a little before its transcript's end, with nothing of its
        last wait. Returns how many calls each had logged."""
        logged = {}
        for subject in self.inputs.subjects:
            state = states / subject.name
            for path in state.iterdir():
                if path.name.startswith(('watch.yaml', 'state.yaml', 'driver-calling')):
                    path.unlink()
            start = find_message(subject.transcripts[-1], _DRIVEN_MESSAGES)
            if start is not None:
                (state / 'cursor').write_text(f'{start.uuid}\n', encoding='utf-8')
            usage = state / 'usage.jsonl'
            logged[subject.name] = (
                len(usage.read_bytes().splitlines()) if usage.exists() else 0
            )
        return logged

    def _wait_until_idle(self, process: subprocess.Popen[bytes], answers: Path) -> bool:
        """Wait for a process to end, or for it and its children to do nothing: start
        no process, get no answer, and hardly use the processor. Returns whether that
        came in time."""
        now = time.monotonic()
        deadline, idle_since = now + self.timeout, now
        seen: tuple[set[int], int] = (set(), 0)
        used = 0.0
        while now < deadline and now - idle_since < _IDLE_SECONDS:
            time.sleep(_IDLE_CHECK_SECONDS)
            now, times = time.monotonic(), _read_group(process.pid)
            if process.pid not in times:
                break
            now_seen = (set(times), len(_copies.list_files(answers)))
            now_used = sum(times.values())
            if now_seen != seen or now_used - used > _IDLE_SHARE * _IDLE_CHECK_SECONDS:
                idle_since = now
            seen, used = now_seen, now_used
        return now < deadline

    def drive(self, version: Version) -> Outcome:
        """Summarize every subject's latest messages, then stop."""
        outcome = Outcome()
        home = self.make_home(version)
        store, states, answers = home / 'store', home / 'states', home / 'answers'
        _copies.copy_files(self.inputs.store, store)
        _copies.copy_files(self.inputs.states, states)
        logged = self._rewind(states)
        before = _written.read_refs(store)
        stand_in = [sys.executable, '-I', str(_STAND_IN), str(answers)]
        process = self.start(
            [
                *version.command,
                *('claude-code', 'drive', f'--store={store}', f'--states={states}'),
                f'--call={shlex.join(stand_in)} {{instructions}} {{schema}}',
                *([f'--botwatch={self.botwatch}'] if self.botwatch else []),
                *self.inputs.where,
            ]
        )
        finished = self._wait_until_idle(process, answers)
        with contextlib.suppress(ProcessLookupError):
            process.send_signal(signal.SIGTERM)
        status = self.finish(outcome, process, _STOP_SECONDS)
        outcome.outputs['exit status'] = str(status).encode()
        outcome.outputs['caught up in time'] = str(finished).encode()
        for subject in self.inputs.subjects:
            self._add_state(outcome, states / subject.name, logged[subject.name], home)
        self._add_answers(outcome, answers, home)
        _add_notes(outcome)
        self._add_changes(outcome, store, before)
        # Which subjects' records go in together is a matter of timing.
        del outcome.outputs['number of commits']
        return outcome

    def _add_answers(self, outcome: Outcome, answers: Path, home: Path) -> None:
        """Add the prompts and files that the stand-in for a model was given."""
        for path in sorted(answers.rglob('*')):
            if path.is_file():
                name = f'the call\'s {path.relative_to(answers)}'
                outcome.outputs[name] = self.normalize(path.read_bytes(), home)

    def _add_state(
        self, outcome: Outcome, state: Path, logged: int, home: Path
    ) -> None:
        """Add what ``drive`` left in a state directory."""
        for name in ('cursor', 'start', 'driver-error', 'driver-stopped'):
            path = state / name
            if path.exists():
                outcome.outputs[f'{state.name}: {name}'] = self.normalize(
                    path.read_bytes(), home
                )
        usage = state / 'usage.jsonl'
        if usage.exists():
            lines = []
            for line in usage.read_bytes().splitlines()[logged:]:
                entry = json.loads(line)
                if isinstance(entry.get('seconds'), int | float):
                    entry['seconds'] = 0
                lines.append(json.dumps(entry))
            outcome.outputs[f'{state.name}: usage.jsonl'] = self.normalize(
                '\n'.join(lines).encode()
            )


def _set_stops_apart(outcome: Outcome, prefix: str) -> None:
    """Take the stops that a decision lists out of its records."""
    stops = outcome.stops.setdefault(f'{prefix}stops', set())
    for name, output in outcome.outputs.items():
        if name.startswith(f'{prefix}records of '):
            lines = []
            for line in output.decode('utf-8', 'surrogateescape').splitlines():
                record = _differences.parse(line)
                if isinstance(record, dict) and isinstance(
                    evidence := record.get('evidence'), list
                ):
                    stops.update(json.dumps(stop, sort_keys=True) for stop in evidence)
                    line = json.dumps({**record, 'evidence': []})
                lines.append(line)
            outcome.outputs[name] = '\n'.join(lines).encode('utf-8', 'surrogateescape')


def _add_notes(outcome: Outcome) -> None:
    """Say how much ``drive`` did."""
    errors = sum(name.endswith(': driver-error') for name in outcome.outputs)
    windows = sum('/prompt ' in name for name in outcome.outputs)
    outcome.notes.append(f'{windows} windows answered')
    if errors:
        outcome.notes.append(f'{errors} subjects ended with a driver-error')


# ------------------------------------------------------------------------ Cases


def _reading(
    bench: Bench,
    args: Sequence[str],
    stdin: bytes = b'',
) -> Callable[[Version], Outcome]:
    return lambda version: bench.read(*args, version=version, stdin=stdin)


def _list_settings(case: Case) -> Iterator[Case]:
    """The case by this machine's setting of since when marked sessions are held, and, if
    it goes by that, with them held."""
    yield case
    if case.command.startswith(_GOING_BY_MARKS):
        yield replace(
            case,
            command=f'{case.command} while holding',
            perform=lambda version: case.perform(version.hold()),
        )


def _list_store_cases(bench: Bench) -> Iterator[Case]:
    store = f'--store={bench.inputs.store}'
    states = f'--states={bench.inputs.states}'
    middle = _copies.run_git(
        bench.inputs.store, 'rev-list', '--max-count=200', 'HEAD'
    ).split()
    for args in (
        ('status', store, states),
        ('status', '--json', '--all', store, states),
        ('snapshot', store),
        ('snapshot', '--json', store),
        ('read', store),
        ('read', f'--since={middle[-1]}', store),
        ('needs-refs', store),
        ('contamination', 'list', store),
        ('contamination', 'list', '--json', store),
        ('flag', 'list', '--json', store),
    ):
        named = [arg.split('=')[0] for arg in args if arg not in (store, states)]
        yield from _list_settings(Case(' '.join(named), _reading(bench, args)))


def _list_turns_cases(
    bench: Bench, subject: Subject
) -> Iterator[tuple[str, tuple[str, ...]]]:
    """Each way to read turns that's tried: its name, and the options."""
    current = subject.transcripts[-1]
    middle = find_message(current, 0.5)
    late, later = find_message(current, 0.1), find_message(current, 0.05)
    saved = bench.inputs.states / subject.name / 'cursor'
    mark = (f'--store={bench.inputs.store}', f'--subject={subject.name}')
    limit = f'--max-chars={_MAX_CHARS}'
    yield 'turns', (limit,)
    if saved.exists():
        cursor = saved.read_text(encoding='utf-8').strip()
        yield 'turns --subject --after the cursor', (f'--after={cursor}', *mark)
    else:
        yield 'turns --subject', (limit, *mark)
    if middle is not None:
        yield 'turns --after the middle', (f'--after={middle.uuid}', limit)
    if late is not None and later is not None:
        yield 'turns --from --until', (f'--from={late.time}', f'--until={later.time}')


def _list_subject_cases(bench: Bench, subject: Subject) -> Iterator[Case]:
    for name, args in (
        ('transcript', ()),
        ('transcript --all', ('--all',)),
        ('stops', ()),
        *_list_turns_cases(bench, subject),
    ):
        command = ('claude-code', name.split()[0], *args, *bench.inputs.where)
        perform = _reading(bench, (*command, subject.session))
        yield from _list_settings(Case(f'claude-code {name}', perform, subject.name))
    end = subject.transcripts[-1].read_bytes()[-_BLANKED_BYTES:]
    yield Case('blank', _reading(bench, ('blank',), end), subject.name)


def list_cases(bench: Bench) -> Iterator[Case]:
    """Everything to compare, one command at a time."""
    yield from _list_store_cases(bench)
    for subject in bench.inputs.subjects:
        yield from _list_subject_cases(bench, subject)
    yield Case('init', bench.init)
    yield Case('append', bench.append)
    for name in ('contamination', 'flag'):
        scan = functools.partial(bench.scan, name)
        yield from _list_settings(Case(f'{name} scan', scan))
    for name in ('clear', 'hold'):
        yield Case(f'contamination {name}', functools.partial(bench.decide, name))
    yield from _list_settings(Case('claude-code drive', bench.drive))


# ----------------------------------------------------------------------- Report


def _judge(old: Outcome, last: Comparison) -> str:
    """The word that a case's line starts with."""
    if last.differences:
        verdict = 'DIFFERS'
    elif old.had_nothing_to_do:
        verdict = 'NOTHING'
    else:
        verdict = 'same   '
    return verdict


@dataclass
class Report:
    """Prints each case as it ends, and the totals."""

    costs: dict[str, tuple[Outcome, Outcome]] = field(default_factory=dict)
    counts: collections.Counter[str] = field(default_factory=collections.Counter)

    def add(
        self,
        case: Case,
        old: Outcome,
        new: Outcome,
        tries: Sequence[Comparison],
    ) -> None:
        """Print what one or two tries of a case found to differ."""
        totals = self.costs.setdefault(case.command, (Outcome(), Outcome()))
        for total, outcome in zip(totals, (old, new)):
            total.seconds += outcome.seconds
            total.memory = max(total.memory, outcome.memory)
        last = tries[-1]
        failures = [] if last.differences else old.list_failures()
        verdict = _judge(old, last)
        self.counts[verdict] += 1
        self.counts['failed'] += bool(failures)
        matched_late = len(tries) > 1 and not last.differences
        self.counts['second'] += matched_late
        where = f' ({case.subject})' if case.subject else ''
        notes = [
            f'{sum(map(len, old.outputs.values())):,} bytes',
            *old.notes,
            *last.notes,
            *(['same on the second try'] if matched_late else []),
        ]
        print(f'{verdict} {case.command}{where}: {', '.join(notes)}')
        for line in [*(last.differences or tries[0].differences), *failures]:
            print(f'          {line}')
        sys.stdout.flush()

    def print_totals(self) -> None:
        print(f'\n{'':38}{'processor time':>16}{'most memory':>20}')
        for command, (old, new) in self.costs.items():
            print(
                f'{command:38}'
                f'{old.seconds:>7.1f} -> {new.seconds:<5.1f}s'
                f'{old.memory / 1e6:>10.0f} -> {new.memory / 1e6:<4.0f}MB'
            )
        same, differing = self.counts['same   '], self.counts['DIFFERS']
        print(f'\n{same} of {same + differing} the same.')
        for count, what in (
            (self.counts['failed'], 'failed the same way in both versions'),
            (self.counts['second'], 'matched only on the second try'),
        ):
            if count:
                print(f'Of those, {count} {what}.')
        if self.counts['NOTHING']:
            print(f'Another {self.counts['NOTHING']} had nothing to do.')


@contextlib.contextmanager
def _stopping(bench: Bench) -> Iterator[None]:
    """End whatever is running on the way out, such as after an interrupt."""
    try:
        yield
    finally:
        bench.stop()


def compare(
    bench: Bench,
    only: re.Pattern[str],
    show: bool,
    new_fields: Collection[str],
) -> bool:
    """Run every case that ``only`` matches with both versions. Returns whether
    everything matched.

    What differs is tried again, since a time limit such as ``status``'s can pass between
    the two.
    """
    report = Report()
    before = _copies.list_files(bench.inputs.store, bench.inputs.states)
    with ThreadPoolExecutor(len(bench.versions)) as pool, _stopping(bench):
        for case in list_cases(bench):
            if only.search(case.command):
                tries: list[Comparison] = []
                while len(tries) < 2 and (not tries or tries[-1].differences):
                    old, new = pool.map(case.perform, bench.versions)
                    tries.append(_outcomes.compare(old, new, show, new_fields))
                report.add(case, old, new, tries)
    changed = before ^ _copies.list_files(bench.inputs.store, bench.inputs.states)
    if changed:
        print(f'DIFFERS a command that only reads changed {len(changed)} files')
    report.print_totals()
    return not report.counts['DIFFERS'] and not changed


# ------------------------------------------------------------------ Command line


def _parse_args(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog='python -m tests.compare',
        description='Compare two versions of supercompactor on copies of real'
        ' sessions.',
    )
    parser.add_argument('old', type=shlex.split, help='the command to compare with')
    parser.add_argument('new', type=shlex.split, help='the command to check')
    parser.add_argument('--store', type=Path, required=True)
    parser.add_argument('--states', type=Path, required=True)
    parser.add_argument(
        '--subject', action='append', help='a subject (repeatable; default: all)'
    )
    parser.add_argument(
        '--only',
        type=re.compile,
        default=re.compile(''),
        metavar='REGEX',
        help='compare only the commands it matches, such as "turns|drive"',
    )
    parser.add_argument(
        '--show', action='store_true', help='quote what differs, private text included'
    )
    parser.add_argument(
        '--new-field',
        action='append',
        default=[],
        metavar='NAME',
        help='a field that only NEW has, and is meant to (repeatable)',
    )
    parser.add_argument('--sessions-dir', type=Path)
    parser.add_argument(
        '--projects-dir', type=Path, default=Path.home() / '.claude' / 'projects'
    )
    parser.add_argument('--botwatch', help='the botwatch that drive runs')
    parser.add_argument(
        '--timeout',
        type=float,
        default=600,
        metavar='SECONDS',
        help='how long one command can take (default: %(default)s)',
    )
    return parser.parse_args(argv)


def main(argv: Sequence[str], environment: Mapping[str, str] = os.environ) -> int:
    """Run the comparison. Returns the exit status."""
    args = _parse_args(argv)
    versions = (Version('old', tuple(args.old)), Version('new', tuple(args.new)))
    with tempfile.TemporaryDirectory(
        prefix='compare-', dir=environment.get('TMPDIR')
    ) as name:
        root = Path(name).resolve()
        (root / 'inputs').mkdir()
        inputs = _copies.copy_inputs(args, root / 'inputs')
        matched = compare(
            Bench(inputs, root, args.timeout, versions, args.botwatch),
            args.only,
            args.show,
            args.new_field,
        )
    return 0 if matched else 1


if __name__ == '__main__':
    # So that the copies are removed, which hold the transcripts.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(128 + signal.SIGTERM))
    raise SystemExit(main(sys.argv[1:]))
