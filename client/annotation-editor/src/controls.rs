use super::{AnnotationEditor, Completion};
use book_model::AnnotationStyle;
use gpui::prelude::*;
use gpui::{AnyElement, Context, FocusHandle, KeyDownEvent, Modifiers, SharedString, Window};
use std::rc::Rc;
use ui_components as components;
use ui_text::text;

impl AnnotationEditor {
    pub(super) fn controls(&self, id_prefix: &'static str, theme: components::BrowserTheme, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let current = &self.draft;
        let mut styles = components::settings_choice_button_grid(4, theme).flex_none().debug_selector(|| "reader-annotation-style-row".into());
        for (style, label, suffix) in [
            (AnnotationStyle::Highlight, text!(common::highlight), "highlight"),
            (AnnotationStyle::Underline, text!(common::underline), "underline"),
            (AnnotationStyle::Squiggly, text!(common::squiggly), "squiggly"),
            (AnnotationStyle::Strikethrough, text!(common::strike), "strike"),
        ] {
            styles = styles.child(components::settings_choice_button(SharedString::from(format!("{id_prefix}-{suffix}")), label, None, current.style == style, theme).on_click(cx.listener(move |editor, _, _, cx| {
                editor.draft.style = style.clone();
                editor.save(cx);
            })));
        }
        // E-ink paints every annotation in one colour.
        let palette: &'static [(&str, u32)] = if cfg!(feature = "kobo") { &[] } else { &components::READER_ANNOTATION_COLORS };
        let selected_color = palette.iter().position(|&(_, color)| current.color == color).unwrap_or(0);
        let swatch_id = |name: &str| SharedString::from(format!("{id_prefix}-{}", name.to_lowercase()));
        let focus_handles: Rc<Vec<FocusHandle>> =
            Rc::new(palette.iter().enumerate().map(|(index, &(name, _))| window.use_keyed_state(swatch_id(name), cx, |_, cx| cx.focus_handle()).read(cx).clone().tab_stop(index == selected_color)).collect());
        let mut colors = components::reader_annotation_color_group().flex_none().when(cfg!(feature = "kobo"), |row| row.justify_end()).debug_selector(|| "reader-annotation-color-row".into());
        for (index, &(name, color)) in palette.iter().enumerate() {
            let handles = focus_handles.clone();
            colors = colors.child(
                components::reader_annotation_color_swatch(swatch_id(name), color, name, current.color == color, theme)
                    .track_focus(&focus_handles[index])
                    .on_click(cx.listener(move |editor, _, _, cx| {
                        editor.draft.color = color;
                        editor.save(cx);
                    }))
                    .on_key_down(cx.listener(move |editor, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.modifiers != Modifiers::default() {
                            return;
                        }
                        let next = match event.keystroke.key.as_str() {
                            "left" | "up" => (index + palette.len() - 1) % palette.len(),
                            "right" | "down" => (index + 1) % palette.len(),
                            "home" => 0,
                            "end" => palette.len() - 1,
                            _ => return,
                        };
                        editor.draft.color = palette[next].1;
                        editor.save(cx);
                        handles[next].focus(window, cx);
                        cx.stop_propagation();
                    })),
            );
        }
        let colors = colors.child(components::delete_icon_button(SharedString::from(format!("{id_prefix}-delete")), text!(common::delete_annotation)).debug_selector(|| "reader-annotation-editor-delete".into()).on_click(cx.listener(
            |editor, _, window, cx| {
                cx.stop_propagation();
                editor.finish(Completion::Delete, window, cx);
            },
        )));
        components::column(components::SPACE_SM).w_full().flex_none().child(styles).child(colors).into_any_element()
    }
}
