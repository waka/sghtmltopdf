//! Splitting a grid container across pages by row band.
use super::super::block::{shift_box_y, FragmentationHints, LaidOutBox, LaidOutContent};
use super::super::grid::{LaidOutGrid, LaidOutGridRow};
use super::overflow::{row_fit_bottom, Overflow};
use super::tall_line::{is_taller_than_a_page, line_first_piece_bottom, split_tall_line};
use super::{
    border_box_bottom, current_page_is_occupied, fragment_layout, margin_box_top, new_page,
    truncated_top_margin, visible_bottom, PaginationState, SplitContainer, OVERFLOW_EPSILON,
};

/// The items of a row band whose content may overflow the band. In a band an item spans the
/// bottom of, an item with nothing overflowing its own box is left out: it reaches the bands
/// below because it spans them.
fn overflowing_items(row: &LaidOutGridRow) -> impl Iterator<Item = &LaidOutBox> + Clone {
    row.items.iter().filter(|item| {
        !row.spans_bottom || visible_bottom(item) > border_box_bottom(item) + OVERFLOW_EPSILON
    })
}

/// [`row_fit_bottom`] for a row band.
pub(super) fn grid_row_fit_bottom(row: &LaidOutGridRow, page_height: f32) -> f32 {
    row_fit_bottom(overflowing_items(row), row.top, row.bottom, page_height)
}

/// The last of the row bands from `first` on that items join, when these are taller than a page
/// together and so have to be split through their items. Down to where the items reach, since
/// `spans_bottom` is only set on the first of the bands an item spans.
fn tall_run_end(rows: &[LaidOutGridRow], first: usize, page_height: f32) -> Option<usize> {
    let mut reach = f32::MIN;
    let last = (first..rows.len())
        .find(|&i| {
            reach = rows[i]
                .items
                .iter()
                .map(|item| margin_box_top(item) + item.layout.margin_box_height())
                .fold(reach, f32::max);
            reach <= rows[i].bottom + OVERFLOW_EPSILON
        })
        .unwrap_or(rows.len() - 1);
    is_taller_than_a_page(rows[last].bottom - rows[first].top, page_height).then_some(last)
}

/// Whether a grid that does not fit in what is left of the page is split rather than moved
/// whole: between its row bands, or through a single one that is taller than a page or whose
/// content overflows it.
pub(super) fn grid_can_be_split(grid: &LaidOutGrid, page_height: f32) -> bool {
    grid.rows.len() > 1
        || single_row_overflows(grid, page_height)
        || (!grid.rows.is_empty() && tall_run_end(&grid.rows, 0, page_height).is_some())
}

/// The absolute Y that has to be above the bottom of the page for the grid to start at, or go
/// on from, the row band `first`: the lowest [`grid_row_fit_bottom`] of the bands down to the
/// next one the page can break after. When those do not fit a page together, only what does is
/// asked for: the bands without their overflow, or else, as they are split through their items,
/// the first piece of those.
pub(super) fn grid_run_fit_bottom(rows: &[LaidOutGridRow], first: usize, page_height: f32) -> f32 {
    if let Some(last) = tall_run_end(rows, first, page_height) {
        let items = rows[first..=last].iter().flat_map(|row| &row.items);
        return line_first_piece_bottom(items, rows[first].top, page_height);
    }
    let own = grid_row_fit_bottom(&rows[first], page_height);
    if !rows[first].spans_bottom {
        return own;
    }
    let last = (first..rows.len())
        .find(|&i| !rows[i].spans_bottom)
        .unwrap_or(rows.len() - 1);
    let run = &rows[first..=last];
    let with_overflow = run
        .iter()
        .map(|row| grid_row_fit_bottom(row, page_height))
        .fold(own, f32::max);
    let by_height = run.iter().map(|row| row.bottom).fold(own, f32::max);
    [with_overflow, by_height]
        .into_iter()
        .find(|bottom| bottom - rows[first].top <= page_height + OVERFLOW_EPSILON)
        .unwrap_or(own)
}

