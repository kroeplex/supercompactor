"""Compact agent sessions, without touching them, into a stream of typed records."""

import importlib.metadata
from ._git_store import NEEDS_PREFIX
from ._git_store import GitStore
from ._record import RECORD_TYPES
from ._record import Record
from ._record import RecordType
from ._record import Source
from ._store import Entry
from ._store import Store
from ._store import StoreError

__all__ = [
    'Entry',
    'GitStore',
    'NEEDS_PREFIX',
    'RECORD_TYPES',
    'Record',
    'RecordType',
    'Source',
    'Store',
    'StoreError',
]

__version__ = importlib.metadata.version('supercompactor')
