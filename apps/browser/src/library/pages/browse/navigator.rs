//! Where a browse page is and what it lists there: the location, the sort and
//! filter choices, the installed listing, and the request that replaces it.
//! The page's views read it and redraw when it loads; none of them load
//! anything themselves.

use ui_text::text;

use ui_components::user_facing_error;

use gpui::{Context, EventEmitter, SharedString, Subscription, Task};
use library_backend::LibraryBrowseData;
use library_database::DatabaseError;
use library_model::{BrowseBookSort, BrowseLocation, BrowsePathSegment, LibraryBrowseQuery, NotebookQuery, NotebookSort};
use std::rc::Rc;
#[cfg(all(feature = "graph", not(feature = "kobo")))]
use {library_model::BrowseHierarchy, std::sync::Arc};

use super::controls::{BrowseOptions, BrowseOptionsEvent};
use super::listing::{BrowseDestination, BrowseItem, BrowseKind, BrowseListing, chip_id};
use crate::library::services::{LibraryAnnotationsChanged, LibraryContentsChanged, LibraryContext};
use ui_components::browse_profile::Stage;

/// A listing was installed.
pub(in crate::library::pages) struct Loaded {
    /// The location the page was on before, when this load moved it.
    pub(super) left: Option<BrowseLocation>,
    /// Whether this load refreshed the same contents rather than replacing them.
    pub(in crate::library::pages) refresh: bool,
}

#[cfg(all(feature = "graph", not(feature = "kobo")))]
#[derive(Default)]
pub(super) struct GraphInputsChanged {
    pub(super) hierarchy_changed: bool,
    pub(super) query_changed: bool,
    pub(super) root_changed: bool,
}

#[derive(Default)]
enum BrowseLoad {
    #[default]
    Idle,
    Loading {
        _task: Task<()>,
    },
    Failed {
        message: SharedString,
    },
}

impl BrowseLoad {
    fn busy(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }
}

pub(in crate::library::pages) struct BrowseNavigator {
    ui: LibraryContext,
    pub(in crate::library::pages) kind: BrowseKind,
    pub(super) destination: BrowseDestination,
    pub(in crate::library::pages) listing: BrowseListing,
    pub(super) options: BrowseOptions,
    /// Graph search filters the hierarchy locally, leaving its book panel unfiltered.
    search_graph: bool,
    load: BrowseLoad,
    /// Infer and save initial catalog languages only when no preference is stored.
    catalog_languages_pending: bool,
    refresh_pending: bool,
    #[cfg(all(feature = "graph", not(feature = "kobo")))]
    pub(super) hierarchy: Option<Result<Arc<BrowseHierarchy>, SharedString>>,
    #[cfg(all(feature = "graph", not(feature = "kobo")))]
    hierarchy_query: Option<LibraryBrowseQuery>,
    #[cfg(all(feature = "graph", not(feature = "kobo")))]
    pub(super) hierarchy_request: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Loaded> for BrowseNavigator {}
#[cfg(all(feature = "graph", not(feature = "kobo")))]
impl EventEmitter<GraphInputsChanged> for BrowseNavigator {}

impl BrowseNavigator {
    pub(in crate::library::pages) fn error(&self) -> Option<&SharedString> {
        match &self.load {
            BrowseLoad::Failed { message, .. } => Some(message),
            _ => None,
        }
    }

    pub(in crate::library::pages) fn is_loading(&self) -> bool {
        matches!(self.load, BrowseLoad::Loading { .. }) || self.refresh_pending
    }

    pub(in crate::library::pages) fn library(&self) -> &LibraryContext {
        &self.ui
    }

    pub(super) fn library_id(&self) -> uuid::Uuid {
        *self.ui.backend().id()
    }

    /// Folder controls act on the filters of the displayed response, including
    /// while a replacement query is loading. Search matches folder names here.
    pub(super) fn child_query(&self, location: BrowseLocation) -> LibraryBrowseQuery {
        let mut query = self.listing.installed_query.clone().unwrap_or_else(|| self.options.backend_query(location, false));
        query.location = location;
        query.search.clear();
        query
    }

    /// Keep one hierarchy snapshot for the installed browse filters. Page
    /// navigation reuses it; a changed query or refreshed listing invalidates it.
    #[cfg(all(feature = "graph", not(feature = "kobo")))]
    fn invalidate_hierarchy(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let query = self.child_query(self.root());
        let query_changed = self.hierarchy_query.as_ref() != Some(&query);
        let root_changed = self.hierarchy_query.as_ref().is_some_and(|previous| previous.location != query.location);
        let hierarchy_changed = query_changed || refresh;
        if hierarchy_changed {
            self.hierarchy_query = Some(query);
            self.hierarchy = None;
            self.hierarchy_request = None;
        }
        cx.emit(GraphInputsChanged { hierarchy_changed, query_changed, root_changed });
    }

