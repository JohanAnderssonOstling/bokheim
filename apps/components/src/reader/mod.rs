pub(crate) mod annotation_editor;
pub(crate) mod reading_ruler;

use crate::{ContentLayout, column, configured_shortcut_tooltip, full_size_column, modal_surface, settings_legend, supporting_text};
#[cfg(all(feature = "canvas", not(feature = "kobo")))]
use crate::InfiniteCanvas;
use gpui::{Hsla, size};
use gpui_component::menu::ContextMenuExt;
use ui_text::text;

use crate::topbar_action_height_rem;
use std::rc::Rc;
use std::sync::Arc;

use crate::Button;
#[cfg(all(feature = "canvas", not(feature = "kobo")))]
use gpui::Entity;
use gpui::prelude::*;
use gpui::{AnyElement, App, ClickEvent, Div, ElementId, Image, ImageSource, Img, ObjectFit, Pixels, Point, RenderOnce, ScrollHandle, SharedString, Size, Stateful, Window, anchored, deferred, div, img, point, px, rems};
use gpui_component::checkbox::Checkbox;
use gpui_component::menu::PopupMenu;
use gpui_component::resizable::{h_resizable, resizable_panel};
use gpui_component::Icon;

use crate::{BrowserTheme, RADIUS_SM, SPACE_MD, SPACE_SM, SPACE_XS, SPACE_XXS, ScrollableElement, TEXT_SM, TEXT_XS, browser_theme, menu_item, scroll::Scrollable, settings_choice_button, settings_control_size_rem};

pub fn reader_match_count(text: impl Into<SharedString>, theme: BrowserTheme) -> Div {
    div().flex_none().min_w(rems(3.25)).text_align(gpui::TextAlign::Right).text_size(rems(TEXT_SM)).text_color(theme.text_muted).child(text.into())
}

fn reader_document_surface(theme: BrowserTheme) -> Div {
    div().size_full().min_h_0().min_w_0().bg(theme.page_bg).overflow_hidden()
}

pub fn reader_document_message(text: impl Into<SharedString>, theme: BrowserTheme) -> Div {
    reader_document_surface(theme).centered().text_color(theme.text_muted).text_size(rems(TEXT_SM)).child(text.into())
}

pub fn reader_pdf_scroll_surface(scroll_handle: &ScrollHandle, theme: BrowserTheme) -> Stateful<Div> {
    reader_document_surface(theme).id("pdf-reader-scroll").track_scroll(scroll_handle).on_key_down(crate::scroll::page_with_arrow_keys(scroll_handle.clone())).flex().items_start().justify_start()
}

/// The split divider and tab strip own the surrounding borders; the TOC body
/// adds none of its own.
pub fn reader_toc(theme: BrowserTheme) -> Div {
    full_size_column().bg(theme.page_bg).on_scroll_wheel(|_, _, cx| cx.stop_propagation())
}

/// Space for the scrollbar's 16px track, including its thumb insets.
pub const READER_SCROLLBAR_GUTTER_PX: f32 = SPACE_MD;

/// Reader settings share the standard scrollbar; mobile sheets remain content-sized.
pub fn reader_settings_tab_body(theme: BrowserTheme, window: &Window) -> Scrollable<Div> {
    full_size_column().px(px(SPACE_MD)).bg(theme.page_bg).overflow_y_scrollbar().when(crate::uses_mobile_reader_controls(window), |body| body.fit_content())
}

pub fn reader_state_card(id: impl Into<ElementId>, selected: bool, theme: BrowserTheme) -> Stateful<Div> {
    crate::selected_item(crate::item_row(div(), theme).id(id).flex_col().items_stretch().gap(px(SPACE_XS)), selected, theme)
}

/// A bookmark is one line: its name, followed by the card's actions.
pub fn reader_bookmark_card(id: impl Into<ElementId>, name: impl Into<SharedString>, selected: bool, theme: BrowserTheme) -> Stateful<Div> {
    reader_state_card(id, selected, theme).flex_row().items_center().child(crate::caption_line(name, theme).flex_1().text_color(theme.text))
}

pub fn reader_annotation_group_heading(title: impl Into<SharedString>, theme: BrowserTheme) -> Div {
    settings_legend(title, theme).w_full().min_w_0().pt(px(SPACE_MD)).pb(px(SPACE_XS)).px(px(SPACE_MD))
}

pub fn reader_annotation_color_bar(color: u32) -> Div {
    div().absolute().left(px(6.0)).top(px(12.0)).bottom(px(12.0)).w(px(3.0)).bg(reader_annotation_color(color))
}

pub fn reader_state_quote(text: impl IntoElement, theme: BrowserTheme) -> Div {
    reader_state_full_quote(text, theme).line_clamp(2).text_ellipsis()
}

/// The same annotation quotation, without the sidebar preview's truncation.
pub(crate) fn reader_state_full_quote(text: impl IntoElement, theme: BrowserTheme) -> Div {
    div().w_full().min_w_0().whitespace_normal().text_size(rems(TEXT_SM)).line_height(gpui::relative(1.35)).text_color(theme.text_muted).italic().child(text)
}

