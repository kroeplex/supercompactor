"""The model call ``drive`` makes for each window, and what it returns.

The call is a command, given as an argument list, so the driver depends on no
one host or auth scheme. Its contract:

- **Input:** the prompt on stdin. In each argument, ``{instructions}`` and
  ``{schema}`` become the paths of the instructions and of the output's JSON
  schema.
- **Output:** on stdout, a JSON object ``{"records": [...]}``, optionally with
  ``usage``, the tokens the call took, for the driver to log.
- **Failure:** any exit but 0. :data:`ACCOUNT_STATUS` says the failure is the
  account's, such as authentication, quota or a rate limit, so every subject
  backs off together.
"""

import asyncio
import contextlib
import importlib.resources
import json
import pydantic
import tempfile
from . import _process
from . import _record
from collections.abc import Iterator
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path

ACCOUNT_STATUS = 75
"""The exit status of a call that failed for the account's reasons, such as
authentication, quota or a rate limit: ``EX_TEMPFAIL``."""

STOPPED_STATUS = 77
"""The exit status of a call the model's safeguards stopped: ``EX_NOPERM``."""

INSTRUCTIONS = 'instructions.md'
"""The packaged instructions, holding the brief's Records and Rules."""

_ERROR_CHARS = 500
"""How much of a failed call's output its error keeps, from the end."""


class CallError(Exception):
    """A call failed, or returned what isn't a valid batch."""

    def __init__(
        self,
        message: str,
        *,
        account: bool = False,
        stopped: bool = False,
        invalid: bool = False,
    ) -> None:
        super().__init__(message)
        self.account = account
        """Whether the failure is the account's or the service's, or a dropped
        connection: temporary, so every subject backs off and retries."""
        self.stopped = stopped
        """Whether the model's safeguards stopped the call, so it's never sent
        again."""
        self.invalid = invalid
        """Whether the call completed and returned a batch that isn't valid."""


class ModelRecord(pydantic.BaseModel):
    """A record as the model returns it: the fields that are its to judge.

    The schema is kept to plain types, so a host's structured output takes it;
    the driver validates the record it makes from this one in full.
    """

    model_config = pydantic.ConfigDict(extra='forbid', frozen=True)

    type: _record.ModelRecordType
    topic: str
    title: str
    text: str
    audience: str
    last: str
    """The timestamp of the last message the record covers, as the window
    printed it."""

    links: list[str] = pydantic.Field(default_factory=list)
    continues: str | None = None
    related: list[str] = pydantic.Field(default_factory=list)
    status: str | None = None
    proposed_type: str | None = None
    action: str | None = None
    blocking: bool | None = None
    refused: str | None = None


class ModelOutput(pydantic.BaseModel):
    """What the model returns: the window's records, often none."""

    model_config = pydantic.ConfigDict(extra='forbid', frozen=True)

    records: list[ModelRecord]


class Usage(pydantic.BaseModel):
    """The tokens a call took, as far as the command reports them."""

    model_config = pydantic.ConfigDict(extra='ignore', frozen=True)

    input: int | None = None
    """Input tokens neither read from nor written to a cache."""

    cache_read: int | None = None
    cache_write: int | None = None
    output: int | None = None


class Reply(pydantic.BaseModel):
    """A call's stdout: the model's output, and the usage if reported."""

    model_config = pydantic.ConfigDict(extra='ignore', frozen=True)

    records: list[ModelRecord]
    usage: Usage | None = None


@dataclass(frozen=True)
class Files:
    """The files a call's arguments name."""

    instructions: Path
    schema: Path


@contextlib.contextmanager
def written_files() -> Iterator[Files]:
    """The instructions and the output schema, written for one call into a
    temporary directory of its own and removed after it.

    A long-running process writes them per call, since the system may clean
    out a temporary directory whose files go unchanged for days.
    """
    with tempfile.TemporaryDirectory(prefix='supercompactor-call-') as name:
        directory = Path(name)
        files = Files(
            instructions=directory / INSTRUCTIONS,
            schema=directory / 'schema.json',
        )
        text = importlib.resources.files(__package__).joinpath(INSTRUCTIONS).read_text()
        files.instructions.write_text(text, encoding='utf-8')
        schema = ModelOutput.model_json_schema()
        files.schema.write_text(json.dumps(schema, indent=2), encoding='utf-8')
        yield files


def make_command(template: Sequence[str], files: Files) -> list[str]:
    """The command to run, with each argument's placeholders filled in."""
    return [
        argument.replace('{instructions}', str(files.instructions)).replace(
            '{schema}', str(files.schema)
        )
        for argument in template
    ]


def _describe_failure(status: int, stderr: bytes) -> str:
    """A failed call's error: its exit status and the end of its stderr, never
    its stdout, which may hold the model's output."""
    tail = stderr.decode('utf-8', errors='replace')[-_ERROR_CHARS:].strip()
    return f'the call exited {status}' + (f': {tail}' if tail else '')


def _parse_reply(stdout: bytes) -> Reply:
    """A call's stdout as a reply.

    Raises:
        CallError: It isn't one.
    """
    try:
        reply = Reply.model_validate_json(stdout)
    except pydantic.ValidationError as error:
        raise CallError(
            f'the call printed no valid reply: {_record.describe_errors(error)}'
        ) from error
    return reply


async def call(command: Sequence[str], prompt: str, timeout: float) -> Reply:
    """Run the call once, with the prompt on stdin, in a process group of its
    own, so a call that's ended, as on a timeout, ends with its children.

    Raises:
        CallError: It exited non-zero, timed out, or printed no valid reply.
        OSError: It couldn't be started.
    """
    try:
        async with asyncio.timeout(timeout):
            status, stdout, stderr = await _process.communicate(
                command, prompt.encode(), new_session=True
            )
    except TimeoutError as error:
        raise CallError(f'the call timed out after {timeout:g}s') from error
    if status == STOPPED_STATUS:
        raise CallError('the model\'s safeguards stopped the call', stopped=True)
    if status != 0:
        raise CallError(
            _describe_failure(status, stderr),
            account=status == ACCOUNT_STATUS,
        )
    return _parse_reply(stdout)
