"""What a session's latest turn left open.

The Claude desktop app keeps a task list through its ``update_plan`` tool. A
turn that ends with a step in progress means to carry on with that step,
unless it ended with ``wrap_up``. Whether anything will wake the session to do
so is in what it started and hasn't heard back from:

- a background task, a ``Bash`` command run or moved to the background, or a
  subagent run asynchronously or resumed by ``SendMessage``, until a task
  notification names it or ``TaskStop`` stops it;
- a scheduled prompt, ``CronCreate``: a one-shot one until its prompt
  arrives, and a recurring one until its last run, the first after it
  expires; either until ``CronDelete`` removes it or a snapshot the app takes
  at a compaction leaves it out.

What else can wake a session isn't read: a ``Monitor``, and scheduled prompts
or tasks that ended with the process.
"""

import re
from . import _turns
from collections.abc import Iterator
from collections.abc import Sequence
from dataclasses import dataclass
from dataclasses import field
from datetime import UTC
from datetime import datetime
from datetime import timedelta
from pathlib import Path

_UPDATE_PLAN = 'mcp__ccd_turn__update_plan'
_WRAP_UP = 'mcp__ccd_turn__wrap_up'
_CRON_CREATE = 'CronCreate'
_CRON_DELETE = 'CronDelete'
_TASK_STOP = 'TaskStop'
_SEND_MESSAGE = 'SendMessage'

_IN_PROGRESS = 'in_progress'
_PENDING = 'pending'
_COMPLETED = 'completed'

_LAUNCHED = re.compile(
    r'^(?:Command running in background with ID: '
    r'|Async agent launched\b.*?\bagentId: '
    r'|Command (?:did not complete within its \d+s timeout and )?'
    r'was moved to the background \(ID: '
    r'|Command was manually backgrounded by user with ID: )'
    r'([\w-]+)',
    re.DOTALL,
)
"""A tool result that started a background task, and the task's ID."""

_RESUMED = re.compile(r'"resumedAgentId"\s*:\s*"([\w-]+)"')
"""A ``SendMessage`` result that resumed a subagent in the background, and the
subagent's task ID."""

_AGENT_ID = re.compile(r'\bagentId: ([\w-]+)')
"""A subagent's ID in its ``Agent`` call's result, run in the foreground or
not: the last match, since a foreground run's report comes before it."""

_NOTIFICATION = '<task-notification>'
_NOTIFIED_TASK = re.compile(r'<task-id>([^<\s]+)</task-id>')
_SCHEDULED = re.compile(
    r'^Scheduled (recurring job|one-shot task) ([0-9a-f]+)'
    r'(?:.*?Auto-expires after (\d+) days?)?',
    re.DOTALL,
)
_COMMAND = re.compile(
    r'<command-name>(.*?)</command-name>.*?<command-args>(.*?)</command-args>',
    re.DOTALL,
)
"""A slash command's prompt, as a scheduled one arrives."""
_CRON_CARRY = 'session_cron_carry'
_INTERRUPTED = '[Request interrupted by user'
_LOCAL_COMMAND = ('<command-name>', '<local-command-')

_AGENT_TOOLS = frozenset({'Agent', 'Task'})
_BACKGROUND_TOOLS = frozenset({'Bash', _SEND_MESSAGE, *_AGENT_TOOLS})
"""The tools whose calls can start a background task."""

_KEYWORDS = (
    '"run_in_background"',
    '"Bash"',
    '"Agent"',
    '"Task"',
    f'"{_SEND_MESSAGE}"',
    'Command running in background',
    'Async agent launched',
    'moved to the background',
    'manually backgrounded',
    'resumedAgentId',
    'agentId: ',
    'Scheduled',
    _UPDATE_PLAN,
    _WRAP_UP,
    _CRON_CREATE,
    _CRON_DELETE,
    _TASK_STOP,
    _NOTIFICATION,
    '"scheduled"',
    _CRON_CARRY,
)
"""What a line has to hold, besides an awaited call's ID, for the forward read
to parse it."""

_DESCRIPTION_CHARS = 200


