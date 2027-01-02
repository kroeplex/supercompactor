import asyncio
import pytest
import pytest_mock
from supercompactor import _call
from supercompactor import _drive
from supercompactor import _lock
from tests._botwatch import FakeRun
from tests._botwatch import patch_botwatch
from tests._drive import Fixture
from tests._drive import at
from tests._drive import fail_saving
from tests._drive import fixture_fixture
from tests._drive import wait_for
from tests._records import make_model_record

__all__ = ['fixture_fixture']


@pytest.mark.parametrize(
    ('failure', 'reason'),
    [
        pytest.param(
            {'status': _call.STOPPED_STATUS},
            'the model\'s safeguards stopped the call on the window after a1',
            id='stopped',
        ),
        pytest.param(
            {'status': 1, 'stderr': 'boom'},
            'the call on the window after a1 failed: the call exited 1: boom',
            id='unknown',
        ),
    ],
)
async def test_Driver__drive_subject__stops_after_a_call_that_isn_t_temporary(
    caplog: pytest.LogCaptureFixture,
    mocker: pytest_mock.MockerFixture,
    fixture: Fixture,
    failure: dict[str, object],
    reason: str,
) -> None:
    fixture.reply(failure, {'output': {'records': [make_model_record(at(3, 1))]}})
    patch_botwatch(mocker, FakeRun(status=143))
    await fixture.driver.drive_subject(fixture.state)
    assert len(fixture.read_prompts()) == 1
    assert fixture.read_cursor() == 'a3'
    assert (fixture.state / _drive.STOP_NAME).read_text().endswith(f' {reason}\n')
    assert not (fixture.state / _drive.ERROR_NAME).exists()
    assert not (fixture.state / _drive.CALLING_NAME).exists()
    assert not _lock.is_driving(fixture.state)
    assert f'alpha: stopped: {reason}; remove ' in caplog.text
    fixture.driver.rescan()
    assert 'alpha: skipped: stopped: remove ' in caplog.text


async def test_Driver__drive_subject__stays_stopped_when_the_stop_file_can_t_be_written(
    caplog: pytest.LogCaptureFixture,
    mocker: pytest_mock.MockerFixture,
    fixture: Fixture,
) -> None:
    fixture.reply({'status': _call.STOPPED_STATUS})
    patch_botwatch(mocker, FakeRun(status=143))
    fail_saving(mocker, _drive.STOP_NAME)
    await fixture.driver.drive_subject(fixture.state)
    assert 'alpha: couldn\'t record its stop: disk full' in caplog.text
    fixture.driver.rescan()
    assert 'alpha: skipped: stopped, though its stop file couldn\'t be written' in (
        caplog.text
    )
    assert len(fixture.read_prompts()) == 1


async def test_Driver__drive_subject__stops_after_a_call_cut_off(
    mocker: pytest_mock.MockerFixture, fixture: Fixture
) -> None:
    (fixture.state / _drive.CALLING_NAME).write_text('a3\n')
    fixture.reply({'output': {'records': [make_model_record(at(3, 1))]}})
    patch_botwatch(mocker, FakeRun(status=143))
    await fixture.driver.drive_subject(fixture.state)
    assert not fixture.read_prompts()
    assert fixture.read_cursor() == 'a3'
    assert (
        (fixture.state / _drive.STOP_NAME)
        .read_text()
        .endswith(
            ' the call on the window after a1 failed: a call was cut off before it'
            ' finished\n'
        )
    )


async def test_Driver__handle_window__leaves_a_call_marked_while_it_runs(
    fixture: Fixture,
) -> None:
    fixture.reply({'output': {'records': [make_model_record(at(3, 1))]}, 'sleep': 30})
    task = asyncio.create_task(fixture.driver.handle_window(fixture.state))
    await wait_for(fixture.state / _drive.CALLING_NAME)
    assert (fixture.state / _drive.CALLING_NAME).read_text() == 'a3\n'
    task.cancel()
    await asyncio.gather(task, return_exceptions=True)
    assert (fixture.state / _drive.CALLING_NAME).exists()


async def test_Driver__drive_subject__skips_a_window_whose_batch_is_invalid(
    caplog: pytest.LogCaptureFixture,
    mocker: pytest_mock.MockerFixture,
    fixture: Fixture,
) -> None:
    fixture.reply(
        {'output': {'records': [make_model_record(at(3, 1), audience='public')]}}
    )
    patch_botwatch(mocker, FakeRun(status=143))
    await fixture.driver.drive_subject(fixture.state)
    assert len(fixture.read_prompts()) == 1
    assert fixture.read_cursor() == 'a3'
    assert not (fixture.state / _drive.STOP_NAME).exists()
    assert 'alpha: skipped the window after a1: record 1: audience' in caplog.text
