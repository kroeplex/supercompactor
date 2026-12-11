import asyncio
import pytest
import pytest_mock
import re
import sys
from pathlib import Path
from supercompactor import _wait
from tests._botwatch import FakeRun
from tests._botwatch import patch_botwatch
from tests._botwatch import wake
from tests._claude_code import prompt
from tests._claude_code import queued
from tests._claude_code import reply
from tests._claude_code import write_history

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


def _write_config(state: Path, transcript: Path) -> str:
    """A config with a file source on ``transcript``, as the brief writes it."""
    text = (
        '# The summarizer\'s wake.\n'
        'quiet_timeout: 6h\n'
        'sources:\n'
        '  - type: file\n'
        f'    path: {transcript}\n'
        '    include:\n'
        '      - {type: assistant, message.stop_reason: end_turn}\n'
    )
    (state / 'watch.yaml').write_text(text)
    return text


def _find_transcript(tmp_path: Path, transcript_id: str) -> Path:
    return next((tmp_path / 'projects').glob(f'*/{transcript_id}.jsonl'))


@pytest.mark.parametrize('watched', ['a', 'b', 'elsewhere'])
async def test_wait__rearms_on_the_current_transcript(
    mocker: pytest_mock.MockerFixture, tmp_path: Path, watched: str
) -> None:
    options = _make_options(tmp_path, [*READ])
    current = _find_transcript(tmp_path, 'b')
    transcript = (
        tmp_path / 'old' / 'x.jsonl'
        if watched == 'elsewhere'
        else _find_transcript(tmp_path, watched)
    )
    written = _write_config(options.state, transcript)
    patch_botwatch(mocker, FakeRun())
    await _wait.wait(options)
    assert (options.state / 'watch.yaml').read_text() == written.replace(
        str(transcript), str(current)
    )


async def test_wait__rearms_before_each_run(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    options = _make_options(tmp_path, [*READ, *HEARTBEAT])
    current = _write_config(options.state, _find_transcript(tmp_path, 'b'))
    botwatch = patch_botwatch(mocker, wake(6, 7), FakeRun())
    start = botwatch.start
    seen = []

    async def start_and_go_stale(*command: str, **kwargs: object) -> object:
        seen.append((options.state / 'watch.yaml').read_text())
        _write_config(options.state, _find_transcript(tmp_path, 'a'))
        return await start(*command, **kwargs)

    mocker.patch.object(asyncio, 'create_subprocess_exec', start_and_go_stale)
    await _wait.wait(options)
    assert seen == [current, current]


async def test_wait__leaves_a_config_it_cant_read(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    options = _make_options(tmp_path, [*READ])
    (options.state / 'watch.yaml').write_text('sources: [\n')
    patch_botwatch(mocker, FakeRun())
    await _wait.wait(options)
    assert (options.state / 'watch.yaml').read_text() == 'sources: [\n'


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
