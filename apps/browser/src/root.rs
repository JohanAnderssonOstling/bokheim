//! Window-level browser shell.

use ui_text::text;

use ui_components::user_facing_error;

use app_preferences::{ApplicationTheme, BrowsingPreferencePatch, ResolvedAppearance, UI_FONT_SIZE_MAX, UI_FONT_SIZE_MIN};
use gpui::prelude::*;
use gpui::{App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, PinchEvent, Render, Subscription, TouchPhase, Window, px};
use gpui_component::{Root, WindowExt, dialog::DialogButtonProps};
use library_model::{BookLocator, ReaderDestination};
use std::rc::Rc;
use ui_components::theme::{PaletteSelectionHandler, PaletteSelectionService};

use crate::navigation::{BrowserShell, GlobalRoute};
use crate::preferences::Preferences;
use crate::services::AppServices;
use crate::{DecreaseUiFontSize, DismissSettings, IncreaseUiFontSize, NavigationSession, ShowSettings};

#[derive(Clone)]
pub struct OpenBookRequested {
    pub locator: BookLocator,
    pub title: String,
    pub destination: Option<ReaderDestination>,
}

struct PalettePreferences {
    preferences: Entity<Preferences>,
}

impl PaletteSelectionService for PalettePreferences {
    fn select_palette(&self, theme: ApplicationTheme, appearance: ResolvedAppearance, cx: &mut App) {
        self.preferences.update(cx, |preferences, cx| {
            if let Err(error) = preferences.update_browsing(BrowsingPreferencePatch::Palette(theme, appearance), cx) {
                log::error!("failed to select application palette: {error}");
            }
        });
    }
}

/// Owns window policy and composes the browser shell.
pub struct BrowserRoot {
    preferences: Entity<Preferences>,
    shell: Entity<BrowserShell>,
    split_enabled: bool,
    pinch_scale: Option<f32>,
    focus: FocusHandle,
    _shell_subscription: Subscription,
    _preference_subscription: Subscription,
    updates: Option<Entity<crate::services::UpdateControls>>,
    _update_subscription: Option<Subscription>,
}

impl BrowserRoot {
    pub fn restore_navigation(&mut self, saved: NavigationSession, window: &mut Window, cx: &mut Context<Self>) {
        self.shell.update(cx, |shell, cx| shell.restore_navigation(saved, window, cx));
    }

    pub fn set_reader_surface(&mut self, surface: Option<gpui::AnyView>, cx: &mut Context<Self>) {
        self.shell.update(cx, |shell, cx| shell.set_reader_surface(surface, cx));
    }

