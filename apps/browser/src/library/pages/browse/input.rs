//! The page owns focus and shortcut routing; each listing supplies its cursor
//! targets and the keys specific to its layout.

use gpui::{App, Context, Render, Window};

use super::events::BrowseEvent;
use super::listing::BrowseItem;
use crate::NavigationKey;

pub(super) trait BrowseInput: Render {
    fn cursor_item(&self, cx: &App) -> Option<BrowseItem>;

    fn cursor_menu(&self, window: &Window, cx: &App) -> Option<BrowseEvent> {
        self.cursor_item(cx).map(|item| BrowseEvent::ItemMenu(item, window.mouse_position()))
    }

    /// Returns whether the view used a navigation key that reached the listing.
    fn handle_key(&mut self, key: NavigationKey, window: &mut Window, cx: &mut Context<Self>) -> bool;
}
