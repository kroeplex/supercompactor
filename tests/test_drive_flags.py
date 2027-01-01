import json
import pytest
import sys
from collections.abc import Sequence
from datetime import UTC
from datetime import datetime
from pathlib import Path
from supercompactor import _flagging
from supercompactor import _record
from supercompactor import claude_code
from tests._claude_code import prompt
from tests._claude_code import refusal
from tests._claude_code import reply
from tests._claude_code import unreadable
from tests._claude_code import write_session
from tests._claude_code import write_transcript
from tests._drive import TURNS
from tests._drive import Fixture
from tests._drive import at
from tests._drive import make_fixture
from tests._drive import make_turn
from tests._records import make_clear
from tests._records import make_model_record
from tests._records import make_record

FLAGGED = [*TURNS, {**refusal('r4'), 'timestamp': at(4)}, *make_turn(5)]
"""Three turns, then a stopped reply, then a turn ending at ``a5``."""


@pytest.fixture(name='enforced')
def fixture_enforced(monkeypatch: pytest.MonkeyPatch) -> None:
    """Holding switched on from before every stop in these tests."""
    monkeypatch.setenv(_flagging.ENFORCE_VARIABLE, '2026-12-01T12:00:00Z')


async def _read_flagged(fixture: Fixture) -> list[dict[str, object]]:
    """The subject's ``contaminated`` records."""
    records = await fixture.store.records('alpha')
    return [record for record in records if record['type'] == 'contaminated']


def _list_flags(records: Sequence[dict[str, object]]) -> list[tuple[object, object]]:
    flags = (_record.Record.model_validate(record) for record in records)
    return [
        (flag.state, [refused.message for refused in flag.evidence])
        for flag in flags
        if flag.type == 'contaminated'
    ]


async def test_Driver__wake__records_a_flag_and_summarizes_while_holding_is_off(
    tmp_path: Path,
) -> None:
    fixture = await make_fixture(tmp_path, FLAGGED)
    fixture.reply({'output': {'records': [make_model_record(at(5, 1))]}})
    await fixture.driver.wake(fixture.state)
    records = await fixture.store.records('alpha')
    assert _list_flags(records) == [('contaminated', ['r4'])]
    assert [record['type'] for record in records] == ['contaminated', 'summary']
    assert fixture.read_cursor() == 'a5'


@pytest.mark.usefixtures('enforced')
async def test_Driver__wake__records_a_flag_and_summarizes_nothing_while_it_holds(
    tmp_path: Path,
) -> None:
    fixture = await make_fixture(tmp_path, FLAGGED)
    await fixture.driver.wake(fixture.state)
    await fixture.driver.wake(fixture.state)
    records = await fixture.store.records('alpha')
    assert _list_flags(records) == [('contaminated', ['r4'])]
    record, holding = sorted(records, key=lambda record: str(record['type']))
    assert holding['enforce_from'] == '2026-12-01T12:00:00Z'
    assert (record['topic'], record['session'], record['audience']) == (
        'contaminated_refusal_local_1',
        'local_1',
        'team',
    )
    assert not fixture.read_prompts()
    assert fixture.read_cursor() == 'a5'


@pytest.mark.usefixtures('enforced')
async def test_Driver__wake__summarizes_only_what_follows_a_clear(
    tmp_path: Path,
) -> None:
    fixture = await make_fixture(tmp_path, FLAGGED)
    await fixture.driver.wake(fixture.state)
    (flag,) = await _read_flagged(fixture)
    await fixture.store.append(
        [make_clear(flag, datetime(2026, 12, 1, 12, 5, 30, tzinfo=UTC))]
    )
    write_transcript(tmp_path / 'projects', 'b', [*FLAGGED, *make_turn(6)])
    fixture.reply({'output': {'records': [make_model_record(at(6, 1))]}})
    await fixture.driver.wake(fixture.state)
    records = await fixture.store.records('alpha')
    assert _list_flags(records) == [('contaminated', ['r4']), ('cleared', ['r4'])]
    (sent,) = fixture.read_prompts()
    assert 'Step 6' in sent
    assert 'Step 5' not in sent
    assert fixture.read_cursor() == 'a6'


