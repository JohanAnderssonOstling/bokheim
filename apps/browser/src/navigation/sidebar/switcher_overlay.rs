//! Library creation, selection, and switcher overlay rendering.

use crate::ui::NameEntry;
use gpui_component::WindowExt;
use gpui_component::menu::DropdownMenu;
use library_model::FolderImportEstimate;

use ui_text::text;

#[cfg(all(not(feature = "kobo"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
use crate::library::session::reader_import::ReaderImportDialog;
use app::LibraryEntry;
#[cfg(all(not(feature = "kobo"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
use library_backend::ImportSelection;
#[cfg(all(not(feature = "kobo"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
use library_backend::{ReaderImportOptions, ReaderImportSource};
use library_management::management::LibraryCreation;
use std::rc::Rc;
use ui_components::user_facing_error;

use gpui::prelude::*;
use gpui::{App, Context, Entity, PathPromptOptions, RenderOnce, SharedString, Window};
use gpui::{Focusable, Subscription};
use gpui_component::Disableable;
use gpui_component::checkbox::Checkbox;
use gpui_component::dialog::Dialog;
use gpui_component::input::Input;
use gpui_component::menu::PopupMenu;
use gpui_component::popover::PopoverState;
use library_model::LibraryId;
use ui_components::{self as components, ScrollableElement};

use super::{Sidebar, SwitcherMenu};

/// Render-owned dropdown state survives redraws while the switcher is visible.
#[derive(IntoElement)]
struct LibrarySwitcher {
    sidebar: Entity<Sidebar>,
}

type SwitcherMenus = Vec<(SwitcherMenu, Entity<PopoverState>)>;

impl RenderOnce for LibrarySwitcher {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut menus = vec![(SwitcherMenu::Add, window.use_keyed_state(("library-switcher-add-menu", self.sidebar.entity_id()), cx, |_, cx| PopoverState::new(false, cx)))];
        #[cfg(all(not(feature = "kobo"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        menus.push((SwitcherMenu::Import, window.use_keyed_state(("library-switcher-import-menu", self.sidebar.entity_id()), cx, |_, cx| PopoverState::new(false, cx))));
        let libraries = Rc::new(self.sidebar.read(cx).libraries(cx).into_iter().map(|library| (*library.library_id(), SharedString::from(library.library_name().to_owned()))).collect::<Vec<_>>());
        menus.extend(libraries.iter().map(|(id, _)| {
            let state = window.use_keyed_state(SharedString::from(format!("library-switcher-menu-state-{:?}-{id}", self.sidebar.entity_id())), cx, |_, cx| PopoverState::new(false, cx));
            (SwitcherMenu::Library, state)
        }));
        self.sidebar.read(cx).render_library_switcher(self.sidebar.clone(), libraries, Rc::new(menus), window, cx)
    }
}

enum LibraryOperation {
    Create,
    Rename(LibraryId),
    Folders(Vec<gpui::SelectedDirectory>),
    #[cfg(all(not(feature = "kobo"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    ReaderImport(ReaderImportSource, ReaderImportOptions),
}

pub(super) struct LibrarySetupDialog {
    operation: LibraryOperation,
    estimate: Option<FolderImportEstimate>,
    asset_storage_enabled: bool,
    name: NameEntry,
    _subscription: Option<Subscription>,
}

impl LibrarySetupDialog {
    fn ready(&self, cx: &App) -> bool {
        self.estimate.is_some() && self.name.ready(cx)
    }
}

impl Sidebar {
    fn library_menu_items(&self, id: LibraryId, menu: PopupMenu, emitter: Entity<Self>, cx: &App) -> PopupMenu {
        let status = self.account_client.read(cx).overview().library_details(id).status;
        let busy = status.book_file_activity.blocks_file_changes();
        let menu = super::Libraries::library_actions_menu(self.libraries.clone(), Some(emitter.clone()), id, status.asset_storage_enabled, busy, menu, cx);
        let rename = emitter.clone();
        let menu = menu.item(components::menu_item(text!(browse::rename), move |_, window, cx| {
            rename.update(cx, |navigation, cx| navigation.open_library_setup_dialog(id, window, cx));
        }));
        menu.item(
            components::menu_item(text!(browse::remove_library), move |_, window, cx| {
                emitter.update(cx, |navigation, cx| navigation.prompt_delete_library(id, window, cx));
            })
            .disabled(busy),
        )
    }

