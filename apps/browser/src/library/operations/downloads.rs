//! Shared library download actions for Settings and the library switcher.

use gpui_component::WindowExt;
use ui_text::text;

use app::AppClient;
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, DismissEvent, Entity, FocusHandle, Focusable, Render, SharedString, Task, Window, div};
use gpui_component::Disableable;
use gpui_component::menu::PopupMenu;
use gpui_component::notification::Notification;
use gpui_component::progress::Progress;
use library_backend::{LibraryClient, LibraryDownloadReview, ROOT_DIR_ID};
use library_model::{BookFileActivity, BrowseLocation, BrowseRow, LibraryBrowseQuery, LibraryId, LibraryUpdate};
use ui_components::{self as components, user_facing_error};

use super::{LibraryOperationDialog, operation_panel};
use crate::library::services::{LibraryContentsChanged, LibraryContext, LibraryFileActionsChanged};
use crate::navigation::Sidebar;
use crate::ui::{format_storage_bytes, notify_error, notify_info};

#[derive(Clone, Copy)]
enum Action {
    Download,
    Remove,
}

impl Action {
    fn title(self) -> &'static str {
        match self {
            Self::Download => text!(browse::download_all_books),
            Self::Remove => text!(browse::remove_downloaded_books),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Download => text!(common::download),
            Self::Remove => text!(browse::remove_downloads),
        }
    }

    fn blocked_by(self, activity: BookFileActivity) -> bool {
        match self {
            Self::Download => activity.blocks_download_requests(),
            Self::Remove => activity.blocks_file_changes(),
        }
    }
}

pub(crate) fn library_book_menu(menu: PopupMenu, navigation: Option<Entity<Sidebar>>, backend: AppClient, id: LibraryId, name: String, enabled: bool, busy: bool) -> PopupMenu {
    if !enabled {
        return menu;
    }
    let Ok(library) = backend.management.library(id) else { return menu };
    let can_remove = library.can_remove_downloads();
    let remove_library = library.clone();
    let remove_name = name.clone();
    let remove_navigation = navigation.clone();
    menu.item(components::menu_item(Action::Download.title(), move |_, window, cx| open_dialog(navigation.clone(), library.clone(), name.clone(), Action::Download, window, cx)).disabled(busy))
        .when(can_remove, |menu| menu.item(components::menu_item(Action::Remove.title(), move |_, window, cx| open_dialog(remove_navigation.clone(), remove_library.clone(), remove_name.clone(), Action::Remove, window, cx)).disabled(busy)))
}

fn open_dialog(navigation: Option<Entity<Sidebar>>, library: LibraryClient, name: String, action: Action, window: &mut Window, cx: &mut App) {
    if matches!(action, Action::Remove) && !library.can_remove_downloads() {
        return;
    }
    crate::ui::after_menu_dismiss(window, cx, move |window, cx| {
        if let Some(navigation) = navigation {
            let _ = navigation.update(cx, |navigation, cx| navigation.finish_library_switcher(window, cx));
        }
        let view = cx.new(|cx| DownloadDialog::new(library, name, action, cx));
        let focus = view.focus_handle(cx);
        window.open_dialog(cx, move |dialog, _, _| dialog.close_button(false).keyboard_confirm(false).child(view.clone()));
        focus.focus(window, cx);
    });
}

struct DownloadDialog {
    focus: FocusHandle,
    library: LibraryClient,
    name: String,
    action: Action,
    review: Option<Result<LibraryDownloadReview, SharedString>>,
    activity: Option<BookFileActivity>,
    load: Option<Task<()>>,
    updates: Option<Task<()>>,
}

impl gpui::EventEmitter<DismissEvent> for DownloadDialog {}
impl LibraryOperationDialog for DownloadDialog {
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
    }
}
impl Focusable for DownloadDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl DownloadDialog {
    fn new(library: LibraryClient, name: String, action: Action, cx: &mut Context<Self>) -> Self {
        let mut view = Self { focus: cx.focus_handle(), library, name, action, review: None, activity: None, load: None, updates: None };
        view.refresh(cx);
        view
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.updates.is_none() {
            self.observe_activity(cx);
            return;
        }
        self.review = None;
        if matches!(self.action, Action::Remove) {
            return;
        }
        let library = self.library.clone();
        self.load = Some(cx.spawn(async move |view, cx| {
            let result = library.download_review().await;
            let _ = view.update(cx, |view, cx| {
                view.review = Some(result.map_err(|error| user_facing_error(&error, text!(browse::could_not_check_book_storage)).into()));
                cx.notify();
            });
        }));
    }

