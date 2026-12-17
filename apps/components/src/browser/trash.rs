//! The Trash page: one list of deleted books and folders, newest first, that
//! the reader selects from and restores or deletes for good.

use crate::{ContentLayout, SPACE_MD};
use gpui::prelude::*;
use gpui::rems;
use gpui::{Div, ElementId, SharedString, div, px};
use gpui_component::checkbox::Checkbox;
use gpui_component::{Icon, IconName, Sizable, Size};

use crate::BrowserTheme;

/// Width of the book or folder icon that leads a row.
const TRASH_ICON_WIDTH: f32 = 40.0;

/// The square ticked to select a row, centred in a hit area the size of an
/// icon button so it is not a fiddly target.
pub fn selection_checkbox(id: impl Into<ElementId>, label: impl Into<SharedString>, checked: bool) -> Checkbox {
    Checkbox::new(id).checked(checked).aria_label(label).with_size(Size::Large).flex_none().size(rems(crate::topbar_action_height_rem())).items_center().justify_center().cursor_pointer()
}

pub fn trash_row(selected: bool, checkbox: Checkbox, icon: IconName, title: impl Into<SharedString>, description: impl Into<SharedString>, actions: impl IntoElement, theme: BrowserTheme) -> Div {
    let theme = theme.for_selection(selected);
    // Uniform-list measurement remains fixed for both books and folders.
    crate::selected_item(crate::item_row(div(), theme), selected, theme)
        .h(rems(4.0))
        .child(checkbox)
        .child(div().flex_none().size(px(TRASH_ICON_WIDTH)).centered().text_color(theme.text_muted).child(Icon::new(icon).size(px(28.0))))
        .child(crate::item_text(crate::single_line(title), Some(crate::caption_line(description, theme).into_any_element()), theme))
        .child(actions)
}
pub fn trash_list(rows: impl Styled + IntoElement, scrollbar: impl IntoElement) -> Div {
    let rows = rows.size_full().py(px(crate::SPACE_LG)).pr(px(SPACE_MD));
    let viewport = div().relative().size_full().min_h_0().max_w(rems(40.0)).px(px(SPACE_MD)).child(rows).child(scrollbar);
    div().size_full().min_h_0().flex().justify_center().child(viewport)
}
pub fn trash_select_all(control: impl IntoElement) -> Div {
    div().w_full().flex_none().flex().justify_center().child(div().w_full().max_w(rems(40.0)).px(px(SPACE_MD)).child(control))
}