@pytest.mark.usefixtures('enforced')
async def test_Driver__wake__a_new_refusal_after_a_clear_holds_again(
    tmp_path: Path,
) -> None:
    fixture = await make_fixture(tmp_path, FLAGGED, cursor='a5')
    await fixture.driver.wake(fixture.state)
    (flag,) = await _read_flagged(fixture)
    await fixture.store.append(
        [make_clear(flag, datetime(2026, 12, 1, 12, 5, 30, tzinfo=UTC))]
    )
    later = [*FLAGGED, {**refusal('r6'), 'timestamp': at(6)}]
    write_transcript(tmp_path / 'projects', 'b', later)
    await fixture.driver.wake(fixture.state)
    assert _list_flags(await fixture.store.records('alpha'))[-1] == (
        'contaminated',
        ['r4', 'r6'],
    )
    assert not fixture.read_prompts()


@pytest.mark.usefixtures('enforced')
async def test_Driver__wake__summarizes_a_new_session_while_the_old_one_is_held(
    tmp_path: Path,
) -> None:
    fixture = await make_fixture(tmp_path, TURNS)
    await fixture.store.append(
        [
            _flagging.make_record(
                'alpha',
                'local_0',
                'contaminated',
                [_record.Evidence(message='r0', time=at(0, 30), transcript='z')],
                'team',
            )
        ]
    )
    fixture.reply({'output': {'records': [make_model_record(at(3, 1))]}})
    await fixture.driver.wake(fixture.state)
    records = await fixture.store.records('alpha')
    assert [record['type'] for record in records] == [
        'contaminated',
        'holding',
        'summary',
    ]
    assert _list_flags(records) == [('contaminated', ['r0'])]


@pytest.mark.usefixtures('enforced')
async def test_Driver__wake__runs_the_on_flag_command_once_per_new_stop(
    tmp_path: Path,
) -> None:
    out = tmp_path / 'on-flag.jsonl'
    command = (
        sys.executable,
        '-c',
        f'import sys; open({str(out)!r}, "a").write(sys.stdin.read() + "\\n")',
    )
    fixture = await make_fixture(
        tmp_path, FLAGGED, hooks=_flagging.Hooks(on_flag=command)
    )
    await fixture.driver.wake(fixture.state)
    await fixture.driver.wake(fixture.state)
    (line,) = out.read_text().splitlines()
    assert json.loads(line) == {
        'subject': 'alpha',
        'session': 'local_1',
        'state': 'flagged',
        'count': 1,
        'first': at(4),
        'last': at(4),
        'held': True,
    }


@pytest.mark.usefixtures('enforced')
async def test_Driver__wake__runs_the_on_contamination_command_with_the_reason(
    tmp_path: Path,
) -> None:
    out = tmp_path / 'on-contamination.jsonl'
    command = (
        sys.executable,
        '-c',
        f'import sys; open({str(out)!r}, "a").write(sys.stdin.read() + "\\n")',
    )
    fixture = await make_fixture(
        tmp_path, FLAGGED, hooks=_flagging.Hooks(on_contamination=command)
    )
    await fixture.driver.wake(fixture.state)
    (line,) = out.read_text().splitlines()
    assert {key: json.loads(line)[key] for key in ('reason', 'state', 'held')} == {
        'reason': 'refusal',
        'state': 'contaminated',
        'held': True,
    }


@pytest.mark.parametrize('message', ['r1', 'unknown'])
async def test_report__only_a_new_stop(tmp_path: Path, message: str) -> None:
    """A mark that changes without one, as after a rewind, runs no command."""
    out = tmp_path / 'ran'
    hooks = _flagging.Hooks(
        on_contamination=(sys.executable, '-c', f'open({str(out)!r}, "a").write("x")')
    )
    time = at(4) if message == 'r1' else 'unknown'
    stop = _record.Evidence(message=message, time=time, transcript='b')
    other = stop.model_copy(update={'message': 'r2'})
    marks = [
        _flagging.make_record('alpha', 'local_1', 'contaminated', [stop], 'team'),
        _flagging.make_record('alpha', 'local_1', 'looks_clean', [stop], 'team'),
        _flagging.make_record(
            'alpha', 'local_1', 'contaminated', [stop, other], 'team'
        ),
    ]
    runs = []
    for index, mark in enumerate(marks):
        await _flagging.report(mark, marks[:index], None, hooks)
        runs.append(out.read_text())
    assert runs == ['x', 'x', 'xx']


