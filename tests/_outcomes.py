"""What one version did with a command, and where two versions part."""

from collections.abc import Collection
from dataclasses import dataclass
from dataclasses import field
from tests import _differences

_PUBLIC_OUTPUTS = ('exit status', 'caught up in time')
"""How the names end of outputs that hold nothing private, so that a report can always
quote them."""

_MAX_PLACES = 5
"""How many places a report names for each output that differs."""


@dataclass
class Outcome:
    """What one version did with a command."""

    outputs: dict[str, bytes] = field(default_factory=dict)
    """What it printed, how it exited and what it wrote, each by a name."""

    stops: dict[str, set[str]] = field(default_factory=dict)
    """The stops that each of its decisions lists. ``NEW`` can know of more than ``OLD``,
    but a stop that isn't listed isn't decided on."""

    had_nothing_to_do: bool = False

    seconds: float = 0
    """Processor time."""

    memory: int = 0
    """The most it held, in bytes."""

    notes: list[str] = field(default_factory=list)
    """What to say of it even if nothing differs."""

    def list_failures(self) -> list[str]:
        """Each exit status other than 0, by its name."""
        return [
            f'{name}: {status.decode()}'
            for name, status in self.outputs.items()
            if name.endswith('exit status') and status != b'0'
        ]


@dataclass
class Comparison:
    """What came of holding two outcomes against each other."""

    differences: list[str] = field(default_factory=list)
    """Each output that differs, with the places."""

    notes: list[str] = field(default_factory=list)
    """What only ``NEW`` has, and is allowed to."""


def compare(
    old: Outcome,
    new: Outcome,
    show: bool,
    new_fields: Collection[str],
) -> Comparison:
    """Hold what ``NEW`` did against what ``OLD`` did. ``NEW``'s JSON can have any of
    ``new_fields`` too. Nothing private gets quoted unless ``show``."""
    comparison = Comparison()
    allowed = set()
    for name in sorted(old.outputs.keys() | new.outputs.keys()):
        if name not in old.outputs or name not in new.outputs:
            places = ['only one version has it']
        else:
            found = _differences.find_differences(
                old.outputs[name],
                new.outputs[name],
                show or name.endswith(_PUBLIC_OUTPUTS),
            )
            places = [x.place for x in found if x.new_field not in new_fields]
            allowed |= {x.new_field for x in found if x.new_field in new_fields}
        if places:
            more = len(places) - _MAX_PLACES
            comparison.differences.append(
                f'{name}: {'; '.join(places[:_MAX_PLACES])}'
                + (f'; and {more} more' if more > 0 else '')
            )
    for name, stops in old.stops.items():
        known = new.stops.get(name, set())
        if stops - known:
            comparison.differences.append(
                f'{name}: {len(stops - known)} of {len(stops)} are missing'
            )
        elif known - stops:
            comparison.notes.append(f'{name}: {len(known - stops)} more in NEW')
    if allowed:
        comparison.notes.append(f'new fields: {' '.join(sorted(map(str, allowed)))}')
    return comparison