    pub fn set_split_close_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.split_enabled = enabled;
        self.shell.update(cx, |shell, cx| shell.set_split_close_enabled(enabled, cx));
    }

    pub fn set_content_footer(&mut self, footer: Option<gpui::AnyView>, cx: &mut Context<Self>) {
        self.shell.update(cx, |shell, cx| shell.set_content_footer(footer, cx));
    }

    pub fn open_folder(&mut self, library_id: library_model::LibraryId, directory_id: library_model::DirId, title: String, window: &mut Window, cx: &mut Context<Self>) {
        self.shell.update(cx, |shell, cx| shell.open_folder(library_id, directory_id, title, window, cx));
    }

    pub fn open_subject(&mut self, library_id: library_model::LibraryId, location: library_model::BrowseLocation, label: String, window: &mut Window, cx: &mut Context<Self>) {
        self.shell.update(cx, |shell, cx| shell.open_subject(library_id, location, label, window, cx));
    }

    /// Builds the window root and its browser shell.
    pub fn new(services: AppServices, saved: NavigationSession, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.set_system_bars_visible(true);
        let account_client = cx.new(|_| services.backend.account.clone());
        let preferences = Preferences::shared(&services, cx);
        let preference_subscription = cx.observe(&preferences, |_, _, cx| cx.notify());
        cx.set_global(PaletteSelectionHandler(Rc::new(PalettePreferences { preferences: preferences.clone() })));
        let appearance_preferences = preferences.clone();
        window
            .observe_window_appearance(move |_, cx| {
                let browsing = appearance_preferences.read(cx).browsing();
                // Re-resolve when following the system; an explicit palette
                // stays fixed and `apply_appearance` refreshes the windows.
                ui_components::theme::apply_appearance(&browsing, cx);
            })
            .detach();

        let shell = cx.new(|cx| BrowserShell::new(services.clone(), saved, account_client, preferences.clone(), window, cx));
        cx.subscribe(&shell, |_, _, request: &OpenBookRequested, cx| cx.emit(request.clone())).detach();
        cx.subscribe(&shell, |_, _, request: &crate::PaneRequest, cx| cx.emit(request.clone())).detach();
        let shell_subscription = cx.observe(&shell, |_, _, cx| cx.notify());

        let updates = services.updates.clone();
        let update_subscription = updates.as_ref().map(|updates| cx.observe_in(updates, window, |root, _, window, cx| root.prompt_for_update(window, cx)));
        // A persisted offer can already be available before the first window.
        // Wait until the enclosing component Root exists before opening a dialog.
        cx.defer_in(window, |root, window, cx| root.prompt_for_update(window, cx));
        cx.observe_window_activation(window, |root, window, cx| root.prompt_for_update(window, cx)).detach();

        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self { preferences, shell, split_enabled: false, pinch_scale: None, focus, _shell_subscription: shell_subscription, _preference_subscription: preference_subscription, updates, _update_subscription: update_subscription }
    }

    fn prompt_for_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            return;
        }
        let Some(updates) = &self.updates else { return };
        if !updates.update(cx, |updates, _| updates.take_available_prompt()) {
            return;
        }
        let updates = updates.clone();
        let shell = self.shell.downgrade();
        window.open_alert_dialog(cx, move |dialog, window, _| {
            let updates = updates.clone();
            let shell = shell.clone();
            ui_components::confirmation_dialog(dialog, window)
                .title(text!(browse::update_available))
                .description(text!(browse::a_new_bokheim_update_is_available_would_you_like_to_update_now))
                .button_props(DialogButtonProps::default().ok_text(text!(browse::update)).cancel_text(text!(browse::later)).show_cancel(true))
                .on_ok(move |_, window, cx| {
                    // The existing Settings flow shows download progress and
                    // the platform's permission, install, or restart action.
                    let shell = shell.clone();
                    let updates = updates.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = shell.update(cx, |shell, cx| shell.navigate(GlobalRoute::Settings.into(), window, cx));
                        crate::services::UpdateControls::request(&updates, crate::services::UpdateAction::Update, cx);
                    });
                    true
                })
        });
    }

    pub fn navigation_session(&self, cx: &App) -> NavigationSession {
        self.shell.read(cx).navigation_session(cx)
    }

    pub fn contains_library(&self, library_id: &library_model::LibraryId, cx: &App) -> bool {
        self.shell.read(cx).contains_library(library_id, cx)
    }

    /// Restores keyboard focus to the visible page, for a caller returning to
    /// the browser from somewhere else.
    pub fn focus_active_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.shell.update(cx, |shell, cx| shell.focus_active_page(window, cx));
    }

    pub fn navigate_back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.shell.update(cx, |shell, cx| shell.navigate_back(window, cx))
    }

    /// Imports a staged native file through the browser shell.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn import_and_open_path(&mut self, name: String, path: std::path::PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.shell.update(cx, |shell, cx| shell.import_and_open_path(name, path, window, cx));
    }

    /// Reports a failure that occurred before an incoming file reached the shell.
    pub fn incoming_import_failed(&mut self, error: std::io::Error, window: &mut Window, cx: &mut Context<Self>) {
        self.shell.update(cx, |shell, cx| shell.incoming_import_failed(error, window, cx));
    }

    /// Closes shell UI before allowing the action to propagate.
    fn capture_dismiss(&mut self, _: &DismissSettings, window: &mut Window, cx: &mut Context<Self>) {
        if self.shell.update(cx, |shell, cx| shell.dismiss(window, cx)) {
            cx.stop_propagation();
        }
    }

    fn on_dismiss(&mut self, _: &DismissSettings, window: &mut Window, cx: &mut Context<Self>) {
        let handled = self.shell.update(cx, |shell, cx| shell.dismiss(window, cx));
        if !handled {
            cx.propagate();
        }
    }

    /// Adjusts and persists the window's interface font size.
    fn adjust_ui_font_size(&mut self, delta: i16, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.preferences.read(cx).ui_font_size_px();
        let next = (i16::from(current) + delta).clamp(i16::from(UI_FONT_SIZE_MIN), i16::from(UI_FONT_SIZE_MAX)) as u8;
        if next == current {
            return;
        }
        if let Err(error) = self.preferences.update(cx, |preferences, cx| preferences.update_browsing(BrowsingPreferencePatch::UiFontSizePx(next), cx)) {
            crate::ui::notify_error("browser-error", format!(text!(browse::could_not_save_interface_font_size), user_facing_error(&error, "")), window, cx);
        }
    }

    /// Fallback for pinches outside content views that handle their own zoom.
    pub fn pinch_ui(&mut self, event: &PinchEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !cfg!(feature = "mobile") && !cx.supports_touch_input() {
            return;
        }
        if event.phase == TouchPhase::Cancelled {
            self.pinch_scale = None;
            cx.stop_propagation();
            return;
        }
        if event.phase == TouchPhase::Started {
            self.pinch_scale = Some(1.0);
        }
        let factor = 1.0 + event.delta;
        if factor.is_finite()
            && factor > 0.0
            && let Some(scale) = &mut self.pinch_scale
        {
            *scale = (*scale * factor).clamp(0.01, 100.0);
        }
        if event.phase == TouchPhase::Ended
            && let Some(scale) = self.pinch_scale.take()
        {
            // Ignore finger jitter; a completed gesture changes at most one size.
            let delta = if scale >= 1.05 {
                1
            } else if scale <= 1.0 / 1.05 {
                -1
            } else {
                0
            };
            self.adjust_ui_font_size(delta, window, cx);
        }
        cx.stop_propagation();
    }
}

