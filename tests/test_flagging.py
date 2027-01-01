import json
import pytest
from datetime import UTC
from datetime import datetime
from datetime import timedelta
from pathlib import Path
from supercompactor import StoreError
from supercompactor import _flagging
from supercompactor import _record
from supercompactor import claude_code
from tests._claude_code import unreadable
from tests._claude_code import write_session

SWITCH_ON = datetime(2026, 12, 1, 12, 30, tzinfo=UTC)


def _refused(message: str, minute: int, kind: str = 'reply') -> _record.Evidence:
    return _record.Evidence.model_validate(
        {
            'message': message,
            'time': f'2026-12-01T12:{minute:02d}:00.000Z',
            'transcript': 'a',
            'kind': kind,
        }
    )


def _flag(
    state: _record.ContaminationState, *refused: _record.Evidence, by: str | None = None
) -> _record.Record:
    return _flagging.make_record('alpha', 'local_1', state, refused, 'team', by=by)


def test_name_topic() -> None:
    assert (
        _record.name_topic('local_9cB-1', 'refusal')
        == 'contaminated_refusal_local_9cb_1'
    )
    assert len(_record.name_topic('x' * 100, 'refusal')) == 64


_LOOKS_CLEAN = claude_code.Flags(
    (claude_code.Refusal('r1', '2026-12-01T12:01:00.000Z', 'a'),), 'looks_clean'
)


@pytest.mark.parametrize(
    ('flags', 'history', 'expected'),
    [
        (claude_code.Flags((), None), [], None),
        (claude_code.Flags((), None), [_flag('contaminated', _refused('r1', 1))], None),
        (_LOOKS_CLEAN, [_flag('contaminated', _refused('r1', 1))], 'looks_clean'),
        (_LOOKS_CLEAN, [_flag('looks_clean', _refused('r1', 1))], None),
        (_LOOKS_CLEAN, [_flag('cleared', _refused('r1', 1))], None),
        (_LOOKS_CLEAN, [], 'looks_clean'),
        (
            _LOOKS_CLEAN,
            [_flag('contaminated', _refused('r1', 1), _refused('w1', 2, 'call'))],
            None,
        ),
        (
            _LOOKS_CLEAN,
            [_flag('looks_clean', _refused('r1', 1), _refused('w1', 2, 'call'))],
            'contaminated',
        ),
    ],
)
def test_update(
    flags: claude_code.Flags,
    history: list[_record.Record],
    expected: str | None,
) -> None:
    record = _flagging.update('alpha', 'local_1', flags, history, 'team')
    assert (record.state if record else None) == expected


def test_record_stopped_call__keeps_the_stops_it_lists() -> None:
    history = [_flag('contaminated', _refused('r1', 1), _refused('w1', 2, 'call'))]
    record = _flagging.record_stopped_call(
        'alpha',
        'local_1',
        _LOOKS_CLEAN,
        history,
        _refused('w2', 3, 'call'),
        audience='team',
    )
    assert (record.state, [refused.message for refused in record.evidence]) == (
        'contaminated',
        ['r1', 'w1', 'w2'],
    )


@pytest.mark.parametrize('time', ['', ' ', 'soon'])
def test_update__a_stop_without_a_time(time: str) -> None:
    """It could be from after the switch-on, so it holds its session, and it's
    marked only once."""
    flags = claude_code.Flags((claude_code.Refusal('r1', time, 'a'),), 'contaminated')
    flag = _flagging.update('alpha', 'local_1', flags, [], 'team')
    assert flag is not None
    assert _flagging.is_held([flag], datetime(2030, 1, 1, tzinfo=UTC))
    assert _flagging.update('alpha', 'local_1', flags, [flag], 'team') is None


