use gpui::SharedString;

#[derive(Clone)]
pub(super) struct ItemPosition {
    pub(super) id: Option<SharedString>,
    pub(super) index: usize,
}

#[derive(Clone)]
pub struct PaginatorPosition {
    pub(super) cursor: Option<ItemPosition>,
    pub(super) anchor: Option<ItemPosition>,
    pub(super) selection: Vec<SharedString>,
}

impl PaginatorPosition {
    pub fn without_selection(mut self) -> Self {
        self.selection.clear();
        self
    }
}
