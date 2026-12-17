#!/usr/bin/env python3
"""Copy a schema-1 answer overlay and upgrade classification provenance to schema 2."""
import argparse
import json
from pathlib import Path
import shutil
import sqlite3
import time

COLUMNS = {'isbn_answer': 'answer', 'edition_candidate': 'classifications',
           'authority_title': 'codes', 'answer_classification': 'classifications',
           'answer_provider': 'classifications'}
UNITS = dict(zip((
    'openlibrary_declared_work_lcc', 'verified_matching_edition_classifications',
    'verified_year_variant_classifications', 'verified_short_credit_edition_classification',
    'verified_filename_surname_title_classification', 'verified_unique_title_classification',
    'local_bibliographic_print_isbn_verified_title_author', 'local_bibliographic_isbn_reference',
    'local_title_author_after_isbn_miss'), (
    'OpenLibraryDeclaredWorkLcc', 'VerifiedMatchingEditions', 'VerifiedYearVariants',
    'VerifiedShortCreditEdition', 'VerifiedFilenameSurnameTitle', 'VerifiedUniqueTitle',
    'LocalPrintIsbnVerifiedTitleAuthor', 'LocalIsbnReference', 'LocalTitleAuthorAfterIsbnMiss')))


def method(value):
    if not isinstance(value, str):
        raise ValueError('Schema-1 classification methods must be strings')
    if value in UNITS:
        return UNITS[value]
    for prefix, provider in [('library_of_congress', 'LibraryOfCongress'),
                             ('wikidata', 'Wikidata'), ('openlibrary_work', 'OpenLibraryWork')]:
        start = prefix + '_title_author:'
        if value.startswith(start):
            return {'TitleAuthor': {'provider': provider, 'record_id': value[len(start):]}}
    for prefix, variant, field in [('loc_api_isbn:', 'LibraryOfCongressIsbn', 'record_id'),
                                   ('librarything_isbn:', 'LibraryThingIsbn', 'work_id'),
                                   ('direct_edition_lcc:', 'DirectEditionLcc', 'notation'),
                                   ('verified_sibling_subject_consensus:', 'SiblingSubjectConsensus', 'support')]:
        if value.startswith(prefix):
            return {variant: {field: value[len(prefix):]}}
    if value.startswith('wikidata:direct:'):
        parts = value[len('wikidata:direct:'):].split(':', 1)
        if len(parts) == 2:
            return {'WikidataDirect': dict(zip(('entity', 'property'), parts))}
    return {'Unknown': value}


def convert(value):
    if isinstance(value, list):
        return [convert(item) for item in value]
    if isinstance(value, dict):
        return {key: method(item) if key == 'method' else convert(item) for key, item in value.items()}
    return value


def quoted(name):
    return '"' + name.replace('"', '""') + '"'


