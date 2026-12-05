//! Owned lookup results and full articles with their own reading surface.
use super::DictionaryPopup;
use crate::epub::{DocumentNavigation, EpubDocument};
use crate::shell::history::NavigationHistory;
use crate::shell::reader::{Document as ReaderDocument, DocumentPosition, ReaderView};
use book_model::BookTocEntry;
use content_address::{BookId, hash_reader};
use gpui::prelude::*;
use gpui::{AnyElement, App, BackgroundExecutor, Context, Entity, FocusHandle, IntoElement, KeyDownEvent, Subscription, Task, Window, div, px};
use gpui_component::{FocusTrapElement, Theme};
use html::ParsedDocumentSource;
use html::style::StylesheetCache;
use html_dom::{Document, ImageSource, NodeRef};
use html_pipeline_tools::BookSource;
use html_resources::{ImageLoadCompletion, ImageLoader, ImageResourceContext, ResourceMetadata, ResourceProvider, load_image_bytes_async};
use html_view_gpui::ChapterPreparationWorker;
use language_tags::LanguageTag;
use library_backend::LibraryClient;
use library_model::BookLocator;
use percent_encoding::percent_decode_str;
use reader_lookups::{Client as LookupClient, LookupError, WikipediaArticle, WikipediaLookup, parse_language_tag};
use skrift_column_paginator::RendererCommand;
use skrift_column_paginator::RendererPreparation;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::rc::Rc;
use std::sync::Arc;
use ui_components as components;
use ui_text::text;
use url::Url;

const IMAGE_CONCURRENCY: usize = 4;
const ARTICLE_STYLESHEET: &str = "bokheim://wikipedia/styles.css";
const MAX_CACHED_ARTICLES: usize = 4;

#[derive(Default)]
pub(super) enum LookupState {
    #[default]
    Idle,
    Loading,
    Ready,
    Failed(LookupError),
}

pub(super) struct LookupResult {
    pub(super) article: WikipediaArticle,
    pub(super) summary: LookupState,
    equivalent: Option<WikipediaArticle>,
}

#[derive(Default)]
pub(super) struct Lookup {
    pub(super) target: Option<LanguageTag>,
    pub(super) entries: Vec<LookupResult>,
    pub(super) selected: usize,
    pub(super) state: LookupState,
}

impl Lookup {
    pub(super) fn current(&self) -> Option<&LookupResult> {
        self.entries.get(self.selected)
    }

    pub(super) fn is_loading(&self) -> bool {
        matches!(self.state, LookupState::Loading) || self.current().is_some_and(|entry| matches!(entry.summary, LookupState::Loading))
    }

    pub(super) fn error(&self) -> Option<&LookupError> {
        match &self.state {
            LookupState::Failed(error) => Some(error),
            _ => self.current().and_then(|entry| match &entry.summary {
                LookupState::Failed(error) => Some(error),
                _ => None,
            }),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        matches!(self.state, LookupState::Ready) && self.entries.is_empty()
    }

    pub(super) fn cancel(&mut self) {
        if matches!(self.state, LookupState::Loading) {
            self.state = LookupState::Idle;
        }
        if let Some(entry) = self.entries.get_mut(self.selected)
            && matches!(entry.summary, LookupState::Loading)
        {
            entry.summary = LookupState::Idle;
        }
    }

    pub(super) fn render_equivalent(&self, cx: &mut Context<DictionaryPopup>) -> Option<AnyElement> {
        let article = self.current()?.equivalent.clone()?;
        Some(
            components::action_button("wikipedia-equivalent", article.title.clone())
                .w_full()
                .h_auto()
                .whitespace_normal()
                .justify_start()
                .on_click(cx.listener(move |popup, _, window, cx| {
                    popup.open_wikipedia_article(article.clone(), window, cx);
                }))
                .into_any_element(),
        )
    }
}

pub(super) async fn lookup(client: LookupClient, query: String, languages: Vec<LanguageTag>, target: Option<LanguageTag>) -> Result<Vec<LookupResult>, LookupError> {
    let result = if target.is_some() { client.search_wikipedia_titles(query, languages).await } else { client.lookup_wikipedia(query, languages).await };
    let mut entries = match result? {
        Some(WikipediaLookup::Article(article)) => vec![LookupResult { article, summary: LookupState::Ready, equivalent: None }],
        Some(WikipediaLookup::Choices(hits)) => hits.into_iter().map(|article| LookupResult { article, summary: if target.is_some() { LookupState::Ready } else { LookupState::Idle }, equivalent: None }).collect(),
        None => Vec::new(),
    };
    if let Some(target) = target
        && let Some(first) = entries.first()
    {
        let titles = entries.iter().map(|entry| entry.article.title.clone()).collect();
        let mut links = client.wikipedia_equivalents(titles, first.article.language.clone(), target).await?;
        for entry in &mut entries {
            entry.equivalent = links.remove(&entry.article.title);
        }
        entries.retain(|entry| entry.equivalent.is_some());
    }
    Ok(entries)
}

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
    images: BTreeMap<String, Arc<[u8]>>,
    prepared: Option<RendererPreparation>,
}

