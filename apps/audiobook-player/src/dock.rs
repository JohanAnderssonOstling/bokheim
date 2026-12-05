use ui_text::text;

use super::*;
use gpui::{Anchor, Entity, EventEmitter, TouchEvent, TouchId, TouchPhase, anchored, deferred, point, rems};
use std::rc::Rc;
use ui_components::{Button, PLAYER_DOCK_HEIGHT_REM, PLAYER_DOCK_TEXT_SIZE_REM, PlaybackTransportAction, SPACE_SM, TransportLayout, playback_secondary_button};

mod gestures;

pub enum DockAction {
    /// Open the expanded player sheet.
    Expand,
    Close,
}

/// How far a touch must travel sideways across the docked bar to change chapter.
const SWIPE_THRESHOLD: f32 = 40.0;

/// Compact projection of the retained playback entity. It has no decoder or
/// streaming resources of its own.
pub struct AudiobookDock {
    player: Entity<PlaybackSession>,
    /// Drawn inside the expanded player sheet instead of the dock.
    inline: bool,
    /// The fraction of the current chapter the pointer/finger is dragging the
    /// position to. Present only during a drag, and what the progress bar
    /// reads while it is.
    scrub: Option<f32>,
    scrub_touch: Option<TouchId>,
    hover_x: Option<Pixels>,
    /// Where the progress track was last laid out, so a drag that has left it
    /// can still be turned into a position.
    progress_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The distance a touch swipe on the docked bar has travelled, while one is
    /// in progress.
    swipe: Option<gpui::Point<f32>>,
    seek_swipe: gestures::SeekSwipe,
    seek_finish: Option<gpui::Task<()>>,
}

impl AudiobookDock {
    pub fn new(player: Entity<PlaybackSession>, cx: &mut Context<Self>) -> Self {
        Self::create(player, false, cx)
    }

    /// The same controls, for the expanded player sheet.
    pub fn inline(player: Entity<PlaybackSession>, cx: &mut Context<Self>) -> Self {
        Self::create(player, true, cx)
    }

    fn create(player: Entity<PlaybackSession>, inline: bool, cx: &mut Context<Self>) -> Self {
        cx.observe(&player, |_, _, cx| cx.notify()).detach();
        Self { player, inline, scrub: None, scrub_touch: None, hover_x: None, progress_bounds: Rc::new(Cell::new(Bounds::default())), swipe: None, seek_swipe: gestures::SeekSwipe::default(), seek_finish: None }
    }

    /// Open the full player without navigating away from the library.
    pub fn open_player_sheet(&self, window: &mut Window, cx: &mut App) {
        let player = self.player.clone();
        let title = player.read(cx).book.as_ref().map(|book| book.title.clone()).unwrap_or_default();
        let inline = cx.new(|cx| AudiobookDock::inline(player, cx));
        window.open_sheet_at(Placement::Bottom, cx, move |sheet, window, _| {
            let safe_area = window.insets().effective();
            let height = (window.viewport_size().height - safe_area.top).max(px(0.0));
            sheet.title(title.clone()).size(height).resizable(false).child(div().w_full().pb(safe_area.bottom).child(inline.clone()))
        });
    }

