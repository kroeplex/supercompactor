"""The ``supercompactor`` command."""

import argparse
import asyncio
import json
import logging
import os
import pydantic
import re
import shlex
import signal
import sys
from . import __version__
from . import _blanking
from . import _call
from . import _drive
from . import _flagging
from . import _git_store
from . import _record
from . import _snapshot
from . import _status
from . import _store
from . import _wait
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

_TOKENS_PATTERN = re.compile(r'([0-9]+)([km]?)', re.IGNORECASE)

_TOKEN_UNITS = {'': 1, 'k': 1000, 'm': 1_000_000}

_ROLL_AT = 200_000
"""The default context, in tokens, at which a summarizer is due to roll."""

_DEFAULT_CALL = (
    sys.executable,
    '-m',
    'supercompactor',
    'claude-code',
    'call',
    '--instructions',
    '{instructions}',
    '--schema',
    '{schema}',
)
"""``drive``'s default model call: Claude Code in print mode, through
``claude-code call``."""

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
                _fail(f'line {number}: {_record.describe_errors(error)}')
            except ValueError as error:
                _fail(f'line {number}: {error}')
    return records


async def _init(args: argparse.Namespace) -> None:
    await _git_store.GitStore.init(args.store_dir, args.branch)


async def _append(args: argparse.Namespace) -> None:
    records = _parse_records(sys.stdin, args.subject)
    if not records:
        _fail('no records on stdin')
    print(await _get_store(args).append(records))


async def _list_flags(args: argparse.Namespace) -> None:
    """List each session's latest mark: under ``flag``, the earlier name, only
    those of the reason from before reasons, as they were shown then."""
    store = _get_store(args)
    listed = [
        {'subject': subject, **_status.mark_to_json(flag, legacy=args.legacy)}
        for subject in args.subject or await store.subjects()
        for flag in _status.read_flags(await store.records(subject))
        if not args.legacy or flag.reason == _record.REFUSAL
    ]
    if args.json:
        print(json.dumps(listed, indent=2))
    for flag in [] if args.json else listed:
        print(
            f'{flag['subject']}: {flag['session']}: {flag['state']}'
            f'{', held' if flag['held'] else ''}, {flag['count']} stopped,'
            f' the first at {flag['first']}'
        )


async def _decide_flag(args: argparse.Namespace) -> None:
    """Append a person's decision on a session's standing flag: a clear, or a
    hold, which keeps the flag's state."""
    if args.by is None and not sys.stdin.isatty():
        _fail(
            'a person decides on a flag: run this in a terminal, or say who with --by'
        )
    store = _get_store(args)
    records = await store.records(args.subject)
    history = _flagging.read_history(records, args.session)
    flag = history[-1] if history else None
    if flag is None or flag.state not in _record.STANDING_STATES:
        _fail(f'{args.subject} has no standing flag on {args.session}', _FAILURE)
    if args.since is not None and flag.time.replace(microsecond=0) != args.since:
        _fail(
            f'the flag on {args.session} has changed since {args.since.isoformat()}:'
            ' read it again before deciding',
            _FAILURE,
        )
    decision = _flagging.make_record(
        args.subject,
        args.session,
        'cleared' if args.decision == 'clear' else flag.state or 'contaminated',
        flag.evidence,
        flag.audience,
        by=args.by or 'terminal',
    )
    switch_on = _flagging.record_switch_on(args.subject, records, flag.audience)
    print(await store.append([*([switch_on] if switch_on else []), decision]))


def _to_hooks(args: argparse.Namespace) -> _flagging.Hooks:
    return _flagging.Hooks(
        on_contamination=(
            tuple(args.on_contamination) if args.on_contamination is not None else None
        ),
        on_flag=tuple(args.on_flag) if args.on_flag is not None else None,
    )


async def _scan_flag(args: argparse.Namespace) -> None:
    """Record where a session's flag stands, with no model call, as drive does
    for a session it summarizes. A session not on this machine has nothing here
    to record."""
    try:
        session = claude_code.find_session(args.session, args.sessions_dir)
    except LookupError:
        logging.getLogger(__name__).info(
            '%s: session %s isn\'t here', args.subject, args.session
        )
        transcripts = []
    else:
        transcripts = claude_code.list_transcripts(session, args.projects_dir)
    store = _get_store(args)
    records = await store.records(args.subject)
    judgement = _flagging.judge(
        args.subject, args.session, transcripts, records, args.audience
    )
    if judgement.new_records:
        print(await store.append(judgement.new_records))
    if judgement.new_flag is not None:
        await _flagging.report(
            judgement.new_flag,
            judgement.earlier,
            judgement.enforce_from,
            _to_hooks(args),
        )


