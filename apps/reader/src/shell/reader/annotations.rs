//! Annotation workflows shared by document readers.
use super::{Document, ReaderView};
use crate::epub::render::annotation_projection as epub_annotations;
use crate::pdf::render::annotation_projection as pdf_annotations;
use crate::settings::SidebarTab;
use crate::shell::annotations::controller::{EditorSelection, Passage};
use crate::shell::annotations::editor;
use crate::shell::annotations::projection;
use crate::shell::annotations::session::{new_annotation, new_bookmark};
use crate::shell::chrome;
use crate::shell::sidebar::chapter_groups::{ChapterBranch, ChapterGroups};
use annotation_editor::{AnnotationEditor, Completion, EditorEvent};
use book_model::{AnnotationAnchor, PdfAnnotationAnchor, NormalizedRect, RecurringScope, layout_fraction_progress, page_progress};
use gpui::{AnyElement, App, Bounds, Context, Entity, Size, Window, px};
use library_backend::Annotation;
use skrift_column_paginator::RendererCommand;
use std::collections::{BTreeMap, HashMap};
use ui_components as components;
use ui_text::text;

impl ReaderView {
    pub(crate) fn load_reader_state(&mut self, cx: &mut Context<Self>) {
        if !self.document.is_durable() {
            return;
        }
        self.annotations.session.reload(matches!(self.document, Document::Pdf(_)), cx);
    }

    pub(crate) fn project_annotations(&mut self, force: bool, cx: &mut Context<Self>) {
        let session = &self.annotations.session;
        match self.document {
            Document::Comic(_) => return,
            Document::Epub(_) => {
                let document = self.document.epub();
                let renderer = document.renderer.read(cx);
                let page = renderer.visible_page_key();
                let signature = session.recurring_annotations().map(|annotation| (annotation.id.clone(), annotation.book_id, annotation.anchor.clone(), annotation.exact_text.clone())).collect::<Vec<_>>();
                if force || self.annotations.recurring_page.page != page || self.annotations.recurring_page.matched_annotations != signature {
                    self.annotations.recurring_page.page = page;
                    self.annotations.recurring_page.matched_annotations = signature;
                    self.annotations.occurrences = if self.annotations.recurring_page.matched_annotations.is_empty() {
                        Vec::new()
                    } else if let Some(patterns) = session.recurring().patterns() {
                        let document_index = renderer.reading_document().unwrap_or_default();
                        let annotations = session.recurring_annotations().map(|annotation| (annotation.id.as_str(), annotation)).collect::<HashMap<_, _>>();
                        let matches = renderer.match_visible_text(patterns);
                        epub_annotations::matched_page_occurrences(
                            matches.iter().filter_map(|found| {
                                let id = session.recurring().annotation_id(found.pattern)?;
                                Some((*annotations.get(id)?, found))
                            }),
                            self.locator.book_id(),
                            &document.book,
                            &self.toc,
                            document_index,
                        )
                    } else {
                        Vec::new()
                    };
                }
                let overlays = projection::project(&self.annotations, |annotation, id, passage| epub_annotations::overlay(annotation, id, passage, &document.book));
                document.renderer.update(cx, |renderer, cx| renderer.apply(RendererCommand::SetAnnotations(overlays), cx));
            }
            Document::Pdf(_) => {
                let document = self.document.pdf();
                self.annotations.occurrences = if session.recurring_annotations().next().is_none() {
                    Vec::new()
                } else {
                    document
                        .read(cx)
                        .annotation_text_layers()
                        .flat_map(|(page, characters)| {
                            let characters = characters.collect::<Vec<_>>();
                            let text = characters.iter().map(|(character, _)| *character).collect::<String>();
                            pdf_annotations::matched_page_occurrences(session.recurring().matching_annotations(&text, session.recurring_annotations()), self.locator.book_id(), page, &characters, |page| self.toc.chapter_at(page))
                        })
                        .collect()
                };
                let overlays = projection::project(&self.annotations, pdf_annotations::overlay);
                document.update(cx, |pdf, cx| pdf.set_annotations(overlays, cx));
            }
        }
        self.sync_active_annotation(cx);
    }

