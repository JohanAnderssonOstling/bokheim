# Taxonomy data and viewer

The immutable curated taxonomy is bundled locally by default. Its subjects use
positive `i64` IDs in Rust, JSON numbers in the taxonomy contract, and SQLite
`INTEGER` keys in both taxonomy artifacts and library assignments. Paths are
presentation routes; multiple paths can refer to the same subject ID.

Taxonomy format 5 requires integer IDs and stores selectors without ordinals.
Parent edges have no stored display order. The standalone viewer sorts roots and
children alphabetically for predictable browsing. Existing subjects retain their assigned
IDs when their labels, parents or selectors change. Allocate new IDs centrally
in the curated database with `INSERT INTO concept(preferred_label) VALUES (?)
RETURNING concept_id`; preserve the `AUTOINCREMENT` sequence and never renumber
subjects or reuse deleted IDs. Clients consume the published IDs and do not
allocate them. Shared master/curated subjects use the same IDs; importing a new
master revision must preserve those identities.

An ancestor and descendant may share a preferred label when they have distinct
IDs and mappings: their full paths remain different. Sibling labels must remain
distinct so that a textual path identifies one subject.

Audit direct parent–child title repetitions across every level with:

```sh
python3 servers/taxonomy/curation/audit-parent-child-titles.py
```

This read-only curation check reports both IDs and titles, and exits with status
1 when matches need review (0 when none exist). Matching is exact, including
case, whitespace and punctuation. These findings do not block runtime loading.
Use `--database PATH` to audit another taxonomy database.

The reviewed fixes for the two title repetitions are recorded in
`shared/subject-projection/data/parent-child-title-fixes-20261130.json`.
`resolve-repeated-parent-titles.py` previews the pinned source; apply it once
with `--apply --backup-dir NEW_LOCAL_DIRECTORY`. Administration retains coded
ID 2170, absorbs the grouping's children, and receives a redirect from retired
ID 54992. ID 4408 becomes Mass Communication; its three broad LCC ranges move
intact to Communication (55000), and Oral Communication & Speech (53391) moves
under Speech (3830). Codes are transferred without duplication, and former
paths remain available as aliases.

The nineteen reviewed compound-category splits are recorded in
`shared/subject-projection/data/compound-subject-splits-20261130.json`.
Preview against the pinned pre-migration source with:

```sh
python3 servers/taxonomy/curation/split-compound-subjects.py
```

Apply once with `--apply --backup-dir NEW_LOCAL_DIRECTORY`. The migration backs
up both authoring files, retains existing subject IDs and subtrees, and allocates
new IDs for missing replacement categories. Every classification row retains
its ownership count; only the reviewed geography and Reference/Essays rows
transfer owners. Former paths retain their subject identities. References to a
retired combined category resolve to its broader parent; the former Geography
& Travel root resolves to Geography, matching its owned classifications.

Five further splits are recorded in
`shared/subject-projection/data/ampersand-subject-splits-20261130.json`:
Genealogy/Heraldry, Museums/Collecting, Care/Professions, Security/Conflict and
Relationships/Identity. Preview against that manifest's pinned source with:

```sh
python3 servers/taxonomy/curation/split-compound-subjects.py \
  --plan shared/subject-projection/data/ampersand-subject-splits-20261130.json
```

Apply once by adding `--apply --backup-dir NEW_LOCAL_DIRECTORY`. Heraldry,
Collecting and Security retain their existing IDs and subtrees; seven new
categories receive centrally allocated IDs. Genealogy owns the original CS
mappings. The combined Genealogy/Heraldry and Museums/Collecting mappings move
once to Reference. All other code ownership stays unchanged, and retired
combined IDs redirect to their broader parent. Former paths remain aliases.

The `*-v2.sqlite3` artifact filenames remain, and their internal
`taxonomy_meta.format_version` is 1. Historical curation reports describe
earlier source data and are not input to the release build.

Generate the self-contained viewer with:

```sh
python3 servers/taxonomy/curation/generate-viewer.py
```

After curation, if the local classification cache is unavailable, generate with
`--without-usage`. This hides historical counts and shows that counts await a
refresh. The generator reads the current structured LCC boundaries and also
accepts the older range layouts; original labels appear when stored.

Open `servers/taxonomy/curation/taxonomy-viewer.html` in a browser. It reads
`data/unified-taxonomy-v2.sqlite3` and the OpenLibrary usage TSV. The complete
classification graph is stored separately in `data/master-taxonomy-v2.sqlite3`.
The viewer shows direct hits, descendant hits and combined LCC/BISAC selector
counts. Each subject displays its original source label when available and
human-readable LCC/BISAC descriptions alongside the selectors; search also
matches those names and codes.

Generate the complete original LCC viewer with:

```sh
python3 servers/taxonomy/curation/generate-lcc-viewer.py
```

Open `servers/taxonomy/curation/lcc-viewer.html` to browse the complete
non-obsolete LCC caption hierarchy independently of the curated taxonomy. It
is generated from the local MDSConnect reference database, which contains
fuller structural detail than the reduced 2024 outline extract.

Generate the original BISAC hierarchy viewer with:

```sh
python3 servers/taxonomy/curation/generate-bisac-viewer.py
```

Open `servers/taxonomy/curation/bisac-viewer.html` to browse BISAC headings
and their exact selectors independently of the curated taxonomy.
