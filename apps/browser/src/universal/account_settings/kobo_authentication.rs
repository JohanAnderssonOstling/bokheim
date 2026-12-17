//! Kobo account forms stay in a window overlay above the virtual keyboard.

use gpui::prelude::*;
use gpui::{Context, Deferred, Div, Entity, FocusHandle, Focusable, MouseButton, Window, deferred};
use gpui_component::popover::{PopoverState, popover_scope};
use ui_components as components;

use super::{AccountFlow, AccountSettings};

pub(super) struct AccountOverlay {
    state: Entity<PopoverState>,
    flow: Option<AccountFlow>,
}

impl AccountOverlay {
    pub(super) fn new(cx: &mut Context<AccountSettings>) -> Self {
        let owner = cx.weak_entity();
        let state = cx.new(|cx| {
            let mut state = PopoverState::new(false, cx);
            state.set_can_cancel(move |_, cx| owner.upgrade().is_none_or(|page| !page.read(cx).is_busy(cx)));
            state
        });
        Self { state, flow: None }
    }
}

impl AccountSettings {
    pub(super) fn update_account_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.access_open {
            if self.access_overlay.flow.is_none() {
                self.access_overlay.state.update(cx, |state, cx| state.show(window, cx));
            }
            if self.access_overlay.flow != Some(self.flow) {
                self.access_overlay.flow = Some(self.flow);
                self.account_input_focus(cx).focus(window, cx);
            }
        } else if self.access_overlay.flow.take().is_some() {
            self.access_overlay.state.update(cx, |state, cx| state.dismiss(window, cx));
        }
    }

    fn account_input_focus(&self, cx: &gpui::App) -> FocusHandle {
        match self.flow {
            AccountFlow::SignIn => self.authentication.login_email.read(cx).focus_handle(cx),
            AccountFlow::Register | AccountFlow::RequestPasswordReset => self.authentication.email.read(cx).focus_handle(cx),
            AccountFlow::VerifyEmail => self.authentication.verification_pin.read(cx).focus_handle(cx),
            AccountFlow::ResetPassword => self.authentication.reset_token.read(cx).focus_handle(cx),
        }
    }

    pub(super) fn account_overlay(&self, form: Div, window: &Window, cx: &mut Context<Self>) -> Deferred {
        let theme = components::browser_theme(cx);
        let panel = components::account_modal_form(form, theme).tab_group();
        let on_dismiss = window.handler_for(&cx.entity(), |page, _, cx| {
            if page.access_open {
                page.close_account_access(cx);
            }
        });
        let panel = popover_scope(panel, &self.access_overlay.state, on_dismiss, window, cx);
        deferred(components::anchor_to_window(
            components::modal_overlay()
                .occlude()
                .child(components::modal_scrim("kobo-account-scrim", theme).on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).on_click(window.listener_for(&self.access_overlay.state, |state, _, window, cx| {
                    state.cancel(window, cx);
                    cx.stop_propagation();
                })))
                .child(panel),
            window,
        ))
        .with_priority(3)
    }
}
