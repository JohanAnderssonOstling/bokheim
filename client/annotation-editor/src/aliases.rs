//! Alias controls belong to the concrete annotation editor.
use super::AnnotationEditor;
use book_model::AliasError;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Window};
use gpui_component::input::{Enter, Input};
use ui_components::{self as components, SettingsControlWidth, action_button, browser_settings_compact_row, browser_settings_group_error, delete_icon_button, full_width_column, settings_field};
use ui_text::text;

impl AnnotationEditor {
    fn add_alias(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let alias = self.alias_input.read(cx).value().to_string();
        self.alias_error = self.annotation.add_recurring_alias(&alias).err();
        if self.alias_error.is_none() {
            self.alias_input.update(cx, |input, cx| input.set_value(String::new(), window, cx));
            self.edited(cx);
        }
        self.alias_input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub(super) fn alias_controls(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = components::browser_theme(cx);
        let rows = self.annotation.recurring_aliases().iter().enumerate().map(|(index, alias)| {
            let remove = delete_icon_button(("annotation-alias-remove", index), format!(text!(reader::remove_alias), alias), theme).on_click(cx.listener(move |editor, _, _, cx| {
                editor.annotation.remove_recurring_alias(index);
                editor.alias_error = None;
                editor.edited(cx);
            }));
            browser_settings_compact_row(alias.clone(), remove, theme).when(index == 0, |row| row.border_t_0())
        }).collect::<Vec<_>>();
        let add = action_button("annotation-alias-submit", text!(browse::add)).on_click(cx.listener(|editor, _, window, cx| editor.add_alias(window, cx)));
        let input = components::annotation_alias_input_row(Input::new(&self.alias_input), add).capture_action(cx.listener(|editor, _: &Enter, window, cx| {
            editor.add_alias(window, cx);
            cx.stop_propagation();
        }));
        let error = self.alias_error.map(|error| match error {
            AliasError::Empty => text!(reader::alias_enter_name_or_phrase),
            AliasError::AlreadyMatches => text!(reader::alias_already_matches),
        });
        settings_field(text!(reader::also_match), SettingsControlWidth::Full, theme)
            .children((!rows.is_empty()).then(|| full_width_column(0.0).children(rows)))
            .child(input)
            .children(error.map(|error| browser_settings_group_error(error, theme)))
            .into_any_element()
    }
}
