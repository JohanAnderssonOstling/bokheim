//! Shared lifetime and placement for library context menus.

use gpui::{AnyElement, AnyWindowHandle, App, AppContext, Context, Entity, Focusable, IntoElement, Pixels, Point, Render, Subscription, Window, deferred, div};
use gpui_component::menu::PopupMenu;
use gpui_component::popover::{PopoverState, centered_overlay};
use ui_components as components;

pub(super) type OverlayContent = (Entity<PopoverState>, Box<dyn Fn(&mut Window, &mut Context<ContextMenu>) -> AnyElement>);

enum ActiveMenu {
    Popup { menu: Entity<PopupMenu>, position: Point<Pixels>, _subscription: Subscription },
    Custom(OverlayContent),
}

/// Owns the current menu, its dismissal, and any custom content it hosts.
pub(crate) struct ContextMenu {
    active: Option<(AnyWindowHandle, ActiveMenu)>,
}

impl ContextMenu {
    pub(crate) fn new<T: 'static>(cx: &mut Context<T>) -> Entity<Self> {
        cx.new(|cx| {
            cx.on_release(|menu: &mut Self, cx| {
                menu.close(cx);
            })
            .detach();
            Self { active: None }
        })
    }

    pub(crate) fn is_open(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn show(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>, items: impl FnOnce(PopupMenu) -> PopupMenu + 'static) {
        self.dismiss_in(window, cx);
        let mobile = cx.supports_touch_input() || components::touch_ui() || components::uses_mobile_navigation(window);
        let menu = PopupMenu::build(window, cx, move |menu, _, _| items(menu).touch_friendly(mobile).scrollable(true));
        if menu.read(cx).is_empty() {
            return;
        }
        let subscription = cx.subscribe(&menu, |host, dismissed, _: &gpui::DismissEvent, cx| {
            if matches!(&host.active, Some((_, ActiveMenu::Popup { menu, .. })) if menu == &dismissed) {
                host.active = None;
                cx.notify();
            }
        });
        menu.focus_handle(cx).focus(window, cx);
        self.active = Some((window.window_handle(), ActiveMenu::Popup { menu, position, _subscription: subscription }));
        cx.notify();
    }

    pub(super) fn show_content(&mut self, build: impl FnOnce(&mut Window, &mut Context<Self>) -> OverlayContent, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_in(window, cx);
        self.active = Some((window.window_handle(), ActiveMenu::Custom(build(window, cx))));
        cx.notify();
    }

    pub(super) fn dismiss_content(&mut self, state: &Entity<PopoverState>, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(&self.active, Some((_, ActiveMenu::Custom((active, _)))) if active == state) {
            self.dismiss_in(window, cx);
        }
    }

    pub(crate) fn dismiss(&mut self, cx: &mut Context<Self>) {
        if self.close(cx) {
            cx.notify();
        }
    }

    /// Close the active surface before a command changes focus or navigates.
    pub(crate) fn dismiss_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, dismiss)) = self.take_dismissal() {
            dismiss(window, cx);
            cx.notify();
        }
    }

    fn take_dismissal(&mut self) -> Option<(AnyWindowHandle, impl FnOnce(&mut Window, &mut App) + use<>)> {
        let (window, active) = self.active.take()?;
        Some((window, move |window: &mut Window, cx: &mut App| match active {
            ActiveMenu::Popup { menu, .. } => menu.update(cx, |menu, cx| menu.cancel(window, cx)),
            ActiveMenu::Custom((state, _)) => state.update(cx, |state, cx| state.dismiss(window, cx)),
        }))
    }

    fn close(&mut self, cx: &mut App) -> bool {
        let Some((window, dismiss)) = self.take_dismissal() else { return false };
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| dismiss(window, cx));
        });
        true
    }
}

impl Render for ContextMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((_, ActiveMenu::Popup { menu, position, .. })) = &self.active {
            let layer = if cx.supports_touch_input() || components::touch_ui() || components::uses_mobile_navigation(window) { centered_overlay(menu.clone(), window, cx) } else { components::pointer_menu(menu.clone(), *position) };
            return deferred(layer).with_priority(1).into_any_element();
        }
        match &self.active {
            Some((_, ActiveMenu::Custom((_, render)))) => render(window, cx),
            _ => div().into_any_element(),
        }
    }
}
