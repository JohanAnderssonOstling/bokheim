//! Pure paginator geometry. This module does not render or retain GPUI
//! elements; it turns explicit groups into stable canonical rows.
//!
//! Grid groups resolve a column count and shared width. Intrinsic groups pack
//! measured child widths in reading order with fixed gaps. Both use the same
//! row-height budget for pagination.

use super::slots::Slots;
use gpui::{Bounds, Pixels, point, px, size};
use std::ops::Range;

use super::{AssignmentDirection, PaginatorData, PaginatorGroupPolicy};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupGeometry {
    pub group_index: usize,
    pub columns: usize,
    pub child_width: Pixels,
    /// The resolved gap between two children.
    pub column_gap: Pixels,
    /// The margin before the first child: zero for a left-aligned group, one
    /// gap for a stretched one, whose children already fill the rest.
    pub leading: Pixels,
}

pub(super) struct AssignedRow {
    pub(super) group_index: usize,
    pub(super) items: Vec<PageItem>,
    pub(super) height: Pixels,
    pub(super) column_gap: Pixels,
}

pub(super) struct PageItem {
    pub(super) child_index: usize,
    pub(super) bounds: Bounds<Pixels>,
}

/// Fits one group into `available_width`.
///
/// The column count always comes from the base width, never from the width a
/// child ends up drawn at: stretching must not change how many fit, or it
/// would feed back on itself. Every group resolves its grid across the full
/// available width, regardless of its child count, so short and wrapped groups
/// share the same child widths and gaps for a given policy.
///
/// The result is one width per group per viewport, which is what lets row
/// heights — including aspect-ratio ones, which follow the stretched width —
/// be known without measuring anything.
pub fn group_geometry(policy: PaginatorGroupPolicy, group_index: usize, available_width: Pixels, rem_size: Pixels) -> GroupGeometry {
    // The group's own margin comes off the top, so everything below — the column
    // count, the stretch, the ceiling — divides the width the children actually
    // get. Adding it afterwards would push the last child past the edge.
    let inset = f32::from(policy.edge_inset).max(0.0);
    let available = (f32::from(available_width) - inset * 2.0).max(1.0);
    // A child never exceeds the row it sits in, so a window narrower than one
    // declared width degrades to a single shrunken column rather than overflow.
    if policy.intrinsic {
        return GroupGeometry { group_index, columns: 1, child_width: px(available), column_gap: policy.column_gap, leading: px(inset) };
    }
    let base_width = f32::from(policy.width.width(rem_size)).max(1.0).min(available);
    let column_gap = f32::from(policy.column_gap);
    let fit_width = if policy.maximum_width.is_some() && !policy.inset_edges { available + column_gap } else { available - column_gap };
    let columns_at = |width: f32| ((fit_width / (width + column_gap)).floor() as usize).max(1).min(u16::MAX as usize);
    // Respect the group's minimum column count on narrow windows by shrinking
    // children only when their preferred widths cannot fit.
    let fit = columns_at(base_width).max(policy.minimum_columns);

    let columns = fit;
    let gap_count = if policy.inset_edges { columns + 1 } else { columns - 1 };
    let fitted_width = ((available - column_gap * gap_count as f32) / columns as f32).max(1.0);
    let maximum_width = policy.maximum_width.map(|width| f32::from(width.width(rem_size)).max(base_width));
    let child_width = maximum_width.map_or(fitted_width, |maximum| maximum.min(fitted_width));
    let column_gap = if policy.maximum_width.is_some() && gap_count > 0 && !policy.pack_start { ((available - child_width * columns as f32) / gap_count as f32).max(column_gap) } else { column_gap };
    let occupied = columns as f32 * child_width + (columns.saturating_sub(1)) as f32 * column_gap;
    let leading = if policy.inset_edges { ((available - occupied) / 2.0).max(column_gap) } else { 0.0 };
    GroupGeometry { group_index, columns, child_width: px(child_width), column_gap: px(column_gap), leading: px(leading + inset) }
}

pub(super) fn group_geometries(data: &PaginatorData, available_width: Pixels, rem_size: Pixels) -> Vec<GroupGeometry> {
    data.groups.iter().enumerate().map(|(group_index, group)| group_geometry(group.policy, group_index, available_width, rem_size)).collect()
}