    fn open_chapters(&self, window: &mut Window, cx: &mut Context<Self>) {
        let player = self.player.clone();
        window.open_sheet_at(Placement::Bottom, cx, move |sheet, window, cx| {
            let theme = ui_components::browser_theme(cx);
            let (chapters, active, status) = {
                let player = player.read(cx);
                (player.book.as_ref().map(|book| book.chapters.clone()).unwrap_or_default(), player.active_chapter_index(), player.chapter_read_status())
            };
            let reset_player = player.clone();
            let reset = ui_components::contents_read_reset_button("audiobook-reset-chapters").on_click(move |_, _, cx| {
                reset_player.update(cx, |player, cx| player.reset_read_status(cx));
            });
            let mut rows = ui_components::full_width_column(0.0).child(ui_components::row(0.0).justify_end().child(reset)).child(ui_components::contents_timing_header(theme));
            for (index, chapter) in chapters.iter().enumerate() {
                let player = player.clone();
                let position = chapter.start();
                let label = super::chapter_display_title(&chapter.title);
                let row = ui_components::ContentsRow {
                    selected: index == active,
                    read: status.is_completed(&book_model::BookLocation::Audiobook(chapter.start_ms)),
                    timing: Some(ui_components::ContentsTiming { start: position, duration: Some(chapter.end().saturating_sub(position)) }),
                    ..Default::default()
                };
                rows = rows.child(ui_components::contents_row(("audiobook-chapter", index), row, None::<gpui::Div>, label, true, theme)
                    .on_click(move |_, window, cx| {
                        player.update(cx, |player, cx| {
                            player.scrub_to(position, cx);
                            player.finish_scrub(cx);
                        });
                        window.close_sheet(cx);
                    }));
            }
            if chapters.is_empty() {
                rows = rows.child(ui_components::muted_line(text!(browse::no_contents_available), theme));
            }
            let height = (window.viewport_size().height - window.insets().effective().top).max(px(0.0));
            sheet.title(text!(browse::chapters)).size(height).child(rows.pb(window.insets().effective().bottom))
        });
    }

    fn open_description(&self, window: &mut Window, cx: &mut Context<Self>) {
        let (locator, library) = self.player.read(cx).origin();
        cx.spawn_in(window, async move |dock, cx| {
            let result = library.book_detail(locator.book_id()).await.map(|detail| ui_html_components::BookDescription::new(detail.description));
            if let Err(error) = &result {
                log::warn!("could not load audiobook description: {error}");
            }
            let _ = dock.update_in(cx, |_, window, cx| {
                window.open_sheet_at(Placement::Bottom, cx, move |sheet, window, cx| {
                    let theme = ui_components::browser_theme(cx);
                    let content = match &result {
                        Ok(Some(description)) => description.render(theme, cx).into_any_element(),
                        Ok(None) => ui_components::muted_line(text!(browse::no_description_available), theme).into_any_element(),
                        Err(_) => ui_components::muted_line(text!(browse::could_not_load_book_details_please_try_again), theme).into_any_element(),
                    };
                    let height = (window.viewport_size().height - window.insets().effective().top).max(px(0.0));
                    sheet.title(text!(common::description)).size(height).child(div().w_full().pb(window.insets().effective().bottom).child(content))
                });
            });
        }).detach();
    }

    fn chapters_button(&self, theme: ui_components::BrowserTheme, cx: &Context<Self>) -> Button {
        ui_components::playback_secondary_button(ui_components::icon_button("audiobook-chapters", text!(common::contents), IconName::Menu).text_color(theme.text)).on_click(cx.listener(|dock, _, window, cx| dock.open_chapters(window, cx)))
    }

    fn description_button(&self, theme: ui_components::BrowserTheme, cx: &Context<Self>) -> Button {
        ui_components::playback_secondary_button(ui_components::icon_button("audiobook-description", text!(common::description), IconName::Info).text_color(theme.text))
            .on_click(cx.listener(|dock, _, window, cx| dock.open_description(window, cx)))
    }

    /// A horizontal swipe across the docked bar changes chapter when the finger
    /// lifts: leftwards to the next chapter, rightwards to the previous one.
    fn handle_swipe(&mut self, event: &gpui::ScrollWheelEvent, cx: &mut Context<Self>) {
        if let gpui::ScrollDelta::Pages(delta) = event.delta {
            if self.swipe.take().is_some() && delta.x != 0.0 {
                if delta.x < 0.0 { self.next_chapter(cx) } else { self.previous_chapter(cx) }
            }
            cx.stop_propagation();
            return;
        }
        let gpui::ScrollDelta::Pixels(delta) = event.delta else { return };
        let delta = gpui::point(f32::from(delta.x), f32::from(delta.y));
        match event.touch_phase {
            gpui::TouchPhase::Started => self.swipe = Some(delta),
            gpui::TouchPhase::Moved => {
                if let Some(swipe) = &mut self.swipe {
                    *swipe = gpui::point(swipe.x + delta.x, swipe.y + delta.y);
                }
            }
            gpui::TouchPhase::Ended => {
                let Some(swipe) = self.swipe.take() else { return };
                let swipe = gpui::point(swipe.x + delta.x, swipe.y + delta.y);
                if swipe.x.abs() < SWIPE_THRESHOLD || swipe.x.abs() < swipe.y.abs() {
                    return;
                }
                if swipe.x < 0.0 { self.next_chapter(cx) } else { self.previous_chapter(cx) }
            }
            gpui::TouchPhase::Cancelled => self.swipe = None,
        }
        cx.stop_propagation();
    }

