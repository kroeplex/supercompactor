import asyncio
import contextlib
import dataclasses
import fcntl
import json
import os
import pytest
import pytest_mock
import socket
import subprocess
from collections.abc import Iterator
from dataclasses import dataclass
from datetime import UTC
from datetime import datetime
from datetime import timedelta
from pathlib import Path
from supercompactor import GitStore
from supercompactor import _flagging
from supercompactor import _record
from supercompactor import _status
from supercompactor import claude_code
from tests._claude_code import metered_reply
from tests._claude_code import prompt
from tests._claude_code import reply
from tests._claude_code import tool_result
from tests._claude_code import write_session
from tests._claude_code import write_transcript
from tests._records import make_record

_NOW = datetime(2026, 12, 1, 13, tzinfo=UTC)

_STALE = timedelta(minutes=15)

_ROLL_AT = 200_000

_CONTEXT = 212_345
"""The fixture summarizer's context, past ``_ROLL_AT``."""

_A2_ENDED = datetime(2026, 12, 1, 12, 40, tzinfo=UTC)
"""When the fixture session's last turn, ``a2``, ended."""

_ERROR = '2026-12-01T12:50:00Z the call exited 1'
"""A driven subject's last failure."""


def _turn(uuid: str, timestamp: str) -> list[dict[str, object]]:
    return [
        {**prompt(f'p{uuid}', 'Go'), 'timestamp': timestamp},
        {**reply(uuid, {'type': 'text', 'text': 'Done.'}), 'timestamp': timestamp},
    ]


def _write_state(
    states: Path, subject: str, *, watching: bool = True, **files: str
) -> Path:
    """A state directory, with a botwatch run on this machine holding its lock
    if ``watching``."""
    state_dir = states / subject
    state_dir.mkdir(parents=True)
    if watching:
        holder = f'{socket.gethostname()} {os.getpid()}\n'
        (state_dir / 'state.yaml.lock').write_text(holder)
    for name, value in files.items():
        (state_dir / name).write_text(f'{value}\n')
    return state_dir


@contextlib.contextmanager
def _hold_driver_lock(state_dir: Path) -> Iterator[None]:
    """Hold the lock a driver holds on ``state_dir``."""
    with open(state_dir / 'driver', 'w', encoding='utf-8') as file:
        fcntl.flock(file, fcntl.LOCK_EX)
        yield


def _write_subject(
    options: _status.Options, session_id: str, *transcripts: list[dict[str, object]]
) -> None:
    """A session whose transcripts, oldest first, hold ``transcripts``."""
    assert options.sessions_dir is not None and options.projects_dir is not None
    ids = [f'{session_id}-{i}' for i in range(len(transcripts))]
    write_session(
        options.sessions_dir,
        'account',
        sessionId=session_id,
        cliSessionId=ids[-1],
        priorCliSessionIds=ids[:-1],
    )
    for transcript_id, entries in zip(ids, transcripts):
        write_transcript(options.projects_dir, transcript_id, entries)


@pytest.fixture(name='options')
def fixture_options(tmp_path: Path) -> _status.Options:
    options = _status.Options(
        stale=_STALE,
        roll_at=_ROLL_AT,
        now=_NOW,
        sessions_dir=tmp_path / 'sessions',
        projects_dir=tmp_path / 'projects',
    )
    _write_subject(
        options,
        'local_1',
        [*_turn('a1', '2026-12-01T12:00:00Z'), *_turn('a2', '2026-12-01T12:40:00Z')],
    )
    _write_subject(options, 'local_9', [metered_reply('s1', 2, 343, 212_000)])
    return options


@pytest.fixture(name='dead_pid')
def fixture_dead_pid() -> int:
    with subprocess.Popen(['true']) as child:
        child.wait()
    return child.pid


