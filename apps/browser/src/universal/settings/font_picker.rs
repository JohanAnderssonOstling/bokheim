//! Interface-font controls rendered directly from the shared preferences.
use super::SettingsPage;
use app_preferences::BrowsingPreferencePatch;
use gpui::prelude::*;
use gpui::{Context, Window};
use ui_components as components;
use ui_components::Button;
use ui_text::text;

impl SettingsPage {
    pub(super) fn custom_font_choice(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Button {
        let preferences = self.preferences.read(cx).browsing();
        let selected = preferences.custom_ui_font_family().map(str::to_owned);
        let picker = self.font_picker.get_or_insert_with(|| {
            let picker = cx.new(|cx| components::FontPicker::new(window, cx));
            cx.subscribe_in(&picker, window, |page, _, event, window, cx| match event {
                components::FontPickerEvent::Selected(family) => page.update_browsing(BrowsingPreferencePatch::CustomUiFontFamily(family.clone()), window, cx),
                components::FontPickerEvent::Dismissed => {
                    cx.notify();
                }
            })
            .detach();
            picker
        });
        picker.update(cx, |picker, cx| picker.set_selected(selected.clone(), cx));
        let theme = components::browser_theme(cx);
        let preview_family = selected.clone().filter(|family| !cfg!(target_os = "android") || cx.try_global::<components::SystemFontFamilies>().is_some_and(|fonts| fonts.0.contains(family)));
        let sample = components::reader_typeface_sample(preview_family.map(Into::into));
        let tooltip = selected.clone().unwrap_or_else(|| text!(settings::choose_an_installed_font).into());
        let label = selected.unwrap_or_else(|| text!(common::custom).into());
        components::settings_choice_button("ui-font-custom", label, Some(sample.into_any_element()), picker.read(cx).is_open() || preferences.custom_ui_font_active(), theme)
            .debug_selector(|| "ui-font-custom-trigger".into())
            .tooltip(tooltip)
            .on_click(cx.listener(|page, _, window, cx| {
                let preferences = page.preferences.read(cx).browsing();
                let selected = preferences.custom_ui_font_family().map(str::to_owned);
                if !preferences.custom_ui_font_active()
                    && let Some(family) = selected.clone()
                {
                    page.update_browsing(BrowsingPreferencePatch::CustomUiFontFamily(family), window, cx);
                }
                if let Some(picker) = &page.font_picker {
                    picker.update(cx, |picker, cx| picker.show(selected, |_, _| true, window, cx));
                }
                cx.notify();
            }))
    }
}
