//! Commands chosen by the browse page for its selected or context-menu items.

use gpui::{App, Entity};
use library_model::{BookLocator, BrowseLocation, DirId};
use ui_text::text;

use super::folder_actions::{FolderActions, targets_from_items};
use super::listing::{BrowseItem, can_download};
use super::navigator::BrowseNavigator;
use crate::NewWindowTarget;
use crate::library::widgets::SelectionAction;

pub(super) fn selection_actions(navigator: &BrowseNavigator, folder_actions: Option<Entity<FolderActions>>, source: Option<DirId>, items: &[BrowseItem], cx: &App) -> Vec<SelectionAction> {
    let book_commands = navigator.listing.commands();
    let books = items.iter().filter_map(BrowseItem::book).cloned().collect::<Vec<_>>();
    if source.is_none() && items.iter().all(|item| matches!(item, BrowseItem::Book(_))) {
        return book_commands.selection_actions(books, cx);
    }
    let mut commands = Vec::new();
    if crate::native_windows_available() && (source.is_some() || items.len() == 1) {
        let library_id = navigator.library_id();
        let windows = items
            .iter()
            .filter_map(|item| match item {
                BrowseItem::Child { row, .. } => match row.id {
                    BrowseLocation::Folder(directory_id) if source.is_some() => Some(NewWindowTarget::Folder { library_id, directory_id, title: row.name.clone() }),
                    BrowseLocation::Notebook(_) | BrowseLocation::TextSearch(_) => None,
                    location if items.len() == 1 => Some(NewWindowTarget::Subject { library_id, location, label: ui_components::browse_location_label(row.id, &row.name).to_owned() }),
                    _ => None,
                },
                BrowseItem::Book(book) => Some(NewWindowTarget::Book { locator: BookLocator::new(library_id, book.book_id()?), title: book.title.clone() }),
            })
            .collect::<Vec<_>>();
        if !windows.is_empty() {
            commands.push(SelectionAction::new_window(move |window, cx| {
                for target in &windows {
                    window.dispatch_action(Box::new(crate::OpenInNewWindow(target.clone())), cx);
                }
            }));
        }
    }
    let catalog_queries =
        items.iter().filter_map(BrowseItem::child).filter(|row| row.book_count > 0 && matches!(row.id, BrowseLocation::Catalog(_) | BrowseLocation::CatalogAuthor(_))).map(|row| navigator.child_query(row.id)).collect::<Vec<_>>();
    if !catalog_queries.is_empty() {
        commands.push(book_commands.catalog_download_action(catalog_queries, books));
        return commands;
    }
    let book_download = book_commands.download_action(&books, cx);
    let queries = items.iter().filter_map(BrowseItem::child).filter(|row| can_download(row)).map(|row| navigator.child_query(row.id)).collect::<Vec<_>>();
    if queries.is_empty() {
        commands.extend(book_download);
    } else {
        let ui = book_commands.ui;
        commands.push(SelectionAction::download(text!(browse::download_to_this_device_2), ui_components::download_glyph(), move |window, cx| {
            for query in &queries {
                ui.set_browse_downloaded(query.clone(), true, cx);
            }
            if let Some(action) = &book_download {
                action.run(window, cx);
            }
        }));
    }
    if let Some((actions, targets)) = folder_actions.zip(source.and_then(|source| targets_from_items(items, source))) {
        commands.extend(FolderActions::selection_actions(actions, targets, items, cx));
    }
    commands
}
