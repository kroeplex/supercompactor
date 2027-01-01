import json
import pytest
import subprocess
from pathlib import Path
from supercompactor import GitStore
from tests import _written
from tests._records import make_record

_ASK = make_record(type='needs_user', action='Say when.')


async def test_describe_changes(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record()])
    before = _written.read_refs(store_dir)
    await store.append([_ASK, make_record(subject='beta')])
    changes = _written.describe_changes(store_dir, before)
    for record in (_ASK, make_record(subject='beta')):
        line = changes.pop(f'records of {record.subject}/log.jsonl')
        assert json.loads(line) == json.loads(record.to_json())
    assert changes == {
        'commits': 'alpha: needs_user release_notes\nbeta: summary release_notes',
        'asks on refs/needs/main': 'alpha: needs_user release_notes',
        'refs': ('HEAD moved on\nrefs/heads/main moved on\nrefs/needs/main is new'),
        'number of commits': '1',
        'files that differ from the last commit': '',
        'locks left': '',
    }


async def test_describe_changes__is_the_same_with_any_git_config(
    tmp_path: Path, store_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record()])
    before = _written.read_refs(store_dir)
    await store.append([_ASK])
    (store_dir / 'alpha' / 'log.jsonl.tmp').touch()
    changes = _written.describe_changes(store_dir, before)
    assert '?? alpha/log.jsonl.tmp' in changes.values()
    config, ignored = tmp_path / 'gitconfig', tmp_path / 'ignored'
    ignored.write_text('*.tmp\n')
    config.write_text(
        '[color]\nui = always\n'
        '[diff]\nexternal = true\nnoprefix = true\n'
        '[log]\nshowSignature = true\n'
        '[status]\nshort = true\nbranch = true\n'
        f'[core]\nexcludesFile = {ignored}\n'
    )
    monkeypatch.setenv('GIT_CONFIG_GLOBAL', str(config))
    assert _written.describe_changes(store_dir, before) == changes


@pytest.mark.parametrize(
    ('damage', 'part', 'line'),
    [
        (
            'log=$(cat alpha/log.jsonl); printf %s "$log" > alpha/log.jsonl\n'
            'git commit -q --all --amend --no-edit',
            'records of alpha/log.jsonl',
            '\\ No newline at end of file',
        ),
        (
            'git rm -q beta/log.jsonl; git commit -q -m x',
            'records of beta/log.jsonl',
            'a record was removed',
        ),
        (
            'echo {} >> alpha/log.jsonl',
            'files that differ from the last commit',
            ' M alpha/log.jsonl',
        ),
        (
            'ask=$(git log -1 --format=%s refs/needs/main)\n'
            'git update-ref refs/needs/main "$(\n'
            '    git commit-tree -p refs/needs/main -m "$ask" \\\n'
            '        -m "Commit: $(git rev-list --max-parents=0 HEAD)" \\\n'
            '        "$(git mktree < /dev/null)"\n'
            ')"',
            'asks on refs/needs/main',
            'alpha: needs_user release_notes, which the commit it names lacks',
        ),
        (
            'git update-ref refs/needs/other refs/needs/main',
            'refs',
            'refs/needs/other is new',
        ),
        ('git update-ref -d refs/needs/main', 'refs', 'refs/needs/main is gone'),
        (
            'git commit -q --amend -m x',
            'refs',
            'refs/heads/main was rewritten',
        ),
        (
            'git commit -q --allow-empty --allow-empty-message -m ""',
            'number of commits',
            '1',
        ),
        ('touch .git/refs/heads/main.lock', 'locks left', 'refs/heads/main.lock'),
    ],
)
async def test_describe_changes__shows_damage(
    store_dir: Path, damage: str, part: str, line: str
) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record(subject='beta')])
    await store.append([_ASK])
    before = _written.read_refs(store_dir)
    assert line not in _written.describe_changes(store_dir, before).values()
    subprocess.run(['sh', '-euc', damage], check=True, cwd=store_dir)
    after = _written.describe_changes(store_dir, before)
    assert line in after[part].split('\n')
