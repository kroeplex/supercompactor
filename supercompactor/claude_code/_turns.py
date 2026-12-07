"""A condensed, readable view of a session's transcripts, for a summarizer.

A transcript is JSON lines, one per message or event. This keeps the main
thread's prompts, replies and tool calls, shortens tool inputs and results, and
drops thinking, subagents' own messages and text the harness injects; a
subagent's result still shows as its tool call's result. The format isn't a
documented contract, so what this reads is kept to a few fields.
"""

import json
import re
from collections.abc import Iterator
from collections.abc import Sequence
from dataclasses import dataclass
from dataclasses import field
from datetime import UTC
from datetime import datetime
from pathlib import Path

TEXT_CHARS = 4000
"""Prompts, replies and subagents' results are cut to this many characters."""

TOOL_CHARS = 300
"""Tool inputs and other tool results are cut to this many characters."""

_SUBAGENT_TOOLS = frozenset({'Agent', 'Task'})
"""Tools whose result is a subagent's report, read like a reply."""

_HARNESS_TEXT = re.compile(r'<system-reminder>.*?</system-reminder>', re.DOTALL)
"""Text the harness adds to a prompt, which isn't anyone's words."""


@dataclass(frozen=True)
class Turns:
    lines: list[str]
    cursor: str | None
    """The last message read, to pass as ``after`` next time; None if none was."""

    more: bool = False
    """The read stopped at ``max_chars``, with more to come."""


@dataclass
class _Reader:
    """What a read has seen so far, across a session's transcripts."""

    tool_names: dict[str, str] = field(default_factory=dict)
    """Tool call IDs to tool names, to recognize a subagent's result."""

    seen: set[str] = field(default_factory=set)
    """Message IDs read so far, to read a replayed span once."""


def _shorten(text: str, limit: int) -> str:
    text = text.strip()
    return text if len(text) <= limit else f'{text[:limit]}… [{len(text) - limit} more]'


def _flatten(content: object) -> str:
    """The text in a message's or tool result's content."""
    if isinstance(content, str):
        text = content
    elif isinstance(content, list):
        text = '\n'.join(
            _flatten(block.get('text') if block.get('type') == 'text' else '')
            for block in content
            if isinstance(block, dict)
        )
    else:
        text = ''
    return _HARNESS_TEXT.sub('', text)


def _name_speaker(entry: dict[str, object]) -> str | None:
    """Who or what a prompt is from, or None for meta text from nowhere.

    A prompt names its origin's kind, such as ``human``, ``peer`` or
    ``task-notification``, or failing that its turn's, such as ``scheduled``.
    """
    origin = entry.get('origin')
    origin = origin if isinstance(origin, dict) else {}
    kind = origin.get('kind') or entry.get('turnOrigin')
    if entry.get('isCompactSummary'):
        speaker: str | None = 'compacted'
    elif kind == 'peer':
        sender = origin.get('name') or origin.get('from') or ''
        speaker = f'peer {sender}'.strip()
    elif isinstance(kind, str) and kind != 'human':
        speaker = kind
    elif entry.get('isMeta'):
        speaker = None
    else:
        speaker = 'user'
    return speaker


def _describe_prompt(
    reader: _Reader,
    entry: dict[str, object],
    content: object,
) -> Iterator[str]:
    speaker = _name_speaker(entry)
    blocks = content if isinstance(content, list) else [content]
    for block in blocks if speaker is not None else []:
        if isinstance(block, dict) and block.get('type') == 'tool_result':
            tool = reader.tool_names.get(str(block.get('tool_use_id')))
            limit = TEXT_CHARS if tool in _SUBAGENT_TOOLS else TOOL_CHARS
            result = _flatten(block.get('content'))
            yield f'  ← {_shorten(result, limit)}'
        else:
            text = _flatten([block] if isinstance(block, dict) else block)
            if text.strip():
                yield f'{speaker}: {_shorten(text, TEXT_CHARS)}'


