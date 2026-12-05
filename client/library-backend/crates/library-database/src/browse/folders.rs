//! Folder browsing: hierarchy, contents, facets, paths.

use crate::browse::{BrowseRow, FoldersSql, invalid_integer_column, parse_uuid_column};
use crate::query_methods::text_column;
use crate::{Database, DatabaseError};
use library_model::{BrowseHierarchy, BrowseHierarchyNode, BrowseLocation, DirId};
use std::collections::{HashMap, HashSet};

impl Database {
    pub(super) fn folder_hierarchy(&self, root: DirId, options: &super::BrowseOptions) -> Result<BrowseHierarchy, DatabaseError> {
        let tree = self.folder_tree(root, options)?;
        let count = tree.counts.get(&root).copied().unwrap_or_default();
        let name = self.browse_directory_path(&root)?.last().map_or_else(|| "Folders".to_owned(), |part| part.name.clone());
        let mut nodes = vec![BrowseHierarchyNode { row: BrowseRow { id: BrowseLocation::Folder(root), name, path: None, book_count: count.total, downloaded_book_count: count.downloaded, size_bytes: None }, parent: None, first_child: 1 }];
        let mut seen = HashSet::from([root]);
        let mut cursor = 0;
        while cursor < nodes.len() {
            let BrowseLocation::Folder(folder) = nodes[cursor].row.id else { unreachable!() };
            nodes[cursor].first_child = nodes.len();
            for row in self.folder_children(&[folder], &tree.counts, options)? {
                let BrowseLocation::Folder(folder) = row.id else { continue };
                if seen.insert(folder) {
                    nodes.push(BrowseHierarchyNode { row, parent: Some(cursor), first_child: 0 });
                }
            }
            cursor += 1;
        }
        BrowseHierarchy::new(nodes).map_err(DatabaseError::from)
    }

    pub fn browse_directory_path(&self, directory_id: &DirId) -> Result<Vec<library_model::BrowsePathSegment>, DatabaseError> {
        Ok(self.dir_path_components(directory_id)?.into_iter().map(|component| library_model::BrowsePathSegment { id: BrowseLocation::Folder(component.id), name: component.name }).collect())
    }

    /// Children of every folder in `scope`: the direct children normally, and
    /// every folder below when a search widened the scope to the subtree.
    pub(super) fn folder_children(&self, scope: &[DirId], counts: &FolderCounts, options: &super::BrowseOptions) -> Result<Vec<BrowseRow>, DatabaseError> {
        let mut folders = Vec::new();
        let mut parents = Vec::new();
        self.connection.folder_children(&json(scope)?, |row| {
            let name: String = row.get(2)?;
            if book_model::normalize_search_text(&name).contains(&options.search) {
                folders.push({
                    let id = text_column(row, 1)?;
                    BrowseRow { id: BrowseLocation::Folder(parse_uuid_column(id, 1)?), name, path: None, book_count: 0, downloaded_book_count: 0, size_bytes: None }
                });
                parents.push(row.get::<_, String>(0)?);
            }
            Ok(())
        })?;
        // Search results come from anywhere below, so each says where it lives.
        if !options.search.is_empty() {
            let mut paths = crate::placements::FolderPaths::for_directories(&self.connection, parents.iter().map(String::as_str))?;
            for (folder, parent) in folders.iter_mut().zip(parents) {
                folder.path = paths.folder(&parent)?.filter(|path| !path.is_empty()).map(str::to_owned);
            }
        }
        {
            let folders: &mut Vec<BrowseRow> = &mut folders;
            let show_empty = options.file_types == 0 && options.languages.is_empty() && !options.hide_finished;
            folders.retain_mut(|folder| {
                let count = match folder.id {
                    BrowseLocation::Folder(id) => counts.get(&id).copied().unwrap_or_default(),
                    _ => FolderCount::default(),
                };
                folder.book_count = count.total;
                folder.downloaded_book_count = count.downloaded;
                folder.size_bytes = (count.sized == count.total).then_some(count.size_bytes);
                // Empty directories stay navigable in local-only libraries and name searches.
                folder.book_count > 0 || show_empty && count.total == 0
            });
            super::ordering::sort_rows(folders, options.chip_sort);
        };
        Ok(folders)
    }

