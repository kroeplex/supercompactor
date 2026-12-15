import io
import json
import pytest
import pytest_mock
import shlex
import sys
from pathlib import Path
from supercompactor import _cli
from supercompactor import claude_code

RECORDS = {'records': [{'type': 'summary', 'topic': 'deploy'}]}

USAGE = {
    'input_tokens': 12,
    'cache_creation_input_tokens': 3400,
    'cache_read_input_tokens': 0,
    'output_tokens': 56,
    'service_tier': 'standard',
}

REPLY_USAGE = {'input': 12, 'cache_read': 0, 'cache_write': 3400, 'output': 56}


def _envelope(**fields: object) -> str:
    """What ``claude -p --output-format json`` prints."""
    return json.dumps(
        {'type': 'result', 'subtype': 'success', 'is_error': False, **fields}
    )


def _write_claude(tmp_path: Path, stdout: str, status: int = 0) -> Path:
    """A fake ``claude`` that logs how it was run to ``run.json``."""
    path = tmp_path / 'claude'
    log = tmp_path / 'run.json'
    path.write_text(
        f'#!{sys.executable}\n'
        'import json, os, sys\n'
        'run = {\n'
        '    "argv": sys.argv[1:],\n'
        '    "config_dir": os.environ.get("CLAUDE_CONFIG_DIR"),\n'
        '    "cwd_files": os.listdir("."),\n'
        '    "stdin": sys.stdin.read(),\n'
        '}\n'
        f'open({str(log)!r}, "w").write(json.dumps(run))\n'
        f'print({stdout!r})\n'
        'print("from stderr", file=sys.stderr)\n'
        f'sys.exit({status})\n'
    )
    path.chmod(0o755)
    return path


def _make_options(tmp_path: Path, claude: Path) -> claude_code.CallOptions:
    instructions = tmp_path / 'instructions.md'
    instructions.write_text('Be brief.')
    schema = tmp_path / 'schema.json'
    schema.write_text('{"type": "object"}')
    return claude_code.CallOptions(
        instructions=instructions,
        schema=schema,
        claude=str(claude),
        config_dir=tmp_path / 'config',
    )


async def test_call(tmp_path: Path) -> None:
    claude = _write_claude(
        tmp_path, _envelope(result='', structured_output=RECORDS, usage=USAGE)
    )
    options = _make_options(tmp_path, claude)
    reply = await claude_code.call(options, b'The prompt')
    assert reply == {**RECORDS, 'usage': REPLY_USAGE}
    run = json.loads((tmp_path / 'run.json').read_text())
    assert shlex.join(run.pop('argv')) == (
        "-p --model sonnet --tools '' --strict-mcp-config --disable-slash-commands"
        f' --system-prompt-file {options.instructions}'
        ' --json-schema \'{"type": "object"}\''
        ' --output-format json --no-session-persistence'
    )
    assert run == {
        'config_dir': str(tmp_path / 'config'),
        'cwd_files': [],
        'stdin': 'The prompt',
    }


@pytest.mark.parametrize(
    ('stdout', 'status', 'match', 'account'),
    [
        pytest.param(
            _envelope(is_error=True, result='API Error: 429 rate_limit_error'),
            1,
            'claude failed: API Error: 429',
            True,
            id='rate-limit',
        ),
        pytest.param(
            _envelope(is_error=True, result='Not logged in · Please run /login'),
            1,
            'Please run /login',
            True,
            id='logged-out',
        ),
        pytest.param(
            _envelope(is_error=True, result='Execution error'),
            1,
            'Execution error',
            False,
            id='other-error',
        ),
        pytest.param('', 1, 'claude exited 1: from stderr', False, id='no-output'),
        pytest.param('oops', 0, 'claude printed no result: oops', False, id='garbled'),
        pytest.param(
            _envelope(result='I think there is nothing to record.'),
            0,
            'the reply isn\'t JSON: I think',
            False,
            id='prose',
        ),
        pytest.param(_envelope(result='[]'), 0, 'no JSON object', False, id='array'),
    ],
)
async def test_call__fails(
    tmp_path: Path, stdout: str, status: int, match: str, account: bool
) -> None:
    options = _make_options(tmp_path, _write_claude(tmp_path, stdout, status))
    with pytest.raises(claude_code.CallError, match=match) as excinfo:
        await claude_code.call(options, b'The prompt')
    assert excinfo.value.account is account


def test_to_reply__reads_the_result_text() -> None:
    stdout = _envelope(result=json.dumps(RECORDS)).encode()
    assert claude_code.to_reply(stdout) == {**RECORDS, 'usage': None}


def test_find_config_dir(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    monkeypatch.delenv(claude_code.CONFIG_DIR_VARIABLE, raising=False)
    monkeypatch.setenv('XDG_CONFIG_HOME', str(tmp_path))
    assert claude_code.find_config_dir() == tmp_path / 'supercompactor' / 'claude'
    monkeypatch.setenv(claude_code.CONFIG_DIR_VARIABLE, str(tmp_path / 'other'))
    assert claude_code.find_config_dir() == tmp_path / 'other'


def _run_call_command(
    mocker: pytest_mock.MockerFixture, tmp_path: Path, claude: Path
) -> None:
    options = _make_options(tmp_path, claude)
    stdin = io.TextIOWrapper(io.BytesIO(b'The prompt'))
    mocker.patch.object(sys, 'stdin', stdin)
    _cli.main(
        [
            'claude-code',
            'call',
            '--instructions',
            str(options.instructions),
            '--schema',
            str(options.schema),
            '--claude',
            str(claude),
            '--config-dir',
            str(tmp_path / 'config'),
        ],
    )


def test_main__call(
    capsys: pytest.CaptureFixture[str],
    mocker: pytest_mock.MockerFixture,
    tmp_path: Path,
) -> None:
    claude = _write_claude(tmp_path, _envelope(structured_output=RECORDS))
    _run_call_command(mocker, tmp_path, claude)
    assert json.loads(capsys.readouterr().out) == {**RECORDS, 'usage': None}


@pytest.mark.parametrize(
    ('result', 'status'),
    [
        pytest.param('Credit balance is too low', 75, id='account'),
        pytest.param('Execution error', 1, id='other'),
    ],
)
def test_main__call_fails(
    capsys: pytest.CaptureFixture[str],
    mocker: pytest_mock.MockerFixture,
    tmp_path: Path,
    result: str,
    status: int,
) -> None:
    claude = _write_claude(tmp_path, _envelope(is_error=True, result=result), 1)
    with pytest.raises(SystemExit) as excinfo:
        _run_call_command(mocker, tmp_path, claude)
    assert excinfo.value.code == status
    assert result in capsys.readouterr().err
