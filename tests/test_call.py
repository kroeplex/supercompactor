import asyncio
import json
import os
import pytest
import sys
from pathlib import Path
from supercompactor import _call
from tests._records import make_model_record

FAKE_MODEL = Path(__file__).parent / '_fake_model.py'

RECORD = make_model_record('2026-12-01T12:00:01.000Z')


def _make_command(tmp_path: Path, *replies: dict[str, object]) -> list[str]:
    """The fake model's command, replying ``replies`` in turn."""
    (tmp_path / 'replies.json').write_text(json.dumps(replies))
    return [sys.executable, str(FAKE_MODEL), str(tmp_path)]


async def test_call(tmp_path: Path) -> None:
    usage = {'input': 1, 'cache_read': 2, 'cache_write': 3, 'output': 4}
    reported: dict[str, object] = {**usage, 'cost': 0.1}
    command = _make_command(
        tmp_path,
        {'output': {'records': [RECORD], 'usage': reported, 'model': 'ignored'}},
    )
    reply = await _call.call(command, 'The prompt', timeout=10)
    assert reply == _call.Reply(
        records=[_call.ModelRecord.model_validate(RECORD)],
        usage=_call.Usage.model_validate(usage),
    )
    assert (tmp_path / 'prompt-0.txt').read_text() == 'The prompt'


@pytest.mark.parametrize(
    ('reply', 'match', 'account'),
    [
        pytest.param(
            {'status': 2, 'stderr': 'it broke'}, 'exited 2: it broke', False, id='exit'
        ),
        pytest.param(
            {'status': _call.ACCOUNT_STATUS, 'stderr': 'logged out'},
            'exited 75: logged out',
            True,
            id='account',
        ),
        pytest.param({'output': '[]'}, 'no valid reply', False, id='not-an-object'),
        pytest.param(
            {'output': {'records': [{**RECORD, 'extra': 1}]}},
            'no valid reply: records.0.extra: Extra inputs are not permitted',
            False,
            id='extra-field',
        ),
        pytest.param(
            {'output': {'records': [], 'usage': {'input': 'many'}}},
            'no valid reply: usage.input',
            False,
            id='invalid-usage',
        ),
    ],
)
async def test_call__fails(
    tmp_path: Path, reply: dict[str, object], match: str, account: bool
) -> None:
    command = _make_command(tmp_path, reply)
    with pytest.raises(_call.CallError, match=match) as excinfo:
        await _call.call(command, 'The prompt', timeout=10)
    assert excinfo.value.account is account


async def test_call__times_out() -> None:
    command = [sys.executable, '-c', 'import time; time.sleep(10)']
    with pytest.raises(_call.CallError, match='timed out after 0.1s'):
        await _call.call(command, '', timeout=0.1)


async def test_call__timeout_ends_its_children(tmp_path: Path) -> None:
    pid_file = tmp_path / 'child.pid'
    script = (
        'import subprocess, sys, time\n'
        'child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])\n'
        f'open({str(pid_file)!r}, "w").write(str(child.pid))\n'
        'time.sleep(60)\n'
    )
    with pytest.raises(_call.CallError, match='timed out'):
        await _call.call([sys.executable, '-c', script], '', timeout=2)
    child = int(pid_file.read_text())
    async with asyncio.timeout(10):
        while _is_running(child):
            await asyncio.sleep(0.05)


def _is_running(pid: int) -> bool:
    try:
        os.kill(pid, 0)
        running = True
    except ProcessLookupError:
        running = False
    return running


def test_write_files(tmp_path: Path) -> None:
    files = _call.write_files(tmp_path)
    instructions = files.instructions.read_text(encoding='utf-8')
    assert '## Records' in instructions and '## Rules' in instructions
    schema = json.loads(files.schema.read_text(encoding='utf-8'))
    assert schema['additionalProperties'] is False
    record = schema['$defs']['ModelRecord']
    assert record['additionalProperties'] is False
    assert set(record['required']) == {
        'type',
        'topic',
        'title',
        'text',
        'audience',
        'last',
    }
    assert not {'time', 'subject', 'source', 'backfill', 'as_of'} & set(
        record['properties']
    )


def test_make_command() -> None:
    files = _call.Files(instructions=Path('/i.md'), schema=Path('/s.json'))
    assert _call.make_command(
        ['model', '--system={instructions}', '{schema}', '{other}'], files
    ) == ['model', '--system=/i.md', '/s.json', '{other}']
