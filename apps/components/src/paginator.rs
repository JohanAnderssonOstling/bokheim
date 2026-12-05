//! Browser presentation policies for the reusable paginator.
use crate::{
    BOOK_CARD_PADDING, BOOK_COVER_ASPECT_RATIO, BOOK_GRID_BOOK_GAP, COMPACT_HIERARCHY_ITEM_ROW_GAP, CONTENT_INSET, SECTION_CARD_COVER_WIDTH, SECTION_CARD_HEADING_PADDING_REM, SECTION_CARD_SUBJECT_ROW_HEIGHT_REM, SECTION_CARD_VISIBLE_ROWS,
    SHELF_ROW_WIDTH_REM, SPACE_MD,
};
use app_preferences::CoverText;
use gpui::rems;
use gpui::{Pixels, Rems, SharedString, px};
use ui_paginator::{Paginator, PaginatorGroupPolicy, PaginatorSizing, PaginatorStyle, PaginatorWidthPolicy};

pub fn new_paginator(id: impl Into<SharedString>) -> Paginator {
    Paginator::new(id)
        .with_style(|cx| {
            let theme = crate::browser_theme(cx);
            PaginatorStyle { item_background: theme.page_bg, item_shadow: crate::section_card_shadow(theme), marquee_fill: theme.accent_wash.opacity(0.35), marquee_border: theme.accent }
        })
        .secondary_click_on_release(crate::uses_mobile_navigation)
        .profile("browse_profile")
}

/// The text block's contribution to a card's reserved height, under either
/// value of the "cover text" setting.
fn text_block_height(cover_text: CoverText) -> (f32, f32) {
    match cover_text {
        CoverText::Always => (crate::BOOK_CARD_TITLE_HEIGHT_REM, crate::BOOK_CARD_COVER_CONTENT_GAP),
        CoverText::CoverOnly => (crate::BOOK_CARD_NO_TEXT_HEIGHT_REM, crate::BOOK_CARD_NO_TEXT_FIXED_HEIGHT),
    }
}

/// The shared book grid for browse pages and the graph panel. Cards grow to
/// the shared maximum width before expanding gaps.
pub fn book_card_policy(cover_text: CoverText) -> PaginatorGroupPolicy {
    let width = PaginatorWidthPolicy::pixels(px(crate::BOOK_CARD_WIDTH));
    let (extra_height, fixed_height) = text_block_height(cover_text);
    let sizing = PaginatorSizing::aspect_ratio(BOOK_COVER_ASPECT_RATIO).with_rems(Rems(extra_height)).with_pixels(px(fixed_height)).with_padding(px(BOOK_CARD_PADDING));
    let gap = px(BOOK_GRID_BOOK_GAP);
    PaginatorGroupPolicy::new(width, sizing, gap).with_gap(gap).with_maximum_width(PaginatorWidthPolicy::pixels(px(crate::BOOK_CARD_MAXIMUM_WIDTH))).with_minimum_columns(crate::BOOK_GRID_MINIMUM_COLUMNS).flush_edges()
}

fn section_body_height(cover_text: CoverText, rem_size: Pixels) -> Pixels {
    let (text_height, text_gap) = text_block_height(cover_text);
    PaginatorSizing::pixels(px(SECTION_CARD_COVER_WIDTH / BOOK_COVER_ASPECT_RATIO + text_gap)).with_rems(Rems(text_height)).with_padding(px(BOOK_CARD_PADDING)).height(px(SECTION_CARD_COVER_WIDTH + BOOK_CARD_PADDING * 2.0), rem_size)
}

fn section_body_with_text(_width: Pixels, rem_size: Pixels) -> Pixels {
    section_body_height(CoverText::Always, rem_size)
}

fn section_body_cover_only(_width: Pixels, rem_size: Pixels) -> Pixels {
    section_body_height(CoverText::CoverOnly, rem_size)
}

/// Containers reserve only their visible entries; empty ones have just a heading.
pub fn browse_container_card_sizing(child_count: usize) -> PaginatorSizing {
    let rows = child_count.min(SECTION_CARD_VISIBLE_ROWS);
    let heading = crate::SECTION_CARD_HEADING_HEIGHT_REM + SECTION_CARD_HEADING_PADDING_REM * 2.0;
    let body = if rows == 0 { 0.0 } else { SECTION_CARD_SUBJECT_ROW_HEIGHT_REM * rows as f32 + crate::SECTION_CARD_CONTENT_PADDING_REM * 2.0 };
    // Kobo adds the frame's two borders and the heading's bottom rule.
    PaginatorSizing::rems(Rems(heading + body)).with_pixels(px(if cfg!(feature = "kobo") { 3.0 } else { 0.0 }))
}