fn item_width(data: &PaginatorData, widths: &Slots<Pixels>, geometry: GroupGeometry, index: usize) -> Pixels {
    if data.groups[geometry.group_index].policy.intrinsic { widths.get(index).copied().unwrap_or_default().max(px(1.0)).min(geometry.child_width) } else { geometry.child_width }
}

/// One shared size resolution for paging, rendering and retained previews.
fn resolve_row(data: &PaginatorData, widths: &Slots<Pixels>, geometry: GroupGeometry, children: Range<usize>, rem_size: Pixels) -> AssignedRow {
    let policy = data.groups[geometry.group_index].policy;
    let column = if policy.intrinsic { 0 } else { (children.start - data.groups[geometry.group_index].start) % geometry.columns };
    let mut x = geometry.leading + (geometry.child_width + geometry.column_gap) * column as f32;
    let items: Vec<_> = children
        .map(|child_index| {
            let width = item_width(data, widths, geometry, child_index);
            let height = data.children[child_index].sizing.unwrap_or(policy.sizing).height(width, rem_size);
            let height = data.measured_heights.borrow().get(&child_index).filter(|measurement| f32::from(measurement.size.width - width).abs() < 1.0 && measurement.rem_size == rem_size).map_or(height, |measurement| measurement.size.height);
            let item = PageItem { child_index, bounds: Bounds::new(point(x, Pixels::ZERO), size(width, height)) };
            x += width + geometry.column_gap;
            item
        })
        .collect();
    let height = items.iter().map(|item| item.bounds.size.height).fold(px(1.0), Pixels::max);
    AssignedRow { group_index: geometry.group_index, items, height, column_gap: geometry.column_gap }
}

/// Locate the starting group once, then retain it until a row crosses its end.
pub(super) fn forward_rows<'a>(data: &'a PaginatorData, widths: &'a Slots<Pixels>, geometries: &'a [GroupGeometry], start: usize, rem_size: Pixels) -> impl Iterator<Item = AssignedRow> + 'a {
    let mut next_child = start;
    let mut group_index = data.group_index_for_child(start).unwrap_or(data.groups.len());
    std::iter::from_fn(move || {
        let group = *data.groups.get(group_index)?;
        let geometry = geometries[group_index];
        debug_assert_eq!(geometry.group_index, group_index);
        let row_start = next_child;
        let mut row_end = row_start;
        let mut x = geometry.leading;
        // Grid rows retain their boundaries even when a restored position
        // starts partway through one. Reverse paging resolves the same rows.
        let end = if group.policy.intrinsic { group.end } else { row_start.saturating_add(geometry.columns - (row_start - group.start) % geometry.columns).min(group.end) };
        while row_end < end {
            let width = item_width(data, widths, geometry, row_end);
            if row_end > row_start && group.policy.intrinsic && x + width > geometry.leading + geometry.child_width {
                break;
            }
            x += width + geometry.column_gap;
            row_end += 1;
        }
        next_child = row_end;
        let row = resolve_row(data, widths, geometry, row_start..row_end, rem_size);
        if row_end == group.end {
            group_index += 1;
        }
        Some(row)
    })
}

/// Normalizes an exact child range forward, retaining partial boundary rows.
pub(super) fn forward_rows_in_range(data: &PaginatorData, widths: &Slots<Pixels>, geometries: &[GroupGeometry], start: usize, end: usize, rem_size: Pixels) -> Vec<AssignedRow> {
    let end = end.min(data.children.len());
    let mut rows = Vec::new();
    if start >= end {
        return rows;
    }
    for mut row in forward_rows(data, widths, geometries, start, rem_size) {
        let reaches_end = row.items.last().is_some_and(|item| item.child_index + 1 >= end);
        row.items.retain(|item| item.child_index < end);
        row.height = row.items.iter().map(|item| item.bounds.size.height).fold(px(1.0), Pixels::max);
        rows.push(row);
        if reaches_end {
            break;
        }
    }
    rows
}

