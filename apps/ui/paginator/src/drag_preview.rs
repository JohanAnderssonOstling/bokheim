//! Drag appearances reuse the displayed children at their measured sizes.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Bounds, ElementId, Entity, IntoElement, Pixels, SharedString, Window, div, point};

use super::{Paginator, PaginatorElement, PaginatorPage, PaginatorState};

#[derive(Clone)]
pub struct PaginatorDragPreview {
    state: Rc<PaginatorState>,
    children: Vec<(usize, Bounds<Pixels>)>,
    bounds: Bounds<Pixels>,
}

impl PaginatorState {
    pub fn drag_preview(&self, id: &SharedString) -> Option<PaginatorDragPreview> {
        if self.preview {
            return None;
        }
        let children: Vec<_> = self
            .target_ids(id)
            .iter()
            .filter_map(|id| {
                let index = *self.data.indices.get(id)?;
                self.bounds.iter().find(|(child, _)| *child == index).copied()
            })
            .collect();
        let (_, first) = children.first()?;
        let mut bounds = *first;
        for (_, child) in &children {
            bounds = Bounds::from_corners(point(bounds.left().min(child.left()), bounds.top().min(child.top())), point(bounds.right().max(child.right()), bounds.bottom().max(child.bottom())));
        }
        let mut state = self.clone();
        state.preview = true;
        Some(PaginatorDragPreview { state: Rc::new(state), children, bounds })
    }
}

impl PaginatorDragPreview {
    pub fn render(&self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        div().relative().w(self.bounds.size.width).h(self.bounds.size.height).children(
            self.children
                .iter()
                .map(|(index, bounds)| {
                    let child = &self.state.data.children[*index];
                    let shadow = self.state.data.group_index_for_child(*index).is_some_and(|group| self.state.data.groups[group].policy.item_shadow);
                    let content = (self.state.data.content.render)(*index, &self.state, window, cx);
                    let content = if child.owns_cell { content } else { div().size_full().overflow_hidden().child(content).into_any_element() };
                    div().absolute().left(bounds.left() - self.bounds.left()).top(bounds.top() - self.bounds.top()).w(bounds.size.width).h(bounds.size.height).when(shadow, |cell| cell.shadow(self.state.style(cx).item_shadow)).child(content)
                })
                .collect::<Vec<_>>(),
        )
    }
}

impl Paginator {
    /// Render the current contents without paging, selecting, or reporting new
    /// hit bounds to the source paginator.
    pub fn preview(view: Entity<Self>, window: &Window, cx: &App) -> impl IntoElement {
        let paginator = view.read(cx);
        let state = Rc::new(PaginatorState { cursor: paginator.cursor, selection: paginator.selection.clone(), preview: true, data: paginator.data.clone(), style: paginator.style.clone(), ..Default::default() });
        let element = PaginatorElement::new(
            ElementId::from(format!("{}-drag-preview", paginator.id)),
            view.downgrade(),
            paginator,
            PaginatorPage { reported_visible_page: paginator.visible_page, child_offset: paginator.child_offset, direction: paginator.direction, prefetched: None, forced_page: paginator.visible_page },
            window.rem_size(),
            state,
        )
        .passive();
        div().size_full().min_w_0().min_h_0().child(element)
    }
}
