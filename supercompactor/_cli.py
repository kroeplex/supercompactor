"""The ``supercompactor`` command."""

import argparse
import asyncio
import json
import os
import pydantic
import pydantic_core
import sys
from . import __version__
from . import _git_store
from . import _record
from . import _snapshot
from . import _status
from . import _store
from . import claude_code
from collections.abc import Sequence
from datetime import UTC
from datetime import datetime
from datetime import timedelta
from pathlib import Path
from typing import NoReturn
from typing import TextIO

_STORE_VARIABLE = 'SUPERCOMPACTOR_STORE'

_STATES_VARIABLE = 'SUPERCOMPACTOR_STATES'

_DURATION_UNITS = {'s': 1, 'm': 60, 'h': 3600, 'd': 86400}

_USAGE_ERROR = 2
"""The exit status for a bad command line or input."""

_FAILURE = 1
"""The exit status when the store or a session can't do what was asked."""


def _fail(message: str, status: int = _USAGE_ERROR) -> NoReturn:
    print(f'supercompactor: {message}', file=sys.stderr)
    raise SystemExit(status)


def _get_store(args: argparse.Namespace) -> _git_store.GitStore:
    path: Path | None = args.store
    if path is None:
        variable = os.environ.get(_STORE_VARIABLE)
        if not variable:
            _fail(f'no store: pass --store or set ${_STORE_VARIABLE}')
        path = Path(variable)
    return _git_store.GitStore(path)


def _parse_records(stdin: TextIO, subject: str | None) -> list[_record.Record]:
    """Records from JSON lines, each given the current time if it has none."""
    now = datetime.now(UTC)
    records = []
    for number, line in enumerate(stdin, start=1):
        if line.strip():
            try:
                data = json.loads(line)
                if not isinstance(data, dict):
                    raise ValueError('not a JSON object')
                data.setdefault('time', now)
                if subject is not None:
                    data.setdefault('subject', subject)
                    if data['subject'] != subject:
                        raise ValueError(f'subject is not {subject!r}')
                records.append(_record.Record.model_validate(data))
            except pydantic.ValidationError as error:
                _fail(f'line {number}: {_describe_errors(error)}')
            except ValueError as error:
                _fail(f'line {number}: {error}')
    return records


def _describe_error(detail: pydantic_core.ErrorDetails) -> str:
    location = '.'.join(str(part) for part in detail['loc']) or 'record'
    return f'{location}: {detail['msg']}'


def _describe_errors(error: pydantic.ValidationError) -> str:
    return '; '.join(
        _describe_error(detail) for detail in error.errors(include_url=False)
    )


async def _init(args: argparse.Namespace) -> None:
    await _git_store.GitStore.init(args.store_dir)


async def _append(args: argparse.Namespace) -> None:
    records = _parse_records(sys.stdin, args.subject)
    if not records:
        _fail('no records on stdin')
    print(await _get_store(args).append(records))


async def _read(args: argparse.Namespace) -> None:
    subjects = set(args.subject or ())
    for entry in await _get_store(args).read(args.since):
        if not subjects or entry.record.get('subject') in subjects:
            print(json.dumps({'cursor': entry.cursor, 'record': entry.record}))


async def _snapshot_command(args: argparse.Namespace) -> None:
    store = _get_store(args)
    audiences = frozenset(args.audience) if args.audience else None
    snapshots = []
    for subject in args.subject or await store.subjects():
        snapshot = _snapshot.build(subject, await store.records(subject), audiences)
        if snapshot is not None:
            snapshots.append(snapshot)
    if args.json:
        print(json.dumps(_snapshot.to_json(snapshots), indent=2))
    elif snapshots:
        print('\n'.join(_snapshot.render_markdown(snapshot) for snapshot in snapshots))


