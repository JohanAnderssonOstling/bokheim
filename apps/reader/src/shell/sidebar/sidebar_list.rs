//! Variable-height sidebar lists. Keep row descriptions, not off-screen elements.

use gpui::prelude::*;
use gpui::{AnyElement, App, Entity, ListOffset, ListState, Modifiers, Window, div, list, px};
use gpui_component::scroll::{Scrollbar, ScrollbarAxis};
use ui_components as components;

/// Unknown heights cannot locate an off-screen row by pixel offset. Anchor
/// directly to its index so reaching it never measures the intervening rows.
pub(crate) fn reveal_row(state: &ListState, row: usize) {
    let viewport = state.viewport_bounds();
    if state.bounds_for_item(row).is_some_and(|bounds| bounds.top() >= viewport.top() && bounds.bottom() <= viewport.bottom()) {
        return;
    }
    state.scroll_to(ListOffset { item_ix: row, offset_in_item: px(0.0) });
}

/// The callback only reads the owner: GPUI invokes it during layout, when
/// updating the same entity would cause a reentrant entity borrow.
pub(crate) fn panel<C: 'static>(
    id: &'static str, target: &Entity<C>, state: &ListState, theme: components::BrowserTheme, render_row: impl Fn(&C, usize, &Entity<C>, components::BrowserTheme, &mut Window, &App) -> AnyElement + 'static,
) -> AnyElement {
    let owner = target.downgrade();
    let rows = list(state.clone(), move |row, window, cx| {
        let Some(owner) = owner.upgrade() else { return div().into_any_element() };
        render_row(owner.read(cx), row, &owner, theme, window, cx)
    })
    .size_full()
    .pr(px(components::READER_SCROLLBAR_GUTTER_PX));
    let scroll = state.clone();
    div()
        .id(id)
        .relative()
        .flex_1()
        .size_full()
        .min_h_0()
        .min_w_0()
        .bg(theme.page_bg)
        .on_key_down(move |event, window, cx| {
            if event.keystroke.modifiers != Modifiers::default() {
                return;
            }
            let direction = match event.keystroke.key.as_str() {
                "pageup" => -1.0,
                "pagedown" => 1.0,
                _ => return,
            };
            if scroll.max_offset_for_scrollbar().y > px(0.0) {
                scroll.scroll_by(scroll.viewport_bounds().size.height * direction);
                window.refresh();
                cx.stop_propagation();
            }
        })
        .child(rows)
        // List discards height hints when its width changes, including on its
        // first layout. Restore estimates after painting so the scrollbar can
        // reach unvisited rows without measuring the entire collection.
        .child(components::list_resize_hints(state.clone(), px(80.0)))
        .child(Scrollbar::new(state).axis(ScrollbarAxis::Vertical))
        .into_any_element()
}
