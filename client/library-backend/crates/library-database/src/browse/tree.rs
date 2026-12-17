//! One read schema and tree implementation for folders and subject routes.
use super::books::BookQuery;
use super::{BrowseOptions, invalid_integer_column, ordering, parse_uuid_column};
use crate::query_methods::text_column;
use crate::{Database, DatabaseError, SqlParam};
use library_model::{BrowseHierarchy, BrowseHierarchyNode, BrowseLocation, BrowsePathSegment, BrowseRow, DirId, ROOT_DIR_ID};
use rusqlite::{
    Row,
    types::{Value, ValueRef},
};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Folders,
    Subjects,
    Catalog,
}

impl Source {
    fn of(location: BrowseLocation) -> Result<Self, DatabaseError> {
        match location {
            BrowseLocation::Folder(_) => Ok(Self::Folders),
            BrowseLocation::Subject(_) => Ok(Self::Subjects),
            BrowseLocation::Catalog(_) => Ok(Self::Catalog),
            _ => Err(DatabaseError::from("browse location has no tree")),
        }
    }

    fn root(self) -> BrowseLocation {
        match self {
            Self::Folders => BrowseLocation::Folder(ROOT_DIR_ID),
            Self::Subjects => BrowseLocation::Subject(0),
            Self::Catalog => BrowseLocation::Catalog(0),
        }
    }

    fn location(self, row: &Row<'_>, column: usize) -> rusqlite::Result<BrowseLocation> {
        Ok(match self {
            Self::Folders => BrowseLocation::Folder(parse_uuid_column(text_column(row, column)?, column)?),
            Self::Subjects => BrowseLocation::Subject(row.get(column)?),
            Self::Catalog => BrowseLocation::Catalog(row.get(column)?),
        })
    }

    fn relations(self, recursive: bool) -> String {
        let source = match self {
            Self::Folders => "nodes(id,parent_id,name) AS NOT MATERIALIZED (
                SELECT id,parent_id,CASE WHEN id=:global_root THEN 'Folders' ELSE name END FROM dir WHERE deleted_at IS NULL
            ), memberships(node_id,book_id,directory_id) AS NOT MATERIALIZED (
                SELECT p.dir_id,p.book_row_id,p.dir_id FROM book_dir p JOIN dir d ON d.id=p.dir_id AND d.deleted_at IS NULL WHERE p.deleted_at IS NULL
            )"
            .to_owned(),
            Self::Subjects | Self::Catalog => String::from(
                "nodes(id,parent_id,name) AS NOT MATERIALIZED (
                SELECT r.route_id,r.parent_route_id,(SELECT c.preferred_label FROM curated.concept c WHERE c.concept_id=r.concept_id) FROM curated.unified_concept_route r
            ), memberships(node_id,book_id,directory_id) AS NOT MATERIALIZED (
                SELECT r.route_id,a.book_row_id,NULL FROM book_unified_concept a JOIN curated.unified_concept_route r ON r.concept_id=a.concept_id
            )",
            ),
        };
        let descendants = if recursive { "UNION SELECT n.id FROM scope s CROSS JOIN nodes n ON n.parent_id=s.id WHERE :folders OR n.id IN (SELECT id FROM available)" } else { "" };
        format!(
            ", {source}, available(id) AS (
            SELECT node_id FROM memberships UNION SELECT n.parent_id FROM available a JOIN nodes n ON n.id=a.id WHERE n.parent_id IS NOT NULL
        ), scope(id) AS (SELECT :root WHERE NOT :folders OR EXISTS(SELECT 1 FROM nodes WHERE id=:root) {descendants})"
        )
    }
}

fn id(location: BrowseLocation) -> Value {
    match location {
        BrowseLocation::Folder(id) => Value::Text(id.to_string()),
        BrowseLocation::Subject(id) | BrowseLocation::Catalog(id) => Value::Integer(id),
        _ => unreachable!("tree location was checked at admission"),
    }
}

struct Node {
    parent: Option<BrowseLocation>,
    row: BrowseRow,
    preferred: bool,
}

pub(super) struct Tree {
    root: BrowseLocation,
    source: Source,
    pub(super) path: Vec<BrowsePathSegment>,
    nodes: HashMap<BrowseLocation, Node>,
    children: HashMap<BrowseLocation, Vec<BrowseLocation>>,
}

