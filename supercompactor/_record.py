"""The record (δ): one typed entry about a subject."""

import pydantic
import typing
from datetime import UTC
from datetime import datetime
from typing import Annotated
from typing import Literal
from typing import Self

RecordType = Literal[
    'summary',
    'decision',
    'needs_user',
    'needs_orchestrator',
    'topic_dormant',
]
"""The curated record types. The set grows by PR; a writer doesn't coin one."""

RECORD_TYPES: frozenset[str] = frozenset(typing.get_args(RecordType))

SubjectId = Annotated[
    str,
    pydantic.StringConstraints(pattern=r'^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$'),
]
"""A subject's ID, also its directory name in a store, so it's path-safe."""

TopicSlug = Annotated[
    str,
    pydantic.StringConstraints(pattern=r'^[a-z0-9]+(_[a-z0-9]+)*$', max_length=64),
]
"""A summarizer's snake_case name for a topic, unique within its subject."""

_Text = Annotated[str, pydantic.StringConstraints(strip_whitespace=True, min_length=1)]


class Source(pydantic.BaseModel):
    """Where in a transcript a record comes from, for a reader to verify it."""

    model_config = pydantic.ConfigDict(extra='allow', frozen=True)

    transcript: _Text
    """The transcript's ID."""

    first: _Text | None = None
    """The first message the record covers."""

    last: _Text | None = None
    """The last message the record covers."""


def _to_utc(value: datetime) -> datetime:
    if value.tzinfo is None:
        raise ValueError('time needs a timezone, such as Z')
    return value.astimezone(UTC)


class Record(pydantic.BaseModel):
    """One record, as a summarizer writes it.

    Fields a reader doesn't know are kept, so the envelope can grow without a
    schema change; readers ignore them.
    """

    model_config = pydantic.ConfigDict(extra='allow', frozen=True)

    time: Annotated[datetime, pydantic.AfterValidator(_to_utc)]
    """When the summarizer wrote it; now, if left out."""

    subject: SubjectId
    type: RecordType
    topic: TopicSlug
    title: _Text
    """The topic's current title, which can change as the topic evolves."""

    text: _Text
    """What happened, in a few sentences."""

    audience: _Text
    """Who may see it: a label from the consumer's audience hints."""

    status: _Text | None = None
    """A short status phrase."""

    links: tuple[_Text, ...] = ()
    """Links seen in the transcript: hints, not the topic model."""

    continues: TopicSlug | None = None
    """A topic of the same subject that this one carries on from."""

    related: tuple[TopicSlug, ...] = ()
    """Other topics of the same subject."""

    source: Source | None = None

    proposed_type: _Text | None = None
    """On a ``summary``, the type the summarizer would have used had it existed."""

    @pydantic.model_validator(mode='before')
    @classmethod
    def _default_time(cls, data: object) -> object:
        if isinstance(data, dict) and 'time' not in data:
            data = {**data, 'time': datetime.now(UTC)}
        return data

    @pydantic.model_validator(mode='after')
    def _check_proposed_type(self) -> Self:
        if self.proposed_type is not None and self.type != 'summary':
            raise ValueError('proposed_type goes only on a summary')
        if self.proposed_type in RECORD_TYPES:
            raise ValueError(f'{self.proposed_type!r} is a type already; use it')
        return self

    @pydantic.field_serializer('time')
    def _serialize_time(self, value: datetime) -> str:
        return value.strftime('%Y-%m-%dT%H:%M:%SZ')

    def to_json(self) -> str:
        """The record as one JSON line, leaving out optional fields not set."""
        return self.model_dump_json(exclude_defaults=True)
