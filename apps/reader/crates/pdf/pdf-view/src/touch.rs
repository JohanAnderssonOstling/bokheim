use super::*;

impl PdfView {
    /// Hide selection handles while another reader overlay owns interaction.
    pub fn set_selection_handles_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.touch_selection_handles_visible != visible {
            self.touch_selection_handles_visible = visible;
            cx.notify();
        }
    }

    pub(super) fn selection_endpoints(&self) -> [Option<Point<Pixels>>; 2] {
        let endpoints = [
            self.selection.first().and_then(|page| page.selection.rects().first().map(|rect| (page.page_index, rect.left(), rect.bottom()))),
            self.selection.last().and_then(|page| page.selection.rects().last().map(|rect| (page.page_index, rect.right(), rect.bottom()))),
        ];
        endpoints.map(|endpoint| {
            let (page_index, x, y) = endpoint?;
            for (_, column, bounds) in self.screen_fragments(Bounds { size: size(px(self.viewport.width), px(self.viewport.height)), ..self.viewport.bounds }) {
                let rect = column.page_rect();
                if column.page_index() != page_index || x < rect.left() || x > rect.right() || y < rect.top() || y > rect.bottom() {
                    continue;
                }
                let point = bounds.origin + point(px((x - rect.left()) / rect.width() * column.display_width()), px((y - rect.top()) / rect.height() * column.display_height()));
                if self.viewport.bounds.contains(&point) {
                    return Some(point);
                }
            }
            None
        })
    }

    pub(super) fn begin_selection_handle(&mut self, event: &TouchEvent, window: &Window, cx: &mut Context<Self>) {
        let Some((start, offset)) = components::reader_selection_handle_at(event.position, self.selection_endpoints(), window) else { return };
        let Some(page) = (if start { self.selection.last() } else { self.selection.first() }) else { return };
        self.selection_drag = Some(SelectionDrag { anchor: (page.page_index, if start { page.selection.last_source_index() } else { page.selection.first_source_index() }), touch: Some((event.id, offset)), ..Default::default() });
        self.tap_start = None;
        self.touch_momentum.cancel();
        cx.emit(PageEvent::SelectionAdjustmentStarted);
        cx.notify();
    }

    pub(super) fn scroll_touch_content(&mut self, delta: Pixels, cx: &mut Context<Self>) -> Pixels {
        let before = self.source_position;
        let old_offset = self.flow_offset;
        self.sync_flow_scroll_target(f32::from(delta), cx);
        let applied = if let Some(pager) = &self.viewport_pager { pager.distance_to(FitWidthAnchor::new(before.page_index(), before.page_y())).unwrap_or(0.0) } else { old_offset - self.flow_offset };
        let applied = px(applied);
        self.touch_scroll_offset.y += applied;
        applied
    }

    /// Preview touch navigation and commit a complete viewport on release.
    pub(super) fn handle_page_swipe(&mut self, travel: Point<f32>, phase: TouchPhase, from_edge: bool, cx: &mut Context<Self>) {
        let swiping = self.viewport.gestures.swipe.is_active();
        if phase == TouchPhase::Started {
            self.scroll_animation = None;
            self.page_turn = None;
            self.wheel_debounce.take();
        }
        let (accumulated, turn) = self.viewport.gestures.touch_scroll(travel, phase, from_edge, self.right_to_left);
        match phase {
            TouchPhase::Started | TouchPhase::Moved => {
                let viewport = size(px(self.viewport.width), px(self.flow_column_height()));
                if let Some(travel) = accumulated
                    && self.swipe_preview.drag_in_viewport(self.page_drag(travel), viewport)
                {
                    cx.notify();
                }
            }
            TouchPhase::Ended if swiping => {
                if let Some((forward, _)) = turn {
                    self.turn_page(forward, cx);
                } else {
                    self.swipe_preview.settle();
                }
                cx.notify();
            }
            TouchPhase::Cancelled => {
                self.swipe_preview.settle();
                self.wheel_delta = 0.0;
                self.wheel_debounce.take();
                cx.notify();
            }
            _ => {}
        }
    }

    pub(super) fn handle_touch_scroll(&mut self, travel: Point<f32>, phase: TouchPhase, from_edge: bool, window: &Window, cx: &mut Context<Self>) {
        if phase == TouchPhase::Started {
            self.touch_momentum.cancel();
            self.scroll_animation = None;
            self.touch_scroll_axis = Some(if travel.x.abs() > travel.y.abs() { Axis::Horizontal } else { Axis::Vertical });
            self.tap_start = None;
            self.clear_selection();
        }
        if self.touch_scroll_axis == Some(Axis::Horizontal) {
            self.handle_page_swipe(point(travel.x, 0.0), phase, from_edge, cx);
        } else {
            let applied = if phase == TouchPhase::Cancelled { Pixels::ZERO } else { self.scroll_touch_content(px(travel.y), cx) };
            self.touch_momentum.observe_surface(phase, point(Pixels::ZERO, applied), self.touch_scroll_offset, window, cx);
            cx.notify();
        }
        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.touch_scroll_axis = None;
        }
    }
}