/// Unloaded container previews reserve the maximum visible entry count.
pub fn browse_section_card_policy() -> PaginatorGroupPolicy {
    let width = PaginatorWidthPolicy::new(Rems(crate::SECTION_CARD_WIDTH_REM));
    PaginatorGroupPolicy::new(width, browse_container_card_sizing(SECTION_CARD_VISIBLE_ROWS), px(SPACE_MD)).with_gap(px(SPACE_MD)).with_edge_inset(px(CONTENT_INSET)).flush_edges().with_item_shadow()
}

/// Author book strips retain the cover-based height and optional title space.
pub fn browse_author_card_policy(cover_text: CoverText) -> PaginatorGroupPolicy {
    let width = PaginatorWidthPolicy::pixels(px(crate::BOOK_SHELF_CARD_WIDTH));
    // The body cells provide the full vertical padding below the heading.
    let heading_height = crate::BOOK_SHELF_HEADING_HEIGHT_REM + SECTION_CARD_HEADING_PADDING_REM * 2.0;
    let sizing = PaginatorSizing::rems(Rems(heading_height)).with_nested(match cover_text {
        CoverText::Always => section_body_with_text,
        CoverText::CoverOnly => section_body_cover_only,
    });
    // Keep the gap between tiles, while the first tile starts at the same
    // content inset as the breadcrumb and the first book cover.
    PaginatorGroupPolicy::new(width, sizing, px(SPACE_MD)).with_gap(px(SPACE_MD)).with_edge_inset(px(CONTENT_INSET)).flush_edges().with_item_shadow()
}

/// Home's shelves: the same cards, each with the row to itself. Any width wider
/// than the window does that — see `SHELF_ROW_WIDTH_REM`.
pub fn browse_shelf_card_policy(cover_text: CoverText) -> PaginatorGroupPolicy {
    PaginatorGroupPolicy { width: PaginatorWidthPolicy::new(Rems(SHELF_ROW_WIDTH_REM)), ..browse_author_card_policy(cover_text) }
}

/// Containers use one full-width column of text rows.
pub fn browse_container_item_policy() -> PaginatorGroupPolicy {
    PaginatorGroupPolicy::new(PaginatorWidthPolicy::new(Rems(SHELF_ROW_WIDTH_REM)), PaginatorSizing::rems(Rems(SECTION_CARD_SUBJECT_ROW_HEIGHT_REM)), Pixels::ZERO)
        .with_minimum_columns(crate::SECTION_CARD_SUBJECT_COLUMNS)
        .with_gap(Pixels::ZERO)
        .flush_edges()
}

pub const NOTEBOOK_ROW_HEIGHT_REM: f32 = 18.0;
pub fn notebook_result_policy() -> PaginatorGroupPolicy {
    let width = PaginatorWidthPolicy::new(rems(18.0));
    PaginatorGroupPolicy::new(width, PaginatorSizing::rems(rems(NOTEBOOK_ROW_HEIGHT_REM)), px(0.0)).with_maximum_width(width).flush_edges().pack_start()
}
pub fn notebook_book_policy() -> PaginatorGroupPolicy {
    PaginatorGroupPolicy::new(PaginatorWidthPolicy::new(rems(SHELF_ROW_WIDTH_REM)), PaginatorSizing::rems(rems(NOTEBOOK_ROW_HEIGHT_REM)), px(0.0)).flush_edges()
}

pub fn browse_chip_policy() -> PaginatorGroupPolicy {
    PaginatorGroupPolicy::new(PaginatorWidthPolicy::pixels(px(1.0)), PaginatorSizing::rems(rems(crate::COMPACT_HIERARCHY_ITEM_HEIGHT_REM)), px(COMPACT_HIERARCHY_ITEM_ROW_GAP))
        .with_gap(px(COMPACT_HIERARCHY_ITEM_ROW_GAP))
        .intrinsic()
        .flush_edges()
        .with_edge_inset(px(BOOK_CARD_PADDING))
}
