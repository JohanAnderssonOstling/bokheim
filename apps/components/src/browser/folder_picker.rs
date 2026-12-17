//! Presentation for the browse folder picker.

use gpui::prelude::*;
use gpui::{Div, ScrollHandle, Stateful, Window, div, px, rems};
use gpui_component::scroll::ScrollableElement;

use crate::{BrowserTheme, Button, SPACE_XS, action_row, dialog_panel, library_section_content};

const FOLDER_PICKER_COLUMN_WIDTH_REM: f32 = 11.875;

pub fn folder_picker_column(depth: usize, list: impl IntoElement) -> Stateful<Div> {
    div().id(format!("folder-picker-column-{depth}")).flex_1().min_w(rems(FOLDER_PICKER_COLUMN_WIDTH_REM)).min_h_0().p(px(SPACE_XS)).child(list)
}
pub fn folder_picker_panel(columns: impl IntoIterator<Item = Stateful<Div>>, actions: [Button; 2], scroll: &ScrollHandle, window: &Window, theme: BrowserTheme) -> Div {
    let actions = action_row().justify_end().children(actions);
    let body = library_section_content().id("folder-picker-columns").flex_auto().flex_row().overflow_x_scroll().track_scroll(scroll).children(columns).horizontal_scrollbar(scroll);
    dialog_panel(None, body, Some(actions.into_any_element()), window, theme)
}
