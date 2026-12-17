use super::covers::{book_cover_frame, book_cover_shadow};
use crate::{BOOK_COVER_ASPECT_RATIO, BOOK_COVER_RADIUS, BrowserTheme, ensure_text_fonts};
use gpui::prelude::*;
use gpui::{App, Bounds, ContentMask, Corners, Div, Font, Hsla, Pixels, Point, SharedString, Window, WrappedLine, canvas, fill, point, px, rgb, size, transparent_black};

/// Grounds for generated covers: ten hues spaced in OKLCH at alternating
/// lightness, plus indigo, charcoal, raspberry and teal. The closest pair
/// (moss and forest) is 0.065 apart in OKLab. Keep the order fixed once in
/// use: it decides which colour every coverless book gets.
#[cfg(not(feature = "kobo"))]
const COVER_GROUNDS: [u32; 14] = [
    0x461307, // oxblood
    0x503401, // bronze
    0x344e1d, // moss
    0x0d401e, // forest
    0x00291a, // racing green
    0x013741, // peacock
    0x05436c, // sapphire
    0x00183f, // navy
    0x3e315f, // amethyst
    0x3e1332, // mulberry
    0x261d57, // indigo
    0x23171a, // charcoal
    0x7b3548, // raspberry
    0x055c5c, // teal
];
#[cfg(not(feature = "kobo"))]
const COVER_GOLD: u32 = 0xc9a24a;
#[cfg(not(feature = "kobo"))]
const COVER_INK: u32 = 0xefe9dc;

/// E-ink shows 16 greys, so hues would collapse into a few near-blacks, and a
/// dark ground is the most ink to drive and to clear on every refresh. Every
/// Kobo cover is plain white paper with black lines and type.
#[cfg(feature = "kobo")]
const COVER_GROUNDS: [u32; 1] = [0xffffff];
#[cfg(feature = "kobo")]
const COVER_GOLD: u32 = 0x000000;
#[cfg(feature = "kobo")]
const COVER_INK: u32 = 0x000000;

/// The book's own words on a generated cover.
struct CoverLettering {
    title: SharedString,
    subtitle: Option<SharedString>,
    author: SharedString,
}

/// Shapes `text` in the supplied font to wrap at `width`, keeping at most `lines` lines.
fn shape_cover_text(text: &SharedString, font: Font, color: Hsla, font_size: f32, width: f32, lines: usize, window: &Window) -> Vec<WrappedLine> {
    let run = gpui::TextRun { len: text.len(), font, color, background_color: None, underline: None, strikethrough: None };
    window.text_system().shape_text(text.clone(), px(font_size), &[run], Some(px(width)), Some(lines)).map(|shaped| shaped.into_iter().collect()).unwrap_or_default()
}

fn cover_text_height(lines: &[WrappedLine], line_height: f32) -> f32 {
    lines.iter().map(|line| f32::from(line.size(px(line_height)).height)).sum()
}

/// Paints shaped lines centred in a column `width` wide starting at `origin`.
fn paint_cover_text(lines: &[WrappedLine], origin: Point<Pixels>, width: f32, line_height: f32, window: &mut Window, cx: &mut App) {
    let mut y = origin.y;
    for line in lines {
        let at = point(origin.x, y);
        let _ = line.paint(at, px(line_height), gpui::TextAlign::Center, Some(gpui::Bounds::new(at, size(px(width), px(line_height)))), window, cx);
        y += line.size(px(line_height)).height;
    }
}