    /// Fetch lazily when the graph is shown. Expansion reuses this snapshot;
    /// explicit retry clears a cached failure without discarding successful data.
    #[cfg(all(feature = "graph", not(feature = "kobo")))]
    pub(super) fn load_hierarchy(&mut self, retry: bool, cx: &mut Context<Self>) {
        if retry && self.hierarchy.as_ref().is_some_and(Result::is_err) {
            self.hierarchy = None;
        }
        if self.hierarchy.is_some() || self.hierarchy_request.is_some() {
            return;
        }
        let Some(query) = self.hierarchy_query.clone() else { return };
        let library = self.ui.backend().clone();
        self.hierarchy_request = Some(cx.spawn(async move |navigator, cx| {
            let result = library.browse_hierarchy(query.clone()).await;
            let _ = navigator.update(cx, |navigator, cx| {
                if navigator.hierarchy_query.as_ref() != Some(&query) {
                    return;
                }
                navigator.hierarchy_request = None;
                navigator.hierarchy = Some(result.map(Arc::new).map_err(|error| {
                    log::warn!("Could not load graph hierarchy: {error}");
                    user_facing_error(&error, text!(browse::could_not_load_this_page_please_try_again)).into()
                }));
                cx.emit(GraphInputsChanged { hierarchy_changed: true, ..Default::default() });
                cx.notify();
            });
        }));
    }

    /// A displayed section belongs to the installed response, even while a
    /// different filter or sort is still being loaded in the background.
    pub(in crate::library::pages) fn notebook(ui: LibraryContext, text: bool, cx: &mut Context<Self>) -> Self {
        let kind = if text { BrowseKind::TextSearch } else { BrowseKind::Notebook };
        let listing = BrowseListing::new(ui.clone(), kind, Rc::new(|_, _, _| {}));
        Self::new(ui, kind, listing, cx)
    }

    pub(in crate::library::pages) fn notebook_query(&self) -> NotebookQuery {
        NotebookQuery { search: self.options.search.clone(), formats: self.options.formats.clone(), sort: if self.options.book_sort == BrowseBookSort::Alphabetical { NotebookSort::BookName } else { NotebookSort::Recent } }
    }

    pub(in crate::library::pages) fn set_notebook_query(&mut self, query: NotebookQuery, cx: &mut Context<Self>) {
        self.options.search = query.search;
        self.options.formats = query.formats;
        self.options.book_sort = if query.sort == NotebookSort::BookName { BrowseBookSort::Alphabetical } else { BrowseBookSort::DefaultOrder };
        self.reload(cx);
    }

    pub(super) fn new(ui: LibraryContext, kind: BrowseKind, listing: BrowseListing, cx: &mut Context<Self>) -> Self {
        let mut options = BrowseOptions::for_controls(&listing.controls);
        // The catalog opens grouped as it was last left.
        options.by_author = kind == BrowseKind::Catalog && crate::preferences::current_catalog_grouping(cx) == app_preferences::CatalogGrouping::Author;
        let stored_languages = crate::preferences::current_catalog_languages(cx);
        let catalog_languages_pending = kind == BrowseKind::Catalog && stored_languages.is_none();
        if kind == BrowseKind::Catalog {
            if let Some(languages) = stored_languages {
                options.languages = languages;
            }
        }
        let updates = ui.updates();
        let subscriptions = vec![
            cx.subscribe(&updates, |navigator, _, _: &LibraryContentsChanged, cx| navigator.invalidate(cx)),
            cx.subscribe(&updates, |navigator, _, _: &LibraryAnnotationsChanged, cx| {
                if navigator.kind == BrowseKind::Notebook {
                    navigator.invalidate(cx);
                }
            }),
        ];
        let root = if options.by_author { BrowseLocation::CatalogAuthor(None) } else { kind.root_location() };
        #[cfg(all(feature = "graph", not(feature = "kobo")))]
        let search_graph = kind.supports_graph() && !options.by_author && crate::preferences::current_graph_view(cx);
        #[cfg(not(all(feature = "graph", not(feature = "kobo"))))]
        let search_graph = false;
        let mut navigator = Self {
            ui,
            kind,
            destination: BrowseDestination::from_path(root, Vec::new()),
            listing,
            options,
            search_graph,
            load: BrowseLoad::Idle,
            catalog_languages_pending,
            refresh_pending: false,
            #[cfg(all(feature = "graph", not(feature = "kobo")))]
            hierarchy: None,
            #[cfg(all(feature = "graph", not(feature = "kobo")))]
            hierarchy_query: None,
            #[cfg(all(feature = "graph", not(feature = "kobo")))]
            hierarchy_request: None,
            _subscriptions: subscriptions,
        };
        navigator.reload(cx);
        navigator
    }

