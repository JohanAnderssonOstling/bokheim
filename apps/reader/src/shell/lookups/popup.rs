//! Lookup popup lifecycle shared by text renderers.

use super::dictionary::{Closed, DictionaryPopup, SelectElement};
use crate::shell::reader::{Document, ReaderView};
use dictionary::can_lookup;
use gpui::{AppContext, Bounds, Context, Focusable, Pixels, Window};
use reader_lookups::WikipediaArticle;

pub(crate) struct SelectedText {
    pub(crate) text: String,
    pub(crate) anchor: Option<Bounds<Pixels>>,
}

/// Renderers own text positions and geometry; the shell owns popup interaction.
impl ReaderView {
    pub(crate) fn open_selection_popup(&mut self, translate: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selection) = self.selected_text(cx) else { return };
        if !translate && !can_lookup(&selection.text) {
            return;
        }
        let mut languages = Vec::new();
        if let Document::Epub(document) = &self.document {
            languages = document.book.languages().to_vec();
            if let Some(language) = document.renderer.read(cx).selection_language().filter(|language| reader_lookups::parse_language_tag(language).is_some()) {
                languages.retain(|tag| !tag.eq_ignore_ascii_case(language));
                languages.insert(0, language.to_owned());
            }
        }
        self.dismiss_context_actions(cx);
        self.close_annotation_editor(cx);
        let within_document = matches!(&self.document, Document::Epub(document) if document.document_history.is_some());
        let popup = cx.new(|cx| {
            let popup = if translate { DictionaryPopup::translate(self.locator.book_id(), selection.text, languages, selection.anchor, window, cx) } else { DictionaryPopup::new(selection.text, languages, selection.anchor, window, cx) };
            popup.with_reader(self.library.clone(), self.locator.clone(), within_document)
        });
        cx.subscribe_in(&popup, window, |this, _, _: &Closed, window, cx| this.dismiss_lookup(window, cx)).detach();
        cx.subscribe_in(&popup, window, |this, _, article: &WikipediaArticle, window, cx| {
            this.dismiss_lookup(window, cx);
            this.open_lookup_article(&article.url, cx);
        })
        .detach();
        cx.subscribe_in(&popup, window, |this, popup, event: &SelectElement, window, cx| {
            let expanded = match &this.document {
                Document::Epub(document) => document.renderer.update(cx, |view, cx| view.select_element_at(event.position, cx)),
                Document::Pdf(document) => document.update(cx, |pdf, cx| pdf.select_containing_paragraph(cx)),
                Document::Comic(_) => false,
            };
            // PDF painting later publishes PassageBoundsChanged with the new geometry.
            let Some(selection) = expanded.then(|| this.selected_text(cx)).flatten() else { return };
            if !can_lookup(&selection.text) {
                this.dictionary = None;
                this.focus_handle(cx).focus(window, cx);
                cx.notify();
                return;
            }
            popup.update(cx, |popup, cx| popup.show_selection(selection.text, selection.anchor, cx));
        })
        .detach();
        self.dictionary = Some(popup);
        cx.notify();
    }

    pub(crate) fn back_from_lookup(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(popup) = self.dictionary.clone() else { return false };
        let reader = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            if !popup.update(cx, |popup, cx| popup.native_back(window, cx)) {
                let _ = reader.update(cx, |reader, cx| {
                    if reader.dictionary.as_ref().is_some_and(|current| current.entity_id() == popup.entity_id()) {
                        reader.dismiss_lookup(window, cx);
                    }
                });
            }
        });
        true
    }

    pub(crate) fn dismiss_lookup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dictionary = None;
        self.dismiss_selection(cx);
        self.focus_handle(cx).focus(window, cx);
        cx.notify();
    }
}
