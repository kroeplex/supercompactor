"""Synthetic desktop session records and transcripts."""

import contextlib
import json
import os
import pytest
from collections.abc import Iterator
from pathlib import Path


def write_session(sessions_dir: Path, account: str, **fields: object) -> Path:
    """A session record, two directories deep as the desktop app keeps them."""
    path = sessions_dir / account / 'org' / f'{fields['sessionId']}.json'
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps({'recordKind': 'ccd', **fields}))
    return path


def write_transcript(
    projects_dir: Path, cli_session_id: str, entries: list[dict[str, object]]
) -> Path:
    path = projects_dir / '-home-user-project' / f'{cli_session_id}.jsonl'
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(''.join(f'{json.dumps(entry)}\n' for entry in entries))
    return path


@contextlib.contextmanager
def unreadable(directory: Path) -> Iterator[None]:
    """Keeps a directory from being read meanwhile."""
    if os.geteuid() == 0:
        pytest.skip('root can read every directory')
    directory.chmod(0)
    try:
        yield
    finally:
        directory.chmod(0o700)


def prompt(uuid: str, text: object, **fields: object) -> dict[str, object]:
    return {
        'type': 'user',
        'uuid': uuid,
        'timestamp': '2026-12-01T12:00:00.000Z',
        'isSidechain': False,
        'message': {'role': 'user', 'content': text},
        **fields,
    }


def queued(uuid: str, text: object, **fields: object) -> dict[str, object]:
    """A prompt that arrived while a turn was running."""
    return {
        'type': 'attachment',
        'uuid': uuid,
        'timestamp': '2026-12-01T12:00:00.500Z',
        'isSidechain': False,
        'attachment': {
            'type': 'queued_command',
            'commandMode': 'prompt',
            'prompt': text,
            **fields,
        },
    }


def reply(uuid: str, *blocks: dict[str, object], **fields: object) -> dict[str, object]:
    return {
        'type': 'assistant',
        'uuid': uuid,
        'timestamp': '2026-12-01T12:00:01.000Z',
        'isSidechain': False,
        'message': {
            'role': 'assistant',
            'content': list(blocks),
            'stop_reason': 'end_turn',
        },
        **fields,
    }


def refusal(uuid: str, **fields: object) -> dict[str, object]:
    """A reply the model's safeguards stopped, as Claude Code records one."""
    return {
        'type': 'assistant',
        'uuid': uuid,
        'timestamp': '2026-12-01T12:00:01.000Z',
        'isSidechain': False,
        'isApiErrorMessage': True,
        'message': {
            'role': 'assistant',
            'model': '<synthetic>',
            'content': [{'type': 'text', 'text': 'API Error'}],
            'stop_reason': 'refusal',
        },
        **fields,
    }


def metered_reply(
    uuid: str,
    input_tokens: int,
    cache_creation_input_tokens: int = 0,
    cache_read_input_tokens: int = 0,
    *,
    model: str = 'claude-test',
    **fields: object,
) -> dict[str, object]:
    """A reply with its model request's usage."""
    usage = {
        'input_tokens': input_tokens,
        'cache_creation_input_tokens': cache_creation_input_tokens,
        'cache_read_input_tokens': cache_read_input_tokens,
        'output_tokens': 40,
    }
    message = {
        'role': 'assistant',
        'model': model,
        'content': [{'type': 'text', 'text': 'Done.'}],
        'stop_reason': 'end_turn',
        'usage': usage,
    }
    return reply(uuid, message=message, **fields)


def tool_result(uuid: str, tool_use_id: str, content: object) -> dict[str, object]:
    return {
        'type': 'user',
        'uuid': uuid,
        'timestamp': '2026-12-01T12:00:02.000Z',
        'isSidechain': False,
        'message': {
            'role': 'user',
            'content': [
                {'type': 'tool_result', 'tool_use_id': tool_use_id, 'content': content},
            ],
        },
    }


def write_history(
    tmp_path: Path, entries: list[dict[str, object]]
) -> tuple[Path, Path, Path, Path]:
    """A session ``local_1`` with an earlier transcript ``a`` and a current one ``b``.

    Returns:
        The sessions directory, the projects directory, and the two transcripts.
    """
    sessions_dir = tmp_path / 'sessions'
    projects_dir = tmp_path / 'projects'
    write_session(
        sessions_dir,
        'account',
        sessionId='local_1',
        cliSessionId='b',
        priorCliSessionIds=['a', 'gone'],
    )
    old = write_transcript(projects_dir, 'a', [])
    current = write_transcript(projects_dir, 'b', entries)
    return sessions_dir, projects_dir, old, current