@pytest.mark.parametrize(
    ('holder', 'watching'),
    [
        pytest.param('{host} {pid}\n', True, id='running'),
        pytest.param(None, False, id='no-sidecar'),
        pytest.param('', False, id='released'),
        pytest.param('{host} {dead}\n', False, id='dead'),
        pytest.param('elsewhere {pid}\n', False, id='another-host'),
        pytest.param('{host} x\n', False, id='not-a-pid'),
    ],
)
def test_is_watching(
    tmp_path: Path,
    dead_pid: int,
    holder: str | None,
    watching: bool,
) -> None:
    if holder is not None:
        text = holder.format(host=socket.gethostname(), pid=os.getpid(), dead=dead_pid)
        (tmp_path / 'state.yaml.lock').write_text(text)
    assert _status.is_watching(tmp_path) is watching


def test_is_watching__another_user_s_run(
    tmp_path: Path,
    mocker: pytest_mock.MockerFixture,
) -> None:
    (tmp_path / 'state.yaml.lock').write_text(f'{socket.gethostname()} 4242\n')
    kill = mocker.patch.object(os, 'kill', side_effect=PermissionError)
    assert _status.is_watching(tmp_path)
    kill.assert_called_once_with(4242, 0)


def _times(
    oldest_unread: timedelta | None,
    *,
    found: bool = True,
    last_turn_end: timedelta | None = timedelta(hours=1),
) -> claude_code.Times:
    """Times whose turn ends were ``oldest_unread`` and ``last_turn_end`` ago."""
    return claude_code.Times(
        last_turn_end=_NOW - last_turn_end if last_turn_end is not None else None,
        found=found,
        message=None,
        oldest_unread=_NOW - oldest_unread if oldest_unread is not None else None,
    )


@pytest.mark.parametrize(
    ('watching', 'times', 'state'),
    [
        pytest.param(False, _times(timedelta(hours=1)), 'stopped', id='stopped-behind'),
        pytest.param(False, None, 'stopped', id='stopped-unknown'),
        pytest.param(True, _times(timedelta(hours=1)), 'behind', id='behind'),
        pytest.param(True, _times(_STALE + timedelta(seconds=1)), 'behind', id='stale'),
        pytest.param(True, _times(_STALE), 'ok', id='just-not-stale'),
        pytest.param(True, None, 'unknown', id='unknown'),
        pytest.param(None, None, 'unknown', id='no-state'),
        pytest.param(True, _times(None), 'ok', id='all-read'),
        pytest.param(True, _times(None, last_turn_end=None), 'ok', id='no-turn-end'),
        pytest.param(True, _times(None, found=False), 'behind', id='lost-cursor'),
        pytest.param(
            True,
            _times(None, found=False, last_turn_end=timedelta(minutes=5)),
            'ok',
            id='lost-cursor-recent',
        ),
    ],
)
def test_judge(
    watching: bool | None,
    times: claude_code.Times | None,
    state: str,
) -> None:
    options = _status.Options(stale=_STALE, roll_at=_ROLL_AT, now=_NOW)
    assert _status.judge(watching, times, options) == state


@pytest.mark.parametrize(
    ('watching', 'state'),
    [
        pytest.param(True, 'failing', id='failing'),
        pytest.param(False, 'stopped', id='stopped'),
    ],
)
def test_judge__failing(watching: bool, state: str) -> None:
    options = _status.Options(stale=_STALE, roll_at=_ROLL_AT, now=_NOW)
    times = _times(timedelta(hours=1))
    assert _status.judge(watching, times, options, failing=True) == state


@pytest.mark.parametrize(
    ('cursor', 'watching', 'state'),
    [
        pytest.param('a2', True, 'ok', id='caught-up'),
        pytest.param('a1', True, 'behind', id='behind'),
        pytest.param('a2', False, 'stopped', id='stopped'),
        pytest.param('a1', False, 'stopped', id='stopped-behind'),
    ],
)
async def test_check_subject(
    tmp_path: Path,
    options: _status.Options,
    cursor: str,
    watching: bool,
    state: str,
) -> None:
    store = await GitStore.init(tmp_path / 'store')
    await store.append([make_record()])
    state_dir = _write_state(
        tmp_path / 'states',
        'alpha',
        watching=watching,
        session='local_1',
        summarizer='local_9',
        cursor=cursor,
    )
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert status.state == state
    assert status.watching is watching
    assert (status.session, status.summarizer) == ('local_1', 'local_9')
    assert status.last_turn_end == _A2_ENDED
    assert status.oldest_unread == (_A2_ENDED if cursor == 'a1' else None)
    assert status.last_record == datetime(2026, 12, 1, 12, tzinfo=UTC)
    assert (status.context, status.roll) == (_CONTEXT, True)
    assert status.note is None
    assert (status.open_step, status.waits_on) == (None, ())


