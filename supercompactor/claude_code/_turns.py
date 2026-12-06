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


@dataclass
class _Reader:
    """What a read has seen so far, across a session's transcripts."""

    tool_names: dict[str, str] = field(default_factory=dict)
    """Tool call IDs to tool names, to recognize a subagent's result."""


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


def read_turns(transcripts: Sequence[Path], after: str | None = None) -> Turns:
    """What a session's transcripts hold after the message ``after``.

    Args:
        transcripts: The session's transcripts, oldest first.
        after: The last message read. If None, only the last transcript is read,
            from its start.

    Raises:
        LookupError: ``after`` isn't in any of the transcripts.
    """
    reader = _Reader()
    lines: list[str] = []
    cursor = None
    found = after is None
    for transcript in transcripts if after is not None else transcripts[-1:]:
        header = f'--- transcript {transcript.stem} ---'
        for entry in _read_entries(transcript):
            uuid = entry.get('uuid')
            described = _describe(reader, entry)
            if found and isinstance(uuid, str):
                if described and header:
                    lines.append(header)
                    header = ''
                lines.extend(described)
                cursor = uuid
            elif uuid == after:
                found = True
    if not found:
        raise LookupError(f'{after} is in none of the session\'s transcripts')
    return Turns(lines=lines, cursor=cursor or after)