/// Whether the grid is a single row band that fits a page by its own height, with content that
/// overflows it.
fn single_row_overflows(grid: &LaidOutGrid, page_height: f32) -> bool {
    matches!(grid.rows.as_slice(), [row]
        if row.bottom - row.top <= page_height
            && overflowing_items(row)
                .any(|item| visible_bottom(item) > row.bottom + OVERFLOW_EPSILON))
}

/// Place a grid container across pages by row band. The same "assemble a fragment and settle
/// it" structure as `place_table`, with the row band as the unit.
///
/// No split happens at a boundary where an item spans the bottom of the band (a grid item
/// spanning several rows), the same as a table's `rowspan`.
///
/// Bands that cannot be parted and are taller than a page together are split through their
/// items, side by side (see [`split_tall_line`]).
///
/// Content that overflows the items of a band past the bottom of the page goes on to the next
/// pages, and the bands below follow it there.
pub(super) fn place_grid(
    container: &SplitContainer,
    grid: &mut LaidOutGrid,
    page_height: f32,
    state: &mut PaginationState<'_>,
    cursor: &mut f32,
) {
    let top_extra = container.top_extra();
    let bottom_extra = container.layout.padding.bottom
        + container.layout.border.bottom
        + container.layout.margin.bottom;

    let mut pending: Vec<LaidOutGridRow> = Vec::new();
    let mut shift = 0.0f32;
    let mut fragment_top = 0.0f32;
    let mut is_first_fragment = true;
    // What the bands in `pending` put on the pages after this one.
    let mut overflow = Overflow::default();

    // Before the first fragment, reserve the container's own top margin, border and padding
    // (handled the same way as in `place_split`/`place_table`).
    *cursor += top_extra;

    let mut index = 0;
    while index < grid.rows.len() {
        let row = &grid.rows[index];
        // With an item carried over from the previous band, no cut is possible at that boundary.
        let can_break_before = index > 0 && !grid.rows[index - 1].spans_bottom;
        // Only read where the page can break before the band.
        let fit_bottom = if index == 0 || can_break_before {
            grid_run_fit_bottom(&grid.rows, index, page_height)
        } else {
            row.bottom
        };

        if !overflow.is_empty() && can_break_before {
            flush_grid_fragment(
                container,
                &mut pending,
                fragment_top,
                *cursor,
                is_first_fragment,
                false,
                state,
            );
            is_first_fragment = false;
            overflow.place_after_fragment(container, state, cursor);
        }

        if pending.is_empty() {
            fragment_top = *cursor;
            shift = row.top - *cursor;

            // When the first row of a fragment does not fit in what is left of
            // the page, start at the top of the next one rather than overflow
            // (without this, a row laid down at the bottom of the page loses its
            // lower half). A row too tall for an empty page is placed as it is,
            // so that pagination keeps moving forward.
            if fit_bottom - shift > page_height && current_page_is_occupied(state) {
                new_page(state, cursor);
                // Still the first fragment: its top margin, border and padding were reserved
                // on the page just left, so reserve them again on this one.
                if is_first_fragment {
                    *cursor += top_extra
                        - truncated_top_margin(state, *cursor, container.layout.margin.top);
                }
                fragment_top = *cursor;
                shift = row.top - *cursor;
            }
        }

        if fit_bottom - shift > page_height && !pending.is_empty() && can_break_before {
            flush_grid_fragment(
                container,
                &mut pending,
                fragment_top,
                *cursor,
                is_first_fragment,
                false,
                state,
            );
            is_first_fragment = false;
            new_page(state, cursor);
            fragment_top = *cursor;
            shift = row.top - *cursor;
        }

        let tall_run = (index == 0 || can_break_before)
            .then(|| tall_run_end(&grid.rows, index, page_height))
            .flatten();
        if let Some(run_end) = tall_run {
            let run = &mut grid.rows[index..=run_end];
            let (run_top, run_bottom) = (run[0].top, run[run.len() - 1].bottom);
            let items = run
                .iter_mut()
                .flat_map(|row| std::mem::take(&mut row.items))
                .collect();
            let mut split = split_tall_line(
                items,
                run_top,
                run_bottom,
                run_top - shift,
                page_height,
                current_page_is_occupied(state) || !pending.is_empty(),
            );
            overflow = Overflow::from_pages(split.pages.split_off(split.end_page + 1));
            *cursor = run_top - shift;
            for (page, items) in split.pages.into_iter().enumerate() {
                if page > 0 {
                    flush_grid_fragment(
                        container,
                        &mut pending,
                        fragment_top,
                        *cursor,
                        is_first_fragment,
                        false,
                        state,
                    );
                    is_first_fragment = false;
                    new_page(state, cursor);
                    fragment_top = *cursor;
                }
                let bottom = if page == split.end_page {
                    split.end
                } else {
                    page_height
                };
                pending.push(LaidOutGridRow {
                    items,
                    top: *cursor,
                    bottom,
                    spans_bottom: false,
                });
                *cursor = bottom;
            }
            // The bands below go on from where the split ones end.
            shift = run_bottom - *cursor;
            index = run_end + 1;
            continue;
        }

        let row = &grid.rows[index];
        let mut placed = shift_grid_row_y(row, shift);
        let overflows = |item: &LaidOutBox| visible_bottom(item) - shift > page_height;
        if row.bottom - shift <= page_height && overflowing_items(row).any(overflows) {
            split_overflow(&mut placed, page_height, &mut overflow);
        }
        pending.push(placed);
        *cursor = row.bottom - shift;
        index += 1;
    }

    flush_grid_fragment(
        container,
        &mut pending,
        fragment_top,
        *cursor,
        is_first_fragment,
        true,
        state,
    );
    overflow.place_after_fragment(container, state, cursor);
    *cursor += bottom_extra;
}

