import asyncio
import json
import pytest
import subprocess
from pathlib import Path
from supercompactor import NEEDS_REF
from supercompactor import GitStore
from supercompactor import StoreError
from tests._records import make_record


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


async def test_GitStore__read__rejects_an_unknown_cursor(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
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


async def test_GitStore__append__moves_the_needs_ref(store_dir: Path) -> None:
    store = await GitStore.init(store_dir)
    await store.append([make_record()])
    assert _git(store_dir, 'for-each-ref', NEEDS_REF) == ''
    needs = await store.append([make_record(), make_record(type='needs_user')])
    await store.append([make_record(text='Later.')])
    assert _git(store_dir, 'rev-parse', NEEDS_REF).strip() == needs
    assert _git(store_dir, 'symbolic-ref', '--short', 'HEAD').strip() == 'main'
