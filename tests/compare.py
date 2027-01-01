"""Compare two versions of ``supercompactor`` on real sessions, changing nothing:

    python -m tests.compare OLD NEW --store STORE --states STATES [--subject S]...

``OLD`` and ``NEW`` are the commands to run, each split as a shell would. Every
command that a consumer depends on runs with both, side by side, and what they print,
how they exit and what they write has to match.

**Nothing real changes.** Everything runs on a copy of the store, the state
directories and the sessions' transcripts, which also keeps a live session from growing
between the two. A command that writes gets a copy for each version. ``drive`` calls no
model: this file stands in for one, as ``python compare.py answer DIR``, and answers
each window with a record that holds a digest of its prompt. So the two stores match
only if all the prompts did.

**The report is safe to share.** It says which command, subject and place differ, such
as ``$[0].topics[2].state`` or ``line 14``, and quotes nothing unless asked to with
``--show``. JSON is compared by value, so its spacing and its keys' order don't count.

It exits 0 if everything matched, and 1 if anything didn't.
"""

import argparse
import contextlib
import functools
import hashlib
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Callable
from collections.abc import Iterator
from collections.abc import Mapping
from collections.abc import Sequence
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from dataclasses import field
from datetime import UTC
from datetime import datetime
from pathlib import Path
from typing import IO

_TIME = r'\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|\+00:00)'

_PLAIN_KEY = re.compile(r'[a-z_]{1,32}')
"""A JSON key that can only be a field's name, so that a report can show it."""

_PUBLIC_OUTPUTS = frozenset({'exit status', 'caught up in time'})
"""Outputs that hold nothing private, so a report can always quote them."""

_MAX_PLACES = 5
"""How many places a report names for each output that differs."""

_SHOWN_CHARS = 200
"""How much of a value ``--show`` shows."""

_MAX_CHARS = 100_000
"""The most a window holds, as ``drive`` reads one by default."""

_BLANKED_BYTES = 2_000_000
"""How much of a transcript's end ``blank`` is tried on."""

_DRIVEN_MESSAGES = 300
"""How many messages before its transcript's end ``drive`` starts each subject."""

_IDLE_SECONDS = 3.0
"""How long ``drive`` has to be idle before it counts as waiting."""

_IDLE_SHARE = 0.1
"""The most of a processor that an idle process uses, as to poll."""

_STOP_SECONDS = 30
"""How long ``drive`` can take to stop."""

_COPY_TRIES = 10

type Json = dict[str, Json] | list[Json] | str | int | float | bool | None


@dataclass(frozen=True)
class Version:
    name: str
    command: tuple[str, ...]


@dataclass(frozen=True)
class Subject:
    """A subject with a session, and the copies of its transcripts."""

    name: str
    session: str
    transcripts: tuple[Path, ...]
    """The current one last."""


@dataclass(frozen=True)
class Inputs:
    """The copies that both versions read."""

    store: Path
    states: Path
    sessions: Path
    projects: Path
    subjects: tuple[Subject, ...]

    @property
    def where(self) -> tuple[str, ...]:
        """The options that point a ``claude-code`` command at the copies."""
        return (
            f'--sessions-dir={self.sessions}',
            f'--projects-dir={self.projects}',
        )


@dataclass
class Outcome:
    """What one version did with a command."""

    outputs: dict[str, bytes] = field(default_factory=dict)
    """What it printed, how it exited and what it wrote, each by a name."""

    seconds: float = 0
    """Processor time."""

    memory: int = 0
    """The most it held, in bytes."""


@dataclass(frozen=True)
class Case:
    """Something to do with both versions."""

    command: str
    perform: Callable[[Version], Outcome]
    subject: str | None = None


# ------------------------------------------------------------------ Differences


def _show_key(key: str) -> str:
    return f'.{key}' if _PLAIN_KEY.fullmatch(key) else '.[a key]'


def _describe(old: object, new: object, show: bool) -> str:
    return f': {repr(old)[:_SHOWN_CHARS]} -> {repr(new)[:_SHOWN_CHARS]}' if show else ''