def upgrade(source, output):
    source = source.resolve(strict=True)
    if output.exists():
        raise ValueError('Output must be a fresh path; published answer files are immutable')
    original = sqlite3.connect(source.as_uri() + '?mode=ro', uri=True)
    if original.execute('SELECT schema_version FROM snapshot').fetchone() != (1,):
        raise ValueError('Expected answer schema 1')
    base = json.loads(original.execute('SELECT base FROM answer_overlay WHERE singleton=1').fetchone()[0])
    base_path = Path(base['path'])
    status = base_path.stat()
    if (status.st_size, status.st_mtime_ns) != (base['bytes'], int(base['modified_ns'])):
        raise ValueError('The immutable base no longer matches the overlay')
    original.close()
    required = source.stat().st_size + 2 * 1024**3
    if shutil.disk_usage(output.parent).free < required:
        raise ValueError('Insufficient local storage for a new overlay and conversion journal')
    identity = (source.stat().st_size, source.stat().st_mtime_ns)
    print(f'Copying immutable overlay: {source}', flush=True)
    shutil.copyfile(source, output)
    output.chmod(0o644)
    c = sqlite3.connect(output)
    c.execute('PRAGMA journal_mode=DELETE')
    c.execute('PRAGMA synchronous=FULL')
    c.execute('PRAGMA cache_size=-65536')
    c.execute('ATTACH DATABASE ? AS base', (base_path.as_uri() + '?mode=ro',))
    report = {'source': str(source), 'base': base, 'output': str(output), 'tables': {}}
    byte_change = 0
    for table, field in COLUMNS.items():
        base_info = c.execute(f'PRAGMA base.table_info({quoted(table)})').fetchall()
        info = c.execute(f'PRAGMA main.table_info({quoted("delta_" + table)})').fetchall()
        if not info:
            raise ValueError(f'Missing expected overlay table: {table}')
        if not base_info and table not in ('answer_classification', 'answer_provider'):
            raise ValueError(f'Missing required base table: {table}')
        names = [row[1] for row in info]
        keys = [row[1] for row in sorted(info, key=lambda row: row[5]) if row[5]]
        if not keys or field not in names:
            raise ValueError(f'Unsupported table shape: {table}')
        key_sql = ','.join(quoted(key) for key in keys)
        all_sql = ','.join(quoted(name) for name in names)
        placeholders = ','.join('?' for _ in keys)
        changed = 0
        for database, actual in [('main', 'delta_' + table), ('base', table)]:
            if database == 'base' and not base_info:
                continue
            last = None
            while True:
                where = f'instr(CAST(t.{quoted(field)} AS TEXT),\'"method"\')>0'
                arguments = []
                if last is not None:
                    where += f' AND ({key_sql})>({placeholders})'
                    arguments.extend(last)
                if database == 'base':
                    matches = ' AND '.join(f'k.{quoted(key)}=t.{quoted(key)}' for key in keys)
                    where += f' AND NOT EXISTS(SELECT 1 FROM main.{quoted("overlay_key_" + table)} k WHERE {matches})'
                rows = c.execute(f'SELECT {all_sql} FROM {database}.{quoted(actual)} t WHERE {where} ORDER BY {key_sql} LIMIT 1000', arguments).fetchall()
                if not rows:
                    break
                with c:
                    for row in rows:
                        values = list(row)
                        raw = values[names.index(field)]
                        payload = json.dumps(convert(json.loads(raw)), ensure_ascii=False, separators=(',', ':'))
                        values[names.index(field)] = payload.encode() if isinstance(raw, bytes) else payload
                        c.execute(f'INSERT OR REPLACE INTO main.{quoted("delta_" + table)}({all_sql}) VALUES({",".join("?" for _ in names)})', values)
                        key_values = tuple(row[names.index(key)] for key in keys)
                        c.execute(f'INSERT OR IGNORE INTO main.{quoted("overlay_key_" + table)}({key_sql}) VALUES({placeholders})', key_values)
                        if table == 'isbn_answer':
                            byte_change += len(payload.encode()) - len(raw if isinstance(raw, bytes) else raw.encode())
                        changed += 1
                last = tuple(rows[-1][names.index(key)] for key in keys)
                print(f'{table}: {changed} converted records', flush=True)
        report['tables'][table] = changed
    with c:
        c.execute('UPDATE snapshot SET schema_version=2 WHERE singleton=1')
        c.execute('UPDATE answer_build SET json_bytes=json_bytes+? WHERE singleton=1', (byte_change,))
    if c.execute('PRAGMA main.quick_check').fetchall() != [('ok',)]:
        raise ValueError('Converted overlay failed SQLite integrity verification')
    c.close()
    if identity != (source.stat().st_size, source.stat().st_mtime_ns):
        raise ValueError('Source changed during conversion; do not activate the output')
    report['created_at_unix'] = int(time.time())
    report['isbn_json_byte_change'] = byte_change
    output.with_suffix(output.suffix + '.conversion.json').write_text(json.dumps(report, indent=2) + '\n')
    output.chmod(0o444)
    print(json.dumps(report, indent=2), flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    upgrade(args.source, args.output)
