use ui_text::text;

use super::{ComicDocument, MAX_COLUMNS, Zoom};
use crate::shell::sidebar::settings_controls::{self, SpacingSetting};
use app_preferences::ReaderPreferencePatch;

use gpui::{AnyElement, Context, Window, prelude::*};
use ui_components as components;

impl ComicDocument {
    pub(super) fn spacing_settings() -> [SpacingSetting; 3] {
        [
            SpacingSetting { label: text!(reader::side_margins), ids: ["comic-spacing-decrease-0", "comic-spacing-increase-0"], read: |p| p.synchronized.comic_horizontal_margin_px(), patch: ReaderPreferencePatch::ComicHorizontalMarginPx },
            SpacingSetting { label: text!(reader::vertical_margins), ids: ["comic-spacing-decrease-1", "comic-spacing-increase-1"], read: |p| p.synchronized.comic_vertical_margin_px(), patch: ReaderPreferencePatch::ComicVerticalMarginPx },
            SpacingSetting { label: text!(reader::page_gap), ids: ["comic-spacing-decrease-2", "comic-spacing-increase-2"], read: |p| p.synchronized.comic_page_gap_px(), patch: ReaderPreferencePatch::ComicPageGapPx },
        ]
    }

    pub(crate) fn render_settings(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = components::browser_theme(cx);
        let target = cx.weak_entity();
        let fit = components::settings_choice_field(
            "comic-fit",
            text!(reader::page_display),
            [(Zoom::FitPage, text!(reader::whole_page), None, self.zoom == Zoom::FitPage), (Zoom::FitWidth, text!(reader::fit_width), None, self.zoom == Zoom::FitWidth)],
            move |zoom, _, cx| {
                let _ = target.update(cx, |view, cx| {
                    view.zoom = zoom;
                    if zoom == Zoom::FitPage {
                        view.scroll_y = 0.0;
                    }
                    view.viewport.pan_x = 0.0;
                    view.position_changed(cx);
                });
            },
            theme,
        );
        let columns = components::settings_field(text!(reader::pages), components::SettingsControlWidth::Full, theme).child(components::settings_stepper(
            components::settings_stepper_button("comic-pages-decrease", text!(reader::minus), self.columns == 1).debug_selector(|| "comic-pages-decrease".into()).on_click(cx.listener(|view, _, _, cx| view.adjust_columns(-1, cx))),
            self.columns.to_string(),
            components::settings_stepper_button("comic-pages-increase", "+", self.columns == MAX_COLUMNS).debug_selector(|| "comic-pages-increase".into()).on_click(cx.listener(|view, _, _, cx| view.adjust_columns(1, cx))),
            theme,
        ));
        let target = cx.weak_entity();
        let direction = components::settings_choice_field(
            "comic-direction",
            text!(reader::reading_direction),
            [(false, text!(reader::left_to_right), None, !self.right_to_left), (true, text!(reader::right_to_left), None, self.right_to_left)],
            move |right_to_left, _, cx| {
                let _ = target.update(cx, |view, cx| {
                    view.right_to_left = right_to_left;
                    cx.notify();
                });
            },
            theme,
        );
        let zoom = components::settings_choices(
            "comic-zoom",
            [
                components::settings_choice_button("comic-zoom-out", text!(reader::minus), None, false, theme).on_click(cx.listener(|view, _, _, cx| view.adjust_zoom(1.0 / 1.2, cx))),
                components::settings_choice_button("comic-zoom-in", "+", None, false, theme).on_click(cx.listener(|view, _, _, cx| view.adjust_zoom(1.2, cx))),
            ],
            theme,
        );
        let spacing = settings_controls::spacing_rows(Self::spacing_settings(), theme, cx);
        settings_controls::body(window, theme, cx)
            .child(components::settings_section(theme).child(components::settings_columns([
                fit,
                columns,
                direction,
                components::settings_field(text!(reader::zoom), components::SettingsControlWidth::Full, theme).child(zoom),
            ])))
            .child(components::settings_section(theme).child(components::settings_columns(spacing)))
            .children(crate::shell::sidebar::keyboard_settings::section(window, cx))
            .into_any_element()
    }
}
