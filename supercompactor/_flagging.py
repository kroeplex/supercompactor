"""Flags in the store: each session's ``contaminated`` records, and what they hold
back.

A session's flag is its latest ``contaminated`` record, on the session's own topic.
``drive`` appends one when the session's stopped replies or their state change,
or when the model's safeguards stop a summary call on it, with no model call. A
person appends one to clear the flag, or to hold a session that predates the
switch-on.

Holding is switched off until a switch-on time is set, in
``$SUPERCOMPACTOR_ENFORCE_FLAGS_FROM`` or else ``supercompactor/enforce-flags-from``
in the user's config directory. From then, a standing flag holds its session
when a stop in it is at or after that time and no clear covers it, or a person
held it since its last clear. A held session's turns are summarized by no call,
its summaries go into no later call, and ``turns`` prints none of it. Flags from
before the switch-on are recorded and listed, and wait for a person's decision.

A flag that can't be read counts as standing: while holding is on, it holds its
session until a person clears it.
"""

import asyncio
import collections
import dataclasses
import json
import logging
import os
import pydantic
from . import _process
from . import _record
from . import _store
from . import claude_code
from collections.abc import Iterable
from collections.abc import Sequence
from datetime import UTC
from datetime import datetime
from datetime import timedelta
from pathlib import Path

_LOGGER = logging.getLogger(__name__)

ENFORCE_VARIABLE = 'SUPERCOMPACTOR_ENFORCE_FLAGS_FROM'

_TITLE = 'Stopped by the model\'s safeguards'

_LABELS = {_record.REFUSAL: _TITLE}
"""Each reason's label, as a person reads it."""


def name_reason(reason: str) -> str:
    """A reason's label, as a person reads it: the reason itself, if it has
    none."""
    return _LABELS.get(reason, reason)


_TEXTS: dict[_record.ContaminationState, str] = {
    'contaminated': 'A reply or a summary call on this session was stopped by the'
    ' model\'s safeguards.',
    'looks_clean': 'A reply on this session was stopped by the model\'s safeguards,'
    ' and the session has since been rewound to before it. It stays marked until a'
    ' person clears it.',
    'cleared': 'A person cleared the mark.',
}


def find_enforce_file() -> Path:
    base = Path(os.environ.get('XDG_CONFIG_HOME') or Path.home() / '.config')
    return base / 'supercompactor' / 'enforce-flags-from'


def _read_enforce_file(path: Path) -> str:
    """What the setting's file holds: nothing if there's no such file.

    Raises:
        OSError: It can't be read, or it or a directory above it is a link to what
            isn't there, such as a disk that's gone.
    """
    try:
        text = path.read_text(encoding='utf-8', errors='replace')
    except FileNotFoundError, NotADirectoryError:
        for place in (path, *path.parents):
            if place.is_symlink():
                place.stat()
        text = ''
    return text


def _parse_time(text: str) -> datetime | None:
    """The time ``text`` names, in UTC, which it's in if it names no timezone;
    None if it isn't a time."""
    try:
        time = datetime.fromisoformat(text.strip())
        utc = time.replace(tzinfo=time.tzinfo or UTC).astimezone(UTC)
    except ValueError, OverflowError:
        utc = None
    return utc


def find_local_enforce_from() -> datetime | None:
    """When holding flagged sessions was switched on, as set on this machine;
    None without a setting.

    Raises:
        ValueError: The time set isn't one.
        OSError: There could be a setting, in a file that can't be read.
    """
    path = find_enforce_file()
    text = os.environ.get(ENFORCE_VARIABLE) or _read_enforce_file(path)
    time = _parse_time(text) if text.strip() else None
    if text.strip() and time is None:
        raise ValueError(f'not a time: {text.strip()!r} ({ENFORCE_VARIABLE} or {path})')
    return time


UNREADABLE_SWITCH_ON = datetime.min.replace(tzinfo=UTC)
"""The switch-on a ``holding`` record that can't be read stands for: before
every stop, so every flag holds."""


