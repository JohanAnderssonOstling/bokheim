# Client platform runtime

Provides the application's platform services, including native/browser execution,
storage, conventional desktop locations, mounted-device discovery, and browser
host initialization. It has no dependency on library persistence or application
services.

The `host` feature enables the concrete platform adapters used by application
startup. Browser tab ownership, worker creation, and storage initialization live
in the web adapter, exposed directly through the runtime. The application supplies
its Wasm entry point, assembles services after platform initialization, and owns
startup results and shutdown.
The `kobo` feature forwards on-device support to the Kobo adapter.

Shared primitives live in `crates/core` and are re-exported here. Platform
implementations and their protocol contracts depend on that core directly, so
the runtime can call platform adapters without a dependency cycle. Both access
paths use the same executor, storage handles, and process-wide runtime state.
Automatic transfers are allowed on metered connections; there is no network-cost
monitor or transfer-policy preference.

The `executor` functions use one process-wide Tokio runtime on native hosts.
`run_blocking` uses its blocking pool regardless of the caller's runtime context.
Each registry admits its own workflows in order; preference stores serialize
their own writes. Native operations use the existing blocking pool. Larger
database batches wait for FIFO connection admission before entering that pool. Short foreground calls execute
inline on native callers through a separate connection with no busy wait.
Browser calls cross the OPFS worker boundary, where synchronous commands execute
in submission order without a task or timer for each batch. Native foreground
calls return contention errors immediately instead of waiting behind imports or
synchronization.

Native tasks run on the backend runtime; browser tasks stay on their local
event loop. Application construction prepares background work; the host starts
it explicitly after accepting startup. Executors have no startup gate.
`executor::submit` returns an accepted operation's result while retaining
its owner until completion, even when the caller drops the result future.

`executor::ServiceHandle` moves owned Rust arguments to an event-loop owner
and returns typed results through Tokio oneshot channels. The future is created
on its owner, allowing browser resources to remain local. Accepted operations
retain the host until they finish, including after a window closes. Reader
and audiobook saves use ordinary foreground calls; failed saves return or log an
error rather than waiting in a separate persistence or retry queue.

Registry methods lock their connection directly and borrow their arguments;
management and account operations use that registry's workflow boundary. Accepted
imports execute within their existing task, retaining their library and storage
access until completion.

The synchronous parser keeps its bounded CPU queue. Each open library has an
immutable file store. File/database publication uses an explicit short-lived mutex;
ordinary access to the store takes no storage lock.
There is no application command codec, shared coordinator, or tab election.

Browser startup admits one tab with a Web Lock. The UI and storage worker use
the same Wasm module and memory. Synchronous parser/PDFium work remains in a
separate worker so it cannot stall the UI or storage event loop.

Account details load on opening settings, account commands, library-list changes,
and explicit refreshes. One scoped load reads account and storage details; account
changes cancel it. Ordinary library publication does not trigger detail reloads.
Reading-position changes save locally and wake synchronization directly; the
durable outbox retains unsynchronized edits. There is no separate position timer
or global storage command thread or queue.

Each open library retains pending changes in memory. The application owns only
the finite operations draining local processing, sync batches, and folder scans.
There are no generic job keys, execution lanes, priorities, or deadlines.
Committed commands pass affected book IDs into thumbnail, text-index, and metadata
processing. UI notifications describe committed state and never schedule work.
Files, synchronization, transfers, and metadata expose operations rather than
permanent worker loops. New requests coalesce while an operation runs. Failures
remain pending for the next full sync batch; they have no automatic retry loop.
Only scanning owns delayed follow-ups. Eligible metadata and cover lookups
resume in later sync batches, without a provider retry timer.
Startup reconstructs unfinished processing from durable library state without a
database job queue. Device purges, old-folder cleanup, and root recovery share
one maintenance flow that parks when no work remains.

Text-search pages refresh on content changes and reject continuations after a
visibility change; there is no intermediate content-refresh worker or positional
search-removal event.

Library folder changes finish accepted imports, close and drain file work, and
open a new library through normal initialization. Old handles stay closed; the UI
discards their cached sessions after the library-list update.

Sign-in status reads the locally published session state synchronously. Saved
credentials are restored once at startup; status reads do not reload them.

Account maintenance also runs only on requests and account changes.
Failed writes remain queued for the next pass; there is no maintenance debounce
or retry/backoff timer. Local account reconciliation continues while offline.

Opening a library constructs its resources and requests startup recovery. It
creates no library worker bundle or per-library account observer. Account
maintenance observes changes once for the application and requests remote work on
open libraries. Foreground downloads and accepted imports retain their own
execution paths, independently of queued background operations.

Account maintenance is the sole account-change reconciliation loop: identity
changes reopen eligible local libraries even offline; credential renewal only
wakes remote work. Account commands revoke incompatible handles before publishing
credentials. Settings reads report remote usage and existing local state without
applying discovery, deletions, or storage policies. Discovery no longer loads
per-book usage details.