def _get_states(args: argparse.Namespace) -> Path:
    path: Path | None = args.states
    if path is None:
        variable = os.environ.get(_STATES_VARIABLE)
        if not variable:
            _fail(f'no states: pass --states or set ${_STATES_VARIABLE}')
        path = Path(variable)
    if not path.is_dir():
        _fail(f'{path} is not a directory')
    return path


async def _status_command(args: argparse.Namespace) -> None:
    options = _status.Options(stale=args.stale, now=datetime.now(UTC))
    statuses = await _status.check(
        _get_store(args),
        _get_states(args),
        options,
        args.subject or (),
        all_subjects=args.all,
    )
    if args.json:
        print(json.dumps(_status.to_json(statuses), indent=2))
    else:
        print(_status.render_text(statuses), end='')


async def _transcript(args: argparse.Namespace) -> None:
    session = claude_code.find_session(args.session_id, args.sessions_dir)
    paths = claude_code.list_transcripts(session, args.projects_dir)
    for path in paths if args.all else paths[-1:]:
        print(path)


async def _turns(args: argparse.Namespace) -> None:
    session = claude_code.find_session(args.session_id, args.sessions_dir)
    transcripts = claude_code.list_transcripts(session, args.projects_dir)
    turns = claude_code.read_turns(
        transcripts,
        args.after,
        since=args.since,
        until=args.until,
        max_chars=args.max_chars,
    )
    for line in turns.lines:
        print(line)
    if turns.more:
        print('[--max-chars reached; more to read]')
    if turns.cursor is not None:
        print(f'next: --after {turns.cursor}')


def _add_store_argument(parser: argparse.ArgumentParser) -> None:
    parser.add_argument(
        '--store',
        type=Path,
        help=f'the store\'s directory (default: ${_STORE_VARIABLE})',
    )


def _parse_time(text: str) -> datetime:
    try:
        time = datetime.fromisoformat(text)
    except ValueError as error:
        raise argparse.ArgumentTypeError(f'not a time: {text!r}') from error
    if time.tzinfo is None:
        raise argparse.ArgumentTypeError(f'not a time with a timezone: {text!r}')
    return time


def _parse_duration(text: str) -> timedelta:
    number, unit = text[:-1], text[-1:]
    if not number.isdigit() or unit not in _DURATION_UNITS:
        raise argparse.ArgumentTypeError(f'not a duration such as 15m: {text!r}')
    return timedelta(seconds=int(number) * _DURATION_UNITS[unit])


def _parse_positive(text: str) -> int:
    try:
        number = int(text)
    except ValueError:
        number = 0
    if number <= 0:
        raise argparse.ArgumentTypeError(f'not a positive number: {text!r}')
    return number


def _parse_session_id(text: str) -> str:
    try:
        session_id = claude_code.check_id(text)
    except ValueError as error:
        raise argparse.ArgumentTypeError(str(error)) from error
    return session_id


def _add_session_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument(
        'session_id',
        type=_parse_session_id,
        help='the desktop session\'s ID',
    )
    parser.add_argument(
        '--sessions-dir',
        type=Path,
        help='the desktop app\'s session records'
        f' (default: {claude_code.find_sessions_dir()})',
    )
    parser.add_argument(
        '--projects-dir',
        type=Path,
        help=f'Claude Code\'s transcripts (default: {claude_code.find_projects_dir()})',
    )


