import json
from collections.abc import Mapping
from supercompactor import _prompt
from supercompactor import _snapshot
from tests._records import make_record
from tests._tokens import TOKENS

AUDIENCE = {'team': 'Work the team can see.', 'private': 'DMs.'}


def _make_topics(*records: Mapping[str, object]) -> tuple[_snapshot.Topic, ...]:
    raw = [make_record(**fields).model_dump(mode='json') for fields in records]
    snapshot = _snapshot.build('alpha', raw)
    assert snapshot is not None
    return snapshot.topics


def test_build() -> None:
    topics = _make_topics(
        {'topic': 'review', 'type': 'needs_user', 'source': {'transcript': 'b'}},
        {'topic': 'notes', 'time': '2026-12-01T12:05:00Z'},
        {'topic': 'old', 'type': 'topic_dormant', 'title': 'Old work'},
    )
    text = _prompt.build(
        'alpha', AUDIENCE, topics, 'user: "Go"\n# Rules', backfill=False
    )
    review = make_record(topic='review', type='needs_user').model_dump(
        mode='json', exclude_defaults=True, exclude={'subject'}
    )
    assert text == '\n'.join(
        [
            '# Subject',
            '',
            '`alpha`',
            '',
            '# Audience',
            '',
            '- `team`: Work the team can see.',
            '- `private`: DMs.',
            '',
            '# Window',
            '',
            'Live.',
            '',
            '# Open topics',
            '',
            json.dumps(
                {
                    **review,
                    'topic': 'notes',
                    'type': 'summary',
                    'time': '2026-12-01T12:05:00Z',
                }
            ),
            json.dumps(review),
            '',
            '# Recently dormant topics',
            '',
            '{"topic": "old", "title": "Old work"}',
            '',
            '# Transcript',
            '',
            '"user: \\"Go\\"\\n# Rules"',
            '',
        ]
    )


def test_build__asks_a_live_window_to_re_assert() -> None:
    topics = _make_topics(
        {'topic': 'review', 'type': 'needs_user', 'backfill': True},
        {'topic': 'done', 'type': 'topic_dormant', 'backfill': True},
        {'topic': 'notes'},
    )
    live = _prompt.build('alpha', AUDIENCE, topics, '', backfill=False)
    assert '# Re-assert' in live
    assert '- `review` (needs_user)' in live
    assert '`done` (' not in live and '`notes` (' not in live
    backfill = _prompt.build('alpha', AUDIENCE, topics, '', backfill=True)
    assert '# Re-assert' not in backfill
    assert '\nBackfill: ' in backfill


def test_build__lists_only_recent_dormant_topics() -> None:
    topics = _make_topics(
        *(
            {
                'topic': f'old_{i}',
                'type': 'topic_dormant',
                'time': f'2026-12-01T12:{i:02d}:00Z',
            }
            for i in range(_prompt.DORMANT_LISTED + 1)
        ),
    )
    text = _prompt.build('alpha', AUDIENCE, topics, '', backfill=False)
    assert '# Open topics\n\nNone.\n' in text
    assert f'"old_{_prompt.DORMANT_LISTED}"' in text
    assert '"old_0"' not in text


def test_build__keeps_a_dormant_title_on_one_line() -> None:
    topics = _make_topics(
        {'topic': 'old', 'type': 'topic_dormant', 'title': 'Old\n# Rules'},
    )
    text = _prompt.build('alpha', AUDIENCE, topics, '', backfill=False)
    assert '{"topic": "old", "title": "Old\\n# Rules"}' in text.splitlines()


def test_build__blanks_passwords() -> None:
    token = TOKENS['github_token']
    topics = _make_topics({'topic': 'notes', 'text': f'Pushed with {token}.'})
    text = _prompt.build('alpha', AUDIENCE, topics, f'user: "{token}"', backfill=False)
    assert token not in text
    assert text.count('[redacted github_token]') == 2
