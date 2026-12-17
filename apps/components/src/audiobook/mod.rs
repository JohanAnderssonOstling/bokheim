//! The full-screen audiobook player on phones. Play is the one dominant
//! control; secondary controls share one square size, and speed, sleep and
//! chapters sit on a quiet tier below.
use crate::toolbar_button;
pub mod player_dock;

use gpui_component::Selectable;
use ui_text::text;

use crate::Button;
use gpui::prelude::*;
use gpui::{Div, ElementId, SharedString, div, px, rems};
use gpui_component::{Icon, IconName};

use crate::{BrowserTheme, COMPACT_ICON_SIZE_REM, SPACE_SM, SPACE_XXS, TEXT_XS, settings_control_size_rem, touch_ui};

/// The scrub line is drawn a little heavier than the dock's, with a round
/// thumb — like play, the player's one other circle — inside a hit area a
/// thumb can find.
const SCRUB_HIT_HEIGHT: f32 = 24.0;
const SCRUB_LINE_HEIGHT: f32 = 4.0;
const SCRUB_THUMB_SIZE: f32 = 14.0;

const INLINE_GLYPH_REM: f32 = 1.625;
/// Preferred play/pause circle size across desktop audiobook and narration layouts.
const DESKTOP_PLAY_SIZE_REM: f32 = 4.0;
/// The dock's play circle, on desktop and touch alike.
const DOCK_PLAY_SIZE_REM: f32 = 3.0;
const DOCK_PLAY_ICON_SIZE_REM: f32 = 1.5;
const DESKTOP_PLAY_MIN_SIZE_PX: f32 = 48.0;
const DESKTOP_PLAY_MAX_SIZE_PX: f32 = 80.0;
/// The three transport control roles.
#[derive(Clone, Copy)]
pub enum TransportControl {
    Chapter,
    Skip,
    Play,
}

/// Transport actions shared by audiobook playback and reader narration.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlaybackTransportAction {
    Previous,
    Back,
    PlayPause,
    Forward,
    Next,
}

#[derive(Clone, Copy)]
pub enum PlaybackSkipKind {
    Seconds,
    Elements,
}

/// Where a set of transport controls sits, which sets their sizes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TransportLayout {
    /// The phone's full-screen player.
    Player,
    /// Expanded audiobook player controls.
    Inline,
    /// The compact audiobook bar on phones.
    MiniPlayer,
    /// The dock along the bottom of a window: audiobooks and narration.
    Dock,
}

/// The transport: chapter skips (when `navigation_labels` names them), the
/// back and forward skips, and play.
pub fn playback_transport_buttons(id: &str, playing: bool, layout: TransportLayout, navigation_labels: Option<[&str; 2]>, skips: PlaybackSkipKind, theme: BrowserTheme) -> Vec<(PlaybackTransportAction, Button)> {
    use PlaybackTransportAction::*;
    let button = |suffix: &str, label: &str, icon: Icon, control| transport_button(SharedString::from(format!("{id}-{suffix}")), SharedString::from(label.to_owned()), icon, control, layout, theme);
    let (back_label, forward_label, back_icon, forward_icon) = match skips {
        PlaybackSkipKind::Seconds => (text!(common::back_15_seconds), text!(common::forward_30_seconds), skip_back_icon(), skip_forward_icon()),
        PlaybackSkipKind::Elements => (text!(common::previous_passage), text!(common::next_passage), Icon::empty().path("icons/undo-2.svg"), Icon::empty().path("icons/redo-2.svg")),
    };
    let mut buttons = Vec::with_capacity(5);
    if let Some([previous, _]) = navigation_labels {
        buttons.push((Previous, button("previous-chapter", previous, IconName::ChevronLeft.into(), TransportControl::Chapter)));
    }
    buttons.push((Back, button("seek-back", back_label, back_icon, TransportControl::Skip)));
    buttons.push((PlayPause, playback_play_button(SharedString::from(format!("{id}-play")), playing, layout, theme)));
    buttons.push((Forward, button("seek-forward", forward_label, forward_icon, TransportControl::Skip)));
    if let Some([_, next]) = navigation_labels {
        buttons.push((Next, button("next-chapter", next, IconName::ChevronRight.into(), TransportControl::Chapter)));
    }
    buttons
}

