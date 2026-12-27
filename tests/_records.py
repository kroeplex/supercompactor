from datetime import datetime
from supercompactor import Record
from supercompactor import _flagging
from supercompactor import _record

RECORD_FIELDS: dict[str, object] = {
    'time': '2026-12-01T12:00:00Z',
    'subject': 'alpha',
    'type': 'summary',
    'topic': 'release_notes',
    'title': 'Write the release notes',
    'text': 'Drafted the notes.',
    'audience': 'team',
}
"""A valid record's required fields."""


def make_record(**fields: object) -> Record:
    """A valid record, with ``fields`` overriding the defaults."""
    return Record.model_validate({**RECORD_FIELDS, **fields})


def make_model_record(last: str, **fields: object) -> dict[str, object]:
    """A record as the model returns it for ``drive``, its last message at
    ``last``, with ``fields`` overriding the defaults."""
    return {
        'type': 'summary',
        'topic': 'deploy',
        'title': 'Deploy the service',
        'text': 'Deployed it.',
        'audience': 'team',
        'last': last,
        **fields,
    }


def make_clear(flag: dict[str, object], time: datetime) -> _record.Record:
    """Karl's clear of a stored ``flagged`` record of ``alpha``'s ``local_1``,
    made at ``time``."""
    cleared = _flagging.make_record(
        'alpha',
        'local_1',
        'cleared',
        _record.Record.model_validate(flag).refusals,
        'team',
        by='karl',
    )
    return cleared.model_copy(update={'time': time})
