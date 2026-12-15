"""A fake botwatch, started in place of the real one's process."""

import asyncio
import json
import pytest_mock
from collections.abc import Awaitable
from collections.abc import Callable
from dataclasses import dataclass
from dataclasses import field
from pathlib import Path


@dataclass(frozen=True)
class FakeRun:
    """A botwatch run: what it prints, and how it exits."""

    status: int = 0
    output: bytes = b''
    hangs: bool = False
    """Whether it waits until it's killed."""


def wake(*seqs: int) -> FakeRun:
    """A run that prints a turn end for each ``seq``."""
    lines = (
        json.dumps(
            {
                'seq': seq,
                'replay': False,
                'wake': True,
                'source': 'file:/transcript.jsonl',
                'event': {'type': 'file.record_appended', 'id': f'0:{seq}'},
            }
        )
        for seq in seqs
    )
    return FakeRun(output=''.join(f'{line}\n' for line in lines).encode())


@dataclass
class FakeProcess:
    run: FakeRun
    returncode: int | None = None
    killed: bool = False
    reaped: bool = False

    async def communicate(self) -> tuple[bytes, None]:
        if self.run.hangs:
            await asyncio.Event().wait()
        self.returncode = self.run.status
        return self.run.output, None

    def kill(self) -> None:
        self.killed = True
        self.returncode = -9

    async def wait(self) -> int:
        assert self.returncode is not None
        self.reaped = True
        return self.returncode


@dataclass
class FakeBotwatch:
    """Each botwatch process started takes the next of ``runs``; any other
    process is started as usual."""

    runs: list[FakeRun]
    start_other: Callable[..., Awaitable[asyncio.subprocess.Process]]
    commands: list[list[str]] = field(default_factory=list)
    processes: list[FakeProcess] = field(default_factory=list)

    async def start(
        self, *command: str, **options: object
    ) -> FakeProcess | asyncio.subprocess.Process:
        if Path(command[0]).name != 'botwatch':
            process: FakeProcess | asyncio.subprocess.Process = await self.start_other(
                *command, **options
            )
        else:
            self.commands.append(list(command))
            process = FakeProcess(self.runs.pop(0))
            self.processes.append(process)
        return process


def patch_botwatch(mocker: pytest_mock.MockerFixture, *runs: FakeRun) -> FakeBotwatch:
    """Start a fake botwatch for each botwatch process started, taking ``runs``
    in turn."""
    botwatch = FakeBotwatch(list(runs), asyncio.create_subprocess_exec)
    mocker.patch.object(asyncio, 'create_subprocess_exec', botwatch.start)
    return botwatch
