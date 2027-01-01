import asyncio
import io
import json
import pytest
import pytest_mock
import subprocess
import sys
from collections.abc import Callable
from collections.abc import Mapping
from datetime import UTC
from datetime import datetime
from pathlib import Path
from supercompactor import GitStore
from supercompactor import __version__
from supercompactor import _cli
from supercompactor import _drive
from supercompactor import _flagging
from supercompactor import _record
from supercompactor import _status
from tests._botwatch import FakeRun
from tests._botwatch import patch_botwatch
from tests._botwatch import wake
from tests._claude_code import prompt
from tests._claude_code import refusal
from tests._claude_code import reply
from tests._claude_code import write_history
from tests._claude_code import write_session
from tests._records import make_clear
from tests._records import make_record
from tests._tokens import BEGIN
from tests._tokens import TOKENS

Run = Callable[..., str]
"""Runs the command with ``argv`` and an optional ``stdin``, returning stdout."""


@pytest.fixture(name='run')
def fixture_run(
    capsys: pytest.CaptureFixture[str],
    mocker: pytest_mock.MockerFixture,
) -> Run:
    def run_command(*argv: str, stdin: str = '') -> str:
        mocker.patch.object(sys, 'stdin', io.StringIO(stdin))
        _cli.main(argv)
        return capsys.readouterr().out

    return run_command


def test_main__prints_version(capsys: pytest.CaptureFixture[str]) -> None:
    with pytest.raises(SystemExit) as excinfo:
        _cli.main(['--version'])
    assert excinfo.value.code == 0
    assert capsys.readouterr().out.strip() == __version__


def test_main__append_read_and_snapshot(
    run: Run,
    monkeypatch: pytest.MonkeyPatch,
    store_dir: Path,
) -> None:
    run('init', str(store_dir))
    monkeypatch.setenv('SUPERCOMPACTOR_STORE', str(store_dir))
    before = datetime.now(UTC).replace(microsecond=0)
    first = run(
        'append',
        '--subject',
        'alpha',
        stdin='{"type": "summary", "topic": "notes", "title": "Notes",'
        ' "text": "Drafted.", "audience": "team"}\n\n',
    ).strip()
    needs = make_record(subject='beta', type='needs_user')
    second = run('append', stdin=needs.to_json() + '\n').strip()

    lines = run('read', '--since', first).splitlines()
    assert [json.loads(line) for line in lines] == [
        {'cursor': second, 'record': json.loads(needs.to_json())},
    ]
    (alpha,) = [
        json.loads(line) for line in run('read', '--subject', 'alpha').splitlines()
    ]
    assert alpha['cursor'] == first
    assert datetime.fromisoformat(alpha['record']['time']) >= before

    snapshot = run('snapshot', '--subject', 'beta')
    assert snapshot.startswith('# beta\n')
    assert '## Needs the user' in snapshot
    snapshots = json.loads(run('snapshot', '--json'))
    assert [snapshot['subject'] for snapshot in snapshots] == ['alpha', 'beta']
    assert run('snapshot', '--audience', 'private') == ''


def test_main__blank(run: Run) -> None:
    token = TOKENS['slack_token']
    assert run('blank', stdin=f'a {token}\nb\n') == 'a [redacted slack_token]\nb\n'


def test_main__read_and_snapshot__blank_tokens(
    run: Run,
    monkeypatch: pytest.MonkeyPatch,
    store_dir: Path,
) -> None:
    run('init', str(store_dir))
    monkeypatch.setenv('SUPERCOMPACTOR_STORE', str(store_dir))
    token = TOKENS['aws_key']
    record = make_record(subject='alpha', text=f'Used {token} to test.')
    run('append', stdin=record.to_json() + '\n')
    outputs = [run('read'), run('snapshot'), run('snapshot', '--json')]
    assert all(token not in output for output in outputs)
    assert all('[redacted aws_key]' in output for output in outputs)
    history = subprocess.run(
        ['git', '-C', str(store_dir), 'log', '-p', '--all'],
        capture_output=True,
        check=True,
        text=True,
    ).stdout
    assert token not in history