/// The vertical gap separating two rows. Rows from different groups take the
/// larger of the two policies so neither group is crowded at the boundary.
pub(super) fn gap_between(data: &PaginatorData, previous_group: usize, next_group: usize) -> Pixels {
    px(f32::from(data.groups[previous_group].policy.row_gap).max(f32::from(data.groups[next_group].policy.row_gap)))
}

pub(super) fn page_rows(data: &PaginatorData, widths: &Slots<Pixels>, geometries: &[GroupGeometry], direction: AssignmentDirection, child_offset: usize, available_height: Pixels, rem_size: Pixels) -> Vec<AssignedRow> {
    match direction {
        AssignmentDirection::Forward => forward_page_rows(data, widths, geometries, child_offset, available_height, rem_size),
        AssignmentDirection::Backward => backward_page_rows(data, widths, geometries, child_offset, available_height, rem_size),
    }
}

fn forward_page_rows(data: &PaginatorData, widths: &Slots<Pixels>, geometries: &[GroupGeometry], child_offset: usize, available_height: Pixels, rem_size: Pixels) -> Vec<AssignedRow> {
    let mut rows: Vec<AssignedRow> = Vec::new();
    let mut used = Pixels::ZERO;
    for row in forward_rows(data, widths, geometries, child_offset, rem_size) {
        let gap = rows.last().map_or(Pixels::ZERO, |previous| gap_between(data, previous.group_index, row.group_index));
        let next = used + gap + row.height;
        if !rows.is_empty() && next > available_height.max(px(1.0)) {
            break;
        }
        used = next;
        rows.push(row);
    }
    rows
}

/// The first child of a page that ends just before `page_end`. Resolve rows
/// from the end using the same child heights and gap budget as forward paging.
fn backward_page_start(data: &PaginatorData, widths: &Slots<Pixels>, geometries: &[GroupGeometry], page_end: usize, available_height: Pixels, rem_size: Pixels) -> usize {
    let mut start = page_end;
    let mut used = Pixels::ZERO;
    let mut adjacent_group = None;

    while let Some(group_index) = start.checked_sub(1).and_then(|child| data.group_index_for_child(child)) {
        let group = data.groups[group_index];
        let geometry = geometries[group_index];
        let mut left = group.start + (start - group.start - 1) / geometry.columns * geometry.columns;
        if group.policy.intrinsic {
            left = start;
            let mut occupied = Pixels::ZERO;
            while left > group.start {
                let width = item_width(data, widths, geometry, left - 1);
                let next = occupied + width + if left == start { Pixels::ZERO } else { geometry.column_gap };
                if left < start && next > geometry.child_width {
                    break;
                }
                occupied = next;
                left -= 1;
            }
        }
        let row = resolve_row(data, widths, geometry, left..start, rem_size);
        let gap = adjacent_group.map_or(Pixels::ZERO, |next| gap_between(data, group_index, next));
        let next = used + gap + row.height;
        // A page always contains at least one row, even in a short viewport.
        if adjacent_group.is_some() && next > available_height.max(px(1.0)) {
            break;
        }
        start = left;
        used = next;
        adjacent_group = Some(group_index);
    }
    start
}

/// Repack the chosen range forward so retained pages and previews resolve the
/// same rows. Intrinsic wrapping can regroup children; trim any resulting
/// overflow using the resolved heights as well.
fn backward_page_rows(data: &PaginatorData, widths: &Slots<Pixels>, geometries: &[GroupGeometry], child_offset: usize, available_height: Pixels, rem_size: Pixels) -> Vec<AssignedRow> {
    let page_end = child_offset.saturating_add(1).min(data.children.len());
    let start = backward_page_start(data, widths, geometries, page_end, available_height, rem_size);
    let mut rows = forward_rows_in_range(data, widths, geometries, start, page_end, rem_size);
    while rows.len() > 1 && rows_height(data, &rows) > available_height.max(px(1.0)) {
        rows.remove(0);
    }
    rows
}

fn rows_height(data: &PaginatorData, rows: &[AssignedRow]) -> Pixels {
    let mut height = Pixels::ZERO;
    for (index, row) in rows.iter().enumerate() {
        height += row.height;
        if let Some(next) = rows.get(index + 1) {
            height += gap_between(data, row.group_index, next.group_index);
        }
    }
    height
}
