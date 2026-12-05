//! What the reader has annotated in a book.
//!
//! The library owns the durable copy; this is the in-memory mirror kept in
//! step with it. Every reader that can annotate keeps the same mirror, so it
//! lives here rather than beside one of them. How a mark is anchored, and how
//! it becomes something painted over the page, is the reader's own business.

use ui_text::text;

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use book_model::{AnnotationAnchor, AnnotationStyle, AnnotationKind, ReadProgress, RecurringScope};
use content_address::BookId;
use gpui::{Context, Task};
use library_backend::{Annotation, LibraryClient, LibraryUpdate};
use library_model::RecurringAnnotation;

use super::recurring::RecurringMatcher;
use super::scopes::{EditorBook, RecurringEditorContext};
use crate::shell::reader::ReaderView;

#[derive(Default)]
struct AnnotationState {
    annotations: BTreeMap<BookId, Vec<Annotation>>,
    bookmarks: Vec<Annotation>,
    draft_bookmark: Option<Annotation>,
    /// The annotation whose note editor is open, if any.
    selected_id: Option<String>,
    /// Latest local mutation per ID, including deletions, until a load confirms it.
    changed_ids: BTreeMap<String, u64>,
}

impl AnnotationState {
    /// Merges an asynchronous load into marks already changed optimistically.
    /// Local entries win duplicate ids, while local deletions must not be
    /// resurrected by a load that started before the deletion.
    fn merge_loaded(&mut self, annotations: Vec<Annotation>) -> bool {
        let mut annotations_changed = false;
        let local_annotation_ids = self.annotations.values().flatten().chain(&self.bookmarks).map(|annotation| annotation.id.clone()).collect::<HashSet<_>>();
        for annotation in annotations.into_iter().filter(|annotation| !local_annotation_ids.contains(annotation.id.as_str()) && !self.changed_ids.contains_key(&annotation.id)) {
            if annotation.is_bookmark() {
                self.bookmarks.push(annotation);
            } else {
                self.annotations.entry(annotation.book_id).or_default().push(annotation);
                annotations_changed = true;
            }
        }
        annotations_changed
    }
}

/// Annotation state and its library persistence.
///
/// Readers still decide how annotations are anchored and painted, but the
/// optimistic in-memory mutation and matching backend write happen together.
pub(crate) struct AnnotationSession {
    state: AnnotationState,
    book: BookId,
    book_titles: BTreeMap<BookId, String>,
    recurring: RecurringMatcher,
    library: Rc<LibraryClient>,
    revision: u64,
    load_generation: u64,
    _updates: Option<Task<()>>,
}

impl AnnotationSession {
    pub(crate) fn library(&self) -> LibraryClient {
        (*self.library).clone()
    }

    pub(crate) fn new(library: Rc<LibraryClient>, book: BookId) -> Self {
        Self { state: AnnotationState::default(), book, book_titles: BTreeMap::new(), recurring: RecurringMatcher::default(), library, revision: 0, load_generation: 0, _updates: None }
    }

    /// Only the latest snapshot can apply, and local edits made after it began
    /// win the merge. Embedded annotations remain owned by their document.
    pub(crate) fn reload(&mut self, pdf: bool, cx: &Context<ReaderView>) {
        self.load_generation = self.load_generation.wrapping_add(1);
        let generation = self.load_generation;
        let revision = self.revision;
        let library = self.library.clone();
        let book = self.book;
        cx.spawn(async move |this, cx| {
            let result = library.reader_annotations(book).await;
            let _ = this.update(cx, |reader, cx| match result {
                Ok((mut annotations, inherited)) => {
                    if let Some(editor) = reader.annotations.editing.as_ref().map(|editor| editor.read(cx)).filter(|editor| editor.has_changes()) {
                        annotations.retain(|annotation| annotation.id != editor.draft.id);
                        annotations.push(editor.draft.clone());
                    }
                    let session = &mut reader.annotations.session;
                    if session.book != book || session.load_generation != generation {
                        return;
                    }
                    annotations.retain(|annotation| !pdf || annotation.anchor.pdf_anchor().is_some());
                    annotations.extend(session.annotations().iter().filter(|annotation| annotation.is_external_pdf_annotation()).cloned());
                    if session.refresh_loaded(annotations, inherited, revision) {
                        reader.project_annotations(false, cx);
                    }
                    cx.notify();
                }
                Err(error) => log::error!("failed to load reader annotations: {error}"),
            });
        })
        .detach();
    }

