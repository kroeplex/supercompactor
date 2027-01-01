import json
import os
import pytest
import pytest_mock
import sys
from datetime import UTC
from datetime import datetime
from pathlib import Path
from supercompactor import claude_code
from supercompactor.claude_code import _turns
from tests._claude_code import metered_reply
from tests._claude_code import prompt
from tests._claude_code import queued
from tests._claude_code import refusal
from tests._claude_code import reply
from tests._claude_code import tool_result
from tests._claude_code import unreadable
from tests._claude_code import write_history
from tests._claude_code import write_session
from tests._claude_code import write_transcript


def test_find_session__picks_the_most_recently_active_record(tmp_path: Path) -> None:
    write_session(
        tmp_path, 'old-account', sessionId='local_1', cliSessionId='a', lastActivityAt=1
    )
    write_session(
        tmp_path, 'new-account', sessionId='local_1', cliSessionId='b', lastActivityAt=2
    )
    write_session(tmp_path, 'new-account', sessionId='local_2', cliSessionId='c')
    session = claude_code.find_session('local_1', tmp_path)
    assert session.cli_session_id == 'b'


def test_find_session__reads_the_fields_it_needs(tmp_path: Path) -> None:
    write_session(
        tmp_path,
        'account',
        sessionId='local_1',
        cliSessionId='b',
        priorCliSessionIds=['a'],
        title='Release work',
        isArchived=True,
        spawnedFrom={'sessionId': 'local_0', 'name': 'starter'},
        somethingElse={'nested': True},
    )
    session = claude_code.find_session('local_1', tmp_path)
    assert session == claude_code.SessionRecord(
        session_id='local_1',
        cli_session_id='b',
        prior_cli_session_ids=('a',),
        title='Release work',
        is_archived=True,
        spawned_from=claude_code.SpawnedFrom(session_id='local_0'),
    )


@pytest.mark.parametrize('session_id', ['local_9', '*', '../x'])
def test_find_session__unknown_or_malformed(tmp_path: Path, session_id: str) -> None:
    write_session(tmp_path, 'account', sessionId='local_1')
    with pytest.raises((LookupError, ValueError)):
        claude_code.find_session(session_id, tmp_path)


def test_find_session__reads_a_record_with_half_a_character(tmp_path: Path) -> None:
    """A title cut in the middle of an emoji leaves the record readable."""
    write_session(
        tmp_path, 'account', sessionId='local_1', cliSessionId='a', title='Cut \ud83d'
    )
    assert claude_code.find_session('local_1', tmp_path).cli_session_id == 'a'


def test_find_session__skips_unreadable_records(tmp_path: Path) -> None:
    write_session(tmp_path, 'good', sessionId='local_1', cliSessionId='b')
    broken = tmp_path / 'broken' / 'org' / 'local_1.json'
    broken.parent.mkdir(parents=True)
    broken.write_text('{"sessionId": ')
    assert claude_code.find_session('local_1', tmp_path).cli_session_id == 'b'
    broken.rename(tmp_path / 'broken' / 'org' / 'local_2.json')
    with pytest.raises(LookupError, match='1 found'):
        claude_code.find_session('local_2', tmp_path)


def test_list_transcripts__oldest_first_skipping_missing(tmp_path: Path) -> None:
    sessions_dir, projects_dir, old, current = write_history(tmp_path, [])
    session = claude_code.find_session('local_1', sessions_dir)
    assert claude_code.list_transcripts(session, projects_dir) == [old, current]


def test_list_transcripts__the_latest_copy_of_each(tmp_path: Path) -> None:
    sessions_dir, projects_dir, old, current = write_history(tmp_path, [])
    copy = projects_dir / 'elsewhere' / old.name
    copy.parent.mkdir()
    copy.write_text('')
    os.utime(old, (0, 0))
    session = claude_code.find_session('local_1', sessions_dir)
    assert claude_code.list_transcripts(session, projects_dir) == [copy, current]


@pytest.mark.parametrize('name', ['old', 'current'])
def test_list_transcripts__a_directory_that_cant_be_read(
    tmp_path: Path, name: str
) -> None:
    sessions_dir, projects_dir, old, current = write_history(tmp_path, [])
    path = {'old': old, 'current': current}[name]
    directory = projects_dir / 'elsewhere'
    directory.mkdir()
    path.rename(directory / path.name)
    session = claude_code.find_session('local_1', sessions_dir)
    with unreadable(directory), pytest.raises(PermissionError):
        claude_code.list_transcripts(session, projects_dir)


def test_list_transcripts__another_directory_cant_be_read(tmp_path: Path) -> None:
    """It doesn't matter while every transcript is found."""
    write_session(tmp_path, 'account', sessionId='local_1', cliSessionId='a')
    path = write_transcript(tmp_path, 'a', [])
    directory = tmp_path / 'elsewhere'
    directory.mkdir()
    session = claude_code.find_session('local_1', tmp_path)
    with unreadable(directory):
        assert claude_code.list_transcripts(session, tmp_path) == [path]


