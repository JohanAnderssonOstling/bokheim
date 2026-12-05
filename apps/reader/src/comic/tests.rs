use super::*;
use crate::settings::SidebarTab;
use crate::shell::reader::{Document, ReaderView};
use book_content::comic::ComicBook;
use gpui::{Entity, TestAppContext, VisualTestContext, point, size};
use image::{DynamicImage, ImageFormat, RgbaImage};
use library_backend::BookId;
use library_model::BookLocator;
use std::io::{Cursor, Write};
use std::rc::Rc;
use zip::{ZipWriter, write::SimpleFileOptions};

fn setup(cx: &mut TestAppContext) -> (Entity<ReaderView>, &mut VisualTestContext) {
    cx.update(gpui_component::init);
    cx.update(|cx| cx.set_global(crate::settings::ReaderSettings { preferences: Default::default(), save: Rc::new(|_, _, _| {}) }));
    let mut image = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(RgbaImage::new(400, 1000)).write_to(&mut image, ImageFormat::Png).unwrap();
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..8 {
        archive.start_file(format!("{index}.png"), SimpleFileOptions::default()).unwrap();
        archive.write_all(image.get_ref()).unwrap();
    }
    let book = ComicBook::open_reader(archive.finish().unwrap()).unwrap();
    let reader = futures_lite::future::block_on(book.into_reader()).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let launch = app::host::BackendLaunch::initialize(app::AppDataLocation::native_path(directory.path())).unwrap();
    let (backend, _) = app::AppClient::start_native(launch).unwrap();
    let library = futures_lite::future::block_on(backend.management.library_for_import(None)).unwrap();
    futures_lite::future::block_on(backend.management.delete_library(*library.id())).unwrap();
    let (root, visual) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| {
            let library = Rc::new(library);
            let locator = BookLocator::new(*library.id(), BookId::from_bytes([0; 32]));
            let document = Document::Comic(cx.new(|cx| ComicDocument::new(reader, 0, cx)));
            let view = ReaderView::new(
                document,
                locator,
                "Comic navigation test".into(),
                library,
                Rc::new(move |_, _| {
                    let _ = &directory;
                }),
                window,
                cx,
            );
            let Document::Comic(document) = &view.document else { unreachable!() };
            document.update(cx, |document, cx| {
                document.zoom = Zoom::FitWidth;
                document.position_changed(cx);
            });
            view
        });
        gpui_component::Root::new(view, window, cx)
    });
    let view = visual.update(|_, cx| root.read(cx).view().clone().downcast::<ReaderView>().ok().unwrap());
    visual.simulate_resize(size(px(852.0), px(600.0)));
    visual.run_until_parked();
    (view, visual)
}

#[gpui::test]
fn turns_reveal_tall_pages_and_scrolling_paints_neighboring_pages(cx: &mut TestAppContext) {
    let (view, visual) = setup(cx);
    view.update(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        document.clone().update(cx, |view, cx| {
            assert!([0, 1].iter().all(|index| view.pages.get(index).and_then(Weak::upgrade).is_some()), "visible pages and the following page are decoded");
            view.turn_page(true, cx);
            assert_eq!(view.current_page, 0);
            assert!((view.flow().scroll_top(view.current_page, view.scroll_y) - 600.0).abs() < 0.01);
            view.scroll(0.0, -1350.0, cx);
            assert_eq!(view.current_page, 0);
        });
    });
    visual.run_until_parked();
    let first = visual.debug_bounds("comic-page-0").unwrap();
    let next = visual.debug_bounds("comic-page-1").unwrap();
    assert_eq!(first.bottom(), next.top(), "adjacent page images must share a continuous boundary");
    view.update(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        document.clone().update(cx, |view, cx| {
            view.scroll(0.0, -100.0, cx);
            assert_eq!(view.current_page, 1);
            assert!((view.flow().scroll_top(view.current_page, view.scroll_y) - 2050.0).abs() < 0.01, "the wheel delta retains its remainder past the boundary");
            view.turn_page(false, cx);
            assert_eq!(view.current_page, 0);
            assert!((view.flow().scroll_top(view.current_page, view.scroll_y) - 1450.0).abs() < 0.01);
        });
    });
}

#[gpui::test]
fn clicks_leave_sidebar_visibility_alone_and_page_stepper_changes_columns(cx: &mut TestAppContext) {
    let (view, visual) = setup(cx);
    let document = visual.debug_bounds("comic-document").unwrap();
    for fraction in [0.5, 0.9] {
        visual.simulate_click(point(document.left() + document.size.width * fraction, document.center().y), Default::default());
        visual.run_until_parked();
        view.read_with(visual, |reader, cx| {
            let Document::Comic(document) = &reader.document else { unreachable!() };
            let view = document.read(cx);
            assert!(!reader.controls.chrome_visible)
        });
    }
    visual.update(|window, cx| view.update(cx, |view, cx| view.select_sidebar_tab(SidebarTab::Settings, window, cx)));
    visual.run_until_parked();
    let document = visual.debug_bounds("comic-document").unwrap();
    visual.simulate_click(document.center(), Default::default());
    visual.run_until_parked();
    view.read_with(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        let view = document.read(cx);
        assert!(reader.controls.chrome_visible)
    });
    for _ in 0..8 {
        let increase = visual.debug_bounds("comic-pages-increase").unwrap();
        visual.simulate_click(increase.center(), Default::default());
        visual.run_until_parked();
    }
    view.read_with(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        let view = document.read(cx);
        assert_eq!(view.columns, MAX_COLUMNS)
    });
    let decrease = visual.debug_bounds("comic-pages-decrease").unwrap();
    visual.simulate_click(decrease.center(), Default::default());
    visual.run_until_parked();
    view.read_with(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        let view = document.read(cx);
        assert_eq!(view.columns, MAX_COLUMNS - 1)
    });
}