@dataclass(frozen=True)
class Work:
    """What a session's latest turn left open."""

    step: str | None = None
    """The task-list step in progress when the latest main-thread turn ended;
    None if none was, the turn wrapped up, or a turn is under way."""

    waits_on: tuple[str, ...] = ()
    """What the session started and hasn't heard back from, each as the tool
    and its command, description or schedule."""


@dataclass(frozen=True)
class _CronCall:
    description: str
    prompt: str


@dataclass(frozen=True)
class _Call:
    name: str
    description: str


@dataclass(frozen=True)
class _Cron:
    call: _CronCall
    cron_id: str
    recurring: bool
    expires: datetime | None


@dataclass
class _Reader:
    """What the forward read has seen so far."""

    steps: list[tuple[str, str]] = field(default_factory=list)
    """The task list: each step's text and status."""

    wrapped: bool = False
    """Whether ``wrap_up`` came after the task list last changed."""

    plans: dict[str, dict[str, object]] = field(default_factory=dict)
    """``update_plan`` calls awaiting their results, by call ID."""

    calls: dict[str, _Call] = field(default_factory=dict)
    """Background-capable tool calls' IDs to their tool names and descriptions."""

    tasks: dict[str, str] = field(default_factory=dict)
    """Running background tasks: their IDs to descriptions."""

    agents: dict[str, str] = field(default_factory=dict)
    """Every subagent launched, in the background or not: its ID to its
    description, for a ``SendMessage`` that resumes it."""

    cron_calls: dict[str, _CronCall] = field(default_factory=dict)
    """``CronCreate`` calls awaiting their results, by call ID."""

    crons: dict[str, _Cron] = field(default_factory=dict)
    """Scheduled prompts not yet done, by their IDs."""

    seen: set[str] = field(default_factory=set)
    """The entries read, by UUID, so a replayed one is skipped."""


def _describe_call(name: str, tool_input: dict[str, object]) -> str:
    detail = (
        tool_input.get('command')
        if name == 'Bash'
        else tool_input.get('description')
        or tool_input.get('cron')
        or tool_input.get('summary')
    )
    text = _turns.shorten(' '.join(str(detail or '').split()), _DESCRIPTION_CHARS)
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


def _list_steps(items: object) -> list[tuple[str, str]]:
    return [
        (str(item.get('content', '')), str(item.get('status', '')))
        for item in (items if isinstance(items, list) else [])
        if isinstance(item, dict)
    ]


def _update_plan(reader: _Reader, tool_input: dict[str, object]) -> None:
    """Apply an accepted ``update_plan`` call: a whole list, or steps that
    moved."""
    if 'items' in tool_input:
        reader.steps = _list_steps(tool_input['items'])
    if tool_input.get('advance') is True:
        _advance(reader.steps)
    done = tool_input.get('done')
    for number in done if isinstance(done, list) else []:
        if isinstance(number, int):
            _set_status(reader.steps, number - 1, _COMPLETED)
    start = tool_input.get('start')
    if isinstance(start, int):
        _set_status(reader.steps, start - 1, _IN_PROGRESS)
    reader.wrapped = False


def _note_call(reader: _Reader, block: dict[str, object]) -> None:
    """Note a main-thread tool call."""
    name = str(block.get('name', ''))
    call_id = str(block.get('id', ''))
    tool_input = block.get('input')
    tool_input = tool_input if isinstance(tool_input, dict) else {}
    if name == _UPDATE_PLAN:
        reader.plans[call_id] = tool_input
    elif name == _WRAP_UP:
        reader.wrapped = True
    elif name == _CRON_CREATE:
        reader.cron_calls[call_id] = _CronCall(
            description=_describe_call(name, tool_input),
            prompt=str(tool_input.get('prompt', '')).strip(),
        )
    elif name == _CRON_DELETE:
        reader.crons.pop(str(tool_input.get('id')), None)
    elif name == _TASK_STOP:
        reader.tasks.pop(str(tool_input.get('task_id')), None)
    elif name in _BACKGROUND_TOOLS:
        reader.calls[call_id] = _Call(name, _describe_call(name, tool_input))


def _read_time(entry: dict[str, object]) -> datetime | None:
    """When an entry was written, in UTC unless it says otherwise, or None if
    it doesn't say."""
    stamp = entry.get('timestamp')
    try:
        time = datetime.fromisoformat(stamp) if isinstance(stamp, str) else None
    except ValueError:
        time = None
    return time.replace(tzinfo=UTC) if time and time.tzinfo is None else time