def _describe_reply(reader: _Reader, content: object) -> Iterator[str]:
    for block in content if isinstance(content, list) else []:
        if isinstance(block, dict) and block.get('type') == 'text':
            text = str(block.get('text', ''))
            yield f'assistant: {_shorten(text, TEXT_CHARS)}'
        elif isinstance(block, dict) and block.get('type') == 'tool_use':
            name = str(block.get('name'))
            reader.tool_names[str(block.get('id'))] = name
            arguments = json.dumps(block.get('input'), ensure_ascii=False)
            yield f'  → {name} {_shorten(arguments, TOOL_CHARS)}'


def _describe(reader: _Reader, entry: dict[str, object]) -> list[str]:
    message = entry.get('message')
    content = message.get('content') if isinstance(message, dict) else None
    lines: list[str] = []
    if not entry.get('isSidechain'):
        if entry.get('type') == 'user':
            lines = list(_describe_prompt(reader, entry, content))
        elif entry.get('type') == 'assistant':
            lines = list(_describe_reply(reader, content))
    timestamp = entry.get('timestamp')
    if lines and isinstance(timestamp, str):
        lines[0] = f'[{timestamp}] {lines[0]}'
    return lines


def _parse_line(raw: str) -> dict[str, object]:
    """A transcript line, or nothing for one still being written."""
    try:
        entry = json.loads(raw)
    except json.JSONDecodeError:
        entry = {}
    return entry if isinstance(entry, dict) else {}


def _read_entries(transcript: Path) -> Iterator[dict[str, object]]:
    with open(transcript, encoding='utf-8', errors='replace') as file:
        for raw in file:
            yield _parse_line(raw)


def _read_all(transcripts: Sequence[Path]) -> Iterator[tuple[str, dict[str, object]]]:
    """Each transcript's ID with each of its entries, in order."""
    for transcript in transcripts:
        for entry in _read_entries(transcript):
            yield transcript.stem, entry


def _parse_timestamp(value: object) -> datetime | None:
    """A message's time; one with no offset is taken as UTC."""
    try:
        timestamp = datetime.fromisoformat(value) if isinstance(value, str) else None
    except ValueError:
        timestamp = None
    if timestamp is not None and timestamp.tzinfo is None:
        timestamp = timestamp.replace(tzinfo=UTC)
    return timestamp


def _is_in_range(
    entry: dict[str, object],
    since: datetime | None,
    until: datetime | None,
) -> bool:
    """Whether a message's time is in the range, or it has none."""
    timestamp = _parse_timestamp(entry.get('timestamp'))
    return timestamp is None or (
        (since is None or timestamp >= since) and (until is None or timestamp < until)
    )


def _ends_turn(entry: dict[str, object]) -> bool:
    message = entry.get('message')
    return (
        entry.get('type') == 'assistant'
        and not entry.get('isSidechain')
        and isinstance(message, dict)
        and message.get('stop_reason') == 'end_turn'
    )


@dataclass
class _Window:
    """The messages a read keeps, up to ``max_chars`` of output."""

    max_chars: int | None
    lines: list[str] = field(default_factory=list)
    cursor: str | None = None
    full: bool = False
    _chars: int = 0
    _transcript: str | None = None
    _turn_end: tuple[int, str] | None = None
    """Where the lines stood after the last turn end, and its message."""

    def add(
        self,
        transcript: str,
        uuid: str,
        lines: list[str],
        ends_turn: bool,
    ) -> bool:
        """Keep a message's lines; or, if they don't fit, end the window.

        A full window is cut back to its last turn end, if it has one, so a
        window holds whole turns where it can. The first message that prints
        anything always fits.

        Returns:
            Whether the message was kept.
        """
        header = (
            [f'--- transcript {transcript} ---']
            if lines and transcript != self._transcript
            else []
        )
        new = [*header, *lines]
        size = sum(len(line) + 1 for line in new)
        fits = (
            self.max_chars is None
            or not self.lines
            or self._chars + size <= self.max_chars
        )
        if fits:
            self.lines.extend(new)
            self._chars += size
            self.cursor = uuid
            self._transcript = transcript if lines else self._transcript
            self._turn_end = (len(self.lines), uuid) if ends_turn else self._turn_end
        else:
            self.full = True
            if self._turn_end is not None:
                cut, self.cursor = self._turn_end
                del self.lines[cut:]
        return fits


