use ui_text::text;

use crate::library::operations::BookCommands;
use crate::library::services::{FolderPlacement, LibraryContext};
use app_preferences::CoverText;
use library_backend::{DownloadState, LibraryError, ThumbnailResolution};
use std::future::Future;
use std::mem::discriminant;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use web_time::Instant;

/// Long enough to read as a settle rather than a flash, short enough that a
/// fast-filling grid does not feel sluggish.
const COVER_FADE_DURATION: Duration = Duration::from_millis(180);

use gpui::prelude::*;
use gpui::{AnyElement, App, AppContext, AvailableSpace, Context, Entity, IntoElement, Pixels, Point, Render, StyleRefinement, Subscription, Window, canvas, point, px, size};
use library_model::{BookCardRow, BookSource, CardKey, FINISHED_PROGRESS_THRESHOLD};
use ui_components as components;

use content_address::BookId;
use library_model::DirId;

use super::CoverLoad;
use super::covers::{BrowseCovers, CoverState};
use super::{CoversEvicted, LoadedCover, cover_aspect_ratio, generated_cover_variant, load_cover_image};
use gpui_image_eviction::track_image;
use ui_components::browse_profile::Stage;
use uuid::Uuid;

mod cache_scope;
use cache_scope::CacheScope;

/// Folder operations a card asks its containing page to perform.
pub(crate) enum BookCardEvent {
    /// Choose a destination for these books. A folder listing supplies their
    /// source; a flat listing lets the backend resolve each source.
    Place(Vec<BookId>, Option<DirId>, FolderPlacement),
    /// Take the book out of the folder it is listed in.
    Remove(content_address::BookId, DirId),
}

pub(crate) type BookCardEvents = Rc<dyn Fn(BookCardEvent, &mut Window, &mut gpui::App)>;

pub(crate) use components::{BookCardInteraction, BookCardPresentation};

pub(crate) type BookCardFrame = Rc<dyn Fn(AnyElement, &App) -> AnyElement>;

pub(crate) struct BookCardElement {
    card: Entity<BookCardView>,
    presentation: BookCardPresentation,
    interaction: BookCardInteraction,
    pub(crate) frame: Option<BookCardFrame>,
    _subscription: Subscription,
}

impl Render for BookCardElement {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.card.update(cx, |card, cx| card.render_card(self.presentation, self.interaction, false, self.frame.clone(), window, cx))
    }
}

pub(crate) struct BookCardView {
    book: BookCardRow,
    /// When the artwork arrived, which is what the fade is computed from.
    ///
    /// A timestamp rather than an element animation: the paginator repaints its
    /// children on every cursor move, and an animation keyed to an element
    /// restarts each time that element is rebuilt — which is what made covers
    /// flash. Deriving opacity from *when the cover loaded* is unaffected by how
    /// often the card is drawn.
    cover_loaded_at: Option<Instant>,
    cover: CoverState,
    cover_load: CoverLoad,
    ui: LibraryContext,
    events: BookCardEvents,
    /// Whether the page offers the folder commands: copying, moving and
    /// removing the book from the folder it is listed in.
    folder_commands: bool,
    copy_from_library: bool,
    cover_updates: Option<Subscription>,
    _download_updates: Option<Subscription>,
    _catalog_updates: Subscription,
    /// Repaints the card when the "cover text" setting changes, so an
    /// already-visible card hides or shows its title without waiting for
    /// some unrelated event to trigger a redraw.
    _cover_text_updates: Subscription,
    /// Starts over when "generated covers only" changes: switching it on
    /// drops the art, switching it off loads it.
    _generated_covers_updates: Subscription,
    _cover_evictions: Subscription,
}

impl BookCardView {
    fn commands(&self) -> BookCommands {
        BookCommands { ui: self.ui.clone(), events: self.events.clone(), folder_commands: self.folder_commands, copy_from_library: self.copy_from_library }
    }

    pub(crate) fn thumbnail_resolution(window: &Window) -> ThumbnailResolution {
        let logical_width = gpui::px(components::BOOK_CARD_CONTENT_WIDTH);
        let physical_width = f32::from(logical_width) * window.scale_factor();
        if physical_width <= ThumbnailResolution::Browse.width() as f32 { ThumbnailResolution::Browse } else { ThumbnailResolution::CardHighDensity }
    }

