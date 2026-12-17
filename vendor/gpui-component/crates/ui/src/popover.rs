use gpui::{
    Anchor, Anchored, AnyElement, App, Bounds, Context, Deferred, DismissEvent, Div, ElementId,
    Element, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyBinding,
    MouseButton, ParentElement, Pixels, Point, Render, RenderOnce, Stateful, StatefulInteractiveElement as _, StyleRefinement,
    Styled, Subscription, Window, anchored, deferred, div, prelude::FluentBuilder as _, px,
};
use std::{cell::Cell, rc::Rc};

use crate::{
    ActiveTheme as _, ElementExt, FocusTrapElement as _, Selectable, StyledExt as _, actions::Cancel, global_state::GlobalState, v_flex,
};

/// A viewport-centered touch overlay shared by popovers and manually placed menus.
/// Content keeps its natural size until it reaches the safe viewport edges.
pub fn centered_overlay(content: impl IntoElement, window: &Window, cx: &App) -> Anchored {
    let viewport = window.input_viewport();
    let safe = window.insets().effective();
    anchored().position(viewport.origin + gpui::point(safe.left, safe.top)).child(
        div()
            .w((viewport.size.width - safe.left - safe.right).max(px(1.)))
            .h((viewport.size.height - safe.top - safe.bottom).max(px(1.)))
            .flex()
            .items_center()
            .justify_center()
            .p(px(8.))
            .occlude()
            .bg(cx.theme().overlay)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().id("centered-popover-content").min_h_0().max_h_full().max_w_full().overflow_y_scroll().child(content)),
    )
}

const CONTEXT: &str = "Popover";
pub(crate) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Cancel, Some(CONTEXT)),
        #[cfg(not(target_os = "android"))]
        KeyBinding::new("back", Cancel, Some(CONTEXT)),
    ])
}

/// Give custom modal layouts the popover's focus and dismissal lifecycle.
pub fn popover_scope<E, F: Fn(&mut Window, &mut App) + 'static>(
    content: E,
    state: &Entity<PopoverState>,
    on_dismiss: F,
    window: &Window,
    cx: &mut App,
) -> impl IntoElement + use<E, F>
where
    E: InteractiveElement + ParentElement + Styled + Element + 'static,
{
    let target = state.downgrade();
    let on_dismiss = Rc::new(on_dismiss);
    state.update(cx, |state, _| {
        state.on_open_change = Some(Rc::new(move |open, window, cx| {
            if !*open {
                let target = target.clone();
                let on_dismiss = on_dismiss.clone();
                window.defer(cx, move |window, cx| {
                    if target.upgrade().is_some_and(|state| !state.read(cx).is_open()) {
                        on_dismiss(window, cx);
                    }
                });
            }
        }));
    });
    if state.read(cx).is_open() {
        crate::Root::register_popover(state.downgrade(), window, cx);
    }
    let focus = state.focus_handle(cx);
    content
        .track_focus(&focus)
        .key_context("Popover Dialog")
        .on_action(window.listener_for(state, PopoverState::on_action_cancel))
        .on_key_down(|event, _, cx| {
            if event.keystroke.key != "escape" && event.keystroke.key_char.as_deref().is_none_or(|text| text.chars().all(char::is_control)) {
                cx.stop_propagation();
            }
        })
        .focus_trap("popover-scope", &focus)
}

/// A popover element that can be triggered by a button or any other element.
#[derive(IntoElement)]
pub struct Popover {
    id: ElementId,
    state: Option<Entity<PopoverState>>,
    style: StyleRefinement,
    anchor: Anchor,
    position: Option<Point<Pixels>>,
    default_open: bool,
    open: Option<bool>,
    tracked_focus_handle: Option<FocusHandle>,
    trigger: Option<Box<dyn FnOnce(bool, &Window, &App) -> AnyElement + 'static>>,
    content: Option<
        Rc<
            dyn Fn(&mut PopoverState, &mut Window, &mut Context<PopoverState>) -> AnyElement
                + 'static,
        >,
    >,
    children: Vec<AnyElement>,
    /// Style for trigger element.
    /// This is used for hotfix the trigger element style to support w_full.
    trigger_style: Option<StyleRefinement>,
    mouse_button: MouseButton,
    appearance: bool,
    overlay_closable: bool,
    centered: bool,
    on_open_change: Option<Rc<dyn Fn(&bool, &mut Window, &mut App)>>,
}

