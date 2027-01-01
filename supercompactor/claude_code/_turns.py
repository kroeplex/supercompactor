"""A condensed, readable view of a session's transcripts, for a summarizer.

A transcript is JSON lines, one per message or event. This keeps the main
thread's prompts, replies and tool calls, shortens tool inputs and results, and
drops thinking, subagents' own messages and text the harness injects; a
subagent's result still shows as its tool call's result. A prompt that arrives
while a turn is running is written as an attachment, a queued command, and
shows as a prompt; other attachments are dropped. It also tells whether what
follows a message is routine, for a summarizer's wait to sleep through, and
how large a session's context has grown. The format isn't a documented
contract, so what this reads is kept to a few fields.

Rewinding a session starts a new transcript, a copy of the old one up to the
point rewound to, and keeps the old one as a prior transcript. The messages of
a transcript after the last one a later transcript copies were undone, so
every read here skips them.
"""

import json
import os
import re
from .. import _blanking
from collections.abc import Iterator
from collections.abc import Sequence
from dataclasses import dataclass
from dataclasses import field
from datetime import UTC
from datetime import datetime
from pathlib import Path
from typing import BinaryIO

TEXT_CHARS = 4000
"""Prompts, replies and subagents' results are cut to this many characters."""

TOOL_CHARS = 300
"""Tool inputs and other tool results are cut to this many characters."""

_SUBAGENT_TOOLS = frozenset({'Agent', 'Task'})
"""Tools whose result is a subagent's report, read like a reply."""

_HARNESS_TEXT = re.compile(r'<system-reminder>.*?</system-reminder>', re.DOTALL)
"""Text the harness adds to a prompt, which isn't anyone's words."""


@dataclass(frozen=True)
class Stamp:
    """A message that a read printed, by the timestamp its first line starts with."""

    time: str
    """The timestamp as the transcript holds it and the line prints it."""

    transcript: str
    """The ID of the transcript holding the message."""

    uuid: str
    """The message's ID."""


@dataclass(frozen=True)
class Turns:
    lines: list[str]
    cursor: str | None
    """The last message read, to pass as ``after`` next time; None if none was."""

    more: bool = False
    """The read stopped at ``max_chars``, with more to come."""

    stamps: list[Stamp] = field(default_factory=list)
    """The printed messages with a timestamp, in the order of ``lines``."""


@dataclass
class _Reader:
    """What a read has seen so far, across a session's transcripts."""

    tool_names: dict[str, str] = field(default_factory=dict)
    """Tool call IDs to tool names, to recognize a subagent's result."""


def shorten(text: str, limit: int) -> str:
    """``text``, its keys and tokens blanked, cut to ``limit`` characters."""
    text = _blanking.blank(text).strip()
    return text if len(text) <= limit else f'{text[:limit]}… [{len(text) - limit} more]'


def flatten(content: object) -> str:
    """The text in a message's or tool result's content."""
    if isinstance(content, str):
        text = content
    elif isinstance(content, list):
        text = '\n'.join(
            flatten(block.get('text') if block.get('type') == 'text' else '')
            for block in content
            if isinstance(block, dict)
        )
    else:
        text = ''
    return _HARNESS_TEXT.sub('', text)


def name_speaker(entry: dict[str, object]) -> str | None:
    """Who or what a prompt is from, or None for meta text from nowhere.

    A prompt names its origin's kind, such as ``human``, ``peer`` or
    ``task-notification``, or failing that its turn's, such as ``scheduled``.
    A queued command, which has no turn of its own, names instead its mode,
    unless that's ``prompt``, which names no kind.
    """
    origin = entry.get('origin')
    origin = origin if isinstance(origin, dict) else {}
    mode = entry.get('commandMode')
    kind = (
        origin.get('kind')
        or entry.get('turnOrigin')
        or (mode if mode != 'prompt' else None)
    )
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
    speaker = name_speaker(entry)
    blocks = content if isinstance(content, list) else [content]
    for block in blocks if speaker is not None else []:
        if isinstance(block, dict) and block.get('type') == 'tool_result':
            tool = reader.tool_names.get(str(block.get('tool_use_id')))
            limit = TEXT_CHARS if tool in _SUBAGENT_TOOLS else TOOL_CHARS
            result = flatten(block.get('content'))
            yield f'  ← {shorten(result, limit)}'
        else:
            text = flatten([block] if isinstance(block, dict) else block)
            if text.strip():
                yield f'{speaker}: {shorten(text, TEXT_CHARS)}'