    fn annotation_location(&self, anchor: &AnnotationAnchor, cx: &App) -> (Option<i64>, f32) {
        match &self.document {
            Document::Comic(_) => (None, 0.0),
            Document::Epub(document) => {
                (document.book.annotation_cfi(anchor).and_then(|cfi| self.toc.ordinal_for_cfi(&cfi)).or_else(|| self.toc.ordinal_of_active()).map(|ordinal| ordinal as i64), layout_fraction_progress(document.progress_fraction()))
            }
            Document::Pdf(document) => {
                let page = anchor.pdf_anchor().map_or(0, |anchor| anchor.page_index as usize);
                (self.toc.ordinal_at(page).map(|ordinal| ordinal as i64), page_progress(page, document.read(cx).page_count()))
            }
        }
    }

    pub(crate) fn create_annotations(&mut self, passages: Vec<Passage>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.document.is_durable() || passages.is_empty() || matches!(self.document, Document::Comic(_)) {
            return;
        }
        let editor_passage = passages.first().cloned();
        let mut selected = None;
        // Retain selection order across PDF pages; EPUB passages append as before.
        for passage in passages.into_iter().rev() {
            let (ordinal, progress) = self.annotation_location(&passage.anchor, cx);
            let annotation = new_annotation(self.locator.book_id(), passage.anchor, passage.text, ordinal, progress);
            selected = Some(annotation.id.clone());
            self.annotations.session.insert(annotation, matches!(self.document, Document::Pdf(_)), "save reader annotation");
        }
        if let Some(id) = selected {
            self.annotations.editor = editor_passage.map(|passage| EditorSelection { overlay: id.clone(), passage: Some(passage) });
            self.annotations.select(id, window, cx);
        }
        self.project_annotations(false, cx);
        cx.notify();
    }

    pub(crate) fn select_annotation(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let passage = self.annotations.session.annotation(&id).filter(|annotation| annotation.book_id == self.locator.book_id()).and_then(|annotation| {
            let anchor = match &self.document {
                Document::Comic(_) => return None,
                Document::Epub(document) => document.book.annotation_anchor(document.book.annotation_cfi(&annotation.anchor)?),
                Document::Pdf(_) => AnnotationAnchor::Pdf(annotation.anchor.pdf_anchor()?.clone()),
            };
            Some(Passage { anchor, text: annotation.exact_text.clone() })
        });
        let id = self.annotations.resolve_selection(id, passage);
        if matches!(self.document, Document::Pdf(_))
            && let Some(annotation) = self.annotations.session.annotation(&id).filter(|annotation| annotation.is_external_pdf_annotation()).cloned()
        {
            self.annotations.save(cx);
            self.close_annotation_editor(cx);
            let _ = self.navigate_annotation_anchor(&annotation.anchor, cx);
            cx.notify();
            return;
        }
        self.annotations.select(id, window, cx);
        self.project_annotations(false, cx);
        cx.notify();
    }