impl Popover {
    /// Create a new Popover with `view` mode.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            state: None,
            style: StyleRefinement::default(),
            anchor: Anchor::TopLeft,
            position: None,
            trigger: None,
            trigger_style: None,
            content: None,
            tracked_focus_handle: None,
            children: vec![],
            mouse_button: MouseButton::Left,
            appearance: true,
            overlay_closable: true,
            centered: false,
            default_open: false,
            open: None,
            on_open_change: None,
        }
    }

    /// Use shared component state for programmatic opening and dismissal.
    pub fn with_state(mut self, state: Entity<PopoverState>) -> Self {
        self.state = Some(state);
        self
    }

    /// Center the overlay even when the primary input is a mouse.
    pub fn centered(mut self, centered: bool) -> Self {
        self.centered = centered;
        self
    }

    /// Set the anchor corner of the popover, default is [`Anchor::TopLeft`].
    ///
    /// Imagine the popover has a pointer tip (like a speech bubble's tail). The
    /// anchor is where that tip sits relative to the trigger: `Anchor::TopLeft`
    /// places it at the trigger's top-left corner, `Anchor::BottomRight` at the
    /// bottom-right, and so on. The popover then hangs off that point.
    pub fn anchor(mut self, anchor: impl Into<Anchor>) -> Self {
        self.anchor = anchor.into();
        self
    }

    /// Attach to an explicit window position without trigger spacing or automatic repositioning.
    /// The caller must fit the content inside the window.
    pub fn position(mut self, position: Point<Pixels>) -> Self {
        self.position = Some(position);
        self
    }

    /// Set the mouse button to trigger the popover, default is `MouseButton::Left`.
    pub fn mouse_button(mut self, mouse_button: MouseButton) -> Self {
        self.mouse_button = mouse_button;
        self
    }

    /// Set the trigger element of the popover.
    pub fn trigger<T>(mut self, trigger: T) -> Self
    where
        T: Selectable + IntoElement + 'static,
    {
        self.trigger = Some(Box::new(|is_open, _, _| {
            let selected = trigger.is_selected();
            trigger.selected(selected || is_open).into_any_element()
        }));
        self
    }

    /// Set the default open state of the popover, default is `false`.
    ///
    /// This is only used to initialize the open state of the popover.
    ///
    /// And please note that if you use the `open` method, this value will be ignored.
    pub fn default_open(mut self, open: bool) -> Self {
        self.default_open = open;
        self
    }

    /// Force set the open state of the popover.
    ///
    /// If this is set, the popover will be controlled by this value.
    ///
    /// NOTE: You must be used in conjunction with `on_open_change` to handle state changes.
    pub fn open(mut self, open: bool) -> Self {
        self.open = Some(open);
        self
    }

    /// Add a callback to be called when the open state changes.
    ///
    /// The first `&bool` parameter is the **new open state**.
    ///
    /// This is useful when using the `open` method to control the popover state.
    pub fn on_open_change<F>(mut self, callback: F) -> Self
    where
        F: Fn(&bool, &mut Window, &mut App) + 'static,
    {
        self.on_open_change = Some(Rc::new(callback));
        self
    }

    /// Set the style for the trigger element.
    pub fn trigger_style(mut self, style: StyleRefinement) -> Self {
        self.trigger_style = Some(style);
        self
    }

    /// Set whether clicking outside the popover will dismiss it, default is `true`.
    pub fn overlay_closable(mut self, closable: bool) -> Self {
        self.overlay_closable = closable;
        self
    }

    /// Set the content builder for content of the Popover.
    ///
    /// This callback will called every time on render the popover.
    /// So, you should avoid creating new elements or entities in the content closure.
    pub fn content<F, E>(mut self, content: F) -> Self
    where
        E: IntoElement,
        F: Fn(&mut PopoverState, &mut Window, &mut Context<PopoverState>) -> E + 'static,
    {
        self.content = Some(Rc::new(move |state, window, cx| {
            content(state, window, cx).into_any_element()
        }));
        self
    }

    /// Set whether the popover no style, default is `false`.
    ///
    /// If no style:
    ///
    /// - The popover will not have a bg, border, shadow, or padding.
    /// - The click out of the popover will not dismiss it.
    pub fn appearance(mut self, appearance: bool) -> Self {
        self.appearance = appearance;
        self
    }

    /// Bind the focus handle to receive focus when the popover is opened.
    /// If you not set this, a new focus handle will be created for the popover to
    ///
    /// If popover is opened, the focus will be moved to the focus handle.
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.tracked_focus_handle = Some(handle.clone());
        self
    }

    pub(crate) fn resolved_corner(anchor: Anchor, trigger_bounds: Bounds<Pixels>) -> Point<Pixels> {
        match anchor {
            Anchor::TopLeft => trigger_bounds.origin,
            Anchor::TopCenter => trigger_bounds.top_center(),
            Anchor::TopRight => trigger_bounds.top_right(),
            Anchor::BottomLeft => Point {
                x: trigger_bounds.origin.x,
                y: trigger_bounds.origin.y - trigger_bounds.size.height,
            },
            Anchor::BottomCenter => Point {
                x: trigger_bounds.top_center().x,
                y: trigger_bounds.origin.y - trigger_bounds.size.height,
            },
            Anchor::BottomRight => Point {
                x: trigger_bounds.top_right().x,
                y: trigger_bounds.origin.y - trigger_bounds.size.height,
            },
            // Fallback for LeftCenter/RightCenter – adjust as needed.
            _ => trigger_bounds.origin,
        }
    }
}

