//! Responsive graph and books layout, with its own compact-panel state.
use super::navigator::BrowseNavigator;
use crate::preferences::{current_browsing_preferences, save_graph_sidebar_width};
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, FocusHandle, IntoElement, Window};
use gpui_component::resizable::{h_resizable, resizable_panel};
use ui_components as components;

pub(super) struct BooksPanel {
    expanded: bool,
}

impl BooksPanel {
    pub(super) fn new<T: 'static>(cx: &mut Context<T>) -> Entity<Self> {
        let panel = cx.new(|_| Self { expanded: false });
        cx.observe(&panel, |_, _, cx| cx.notify()).detach();
        panel
    }
    pub(super) fn render_panel(&self, navigator: &Entity<BrowseNavigator>, graph: AnyElement, listing: AnyElement, focus: &FocusHandle, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let navigator = navigator.read(cx);
        if navigator.listing.book_count() == 0 {
            return gpui::div().size_full().track_focus(focus).child(graph).into_any_element();
        }
        if components::WindowWidthClass::for_window(window).is_compact() {
            let theme = components::browser_theme(cx);
            let expanded = self.expanded;
            let panel = components::browser_graph_books_panel(
                expanded,
                listing,
                cx.listener(|page, _, _, cx| {
                    page.expanded = !page.expanded;
                    cx.notify();
                }),
                theme,
            );
            components::full_size_column().when(!expanded, |layout| layout.track_focus(focus)).child(graph).child(panel).into_any_element()
        } else {
            let width = current_browsing_preferences(cx).graph_sidebar_width_px().max(166);
            h_resizable("graph-books-panel")
                .child(resizable_panel().child(graph))
                .child(components::browser_graph_books_sidebar(width).child(listing))
                .on_resize(|state, _, cx| {
                    if let Some(width) = state.read(cx).sizes().get(1) {
                        save_graph_sidebar_width(f32::from(*width).round().max(166.0) as u32, cx);
                    }
                })
                .into_any_element()
        }
    }
}