    pub(in crate::library::pages) fn reload(&mut self, cx: &mut Context<Self>) {
        self.load(self.destination.clone(), false, cx);
    }

    /// Refreshes the current page after library changes while keeping the
    /// already-visible book cards painted until the new contents arrive.
    pub(in crate::library::pages) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load(self.destination.clone(), true, cx);
    }

    /// Hidden cached pages retain one invalidation instead of issuing queries
    /// for every scan batch or completed download. The displayed page consumes
    /// it from render, after any request already in flight has finished.
    pub(in crate::library::pages) fn invalidate(&mut self, cx: &mut Context<Self>) {
        if !self.refresh_pending {
            self.refresh_pending = true;
            cx.notify();
        }
    }

    pub(in crate::library::pages) fn refresh_if_needed(&mut self, cx: &mut Context<Self>) {
        if self.refresh_pending && !self.load.busy() {
            self.refresh(cx);
        }
    }

    pub(super) fn open_path(&mut self, path: Vec<BrowsePathSegment>, cx: &mut Context<Self>) {
        self.load(BrowseDestination::from_path(self.root(), path), false, cx);
    }

    /// Where the page's empty path leads: the catalog shown by author has
    /// its author index there instead of its subjects.
    pub(super) fn root(&self) -> BrowseLocation {
        if self.options.by_author { BrowseLocation::CatalogAuthor(None) } else { self.kind.root_location() }
    }

    /// Searches for `query`, or drops the search for an empty one.
    pub(in crate::library::pages) fn search(&mut self, query: String, cx: &mut Context<Self>) {
        if self.options.search == query {
            return;
        }
        self.options.search = query;
        if self.search_graph {
            #[cfg(all(feature = "graph", not(feature = "kobo")))]
            cx.emit(GraphInputsChanged::default());
            cx.notify();
        } else {
            self.reload(cx);
        }
    }

    #[cfg(all(feature = "graph", not(feature = "kobo")))]
    pub(super) fn graph_search(&self) -> &str {
        if self.search_graph { &self.options.search } else { "" }
    }

    /// A view switch changes what the shared search field filters.
    #[cfg(all(feature = "graph", not(feature = "kobo")))]
    pub(super) fn set_graph_search(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.search_graph == enabled {
            return;
        }
        self.search_graph = enabled;
        if !self.options.search.is_empty() {
            self.reload(cx);
        }
        cx.emit(GraphInputsChanged::default());
        cx.notify();
    }

    pub(super) fn select_option(&mut self, event: BrowseOptionsEvent, cx: &mut Context<Self>) {
        if self.options.apply(event.clone(), &self.listing.controls) {
            if self.kind == BrowseKind::Catalog {
                if matches!(&event, BrowseOptionsEvent::ToggleLanguage(_)) {
                    self.catalog_languages_pending = false;
                    crate::preferences::save_catalog_languages(Some(self.options.languages.clone()), cx);
                }
            }
            // A grouping is another root, not a filter of this page, and the
            // catalog opens with it next time.
            if let BrowseOptionsEvent::ShowByAuthor(by_author) = event {
                crate::preferences::save_catalog_grouping(if by_author { app_preferences::CatalogGrouping::Author } else { app_preferences::CatalogGrouping::Subject }, cx);
                #[cfg(all(feature = "graph", not(feature = "kobo")))]
                {
                    self.search_graph = !by_author && crate::preferences::current_graph_view(cx);
                }
                self.open_path(Vec::new(), cx);
            } else {
                self.reload(cx);
            }
        }
    }

    /// The trail to the child `child_id`: under the current path, through its
    /// group where the group is a real folder. The backend supplies the full
    /// displayed breadcrumb trail after the destination loads.
    pub(super) fn child_path(&self, child_id: BrowseLocation) -> Option<Vec<BrowsePathSegment>> {
        let item = self.listing.item(&chip_id(child_id))?;
        let child = item.child()?;
        let mut path = self.destination.path.clone();
        if let BrowseItem::Child { parent: Some(parent), .. } = &item
            && Some(*parent) != self.destination.location.folder()
        {
            let parent = self.listing.child(BrowseLocation::Folder(*parent))?;
            path.push(BrowsePathSegment { id: parent.id, name: parent.name.clone() });
        }
        path.push(BrowsePathSegment { id: child.id, name: child.name.clone() });
        Some(path)
    }

