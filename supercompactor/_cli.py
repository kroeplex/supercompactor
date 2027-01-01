"""The ``supercompactor`` command."""

import argparse
import asyncio
import dataclasses
import json
import logging
import os
import pydantic
import signal
import sys
from . import __version__
from . import _blanking
from . import _call
from . import _drive
from . import _flagging
from . import _git_store
from . import _parser
from . import _record
from . import _snapshot
from . import _status
from . import _store
from . import _wait
from . import claude_code
from collections.abc import Awaitable
from collections.abc import Callable
from collections.abc import Iterable
from collections.abc import Sequence
from datetime import UTC
from datetime import datetime
from pathlib import Path
from typing import NoReturn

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
        variable = os.environ.get(_parser.STORE_VARIABLE)
        if not variable:
            _fail(f'no store: pass --store or set ${_parser.STORE_VARIABLE}')
        path = Path(variable)
    return _git_store.GitStore(path)


def _parse_records(lines: Iterable[str], subject: str | None) -> list[_record.Record]:
    """Records from JSON lines, each given the current time if it has none."""
    now = datetime.now(UTC)
    records = []
    for number, line in enumerate(lines, start=1):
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
    records = _parse_records(map(_blanking.blank, sys.stdin), args.subject)
    if not records:
        _fail('no records on stdin')
    print(await _get_store(args).append(records))


async def _list_flags(args: argparse.Namespace) -> None:
    """List each session's latest mark: under ``flag``, the earlier name, only
    those of the reason from before reasons, as they were shown then."""
    store = _get_store(args)
    listed = [
        (subject, flag)
        for subject in args.subject or await store.subjects()
        for flag in _status.read_flags(await store.records(subject))
        if not args.legacy or flag.reason == _record.REFUSAL
    ]
    if args.json:
        marks = [
            {'subject': subject, **_status.mark_to_json(flag, legacy=args.legacy)}
            for subject, flag in listed
        ]
        print(json.dumps(marks, indent=2))
    for subject, flag in [] if args.json else listed:
        print(
            f'{subject}: {flag.session}:'
            f' {_status.describe_mark(flag, legacy=args.legacy)},'
            f' {_status.describe_stops(flag)}'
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


async def _blank(_args: argparse.Namespace) -> None:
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
        variable = os.environ.get(_parser.STATES_VARIABLE)
        if not variable:
            _fail(f'no states: pass --states or set ${_parser.STATES_VARIABLE}')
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
        print(_blanking.blank(json.dumps(_status.to_json(statuses), indent=2)))
    else:
        print(_blanking.blank(_status.render_text(statuses)), end='')


async def _transcript(args: argparse.Namespace) -> None:
    session = claude_code.find_session(args.session_id, args.sessions_dir)
    paths = (
        claude_code.list_transcripts(session, args.projects_dir)
        if args.all
        else [claude_code.find_current_transcript(session, args.projects_dir)]
    )
    for path in paths:
        print(path)


async def _print_stops(args: argparse.Namespace) -> None:
    session = claude_code.find_session(args.session_id, args.sessions_dir)
    transcripts = claude_code.list_transcripts(session, args.projects_dir)
    print(
        json.dumps(dataclasses.asdict(claude_code.read_stops(transcripts, args.last)))
    )


def _has_store(args: argparse.Namespace) -> bool:
    """Whether ``--subject`` and a store are given, for a session's flag."""
    return args.subject is not None and (
        args.store is not None or bool(os.environ.get(_parser.STORE_VARIABLE))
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
        backoff_seconds=args.retry_delay.total_seconds(),
        max_backoff_seconds=args.max_retry_delay.total_seconds(),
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


_COMMANDS: dict[str, Callable[[argparse.Namespace], Awaitable[None]]] = {
    'claude-code transcript': _transcript,
    'claude-code stops': _print_stops,
    'claude-code turns': _turns,
    'claude-code wait': _wait_command,
    'claude-code drive': _drive_command,
    'claude-code call': _call_command,
    'contamination list': _list_flags,
    'contamination scan': _scan_flag,
    'contamination decide': _decide_flag,
    'init': _init,
    'append': _append,
    'read': _read,
    'needs-refs': _list_needs_refs,
    'blank': _blank,
    'snapshot': _snapshot_command,
    'status': _status_command,
}
"""Each command's name, as the parser gives it, and what runs it."""


def main(argv: Sequence[str] | None = None) -> None:
    args = _parser.make_parser().parse_args(argv)
    command = _COMMANDS[args.command]
    try:
        asyncio.run(command(args))
    except (_store.StoreError, LookupError, OSError) as error:
        _fail(str(error), _FAILURE)
