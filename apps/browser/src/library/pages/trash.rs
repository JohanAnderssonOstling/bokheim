//! Library Trash. Deleted items remain recoverable here until explicitly purged.
//!
//! One flat list, newest first, with uniform-height book and folder rows.
//! Items are selected to restore or delete several at once.

use ui_text::text;

use ui_components::user_facing_error;

use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

use content_address::BookId;
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Div, FocusHandle, Focusable, IntoElement, Render, SharedString, Stateful, Subscription, Task, Window, div, uniform_list};
use gpui_component::WindowExt as _;
use gpui_component::button::ButtonVariant;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::scroll::{Scrollbar, ScrollbarAxis};
use gpui_component::{Disableable, IconName};
use library_backend::LibraryClient;
use library_model::{DirId, TrashedBook, TrashedFolder};
use ui_components as components;
use web_time::{SystemTime, UNIX_EPOCH};

use crate::library::pages::{search::SearchField, with_retry_banner};
use crate::library::services::{LibraryContentsChanged, LibraryContext, LibraryFileActionsChanged};
use crate::ui::notify_error;

mod list;
#[cfg(all(test, not(target_arch = "wasm32"), not(feature = "kobo")))]
mod tests;
use self::list::TrashList;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TrashKey {
    Folder(DirId),
    Book(BookId),
}

impl std::fmt::Display for TrashKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Folder(id) => write!(formatter, "folder-{id}"),
            Self::Book(book_id) => write!(formatter, "book-{book_id}"),
        }
    }
}

enum TrashItem {
    Folder(TrashedFolder),
    Book(TrashedBook),
}

impl TrashItem {
    fn key(&self) -> TrashKey {
        match self {
            Self::Folder(folder) => TrashKey::Folder(folder.id),
            Self::Book(book) => TrashKey::Book(book.book_id),
        }
    }

    fn deleted_at(&self) -> i64 {
        match self {
            Self::Folder(folder) => folder.deleted_at,
            Self::Book(book) => book.deleted_at,
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Folder(folder) => &folder.name,
            Self::Book(book) => &book.title,
        }
    }

    /// Whether a lowercased search matches the name, or a book's author.
    fn matches(&self, query: &str) -> bool {
        let found = |text: &str| text.to_lowercase().contains(query);
        match self {
            Self::Folder(folder) => found(&folder.name),
            Self::Book(book) => found(&book.title) || found(&book.author),
        }
    }