/// Smallest note field, in the absence of a note. Below two rows the box reads
/// as a single-line field and invites a single line back.
pub const READER_NOTE_MIN_ROWS: usize = 2;
/// The note grows to fit what is written in it; this is only the ceiling past
/// which the *panel* — placed against the room its anchor leaves — takes over
/// and scrolls. High enough that the panel is always the first to run out.
pub const READER_NOTE_MAX_ROWS: usize = 40;

/// Shared editor surface, with an optional complete passage above the note.
pub fn annotation_editor_panel(passage: Option<AnyElement>, note: impl IntoElement, controls: impl IntoElement, scroll: &ScrollHandle, theme: BrowserTheme) -> Stateful<Div> {
    use gpui_component::scroll::ScrollableElement as _;

    // The panel is `modal_surface` plus editor geometry: an absolute `min_0`
    // pair and `relative` come along, neither of which moves an
    // absolutely-placed, content-sized panel.
    modal_surface(theme)
        .id("reader-annotation-editor")
        .w(rems(crate::ANNOTATION_EDITOR_WIDTH_REM))
        .max_w_full()
        // A scroll surface is full height unless it is told otherwise, and this
        // one is placed against a point in the page: it should be as tall as
        // the note in it, up to the room its anchor leaves.
        .h_auto()
        .flex()
        .flex_col()
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
        // The scroll surface has neither padding nor a border, so its
        // scrollbar overlay matches the viewport exactly. Padding belongs to
        // the content; adding it to the overlay's bounds creates false overflow.
        .child(
            div().id("reader-annotation-scroll-area").w_full().min_h_0().flex_shrink(1.0).overflow_y_scroll().track_scroll(scroll).vertical_scrollbar(scroll).flex().flex_col().child(
                div().w_full().flex_none()
                    .p(px(SPACE_MD))
                    .column(SPACE_SM)
                    .children(passage)
                    .child(div().w_full().flex_none().debug_selector(|| "reader-annotation-note-row".into()).p(px(SPACE_XS)).rounded(px(RADIUS_SM)).border_1().border_color(theme.rule).bg(theme.page_bg).child(note))
                    .child(controls),
            ),
        )
}

/// Editor controls run at `settings_control_size_rem()`, the shared settings
/// geometry, rather than a third name for the same 2rem step.

/// The annotation palette, in hue order.
///
/// Eight, which is what one row of swatches holds at the editor's width, and
/// far enough round the wheel that neighbours are still told apart. Hue order
/// rather than lightness: past four colours a reader looks for "the green one"
/// by where green falls on a spectrum, not by how light it is.
///
/// Restrained saturation keeps the colours subtle over text. Warm red and
/// cooler pink, and violet purple and blue, keep adjacent choices distinct.
/// On a greyscale screen, the style row provides the distinction.
///
/// The values are canonical: an annotation stores the `0xRRGGBB` it was given, so this
/// is the one place a colour may be named, and both the swatch and the renderer
/// read it from here.
pub const READER_ANNOTATION_COLORS: [(&str, u32); 8] = [
    (text!(common::yellow), 0xe0bb4b),
    (text!(common::orange), 0xe09a57),
    (text!(common::red), 0xd57868),
    (text!(common::pink), 0xc880b2),
    (text!(common::purple), 0x9d80c9),
    (text!(common::blue), 0x6e9dcb),
    (text!(common::teal), 0x57aaa1),
    (text!(common::green), 0x94ad65),
];

/// The colour a new annotation takes.
pub const READER_ANNOTATION_DEFAULT_COLOR: u32 = READER_ANNOTATION_COLORS[0].1;

/// What an annotation paints in, from the `0xRRGGBB` it stores.
///
/// E-ink lands the palette on three neighbouring greys, so there every
/// annotation paints black and the editor offers no colours. The stored colour
/// is untouched and still shows wherever the annotation syncs to.
pub const fn reader_annotation_paint_color(color: u32) -> u32 {
    if cfg!(feature = "kobo") { 0x000000 } else { color }
}

/// How opaque a highlight is over the text it marks. On e-ink, black at this
/// weight is a light grey, lighter than a search hit.
pub const READER_ANNOTATION_HIGHLIGHT_ALPHA: u8 = if cfg!(feature = "kobo") { 56 } else { 96 };

/// An annotation's `0xRRGGBB` for display.
pub fn reader_annotation_color(color: u32) -> Hsla {
    gpui::rgb(reader_annotation_paint_color(color)).into()
}

/// The palette's segmented row, with the annotation's delete action beside it.
/// Kobo has no palette, leaving the delete action at the row's end.
pub fn reader_annotation_color_row(colors: Option<Stateful<Div>>, delete: Button) -> Div {
    crate::row(SPACE_SM).w_full().min_w_0().flex_none().justify_end().children(colors.map(|colors| div().flex_1().min_w_0().child(colors))).child(delete)
}