def _describe_reply(content: object) -> Iterator[str]:
    for block in content if isinstance(content, list) else []:
        if isinstance(block, dict) and block.get('type') == 'text':
            text = str(block.get('text', ''))
            yield f'assistant: {shorten(text, TEXT_CHARS)}'
        elif isinstance(block, dict) and block.get('type') == 'tool_use':
            arguments = json.dumps(block.get('input'), ensure_ascii=False)
            yield f'  → {block.get('name')} {shorten(arguments, TOOL_CHARS)}'


def _note_tools(reader: _Reader, entry: dict[str, object]) -> None:
    """Note the tools that a main-thread reply calls, for their results, which
    can come in a later read than the calls."""
    message = entry.get('message')
    content = message.get('content') if isinstance(message, dict) else None
    if entry.get('type') == 'assistant' and not entry.get('isSidechain'):
        for block in content if isinstance(content, list) else []:
            if isinstance(block, dict) and block.get('type') == 'tool_use':
                reader.tool_names[str(block.get('id'))] = str(block.get('name'))


def _describe(reader: _Reader, entry: dict[str, object]) -> list[str]:
    """A message's lines, the first starting with its timestamp if it has one."""
    message = entry.get('message')
    content = message.get('content') if isinstance(message, dict) else None
    attachment = entry.get('attachment')
    attachment = attachment if isinstance(attachment, dict) else {}
    lines: list[str] = []
    if not entry.get('isSidechain'):
        if entry.get('type') == 'user':
            lines = list(_describe_prompt(reader, entry, content))
        elif entry.get('type') == 'assistant':
            lines = list(_describe_reply(content))
        elif attachment.get('type') == 'queued_command':
            prompt = attachment.get('prompt')
            lines = list(_describe_prompt(reader, attachment, prompt))
    timestamp = entry.get('timestamp')
    if lines and isinstance(timestamp, str):
        lines[0] = f'[{timestamp}] {lines[0]}'
    return lines


_HALF_CHARACTER = re.compile('[\ud800-\udfff]')
"""Half of a character that takes two escapes, such as an emoji: what's left when
a text is cut between them. It can be read from JSON, but not written as UTF-8."""


def _replace_halves(entry: object) -> object:
    """``entry`` with each half character in it as U+FFFD."""
    text = json.dumps(entry, ensure_ascii=False)
    return json.loads(_HALF_CHARACTER.sub('\ufffd', text))


def parse_line(raw: str) -> dict[str, object]:
    """The JSON object in a transcript line or a session record, with U+FFFD for
    each half character, or nothing for one still being written."""
    try:
        entry = json.loads(raw)
    except json.JSONDecodeError:
        entry = {}
    if '\\ud' in raw or '\\uD' in raw:
        entry = _replace_halves(entry)
    return entry if isinstance(entry, dict) else {}


def _list_line_uuids(lines: Sequence[str]) -> list[str | None]:
    """Each transcript line's message ID, or None for a line without one."""
    uuids = (parse_line(line).get('uuid') for line in lines)
    return [uuid if isinstance(uuid, str) else None for uuid in uuids]