/// A quiet cloth cover: inset rule, small compass ornament, title and author.
fn paint_generated_cover(ground: u32, bounds: Bounds<Pixels>, lettering: &CoverLettering, window: &mut Window, cx: &mut App) {
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let at = |x: f32, y: f32| bounds.origin + point(px(width * x), px(height * y));
    let ink: Hsla = rgb(COVER_INK).into();
    let gold: Hsla = rgb(COVER_GOLD).into();
    let rule = if cfg!(feature = "kobo") { gold } else { gold.opacity(0.55) };
    let stroke = px(1.0 / window.scale_factor());
    window.paint_quad(fill(bounds, rgb(ground)).corner_radii(Corners { top_left: px(0.0), top_right: px(BOOK_COVER_RADIUS), bottom_right: px(BOOK_COVER_RADIUS), bottom_left: px(0.0) }));
    let inset = Bounds::new(at(0.04, 0.025), size(px(width * 0.92), px(height * 0.95)));
    window.paint_quad(gpui::quad(inset, px(0.0), transparent_black(), stroke, rule, gpui::BorderStyle::Solid));

    let centre = at(0.5, 0.15);
    let radius = width * 0.025;
    let circle = Bounds::new(centre - point(px(radius), px(radius)), size(px(radius * 2.0), px(radius * 2.0)));
    window.paint_quad(gpui::quad(circle, px(radius), transparent_black(), stroke, rule, gpui::BorderStyle::Solid));
    let reach = px(radius * 1.8);
    for dimensions in [size(reach * 2.0, stroke), size(stroke, reach * 2.0)] {
        let origin = centre - point(dimensions.width / 2.0, dimensions.height / 2.0);
        window.paint_quad(fill(Bounds::new(origin, dimensions), rule));
    }

    let family = app_preferences::UiFontFamily::Serif.family_name();
    crate::ensure_bundled_font(family, cx);
    for text in [&lettering.title, &lettering.author].into_iter().chain(lettering.subtitle.iter()) {
        ensure_text_fonts(text, cx);
    }
    let font = gpui::font(family);
    let text_width = width * 0.76;
    let title_size = width * 0.115;
    let title_line = title_size * 1.15;
    let title = shape_cover_text(&lettering.title, font.clone(), ink, title_size, text_width, 5, window);
    let subtitle_size = width * 0.05;
    let subtitle_line = subtitle_size * 1.25;
    let italic = Font { style: gpui::FontStyle::Italic, ..font.clone() };
    let subtitle = lettering.subtitle.as_ref().map(|text| shape_cover_text(text, italic, ink, subtitle_size, text_width, 2, window)).unwrap_or_default();
    let gap = if subtitle.is_empty() { 0.0 } else { width * 0.04 };
    let title_height = cover_text_height(&title, title_line);
    let text_height = title_height + gap + cover_text_height(&subtitle, subtitle_line);
    let origin = at(0.12, 0.44) - point(px(0.0), px(text_height / 2.0));
    paint_cover_text(&title, origin, text_width, title_line, window, cx);
    paint_cover_text(&subtitle, origin + point(px(0.0), px(title_height + gap)), text_width, subtitle_line, window, cx);

    if !lettering.author.is_empty() {
        window.paint_quad(fill(Bounds::new(at(0.38, 0.805), size(px(width * 0.24), stroke)), rule));
        let author_size = width * 0.043;
        let author_line = author_size * 1.3;
        let author = shape_cover_text(&lettering.author, font, ink, author_size, text_width, 4, window);
        paint_cover_text(&author, at(0.12, 0.83), text_width, author_line, window, cx);
    }
}

/// Which generated cover a book with no art gets. Its content hash or
/// source-entry identity keeps the cover consistent across cards, detail
/// pages and the audiobook player; both are hashes already, so their first
/// bytes are evenly spread.
pub fn generated_cover_variant(key: library_model::CardKey) -> u64 {
    let mut bytes = [0; 8];
    bytes.copy_from_slice(&key.0[..8]);
    u64::from_le_bytes(bytes)
}

/// A plain generated cover with the book's own lettering and a stable cloth colour.
pub fn book_cover_with_generated_art(title: impl Into<SharedString>, subtitle: Option<&str>, author: &str, variant: u64, theme: BrowserTheme) -> Div {
    let ground = COVER_GROUNDS[(variant % COVER_GROUNDS.len() as u64) as usize];
    let lettering = CoverLettering { title: title.into(), subtitle: subtitle.map(str::trim).filter(|value| !value.is_empty()).map(SharedString::from), author: author.trim().into() };
    // Match the shadow to the painted cloth's rounded right corners.
    book_cover_frame(theme, BOOK_COVER_ASPECT_RATIO).rounded_r(px(BOOK_COVER_RADIUS)).shadow(book_cover_shadow(theme)).child(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    paint_generated_cover(ground, bounds, &lettering, window, cx);
                });
            },
        )
        .absolute()
        .inset_0()
        .size_full(),
    )
}