impl CachedArticle {
    fn matches(&self, uri: &str) -> bool {
        self.article.url == uri || self.aliases.iter().any(|alias| alias == uri)
    }
}

#[derive(Default)]
pub(super) struct ArticlePage {
    current: Option<(WikipediaArticle, Entity<ReaderView>)>,
    cache: VecDeque<CachedArticle>,
    stylesheet_cache: StylesheetCache,
    pub(super) context: Option<(Rc<LibraryClient>, BookLocator)>,
    pub(super) reuse_reader: bool,
    standalone: bool,
    history: NavigationHistory<ArticleLocation>,
    error: Option<LookupError>,
    generation: u64,
    image_requests: Option<async_channel::Receiver<ImageRequest>>,
    _image_workers: Vec<Task<()>>,
    request: Option<Task<()>>,
    _navigation: Option<Subscription>,
}

impl ArticlePage {
    pub(super) fn close(&mut self) {
        self.current = None;
        for entry in &mut self.cache {
            entry.prepared = None;
        }
        self.cancel_request();
        self._navigation = None;
        self.history = NavigationHistory::default();
        self.stop_images();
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
        if let Some(index) = self.cache.iter().position(|cached| cached.article.url == entry.article.url) {
            let previous = self.cache.remove(index).expect("cached article index");
            entry.images = previous.images;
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

    fn stop_images(&mut self) {
        self._image_workers.clear();
        if let Some(requests) = self.image_requests.take() {
            while requests.try_recv().is_ok() {}
        }
    }

    fn location(&self, cx: &App) -> Option<ArticleLocation> {
        let (article, reader) = self.current.as_ref()?;
        let cfi = reader.read(cx).document.epub().renderer.read(cx).current_cfi();
        Some(ArticleLocation { article: article.clone(), cfi })
    }

    pub(super) fn render(&self, focus: &FocusHandle, window: &Window, cx: &mut Context<DictionaryPopup>) -> Option<AnyElement> {
        if !self.standalone && self.current.is_none() && self.error.is_none() {
            return None;
        }
        let theme = components::browser_theme(cx);
        let body = self.current.as_ref().map(|(_, reader)| reader.clone());
        let status = self.error.as_ref().map(|error| div().p(px(components::SPACE_MD)).child(components::user_facing_error(error, text!(reader::wikipedia_unavailable))).into_any_element());
        let panel = components::modal_surface(theme)
            .id("wikipedia-article-surface")
            .when(components::uses_mobile_reader_controls(window), |panel| panel.border_0().rounded_none().shadow_none())
            .font_family(Theme::global(cx).font_family.clone())
            .text_size(Theme::global(cx).font_size)
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .track_focus(focus)
            .on_key_down(cx.listener(|popup, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    popup.close_wikipedia_article(window, cx);
                    cx.stop_propagation();
                }
            }))
            .children(status)
            .child(div().size_full().flex_1().min_h_0().min_w_0().children(body))
            .focus_trap("wikipedia-article-focus", focus);
        let overlay = components::anchor_to_window(components::absolute_full_size().child(panel), window);
        Some(gpui::deferred(overlay).into_any_element())
    }
}

impl DictionaryPopup {
    pub(crate) fn with_reader(mut self, library: Rc<LibraryClient>, locator: BookLocator, reuse_reader: bool) -> Self {
        self.wikipedia_page.context = Some((library, locator));
        self.wikipedia_page.reuse_reader = reuse_reader;
        self
    }