def _walk(old: Json, new: Json, place: str, show: bool) -> Iterator[str]:
    """Each place where two JSON values part."""
    if isinstance(old, dict) and isinstance(new, dict):
        for key in {**old, **new}:
            inner = f'{place}{_show_key(key)}'
            if key not in new:
                yield f'{inner} is missing{_describe(old[key], None, show)}'
            elif key not in old:
                yield f'{inner} is new{_describe(None, new[key], show)}'
            else:
                yield from _walk(old[key], new[key], inner, show)
    elif isinstance(old, list) and isinstance(new, list):
        if len(old) != len(new):
            yield f'{place} has {len(new)} items, not {len(old)}'
        for i, (old_item, new_item) in enumerate(zip(old, new)):
            yield from _walk(old_item, new_item, f'{place}[{i}]', show)
    elif old != new or isinstance(old, bool) != isinstance(new, bool):
        yield f'{place}{_describe(old, new, show)}'


def _parse(text: str) -> Json | ValueError:
    try:
        value: Json | ValueError = json.loads(text)
    except ValueError as error:
        value = error
    return value


def _compare_lines(old: str, new: str, show: bool) -> Iterator[str]:
    """Each line where two texts part, by its fields if both are JSON there."""
    old_lines, new_lines = old.splitlines(), new.splitlines()
    if len(old_lines) != len(new_lines):
        yield f'{len(new_lines)} lines, not {len(old_lines)}'
    for i, (old_line, new_line) in enumerate(zip(old_lines, new_lines), start=1):
        if old_line != new_line:
            old_value, new_value = _parse(old_line), _parse(new_line)
            if isinstance(old_value, dict) and isinstance(new_value, dict):
                yield from _walk(old_value, new_value, f'line {i}: $', show)
            else:
                yield f'line {i}{_describe(old_line, new_line, show)}'


def find_differences(old: bytes, new: bytes, show: bool = False) -> list[str]:
    """Where two outputs part, quoting neither unless ``show``."""
    places: list[str] = []
    if old != new:
        old_text, new_text = (text.decode('utf-8', 'replace') for text in (old, new))
        old_value, new_value = _parse(old_text), _parse(new_text)
        if isinstance(old_value, ValueError) or isinstance(new_value, ValueError):
            places = list(_compare_lines(old_text, new_text, show))
            if not places and not _is_json_lines(old_text):
                places = ['the line endings']
        else:
            places = list(_walk(old_value, new_value, '$', show))
    return places


def _is_json_lines(text: str) -> bool:
    return all(isinstance(_parse(line), dict) for line in text.splitlines())


def _compare(old: Outcome, new: Outcome, show: bool) -> list[str]:
    """Each output that differs, with the places."""
    lines = []
    for name in sorted(old.outputs.keys() | new.outputs.keys()):
        if name not in old.outputs or name not in new.outputs:
            places = ['only one version has it']
        else:
            places = find_differences(
                old.outputs[name], new.outputs[name], show or name in _PUBLIC_OUTPUTS
            )
        if places:
            more = len(places) - _MAX_PLACES
            lines.append(
                f'{name}: {'; '.join(places[:_MAX_PLACES])}'
                + (f'; and {more} more' if more > 0 else '')
            )
    return lines


# ----------------------------------------------------------------------- Copies


def _run_git(repo: Path, *args: str) -> str:
    return subprocess.run(
        ['git', '-C', str(repo), *args],
        capture_output=True,
        check=True,
        encoding='utf-8',
        env={**os.environ, 'GIT_OPTIONAL_LOCKS': '0'},
    ).stdout


def _copy(source: Path, target: Path) -> None:
    """Copy a file or directory with its times, sharing its blocks with the original
    where the file system can, so that gigabytes of transcripts cost nothing."""
    target.parent.mkdir(parents=True, exist_ok=True)
    command = (
        ['/bin/cp', '-cRp']
        if sys.platform == 'darwin'
        else ['cp', '-a', '--reflink=auto']
    )
    subprocess.run([*command, str(source), str(target)], check=True)


