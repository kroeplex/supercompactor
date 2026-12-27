import asyncio
import dataclasses
import fcntl
import json
import pytest
import pytest_mock
import subprocess
import sys
import yaml
from collections.abc import Callable
from collections.abc import Iterator
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path
from supercompactor import GitStore
from supercompactor import _call
from supercompactor import _drive
from supercompactor import _record
from supercompactor import _wait
from tests._botwatch import FakeRun
from tests._botwatch import patch_botwatch
from tests._botwatch import wake
from tests._claude_code import prompt
from tests._claude_code import reply
from tests._claude_code import tool_result
from tests._claude_code import write_history
from tests._claude_code import write_transcript
from tests._records import make_model_record
from tests._records import make_record

FAKE_MODEL = Path(__file__).parent / '_fake_model.py'

CONFIG = 'audience:\n  team: Work the team can see.\n  private: DMs.\n'


def _at(minute: int, second: int = 0) -> str:
    """A timestamp as a transcript holds it."""
    return f'2026-12-01T12:{minute:02d}:{second:02d}.000Z'


def _turn(number: int, text: str = 'Done.') -> list[dict[str, object]]:
    """Turn ``number``: prompt ``pN`` at minute N, and reply ``aN`` a second on."""
    return [
        {
            **prompt(f'p{number}', f'Step {number}', origin={'kind': 'human'}),
            'timestamp': _at(number),
        },
        {
            **reply(f'a{number}', {'type': 'text', 'text': text}),
            'timestamp': _at(number, 1),
        },
    ]


TURNS = [*_turn(1), *_turn(2), *_turn(3)]
"""Three turns, the last ending at ``a3``."""


@dataclass(frozen=True)
class _Fixture:
    driver: _drive.Driver
    store: GitStore
    states: Path
    model: Path
    """The fake model's directory."""

    @property
    def state(self) -> Path:
        return self.states / 'alpha'

    def reply(self, *replies: dict[str, object]) -> None:
        """Have the fake model's calls reply ``replies`` in turn."""
        (self.model / 'replies.json').write_text(json.dumps(replies))

    def read_prompts(self) -> list[str]:
        count = len(list(self.model.glob('prompt-*.txt')))
        return [(self.model / f'prompt-{i}.txt').read_text() for i in range(count)]

    def read_subjects(self) -> list[str]:
        """The subject of each call's prompt, in the order of the calls."""
        return [
            next(name for name in ('alpha', 'beta') if f'`{name}`' in text)
            for text in self.read_prompts()
        ]

    def read_times(self) -> list[tuple[float, float]]:
        """When each call started and ended, in the order of the calls."""
        count = len(list(self.model.glob('times-*.json')))
        return [
            tuple(json.loads((self.model / f'times-{i}.json').read_text()))
            for i in range(count)
        ]

    def read_cursor(self) -> str | None:
        return _wait.read_value(self.state / 'cursor')

    def add_state(self, subject: str, cursor: str | None = 'a1') -> Path:
        """A driven subject's state directory, on session ``local_1``."""
        state = self.states / subject
        state.mkdir(parents=True)
        (state / 'driver.yaml').write_text(CONFIG)
        (state / 'session').write_text('local_1\n')
        if cursor is not None:
            (state / 'cursor').write_text(f'{cursor}\n')
        return state


_replace_options: Callable[..., _drive.Options] = dataclasses.replace
"""``dataclasses.replace`` for options, taking overrides of any option's type."""


async def _make_fixture(
    tmp_path: Path,
    entries: list[dict[str, object]],
    *,
    cursor: str | None = 'a1',
    **overrides: object,
) -> _Fixture:
    """A fixture driving ``alpha``, with options as ``overrides`` change them
    from the defaults, but with no backoff unless they set one."""
    sessions_dir, projects_dir, _, _ = write_history(tmp_path, entries)
    model = tmp_path / 'model'
    model.mkdir()
    store = await GitStore.init(tmp_path / 'store')
    options = _drive.Options(
        store=store,
        states=tmp_path / 'states',
        call=(sys.executable, str(FAKE_MODEL), str(model), '{instructions}'),
        sessions_dir=sessions_dir,
        projects_dir=projects_dir,
        backoff_seconds=0,
        max_backoff_seconds=0,
    )
    fixture = _Fixture(
        driver=_drive.Driver(_replace_options(options, **overrides)),
        store=store,
        states=tmp_path / 'states',
        model=model,
    )
    fixture.add_state('alpha', cursor)
    fixture.reply()
    return fixture


@pytest.fixture(name='fixture')
async def fixture_fixture(tmp_path: Path) -> _Fixture:
    return await _make_fixture(tmp_path, TURNS)


