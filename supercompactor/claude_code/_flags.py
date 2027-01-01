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

from . import _sessions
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


def _may_be_refusal(line: str) -> bool:
    """Whether a line could be a refusal, which saves parsing the many that can't:
    a refusal has the word in its stop reason or its subtype, unless an escape
    such as ``\\u0072`` spells part of it."""
    return 'refusal' in line or '\\u00' in line


def _read_candidates(path: Path) -> Iterator[dict[str, object]]:
    """A transcript's entries that could be refusals."""
    with open(path, encoding='utf-8', errors='replace') as file:
        for line in file:
            if _may_be_refusal(line):
                yield _turns.parse_line(line)


def _list_below(directory: Path) -> Iterator[Path]:
    """The transcripts in a directory and in those below it, in no order."""
    for name in _sessions.list_names(directory):
        if name.endswith('.jsonl'):
            yield directory / name
        else:
            # A file has nothing below it.
            yield from _list_below(directory / name)


def list_subagent_transcripts(transcript: Path) -> list[Path]:
    """A transcript's subagents' own transcripts, by path. A workflow keeps those of
    its subagents in a directory of their own, below the others.

    Raises:
        OSError: A directory they could be in can't be read.
    """
    return sorted(_list_below(transcript.parent / transcript.stem / 'subagents'))


def _list_refusals(transcripts: Sequence[Path]) -> list[Refusal]:
    """Every refusal in the transcripts, undone ones included, each once."""
    seen: set[str] = set()
    refusals: list[Refusal] = []
    for path in transcripts:
        for entry in _read_candidates(path):
            uuid = entry.get('uuid')
            if isinstance(uuid, str) and uuid not in seen:
                seen.add(uuid)
                if _turns.is_refusal(entry):
                    timestamp = str(entry.get('timestamp') or '')
                    refusals.append(Refusal(uuid, timestamp, path.stem))
    return refusals


def _list_delegated_refusals(transcripts: Sequence[Path]) -> list[Refusal]:
    """Every refusal in the session's subagents' own transcripts."""
    return _list_refusals(
        [
            path
            for transcript in transcripts
            for path in list_subagent_transcripts(transcript)
        ]
    )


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
    main = _list_refusals(transcripts)
    delegated = _list_delegated_refusals(transcripts)
    refusals = (*main, *delegated)
    live = delegated or (main and _count_live(transcripts))
    state: FlagState | None = (
        None if not refusals else 'contaminated' if live else 'looks_clean'
    )
    return Flags(refusals, state)


@dataclass(frozen=True)
class Turn:
    """What a prompt started, with everything up to the next one. A prompt
    from a person, a schedule, a notification or another session starts one;
    one queued while a turn runs joins that turn, as does a compaction's
    summary, and meta text from the harness starts none."""

    stops: tuple[str, ...]
    """The message IDs of the replies in it that the safeguards stopped."""

    replied: bool
    """Whether the model has replied in it, a stopped reply included."""

    ended: bool
    """Whether another turn has started since."""


@dataclass(frozen=True)
class Stops:
    turns: tuple[Turn, ...]
    """The live context's last turns, oldest first. What comes before its first
    prompt counts as a turn only if the model replied in it."""

    delegated: tuple[Refusal, ...]
    """Every stopped reply in the session's subagents' own transcripts."""


def _starts_turn(entry: dict[str, object]) -> bool:
    message = entry.get('message')
    return (
        entry.get('type') == 'user'
        and not entry.get('isSidechain')
        and not entry.get('isCompactSummary')
        and isinstance(message, dict)
        and _turns.name_speaker(entry) is not None
        and _turns.has_words(message.get('content'))
    )


@dataclass
class _TurnSoFar:
    stops: list[str] = field(default_factory=list)
    replied: bool = False


def _split_turns(transcripts: Sequence[Path]) -> list[_TurnSoFar]:
    """Each turn of the live context, with its stopped replies, each message
    counted once. A subagent's stop recorded in the main transcript counts in
    the turn it falls in."""
    seen: set[str] = set()
    turns: list[_TurnSoFar] = []
    for _, entry in _turns.read_live_entries(transcripts):
        uuid = entry.get('uuid')
        if isinstance(uuid, str) and uuid not in seen:
            seen.add(uuid)
            stopped = _turns.is_refusal(entry)
            replied = stopped or (
                entry.get('type') == 'assistant' and not entry.get('isSidechain')
            )
            if _starts_turn(entry) or (not turns and replied):
                turns.append(_TurnSoFar())
            if stopped:
                turns[-1].stops.append(uuid)
            if replied:
                turns[-1].replied = True
    return turns


def read_stops(transcripts: Sequence[Path], last: int = 100) -> Stops:
    """A session's stopped replies, by turn.

    Args:
        transcripts: The session's transcripts, oldest first.
        last: How many of the latest turns to give.

    Raises:
        ValueError: ``last`` is under 1.
    """
    if last < 1:
        raise ValueError(f'last must be at least 1, not {last}')
    turns = _split_turns(transcripts)[-last:]
    return Stops(
        turns=tuple(
            Turn(tuple(turn.stops), turn.replied, ended=i < len(turns) - 1)
            for i, turn in enumerate(turns)
        ),
        delegated=tuple(_list_delegated_refusals(transcripts)),
    )
