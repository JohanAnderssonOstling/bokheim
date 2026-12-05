//! Image-only fixed-page reader. Archive access and rendering remain separate.

use ui_text::text;

mod controls;
mod image_decode;
mod layout;
mod render;
#[cfg(all(test, not(feature = "kobo"), not(target_arch = "wasm32")))]
mod tests;

use book_content::comic::ComicReader;
use fixed_page::{PageEvent, PageLayout, PageScroll, PageViewport, PageZoom as Zoom};
use gpui::{App, Context, EventEmitter, FocusHandle, Focusable, MouseButton, PinchEvent, Pixels, Point, Render, RenderImage, ScrollWheelEvent, Task, Window, div, img, prelude::*, px};
use gpui_component::ElementExt;
use gpui_image_eviction::track_image;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Weak},
};
use ui_components as components;

use layout::{ComicLayout, MAX_COLUMNS, PageRow};

use crate::settings::ReaderSettings;
use crate::shell::chrome;

impl EventEmitter<PageEvent> for ComicDocument {}

pub(crate) struct ComicDocument {
    pub(crate) reader: ComicReader,
    current_page: usize,
    /// Temporary vertical scrolling in pixels within the current row.
    scroll_y: f32,
    columns: usize,
    page_gap: f32,
    pub(crate) right_to_left: bool,
    zoom: Zoom,
    pub(crate) viewport: PageViewport,
    /// Pointer origin, absolute flow position, and horizontal pan at drag start.
    drag: Option<(Point<Pixels>, f32, f32)>,
    dragged: bool,
    pages: HashMap<usize, Weak<RenderImage>>,
    /// Pin visible pixels; off-screen images belong to the shared image cache.
    visible_images: Vec<Arc<RenderImage>>,
    errors: HashSet<usize>,
    load_task: Option<Task<()>>,
    requested_pages: VecDeque<usize>,
    page_sizes: HashMap<usize, (u32, u32)>,
    focus: FocusHandle,
}

impl Focusable for ComicDocument {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ComicDocument {
    pub(crate) fn new(reader: ComicReader, initial_page: usize, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let page = initial_page.min(reader.pages.len().saturating_sub(1));
        cx.observe_global::<ReaderSettings>(|_: &mut Self, cx| cx.notify()).detach();
        let mut document = Self {
            right_to_left: reader.right_to_left,
            reader,
            current_page: page,
            scroll_y: 0.0,
            columns: 1,
            page_gap: ReaderSettings::preferences(cx).synchronized.comic_page_gap_px(),
            zoom: Zoom::FitPage,
            viewport: PageViewport::default(),
            drag: None,
            dragged: false,
            pages: HashMap::new(),
            visible_images: Vec::new(),
            errors: HashSet::new(),
            load_task: None,
            requested_pages: VecDeque::new(),
            page_sizes: HashMap::new(),
            focus,
        };
        document.refresh_pages(cx);
        document
    }

    fn flow(&self) -> ComicLayout {
        ComicLayout::new(&self.reader.pages, self.columns, (self.viewport.width, self.viewport.height), self.zoom, self.page_gap, |index| self.page_sizes.get(&index).copied())
    }

