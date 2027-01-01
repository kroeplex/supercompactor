"""Compare two versions of ``supercompactor`` on real sessions, changing nothing:

    python -m tests.compare OLD NEW --store STORE --states STATES [--subject S]...

``OLD`` and ``NEW`` are the commands to run, each split as a shell would. A script that
wraps one has to ``exec`` it, or its exit status and memory are the script's. Every
command that a consumer depends on runs with both, side by side, and what they print,
how they exit and what they write has to match.

**Nothing real changes.** Everything runs on a copy of the store, the state
directories and the sessions' transcripts, which also keeps a live session from growing
between the two. A command that writes gets a copy for each version. ``drive`` calls no
model: ``_digesting_model.py`` stands in for one, and answers each window with a record
that holds a digest of its prompt. So the two stores match only if all the prompts did.

**The report is safe to share.** It says which command, subject and place differ, such
as ``$[0].topics[2].state`` or ``line 14``, and quotes nothing unless asked to with
``--show``. JSON is compared by value, so its spacing and its keys' order don't count. A
field that only ``NEW`` prints is no difference, as a consumer has to ignore what it
doesn't know, but the report names it.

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
from datetime import UTC
from datetime import datetime
from pathlib import Path
from tests._copies import Inputs
from tests._copies import Subject
from tests._copies import copy_files
from tests._copies import copy_inputs
from tests._copies import list_files
from tests._copies import run_git
from tests._differences import Json
from tests._differences import find_differences
from tests._differences import parse
from typing import IO

_TIME = r'\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|\+00:00)'

_STAND_IN = Path(__file__).with_name('_digesting_model.py')
"""What answers ``drive``'s calls."""

_PUBLIC_OUTPUTS = frozenset({'exit status', 'caught up in time'})
"""Outputs that hold nothing private, so a report can always quote them."""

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

_DECIDED = ('subject', 'session', 'reason', 'state', 'held')
"""What has to be the same of a mark once somebody has decided on it. The stops that a
clear lists aren't, as ``NEW`` can know of more."""

_MAX_PLACES = 5
"""How many places a report names for each output that differs."""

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


@dataclass
class Outcome:
    """What one version did with a command."""

    outputs: dict[str, bytes] = field(default_factory=dict)
    """What it printed, how it exited and what it wrote, each by a name."""

    seconds: float = 0
    """Processor time."""

    memory: int = 0
    """The most it held, in bytes."""

    notes: list[str] = field(default_factory=list)
    """What to say of it even if nothing differs."""

    def list_failures(self) -> list[str]:
        """Each exit status other than 0, by its name."""
        return [
            f'{name}: {status.decode()}'
            for name, status in self.outputs.items()
            if name.endswith('exit status') and status != b'0'
        ]


@dataclass(frozen=True)
class Case:
    """Something to do with both versions."""

    command: str
    perform: Callable[[Version], Outcome]
    subject: str | None = None


# ------------------------------------------------------------------ Differences


