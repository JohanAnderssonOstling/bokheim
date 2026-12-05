//! Materialize a selected import tree once, before opening its books.
use crate::LibraryError;
use crate::placement::prepare_directories;
use library_database::CreatedDirectory;
use library_database::DatabaseClient;
use library_files::AssetStore;
use library_model::{DirId, filenames::validate_component, portable_name_key};
use std::collections::{HashMap, HashSet};

/// Paths are relative to the selected parent. Reuse managed folders; create
/// new folders without replacing foreign entries, then flush and register
/// the complete new tree with one filesystem boundary and one DB commit.
pub async fn prepare_import_directories(current: &AssetStore, database: &DatabaseClient, parent: DirId, paths: &[Vec<String>]) -> Result<HashMap<Vec<String>, DirId>, LibraryError> {
    for path in paths {
        for component in path {
            validate_component(component)?;
            if component.starts_with('.') {
                return Err(LibraryError::from("dot-prefixed library directories are unsupported"));
            }
        }
    }
    let mut result = HashMap::new();
    if paths.is_empty() {
        return Ok(result);
    }

    // Resolve existing destinations before recovery so a managed folder
    // renamed around a foreign entry still keeps its identity. Recover
    // their shared ancestors and intersecting moves only once.
    let mut existing = HashMap::new();
    let mut directories = vec![parent];
    for components in paths {
        let mut id = parent;
        for component in components {
            let key = (id, portable_name_key(component));
            let child = match existing.get(&key) {
                Some(child) => *child,
                None => {
                    let owned_name = component.to_owned();
                    let child = database.run(move |database| database.child_directory(&id, &owned_name)).await?;
                    existing.insert(key, child);
                    child
                }
            };
            let Some(child) = child else { break };
            directories.push(child);
            id = child;
        }
    }
    directories.sort_unstable();
    directories.dedup();
    prepare_directories(current, database, &directories).await?;
    let base = database.run(move |database| database.native_directory_path(parent)).await?.ok_or("import parent is unavailable")?;
    let assets = current.for_import_batch();
    let mut children = HashMap::<(DirId, String), (DirId, String)>::new();
    let mut new_ids = HashSet::new();
    let mut created = Vec::new();
    for components in paths {
        let (mut id, mut relative) = (parent, base.clone());
        for component in components {
            let key = (id, portable_name_key(component));
            let next = match children.get(&key) {
                Some(next) => next.clone(),
                None => {
                    let child = if new_ids.contains(&id) { None } else { existing.get(&key).copied().flatten() };
                    let next = if let Some(child) = child {
                        let path = database.run(move |database| database.native_directory_path(child)).await?.ok_or("import folder is unavailable")?;
                        (child, path)
                    } else {
                        let requested = if relative.is_empty() { component.clone() } else { format!("{relative}/{component}") };
                        let mut recovered = None;
                        for (name, child) in assets.import_directory_candidates(&requested)? {
                            if !new_ids.contains(&child) && database.run(move |database| database.can_recover_import_directory(child)).await? {
                                let path = if relative.is_empty() { name.clone() } else { format!("{relative}/{name}") };
                                assets.retain_import_directory(&path, child)?;
                                recovered = Some((child, name));
                                break;
                            }
                        }
                        let (child, name) = match recovered {
                            Some(recovered) => recovered,
                            None => {
                                let child = DirId::new_v4();
                                (child, assets.create_directory(&requested, child)?)
                            }
                        };
                        let path = if relative.is_empty() { name.clone() } else { format!("{relative}/{name}") };
                        created.push(CreatedDirectory { id: child, parent_id: id, name, relative_path: path.clone() });
                        new_ids.insert(child);
                        (child, path)
                    };
                    children.insert(key, next.clone());
                    next
                }
            };
            (id, relative) = next;
        }
        result.insert(components.clone(), id);
    }
    assets.flush_import_batch().await?;
    database.run(move |database| database.register_created_directories(&created)).await?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use library_database::DatabaseClient;
    use library_files::AssetStore;
    use library_model::ROOT_DIR_ID;
    use std::fs;

    async fn placement(root: &std::path::Path) -> (DatabaseClient, AssetStore) {
        let database = DatabaseClient::open(root.join("state.sqlite")).await.unwrap();
        database.run(move |database| database.initialize_library()).await.unwrap();
        let assets = AssetStore::open(root.to_str().unwrap(), &root.join(".bokheim/private-assets")).unwrap();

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
        assert_eq!(first[&paths[1]], reopened.0.child_directory(&first[&paths[0]], "Rust").unwrap().unwrap());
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
        assert!(placement.0.native_directory_changes().unwrap().is_empty());
    }

    #[tokio::test]
    async fn recovery_renaming_a_managed_folder_keeps_the_selected_identity() {
        let root = tempfile::tempdir().unwrap();
        let placement = placement(root.path()).await;
        let owned_name = (*(&"Readest".into())).clone();
        let managed = placement.0.run(move |database| database.create_directory(&ROOT_DIR_ID, &owned_name)).await.unwrap().id;
        fs::create_dir(root.path().join("Readest")).unwrap();
        fs::write(root.path().join("Readest/foreign"), b"keep").unwrap();
        let paths = vec![vec!["Readest".into()], vec!["Readest".into(), "Shelf".into()]];
        let prepared = prepare_import_directories(&placement.1, &placement.0, ROOT_DIR_ID, &paths).await.unwrap();
        assert_eq!(prepared[&paths[0]], managed);
        assert_eq!(placement.0.child_directory(&ROOT_DIR_ID, "Readest 2").unwrap(), Some(managed));
        assert!(root.path().join("Readest 2/Shelf").is_dir());
        assert_eq!(fs::read(root.path().join("Readest/foreign")).unwrap(), b"keep");
    }

    #[tokio::test]
    async fn import_does_not_adopt_a_trashed_folder_marker() {
        let root = tempfile::tempdir().unwrap();
        let placement = placement(root.path()).await;
        let deleted = placement.0.run(move |database| database.create_directory(&ROOT_DIR_ID, &"Readest".into())).await.unwrap().id;
        crate::placement::finish_file_changes(&placement.1, &placement.0, &library_services::events::LibraryEvents::new(), Vec::new(), &[deleted], false).await.1.unwrap();
        placement.0.run(move |database| database.trash_directory(&deleted)).await.unwrap();
        assert!(!placement.0.can_recover_import_directory(deleted).unwrap());
        let paths = vec![vec!["Readest".into()]];
        let prepared = prepare_import_directories(&placement.1, &placement.0, ROOT_DIR_ID, &paths).await.unwrap();
        assert_ne!(prepared[&paths[0]], deleted);
        assert_eq!(placement.0.child_directory(&ROOT_DIR_ID, "Readest 2").unwrap(), Some(prepared[&paths[0]]));
    }

    #[tokio::test]
    async fn registration_rolls_back_the_whole_tree_on_a_stale_parent() {
        let root = tempfile::tempdir().unwrap();
        let placement = placement(root.path()).await;
        let directories = vec![
            CreatedDirectory { id: DirId::new_v4(), parent_id: ROOT_DIR_ID, name: "First".into(), relative_path: "First".into() },
            CreatedDirectory { id: DirId::new_v4(), parent_id: DirId::new_v4(), name: "Second".into(), relative_path: "Second".into() },
        ];
        assert!(placement.0.register_created_directories(&directories).is_err());
        assert!(placement.0.child_directory(&ROOT_DIR_ID, "First").unwrap().is_none());
    }
}
