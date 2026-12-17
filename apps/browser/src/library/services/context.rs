use library_management::management::ManagementClient;
use operation_failure::Classified;
use ui_text::text;

use crate::BOOK_IMPORT_EXTENSIONS;
use crate::ui::{book_transfer_error_message, notify_error};
use content_address::BookId;
use gpui::{App, Context, Entity, EventEmitter, FileDialogFilter, PathPromptOptions, Subscription, WeakEntity};
use library_backend::{DownloadState, ImportSelection, LibraryClient, LibraryError};
use library_model::{BookLocator, DirId, ReaderDestination};
use std::future::Future;

use super::update_bridge::BookUpdates;
use super::{LibraryUpdateBridge, UndoStack, watch_import};
use crate::library::LibrarySession;
use crate::library::widgets::mobile_context_menu::ContextMenu;

/// UI state associated with one selected library.
///
/// Keeps the selected concrete backend together with GPUI-specific callbacks
/// and events.
#[derive(Clone)]
pub(crate) struct LibraryContext {
    management: ManagementClient,
    backend: LibraryClient,
    updates: Entity<LibraryUpdateBridge>,
    session: WeakEntity<LibrarySession>,
    // Menus retain command contexts, so this link must remain weak.
    context_menu: WeakEntity<ContextMenu>,
}

impl LibraryContext {
    pub(crate) fn new(management: ManagementClient, backend: LibraryClient, updates: Entity<LibraryUpdateBridge>, session: WeakEntity<LibrarySession>, context_menu: WeakEntity<ContextMenu>) -> Self {
        Self { management, backend, updates, session, context_menu }
    }

    pub(crate) fn context_menu(&self) -> WeakEntity<ContextMenu> {
        self.context_menu.clone()
    }

    pub(crate) fn cancel_menu_request(&self, cx: &mut App) {
        let session = self.session.clone();
        cx.defer(move |cx| { let _ = session.update(cx, |session, _| session.book_detail_request = None); });
    }

    pub(crate) fn management(&self) -> &ManagementClient {
        &self.management
    }

    pub(crate) fn backend(&self) -> &LibraryClient {
        &self.backend
    }

    /// Pages hold a weak command target; the session owns their undo history.
    pub(crate) fn session(&self) -> WeakEntity<LibrarySession> {
        self.session.clone()
    }

    pub(crate) fn undo(&self, cx: &mut App) -> bool {
        let Some(entry) = self.session.update(cx, |session, _| session.take_undo()).ok().flatten() else { return false };
        let label = entry.label.clone();
        let library = self.backend.clone();
        let session = self.session.clone();
        let updates = self.updates.clone();
        cx.spawn(async move |cx| {
            let result = match UndoStack::apply(entry, &library).await {
                Ok(()) => Ok(()),
                Err(failure) => {
                    let _ = session.update(cx, |session, _| session.push_undo(failure.remaining));
                    Err(failure.error)
                }
            };
            let _ = updates.downgrade().update_in(cx, |_, window, cx| match result {
                Ok(()) => crate::ui::notify_info("undo", format!(text!(browse::undid_label), label = label), window, cx),
                Err(error) => notify_error("undo-error", format!(text!(browse::could_not_undo), ui_components::user_facing_error(&error, ""), label = label), window, cx),
            });
        })
        .detach();
        true
    }

    pub(crate) fn updates(&self) -> Entity<LibraryUpdateBridge> {
        self.updates.clone()
    }

    pub(crate) fn files_busy(&self) -> bool {
        self.backend.book_file_activity().blocks_file_changes()
    }

