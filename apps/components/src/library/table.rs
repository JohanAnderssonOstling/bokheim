use crate::{BOOK_CARD_TITLE_HEIGHT_REM, BrowserTheme, Button, CONTENT_INSET, ContentLayout, NavigationIcon, SPACE_MD, SPACE_SM, TEXT_SM, TEXT_XS, content_button, navigation_icon, supporting_text, topbar_action_height_rem};
use gpui::prelude::*;
use gpui::{AnyElement, Div, ElementId, SharedString, Stateful, Window, div, px, relative, rems};
use gpui_component::checkbox::Checkbox;
use gpui_component::table::Column;
use gpui_component::{Icon, Sizable};

/// Local-copy controls share alignment and contain clicks within the table cell.
pub fn download_cell(id: impl Into<ElementId>, checkbox: Checkbox, status: Option<AnyElement>) -> AnyElement {
    div().id(id).flex().items_center().min_w_0().child(checkbox).children(status).on_click(|_, _, cx| cx.stop_propagation()).into_any_element()
}

pub fn browse_table_viewport() -> Div {
    div().size_full().relative().min_h_0().px(px(CONTENT_INSET))
}
pub fn browse_table<D: gpui_component::table::TableDelegate>(table: &gpui::Entity<gpui_component::table::TableState<D>>, author_inline: bool, size_inline: bool, window: &Window) -> gpui_component::table::DataTable<D> {
    let height = window.rem_size() * (BOOK_CARD_TITLE_HEIGHT_REM + TEXT_XS * 1.25 * (u8::from(author_inline) + u8::from(size_inline)) as f32) + px(16.0);
    gpui_component::table::DataTable::new(table).bordered(false).stripe(false).scrollbar_visible(true, false).small().row_height(height).header_height(window.rem_size() * topbar_action_height_rem())
}
pub fn browse_table_heading(label: impl Into<SharedString>) -> Div {
    div().text_size(rems(TEXT_XS)).child(label.into())
}
pub fn browse_table_row(row: Stateful<Div>, selected: bool, theme: BrowserTheme) -> Stateful<Div> {
    crate::selected_item(row.cursor_pointer(), selected, theme)
}
pub fn browse_table_title(title: impl IntoElement, author: Option<String>, size: Option<String>, theme: BrowserTheme) -> Div {
    div()
        .w_full()
        .min_w_0()
        .whitespace_normal()
        .child(title)
        .children(author.map(|author| supporting_text(author, theme).line_height(relative(1.25)).line_clamp(1).text_ellipsis()))
        .children(size.map(|size| supporting_text(size, theme).line_height(relative(1.25))))
}
pub fn browse_table_folder(icon: NavigationIcon, title: impl IntoElement, window: &Window) -> Div {
    div().w_full().min_w_0().row(SPACE_SM).whitespace_normal().child(Icon::new(navigation_icon(icon)).size(window.rem_size())).child(title)
}
pub fn browse_table_title_button(id: impl Into<ElementId>) -> Button {
    content_button(id).p_0().w_full().min_w_0().h_auto()
}
pub fn browse_table_cell(value: impl Into<SharedString>, nowrap: bool, theme: BrowserTheme) -> Div {
    div().w_full().min_w_0().text_size(rems(TEXT_SM)).text_color(theme.text_muted).whitespace_normal().when(nowrap, |cell| cell.whitespace_nowrap()).line_clamp(2).text_ellipsis().child(value.into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BrowseTableColumn {
    Select,
    Title,
    Author,
    Format,
    Size,
    Progress,
    Downloaded,
}
impl BrowseTableColumn {
    pub fn width(self, rem: f32) -> f32 {
        match self {
            Self::Select => rem * topbar_action_height_rem() + SPACE_MD,
            Self::Title => 0.0,
            Self::Author => rem * 10.0,
            Self::Format | Self::Progress => rem * 4.5,
            Self::Size => rem * 6.0,
            Self::Downloaded => rem * 6.5,
        }
    }
    pub fn column(self, label: impl Into<SharedString>, title_width: f32, rem: f32) -> Column {
        let width = if self == Self::Title { title_width } else { self.width(rem) };
        Column::new(format!("book-{}", self as usize), label).width(px(width)).when(self == Self::Size, |column| column.text_right())
    }
}
