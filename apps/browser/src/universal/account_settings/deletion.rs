use gpui::AppContext;
use ui_components::ContentLayout;
use ui_text::text;

use super::{AccountActivity, AccountSettings};
use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, Entity, Focusable, Window};
use gpui_component::input::{Input, InputState};
use ui_components as components;

pub(super) struct DeleteAccountForm {
    pub(super) email: String,
    password: Entity<InputState>,
    confirmation: Entity<InputState>,
}

impl AccountSettings {
    pub(super) fn open_account_deletion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy(cx) || self.deletion.is_some() {
            return;
        }
        let Some(email) = self.state.read(cx).overview().snapshot.account.email().map(str::to_owned) else { return };
        let password = cx.new(|cx| InputState::new(window, cx).placeholder(text!(account::current_password)).masked(true));
        let confirmation = cx.new(|cx| InputState::new(window, cx).placeholder(text!(account::type_delete_to_confirm)));
        password.read(cx).focus_handle(cx).focus(window, cx);
        self.deletion = Some(DeleteAccountForm { email, password, confirmation });
        self.feedback = None;
        cx.notify();
    }

    pub(super) fn account_deletion_form(&self, form: &DeleteAccountForm, feedback: Option<AnyElement>, theme: components::BrowserTheme, cx: &Context<Self>) -> Div {
        gpui::div()
            .w_full()
            .min_w_0()
            .column(0.0)
            .column(components::SPACE_SM)
            .child(components::section_header(text!(account::delete_your_account), format!(text!(account::permanently_delete_this_cannot_be_undone), form.email), theme))
            .child(components::supporting_text(text!(account::your_account_synced_library_records_reading_progress_and_bookmarks_will_be_deleted), theme))
            .children(feedback)
            .child(Input::new(&form.password))
            .child(Input::new(&form.confirmation))
            .child(
                components::action_row()
                    .child(components::normal_button("confirm-delete-account").label(text!(account::permanently_delete_account)).on_click(cx.listener(|page, _, window, cx| page.start_account_deletion(window, cx))))
                    .child(components::dialog_cancel_button("cancel-delete-account", text!(common::cancel)).on_click(cx.listener(|page, _, _, cx| {
                        page.deletion = None;
                        page.feedback = None;
                        cx.notify();
                    }))),
            )
    }

    fn start_account_deletion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy(cx) {
            return;
        }
        let Some(form) = self.deletion.as_ref() else { return };
        if form.confirmation.read(cx).value().as_str() != "DELETE" || form.password.read(cx).value().is_empty() {
            self.feedback = Some(super::Feedback::Error(text!(account::enter_your_current_password_and_type_delete_exactly_to_confirm).into()));
            cx.notify();
            return;
        }
        let email = form.email.clone();
        if self.state.read(cx).overview().snapshot.account.email() != Some(email.as_str()) {
            self.deletion = None;
            let owner = cx.entity_id();
            let _ = cx.with_window(owner, |window, cx| crate::ui::notify_error("account-action", text!(account::your_account_changed_reopen_account_deletion_and_try_again), window, cx));
            cx.notify();
            return;
        }
        let password = form.password.read(cx).value().to_string();
        form.password.update(cx, |input, cx| input.set_value("", window, cx));
        self.deletion = None;
        let account = self.state.read(cx).clone();
        let operation = async move { account.delete_account(email, password).await };
        self.run_account_request(AccountActivity::DeletingAccount, text!(account::deleting_your_account), Some(text!(account::your_account_has_been_deleted_books_saved_on_this_device_have_been)), operation, cx, |_, _| {});
    }
}