def _read_cron(
    call: _CronCall, scheduled: re.Match[str], time: datetime | None
) -> _Cron:
    """The scheduled prompt a ``CronCreate`` result written at <time> says
    <call> made: its ID, whether it recurs, and when it expires."""
    days = scheduled.group(3)
    return _Cron(
        call=call,
        cron_id=scheduled.group(2),
        recurring=scheduled.group(1) == 'recurring job',
        expires=time + timedelta(days=int(days)) if days and time else None,
    )


def _note_result(
    reader: _Reader, block: dict[str, object], time: datetime | None
) -> None:
    """Note a tool result, written at <time>: an ``update_plan`` call's, or one
    that started or resumed a background task, named a subagent or scheduled a
    prompt."""
    call_id = str(block.get('tool_use_id', ''))
    text = _turns.flatten(block.get('content')).strip()
    plan = reader.plans.pop(call_id, None)
    cron_call = reader.cron_calls.pop(call_id, None)
    call = reader.calls.get(call_id)
    launched = _LAUNCHED.match(text)
    resumed = _RESUMED.search(text)
    scheduled = _SCHEDULED.match(text)
    agent_ids = _AGENT_ID.findall(text) if call and call.name in _AGENT_TOOLS else []
    if call is not None and agent_ids:
        reader.agents[agent_ids[-1]] = call.description
    if plan is not None and block.get('is_error') is not True:
        _update_plan(reader, plan)
    elif launched and call is not None:
        reader.tasks[launched.group(1)] = call.description
    elif resumed and call is not None and call.name == _SEND_MESSAGE:
        agent_id = resumed.group(1)
        reader.tasks[agent_id] = reader.agents.get(agent_id, call.description)
    elif scheduled and cron_call is not None:
        cron = _read_cron(cron_call, scheduled, time)
        reader.crons[cron.cron_id] = cron


def _restate_command(text: str) -> str:
    """A slash command's prompt as it was scheduled, such as ``/loop 4m tick``;
    the prompt itself if it isn't one."""
    command = _COMMAND.search(text)
    return (
        f'{command.group(1).strip()} {command.group(2).strip()}'.strip()
        if command
        else text
    )


def _is_done_cron(cron: _Cron, text: str, time: datetime | None) -> bool:
    """Whether a scheduled prompt arriving at <time> is <cron>'s last run: its
    one run, or its first after it expires. It arrives alone, as a slash
    command, or joined with others that fired with it."""
    prompt = cron.call.prompt
    is_last = not cron.recurring or bool(cron.expires and time and time >= cron.expires)
    return (
        is_last
        and bool(prompt)
        and (prompt == _restate_command(text) or prompt in text)
    )


def _note_prompt(
    reader: _Reader, text: str, scheduled: bool, time: datetime | None
) -> None:
    """Close the background tasks a notification names, and, if the prompt
    arrived at <time> on a schedule, the scheduled prompts it's the last run
    of."""
    if text.startswith(_NOTIFICATION):
        for task_id in _NOTIFIED_TASK.findall(text):
            reader.tasks.pop(task_id, None)
    reader.crons = {
        key: cron
        for key, cron in reader.crons.items()
        if not (scheduled and _is_done_cron(cron, text, time))
    }


def _read_queued(entry: dict[str, object]) -> str:
    """The prompt of a command queued while a turn was under way, which is how
    a notification that lands mid-turn arrives; empty for other attachments."""
    attachment = entry.get('attachment')
    attachment = attachment if isinstance(attachment, dict) else {}
    prompt = attachment.get('prompt')
    return (
        _turns.flatten(prompt).strip()
        if attachment.get('type') == 'queued_command'
        else ''
    )


