//! Floating annotation and bookmark editors, including input validation and placement.

use ui_text::text;

use gpui::prelude::*;

use gpui::{AnyElement, App, Bounds, Context, Edges, Entity, Pixels, Window, point, px, size};
use gpui_component::Disableable;
use gpui_component::input::{Enter as InputEnter, Input, InputEvent, InputState};
use ui_components as components;

const MAX_HEIGHT: f32 = components::ANNOTATION_EDITOR_MAX_HEIGHT;
const MIN_HEIGHT: f32 = 160.0;

/// Distance kept between the panel and the edges of the document area.
const INSET: f32 = 12.0;

/// Distance kept between the panel and the point it describes.
const GAP: f32 = 10.0;

/// Refresh bookmark Save availability when the name becomes blank or nonblank.
pub(crate) fn watch_name_validity<C: 'static>(input: &Entity<InputState>, cx: &mut Context<C>, editing_bookmark: fn(&C) -> bool) {
    let mut was_empty = input.read(cx).value().trim().is_empty();
    cx.subscribe(input, move |this, input, event: &InputEvent, cx| {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        let empty = input.read(cx).value().trim().is_empty();
        let changed = was_empty != empty;
        was_empty = empty;
        if changed && editing_bookmark(this) {
            cx.notify();
        }
    })
    .detach();
}

/// Where to place the panel, in pixels relative to the document area.
pub(crate) struct Geometry {
    left: f32,
    /// Offset from whichever edge the panel is anchored to, named by `above`.
    edge_offset: f32,
    max_height: f32,
    /// Whether the panel sits above the anchor rather than below it.
    above: bool,
}

/// Places the panel clear of `passage`.
///
/// `passage` is in window coordinates, so the sidebar and toolbar are taken off
/// it to reach document coordinates. Without one — an annotation opened from
/// the sidebar rather than clicked — the panel goes in the first column, a
/// third of the way down.
///
/// The side with more room wins, and the panel is anchored to that edge of the
/// passage rather than to its middle: above means "ending `GAP` above the first
/// line", below means "starting `GAP` under the last".
/// System UI and keyboard insets bound the available space. If neither side
/// can fit an editor, it covers part of the passage within that visible space.
pub(crate) fn geometry(passage: Option<Bounds<Pixels>>, viewport_width: f32, viewport_height: f32, sidebar_width: f32, toolbar_height: f32, column_count: usize, insets: Edges<Pixels>, panel_width: f32) -> Geometry {
    let document_width = (viewport_width - sidebar_width).max(1.0);
    let document_height = (viewport_height - toolbar_height).max(1.0);
    let visible_top = (f32::from(insets.top) - toolbar_height).clamp(0.0, document_height);
    let visible_bottom = (document_height - f32::from(insets.bottom)).clamp(visible_top, document_height);
    let column_count = column_count.max(1) as f32;
    let column_width = document_width / column_count;

    let passage = passage.map(|bounds| bounds.map(f32::from)).unwrap_or_else(|| Bounds::new(point(sidebar_width, toolbar_height + visible_top + (visible_bottom - visible_top) / 3.0), size(column_width, 0.0)));
    let center_x = (passage.center().x - sidebar_width).clamp(0.0, document_width - f32::EPSILON);
    let top = (passage.top() - toolbar_height).clamp(visible_top, visible_bottom);
    let bottom = (passage.bottom() - toolbar_height).clamp(top, visible_bottom);

    let column = (center_x / column_width).floor().min(column_count - 1.0);
    let column_center = (column + 0.5) * column_width;
    let panel_width = panel_width.min((document_width - INSET * 2.0).max(1.0));
    let maximum_left = (document_width - panel_width).max(0.0);
    let side_inset = INSET.min(maximum_left / 2.0);
    let left = (column_center - panel_width / 2.0).clamp(side_inset, (maximum_left - side_inset).max(side_inset));

    let room_above = (top - GAP - visible_top - INSET).max(1.0);
    let room_below = (visible_bottom - bottom - GAP - INSET).max(1.0);
    // A tall passage can leave no usable space on either side, especially
    // with the keyboard open. Keep the note editable even if the panel must
    // cover part of that passage. Its existing scroll surface handles overflow.
    if room_above.max(room_below) < MIN_HEIGHT {
        return Geometry { left, edge_offset: document_height - visible_bottom + INSET, max_height: (visible_bottom - visible_top - INSET * 2.0).clamp(1.0, MAX_HEIGHT), above: true };
    }
    let above = room_above > room_below;
    Geometry { left, edge_offset: if above { document_height - top + GAP } else { bottom + GAP }, max_height: (if above { room_above } else { room_below }).min(MAX_HEIGHT), above }
}

#[cfg(test)]
mod tests {
    use super::*;
    use book_model::{Annotation, AnnotationAnchor, AnnotationStyle};
    use content_address::BookId;
    use gpui::{Render, ScrollHandle, TestAppContext, VisualTestContext, div, point};

    struct EditorTest {
        note: Entity<InputState>,
        annotation: Annotation,
        open: bool,
        above: bool,
        scroll: Option<ScrollHandle>,
        document_clicks: usize,
    }

    impl EditorTest {
        fn save_bookmark(&mut self, _: &mut Window, cx: &mut Context<Self>) {
            let name = self.note.read(cx).value();
            if name.trim().is_empty() {
                return;
            }
            self.annotation.set_bookmark_name(name.trim().to_owned());
            self.open = false;
            cx.notify();
        }
    }

    impl EditorTest {
        fn dismiss_annotation_editor(&mut self, _: &mut Window, cx: &mut Context<Self>) {
            self.open = false;
            cx.notify();
        }
    }