    /// A card in a browse grid, which is what gives it somewhere to navigate to.
    pub(crate) fn create_in_grid(row: BookCardRow, ui: LibraryContext, events: BookCardEvents, folder_commands: bool, copy_from_library: bool, cx: &mut impl AppContext) -> Entity<Self> {
        cx.new(|cx| Self::new(row, ui, events, folder_commands, copy_from_library, cx))
    }

    fn new(row: BookCardRow, ui: LibraryContext, events: BookCardEvents, folder_commands: bool, copy_from_library: bool, cx: &mut Context<Self>) -> Self {
        // A book without a file has no thumbnail to wait for.
        let cover_updates = row.book_id().map(|book_id| ui.subscribe_cover(book_id, cx, Self::thumbnail_available));
        // Only library books have a download state; catalog books are added.
        if let Some(book_id) = row.library_file() {
            ui.updates().update(cx, |updates, _| updates.track_download(book_id, row.downloaded));
        }
        let download_updates = Self::subscribe_to_download_updates(&ui, row.library_file(), cx);
        let cover_text_updates = cx.observe_global::<crate::preferences::CoverTextSetting>(|_, cx| cx.notify());
        let generated_covers_updates = cx.observe_global::<crate::preferences::GeneratedCoversOnly>(|card: &mut Self, cx| {
            card.cover_load.task.take();
            card.cover = CoverState::Pending;
            cx.notify();
        });
        let cover_evictions = cx.observe_global::<CoversEvicted>(|card: &mut Self, cx| {
            if !card.cover_load.evict_if_hidden() {
                return;
            }
            card.cover = CoverState::Pending;
            cx.notify();
        });
        let catalog_updates = cx.subscribe(&ui.updates(), |_, _, _: &crate::library::services::LibraryFileActionsChanged, cx| cx.notify());
        let cached = cx.default_global::<BrowseCovers>().get(&(*ui.backend().id(), row.key()));
        Self {
            book: row,
            cover_loaded_at: cached.as_ref().map(|_| Instant::now() - COVER_FADE_DURATION),
            cover: cached.map_or(CoverState::Pending, |(image, resolution)| CoverState::Loaded(Arc::downgrade(&image), resolution)),
            cover_load: CoverLoad::default(),
            ui,
            events,
            folder_commands,
            copy_from_library,
            cover_updates,
            _download_updates: download_updates,
            _catalog_updates: catalog_updates,
            _cover_text_updates: cover_text_updates,
            _generated_covers_updates: generated_covers_updates,
            _cover_evictions: cover_evictions,
        }
    }

    /// The book's file, when it has one.
    pub(crate) fn book_id(&self) -> Option<BookId> {
        self.book.book_id()
    }

    pub(crate) fn can_copy(&self) -> bool {
        matches!(self.book.source, BookSource::Library { .. })
    }

    pub(crate) fn can_drag(&self) -> bool {
        self.can_copy() && !self.ui.files_busy()
    }

    /// The card's identity in a listing.
    pub(crate) fn key(&self) -> library_model::CardKey {
        self.book.key()
    }

    /// The concrete placement represented by a folder card.
    pub(crate) fn source_directory(&self) -> Option<DirId> {
        self.book.source_directory
    }

    /// Each placement has a cache and interaction state of its own, even when
    /// the same book appears in both a section and the graph's cover rail.
    pub(crate) fn presentation(card: Entity<Self>, presentation: BookCardPresentation, cx: &mut App) -> Entity<BookCardElement> {
        cx.new(|cx| {
            let subscription = cx.observe(&card, |_, _, cx| cx.notify());
            BookCardElement { card, presentation, interaction: BookCardInteraction::default(), frame: None, _subscription: subscription }
        })
    }

    pub(crate) fn present(view: Entity<BookCardElement>, interaction: BookCardInteraction, window: &Window, cx: &mut App) -> impl IntoElement {
        view.update(cx, |view, _| view.interaction = interaction);
        // Interaction comes from the parent during layout, after GPUI has
        // collected this frame's dirty views. A changed element path busts
        // the cache in this frame without requesting another frame.
        let interaction_key = usize::from(interaction.focused) | (usize::from(interaction.selected) << 1) | (usize::from(interaction.marquee) << 2);
        // rem and display density can change while a cell keeps its bounds.
        let key = format!("card-presentation-{interaction_key}-{}-{}", f32::from(window.rem_size()).to_bits(), window.scale_factor().to_bits());
        CacheScope::new(key.into(), view.cached(StyleRefinement::default().size_full()).into_any_element())
    }

