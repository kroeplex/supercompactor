"""A fake model call for ``drive``, run as a command: ``python _fake_model.py
DIR ARG…``.

Each run takes the next reply from ``DIR/replies.json``, a list of objects:

- ``output``: what to print, as JSON unless it's a string, which is printed as
  it is (default ``{"records": []}``);
- ``status``: the exit status (default 0);
- ``stderr``: what to print on stderr;
- ``rename``: two paths, the first to be renamed to the second before replying;
- ``sleep``: seconds to sleep before replying;
- ``wait_for``: a path to wait for before replying, until it exists.

Past the last reply, it replies ``{"records": []}``. Run N saves its stdin to
``DIR/prompt-N.txt``, its arguments to ``DIR/args-N.json``, and when it started
and ended, as ``time.time()``, to ``DIR/times-N.json``.
"""

import json
import os
import sys
import time
from pathlib import Path


def main() -> None:
    started = time.time()
    directory = Path(sys.argv[1])
    number = len(list(directory.glob('prompt-*.txt')))
    (directory / f'prompt-{number}.txt').write_text(sys.stdin.read())
    (directory / f'args-{number}.json').write_text(json.dumps(sys.argv[2:]))
    replies = json.loads((directory / 'replies.json').read_text())
    reply = replies[number] if number < len(replies) else {}
    if 'rename' in reply:
        os.rename(*reply['rename'])
    time.sleep(reply.get('sleep', 0))
    while 'wait_for' in reply and not Path(reply['wait_for']).exists():
        time.sleep(0.01)
    (directory / f'times-{number}.json').write_text(json.dumps([started, time.time()]))
    output = reply.get('output', {'records': []})
    print(output if isinstance(output, str) else json.dumps(output))
    print(reply.get('stderr', ''), file=sys.stderr)
    raise SystemExit(reply.get('status', 0))


if __name__ == '__main__':
    main()
