//! What the reader has annotated in a book.
//!
//! The library owns the annotations; this is its latest snapshot for the open
//! book. Changes are written to the library and come back through the reload
//! its change notice triggers, so the snapshot never holds unsaved state.
use ui_text::text;

use std::collections::{BTreeMap, HashSet};

use book_model::{AnnotationAnchor, AnnotationKind, AnnotationRecurrence, AnnotationStyle, ReadProgress, RecurringScope};
use content_address::BookId;
use gpui::{Context, Task, Window};
use library_backend::{Annotation, LibraryClient, LibraryUpdate};
use library_model::RecurringAnnotation;

use super::recurring::RecurringMatcher;
use super::scopes::{EditorBook, RecurringEditorContext};
use crate::shell::reader::ReaderView;

pub(crate) struct AnnotationSession {
    /// This book's annotations and other books' recurring ones that reach it.
    annotations: BTreeMap<BookId, Vec<Annotation>>,
    bookmarks: Vec<Annotation>,
    /// Annotations stored in the PDF file, which the library never holds.
    embedded: Vec<Annotation>,
    book: BookId,
    book_titles: BTreeMap<BookId, String>,
    recurring: RecurringMatcher,
    library: LibraryClient,
    load_generation: u64,
    /// Bumped whenever the lists are replaced, so page matches know to rerun.
    pub(crate) revision: u64,
    _updates: Option<Task<()>>,
}

impl AnnotationSession {
    pub(crate) fn library(&self) -> LibraryClient {
        self.library.clone()
    }

    pub(crate) fn new(library: LibraryClient, book: BookId) -> Self {
        Self { annotations: BTreeMap::new(), bookmarks: Vec::new(), embedded: Vec::new(), book, book_titles: BTreeMap::new(), recurring: RecurringMatcher::default(), library, load_generation: 0, revision: 0, _updates: None }
    }

    /// Only the newest load applies. It started after the change notice of
    /// every write it has to show, so an older load never overwrites it.
    pub(crate) fn reload(&mut self, pdf: bool, cx: &Context<ReaderView>) {
        self.load_generation = self.load_generation.wrapping_add(1);
        let generation = self.load_generation;
        let library = self.library.clone();
        let book = self.book;
        cx.spawn(async move |this, cx| {
            let result = library.reader_annotations(book).await;
            let _ = this.update(cx, |reader, cx| match result {
                Ok((annotations, inherited)) => {
                    let session = &mut reader.annotations.session;
                    if session.load_generation != generation {
                        return;
                    }
                    session.apply(annotations.into_iter().filter(|annotation| !pdf || annotation.anchor.pdf_anchor().is_some()), inherited);
                    reader.project_annotations(false, cx);
                    cx.notify();
                }
                Err(error) => log::error!("failed to load reader annotations: {error}"),
            });
        })
        .detach();
    }

    /// Subscribe before the initial snapshot so opening cannot miss an edit.
    /// A move, cloud storage change, account switch or removal closes the
    /// library; the reader then closes too instead of saving into nothing.
    pub(crate) fn watch_updates(&mut self, window: &Window, cx: &Context<ReaderView>) {
        let updates = self.library.updates().ok();
        self._updates = Some(cx.spawn_in(window, async move |this, cx| {
            // Load even when the update subscription is unavailable.
            if this.update(cx, ReaderView::load_reader_state).is_err() {
                return;
            }
            let Some(updates) = updates else { return };
            while let Ok(update) = updates.recv().await {
                // Structural changes can alter inherited notes or arrive from sync.
                let relevant = |update| matches!(update, LibraryUpdate::Annotations | LibraryUpdate::Contents);
                let mut refresh = relevant(update);
                while let Ok(update) = updates.try_recv() {
                    refresh |= relevant(update);
                }
                if refresh && this.update(cx, ReaderView::load_reader_state).is_err() {
                    return;
                }
            }
            let _ = this.update_in(cx, |reader, window, cx| reader.close_reader(window, cx));
        }));
    }

    fn apply(&mut self, annotations: impl Iterator<Item = Annotation>, inherited: Vec<RecurringAnnotation>) {
        self.book_titles = inherited.iter().map(|item| (item.annotation.book_id, item.book_title.clone())).collect();
        self.annotations.clear();
        self.bookmarks.clear();
        for annotation in annotations.chain(inherited.into_iter().map(|item| item.annotation)).chain(self.embedded.iter().cloned()) {
            if annotation.is_bookmark() {
                self.bookmarks.push(annotation);
            } else {
                self.annotations.entry(annotation.book_id).or_default().push(annotation);
            }
        }
        self.recurring.update(recurring_annotations(self.annotations.values().flatten()));
        self.revision += 1;
    }

