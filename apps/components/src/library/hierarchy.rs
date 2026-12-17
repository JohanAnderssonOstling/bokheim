use super::browse::browse_chip;
use crate::{BrowserTheme, COMPACT_HIERARCHY_ITEM_CONTENT_GAP, COMPACT_HIERARCHY_ITEM_HORIZONTAL_PADDING, COMPACT_HIERARCHY_ITEM_TEXT_SIZE_REM, DOWNLOAD_ACTION_SIZE_REM, NavigationIcon, TEXT_XS, navigation_icon};
use gpui::prelude::*;
use gpui::{AnyElement, App, AvailableSpace, Div, Pixels, SharedString, Window, div, px, rems, size};

/// The content that determines a hierarchy item's natural width.
#[derive(Clone)]
pub struct HierarchyItemWidth {
    pub icon: NavigationIcon,
    pub label: SharedString,
    pub count: Option<usize>,
    pub show_download: bool,
}

impl HierarchyItemWidth {
    /// Uses the rendered chip's text and icon layout so font changes affect
    /// wrapping, including the action slot only when it is shown.
    pub fn measure(&self, window: &mut Window, cx: &mut App) -> Pixels {
        let theme = crate::browser_theme(cx);
        let download = self.show_download.then(|| div().into_any_element());
        let mut content = browse_chip("hierarchy-width", false, false, false, theme).w_auto().h_auto().child(hierarchy_item_content(self.icon, self.label.clone(), None, self.count, download, theme).w_auto()).into_any_element();
        content.layout_as_root(size(AvailableSpace::MaxContent, AvailableSpace::MaxContent), window, cx).width
    }
}

/// Icon and text layout for a hierarchy entry. The enclosing button owns
/// interaction; callers append counts and download controls as ordinary children.
pub fn hierarchy_item_content(icon: NavigationIcon, label: impl Into<SharedString>, path: Option<SharedString>, count: Option<usize>, download: Option<AnyElement>, theme: BrowserTheme) -> Div {
    div()
        .w_full()
        .min_w_0()
        .h_full()
        .flex()
        .items_center()
        .px(px(COMPACT_HIERARCHY_ITEM_HORIZONTAL_PADDING))
        .text_size(rems(COMPACT_HIERARCHY_ITEM_TEXT_SIZE_REM))
        .gap(px(COMPACT_HIERARCHY_ITEM_CONTENT_GAP))
        .border_1()
        .border_color(theme.rule)
        .child(navigation_icon(icon).text_color(theme.text_accent))
        .child(hierarchy_item_text(label.into(), path, theme))
        .children(count.map(|count| div().flex_none().text_color(theme.text_muted).child(count.to_string())))
        .children(download.map(|download| crate::centered().size(rems(DOWNLOAD_ACTION_SIZE_REM)).flex_none().child(download)))
}

fn hierarchy_item_text(label: SharedString, path: Option<SharedString>, theme: BrowserTheme) -> Div {
    // Stretch text across a column so it receives a definite truncation width;
    // a row can keep the text's intrinsic width even when its parent shrinks.
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .justify_center()
        .truncate()
        .line_height_auto()
        .children(path.map(|path| div().min_w_0().text_ellipsis_start().text_size(rems(TEXT_XS)).text_color(theme.text_muted).child(path)))
        .child(div().min_w_0().text_ellipsis().child(label))
}