def _compare(old: Outcome, new: Outcome, show: bool, added: set[str]) -> list[str]:
    """Each output that differs, with the places. The fields that only the new version
    prints go in ``added``."""
    lines = []
    for name in sorted(old.outputs.keys() | new.outputs.keys()):
        if name not in old.outputs or name not in new.outputs:
            places = ['only one version has it']
        else:
            places = find_differences(
                old.outputs[name],
                new.outputs[name],
                show or name in _PUBLIC_OUTPUTS,
                added if name == 'stdout' else None,
            )
        if places:
            more = len(places) - _MAX_PLACES
            lines.append(
                f'{name}: {'; '.join(places[:_MAX_PLACES])}'
                + (f'; and {more} more' if more > 0 else '')
            )
    return lines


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
        entry = parse(line.decode('utf-8', 'replace'))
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

    def stop(self) -> None:
        """End whatever is running."""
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
        is_new = stamp >= self.started.replace(microsecond=0)
        return re.sub(r'\d', '0', match[0]) if is_new else match[0]

    def normalize(self, output: bytes, home: Path | None = None) -> bytes:
        """An output without what has to differ: a version's own directory, and the
        digits of any time since this began. A time's format stays."""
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
        self, outcome: Outcome, command: Sequence[str], stdin: bytes = b''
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
            outcome.outputs['branch'] = run_git(store, 'symbolic-ref', 'HEAD').encode()
        return outcome

    def _add_appended(
        self, outcome: Outcome, store: Path, base: str, prefix: str = ''
    ) -> None:
        """Add the records a store got since a commit, by subject, and how its commits
        and its asks name them. Which commit a record went in is a matter of timing."""
        patch = run_git(store, 'diff', '--unified=0', base, 'HEAD')
        records: dict[str, list[str]] = {}
        subject = ''
        for line in patch.splitlines():
            if line.startswith('+++ b/'):
                subject = line.removeprefix('+++ b/').split('/')[0]
            elif line.startswith('+') and not line.startswith('+++'):
                records.setdefault(subject, []).append(line[1:])
            elif line.startswith('-') and not line.startswith('---'):
                records.setdefault(subject, []).append('a record was removed')
        for subject, lines in records.items():
            name = f'{prefix}records of {subject}'
            outcome.outputs[name] = self.normalize('\n'.join(lines).encode())
        for name, log in (
            ('commits', [f'{base}..HEAD']),
            ('asks', ['--glob=refs/needs/*', f'--since={self.started.isoformat()}']),
        ):
            titles = run_git(store, 'log', '--format=%s', *log).replace('\n', '; ')
            named = sorted(filter(None, titles.split('; ')))
            outcome.outputs[f'{prefix}{name}'] = '\n'.join(named).encode()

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
        head = run_git(store, 'rev-parse', 'HEAD').strip().encode()
        printed = f'{prefix}stdout'
        outcome.outputs[printed] = outcome.outputs[printed].replace(head, b'$HEAD')

    def _copy_own_store(self, version: Version) -> Path:
        store = self.make_home(version) / 'store'
        copy_files(self.inputs.store, store)
        return store

    def append(self, version: Version) -> Outcome:
        """Add two records at once."""
        outcome = Outcome()
        store = self._copy_own_store(version)
        base = run_git(store, 'rev-parse', 'HEAD').strip()
        subject = f'--subject={self.inputs.subjects[0].name}'
        lines = '\n'.join(map(json.dumps, _APPENDED)).encode()
        self._write(outcome, version, store, 'append', subject, stdin=lines)
        self._add_appended(outcome, store, base)
        return outcome

    def scan(self, name: str, version: Version) -> Outcome:
        """Record every subject's mark, by the command's current name or its earlier
        one."""
        outcome = Outcome()
        store = self._copy_own_store(version)
        for subject in self.inputs.subjects:
            base = run_git(store, 'rev-parse', 'HEAD').strip()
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
            self._add_appended(outcome, store, base, prefix)
        return outcome

    def _list_marks(self, version: Version, store: Path) -> list[dict[str, Json]]:
        """The marks in a store, as a version reads them. What that takes isn't counted."""
        command = [*version.command, 'contamination', 'list', '--json']
        _, stdout, _ = self._capture(Outcome(), [*command, f'--store={store}'])
        marks = parse(stdout.decode('utf-8', 'replace'))
        return [
            mark
            for mark in (marks if isinstance(marks, list) else [])
            if isinstance(mark, dict)
        ]

    def decide(self, name: str, version: Version) -> Outcome:
        """Clear or hold every mark that stands, as a person, and say what each version
        then makes of the store: both read what either wrote."""
        outcome = Outcome()
        store = self._copy_own_store(version)
        decided = 0
        for mark in self._list_marks(version, store):
            if mark['state'] != 'cleared':
                decided += 1
                self._write(
                    outcome,
                    version,
                    store,
                    *('contamination', name, f'--by={_PERSON}'),
                    *(
                        f'--{key}={mark[key]}'
                        for key in ('subject', 'session', 'since')
                    ),
                    prefix=f'mark {decided}: ',
                )
        for reader in self.versions:
            marks = [
                {key: mark.get(key) for key in _DECIDED}
                for mark in self._list_marks(reader, store)
            ]
            outcome.outputs[f'the marks as {reader.name} reads them'] = json.dumps(
                marks
            ).encode()
        outcome.notes.append(f'{decided} marks')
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
            now_seen = (set(times), len(list_files(answers)))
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
        copy_files(self.inputs.store, store)
        copy_files(self.inputs.states, states)
        logged = self._rewind(states)
        base = run_git(store, 'rev-parse', 'HEAD').strip()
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
        self._add_appended(outcome, store, base)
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


def _add_notes(outcome: Outcome) -> None:
    """Say how much ``drive`` did."""
    errors = sum(name.endswith(': driver-error') for name in outcome.outputs)
    windows = sum('/prompt ' in name for name in outcome.outputs)
    outcome.notes.append(f'{windows} windows answered')
    if errors:
        outcome.notes.append(f'{errors} subjects ended with a driver-error')


# ------------------------------------------------------------------------ Cases


def _list_store_cases(bench: Bench) -> Iterator[Case]:
    store = f'--store={bench.inputs.store}'
    states = f'--states={bench.inputs.states}'
    middle = run_git(bench.inputs.store, 'rev-list', '--max-count=200', 'HEAD').split()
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
        yield Case(' '.join(named), functools.partial(_read, bench, args, b''))