def find_live_ends(uuids: Sequence[Sequence[str | None]]) -> list[str | None]:
    """For each transcript's message IDs, oldest transcript first, the last
    message that a later transcript copies, after which a rewind undid the
    rest; None if no later transcript copies any, so none were undone."""
    later: set[str] = set()
    ends: list[str | None] = []
    for transcript in reversed(uuids):
        copied = (uuid for uuid in reversed(transcript) if uuid in later)
        ends.append(next(copied, None))
        later.update(uuid for uuid in transcript if uuid is not None)
    return ends[::-1]


def _cut_undone(
    lines: list[str], uuids: list[str | None], end: str | None
) -> list[str]:
    """A transcript's lines up to and including message ``end``'s, or all of
    them if it's None."""
    return lines[: uuids.index(end) + 1] if end is not None else lines


def _split_live(texts: Sequence[str]) -> list[list[str]]:
    """Each transcript text's lines that no rewind undid. A single transcript
    has nothing to be undone by, and isn't parsed."""
    lines = [text.split('\n') for text in texts]
    uuids = [_list_line_uuids(each) for each in lines] if len(lines) > 1 else []
    ends = find_live_ends(uuids) if uuids else [None] * len(lines)
    return [
        _cut_undone(each, uuids[i] if uuids else [], end)
        for i, (each, end) in enumerate(zip(lines, ends, strict=True))
    ]


def _read_texts(transcripts: Sequence[Path]) -> list[str]:
    return [
        transcript.read_text(encoding='utf-8', errors='replace')
        for transcript in transcripts
    ]


def read_live_entries(
    transcripts: Sequence[Path],
) -> Iterator[tuple[str, dict[str, object]]]:
    """Each transcript's ID with each of its entries that no rewind undid, in
    order."""
    for transcript, lines in zip(
        transcripts, _split_live(_read_texts(transcripts)), strict=True
    ):
        for line in lines:
            yield transcript.stem, parse_line(line)


def _read_after(
    transcripts: Sequence[Path],
    after: str | None,
) -> Iterator[tuple[str, dict[str, object], bool]]:
    """Each transcript's ID with each of its entries, in order, and whether the
    entry is to be read: a message's first copy, after message ``after``'s
    first copy, or from the start without ``after``. A transcript can replay a
    span with the same IDs, so each message is read once.

    Raises:
        LookupError: ``after`` isn't in any of the transcripts.
    """
    seen: set[str] = set()
    started = after is None
    for transcript, entry in read_live_entries(transcripts):
        uuid = entry.get('uuid')
        first_copy = isinstance(uuid, str) and uuid not in seen
        yield transcript, entry, first_copy and started
        started = started or (first_copy and uuid == after)
        if isinstance(uuid, str):
            seen.add(uuid)
    if not started:
        raise LookupError(f'{after} is in none of the session\'s transcripts')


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


REFUSAL_SUBTYPES = ('model_refusal_fallback', 'model_refusal_no_fallback')
"""The ``system`` entries Claude Code writes for a stopped reply, re-run on
another model or not."""


def is_refusal(entry: dict[str, object]) -> bool:
    """Whether an entry records a reply the model's safeguards stopped: a reply
    whose stop reason is ``refusal``, an API error or not, or a ``system`` entry whose subtype
    starts with ``model_refusal``, as when the reply was re-run on another
    model, which leaves the stopped text in the context. A subagent's entry
    counts as the session's."""
    message = entry.get('message')
    subtype = entry.get('subtype')
    return (
        entry.get('type') == 'assistant'
        and isinstance(message, dict)
        and message.get('stop_reason') == 'refusal'
    ) or (
        entry.get('type') == 'system'
        and isinstance(subtype, str)
        and subtype.startswith('model_refusal')
    )


def ends_turn(entry: dict[str, object]) -> bool:
    message = entry.get('message')
    return (
        entry.get('type') == 'assistant'
        and not entry.get('isSidechain')
        and isinstance(message, dict)
        and message.get('stop_reason') == 'end_turn'
    )


def _measure(lines: list[str]) -> int:
    """How many characters lines take printed, newlines included."""
    return sum(len(line) + 1 for line in lines)


