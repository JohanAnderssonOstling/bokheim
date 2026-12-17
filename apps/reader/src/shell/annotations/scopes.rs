//! Scope and source-note choices for the reader.
use ui_components::normal_button;
use crate::shell::reader::ReaderView;
use book_model::{Annotation, BookId, RecurringScope};
use gpui::prelude::*;
use gpui::{AnyElement, Entity, SharedString, div, px, rems};
use gpui_component::Selectable;
use ui_components as components;
use ui_text::text;

pub struct EditorBook {
    pub id: BookId,
    pub title: String,
    pub annotations: Vec<Annotation>,
}

pub struct RecurringEditorContext {
    pub books: Vec<EditorBook>,
    pub chapter_available: bool,
    /// Whether the selected annotation belongs to the current book.
    pub scope_editable: bool,
}

/// Switch between independent notes at each scope, including their source books.
pub(crate) fn controls(current: &Annotation, context: RecurringEditorContext, target: &Entity<ReaderView>, theme: components::BrowserTheme) -> AnyElement {
    let mut extra = components::column(components::SPACE_SM).w_full().min_w_0();
    let scopes = [(None, text!(common::selection)), (Some(RecurringScope::Chapter), text!(audiobook::chapter)), (Some(RecurringScope::Book), text!(reader::book)), (Some(RecurringScope::Library), text!(common::library))];
    let mut buttons = Vec::new();
    for (index, (scope, label)) in
        scopes.into_iter().enumerate().filter(|(_, (scope, _))| *scope != Some(RecurringScope::Chapter) || context.chapter_available || context.books.iter().any(|book| book.annotations.iter().any(|note| note.recurring_scope() == *scope)))
    {
        let notes = context.books.iter().flat_map(|book| &book.annotations).filter(|note| note.recurring_scope() == scope).collect::<Vec<_>>();
        let selected = current.recurring_scope() == scope;
        let label = if notes.len() > 1 { format!("{label} · {}", notes.len()) } else { label.to_string() };
        let existing = notes.iter().find(|note| note.id == current.id).or_else(|| notes.first()).map(|note| note.id.clone());
        let target = target.clone();
        buttons.push(
            components::settings_choice_button(("annotation-scope", index), label, None, selected, theme)
                .whitespace_nowrap()
                .flex_basis(gpui::Length::Auto)
                .flex_shrink_0()
                .px(px(components::SPACE_XS))
                .when(!selected && !notes.is_empty(), |button| button.bg(theme.accent_wash).text_color(theme.text_accent).hover(|style| style.bg(theme.accent_wash_hover)))
                .on_click(move |_, window, cx| {
                    target.update(cx, |this, cx| {
                        if let Some(id) = &existing {
                            this.select_editor_annotation(id.clone(), window, cx);
                        } else {
                            this.select_annotation_scope(scope, window, cx);
                        }
                    })
                }),
        );
    }
    extra = extra.child(components::settings_choices("annotation-scopes", buttons, theme));
    let notes = context.books.iter().flat_map(|book| book.annotations.iter().map(move |note| (book, note))).filter(|(_, note)| note.recurring_scope() == current.recurring_scope()).collect::<Vec<_>>();
    if notes.len() > 1 || !context.scope_editable {
        let mut list = components::column(components::SPACE_XXS).w_full().min_w_0();
        for (book, note) in notes {
            let selected = current.id == note.id;
            let source = note.book_id != context.books.first().map_or(current.book_id, |book| book.id) || !context.scope_editable;
            let preview = note.note.split_whitespace().collect::<Vec<_>>().join(" ");
            let preview = if source && !preview.is_empty() {
                format!("{} · {preview}", book.title)
            } else if source {
                book.title.clone()
            } else {
                preview
            };
            let id = note.id.clone();
            let target = target.clone();
            let row = normal_button(SharedString::from(format!("annotation-note-{id}")))
                .selected(selected)
                .w_full()
                .h_auto()
                .min_h(rems(components::settings_control_size_rem()))
                .p(px(components::SPACE_SM))
                .border_1()
                .border_color(if selected { theme.rule } else { gpui::transparent_black() })
                .aria_label(format!("{} {preview}", note.exact_text))
                .child(
                    div().flex().items_start().gap(px(components::SPACE_SM)).w_full().min_w_0().child(div().flex_none().mt(px(4.0)).size(px(8.0)).rounded_full().bg(components::reader_annotation_color(note.color))).child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_left()
                            .text_size(rems(components::TEXT_SM))
                            .child(div().text_ellipsis().child(note.exact_text.clone()))
                            .when(!preview.is_empty(), |content| content.child(div().text_size(rems(components::TEXT_XS)).text_color(theme.text_muted).text_ellipsis().child(preview))),
                    ),
                )
                .on_click(move |_, window, cx| target.update(cx, |this, cx| this.select_editor_annotation(id.clone(), window, cx)));
            list = list.child(row);
        }
        extra = extra.child(list);
    }
    if !context.scope_editable {
        extra = extra.child(components::supporting_text(text!(common::library_recurring_note_edits_apply_everywhere), theme));
    }
    extra.into_any_element()
}
