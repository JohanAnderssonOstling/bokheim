//! PDF reader construction and preferences.

use crate::settings::{PdfZoomModePreference, ReaderPreferences, ReaderSettings, library_interaction_style};
use app_preferences::ReaderPreferencePatch;
use gpui::{App, AppContext, Context, Entity, Window};
use pdf_view_gpui::{MAX_VISIBLE_PAGE_COUNT, MIN_VISIBLE_PAGE_COUNT, PdfPreparation, PdfView, PdfZoomMode};

pub(super) fn stored_zoom_mode(preferences: &ReaderPreferences) -> PdfZoomMode {
    match preferences.synchronized.pdf_zoom_mode() {
        PdfZoomModePreference::FitWidth => PdfZoomMode::FitWidth { columns: usize::from(preferences.synchronized.pdf_page_count()).clamp(MIN_VISIBLE_PAGE_COUNT, MAX_VISIBLE_PAGE_COUNT) },
        PdfZoomModePreference::Fixed => PdfZoomMode::Fixed { zoom: preferences.synchronized.pdf_zoom() },
        PdfZoomModePreference::FitHeight => PdfZoomMode::FitHeight,
    }
}

pub(crate) fn apply_preferences(pdf: &mut PdfView, cx: &mut Context<PdfView>) {
    let preferences = ReaderSettings::preferences(cx);
    let zoom_mode = stored_zoom_mode(preferences);
    let trim_margins = preferences.synchronized.pdf_trim_margins();
    pdf.set_zoom_mode(zoom_mode, cx);
    pdf.set_trim_margins(trim_margins, cx);
}

pub(crate) fn store_zoom_mode(zoom_mode: PdfZoomMode, cx: &mut App) {
    ReaderSettings::update(cx, |preferences| match zoom_mode {
        PdfZoomMode::FitWidth { columns } => {
            preferences.apply_preference(ReaderPreferencePatch::PdfZoomMode(PdfZoomModePreference::FitWidth));
            preferences.apply_preference(ReaderPreferencePatch::PdfPageCount(columns as u8));
        }
        PdfZoomMode::Fixed { zoom } => {
            preferences.apply_preference(ReaderPreferencePatch::PdfZoomMode(PdfZoomModePreference::Fixed));
            preferences.apply_preference(ReaderPreferencePatch::PdfZoom(zoom));
        }
        PdfZoomMode::FitHeight => preferences.apply_preference(ReaderPreferencePatch::PdfZoomMode(PdfZoomModePreference::FitHeight)),
    });
}

pub(crate) fn create_document(preparation: PdfPreparation, initial_page: usize, window: &mut Window, cx: &mut App) -> Entity<PdfView> {
    let interaction_style = library_interaction_style(cx);
    cx.new(|cx| {
        let mut pdf = PdfView::from_preparation(preparation, initial_page, window, cx);
        pdf.set_interaction_style(interaction_style, cx);
        apply_preferences(&mut pdf, cx);
        pdf
    })
}
