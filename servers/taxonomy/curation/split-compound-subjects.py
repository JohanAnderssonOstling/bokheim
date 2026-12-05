#!/usr/bin/env python3
"""Preview or apply reviewed, code-preserving category splits.

The manifest pins the source image, parent edges and code ownership. Apply only
after previewing, with a new local backup directory for both authoring files.
Existing replacement subjects retain their IDs and attached subtrees. Removed
combined references resolve to the broader parent rather than guessing a side.
"""

import argparse
from collections import Counter, defaultdict
from functools import lru_cache
import hashlib
import json
from pathlib import Path
import sqlite3
import tempfile

ROOT = Path(__file__).resolve().parents[3]
DATA = ROOT / 'shared/subject-projection/data'
DATABASE = DATA / 'unified-taxonomy-v2.sqlite3'
ALIASES = DATA / 'reviewed-literature-path-aliases.json'
PLAN = DATA / 'compound-subject-splits-20261130.json'
CODE_TABLES = ('lcc_selector', 'lcc_range', 'bisac_selector', 'ddc_selector')


def require(condition, message):
    if not condition:
        raise ValueError(message)


def snapshot(db):
    tables = [r[0] for r in db.execute("SELECT name FROM sqlite_schema WHERE type='table'")]
    return {table: Counter(db.execute(f'SELECT * FROM "{table}"')) for table in tables}


def code_counts(db):
    result = {}
    for table in CODE_TABLES:
        columns = [r[1] for r in db.execute(f'PRAGMA table_info({table})')]
        owner = columns.index('concept_id')
        result[table] = Counter(row[:owner] + row[owner + 1:] for row in db.execute(f'SELECT * FROM {table}'))
    return result


def paths(db):
    labels = dict(db.execute('SELECT concept_id,preferred_label FROM concept'))
    parents = defaultdict(list)
    for child, parent in db.execute('SELECT concept_id,parent_concept_id FROM concept_parent ORDER BY ordinal'):
        parents[child].append(parent)
    visiting = set()

    @lru_cache(None)
    def routes(identity):
        require(identity not in visiting, f'Cycle at subject {identity}')
        visiting.add(identity)
        ancestors = parents[identity]
        found = tuple(f'{prefix} / {labels[identity]}' for parent in ancestors for prefix in routes(parent)) if ancestors else (labels[identity],)
        visiting.remove(identity)
        return found

    result = {}
    for identity in labels:
        for path in routes(identity):
            require(path not in result or result[path] == identity, f'Conflicting route: {path}')
            result[path] = identity
    return result


def label_conflicts(db):
    def normalized(label):
        return ' '.join(''.join(c if c.isalnum() or c in '#+' else ' ' for c in label.lower()).split())

    labels = {identity: normalized(label) for identity, label in db.execute('SELECT concept_id,preferred_label FROM concept')}
    siblings = {}
    conflicts = set()
    for child, parent in db.execute('SELECT concept_id,parent_concept_id FROM concept_parent'):
        key = (parent, labels[child])
        if key in siblings:
            conflicts.add(('siblings', parent, min(child, siblings[key]), max(child, siblings[key])))
        siblings[key] = child
    roots = {}
    for (identity,) in db.execute('SELECT concept_id FROM concept c WHERE NOT EXISTS(SELECT 1 FROM concept_parent p WHERE p.concept_id=c.concept_id)'):
        label = labels[identity]
        if label in roots:
            conflicts.add(('roots', min(identity, roots[label]), max(identity, roots[label])))
        roots[label] = identity
    return conflicts


def link(db, child, parent):
    if db.execute('SELECT 1 FROM concept_parent WHERE concept_id=? AND parent_concept_id=?', (child, parent)).fetchone():
        return
    ordinal = db.execute('SELECT coalesce(max(ordinal),-1)+1 FROM concept_parent WHERE concept_id=?', (child,)).fetchone()[0]
    db.execute('INSERT INTO concept_parent VALUES(?,?,?)', (child, parent, ordinal))