impl Tree {
    pub(super) fn children(&self, parent: BrowseLocation, options: &BrowseOptions) -> Vec<BrowseRow> {
        let mut scope = self.children.get(&parent).cloned().unwrap_or_default();
        if !options.search.is_empty() {
            let mut cursor = 0;
            while cursor < scope.len() {
                if let Some(children) = self.children.get(&scope[cursor]) {
                    scope.extend_from_slice(children);
                }
                cursor += 1;
            }
        }
        let mut rows = Vec::new();
        for id in scope {
            let node = &self.nodes[&id];
            if !options.search.is_empty() && !book_model::normalize_search_text(&node.row.name).contains(&options.search) {
                continue;
            }
            let mut row = node.row.clone();
            if !options.search.is_empty() {
                let mut path = Vec::new();
                let mut ancestor = node.parent;
                while let Some(current) = ancestor.filter(|&current| current != self.root) {
                    let Some(node) = self.nodes.get(&current) else { break };
                    path.push(node.row.name.as_str());
                    ancestor = node.parent;
                }
                path.reverse();
                if self.source == Source::Folders {
                    path.splice(0..0, self.path.iter().map(|part| part.name.as_str()));
                }
                row.path = (!path.is_empty()).then(|| path.join(" \u{203a} "));
            }
            rows.push(row);
        }
        rows.sort_by_key(|row| row.id);
        ordering::sort_rows(&mut rows, options.chip_sort);
        if self.source == Source::Catalog {
            ordering::prefer_rows(&mut rows, &|row| self.nodes[&row.id].preferred);
        }
        rows
    }

    pub(super) fn hierarchy(&self, options: &BrowseOptions) -> Result<BrowseHierarchy, DatabaseError> {
        let mut root = self.nodes[&self.root].row.clone();
        root.size_bytes = None;
        let mut nodes = vec![BrowseHierarchyNode { row: root, parent: None, first_child: 1 }];
        let mut cursor = 0;
        while cursor < nodes.len() {
            nodes[cursor].first_child = nodes.len();
            for row in self.children(nodes[cursor].row.id, options) {
                nodes.push(BrowseHierarchyNode { row, parent: Some(cursor), first_child: 0 });
            }
            cursor += 1;
        }
        BrowseHierarchy::new(nodes).map_err(DatabaseError::from)
    }
}