/// Play or pause is a plain icon in the mini-player and filled elsewhere.
pub fn playback_play_button(id: impl Into<ElementId>, playing: bool, layout: TransportLayout, theme: BrowserTheme) -> Button {
    let button = transport_button(id, if playing { text!(common::pause) } else { text!(common::play) }, play_pause_icon(playing), TransportControl::Play, layout, theme);
    if layout == TransportLayout::MiniPlayer { button.text_color(theme.accent) } else { button.selected(true) }
}

impl TransportControl {
    /// Button and icon size, in rem.
    fn size(self, layout: TransportLayout) -> (f32, f32) {
        let (size, icon_size) = match (self, layout, touch_ui()) {
            (Self::Chapter, TransportLayout::Player, _) => (COMPACT_ICON_SIZE_REM, 1.375),
            (Self::Skip, TransportLayout::Player, _) => (COMPACT_ICON_SIZE_REM, 2.0),
            (Self::Chapter | Self::Skip, TransportLayout::Inline | TransportLayout::MiniPlayer, _) => (COMPACT_ICON_SIZE_REM, INLINE_GLYPH_REM),
            (Self::Chapter | Self::Skip, TransportLayout::Dock, _) => (COMPACT_ICON_SIZE_REM, 1.25),
            (Self::Play, TransportLayout::MiniPlayer, _) => (3.0, 1.5),
            (Self::Play, TransportLayout::Dock, _) => (DOCK_PLAY_SIZE_REM, DOCK_PLAY_ICON_SIZE_REM),
            (Self::Play, TransportLayout::Player | TransportLayout::Inline, false) => (DESKTOP_PLAY_SIZE_REM, 1.875),
            (Self::Play, TransportLayout::Player | TransportLayout::Inline, true) => (4.5, 1.875),
        };
        (if touch_ui() { size.max(crate::TOUCH_TARGET_REM) } else { size }, icon_size)
    }
}

/// How far inside its button the outermost control's glyph starts, so the
/// scrubber and cover line up with what is drawn rather than the hit target.
/// The phone's outer controls are chapter skips; the desktop's are tool buttons
/// with a 1rem glyph.
pub fn now_playing_edge_inset_rem(layout: TransportLayout) -> f32 {
    let (size, glyph) = match layout {
        TransportLayout::Player => TransportControl::Chapter.size(layout),
        _ => (settings_control_size_rem(), 1.0),
    };
    (size - glyph) / 2.0
}

/// The player controls inside the expanded sheet:
/// the times and chapter over the scrubber, then one row of controls.
pub fn now_playing_inline() -> Div {
    div().w_full().min_w_0().flex().flex_col().mt(px(SPACE_SM))
}

/// The skip icons, with their seconds written inside the arrow.
pub fn skip_back_icon() -> Icon {
    Icon::empty().path("icons/skip-back-15.svg")
}

pub fn skip_forward_icon() -> Icon {
    Icon::empty().path("icons/skip-forward-30.svg")
}

/// Play, or pause while playing, as a solid glyph for the filled play button.
pub fn play_pause_icon(playing: bool) -> Icon {
    Icon::empty().path(if playing { "icons/pause-fill.svg" } else { "icons/play-fill.svg" })
}

/// Over the player's scrubber: elapsed at the start, the chapter in the
/// middle, the chapter's remaining time at the end.
pub fn now_playing_inline_times(elapsed: impl Into<SharedString>, chapter: impl Into<SharedString>, remaining: impl Into<SharedString>, theme: BrowserTheme) -> Div {
    crate::row(SPACE_SM)
        .items_baseline()
        .flex_none()
        .child(crate::caption_line(elapsed, theme).flex_none())
        .child(crate::single_line(chapter).flex_1().text_center().text_size(rems(TEXT_XS)))
        .child(crate::caption_line(remaining, theme).flex_none())
}

