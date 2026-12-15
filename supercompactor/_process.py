"""Child processes that don't outlive what started them."""

import asyncio
import contextlib
from collections.abc import AsyncIterator
from collections.abc import Mapping
from collections.abc import Sequence
from pathlib import Path


@contextlib.asynccontextmanager
async def start(
    command: Sequence[str],
    *,
    stdin: int | None = None,
    stdout: int | None = None,
    stderr: int | None = None,
    cwd: Path | None = None,
    env: Mapping[str, str] | None = None,
) -> AsyncIterator[asyncio.subprocess.Process]:
    """Start a process, as :func:`asyncio.create_subprocess_exec` does, and
    kill and reap it on leaving if it's still running, as when cancelled."""
    process = await asyncio.create_subprocess_exec(
        *command,
        stdin=stdin,
        stdout=stdout,
        stderr=stderr,
        cwd=cwd,
        env=env,
    )
    try:
        yield process
    finally:
        if process.returncode is None:
            with contextlib.suppress(ProcessLookupError):
                process.kill()
            await process.wait()


async def communicate(
    command: Sequence[str],
    stdin: bytes,
    *,
    cwd: Path | None = None,
    env: Mapping[str, str] | None = None,
) -> tuple[int, bytes, bytes]:
    """Run a process with ``stdin`` and its output piped, and return its exit
    status and output. Cancelling it kills and reaps the process."""
    async with start(
        command,
        stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
        cwd=cwd,
        env=env,
    ) as process:
        stdout, stderr = await process.communicate(stdin)
    return await process.wait(), stdout, stderr