    /// The fraction of the current chapter at a window x coordinate.
    fn track_fraction(&self, x: Pixels) -> Option<f32> {
        let bounds = self.progress_bounds.get();
        let width = f32::from(bounds.size.width);
        (width > 0.0).then(|| (f32::from(x - bounds.left()) / width).clamp(0.0, 1.0))
    }

    fn begin_scrub(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(fraction) = self.track_fraction(x) else { return };
        self.hover_x = None;
        self.scrub = Some(fraction);
        cx.notify();
    }

    /// Follows the pointer while a press is dragging. A pointer merely passing
    /// over the bar moves nothing: the position changes only by pressing.
    fn hover_scrub(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if self.scrub.is_none() {
            return;
        }
        let Some(fraction) = self.track_fraction(x) else { return };
        if self.scrub != Some(fraction) {
            self.scrub = Some(fraction);
            cx.notify();
        }
    }

    /// Commits the drag: the seek happens once, where the pointer was released.
    fn finish_scrub(&mut self, cx: &mut Context<Self>) {
        let Some(fraction) = self.scrub.take() else { return };
        self.player.update(cx, |player, cx| player.seek_in_chapter(fraction, cx));
        cx.notify();
    }

    fn handle_scrub_touch(&mut self, event: &TouchEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.phase == TouchPhase::Started && self.scrub.is_none() {
            self.begin_scrub(event.position.x, cx);
            if self.scrub.is_some() {
                self.scrub_touch = Some(event.id);
            }
        }
        if self.scrub_touch != Some(event.id) {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
        match event.phase {
            TouchPhase::Started | TouchPhase::Moved => self.hover_scrub(event.position.x, cx),
            TouchPhase::Ended => {
                self.hover_scrub(event.position.x, cx);
                self.scrub_touch = None;
                self.finish_scrub(cx);
            }
            TouchPhase::Cancelled => {
                self.scrub_touch = None;
                self.scrub = None;
                cx.notify();
            }
        }
    }

    /// Chapter skip, the seconds skips and play, at the size `layout` gives them.
    fn transport(&self, playing: bool, layout: TransportLayout, theme: ui_components::BrowserTheme, cx: &Context<Self>) -> Vec<(PlaybackTransportAction, Button)> {
        ui_components::playback_transport_buttons("now-playing", playing, layout, Some([text!(audiobook::previous_chapter), text!(audiobook::next_chapter)]), ui_components::PlaybackSkipKind::Seconds, theme)
            .into_iter()
            .map(|(action, button)| {
                let selector = match action {
                    PlaybackTransportAction::Previous => "audiobook-previous-chapter",
                    PlaybackTransportAction::Back => "audiobook-seek-back",
                    PlaybackTransportAction::PlayPause => "audiobook-play",
                    PlaybackTransportAction::Forward => "audiobook-seek-forward",
                    PlaybackTransportAction::Next => "audiobook-next-chapter",
                };
                let button = button.debug_selector(move || selector.into()).on_click(cx.listener(move |dock, _, _, cx| match action {
                    PlaybackTransportAction::Previous => dock.previous_chapter(cx),
                    PlaybackTransportAction::Back => dock.skip(super::SKIP_BACK_SECONDS, cx),
                    PlaybackTransportAction::PlayPause => dock.toggle_playback(cx),
                    PlaybackTransportAction::Forward => dock.skip(super::SKIP_FORWARD_SECONDS, cx),
                    PlaybackTransportAction::Next => dock.next_chapter(cx),
                }));
                (action, button)
            })
            .collect()
    }

    /// Makes a progress track scrubbable. Only one is on screen at a time, so
    /// they share an id and the recorded bounds.
    fn scrubbable(&self, track: gpui::Div, cx: &Context<Self>) -> gpui::Stateful<gpui::Div> {
        let progress_bounds = self.progress_bounds.clone();
        let tooltip =
            self.hover_x.and_then(|x| {
                let fraction = self.track_fraction(x)?;
                let player = self.player.read(cx);
                let chapter = player.book.as_ref()?.chapters.get(player.active_chapter_index())?;
                let time = super::format_time(super::chapter_position_at_fraction(Duration::ZERO, chapter.end().saturating_sub(chapter.start()), fraction));
                let theme = ui_components::browser_theme(cx);
                Some(
                    deferred(anchored().anchor(Anchor::BottomLeft).position(point(x, self.progress_bounds.get().top() - px(ui_components::SPACE_XS))).snap_to_window().child(
                        ui_components::caption_line(time, theme).px(px(SPACE_SM)).py(px(ui_components::SPACE_XS)).bg(theme.page_bg).text_color(theme.text).border_1().border_color(theme.rule),
                    ))
                    .with_priority(2),
                )
            });
        track
            .id("audiobook-dock-progress")
            .cursor_pointer()
            .on_prepaint(move |bounds, _, _| progress_bounds.set(bounds))
            // Pressing starts a scrub rather than seeking outright, so a
            // press-and-drag gesture is one action: the seek happens once,
            // wherever the finger/pointer has got to when it lifts.
            .on_mouse_down(MouseButton::Left, cx.listener(|dock, event: &gpui::MouseDownEvent, _, cx| dock.begin_scrub(event.position.x, cx)))
            .on_mouse_move(cx.listener(|dock, event: &MouseMoveEvent, _, cx| {
                let hover_x = (event.pressed_button.is_none() && dock.scrub.is_none()).then_some(event.position.x);
                if dock.hover_x != hover_x {
                    dock.hover_x = hover_x;
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|dock, hovered: &bool, _, cx| {
                if !hovered && dock.hover_x.take().is_some() {
                    cx.notify();
                }
            }))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(ui_components::playback_scrub_touch_listener(cx.listener(Self::handle_scrub_touch)))
            .child(dock_scrub_capture(cx))
            .children(tooltip)
    }
}

impl EventEmitter<DockAction> for AudiobookDock {}

/// Keep release handling in capture, before the track's click handler stops
/// propagation. Install it before a press so even a click between frames commits.
/// Dragging continues outside the track, but only while the button is held.
fn dock_scrub_capture(cx: &Context<AudiobookDock>) -> impl IntoElement {
    let hover = cx.listener(|dock, event: &MouseMoveEvent, _, cx| {
        if dock.scrub_touch.is_some() || dock.scrub.is_none() {
            return;
        }
        if event.pressed_button == Some(MouseButton::Left) {
            dock.hover_scrub(event.position.x, cx);
        } else {
            dock.scrub = None;
            cx.notify();
        }
    });
    let release = cx.listener(|dock, event: &gpui::MouseUpEvent, _, cx| {
        if event.button == MouseButton::Left && dock.scrub_touch.is_none() && dock.scrub.is_some() {
            dock.hover_scrub(event.position.x, cx);
            dock.finish_scrub(cx);
        }
    });
    canvas(
        |_, _, _| (),
        move |_, _: (), window, _| {
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    hover(event, window, cx);
                }
            });
            window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    release(event, window, cx);
                }
            });
        },
    )
    .absolute()
    .size_full()
}

