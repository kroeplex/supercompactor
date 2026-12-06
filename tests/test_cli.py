import io
import json
import pytest
from pathlib import Path
from supercompactor import __version__
from supercompactor import _cli
from tests._claude_code import prompt
from tests._claude_code import reply
from tests._claude_code import write_history
from tests._records import make_record


def _run(
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
    *argv: str,
    stdin: str = '',
) -> str:
    monkeypatch.setattr('sys.stdin', io.StringIO(stdin))
    _cli.main(argv)
    return capsys.readouterr().out


def test_main__prints_version(capsys: pytest.CaptureFixture[str]) -> None:
    with pytest.raises(SystemExit) as excinfo:
        _cli.main(['--version'])
    assert excinfo.value.code == 0
    assert capsys.readouterr().out.strip() == __version__


def test_main__append_read_and_snapshot(
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
    store_dir: Path,
) -> None:
    _run(capsys, monkeypatch, 'init', str(store_dir))
    monkeypatch.setenv('SUPERCOMPACTOR_STORE', str(store_dir))
    first = _run(
        capsys,
        monkeypatch,
        'append',
        '--subject',
        'alpha',
        stdin='{"type": "summary", "topic": "notes", "title": "Notes",'
        ' "text": "Drafted.", "audience": "team"}\n\n',
    ).strip()
    second = _run(
        capsys,
        monkeypatch,
        'append',
        stdin=make_record(subject='beta', type='needs_user').to_json() + '\n',
    ).strip()

    lines = _run(capsys, monkeypatch, 'read', '--since', first).splitlines()
    assert [json.loads(line) for line in lines] == [
        {
            'cursor': second,
            'record': json.loads(
                make_record(subject='beta', type='needs_user').to_json()
            ),
        },
    ]
    assert len(_run(capsys, monkeypatch, 'read').splitlines()) == 2
    alpha = _run(capsys, monkeypatch, 'read', '--subject', 'alpha').splitlines()
    assert [json.loads(line)['cursor'] for line in alpha] == [first]

    snapshot = _run(capsys, monkeypatch, 'snapshot', '--subject', 'beta')
    assert snapshot.startswith('# beta\n')
    assert '## Needs the user' in snapshot
    snapshots = json.loads(_run(capsys, monkeypatch, 'snapshot', '--json'))
    assert [snapshot['subject'] for snapshot in snapshots] == ['alpha', 'beta']
    assert _run(capsys, monkeypatch, 'snapshot', '--audience', 'private') == ''


@pytest.mark.parametrize(
    ('stdin', 'message'),
    [
        pytest.param('', 'no records', id='empty'),
        pytest.param('[1]\n', 'line 1: not a JSON object', id='not-an-object'),
        pytest.param('{"subject": "alpha"\n', 'line 1:', id='bad-json'),
        pytest.param(
            '{"subject": "alpha", "type": "summary"}\n', 'line 1: topic:', id='invalid'
        ),
        pytest.param(
            make_record(subject='beta').to_json() + '\n',
            "subject is not 'alpha'",
            id='other-subject',
        ),
    ],
)
def test_main__append__rejects(
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
    store_dir: Path,
    stdin: str,
    message: str,
) -> None:
    _run(capsys, monkeypatch, 'init', str(store_dir))
    with pytest.raises(SystemExit) as excinfo:
        _run(
            capsys,
            monkeypatch,
            'append',
            '--store',
            str(store_dir),
            '--subject',
            'alpha',
            stdin=stdin,
        )
    assert excinfo.value.code == 2
    assert message in capsys.readouterr().err


def test_main__needs_a_store(
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.delenv('SUPERCOMPACTOR_STORE', raising=False)
    with pytest.raises(SystemExit) as excinfo:
        _run(capsys, monkeypatch, 'read')
    assert excinfo.value.code == 2
    assert 'SUPERCOMPACTOR_STORE' in capsys.readouterr().err


def test_main__read__unknown_cursor(
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
    store_dir: Path,
) -> None:
    _run(capsys, monkeypatch, 'init', str(store_dir))
    _run(
        capsys,
        monkeypatch,
        'append',
        '--store',
        str(store_dir),
        stdin=make_record().to_json(),
    )
    with pytest.raises(SystemExit) as excinfo:
        _run(capsys, monkeypatch, 'read', '--store', str(store_dir), '--since', 'nope')
    assert excinfo.value.code == 1


def test_main__claude_code(
    capsys: pytest.CaptureFixture[str],
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    sessions_dir, projects_dir, old, current = write_history(
        tmp_path,
        [prompt('u1', 'Hello'), reply('a1', {'type': 'text', 'text': 'Hi.'})],
    )
    dirs = ('--sessions-dir', str(sessions_dir), '--projects-dir', str(projects_dir))

    assert (
        _run(capsys, monkeypatch, 'claude-code', 'transcript', 'local_1', *dirs)
        == f'{current}\n'
    )
    assert _run(
        capsys, monkeypatch, 'claude-code', 'transcript', 'local_1', '--all', *dirs
    ) == (f'{old}\n{current}\n')
    assert _run(
        capsys, monkeypatch, 'claude-code', 'turns', 'local_1', '--after', 'u1', *dirs
    ) == ('[2026-12-01T12:00:01.000Z] assistant: Hi.\nnext: --after a1\n')
    with pytest.raises(SystemExit) as excinfo:
        _run(capsys, monkeypatch, 'claude-code', 'turns', 'local_9', *dirs)
    assert excinfo.value.code == 1
