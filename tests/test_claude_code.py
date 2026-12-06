import os
import pytest
from pathlib import Path
from supercompactor import claude_code
from tests._claude_code import prompt
from tests._claude_code import reply
from tests._claude_code import tool_result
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
