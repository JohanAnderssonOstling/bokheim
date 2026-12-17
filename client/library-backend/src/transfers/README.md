# Asset transfer

Executes typed book and cover operations on the library thread.
`library/background.rs` owns the batch lifecycle; `replication/engine.rs` owns
state exchange and `placement/asset_workflow.rs` completes local file changes.

- `LibraryResources` transfer methods: bounded manifest negotiation, credential renewal,
  cover presence validation, native book uploads with concurrency four, browser
  uploads sequentially, and rejected cover batch isolation.
- `books`: verified uploads and native downloads, checksums, guarded revision
  completion, conditional placement, and browser Blob uploads.
- `thumbnails`: cover upload/download batches, response validation, local cover
  recovery and partial batch commits. Hosts supply resizing and notifications.
- `thumbnail_jobs`: local cover preparation using the host CPU capability.
- `policy` and `deadline`: transfer time limits and cancellation cleanup.
- Backend errors retain their causes; authentication renewal and rejected cover-batch
  splitting are decided at their request boundaries.

The backend owns the asset pass and its retry schedule. Pending work comes from
bounded database pages; this module owns no job queue, driver, history or retry
holds. Upload negotiation commits one batch; individual book transfers commit
as they finish. Cover transfers commit successfully stored items even if later
items in the response fail. Database methods recheck the captured versions and
placements, and no transaction spans a network await.

Cover jobs write their files directly without leases. Browser imports store
book bytes in OPFS; books without local bytes are streamed instead of downloaded.

## State and recovery ownership

| State | Owner and recovery rule |
| --- | --- |
| Synchronized register values | Canonical register storage in `library-database::sync`; the Rust write transaction tracks changed addresses and projects them before commit. Dropping it discards both the SQLite edits and pending projections. |
| Unpublished changes | `sync_outbox` owns publication sequence and frozen request data. Acknowledgment removes only completed sequences; newer edits remain queued. |
| Pull progress | The durable pull cursor advances after exchange and required file work succeed. Cursor recovery remains durable until canonical state has been queued for publication. |
| Physical file work | Database placement intents and local observations survive restart. File operations finish before their completion is committed; observed files are reconciled by scanning. |
| Cover preparation | `book_transfer.cover_state = 'pending'` survives failure. Completion records ready, no-cover, or remote ownership after checking current work. |
| Text search | The index is disposable. Missing or stale `book_text_state` revisions select extraction; completion checks the captured source revision. |
| Metadata enrichment | Database candidates and `enrichment_retry_at` select work; an in-memory batch is only a wakeup or a narrower scope. |
| Asset transfer | Upload intents and remote-presence facts select bounded passes. Completion checks the captured intent and placement; explicit download requests belong to the current session. |

Foreground folder and book edits share the library command flow used by Trash:
validate storage access, commit the logical edit and capture its affected scope,
announce the durable intent, then finish the scoped file changes and schedule
preparation or recovery. New folders and copied trees supply their scope after
creation; moves and removals capture it before changing the tree.
The same scoped file reconciler handles commands, recovery, and replicated changes. A file
failure leaves durable pending work; it does not roll back the committed edit.
Moves retain a source until a verified destination is available. Folder copies
can finish incrementally rather than publishing an entire tree in one rename.

Native folder imports use selected-path discovery and inspection, sharing scan
admission and checksum persistence. Explicit imports may restore removed books;
automatic scans respect tombstones. Selected-path admission never reconciles
missing files outside the selection. Reimports use shared book paths to find
missing copies; moved paths stay with ordinary file reconciliation. Native moves
reuse their prepublication inspection and retire an external source only after admission succeeds.
Placement copies and retained-source checks share verified source selection; a
move carries that verified revision through publication without hashing it again.
Native library transfers carry metadata and reading state with their byte source.
Upload selection and library exports do not wait for physical reconciliation.
They read recorded source locations and verify the requested bytes; export metadata
is read in command order before opening its source.
Browser saves stage verified bytes directly, using the same local-or-canonical
checksum selection without decoding transfer metadata or keeping a source enum.
Both hosts share download attempt ownership, actual-availability completion,
failure notifications, and preparation scheduling. Book reads and copies can fail if their source file is removed.
Staged bytes have one `StagedBook` owner across native storage and OPFS. Its
checksum and length supply import commit facts directly; logical identity and
inspection metadata remain explicit inputs. Browser staging routes share the
same final construction after hashing and byte verification.
Native imports finish file placement before entering the scanner's discovery,
inspection, and batched registration path. A single file uses the same path as
an imported folder or a full scan. Only a complete scan checks for missing files.
Reader notes and supplied catalog records are applied after book registration.
Invalid imported files remain at their destination without a book record.