    fn close_wikipedia_article(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.wikipedia_page.standalone {
            window.remove_window();
            return;
        }
        self.wikipedia_page.close();
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn open_wikipedia_article(&mut self, article: WikipediaArticle, window: &mut Window, cx: &mut Context<Self>) {
        if crate::windows::native_windows_available() && !self.wikipedia_page.reuse_reader {
            if let Some((library, locator)) = self.wikipedia_page.context.clone() {
                match Self::open_article_window(article, None, library, locator, window, cx) {
                    Ok(()) => cx.emit(super::Closed),
                    Err(error) => log::error!("could not open Wikipedia window: {error}"),
                }
                return;
            }
        }
        if self.wikipedia_page.reuse_reader {
            cx.emit(article);
            return;
        }
        self.wikipedia_page.close();
        self.focus.focus(window, cx);
        self.load_wikipedia_article(ArticleRequest { location: ArticleLocation { article, cfi: None }, fragment: None, history: NavigationHistory::default() }, window, cx);
    }

    pub(crate) fn open_article_window(article: WikipediaArticle, fragment: Option<String>, library: Rc<LibraryClient>, locator: BookLocator, parent: &Window, cx: &mut App) -> Result<(), String> {
        crate::windows::open_reader_window(article.title.clone(), parent, cx, move |window, cx| {
            Ok(cx.new(|cx| {
                let mut popup = Self::empty(article.title.clone(), vec![article.language.to_string()], None, window, cx).with_reader(library, locator, false);
                popup.wikipedia_page.standalone = true;
                popup.load_wikipedia_article(ArticleRequest { location: ArticleLocation { article, cfi: None }, fragment, history: NavigationHistory::default() }, window, cx);
                popup
            }))
        })
    }

    pub(crate) fn native_back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.wikipedia_page.current.is_some() || self.wikipedia_page.request.is_some() || self.wikipedia_page.error.is_some() {
            if let Some((_, reader)) = self.wikipedia_page.current.as_ref() {
                let reader = reader.clone();
                window.defer(cx, move |window, cx| reader.update(cx, |reader, cx| reader.native_back(window, cx)));
            } else {
                self.close_wikipedia_article(window, cx);
            }
            return true;
        }
        if self.settings.is_some() {
            self.close_settings(window, cx);
            return true;
        }
        false
    }

    fn handle_article_navigation(&mut self, event: &DocumentNavigation, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self.wikipedia_page.location(cx) else { return };
        match event {
            DocumentNavigation::Link(href) => {
                if let Some((article, fragment)) = article_link(href) {
                    let article = self.wikipedia_page.cache.iter().find(|entry| entry.matches(&article.url)).map(|entry| entry.article.clone()).unwrap_or(article);
                    if article.url == current.article.url {
                        if let Some((_, reader)) = self.wikipedia_page.current.as_ref() {
                            let href = format!("{}{}", article.url, fragment.as_deref().unwrap_or_default());
                            reader.update(cx, |reader, cx| reader.navigate_epub(RendererCommand::NavigateToHref(href), cx));
                        }
                        return;
                    }
                    let mut history = self.wikipedia_page.history.clone();
                    history.begin_jump(current);
                    self.load_wikipedia_article(ArticleRequest { location: ArticleLocation { article, cfi: None }, fragment, history }, window, cx);
                } else if let Ok(url) = Url::parse(href) {
                    if matches!(url.scheme(), "https" | "http" | "mailto" | "tel") {
                        cx.open_url(url.as_str());
                    }
                }
            }
            DocumentNavigation::History(forward) => {
                let mut history = self.wikipedia_page.history.clone();
                if let Some(location) = history.navigate(current.clone(), *forward) {
                    if location.article.url == current.article.url
                        && let Some(cfi) = location.cfi.clone()
                        && let Some((_, reader)) = self.wikipedia_page.current.as_ref()
                    {
                        let reader = reader.clone();
                        self.wikipedia_page.cancel_request();
                        self.wikipedia_page.history = history;
                        let availability = self.wikipedia_page.history.availability();
                        reader.update(cx, |reader, cx| {
                            if reader.document.epub_mut().set_document_history(availability) {
                                cx.notify();
                            }
                            reader.restore_document_position(DocumentPosition::Epub(cfi), window, cx);
                        });
                        cx.notify();
                        return;
                    }
                    self.load_wikipedia_article(ArticleRequest { location, fragment: None, history }, window, cx);
                }
            }
            DocumentNavigation::BeginJump(from) => {
                // A new in-article action supersedes a pending article load.
                self.wikipedia_page.cancel_request();
                self.wikipedia_page.history.begin_jump(ArticleLocation { cfi: Some(from.clone()), ..current });
                cx.notify();
            }
            DocumentNavigation::Settled(cfi) => {
                self.wikipedia_page.history.settle(&ArticleLocation { cfi: Some(cfi.clone()), ..current });
                if let Some((_, reader)) = self.wikipedia_page.current.as_ref() {
                    let availability = self.wikipedia_page.history.availability();
                    reader.update(cx, |reader, cx| {
                        if reader.document.epub_mut().set_document_history(availability) {
                            cx.notify();
                        }
                    });
                }
            }
        }
    }