    pub(crate) fn set_embedded(&mut self, embedded: Vec<Annotation>) {
        let annotations = self.annotations.entry(self.book).or_default();
        annotations.retain(|annotation| !annotation.is_external_pdf_annotation());
        annotations.extend(embedded.iter().cloned());
        self.embedded = embedded;
        self.recurring.update(recurring_annotations(self.annotations.values().flatten()));
        self.revision += 1;
    }

    pub(crate) fn annotations(&self) -> &[Annotation] {
        self.annotations.get(&self.book).map(Vec::as_slice).unwrap_or_default()
    }

    pub(crate) fn bookmarks(&self) -> &[Annotation] {
        &self.bookmarks
    }

    pub(crate) fn annotation(&self, id: &str) -> Option<&Annotation> {
        self.annotations.values().flatten().chain(&self.bookmarks).find(|annotation| annotation.id == id)
    }

    pub(crate) fn save(&self, annotation: Annotation, what: &'static str) {
        self.library.save(what, self.library.upsert_annotation(annotation));
    }

    pub(crate) fn delete(&self, id: String, what: &'static str) {
        self.library.save(what, self.library.delete_annotation(id, now_millis() as i64));
    }

    pub(crate) fn recurring_annotations(&self) -> impl Iterator<Item = &Annotation> {
        recurring_annotations(self.annotations.values().flatten())
    }

    pub(crate) fn recurring(&self) -> &RecurringMatcher {
        &self.recurring
    }

    pub(crate) fn editor_context(&self, matching_ids: &HashSet<&str>, local_ids: &HashSet<&str>, chapter_available: bool, selected: &Annotation) -> RecurringEditorContext {
        build_editor_context(self.book, matching_ids, local_ids, chapter_available, Some(selected), &self.annotations, &self.book_titles)
    }
}

fn recurring_annotations<'a>(annotations: impl Iterator<Item = &'a Annotation> + Clone) -> impl Iterator<Item = &'a Annotation> + Clone {
    annotations.filter(|annotation| annotation.recurring_scope().is_some() && !annotation.deleted)
}

fn build_editor_context(
    book: BookId, matching_ids: &HashSet<&str>, local_ids: &HashSet<&str>, chapter_available: bool, selected: Option<&Annotation>, annotations: &BTreeMap<BookId, Vec<Annotation>>, titles: &BTreeMap<BookId, String>,
) -> RecurringEditorContext {
    let mut books = Vec::new();
    for (&origin, notes) in annotations {
        let notes = notes
            .iter()
            .filter(|note| if origin == book { local_ids.contains(note.id.as_str()) } else { note.recurring_scope() == Some(RecurringScope::Library) && (matching_ids.contains(note.id.as_str()) || local_ids.contains(note.id.as_str())) })
            .cloned()
            .collect::<Vec<_>>();
        if !notes.is_empty() {
            let title = if origin == book { text!(reader::this_book).into() } else { titles.get(&origin).cloned().unwrap_or_default() };
            books.push(EditorBook { id: origin, title, annotations: notes });
        }
    }
    books.sort_by(|a, b| (a.id != book, &a.title, a.id).cmp(&(b.id != book, &b.title, b.id)));
    RecurringEditorContext { books, chapter_available, scope_editable: selected.is_some_and(|annotation| annotation.book_id == book) }
}

/// A note's scope is fixed when it is created.
pub(crate) fn new_annotation(book: BookId, anchor: AnnotationAnchor, exact_text: String, scope: Option<RecurringScope>, toc_ordinal: Option<i64>, progress: f32) -> Annotation {
    let now = now_millis();
    Annotation {
        kind: book_model::AnnotationKind::Passage,
        source: book_model::AnnotationSource::User,
        recurrence: scope.map(AnnotationRecurrence::new),
        id: uuid::Uuid::new_v4().to_string(),
        book_id: book,
        anchor,
        exact_text,
        style: AnnotationStyle::Highlight,
        color: ui_components::READER_ANNOTATION_DEFAULT_COLOR,
        note: String::new(),
        created_at: now,
        toc_ordinal,
        progress: ReadProgress::new(progress).ok(),
        modified_at: now,
        deleted: false,
    }
}

pub(crate) fn new_bookmark(book: BookId, anchor: AnnotationAnchor, toc_ordinal: usize, progress: f32) -> Annotation {
    let mut bookmark = new_annotation(book, anchor, String::new(), None, Some(toc_ordinal as i64), progress);
    bookmark.kind = AnnotationKind::Bookmark { name: String::new() };
    bookmark.color = 0;
    bookmark
}

pub(crate) fn now_millis() -> u64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|duration| duration.as_millis().min(i64::MAX as u128) as u64).unwrap_or(0)
}

#[cfg(test)]
mod recurring_tests {
    use super::*;
    use book_model::AnnotationAnchor;

