"""Resolving a Claude Code session to its transcript.

The desktop app keeps one JSON record per session, ``<session ID>.json``, two
directories deep under its ``claude-code-sessions`` directory. A record's
``cliSessionId`` names the session's current transcript, and
``priorCliSessionIds`` the ones before it. A transcript is ``<ID>.jsonl`` in a
per-directory folder under ``~/.claude/projects``.
"""

import os
import pydantic
import pydantic.alias_generators
import re
import sys
from collections.abc import Sequence
from pathlib import Path

_SESSION_ID = re.compile(r'^[A-Za-z0-9_-]+$')
"""A session or transcript ID, which is also used in a glob, so no wildcards."""


def default_sessions_dir() -> Path:
    """Where the desktop app keeps its session records on this platform."""
    if sys.platform == 'darwin':
        base = Path.home() / 'Library' / 'Application Support'
    elif sys.platform == 'win32':
        base = Path(os.environ.get('APPDATA', Path.home() / 'AppData' / 'Roaming'))
    else:
        base = Path(os.environ.get('XDG_CONFIG_HOME', Path.home() / '.config'))
    return base / 'Claude' / 'claude-code-sessions'


def default_projects_dir() -> Path:
    """Where Claude Code keeps transcripts: ``$CLAUDE_CONFIG_DIR/projects``."""
    config_dir = os.environ.get('CLAUDE_CONFIG_DIR')
    return (Path(config_dir) if config_dir else Path.home() / '.claude') / 'projects'


class SpawnedFrom(pydantic.BaseModel):
    model_config = pydantic.ConfigDict(
        alias_generator=pydantic.alias_generators.to_camel,
        validate_by_name=True,
        extra='ignore',
        frozen=True,
    )

    session_id: str
    """The session that started this one."""


class SessionRecord(pydantic.BaseModel):
    """The fields of a desktop session record that the adapter reads."""

    model_config = pydantic.ConfigDict(
        alias_generator=pydantic.alias_generators.to_camel,
        validate_by_name=True,
        extra='ignore',
        frozen=True,
    )

    session_id: str
    cli_session_id: str | None = None
    """The current transcript's ID."""

    prior_cli_session_ids: tuple[str, ...] | None = None
    """Earlier transcripts' IDs, oldest first."""

    title: str | None = None
    is_archived: bool = False
    last_activity_at: int | None = None
    """Milliseconds since the epoch."""

    spawned_from: SpawnedFrom | None = None


def _check_id(value: str) -> str:
    if not _SESSION_ID.match(value):
        raise ValueError(f'not a session ID: {value!r}')
    return value


def _latest(paths: Sequence[Path]) -> Path:
    return max(paths, key=lambda path: path.stat().st_mtime)


def find_session(session_id: str, sessions_dir: Path | None = None) -> SessionRecord:
    """A session's current record.

    Raises:
        LookupError: No record has that ID.
    """
    pattern = f'*/*/{_check_id(session_id)}.json'
    paths = sorted((sessions_dir or default_sessions_dir()).glob(pattern))
    if not paths:
        raise LookupError(f'no session record for {session_id}')
    records = [SessionRecord.model_validate_json(path.read_bytes()) for path in paths]
    return max(records, key=lambda record: record.last_activity_at or 0)


def find_transcript(cli_session_id: str, projects_dir: Path | None = None) -> Path:
    """A transcript's path, from its ID.

    Raises:
        LookupError: No transcript has that ID.
    """
    pattern = f'*/{_check_id(cli_session_id)}.jsonl'
    paths = list((projects_dir or default_projects_dir()).glob(pattern))
    if not paths:
        raise LookupError(f'no transcript {cli_session_id}')
    return _latest(paths)


def session_transcripts(
    session: SessionRecord,
    projects_dir: Path | None = None,
) -> list[Path]:
    """A session's transcripts that still exist, oldest first, current last.

    Raises:
        LookupError: The session has no current transcript.
    """
    if session.cli_session_id is None:
        raise LookupError(f'session {session.session_id} has no transcript yet')
    prior: list[Path] = []
    for cli_session_id in session.prior_cli_session_ids or ():
        try:
            prior.append(find_transcript(cli_session_id, projects_dir))
        except LookupError:
            pass
    return [*prior, find_transcript(session.cli_session_id, projects_dir)]