    pub(crate) fn preview(card: &Entity<Self>, presentation: BookCardPresentation, interaction: BookCardInteraction, window: &mut Window, cx: &mut App) -> gpui::AnyElement {
        card.update(cx, |card, cx| card.render_card(presentation, interaction, true, None, window, cx))
    }

    pub(crate) fn replace_row(&mut self, row: BookCardRow, cx: &mut Context<Self>) {
        debug_assert_eq!(self.book.key(), row.key());
        if self.book != row {
            self.book = row;
            cx.notify();
        }
    }

    fn subscribe_to_download_updates(ui: &LibraryContext, book_id: Option<BookId>, cx: &mut Context<Self>) -> Option<Subscription> {
        let book_id = book_id?;
        let mut previous = ui.updates().read(cx).download_state(book_id);
        Some(ui.subscribe_download(book_id, cx, move |_view, state, cx| {
            // A card draws the phase, not the percentage. Detail pages
            // still receive every progress event for their progress bar.
            let changed = previous.as_ref().is_none_or(|previous| discriminant(previous) != discriminant(state));
            previous = Some(state.clone());
            if changed {
                cx.notify();
            }
        }))
    }

    pub(crate) fn row(&self) -> &BookCardRow {
        &self.book
    }

    /// Open library books directly; catalog entries use their action overlay.
    pub(crate) fn activate(card: &Entity<Self>, position: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let (book, ui) = {
            let card = card.read(cx);
            (card.book.clone(), card.ui.clone())
        };
        if let Some(id) = book.library_file() {
            ui.open_book_at(id, book.title, None, cx);
        } else {
            Self::open_menu(card, position, window, cx);
        }
    }

    /// Recheck availability and release the popup before a command navigates.
    fn run_command(card: &Entity<Self>, command: &str, window: &mut Window, cx: &mut App) {
        let action = card.read_with(cx, |card, cx| card.commands().available_action(card.book.clone(), command, cx));
        if let Some(action) = action {
            let _ = card.read(cx).ui.context_menu().update(cx, |menu, cx| menu.dismiss_in(window, cx));
            action.run(window, cx);
        }
    }

    /// Pointer and keyboard menus share the library pane's host.
    pub(crate) fn open_menu(card: &Entity<Self>, position: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let card = card.read(cx);
        card.commands().show_menu(vec![card.book.clone()], position, window, cx);
    }
}

