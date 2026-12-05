//! Measures real local query APIs on disposable snapshots, never live databases.
//! Usage: query_benchmark SNAPSHOT_DIRECTORY
use library_database::{Database, DatabaseError};
use library_model::{BrowseEntry, BrowseLocation, LibraryBrowseQuery, NotebookQuery, ROOT_DIR_ID};
use serde_json::json;
use std::{error::Error, hint::black_box, path::Path, time::Instant};

fn query(db: &Database, kind: &str, search: &str) -> Result<(usize, usize), DatabaseError> {
    let notebook = NotebookQuery { search: search.to_owned(), ..Default::default() };
    let location = match kind {
        "notebook" => BrowseLocation::Notebook(notebook.sort),
        "full_text" => BrowseLocation::TextSearch(notebook.sort),
        "folder" => BrowseLocation::Folder(ROOT_DIR_ID),
        _ => BrowseLocation::Books,
    };
    let query = LibraryBrowseQuery { location, search: search.to_owned(), file_types: vec![], languages: vec![], chip_sort: Default::default(), book_sort: Default::default(), hide_finished: false };
    let page = db.browse(&query)?;
    if kind == "full_text" {
        for book in page.entries.iter().filter_map(BrowseEntry::book).filter_map(|book| book.library_file()) {
            black_box(db.text_search_matches(&notebook, &page.revision, book, 0, 8)?);
        }
    }
    let count = page.entries.iter().filter_map(BrowseEntry::book).count();
    Ok((count, count))
}

fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let directory = std::env::args_os().nth(1).ok_or("snapshot directory required")?;
    let root = Path::new(&directory);
    let metadata: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("libraries.json"))?)?;
    for library in metadata.as_array().ok_or("library list required")? {
        let path = Path::new(library["snapshot"].as_str().ok_or("snapshot path required")?);
        // Only operate on files directly inside this explicitly supplied snapshot directory.
        if path.parent() != Some(root) {
            return Err("snapshot outside benchmark directory".into());
        }
        for kind in ["books", "folder", "notebook", "full_text"] {
            let searches: &[&str] =
                if kind == "full_text" { &["the", "och", "hist", "history", "dem", "democracy", "social", "zzzxqnevermatch"] } else { &["", "h", "hi", "his", "hist", "history", "d", "de", "dem", "democracy", "social", "zzzxqnevermatch"] };
            for &search in searches {
                let mut fresh = Vec::new();
                let mut cached = Vec::new();
                let mut rows = (0, 0);
                for _ in 0..5 {
                    // No initialization/migration; production preparation runs against the snapshot as-is.
                    let db = Database::open(path)?;
                    let started = Instant::now();
                    rows = black_box(query(&db, kind, search)?);
                    fresh.push(started.elapsed().as_secs_f64() * 1000.0);
                    let started = Instant::now();
                    black_box(query(&db, kind, search)?);
                    cached.push(started.elapsed().as_secs_f64() * 1000.0);
                }
                println!("{}", json!({"library":library["id"],"kind":kind,"query":search,"matching_books":rows.0,"page_books":rows.1,"fresh_ms":fresh,"cached_ms":cached}));
            }
        }
    }
    Ok(())
}
