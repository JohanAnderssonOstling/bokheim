//! Filterable language choices using the shared list and touch popover.
use components::translation_languages;
use ui_text::text;

use gpui::prelude::*;
use gpui::{AnyElement, App, Bounds, Context, IntoElement, Pixels, Window, px};
use gpui_component::{Icon, IconName};
use language_tags::LanguageTag;
use reader_lookups::parse_language_tag;
use ui_components as components;

use super::super::dictionary::lookup_picker_options;
use super::TranslationPopup;

pub(super) fn language_label(tag: &LanguageTag) -> String {
    if let Some((_, name)) = translation_languages().find(|(key, _)| key.eq_ignore_ascii_case(tag.as_str())) {
        return name.into();
    }
    if let Some((_, name)) = translation_languages().find(|(key, _)| *key == tag.primary_language()) {
        let variant = tag.extended_language_subtags().chain(tag.script()).chain(tag.region()).chain(tag.variant_subtags()).chain(tag.extension()).chain(tag.private_use()).collect::<Vec<_>>().join("-");
        return format!(text!(reader::language_variant), variant.to_ascii_uppercase(), name = name);
    }
    tag.to_string()
}

/// Combine locale preferences and the active keyboard's recognized language.
pub(super) fn system_languages(cx: &App) -> Vec<LanguageTag> {
    let mut languages = Vec::new();
    for locale in sys_locale::get_locales().filter_map(|locale| parse_language_tag(&locale)) {
        let primary = locale.primary_language();
        let regional = locale.region().map(|region| format!("{primary}-{region}"));
        let code = if primary == "zh" && locale.script() == Some("Hant") {
            "zh-tw"
        } else if primary == "zh" && locale.script() == Some("Hans") {
            "zh-cn"
        } else {
            regional.as_deref().filter(|regional| translation_languages().any(|(code, _)| code.eq_ignore_ascii_case(regional))).unwrap_or(primary)
        };
        if let Some(language) = parse_language_tag(code).filter(|language| !languages.contains(language)) {
            languages.push(language);
        }
    }
    // Layout IDs are not language tags: XKB's "se" means Swedish, while
    // BCP 47's "se" means Northern Sami. Match the reported language name.
    let layout = cx.keyboard_layout();
    let keyboard = layout.name().split('(').next().unwrap_or_default().trim();
    if let Some(language) = translation_languages().find(|(_, name)| name.eq_ignore_ascii_case(keyboard)).and_then(|(code, _)| parse_language_tag(code)).filter(|language| !languages.contains(language)) {
        languages.push(language);
    }
    if languages.is_empty() {
        languages.push(LanguageTag::parse("en").expect("fixed language tag"));
    }
    languages
}

pub(super) fn picker(source: bool, current: Option<&LanguageTag>, bounds: Option<Bounds<Pixels>>, window: &mut Window, cx: &mut Context<TranslationPopup>) -> AnyElement {
    let label = current.map_or_else(|| text!(reader::choose_language).to_owned(), language_label);
    let id = if source { "translation-source" } else { "translation-target" };
    let open_bounds = window.use_keyed_state((id, 1usize), cx, |_, _| None::<Bounds<Pixels>>);
    let bounds = (*open_bounds.read(cx)).or(bounds).map(|mut bounds| {
        let safe = window.safe_viewport_bounds();
        let top = safe.top() + px(12.0);
        let bottom = safe.bottom() - px(12.0);
        bounds.size.height = px(400.0).min((bottom - top).max(px(1.0)));
        bounds.origin.y = bounds.origin.y.clamp(top, (bottom - bounds.size.height).max(top));
        bounds
    });
    let choices = language_choices(cx);
    let labels = choices.iter().map(|(_, label)| label.clone()).collect();
    let trigger = components::action_button((id, 1usize), label).w_full().min_w_0().child(Icon::new(IconName::ChevronDown));
    components::SearchablePicker::new(labels, text!(reader::filter_languages))
        .empty_message(text!(reader::no_languages_found))
        .popover(
            id,
            trigger,
            lookup_picker_options(bounds, window),
            window,
            cx,
            move |owner, choice, _, cx| {
                if let Some(index) = choice {
                    owner.select_language(source, choices[index].0.clone(), cx);
                }
            },
            move |owner, open, cx| {
                open_bounds.update(cx, |saved, _| *saved = open.then_some(bounds).flatten());
                owner.language_picker_open = open;
                cx.notify();
            },
        )
        .flex_1()
        .min_w_0()
        .into_any_element()
}

fn language_choices(cx: &App) -> Vec<(LanguageTag, String)> {
    let system = system_languages(cx);
    let mut choices = translation_languages().filter_map(|(code, label)| Some((parse_language_tag(code)?, label.to_owned()))).collect::<Vec<_>>();
    for code in &system {
        if !choices.iter().any(|(key, _)| key == code) {
            choices.push((code.clone(), language_label(code)));
        }
    }
    choices.sort_by_key(|(code, _)| system.iter().position(|language| language == code).unwrap_or(system.len()));
    choices
}
