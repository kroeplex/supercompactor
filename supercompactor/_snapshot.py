"""A subject's current state, derived from its records.

The latest record on a topic wins. A topic whose latest record is ``needs_user``
needs the user until a later record on it says otherwise, and one whose latest
record is ``topic_dormant`` is parked until another arrives.

A view limited to some audiences shows a topic only while its latest record is
in one of them, so neither a record's content nor the state it set reaches a
broader view than its own.
"""

import pydantic
from . import _record
from collections.abc import Iterable
from collections.abc import Sequence
from dataclasses import dataclass
from datetime import datetime
from typing import Literal

TopicState = Literal['needs_user', 'needs_orchestrator', 'open', 'dormant']

_STATES: dict[str, TopicState] = {
    'needs_user': 'needs_user',
    'needs_orchestrator': 'needs_orchestrator',
    'topic_dormant': 'dormant',
}
"""A topic's state by its latest record's type; any other type leaves it open."""

_HEADINGS: dict[TopicState, str] = {
    'needs_user': 'Needs the user',
    'needs_orchestrator': 'Needs the orchestrator',
    'open': 'Open',
    'dormant': 'Dormant',
}


@dataclass(frozen=True)
class Topic:
    slug: str
    state: TopicState
    latest: _record.Record
    """The latest record on the topic, which decides its state."""


@dataclass(frozen=True)
class Snapshot:
    subject: str
    updated: datetime
    """When the subject's latest record was written."""

    topics: tuple[Topic, ...]
    """Most recently updated first."""

    skipped: int
    """Records left out for an unknown type, or failing validation."""


def _parse(raw: dict[str, object]) -> _record.Record | None:
    record = None
    if raw.get('type') in _record.RECORD_TYPES:
        try:
            record = _record.Record.model_validate(raw)
        except pydantic.ValidationError:
            pass
    return record


def build(
    subject: str,
    raw_records: Iterable[dict[str, object]],
    audiences: frozenset[str] | None = None,
) -> Snapshot | None:
    """A subject's snapshot from its records, in append order.

    Args:
        audiences: If given, only topics whose latest record is for one of these
            audiences are shown.

    Returns:
        None if no topic is shown.
    """
    latest: dict[str, _record.Record] = {}
    skipped = 0
    for raw in raw_records:
        record = _parse(raw)
        if record is None:
            skipped += 1
        else:
            latest.pop(record.topic, None)
            latest[record.topic] = record
    topics = tuple(
        Topic(slug=slug, state=_STATES.get(record.type, 'open'), latest=record)
        for slug, record in reversed(latest.items())
        if audiences is None or record.audience in audiences
    )
    return (
        Snapshot(
            subject=subject,
            updated=max(topic.latest.time for topic in topics),
            topics=topics,
            skipped=skipped,
        )
        if topics
        else None
    )


def _format_time(time: datetime) -> str:
    return time.strftime('%Y-%m-%d %H:%MZ')


def _render_topic(topic: Topic) -> list[str]:
    record = topic.latest
    status = f' ({record.status})' if record.status else ''
    lines = [
        f'### {topic.slug}: {record.title}{status}',
        '',
        f'{record.text}',
        '',
        f'_{record.type}, {_format_time(record.time)}, audience `{record.audience}`_',
    ]
    if record.links:
        lines.extend(['', *(f'- {link}' for link in record.links)])
    return lines


def _render_dormant(topic: Topic) -> str:
    return (
        f'- **{topic.slug}:** {topic.latest.title}'
        f' ({_format_time(topic.latest.time)})'
    )


def render_markdown(snapshot: Snapshot) -> str:
    """A snapshot as Markdown, with open topics in full and dormant ones listed."""
    lines = [f'# {snapshot.subject}', '', f'Updated {_format_time(snapshot.updated)}']
    for state, heading in _HEADINGS.items():
        topics = [topic for topic in snapshot.topics if topic.state == state]
        if topics:
            lines.extend(['', f'## {heading}'])
            if state == 'dormant':
                lines.extend(['', *(_render_dormant(topic) for topic in topics)])
            else:
                for topic in topics:
                    lines.extend(['', *_render_topic(topic)])
    if snapshot.skipped:
        lines.extend(['', f'_Skipped {snapshot.skipped} unknown or invalid records._'])
    return '\n'.join(lines) + '\n'


def to_json(snapshots: Sequence[Snapshot]) -> list[dict[str, object]]:
    """Snapshots as JSON-ready objects."""
    return [
        {
            'subject': snapshot.subject,
            'updated': snapshot.updated.strftime('%Y-%m-%dT%H:%M:%SZ'),
            'topics': [
                {
                    'topic': topic.slug,
                    'state': topic.state,
                    'record': topic.latest.model_dump(
                        mode='json', exclude_defaults=True
                    ),
                }
                for topic in snapshot.topics
            ],
            'skipped': snapshot.skipped,
        }
        for snapshot in snapshots
    ]