@pytest.fixture(name='support')
def fixture_support(
    tmp_path: Path, mocker: pytest_mock.MockerFixture, monkeypatch: pytest.MonkeyPatch
) -> Path:
    """Where the desktop app keeps its profiles, on a synthetic macOS home."""
    mocker.patch.object(sys, 'platform', 'darwin')
    monkeypatch.setenv('HOME', str(tmp_path))
    return tmp_path / 'Library' / 'Application Support'


def test_find_session__in_other_profiles(support: Path) -> None:
    main, second, other = (
        support / name / 'claude-code-sessions'
        for name in ('Claude', 'Claude-Work', 'Other')
    )
    write_session(main, 'account-1', sessionId='local_1', title='in main')
    write_session(other, 'account-1', sessionId='local_3', title='not the app')
    assert claude_code.find_session('local_1').title == 'in main'
    with pytest.raises(LookupError):
        claude_code.find_session('local_2')

    # A profile added while a process runs is found by its next look.
    write_session(second, 'account-2', sessionId='local_2', title='in second')
    assert claude_code.find_session('local_2').title == 'in second'
    with pytest.raises(LookupError, match=r'in .*/Claude\*/claude-code-sessions \(0'):
        claude_code.find_session('local_3')
    with pytest.raises(LookupError):
        claude_code.find_session('local_2', main)


@pytest.mark.parametrize('latest', ['Claude', 'Claude-Work'])
def test_find_session__the_most_recently_active_of_two_profiles(
    support: Path, latest: str
) -> None:
    for name in ('Claude', 'Claude-Work'):
        write_session(
            support / name / 'claude-code-sessions',
            'account',
            sessionId='local_1',
            title=name,
            lastActivityAt=2 if name == latest else 1,
        )
    assert claude_code.find_session('local_1').title == latest


def test_find_session__skips_a_record_with_a_malformed_id(tmp_path: Path) -> None:
    write_session(tmp_path, 'account', sessionId='local_1', priorCliSessionIds=['../x'])
    with pytest.raises(LookupError):
        claude_code.find_session('local_1', tmp_path)


def test_list_transcripts__none_yet(tmp_path: Path) -> None:
    session = claude_code.SessionRecord(session_id='local_1')
    with pytest.raises(LookupError):
        claude_code.list_transcripts(session, tmp_path)


def test_read_turns__condenses_the_main_thread(tmp_path: Path) -> None:
    transcript = write_transcript(
        tmp_path,
        'a',
        [
            {'type': 'mode', 'mode': 'auto'},
            prompt('u1', 'Fix the build'),
            reply(
                'a1',
                {'type': 'thinking', 'thinking': 'secret'},
                {'type': 'text', 'text': 'Looking.'},
                {
                    'type': 'tool_use',
                    'id': 't1',
                    'name': 'Bash',
                    'input': {'command': 'make'},
                },
            ),
            tool_result('u2', 't1', [{'type': 'text', 'text': 'x' * 400}]),
            reply('s1', {'type': 'text', 'text': 'subagent chatter'}, isSidechain=True),
            prompt(
                'u3',
                'Status?',
                isMeta=True,
                origin={'kind': 'peer', 'from': 'local_9', 'name': 'other'},
            ),
            reply('a2', {'type': 'text', 'text': 'Fixed.'}),
        ],
    )
    turns = claude_code.read_turns([transcript])
    assert turns.lines == [
        '--- transcript a ---',
        '[2026-12-01T12:00:00.000Z] user: Fix the build',
        '[2026-12-01T12:00:01.000Z] assistant: Looking.',
        '  → Bash {"command": "make"}',
        f'[2026-12-01T12:00:02.000Z]   ← {'x' * 300}… [100 more]',
        '[2026-12-01T12:00:00.000Z] peer other: Status?',
        '[2026-12-01T12:00:01.000Z] assistant: Fixed.',
    ]
    assert turns.cursor == 'a2'


def test_read_turns__leaves_out_what_the_harness_adds(tmp_path: Path) -> None:
    reminder = '<system-reminder>\nNote to the model.\n</system-reminder>'
    transcript = write_transcript(
        tmp_path,
        'a',
        [
            prompt('u1', reminder),
            prompt(
                'u2',
                [
                    {'type': 'text', 'text': reminder},
                    {'type': 'text', 'text': 'Ship it'},
                ],
            ),
            prompt('u3', 'Skill instructions', isMeta=True),
            prompt('u4', 'Earlier, the user asked for X.', isCompactSummary=True),
        ],
    )
    assert claude_code.read_turns([transcript]).lines == [
        '--- transcript a ---',
        '[2026-12-01T12:00:00.000Z] user: Ship it',
        '[2026-12-01T12:00:00.000Z] compacted: Earlier, the user asked for X.',
    ]


def test_read_turns__replaces_half_characters(tmp_path: Path) -> None:
    """Text cut in the middle of an emoji reads from JSON, but couldn't be
    printed."""
    transcript = write_transcript(
        tmp_path, 'a', [prompt('p1', 'Cut \ud83d here, whole \U0001f600 there')]
    )
    _, line = claude_code.read_turns([transcript]).lines
    assert 'Cut \ufffd here, whole \U0001f600 there' in line