    /// Subscribe before the initial snapshot so opening cannot miss an edit.
    pub(crate) fn watch_updates(&mut self, cx: &Context<ReaderView>) {
        let library = self.library.clone();
        self._updates = Some(cx.spawn(async move |this, cx| {
            let updates = library.updates().ok();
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
        }));
    }

    pub(crate) fn merge_loaded(&mut self, annotations: Vec<Annotation>) {
        let annotations_changed = self.state.merge_loaded(annotations);
        if annotations_changed {
            self.refresh_recurring_index();
        }
    }

    /// Returns whether ordinary or inherited annotations changed and their
    /// document overlays need refreshing. Bookmarks have no painted overlay.
    pub(crate) fn refresh_loaded(&mut self, annotations: Vec<Annotation>, inherited: Vec<RecurringAnnotation>, revision: u64) -> bool {
        self.book_titles.extend(inherited.iter().map(|item| (item.annotation.book_id, item.book_title.clone())));
        let mut annotations = annotations.into_iter().chain(inherited.into_iter().map(|item| item.annotation)).collect::<Vec<_>>();
        // Saves are submitted before loads. Preserve edits made after this
        // snapshot began, including deleted IDs.
        self.state.changed_ids.retain(|_, changed| *changed > revision);
        annotations.retain(|annotation| !self.state.changed_ids.contains_key(&annotation.id));
        annotations.extend(self.state.annotations.values().flatten().chain(&self.state.bookmarks).filter(|annotation| self.state.changed_ids.contains_key(&annotation.id)).cloned());
        let mut loaded = AnnotationState::default();
        loaded.merge_loaded(annotations);
        let annotations_changed = self.state.annotations != loaded.annotations;
        self.state.bookmarks = loaded.bookmarks;
        self.state.annotations = loaded.annotations;
        self.book_titles.retain(|book, _| self.state.annotations.contains_key(book));
        let selection_removed = self.state.selected_id.as_deref().is_some_and(|id| self.annotation(id).is_none());
        if selection_removed {
            self.state.selected_id = None;
        }
        if annotations_changed {
            self.refresh_recurring_index();
        }
        annotations_changed
    }

    pub(crate) fn annotations(&self) -> &[Annotation] {
        self.state.annotations.get(&self.book).map(Vec::as_slice).unwrap_or_default()
    }

    pub(crate) fn bookmarks(&self) -> &[Annotation] {
        &self.state.bookmarks
    }

    /// A new bookmark stays local until the reader presses Save.
    pub(crate) fn start_bookmark(&mut self, bookmark: Annotation) {
        self.state.selected_id = Some(bookmark.id.clone());
        self.state.draft_bookmark = Some(bookmark);
    }

    pub(crate) fn annotation(&self, id: &str) -> Option<&Annotation> {
        self.state.annotations.values().flatten().chain(&self.state.bookmarks).chain(self.state.draft_bookmark.iter()).find(|annotation| annotation.id == id)
    }

    pub(crate) fn selected(&self) -> Option<&Annotation> {
        self.state.selected_id.as_deref().and_then(|id| self.annotation(id))
    }

    pub(crate) fn selected_id(&self) -> Option<&str> {
        self.state.selected_id.as_deref()
    }

    /// Selects an annotation and returns the note the UI should edit.
    pub(crate) fn select(&mut self, id: String) -> String {
        if self.state.draft_bookmark.as_ref().is_some_and(|draft| draft.id != id) {
            self.state.draft_bookmark = None;
        }
        let note = self.annotation(&id).map(|annotation| annotation.bookmark_name().unwrap_or(&annotation.note).to_owned()).unwrap_or_default();
        self.state.selected_id = Some(id);
        note
    }

    pub(crate) fn clear_selection(&mut self) -> bool {
        self.state.draft_bookmark = None;
        self.state.selected_id.take().is_some()
    }