impl ParentElement for Popover {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl Styled for Popover {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

pub struct PopoverState {
    focus_handle: FocusHandle,
    pub(crate) tracked_focus_handle: Option<FocusHandle>,
    pub(crate) previous_focus_handle: Option<FocusHandle>,
    trigger_bounds: Bounds<Pixels>,
    trigger_bounds_captured: bool,
    open: bool,
    priority: usize,
    on_open_change: Option<Rc<dyn Fn(&bool, &mut Window, &mut App)>>,
    can_cancel: Option<Rc<dyn Fn(&Window, &App) -> bool>>,

    _dismiss_subscription: Option<Subscription>,
}

impl PopoverState {
    pub fn new(default_open: bool, cx: &mut Context<Self>) -> Self {
        cx.on_release(|state, cx| {
            if cx.has_global::<GlobalState>() {
                GlobalState::global_mut(cx).unregister_deferred_popover(&state.focus_handle);
            }
        })
        .detach();
        Self {
            focus_handle: cx.focus_handle(),
            tracked_focus_handle: None,
            previous_focus_handle: None,
            trigger_bounds: Bounds::default(),
            trigger_bounds_captured: false,
            open: default_open,
            priority: 0,
            on_open_change: None,
            can_cancel: None,
            _dismiss_subscription: None,
        }
    }

    /// Check if the popover is open.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Dismiss the popover if it is open.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.toggle_open(window, cx);
        }
    }

    /// Guard user cancellation, for example while a form request is running.
    /// Programmatic dismissal can still close a completed form.
    pub fn set_can_cancel(&mut self, can_cancel: impl Fn(&Window, &App) -> bool + 'static) {
        self.can_cancel = Some(Rc::new(can_cancel));
    }

    /// Cancel through the same guard for keyboard, native Back, and dismissal events.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open && self.can_cancel.as_ref().is_none_or(|can_cancel| can_cancel(window, cx)) {
            self.dismiss(window, cx);
        }
    }

    /// Open the popover if it is closed.
    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            self.toggle_open(window, cx);
        }
    }

    fn set_open(&mut self, open: bool, window: &Window, cx: &mut Context<Self>) {
        if open && (!self.open || self.priority == 0) {
            self.priority = crate::Root::menu_layer_priority(window, cx);
        }
        self.open = open;
        if self.open {
            GlobalState::global_mut(cx).register_deferred_popover(&self.focus_handle);
        } else {
            GlobalState::global_mut(cx).unregister_deferred_popover(&self.focus_handle);
        }
    }

    fn toggle_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let opening = !self.open;
        if opening {
            // Save the focused element before opening, so we can restore it on close.
            self.previous_focus_handle = window.focused(cx);
        }
        self.set_open(opening, window, cx);
        if self.open {
            let focus_handle = if let Some(tracked_focus_handle) = self.tracked_focus_handle.clone()
            {
                tracked_focus_handle
            } else {
                self.focus_handle.clone()
            };
            focus_handle.focus(window, cx);

            self._dismiss_subscription =
                Some(
                    window.subscribe(&cx.entity(), cx, move |state, _: &DismissEvent, window, cx| {
                        state.update(cx, |state, cx| {
                            state.cancel(window, cx);
                        });
                        window.refresh();
                    }),
                );
        } else {
            self._dismiss_subscription = None;
            // Restore focus to the element that was focused before the popover opened.
            if let Some(prev) = self.previous_focus_handle.take() {
                if self.focus_handle.contains_focused(window, cx) {
                    prev.focus(window, cx);
                }
            }
        }

        if let Some(callback) = self.on_open_change.as_ref() {
            callback(&self.open, window, cx);
        }
        cx.notify();
    }

    fn on_action_cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel(window, cx);
    }
}

