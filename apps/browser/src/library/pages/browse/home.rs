//! Home: read-only shelves of recent activity, for opening books. Its bounded
//! shelves load in full; only their presentation scrolls.

use std::{cell::Cell, collections::HashMap, rc::Rc};

use gpui::prelude::*;
use gpui::{App, AppContext, Bounds, Context, Entity, FocusHandle, Focusable, IntoElement, Pixels, Render, ScrollHandle, SharedString, StyleRefinement, Subscription, Window, div, point, px};
use gpui_component::carousel::{Carousel, CarouselContent, CarouselItem, CarouselState};
use gpui_component::menu::OpenContextMenu;
use gpui_component::scroll::{Scrollbar, ScrollbarAxis};
use gpui_component::{ElementExt as _, IconName};
use library_model::{BookCardRow, BrowseEntry, BrowseLocation, CardKey};
use ui_components as components;
use ui_text::text;

use super::listing::{BrowseKind, BrowseListing};
use super::navigator::{BrowseNavigator, Loaded};
use crate::NavigationKey;
use crate::library::operations::BookCommands;
use crate::library::pages::with_retry_banner;
use crate::library::services::LibraryContext;
use crate::library::widgets::{BookCardElement, BookCardInteraction, BookCardPresentation, BookCardView};

pub(crate) struct HomePage {
    navigator: Entity<BrowseNavigator>,
    focus: FocusHandle,
    shelves: Vec<(BrowseLocation, Entity<BookShelf>)>,
    scroll: ScrollHandle,
    _subscriptions: [Subscription; 2],
}

impl HomePage {
    pub(crate) fn new(ui: LibraryContext, cx: &mut Context<Self>) -> Self {
        // Cards here only open books, so they raise no folder commands.
        let listing = BrowseListing::new(ui.clone(), BrowseKind::Home, Rc::new(|_, _, _| {}));
        let navigator = cx.new(|cx| BrowseNavigator::new(ui, BrowseKind::Home, listing, cx));
        let subscriptions = [
            cx.observe(&navigator, |_, _, cx| cx.notify()),
            cx.subscribe(&navigator, |home, _, _: &Loaded, cx| home.install(cx)),
        ];
        Self { navigator, focus: cx.focus_handle(), shelves: Vec::new(), scroll: ScrollHandle::default(), _subscriptions: subscriptions }
    }

    fn install(&mut self, cx: &mut Context<Self>) {
        let navigator = self.navigator.read(cx);
        let commands = navigator.listing.commands();
        let mut sections: Vec<_> = navigator
            .listing
            .items
            .entries
            .iter()
            .filter_map(|entry| match entry {
                BrowseEntry::Shelf(section) => Some((section.parent.id, section.entries.iter().filter_map(BrowseEntry::book).cloned().collect::<Vec<_>>())),
                _ => None,
            })
            .collect();
        let direct = navigator.listing.items.entries.iter().filter_map(BrowseEntry::book).cloned().collect::<Vec<_>>();
        if !direct.is_empty() {
            sections.push((BrowseLocation::Home(None), direct));
        }
        let mut retained: HashMap<_, _> = self.shelves.drain(..).collect();
        self.shelves = sections
            .into_iter()
            .map(|(location, books)| {
                let shelf = retained.remove(&location).unwrap_or_else(|| cx.new(|cx| BookShelf::new(location, cx)));
                shelf.update(cx, |shelf, cx| shelf.install(books, &commands, cx));
                (location, shelf)
            })
            .collect();
        cx.notify();
    }
}

impl Focusable for HomePage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for HomePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.navigator.update(cx, |navigator, cx| navigator.refresh_if_needed(cx));
        let error = self.navigator.read(cx).error().cloned();
        #[cfg(target_os = "android")]
        if self.navigator.read(cx).listing.installed_query.is_some() || error.is_some() {
            crate::android_startup::initial_content_ready(_window, cx);
        }
        let shelves = div()
            .id("home-shelves")
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .key_context("NavigationKeys")
            // A focused shelf handles its own arrows, Home, End, Enter and menu key.
            .on_action(cx.listener(|home, key: &NavigationKey, window, cx| {
                let pages = match key {
                    NavigationKey::PreviousPage => 1.0,
                    NavigationKey::NextPage => -1.0,
                    _ => return cx.propagate(),
                };
                home.scroll.scroll_by_page(point(0.0, pages), window, cx);
            }))
            .child(
                div()
                    .id("home-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(components::column(components::SPACE_MD).w_full().min_w_0().p(px(components::CONTENT_INSET)).children(self.shelves.iter().map(|(_, shelf)| shelf.clone()))),
            )
            .child(Scrollbar::new(&self.scroll).axis(ScrollbarAxis::Vertical));
        with_retry_banner(shelves.into_any_element(), error, "retry-section", cx.listener(|home, _, _, cx| home.navigator.update(cx, |navigator, cx| navigator.reload(cx))))
    }
}

struct ShelfBook {
    row: BookCardRow,
    card: Entity<BookCardView>,
    view: Entity<BookCardElement>,
    _changed: Subscription,
}

/// One tab stop: arrows move the carousel's selection, which Enter opens and
/// the menu key shows the commands of.
struct BookShelf {
    location: BrowseLocation,
    state: Entity<CarouselState>,
    books: Vec<ShelfBook>,
    selected_bounds: Rc<Cell<Bounds<Pixels>>>,
    _changes: [Subscription; 2],
}