def move(db, child, old, parent):
    edge = db.execute('SELECT ordinal FROM concept_parent WHERE concept_id=? AND parent_concept_id=?', (child, old)).fetchone()
    require(edge is not None, f'Missing reviewed edge {child} -> {old}')
    existing = parent is not None and db.execute('SELECT 1 FROM concept_parent WHERE concept_id=? AND parent_concept_id=?', (child, parent)).fetchone()
    if parent is None or existing:
        db.execute('DELETE FROM concept_parent WHERE concept_id=? AND parent_concept_id=?', (child, old))
    else:
        db.execute('UPDATE concept_parent SET parent_concept_id=? WHERE concept_id=? AND parent_concept_id=?', (parent, child, old))


def transfer_mapping(db, table, raw, target, expected_codes):
    require(table in CODE_TABLES, f'Invalid code table: {table}')
    columns = [r[1] for r in db.execute(f'PRAGMA table_info({table})')]
    require(len(raw) == len(columns), f'Invalid reviewed {table} row')
    owner = columns.index('concept_id')
    # Match the reviewed row exactly, including nullable range bounds.
    where = ' AND '.join(f'{column} IS ?' for column in columns)
    count = db.execute(f'UPDATE {table} SET concept_id=? WHERE {where}', (target, *raw)).rowcount
    require(count == 1, f'Expected one reviewed {table} transfer, moved {count}')
    original = tuple(raw)
    replacement = original[:owner] + (target,) + original[owner + 1:]
    expected_codes[table][original] -= 1
    expected_codes[table][replacement] += 1


