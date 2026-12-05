//! Owns authentication inputs and sign-in, registration, verification, and reset flows.

use ui_text::text;

use gpui::{AppContext, Context, Entity, Window};
use gpui_component::input::{InputState, OtpState};
use std::time::Duration;

use super::{AccountActivity, AccountFlow, AuthenticationRequest};

use super::AccountSettings;

pub(super) struct AuthenticationInputs {
    pub(super) login_email: Entity<InputState>,
    pub(super) password: Entity<InputState>,
    pub(super) email: Entity<InputState>,
    pub(super) registration_password: Entity<InputState>,
    pub(super) verification_pin: Entity<OtpState>,
    pub(super) reset_token: Entity<InputState>,
    pub(super) new_password: Entity<InputState>,
    pub(super) resend_seconds_remaining: u32,
    resend_task: Option<gpui::Task<()>>,
}

impl AuthenticationInputs {
    pub(super) fn new(window: &mut Window, cx: &mut Context<AccountSettings>) -> Self {
        let verification_pin = cx.new(|cx| OtpState::new(6, window, cx));
        let mut input = |placeholder: &'static str, masked: bool, cx: &mut Context<AccountSettings>| cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).masked(masked));
        Self {
            login_email: input(text!(account::email), false, cx),
            password: input(text!(common::password), true, cx),
            email: input(text!(account::email), false, cx),
            registration_password: input(text!(common::password), true, cx),
            verification_pin,
            reset_token: input(text!(account::reset_code_from_your_email), false, cx),
            new_password: input(text!(account::new_password), true, cx),
            resend_seconds_remaining: 0,
            resend_task: None,
        }
    }
}

impl AccountSettings {
    /// Leaving a flow re-masks every password, so a field revealed on one
    /// screen is never left in clear text behind another.
    pub(super) fn set_flow(&mut self, flow: AccountFlow, cx: &mut Context<Self>) {
        if self.access_open && self.flow == flow && self.feedback.is_none() {
            return;
        }
        for state in [&self.authentication.password, &self.authentication.registration_password, &self.authentication.new_password] {
            state.update(cx, |state, cx| state.set_masked(true, cx));
        }
        self.access_open = true;
        self.flow = flow;
        self.feedback = None;
        cx.notify();
    }

    pub(super) fn start_authentication(&mut self, action: ui_components::AccountAction, cx: &mut Context<Self>) {
        use ui_components::AccountAction;
        if action == AccountAction::Resend && self.authentication.resend_seconds_remaining > 0 {
            return;
        }
        let inputs = &self.authentication;
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let email = |input: &Entity<InputState>| value(input).trim().to_owned();
        let request = match action {
            AccountAction::Login => AuthenticationRequest::Login { email: email(&inputs.login_email), password: value(&inputs.password) },
            AccountAction::Register => AuthenticationRequest::Register { email: email(&inputs.email), password: value(&inputs.registration_password) },
            AccountAction::Verify => AuthenticationRequest::Verify { email: email(&inputs.email), pin: inputs.verification_pin.read(cx).value().trim().to_owned(), password: value(&inputs.registration_password) },
            AccountAction::Resend => AuthenticationRequest::Resend { email: email(&inputs.email) },
            AccountAction::RequestReset => AuthenticationRequest::RequestReset { email: email(&inputs.email) },
            AccountAction::Reset => AuthenticationRequest::Reset { token: email(&inputs.reset_token), password: value(&inputs.new_password) },
            AccountAction::DeleteAccount => return,
        };
        if let Some(error) = request.validation_error() {
            self.feedback = Some(super::Feedback::Error(error.into()));
            cx.notify();
            return;
        }
        let (progress, success, next) = match action {
            AccountAction::Login => (text!(account::signing_in), None, None),
            AccountAction::Register => (text!(account::creating_account), Some(text!(account::check_your_email_for_a_six_digit_verification_pin)), Some(AccountFlow::VerifyEmail)),
            AccountAction::Verify => (text!(account::verifying_email), Some(text!(account::email_verified)), None),
            AccountAction::Resend => (text!(account::resending_pin), Some(text!(account::a_new_pin_has_been_requested_check_your_email_and_use_the)), Some(AccountFlow::VerifyEmail)),
            AccountAction::RequestReset => (text!(account::requesting_reset), Some(text!(account::check_your_email_for_a_password_reset_code_if_the_address_has)), Some(AccountFlow::ResetPassword)),
            AccountAction::Reset => (text!(account::updating_password), Some(text!(account::password_updated_sign_in_with_your_new_password)), Some(AccountFlow::SignIn)),
            AccountAction::DeleteAccount => return,
        };
        let account = self.state.read(cx).clone();
        self.run_account_request(AccountActivity::AccountRequest(Some(action)), progress, success, async move { request.execute(&account).await }, cx, move |page, cx| {
            if let Some(next) = next {
                if next == AccountFlow::VerifyEmail {
                    page.start_resend_cooldown(cx);
                }
                page.set_flow(next, cx);
            }
        });
    }

    fn start_resend_cooldown(&mut self, cx: &mut Context<Self>) {
        self.authentication.resend_seconds_remaining = account_contract::EMAIL_RESEND_COOLDOWN_SECONDS;
        let executor = cx.background_executor().clone();
        self.authentication.resend_task = Some(cx.spawn(async move |page, cx| {
            loop {
                executor.timer(Duration::from_secs(1)).await;
                let remaining = page.update(cx, |page, cx| {
                    page.authentication.resend_seconds_remaining = page.authentication.resend_seconds_remaining.saturating_sub(1);
                    cx.notify();
                    page.authentication.resend_seconds_remaining
                });
                if !matches!(remaining, Ok(remaining) if remaining > 0) {
                    break;
                }
            }
        }));
    }
}