/// Split the items of `row`, already in the coordinates of its page, that content overflows
/// past the bottom of that page. Each is replaced by what it leaves on the page.
fn split_overflow(row: &mut LaidOutGridRow, page_height: f32, overflow: &mut Overflow) {
    let spans_bottom = row.spans_bottom;
    for mut item in std::mem::take(&mut row.items) {
        let bottom = visible_bottom(&item);
        let spans_only = spans_bottom && bottom <= border_box_bottom(&item) + OVERFLOW_EPSILON;
        if bottom > page_height && !spans_only {
            let top = margin_box_top(&item);
            row.items
                .extend(overflow.split(&mut item, top, page_height, |boxes| boxes));
        } else {
            row.items.push(item);
        }
    }
}

/// Translates a row band, and the items inside it, along Y. As in `shift_box_y`,
/// `delta` is the amount to subtract (absolute y minus in-page y).
fn shift_grid_row_y(row: &LaidOutGridRow, delta: f32) -> LaidOutGridRow {
    LaidOutGridRow {
        items: row
            .items
            .iter()
            .map(|item| shift_box_y(item, delta))
            .collect(),
        top: row.top - delta,
        bottom: row.bottom - delta,
        spans_bottom: row.spans_bottom,
    }
}

/// Push the row bands `place_grid` assembled onto the page as one fragment.
fn flush_grid_fragment(
    container: &SplitContainer,
    rows: &mut Vec<LaidOutGridRow>,
    fragment_top: f32,
    fragment_bottom: f32,
    is_first: bool,
    is_last: bool,
    state: &mut PaginationState<'_>,
) {
    if rows.is_empty() {
        return;
    }

    // `fragment_top`/`fragment_bottom` already bound the content: the caller reserves the top
    // margin, border and padding before the first fragment and the bottom ones after the
    // last, so the decoration is sliced the same way as in `place_split`.
    let layout = fragment_layout(
        &container.layout,
        fragment_top,
        fragment_bottom,
        is_first,
        is_last,
    );

    let fragment = LaidOutBox {
        node: container.node,
        layout,
        fragmentation: FragmentationHints::default(),
        is_float: false,
        marker: None,
        has_visible_decoration: container.has_visible_decoration,
        content: LaidOutContent::Grid(LaidOutGrid {
            rows: std::mem::take(rows),
        }),
        link: container.link.clone(),
    };
    state.active_mut().boxes.push(fragment);
}
