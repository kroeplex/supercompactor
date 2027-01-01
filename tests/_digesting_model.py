"""A stand-in for ``drive``'s model, for ``compare``, run as a command: ``python
_digesting_model.py DIR FILE…``.

It answers the prompt on stdin with a record that holds the prompt's digest, so that two
different prompts never get the same answer. It saves the prompt as ``DIR/SUBJECT/prompt
N``, and each ``FILE`` in ``DIR``.
"""

import hashlib
import json
import re
import shutil
import sys
from pathlib import Path


def answer(prompt: str) -> dict[str, list[dict[str, str]]]:
    """A reply to a window's prompt: a record on its last message, one in four of them
    an ask; or none for a window without a message."""
    digest = hashlib.sha256(prompt.encode()).hexdigest()
    window = json.loads(prompt.splitlines()[-1])
    times = re.findall(r'^\[(\d{4}-[^]]+)\] ', window, re.MULTILINE)
    audience = re.search(r'^- `([^`]+)`: ', prompt, re.MULTILINE)
    record = {
        'type': 'summary',
        'topic': f'topic_{digest[1]}',
        'title': f'Title {digest[:8]}',
        'text': digest,
        'audience': audience[1] if audience else '',
        'last': times[-1] if times else '',
    }
    if digest[0] in '0123':
        record |= {'type': 'needs_user', 'action': f'Decide {digest[:8]}'}
    return {'records': [record] if times else []}


def main() -> None:
    directory = Path(sys.argv[1])
    prompt = sys.stdin.read()
    (subject,) = re.findall(r'^# Subject\n\n`([\w-]+)`$', prompt, re.MULTILINE)[:1]
    calls = directory / subject
    calls.mkdir(parents=True, exist_ok=True)
    (calls / f'prompt {len(list(calls.iterdir())) + 1}').write_text(prompt)
    for path in map(Path, sys.argv[2:]):
        shutil.copyfile(path, directory / path.name)
    print(json.dumps(answer(prompt)))


if __name__ == '__main__':
    main()
