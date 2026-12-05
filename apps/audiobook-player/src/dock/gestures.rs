//! Horizontal touchpad seeking while the audiobook's full view is visible.

use gpui::prelude::*;
use gpui::{Context, DispatchPhase, IntoElement, Point, ScrollDelta, ScrollWheelEvent, TouchPhase, Window, canvas, point};
use gpui_component::{Root, WindowExt};
use std::time::Duration;
use web_time::Instant;

use super::AudiobookDock;

/// 120 logical pixels of travel seek 30 seconds, in either direction.
const SEEK_SECONDS_PER_PIXEL: f64 = 0.25;
const AXIS_LOCK_DISTANCE: f32 = 6.0;
const SEEK_IDLE_DELAY: Duration = Duration::from_millis(200);

#[derive(Default)]
enum SwipeAxis {
    #[default]
    Pending,
    Horizontal,
    Vertical,
}

#[derive(Default)]
pub(super) struct SeekSwipe {
    last_event: Option<Instant>,
    travel: Point<f32>,
    axis: SwipeAxis,
    origin: Duration,
    target: Duration,
    phased: bool,
    ended: bool,
}

enum SeekAction {
    Move(Duration),
    Finish,
    Cancel(Duration),
}

impl SeekSwipe {
    pub(super) fn is_active(&self) -> bool {
        matches!(self.axis, SwipeAxis::Horizontal) && !self.ended && (self.phased || self.last_event.is_some_and(|last| last.elapsed() < SEEK_IDLE_DELAY))
    }

    fn consume(&mut self) {
        self.ended = true;
        self.phased = false;
        self.last_event = Some(Instant::now());
    }

    fn update(&mut self, event: &ScrollWheelEvent, position: Duration, duration: Duration) -> Option<SeekAction> {
        let now = Instant::now();
        if event.touch_phase == TouchPhase::Started || self.last_event.is_none() || (!self.phased && self.last_event.is_some_and(|last| now.duration_since(last) >= SEEK_IDLE_DELAY)) {
            *self = Self { origin: position, target: position, phased: event.touch_phase == TouchPhase::Started, ..Default::default() };
        }
        self.last_event = Some(now);
        if self.ended {
            return None;
        }
        if matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.ended = true;
            self.phased = false;
            return matches!(self.axis, SwipeAxis::Horizontal).then(|| if event.touch_phase == TouchPhase::Cancelled { SeekAction::Cancel(self.origin) } else { SeekAction::Finish });
        }
        let delta = match event.delta {
            ScrollDelta::Pixels(delta) => point(f32::from(delta.x), f32::from(delta.y)),
            ScrollDelta::Lines(delta) => delta * 32.0,
            ScrollDelta::Pages(_) => return None,
        };
        if !delta.x.is_finite() || !delta.y.is_finite() {
            return None;
        }
        let distance = match self.axis {
            SwipeAxis::Horizontal => delta.x,
            SwipeAxis::Vertical => return None,
            SwipeAxis::Pending => {
                self.travel += delta;
                let x = self.travel.x.abs();
                let y = self.travel.y.abs();
                if x >= AXIS_LOCK_DISTANCE && x >= y * 1.25 {
                    self.axis = SwipeAxis::Horizontal;
                    self.travel.x
                } else {
                    if y >= AXIS_LOCK_DISTANCE && y >= x * 1.25 {
                        self.axis = SwipeAxis::Vertical;
                    }
                    return None;
                }
            }
        };
        if distance == 0.0 {
            return None;
        }
        // GPUI reports content movement on every backend. Moving toward later
        // content has a negative delta, just like page navigation and scrolling
        // a horizontal list. Respect the system's scrolling preference once.
        self.target = crate::relative_seek_position(self.target, -f64::from(distance) * SEEK_SECONDS_PER_PIXEL, duration);
        Some(SeekAction::Move(self.target))
    }
}