async def test_Driver__wake__runs_the_on_flag_command_on_a_stop_while_holding_is_off(
    tmp_path: Path,
) -> None:
    out = tmp_path / 'on-flag.jsonl'
    command = (
        sys.executable,
        '-c',
        f'import sys; open({str(out)!r}, "a").write(sys.stdin.read() + "\\n")',
    )
    fixture = await make_fixture(
        tmp_path, FLAGGED, hooks=_flagging.Hooks(on_flag=command)
    )
    await fixture.driver.wake(fixture.state)
    (line,) = out.read_text().splitlines()
    assert json.loads(line)['held'] is False


@pytest.mark.usefixtures('enforced')
async def test_Driver__wake__keeps_what_was_written_during_a_hold_out_after_its_clear(
    tmp_path: Path,
) -> None:
    fixture = await make_fixture(tmp_path, FLAGGED)
    held = make_record(
        time='2026-12-01T12:03:30Z', text='Held summary.', source={'transcript': 'b'}
    )
    flag = _flagging.make_record(
        'alpha',
        'local_1',
        'contaminated',
        [_record.Evidence(message='r4', time=at(4), transcript='b')],
        'team',
    ).model_copy(update={'time': datetime(2026, 12, 1, 12, 4, 30, tzinfo=UTC)})
    await fixture.store.append([held, flag])
    stored = (await fixture.store.records('alpha'))[-1]
    await fixture.store.append(
        [make_clear(stored, datetime(2026, 12, 1, 12, 5, 30, tzinfo=UTC))]
    )
    write_transcript(tmp_path / 'projects', 'b', [*FLAGGED, *make_turn(6)])
    fixture.reply({'output': {'records': [make_model_record(at(6, 1))]}})
    await fixture.driver.wake(fixture.state)
    (sent,) = fixture.read_prompts()
    assert 'Step 6' in sent
    assert 'Held summary.' not in sent
    summary = (await fixture.store.records('alpha'))[-1]
    source = summary['source']
    assert isinstance(source, dict)
    assert (source['transcript'], source['session']) == ('b', 'local_1')


@pytest.mark.usefixtures('enforced')
async def test_Driver__wake__reads_a_rewound_session_from_its_clear(
    tmp_path: Path,
) -> None:
    fixture = await make_fixture(tmp_path, FLAGGED)
    await fixture.driver.wake(fixture.state)
    (flag,) = await _read_flagged(fixture)
    write_session(
        tmp_path / 'sessions',
        'account',
        sessionId='local_1',
        cliSessionId='c',
        priorCliSessionIds=['a', 'b'],
    )
    write_transcript(tmp_path / 'projects', 'c', [*TURNS, *make_turn(6)])
    await fixture.store.append(
        [make_clear(flag, datetime(2026, 12, 1, 12, 5, 30, tzinfo=UTC))]
    )
    fixture.reply({'output': {'records': [make_model_record(at(6, 1))]}})
    await fixture.driver.wake(fixture.state)
    (sent,) = fixture.read_prompts()
    assert 'Step 6' in sent
    assert 'Step 1' not in sent


