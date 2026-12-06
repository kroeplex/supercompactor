import pytest
from supercompactor import __version__
from supercompactor import _cli


def test_main__prints_version(capsys: pytest.CaptureFixture[str]) -> None:
    with pytest.raises(SystemExit) as excinfo:
        _cli.main(['--version'])
    assert excinfo.value.code == 0
    assert capsys.readouterr().out.strip() == __version__
