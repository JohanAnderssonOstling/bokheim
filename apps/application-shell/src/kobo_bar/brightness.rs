//! Kobo frontlight and warmth controls owned by the device bar.

use ui_components::Button;
use ui_components::normal_button;
use ui_text::text;

use components::kobo::DevicePopover as Popover;
use gpui::prelude::*;
use gpui::{Anchor, App, Context, Entity, IntoElement, Render, Window, div, px, rems};
use gpui_component::{
    Disableable, IconName,
    slider::{SliderEvent, SliderState},
};
use ui_components as components;

#[derive(Clone, Copy)]
enum LightKind {
    Brightness,
    Natural,
}
impl LightKind {
    fn label(self) -> &'static str {
        match self {
            Self::Brightness => text!(common::brightness),
            Self::Natural => text!(reader::natural_light),
        }
    }
}

/// Reopening reads both drivers again, including after wake.
pub(super) struct BrightnessControls {
    brightness: Entity<LightControl>,
    natural: Entity<LightControl>,
}
impl BrightnessControls {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let brightness = cx.new(|cx| LightControl::new(LightKind::Brightness, window, cx));
        let natural = cx.new(|cx| LightControl::new(LightKind::Natural, window, cx));
        // Read after the entity has been installed in the window. Starting the
        // request inside another entity constructor can race the first Kobo
        // frame and leave the slider at its default value until the popover is
        // opened.
        cx.spawn_in(window, async move |panel, cx| {
            let _ = panel.update_in(cx, |panel, window, cx| panel.refresh(window, cx));
        })
        .detach();
        Self { brightness, natural }
    }
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !components::kobo::has_frontlight(cx) {
            return;
        }
        self.brightness.update(cx, |control, cx| control.request(None, window, cx));
        if !components::kobo::has_warmth(cx) {
            return;
        }
        self.natural.update(cx, |control, cx| control.request(None, window, cx));
    }
}
impl Render for BrightnessControls {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = components::kobo::panel(window, cx).child(components::kobo::panel_header(text!(settings::light)).child(components::kobo::panel_close())).child(self.brightness.clone());
        let show_warmth = components::kobo::has_warmth(cx);
        panel.when(show_warmth, |panel| panel.child(self.natural.clone()))
    }
}

struct LightControl {
    kind: LightKind,
    unsupported: bool,
    percent: Option<u8>,
    slider: Entity<SliderState>,
    busy: bool,
    pending: Option<u8>,
    error: Option<String>,
}

impl LightControl {
    fn new(kind: LightKind, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let slider = cx.new(|_| SliderState::new().min(0.0).max(100.0).step(if matches!(kind, LightKind::Natural) { 10.0 } else { 1.0 }));
        cx.subscribe_in(&slider, window, |panel, _, event, window, cx| match event {
            SliderEvent::Change(_) => cx.notify(),
            SliderEvent::Release(value) => {
                // Commit once per gesture so dragging does not queue driver writes.
                panel.request(Some(value.start().round().clamp(0.0, 100.0) as u8), window, cx);
            }
        })
        .detach();
        Self { kind, unsupported: false, percent: None, slider, busy: false, pending: None, error: None }
    }

    fn step_button(&self, increase: bool, disabled: bool, cx: &mut Context<Self>) -> components::Button {
        normal_button(if increase { "light-increase" } else { "light-decrease" }).label(if increase { "+" } else { "−" }).size(rems(2.0)).px_0().border_1().disabled(disabled).on_click(cx.listener(move |panel, _, window, cx| {
            let slider = panel.slider.read(cx);
            let delta = slider.step_value() * if increase { 1.0 } else { -1.0 };
            let value = (slider.value().start() + delta).clamp(0.0, 100.0);
            panel.slider.update(cx, |slider, cx| slider.set_value(value, window, cx));
            panel.request(Some(value as u8), window, cx);
            cx.notify();
        }))
    }