def _read_switch_ons(raw_records: Iterable[dict[str, object]]) -> list[datetime]:
    """The switch-on each ``holding`` record names, or
    :data:`UNREADABLE_SWITCH_ON` for one that can't be read."""
    return [
        (
            record.enforce_from
            if (record := _record.parse_stored(raw)) is not None
            and record.enforce_from is not None
            else UNREADABLE_SWITCH_ON
        )
        for raw in raw_records
        if raw.get('type') == 'holding'
    ]


def _read_local_switch_on() -> tuple[datetime | None, Exception | None]:
    """This machine's switch-on, or :data:`UNREADABLE_SWITCH_ON` for a
    setting that isn't a time or can't be read; and what's wrong with it, if
    anything is."""
    wrong: Exception | None = None
    try:
        local = find_local_enforce_from()
    except (ValueError, OSError) as error:
        _LOGGER.warning('holding every flag: %s', error)
        local = UNREADABLE_SWITCH_ON
        wrong = error
    return local, wrong


def _find_earliest(
    raw_records: Iterable[dict[str, object]], local: datetime | None
) -> datetime | None:
    """The earliest switch-on that a subject's ``holding`` records or this
    machine's setting names."""
    return min(
        [*_read_switch_ons(raw_records), *([local] if local is not None else [])],
        default=None,
    )


def find_enforce_from(
    raw_records: Iterable[dict[str, object]] = (),
) -> datetime | None:
    """When holding flagged sessions was switched on for a subject: the
    earliest its ``holding`` records or this machine's setting name, so a
    machine with the records has the switch-on; None while neither names one.
    A setting that isn't a time, or can't be read, holds every flag."""
    local, _ = _read_local_switch_on()
    return _find_earliest(raw_records, local)


HOLDING_TOPIC = 'holding'
"""The topic a subject's ``holding`` records go on."""


def record_switch_on(
    subject: str, raw_records: Iterable[dict[str, object]], audience: str
) -> _record.Record | None:
    """The ``holding`` record to append for this machine's switch-on, if it's
    set to a time and earlier than every one the subject's records name."""
    local, _ = _read_local_switch_on()
    recorded = _read_switch_ons(raw_records)
    return (
        _record.Record(
            time=datetime.now(UTC),
            subject=subject,
            type='holding',
            topic=HOLDING_TOPIC,
            title='Holding flagged sessions',
            text=f'Flagged sessions are held from {local.isoformat()} on.',
            audience=audience,
            enforce_from=local,
        )
        if local not in (None, UNREADABLE_SWITCH_ON)
        and all(local < time for time in recorded)
        else None
    )


UNKNOWN_TIME = datetime(1970, 1, 1, tzinfo=UTC)
"""The time of a flag whose own can't be read: before everything a session
did."""


class UnreadableFlag(_record.Record):
    """What stands in for a ``contaminated`` record that can't be read, such as
    one from a newer version: a flag that stands, with what can be read of it."""


_UNKNOWN = 'unknown'
"""What a flag or a stop holds in place of a field that can't be read."""


def _get_text(raw: dict[str, object], key: str, default: str = _UNKNOWN) -> str:
    value = raw.get(key)
    return value.strip() if isinstance(value, str) and value.strip() else default


def _read_stop(raw: object) -> _record.Evidence:
    """A stop in a record's ``evidence``, with :data:`_UNKNOWN` for what can't be
    read of it."""
    try:
        stop = _record.Evidence.model_validate(raw)
    except pydantic.ValidationError:
        fields = raw if isinstance(raw, dict) else {}
        stop = _record.Evidence(
            message=_get_text(fields, 'message'),
            time=_get_text(fields, 'time'),
            transcript=_get_text(fields, 'transcript'),
            kind=_UNKNOWN,
        )
    return stop


