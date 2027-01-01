"""Resolving a Claude Code session to its transcripts.

The desktop app keeps one JSON record per session, ``<session ID>.json``, two
directories deep under its ``claude-code-sessions`` directory. Several copies of
the app can run at once, each with a profile of its own. A record's
``cliSessionId`` names the session's current transcript, and
``priorCliSessionIds`` the ones before it. A transcript is ``<ID>.jsonl`` in a
per-directory folder under ``~/.claude/projects``. Neither is a documented
contract, so this reads only the fields it needs.
"""

import contextlib
import os
import pydantic
import pydantic.alias_generators
import re
import sys
from . import _turns
from collections.abc import Sequence
from pathlib import Path
from typing import Annotated

_ID_PATTERN = re.compile(r'^[A-Za-z0-9_-]+$')
"""A session or transcript ID, which is also used in a path and a glob."""


def check_id(value: str) -> str:
    """``value``, if it's a session or transcript ID.

    Raises:
        ValueError: It isn't.
    """
    if not _ID_PATTERN.match(value):
        raise ValueError(f'not a session ID: {value!r}')
    return value


def find_sessions_pattern() -> Path:
    """Where the desktop app keeps its session records on this platform: a glob for
    the directory of each profile named ``Claude*`` beside the default ``Claude``."""
    if sys.platform == 'darwin':
        base = Path.home() / 'Library' / 'Application Support'
    elif sys.platform == 'win32':
        base = Path(os.environ.get('APPDATA', Path.home() / 'AppData' / 'Roaming'))
    else:
        base = Path(os.environ.get('XDG_CONFIG_HOME', Path.home() / '.config'))
    return base / 'Claude*' / 'claude-code-sessions'


def find_projects_dir() -> Path:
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
    cli_session_id: Annotated[str, pydantic.AfterValidator(check_id)] | None = None
    """The current transcript's ID."""

    prior_cli_session_ids: (
        tuple[Annotated[str, pydantic.AfterValidator(check_id)], ...] | None
    ) = None
    """Earlier transcripts' IDs, oldest first."""

    title: str | None = None
    is_archived: bool = False
    last_activity_at: int | None = None
    """Milliseconds since the epoch."""

    spawned_from: SpawnedFrom | None = None


def _pick_latest(paths: Sequence[Path]) -> Path:
    return max(paths, key=lambda path: path.stat().st_mtime)


def _read_record(path: Path) -> SessionRecord:
    """A session record.

    Raises:
        OSError: It can't be read, or isn't one.
    """
    text = path.read_text(encoding='utf-8', errors='replace')
    try:
        record = SessionRecord.model_validate(_turns.parse_line(text))
    except pydantic.ValidationError:
        # Its message would quote the record.
        raise OSError(f'{path} isn\'t a session record') from None
    return record


def _list_records(session_id: str, sessions_dir: Path | None) -> list[Path]:
    """The records with a session's ID, readable or not, in ``sessions_dir`` or else
    in any profile that :func:`find_sessions_pattern` covers."""
    where = sessions_dir or find_sessions_pattern()
    root, pattern = (
        (where, '.') if sessions_dir else (where.parents[1], '/'.join(where.parts[-2:]))
    )
    return sorted(root.glob(f'{pattern}/*/*/{check_id(session_id)}.json'))


def find_session(session_id: str, sessions_dir: Path | None = None) -> SessionRecord:
    """A session's current record, in ``sessions_dir`` or else in any profile that
    :func:`find_sessions_pattern` covers: the most recently active, if there are
    several.

    Raises:
        LookupError: No record has that ID.
        OSError: One that does can't be read, and could be the current one.
    """
    records = [_read_record(path) for path in _list_records(session_id, sessions_dir)]
    if not records:
        raise LookupError(
            f'no session record for {session_id} in'
            f' {sessions_dir or find_sessions_pattern()}'
        )
    return max(records, key=lambda record: record.last_activity_at or 0)


def list_known_transcripts(
    session_id: str, sessions_dir: Path | None = None
) -> list[str]:
    """The IDs of a session's transcripts, as every record of it that can be read
    names them, whether or not they can be found."""
    transcripts: list[str] = []
    for path in _list_records(session_id, sessions_dir):
        with contextlib.suppress(OSError):
            record = _read_record(path)
            transcripts += record.prior_cli_session_ids or ()
            transcripts += [record.cli_session_id] if record.cli_session_id else []
    return transcripts


def _check_link(path: str | Path) -> None:
    """Check that a path isn't a link to what isn't there, such as a directory on a
    disk that's gone.

    Raises:
        OSError: It is.
    """
    if os.path.islink(path):
        os.stat(path)


def list_names(directory: Path) -> list[str]:
    """What a directory holds, in no order: nothing if there's no such directory.
    Unlike a glob, which takes a directory it can't read for an empty one.

    Raises:
        OSError: It can't be read, or it or the one it's in is a link to one that
            isn't there.
    """
    try:
        names = os.listdir(directory)
    except FileNotFoundError, NotADirectoryError:
        _check_link(directory)
        _check_link(directory.parent)
        names = []
    return names


def _exists(path: str) -> bool:
    """Whether there's a file, or a link, even one to a file that can't be reached.

    Raises:
        OSError: That can't be told.
    """
    try:
        os.lstat(path)
        exists = True
    except FileNotFoundError, NotADirectoryError:
        exists = False
    return exists


def find_transcript(cli_session_id: str, projects_dir: Path | None = None) -> Path:
    """A transcript's path, from its ID. A directory that can't be read is ignored if
    another has it.

    Raises:
        LookupError: No transcript has that ID.
        OSError: None was found, but it could be in a directory that can't be read.
    """
    name = f'{check_id(cli_session_id)}.jsonl'
    root = projects_dir or find_projects_dir()
    paths: list[Path] = []
    errors: list[OSError] = []
    directories = [f'{root}/{directory}' for directory in list_names(root)]
    for directory in directories:
        path = f'{directory}/{name}'
        try:
            paths += [Path(path)] if _exists(path) else []
        except OSError as error:
            errors.append(error)
    if not paths:
        for directory in directories:
            _check_link(directory)
        raise errors[0] if errors else LookupError(f'no transcript {cli_session_id}')
    return _pick_latest(paths)


def find_current_transcript(
    session: SessionRecord,
    projects_dir: Path | None = None,
) -> Path:
    """The transcript that a session is writing.

    Raises:
        LookupError: It has none.
        OSError: It could be in a directory that can't be read.
    """
    if session.cli_session_id is None:
        raise LookupError(f'session {session.session_id} has no transcript yet')
    return find_transcript(session.cli_session_id, projects_dir)


def list_transcripts(
    session: SessionRecord,
    projects_dir: Path | None = None,
) -> list[Path]:
    """A session's transcripts that still exist, oldest first, current last.

    Raises:
        LookupError: The session has no current transcript.
        OSError: One of them could be in a directory that can't be read.
    """
    current = find_current_transcript(session, projects_dir)
    prior = []
    for cli_session_id in session.prior_cli_session_ids or ():
        with contextlib.suppress(LookupError):
            prior.append(find_transcript(cli_session_id, projects_dir))
    return [*prior, current]
