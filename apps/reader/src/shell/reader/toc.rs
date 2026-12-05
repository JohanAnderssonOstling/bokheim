//! Reader-owned contents, location indexes and sidebar coordination.

use super::{Document, ReaderView};
use crate::shell::sidebar::chapter_groups::ChapterGroups;
use book_content::BookToc;
use book_model::{BookTocEntry, BookLocation, ChapterReadStatus};
use gpui::Context;
use gpui_component::tree::TreeItem;
use library_backend::client::persistence::ReadingPositionUpdate;
use skrift_column_paginator::SourcePosition;
use skrift_column_paginator::cfi::PublicationCfi;
use std::time::Duration;

#[derive(Default)]
pub(crate) struct TocState {
    pub(crate) toc: BookToc,
    pub(crate) read_status: ChapterReadStatus,
    pub(crate) active: Option<usize>,
    pub(crate) loaded: bool,
    pub(crate) cfi: PublicationCfi,
    pub(crate) position: Option<SourcePosition>,
    pub(crate) chapter_pages: Vec<(usize, usize)>,
    pub(crate) page_entries: Vec<(usize, usize, usize)>,
}

pub(crate) fn toc_id(order: usize) -> String {
    format!("toc-{order}")
}

fn toc_ordinal(id: &str) -> Option<usize> {
    id.strip_prefix("toc-")?.parse().ok()
}

impl TocState {
    pub(crate) fn tree_items(&self) -> Vec<TreeItem> {
        fn visit(entries: &[BookTocEntry], next: &mut usize) -> Vec<TreeItem> {
            entries
                .iter()
                .map(|entry| {
                    let id = toc_id(*next);
                    *next += 1;
                    TreeItem::new(id, entry.title.clone()).children(visit(&entry.children, next))
                })
                .collect()
        }
        visit(&self.toc.entries, &mut 0)
    }

    pub(crate) fn link_for_id(&self, id: &str) -> Option<&BookLocation> {
        Some(&self.toc.entry(toc_ordinal(id)?)?.target)
    }

    pub(crate) fn update_read_status(&mut self, at_end: bool) {
        let link = self.active.and_then(|ordinal| self.toc.entry(ordinal)).map(|entry| &entry.target);
        self.read_status.update(&self.toc.entries, link, at_end);
    }

    pub(crate) fn is_read(&self, id: &str) -> bool {
        self.link_for_id(id).is_some_and(|link| self.read_status.is_completed(link))
    }

    pub(crate) fn has_entries(&self) -> bool {
        !self.toc.entries.is_empty()
    }

    /// String IDs are created only when handing selection to the UI tree.
    pub(crate) fn active_id(&self) -> Option<String> {
        self.active.map(toc_id)
    }

    pub(crate) fn is_active(&self, id: &str) -> bool {
        self.active.is_some() && self.active == toc_ordinal(id)
    }

    pub(crate) fn set_active(&mut self, ordinal: Option<usize>) -> bool {
        if self.active == ordinal {
            return false;
        }
        self.active = ordinal;
        true
    }

    pub(crate) fn active_link(&self) -> Option<BookLocation> {
        Some(self.toc.entry(self.active?)?.target.clone())
    }

    pub(crate) fn active_title(&self) -> Option<&str> {
        Some(&self.toc.entry(self.active?)?.title)
    }

    pub(crate) fn chapter_groups(&self, ordinals: impl IntoIterator<Item = Option<usize>>) -> ChapterGroups {
        ChapterGroups::new(&self.toc.entries, ordinals)
    }
}

impl ReaderView {
    pub(crate) fn load_table_of_contents(&mut self, cx: &mut Context<Self>) {
        let library = self.library.clone();
        let book_id = self.locator.book_id();
        let durable = self.document.is_durable();
        let book = match &self.document {
            Document::Epub(document) => Some(document.book.clone()),
            Document::Pdf(_) | Document::Comic(_) => None,
        };
        // Replacing the document or closing the reader cancels pending delivery.
        self.toc_load = Some(cx.spawn(async move |this, cx| {
            let (mut entries, read_status) = if let Some(book) = &book
                && !durable
            {
                (book.toc().to_vec(), Default::default())
            } else {
                let mut delay = Duration::from_secs(1);
                loop {
                    match library.book_detail(book_id).await {
                        Ok(detail) => break (detail.toc, detail.chapter_read_status),
                        Err(error) => {
                            log::warn!("could not load reader table of contents: {error}");
                            if let Some(book) = &book {
                                break (book.toc().to_vec(), Default::default());
                            }
                            cx.background_executor().timer(delay).await;
                            delay = (delay * 2).min(Duration::from_secs(30));
                        }
                    }
                }
            };
            if let Some(book) = book {
                if entries.is_empty() {
                    entries = book.toc().to_vec();
                }
                let (entries, resolutions, positions) = cx
                    .background_executor()
                    .spawn(async move {
                        let resolutions = BookToc::resolve(&entries, |href| BookToc::resolve_publication_href(href, book.document_uris(), |path| book.provider.resolve("", path)));
                        let positions = TocState::source_positions(&resolutions, book.document_uris(), book.provider.as_ref());
                        (entries, resolutions, positions)
                    })
                    .await;
                let _ = this.update(cx, |reader, cx| {
                    let document = reader.document.epub_mut();
                    reader.toc.read_status = read_status;
                    reader.toc.set(entries, resolutions);
                    reader.toc.install_source_positions(positions, document.book.document_uris().len());
                    reader.toc.update_read_status(document.progress_fraction() >= 1.0);
                    reader.refresh_toc(cx);
                    let document = reader.document.epub();
                    if let Some(position) = &document.reading_position
                        && let Some(cfi) = document.book.cfi.source_position_cfi(&position.source)
                    {
                        reader.save_reading_position(ReadingPositionUpdate::epub(document.book.location_for_cfi(cfi), position.fraction, reader.toc.active_link()));
                    }
                });
            } else {
                let _ = this.update(cx, |reader, cx| {
                    reader.toc.read_status = read_status;
                    reader.toc.replace_entries(entries);
                    reader.refresh_toc(cx);
                });
            }
        }));
    }

    fn refresh_toc(&mut self, cx: &mut Context<Self>) {
        let items = self.toc.tree_items();
        self.contents.update(cx, |contents, cx| contents.set_items(items, cx));
        self.rebuild_search_results(cx);
        self.project_annotations(true, cx);
        self.sync_toc_position(true, cx);
        #[cfg(all(any(feature = "native-tts", target_arch = "wasm32"), not(feature = "kobo")))]
        self.update_tts_chapter_limit(cx);
        cx.notify();
    }

    pub(crate) fn sync_toc_position(&mut self, force: bool, cx: &mut Context<Self>) {
        let changed = match &self.document {
            Document::Epub(document) => {
                let changed = document.reading_position.as_ref().is_some_and(|position| self.toc.update_position(&position.source));
                self.toc.update_read_status(document.progress_fraction() >= 1.0);
                changed
            }
            Document::Pdf(document) => {
                let pdf = document.read(cx);
                let page = pdf.current_page();
                self.toc.read_status.update_position(&self.toc.toc.entries, &BookLocation::Page(page as u32), None, pdf.page_count() > 0 && page + 1 == pdf.page_count());
                self.toc.set_active(self.toc.ordinal_at(page))
            }
            Document::Comic(_) => return,
        };
        if !force && !changed {
            return;
        }
        let next = self.toc.active_id();
        self.contents.update(cx, |contents, cx| contents.select(next, cx));
    }
}
