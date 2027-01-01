import asyncio
import json
import os
import pytest
import shutil
import subprocess
import sys
import time
from pathlib import Path
from supercompactor import NEEDS_PREFIX
from supercompactor import GitStore
from supercompactor import StoreError
from tests._records import make_record

NEEDS_REF = f'{NEEDS_PREFIX}main'
"""The asks of a store that ``GitStore.init`` made, writing ``main``."""


def _git(store_dir: Path, *args: str) -> str:
    return subprocess.run(
        ['git', '-C', str(store_dir), *args],
        check=True,
        capture_output=True,
        text=True,
    ).stdout


async def test_GitStore__read__empty_store(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
    assert await store.read() == []
    assert await store.subjects() == []
    assert await store.records('alpha') == []


async def test_GitStore__append__one_commit_per_batch(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
    cursor = await store.append(
        [make_record(), make_record(subject='beta', topic='triage')],
    )
    assert _git(store_dir, 'rev-parse', 'HEAD').strip() == cursor
    assert _git(store_dir, 'log', '--format=%s').splitlines() == [
        'alpha: summary release_notes; beta: summary triage',
    ]
    assert await store.subjects() == ['alpha', 'beta']
    assert (store_dir / 'alpha' / 'log.jsonl').read_text() == (
        make_record().to_json() + '\n'
    )


async def test_GitStore__read__since_a_cursor(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
    first = await store.append([make_record(text='One.')])
    second = await store.append(
        [make_record(text='Two.'), make_record(subject='beta', text='Three.')],
    )
    third = await store.append([make_record(text='Four.')])

    everything = await store.read()
    assert [entry.record['text'] for entry in everything] == [
        'One.',
        'Two.',
        'Three.',
        'Four.',
    ]
    assert [entry.cursor for entry in everything] == [first, second, second, third]
    assert [entry.record['text'] for entry in await store.read(first)] == [
        'Two.',
        'Three.',
        'Four.',
    ]
    assert await store.read(third) == []


async def test_GitStore__read__ignores_other_files(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
    cursor = await store.append([make_record()])
    (store_dir / 'README.md').write_text('notes\n')
    _git(store_dir, 'add', 'README.md')
    _git(store_dir, 'commit', '-q', '-m', 'Add a README')
    assert await store.read(cursor) == []
    assert len(await store.read()) == 1


@pytest.mark.parametrize('records', [0, 1])
async def test_GitStore__read__rejects_an_unknown_cursor(
    store_dir: Path,
    records: int,
) -> None:
    store = await GitStore.init(store_dir)
    if records:
        await store.append([make_record()])
    with pytest.raises(StoreError, match='not a commit'):
        await store.read('0' * 40)


async def test_GitStore__read__rejects_a_rewritten_log(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record()])
    (store_dir / 'alpha' / 'log.jsonl').write_text(
        make_record(text='Rewritten.').to_json() + '\n',
    )
    _git(store_dir, 'commit', '-q', '-am', 'Rewrite')
    with pytest.raises(StoreError, match='append-only'):
        await store.read()


async def test_GitStore__append__discards_a_crashed_writer_s_partial_line(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record(text='One.')])
    with open(store_dir / 'alpha' / 'log.jsonl', 'a', encoding='utf-8') as file:
        file.write('{"time": "2026-12-01T')
    (store_dir / 'beta').mkdir()
    (store_dir / 'beta' / 'log.jsonl').write_text('{"partial')

    await store.append(
        [make_record(text='Two.'), make_record(subject='beta', text='Three.')],
    )

    assert [record['text'] for record in await store.records('alpha')] == [
        'One.',
        'Two.',
    ]
    assert [record['text'] for record in await store.records('beta')] == ['Three.']
    assert _git(store_dir, 'status', '--porcelain') == ''


async def test_GitStore__append__concurrent_writers(store_dir: Path) -> None:
    await GitStore.init(store_dir)
    subjects = [f'subject{i}' for i in range(8)]
    await asyncio.gather(
        *(
            GitStore(store_dir).append([make_record(subject=subject)])
            for subject in subjects
        ),
    )
    assert await GitStore(store_dir).subjects() == sorted(subjects)
    assert len(_git(store_dir, 'log', '--format=%H').splitlines()) == len(subjects)


async def test_GitStore__records__as_committed(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record(priority='high')])
    assert await store.records('alpha') == [
        json.loads(make_record(priority='high').to_json()),
    ]


@pytest.mark.parametrize('separator', ['\u2028', '\u2029', '\x85'])
async def test_GitStore__read__unicode_line_separators(
    store_dir: Path,
    separator: str,
) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record(text=f'One{separator}two.')])
    assert [entry.record['text'] for entry in await store.read()] == [
        f'One{separator}two.',
    ]
    assert [record['text'] for record in await store.records('alpha')] == [
        f'One{separator}two.',
    ]


