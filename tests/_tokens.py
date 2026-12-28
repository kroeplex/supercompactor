"""Made-up keys and tokens for tests."""

# Built from parts, so that no whole made-up token sits in the source.
BEGIN = '-----BEGIN ' + 'PRIVATE KEY-----'
END = '-----END ' + 'PRIVATE KEY-----'
TOKENS = {
    'github_token': 'gh' + 'p_' + 'Ab1' * 12,
    'slack_token': 'xo' + 'xb-' + '1234567890-abcdefghij',
    'aws_key': 'AK' + 'IA' + 'ABCDEFGH23456789',
    'google_api_key': 'AI' + 'za' + 'Sy' + 'A1b2C3d4' * 4 + 'x',
    'anthropic_key': 'sk-' + 'ant-' + 'api03-' + 'a1B2c3D4' * 4,
    'stripe_key': 'sk' + '_live_' + 'a1B2c3D4' * 3,
    'private_key': f'{BEGIN}\nMIIEvQIBADANBg\nkqhkiG9w0BAQE\n{END}',
    'encoded_private_key': 'LS0tLS1C' + 'RUdJTiBQUklWQVRFIEtFWS0tLS0t',
    'gitlab_token': 'gl' + 'pat-' + 'a1B2c3D4e5F6g7H8i9J0',
    'openai_key': 'sk-' + 'proj-' + 'a1B2c3D4' * 4,
    'npm_token': 'np' + 'm_' + 'a1B2c3D4e5' * 3 + 'f6G7h8',
    'pypi_token': 'pypi-' + 'AgEIcHlwaS5vcmc' + 'a1B2c3D4e5' * 6,
    'huggingface_token': 'h' + 'f_' + 'abcdefghij' * 3 + 'klmn',
    'jwt': 'ey' + 'JhbGciOiJIUzI1NiJ9.' + 'ey' + 'JzdWIiOiIxIn0.' + 'a1B2c3D4e5F6',
}

AWS_SECRET = 'wJalr' + 'XUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY'
"""A made-up AWS secret key, which has no prefix."""
