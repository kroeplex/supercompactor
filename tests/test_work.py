import pytest
from dataclasses import dataclass
from pathlib import Path
from supercompactor import claude_code
from tests._claude_code import prompt
from tests._claude_code import queued
from tests._claude_code import reply
from tests._claude_code import tool_result
from tests._claude_code import write_transcript

_PLAN = 'mcp__ccd_turn__update_plan'


def _call(
    uuid: str, call_id: str, name: str, **tool_input: object
) -> dict[str, object]:
    """A reply that calls a tool, mid-turn."""
    call = {'type': 'tool_use', 'id': call_id, 'name': name, 'input': tool_input}
    message = {'role': 'assistant', 'content': [call], 'stop_reason': 'tool_use'}
    return reply(uuid, message=message)


def _notify(call_id: str) -> str:
    return (
        '<task-notification>\n<task-id>x</task-id>\n'
        f'<tool-use-id>{call_id}</tool-use-id>\n<status>completed</status>\n'
        '</task-notification>'
    )


def _end(uuid: str) -> dict[str, object]:
    return reply(uuid, {'type': 'text', 'text': 'Done for now.'})


def _read(tmp_path: Path, entries: list[dict[str, object]]) -> claude_code.Work:
    return claude_code.read_work([write_transcript(tmp_path, 'a', entries)])


_ITEMS = [
    {'content': 'Read the code', 'status': 'in_progress'},
    {'content': 'Fix it', 'status': 'pending'},
    {'content': 'Test it', 'status': 'pending'},
]


@pytest.mark.parametrize(
    ('changes', 'step'),
    [
        pytest.param([], 'Read the code', id='items'),
        pytest.param([{'advance': True}], 'Fix it', id='advance'),
        pytest.param([{'done': [1, 2], 'start': 3}], 'Test it', id='done-start'),
        pytest.param(
            [{'advance': True}, {'advance': True}, {'advance': True}],
            None,
            id='all-done',
        ),
    ],
)
def test_read_work__follows_the_plan(
    tmp_path: Path, changes: list[dict[str, object]], step: str | None
) -> None:
    entries = [
        prompt('u1', 'Fix the bug'),
        _call('a1', 't1', _PLAN, items=_ITEMS),
        *(
            _call(f'a{i}', f't{i}', _PLAN, **change)
            for i, change in enumerate(changes, 2)
        ),
        _end('a9'),
    ]
    assert _read(tmp_path, entries) == claude_code.Work(step=step, waits_on=())


def test_read_work__follows_todo_write(tmp_path: Path) -> None:
    todos = [
        {'content': 'Read', 'status': 'completed', 'activeForm': 'Reading'},
        {'content': 'Write', 'status': 'in_progress', 'activeForm': 'Writing'},
    ]
    entries = [
        prompt('u1', 'Go'),
        _call('a1', 't1', 'TodoWrite', todos=todos),
        _end('a2'),
    ]
    assert _read(tmp_path, entries).step == 'Write'


def test_read_work__wrap_up_checks_off_the_plan(tmp_path: Path) -> None:
    entries = [
        prompt('u1', 'Fix the bug'),
        _call('a1', 't1', _PLAN, items=_ITEMS),
        _call('a2', 't2', 'mcp__ccd_turn__wrap_up', recap='Fixed.'),
        _end('a3'),
    ]
    assert _read(tmp_path, entries).step is None


@pytest.mark.parametrize(
    'tail',
    [
        pytest.param([prompt('u2', 'And this?')], id='prompt'),
        pytest.param([_call('a3', 't3', 'Read', file_path='x')], id='tool-call'),
    ],
)
def test_read_work__no_step_while_a_turn_is_under_way(
    tmp_path: Path, tail: list[dict[str, object]]
) -> None:
    entries = [
        prompt('u1', 'Fix the bug'),
        _call('a1', 't1', _PLAN, items=_ITEMS),
        _end('a2'),
        *tail,
    ]
    assert _read(tmp_path, entries).step is None


@dataclass(frozen=True)
class _Launch:
    """A call that starts a background task."""

    name: str
    tool_input: dict[str, object]
    result: str
    waits_on: str


@pytest.mark.parametrize(
    'launch',
    [
        pytest.param(
            _Launch(
                'Bash',
                {'command': 'make test', 'run_in_background': True},
                'Command running in background with ID: b1.',
                'Bash: make test',
            ),
            id='bash',
        ),
        pytest.param(
            _Launch(
                'Agent',
                {'description': 'Review the PR', 'prompt': 'Review it.'},
                'Async agent launched successfully.',
                'Agent: Review the PR',
            ),
            id='agent',
        ),
    ],
)
@pytest.mark.parametrize('notified', [None, 'prompt', 'queued'])
def test_read_work__a_background_task_waits_until_notified(
    tmp_path: Path, launch: _Launch, notified: str | None
) -> None:
    notifications = {
        None: [],
        'prompt': [prompt('u2', _notify('t1'))],
        'queued': [queued('q1', _notify('t1'))],
    }[notified]
    entries = [
        prompt('u1', 'Go'),
        _call('a1', 't1', launch.name, **launch.tool_input),
        tool_result('r1', 't1', [{'type': 'text', 'text': launch.result}]),
        *notifications,
        _end('a2'),
    ]
    expected = () if notified else (launch.waits_on,)
    assert _read(tmp_path, entries).waits_on == expected


def test_read_work__a_foreground_call_waits_on_nothing(tmp_path: Path) -> None:
    entries = [
        prompt('u1', 'Go'),
        _call('a1', 't1', 'Bash', command='ls'),
        tool_result('r1', 't1', 'a.txt'),
        _end('a2'),
    ]
    assert not _read(tmp_path, entries).waits_on


@pytest.mark.parametrize(
    ('recurring', 'tail', 'waits'),
    [
        pytest.param(False, [], True, id='one-shot-due'),
        pytest.param(
            False, [prompt('u2', 'Check CI', isMeta=True)], False, id='one-shot-fired'
        ),
        pytest.param(
            True, [prompt('u2', 'Check CI', isMeta=True)], True, id='recurring'
        ),
        pytest.param(
            True,
            [_call('a3', 't3', 'CronDelete', id='c1a2')],
            False,
            id='deleted',
        ),
    ],
)
def test_read_work__a_scheduled_prompt(
    tmp_path: Path, recurring: bool, tail: list[dict[str, object]], waits: bool
) -> None:
    entries = [
        prompt('u1', 'Go'),
        _call(
            'a1',
            't1',
            'CronCreate',
            cron='7 * * * *',
            prompt='Check CI',
            recurring=recurring,
        ),
        tool_result(
            'r1', 't1', 'Scheduled one-shot task c1a2 (7 * * * *). Next run: soon.'
        ),
        *tail,
        _end('a4'),
    ]
    expected = ('CronCreate: 7 * * * *',) if waits else ()
    assert _read(tmp_path, entries).waits_on == expected


def test_read_work__ignores_a_subagent_s_calls(tmp_path: Path) -> None:
    entries = [
        prompt('u1', 'Go'),
        {
            **_call(
                'a1',
                't1',
                'TodoWrite',
                todos=[{'content': 'Side', 'status': 'in_progress'}],
            ),
            'isSidechain': True,
        },
        _end('a2'),
    ]
    assert _read(tmp_path, entries).step is None


def test_read_work__no_transcripts() -> None:
    assert claude_code.read_work([]) == claude_code.Work(step=None, waits_on=())