def migrate(db, plan, aliases):
    before = snapshot(db)
    before_paths = paths(db)
    before_codes = code_counts(db)
    before_conflicts = label_conflicts(db)
    require(db.execute("SELECT seq FROM sqlite_sequence WHERE name='concept'").fetchone()[0] == plan['baseline_sequence'], 'Concept sequence changed')
    expected_codes = {table: before[table].copy() for table in CODE_TABLES}
    renames = {}
    created = {}
    redirects = {}

    # Validate every reviewed source before changing any rows.
    for split in plan['splits']:
        old = split['old_id']
        require(db.execute('SELECT preferred_label FROM concept WHERE concept_id=?', (old,)).fetchone() == (split['old_label'],), f'Subject {old} changed')
        require([list(r) for r in db.execute('SELECT parent_concept_id,ordinal FROM concept_parent WHERE concept_id=? ORDER BY ordinal', (old,))] == split['parents'], f'Parents of {old} changed')
        selected = [child for group in split['replacements'] for child in group['children']]
        actual = [r[0] for r in db.execute('SELECT concept_id FROM concept_parent WHERE parent_concept_id=? ORDER BY concept_id', (old,))]
        require(len(selected) == len(set(selected)) and sorted(selected) == actual, f'Incomplete or duplicated branch partition for {old}')
        for table in CODE_TABLES:
            require(Counter(db.execute(f'SELECT * FROM {table} WHERE concept_id=?', (old,))) == Counter(tuple(r) for r in split['owned_mappings_before'][table]), f'Owned {table} rows of {old} changed')
        for group in split['replacements']:
            for child, expected in group['children_before'].items():
                require([list(r) for r in db.execute('SELECT parent_concept_id,ordinal FROM concept_parent WHERE concept_id=? ORDER BY ordinal', (int(child),))] == expected, f'Parents of {child} changed')
            if 'reuse_id' in group:
                require(group['id'] in group['children'], 'Reused replacement must belong to its branch partition')
                require(db.execute('SELECT preferred_label FROM concept WHERE concept_id=?', (group['id'],)).fetchone() == (group['before_label'],), f'Replacement {group["id"]} changed')

    for split in plan['splits']:
        old = split['old_id']
        parents = [r[0] for r in split['parents']]
        for group in split['replacements']:
            target, label = group['id'], group['label']
            if 'reuse_id' in group:
                db.execute('UPDATE concept SET preferred_label=?,normalized_label=? WHERE concept_id=?', (label, label.lower(), target))
                renames[target] = label
                move(db, target, old, parents[0] if parents else None)
                for parent in parents[1:]:
                    link(db, target, parent)
            else:
                allocated = db.execute('INSERT INTO concept(preferred_label,normalized_label) VALUES(?,?) RETURNING concept_id', (label, label.lower())).fetchone()[0]
                require(allocated == target, f'Expected new ID {target}, allocated {allocated}')
                created[target] = label
                for parent in parents:
                    link(db, target, parent)
            for child in group['children']:
                if child != target:
                    move(db, child, old, target)
            owned = group.get('owned_mappings', [])
            for table in CODE_TABLES:
                columns = [r[1] for r in db.execute(f'PRAGMA table_info({table})')]
                for raw in split['owned_mappings_before'][table]:
                    selected = owned == 'all' or ('selector' in columns and [table, raw[columns.index('selector')]] in owned)
                    if selected:
                        transfer_mapping(db, table, raw, target, expected_codes)
        # A combined mapping may belong to the broader parent rather than
        # either replacement. Each original row still has exactly one owner.
        for transfer in split.get('mapping_transfers', []):
            table = transfer['table']
            require(table in CODE_TABLES, f'Invalid code table: {table}')
            for raw in transfer['rows']:
                require(raw in split['owned_mappings_before'][table], f'Unreviewed {table} transfer')
                transfer_mapping(db, table, raw, transfer['destination_id'], expected_codes)
        require(not db.execute('SELECT 1 FROM concept_parent WHERE parent_concept_id=?', (old,)).fetchone(), f'Unmoved children of {old}')
        for table in CODE_TABLES:
            require(not db.execute(f'SELECT 1 FROM {table} WHERE concept_id=?', (old,)).fetchone(), f'Unallocated {table} rows of {old}')
        db.execute('DELETE FROM concept_parent WHERE concept_id=?', (old,))
        db.execute('DELETE FROM concept WHERE concept_id=?', (old,))
        redirects[old] = split['fallback_id']

    after = snapshot(db)
    require(code_counts(db) == before_codes, 'Code coverage or ownership multiplicity changed')
    for table in CODE_TABLES:
        require(after[table] == +expected_codes[table], f'Unexpected code ownership changes in {table}')
    for table in before.keys() - {'concept', 'concept_parent', 'sqlite_sequence', *CODE_TABLES}:
        require(before[table] == after[table], f'Unexpected changes to {table}')
    expected_concepts = before['concept'].copy()
    for row in before['concept']:
        identity = row[0]
        if identity in redirects:
            expected_concepts[row] -= 1
        elif identity in renames:
            expected_concepts[row] -= 1
            expected_concepts[identity, renames[identity], renames[identity].lower()] += 1
    for identity, label in created.items():
        expected_concepts[identity, label, label.lower()] += 1
    require(after['concept'] == +expected_concepts, 'Unexpected concept changes')
    new_conflicts = label_conflicts(db) - before_conflicts
    require(not new_conflicts, f'New conflicting category titles: {sorted(new_conflicts)}')
    require(db.execute('PRAGMA integrity_check').fetchall() == [('ok',)], 'Database integrity check failed')
    require(not db.execute('PRAGMA foreign_key_check').fetchall(), 'Invalid parent or selector references')
    after_paths = paths(db)
    alias_map = {entry['path']: redirects.get(entry['concept_id'], entry['concept_id']) for entry in aliases['aliases']}
    additions = 0
    for path, identity in before_paths.items():
        destination = redirects.get(identity, identity)
        if after_paths.get(path) != destination:
            require(path not in after_paths, f'Former path now names a different concept: {path}')
            alias_map[path] = destination
            additions += 1
    for old, destination in redirects.items():
        alias_map[f'concept:{old}'] = destination
    retained = {row[0] for row in after['concept']}
    require(all(destination in retained for destination in alias_map.values()), 'Alias points to a missing subject')
    require(all(path not in after_paths or after_paths[path] == destination for path, destination in alias_map.items()), 'Alias conflicts with a canonical subject path')
    aliases = dict(aliases)
    aliases['description'] += plan.get('alias_description', ' Compound category splits, single-owner code transfers and broader-parent legacy redirects are recorded in compound-subject-splits-20261130.json.')
    old_order = list(dict.fromkeys(entry['path'] for entry in aliases['aliases']))
    order = old_order + sorted(alias_map.keys() - set(old_order))
    aliases['aliases'] = [{'path': path, 'concept_id': alias_map[path]} for path in order]
    reused = sum('reuse_id' in group for split in plan['splits'] for group in split['replacements'])
    return aliases, {'splits': len(redirects), 'created_categories': len(created), 'reused_categories': reused, 'former_paths_preserved': additions, 'legacy_id_redirects': len(redirects), 'code_rows_duplicated': 0, 'code_rows_lost': 0}


