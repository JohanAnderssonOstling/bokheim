//! Full article sessions use the common reader independently of lookup popups.
use super::{DocumentPosition, ReaderView};
use crate::CloseReader;
use crate::epub::DocumentNavigation;
use crate::epub::state::renderer_initial_config;
use crate::preparation::{PreparedReader, PreparedText, ReaderPreparation};
use crate::settings::ReaderSettings;
use crate::shell::history::NavigationHistory;
use crate::shell::lookups::client as lookup_client;
use book_model::BookLocation;
use content_address::{BookId, hash_reader};
use gpui::prelude::*;
use gpui::{App, Context, Entity, FocusHandle, Focusable, KeyDownEvent, Render, Subscription, Task, Window, div, px};
use html::style::StylesheetCache;
use html_pipeline_tools::BookSource;
use library_model::{BookLocator, ReaderDestination};
use reader_lookups::{LookupError, WikipediaArticle};
use skrift_column_paginator::RendererCommand;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use ui_components as components;
use ui_text::text;
use url::Url;

pub(crate) mod wikipedia;
use wikipedia::{article_link, load_article};

const MAX_CACHED_ARTICLES: usize = 4;

#[derive(Clone)]
struct ArticleLocation {
    article: WikipediaArticle,
    cfi: Option<String>,
}

impl PartialEq for ArticleLocation {
    fn eq(&self, other: &Self) -> bool {
        self.article.url == other.article.url && self.cfi == other.cfi
    }
}

struct ArticleRequest {
    location: ArticleLocation,
    fragment: Option<String>,
    history: NavigationHistory<ArticleLocation>,
}

struct CachedArticle {
    article: WikipediaArticle,
    book: Arc<BookSource>,
    aliases: Vec<String>,
    prepared: Option<PreparedText>,
}

impl CachedArticle {
    fn matches(&self, uri: &str) -> bool {
        self.article.url == uri || self.aliases.iter().any(|alias| alias == uri)
    }
}

pub(crate) struct ArticleReader {
    current: Option<(WikipediaArticle, Entity<ReaderView>)>,
    cache: VecDeque<CachedArticle>,
    stylesheet_cache: StylesheetCache,
    library: library_backend::LibraryClient,
    locator: BookLocator,
    close_reader: CloseReader,
    focus: FocusHandle,
    history: NavigationHistory<ArticleLocation>,
    error: Option<LookupError>,
    generation: u64,
    request: Option<Task<()>>,
    _navigation: Option<Subscription>,
}

impl ArticleReader {
    pub(crate) fn new(article: WikipediaArticle, fragment: Option<String>, library: library_backend::LibraryClient, locator: BookLocator, close_reader: CloseReader, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut reader = Self {
            current: None,
            cache: VecDeque::new(),
            stylesheet_cache: StylesheetCache::default(),
            library,
            locator,
            close_reader,
            focus,
            history: NavigationHistory::default(),
            error: None,
            generation: 0,
            request: None,
            _navigation: None,
        };
        reader.load_article(ArticleRequest { location: ArticleLocation { article, cfi: None }, fragment, history: NavigationHistory::default() }, window, cx);
        reader
    }

    pub(crate) fn open_window(article: WikipediaArticle, fragment: Option<String>, library: library_backend::LibraryClient, locator: BookLocator, parent: &Window, cx: &mut App) -> Result<(), String> {
        crate::windows::open_reader_window(article.title.clone(), parent, cx, move |window, cx| Ok(cx.new(|cx| Self::new(article, fragment, library, locator, Rc::new(|window, _| window.remove_window()), window, cx))))
    }

    pub(crate) fn back(&mut self, origin: components::BackOrigin, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, reader)) = &self.current {
            let reader = reader.clone();
            window.defer(cx, move |window, cx| reader.update(cx, |reader, cx| reader.back(origin, window, cx)));
        } else {
            (self.close_reader)(window, cx);
        }
    }

    fn cancel_request(&mut self) {
        self.request = None;
        self.error = None;
        self.generation = self.generation.wrapping_add(1);
    }

    fn cached_article(&mut self, uri: &str) -> Option<&mut CachedArticle> {
        let index = self.cache.iter().position(|entry| entry.matches(uri))?;
        let entry = self.cache.remove(index)?;
        self.cache.push_back(entry);
        self.cache.back_mut()
    }

    fn cache_article(&mut self, mut entry: CachedArticle) {
        if let Some(previous) = self.cache.iter().position(|cached| cached.article.url == entry.article.url).and_then(|index| self.cache.remove(index)) {
            for alias in previous.aliases {
                if !entry.matches(&alias) {
                    entry.aliases.push(alias);
                }
            }
        }
        while self.cache.len() >= MAX_CACHED_ARTICLES {
            self.cache.pop_front();
        }
        self.cache.push_back(entry);
    }

    fn location(&self, cx: &App) -> Option<ArticleLocation> {
        let (article, reader) = self.current.as_ref()?;
        let cfi = reader.read(cx).document.epub().renderer.read(cx).current_cfi();
        Some(ArticleLocation { article: article.clone(), cfi })
    }
}