    pub(crate) fn subscribe_cover<T: 'static>(&self, book_id: BookId, cx: &mut Context<T>, mut callback: impl FnMut(&mut T, &mut Context<T>) + 'static) -> Subscription {
        self.subscribe_book(book_id, cx, move |view, _: &(), cx| callback(view, cx))
    }

    pub(crate) fn subscribe_download<T: 'static>(&self, book_id: BookId, cx: &mut Context<T>, callback: impl FnMut(&mut T, &DownloadState, &mut Context<T>) + 'static) -> Subscription {
        self.subscribe_book(book_id, cx, callback)
    }

    fn subscribe_book<T: 'static, E: 'static>(&self, book_id: BookId, cx: &mut Context<T>, mut callback: impl FnMut(&mut T, &E, &mut Context<T>) + 'static) -> Subscription
    where
        BookUpdates: EventEmitter<E>,
    {
        let source = self.updates.update(cx, |updates, cx| updates.book_source(book_id, cx));
        cx.subscribe(&source.clone(), move |view, _, event, cx| {
            // The listener retains its source until the subscription is dropped.
            let _keep_alive = &source;
            callback(view, event, cx);
        })
    }

    /// The backend owns requests and publishes their state through the subscription.
    /// Replacing a card cannot cancel a download request.
    pub(crate) fn download_book(&self, book: BookId, cx: &mut App) {
        let updates = self.updates.read(cx);
        if self.backend.book_file_activity().blocks_download_requests() || !matches!(updates.download_state(book), Some(DownloadState::NotDownloaded)) {
            return;
        }
        self.download_books(vec![(book, None)], cx);
    }

    /// Submits an eligible selection sequentially; titles identify selection errors.
    /// Neither submission nor error reporting depends on the originating card.
    pub(crate) fn download_books(&self, books: Vec<(BookId, Option<String>)>, cx: &mut App) {
        let library = self.backend.clone();
        let updates = self.updates.downgrade();
        cx.spawn(async move |cx| {
            for (book, title) in books {
                if let Err(error) = library.download_book(book).await {
                    let reason = book_transfer_error_message(error.failure());
                    let message = title.map_or_else(|| reason.to_owned(), |title| format!(text!(browse::book_transfer_error), reason, title = title));
                    let _ = updates.update_in(cx, |_, window, cx| notify_error("book-download-error", message, window, cx));
                }
            }
        })
        .detach();
    }

    /// Prompts for one book and imports it into the requested folder.
    ///
    /// Successful imports are observed through [`LibraryUpdateBridge`], so
    /// callers do not need to reload their page explicitly.
    pub(crate) fn choose_and_import_book<C: 'static>(&self, parent_id: DirId, cx: &mut Context<C>) {
        if self.files_busy() || self.backend.book_file_activity().importing() {
            return;
        }
        let extensions = BOOK_IMPORT_EXTENSIONS.into_iter().map(str::to_owned).collect();
        let selection = cx.prompt_for_files_with_filters(
            PathPromptOptions { directory: None, files: true, directories: false, multiple: false, prompt: Some(text!(browse::add_book).into()) },
            vec![FileDialogFilter { name: text!(browse::books).to_owned(), extensions }],
        );
        self.run_import(
            parent_id,
            async move {
                let selected = selection.await.unwrap_or_else(|error| Err(error.into())).map_err(|error| LibraryError::from(error.to_string()))?;
                let Some(file) = selected.and_then(|files| files.into_iter().next()) else { return Ok(None) };
                let mut source = file.source;
                source.path = vec![file.name.clone()];
                let directory = crate::directory_import(gpui::SelectedDirectory { local_path: None, name: file.name, directories: Vec::new(), files: vec![source] });
                Ok(Some(ImportSelection::Directory { directory, create_root: false }))
            },
            cx,
        );
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn import_browser_files<C: 'static>(&self, parent_id: DirId, files: Vec<gpui::SelectedFile>, cx: &mut Context<C>) {
        if files.is_empty() {
            return;
        }
        let files = files
            .into_iter()
            .map(|file| {
                let mut source = file.source;
                source.path = vec![file.name];
                source
            })
            .collect();
        let directory = crate::directory_import(gpui::SelectedDirectory { local_path: None, name: String::new(), directories: vec![], files });
        self.run_import(parent_id, async move { Ok(Some(ImportSelection::Directory { directory, create_root: false })) }, cx);
    }

    /// Imports a folder from the picker through the same copy flow as a drop.
    pub(crate) fn choose_and_import_folder<C: 'static>(&self, parent_id: DirId, cx: &mut Context<C>) {
        if self.files_busy() || self.backend.book_file_activity().importing() {
            return;
        }
        let extensions = BOOK_IMPORT_EXTENSIONS.into_iter();
        #[cfg(not(target_arch = "wasm32"))]
        let extensions = extensions.chain(["mp3folder", "mp3", "nfo", "cue", "jpg", "jpeg", "png", "webp"]);
        let selection = cx.prompt_for_directories_with_filters(
            PathPromptOptions { directory: None, files: false, directories: true, multiple: false, prompt: Some(text!(browse::add_folder).into()) },
            vec![FileDialogFilter { name: text!(browse::books).to_owned(), extensions: extensions.map(str::to_owned).collect() }],
        );
        self.run_import(
            parent_id,
            async move {
                let selected = selection.await.unwrap_or_else(|error| Err(error.into())).map_err(|error| LibraryError::from(error.to_string()))?;
                let Some(directory) = selected.and_then(|directories| directories.into_iter().next()) else { return Ok(None) };
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(path) = directory.local_path.as_ref() {
                    return Ok(Some(ImportSelection::Paths { paths: vec![path.clone()], moving: false }));
                }
                Ok(Some(ImportSelection::Directory { directory: crate::directory_import(directory), create_root: true }))
            },
            cx,
        );
    }

    /// Copies or moves a desktop drop into the library, then imports it in place.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn import_dropped_paths<C: 'static>(&self, parent_id: DirId, paths: Vec<std::path::PathBuf>, moving: bool, cx: &mut Context<C>) {
        self.run_import(parent_id, async move { Ok(Some(ImportSelection::Paths { paths, moving })) }, cx);
    }

    /// Pickers remain UI-owned; the backend queues and retains accepted selections.
    fn run_import(&self, parent: DirId, picker: impl Future<Output = Result<Option<ImportSelection>, LibraryError>> + 'static, cx: &mut App) {
        if self.files_busy() {
            return;
        }
        let library = self.backend.clone();
        let updates = self.updates.downgrade();
        cx.spawn(async move |cx| match picker.await {
            Ok(Some(selection)) => {
                let operation = library.submit_import(parent, selection);
                let _ = updates.update_in(cx, |_, window, cx| watch_import(operation, window, cx));
            }
            Ok(None) => {}
            Err(error) => {
                let _ = updates.update_in(cx, |_, window, cx| notify_error("library-import", ui_components::user_facing_error(&error, text!(browse::could_not_import_items)), window, cx));
            }
        })
        .detach();
    }

    /// Opens the book where the reader asked for it — a contents entry rather
    /// than wherever they left off. The target is the book's own, so the
    /// reader that receives it is the one that knows how to resolve it.
    pub(crate) fn open_book_at(&self, book_id: BookId, title: String, destination: Option<ReaderDestination>, cx: &mut App) {
        let request = crate::OpenBookRequested { locator: BookLocator::new(*self.backend.id(), book_id), title, destination };
        let session = self.session.clone();
        // Notebook editor events can arrive while the session is being updated.
        cx.defer(move |cx| {
            let _ = session.update(cx, |_, cx| cx.emit(request));
        });
    }
}
