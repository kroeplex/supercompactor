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


def _error(uuid: str, call_id: str, text: str) -> dict[str, object]:
    """A tool result the tool refused."""
    entry = tool_result(uuid, call_id, text)
    message = entry['message']
    assert isinstance(message, dict)
    message['content'][0]['is_error'] = True
    return entry


def _plan(number: int, **change: object) -> list[dict[str, object]]:
    """An ``update_plan`` call and its result."""
    return [
        _call(f'p{number}', f'tp{number}', _PLAN, **change),
        tool_result(f'q{number}', f'tp{number}', 'Plan updated.'),
    ]


def _notify(task_id: str) -> str:
    return (
        f'<task-notification>\n<task-id>{task_id}</task-id>\n'
        '<tool-use-id>t1</tool-use-id>\n<status>completed</status>\n'
        '</task-notification>'
    )


def _carry(*cron_ids: str) -> dict[str, object]:
    """The snapshot of scheduled prompts the app takes at a compaction."""
    tasks = [{'id': cron_id, 'recurring': True} for cron_id in cron_ids]
    return {
        'type': 'attachment',
        'uuid': 'c1',
        'timestamp': '2026-12-01T12:00:03.000Z',
        'isSidechain': False,
        'attachment': {'type': 'session_cron_carry', 'tasks': tasks},
    }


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
        pytest.param([{'start': 3}], 'Test it', id='latest-of-two'),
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
        *_plan(1, items=_ITEMS),
        *(entry for i, change in enumerate(changes, 2) for entry in _plan(i, **change)),
        _end('a9'),
    ]
    assert _read(tmp_path, entries) == claude_code.Work(step=step)


def test_read_work__skips_a_refused_plan(tmp_path: Path) -> None:
    entries = [
        prompt('u1', 'Fix the bug'),
        *_plan(1, items=_ITEMS),
        _call('a2', 't2', _PLAN, items=[{'content': 'Other', 'status': 'pending'}]),
        _error('r2', 't2', 'items also needs "scope".'),
        _end('a3'),
    ]
    assert _read(tmp_path, entries).step == 'Read the code'


@pytest.mark.parametrize(
    ('later', 'step'),
    [
        pytest.param([], None, id='wrapped'),
        pytest.param([prompt('u2', 'More?'), _end('a5')], None, id='next-turn'),
        pytest.param(
            [prompt('u2', 'More?'), *_plan(5, advance=True), _end('a5')],
            'Fix it',
            id='plan-moved',
        ),
    ],
)
def test_read_work__wrap_up(
    tmp_path: Path, later: list[dict[str, object]], step: str | None
) -> None:
    entries = [
        prompt('u1', 'Fix the bug'),
        *_plan(1, items=_ITEMS),
        _call('a2', 't2', 'mcp__ccd_turn__wrap_up', recap='Read it.'),
        _end('a3'),
        *later,
    ]
    assert _read(tmp_path, entries).step == step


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
        *_plan(1, items=_ITEMS),
        _end('a2'),
        *tail,
    ]
    assert _read(tmp_path, entries).step is None


@pytest.mark.parametrize(
    'tail',
    [
        pytest.param(
            [
                reply(
                    'a2',
                    {'type': 'text', 'text': 'API Error: 500'},
                    isApiErrorMessage=True,
                )
            ],
            id='api-error',
        ),
        pytest.param(
            [
                prompt(
                    'u2',
                    [{'type': 'text', 'text': '[Request interrupted by user]'}],
                )
            ],
            id='interrupted',
        ),
        pytest.param(
            [_end('a2'), prompt('u2', '<command-name>/compact</command-name>')],
            id='local-command',
        ),
    ],
)
def test_read_work__a_turn_ended_otherwise(
    tmp_path: Path, tail: list[dict[str, object]]
) -> None:
    entries = [prompt('u1', 'Fix the bug'), *_plan(1, items=_ITEMS), *tail]
    assert _read(tmp_path, entries).step == 'Read the code'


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
                'Command running in background with ID: b1. Output is …',
                'Bash: make test',
            ),
            id='bash',
        ),
        pytest.param(
            _Launch(
                'Agent',
                {'description': 'Review the PR', 'prompt': 'Review it.'},
                'Async agent launched successfully.\nagentId: b1 (internal ID)',
                'Agent: Review the PR',
            ),
            id='agent',
        ),
        pytest.param(
            _Launch(
                'Bash',
                {'command': 'make test'},
                'Command did not complete within its 120s timeout and was moved'
                ' to the background (ID: b1). Output is …',
                'Bash: make test',
            ),
            id='timed-out',
        ),
        pytest.param(
            _Launch(
                'Bash',
                {'command': 'make test'},
                'Command was moved to the background (ID: b1) so that a message'
                ' that arrived while it was running can reach you.',
                'Bash: make test',
            ),
            id='moved-for-a-message',
        ),
        pytest.param(
            _Launch(
                'Bash',
                {'command': 'until make test;\n  do sleep 5;\ndone'},
                'Command was moved to the background (ID: b1) after running for'
                ' 30s. Output is …',
                'Bash: until make test; do sleep 5; done',
            ),
            id='moved-after-running',
        ),
    ],
)
@pytest.mark.parametrize('closed', [None, 'prompt', 'queued', 'stopped'])
def test_read_work__a_background_task_waits_until_done(
    tmp_path: Path, launch: _Launch, closed: str | None
) -> None:
    closing = {
        None: [],
        'prompt': [prompt('u2', _notify('b1'))],
        'queued': [queued('q1', _notify('b1'))],
        'stopped': [_call('a3', 't3', 'TaskStop', task_id='b1')],
    }[closed]
    entries = [
        prompt('u1', 'Go'),
        _call('a1', 't1', launch.name, **launch.tool_input),
        tool_result('r1', 't1', [{'type': 'text', 'text': launch.result}]),
        *closing,
        _end('a2'),
    ]
    expected = () if closed else (launch.waits_on,)
    assert _read(tmp_path, entries).waits_on == expected