    pub(crate) fn annotation_editor_event(&mut self, editor: &Entity<AnnotationEditor>, event: &EditorEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.annotations.editing.as_ref().is_some_and(|active| active.entity_id() == editor.entity_id()) {
            return;
        }
        match event {
            EditorEvent::Changed(annotation) => {
                self.annotations.session.edited(annotation.clone());
                self.project_annotations(false, cx);
            }
            EditorEvent::Deleted(id) => {
                let anchor = self.annotations.editor.as_ref().map(|editor| editor.overlay.as_str()).unwrap_or(id);
                let next = self.preferred_annotation_overlay(anchor, Some(id), cx);
                let popup_anchor = self.annotations.anchor;
                self.annotations.session.removed(id);
                self.project_annotations(false, cx);
                if let Some(next) = next {
                    self.annotations.anchor = popup_anchor;
                    self.select_annotation(next, window, cx);
                } else {
                    self.close_annotation_editor(cx);
                    self.focus_document(window, cx);
                }
            }
            EditorEvent::Closed { .. } => {
                self.close_annotation_editor(cx);
                self.focus_document(window, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn close_annotation_editor(&mut self, cx: &mut Context<Self>) {
        if self.annotations.close(cx) {
            self.sync_active_annotation(cx);
            cx.notify();
        }
    }

    pub(crate) fn delete_annotation(&mut self, id: String, cx: &mut Context<Self>) {
        let annotation = self.annotations.session.annotation(&id);
        if annotation.is_some_and(Annotation::is_external_pdf_annotation) {
            return;
        }
        let bookmark = annotation.is_some_and(Annotation::is_bookmark);
        let closed = self.annotations.session.delete(id, "delete reader annotation");
        self.annotations.anchor = None;
        if !bookmark {
            self.project_annotations(false, cx);
        } else if closed {
            self.sync_active_annotation(cx);
        }
        cx.notify();
    }

    pub(crate) fn preferred_annotation_overlay(&self, anchor: &str, exclude: Option<&str>, cx: &App) -> Option<String> {
        self.annotations.preferred_overlay(anchor, exclude, self.overlapping_annotation_ids(anchor, cx))
    }

    pub(crate) fn render_annotation_popup(&self, sidebar_visible: bool, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let annotation = self.annotations.session.selected()?;
        let (bounds, columns, chapter_available) = match &self.document {
            Document::Comic(_) => return None,
            Document::Epub(document) => {
                let view = document.renderer.read(cx);
                let bounds = view.annotation_bounds(self.annotations.editor.as_ref().map(|editor| editor.overlay.as_str()).unwrap_or(&annotation.id)).or_else(|| view.selection_bounds());
                let columns = view.layout_geometry().map_or(1, |geometry| usize::from(geometry.column_count));
                (bounds, columns, self.annotations.editor.as_ref().and_then(|editor| editor.passage.as_ref()).map_or(!annotation.exact_text.trim().is_empty(), |passage| !passage.text.trim().is_empty()))
            }
            Document::Pdf(document) => (document.read(cx).passage_bounds(), document.read(cx).visible_page_count(), self.toc.has_entries()),
        };
        let entity = cx.entity();
        let theme = components::browser_theme(cx);
        if annotation.is_bookmark() {
            let passage = bounds.or_else(|| self.annotations.anchor.map(|point| Bounds::new(point, Size::default())));
            let viewport = window.input_viewport().size;
            let mobile = components::uses_mobile_reader_controls(window);
            #[cfg(all(any(feature = "native-tts", target_arch = "wasm32"), not(feature = "kobo")))]
            let dock_height = if mobile && self.controls.narration_dock_open { components::player_dock_height_px(window) } else { 0.0 };
            #[cfg(not(all(any(feature = "native-tts", target_arch = "wasm32"), not(feature = "kobo"))))]
            let dock_height = 0.0;
            let mut insets = window.insets().effective();
            insets.bottom = (insets.bottom - px(dock_height)).max(px(0.0));
            let geometry = editor::geometry(
                passage,
                f32::from(viewport.width),
                f32::from(viewport.height) - dock_height,
                chrome::sidebar_width(sidebar_visible, window, cx),
                if mobile { 0.0 } else { components::reader_toolbar_size_px(window) },
                columns.max(1),
                insets,
                f32::from(window.rem_size()) * components::ANNOTATION_EDITOR_WIDTH_REM,
            );
            return Some(editor::bookmark_editor(&entity, geometry, &self.annotations.input, theme, cx, Self::save_bookmark, Self::dismiss_annotation_editor));
        }
        let extra = (!annotation.is_external_pdf_annotation()).then(|| {
            let context = self.annotations.editor_context(annotation, self.editor_overlay_ids(cx), chapter_available, |passage, candidate, matching| match &self.document {
                Document::Comic(_) => false,
                Document::Epub(document) => epub_annotations::editor_applies(candidate, self.locator.book_id(), &document.book, &self.toc, passage, matching),
                Document::Pdf(_) => pdf_annotations::editor_applies(candidate, self.locator.book_id(), |page| self.toc.chapter_at(page), passage, matching),
            });
            crate::shell::annotations::scopes::controls(annotation, context, &entity, theme)
        });
        let editing = self.annotations.editing.as_ref()?;
        Some(annotation_editor::editor_overlay(editing, extra, window, cx))
    }

    pub(crate) fn editor_overlay_ids(&self, cx: &App) -> Vec<String> {
        let Some(anchor) = self.annotations.editor.as_ref().map(|editor| editor.overlay.as_str()).or(self.annotations.session.selected_id()) else { return Vec::new() };
        self.overlapping_annotation_ids(anchor, cx)
    }

    fn overlapping_annotation_ids(&self, anchor: &str, cx: &App) -> Vec<String> {
        match &self.document {
            Document::Comic(_) => Vec::new(),
            Document::Epub(document) => document.renderer.read(cx).overlapping_annotation_ids(anchor),
            Document::Pdf(document) => document.read(cx).overlapping_annotation_ids(anchor),
        }
    }

    pub(crate) fn sync_active_annotation(&self, cx: &mut Context<Self>) {
        let active = self.annotations.active_overlay(&self.editor_overlay_ids(cx));
        match &self.document {
            Document::Comic(_) => {}
            Document::Epub(document) => document.renderer.update(cx, |view, cx| view.apply(RendererCommand::SetActiveAnnotation(active), cx)),
            Document::Pdf(document) => document.update(cx, |pdf, cx| pdf.set_active_annotation(active, cx)),
        }
    }

    pub(crate) fn annotation_data(&self, tab: SidebarTab) -> (&[Annotation], Option<&str>) {
        let session = &self.annotations.session;
        let annotations = match tab {
            SidebarTab::Notes => session.annotations(),
            SidebarTab::Bookmarks => session.bookmarks(),
            _ => unreachable!("Only Notes and Bookmarks contain annotations"),
        };
        (annotations, session.selected_id())
    }
    pub(crate) fn annotation_groups(&self, tab: SidebarTab) -> ChapterGroups {
        let (annotations, _) = self.annotation_data(tab);
        match &self.document {
            Document::Comic(_) => ChapterGroups::default(),
            Document::Epub(document) => self.toc.epub_chapter_groups(annotations.iter().map(|annotation| {
                let origin = annotation.toc_ordinal.and_then(|ordinal| usize::try_from(ordinal).ok());
                if annotation.recurring_scope() == Some(RecurringScope::Chapter) { document.book.annotation_cfi(&annotation.anchor).and_then(|cfi| self.toc.chapter_for_cfi(&cfi)).or(origin) } else { origin }
            })),
            Document::Pdf(_) => {
                let mut groups = self.toc.chapter_groups(annotations.iter().map(|annotation| {
                    if annotation.is_bookmark() {
                        annotation.toc_ordinal.and_then(|ordinal| usize::try_from(ordinal).ok())
                    } else {
                        let page = annotation.anchor.pdf_anchor()?.page_index as usize;
                        self.toc.ordinal_at(if annotation.recurring_scope() == Some(RecurringScope::Chapter) { self.toc.chapter_at(page) } else { page })
                    }
                }));
                // Keep page headings for locations outside the publisher outline.
                // IDs follow all publisher ordinals and stay stable across filters.
                let page_id = book_content::toc_entries(&self.toc.toc.entries).count();
                let mut pages = BTreeMap::<usize, Vec<usize>>::new();
                groups.other.retain(|&index| {
                    let Some(anchor) = annotations[index].anchor.pdf_anchor() else { return true };
                    pages.entry(anchor.page_index as usize).or_default().push(index);
                    false
                });
                groups.branches.extend(pages.into_iter().map(|(page, items)| ChapterBranch { id: page_id + page, title: format!(text!(reader::page), page + 1), items, children: Vec::new() }));
                groups
            }
        }
    }
    pub(crate) fn create_bookmark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.document.is_durable() || !self.toc.loaded {
            return;
        }
        let (anchor, ordinal, progress) = match &self.document {
            Document::Comic(_) => return,
            Document::Epub(document) => {
                let renderer = &document.renderer;
                let Some(cfi) = renderer.read(cx).current_cfi() else { return };
                (document.book.annotation_anchor(cfi.clone()), self.toc.ordinal_for_cfi(&cfi).unwrap_or(0), layout_fraction_progress(document.progress_fraction()))
            }
            Document::Pdf(document) => {
                if document.read(cx).page_count() == 0 {
                    return;
                }
                let position = document.read(cx).source_position();
                let page = position.page_index();
                let anchor = AnnotationAnchor::Pdf(PdfAnnotationAnchor::new(page as u32, vec![NormalizedRect::new(0.0, position.page_y(), 0.0, 0.0)]));
                (anchor, self.toc.bookmark_ordinal_at(page), page_progress(page, document.read(cx).page_count()))
            }
        };
        self.close_annotation_editor(cx);
        let bookmark = new_bookmark(self.locator.book_id(), anchor, ordinal, progress);
        let id = bookmark.id.clone();
        self.annotations.session.start_bookmark(bookmark);
        self.annotations.select(id, window, cx);
        if components::uses_mobile_reader_controls(window) {
            self.controls.set_sidebar_open(false, cx);
        }
        cx.notify();
    }
}

impl ReaderView {
    pub(crate) fn activate_sidebar_annotation(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(annotation) = self.annotations.session.annotation(id) else { return };
        let bookmark = annotation.is_bookmark();
        let anchor = annotation.anchor.clone();
        if !bookmark {
            self.annotations.anchor = None;
            self.select_annotation(id.to_owned(), window, cx);
        }
        let _ = self.navigate_annotation_anchor(&anchor, cx);
        if bookmark && components::uses_mobile_reader_controls(window) {
            self.hide_sidebar(window, cx);
        }
    }

    pub(crate) fn copy_sidebar_annotation(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(annotation) = self.annotations.session.annotation(id) else { return };
        let section = match &self.document {
            Document::Epub(_) => annotation.toc_ordinal.and_then(|ordinal| usize::try_from(ordinal).ok()).and_then(|ordinal| self.toc.title_for_ordinal(ordinal)),
            Document::Comic(_) => None,
            Document::Pdf(_) => annotation.anchor.pdf_anchor().and_then(|anchor| self.toc.chapter_title_at(anchor.page_index as usize)),
        };
        crate::shell::annotations::copy::copy_annotation(&self.locator, &self.title, section, annotation, cx);
    }

    pub(crate) fn select_sidebar_annotation(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.annotations.session.annotation(&id).is_some() {
            self.annotations.anchor = None;
            self.select_annotation(id, window, cx);
        }
    }
}

impl ReaderView {
    pub(crate) fn save_bookmark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.annotations.session.save_bookmark(&self.annotations.input.read(cx).value(), "save reader bookmark") {
            self.close_annotation_editor(cx);
            self.focus_document(window, cx);
        }
    }
}

impl ReaderView {
    pub(crate) fn select_annotation_scope(&mut self, scope: Option<RecurringScope>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(passage) = self.annotations.editor.as_ref().and_then(|editor| editor.passage.clone()).filter(|passage| !passage.text.trim().is_empty()) else { return };
        self.annotations.save(cx);
        let Some(selected) = self.annotations.session.selected().filter(|annotation| !annotation.is_bookmark() && !annotation.is_external_pdf_annotation()) else { return };
        let (ordinal, progress) = self.annotation_location(&passage.anchor, cx);
        let mut annotation = new_annotation(self.locator.book_id(), passage.anchor, passage.text, ordinal, progress);
        annotation.set_recurring_scope(scope);
        annotation.style = selected.style.clone();
        annotation.color = selected.color;
        let id = annotation.id.clone();
        self.annotations.session.insert(annotation, false, "create reader annotation for scope");
        self.annotations.select(id, window, cx);
        if matches!(self.document, Document::Pdf(_))
            && let Some(editor) = &mut self.annotations.editor
            && let Some(id) = self.annotations.session.selected_id()
        {
            editor.overlay = id.to_owned();
        }
        self.project_annotations(false, cx);
        cx.notify();
    }

    pub(crate) fn select_editor_annotation(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.annotations.select(id, window, cx);
        self.project_annotations(false, cx);
        cx.notify();
    }

    pub(crate) fn dismiss_annotation_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &self.annotations.editing {
            editor.update(cx, |editor, cx| editor.finish(Completion::Dismiss, window, cx));
        } else {
            self.close_annotation_editor(cx);
            self.focus_document(window, cx);
        }
    }
}
