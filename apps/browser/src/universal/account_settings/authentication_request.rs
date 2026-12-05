//! A submission from a platform sign-in form (the web dialog or the Android
//! dialog). Each form sends JSON that is parsed once, at its bridge, into this
//! enum; every action carries exactly the fields it uses.

use account_client::AuthError;
use library_management::ManagementError;
use library_management::account::Client as AccountClient;
use serde::Deserialize;
use ui_components::AccountAction;
use ui_text::text;

pub(super) fn authentication_error(error: &ManagementError, action: AccountAction) -> &'static str {
    let fallback = ui_components::authentication_error(error, action);
    match std::iter::successors(Some(error.as_ref() as &(dyn std::error::Error + 'static)), |error| error.source()).find_map(|cause| cause.downcast_ref::<AuthError>()) {
        Some(AuthError::PasswordTooLong) => text!(common::password_too_long_use_a_shorter_one),
        _ => fallback,
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case", deny_unknown_fields)]
pub enum AuthenticationRequest {
    Login { email: String, password: String },
    Register { email: String, password: String },
    Verify { email: String, pin: String, password: String },
    Resend { email: String },
    RequestReset { email: String },
    Reset { token: String, password: String },
}

impl AuthenticationRequest {
    pub fn action(&self) -> AccountAction {
        match self {
            Self::Login { .. } => AccountAction::Login,
            Self::Register { .. } => AccountAction::Register,
            Self::Verify { .. } => AccountAction::Verify,
            Self::Resend { .. } => AccountAction::Resend,
            Self::RequestReset { .. } => AccountAction::RequestReset,
            Self::Reset { .. } => AccountAction::Reset,
        }
    }

    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    pub(super) fn validation_error(&self) -> Option<String> {
        let minimum = account_contract::PASSWORD_MIN_CHARACTERS;
        let digits = account_contract::EMAIL_VERIFICATION_PIN_DIGITS;
        match self {
            Self::Login { email, password } if email.is_empty() || password.is_empty() => Some(text!(account::enter_your_email_address_and_password).into()),
            Self::Register { email, password } if email.is_empty() || password.chars().count() < minimum => Some(format!(text!(account::enter_your_email_address_and_use_a_password_with_at_least_characters), minimum)),
            Self::Verify { email, .. } | Self::Resend { email } | Self::RequestReset { email } if email.is_empty() => Some(text!(account::enter_your_email_address).into()),
            Self::Verify { pin, .. } if pin.len() != digits || !pin.bytes().all(|byte| byte.is_ascii_digit()) => Some(format!(text!(account::enter_the_digit_verification_pin_from_your_email), pin_digits = digits)),
            Self::Verify { password, .. } if password.is_empty() => Some(text!(account::your_signup_details_are_missing_start_account_creation_again).into()),
            Self::Reset { token, password } if token.is_empty() || password.chars().count() < minimum => Some(format!(text!(account::enter_the_reset_code_from_your_email_and_use_a_password_with), minimum)),
            _ => None,
        }
    }

    /// Runs the request and returns the user-facing failure message.
    pub async fn submit(self, account: &AccountClient) -> Result<(), &'static str> {
        let action = self.action();
        self.execute(account).await.map_err(|error| authentication_error(&error, action))
    }

    pub(super) async fn execute(self, account: &AccountClient) -> Result<(), ManagementError> {
        match self {
            Self::Login { email, password } => account.login(email, password).await,
            Self::Register { email, password } => account.register(email, password).await,
            Self::Verify { email, pin, password } => account.verify_email(email, pin, password).await,
            Self::Resend { email } => account.resend_verification(email).await,
            Self::RequestReset { email } => account.request_password_reset(email).await,
            Self::Reset { token, password } => account.reset_password(token, password).await,
        }
    }
}