@dataclass
class _Window:
    """The messages a read keeps, up to ``max_chars`` of output."""

    max_chars: int | None
    lines: list[str] = field(default_factory=list)
    stamps: list[Stamp] = field(default_factory=list)
    cursor: str | None = None
    full: bool = False
    _chars: int = 0
    _transcript: str | None = None
    _turn_end: tuple[int, int, str] | None = None
    """Where the lines and stamps stood after the last turn end, and its message."""

    def add(
        self,
        transcript: str,
        entry: dict[str, object],
        lines: list[str],
    ) -> bool:
        """Keep a message's lines; or, if they don't fit, end the window.

        A full window is cut back to its last turn end, if it has one, so a
        window holds whole turns where it can. The first message that prints
        anything always fits.

        Returns:
            Whether the message was kept.
        """
        uuid = str(entry.get('uuid'))
        timestamp = entry.get('timestamp')
        new = [*self._make_header(transcript, lines), *lines]
        size = _measure(new)
        fits = (
            self.max_chars is None
            or not self.lines
            or self._chars + size <= self.max_chars
        )
        if fits:
            self.lines.extend(new)
            if lines and isinstance(timestamp, str):
                self.stamps.append(Stamp(timestamp, transcript, uuid))
            self._chars += size
            self.cursor = uuid
            self._transcript = transcript if lines else self._transcript
            if ends_turn(entry):
                self._turn_end = (len(self.lines), len(self.stamps), uuid)
        else:
            self.full = True
            if self._turn_end is not None:
                cut, stamps, self.cursor = self._turn_end
                del self.lines[cut:]
                del self.stamps[stamps:]
        return fits

    def _make_header(self, transcript: str, lines: list[str]) -> list[str]:
        """The line naming a transcript, before the first lines from it."""
        return (
            [f'--- transcript {transcript} ---']
            if lines and transcript != self._transcript
            else []
        )

    def to_turns(self, after: str | None) -> Turns:
        return Turns(
            lines=self.lines,
            cursor=self.cursor or after,
            more=self.full,
            stamps=self.stamps,
        )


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
    scope = transcripts if after is not None or since is not None else transcripts[-1:]
    for transcript, entry, unread in _read_after(scope, after):
        _note_tools(reader, entry)
        # Only what's kept is described, as blanking and shortening a whole
        # history costs far more than parsing it.
        if unread and _is_in_range(entry, since, until):
            if not window.add(transcript, entry, _describe(reader, entry)):
                break
    return window.to_turns(after)


def _find_recent_start(
    messages: Sequence[tuple[str, dict[str, object], list[str]]],
    max_chars: int,
) -> int:
    """Where the recent past starts among one transcript's messages: the
    earliest start, or message after a turn end, from which the rest fits in
    ``max_chars`` printed; or failing that, the latest that leaves something to
    print."""
    sizes = [_measure(lines) for _, _, lines in messages]
    header = _measure([f'--- transcript {messages[0][0]} ---']) if messages else 0
    starts = [0] + [
        i + 1 for i, (_, entry, _) in enumerate(messages) if ends_turn(entry)
    ]
    printing = [start for start in starts if any(sizes[start:])]
    fitting = [start for start in printing if header + sum(sizes[start:]) <= max_chars]
    return min(fitting, default=max(printing, default=0))


def read_recent(transcripts: Sequence[Path], max_chars: int) -> Turns:
    """The recent past of a session's current transcript, for a read without a
    cursor: up to its last ``max_chars`` characters, starting at a turn end.

    It starts at the transcript's start or just after a turn end, the earliest
    from which the rest fits in ``max_chars`` printed. When none fits, it starts after
    the latest turn end that leaves something to print, and so can pass
    ``max_chars``. A replayed message is read once, as in :func:`read_turns`.
    """
    reader = _Reader()
    messages: list[tuple[str, dict[str, object], list[str]]] = []
    for transcript, entry, unread in _read_after(transcripts[-1:], None):
        _note_tools(reader, entry)
        if unread:
            messages.append((transcript, entry, _describe(reader, entry)))
    window = _Window(None)
    for transcript, entry, lines in messages[_find_recent_start(messages, max_chars) :]:
        window.add(transcript, entry, lines)
    return window.to_turns(None)