impl ArticleReader {
    fn handle_article_navigation(&mut self, event: &DocumentNavigation, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self.location(cx) else { return };
        match event {
            DocumentNavigation::Link(href) => {
                if let Some((article, fragment)) = article_link(href) {
                    let article = self.cache.iter().find(|entry| entry.matches(&article.url)).map(|entry| entry.article.clone()).unwrap_or(article);
                    if article.url == current.article.url {
                        if let Some((_, reader)) = self.current.as_ref() {
                            let href = format!("{}{}", article.url, fragment.as_deref().unwrap_or_default());
                            reader.update(cx, |reader, cx| reader.navigate_epub(RendererCommand::NavigateToHref(href), cx));
                        }
                        return;
                    }
                    let mut history = self.history.clone();
                    history.begin_jump(current);
                    self.load_article(ArticleRequest { location: ArticleLocation { article, cfi: None }, fragment, history }, window, cx);
                } else if let Ok(url) = Url::parse(href)
                    && matches!(url.scheme(), "https" | "http" | "mailto" | "tel")
                {
                    cx.open_url(url.as_str());
                }
            }
            DocumentNavigation::History(forward) => {
                let mut history = self.history.clone();
                if let Some(location) = history.navigate(current.clone(), *forward) {
                    if location.article.url == current.article.url
                        && let Some(cfi) = location.cfi.clone()
                        && let Some((_, reader)) = self.current.as_ref()
                    {
                        let reader = reader.clone();
                        self.cancel_request();
                        self.history = history;
                        let availability = self.history.availability();
                        reader.update(cx, |reader, cx| {
                            if reader.document.epub_mut().set_document_history(availability) {
                                cx.notify();
                            }
                            reader.restore_document_position(DocumentPosition::Epub(cfi), window, cx);
                        });
                        cx.notify();
                        return;
                    }
                    self.load_article(ArticleRequest { location, fragment: None, history }, window, cx);
                }
            }
            DocumentNavigation::BeginJump(from) => {
                // A new in-article action supersedes a pending article load.
                self.cancel_request();
                self.history.begin_jump(ArticleLocation { cfi: Some(from.clone()), ..current });
                cx.notify();
            }
            DocumentNavigation::Settled(cfi) => {
                self.history.settle(&ArticleLocation { cfi: Some(cfi.clone()), ..current });
                if let Some((_, reader)) = self.current.as_ref() {
                    let availability = self.history.availability();
                    reader.update(cx, |reader, cx| {
                        if reader.document.epub_mut().set_document_history(availability) {
                            cx.notify();
                        }
                    });
                }
            }
        }
    }

