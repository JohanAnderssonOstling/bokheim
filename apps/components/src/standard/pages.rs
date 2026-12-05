//! Application page roots, navigation rail and section error presentation.

use gpui::prelude::*;
use gpui::{AnyElement, Div, IntoElement, Pixels, SharedString, div, px, rems};
use gpui_component::alert::Alert;

use crate::{BrowserTheme, SPACE_SM, Scrollable, ScrollableElement, compact_alert, full_size_column};

/// The application page frame shared by browser and reader views.
pub fn app_page(font_family: impl Into<SharedString>, font_size: Pixels, theme: BrowserTheme) -> Div {
    // Kobo's window Root already owns the same paper background.
    full_size_column().relative().overflow_hidden().when(!cfg!(feature = "kobo"), |page| page.bg(theme.page_bg)).text_color(theme.text).font_family(font_family).text_size(font_size)
}

/// Error presentation for a browser section.
///
/// The caller owns error-state branching and the retry element's behavior;
/// this helper only supplies their shared layout and styling.
pub fn browser_error_banner(error: impl Into<SharedString>, retry: impl IntoElement, body: AnyElement) -> Div {
    full_size_column()
        .gap(px(SPACE_SM))
        .child(div().w_full().flex().items_center().justify_between().gap(px(SPACE_SM)).child(compact_alert(Alert::error("browser-error", error.into()))).child(retry))
        .child(div().flex_1().min_h_0().child(body))
}

/// The rail column. Carries no edge of its own — see [`nav_rail_destinations`].
pub fn sidebar(theme: BrowserTheme) -> Scrollable<Div> {
    div().w(rems(crate::NAV_RAIL_SIZE_REM)).h_full().min_h_0().flex_none().flex().flex_col().gap_0().bg(theme.page_bg).overflow_y_scroll_hidden()
}

/// Everything in the rail below the library switcher.
///
/// Draws no edge against the content. A rail edge and a topbar underline were
/// tried and removed: nothing scrolls beneath either region — they are flex
/// siblings of the content, and the grid paginates rather than scrolls — so the
/// line marked a boundary the eye already had from a column of tiles meeting a
/// grid of cards.
/// The tiles keep their full height so the outer sidebar can scroll to every
/// destination in a short viewport.
pub fn nav_rail_destinations() -> Div {
    div().w_full().flex_none().flex().flex_col().gap_0()
}

