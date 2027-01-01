import json
import pytest
from supercompactor import _blanking
from supercompactor.claude_code import _turns
from tests._tokens import AWS_SECRET
from tests._tokens import BEGIN
from tests._tokens import END
from tests._tokens import TOKENS


@pytest.mark.parametrize(('kind', 'token'), TOKENS.items())
def test_blank(kind: str, token: str) -> None:
    assert _blanking.blank(f'see {token} here') == f'see [redacted {kind}] here'


@pytest.mark.parametrize(
    'token',
    [
        # An app's token holds its ID and a JWT, whose own start can be short.
        'gh' + 's_' + '1234567_' + TOKENS['jwt'],
        'gh' + 's_' + 'Ab1' * 12,
        'gh' + 'p_' + 'Ab1' * 120,
        'github' + '_pat_' + 'Ab1_' * 80,
    ],
)
def test_blank__takes_a_github_token_whole(token: str) -> None:
    assert _blanking.blank(f'Used {token}.') == 'Used [redacted github_token].'


@pytest.mark.parametrize(('kind', 'token'), TOKENS.items())
def test_blank__finds_a_value_between_letters_that_arent_ascii(
    kind: str, token: str
) -> None:
    assert _blanking.blank(f'密钥{token}。') == f'密钥[redacted {kind}]。'
    assert _blanking.blank(f'é{token}é') == f'é[redacted {kind}]é'


@pytest.mark.parametrize('after', ['\t', '→'])
def test_blank__a_key_with_line_numbers(after: str) -> None:
    lines = [BEGIN, 'MIIEvQIBADANBg', 'kqhkiG9w0BAQE', END, 'the rest']
    shown = '\n'.join(f'{n:6}{after}{line}' for n, line in enumerate(lines, 1))
    blanked = f'     1{after}[redacted private_key]\n     5{after}the rest'
    assert _blanking.blank(shown) == blanked
    assert json.loads(_blanking.blank(json.dumps(shown))) == blanked


def test_blank__a_key_with_escaped_slashes() -> None:
    shown = json.dumps(f'{BEGIN}\nMIIE/vQIB/ADAN').replace('/', '\\/')
    assert _blanking.blank(shown) == '"[redacted private_key]"'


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


@pytest.mark.parametrize(
    ('text', 'blanked'),
    [
        (
            f'aws_secret_access_key = {AWS_SECRET}',
            'aws_secret_access_key = [redacted aws_secret]',
        ),
        (
            f'export AWS_SECRET_ACCESS_KEY={AWS_SECRET}',
            'export AWS_SECRET_ACCESS_KEY=[redacted aws_secret]',
        ),
        (
            json.dumps({'SecretAccessKey': AWS_SECRET}),
            '{"SecretAccessKey": "[redacted aws_secret]"}',
        ),
        (
            'postgres://app:' + 'hunter2' + '@db.example.com:5432/app',
            'postgres://app:[redacted url_password]@db.example.com:5432/app',
        ),
        (
            'https://u:' + 'p@ss' + '@host/x?mail=a@b.com',
            'https://u:[redacted url_password]@host/x?mail=a@b.com',
        ),
        (
            'redis://:' + 'hunter2' + '@cache:6379',
            'redis://:[redacted url_password]@cache:6379',
        ),
        (
            'https://me@example.com:' + 'hunter2' + '@host/x',
            'https://me@example.com:[redacted url_password]@host/x',
        ),
        (
            'https://host:443?to=me@example.com',
            'https://host:443?to=me@example.com',
        ),
    ],
)
def test_blank__keeps_labels(text: str, blanked: str) -> None:
    assert _blanking.blank(text) == blanked


def test_blank__a_bare_header_stops_where_a_key_could() -> None:
    record = json.dumps({'text': f'Printed {BEGIN} and stopped.', 'n': 1})
    assert json.loads(_blanking.blank(record)) == {
        'text': 'Printed [redacted private_key].',
        'n': 1,
    }


@pytest.mark.parametrize(
    'text',
    [
        'git@github.com:org/repo.git',
        'ssh://git@host:22/repo',
        'mailto:someone@example.com',
        'npm_config_cache',
        'hf_hub_download',
    ],
)
def test_blank__leaves_lookalikes(text: str) -> None:
    assert _blanking.blank(text) == text


def test_blank__a_url_password_stays_in_its_string() -> None:
    record = json.dumps({'a': 'see http://host:80', 'b': '@ops'}, separators=(',', ':'))
    assert _blanking.blank(record) == record


@pytest.mark.parametrize(('kind', 'token'), TOKENS.items())
@pytest.mark.parametrize('separator', ['\n', '\r', '\t', '\b', '\f', '\u201c', '<'])
def test_blank__finds_a_value_after_a_json_escape(
    kind: str, token: str, separator: str
) -> None:
    encoded = json.dumps(f'see{separator}{token}{separator}here').replace(
        '<', '\\u003c'
    )
    assert json.loads(_blanking.blank(encoded)) == (
        f'see{separator}[redacted {kind}]{separator}here'
    )