def _decode_window(text: str) -> str:
    """The window from a prompt: its last line, a JSON string."""
    window = json.loads(text.rstrip('\n').rsplit('\n', 1)[-1])
    assert isinstance(window, str)
    return window


async def test_Driver__wake(fixture: _Fixture) -> None:
    usage = {'input': 10, 'cache_read': 2000, 'cache_write': 5, 'output': 30}
    links = ['https://example.com/pulls/1']
    fixture.reply(
        {
            'output': {
                'records': [make_model_record(_at(3, 1), links=links)],
                'usage': usage,
            }
        },
    )
    await fixture.driver.wake(fixture.state)
    (record,) = await fixture.store.records('alpha')
    assert isinstance(record.pop('time'), str)
    fields = make_model_record(_at(3, 1))
    del fields['last']
    assert record == {
        'subject': 'alpha',
        **fields,
        'links': links,
        'source': {
            'transcript': 'b',
            'first': 'p2',
            'last': 'a3',
            'after': 'a1',
            'end': 'a3',
        },
    }
    assert fixture.read_cursor() == 'a3'
    (text,) = fixture.read_prompts()
    assert '`alpha`' in text
    assert '- `team`: Work the team can see.' in text
    assert '\nLive.\n' in text
    assert _decode_window(text).split('\n') == [
        '--- transcript b ---',
        f'[{_at(2)}] user: Step 2',
        f'[{_at(2, 1)}] assistant: Done.',
        f'[{_at(3)}] user: Step 3',
        f'[{_at(3, 1)}] assistant: Done.',
    ]
    # The call's own instructions, removed once it returned.
    (instructions,) = map(Path, json.loads((fixture.model / 'args-0.json').read_text()))
    assert instructions.name == _call.INSTRUCTIONS
    assert not instructions.parent.exists()
    (line,) = (fixture.state / 'usage.jsonl').read_text().splitlines()
    logged = json.loads(line)
    assert (logged['window'], logged['records'], logged['usage']) == ('live', 1, usage)


async def test_Driver__wake__prompts_with_the_topics(fixture: _Fixture) -> None:
    await fixture.store.append(
        [
            make_record(topic='review', type='needs_user', title='Review the PR'),
            make_record(topic='old_work', type='topic_dormant', title='Old work'),
        ],
    )
    await fixture.driver.wake(fixture.state)
    (text,) = fixture.read_prompts()
    topics = text[text.index('# Open topics') : text.index('# Transcript')]
    assert '"topic": "review"' in topics and '"source"' not in topics
    assert '{"topic": "old_work", "title": "Old work"}' in topics


async def test_Driver__wake__makes_no_call_for_an_empty_window(
    tmp_path: Path,
) -> None:
    fixture = await _make_fixture(tmp_path, TURNS, cursor='a3')
    await fixture.driver.wake(fixture.state)
    assert not fixture.read_prompts()
    assert fixture.read_cursor() == 'a3'
    assert not await fixture.store.records('alpha')


async def test_Driver__wake__moves_the_cursor_past_a_window_that_prints_nothing(
    tmp_path: Path,
) -> None:
    meta = prompt('m1', 'Hidden', isMeta=True)
    fixture = await _make_fixture(tmp_path, [*TURNS, meta], cursor='a3')
    await fixture.driver.wake(fixture.state)
    assert not fixture.read_prompts()
    assert fixture.read_cursor() == 'm1'


@pytest.mark.parametrize('cursor', [None, 'gone'])
async def test_Driver__wake__reads_the_recent_past_without_a_cursor_it_finds(
    tmp_path: Path, cursor: str | None
) -> None:
    fixture = await _make_fixture(tmp_path, TURNS, cursor=cursor)
    fixture.reply({'output': {'records': [make_model_record(_at(1, 1))]}})
    await fixture.driver.wake(fixture.state)
    (record,) = await fixture.store.records('alpha')
    assert record['source'] == {
        'transcript': 'b',
        'first': 'p1',
        'last': 'a1',
        **({'after': cursor} if cursor else {}),
        'end': 'a3',
    }
    assert fixture.read_cursor() == 'a3'
    assert (fixture.state / 'start').read_text() == f'{_at(1)}\n'
    assert '\nLive.\n' in fixture.read_prompts()[0]


async def test_Driver__wake__keeps_the_start(tmp_path: Path) -> None:
    fixture = await _make_fixture(tmp_path, TURNS, cursor=None)
    (fixture.state / 'start').write_text('2026-11-01T00:00:00Z\n')
    await fixture.driver.wake(fixture.state)
    assert (fixture.state / 'start').read_text() == '2026-11-01T00:00:00Z\n'


