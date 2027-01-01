"""Blanking keys and tokens in a few known formats, those rarely anything else:
each value replaced by ``[redacted <kind>]`` wherever text is passed on or
stored.

Text is blanked before it's cut to length, so a value cut in two is still
blanked whole. A private key's body ends at the first character a key can't
hold, end marker or not, so a header with no end takes only the words after it
up to there, and JSON holding a key file whose newlines are written ``\\n``
stays valid. A key can hold the numbers of its lines, each with a tab or an arrow
after it, as from a tool that shows a file. A password in a URL stays inside its
JSON string. A value found by its label, such as an AWS secret key's, keeps the
label.

Formats with no shape of their own, such as a password in a config file, are
out of scope: nothing could tell them from other text.
"""

import re
from collections.abc import Iterator

_START = (
    r'(?:(?<=\\[bfnrt])|(?<=\\u[0-9A-Fa-f]{4})|(?<=%[0-9A-Fa-f]{2})'
    r'|(?<=[0-9;\[][mK])|(?a:\b))'
)
"""Where a value can start: at a word boundary, or after a JSON escape, a percent
escape or a color code, whose last letter or digit would hide the boundary. A
letter that isn't ASCII, such as a Chinese one, can't be part of a value, so it
counts as a boundary too."""

_END = r'(?a:\b)'
"""Where a value of a fixed length has to end."""

_SPACE = r'(?:\s|\\+[nrt])*'
"""Spaces and line breaks, also as JSON writes them."""

_FORMATS: dict[str, str] = {
    'private_key': (
        r'-----BEGIN[A-Z ]{0,40} PRIVATE KEY(?: BLOCK)?-----'
        r'(?:(?:\s|\\+[nr])+(?:Version|Comment|Hash|Charset|MessageID): [^\n"\\]*)*'
        r'(?:[A-Za-z0-9+/=\s:,→]|\\+(?:[nrt/]|u[0-9A-Fa-f]{4})|-(?!----))*'
        r'(?:-----END[A-Z ]{0,40} PRIVATE KEY(?: BLOCK)?-----)?'
    ),
    'encoded_private_key': _START + r'LS0tLS1CRUdJTi[A-Za-z0-9+/=]+',
    'github_token': _START
    + r'(?:gh[pousr]_[A-Za-z0-9._-]{35,}[A-Za-z0-9_-]|github_pat_[A-Za-z0-9_]{22,})',
    'gitlab_token': _START + r'glpat-[A-Za-z0-9_-]{20,}',
    'slack_token': (
        _START + r'xox[abeposr]-[A-Za-z0-9-]{10,}'
        r'|' + _START + r'xapp-[A-Za-z0-9-]{10,}'
        r'|https://hooks\.slack\.com/services/[A-Za-z0-9/]+'
    ),
    'aws_key': _START + r'(?:AKIA|ASIA)[0-9A-Z]{16}' + _END,
    'aws_secret': (
        r'(?P<aws_secret_label>'
        r'(?i:aws_secret_access_key|aws_session_token|SecretAccessKey|SessionToken)'
        r'(?:\\*["\'])?' + _SPACE + r'[=:]' + _SPACE + r'(?:\\*["\'])?)'
        r'(?:[A-Za-z0-9/+=]|\\+(?:/|u00(?:2[BbFf]|3[Dd]))){40,}'
    ),
    'google_api_key': _START + r'AIza[0-9A-Za-z_-]{35}',
    'anthropic_key': _START + r'sk-ant-[A-Za-z0-9_-]{20,}',
    'openai_key': _START + r'sk-(?:proj|svcacct|admin)-[A-Za-z0-9_-]{20,}',
    'stripe_key': _START + r'(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}',
    'npm_token': _START + r'npm_[A-Za-z0-9]{36}' + _END,
    'pypi_token': _START + r'pypi-AgEIcHlwaS5vcmc[A-Za-z0-9_-]{50,}',
    'huggingface_token': _START + r'hf_[A-Za-z]{34}' + _END,
    'jwt': (
        # Limited, and giving nothing back, or `eyJ` over and over takes minutes.
        _START
        + r'eyJ[A-Za-z0-9_-]{1,16384}+\.eyJ[A-Za-z0-9_-]++\.[A-Za-z0-9_-]+'
    ),
    'url_password': r'(?<=://)(?P<url_password_label>[^/?#\s:"\\]*:)[^/?#\s"\\]+(?=@)',
}
"""Each kind's pattern. A group named ``<kind>_label`` is kept."""

_PATTERNS = {
    kind: re.compile(f'(?P<{kind}>{pattern})') for kind, pattern in _FORMATS.items()
}

KINDS = tuple(_FORMATS)
"""The kinds blanked."""

HELP = 'copy stdin to stdout with keys and tokens blanked'
"""The ``blank`` command's help."""

DESCRIPTION = (
    'Copy stdin to stdout, each key or token in a few known formats replaced by'
    ' [redacted <kind>]. The kinds: ' + ', '.join(KINDS) + '.'
)
"""The ``blank`` command's description."""


def _find(text: str) -> Iterator[tuple[int, int, str]]:
    """Each value's start, end and kind. Each kind is looked for by itself, so
    one that runs into the next value doesn't hide that."""
    for kind, pattern in _PATTERNS.items():
        for match in pattern.finditer(text):
            label = match.groupdict().get(f'{kind}_label') or ''
            yield match.start() + len(label), match.end(), kind


def blank(text: str) -> str:
    """``text`` with each key or token replaced by ``[redacted <kind>]``, and
    those that overlap by the first one's."""
    parts: list[str] = []
    done = 0
    for start, end, kind in sorted(_find(text)):
        if start >= done:
            parts += [text[done:start], f'[redacted {kind}]']
        done = max(done, end)
    return ''.join([*parts, text[done:]])