impl Focusable for PopoverState {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PopoverState {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl EventEmitter<DismissEvent> for PopoverState {}

impl Popover {
    pub(crate) fn render_popover<E>(
        anchor: Anchor,
        position: Rc<Cell<Point<Pixels>>>,
        content: E,
        priority: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Deferred
    where
        E: IntoElement + 'static,
    {
        if cx.supports_touch_input() {
            return deferred(centered_overlay(content, window, cx)).with_priority(priority);
        }
        deferred(
            anchored()
                .snap_to_window_with_margin(px(8.))
                .anchor(anchor)
                .position(position.get())
                .child(div().relative().child(content)),
        )
        .with_priority(priority)
    }

    pub(crate) fn render_popover_content(
        anchor: Anchor,
        appearance: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        v_flex()
            .id("content")
            .occlude()
            .tab_group()
            .when(appearance, |this| this.popover_style(cx).p_3())
            .map(|this| match anchor {
                Anchor::TopLeft | Anchor::TopCenter | Anchor::TopRight => this.top_1(),
                Anchor::BottomLeft | Anchor::BottomCenter | Anchor::BottomRight => this.bottom_1(),
                Anchor::LeftCenter | Anchor::RightCenter => this.top_1(), // Fallback for centered
            })
    }
}

impl RenderOnce for Popover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let force_open = self.open;
        let default_open = self.default_open;
        let tracked_focus_handle = self.tracked_focus_handle.clone();
        let state = self.state.unwrap_or_else(|| {
            window.use_keyed_state(self.id.clone(), cx, |_, cx| {
                PopoverState::new(default_open, cx)
            })
        });

        state.update(cx, |state, cx| {
            if let Some(tracked_focus_handle) = tracked_focus_handle {
                state.tracked_focus_handle = Some(tracked_focus_handle);
            }
            state.on_open_change = self.on_open_change.clone();
            if let Some(force_open) = force_open {
                state.set_open(force_open, window, cx);
            } else if state.open && state.priority == 0 {
                state.priority = crate::Root::menu_layer_priority(window, cx);
            }
        });

        let open = state.read(cx).open;
        let priority = state.read(cx).priority;
        if open {
            crate::Root::register_popover(state.downgrade(), window, cx);
        }
        let focus_handle = state.read(cx).focus_handle.clone();
        let trigger_bounds = state.read(cx).trigger_bounds;
        let trigger_bounds_captured = state.read(cx).trigger_bounds_captured;

        let Some(trigger) = self.trigger else {
            return div().id("empty");
        };

        let parent_view_id = window.current_view();

        // Shared cell so the deferred Anchored element can read the real trigger bounds at
        // prepaint time (after trigger's on_prepaint has already fired with the correct bounds).
        let explicit_position = self.position;
        let position = Rc::new(Cell::new(explicit_position.unwrap_or_else(|| Self::resolved_corner(
            self.anchor,
            trigger_bounds,
        ))));

        let el = div()
            .id(self.id)
            .child((trigger)(open, window, cx))
            .on_mouse_down(self.mouse_button, {
                let state = state.clone();
                move |_, window, cx| {
                    cx.stop_propagation();
                    state.update(cx, |state, cx| {
                        // We force set open to false to toggle it correctly.
                        // Because if the mouse down out will toggle open first.
                        state.set_open(open, window, cx);
                        if open {
                            state.cancel(window, cx);
                        } else {
                            state.show(window, cx);
                        }
                    });
                    cx.notify(parent_view_id);
                }
            })
            .on_key_down({
                let state = state.clone();
                move |event, window, cx| {
                    if !open && !event.keystroke.modifiers.modified()
                        && matches!(event.keystroke.key.as_str(), "enter" | "space")
                    {
                        cx.stop_propagation();
                        state.update(cx, |state, cx| state.show(window, cx));
                        cx.notify(parent_view_id);
                    }
                }
            })
            .on_prepaint({
                let state = state.clone();
                let position = position.clone();
                let anchor = self.anchor;
                move |bounds, window, cx| {
                    position.set(explicit_position.unwrap_or_else(|| Self::resolved_corner(anchor, bounds)));
                    let first_capture = state.update(cx, |state, _| {
                        let first = !state.trigger_bounds_captured;
                        state.trigger_bounds = bounds;
                        state.trigger_bounds_captured = true;
                        first
                    });
                    // On the very first bounds capture, request a new frame so the popover
                    // renders at the correct position (outside the current paint cycle).
                    if first_capture {
                        window.request_animation_frame();
                    }
                }
            });