    fn open_library_setup_dialog(&mut self, id: LibraryId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(library) = self.libraries.read(cx).entries().iter().find(|library| *library.library_id() == id) else { return };
        self.begin_library_name(LibraryOperation::Rename(id), library.library_name().to_owned().into(), window, cx);
    }

    pub(crate) fn open_create_library_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_library_name(LibraryOperation::Create, SharedString::default(), window, cx);
    }

    fn begin_library_name(&mut self, operation: LibraryOperation, name: SharedString, window: &mut Window, cx: &mut Context<Self>) -> &mut LibrarySetupDialog {
        let name = NameEntry::new(name, text!(browse::library_name), window, cx, Self::submit_library_name);
        let focus = name.input.focus_handle(cx);
        let creating = !matches!(operation, LibraryOperation::Rename(_));
        let asset_storage_enabled = creating && self.account_client.read(cx).overview().snapshot.account.signed_in();
        let subscription = creating.then(|| cx.observe(&self.account_client, |_, _, cx| cx.notify()));
        let dialog = self.library_setup_dialog.insert(LibrarySetupDialog { operation, estimate: Some(FolderImportEstimate::default()), asset_storage_enabled, name, _subscription: subscription });
        if self.switcher_open {
            self.switcher_focus.focus(window, cx);
        }
        let navigation = cx.entity();
        window.open_dialog(cx, move |dialog, window, cx| navigation.read(cx).render_library_setup_dialog(navigation.clone(), dialog, window, cx));
        focus.focus(window, cx);
        cx.notify();
        dialog
    }

    #[cfg(all(not(feature = "kobo"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    pub(super) fn open_reader_library_import(&mut self, source: ReaderImportSource, window: &mut Window, cx: &mut Context<Self>) {
        let management = self.libraries.read(cx).management();
        let review = cx.new(|cx| ReaderImportDialog::new(management, source, cx));
        cx.subscribe_in(&review, window, |sidebar, review, _: &gpui::DismissEvent, window, cx| {
            let request = review.update(cx, |review, _| review.take_import());
            window.close_dialog(cx);
            if let Some((source, options, count)) = request {
                let dialog = sidebar.begin_library_name(LibraryOperation::ReaderImport(source, options), source.name().into(), window, cx);
                dialog.estimate = Some(FolderImportEstimate { books: count, bytes: 0, unavailable: count });
                cx.notify();
            }
        })
        .detach();
        let width = window.rem_size() * 26.25;
        let focus = review.focus_handle(cx);
        window.open_dialog(cx, move |dialog, _, _| {
            let cancel = review.downgrade();
            dialog
                .w(width)
                .p_0()
                .close_button(false)
                .keyboard_confirm(false)
                .on_cancel(move |_, _, cx| {
                    let _ = cancel.update(cx, |review, cx| review.dismiss(cx));
                    // The review's completion subscriber closes this dialog.
                    false
                })
                .child(review.clone())
        });
        focus.focus(window, cx);
    }

    fn cancel_library_name(&mut self, cx: &mut Context<Self>) -> bool {
        if self.library_setup_dialog.as_ref().is_some_and(|dialog| dialog.name.saving) {
            return false;
        }
        self.library_setup_dialog = None;
        cx.notify();
        true
    }

    fn submit_library_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.library_setup_dialog.as_mut() else { return };
        if !dialog.ready(cx) {
            return;
        }
        let asset_storage_enabled = !matches!(dialog.operation, LibraryOperation::Rename(_)) && dialog.asset_storage_enabled && self.account_client.read(cx).overview().snapshot.account.signed_in();
        let (library_id, import) = match &mut dialog.operation {
            LibraryOperation::Folders(folders) => {
                let folders = std::mem::take(folders);
                self.libraries.update(cx, |libraries, cx| libraries.create_selected_libraries(folders, asset_storage_enabled, cx));
                self.finish_library_switcher(window, cx);
                return;
            }
            LibraryOperation::Rename(id) => (Some(*id), None),
            #[cfg(all(not(feature = "kobo"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            LibraryOperation::ReaderImport(source, options) => (None, Some(ImportSelection::Reader { source: *source, options: options.clone() })),
            LibraryOperation::Create => (None, None),
        };
        let Some(name) = dialog.name.submit(text!(browse::enter_a_library_name), cx) else {
            cx.notify();
            return;
        };
        let input_id = dialog.name.input.entity_id();
        let management = self.libraries.read(cx).management();
        let selection_epoch = self.libraries.read(cx).selection_epoch();
        cx.spawn(async move |navigation, cx| {
            let result = if let Some(id) = library_id { management.rename_library(id, name).await.map(|()| None) } else { management.create_libraries(LibraryCreation::Named { name, import }, asset_storage_enabled).await.map(Some) };
            let _ = navigation.update_in(cx, |navigation, window, cx| {
                match result {
                    Ok(created) => {
                        if navigation.library_setup_dialog.as_ref().is_some_and(|dialog| dialog.name.input.entity_id() == input_id) {
                            navigation.finish_library_switcher(window, cx);
                        }
                        if let Some(created) = created {
                            navigation.libraries.update(cx, |libraries, cx| libraries.finish_library_creation(created, selection_epoch, window, cx));
                        }
                    }
                    Err(error) => {
                        let message = user_facing_error(&error, text!(browse::could_not_save_the_library_changes_please_try_again));
                        if let Some(dialog) = navigation.library_setup_dialog.as_mut().filter(|dialog| dialog.name.input.entity_id() == input_id) {
                            dialog.name.saving = false;
                            dialog.name.error = Some(message.into());
                            dialog.name.input.focus_handle(cx).focus(window, cx);
                        } else {
                            crate::ui::notify_error("library-name-save", message, window, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_library_setup_dialog(&self, emitter: Entity<Self>, surface: Dialog, window: &Window, cx: &App) -> Dialog {
        let Some(dialog) = self.library_setup_dialog.as_ref() else { return surface };
        let theme = components::browser_theme(cx);
        let cancel = emitter.clone();
        let creating = !matches!(dialog.operation, LibraryOperation::Rename(_));
        let folders = match &dialog.operation {
            LibraryOperation::Folders(folders) => Some(folders.as_slice()),
            _ => None,
        };
        let label = match (creating, dialog.name.saving) {
            (true, false) => text!(browse::create),
            (true, true) => text!(browse::creating),
            (false, false) => text!(browse::rename),
            (false, true) => text!(browse::renaming),
        };
        // Folder review disables the input, so it has no Enter shortcut.
        let submit = components::dialog_confirm_button("save-library-rename", label, folders.is_none().then_some("enter"))
            .disabled(!dialog.ready(cx))
            .on_click(window.listener_for(&emitter, |navigation, _, window, cx| navigation.submit_library_name(window, cx)));
        let surface = dialog
            .name
            .dialog(surface, if creating { text!(browse::create_library) } else { text!(browse::rename_library) }, Input::new(&dialog.name.input).disabled(dialog.name.saving || folders.is_some()), window)
            .on_cancel(move |_, _, cx| cancel.update(cx, |navigation, cx| navigation.cancel_library_name(cx)))
            .children(folders.filter(|folders| folders.iter().any(|folder| folder.local_path.is_none())).map(|_| gpui::div().child(text!(browse::books_will_be_copied_into_bokheim_the_originals_will_stay_in_the))))
            .children(creating.then(|| {
                let signed_in = self.account_client.read(cx).overview().snapshot.account.signed_in();
                components::column(components::SPACE_SM)
                    .children((folders.is_some() || dialog.estimate.is_some_and(|estimate| estimate.books > 0)).then(|| match dialog.estimate {
                        Some(estimate) => crate::navigation::folder_creation::estimate_label(estimate),
                        None => text!(browse::estimating_book_size).to_owned(),
                    }))
                    .children(signed_in.then(|| {
                        Checkbox::new("library-upload-choice").label(text!(browse::cloud_storage)).checked(dialog.asset_storage_enabled).disabled(dialog.name.saving).on_click(window.listener_for(&emitter, |navigation, checked, _, cx| {
                            if let Some(dialog) = &mut navigation.library_setup_dialog {
                                dialog.asset_storage_enabled = *checked;
                            }
                            cx.notify();
                        }))
                    }))
            }));
        dialog.name.finish_dialog(surface, "cancel-library-rename", submit, theme)
    }

    pub(crate) fn is_library_switcher_open(&self, _cx: &gpui::App) -> bool {
        self.switcher_open || self.library_setup_dialog.is_some()
    }

    /// Opens the switcher and hands it the keyboard. Every way in — the rail
    /// trigger, the compact More sheet, and running off the top of Home — is
    /// the same four steps, and an opener that forgot the focus left the panel
    /// on screen with no way to drive it.
    pub(crate) fn open_library_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.switcher_open {
            return;
        }
        self.switcher_open = true;
        let sidebar = cx.entity();
        window.open_dialog(cx, move |dialog, _window, _cx| {
            let cancel = sidebar.clone();
            dialog
                .close_button(false)
                .on_ok(|_, _, _| false)
                .on_cancel(move |_, _, cx| {
                    cancel.update(cx, |sidebar, cx| {
                        sidebar.switcher_open = false;
                        cx.notify();
                        true
                    })
                })
                .child(LibrarySwitcher { sidebar: sidebar.clone() })
        });
        window.focus(&self.switcher_focus, cx);
        cx.notify();
    }

    fn select_library(&mut self, id: LibraryId, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_library_switcher(window, cx);
        self.libraries.update(cx, |libraries, cx| libraries.select_library(id, cx));
    }

    /// Both pointer and keyboard menu actions use the same confirmation. It is
    /// the one command in the library that asks first: everything else lands
    /// in Trash or on the undo stack, and a deleted library does neither.
    fn prompt_delete_library(&mut self, id: LibraryId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(library) = self.libraries.read(cx).entries().iter().find(|library| *library.library_id() == id) else { return };
        let question: SharedString = format!(text!(browse::remove_2), library.library_name()).into();
        let navigation = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, window, cx| {
            let theme = components::browser_theme(cx);
            let navigation = navigation.clone();
            let cancel = components::dialog_cancel_button("cancel-delete-library", text!(common::cancel)).on_click(|_, window, cx| window.close_dialog(cx));
            let delete = components::danger_button("delete-library").label(text!(browse::remove_library)).on_click(move |_, window, cx| {
                window.close_dialog(cx);
                // The switcher stays open: deleting is a management action,
                // and there is usually more than one to do. Closing it also
                // threw the reader back to a page whose library might be the
                // one just removed.
                let _ = navigation.update(cx, |navigation, cx| {
                    navigation.libraries.update(cx, |libraries, cx| libraries.delete_library(id, cx));
                    cx.notify();
                });
            });
            components::confirmation_dialog_row(components::confirmation_dialog(dialog, window), question.clone(), cancel, delete, theme)
        });
    }

    pub(crate) fn close_library_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.library_setup_dialog.is_some() {
            if !self.cancel_library_name(cx) {
                return;
            }
        } else if !std::mem::take(&mut self.switcher_open) {
            return;
        }
        window.close_dialog(cx);
        cx.notify();
    }

    /// A selected command has finished with every layer of the switcher.
    pub(crate) fn finish_library_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.library_setup_dialog.take().is_some() {
            window.close_dialog(cx);
        }
        if std::mem::take(&mut self.switcher_open) {
            window.close_dialog(cx);
        }
        cx.notify();
    }

    pub(crate) fn choose_library_folders(&mut self, cx: &mut Context<Self>) {
        let selection = cx.prompt_for_directories(PathPromptOptions { directory: None, files: false, directories: true, multiple: true, prompt: Some(text!(browse::choose_library_folders).into()) });
        cx.spawn(async move |navigation, cx| {
            let Ok(Ok(Some(directories))) = selection.await else { return };
            if directories.is_empty() {
                return;
            }
            let _ = navigation.update_in(cx, |navigation, window, cx| navigation.review_library_folders(directories, window, cx));
        })
        .detach();
    }

    fn review_library_folders(&mut self, mut directories: Vec<gpui::SelectedDirectory>, window: &mut Window, cx: &mut Context<Self>) {
        let provider_estimate = crate::navigation::folder_creation::prepare_selected_folders(&mut directories);
        let locators: Vec<String> = directories.iter().filter_map(|directory| directory.local_path.as_ref().map(|path| path.to_string_lossy().into_owned())).collect();
        let title = if directories.len() == 1 { directories[0].name.clone() } else { format!(text!(browse::library_folders), directories.len()) };
        self.finish_library_switcher(window, cx);
        let dialog = self.begin_library_name(LibraryOperation::Folders(directories), title.into(), window, cx);
        dialog.estimate = locators.is_empty().then_some(provider_estimate);
        let input_id = dialog.name.input.entity_id();
        if !locators.is_empty() {
            let management = self.libraries.read(cx).management();
            cx.spawn(async move |navigation, cx| {
                let estimate = management.estimate_library_folders(locators).await;
                let _ = navigation.update(cx, |navigation, cx| {
                    let Some(dialog) = navigation.library_setup_dialog.as_mut().filter(|dialog| dialog.name.input.entity_id() == input_id) else { return };
                    dialog.estimate = Some(match estimate {
                        Ok(local) => FolderImportEstimate { books: provider_estimate.books + local.books, bytes: provider_estimate.bytes.saturating_add(local.bytes), unavailable: provider_estimate.unavailable + local.unavailable },
                        Err(error) => {
                            dialog.name.error = Some(user_facing_error(&error, text!(browse::could_not_check_the_selected_folders_check_that_they_are_available_then)).into());
                            FolderImportEstimate { unavailable: provider_estimate.unavailable + 1, ..provider_estimate }
                        }
                    });
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn libraries<'a>(&self, cx: &'a gpui::App) -> Vec<&'a LibraryEntry> {
        let mut choices = self.libraries.read(cx).entries().iter().collect::<Vec<_>>();
        choices.sort_by_cached_key(|library| library.library_name().to_lowercase());
        choices
    }

    pub(super) fn active_library_name(&self, cx: &gpui::App) -> SharedString {
        let libraries = self.libraries.read(cx);
        libraries.entries().iter().find(|library| Some(*library.library_id()) == libraries.selected_id()).map(|library| library.library_name().to_owned().into()).unwrap_or_else(|| text!(common::libraries).into())
    }

    fn render_library_switcher(&self, emitter: Entity<Self>, libraries: Rc<Vec<(LibraryId, SharedString)>>, menus: Rc<SwitcherMenus>, window: &Window, cx: &App) -> gpui::AnyElement {
        let theme = components::browser_theme(cx);
        let active_library_id = self.libraries.read(cx).selected_id();
        let actions = components::row(components::SPACE_XS);
        #[cfg(all(not(feature = "kobo"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        let actions = actions.child(self.render_import_library_control(emitter.clone(), components::action_button("library-switcher-import", text!(common::import)), menus[1].1.clone(), window, cx));
        let actions = actions.child(self.render_add_library_control(emitter.clone(), components::library_switcher_add_button(), menus[0].1.clone(), window, cx));
        let header = components::library_switcher_header(text!(common::libraries), theme).child(actions);
        let panel = components::library_switcher_panel().track_focus(&self.switcher_focus).child(header);
        let row_height = components::choice_row_height(window) * libraries.len() as f32;
        let mut list = components::library_switcher_panel().h(row_height).min_h_0().overflow_y_scrollbar_with_id("library-switcher-list").hide_scrollbar();

        for ((library_id, name), menu_state) in libraries.iter().zip(menus.iter().filter_map(|(target, menu)| matches!(target, SwitcherMenu::Library).then_some(menu))) {
            let library_id = *library_id;
            let name = name.clone();
            let selected = active_library_id == Some(library_id);
            let manage = emitter.clone();
            let mobile = cx.supports_touch_input() || components::uses_mobile_navigation(window);
            list = list.child(components::library_switcher_row(
                components::library_switcher_item(format!("library-switcher-{library_id}"), name.clone(), selected, theme)
                    .on_click(window.listener_for(&emitter, move |navigation, _, window, cx| navigation.select_library(library_id, window, cx))),
                components::library_switcher_menu_button(format!("library-switcher-menu-{library_id}"), name)
                    .debug_selector(move || format!("library-switcher-menu-{library_id}"))
                    .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, cx| {
                        manage.update(cx, |sidebar, cx| {
                            sidebar.library_menu_items(library_id, menu, manage.clone(), cx).touch_friendly(mobile).scrollable(mobile)
                        })
                    })
                    .with_state(menu_state.clone())
                    .centered(mobile),
            ));
        }

        panel.child(list).into_any_element()
    }

    pub(super) fn render_library_switcher_trigger(&self, emitter: &Entity<Self>, window: &Window, cx: &gpui::App) -> impl IntoElement {
        let theme = components::browser_theme(cx);
        components::library_switcher_group().child(components::library_switcher_trigger(self.active_library_name(cx), theme).on_click(window.listener_for(emitter, |navigation, _, window, cx| navigation.open_library_switcher(window, cx))))
    }
}
