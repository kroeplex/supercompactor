import json
import pytest
from supercompactor import _blanking
from supercompactor.claude_code import _turns
from tests._tokens import BEGIN
from tests._tokens import END
from tests._tokens import TOKENS


@pytest.mark.parametrize(('kind', 'token'), TOKENS.items())
def test_blank(kind: str, token: str) -> None:
    assert _blanking.blank(f'see {token} here') == f'see [redacted {kind}] here'
    assert list(_blanking.find(f'see {token} here')) == [kind]


def test_blank__a_key_file_in_json() -> None:
    key_file = json.dumps(
        {
            'type': 'service_account',
            'private_key': f'{BEGIN}\nMIIEvQIBADANBg\n{END}\n',
            'client_email': 'someone@example.com',
        }
    )
    blanked = _blanking.blank(key_file)
    assert 'MIIE' not in blanked
    assert json.loads(blanked)['private_key'] == '[redacted private_key]\n'


def test_blank__a_key_with_no_end() -> None:
    assert _blanking.blank(f'cat key.pem\n{BEGIN}\nMIIEvQIB') == (
        'cat key.pem\n[redacted private_key]'
    )


@pytest.mark.parametrize(
    'text',
    [
        'AKIA is a prefix',
        'sk-ant- alone',
        '-----BEGIN PUBLIC KEY-----\nMIIB\n-----END PUBLIC KEY-----',
        'ghp_short',
    ],
)
def test_blank__leaves_other_text(text: str) -> None:
    assert _blanking.blank(text) == text


def test_shorten__blanks_before_cutting() -> None:
    token = TOKENS['github_token']
    shortened = _turns.shorten('x' * 10 + f' {token}', 20)
    assert token[:9] not in shortened
    assert shortened.startswith('x' * 10 + ' [redacted')
