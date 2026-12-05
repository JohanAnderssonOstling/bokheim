//! Missing rendered ranges within a book.
use std::ops::Range;

/// Select the missing part of an already measured paginator range.
pub(super) fn missing_range(slots: Range<usize>, total: usize, loaded: impl Fn(usize) -> bool) -> Option<Range<usize>> {
    let range = slots.start.min(total)..slots.end.min(total);
    let start = range.clone().find(|index| !loaded(*index))?;
    let last = range.rev().find(|index| !loaded(*index))?;
    Some(start..last + 1)
}
