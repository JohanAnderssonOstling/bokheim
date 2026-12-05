//! Presentation for the browse folder picker.

use gpui::prelude::*;
use gpui::{Div, Stateful, Window, div, px, rems};

use crate::{BrowserTheme, Button, ContentLayout, SPACE_MD, SPACE_SM, SPACE_XS, library_section_content};

pub fn folder_picker_column(depth: usize, choices: impl IntoIterator<Item = Button>, theme: BrowserTheme) -> Stateful<Div> {
    use crate::ScrollableElement;
    let contents = div().w_full().min_w_0().column(0.0).p(px(SPACE_XS)).flex_1().min_h_0().children(choices);
    div().id(format!("folder-picker-column-{depth}")).flex_1().min_w(rems(11.875)).min_h_0().border_r_1().border_color(theme.rule).child(contents.overflow_y_scrollbar_with_id(format!("folder-picker-column-scroll-{depth}")))
}
pub fn folder_picker_panel(rows: usize, columns: impl IntoIterator<Item = Stateful<Div>>, actions: [Button; 2], window: &Window, theme: BrowserTheme) -> Div {
    use gpui_component::scroll::ScrollableElement;
    let content_height = rows as f32 * f32::from(crate::choice_row_height(window)) + SPACE_XS * 2.0;
    let action_height = window.rem_size() * crate::topbar_action_height_rem() + px(2.0 * SPACE_MD + 1.0);
    let height = (f32::from(action_height) + content_height).min(crate::NAVIGATION_MODAL_MAX_HEIGHT_REM * f32::from(window.rem_size()));
    let actions = crate::row(SPACE_SM).min_h(action_height).flex_none().p(px(SPACE_MD)).border_b_1().border_color(theme.rule).child(div().flex_1()).children(actions);
    div().w_full().min_w_0().column(0.0).h(px(height)).child(actions).child(library_section_content().flex_row().overflow_x_scrollbar().children(columns))
}