def has_words(content: object) -> bool:
    """Whether a prompt holds text that :func:`read_turns` shows, besides tool
    results and what the harness adds."""
    blocks = content if isinstance(content, list) else [content]
    return any(
        flatten([block] if isinstance(block, dict) else block).strip()
        for block in blocks
        if not (isinstance(block, dict) and block.get('type') == 'tool_result')
    )


def _is_attended(prompt: dict[str, object], content: object) -> bool:
    """Whether a prompt is from a human (``user``) or another session
    (``peer …``), by :func:`name_speaker`'s labels."""
    speaker = name_speaker(prompt) or ''
    return speaker.split(' ')[0] in ('user', 'peer') and has_words(content)


def _list_reply_texts(content: object) -> list[str]:
    """A reply's text blocks, stripped, leaving out empty ones."""
    blocks = content if isinstance(content, list) else []
    texts = (
        str(block.get('text', '')).strip()
        for block in blocks
        if isinstance(block, dict) and block.get('type') == 'text'
    )
    return [text for text in texts if text]


def _is_routine(entry: dict[str, object], skip: re.Pattern[str]) -> bool:
    """Whether a main-thread message is routine: not a prompt from a human or
    a peer, and with no reply text that ``skip`` doesn't match in full."""
    message = entry.get('message')
    content = message.get('content') if isinstance(message, dict) else None
    attachment = entry.get('attachment')
    attachment = attachment if isinstance(attachment, dict) else {}
    if entry.get('type') == 'user':
        routine = not _is_attended(entry, content)
    elif entry.get('type') == 'assistant':
        routine = all(skip.fullmatch(text) for text in _list_reply_texts(content))
    elif attachment.get('type') == 'queued_command':
        routine = not _is_attended(attachment, attachment.get('prompt'))
    else:
        routine = True
    return routine


def find_routine_end(
    transcripts: Sequence[Path],
    after: str,
    skip: re.Pattern[str],
) -> str | None:
    """The last turn end after message ``after``, if everything since that
    message is routine; else None.

    The messages are those :func:`read_turns` reads after ``after``, up to the
    end of the transcripts. They're routine when they hold a main-thread turn
    end, no prompt from a human or a peer, queued ones included, and no
    main-thread reply text that, stripped, ``skip`` doesn't match in full. Tool
    calls, tool results and empty text don't count.

    Raises:
        LookupError: ``after`` isn't in any of the transcripts.
    """
    routine = True
    turn_end: str | None = None
    for _, entry, unread in _read_after(transcripts, after):
        if unread and not entry.get('isSidechain'):
            routine = routine and _is_routine(entry, skip)
            turn_end = str(entry.get('uuid')) if ends_turn(entry) else turn_end
    return turn_end if routine else None


@dataclass(frozen=True)
class Times:
    """When a session's turns ended, around a message, such as a read cursor."""

    last_turn_end: datetime | None
    """When the latest main-thread turn ended, in any of the transcripts."""

    found: bool
    """Whether the message was found."""

    message: datetime | None
    """When the message was written, if it was found."""

    oldest_unread: datetime | None
    """The earliest time of the main-thread turn ends that :func:`read_turns`
    reads after the message; None if there are none, or the message wasn't
    found."""


