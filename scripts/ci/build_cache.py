#!/usr/bin/env python3
"""Cargo targets kept in the source checkout's target directory."""
import argparse
import os
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[2]


def target_directory(platform, root=ROOT):
    if not re.fullmatch(r'[a-zA-Z0-9_-]+', platform):
        raise ValueError(f'Invalid build cache platform: {platform}')
    return root / 'target'


def environment(platform, root=ROOT, environ=None):
    result = dict(os.environ if environ is None else environ)
    result['CARGO_TARGET_DIR'] = str(target_directory(platform, root))
    if platform == 'android':
        result.setdefault('CARGO_PROFILE_RELEASE_LTO', 'thin')
        result.setdefault('CARGO_PROFILE_RELEASE_CODEGEN_UNITS', '16')
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action', choices=['path', 'run'])
    parser.add_argument('platform')
    parser.add_argument('command', nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.action == 'path':
        if args.command:
            parser.error('path does not accept a command')
        print(target_directory(args.platform))
    else:
        command = args.command[1:] if args.command[:1] == ['--'] else args.command
        if not command:
            parser.error('run requires a command')
        subprocess.run(command, cwd=ROOT, env=environment(args.platform), check=True)


if __name__ == '__main__':
    main()
