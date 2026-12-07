import pytest
import pytest_mock
from datetime import UTC
from datetime import datetime
from datetime import timedelta
from pathlib import Path
from supercompactor import GitStore
from supercompactor import _status
from tests._claude_code import prompt
from tests._claude_code import reply
from tests._claude_code import write_session
from tests._claude_code import write_transcript
from tests._records import make_record

_NOW = datetime(2026, 12, 1, 13, tzinfo=UTC)


def _turn(uuid: str, timestamp: str) -> list[dict[str, object]]:
    return [
        {**prompt(f'p{uuid}', 'Go'), 'timestamp': timestamp},
        {**reply(uuid, {'type': 'text', 'text': 'Done.'}), 'timestamp': timestamp},
    ]


def _write_state(states: Path, subject: str, **files: str) -> Path:
    state_dir = states / subject
    state_dir.mkdir(parents=True)
    (state_dir / 'watch.yaml').write_text('sources: []\n')
    for name, value in files.items():
        (state_dir / name).write_text(f'{value}\n')
    return state_dir


@pytest.fixture(name='options')
def fixture_options(tmp_path: Path) -> _status.Options:
    sessions_dir = tmp_path / 'sessions'
    projects_dir = tmp_path / 'projects'
    write_session(sessions_dir, 'account', sessionId='local_1', cliSessionId='t1')
    write_transcript(
        projects_dir,
        't1',
        [*_turn('a1', '2026-12-01T12:00:00Z'), *_turn('a2', '2026-12-01T12:40:00Z')],
    )
    return _status.Options(
        stale=timedelta(minutes=15),
        now=_NOW,
        sessions_dir=sessions_dir,
        projects_dir=projects_dir,
    )


@pytest.mark.parametrize(
    ('cursor', 'watching', 'state'),
    [
        pytest.param('a2', True, 'ok', id='caught-up'),
        pytest.param('a1', True, 'behind', id='behind'),
        pytest.param('a2', False, 'stopped', id='stopped'),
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
        session='local_1',
        summarizer='local_9',
        cursor=cursor,
    )
    watched = frozenset({(state_dir / 'watch.yaml').resolve()} if watching else ())
    status = await _status.check_subject(store, 'alpha', state_dir, watched, options)
    assert status.state == state
    assert status.watching is watching
    assert (status.session, status.summarizer) == ('local_1', 'local_9')
    assert status.last_turn_end == datetime(2026, 12, 1, 12, 40, tzinfo=UTC)
    assert status.last_record == datetime(2026, 12, 1, 12, tzinfo=UTC)
    assert status.note is None


async def test_check_subject__a_recent_unread_turn_isn_t_behind_yet(
    tmp_path: Path,
    options: _status.Options,
) -> None:
    store = await GitStore.init(tmp_path / 'store')
    state_dir = _write_state(
        tmp_path / 'states', 'alpha', session='local_1', cursor='a1'
    )
    watched = frozenset({(state_dir / 'watch.yaml').resolve()})
    later = _status.Options(
        **{**vars(options), 'now': datetime(2026, 12, 1, 12, 50, tzinfo=UTC)}
    )
    status = await _status.check_subject(store, 'alpha', state_dir, watched, later)
    assert status.state == 'ok'


@pytest.mark.parametrize(
    ('files', 'note'),
    [
        pytest.param({}, 'no session file', id='no-session'),
        pytest.param(
            {'session': 'local_7'}, 'no readable session record', id='unknown-session'
        ),
        pytest.param(
            {'session': 'local_1', 'cursor': 'gone'},
            'cursor not found',
            id='lost-cursor',
        ),
    ],
)
async def test_check_subject__unknown(
    tmp_path: Path,
    options: _status.Options,
    files: dict[str, str],
    note: str,
) -> None:
    store = await GitStore.init(tmp_path / 'store')
    state_dir = _write_state(tmp_path / 'states', 'alpha', **files)
    watched = frozenset({(state_dir / 'watch.yaml').resolve()})
    status = await _status.check_subject(store, 'alpha', state_dir, watched, options)
    assert status.note is not None and note in status.note
    assert status.state == ('behind' if files.get('cursor') == 'gone' else 'unknown')


async def test_check__subjects_from_the_store_and_the_states(
    tmp_path: Path,
    options: _status.Options,
    mocker: pytest_mock.MockerFixture,
) -> None:
    store = await GitStore.init(tmp_path / 'store')
    await store.append([make_record(subject='beta')])
    states = tmp_path / 'states'
    _write_state(states, 'alpha', session='local_1', cursor='a2')
    mocker.patch.object(_status, 'find_watched_configs', return_value=frozenset())
    statuses = await _status.check(store, states, options)
    assert [(status.subject, status.state) for status in statuses] == [
        ('alpha', 'stopped'),
        ('beta', 'unknown'),
    ]
    assert statuses[1].note == 'no state directory'
    assert _status.to_json(statuses)[1] == {
        'subject': 'beta',
        'state': 'unknown',
        'watching': None,
        'session': None,
        'summarizer': None,
        'last_turn_end': None,
        'cursor_at': None,
        'last_record': '2026-12-01T12:00:00Z',
        'note': 'no state directory',
    }
    rows = [line.split('  ') for line in _status.render_text(statuses).splitlines()]
    assert [[cell.strip() for cell in row if cell.strip()] for row in rows[:3]] == [
        ['subject', 'state', 'watching', 'last turn end', 'cursor at', 'last record'],
        ['alpha', 'stopped', 'no', '12-01 12:40Z', '12-01 12:40Z', '-'],
        ['beta', 'unknown', '?', '-', '-', '12-01 12:00Z'],
    ]


@pytest.mark.parametrize(
    ('command', 'config'),
    [
        pytest.param(
            '/venv/bin/python /venv/bin/botwatch run --config /s/a/watch.yaml --state x',
            '/s/a/watch.yaml',
            id='script',
        ),
        pytest.param(
            'python -I -m botwatch --config=/s/b/watch.yaml',
            '/s/b/watch.yaml',
            id='module',
        ),
        pytest.param(
            '/bin/bash -c -l eval botwatch run --config /s/c/watch.yaml',
            None,
            id='shell',
        ),
        pytest.param('vim /s/a/watch.yaml', None, id='editor'),
    ],
)
def test__parse_command(command: str, config: str | None) -> None:
    assert _status._parse_command(command) == config  # pylint: disable=protected-access


async def test_find_watched_configs(mocker: pytest_mock.MockerFixture) -> None:
    ps = (
        '  11 /venv/bin/python /venv/bin/botwatch run --config /s/a/watch.yaml\n'
        '  12 /venv/bin/python /venv/bin/botwatch run --config watch.yaml\n'
        '  13 /venv/bin/python /venv/bin/botwatch run --config gone.yaml\n'
        '  14 /bin/bash -c sleep 1\n'
    )
    lsof = 'p12\nfcwd\nn/s/b\n'
    run = mocker.patch.object(_status, '_run', side_effect=[ps, lsof])
    assert await _status.find_watched_configs() == {
        Path('/s/a/watch.yaml').resolve(),
        Path('/s/b/watch.yaml').resolve(),
    }
    assert run.call_args_list[1].args[-1] == '12,13'