    fn load_wikipedia_article(&mut self, mut request: ArticleRequest, window: &mut Window, cx: &mut Context<Self>) {
        let (cached, retained) = self.wikipedia_page.cached_article(&request.location.article.url).map_or((None, None), |entry| {
            request.location.article = entry.article.clone();
            (Some(entry.book.clone()), entry.prepared.take())
        });
        self.wikipedia_page.cancel_request();
        let generation = self.wikipedia_page.generation;
        let Some((library, locator)) = self.wikipedia_page.context.clone() else {
            self.wikipedia_page.error = Some(LookupError::from("Wikipedia reader context is unavailable"));
            cx.notify();
            return;
        };
        let stylesheet_cache = self.wikipedia_page.stylesheet_cache.clone();
        let lookups = super::super::client(cx);
        let executor = cx.background_executor().clone();
        let preparation_worker = ChapterPreparationWorker::for_app(cx);
        let config = match self.wikipedia_page.current.as_ref() {
            Some((_, reader)) => {
                let reader = reader.read(cx);
                reader.document.epub().document_config(window, reader.sidebar_visible(window), cx)
            }
            _ => crate::epub::state::renderer_initial_config(window, cx),
        };
        self.wikipedia_page.request = Some(cx.spawn_in(window, async move |this, cx| {
            let (sender, requests) = async_channel::unbounded::<ImageRequest>();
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
                        let provider = book.provider.clone();
                        let uri = request.location.article.url.clone();
                        let cfi = request.location.cfi.clone();
                        let fragment = request.fragment.clone();
                        preparation_worker
                            .prepare(move || {
                                let source = match source {
                                    Some(source) => source,
                                    None => {
                                        let bytes = provider.read_bytes(&uri)?;
                                        article_source(String::from_utf8(bytes).map_err(LookupError::operation)?)
                                    }
                                };
                                RendererPreparation::from_parsed_document(provider, uri, source, stylesheet_cache, cfi.as_deref(), fragment.as_deref(), config).map_err(LookupError::operation)
                            })
                            .recv()
                            .await
                            .map_err(LookupError::operation)??
                    }
                };
                Ok::<_, LookupError>((book, prepared.with_image_loader(Arc::new(ImageRequests(sender))), entry))
            }
            .await;
            let _ = this.update_in(cx, |popup, window, cx| {
                if popup.wikipedia_page.generation != generation {
                    return;
                }
                let result = (|| {
                    let (book, prepared, entry) = prepared?;
                    let config = match popup.wikipedia_page.current.as_ref() {
                        Some((_, reader)) => {
                            let reader = reader.read(cx);
                            reader.document.epub().document_config(window, reader.sidebar_visible(window), cx)
                        }
                        _ => crate::epub::state::renderer_initial_config(window, cx),
                    };
                    let prepared = prepared.resume(request.location.cfi.as_deref(), request.fragment.as_deref(), config).map_err(LookupError::operation)?;
                    let previous_uri = popup.wikipedia_page.current.as_ref().map(|(article, _)| article.url.clone());
                    let article = request.location.article.clone();
                    let id = hash_reader(&mut article.url.as_bytes()).map(BookId::from_initial_content).map_err(LookupError::operation)?;
                    let locator = BookLocator::new(*locator.library_id(), id);
                    let existing = popup.wikipedia_page.current.as_ref().map(|(_, reader)| reader.clone());
                    let (reader, previous) = if let Some(reader) = existing {
                        let previous = reader.update(cx, |reader, cx| reader.replace_document(locator, article.title.clone(), book, prepared, window, cx)).map_err(LookupError::operation)?;
                        (reader, Some(previous))
                    } else {
                        let close = cx.weak_entity();
                        let close_reader: crate::CloseReader = Rc::new(move |window, cx| {
                            let _ = close.update(cx, |popup, cx| popup.close_wikipedia_article(window, cx));
                        });
                        let renderer = html_view_gpui::HtmlView::create_from_preparation(prepared, window, cx).map_err(LookupError::operation)?;
                        let document = ReaderDocument::Epub(EpubDocument::new(&article.title, book, None, renderer, window, cx));
                        let reader = cx.new(|cx| {
                            ReaderView::new(
                                document,
                                locator,
                                article.title.clone(),
                                library,
                                close_reader,
                                #[cfg(feature = "kobo")]
                                None,
                                window,
                                cx,
                            )
                        });
                        popup.wikipedia_page._navigation = Some(cx.subscribe_in(&reader, window, |popup, _, event: &DocumentNavigation, window, cx| popup.handle_article_navigation(event, window, cx)));
                        (reader, None)
                    };
                    popup.wikipedia_page.history = request.history;
                    let availability = popup.wikipedia_page.history.availability();
                    reader.update(cx, |reader, cx| {
                        if reader.document.epub_mut().set_document_history(availability) {
                            cx.notify();
                        }
                    });
                    if let Some(entry) = entry {
                        popup.wikipedia_page.cache_article(entry);
                    }
                    if let Some((uri, previous)) = previous_uri.zip(previous)
                        && let Some(entry) = popup.wikipedia_page.cache.iter_mut().find(|entry| entry.article.url == uri)
                    {
                        entry.prepared = Some(previous);
                    }
                    popup.wikipedia_page.stop_images();
                    popup.wikipedia_page.image_requests = Some(requests.clone());
                    for _ in 0..IMAGE_CONCURRENCY {
                        let requests = requests.clone();
                        let lookups = super::super::client(cx);
                        let article_uri = article.url.clone();
                        popup.wikipedia_page._image_workers.push(cx.spawn(async move |this, cx| {
                            while let Ok(mut request) = requests.recv().await {
                                let bytes = load_image_bytes_async(&ArticleImages, &request.source, |uri| {
                                    let lookups = lookups.clone();
                                    let article_uri = article_uri.clone();
                                    let this = this.clone();
                                    let mut cx = cx.clone();
                                    async move {
                                        let cached = this.update(&mut cx, |popup, _| popup.wikipedia_page.cache.iter().find(|entry| entry.article.url == article_uri).and_then(|entry| entry.images.get(&uri)).cloned()).ok().flatten();
                                        if let Some(bytes) = cached {
                                            return Ok(bytes.to_vec());
                                        }
                                        let bytes = lookups.wikipedia_image(uri.clone()).await.map_err(io::Error::other)?;
                                        let bytes: Arc<[u8]> = bytes.into();
                                        let _ = this.update(&mut cx, |popup, _| {
                                            if let Some(entry) = popup.wikipedia_page.cache.iter_mut().find(|entry| entry.article.url == article_uri) {
                                                entry.images.insert(uri, bytes.clone());
                                            }
                                        });
                                        Ok(bytes.to_vec())
                                    }
                                })
                                .await;
                                request.finish(bytes);
                            }
                        }));
                    }
                    popup.wikipedia_page.current = Some((article, reader));
                    Ok::<_, LookupError>(())
                })();
                popup.wikipedia_page.request = None;
                popup.wikipedia_page.error = result.inspect_err(|error| log::warn!("could not open Wikipedia article: {error}")).err();
                cx.notify();
            });
        }));
        cx.notify();
    }
}

