"""What a session's files and directories do when they can't be read."""

import pytest
from pathlib import Path
from supercompactor import claude_code
from tests._claude_code import prompt
from tests._claude_code import refusal
from tests._claude_code import reply
from tests._claude_code import unreadable
from tests._claude_code import write_history
from tests._claude_code import write_session
from tests._claude_code import write_transcript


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


def test_list_transcripts__a_link_to_a_file_that_is_gone(tmp_path: Path) -> None:
    """It isn't deleted: its file could be on a disk that isn't there just now."""
    sessions_dir, projects_dir, old, _ = write_history(tmp_path, [])
    old.unlink(missing_ok=True)
    old.symlink_to(tmp_path / 'unmounted' / old.name)
    session = claude_code.find_session('local_1', sessions_dir)
    with pytest.raises(OSError):
        claude_code.list_transcripts(session, projects_dir)


def test_read_flags__subagents_that_cant_be_listed(tmp_path: Path) -> None:
    path = write_transcript(tmp_path, 'a', [prompt('u1', 'Hi'), reply('a1')])
    subagent = write_transcript(tmp_path, 'a/subagents/agent-x', [refusal('r1')])
    with unreadable(subagent.parent), pytest.raises(PermissionError):
        claude_code.read_flags([path])