def test_main__read__a_bare_key_header_keeps_lines_whole(
    run: Run,
    monkeypatch: pytest.MonkeyPatch,
    store_dir: Path,
) -> None:
    run('init', str(store_dir))
    monkeypatch.setenv('SUPERCOMPACTOR_STORE', str(store_dir))
    record = make_record(subject='alpha', text=f'Printed {BEGIN}')
    run('append', stdin=record.to_json() + '\n')
    (line,) = run('read').splitlines()
    assert json.loads(line)['record']['text'] == 'Printed [redacted private_key]'


def test_main__snapshot__every_branch(run: Run, tmp_path: Path) -> None:
    laptop = tmp_path / 'laptop'
    studio = tmp_path / 'studio'
    run('init', '--branch', 'laptop', str(laptop))
    run('init', '--branch', 'studio', str(studio))
    run(
        'append',
        '--store',
        str(laptop),
        stdin=make_record(time='2026-12-01T10:00:00Z', text='Before.').to_json() + '\n',
    )
    moved = make_record(type='needs_user', time='2026-12-01T11:00:00Z')
    run('append', '--store', str(studio), stdin=moved.to_json() + '\n')
    subprocess.run(
        ['git', '-C', str(laptop), 'fetch', '-q', str(studio), 'studio:studio'],
        check=True,
    )
    (snapshot,) = json.loads(run('snapshot', '--store', str(laptop), '--json'))
    assert snapshot['subject'] == 'alpha'
    assert [topic['state'] for topic in snapshot['topics']] == ['needs_user']
    (entry,) = run('read', '--store', str(laptop), '--branch', 'studio').splitlines()
    assert json.loads(entry)['record']['type'] == 'needs_user'
    subprocess.run(
        [
            'git',
            '-C',
            str(laptop),
            'fetch',
            '-q',
            str(studio),
            'refs/needs/*:refs/needs/*',
        ],
        check=True,
    )
    assert [
        line.split(' ')[0]
        for line in run('needs-refs', '--store', str(laptop)).splitlines()
    ] == [
        'refs/needs/studio',
    ]


@pytest.mark.parametrize(
    ('stdin', 'message'),
    [
        pytest.param('', 'no records', id='empty'),
        pytest.param('[1]\n', 'line 1: not a JSON object', id='not-an-object'),
        pytest.param('{"subject": "alpha"\n', 'line 1:', id='bad-json'),
        pytest.param(
            '{"subject": "alpha", "type": "summary"}\n',
            'line 1: topic:',
            id='invalid',
        ),
        pytest.param(
            make_record(subject='beta').to_json() + '\n',
            "subject is not 'alpha'",
            id='other-subject',
        ),
    ],
)
def test_main__append__rejects(
    run: Run,
    capsys: pytest.CaptureFixture[str],
    store_dir: Path,
    stdin: str,
    message: str,
) -> None:
    run('init', str(store_dir))
    with pytest.raises(SystemExit) as excinfo:
        run('append', '--store', str(store_dir), '--subject', 'alpha', stdin=stdin)
    assert excinfo.value.code == 2
    assert message in capsys.readouterr().err


