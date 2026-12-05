use super::super::covers::{BrowseCovers, loaded_cover_from_jpeg};
use super::*;
use crate::library::LibrarySession;
use crate::library::operations::book_actions::run_book_command;
use gpui::RenderImage;
use gpui::{TestAppContext, VisualTestContext, size};
use library_backend::{LibraryError, client::organization::BookCommand};
use library_model::{CardKey, LibraryFileTypeFilter, ROOT_DIR_ID};
use std::cell::RefCell;
use std::sync::{Arc, Weak};
use uuid::Uuid;

fn row() -> BookCardRow {
    BookCardRow {
        source: BookSource::Library { book_id: BookId::from_bytes([7; 32]) },
        title: "A book title".into(),
        subtitle: Some("A subtitle".into()),
        author: "Writer".into(),
        progress: 0.0,
        downloaded: true,
        format_category: LibraryFileTypeFilter::Book,
        audiobook_duration_ms: None,
        size_bytes: None,
        format: None,
        added_at: 0,
        source_directory: None,
    }
}

struct CoverWindowFixture {
    view: Entity<BookCardElement>,
    shown: bool,
}

impl Render for CoverWindowFixture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::div().size_full().when(self.shown, |root| root.child(self.view.clone().cached(StyleRefinement::default().size_full())))
    }
}

#[gpui::test]
async fn reader_entry_releases_hidden_covers_without_resetting_another_browse_window(cx: &mut TestAppContext) {
    let _backend = crate::test_support::BACKEND.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (_directory, _session, library, _app_client) = LibrarySession::test_context(cx).await;
    let mut cards = Vec::new();
    let mut images = Vec::new();
    for index in 0..3 {
        let book = BookCardRow { source: BookSource::Library { book_id: BookId::from_bytes([index + 1; 32]) }, ..row() };
        let card = cx.new(|cx| BookCardView::new(book, library.clone(), Rc::new(|_, _, _| {}), false, false, cx));
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(image::RgbaImage::new(2, 3))]));
        images.push(Arc::downgrade(&image));
        card.update(cx, |card, cx| {
            card.remember_cover(image, ThumbnailResolution::CardHighDensity, cx);
            card.cover_loaded_at = Some(Instant::now() - Duration::from_secs(1));
            card.load_cover_from(ThumbnailResolution::CardHighDensity, std::future::pending(), cx);
        });
        cards.push(card);
    }
    let outgoing_view = cx.update(|cx| BookCardView::presentation(cards[0].clone(), BookCardPresentation::Grid, cx));
    let other_view = cx.update(|cx| BookCardView::presentation(cards[1].clone(), BookCardPresentation::Grid, cx));
    let outgoing = cx.open_window(size(px(240.0), px(320.0)), |_, _| CoverWindowFixture { view: outgoing_view, shown: true });
    let other = cx.open_window(size(px(240.0), px(320.0)), |_, _| CoverWindowFixture { view: other_view.clone(), shown: true });
    let mut outgoing_visual = VisualTestContext::from_window(outgoing.into(), cx);
    let mut other_visual = VisualTestContext::from_window(other.into(), cx);
    for visual in [&mut outgoing_visual, &mut other_visual] {
        visual.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
    let before = cards[1].read_with(cx, |card, _| card.cover_loaded_at);
    outgoing
        .update(cx, |view, window, cx| {
            view.shown = false;
            crate::evict_covers(window);
            cx.notify();
        })
        .unwrap();

    for _ in 0..4 {
        for visual in [&mut outgoing_visual, &mut other_visual] {
            visual.update(|window, cx| {
                let _ = window.draw(cx);
                window.simulate_next_frame(cx);
            });
        }
        cx.run_until_parked();
    }

    for index in [0, 2] {
        cards[index].read_with(cx, |card, _| {
            assert!(matches!(card.cover, CoverState::Pending));
            assert!(card.cover_load.task.is_none(), "hidden cover requests must be cancelled");
        });
        assert!(images[index].upgrade().is_none(), "hidden pixels must be released below the byte budget");
    }
    cards[1].read_with(cx, |card, _| {
        let displayed = card.cover.loaded().expect("the other window must keep its cover");
        assert!(Arc::ptr_eq(&displayed, &images[1].upgrade().unwrap()));
        assert_eq!(card.cover_loaded_at, before, "reader entry must not restart a cover fade");
        assert!(card.cover_load.task.is_some(), "displayed cover requests must keep running");
    });
    cx.update(|cx| {
        let key = cards[1].read(cx).cover_cache_key();
        let cached = cx.global_mut::<BrowseCovers>().get(&key).unwrap().0;
        assert!(Arc::ptr_eq(&cached, &images[1].upgrade().unwrap()), "displayed images must keep their shared lookup");
    });
}