    pub(crate) fn insert(&mut self, annotation: Annotation, at_start: bool, what: &'static str) {
        let items = if annotation.is_bookmark() { &mut self.state.bookmarks } else { self.state.annotations.entry(annotation.book_id).or_default() };
        let index = if at_start { 0 } else { items.len() };
        items.insert(index, annotation.clone());
        if recurring_phrases(Some(&annotation)).next().is_some() {
            self.refresh_recurring_index();
        }
        self.commit(annotation, what);
    }

    fn update(&mut self, annotation: Annotation, what: &'static str) {
        self.edited(annotation.clone());
        self.library.save(what, self.library.upsert_annotation(annotation));
    }

    pub(crate) fn edited(&mut self, annotation: Annotation) {
        if self.annotation(&annotation.id) == Some(&annotation) {
            return;
        }
        let phrases_changed = self.annotation(&annotation.id).is_none_or(|old| !recurring_phrases(Some(old)).eq(recurring_phrases(Some(&annotation))));
        let items = if annotation.is_bookmark() { &mut self.state.bookmarks } else { self.state.annotations.entry(annotation.book_id).or_default() };
        if let Some(existing) = items.iter_mut().find(|item| item.id == annotation.id) {
            *existing = annotation.clone();
        }
        if phrases_changed {
            self.refresh_recurring_index();
        }
        self.record_change(&annotation.id);
    }

    fn commit(&mut self, annotation: Annotation, what: &'static str) {
        self.record_change(&annotation.id);
        self.library.save(what, self.library.upsert_annotation(annotation));
    }

    /// Only the bookmark editor's Save action commits its name.
    /// Returns success, including an unchanged name, so its editor can close.
    pub(crate) fn save_bookmark(&mut self, name: &str, what: &'static str) -> bool {
        let Some(bookmark) = self.selected() else { return false };
        let name = name.trim();
        if !bookmark.is_bookmark() || bookmark.toc_ordinal.is_none() || name.is_empty() {
            return false;
        }
        let draft = self.state.draft_bookmark.as_ref().is_some_and(|draft| draft.id == bookmark.id);
        if !draft && bookmark.bookmark_name() == Some(name) {
            return true;
        }
        let mut bookmark = bookmark.clone();
        bookmark.set_bookmark_name(name.to_owned());
        bookmark.modified_at = now_millis();
        if draft {
            self.state.draft_bookmark = None;
            self.insert(bookmark, false, what);
        } else {
            self.update(bookmark, what);
        }
        true
    }

    /// Deletes an annotation and reports whether its editor was closed.
    pub(crate) fn delete(&mut self, id: String, what: &'static str) -> bool {
        let closed = self.removed(&id);
        self.library.save(what, self.library.delete_annotation(id, now_millis() as i64));
        closed
    }

    pub(crate) fn removed(&mut self, id: &str) -> bool {
        let bookmark = self.annotation(&id).is_some_and(Annotation::is_bookmark);
        let recurring = recurring_phrases(self.annotation(&id)).next().is_some();
        self.record_change(id);
        let closed_editor = self.state.selected_id.as_deref() == Some(id);
        if bookmark {
            self.state.bookmarks.retain(|item| item.id != id);
        } else {
            for annotations in self.state.annotations.values_mut() {
                annotations.retain(|item| item.id != id);
            }
        }
        if closed_editor {
            self.state.selected_id = None;
        }
        if recurring {
            self.refresh_recurring_index();
        }
        closed_editor
    }

    fn record_change(&mut self, id: &str) {
        self.revision = self.revision.wrapping_add(1);
        self.state.changed_ids.insert(id.to_owned(), self.revision);
    }

    pub(crate) fn recurring_annotations(&self) -> impl Iterator<Item = &Annotation> {
        recurring_annotations(self.state.annotations.values().flatten())
    }

    fn refresh_recurring_index(&mut self) {
        self.recurring.update(recurring_annotations(self.state.annotations.values().flatten()));
    }

    pub(crate) fn recurring(&self) -> &RecurringMatcher {
        &self.recurring
    }

    pub(crate) fn editor_context(&self, matching_ids: &HashSet<&str>, local_ids: &HashSet<&str>, chapter_available: bool) -> RecurringEditorContext {
        build_editor_context(self.book, matching_ids, local_ids, chapter_available, self.selected(), &self.state.annotations, &self.book_titles)
    }
}

