"""Child processes that don't outlive what started them."""

import asyncio
import contextlib
import os
import signal
from collections.abc import AsyncIterator
from collections.abc import Mapping
from collections.abc import Sequence
from pathlib import Path

GRACE_SECONDS = 5
"""How long a process group has to end after ``SIGTERM`` before ``SIGKILL``."""


def _signal_group(process: asyncio.subprocess.Process, number: int) -> None:
    with contextlib.suppress(ProcessLookupError):
        os.killpg(process.pid, number)


def _is_group_alive(process: asyncio.subprocess.Process) -> bool:
    """Whether the process's group still has a member, so its ID is still
    the group's and not one reused since."""
    try:
        os.killpg(process.pid, 0)
        alive = True
    except ProcessLookupError, PermissionError:
        alive = False
    return alive


async def _stop(process: asyncio.subprocess.Process, group: bool) -> None:
    """End a process still running, and reap it, even if cancelled meanwhile.

    A process leading a group of its own gets ``SIGTERM`` with its group, so it
    and its children can clean up, then ``SIGKILL`` with the group, while it
    has a member, once the process ends or :data:`GRACE_SECONDS` pass, so no
    child outlives it. Any other gets ``SIGKILL``.
    """
    try:
        if group:
            _signal_group(process, signal.SIGTERM)
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(asyncio.shield(process.wait()), GRACE_SECONDS)
    finally:
        if group and (process.returncode is None or _is_group_alive(process)):
            _signal_group(process, signal.SIGKILL)
        elif not group and process.returncode is None:
            with contextlib.suppress(ProcessLookupError):
                process.kill()
        await asyncio.shield(process.wait())


@contextlib.asynccontextmanager
async def start(
    command: Sequence[str],
    *,
    stdin: int | None = None,
    stdout: int | None = None,
    stderr: int | None = None,
    cwd: Path | None = None,
    env: Mapping[str, str] | None = None,
    new_session: bool = False,
) -> AsyncIterator[asyncio.subprocess.Process]:
    """Start a process, as :func:`asyncio.create_subprocess_exec` does, and
    end and reap it on leaving if it's still running, as when cancelled.

    Args:
        new_session: Start it in a session, and so a process group, of its
            own, so ending it ends its children too.
    """
    process = await asyncio.create_subprocess_exec(
        *command,
        stdin=stdin,
        stdout=stdout,
        stderr=stderr,
        cwd=cwd,
        env=env,
        start_new_session=new_session,
    )
    try:
        yield process
    finally:
        if process.returncode is None:
            await _stop(process, new_session)


async def communicate(
    command: Sequence[str],
    stdin: bytes,
    *,
    cwd: Path | None = None,
    env: Mapping[str, str] | None = None,
    new_session: bool = False,
) -> tuple[int, bytes, bytes]:
    """Run a process with ``stdin`` and its output piped, and return its exit
    status and output. Cancelling it ends and reaps the process, as
    :func:`start` does."""
    async with start(
        command,
        stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
        cwd=cwd,
        env=env,
        new_session=new_session,
    ) as process:
        stdout, stderr = await process.communicate(stdin)
    return await process.wait(), stdout, stderr
