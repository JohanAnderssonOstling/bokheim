//! Direct local evidence changes for an explicit, verified content-root move.
use super::observations::{self, Revision};
use crate::placements::{FolderPaths, stored_book_path};
use crate::{Database, DatabaseError};
use content_address::BookId;
use library_model::{DirId, PublishedStagedBook, RelativeBookPath};
use std::collections::HashMap;

impl Database {
    /// Preserve transfer requests and remote state. Only verified
    /// relocated files retain local availability; no old path is trusted at the
    /// new root merely because a different file exists there.
    /// Commit the registry root only after preparing the database transaction.
    /// An ordinary preparation or registry error rolls the database changes back.
    pub fn relocate_native_root<T>(&self, files: &[(String, String)], directories: &[(DirId, String)], commit_root: impl FnOnce() -> Result<T, DatabaseError>) -> Result<T, DatabaseError> {
        self.write(|tx| {
            let mut paths = HashMap::<RelativeBookPath, RelativeBookPath>::new();
            for (old, new) in files {
                paths.insert(stored_book_path(old)?, stored_book_path(new)?);
            }
            let placements = tx
                .prepare("SELECT b.content_hash,bd.dir_id,bd.file_name,p.relative_path FROM book_dir bd JOIN book b ON b.row_id=bd.book_row_id LEFT JOIN local_file_projection p ON p.content_hash=b.content_hash AND p.dir_id=bd.dir_id")?
                .query_map([], |row| Ok((row.get::<_, BookId>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, Option<String>>(3)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            let mut folders = FolderPaths::for_directories(tx, placements.iter().map(|(_, id, _, _)| id.as_str()))?;
            let mut relocated = Vec::new();
            for (book, directory, name, observed) in &placements {
                let desired = folders.placement(directory, name)?;
                let observed = observed.as_ref().map(|path| stored_book_path(path)).transpose()?;
                if let Some(new) = observed.as_ref().and_then(|path| paths.get(path)).or_else(|| desired.as_ref().and_then(|path| paths.get(path))) {
                    relocated.push((*book, directory.clone(), new.clone()));
                }
            }
            // Retained observations can outlive their logical placement.
            let retained = tx
                .prepare("SELECT content_hash,dir_id,relative_path,physical_size_bytes FROM local_file_projection")?
                .query_map([], |row| Ok((row.get::<_, BookId>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, Option<i64>>(3)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            tx.execute_batch(
                "UPDATE book_dir SET is_downloaded=0,local_hash=NULL;
                              DELETE FROM local_file_projection;
                              DELETE FROM local_directory_projection;
                              UPDATE book_transfer SET cover_state='pending' WHERE cover_state='ready';",
            )?;
            for (book, directory, old, size) in retained {
                if let Some(new) = paths.get(&stored_book_path(&old)?) {
                    tx.execute("INSERT OR IGNORE INTO local_file_projection(content_hash,dir_id,relative_path,physical_size_bytes) VALUES(?1,?2,'/'||ltrim(?3,'/'),?4)", (book, directory, new.as_str(), size))?;
                }
            }
            for (directory, path) in directories {
                tx.execute("INSERT INTO local_directory_projection(dir_id,relative_path) VALUES(?1,'/'||ltrim(?2,'/'))", (directory.to_string(), &path))?;
            }
            for (book, directory, path) in relocated {
                let publication = PublishedStagedBook { physical_size_bytes: None, name: path.file_name().to_owned(), relative_path: path.to_string(), published: false, fingerprint: None };
                observations::record_file(tx, &directory, &book, &publication, Revision::Retained)?;
            }
            tx.execute("UPDATE book_dir SET size_bytes=NULL WHERE is_downloaded=0", [])?;
            commit_root()
        })
    }
}