def _resume(uuid: str, call_id: str, result: str) -> list[dict[str, object]]:
    """A ``SendMessage`` call and its result."""
    return [
        _call(f'{uuid}a', call_id, 'SendMessage', to='b1', summary='Go on'),
        tool_result(f'{uuid}r', call_id, [{'type': 'text', 'text': result}]),
    ]


_RESUMED = '{"success":true,"message":"Resuming agent b1","resumedAgentId":"b1"}'


@pytest.mark.parametrize('finished', [False, True])
def test_read_work__a_resumed_subagent_waits_until_it_finishes_again(
    tmp_path: Path, finished: bool
) -> None:
    entries = [
        prompt('u1', 'Go'),
        _call('a1', 't1', 'Agent', description='Build it', prompt='Build it.'),
        tool_result('r1', 't1', 'Async agent launched successfully.\nagentId: b1'),
        prompt('u2', _notify('b1')),
        *_resume('s', 't2', _RESUMED),
        *([queued('q1', _notify('b1'))] if finished else []),
        _end('a2'),
    ]
    expected = () if finished else ('Agent: Build it',)
    assert _read(tmp_path, entries).waits_on == expected


def test_read_work__a_resumed_subagent_launched_unseen_waits_on_the_message(
    tmp_path: Path,
) -> None:
    entries = [prompt('u1', 'Go'), *_resume('s', 't2', _RESUMED), _end('a2')]
    assert _read(tmp_path, entries).waits_on == ('SendMessage: Go on',)


def test_read_work__a_subagent_run_in_the_foreground_and_resumed_keeps_its_name(
    tmp_path: Path,
) -> None:
    entries = [
        prompt('u1', 'Go'),
        _call('a1', 't1', 'Agent', description='Build it', prompt='Build it.'),
        tool_result(
            'r1',
            't1',
            'Built it, as agentId: z9 asked.\nagentId: b1 (use SendMessage …)',
        ),
        *_resume('s', 't2', _RESUMED),
        _end('a2'),
    ]
    assert _read(tmp_path, entries).waits_on == ('Agent: Build it',)


def test_read_work__output_that_quotes_a_resume_waits_on_nothing(
    tmp_path: Path,
) -> None:
    entries = [
        prompt('u1', 'Go'),
        _call('a1', 't1', 'Bash', command='grep resumedAgentId x.jsonl'),
        tool_result('r1', 't1', _RESUMED),
        _end('a2'),
    ]
    assert not _read(tmp_path, entries).waits_on


def test_read_work__a_message_that_resumes_nothing_waits_on_nothing(
    tmp_path: Path,
) -> None:
    entries = [
        prompt('u1', 'Go'),
        *_resume('s', 't2', '{"success":true,"message":"Message sent."}'),
        _end('a2'),
    ]
    assert not _read(tmp_path, entries).waits_on


def test_read_work__a_foreground_call_waits_on_nothing(tmp_path: Path) -> None:
    entries = [
        prompt('u1', 'Go'),
        _call('a1', 't1', 'Bash', command='ls'),
        tool_result('r1', 't1', 'a.txt'),
        _end('a2'),
    ]
    assert not _read(tmp_path, entries).waits_on


_ONE_SHOT = 'Scheduled one-shot task c1a2 (7 * * * *). It will fire once.'
_RECURRING = (
    'Scheduled recurring job c1a2 (Every hour at :07). Session-only.'
    ' Auto-expires after 30 days. Use CronDelete to cancel sooner.'
)
_EXPIRED = '2026-12-31T12:00:02.000Z'
"""When ``_RECURRING``, scheduled at the tool result's time, expires."""


