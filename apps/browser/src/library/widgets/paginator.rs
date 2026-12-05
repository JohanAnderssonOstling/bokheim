//! Browser presentation policies layered over the reusable paginator.

pub(crate) use ui_paginator::{CursorMove, Paginator, PaginatorAxis, PaginatorChild, PaginatorChildren, PaginatorContent, PaginatorDragPreview, PaginatorEvent, PaginatorGroup, PaginatorPosition, PaginatorState};

use gpui::{App, Entity, Window};
pub(crate) use ui_components::{book_card_policy, browse_author_card_policy, browse_container_card_sizing, browse_container_item_policy, browse_section_card_policy, browse_shelf_card_policy, new_paginator};

/// Resolve activation after the current page update has released its entities.
pub(crate) fn activate_paginator(paginator: &Entity<Paginator>, window: &mut Window, cx: &mut App) {
    let paginator = paginator.clone();
    window.defer(cx, move |window, cx| {
        if let Some(activate) = paginator.read(cx).cursor_activation() {
            activate(window, cx);
        }
    });
}
