from supercompactor import Record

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