async def _blank(args: argparse.Namespace) -> None:
    del args
    sys.stdout.write(_blanking.blank(sys.stdin.read()))


async def _read(args: argparse.Namespace) -> None:
    subjects = set(args.subject or ())
    for entry in await _get_store(args).read(args.since, args.branch):
        if not subjects or entry.record.get('subject') in subjects:
            record = json.dumps({'cursor': entry.cursor, 'record': entry.record})
            print(_blanking.blank(record))


async def _list_needs_refs(args: argparse.Namespace) -> None:
    for ref, tip in (await _get_store(args).list_needs_refs()).items():
        print(f'{ref} {tip}')


async def _snapshot_command(args: argparse.Namespace) -> None:
    store = _get_store(args)
    audiences = frozenset(args.audience) if args.audience else None
    snapshots = []
    for subject in args.subject or await store.subjects():
        records = await store.records(subject)
        shown = _flagging.leave_out_held(records, _flagging.find_enforce_from(records))
        snapshot = _snapshot.build(subject, shown, audiences)
        if snapshot is not None:
            snapshots.append(snapshot)
    if args.json:
        rendered = json.dumps(_snapshot.to_json(snapshots), indent=2)
    else:
        rendered = '\n'.join(map(_snapshot.render_markdown, snapshots))
    if args.json or snapshots:
        print(_blanking.blank(rendered))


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
    options = _status.Options(
        stale=args.stale,
        roll_at=args.roll_at,
        now=datetime.now(UTC),
    )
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


def _has_store(args: argparse.Namespace) -> bool:
    """Whether ``--subject`` and a store are given, for a session's flag."""
    return args.subject is not None and (
        args.store is not None or bool(os.environ.get(_STORE_VARIABLE))
    )


async def _read_flag_history(
    args: argparse.Namespace, transcripts: Sequence[Path]
) -> tuple[list[_record.Record], datetime | None]:
    """The session's ``contaminated`` records, from the subject's records in the
    store when :func:`_has_store`, brought up to date with its transcripts, and
    when holding was switched on."""
    records = await _get_store(args).records(args.subject) if _has_store(args) else []
    history = _flagging.read_history(records, args.session_id)
    update = _flagging.update(
        args.subject or 'unknown',
        args.session_id,
        claude_code.read_flags(transcripts),
        history,
        'unknown',
    )
    return [
        *history,
        *([update] if update is not None else []),
    ], _flagging.find_enforce_from(records)


async def _turns(args: argparse.Namespace) -> None:
    session = claude_code.find_session(args.session_id, args.sessions_dir)
    transcripts = claude_code.list_transcripts(session, args.projects_dir)
    history, enforce_from = await _read_flag_history(args, transcripts)
    cleared = _flagging.find_clear_time(history) if enforce_from is not None else None
    # Without the store, a person's decisions aren't known: any stop holds it.
    if _flagging.is_held(history, enforce_from) or (
        enforce_from is not None and not _has_store(args) and bool(history)
    ):
        first = _flagging.find_first_stop(history)
        stopped = first.isoformat() if first else 'an unknown time'
        print(
            f'[flagged: stopped at {stopped};'
            ' nothing of this session is printed until a person clears the flag]'
        )
    else:
        since = max(
            (time for time in (args.since, cleared) if time is not None), default=None
        )
        turns = claude_code.read_turns(
            transcripts,
            args.after,
            since=since,
            until=args.until,
            max_chars=args.max_chars,
        )
        for line in turns.lines:
            print(line)
        if turns.more:
            print('[--max-chars reached; more to read]')
        if turns.cursor is not None:
            print(f'next: --after {turns.cursor}')


async def _wait_command(args: argparse.Namespace) -> None:
    run = await _wait.wait(
        _wait.Options(
            session_id=args.session_id,
            state=args.state,
            skip=args.skip,
            botwatch=args.botwatch,
            ack=args.ack,
            sessions_dir=args.sessions_dir,
            projects_dir=args.projects_dir,
        ),
    )
    sys.stdout.flush()
    sys.stdout.buffer.write(run.output)
    sys.stdout.buffer.flush()
    if run.transcript is not None:
        _fail(
            f'{args.state / 'watch.yaml'} doesn\'t watch the session\'s current'
            f' transcript: re-arm on {run.transcript}',
            run.status,
        )
    elif run.status != 0:
        raise SystemExit(run.status)


