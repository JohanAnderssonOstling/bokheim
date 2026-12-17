use std::panic::Location;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, Div, Element, ElementId, InteractiveElement, IntoElement, ListState, ParentElement, Pixels, RenderOnce, ScrollHandle, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, Window, canvas, div, point, px,
};
use gpui_component::StyledExt;
use gpui_component::scroll::{Scrollbar, ScrollbarAxis};

pub use gpui::{PAGE_WHEEL_REPEAT_INTERVAL, page_wheel_ready};

/// Adds Bokheim's keyboard paging behavior to a scrollable element.
pub trait ScrollableElement: InteractiveElement + Styled + ParentElement + Element {
    /// Adds a vertical scrollbar. Left pages up and right pages down by the
    /// scroll area's measured viewport height.
    #[track_caller]
    fn overflow_y_scrollbar(self) -> Scrollable<Self> {
        Scrollable::new(self)
    }

    /// Adds vertical scrolling without drawing a bar inside the surface.
    fn overflow_y_scroll_hidden(self) -> Scrollable<Self> {
        Scrollable::new(self).hide_scrollbar()
    }

    /// Adds a vertical scrollbar driven by a scroll handle the caller owns, for
    /// surfaces that have to move the offset themselves — bringing a control
    /// reached with the keyboard into view, for one.
    #[track_caller]
    fn overflow_y_scrollbar_with_handle(self, handle: &ScrollHandle) -> Scrollable<Self> {
        Scrollable { handle: Some(handle.clone()), ..Scrollable::new(self) }
    }

    /// Adds a vertical scrollbar with a stable identity supplied by the
    /// caller. This is useful for repeated scroll surfaces rendered from the
    /// same source location, such as the columns in a folder picker.
    fn overflow_y_scrollbar_with_id(self, id: impl Into<ElementId>) -> Scrollable<Self> {
        Scrollable { id: id.into(), ..Scrollable::new(self) }
    }
}

/// A vertical scroll container with an overlaid scrollbar and viewport paging.
#[derive(IntoElement)]
pub struct Scrollable<E: InteractiveElement + Styled + ParentElement + Element> {
    id: ElementId,
    element: E,
    show_scrollbar: bool,
    fit_content: bool,
    /// A handle supplied by the caller, for surfaces that scroll themselves.
    /// Without one the surface keeps its own offset across frames.
    handle: Option<ScrollHandle>,
}

impl<E> Scrollable<E>
where
    E: InteractiveElement + Styled + ParentElement + Element,
{
    #[track_caller]
    fn new(element: E) -> Self {
        Self { id: ElementId::CodeLocation(*Location::caller()), element, show_scrollbar: true, fit_content: false, handle: None }
    }

    /// Give an existing scroll component a stable identity.
    pub fn with_id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    /// Keep scrolling and the surface's stable identity without drawing a bar.
    pub fn hide_scrollbar(mut self) -> Self {
        self.show_scrollbar = false;
        self
    }

    /// Grow with the content, then shrink and scroll when the parent caps its height.
    pub fn fit_content(mut self) -> Self {
        self.fit_content = true;
        self
    }
}

impl<E> Styled for Scrollable<E>
where
    E: InteractiveElement + Styled + ParentElement + Element,
{
    fn style(&mut self) -> &mut StyleRefinement {
        self.element.style()
    }
}

impl<E> ParentElement for Scrollable<E>
where
    E: InteractiveElement + Styled + ParentElement + Element,
{
    fn extend(&mut self, elements: impl IntoIterator<Item = gpui::AnyElement>) {
        self.element.extend(elements);
    }
}

impl<E> InteractiveElement for Scrollable<E>
where
    E: InteractiveElement + Styled + ParentElement + Element,
{
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.element.interactivity()
    }
}