def _stand_in(raw: dict[str, object], earliest: datetime) -> UnreadableFlag:
    """The flag that stands in for ``raw``, at ``earliest`` if its time can't be
    read.

    Raises:
        StoreError: It doesn't name its session, so there's no telling what it
            holds.
    """
    read = _record.read_legacy(raw)
    session = _get_text(read, 'session', '')
    if not session:
        named = ', '.join(
            f'{key} {_get_text(read, key)}' for key in ('subject', 'time', 'topic')
        )
        raise _store.StoreError(
            f'a contaminated record doesn\'t name its session: {named}'
        )
    evidence = read.get('evidence')
    return UnreadableFlag.model_construct(
        time=_parse_time(_get_text(read, 'time')) or earliest,
        subject=_get_text(read, 'subject'),
        type='contaminated',
        # FIXME: not its own reason's, since a clear is always of ``refusal``, and
        # goes on that topic. See :func:`read_history`.
        topic=_record.name_topic(session, _record.REFUSAL),
        title=_TITLE,
        text='This mark can\'t be read. It may be from a newer version of'
        ' supercompactor. It stands until a person clears it.',
        audience=_get_text(read, 'audience'),
        session=session,
        reason=_get_text(read, 'reason', _record.REFUSAL),
        state='contaminated',
        evidence=tuple(
            map(_read_stop, evidence if isinstance(evidence, list | tuple) else ())
        ),
    )


def _is_flag(raw: dict[str, object]) -> bool:
    return raw.get('type') in ('contaminated', _record.LEGACY_TYPE)


def parse_records(
    raw_records: Iterable[dict[str, object]],
) -> list[_record.Record | None]:
    """Each stored record, with an :class:`UnreadableFlag` for a ``contaminated``
    one that can't be read, and None for any other.

    Raises:
        StoreError: A ``contaminated`` record can't be read and doesn't name its
            session.
    """
    records: list[_record.Record | None] = []
    latest = UNKNOWN_TIME
    for raw in raw_records:
        record = _record.parse_stored(raw)
        if _is_flag(raw):
            record = record or _stand_in(raw, latest)
            latest = max(latest, record.happened)
        records.append(record)
    return records


def _parse_flags(raw_records: Iterable[dict[str, object]]) -> list[_record.Record]:
    """The ``contaminated`` records, in the order they happened, as
    :func:`parse_records` reads them."""
    flags = parse_records(raw for raw in raw_records if _is_flag(raw))
    return sorted(
        (flag for flag in flags if flag is not None),
        key=lambda record: record.happened,
    )


def list_flags(raw_records: Iterable[dict[str, object]]) -> list[_record.Record]:
    """Each session's latest ``contaminated`` record, the latest first."""
    latest = {flag.session: flag for flag in _parse_flags(raw_records)}
    return sorted(latest.values(), key=lambda record: record.happened, reverse=True)


def read_history(
    raw_records: Iterable[dict[str, object]], session: str
) -> list[_record.Record]:
    """A session's ``contaminated`` records, in the order they happened."""
    # FIXME: every record is of ``refusal`` so far, so a session's are one mark's.
    # Once another reason writes records, key a mark's history, and everything
    # that reads one, by session and reason.
    return [flag for flag in _parse_flags(raw_records) if flag.session == session]


def _find_last_clear(history: Sequence[_record.Record]) -> int:
    return max(
        (index for index, flag in enumerate(history) if flag.state == 'cleared'),
        default=-1,
    )


def _is_same_stop(one: _record.Evidence, other: _record.Evidence) -> bool:
    """Whether two records list the same stop: by its message or, if either's can't
    be read, by its time and transcript. Without a time there's no telling, so
    they're two."""
    time = _parse_time(one.time)
    return (
        one.message == other.message
        if _UNKNOWN not in (one.message, other.message)
        else time is not None
        and time == _parse_time(other.time)
        and one.transcript == other.transcript
    )


def _leave_out_known(
    stops: Iterable[_record.Evidence], known: Sequence[_record.Evidence]
) -> list[_record.Evidence]:
    """The stops that ``known`` doesn't list."""
    return [
        stop for stop in stops if not any(_is_same_stop(stop, other) for other in known)
    ]