@pytest.mark.parametrize(
    ('history', 'enforce_from', 'held'),
    [
        pytest.param([], SWITCH_ON, False, id='none'),
        pytest.param(
            [_flag('contaminated', _refused('r1', 40))], None, False, id='off'
        ),
        pytest.param(
            [_flag('contaminated', _refused('r1', 40))], SWITCH_ON, True, id='new'
        ),
        pytest.param(
            [_flag('looks_clean', _refused('r1', 40))], SWITCH_ON, True, id='rewound'
        ),
        pytest.param(
            [_flag('contaminated', _refused('r1', 10))],
            SWITCH_ON,
            False,
            id='before-the-switch',
        ),
        pytest.param(
            [
                _flag('contaminated', _refused('r1', 10)),
                _flag('contaminated', _refused('r1', 10), by='karl'),
            ],
            SWITCH_ON,
            True,
            id='held-by-a-person',
        ),
        pytest.param(
            [
                _flag('contaminated', _refused('r1', 40)),
                _flag('cleared', _refused('r1', 40)),
            ],
            SWITCH_ON,
            False,
            id='cleared',
        ),
        pytest.param(
            [
                _flag('contaminated', _refused('r1', 10), by='karl'),
                _flag('cleared', _refused('r1', 10), by='karl'),
                _flag('contaminated', _refused('r1', 10), _refused('r2', 15)),
            ],
            SWITCH_ON,
            False,
            id='a-later-stop-before-the-switch',
        ),
        pytest.param(
            [
                _flag('contaminated', _refused('r1', 40)),
                _flag('cleared', _refused('r1', 40)),
                _flag('contaminated', _refused('r1', 40), _refused('r2', 45)),
            ],
            SWITCH_ON,
            True,
            id='a-new-stop-after-a-clear',
        ),
    ],
)
def test_is_held(
    history: list[_record.Record], enforce_from: datetime | None, held: bool
) -> None:
    assert _flagging.is_held(history, enforce_from) is held


