"""Fixtures for the drive tests."""

import asyncio
import dataclasses
import json
import pytest
import pytest_mock
import sys
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from supercompactor import GitStore
from supercompactor import _drive
from supercompactor import _wait
from tests._claude_code import prompt
from tests._claude_code import reply
from tests._claude_code import write_history

FAKE_MODEL = Path(__file__).parent / '_fake_model.py'

CONFIG = 'audience:\n  team: Work the team can see.\n  private: DMs.\n'


def at(minute: int, second: int = 0) -> str:
    """A timestamp as a transcript holds it."""
    return f'2026-12-01T12:{minute:02d}:{second:02d}.000Z'


def make_turn(number: int, text: str = 'Done.') -> list[dict[str, object]]:
    """Turn ``number``: prompt ``pN`` at minute N, and reply ``aN`` a second on."""
    return [
        {
            **prompt(f'p{number}', f'Step {number}', origin={'kind': 'human'}),
            'timestamp': at(number),
        },
        {
            **reply(f'a{number}', {'type': 'text', 'text': text}),
            'timestamp': at(number, 1),
        },
    ]


TURNS = [*make_turn(1), *make_turn(2), *make_turn(3)]
"""Three turns, the last ending at ``a3``."""


@dataclass(frozen=True)
class Fixture:
    driver: _drive.Driver
    store: GitStore
    states: Path
    model: Path
    """The fake model's directory."""

    @property
    def state(self) -> Path:
        return self.states / 'alpha'

    def reply(self, *replies: dict[str, object]) -> None:
        """Have the fake model's calls reply ``replies`` in turn."""
        (self.model / 'replies.json').write_text(json.dumps(replies))

    def read_prompts(self) -> list[str]:
        count = len(list(self.model.glob('prompt-*.txt')))
        return [(self.model / f'prompt-{i}.txt').read_text() for i in range(count)]

    def read_subjects(self) -> list[str]:
        """The subject of each call's prompt, in the order of the calls."""
        return [
            next(name for name in ('alpha', 'beta') if f'`{name}`' in text)
            for text in self.read_prompts()
        ]

    def read_times(self) -> list[tuple[float, float]]:
        """When each call started and ended, in the order of the calls."""
        count = len(list(self.model.glob('times-*.json')))
        return [
            tuple(json.loads((self.model / f'times-{i}.json').read_text()))
            for i in range(count)
        ]

    def read_cursor(self) -> str | None:
        return _wait.read_value(self.state / 'cursor')

    def add_state(self, subject: str, cursor: str | None = 'a1') -> Path:
        """A driven subject's state directory, on session ``local_1``."""
        state = self.states / subject
        state.mkdir(parents=True)
        (state / 'driver.yaml').write_text(CONFIG)
        (state / 'session').write_text('local_1\n')
        if cursor is not None:
            (state / 'cursor').write_text(f'{cursor}\n')
        return state


_replace_options: Callable[..., _drive.Options] = dataclasses.replace
"""``dataclasses.replace`` for options, taking overrides of any option's type."""


async def make_fixture(
    tmp_path: Path,
    entries: list[dict[str, object]],
    *,
    cursor: str | None = 'a1',
    **overrides: object,
) -> Fixture:
    """A fixture driving ``alpha``, with options as ``overrides`` change them
    from the defaults, but with no backoff unless they set one."""
    sessions_dir, projects_dir, _, _ = write_history(tmp_path, entries)
    model = tmp_path / 'model'
    model.mkdir()
    store = await GitStore.init(tmp_path / 'store')
    options = _drive.Options(
        store=store,
        states=tmp_path / 'states',
        call=(sys.executable, str(FAKE_MODEL), str(model), '{instructions}'),
        sessions_dir=sessions_dir,
        projects_dir=projects_dir,
        backoff_seconds=0,
        max_backoff_seconds=0,
    )
    fixture = Fixture(
        driver=_drive.Driver(_replace_options(options, **overrides)),
        store=store,
        states=tmp_path / 'states',
        model=model,
    )
    fixture.add_state('alpha', cursor)
    fixture.reply()
    return fixture


@pytest.fixture(name='fixture')
async def fixture_fixture(tmp_path: Path) -> Fixture:
    return await make_fixture(tmp_path, TURNS)


def fail_saving(mocker: pytest_mock.MockerFixture, name: str) -> None:
    """Have every save of the state file ``name`` fail, as on a full disk."""
    save = _wait.save_value

    def save_value(path: Path, value: str) -> None:
        if path.name == name:
            raise OSError('disk full')
        save(path, value)

    mocker.patch.object(_wait, 'save_value', side_effect=save_value)


async def wait_for(path: Path) -> None:
    while not path.exists():
        await asyncio.sleep(0.01)