def _make_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog='supercompactor',
        description='Compact agent sessions into a stream of typed records.',
    )
    parser.add_argument('--version', action='version', version=__version__)
    commands = parser.add_subparsers(required=True, metavar='COMMAND')

    init = commands.add_parser('init', help='create a git store')
    init.add_argument('store_dir', type=Path, metavar='STORE')
    init.set_defaults(run=_init)

    append = commands.add_parser(
        'append',
        help='append records, one JSON object per line on stdin, as one commit',
        description='Append records, one JSON object per line on stdin, and print'
        ' the cursor after them. A record without a time gets the current one.',
    )
    _add_store_argument(append)
    append.add_argument('--subject', help='the subject of records that name none')
    append.set_defaults(run=_append)

    read = commands.add_parser(
        'read',
        help='print records after a cursor, one per line with its cursor',
    )
    _add_store_argument(read)
    read.add_argument('--since', metavar='CURSOR', help='the last cursor read')
    read.add_argument(
        '--subject',
        action='append',
        help='only this subject\'s records (repeatable; default: all)',
    )
    read.set_defaults(run=_read)

    snapshot = commands.add_parser('snapshot', help='render subjects\' current state')
    _add_store_argument(snapshot)
    snapshot.add_argument(
        '--subject',
        action='append',
        help='a subject to render (repeatable; default: all)',
    )
    snapshot.add_argument(
        '--audience',
        action='append',
        help='count only records for this audience (repeatable; default: all)',
    )
    snapshot.add_argument('--json', action='store_true', help='print JSON')
    snapshot.set_defaults(run=_snapshot_command)

    status = commands.add_parser(
        'status',
        help='show whether each subject\'s summarizer is keeping up',
        description='Show, for each subject with a state directory, whether its'
        ' summarizer\'s watch is running, when its transcript\'s last turn'
        ' ended, when the message its summarizer last read was written, when'
        ' the oldest turn end after that message was written, and when the'
        ' summarizer last wrote a record. A subject is stopped without a'
        ' running watch, behind when a turn that ended more than --stale ago'
        ' is unread, and unknown when that can\'t be told.',
    )
    _add_store_argument(status)
    status.add_argument(
        '--states',
        type=Path,
        help='the directory holding a state directory per subject'
        f' (default: ${_STATES_VARIABLE})',
    )
    subjects = status.add_mutually_exclusive_group()
    subjects.add_argument(
        '--subject',
        action='append',
        help='a subject to show (repeatable; default: those with a state directory)',
    )
    subjects.add_argument(
        '--all',
        action='store_true',
        help='show the store\'s subjects without a state directory too',
    )
    status.add_argument(
        '--stale',
        type=_parse_duration,
        default=timedelta(minutes=15),
        metavar='DURATION',
        help='how long a turn end can go unread, such as 15m (the default)',
    )
    status.add_argument('--json', action='store_true', help='print JSON')
    status.set_defaults(run=_status_command)

    adapter = commands.add_parser('claude-code', help='read Claude Code sessions')
    adapter_commands = adapter.add_subparsers(required=True, metavar='COMMAND')

    transcript = adapter_commands.add_parser(
        'transcript',
        help='print a session\'s current transcript path',
    )
    _add_session_arguments(transcript)
    transcript.add_argument(
        '--all',
        action='store_true',
        help='print earlier transcripts too, oldest first',
    )
    transcript.set_defaults(run=_transcript)

    turns = adapter_commands.add_parser(
        'turns',
        help='print a condensed view of a session\'s transcripts',
        description='Print what a session\'s transcripts hold after a message or'
        ' a time, condensed, then the cursor to pass next time. With neither,'
        ' print the current transcript.',
    )
    _add_session_arguments(turns)
    turns.add_argument('--after', metavar='UUID', help='the last message read')
    turns.add_argument(
        '--from',
        dest='since',
        type=_parse_time,
        metavar='TIME',
        help='keep only messages at or after this time, such as'
        ' 2026-11-29T00:00:00Z, reading all the session\'s transcripts',
    )
    turns.add_argument(
        '--until',
        type=_parse_time,
        metavar='TIME',
        help='keep only messages before this time',
    )
    turns.add_argument(
        '--max-chars',
        type=_parse_positive,
        metavar='N',
        help='stop at a turn end once the output would pass N characters,'
        ' saying there is more',
    )
    turns.set_defaults(run=_turns)

    return parser


def main(argv: Sequence[str] | None = None) -> None:
    args = _make_parser().parse_args(argv)
    try:
        asyncio.run(args.run(args))
    except (_store.StoreError, LookupError, OSError) as error:
        _fail(str(error), _FAILURE)
