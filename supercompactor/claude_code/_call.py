"""``drive``'s default model call: Claude Code in print mode.

It runs ``claude -p`` with no tools, MCP servers, skills or slash commands, the
packaged instructions as the whole system prompt, and the output schema for
structured output, and maps the ``--output-format json`` envelope onto the
call's contract: ``{"records": [...], "usage": {...}}`` on stdout.

It runs under a config directory of its own (``CLAUDE_CONFIG_DIR``), logged in
once, so the user's instructions, settings, skills and connectors don't reach
the call, with ``switchModelsOnFlag`` off, so a reply the model's safeguards
stop isn't run again on another model, and in an empty working directory, so
no instruction file is found from it. Claude Code's and the Anthropic API's
variables (``CLAUDECODE``, ``CLAUDE_CODE_*``, ``ANTHROPIC_*``) are left out of
its environment, so a ``drive`` started from a Claude Code session, or a key
meant for something else, doesn't change how it runs or authenticates.

A call the model's safeguards stopped is reported as such, with none of its
text, so ``drive`` never sends it again. No error carries the result's text
unless it's one of Claude Code's own temporary errors, since anything else in it
may be the model's output.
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
    r'^\s*(?:API Error: (?:401|403|429|502|503|529)\b'
    r'|API Error: (?:Connection error|.*\b(?:ECONNRESET|ECONNREFUSED|ENOTFOUND'
    r'|EAI_AGAIN|socket hang up)\b)'
    r'|Not logged in|Invalid API key|Credit balance is too low'
    r'|Claude AI usage limit reached|OAuth token (?:has expired|revoked))',
    re.MULTILINE,
)
"""How Claude Code's own error starts, on one of its lines, when the failure is
the account's or the service's, or a connection dropped: temporary, so every
subject backs off together and retries. Anything else, such as a 500, a timeout
or an unfamiliar message, isn't known to be temporary."""

_DROPPED_VARIABLES = re.compile(r'CLAUDECODE|CLAUDE_CODE_.*|ANTHROPIC_.*')
"""Variables left out of Claude Code's environment."""

_ERROR_CHARS = 500
"""How much of a failure's output its error keeps, from the end."""


_SETTINGS = json.dumps({'switchModelsOnFlag': False})
"""Settings every call runs with, over its config directory's."""

STOPPED_MESSAGE = 'the model\'s safeguards stopped the call'


class ClaudeError(Exception):
    """Claude Code's call failed."""

    def __init__(
        self, message: str, *, account: bool = False, stopped: bool = False
    ) -> None:
        super().__init__(message)
        self.account = account
        """Whether the failure is the account's, such as authentication, quota
        or a rate limit."""
        self.stopped = stopped
        """Whether the model's safeguards stopped the call."""


def _is_account(text: str) -> bool:
    """Whether Claude Code's error text says the failure is the account's."""
    return bool(_ACCOUNT_PATTERN.search(text))


def find_config_dir() -> Path:
    """The call's config directory: ``$SUPERCOMPACTOR_CLAUDE_CONFIG_DIR``, or
    else ``supercompactor/claude`` in the user's config directory."""
    variable = os.environ.get(CONFIG_DIR_VARIABLE)
    base = Path(os.environ.get('XDG_CONFIG_HOME') or Path.home() / '.config')
    return Path(variable) if variable else base / 'supercompactor' / 'claude'


@dataclass(frozen=True)
class ClaudeOptions:
    """How to run Claude Code for a call."""

    instructions: Path
    """The system prompt's file."""

    schema: Path
    """The output's JSON schema's file."""

    model: str = MODEL
    claude: str = CLAUDE
    """The Claude Code to run."""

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
    subtype: str | None = None
    stop_reason: str | None = None
    safety_stops: int | None = None
    result: str | None = None
    structured_output: dict[str, object] | None = None
    usage: _Usage | None = None


def make_claude_command(options: ClaudeOptions, schema: str) -> list[str]:
    """The ``claude -p`` command for a call, given the schema's text."""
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
        '--settings',
        _SETTINGS,
    ]


def _shorten(output: bytes) -> str:
    return output.decode('utf-8', errors='replace').strip()[-_ERROR_CHARS:]


def _parse_output(envelope: _Envelope) -> dict[str, object]:
    """The model's output, from the envelope's structured output or else its
    result text.

    Raises:
        ClaudeError: There is none.
    """
    output = envelope.structured_output
    if output is None and envelope.result is not None:
        try:
            parsed = json.loads(envelope.result)
        except ValueError as error:
            raise ClaudeError('the reply isn\'t JSON') from error
        output = parsed if isinstance(parsed, dict) else None
    if output is None:
        raise ClaudeError('the reply holds no JSON object')
    return output


def to_reply(stdout: bytes) -> dict[str, object]:
    """The call's reply from Claude Code's envelope: the model's output, with
    the usage under the contract's names.

    Raises:
        ClaudeError: The model's safeguards stopped the call, with none of its
            text; or the envelope is an error, or holds no output.
    """
    try:
        envelope = _Envelope.model_validate_json(stdout)
    except pydantic.ValidationError as error:
        raise ClaudeError(
            f'claude printed no result ({len(stdout)} bytes of output)'
        ) from error
    if (envelope.safety_stops or 0) > 0 or envelope.stop_reason == 'refusal':
        raise ClaudeError(STOPPED_MESSAGE, stopped=True)
    if envelope.is_error:
        result = (envelope.result or '').strip()
        account = _is_account(result)
        raise ClaudeError(
            f'claude failed ({envelope.subtype or 'error'})'
            + (f': {result[-_ERROR_CHARS:]}' if account else ''),
            account=account,
        )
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
            env={
                **{
                    name: value
                    for name, value in os.environ.items()
                    if not _DROPPED_VARIABLES.fullmatch(name)
                },
                'CLAUDE_CONFIG_DIR': str(config_dir),
            },
        )
    return result


async def run_claude(options: ClaudeOptions, prompt: bytes) -> dict[str, object]:
    """Run one call with ``prompt``, and return its reply.

    Raises:
        ClaudeError: The call failed: it printed an error, no valid reply, or
            exited non-zero.
        OSError: Claude Code couldn't be started.
    """
    schema = options.schema.read_text(encoding='utf-8')
    status, stdout, stderr = await _run(
        make_claude_command(options, schema),
        prompt,
        options.config_dir or find_config_dir(),
    )
    if status != 0 and not stdout.strip():
        error = _shorten(stderr)
        raise ClaudeError(
            f'claude exited {status}: {error}', account=_is_account(error)
        )
    reply = to_reply(stdout)
    if status != 0:
        raise ClaudeError(f'claude exited {status} after printing a result')
    return reply