/// One highlight colour, shown rather than named.
///
/// The selected colour keeps the accent wash so its swatch stays visible.
pub fn reader_annotation_color_swatch(id: impl Into<ElementId>, color: u32, name: &'static str, selected: bool, theme: BrowserTheme) -> Button {
    // Selection is painted here rather than through the button's selected
    // state, which would cover the swatch with the solid accent.
    crate::settings_choice_button_content(id, reader_annotation_color_dot(color, name, selected, theme), false, theme)
        .when(selected, |swatch| swatch.bg(theme.accent_wash).hover(move |style| style.bg(theme.accent_wash_hover)))
        .aria_label(name)
        .debug_selector(move || format!("reader-annotation-color-{name}"))
        .tooltip(if selected { format!(text!(common::selected), name = name) } else { name.to_owned() })
}

fn reader_annotation_color_dot(color: u32, name: &'static str, selected: bool, theme: BrowserTheme) -> Div {
    div()
        .size(px(16.0))
        .max_w_full()
        .flex_none()
        .rounded_full()
        .border_1()
        .border_color(theme.border)
        .bg(reader_annotation_color(color))
        .when(selected, |circle| circle.debug_selector(move || format!("reader-annotation-color-selected-{name}")))
}

/// A full-width checkbox row with its label on the left and check on the right.
pub fn reader_setting_checkbox(id: impl Into<ElementId>, label: impl Into<SharedString>, checked: bool, theme: BrowserTheme) -> Checkbox {
    let label: SharedString = label.into();
    Checkbox::new(id).label(label).checked(checked).w_full().min_h(rems(settings_control_size_rem())).flex_row_reverse().items_center().text_size(rems(TEXT_SM)).text_color(theme.text)
}

/// The places the reader's chrome leads to. Each has one icon, used by the
/// desktop rail and the phone's bars alike.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReaderDestination {
    Library,
    Contents,
    Notes,
    Marks,
    Search,
    Info,
    Settings,
    Tts,
}

impl ReaderDestination {
    pub fn icon(self) -> gpui_component::Icon {
        gpui_component::Icon::empty().path(match self {
            Self::Library => "icons/arrow-left.svg",
            Self::Contents => "icons/menu.svg",
            Self::Notes => "icons/replace.svg",
            Self::Marks => "icons/bookmark.svg",
            Self::Search => "icons/search.svg",
            Self::Info => "icons/info.svg",
            Self::Settings => "icons/text-aa.svg",
            Self::Tts => "icons/headphones.svg",
        })
    }

    /// Settings uses live text so its Aa follows the interface typeface.
    fn glyph(self, size_rem: f32, theme: BrowserTheme) -> AnyElement {
        if self == Self::Settings {
            div().size(rems(size_rem)).centered().when(!theme.custom_ui_font, |text| text.font_family(theme.ui_font_family.family_name())).text_size(rems(size_rem)).line_height_auto().child(text!(common::aa)).into_any_element()
        } else {
            self.icon().size(rems(size_rem)).into_any_element()
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Library => text!(common::library),
            Self::Contents => text!(common::contents),
            Self::Notes => text!(common::notes),
            Self::Marks => text!(common::marks),
            Self::Search => text!(common::search),
            Self::Info => text!(common::info),
            Self::Settings => text!(common::settings),
            Self::Tts => text!(common::tts),
        }
    }

    /// Keep keyboard hints consistent across the rail and mobile controls.
    pub fn tooltip(self, label: impl Into<SharedString>, cx: &App) -> SharedString {
        let label = label.into();
        let shortcut = match self {
            Self::Library => "backspace",
            Self::Contents => return configured_shortcut_tooltip(label, "reader.contents", cx),
            Self::Search => return configured_shortcut_tooltip(label, "reader.search", cx),
            Self::Settings => return configured_shortcut_tooltip(label, "reader.settings", cx),
            Self::Marks | Self::Info => return label,
            Self::Notes => return configured_shortcut_tooltip(label, "reader.notes", cx),
            Self::Tts => return configured_shortcut_tooltip(label, "reader.tts", cx),
        };
        crate::shortcut_tooltip(label, shortcut)
    }
}

/// A sidebar frame containing its header, if any, and panel body, with a partial-sheet fit.
pub fn reader_sidebar(header: Option<impl IntoElement>, body: Div, fit_content: bool, theme: BrowserTheme) -> Div {
    let panel = column(0.0).flex_1().min_w_0().h_full().min_h_0().when(fit_content, |panel| panel.h_auto().flex_auto()).children(header).child(body.flex_1().min_h_0().min_w_0().when(fit_content, |body| body.flex_auto().flex().flex_col()));
    div().size_full().min_h_0().min_w_0().flex().occlude().bg(theme.page_bg).when(fit_content, |sidebar| sidebar.h_auto().flex_auto().flex_col()).on_scroll_wheel(|_, _, cx| cx.stop_propagation()).child(panel)
}

