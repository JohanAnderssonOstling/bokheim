//! Chapter-grouped annotation rows and disclosure behavior.

use ui_text::text;

use ui_components as components;

use super::annotations::annotation_matches;
use super::chapter_groups::{ChapterBranch, ChapterGroups, ChapterState, SidebarRow};
use super::sidebar_list::reveal_row;
use book_model::RecurringScope;
use library_backend::Annotation;

impl ChapterGroups {
    /// Filter cards, place chapter-scoped notes first, and prune empty branches
    /// in one pass. Book/library notes render separately above the tree.
    /// The query is normalized by ChapterState. Original annotation indices
    /// and publisher branch IDs remain unchanged.
    fn prepare_annotations(&mut self, annotations: &[Annotation], query: &str) {
        let matches: Vec<_> = annotations.iter().map(|annotation| !matches!(annotation.recurring_scope(), Some(RecurringScope::Book | RecurringScope::Library)) && annotation_matches(annotation, query)).collect();
        fn prepare(branches: &mut Vec<ChapterBranch>, annotations: &[Annotation], matches: &[bool]) {
            branches.retain_mut(|branch| {
                branch.items.retain(|&index| matches[index]);
                branch.items.sort_by_key(|&index| annotations[index].recurring_scope() != Some(RecurringScope::Chapter));
                prepare(&mut branch.children, annotations, matches);
                !branch.items.is_empty() || !branch.children.is_empty()
            });
        }
        prepare(&mut self.branches, annotations, &matches);
        self.other.retain(|&index| matches[index]);
        self.other.sort_by_key(|&index| annotations[index].recurring_scope() != Some(RecurringScope::Chapter));
    }
}

impl ChapterState {
    /// Rebuild filtered cards and reveal a new selection using the same policy
    /// for notes and bookmarks. Only folds and list measurements persist.
    pub(crate) fn replace(&mut self, mut tree: ChapterGroups, annotations: &[Annotation], query: &str, selected_id: Option<&str>, no_annotations: &'static str) {
        self.set_filter(query);
        tree.prepare_annotations(annotations, &self.filter);
        let selected_index = selected_id.and_then(|id| annotations.iter().position(|annotation| annotation.id == id));
        let selection_changed = self.reveal_selected(&tree, selected_id, selected_index);
        let rows = annotation_tree_rows(&tree, self, annotations, no_annotations);
        let selected_row = selected_id.and_then(|selected| rows.iter().position(|row| row.annotation_id() == Some(selected)));
        components::replace_list_rows(std::slice::from_ref(&self.list), &mut self.rows, rows);
        if selection_changed && let Some(row) = selected_row {
            reveal_row(&self.list, row);
        }
    }
}