def _cancel_on_signals() -> None:
    """Have ``SIGINT`` and ``SIGTERM`` cancel the running task, so it ends its
    child processes and cleans up before exiting."""
    task = asyncio.current_task()
    assert task is not None
    loop = asyncio.get_running_loop()
    for number in (signal.SIGINT, signal.SIGTERM):
        loop.add_signal_handler(number, task.cancel)


async def _drive_command(args: argparse.Namespace) -> None:
    logging.basicConfig(
        level=logging.INFO, format='%(asctime)s %(levelname)s %(message)s'
    )
    options = _drive.Options(
        store=_get_store(args),
        states=_get_states(args).resolve(),
        call=tuple(args.call),
        max_chars=args.max_chars,
        concurrency=args.concurrency,
        call_timeout=args.call_timeout.total_seconds(),
        rescan_seconds=args.rescan.total_seconds(),
        botwatch=args.botwatch,
        hooks=_to_hooks(args),
        sessions_dir=args.sessions_dir,
        projects_dir=args.projects_dir,
    )
    _cancel_on_signals()
    try:
        await _drive.drive(options)
    except asyncio.CancelledError:
        logging.getLogger(__name__).info('stopped')


async def _call_command(args: argparse.Namespace) -> None:
    options = claude_code.ClaudeOptions(
        instructions=args.instructions,
        schema=args.schema,
        model=args.model,
        claude=args.claude,
        config_dir=args.config_dir,
    )
    _cancel_on_signals()
    try:
        reply = await claude_code.run_claude(options, sys.stdin.buffer.read())
    except claude_code.ClaudeError as error:
        _fail(
            str(error),
            (
                _call.STOPPED_STATUS
                if error.stopped
                else _call.ACCOUNT_STATUS if error.account else _FAILURE
            ),
        )
    except asyncio.CancelledError:
        _fail('stopped by a signal', _FAILURE)
    print(json.dumps(reply))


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


def _parse_tokens(text: str) -> int:
    match = _TOKENS_PATTERN.fullmatch(text)
    tokens = int(match[1]) * _TOKEN_UNITS[match[2].lower()] if match else 0
    if tokens <= 0:
        raise argparse.ArgumentTypeError(f'not a token count such as 200k: {text!r}')
    return tokens


def _parse_positive(text: str) -> int:
    try:
        number = int(text)
    except ValueError:
        number = 0
    if number <= 0:
        raise argparse.ArgumentTypeError(f'not a positive number: {text!r}')
    return number


def _parse_pattern(text: str) -> re.Pattern[str]:
    try:
        pattern = re.compile(text)
    except re.error as error:
        raise argparse.ArgumentTypeError(f'not a regex: {error}') from error
    return pattern


def _parse_session_id(text: str) -> str:
    try:
        session_id = claude_code.check_id(text)
    except ValueError as error:
        raise argparse.ArgumentTypeError(str(error)) from error
    return session_id


def _parse_call(text: str) -> list[str]:
    try:
        command = shlex.split(text)
    except ValueError as error:
        raise argparse.ArgumentTypeError(f'not a command: {error}') from error
    if not command:
        raise argparse.ArgumentTypeError('no command')
    return command


def _add_session_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument(
        'session_id',
        type=_parse_session_id,
        help='the desktop session\'s ID',
    )
    _add_session_dir_arguments(parser)


def _add_session_dir_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument(
        '--sessions-dir',
        type=Path,
        help='the desktop app\'s session records (default:'
        f' {claude_code.find_sessions_pattern()})',
    )
    parser.add_argument(
        '--projects-dir',
        type=Path,
        help=f'Claude Code\'s transcripts (default: {claude_code.find_projects_dir()})',
    )


def _add_botwatch_argument(parser: argparse.ArgumentParser) -> None:
    parser.add_argument(
        '--botwatch',
        default=_wait.find_botwatch(),
        metavar='PATH',
        help='the botwatch to run (default: %(default)s)',
    )


