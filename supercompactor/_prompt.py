"""The prompt ``drive`` sends with each window, following the packaged
instructions' *Each request*.

The open topics stand in for a session's memory across wakes: each open or
waiting topic's latest record goes in full, and recently dormant topics by slug
and title only, so the prompt doesn't grow over the subject's life. Records and
the window go in as JSON, so their text can't pass for the prompt's own
structure.
"""

import json
from . import _blanking
from . import _snapshot
from collections.abc import Mapping
from collections.abc import Sequence

DORMANT_LISTED = 20
"""How many of the most recently dormant topics the prompt lists."""

_UNSHOWN_FIELDS = frozenset({'subject', 'source'})
"""A topic's record fields the prompt leaves out: the driver's bookkeeping."""


def _render_record(topic: _snapshot.Topic) -> str:
    fields = topic.latest.model_dump(
        mode='json',
        exclude_defaults=True,
        exclude=set(_UNSHOWN_FIELDS),
    )
    return json.dumps(fields, ensure_ascii=False)


def _render_topics(topics: Sequence[_snapshot.Topic]) -> list[str]:
    current = [topic for topic in topics if topic.state != 'dormant']
    dormant = [topic for topic in topics if topic.state == 'dormant']
    return [
        '# Open topics',
        '',
        *([_render_record(topic) for topic in current] or ['None.']),
        '',
        '# Recently dormant topics',
        '',
        *(
            [
                json.dumps(
                    {'topic': topic.slug, 'title': topic.latest.title},
                    ensure_ascii=False,
                )
                for topic in dormant[:DORMANT_LISTED]
            ]
            or ['None.']
        ),
    ]


def _render_reassert(topics: Sequence[_snapshot.Topic]) -> list[str]:
    """The topics a live window asks to re-assert: those still open or waiting
    whose latest record is backfilled."""
    backfilled = [
        topic for topic in topics if topic.backfill and topic.state != 'dormant'
    ]
    return (
        [
            '',
            '# Re-assert',
            '',
            'These topics\' latest records were written while catching up. Write'
            ' a live record on each one whose wait or work is still current.',
            '',
            *(f'- `{topic.slug}` ({topic.latest.type})' for topic in backfilled),
        ]
        if backfilled
        else []
    )


def build(
    subject: str,
    audience: Mapping[str, str],
    topics: Sequence[_snapshot.Topic],
    window: str,
    *,
    backfill: bool,
) -> str:
    """The prompt for one window.

    Args:
        audience: The audience labels, each with its hint.
        topics: The subject's topics, the most recent first, as its snapshot
            orders them.
        window: The window's lines, as ``turns`` prints them.
        backfill: Whether the window is backfill, with more after it.
    """
    kind = (
        'Backfill: past turns being caught up on, with more after them.'
        if backfill
        else 'Live.'
    )
    lines = [
        '# Subject',
        '',
        f'`{subject}`',
        '',
        '# Audience',
        '',
        *(f'- `{label}`: {hint}' for label, hint in audience.items()),
        '',
        '# Window',
        '',
        kind,
        '',
        *_render_topics(topics),
        *([] if backfill else _render_reassert(topics)),
        '',
        '# Transcript',
        '',
        json.dumps(window, ensure_ascii=False),
    ]
    return _blanking.blank('\n'.join(lines) + '\n')
