//! The publication tree and its resolved source locations, shared by readers
//! and annotation exports. UI rows and format-specific parsers adapt this index.

use book_model::{BookTocEntry, BookLocation};
use std::collections::{HashMap, HashSet};

/// A destination's entry is its preorder position in the full publisher tree.
/// Its position in the resolutions vector is the persisted resolved ordinal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedTocEntry {
    pub entry: usize,
    pub document: usize,
    pub anchor: Option<String>,
}

pub type TocResolution = (usize, Option<String>);
pub type TocSourcePositions = HashMap<usize, Vec<(Vec<usize>, usize)>>;

/// The publisher's tree and the indexes used by contents, bookmarks, and
/// exports. Resolved ordinals retain their mapping to full-tree entry order.
#[derive(Default)]
pub struct BookToc {
    pub entries: Vec<BookTocEntry>,
    pub resolutions: Vec<ResolvedTocEntry>,
    pub source_positions: TocSourcePositions,
    pub document_count: usize,
    entry_paths: Vec<Vec<usize>>,
    by_target: HashMap<BookLocation, usize>,
    resolved_by_entry: HashMap<usize, usize>,
    pub(super) packages: HashMap<Vec<usize>, usize>,
}

impl BookToc {
    pub fn new(entries: Vec<BookTocEntry>, resolutions: Vec<ResolvedTocEntry>) -> Self {
        let document_count = resolutions.iter().map(|entry| entry.document + 1).max().unwrap_or(0);
        fn index(entries: &[BookTocEntry], path: &mut Vec<usize>, paths: &mut Vec<Vec<usize>>, targets: &mut HashMap<BookLocation, usize>) {
            for (child, entry) in entries.iter().enumerate() {
                path.push(child);
                targets.entry(entry.target.clone()).or_insert(paths.len());
                paths.push(path.clone());
                index(&entry.children, path, paths, targets);
                path.pop();
            }
        }
        let mut toc = Self { entries, resolutions, document_count, ..Self::default() };
        index(&toc.entries, &mut Vec::new(), &mut toc.entry_paths, &mut toc.by_target);
        toc.resolved_by_entry = toc.resolutions.iter().enumerate().filter_map(|(ordinal, resolved)| Some((toc.ordinal_for_target(&toc.entry(resolved.entry)?.target)?, ordinal))).rev().collect();
        toc
    }

    /// Publisher ordinals and resolved ordinals remain distinct, including duplicates.
    pub fn entry(&self, ordinal: usize) -> Option<&BookTocEntry> {
        let (first, children) = self.entry_paths.get(ordinal)?.split_first()?;
        let mut entry = self.entries.get(*first)?;
        for child in children {
            entry = entry.children.get(*child)?;
        }
        Some(entry)
    }

    pub fn ordinal_for_target(&self, target: &BookLocation) -> Option<usize> {
        self.by_target.get(target).copied()
    }

    pub fn resolved_ordinal_for_target(&self, target: &BookLocation) -> Option<usize> {
        self.resolved_ordinal_for_entry(self.ordinal_for_target(target)?)
    }

    pub fn resolved_ordinal_for_entry(&self, entry: usize) -> Option<usize> {
        self.resolved_by_entry.get(&entry).copied()
    }

    pub fn resolved_entry(&self, ordinal: usize) -> Option<&BookTocEntry> {
        self.entry(self.resolutions.get(ordinal)?.entry)
    }

    pub fn resolved_entries(&self) -> impl Iterator<Item = &BookTocEntry> {
        self.resolutions.iter().filter_map(|resolved| self.entry(resolved.entry))
    }

