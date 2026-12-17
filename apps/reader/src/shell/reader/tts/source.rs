//! Format adapters provide content and source positions; playback policy stays in the controller.
use super::super::toc::TocState;
use super::{Document, ReaderView};
use gpui::{App, Context};
use html_view_gpui::ReadingSession;
use library_backend::client::persistence::ReadingPositionUpdate;
use pdf_reader_core::PdfReadingFragment;
use reader_speech::{SpeechChunk, next_chunk_with_language};
use ui_components::user_facing_error;
use ui_text::text;

pub(crate) struct ReadingSource {
    content: ReadingContent,
    pub current: usize,
    pub last_started: Option<(u64, usize, u64)>,
    chunk_generation: u64,
    // Recompute the section boundary when the timer target or TOC readiness changes.
    chapter_limit: Option<(usize, bool)>,
    pub end_fragment: Option<usize>,
    pub finished: bool,
}

enum ReadingContent {
    Epub(ReadingSession),
    Pdf { page: usize, position: f32, fragments: Vec<PdfReadingFragment> },
}

impl ReadingSource {
    fn new(content: ReadingContent) -> Self {
        let mut source = Self { content, current: 0, last_started: None, chunk_generation: 0, chapter_limit: None, end_fragment: None, finished: false };
        source.current = source.start().0;
        source
    }

    pub fn select(&mut self, index: usize) {
        self.current = index;
        self.finished = false;
    }

    pub fn started_item(&mut self, generation: u64, index: usize, marker: u64) -> bool {
        let item = (generation, index, marker);
        let changed = self.last_started != Some(item);
        self.last_started = Some(item);
        self.current = index;
        changed
    }

    pub fn len(&self) -> usize {
        match &self.content {
            ReadingContent::Epub(session) => session.content.len(),
            ReadingContent::Pdf { fragments, .. } => fragments.len(),
        }
    }

    pub fn section(&self) -> usize {
        match &self.content {
            ReadingContent::Epub(session) => session.document(),
            ReadingContent::Pdf { page, .. } => *page,
        }
    }

    pub fn start(&self) -> (usize, u32) {
        match &self.content {
            ReadingContent::Epub(session) => session.content.start(),
            ReadingContent::Pdf { position, fragments, .. } => (fragments.iter().position(|fragment| fragment.rects.iter().any(|rect| rect.bottom() >= *position)).unwrap_or(fragments.len()), 0),
        }
    }

    pub fn location(&self, document: &Document, index: usize, cx: &App) -> Option<String> {
        match &self.content {
            ReadingContent::Epub(session) => document.epub().renderer.read(cx).reading_location(session, index),
            ReadingContent::Pdf { .. } => None,
        }
    }

    /// The first item outside the selected chapter, including a boundary
    /// immediately after this source. Only locating items is format-specific.
    pub fn set_chapter_limit(&mut self, document: &Document, toc: &TocState, chapter: Option<usize>, cx: &App) -> bool {
        let key = chapter.map(|chapter| (chapter, toc.loaded));
        if self.chapter_limit == key {
            return false;
        }
        self.chapter_limit = key;
        let end = chapter.and_then(|chapter| {
            let within = match &self.content {
                ReadingContent::Epub(_) => (0..self.len()).find(|&index| self.location(document, index, cx).as_deref().and_then(|cfi| toc.chapter_for_cfi(cfi)).unwrap_or(self.section()) > chapter),
                ReadingContent::Pdf { .. } => None,
            };
            within.or_else(|| document.reading_candidate(self.section() + 1, toc, cx).filter(|(_, next_chapter)| *next_chapter > chapter).map(|_| self.len()))
        });
        let changed = self.end_fragment != end;
        self.end_fragment = end;
        changed
    }

    pub fn chunk(&mut self, document: &Document, generation: u64, index: usize, cursor: u32, max_chars: usize, language: &str, cx: &App) -> Option<SpeechChunk> {
        if self.chunk_generation != generation {
            if let ReadingContent::Epub(session) = &mut self.content {
                session.content.discard_chunks();
            }
            self.chunk_generation = generation;
        }
        match &mut self.content {
            ReadingContent::Epub(session) => {
                let (text, marker, next_cursor) = document.epub().renderer.read(cx).reading_chunk(session, index, cursor, max_chars, |text| next_chunk_with_language(text, 0, max_chars, language))?;
                Some(SpeechChunk { text, marker, next_cursor })
            }
            ReadingContent::Pdf { fragments, .. } => {
                let fragment = fragments.get(index)?;
                SpeechChunk::read(fragment.reading_text(cursor)?, max_chars, language, |_, span| Some((index as u64, fragment.reading_cursor(cursor, span.end))))
            }
        }
    }

    pub fn follow(&mut self, document: &Document, marker: u64, cx: &mut Context<ReaderView>) -> Option<ReadingPositionUpdate> {
        match &mut self.content {
            ReadingContent::Epub(session) => {
                let document = document.epub();
                let cfi = document.renderer.update(cx, |view, cx| view.follow_reading_chunk(session, marker, cx))?;
                Some(ReadingPositionUpdate::epub(document.book.location_for_cfi(cfi), document.progress_fraction(), None))
            }
            ReadingContent::Pdf { page, fragments, .. } => {
                let rects = fragments.get(marker as usize)?.rects.clone();
                let pdf = document.pdf();
                rects.first()?;
                let position = ReadingPositionUpdate::page(*page, pdf.read(cx).page_count(), *page);
                pdf.update(cx, |pdf, cx| pdf.follow_reading_fragment(*page, rects, cx));
                Some(position)
            }
        }
    }
}