    impl Render for EditorTest {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let mut surface = components::reader_document_body().id("test-annotation-document").on_click(cx.listener(|this, _, _, _| this.document_clicks += 1)).child(div().id("highlight").w(px(80.0)).h(px(30.0)).on_click(cx.listener(
                |this, _, _, cx| {
                    this.open = true;
                    cx.notify();
                },
            )));
            if self.open {
                self.scroll = Some(window.use_keyed_state("test-editor", cx, |_, _| ScrollHandle::default()).read(cx).clone());
                let geometry = Geometry { left: 120.0, edge_offset: 100.0, max_height: 250.0, above: self.above };
                surface = surface.child(bookmark_editor(&cx.entity(), geometry, &self.note, components::browser_theme(cx), cx, Self::save_bookmark, Self::dismiss_annotation_editor));
            }
            surface
        }
    }

    fn setup(cx: &mut TestAppContext, above: bool) -> (Entity<EditorTest>, &mut VisualTestContext) {
        cx.update(gpui_component::init);
        let (root, visual) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| {
                let note = cx.new(|cx| components::annotation_note_input(window, cx));
                watch_name_validity(&note, cx, |this: &EditorTest| this.annotation.is_bookmark());
                EditorTest {
                    note,
                    annotation: Annotation {
                        kind: book_model::AnnotationKind::Passage,
                        source: book_model::AnnotationSource::User,
                        recurrence: None,
                        id: "test-highlight".to_owned(),
                        book_id: BookId::from_bytes([0; 32]),
                        anchor: AnnotationAnchor::epub_cfi("epubcfi(/6/2!/4/2/1:0)".to_owned()),
                        exact_text: "Highlighted text".to_owned(),
                        style: AnnotationStyle::Highlight,
                        color: components::READER_ANNOTATION_DEFAULT_COLOR,
                        note: String::new(),
                        created_at: 0,
                        toc_ordinal: None,
                        progress: None,
                        modified_at: 0,
                        deleted: false,
                    },
                    open: false,
                    above,
                    scroll: None,
                    document_clicks: 0,
                }
            });
            gpui_component::Root::new(editor, window, cx)
        });
        let editor = visual.update(|_, cx| root.read(cx).view().clone().downcast::<EditorTest>().ok().unwrap());
        (editor, visual)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }

    #[gpui::test]
    fn dismissing_bookmark_editor_discards_unsaved_names(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx, false);
        for (saved, escape) in [("", false), ("Existing bookmark", false), ("Existing bookmark", true)] {
            view.update_in(cx, |view, window, cx| {
                view.annotation.kind = book_model::AnnotationKind::Bookmark { name: String::new() };
                view.annotation.set_bookmark_name(saved.to_owned());
                view.open = true;
                view.note.update(cx, |input, cx| {
                    input.set_placeholder("Name bookmark", window, cx);
                    input.set_value("", window, cx);
                    input.focus(window, cx);
                });
                cx.notify();
            });
            draw(cx);
            let save = cx.debug_bounds("reader-bookmark-save").unwrap();
            cx.simulate_click(save.center(), Default::default());
            view.read_with(cx, |view, _| assert!(view.open, "blank names cannot be saved"));
            cx.simulate_input("Unsaved name");
            if escape {
                cx.simulate_keystrokes("escape");
            } else {
                cx.simulate_click(point(px(600.0), px(400.0)), Default::default());
            }
            draw(cx);
            view.read_with(cx, |view, _| {
                assert!(!view.open);
                assert_eq!(view.annotation.bookmark_name(), Some(saved));
            });
        }
    }
}

/// Save or Enter commits the bookmark name. Dismissal discards its edits.
pub(crate) fn bookmark_editor<C: 'static>(
    target: &Entity<C>, geometry: Geometry, name: &Entity<InputState>, theme: components::BrowserTheme, cx: &App, save_bookmark: fn(&mut C, &mut Window, &mut Context<C>), dismiss_editor: fn(&mut C, &mut Window, &mut Context<C>),
) -> AnyElement {
    let dismiss = target.clone();
    let keyboard = target.clone();
    let enter = target.clone();
    let save = target.clone();
    let save_button = components::primary_button("reader-bookmark-save").label(text!(reader::save)).disabled(name.read(cx).value().trim().is_empty()).debug_selector(|| "reader-bookmark-save".into()).on_click(move |_, window, cx| {
        cx.stop_propagation();
        save.update(cx, |this, cx| save_bookmark(this, window, cx));
    });
    components::modal_form_surface(theme)
        .id("reader-bookmark-editor")
        .debug_selector(|| "reader-bookmark-popup".into())
        .absolute()
        .w(gpui::rems(components::ANNOTATION_EDITOR_WIDTH_REM))
        .max_w_full()
        .max_h(px(geometry.max_height))
        .left(px(geometry.left))
        .when(geometry.above, |panel| panel.bottom(px(geometry.edge_offset)))
        .when(!geometry.above, |panel| panel.top(px(geometry.edge_offset)))
        .capture_action(move |action: &InputEnter, window, cx| {
            if action.shift || action.secondary {
                return;
            }
            // Submit before the shared note input can insert a newline.
            enter.update(cx, |this, cx| save_bookmark(this, window, cx));
            cx.stop_propagation();
        })
        .on_mouse_down_out(move |_, window, cx| {
            dismiss.update(cx, |this, cx| dismiss_editor(this, window, cx));
            cx.stop_propagation();
        })
        .on_key_down(move |event, window, cx| {
            if event.keystroke.key == "escape" {
                keyboard.update(cx, |this, cx| dismiss_editor(this, window, cx));
                cx.stop_propagation();
            }
        })
        .child(components::column(components::SPACE_SM).w_full().child(Input::new(name).appearance(false).w_full()).child(components::action_row().justify_end().child(save_button)))
        .into_any_element()
}