    fn load_article(&mut self, mut request: ArticleRequest, window: &mut Window, cx: &mut Context<Self>) {
        let (cached, retained) = self.cached_article(&request.location.article.url).map_or((None, None), |entry| {
            request.location.article = entry.article.clone();
            (Some(entry.book.clone()), entry.prepared.take())
        });
        self.cancel_request();
        let generation = self.generation;
        let library = self.library.clone();
        let locator = self.locator.clone();
        let stylesheet_cache = self.stylesheet_cache.clone();
        let lookups = lookup_client(cx);
        let executor = cx.background_executor().clone();
        let config = match self.current.as_ref() {
            Some((_, reader)) => {
                let reader = reader.read(cx);
                reader.document.epub().document_config(window, reader.sidebar_visible(window), cx)
            }
            _ => renderer_initial_config(window, cx),
        };
        let preparation = ReaderPreparation::with_config(config, cx);
        self.request = Some(cx.spawn_in(window, async move |this, cx| {
            let prepared = async {
                let (book, source, entry) = match cached {
                    Some(book) => (book, None, None),
                    None => {
                        let (entry, source) = load_article(&request.location.article, lookups, executor).await?;
                        request.location.article = entry.article.clone();
                        (entry.book.clone(), Some(source), Some(entry))
                    }
                };
                let prepared = match retained {
                    Some(prepared) => prepared,
                    None => {
                        let destination = request.fragment.clone().map(BookLocation::Document).or_else(|| request.location.cfi.clone().map(|cfi| book.location_for_cfi(cfi))).map(ReaderDestination::Target);
                        preparation.prepare_text(book, destination, source, stylesheet_cache, cx).await.map_err(LookupError::operation)?
                    }
                };
                Ok::<_, LookupError>((prepared, entry))
            }
            .await;
            let _ = this.update_in(cx, |host, window, cx| {
                if host.generation != generation {
                    return;
                }
                let result = (|| {
                    let (prepared, entry) = prepared?;
                    let config = match host.current.as_ref() {
                        Some((_, reader)) => {
                            let reader = reader.read(cx);
                            reader.document.epub().document_config(window, reader.sidebar_visible(window), cx)
                        }
                        _ => renderer_initial_config(window, cx),
                    };
                    let prepared = prepared.resume(request.location.cfi.as_deref(), request.fragment.as_deref(), config, ReaderSettings::preferences(cx)).map_err(LookupError::operation)?;
                    let previous_uri = host.current.as_ref().map(|(article, _)| article.url.clone());
                    let article = request.location.article.clone();
                    let id = hash_reader(&mut article.url.as_bytes()).map(BookId::from_initial_content).map_err(LookupError::operation)?;
                    let locator = BookLocator::new(*locator.library_id(), id);
                    let existing = host.current.as_ref().map(|(_, reader)| reader.clone());
                    let (reader, previous) = if let Some(reader) = existing {
                        let previous = reader.update(cx, |reader, cx| reader.replace_document(locator, article.title.clone(), prepared, window, cx)).map_err(LookupError::operation)?;
                        (reader, Some(previous))
                    } else {
                        let close = cx.weak_entity();
                        let close_reader: CloseReader = Rc::new(move |window, cx| {
                            let _ = close.update(cx, |host, cx| (host.close_reader)(window, cx));
                        });
                        let reader = PreparedReader::from(prepared)
                            .create(
                                locator,
                                article.title.clone(),
                                library,
                                close_reader,
                                #[cfg(feature = "kobo")]
                                None,
                                window,
                                cx,
                            )
                            .map_err(LookupError::operation)?;
                        host._navigation = Some(cx.subscribe_in(&reader, window, |host, _, event: &DocumentNavigation, window, cx| host.handle_article_navigation(event, window, cx)));
                        (reader, None)
                    };
                    host.history = request.history;
                    let availability = host.history.availability();
                    reader.update(cx, |reader, cx| {
                        if reader.document.epub_mut().set_document_history(availability) {
                            cx.notify();
                        }
                    });
                    if let Some(entry) = entry {
                        host.cache_article(entry);
                    }
                    if let Some((uri, previous)) = previous_uri.zip(previous)
                        && let Some(entry) = host.cache.iter_mut().find(|entry| entry.article.url == uri)
                    {
                        entry.prepared = Some(previous);
                    }
                    host.current = Some((article, reader));
                    Ok::<_, LookupError>(())
                })();
                host.request = None;
                host.error = result.inspect_err(|error| log::warn!("could not open Wikipedia article: {error}")).err();
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Focusable for ArticleReader {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.current.as_ref().map_or_else(|| self.focus.clone(), |(_, reader)| reader.focus_handle(cx))
    }
}

impl Render for ArticleReader {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = components::browser_theme(cx);
        let status = self.error.as_ref().map(|error| components::user_facing_error(error, text!(reader::wikipedia_unavailable)));
        if let Some((_, reader)) = &self.current {
            return div().size_full().flex().flex_col().children(status.map(|status| div().p(px(components::SPACE_MD)).child(status))).child(div().flex_1().min_h_0().child(reader.clone())).into_any_element();
        }
        div()
            .size_full()
            .bg(theme.page_bg)
            .flex()
            .flex_col()
            .gap(px(components::SPACE_MD))
            .p(px(components::SPACE_MD))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|host, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    (host.close_reader)(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(components::action_button("article-back", text!(common::back)).on_click(cx.listener(|host, _, window, cx| (host.close_reader)(window, cx))))
            .child(status.unwrap_or(text!(reader::looking_up)))
            .into_any_element()
    }
}

impl ReaderView {
    pub(crate) fn open_article(&mut self, article: WikipediaArticle, fragment: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.document.is_durable() {
            let href = format!("{}{}", article.url, fragment.as_deref().unwrap_or_default());
            cx.emit(DocumentNavigation::Link(href));
            return;
        }
        let parent = cx.weak_entity();
        let close_reader: CloseReader = Rc::new(move |window, cx| {
            let _ = parent.update(cx, |reader, cx| {
                reader.article = None;
                reader.focus_document(window, cx);
                cx.notify();
            });
        });
        self.article = Some(cx.new(|cx| ArticleReader::new(article, fragment, self.library.clone(), self.locator.clone(), close_reader, window, cx)));
        cx.notify();
    }
}