impl Document {
    pub(super) fn reading_revision(&self, cx: &App) -> u64 {
        match self {
            Self::Epub(document) => document.renderer.read(cx).navigation_revision(),
            Self::Pdf(document) => document.read(cx).navigation_revision(),
            Self::Comic(_) => 0,
        }
    }

    pub(super) fn clear_reading(&self, cx: &mut Context<ReaderView>) {
        match self {
            Self::Epub(document) => document.renderer.update(cx, |view, cx| view.clear_reading(cx)),
            Self::Pdf(document) => document.update(cx, |pdf, cx| pdf.set_reading_highlight(None, cx)),
            Self::Comic(_) => {}
        }
    }

    pub(super) fn reading_section(&self, cx: &App) -> usize {
        match self {
            Self::Epub(document) => document.renderer.read(cx).reading_document().unwrap_or_default(),
            Self::Pdf(document) => document.read(cx).current_page(),
            Self::Comic(document) => document.read(cx).current_page(),
        }
    }

    /// Resolve the next eligible section together with its chapter boundary.
    pub(super) fn reading_candidate(&self, start: usize, toc: &TocState, cx: &App) -> Option<(usize, usize)> {
        match self {
            Self::Epub(document) => (start < document.book.document_uris().len()).then(|| (start, toc.chapter_for_document(start).unwrap_or(start))),
            Self::Pdf(document) => toc.narration_start_page(start, document.read(cx).page_count()).map(|page| (page, toc.chapter_at(page))),
            Self::Comic(_) => None,
        }
    }

    pub(super) fn move_reading(&self, section: usize, cx: &mut Context<ReaderView>) {
        match self {
            Self::Epub(document) => document.renderer.update(cx, |view, cx| view.advance_reading_document(cx)),
            Self::Pdf(document) => document.update(cx, |pdf, cx| pdf.advance_reading_page(section, cx)),
            Self::Comic(_) => {}
        }
    }
}

impl ReaderView {
    pub(super) fn prepare_reading(&mut self, cx: &mut Context<Self>) {
        match &self.document {
            Document::Comic(_) => self.prepared_tts(Ok(None), cx),
            Document::Epub(document) => {
                let session = document.renderer.read(cx).reading_session(|cfi| !self.toc.narration_excludes_cfi(cfi));
                self.prepared_tts(Ok(session.map(|session| ReadingSource::new(ReadingContent::Epub(session)))), cx);
            }
            Document::Pdf(document) => {
                let pdf = document.read(cx);
                let page = pdf.current_page();
                let revision = self.tts.revision;
                let position = pdf.source_position().page_y();
                let Some(request) = pdf.reading_request(page) else {
                    self.prepared_tts(Ok(None), cx);
                    return;
                };
                self.tts.source.navigation_task = Some(cx.spawn(async move |this, cx| {
                    let result = request.await;
                    let _ = this.update(cx, |reader, cx| {
                        if !reader.tts.is_active() || reader.tts.revision != revision || revision != reader.document.reading_revision(cx) {
                            return;
                        }
                        reader.tts.source.navigation_task = None;
                        if reader.lost_narration() {
                            reader.stop_tts(cx);
                            return;
                        }
                        let prepared = match result {
                            Ok(fragments) if fragments.is_empty() => Err(text!(reader::no_readable_text_here_scanned_pages_require_ocr).into()),
                            Ok(fragments) => Ok(Some(ReadingSource::new(ReadingContent::Pdf { page, position, fragments }))),
                            Err(error) => Err(user_facing_error(&error, text!(reader::couldn_t_read_this_pdf_page_s_text_try_another_page_or)).into()),
                        };
                        reader.prepared_tts(prepared, cx);
                    });
                }));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::tts::Narration;
    use audiobook_player::PlaybackSource;

    #[test]
    fn highlighting_changes_once_per_item_and_restarts_for_new_generations() {
        let mut state = ReadingSource::new(ReadingContent::Pdf { page: 0, position: 0.0, fragments: Vec::new() });
        state.select(2);
        assert!(state.started_item(7, 2, 0), "the first chunk must highlight even though start already selected this item");
        assert!(!state.started_item(7, 2, 0), "later chunks must not repeat whole-item highlighting");
        assert!(state.started_item(7, 3, 0));
        assert!(state.started_item(8, 3, 0), "a new generation follows the item again");
        assert!(!state.started_item(8, 3, 0));
    }

    #[test]
    fn navigation_and_stop_reset_the_text_source() {
        let mut narration = Narration::default();
        narration.text = Some(ReadingSource::new(ReadingContent::Pdf { page: 0, position: 0.0, fragments: Vec::new() }));
        narration.reset_source();
        assert!(narration.text.is_none());
        assert_eq!(narration.current_item(), None);
        narration.stopped(None);
        assert!(narration.text.is_none());
    }
}
