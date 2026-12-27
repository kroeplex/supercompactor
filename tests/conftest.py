import pytest
from pathlib import Path


@pytest.fixture(autouse=True)
def _isolate_git(
    tmp_path_factory: pytest.TempPathFactory, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Run git with an identity of its own and none of the machine's config."""
    config = tmp_path_factory.mktemp('git') / 'config'
    config.write_text('')
    monkeypatch.setenv('GIT_CONFIG_GLOBAL', str(config))
    monkeypatch.setenv('GIT_CONFIG_NOSYSTEM', '1')
    for role in ('AUTHOR', 'COMMITTER'):
        monkeypatch.setenv(f'GIT_{role}_NAME', 'Test')
        monkeypatch.setenv(f'GIT_{role}_EMAIL', 'test@example.com')


@pytest.fixture(autouse=True)
def _isolate_flags(
    tmp_path_factory: pytest.TempPathFactory, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Leave holding switched off, whatever the machine's config says."""
    monkeypatch.delenv('SUPERCOMPACTOR_ENFORCE_FLAGS_FROM', raising=False)
    monkeypatch.setenv('XDG_CONFIG_HOME', str(tmp_path_factory.mktemp('config')))


@pytest.fixture
def store_dir(tmp_path: Path) -> Path:
    return tmp_path / 'store'