impl<E> RenderOnce for Scrollable<E>
where
    E: InteractiveElement + Styled + ParentElement + Element + 'static,
{
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll_handle = match self.handle.take() {
            Some(handle) => handle,
            None => window.use_keyed_state(self.id.clone(), cx, |_, _| ScrollHandle::default()).read(cx).clone(),
        };
        let root_style = outer_layout_style(&mut self.element);

        let content = self.element.id((self.id.clone(), "content")).flex_none().h_auto().min_h_full().when(self.fit_content, |content| content.min_h_0());
        let scroll_area = div().id((self.id.clone(), "area")).size_full().flex().track_scroll(&scroll_handle).flex_col().overflow_y_scroll().when(self.fit_content, |area| area.h_auto().min_h_0().flex_auto()).child(content);

        let scrollbar = self.show_scrollbar.then(|| Scrollbar::new(&scroll_handle).id((self.id.clone(), "scrollbar")).axis(ScrollbarAxis::Vertical));
        div()
            .id(self.id)
            .size_full()
            .relative()
            .refine_style(&root_style)
            .when(self.fit_content, |root| root.h_auto().min_h_0().flex_auto().flex().flex_col())
            .on_key_down(page_with_arrow_keys(scroll_handle.clone()))
            .child(scroll_area)
            .children(scrollbar)
    }
}

impl ScrollableElement for Div {}
impl<E> ScrollableElement for Stateful<E>
where
    E: ParentElement + Styled + Element,
    Self: InteractiveElement,
{
}

/// Preserve measured rows and scroll anchors outside the changed range.
/// Related views can keep independent scroll states over the same row indices.
pub fn replace_list_rows<R: PartialEq>(states: &[ListState], previous: &mut Vec<R>, rows: Vec<R>) {
    let prefix = previous.iter().zip(&rows).take_while(|(old, new)| old == new).count();
    let suffix = previous[prefix..].iter().rev().zip(rows[prefix..].iter().rev()).take_while(|(old, new)| old == new).count();
    if prefix + suffix != previous.len() || previous.len() != rows.len() {
        for state in states {
            state.splice_with_uniform_height(prefix..previous.len() - suffix, rows.len() - prefix - suffix, px(80.0));
        }
        *previous = rows;
    }
}

/// Restore off-screen height estimates after GPUI invalidates them on resize.
/// Place beside the list inside its positioned viewport.
pub fn list_resize_hints(state: ListState, height: Pixels) -> impl IntoElement {
    let previous_width = state.viewport_bounds().size.width;
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            if state.viewport_bounds().size.width != previous_width {
                state.clone().with_uniform_item_height(height);
                window.refresh();
            }
        },
    )
    .absolute()
    .size_full()
}

pub(crate) fn page_with_arrow_keys(scroll_handle: ScrollHandle) -> impl Fn(&gpui::KeyDownEvent, &mut Window, &mut App) + 'static {
    move |event, window, cx| {
        if event.keystroke.modifiers != gpui::Modifiers::default() {
            return;
        }

        let Some(direction) = page_direction(&event.keystroke.key) else { return };
        page_scroll(&scroll_handle, direction, window, cx);
    }
}

fn page_direction(key: &str) -> Option<f32> {
    match key {
        "left" | "pageup" => Some(1.0),
        "right" | "pagedown" => Some(-1.0),
        _ => None,
    }
}

fn page_scroll(scroll_handle: &ScrollHandle, direction: f32, window: &mut Window, cx: &mut App) {
    let bounds = scroll_handle.bounds();
    if bounds.size.height <= gpui::Pixels::ZERO || scroll_handle.max_offset().y <= gpui::Pixels::ZERO {
        return;
    }

    if scroll_handle.scroll_by_page(point(0.0, direction), window, cx) {
        cx.stop_propagation();
    }
}

fn outer_layout_style<E: Styled>(element: &mut E) -> StyleRefinement {
    let style = element.style();
    // Scrollable renders an extra viewport wrapper around the supplied
    // element. Positioning belongs to that outer layout box; leaving it on the
    // inner content makes an `absolute()` scroll surface participate in its
    // parent's flex layout and positions only the content inside the wrapper.
    let position = style.position.take();
    let inset = std::mem::take(&mut style.inset);
    StyleRefinement {
        position,
        inset,
        size: style.size.clone(),
        min_size: style.min_size.clone(),
        max_size: style.max_size.clone(),
        flex_grow: style.flex_grow,
        flex_shrink: style.flex_shrink,
        flex_basis: style.flex_basis,
        align_self: style.align_self,
        ..Default::default()
    }
}