impl BookCardView {
    fn render_card(&mut self, presentation: BookCardPresentation, interaction: BookCardInteraction, preview: bool, frame: Option<BookCardFrame>, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        if !preview {
            self.cover_load.track(window);
            self.prepare(Self::thumbnail_resolution(window), cx);
        }
        let theme = components::browser_theme(cx);
        let grid_cover = presentation == BookCardPresentation::Grid;
        let cover_opacity = match self.cover_loaded_at {
            Some(_) if cfg!(feature = "kobo") || cx.reduce_motion() => 1.0,
            Some(loaded_at) => {
                let progress = loaded_at.elapsed().as_secs_f32() / COVER_FADE_DURATION.as_secs_f32();
                if progress < 1.0 {
                    window.request_animation_frame();
                }
                progress.clamp(0.0, 1.0)
            }
            None => 1.0,
        };
        let book = self.book.clone();
        let cover = self.cover.loaded();
        let key = book.key();
        let element_id = format!("book-card-{key}");
        let cover_id = format!("book-cover-{key}");

        let cover_text = crate::preferences::current_cover_text(cx);
        let open_target = cx.entity();
        let cover_ratio = match &cover {
            Some(cover) => cover_aspect_ratio(&cover),
            // A generated cover keeps its own shape, audiobook or not.
            None if book.format_category == library_model::LibraryFileTypeFilter::Audiobook && !matches!(self.cover, CoverState::Missing) => 1.0,
            None => components::BOOK_COVER_ASPECT_RATIO,
        };
        // A book not on this device says so on its cover, in the corner nothing
        // else uses, and the mark is the way to fetch it. A downloaded book
        // carries no mark: which state is the rarer one differs from device to
        // device, and marking only the one that needs acting on keeps a mostly
        // downloaded library quiet and a mostly remote one legible.
        let add_target = cx.entity();
        let download_badge = match book.source {
            // A catalog book's corner adds it, or marks that the library holds it.
            BookSource::Catalog { .. } | BookSource::ExternalCatalog { downloadable: true, .. } if self.ui.backend().catalog_book_held(book.source) => {
                Some(components::book_cover_in_library_badge(format!("book-in-library-{key}"), theme).tooltip(|window, cx| gpui_component::tooltip::Tooltip::new(text!(browse::in_your_library)).build(window, cx)).into_any_element())
            }
            // An external catalog book without a download has nothing to add.
            BookSource::ExternalCatalog { downloadable: false, .. } => None,
            BookSource::Catalog { .. } | BookSource::ExternalCatalog { downloadable: true, .. } => Some(
                components::book_cover_download_badge(format!("book-add-{key}"), self.ui.backend().catalog_import_pending(book.source, library_model::ROOT_DIR_ID), theme)
                    .aria_label(text!(browse::add_to_library)).tooltip(text!(browse::add_to_library))
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        Self::run_command(&add_target, "add", window, cx);
                    }).into_any_element(),
            ),
            BookSource::Library { book_id } => match self.ui.updates().read(cx).download_state(book_id).unwrap_or(DownloadState::Queued) {
                DownloadState::Downloaded => None,
                DownloadState::Queued => Some(components::book_cover_queued_badge(format!("book-download-{key}"), theme).into_any_element()),
                DownloadState::Downloading(_) => Some(components::book_cover_download_badge(format!("book-download-{key}"), true, theme).into_any_element()),
                // Provider libraries can also retain browser offline copies.
                DownloadState::NotDownloaded if cfg!(target_arch = "wasm32") => None,
                DownloadState::NotDownloaded => Some(
                    components::book_cover_download_badge(format!("book-download-{key}"), false, theme)
                        .tooltip(text!(browse::download_to_this_device))
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |card, _, _, cx| {
                            cx.stop_propagation();
                            card.ui.download_book(book_id, cx);
                        })).into_any_element(),
                ),
            },
        };
        let progress = (grid_cover || book.progress >= FINISHED_PROGRESS_THRESHOLD).then_some(book.progress);
        let cover_frame = match cover {
            Some(cover) => components::book_cover_with_image(cover, cover_ratio, cover_opacity, progress, theme),
            None => {
                let frame = if matches!(self.cover, CoverState::Missing) {
                    components::book_cover_with_generated_art(book.title.clone(), book.subtitle.as_deref(), &book.author, generated_cover_variant(key), theme)
                } else {
                    // Leave the slot empty until absence is confirmed.
                    components::book_cover_frame(theme, cover_ratio)
                };
                frame.children(progress.and_then(|progress| components::book_cover_progress(progress, theme)))
            }
        };
        let cover_frame = cover_frame
            .id(cover_id)
            .when(presentation == BookCardPresentation::Section, |frame| frame.flex_none())
            .on_click(move |event, window, cx| {
                if !interaction.marquee {
                    Self::activate(&open_target, event.position(), window, cx);
                }
            })
            // The cover's action — add, download, or the held mark — is on every
            // cover, including those in section cards and the graph.
            .children(download_badge)
            .when(book.format_category == library_model::LibraryFileTypeFilter::Audiobook, |frame| frame.child(components::book_cover_audiobook_length(book.audiobook_duration_ms, theme)));

        let context_menu_target = cx.entity();
        let long_press_target = context_menu_target.clone();
        let card = components::book_card(element_id, presentation, interaction, preview, theme)
            .on_aux_click(move |event, window, cx| {
                // A card inside a selection is not the subject of its own menu:
                // the page opens one over everything the band picked up.
                if event.is_secondary() && !interaction.selected {
                    Self::open_menu(&context_menu_target, window.mouse_position(), window, cx);
                    cx.stop_propagation();
                }
            })
            .on_long_press(move |_, window, cx| {
                if !interaction.selected {
                    Self::open_menu(&long_press_target, window.mouse_position(), window, cx);
                    cx.stop_propagation();
                }
            });

        let card = card.child(cover_frame);
        // No text block at all under "cover only", not an empty one: an empty
        // child would still hold the cover-to-text gap open under a cover that
        // has nothing under it. The download mark is on the cover, so it stays.
        // A drag preview draws the card alone.
        let card = match cover_text {
            CoverText::Always => canvas(
                move |bounds, window, cx| {
                    // Keep the cover at its existing grid position, with the
                    // unused title budget outside the painted, clickable card.
                    let padding = components::BOOK_CARD_PADDING - if presentation == BookCardPresentation::Section { 1.0 } else { 0.0 };
                    let content_width = (bounds.size.width - px(padding * 2.0)).max(px(1.0));
                    let title = components::book_card_intrinsic_title(book.title, book.subtitle.as_deref(), content_width, window, cx);
                    let reserved_height = content_width / cover_ratio + px(padding * 2.0 + components::BOOK_CARD_COVER_CONTENT_GAP) + window.rem_size() * components::BOOK_CARD_TITLE_HEIGHT_REM;
                    let card = card.child(title).into_any_element();
                    let mut card = if let Some(frame) = &frame { frame(card, cx) } else { card };
                    // Drag previews receive the painted bounds, without the
                    // grid's unused title budget above or below the card.
                    let top = if preview { bounds.top() } else { bounds.bottom() - reserved_height };
                    card.prepaint_as_root(point(bounds.left(), top), size(AvailableSpace::Definite(bounds.size.width), AvailableSpace::MaxContent), window, cx);
                    card
                },
                |_, mut card, window, cx| card.paint(window, cx),
            )
            .size_full()
            .into_any_element(),
            CoverText::CoverOnly => {
                let card = card.into_any_element();
                if let Some(frame) = &frame { frame(card, cx) } else { card }
            }
        };
        components::book_card_cell().child(card).into_any_element()
    }

    fn thumbnail_available(&mut self, cx: &mut Context<Self>) {
        if self.cover.loaded().is_some() {
            return;
        }
        // The worker has committed a thumbnail, so any in-flight or missing
        // result is stale.
        self.cover = CoverState::Pending;
        // A prior asynchronous lookup may still be about to report "missing".
        // Cancelling it ensures the next render starts a fresh read of the file
        // that the scanner has just committed.
        self.cover_load.task.take();
        cx.notify();
    }

    fn listen_for_thumbnail(&mut self, cx: &mut Context<Self>) {
        let Some(book_id) = self.book.book_id().filter(|_| self.cover_updates.is_none()) else { return };
        self.cover_updates = Some(self.ui.subscribe_cover(book_id, cx, Self::thumbnail_available));
    }

    fn load_cover(&mut self, resolution: ThumbnailResolution, cx: &mut Context<Self>) {
        let load = self.ui.backend().clone().book_source_cover(self.book.source, resolution);
        self.load_cover_from(resolution, load, cx);
    }

    fn load_cover_from(&mut self, resolution: ThumbnailResolution, load: impl Future<Output = Result<Option<Vec<u8>>, LibraryError>> + 'static, cx: &mut Context<Self>) {
        let key = self.book.key();
        // Library thumbnails can be published later by the worker. A remote
        // cover has no such update stream after a missing or failed response.
        let library_thumbnail = matches!(self.book.source, BookSource::Library { .. } | BookSource::Catalog { .. });
        let generation = self.cover_load.generation;
        let decoder = cx.background_executor().clone();
        self.cover_load.task = Some(cx.spawn(async move |view, cx| {
            let cover_stage = Stage::deferred("cover retrieval and decoding");
            let result = load_cover_image(load, decoder).await;
            cover_stage.finish(match &result {
                Ok(Some(_)) => "decoded",
                Ok(None) => "missing",
                Err(_) => "failed",
            });
            cx.defer_update(view, move |view, cx| {
                if generation != view.cover_load.generation {
                    return;
                }
                view.cover_load.task.take();
                if view.book.key() != key {
                    return;
                }
                match result {
                    Ok(Some(cover)) => {
                        // Only the first arrival fades; replacing a cover
                        // with a denser image keeps its original timestamp.
                        view.remember_cover(cover, resolution, cx);
                        view.cover_updates.take();
                    }
                    result => {
                        if let Err(error) = &result {
                            if library_thumbnail {
                                log::error!("failed to load thumbnail for book {:?}: {error}", view.book.title);
                            } else {
                                log::warn!("failed to load a catalog cover: {error}");
                            }
                        }
                        if view.cover.loaded().is_none() {
                            view.cover = if result.is_err() { CoverState::Unavailable } else { CoverState::Missing };
                        }
                        if library_thumbnail {
                            view.listen_for_thumbnail(cx);
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    fn cover_cache_key(&self) -> (Uuid, CardKey) {
        (*self.ui.backend().id(), self.book.key())
    }

    fn remember_cover(&mut self, cover: LoadedCover, resolution: ThumbnailResolution, cx: &mut Context<Self>) {
        // A slower request must not replace an already decoded denser cover.
        let cached = cx.default_global::<BrowseCovers>().get(&self.cover_cache_key()).filter(|(_, cached)| *cached == resolution || (*cached == ThumbnailResolution::CardHighDensity && resolution == ThumbnailResolution::Browse));
        let replace_cache = cached.is_none();
        let (cover, resolution) = cached.unwrap_or((cover, resolution));
        track_image(&cover, cx);
        if replace_cache {
            cx.default_global::<BrowseCovers>().insert(self.cover_cache_key(), &cover, resolution);
        }
        self.cover = CoverState::Loaded(Arc::downgrade(&cover), resolution);
        self.cover_loaded_at.get_or_insert_with(|| if replace_cache { Instant::now() } else { Instant::now() - COVER_FADE_DURATION });
    }

    pub(crate) fn prepare(&mut self, resolution: ThumbnailResolution, cx: &mut Context<Self>) {
        // With "generated covers only", no art is read or decoded at all.
        if crate::preferences::generated_covers_only(cx) {
            self.cover_load.task.take();
            self.cover_updates.take();
            self.cover = CoverState::Missing;
            return;
        }
        // Touch covers as they are drawn or prefetched, and share a decoded
        // image with other cards for this book. An evicted card reads its JPEG
        // again on demand. Higher densities replace the same cache entry.
        if let Some((image, resolution)) = cx.default_global::<BrowseCovers>().get(&self.cover_cache_key()) {
            track_image(&image, cx);
            self.cover = CoverState::Loaded(Arc::downgrade(&image), resolution);
            // Reusing decoded artwork should not restart its arrival fade.
            self.cover_loaded_at.get_or_insert_with(|| Instant::now() - COVER_FADE_DURATION);
            self.cover_updates.take();
        } else if let CoverState::Loaded(image, _) = &self.cover {
            // A painted frame or detail can still own this image. Keep using
            // it without reinserting it and displacing other cached covers.
            if image.upgrade().is_none() {
                self.cover = CoverState::Pending;
            }
        }
        let needs_cover = match &self.cover {
            CoverState::Pending => true,
            CoverState::Loaded(image, loaded_resolution) => image.upgrade().is_none() || (*loaded_resolution == ThumbnailResolution::Browse && resolution == ThumbnailResolution::CardHighDensity),
            CoverState::Missing | CoverState::Unavailable => false,
        };
        if needs_cover && self.cover_load.task.is_none() {
            // Listen before the asynchronous read: a synced thumbnail can be
            // published while that read is still reporting the old absence.
            if matches!(self.cover, CoverState::Pending) {
                self.listen_for_thumbnail(cx);
            }
            self.load_cover(resolution, cx);
        }
    }

    /// Allows a container to fetch a card's cover before the card is visible.
    /// A visible card also starts this request from its own render path.
    pub(crate) fn prefetch_for_window(card: &Entity<Self>, window: &Window, cx: &mut App) {
        let resolution = Self::thumbnail_resolution(window);
        card.update(cx, |card, cx| {
            card.prepare(resolution, cx);
        });
    }
}

impl Render for BookCardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_card(BookCardPresentation::Grid, BookCardInteraction::default(), false, None, window, cx)
    }
}

#[cfg(all(test, not(target_arch = "wasm32"), not(feature = "kobo")))]
mod tests;