/// A sidebar panel's compact header, sized to its controls: the panel's query
/// field, or empty space, followed by its actions and the close button. Kobo
/// keeps the shared bar height.
pub fn reader_panel_header(content: impl IntoElement, theme: BrowserTheme) -> Div {
    crate::topbar(theme).when(!cfg!(feature = "kobo"), |bar| bar.h_auto().min_h(rems(topbar_action_height_rem())).px(px(SPACE_XS))).gap(px(SPACE_XS)).py(px(SPACE_XXS)).child(content)
}

/// Book and current chapter on one line, joined as "Title: Chapter".
pub fn reader_window_title(title: &str, chapter: &str) -> String {
    let title = title.trim();
    let chapter = chapter.trim();
    if title.is_empty() {
        chapter.to_owned()
    } else if chapter.is_empty() || chapter == title {
        title.to_owned()
    } else {
        format!(text!(common::book_chapter_title), chapter = chapter, title = title)
    }
}

pub fn reader_top_bar_title(title: impl Into<SharedString>, chapter: impl Into<SharedString>, theme: BrowserTheme) -> Div {
    let heading = reader_window_title(&title.into(), &chapter.into());
    div().flex_1().min_w_0().truncate().text_center().text_size(rems(TEXT_SM)).text_color(theme.text).child(heading)
}

/// On a phone the only place reading progress is shown.
pub fn reader_top_bar_progress(label: impl Into<SharedString>, theme: BrowserTheme) -> Div {
    supporting_text(label.into(), theme).flex_none().pl(px(SPACE_XS))
}

/// A phone bar action using the shared navigation tile.
pub fn reader_bottom_bar_item(id: impl Into<ElementId>, destination: ReaderDestination, selected: bool, theme: BrowserTheme, cx: &App) -> Button {
    crate::browser::bottom_navigation_tile(id, destination.glyph(crate::NAV_RAIL_ICON_SIZE_REM, theme), destination.label(), selected).tooltip(destination.tooltip(destination.label(), cx))
}

/// Width of the reader's persistent icon rail. The panel's resizable width
/// is measured beside it.
pub const READER_RAIL_WIDTH: f32 = 52.0;
const READER_PROGRESS_RING_SIZE_REM: f32 = 2.5;
const READER_PROGRESS_RING_STROKE: f32 = 3.0;

/// The sidebar's column of destinations: navigation at the top, tools at the
/// foot, ruled off from the panel beside it.
pub fn reader_rail(theme: BrowserTheme) -> Div {
    div().w(px(READER_RAIL_WIDTH)).min_w(rems(READER_PROGRESS_RING_SIZE_REM)).flex_none().h_full().min_h_0().flex().flex_col().items_center().gap(px(SPACE_XS)).py(px(SPACE_SM)).border_r_1().border_color(theme.rule).bg(theme.page_bg)
}

/// How far through the book, as a ring with the percentage inside. On
/// desktop this is the one place reading progress is shown.
pub fn reader_progress_ring(fraction: f32, label: impl Into<SharedString>, detail: impl Into<SharedString>, theme: BrowserTheme) -> Stateful<Div> {
    let fraction = fraction.clamp(0.0, 1.0);
    let detail = detail.into();
    let ring = gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let center = bounds.center();
            let radius = (f32::from(bounds.size.width.min(bounds.size.height)) - READER_PROGRESS_RING_STROKE) / 2.0;
            // A circle drawn as a polyline: fine enough at this size, and the
            // same stroke builder the graph view uses.
            let arc = |from: f32, to: f32, color: Hsla, window: &mut Window| {
                let steps = ((to - from) * 64.0).ceil().max(1.0) as usize;
                let point_at = |turn: f32| {
                    let angle = (turn - 0.25) * std::f32::consts::TAU;
                    center + point(px(radius * angle.cos()), px(radius * angle.sin()))
                };
                let mut builder = gpui::PathBuilder::stroke(px(READER_PROGRESS_RING_STROKE));
                builder.move_to(point_at(from));
                for step in 1..=steps {
                    builder.line_to(point_at(from + (to - from) * step as f32 / steps as f32));
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, color);
                }
            };
            arc(0.0, 1.0, theme.rule, window);
            if fraction > 0.0 {
                arc(0.0, fraction, theme.accent, window);
            }
        },
    )
    .absolute()
    .size_full();
    div()
        .id("reader-progress-ring")
        .relative()
        .flex_none()
        .size(rems(READER_PROGRESS_RING_SIZE_REM))
        .centered()
        .text_size(rems(TEXT_XS))
        .text_color(theme.text_muted)
        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(detail.clone()).build(window, cx))
        .child(ring)
        .child(label.into())
}

pub const READER_BOOK_CHOICE_ICON: &str = "icons/reader-settings/align-book.svg";