    fn refresh_pages(&mut self, cx: &mut Context<Self>) {
        let flow = self.flow();
        let top = flow.scroll_top(self.current_page, self.scroll_y);
        (self.current_page, self.scroll_y) = flow.anchor(top);
        self.viewport.pan_x = self.viewport.pan_x.clamp(0.0, self.max_pan(&flow, top));
        let visible = flow.visible_pages(top);
        let requested = flow.requested_pages(top);
        self.visible_images = visible.clone().filter_map(|index| self.pages.get(&index)?.upgrade()).collect();
        // Remember evicted prefetches until they leave this window to avoid decode loops.
        self.pages.retain(|index, image| image.strong_count() > 0 || requested.contains(index));
        self.requested_pages = requested.into_iter().filter(|index| !self.errors.contains(index) && self.pages.get(index).is_none_or(|image| visible.contains(index) && image.strong_count() == 0)).collect();
        if self.load_task.is_some() || self.requested_pages.is_empty() {
            return;
        }
        self.load_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(Some((index, reader))) = this.update(cx, |view, _| view.requested_pages.pop_front().map(|index| (index, view.reader.clone()))) {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let bytes = reader.read_page(index).await.map_err(|error| error.to_string())?;
                        image_decode::decode(&bytes)
                    })
                    .await;
                if this
                    .update(cx, |view, cx| {
                        match result {
                            Ok(page) => {
                                track_image(&page.image, cx);
                                view.page_sizes.insert(index, (page.width, page.height));
                                view.pages.insert(index, Arc::downgrade(&page.image));
                            }
                            Err(error) => {
                                log::warn!("Could not display comic page {}: {error}", index + 1);
                                view.errors.insert(index);
                            }
                        }
                        view.position_changed(cx);
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |view, _| view.load_task = None);
        }));
    }

    fn layout(&self, index: usize, row: PageRow) -> Option<PageLayout> {
        let size = self.page_sizes.get(&index).copied()?;
        Some(PageLayout::new(size, (row.cell_width, self.viewport.height), self.zoom, self.viewport.pan_x))
    }

    pub(crate) fn visible_page_range(&self) -> (usize, usize) {
        let flow = self.flow();
        let visible = flow.visible_pages(flow.scroll_top(self.current_page, self.scroll_y));
        (visible.start, visible.end - 1)
    }

    pub(crate) fn current_page(&self) -> usize {
        self.current_page
    }

    pub(crate) fn restore_page(&mut self, page: usize, cx: &mut Context<Self>) {
        self.current_page = page.min(self.reader.pages.len().saturating_sub(1));
        self.scroll_y = 0.0;
        self.viewport.pan_x = 0.0;
        self.position_changed(cx);
    }

    fn max_pan(&self, flow: &ComicLayout, top: f32) -> f32 {
        flow.visible_pages(top)
            .filter_map(|index| {
                let row = flow.rows[flow.row_for_page(index)];
                self.layout(index, row).map(|layout| (layout.width - row.cell_width).max(0.0))
            })
            .fold(0.0, f32::max)
    }

    fn position_changed(&mut self, cx: &mut Context<Self>) {
        self.refresh_pages(cx);
        cx.emit(PageEvent::PositionChanged { page: self.current_page, total: self.reader.pages.len(), last_visible_page: self.visible_page_range().1 });
        cx.notify();
    }

    fn move_viewport(&mut self, top: f32, pan_x: f32, cx: &mut Context<Self>) -> bool {
        let flow = self.flow();
        let top = top.clamp(0.0, flow.max_scroll);
        let pan_x = pan_x.clamp(0.0, self.max_pan(&flow, top));
        let (page, scroll_y) = flow.anchor(top);
        if (self.current_page, self.scroll_y, self.viewport.pan_x) == (page, scroll_y, pan_x) {
            return false;
        }
        self.current_page = page;
        self.scroll_y = scroll_y;
        self.viewport.pan_x = pan_x;
        self.position_changed(cx);
        true
    }

    pub(crate) fn go_to(&mut self, page: usize, cx: &mut Context<Self>) {
        let page = page.min(self.reader.pages.len().saturating_sub(1));
        cx.emit(PageEvent::NavigationJump { from: self.current_page });
        self.restore_page(page, cx);
    }

    pub(crate) fn turn_page(&mut self, forward: bool, cx: &mut Context<Self>) {
        let flow = self.flow();
        self.move_viewport(flow.scroll_top(self.current_page, self.scroll_y) + if forward { flow.viewport_height } else { -flow.viewport_height }, self.viewport.pan_x, cx);
    }

    pub(crate) fn scroll(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) -> bool {
        let flow = self.flow();
        self.move_viewport(flow.scroll_top(self.current_page, self.scroll_y) - dy, self.viewport.pan_x - dx, cx)
    }

    fn adjust_columns(&mut self, delta: isize, cx: &mut Context<Self>) {
        let next = self.columns.saturating_add_signed(delta).clamp(1, MAX_COLUMNS);
        if next != self.columns {
            self.columns = next;
            self.viewport.pan_x = 0.0;
            self.position_changed(cx);
        }
    }

    pub(crate) fn adjust_zoom(&mut self, factor: f32, cx: &mut Context<Self>) {
        if !factor.is_finite() || factor <= 0.0 || factor == 1.0 {
            return;
        }
        let flow = self.flow();
        if let Some(layout) = self.layout(self.current_page, flow.rows[flow.row_for_page(self.current_page)]) {
            self.zoom = Zoom::Fixed((layout.scale * factor).clamp(0.01, 16.0));
            self.position_changed(cx);
        }
    }
}

