use super::*;
use gpui::px;
use library_model::LibraryTrashView;

fn book(index: usize, deleted_at: i64) -> TrashedBook {
    let mut hash = [0; 32];
    hash[..8].copy_from_slice(&(index as u64).to_le_bytes());
    TrashedBook { book_id: BookId::from_bytes(hash), title: format!("Book {index}"), author: "Writer".into(), format: "EPUB".into(), deleted_at }
}

#[test]
fn items_sort_once_and_search_filters_indices() {
    let now = 20 * 86_400_000;
    let contents = LibraryTrashView {
        books: vec![book(0, now - 8 * 86_400_000), book(1, now - 1_000), book(2, now - 2 * 86_400_000)],
        folders: vec![TrashedFolder { id: DirId::from_u128(42), name: "Folder".into(), parent_name: None, deleted_at: now - 500 }],
    };
    let mut list = TrashList::default();
    list.install(contents, "");
    assert_eq!(list.items().iter().map(TrashItem::key).collect::<Vec<_>>(), [TrashKey::Folder(DirId::from_u128(42)), TrashKey::Book(book(1, now).book_id), TrashKey::Book(book(2, now).book_id), TrashKey::Book(book(0, now).book_id)]);
    list.filter("  BoOk 0  ");
    assert_eq!(list.visible, [3]);
    assert_eq!(list.visible_items().next().unwrap().key(), TrashKey::Book(book(0, now).book_id));
    list.filter("no matches");
    assert!(list.visible.is_empty());
}

#[test]
fn unchanged_filter_preserves_scroll() {
    let contents = LibraryTrashView { books: vec![book(0, 0)], folders: Vec::new() };
    let mut list = TrashList::default();
    list.install(contents, "");
    list.state.0.borrow().base_handle.set_offset(gpui::point(px(0.0), px(-5.0)));
    list.filter("");
    assert_eq!(list.state.0.borrow().base_handle.offset().y, px(-5.0));
}