#[gpui::test]
async fn cover_loads_decode_and_keep_existing_art_with_source_specific_retries(cx: &mut TestAppContext) {
    let _backend = crate::test_support::BACKEND.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (_directory, _session, library, _app_client) = LibrarySession::test_context(cx).await;
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode(&[10, 20, 30], 1, 1, image::ExtendedColorType::Rgb8).unwrap();
    let sources = [row().source, BookSource::Catalog { book_id: row().book_id().unwrap() }, BookSource::ExternalCatalog { entry: CardKey([3; 32]), downloadable: true }];
    for source in sources {
        for (result, keep_visible) in [(Ok(Some(jpeg.clone())), false), (Ok(None), true), (Ok(Some(b"broken JPEG".to_vec())), true), (Err(LibraryError::from("offline")), false)] {
            let succeeded = result.as_ref().is_ok_and(|bytes| bytes.as_ref().is_some_and(|bytes| bytes == &jpeg));
            let card = cx.new(|cx| BookCardView::new(BookCardRow { source, ..row() }, library.clone(), Rc::new(|_, _, _| {}), false, false, cx));
            let retained = Arc::new(RenderImage::new(vec![image::Frame::new(image::RgbaImage::new(2, 3))]));
            card.update(cx, |card, cx| {
                if keep_visible {
                    card.cover = CoverState::Loaded(Arc::downgrade(&retained), ThumbnailResolution::Browse);
                    card.cover_loaded_at = Some(Instant::now());
                }
                card.load_cover_from(ThumbnailResolution::CardHighDensity, async move { result }, cx);
            });
            let fade_started = card.read_with(cx, |card, _| card.cover_loaded_at);
            cx.condition(&card, |card, _| card.cover_load.task.is_none()).await;
            card.read_with(cx, |card, _| {
                if succeeded {
                    assert!(matches!(card.cover, CoverState::Loaded(_, ThumbnailResolution::CardHighDensity)));
                    assert!(card.cover_updates.is_none());
                } else {
                    assert_eq!(card.cover_updates.is_some(), matches!(source, BookSource::Library { .. } | BookSource::Catalog { .. }));
                    if keep_visible {
                        assert!(Arc::ptr_eq(&card.cover.loaded().unwrap(), &retained));
                        assert_eq!(card.cover_loaded_at, fade_started);
                    } else {
                        assert!(matches!(card.cover, CoverState::Unavailable));
                    }
                }
            });
        }
    }
}

#[gpui::test]
async fn late_cover_reads_keep_denser_shared_art_and_the_original_fade(cx: &mut TestAppContext) {
    let _backend = crate::test_support::BACKEND.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (_directory, _session, library, _app_client) = LibrarySession::test_context(cx).await;
    let first = cx.new(|cx| BookCardView::new(row(), library.clone(), Rc::new(|_, _, _| {}), false, false, cx));
    let second = cx.new(|cx| BookCardView::new(row(), library, Rc::new(|_, _, _| {}), false, false, cx));
    let image = || Arc::new(RenderImage::new(vec![image::Frame::new(image::RgbaImage::new(2, 3))]));
    let (browse, dense, late) = (image(), image(), image());
    let started = Instant::now() - Duration::from_secs(1);
    first.update(cx, |card, cx| {
        card.remember_cover(browse, ThumbnailResolution::Browse, cx);
        card.cover_loaded_at = Some(started);
    });
    second.update(cx, |card, cx| card.remember_cover(dense.clone(), ThumbnailResolution::CardHighDensity, cx));
    first.update(cx, |card, cx| card.remember_cover(late.clone(), ThumbnailResolution::Browse, cx));
    first.read_with(cx, |card, _| {
        assert!(Arc::ptr_eq(&card.cover.loaded().unwrap(), &dense), "a late thumbnail must use the denser shared cover");
        assert!(matches!(card.cover, CoverState::Loaded(_, ThumbnailResolution::CardHighDensity)));
        assert_eq!(card.cover_loaded_at, Some(started), "upgrading shared art must not restart the fade");
    });
    second.update(cx, |card, cx| card.remember_cover(late, ThumbnailResolution::CardHighDensity, cx));
    second.read_with(cx, |card, _| assert!(Arc::ptr_eq(&card.cover.loaded().unwrap(), &dense), "the first completed read at a density keeps its shared image"));
}