/// Every publisher-controlled choice uses this book icon and label.
pub fn reader_book_choice(id: impl Into<ElementId>, selected: bool, theme: BrowserTheme) -> Button {
    settings_choice_button(id, text!(reader::book), Some(reader_tile_picture(READER_BOOK_CHOICE_ICON).into_any_element()), selected, theme).h_full().min_h_0()
}

/// The drawing on a settings tile, from the `icons/reader-settings/` set.
pub fn reader_tile_picture(path: &'static str) -> gpui_component::Icon {
    gpui_component::Icon::empty().path(path).size(rems(1.25)).max_w_full()
}

/// A typeface tile's sample: "Aa" set in the face it selects. `None` is the
/// book's own face, which the panel can only suggest with the interface serif.
pub fn reader_typeface_sample(family: Option<SharedString>) -> Div {
    div().flex_none().flex().items_center().whitespace_nowrap().text_size(rems(1.25)).when_some(family, |sample, family| sample.font_family(family)).child(text!(common::aa))
}

/// The query field fills the space beside the search controls.
pub fn reader_search_box(theme: BrowserTheme) -> Div {
    div().flex_1().min_w_0().h(rems(topbar_action_height_rem())).overflow_hidden().rounded(px(RADIUS_SM)).border_1().border_color(theme.border).bg(theme.page_bg)
}

pub fn reader_footnote_panel(theme: BrowserTheme) -> Scrollable<Div> {
    div().max_h(px(240.0)).flex_none().occlude().overflow_y_scrollbar().px(px(SPACE_MD)).py(px(SPACE_MD)).column(SPACE_SM).bg(theme.page_bg).border_t_1().border_color(theme.rule)
}

fn reader_image_preview(source: impl Into<ImageSource>) -> Img {
    img(source).size_full().object_fit(ObjectFit::Contain)
}

type ReaderPopupCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Shared centered reader-modal shell. Specialized popups provide only their
/// content, requested size, and dismissal behavior.
#[derive(IntoElement)]
struct ReaderModal {
    size: Size<Pixels>,
    content: AnyElement,
    on_dismiss: ReaderPopupCallback,
}

impl ReaderModal {
    fn new(size: Size<Pixels>, content: impl IntoElement) -> Self {
        Self { size, content: content.into_any_element(), on_dismiss: Rc::new(|_, _| {}) }
    }

    fn on_dismiss(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Rc::new(callback);
        self
    }
}

impl RenderOnce for ReaderModal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = browser_theme(cx);
        let dismiss = self.on_dismiss;
        crate::anchor_to_window(
            crate::modal_overlay()
                .p_0()
                .child(crate::modal_scrim("reader-modal-scrim", theme).on_click(move |_, window, cx| dismiss(window, cx)))
                .child(crate::modal_form_surface(theme).w(self.size.width).h(self.size.height).max_h_full().child(self.content)),
            window,
        )
    }
}

/// Reader-specific semantic sections layered on GPUI Component's native
/// `PopupMenu`. This keeps labels, ordering, and separators consistent while
/// retaining the toolkit's focus and keyboard behavior.
pub struct ReaderContextMenu {
    menu: PopupMenu,
    has_section: bool,
}

impl ReaderContextMenu {
    pub fn new(menu: PopupMenu) -> Self {
        Self { menu, has_section: false }
    }

    fn begin_section(mut self) -> Self {
        if self.has_section {
            self.menu = self.menu.separator();
        }
        self.has_section = true;
        self
    }

    /// A PDF selection can become an annotation or be copied.
    pub fn pdf_selection(mut self, on_annotate: impl Fn(&mut Window, &mut App) + 'static, on_copy: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self = self.begin_section();
        self.menu = self.menu.item(menu_item(text!(common::annotation), move |_, window, cx| on_annotate(window, cx))).item(menu_item(text!(common::copy), move |_, window, cx| on_copy(window, cx)));
        self
    }

    pub fn table(mut self, on_markdown: impl Fn(&mut Window, &mut App) + 'static, on_unstyled_html: impl Fn(&mut Window, &mut App) + 'static, on_styled_html: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self = self.begin_section();
        self.menu = self
            .menu
            .item(menu_item(text!(common::copy_table_as_markdown), move |_, window, cx| on_markdown(window, cx)))
            .item(menu_item(text!(common::copy_table_as_unstyled_html), move |_, window, cx| on_unstyled_html(window, cx)))
            .item(menu_item(text!(common::copy_table_as_styled_html), move |_, window, cx| on_styled_html(window, cx)));
        self
    }

    pub fn image(mut self, on_copy: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self = self.begin_section();
        self.menu = self.menu.item(menu_item(text!(common::copy_image), move |_, window, cx| on_copy(window, cx)));
        self
    }

    pub fn finish(self) -> PopupMenu {
        self.menu
    }
}

