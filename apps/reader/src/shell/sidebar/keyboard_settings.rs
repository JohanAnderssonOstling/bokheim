//! Reader appearance and shortcuts share the reader's own Settings panel.

use crate::shell::reader::ReaderView;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, Focusable, IntoElement, Window};
use ui_components::{self as components, SettingsTabs, ShortcutPage};

pub(crate) fn with_keyboard_settings(general: AnyElement, window: &mut Window, cx: &mut Context<ReaderView>) -> AnyElement {
    let state = settings_state(window, cx);
    let keyboard = state.read(cx).is_keyboard();
    let editor = state.read(cx).editor().clone();
    let theme = components::browser_theme(cx);
    components::full_size_column()
        .when(keyboard, |panel| panel.key_context("ShortcutSettings"))
        .child(if keyboard { components::reader_settings_tab_body(theme, window).child(components::settings_section(theme).child(editor)).into_any_element() } else { general })
        .into_any_element()
}

fn settings_state(window: &mut Window, cx: &mut Context<ReaderView>) -> Entity<SettingsTabs> {
    window.use_keyed_state(("reader-settings-tabs", cx.entity_id()), cx, |_, cx| SettingsTabs::new(ShortcutPage::Reader, cx))
}

pub(crate) fn header(window: &mut Window, cx: &mut Context<ReaderView>) -> AnyElement {
    let state = settings_state(window, cx);
    let keyboard = state.read(cx).is_keyboard();
    let theme = components::browser_theme(cx);
    components::settings_tabs("reader-settings", keyboard, theme, move |keyboard, window, cx| {
        state.update(cx, |state, cx| {
            state.select(keyboard, cx);
            if keyboard {
                state.editor().read(cx).focus_handle(cx).focus(window, cx);
            }
            cx.notify();
        });
        if !keyboard {
            window.focus_next(cx);
        }
    })
    .flex_1()
    .h_full()
    .into_any_element()
}
