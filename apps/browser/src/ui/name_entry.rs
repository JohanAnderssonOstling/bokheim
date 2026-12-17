//! Input, validation, and save state shared by library and folder name forms.
use gpui::prelude::*;
use gpui::{App, AppContext, Context, ElementId, Entity, SharedString, Subscription, Window};
use gpui_component::Disableable;
use gpui_component::dialog::{CancelDialog, Dialog};
use gpui_component::input::{Input, InputEvent, InputState};
use ui_components::{self as components, Button};
use ui_text::text;

pub(crate) struct NameEntry {
    pub(crate) input: Entity<InputState>,
    pub(crate) error: Option<SharedString>,
    pub(crate) saving: bool,
    _subscription: Subscription,
}

impl NameEntry {
    pub(crate) fn new<T: 'static>(value: impl Into<SharedString>, placeholder: &'static str, window: &mut Window, cx: &mut Context<T>, submit: fn(&mut T, &mut Window, &mut Context<T>)) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        input.update(cx, |input, cx| input.set_value(value, window, cx));
        let subscription = cx.subscribe_in(&input, window, move |form, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                submit(form, window, cx);
            }
            cx.notify();
        });
        Self { input, error: None, saving: false, _subscription: subscription }
    }
    /// Input submission owns Enter; pending saves cannot close via the footer.
    pub(crate) fn dialog(&self, surface: Dialog, title: &'static str, input: Input, window: &Window) -> Dialog {
        surface.w((window.rem_size() * 22.5).min((window.input_viewport().size.width - gpui::px(components::SPACE_MD * 2.0)).max(gpui::px(1.0)))).close_button(false).overlay_closable(false).on_ok(|_, _, _| false).title(title).child(input)
    }
    pub(crate) fn finish_dialog(&self, surface: Dialog, cancel_id: impl Into<ElementId>, submit: Button, theme: components::BrowserTheme) -> Dialog {
        surface
            .children(self.error.clone().map(|error| components::error_text(theme).child(error)))
            .footer(
                components::action_row()
                    .justify_end()
                    .child(components::dialog_cancel_button(cancel_id, text!(common::cancel)).disabled(self.saving).on_click(|_, window, cx| window.dispatch_action(Box::new(CancelDialog), cx)))
                    .child(submit),
            )
    }
    pub(crate) fn ready(&self, cx: &App) -> bool {
        !self.saving && !self.input.read(cx).value().trim().is_empty()
    }
    pub(crate) fn submit(&mut self, empty_message: &'static str, cx: &mut App) -> Option<String> {
        let name = self.input.read(cx).value().trim().to_owned();
        // The backend also validates filesystem-specific name restrictions.
        self.error = if name.is_empty() {
            Some(empty_message)
        } else if name.len() > 255 {
            Some(text!(browse::name_too_long))
        } else if name.chars().any(char::is_control) {
            Some(text!(browse::name_control_characters))
        } else {
            None
        }
        .map(Into::into);
        self.saving = self.error.is_none();
        self.saving.then_some(name)
    }
}
