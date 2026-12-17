//! Record an import tree, then use normal directory reconciliation.
use crate::database::LibraryDatabase;
use crate::placement::{finish_file_changes, FileScope};
use crate::LibraryError;
use library_database::CreatedDirectory;
use library_files::AssetStore;
use library_model::{filenames::validate_component, DirId, ROOT_DIR_ID};
use std::collections::HashMap;

pub async fn prepare_import_directories(current: &AssetStore, database: &LibraryDatabase, parent: DirId, paths: &[Vec<String>]) -> Result<HashMap<Vec<String>, DirId>, LibraryError> {
    let mut prefixes = Vec::new();
    for path in paths {
        for (index, component) in path.iter().enumerate() {
            validate_component(component)?;
            if component.starts_with('.') {
                return Err(LibraryError::from("dot-prefixed library directories are unsupported"));
            }
            prefixes.push(path[..=index].to_vec());
        }
    }
    if paths.is_empty() {
        return Ok(HashMap::new());
    }
    let storage = current.clone();
    let (mut directories, failures) = database
        .run(move |database| {
            let result = database.import_directories(parent, None, prefixes, |parent, relative, name| {
                let actual = database.native_directory_projected_path(&parent)?.unwrap_or_else(|| relative.to_owned());
                if parent != ROOT_DIR_ID && storage.import_directory_id(&actual)? != Some(parent) {
                    return Ok(Vec::new());
                }
                let requested = if actual.is_empty() { name.to_owned() } else { format!("{actual}/{name}") };
                Ok(storage
                    .import_directory_candidates(&requested)?
                    .into_iter()
                    .map(|(name, id)| {
                        let relative_path = if actual.is_empty() { name.clone() } else { format!("{actual}/{name}") };
                        CreatedDirectory { id, parent_id: parent, name, relative_path }
                    })
                    .collect())
            })?;
            Ok(result)
        })
        .await?;
    if let Some((_, error)) = failures.into_iter().next() {
        return Err(error);
    }
    let ids = directories.values().copied().collect::<Vec<_>>();
    finish_file_changes(current, database, FileScope::Directories(ids)).await.1?;
    directories.retain(|path, _| paths.contains(path));
    Ok(directories)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::LibraryDatabase;
    use library_files::AssetStore;
    use library_model::ROOT_DIR_ID;
    use std::fs;

    async fn placement(root: &std::path::Path) -> (LibraryDatabase, AssetStore) {
        let database = LibraryDatabase::open(root.join("state.sqlite")).await.unwrap();
        database.run(move |database| database.initialize_library()).await.unwrap();
        let assets = AssetStore::open(root.to_str().unwrap(), &root.join(".bokheim/private-assets"), None).unwrap();

        (database, assets)
    }

    #[tokio::test]
    async fn creates_the_whole_tree_and_reuses_it_after_reopen() {
        let root = tempfile::tempdir().unwrap();
        let paths = vec![vec!["Readest".into(), "Shelf".into()], vec!["Readest".into(), "Shelf".into(), "Rust".into()], vec!["Readest".into(), "Other".into()]];
        let first = {
            let placement = placement(root.path()).await;
            prepare_import_directories(&placement.1, &placement.0, ROOT_DIR_ID, &paths).await.unwrap()
        };
        assert!(root.path().join("Readest/Shelf/Rust").is_dir());
        assert!(root.path().join("Readest/Other").is_dir());
        let reopened = placement(root.path()).await;
        assert_eq!(first, prepare_import_directories(&reopened.1, &reopened.0, ROOT_DIR_ID, &paths).await.unwrap());
        let parent = first[&paths[0]];
        assert_eq!(first[&paths[1]], reopened.0.run(move |database| database.child_directory(&parent, "Rust")).await.unwrap().unwrap());
    }

    #[tokio::test]
    async fn foreign_folders_are_preserved_and_invalid_paths_create_nothing() {
        let root = tempfile::tempdir().unwrap();
        let placement = placement(root.path()).await;
        let invalid = vec![vec!["Valid".into()], vec!["../escape".into()]];
        assert!(prepare_import_directories(&placement.1, &placement.0, ROOT_DIR_ID, &invalid).await.is_err());
        assert!(!root.path().join("Valid").exists());
        fs::create_dir(root.path().join("Readest")).unwrap();
        fs::write(root.path().join("Readest/foreign"), b"keep").unwrap();
        let paths = vec![vec!["Readest".into(), "Shelf".into()]];
        let prepared = prepare_import_directories(&placement.1, &placement.0, ROOT_DIR_ID, &paths).await.unwrap();
        let owned_parent = prepared[&paths[0]];
        let owned_name = ("book.epub").to_owned();
        let path = placement.0.run(move |database| database.native_book_path(owned_parent, &owned_name)).await.unwrap().unwrap();
        assert!(path.as_str().starts_with("/Readest 2/Shelf/"));
        assert_eq!(fs::read(root.path().join("Readest/foreign")).unwrap(), b"keep");
    }

    #[tokio::test]
    async fn preparing_multiple_destinations_recovers_their_shared_parent_move() {
        let root = tempfile::tempdir().unwrap();
        let placement = placement(root.path()).await;
        let paths = vec![vec!["Readest".into(), "One".into()], vec!["Readest".into(), "Two".into()]];
        let original = prepare_import_directories(&placement.1, &placement.0, ROOT_DIR_ID, &paths).await.unwrap();
        let owned_name = ("Readest").to_owned();
        let parent = placement.0.run(move |database| database.child_directory(&ROOT_DIR_ID, &owned_name)).await.unwrap().unwrap();
        fs::write(root.path().join("Readest/One/notes.txt"), b"keep").unwrap();
        let owned_requested_parent = None;
        let owned_requested_name = (Some("Renamed")).map(str::to_owned);
        placement.0.run(move |database| database.move_directory(&parent, owned_requested_parent.as_ref(), owned_requested_name.as_deref())).await.unwrap();
        let renamed = vec![vec!["Renamed".into(), "One".into()], vec!["Renamed".into(), "Two".into()]];
        let prepared = prepare_import_directories(&placement.1, &placement.0, ROOT_DIR_ID, &renamed).await.unwrap();
        for (before, after) in paths.iter().zip(&renamed) {
            assert_eq!(original[before], prepared[after]);
        }
        assert!(!root.path().join("Readest").exists());
        assert_eq!(fs::read(root.path().join("Renamed/One/notes.txt")).unwrap(), b"keep");
        assert!(root.path().join("Renamed/Two").is_dir());
        assert!(placement.0.run(|database| database.native_directory_changes()).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn recovery_renaming_a_managed_folder_keeps_the_selected_identity() {
        let root = tempfile::tempdir().unwrap();
        let placement = placement(root.path()).await;
        let owned_name = "Readest".to_owned();
        let managed = placement.0.run(move |database| database.create_directory(&ROOT_DIR_ID, &owned_name)).await.unwrap().id;
        fs::create_dir(root.path().join("Readest")).unwrap();
        fs::write(root.path().join("Readest/foreign"), b"keep").unwrap();
        let paths = vec![vec!["Readest".into()], vec!["Readest".into(), "Shelf".into()]];
        let prepared = prepare_import_directories(&placement.1, &placement.0, ROOT_DIR_ID, &paths).await.unwrap();
        assert_eq!(prepared[&paths[0]], managed);
        assert_eq!(placement.0.run(|database| database.child_directory(&ROOT_DIR_ID, "Readest 2")).await.unwrap(), Some(managed));
        assert!(root.path().join("Readest 2/Shelf").is_dir());
        assert_eq!(fs::read(root.path().join("Readest/foreign")).unwrap(), b"keep");
    }

    #[tokio::test]
    async fn import_does_not_adopt_a_trashed_folder_marker() {
        let root = tempfile::tempdir().unwrap();
        let placement = placement(root.path()).await;
        let deleted = placement.0.run(move |database| database.create_directory(&ROOT_DIR_ID, &"Readest".into())).await.unwrap().id;
        crate::placement::finish_file_changes(&placement.1, &placement.0, FileScope::Books(Vec::new(), vec![deleted])).await.1.unwrap();
        placement.0.run(move |database| database.trash_directory(&deleted)).await.unwrap();
        let paths = vec![vec!["Readest".into()]];
        let prepared = prepare_import_directories(&placement.1, &placement.0, ROOT_DIR_ID, &paths).await.unwrap();
        assert_ne!(prepared[&paths[0]], deleted);
        assert_eq!(placement.0.run(|database| database.child_directory(&ROOT_DIR_ID, "Readest 2")).await.unwrap(), Some(prepared[&paths[0]]));
    }
}