def test_find_enforce_from(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    monkeypatch.delenv(_flagging.ENFORCE_VARIABLE, raising=False)
    monkeypatch.setenv('XDG_CONFIG_HOME', str(tmp_path))
    assert _flagging.find_enforce_from() is None
    path = tmp_path / 'supercompactor' / 'enforce-flags-from'
    path.parent.mkdir()
    path.write_text('2026-12-01T12:30:00Z\n')
    assert _flagging.find_enforce_from() == SWITCH_ON
    monkeypatch.setenv(_flagging.ENFORCE_VARIABLE, '2026-12-01T13:00:00')
    assert _flagging.find_enforce_from() == datetime(2026, 12, 1, 13, tzinfo=UTC)
    monkeypatch.setenv(_flagging.ENFORCE_VARIABLE, 'soon')
    with pytest.raises(ValueError, match='not a time'):
        _flagging.find_local_enforce_from()
    assert _flagging.find_enforce_from() == _flagging.UNREADABLE_SWITCH_ON


@pytest.mark.parametrize('name', ['config', 'config/supercompactor'])
def test_find_enforce_from__in_a_directory_that_cant_be_read(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, name: str
) -> None:
    """It could be set there, so every flag holds."""
    monkeypatch.setenv('XDG_CONFIG_HOME', str(tmp_path / 'config'))
    (tmp_path / 'config' / 'supercompactor').mkdir(parents=True)
    assert _flagging.find_enforce_from() is None
    with unreadable(tmp_path / name):
        assert _flagging.find_enforce_from() == _flagging.UNREADABLE_SWITCH_ON
        assert _flagging.record_switch_on('alpha', [], 'team') is None


@pytest.mark.parametrize(
    'name',
    ['config', 'config/supercompactor', 'config/supercompactor/enforce-flags-from'],
)
def test_find_enforce_from__through_a_link_to_nowhere(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, name: str
) -> None:
    """It could be on a disk that isn't there just now."""
    monkeypatch.setenv('XDG_CONFIG_HOME', str(tmp_path / 'config'))
    link = tmp_path / name
    link.parent.mkdir(parents=True, exist_ok=True)
    link.symlink_to(tmp_path / 'unmounted')
    assert _flagging.find_enforce_from() == _flagging.UNREADABLE_SWITCH_ON
    (tmp_path / 'unmounted').mkdir()
    if name != 'config/supercompactor/enforce-flags-from':
        assert _flagging.find_enforce_from() is None


def _switch_on(enforce_from: object) -> dict[str, object]:
    return {
        'time': '2026-12-01T12:31:00Z',
        'subject': 'alpha',
        'type': 'holding',
        'topic': 'holding',
        'title': 'Holding flagged sessions',
        'text': 'On.',
        'audience': 'team',
        'enforce_from': enforce_from,
    }


def test_find_enforce_from__from_the_store(monkeypatch: pytest.MonkeyPatch) -> None:
    recorded = _switch_on('2026-12-01T12:30:00Z')
    assert _flagging.find_enforce_from([recorded]) == SWITCH_ON
    monkeypatch.setenv(_flagging.ENFORCE_VARIABLE, '2026-12-01T13:00:00Z')
    assert _flagging.find_enforce_from([recorded]) == SWITCH_ON
    monkeypatch.setenv(_flagging.ENFORCE_VARIABLE, '2026-12-01T12:00:00Z')
    assert _flagging.find_enforce_from([recorded]) == datetime(
        2026, 12, 1, 12, tzinfo=UTC
    )
    broken = _switch_on('soon')
    assert _flagging.find_enforce_from([recorded, broken]) == (
        _flagging.UNREADABLE_SWITCH_ON
    )


def test_record_switch_on(monkeypatch: pytest.MonkeyPatch) -> None:
    assert _flagging.record_switch_on('alpha', [], 'team') is None
    monkeypatch.setenv(_flagging.ENFORCE_VARIABLE, '2026-12-01T12:30:00Z')
    record = _flagging.record_switch_on('alpha', [], 'team')
    assert record is not None
    assert (record.type, record.enforce_from) == ('holding', SWITCH_ON)
    raw = json.loads(record.to_json())
    assert _flagging.record_switch_on('alpha', [raw], 'team') is None
    assert _flagging.record_switch_on('alpha', [_switch_on('soon')], 'team') is None
    later = _switch_on('2026-12-01T13:00:00Z')
    earlier = _flagging.record_switch_on('alpha', [later], 'team')
    assert earlier is not None and earlier.enforce_from == SWITCH_ON
    monkeypatch.setenv(_flagging.ENFORCE_VARIABLE, 'soon')
    assert _flagging.record_switch_on('alpha', [], 'team') is None


def test_is_held__on_an_unreadable_switch_on() -> None:
    flag = _flag('contaminated', _refused('r1', 10))
    assert _flagging.is_held([flag], _flagging.UNREADABLE_SWITCH_ON)


def test_list_flags_and_read_history() -> None:
    first = _flag('contaminated', _refused('r1', 1))
    other = _flagging.make_record('alpha', 'local_2', 'contaminated', (), 'team')
    cleared = _flag('cleared', _refused('r1', 1), by='karl')
    raw = [json.loads(record.to_json()) for record in (first, other, cleared)]
    assert [flag.state for flag in _flagging.list_flags(raw)] == [
        'cleared',
        'contaminated',
    ]
    assert [flag.state for flag in _flagging.read_history(raw, 'local_1')] == [
        'contaminated',
        'cleared',
    ]
    assert _flagging.find_clear_time(
        _flagging.read_history(raw, 'local_1')
    ) == cleared.time.replace(microsecond=0)


def _store(*records: _record.Record) -> list[dict[str, object]]:
    return [json.loads(record.to_json()) for record in records]


@pytest.mark.parametrize(
    'changes',
    [
        pytest.param({'state': 'quarantined'}, id='unknown-state'),
        pytest.param({'evidence': [{'message': 'r1'}]}, id='incomplete-evidence'),
        pytest.param({'evidence': 'r1'}, id='evidence-not-a-list'),
        pytest.param({'time': 'soon'}, id='not-a-time'),
        pytest.param({'time': None, 'audience': None}, id='missing-fields'),
        pytest.param({'type': 'flagged', 'state': 'quarantined'}, id='earlier-name'),
    ],
)
def test_an_unreadable_flag_holds_its_session_until_cleared(
    changes: dict[str, object],
) -> None:
    (flag,) = _store(_at_time(_flag('contaminated', _refused('r1', 10)), 11))
    cleared = _at_time(_flag('cleared', by='karl'), 5)
    summary: dict[str, object] = {
        'type': 'summary',
        'time': '2026-12-01T12:12:00Z',
        'source': {'transcript': 'a', 'session': 'local_1'},
    }
    raw = [*_store(cleared), {**flag, **changes}, summary]
    history = _flagging.read_history(raw, 'local_1')
    assert _flagging.is_held(history, SWITCH_ON)
    assert not _flagging.is_held(history, None)
    assert [flag.state for flag in _flagging.list_flags(raw)] == ['contaminated']
    assert summary not in _flagging.leave_out_held(raw, SWITCH_ON)
    raw += _store(_flag('cleared', by='karl'))
    assert not _flagging.is_held(_flagging.read_history(raw, 'local_1'), SWITCH_ON)


@pytest.mark.parametrize(
    ('evidence', 'start'),
    [
        pytest.param([{'kind': 'tool-result'}], '2026-12-01T11:10:00Z', id='kind'),
        pytest.param([{'transcript': None}], '2026-12-01T11:10:00Z', id='transcript'),
        pytest.param([{'time': None}], '1970-01-01T00:00:00Z', id='no-time'),
        pytest.param([{'time': 'soon'}], '1970-01-01T00:00:00Z', id='not-a-time'),
        pytest.param([{}, 'r2'], '1970-01-01T00:00:00Z', id='one-of-two'),
        pytest.param([], '1970-01-01T00:00:00Z', id='none'),
        pytest.param('r1', '1970-01-01T00:00:00Z', id='not-a-list'),
    ],
)
def test_an_unreadable_flag__holds_from_its_first_stop(
    evidence: object, start: str
) -> None:
    stop = _refused('r1', 10).model_dump()
    changed = (
        [{**stop, **entry} if isinstance(entry, dict) else entry for entry in evidence]
        if isinstance(evidence, list)
        else evidence
    )
    readable = _at_time(_flag('contaminated', _refused('r0', 30)), 31)
    (later,) = _store(_at_time(_flag('contaminated', _refused('r1', 10)), 40))
    broken = {**later, 'state': 'quarantined', 'evidence': changed}
    for raw in ([broken], [*_store(readable), broken]):
        history = _flagging.read_history(raw, 'local_1')
        assert _flagging.find_holds(history, SWITCH_ON) == [_hold(start)]


def test_an_unreadable_flag__its_clear_covers_its_stops() -> None:
    (flag,) = _store(_flag('contaminated', _refused('r1', 10)))
    flag['evidence'] = [{'message': 'r1', 'kind': 'tool-result'}]
    (read,) = _flagging.read_history([flag], 'local_1')
    clear = _flag('cleared', *read.evidence, by='karl')
    history = _flagging.read_history([flag, *_store(clear)], 'local_1')
    assert history[-1].state == 'cleared'
    found = claude_code.Flags(
        (claude_code.Refusal('r1', '2026-12-01T12:10:00.000Z', 'a'),), 'contaminated'
    )
    assert _flagging.update('alpha', 'local_1', found, history, 'team') is None


def _nameless_stop(minute: int, **changes: object) -> dict[str, object]:
    """A stop whose message can't be read."""
    return {**_refused('r1', minute).model_dump(), 'message': None, **changes}


def test_an_unreadable_flag__its_clear_covers_a_stop_without_a_message() -> None:
    """A stop that can't be told by its message is by its time and transcript."""
    (flag,) = _store(_flag('contaminated', _refused('r1', 10)))
    flag['evidence'] = [_nameless_stop(10)]
    (read,) = _flagging.read_history([flag], 'local_1')
    clear = _flag('cleared', *read.evidence, by='karl')
    found = claude_code.Flags(
        (claude_code.Refusal('r1', '2026-12-01T12:10:00Z', 'a'),), 'contaminated'
    )
    history = [read, clear]
    assert _flagging.update('alpha', 'local_1', found, history, 'team') is None
    for time, transcript in (
        ('2026-12-01T12:40:00Z', 'a'),
        ('2026-12-01T12:10:00Z', 'b'),
    ):
        other = claude_code.Flags(
            (claude_code.Refusal('r1', time, transcript),), 'contaminated'
        )
        marked = _flagging.update('alpha', 'local_1', other, history, 'team')
        assert marked is not None and len(marked.evidence) == 2


@pytest.mark.parametrize(
    ('changes', 'start'),
    [
        pytest.param({}, '2026-12-01T11:45:00Z', id='with-a-time'),
        pytest.param({'time': None}, '1970-01-01T00:00:00Z', id='without-a-time'),
    ],
)
def test_an_unreadable_flag__a_later_stop_without_a_message(
    changes: dict[str, object], start: str
) -> None:
    """A clear of one such stop doesn't cover a later one."""
    (flag,) = _store(_at_time(_flag('contaminated', _refused('r1', 35)), 36))
    flag['evidence'] = [_nameless_stop(35, **changes)]
    (read,) = _flagging.read_history([flag], 'local_1')
    clear = _at_time(_flag('cleared', *read.evidence, by='karl'), 40)
    (later,) = _store(_at_time(_flag('contaminated', _refused('r2', 50)), 51))
    later['evidence'] = [_nameless_stop(45, **changes), _refused('r2', 50).model_dump()]
    raw = [flag, *_store(clear), later]
    holds = _flagging.find_holds(_flagging.read_history(raw, 'local_1'), SWITCH_ON)
    assert holds[-1] == _hold(start)


def test_an_unreadable_flag__its_clear_is_on_its_topic() -> None:
    (flag,) = _store(_flag('contaminated', _refused('r1', 10)))
    flag.update(state='quarantined', reason='secrets')
    (read,) = _flagging.list_flags([flag])
    assert read.reason == 'secrets'
    assert read.topic == _flag('cleared', by='karl').topic


def test_list_transcript_ids__leaves_out_one_that_cant_be_read(tmp_path: Path) -> None:
    (flag,) = _store(_flag('contaminated', _refused('r1', 10)))
    flag['evidence'] = [{'message': 'r1'}, _nameless_stop(11)]
    assert _flagging.list_transcript_ids('local_1', [flag], tmp_path) == ['a']


def test_an_unreadable_flag__in_another_timezone() -> None:
    (flag,) = _store(_flag('contaminated', _refused('r1', 10)))
    flag.update(state='quarantined', time='2026-12-01T16:00:00+02:00')
    flag['session'] = ' local_1 '
    (read,) = _flagging.list_flags([flag])
    assert read.time == datetime(2026, 12, 1, 14, tzinfo=UTC)
    assert read.time.utcoffset() == timedelta(0)
    assert read.session == 'local_1'


def test_sort_stop_times__leaves_out_what_isnt_a_time() -> None:
    stops = [_refused('r2', 20), _refused('r1', 10)]
    unknown = stops[0].model_copy(update={'time': 'unknown'})
    assert _flagging.sort_stop_times([*stops, unknown]) == [
        stops[1].time,
        stops[0].time,
    ]


def test_an_unreadable_flag__without_a_session() -> None:
    (flag,) = _store(_flag('contaminated', _refused('r1', 10)))
    del flag['session']
    time = flag['time']
    named = f'its session: subject alpha, time {time}, topic contaminated_refusal_loc'
    with pytest.raises(StoreError, match=named):
        _flagging.list_flags([flag])


def test_evidence_keeps_fields_it_doesnt_know() -> None:
    (flag,) = _store(_flag('contaminated', _refused('r1', 40)))
    flag['evidence'] = [{**_refused('r1', 40).model_dump(), 'confidence': 'high'}]
    (read,) = _flagging.read_history([flag], 'local_1')
    assert read.state == 'contaminated'
    assert json.loads(read.to_json())['evidence'][0]['confidence'] == 'high'


def _hold(start: str, end: str | None = None) -> _flagging.Hold:
    return _flagging.Hold(
        datetime.fromisoformat(start), datetime.fromisoformat(end) if end else None
    )


def _at_time(record: _record.Record, minute: int) -> _record.Record:
    return record.model_copy(
        update={'time': datetime(2026, 12, 1, 12, minute, tzinfo=UTC)}
    )


@pytest.mark.parametrize(
    ('history', 'enforce_from', 'holds'),
    [
        pytest.param([_flag('contaminated', _refused('r1', 40))], None, [], id='off'),
        pytest.param(
            [_flag('contaminated', _refused('r1', 10))],
            SWITCH_ON,
            [],
            id='before-the-switch',
        ),
        pytest.param(
            [_flag('contaminated', _refused('r1', 40), _refused('r2', 45))],
            SWITCH_ON,
            [_hold('2026-12-01T11:40:00Z')],
            id='holding',
        ),
        pytest.param(
            [
                _at_time(_flag('contaminated', _refused('r1', 40)), 41),
                _at_time(_flag('cleared', _refused('r1', 40), by='karl'), 50),
            ],
            SWITCH_ON,
            [_hold('2026-12-01T11:40:00Z', '2026-12-01T12:50:00Z')],
            id='cleared',
        ),
        pytest.param(
            [
                _at_time(_flag('contaminated', _refused('r1', 10)), 11),
                _at_time(_flag('contaminated', _refused('r1', 10), by='karl'), 50),
            ],
            SWITCH_ON,
            [_hold('2026-12-01T11:10:00Z')],
            id='held-by-a-person',
        ),
        pytest.param(
            [
                _at_time(_flag('contaminated', _refused('r1', 40)), 41),
                _at_time(_flag('cleared', _refused('r1', 40), by='karl'), 50),
                _at_time(
                    _flag('contaminated', _refused('r1', 40), _refused('r2', 55)), 56
                ),
            ],
            SWITCH_ON,
            [
                _hold('2026-12-01T11:40:00Z', '2026-12-01T12:50:00Z'),
                _hold('2026-12-01T11:55:00Z'),
            ],
            id='held-again',
        ),
        pytest.param(
            [
                _at_time(_flag('contaminated', _refused('r2', 50)), 51),
                _at_time(
                    _flag('contaminated', _refused('r2', 50), _refused('r1', 40)), 52
                ),
            ],
            SWITCH_ON,
            [_hold('2026-12-01T11:40:00Z')],
            id='an-earlier-stop-found-later',
        ),
    ],
)
def test_find_holds(
    history: list[_record.Record],
    enforce_from: datetime | None,
    holds: list[_flagging.Hold],
) -> None:
    assert _flagging.find_holds(history, enforce_from) == holds


def _summary(time: str, transcript: str, **source: object) -> dict[str, object]:
    return {
        'time': time,
        'subject': 'alpha',
        'type': 'summary',
        'topic': 'work',
        'title': 'Work',
        'text': f'At {time}.',
        'audience': 'team',
        'source': {'transcript': transcript, **source},
    }


def test_leave_out_held(tmp_path: Path) -> None:
    flag = _at_time(_flag('contaminated', _refused('r1', 40)), 41)
    cleared = _at_time(_flag('cleared', _refused('r1', 40), by='karl'), 50)
    raw = [
        _summary('2026-12-01T11:30:00Z', 'a'),
        _summary('2026-12-01T11:45:00Z', 'a'),
        _summary('2026-12-01T11:45:00Z', 'other'),
        _summary('2026-12-01T11:45:00Z', 'c', session='local_1'),
        json.loads(flag.to_json()),
        json.loads(cleared.to_json()),
        _summary('2026-12-01T12:55:00Z', 'a'),
    ]
    shown = _flagging.leave_out_held(raw, SWITCH_ON, tmp_path)
    assert [record['text'] for record in shown if record['type'] == 'summary'] == [
        'At 2026-12-01T11:30:00Z.',
        'At 2026-12-01T11:45:00Z.',
        'At 2026-12-01T12:55:00Z.',
    ]
    assert raw[2] in shown
    assert len(shown) == 5
    assert _flagging.leave_out_held(raw, None, tmp_path) == raw


def test_leave_out_held__transcripts_that_cant_be_found(tmp_path: Path) -> None:
    """Each of the session's records that can be read names some, whatever became of
    their files."""
    write_session(tmp_path, 'old', sessionId='local_1', cliSessionId='earlier')
    write_session(tmp_path, 'new', sessionId='local_1', cliSessionId='current')
    write_session(tmp_path, 'broken', sessionId='local_1').write_text('{')
    raw = [
        json.loads(_at_time(_flag('contaminated', _refused('r1', 40)), 41).to_json()),
        _summary('2026-12-01T12:55:00Z', 'earlier'),
        _summary('2026-12-01T12:55:00Z', 'current'),
        _summary('2026-12-01T12:55:00Z', 'other'),
    ]
    shown = _flagging.leave_out_held(raw, SWITCH_ON, tmp_path)
    assert shown == [raw[0], raw[3]]


def test_leave_out_held__merges_the_holds_of_sessions_sharing_a_transcript(
    tmp_path: Path,
) -> None:
    def flag(
        session: str, state: _record.ContaminationState, minute: int
    ) -> dict[str, object]:
        record = _flagging.make_record(
            'alpha',
            session,
            state,
            [_refused('r1', 40)],
            'team',
            by='karl' if state == 'cleared' else None,
        )
        raw: dict[str, object] = json.loads(_at_time(record, minute).to_json())
        return raw

    raw = [
        flag('local_1', 'contaminated', 41),
        flag('local_1', 'cleared', 45),
        flag('local_2', 'contaminated', 50),
        _summary('2026-12-01T12:55:00Z', 'a'),
    ]
    shown = _flagging.leave_out_held(raw, SWITCH_ON, tmp_path)
    assert raw[3] not in shown


def test_update__keeps_a_stop_whose_transcript_went() -> None:
    latest = _flag('contaminated', _refused('r1', 40), _refused('r2', 42))
    flags = claude_code.Flags(
        refusals=(
            claude_code.Refusal(
                message='r2', time=_refused('r2', 42).time, transcript='a'
            ),
        ),
        state='contaminated',
    )
    assert _flagging.update('alpha', 'local_1', flags, [latest], 'team') is None
