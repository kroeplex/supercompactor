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


def test_session_transcripts__oldest_first_skipping_missing(tmp_path: Path) -> None:
    sessions_dir, projects_dir, old, current = write_history(tmp_path, [])
    session = claude_code.find_session('local_1', sessions_dir)
    assert claude_code.session_transcripts(session, projects_dir) == [old, current]


def test_session_transcripts__none_yet(tmp_path: Path) -> None:
    session = claude_code.SessionRecord(session_id='local_1')
    with pytest.raises(LookupError):
        claude_code.session_transcripts(session, tmp_path)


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
            tool_result('u2', [{'type': 'text', 'text': 'x' * 400}]),
            reply('s1', {'type': 'text', 'text': 'subagent chatter'}, isSidechain=True),
            prompt(
                'u3', 'Status?', isMeta=True, origin={'kind': 'peer', 'from': 'other'}
            ),
            reply('a2', {'type': 'text', 'text': 'Fixed.'}),
        ],
    )
    turns = claude_code.read_turns(transcript)
    assert turns.lines == [
        '[2026-12-01T12:00:00.000Z] user: Fix the build',
        '[2026-12-01T12:00:01.000Z] assistant: Looking.',
        '  → Bash {"command": "make"}',
        f'[2026-12-01T12:00:02.000Z]   ← {'x' * 300}… [100 more]',
        '[2026-12-01T12:00:00.000Z] peer: Status?',
        '[2026-12-01T12:00:01.000Z] assistant: Fixed.',
    ]
    assert turns.cursor == 'a2'


def test_read_turns__after_a_message(tmp_path: Path) -> None:
    transcript = write_transcript(
        tmp_path,
        'a',
        [prompt('u1', 'One'), reply('a1', {'type': 'text', 'text': 'Two'})],
    )
    assert claude_code.read_turns(transcript, 'u1').lines == [
        '[2026-12-01T12:00:01.000Z] assistant: Two',
    ]
    assert claude_code.read_turns(transcript, 'a1') == claude_code.Turns(
        lines=[], cursor='a1'
    )
    with pytest.raises(LookupError):
        claude_code.read_turns(transcript, 'missing')


def test_read_turns__stops_at_a_line_still_being_written(tmp_path: Path) -> None:
    transcript = write_transcript(tmp_path, 'a', [prompt('u1', 'One')])
    with open(transcript, 'a', encoding='utf-8') as file:
        file.write('{"type": "assistant", "uuid": "a1", "mess')
    turns = claude_code.read_turns(transcript)
    assert turns.cursor == 'u1'
