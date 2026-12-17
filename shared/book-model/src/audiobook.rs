use std::time::Duration;

/// A chapter is an interval of the book-wide playback clock, in milliseconds.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AudiobookChapter {
    pub title: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

impl AudiobookChapter {
    pub fn start(&self) -> Duration {
        Duration::from_millis(self.start_ms)
    }

    pub fn end(&self) -> Duration {
        Duration::from_millis(self.end_ms)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ChapterOrigin {
    EmbeddedM4b,
    TrackFiles,
    CueSheet,
    Audnexus,
    FullAudiobookFallback,
}

/// Display cleanup for an audiobook entry, using its one-based position.
/// Keep the original stored heading as matching evidence.
pub fn audiobook_chapter_display_title(title: &str, position: usize) -> String {
    let spaced = title.replace('_', " ");
    let clean = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let digits = clean.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && clean[..digits].parse::<usize>().ok() == Some(position) {
        let remainder = &clean[digits..];
        if remainder.is_empty() {
            return format!("Chapter {position}");
        }
        let separator = |c: char| c.is_whitespace() || matches!(c, '.' | '-' | ':' | ')');
        if remainder.starts_with(separator) {
            let name = remainder.trim_start_matches(separator);
            if !name.is_empty() {
                return name.to_owned();
            }
        }
    }
    clean
}
