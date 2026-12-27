"""The record (δ): one typed entry about a subject."""

import pydantic
import pydantic_core
import typing
from collections.abc import Iterable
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
    'flagged',
    'holding',
]
"""The curated record types. The set grows by PR; a writer doesn't coin one."""

RECORD_TYPES: frozenset[str] = frozenset(typing.get_args(RecordType))

ModelRecordType = Literal[
    'summary',
    'decision',
    'needs_user',
    'needs_orchestrator',
    'topic_dormant',
]
"""The types a summarizer's model writes: all but ``flagged``, which comes from
a session's transcripts, never from reading them, and ``holding``, which
records when holding flagged sessions was switched on."""

STANDING_FLAGS: frozenset[str] = frozenset({'flagged', 'looks_clean'})
"""The ``flagged`` record states that only a person ends."""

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


def _check_one_line(value: str) -> str:
    if len(value.splitlines()) > 1:
        raise ValueError('needs to be one line')
    return value


_Line = Annotated[_Text, pydantic.AfterValidator(_check_one_line)]
"""Text on one line."""

FlagState = Literal['flagged', 'looks_clean', 'cleared']
"""A ``flagged`` record's state: ``flagged`` while a reply the model's
safeguards stopped is in the session's live context; ``looks_clean`` once a
rewind undid it or a fresh context put it behind; and ``cleared`` once a person
cleared it. Only a person clears ``flagged`` or ``looks_clean``, and a flag
stays with its session, whatever session its subject moves to."""


class Source(pydantic.BaseModel):
    """Where in a transcript a record comes from, for a reader to verify it."""

    model_config = pydantic.ConfigDict(extra='allow', frozen=True)

    transcript: _Text
    """The transcript's ID."""

    first: _Text | None = None
    """The first message the record covers."""

    last: _Text | None = None
    """The last message the record covers."""

    after: _Text | None = None
    """From ``drive``, the cursor the record's window was read after; None for
    a window read without one."""

    end: _Text | None = None
    """From ``drive``, the cursor at the record's window's end."""

    session: _Text | None = None
    """From ``drive``, the session the window was read from."""


class Refused(pydantic.BaseModel):
    """A reply the model's safeguards stopped, as a ``flagged`` record names it."""

    model_config = pydantic.ConfigDict(extra='forbid', frozen=True)

    message: _Text
    """The reply's message ID."""

    time: _Text
    """Its timestamp, as the transcript holds it."""

    transcript: _Text
    """The ID of the transcript holding it."""

    kind: Literal['reply', 'call'] = 'reply'
    """``reply`` for a reply in the session's transcripts; ``call`` for a
    summary call on the session's window, whose ``message`` is the window's
    first message and ``transcript`` its transcript."""


def _to_utc(value: datetime) -> datetime:
    if value.tzinfo is None:
        raise ValueError('time needs a timezone, such as Z')
    return value.astimezone(UTC)


def _format_time(value: datetime) -> str:
    return value.strftime('%Y-%m-%dT%H:%M:%SZ')


_Time = Annotated[
    datetime,
    pydantic.AfterValidator(_to_utc),
    pydantic.PlainSerializer(_format_time),
]
"""A UTC time, written to the second, such as ``2026-12-01T14:02:10Z``."""


class Record(pydantic.BaseModel):
    """One record, as a summarizer writes it.

    Fields a reader doesn't know are kept, so the envelope can grow without a
    schema change; readers ignore them.
    """

    model_config = pydantic.ConfigDict(extra='allow', frozen=True)

    time: _Time
    """When the summarizer wrote it."""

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

    as_of: _Time | None = None
    """When what it describes happened, if well before ``time``: the time of its
    last source message."""

    backfill: bool = False
    """Written while catching up on past turns, so not news to a reader."""

    proposed_type: _Text | None = None
    """On a ``summary``, the type the summarizer would have used had it existed."""

    action: _Line | None = None
    """On a ``needs_*`` record, the one thing the waited-on party is to do, as an
    imperative naming its object, such as ``Merge or hold example-org/service#59``."""

    blocking: bool | None = None
    """On a ``needs_*`` record, whether the wait holds up the subject: ``False``
    when the ask blocks nothing, and None when unknown."""

    refused: _Line | None = None
    """On a ``needs_*`` record, the tool call a permission check refused, which the
    subject waits for its user to approve, verbatim on one line. It's transcript
    text: a reader shows it and never runs it."""

    session: _Text | None = None
    """On a ``flagged`` record, the session it's about."""

    state: FlagState | None = None
    """On a ``flagged`` record, the flag's state."""

    refusals: tuple[Refused, ...] = ()
    """On a ``flagged`` record, the session's stopped replies, in order."""

    by: _Line | None = None
    """On a ``flagged`` record a person wrote, to clear the flag or to hold the
    session, who wrote it."""

    enforce_from: _Time | None = None
    """On a ``holding`` record, when holding flagged sessions was switched on."""

    @pydantic.model_validator(mode='after')
    def _check(self) -> Self:
        if self.proposed_type is not None and self.type != 'summary':
            raise ValueError('proposed_type goes only on a summary')
        if self.proposed_type in RECORD_TYPES:
            raise ValueError(f'{self.proposed_type!r} is a type already; use it')
        if self.action is not None and not self.type.startswith('needs_'):
            raise ValueError('action goes only on a needs_* record')
        if self.blocking is not None and not self.type.startswith('needs_'):
            raise ValueError('blocking goes only on a needs_* record')
        if self.refused is not None and not self.type.startswith('needs_'):
            raise ValueError('refused goes only on a needs_* record')
        is_flag = self.type == 'flagged'
        if is_flag != (self.state is not None) or is_flag != (self.session is not None):
            raise ValueError('session and state go on a flagged record, and only there')
        if self.refusals and not is_flag:
            raise ValueError('refusals go only on a flagged record')
        if self.by is not None and not is_flag:
            raise ValueError('by goes only on a flagged record')
        if (self.type == 'holding') != (self.enforce_from is not None):
            raise ValueError('enforce_from goes on a holding record, and only there')
        if self.as_of is not None and self.as_of > self.time:
            raise ValueError('as_of is after time, when the record was written')
        return self

    @property
    def happened(self) -> datetime:
        """When what the record describes happened: ``as_of``, or else ``time``."""
        return self.as_of or self.time

    def to_json(self) -> str:
        """The record as one JSON line, leaving out optional fields not set."""
        return self.model_dump_json(exclude_defaults=True)


def _describe_error(detail: pydantic_core.ErrorDetails) -> str:
    location = '.'.join(str(part) for part in detail['loc']) or 'record'
    return f'{location}: {detail['msg']}'


def describe_errors(error: pydantic.ValidationError) -> str:
    """A validation error's details on one line, such as ``topic: String should
    match pattern …``."""
    return '; '.join(
        _describe_error(detail) for detail in error.errors(include_url=False)
    )


def parse_stored(raw: dict[str, object]) -> Record | None:
    """A stored record, or None for one of an unknown type or failing validation."""
    record = None
    if raw.get('type') in RECORD_TYPES:
        try:
            record = Record.model_validate(raw)
        except pydantic.ValidationError:
            pass
    return record


def find_latest(records: Iterable[Record]) -> dict[str, Record]:
    """Each topic's latest record, by when what it describes happened.

    Ties go to the later record. Topics come in the order their latest record
    was found.
    """
    latest: dict[str, Record] = {}
    for record in records:
        if (
            record.topic not in latest
            or record.happened >= latest[record.topic].happened
        ):
            latest.pop(record.topic, None)
            latest[record.topic] = record
    return latest
