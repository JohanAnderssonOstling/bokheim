#!/usr/bin/env python3
"""Report direct children whose preferred title exactly matches their parent's."""

import argparse
from contextlib import closing
import csv
from pathlib import Path
import sqlite3
import sys

ROOT = Path(__file__).resolve().parents[3]
DATABASE = ROOT / 'shared/subject-projection/data/unified-taxonomy-v2.sqlite3'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--database', type=Path, default=DATABASE)
    args = parser.parse_args()

    with closing(sqlite3.connect(args.database.resolve().as_uri() + '?mode=ro', uri=True)) as db:
        matches = db.execute('''
            SELECT parent.concept_id, parent.preferred_label,
                   child.concept_id, child.preferred_label
            FROM concept_parent edge
            JOIN concept parent ON parent.concept_id = edge.parent_concept_id
            JOIN concept child ON child.concept_id = edge.concept_id
            WHERE child.preferred_label COLLATE BINARY = parent.preferred_label
            ORDER BY parent.preferred_label COLLATE BINARY, parent.concept_id, child.concept_id
        ''').fetchall()

    writer = csv.writer(sys.stdout, delimiter='\t', lineterminator='\n')
    writer.writerow(('parent_id', 'parent_title', 'child_id', 'child_title'))
    writer.writerows(matches)
    print(f'{len(matches)} exact parent–child title matches', file=sys.stderr)
    return 1 if matches else 0


if __name__ == '__main__':
    sys.exit(main())