impl BookShelf {
    fn new(location: BrowseLocation, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|_| CarouselState::new(0));
        let changes = [cx.observe(&state, |_, _, cx| cx.notify()), cx.observe_global::<crate::preferences::CoverTextSetting>(|_, cx| cx.notify())];
        Self { location, state, books: Vec::new(), selected_bounds: Rc::default(), _changes: changes }
    }

    /// The selected book, while the shelf has the keyboard.
    fn keyboard_book(&self, window: &Window, cx: &App) -> Option<Entity<BookCardView>> {
        let state = self.state.read(cx);
        state.focus_handle(cx).is_focused(window).then_some(())?;
        self.books.get(state.selected_index()?).map(|book| book.card.clone())
    }

    fn install(&mut self, books: Vec<BookCardRow>, commands: &BookCommands, cx: &mut Context<Self>) {
        let selected = self.state.read(cx).selected_index().and_then(|index| self.books.get(index)).map(|book| book.row.key());
        let mut retained: HashMap<CardKey, _> = self.books.drain(..).map(|book| (book.row.key(), book)).collect();
        self.books = books
            .into_iter()
            .map(|row| {
                if let Some(mut book) = retained.remove(&row.key()) {
                    book.card.update(cx, |card, cx| card.replace_row(row.clone(), cx));
                    book.row = row;
                    return book;
                }
                let card = BookCardView::create_in_grid(row.clone(), commands.ui.clone(), commands.events.clone(), commands.folder_commands, commands.copy_from_library, cx);
                let view = BookCardView::presentation(card.clone(), BookCardPresentation::Section, cx);
                let changed = cx.observe(&card, |_, _, cx| cx.notify());
                ShelfBook { row, card, view, _changed: changed }
            })
            .collect();
        let index = selected.and_then(|key| self.books.iter().position(|book| book.row.key() == key)).unwrap_or_default();
        self.state.update(cx, |state, cx| {
            state.set_item_count(self.books.len(), cx);
            state.set_selected_index(index, cx);
        });
        cx.notify();
    }
}

impl Render for BookShelf {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shelf_focused = self.state.read(cx).focus_handle(cx).is_focused(window);
        let selected = self.state.read(cx).selected_index();
        let theme = components::browser_theme(cx);
        let id = format!("home-shelf-{}", self.location);
        let label: SharedString = components::browse_location_label(self.location, "").to_owned().into();
        let cover_height = components::SECTION_CARD_COVER_WIDTH / components::BOOK_COVER_ASPECT_RATIO;
        let height = components::book_shelf_height(crate::preferences::current_cover_text(cx), window.rem_size());
        let gap = components::BOOK_GRID_BOOK_GAP;
        let items = self
            .books
            .iter()
            .enumerate()
            .map(|(index, book)| {
                BookCardView::prefetch_for_window(&book.card, window, cx);
                let ratio = book.card.read(cx).cover_ratio();
                let width = px(cover_height * ratio + (components::BOOK_CARD_PADDING - 1.0) * 2.0);
                let cursor = selected == Some(index);
                let interaction = BookCardInteraction { focused: shelf_focused && cursor, ..Default::default() };
                let bounds = self.selected_bounds.clone();
                CarouselItem::new(("home-book", index), index, &self.state)
                    .accessibility_label(book.row.title.clone())
                    .w(width + px(gap))
                    .pl(px(gap))
                    .h(height)
                    .child(BookCardView::present(book.view.clone(), interaction, window, cx))
                    .when(cursor, |item| item.on_prepaint(move |laid_out, _, _| bounds.set(laid_out)))
            })
            .collect::<Vec<_>>();
        let state = self.state.read(cx);
        let arrow = |suffix: &str, title: &'static str, icon: IconName, enabled: bool, forward: bool| {
            components::section_card_cover_arrow(format!("{id}-{suffix}"), title, icon, enabled, theme).on_click(cx.listener(move |shelf, _, _, cx| {
                shelf.state.update(cx, |state, cx| if forward { state.select_next(cx) } else { state.select_previous(cx) });
            }))
        };
        let arrows = (!components::uses_mobile_navigation(window))
            .then(|| [arrow("previous", text!(browse::previous_entries), IconName::ChevronLeft, state.has_previous(), false), arrow("next", text!(browse::next_entries), IconName::ChevronRight, state.has_next(), true)]);
        let band = components::section_card_band(
            components::section_card_band_index(BrowseKind::Home.child_icon(), &self.location.to_string()),
            div().id("heading"),
            components::single_line(label.clone()).id("title"),
            false,
            false,
            BookCardInteraction::default(),
            None,
            arrows,
            theme,
        );
        // The selected book shows the keyboard cursor, not the whole shelf.
        let content = Carousel::new(id, &self.state).accessibility_label(label).focus_ring(false).w_full().min_w_0().child(CarouselContent::new(&self.state).h(height).track_style(StyleRefinement::default().ml(px(-gap))).children(items));
        components::column(0.0)
            .w_full()
            .flex_none()
            .child(band)
            .child(content)
            .on_action(cx.listener(|shelf, key: &NavigationKey, window, cx| match (key, shelf.keyboard_book(window, cx)) {
                (NavigationKey::Activate, Some(book)) => BookCardView::activate(&book, shelf.selected_bounds.get().bottom_left(), window, cx),
                _ => cx.propagate(),
            }))
            .on_action(cx.listener(|shelf, _: &OpenContextMenu, window, cx| match shelf.keyboard_book(window, cx) {
                Some(book) => BookCardView::open_menu(&book, shelf.selected_bounds.get().bottom_left(), window, cx),
                None => cx.propagate(),
            }))
    }
}
