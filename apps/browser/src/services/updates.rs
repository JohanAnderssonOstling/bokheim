//! UI binding for the shared backend update state. The host supplies actions
//! only after its preparation and startup/installer lifecycle are available.
use ui_text::text;

use async_channel::Sender;
use gpui::prelude::FluentBuilder;
use gpui::{App, AppContext, Context, Div, ElementId, Entity, ParentElement};
use gpui_component::IconName;
use std::path::PathBuf;
use ui_components as components;
use update_client::UpdateError;
pub use update_client::coordinator::{UpdateAction, UpdateView};
pub use update_client::worker::{PublishUpdate, UpdateEvent};

pub struct UpdateControls {
    pub(crate) view: UpdateView,
    actions: Sender<UpdateAction>,
    restart: Option<PathBuf>,
    /// One availability prompt per shared launch, including across windows.
    prompt_shown: bool,
    message: Option<String>,
    error: Option<String>,
    user_error: fn(&UpdateError) -> String,
}

impl UpdateControls {
    pub(crate) fn take_available_prompt(&mut self) -> bool {
        if !matches!(self.view, UpdateView::Available) || self.prompt_shown {
            return false;
        }
        self.prompt_shown = true;
        true
    }

    pub(crate) fn request(controls: &Entity<Self>, action: UpdateAction, cx: &mut App) {
        let controls = controls.read(cx);
        if action == UpdateAction::Restart
            && let Some(path) = controls.restart.clone()
        {
            cx.set_restart_path(path);
            cx.restart();
        } else {
            let _ = controls.actions.try_send(action);
        }
    }

    /// Backend notifications must enter through the platform's normal UI event
    /// bridge. In particular a browser worker must not re-enter a GPUI render.
    pub fn apply(&mut self, view: UpdateView, cx: &mut Context<Self>) {
        let changed = self.view != view;
        if changed {
            self.message = None;
        }
        if changed || self.error.is_some() {
            self.error = None;
            self.view = view;
            cx.notify();
        }
    }

    fn report_failure(&mut self, message: String, cx: &mut Context<Self>) {
        self.error = Some(message.clone());
        for window in cx.windows() {
            let _ = window.update(cx, |_, window, cx| crate::ui::notify_error("application-update", message.clone(), window, cx));
        }
        cx.notify();
    }

    pub fn apply_event(&mut self, event: UpdateEvent, cx: &mut Context<Self>) {
        match event {
            UpdateEvent::View(view) => self.apply(view, cx),
            UpdateEvent::Status(view, message) => {
                self.apply(view, cx);
                self.message = Some(message);
                cx.notify();
            }
            UpdateEvent::Failed(error) => {
                self.report_failure((self.user_error)(&error), cx);
            }
            UpdateEvent::Panicked => {
                self.report_failure(text!(browse::update_failed_restart_the_application_to_retry).into(), cx);
            }
        }
    }
}