def _copy_store(source: Path, target: Path) -> None:
    """Copy a store that may be in use: again, if an append was under way."""
    for _ in range(_COPY_TRIES):
        refs = _run_git(source, 'for-each-ref')
        with contextlib.suppress(subprocess.CalledProcessError):
            _copy(source, target)
            if (
                _run_git(target, 'for-each-ref') == refs
                and not _run_git(target, 'status', '--porcelain')
                and not (target / '.git' / 'index.lock').exists()
            ):
                break
        shutil.rmtree(target, ignore_errors=True)
        time.sleep(0.5)
    else:
        raise SystemExit(f'compare: {source} kept changing while it was copied')


def _list_sessions_dirs() -> list[Path]:
    base = (
        Path.home() / 'Library' / 'Application Support'
        if sys.platform == 'darwin'
        else Path(os.environ.get('XDG_CONFIG_HOME', Path.home() / '.config'))
    )
    return sorted(base.glob('Claude*/claude-code-sessions'))


def _get_activity(record: dict[str, Json]) -> float:
    value = record.get('lastActivityAt')
    return value if isinstance(value, int | float) else 0


def _copy_records(
    session: str, sessions_dirs: Sequence[Path], target: Path
) -> list[str]:
    """Copy a session's record in each profile that has one, and return the IDs of its
    transcripts, the current one last."""
    newest: dict[str, Json] = {}
    for i, sessions_dir in enumerate(sessions_dirs):
        for path in sessions_dir.glob(f'*/*/{session}.json'):
            account, organization = path.parts[-3:-1]
            copy = target / f'{i}-{account}' / organization / path.name
            _copy(path, copy)
            record = json.loads(copy.read_bytes())
            if _get_activity(record) >= _get_activity(newest):
                newest = record
    prior = newest.get('priorCliSessionIds')
    names = [*(prior if isinstance(prior, list) else []), newest.get('cliSessionId')]
    return [name for name in names if isinstance(name, str)]


def _copy_transcripts(
    names: Sequence[str], projects: Path, target: Path
) -> tuple[Path, ...]:
    """Copy the transcripts with these IDs that still exist, with their subagents'."""
    copies = []
    for path in (path for name in names for path in projects.glob(f'*/{name}.jsonl')):
        copy = target / path.parent.name / path.name
        if not copy.exists():
            _copy(path, copy)
            subagents = path.with_suffix('') / 'subagents'
            if subagents.is_dir():
                _copy(subagents, copy.with_suffix('') / 'subagents')
        copies.append(copy)
    return tuple(copies)


def copy_inputs(args: argparse.Namespace, root: Path) -> Inputs:
    """Copy everything that the chosen subjects need.

    A subject whose session or transcript is gone stays in, since how that's reported
    counts too, but gets no case of its own.
    """
    _copy_store(args.store, root / 'store')
    (root / 'states').mkdir()
    for name in ('sessions', 'projects'):
        (root / name).mkdir()
    subjects = []
    for path in sorted(args.states.glob('*/session')):
        name = path.parent.name
        if not args.subject or name in args.subject:
            _copy(path.parent, root / 'states' / name)
            session = path.read_text(encoding='utf-8').strip()
            names = _copy_records(
                session,
                [args.sessions_dir] if args.sessions_dir else _list_sessions_dirs(),
                root / 'sessions',
            )
            transcripts = _copy_transcripts(names, args.projects_dir, root / 'projects')
            if transcripts:
                subjects.append(Subject(name, session, transcripts))
    if not subjects:
        raise SystemExit('compare: none of these subjects has a transcript')
    return Inputs(
        store=root / 'store',
        states=root / 'states',
        sessions=root / 'sessions',
        projects=root / 'projects',
        subjects=tuple(subjects),
    )


def list_files(*directories: Path) -> set[tuple[str, int, int]]:
    """Each file, with its size and time, to see whether any has changed."""
    return {
        (str(path), path.stat().st_size, path.stat().st_mtime_ns)
        for directory in directories
        for path in directory.rglob('*')
        if path.is_file()
    }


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
        entry = _parse(line.decode('utf-8', 'replace'))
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