@dataclass
class _TurnEnds:
    """The turn ends a read has seen so far, and whether it has passed message
    ``after``."""

    after: str | None
    found: bool = False
    message: datetime | None = None
    ends: list[datetime] = field(default_factory=list)
    unread: list[datetime] = field(default_factory=list)
    """The ends after the message's first copy."""

    seen: set[str] = field(default_factory=set)
    """The turn ends' message IDs, to count a replayed one once."""

    def add(self, entry: dict[str, object]) -> None:
        uuid = entry.get('uuid')
        ended = _parse_timestamp(entry.get('timestamp'))
        if (
            isinstance(uuid, str)
            and uuid not in self.seen
            and ended is not None
            and ends_turn(entry)
        ):
            self.seen.add(uuid)
            self.ends.append(ended)
            if self.found:
                self.unread.append(ended)
        if not self.found and isinstance(uuid, str) and uuid == self.after:
            self.found = True
            self.message = ended


def read_times(transcripts: Sequence[Path], after: str | None = None) -> Times:
    """When a session's turns ended, and which of them come after message
    ``after``.

    The turn ends after a message are those :func:`read_turns` would read
    after it: in the transcripts' order, from the message's first copy on, a
    replayed one counted once. Transcripts aren't always in time order, so the
    latest turn end is the latest of all of them. Each transcript is read once,
    parsing only the lines that could be a turn end or the message.
    """
    turn_ends = _TurnEnds(after)
    for lines in _split_live(_read_texts(transcripts)):
        for line in lines:
            is_after = after is not None and not turn_ends.found and after in line
            if 'end_turn' in line or is_after:
                turn_ends.add(parse_line(line))
    return Times(
        last_turn_end=max(turn_ends.ends, default=None),
        found=turn_ends.found,
        message=turn_ends.message,
        oldest_unread=min(turn_ends.unread, default=None),
    )


_BLOCK_SIZE = 1 << 16
"""How much of a transcript a backward read takes at a time."""

_CONTEXT_FIELDS = (
    'input_tokens',
    'cache_creation_input_tokens',
    'cache_read_input_tokens',
)
"""The counts in a model request's usage that add up to its context: input
tokens uncached, written to the cache, and read from it."""

_SYNTHETIC_MODEL = '<synthetic>'
"""The model named on a reply Claude Code writes itself, without a model
request, such as an API error."""


def read_lines_backward(file: BinaryIO) -> Iterator[bytes]:
    """A file's lines, last first, read a block at a time from its end."""
    position = file.seek(0, os.SEEK_END)
    rest = b''
    while position > 0:
        start = max(0, position - _BLOCK_SIZE)
        file.seek(start)
        lines = (file.read(position - start) + rest).split(b'\n')
        position = start
        rest = lines.pop(0) if position > 0 else b''
        yield from reversed(lines)


def _measure_context(entry: dict[str, object]) -> int | None:
    """The context a main-thread model request was sent with, in tokens; None
    if the entry isn't one."""
    message = entry.get('message')
    message = message if isinstance(message, dict) else {}
    usage = message.get('usage')
    usage = usage if isinstance(usage, dict) else {}
    counts = [usage.get(name) for name in _CONTEXT_FIELDS]
    numbers = [count for count in counts if isinstance(count, int)]
    is_request = (
        entry.get('type') == 'assistant'
        and not entry.get('isSidechain')
        and message.get('model') != _SYNTHETIC_MODEL
        and len(numbers) == len(_CONTEXT_FIELDS)
    )
    return sum(numbers) if is_request else None


def read_context(transcripts: Sequence[Path]) -> int | None:
    """How large a session's context was at its latest main-thread model
    request, in tokens: the request's input tokens, uncached, written to the
    cache and read from it. None if there's no such request.

    Only the current transcript, the last of ``transcripts``, is read, since
    it's the one the session's next request continues. It's read from its end,
    parsing only the lines that could hold a request's usage, until one does.
    A reply Claude Code writes itself, such as an API error, isn't a request.
    """
    context: int | None = None
    if transcripts:
        with open(transcripts[-1], 'rb') as file:
            lines = (
                line.decode('utf-8', errors='replace')
                for line in read_lines_backward(file)
                if b'"usage"' in line
            )
            sizes = (_measure_context(parse_line(line)) for line in lines)
            context = next((size for size in sizes if size is not None), None)
    return context
