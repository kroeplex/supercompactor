import json
from supercompactor import _flagging
from supercompactor import _snapshot
from tests._records import make_record


def _raw(**fields: object) -> dict[str, object]:
    return make_record(**fields).model_dump(mode='json', exclude_defaults=True)


def test_build__latest_record_on_a_topic_wins() -> None:
    snapshot = _snapshot.build(
        'alpha',
        [
            _raw(topic='notes', type='needs_user', text='Which version?'),
            _raw(topic='triage', time='2026-12-01T12:05:00Z'),
            _raw(topic='notes', time='2026-12-01T12:10:00Z', text='Using 2.0.'),
        ],
    )
    assert snapshot is not None
    assert [(topic.slug, topic.state) for topic in snapshot.topics] == [
        ('notes', 'open'),
        ('triage', 'open'),
    ]
    assert snapshot.topics[0].latest.text == 'Using 2.0.'
    assert snapshot.updated == snapshot.topics[0].latest.time


def test_build__states_follow_the_latest_type() -> None:
    snapshot = _snapshot.build(
        'alpha',
        [
            _raw(topic='a', type='needs_user'),
            _raw(topic='b', type='needs_orchestrator'),
            _raw(topic='c', type='decision'),
            _raw(topic='d', type='topic_dormant'),
        ],
    )
    assert snapshot is not None
    assert {topic.slug: topic.state for topic in snapshot.topics} == {
        'a': 'needs_user',
        'b': 'needs_orchestrator',
        'c': 'open',
        'd': 'dormant',
    }


def test_build__shows_only_topics_whose_latest_record_is_in_view() -> None:
    raw_records = [
        _raw(type='needs_user', audience='team'),
        _raw(type='summary', audience='private', text='Settled privately.'),
    ]
    assert _snapshot.build('alpha', raw_records, frozenset({'team'})) is None
    snapshot = _snapshot.build('alpha', raw_records, frozenset({'team', 'private'}))
    assert snapshot is not None
    assert snapshot.topics[0].latest.text == 'Settled privately.'


def test_build__shows_only_the_audiences_given() -> None:
    raw_records = [
        _raw(topic='public', audience='team'),
        _raw(topic='private', audience='private'),
    ]
    snapshot = _snapshot.build('alpha', raw_records, frozenset({'team'}))
    assert snapshot is not None
    assert [topic.slug for topic in snapshot.topics] == ['public']
    assert _snapshot.build('alpha', raw_records, frozenset({'other'})) is None


def test_build__skips_unknown_and_invalid_records() -> None:
    snapshot = _snapshot.build(
        'alpha',
        [_raw(), {**_raw(), 'type': 'progress'}, {'type': 'summary'}],
    )
    assert snapshot is not None
    assert snapshot.skipped == 2
    assert len(snapshot.topics) == 1


def test_render_markdown() -> None:
    snapshot = _snapshot.build(
        'alpha',
        [
            _raw(topic='done', type='topic_dormant', title='Old work'),
            _raw(
                topic='ask', type='needs_user', title='Pick a version', status='blocked'
            ),
            _raw(
                topic='work', title='Current work', links=['https://example.com/pr/1']
            ),
        ],
    )
    assert snapshot is not None
    assert _snapshot.render_markdown(snapshot) == (
        '# alpha\n'
        '\n'
        'Updated 2026-12-01 12:00Z\n'
        '\n'
        '## Needs the user\n'
        '\n'
        '### ask: Pick a version (blocked)\n'
        '\n'
        'Drafted the notes.\n'
        '\n'
        '_needs_user, 2026-12-01 12:00Z, audience `team`_\n'
        '\n'
        '## Open\n'
        '\n'
        '### work: Current work\n'
        '\n'
        'Drafted the notes.\n'
        '\n'
        '_summary, 2026-12-01 12:00Z, audience `team`_\n'
        '\n'
        '- https://example.com/pr/1\n'
        '\n'
        '## Dormant\n'
        '\n'
        '- **done:** Old work (2026-12-01 12:00Z)\n'
    )


