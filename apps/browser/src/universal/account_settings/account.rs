//! Command submission and feedback for the account settings controls.
use super::authentication_request::authentication_error;
use super::{AccountActivity, AccountSettings, Feedback};
use gpui::Context;
use library_management::ManagementError;
use ui_components::{AccountAction, user_facing_error};
use ui_text::text;

impl AccountSettings {
    pub(super) fn run_account_request(
        &mut self, activity: AccountActivity, progress: &'static str, success: Option<&'static str>, operation: impl Future<Output = Result<(), ManagementError>> + 'static, cx: &mut Context<Self>,
        on_success: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        if self.is_busy(cx) {
            return;
        }
        self.activity = activity;
        self.feedback = Some(Feedback::Message(progress.into()));
        cx.notify();
        cx.spawn(async move |page, cx| {
            let result = operation.await;
            cx.wait_for_update_slot().await;
            let _ = page.update_in(cx, |page, window, cx| {
                page.feedback = match result {
                    Ok(()) => {
                        on_success(page, cx);
                        success.map(|message| Feedback::Message(message.into()))
                    }
                    Err(error) => {
                        let message = match page.activity {
                            AccountActivity::DeletingAccount => authentication_error(&error, AccountAction::DeleteAccount),
                            AccountActivity::AccountRequest(Some(action)) => authentication_error(&error, action),
                            _ => user_facing_error(&error, text!(account::could_not_finish_the_account_action_please_try_again)),
                        };
                        crate::ui::notify_error("account-action", message, window, cx);
                        None
                    }
                };
                page.activity = AccountActivity::Idle;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn start_logout(&mut self, cx: &mut Context<Self>) {
        let account = self.state.read(cx).clone();
        let operation = async move { account.logout().await };
        self.run_account_request(AccountActivity::AccountRequest(None), text!(account::signing_out), Some(text!(account::signed_out)), operation, cx, |_, _| {});
    }
}
