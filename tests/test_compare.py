import json
import os
import pytest
import re
import shlex
import subprocess
import sys
import time
from datetime import UTC
from datetime import datetime
from datetime import timedelta
from pathlib import Path
from supercompactor import GitStore
from supercompactor import _flagging
from supercompactor import _record
from tests import _copies
from tests import _differences
from tests import _digesting_model
from tests import compare
from tests._claude_code import prompt
from tests._claude_code import refusal
from tests._claude_code import reply
from tests._claude_code import write_history
from tests._records import make_record

_SECRET = 'the launch is on Tuesday'

_STOPPED = '2026-12-01T12:00:00Z'


@pytest.mark.parametrize(
    ('old', 'new', 'places'),
    [
        ('{"a": 1, "b": [2]}', '{"b":[2],"a":1}', []),
        ('{"a": {"b": [1, 2]}}', '{"a": {"b": [1, 3]}}', ['$.a.b[1]']),
        ('{"a": 1}', '{"a": true}', ['$.a']),
        ('{"a": 1}', '{"a": 1.0}', ['$.a']),
        ('{"a": "\ufffd"}', '{"a": "\udcff"}', ['$.a']),
        ('{"a": 1}\n{"b": 2}\n', '{"a": 1}\n{"b": 2}', ['the newline at the end']),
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
    before, after = (text.encode('utf-8', 'surrogateescape') for text in (old, new))
    found = _differences.find_differences(before, after)
    assert sorted(difference.place for difference in found) == places


def test_find_differences__quotes_only_when_asked() -> None:
    old, new = (json.dumps({'text': text}).encode() for text in (_SECRET, 'other'))
    (hidden,) = _differences.find_differences(old, new)
    assert hidden.place == '$.text'
    (shown,) = _differences.find_differences(old, new, show=True)
    assert shown.place == f'$.text: \'{_SECRET}\' -> \'other\''


def test_answer() -> None:
    window = (
        '[2026-12-01T12:00:00.000Z] user: Go\n'
        '[2026-12-01T12:00:01.000Z] assistant: See\n'
        'at 2026-12-01T12:00:09.000Z'
    )
    text = f'- `team`: Everyone\n\n{json.dumps(window)}\n'
    (record,) = _digesting_model.answer(text)['records']
    assert record['last'] == '2026-12-01T12:00:01.000Z'
    assert record['audience'] == 'team'
    (other,) = _digesting_model.answer(text.replace('Go', 'Stop'))['records']
    assert other['text'] != record['text']
    assert _digesting_model.answer(f'{json.dumps('')}\n') == {'records': []}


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
    stop = _record.Evidence(message='a0', time=_STOPPED, transcript='t1')
    mark = _flagging.make_record('alpha', 'local_1', 'contaminated', [stop], 'team')
    await store.append([make_record(), make_record(subject='beta'), mark])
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
    before = _copies.list_files(tmp_path)
    assert compare.main([_CURRENT, _CURRENT, *arguments]) == 0
    assert _copies.list_files(tmp_path) == before
    report = capsys.readouterr().out
    assert 'DIFFERS' not in report
    for command in ('status', 'claude-code turns (beta)', 'append', 'flag scan'):
        assert f'same    {command}: ' in report
    for command in ('clear', 'hold'):
        assert re.search(
            f'same    contamination {command}: .* bytes, 1 marks\n', report
        )
    assert re.search(
        'same    claude-code drive: .* bytes, 2 windows answered\n', report
    )
    assert 'failed' not in report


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
    (records,) = re.findall('records of alpha/log.jsonl: (.*)', report)
    assert '$.text' in records.split('; ')
    assert 'the call\'s alpha/prompt 1: line ' in report
    assert _SECRET[:10] not in report
    assert 'beta' not in report


def _alter_marks(change: str) -> str:
    """The code to change each mark, a dict, that ``contamination list`` prints."""
    return (
        'from supercompactor import _status\n'
        'to_json = _status.mark_to_json\n'
        'def altered(*args, **kwargs):\n'
        '    mark = to_json(*args, **kwargs)\n'
        f'    {change}\n'
        '    return mark\n'
        '_status.mark_to_json = altered'
    )


def _alter_records(records: str) -> str:
    """The code to append these ``records`` in place of those."""
    return (
        'from supercompactor import GitStore\n'
        'append = GitStore.append\n'
        f'GitStore.append = lambda self, records: append(self, {records})'
    )


@pytest.mark.timeout(60)
async def test_main__allows_a_new_field_only_if_it_s_named(
    tmp_path: Path, store_dir: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    arguments = await _make_arguments(tmp_path, store_dir)
    altered = _make_altered(tmp_path, _alter_marks('mark["digest"] = "1f"'))
    arguments.append('--only=^contamination list --json$')
    assert compare.main([_CURRENT, altered, *arguments]) == 1
    assert 'stdout: $[0].digest is new\n' in capsys.readouterr().out
    allowed = '--new-field=digest'
    assert compare.main([_CURRENT, altered, *arguments, allowed]) == 0
    assert ' bytes, new fields: digest\n' in capsys.readouterr().out
    assert compare.main([altered, _CURRENT, *arguments, allowed]) == 1
    assert 'stdout: $[0].digest is missing\n' in capsys.readouterr().out


@pytest.mark.timeout(60)
async def test_main__says_where_a_record_differs(
    tmp_path: Path, store_dir: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    arguments = await _make_arguments(tmp_path, store_dir)
    altered = _make_altered(
        tmp_path,
        _alter_records('[x.model_copy(update={"title": "T"}) for x in records]'),
    )
    assert compare.main([_CURRENT, altered, *arguments, '--only=^append$']) == 1
    found = 'records of alpha/log.jsonl: line 1: $.title; line 2: $.title\n'
    assert found in capsys.readouterr().out


@pytest.mark.parametrize(
    ('change', 'found'),
    [
        (
            _alter_records('[*records, records[-1]]'),
            'mark 1: records of alpha/log.jsonl: 3 lines, not 2',
        ),
        (
            _alter_records('[x.model_copy(update={"evidence": ()}) for x in records]'),
            'mark 1: stops: 1 of 1 are missing',
        ),
        (
            _alter_marks('assert mark["state"] != "cleared"'),
            'the marks as the version that wrote them reads them: exit status: $: 0 -> 1',
        ),
        (
            _alter_marks('mark["held"] = mark["state"] == "cleared"'),
            'the marks as the version that wrote them reads them: $[0].held',
        ),
        (_alter_marks('del mark["since"]'), 'mark 1: exit status: $: 0 -> 2'),
        (_alter_marks('mark["held"] = False'), 'the marks: $[0].held'),
        (
            _alter_marks('mark["holds"] = []'),
            'the marks: $[0].holds has 0 items, not 1',
        ),
        (
            'from datetime import timedelta\n'
            + _alter_records(
                '[x.model_copy(update={"time": x.time + timedelta(hours=9)})'
                ' for x in records]'
            ),
            'mark 1: records of alpha/log.jsonl: line 1: $.time; line 2: $.time',
        ),
    ],
)
@pytest.mark.timeout(60)
async def test_main__finds_a_wrong_decision(
    tmp_path: Path,
    store_dir: Path,
    capsys: pytest.CaptureFixture[str],
    change: str,
    found: str,
) -> None:
    arguments = await _make_arguments(tmp_path, store_dir)
    altered = _make_altered(tmp_path, change)
    only = '--only=^contamination clear$'
    assert compare.main([_CURRENT, altered, *arguments, only]) == 1
    assert f'          {found}\n' in capsys.readouterr().out


_HOLDS_NOTHING = (
    'from supercompactor import _flagging\n'
    '_flagging._find_earliest = lambda records, local: None'
)


def _alter_holding(history: str, enforce_from: str) -> str:
    """The code to go by these in place of what says whether a session is held."""
    return (
        'from datetime import UTC\n'
        'from datetime import datetime\n'
        'from supercompactor import _flagging\n'
        'is_held = _flagging.is_held\n'
        '_flagging.is_held = lambda history, enforce_from: '
        f'is_held({history}, {enforce_from})'
    )


@pytest.mark.parametrize(
    'case',
    [
        # A person's hold holds nothing.
        (
            'contamination hold',
            _alter_holding(
                '[x.model_copy(update={"by": None}) for x in history]',
                'enforce_from',
            ),
            'the marks as the version that wrote them reads them: $[0].held',
        ),
        # Every stop holds its session, also from before holding was switched on.
        (
            'contamination hold',
            _alter_holding(
                'history',
                'datetime(2000, 1, 1, tzinfo=UTC)',
            ),
            'the marks: $[0].held',
        ),
        ('flag list --json while holding', _HOLDS_NOTHING, 'stdout: $[0].held'),
        ('claude-code turns while holding', _HOLDS_NOTHING, 'stdout: 11 lines, not 1'),
        (
            'claude-code drive while holding',
            _HOLDS_NOTHING,
            'the call\'s alpha/prompt 1: only one version has it',
        ),
    ],
)
@pytest.mark.timeout(120)
async def test_main__finds_a_version_that_holds_the_wrong_sessions(
    tmp_path: Path,
    store_dir: Path,
    capsys: pytest.CaptureFixture[str],
    case: tuple[str, str, str],
) -> None:
    command, change, found = case
    arguments = await _make_arguments(tmp_path, store_dir)
    (transcript,) = (tmp_path / 'projects').rglob('b.jsonl')
    with transcript.open('a', encoding='utf-8') as file:
        file.write(f'{json.dumps(refusal('r1'))}\n')
    altered = _make_altered(tmp_path, change)
    only = f'--only=^{command}$'
    assert compare.main([_CURRENT, altered, *arguments, only]) == 1
    assert found in capsys.readouterr().out


@pytest.mark.timeout(60)
async def test_main__says_if_a_decision_lists_more_stops(
    tmp_path: Path, store_dir: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    arguments = await _make_arguments(tmp_path, store_dir)
    more = '*(y.model_copy(update={"message": "a1"}) for y in x.evidence)'
    altered = _make_altered(
        tmp_path,
        _alter_records(
            '[x.model_copy(update={"evidence": (*x.evidence, ' + more + ')})'
            ' for x in records]'
        ),
    )
    only = '--only=^contamination clear$'
    assert compare.main([_CURRENT, altered, *arguments, only]) == 0
    assert ', mark 1: stops: 1 more in NEW\n' in capsys.readouterr().out


@pytest.mark.timeout(60)
async def test_main__does_without_the_order_of_decisions(
    tmp_path: Path, store_dir: Path
) -> None:
    arguments = await _make_arguments(tmp_path, store_dir)
    stop = _record.Evidence(message='a1', time=_STOPPED, transcript='t2')
    mark = _flagging.make_record('alpha', 'local_2', 'contaminated', [stop], 'team')
    await GitStore(store_dir).append([mark])
    slow = _make_altered(
        tmp_path,
        'import sys, time\n' 'time.sleep(1.1 if "clear" in sys.argv else 0)',
    )
    only = '--only=^contamination clear$'
    assert compare.main([_CURRENT, slow, *arguments, only]) == 0


@pytest.mark.timeout(60)
async def test_main__says_if_neither_version_can_list_marks(
    tmp_path: Path, store_dir: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    arguments = await _make_arguments(tmp_path, store_dir)
    altered = _make_altered(tmp_path, _alter_marks('raise SystemExit(7)'))
    only = '--only=^contamination clear$'
    assert compare.main([altered, altered, *arguments, only]) == 0
    report = capsys.readouterr().out
    assert '          the marks: exit status: 7\n' in report
    assert 'Of those, 1 failed the same way in both versions.\n' in report


@pytest.mark.timeout(60)
async def test_main__says_when_there_was_nothing_to_decide(
    tmp_path: Path, store_dir: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    arguments = await _make_arguments(tmp_path, store_dir)
    clear = _flagging.make_record('alpha', 'local_1', 'cleared', [], 'team', by='Ada')
    await GitStore(store_dir).append([clear])
    only = '--only=^contamination (clear|hold)$'
    assert compare.main([_CURRENT, _CURRENT, *arguments, only]) == 0
    report = capsys.readouterr().out
    assert 'NOTHING contamination clear: ' in report
    assert '0 of 0 the same.\nAnother 2 had nothing to do.\n' in report


@pytest.mark.timeout(60)
async def test_main__leaves_what_a_link_leads_to_alone(
    tmp_path: Path, store_dir: Path
) -> None:
    arguments = await _make_arguments(tmp_path, store_dir)
    real = tmp_path / 'real'
    real.mkdir()
    for path in (store_dir, tmp_path / 'states' / 'alpha'):
        path.rename(real / path.name)
        path.symlink_to(real / path.name)
    before = _copies.list_files(real)
    assert compare.main([_CURRENT, _CURRENT, *arguments, '--only=scan|drive']) == 0
    assert _copies.list_files(real) == before


async def test_main__refuses_a_store_that_is_part_of_another_repo(
    tmp_path: Path, store_dir: Path
) -> None:
    arguments = await _make_arguments(tmp_path, store_dir)
    main = tmp_path / 'main'
    store_dir.rename(main)
    add = ['worktree', 'add', '--quiet', '-b', 'other', str(store_dir)]
    subprocess.run(['git', '-C', str(main), *add], check=True)
    with pytest.raises(SystemExit, match='shares its git directory'):
        compare.main([_CURRENT, _CURRENT, *arguments])


@pytest.mark.timeout(60)
async def test_main__says_when_both_versions_fail(
    tmp_path: Path, store_dir: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    arguments = await _make_arguments(tmp_path, store_dir)
    failing = _make_altered(tmp_path, 'raise SystemExit(7)')
    assert compare.main([failing, failing, *arguments, '--only=^(init|status)$']) == 0
    report = capsys.readouterr().out
    assert report.count('          exit status: 7\n') == 2
    assert 'Of those, 2 failed the same way in both versions.' in report


@pytest.mark.timeout(60)
async def test_main__says_when_only_the_second_try_matched(
    tmp_path: Path, store_dir: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    arguments = await _make_arguments(tmp_path, store_dir)
    mark = tmp_path / 'mark'
    unsteady = _make_altered(
        tmp_path,
        'from pathlib import Path\n'
        f'mark = Path({str(mark)!r})\n'
        'if not mark.exists():\n'
        '    mark.touch()\n'
        '    raise SystemExit(7)',
    )
    assert compare.main([_CURRENT, unsteady, *arguments, '--only=^needs-refs$']) == 0
    report = capsys.readouterr().out
    assert re.search('same    needs-refs: .*, same on the second try\n', report)
    assert 'exit status: $: 0 -> 7' in report
    assert 'Of those, 1 matched only on the second try.' in report


def test_Bench__normalize__keeps_a_time_s_format(tmp_path: Path) -> None:
    inputs = _copies.Inputs(tmp_path, tmp_path, tmp_path, tmp_path, ())
    started = datetime(2027, 1, 1, 7, 30, tzinfo=UTC)
    bench = compare.Bench(inputs, tmp_path, 1, started=started)
    assert bench.normalize(
        b'2027-01-01T07:30:00Z 2027-01-01T07:31:02.345+00:00 2027-01-01T07:29:59Z'
    ) == (b'0000-00-00T00:00:00Z 0000-00-00T00:00:00.000+00:00 2027-01-01T07:29:59Z')
    assert bench.normalize(b'2027-99-01T07:30:00Z') == b'2027-99-01T07:30:00Z'


def test_Bench__normalize__keeps_a_time_from_far_ahead(tmp_path: Path) -> None:
    inputs = _copies.Inputs(tmp_path, tmp_path, tmp_path, tmp_path, ())
    now = datetime.now(UTC)
    bench = compare.Bench(inputs, tmp_path, 1, started=now)
    soon, late = (
        (now + timedelta(seconds=seconds)).isoformat(timespec='seconds').encode()
        for seconds in (2, 60)
    )
    assert bench.normalize(soon) == b'0000-00-00T00:00:00+00:00'
    assert bench.normalize(late) == late


def test_Bench__stop__lets_nothing_start_later(tmp_path: Path) -> None:
    inputs = _copies.Inputs(tmp_path, tmp_path, tmp_path, tmp_path, ())
    bench = compare.Bench(inputs, tmp_path, 1)
    bench.stop()
    with pytest.raises(compare.StoppedError):
        bench.start(['true'])


@pytest.mark.timeout(60)
async def test_main__leaves_nothing_when_it_s_stopped(
    tmp_path: Path, store_dir: Path
) -> None:
    arguments = await _make_arguments(tmp_path, store_dir)
    started, copies = tmp_path / 'started', tmp_path / 'copies'
    copies.mkdir()
    slow = _make_altered(
        tmp_path,
        'import os, pathlib, time\n'
        f'pathlib.Path({str(started)!r}).write_text(str(os.getpid()))\n'
        'time.sleep(60)',
    )
    with subprocess.Popen(
        [sys.executable, '-m', 'tests.compare', slow, slow, *arguments],
        env={**os.environ, 'TMPDIR': str(copies)},
        stdout=subprocess.DEVNULL,
    ) as process:
        while not (started.exists() and started.read_text()):
            time.sleep(0.05)
        process.terminate()
        assert process.wait() == 143
    assert not list(copies.iterdir())
    with pytest.raises(ProcessLookupError):
        os.kill(int(started.read_text()), 0)