def _list_uncovered(
    history: Sequence[_record.Record], record: _record.Record
) -> list[datetime | None]:
    """The time of each of ``record``'s stops that the last clear in ``history``
    doesn't cover, or None for one that can't be read."""
    index = _find_last_clear(history)
    cleared = history[index].evidence if index >= 0 else ()
    return [
        _parse_time(stop.time) for stop in _leave_out_known(record.evidence, cleared)
    ]


def find_clear_time(history: Sequence[_record.Record]) -> datetime | None:
    """When a person last cleared the session's flag, if one did."""
    index = _find_last_clear(history)
    return history[index].time if index >= 0 else None


def has_unreadable(history: Sequence[_record.Record]) -> bool:
    """Whether a record of the session's flag since its last clear can't be
    read."""
    return any(
        isinstance(flag, UnreadableFlag)
        for flag in history[_find_last_clear(history) + 1 :]
    )


def is_held(history: Sequence[_record.Record], enforce_from: datetime | None) -> bool:
    """Whether a session's flag holds it: holding is on, the flag stands, and a
    stop no clear covers is from after the switch-on, or since the last clear, a
    person held it or a record of it can't be read."""
    latest = history[-1] if history else None
    stops = _list_uncovered(history, latest) if latest is not None else []
    return (
        enforce_from is not None
        and latest is not None
        and latest.state in _record.STANDING_STATES
        and (
            has_unreadable(history)
            or any(
                flag.by is not None for flag in history[_find_last_clear(history) + 1 :]
            )
            or any(stop is None or stop >= enforce_from for stop in stops)
        )
    )


def make_record(
    subject: str,
    session: str,
    state: _record.ContaminationState,
    refusals: Sequence[_record.Evidence],
    audience: str,
    *,
    by: str | None = None,
) -> _record.Record:
    """A ``contaminated`` record, its text fixed by its state; ``by`` names the
    person who wrote it."""
    return _record.Record(
        time=datetime.now(UTC),
        subject=subject,
        type='contaminated',
        topic=_record.name_topic(session, _record.REFUSAL),
        title=_TITLE,
        text=_TEXTS[state],
        audience=audience,
        session=session,
        reason=_record.REFUSAL,
        state=state,
        evidence=tuple(refusals),
        by=by,
    )


def _to_refused(refusal: claude_code.Refusal) -> _record.Evidence:
    return _record.Evidence(
        message=refusal.message,
        time=refusal.time.strip() or _UNKNOWN,
        transcript=refusal.transcript,
    )


def _carry_calls(latest: _record.Record | None) -> list[_record.Evidence]:
    """The stopped summary calls a session's latest record lists, which its
    transcripts don't hold."""
    return [
        refused
        for refused in (latest.evidence if latest else ())
        if refused.kind == 'call'
    ]


def _merge_refusals(
    latest: _record.Record | None, found: Sequence[_record.Evidence]
) -> list[_record.Evidence]:
    """The stops the latest record lists, then those found that it doesn't: a
    stop stays listed when its transcript goes."""
    kept = latest.evidence if latest else ()
    return [*kept, *_leave_out_known(found, kept)]


def sort_stop_times(refusals: Sequence[_record.Evidence]) -> list[str]:
    """The stops' times, oldest first, by the time each names, without those
    that name none."""
    times = [(_parse_time(refused.time), refused.time) for refused in refusals]
    return [text for _, text in sorted((time, text) for time, text in times if time)]


def update(
    subject: str,
    session: str,
    flags: claude_code.Flags,
    history: Sequence[_record.Record],
    audience: str,
) -> _record.Record | None:
    """The ``contaminated`` record to append for a session, if its flag changed: a
    new state, or a stop its clear doesn't cover. Nothing ends a standing
    flag."""
    latest = history[-1] if history else None
    calls = _carry_calls(latest)
    refusals = _merge_refusals(latest, [*map(_to_refused, flags.refusals)])
    state: _record.ContaminationState | None = 'contaminated' if calls else flags.state
    unchanged = (
        latest is not None
        and latest.state in ('cleared', state)
        and tuple(refusals) == latest.evidence
    )
    return (
        make_record(subject, session, state, refusals, audience)
        if state is not None and not unchanged
        else None
    )