fn image_popup_panel_size(reader_width: f32, reader_height: f32, intrinsic: Option<(f32, f32)>) -> (f32, f32) {
    const CHROME: f32 = 6.0; // Two 2px insets and the 1px border on each side.
    let available_width = reader_width.max(1.0);
    let available_height = (reader_height - 48.0).max(1.0);
    let image_limit_width = (available_width - CHROME).max(1.0);
    let image_limit_height = (available_height - CHROME).max(1.0);
    let (image_width, image_height) = intrinsic.filter(|(width, height)| width.is_finite() && height.is_finite() && *width > 0.0 && *height > 0.0).unwrap_or((4.0, 3.0));
    let scale = (image_limit_width / image_width).min(image_limit_height / image_height).min(1.0);
    ((image_width * scale + CHROME).min(available_width), (image_height * scale + CHROME).min(available_height))
}

/// Centered, responsive image viewer used by reader surfaces.
#[derive(IntoElement)]
pub struct ReaderImagePopup {
    image: Arc<Image>,
    #[cfg(all(feature = "canvas", not(feature = "kobo")))]
    canvas: Option<Entity<InfiniteCanvas>>,
    reader_size: Size<Pixels>,
    on_dismiss: ReaderPopupCallback,
}

impl ReaderImagePopup {
    pub fn new(image: Arc<Image>, reader_size: Size<Pixels>) -> Self {
        Self {
            image,
            reader_size,
            on_dismiss: Rc::new(|_, _| {}),
            #[cfg(all(feature = "canvas", not(feature = "kobo")))]
            canvas: None,
        }
    }

    #[cfg(all(feature = "canvas", not(feature = "kobo")))]
    pub fn with_canvas(mut self, canvas: Entity<InfiniteCanvas>) -> Self {
        self.canvas = Some(canvas);
        self
    }

    pub fn on_dismiss(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Rc::new(callback);
        self
    }
}

impl RenderOnce for ReaderImagePopup {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let intrinsic = self.image.clone().use_render_image(window, cx).map(|rendered| {
            let size = rendered.size(0);
            (size.width.0 as f32, size.height.0 as f32)
        });
        let reader_width = f32::from(self.reader_size.width);
        let reader_height = f32::from(self.reader_size.height);
        let (base_width, base_height) = image_popup_panel_size(reader_width, reader_height, intrinsic);
        let width = (base_width - 6.0).max(1.0);
        let height = (base_height - 6.0).max(1.0);
        #[cfg(all(feature = "canvas", not(feature = "kobo")))]
        let zoom = self.canvas.as_ref().map_or(1.0, |canvas| canvas.read(cx).camera.zoom);
        #[cfg(not(all(feature = "canvas", not(feature = "kobo"))))]
        let zoom = 1.0;
        // Grow the frame with the image before clipping it at the viewport.
        let panel_width = (width * zoom + 6.0).min(reader_width.max(1.0));
        let panel_height = (height * zoom + 6.0).min((reader_height - 48.0).max(1.0));
        let dismiss_modal = self.on_dismiss;
        let copy_image = self.image.clone();
        let content = div().absolute().left_0().top_0().w(px(width)).h(px(height)).child(reader_image_preview(self.image));
        #[cfg(all(feature = "canvas", not(feature = "kobo")))]
        let content = if let Some(canvas) = self.canvas {
            canvas.update(cx, |canvas, _| {
                canvas.contain_content(size(px(width), px(height)), size(px((panel_width - 6.0).max(1.0)), px((panel_height - 6.0).max(1.0))));
            });
            crate::infinite_canvas(&canvas).background(browser_theme(cx).page_bg).control_wheel_zoom().child(content).into_any_element()
        } else {
            content.into_any_element()
        };

        ReaderModal::new(
            size(px(panel_width), px(panel_height)),
            div().id("reader-image-context").relative().size_full().overflow_hidden().bg(browser_theme(cx).page_bg).child(content).context_menu(move |menu, _, _| {
                let image = copy_image.clone();
                let save_image = copy_image.clone();
                menu.item(menu_item(text!(common::copy_image), move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_image(&image))))
                    .when(crate::image_saving_available(), |menu| menu.item(menu_item(text!(common::save_image), move |_, window, cx| crate::save_image(save_image.clone(), window, cx))))
            }),
        )
        .on_dismiss(move |window, cx| dismiss_modal(window, cx))
    }
}

/// A positioned document layer with controls drawn over its content.
pub fn reader_document_layer(document: AnyElement, controls: Vec<AnyElement>) -> Div {
    div().relative().size_full().child(document).children(controls)
}

pub const READER_SIDEBAR_MIN_WIDTH: f32 = 260.0;
pub const READER_SIDEBAR_MAX_WIDTH: f32 = 520.0;