def test_read_turns__labels_prompts_by_origin(tmp_path: Path) -> None:
    transcript = write_transcript(
        tmp_path,
        'a',
        [
            prompt('u1', 'Hello', origin={'kind': 'human'}, turnOrigin='human'),
            prompt(
                'u2',
                'Task done',
                origin={'kind': 'task-notification'},
                turnOrigin='task_notification',
            ),
            prompt('u3', 'A session finished', turnOrigin='host_synthetic'),
            prompt('u4', 'tick', isMeta=True, turnOrigin='scheduled'),
        ],
    )
    assert claude_code.read_turns([transcript]).lines[1:] == [
        '[2026-12-01T12:00:00.000Z] user: Hello',
        '[2026-12-01T12:00:00.000Z] task-notification: Task done',
        '[2026-12-01T12:00:00.000Z] host_synthetic: A session finished',
        '[2026-12-01T12:00:00.000Z] scheduled: tick',
    ]


def test_read_turns__shows_prompts_that_arrive_mid_turn(tmp_path: Path) -> None:
    transcript = write_transcript(
        tmp_path,
        'a',
        [
            prompt('u1', 'Fix the build'),
            reply('a1', {'type': 'tool_use', 'id': 't1', 'name': 'Bash', 'input': {}}),
            queued('q1', 'Also fix the docs', origin={'kind': 'human'}),
            queued(
                'q2',
                'Status?',
                isMeta=True,
                origin={'kind': 'peer', 'from': 'local_9', 'name': 'other'},
            ),
            queued(
                'q3',
                'Build finished',
                commandMode='task-notification',
                origin={'kind': 'task-notification'},
            ),
            queued('q4', 'Lint finished', commandMode='task-notification'),
            queued(
                'q5',
                [
                    {'type': 'text', 'text': '<system-reminder>x</system-reminder>'},
                    {'type': 'text', 'text': 'And the tests'},
                ],
                origin={'kind': 'human'},
            ),
            tool_result('u2', 't1', 'ok'),
        ],
    )
    turns = claude_code.read_turns([transcript])
    assert turns.lines[3:] == [
        '[2026-12-01T12:00:00.500Z] user: Also fix the docs',
        '[2026-12-01T12:00:00.500Z] peer other: Status?',
        '[2026-12-01T12:00:00.500Z] task-notification: Build finished',
        '[2026-12-01T12:00:00.500Z] task-notification: Lint finished',
        '[2026-12-01T12:00:00.500Z] user: And the tests',
        '[2026-12-01T12:00:02.000Z]   ← ok',
    ]
    assert turns.cursor == 'u2'


def test_read_turns__leaves_out_attachments_that_aren_t_prompts(
    tmp_path: Path,
) -> None:
    transcript = write_transcript(
        tmp_path,
        'a',
        [
            prompt('u1', 'Fix the build'),
            queued('q1', 'Skill instructions', isMeta=True),
            queued('q2', '<system-reminder>x</system-reminder>'),
            {
                'type': 'attachment',
                'uuid': 'e1',
                'isSidechain': False,
                'attachment': {'type': 'date', 'date': '2026-12-02'},
            },
            {**queued('s1', 'Subagent chatter'), 'isSidechain': True},
        ],
    )
    turns = claude_code.read_turns([transcript])
    assert turns.lines == [
        '--- transcript a ---',
        '[2026-12-01T12:00:00.000Z] user: Fix the build',
    ]
    assert turns.cursor == 's1'


def test_read_turns__a_subagent_result_reads_like_a_reply(tmp_path: Path) -> None:
    transcript = write_transcript(
        tmp_path,
        'a',
        [
            reply('a1', {'type': 'tool_use', 'id': 't1', 'name': 'Agent', 'input': {}}),
            tool_result('u1', 't1', 'y' * 1000),
        ],
    )
    assert claude_code.read_turns([transcript]).lines[-1].endswith('y' * 1000)


def test_read_turns__describes_only_what_it_keeps(
    tmp_path: Path, mocker: pytest_mock.MockerFixture
) -> None:
    transcript = write_transcript(
        tmp_path,
        'a',
        [
            prompt('u1', 'Old'),
            reply('a1', {'type': 'tool_use', 'id': 't1', 'name': 'Agent', 'input': {}}),
            tool_result('u2', 't1', 'x' * 1000),
        ],
    )
    shorten = mocker.spy(_turns, 'shorten')
    turns = claude_code.read_turns([transcript], 'a1')
    # The result is a subagent's, by a call that was read before, so it isn't cut.
    assert turns.lines[-1] == f'[2026-12-01T12:00:02.000Z]   ← {'x' * 1000}'
    shorten.assert_called_once()


def test_read_turns__after_a_message(tmp_path: Path) -> None:
    transcript = write_transcript(
        tmp_path,
        'a',
        [prompt('u1', 'One'), reply('a1', {'type': 'text', 'text': 'Two'})],
    )
    assert claude_code.read_turns([transcript], 'u1').lines == [
        '--- transcript a ---',
        '[2026-12-01T12:00:01.000Z] assistant: Two',
    ]
    assert claude_code.read_turns([transcript], 'a1') == claude_code.Turns(
        lines=[],
        cursor='a1',
    )
    with pytest.raises(LookupError):
        claude_code.read_turns([transcript], 'missing')


