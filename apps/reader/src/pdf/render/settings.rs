//! PDF appearance controls and their persisted settings.

use super::{ReaderView, ZOOM_STEP};
use crate::pdf::state::{store_zoom_mode, stored_zoom_mode};
use crate::settings::ReaderSettings;
use crate::shell::reading_ruler;
use crate::shell::sidebar::settings_controls;
use crate::shell::sidebar::settings_controls::SpacingSetting;
use app_preferences::{PDF_ZOOM_MAX, PDF_ZOOM_MIN, ReaderPreferencePatch};
use gpui::prelude::*;
use gpui::{Context, Window};
use pdf_view_gpui::{MAX_VISIBLE_PAGE_COUNT, MIN_VISIBLE_PAGE_COUNT, PdfZoomMode};
use ui_components as components;
use ui_components::{ReadingRulerState, SettingsControlWidth};
use ui_text::text;

impl ReaderView {
    /// Nudges the zoom, switching to the mode where zoom is held fixed.
    pub(crate) fn adjust_zoom(&self, delta: f32, cx: &mut Context<Self>) {
        let zoom = match stored_zoom_mode(ReaderSettings::preferences(cx)) {
            PdfZoomMode::FitHeight => return,
            PdfZoomMode::Fixed { zoom } => zoom,
            PdfZoomMode::FitWidth { .. } => self.document.pdf().read(cx).zoom(),
        };
        store_zoom_mode(PdfZoomMode::Fixed { zoom: (zoom + delta).clamp(PDF_ZOOM_MIN, PDF_ZOOM_MAX) }, cx);
    }

    /// Sets the page count, switching to the mode where it is held fixed.
    pub(crate) fn adjust_visible_page_count(&self, delta: isize, cx: &mut Context<Self>) {
        let current = usize::from(ReaderSettings::preferences(cx).synchronized.pdf_page_count());
        let next = current.saturating_add_signed(delta).clamp(MIN_VISIBLE_PAGE_COUNT, MAX_VISIBLE_PAGE_COUNT);
        if current != next {
            store_zoom_mode(PdfZoomMode::FitWidth { columns: next }, cx);
        }
    }

    pub(crate) fn render_settings(&self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = components::browser_theme(cx);
        let pdf = self.document.pdf().read(cx);
        let zoom = pdf.zoom();
        let zoom_mode = pdf.zoom_mode();
        let visible_page_count = pdf.visible_page_count();
        let trim_margins = ReaderSettings::preferences(cx).synchronized.pdf_trim_margins();
        let preferences = ReaderSettings::preferences(cx);
        let (ruler_style, ruler_lines) = (preferences.pdf_reading_ruler, preferences.pdf_reading_ruler_lines);
        let spacing = settings_controls::spacing_rows(
            [
                SpacingSetting { label: text!(reader::side_margins), ids: ["pdf-spacing-decrease-0", "pdf-spacing-increase-0"], read: |p| p.synchronized.pdf_horizontal_margin_px(), patch: ReaderPreferencePatch::PdfHorizontalMarginPx },
                SpacingSetting { label: text!(reader::vertical_margins), ids: ["pdf-spacing-decrease-1", "pdf-spacing-increase-1"], read: |p| p.synchronized.pdf_vertical_margin_px(), patch: ReaderPreferencePatch::PdfVerticalMarginPx },
                SpacingSetting { label: text!(reader::page_gap), ids: ["pdf-spacing-decrease-2", "pdf-spacing-increase-2"], read: |p| p.synchronized.pdf_page_gap_px(), patch: ReaderPreferencePatch::PdfPageGapPx },
            ],
            theme,
            cx,
        );
        settings_controls::body(window, theme, cx)
            .child(
                components::settings_section(theme)
                    .child(components::settings_columns([
                        components::settings_choice_field(
                            "pdf-fit",
                            text!(reader::fit),
                            [
                                (PdfZoomMode::FitWidth { columns: visible_page_count }, text!(reader::fit_width), Some("icons/reader-settings/pdf-fit-width.svg"), matches!(zoom_mode, PdfZoomMode::FitWidth { .. })),
                                (PdfZoomMode::FitHeight, text!(reader::fit_height), Some("icons/reader-settings/pdf-fit-height.svg"), zoom_mode == PdfZoomMode::FitHeight),
                                (PdfZoomMode::Fixed { zoom }, text!(reader::zoom), Some("icons/reader-settings/pdf-fit-zoom.svg"), matches!(zoom_mode, PdfZoomMode::Fixed { .. })),
                            ],
                            |mode, _, cx| store_zoom_mode(mode, cx),
                            theme,
                        ),
                        components::settings_choice_field(
                            "pdf-margins",
                            text!(reader::margins),
                            [(false, text!(reader::show_margins), Some("icons/reader-settings/pdf-margins-show.svg"), !trim_margins), (true, text!(reader::crop_margins), Some("icons/reader-settings/pdf-margins-crop.svg"), trim_margins)],
                            |trim, _, cx| ReaderSettings::apply(cx, ReaderPreferencePatch::PdfTrimMargins(trim)),
                            theme,
                        ),
                    ]))
                    .children(matches!(zoom_mode, PdfZoomMode::FitWidth { .. }).then(|| {
                        components::settings_field(text!(reader::pages), SettingsControlWidth::Full, theme).child(components::settings_stepper(
                            components::settings_stepper_button("pdf-pages-decrease", text!(reader::minus), visible_page_count <= MIN_VISIBLE_PAGE_COUNT).on_click(cx.listener(|this, _, _, cx| this.adjust_visible_page_count(-1, cx))),
                            visible_page_count.to_string(),
                            components::settings_stepper_button("pdf-pages-increase", "+", visible_page_count >= MAX_VISIBLE_PAGE_COUNT).on_click(cx.listener(|this, _, _, cx| this.adjust_visible_page_count(1, cx))),
                            theme,
                        ))
                    }))
                    .children(matches!(zoom_mode, PdfZoomMode::Fixed { .. }).then(|| {
                        components::settings_field(text!(reader::zoom), SettingsControlWidth::Full, theme).child(components::settings_stepper(
                            components::settings_stepper_button("pdf-zoom-out", text!(reader::minus), zoom <= PDF_ZOOM_MIN).tooltip(text!(reader::zoom_out)).on_click(cx.listener(|this, _, _, cx| this.adjust_zoom(-ZOOM_STEP, cx))),
                            format!("{:.0}%", zoom * 100.0),
                            components::settings_stepper_button("pdf-zoom-in", "+", zoom >= PDF_ZOOM_MAX).tooltip(text!(reader::zoom_in)).on_click(cx.listener(|this, _, _, cx| this.adjust_zoom(ZOOM_STEP, cx))),
                            theme,
                        ))
                    })),
            )
            .child(components::settings_section(theme).child(components::settings_columns(spacing)))
            .child(reading_ruler::render(
                ReadingRulerState { current: ruler_style, lines: ruler_lines },
                |preferences| (&mut preferences.pdf_reading_ruler, &mut preferences.pdf_reading_ruler_last_style, &mut preferences.pdf_reading_ruler_lines),
                theme,
            ))
            .children(crate::shell::sidebar::keyboard_settings::section(window, cx))
            .into_any_element()
    }
}