impl AudiobookDock {
    fn toggle_playback(&mut self, cx: &mut Context<Self>) {
        self.player.update(cx, |player, cx| player.request_toggle(cx));
    }
    fn skip(&mut self, seconds: f64, cx: &mut Context<Self>) {
        self.player.update(cx, |player, cx| player.skip(seconds, cx));
    }
    fn previous_chapter(&mut self, cx: &mut Context<Self>) {
        self.player.update(cx, |player, cx| player.previous_chapter(cx));
    }
    fn next_chapter(&mut self, cx: &mut Context<Self>) {
        self.player.update(cx, |player, cx| player.next_chapter(cx));
    }
}

/// Title over the current chapter, both truncated: the same block in every
/// layout.
fn title_block(title: String, chapter: String, theme: ui_components::BrowserTheme) -> gpui::Div {
    ui_components::column(0.0)
        .flex_1().min_w_0()
        .child(ui_components::single_line(title).text_size(rems(PLAYER_DOCK_TEXT_SIZE_REM)).line_height_auto())
        .child(ui_components::caption_line(chapter, theme).line_height_auto())
}

/// The cover's square box; empty when the book has no cover.
fn cover_box(cover: Option<Arc<Image>>, size_rem: f32, theme: ui_components::BrowserTheme) -> gpui::Div {
    div().size(rems(size_rem)).flex_none().children(cover.map(|cover| ui_components::book_cover_image("audiobook-dock-cover", cover, 1.0, false, theme)))
}