    fn description(&self, now: i64) -> String {
        let ago = deleted_ago(self.deleted_at(), now);
        match self {
            Self::Folder(folder) => match &folder.parent_name {
                Some(parent) => format!(text!(browse::trash_parent_and_age), ago = ago, parent = parent),
                None => ago,
            },
            Self::Book(book) => [book.author.as_str(), book.format.to_uppercase().as_str(), ago.as_str()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "),
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as i64)
}

/// How long ago, in the coarsest unit that still tells items apart.
fn deleted_ago(deleted_at: i64, now: i64) -> String {
    let minutes = (now - deleted_at).max(0) / 60_000;
    let days = minutes / (24 * 60);
    match minutes {
        0 => text!(browse::deleted_just_now).to_owned(),
        1..60 => format!(text!(browse::deleted_minutes_min_ago), minutes = minutes),
        60..1440 => format!(text!(browse::deleted_h_ago), minutes / 60),
        _ if days == 1 => text!(browse::deleted_a_day_ago).to_owned(),
        _ if days < 60 => format!(text!(browse::deleted_days_days_ago), days = days),
        _ if days < 730 => format!(text!(browse::deleted_months_ago), days / 30),
        _ => format!(text!(browse::deleted_years_ago), days / 365),
    }
}

fn count_label(items: impl IntoIterator<Item = TrashKey>) -> String {
    let (folders, books) = items.into_iter().fold((0, 0), |(folders, books), key| match key {
        TrashKey::Folder(_) => (folders + 1, books),
        TrashKey::Book(_) => (folders, books + 1),
    });
    crate::ui::selection_count(folders, books)
}

pub(crate) struct TrashPage {
    ui: LibraryContext,
    error: Option<SharedString>,
    /// The load in flight. Replacing it drops the one before, which cancels it.
    request: Option<Task<()>>,
    refresh_pending: bool,
    selection: HashSet<TrashKey>,
    list: TrashList,
    /// Created on first render, since an input needs a window.
    search: SearchField,
    focus: FocusHandle,
    _subscriptions: [Subscription; 2],
}

impl TrashPage {
    pub(crate) fn new(ui: LibraryContext, cx: &mut Context<Self>) -> Self {
        let subscriptions = [
            cx.subscribe(&ui.updates(), |_, _, _: &LibraryFileActionsChanged, cx| cx.notify()),
            cx.subscribe(&ui.updates(), |page, _, _: &LibraryContentsChanged, cx| {
                page.refresh_pending = true;
                cx.notify();
            }),
        ];
        Self { ui, error: None, request: None, refresh_pending: true, selection: HashSet::new(), list: TrashList::default(), search: Default::default(), focus: cx.focus_handle().tab_index(0).tab_stop(true), _subscriptions: subscriptions }
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_pending = false;
        let library = self.ui.backend().clone();
        let task = cx.spawn(async move |page, cx| {
            let result = library.trash().await;
            cx.wait_for_update_slot().await;
            let _ = page.update(cx, |page, cx| {
                page.request = None;
                match result {
                    Ok(contents) => {
                        let query = page.search.cached().map(|search| search.read(cx).value()).unwrap_or_default();
                        page.list.install(contents, &query);
                        let present: HashSet<_> = page.list.items().iter().map(TrashItem::key).collect();
                        page.selection.retain(|key| present.contains(key));
                        page.error = None;
                    }
                    Err(error) => page.error = Some(user_facing_error(&error, text!(browse::could_not_load_trash_please_try_again)).into()),
                }
                cx.notify();
            });
        });
        self.request = Some(task);
    }

    fn filter_search(&mut self, query: String, _: &mut Window, cx: &mut Context<Self>) {
        self.list.filter(&query);
        cx.notify();
    }

    /// Runs one Trash action. Success needs no reload here: the library
    /// reports its contents changed, and that refreshes this page.
    fn run<F: Future<Output = Result<(), library_backend::LibraryError>> + 'static>(&mut self, operation: impl FnOnce(LibraryClient) -> F, action: &'static str, cx: &mut Context<Self>) {
        let operation = operation(self.ui.backend().clone());
        cx.spawn(async move |page, cx| {
            if let Err(error) = operation.await {
                let _ = page.update_in(cx, |_, window, cx| {
                    notify_error("trash-action-error", format!(text!(browse::could_not), user_facing_error(&error, ""), action = action), window, cx);
                });
            }
        })
        .detach();
    }

    fn restore(&mut self, items: Vec<TrashKey>, cx: &mut Context<Self>) {
        if self.ui.files_busy() {
            return;
        }
        for item in items {
            self.selection.remove(&item);
            match item {
                TrashKey::Book(id) => self.run(move |library| async move { library.restore_book(id).await }, text!(browse::restore_book), cx),
                TrashKey::Folder(id) => self.run(move |library| async move { library.restore_directory(id, None).await.map(drop) }, text!(browse::restore_folder), cx),
            }
        }
        cx.notify();
    }

    fn purge(&mut self, items: Vec<TrashKey>, cx: &mut Context<Self>) {
        if self.ui.files_busy() {
            return;
        }
        for item in items {
            self.selection.remove(&item);
            match item {
                TrashKey::Book(id) => self.run(move |library| async move { library.purge_book(id).await }, text!(browse::delete_book_permanently), cx),
                TrashKey::Folder(id) => self.run(move |library| async move { library.purge_directory(id).await }, text!(browse::delete_folder_permanently), cx),
            }
        }
        cx.notify();
    }

    fn empty(&mut self, cx: &mut Context<Self>) {
        if self.ui.files_busy() {
            return;
        }
        self.selection.clear();
        self.run(|library| async move { library.empty_trash().await }, text!(browse::empty_trash), cx);
        cx.notify();
    }

    /// Asks before deleting for good. `everything` empties Trash in one
    /// command rather than purging the items one by one.
    fn confirm_purge(&mut self, items: Vec<TrashKey>, everything: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.ui.files_busy() {
            return;
        }
        if items.is_empty() {
            return;
        }
        let title: SharedString = match items.as_slice() {
            [item] => match self.list.items().iter().find(|entry| entry.key() == *item) {
                Some(item) => format!(text!(browse::delete_permanently), item.name()).into(),
                None => return,
            },
            _ => format!(text!(browse::confirm_delete_items), count_label(items.iter().copied())).into(),
        };
        let page = cx.weak_entity();
        let items: Rc<[TrashKey]> = items.into();
        window.open_alert_dialog(cx, move |dialog, window, _| {
            let page = page.clone();
            let items = items.clone();
            components::confirmation_dialog(dialog, window)
                .title(title.clone())
                .button_props(DialogButtonProps::default().ok_text(text!(browse::delete_permanently_action)).ok_variant(ButtonVariant::Danger).cancel_text(text!(common::cancel)).show_cancel(true))
                .on_ok(move |_, _, cx| {
                    let items = items.clone();
                    let _ = page.update(cx, |page, cx| if everything { page.empty(cx) } else { page.purge(items.to_vec(), cx) });
                    true
                })
        });
    }

    fn all_keys(&self) -> Vec<TrashKey> {
        self.list.items().iter().map(TrashItem::key).collect()
    }

    fn selected_keys(&self) -> Vec<TrashKey> {
        self.list.items().iter().map(TrashItem::key).filter(|key| self.selection.contains(key)).collect()
    }

    fn matching_keys(&self) -> Vec<TrashKey> {
        self.list.visible_items().map(TrashItem::key).collect()
    }

    fn render_item(&self, item: &TrashItem, now: i64, theme: components::BrowserTheme, cx: &Context<Self>) -> Stateful<Div> {
        let key = item.key();
        let selected = self.selection.contains(&key);
        let checkbox = components::selection_checkbox(format!("trash-select-{key}"), item.name().to_owned(), selected).debug_selector(move || format!("trash-select-{key}")).on_click(cx.listener(move |page, checked, _, cx| {
            if *checked {
                page.selection.insert(key);
            } else {
                page.selection.remove(&key);
            }
            cx.notify();
        }));
        let leading = match item {
            TrashItem::Folder(_) => IconName::Folder,
            TrashItem::Book(_) => IconName::BookOpen,
        };
        let restore = components::action_button(format!("trash-restore-{key}"), text!(browse::restore))
            .icon(IconName::Undo2)
            .debug_selector(move || format!("trash-restore-{key}"))
            .disabled(self.ui.files_busy())
            .on_click(cx.listener(move |page, _, _, cx| page.restore(vec![key], cx)));
        let delete = components::delete_icon_button(format!("trash-delete-{key}"), text!(browse::delete_permanently_action))
            .disabled(self.ui.files_busy())
            .on_click(cx.listener(move |page, _, window, cx| page.confirm_purge(vec![key], false, window, cx)));
        components::trash_row(selected, checkbox, leading, item.name().to_owned(), item.description(now), components::row(components::SPACE_SM).flex_none().child(restore).child(delete), theme)
            .id(format!("trash-row-{key}"))
            .debug_selector(move || format!("trash-row-{key}"))
    }

    fn render_select_all(&self, cx: &Context<Self>) -> components::Button {
        let all_selected = self.matching_keys().iter().all(|key| self.selection.contains(key));
        components::action_button("trash-select-all", if all_selected { text!(browse::clear_selection) } else { text!(browse::select_all) }).debug_selector(|| "trash-select-all".into()).on_click(cx.listener(move |page, _, _, cx| {
            for key in page.matching_keys() {
                if all_selected {
                    page.selection.remove(&key);
                } else {
                    page.selection.insert(key);
                }
            }
            cx.notify();
        }))
    }

    fn render_selection_bar(&self, theme: components::BrowserTheme, cx: &mut Context<Self>) -> Option<Div> {
        if self.selection.is_empty() {
            return None;
        }
        let clear = components::icon_button("trash-clear-selection", text!(browse::clear_selection), IconName::Close).on_click(cx.listener(|page, _, _, cx| {
            page.selection.clear();
            cx.notify();
        }));
        let restore = components::action_button("trash-restore-selection", text!(browse::restore)).icon(IconName::Undo2).disabled(self.ui.files_busy()).on_click(cx.listener(|page, _, _, cx| page.restore(page.selected_keys(), cx)));
        let delete = components::danger_button("trash-delete-selection")
            .label(text!(browse::delete_permanently_action))
            .icon(IconName::Delete)
            .disabled(self.ui.files_busy())
            .on_click(cx.listener(|page, _, window, cx| page.confirm_purge(page.selected_keys(), false, window, cx)));
        Some(components::selection_bar(format!(text!(browse::selected), count_label(self.selection.iter().copied())), [restore, delete], clear, theme))
    }

    fn render_list(&self, theme: components::BrowserTheme, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let rows = uniform_list(
            "trash-list",
            self.list.visible.len(),
            cx.processor(move |page, range: Range<usize>, _, cx| {
                range
                    .map(|index| match page.list.visible.get(index).map(|&index| &page.list.items()[index]) {
                        Some(item) => page.render_item(item, now, theme, cx).into_any_element(),
                        None => div().into_any_element(),
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.list.state);
        components::trash_list(rows, Scrollbar::new(&self.list.state).axis(ScrollbarAxis::Vertical)).into_any_element()
    }
}

impl Render for TrashPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.refresh_pending && self.request.is_none() {
            self.refresh(cx);
        }
        let theme = components::browser_theme(cx);
        let now = now_ms();
        let has_items = !self.list.items().is_empty();
        let heading = if components::uses_mobile_navigation(window) {
            components::mobile_navigation_heading(text!(browse::trash), (!components::has_native_back_button()).then(|| components::back_button("mobile-navigation-back").debug_selector(|| "mobile-navigation-back".into()).on_click(|_, window, cx| window.dispatch_action(Box::new(crate::DismissSettings), cx))), theme)
        } else {
            components::browser_topbar_left().child(components::section_title(text!(browse::trash)))
        };
        let search = has_items.then(|| components::browser_search_control(&self.search.input(text!(browse::search_trash), window, cx, Self::filter_search)));
        let empty_trash = has_items.then(|| {
            components::danger_button("empty-trash")
                .label(text!(browse::empty_trash_action))
                .icon(IconName::Delete)
                .disabled(self.ui.files_busy())
                .on_click(cx.listener(|page, _, window, cx| page.confirm_purge(page.all_keys(), true, window, cx)))
        });
        let header = components::topbar(theme).child(heading).children(search).child(components::browser_topbar_right().children(empty_trash));
        let select_all = (!self.list.visible.is_empty()).then(|| components::trash_select_all(self.render_select_all(cx)));
        let body = match self.list.items.as_ref() {
            None => components::browser_settings_page().child(components::browser_loading_message(text!(browse::loading_trash), theme)).into_any_element(),
            Some(_) if !has_items => components::browser_settings_page().child(components::browser_actionable_empty(text!(browse::trash_is_empty), div(), theme)).into_any_element(),
            Some(_) if self.list.visible.is_empty() => components::browser_settings_page().child(components::browser_settings_content(components::SettingsContentWidth::Standard).child(components::browser_inline_note(text!(browse::no_matches), theme))).into_any_element(),
            Some(_) => self.render_list(theme, now, cx),
        };
        let body = with_retry_banner(body, self.error.clone(), "retry-section", cx.listener(|page, _, _, cx| page.refresh(cx)));
        components::library_section_content()
            .track_focus(&self.focus)
            .key_context("Trash")
            .on_action(cx.listener(|page, _: &crate::SelectLoadedItems, _, cx| {
                page.selection = page.matching_keys().into_iter().collect();
                cx.notify();
            }))
            .on_key_down(cx.listener(|page, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.modifiers != gpui::Modifiers::default() || page.search.cached().is_some_and(|search| search.read(cx).focus_handle(cx).contains_focused(window, cx)) {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "pageup" | "pagedown" => {
                        let scroll = &page.list.state.0.borrow().base_handle;
                        let mut offset = scroll.offset();
                        offset.y += scroll.bounds().size.height * if event.keystroke.key == "pageup" { 1.0 } else { -1.0 };
                        scroll.set_offset(offset);
                    }
                    "escape" if !page.selection.is_empty() => page.selection.clear(),
                    _ => return,
                }
                cx.notify();
                cx.stop_propagation();
            }))
            .child(header)
            .children(select_all)
            .child(body)
            .children(self.render_selection_bar(theme, cx))
            .into_any_element()
    }
}

impl Focusable for TrashPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
