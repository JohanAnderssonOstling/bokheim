//! Native keyboard labels shared by controls and their bindings.

pub mod settings;
pub(crate) mod shortcut_editor;

use ui_text::text;

use gpui::{Keystroke, SharedString};
use gpui_component::kbd::Kbd;

/// Format the same GPUI shortcut syntax used by `KeyBinding::new`.
/// `secondary` resolves to Command on macOS and Control elsewhere.
pub fn shortcut_tooltip(label: impl Into<SharedString>, shortcut: &str) -> SharedString {
    shortcut_tooltip_with_alternatives(label, &[shortcut])
}

/// List alternative bindings for the same action inside one pair of parentheses.
/// Invalid shortcut hints are omitted so they cannot prevent a control rendering.
pub fn shortcut_tooltip_with_alternatives(label: impl Into<SharedString>, shortcuts: &[&str]) -> SharedString {
    let label = label.into();
    let keys = shortcuts
        .iter()
        .filter_map(|shortcut| match Keystroke::parse(shortcut) {
            Ok(keystroke) => Some(Kbd::format(&keystroke)),
            Err(error) => {
                log::warn!("Invalid tooltip shortcut: {error}");
                None
            }
        })
        .collect::<Vec<_>>()
        .join(" / ");
    if keys.is_empty() {
        return label;
    }
    format!(text!(common::shortcut_with_keys), keys = keys, label = label).into()
}
