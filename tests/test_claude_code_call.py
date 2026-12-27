import asyncio
import io
import json
import os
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


ENV_NAMES = ['ANTHROPIC_API_KEY', 'CLAUDECODE', 'CLAUDE_CODE_ENTRYPOINT', 'KEPT']


def _write_claude(
    tmp_path: Path,
    stdout: str,
    status: int = 0,
    stderr: str = 'from stderr',
    sleep: float = 0,
) -> Path:
    """A fake ``claude`` that logs how it was run to ``run.json``, then sleeps
    for ``sleep`` seconds before printing."""
    path = tmp_path / 'claude'
    log = tmp_path / 'run.json'
    path.write_text(
        f'#!{sys.executable}\n'
        'import json, os, sys, time\n'
        'run = {\n'
        '    "argv": sys.argv[1:],\n'
        '    "config_dir": os.environ.get("CLAUDE_CONFIG_DIR"),\n'
        '    "cwd": os.getcwd(),\n'
        '    "cwd_files": os.listdir("."),\n'
        f'    "env": {{name: os.environ.get(name) for name in {ENV_NAMES!r}}},\n'
        '    "pid": os.getpid(),\n'
        '    "stdin": sys.stdin.read(),\n'
        '}\n'
        f'open({str(log)!r}, "w").write(json.dumps(run))\n'
        f'time.sleep({sleep})\n'
        f'print({stdout!r})\n'
        f'print({stderr!r}, file=sys.stderr)\n'
        f'sys.exit({status})\n'
    )
    path.chmod(0o755)
    return path


def _make_options(tmp_path: Path, claude: Path) -> claude_code.ClaudeOptions:
    instructions = tmp_path / 'instructions.md'
    instructions.write_text('Be brief.')
    schema = tmp_path / 'schema.json'
    schema.write_text('{"type": "object"}')
    return claude_code.ClaudeOptions(
        instructions=instructions,
        schema=schema,
        claude=str(claude),
        config_dir=tmp_path / 'config',
    )


