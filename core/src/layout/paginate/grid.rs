//! Splitting a grid container across pages by row band.
use super::super::block::{shift_box_y, FragmentationHints, LaidOutBox, LaidOutContent};
use super::super::geometry::Layout;
use super::super::grid::{LaidOutGrid, LaidOutGridRow};
use super::overflow::{row_fit_bottom, Overflow};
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
fn grid_row_fit_bottom(row: &LaidOutGridRow, page_height: f32) -> f32 {
    row_fit_bottom(overflowing_items(row), row.top, row.bottom, page_height)
}

/// The row bands in runs the page may only break between: the bands that items join by spanning
/// the boundaries between them. `first_page_height` is the height the first run has on a page,
/// below what the container puts above it.
///
/// A run no page can hold has to break somewhere, or what does not fit is lost. It is parted
/// where no item starts in the band above and goes on below it: an item that started further
/// up has most likely drawn its content by there (a sidebar beside many rows).
fn unbreakable_runs(
    rows: &[LaidOutGridRow],
    first_page_height: f32,
    page_height: f32,
) -> impl Iterator<Item = &[LaidOutGridRow]> {
    rows.chunk_by(|row, _| row.spans_bottom)
        .enumerate()
        .flat_map(move |(index, run)| {
            let available = if index == 0 {
                first_page_height
            } else {
                page_height
            };
            let height = run[run.len() - 1].bottom - run[0].top;
            let fits_a_page = height <= available + OVERFLOW_EPSILON;
            run.chunk_by(move |row, _| fits_a_page || starts_spanning_item(row))
        })
}

/// Whether an item that starts in the band `row` goes on below it.
fn starts_spanning_item(row: &LaidOutGridRow) -> bool {
    row.items.iter().any(|item| {
        margin_box_top(item) + item.layout.margin_box_height() > row.bottom + OVERFLOW_EPSILON
    })
}

/// The absolute Y that has to be above the bottom of the page for the grid `container` to start
/// on it: [`run_fit_bottom`] of its first run of row bands.
pub(super) fn grid_fit_bottom(container: &Layout, grid: &LaidOutGrid, page_height: f32) -> f32 {
    let first_page_height = page_height - container.border.top - container.padding.top;
    unbreakable_runs(&grid.rows, first_page_height, page_height)
        .next()
        .map_or(container.content.y, |run| run_fit_bottom(run, page_height))
}

/// The absolute Y that has to be above the bottom of the page for the row bands of `run`, which
/// the page cannot break between, to be placed on it: their lowest [`grid_row_fit_bottom`]. When
/// they do not fit a page together, only what does is asked for: the bands without their
/// overflow, or else the first band alone.
fn run_fit_bottom(run: &[LaidOutGridRow], page_height: f32) -> f32 {
    let own = grid_row_fit_bottom(&run[0], page_height);
    let with_overflow = run
        .iter()
        .map(|row| grid_row_fit_bottom(row, page_height))
        .fold(own, f32::max);
    let by_height = run.iter().map(|row| row.bottom).fold(own, f32::max);
    [with_overflow, by_height]
        .into_iter()
        .find(|bottom| bottom - run[0].top <= page_height + OVERFLOW_EPSILON)
        .unwrap_or(own)
}

/// Whether the grid is a single row band that fits a page by its own height, with content that
/// overflows it.
pub(super) fn single_row_overflows(grid: &LaidOutGrid, page_height: f32) -> bool {
    matches!(grid.rows.as_slice(), [row]
        if row.bottom - row.top <= page_height
            && overflowing_items(row)
                .any(|item| visible_bottom(item) > row.bottom + OVERFLOW_EPSILON))
}

/// Place a grid container across pages by row band. The same "assemble a fragment and settle
/// it" structure as `place_table`, with the row band as the unit.
///
/// No split happens at a boundary where an item spans the bottom of the band (a grid item
/// spanning several rows), the same as a table's `rowspan`, unless no page can hold the bands
/// joined that way (see [`unbreakable_runs`]).
///
/// Content that overflows the items of a band past the bottom of the page goes on to the next
/// pages, and the bands below follow it there.
pub(super) fn place_grid(
    container: &SplitContainer,
    grid: &LaidOutGrid,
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

    // The height the first run has on a page: on the next one, where the top margin is
    // truncated, or, when the grid is not moved there, on this one.
    let first_page_height = if current_page_is_occupied(state) {
        page_height - container.layout.border.top - container.layout.padding.top
    } else {
        page_height - *cursor
    };

    for run in unbreakable_runs(&grid.rows, first_page_height, page_height) {
        let run_top = run[0].top;
        let fit_bottom = run_fit_bottom(run, page_height);

        if !overflow.is_empty() {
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
            shift = run_top - *cursor;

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
                shift = run_top - *cursor;
            }
        }

        if fit_bottom - shift > page_height && !pending.is_empty() {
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
            shift = run_top - *cursor;
        }

        for row in run {
            let mut placed = shift_grid_row_y(row, shift);
            let overflows = |item: &LaidOutBox| visible_bottom(item) - shift > page_height;
            if row.bottom - shift <= page_height && overflowing_items(row).any(overflows) {
                split_overflow(&mut placed, page_height, &mut overflow);
            }
            pending.push(placed);
            *cursor = row.bottom - shift;
        }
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