def record_stopped_call(
    subject: str,
    session: str,
    flags: claude_code.Flags,
    history: Sequence[_record.Record],
    call: _record.Evidence,
    *,
    audience: str,
) -> _record.Record:
    """The ``contaminated`` record for a summary call the model's safeguards stopped
    on a session."""
    latest = history[-1] if history else None
    refusals = _merge_refusals(latest, [*map(_to_refused, flags.refusals), call])
    return make_record(subject, session, 'contaminated', refusals, audience)


@dataclasses.dataclass(frozen=True)
class Judgement:
    """Where a session's flag stands before a summary call."""

    subject: str
    session: str
    audience: str
    flags: claude_code.Flags
    """The flags its transcripts hold now."""

    earlier: list[_record.Record]
    """Its ``contaminated`` records already in the store."""

    new_flag: _record.Record | None
    """The record to append for a change its transcripts show, if any."""

    new_switch_on: _record.Record | None
    """The ``holding`` record to append for this machine's switch-on, if the
    subject's records don't name it."""

    enforce_from: datetime | None
    """When holding was switched on, if it is."""

    recorded_from: datetime | None
    """When holding was switched on as the subject's records have it, whatever
    this machine's setting says."""

    setting_error: Exception | None
    """What's wrong with this machine's setting, if anything is."""

    @property
    def history(self) -> list[_record.Record]:
        """Its ``contaminated`` records, the new one included."""
        return [*self.earlier, *([self.new_flag] if self.new_flag else [])]

    @property
    def new_records(self) -> list[_record.Record]:
        """The records to append: for the switch-on and for the flag, if
        any."""
        return [
            record
            for record in (self.new_switch_on, self.new_flag)
            if record is not None
        ]

    @property
    def held(self) -> bool:
        """Whether the flag holds the session."""
        return is_held(self.history, self.enforce_from)

    @property
    def doubt(self) -> Exception | None:
        """Why the session may turn out not to be held after all, if it may:
        what's wrong with this machine's setting, if nothing else holds it."""
        return (
            self.setting_error
            if self.held and not is_held(self.history, self.recorded_from)
            else None
        )

    @property
    def since(self) -> datetime | None:
        """The latest clear, from which the session is read while holding is
        on."""
        return find_clear_time(self.history) if self.enforce_from else None

    def show(
        self,
        raw_records: Sequence[dict[str, object]],
        sessions_dir: Path | None,
    ) -> list[dict[str, object]]:
        """The records a summary call's prompt may show: none held, and no
        ``contaminated`` record."""
        shown = leave_out_held(raw_records, self.enforce_from, sessions_dir)
        return [
            raw
            for raw in shown
            if raw.get('type') not in ('contaminated', _record.LEGACY_TYPE, 'holding')
        ]

    def record_stopped_call(self, call: _record.Evidence) -> list[_record.Record]:
        """The records to append for a summary call stopped on the session: the
        ``holding`` record, if any, then the ``contaminated`` record."""
        stop = record_stopped_call(
            self.subject,
            self.session,
            self.flags,
            self.history,
            call,
            audience=self.audience,
        )
        return [*([self.new_switch_on] if self.new_switch_on else []), stop]


def judge(
    subject: str,
    session: str,
    transcripts: Sequence[Path],
    raw_records: Sequence[dict[str, object]],
    audience: str,
) -> Judgement:
    """Where a session's flag stands, from its transcripts and the subject's
    records."""
    flags = claude_code.read_flags(transcripts)
    earlier = read_history(raw_records, session)
    local, setting_error = _read_local_switch_on()
    return Judgement(
        subject=subject,
        session=session,
        audience=audience,
        flags=flags,
        earlier=earlier,
        new_flag=update(subject, session, flags, earlier, audience),
        new_switch_on=record_switch_on(subject, raw_records, audience),
        enforce_from=_find_earliest(raw_records, local),
        recorded_from=_find_earliest(raw_records, None),
        setting_error=setting_error,
    )


