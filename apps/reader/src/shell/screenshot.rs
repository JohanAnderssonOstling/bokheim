use ui_text::text;

use gpui::prelude::*;
use gpui::{App, Bounds, ClipboardItem, Div, Image, Pixels, Point, Stateful, Window, div, point, size};
use gpui_component::{WindowExt, notification::Notification};
use ui_components::BrowserTheme;

#[derive(Default)]
pub(super) enum Screenshot {
    #[default]
    Idle,
    Dragging(Drag),
    // Consume the release after Escape without taking a screenshot or opening a link.
    Cancelled,
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    pub(super) start: Point<Pixels>,
    pub(super) viewport: Bounds<Pixels>,
}

impl Drag {
    pub(super) fn rectangle(self, end: Point<Pixels>) -> Bounds<Pixels> {
        let start = self.start.clamp(&self.viewport.origin, &self.viewport.bottom_right());
        let end = end.clamp(&self.viewport.origin, &self.viewport.bottom_right());
        Bounds::new(point(start.x.min(end.x), start.y.min(end.y)), size((end.x - start.x).abs(), (end.y - start.y).abs()))
    }
}

impl Screenshot {
    pub(super) fn overlay(&self, position: Point<Pixels>, theme: BrowserTheme) -> Option<Stateful<Div>> {
        let Self::Dragging(drag) = self else { return None };
        let rectangle = drag.rectangle(position);
        Some(
            div()
                .id("reader-screenshot-selection")
                .debug_selector(|| "reader-screenshot-selection".into())
                .absolute()
                .left(rectangle.left() - drag.viewport.left())
                .top(rectangle.top() - drag.viewport.top())
                .w(rectangle.size.width)
                .h(rectangle.size.height)
                .border_1()
                .border_color(theme.accent)
                .bg(theme.accent.opacity(0.12)),
        )
    }
}

pub(super) fn copy_region(rectangle: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| match window.capture_region(rectangle, cx).and_then(|pixels| Image::from_rgba(&pixels)) {
        Ok(image) => {
            cx.write_to_clipboard(ClipboardItem::new_image(&image));
            window.push_notification(Notification::success(text!(reader::screenshot_copied_to_clipboard)).id::<Screenshot>(), cx);
        }
        Err(error) => {
            log::warn!("Reader screenshot failed: {error}");
            window.push_notification(Notification::error(text!(reader::could_not_capture_screenshot)).id::<Screenshot>(), cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use {super::*, gpui::px};

    #[test]
    fn rectangle_handles_reverse_drag_and_clips_to_document() {
        let viewport = Bounds::new(point(px(100.0), px(50.0)), size(px(300.0), px(200.0)));
        let drag = Drag { start: point(px(350.0), px(200.0)), viewport };
        assert_eq!(drag.rectangle(point(px(20.0), px(10.0))), Bounds::new(point(px(100.0), px(50.0)), size(px(250.0), px(150.0))));
    }
}
