//! Flex containers, sizing and positioning primitives.

use gpui::prelude::*;
use gpui::{AnyElement, AvailableSpace, Context, Div, Entity, IntoElement, Pixels, Size, Window, canvas, div, px};
// Keep the previous module paths available while related components live in
// focused modules.
pub use super::{list_rows::*, pages::*, typography::*};

/// A full-size vertical flex boundary for page and viewport content.
///
/// Fills the parent's layout box and permits both axes to shrink inside flex
/// parents. GPUI's `size_full` alone retains the default minimum size, which can
/// make nested panes or virtual-list viewports overflow instead of shrinking.
pub fn full_size_column() -> Div {
    div().size_full().min_h_0().min_w_0().flex().flex_col()
}

/// Render a full-size pane at its actual bounds without a stored measurement.
pub fn pane<T: 'static>(view: Entity<T>, render: impl FnOnce(&mut T, Size<Pixels>, &mut Window, &mut Context<T>) -> AnyElement + 'static) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let mut content = view.update(cx, |view, cx| render(view, bounds.size, window, cx));
            content.prepaint_as_root(bounds.origin, bounds.size.map(AvailableSpace::Definite), window, cx);
            content
        },
        |_, mut content, window, cx| content.paint(window, cx),
    )
    .size_full()
    .min_w_0()
    .min_h_0()
}

/// Takes the remaining height in a vertical flex parent and establishes a new
/// vertical flex boundary for its content.
pub fn remaining_space_column() -> Div {
    div().w_full().flex_1().min_h_0().min_w_0().flex().flex_col()
}

/// Covers the nearest positioned ancestor.
pub fn absolute_full_size() -> Div {
    div().absolute().inset_0().size_full()
}

/// Spans the top edge of the nearest positioned ancestor.
pub fn top_edge() -> Div {
    div().absolute().left_0().right_0().top_0()
}

/// Children side by side, centred on the cross axis, `gap` pixels apart.
pub fn row(gap: f32) -> Div {
    div().row(gap)
}

/// A [`row`] whose first and last children are pushed to its two ends.
pub fn spread_row(gap: f32) -> Div {
    row(gap).justify_between()
}

/// Children stacked top to bottom, `gap` pixels apart.
pub fn column(gap: f32) -> Div {
    div().column(gap)
}

/// A full-width column that can shrink within a flex parent.
pub fn full_width_column(gap: f32) -> Div {
    column(gap).w_full().min_w_0()
}

/// Content centred on both axes.
pub fn centered() -> Div {
    div().centered()
}

/// Shared sizing and containment for content supplied by application views.
pub trait ContentLayout: Styled + Sized {
    fn centered(self) -> Self {
        self.flex().items_center().justify_center()
    }

    fn row(self, gap: f32) -> Self {
        self.flex().items_center().gap(px(gap))
    }
    fn column(self, gap: f32) -> Self {
        self.flex().flex_col().gap(px(gap))
    }
}
impl<T: Styled + Sized> ContentLayout for T {}