def _add_wait_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument(
        '--state',
        type=Path,
        required=True,
        help='the summarizer\'s state directory',
    )
    parser.add_argument(
        '--skip',
        type=_parse_pattern,
        metavar='REGEX',
        help='what a routine reply matches in full, such as \'^heartbeat: .*$\''
        ' (default: wake for every run that prints events)',
    )
    parser.add_argument(
        '--ack',
        type=int,
        metavar='SEQ',
        help='passed to the first botwatch run: the seq of the last line handled',
    )
    _add_botwatch_argument(parser)


def _add_states_argument(parser: argparse.ArgumentParser) -> None:
    parser.add_argument(
        '--states',
        type=Path,
        help='the directory holding a state directory per subject'
        f' (default: ${_STATES_VARIABLE})',
    )


def _add_drive_arguments(parser: argparse.ArgumentParser) -> None:
    _add_store_argument(parser)
    _add_states_argument(parser)
    parser.add_argument(
        '--on-contamination',
        type=_parse_call,
        metavar='COMMAND',
        help='a command to run on each new stop, held or not, split as --call'
        ' is, given on stdin a JSON object with the subject, session, reason,'
        ' state, count, first and last stop times, and whether the mark holds'
        ' the session, and none of the session\'s text',
    )
    parser.add_argument(
        '--on-flag',
        type=_parse_call,
        metavar='COMMAND',
        help='as --on-contamination, given the mark as before reasons: no reason,'
        ' and the state `flagged` for `contaminated`',
    )
    parser.add_argument(
        '--call',
        type=_parse_call,
        default=list(_DEFAULT_CALL),
        metavar='COMMAND',
        help='the model call, split as a shell would but run without one:'
        ' {instructions} and {schema} in an argument become those files\''
        ' paths, the prompt comes on stdin, and {"records": [...]} is expected'
        ' on stdout (default: Claude Code in print mode, through'
        ' `supercompactor claude-code call`)',
    )
    parser.add_argument(
        '--max-chars',
        type=_parse_positive,
        default=_drive.Options.max_chars,
        metavar='N',
        help='the most a window holds, as `turns --max-chars` reads it'
        ' (default: %(default)s)',
    )
    parser.add_argument(
        '--concurrency',
        type=_parse_positive,
        default=_drive.Options.concurrency,
        metavar='N',
        help='the most model calls at once, across subjects (default: %(default)s)',
    )
    parser.add_argument(
        '--call-timeout',
        type=_parse_duration,
        default=timedelta(seconds=_drive.Options.call_timeout),
        metavar='DURATION',
        help='how long a model call can take, such as 10m (the default)',
    )
    parser.add_argument(
        '--rescan',
        type=_parse_duration,
        default=timedelta(seconds=_drive.Options.rescan_seconds),
        metavar='DURATION',
        help='how often to rescan the states for subjects, such as 1m (the' ' default)',
    )
    _add_botwatch_argument(parser)
    _add_session_dir_arguments(parser)


def _add_call_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument(
        '--instructions',
        type=Path,
        required=True,
        metavar='FILE',
        help='the system prompt',
    )
    parser.add_argument(
        '--schema',
        type=Path,
        required=True,
        metavar='FILE',
        help='the JSON schema of the model\'s output',
    )
    parser.add_argument(
        '--model',
        default=claude_code.MODEL,
        help='the model (default: %(default)s)',
    )
    parser.add_argument(
        '--claude',
        default=claude_code.CLAUDE,
        metavar='PATH',
        help='the Claude Code to run (default: %(default)s)',
    )
    parser.add_argument(
        '--config-dir',
        type=Path,
        metavar='DIR',
        help='Claude Code\'s config directory for the call, logged in once'
        f' (default: ${claude_code.CONFIG_DIR_VARIABLE}, or else'
        f' {claude_code.find_config_dir()})',
    )


