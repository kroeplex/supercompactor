"""The ``supercompactor`` command."""

import argparse
from . import __version__
from collections.abc import Sequence


def main(argv: Sequence[str] | None = None) -> None:
    parser = argparse.ArgumentParser(
        prog='supercompactor',
        description='Compact agent sessions into a stream of typed records.',
    )
    parser.add_argument('--version', action='version', version=__version__)
    parser.parse_args(argv)