    /// Starts a load in place of any still running; the installed frame
    /// remains painted.
    fn load(&mut self, destination: BrowseDestination, refresh: bool, cx: &mut Context<Self>) {
        self.refresh_pending = false;
        let location = destination.location;
        let mut query = self.options.backend_query(location, !self.search_graph);
        if matches!(self.kind, BrowseKind::Notebook | BrowseKind::TextSearch) {
            let sort = self.notebook_query().sort;
            query.location = if self.kind == BrowseKind::TextSearch { BrowseLocation::TextSearch(sort) } else { BrowseLocation::Notebook(sort) };
        }
        #[cfg(target_os = "android")]
        log::info!("Browse request: location={} formats={:?} languages={:?} search_length={}", location, query.file_types, query.languages, query.search.len());
        // Navigation keeps the current frame painted until the next one is
        // ready. A browse query is a local read that returns inside a frame,
        // so covering the grid in the meantime only ever produced a flash —
        // one that appeared going back up the tree and not going down it, for
        // the same query against the same database.
        let ui = self.ui.clone();
        let infer_languages = self.catalog_languages_pending && matches!(location, BrowseLocation::Catalog(_) | BrowseLocation::CatalogAuthor(_));
        let system_languages = if infer_languages { sys_locale::get_locales().collect::<Vec<_>>() } else { Vec::new() };
        // Replacing the task cancels any previous query.
        self.load = BrowseLoad::Loading {
            _task: cx.spawn(async move |navigator, cx| {
                let request_stage = Stage::new("initial browse request including transport");
                let result = if matches!(query.location, BrowseLocation::TextSearch(_)) && query.search.trim().chars().take(3).count() < 3 { Ok(LibraryBrowseData::default()) } else { ui.backend().browse(query.clone()).await };
                drop(request_stage);
                let library_languages = if infer_languages && result.is_ok() {
                    ui.backend().library_language_counts().await.unwrap_or_else(|error| {
                        log::warn!("could not infer catalog languages from the library: {error}");
                        Vec::new()
                    })
                } else {
                    Vec::new()
                };
                let _ = navigator.update(cx, |navigator, cx| {
                    if infer_languages && navigator.catalog_languages_pending {
                        if let Ok(data) = &result {
                            // Another window may already have saved a choice while
                            // this request was in flight. Keep that choice too.
                            let stored = crate::preferences::current_catalog_languages(cx);
                            let needs_save = stored.is_none();
                            navigator.options.languages = super::languages::initial_selection(stored, &system_languages, &library_languages, &data.language_counts);
                            navigator.catalog_languages_pending = false;
                            if needs_save {
                                crate::preferences::save_catalog_languages(Some(navigator.options.languages.clone()), cx);
                            }
                            navigator.load(destination, refresh, cx);
                            return;
                        }
                    }
                    navigator.finish_request(destination, refresh, query, result, cx);
                });
            }),
        };
    }

    fn finish_request(&mut self, mut destination: BrowseDestination, refresh: bool, query: LibraryBrowseQuery, result: Result<LibraryBrowseData, DatabaseError>, cx: &mut Context<Self>) {
        let refresh = refresh && self.listing.installed_query.as_ref() == Some(&query);
        self.load = BrowseLoad::Idle;
        match result {
            Ok(data) => {
                // A matching revision covers later pages too. Without one,
                // identical first-page rows cannot establish their freshness.
                if refresh && !self.listing.result_revision.is_empty() && self.listing.result_revision == data.revision {
                    cx.notify();
                    return;
                }
                let left = (self.destination.location != destination.location).then_some(self.destination.location);
                let path = {
                    let _stage = Stage::new("initial browse UI installation");
                    self.listing.install(data, query)
                };
                destination.path = path;
                self.destination = destination;
                #[cfg(target_os = "android")]
                log::info!("Browse loaded: location={} children={} books={}", self.destination.location, self.listing.child_count(), self.listing.book_count());
                #[cfg(all(feature = "graph", not(feature = "kobo")))]
                self.invalidate_hierarchy(refresh, cx);
                cx.emit(Loaded { left, refresh });
            }
            Err(error) => {
                log::warn!("Browse failed for {}: {}", destination.location, error);
                self.load = BrowseLoad::Failed { message: user_facing_error(&error, text!(browse::could_not_load_this_page_please_try_again)).into() };
            }
        }
        cx.notify();
    }
}
