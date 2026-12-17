//! Searchable choices with one lifecycle for desktop popovers and touch sheets.
//! Hosts provide labels, geometry, layering, and selection actions.
use std::rc::Rc;

use crate::{Button, browser_theme, touch_ui};
use book_model::normalize_search_text;
use gpui::prelude::*;
use gpui::{Anchor, App, Bounds, Context, Deferred, Entity, IntoElement, Pixels, Size, Task, Window, deferred, div, point, px};
use gpui_component::{
    ActiveTheme, Icon, IconName, IndexPath,
    list::{List, ListDelegate, ListEvent, ListItem, ListState},
    popover::{Popover, PopoverState},
};

/// Popup placement and fallback size belong to the surface opening the picker.
#[derive(Clone, Copy)]
pub struct PickerPopoverOptions {
    pub bounds: Option<Bounds<Pixels>>,
    pub fallback_size: Size<Pixels>,
    pub priority: usize,
}

pub struct SearchablePicker {
    labels: Vec<String>,
    filtered: Vec<usize>,
    current: Option<usize>,
    placeholder: &'static str,
    empty: Option<&'static str>,
}

impl SearchablePicker {
    pub fn new(labels: Vec<String>, placeholder: &'static str) -> Self {
        Self { filtered: (0..labels.len()).collect(), labels, current: None, placeholder, empty: None }
    }

    pub fn selected(mut self, index: usize) -> Self {
        self.current = Some(index);
        self
    }

    pub fn empty_message(mut self, message: &'static str) -> Self {
        self.empty = Some(message);
        self
    }

    /// Selection and cancellation return to the owner; list creation, keyboard
    /// focus, cache invalidation and dismissal are identical for every picker.
    pub fn popover<T: 'static>(
        self, id: &'static str, trigger: Button, options: PickerPopoverOptions, window: &mut Window, cx: &mut Context<T>, select: impl Fn(&mut T, Option<usize>, &mut Window, &mut Context<T>) + 'static,
        open_changed: impl Fn(&mut T, bool, &mut Context<T>) + 'static,
    ) -> Popover {
        let owner = cx.weak_entity();
        let menu_owner = owner.clone();
        let state = window.use_keyed_state((id, 0usize), cx, |_, _| None::<Entity<ListState<Self>>>);
        let closing = state.clone();
        let select = Rc::new(select);
        Popover::new(id)
            .anchor(Anchor::BottomLeft)
            .when(touch_ui(), |popover| popover.anchor(Anchor::TopLeft).position(point(px(0.0), px(0.0))).overlay_closable(false))
            .when_some(options.bounds.filter(|_| !touch_ui()), |popover, bounds| popover.anchor(Anchor::TopLeft).position(bounds.origin))
            .appearance(false)
            .trigger(trigger)
            .on_open_change(move |open, _, cx| {
                if !open {
                    closing.update(cx, |state, _| *state = None);
                }
                let _ = menu_owner.update(cx, |owner, cx| open_changed(owner, *open, cx));
            })
            .content(move |_, window, cx| {
                let cached = state
                    .read(cx)
                    .as_ref()
                    .filter(|list| {
                        let choices = list.read(cx).delegate();
                        choices.labels == self.labels && choices.current == self.current
                    })
                    .cloned();
                let list = cached.unwrap_or_else(|| {
                    let list = cx.new(|cx| {
                        let choices = Self { filtered: (0..self.labels.len()).collect(), labels: self.labels.clone(), ..self };
                        let mut list = ListState::new(choices, window, cx).searchable(true).keyboard_navigation(false);
                        list.set_selected_index(self.current.map(IndexPath::new), window, cx);
                        list
                    });
                    let popover = cx.entity();
                    let owner = owner.clone();
                    let select = select.clone();
                    window
                        .subscribe(&list, cx, move |list, event: &ListEvent, window, cx| {
                            let choice = match event {
                                ListEvent::Confirm(index) => {
                                    let Some(index) = list.read(cx).delegate().filtered.get(index.row).copied() else { return };
                                    Some(index)
                                }
                                ListEvent::Cancel => None,
                                _ => return,
                            };
                            let _ = owner.update(cx, |owner, cx| select(owner, choice, window, cx));
                            popover.update(cx, |popover, cx| popover.dismiss(window, cx));
                        })
                        .detach();
                    list.update(cx, |list, cx| list.focus(window, cx));
                    state.update(cx, |state, _| *state = Some(list.clone()));
                    list
                });
                picker_panel(&list, self.placeholder, options, window, cx)
            })
    }
}

impl ListDelegate for SearchablePicker {
    type Item = ListItem;

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.filtered.len()
    }
    fn perform_search(&mut self, query: &str, _: &mut Window, cx: &mut Context<ListState<Self>>) -> Task<()> {
        let query = normalize_search_text(query);
        self.filtered = self.labels.iter().enumerate().filter_map(|(index, label)| normalize_search_text(label).contains(&query).then_some(index)).collect();
        cx.notify();
        Task::ready(())
    }

    fn render_item(&mut self, index: IndexPath, _: &mut Window, cx: &mut Context<ListState<Self>>) -> Option<ListItem> {
        let choice = *self.filtered.get(index.row)?;
        let row = crate::choice_row_button(("picker-choice", choice), crate::single_line(self.labels[choice].clone()), self.current == Some(choice), browser_theme(cx)).tab_stop(false);
        Some(ListItem::new(choice).selection_highlight(false).p_0().child(row))
    }

    fn render_empty(&mut self, _: &mut Window, cx: &mut Context<ListState<Self>>) -> impl IntoElement {
        match self.empty {
            Some(message) => div().p(px(16.0)).child(message).into_any_element(),
            None => div().flex().items_center().size_full().justify_center().text_color(cx.theme().muted_foreground.opacity(0.6)).child(Icon::new(IconName::Inbox).size_12()).into_any_element(),
        }
    }
}

/// Shared searchable content stays untitled and unruled in both placements.
fn picker_panel<D: ListDelegate>(list: &Entity<ListState<D>>, placeholder: &'static str, options: PickerPopoverOptions, window: &Window, cx: &mut Context<PopoverState>) -> Deferred {
    let theme = browser_theme(cx);
    let target = cx.weak_entity();
    let content = List::new(list).search_placeholder(placeholder).search_prefix(move |_, _| {
        let target = target.clone();
        crate::back_button("picker-back")
            .on_click(move |_, window, cx| {
                let _ = target.update(cx, |popover, cx| popover.dismiss(window, cx));
            })
            .into_any_element()
    });
    let panel = crate::dialog_panel(None, content, None, window, theme).flex_1();
    let size = options.bounds.map_or(options.fallback_size, |bounds| bounds.size);
    let height = if touch_ui() {
        let rows = list.read(cx).delegate().items_count(0, cx).max(1);
        (crate::choice_row_height(window) * rows as f32 + window.rem_size() * crate::settings_control_size_rem()).min(window.safe_viewport_bounds().size.height * 0.8)
    } else {
        size.height
    };
    let surface = crate::popup_surface(size, Some(height), window, cx).p_0().gap_0().occlude().child(panel);
    let layer = if touch_ui() {
        let target = cx.entity();
        let scrim = crate::popup_scrim("searchable-picker-scrim", theme, move |window, cx| target.update(cx, |popover, cx| popover.dismiss(window, cx)));
        crate::popup_overlay(crate::PopupPlacement::Sheet, Some(scrim.into_any_element()), surface, window)
    } else {
        surface.into_any_element()
    };
    deferred(layer).with_priority(options.priority)
}