impl AudiobookDock {
    fn handle_seek_swipe(&mut self, event: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.modifiers;
        let overlay_open = window.root::<Root>().flatten().is_some() && (window.has_active_dialog(cx) || window.has_active_sheet(cx));
        if !self.inline || self.scrub.is_some() || overlay_open || window.is_touch_scroll() || matches!(event.delta, ScrollDelta::Pages(_)) || modifiers.control || modifiers.alt || modifiers.platform || modifiers.shift {
            if self.seek_finish.take().is_some() || self.seek_swipe.is_active() {
                self.player.update(cx, |player, cx| player.finish_scrub(cx));
            }
            self.seek_swipe.consume();
            return;
        }

        let horizontal = match event.delta {
            ScrollDelta::Pixels(delta) => delta.x.abs() > delta.y.abs(),
            ScrollDelta::Lines(delta) | ScrollDelta::Pages(delta) => delta.x.abs() > delta.y.abs(),
        };
        let was_active = self.seek_swipe.is_active();
        let player = self.player.read(cx);
        let duration = player.book.as_ref().map(|book| book.duration).unwrap_or_default();
        let action = self.seek_swipe.update(event, player.position, duration);
        let handled = action.is_some();
        match action {
            Some(SeekAction::Move(position)) => {
                self.player.update(cx, |player, cx| player.scrub_to(position, cx));
                self.seek_finish.take();
                if !self.seek_swipe.phased {
                    let timer = cx.background_executor().timer(SEEK_IDLE_DELAY);
                    self.seek_finish = Some(cx.spawn(async move |dock, cx| {
                        timer.await;
                        let _ = dock.update(cx, |dock, cx| {
                            dock.seek_finish.take();
                            dock.seek_swipe = SeekSwipe::default();
                            dock.player.update(cx, |player, cx| player.finish_scrub(cx));
                            cx.notify();
                        });
                    }));
                }
            }
            Some(SeekAction::Finish) => {
                self.seek_finish.take();
                self.player.update(cx, |player, cx| player.finish_scrub(cx));
            }
            Some(SeekAction::Cancel(position)) => {
                self.seek_finish.take();
                self.player.update(cx, |player, cx| {
                    player.scrub_to(position, cx);
                    player.finish_scrub(cx);
                });
            }
            None => {}
        }
        if horizontal || was_active || handled {
            cx.stop_propagation();
        }
    }
}

/// Installed by the expanded player. A window
/// capture listener deliberately has no hit test: seeking does not depend on
/// where the pointer happens to be, or which child normally handles scrolling.
pub(super) fn seek_swipe_capture(cx: &Context<AudiobookDock>) -> impl IntoElement {
    let listener = cx.listener(AudiobookDock::handle_seek_swipe);
    canvas(
        |_, _, _| (),
        move |_, _: (), window, _| {
            window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    listener(event, window, cx);
                }
            });
        },
    )
    .absolute()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TouchPhase, point, px};
    use std::time::Duration;

    #[test]
    fn normalized_pixel_and_line_scrolling_seek_in_the_same_direction() {
        // macOS and Windows precision gestures report phased pixels; Wayland
        // and browsers use unphased pixels; X11 uses unphased line deltas.
        for (delta, phase) in [(ScrollDelta::Pixels(point(px(-32.0), px(0.0))), TouchPhase::Started), (ScrollDelta::Pixels(point(px(-32.0), px(0.0))), TouchPhase::Moved), (ScrollDelta::Lines(point(-1.0, 0.0)), TouchPhase::Moved)] {
            let mut swipe = SeekSwipe::default();
            let event = ScrollWheelEvent { delta, touch_phase: phase, ..Default::default() };
            let Some(SeekAction::Move(target)) = swipe.update(&event, Duration::from_secs(60), Duration::from_secs(300)) else { panic!("forward scrolling must seek") };
            assert_eq!(target, Duration::from_secs(68));
            let reverse = ScrollWheelEvent {
                delta: match delta {
                    ScrollDelta::Pixels(delta) => ScrollDelta::Pixels(-delta),
                    ScrollDelta::Lines(delta) => ScrollDelta::Lines(-delta),
                    ScrollDelta::Pages(_) => unreachable!(),
                },
                touch_phase: TouchPhase::Moved,
                ..Default::default()
            };
            let Some(SeekAction::Move(target)) = swipe.update(&reverse, Duration::from_secs(68), Duration::from_secs(300)) else { panic!("backward scrolling must seek") };
            assert_eq!(target, Duration::from_secs(60));
        }
    }
}
