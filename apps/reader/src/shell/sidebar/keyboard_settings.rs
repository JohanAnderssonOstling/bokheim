//! Keyboard shortcuts follow the reader's appearance controls.

use gpui::{Context, Div, Window, prelude::*};
use ui_components::{self as components, KeyboardShortcutEditor, SettingsControlWidth, ShortcutPage};
use ui_text::text;

pub(crate) fn section<C: 'static>(window: &mut Window, cx: &mut Context<C>) -> Option<Div> {
    if components::uses_mobile_reader_controls(window) || cfg!(feature = "kobo") {
        return None;
    }
    let editor = window.use_keyed_state(("reader-shortcuts", cx.entity_id()), cx, |_, cx| KeyboardShortcutEditor::new(ShortcutPage::Reader, cx));
    let theme = components::browser_theme(cx);
    Some(components::settings_section(theme).child(components::settings_field(text!(settings::keyboard_shortcuts), SettingsControlWidth::Full, theme).child(editor)))
}