def test_read_turns__across_a_handoff(tmp_path: Path) -> None:
    old = write_transcript(
        tmp_path,
        'a',
        [prompt('u1', 'One'), reply('a1', {'type': 'text', 'text': 'Two'})],
    )
    current = write_transcript(
        tmp_path,
        'b',
        [prompt('u2', 'Three'), reply('a2', {'type': 'text', 'text': 'Four'})],
    )
    turns = claude_code.read_turns([old, current], 'u1')
    assert turns.lines == [
        '--- transcript a ---',
        '[2026-12-01T12:00:01.000Z] assistant: Two',
        '--- transcript b ---',
        '[2026-12-01T12:00:00.000Z] user: Three',
        '[2026-12-01T12:00:01.000Z] assistant: Four',
    ]
    assert turns.cursor == 'a2'
    assert claude_code.read_turns([old, current]).lines[1:] == turns.lines[3:]


def test_read_turns__stops_at_a_line_still_being_written(tmp_path: Path) -> None:
    transcript = write_transcript(tmp_path, 'a', [prompt('u1', 'One')])
    with open(transcript, 'a', encoding='utf-8') as file:
        file.write('{"type": "assistant", "uuid": "a1", "mess')
    turns = claude_code.read_turns([transcript])
    assert turns.cursor == 'u1'


def _timed(entry: dict[str, object], timestamp: str) -> dict[str, object]:
    return {**entry, 'timestamp': timestamp}


def test_read_turns__a_time_range_across_out_of_order_transcripts(
    tmp_path: Path,
) -> None:
    placeholder = write_transcript(
        tmp_path,
        'a',
        [_timed(prompt('p1', 'Placeholder'), '2026-12-05T10:00:00Z')],
    )
    history = write_transcript(
        tmp_path,
        'b',
        [
            _timed(prompt('u1', 'Too early'), '2026-11-20T10:00:00Z'),
            _timed(prompt('u2', 'In range'), '2026-12-01T10:00:00Z'),
            _timed(
                reply('a2', {'type': 'text', 'text': 'Done.'}), '2026-12-01T10:01:00Z'
            ),
            _timed(prompt('u3', 'Too late'), '2026-12-06T10:00:00Z'),
        ],
    )
    turns = claude_code.read_turns(
        [placeholder, history],
        since=datetime(2026, 11, 29, tzinfo=UTC),
        until=datetime(2026, 12, 5, tzinfo=UTC),
    )
    assert turns.lines == [
        '--- transcript b ---',
        '[2026-12-01T10:00:00Z] user: In range',
        '[2026-12-01T10:01:00Z] assistant: Done.',
    ]
    assert (turns.cursor, turns.more) == ('a2', False)


def test_read_turns__windows_end_at_a_turn_end(tmp_path: Path) -> None:
    entries = []
    for i in range(3):
        entries += [
            prompt(f'u{i}', f'Question {i}'),
            reply(f'a{i}', {'type': 'text', 'text': f'Answer {i}'}),
        ]
    transcript = write_transcript(tmp_path, 'a', entries)
    first = claude_code.read_turns(
        [transcript], since=datetime(2026, 1, 1, tzinfo=UTC), max_chars=250
    )
    assert first.lines[-1].endswith('Answer 1')
    assert (first.cursor, first.more) == ('a1', True)
    rest = claude_code.read_turns([transcript], first.cursor, max_chars=250)
    assert rest.lines[1:] == [
        '[2026-12-01T12:00:00.000Z] user: Question 2',
        '[2026-12-01T12:00:01.000Z] assistant: Answer 2',
    ]
    assert (rest.cursor, rest.more) == ('a2', False)
    tiny = claude_code.read_turns([transcript], max_chars=1)
    assert (tiny.cursor, tiny.more) == ('u0', True)


def test_read_turns__a_replayed_span_is_read_once(tmp_path: Path) -> None:
    turn = [prompt('u1', 'Question'), reply('a1', {'type': 'text', 'text': 'Answer'})]
    later = [prompt('u2', 'Next'), reply('a2', {'type': 'text', 'text': 'Done'})]
    transcript = write_transcript(tmp_path, 'a', [*turn, *later, *turn, *later])
    cursors = []
    turns = claude_code.read_turns([transcript], max_chars=120)
    while turns.more:
        cursors.append(turns.cursor)
        turns = claude_code.read_turns([transcript], turns.cursor, max_chars=120)
    cursors.append(turns.cursor)
    assert cursors == ['a1', 'a2']