/// Only article views belong in the reader; website actions keep their browser UI.
pub(crate) fn article_link(href: &str) -> Option<(WikipediaArticle, Option<String>)> {
    let url = Url::parse(href).ok()?;
    if !matches!(url.scheme(), "https" | "http") || url.port().is_some() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?.strip_suffix(".wikipedia.org")?;
    let language = host.strip_suffix(".m").unwrap_or(host);
    if language == "www" || language.contains('.') {
        return None;
    }
    let language = parse_language_tag(language).filter(|tag| tag.primary_language() == language)?;
    if url.query_pairs().any(|(key, value)| key == "action" && value != "view" || matches!(key.as_ref(), "oldid" | "diff" | "curid" | "veaction")) {
        return None;
    }
    let title = if let Some(title) = url.path().strip_prefix("/wiki/") {
        percent_decode_str(title).decode_utf8().ok()?.into_owned()
    } else if url.path() == "/w/index.php" {
        url.query_pairs().find(|(key, _)| key == "title")?.1.into_owned()
    } else {
        return None;
    };
    let title = title.replace('_', " ");
    if title.trim().is_empty() || title.chars().count() > 255 || title.chars().any(char::is_control) || title.starts_with("Special:") {
        return None;
    }
    let mut canonical = Url::parse(&format!("https://{}.wikipedia.org/wiki/", language.primary_language())).ok()?;
    canonical.path_segments_mut().ok()?.pop_if_empty().push(&title.replace(' ', "_"));
    let fragment = url.fragment().map(|fragment| format!("#{fragment}"));
    Some((WikipediaArticle { title, extract: String::new(), url: canonical.into(), language }, fragment))
}

