//! Shared in-app definition popup for EPUB and PDF selections.
use ui_components::content_button;
use ui_text::text;

use crate::shell::source::{self, Placement as SourcePlacement};

use std::rc::Rc;

use content_address::BookId;
use dictionary::{Client as DictionaryClient, Definition as DictionaryDefinition, DictionaryLookup, OperationResult as DictionaryResult};
use dictionary_settings::{Closed as DictionarySettingsClosed, DictionarySettings};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, DispatchPhase, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, ScrollDelta,
    ScrollHandle, ScrollWheelEvent, Task, WeakEntity, Window, canvas, div, point, px, size,
};
use gpui_component::text::TextView;
use gpui_component::{Disableable, FocusTrapElement, IconName};
use reader_lookups::{Client as LookupClient, WikipediaArticle, WikipediaLookup, can_lookup_wikipedia, parse_language_tag};
use skrift_column_paginator::WORD_SELECTION_DRAG_DISTANCE;
use ui_components as components;

pub(crate) mod wikipedia;
use wikipedia::{Lookup, LookupState};

const LOOKUP_POPUP_PRIORITY: usize = 10;
const LOOKUP_POPUP_WIDTH_CH: f32 = 80.0;
const LOOKUP_POPUP_MAX_HEIGHT: f32 = 420.0;

/// Nested menus paint above the lookup surface that owns them.
pub(in crate::shell) fn lookup_popover(content: impl IntoElement) -> gpui::Deferred {
    gpui::deferred(content).with_priority(LOOKUP_POPUP_PRIORITY + 1)
}

pub(super) fn lookup_picker_options(bounds: Option<Bounds<Pixels>>, window: &Window) -> components::PickerPopoverOptions {
    components::PickerPopoverOptions { bounds, fallback_size: size(components::width_in_ch(LOOKUP_POPUP_WIDTH_CH, window), px(320.0)), priority: LOOKUP_POPUP_PRIORITY + 1 }
}

pub(crate) struct Closed;
pub(crate) struct SelectElement {
    pub position: Point<Pixels>,
}

#[derive(Default)]
pub(crate) struct WordClick {
    start: Option<(Point<Pixels>, usize)>,
}

impl WordClick {
    pub(crate) fn begin(&mut self, event: &MouseDownEvent) {
        self.start = (event.button == MouseButton::Left && matches!(event.click_count, 2 | 4) && event.modifiers == Default::default()).then_some((event.position, event.click_count));
    }

    pub(crate) fn finish(&mut self, event: &MouseUpEvent) -> bool {
        self.finish_at(event.position, event.click_count, event.button == MouseButton::Left && event.modifiers == Default::default())
    }

    fn finish_click(&mut self, event: &ClickEvent) -> bool {
        self.finish_at(event.position(), event.click_count(), event.mouse_position().is_some() && event.modifiers() == Default::default())
    }

    fn finish_at(&mut self, position: Point<Pixels>, count: usize, valid: bool) -> bool {
        self.start.take().is_some_and(|(start, pressed_count)| valid && count == pressed_count && within_click_distance(start, position))
    }

    pub(crate) fn moved(&mut self, position: Point<Pixels>) {
        if self.start.is_some_and(|(start, _)| !within_click_distance(start, position)) {
            self.start = None;
        }
    }
}

fn within_click_distance(start: Point<Pixels>, end: Point<Pixels>) -> bool {
    let dx = f32::from(end.x - start.x);
    let dy = f32::from(end.y - start.y);
    dx * dx + dy * dy < WORD_SELECTION_DRAG_DISTANCE * WORD_SELECTION_DRAG_DISTANCE
}

fn numbered_meaning(line: &str) -> Option<usize> {
    let mut line = line.trim_start();
    let label_end = line.find(|character: char| !character.is_ascii_alphabetic() && character != '.').unwrap_or(line.len());
    let label = line[..label_end].trim_end_matches('.');
    if [
        "n",
        "v",
        "a",
        "ad",
        "adj",
        "adv",
        "vb",
        "vt",
        "vi",
        "v.t",
        "v.i",
        "v.tr",
        "v.intr",
        "pron",
        "prep",
        "conj",
        "interj",
        "int",
        "num",
        "art",
        "det",
        "aux",
        "noun",
        "verb",
        "adjective",
        "adverb",
        "pronoun",
        "preposition",
        "conjunction",
        "interjection",
        "numeral",
        "article",
        "determiner",
    ]
    .iter()
    .any(|prefix| label.eq_ignore_ascii_case(prefix))
    {
        line = line[label_end..].trim_start_matches(|character: char| character.is_whitespace() || character == ':');
    }
    let parenthesized = line.starts_with('(');
    let number = line.strip_prefix('(').unwrap_or(line);
    let end = number.find(|character: char| !character.is_ascii_digit())?;
    let rest = &number[end..];
    let rest = if parenthesized { rest.strip_prefix(')')? } else { rest.strip_prefix('.').or_else(|| rest.strip_prefix(')'))? };
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    number[..end].parse().ok()
}

