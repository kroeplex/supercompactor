"""Where two outputs part, without quoting either."""

import json
import re
from collections.abc import Iterator
from dataclasses import dataclass

type Json = dict[str, Json] | list[Json] | str | int | float | bool | None

_PLAIN_KEY = re.compile(r'[a-z_]{1,32}')
"""A JSON key that can only be a field's name, so that a report can show it."""

_SHOWN_CHARS = 200
"""How much of a value ``--show`` shows."""


@dataclass(frozen=True)
class Difference:
    place: str
    """Where it is, and how the two part there."""

    new_field: str | None = None
    """The JSON field that only the new one has, if that's what it is."""


def _show_key(key: str) -> str:
    return f'.{key}' if _PLAIN_KEY.fullmatch(key) else '.[a key]'


def _describe(old: object, new: object, show: bool) -> str:
    return f': {repr(old)[:_SHOWN_CHARS]} -> {repr(new)[:_SHOWN_CHARS]}' if show else ''


def _walk(
    old: Json,
    new: Json,
    place: str,
    show: bool,
) -> Iterator[Difference]:
    """Each place where two JSON values part."""
    if isinstance(old, dict) and isinstance(new, dict):
        for key in {**old, **new}:
            inner = f'{place}{_show_key(key)}'
            if key not in new:
                yield Difference(f'{inner} is missing{_describe(old[key], None, show)}')
            elif key in old:
                yield from _walk(old[key], new[key], inner, show)
            else:
                yield Difference(
                    f'{inner} is new{_describe(None, new[key], show)}', key
                )
    elif isinstance(old, list) and isinstance(new, list):
        if len(old) != len(new):
            yield Difference(f'{place} has {len(new)} items, not {len(old)}')
        for i, (old_item, new_item) in enumerate(zip(old, new)):
            yield from _walk(old_item, new_item, f'{place}[{i}]', show)
    elif old != new or type(old) is not type(new):
        yield Difference(f'{place}{_describe(old, new, show)}')


def parse(text: str) -> Json | ValueError:
    """Some JSON's value, or what's wrong with it."""
    try:
        value: Json | ValueError = json.loads(text)
    except ValueError as error:
        value = error
    return value


def _compare_lines(
    old: str,
    new: str,
    show: bool,
) -> Iterator[Difference]:
    """Each line where two texts part, by its fields if both are JSON there."""
    old_lines, new_lines = old.splitlines(), new.splitlines()
    if len(old_lines) != len(new_lines):
        yield Difference(f'{len(new_lines)} lines, not {len(old_lines)}')
    for i, (old_line, new_line) in enumerate(zip(old_lines, new_lines), start=1):
        if old_line != new_line:
            old_value, new_value = parse(old_line), parse(new_line)
            if isinstance(old_value, dict) and isinstance(new_value, dict):
                yield from _walk(old_value, new_value, f'line {i}: $', show)
            else:
                yield Difference(f'line {i}{_describe(old_line, new_line, show)}')


def find_differences(
    old: bytes,
    new: bytes,
    show: bool = False,
) -> list[Difference]:
    """Where two outputs part, quoting neither unless ``show``."""
    places: list[Difference] = []
    if old != new:
        old_text, new_text = (
            text.decode('utf-8', 'surrogateescape') for text in (old, new)
        )
        old_value, new_value = parse(old_text), parse(new_text)
        if isinstance(old_value, ValueError) or isinstance(new_value, ValueError):
            places = list(_compare_lines(old_text, new_text, show))
            if not places and not _is_json_lines(old_text):
                places = [Difference('the line endings')]
        else:
            places = list(_walk(old_value, new_value, '$', show))
        if not places and old_text.endswith('\n') != new_text.endswith('\n'):
            places = [Difference('the newline at the end')]
    return places


def _is_json_lines(text: str) -> bool:
    return all(isinstance(parse(line), dict) for line in text.splitlines())