async def test_Driver__wake__catches_up_a_window_at_a_time(tmp_path: Path) -> None:
    fixture = await _make_fixture(tmp_path, [*TURNS, *_turn(4)], max_chars=120)
    fixture.reply(
        {
            'output': {
                'records': [
                    make_model_record(_at(2, 1), topic='review', type='needs_user'),
                ],
            },
        },
        {'output': {'records': []}},
        {'output': {'records': [make_model_record(_at(4, 1))]}},
    )
    await fixture.driver.wake(fixture.state)
    backfilled, live = await fixture.store.records('alpha')
    assert backfilled['backfill'] is True
    assert backfilled['as_of'] == '2026-12-01T12:02:01Z'
    assert backfilled['source'] == {
        'transcript': 'b',
        'first': 'p2',
        'last': 'a2',
        'after': 'a1',
        'end': 'a2',
    }
    assert 'backfill' not in live and 'as_of' not in live
    assert fixture.read_cursor() == 'a4'
    first, second, last = fixture.read_prompts()
    assert 'Backfill: ' in first and 'Backfill: ' in second
    assert '# Re-assert' not in second
    assert '\nLive.\n' in last
    assert '# Re-assert' in last and '- `review` (needs_user)' in last


MID_TURN = [
    *TURNS,
    {**prompt('p4', 'Step 4', origin={'kind': 'human'}), 'timestamp': _at(4)},
    reply(
        'u4',
        message={
            'role': 'assistant',
            'content': [{'type': 'tool_use', 'id': 't', 'name': 'Bash', 'input': {}}],
            'stop_reason': 'tool_use',
        },
        timestamp=_at(4, 1),
    ),
    {**tool_result('r4', 't', 'ok'), 'timestamp': _at(4, 2)},
]
"""Turn 4 still running, its last message a tool result."""


async def test_Driver__wake__reads_a_turn_end_that_lands_during_the_call(
    tmp_path: Path,
) -> None:
    fixture = await _make_fixture(tmp_path, MID_TURN, cursor='a3')
    ended = [
        *MID_TURN,
        {**reply('a4', {'type': 'text', 'text': 'Done.'}), 'timestamp': _at(4, 3)},
    ]
    transcript = tmp_path / 'projects' / '-home-user-project' / 'b.jsonl'
    staged = tmp_path / 'ended.jsonl'
    staged.write_text(''.join(f'{json.dumps(entry)}\n' for entry in ended))
    fixture.reply({'rename': [str(staged), str(transcript)]})
    await fixture.driver.wake(fixture.state)
    first, second = fixture.read_prompts()
    assert _decode_window(first).endswith(f'[{_at(4, 2)}]   ← ok')
    assert _decode_window(second).split('\n') == [
        '--- transcript b ---',
        f'[{_at(4, 3)}] assistant: Done.',
    ]
    assert fixture.read_cursor() == 'a4'


async def test_Driver__wake__leaves_a_running_turn_to_the_wait(tmp_path: Path) -> None:
    fixture = await _make_fixture(tmp_path, MID_TURN, cursor='a3')
    await fixture.driver.wake(fixture.state)
    assert len(fixture.read_prompts()) == 1
    assert fixture.read_cursor() == 'r4'


async def test_Driver__handle_window__resumes_after_a_crash_before_the_cursor(
    mocker: pytest_mock.MockerFixture, fixture: _Fixture
) -> None:
    fixture.reply({'output': {'records': [make_model_record(_at(3, 1))]}})
    mocker.patch.object(_wait, 'save_value', side_effect=OSError('disk full'))
    with pytest.raises(OSError, match='disk full'):
        await fixture.driver.handle_window(fixture.state)
    mocker.stopall()
    assert fixture.read_cursor() == 'a1'
    assert await fixture.driver.handle_window(fixture.state)
    assert fixture.read_cursor() == 'a3'
    await fixture.driver.wake(fixture.state)
    assert len(fixture.read_prompts()) == 1
    assert len(await fixture.store.records('alpha')) == 1


async def test_Driver__handle_window__resumes_despite_another_branch_s_later_record(
    mocker: pytest_mock.MockerFixture,
    fixture: _Fixture,
    tmp_path: Path,
) -> None:
    fixture.reply({'output': {'records': [make_model_record(_at(3, 1))]}})
    mocker.patch.object(_wait, 'save_value', side_effect=OSError('disk full'))
    with pytest.raises(OSError, match='disk full'):
        await fixture.driver.handle_window(fixture.state)
    mocker.stopall()
    other = await GitStore.init(tmp_path / 'other', 'other')
    await other.append([make_record(time='2099-01-01T00:00:00Z', text='Elsewhere.')])
    subprocess.run(
        [
            'git',
            '-C',
            str(fixture.store.path),
            'fetch',
            '-q',
            str(other.path),
            'other:other',
        ],
        check=True,
    )
    assert (await fixture.store.records('alpha'))[-1]['text'] == 'Elsewhere.'
    assert await fixture.driver.handle_window(fixture.state)
    assert fixture.read_cursor() == 'a3'
    assert len(fixture.read_prompts()) == 1


