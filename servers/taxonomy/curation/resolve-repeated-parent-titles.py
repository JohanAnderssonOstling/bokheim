#!/usr/bin/env python3
"""Preview or apply the reviewed Administration merge and Communication fix."""

import argparse
from collections import Counter
from contextlib import closing
import hashlib
import importlib.util
import json
from pathlib import Path
import sqlite3

HERE = Path(__file__).resolve().parent
DATA = HERE.parents[2] / 'shared/subject-projection/data'
DATABASE = DATA / 'unified-taxonomy-v2.sqlite3'
ALIASES = DATA / 'reviewed-literature-path-aliases.json'
PLAN = DATA / 'parent-child-title-fixes-20261130.json'
MIGRATION = DATA / 'migrations/20261130_resolve_repeated_parent_titles.sql'

# Reuse the existing migration's snapshot, route and atomic-write safeguards.
spec = importlib.util.spec_from_file_location('compound_splits', HERE / 'split-compound-subjects.py')
helpers = importlib.util.module_from_spec(spec)
spec.loader.exec_module(helpers)
require = helpers.require


def migrate(db, aliases, sql):
    before = helpers.snapshot(db)
    old_paths = helpers.paths(db)
    before_codes = helpers.code_counts(db)
    old_conflicts = helpers.label_conflicts(db)
    # Execute each statement inside the caller's transaction; executescript
    # would implicitly commit before applying the migration.
    statement = ''
    for line in sql.splitlines(keepends=True):
        statement += line
        if sqlite3.complete_statement(statement):
            db.execute(statement)
            statement = ''
    require(not statement.strip(), 'Incomplete migration statement')

    after = helpers.snapshot(db)
    require(helpers.code_counts(db) == before_codes, 'Lost or duplicated classification rows')
    for table in helpers.CODE_TABLES:
        expected = before[table].copy()
        if table == 'lcc_range':
            for row in before[table]:
                if row[0] == 4408:
                    expected[row] -= 1
                    expected[(55000, *row[1:])] += 1
        require(after[table] == +expected, f'Unexpected ownership changes: {table}')
    expected = before['concept'].copy()
    expected[(54992, 'Administration', 'administration')] -= 1
    expected[(4408, 'Communication', 'communication')] -= 1
    expected[(4408, 'Mass Communication', 'mass communication')] += 1
    require(after['concept'] == +expected, 'Unexpected subject changes')
    expected = Counter()
    for child, parent, ordinal in before['concept_parent']:
        if (child, parent) == (2170, 54992):
            continue
        if child == 54992:
            child = 2170
        if parent == 54992:
            parent = 2170
        if (child, parent) == (53391, 4408):
            parent = 3830
        expected[(child, parent, ordinal)] += 1
    require(after['concept_parent'] == expected, 'Unexpected hierarchy changes')
    for table in before.keys() - {'concept', 'concept_parent', *helpers.CODE_TABLES}:
        require(before[table] == after[table], f'Unexpected changes: {table}')
    require(not (helpers.label_conflicts(db) - old_conflicts), 'New sibling or root title collision')
    require(not db.execute('''
        SELECT 1 FROM concept_parent e
        JOIN concept c ON c.concept_id=e.concept_id
        JOIN concept p ON p.concept_id=e.parent_concept_id
        WHERE c.preferred_label COLLATE BINARY=p.preferred_label
    ''').fetchone(), 'Exact parent-child title repetition remains')
    require(db.execute('PRAGMA integrity_check').fetchall() == [('ok',)], 'Database integrity failed')
    require(not db.execute('PRAGMA foreign_key_check').fetchall(), 'Invalid relationships')

    new_paths = helpers.paths(db)
    redirect = lambda identity: 2170 if identity == 54992 else identity
    alias_map = {entry['path']: redirect(entry['concept_id']) for entry in aliases['aliases']}
    changed_paths = 0
    for path, identity in old_paths.items():
        destination = redirect(identity)
        if new_paths.get(path) != destination:
            require(path not in new_paths, f'Former path now names another subject: {path}')
            require(path not in alias_map or alias_map[path] == destination, f'Conflicting former path: {path}')
            alias_map[path] = destination
            changed_paths += 1
    alias_map['concept:54992'] = 2170
    identities = {row[0] for row in after['concept']}
    require(all(identity in identities for identity in alias_map.values()), 'Alias target missing')
    require(all(path not in new_paths or new_paths[path] == identity for path, identity in alias_map.items()), 'Alias conflicts with canonical path')
    result = dict(aliases)
    result['description'] += ' Administration merge and Communication/Speech scope fixes are recorded in parent-child-title-fixes-20261130.json.'
    order = list(dict.fromkeys(entry['path'] for entry in aliases['aliases']))
    order += sorted(alias_map.keys() - set(order))
    result['aliases'] = [{'path': path, 'concept_id': alias_map[path]} for path in order]
    return result, {
        'retired_id_redirect': {'54992': 2170},
        'renamed_id': 4408,
        'speech_branch_id': 53391,
        'general_communication_ranges_transferred': 3,
        'former_paths_preserved': changed_paths,
        'remaining_exact_parent_child_title_matches': 0,
        'code_rows_lost': 0,
        'code_rows_duplicated': 0,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--apply', action='store_true')
    parser.add_argument('--backup-dir', type=Path)
    args = parser.parse_args()
    plan = json.loads(PLAN.read_text())
    alias_bytes = ALIASES.read_bytes()
    sql = MIGRATION.read_text()
    for path, expected in ((DATABASE, plan['database_sha256']), (ALIASES, plan['aliases_sha256']), (MIGRATION, plan['migration_sha256'])):
        require(hashlib.sha256(path.read_bytes()).hexdigest() == expected, f'Reviewed source changed: {path}')
    with closing(sqlite3.connect(DATABASE.resolve().as_uri() + '?mode=ro', uri=True)) as source:
        with closing(sqlite3.connect(':memory:')) as preview:
            source.backup(preview)
            preview.execute('PRAGMA foreign_keys=ON')
            with preview:
                aliases, report = migrate(preview, json.loads(alias_bytes), sql)
        if args.apply:
            require(args.backup_dir is not None and not args.backup_dir.exists(), '--apply requires a new --backup-dir')
            args.backup_dir.mkdir(parents=True)
            with closing(sqlite3.connect(args.backup_dir / DATABASE.name)) as backup:
                source.backup(backup)
            (args.backup_dir / ALIASES.name).write_bytes(alias_bytes)
            with closing(sqlite3.connect(DATABASE)) as destination:
                destination.execute('PRAGMA foreign_keys=ON')
                with destination:
                    destination.execute('BEGIN IMMEDIATE')
                    actual_aliases, actual_report = migrate(destination, json.loads(alias_bytes), sql)
                    require(actual_aliases == aliases and actual_report == report, 'Application differs from preview')
                    try:
                        helpers.replace_text(ALIASES, json.dumps(aliases, ensure_ascii=False, indent=2) + '\n')
                        destination.commit()
                    except BaseException:
                        helpers.replace_text(ALIASES, alias_bytes.decode('utf-8'))
                        raise
    print(json.dumps({'preview': not args.apply, **report}, indent=2))


if __name__ == '__main__':
    main()