/// Separate numbered senses, including entries whose first sense is unnumbered, without changing the stored dictionary.
fn definition_text(text: &str) -> String {
    let text = text.trim_start();
    let numbers: Vec<_> = text.lines().filter_map(numbered_meaning).collect();
    if !numbers.contains(&2) {
        return text.to_owned();
    }
    let mut output = String::with_capacity(text.len() + numbers.len());
    let mut previous_blank = true;
    for line in text.lines() {
        if !output.is_empty() {
            output.push('\n');
            if !previous_blank && numbered_meaning(line).is_some() {
                output.push('\n');
            }
        }
        output.push_str(line);
        previous_blank = line.trim().is_empty();
    }
    output
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LookupSelection {
    Dictionary(usize),
    Wikipedia(usize),
    Translation,
}

pub(crate) struct DictionaryPopup {
    translation: Option<Entity<super::translation::TranslationPopup>>,
    selection: LookupSelection,
    backend: Option<Rc<dyn DictionaryClient>>,
    settings: Option<Entity<DictionarySettings>>,
    query: String,
    result: Option<DictionaryResult<DictionaryLookup>>,
    definitions_scroll: ScrollHandle,
    touchpad: components::TouchpadNavigation,
    downloading: bool,
    selection_only: bool,
    anchor: Option<Bounds<Pixels>>,
    popup_area: Option<Bounds<Pixels>>,
    popup_height: Option<Pixels>,
    element_click: WordClick,
    focus: FocusHandle,
    wikipedia_client: Option<LookupClient>,
    wikipedia: Lookup,
    wikipedia_page: wikipedia::ArticlePage,
    languages: Vec<String>,
    _dismiss_task: Task<()>,
    _wikipedia_task: Task<()>,
    _task: Task<()>,
}

impl EventEmitter<Closed> for DictionaryPopup {}
impl EventEmitter<SelectElement> for DictionaryPopup {}
impl EventEmitter<WikipediaArticle> for DictionaryPopup {}

impl DictionaryPopup {
    pub(crate) fn new(query: String, languages: Vec<String>, anchor: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let dictionary = dictionary_settings::client(cx);
        let settings_backend = dictionary.clone();
        let lookup = query.clone();
        let lookup_languages = languages.clone();
        let wikipedia_client = super::client(cx);
        let task = cx.spawn(async move |this, cx| {
            let mut changes = dictionary.changes().await.ok();
            loop {
                let result = dictionary.lookup(lookup.clone(), lookup_languages.clone()).await;
                match &result {
                    Err(error) => log::warn!("Dictionary lookup failed: {error}"),
                    Ok(result) => {
                        for error in &result.errors {
                            log::warn!("Dictionary lookup failed: {error}");
                        }
                    }
                }
                let downloading = dictionary.downloads(Vec::new()).await.is_ok_and(|state| state.active.is_some());
                if this
                    .update(cx, |this, cx| {
                        this.result = Some(result);
                        this.downloading = downloading;
                        this.refresh_wikipedia(cx);
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
                let Some(changes) = changes.as_mut() else {
                    return;
                };
                if changes.changed().await.is_err() {
                    return;
                }
            }
        });
        Self { backend: Some(settings_backend), wikipedia_client: Some(wikipedia_client), _task: task, ..Self::empty(query, languages, anchor, window, cx) }
    }

    fn empty(query: String, languages: Vec<String>, anchor: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            translation: None,
            selection: LookupSelection::Dictionary(0),
            backend: None,
            settings: None,
            query,
            result: None,
            definitions_scroll: ScrollHandle::new(),
            touchpad: components::TouchpadNavigation::default(),
            downloading: false,
            selection_only: false,
            anchor,
            popup_area: None,
            popup_height: None,
            element_click: WordClick::default(),
            focus,
            wikipedia_client: None,
            wikipedia: Lookup::default(),
            wikipedia_page: wikipedia::ArticlePage::default(),
            languages,
            _dismiss_task: Task::ready(()),
            _wikipedia_task: Task::ready(()),
            _task: Task::ready(()),
        }
    }

    pub(crate) fn translate(book_id: BookId, query: String, languages: Vec<String>, anchor: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let translation = cx.new(|cx| super::translation::TranslationPopup::new(book_id, query.clone(), &languages, cx));
        cx.observe(&translation, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&translation, |this, _, _: &super::translation::ResultsChanged, cx| {
            if this.showing_translation() {
                this.popup_height = None;
            }
            cx.notify();
        })
        .detach();
        cx.subscribe(&translation, |this, _, event: &super::translation::LanguagesChanged, cx| {
            this.update_translation_languages(event, cx);
        })
        .detach();
        let languages = translation.read(cx).languages();
        let lookups = super::client(cx);
        let mut popup = Self {
            translation: Some(translation),
            selection: LookupSelection::Translation,
            result: Some(Ok(DictionaryLookup { dictionaries: Vec::new(), installed_count: 0, errors: Vec::new() })),
            wikipedia_client: Some(lookups),
            ..Self::empty(query, Vec::new(), anchor, window, cx)
        };
        popup.update_translation_languages(&languages, cx);
        popup
    }

    fn update_translation_languages(&mut self, languages: &super::translation::LanguagesChanged, cx: &mut Context<Self>) {
        let source = languages.source.as_ref().map(ToString::to_string).into_iter().collect::<Vec<_>>();
        if self.languages != source || self.wikipedia.target.as_ref() != Some(&languages.target) {
            self._wikipedia_task = Task::ready(());
            self.wikipedia_page.close();
            self.wikipedia = Lookup { target: Some(languages.target.clone()), ..Lookup::default() };
            self.languages = source;
        }
        self.refresh_wikipedia(cx);
        cx.notify();
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(backend) = self.backend.clone() else { return };
        let settings = cx.new(|cx| DictionarySettings::new(backend, self.languages.clone(), cx).closable());
        cx.subscribe_in(&settings, window, |this, _, _: &DictionarySettingsClosed, window, cx| this.close_settings(window, cx)).detach();
        self.settings = Some(settings);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn render_settings(&self, settings: Entity<DictionarySettings>, window: &Window, cx: &mut Context<Self>) -> gpui::Deferred {
        let bounds = self.picker_bounds().filter(|_| !components::touch_ui());
        let theme = components::browser_theme(cx);
        let size = bounds.map_or(size(window.rem_size() * 40.0, px(640.0)), |bounds| bounds.size);
        let panel = components::popup_surface(size, bounds.map(|bounds| bounds.size.height), window, cx)
            .debug_selector(|| "reader-dictionary-settings".into())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    this.close_settings(window, cx);
                    cx.stop_propagation();
                }),
            )
            .track_focus(&self.focus)
            .tab_group()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_settings(window, cx);
                }
                cx.stop_propagation();
            }))
            .child(div().id("reader-dictionary-settings-scroll").min_h_0().overflow_y_scroll().child(settings))
            .focus_trap("dictionary-settings-focus", &self.focus);
        let target = cx.entity();
        let scrim = components::popup_scrim("dictionary-settings-scrim", theme, move |window, cx| target.update(cx, |this, cx| this.close_settings(window, cx)));
        let overlay = components::popup_overlay(components::PopupPlacement::for_input(bounds.map(|bounds| bounds.origin)), Some(scrim.into_any_element()), panel, window);
        gpui::deferred(overlay).with_priority(LOOKUP_POPUP_PRIORITY)
    }

    fn wikipedia_eligible(&self) -> bool {
        !self.selection_only && can_lookup_wikipedia(&self.query) && (self.translation.is_none() || !self.languages.is_empty()) && self.wikipedia_client.is_some()
    }

    fn visible_wikipedia(&self) -> Option<&WikipediaArticle> {
        match self.selected_result()? {
            LookupSelection::Wikipedia(index) => self.wikipedia.entries.get(index).map(|entry| &entry.article),
            _ => None,
        }
    }

    fn dictionary_entries(&self) -> impl Iterator<Item = &DictionaryDefinition> {
        self.result.as_ref().and_then(|result| result.as_ref().ok()).into_iter().flat_map(|lookup| &lookup.dictionaries).flat_map(|dictionary| &dictionary.definitions)
    }

    fn content_loading(&self, cx: &App) -> bool {
        if self.showing_translation() { self.translation.as_ref().is_some_and(|translation| translation.read(cx).is_loading()) } else { self.wikipedia.is_loading() || (!self.selection_only && self.result.is_none()) }
    }

    /// One ordered catalog drives selection, counters and the result picker.
    /// A failed/loading Wikipedia lookup has a placeholder result for its status.
    fn results(&self) -> impl DoubleEndedIterator<Item = LookupSelection> + Clone {
        let leading = if self.selection_only {
            0
        } else if self.translation.is_some() {
            1
        } else {
            self.dictionary_entries().count()
        };
        let wikipedia = if self.wikipedia_eligible() { self.wikipedia.entries.len().max(usize::from(self.wikipedia.error().is_some() || (self.translation.is_none() && self.wikipedia.is_loading()))) } else { 0 };
        (0..leading).map(move |index| if self.translation.is_some() { LookupSelection::Translation } else { LookupSelection::Dictionary(index) }).chain((0..wikipedia).map(LookupSelection::Wikipedia))
    }

    fn selected_result(&self) -> Option<LookupSelection> {
        let results = self.results();
        results.clone().find(|result| *result == self.selection).or_else(|| match self.selection {
            LookupSelection::Dictionary(index) => results.clone().find(|result| !matches!(result, LookupSelection::Dictionary(candidate) if *candidate < index)).or_else(|| results.last()),
            LookupSelection::Wikipedia(_) => results.last(),
            LookupSelection::Translation => results.into_iter().next(),
        })
    }

    fn showing_translation(&self) -> bool {
        self.selected_result() == Some(LookupSelection::Translation)
    }

    fn result_position(&self) -> (usize, usize) {
        let selected = self.selected_result();
        let results = self.results();
        (results.clone().count(), results.into_iter().position(|result| Some(result) == selected).unwrap_or(0))
    }

    fn refresh_wikipedia(&mut self, cx: &mut Context<Self>) {
        if !self.wikipedia_eligible() {
            self.wikipedia_page.close();
            self._wikipedia_task = Task::ready(());
            self.wikipedia.cancel();
        } else if matches!(self.wikipedia.state, LookupState::Idle) {
            self.start_wikipedia(cx);
        } else if self.wikipedia.current().is_some_and(|entry| matches!(entry.summary, LookupState::Idle)) {
            self.wikipedia_hit(self.wikipedia.selected, cx);
        }
    }

    fn wikipedia_hit(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.wikipedia_eligible() || index >= self.wikipedia.entries.len() {
            return;
        }
        self._wikipedia_task = Task::ready(());
        self.wikipedia.cancel();
        self.wikipedia_page.close();
        self.wikipedia.selected = index;
        if matches!(self.selection, LookupSelection::Wikipedia(_)) {
            self.selection = LookupSelection::Wikipedia(index);
        }
        self.definitions_scroll.set_offset(Point::default());
        let entry = &mut self.wikipedia.entries[index];
        if matches!(entry.summary, LookupState::Idle) {
            let Some(client) = self.wikipedia_client.clone() else { return };
            entry.summary = LookupState::Loading;
            let title = entry.article.title.clone();
            let language = entry.article.language.clone();
            self._wikipedia_task = cx.spawn(async move |this, cx| {
                let result = client.lookup_wikipedia(title, vec![language]).await;
                let _ = this.update(cx, |this, cx| {
                    let entry = &mut this.wikipedia.entries[index];
                    entry.summary = match result {
                        Ok(Some(WikipediaLookup::Article(article))) => {
                            entry.article = article;
                            LookupState::Ready
                        }
                        Err(error) => LookupState::Failed(error),
                        _ => LookupState::Ready,
                    };
                    if !this.showing_translation() {
                        this.popup_height = None;
                    }
                    cx.notify();
                });
            });
        } else if !self.showing_translation() {
            self.popup_height = None;
        }
        cx.notify();
    }

    fn navigate_result(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let (total, index) = self.result_position();
        if total < 2 {
            return;
        }
        let index = (index as isize + delta).rem_euclid(total as isize) as usize;
        let Some(selected) = self.results().nth(index) else { return };
        self.definitions_scroll.set_offset(Point::default());
        self.selection = selected;
        if let LookupSelection::Wikipedia(index) = selected
            && !self.wikipedia.entries.is_empty()
            && index != self.wikipedia.selected
        {
            self.wikipedia_hit(index, cx);
        }
        cx.notify();
        // Keep focus in the popup while the selected article is being fetched.
        if self.wikipedia.is_loading() {
            self.focus.focus(window, cx);
        }
    }

    fn handle_result_wheel(&mut self, event: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        self._dismiss_task = Task::ready(());
        let (total, _) = self.result_position();
        if total < 2 {
            return;
        }
        if let ScrollDelta::Pages(delta) = event.delta {
            // Touchscreen direction and release thresholds are handled by GPUI.
            if delta.x.is_finite() && delta.x.abs() > delta.y.abs() {
                self.navigate_result(if delta.x < 0.0 { 1 } else { -1 }, window, cx);
            }
        } else if matches!(event.delta, ScrollDelta::Pixels(_)) || self.touchpad.is_active() || matches!(event.delta, ScrollDelta::Lines(delta) if delta.x.abs() > delta.y.abs()) {
            if let Some(travel) = self.touchpad.update(event) {
                if travel.x != 0.0 {
                    self.navigate_result(if travel.x < 0.0 { 1 } else { -1 }, window, cx);
                }
            }
        }
    }

    fn handle_definition_wheel(&mut self, event: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        self._dismiss_task = Task::ready(());
        let delta = match event.delta {
            ScrollDelta::Pixels(delta) => point(f32::from(delta.x), f32::from(delta.y)),
            ScrollDelta::Lines(delta) | ScrollDelta::Pages(delta) => delta,
        };
        if delta.x.is_finite() && delta.y.is_finite() && delta.y != 0.0 && delta.y.abs() >= delta.x.abs() {
            // Let the definition scroll; shared gesture state suppresses its tail.
            self.touchpad.consume();
            return;
        }
        self.handle_result_wheel(event, window, cx);
        if delta.x.abs() > delta.y.abs() {
            cx.stop_propagation();
        }
    }

    fn start_wikipedia(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.wikipedia_client.clone() else { return };
        let query = self.query.clone();
        let languages = self.languages.iter().filter_map(|tag| parse_language_tag(tag)).collect();
        let target = self.wikipedia.target.clone();
        self.wikipedia.state = LookupState::Loading;
        self._wikipedia_task = cx.spawn(async move |this, cx| {
            let result = wikipedia::lookup(client, query, languages, target).await;
            let _ = this.update(cx, |this, cx| {
                this.wikipedia.state = match result {
                    Ok(entries) => {
                        this.wikipedia.entries = entries;
                        LookupState::Ready
                    }
                    Err(error) => LookupState::Failed(error),
                };
                this.wikipedia_hit(0, cx);
                if !this.showing_translation() {
                    this.popup_height = None;
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    pub(crate) fn set_anchor(&mut self, anchor: Option<Bounds<Pixels>>, cx: &mut Context<Self>) {
        if self.anchor != anchor {
            self.anchor = anchor;
            cx.notify();
        }
    }

    /// Place after the document so its new layout is available before reading
    /// selection geometry. Only changed bounds request another popup frame.
    pub(crate) fn track_anchor(popup: WeakEntity<Self>, read_bounds: impl FnOnce(&App) -> Option<Bounds<Pixels>> + 'static) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |_, _, _, cx| {
                let bounds = read_bounds(cx);
                cx.defer(move |cx| {
                    let _ = popup.update(cx, |popup, cx| popup.set_anchor(bounds, cx));
                });
            },
        )
        .absolute()
        .inset_0()
    }

    pub(crate) fn show_selection(&mut self, text: String, anchor: Option<Bounds<Pixels>>, cx: &mut Context<Self>) {
        self._dismiss_task = Task::ready(());
        self._task = Task::ready(());
        self.query = text;
        self.definitions_scroll.set_offset(Point::default());
        self.anchor = anchor;
        self.selection_only = true;
        self.settings = None;
        self.wikipedia_client = None;
        self.refresh_wikipedia(cx);
        cx.notify();
    }
}

impl Focusable for DictionaryPopup {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DictionaryPopup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(article) = self.wikipedia_page.render(&self.focus, window, cx) {
            return article;
        }
        // Do not paint a small loading popup before its initial content arrives.
        // Once shown, keep the popup available while switching or retrying results.
        if self.popup_area.is_none() && self.content_loading(cx) {
            return div()
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        cx.emit(Closed);
                        cx.stop_propagation();
                    } else if matches!(event.keystroke.key.as_str(), "pageup" | "pagedown") {
                        cx.stop_propagation();
                    }
                }))
                .into_any_element();
        }
        if self.focus.contains_focused(window, cx) {
            let focused = window.focused(cx);
            // Check after the new focus tree is drawn. A removed control must
            // not strand focus, while an opened popover keeps its own focus.
            cx.defer_in(window, move |this, window, cx| {
                if window.focused(cx) == focused && !this.focus.contains_focused(window, cx) {
                    this.focus.focus(window, cx);
                }
            });
        }
        if let Some(settings) = self.settings.clone() {
            return self.render_settings(settings, window, cx).into_any_element();
        }
        let theme = components::browser_theme(cx);
        let dictionary_total = if self.selection_only { 0 } else { self.dictionary_entries().count() };
        if dictionary_total > 0
            && let Some(selected) = self.selected_result()
            && self.selection != selected
        {
            self.selection = selected;
            self.definitions_scroll.set_offset(Point::default());
        }
        let mut title = self.query.trim_start().to_owned();
        let showing_translation = self.showing_translation();
        let showing_wikipedia = matches!(self.selected_result(), Some(LookupSelection::Wikipedia(_)));
        let wikipedia = self.visible_wikipedia();
        let mut definitions = div().id("lookup-definition-content").min_w_0().flex_none().flex().flex_col().gap(px(12.0)).on_scroll_wheel(cx.listener(Self::handle_definition_wheel));
        if showing_translation {
            definitions = definitions.children(self.translation.clone());
        } else if self.selection_only {
            definitions = definitions.child(TextView::plain("lookup-selected-text", self.query.trim_start().to_owned()).selectable(true));
        } else if !showing_wikipedia || dictionary_total == 0 {
            match &self.result {
                None => definitions = definitions.child(text!(reader::looking_up)),
                Some(Err(_)) => definitions = definitions.child(text!(reader::dictionary_lookup_failed)),
                Some(Ok(result)) => {
                    if dictionary_total == 0 && self.downloading {
                        definitions = definitions.child(text!(reader::downloading_a_dictionary_results_will_update_when_it_is_installed));
                    } else if dictionary_total == 0 && self.wikipedia_eligible() && self.wikipedia.is_empty() {
                        definitions = definitions.child(text!(reader::no_wikipedia_article_found));
                    } else if self.translation.is_none() && result.installed_count == 0 && self.wikipedia.error().is_none() && wikipedia.is_none() && !self.wikipedia.is_loading() {
                        definitions = definitions.child(text!(reader::open_dictionary_settings_to_download_or_import_a_dictionary_for_offline));
                    } else if self.translation.is_none() && dictionary_total == 0 && self.wikipedia.error().is_none() && wikipedia.is_none() && !self.wikipedia.is_loading() {
                        definitions = definitions.child(text!(reader::no_definition_found_in_the_installed_dictionaries));
                    }
                    if let Some(definition) = self.dictionary_entries().nth(match self.selection {
                        LookupSelection::Dictionary(index) => index,
                        _ => 0,
                    }) {
                        title = definition.word.trim_start().to_owned();
                        let entry = div().w_full().min_w_0().flex_none().debug_selector(|| "dictionary-entry".into());
                        definitions = definitions.child(entry.child(TextView::plain("lookup-definition-text", definition_text(&definition.text)).selectable(true)));
                    }
                    if let Some(error) = result.errors.first() {
                        definitions = definitions.child(div().text_color(theme.text_muted).child(components::user_facing_error(error, text!(reader::dictionary_partly_unavailable))));
                    }
                }
            }
        }
        if showing_wikipedia
            && self.wikipedia_eligible()
            && let Some(error) = self.wikipedia.error()
        {
            definitions = definitions.child(div().child(components::user_facing_error(error, text!(reader::wikipedia_unavailable))));
        }
        if let Some(article) = wikipedia {
            if let Some(equivalent) = self.wikipedia.render_equivalent(cx) {
                definitions = definitions.child(equivalent);
            }
            if self.translation.is_none() {
                definitions = definitions.child(div().min_w_0().flex_none().debug_selector(|| "wikipedia-summary".into()).child(TextView::plain("lookup-wikipedia-text", article.extract.trim_start().to_owned()).selectable(true)));
            }
        }
        if self.selection_only {
            title = text!(reader::selected_text).to_owned();
        } else if let Some(article) = wikipedia {
            title = article.title.trim_start().to_owned();
        }
        let (total, index) = self.result_position();
        let counter = if total > 1 {
            let dictionary = self.dictionary_entries().collect::<Vec<_>>();
            let choices = self
                .results()
                .map(|result| match result {
                    LookupSelection::Dictionary(index) => dictionary[index].word.clone(),
                    LookupSelection::Wikipedia(index) => self.wikipedia.entries.get(index).map_or_else(|| self.query.clone(), |entry| entry.article.title.clone()),
                    LookupSelection::Translation => text!(reader::mymemory).to_owned(),
                })
                .collect::<Vec<_>>();
            let trigger = components::action_button("lookup-counter", format!("{}/{}", index + 1, total)).w_full().debug_selector(|| "lookup-counter".into());
            let counter = components::SearchablePicker::new(choices, text!(reader::filter_results)).selected(index).popover(
                "lookup-results",
                trigger,
                lookup_picker_options(self.picker_bounds(), window),
                window,
                cx,
                |popup, choice, window, cx| {
                    if let Some(choice) = choice {
                        let (_, current) = popup.result_position();
                        popup.navigate_result(choice as isize - current as isize, window, cx);
                    }
                    popup.focus.focus(window, cx);
                },
                |_, _, _| {},
            );
            div().flex_1().min_w_0().child(counter).into_any_element()
        } else {
            div().debug_selector(|| "lookup-counter".into()).flex_1().text_center().child(format!("{}/{}", index + 1, total)).into_any_element()
        };
        let mut heading = div().w_full().min_w_0().flex_none().flex().flex_col().gap(px(8.0));
        if total > 1 {
            heading = heading.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        components::icon_button("lookup-previous", text!(reader::previous_result), IconName::ChevronLeft)
                            .debug_selector(|| "lookup-previous".into())
                            .on_click(cx.listener(|this, _, window, cx| this.navigate_result(-1, window, cx))),
                    )
                    .child(counter)
                    .child(components::icon_button("lookup-next", text!(reader::next_result), IconName::ChevronRight).debug_selector(|| "lookup-next".into()).on_click(cx.listener(|this, _, window, cx| this.navigate_result(1, window, cx)))),
            );
        }
        let settings = (!self.selection_only && self.backend.is_some()).then(|| {
            components::icon_button("dictionary-settings", text!(reader::dictionary_settings), IconName::Settings).debug_selector(|| "dictionary-settings".into()).on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)))
        });
        let close = (self.translation.is_some() && !components::touch_ui()).then(|| components::icon_button("translation-close", text!(reader::close_translation), IconName::Close).on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))));
        let translation_actions = self.translation.as_ref().filter(|_| showing_translation).map(|translation| translation.update(cx, |translation, cx| translation.header_actions(window, cx)));
        let title = components::section_title(title).flex_1().min_w_0();
        if let Some(article) = wikipedia {
            let full_article = article.clone();
            let title_url = article.url.clone();
            heading = heading.child(
                components::row(8.0)
                    .child(
                        // The adjacent browser button provides this same keyboard action.
                        content_button("wikipedia-title")
                            .tab_stop(false)
                            .h_auto()
                            .p_0()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_normal()
                            .justify_start()
                            .debug_selector(|| "wikipedia-title".into())
                            .tooltip(text!(reader::open_article_on_wikipedia))
                            .child(title)
                            .on_click(move |_, _, cx| cx.open_url(&title_url)),
                    )
                    .child(
                        components::icon_button("wikipedia-full-article", text!(reader::full_article), IconName::BookOpen)
                            .disabled(self.wikipedia.is_loading())
                            .on_click(cx.listener(move |popup, _, window, cx| popup.open_wikipedia_article(full_article.clone(), window, cx))),
                    )
                    .children(source::actions(Some(&article.url), SourcePlacement::Lookup, window, cx))
                    .children(settings)
                    .children(close),
            );
        } else {
            heading = heading.child(components::row(8.0).child(div().flex_1().min_w_0().overflow_hidden().child(title.truncate().line_clamp(1))).children(translation_actions).children(settings).children(close));
        }
        // Keep the container in the tab order when no child controls exist.
        self.focus = self.focus.clone().tab_stop((self.selection_only || self.backend.is_none()) && wikipedia.is_none() && total <= 1).tab_index(0);
        let definitions = div().id("dictionary-definitions").debug_selector(|| "dictionary-definitions".into()).track_scroll(&self.definitions_scroll).min_w_0().min_h_0().overflow_y_scroll().child(definitions);
        self.render_popup(heading.into_any_element(), definitions.into_any_element(), window, cx).into_any_element()
    }
}