def replace_text(path, content):
    with tempfile.NamedTemporaryFile(mode='w', encoding='utf-8', dir=path.parent, prefix=path.name + '.', suffix='.partial', delete=False) as stream:
        temporary = Path(stream.name)
        stream.write(content)
    try:
        temporary.chmod(path.stat().st_mode & 0o777)
        temporary.replace(path)
    finally:
        temporary.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--plan', type=Path, default=PLAN, help='Reviewed split manifest (defaults to the original nineteen splits)')
    parser.add_argument('--apply', action='store_true')
    parser.add_argument('--backup-dir', type=Path)
    args = parser.parse_args()
    plan = json.loads(args.plan.read_text())
    alias_bytes = ALIASES.read_bytes()
    require(hashlib.sha256(DATABASE.read_bytes()).hexdigest() == plan['database_sha256'], 'Source database changed since review')
    require(hashlib.sha256(alias_bytes).hexdigest() == plan['aliases_sha256'], 'Reviewed aliases changed since review')
    source = sqlite3.connect(DATABASE.resolve().as_uri() + '?mode=ro', uri=True)
    db = sqlite3.connect(':memory:')
    db.execute('PRAGMA temp_store=MEMORY')
    source.backup(db)
    db.execute('PRAGMA foreign_keys=ON')
    db.execute('BEGIN IMMEDIATE')
    aliases, report = migrate(db, plan, json.loads(alias_bytes))
    db.commit()
    alias_text = json.dumps(aliases, ensure_ascii=False, indent=2) + '\n'
    if args.apply:
        require(args.backup_dir is not None and not args.backup_dir.exists(), '--apply requires a new --backup-dir')
        args.backup_dir.mkdir(parents=True)
        with sqlite3.connect(args.backup_dir / DATABASE.name) as backup:
            source.backup(backup)
        (args.backup_dir / ALIASES.name).write_bytes(alias_bytes)
        source.close()
        with sqlite3.connect(DATABASE) as destination:
            destination.execute('PRAGMA temp_store=MEMORY')
            destination.execute('PRAGMA foreign_keys=ON')
            destination.execute('BEGIN IMMEDIATE')
            actual_aliases, actual_report = migrate(destination, plan, json.loads(alias_bytes))
            require(actual_report == report and actual_aliases == aliases, 'Application differs from preview')
            try:
                replace_text(ALIASES, alias_text)
                destination.commit()
            except BaseException:
                replace_text(ALIASES, alias_bytes.decode('utf-8'))
                raise
    print(json.dumps({'preview': not args.apply, **report}, indent=2))


if __name__ == '__main__':
    main()