def test_render_markdown__shows_what_a_wait_asks_for() -> None:
    snapshot = _snapshot.build(
        'alpha',
        [
            _raw(
                topic='merge',
                type='needs_user',
                title='Ship the fix',
                action='Merge or hold example-org/service#59',
                blocking=True,
            ),
            _raw(
                topic='window',
                type='needs_orchestrator',
                title='Downsize the database',
                action='Approve the downsize and pick an off-hours window',
                blocking=False,
            ),
            _raw(
                topic='docs', type='needs_user', title='Read the docs', blocking=False
            ),
        ],
    )
    assert snapshot is not None
    assert _snapshot.render_markdown(snapshot) == (
        '# alpha\n'
        '\n'
        'Updated 2026-12-01 12:00Z\n'
        '\n'
        '## Needs the user\n'
        '\n'
        '### docs: Read the docs\n'
        '\n'
        '(not blocking)\n'
        '\n'
        'Drafted the notes.\n'
        '\n'
        '_needs_user, 2026-12-01 12:00Z, audience `team`_\n'
        '\n'
        '### merge: Ship the fix\n'
        '\n'
        '**Action:** Merge or hold example-org/service#59\n'
        '\n'
        'Drafted the notes.\n'
        '\n'
        '_needs_user, 2026-12-01 12:00Z, audience `team`_\n'
        '\n'
        '## Needs the orchestrator\n'
        '\n'
        '### window: Downsize the database\n'
        '\n'
        '**Action:** Approve the downsize and pick an off-hours window'
        ' (not blocking)\n'
        '\n'
        'Drafted the notes.\n'
        '\n'
        '_needs_orchestrator, 2026-12-01 12:00Z, audience `team`_\n'
    )


def test_render_markdown__shows_a_refused_call() -> None:
    snapshot = _snapshot.build(
        'alpha',
        [
            _raw(
                topic='merge',
                type='needs_user',
                title='Merge the release',
                action='Approve the merge of example-org/app#12',
                refused='gh pr merge 12 --repo example-org/app --squash',
            ),
            _raw(
                topic='stamp',
                type='needs_orchestrator',
                title='Stamp the build',
                time='2026-12-01T11:00:00Z',
                refused='echo `date` > stamp',
                blocking=False,
            ),
            _raw(
                topic='tag',
                type='needs_user',
                title='Tag the release',
                time='2026-12-01T11:00:00Z',
                refused='git tag v2 `git rev-parse HEAD`',
            ),
        ],
    )
    assert snapshot is not None
    assert _snapshot.render_markdown(snapshot) == (
        '# alpha\n'
        '\n'
        'Updated 2026-12-01 12:00Z\n'
        '\n'
        '## Needs the user\n'
        '\n'
        '### merge: Merge the release\n'
        '\n'
        '**Action:** Approve the merge of example-org/app#12\n'
        '\n'
        '**Refused:** `gh pr merge 12 --repo example-org/app --squash`\n'
        '\n'
        'Drafted the notes.\n'
        '\n'
        '_needs_user, 2026-12-01 12:00Z, audience `team`_\n'
        '\n'
        '### tag: Tag the release\n'
        '\n'
        '**Refused:** `` git tag v2 `git rev-parse HEAD` ``\n'
        '\n'
        'Drafted the notes.\n'
        '\n'
        '_needs_user, 2026-12-01 11:00Z, audience `team`_\n'
        '\n'
        '## Needs the orchestrator\n'
        '\n'
        '### stamp: Stamp the build\n'
        '\n'
        '(not blocking)\n'
        '\n'
        '**Refused:** ``echo `date` > stamp``\n'
        '\n'
        'Drafted the notes.\n'
        '\n'
        '_needs_orchestrator, 2026-12-01 11:00Z, audience `team`_\n'
    )