def test_read_turns__skips_what_a_rewind_undid(tmp_path: Path) -> None:
    kept = [prompt('u1', 'Question'), reply('a1', {'type': 'text', 'text': 'Answer'})]
    undone = [prompt('u2', 'Undone'), reply('a2', {'type': 'text', 'text': 'Gone'})]
    redone = [prompt('u3', 'Instead'), reply('a3', {'type': 'text', 'text': 'Kept'})]
    old = write_transcript(tmp_path, 'a', [*kept, *undone])
    new = write_transcript(tmp_path, 'b', [*kept, *redone])
    turns = claude_code.read_turns([old, new], 'a1')
    assert [line for line in turns.lines if 'transcript' not in line] == [
        '[2026-12-01T12:00:00.000Z] user: Instead',
        '[2026-12-01T12:00:01.000Z] assistant: Kept',
    ]


def test_read_turns__keeps_a_transcript_that_copies_nothing(tmp_path: Path) -> None:
    old = write_transcript(tmp_path, 'a', [prompt('u1', 'Before'), reply('a1')])
    new = write_transcript(tmp_path, 'b', [prompt('u2', 'After'), reply('a2')])
    turns = claude_code.read_turns([old, new], since=datetime(2026, 1, 1, tzinfo=UTC))
    assert [line for line in turns.lines if 'user:' in line] == [
        '[2026-12-01T12:00:00.000Z] user: Before',
        '[2026-12-01T12:00:00.000Z] user: After',
    ]


def test_read_turns__the_first_message_that_prints_always_fits(tmp_path: Path) -> None:
    transcript = write_transcript(
        tmp_path,
        'a',
        [
            {'type': 'system', 'uuid': 's0', 'timestamp': '2026-12-01T12:00:00Z'},
            prompt('u1', 'x' * 500),
        ],
    )
    turns = claude_code.read_turns([transcript], max_chars=100)
    assert turns.lines[1].endswith('x' * 500)
    assert (turns.cursor, turns.more) == ('u1', False)


def test_read_turns__a_timestamp_without_an_offset_is_utc(tmp_path: Path) -> None:
    transcript = write_transcript(
        tmp_path,
        'a',
        [_timed(prompt('u1', 'Naive'), '2026-12-01T10:00:00')],
    )
    turns = claude_code.read_turns(
        [transcript],
        since=datetime(2026, 12, 1, 9, tzinfo=UTC),
        until=datetime(2026, 12, 1, 11, tzinfo=UTC),
    )
    assert turns.cursor == 'u1'


def test_read_turns__stamps_the_printed_messages(tmp_path: Path) -> None:
    entries = []
    for i in range(3):
        entries += [
            _timed(prompt(f'u{i}', f'Question {i}'), f'2026-12-01T12:0{i}:00Z'),
            prompt(f'm{i}', 'Hidden', isMeta=True),
            _timed(
                reply(f'a{i}', {'type': 'text', 'text': f'Answer {i}'}),
                f'2026-12-01T12:0{i}:01Z',
            ),
        ]
    transcript = write_transcript(tmp_path, 'a', entries)
    turns = claude_code.read_turns([transcript], 'a0', max_chars=150)
    assert turns.stamps == [
        claude_code.Stamp('2026-12-01T12:01:00Z', 'a', 'u1'),
        claude_code.Stamp('2026-12-01T12:01:01Z', 'a', 'a1'),
    ]
    assert (turns.cursor, turns.more) == ('a1', True)


def _write_turns(tmp_path: Path, count: int) -> Path:
    """Turns ``0`` to ``count - 1``, each a question ``uN`` and an answer ``aN``."""
    entries = []
    for i in range(count):
        entries += [
            prompt(f'u{i}', f'Question {i}'),
            tool_result(f'r{i}', 't', 'ok'),
            reply(f'a{i}', {'type': 'text', 'text': f'Answer {i}'}),
        ]
    return write_transcript(tmp_path, 'b', entries)


@pytest.mark.parametrize(
    ('max_chars', 'first'),
    [
        pytest.param(10_000, '0', id='all'),
        pytest.param(271, '1', id='last-two-turns'),
        pytest.param(270, '2', id='last-turn'),
        pytest.param(146, '2', id='just-the-last-turn'),
        pytest.param(10, '2', id='past-the-limit'),
    ],
)
def test_read_recent(tmp_path: Path, max_chars: int, first: str) -> None:
    transcript = _write_turns(tmp_path, 3)
    turns = claude_code.read_recent([tmp_path / 'other.jsonl', transcript], max_chars)
    assert turns.lines[:2] == [
        '--- transcript b ---',
        f'[2026-12-01T12:00:00.000Z] user: Question {first}',
    ]
    assert turns.stamps[0].uuid == f'u{first}'
    assert (turns.cursor, turns.more) == ('a2', False)


def test_read_recent__an_empty_transcript(tmp_path: Path) -> None:
    transcript = write_transcript(tmp_path, 'b', [])
    turns = claude_code.read_recent([transcript], 100)
    assert (turns.lines, turns.cursor, turns.more) == ([], None, False)


def test_read_recent__ends_after_a_turn_still_running(tmp_path: Path) -> None:
    transcript = _write_turns(tmp_path, 2)
    running = prompt('u2', 'Question 2')
    with open(transcript, 'a', encoding='utf-8') as file:
        file.write(f'{json.dumps(running)}\n')
    turns = claude_code.read_recent([transcript], 65)
    assert turns.lines[1:] == ['[2026-12-01T12:00:00.000Z] user: Question 2']
    assert turns.cursor == 'u2'