fn article_source(mut html: String) -> ParsedDocumentSource {
    // Load shared defaults before article-specific inline styles, without changing the doctype.
    let head = html.find("<head").and_then(|start| html[start..].find('>').map(|end| start + end + 1)).unwrap_or(0);
    html.insert_str(head, &format!(r#"<link rel="stylesheet" href="{ARTICLE_STYLESHEET}">"#));
    ParsedDocumentSource::html(html)
}

async fn load_article(article: &WikipediaArticle, lookups: LookupClient, executor: BackgroundExecutor) -> Result<(CachedArticle, ParsedDocumentSource), LookupError> {
    let mut html = lookups.wikipedia_html(article.title.clone(), article.language.clone()).await?;
    // Share the bundled defaults and their compilation across article loads.
    html.push_str(concat!("<style>", include_str!("wikipedia.css"), "</style>"));
    let uri = article.url.clone();
    let requested_article = article.clone();
    let (html, source, canonical, toc, rtl) = executor
        .spawn(async move {
            let source = article_source(html.clone());
            let document = source.document();
            // Redirected articles link to their canonical title, not the requested alias.
            let canonical = document
                .node_ids()
                .filter_map(|node| document.try_element_ref(node))
                .filter(|element| element.tag().eq_ignore_ascii_case("link"))
                .filter(|element| element.attr("rel").is_some_and(|rel| rel.split_ascii_whitespace().any(|rel| matches!(rel, "canonical" | "dc:isVersionOf"))))
                .find_map(|element| article_link(&resolve(&uri, element.attr("href")?)).map(|(article, _)| article))
                .unwrap_or(requested_article);
            let uri = &canonical.url;
            let toc = article_toc(document, uri);
            let rtl = document.node_ids().filter_map(|node| document.try_element_ref(node)).any(|element| matches!(element.tag(), "html" | "body") && element.attr("dir").is_some_and(|dir| dir.eq_ignore_ascii_case("rtl")));
            (html, source, canonical, toc, rtl)
        })
        .await;
    let uri = canonical.url.clone();
    let weight = html.len() as u64;
    let resources = ArticleResources { document: uri.clone(), language: canonical.language.to_string(), html: html.into_bytes().into(), rtl };
    let book = Arc::new(BookSource::from_document(Arc::new(resources), uri, toc, weight));
    let aliases = (canonical.url != article.url).then(|| article.url.clone()).into_iter().collect();
    Ok((CachedArticle { article: canonical, book, aliases, images: BTreeMap::new(), prepared: None }, source))
}

fn article_toc(document: &Document, base: &str) -> Vec<BookTocEntry> {
    fn text(document: &Document, node: html_dom::DomNodeId, output: &mut String) {
        match document.node_ref(node) {
            NodeRef::Text(value) => output.push_str(value.text()),
            NodeRef::Element(element) => {
                if !element.attr("class").is_some_and(|classes| classes.split_ascii_whitespace().any(|class| class == "mw-editsection")) {
                    element.children().for_each(|child| text(document, child, output));
                }
            }
        }
    }
    let mut pending = document.dom_root().into_iter().collect::<Vec<_>>();
    let headings = std::iter::from_fn(|| {
        let node = pending.pop()?;
        if let Some(element) = document.try_element_ref(node) {
            pending.extend(element.children().rev());
        }
        Some(node)
    })
    .filter_map(|node| {
        let element = document.try_element_ref(node)?;
        if !matches!(element.tag(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
            return None;
        }
        let anchor = element.attr("id").or_else(|| element.children().find_map(|child| document.try_element_ref(child)?.attr("id")))?;
        let mut title = String::new();
        text(document, node, &mut title);
        let title = title.trim().to_owned();
        if title.is_empty() {
            return None;
        }
        Some((element.tag().as_bytes()[1] - b'0', BookTocEntry { title, target: (format!("{base}#{anchor}")).into(), children: Vec::new() }))
    });
    fn finish_heading(stack: &mut Vec<(u8, BookTocEntry)>, roots: &mut Vec<BookTocEntry>) {
        let Some((_, entry)) = stack.pop() else { return };
        if let Some((_, parent)) = stack.last_mut() {
            parent.children.push(entry);
        } else {
            roots.push(entry);
        }
    }
    let mut roots = Vec::new();
    let mut stack = Vec::new();
    for (level, entry) in headings {
        // The nearest preceding lower-level heading is the parent, even if
        // the article skips levels (for example, h2 followed by h4).
        while stack.last().is_some_and(|(parent_level, _)| *parent_level >= level) {
            finish_heading(&mut stack, &mut roots);
        }
        stack.push((level, entry));
    }
    while !stack.is_empty() {
        finish_heading(&mut stack, &mut roots);
    }
    roots
}

struct ImageRequest {
    source: ImageSource,
    complete: Option<ImageLoadCompletion>,
}

impl ImageRequest {
    fn finish(&mut self, result: io::Result<Vec<u8>>) {
        if let Some(complete) = self.complete.take() {
            complete(result);
        }
    }
}

impl Drop for ImageRequest {
    fn drop(&mut self) {
        if self.complete.is_some() {
            self.finish(Err(io::Error::new(io::ErrorKind::Interrupted, "article closed")));
        }
    }
}

struct ImageRequests(async_channel::Sender<ImageRequest>);

impl ImageLoader for ImageRequests {
    fn load(&self, source: ImageSource, complete: ImageLoadCompletion) {
        let _ = self.0.try_send(ImageRequest { source, complete: Some(complete) });
    }
}

struct ArticleResources {
    document: String,
    language: String,
    html: Arc<[u8]>,
    rtl: bool,
}

fn resolve(base: &str, href: &str) -> String {
    Url::parse(base).and_then(|base| base.join(href)).map_or_else(|_| href.to_owned(), |url| url.into())
}

impl ResourceProvider for ArticleResources {
    fn read_bytes(&self, uri: &str) -> io::Result<Vec<u8>> {
        match uri {
            ARTICLE_STYLESHEET => Ok(if self.rtl { include_bytes!("wikipedia/upstream-rtl.css").as_slice() } else { include_bytes!("wikipedia/upstream-ltr.css").as_slice() }.to_vec()),
            uri if uri == self.document => Ok(self.html.to_vec()),
            _ => Err(io::Error::new(io::ErrorKind::NotFound, "article resource unavailable")),
        }
    }
    fn metadata(&self, uri: &str) -> io::Result<ResourceMetadata> {
        let media_type = if uri == self.document {
            Some("text/html")
        } else if uri == ARTICLE_STYLESHEET {
            Some("text/css")
        } else {
            None
        };
        Ok(ResourceMetadata { media_type: media_type.map(str::to_owned), charset: None })
    }
    fn primary_language(&self) -> Option<String> {
        Some(self.language.clone())
    }
    fn exists(&self, uri: &str) -> bool {
        uri == self.document || uri == ARTICLE_STYLESHEET
    }
    fn resolve(&self, base: &str, href: &str) -> String {
        resolve(base, href)
    }
    fn list_html_candidates(&self, _: &str) -> io::Result<Vec<String>> {
        Ok(vec![self.document.clone()])
    }
}

struct ArticleImages;

impl ImageResourceContext for ArticleImages {
    fn resolve(&self, base: &str, href: &str) -> String {
        resolve(base, href)
    }
    fn metadata(&self, _: &str) -> io::Result<ResourceMetadata> {
        Ok(ResourceMetadata::default())
    }
}