def _add_adapter_commands(adapter: argparse.ArgumentParser) -> None:
    """The ``claude-code`` commands."""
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
        ' print the current transcript. While a flag holds the session, print'
        ' only when it was stopped, and after a clear, nothing from before it.',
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
    _add_store_argument(turns)
    turns.add_argument(
        '--subject',
        help='the session\'s subject, whose records in the store hold its flag'
        ' and its clears; without it, the flag is read from the transcripts alone',
    )
    turns.set_defaults(run=_turns)

    wait = adapter_commands.add_parser(
        'wait',
        help='wait on a session with botwatch, sleeping through routine turns',
        description='Run `botwatch run --config STATE/watch.yaml --state'
        ' STATE/state.yaml` and exit as it does, with its output, or exit 75'
        ' once the config watches one of Claude Code\'s transcripts but not the'
        ' session\'s current one. With --skip,'
        ' a run that prints events is skipped when the session\'s messages'
        ' after the one in STATE/cursor are routine: they hold a main-thread'
        ' turn end, no prompt from a human or a peer, and no reply text that'
        ' --skip doesn\'t match in full. The command then writes their last'
        ' turn end to STATE/cursor, and runs botwatch again, acknowledging the'
        ' output, without exiting. The summarizer saves the cursor only while'
        ' this command isn\'t running, so the two never write it at once.',
    )
    _add_session_arguments(wait)
    _add_wait_arguments(wait)
    wait.set_defaults(run=_wait_command)

    drive = adapter_commands.add_parser(
        'drive',
        help='summarize every subject whose state directory has a driver.yaml,'
        ' with one model call per window',
        description='Drive every state directory in --states that holds a'
        ' driver.yaml, rescanning for new and departed ones, until stopped. For'
        ' each, wait as `wait` does, read the turns after STATE/cursor (or the'
        ' recent past without one), call the model once per window, append the'
        ' records it returns once every one is valid, and save the cursor. A'
        ' failure moves no cursor: it goes to STATE/driver-error, and the call'
        ' is retried with backoff. A directory another process drives, or with'
        ' a STATE/summarizer file, is skipped.',
    )
    _add_drive_arguments(drive)
    drive.set_defaults(run=_drive_command)

    call = adapter_commands.add_parser(
        'call',
        help='make drive\'s model call with Claude Code in print mode',
        description='Run `claude -p` with no tools, the instructions as the'
        ' system prompt and the schema for structured output, the prompt on'
        ' stdin, under a config directory of its own, and print'
        ' {"records": [...], "usage": {...}}. Exits 75 when the failure is the'
        ' account\'s, such as authentication, quota or a rate limit.',
    )
    _add_call_arguments(call)
    call.set_defaults(run=_call_command)


def _add_flag_commands(flag: argparse.ArgumentParser, *, legacy: bool) -> None:
    """Add ``list``, ``scan``, and ``clear`` and ``hold``: a person's decisions
    on a mark; under ``flag``, the earlier name, ``legacy`` lists as before."""
    flag.set_defaults(legacy=legacy)
    flag_commands = flag.add_subparsers(required=True, metavar='COMMAND')
    listing = flag_commands.add_parser(
        'list',
        help='list every session\'s flag in the store',
        description='List each subject\'s sessions\' latest flags from the store'
        ' alone, with whether each holds its session by this machine\'s switch-on,'
        ' its holds, its history of decisions and the session\'s transcripts: a'
        ' record read from one and written during a hold stays out of view.',
    )
    _add_store_argument(listing)
    listing.add_argument(
        '--subject', action='append', help='a subject (repeatable; default: all)'
    )
    listing.add_argument('--json', action='store_true', help='print JSON')
    listing.set_defaults(run=_list_flags)
    scan = flag_commands.add_parser(
        'scan',
        help='record a session\'s flag, for one drive doesn\'t summarize',
        description='Record where a subject\'s session\'s flag stands, and this'
        ' machine\'s switch-on, from the session\'s transcripts, as drive does for'
        ' a session it summarizes, with no model call: for one that\'s paused,'
        ' stopped or not summarized at all. Prints the store\'s cursor if it'
        ' appended a record.',
    )
    _add_store_argument(scan)
    scan.add_argument('--subject', required=True)
    scan.add_argument(
        '--session', required=True, type=_parse_session_id, help='the session\'s ID'
    )
    scan.add_argument(
        '--audience',
        default='private',
        help='the audience of the records it appends (default: %(default)s)',
    )
    scan.add_argument(
        '--on-contamination',
        type=_parse_call,
        metavar='COMMAND',
        help='a command to run on a new stop, as drive\'s --on-contamination runs',
    )
    scan.add_argument(
        '--on-flag',
        type=_parse_call,
        metavar='COMMAND',
        help='a command to run on a new stop, as drive\'s --on-flag runs',
    )
    _add_session_dir_arguments(scan)
    scan.set_defaults(run=_scan_flag)
    for decision, summary, description in (
        (
            'clear',
            'clear a session\'s standing flag, as a person',
            'Clear the standing flag on a subject\'s session. Once cleared, drive'
            ' summarizes the session again from the clear on, and `turns` prints it'
            ' from the clear on: what came before stays unsummarized and unprinted.',
        ),
        (
            'hold',
            'hold a session whose flag predates the switch-on, as a person',
            'Hold a subject\'s session on its standing flag, as a stop after the'
            ' switch-on would: drive makes no call on it, and `turns` prints none of'
            ' it, until a person clears it.',
        ),
    ):
        command = flag_commands.add_parser(
            decision,
            help=summary,
            description=f'{description} Only a person decides, so without --by it'
            ' refuses unless stdin is a terminal.',
        )
        _add_store_argument(command)
        command.add_argument('--subject', required=True)
        command.add_argument('--session', required=True, help='the session\'s ID')
        command.add_argument(
            '--by',
            help='who is deciding, for a person\'s action from a program, such as a'
            ' button (default: a terminal is required)',
        )
        command.add_argument(
            '--since',
            type=_parse_time,
            metavar='TIME',
            help='refuse unless the flag is still the one `flag list` showed with'
            ' this `since`, as no stop has landed since',
        )
        command.set_defaults(run=_decide_flag, decision=decision)


