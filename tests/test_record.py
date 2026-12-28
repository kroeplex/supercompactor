import json
import pydantic
import pytest
from datetime import UTC
from datetime import datetime
from supercompactor import Record
from supercompactor import _record
from tests._records import RECORD_FIELDS
from tests._records import make_record


def test_Record__requires_time() -> None:
    with pytest.raises(pydantic.ValidationError, match='time'):
        Record.model_validate(make_record().model_dump(exclude={'time'}))


def test_Record__converts_time_to_utc() -> None:
    record = make_record(time='2026-12-01T06:00:00-06:00')
    assert record.time == datetime(2026, 12, 1, 12, tzinfo=UTC)


@pytest.mark.parametrize(
    'fields',
    [
        pytest.param({'time': '2026-12-01T12:00:00'}, id='naive-time'),
        pytest.param({'type': 'progress'}, id='unknown-type'),
        pytest.param({'audience': ''}, id='empty-audience'),
        pytest.param({'topic': 'Release Notes'}, id='topic-not-a-slug'),
        pytest.param({'subject': '../etc'}, id='subject-not-path-safe'),
        pytest.param(
            {'type': 'decision', 'proposed_type': 'risk'}, id='proposed-off-summary'
        ),
        pytest.param({'proposed_type': 'decision'}, id='proposed-existing-type'),
        pytest.param({'continues': 'Not A Slug'}, id='continues-not-a-slug'),
        pytest.param({'type': 'needs_user', 'action': ' '}, id='action-empty'),
        pytest.param(
            {'type': 'needs_user', 'action': 'Merge the fix\nthen tag it'},
            id='action-multi-line',
        ),
        pytest.param(
            {'type': 'needs_user', 'action': 'Merge the fix\rthen tag it'},
            id='action-carriage-return',
        ),
        pytest.param({'type': 'needs_user', 'refused': ' '}, id='refused-empty'),
        pytest.param(
            {'type': 'needs_user', 'refused': 'git commit -m "Fix\nthe loop"'},
            id='refused-multi-line',
        ),
    ],
)
def test_Record__rejects(fields: dict[str, object]) -> None:
    with pytest.raises(pydantic.ValidationError):
        make_record(**fields)


@pytest.mark.parametrize('record_type', ['needs_user', 'needs_orchestrator'])
def test_Record__action_and_blocking(record_type: str) -> None:
    record = make_record(
        type=record_type,
        action=' Merge or hold example-org/service#59 ',
        blocking=False,
    )
    data = json.loads(record.to_json())
    assert data['action'] == 'Merge or hold example-org/service#59'
    assert data['blocking'] is False

    blocking = make_record(type=record_type, blocking=True)
    assert json.loads(blocking.to_json())['blocking'] is True

    unset = json.loads(make_record(type=record_type).to_json())
    assert 'action' not in unset
    assert 'blocking' not in unset


@pytest.mark.parametrize('record_type', ['needs_user', 'needs_orchestrator'])
def test_Record__refused(record_type: str) -> None:
    record = make_record(
        type=record_type, refused=' gh pr merge 12 --repo example-org/app --squash '
    )
    data = json.loads(record.to_json())
    assert data['refused'] == 'gh pr merge 12 --repo example-org/app --squash'
    assert Record.model_validate_json(record.to_json()) == record

    unset = json.loads(make_record(type=record_type).to_json())
    assert 'refused' not in unset


@pytest.mark.parametrize('record_type', ['summary', 'decision', 'topic_dormant'])
@pytest.mark.parametrize(
    'fields',
    [
        pytest.param({'action': 'Merge or hold example-org/service#59'}, id='action'),
        pytest.param({'blocking': False}, id='blocking'),
        pytest.param(
            {'refused': 'gh pr merge 12 --repo example-org/app --squash'},
            id='refused',
        ),
    ],
)
def test_Record__rejects_ask_fields_off_a_needs_record(
    record_type: str, fields: dict[str, object]
) -> None:
    with pytest.raises(pydantic.ValidationError, match='goes only on a needs_'):
        make_record(type=record_type, **fields)