async def test_check_subject__flag(tmp_path: Path, options: _status.Options) -> None:
    store = await GitStore.init(tmp_path / 'store')
    refusals = [
        _record.Evidence(
            message=f'r{n}', time=f'2026-12-01T12:0{n}:00Z', transcript='b'
        )
        for n in (1, 2)
    ]
    await store.append(
        [_flagging.make_record('alpha', 'local_1', 'looks_clean', refusals, 'team')]
    )
    state_dir = _write_state(tmp_path / 'states', 'alpha', session='local_1')
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    (flag,) = status.flags
    assert (flag.state, flag.first, flag.last, flag.count) == (
        'looks_clean',
        '2026-12-01T12:01:00Z',
        '2026-12-01T12:02:00Z',
        2,
    )
    assert (
        '\nalpha: flagged (looks_clean): session local_1, 2 stopped, the first at'
        ' 2026-12-01T12:01:00Z\n' in _status.render_text([status])
    )
    (shown,) = _status.to_json([status])
    flags = shown['flags']
    assert isinstance(flags, list)
    assert [{**flag, 'since': None, 'history': None} for flag in flags] == [
        {
            'state': 'looks_clean',
            'session': 'local_1',
            'first': '2026-12-01T12:01:00Z',
            'last': '2026-12-01T12:02:00Z',
            'count': 2,
            'since': None,
            'held': False,
            'transcripts': ['b', 'local_1-0'],
            'holds': [],
            'history': None,
            'unreadable': False,
        }
    ]
    assert [(entry['state'], entry['by']) for entry in flags[0]['history']] == [
        ('looks_clean', None)
    ]


async def test_check_subject__a_broken_session_record(
    tmp_path: Path, options: _status.Options
) -> None:
    store = await GitStore.init(tmp_path / 'store')
    stop = _record.Evidence(message='r1', time='2026-12-01T12:01:00Z', transcript='b')
    await store.append(
        [_flagging.make_record('alpha', 'local_1', 'contaminated', [stop], 'team')]
    )
    assert options.sessions_dir is not None
    record = write_session(options.sessions_dir, 'other', sessionId='local_1')
    record.write_text('{')
    state_dir = _write_state(tmp_path / 'states', 'alpha', session='local_1')
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert status.note == f'{record} isn\'t a session record'
    (flag,) = status.flags
    assert flag.transcripts == ('b', 'local_1-0')


async def _append_raw(store: GitStore, line: str) -> None:
    """Commit ``line`` to ``alpha``'s log, as another program would."""
    await store.append([make_record()])
    with open(store.path / 'alpha' / 'log.jsonl', 'a', encoding='utf-8') as file:
        file.write(f'{line}\n')
    subprocess.run(
        ['git', '-C', store.path, 'commit', '-qam', 'Change the log'], check=True
    )


