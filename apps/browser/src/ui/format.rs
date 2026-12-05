//! Shared formatting for counts, storage figures, and durations.

use ui_text::text;

/// Book and folder counts use explicit translated singular and plural nouns.
pub(crate) fn selection_count(folders: usize, books: usize) -> String {
    let plural = |count: usize, one: &str, many: &str| format!(text!(browse::item_count), if count == 1 { one } else { many }, count = count);
    match (folders, books) {
        (0, books) => plural(books, text!(browse::book_noun), text!(browse::books_plural)),
        (folders, 0) => plural(folders, text!(browse::folder_noun), text!(browse::folders_plural)),
        (folders, books) => format!(text!(browse::and), plural(folders, text!(browse::folder_noun), text!(browse::folders_plural)), plural(books, text!(browse::book_noun), text!(browse::books_plural))),
    }
}

pub(crate) fn format_storage_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", text!(browse::kb), text!(browse::mb), text!(browse::gb), text!(browse::tb), text!(browse::pb)];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1_000.0 && unit < UNITS.len() - 1 {
        value /= 1_000.0;
        unit += 1;
    }
    if unit == 0 {
        format!(text!(browse::bytes_b), bytes = bytes)
    } else if value < 10.0 {
        format!(text!(browse::value), UNITS[unit], value = value)
    } else {
        format!(text!(browse::value_2), UNITS[unit], value = value)
    }
}

pub(crate) fn download_byte_progress(downloaded: u64, total: Option<u64>) -> (Option<u8>, String) {
    let received = format_storage_bytes(downloaded);
    match total.filter(|size| *size > 0) {
        Some(total) => (Some(((u128::from(downloaded) * 100 / u128::from(total)).min(100)) as u8), format!(text!(browse::received_of), format_storage_bytes(total), received = received)),
        None => (None, format!(text!(browse::received_downloaded), received = received)),
    }
}

/// "12 h 41 min", for a fact read at a glance rather than a clock read against a
/// playhead — the player's `0:41:05` answers a different question.
pub(crate) fn spoken_duration(duration_ms: u64) -> String {
    let minutes = duration_ms / 60_000;
    let hours = minutes / 60;
    let minutes = minutes % 60;
    match (hours, minutes) {
        // Rounded up rather than down, so a chapter that plays for forty
        // seconds is not described as taking no time at all.
        (0, 0) => text!(browse::count_1_min).to_owned(),
        (0, minutes) => format!(text!(settings::min), minutes = minutes),
        (hours, 0) => format!(text!(common::hours_h), hours = hours),
        (hours, minutes) => format!(text!(browse::hours_h_minutes_min), hours = hours, minutes = minutes),
    }
}

#[cfg(test)]
mod tests {
    use super::download_byte_progress;

    #[test]
    fn byte_counts_cover_known_unknown_and_oversized_responses() {
        assert_eq!(download_byte_progress(24_000_000, Some(120_000_000)), (Some(20), "24.0 MB of 120.0 MB".into()));
        assert_eq!(download_byte_progress(1024, None), (None, "1.02 KB downloaded".into()));
        assert_eq!(download_byte_progress(0, Some(0)), (None, "0 B downloaded".into()));
        assert_eq!(download_byte_progress(120, Some(100)), (Some(100), "120 B of 100 B".into()));
        assert_eq!(download_byte_progress(u64::MAX, Some(u64::MAX)).0, Some(100));
    }
}
