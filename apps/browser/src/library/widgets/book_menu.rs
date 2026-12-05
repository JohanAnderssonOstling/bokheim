//! Book information, detail loading, and dismissal before commands.
use super::SelectionAction;
use crate::library::operations::BookCommands;
use crate::ui::notify_error;
use book_model::AuthorId;
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Div, Entity, IntoElement, Pixels, Point, Render, SharedString, Subscription, Task, Window};
use gpui_component::popover::PopoverState;
use gpui_component::{Disableable, IconName};
use library_model::BookDetail;
use library_model::{BookCardRow, BookSource};
use std::collections::HashSet;
use ui_components::{self as components, Button, user_facing_error};
use ui_text::text;

pub(super) struct BookOverlay {
    book: BookCardRow,
    commands: BookCommands,
    _file_updates: Subscription,
    _download_updates: Option<Subscription>,
    detail: Option<BookDetail>,
    state: Entity<PopoverState>,
    load: Option<Task<()>>,
}

impl BookOverlay {
    pub(super) fn new(book: BookCardRow, commands: BookCommands, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| PopoverState::new(false, cx));
        state.update(cx, |state, cx| state.show(window, cx));
        let file_updates = cx.subscribe(&commands.ui.updates(), |_, _, _: &crate::library::services::LibraryFileActionsChanged, cx| cx.notify());
        let download_updates = book.library_file().map(|id| commands.ui.subscribe_download(id, cx, |_, _, cx| cx.notify()));
        let library = commands.ui.backend().clone();
        let source = book.source;
        let load = cx.spawn_in(window, async move |overlay, window| {
            let result = library.book_source_detail(source).await;
            let _ = overlay.update_in(window, |overlay, window, cx| {
                match result {
                    Ok(detail) => overlay.detail = Some(detail),
                    Err(error) => notify_error("book-overlay-details-error", user_facing_error(&error, text!(browse::could_not_load_book_details_please_try_again)), window, cx),
                }
                cx.notify();
            });
        });
        Self { book, commands, detail: None, state, load: Some(load), _file_updates: file_updates, _download_updates: download_updates }
    }

    pub(super) fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load.take();
        self.state.update(cx, |state, cx| state.dismiss(window, cx));
        cx.notify();
    }

    fn overlay_button(&self, book: &BookCardRow, action: &SelectionAction, theme: components::BrowserTheme) -> Button {
        let id = SharedString::from(format!("book-overlay-{}-{}", action.id, book.key()));
        let action = match action.id {
            "add" => action.clone().with_label(text!(browse::add)),
            "copy" => action.clone().with_label(text!(common::copy)),
            "move" => action.clone().with_label(text!(browse::move)),
            _ => action.clone(),
        };
        let button = action.command_button(id, matches!(action.id, "open" | "add"), theme);
        if action.id == "remove" { button.tooltip(if book.source_directory.is_some() { text!(browse::remove_from_this_folder_and_to_trash_if_it_is_in_no) } else { text!(browse::move_to_trash) }) } else { button }
    }
    fn overlay_command_button(&self, book: &BookCardRow, action: &SelectionAction, overlay: &Entity<Self>, theme: components::BrowserTheme) -> Button {
        let overlay = overlay.clone();
        let command = action.id;
        self.overlay_button(book, action, theme).on_click(move |_, window, cx| Self::run_command(&overlay, command, window, cx))
    }

    /// Title, byline, and the facts worth a glance: an audiobook's length, or
    /// whether a catalog book is held or can be had at all.
    fn overlay_headline(&self, book: &BookCardRow, detail: Option<&BookDetail>, overlay: &Entity<Self>, theme: components::BrowserTheme) -> Div {
        let mut headline = components::book_overlay_headline().child(components::book_overlay_title(book.title.clone(), book.subtitle.as_deref(), theme));
        // The card knows one author line; the detail knows who each name is.
        // Until it lands the line is stated rather than linked.
        let mut byline = components::book_overlay_byline(theme);
        match detail.filter(|detail| !detail.authors.is_empty()) {
            Some(detail) => {
                byline = self.overlay_name_links(book, byline.child(components::book_overlay_byline_text(text!(browse::by))), detail.authors.iter().map(|author| (author.id, author.name.clone())), "author", overlay, theme);
                if !detail.credits.is_empty() {
                    byline = self.overlay_name_links(book, byline.child(components::book_overlay_byline_text(text!(browse::read_by))), detail.credits.iter().map(|credit| (credit.id, credit.name.clone())), "narrator", overlay, theme);
                }
            }
            None if !book.author.trim().is_empty() => byline = byline.child(components::book_overlay_byline_text(text!(browse::by))).child(components::book_overlay_byline_text(book.author.clone())),
            None => {}
        }
        headline = headline.child(byline);

        headline
    }
    /// Names that open their author's page, a comma after each but the last.
    fn overlay_name_links(&self, book: &BookCardRow, mut byline: Div, names: impl ExactSizeIterator<Item = (AuthorId, String)>, role: &str, overlay: &Entity<Self>, theme: components::BrowserTheme) -> Div {
        let key = book.key();
        let last = names.len().saturating_sub(1);
        for (index, (author, name)) in names.enumerate() {
            let open = crate::OpenAuthor { author, name: name.clone() };
            let overlay = overlay.clone();
            let link = components::book_overlay_name_link(
                format!("book-overlay-{role}-{key}-{author}"),
                name,
                index < last,
                move |_, window, cx| {
                    overlay.update(cx, |overlay, cx| overlay.dismiss(window, cx));
                    window.dispatch_action(Box::new(open.clone()), cx);
                },
                theme,
            );
            byline = byline.child(link);
        }
        byline
    }
    /// Subjects, facts, and the full description.
    fn overlay_body(&self, book: &BookCardRow, detail: Option<&BookDetail>, overlay: &Entity<Self>, theme: components::BrowserTheme, cx: &mut App) -> Vec<AnyElement> {
        let key = book.key();
        let mut body = Vec::new();
        if let Some(detail) = detail.filter(|detail| !detail.subjects.is_empty()) {
            let mut subjects = components::book_overlay_subjects();
            for (index, path) in detail.subjects.iter().enumerate() {
                let labels = path.iter().map(|segment| SharedString::from(segment.name.clone())).collect::<Vec<_>>();
                let (path, overlay) = (path.clone(), overlay.clone());
                subjects = subjects.child(components::book_overlay_subject(format!("book-overlay-subject-{key}-{index}"), &labels, theme, move |crumb, element| {
                    let (open, overlay) = (crate::OpenSubject { path: path[..=crumb].to_vec() }, overlay.clone());
                    element.on_click(move |_, window, cx| {
                        overlay.update(cx, |overlay, cx| overlay.dismiss(window, cx));
                        window.dispatch_action(Box::new(open.clone()), cx);
                    })
                }));
            }
            body.push(subjects.into_any_element());
        }
        let mut facts = Vec::new();
        if let Some(duration) = book.audiobook_duration_ms {
            facts.push(SharedString::from(crate::ui::spoken_duration(duration)));
        }
        if book.library_file().is_none() {
            if matches!(book.source, BookSource::ExternalCatalog { downloadable: false, .. }) {
                facts.push(text!(browse::not_offered_for_download).into());
            } else if self.commands.ui.backend().catalog_book_held(book.source) {
                facts.push(text!(browse::in_your_library).into());
            }
        }
        if !facts.is_empty() {
            body.push(components::book_overlay_facts(facts, theme).into_any_element());
        }
        if let Some(detail) = detail {
            body.extend(ui_html_components::BookDescription::new(detail.description.clone()).map(|description| description.render(theme, cx).into_any_element()));
        }
        body
    }
}