def _ended(uuid: str, timestamp: str, **fields: object) -> dict[str, object]:
    """A main-thread turn end, unless ``fields`` say otherwise."""
    return _timed(reply(uuid, {'type': 'text', 'text': 'Done.'}, **fields), timestamp)


def test_read_times(tmp_path: Path) -> None:
    newer = write_transcript(
        tmp_path,
        'a',
        [
            _ended('a1', '2026-12-02T10:00:00Z'),
            _timed(prompt('u2', 'Two'), '2026-12-02T10:05:00Z'),
        ],
    )
    older = write_transcript(tmp_path, 'b', [_ended('b1', '2026-12-01T10:00:00Z')])
    assert claude_code.read_times([newer, older], 'b1') == claude_code.Times(
        last_turn_end=datetime(2026, 12, 2, 10, tzinfo=UTC),
        found=True,
        message=datetime(2026, 12, 1, 10, tzinfo=UTC),
        oldest_unread=None,
    )


def test_read_times__the_oldest_unread_main_thread_turn_end(tmp_path: Path) -> None:
    transcript = write_transcript(
        tmp_path,
        'a',
        [
            _ended('r0', '2026-12-01T10:00:00Z'),
            _timed(prompt('u1', 'Next'), '2026-12-01T10:01:00Z'),
            _ended('s1', '2026-12-01T10:02:00Z', isSidechain=True),
            _ended('r1', '2026-12-01T10:05:00Z'),
            _timed(prompt('u2', 'Last'), '2026-12-01T12:50:00Z'),
            _ended('r2', '2026-12-01T12:55:00Z'),
        ],
    )
    times = claude_code.read_times([transcript], 'r0')
    assert times.oldest_unread == datetime(2026, 12, 1, 10, 5, tzinfo=UTC)
    assert times.last_turn_end == datetime(2026, 12, 1, 12, 55, tzinfo=UTC)


def test_read_times__from_the_cursor_s_first_copy_skipping_what_a_rewind_undid(
    tmp_path: Path,
) -> None:
    earlier = write_transcript(
        tmp_path,
        'a',
        [
            _ended('t0', '2026-12-01T09:00:00Z'),
            _timed(prompt('c1', 'Cursor'), '2026-12-01T10:00:00Z'),
            _ended('x1', '2026-12-01T10:30:00Z'),
        ],
    )
    replaying = write_transcript(
        tmp_path,
        'b',
        [
            _ended('t0', '2026-12-01T09:00:00Z'),
            _timed(prompt('c1', 'Cursor'), '2026-12-01T11:00:00Z'),
            _ended('x2', '2026-12-01T11:30:00Z'),
        ],
    )
    times = claude_code.read_times([earlier, replaying], 'c1')
    assert times.message == datetime(2026, 12, 1, 10, tzinfo=UTC)
    assert times.oldest_unread == datetime(2026, 12, 1, 11, 30, tzinfo=UTC)


@pytest.mark.parametrize('after', [None, 'missing'])
def test_read_times__without_the_message(tmp_path: Path, after: str | None) -> None:
    transcript = write_transcript(tmp_path, 'a', [_ended('a1', '2026-12-01T10:00:00Z')])
    assert claude_code.read_times([transcript], after) == claude_code.Times(
        last_turn_end=datetime(2026, 12, 1, 10, tzinfo=UTC),
        found=False,
        message=None,
        oldest_unread=None,
    )


@pytest.mark.parametrize('block_size', [7, 1 << 16])
def test_read_context(
    tmp_path: Path,
    mocker: pytest_mock.MockerFixture,
    block_size: int,
) -> None:
    mocker.patch.object(_turns, '_BLOCK_SIZE', block_size)
    transcript = write_transcript(
        tmp_path,
        'a',
        [
            metered_reply('r1', 5, 100, 1000),
            prompt('u2', 'Next'),
            metered_reply('r2', 2, 300, 211_000),
            metered_reply('s1', 9, 9, 9, isSidechain=True),
            metered_reply('e1', 0, model='<synthetic>'),
            prompt('u3', 'Last'),
        ],
    )
    with transcript.open('a') as file:
        file.write('{"type": "assistant", "message": {"usage": {"input_tok')
    assert claude_code.read_context([transcript]) == 211_302


@pytest.mark.parametrize(
    'entries',
    [
        pytest.param([], id='empty'),
        pytest.param(
            [prompt('u1', 'Go'), reply('a1', {'type': 'text', 'text': 'Done.'})],
            id='no-usage',
        ),
        pytest.param(
            [metered_reply('s1', 1, 2, 3, isSidechain=True)],
            id='sidechain-only',
        ),
    ],
)
def test_read_context__no_request(
    tmp_path: Path,
    entries: list[dict[str, object]],
) -> None:
    transcript = write_transcript(tmp_path, 'a', entries)
    assert claude_code.read_context([transcript]) is None