#[gpui::test]
async fn placement_commands_preserve_folder_sources_and_flat_selection_order(cx: &mut TestAppContext) {
    let _backend = crate::test_support::BACKEND.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (_directory, _session, library, _app_client) = LibrarySession::test_context(cx).await;
    let received = Rc::new(RefCell::new(Vec::new()));
    let requests = received.clone();
    let events: BookCardEvents = Rc::new(move |event, _, _| {
        let BookCardEvent::Place(books, source, placement) = event else { panic!("expected a placement request") };
        requests.borrow_mut().push((books, source, placement));
    });
    let source = Uuid::new_v4();
    let book = BookCardRow { source_directory: Some(source), ..row() };
    let hash = book.library_file().unwrap();
    let window = cx.add_window(|_, _| gpui::Empty);
    let mut cards = Vec::new();
    for folder_commands in [true, false] {
        let card = cx.new(|cx| BookCardView::new(book.clone(), library.clone(), events.clone(), folder_commands, !folder_commands, cx));
        window.update(cx, |_, window, cx| card.read_with(cx, |card, cx| card.commands().actions(vec![card.book.clone()], true, cx)).into_iter().find(|action| action.id == "copy").unwrap().run(window, cx)).unwrap();
        if folder_commands {
            window.update(cx, |_, window, cx| card.read_with(cx, |card, cx| card.commands().actions(vec![card.book.clone()], true, cx)).into_iter().find(|action| action.id == "move").unwrap().run(window, cx)).unwrap();
        }
        cards.push(card);
    }
    let second = BookId::from_bytes([8; 32]);
    let other = cx.new(|cx| BookCardView::new(BookCardRow { source: BookSource::Library { book_id: second }, ..book }, library, events, false, true, cx));
    let copy = cx.update(|cx| cards[1].read(cx).commands().selection_actions([&cards[1], &other, &cards[1]].into_iter().map(|card| card.read(cx).book.clone()).collect(), cx).into_iter().find(|action| action.id == "copy").unwrap());
    window.update(cx, |_, window, cx| copy.run(window, cx)).unwrap();
    assert_eq!(*received.borrow(), [(vec![hash], Some(source), FolderPlacement::Copy), (vec![hash], Some(source), FolderPlacement::Move), (vec![hash], None, FolderPlacement::Copy), (vec![hash, second], None, FolderPlacement::Copy),]);
}

#[gpui::test]
async fn menu_commands_retain_their_error_target_until_the_backend_finishes(cx: &mut TestAppContext) {
    let _backend = crate::test_support::BACKEND.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (_directory, _session, library, _app_client) = LibrarySession::test_context(cx).await;
    let card = cx.new(|cx| BookCardView::new(row(), library, Rc::new(|_, _, _| {}), false, false, cx));
    let weak = card.downgrade();
    let (released, release) = async_channel::bounded(1);
    let _subscription = cx.update(|cx| {
        cx.observe_release(&card, move |_, _| {
            let _ = released.try_send(());
        })
    });
    cx.update(|cx| run_book_command(card.read(cx).ui.clone(), BookCommand::RemoveDownload, vec![row().library_file().unwrap()], cx));
    drop(card);
    release.recv().await.unwrap();
    assert!(weak.upgrade().is_none(), "command reporting must not retain its initiating card");
}

#[gpui::test]
async fn shared_book_commands_preserve_other_placements_and_stop_on_failed_eviction(cx: &mut TestAppContext) {
    let _backend = crate::test_support::BACKEND.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (_directory, _session, library, _app_client) = LibrarySession::test_context(cx).await;
    let backend = library.backend();
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../client/library-backend/crates/book-inspection/tests/fixtures");
    assert!(backend.import_paths(ROOT_DIR_ID, ["back-matter-evidence.epub", "ocr-image-priority.epub"].map(|name| fixtures.join(name)).into(), false).await.unwrap().is_empty());
    let query = library_model::LibraryBrowseQuery {
        location: library_model::BrowseLocation::Books,
        search: String::new(),
        file_types: Vec::new(),
        chip_sort: Default::default(),
        book_sort: Default::default(),
        languages: Vec::new(),
        hide_finished: false,
    };
    let books = backend.browse(query).await.unwrap().entries.iter().filter_map(library_model::BrowseEntry::book).cloned().collect::<Vec<_>>();
    assert_eq!(books.len(), 2);
    let hashes = books.iter().map(|book| book.library_file().unwrap()).collect::<Vec<_>>();
    for read in [true, false] {
        backend.execute_books(BookCommand::SetRead(read), hashes.clone()).await.result.unwrap();
        for &hash in &hashes {
            assert_eq!(backend.book_detail(hash).await.unwrap().book.progress >= FINISHED_PROGRESS_THRESHOLD, read);
        }
    }
    // Local-only books must retain their only copy when eviction fails.
    assert!(backend.execute_books(BookCommand::RemoveDownload, hashes.clone()).await.result.is_err());
    for &hash in &hashes {
        assert!(matches!(backend.download_state(hash).await.unwrap(), DownloadState::Downloaded));
    }
    backend.create_directory(ROOT_DIR_ID, "Keep".into()).await.unwrap();
    let keep = backend.folder_destinations().await.unwrap().into_iter().find(|folder| folder.label == "Keep").unwrap().id;
    backend.copy_book_to_directory(hashes[0], Some(ROOT_DIR_ID), keep).await.unwrap();
    backend.execute_books(BookCommand::RemoveFromFolder(ROOT_DIR_ID), vec![hashes[0]]).await.result.unwrap();
    assert!(backend.trash().await.unwrap().books.is_empty(), "removing one placement must keep the book in its other folder");
    assert_eq!(backend.book_detail(hashes[0]).await.unwrap().source_directory_id, Some(keep.to_string()));
    backend.execute_books(BookCommand::Trash, hashes.clone()).await.result.unwrap();
    assert_eq!(backend.trash().await.unwrap().books.len(), 2);
    backend.restore_book(hashes[0]).await.unwrap();
    backend.execute_books(BookCommand::Trash, vec![hashes[0]]).await.result.unwrap();
    assert_eq!(backend.trash().await.unwrap().books.len(), 2);
}