def _make_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog='supercompactor',
        description='Compact agent sessions into a stream of typed records.',
    )
    parser.add_argument('--version', action='version', version=__version__)
    commands = parser.add_subparsers(required=True, metavar='COMMAND')

    init = commands.add_parser('init', help='create a git store')
    init.add_argument('store_dir', type=Path, metavar='STORE')
    init.add_argument(
        '--branch',
        help='the branch this store\'s appends go to, one per writer of a store'
        ' copied between machines, such as the machine\'s name (default for a new'
        ' store: main); an existing store has to write it already',
    )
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
        '--branch',
        help='the branch to read, whose commits the cursors are (default: the one'
        ' checked out)',
    )
    read.add_argument(
        '--subject',
        action='append',
        help='only this subject\'s records (repeatable; default: all)',
    )
    read.set_defaults(run=_read)

    needs_refs = commands.add_parser(
        'needs-refs',
        help='print each branch\'s asks ref and its tip, one per line',
        description='Print each branch\'s asks ref and the commit at its tip, one per'
        ' line, for a reader that waits on each to start a wait on any it lacks.',
    )
    _add_store_argument(needs_refs)
    needs_refs.set_defaults(run=_list_needs_refs)

    _add_flag_commands(
        commands.add_parser(
            'contamination', help='act on a session\'s contamination mark'
        ),
        legacy=False,
    )
    _add_flag_commands(
        commands.add_parser(
            'flag', help='the contamination commands, by their earlier name'
        ),
        legacy=True,
    )

    blank = commands.add_parser(
        'blank',
        help='copy stdin to stdout with each password blanked',
        description='Copy stdin to stdout, each password in it replaced by'
        ' [redacted <kind>]. The kinds: ' + ', '.join(_blanking.KINDS) + '.',
    )
    blank.set_defaults(run=_blank)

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
        ' the oldest turn end after that message was written, when the'
        ' summarizer last wrote a record, and how large the summarizer\'s'
        ' context is. A subject is stopped without a running watch, behind'
        ' when a turn that ended more than --stale ago is unread, and unknown'
        ' when that can\'t be told. A summarizer whose context has reached'
        ' --roll-at is due to roll to a fresh session.',
    )
    _add_store_argument(status)
    _add_states_argument(status)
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
    status.add_argument(
        '--roll-at',
        type=_parse_tokens,
        default=_ROLL_AT,
        metavar='TOKENS',
        help='the context at which a summarizer is due to roll to a fresh'
        ' session, such as 200k (the default), 1m or 150000',
    )
    status.add_argument('--json', action='store_true', help='print JSON')
    status.set_defaults(run=_status_command)

    adapter = commands.add_parser(
        'claude-code',
        help='read and summarize Claude Code sessions',
    )
    _add_adapter_commands(adapter)

    return parser


def main(argv: Sequence[str] | None = None) -> None:
    args = _make_parser().parse_args(argv)
    try:
        asyncio.run(args.run(args))
    except (_store.StoreError, LookupError, OSError) as error:
        _fail(str(error), _FAILURE)