    fn observe_activity(&mut self, cx: &mut Context<Self>) {
        self.review = None;
        self.activity = None;
        self.load = None;
        let library = self.library.clone();
        self.updates = Some(cx.spawn(async move |view, cx| {
            let updates = match library.updates() {
                Ok(updates) => updates,
                Err(error) => {
                    log::warn!("could not observe library download activity: {error}");
                    let _ = view.update(cx, |view, cx| view.activity_unavailable(user_facing_error(&error, text!(browse::could_not_check_book_storage)).into(), cx));
                    return;
                }
            };
            // Register first so activity changes cannot be missed while loading storage.
            if view.update(cx, |view, cx| view.refresh(cx)).is_err() {
                return;
            }
            while let Ok(update) = updates.recv().await {
                let mut policy_changed = matches!(update, LibraryUpdate::SyncStatusChanged);
                let mut activity = match update {
                    LibraryUpdate::BookFileActivity(activity) => Some(activity),
                    _ => None,
                };
                while let Ok(update) = updates.try_recv() {
                    policy_changed |= matches!(update, LibraryUpdate::SyncStatusChanged);
                    if let LibraryUpdate::BookFileActivity(latest) = update {
                        activity = Some(latest);
                    }
                }
                let Some(activity) = activity else {
                    if policy_changed {
                        let _ = view.update(cx, |_, cx| cx.notify());
                    }
                    continue;
                };
                if view
                    .update(cx, |view, cx| {
                        let was_blocked = view.activity.is_some_and(|activity| view.action.blocked_by(activity));
                        view.activity = Some(activity);
                        if was_blocked && !view.action.blocked_by(activity) {
                            view.refresh(cx);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = view.update(cx, |view, cx| view.activity_unavailable(text!(browse::could_not_check_book_storage).into(), cx));
        }));
    }

    fn activity_unavailable(&mut self, message: SharedString, cx: &mut Context<Self>) {
        self.updates = None;
        self.load = None;
        self.activity = None;
        self.review = Some(Err(message));
        cx.notify();
    }

    fn can_start(&self) -> bool {
        let Some(activity) = self.activity else { return false };
        if self.action.blocked_by(activity) {
            return false;
        }
        match self.action {
            Action::Download => self.review.as_ref().is_some_and(|review| review.as_ref().is_ok_and(|review| !review.download_book_ids.is_empty())),
            Action::Remove => self.library.can_remove_downloads(),
        }
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_start() {
            return;
        }
        let confirmed_books = self.review.take().and_then(Result::ok).map(|review| review.download_book_ids).unwrap_or_default();
        // Disable confirmation before dismissing the dialog.
        self.activity = None;
        let library = self.library.clone();
        let action = self.action;
        let progress_id = SharedString::from(uuid::Uuid::new_v4().to_string());
        let title = match action {
            Action::Download => text!(browse::downloading_books),
            Action::Remove => text!(browse::removing_downloads),
        };
        window.push_notification(Notification::new().id1::<DownloadDialog>(progress_id.clone()).autohide(false).title(title).content(|_, _, _| Progress::new("library-download-progress").loading(true).into_any_element()), cx);
        window.close_dialog(cx);
        // Own the task independently of the dialog so navigation stays available
        // and dismissing the review cannot cancel an accepted download.
        window
            .spawn(cx, async move |cx| {
                let result = match action {
                    Action::Download => library.download_all_books(confirmed_books).await.map(|_| text!(browse::books_downloaded).to_owned()),
                    Action::Remove => library.evict_folder_downloads(ROOT_DIR_ID).await.map(|count| format!(text!(browse::removed_downloads_for_count_books), count = count)),
                };
                let _ = cx.update(|window, cx| {
                    window.remove_notification1::<DownloadDialog>(progress_id, cx);
                    match result {
                        Ok(message) => notify_info("library-book-downloads", message, window, cx),
                        Err(error) => {
                            let fallback = match action {
                                Action::Download => text!(browse::could_not_download_the_books),
                                Action::Remove => text!(browse::could_not_remove_the_downloads),
                            };
                            notify_error("library-book-downloads", user_facing_error(&error, fallback), window, cx);
                        }
                    }
                });
            })
            .detach();
    }
}

impl Render for DownloadDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = components::browser_theme(cx);
        let loading = matches!(self.action, Action::Download) && self.review.is_none();
        let storage = self.review.as_ref().and_then(|review| review.as_ref().ok());
        let error = self.review.as_ref().and_then(|review| review.as_ref().err());
        let recheck = error.is_some() || self.activity.is_some_and(|activity| self.action.blocked_by(activity));
        let heading = components::column(components::SPACE_MD).child(components::section_title(self.action.title())).child(components::single_line(self.name.clone()));
        let mut body = components::browse_download_body();
        if matches!(self.action, Action::Remove) {
            body = body.child(components::supporting_text(text!(browse::remove_downloads_confirmation), theme));
        } else if let Some(storage) = storage {
            body = body.child(div().child(format!(text!(browse::book_count_with_size), storage.download_bytes.map(format_storage_bytes).unwrap_or_else(|| text!(common::unavailable).into()), count = storage.download_book_ids.len())));
        } else if loading {
            body = body.child(components::supporting_text(text!(browse::checking_storage), theme));
        }
        let body = body.children(error.cloned().map(|error| components::error_text(theme).child(error)));
        let actions = components::action_row()
            .justify_end()
            .children(recheck.then(|| {
                components::link_button("library-downloads-recheck", text!(browse::check_again), loading).on_click(cx.listener(|view, _, _, cx| {
                    view.refresh(cx);
                    cx.notify();
                }))
            }))
            .child(components::dialog_cancel_button("library-downloads-cancel", text!(common::cancel)).on_click(cx.listener(|_, _, window, cx| window.close_dialog(cx))))
            .when(!matches!(self.action, Action::Remove) || self.library.can_remove_downloads(), |actions| {
                actions.child(components::dialog_confirm_button("library-downloads-confirm", self.action.label(), Some("enter")).disabled(!self.can_start()).on_click(cx.listener(|view, _, window, cx| view.start(window, cx))))
            });
        operation_panel(self, components::dialog_panel(Some(heading.into_any_element()), body, Some(actions.into_any_element()), window, theme), Self::start, cx)
    }
}

impl LibraryContext {
    /// Submission and feedback survive the page that initiated the operation.
    pub(crate) fn set_browse_downloaded(&self, query: LibraryBrowseQuery, downloaded: bool, cx: &mut App) {
        let updates = self.updates();
        let state = updates.read(cx);
        let activity = self.backend().book_file_activity();
        if state.browse_downloads.contains(&query.location)
            || if downloaded { activity.blocks_download_requests() || cfg!(target_arch = "wasm32") } else { activity.blocks_file_changes() || !self.backend().can_remove_downloads() || query.location.folder().is_none() }
        {
            return;
        }
        let location = query.location;
        updates.update(cx, |updates, cx| {
            updates.browse_downloads.insert(location);
            cx.emit(LibraryFileActionsChanged);
            cx.notify();
        });
        let library = self.backend().clone();
        cx.spawn(async move |cx| {
            let result = if downloaded { library.download_browse(query).await } else { library.evict_browse_downloads(query).await.map(|_| ()) };
            let _ = updates.update(cx, |updates, cx| {
                updates.browse_downloads.remove(&location);
                if let Err(error) = result {
                    let reason = user_facing_error(&error, "");
                    let message = if downloaded { format!(text!(browse::could_not_queue_downloads), reason) } else { format!(text!(browse::could_not_remove_every_download), reason) };
                    let owner = cx.entity_id();
                    cx.with_window(owner, |window, cx| notify_error("hierarchy-download-error", message, window, cx));
                }
                cx.emit(LibraryFileActionsChanged);
                cx.emit(LibraryContentsChanged);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn browse_download_checkbox(&self, row: &BrowseRow, query: LibraryBrowseQuery, cx: &App) -> AnyElement {
        let Some(folder) = row.id.folder() else { return div().into_any_element() };
        let updates = self.updates().read(cx);
        let activity = self.backend().book_file_activity();
        let downloaded = row.book_count > 0 && row.downloaded_book_count == row.book_count;
        if downloaded && !self.backend().can_remove_downloads() {
            return components::browse_download_count(row.downloaded_book_count, row.book_count, components::browser_theme(cx)).into_any_element();
        }
        let partial = row.downloaded_book_count > 0 && !downloaded;
        let disabled = updates.browse_downloads.contains(&row.id) || row.book_count == 0 || if downloaded { activity.blocks_file_changes() } else { activity.blocks_download_requests() || !can_download(row) };
        let action = if downloaded {
            text!(browse::remove_downloads)
        } else if partial {
            text!(browse::download_remaining_books_to_this_device)
        } else {
            text!(browse::download_to_this_device)
        };
        let ui = self.clone();
        let checkbox = components::selection_checkbox(format!("folder-downloaded-{folder}"), format!("{}: {} — {}/{}", text!(browse::downloaded), row.name, row.downloaded_book_count, row.book_count), downloaded)
            .tooltip(action)
            .disabled(disabled)
            .on_click(move |checked, _, cx| {
                cx.stop_propagation();
                ui.set_browse_downloaded(query.clone(), *checked, cx);
            });
        let theme = components::browser_theme(cx);
        let status = components::browse_download_count(row.downloaded_book_count, row.book_count, theme);
        components::download_cell(format!("folder-download-cell-{folder}"), checkbox, Some(status.into_any_element()))
    }
}

pub(crate) fn can_download(child: &BrowseRow) -> bool {
    cfg!(not(target_arch = "wasm32")) && !matches!(child.id, BrowseLocation::Catalog(_) | BrowseLocation::CatalogAuthor(_)) && child.downloaded_book_count < child.book_count
}