impl Render for ComicDocument {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let preferences = ReaderSettings::preferences(cx);
        if self.page_gap != preferences.synchronized.comic_page_gap_px() {
            self.page_gap = preferences.synchronized.comic_page_gap_px();
            self.position_changed(cx);
        }
        let entity = cx.entity();
        let mut document = div().id("comic-document").debug_selector(|| "comic-document".into()).size_full().relative().overflow_hidden().bg(gpui::rgb(0x242424)).track_focus(&self.focus).key_context("ComicReaderDocument");
        let flow = self.flow();
        let scroll_top = flow.scroll_top(self.current_page, self.scroll_y);
        for row_index in flow.visible_rows(scroll_top) {
            let row = flow.rows[row_index];
            let cell_width = row.cell_width;
            for index in row.first..row.first + row.count {
                let slot = if self.right_to_left { row.count - 1 - (index - row.first) } else { index - row.first };
                let cell = div().debug_selector(move || format!("comic-page-{index}")).absolute().left(px(slot as f32 * (cell_width + row.gap))).top(px(row.top - scroll_top)).w(px(cell_width)).h(px(row.height)).overflow_hidden();
                if let Some((image, layout)) = self.pages.get(&index).and_then(Weak::upgrade).zip(self.layout(index, row)) {
                    track_image(&image, cx);
                    let top = (row.height - layout.height).max(0.0) * 0.5;
                    document = document.child(cell.child(img(image).absolute().left(px(layout.left)).top(px(top)).w(px(layout.width)).h(px(layout.height)).bg(gpui::rgb(0xffffff))));
                } else {
                    let message = if self.errors.contains(&index) { format!(text!(reader::could_not_display_page), index + 1) } else { format!(text!(reader::loading_page), index + 1) };
                    document = document.child(cell.flex().items_center().justify_center().text_color(gpui::rgb(0xffffff)).child(message).when(self.errors.contains(&index), |body| {
                        body.child(components::action_button(("comic-retry", index), text!(common::retry)).on_click(cx.listener(move |view, _, _, cx| {
                            view.errors.remove(&index);
                            view.refresh_pages(cx);
                        })))
                    }));
                }
            }
        }
        let measure_target = entity.clone();
        let document = document
            .on_prepaint(move |bounds, _, cx| {
                measure_target.update(cx, |view, cx| {
                    if view.viewport.bounds != bounds {
                        view.viewport.bounds = bounds;
                        view.viewport.resize(f32::from(bounds.size.width), f32::from(bounds.size.height));
                        view.position_changed(cx);
                    }
                });
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                    view.focus.focus(window, cx);
                    view.drag = Some((event.position, view.flow().scroll_top(view.current_page, view.scroll_y), view.viewport.pan_x));
                    view.dragged = false;
                }),
            )
            .on_mouse_move(cx.listener(|view, event: &gpui::MouseMoveEvent, window, cx| {
                if !components::uses_mobile_reader_controls(window) && !view.focus.is_focused(window) {
                    view.focus.focus(window, cx);
                }
                let Some((start, top, pan)) = view.drag else { return };
                if !event.dragging() {
                    return;
                }
                let (dx, dy) = (f32::from(event.position.x - start.x), f32::from(event.position.y - start.y));
                if dx.abs() + dy.abs() < 6.0 && !view.dragged {
                    return;
                }
                view.dragged = true;
                view.move_viewport(top - dy, pan - dx, cx);
                cx.stop_propagation();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, _| {
                    view.drag = None;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, _| {
                    view.drag = None;
                }),
            )
            .on_click(cx.listener(|view, event: &gpui::ClickEvent, _, cx| {
                if view.dragged {
                    view.dragged = false;
                    return;
                }
                if chrome::is_page_tap(event) {
                    cx.emit(PageEvent::PageTapped { position: event.position() });
                }
            }))
            .on_scroll_wheel(cx.listener(|view, event: &ScrollWheelEvent, window, cx| {
                let input = view.viewport.gestures.scroll(event, window, view.right_to_left);
                let (delta, turn) = match input {
                    PageScroll::Turn(forward) => {
                        view.viewport.gestures.cancel_gesture();
                        (None, forward)
                    }
                    PageScroll::Touch(delta) => {
                        let from_edge = components::in_bottom_gesture_edge(event.position, window);
                        let (travel, turn) = view.viewport.gestures.touch_scroll(delta, event.touch_phase, from_edge, view.right_to_left);
                        (travel.map(|_| delta), turn)
                    }
                    PageScroll::Trackpad(delta) => (Some(delta), view.viewport.gestures.trackpad_turn(event, view.right_to_left)),
                    PageScroll::Wheel(delta) => (Some(delta), None),
                };
                if delta.is_some_and(|delta| view.scroll(delta.x, delta.y, cx)) {
                    if !matches!(input, PageScroll::Wheel(_)) {
                        view.viewport.gestures.consume_pan();
                    }
                } else if let Some((forward, _)) = turn {
                    view.turn_page(forward, cx);
                }
                cx.emit(PageEvent::Motion);
                cx.stop_propagation();
            }))
            .on_pinch(cx.listener(|view, event: &PinchEvent, _, cx| {
                if let Some(factor) = view.viewport.gestures.pinch(event) {
                    view.adjust_zoom(factor, cx);
                    cx.emit(PageEvent::Motion);
                }
                cx.stop_propagation();
            }));
        document
    }
}