def _read_source(raw: dict[str, object]) -> dict[str, object]:
    source = raw.get('source')
    return source if isinstance(source, dict) else {}


HOLD_LEAD = timedelta(hours=1)
"""How long before a held session's first stop its hold starts."""


@dataclasses.dataclass(frozen=True)
class Hold:
    """A stretch over which a session's records stay out of view, for good:
    from :data:`HOLD_LEAD` before the first stop that held it, to the clear
    that ended the hold, or on while it holds."""

    start: datetime
    end: datetime | None


def find_first_stop(history: Sequence[_record.Record]) -> datetime | None:
    """The time of the first stop that holds a session whose latest record is
    ``history``'s last: the first its last clear doesn't cover."""
    stops = _list_uncovered(history[:-1], history[-1]) if history else []
    return min((stop for stop in stops if stop is not None), default=None)


def _start_hold(history: Sequence[_record.Record], record: _record.Record) -> datetime:
    """When a hold over ``record`` begins: :data:`HOLD_LEAD` before its first
    stop the clears before it don't cover, or before it, with none; and at
    :data:`UNKNOWN_TIME` if there's no telling when its first stop was."""
    stops = _list_uncovered(history, record)
    times = [stop for stop in stops if stop is not None]
    unknown = len(times) < len(stops) or (
        not stops and isinstance(record, UnreadableFlag)
    )
    return UNKNOWN_TIME if unknown else min(times, default=record.time) - HOLD_LEAD


def find_holds(
    history: Sequence[_record.Record], enforce_from: datetime | None
) -> list[Hold]:
    """Each stretch over which a session's flag held it, oldest first."""
    holds: list[Hold] = []
    start: datetime | None = None
    for index, record in enumerate(history):
        held = is_held(history[: index + 1], enforce_from)
        if held:
            begun = _start_hold(history[:index], record)
            start = min(begun, start or begun)
        elif not held and start is not None:
            holds.append(Hold(start, record.time))
            start = None
    return [*holds, *([Hold(start, None)] if start is not None else [])]


def _list_named_transcripts(session: str, sessions_dir: Path | None) -> list[str]:
    """A session's transcripts' IDs, as its records on this machine name them, or
    none if it isn't here."""
    try:
        transcripts = claude_code.list_known_transcripts(session, sessions_dir)
    except ValueError:
        transcripts = []
    return transcripts


def list_transcript_ids(
    session: str,
    raw_records: Sequence[dict[str, object]],
    sessions_dir: Path | None = None,
) -> list[str]:
    """A session's transcripts' IDs, as its records on this machine, its flag's
    stops and the records drive read from it name them, sorted. A record of the
    session's that can't be read is left out."""
    return sorted(
        {
            *_list_named_transcripts(session, sessions_dir),
            *(
                refused.transcript
                for flag in read_history(raw_records, session)
                for refused in flag.evidence
                if refused.transcript != _UNKNOWN
            ),
            *(
                str(source['transcript'])
                for source in map(_read_source, raw_records)
                if source.get('session') == session and 'transcript' in source
            ),
        }
    )


def leave_out_nameless(
    raw_records: Iterable[dict[str, object]],
) -> list[dict[str, object]]:
    """The records but those of a flag that doesn't name its session, on which
    every function here that reads flags raises."""
    return [
        raw for raw in raw_records if not _is_flag(raw) or _get_text(raw, 'session', '')
    ]


def list_sessions(raw_records: Iterable[dict[str, object]]) -> set[str]:
    """The sessions that the records name: a flag's, or the one that ``drive``
    read a record from."""
    return {
        session
        for raw in raw_records
        if (
            session := _get_text(
                raw if _is_flag(raw) else _read_source(raw), 'session', ''
            )
        )
    }


def _is_in(raw: dict[str, object], holds: Sequence[Hold]) -> bool:
    """Whether a record was written during any of ``holds``."""
    time = _parse_time(str(raw.get('time', '')))
    return time is not None and any(
        hold.start <= time and (hold.end is None or time < hold.end) for hold in holds
    )


