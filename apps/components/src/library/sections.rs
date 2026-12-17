use super::book_card::BookCardInteraction;
use crate::{BOOK_CARD_PADDING, BrowserTheme, Button, ContentLayout, NavigationIcon, SECTION_CARD_SIDE_PADDING_REM, SPACE_MD, SPACE_SM, TEXT_MD, row};
use gpui::prelude::*;
use gpui::{BoxShadow, DefiniteLength, Div, ElementId, Hsla, SharedString, Stateful, black, div, linear_color_stop, linear_gradient, px, relative, rems, rgb, white};
use gpui_component::{Disableable, Icon, IconName, box_shadow};
use unicode_normalization::UnicodeNormalization;

/// Fixed book-cloth colours shared by generated covers and section headings.
/// They stay the same when the reader switches themes.
const LIBRARY_GRADIENTS: [(u32, u32); 12] = [
    (0x794e5c, 0x5b3b45), // burgundy
    (0x8b453f, 0x68342f), // brick
    (0x955341, 0x703e31), // terracotta
    (0x806335, 0x604a28), // amber
    (0x666b37, 0x4d5029), // olive
    (0x5c7045, 0x455434), // sage
    (0x48715a, 0x365544), // forest
    (0x3d7374, 0x2e5657), // teal
    (0x4b698e, 0x384f6b), // blue
    (0x566777, 0x414d59), // slate
    (0x62618a, 0x4a4968), // indigo
    (0x795278, 0x5b3e5a), // plum
];

/// A repeatable palette choice for a folder name or canonical subject path.
/// Keep the palette order and this hash fixed once colours are in use: changing
/// either would recolour existing folders and subjects.
pub fn section_card_band_index(kind: NavigationIcon, key: &str) -> usize {
    let mut hash = 0xcbf29ce484222325_u64;
    let namespace = match kind {
        NavigationIcon::Folder => b'F',
        NavigationIcon::User => b'A',
        NavigationIcon::House => b'H',
        _ => b'S',
    };
    hash = (hash ^ u64::from(namespace)).wrapping_mul(0x100000001b3);
    let normalized = key.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase().nfc().collect::<String>();
    for byte in normalized.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    // Avalanche the FNV result so neighbouring names do not favour nearby
    // palette slots, including when the slot count has small factors.
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xff51afd7ed558ccd);
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xc4ceb9fe1a85ec53);
    hash ^= hash >> 33;
    // Reduce before converting to usize so 32- and 64-bit devices agree.
    (hash % LIBRARY_GRADIENTS.len() as u64) as usize
}

#[cfg(not(feature = "kobo"))]
fn section_card_band_colors(index: usize) -> (Hsla, Hsla) {
    let (from, to) = LIBRARY_GRADIENTS[index % LIBRARY_GRADIENTS.len()];
    (rgb(from).into(), rgb(to).into())
}

/// A gentle shadow for a container card, cast into the gaps between tiles.
fn section_card_shadow(theme: BrowserTheme) -> Vec<BoxShadow> {
    let mut color = black();
    color.a = theme.shadow.a * if theme.page_bg.l < 0.5 { 1.0 } else { 0.32 };
    vec![box_shadow(px(0.0), px(2.0), px(8.0), px(0.0), color)]
}

/// A section card's tile, sharing the page background.
/// `washed` — selected, or under the keyboard cursor — fills it with the
/// keyboard's `accent_wash`, the same mark a folder chip takes; see the ladder
/// in `tokens.rs`.
///
/// The frame clips its contents but paints its own shadow outside them, so
/// the paginator places it in its cell without a clipping wrapper.
pub fn section_card_frame(washed: bool, theme: BrowserTheme) -> Div {
    div().absolute().inset_0().min_w_0().flex().flex_col().overflow_hidden().shadow(section_card_shadow(theme)).bg(if washed { theme.accent_wash } else { theme.page_bg }).when(cfg!(feature = "kobo"), |frame| frame.border_1().border_color(black()))
}