@pytest.mark.parametrize(
    ('recurring', 'tail', 'waits'),
    [
        pytest.param(False, [], True, id='one-shot-due'),
        pytest.param(
            False,
            [prompt('u2', 'Check CI', isMeta=True, turnOrigin='scheduled')],
            False,
            id='one-shot-fired',
        ),
        pytest.param(
            False,
            [prompt('u2', 'Sweep\nCheck CI', isMeta=True, turnOrigin='scheduled')],
            False,
            id='one-shot-fired-with-another',
        ),
        pytest.param(
            True,
            [prompt('u2', 'Check CI', isMeta=True, turnOrigin='scheduled')],
            True,
            id='recurring',
        ),
        pytest.param(
            True,
            [
                prompt(
                    'u2',
                    'Check CI',
                    isMeta=True,
                    turnOrigin='scheduled',
                    timestamp=_EXPIRED,
                )
            ],
            False,
            id='recurring-ran-last',
        ),
        pytest.param(
            True,
            [_call('a3', 't3', 'CronDelete', id='c1a2')],
            False,
            id='deleted',
        ),
        pytest.param(
            True,
            [_call('a3', 't3', 'CronDelete')],
            True,
            id='deleted-without-id',
        ),
        pytest.param(
            True,
            [_carry('c1a2', 'e5f6')],
            True,
            id='carried',
        ),
        pytest.param(
            True,
            [_carry('e5f6')],
            False,
            id='left-out-of-a-carry',
        ),
    ],
)
def test_read_work__a_scheduled_prompt(
    tmp_path: Path, recurring: bool, tail: list[dict[str, object]], waits: bool
) -> None:
    entries = [
        prompt('u1', 'Go'),
        _call('a1', 't1', 'CronCreate', cron='7 * * * *', prompt='Check CI'),
        tool_result('r1', 't1', _RECURRING if recurring else _ONE_SHOT),
        *tail,
        _end('a4'),
    ]
    expected = ('CronCreate: 7 * * * *',) if waits else ()
    assert _read(tmp_path, entries).waits_on == expected


def test_read_work__a_one_shot_slash_command_fires(tmp_path: Path) -> None:
    fired = (
        '<command-message>loop</command-message>\n'
        '<command-name>/loop</command-name>\n'
        '<command-args>4m bebot tick</command-args>'
    )
    entries = [
        prompt('u1', 'Go'),
        _call('a1', 't1', 'CronCreate', cron='7 * * * *', prompt='/loop 4m bebot tick'),
        tool_result('r1', 't1', _ONE_SHOT),
        prompt('u2', fired, isMeta=True, turnOrigin='scheduled'),
        _end('a4'),
    ]
    assert not _read(tmp_path, entries).waits_on


def test_read_work__a_failed_cron_create_waits_on_nothing(tmp_path: Path) -> None:
    entries = [
        prompt('u1', 'Go'),
        _call('a1', 't1', 'CronCreate', cron='*/5 * * * *', prompt='Check CI'),
        tool_result('r1', 't1', 'Too many scheduled jobs.'),
        _end('a4'),
    ]
    assert not _read(tmp_path, entries).waits_on


def test_read_work__output_that_reads_as_a_launch_starts_nothing(
    tmp_path: Path,
) -> None:
    entries = [
        prompt('u1', 'Go'),
        _call('a1', 't1', 'Grep', pattern='moved to the background'),
        tool_result('r1', 't1', 'Command running in background with ID: b1.'),
        _end('a4'),
    ]
    assert not _read(tmp_path, entries).waits_on


def test_read_work__ignores_a_subagent_s_calls(tmp_path: Path) -> None:
    entries = [
        prompt('u1', 'Go'),
        {
            **_call(
                'a1',
                't1',
                _PLAN,
                items=[{'content': 'Side', 'status': 'in_progress'}],
            ),
            'isSidechain': True,
        },
        {**tool_result('r1', 't1', 'Plan shown.'), 'isSidechain': True},
        _end('a2'),
    ]
    assert _read(tmp_path, entries).step is None


def test_read_work__skips_a_replayed_entry(tmp_path: Path) -> None:
    advance = _plan(2, advance=True)
    entries = [
        prompt('u1', 'Fix the bug'),
        *_plan(1, items=_ITEMS),
        *advance,
        *advance,
        _end('a3'),
    ]
    assert _read(tmp_path, entries).step == 'Fix it'


def test_read_work__no_transcripts() -> None:
    assert claude_code.read_work([]) == claude_code.Work()
