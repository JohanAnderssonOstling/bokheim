//! Alias controls belong to the concrete annotation editor.
use ui_components::normal_button;
use super::AnnotationEditor;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Window, div, px, rems};
use gpui_component::input::{Enter, Escape, Input, InputState};
use ui_components::{self as components, RADIUS_SM, SPACE_SM, SPACE_XS, TEXT_XS, column, link_button, supporting_text};
use ui_text::text;

impl AnnotationEditor {
    fn add_alias(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.alias_input.clone() else { return };
        let alias = input.read(cx).value().split_whitespace().collect::<Vec<_>>().join(" ");
        self.alias_error = if alias.is_empty() || alias.contains('\0') {
            Some(text!(reader::alias_enter_name_or_phrase))
        } else if self.draft.recurring_phrases().any(|phrase| phrase.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase() == alias.to_lowercase()) {
            Some(text!(reader::alias_already_matches))
        } else {
            let mut aliases = self.draft.recurring_aliases().to_vec();
            aliases.push(alias);
            self.draft.set_recurring_aliases(aliases);
            input.update(cx, |input, cx| input.set_value(String::new(), window, cx));
            self.save(cx);
            None
        };
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub(super) fn alias_controls(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = components::browser_theme(cx);
        let aliases = self.draft.recurring_aliases();
        let mut section = column(SPACE_XS).w_full().min_w_0();
        if !aliases.is_empty() || self.alias_input.is_some() {
            section = section.child(supporting_text(text!(reader::also_match), theme));
        }
        let mut chips = div().w_full().min_w_0().flex().flex_wrap().items_center().gap(px(SPACE_XS));
        for (index, alias) in aliases.iter().enumerate() {
            let remove_alias = alias.clone();
            let label = format!(text!(reader::remove_alias), alias);
            let remove = normal_button(("annotation-alias-remove", index))
                .label("×")
                .tooltip(label.clone())
                .aria_label(label)
                .w(px(22.0))
                .h(px(22.0))
                .p(px(0.0))
                .when(components::touch_ui() || cfg!(feature = "kobo"), |button| button.size(rems(components::TOUCH_TARGET_REM)))
                .on_click(cx.listener(move |editor, _, _, cx| {
                    let aliases = editor.draft.recurring_aliases().iter().filter(|alias| **alias != remove_alias).cloned().collect();
                    editor.draft.set_recurring_aliases(aliases);
                    editor.alias_error = None;
                    editor.save(cx);
                }));
            chips = chips.child(
                div()
                    .max_w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_XS))
                    .pl(px(SPACE_SM))
                    .pr(px(2.0))
                    .rounded(px(RADIUS_SM))
                    .border_1()
                    .border_color(theme.rule)
                    .text_size(rems(TEXT_XS))
                    .child(div().min_w_0().truncate().child(alias.clone()))
                    .child(remove),
            );
        }
        let label = if aliases.is_empty() && self.alias_input.is_none() { text!(reader::add_aliases) } else { text!(reader::add_alias) };
        chips = chips.child(link_button("annotation-alias-add", label, false).text_color(theme.text_accent).on_click(cx.listener(|editor, _, window, cx| {
            let input = editor.alias_input.get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder(text!(reader::alias_name_or_phrase))));
            input.update(cx, |input, cx| input.focus(window, cx));
            editor.alias_error = None;
            cx.notify();
        })));
        section = section.child(chips);
        if let Some(input) = &self.alias_input {
            section = section.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_XS))
                    .capture_action(cx.listener(|editor, _: &Enter, window, cx| {
                        editor.add_alias(window, cx);
                        cx.stop_propagation();
                    }))
                    .capture_action(cx.listener(|editor, _: &Escape, _, cx| {
                        editor.alias_input = None;
                        editor.alias_error = None;
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(div().flex_1().min_w_0().child(Input::new(input)))
                    .child(components::action_button("annotation-alias-submit", text!(browse::add)).on_click(cx.listener(|editor, _, window, cx| editor.add_alias(window, cx)))),
            );
        }
        section.when_some(self.alias_error, |section, error| section.child(supporting_text(error, theme))).into_any_element()
    }
}
