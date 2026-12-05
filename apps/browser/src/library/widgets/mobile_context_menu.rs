//! Shared lifetime and placement for library context menus.

use super::book_menu::BookOverlay;
use crate::library::operations::BookCommands;
use library_model::BookCardRow;

use gpui::{AnyWindowHandle, App, AppContext, Context, Entity, Focusable, IntoElement, Pixels, Point, Render, Subscription, Window, deferred, div};
use gpui_component::menu::PopupMenu;
use gpui_component::popover::centered_overlay;
use ui_components as components;

enum ActiveMenu {
    Pending,
    Popup { menu: Entity<PopupMenu>, position: Point<Pixels>, _subscription: Subscription },
    Book { view: Entity<BookOverlay>, _subscription: Subscription },
}

/// Owns the current menu, its dismissal, and any custom content it hosts.
pub(crate) struct ContextMenu {
    active: Option<(AnyWindowHandle, ActiveMenu)>,
    generation: u64,
}

impl ContextMenu {
    pub(crate) fn new<T: 'static>(cx: &mut Context<T>) -> Entity<Self> {
        cx.new(|cx| {
            cx.on_release(|menu: &mut Self, cx| {
                menu.close(cx);
            })
            .detach();
            Self { active: None, generation: 0 }
        })
    }

    pub(crate) fn is_open(&self) -> bool {
        self.active.is_some()
    }

    /// Close the previous surface before building another, after current leases end.
    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>, build: impl FnOnce(&mut Window, &mut Context<Self>) -> Option<ActiveMenu> + 'static) {
        self.dismiss(cx);
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.active = Some((window.window_handle(), ActiveMenu::Pending));
        cx.notify();
        cx.defer_in(window, move |host, window, cx| {
            if host.generation != generation || !host.is_open() {
                return;
            }
            host.active = build(window, cx).map(|menu| (window.window_handle(), menu));
            cx.notify();
        });
    }

    pub(crate) fn show(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>, items: impl FnOnce(PopupMenu) -> PopupMenu + 'static) {
        self.open(window, cx, move |window, cx| {
            let mobile = cx.supports_touch_input() || components::touch_ui() || components::uses_mobile_navigation(window);
            let menu = PopupMenu::build(window, cx, move |menu, _, _| items(menu).touch_friendly(mobile).scrollable(true));
            if menu.read(cx).is_empty() {
                return None;
            }
            let subscription = cx.subscribe(&menu, |host, dismissed, _: &gpui::DismissEvent, cx| {
                if matches!(&host.active, Some((_, ActiveMenu::Popup { menu, .. })) if menu == &dismissed) {
                    host.active = None;
                    cx.notify();
                }
            });
            menu.focus_handle(cx).focus(window, cx);
            Some(ActiveMenu::Popup { menu, position, _subscription: subscription })
        });
    }

    pub(crate) fn show_book(&mut self, book: BookCardRow, commands: BookCommands, window: &mut Window, cx: &mut Context<Self>) {
        self.open(window, cx, move |window, cx| {
            let view = cx.new(|cx| BookOverlay::new(book, commands, window, cx));
            let subscription = cx.observe(&view, |host, view, cx| {
                if matches!(&host.active, Some((_, ActiveMenu::Book { view: shown, .. })) if shown == &view) && !view.read(cx).is_open(cx) {
                    host.active = None;
                    cx.notify();
                }
            });
            Some(ActiveMenu::Book { view, _subscription: subscription })
        });
    }

    pub(crate) fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = self.close(cx);
        if closed {
            cx.notify();
        }
        closed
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
        self.generation = self.generation.wrapping_add(1);
        Some((window, move |window: &mut Window, cx: &mut App| match active {
            ActiveMenu::Pending => {}
            ActiveMenu::Popup { menu, .. } => menu.update(cx, |menu, cx| menu.cancel(window, cx)),
            ActiveMenu::Book { view, .. } => view.update(cx, |view, cx| view.dismiss(window, cx)),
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
            Some((_, ActiveMenu::Book { view, .. })) => view.clone().into_any_element(),
            _ => div().into_any_element(),
        }
    }
}