impl EventEmitter<OpenBookRequested> for BrowserRoot {}
impl EventEmitter<crate::PaneRequest> for BrowserRoot {}

impl Focusable for BrowserRoot {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for BrowserRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ui_components::browser_theme(cx);
        let preferences = self.preferences.read(cx);
        let ui_font_size = px(preferences.ui_font_size_px() as f32);
        window.set_rem_size(ui_font_size);

        ui_components::app_page(preferences.interface_font_name(cx), ui_font_size, theme)
            .key_context("Browser")
            .track_focus(&self.focus)
            .on_pinch(cx.listener(Self::pinch_ui))
            .capture_action(cx.listener(Self::capture_dismiss))
            .on_action(cx.listener(Self::on_dismiss))
            .on_action(cx.listener(|root, _: &DecreaseUiFontSize, window, cx| root.adjust_ui_font_size(-1, window, cx)))
            .on_action(cx.listener(|root, _: &IncreaseUiFontSize, window, cx| root.adjust_ui_font_size(1, window, cx)))
            // Handled here, the ancestor of everything, because it is sent from
            // a popup menu rather than from the page that opened it.
            .on_action(cx.listener(|root, open: &crate::OpenLibraryView, window, cx| {
                root.shell.update(cx, |shell, cx| shell.navigate(crate::Route::Library(open.0), window, cx));
            }))
            .on_action(cx.listener(|root, _: &crate::PreviousDestination, window, cx| {
                root.shell.update(cx, |shell, cx| shell.step_destination(-1, window, cx));
            }))
            .on_action(cx.listener(|root, _: &crate::NextDestination, window, cx| {
                root.shell.update(cx, |shell, cx| shell.step_destination(1, window, cx));
            }))
            .on_action(cx.listener(|root, _: &crate::OpenLibrarySwitcher, window, cx| {
                root.shell.update(cx, |shell, cx| shell.open_library_switcher(window, cx));
            }))
            .on_action(cx.listener(|root, _: &ShowSettings, window, cx| {
                root.shell.update(cx, |shell, cx| shell.navigate(GlobalRoute::Settings.into(), window, cx));
            }))
            .child(self.shell.clone())
            .when(!self.split_enabled, |root| root.children(Root::render_dialog_layer(window, cx)))
            .into_any_element()
    }
}