def _list_subject_cases(bench: Bench, subject: Subject) -> Iterator[Case]:
    current = subject.transcripts[-1]
    middle = find_message(current, 0.5)
    late, later = find_message(current, 0.1), find_message(current, 0.05)
    saved = bench.inputs.states / subject.name / 'cursor'
    mark = (f'--store={bench.inputs.store}', f'--subject={subject.name}')
    limit = f'--max-chars={_MAX_CHARS}'
    turns: list[tuple[str, tuple[str, ...]]] = [('turns', (limit,))]
    if saved.exists():
        cursor = saved.read_text(encoding='utf-8').strip()
        turns.append(('turns --after the cursor', (f'--after={cursor}', *mark)))
    if middle is not None:
        turns.append(('turns --after the middle', (f'--after={middle.uuid}', limit)))
    if late is not None and later is not None:
        turns.append(
            ('turns --from --until', (f'--from={late.time}', f'--until={later.time}'))
        )
    for name, args in (
        ('transcript', ()),
        ('transcript --all', ('--all',)),
        ('stops', ()),
        *turns,
    ):
        command = ('claude-code', name.split()[0], *args, *bench.inputs.where)
        yield Case(
            f'claude-code {name}',
            functools.partial(_read, bench, (*command, subject.session), b''),
            subject.name,
        )
    end = current.read_bytes()[-_BLANKED_BYTES:]
    yield Case('blank', functools.partial(_read, bench, ('blank',), end), subject.name)


def _read(bench: Bench, args: Sequence[str], stdin: bytes, version: Version) -> Outcome:
    return bench.read(*args, version=version, stdin=stdin)


def list_cases(bench: Bench) -> Iterator[Case]:
    """Everything to compare, one command at a time."""
    yield from _list_store_cases(bench)
    for subject in bench.inputs.subjects:
        yield from _list_subject_cases(bench, subject)
    yield Case('init', bench.init)
    yield Case('append', bench.append)
    for name in ('contamination', 'flag'):
        yield Case(f'{name} scan', functools.partial(bench.scan, name))
    for name in ('clear', 'hold'):
        yield Case(f'contamination {name}', functools.partial(bench.decide, name))
    yield Case('claude-code drive', bench.drive)


# ----------------------------------------------------------------------- Report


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
        tries: Sequence[Sequence[str]],
        added: Collection[str],
    ) -> None:
        """Print what one or two tries of a case found to differ, and the fields that
        are new."""
        totals = self.costs.setdefault(case.command, (Outcome(), Outcome()))
        for total, outcome in zip(totals, (old, new)):
            total.seconds += outcome.seconds
            total.memory = max(total.memory, outcome.memory)
        failures = [] if tries[-1] else old.list_failures()
        verdict = 'DIFFERS' if tries[-1] else 'same   '
        self.counts[verdict] += 1
        self.counts['failed'] += bool(failures)
        self.counts['second'] += len(tries) > 1 and not tries[-1]
        where = f' ({case.subject})' if case.subject else ''
        size = sum(map(len, old.outputs.values()))
        notes = [f'{size:,} bytes', *old.notes]
        if added:
            notes.append(f'with new fields: {' '.join(sorted(added))}')
        if len(tries) > 1 and not tries[-1]:
            notes.append('same on the second try')
        print(f'{verdict} {case.command}{where}: {', '.join(notes)}')
        for line in [*(tries[-1] or tries[0]), *failures]:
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


@contextlib.contextmanager
def _stopping(bench: Bench) -> Iterator[None]:
    """End whatever is running on the way out, such as after an interrupt."""
    try:
        yield
    finally:
        bench.stop()


def compare(bench: Bench, only: re.Pattern[str], show: bool) -> bool:
    """Run every case that ``only`` matches with both versions. Returns whether
    everything matched.

    What differs is tried again, since a time limit such as ``status``'s can pass between
    the two.
    """
    report = Report()
    before = list_files(bench.inputs.store, bench.inputs.states)
    with ThreadPoolExecutor(len(bench.versions)) as pool, _stopping(bench):
        for case in list_cases(bench):
            if only.search(case.command):
                tries: list[list[str]] = []
                added: set[str] = set()
                while len(tries) < 2 and (not tries or tries[-1]):
                    old, new = pool.map(case.perform, bench.versions)
                    tries.append(_compare(old, new, show, added))
                report.add(case, old, new, tries, added)
    changed = before ^ list_files(bench.inputs.store, bench.inputs.states)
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
        inputs = copy_inputs(args, root / 'inputs')
        matched = compare(
            Bench(inputs, root, args.timeout, versions, args.botwatch),
            args.only,
            args.show,
        )
    return 0 if matched else 1


if __name__ == '__main__':
    # So that the copies are removed, which hold the transcripts.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(128 + signal.SIGTERM))
    raise SystemExit(main(sys.argv[1:]))