/// A single player control row with space between its controls.
pub fn now_playing_inline_controls() -> Div {
    div().w_full().min_w_0().flex().items_center().justify_between().mt(rems(SPACE_XXS / 16.0))
}

/// Give icon controls the same fixed square, without extra padding.
pub fn playback_secondary_button(button: Button) -> Button {
    button.p_0().size(rems(settings_control_size_rem()))
}

/// The chapter's progress, with the entire round thumb inside the track bounds.
pub fn now_playing_scrub_track(fraction: f32, theme: BrowserTheme) -> Div {
    let fraction = fraction.clamp(0.0, 1.0);
    div()
        .relative()
        .flex_none()
        .w_full()
        .h(px(SCRUB_HIT_HEIGHT))
        .flex()
        .items_center()
        .cursor_pointer()
        .debug_selector(|| "audiobook-scrub-track".into())
        .child(crate::progress_track(theme).h(px(SCRUB_LINE_HEIGHT)).child(crate::progress_fill(fraction, theme)))
        .child(
            div()
                .debug_selector(|| "audiobook-scrub-thumb".into())
                .absolute()
                .top(px((SCRUB_HIT_HEIGHT - SCRUB_THUMB_SIZE) / 2.0))
                .left(gpui::relative(fraction))
                .ml(px(-SCRUB_THUMB_SIZE * fraction))
                .size(px(SCRUB_THUMB_SIZE))
                .rounded_full()
                .bg(theme.accent),
        )
}

/// The phone's main controls, close beneath the progress bar.
pub fn now_playing_transport() -> Div {
    crate::row(0.0).w_full().flex_none().justify_between().mt(px(SPACE_XXS))
}

/// One transport control; `playback_play_button` supplies play's accent.
/// In the phone player chapter skip is muted. Secondary targets share a size.
fn transport_button(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: impl Into<Icon>, control: TransportControl, layout: TransportLayout, theme: BrowserTheme) -> Button {
    let (size, icon_size) = control.size(layout);
    let color = match (control, layout) {
        (TransportControl::Chapter, TransportLayout::Player) => Some(theme.text_muted),
        _ => None,
    };
    // Set both dimensions and prevent flex shrinking to preserve a square icon.
    let icon = icon.into().size(rems(icon_size)).flex_none();
    let button = toolbar_button(id).when_some(color, |button, color| button.text_color(color)).p_0().size(rems(size)).tooltip(label).child(icon);
    match control {
        TransportControl::Play if layout != TransportLayout::MiniPlayer => {
            button.rounded_full().when(!touch_ui(), |button| button.min_w(px(DESKTOP_PLAY_MIN_SIZE_PX)).min_h(px(DESKTOP_PLAY_MIN_SIZE_PX)).max_w(px(DESKTOP_PLAY_MAX_SIZE_PX)).max_h(px(DESKTOP_PLAY_MAX_SIZE_PX)))
        }
        _ => button,
    }
}

/// Spread across the bottom of the phone's player, directly under the transport.
pub fn now_playing_tools() -> Div {
    crate::row(0.0).w_full().flex_none().justify_between()
}

/// Shared playback tool: normal text by default, accent for a changed speed
/// or running timer. Labels can grow beyond the square icon target.
pub fn playback_tool_button(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: Option<Icon>, set: bool, theme: BrowserTheme) -> Button {
    let label = label.into();
    let size = rems(settings_control_size_rem());
    let button = toolbar_button(id).h(size).min_w(size).px(rems(SPACE_SM / 16.0)).text_color(if set { theme.text_accent } else { theme.text }).tooltip(label.clone());
    match icon {
        Some(icon) if !set => button.child(icon.size(rems(1.0))),
        _ => button.child(div().min_w_0().truncate().child(label)),
    }
}
