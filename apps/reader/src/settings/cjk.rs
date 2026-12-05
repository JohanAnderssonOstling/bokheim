//! Recognize CJK books and select their preview using structured BCP 47 metadata.

use language_tags::LanguageTag;

/// Declared language controls the font setting; glyph fallback is independent.
pub(crate) fn preview_for_languages(languages: &[String]) -> Option<&'static str> {
    languages.iter().filter_map(|language| LanguageTag::parse(language.trim()).ok()).find_map(|tag| preview_for_tag(&tag))
}

fn preview_for_tag(tag: &LanguageTag) -> Option<&'static str> {
    let script = tag.script();
    // An explicit script takes precedence, including romanized CJK text.
    match script {
        Some("Jpan" | "Hira" | "Kana") => return Some("あ漢"),
        Some("Kore" | "Hang" | "Jamo") => return Some("한글"),
        Some("Hans") => return Some("汉字"),
        Some("Hant" | "Hani" | "Hanb" | "Bopo") | None => {}
        Some(_) => return None,
    }
    match tag.primary_language() {
        "ja" => Some("あ漢"),
        "ko" => Some("한글"),
        "zh" | "cmn" | "yue" | "nan" | "hak" | "wuu" | "gan" | "hsn" | "lzh" => Some(match (script, tag.region(), tag.primary_language(), tag.extended_language()) {
            (_, Some("HK" | "MO" | "TW"), _, _) | (Some("Hant" | "Bopo"), _, _, _) | (_, None, "yue", _) | (_, None, _, Some("yue")) => "漢字",
            _ => "汉字",
        }),
        _ => match script {
            Some("Hant" | "Bopo") => Some("漢字"),
            Some("Hani" | "Hanb") => Some("汉字"),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use book_content::BookFormat;
    use html_pipeline_tools::BookSource;
    use std::io::{Cursor, Write};

    fn book(language: Option<&str>, chapter: &str) -> BookSource {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        let language = language.map(|tag| format!("<dc:language>{tag}</dc:language>")).unwrap_or_default();
        let package = format!(
            "<package xmlns='http://www.idpf.org/2007/opf'><metadata xmlns:dc='http://purl.org/dc/elements/1.1/'>{language}</metadata><manifest><item id='chapter' href='chapter.xhtml' media-type='application/xhtml+xml'/></manifest><spine><itemref idref='chapter'/></spine></package>"
        );
        for (name, bytes) in [("META-INF/container.xml", "<container><rootfiles><rootfile full-path='content.opf'/></rootfiles></container>"), ("content.opf", package.as_str()), ("chapter.xhtml", chapter)] {
            zip.start_file(name, options).unwrap();
            zip.write_all(bytes.as_bytes()).unwrap();
        }
        BookSource::from_reader(BookFormat::Epub, zip.finish().unwrap()).unwrap()
    }

    #[test]
    fn cjk_controls_require_declared_book_language() {
        let chapter = "<html xml:lang='ja'><body>日本語の本を読みます。</body></html>";
        for language in [None, Some("und"), Some("invalid_tag"), Some("en"), Some("ar"), Some("he")] {
            assert_eq!(preview_for_languages(book(language, chapter).languages()), None, "{language:?}");
        }
    }

    #[test]
    fn metadata_selects_the_profile_independently_of_chapter_text() {
        for chapter in ["<body>A book in English.</body>", "<body><img src='cover.png'/></body>"] {
            assert_eq!(preview_for_languages(book(Some("ja"), chapter).languages()), Some("あ漢"));
            assert_eq!(preview_for_languages(book(Some("zh-Hant"), chapter).languages()), Some("漢字"));
        }
    }

    #[test]
    fn cjk_detection_follows_bcp47_script_and_region() {
        for (tag, expected) in [
            ("JA-jp", "あ漢"),
            ("ko-KR", "한글"),
            ("zh", "汉字"),
            ("zh-Hans-TW", "汉字"),
            ("zh-Hant-CN", "漢字"),
            ("zh-TW", "漢字"),
            ("zh-Hant-HK", "漢字"),
            ("zh-MO", "漢字"),
            ("yue", "漢字"),
            ("zh-yue", "漢字"),
            ("und-Jpan", "あ漢"),
            ("und-Hang", "한글"),
        ] {
            assert_eq!(preview_for_languages(&[tag.into()]), Some(expected), "{tag}");
        }
    }

    #[test]
    fn latin_and_rtl_metadata_do_not_enable_cjk_controls() {
        for tag in ["en", "sv-SE", "ar", "he", "ja-Latn", "zh-Latn", "not_a_tag"] {
            assert_eq!(preview_for_languages(&[tag.into()]), None, "{tag}");
        }
        assert_eq!(preview_for_languages(&[]), None);
        assert_eq!(preview_for_languages(&["invalid_tag".into(), "en".into(), "ja".into()]), Some("あ漢"));
    }
}
