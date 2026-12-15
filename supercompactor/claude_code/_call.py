"""``drive``'s default model call: Claude Code in print mode.

It runs ``claude -p`` with no tools, MCP servers, skills or slash commands, the
packaged instructions as the whole system prompt, and the output schema for
structured output, and maps the ``--output-format json`` envelope onto the
call's contract: ``{"records": [...], "usage": {...}}`` on stdout.

It runs under a config directory of its own (``CLAUDE_CONFIG_DIR``), logged in
once, so the user's instructions, settings, skills and connectors don't reach
the call, and in an empty working directory, so no instruction file is found
from it.
"""

import json
import os
import pydantic
import re
import tempfile
from .. import _process
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path

CLAUDE = 'claude'
"""Claude Code's command name."""

MODEL = 'sonnet'

CONFIG_DIR_VARIABLE = 'SUPERCOMPACTOR_CLAUDE_CONFIG_DIR'
"""The variable naming the call's config directory, if not the default."""

_ACCOUNT_PATTERN = re.compile(
    r'rate.?limit|usage limit|quota|credit balance|overloaded|authenticat'
    r'|unauthori[sz]ed|api key|/login|oauth|\b(401|403|429|529)\b',
    re.IGNORECASE,
)
"""What an error's text says when the failure is the account's, or the
service's, so every subject backs off together."""

_ERROR_CHARS = 500
"""How much of a failure's output its error keeps, from the end."""


class CallError(Exception):
    """The call failed."""

    def __init__(self, message: str) -> None:
        super().__init__(message)
        self.account = bool(_ACCOUNT_PATTERN.search(message))
        """Whether the failure is the account's, such as authentication, quota
        or a rate limit."""


def find_config_dir() -> Path:
    """The call's config directory: ``$SUPERCOMPACTOR_CLAUDE_CONFIG_DIR``, or
    else ``supercompactor/claude`` in the user's config directory."""
    variable = os.environ.get(CONFIG_DIR_VARIABLE)
    base = Path(os.environ.get('XDG_CONFIG_HOME') or Path.home() / '.config')
    return Path(variable) if variable else base / 'supercompactor' / 'claude'


@dataclass(frozen=True)
class CallOptions:
    instructions: Path
    schema: Path
    model: str = MODEL
    claude: str = CLAUDE
    config_dir: Path | None = None
    """``CLAUDE_CONFIG_DIR`` for the call; by default, :func:`find_config_dir`."""


class _Usage(pydantic.BaseModel):
    model_config = pydantic.ConfigDict(extra='ignore', frozen=True)

    input_tokens: int | None = None
    cache_read_input_tokens: int | None = None
    cache_creation_input_tokens: int | None = None
    output_tokens: int | None = None


class _Envelope(pydantic.BaseModel):
    """What ``claude -p --output-format json`` prints, as far as this reads it."""

    model_config = pydantic.ConfigDict(extra='ignore', frozen=True)

    is_error: bool = False
    result: str | None = None
    structured_output: dict[str, object] | None = None
    usage: _Usage | None = None


def make_command(options: CallOptions, schema: str) -> list[str]:
    return [
        options.claude,
        '-p',
        '--model',
        options.model,
        '--tools',
        '',
        '--strict-mcp-config',
        '--disable-slash-commands',
        '--system-prompt-file',
        str(options.instructions),
        '--json-schema',
        schema,
        '--output-format',
        'json',
        '--no-session-persistence',
    ]


def _shorten(output: bytes) -> str:
    return output.decode('utf-8', errors='replace').strip()[-_ERROR_CHARS:]


def _parse_output(envelope: _Envelope) -> dict[str, object]:
    """The model's output, from the envelope's structured output or else its
    result text.

    Raises:
        CallError: There is none.
    """
    output = envelope.structured_output
    if output is None and envelope.result is not None:
        try:
            parsed = json.loads(envelope.result)
        except ValueError as error:
            raise CallError(
                f'the reply isn\'t JSON: {envelope.result[-_ERROR_CHARS:]}'
            ) from error
        output = parsed if isinstance(parsed, dict) else None
    if output is None:
        raise CallError('the reply holds no JSON object')
    return output


def to_reply(stdout: bytes) -> dict[str, object]:
    """The call's reply from Claude Code's envelope: the model's output, with
    the usage under the contract's names.

    Raises:
        CallError: The envelope is an error, or holds no output.
    """
    try:
        envelope = _Envelope.model_validate_json(stdout)
    except pydantic.ValidationError as error:
        raise CallError(f'claude printed no result: {_shorten(stdout)}') from error
    if envelope.is_error:
        raise CallError(f'claude failed: {envelope.result}')
    usage = envelope.usage
    return {
        **_parse_output(envelope),
        'usage': (
            {
                'input': usage.input_tokens,
                'cache_read': usage.cache_read_input_tokens,
                'cache_write': usage.cache_creation_input_tokens,
                'output': usage.output_tokens,
            }
            if usage is not None
            else None
        ),
    }


async def _run(
    command: Sequence[str], prompt: bytes, config_dir: Path
) -> tuple[int, bytes, bytes]:
    """Run Claude Code in an empty working directory, under ``config_dir``."""
    with tempfile.TemporaryDirectory(prefix='supercompactor-call-') as directory:
        result = await _process.communicate(
            command,
            prompt,
            cwd=Path(directory),
            env={**os.environ, 'CLAUDE_CONFIG_DIR': str(config_dir)},
        )
    return result


async def call(options: CallOptions, prompt: bytes) -> dict[str, object]:
    """Run one call with ``prompt``, and return its reply.

    Raises:
        CallError: The call failed.
        OSError: Claude Code couldn't be started.
    """
    schema = options.schema.read_text(encoding='utf-8')
    status, stdout, stderr = await _run(
        make_command(options, schema),
        prompt,
        options.config_dir or find_config_dir(),
    )
    if status != 0 and not stdout.strip():
        raise CallError(f'claude exited {status}: {_shorten(stderr)}')
    return to_reply(stdout)
