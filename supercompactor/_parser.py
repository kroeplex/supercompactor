"""The ``supercompactor`` command's arguments: each command's parser sets
``command``, its name, for the command line to run. A command reached by
another name, such as ``flag list`` for ``contamination list``, sets the
same."""

import argparse
import re
import shlex
import sys
from . import __version__
from . import _blanking
from . import _drive
from . import _wait
from . import claude_code
from datetime import datetime
from datetime import timedelta
from pathlib import Path

STORE_VARIABLE = 'SUPERCOMPACTOR_STORE'

STATES_VARIABLE = 'SUPERCOMPACTOR_STATES'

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


def _add_store_argument(parser: argparse.ArgumentParser) -> None:
    parser.add_argument(
        '--store',
        type=Path,
        help=f'the store\'s directory (default: ${STORE_VARIABLE})',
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


def _parse_delay(text: str) -> timedelta:
    delay = _parse_duration(text)
    if not delay:
        raise argparse.ArgumentTypeError(f'not longer than zero: {text!r}')
    return delay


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
        f' (default: ${STATES_VARIABLE})',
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
    parser.add_argument(
        '--retry-delay',
        type=_parse_delay,
        default=timedelta(seconds=_drive.Options.backoff_seconds),
        metavar='DURATION',
        help='how long to wait after a failure before the first retry, doubling'
        ' with each one after, such as 30s (the default)',
    )
    parser.add_argument(
        '--max-retry-delay',
        type=_parse_delay,
        default=timedelta(seconds=_drive.Options.max_backoff_seconds),
        metavar='DURATION',
        help='the longest to wait before a retry, such as 1h (the default)',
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
    transcript.set_defaults(command='claude-code transcript')

    stops = adapter_commands.add_parser(
        'stops',
        help='print, as JSON, which of a session\'s turns had a reply stopped',
        description='Print, as JSON, the live context\'s last turns, oldest first,'
        ' each with the IDs of the replies in it that the model\'s safeguards'
        ' stopped, and every stopped reply in the session\'s subagents. A turn is'
        ' what a prompt started, up to the next one. Stops are found by the'
        ' transcript\'s fields, never its text.',
    )
    _add_session_arguments(stops)
    stops.add_argument(
        '--last',
        type=_parse_positive,
        default=100,
        metavar='N',
        help='how many of the latest turns to print (default: 100)',
    )
    stops.set_defaults(command='claude-code stops')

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
    turns.set_defaults(command='claude-code turns')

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
    wait.set_defaults(command='claude-code wait')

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
    drive.set_defaults(command='claude-code drive')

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
    call.set_defaults(command='claude-code call')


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
    listing.set_defaults(command='contamination list')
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
    scan.set_defaults(command='contamination scan')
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
        command.set_defaults(command='contamination decide', decision=decision)


def make_parser() -> argparse.ArgumentParser:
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
    init.set_defaults(command='init')

    append = commands.add_parser(
        'append',
        help='append records, one JSON object per line on stdin, as one commit',
        description='Append records, one JSON object per line on stdin, and print'
        ' the cursor after them. A record without a time gets the current one.',
    )
    _add_store_argument(append)
    append.add_argument('--subject', help='the subject of records that name none')
    append.set_defaults(command='append')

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
    read.set_defaults(command='read')

    needs_refs = commands.add_parser(
        'needs-refs',
        help='print each branch\'s asks ref and its tip, one per line',
        description='Print each branch\'s asks ref and the commit at its tip, one per'
        ' line, for a reader that waits on each to start a wait on any it lacks.',
    )
    _add_store_argument(needs_refs)
    needs_refs.set_defaults(command='needs-refs')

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
        'blank', help=_blanking.HELP, description=_blanking.DESCRIPTION
    )
    blank.set_defaults(command='blank')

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
    snapshot.set_defaults(command='snapshot')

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
    status.set_defaults(command='status')

    adapter = commands.add_parser(
        'claude-code',
        help='read and summarize Claude Code sessions',
    )
    _add_adapter_commands(adapter)

    return parser