/// Desktop reader layout; the host supplies the saved width and persists resizes.
pub fn reader_desktop_page(page: Div, rail: AnyElement, document: AnyElement, dock: Option<AnyElement>, sidebar: Option<(AnyElement, f32)>, on_resize: impl Fn(f32, &mut App) + 'static) -> Div {
    let document = full_size_column().child(document).children(dock).into_any_element();
    let content = match sidebar {
        Some((sidebar, width)) => h_resizable("reader-layout")
            .child(resizable_panel().fixed_size().size(px(width)).size_range(px(READER_SIDEBAR_MIN_WIDTH)..px(READER_SIDEBAR_MAX_WIDTH)).child(div().size_full().min_h_0().min_w_0().overflow_hidden().child(sidebar)))
            .child(resizable_panel().size_range(px(0.0)..Pixels::MAX).child(div().size_full().min_h_0().min_w_0().overflow_hidden().child(document)))
            .on_resize(move |state, _, cx| {
                if let Some(width) = state.read(cx).sizes().first() {
                    on_resize(f32::from(*width), cx);
                }
            })
            .into_any_element(),
        None => document,
    };
    page.child(reader_content().child(div().size_full().min_h_0().min_w_0().flex().child(rail).child(div().flex_1().h_full().min_h_0().min_w_0().child(content))))
}

/// Mobile reader layout with overlay bars, sidebar sheets, and narration dock.
/// Sidebar entries pair their body with whether they should fit a partial sheet.
pub fn reader_mobile_page(
    page: Div, document: AnyElement, dock: Option<AnyElement>, sidebar: Option<(AnyElement, bool)>, top_bar: Option<AnyElement>, bottom_bar: Option<AnyElement>, theme: BrowserTheme, window: &Window,
    on_dismiss: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    // The bars cover the page rather than taking room from it, so showing and
    // hiding them never reflows the text. The dock does take room: while the
    // bars are hidden it sits under the page, and while they are shown it
    // rides above the bottom bar with an empty row of its height left in its
    // place, so the page keeps one height either way. The application root
    // applies OS insets; system bar changes resize and repaginate the document.
    let sheet_open = sidebar.is_some();
    // The root avoids the IME for text fields, but Android's keyboard should
    // cover the bottom controls rather than lifting them above it.
    let keyboard_overlap = if cfg!(target_os = "android") { (window.insets().ime.bottom - window.insets().safe_area.bottom).max(px(0.0)) } else { px(0.0) };
    let partial_sheet = sidebar.as_ref().is_some_and(|(_, partial)| *partial);
    let docked_in_bars = (top_bar.is_some() || bottom_bar.is_some()) && dock.is_some();
    let (page_dock, bar_dock) = if docked_in_bars { (None, dock.filter(|_| !sheet_open)) } else { (dock, None) };
    let document = column(0.0).flex_1().min_h_0().child(reader_content().child(document)).children(page_dock).when(docked_in_bars, |document| document.child(div().flex_none().h(px(crate::player_dock_height_px(window)))));
    let page = page.child(document).when(partial_sheet, |page| {
        // Keep the exposed page visible, but let the first tap only dismiss
        // the sheet instead of also following a link or turning a page.
        page.child(crate::absolute_full_size().id("reader-sheet-dismiss").occlude().on_scroll_wheel(|_, _, cx| cx.stop_propagation()).on_click(on_dismiss))
    });
    let page = page.children(sidebar.map(|(sheet, partial)| reader_sidebar_sheet(sheet, partial, keyboard_overlap, window)));
    let page = match top_bar.filter(|_| !sheet_open) {
        Some(top_bar) => page.child(crate::top_edge().bg(theme.page_bg).occlude().child(top_bar)),
        None => page,
    };
    if bottom_bar.is_none() && bar_dock.is_none() {
        return page;
    }
    page.child(
        div()
            .id("reader-mobile-controls")
            .absolute()
            .bottom(-keyboard_overlap)
            .left_0()
            .right_0()
            .bg(theme.page_bg)
            .flex()
            .flex_col()
            .occlude()
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .children(bar_dock)
            .children(bottom_bar),
    )
}

/// Maximum safe viewport fraction for Settings, before navigation.
const PARTIAL_SHEET_MAX_HEIGHT: f32 = 0.75;

/// Mobile sheets leave room for navigation only where the keyboard exposes it.
/// Settings uses a partial sheet so its changes remain visible on the page.
fn reader_sidebar_sheet(sidebar: AnyElement, partial: bool, keyboard_overlap: Pixels, window: &Window) -> AnyElement {
    let bottom = (rems(crate::BOTTOM_NAV_HEIGHT_REM).to_pixels(window.rem_size()) - keyboard_overlap).max(px(0.0));
    if partial {
        let max_height = (window.safe_viewport_bounds().size.height * PARTIAL_SHEET_MAX_HEIGHT - bottom).max(px(0.0));
        return div().absolute().left_0().right_0().bottom(bottom).max_h(max_height).flex().flex_col().occlude().child(sidebar).into_any_element();
    }
    div().absolute().left_0().right_0().top_0().bottom(bottom).occlude().child(sidebar).into_any_element()
}

pub fn reader_document_body() -> Div {
    full_size_column().relative().overflow_hidden()
}

pub fn reader_content() -> Div {
    div().flex_1().min_h_0()
}