    /// Walk the live folders below `root` one level per query, then count
    /// them all in one query and add each folder's subtree up from the leaves.
    pub(super) fn folder_tree(&self, root: DirId, options: &super::BrowseOptions) -> Result<FolderTree, DatabaseError> {
        let mut folders = vec![root];
        let mut seen = HashSet::from([root]);
        let mut children = HashMap::<DirId, Vec<DirId>>::new();
        let mut level = 0..1;
        while !level.is_empty() {
            let parents = json(&folders[level.clone()])?;
            level = level.end..level.end;
            self.connection.folder_children(&parents, |row| {
                let (parent, child) = (parse_uuid_column(text_column(row, 0)?, 0)?, parse_uuid_column(text_column(row, 1)?, 1)?);
                // Each folder is visited once, so an ancestry loop cannot walk forever.
                if seen.insert(child) {
                    children.entry(parent).or_default().push(child);
                    folders.push(child);
                }
                Ok(())
            })?;
            level.end = folders.len();
        }
        let selected = json(&folders)?;
        let mut counts = FolderCounts::new();
        self.connection.folder_direct_counts(&selected, options.file_types, &options.languages, i32::from(options.hide_finished), f64::from(library_model::FINISHED_PROGRESS_THRESHOLD), |row| {
            counts.insert(parse_uuid_column(text_column(row, 0)?, 0)?, FolderCount { total: count_column(row, 1)?, downloaded: count_column(row, 2)?, size_bytes: size_column(row, 3)?, sized: count_column(row, 4)? });
            Ok(())
        })?;
        // Children follow their parents in `folders`, so going in reverse
        // completes every subtree before its parent adds it.
        for folder in folders.iter().rev() {
            let below = children.get(folder).into_iter().flatten().map(|child| counts.get(child).copied().unwrap_or_default());
            let below = below.fold(FolderCount::default(), |mut total, child| {
                total.add(child);
                total
            });
            let entry = counts.entry(*folder).or_default();
            entry.add(below);
        }

        Ok(FolderTree { folders, counts })
    }
}

/// Counts and known sizes in each folder and everything below it.
#[derive(Clone, Copy, Default)]
pub(super) struct FolderCount {
    total: usize,
    downloaded: usize,
    size_bytes: u64,
    sized: usize,
}

impl FolderCount {
    fn add(&mut self, child: Self) {
        self.total += child.total;
        self.downloaded += child.downloaded;
        self.size_bytes += child.size_bytes;
        self.sized += child.sized;
    }
}
pub(super) type FolderCounts = HashMap<DirId, FolderCount>;

/// Every live folder from a page's folder down, and their book counts.
pub(super) struct FolderTree {
    /// The page's folder first, every folder before its children.
    pub(super) folders: Vec<DirId>,
    pub(super) counts: FolderCounts,
}

impl FolderTree {
    /// Where the page looks for chips and books: its own folder, or every
    /// folder below it when searching.
    pub(super) fn scope(&self, options: &super::BrowseOptions) -> &[DirId] {
        if options.search.is_empty() { &self.folders[..1] } else { &self.folders }
    }
}

fn count_column(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<usize> {
    usize::try_from(row.get::<_, i64>(column)?).map_err(|_| invalid_integer_column(column, "folder count must not be negative"))
}

fn size_column(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<u64> {
    u64::try_from(row.get::<_, i64>(column)?).map_err(|_| invalid_integer_column(column, "folder size must not be negative"))
}

fn json(ids: &[impl serde::Serialize]) -> Result<String, DatabaseError> {
    serde_json::to_string(ids).map_err(DatabaseError::from)
}