def _read_processor_time(pid: int) -> float | None:
    """The processor time a process has used, in seconds, or None once it has ended."""
    output = subprocess.run(
        ['ps', '-o', 'stat=,cputime=', '-p', str(pid)],
        capture_output=True,
        check=False,
        encoding='utf-8',
    ).stdout.split()
    seconds = None
    if output and not output[0].startswith('Z'):
        seconds = 0.0
        for part in output[1].replace('-', ':').split(':'):
            seconds = seconds * 60 + float(part)
    return seconds


def _start(
    command: Sequence[str],
    stdin: IO[bytes] | int = subprocess.DEVNULL,
    stdout: IO[bytes] | int = subprocess.DEVNULL,
    stderr: IO[bytes] | int = subprocess.DEVNULL,
) -> subprocess.Popen[bytes]:
    """Start a process in a group of its own, for ``Bench`` to wait for with
    ``os.wait4``, which says what it used."""
    return subprocess.Popen(
        command,
        stdin=stdin,
        stdout=stdout,
        stderr=stderr,
        env=_make_environment(),
        start_new_session=True,
    )


@dataclass
class Bench:
    """Runs either version on the copies."""

    inputs: Inputs
    root: Path
    timeout: float
    botwatch: str | None = None
    started: datetime = field(default_factory=lambda: datetime.now(UTC))

    def make_home(self, version: Version) -> Path:
        """A directory of a version's own, for what it writes."""
        return Path(tempfile.mkdtemp(prefix=f'{version.name}-', dir=self.root))

    def _hide_now(self, match: re.Match[str]) -> str:
        is_new = datetime.fromisoformat(match[0]) >= self.started.replace(microsecond=0)
        return '$NOW' if is_new else match[0]

    def normalize(self, output: bytes, home: Path | None = None) -> bytes:
        """An output without what has to differ: a version's own directory, and times
        since this began."""
        if home is not None:
            output = output.replace(os.fsencode(home), b'$HOME')
        text = output.decode('utf-8', 'surrogateescape')
        return re.sub(_TIME, self._hide_now, text).encode('utf-8', 'surrogateescape')

    def _finish(
        self, outcome: Outcome, process: subprocess.Popen[bytes], timeout: float
    ) -> int:
        """Wait for a process, ending it after a time, and count what it used. Returns
        its exit status."""
        timer = threading.Timer(timeout, process.kill)
        timer.start()
        _, status, usage = os.wait4(process.pid, 0)
        timer.cancel()
        process.returncode = os.waitstatus_to_exitcode(status)
        outcome.seconds += usage.ru_utime + usage.ru_stime
        outcome.memory = max(outcome.memory, _to_bytes(usage.ru_maxrss))
        return process.returncode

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
        with (
            tempfile.TemporaryFile() as source,
            tempfile.TemporaryFile() as stdout,
            tempfile.TemporaryFile() as stderr,
        ):
            source.write(stdin)
            source.seek(0)
            process = _start([*version.command, *args], source, stdout, stderr)
            status = self._finish(outcome, process, self.timeout)
            outcome.outputs[f'{prefix}exit status'] = str(status).encode()
            for name, file in (('stdout', stdout), ('stderr', stderr)):
                file.seek(0)
                outcome.outputs[f'{prefix}{name}'] = self.normalize(file.read(), home)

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
            outcome.outputs['branch'] = _run_git(store, 'symbolic-ref', 'HEAD').encode()
        return outcome

    def _add_appended(
        self, outcome: Outcome, store: Path, base: str, prefix: str = ''
    ) -> None:
        """Add the records a store got since a commit, by subject, and how its commits
        and its asks name them. Which commit a record went in is a matter of timing."""
        patch = _run_git(store, 'diff', '--unified=0', base, 'HEAD')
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
            titles = _run_git(store, 'log', '--format=%s', *log).replace('\n', '; ')
            named = sorted(filter(None, titles.split('; ')))
            outcome.outputs[f'{prefix}{name}'] = '\n'.join(named).encode()

    def scan(self, version: Version) -> Outcome:
        """Record every subject's mark."""
        outcome = Outcome()
        home = self.make_home(version)
        store = home / 'store'
        _copy(self.inputs.store, store)
        for subject in self.inputs.subjects:
            base = _run_git(store, 'rev-parse', 'HEAD').strip()
            prefix = f'{subject.name}: '
            self.run(
                outcome,
                version,
                *('contamination', 'scan', f'--store={store}'),
                f'--subject={subject.name}',
                f'--session={subject.session}',
                *self.inputs.where,
                prefix=prefix,
                home=home,
            )
            head = _run_git(store, 'rev-parse', 'HEAD').strip().encode()
            name = f'{prefix}stdout'
            outcome.outputs[name] = outcome.outputs[name].replace(head, b'$HEAD')
            self._add_appended(outcome, store, base, prefix)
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

    def _wait_until_idle(self, process: subprocess.Popen[bytes]) -> bool:
        """Wait for a process to end, or to stop using the processor. Returns whether
        it did in time."""
        now = time.monotonic()
        deadline, idle_since, used = now + self.timeout, now, 0.0
        while now < deadline and now - idle_since < _IDLE_SECONDS:
            time.sleep(0.5)
            now, now_used = time.monotonic(), _read_processor_time(process.pid)
            if now_used is None:
                break
            if now_used - used > _IDLE_SHARE * 0.5:
                used, idle_since = now_used, now
        return now < deadline

    def drive(self, version: Version) -> Outcome:
        """Summarize every subject's latest messages, then stop."""
        outcome = Outcome()
        home = self.make_home(version)
        store, states, answers = home / 'store', home / 'states', home / 'answers'
        _copy(self.inputs.store, store)
        _copy(self.inputs.states, states)
        logged = self._rewind(states)
        base = _run_git(store, 'rev-parse', 'HEAD').strip()
        stand_in = [sys.executable, '-I', __file__, 'answer', str(answers)]
        process = _start(
            [
                *version.command,
                *('claude-code', 'drive', f'--store={store}', f'--states={states}'),
                f'--call={shlex.join(stand_in)} {{instructions}} {{schema}}',
                *([f'--botwatch={self.botwatch}'] if self.botwatch else []),
                *self.inputs.where,
            ]
        )
        finished = self._wait_until_idle(process)
        with contextlib.suppress(ProcessLookupError):
            process.send_signal(signal.SIGTERM)
        status = self._finish(outcome, process, _STOP_SECONDS)
        with contextlib.suppress(ProcessLookupError, PermissionError):
            os.killpg(process.pid, signal.SIGKILL)
        outcome.outputs['exit status'] = str(status).encode()
        outcome.outputs['caught up in time'] = str(finished).encode()
        for subject in self.inputs.subjects:
            self._add_state(outcome, states / subject.name, logged[subject.name], home)
        self._add_answers(outcome, answers, home)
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
            lines = [
                {**json.loads(line), 'seconds': 0}
                for line in usage.read_bytes().splitlines()[logged:]
            ]
            outcome.outputs[f'{state.name}: usage.jsonl'] = self.normalize(
                '\n'.join(map(json.dumps, lines)).encode()
            )


