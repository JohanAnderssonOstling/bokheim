//! One stepper shape for browsing and reading preferences.

use crate::{Button, ContentLayout};
use gpui::prelude::*;
use gpui::{Div, ElementId, SharedString, div, px, rems};
use gpui_component::Disableable;

use crate::{BrowserTheme, SPACE_SM, SPACE_XS, SPACE_XXS, TEXT_SM, toolbar_button, settings_control_size_rem};

/// A borderless nudge button inside the stepper's single outer outline.
pub fn settings_stepper_button(id: impl Into<ElementId>, label: impl Into<SharedString>, disabled: bool) -> Button {
    toolbar_button(id).label(label).disabled(disabled).flex_basis(rems(settings_control_size_rem())).h_full().min_h_0().min_w_auto().flex_shrink(1.0).px(px(SPACE_SM))
}

/// A content-sized stepper with a single outline and square nudge buttons.
pub fn settings_stepper(decrement: Button, value: impl IntoElement, increment: Button, theme: BrowserTheme) -> Div {
    crate::settings_control_frame(theme)
        .flex_none()
        .w_auto()
        .self_start()
        .flex()
        .items_center()
        .px(px(SPACE_XXS))
        .child(decrement)
        .child(div().flex_auto().min_w_auto().px(px(SPACE_XS)).h_full().centered().whitespace_nowrap().text_align(gpui::TextAlign::Center).text_size(rems(TEXT_SM)).text_color(theme.text_muted).child(value))
        .child(increment)
}

/// Presets and their custom-value stepper stay together as one control.
pub fn settings_custom_control(choices: impl IntoElement + Styled, stepper: Div) -> Div {
    crate::settings_control_row().gap(px(SPACE_SM)).child(choices.w_auto().flex_1().min_w_0()).child(stepper)
}
