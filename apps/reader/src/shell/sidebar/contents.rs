//! Contents navigation. Hierarchical panels use the common controller.

use super::model::GroupId;
use crate::shell::reader::{Document, ReaderView};
use book_model::BookLocation;
use gpui::Context;
use skrift_column_paginator::RendererCommand;

impl ReaderView {
    pub(crate) fn open_sidebar_group(&mut self, id: GroupId, cx: &mut Context<Self>) -> bool {
        let link = match id {
            GroupId::TocEntry(ordinal) => self.toc.toc.entry(ordinal).map(|entry| entry.target.clone()),
            GroupId::PdfPage(page) => Some(BookLocation::Page(page as u32)),
        };
        let Some(link) = link else { return false };
        match &self.document {
            Document::Comic(document) => {
                let Some(page) = link.page_index() else { return false };
                document.update(cx, |comic, cx| comic.go_to(page as usize, cx));
            }
            Document::Epub(document) => {
                let command = match &link {
                    BookLocation::Document(href) if !href.is_empty() => RendererCommand::NavigateToHref(href.clone()),
                    BookLocation::Epub(_) => {
                        let Some(cfi) = document.book.resolve_cfi(&link) else { return false };
                        RendererCommand::NavigateToCfi(cfi)
                    }
                    _ => return false,
                };
                self.navigate_epub(command, cx);
            }
            Document::Pdf(document) => {
                let Some(page) = link.page_index() else { return false };
                let pdf = document.clone();
                self.prepare_navigation(cx);
                pdf.update(cx, |pdf, cx| pdf.set_page(page as usize, cx));
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::{RowKey, SidebarData, SidebarRow, SidebarState};
    use super::*;
    use book_model::BookTocEntry;

    fn chapters() -> Vec<BookTocEntry> {
        vec![
            BookTocEntry {
                title: "Part one".into(),
                children: vec![
                    BookTocEntry { title: "A distant beginning".into(), target: "chapter-one.xhtml".into(), ..Default::default() },
                    BookTocEntry { title: "Subpart".into(), children: vec![BookTocEntry { title: "Café society".into(), target: "chapter-two.xhtml#cafe".into(), ..Default::default() }], ..Default::default() },
                ],
                ..Default::default()
            },
            BookTocEntry { title: "Appendix".into(), target: "appendix.xhtml".into(), ..Default::default() },
        ]
    }

    #[test]
    fn filtering_matches_normalized_titles_and_keeps_display_text() {
        let mut state = SidebarState::default();
        state.set_filter("cafe society");
        state.replace(&chapters(), SidebarData::contents(None));
        assert!(matches!(&state.rows[2], SidebarRow::Group { id: GroupId::TocEntry(3), title, .. } if title == "Café society"));
    }

    #[test]
    fn filtering_reveals_matching_descendants_and_restores_folds_and_selection() {
        let mut state = SidebarState::default();
        state.set_expanded(GroupId::TocEntry(0), false);
        state.replace(&chapters(), SidebarData::contents(Some(4)));
        state.set_filter(" CAFÉ ");
        state.replace(&chapters(), SidebarData::contents(Some(4)));
        assert_eq!(state.rows.iter().filter_map(SidebarRow::key).collect::<Vec<_>>(), [RowKey::Group(GroupId::TocEntry(0)), RowKey::Group(GroupId::TocEntry(2)), RowKey::Group(GroupId::TocEntry(3))]);
        state.set_filter("not a chapter");
        state.replace(&chapters(), SidebarData::contents(Some(4)));
        assert!(state.rows.is_empty());
        state.set_filter("");
        state.replace(&chapters(), SidebarData::contents(Some(4)));
        assert_eq!(state.rows.len(), 2);
        assert!(!state.expanded(GroupId::TocEntry(0)));
        assert_eq!(state.cursor, Some(RowKey::Group(GroupId::TocEntry(4))));
    }

    #[test]
    fn positional_ids_keep_duplicate_chapters_distinct_when_filtered() {
        use crate::shell::reader::toc::TocState;
        use book_content::BookToc;

        let mut toc = TocState::default();
        let chapter = || BookTocEntry { title: "Chapter".into(), target: "shared.xhtml".into(), children: vec![] };
        let entries = vec![BookTocEntry { title: "Part".into(), target: "shared.xhtml".into(), children: vec![chapter(), chapter()] }, BookTocEntry { title: "Appendix".into(), target: "appendix.xhtml".into(), children: vec![] }];
        let resolutions = BookToc::resolve(&entries, |_| Some((0, None)));
        toc.set(entries, resolutions);
        let mut state = SidebarState::default();
        state.set_filter("chapter");
        state.replace(&toc.toc.entries, SidebarData::contents(None));
        assert_eq!(state.rows.iter().filter_map(SidebarRow::key).collect::<Vec<_>>(), [RowKey::Group(GroupId::TocEntry(0)), RowKey::Group(GroupId::TocEntry(1)), RowKey::Group(GroupId::TocEntry(2))]);
        assert_eq!(toc.toc.entry(2).unwrap().target, "shared.xhtml".into());
        state.set_filter("");
        state.replace(&toc.toc.entries, SidebarData::contents(None));
        assert_eq!(state.rows.len(), 4);
        assert!(state.expanded(GroupId::TocEntry(0)));
    }
}
