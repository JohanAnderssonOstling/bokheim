//! HTML descriptions integrated with the application's generic controls.
use gpui::prelude::*;
use gpui::{App, Div, ElementId, SharedString, div, rgba};
use gpui_component::Theme;
use html_gpui::HtmlFragmentElement;
use html_parse::plain_text_from_fragment;
use ui_components::{BOOK_DETAIL_DESCRIPTION_LINE_HEIGHT_EM, BOOK_DETAIL_DESCRIPTION_SIZE, BrowserTheme, InteractionHighlights};

/// A description whose text presence is checked once when its source changes.
pub struct BookDescription(SharedString);

impl BookDescription {
    /// Markup carrying no words has no description section.
    pub fn new(source: String) -> Option<Self> {
        (!plain_text_from_fragment(&source).is_empty()).then(|| Self(source.into()))
    }

    /// The blurb as continuous HTML, sized to its enclosing scroll column.
    pub fn render(&self, theme: BrowserTheme, cx: &mut App) -> Div {
        let selection_color = rgba(u32::from_be_bytes(InteractionHighlights::from_theme(theme).selection)).into();
        div().w_full().min_w_0().flex_none().child(html_fragment("book-detail-description-html", self.0.clone(), theme, cx).justify().selectable(selection_color))
    }
}

/// Continuous HTML using the resolved interface font and theme.
pub fn html_fragment(id: impl Into<ElementId>, source: impl Into<SharedString>, theme: BrowserTheme, cx: &mut App) -> HtmlFragmentElement {
    crate::configure_fonts(cx);
    let stylesheet = description_stylesheet(Theme::global(cx).font_family.as_ref());
    HtmlFragmentElement::new(id, source).stylesheet(stylesheet).text_color(theme.text)
}

fn description_stylesheet(family: &str) -> String {
    let family = family.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\a ").replace('\r', "\\d ");
    // HTML fragments do not inherit GPUI text styles. Use the resolved
    // interface family throughout the description while retaining emphasis.
    format!(
        "html, body {{ margin: 0; padding: 0; }}
         :where(body) {{ font-family: \"{family}\"; font-size: {BOOK_DETAIL_DESCRIPTION_SIZE}rem; line-height: {BOOK_DETAIL_DESCRIPTION_LINE_HEIGHT_EM}; }}
         p:first-child {{ margin-top: 0; }}
         p:last-child {{ margin-bottom: 0; }}
         a:any-link {{ color: inherit !important; text-decoration: none !important; }}
         * {{ font-family: \"{family}\" !important; }}"
    )
}