/// Flatten only the expanded hierarchy. Cards are constructed later by the
/// list callback, using the original annotation indices.
fn annotation_tree_rows(tree: &ChapterGroups, state: &ChapterState, annotations: &[Annotation], no_annotations: &'static str) -> Vec<SidebarRow> {
    let mut rows = Vec::new();
    let query = state.filter.as_str();
    let recurring = annotations
        .iter()
        .enumerate()
        .filter(|(_, annotation)| matches!(annotation.recurring_scope(), Some(RecurringScope::Book | RecurringScope::Library)) && annotation_matches(annotation, query))
        .map(|(index, annotation)| SidebarRow::card(index, 0, annotation))
        .collect::<Vec<_>>();
    if !recurring.is_empty() {
        rows.push(SidebarRow::Heading(text!(reader::recurring_notes).into()));
        rows.extend(recurring);
    }
    state.append_branches(&tree.branches, 0, &mut rows, |index, depth| SidebarRow::card(index, depth, &annotations[index]));
    if !tree.other.is_empty() {
        rows.push(SidebarRow::Heading(if annotations.iter().any(Annotation::is_bookmark) { text!(reader::other_bookmarks) } else { text!(reader::other_notes) }.into()));
        rows.extend(tree.other.iter().map(|&index| SidebarRow::card(index, 0, &annotations[index])));
    }
    if rows.is_empty() {
        rows.push(SidebarRow::Empty(no_annotations));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use book_model::{AnnotationAnchor, AnnotationStyle};
    use content_address::BookId;

    fn annotation(id: &str) -> Annotation {
        Annotation {
            kind: book_model::AnnotationKind::Passage,
            source: book_model::AnnotationSource::User,
            recurrence: None,
            id: id.into(),
            book_id: BookId::from_bytes([0; 32]),
            anchor: AnnotationAnchor::epub_cfi("epubcfi(/6/2!/4/2/1:0)".to_owned()),
            exact_text: "A passage with enough text to occupy several lines in the annotation sidebar.".into(),
            style: AnnotationStyle::Highlight,
            color: components::READER_ANNOTATION_DEFAULT_COLOR,
            note: "The reader's note".into(),
            created_at: 0,
            toc_ordinal: None,
            progress: None,
            modified_at: 0,
            deleted: false,
        }
    }

    #[test]
    fn selecting_an_annotation_reveals_only_its_ancestors_and_preserves_manual_collapse() {
        let tree = ChapterGroups {
            branches: vec![
                ChapterBranch { id: 0, title: "Part".into(), items: vec![], children: vec![ChapterBranch { id: 1, title: "Chapter".into(), items: vec![0], children: vec![] }] },
                ChapterBranch { id: 2, title: "Another part".into(), items: vec![1], children: vec![] },
            ],
            other: vec![],
        };
        let mut state = ChapterState::default();
        for id in 0..3 {
            state.set_expanded(id, false);
        }
        state.reveal_selected(&tree, Some("first"), Some(0));
        assert!(state.expanded(0));
        assert!(state.expanded(1));
        assert!(!state.expanded(2));
        state.set_expanded(0, false);
        state.reveal_selected(&tree, Some("first"), Some(0));
        assert!(!state.expanded(0));
        state.reveal_selected(&tree, None, None);
        state.reveal_selected(&tree, Some("first"), Some(0));
        assert!(state.expanded(0));
    }

    #[test]
    fn filtering_matches_quotes_and_notes_and_preserves_original_indices() {
        let annotations = vec![
            Annotation { exact_text: "Unrelated passage".into(), note: String::new(), ..annotation("first") },
            Annotation { exact_text: "CAFÉ society".into(), note: String::new(), ..annotation("quote") },
            Annotation { exact_text: "Another passage".into(), note: "Visit the café".into(), ..annotation("note") },
        ];
        let make_tree = || ChapterGroups {
            branches: vec![
                ChapterBranch { id: 0, title: "Part".into(), items: vec![0], children: vec![ChapterBranch { id: 1, title: "Chapter".into(), items: vec![1], children: vec![] }] },
                ChapterBranch { id: 2, title: "Unmatched chapter".into(), items: vec![0], children: vec![] },
            ],
            other: vec![0, 2],
        };
        let mut tree = make_tree();
        tree.prepare_annotations(&annotations, &book_model::normalize_search_text("  Café  "));
        assert_eq!(tree.branches.len(), 1);
        assert_eq!(tree.branches[0].id, 0);
        assert!(tree.branches[0].items.is_empty());
        assert_eq!(tree.branches[0].children[0].id, 1);
        assert_eq!(tree.branches[0].children[0].items, [1]);
        assert_eq!(tree.other, [2]);

        tree.prepare_annotations(&annotations, "missing");
        assert_eq!(tree, ChapterGroups::default());
        let mut tree = make_tree();
        tree.prepare_annotations(&annotations, &book_model::normalize_search_text("   "));
        assert_eq!(tree, make_tree());
    }

    #[test]
    fn filtering_reveals_matches_and_restores_unfiltered_disclosure_state() {
        let mut state = ChapterState::default();
        state.set_expanded(1, false);
        state.set_filter("passage");
        assert!(state.expanded(1));
        state.set_expanded(2, false);
        state.set_filter(" PASSAGE ");
        assert!(!state.expanded(2));
        state.set_filter("another");
        assert!(state.expanded(2));
        state.set_filter("");
        assert!(!state.expanded(1));
        assert!(state.expanded(2));
    }
    #[test]
    fn recurring_sidebar_groups_scopes_once_without_changing_export_locations() {
        use book_model::RecurringScope;
        let mut annotations = vec![annotation("ordinary"), annotation("library"), annotation("chapter"), annotation("book")];
        for (index, scope) in [(1, RecurringScope::Library), (2, RecurringScope::Chapter), (3, RecurringScope::Book)] {
            annotations[index].set_recurring_scope(Some(scope));
            annotations[index].toc_ordinal = Some(7);
        }
        let mut tree = ChapterGroups { branches: vec![ChapterBranch { id: 0, title: "Chapter".into(), items: vec![0, 1, 2, 3], children: vec![] }], other: vec![] };
        tree.prepare_annotations(&annotations, "");
        assert_eq!(tree.branches[0].items, [2, 0]);
        let rows = annotation_tree_rows(&tree, &ChapterState::default(), &annotations, "Empty");
        let ids = rows.iter().filter_map(|row| row.annotation_id()).collect::<Vec<_>>();
        assert_eq!(ids, ["library", "book", "chapter", "ordinary"]);
        assert!(matches!(&rows[0], SidebarRow::Heading(title) if title == "Recurring notes"));
        assert!(annotations.iter().skip(1).all(|annotation| annotation.toc_ordinal == Some(7)));
        let mut state = ChapterState::default();
        state.set_filter("not in these notes");
        tree.prepare_annotations(&annotations, "not in these notes");
        let rows = annotation_tree_rows(&tree, &state, &annotations, "Empty");
        assert_eq!(rows, [SidebarRow::Empty("Empty")]);
    }
}

#[cfg(test)]
mod bookmark_tests {
    use super::*;
    use crate::shell::sidebar::chapter_groups::{ChapterBranch, ChapterGroups, ChapterState, SidebarRow};
    use book_model::AnnotationAnchor;
    use content_address::BookId;

    use crate::settings::SidebarTab;
    use crate::shell::annotations::session::new_bookmark;

    fn bookmarks() -> Vec<Annotation> {
        ["First place", "Second place"]
            .into_iter()
            .enumerate()
            .map(|(ordinal, name)| {
                let mut bookmark = new_bookmark(BookId::from_bytes([1; 32]), AnnotationAnchor::epub_publication_cfi("epubcfi(/6/2!/4/2/1:0)"), ordinal, 0.0);
                bookmark.set_bookmark_name(name.into());
                bookmark
            })
            .collect()
    }

    fn hierarchy() -> ChapterGroups {
        ChapterGroups {
            branches: vec![ChapterBranch {
                id: 0,
                title: "Part".into(),
                items: vec![],
                children: vec![ChapterBranch { id: 1, title: "One".into(), items: vec![0], children: vec![] }, ChapterBranch { id: 2, title: "Two".into(), items: vec![1], children: vec![] }],
            }],
            other: vec![],
        }
    }

    fn cards(tree: &ChapterState) -> Vec<&str> {
        tree.rows.iter().filter_map(|row| row.annotation_id()).collect()
    }

    #[test]
    fn tree_filter_preserves_indices_and_folds_and_selection_reveals_ancestors() {
        let bookmarks = bookmarks();
        let first = bookmarks[0].id.as_str();
        let second = bookmarks[1].id.as_str();
        let mut tree = ChapterState::default();
        tree.replace(hierarchy(), &bookmarks, "", None, SidebarTab::Bookmarks.annotation_empty_message(&[], ""));
        tree.set_expanded(1, false);
        tree.replace(hierarchy(), &bookmarks, "", None, SidebarTab::Bookmarks.annotation_empty_message(&[], ""));
        assert_eq!(cards(&tree), vec![second]);
        tree.replace(hierarchy(), &bookmarks, " FIRST ", None, SidebarTab::Bookmarks.annotation_empty_message(&[], " FIRST "));
        assert_eq!(cards(&tree), vec![first]);
        assert!(!tree.rows.iter().any(|row| matches!(row, SidebarRow::Branch(branch) if branch.id == 2)));
        tree.set_expanded(1, false);
        tree.replace(hierarchy(), &bookmarks, " FIRST ", None, SidebarTab::Bookmarks.annotation_empty_message(&[], " FIRST "));
        assert!(cards(&tree).is_empty());
        assert!(!tree.rows.iter().any(|row| matches!(row, SidebarRow::Empty(_))));
        tree.replace(hierarchy(), &bookmarks, "", None, SidebarTab::Bookmarks.annotation_empty_message(&[], ""));
        assert_eq!(cards(&tree), vec![second]);
        tree.replace(hierarchy(), &bookmarks, "", Some(first), SidebarTab::Bookmarks.annotation_empty_message(&[], ""));
        assert_eq!(cards(&tree), vec![first, second]);
        tree.set_expanded(1, false);
        tree.replace(hierarchy(), &bookmarks, "", Some(first), SidebarTab::Bookmarks.annotation_empty_message(&[], ""));
        assert_eq!(cards(&tree), vec![second], "reselecting must respect a manual fold");
        tree.replace(hierarchy(), &bookmarks, "absent", None, SidebarTab::Bookmarks.annotation_empty_message(&[], "absent"));
        assert_eq!(tree.rows, vec![SidebarRow::Empty("No bookmarks match your filter.")]);
    }

    #[test]
    fn tree_rebuilds_from_current_bookmarks_after_deletion() {
        let mut bookmarks = bookmarks();
        let surviving_id = bookmarks[1].id.clone();
        let mut tree = ChapterState::default();
        tree.replace(hierarchy(), &bookmarks, "", None, SidebarTab::Bookmarks.annotation_empty_message(&[], ""));
        bookmarks.remove(0);
        let hierarchy = ChapterGroups { branches: vec![ChapterBranch { id: 2, title: "Two".into(), items: vec![0], children: vec![] }], other: vec![] };
        tree.replace(hierarchy, &bookmarks, "second", Some(&surviving_id), SidebarTab::Bookmarks.annotation_empty_message(&[], "second"));
        assert_eq!(cards(&tree), vec![surviving_id.as_str()]);
        assert!(tree.rows.iter().any(|row| matches!(row, SidebarRow::Card { index: 0, .. })));
        bookmarks.clear();
        tree.replace(ChapterGroups::default(), &bookmarks, "", None, SidebarTab::Bookmarks.annotation_empty_message(&[], ""));
        assert_eq!(tree.rows, vec![SidebarRow::Empty("No bookmarks yet.")]);
    }
}
