"""JSON from other programs, read so that it can be written as UTF-8."""

import json
import re

_HALF_CHARACTER = re.compile('[\ud800-\udfff]')
"""Half of a character that takes two escapes, such as an emoji: what's left when
a text is cut between them. It can be read from JSON, but not written as UTF-8."""


def parse(text: str) -> object:
    """The value ``text`` holds, with U+FFFD for each half character.

    Raises:
        ValueError: It isn't JSON.
    """
    value = json.loads(text)
    if '\\ud' in text or '\\uD' in text:
        whole = _HALF_CHARACTER.sub('\ufffd', json.dumps(value, ensure_ascii=False))
        value = json.loads(whole)
    return value