/// Floating selection actions; the reader supplies placement and callbacks.
pub fn reader_selection_toolbar(size: Size<Pixels>, columns: u16, theme: BrowserTheme) -> Stateful<Div> {
    modal_surface(theme).grid().grid_cols(columns).id("reader-selection-toolbar").w(size.width).h(size.height).text_color(theme.text)
}

pub fn reader_selection_action(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: &'static str) -> Button {
    let label = label.into();
    crate::toolbar_button(id)
        .aria_label(label.clone())
        .tooltip(label.clone())
        .w_full()
        .h_full()
        .min_w_0()
        .px(px(SPACE_SM))
        .py(px(SPACE_XS))
        .child(column(SPACE_XS).w_full().min_w_0().items_center().justify_center().line_height(gpui::relative(1.25)).child(Icon::empty().path(icon).size(rems(1.25))).child(div().w_full().truncate().text_center().child(label)))
}

pub fn reader_voice_choice(id: impl Into<ElementId>, name: impl Into<SharedString>, detail: Option<SharedString>, selected: bool, theme: BrowserTheme) -> Button {
    let label = column(0.0).items_start().min_w_0().flex_1().child(name.into()).children(detail.map(|detail| crate::caption_line(detail, theme).when(selected, |line| line.text_color(theme.accent_text))));
    crate::choice_row_button(id, label, selected, theme)
}

/// Position the selection knob below the text, inside the safe viewport.
fn reader_selection_handle_center(endpoint: Point<Pixels>, window: &Window) -> Point<Pixels> {
    let bounds = window.safe_viewport_bounds();
    let left = f32::from(bounds.left()) + 22.0;
    let top = f32::from(bounds.top()) + 22.0;
    point(px(f32::from(endpoint.x).clamp(left, (f32::from(bounds.right()) - 22.0).max(left))), px((f32::from(endpoint.y) + 12.0).clamp(top, (f32::from(bounds.bottom()) - 22.0).max(top))))
}

/// Pick the nearest selection handle and preserve the finger's grab offset.
pub fn reader_selection_handle_at(position: Point<Pixels>, endpoints: [Option<Point<Pixels>>; 2], window: &Window) -> Option<(bool, Point<Pixels>)> {
    endpoints
        .into_iter()
        .enumerate()
        .filter_map(|(index, endpoint)| {
            let endpoint = endpoint?;
            let center = reader_selection_handle_center(endpoint, window);
            let distance = f32::from(position.x - center.x).hypot(f32::from(position.y - center.y));
            (distance <= 24.0).then_some((index == 0, endpoint, distance))
        })
        .min_by(|left, right| left.2.total_cmp(&right.2))
        .map(|(start, endpoint, _)| (start, position - endpoint + point(px(0.0), px(3.0))))
}

pub fn reader_selection_handle(id: impl Into<ElementId>, endpoint: Point<Pixels>, window: &Window, theme: BrowserTheme) -> AnyElement {
    let center = reader_selection_handle_center(endpoint, window);
    let knob = div().id(id).size(px(44.0)).relative().centered().occlude().child(div().absolute().left(px(21.0)).top(px(6.0)).w(px(2.0)).h(px(16.0)).bg(theme.accent)).child(div().size(px(18.0)).rounded_full().bg(theme.accent));
    deferred(anchored().position(center - point(px(22.0), px(22.0))).child(knob)).with_priority(2).into_any_element()
}

/// Search and annotation previews share the reader card's typography.
pub fn notebook_result_card(id: impl Into<ElementId>, color: Option<u32>, theme: BrowserTheme) -> Stateful<Div> {
    reader_state_card(id, false, theme).border_b_0().pt(px(4.0)).h_full().overflow_hidden().focusable().tab_stop(true).cursor_pointer().children(color.map(|color| reader_annotation_color_bar(color).top(px(6.0))))
}
pub fn notebook_result_note(text: impl IntoElement, shrink: bool, theme: BrowserTheme) -> Div {
    supporting_text(text, theme).text_color(theme.text).when(shrink, |note| note.min_h_0()).overflow_hidden()
}
pub fn notebook_excerpt(text: String, matches: impl IntoIterator<Item = std::ops::Range<usize>>) -> gpui::StyledText {
    gpui::StyledText::new(text).with_highlights(matches.into_iter().map(|range| (range, gpui::HighlightStyle { font_weight: Some(gpui::FontWeight::BOLD), ..Default::default() })))
}
pub fn notebook_result_placeholder(theme: BrowserTheme) -> Div {
    div().size_full().p(rems(0.75)).bg(theme.page_bg).child(supporting_text(text!(common::loading), theme))
}
pub fn notebook_row(compact: bool, cover: impl IntoElement, results: impl IntoElement) -> Div {
    div().size_full().flex().gap(rems(0.5)).child(div().w(rems(if compact { 6.75 } else { 8.75 })).h_full().flex_none().debug_selector(|| "notebook-book-card".into()).child(cover)).child(div().flex_1().min_w_0().h_full().child(results))
}
pub fn notebook_listing() -> Div {
    div().relative().flex_1().min_h_0().px(rems(0.5))
}
