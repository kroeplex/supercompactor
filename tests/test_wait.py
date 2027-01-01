import asyncio
import dataclasses
import pytest
import pytest_mock
import re
import sys
from pathlib import Path
from supercompactor import _wait
from supercompactor import claude_code
from tests._botwatch import FakeRun
from tests._botwatch import patch_botwatch
from tests._botwatch import wake
from tests._claude_code import prompt
from tests._claude_code import queued
from tests._claude_code import reply
from tests._claude_code import unreadable
from tests._claude_code import write_history
from tests._claude_code import write_session
from tests._claude_code import write_transcript

SKIP = re.compile(r'^heartbeat: .*$')

READ = [
    prompt('u1', 'Watch the deploy', origin={'kind': 'human'}),
    reply('a1', {'type': 'text', 'text': 'Watching it.'}),
]
"""What the summarizer has read, up to its cursor, ``a1``."""


def _call_tool(uuid: str, tool_use_id: str) -> dict[str, object]:
    """A reply that calls a tool, mid-turn."""
    call = {'type': 'tool_use', 'id': tool_use_id, 'name': 'Bash', 'input': {}}
    message = {'role': 'assistant', 'content': [call], 'stop_reason': 'tool_use'}
    return reply(uuid, message=message)


HEARTBEAT = [
    prompt('n1', 'The watch exited', origin={'kind': 'task-notification'}),
    _call_tool('a2', 't1'),
    prompt(
        'r1',
        [
            {'type': 'tool_result', 'tool_use_id': 't1', 'content': 'Started'},
            {'type': 'text', 'text': '<system-reminder>x</system-reminder>'},
        ],
    ),
    reply(
        'a3',
        {'type': 'text', 'text': '\nheartbeat: still waiting\n'},
        {'type': 'text', 'text': ' '},
    ),
]
"""A routine turn, ending at ``a3``."""


def _make_options(
    tmp_path: Path,
    entries: list[dict[str, object]],
    cursor: str | None = 'a1',
    skip: re.Pattern[str] | None = SKIP,
) -> _wait.Options:
    sessions_dir, projects_dir, _, _ = write_history(tmp_path, entries)
    state = tmp_path / 'state'
    state.mkdir()
    if cursor is not None:
        (state / 'cursor').write_text(f'{cursor}\n')
    return _wait.Options(
        session_id='local_1',
        state=state,
        skip=skip,
        ack=5,
        sessions_dir=sessions_dir,
        projects_dir=projects_dir,
    )


def _make_command(state: Path, ack: int) -> list[str]:
    return [
        'botwatch',
        'run',
        '--config',
        f'{state}/watch.yaml',
        '--state',
        f'{state}/state.yaml',
        '--ack',
        str(ack),
    ]


def _write_config(state: Path, *paths: Path) -> None:
    """A config with a file source on each of ``paths``, as the brief writes it."""
    sources = ''.join(f'  - {{type: file, path: {path}}}\n' for path in paths)
    (state / 'watch.yaml').write_text(f'quiet_timeout: 6h\nsources:\n{sources}')


def _get_transcript(options: _wait.Options, transcript_id: str) -> Path:
    assert options.projects_dir is not None
    return next(options.projects_dir.glob(f'*/{transcript_id}.jsonl'))


@pytest.mark.parametrize('watched', ['a', 'other'])
async def test_wait__ends_on_a_stale_config(
    mocker: pytest_mock.MockerFixture, tmp_path: Path, watched: str
) -> None:
    options = _make_options(tmp_path, [*READ])
    assert options.projects_dir is not None
    write_transcript(options.projects_dir, 'other', [])
    _write_config(options.state, _get_transcript(options, watched))
    botwatch = patch_botwatch(mocker)
    assert await _wait.wait(options) == _wait.Run(
        _wait.STALE_STATUS, b'', _get_transcript(options, 'b')
    )
    assert not botwatch.commands