impl BookQuery<'_> {
    fn read_tree(&self, root: BrowseLocation, recursive: bool, sql: &str, parameters: &[(&str, &SqlParam<'_>)], read: impl FnMut(&Row<'_>) -> rusqlite::Result<()>) -> Result<(), DatabaseError> {
        let source = Source::of(root)?;
        if source == Source::Catalog {
            crate::attach_taxonomy(self.connection)?;
        }
        let root = id(root);
        let global_root = id(source.root());
        let folders = source == Source::Folders;
        let show_empty = folders && self.options.file_types == 0 && self.options.languages.is_empty() && !self.options.hide_finished && !self.options.downloaded_only;
        let mut arguments: Vec<(&str, &SqlParam<'_>)> = vec![(":root", &root), (":global_root", &global_root), (":folders", &folders), (":show_empty", &show_empty)];
        arguments.extend_from_slice(parameters);
        self.read(&format!("{} {sql}", source.relations(recursive)), &arguments, read)
    }

    pub(super) fn tree(&self, root: BrowseLocation) -> Result<Tree, DatabaseError> {
        let source = Source::of(root)?;
        let mut nodes = HashMap::new();
        self.read_tree(
            root,
            true,
            ", member_nodes(book,node,downloaded,size,preferred) AS (
                SELECT e.row_id,m.node_id,e.downloaded,e.size_bytes,e.source_priority=0
                FROM scope s CROSS JOIN memberships m ON m.node_id=s.id CROSS JOIN eligible e ON e.row_id=m.book_id
                UNION SELECT w.book,n.parent_id,w.downloaded,w.size,w.preferred FROM member_nodes w
                JOIN nodes n ON n.id=w.node WHERE w.node!=:root AND n.parent_id IS NOT NULL
            ), totals AS (
                SELECT node,count(*) AS books,sum(downloaded) AS downloaded,
                    COALESCE(sum(CASE WHEN size>0 THEN size ELSE 0 END),0) AS bytes,
                    count(CASE WHEN size>0 THEN book END) AS sized,max(preferred) AS preferred
                FROM member_nodes GROUP BY node
            )
            SELECT COALESCE(n.id,s.id),n.parent_id,COALESCE(n.name,'Subject'),COALESCE(t.books,0),COALESCE(t.downloaded,0),COALESCE(t.bytes,0),COALESCE(t.sized,0),COALESCE(t.preferred,0)
            FROM scope s LEFT JOIN nodes n ON n.id=s.id LEFT JOIN totals t ON t.node=s.id
            WHERE :show_empty OR s.id=:root OR t.books>0",
            &[],
            |row| {
                let location = source.location(row, 0)?;
                let parent = if matches!(row.get_ref(1)?, ValueRef::Null) { None } else { Some(source.location(row, 1)?) };
                let total = count(row, 3)?;
                let size = u64::try_from(row.get::<_, i64>(5)?).map_err(|_| invalid_integer_column(5, "tree size must not be negative"))?;
                nodes.insert(
                    location,
                    Node {
                        parent,
                        row: BrowseRow { id: location, name: row.get(2)?, path: None, book_count: total, downloaded_book_count: count(row, 4)?, size_bytes: (source == Source::Folders && count(row, 6)? == total).then_some(size) },
                        preferred: row.get(7)?,
                    },
                );
                Ok(())
            },
        )?;
        nodes.entry(root).or_insert_with(|| Node {
            parent: None,
            row: BrowseRow { id: root, name: if source == Source::Folders { "Folders" } else { "Subject" }.into(), path: None, book_count: 0, downloaded_book_count: 0, size_bytes: None },
            preferred: false,
        });
        let mut children = HashMap::<_, Vec<_>>::new();
        for (&location, node) in &nodes {
            if location != root
                && let Some(parent) = node.parent
            {
                children.entry(parent).or_default().push(location);
            }
        }
        let path = self.tree_paths(root, &[id(root)])?.pop().unwrap_or_default();
        Ok(Tree { root, source, path, nodes, children })
    }

    pub(super) fn tree_books(&self, root: BrowseLocation, recursive: bool) -> Result<Vec<(i64, Option<DirId>)>, DatabaseError> {
        let sql = format!(
            "SELECT DISTINCT e.row_id,m.directory_id FROM scope s CROSS JOIN memberships m ON m.node_id=s.id
            CROSS JOIN eligible e ON e.row_id=m.book_id WHERE :search='' OR text_match=1 ORDER BY {},m.directory_id",
            self.order()
        );
        let mut books = Vec::new();
        self.read_tree(root, recursive, &sql, &[], |row| {
            let directory = row.get::<_, Option<String>>(1)?.map(|value| parse_uuid_column(&value, 1)).transpose()?;
            books.push((row.get(0)?, directory));
            Ok(())
        })?;
        Ok(books)
    }

    fn tree_paths(&self, root: BrowseLocation, leaves: &[Value]) -> Result<Vec<Vec<BrowsePathSegment>>, DatabaseError> {
        let source = Source::of(root)?;
        let leaves = leaves
            .iter()
            .map(|value| match value {
                Value::Text(value) => serde_json::Value::String(value.clone()),
                Value::Integer(value) => (*value).into(),
                _ => unreachable!("tree id is a string or integer"),
            })
            .collect::<Vec<_>>();
        let leaves = serde_json::to_string(&leaves)?;
        let mut paths = BTreeMap::<BrowseLocation, Vec<BrowsePathSegment>>::new();
        self.read_tree(
            root,
            false,
            ", ancestry(leaf,id,depth) AS (
                SELECT value,value,0 FROM json_each(:leaves)
                UNION ALL SELECT a.leaf,n.parent_id,a.depth+1 FROM ancestry a JOIN nodes n ON n.id=a.id WHERE a.id!=:global_root AND n.parent_id IS NOT NULL
            ) SELECT a.leaf,n.id,n.name FROM ancestry a JOIN nodes n ON n.id=a.id
            WHERE n.id!=:global_root ORDER BY a.leaf,a.depth DESC",
            &[(":leaves", &leaves)],
            |row| {
                paths.entry(source.location(row, 0)?).or_default().push(BrowsePathSegment { id: source.location(row, 1)?, name: row.get(2)? });
                Ok(())
            },
        )?;
        Ok(paths.into_values().collect())
    }

    pub(super) fn book_tree_paths(&self, root: BrowseLocation, book: i64) -> Result<Vec<Vec<BrowsePathSegment>>, DatabaseError> {
        let mut leaves = Vec::new();
        self.read_tree(root, false, "SELECT DISTINCT node_id FROM memberships WHERE book_id=:book", &[(":book", &book)], |row| {
            leaves.push(row.get(0)?);
            Ok(())
        })?;
        self.tree_paths(root, &leaves)
    }
}

impl Database {
    pub fn browse_directory_path(&self, directory: &DirId) -> Result<Vec<BrowsePathSegment>, DatabaseError> {
        Ok(self.book_query(None, &BrowseOptions::default())?.tree_paths(BrowseLocation::Folder(*directory), &[id(BrowseLocation::Folder(*directory))])?.pop().unwrap_or_default())
    }
}

fn count(row: &Row<'_>, column: usize) -> rusqlite::Result<usize> {
    usize::try_from(row.get::<_, i64>(column)?).map_err(|_| invalid_integer_column(column, "tree count must fit in usize"))
}

#[cfg(test)]
mod tests;
