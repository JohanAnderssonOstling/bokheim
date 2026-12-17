//! One contents list, for every surface that shows one.
//!
//! Shared row presentation for the reader sidebar and audiobook chapters.
//! Each caller supplies its navigation and disclosure behavior.

use gpui::rems;
use ui_text::text;

use crate::Button;
use gpui::prelude::*;
use gpui::{Div, ElementId, MouseButton, Pixels, SharedString, Stateful, div, px};
use gpui_component::{Icon, IconName};
use std::time::Duration;

use crate::{BrowserTheme, CONTENTS_AMOUNT_WIDTH_REM, CONTENTS_DISCLOSURE_SIZE_REM, CONTENTS_ROW_GAP, CONTENTS_ROW_INDENT, CONTENTS_ROW_MIN_HEIGHT_REM, ContentLayout, SPACE_SM, TEXT_XS};

/// Sized for the timing header: as tall as the header, with an icon at its text size.
pub fn contents_read_reset_button(id: impl Into<ElementId>) -> Button {
    let label = text!(common::reset_read_status);
    crate::normal_button(id).icon(Icon::new(IconName::Undo2).size(rems(TEXT_XS))).h_full().w(rems(CONTENTS_ROW_MIN_HEIGHT_REM)).p_0().aria_label(label).tooltip(label)
}

/// What one row of a contents list is.
///
/// Every field beyond the title answers a question the surface's data either
/// has or has not: an audiobook chapter knows how long it is, and a navigation
/// document's entry knows its children.
#[derive(Clone, Copy, Debug, Default)]
pub struct ContentsRow {
    /// Nesting, from zero. Indent is capped so that a deep entry stays legible
    /// rather than disappearing off the right of a narrow sidebar.
    pub depth: usize,
    pub has_children: bool,
    pub expanded: bool,
    pub selected: bool,
    /// A completed leaf, or a parent whose children are all complete.
    pub read: bool,
    /// Audiobook offsets and lengths, displayed in two columns on the right.
    pub timing: Option<ContentsTiming>,
}

/// Chapter times use the book-wide clock and the original playback duration.
#[derive(Clone, Copy, Debug)]
pub struct ContentsTiming {
    pub start: Duration,
    /// Missing when the final chapter's end is not known yet.
    pub duration: Option<Duration>,
}