impl DictionaryPopup {
    fn picker_bounds(&self) -> Option<Bounds<Pixels>> {
        let mut area = self.popup_area?;
        area.size.height = self.popup_height.unwrap_or(area.size.height);
        Some(area)
    }

    fn render_popup(&mut self, heading: AnyElement, body: AnyElement, window: &Window, cx: &mut Context<Self>) -> gpui::Deferred {
        let theme = components::browser_theme(cx);
        let safe = window.safe_viewport_bounds();
        let left = safe.left() + px(12.0);
        let right = (safe.right() - px(12.0)).max(left + px(1.0));
        let top = safe.top() + px(12.0);
        let bottom = (safe.bottom() - px(12.0)).max(top + px(1.0));
        let anchor = self.anchor.filter(|_| !components::touch_ui() && !components::has_native_back_button());
        let area = *self.popup_area.get_or_insert_with(|| {
            let width = (right - left).min(components::width_in_ch(LOOKUP_POPUP_WIDTH_CH, window));
            let available = bottom - top;
            let gap = px(8.0 + 1.0 / window.scale_factor());
            let placement = anchor.and_then(|bounds| {
                let above = (bounds.top() - gap - top).max(px(0.0));
                let below = (bottom - bounds.bottom() - gap).max(px(0.0));
                let place_above = below < px(160.0) && above > below;
                let room = if place_above { above } else { below };
                (room >= px(160.0)).then_some((bounds, place_above, room))
            });
            let height = placement.map_or(available, |(_, _, room)| room).min(px(LOOKUP_POPUP_MAX_HEIGHT));
            let origin = if let Some((bounds, above, _)) = placement {
                point(bounds.left().clamp(left, right - width), if above { bounds.top() - gap - height } else { bounds.bottom() + gap })
            } else {
                point(left + (right - left - width) / 2.0, top + (available - height) / 2.0)
            };
            Bounds::new(origin, size(width, height))
        });
        let height = area.size.height.min((bottom - area.origin.y).max(px(1.0)));
        let pending_height = self.popup_height.filter(|_| self.content_loading(cx));
        let selector = if self.translation.is_some() { "translation-popup" } else { "dictionary-popup" };
        // Selectable TextViews need mouse-down to reach the window selection controller.
        // Occlusion and the click guard contain interaction with the document underneath.
        let size = size(area.size.width.min((right - area.origin.x).max(px(1.0))), height);
        let panel = components::popup_surface(size, pending_height.filter(|_| !components::touch_ui()), window, cx)
            .id("lookup-popup-surface")
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_, _, _, cx| {
                    cx.emit(Closed);
                    cx.stop_propagation();
                }),
            )
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, _| this._dismiss_task = Task::ready(())))
            .on_click(|_, _, cx| cx.stop_propagation())
            .debug_selector(move || selector.into())
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, window, cx| {
                if !this.definitions_scroll.bounds().contains(&event.position) {
                    this.handle_result_wheel(event, window, cx);
                }
                cx.stop_propagation();
            }))
            .key_context("DictionaryLookup")
            .track_focus(&self.focus)
            .tab_group()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => cx.emit(Closed),
                    "left" | "pageup" if !event.keystroke.modifiers.modified() => this.navigate_result(-1, window, cx),
                    "right" | "pagedown" if !event.keystroke.modifiers.modified() => this.navigate_result(1, window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(heading)
            .child(body)
            .focus_trap("dictionary-focus", &self.focus);
        // Keep the selected word visible while containing pointer input, so a
        // dismissal cannot turn a page or begin another text selection.
        let movement_target = cx.entity().downgrade();
        let scrim = components::absolute_full_size()
            .id("dictionary-scrim")
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_, _, _, cx| {
                    cx.emit(Closed);
                    cx.stop_propagation();
                }),
            )
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this._dismiss_task = Task::ready(());
                    this.element_click = WordClick::default();
                    if !this.selection_only && this.translation.is_none() && this.anchor.is_some_and(|bounds| bounds.contains(&event.position)) {
                        this.element_click.begin(event);
                    }
                    cx.stop_propagation();
                }),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = movement_target.update(cx, |this, _| {
                                    this.element_click.moved(event.position);
                                });
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                let expand = this.element_click.finish_click(event);
                // A single click dismisses after the multi-click interval;
                // another press cancels it so double/fourth clicks can expand.
                if !this.selection_only && this.translation.is_none() && event.mouse_position().is_some() && event.modifiers() == Default::default() && this.anchor.is_some_and(|bounds| bounds.contains(&event.position())) {
                    if matches!(event.click_count(), 2 | 4) {
                        if expand {
                            cx.emit(SelectElement { position: event.position() });
                        }
                        return;
                    }
                    if matches!(event.click_count(), 1 | 3) {
                        let delay = cx.background_executor().timer(window.double_click_interval());
                        this._dismiss_task = cx.spawn(async move |this, cx| {
                            delay.await;
                            let _ = this.update(cx, |_, cx| cx.emit(Closed));
                        });
                        return;
                    }
                }
                cx.emit(Closed);
            }));
        if components::touch_ui() {
            let overlay = components::popup_overlay(components::PopupPlacement::Sheet, Some(scrim.bg(theme.overlay_scrim).into_any_element()), panel, window);
            return gpui::deferred(overlay).with_priority(LOOKUP_POPUP_PRIORITY);
        }
        let target = cx.entity().downgrade();
        let panel = div().child(panel).on_children_prepainted(move |bounds, _, cx| {
            if let Some(bounds) = bounds.first() {
                let bounds = *bounds;
                let target = target.clone();
                cx.defer(move |cx| {
                    let _ = target.update(cx, |popup, cx| {
                        popup.popup_height = Some(bounds.size.height);
                        if let Some(translation) = &popup.translation {
                            translation.update(cx, |translation, cx| {
                                if translation.picker_bounds != Some(bounds) {
                                    translation.picker_bounds = Some(bounds);
                                    cx.notify();
                                }
                            });
                        }
                    });
                });
            }
        });
        // Keep the top-left fixed as results change height or nested screens open.
        let overlay = components::popup_overlay(components::PopupPlacement::Anchored(area.origin), Some(scrim.into_any_element()), panel, window);
        gpui::deferred(overlay).with_priority(LOOKUP_POPUP_PRIORITY)
    }
}

#[cfg(test)]
mod tests;