/// Bind backend commands and events to GPUI after startup releases the host.
#[cfg(not(target_arch = "wasm32"))]
pub fn bind_worker<H: Send + 'static>(
    initial: UpdateView, restart: Option<PathBuf>, automatic_check: bool, take_host: impl FnOnce() -> Option<H> + 'static,
    work: impl FnMut(&mut H, Option<UpdateAction>, &PublishUpdate<'_>) -> Result<UpdateEvent, UpdateError> + Send + 'static, view: impl Fn(&H) -> UpdateView + Send + 'static, user_error: fn(&UpdateError) -> String, cx: &mut App,
) -> Entity<UpdateControls> {
    let (actions, requests) = async_channel::unbounded();
    let (events, received) = async_channel::unbounded();
    let controls = cx.new(|_| UpdateControls { view: initial, actions, restart, prompt_shown: false, message: None, error: None, user_error });
    let executor = cx.background_executor().clone();
    let weak = controls.downgrade();
    cx.spawn(async move |cx| {
        let Some(host) = take_host() else { return };
        executor.spawn(update_client::worker::run(host, automatic_check, requests, events, work, view)).detach();
        while let Ok(event) = received.recv().await {
            cx.wait_for_update_slot().await;
            if weak.update(cx, |controls, cx| controls.apply_event(event, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
    controls
}

/// Shared action/status presentation for native settings and Kobo settings.
pub(crate) fn render_row(controls: &Entity<UpdateControls>, id: impl Into<ElementId>, theme: components::BrowserTheme, cx: &App) -> Option<Div> {
    let target = controls.clone();
    let controls = controls.read(cx);
    let failed = controls.error.is_some();
    let update_label = if cfg!(feature = "kobo") { text!(settings::download_update) } else { text!(browse::update) };
    let install_label = if cfg!(feature = "kobo") { text!(settings::restart_and_install) } else { text!(browse::install) };
    let (message, button) = match &controls.view {
        UpdateView::Hidden if !failed => return None,
        UpdateView::Hidden => (text!(browse::could_not_continue_update_try_again).into(), Some((text!(browse::check_for_updates), UpdateAction::Check, false))),
        UpdateView::Available => (text!(browse::update_available).to_owned(), Some((update_label, UpdateAction::Update, false))),
        UpdateView::Preparing => (text!(browse::preparing_update).into(), Some((text!(browse::update), UpdateAction::Update, true))),
        UpdateView::WaitingForConnection => (text!(browse::check_your_internet_connection_then_retry_the_update).into(), Some((text!(common::retry), UpdateAction::Update, false))),
        UpdateView::Ready { action } => (text!(browse::update_ready).into(), Some((if *action == UpdateAction::Install { install_label } else { text!(common::restart) }, action.clone(), false))),
        UpdateView::NeedsSpace { additional_bytes } => {
            (if *additional_bytes == 0 { text!(dictionary::disk_full).into() } else { format!(text!(browse::free_up_to_continue), needed_space(*additional_bytes)) }, Some((text!(common::retry), UpdateAction::Update, false)))
        }
        #[cfg(target_os = "android")]
        UpdateView::NeedsPermission => (text!(browse::allow_the_app_to_install_the_update).into(), Some((text!(browse::continue), UpdateAction::GrantPermission, false))),
        #[cfg(not(target_os = "android"))]
        UpdateView::NeedsPermission => (text!(common::access_denied_check_that_you_have_permission_to_use_the_folder).into(), Some((text!(common::retry), UpdateAction::Update, false))),
        UpdateView::Activating => (text!(browse::installing_update).into(), None),
        UpdateView::Current { version, checked } => {
            (if *checked { format!(text!(browse::bokheim_is_up_to_date), version = version) } else { format!(text!(browse::bokheim), version = version) }, Some((text!(browse::check_for_updates), UpdateAction::Check, false)))
        }
        UpdateView::Checking => (text!(browse::checking_for_updates).into(), Some((text!(common::checking), UpdateAction::Check, true))),
        UpdateView::Downloading { bytes, total } => (
            if *total == 0 {
                text!(browse::downloading_update).into()
            } else if bytes >= total {
                text!(browse::verifying_and_preparing_update).into()
            } else {
                format!(text!(browse::update_download_percent), bytes.saturating_mul(100) / total)
            },
            Some((text!(browse::downloading), UpdateAction::Update, true)),
        ),
    };
    let message = controls.message.clone().unwrap_or(message);
    let message = if failed { text!(browse::could_not_continue_update_try_again).to_owned() } else { message };
    let row = components::settings_section(theme).child({
        let mut content = components::action_row().child(message);
        if let Some((label, action, busy)) = button {
            let loading = busy && !failed;
            let label = if failed { text!(common::retry) } else { label };
            content = content.child(components::primary_button(id).label(label).when(loading, |button| button.icon(IconName::LoaderCircle)).loading(loading).on_click(move |_, _, cx| UpdateControls::request(&target, action.clone(), cx)));
        }
        content
    });
    Some(row)
}

pub(crate) fn needed_space(bytes: u64) -> String {
    // Round up by at most one decimal MB; never exaggerate a 1.1 GB deficit to 2 GB.
    if bytes >= 1_000_000 { format!(text!(browse::mb_2), bytes.div_ceil(1_000_000)) } else { format!(text!(browse::kb_2), bytes.div_ceil(1_000)) }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    struct WorkerHost {
        view: UpdateView,
        calls: async_channel::Sender<Option<UpdateAction>>,
        released: async_channel::Sender<()>,
    }

    impl Drop for WorkerHost {
        fn drop(&mut self) {
            let _ = self.released.try_send(());
        }
    }

    #[gpui::test]
    async fn worker_preserves_initial_check_action_order_failure_recovery_and_shutdown(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        for automatic in [false, true] {
            let (calls, called) = async_channel::unbounded();
            let (released, finished) = async_channel::bounded(1);
            let host = WorkerHost { view: UpdateView::Hidden, calls, released };
            let controls = cx.update(|cx| {
                bind_worker(
                    UpdateView::Hidden,
                    None,
                    automatic,
                    move || Some(host),
                    |host, action, _| {
                        host.calls.try_send(action.clone()).unwrap();
                        if action == Some(UpdateAction::Update) {
                            return Err("fixture failure".into());
                        }
                        host.view = UpdateView::Available;
                        Ok(UpdateEvent::View(host.view.clone()))
                    },
                    |host| host.view.clone(),
                    |error| format!("Update failed: {error}"),
                    cx,
                )
            });
            if automatic {
                assert_eq!(called.recv().await.unwrap(), None);
            }
            cx.update(|cx| {
                UpdateControls::request(&controls, UpdateAction::Check, cx);
                UpdateControls::request(&controls, UpdateAction::Update, cx);
            });
            assert_eq!(called.recv().await.unwrap(), Some(UpdateAction::Check));
            assert_eq!(called.recv().await.unwrap(), Some(UpdateAction::Update));
            cx.condition(&controls, |controls, _| controls.error.is_some()).await;
            assert_eq!(controls.read_with(cx, |controls, _| controls.error.clone()), Some("Update failed: fixture failure".into()));
            cx.update(|cx| UpdateControls::request(&controls, UpdateAction::Check, cx));
            assert_eq!(called.recv().await.unwrap(), Some(UpdateAction::Check));
            cx.condition(&controls, |controls, _| controls.error.is_none()).await;
            drop(controls);
            cx.update(|_| {});
            cx.run_until_parked();
            finished.recv().await.unwrap();
        }
    }
}
