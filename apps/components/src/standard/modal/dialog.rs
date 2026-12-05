use crate::{BrowserTheme, Button, SPACE_MD, SPACE_SM, TEXT_MD, column};
use gpui::prelude::*;
use gpui::{AnyElement, Div, ElementId, FontWeight, SharedString, Stateful, Window, div, px, rems};
use gpui_component::dialog::AlertDialog;

/// Shared panel for dialogs, popovers, and sheets. The title and buttons are optional.
pub fn dialog_panel(title: Option<AnyElement>, body: impl IntoElement, buttons: Option<AnyElement>, window: &Window, theme: BrowserTheme) -> Div {
    div().w_full().min_w_0()
        .min_h_0()
        .max_h((window.viewport_size().height - px(2.0 * SPACE_MD)).max(px(0.0)))
        .flex()
        .flex_col()
        .text_color(theme.text)
        .bg(theme.page_bg)
        .when_some(title, |panel, title| panel.child(div().flex_none().p(px(SPACE_MD)).border_b_1().border_color(theme.rule).child(title)))
        .child(body)
        .when_some(buttons, |panel, buttons| panel.child(div().flex_none().p(px(SPACE_MD)).border_t_1().border_color(theme.rule).child(buttons)))
}

/// The widest a confirmation dialog grows.
const CONFIRMATION_DIALOG_MAX_WIDTH_CH: f32 = 80.0;

/// A confirmation, sized the same wherever one is asked: up to
/// 80ch, and never closer to the window's edges
/// than a modal's gutter.
///
/// It is gpui-component's in-window dialog rather than the platform's: that
/// one is drawn by the system in the system's colours, while this one is
/// dressed from the palette like every other widget, scrim included.
pub fn confirmation_dialog(dialog: AlertDialog, window: &Window) -> AlertDialog {
    let max_width = crate::width_in_ch(CONFIRMATION_DIALOG_MAX_WIDTH_CH, window);
    dialog.width((window.viewport_size().width - px(2.0 * SPACE_MD)).max(px(0.0)).min(max_width))
}

/// A wrapping confirmation question above its two answers.
///
/// Passed to the dialog as its footer, with nothing above it. The dialog's own
/// minimum height and the gap it keeps between a header and a footer would
/// otherwise leave an empty band over the content, so both are cleared.
pub fn confirmation_dialog_row(dialog: AlertDialog, question: impl Into<SharedString>, cancel: Button, confirm: Button, theme: BrowserTheme) -> AlertDialog {
    dialog.min_h_0().gap_0().footer(
        column(SPACE_SM)
            .w_full()
            .child(div().w_full().min_w_0().whitespace_normal().text_size(rems(TEXT_MD)).font_weight(FontWeight::BOLD).text_color(theme.text).child(question.into()))
            .child(div().w_full().flex().justify_end().gap(px(SPACE_SM)).child(cancel).child(confirm)),
    )
}

pub fn dialog_body(id: impl Into<ElementId>) -> crate::Scrollable<Stateful<Div>> {
    use crate::ScrollableElement;
    div().id(id).min_h_0().overflow_y_scrollbar().p(px(SPACE_MD))
}

