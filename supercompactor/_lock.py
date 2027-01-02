"""The lock that the driver of a subject holds on its state directory, so that one
directory has one writer.
"""

import asyncio
import contextlib
import fcntl
import os
from collections.abc import AsyncIterator
from pathlib import Path

LOCK_NAME = 'driver'
"""The file a driver holds an ``flock`` on while it drives the directory. Version
1.0 writes into it when it let go."""

_LOCK_TRIES = 5
"""How many times a task tries for its lock before skipping the directory."""

_LOCK_RETRY_SECONDS = 0.2


def _try_lock(descriptor: int) -> bool:
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
        locked = True
    except BlockingIOError:
        locked = False
    return locked


@contextlib.asynccontextmanager
async def hold(state: Path) -> AsyncIterator[bool]:
    """Hold an ``flock`` on ``STATE/driver``, if no other process does; yields
    whether it's held. Closing the file releases it, as a process's end does.

    A lock held only briefly, as by ``status`` testing it or a task still
    ending, is tried again for :data:`_LOCK_TRIES` tries.
    """
    descriptor = os.open(state / LOCK_NAME, os.O_RDWR | os.O_CREAT, 0o644)
    try:
        locked = _try_lock(descriptor)
        tries = 1
        while not locked and tries < _LOCK_TRIES:
            await asyncio.sleep(_LOCK_RETRY_SECONDS)
            locked = _try_lock(descriptor)
            tries += 1
        if locked:
            # Or version 1.0 takes the time in it for when this let go. Nothing
            # else goes by it.
            with contextlib.suppress(OSError):
                os.ftruncate(descriptor, 0)
        yield locked
    finally:
        os.close(descriptor)


def is_driving(state: Path) -> bool:
    """Whether a process holds the driver's lock on ``state``.

    Raises:
        OSError: The lock file exists but can't be opened.
    """
    try:
        descriptor = os.open(state / LOCK_NAME, os.O_RDONLY)
    except FileNotFoundError:
        descriptor = None
    held = False
    if descriptor is not None:
        try:
            fcntl.flock(descriptor, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            held = True
        finally:
            os.close(descriptor)
    return held
