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
        'gh' + 's_' + '1234567_' + TOKENS['jwt'] + '-B2_c3' * 5,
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
    once = json.dumps(shown)
    assert json.loads(_blanking.blank(once)) == blanked
    assert json.loads(json.loads(_blanking.blank(json.dumps(once)))) == blanked


@pytest.mark.parametrize(('kind', 'token'), TOKENS.items())
@pytest.mark.parametrize('after', ['\t', '→'])
def test_blank__a_token_after_a_key_with_no_end(
    kind: str, token: str, after: str
) -> None:
    shown = f'     1{after}{BEGIN}\n     2{after}{token}'
    for text in (shown, json.dumps(shown)):
        blanked = _blanking.blank(text)
        assert not [part for part in token.split('\n') if part[-8:] in blanked], kind


def test_blank__a_key_right_after_a_token() -> None:
    text = TOKENS['github_token'] + TOKENS['private_key']
    assert 'MIIE' not in _blanking.blank(text)


@pytest.mark.parametrize(
    ('character', 'escape'), [('/', '\\/'), ('/', '\\u002f'), ('+', '\\u002B')]
)
def test_blank__a_labeled_value_with_escapes(character: str, escape: str) -> None:
    secret = AWS_SECRET.replace('/', character)
    for text in (secret, character + secret[:-1]):
        shown = json.dumps({'SecretAccessKey': text, 'n': 1}).replace(character, escape)
        blanked = json.loads(_blanking.blank(shown))
        assert blanked == {'SecretAccessKey': '[redacted aws_secret]', 'n': 1}


@pytest.mark.parametrize(('kind', 'token'), TOKENS.items())
def test_blank__a_value_between_others(kind: str, token: str) -> None:
    for other, near in TOKENS.items():
        blanked = f'[redacted {other}] [redacted {kind}] [redacted {other}]'
        assert _blanking.blank(f'{near} {token} {near}') == blanked


def test_blank__a_value_inside_another() -> None:
    key = TOKENS['aws_key']
    text = f'https://sam:Xy7-{key}-Xy7@host'
    assert _blanking.blank(text) == 'https://sam:[redacted url_password]@host'


def test_blank__a_jwt_whole() -> None:
    token = 'ey' + 'JhbGciOi-_' * 9 + '.ey' + 'JzdWIi-_' * 9 + '.' + 'a1-B2_c3' * 9
    assert _blanking.blank(f'Used {token}.') == 'Used [redacted jwt].'


def test_blank__a_key_in_escapes() -> None:
    shown = f'"{BEGIN}' + r'\u000aMIIE\u002bvQIB\u002fADAN\u003d"'
    assert _blanking.blank(shown) == '"[redacted private_key]"'


def test_blank__a_pgp_line_ends_with_its_json_string() -> None:
    shown = json.dumps({'a': f'{BEGIN}\nVersion: 1\nComment: 2.x', 'b': 'kept'})
    blanked = {'a': '[redacted private_key]', 'b': 'kept'}
    assert json.loads(_blanking.blank(shown)) == blanked


def test_blank__a_pgp_key_with_its_version() -> None:
    begin, end = (line.replace('KEY', 'KEY BLOCK') for line in (BEGIN, END))
    begin, end = (line.replace(' PRIVATE', ' PGP PRIVATE') for line in (begin, end))
    shown = f'{begin}\nVersion: GnuPG v2.0.22 (GNU/Linux)\n\nMIIE\n=abcd\n{end}.'
    assert _blanking.blank(shown) == '[redacted private_key].'
    assert json.loads(_blanking.blank(json.dumps(shown))) == '[redacted private_key].'


@pytest.mark.parametrize(('kind', 'token'), TOKENS.items())
@pytest.mark.parametrize('before', ['\x1b[32m', '\x1b[01;31m\x1b[K', '%3D', '%22'])
def test_blank__finds_a_value_after_a_color_or_percent_escape(
    kind: str, token: str, before: str
) -> None:
    text = f'see {before}{token}'
    assert _blanking.blank(text) == f'see {before}[redacted {kind}]'
    assert json.loads(_blanking.blank(json.dumps(text))) == (
        f'see {before}[redacted {kind}]'
    )


def test_blank__a_label_with_its_value_on_the_next_line() -> None:
    text = f'aws_secret_access_key:\n  "{AWS_SECRET}"'
    blanked = 'aws_secret_access_key:\n  "[redacted aws_secret]"'
    assert _blanking.blank(text) == blanked
    assert json.loads(_blanking.blank(json.dumps({'text': text}))) == {'text': blanked}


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
