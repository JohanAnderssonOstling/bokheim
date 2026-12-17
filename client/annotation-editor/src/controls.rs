use super::{AnnotationEditor, Completion};
use book_model::AnnotationStyle;
use gpui::prelude::*;
use gpui::{AnyElement, Context, SharedString};
use ui_components as components;
use ui_text::text;

impl AnnotationEditor {
    pub(super) fn controls(&self, id_prefix: &'static str, theme: components::BrowserTheme, cx: &mut Context<Self>) -> AnyElement {
        let current = &self.annotation;
        let styles = [
            (AnnotationStyle::Highlight, text!(common::highlight), "highlight"),
            (AnnotationStyle::Underline, text!(common::underline), "underline"),
            (AnnotationStyle::Squiggly, text!(common::squiggly), "squiggly"),
            (AnnotationStyle::Strikethrough, text!(common::strike), "strike"),
        ]
        .map(|(style, label, suffix)| {
            let selected = current.style == style;
            components::settings_choice_button(SharedString::from(format!("{id_prefix}-{suffix}")), label, None, selected, theme).on_click(cx.listener(move |editor, _, _, cx| {
                editor.annotation.style = style.clone();
                editor.edited(cx);
            }))
        });
        let styles = components::settings_choices("reader-annotation-style-row", styles, theme).flex_none().debug_selector(|| "reader-annotation-style-row".into());
        // E-ink paints every annotation in one colour.
        let palette: &'static [(&str, u32)] = if cfg!(feature = "kobo") { &[] } else { &components::READER_ANNOTATION_COLORS };
        let swatches = palette.iter().map(|&(name, color)| {
            components::reader_annotation_color_swatch(SharedString::from(format!("{id_prefix}-{}", name.to_lowercase())), color, name, current.color == color, theme).on_click(cx.listener(move |editor, _, _, cx| {
                editor.annotation.color = color;
                editor.edited(cx);
            }))
        });
        let swatches = (!palette.is_empty()).then(|| components::settings_choices(SharedString::from(format!("{id_prefix}-colors")), swatches.collect::<Vec<_>>(), theme));
        let delete = components::delete_icon_button(SharedString::from(format!("{id_prefix}-delete")), text!(common::delete_annotation), theme).debug_selector(|| "reader-annotation-editor-delete".into()).on_click(cx.listener(|editor, _, _, cx| {
            cx.stop_propagation();
            editor.finish(Completion::Delete, cx);
        }));
        let colors = components::reader_annotation_color_row(swatches, delete).debug_selector(|| "reader-annotation-color-row".into());
        components::column(components::SPACE_SM).w_full().flex_none().child(styles).child(colors).into_any_element()
    }
}
