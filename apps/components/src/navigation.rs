//! Back navigation shared by keyboard, on-screen controls, and native hosts.

use gpui::{App, Entity, Window, actions};
use gpui_component::{
    Root,
    input::{InputEvent, InputState},
};

actions!(ui_navigation, [Back]);

/// Only the navigation boundary distinguishes UI Back from native Back.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BackOrigin {
    UserInterface,
    Native,
}

/// Entry points dismiss window-wide interactions before consulting the page.
pub fn dismiss_back_overlay(window: &mut Window, cx: &mut App) -> bool {
    cx.stop_active_drag(window) || Root::dismiss_active_overlay(window, cx)
}

/// Search controls own clearing their text and notifying their subscribers.
pub fn clear_search_input(input: &Entity<InputState>, window: &mut Window, cx: &mut App) -> bool {
    if input.read(cx).value().is_empty() {
        return false;
    }
    input.update(cx, |input, cx| {
        input.set_value("", window, cx);
        cx.emit(InputEvent::Change);
    });
    true
}
