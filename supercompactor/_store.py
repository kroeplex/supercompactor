"""The stream's interface, which every driver implements."""

from . import _record
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Protocol


class StoreError(Exception):
    """The store can't do what was asked, such as reading from an unknown cursor."""


@dataclass(frozen=True)
class Entry:
    """A record as read back, with the cursor that includes it."""

    cursor: str
    """Reading from here on starts after this record's batch."""

    record: dict[str, object]
    """The record as stored. A reader ignores types and fields it doesn't know."""


class Store(Protocol):
    """The stream (Σ): append-only, ordered per subject, read by cursor.

    A cursor is opaque to readers: they keep the last one they read and pass it
    back.
    """

    async def append(self, records: Sequence[_record.Record]) -> str:
        """Append records as one batch, and return the cursor after it."""
        ...

    async def read(self, since: str | None = None) -> list[Entry]:
        """Every record this writer appended after ``since``, or every one, in
        append order."""
        ...

    async def subjects(self) -> list[str]:
        """The subjects with at least one record."""
        ...

    async def records(self, subject: str) -> list[dict[str, object]]:
        """One subject's records, in append order, a driver with several writers
        interleaving theirs by when each record was written."""
        ...

    async def read_own_records(self, subject: str) -> list[dict[str, object]]:
        """One subject's records as this writer appended them, in append order."""
        ...
