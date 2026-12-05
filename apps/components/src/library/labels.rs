//! Presentation labels for portable library choices.
use library_model::{BrowseBookSort, BrowseChipSort, BrowseLocation, HomeShelf, LibraryFileTypeFilter};
use ui_text::text;

pub const fn library_file_type_label(value: LibraryFileTypeFilter) -> &'static str {
    match value {
        LibraryFileTypeFilter::All => text!(browse::all),
        LibraryFileTypeFilter::Book => text!(browse::books),
        LibraryFileTypeFilter::Pdf => text!(browse::pdf),
        LibraryFileTypeFilter::Audiobook => text!(browse::audiobooks),
    }
}

pub const fn browse_chip_sort_label(value: BrowseChipSort) -> &'static str {
    match value {
        BrowseChipSort::Alphabetical => text!(browse::alphabetical),
        BrowseChipSort::BookCount => text!(browse::book_count_sort),
        BrowseChipSort::TitleDescending => browse_book_sort_label(BrowseBookSort::TitleDescending),
        BrowseChipSort::Size => browse_book_sort_label(BrowseBookSort::Size),
        BrowseChipSort::SizeDescending => browse_book_sort_label(BrowseBookSort::SizeDescending),
        BrowseChipSort::Availability => browse_book_sort_label(BrowseBookSort::Availability),
        BrowseChipSort::AvailabilityDescending => browse_book_sort_label(BrowseBookSort::AvailabilityDescending),
        BrowseChipSort::DefaultOrder => text!(browse::default_order),
    }
}

pub const fn browse_book_sort_label(value: BrowseBookSort) -> &'static str {
    match value {
        BrowseBookSort::Alphabetical => text!(browse::alphabetical),
        BrowseBookSort::RecentlyRead => text!(browse::recently_read),
        BrowseBookSort::TitleDescending => text!(browse::title_z_a),
        BrowseBookSort::Author => text!(browse::author_a_z),
        BrowseBookSort::AuthorDescending => text!(browse::author_z_a),
        BrowseBookSort::Format => text!(browse::format_a_z),
        BrowseBookSort::FormatDescending => text!(browse::format_z_a),
        BrowseBookSort::Size => text!(browse::smallest_first),
        BrowseBookSort::SizeDescending => text!(browse::largest_first),
        BrowseBookSort::Progress => text!(browse::least_read_first),
        BrowseBookSort::ProgressDescending => text!(browse::most_read_first),
        BrowseBookSort::Availability => text!(browse::cloud_first),
        BrowseBookSort::AvailabilityDescending => text!(browse::on_device_first),

        BrowseBookSort::DefaultOrder => text!(browse::default_order),
    }
}

/// Built-in shelves have local labels; other locations retain their stored names.
pub fn browse_location_label(location: BrowseLocation, name: &str) -> &str {
    match location {
        BrowseLocation::Home(Some(HomeShelf::RecentlyRead)) => text!(browse::recently_read),
        BrowseLocation::Home(Some(HomeShelf::Finished)) => text!(reader::finished),
        BrowseLocation::Home(Some(HomeShelf::RecentlyAdded)) => text!(browse::recently_added),
        _ => name,
    }
}