async def test_wait__ends_on_a_stale_config_though_an_earlier_transcript_is_gone(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    """It could be in the directory that can't be read, which doesn't matter here."""
    options = _make_options(tmp_path, [*READ])
    assert options.projects_dir is not None
    _write_config(options.state, _get_transcript(options, 'a'))
    directory = options.projects_dir / 'elsewhere'
    directory.mkdir()
    patch_botwatch(mocker)
    with unreadable(directory):
        run = await _wait.wait(options)
    assert run == _wait.Run(_wait.STALE_STATUS, b'', _get_transcript(options, 'b'))


async def test_wait__resolves_the_watched_transcript(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    options = _make_options(tmp_path, [*READ])
    assert options.projects_dir is not None
    linked = tmp_path / 'linked'
    linked.symlink_to(options.projects_dir)
    options = dataclasses.replace(options, projects_dir=linked)
    _write_config(options.state, _get_transcript(options, 'a').resolve())
    patch_botwatch(mocker)
    assert (await _wait.wait(options)).status == _wait.STALE_STATUS


@pytest.mark.parametrize(
    'config',
    [
        pytest.param(['b'], id='current'),
        pytest.param(['a', 'b'], id='current-and-old'),
        pytest.param(['inbox'], id='no-transcript'),
        pytest.param(None, id='no-config'),
        pytest.param('sources: [', id='unreadable'),
    ],
)
async def test_wait__runs_on_a_config_that_isnt_stale(
    mocker: pytest_mock.MockerFixture,
    tmp_path: Path,
    config: list[str] | str | None,
) -> None:
    options = _make_options(tmp_path, [*READ])
    if isinstance(config, str):
        (options.state / 'watch.yaml').write_text(config)
    elif config is not None:
        paths = (
            (
                tmp_path / f'{name}.jsonl'
                if name == 'inbox'
                else _get_transcript(options, name)
            )
            for name in config
        )
        _write_config(options.state, *paths)
    botwatch = patch_botwatch(mocker, FakeRun())
    assert await _wait.wait(options) == _wait.Run(status=0, output=b'')
    assert len(botwatch.commands) == 1


async def test_wait__ends_a_run_once_the_subject_moves_transcript(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    options = dataclasses.replace(_make_options(tmp_path, [*READ]), poll_seconds=0)
    assert options.sessions_dir is not None and options.projects_dir is not None
    _write_config(options.state, _get_transcript(options, 'b'))
    botwatch = patch_botwatch(mocker, FakeRun(hangs=True))
    task = asyncio.create_task(_wait.wait(options))
    while not botwatch.processes:
        await asyncio.sleep(0)
    write_transcript(options.projects_dir, 'c', [])
    write_session(
        options.sessions_dir,
        'account',
        sessionId='local_1',
        cliSessionId='c',
        priorCliSessionIds=['a', 'b'],
    )
    assert await task == _wait.Run(
        _wait.STALE_STATUS, b'', _get_transcript(options, 'c')
    )
    (process,) = botwatch.processes
    assert (process.killed, process.reaped) == (True, True)


async def test_wait__ends_a_run_once_the_session_file_names_another_session(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    options = _make_options(tmp_path, [*READ])
    session_file = options.state / 'session'
    session_file.write_text('local_1\n')
    options = dataclasses.replace(options, session_file=session_file, poll_seconds=0)
    assert options.sessions_dir is not None and options.projects_dir is not None
    _write_config(options.state, _get_transcript(options, 'b'))
    botwatch = patch_botwatch(mocker, FakeRun(hangs=True))
    task = asyncio.create_task(_wait.wait(options))
    while not botwatch.processes:
        await asyncio.sleep(0)
    write_transcript(options.projects_dir, 'c', [])
    write_session(
        options.sessions_dir, 'account', sessionId='local_2', cliSessionId='c'
    )
    session_file.write_text('local_2\n')
    assert await task == _wait.Run(
        _wait.STALE_STATUS, b'', _get_transcript(options, 'c')
    )


@pytest.mark.parametrize('content', [None, '', '\n'])
async def test_wait__falls_back_to_the_session_id_without_a_session_file_value(
    mocker: pytest_mock.MockerFixture, tmp_path: Path, content: str | None
) -> None:
    options = _make_options(tmp_path, [*READ])
    session_file = options.state / 'session'
    if content is not None:
        session_file.write_text(content)
    options = dataclasses.replace(options, session_file=session_file)
    _write_config(options.state, _get_transcript(options, 'b'))
    botwatch = patch_botwatch(mocker, FakeRun())
    assert await _wait.wait(options) == _wait.Run(status=0, output=b'')
    assert len(botwatch.commands) == 1


@pytest.mark.parametrize('breaks', ['before', 'during'])
async def test_wait__fails_on_a_broken_session_record(
    mocker: pytest_mock.MockerFixture, tmp_path: Path, breaks: str
) -> None:
    """Even beside another, as it could name the transcript to watch."""
    options = dataclasses.replace(_make_options(tmp_path, [*READ]), poll_seconds=0)
    assert options.sessions_dir is not None
    _write_config(options.state, _get_transcript(options, 'b'))
    botwatch = patch_botwatch(mocker, FakeRun(hangs=True))
    record = write_session(options.sessions_dir, 'other', sessionId='local_1')
    if breaks == 'before':
        record.write_text('{')
    task = asyncio.create_task(_wait.wait(options))
    while breaks == 'during' and not botwatch.processes:
        await asyncio.sleep(0)
    record.write_text('{')
    with pytest.raises(OSError, match='isn\'t a session record'):
        await task
    assert all(process.killed for process in botwatch.processes)


async def test_wait__raises_what_the_check_raises(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    options = dataclasses.replace(_make_options(tmp_path, [*READ]), poll_seconds=0)
    _write_config(options.state, _get_transcript(options, 'b'))
    botwatch = patch_botwatch(mocker, FakeRun(hangs=True))
    mocker.patch.object(
        claude_code,
        'find_projects_dir',
        side_effect=[tmp_path / 'projects', RuntimeError('broken')],
    )
    options = dataclasses.replace(options, projects_dir=None)
    with pytest.raises(RuntimeError, match='broken'):
        await _wait.wait(options)
    (process,) = botwatch.processes
    assert (process.killed, process.reaped) == (True, True)


async def test_wait__skips_a_routine_stretch(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    options = _make_options(tmp_path, [*READ, *HEARTBEAT])
    botwatch = patch_botwatch(mocker, wake(6, 7), FakeRun())
    assert await _wait.wait(options) == _wait.Run(status=0, output=b'')
    assert (options.state / 'cursor').read_text() == 'a3\n'
    assert botwatch.commands == [
        _make_command(options.state, 5),
        _make_command(options.state, 7),
    ]


async def test_wait__moves_the_cursor_to_the_last_turn_end(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    running = [prompt('n2', 'Tick', isMeta=True, turnOrigin='scheduled')]
    options = _make_options(
        tmp_path, [*READ, *HEARTBEAT, *running, _call_tool('a4', 't2')]
    )
    patch_botwatch(mocker, wake(7), FakeRun())
    await _wait.wait(options)
    assert (options.state / 'cursor').read_text() == 'a3\n'


@pytest.mark.parametrize(
    'entry',
    [
        pytest.param(prompt('h1', 'Is it out?', origin={'kind': 'human'}), id='human'),
        pytest.param(
            queued('h1', 'Is it out?', origin={'kind': 'human'}),
            id='queued-human',
        ),
        pytest.param(
            prompt(
                'p1',
                'Status?',
                isMeta=True,
                origin={'kind': 'peer', 'from': 'local_9', 'name': 'other'},
            ),
            id='peer',
        ),
        pytest.param(
            reply('a4', {'type': 'text', 'text': 'The deploy failed.'}),
            id='other-reply',
        ),
    ],
)
async def test_wait__wakes_for_more_than_routine(
    mocker: pytest_mock.MockerFixture,
    tmp_path: Path,
    entry: dict[str, object],
) -> None:
    options = _make_options(tmp_path, [*READ, entry, *HEARTBEAT])
    botwatch = patch_botwatch(mocker, wake(7))
    assert await _wait.wait(options) == _wait.Run(status=0, output=wake(7).output)
    assert (options.state / 'cursor').read_text() == 'a1\n'
    assert len(botwatch.commands) == 1


async def test_wait__wakes_without_skip(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    options = _make_options(tmp_path, [*READ, *HEARTBEAT], skip=None)
    patch_botwatch(mocker, wake(7))
    assert await _wait.wait(options) == _wait.Run(status=0, output=wake(7).output)
    assert (options.state / 'cursor').read_text() == 'a1\n'


@pytest.mark.parametrize('cursor', [None, 'gone'])
async def test_wait__wakes_without_a_cursor_it_finds(
    mocker: pytest_mock.MockerFixture, tmp_path: Path, cursor: str | None
) -> None:
    options = _make_options(tmp_path, [*READ, *HEARTBEAT], cursor=cursor)
    patch_botwatch(mocker, wake(7))
    assert await _wait.wait(options) == _wait.Run(status=0, output=wake(7).output)


async def test_wait__wakes_without_a_turn_end(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    options = _make_options(tmp_path, [*READ, *HEARTBEAT], cursor='a3')
    patch_botwatch(mocker, wake(7))
    assert await _wait.wait(options) == _wait.Run(status=0, output=wake(7).output)


async def test_wait__cancelling_kills_and_reaps_botwatch(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    options = _make_options(tmp_path, [*READ, *HEARTBEAT])
    botwatch = patch_botwatch(mocker, FakeRun(hangs=True))
    task = asyncio.create_task(_wait.wait(options))
    while not botwatch.processes:
        await asyncio.sleep(0)
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    (process,) = botwatch.processes
    assert (process.killed, process.reaped) == (True, True)


def test_find_botwatch(mocker: pytest_mock.MockerFixture, tmp_path: Path) -> None:
    mocker.patch.object(sys, 'executable', str(tmp_path / 'python'))
    assert _wait.find_botwatch() == 'botwatch'
    beside = tmp_path / 'botwatch'
    beside.write_text('')
    beside.chmod(0o755)
    assert _wait.find_botwatch() == str(beside)
