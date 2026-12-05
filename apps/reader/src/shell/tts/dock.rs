//! Responsive read-aloud dock and its playback options.

use crate::shell::reader::ReaderView;

use app_preferences::ReaderPreferencePatch;
use audiobook_player::{Playback, PlaybackMenu, PlaybackStatus, sleep_button, sleep_menu, speed_button, speed_menu};
use gpui::prelude::*;
use gpui::{Anchor, AnyElement, App, Context, rems};
use gpui_component::{Disableable, Icon, IconName};
use ui_components::{self as components, PlaybackTransportAction, playback_secondary_button};
use ui_text::text;

use super::{Narration, NarrationVoice, PAUSE_CHOICES, voice_picker};
use crate::settings::ReaderSettings;

/// Narration supplies its actions to the shared responsive playback dock.
/// Compact options open window-owned sheets; desktop options use popups.
pub(crate) fn render(state: &Playback<Narration>, compact: bool, theme: components::BrowserTheme, cx: &mut Context<ReaderView>) -> AnyElement {
    let playing = state.is_running();
    let choice = state.choice(cx);
    let unavailable = state.resolved_voice(choice.clone(), cx).err();
    let eligible = unavailable.is_none();
    let status = unavailable.unwrap_or_else(|| status(state)).to_owned();
    let skippable = state.is_active() && state.can_skip();
    let transport = components::playback_transport_buttons("tts", playing, components::TransportLayout::Dock, None, components::PlaybackSkipKind::Elements, theme)
        .into_iter()
        .map(|(action, button)| {
            let button = button.when(compact, |button| button.size(rems(if action == PlaybackTransportAction::PlayPause { 4.0 } else { 2.0 }))).debug_selector(move || {
                match action {
                    PlaybackTransportAction::PlayPause => "tts-play",
                    PlaybackTransportAction::Back | PlaybackTransportAction::Previous => "tts-back",
                    PlaybackTransportAction::Forward | PlaybackTransportAction::Next => "tts-next",
                }
                .into()
            });
            match action {
                PlaybackTransportAction::PlayPause => button.disabled(!eligible).tooltip(status.clone()).on_click(cx.listener(|reader, _, _, cx| reader.play_pause_tts(cx))),
                PlaybackTransportAction::Back | PlaybackTransportAction::Previous => button.disabled(!skippable).on_click(cx.listener(|reader, _, _, cx| reader.skip_tts_element(false, cx))),
                PlaybackTransportAction::Forward | PlaybackTransportAction::Next => button.disabled(!skippable).on_click(cx.listener(|reader, _, _, cx| reader.skip_tts_element(true, cx))),
            }
        })
        .collect::<Vec<_>>();

    let rate = ReaderSettings::preferences(cx).synchronized.audiobook_speed();
    let set_rate = move |rate, cx: &mut App| {
        ReaderSettings::apply(cx, ReaderPreferencePatch::AudiobookSpeed(rate));
    };
    let speed = speed_button("tts-speed", rate, theme).when(compact, |button| button.size(rems(2.0)).min_w_0().p_0().text_size(rems(0.75))).debug_selector(|| "tts-speed".into()).tooltip(text!(reader::reading_speed));
    let speed = speed_menu(rate).title(text!(reader::reading_speed)).button(speed, compact, Anchor::BottomRight, set_rate);

    let voice = voice_picker::button(choice.as_ref(), compact, cx);

    let current_pauses = ReaderSettings::preferences(cx).narration.pauses;
    let device_voice = matches!(choice, Some(NarrationVoice::Device(_)));
    let set_pauses = move |choice, cx: &mut App| {
        ReaderSettings::update(cx, |preferences| preferences.narration.pauses = choice);
    };
    let pauses = playback_secondary_button(components::icon_button("tts-pauses", text!(reader::pauses_between_sentences_and_paragraphs), Icon::empty().path("icons/hourglass.svg")))
        .when(compact, |button| button.size(rems(2.0)))
        .disabled(device_voice)
        .when(device_voice, |button| button.tooltip(text!(reader::custom_pauses_are_unavailable_for_device_voices)))
        .debug_selector(|| "tts-pauses".into());
    let pause_menu = {
        let choices = PAUSE_CHOICES.into_iter().map(|(choice, label, _)| (choice, label.into(), choice == current_pauses));
        PlaybackMenu::new("tts-pauses", text!(reader::pauses), choices)
    };
    let pauses = pause_menu.button(pauses, compact, Anchor::BottomRight, set_pauses);

    let sleep_plan = state.sleep_plan();
    let sleep = sleep_button("tts-sleep", sleep_plan, compact, theme).when(compact, |button| button.size(rems(2.0)).min_w_0().p_0().text_size(rems(0.75))).debug_selector(|| "tts-sleep".into());
    let entity = cx.entity().downgrade();
    let set_sleep = move |choice, cx: &mut App| {
        let _ = entity.update(cx, |reader, cx| {
            if let Err(error) = reader.tts.choose_sleep(choice, Some(reader.chapter_key(cx)), cx) {
                reader.tts.error = Some(components::user_facing_error(&error, text!(audiobook::playback_failed)).to_owned());
            }
            cx.notify();
        });
    };
    let sleep = sleep_menu(sleep_plan.is_some()).button(sleep, compact, Anchor::BottomLeft, set_sleep);
    let close = playback_secondary_button(components::icon_button("tts-close", text!(common::close_player), IconName::Close))
        .when(compact, |button| button.size(rems(2.0)))
        .debug_selector(|| "tts-close".into())
        .on_click(cx.listener(|reader, _, _, cx| reader.close_tts_dock(cx)));
    let dock = if compact {
        let controls = [voice, speed, pauses].into_iter().chain(transport.into_iter().map(IntoElement::into_any_element)).chain([sleep, close.into_any_element()]);
        components::player_dock_evenly(controls, theme)
    } else {
        let transport = components::player_dock_transport(None, transport, theme);
        let tools = components::player_dock_tools().child(sleep).child(speed).child(pauses).child(close);
        components::player_dock(voice, transport, tools, false, theme)
    };
    dock.id("tts-dock").on_scroll_wheel(|_, _, cx| cx.stop_propagation()).into_any_element()
}

fn status(state: &Playback<Narration>) -> &str {
    state.error.as_deref().unwrap_or_else(|| match state.state() {
        PlaybackStatus::Stopped => text!(reader::stopped),
        PlaybackStatus::Paused => text!(reader::paused),
        _ if state.text.as_ref().is_none_or(|source| !source.finished && !source.last_started.is_some_and(|(generation, _, _)| state.backend.as_ref().is_some_and(|speech| generation == speech.generation()))) => {
            text!(reader::preparing_text_to_speech)
        }
        _ => text!(reader::reading),
    })
}