    fn request(&mut self, percent: Option<u8>, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            if percent.is_some() {
                self.pending = percent;
            }
            return;
        }
        let previous_error = self.error.take();
        self.busy = true;
        self.error = None;
        if previous_error.is_some() || self.percent.is_none() {
            cx.notify();
        }
        let kind = self.kind;
        cx.spawn_in(window, async move |panel, cx| {
            let result = match (kind, percent) {
                (LightKind::Brightness, Some(percent)) => kobo_device::control::set_brightness(percent).await.map(Some),
                (LightKind::Brightness, None) => kobo_device::control::brightness().await.map(Some),
                (LightKind::Natural, Some(percent)) => kobo_device::control::set_natural_light(percent).await.map(Some),
                (LightKind::Natural, None) => kobo_device::control::natural_light().await,
            };
            let _ = panel.update_in(cx, |panel, window, cx| {
                let previous = (panel.percent.is_some(), panel.unsupported, panel.error.clone(), panel.slider.read(cx).value());
                panel.busy = false;
                if let Some(pending) = panel.pending.take() {
                    if let Err(error) = result {
                        log::warn!("Device control failed: {error}");
                    }
                    panel.request(Some(pending), window, cx);
                    return;
                }
                match result {
                    Ok(Some(percent)) => {
                        panel.unsupported = false;
                        panel.percent = Some(percent);
                        if panel.slider.read(cx).value().start() != f32::from(percent) {
                            panel.slider.update(cx, |slider, cx| slider.set_value(f32::from(percent), window, cx));
                        }
                    }
                    Ok(None) => {
                        panel.percent = None;
                        panel.unsupported = true;
                    }
                    Err(error) => {
                        log::warn!("Device control failed: {error}");
                        if percent.is_some() {
                            if let Some(current) = panel.percent {
                                panel.slider.update(cx, |slider, cx| slider.set_value(f32::from(current), window, cx));
                            }
                            super::notify_action_error("kobo-light", text!(reader::couldn_t_adjust_the_light_retry_or_restart_the_app), window, cx);
                        } else {
                            panel.percent = None;
                            panel.error = Some(text!(reader::couldn_t_adjust_the_light_retry_or_restart_the_app).into());
                        }
                    }
                }
                if previous != (panel.percent.is_some(), panel.unsupported, panel.error.clone(), panel.slider.read(cx).value()) {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl Render for LightControl {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = components::browser_theme(cx);
        let disabled = self.percent.is_none();
        let label = if self.percent.is_some() {
            format!("{:.0}%", self.slider.read(cx).value().start())
        } else if self.busy && !self.unsupported && self.error.is_none() {
            text!(common::loading).to_owned()
        } else {
            text!(common::unavailable).to_owned()
        };
        let panel = div().flex().flex_col().gap(px(12.0)).py(px(12.0)).child(div().flex().justify_between().child(self.kind.label()).child(label.clone()));
        let mut panel = panel.child(
            div()
                .flex()
                .items_center()
                .gap(px(components::SPACE_MD))
                .child(self.step_button(false, disabled, cx))
                .child(div().flex_1().min_w_0().py(px(12.0)).child(components::kobo::ReleaseSlider::new(&self.slider, disabled)))
                .child(self.step_button(true, disabled, cx)),
        );
        if self.unsupported {
            panel = panel.child(div().text_color(theme.text_muted).child(text!(reader::not_supported_on_this_kobo)));
        } else if matches!(self.kind, LightKind::Natural) {
            panel = panel.child(div().flex().justify_between().text_color(theme.text_muted).child(text!(reader::cooler)).child(text!(reader::warmer)));
        }
        if let Some(error) = self.error.clone() {
            panel = panel
                .child(div().text_color(theme.text_muted).child(error))
                .child(components::action_button("brightness-retry", text!(common::retry)).icon(IconName::Redo2).disabled(self.busy).on_click(cx.listener(|panel, _, window, cx| panel.request(None, window, cx))));
        }
        panel
    }
}

pub(super) fn popover(panel: Entity<BrightnessControls>) -> Popover {
    let refresh = panel.clone();
    Popover::new("reader-brightness")
        .anchor(Anchor::TopRight)
        .p_0()
        .on_open_change(move |open, window, cx: &mut App| {
            if *open {
                refresh.update(cx, |panel, cx| panel.refresh(window, cx));
            }
        })
        .child(panel)
}
