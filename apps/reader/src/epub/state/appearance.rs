//! EPUB appearance preferences and matching renderer commands.

use crate::epub::EpubDocument;
use crate::epub::settings::set_line_width_range;
use crate::settings::{ReaderPreferences, ReaderSettings};
use crate::shell::chrome;
use crate::shell::reader::ReaderView;
use app_preferences::{ReaderFontFamily, ReaderPreferencePatch};
use gpui::{App, Context, Window};

/// Keeps glyph ink and logical-to-framebuffer rounding inside the Kobo panel.
/// Include this guard in both the column plan and the document's padding.
const KOBO_READER_EDGE_INSET: f32 = 2.0;

// Match the layout engine's fallback character advance while keeping the saved
// line-length range independent of the current font size and screen density.
const CH_ADVANCE_EM: f64 = 0.5;

fn line_width_range_px(preferences: &ReaderPreferences) -> (f64, f64) {
    let ch = f64::from(preferences.synchronized.font_size_px()) * CH_ADVANCE_EM;
    let minimum = (preferences.synchronized.min_line_width_ch() * ch).max(1.0);
    let maximum = (preferences.synchronized.max_line_width_ch() * ch).max(minimum);
    (minimum, maximum)
}

fn horizontal_insets(document_width: f32, requested_margin: f32, edge_inset: f32) -> (f32, f32) {
    let maximum_margin = ((document_width - 100.0) / 2.0 - edge_inset).max(0.0);
    let inset = requested_margin.min(maximum_margin) + edge_inset;
    (inset, (document_width - inset * 2.0).max(1.0))
}

/// The renderer shares extra width between columns and both outer edges after
/// applying the explicit margins and minimum gaps. A single column has no gap to constrain.
fn column_count_for_gap(viewport_width: f64, column_width: f64, minimum_gap: f64, desired: u8) -> u8 {
    let count = ((viewport_width + minimum_gap) / (column_width + minimum_gap)).floor();
    (count.max(1.0) as u8).min(desired.max(1))
}

/// Keep the requested width as columns are added or removed. Reserve one
/// layout pixel for split and framebuffer rounding, shrinking only when the
/// viewport cannot hold a single column at the requested width.
fn fitted_columns_and_width(viewport_width: f64, minimum_gap: f64, desired: u8, column_width: f64) -> (u8, f64) {
    let viewport_width = (viewport_width - 1.0).floor().max(1.0);
    let width = column_width.min(viewport_width);
    let count = column_count_for_gap(viewport_width, width, minimum_gap, desired);
    (count, width)
}

/// Choose the column count closest to the preferred line length, then share
/// the full width between those columns and the requested gaps. The preferred
/// range guides the count without leaving unused space beyond a width cap.
fn fitted_line_width_range(viewport_width: f64, minimum_gap: f64, desired: u8, minimum_width: f64, maximum_width: f64) -> (u8, f64) {
    let preferred_width = (minimum_width + maximum_width) / 2.0;
    let (count, _) = fitted_columns_and_width(viewport_width, minimum_gap, desired, preferred_width);
    // Keep the existing one-pixel allowance for layout/framebuffer rounding.
    let available_width = (viewport_width - 1.0).floor().max(1.0);
    let width_for = |count: u8| (available_width - f64::from(count.saturating_sub(1)) * minimum_gap) / f64::from(count);
    let width = width_for(count);
    let next_count = count.saturating_add(1).min(desired.max(1));
    let next_width = width_for(next_count);
    if next_width >= 1.0 && (next_width - preferred_width).abs() < (width - preferred_width).abs() { (next_count, next_width) } else { (count, width) }
}

impl EpubDocument {
    /// The same horizontal geometry is used when painting and when the user
    /// asks to fit columns, including the sidebar's actual clamped width.
    pub(crate) fn horizontal_layout(window: &Window, cx: &App, sidebar_visible: bool) -> (f32, f32, f32) {
        let sidebar_width = chrome::sidebar_width(sidebar_visible, window, cx);
        // GPUI's client-side window frame reserves space on both sides of the
        // window before laying out the reader. viewport_size includes that
        // space, while the HTML view's final bounds do not.
        let frame = gpui_component::window_paddings(window);
        let document_width = (f32::from(window.viewport_size().width - frame.left - frame.right) - sidebar_width).max(1.0);
        let edge_inset = if cfg!(feature = "kobo") { KOBO_READER_EDGE_INSET } else { 0.0 };
        let (inset, available_width) = horizontal_insets(document_width, ReaderSettings::preferences(cx).synchronized.horizontal_margin_px(), edge_inset);
        (sidebar_width, inset, available_width)
    }