Staged imports and inspected filesystem batches carry `ImportCommit` through
admission and local observation recording, sharing inspection normalization and
identity binding. Normalization produces `BookAddition` directly, the same record
carried by library transfers. Both sources share lifecycle and first-record
admission; inspection credits and transferred reading state keep their own rules.
File preparation consumes the database snapshot and occupied names directly.
Native download planning selects one live destination and rechecks that same
directory before publication. It shares live-placement resolution and occupied-name
queries with local reads and file operations, without duplicating download metadata per directory.
Downloads and native reconciliation pass their snapshots and
`PublishedStagedBook` directly, without separate completion records. File
observation recording owns availability, fingerprints, and physical-size updates
together; retained source paths remain separate from current placement status.
Directory discovery reuses the physical directory record used
by explicit creation. Browser folder imports create or reuse the selected tree
in one transaction and request publication once; invalid child names are reported
individually, while database failures roll back the directory batch.

Replication exchanges and commits state. The calling library operation owns
file completion, including after partially successful exchanges, and marks a
pull complete only after required local file work succeeds. Scan callers finish
file work once after the walk, including after an admission error.

A full refresh, including startup, finishes local file work and discovers pending
covers and missing or stale indexes from SQLite before network exchange. Failed
preparation remains eligible for the next refresh without a separate memory
failure list. Imports, downloads, and file completion only schedule affected
books; the batch loop owns cover generation and text indexing. Cover selection
reads pending work directly, without directory or per-book file-work checks.
Missing sources and read failures leave the job pending. Preparation runs in
the batch flow, outside the sync exchange lock. The
request batch coalesces book IDs and pull intent; it is not a second durable work
queue.
Normal batches reconcile only their affected books, including the previous
identity when an imported path replaces a book. Successful foreground file
commands request asset passes without another file sweep. Foreground completion
queues publication and any preparation together, and marks failures for one full
local recovery pass. A full local recovery does not itself request a remote pull;
refreshes and startup still recover all pending file and directory work.
The local phases also run while signed out. Prepared text-index tasks retain
format and source revision through extraction; the final write still checks
that revision. Metadata enrichment consumes one database page at a time.

Reading-position and chapter-status edits request publication only. That wakeup
coalesces with broader requests but does not by itself reconcile files, generate
covers, discover remote artwork, run transfers, or wake explicit downloads.
Refresh scope is separate from the network policy for applying incoming pages.
Metadata enrichment and server-artwork discovery share that book scope: a full
refresh visits the library, a partial batch visits its changed books, and an
empty partial scope performs no artwork-presence requests. Pending cover
transfers retain their independent database-backed retry pass.

Upload eligibility is computed from current directory and per-book file work
when selecting upload pages. There is no stored preparation marker or captured
membership list. Pages containing only blocked books are skipped so later
eligible uploads are still visited. Upload intent IDs, byte verification, and
conditional completion continue to protect in-flight operations. Device-local
schema 76 upgrades to 77 by removing the marker and retaining queued uploads and
the monotonic upload clock; the network protocol is unchanged.

Full sync and outbox-only sync share one exchange loop. Outbox-only operation
acknowledges local publications and ignores incoming pages, including their
cursor and continuation flag. An inactive library therefore cannot consume
remote state merely because it has local changes to publish.
Bounded outbox pages feed the request batcher directly. It owns buffered
publications, enforces request limits, and drops queued fields of rejected book
creations; later pages skip those fields for the rest of the exchange.

Runtime policy caches, the active-scan flag, and the latest upload-quota result
remain in memory: they coordinate live operations or describe the last remote
attempt. They do not replace database policy, filesystem observations, or upload
intents. Search indexes and local placement projections likewise remain distinct
from canonical synchronized state and actual disk contents.

## Identity ownership

`BookId` identifies the logical book used by annotations, positions, placements,
and sync. `ContentHash` identifies particular bytes. A local PDF annotation
export changes the local byte alias while retaining its book ID; it does not
author a new synchronized content revision. The first verified canonical upload
is immutable. An embedded PDF marker is a recovery hint, not proof of canonical
bytes.

Imports and filesystem scans use `Database::resolve_observed_content` for the
same identity rules. An audiobook's unchanged placement retains its known book
ID; otherwise byte identity and the package-independent recording fingerprint
resolve the book. PDF hints apply only to ordinary byte-backed content. Explicit
catalog and transfer identities remain explicit. Ambiguous byte aliases cannot
by themselves select an existing logical book.
