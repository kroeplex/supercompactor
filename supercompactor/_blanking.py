"""Blanking passwords: the few token formats that are rarely anything else,
each value replaced by ``[redacted <kind>]`` wherever text is passed on.

Text is blanked before it's cut to length, so a value cut in two is still
blanked whole. A private key with no end in sight is blanked to the end of the
text. A key inside JSON, its newlines written ``\\n``, is caught as well.
"""

import re
from collections.abc import Iterator

_FORMATS: dict[str, str] = {
    'private_key': (
        r'-----BEGIN[A-Z ]{0,40} PRIVATE KEY-----'
        r'.*?(?:-----END[A-Z ]{0,40} PRIVATE KEY-----|\Z)'
    ),
    'github_token': r'\b(?:gh[pousr]_[A-Za-z0-9]{36,255}|github_pat_[A-Za-z0-9_]{22,255})',
    'slack_token': (
        r'\bxox[abposr]-[A-Za-z0-9-]{10,}'
        r'|\bxapp-[A-Za-z0-9-]{10,}'
        r'|https://hooks\.slack\.com/services/[A-Za-z0-9/]+'
    ),
    'aws_key': r'\b(?:AKIA|ASIA)[0-9A-Z]{16}\b',
    'google_api_key': r'\bAIza[0-9A-Za-z_-]{35}',
    'anthropic_key': r'\bsk-ant-[A-Za-z0-9_-]{20,}',
    'stripe_key': r'\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}',
}
"""Each kind's pattern."""

_PATTERN = re.compile(
    '|'.join(f'(?P<{kind}>{pattern})' for kind, pattern in _FORMATS.items()),
    re.DOTALL,
)

KINDS = tuple(_FORMATS)
"""The kinds of password blanked, in the order they're tried."""


def find(text: str) -> Iterator[str]:
    """The kind of each password in ``text``, in order."""
    for match in _PATTERN.finditer(text):
        yield str(match.lastgroup)


def blank(text: str) -> str:
    """``text`` with each password replaced by ``[redacted <kind>]``."""
    return _PATTERN.sub(lambda match: f'[redacted {match.lastgroup}]', text)
