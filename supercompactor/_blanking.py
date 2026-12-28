"""Blanking keys and tokens in a few known formats, those rarely anything else:
each value replaced by ``[redacted <kind>]`` wherever text is passed on or
stored.

Text is blanked before it's cut to length, so a value cut in two is still
blanked whole. A private key's body ends at the first character a key can't
hold, end marker or not, so a header with no end takes only the words after it
up to there, and JSON holding a key file whose newlines are written ``\\n``
stays valid. A password in a URL stays inside its JSON string. A value found by its
label, such as an AWS secret key's, keeps the label.

Formats with no shape of their own, such as a password in a config file, are
out of scope: nothing could tell them from other text.
"""

import re

_FORMATS: dict[str, str] = {
    'private_key': (
        r'-----BEGIN[A-Z ]{0,40} PRIVATE KEY(?: BLOCK)?-----'
        r'(?:[A-Za-z0-9+/=\s:,]|\\+[nr]|-(?!----))*'
        r'(?:-----END[A-Z ]{0,40} PRIVATE KEY(?: BLOCK)?-----)?'
    ),
    'encoded_private_key': r'\bLS0tLS1CRUdJTi[A-Za-z0-9+/=]+',
    'github_token': r'\b(?:gh[pousr]_[A-Za-z0-9]{36,255}|github_pat_[A-Za-z0-9_]{22,255})',
    'gitlab_token': r'\bglpat-[A-Za-z0-9_-]{20,}',
    'slack_token': (
        r'\bxox[abeposr]-[A-Za-z0-9-]{10,}'
        r'|\bxapp-[A-Za-z0-9-]{10,}'
        r'|https://hooks\.slack\.com/services/[A-Za-z0-9/]+'
    ),
    'aws_key': r'\b(?:AKIA|ASIA)[0-9A-Z]{16}\b',
    'aws_secret': (
        r'(?P<aws_secret_label>'
        r'(?i:aws_secret_access_key|aws_session_token|SecretAccessKey|SessionToken)'
        r'\\?["\']?\s*[=:]\s*\\?["\']?)'
        r'[A-Za-z0-9/+=]{40,}'
    ),
    'google_api_key': r'\bAIza[0-9A-Za-z_-]{35}',
    'anthropic_key': r'\bsk-ant-[A-Za-z0-9_-]{20,}',
    'openai_key': r'\bsk-(?:proj|svcacct|admin)-[A-Za-z0-9_-]{20,}',
    'stripe_key': r'\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}',
    'npm_token': r'\bnpm_[A-Za-z0-9]{36}\b',
    'pypi_token': r'\bpypi-AgEIcHlwaS5vcmc[A-Za-z0-9_-]{50,}',
    'huggingface_token': r'\bhf_[A-Za-z]{34}\b',
    'jwt': r'\beyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+',
    'url_password': r'(?<=://)(?P<url_password_label>[^/\s:@"\\]*:)[^/\s"\\]+(?=@)',
}
"""Each kind's pattern. A group named ``<kind>_label`` is kept."""

_PATTERN = re.compile(
    '|'.join(f'(?P<{kind}>{pattern})' for kind, pattern in _FORMATS.items())
)

KINDS = tuple(_FORMATS)
"""The kinds blanked, in the order they're tried."""

HELP = 'copy stdin to stdout with keys and tokens blanked'
"""The ``blank`` command's help."""

DESCRIPTION = (
    'Copy stdin to stdout, each key or token in a few known formats replaced by'
    ' [redacted <kind>]. The kinds: ' + ', '.join(KINDS) + '.'
)
"""The ``blank`` command's description."""


def _redact(match: re.Match[str]) -> str:
    kind = str(match.lastgroup)
    label = match.groupdict().get(f'{kind}_label') or ''
    return f'{label}[redacted {kind}]'


def blank(text: str) -> str:
    """``text`` with each key or token replaced by ``[redacted <kind>]``."""
    return _PATTERN.sub(_redact, text)