@pytest.mark.parametrize(
    ('reply_', 'match'),
    [
        pytest.param({'status': 1, 'stderr': 'boom'}, 'exited 1: boom', id='exit'),
        pytest.param({'output': 'not JSON'}, 'no valid reply', id='not-json'),
        pytest.param({'output': {}}, 'no valid reply', id='no-records'),
        pytest.param(
            {'output': {'records': [make_model_record(_at(3, 1), type='update')]}},
            'no valid reply',
            id='unknown-type',
        ),
        pytest.param(
            {
                'output': {
                    'records': [make_model_record(_at(3, 1), proposed_type='summary')]
                }
            },
            'record 1: .*\'summary\' is a type already',
            id='invalid-record',
        ),
        pytest.param(
            {'output': {'records': [make_model_record(_at(3, 1), topic='Not A Slug')]}},
            'record 1: .*topic',
            id='invalid-topic',
        ),
        pytest.param(
            {'output': {'records': [make_model_record(_at(3, 1), audience='public')]}},
            'record 1: audience \'public\' isn\'t one of team, private',
            id='unknown-audience',
        ),
        pytest.param(
            {'output': {'records': [make_model_record(_at(9, 1))]}},
            'record 1: last: .* isn\'t a timestamp in the window',
            id='last-outside-the-window',
        ),
        pytest.param(
            {'output': {'records': [make_model_record(_at(1, 1))]}},
            'record 1: last: .* isn\'t a timestamp in the window',
            id='last-before-the-cursor',
        ),
    ],
)
async def test_Driver__handle_window__fails_without_moving_the_cursor(
    fixture: _Fixture, reply_: dict[str, object], match: str
) -> None:
    valid = make_model_record(_at(2, 1))
    output = reply_.get('output')
    if isinstance(output, dict) and output.get('records'):
        reply_ = {'output': {'records': [valid, *output['records']]}}
        match = match.replace('record 1', 'record 2')
    fixture.reply(reply_)
    with pytest.raises(_call.CallError, match=match) as excinfo:
        await fixture.driver.handle_window(fixture.state)
    assert not excinfo.value.account
    assert fixture.read_cursor() == 'a1'
    assert not await fixture.store.records('alpha')


@pytest.mark.parametrize(
    'field',
    [
        {'time': '2026-12-01T12:03:01Z'},
        {'subject': 'beta'},
        {'backfill': True},
        {'as_of': '2026-11-01T00:00:00Z'},
        {'source': {'transcript': 'b'}},
    ],
    ids=lambda field: next(iter(field)),
)
async def test_Driver__handle_window__rejects_the_driver_s_fields(
    fixture: _Fixture, field: dict[str, object]
) -> None:
    fixture.reply({'output': {'records': [make_model_record(_at(3, 1), **field)]}})
    with pytest.raises(_call.CallError, match='Extra inputs are not permitted'):
        await fixture.driver.handle_window(fixture.state)
    assert not await fixture.store.records('alpha')


async def test_Driver__handle_window__fails_for_the_account(fixture: _Fixture) -> None:
    fixture.reply({'status': _call.ACCOUNT_STATUS, 'stderr': 'rate limited'})
    with pytest.raises(_call.CallError, match='rate limited') as excinfo:
        await fixture.driver.handle_window(fixture.state)
    assert excinfo.value.account


async def test_Driver__handle_window__resolves_last_to_the_last_match(
    tmp_path: Path,
) -> None:
    same_time = {**_turn(3)[1], 'timestamp': _at(3)}
    fixture = await _make_fixture(
        tmp_path, [*_turn(1), *_turn(2), _turn(3)[0], same_time]
    )
    fixture.reply({'output': {'records': [make_model_record(_at(3))]}})
    await fixture.driver.handle_window(fixture.state)
    (record,) = await fixture.store.records('alpha')
    source = record['source']
    assert isinstance(source, dict) and source['last'] == 'a3'


async def test_Driver__handle_window__drops_needs_only_fields_from_other_records(
    fixture: _Fixture,
) -> None:
    fixture.reply(
        {
            'output': {
                'records': [
                    make_model_record(_at(3), action='Merge it', blocking=False),
                    make_model_record(
                        _at(3), type='needs_user', topic='merge', action='Merge it'
                    ),
                ]
            }
        }
    )
    await fixture.driver.handle_window(fixture.state)
    summary, ask = await fixture.store.records('alpha')
    assert 'action' not in summary and 'blocking' not in summary
    assert ask['action'] == 'Merge it'