# ------------------------------------------------------------------------ Cases


def _list_store_cases(bench: Bench) -> Iterator[Case]:
    store = f'--store={bench.inputs.store}'
    states = f'--states={bench.inputs.states}'
    middle = _run_git(bench.inputs.store, 'rev-list', '--max-count=200', 'HEAD').split()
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
    yield Case('contamination scan', bench.scan)
    yield Case('claude-code drive', bench.drive)


# ----------------------------------------------------------------------- Report


@dataclass
class Report:
    """Prints each case as it ends, and the totals."""

    show: bool
    costs: dict[str, tuple[Outcome, Outcome]] = field(default_factory=dict)
    compared: int = 0
    differing: int = 0

    def add(self, case: Case, old: Outcome, new: Outcome, lines: Sequence[str]) -> None:
        self.compared += 1
        self.differing += bool(lines)
        totals = self.costs.setdefault(case.command, (Outcome(), Outcome()))
        for total, outcome in zip(totals, (old, new)):
            total.seconds += outcome.seconds
            total.memory = max(total.memory, outcome.memory)
        where = f' ({case.subject})' if case.subject else ''
        size = sum(map(len, old.outputs.values()))
        verdict = 'DIFFERS' if lines else 'same   '
        print(f'{verdict} {case.command}{where}: {size:,} bytes', flush=True)
        for line in lines:
            print(f'          {line}', flush=True)

    def print_totals(self) -> None:
        print(f'\n{'':34}{'processor time':>20}{'most memory':>20}')
        for command, (old, new) in self.costs.items():
            print(
                f'{command:34}'
                f'{old.seconds:>9.1f} -> {new.seconds:<5.1f}s'
                f'{old.memory / 1e6:>10.0f} -> {new.memory / 1e6:<4.0f}MB'
            )
        print(f'\n{self.compared - self.differing} of {self.compared} the same.')


