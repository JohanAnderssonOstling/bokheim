//! Reading-ruler preference bindings shared by HTML and PDF readers.

use crate::settings::{ReaderPreferences, ReaderSettings};
use gpui::{App, Div};
use reader_types::ReadingRulerStyle;
use ui_components::{self as components, ReadingRulerState};

type RulerFields = fn(&mut ReaderPreferences) -> (&mut ReadingRulerStyle, &mut ReadingRulerStyle, &mut usize);

fn set_style(style: ReadingRulerStyle, fields: RulerFields, cx: &mut App) {
    ReaderSettings::update(cx, |preferences| {
        let (current, last, _) = fields(preferences);
        if style != ReadingRulerStyle::Off {
            *last = style;
        } else if *current != ReadingRulerStyle::Off {
            *last = *current;
        }
        *current = style;
    });
}

pub(crate) fn render(settings: ReadingRulerState, fields: RulerFields, theme: components::BrowserTheme) -> Div {
    components::reading_ruler_controls(
        settings,
        theme,
        move |style, _, cx| set_style(style, fields, cx),
        move |lines, _, cx| {
            ReaderSettings::update(cx, |preferences| *fields(preferences).2 = lines.clamp(1, 5));
        },
    )
}