        if !open || !trigger_bounds_captured {
            return el;
        }

        let popover_content =
            Self::render_popover_content(self.anchor, self.appearance, window, cx)
                .track_focus(&focus_handle)
                .key_context(CONTEXT)
                .on_action(window.listener_for(&state, PopoverState::on_action_cancel))
                .on_mouse_down(MouseButton::Right, {
                    let state = state.clone();
                    move |_, window, cx| {
                        cx.stop_propagation();
                        state.update(cx, |state, cx| state.cancel(window, cx));
                        cx.notify(parent_view_id);
                    }
                })
                .when_some(self.content, |this, content| {
                    this.child(state.update(cx, |state, cx| (content)(state, window, cx)))
                })
                .children(self.children)
                .when(self.overlay_closable, |this| {
                    this.on_mouse_down_out({
                        let state = state.clone();
                        move |_, window, cx| {
                            state.update(cx, |state, cx| {
                                state.cancel(window, cx);
                            });
                            cx.notify(parent_view_id);
                        }
                    })
                })
                .refine_style(&self.style)
                .when(self.centered || cx.supports_touch_input(), |this| {
                    this.top_0().bottom_auto().left_0().right_auto()
                })
                .when(explicit_position.is_some(), |this| {
                    this.top_0().bottom_auto().left_0().right_auto()
                });

        if explicit_position.is_some() {
            return el.child(deferred(anchored().anchor(self.anchor).position(position.get()).child(popover_content)).with_priority(priority));
        }

        if self.centered {
            return el.child(deferred(centered_overlay(popover_content, window, cx)).with_priority(priority));
        }

        el.child(Self::render_popover(
            self.anchor,
            position,
            popover_content,
            priority,
            window,
            cx,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::MouseButton;

    #[test]
    fn test_popover_builder_chaining() {
        let popover = Popover::new("test")
            .anchor(Anchor::BottomCenter)
            .mouse_button(MouseButton::Right)
            .default_open(true)
            .appearance(false)
            .overlay_closable(false);

        assert_eq!(popover.anchor, Anchor::BottomCenter);
        assert_eq!(popover.mouse_button, MouseButton::Right);
        assert!(popover.default_open);
        assert!(!popover.appearance);
        assert!(!popover.overlay_closable);
    }

    #[test]
    fn test_resolved_corner_top_positions() {
        use gpui::px;

        let bounds = Bounds {
            origin: Point {
                x: px(100.),
                y: px(100.),
            },
            size: gpui::Size {
                width: px(200.),
                height: px(50.),
            },
        };

        let pos = Popover::resolved_corner(Anchor::TopLeft, bounds);
        assert_eq!(pos.x, px(100.));
        assert_eq!(pos.y, px(100.));

        let pos = Popover::resolved_corner(Anchor::TopCenter, bounds);
        assert_eq!(pos.x, px(200.));
        assert_eq!(pos.y, px(100.));

        let pos = Popover::resolved_corner(Anchor::TopRight, bounds);
        assert_eq!(pos.x, px(300.));
        assert_eq!(pos.y, px(100.));

        let pos = Popover::resolved_corner(Anchor::BottomLeft, bounds);
        assert_eq!(pos.x, px(100.));
        assert_eq!(pos.y, px(50.));

        let pos = Popover::resolved_corner(Anchor::BottomCenter, bounds);
        assert_eq!(pos.x, px(200.));
        assert_eq!(pos.y, px(50.));

        let pos = Popover::resolved_corner(Anchor::BottomRight, bounds);
        assert_eq!(pos.x, px(300.));
        assert_eq!(pos.y, px(50.));
    }
}