def _read_carried(entry: dict[str, object]) -> set[str] | None:
    """The IDs of the scheduled prompts a snapshot the app takes at a
    compaction lists; None for other entries."""
    attachment = entry.get('attachment')
    attachment = attachment if isinstance(attachment, dict) else {}
    tasks = attachment.get('tasks')
    return (
        {
            str(task.get('id'))
            for task in (tasks if isinstance(tasks, list) else [])
            if isinstance(task, dict)
        }
        if attachment.get('type') == _CRON_CARRY
        else None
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
    scheduled = entry.get('turnOrigin') == 'scheduled'
    if kind == 'assistant':
        for block in blocks:
            if block.get('type') == 'tool_use':
                _note_call(reader, block)
    elif kind == 'user' and results:
        for block in results:
            _note_result(reader, block, _read_time(entry))
    elif kind == 'user':
        _note_prompt(
            reader, _turns.flatten(content).strip(), scheduled, _read_time(entry)
        )
    elif kind == 'attachment' and (carried := _read_carried(entry)) is not None:
        reader.crons = {
            key: cron for key, cron in reader.crons.items() if key in carried
        }
    elif kind == 'attachment':
        _note_prompt(reader, _read_queued(entry), scheduled, _read_time(entry))


def _is_wanted(reader: _Reader, line: str) -> bool:
    """Whether a line could change the task list or what's pending."""
    return any(keyword in line for keyword in _KEYWORDS) or any(
        call_id in line for call_id in (*reader.plans, *reader.cron_calls)
    )


def _is_replay(reader: _Reader, entry: dict[str, object]) -> bool:
    """Whether an entry was read already; notes it as read if not."""
    uuid = entry.get('uuid')
    replay = isinstance(uuid, str) and uuid in reader.seen
    if isinstance(uuid, str):
        reader.seen.add(uuid)
    return replay


def _read_entries(
    reader: _Reader, transcripts: Sequence[Path]
) -> Iterator[dict[str, object]]:
    """The entries that could change the task list or what's pending, each
    once."""
    for transcript in transcripts:
        with open(transcript, encoding='utf-8', errors='replace') as file:
            for line in file:
                entry = _turns.parse_line(line) if _is_wanted(reader, line) else {}
                if entry and not _is_replay(reader, entry):
                    yield entry


def _is_local_command(entry: dict[str, object]) -> bool:
    """Whether an entry records a slash command run in the client, which
    starts no turn."""
    message = entry.get('message')
    content = message.get('content') if isinstance(message, dict) else None
    return isinstance(content, str) and content.lstrip().startswith(_LOCAL_COMMAND)


def _is_main_exchange(entry: dict[str, object]) -> bool:
    return (
        entry.get('type') in ('user', 'assistant')
        and not entry.get('isSidechain')
        and not _is_local_command(entry)
    )


def _is_turn_end(entry: dict[str, object]) -> bool:
    """Whether a main-thread message ends a turn: a final reply, an API
    error's, or the user's interrupt."""
    message = entry.get('message')
    content = message.get('content') if isinstance(message, dict) else None
    return (
        _turns.ends_turn(entry)
        or entry.get('isApiErrorMessage') is True
        or (
            entry.get('type') == 'user'
            and _turns.flatten(content).lstrip().startswith(_INTERRUPTED)
        )
    )


def _has_turn_ended(transcripts: Sequence[Path]) -> bool:
    """Whether the latest main-thread message of the current transcript ends a
    turn, so no turn is under way."""
    ended = False
    if transcripts:
        with open(transcripts[-1], 'rb') as file:
            entries = (
                _turns.parse_line(line.decode('utf-8', errors='replace'))
                for line in _turns.read_lines_backward(file)
                if line.strip()
            )
            latest = next(
                (entry for entry in entries if _is_main_exchange(entry)), None
            )
            ended = latest is not None and _is_turn_end(latest)
    return ended


def read_work(transcripts: Sequence[Path]) -> Work:
    """What a session's latest turn left open, across its transcripts in
    order. Each transcript is read once forward, parsing only the lines that
    could change the task list or what's pending, and the current one, the
    last, backward from its end to its latest main-thread message."""
    reader = _Reader()
    for entry in _read_entries(reader, transcripts):
        _read(reader, entry)
    in_progress = next(
        (text for text, status in reversed(reader.steps) if status == _IN_PROGRESS),
        None,
    )
    waits_on = (
        *reader.tasks.values(),
        *(cron.call.description for cron in reader.crons.values()),
    )
    return Work(
        step=(
            in_progress if not reader.wrapped and _has_turn_ended(transcripts) else None
        ),
        waits_on=waits_on,
    )