fn format_chapter_time(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let seconds = seconds % 60;
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

fn contents_amount_cell(value: impl Into<SharedString>) -> Div {
    div().w(rems(CONTENTS_AMOUNT_WIDTH_REM)).flex_none().whitespace_nowrap().text_right().text_size(rems(TEXT_XS)).child(value.into())
}

fn contents_row_spacing<T: Styled>(row: T) -> T {
    row.gap(px(CONTENTS_ROW_GAP)).py(px(ROW_PADDING_Y)).px(px(SPACE_SM))
}

/// Align audiobook timing headings with the two values in every chapter row.
/// `leading` sits over the titles and, like the disclosure, takes back the
/// row's padding so it spans the header's height without growing it.
pub fn contents_timing_header(leading: impl IntoElement, theme: BrowserTheme) -> Div {
    contents_row_spacing(div().w_full().min_w_0().flex().items_center())
        .text_color(theme.text_muted)
        .border_b_1()
        .border_color(theme.rule.opacity(0.45))
        .child(div().flex_1().min_w_0().self_stretch().my(px(-ROW_PADDING_Y)).ml(px(-SPACE_SM)).flex().child(leading))
        .child(contents_amount_cell(text!(audiobook::chapter_start_time)))
        .child(contents_amount_cell(text!(audiobook::chapter_duration)))
        .child(div().w(rems(STATUS_COLUMN_WIDTH_REM)).flex_none())
}

/// The title, as the row's own clickable region.
///
/// Whoever owns the row may already use a click for something else — the
/// reader's sidebar is inside a tree that toggles an entry when its row is
/// clicked — so the title takes the mouse down and stops it, and navigation
/// stays separable from expansion. A surface with nothing else on the row can
/// pass a bare string instead. Contents titles wrap to two lines at most.
pub fn contents_title(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Stateful<Div> {
    contents_title_text(id, title).flex_1().min_w_0().cursor_pointer().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// The disclosure, for a surface whose row already opens the entry: drawn, and
/// transparent to the click that opens it.
///
/// The reader's tree toggles on mouse down over the whole row, so the chevron
/// there holds nothing of its own and lets the event through to the row behind
/// it. A chevron that swallowed the event without handling it would be the one
/// spot in the list that did nothing at all.
///
/// Rows without children keep the empty column so that every title in the list
/// starts on the same line — a ragged left edge reads as damage.
/// Callers can attach their own toggle handler when `row.has_children` is true.
///
/// The button is as wide as a one-line row is tall, and always the row's full
/// height: it stretches, and negative margins give back the row's padding on
/// three sides, so a wrapped title's taller row gets a taller button while
/// every title still starts on one line. Hover remains independent of the current marker.
pub fn contents_disclosure(id: impl Into<ElementId>, row: ContentsRow, theme: BrowserTheme) -> Stateful<Div> {
    div().id(id).w(rems(CONTENTS_ROW_MIN_HEIGHT_REM)).self_stretch().my(px(-ROW_PADDING_Y)).ml(px(-SPACE_SM)).flex_none().when(row.has_children, |disclosure| {
        let selected = row.selected && !cfg!(feature = "kobo");
        let hovered = if selected { theme.accent_hover } else { theme.hover };
        disclosure
            .centered()
            .cursor_pointer()
            .text_color(if selected { theme.accent_text } else { theme.text })
            .hover(move |style| style.bg(hovered))
            .child(Icon::new(if row.expanded { IconName::ChevronDown } else { IconName::ChevronRight }).size(rems(CONTENTS_DISCLOSURE_SIZE_REM)))
    })
}

/// Keep the same nesting step and depth limit for contents and their items.
pub fn contents_indent(depth: usize) -> Pixels {
    px(CONTENTS_ROW_INDENT * depth.min(MAXIMUM_DRAWN_DEPTH) as f32)
}

pub fn contents_row(id: impl Into<ElementId>, row: ContentsRow, disclosure: Option<impl IntoElement>, title: impl IntoElement, interactive: bool, theme: BrowserTheme) -> Stateful<Div> {
    let quiet = theme.for_selection(row.selected).text_muted;
    contents_row_spacing(crate::selected_item(crate::item_row(div(), theme), row.selected, theme))
        .id(id)
        .min_h(rems(CONTENTS_ROW_MIN_HEIGHT_REM))
        .pl(px(SPACE_SM) + contents_indent(row.depth))
        .cursor_pointer()
        .when(!interactive, |row| row.cursor_default())
        .text_color(if row.read { quiet } else { theme.for_selection(row.selected).text })
        .children(disclosure)
        .child(div().flex_1().min_w_0().whitespace_normal().line_height_auto().line_clamp(2).text_ellipsis().child(title))
        .when_some(row.timing, |item, timing| {
            item.child(contents_amount_cell(format_chapter_time(timing.start)).text_color(quiet))
                .child(contents_amount_cell(timing.duration.map(format_chapter_time).unwrap_or_else(|| "—".into())).debug_selector(|| "contents-row-amount".into()).text_color(quiet))
                // Keep audiobook titles aligned before and after completion.
                .child(
                    div()
                        .w(rems(STATUS_COLUMN_WIDTH_REM))
                        .flex_none()
                        .self_stretch()
                        .my(px(-ROW_PADDING_Y))
                        .when(row.read, |status| status.child(div().absolute().inset_0().centered().child(Icon::new(IconName::Check).size(rems(TEXT_XS)).text_color(quiet)))),
                )
        })
}

/// Below this the indent stops growing. A fourth level is still drawn and still
/// navigable; it simply stops marching rightwards in a column that may be a
/// sidebar's width.
const MAXIMUM_DRAWN_DEPTH: usize = 3;
const STATUS_COLUMN_WIDTH_REM: f32 = 2.0;

/// Above and below a row's title, the same whether it holds one line or two.
/// Owned here rather than by each surface because the disclosure's margins
/// cancel exactly this, to run the row's full height.
const ROW_PADDING_Y: f32 = SPACE_SM;

pub fn contents_title_text(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Stateful<Div> {
    div().id(id).whitespace_normal().line_height_auto().line_clamp(2).text_ellipsis().child(title.into())
}
