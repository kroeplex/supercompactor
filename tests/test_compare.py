import json
import pytest
import re
import shlex
import sys
from pathlib import Path
from supercompactor import GitStore
from tests import compare
from tests._claude_code import prompt
from tests._claude_code import reply
from tests._claude_code import write_history
from tests._records import make_record

_SECRET = 'the launch is on Tuesday'


@pytest.mark.parametrize(
    ('old', 'new', 'places'),
    [
        ('{"a": 1, "b": [2]}', '{"b":[2],"a":1}', []),
        ('{"a": {"b": [1, 2]}}', '{"a": {"b": [1, 3]}}', ['$.a.b[1]']),
        ('{"a": 1}', '{"a": true}', ['$.a']),
        ('{"a": 1}', '{"b": 1}', ['$.a is missing', '$.b is new']),
        ('[1, 2]', '[1]', ['$ has 1 items, not 2']),
        ('{"Ship it!": 1}', '{"Ship it!": 2}', ['$.[a key]']),
        ('{"a": 1}\n{"b": 2}\n', '{"a": 1}\n{"b": 3}\n', ['line 2: $.b']),
        ('{"a": 1}\n{"b": 2}\n', '{"a":1}\n{"b":2}\n', []),
        ('one\ntwo\n', 'one\n2\nthree\n', ['3 lines, not 2', 'line 2']),
        ('one\n', 'one', ['the line endings']),
    ],
)
def test_find_differences(old: str, new: str, places: list[str]) -> None:
    assert sorted(compare.find_differences(old.encode(), new.encode())) == places


def test_find_differences__quotes_only_when_asked() -> None:
    old, new = (json.dumps({'text': text}).encode() for text in (_SECRET, 'other'))
    assert compare.find_differences(old, new) == ['$.text']
    assert compare.find_differences(old, new, show=True) == [
        f'$.text: \'{_SECRET}\' -> \'other\''
    ]


def test_answer() -> None:
    window = (
        '[2026-12-01T12:00:00.000Z] user: Go\n'
        '[2026-12-01T12:00:01.000Z] assistant: See\n'
        'at 2026-12-01T12:00:09.000Z'
    )
    text = f'- `team`: Everyone\n\n{json.dumps(window)}\n'
    (record,) = _get_records(compare.answer(text))
    assert record['last'] == '2026-12-01T12:00:01.000Z'
    assert record['audience'] == 'team'
    (other,) = _get_records(compare.answer(text.replace('Go', 'Stop')))
    assert other['text'] != record['text']
    assert _get_records(compare.answer(f'{json.dumps('')}\n')) == []


def _get_records(answer: dict[str, compare.Json]) -> list[dict[str, compare.Json]]:
    records = answer['records']
    assert isinstance(records, list)
    return [record for record in records if isinstance(record, dict)]


async def _make_arguments(tmp_path: Path, store_dir: Path) -> list[str]:
    """Two subjects on the same session, and the options that name what they're in."""
    entries = [
        entry
        for i in range(4)
        for entry in (
            prompt(f'p{i}', f'Say when: {_SECRET}'),
            reply(f'a{i}', {'type': 'text', 'text': f'{_SECRET}, {i}'}),
        )
    ]
    sessions_dir, projects_dir, _, _ = write_history(tmp_path, entries)
    store = await GitStore.init(store_dir)
    await store.append([make_record(), make_record(subject='beta')])
    for name in ('alpha', 'beta'):
        state = tmp_path / 'states' / name
        state.mkdir(parents=True)
        (state / 'session').write_text('local_1\n')
        (state / 'cursor').write_text('a1\n')
        (state / 'driver.yaml').write_text('audience: {team: Everyone}\n')
    botwatch = tmp_path / 'botwatch'
    botwatch.write_text('#!/bin/sh\nexec sleep 60\n')
    botwatch.chmod(0o755)
    return [
        f'--store={store_dir}',
        f'--states={tmp_path / 'states'}',
        f'--sessions-dir={sessions_dir}',
        f'--projects-dir={projects_dir}',
        f'--botwatch={botwatch}',
    ]


def _make_altered(tmp_path: Path, change: str) -> str:
    """The command of a version with one thing changed."""
    path = tmp_path / 'altered.py'
    path.write_text(
        'from supercompactor import _cli\n'
        'from supercompactor.claude_code import _turns\n'
        f'{change}\n'
        '_cli.main()\n'
    )
    return shlex.join([sys.executable, str(path)])


_CURRENT = shlex.join([sys.executable, '-m', 'supercompactor'])


@pytest.mark.timeout(120)
async def test_main__finds_a_version_the_same_as_itself(
    tmp_path: Path, store_dir: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    arguments = await _make_arguments(tmp_path, store_dir)
    before = compare.list_files(tmp_path)
    assert compare.main([_CURRENT, _CURRENT, *arguments]) == 0
    assert compare.list_files(tmp_path) == before
    report = capsys.readouterr().out
    assert 'DIFFERS' not in report
    for command in ('status', 'claude-code turns (beta)', 'claude-code drive'):
        assert f'same    {command}: ' in report


@pytest.mark.timeout(120)
async def test_main__says_where_a_version_differs(
    tmp_path: Path, store_dir: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    arguments = await _make_arguments(tmp_path, store_dir)
    altered = _make_altered(tmp_path, '_turns.TEXT_CHARS = 20')
    only = '--only=transcript|turns$|drive'
    assert compare.main([_CURRENT, altered, *arguments, '--subject=alpha', only]) == 1
    report = capsys.readouterr().out
    assert 'same    claude-code transcript (alpha): ' in report
    assert 'DIFFERS claude-code turns (alpha): ' in report
    assert 'stdout: line 2; line 3; ' in report
    assert 'DIFFERS claude-code drive: ' in report
    (records,) = re.findall('records of alpha: (.*)', report)
    assert '$.text' in records.split('; ')
    assert 'the call\'s alpha/prompt 1: line ' in report
    assert _SECRET[:10] not in report
    assert 'beta' not in report
