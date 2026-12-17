use gpui::prelude::*;
use gpui::{Anchor, Anchored, AnyElement, App, Deferred, Div, ElementId, Entity, MouseButton, Pixels, Point, Size, Stateful, Window, anchored, deferred, px, transparent_black};
use gpui_component::Theme;
use gpui_component::popover::{PopoverState, popover_scope};
use std::rc::Rc;

use super::{anchor_to_window, bottom_sheet_overlay, modal_form_surface, modal_overlay, modal_scrim};
use crate::{BrowserTheme, SPACE_MD, absolute_full_size, touch_ui};

/// Placement is independent of the popup content and its optional header/footer.
#[derive(Clone, Copy)]
pub enum PopupPlacement {
    Dialog,
    Sheet,
    Anchored(Point<Pixels>),
}

impl PopupPlacement {
    pub fn for_input(anchor: Option<Point<Pixels>>) -> Self {
        if touch_ui() { Self::Sheet } else { anchor.map_or(Self::Dialog, Self::Anchored) }
    }
}

/// A touch sheet or desktop popup with input containment, constrained to the safe viewport.
/// `height` fixes its height; otherwise the surface fits its content up to `size`.
pub fn popup_surface(size: Size<Pixels>, height: Option<Pixels>, window: &Window, cx: &App) -> Div {
    let theme = crate::browser_theme(cx);
    let safe = window.safe_viewport_bounds().size;
    let limit = if touch_ui() { safe.height * 0.8 } else { size.height.min((safe.height - px(2.0 * SPACE_MD)).max(px(0.0))) };
    modal_form_surface(theme)
        .font_family(Theme::global(cx).font_family.clone())
        .text_size(Theme::global(cx).font_size)
        .w(size.width)
        .max_w((safe.width - px(2.0 * SPACE_MD)).max(px(0.0)))
        .max_h(limit)
        .when_some(height, |surface, height| surface.h(height.min(limit)))
        .when(touch_ui(), |surface| surface.w_full().max_w_full())
        .overflow_hidden()
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
}

/// Outside clicks and secondary-button presses dismiss; pointer input stays contained.
pub fn popup_scrim(id: impl Into<ElementId>, theme: BrowserTheme, dismiss: impl Fn(&mut Window, &mut App) + 'static) -> Stateful<Div> {
    let dismiss = Rc::new(dismiss);
    let secondary = dismiss.clone();
    modal_scrim(id, theme)
        .when(!touch_ui(), |scrim| scrim.bg(transparent_black()))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
            secondary(window, cx);
            cx.stop_propagation();
        })
        .on_click(move |_, window, cx| {
            dismiss(window, cx);
            cx.stop_propagation();
        })
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
}

/// Shared popup placement. Existing owners retain focus, dismissal and safe-area policy.
pub fn popup_overlay(placement: PopupPlacement, scrim: Option<AnyElement>, content: impl IntoElement, window: &Window) -> AnyElement {
    let content = content.into_any_element();
    let (layer, content) = match placement {
        PopupPlacement::Dialog => (modal_overlay(), content),
        PopupPlacement::Sheet => (bottom_sheet_overlay(), content),
        PopupPlacement::Anchored(position) => (absolute_full_size(), anchored().anchor(Anchor::TopLeft).position(position).snap_to_window().child(content).into_any_element()),
    };
    anchor_to_window(layer.occlude().children(scrim).child(content), window).into_any_element()
}

/// A responsive popup with shared focus, dismissal, and input containment.
/// The owner supplies content and decides what dismissal closes.
pub fn popup(id: &'static str, state: &Entity<PopoverState>, surface: Div, on_dismiss: impl Fn(&mut Window, &mut App) + 'static, window: &Window, cx: &mut App) -> Deferred {
    let surface = surface.id(id).on_click(|_, _, cx| cx.stop_propagation());
    let surface = popover_scope(surface, state, on_dismiss, window, cx);
    let target = state.clone();
    let scrim = popup_scrim((id, 0usize), crate::browser_theme(cx), move |window, cx| target.update(cx, |state, cx| state.dismiss(window, cx)));
    deferred(popup_overlay(PopupPlacement::for_input(None), Some(scrim.into_any_element()), surface, window))
}

/// Place a desktop popup inside the window's edges.
pub fn pointer_menu(menu: impl IntoElement, position: gpui::Point<Pixels>) -> Anchored {
    anchored().position(position).snap_to_window_with_margin(px(8.0)).anchor(gpui::Anchor::TopLeft).child(menu)
}
