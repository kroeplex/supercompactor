"""A session's flags: replies the model's safeguards stopped, and where they
fall among its turns.

Claude Code records such a reply as an API error whose stop reason is
``refusal``, or as a ``system`` entry whose subtype starts with
``model_refusal`` when it re-runs the reply on another model. It's found by
those fields alone, never by text, in the session's transcripts and its
subagents' own. A stop stays a flag until a person clears it: one that a rewind
undid only looks clean, and a compaction doesn't change it, since its summary
can carry the same work.
"""

from . import _turns
from collections.abc import Iterator
from collections.abc import Sequence
from dataclasses import dataclass
from dataclasses import field
from pathlib import Path
from typing import Literal

FlagState = Literal['contaminated', 'looks_clean']
"""``contaminated`` while a refusal is in the session's live context or a
subagent's; ``looks_clean`` once a rewind undid every refusal."""


@dataclass(frozen=True)
class Refusal:
    message: str
    """The refused reply's message ID."""

    time: str
    """Its timestamp, as the transcript holds it."""

    transcript: str
    """The ID of the transcript holding it."""


@dataclass(frozen=True)
class Flags:
    refusals: tuple[Refusal, ...]
    """Every refusal in the session's transcripts, undone ones included, then
    its subagents', in order."""

    state: FlagState | None
    """None without a refusal."""


def _read_entries(path: Path) -> Iterator[dict[str, object]]:
    text = path.read_text(encoding='utf-8', errors='replace')
    return (_turns.parse_line(line) for line in text.split('\n'))


def list_subagent_transcripts(transcript: Path) -> list[Path]:
    """A transcript's subagents' own transcripts, by name."""
    return sorted((transcript.parent / transcript.stem / 'subagents').glob('*.jsonl'))


def _list_refusals(transcripts: Sequence[Path]) -> list[Refusal]:
    """Every refusal in the transcripts, undone ones included, each once."""
    seen: set[str] = set()
    refusals: list[Refusal] = []
    for path in transcripts:
        for entry in _read_entries(path):
            uuid = entry.get('uuid')
            if isinstance(uuid, str) and uuid not in seen:
                seen.add(uuid)
                if _turns.is_refusal(entry):
                    timestamp = str(entry.get('timestamp') or '')
                    refusals.append(Refusal(uuid, timestamp, path.stem))
    return refusals


def _count_live(transcripts: Sequence[Path]) -> int:
    """How many refusals the session's live context holds."""
    return sum(
        1
        for _, entry in _turns.read_live_entries(transcripts)
        if _turns.is_refusal(entry)
    )


def read_flags(transcripts: Sequence[Path]) -> Flags:
    """A session's refusals, and its flag state.

    Args:
        transcripts: The session's transcripts, oldest first.
    """
    subagents = [
        path
        for transcript in transcripts
        for path in list_subagent_transcripts(transcript)
    ]
    main = _list_refusals(transcripts)
    delegated = _list_refusals(subagents)
    refusals = (*main, *delegated)
    live = delegated or _count_live(transcripts)
    state: FlagState | None = (
        None if not refusals else 'contaminated' if live else 'looks_clean'
    )
    return Flags(refusals, state)


@dataclass(frozen=True)
class Turn:
    """What a prompt started: from a person, a schedule, a notification or
    another session, with everything up to the next one."""

    stops: tuple[str, ...]
    """The message IDs of the replies in it that the safeguards stopped."""

    replies: int
    """How many replies it holds, stopped ones included."""

    ended: bool
    """Whether another turn has started since."""


@dataclass(frozen=True)
class Stops:
    turns: tuple[Turn, ...]
    """The live context's last turns, oldest first. What comes before its first
    prompt counts as a turn only if it holds a reply."""

    delegated: tuple[Refusal, ...]
    """Every stopped reply in the session's subagents' own transcripts."""


def _starts_turn(entry: dict[str, object]) -> bool:
    message = entry.get('message')
    return (
        entry.get('type') == 'user'
        and not entry.get('isSidechain')
        and isinstance(message, dict)
        and _turns.name_speaker(entry) is not None
        and _turns.has_words(message.get('content'))
    )


@dataclass
class _TurnSoFar:
    stops: list[str] = field(default_factory=list)
    replies: int = 0


def _is_reply(entry: dict[str, object]) -> bool:
    return entry.get('type') == 'assistant' and not entry.get('isSidechain')


def _split_turns(transcripts: Sequence[Path]) -> list[_TurnSoFar]:
    """Each turn of the live context, with its main thread's replies, each
    message counted once."""
    seen: set[str] = set()
    turns: list[_TurnSoFar] = []
    for _, entry in _turns.read_live_entries(transcripts):
        uuid = entry.get('uuid')
        if isinstance(uuid, str) and uuid not in seen:
            seen.add(uuid)
            stopped = _turns.is_refusal(entry) and not entry.get('isSidechain')
            if _starts_turn(entry) or (not turns and (stopped or _is_reply(entry))):
                turns.append(_TurnSoFar())
            if stopped:
                turns[-1].stops.append(uuid)
            if _is_reply(entry):
                turns[-1].replies += 1
    return turns


def read_stops(transcripts: Sequence[Path], last: int = 100) -> Stops:
    """A session's stopped replies, by turn.

    Args:
        transcripts: The session's transcripts, oldest first.
        last: How many of the latest turns to give.
    """
    turns = _split_turns(transcripts)[-last:]
    subagents = [
        path
        for transcript in transcripts
        for path in list_subagent_transcripts(transcript)
    ]
    return Stops(
        turns=tuple(
            Turn(tuple(turn.stops), turn.replies, ended=i < len(turns) - 1)
            for i, turn in enumerate(turns)
        ),
        delegated=tuple(_list_refusals(subagents)),
    )
