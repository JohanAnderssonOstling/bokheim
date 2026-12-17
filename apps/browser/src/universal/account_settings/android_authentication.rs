use gpui::AppContext;
use ui_text::text;

use ui_components::user_facing_error;

use super::AccountSettings;
use crate::android_authentication::{Request, Session, Theme};
use gpui::{Context, Hsla};

pub(super) struct AndroidAuthentication {
    _session: Session,
    _task: gpui::Task<()>,
}
impl AccountSettings {
    pub(super) fn open_android_authentication(&mut self, cx: &mut Context<Self>) {
        self.open_android_account(false, cx);
    }

    pub(super) fn open_android_password_change(&mut self, cx: &mut Context<Self>) {
        self.open_android_account(true, cx);
    }

    fn open_android_account(&mut self, reset_password: bool, cx: &mut Context<Self>) {
        self.android_authentication = None;
        let theme = ui_components::browser_theme(cx);
        let argb = |color: Hsla| {
            let c = color.to_rgb();
            0xff000000 | ((c.r * 255.0).round() as u32) << 16 | ((c.g * 255.0).round() as u32) << 8 | (c.b * 255.0).round() as u32
        };
        let theme = Theme {
            background: argb(theme.page_bg),
            text: argb(theme.text),
            muted: argb(theme.text_muted),
            accent: argb(theme.accent),
            accent_text: argb(theme.accent_text),
            border: argb(theme.border),
            link: argb(theme.text_accent),
            danger: argb(theme.danger),
            selection: argb(theme.accent_wash),
        };
        let email = self.state.read(cx).overview().snapshot.account.email().map(str::to_owned);
        let reset_email = reset_password.then_some(email.as_deref()).flatten();
        let (session, requests) = match Session::open(theme, reset_email) {
            Ok(value) => value,
            Err(error) => {
                let owner = cx.entity_id();
                let _ = cx.with_window(owner, |window, cx| crate::ui::notify_error("account-action", user_facing_error(&error, text!(account::could_not_open_the_sign_in_form_please_try_again)), window, cx));
                cx.notify();
                return;
            }
        };
        let id = session.0;
        let account = self.state.read(cx).clone();
        let task = cx.spawn(async move |_, _| {
            while let Ok(Request::Submit(request)) = requests.recv().await {
                let result = request.submit(&account).await;
                Session::complete(id, result.err());
            }
        });
        self.android_authentication = Some(AndroidAuthentication { _session: session, _task: task });
    }
}