impl Render for AudiobookDock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ui_components::browser_theme(cx);
        let player = self.player.read(cx);
        let cover = player.book.as_ref().and_then(|book| book.cover.clone());
        let compact = ui_components::uses_mobile_reader_controls(window);
        if !self.inline {
            self.seek_swipe = gestures::SeekSwipe::default();
        }

        let position = player.position;
        let (chapter_position, chapter_duration) = player
            .book
            .as_ref()
            .and_then(|book| book.chapters.get(player.active_chapter_index()))
            .map(|chapter| {
                let duration = chapter.end().saturating_sub(chapter.start());
                (position.saturating_sub(chapter.start()).min(duration), duration)
            })
            .unwrap_or_default();
        let progress_fraction = if chapter_duration.is_zero() { 0.0 } else { (chapter_position.as_secs_f64() / chapter_duration.as_secs_f64()) as f32 };
        let title = player.book.as_ref().map(|book| book.title.clone()).unwrap_or_else(|| text!(audiobook::opening_audiobook).into());
        let current_chapter = player.book.as_ref().and_then(|book| book.chapters.get(player.active_chapter_index())).map(|chapter| super::chapter_display_title(&chapter.title)).unwrap_or_else(|| text!(audiobook::no_chapter).into());
        let playing = player.transport_playing();
        if compact && !self.inline {
            let play = ui_components::playback_play_button("dock-play", playing, TransportLayout::MiniPlayer, theme).on_click(cx.listener(|dock, _, _, cx| {
                cx.stop_propagation();
                dock.toggle_playback(cx);
            }));
            return ui_components::bottom_bar(theme)
                .id("audiobook-dock")
                .debug_selector(|| "audiobook-dock".into())
                .occlude()
                .cursor_pointer()
                .on_click(cx.listener(|_, _, _, cx| cx.emit(DockAction::Expand)))
                .on_scroll_wheel(cx.listener(|dock, event, _, cx| dock.handle_swipe(event, cx)))
                .child(
                    ui_components::row(0.0)
                        .w_full()
                        .h(rems(3.5))
                        .px(rems(SPACE_SM / 16.0))
                        .gap(rems(SPACE_SM / 16.0))
                        .child(cover_box(cover, 3.0, theme))
                        .child(ui_components::single_line(title).flex_1().min_w_0().text_size(rems(PLAYER_DOCK_TEXT_SIZE_REM)).line_height_auto())
                        .child(play),
                )
                .into_any_element();
        }
        let display_fraction = self.scrub.unwrap_or(progress_fraction);
        let display_position = self.scrub.map(|fraction| super::chapter_position_at_fraction(Duration::ZERO, chapter_duration, fraction)).unwrap_or(chapter_position);
        let sleep_plan = player.sleep_plan();
        let rate = player.rate;
        let player_entity = self.player.clone();
        let choose_sleep = move |choice, cx: &mut App| player_entity.update(cx, |player, cx| player.choose_audiobook_sleep(choice, cx));
        let sleep = super::sleep_button(if self.inline { "now-playing-sleep" } else { "dock-sleep-timer" }, sleep_plan, compact, theme).when(self.inline && !compact, |button| button.debug_selector(|| "audiobook-inline-sleep".into()));
        let sleep = super::sleep_menu(sleep_plan.is_some()).button(sleep, compact, if self.inline { Anchor::TopRight } else { Anchor::BottomLeft }, choose_sleep);
        let player_entity = self.player.clone();
        let set_rate = move |rate, cx: &mut App| player_entity.update(cx, |player, cx| player.set_rate(rate, cx));
        let speed = super::speed_button(if self.inline { "now-playing-speed" } else { "dock-playback-rate" }, rate, theme).when(self.inline && !compact, |button| button.debug_selector(|| "audiobook-inline-speed".into()));
        let speed = super::speed_menu(rate).button(speed, compact, if self.inline { Anchor::TopLeft } else { Anchor::BottomRight }, set_rate);
        // The scrubber's ends in the expanded player: elapsed
        // and still to come in this chapter.
        let chapter_remaining = chapter_duration.saturating_sub(display_position);
        let elapsed = super::format_time(display_position);
        let remaining = format!("−{}", super::format_time(chapter_remaining));

        // The expanded sheet uses the same playback session as the dock.
        if self.inline {
            let panel = ui_components::now_playing_inline()
                .relative()
                .child(ui_components::now_playing_inline_times(elapsed, current_chapter, remaining, theme))
                .child(self.scrubbable(ui_components::now_playing_scrub_track(display_fraction, theme), cx));
            if compact {
                let narrow = window.viewport_size().width < px(360.0);
                let transport = ui_components::now_playing_transport().id("mobile-playback-controls").overflow_x_scroll().children(
                    self.transport(playing, TransportLayout::Player, theme, cx).into_iter().map(|(action, button)| button.when(narrow, |button| button.size(px(if action == PlaybackTransportAction::PlayPause { 64.0 } else { 32.0 })))),
                );
                let tools = ui_components::now_playing_tools()
                    .child(speed)
                    .child(sleep)
                    .child(self.chapters_button(theme, cx))
                    .child(self.description_button(theme, cx));
                return panel.child(transport).child(tools).child(gestures::seek_swipe_capture(cx)).into_any_element();
            }
            let transport = self.transport(playing, TransportLayout::Inline, theme, cx);
            let controls = ui_components::now_playing_inline_controls().id("audiobook-inline-controls").overflow_x_scroll().child(self.chapters_button(theme, cx)).child(self.description_button(theme, cx)).child(speed).children(transport.into_iter().map(|(_, button)| button)).child(sleep);
            return panel.child(controls).child(gestures::seek_swipe_capture(cx)).into_any_element();
        }

        let chapter_time = format!("{} / {}", super::format_time(display_position), super::format_time(chapter_duration));
        // The line is drawn thin, inside a taller hit area.
        let scrub_track = self.scrubbable(ui_components::player_dock_track(display_fraction, theme), cx);

        let transport = self.transport(playing, TransportLayout::Dock, theme, cx).into_iter().map(|(_, button)| button);
        let close = playback_secondary_button(ui_components::icon_button("dock-close", text!(common::close_player), IconName::Close)).on_click(cx.listener(|_, _, _, cx| cx.emit(DockAction::Close)));
        let book = title_block(title, current_chapter, theme).child(ui_components::caption_line(chapter_time, theme).line_height_auto()).id("audiobook-dock-expand").cursor_pointer();
        let transport = ui_components::player_dock_transport(None, transport, theme).id("audiobook-dock-transport").on_click(|_, _, cx| cx.stop_propagation());

        let tools = ui_components::player_dock_tools().id("audiobook-dock-tools").on_click(|_, _, cx| cx.stop_propagation()).child(self.chapters_button(theme, cx)).child(self.description_button(theme, cx)).child(sleep).child(speed).child(close);

        let leading = ui_components::row(0.0).gap(rems(SPACE_SM / 16.0)).h_full().min_w_0().flex_1().child(cover_box(cover, PLAYER_DOCK_HEIGHT_REM, theme)).child(book);
        ui_components::player_dock(leading, transport, tools, false, theme)
            .id("audiobook-dock")
            .debug_selector(|| "audiobook-dock".into())
            .cursor_pointer()
            .on_click(cx.listener(|_, _, _, cx| cx.emit(DockAction::Expand)))
            .child(scrub_track)
            .into_any_element()
    }
}
