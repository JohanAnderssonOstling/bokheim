//! Draws a graph layout on an infinite canvas: the edges painted beneath, and
//! the caller's own element for each node over its box.

use std::sync::Arc;

use gpui::{AnyElement, App, Bounds, Entity, IntoElement, ParentElement, PathBuilder, Styled, canvas, div, point, px, size};

use crate::{BrowserTheme, InfiniteCanvas, InfiniteCanvasView, browser_theme, infinite_canvas};
use ui_graph_layout::{GraphEdge, GraphLayout, PlacedNode};

/// The visible nodes and connectors of one completed graph layout.
pub fn graph_canvas(canvas: &Entity<InfiniteCanvas>, layout: Arc<GraphLayout>, node: impl Fn(&PlacedNode) -> AnyElement + 'static, cx: &App) -> InfiniteCanvasView {
    let theme = browser_theme(cx);
    infinite_canvas(canvas).background(theme.page_bg).visible_content(move |viewport, camera| {
        // Keep antialiased strokes at the clip edge, in screen pixels.
        let viewport = viewport.dilate(2.0 / camera.zoom);
        div()
            .size_full()
            .child(edges(Arc::clone(&layout), theme, camera.zoom, viewport))
            .children(layout.nodes().iter().filter(|placed| viewport.intersects(&placed.bounds)).map(|placed| {
                let bounds = placed.bounds;
                div().absolute().left(px(bounds.origin.x)).top(px(bounds.origin.y)).w(px(bounds.size.width)).h(px(bounds.size.height)).child(node(placed))
            }))
            .into_any_element()
    })
}

/// Both column Bezier control points lie within the endpoint rectangle, so this
/// is a conservative bound for curved and straight edges.
/// Check the connector itself: it can cross the viewport with both nodes offscreen.
fn edge_visible(edge: &GraphEdge, viewport: Bounds<f32>) -> bool {
    viewport.intersects(&Bounds::new(point(edge.start.x.min(edge.end.x), edge.start.y.min(edge.end.y)), size((edge.end.x - edge.start.x).abs(), (edge.end.y - edge.start.y).abs())))
}

/// Curved connectors that keep their screen width at any zoom.
fn edges(layout: Arc<GraphLayout>, theme: BrowserTheme, zoom: f32, viewport: Bounds<f32>) -> impl IntoElement {
    let (width, path_width): (f32, f32) = (1.0, 1.5);
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            for edge in layout.edges().iter().filter(|edge| edge_visible(edge, viewport)) {
                let (stroke, color) = if edge.on_path { (path_width, theme.text_muted) } else { (width, theme.rule) };
                let mut builder = PathBuilder::stroke(px(stroke / zoom));
                builder.move_to(bounds.origin + point(px(edge.start.x), px(edge.start.y)));
                if (edge.end.y - edge.start.y).abs() <= 0.5 {
                    builder.line_to(bounds.origin + point(px(edge.end.x), px(edge.end.y)));
                } else {
                    let middle = (edge.start.x + edge.end.x) / 2.0;
                    builder.cubic_bezier_to(bounds.origin + point(px(edge.end.x), px(edge.end.y)), bounds.origin + point(px(middle), px(edge.start.y)), bounds.origin + point(px(middle), px(edge.end.y)));
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}