async def test_run_claude(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    for name in ENV_NAMES:
        monkeypatch.setenv(name, 'set')
    claude = _write_claude(
        tmp_path, _envelope(result='', structured_output=RECORDS, usage=USAGE)
    )
    options = _make_options(tmp_path, claude)
    reply = await claude_code.run_claude(options, b'The prompt')
    assert reply == {**RECORDS, 'usage': REPLY_USAGE}
    run = json.loads((tmp_path / 'run.json').read_text())
    assert shlex.join(run.pop('argv')) == (
        "-p --model sonnet --tools '' --strict-mcp-config --disable-slash-commands"
        f' --system-prompt-file {options.instructions}'
        ' --json-schema \'{"type": "object"}\''
        ' --output-format json --no-session-persistence'
        ' --settings \'{"switchModelsOnFlag": false}\''
    )
    assert not Path(run.pop('cwd')).exists()
    del run['pid']
    assert run == {
        'config_dir': str(tmp_path / 'config'),
        'cwd_files': [],
        'env': {
            'ANTHROPIC_API_KEY': None,
            'CLAUDECODE': None,
            'CLAUDE_CODE_ENTRYPOINT': None,
            'KEPT': 'set',
        },
        'stdin': 'The prompt',
    }


@pytest.mark.parametrize(
    ('stdout', 'status', 'stderr', 'match', 'account'),
    [
        pytest.param(
            _envelope(is_error=True, result='API Error: 429 rate_limit_error'),
            1,
            '',
            r'claude failed \(success\): API Error: 429',
            True,
            id='rate-limit',
        ),
        pytest.param(
            _envelope(is_error=True, result='Not logged in · Please run /login'),
            1,
            '',
            'Please run /login',
            True,
            id='logged-out',
        ),
        pytest.param(
            _envelope(is_error=True, result='Execution error'),
            1,
            '',
            r'^claude failed \(success\)$',
            False,
            id='other-error',
        ),
        pytest.param(
            _envelope(is_error=True, result='Error: no such file: 401.txt'),
            1,
            '',
            r'^claude failed \(success\)$',
            False,
            id='bare-number',
        ),
        pytest.param(
            _envelope(
                is_error=True,
                result='Rotate the API key, then retry after the rate limit and OAuth'
                ' login. Connection error. API Error: 429',
            ),
            1,
            '',
            r'^claude failed \(success\)$',
            False,
            id='model-like-text',
        ),
        pytest.param(
            _envelope(is_error=True, result='API Error: 500 internal error'),
            1,
            '',
            r'^claude failed \(success\)$',
            False,
            id='server-error',
        ),
        pytest.param(
            _envelope(is_error=True, subtype='error_during_execution'),
            1,
            '',
            r'^claude failed \(error_during_execution\)$',
            False,
            id='no-result',
        ),
        pytest.param(
            '', 1, 'from stderr', 'claude exited 1: from stderr', False, id='no-output'
        ),
        pytest.param(
            '',
            1,
            'API Error: 529 overloaded_error',
            'claude exited 1: API Error: 529',
            True,
            id='no-output-overloaded',
        ),
        pytest.param(
            _envelope(structured_output=RECORDS),
            1,
            'rate limit',
            'claude exited 1 after printing a result',
            False,
            id='result-then-exit',
        ),
        pytest.param(
            'oops',
            0,
            '',
            r'^claude printed no result \(\d+ bytes of output\)$',
            False,
            id='garbled',
        ),
        pytest.param(
            _envelope(result='I think there is nothing to record.'),
            0,
            '',
            r'^the reply isn\'t JSON$',
            False,
            id='prose',
        ),
        pytest.param(
            _envelope(result='No rate limit, quota or 429 here.'),
            0,
            'usage limit',
            'the reply isn\'t JSON',
            False,
            id='prose-mentions-limits',
        ),
        pytest.param(
            _envelope(result='[]'), 0, '', 'no JSON object', False, id='array'
        ),
        pytest.param(
            '',
            1,
            'API Error: Connection error. ECONNRESET',
            'Connection error',
            True,
            id='dropped-connection',
        ),
        pytest.param(
            _envelope(is_error=True, result='API Error: 503 unavailable'),
            1,
            '',
            'API Error: 503',
            True,
            id='unavailable',
        ),
    ],
)
async def test_run_claude__fails(
    tmp_path: Path,
    *,
    stdout: str,
    status: int,
    stderr: str,
    match: str,
    account: bool,
) -> None:
    claude = _write_claude(tmp_path, stdout, status, stderr)
    options = _make_options(tmp_path, claude)
    with pytest.raises(claude_code.ClaudeError, match=match) as excinfo:
        await claude_code.run_claude(options, b'The prompt')
    assert excinfo.value.account is account


async def test_main__call_stops_on_sigterm(tmp_path: Path) -> None:
    claude = _write_claude(tmp_path, _envelope(structured_output=RECORDS), sleep=60)
    options = _make_options(tmp_path, claude)
    wrapper = await asyncio.create_subprocess_exec(
        *[sys.executable, '-m', 'supercompactor'],
        *_make_call_args(tmp_path, options),
        stdin=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
    )
    assert wrapper.stdin is not None
    wrapper.stdin.write(b'The prompt')
    wrapper.stdin.close()
    log = tmp_path / 'run.json'
    async with asyncio.timeout(10):
        while not log.exists() or not log.read_text():
            await asyncio.sleep(0.05)
    run = json.loads(log.read_text())
    wrapper.terminate()
    _, stderr = await asyncio.wait_for(wrapper.communicate(), 10)
    assert wrapper.returncode == 1
    assert b'stopped by a signal' in stderr
    with pytest.raises(ProcessLookupError):
        os.kill(run['pid'], 0)
    assert not Path(run['cwd']).exists()


@pytest.mark.parametrize(
    'fields',
    [
        pytest.param({'safety_stops': 1}, id='safety-stops'),
        pytest.param({'stop_reason': 'refusal'}, id='stop-reason'),
        pytest.param({'safety_stops': 2, 'is_error': True}, id='error'),
    ],
)
async def test_run_claude__stopped(tmp_path: Path, fields: dict[str, object]) -> None:
    stdout = _envelope(result='The stopped text', structured_output=RECORDS, **fields)
    claude = _write_claude(tmp_path, stdout)
    with pytest.raises(claude_code.ClaudeError) as excinfo:
        await claude_code.run_claude(_make_options(tmp_path, claude), b'The prompt')
    assert (str(excinfo.value), excinfo.value.stopped) == (
        'the model\'s safeguards stopped the call',
        True,
    )


def test_to_reply__reads_the_result_text() -> None:
    stdout = _envelope(result=json.dumps(RECORDS)).encode()
    assert claude_code.to_reply(stdout) == {**RECORDS, 'usage': None}


def test_find_config_dir(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    monkeypatch.delenv(claude_code.CONFIG_DIR_VARIABLE, raising=False)
    monkeypatch.setenv('XDG_CONFIG_HOME', str(tmp_path))
    assert claude_code.find_config_dir() == tmp_path / 'supercompactor' / 'claude'
    monkeypatch.setenv(claude_code.CONFIG_DIR_VARIABLE, str(tmp_path / 'other'))
    assert claude_code.find_config_dir() == tmp_path / 'other'


def _make_call_args(tmp_path: Path, options: claude_code.ClaudeOptions) -> list[str]:
    """``claude-code call``'s arguments for ``options``."""
    return [
        'claude-code',
        'call',
        '--instructions',
        str(options.instructions),
        '--schema',
        str(options.schema),
        '--claude',
        options.claude,
        '--config-dir',
        str(tmp_path / 'config'),
    ]


def _run_call_command(
    mocker: pytest_mock.MockerFixture, tmp_path: Path, claude: Path
) -> None:
    options = _make_options(tmp_path, claude)
    stdin = io.TextIOWrapper(io.BytesIO(b'The prompt'))
    mocker.patch.object(sys, 'stdin', stdin)
    _cli.main(_make_call_args(tmp_path, options))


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
    assert (result in capsys.readouterr().err) is (status == 75)


def test_main__call_stopped(
    capsys: pytest.CaptureFixture[str],
    mocker: pytest_mock.MockerFixture,
    tmp_path: Path,
) -> None:
    stdout = _envelope(stop_reason='refusal', result='The stopped text')
    claude = _write_claude(tmp_path, stdout)
    with pytest.raises(SystemExit) as excinfo:
        _run_call_command(mocker, tmp_path, claude)
    assert excinfo.value.code == 77
    assert 'The stopped text' not in capsys.readouterr().err


def test_to_reply__reads_a_null_safety_stops() -> None:
    stdout = _envelope(structured_output=RECORDS, safety_stops=None, stop_reason=None)
    assert claude_code.to_reply(stdout.encode()) == {**RECORDS, 'usage': None}
