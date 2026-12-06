"""A condensed, readable view of a transcript, for a summarizer to read.

A transcript is JSON lines, one per message or event. This keeps the main
thread's prompts, replies and tool calls, shortens tool inputs and results, and
drops thinking and subagents' own messages; a subagent's result still shows as
its tool call's result. The format isn't a documented contract, so what this
reads is kept to a few fields.
"""

import json
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

TEXT_CHARS = 4000
"""Prompts and replies are cut to this many characters."""

TOOL_CHARS = 300
"""Tool inputs and results are cut to this many characters."""


@dataclass(frozen=True)
class Turns:
    lines: list[str]
    cursor: str | None
    """The last message read, to pass as ``after`` next time; None if none was."""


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
    return text


def _describe_prompt(entry: dict[str, object], content: object) -> Iterator[str]:
    origin = entry.get('origin')
    kind = origin.get('kind') if isinstance(origin, dict) else None
    speaker = kind if isinstance(kind, str) and kind != 'human' else 'user'
    blocks = content if isinstance(content, list) else [content]
    for block in blocks:
        if isinstance(block, dict) and block.get('type') == 'tool_result':
            result = _flatten(block.get('content'))
            yield f'  ← {_shorten(result, TOOL_CHARS)}'
        else:
            text = _flatten([block] if isinstance(block, dict) else block)
            if text.strip():
                yield f'{speaker}: {_shorten(text, TEXT_CHARS)}'


def _describe_reply(content: object) -> Iterator[str]:
    for block in content if isinstance(content, list) else []:
        if isinstance(block, dict) and block.get('type') == 'text':
            text = str(block.get('text', ''))
            yield f'assistant: {_shorten(text, TEXT_CHARS)}'
        elif isinstance(block, dict) and block.get('type') == 'tool_use':
            name = block.get('name')
            arguments = json.dumps(block.get('input'), ensure_ascii=False)
            yield f'  → {name} {_shorten(arguments, TOOL_CHARS)}'


def _describe(entry: dict[str, object]) -> list[str]:
    message = entry.get('message')
    content = message.get('content') if isinstance(message, dict) else None
    lines: list[str] = []
    if not entry.get('isSidechain'):
        if entry.get('type') == 'user':
            lines = list(_describe_prompt(entry, content))
        elif entry.get('type') == 'assistant':
            lines = list(_describe_reply(content))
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


def read_turns(transcript: Path, after: str | None = None) -> Turns:
    """What's in a transcript after the message ``after``, or all of it.

    Raises:
        LookupError: ``after`` isn't in the transcript.
    """
    lines: list[str] = []
    cursor = None
    found = after is None
    with open(transcript, encoding='utf-8') as file:
        for raw in file:
            entry = _parse_line(raw)
            uuid = entry.get('uuid')
            if found and isinstance(uuid, str):
                lines.extend(_describe(entry))
                cursor = uuid
            elif uuid == after:
                found = True
    if not found:
        raise LookupError(f'{after} is not in {transcript}')
    return Turns(lines=lines, cursor=cursor or after)