def test_read_context__the_current_transcript_only(tmp_path: Path) -> None:
    earlier = write_transcript(tmp_path, 'a', [metered_reply('r1', 1, 2, 3)])
    current = write_transcript(tmp_path, 'b', [prompt('u1', 'Go')])
    assert claude_code.read_context([earlier, current]) is None
    assert claude_code.read_context([current, earlier]) == 6
    assert claude_code.read_context([]) is None


def test_read_flags__none(tmp_path: Path) -> None:
    transcript = write_transcript(tmp_path, 'a', [prompt('u1', 'Hi'), reply('a1')])
    assert claude_code.read_flags([transcript]) == claude_code.Flags((), None)


def test_read_flags__a_refusal_found_by_its_fields(tmp_path: Path) -> None:
    lookalike = reply('a2', {'type': 'text', 'text': 'refusal'}, isApiErrorMessage=True)
    transcript = write_transcript(
        tmp_path,
        'a',
        [
            prompt('u1', 'Hi'),
            refusal('r1'),
            prompt('u2', 'Again'),
            lookalike,
            prompt('u3', 'Once more'),
            refusal('r2', isApiErrorMessage=False),
        ],
    )
    flags = claude_code.read_flags([transcript])
    assert flags == claude_code.Flags(
        (
            claude_code.Refusal('r1', '2026-12-01T12:00:01.000Z', 'a'),
            claude_code.Refusal('r2', '2026-12-01T12:00:01.000Z', 'a'),
        ),
        'contaminated',
    )


def test_read_flags__a_refusal_spelled_with_an_escape(tmp_path: Path) -> None:
    transcript = write_transcript(tmp_path, 'a', [prompt('u1', 'Hi'), refusal('r1')])
    text = transcript.read_text(encoding='utf-8').replace('refusal', '\\u0072efusal')
    transcript.write_text(text, encoding='utf-8')
    assert claude_code.read_flags([transcript]).state == 'contaminated'


def test_read_flags__without_a_refusal_parses_nothing(
    tmp_path: Path, mocker: pytest_mock.MockerFixture
) -> None:
    kept = [prompt('u1', 'Hi'), reply('a1')]
    old = write_transcript(tmp_path, 'a', [*kept, prompt('u2', 'Then')])
    new = write_transcript(tmp_path, 'b', [*kept, reply('a2')])
    parse_line = mocker.spy(_turns, 'parse_line')
    assert claude_code.read_flags([old, new]) == claude_code.Flags((), None)
    parse_line.assert_not_called()


def test_read_flags__still_flagged_after_normal_replies(tmp_path: Path) -> None:
    transcript = write_transcript(
        tmp_path,
        'a',
        [
            refusal('r1'),
            prompt('u1', 'Go on'),
            reply('a1'),
            prompt('u2', 'More'),
            reply('a2'),
        ],
    )
    assert claude_code.read_flags([transcript]).state == 'contaminated'


@pytest.mark.parametrize(
    'later',
    [
        [prompt('c1', 'Summary', isCompactSummary=True), reply('a2')],
        [refusal('r2'), prompt('c1', 'Summary', isCompactSummary=True)],
    ],
)
def test_read_flags__still_flagged_once_compacted(
    tmp_path: Path, later: list[dict[str, object]]
) -> None:
    transcript = write_transcript(tmp_path, 'a', [refusal('r1'), reply('a1'), *later])
    assert claude_code.read_flags([transcript]).state == 'contaminated'


def test_read_flags__looks_clean_rewound_to_before_the_first(tmp_path: Path) -> None:
    kept = [prompt('u1', 'Hi'), reply('a1')]
    old = write_transcript(tmp_path, 'a', [*kept, prompt('u2', 'Then'), refusal('r1')])
    new = write_transcript(tmp_path, 'b', [*kept, prompt('u3', 'Instead'), reply('a3')])
    flags = claude_code.read_flags([old, new])
    assert ([refused.message for refused in flags.refusals], flags.state) == (
        ['r1'],
        'looks_clean',
    )


def test_read_flags__flagged_rewound_to_between_two(tmp_path: Path) -> None:
    kept = [refusal('r1'), prompt('u1', 'Hi'), reply('a1')]
    old = write_transcript(tmp_path, 'a', [*kept, refusal('r2')])
    new = write_transcript(tmp_path, 'b', [*kept, reply('a2')])
    assert claude_code.read_flags([old, new]).state == 'contaminated'


def test_read_flags__still_flagged_in_a_transcript_that_copies_nothing(
    tmp_path: Path,
) -> None:
    old = write_transcript(tmp_path, 'a', [prompt('u1', 'Hi'), refusal('r1')])
    new = write_transcript(tmp_path, 'b', [prompt('u2', 'Fresh'), reply('a2')])
    assert claude_code.read_flags([old, new]).state == 'contaminated'


def test_read_flags__a_subagent_s_refusal(tmp_path: Path) -> None:
    kept = [prompt('u1', 'Hi'), reply('a1')]
    old = write_transcript(tmp_path, 'a', [*kept, prompt('u2', 'Delegate')])
    new = write_transcript(tmp_path, 'b', kept)
    write_transcript(
        tmp_path, 'a/subagents/agent-x', [{**refusal('r1'), 'isSidechain': True}]
    )
    flags = claude_code.read_flags([old, new])
    assert flags == claude_code.Flags(
        (claude_code.Refusal('r1', '2026-12-01T12:00:01.000Z', 'agent-x'),),
        'contaminated',
    )