impl Render for BookOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let overlay = cx.entity();
        let book = self.book.clone();
        let theme = components::browser_theme(cx);
        let commands = self.commands.actions(vec![book.clone()], true, cx);

        let headline = self.overlay_headline(&book, self.detail.as_ref(), &overlay, theme);
        let body = self.overlay_body(&book, self.detail.as_ref(), &overlay, theme, cx);
        let mut actions: Vec<Button> = commands.iter().map(|action| self.overlay_command_button(&book, action, &overlay, theme)).collect();
        if matches!(book.source, BookSource::ExternalCatalog { downloadable: false, .. }) {
            let url = self.detail.as_ref().and_then(|detail| detail.external_url.clone());
            let label = if url.as_deref().is_some_and(|url| url.starts_with("https://litteraturbanken.se/")) { text!(browse::open_on_litteraturbanken) } else { text!(browse::open_at_source) };
            let overlay = overlay.clone();
            actions.push(components::primary_button("book-overlay-open-source").label(label).icon(IconName::ExternalLink).disabled(url.is_none()).on_click(move |_, window, cx| {
                if let Some(url) = &url {
                    overlay.update(cx, |overlay, cx| overlay.dismiss(window, cx));
                    cx.open_url(url);
                }
            }));
        }
        let on_dismiss = window.handler_for(&overlay, |overlay, window, cx| overlay.dismiss(window, cx));
        components::book_overlay(format!("book-overlay-{}", book.key()), &self.state, headline, body, actions, on_dismiss, window, cx)
    }
}

impl BookOverlay {
    pub(super) fn is_open(&self, cx: &App) -> bool {
        self.state.read(cx).is_open()
    }

    fn run_command(overlay: &Entity<Self>, command: &str, window: &mut Window, cx: &mut App) {
        let action = overlay.read_with(cx, |overlay, cx| overlay.commands.available_action(overlay.book.clone(), command, cx));
        if let Some(action) = action {
            overlay.update(cx, |overlay, cx| overlay.dismiss(window, cx));
            action.run(window, cx);
        }
    }
}

impl BookCommands {
    pub(crate) fn show_menu(&self, mut books: Vec<BookCardRow>, position: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let Some(host) = self.ui.context_menu().upgrade() else { return };
        let mut seen = HashSet::new();
        books.retain(|book| seen.insert(book.key()));
        if books.len() == 1 {
            host.update(cx, |host, cx| host.show_book(books.remove(0), self.clone(), window, cx));
        } else {
            let actions = self.selection_actions(books, cx);
            host.update(cx, |host, cx| host.show(position, window, cx, move |menu| actions.iter().fold(menu, |menu, action| action.menu_item(menu))));
        }
    }
}
