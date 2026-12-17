//! Reader gestures and fixed-page viewport geometry.

use crate::PageSwipe;
use gpui::{Bounds, PinchEvent, Pixels, Point, ScrollDelta, ScrollWheelEvent, TouchPhase, TouchpadNavigation, Window, point};

pub const LINE_SCROLL_HEIGHT: f32 = 16.0;

pub enum PageScroll {
    Touch(Point<f32>),
    Trackpad(Point<f32>),
    Wheel(Point<f32>),
    /// Accepted navigation: forward and whether travel was predominantly vertical.
    Turn(Option<(bool, bool)>),
}

#[derive(Default)]
pub struct PageViewport {
    pub bounds: Bounds<Pixels>,
    pub width: f32,
    pub height: f32,
    pub pan_x: f32,
    pub gestures: PageGestures,
}

impl PageViewport {
    /// Ignore invalid dimensions and sub-pixel layout changes.
    pub fn resize(&mut self, width: f32, height: f32) -> bool {
        let mut resized = false;
        for (current, next) in [(&mut self.width, width), (&mut self.height, height)] {
            if next.is_finite() && next > 0.0 && (*current - next).abs() >= 1.0 {
                *current = next;
                resized = true;
            }
        }
        resized
    }
}

/// Gesture state shared by reflowable and fixed-page readers.
#[derive(Default)]
pub struct PageGestures {
    pub swipe: PageSwipe,
    pub touchpad: TouchpadNavigation,
}

impl PageGestures {
    pub fn scroll(&self, event: &ScrollWheelEvent, window: &Window, right_to_left: bool) -> PageScroll {
        let delta = match event.delta {
            ScrollDelta::Pixels(delta) => point(f32::from(delta.x), f32::from(delta.y)),
            ScrollDelta::Lines(delta) => delta * LINE_SCROLL_HEIGHT,
            ScrollDelta::Pages(delta) => return PageScroll::Turn(scroll_direction(delta, right_to_left)),
        };
        let delta = if delta.x.is_finite() && delta.y.is_finite() { delta } else { point(0.0, 0.0) };
        if window.is_touch_scroll() || self.swipe.is_active() {
            PageScroll::Touch(delta)
        } else if matches!(event.delta, ScrollDelta::Pixels(_)) || self.touchpad.is_active() || matches!(event.delta, ScrollDelta::Lines(delta) if delta.x.abs() > delta.y.abs()) {
            PageScroll::Trackpad(delta)
        } else {
            PageScroll::Wheel(delta)
        }
    }

    pub fn trackpad_turn(&mut self, event: &ScrollWheelEvent, right_to_left: bool) -> Option<(bool, bool)> {
        // Reverse horizontal touchpad travel before applying the book's reading direction.
        self.touchpad.update(event).and_then(|travel| scroll_direction(point(-travel.x, travel.y), right_to_left))
    }

    /// Accumulate accepted touch travel before the viewer pans or previews it.
    pub fn touch_scroll(&mut self, travel: Point<f32>, phase: TouchPhase, from_edge: bool, right_to_left: bool) -> (Option<Point<f32>>, Option<(bool, bool)>) {
        match phase {
            TouchPhase::Started => self.swipe.begin(from_edge),
            TouchPhase::Cancelled => self.swipe.cancel(),
            _ => {}
        }
        let travel = self.swipe.push(travel.x, travel.y).map(|(x, y)| point(x, y));
        let turn = if phase == TouchPhase::Ended { self.swipe.finish().and_then(|(x, y)| scroll_direction(point(x, y), right_to_left)) } else { None };
        (travel, turn)
    }

    /// Panning consumes navigation, including the rest of a touchpad burst.
    pub fn consume_pan(&mut self) {
        self.swipe.mark_panned();
        self.touchpad.consume();
    }

    pub fn cancel_gesture(&mut self) {
        self.swipe.cancel();
        self.touchpad.consume();
    }

    pub fn pinch(&mut self, event: &PinchEvent) -> Option<f32> {
        self.cancel_gesture();
        let factor = 1.0 + event.delta;
        (event.phase != TouchPhase::Cancelled && factor.is_finite() && factor > 0.0 && factor != 1.0).then_some(factor)
    }
}

/// Up advances in either reading direction; horizontal travel follows the book.
pub fn flow_scroll_delta(travel: Point<f32>, right_to_left: bool) -> f32 {
    if travel.y.abs() >= travel.x.abs() {
        travel.y
    } else if right_to_left {
        -travel.x
    } else {
        travel.x
    }
}

fn scroll_direction(travel: Point<f32>, right_to_left: bool) -> Option<(bool, bool)> {
    let delta = flow_scroll_delta(travel, right_to_left);
    (delta.is_finite() && delta != 0.0).then_some((delta < 0.0, travel.y.abs() >= travel.x.abs()))
}
