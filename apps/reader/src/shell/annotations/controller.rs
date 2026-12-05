//! Annotation session coordination and transient editing state.

use crate::shell::reader::ReaderView;
use annotation_editor::{AnnotationEditor, EditorEvent};
use book_model::{AnnotationAnchor, PdfAnnotationAnchor};
use content_address::BookId;
use gpui::{App, AppContext, Context, Entity, Pixels, Point, Window};
use gpui_component::input::InputState;
use library_backend::Annotation;
use pdf_view_gpui::PdfSelectionSnapshot;
use skrift_column_paginator::FrameGeometryCacheKey;
use ui_text::text;

use super::recurring::{Occurrence, annotation_specificity};
use super::scopes::RecurringEditorContext;
use super::session::AnnotationSession;
use std::collections::HashSet;

/// A passage has a document anchor; its geometry is resolved by the renderer.
#[derive(Clone)]
pub(crate) struct Passage {
    pub(crate) anchor: AnnotationAnchor,
    pub(crate) text: String,
}

impl From<PdfSelectionSnapshot> for Passage {
    fn from(selection: PdfSelectionSnapshot) -> Self {
        let rects = selection.rects;
        Self { anchor: AnnotationAnchor::Pdf(PdfAnnotationAnchor::new(selection.page_index as u32, rects)), text: selection.text }
    }
}

#[derive(Default)]
pub(crate) struct PageMatches {
    pub(crate) page: Option<(usize, FrameGeometryCacheKey)>,
    pub(crate) matched_annotations: Vec<(String, BookId, AnnotationAnchor, String)>,
}

pub(crate) struct EditorSelection {
    pub(crate) overlay: String,
    pub(crate) passage: Option<Passage>,
}

/// One owner for the annotation session and the editor state around it.
pub(crate) struct AnnotationController {
    pub(crate) session: AnnotationSession,
    pub(crate) occurrences: Vec<Occurrence>,
    pub(crate) recurring_page: PageMatches,
    pub(crate) editor: Option<EditorSelection>,
    pub(crate) input: Entity<InputState>,
    pub(crate) editing: Option<Entity<AnnotationEditor>>,
    pub(crate) anchor: Option<Point<Pixels>>,
}

impl AnnotationController {
    pub(crate) fn new(session: AnnotationSession, input: Entity<InputState>) -> Self {
        Self { session, occurrences: Vec::new(), recurring_page: PageMatches::default(), editor: None, input, editing: None, anchor: None }
    }

    pub(crate) fn save(&mut self, cx: &mut App) {
        if let Some(editor) = &self.editing {
            let annotation = editor.update(cx, |editor, cx| {
                editor.save(cx);
                editor.draft.clone()
            });
            self.session.edited(annotation);
        }
    }

    pub(crate) fn select(&mut self, id: String, window: &mut Window, cx: &mut Context<ReaderView>) {
        self.save(cx);
        let annotation = self.session.annotation(&id).cloned();
        let note = self.session.select(id);
        self.editing = annotation.filter(|annotation| !annotation.is_bookmark() && !annotation.is_external_pdf_annotation()).map(|annotation| {
            let editor = cx.new(|cx| AnnotationEditor::new(self.session.library(), annotation, false, window, cx));
            cx.observe(&editor, |_, _, cx| cx.notify()).detach();
            cx.subscribe_in(&editor, window, |reader, editor, event: &EditorEvent, window, cx| reader.annotation_editor_event(editor, event, window, cx)).detach();
            editor
        });
        if self.session.selected().is_some_and(Annotation::is_bookmark) {
            self.input.update(cx, |input, cx| {
                input.set_placeholder(text!(reader::name_bookmark), window, cx);
                input.set_value(note, window, cx);
                input.focus(window, cx);
            });
        }
    }

    pub(crate) fn close(&mut self, cx: &mut App) -> bool {
        self.save(cx);
        let changed = self.session.clear_selection() || self.editing.is_some();
        self.editing = None;
        self.anchor = None;
        self.editor = None;
        changed
    }

    fn annotation_id<'a>(&'a self, overlay: &'a str) -> &'a str {
        self.occurrences.iter().find(|occurrence| occurrence.id == overlay).map_or(overlay, |occurrence| occurrence.annotation_id.as_str())
    }

    /// Keep the clicked passage when switching between overlapping notes.
    pub(crate) fn resolve_selection(&mut self, id: String, local_passage: Option<Passage>) -> String {
        let occurrence = self.occurrences.iter().find(|occurrence| occurrence.id == id);
        let selected = occurrence.map_or_else(|| id.clone(), |occurrence| occurrence.annotation_id.clone());
        self.editor = Some(EditorSelection { overlay: id, passage: occurrence.map(|occurrence| occurrence.passage.clone()).or(local_passage) });
        selected
    }

    pub(crate) fn preferred_overlay(&self, anchor: &str, exclude: Option<&str>, overlapping: Vec<String>) -> Option<String> {
        let style = self.session.annotation(exclude.unwrap_or(self.annotation_id(anchor))).map(|annotation| &annotation.style);
        overlapping
            .into_iter()
            .chain(std::iter::once(anchor.to_owned()))
            .filter_map(|overlay| {
                let id = self.annotation_id(&overlay);
                let annotation = self.session.annotation(id)?;
                if Some(id) == exclude || annotation.is_bookmark() || annotation.is_external_pdf_annotation() {
                    return None;
                }
                Some(((Some(&annotation.style) != style, annotation_specificity(annotation)), overlay))
            })
            .min_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)))
            .map(|(_, overlay)| overlay)
    }

    pub(crate) fn active_overlay(&self, overlapping: &[String]) -> Option<String> {
        let annotation = self.session.selected().filter(|annotation| !annotation.is_bookmark())?;
        Some(self.occurrences.iter().find(|occurrence| occurrence.annotation_id == annotation.id && overlapping.contains(&occurrence.id)).map_or_else(|| annotation.id.clone(), |occurrence| occurrence.id.clone()))
    }

    /// Shared candidate policy; document renderers decide whether a saved location or
    /// chapter scope applies to the passage being edited.
    pub(crate) fn editor_context(&self, annotation: &Annotation, overlapping: Vec<String>, chapter_available: bool, include: impl Fn(&Passage, &Annotation, bool) -> bool) -> RecurringEditorContext {
        let passage = self.editor.as_ref().and_then(|editor| editor.passage.as_ref());
        let text = passage.map_or(annotation.exact_text.as_str(), |passage| passage.text.as_str());
        let matching = self.session.recurring().matching_ids(text).collect::<HashSet<_>>();
        let mut local_ids = overlapping.iter().map(|id| self.annotation_id(id)).collect::<HashSet<_>>();
        for candidate in self.session.annotations() {
            if candidate.id == annotation.id || (!local_ids.contains(candidate.id.as_str()) && passage.is_some_and(|passage| include(passage, candidate, matching.contains(candidate.id.as_str())))) {
                local_ids.insert(candidate.id.as_str());
            }
        }
        self.session.editor_context(&matching, &local_ids, chapter_available)
    }
}