async def test_GitStore__read__a_corrupt_line(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
    (store_dir / 'alpha').mkdir()
    (store_dir / 'alpha' / 'log.jsonl').write_text('{"not json\n')
    _git(store_dir, 'add', '.')
    _git(store_dir, 'commit', '-q', '-m', 'Corrupt')
    with pytest.raises(StoreError, match="isn't JSON"):
        await store.read()
    with pytest.raises(StoreError, match="isn't JSON"):
        await store.records('alpha')


async def test_GitStore__append__not_a_store_inside_another_repo(
    tmp_path: Path,
) -> None:
    _git(tmp_path, 'init', '-q')
    with pytest.raises(StoreError, match='not a store'):
        await GitStore(tmp_path / 'store').append([make_record()])
    assert _git(tmp_path, 'status', '--porcelain', '--untracked-files=all') == ''


async def test_GitStore__append__ignores_git_dir_in_the_environment(
    tmp_path: Path,
    store_dir: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    other = tmp_path / 'other'
    other.mkdir()
    _git(other, 'init', '-q')
    store = await GitStore.init(store_dir)
    monkeypatch.setenv('GIT_DIR', str(other / '.git'))
    monkeypatch.setenv('GIT_WORK_TREE', str(other))
    await store.append([make_record(type='needs_user')])
    monkeypatch.delenv('GIT_DIR')
    monkeypatch.delenv('GIT_WORK_TREE')
    assert _git(other, 'for-each-ref') == ''
    assert len(await store.read()) == 1


async def test_GitStore__despite_the_user_s_git_config(
    tmp_path: Path,
    store_dir: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    excludes = tmp_path / 'excludes'
    excludes.write_text('alpha/\n')
    settings = {'log.showRoot': 'false', 'core.excludesFile': str(excludes)}
    monkeypatch.setenv('GIT_CONFIG_COUNT', str(len(settings)))
    for i, (key, value) in enumerate(settings.items()):
        monkeypatch.setenv(f'GIT_CONFIG_KEY_{i}', key)
        monkeypatch.setenv(f'GIT_CONFIG_VALUE_{i}', value)
    store = await GitStore.init(store_dir)
    await store.append([make_record(text='One.')])
    with open(store_dir / 'alpha' / 'log.jsonl', 'a', encoding='utf-8') as file:
        file.write('{"partial')
    await store.append([make_record(text='Two.')])
    assert [entry.record['text'] for entry in await store.read()] == ['One.', 'Two.']


async def test_GitStore__runs_no_hook(
    store_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Neither the user's hooks, in a directory or in git's config, nor the store's
    own."""
    hooks = tmp_path / 'hooks'
    hooks.mkdir()
    ran = tmp_path / 'ran'
    settings = [f'[core]\n\thooksPath = {hooks}\n']
    for event in (
        'pre-commit',
        'prepare-commit-msg',
        'commit-msg',
        'post-commit',
        'post-index-change',
        'reference-transaction',
    ):
        hook = hooks / event
        hook.write_text(f'#!/bin/sh\necho {event} >> "{ran}"\nexit 1\n')
        hook.chmod(0o755)
        settings.append(
            f'[hook "my-{event}"]\n\tevent = {event}\n\tcommand = "{hook}"\n'
        )
    config = tmp_path / 'gitconfig'
    config.write_text(''.join(settings))

    monkeypatch.setenv('GIT_CONFIG_GLOBAL', str(config))
    store = await GitStore.init(store_dir)
    await store.append([make_record(type='needs_user')])
    monkeypatch.setenv('GIT_CONFIG_GLOBAL', '/dev/null')
    shutil.copytree(hooks, store_dir / '.git' / 'hooks', dirs_exist_ok=True)
    await store.append([make_record()])

    assert not ran.exists()
    assert len(await store.read()) == 2


async def test_GitStore__append__refuses_a_log_without_a_final_newline(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    (store_dir / 'alpha').mkdir()
    (store_dir / 'alpha' / 'log.jsonl').write_text(make_record().to_json())
    _git(store_dir, 'add', '.')
    _git(store_dir, 'commit', '-q', '-m', 'No newline')
    with pytest.raises(StoreError, match='newline'):
        await store.append([make_record()])
    assert len(await store.read()) == 1


async def test_GitStore__append__commits_batches_waiting_together(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    first, second, third = await asyncio.gather(
        store.append([make_record(text='One.')]),
        store.append([make_record(text='Two.'), make_record(subject='beta')]),
        store.append([make_record(text='Three.')]),
    )
    assert first != second == third
    assert _git(store_dir, 'log', '--format=%s').splitlines() == [
        'alpha: summary release_notes; beta: summary release_notes;'
        ' alpha: summary release_notes',
        'alpha: summary release_notes',
    ]
    assert [entry.record['text'] for entry in await store.read(first)] == [
        'Two.',
        'Three.',
        make_record().text,
    ]


async def test_GitStore__append__fails_only_the_batch_it_can_t_append(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    (store_dir / 'beta').mkdir()
    (store_dir / 'beta' / 'log.jsonl').write_text(make_record(subject='beta').to_json())
    _git(store_dir, 'add', '.')
    _git(store_dir, 'commit', '-q', '-m', 'No newline')
    first, refused, last = await asyncio.gather(
        store.append([make_record(text='One.')]),
        store.append([make_record(subject='beta')]),
        store.append([make_record(text='Two.')]),
        return_exceptions=True,
    )
    assert isinstance(refused, StoreError) and 'newline' in str(refused)
    assert isinstance(first, str) and isinstance(last, str)
    assert [entry.record['text'] for entry in await store.read(first)] == ['Two.']


async def test_GitStore__append__clears_a_dead_writer_s_index_lock(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    index_lock = store_dir / '.git' / 'index.lock'
    index_lock.touch()
    old = time.time() - 120
    os.utime(index_lock, (old, old))
    await store.append([make_record()])
    assert not index_lock.exists()


def _read_asks_on(store_dir: Path, branch: str) -> list[tuple[str, str]]:
    """Each asks commit on ``branch``'s chain: its subject and the commit on the
    branch it names, newest first."""
    log = _git(
        store_dir,
        'log',
        '--format=%s%x00%(trailers:key=Commit,valueonly)%x00',
        f'{NEEDS_PREFIX}{branch}',
    )
    entries = [entry.strip() for entry in log.split('\x00')]
    pairs = list(zip(entries[::2], entries[1::2]))
    return [(subject, commit) for subject, commit in pairs if commit]


def _read_asks(store_dir: Path) -> list[tuple[str, str]]:
    """``_read_asks_on`` for ``main``, the branch ``GitStore.init`` makes."""
    return _read_asks_on(store_dir, 'main')


async def test_GitStore__append__adds_one_needs_commit_per_ask(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record()])
    assert _git(store_dir, 'for-each-ref', NEEDS_REF) == ''
    first = await store.append(
        [make_record(topic='routine'), make_record(type='needs_user')],
    )
    tip = _git(store_dir, 'rev-parse', NEEDS_REF).strip()
    await store.append([make_record(text='Later.')])
    second = await store.append(
        [make_record(type='needs_orchestrator', topic='handoff')],
    )
    assert _read_asks(store_dir) == [
        ('alpha: needs_orchestrator handoff', second),
        ('alpha: needs_user release_notes', first),
    ]
    assert _git(store_dir, 'rev-list', '--count', f'{tip}..{NEEDS_REF}').strip() == '1'
    assert _git(store_dir, 'ls-tree', NEEDS_REF) == ''
    assert _git(store_dir, 'symbolic-ref', '--short', 'HEAD').strip() == 'main'


async def test_GitStore__append__a_backfilled_needs_record_adds_no_ask(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    live = await store.append([make_record(type='needs_user')])
    await store.append(
        [
            make_record(
                type='needs_user',
                topic='old_wait',
                as_of='2026-11-28T12:00:00Z',
                backfill=True,
            ),
        ],
    )
    assert _git(store_dir, 'log', '-1', '--format=%s').strip() == (
        'alpha: backfill needs_user old_wait'
    )
    assert _read_asks(store_dir) == [('alpha: needs_user release_notes', live)]


async def test_GitStore__append__survives_a_stale_needs_lock(
    store_dir: Path,
    caplog: pytest.LogCaptureFixture,
) -> None:
    store = await GitStore.init(store_dir)
    first = await store.append([make_record(type='needs_user')])
    needs_lock = store_dir / '.git' / 'refs' / 'needs' / 'main.lock'
    needs_lock.touch()
    second = await store.append([make_record(type='needs_user', topic='second')])
    third = await store.append([make_record(type='needs_user', topic='third')])
    assert len(await store.read()) == 3
    assert [main for _, main in _read_asks(store_dir)] == [first]
    assert 'not moved' in caplog.text
    needs_lock.unlink()
    await store.append([make_record(text='Later.')])
    assert [main for _, main in _read_asks(store_dir)] == [third, second, first]


async def test_GitStore__append__restarts_a_deleted_needs_chain(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record(type='needs_user')])
    latest = await store.append([make_record(type='needs_user', topic='second')])
    _git(store_dir, 'update-ref', '-d', NEEDS_REF)
    await store.append([make_record(text='Later.')])
    assert [main for _, main in _read_asks(store_dir)] == [latest]


async def test_GitStore__append__continues_a_needs_ref_on_main(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    old = await store.append([make_record(type='needs_user')])
    _git(store_dir, 'update-ref', NEEDS_REF, old)
    await store.append([make_record(text='Routine.')])
    new = await store.append([make_record(type='needs_user', topic='second')])
    assert _git(store_dir, 'rev-list', '--count', f'{old}..{NEEDS_REF}').strip() == '1'
    assert _read_asks(store_dir) == [('alpha: needs_user second', new)]


_SLOW_GIT = f"""#!/bin/sh
case " $* " in
  *" commit "*) ;;
  *) exec '{shutil.which('git')}' "$@" ;;
esac
touch "${{0%/*}}/started"
sleep 1
'{shutil.which('git')}' "$@"
touch "${{0%/*}}/ended"
"""
"""A git that takes a second before it commits, and leaves a file before that and
after."""


async def test_GitStore__append__waits_for_a_killed_writer_s_commit(
    store_dir: Path,
    tmp_path: Path,
) -> None:
    store = await GitStore.init(store_dir)
    slow = tmp_path / 'slow'
    slow.mkdir()
    (slow / 'git').write_text(_SLOW_GIT)
    (slow / 'git').chmod(0o755)

    with subprocess.Popen(
        [
            *(sys.executable, '-c', 'from supercompactor._cli import main; main()'),
            *('append', '--store', str(store_dir)),
        ],
        stdin=subprocess.PIPE,
        env={**os.environ, 'PATH': f'{slow}:{os.environ['PATH']}'},
    ) as killed:
        assert killed.stdin is not None
        killed.stdin.write(make_record(text='One.').to_json().encode())
        killed.stdin.close()
        async with asyncio.timeout(60):
            while not (slow / 'started').exists():
                await asyncio.sleep(0.01)
        killed.kill()

    await store.append([make_record(text='Two.')])
    assert (slow / 'ended').exists()
    assert [entry.record['text'] for entry in await store.read()] == ['One.', 'Two.']


async def test_GitStore__append__clears_a_dead_writer_s_needs_lock(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record()])
    needs_lock = store_dir / '.git' / 'refs' / 'needs' / 'main.lock'
    needs_lock.parent.mkdir()
    needs_lock.touch()
    old = time.time() - 120
    os.utime(needs_lock, (old, old))
    ask = await store.append([make_record(type='needs_user')])
    assert [main for _, main in _read_asks(store_dir)] == [ask]


async def test_GitStore__append__reads_the_chain_despite_trailer_config(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    _git(store_dir, 'config', 'trailer.separators', '#')
    ask = await store.append([make_record(type='needs_user')])
    for i in range(3):
        await store.append([make_record(text=f'Routine {i}.')])
    assert _git(store_dir, 'rev-list', '--count', NEEDS_REF).strip() == '1'
    assert _git(store_dir, 'log', '-1', '--format=%b', NEEDS_REF).strip() == (
        f'Commit: {ask}'
    )


async def test_GitStore__append__a_needs_tip_off_main_restarts_from_the_latest_ask(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    first = await store.append([make_record(type='needs_user')])
    stray = _git(
        store_dir,
        'commit-tree',
        _git(store_dir, 'mktree').strip(),
        '-m',
        'alpha: needs_user stray',
        '-m',
        'Main: ' + '0' * 40,
    ).strip()
    _git(store_dir, 'update-ref', NEEDS_REF, stray)
    await store.append([make_record(text='Routine.')])
    count = _git(store_dir, 'rev-list', '--count', f'{stray}..{NEEDS_REF}')
    assert count.strip() == '1'
    assert _read_asks(store_dir)[0][1] == first
    latest = await store.append([make_record(type='needs_user', topic='latest')])
    assert [main for _, main in _read_asks(store_dir)][:2] == [latest, first]


async def test_GitStore__append__a_broken_needs_ref_doesn_t_fail_the_append(
    store_dir: Path,
    caplog: pytest.LogCaptureFixture,
) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record()])
    needs = store_dir / '.git' / 'refs' / 'needs' / 'main'
    needs.parent.mkdir()
    needs.write_text('1' * 40 + '\n')
    cursor = await store.append([make_record(type='needs_user')])
    assert _git(store_dir, 'rev-parse', 'HEAD').strip() == cursor
    assert 'not moved' in caplog.text


async def test_GitStore__append__a_continuing_wait_is_not_a_new_ask(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    first = await store.append([make_record(type='needs_user')])
    await store.append([make_record(type='needs_user', text='Still waiting.')])
    assert _git(store_dir, 'log', '-1', '--format=%s').strip() == (
        'alpha: still needs_user release_notes'
    )
    switched = await store.append([make_record(type='needs_orchestrator')])
    await store.append([make_record(type='summary', text='Answered.')])
    again = await store.append([make_record(type='needs_orchestrator')])
    other = await store.append([make_record(type='needs_user', topic='other')])
    assert [main for _, main in _read_asks(store_dir)] == [
        other,
        again,
        switched,
        first,
    ]


async def test_GitStore__append__asks_within_one_batch(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
    batch = await store.append(
        [
            make_record(type='summary'),
            make_record(type='needs_user', text='Asked.'),
            make_record(type='needs_user', text='Asked again.'),
        ],
    )
    assert _read_asks(store_dir) == [('alpha: needs_user release_notes', batch)]
    assert _git(store_dir, 'log', '-1', '--format=%s', 'main').strip() == (
        'alpha: summary release_notes; alpha: needs_user release_notes;'
        ' alpha: still needs_user release_notes'
    )


async def test_GitStore__append__a_backfilled_wait_doesn_t_make_a_live_ask_a_repeat(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    await store.append(
        [
            make_record(
                type='needs_user',
                as_of='2026-11-28T12:00:00Z',
                backfill=True,
            ),
        ],
    )
    live = await store.append([make_record(type='needs_user')])
    assert _read_asks(store_dir) == [('alpha: needs_user release_notes', live)]


async def test_GitStore__append__a_wait_picked_up_after_a_catch_up_is_new(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record(type='needs_user', time='2026-12-01T10:00:00Z')])
    await store.append(
        [
            make_record(
                time='2026-12-02T09:00:00Z',
                as_of='2026-12-01T11:00:00Z',
                backfill=True,
                text='Answered.',
            ),
            make_record(
                type='needs_user',
                time='2026-12-02T09:00:00Z',
                as_of='2026-12-01T12:00:00Z',
                backfill=True,
                text='Asked something else.',
            ),
        ],
    )
    picked_up = await store.append(
        [make_record(type='needs_user', time='2026-12-02T09:05:00Z')],
    )
    assert _read_asks(store_dir)[0] == ('alpha: needs_user release_notes', picked_up)


async def test_GitStore__append__a_new_wait_of_the_same_type_after_an_answer(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record(type='needs_user', text='Ship it?')])
    batch = await store.append(
        [
            make_record(text='The user said ship.'),
            make_record(type='needs_user', text='Which channel?'),
        ],
    )
    assert _read_asks(store_dir)[0] == ('alpha: needs_user release_notes', batch)


async def test_GitStore__append__a_backfilled_wait_earlier_in_the_batch(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    batch = await store.append(
        [
            make_record(
                type='needs_user',
                as_of='2026-11-30T12:00:00Z',
                backfill=True,
            ),
            make_record(type='needs_user'),
        ],
    )
    assert _read_asks(store_dir) == [('alpha: needs_user release_notes', batch)]


async def test_GitStore__append__asks_are_per_subject(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
    alpha = await store.append([make_record(type='needs_user')])
    beta = await store.append([make_record(type='needs_user', subject='beta')])
    assert [main for _, main in _read_asks(store_dir)] == [beta, alpha]


async def test_GitStore__append__only_a_needs_record_repeats(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record()])
    await store.append([make_record(text='More.')])
    assert _git(store_dir, 'log', '-1', '--format=%s').strip() == (
        'alpha: summary release_notes'
    )


async def test_GitStore__append__the_latest_committed_record_is_by_when_it_happened(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record(type='needs_user', time='2026-12-01T12:00:00Z')])
    await store.append(
        [make_record(time='2026-12-01T12:10:00Z', as_of='2026-12-01T11:00:00Z')],
    )
    await store.append([make_record(type='needs_user', time='2026-12-01T12:20:00Z')])
    assert _git(store_dir, 'log', '-1', '--format=%s').strip() == (
        'alpha: still needs_user release_notes'
    )


async def test_GitStore__append__an_unreadable_log_counts_every_ask_as_new(
    store_dir: Path,
    caplog: pytest.LogCaptureFixture,
) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record(type='needs_user')])
    with open(store_dir / 'alpha' / 'log.jsonl', 'a', encoding='utf-8') as file:
        file.write('not json\n')
    _git(store_dir, 'commit', '-q', '-am', 'Corrupt')
    again = await store.append([make_record(type='needs_user')])
    assert _read_asks(store_dir)[0][1] == again
    assert 'every ask counts as new' in caplog.text


async def _fetch_branch(store_dir: Path, other_dir: Path, branch: str) -> None:
    """Copy another store's branch into this one, as a sync between machines does."""
    _git(
        store_dir,
        'fetch',
        '-q',
        str(other_dir),
        f'refs/heads/{branch}:refs/heads/{branch}',
    )


async def test_GitStore__records__a_broken_branch(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record()])
    _git(store_dir, 'branch', 'other')
    (store_dir / '.git' / 'refs' / 'heads' / 'other').write_text('')
    with pytest.raises(StoreError, match='refs/heads/other'):
        await store.records('alpha')
    with pytest.raises(StoreError, match='refs/heads/other'):
        await store.subjects()
    assert await store.append([make_record()])


async def test_GitStore__init__writes_the_branch_named(tmp_path: Path) -> None:
    store = await GitStore.init(tmp_path / 'store', 'laptop')
    cursor = await store.append([make_record(type='needs_user')])
    assert await store.read_branch() == 'laptop'
    assert await store.find_needs_ref() == f'{NEEDS_PREFIX}laptop'
    assert await store.list_branches() == {'laptop': cursor}
    assert await store.list_needs_refs() == {
        f'{NEEDS_PREFIX}laptop': _git(
            tmp_path / 'store',
            'rev-parse',
            f'{NEEDS_PREFIX}laptop',
        ).strip(),
    }
    assert _git(tmp_path / 'store', 'for-each-ref', '--format=%(refname)') == (
        f'refs/heads/laptop\n{NEEDS_PREFIX}laptop\n'
    )


async def test_GitStore__append__clears_a_dead_writer_s_branch_lock(
    tmp_path: Path,
) -> None:
    store = await GitStore.init(tmp_path / 'store', 'laptop')
    await store.append([make_record()])
    branch_lock = tmp_path / 'store' / '.git' / 'refs' / 'heads' / 'laptop.lock'
    branch_lock.touch()
    old = time.time() - 120
    os.utime(branch_lock, (old, old))
    await store.append([make_record(text='Later.')])
    assert not branch_lock.exists()


async def test_GitStore__append__refuses_without_a_branch(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
    cursor = await store.append([make_record()])
    _git(store_dir, 'checkout', '-q', '--detach', cursor)
    with pytest.raises(StoreError, match='no branch checked out'):
        await store.append([make_record(text='Later.')])


async def test_GitStore__append__an_old_chain_s_main_line_still_counts(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    first = await store.append([make_record(type='needs_user')])
    old = _git(
        store_dir,
        'commit-tree',
        _git(store_dir, 'mktree').strip(),
        '-m',
        'alpha: needs_user release_notes',
        '-m',
        f'Main: {first}',
    ).strip()
    _git(store_dir, 'update-ref', NEEDS_REF, old)
    await store.append([make_record(text='Routine.')])
    assert _git(store_dir, 'rev-parse', NEEDS_REF).strip() == old


async def test_GitStore__records__every_branch_s(tmp_path: Path) -> None:
    laptop = await GitStore.init(tmp_path / 'laptop', 'laptop')
    studio = await GitStore.init(tmp_path / 'studio', 'studio')
    await laptop.append([make_record(time='2026-12-01T10:00:00Z', text='One.')])
    await studio.append(
        [
            make_record(time='2026-12-01T11:00:00Z', text='Two, after a move.'),
            make_record(subject='beta', time='2026-12-01T11:00:00Z'),
        ],
    )
    await laptop.append([make_record(time='2026-12-01T12:00:00Z', text='Three.')])
    await _fetch_branch(laptop.path, studio.path, 'studio')
    assert await laptop.subjects() == ['alpha', 'beta']
    assert [record['text'] for record in await laptop.records('alpha')] == [
        'One.',
        'Two, after a move.',
        'Three.',
    ]
    assert [entry.record['text'] for entry in await laptop.read()] == ['One.', 'Three.']


async def test_GitStore__records__a_branch_keeps_its_own_order(tmp_path: Path) -> None:
    laptop = await GitStore.init(tmp_path / 'laptop', 'laptop')
    studio = await GitStore.init(tmp_path / 'studio', 'studio')
    await laptop.append(
        [
            make_record(time='2026-12-01T12:00:00Z', text='Late.'),
            make_record(time='2026-12-01T09:00:00Z', text='Written after, earlier.'),
        ],
    )
    await studio.append([make_record(time='2026-12-01T10:00:00Z', text='Between.')])
    await _fetch_branch(laptop.path, studio.path, 'studio')
    assert [record['text'] for record in await laptop.records('alpha')] == [
        'Between.',
        'Late.',
        'Written after, earlier.',
    ]


async def test_GitStore__records__a_record_on_two_branches_once(tmp_path: Path) -> None:
    laptop = await GitStore.init(tmp_path / 'laptop', 'laptop')
    await laptop.append([make_record(text='Shared.'), make_record(text='Shared.')])
    _git(laptop.path, 'branch', 'copy')
    await laptop.append([make_record(time='2026-12-01T13:00:00Z', text='Own.')])
    _git(laptop.path, 'checkout', '-q', 'copy')
    await laptop.append([make_record(time='2026-12-01T14:00:00Z', text='Copy.')])
    assert [record['text'] for record in await laptop.records('alpha')] == [
        'Shared.',
        'Shared.',
        'Own.',
        'Copy.',
    ]


async def test_GitStore__init__opens_a_store_writing_the_branch_named(
    store_dir: Path,
) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record()])
    await GitStore.init(store_dir)
    await GitStore.init(store_dir, 'main')
    with pytest.raises(StoreError, match='writes main, not laptop'):
        await GitStore.init(store_dir, 'laptop')
    assert await store.read_branch() == 'main'


async def test_GitStore__append__an_ask_after_another_branch_s_answer_is_new(
    tmp_path: Path,
) -> None:
    laptop = await GitStore.init(tmp_path / 'laptop', 'laptop')
    studio = await GitStore.init(tmp_path / 'studio', 'studio')
    await laptop.append([make_record(type='needs_user', time='2026-12-01T10:00:00Z')])
    await _fetch_branch(studio.path, laptop.path, 'laptop')
    await laptop.append([make_record(time='2026-12-01T11:00:00Z', text='Answered.')])
    ask = await studio.append(
        [make_record(type='needs_user', time='2026-12-01T12:00:00Z')],
    )
    assert _git(studio.path, 'log', '-1', '--format=%s').strip() == (
        'alpha: needs_user release_notes'
    )
    chain = _git(
        studio.path,
        'log',
        '-1',
        '--format=%b',
        f'{NEEDS_PREFIX}studio',
    )
    assert chain.strip() == f'Commit: {ask}'
    assert [record['text'] for record in await studio.read_own_records('alpha')] == [
        'Drafted the notes.',
    ]


async def test_GitStore__read__a_branch_by_name(tmp_path: Path) -> None:
    laptop = await GitStore.init(tmp_path / 'laptop', 'laptop')
    studio = await GitStore.init(tmp_path / 'studio', 'studio')
    await laptop.append([make_record(text='Laptop.')])
    first = await studio.append([make_record(text='One.')])
    second = await studio.append([make_record(text='Two.')])
    await _fetch_branch(laptop.path, studio.path, 'studio')
    entries = await laptop.read(branch='studio')
    assert [(entry.cursor, entry.record['text']) for entry in entries] == [
        (first, 'One.'),
        (second, 'Two.'),
    ]
    assert [entry.record['text'] for entry in await laptop.read(first, 'studio')] == [
        'Two.',
    ]
    assert [entry.record['text'] for entry in await laptop.read()] == ['Laptop.']
    with pytest.raises(StoreError, match='not a commit in the history of HEAD'):
        await laptop.read(first)
    with pytest.raises(StoreError, match='has no branch elsewhere'):
        await laptop.read(branch='elsewhere')


async def test_GitStore__append__an_ask_back_on_a_machine_after_another_answered_is_new(
    tmp_path: Path,
) -> None:
    laptop = await GitStore.init(tmp_path / 'laptop', 'laptop')
    studio = await GitStore.init(tmp_path / 'studio', 'studio')
    first = await laptop.append(
        [make_record(type='needs_user', time='2026-12-01T10:00:00Z')],
    )
    await _fetch_branch(studio.path, laptop.path, 'laptop')
    await studio.append([make_record(time='2026-12-01T11:00:00Z', text='Answered.')])
    await _fetch_branch(laptop.path, studio.path, 'studio')
    again = await laptop.append(
        [make_record(type='needs_user', time='2026-12-01T12:00:00Z')],
    )
    assert _git(laptop.path, 'log', '-1', '--format=%s').strip() == (
        'alpha: needs_user release_notes'
    )
    assert [commit for _, commit in _read_asks_on(laptop.path, 'laptop')] == [
        again,
        first,
    ]