/// Full-width colour behind a section card's heading. On Kobo it is not
/// filled: the outer frame encloses it, and a black rule closes it below.
pub fn section_card_band(index: usize, heading: Stateful<Div>, title: Stateful<Div>, container: bool, author: bool, interaction: BookCardInteraction, count: Option<usize>, pager: Option<[Button; 2]>, theme: BrowserTheme) -> Div {
    let BookCardInteraction { focused, selected, marquee } = interaction;
    // Navigable headings carry a count; Home headings have neither.
    let clickable = count.is_some() && !marquee;
    let title = title
        .when_some(theme.display_font_family(), |title, family| title.font_family(family))
        .text_size(rems(if container { TEXT_MD } else { crate::TEXT_LG }))
        .when(focused && !cfg!(feature = "kobo"), |title| title.text_color(white()))
        .when(clickable, |title| title.cursor_pointer().hover(|style| style.underline()));
    let heading = heading
        .row(SPACE_SM)
        .when(container, |heading| heading.gap(rems(0.5)))
        .flex_none()
        .h(rems(if container { crate::SECTION_CARD_HEADING_HEIGHT_REM } else { crate::BOOK_SHELF_HEADING_HEIGHT_REM }))
        .when(container, |heading| heading.line_height(relative(1.25)))
        .min_w_0()
        .text_color(if cfg!(feature = "kobo") { theme.text } else { rgb(0xf2efe8).into() })
        .child(div().flex_1().min_w_0().flex().child(title))
        .when(selected, |heading| heading.child(Icon::new(IconName::Check).size(rems(TEXT_MD))))
        .children(count.map(|count| div().flex_none().child(count.to_string())))
        .children(pager.map(|buttons| row(4.0).flex_none().when(container, |arrows| arrows.gap(rems(0.25))).text_size(rems(0.875)).text_color(rgb(0xf2efe8)).children(buttons)));

    let inset: DefiniteLength = if container { rems(SECTION_CARD_SIDE_PADDING_REM).into() } else { px(if author { BOOK_CARD_PADDING } else { SPACE_MD }).into() };
    let band = div().flex_none().min_w_0().py(rems(crate::SECTION_CARD_HEADING_PADDING_REM)).px(inset);
    #[cfg(feature = "kobo")]
    {
        let _ = index;
        band.bg(white()).border_b_1().border_color(black()).child(heading)
    }
    #[cfg(not(feature = "kobo"))]
    {
        let (from, to) = section_card_band_colors(index);
        band.bg(linear_gradient(120.0, linear_color_stop(from, 0.0), linear_color_stop(to, 1.0))).child(heading)
    }
}

/// The body shared by container cards and book shelves, inside its content border.
/// Callers attach identity and interaction handlers to the inner body.
pub fn section_card_body(body: impl Styled + IntoElement, container: bool, author: bool, theme: BrowserTheme) -> Div {
    // Cells provide the full vertical inset. Offset the content border so it
    // does not add another pixel above or below their padding. Kobo's body
    // stays inside the frame so it cannot paint over the black outline.
    let border = if cfg!(feature = "kobo") { 0.0 } else { 1.0 };
    let margin = match (container, author) {
        (true, _) => 0.0,
        (_, true) => -border,
        _ => SPACE_MD - 1.0 - BOOK_CARD_PADDING,
    };
    let body = body.flex_1().min_h_0().min_w_0().my(px(-border)).mx(px(margin)).flex().when(container, |body| body.py(rems(crate::SECTION_CARD_CONTENT_PADDING_REM)).px(rems(SECTION_CARD_SIDE_PADDING_REM)));
    div().flex_1().min_h_0().min_w_0().flex().flex_col().border_1().border_color(theme.rule).when(cfg!(feature = "kobo"), |content| content.border_0()).child(body)
}

/// Plain paging control for containers, book shelves, search results, and notes.
pub fn section_card_cover_arrow(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: IconName, enabled: bool, theme: BrowserTheme) -> Button {
    // Pointer paging only: the keyboard moves through a shelf with the arrows.
    crate::icon_button(id, label, icon).tab_stop(false).min_h_0().text_color(if cfg!(feature = "kobo") { theme.text } else { rgb(0xf2efe8).into() }).disabled(!enabled)
}
