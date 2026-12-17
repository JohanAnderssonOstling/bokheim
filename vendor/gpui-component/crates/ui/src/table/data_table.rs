use crate::{
    ActiveTheme, Sizable, Size,
    actions::{SelectDown, SelectFirst, SelectLast, SelectPageDown, SelectPageUp, SelectUp},
    table::{TableDelegate, TableState},
};
use gpui::{App, Edges, Entity, Focusable, InteractiveElement, IntoElement, KeyBinding, ParentElement, Pixels, RenderOnce, Styled, Window, div, prelude::FluentBuilder};

const CONTEXT: &'static str = "DataTable";
pub(super) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectUp, Some(CONTEXT)),
        KeyBinding::new("down", SelectDown, Some(CONTEXT)),
        KeyBinding::new("home", SelectFirst, Some(CONTEXT)),
        KeyBinding::new("end", SelectLast, Some(CONTEXT)),
        KeyBinding::new("pageup", SelectPageUp, Some(CONTEXT)),
        KeyBinding::new("pagedown", SelectPageDown, Some(CONTEXT)),
    ]);
}

pub(super) struct TableOptions {
    pub(super) scrollbar_visible: Edges<bool>,
    /// Set stripe style of the table.
    pub(super) stripe: bool,
    /// Set to use border style of the table.
    pub(super) bordered: bool,
    /// The cell size of the table.
    pub(super) size: Size,
    pub(super) header_height: Option<Pixels>,
    pub(super) row_height: Option<Pixels>,
}

impl TableOptions {
    pub(super) fn row_height(&self) -> Pixels {
        self.row_height.unwrap_or_else(|| self.size.table_row_height())
    }
    pub(super) fn header_height(&self) -> Pixels {
        self.header_height.unwrap_or_else(|| self.size.table_row_height())
    }
}

impl Default for TableOptions {
    fn default() -> Self {
        Self { scrollbar_visible: Edges::all(true), stripe: false, bordered: true, size: Size::default(), header_height: None, row_height: None }
    }
}

/// A virtual table with row selection, keyboard navigation, sortable headers,
/// and optional resizing, reordering, and fixed columns.
#[derive(IntoElement)]
pub struct DataTable<D: TableDelegate> {
    state: Entity<TableState<D>>,
    options: TableOptions,
}

impl<D> DataTable<D>
where
    D: TableDelegate,
{
    /// Create a new DataTable element with the given [`TableState`].
    pub fn new(state: &Entity<TableState<D>>) -> Self {
        Self { state: state.clone(), options: TableOptions::default() }
    }

    /// Set to use stripe style of the table, default to false.
    pub fn stripe(mut self, stripe: bool) -> Self {
        self.options.stripe = stripe;
        self
    }

    /// Set to use border style of the table, default to true.
    pub fn bordered(mut self, bordered: bool) -> Self {
        self.options.bordered = bordered;
        self
    }

    /// Reserve a uniform body height independently of the cell typography.
    pub fn row_height(mut self, height: Pixels) -> Self {
        self.options.row_height = Some(height);
        self
    }

    /// Header rows can stay compact when body rows reserve several text lines.
    pub fn header_height(mut self, height: Pixels) -> Self {
        self.options.header_height = Some(height);
        self
    }

    /// Set scrollbar visibility.
    pub fn scrollbar_visible(mut self, vertical: bool, horizontal: bool) -> Self {
        self.options.scrollbar_visible = Edges { right: vertical, bottom: horizontal, ..Default::default() };
        self
    }
}

impl<D> Sizable for DataTable<D>
where
    D: TableDelegate,
{
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.options.size = size.into();
        self
    }
}

impl<D> RenderOnce for DataTable<D>
where
    D: TableDelegate,
{
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let bordered = self.options.bordered;
        let focus_handle = self.state.focus_handle(cx);
        self.state.update(cx, |state, _| {
            state.options = self.options;
        });

        div()
            .id("table")
            .size_full()
            .key_context(CONTEXT)
            .track_focus(&focus_handle)
            .on_action(window.listener_for(&self.state, TableState::action_select_next))
            .on_action(window.listener_for(&self.state, TableState::action_select_prev))
            .on_action(window.listener_for(&self.state, |state, _: &SelectFirst, _, cx| state.select_edge(false, cx)))
            .on_action(window.listener_for(&self.state, |state, _: &SelectLast, _, cx| state.select_edge(true, cx)))
            .on_action(window.listener_for(&self.state, TableState::action_select_page_up))
            .on_action(window.listener_for(&self.state, TableState::action_select_page_down))
            .bg(cx.theme().tokens.table)
            .when(bordered, |this| this.rounded(cx.theme().radius).border_1().border_color(cx.theme().border))
            .child(self.state)
    }
}