    fn annotation(id: &str, book: BookId, scope: Option<RecurringScope>, text: &str) -> Annotation {
        Annotation {
            kind: book_model::AnnotationKind::Passage,
            source: book_model::AnnotationSource::User,
            recurrence: scope.map(book_model::AnnotationRecurrence::new),
            id: id.into(),
            book_id: book,
            anchor: AnnotationAnchor::epub_cfi("epubcfi(/6/2!/4/2/1:0)"),
            exact_text: text.into(),
            note: format!("Note {id}"),
            style: AnnotationStyle::Highlight,
            color: 0xffcc00,
            created_at: 1,
            toc_ordinal: Some(0),
            progress: Some(book_model::ReadProgress::new(1.0).unwrap()),
            modified_at: 2,
            deleted: false,
        }
    }

    #[test]
    fn recurring_editor_groups_only_explicit_matching_origin_books() {
        let current = BookId::from_bytes([1; 32]);
        let source = BookId::from_bytes([2; 32]);
        let unrelated = BookId::from_bytes([3; 32]);
        let local = vec![annotation("local", current, None, "Elizabeth"), annotation("elsewhere", current, None, "Elizabeth")];
        let inherited = vec![
            RecurringAnnotation { annotation: annotation("source-one", source, Some(RecurringScope::Library), "Elizabeth"), book_title: "Source book".into() },
            RecurringAnnotation { annotation: annotation("source-two", source, Some(RecurringScope::Library), "ELIZABETH"), book_title: "Source book".into() },
            RecurringAnnotation { annotation: annotation("unrelated", unrelated, Some(RecurringScope::Library), "Darcy"), book_title: "Unrelated".into() },
            RecurringAnnotation { annotation: annotation("private", unrelated, Some(RecurringScope::Book), "Elizabeth"), book_title: "Private".into() },
        ];
        let mut annotations = BTreeMap::<BookId, Vec<Annotation>>::new();
        for note in local.iter().chain(inherited.iter().map(|item| &item.annotation)) {
            annotations.entry(note.book_id).or_default().push(note.clone());
        }
        let titles = inherited.iter().map(|item| (item.annotation.book_id, item.book_title.clone())).collect();
        let mut matcher = RecurringMatcher::default();
        matcher.update(recurring_annotations(annotations.values().flatten()));
        let context = build_editor_context(current, &matcher.matching_ids("Elizabeth").collect(), &HashSet::from(["local"]), true, Some(&local[0]), &annotations, &titles);
        assert!(context.scope_editable);
        assert_eq!(context.books.len(), 2);
        assert_eq!(context.books[0].id, current);
        assert_eq!(context.books[0].annotations.len(), 1, "another explicit passage in this book is not the selected passage");
        assert_eq!(context.books[1].id, source);
        assert_eq!(context.books[1].annotations.len(), 2);
        let context = build_editor_context(current, &matcher.matching_ids("Elizabeth").collect(), &HashSet::new(), true, Some(&inherited[0].annotation), &annotations, &titles);
        assert!(!context.scope_editable);
        assert_eq!(context.books.len(), 1, "inherited appearances don't create a source entry for this book");
        assert_eq!(context.books[0].id, source);
        let context = build_editor_context(current, &matcher.matching_ids("Elizabethan").collect(), &HashSet::new(), true, None, &annotations, &titles);
        assert!(context.books.is_empty(), "partial words don't match");
    }

    #[test]
    fn recurring_index_reuses_patterns_and_tracks_membership_text_and_deletion() {
        let book = BookId::from_bytes([1; 32]);
        let mut annotations = vec![annotation("one", book, Some(RecurringScope::Book), "Elizabeth"), annotation("two", book, Some(RecurringScope::Library), "ELIZABETH")];
        let mut matcher = RecurringMatcher::default();
        assert!(matcher.update(recurring_annotations(annotations.iter())));
        assert_eq!(matcher.matching_ids("Elizabeth").collect::<Vec<_>>(), ["one", "two"], "duplicate phrases retain every explicit source");
        assert!(!matcher.update(recurring_annotations(annotations.iter())));
        assert!(!matcher.update(annotations.iter().rev()), "backend reordering does not change the compiled phrases");
        annotations[0].note = "Updated note".into();
        annotations[0].color = 0x112233;
        annotations[0].recurrence = Some(AnnotationRecurrence::new(RecurringScope::Chapter));
        assert!(!matcher.update(recurring_annotations(annotations.iter())), "scope and formatting use current annotations without recompiling text");
        annotations[0].exact_text = "Darcy".into();
        assert!(matcher.update(recurring_annotations(annotations.iter())));
        assert_eq!(matcher.matching_ids("Elizabeth").collect::<Vec<_>>(), ["two"]);
        annotations[1].deleted = true;
        assert!(matcher.update(recurring_annotations(annotations.iter())));
        assert!(matcher.matches("Elizabeth").is_empty());
        annotations[0].recurrence = None;
        assert!(matcher.update(recurring_annotations(annotations.iter())));
        assert!(matcher.matches("Darcy").is_empty());
    }
}