def test_Record__requires_audience() -> None:
    fields = make_record().model_dump()
    del fields['audience']
    with pytest.raises(pydantic.ValidationError, match='audience'):
        Record.model_validate(fields)


def test_Record__to_json__leaves_out_unset_optional_fields() -> None:
    assert json.loads(make_record().to_json()) == RECORD_FIELDS


def test_Record__to_json__keeps_fields_it_does_not_know() -> None:
    record = make_record(priority='high', links=['https://example.com/1'])
    data = json.loads(record.to_json())
    assert data['priority'] == 'high'
    assert data['links'] == ['https://example.com/1']


def test_Record__source() -> None:
    record = make_record(source={'transcript': 't1', 'first': 'u1', 'last': 'a9'})
    assert json.loads(record.to_json())['source'] == {
        'transcript': 't1',
        'first': 'u1',
        'last': 'a9',
    }
    with pytest.raises(pydantic.ValidationError):
        make_record(source={'first': 'u1'})


def test_Record__as_of_and_backfill() -> None:
    record = make_record(as_of='2026-11-30T10:00:00Z', backfill=True)
    assert record.happened == record.as_of
    assert json.loads(record.to_json())['as_of'] == '2026-11-30T10:00:00Z'
    assert make_record().happened == make_record().time
    assert 'as_of' not in json.loads(make_record().to_json())


def test_Record__rejects_as_of_after_time() -> None:
    with pytest.raises(pydantic.ValidationError, match='as_of'):
        make_record(as_of='2026-12-02T00:00:00Z')


def test_Record__a_flag() -> None:
    refused = {'message': 'r1', 'time': '2026-12-01T12:00:00Z', 'transcript': 'a'}
    record = make_record(
        type='contaminated',
        session='s1',
        reason='refusal',
        state='cleared',
        evidence=[refused],
        by='portal',
    )
    assert record.evidence[0].message == 'r1'
    assert json.loads(record.to_json())['by'] == 'portal'


@pytest.mark.parametrize(
    ('fields', 'match'),
    [
        pytest.param(
            {'type': 'contaminated', 'session': 's1', 'reason': 'refusal'},
            'session, reason and state',
            id='no-state',
        ),
        pytest.param(
            {'type': 'contaminated', 'reason': 'refusal', 'state': 'contaminated'},
            'session, reason and state',
            id='no-session',
        ),
        pytest.param(
            {'type': 'contaminated', 'session': 's1', 'state': 'contaminated'},
            'session, reason and state',
            id='no-reason',
        ),
        pytest.param(
            {'session': 's1', 'state': 'contaminated'},
            'session, reason and state',
            id='off-a-mark',
        ),
        pytest.param(
            {'evidence': [{'message': 'r1', 'time': 't', 'transcript': 'a'}]},
            'evidence goes only',
            id='evidence',
        ),
        pytest.param(
            {'by': 'me'},
            'by goes only',
            id='by',
        ),
        pytest.param(
            {'type': 'holding'},
            'a holding record needs enforce_from',
            id='holding',
        ),
    ],
)
def test_Record__rejects_flag_fields_out_of_place(
    fields: dict[str, object], match: str
) -> None:
    with pytest.raises(pydantic.ValidationError, match=match):
        make_record(**fields)


def test_parse_stored__reads_a_flagged_record_as_contaminated() -> None:
    record = _record.parse_stored(
        {
            'time': '2026-12-01T12:00:00Z',
            'subject': 'alpha',
            'type': 'flagged',
            'topic': 'flagged_local_1',
            'title': 'Stopped',
            'text': 'Stopped.',
            'audience': 'team',
            'session': 'local_1',
            'state': 'flagged',
            'refusals': [{'message': 'r1', 'time': 't', 'transcript': 'a'}],
        }
    )
    assert record is not None
    assert (
        record.type,
        record.reason,
        record.state,
        record.topic,
        [evidence.message for evidence in record.evidence],
    ) == (
        'contaminated',
        'refusal',
        'contaminated',
        'contaminated_refusal_local_1',
        ['r1'],
    )
