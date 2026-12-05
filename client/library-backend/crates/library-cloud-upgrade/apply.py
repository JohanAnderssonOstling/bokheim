#!/usr/bin/env python3
"""Apply codec-validated cloud state while the sync service is stopped.

Run as root on the deployment host after taking and verifying a full database
backup. Old file paths and original database rows remain available for recovery.
"""
import argparse
import json
import os
from pathlib import Path
import pwd
import shutil
import subprocess
import tempfile


def command(*args):
    return subprocess.check_output(args, text=True)


def alias(source, destination, expected_size=None):
    if source.is_symlink() or not source.is_file():
        raise ValueError(f'Missing regular source asset: {source}')
    if expected_size is not None and source.stat().st_size != expected_size:
        raise ValueError(f'Asset size differs from database: {source}')
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.chown(destination.parent, user='bokheim', group='bokheim')
    if destination.exists():
        if not source.samefile(destination):
            raise ValueError(f'Asset destination already contains different bytes: {destination}')
    else:
        os.link(source, destination)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('before', type=Path)
    parser.add_argument('validated', type=Path)
    parser.add_argument('--assets', type=Path, default=Path('/var/lib/bokheim/assets'))
    parser.add_argument('--catalog-pins', type=Path, default=Path('/srv/bokheim-updates/catalog-sync-pins'))
    args = parser.parse_args()
    if os.geteuid() != 0:
        raise ValueError('Run as root on the deployment host')
    status = subprocess.run(['systemctl', 'is-active', 'bokheim-sync'], capture_output=True, text=True)
    if status.stdout.strip() != 'inactive':
        raise ValueError('Stop bokheim-sync before applying the migration')
    assets = json.loads(command('runuser', '-u', 'postgres', '--', 'psql', '-XAt', '-d', 'bokheim', '-c',
        "SELECT COALESCE(json_agg(json_build_object('id',encode(content_hash,'hex'),'bytes',size_bytes,'checksum',encode(byte_checksum,'hex'))),'[]') FROM blob_object"))
    links = 0
    pins = 0
    for asset in assets:
        old = asset['id']
        if len(old) == 64:
            continue
        if len(old) != 66 or not old.startswith('03'):
            raise ValueError('Unsupported asset identity')
        new = old[2:]
        source = args.assets / 'books' / old[:2] / old
        if source.exists():
            alias(source, args.assets / 'books' / new[:2] / new, asset['bytes'])
            links += 1
        else:
            # Catalog imports already retain their verified checksum-addressed
            # inode on the catalog filesystem. The server resolves this pin
            # from byte_checksum, independently of the converted book ID.
            pin = args.catalog_pins / asset['checksum']
            if pin.is_symlink() or not pin.is_file() or pin.stat().st_size != asset['bytes']:
                raise ValueError(f'Book has neither private bytes nor a valid catalog pin: {old}')
            pins += 1
        for user in (args.assets / 'thumbnails' / 'users').iterdir():
            if not user.is_dir() or user.is_symlink():
                continue
            for suffix in ('.jpg', '-300.jpg', '.pair'):
                source = user / (old + suffix)
                if source.exists():
                    alias(source, user / (new + suffix))
    postgres = pwd.getpwnam('postgres')
    stage = Path(tempfile.mkdtemp(prefix='bokheim-storage42-', dir='/var/lib/postgresql'))
    os.chown(stage, postgres.pw_uid, postgres.pw_gid)
    for name, source in [('before.jsonl', args.before), ('after.jsonl', args.validated),
                         ('apply.sql', Path(__file__).with_name('apply.sql'))]:
        target = stage / name
        shutil.copyfile(source, target)
        target.chmod(0o600)
        os.chown(target, postgres.pw_uid, postgres.pw_gid)
    result = command('runuser', '-u', 'postgres', '--', 'psql', '-X', '-d', 'bokheim',
                     '-v', f'before={stage / "before.jsonl"}', '-v', f'after={stage / "after.jsonl"}',
                     '-f', str(stage / 'apply.sql'))
    print(result)
    print(f'Converted cloud state; {links} book aliases and {pins} catalog pins verified. Retained migration inputs: {stage}')


if __name__ == '__main__':
    main()