    /// Nearest preceding source anchor, then a document entry, then the first
    /// same-document link, then the final entry in a preceding document.
    pub fn ordinal_for_position(&self, document: usize, path: &[usize]) -> Option<usize> {
        if document >= self.document_count {
            return None;
        }
        self.source_positions
            .get(&document)
            .and_then(|positions| positions.iter().filter(|(anchor, _)| anchor.as_slice() <= path).max_by(|(left, _), (right, _)| left.cmp(right)).map(|(_, ordinal)| *ordinal))
            .or_else(|| self.resolutions.iter().position(|entry| entry.document == document && entry.anchor.is_none()))
            .or_else(|| self.resolutions.iter().position(|entry| entry.document == document))
            .or_else(|| self.resolutions.iter().enumerate().filter(|(_, entry)| entry.document < document).max_by_key(|(ordinal, entry)| (entry.document, *ordinal)).map(|(ordinal, _)| ordinal))
    }

    /// Navigable roots are chapters; unresolved headings delegate to children.
    pub fn chapter_ordinals(&self) -> Vec<usize> {
        fn visit(toc: &BookToc, entries: &[BookTocEntry], result: &mut Vec<usize>) {
            for entry in entries {
                if let Some(ordinal) = toc.resolved_ordinal_for_target(&entry.target) {
                    if !result.contains(&ordinal) {
                        result.push(ordinal);
                    }
                } else {
                    visit(toc, &entry.children, result);
                }
            }
        }
        let mut result = Vec::new();
        visit(self, &self.entries, &mut result);
        result
    }

    pub fn resolve(entries: &[BookTocEntry], resolve: impl Fn(&str) -> Option<TocResolution>) -> Vec<ResolvedTocEntry> {
        toc_entries(entries)
            .enumerate()
            .filter_map(|(entry, (_, node))| {
                let (document, anchor) = resolve(node.target.document()?)?;
                Some(ResolvedTocEntry { entry, document, anchor })
            })
            .collect()
    }

    /// Hrefs resolve from the publication root. Empty headings and ambiguous
    /// document names must not acquire a destination.
    pub fn resolve_publication_href(href: &str, documents: &[String], resolve: impl Fn(&str) -> String) -> Option<TocResolution> {
        let (path, fragment) = href.split_once('#').unwrap_or((href, ""));
        if path.is_empty() {
            return None;
        }
        let uri = resolve(path);
        let mut matches = documents.iter().enumerate().filter(|(_, document)| resolve(document) == uri).map(|(index, _)| index);
        let document = matches.next()?;
        matches.next().is_none().then(|| (document, (!fragment.is_empty()).then(|| fragment.to_owned())))
    }

    /// Read each relevant fragment document once. Exports may restrict this
    /// further to the documents addressed by their annotation CFIs.
    pub fn collect_source_positions(resolutions: &[ResolvedTocEntry], documents: &[String], needed: Option<&HashSet<usize>>, mut read: impl FnMut(usize, &str) -> Option<Vec<(Vec<usize>, usize)>>) -> TocSourcePositions {
        let mut positions = HashMap::new();
        for (index, uri) in documents.iter().enumerate() {
            if needed.is_some_and(|needed| !needed.contains(&index)) || !resolutions.iter().any(|entry| entry.document == index && entry.anchor.is_some()) {
                continue;
            }
            if let Some(paths) = read(index, uri) {
                positions.insert(index, paths);
            }
        }
        positions
    }

    /// Parsers supply source paths, while TOC order determines their ordinals.
    pub fn positions_for_anchors(resolutions: &[ResolvedTocEntry], document: usize, path: impl Fn(&str) -> Option<Vec<usize>>) -> Vec<(Vec<usize>, usize)> {
        resolutions.iter().enumerate().filter(|(_, entry)| entry.document == document).filter_map(|(ordinal, entry)| Some((path(entry.anchor.as_deref()?)?, ordinal))).collect()
    }
}

/// Visit every publisher entry in preorder as `(depth, entry)`, including
/// unresolved headings. Traversal borrows the tree without a persistent index.
pub fn toc_entries(entries: &[BookTocEntry]) -> impl Iterator<Item = (usize, &BookTocEntry)> {
    let mut pending: Vec<_> = entries.iter().rev().map(|entry| (0, entry)).collect();
    std::iter::from_fn(move || {
        let (depth, entry) = pending.pop()?;
        pending.extend(entry.children.iter().rev().map(|entry| (depth + 1, entry)));
        Some((depth, entry))
    })
}