def leave_out_held(
    raw_records: Sequence[dict[str, object]],
    enforce_from: datetime | None,
    sessions_dir: Path | None = None,
) -> list[dict[str, object]]:
    """The records that may be shown: all but those read from a session's
    transcripts, as :func:`list_transcript_ids` names them, written during one
    of its holds."""
    held: dict[str, list[Hold]] = collections.defaultdict(list)
    for flag in list_flags(raw_records):
        holds = find_holds(read_history(raw_records, str(flag.session)), enforce_from)
        for transcript in list_transcript_ids(
            str(flag.session), raw_records, sessions_dir
        ):
            held[transcript].extend(holds)
    return [
        raw
        for raw in raw_records
        if not _is_in(raw, held.get(str(_read_source(raw).get('transcript')), ()))
    ]


def describe(flag: _record.Record, *, legacy: bool = False) -> dict[str, object]:
    """What an ``on_contamination`` command is given: the subject, the session,
    the reason, the state, and how many stops there are and when the first and
    latest were, with none of the session's text. For an ``on_flag`` command,
    ``legacy``, it's as before reasons: no reason, and ``flagged`` for the
    ``contaminated`` state."""
    times = sort_stop_times(flag.evidence)
    state: str | None = flag.state
    named: dict[str, object] = {'reason': flag.reason}
    if legacy:
        state = _record.name_legacy_state(state)
        named = {}
    return {
        'subject': flag.subject,
        'session': flag.session,
        **named,
        'state': state,
        'count': len(flag.evidence),
        'first': times[0] if times else None,
        'last': times[-1] if times else None,
    }


def _adds_stop(flag: _record.Record, history: Sequence[_record.Record]) -> bool:
    """Whether a new ``contaminated`` record lists a stop the session's records
    before it don't. One that's carried over is the same, even if nothing in it
    tells which reply it was."""
    known = [refused for record in history for refused in record.evidence]
    unlisted = [refused for refused in flag.evidence if refused not in known]
    return bool(_leave_out_known(unlisted, known))


_REPORT_SECONDS = 60
"""How long an ``on_flag`` or ``on_contamination`` command can run."""


async def _run_report(
    option: str, command: Sequence[str], subject: str, payload: bytes
) -> None:
    """Run ``command``, given as ``option``, with ``payload`` on stdin, logging a
    failure rather than raising it."""
    try:
        async with asyncio.timeout(_REPORT_SECONDS):
            status, _, stderr = await _process.communicate(command, payload)
        if status != 0:
            _LOGGER.error(
                '%s: the %s command exited %d: %s',
                subject,
                option,
                status,
                stderr.decode('utf-8', errors='replace').strip()[-300:],
            )
    except (OSError, TimeoutError) as error:
        _LOGGER.error('%s: the %s command failed: %s', subject, option, error)


@dataclasses.dataclass(frozen=True)
class Hooks:
    """The commands :func:`report` runs on a new stop."""

    on_contamination: tuple[str, ...] | None = None
    """Given :func:`describe`'s JSON on stdin."""

    on_flag: tuple[str, ...] | None = None
    """Given it as before reasons."""


async def report(
    flag: _record.Record,
    history: Sequence[_record.Record],
    enforce_from: datetime | None,
    hooks: Hooks,
) -> None:
    """Run each of ``hooks`` with :func:`describe`'s JSON on stdin, as before
    reasons for ``on_flag``, and ``held``, whether the mark holds its session, if
    ``flag`` adds a stop, logging a failure rather than raising it."""
    # FIXME: drive commits the flag before calling this, so a cancellation in
    # between loses the notice for good, since a restart finds the stop already
    # recorded. Run it inside the coroutine drive's `_finish` shields.
    if _adds_stop(flag, history):
        held = is_held([*history, flag], enforce_from)
        for option, command, legacy in (
            ('--on-contamination', hooks.on_contamination, False),
            ('--on-flag', hooks.on_flag, True),
        ):
            if command is not None:
                payload = {**describe(flag, legacy=legacy), 'held': held}
                await _run_report(
                    option, command, flag.subject, json.dumps(payload).encode()
                )