async def test_check_subject__an_unreadable_flag_is_held(
    tmp_path: Path, options: _status.Options, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv(_flagging.ENFORCE_VARIABLE, '2026-12-01T12:00:00Z')
    flag = _flagging.make_record('alpha', 'local_1', 'contaminated', (), 'team')
    store = await GitStore.init(tmp_path / 'store')
    await _append_raw(
        store, json.dumps({**json.loads(flag.to_json()), 'state': 'quarantined'})
    )
    state_dir = _write_state(tmp_path / 'states', 'alpha', session='local_1')
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert [(flag.session, flag.held) for flag in status.flags] == [('local_1', True)]
    assert status.note is not None
    assert 'a flag on local_1 can\'t be read' in status.note
    assert status.last_record is not None


@pytest.mark.parametrize('has_store', [True, False])
async def test_check_subject__unreadable_records_hold_the_session(
    tmp_path: Path, options: _status.Options, has_store: bool
) -> None:
    store = GitStore(tmp_path / 'store')
    if has_store:
        await GitStore.init(store.path)
        await _append_raw(store, '{"not json')
    state_dir = _write_state(tmp_path / 'states', 'alpha', session='local_1')
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert status.note is not None and 'records can\'t be read: ' in status.note
    (shown,) = _status.to_json([status])
    assert shown['flags'] == [
        {
            'state': 'flagged',
            'session': 'local_1',
            'first': None,
            'last': None,
            'count': 0,
            'since': '1970-01-01T00:00:00Z',
            'held': True,
            'transcripts': ['local_1-0'],
            'holds': [{'start': '1970-01-01T00:00:00Z', 'end': None}],
            'history': [],
            'unreadable': True,
        }
    ]


def _mark(session: str, **changes: object) -> str:
    """A mark on ``session`` as a line of a log, with ``changes``."""
    stop = _record.Evidence(
        message='r1', time='2026-12-01T12:01:00Z', transcript=f'{session}-old'
    )
    mark = _flagging.make_record('alpha', session, 'contaminated', (stop,), 'team')
    return json.dumps({**json.loads(mark.to_json()), **changes})


@pytest.mark.parametrize(
    'fault',
    [
        pytest.param('{"not json', id='not-json'),
        pytest.param(
            _mark('local_9').replace('local_9"', '"'), id='mark-without-a-session'
        ),
    ],
)
async def test_check_subject__unreadable_records_hold_every_session(
    tmp_path: Path, options: _status.Options, fault: str
) -> None:
    store = await GitStore.init(tmp_path / 'store')
    source = _record.Source(transcript='t3', session='local_3')
    await store.append([make_record(source=source)])
    cleared = _mark('local_4', state='cleared', by='karl')
    await _append_raw(store, '\n'.join([_mark('local_2'), cleared, fault]))
    state_dir = _write_state(tmp_path / 'states', 'alpha', session='local_1')
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert {flag.session: flag.transcripts for flag in status.flags} == {
        'local_1': ('local_1-0',),
        'local_2': ('local_2-old',),
        'local_3': ('t3',),
        'local_4': ('local_4-old',),
    }
    assert {flag.state for flag in status.flags} == {'contaminated'}
    start = _flagging.UNKNOWN_TIME
    for flag in status.flags:
        assert flag.held and flag.unreadable
        assert flag.holds == (_flagging.Hold(start, None),)
    (count,) = [flag.count for flag in status.flags if flag.session == 'local_2']
    assert count == 1


@pytest.mark.parametrize('session', ['local_1', 'not/an ID'])
async def test_check_subject__a_line_cut_within_a_character(
    tmp_path: Path, options: _status.Options, session: str
) -> None:
    store = await GitStore.init(tmp_path / 'store')
    await store.append([make_record()])
    with open(store.path / 'alpha' / 'log.jsonl', 'ab') as file:
        file.write('{"text": "é'.encode()[:-1] + b'\n')
    subprocess.run(['git', '-C', store.path, 'commit', '-qam', 'Cut'], check=True)
    state_dir = _write_state(tmp_path / 'states', 'alpha', session='local_1')
    (state_dir / 'session').write_text(f'{session}\n')
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert [(flag.session, flag.held) for flag in status.flags] == [(session, True)]
    assert status.note is not None
    assert 'line 2 of alpha/log.jsonl on main isn\'t JSON' in status.note


@pytest.mark.parametrize('lost', [True, False])
async def test_check_subject__a_log_git_cant_read(
    tmp_path: Path, options: _status.Options, lost: bool
) -> None:
    store = await GitStore.init(tmp_path / 'store')
    await store.append([make_record()])
    blob = subprocess.run(
        ['git', '-C', store.path, 'rev-parse', 'HEAD:alpha/log.jsonl'],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()
    path = store.path / '.git' / 'objects' / blob[:2] / blob[2:]
    path.unlink()
    if not lost:
        path.write_bytes(b'')
    state_dir = _write_state(tmp_path / 'states', 'alpha', session='local_1')
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert [(flag.session, flag.held) for flag in status.flags] == [('local_1', True)]


@pytest.mark.parametrize('empty', [True, False])
@pytest.mark.parametrize(
    'lost', ['{}', '{}^{{tree}}', '{}:alpha', '{}:alpha/log.jsonl']
)
async def test_check_subject__a_branch_git_cant_read(
    tmp_path: Path, options: _status.Options, lost: str, empty: bool
) -> None:
    """What the other branches say is still shown."""
    store = await GitStore.init(tmp_path / 'store')
    await store.append([make_record()])
    git = ['git', '-C', str(store.path)]
    subprocess.run([*git, 'checkout', '-q', '-b', 'other'], check=True)
    await _append_raw(store, _mark('local_2'))
    name = subprocess.run(
        [*git, 'rev-parse', lost.format('main')],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()
    path = store.path / '.git' / 'objects' / name[:2] / name[2:]
    path.unlink()
    if empty:
        path.write_bytes(b'')
    state_dir = _write_state(tmp_path / 'states', 'alpha', session='local_1')
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert {flag.session: flag.held for flag in status.flags} == {
        'local_1': True,
        'local_2': True,
    }


async def test_check_subject__a_broken_branch(
    tmp_path: Path, options: _status.Options
) -> None:
    """git leaves such a branch out with no more than a warning."""
    store = await GitStore.init(tmp_path / 'store')
    await store.append([make_record()])
    subprocess.run(
        ['git', '-C', str(store.path), 'checkout', '-q', '-b', 'other'], check=True
    )
    await _append_raw(store, _mark('local_2'))
    (store.path / '.git' / 'refs' / 'heads' / 'main').write_text('broken')
    state_dir = _write_state(tmp_path / 'states', 'alpha', session='local_1')
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert {flag.session: flag.held for flag in status.flags} == {
        'local_1': True,
        'local_2': True,
    }
    assert status.note is not None
    assert 'refs/heads/main' in status.note


async def test_check_subject__an_unreadable_flag_that_was_cleared(
    tmp_path: Path, options: _status.Options
) -> None:
    store = await GitStore.init(tmp_path / 'store')
    unreadable = _mark('local_1', state='quarantined', time='2026-12-01T12:02:00Z')
    cleared = _mark('local_1', state='cleared', time='2026-12-01T12:03:00Z')
    readable = _mark('local_1', time='2026-12-01T12:04:00Z')
    await _append_raw(store, '\n'.join([unreadable, cleared, readable]))
    state_dir = _write_state(tmp_path / 'states', 'alpha', session='local_1')
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert [flag.unreadable for flag in status.flags] == [False]
    assert 'can\'t be read' not in (status.note or '')


async def test_check_subject__open_step(
    tmp_path: Path, options: _status.Options
) -> None:
    plan = {
        'type': 'tool_use',
        'id': 't1',
        'name': 'mcp__ccd_turn__update_plan',
        'input': {'items': [{'content': 'Fix it', 'status': 'in_progress'}]},
    }
    calls = {'role': 'assistant', 'content': [plan], 'stop_reason': 'tool_use'}
    _write_subject(
        options,
        'local_2',
        [
            prompt('u1', 'Go'),
            reply('a1', message=calls),
            tool_result('r1', 't1', 'Plan shown (1 step).'),
            *_turn('a2', '2026-12-01T12:40:00Z'),
        ],
    )
    store = await GitStore.init(tmp_path / 'store')
    state_dir = _write_state(tmp_path / 'states', 'beta', session='local_2')
    status = await _status.check_subject(store, 'beta', state_dir, options)
    assert (status.open_step, status.waits_on) == ('Fix it', ())


@dataclass(frozen=True)
class _DrivenCase:
    config: bool
    """Whether the state directory has a ``driver.yaml``."""

    held: bool
    """Whether a driver holds its lock."""

    error: bool
    """Whether it has a ``driver-error``."""

    state: str
    driven: bool


@pytest.mark.parametrize(
    'case',
    [
        pytest.param(_DrivenCase(True, True, False, 'ok', True), id='ok'),
        pytest.param(_DrivenCase(True, True, True, 'failing', True), id='failing'),
        pytest.param(_DrivenCase(True, False, True, 'stopped', True), id='stopped'),
        pytest.param(_DrivenCase(False, True, False, 'ok', True), id='moving-back'),
        pytest.param(_DrivenCase(False, False, True, 'ok', False), id='moved-back'),
    ],
)
async def test_check_subject__driven(
    tmp_path: Path, options: _status.Options, case: _DrivenCase
) -> None:
    """A driven subject, with a botwatch watch whatever the driver's lock, and a
    summarizer file whose context isn't read."""
    files = {'session': 'local_1', 'summarizer': 'local_9', 'cursor': 'a2'}
    if case.config:
        files['driver.yaml'] = 'audience: {team: Work}'
    if case.error:
        files['driver-error'] = _ERROR
    store = await GitStore.init(tmp_path / 'store')
    state_dir = _write_state(tmp_path / 'states', 'alpha', watching=True, **files)
    (state_dir / 'driver').write_text('')
    with _hold_driver_lock(state_dir) if case.held else contextlib.nullcontext():
        status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert (status.state, status.driven) == (case.state, case.driven)
    assert status.watching is (case.held if case.driven else True)
    assert status.error == (_ERROR if case.driven and case.error else None)
    assert (status.context, status.roll) == (
        (None, False) if case.driven else (_CONTEXT, True)
    )


async def test_check_subject__driven_and_stopped(
    tmp_path: Path, options: _status.Options
) -> None:
    files = {'session': 'local_1', 'cursor': 'a2', 'driver-error': _ERROR}
    store = await GitStore.init(tmp_path / 'store')
    state_dir = _write_state(
        tmp_path / 'states',
        'alpha',
        watching=False,
        **files,
        **{'driver.yaml': 'audience: {team: Work}'},
        **{'driver-stopped': '2026-12-01T12:00:00Z the call failed'},
    )
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert (status.state, status.error) == (
        'stopped',
        f'stopped 2026-12-01T12:00:00Z the call failed; remove'
        f' {state_dir / 'driver-stopped'} to resume after its window',
    )


@pytest.mark.parametrize(
    ('context', 'roll'),
    [
        pytest.param(_ROLL_AT - 1, False, id='under'),
        pytest.param(_ROLL_AT, True, id='at'),
        pytest.param(None, False, id='no-summarizer'),
    ],
)
async def test_check_subject__roll(
    tmp_path: Path,
    options: _status.Options,
    context: int | None,
    roll: bool,
) -> None:
    """``context`` is the summarizer's, or None for no summarizer."""
    files = {'session': 'local_1', 'cursor': 'a2'}
    if context is not None:
        _write_subject(options, 'local_8', [metered_reply('s1', context)])
        files['summarizer'] = 'local_8'
    store = await GitStore.init(tmp_path / 'store')
    state_dir = _write_state(tmp_path / 'states', 'alpha', watching=True, **files)
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert (status.state, status.context, status.roll) == ('ok', context, roll)
    assert status.note is None


async def test_check_subject__a_summarizer_with_a_lost_transcript(
    tmp_path: Path, options: _status.Options
) -> None:
    """Its context needs only its current one."""
    assert options.projects_dir is not None
    _write_subject(options, 'local_9', [], [metered_reply('s1', _CONTEXT)])
    write_transcript(options.projects_dir, 'local_9-0', []).unlink()
    (options.projects_dir / 'elsewhere').symlink_to(tmp_path / 'unmounted')
    store = await GitStore.init(tmp_path / 'store')
    files = {'session': 'local_1', 'summarizer': 'local_9', 'cursor': 'a2'}
    state_dir = _write_state(tmp_path / 'states', 'alpha', watching=True, **files)
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert (status.context, status.roll) == (_CONTEXT, True)


async def test_check_subject__a_busy_subject_with_a_stuck_cursor_is_behind(
    tmp_path: Path,
    options: _status.Options,
) -> None:
    turns = [
        entry
        for minute in range(0, 180, 5)
        for entry in _turn(
            f't{minute}', f'2026-12-01T{10 + minute // 60}:{minute % 60:02}:00Z'
        )
    ]
    _write_subject(options, 'local_2', turns)
    store = await GitStore.init(tmp_path / 'store')
    state_dir = _write_state(
        tmp_path / 'states', 'alpha', session='local_2', cursor='t0'
    )
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert status.last_turn_end == datetime(2026, 12, 1, 12, 55, tzinfo=UTC)
    assert status.state == 'behind'


async def test_check_subject__an_older_current_transcript_read_to_its_end_is_ok(
    tmp_path: Path,
    options: _status.Options,
) -> None:
    _write_subject(
        options,
        'local_2',
        _turn('n1', '2026-12-01T12:40:00Z'),
        _turn('o1', '2026-11-24T12:00:00Z'),
    )
    store = await GitStore.init(tmp_path / 'store')
    state_dir = _write_state(
        tmp_path / 'states', 'alpha', session='local_2', cursor='o1'
    )
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert (status.state, status.oldest_unread) == ('ok', None)


@pytest.mark.parametrize(
    ('files', 'state', 'note'),
    [
        pytest.param({}, 'unknown', 'no session file', id='no-session'),
        pytest.param(
            {'session': 'local_7'},
            'unknown',
            'no session record',
            id='unknown-session',
        ),
        pytest.param(
            {'session': 'local_1', 'cursor': 'gone'},
            'behind',
            'cursor not found',
            id='lost-cursor',
        ),
        pytest.param({'session': 'local_1'}, 'behind', 'no cursor', id='no-cursor'),
        pytest.param(
            {'session': 'local_2', 'cursor': 'p1'},
            'ok',
            'no turn end yet',
            id='no-turn-end',
        ),
        pytest.param(
            {'session': 'local_1', 'cursor': 'a2', 'summarizer': 'local_7'},
            'ok',
            'context unknown: no session record',
            id='unknown-summarizer',
        ),
        pytest.param(
            {'session': 'local_1', 'cursor': 'a2', 'summarizer': 'local_2'},
            'ok',
            'context unknown: no request yet',
            id='no-request-yet',
        ),
    ],
)
async def test_check_subject__notes(
    tmp_path: Path,
    options: _status.Options,
    files: dict[str, str],
    state: str,
    note: str,
) -> None:
    _write_subject(options, 'local_2', [prompt('p1', 'Go')])
    store = await GitStore.init(tmp_path / 'store')
    state_dir = _write_state(tmp_path / 'states', 'alpha', watching=True, **files)
    status = await _status.check_subject(store, 'alpha', state_dir, options)
    assert status.note is not None and note in status.note
    assert status.state == state


@pytest.mark.parametrize(
    ('subjects', 'all_subjects', 'expected'),
    [
        pytest.param((), False, [('alpha', 'stopped')], id='with-a-state-directory'),
        pytest.param((), True, [('alpha', 'stopped'), ('beta', 'unknown')], id='all'),
        pytest.param(('beta',), False, [('beta', 'unknown')], id='named'),
    ],
)
async def test_check(
    tmp_path: Path,
    options: _status.Options,
    subjects: tuple[str, ...],
    all_subjects: bool,
    expected: list[tuple[str, str]],
) -> None:
    store = await GitStore.init(tmp_path / 'store')
    await store.append([make_record(subject='beta')])
    states = tmp_path / 'states'
    _write_state(states, 'alpha', watching=False, session='local_1', cursor='a2')
    statuses = await _status.check(
        store, states, options, subjects, all_subjects=all_subjects
    )
    assert [(status.subject, status.state) for status in statuses] == expected


async def test_check__reads_subjects_concurrently(
    tmp_path: Path,
    options: _status.Options,
    mocker: pytest_mock.MockerFixture,
) -> None:
    states = tmp_path / 'states'
    for subject in ('alpha', 'beta'):
        (states / subject).mkdir(parents=True)
    started: list[str] = []
    both_started = asyncio.Event()

    async def check_subject(
        _store: object, subject: str, *_: object
    ) -> _status.SubjectStatus:
        started.append(subject)
        if len(started) == 2:
            both_started.set()
        await asyncio.wait_for(both_started.wait(), 1)
        return _status.SubjectStatus(
            subject=subject,
            state='ok',
            watching=True,
            session=None,
            summarizer=None,
            last_turn_end=None,
            cursor_at=None,
            oldest_unread=None,
            last_record=None,
        )

    mocker.patch.object(_status, 'check_subject', check_subject)
    store = GitStore(tmp_path / 'store')
    statuses = await _status.check(store, states, options)
    assert [status.subject for status in statuses] == ['alpha', 'beta']


@pytest.fixture(name='statuses')
async def fixture_statuses(
    tmp_path: Path,
    options: _status.Options,
) -> list[_status.SubjectStatus]:
    store = await GitStore.init(tmp_path / 'store')
    await store.append([make_record(subject='beta')])
    states = tmp_path / 'states'
    _write_state(
        states,
        'alpha',
        watching=False,
        session='local_1',
        summarizer='local_9',
        cursor='a1',
    )
    gamma = _write_state(
        states,
        'gamma',
        watching=False,
        session='local_1',
        cursor='a2',
        **{'driver.yaml': 'audience: {team: Work}', 'driver-error': _ERROR},
    )
    with _hold_driver_lock(gamma):
        statuses = await _status.check(store, states, options, all_subjects=True)
    return statuses


def test_to_json(statuses: list[_status.SubjectStatus]) -> None:
    assert _status.to_json(statuses) == [
        {
            'subject': 'alpha',
            'state': 'stopped',
            'watching': False,
            'session': 'local_1',
            'summarizer': 'local_9',
            'last_turn_end': '2026-12-01T12:40:00Z',
            'cursor_at': '2026-12-01T12:00:00Z',
            'oldest_unread': '2026-12-01T12:40:00Z',
            'last_record': None,
            'context': _CONTEXT,
            'roll': True,
            'note': None,
            'driven': False,
            'error': None,
            'open_step': None,
            'waits_on': [],
            'flags': [],
        },
        {
            'subject': 'beta',
            'state': 'unknown',
            'watching': None,
            'session': None,
            'summarizer': None,
            'last_turn_end': None,
            'cursor_at': None,
            'oldest_unread': None,
            'last_record': '2026-12-01T12:00:00Z',
            'context': None,
            'roll': False,
            'note': 'no state directory',
            'driven': False,
            'error': None,
            'open_step': None,
            'waits_on': [],
            'flags': [],
        },
        {
            'subject': 'gamma',
            'state': 'failing',
            'watching': True,
            'session': 'local_1',
            'summarizer': None,
            'last_turn_end': '2026-12-01T12:40:00Z',
            'cursor_at': '2026-12-01T12:40:00Z',
            'oldest_unread': None,
            'last_record': None,
            'context': None,
            'roll': False,
            'note': None,
            'driven': True,
            'error': _ERROR,
            'open_step': None,
            'waits_on': [],
            'flags': [],
        },
    ]


def test_render_text(statuses: list[_status.SubjectStatus]) -> None:
    assert _status.render_text(statuses) == (
        'subject  state    driven  watching  last turn end  cursor at'
        '     oldest unread  last record   context\n'
        'alpha    stopped  no      no        12-01 12:40Z   12-01 12:00Z'
        '  12-01 12:40Z   -             212k roll\n'
        'beta     unknown  no      ?         -              -           '
        '  -              12-01 12:00Z  -\n'
        'gamma    failing  yes     yes       12-01 12:40Z   12-01 12:40Z'
        '  -              -             -\n'
        '\n'
        'beta: no state directory\n'
        f'gamma: {_ERROR}\n'
    )


def test_render_text__open_step(statuses: list[_status.SubjectStatus]) -> None:
    status = dataclasses.replace(
        statuses[0], open_step='Fix it', waits_on=('Bash: make test',)
    )
    assert _status.render_text([status]).endswith(
        'alpha: left in progress: Fix it (waiting on: Bash: make test)\n'
    )
