use ui_text::text;

use gpui::prelude::*;
use gpui::{Context, Entity, FocusHandle, IntoElement, Render, TextSystem, Window, div, px, rems};
use html_view_gpui::is_private_font_family;
use ui_components as components;

use crate::settings::{ReaderFontRole, ReaderSettings};

pub(crate) struct FontPicker {
    picker: Entity<components::FontPicker>,
    open: bool,
    active_role: Option<ReaderFontRole>,
    role_focus: [FocusHandle; 4],
}

fn book_font_filter(_: &TextSystem, family: &str) -> bool {
    !is_private_font_family(family) && family != components::CJK_FONT_FAMILY
}

fn font_supports_cjk(text_system: &TextSystem, family: &str) -> bool {
    if family.starts_with('.') || is_private_font_family(family) || family == components::CJK_FONT_FAMILY {
        return false;
    }
    text_system.font_supports_any_text(&gpui::font(family.to_owned()), &["漢字中文", "汉字中文", "あいうえ", "アイウエ", "한글한국"])
}

impl FontPicker {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let picker = cx.new(|cx| components::FontPicker::new(window, cx));
        cx.subscribe(&picker, |this, _, event, cx| match event {
            components::FontPickerEvent::Selected(family) => this.choose(family.clone(), cx),
            components::FontPickerEvent::Dismissed => {
                this.active_role = None;
                cx.notify();
            }
        })
        .detach();
        Self { picker, open: false, active_role: None, role_focus: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)) }
    }

    pub(super) fn cjk_focus(&self) -> &FocusHandle {
        &self.role_focus[ReaderFontRole::Cjk.index()]
    }

    pub(super) fn activate_cjk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(family) = ReaderSettings::preferences(cx).saved_cjk_font_family().map(str::to_owned) {
            self.hide(window, cx);
            ReaderSettings::update(cx, |preferences| preferences.set_custom_font_family(ReaderFontRole::Cjk, family));
        } else {
            self.show_cjk(window, cx);
        }
    }

    pub(super) fn show_cjk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        self.select_role(ReaderFontRole::Cjk, window, cx);
    }

    pub(super) fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        self.active_role = None;
        self.picker.update(cx, |picker, cx| picker.hide(window, cx));
        self.role_focus[0].focus(window, cx);
        cx.notify();
    }

    fn select_role(&mut self, role: ReaderFontRole, window: &mut Window, cx: &mut Context<Self>) {
        self.active_role = Some(role);
        let selected = ReaderSettings::preferences(cx).custom_font_family(role).map(str::to_owned);
        let filter = if role == ReaderFontRole::Cjk { font_supports_cjk } else { book_font_filter };
        self.picker.update(cx, |picker, cx| picker.show(selected, filter, window, cx));
        cx.notify();
    }

    fn choose(&mut self, family: String, cx: &mut Context<Self>) {
        let Some(role) = self.active_role else { return };
        ReaderSettings::update(cx, |preferences| preferences.set_custom_font_family(role, family));
        cx.notify();
    }
}

impl Render for FontPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = components::browser_theme(cx);
        let preferences = ReaderSettings::preferences(cx).clone();
        let choices = ReaderFontRole::ALL.into_iter().map(|role| {
            let family = preferences.custom_font_family(role).map(str::to_owned);
            let name = family.clone().unwrap_or_else(|| text!(reader::book).into());
            let active = self.active_role == Some(role);
            let label = div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(components::SPACE_XS))
                .text_size(rems(components::TEXT_XS))
                .child(role.label())
                .child(div().w_full().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_center().when_some(family, |label, family| label.font_family(family)).child(name));
            components::settings_choice_button_content(("custom-font-role", role.index()), label, active, theme)
                .aria_label(role.label())
                .debug_selector(move || format!("custom-font-role-{}", role.index()))
                .track_focus(&self.role_focus[role.index()])
                .on_click(cx.listener(move |this, _, window, cx| this.select_role(role, window, cx)))
        });
        // The Typeface container already supplies SPACE_XXS between its children.
        let rows = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(components::SPACE_SM))
            .when(self.open || preferences.custom_fonts_enabled, |rows| rows.mt(px(components::SPACE_SM - components::SPACE_XXS)).child(components::settings_choice_button_grid(ReaderFontRole::ALL.len() as u16, theme).id("reader-custom-font-roles").children(choices)));
        if let Some(role) = self.active_role {
            let selected = preferences.custom_font_family(role).map(str::to_owned);
            self.picker.update(cx, |picker, cx| picker.set_selected(selected, cx));
        }
        rows
    }
}

impl FontPicker {
    pub(super) fn hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        self.active_role = None;
        self.picker.update(cx, |picker, cx| picker.hide(window, cx));
        cx.notify();
    }
}
