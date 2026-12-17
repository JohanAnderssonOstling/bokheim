//! Shared modal surfaces, dialogs, sheets, and popup placement.

mod dialog;
mod popup;
mod sheet;

pub use dialog::*;
pub use popup::*;
pub use sheet::*;

use crate::{BrowserTheme, ContentLayout, RADIUS_SM, SPACE_MD, absolute_full_size, overlay_shadow};
use gpui::prelude::*;
use gpui::{Anchored, App, Div, ElementId, KeyDownEvent, Stateful, Window, anchored, div, px};

/// The shared full-window layer for a centered modal. The caller supplies the
/// scrim and surface so it can retain its own identity and dismissal behavior.
///
/// On its own it fills its parent, so callers pin it to the window with
/// [`anchor_to_window`].
pub fn modal_overlay() -> Div {
    modal_overlay_layer().centered().p(px(SPACE_MD))
}

pub(super) fn modal_overlay_layer() -> Div {
    absolute_full_size().on_key_down(contain_modal_key)
}

/// Child controls handle bindings first. Contain remaining non-text keys so
/// navigation cannot reach the page underneath. Printable input must continue
/// to the platform input handler; Escape keeps the caller's dismissal path.
fn contain_modal_key(event: &KeyDownEvent, _: &mut Window, cx: &mut App) {
    if event.keystroke.key != "escape" && event.keystroke.key_char.as_deref().is_none_or(|text| text.chars().all(char::is_control)) {
        cx.stop_propagation();
    }
}

/// Pins a modal layer to the window's origin at the window's size, so the
/// popup it centers is centered in the window wherever in the tree it is
/// rendered. Left to fill its parent, a dialog opened from one pane of a split
/// browse view, or from the sidebar, centered on that pane and dimmed only it.
///
/// On Kobo the layer ends above the virtual keyboard, as the application
/// content does, so a dialog's text field is never under the keys.
pub fn anchor_to_window(overlay: Div, window: &Window) -> Anchored {
    let bounds = window.safe_viewport_bounds();
    #[cfg(feature = "kobo")]
    let bounds = gpui::Bounds::new(bounds.origin, gpui::size(bounds.size.width, (bounds.size.height - gpui_kobo::keyboard_height(window)).max(px(0.0))));
    anchored().position(bounds.origin).child(overlay.w(bounds.size.width).h(bounds.size.height))
}

/// A modal's pointer-blocking backdrop.
pub fn modal_scrim(id: impl Into<ElementId>, theme: BrowserTheme) -> Stateful<Div> {
    absolute_full_size().id(id).occlude().bg(theme.overlay_scrim).cursor_default()
}

/// The common elevated surface for dialogs, editors, and other modal content.
pub fn modal_surface(theme: BrowserTheme) -> Div {
    div().min_h_0().min_w_0().occlude().rounded(px(RADIUS_SM)).border_1().border_color(theme.rule).bg(theme.page_bg).shadow(overlay_shadow(theme))
}

/// A form dialog's padded column.
/// Callers supply its width and controls; compact forms can override the gap.
pub fn modal_form_surface(theme: BrowserTheme) -> Div {
    modal_surface(theme).column(SPACE_MD).max_w_full().p(px(SPACE_MD))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Entity, Focusable, Render, Subscription, TestAppContext};
    use gpui_component::input::{Input, InputEvent, InputState};

    struct ModalTest {
        input: Entity<InputState>,
        sheet: bool,
        submitted: usize,
        background_keys: Vec<String>,
        _subscription: Subscription,
    }

    impl Render for ModalTest {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let input = Input::new(&self.input);
            let overlay = if self.sheet {
                bottom_sheet_overlay().child(input).into_any_element()
            } else {
                let theme = crate::browser_theme(cx);
                popup_overlay(PopupPlacement::Dialog, Some(modal_scrim("test-scrim", theme).into_any_element()), modal_form_surface(theme).child(input), window)
            };
            div().size_full().on_key_down(cx.listener(|view, event: &KeyDownEvent, _, _| view.background_keys.push(event.keystroke.key.clone()))).child(overlay)
        }
    }

    #[gpui::test]
    fn modal_and_sheet_keep_navigation_keys_without_breaking_typing_or_escape(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        for sheet in [false, true] {
            let (root, cx) = cx.add_window_view(|window, cx| {
                let view = cx.new(|cx| {
                    let input = cx.new(|cx| InputState::new(window, cx));
                    input.read(cx).focus_handle(cx).focus(window, cx);
                    let subscription = cx.subscribe(&input, |view: &mut ModalTest, _, event, _| {
                        if matches!(event, InputEvent::PressEnter { .. }) {
                            view.submitted += 1;
                        }
                    });
                    ModalTest { input, sheet, submitted: 0, background_keys: Vec::new(), _subscription: subscription }
                });
                gpui_component::Root::new(view, window, cx)
            });
            let view = cx.update(|_, cx| root.read(cx).view().clone().downcast::<ModalTest>().ok().unwrap());
            cx.simulate_keystrokes("a b c enter pagedown");
            view.read_with(cx, |view, cx| {
                assert_eq!(view.input.read(cx).value().as_str(), "abc");
                assert_eq!(view.submitted, 1);
                assert!(!view.background_keys.iter().any(|key| matches!(key.as_str(), "enter" | "pagedown")));
            });
            cx.simulate_keystrokes("escape");
            view.read_with(cx, |view, _| assert_eq!(view.background_keys.last().map(String::as_str), Some("escape")));
        }
    }
}