    pub(crate) fn column_layout(available_width: f64, cx: &App) -> (u8, f64) {
        let preferences = ReaderSettings::preferences(cx);
        let scale = preferences.synchronized.zoom().max(0.1);
        let viewport_width = available_width.max(1.0) / scale;
        let gap = f64::from(preferences.synchronized.min_column_gap_px()) / scale;
        let (minimum, maximum) = line_width_range_px(preferences);
        fitted_line_width_range(viewport_width, gap, u8::MAX, minimum, maximum)
    }
}

impl ReaderView {
    pub(crate) fn set_reader_font_family(&self, font_family: ReaderFontFamily, window: &mut Window, cx: &mut Context<Self>) {
        ReaderSettings::update(cx, |preferences| {
            preferences.apply_preference(ReaderPreferencePatch::FontFamily(font_family));
            preferences.custom_fonts_enabled = false;
        });
        self.document.epub().font_picker.update(cx, |picker, cx| picker.hide(window, cx));
    }

    pub(crate) fn adjust_column_width(&self, delta: f64, cx: &mut Context<Self>) {
        let current = ReaderSettings::preferences(cx);
        let shift = delta.signum() * 5.0;
        set_line_width_range((current.synchronized.min_line_width_ch() + shift, current.synchronized.max_line_width_ch() + shift), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Entity, IntoElement, Render, TestAppContext, prelude::*, px, size};
    use html_view_gpui::HtmlView;
    use skrift_column_paginator::{RendererCommand, RendererInitialConfig, ResourceProvider};
    use std::{io, sync::Arc};
    use ui_components as components;

    struct TextBook;

    impl ResourceProvider for TextBook {
        fn read_bytes(&self, _: &str) -> io::Result<Vec<u8>> {
            Ok(format!("<html><body style='margin:0'><p style='margin:0;text-align:justify'>{}</p></body></html>", "A line of text should fit completely inside the visible reading area. ".repeat(100)).into_bytes())
        }
        fn exists(&self, _: &str) -> bool {
            true
        }
        fn resolve(&self, _: &str, href: &str) -> String {
            href.to_owned()
        }
        fn list_html_candidates(&self, _: &str) -> io::Result<Vec<String>> {
            Ok(vec!["chapter.html".into()])
        }
    }

    struct ReadingPage {
        document: Entity<HtmlView>,
        inset: f32,
    }

    #[test]
    fn line_length_and_gap_choose_columns_that_fit_kobo_orientations() {
        let width = 400.0;
        let portrait = fitted_columns_and_width(628.0, 32.0, u8::MAX, width);
        let landscape = fitted_columns_and_width(836.0, 32.0, u8::MAX, width);
        let wider_gap = fitted_columns_and_width(836.0, 64.0, u8::MAX, width);
        assert_eq!(portrait, (1, 400.0));
        assert_eq!(landscape, (2, 400.0));
        assert_eq!(wider_gap, (1, 400.0));
        assert_eq!(fitted_columns_and_width(836.0, 160.0, u8::MAX, width), (1, 400.0));
    }

    impl Render for ReadingPage {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            components::reader_document_body().child(components::reader_content().px(px(self.inset)).child(self.document.epub().clone()))
        }
    }

    #[gpui::test]
    fn kobo_column_plan_fits_the_actual_padded_document(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        // Libra 2: 1264 physical pixels at scale 2, with a 24px saved margin.
        // Previously the plan used 584px while the guarded view was only 580px.
        for (margin, edge, expected_width) in [(24.0, KOBO_READER_EDGE_INSET, 580.0), (0.0, KOBO_READER_EDGE_INSET, 628.0), (24.0, 0.0, 584.0)] {
            let (inset, available_width) = horizontal_insets(632.0, margin, edge);
            let (columns, column_width) = fitted_columns_and_width(f64::from(available_width), 32.0, 1, 600.0);
            let (page, visual) = cx.add_window_view(|window, cx| {
                let config = RendererInitialConfig { column_width, max_column_count: Some(columns), ..Default::default() };
                let document = cx.new(|cx| HtmlView::from_provider(Arc::new(TextBook), vec!["chapter.html".into()], 0, None, config, window, cx).expect("fixture document must load"));
                document.update(cx, |view, cx| view.apply(RendererCommand::SetColumnViewportPlan { available_width: f64::from(available_width), column_width, column_count: columns, column_gap: 32.0 }, cx));
                ReadingPage { document, inset }
            });
            visual.simulate_resize(size(px(632.0), px(840.0)));
            visual.run_until_parked();
            let document = page.read_with(visual, |page, _| page.document.clone());
            document.read_with(visual, |document, _| {
                let geometry = document.layout_geometry().expect("HTML viewport was prepared");
                assert_eq!(geometry.viewport_width, expected_width);
                assert_eq!(geometry.column_count, 1);
                assert!(geometry.column_width <= geometry.viewport_width, "text columns must fit the actual painted viewport: {geometry:?}");
            });
        }
    }
}
