"""A subject's current state, derived from its records.

The latest record on a topic wins, by when what it describes happened (its
``as_of``, or else its ``time``), so a backfilled record about the past doesn't
override a newer one. A topic whose latest record is ``needs_user`` needs the
user until a later record on it says otherwise, and one whose latest record is
``topic_dormant`` is parked until another arrives. A ``contaminated`` topic needs
the user while its flag stands, and is dormant once it ends; one that can't be
read stands. A topic whose latest record is backfilled is history: it's listed
apart, not as current.

A view limited to some audiences shows a topic only while its latest record is
in one of them, so neither a record's content nor the state it set reaches a
broader view than its own.
"""

import re
from . import _flagging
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


def _judge_topic(record: _record.Record) -> TopicState:
    """A topic's state by its latest record: a standing flag needs the user,
    and an ended one is dormant."""
    if record.type == 'contaminated':
        state: TopicState = (
            'needs_user' if record.state in _record.STANDING_STATES else 'dormant'
        )
    else:
        state = _STATES.get(record.type, 'open')
    return state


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

    @property
    def backfill(self) -> bool:
        """The topic hasn't been seen since a catch-up, so it may be stale."""
        return self.latest.backfill


@dataclass(frozen=True)
class Snapshot:
    subject: str
    updated: datetime
    """When the latest thing its records describe happened."""

    topics: tuple[Topic, ...]
    """The most recent first, by when their latest record's events happened."""

    skipped: int
    """Records left out for an unknown type, or failing validation."""


def build(
    subject: str,
    raw_records: Iterable[dict[str, object]],
    audiences: frozenset[str] | None = None,
) -> Snapshot | None:
    """A subject's snapshot from its records, in append order.

    Args:
        raw_records: The subject's records, in append order, which breaks ties.
        audiences: If given, only topics whose latest record is for one of these
            audiences are shown.

    Returns:
        None if no topic is shown.

    Raises:
        StoreError: A ``contaminated`` record can't be read and doesn't name its
            session.
    """
    parsed = _flagging.parse_records(
        raw for raw in raw_records if raw.get('type') != 'holding'
    )
    latest = _record.find_latest(record for record in parsed if record is not None)
    skipped = parsed.count(None)
    topics = tuple(
        Topic(slug=slug, state=_judge_topic(record), latest=record)
        for slug, record in sorted(
            reversed(latest.items()),
            key=lambda item: item[1].happened,
            reverse=True,
        )
        if audiences is None or record.audience in audiences
    )
    return (
        Snapshot(
            subject=subject,
            updated=max(topic.latest.happened for topic in topics),
            topics=topics,
            skipped=skipped,
        )
        if topics
        else None
    )


def _format_time(time: datetime) -> str:
    return time.strftime('%Y-%m-%d %H:%MZ')


def _code_span(text: str) -> str:
    """Text as a Markdown code span, fenced by more backticks than any run in it."""
    fence = '`' * (max((len(run) for run in re.findall('`+', text)), default=0) + 1)
    pad = ' ' if text.startswith('`') or text.endswith('`') else ''
    return f'{fence}{pad}{text}{pad}{fence}'


def _render_ask(record: _record.Record) -> list[str]:
    """A wait's action, whether it blocks nothing, and the call a permission check
    refused, as paragraphs under its title."""
    parts = [
        part
        for part in (
            f'**Action:** {record.action}' if record.action else '',
            '(not blocking)' if record.blocking is False else '',
        )
        if part
    ]
    paragraphs = [
        paragraph
        for paragraph in (
            ' '.join(parts),
            f'**Refused:** {_code_span(record.refused)}' if record.refused else '',
        )
        if paragraph
    ]
    return [line for paragraph in paragraphs for line in ('', paragraph)]


def _render_topic(topic: Topic) -> list[str]:
    record = topic.latest
    status = f' ({record.status})' if record.status else ''
    lines = [
        f'### {topic.slug}: {record.title}{status}',
        *_render_ask(record),
        '',
        f'{record.text}',
        '',
        f'_{record.type}, {_format_time(record.happened)},'
        f' audience `{record.audience}`_',
    ]
    if record.links:
        lines.extend(['', *(f'- {link}' for link in record.links)])
    return lines


def _render_listed(topic: Topic) -> str:
    """A topic in one line, with its state if it's backfilled."""
    state = f'{topic.latest.type}, ' if topic.backfill else ''
    return (
        f'- **{topic.slug}:** {topic.latest.title}'
        f' ({state}{_format_time(topic.latest.happened)})'
    )


def render_markdown(snapshot: Snapshot) -> str:
    """A snapshot as Markdown.

    Current topics needing someone and open ones are in full, a wait with its
    action and any refused call under its title; dormant ones are listed, and so
    are backfilled ones, apart, since they may be stale.
    """
    lines = [f'# {snapshot.subject}', '', f'Updated {_format_time(snapshot.updated)}']
    current = [topic for topic in snapshot.topics if not topic.backfill]
    for state, heading in _HEADINGS.items():
        topics = [topic for topic in current if topic.state == state]
        if topics:
            lines.extend(['', f'## {heading}'])
            if state == 'dormant':
                lines.extend(['', *(_render_listed(topic) for topic in topics)])
            else:
                for topic in topics:
                    lines.extend(['', *_render_topic(topic)])
    backfilled = [topic for topic in snapshot.topics if topic.backfill]
    if backfilled:
        lines.extend(
            [
                '',
                '## Backfilled, not seen since',
                '',
                *(_render_listed(topic) for topic in backfilled),
            ],
        )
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
                    'backfill': topic.backfill,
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