def read_turns(
    transcripts: Sequence[Path],
    after: str | None = None,
    *,
    since: datetime | None = None,
    until: datetime | None = None,
    max_chars: int | None = None,
) -> Turns:
    """What a session's transcripts hold after a message, within a time range.

    The range filters each message by its own time, since a session's
    transcripts aren't always in time order: one moved into a session can
    hold older messages than the one it replaced. A message whose ID the read
    has already seen is skipped, since a transcript can replay a span with the
    same IDs; a cursor is then always a message's first copy.

    Args:
        transcripts: The session's transcripts, oldest first.
        after: The last message read. If None and ``since`` is None too, only
            the last transcript is read, from its start.
        since: Keep only messages at or after this time. Without ``after``,
            every transcript is read.
        until: Keep only messages before this time.
        max_chars: Stop once the output would grow past this many characters,
            at the last turn end if there is one, and report ``more``.

    Raises:
        LookupError: ``after`` isn't in any of the transcripts.
    """
    reader = _Reader()
    window = _Window(max_chars)
    started = after is None
    scope = transcripts if after is not None or since is not None else transcripts[-1:]
    for transcript, entry in _read_all(scope):
        uuid = entry.get('uuid')
        lines = _describe(reader, entry)
        first_copy = isinstance(uuid, str) and uuid not in reader.seen
        if first_copy and started and _is_in_range(entry, since, until):
            if not window.add(transcript, str(uuid), lines, _ends_turn(entry)):
                break
        elif first_copy and not started and uuid == after:
            started = True
        if isinstance(uuid, str):
            reader.seen.add(uuid)
    if after is not None and not started:
        raise LookupError(f'{after} is in none of the session\'s transcripts')
    return Turns(lines=window.lines, cursor=window.cursor or after, more=window.full)


@dataclass(frozen=True)
class Times:
    """When things happened in a session's transcripts."""

    last_turn_end: datetime | None
    """When the latest main-thread turn ended, in any of the transcripts."""

    message: datetime | None
    """When the message asked about was written, if it was found."""


def _find_message(text: str, uuid: str) -> dict[str, object]:
    """The transcript entry with ID ``uuid`` in ``text``, or nothing."""
    entry: dict[str, object] = {}
    index = text.find(uuid) if uuid else -1
    while index != -1 and entry.get('uuid') != uuid:
        start = text.rfind('\n', 0, index) + 1
        end = text.find('\n', index)
        end = len(text) if end == -1 else end
        entry = _parse_line(text[start:end])
        index = text.find(uuid, end)
    return entry if entry.get('uuid') == uuid else {}


def read_times(transcripts: Sequence[Path], uuid: str | None = None) -> Times:
    """When a session's latest turn ended, and when message ``uuid`` was written.

    Transcripts aren't always in time order, so each is read, and the latest
    turn end of all of them counts.
    """
    last_turn_end: datetime | None = None
    message: datetime | None = None
    for transcript in transcripts:
        text = transcript.read_text(encoding='utf-8', errors='replace')
        lines = (line for line in reversed(text.split('\n')) if 'end_turn' in line)
        turn_end = next(
            (entry for entry in map(_parse_line, lines) if _ends_turn(entry)),
            {},
        )
        ended = _parse_timestamp(turn_end.get('timestamp'))
        if ended is not None and (last_turn_end is None or ended > last_turn_end):
            last_turn_end = ended
        if message is None and uuid:
            message = _parse_timestamp(_find_message(text, uuid).get('timestamp'))
    return Times(last_turn_end=last_turn_end, message=message)