#[gpui::test]
fn comic_spacing_controls_inset_the_document_and_separate_spreads(cx: &mut TestAppContext) {
    use crate::settings::ReaderSettings;

    let (view, visual) = setup(cx);
    let before = visual.debug_bounds("comic-document").unwrap();
    view.update(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        document.clone().update(cx, |view, cx| {
            view.adjust_columns(1, cx);
            for (setting, delta) in ComicDocument::spacing_settings().into_iter().zip([16.0, 24.0, 32.0]) {
                setting.adjust(delta, cx);
            }
            let preferences = ReaderSettings::preferences(cx);
            assert_eq!(preferences.synchronized.pdf_horizontal_margin_px(), 0.0);
            assert_eq!(preferences.synchronized.pdf_vertical_margin_px(), 0.0);
            assert_eq!(preferences.synchronized.pdf_page_gap_px(), 0.0);
        });
    });
    visual.run_until_parked();
    let after = visual.debug_bounds("comic-document").unwrap();
    assert_eq!(after.left() - before.left(), px(16.0));
    assert_eq!(after.top() - before.top(), px(24.0));
    assert_eq!(before.size.width - after.size.width, px(32.0));
    assert_eq!(before.size.height - after.size.height, px(48.0));
    let first = visual.debug_bounds("comic-page-0").unwrap();
    let second = visual.debug_bounds("comic-page-1").unwrap();
    assert_eq!(second.left() - first.right(), px(32.0));
    view.update(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        document.clone().update(cx, |view, cx| {
            view.right_to_left = true;
            cx.notify();
        });
    });
    visual.run_until_parked();
    let first = visual.debug_bounds("comic-page-0").unwrap();
    let second = visual.debug_bounds("comic-page-1").unwrap();
    assert_eq!(first.left() - second.right(), px(32.0));
}

#[gpui::test]
fn reading_history_controls_restore_pages_and_shortcuts_keep_forward_until_a_new_jump(cx: &mut TestAppContext) {
    let (view, visual) = setup(cx);
    visual.update(|_, cx| crate::bind_keys(cx));
    view.update(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        document.clone().update(cx, |view, cx| {
            view.scroll(0.0, -120.0, cx);
            assert_eq!(reader.history.availability(), (false, false));
        });
    });
    let origin = view.read_with(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        let view = document.read(cx);
        view.current_page
    });
    view.update(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        document.clone().update(cx, |view, cx| {
            view.go_to(4, cx);
            view.scroll(0.0, -80.0, cx);
            reader.controls.set_sidebar_open(false, cx);
            reader.controls.set_chrome_visible(true, cx);
        });
    });
    visual.run_until_parked();
    let destination = view.read_with(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        let view = document.read(cx);
        view.current_page
    });
    let back = visual.debug_bounds("reader-history-back").unwrap();
    visual.simulate_click(back.center(), Default::default());
    visual.run_until_parked();
    view.read_with(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        let view = document.read(cx);

        assert_eq!(view.current_page, origin);
        assert_eq!(reader.history.availability(), (false, true));
    });
    visual.simulate_keystrokes("alt-right");
    visual.run_until_parked();
    view.read_with(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        let view = document.read(cx);
        assert_eq!(view.current_page, destination)
    });
    visual.simulate_keystrokes("alt-left");
    visual.run_until_parked();
    #[cfg(all(not(feature = "mobile"), any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let pointer = visual.debug_bounds("comic-document").unwrap().center();
        for (direction, expected) in [(gpui::NavigationDirection::Forward, destination), (gpui::NavigationDirection::Back, origin)] {
            let button = gpui::MouseButton::Navigate(direction);
            visual.simulate_event(gpui::MouseDownEvent { button, position: pointer, ..Default::default() });
            visual.simulate_event(gpui::MouseUpEvent { button, position: pointer, ..Default::default() });
            visual.run_until_parked();
            view.read_with(visual, |reader, cx| {
                let Document::Comic(document) = &reader.document else { unreachable!() };
                let view = document.read(cx);
                assert_eq!(view.current_page, expected)
            });
        }
    }
    view.update(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        document.clone().update(cx, |view, cx| {
            view.scroll(0.0, -40.0, cx);
            assert_eq!(reader.history.availability(), (false, true));
            view.go_to(6, cx);
        });
    });
    visual.run_until_parked();
    view.read_with(visual, |reader, _| assert_eq!(reader.history.availability(), (true, false)));
    let branched = view.read_with(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        let view = document.read(cx);
        view.current_page
    });
    visual.simulate_keystrokes("alt-right");
    visual.run_until_parked();
    view.read_with(visual, |reader, cx| {
        let Document::Comic(document) = &reader.document else { unreachable!() };
        let view = document.read(cx);
        assert_eq!(view.current_page, branched)
    });
}