fn recurring_phrases(annotation: Option<&Annotation>) -> impl Iterator<Item = &str> {
    recurring_annotations(annotation.into_iter()).flat_map(Annotation::recurring_phrases)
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
            .filter(
                |note| if origin == book { local_ids.contains(note.id.as_str()) } else { note.recurring_scope() == Some(RecurringScope::Library) && (matching_ids.contains(note.id.as_str()) || local_ids.contains(note.id.as_str())) },
            )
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

pub(crate) fn new_annotation(book: BookId, anchor: AnnotationAnchor, exact_text: String, toc_ordinal: Option<i64>, progress: f32) -> Annotation {
    let now = now_millis();
    Annotation {
        kind: book_model::AnnotationKind::Passage,
        source: book_model::AnnotationSource::User,
        recurrence: None,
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
    let mut bookmark = new_annotation(book, anchor, String::new(), Some(toc_ordinal as i64), progress);
    bookmark.kind = AnnotationKind::Bookmark { name: String::new() };
    bookmark.color = 0;
    bookmark
}

pub(crate) fn now_millis() -> u64 {
    // Deletions use signed database timestamps; keep both representations in
    // range, including on devices whose clocks have not been initialized.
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
        annotations[0].set_recurring_scope(Some(RecurringScope::Chapter));
        assert!(!matcher.update(recurring_annotations(annotations.iter())), "scope and formatting use current annotations without recompiling text");
        annotations[0].exact_text = "Darcy".into();
        assert!(matcher.update(recurring_annotations(annotations.iter())));
        assert_eq!(matcher.matching_ids("Elizabeth").collect::<Vec<_>>(), ["two"]);
        annotations[1].deleted = true;
        assert!(matcher.update(recurring_annotations(annotations.iter())));
        assert!(matcher.matches("Elizabeth").is_empty());
        annotations[0].set_recurring_scope(None);
        assert!(matcher.update(recurring_annotations(annotations.iter())));
        assert!(matcher.matches("Darcy").is_empty());
    }
}

#[cfg(test)]
mod bookmark_tests {
    use super::*;
    use book_model::AnnotationAnchor;
    use gpui::TestAppContext;

    #[gpui::test]
    async fn bookmark_drafts_edits_and_deletions_survive_in_flight_snapshots(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let launch = app::host::BackendLaunch::initialize(app::AppDataLocation::native_path(directory.path())).unwrap();
        let (backend, _) = app::AppClient::start_native(launch).unwrap();
        let library = Rc::new(backend.management.library_for_import(None).await.unwrap());
        backend.management.delete_library(*library.id()).await.unwrap();
        cx.update(|cx| {
            let mut marks = AnnotationSession::new(library, BookId::from_bytes([1; 32]));
            let draft = new_bookmark(BookId::from_bytes([1; 32]), AnnotationAnchor::epub_publication_cfi("epubcfi(/6/2!/4/2/1:0)"), 0, 0.0);
            marks.start_bookmark(draft.clone());
            marks.save_bookmark(" \n ", "save bookmark");
            assert!(marks.bookmarks().is_empty());
            assert!(marks.selected().is_some());
            marks.refresh_loaded(vec![], vec![], marks.revision);
            assert!(marks.selected().is_some(), "loading saved marks retains the unnamed draft");
            marks.clear_selection();
            assert!(marks.annotation(&draft.id).is_none());

            marks.start_bookmark(draft.clone());
            marks.save_bookmark(" My bookmark ", "save bookmark");
            assert_eq!(marks.bookmarks()[0].note, "My bookmark");
            assert!(marks.annotations().is_empty());
            let old = marks.bookmarks()[0].clone();
            let revision = marks.revision;
            marks.save_bookmark("Renamed", "rename bookmark");
            marks.refresh_loaded(vec![old.clone()], vec![], revision);
            assert_eq!(marks.bookmarks()[0].note, "Renamed");
            assert!(marks.delete(draft.id.clone(), "delete bookmark"));
            marks.refresh_loaded(vec![old], vec![], revision);
            assert!(marks.bookmarks().is_empty());
            assert!(marks.selected().is_none());
        });
    }
}
