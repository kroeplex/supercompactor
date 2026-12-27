import json
import pytest
from datetime import UTC
from datetime import datetime
from pathlib import Path
from supercompactor import _flagging
from supercompactor import _record
from supercompactor import claude_code

SWITCH_ON = datetime(2026, 12, 1, 12, 30, tzinfo=UTC)


def _refused(message: str, minute: int, kind: str = 'reply') -> _record.Refused:
    return _record.Refused.model_validate(
        {
            'message': message,
            'time': f'2026-12-01T12:{minute:02d}:00.000Z',
            'transcript': 'a',
            'kind': kind,
        }
    )


def _flag(
    state: _record.FlagState, *refused: _record.Refused, by: str | None = None
) -> _record.Record:
    return _flagging.make_record('alpha', 'local_1', state, refused, 'team', by=by)


def test_name_topic() -> None:
    assert _flagging.name_topic('local_9cB-1') == 'flagged_local_9cb_1'
    assert len(_flagging.name_topic('x' * 100)) == 64


_LOOKS_CLEAN = claude_code.Flags(
    (claude_code.Refusal('r1', '2026-12-01T12:01:00.000Z', 'a'),), 'looks_clean'
)


@pytest.mark.parametrize(
    ('flags', 'history', 'expected'),
    [
        (claude_code.Flags((), None), [], None),
        (claude_code.Flags((), None), [_flag('flagged', _refused('r1', 1))], None),
        (_LOOKS_CLEAN, [_flag('flagged', _refused('r1', 1))], 'looks_clean'),
        (_LOOKS_CLEAN, [_flag('looks_clean', _refused('r1', 1))], None),
        (_LOOKS_CLEAN, [_flag('cleared', _refused('r1', 1))], None),
        (_LOOKS_CLEAN, [], 'looks_clean'),
        (
            _LOOKS_CLEAN,
            [_flag('flagged', _refused('r1', 1), _refused('w1', 2, 'call'))],
            None,
        ),
        (
            _LOOKS_CLEAN,
            [_flag('looks_clean', _refused('r1', 1), _refused('w1', 2, 'call'))],
            'flagged',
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
    history = [_flag('flagged', _refused('r1', 1), _refused('w1', 2, 'call'))]
    record = _flagging.record_stopped_call(
        'alpha',
        'local_1',
        _LOOKS_CLEAN,
        history,
        _refused('w2', 3, 'call'),
        audience='team',
    )
    assert (record.state, [refused.message for refused in record.refusals]) == (
        'flagged',
        ['r1', 'w1', 'w2'],
    )


@pytest.mark.parametrize(
    ('history', 'enforce_from', 'held'),
    [
        pytest.param([], SWITCH_ON, False, id='none'),
        pytest.param([_flag('flagged', _refused('r1', 40))], None, False, id='off'),
        pytest.param([_flag('flagged', _refused('r1', 40))], SWITCH_ON, True, id='new'),
        pytest.param(
            [_flag('looks_clean', _refused('r1', 40))], SWITCH_ON, True, id='rewound'
        ),
        pytest.param(
            [_flag('flagged', _refused('r1', 10))],
            SWITCH_ON,
            False,
            id='before-the-switch',
        ),
        pytest.param(
            [
                _flag('flagged', _refused('r1', 10)),
                _flag('flagged', _refused('r1', 10), by='karl'),
            ],
            SWITCH_ON,
            True,
            id='held-by-a-person',
        ),
        pytest.param(
            [
                _flag('flagged', _refused('r1', 40)),
                _flag('cleared', _refused('r1', 40)),
            ],
            SWITCH_ON,
            False,
            id='cleared',
        ),
        pytest.param(
            [
                _flag('flagged', _refused('r1', 10), by='karl'),
                _flag('cleared', _refused('r1', 10), by='karl'),
                _flag('flagged', _refused('r1', 10), _refused('r2', 15)),
            ],
            SWITCH_ON,
            False,
            id='a-later-stop-before-the-switch',
        ),
        pytest.param(
            [
                _flag('flagged', _refused('r1', 40)),
                _flag('cleared', _refused('r1', 40)),
                _flag('flagged', _refused('r1', 40), _refused('r2', 45)),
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
        _flagging.find_enforce_from()


def test_list_flags_and_read_history() -> None:
    first = _flag('flagged', _refused('r1', 1))
    other = _flagging.make_record('alpha', 'local_2', 'flagged', (), 'team')
    cleared = _flag('cleared', _refused('r1', 1), by='karl')
    raw = [json.loads(record.to_json()) for record in (first, other, cleared)]
    assert [flag.state for flag in _flagging.list_flags(raw)] == ['cleared', 'flagged']
    assert [flag.state for flag in _flagging.read_history(raw, 'local_1')] == [
        'flagged',
        'cleared',
    ]
    assert _flagging.find_clear_time(
        _flagging.read_history(raw, 'local_1')
    ) == cleared.time.replace(microsecond=0)
