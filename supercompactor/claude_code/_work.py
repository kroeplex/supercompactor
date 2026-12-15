"""What a session's latest turn left open.

Claude Code keeps a task list: through ``TodoWrite``, or in the desktop app
through its ``update_plan`` tool, which ``wrap_up`` checks off. A turn that
ends with a step in progress means to carry on with that step. Whether
anything will wake the session to do so is in what it started and hasn't
heard back from:

- a background task, a ``Bash`` command run in the background or a subagent
  run asynchronously, until a task notification names the call that started
  it;
- a scheduled prompt, ``CronCreate``: a recurring one until ``CronDelete``
  removes it, a one-shot one until its prompt arrives or it's removed.
"""

import re
from ._turns import _ends_turn
from ._turns import _flatten
from ._turns import _parse_line
from ._turns import _read_lines_backward
from ._turns import _shorten
from collections.abc import Iterator
from collections.abc import Sequence
from dataclasses import dataclass
from dataclasses import field
from pathlib import Path

_TODO_WRITE = 'TodoWrite'
_UPDATE_PLAN = 'mcp__ccd_turn__update_plan'
_WRAP_UP = 'mcp__ccd_turn__wrap_up'
_CRON_CREATE = 'CronCreate'
_CRON_DELETE = 'CronDelete'

_IN_PROGRESS = 'in_progress'
_PENDING = 'pending'
_COMPLETED = 'completed'

_LAUNCHED = ('Command running in background', 'Async agent launched')
"""How a tool result that started a background task begins."""

_NOTIFICATION = '<task-notification>'
_NOTIFIED_CALL = re.compile(r'<tool-use-id>([^<\s]+)</tool-use-id>')
_SCHEDULED = re.compile(r'^Scheduled\b.*?\btask (\S+)')

_BACKGROUND_TOOLS = frozenset({'Bash', 'Agent', 'Task'})
"""The tools whose calls can start a background task."""

_KEYWORDS = (
    '"run_in_background"',
    '"Agent"',
    '"Task"',
    'Scheduled',
    _TODO_WRITE,
    _UPDATE_PLAN,
    _WRAP_UP,
    _CRON_CREATE,
    _CRON_DELETE,
    *_LAUNCHED,
    _NOTIFICATION,
    '"isMeta"',
)
"""What a line has to hold for the forward read to parse it."""

_DESCRIPTION_CHARS = 200


@dataclass(frozen=True)
class Work:
    """What a session's latest turn left open."""

    step: str | None
    """The task-list step in progress when the latest main-thread turn ended;
    None if none was, or a turn is under way."""

    waits_on: tuple[str, ...]
    """What the session started and hasn't heard back from, each as the tool
    and its command, description or schedule."""


@dataclass
class _Cron:
    description: str
    prompt: str
    recurring: bool
    cron_id: str | None = None


@dataclass
class _Reader:
    """What the forward read has seen so far."""

    steps: list[tuple[str, str]] = field(default_factory=list)
    """The task list: each step's text and status."""

    calls: dict[str, str] = field(default_factory=dict)
    """Background-capable tool calls' IDs to their descriptions."""

    tasks: dict[str, str] = field(default_factory=dict)
    """Running background tasks: their starting calls' IDs to descriptions."""

    crons: dict[str, _Cron] = field(default_factory=dict)
    """Scheduled prompts not yet done, by the ID of the call that made them."""


def _describe_call(name: str, tool_input: dict[str, object]) -> str:
    detail = (
        tool_input.get('command')
        if name == 'Bash'
        else tool_input.get('description') or tool_input.get('cron')
    )
    text = _shorten(str(detail or ''), _DESCRIPTION_CHARS)
    return f'{name}: {text}'


def _set_status(steps: list[tuple[str, str]], index: int, status: str) -> None:
    if 0 <= index < len(steps):
        steps[index] = (steps[index][0], status)


def _advance(steps: list[tuple[str, str]]) -> None:
    """Complete the step in progress and start the next pending one."""
    current = next(
        (i for i, (_, status) in enumerate(steps) if status == _IN_PROGRESS), -1
    )
    following = next(
        (
            i
            for i, (_, status) in enumerate(steps)
            if i > current and status == _PENDING
        ),
        -1,
    )
    _set_status(steps, current, _COMPLETED)
    _set_status(steps, following, _IN_PROGRESS)


def _list_steps(items: object, text_key: str) -> list[tuple[str, str]]:
    return [
        (str(item.get(text_key, '')), str(item.get('status', '')))
        for item in (items if isinstance(items, list) else [])
        if isinstance(item, dict)
    ]


def _update_plan(reader: _Reader, tool_input: dict[str, object]) -> None:
    """Apply an ``update_plan`` call: a whole list, or steps that moved."""
    if 'items' in tool_input:
        reader.steps = _list_steps(tool_input['items'], 'content')
    if tool_input.get('advance') is True:
        _advance(reader.steps)
    done = tool_input.get('done')
    for number in done if isinstance(done, list) else []:
        if isinstance(number, int):
            _set_status(reader.steps, number - 1, _COMPLETED)
    start = tool_input.get('start')
    if isinstance(start, int):
        _set_status(reader.steps, start - 1, _IN_PROGRESS)


