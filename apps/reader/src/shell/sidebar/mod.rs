//! Reader sidebar panels, filters, settings, and list presentation.
//! Readers select the active body and supply navigation callbacks.

pub(crate) mod annotation_tree;
pub(crate) mod annotations;
pub(crate) mod chapter_groups;
pub(crate) mod contents;
pub(crate) mod keyboard_settings;
pub(crate) mod query;
pub(crate) mod search;
pub(crate) mod settings_controls;
pub(crate) mod sidebar_list;

use gpui::prelude::*;
use gpui::{AnyElement, Div, div};
use ui_components as components;

pub(crate) fn filtered_panel(filter: AnyElement, rows: AnyElement) -> Div {
    components::full_size_column().child(div().flex_none().child(filter)).child(rows)
}