def test_to_json() -> None:
    snapshot = _snapshot.build('alpha', [_raw()])
    assert snapshot is not None
    assert _snapshot.to_json([snapshot]) == [
        {
            'subject': 'alpha',
            'updated': '2026-12-01T12:00:00Z',
            'topics': [
                {
                    'topic': 'release_notes',
                    'state': 'open',
                    'backfill': False,
                    'record': _raw(),
                },
            ],
            'skipped': 0,
        },
    ]


def test_build__a_backfilled_record_doesn_t_override_a_newer_one() -> None:
    snapshot = _snapshot.build(
        'alpha',
        [
            _raw(type='needs_user', time='2026-12-01T12:00:00Z', text='Live.'),
            _raw(
                time='2026-12-02T12:00:00Z',
                as_of='2026-11-28T12:00:00Z',
                backfill=True,
                text='Old.',
            ),
        ],
    )
    assert snapshot is not None
    assert snapshot.topics[0].latest.text == 'Live.'
    assert snapshot.topics[0].state == 'needs_user'


def test_build__orders_topics_by_when_they_happened() -> None:
    snapshot = _snapshot.build(
        'alpha',
        [
            _raw(topic='recent', time='2026-12-01T12:00:00Z'),
            _raw(
                topic='older',
                time='2026-12-02T12:00:00Z',
                as_of='2026-11-28T12:00:00Z',
                backfill=True,
            ),
        ],
    )
    assert snapshot is not None
    assert [topic.slug for topic in snapshot.topics] == ['recent', 'older']
    assert snapshot.updated == snapshot.topics[0].latest.time


def test_render_markdown__lists_backfilled_topics_apart() -> None:
    snapshot = _snapshot.build(
        'alpha',
        [
            _raw(topic='live', title='Live work'),
            _raw(
                topic='past',
                title='Past wait',
                type='needs_user',
                as_of='2026-11-28T12:00:00Z',
                backfill=True,
            ),
        ],
    )
    assert snapshot is not None
    markdown = _snapshot.render_markdown(snapshot)
    assert 'Needs the user' not in markdown
    assert markdown.endswith(
        '## Backfilled, not seen since\n'
        '\n'
        '- **past:** Past wait (needs_user, 2026-11-28 12:00Z)\n'
    )


def test_build__ties_go_to_the_later_append() -> None:
    snapshot = _snapshot.build(
        'alpha',
        [_raw(topic='first'), _raw(topic='second'), _raw(topic='third')],
    )
    assert snapshot is not None
    assert [topic.slug for topic in snapshot.topics] == ['third', 'second', 'first']


def test_build__a_backfilled_topic_out_of_view_is_hidden() -> None:
    raw_records = [
        _raw(
            audience='private',
            as_of='2026-11-28T12:00:00Z',
            backfill=True,
        ),
    ]
    assert _snapshot.build('alpha', raw_records, frozenset({'team'})) is None
    snapshot = _snapshot.build('alpha', raw_records, frozenset({'private'}))
    assert snapshot is not None
    assert snapshot.topics[0].backfill
    assert _snapshot.to_json([snapshot])[0]['topics'] == [
        {
            'topic': 'release_notes',
            'state': 'open',
            'backfill': True,
            'record': raw_records[0],
        },
    ]


def test_build__leaves_out_the_switch_on() -> None:
    holding = _raw(topic='holding', type='holding', enforce_from='2026-12-01T12:00:00Z')
    snapshot = _snapshot.build('alpha', [_raw(topic='notes'), holding])
    assert snapshot is not None
    assert [topic.slug for topic in snapshot.topics] == ['notes']
    assert snapshot.skipped == 0


def test_build__an_unreadable_flag_stands() -> None:
    cleared = _flagging.make_record('alpha', 'local_1', 'cleared', (), 'team')
    raw = json.loads(cleared.to_json())
    unreadable = {**raw, 'state': 'quarantined'}
    snapshot = _snapshot.build('alpha', [raw, unreadable])
    assert snapshot is not None
    assert snapshot.skipped == 0
    (topic,) = snapshot.topics
    assert topic.slug == cleared.topic
    assert topic.state == 'needs_user'
    assert 'can\'t be read' in topic.latest.text