@pytest.mark.parametrize('last', ['2026-12-01T12:03:01Z', '2026-12-01T06:03:01-06:00'])
async def test_Driver__handle_window__matches_last_however_it_s_written(
    fixture: _Fixture, last: str
) -> None:
    fixture.reply({'output': {'records': [make_model_record(last)]}})
    await fixture.driver.handle_window(fixture.state)
    (record,) = await fixture.store.records('alpha')
    source = record['source']
    assert isinstance(source, dict) and source['last'] == 'a3'


async def test_Driver__handle_window__sources_a_record_from_its_own_transcript(
    tmp_path: Path,
) -> None:
    fixture = await _make_fixture(tmp_path, [*_turn(2), *_turn(3)], cursor='p1')
    projects_dir = fixture.driver.options.projects_dir
    assert projects_dir is not None
    write_transcript(projects_dir, 'a', _turn(1))
    fixture.reply(
        {
            'output': {
                'records': [
                    make_model_record(_at(1, 1)),
                    make_model_record(_at(3, 1), topic='other'),
                ],
            },
        },
    )
    await fixture.driver.handle_window(fixture.state)
    first, second = await fixture.store.records('alpha')
    assert first['source'] == {
        'transcript': 'a',
        'first': 'a1',
        'last': 'a1',
        'after': 'p1',
        'end': 'a3',
    }
    source = second['source']
    assert isinstance(source, dict) and source['first'] == 'p2'


@pytest.fixture(name='held')
def fixture_held(fixture: _Fixture) -> Iterator[None]:
    """Another process's lock on the fixture's state directory."""
    with open(fixture.state / 'driver', 'w', encoding='utf-8') as file:
        fcntl.flock(file, fcntl.LOCK_EX)
        yield


@pytest.mark.usefixtures('held')
async def test_Driver__drive_subject__skips_a_directory_another_driver_holds(
    fixture: _Fixture,
) -> None:
    fixture.reply({'output': {'records': [make_model_record(_at(3, 1))]}})
    await fixture.driver.drive_subject(fixture.state)
    assert _drive.is_driving(fixture.state)
    assert not fixture.read_prompts()
    assert fixture.read_cursor() == 'a1'


async def test_Driver__drive_subject__leaves_a_retired_directory_gone(
    tmp_path: Path, fixture: _Fixture
) -> None:
    retired = tmp_path / 'retired' / 'alpha'
    retired.parent.mkdir()
    fixture.reply(
        {
            'output': {'records': [make_model_record(_at(3, 1))]},
            'rename': [str(fixture.state), str(retired)],
        },
    )
    await fixture.driver.drive_subject(fixture.state)
    assert not fixture.state.exists()
    assert (retired / 'cursor').read_text() == 'a1\n'
    assert not await fixture.store.records('alpha')


def _read_watched(state: Path) -> str:
    config = yaml.safe_load((state / 'watch.yaml').read_text())
    path = config['sources'][0]['path']
    assert isinstance(path, str)
    return path