def compare(
    bench: Bench, versions: Sequence[Version], only: re.Pattern[str], show: bool
) -> bool:
    """Run every case that ``only`` matches with both versions. Returns whether
    everything matched.

    What differs is tried again, since a time limit such as ``status``'s can pass between
    the two.
    """
    report = Report(show)
    before = list_files(bench.inputs.store, bench.inputs.states)
    with ThreadPoolExecutor(len(versions)) as pool:
        for case in list_cases(bench):
            if only.search(case.command):
                lines = ['']
                for _ in range(2):
                    if lines:
                        old, new = pool.map(case.perform, versions)
                        lines = _compare(old, new, show)
                report.add(case, old, new, lines)
    changed = before ^ list_files(bench.inputs.store, bench.inputs.states)
    if changed:
        print(f'DIFFERS a command that only reads changed {len(changed)} files')
    report.print_totals()
    return not report.differing and not changed


# ------------------------------------------------------------ Stand-in for a model


def answer(prompt: str) -> dict[str, Json]:
    """A reply to a window's prompt: a record on its last message that holds the
    prompt's digest, one in four of them an ask."""
    digest = hashlib.sha256(prompt.encode()).hexdigest()
    window = _parse(prompt.splitlines()[-1])
    times = re.findall(rf'^\[({_TIME})\] ', str(window), re.MULTILINE)
    audience = re.search(r'^- `([^`]+)`: ', prompt, re.MULTILINE)
    record: dict[str, Json] = {
        'type': 'needs_user' if digest[0] in '0123' else 'summary',
        'topic': f'topic_{digest[1]}',
        'title': f'Title {digest[:8]}',
        'text': digest,
        'audience': audience[1] if audience else '',
        'last': times[-1] if times else '',
    }
    if record['type'] == 'needs_user':
        record['action'] = f'Decide {digest[:8]}'
    return {'records': [record] if times else []}


def _answer_call(directory: Path, files: Sequence[str]) -> None:
    """Answer the prompt on stdin, and keep it with the files that came along, for the
    two versions' to be compared."""
    prompt = sys.stdin.read()
    lines = prompt.splitlines()
    subject = lines[2].strip('`') if len(lines) > 2 else ''
    calls = directory / (subject if re.fullmatch(r'[\w-]+', subject) else 'unknown')
    calls.mkdir(parents=True, exist_ok=True)
    (calls / f'prompt {len(list(calls.iterdir())) + 1}').write_text(prompt)
    for path in map(Path, files):
        shutil.copyfile(path, directory / path.name)
    print(json.dumps(answer(prompt)))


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
    with tempfile.TemporaryDirectory(
        prefix='compare-', dir=environment.get('TMPDIR')
    ) as name:
        root = Path(name).resolve()
        (root / 'inputs').mkdir()
        inputs = copy_inputs(args, root / 'inputs')
        matched = compare(
            Bench(inputs, root, args.timeout, args.botwatch),
            (Version('old', tuple(args.old)), Version('new', tuple(args.new))),
            args.only,
            args.show,
        )
    return 0 if matched else 1


if __name__ == '__main__':
    if sys.argv[1:2] == ['answer']:
        _answer_call(Path(sys.argv[2]), sys.argv[3:])
    else:
        raise SystemExit(main(sys.argv[1:]))