@pytest.mark.usefixtures('enforced')
async def test_Driver__wake__makes_no_call_on_a_stop_written_as_it_reads(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    fixture = await make_fixture(tmp_path, [*TURNS, *make_turn(4)])
    read_flags = claude_code.read_flags

    def read_flags_then_stop(transcripts: Sequence[Path]) -> claude_code.Flags:
        flags = read_flags(transcripts)
        write_transcript(
            tmp_path / 'projects',
            'b',
            [
                *TURNS,
                *make_turn(4),
                {**refusal('r5'), 'timestamp': at(5)},
                *make_turn(6),
            ],
        )
        return flags

    monkeypatch.setattr(claude_code, 'read_flags', read_flags_then_stop)
    await fixture.driver.wake(fixture.state)
    assert not fixture.read_prompts()


STOPPED_TEXT = reply('a4', {'type': 'text', 'text': 'Stopped words'})


@pytest.mark.parametrize(
    'stop',
    [
        pytest.param([refusal('r4')], id='reply'),
        pytest.param([STOPPED_TEXT, refusal('r4')], id='text-before-reply'),
        pytest.param(
            [
                STOPPED_TEXT,
                {'type': 'system', 'subtype': 'model_refusal_fallback', 'uuid': 'r4'},
            ],
            id='text-before-rerun',
        ),
        pytest.param([prompt('u4', 'Stopped words'), refusal('r4')], id='prompt'),
    ],
)
@pytest.mark.usefixtures('enforced')
async def test_Driver__wake__sends_nothing_of_a_cleared_stop_without_a_time(
    tmp_path: Path, stop: list[dict[str, object]]
) -> None:
    """Nor of one that the driver reads for the first time after the clear."""
    untimed = [
        {key: value for key, value in entry.items() if key != 'timestamp'}
        for entry in stop
    ]
    fixture = await make_fixture(tmp_path, [*TURNS, *untimed, *make_turn(5)])
    await fixture.driver.wake(fixture.state)
    (flag,) = await _read_flagged(fixture)
    await fixture.store.append(
        [make_clear(flag, datetime(2026, 12, 1, 12, 5, 30, tzinfo=UTC))]
    )
    (fixture.state / 'cursor').unlink()
    write_transcript(tmp_path / 'projects', 'b', [*TURNS, *untimed, *make_turn(6)])
    fixture.reply({'output': {'records': [make_model_record(at(6, 1))]}})
    await fixture.driver.wake(fixture.state)
    (sent,) = fixture.read_prompts()
    assert 'Step 6' in sent
    assert 'Stopped words' not in sent and 'API Error' not in sent


def _write_setting(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """This machine's setting, from after every stop in these tests."""
    monkeypatch.delenv(_flagging.ENFORCE_VARIABLE, raising=False)
    monkeypatch.setenv('XDG_CONFIG_HOME', str(tmp_path / 'config'))
    path = _flagging.find_enforce_file()
    path.parent.mkdir(parents=True)
    path.write_text('2026-12-01T13:00:00Z')
    return path


async def test_Driver__wake__loses_no_turns_to_a_setting_that_cant_be_read(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The flag is from before the switch-on, so it holds nothing once the setting
    can be read."""
    path = _write_setting(tmp_path, monkeypatch)
    setting = path.read_text()
    fixture = await make_fixture(tmp_path, FLAGGED)
    with unreadable(path.parent), pytest.raises(PermissionError):
        await fixture.driver.wake(fixture.state)
    path.write_text('2026-12-01T25:00')
    with pytest.raises(ValueError, match='not a time'):
        await fixture.driver.wake(fixture.state)
    assert _list_flags(await fixture.store.records('alpha')) == [
        ('contaminated', ['r4'])
    ]
    assert not fixture.read_prompts()
    assert fixture.read_cursor() == 'a1'
    path.write_text(setting)
    fixture.reply({'output': {'records': [make_model_record(at(5, 1))]}})
    await fixture.driver.wake(fixture.state)
    (sent,) = fixture.read_prompts()
    assert 'Step 2' in sent
    assert fixture.read_cursor() == 'a5'


@pytest.mark.usefixtures('enforced')
async def test_Driver__wake__needs_no_setting_for_what_the_records_hold(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    fixture = await make_fixture(tmp_path, FLAGGED)
    await fixture.driver.wake(fixture.state)
    monkeypatch.setenv(_flagging.ENFORCE_VARIABLE, 'soon')
    write_transcript(tmp_path / 'projects', 'b', [*FLAGGED, *make_turn(6)])
    await fixture.driver.wake(fixture.state)
    assert not fixture.read_prompts()
    assert fixture.read_cursor() == 'a6'


async def test_Driver__wake__needs_no_setting_without_a_stop(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    path = _write_setting(tmp_path, monkeypatch)
    fixture = await make_fixture(tmp_path, TURNS)
    fixture.reply({'output': {'records': [make_model_record(at(3, 1))]}})
    with unreadable(path.parent):
        await fixture.driver.wake(fixture.state)
    assert len(fixture.read_prompts()) == 1
    assert fixture.read_cursor() == 'a3'