async def test_Driver__drive_subject__stops_once_replaced(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    fixture = await _make_fixture(tmp_path, TURNS, cursor='a3')
    botwatch = patch_botwatch(mocker, wake(6, 7), FakeRun(status=143))
    await fixture.driver.drive_subject(fixture.state)
    assert Path(_read_watched(fixture.state)).name == 'b.jsonl'
    first, second = botwatch.commands
    assert '--ack' not in first and second[-2:] == ['--ack', '7']
    fixture.driver.rescan()
    assert not [task for task in asyncio.all_tasks() if task.get_name() == 'alpha']
    assert not _drive.is_driving(fixture.state)


async def test_Driver__drive_subject__re_arms_on_a_new_transcript(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    fixture = await _make_fixture(tmp_path, TURNS, cursor='a3')
    projects_dir = fixture.driver.options.projects_dir
    assert projects_dir is not None
    old = next(projects_dir.glob('*/a.jsonl'))
    (fixture.state / 'watch.yaml').write_text(_drive.make_watch_config(old))
    botwatch = patch_botwatch(mocker, FakeRun(status=143))
    await fixture.driver.drive_subject(fixture.state)
    assert Path(_read_watched(fixture.state)).name == 'b.jsonl'
    assert len(botwatch.commands) == 1


async def test_Driver__drive_subject__clears_the_error_once_it_succeeds(
    mocker: pytest_mock.MockerFixture, fixture: _Fixture
) -> None:
    fixture.reply(
        {'status': _call.ACCOUNT_STATUS, 'stderr': 'overloaded'},
        {'output': {'records': [make_model_record(_at(3, 1))]}},
    )
    patch_botwatch(mocker, FakeRun(status=143))
    await fixture.driver.drive_subject(fixture.state)
    assert len(fixture.read_prompts()) == 2
    assert not (fixture.state / 'driver-error').exists()
    assert len(await fixture.store.records('alpha')) == 1


async def _wait_for(path: Path) -> None:
    while not path.exists():
        await asyncio.sleep(0.01)


async def test_Driver__drive_subject__reports_a_failure(tmp_path: Path) -> None:
    fixture = await _make_fixture(
        tmp_path, TURNS, backoff_seconds=3600, max_backoff_seconds=3600
    )
    fixture.reply({'status': _call.ACCOUNT_STATUS, 'stderr': 'boom\nrate limit'})
    task = asyncio.create_task(fixture.driver.drive_subject(fixture.state))
    await _wait_for(fixture.state / 'driver-error')
    error = (fixture.state / 'driver-error').read_text()
    assert error.endswith(' the call exited 75: boom rate limit\n')
    assert _drive.is_driving(fixture.state)
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert not _drive.is_driving(fixture.state)
    assert fixture.read_cursor() == 'a1'


@pytest.mark.parametrize(
    ('failure', 'reason'),
    [
        pytest.param(
            {'status': _call.STOPPED_STATUS},
            'the model\'s safeguards stopped the call on the window after a1',
            id='stopped',
        ),
        pytest.param(
            {'status': 1, 'stderr': 'boom'},
            'the call on the window after a1 failed',
            id='unknown',
        ),
    ],
)
async def test_Driver__drive_subject__stops_after_a_call_that_isn_t_temporary(
    caplog: pytest.LogCaptureFixture,
    mocker: pytest_mock.MockerFixture,
    fixture: _Fixture,
    failure: dict[str, object],
    reason: str,
) -> None:
    fixture.reply(failure, {'output': {'records': [make_model_record(_at(3, 1))]}})
    patch_botwatch(mocker, FakeRun(status=143))
    await fixture.driver.drive_subject(fixture.state)
    assert len(fixture.read_prompts()) == 1
    assert fixture.read_cursor() == 'a1'
    assert (fixture.state / _drive.STOP_NAME).read_text().endswith(f' {reason}\n')
    assert (fixture.state / _drive.ERROR_NAME).exists()
    assert not _drive.is_driving(fixture.state)
    assert f'alpha: stopped: {reason}; remove ' in caplog.text
    fixture.driver.rescan()
    assert 'alpha: skipped: stopped: remove ' in caplog.text


async def test_Driver__drive_subject__backs_off_every_subject_for_the_account(
    tmp_path: Path,
) -> None:
    fixture = await _make_fixture(
        tmp_path, TURNS, backoff_seconds=3600, max_backoff_seconds=3600
    )
    beta = fixture.add_state('beta')
    fixture.reply({'status': _call.ACCOUNT_STATUS, 'stderr': 'quota'})
    task = asyncio.create_task(fixture.driver.drive_subject(fixture.state))
    await _wait_for(fixture.state / 'driver-error')
    with pytest.raises(TimeoutError):
        await asyncio.wait_for(fixture.driver.handle_window(beta), 0.2)
    assert len(fixture.read_prompts()) == 1
    task.cancel()
    await asyncio.gather(task, return_exceptions=True)


async def test_Driver__rescan(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    fixture = await _make_fixture(tmp_path, TURNS, cursor='a3')
    fixture.add_state('beta', 'a3')
    (fixture.states / 'beta' / 'summarizer').write_text('local_9\n')
    (fixture.states / 'gamma').mkdir()
    botwatch = patch_botwatch(mocker, FakeRun(hangs=True))
    fixture.driver.rescan()
    while not botwatch.processes:
        await asyncio.sleep(0.01)
    assert {task.get_name() for task in asyncio.all_tasks()} >= {'alpha'}
    assert not {'beta', 'gamma'} & {task.get_name() for task in asyncio.all_tasks()}
    (fixture.state / 'driver.yaml').unlink()
    fixture.driver.rescan()
    while _drive.is_driving(fixture.state):
        await asyncio.sleep(0.01)
    (process,) = botwatch.processes
    assert (process.killed, process.reaped) == (True, True)


async def test_Driver__wake__caps_the_calls_and_shares_them_while_catching_up(
    tmp_path: Path,
) -> None:
    fixture = await _make_fixture(
        tmp_path, [*TURNS, *_turn(4)], max_chars=120, concurrency=1
    )
    beta = fixture.add_state('beta')
    slow: dict[str, object] = {'sleep': 0.2}
    fixture.reply(*[slow] * 6)
    await asyncio.gather(fixture.driver.wake(fixture.state), fixture.driver.wake(beta))
    times = sorted(fixture.read_times())
    assert all(end <= start for (_, end), (start, _) in zip(times, times[1:]))
    subjects = fixture.read_subjects()
    assert subjects.count('alpha') == subjects.count('beta') == 3
    last = {subject: index for index, subject in enumerate(subjects)}
    assert subjects.index('alpha') < last['beta']
    assert subjects.index('beta') < last['alpha']


async def test_Driver__drive_subject__pauses_calls_already_queued(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    fixture = await _make_fixture(
        tmp_path,
        TURNS,
        concurrency=1,
        backoff_seconds=3600,
        max_backoff_seconds=3600,
    )
    beta = fixture.add_state('beta')
    gate = tmp_path / 'gate'
    fixture.reply(
        {'status': _call.ACCOUNT_STATUS, 'stderr': 'quota', 'wait_for': str(gate)}
    )
    blocked = asyncio.Event()
    acquire = asyncio.Semaphore.acquire

    async def acquire_noting_a_block(self: asyncio.Semaphore) -> bool:
        if self.locked():
            blocked.set()
        return await acquire(self)

    mocker.patch.object(asyncio.Semaphore, 'acquire', acquire_noting_a_block)
    task = asyncio.create_task(fixture.driver.drive_subject(fixture.state))
    await _wait_for(fixture.model / 'prompt-0.txt')
    queued = asyncio.create_task(fixture.driver.handle_window(beta))
    await blocked.wait()
    gate.touch()
    await _wait_for(fixture.state / 'driver-error')
    await asyncio.sleep(0.3)
    assert not queued.done()
    assert len(fixture.read_prompts()) == 1
    task.cancel()
    queued.cancel()
    await asyncio.gather(task, queued, return_exceptions=True)


def test_Pause__extend__counts_one_failure_a_pause() -> None:
    pause = _drive.Pause(_drive.Backoff(first=3600, cap=7200))
    pause.extend()
    until = pause.until
    pause.extend()
    assert (pause.until, pause.backoff.failures) == (until, 1)
    pause.until = 0
    pause.extend()
    assert pause.backoff.failures == 2


async def test_Driver__handle_window__finishes_a_commit_it_s_cancelled_during(
    mocker: pytest_mock.MockerFixture, fixture: _Fixture
) -> None:
    fixture.reply({'output': {'records': [make_model_record(_at(3, 1))]}})
    append = fixture.store.append
    entered = asyncio.Event()
    release = asyncio.Event()

    async def append_slowly(records: Sequence[_record.Record]) -> None:
        entered.set()
        await release.wait()
        await append(records)

    mocker.patch.object(fixture.store, 'append', side_effect=append_slowly)
    task = asyncio.create_task(fixture.driver.handle_window(fixture.state))
    await entered.wait()
    task.cancel()
    await asyncio.sleep(0.05)
    assert not task.done()
    release.set()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert fixture.read_cursor() == 'a3'
    assert len(await fixture.store.records('alpha')) == 1


async def test_Driver__handle_window__resumes_a_window_read_without_a_cursor(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    fixture = await _make_fixture(tmp_path, TURNS, cursor=None)
    (fixture.state / 'start').write_text(f'{_at(1)}\n')
    fixture.reply({'output': {'records': [make_model_record(_at(3, 1))]}})
    mocker.patch.object(_wait, 'save_value', side_effect=OSError('disk full'))
    with pytest.raises(OSError, match='disk full'):
        await fixture.driver.handle_window(fixture.state)
    mocker.stopall()
    assert fixture.read_cursor() is None
    assert await fixture.driver.handle_window(fixture.state)
    assert fixture.read_cursor() == 'a3'
    assert len(fixture.read_prompts()) == 1
    assert len(await fixture.store.records('alpha')) == 1


async def test_Driver__drive_subject__logs_a_window_that_keeps_failing(
    caplog: pytest.LogCaptureFixture,
    mocker: pytest_mock.MockerFixture,
    fixture: _Fixture,
) -> None:
    fixture.reply(*[{'status': _call.ACCOUNT_STATUS, 'stderr': 'overloaded'}] * 5)
    patch_botwatch(mocker, FakeRun(status=143))
    await fixture.driver.drive_subject(fixture.state)
    assert 'the window after a1 has failed 5 times in a row' in caplog.text
    assert fixture.read_cursor() == 'a3'


async def test_Driver__drive_subject__backs_off_after_botwatch_fails(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    fixture = await _make_fixture(
        tmp_path, TURNS, cursor='a3', backoff_seconds=0.5, max_backoff_seconds=0.5
    )
    botwatch = patch_botwatch(mocker, FakeRun(status=1), FakeRun(status=143))
    task = asyncio.create_task(fixture.driver.drive_subject(fixture.state))
    await _wait_for(fixture.state / 'driver-error')
    error = (fixture.state / 'driver-error').read_text()
    assert error.endswith(' botwatch exited 1\n')
    assert len(botwatch.commands) == 1
    await asyncio.wait_for(task, 5)
    assert len(botwatch.commands) == 2


async def test_Driver__drive_subject__waits_with_the_config_s_skip(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    fixture = await _make_fixture(tmp_path, TURNS, cursor='a3')
    (fixture.state / 'driver.yaml').write_text(f'{CONFIG}skip: \'^heartbeat: .*$\'\n')
    replaced = _wait.Run(status=_drive.REPLACED_STATUS, output=b'')
    wait = mocker.patch.object(_wait, 'wait', return_value=replaced)
    await fixture.driver.drive_subject(fixture.state)
    (options,) = wait.call_args.args
    assert options.skip is not None and options.skip.pattern == '^heartbeat: .*$'


async def test_Driver__drive_subject__waits_following_the_session_file(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    fixture = await _make_fixture(tmp_path, TURNS, cursor='a3')
    replaced = _wait.Run(status=_drive.REPLACED_STATUS, output=b'')
    wait = mocker.patch.object(_wait, 'wait', return_value=replaced)
    await fixture.driver.drive_subject(fixture.state)
    (options,) = wait.call_args.args
    assert options.session_file == fixture.state / 'session'


async def test_Driver__drive_subject__waits_out_a_brief_hold(
    mocker: pytest_mock.MockerFixture, tmp_path: Path
) -> None:
    fixture = await _make_fixture(tmp_path, TURNS, cursor='a3')
    botwatch = patch_botwatch(mocker, FakeRun(status=143))
    with open(fixture.state / 'driver', 'w', encoding='utf-8') as file:
        fcntl.flock(file, fcntl.LOCK_EX)
        task = asyncio.create_task(fixture.driver.drive_subject(fixture.state))
        await asyncio.sleep(0.1)
    await task
    assert len(botwatch.commands) == 1


async def test_drive(mocker: pytest_mock.MockerFixture, tmp_path: Path) -> None:
    fixture = await _make_fixture(tmp_path, TURNS)
    fixture.reply({'output': {'records': [make_model_record(_at(3, 1))]}})
    patch_botwatch(mocker, FakeRun(hangs=True))
    task = asyncio.create_task(_drive.drive(fixture.driver.options))
    while fixture.read_cursor() != 'a3':
        await asyncio.sleep(0.01)
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    assert len(await fixture.store.records('alpha')) == 1
    assert not _drive.is_driving(fixture.state)


@pytest.mark.parametrize(
    ('text', 'match'),
    [
        pytest.param('audience: {}', 'at least one label', id='no-audience'),
        pytest.param('audience: {team: Work}\nskip: \'[\'', 'unterminated', id='skip'),
        pytest.param('audience: {team: Work}\nextra: 1', 'Extra inputs', id='extra'),
        pytest.param('audience: [', 'isn\'t YAML', id='not-yaml'),
    ],
)
def test_read_config__rejects(tmp_path: Path, text: str, match: str) -> None:
    (tmp_path / 'driver.yaml').write_text(text)
    with pytest.raises(ValueError, match=match):
        _drive.read_config(tmp_path)


def test_read_config(tmp_path: Path) -> None:
    (tmp_path / 'driver.yaml').write_text(f'{CONFIG}skip: \'^heartbeat: .*$\'\n')
    config = _drive.read_config(tmp_path)
    assert list(config.audience) == ['team', 'private']
    assert config.skip_pattern is not None
    assert config.skip_pattern.fullmatch('heartbeat: ok')


def test_is_driving(tmp_path: Path) -> None:
    assert not _drive.is_driving(tmp_path)
    (tmp_path / 'driver').write_text('')
    assert not _drive.is_driving(tmp_path)


def test_make_watch_config() -> None:
    config = yaml.safe_load(_drive.make_watch_config(Path('/t/b.jsonl')))
    assert config['quiet_timeout'] == '6h'
    (source,) = config['sources']
    assert (source['type'], source['path'], source['delay']) == (
        'file',
        '/t/b.jsonl',
        '2s',
    )
    turn_end = {'type': 'assistant', 'message.stop_reason': 'end_turn'}
    assert source['include'] == [{**turn_end, 'isSidechain': False}]
    assert source['fields'] == ['uuid', 'timestamp']