def test_read_flags__subagents_that_cant_be_listed(tmp_path: Path) -> None:
    path = write_transcript(tmp_path, 'a', [prompt('u1', 'Hi'), reply('a1')])
    subagent = write_transcript(tmp_path, 'a/subagents/agent-x', [refusal('r1')])
    with unreadable(subagent.parent), pytest.raises(PermissionError):
        claude_code.read_flags([path])


@pytest.mark.parametrize(
    'subtype', ['model_refusal_fallback', 'model_refusal_no_fallback']
)
def test_read_flags__a_reply_re_run_on_another_model(
    tmp_path: Path, subtype: str
) -> None:
    entry = {
        'type': 'system',
        'subtype': subtype,
        'uuid': 's1',
        'timestamp': '2026-12-01T12:00:02.000Z',
        'isSidechain': False,
    }
    transcript = write_transcript(
        tmp_path, 'a', [prompt('u1', 'Hi'), entry, reply('a1')]
    )
    assert claude_code.read_flags([transcript]).state == 'contaminated'


def _list_turn_stops(stops: claude_code.Stops) -> list[tuple[list[str], bool, bool]]:
    return [(list(turn.stops), turn.replied, turn.ended) for turn in stops.turns]


def test_read_stops__by_turn(tmp_path: Path) -> None:
    transcript = write_transcript(
        tmp_path,
        'a',
        [
            prompt('u1', 'Hi'),
            reply('a1'),
            prompt('u2', 'Look into it'),
            tool_result('t1', 'x', 'output'),
            refusal('r1'),
            {'type': 'system', 'uuid': 's1', 'subtype': 'model_refusal_no_fallback'},
            prompt('n1', 'Done', origin={'kind': 'task-notification'}),
            refusal('r2'),
            prompt('u3', 'Go on'),
        ],
    )
    assert _list_turn_stops(claude_code.read_stops([transcript])) == [
        ([], True, True),
        (['r1', 's1'], True, True),
        (['r2'], True, True),
        ([], False, False),
    ]


def test_read_stops__the_last_turns_only(tmp_path: Path) -> None:
    entries = [
        entry
        for i in range(5)
        for entry in (
            prompt(f'u{i}', 'Go'),
            refusal(f'r{i}') if i % 2 else reply(f'a{i}'),
        )
    ]
    transcript = write_transcript(tmp_path, 'a', entries)
    assert _list_turn_stops(claude_code.read_stops([transcript], last=3)) == [
        ([], True, True),
        (['r3'], True, True),
        ([], True, False),
    ]


def test_read_stops__before_the_first_prompt_and_after_a_rewind(tmp_path: Path) -> None:
    kept = [refusal('r0'), prompt('u1', 'Hi'), reply('a1')]
    old = write_transcript(tmp_path, 'a', [*kept, prompt('u2', 'Then'), refusal('r1')])
    new = write_transcript(tmp_path, 'b', [*kept, prompt('u3', 'Instead'), reply('a3')])
    assert _list_turn_stops(claude_code.read_stops([old, new])) == [
        (['r0'], True, True),
        ([], True, True),
        ([], True, False),
    ]


def test_read_stops__a_subagent_s_are_delegated(tmp_path: Path) -> None:
    transcript = write_transcript(tmp_path, 'a', [prompt('u1', 'Hi'), reply('a1')])
    write_transcript(
        tmp_path, 'a/subagents/agent-x', [{**refusal('r1'), 'isSidechain': True}]
    )
    stops = claude_code.read_stops([transcript])
    assert (_list_turn_stops(stops), stops.delegated) == (
        [([], True, False)],
        (claude_code.Refusal('r1', '2026-12-01T12:00:01.000Z', 'agent-x'),),
    )


def test_read_stops__what_starts_a_turn(tmp_path: Path) -> None:
    transcript = write_transcript(
        tmp_path,
        'a',
        [
            prompt('u1', 'Hi'),
            reply('a1'),
            prompt('m1', 'Harness note', isMeta=True),
            queued('q1', 'Also this'),
            prompt('c1', 'Summary', isCompactSummary=True),
            refusal('r1'),
            prompt('s1', 'Run the check', isMeta=True, turnOrigin='scheduled'),
            reply('a2'),
            prompt('p1', 'Hello', origin={'kind': 'peer', 'name': 'other'}),
            {**refusal('r2'), 'isSidechain': True},
        ],
    )
    assert _list_turn_stops(claude_code.read_stops([transcript])) == [
        (['r1'], True, True),
        ([], True, True),
        (['r2'], True, False),
    ]


def test_read_stops__at_least_one_turn(tmp_path: Path) -> None:
    transcript = write_transcript(tmp_path, 'a', [prompt('u1', 'Hi')])
    with pytest.raises(ValueError):
        claude_code.read_stops([transcript], last=0)