def _call(reader: _Reader, block: dict[str, object]) -> None:
    """Note a main-thread tool call."""
    name = str(block.get('name', ''))
    call_id = str(block.get('id', ''))
    tool_input = block.get('input')
    tool_input = tool_input if isinstance(tool_input, dict) else {}
    if name == _TODO_WRITE:
        reader.steps = _list_steps(tool_input.get('todos'), 'content')
    elif name == _UPDATE_PLAN:
        _update_plan(reader, tool_input)
    elif name == _WRAP_UP:
        reader.steps = [(text, _COMPLETED) for text, _ in reader.steps]
    elif name == _CRON_CREATE:
        reader.crons[call_id] = _Cron(
            description=_describe_call(name, tool_input),
            prompt=str(tool_input.get('prompt', '')).strip(),
            recurring=tool_input.get('recurring', True) is not False,
        )
    elif name == _CRON_DELETE:
        cron_id = tool_input.get('id')
        reader.crons = {
            key: cron for key, cron in reader.crons.items() if cron.cron_id != cron_id
        }
    elif name in _BACKGROUND_TOOLS:
        reader.calls[call_id] = _describe_call(name, tool_input)


def _note_result(reader: _Reader, block: dict[str, object]) -> None:
    """Note a tool result that started a background task or scheduled one."""
    call_id = str(block.get('tool_use_id', ''))
    text = _flatten(block.get('content')).strip()
    scheduled = _SCHEDULED.match(text)
    if text.startswith(_LAUNCHED) and call_id in reader.calls:
        reader.tasks[call_id] = reader.calls[call_id]
    elif scheduled and call_id in reader.crons:
        reader.crons[call_id].cron_id = scheduled.group(1).rstrip('.')


def _note_prompt(reader: _Reader, text: str) -> None:
    """Close the background tasks a notification names, and the one-shot
    scheduled prompt whose prompt this is."""
    if text.startswith(_NOTIFICATION):
        for call_id in _NOTIFIED_CALL.findall(text):
            reader.tasks.pop(call_id, None)
    reader.crons = {
        key: cron
        for key, cron in reader.crons.items()
        if cron.recurring or cron.prompt != text
    }


def _read_queued(entry: dict[str, object]) -> str:
    """The prompt of a command queued while a turn was under way, which is how
    a notification that lands mid-turn arrives; empty for other attachments."""
    attachment = entry.get('attachment')
    attachment = attachment if isinstance(attachment, dict) else {}
    prompt = attachment.get('prompt')
    return (
        _flatten(prompt).strip() if attachment.get('type') == 'queued_command' else ''
    )


def _read(reader: _Reader, entry: dict[str, object]) -> None:
    """Note a main-thread message's tool calls, tool results or prompt."""
    message = entry.get('message')
    content = message.get('content') if isinstance(message, dict) else None
    blocks = [
        block
        for block in (content if isinstance(content, list) else [])
        if isinstance(block, dict)
    ]
    results = [block for block in blocks if block.get('type') == 'tool_result']
    kind = None if entry.get('isSidechain') else entry.get('type')
    if kind == 'assistant':
        for block in blocks:
            if block.get('type') == 'tool_use':
                _call(reader, block)
    elif kind == 'user' and results:
        for block in results:
            _note_result(reader, block)
    elif kind == 'user':
        _note_prompt(reader, _flatten(content).strip())
    elif kind == 'attachment':
        _note_prompt(reader, _read_queued(entry))


def _read_entries(transcripts: Sequence[Path]) -> Iterator[dict[str, object]]:
    """The entries that could change the task list or what's pending."""
    for transcript in transcripts:
        with open(transcript, encoding='utf-8', errors='replace') as file:
            for line in file:
                if any(keyword in line for keyword in _KEYWORDS):
                    yield _parse_line(line)


def _is_main_exchange(entry: dict[str, object]) -> bool:
    return entry.get('type') in ('user', 'assistant') and not entry.get('isSidechain')


def _has_turn_ended(transcripts: Sequence[Path]) -> bool:
    """Whether the latest main-thread message of the current transcript ends a
    turn, so no turn is under way."""
    ended = False
    if transcripts:
        with open(transcripts[-1], 'rb') as file:
            entries = (
                _parse_line(line.decode('utf-8', errors='replace'))
                for line in _read_lines_backward(file)
                if line.strip()
            )
            latest = next(
                (entry for entry in entries if _is_main_exchange(entry)), None
            )
            ended = latest is not None and _ends_turn(latest)
    return ended


def read_work(transcripts: Sequence[Path]) -> Work:
    """What a session's latest turn left open, across its transcripts in
    order. Each transcript is read once forward, parsing only the lines that
    could change the task list or what's pending, and the current one, the
    last, backward from its end to its latest main-thread message."""
    reader = _Reader()
    for entry in _read_entries(transcripts):
        _read(reader, entry)
    in_progress = next(
        (text for text, status in reader.steps if status == _IN_PROGRESS), None
    )
    waits_on = (
        *reader.tasks.values(),
        *(cron.description for cron in reader.crons.values()),
    )
    return Work(
        step=in_progress if _has_turn_ended(transcripts) else None,
        waits_on=waits_on,
    )