def test_main__needs_a_store(
    run: Run,
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.delenv('SUPERCOMPACTOR_STORE', raising=False)
    with pytest.raises(SystemExit) as excinfo:
        run('read')
    assert excinfo.value.code == 2
    assert 'SUPERCOMPACTOR_STORE' in capsys.readouterr().err


@pytest.mark.parametrize(
    'argv',
    [
        pytest.param(('read', '--since', 'nope'), id='unknown-cursor'),
        pytest.param(('read', '--store', 'missing'), id='not-a-store'),
    ],
)
def test_main__store_failures_exit_1(
    run: Run,
    capsys: pytest.CaptureFixture[str],
    store_dir: Path,
    argv: tuple[str, ...],
) -> None:
    run('init', str(store_dir))
    run('append', '--store', str(store_dir), stdin=make_record().to_json())
    with pytest.raises(SystemExit) as excinfo:
        run(*argv, *(() if '--store' in argv else ('--store', str(store_dir))))
    assert excinfo.value.code == 1
    assert capsys.readouterr().err.startswith('supercompactor: ')


def test_main__claude_code(run: Run, tmp_path: Path) -> None:
    sessions_dir, projects_dir, old, current = write_history(
        tmp_path,
        [prompt('u1', 'Hello'), reply('a1', {'type': 'text', 'text': 'Hi.'})],
    )
    dirs = ('--sessions-dir', str(sessions_dir), '--projects-dir', str(projects_dir))

    assert run('claude-code', 'transcript', 'local_1', *dirs) == f'{current}\n'
    assert run('claude-code', 'transcript', 'local_1', '--all', *dirs) == (
        f'{old}\n{current}\n'
    )
    assert run('claude-code', 'turns', 'local_1', '--after', 'u1', *dirs) == (
        '--- transcript b ---\n'
        '[2026-12-01T12:00:01.000Z] assistant: Hi.\n'
        'next: --after a1\n'
    )
    window = ('--from', '2026-12-01T00:00:00Z', '--until', '2026-12-02T00:00:00Z')
    assert run(
        'claude-code', 'turns', 'local_1', *window, '--max-chars', '1', *dirs
    ) == (
        '--- transcript b ---\n'
        '[2026-12-01T12:00:00.000Z] user: Hello\n'
        '[--max-chars reached; more to read]\n'
        'next: --after u1\n'
    )
    continued = ('--after', 'u1', *window, '--max-chars', '1')
    assert run('claude-code', 'turns', 'local_1', *continued, *dirs) == (
        '--- transcript b ---\n'
        '[2026-12-01T12:00:01.000Z] assistant: Hi.\n'
        'next: --after a1\n'
    )


@pytest.mark.parametrize(
    'option',
    [('--from', '2026-12-01'), ('--from', 'soon'), ('--max-chars', '0')],
)
def test_main__claude_code__turns__bad_window(
    run: Run, option: tuple[str, str]
) -> None:
    with pytest.raises(SystemExit) as excinfo:
        run('claude-code', 'turns', 'local_1', *option)
    assert excinfo.value.code == 2


@pytest.mark.parametrize(
    ('session_id', 'status'),
    [
        pytest.param('local_9', 1, id='unknown'),
        pytest.param('../x', 2, id='malformed'),
    ],
)
def test_main__claude_code__bad_session(
    run: Run,
    tmp_path: Path,
    session_id: str,
    status: int,
) -> None:
    sessions_dir, projects_dir, _, _ = write_history(tmp_path, [])
    dirs = ('--sessions-dir', str(sessions_dir), '--projects-dir', str(projects_dir))
    with pytest.raises(SystemExit) as excinfo:
        run('claude-code', 'turns', session_id, *dirs)
    assert excinfo.value.code == status


@pytest.mark.parametrize(
    ('runs', 'expected'),
    [
        pytest.param([FakeRun()], (b'', 0), id='quiet-timeout'),
        pytest.param([FakeRun(status=143)], (b'', 143), id='replaced'),
        pytest.param([FakeRun(status=-9)], (b'', 137), id='killed'),
        pytest.param(
            [FakeRun(status=2, output=wake(7).output)],
            (wake(7).output, 2),
            id='error',
        ),
        pytest.param([wake(7), wake(9)], (wake(9).output, 0), id='skip-then-wake'),
    ],
)
def test_main__claude_code__wait(
    capsysbinary: pytest.CaptureFixture[bytes],
    mocker: pytest_mock.MockerFixture,
    tmp_path: Path,
    runs: list[FakeRun],
    expected: tuple[bytes, int],
) -> None:
    sessions_dir, projects_dir, _, _ = write_history(
        tmp_path,
        [
            prompt('u1', 'Watch the deploy'),
            reply('a1', {'type': 'text', 'text': 'Watching it.'}),
            reply('a2', {'type': 'text', 'text': 'heartbeat: still waiting'}),
        ],
    )
    state = tmp_path / 'state'
    state.mkdir()
    (state / 'cursor').write_text('a1\n')
    patch_botwatch(mocker, *runs)
    try:
        _cli.main(
            [
                'claude-code',
                'wait',
                'local_1',
                '--state',
                str(state),
                '--skip',
                '^heartbeat: .*$',
                '--sessions-dir',
                str(sessions_dir),
                '--projects-dir',
                str(projects_dir),
            ]
        )
    except SystemExit as error:
        code = error.code
    else:
        code = 0
    assert (capsysbinary.readouterr().out, code) == expected


def test_main__claude_code__wait__stale(
    capsys: pytest.CaptureFixture[str], tmp_path: Path
) -> None:
    sessions_dir, projects_dir, old, current = write_history(tmp_path, [])
    state = tmp_path / 'state'
    state.mkdir()
    (state / 'watch.yaml').write_text(f'sources: [{{type: file, path: {old}}}]\n')
    with pytest.raises(SystemExit) as excinfo:
        _cli.main(
            [
                'claude-code',
                'wait',
                'local_1',
                '--state',
                str(state),
                '--sessions-dir',
                str(sessions_dir),
                '--projects-dir',
                str(projects_dir),
            ]
        )
    assert excinfo.value.code == 75
    assert capsys.readouterr().err.endswith(f're-arm on {current}\n')


def test_main__claude_code__wait__bad_skip(run: Run, tmp_path: Path) -> None:
    with pytest.raises(SystemExit) as excinfo:
        run('claude-code', 'wait', 'local_1', '--state', str(tmp_path), '--skip', '(')
    assert excinfo.value.code == 2


def test_main__status(run: Run, store_dir: Path, tmp_path: Path) -> None:
    run('init', str(store_dir))
    run('append', '--store', str(store_dir), stdin=make_record().to_json())
    run(
        'append',
        '--store',
        str(store_dir),
        stdin=make_record(subject='beta').to_json(),
    )
    states = tmp_path / 'states'
    (states / 'alpha').mkdir(parents=True)
    status = ('status', '--store', str(store_dir), '--states', str(states))
    shown = json.loads(run(*status, '--json'))
    assert [(item['subject'], item['state']) for item in shown] == [
        ('alpha', 'stopped'),
    ]
    shown = json.loads(run(*status, '--all', '--json'))
    assert [(item['subject'], item['state']) for item in shown] == [
        ('alpha', 'stopped'),
        ('beta', 'unknown'),
    ]
    assert run(*status).startswith('subject')


@pytest.mark.parametrize(
    ('argv', 'roll_at'),
    [
        pytest.param((), 200_000, id='default'),
        pytest.param(('--roll-at', '150k'), 150_000, id='thousands'),
        pytest.param(('--roll-at', '1M'), 1_000_000, id='millions'),
        pytest.param(('--roll-at', '150000'), 150_000, id='plain'),
    ],
)
def test_main__status__roll_at(
    run: Run,
    store_dir: Path,
    mocker: pytest_mock.MockerFixture,
    argv: tuple[str, ...],
    roll_at: int,
) -> None:
    run('init', str(store_dir))
    check = mocker.patch.object(_status, 'check', return_value=[])
    run('status', '--store', str(store_dir), '--states', str(store_dir), *argv)
    options: _status.Options = check.call_args.args[2]
    assert options.roll_at == roll_at


@pytest.mark.parametrize(
    'argv',
    [
        pytest.param(('--stale', '15'), id='no-unit'),
        pytest.param(('--stale', 'soon'), id='not-a-duration'),
        pytest.param(('--roll-at', '0'), id='no-tokens'),
        pytest.param(('--roll-at', '1.5m'), id='fractional-tokens'),
        pytest.param(('--roll-at', '200t'), id='not-a-token-count'),
        pytest.param(('--states', '/nonexistent'), id='missing-states'),
        pytest.param(('--subject', 'alpha', '--all'), id='subject-and-all'),
    ],
)
def test_main__status__bad_arguments(
    run: Run,
    store_dir: Path,
    argv: tuple[str, ...],
) -> None:
    run('init', str(store_dir))
    with pytest.raises(SystemExit) as excinfo:
        run('status', '--store', str(store_dir), '--states', str(store_dir), *argv)
    assert excinfo.value.code == 2


async def _flag(store_dir: Path, state: _record.ContaminationState) -> None:
    store = await GitStore.init(store_dir)
    refused = _record.Evidence(
        message='r1', time='2026-12-01T12:00:00Z', transcript='a'
    )
    await store.append(
        [_flagging.make_record('alpha', 'local_1', state, [refused], 'team')]
    )


def _read_flags(run: Run, store_dir: Path) -> list[tuple[object, object]]:
    lines = run('read', '--store', str(store_dir)).splitlines()
    records = [json.loads(line)['record'] for line in lines]
    return [(record['state'], record.get('by')) for record in records]


def test_main__flag_list(run: Run, store_dir: Path) -> None:
    asyncio.run(_flag(store_dir, 'contaminated'))
    listing = ('flag', 'list', '--store', str(store_dir))
    (flag,) = json.loads(run(*listing, '--json'))
    assert {key: flag[key] for key in ('subject', 'session', 'state', 'held')} == {
        'subject': 'alpha',
        'session': 'local_1',
        'state': 'flagged',
        'held': False,
    }
    assert (flag['holds'], [entry['state'] for entry in flag['history']]) == (
        [],
        ['flagged'],
    )
    assert 'reason' not in flag
    assert run(*listing) == (
        'alpha: local_1: flagged, 1 stopped, the first at 2026-12-01T12:00:00Z\n'
    )


def test_main__flag_list__keeps_its_fields(run: Run, store_dir: Path) -> None:
    asyncio.run(_flag(store_dir, 'contaminated'))
    (flag,) = json.loads(run('flag', 'list', '--store', str(store_dir), '--json'))
    assert list(flag) == [
        'subject',
        'state',
        'session',
        'first',
        'last',
        'count',
        'since',
        'held',
        'transcripts',
        'holds',
        'history',
    ]
    assert list(flag['history'][0]) == ['time', 'state', 'by']


_LEGACY_FLAG = {
    'time': '2026-12-01T12:00:00Z',
    'subject': 'alpha',
    'type': 'flagged',
    'topic': 'flagged_local_1',
    'title': 'Stopped by the model\'s safeguards',
    'text': 'A reply was stopped.',
    'audience': 'team',
    'session': 'local_1',
    'state': 'flagged',
    'refusals': [{'message': 'r1', 'time': '2026-12-01T12:00:00Z', 'transcript': 'a'}],
}


def test_main__flag_clear__clears_a_mark_stored_as_flagged(
    run: Run, store_dir: Path
) -> None:
    _commit_log(store_dir, _LEGACY_FLAG)
    run(
        'flag',
        'clear',
        '--store',
        str(store_dir),
        '--subject',
        'alpha',
        '--session',
        'local_1',
        '--by',
        'karl',
    )
    (mark,) = json.loads(
        run('contamination', 'list', '--store', str(store_dir), '--json')
    )
    assert (mark['state'], [entry['state'] for entry in mark['history']]) == (
        'cleared',
        ['contaminated', 'cleared'],
    )
    stored = [
        json.loads(line)
        for line in (store_dir / 'alpha' / 'log.jsonl').read_text().splitlines()
    ]
    assert [(record['type'], record['topic']) for record in stored] == [
        ('flagged', 'flagged_local_1'),
        ('contaminated', 'contaminated_refusal_local_1'),
    ]


def test_main__contamination_list(run: Run, store_dir: Path) -> None:
    asyncio.run(_flag(store_dir, 'contaminated'))
    (mark,) = json.loads(
        run('contamination', 'list', '--store', str(store_dir), '--json')
    )
    assert {key: mark[key] for key in ('state', 'reason', 'label', 'evidence')} == {
        'state': 'contaminated',
        'reason': 'refusal',
        'label': 'Stopped by the model\'s safeguards',
        'evidence': [
            {
                'message': 'r1',
                'time': '2026-12-01T12:00:00Z',
                'transcript': 'a',
                'kind': 'reply',
            }
        ],
    }
    assert [entry['state'] for entry in mark['history']] == ['contaminated']


def _commit_log(store_dir: Path, *records: Mapping[str, object]) -> None:
    """Commit ``records`` as ``alpha``'s log, as another program would."""
    asyncio.run(GitStore.init(store_dir))
    (store_dir / 'alpha').mkdir()
    (store_dir / 'alpha' / 'log.jsonl').write_text(
        ''.join(f'{json.dumps(record)}\n' for record in records)
    )
    for args in (
        ('add', '-f', 'alpha'),
        ('-c', 'commit.gpgsign=false', 'commit', '-qm', 'x'),
    ):
        subprocess.run(['git', '-C', str(store_dir), *args], check=True)


def test_main__contamination_list__shows_an_unreadable_mark_as_held(
    run: Run, store_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv(_flagging.ENFORCE_VARIABLE, '2026-12-01T00:00:00Z')
    _commit_log(store_dir, {**_LEGACY_FLAG, 'state': 'quarantined'})
    listing = ('contamination', 'list', '--store', str(store_dir), '--json')
    (mark,) = json.loads(run(*listing))
    assert (mark['session'], mark['held'], mark['unreadable']) == (
        'local_1',
        True,
        True,
    )
    assert ': contaminated, held, can\'t be read, 1 stopped' in run(*listing[:-1])
    command = ('contamination', 'clear', '--store', str(store_dir))
    run(*command, '--subject', 'alpha', '--session', 'local_1', '--by', 'portal')
    (mark,) = json.loads(run(*listing))
    assert (mark['state'], mark['held'], mark['unreadable']) == (
        'cleared',
        False,
        False,
    )


@pytest.mark.parametrize('field', ['message', 'time', 'transcript', 'note'])
def test_main__contamination_clear__with_half_a_character(
    run: Run, store_dir: Path, field: str
) -> None:
    stop = {'message': 'r1', 'time': '2026-12-01T12:01:00Z', 'transcript': 'a'}
    _commit_log(store_dir, {**_LEGACY_FLAG, 'refusals': [{**stop, field: 'x\ud83d'}]})
    command = ('contamination', 'clear', '--store', str(store_dir))
    run(*command, '--subject', 'alpha', '--session', 'local_1', '--by', 'portal')
    (mark,) = json.loads(
        run('contamination', 'list', '--store', str(store_dir), '--json')
    )
    assert mark['state'] == 'cleared'
    assert mark['evidence'][0][field] == 'x\ufffd'


def test_main__contamination_list__fails_on_a_mark_without_a_session(
    run: Run, store_dir: Path
) -> None:
    flag = {key: value for key, value in _LEGACY_FLAG.items() if key != 'session'}
    _commit_log(store_dir, flag)
    with pytest.raises(SystemExit) as excinfo:
        run('contamination', 'list', '--store', str(store_dir), '--json')
    assert excinfo.value.code == 1


@pytest.mark.parametrize(
    ('decision', 'state'), [('clear', 'cleared'), ('hold', 'looks_clean')]
)
def test_main__flag_decide(
    run: Run, store_dir: Path, decision: str, state: str
) -> None:
    asyncio.run(_flag(store_dir, 'looks_clean'))
    command = ('flag', decision, '--store', str(store_dir), '--subject', 'alpha')
    run(*command, '--session', 'local_1', '--by', 'portal')
    assert _read_flags(run, store_dir) == [('looks_clean', None), (state, 'portal')]


def test_main__flag_scan(
    run: Run, tmp_path: Path, store_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    sessions_dir, projects_dir, _, _ = write_history(
        tmp_path, [prompt('u1', 'Go'), refusal('r1')]
    )
    run('init', str(store_dir))
    monkeypatch.setenv(_flagging.ENFORCE_VARIABLE, '2026-12-01T00:00:00Z')
    scan = (
        *('flag', 'scan', '--store', str(store_dir), '--subject', 'alpha'),
        *('--session', 'local_1', '--sessions-dir', str(sessions_dir)),
        *('--projects-dir', str(projects_dir)),
    )
    assert run(*scan)
    assert not run(*scan)
    records = [
        json.loads(line)['record']
        for line in run('read', '--store', str(store_dir)).splitlines()
    ]
    assert sorted((record['type'], record['audience']) for record in records) == [
        ('contaminated', 'private'),
        ('holding', 'private'),
    ]
    (flag,) = json.loads(run('flag', 'list', '--store', str(store_dir), '--json'))
    assert (flag['subject'], flag['held']) == ('alpha', True)


def test_main__flag_scan__of_a_session_not_here(
    run: Run, tmp_path: Path, store_dir: Path
) -> None:
    run('init', str(store_dir))
    scan = (
        *('flag', 'scan', '--store', str(store_dir), '--subject', 'alpha'),
        *('--session', 'local_gone', '--sessions-dir', str(tmp_path)),
        *('--projects-dir', str(tmp_path)),
    )
    assert not run(*scan)
    assert not run('read', '--store', str(store_dir))


def test_main__flag_scan__with_a_broken_session_record(
    run: Run, tmp_path: Path, store_dir: Path
) -> None:
    """The session may be here, with a stop."""
    run('init', str(store_dir))
    write_session(tmp_path, 'account', sessionId='local_1').write_text('{')
    scan = (
        *('flag', 'scan', '--store', str(store_dir), '--subject', 'alpha'),
        *('--session', 'local_1', '--sessions-dir', str(tmp_path)),
    )
    with pytest.raises(SystemExit):
        run(*scan)


def test_main__flag_hold__with_a_bad_switch_on(
    run: Run, store_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    asyncio.run(_flag(store_dir, 'contaminated'))
    monkeypatch.setenv(_flagging.ENFORCE_VARIABLE, 'soon')
    command = ('flag', 'hold', '--store', str(store_dir), '--subject', 'alpha')
    run(*command, '--session', 'local_1', '--by', 'portal')
    assert _read_flags(run, store_dir) == [
        ('contaminated', None),
        ('contaminated', 'portal'),
    ]


def test_main__flag_clear__since(run: Run, store_dir: Path) -> None:
    asyncio.run(_flag(store_dir, 'contaminated'))
    (flag,) = json.loads(run('flag', 'list', '--store', str(store_dir), '--json'))
    command = ('flag', 'clear', '--store', str(store_dir), '--subject', 'alpha')
    run(*command, '--session', 'local_1', '--by', 'portal', '--since', flag['since'])
    assert _read_flags(run, store_dir) == [
        ('contaminated', None),
        ('cleared', 'portal'),
    ]


@pytest.mark.parametrize(
    ('state', 'args', 'code', 'message'),
    [
        ('contaminated', (), 2, 'run this in a terminal'),
        ('cleared', ('--by', 'portal'), 1, 'no standing flag'),
        (
            'contaminated',
            ('--by', 'portal', '--session', 'local_2'),
            1,
            'no standing flag',
        ),
        (
            'contaminated',
            ('--by', 'portal', '--since', '2026-01-01T00:00:00Z'),
            1,
            'has changed since',
        ),
    ],
)
def test_main__flag_clear__refuses(
    *,
    run: Run,
    capsys: pytest.CaptureFixture[str],
    store_dir: Path,
    state: _record.ContaminationState,
    args: tuple[str, ...],
    code: int,
    message: str,
) -> None:
    asyncio.run(_flag(store_dir, state))
    session = () if '--session' in args else ('--session', 'local_1')
    with pytest.raises(SystemExit) as excinfo:
        run(
            'flag',
            'clear',
            '--store',
            str(store_dir),
            '--subject',
            'alpha',
            *session,
            *args,
        )
    assert excinfo.value.code == code
    assert message in capsys.readouterr().err


def test_main__claude_code__turns__holds_a_flagged_session(
    run: Run, tmp_path: Path, store_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv('SUPERCOMPACTOR_STORE', raising=False)
    turns = [
        {**entry, 'timestamp': f'2026-12-01T12:{minute:02d}:00.000Z'}
        for minute, entry in enumerate(
            [
                *(
                    entry
                    for number in range(1, 6)
                    for entry in (
                        prompt(f'u{number}', f'Step {number}'),
                        reply(f'a{number}', {'type': 'text', 'text': f'Did {number}.'}),
                    )
                ),
                prompt('u6', 'Step 6'),
                refusal('r1'),
            ]
        )
    ]
    sessions_dir, projects_dir, _, _ = write_history(tmp_path, turns)
    dirs = ('--sessions-dir', str(sessions_dir), '--projects-dir', str(projects_dir))
    since = ('--from', '2026-12-01T00:00:00Z')
    assert 'Step 6' in run('claude-code', 'turns', 'local_1', *since, *dirs)
    monkeypatch.setenv(_flagging.ENFORCE_VARIABLE, '2026-12-01T12:00:00Z')
    assert run('claude-code', 'turns', 'local_1', *since, *dirs) == (
        '[flagged: stopped at 2026-12-01T12:11:00+00:00; nothing of this session is'
        ' printed until a person clears the flag]\n'
    )
    asyncio.run(_flag(store_dir, 'contaminated'))
    store = GitStore(store_dir)
    (flag,) = asyncio.run(store.records('alpha'))
    cleared = make_clear(flag, datetime(2026, 12, 1, 12, 9, 30, tzinfo=UTC))
    asyncio.run(store.append([cleared]))
    store_args = ('--store', str(store_dir), '--subject', 'alpha')
    after = run('claude-code', 'turns', 'local_1', *since, *store_args, *dirs)
    assert 'Step 6' in after
    assert 'Step 5' not in after
    assert '[flagged' not in after


def test_main__status__blanks(
    run: Run, store_dir: Path, mocker: pytest_mock.MockerFixture
) -> None:
    run('init', str(store_dir))
    token = TOKENS['npm_token']
    mocker.patch.object(_status, 'check', return_value=[])
    mocker.patch.object(_status, 'to_json', return_value=[{'open_step': token}])
    mocker.patch.object(_status, 'render_text', return_value=f'step: {token}\n')
    status = ('status', '--store', str(store_dir), '--states', str(store_dir))
    assert run(*status) == 'step: [redacted npm_token]\n'
    assert json.loads(run(*status, '--json')) == [{'open_step': '[redacted npm_token]'}]


def test_main__claude_code_drive(
    run: Run, mocker: pytest_mock.MockerFixture, store_dir: Path, tmp_path: Path
) -> None:
    run('init', str(store_dir))
    drive = mocker.patch.object(_drive, 'drive', autospec=True)
    command = ('claude-code', 'drive', '--store', str(store_dir))
    run(*command, '--states', str(tmp_path))
    (options,), _ = drive.call_args
    assert options.states == tmp_path.resolve()
    assert (options.backoff_seconds, options.max_backoff_seconds) == (30, 3600)
    delays = ('--retry-delay', '1s', '--max-retry-delay', '5m')
    run(*command, '--states', str(tmp_path), *delays)
    (options,), _ = drive.call_args
    assert (options.backoff_seconds, options.max_backoff_seconds) == (1, 300)
    # Without a wait, drive would call as fast as it can while the account fails.
    for option in ('--retry-delay', '--max-retry-delay'):
        with pytest.raises(SystemExit):
            run(*command, '--states', str(tmp_path), option, '0s')


def test_main__claude_code_stops(run: Run, tmp_path: Path) -> None:
    sessions_dir, projects_dir, _, _ = write_history(
        tmp_path, [prompt('u1', 'Go'), refusal('r1'), prompt('u2', 'Then')]
    )
    dirs = ('--sessions-dir', str(sessions_dir), '--projects-dir', str(projects_dir))
    assert json.loads(run('claude-code', 'stops', 'local_1', '--last', '1', *dirs)) == {
        'turns': [{'stops': [], 'replied': False, 'ended': False}],
        'delegated': [],
    }
    assert json.loads(run('claude-code', 'stops', 'local_1', *dirs))['turns'] == [
        {'stops': ['r1'], 'replied': True, 'ended': True},
        {'stops': [], 'replied': False, 'ended': False},
    ]
