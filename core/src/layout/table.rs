//! Layout of `display: table` elements (the content-based automatic column width algorithm).
//!
//! A simplified version of the automatic table layout in CSS2.1 section 17.5.2. Each cell's
//! "natural width" is measured (in practice, the width of its text laid out on one line with
//! no wrapping); the maximum natural width per column is taken; and the columns are scaled
//! proportionally to fit the width the table box was given (scaling up when that is larger).
//!
//! That width is decided by the caller (`resolve_box_geometry` in `block.rs`): a table with
//! a `width` is given that width, while a `width: auto` table shrinks to its content up to the
//! containing block (CSS2.1 17.5.2.2, see [`table_content_width`]). Only `table-layout: fixed`
//! and a percentage `<col>` width (see [`fills_containing_block`]) with `width: auto` still fill
//! the containing block.
//!
//! - `rowspan="0"` (HTML5's "extend to the end of the section" special value) is not supported and is treated as 1
//! - `border-collapse: collapse` only unifies how the borders are drawn; the layout
//!   calculation is identical to the separate model
//! - The natural width of a table, flex or grid nested inside a cell is approximated
//!   according to the meaning of its own axes (broken down in [`measure_natural_content_width`])
//! - Cell content that cannot provide a baseline for `vertical-align: baseline`
//!   (a nested table, a replaced element) falls back to the equivalent of `bottom`

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use crate::fonts::FontCollection;
use crate::html::NodeId;
use crate::style::{
    BorderCollapse, CaptionSide, ComputedStyle, FlexDirection, LengthPercentage,
    LengthPercentageOrAuto, MaxSize, RepeatCount, TableLayout, TrackComponent, TrackList,
    VerticalAlign,
};

use super::block::resolve_lpa_or_zero;
use super::block::{
    apply_replaced_element_auto_size, box_style, clamp_used_width, layout_box, layout_table_cell,
    resolve_border, resolve_lp, resolve_padding, shift_box_y, shift_box_y_in_place,
    shift_content_vertical, table_cell_min_height, to_content_box_width, CollapsedBoundary,
    FragmentationHints, LaidOutBox, LaidOutContent, LaidOutTable, LaidOutTableRow, PosCtx,
};
use super::box_tree::{
    BoxContent, ImageBoxContent, LayoutBox, TableBox, TableCell, TableRow, TableSection,
};
use super::float_ctx::FloatContext;
use super::inline::{clear_word_width_cache, layout_inline_content, plain_text_min_content_width};

/// A width that can be treated as effectively infinite, used to disable wrapping.
const UNCONSTRAINED_WIDTH: f32 = f32::MAX / 4.0;

/// Lay the table out and return the laid-out table (caption plus rows and columns) and its
/// overall height. `table_layout` is the computed `table-layout` of the `display: table`
/// element itself (a non-inherited property, read from that element's own style by the
/// caller). `h_spacing`/`v_spacing` are the resolved `border-spacing` values (the caller
/// collapses them to 0 under `border-collapse: collapse`). `collapse` is whether the table
/// uses `border-collapse: collapse`, under which row and row-group borders take space between
/// the rows (see [`collapsed_boundaries`]). `rows_target` is the height the table's own `height`
/// asks for, given that of its rows and of its caption, which is not part of it.
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_table(
    table: &TableBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    containing_width: f32,
    table_layout: TableLayout,
    h_spacing: f32,
    v_spacing: f32,
    collapse: bool,
    rows_target: impl FnOnce(f32, f32) -> f32,
    x: f32,
    y: f32,
    pos: &mut PosCtx,
) -> (LaidOutTable, f32, f32) {
    // The caption is laid out independently even when there are no rows (so the empty-table-
    // plus-caption case works too, this happens before the column_count == 0 early return).
    // The caption is also taken to establish a new Block Formatting Context, keeping it
    // independent of the outer floats (the same policy as the table body's cells).
    let laid_caption = table.caption.as_deref().map(|caption| {
        let mut caption_float_ctx = FloatContext::new();
        layout_box(
            caption,
            styles,
            fonts,
            containing_width,
            &mut caption_float_ctx,
            x,
            y,
            pos,
        )
    });
    let caption_height = laid_caption
        .as_ref()
        .map(|c| c.layout.margin_box_height())
        .unwrap_or(0.0);
    let caption_is_top = table.caption_side == CaptionSide::Top;
    // With `caption-side: top`, the rows start lower by the height of the caption.
    // With `bottom`, the rows start at `y` as usual and the caption is shifted below them
    // after the rows are laid out (see below). `rows_block_start` is the start of the whole
    // row group (including the `v_spacing` before and after) and `rows_start_y` is where the first row actually goes.
    let rows_block_start = if caption_is_top {
        y + caption_height
    } else {
        y
    };
    let rows_start_y = rows_block_start + v_spacing;

    // Grid placement accounting for rowspan/colspan occupancy. Every later calculation of
    // column widths, row heights and cell placement goes through this grid. The column count
    // falls out of that placement (the maximum colspan sum per row would miss a cell placed
    // past a column filled by a rowspan).
    let (grid, column_count) = build_table_grid(&table.rows);

    // The rows' own `height`s: a minimum for each row (CSS2.1 17.5.3).
    let row_heights: Vec<Option<f32>> = table
        .rows
        .iter()
        .map(|row| specified_row_height(row, styles))
        .collect();

    if column_count == 0 {
        // No row has a cell, so there is nothing to draw, but the rows still take their
        // `height`. Like Chrome, leave out the `border-spacing`.
        let rows_height: f32 = row_heights.iter().flatten().sum();
        let rows_height = rows_height.max(rows_target(rows_height, caption_height));
        let total_height = caption_height + rows_height;
        let caption = laid_caption.map(|mut c| {
            if !caption_is_top {
                shift_box_y_in_place(&mut c, -rows_height);
            }
            Box::new(c)
        });
        return (
            LaidOutTable {
                caption,
                caption_side: table.caption_side,
                rows: Vec::new(),
                trailing_gap: 0.0,
            },
            total_height,
            containing_width,
        );
    }

    // In the separate model, `border-spacing` goes not only between columns but also between
    // the table's outer edge and the outermost columns (CSS2.1 17.6.1), so the width
    // available for the columns is reduced by `(column count + 1)` lots of `h_spacing`.
    let available_column_width =
        (containing_width - h_spacing * (column_count + 1) as f32).max(0.0);

    // Resolve the column width hints from `<colgroup>`/`<col>` into used widths (px) at this
    // point. Any beyond the column count are discarded, and any shortfall counts as unspecified.
    let column_hints: Vec<Option<f32>> = (0..column_count)
        .map(|i| {
            table
                .column_widths
                .get(i)
                .copied()
                .flatten()
                .map(|lp| resolve_lp(lp, available_column_width))
        })
        .collect();

    // `table-layout: fixed` is a fast path that looks only at `<col>` and the explicit
    // `width` settings on the first row, skipping content measurement
    // (the cell natural widths in `compute_column_widths`) entirely.
    let col_widths = if table_layout == TableLayout::Fixed {
        compute_fixed_column_widths(
            &grid,
            styles,
            &column_hints,
            column_count,
            available_column_width,
        )
    } else {
        compute_column_widths(
            &grid,
            styles,
            fonts,
            &column_hints,
            column_count,
            available_column_width,
        )
    };
    let mut col_x = vec![0.0f32; column_count + 1];
    col_x[0] = h_spacing;
    for i in 0..column_count {
        col_x[i + 1] = col_x[i] + col_widths[i] + h_spacing;
    }

    // Pass 1: lay each cell out at a provisional position of y=0 to get its "natural
    // height", before the row heights are settled (cells spanning several rows via rowspan
    // are moved to their real positions later, all together via `shift_box_y`, once every row height is known).
    let laid_grid: Vec<Vec<LaidOutBox>> = grid
        .iter()
        .map(|row_cells| {
            row_cells
                .iter()
                .map(|gc| {
                    let outer_width: f32 = if gc.col_end > gc.col_start {
                        col_x[gc.col_end] - col_x[gc.col_start] - h_spacing
                    } else {
                        0.0
                    };
                    let cell_x = x + col_x[gc.col_start];

                    let cell_style = box_style(&gc.cell.content, styles);
                    let cell_padding = resolve_padding(&cell_style, outer_width);
                    let cell_border = resolve_border(&cell_style);
                    let content_width = (outer_width
                        - cell_padding.left
                        - cell_padding.right
                        - cell_border.left
                        - cell_border.right)
                        .max(0.0);

                    // A cell is laid out at the provisional y=0 and moved down once the row
                    // height is known, but the `absolute`s collected need no moving:
                    // an absolute position is determined solely by the containing block
                    // (static position is unsupported), and where the containing block is
                    // inside the cell, page composition corrects it by the ancestor's real offset.
                    layout_table_cell(
                        &gc.cell.content,
                        styles,
                        fonts,
                        outer_width,
                        content_width,
                        cell_x,
                        pos,
                    )
                })
                .collect()
        })
        .collect();

    let row_count = table.rows.len();
    // Where the rows a cell spans end. A `rowspan` past the last row stops there.
    let span_end = |gc: &GridCell<'_>| (gc.row_index + gc.cell.rowspan).min(row_count);
    // For baseline-aligned cells, find how far the baseline of the cell's own first line sits
    // below the top of the cell, and use the largest across the row as the row's baseline
    // position to align to (only cells starting in that row count, as CSS2.1 defines).
    let row_baselines: Vec<f32> = laid_grid
        .iter()
        .map(|cells| {
            cells
                .iter()
                .filter(|cell| is_baseline_aligned(cell, styles))
                .filter_map(|cell| own_baseline_offset(cell, fonts))
                .fold(0.0f32, f32::max)
        })
        .collect();

    // Pass 2: find each row's maximum natural height using only the cells of one row
    // (the same two-pass approach as colspan column widths). The row's own `height` is the
    // least it can be.
    let mut row_natural: Vec<f32> = row_heights.iter().map(|h| h.unwrap_or(0.0)).collect();
    let mut rowspans: Vec<RowspanCell> = Vec::new();
    for (gc, laid_cell) in grid.iter().flatten().zip(laid_grid.iter().flatten()) {
        let mut height = laid_cell.layout.margin_box_height();
        if is_baseline_aligned(laid_cell, styles) {
            if let Some(offset) = own_baseline_offset(laid_cell, fonts) {
                height += row_baselines[gc.row_index] - offset;
            }
        }
        let style = box_style(&gc.cell.content, styles);
        let height = height.max(table_cell_min_height(laid_cell, &style));
        if span_end(gc) > gc.row_index + 1 {
            rowspans.push(RowspanCell {
                start: gc.row_index,
                end: span_end(gc),
                height,
            });
        } else {
            row_natural[gc.row_index] = row_natural[gc.row_index].max(height);
        }
    }
    // Pass 3: make the rows tall enough for the cells spanning several of them.
    if !rowspans.is_empty() {
        let heights = row_height_kinds(&table.rows, &grid, styles);
        grow_rows_for_rowspans(&mut row_natural, &mut rowspans, &heights, v_spacing);
    }

    // Pass 4: find each row's absolute Y position (cumulative from the start of the row group, `v_spacing` before and after included).
    // `row_y[r]` is where row `r - 1` ends (after its `v_spacing`) and `row_top[r]` where row
    // `r` starts; they differ by the space a collapsed row or row-group border takes there.
    let boundaries = if collapse {
        collapsed_boundaries(table, &grid, styles)
    } else {
        vec![CollapsedBoundary::default(); row_count + 1]
    };
    let row_gaps: Vec<f32> = boundaries.iter().map(CollapsedBoundary::gap).collect();
    let rows_height =
        row_natural.iter().chain(&row_gaps).sum::<f32>() + v_spacing * (row_count + 1) as f32;
    let extra = rows_target(rows_height, caption_height) - rows_height;
    if extra > 0.0 {
        let heights = row_height_kinds(&table.rows, &grid, styles);
        grow_rows_for_table(&mut row_natural, &table.rows, &heights, v_spacing, extra);
    }
    let mut row_y = vec![0.0f32; row_count + 1];
    let mut row_top = vec![0.0f32; row_count + 1];
    row_y[0] = rows_start_y;
    row_top[0] = rows_start_y + row_gaps[0];
    for r in 0..row_count {
        row_y[r + 1] = row_top[r] + row_natural[r] + v_spacing;
        row_top[r + 1] = row_y[r + 1] + row_gaps[r + 1];
    }

    // Pass 5: translate each cell from its provisional position (y=0) to its real row
    // position and stretch it to the final height settled by rowspan. How the extra space is
    // distributed is decided by the computed `vertical-align` (four cases,
    // top/middle/bottom/baseline, CSS2.1 17.5.3).
    let mut laid_rows = Vec::with_capacity(table.rows.len());
    for (r, (row, (row_cells, laid_row))) in table
        .rows
        .iter()
        .zip(grid.iter().zip(laid_grid))
        .enumerate()
    {
        let mut laid_cells: Vec<LaidOutBox> = row_cells
            .iter()
            .zip(laid_row)
            .map(|(gc, mut laid_cell)| {
                shift_box_y_in_place(&mut laid_cell, -row_top[gc.row_index]);
                laid_cell
            })
            .collect();

        for (cell, gc) in laid_cells.iter_mut().zip(row_cells.iter()) {
            let span_end = (gc.row_index + gc.cell.rowspan).min(row_count);
            let final_height = if span_end > gc.row_index {
                row_y[span_end] - row_top[gc.row_index] - v_spacing
            } else {
                0.0
            };
            let deficit = final_height - cell.layout.margin_box_height();
            if deficit <= 0.0 {
                continue;
            }
            cell.layout.content.height += deficit;

            let shift_down = match cell_vertical_align(cell, styles) {
                VerticalAlign::Top => 0.0,
                VerticalAlign::Middle => deficit / 2.0,
                VerticalAlign::Bottom => deficit,
                // Baseline-aligned (see [`is_baseline_aligned`]).
                VerticalAlign::Baseline
                | VerticalAlign::Sub
                | VerticalAlign::Super
                | VerticalAlign::TextTop
                | VerticalAlign::TextBottom
                | VerticalAlign::LengthPercentage(_) => match own_baseline_offset(cell, fonts) {
                    Some(own_offset) => row_baselines[r] - own_offset,
                    // Cell content that cannot provide a baseline falls back to the
                    // equivalent of `bottom` (a known simplification; see the comment at the top of this file).
                    None => deficit,
                },
            };
            if shift_down > 0.0 {
                *cell = shift_content_vertical(cell, -shift_down);
            }
        }

        laid_rows.push(LaidOutTableRow {
            node: row.node,
            cells: laid_cells,
            top: row_top[r],
            bottom: row_top[r] + row_natural[r],
            section: row.section,
            group: row.group,
            fragmentation: row
                .node
                .and_then(|node| styles.get(&node))
                .map_or_else(FragmentationHints::default, |style| {
                    FragmentationHints::from(style.as_ref())
                }),
            first_in_group: r == 0 || table.rows[r - 1].group != row.group,
            last_in_group: table
                .rows
                .get(r + 1)
                .is_none_or(|next| next.group != row.group),
            boundary_above: boundaries[r],
            break_above: None,
            break_below: None,
        });
    }

    let rows_height = row_top[row_count] - rows_block_start;
    let total_height = caption_height + rows_height;

    let final_caption = match (laid_caption, caption_is_top) {
        (Some(c), true) => Some(Box::new(c)),
        (Some(c), false) => {
            // The caption is already laid out at `y`, so it is shifted below the rows (down
            // by `rows_height`). `shift_box_y`'s delta subtracts, so a negative value is passed.
            Some(Box::new(shift_box_y(&c, -rows_height)))
        }
        (None, _) => None,
    };

    (
        LaidOutTable {
            caption: final_caption,
            caption_side: table.caption_side,
            rows: laid_rows,
            trailing_gap: boundaries[row_count].gap(),
        },
        total_height,
        // The columns can add up to more than the width offered (min-content floors), in which
        // case the table is wider than its box.
        containing_width.max(col_x[column_count]),
    )
}

/// A cell spanning the rows `start..end` (more than one), with its natural height.
struct RowspanCell {
    start: usize,
    end: usize,
    height: f32,
}

/// What the `height` of a row, or of the cells of that row alone, asks for.
#[derive(Clone, Copy, PartialEq)]
enum RowHeight {
    Auto,
    Length,
    /// A share of the height of the row group.
    Percentage(f32),
}

fn row_height_kinds(
    rows: &[TableRow],
    grid: &[Vec<GridCell<'_>>],
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
) -> Vec<RowHeight> {
    let kind = |height: LengthPercentageOrAuto| match height {
        LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Percentage(p)) if p > 0.0 => {
            RowHeight::Percentage(p)
        }
        height if definite_lpa_px(height).is_some() => RowHeight::Length,
        _ => RowHeight::Auto,
    };
    let last_row = rows.len();
    rows.iter()
        .zip(grid)
        .map(|(row, cells)| {
            let row_style = row.node.and_then(|node| styles.get(&node));
            let cells = cells
                .iter()
                .filter(|gc| gc.cell.rowspan == 1 || gc.row_index + 1 == last_row)
                .map(|gc| box_style(&gc.cell.content, styles).height);
            row_style
                .map(|style| style.height)
                .into_iter()
                .chain(cells)
                .map(kind)
                .fold(RowHeight::Auto, |a, b| match (a, b) {
                    (RowHeight::Percentage(a), RowHeight::Percentage(b)) => {
                        RowHeight::Percentage(a.max(b))
                    }
                    (percentage @ RowHeight::Percentage(_), _)
                    | (_, percentage @ RowHeight::Percentage(_)) => percentage,
                    (RowHeight::Length, _) | (_, RowHeight::Length) => RowHeight::Length,
                    _ => RowHeight::Auto,
                })
        })
        .collect()
}

/// Share `extra`, the height that the table's own `height` leaves, between the rows. CSS2.1
/// 17.5.3 leaves this open, so it follows Chrome: the `<tbody>`s take it, or all the row groups
/// in a table without one, in proportion to how tall they are.
fn grow_rows_for_table(
    row_natural: &mut [f32],
    rows: &[TableRow],
    heights: &[RowHeight],
    v_spacing: f32,
    extra: f32,
) {
    let mut groups: Vec<Range<usize>> = Vec::new();
    for r in 0..rows.len() {
        match groups.last_mut() {
            Some(group) if rows[r - 1].group == rows[r].group => group.end = r + 1,
            _ => groups.push(r..r + 1),
        }
    }
    let is_body = |group: &Range<usize>| rows[group.start].section == TableSection::Body;
    if groups.iter().any(is_body) {
        groups.retain(is_body);
    }
    let group_heights: Vec<f32> = groups
        .iter()
        .map(|group| {
            row_natural[group.clone()].iter().sum::<f32>() + v_spacing * (group.len() - 1) as f32
        })
        .collect();
    let total: f32 = group_heights.iter().sum();
    for (group, height) in groups.iter().zip(&group_heights) {
        let share = if total > 0.0 {
            extra * height / total
        } else {
            extra / groups.len() as f32
        };
        let rows = &mut row_natural[group.clone()];
        grow_rows_of_group(rows, &heights[group.clone()], height + share, share);
    }
}

/// Share `extra` between the rows of a group that is `group_height` tall with it. The first of
/// these that applies takes what is left:
///
/// 1. the rows with a percentage, up to that share of the group
/// 2. the rows without a `height`, in proportion to how tall they are
/// 3. the empty rows, in equal shares
/// 4. all the rows, in proportion to how tall they are
fn grow_rows_of_group(rows: &mut [f32], heights: &[RowHeight], group_height: f32, extra: f32) {
    // The percentages stop at 100%.
    let mut left = 1.0f32;
    let missing: Vec<f32> = rows
        .iter()
        .zip(heights)
        .map(|(row, height)| match height {
            RowHeight::Percentage(p) => {
                let p = p.min(left);
                left -= p;
                (group_height * p - row).max(0.0)
            }
            _ => 0.0,
        })
        .collect();
    let given = missing.iter().sum::<f32>().min(extra);
    grow_in_proportion(rows, &missing, given);

    let weights = |weight: &dyn Fn(f32, RowHeight) -> f32| -> Vec<f32> {
        let rows = rows.iter().zip(heights);
        rows.map(|(row, height)| weight(*row, *height)).collect()
    };
    let auto = weights(&|row, height| if height == RowHeight::Auto { row } else { 0.0 });
    let empty = weights(&|row, _| if row <= 0.0 { 1.0 } else { 0.0 });
    let all = weights(&|row, _| row);
    if let Some(weights) = [auto, empty, all]
        .iter()
        .find(|w| w.iter().any(|w| *w > 0.0))
    {
        grow_in_proportion(rows, weights, extra - given);
    }
}

/// Share `extra` between the rows in proportion to `weights`.
fn grow_in_proportion(rows: &mut [f32], weights: &[f32], extra: f32) {
    let total: f32 = weights.iter().sum();
    if total > 0.0 {
        for (row, weight) in rows.iter_mut().zip(weights) {
            *row += extra * weight / total;
        }
    }
}

/// Grow the rows (`row_natural`) until every cell spanning several of them fits. `heights` is
/// what each row's `height` asks for.
///
/// CSS2.1 17.5.3 only asks that the spanned rows add up to the cell. Which of them grow follows
/// Chrome, where the first of these that applies takes what is missing:
///
/// 1. the rows after the first one where another `rowspan` cell starts, in equal shares
/// 2. the rows without a `height`, in proportion to how tall they are
/// 3. all the rows, in proportion to how tall they are
/// 4. the last row, when they are all 0 high
fn grow_rows_for_rowspans(
    row_natural: &mut [f32],
    rowspans: &mut [RowspanCell],
    heights: &[RowHeight],
    v_spacing: f32,
) {
    let mut starts_rowspan = vec![false; row_natural.len()];
    for cell in rowspans.iter() {
        starts_rowspan[cell.start] = true;
    }
    // A cell whose rows all lie within another's comes before it, so that the larger one only
    // adds what is still missing.
    rowspans.sort_by_key(|cell| (cell.end, std::cmp::Reverse(cell.start)));

    for &RowspanCell { start, end, height } in rowspans.iter() {
        let rows_sum: f32 = row_natural[start..end].iter().sum();
        let deficit = height - rows_sum - v_spacing * (end - start - 1) as f32;
        if deficit <= 0.0 {
            continue;
        }
        let starting = (start + 1..end).filter(|&r| starts_rowspan[r]).count();
        if starting > 0 {
            for r in (start + 1..end).filter(|&r| starts_rowspan[r]) {
                row_natural[r] += deficit / starting as f32;
            }
            continue;
        }
        if rows_sum <= 0.0 {
            row_natural[end - 1] += deficit;
            continue;
        }
        let free_sum: f32 = (start..end)
            .filter(|&r| heights[r] != RowHeight::Length)
            .map(|r| row_natural[r])
            .sum();
        for r in start..end {
            if free_sum <= 0.0 {
                row_natural[r] += deficit * row_natural[r] / rows_sum;
            } else if heights[r] != RowHeight::Length {
                row_natural[r] += deficit * row_natural[r] / free_sum;
            }
        }
    }
}

/// The used value of a row's own `height`. `None` for `auto`, for an anonymous row, and for a
/// percentage, which CSS2.1 17.5.3 leaves undefined and browsers treat as `auto` in a table
/// without a height.
fn specified_row_height(
    row: &TableRow,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
) -> Option<f32> {
    let style = styles.get(&row.node?)?;
    definite_lpa_px(style.height).map(|h| h.max(0.0))
}

/// Under `border-collapse: collapse`, the borders meeting at each row boundary: `[b]` is the
/// boundary above row `b` (`[row_count]` the one below the last row).
fn collapsed_boundaries(
    table: &TableBox,
    grid: &[Vec<GridCell<'_>>],
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
) -> Vec<CollapsedBoundary> {
    let rows = &table.rows;
    let row_count = rows.len();
    let style_of = |node: Option<NodeId>| node.and_then(|n| styles.get(&n));
    let mut boundaries = vec![CollapsedBoundary::default(); row_count + 1];
    for (b, boundary) in boundaries.iter_mut().enumerate() {
        if let Some(upper) = b.checked_sub(1).map(|r| &rows[r]) {
            let last_in_group = rows.get(b).is_none_or(|next| next.group != upper.group);
            let groups = style_of(upper.group).filter(|_| last_in_group);
            for s in style_of(upper.node).into_iter().chain(groups) {
                boundary.upper = boundary.upper.max(resolve_border(s).bottom);
            }
        }
        if let Some(lower) = rows.get(b) {
            let first_in_group = b == 0 || rows[b - 1].group != lower.group;
            let groups = style_of(lower.group).filter(|_| first_in_group);
            for s in style_of(lower.node).into_iter().chain(groups) {
                boundary.lower = boundary.lower.max(resolve_border(s).top);
            }
        }
    }
    if boundaries.iter().all(|b| b.upper <= 0.0 && b.lower <= 0.0) {
        return boundaries;
    }
    // Collected in one pass over the cells rather than per boundary, which on a long table
    // with a border on every row was quadratic.
    for gc in grid.iter().flatten() {
        let border = resolve_border(&box_style(&gc.cell.content, styles));
        let end = (gc.row_index + gc.cell.rowspan).min(row_count);
        boundaries[end].upper_cells = boundaries[end].upper_cells.max(border.bottom);
        let start = &mut boundaries[gc.row_index];
        start.lower_cells = start.lower_cells.max(border.top);
    }
    boundaries
}

/// The computed `vertical-align` of the cell (`display: table-cell`) itself.
fn cell_vertical_align(
    cell: &LaidOutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
) -> VerticalAlign {
    cell.node
        .and_then(|n| styles.get(&n))
        .map(|s| s.vertical_align)
        .unwrap_or_default()
}

/// Whether the cell lines up with the baseline of its row. `sub`/`super`/`text-top`/
/// `text-bottom` and lengths are inline-context-only values and do not apply to a table cell in
/// CSS2.1. They are treated as `baseline`.
fn is_baseline_aligned(cell: &LaidOutBox, styles: &HashMap<NodeId, Rc<ComputedStyle>>) -> bool {
    !matches!(
        cell_vertical_align(cell, styles),
        VerticalAlign::Top | VerticalAlign::Middle | VerticalAlign::Bottom
    )
}

/// Find how far the baseline of the first line of the cell's content sits below the top of
/// the cell's border box. Content with no text (a nested table, a
/// replaced element and so on) cannot provide one, so `None` is returned (a known
/// simplification; the caller falls back to the equivalent of `bottom`).
fn own_baseline_offset(cell: &LaidOutBox, fonts: &FontCollection) -> Option<f32> {
    let absolute = first_baseline_absolute_y(cell, fonts)?;
    Some(absolute - cell.layout.border_box().y)
}

/// Walk `b`'s content depth-first in document order and return the absolute Y coordinate
/// (in the same coordinate space as `b`) of the first text line's baseline.
fn first_baseline_absolute_y(b: &LaidOutBox, fonts: &FontCollection) -> Option<f32> {
    match &b.content {
        LaidOutContent::Inline(lines) => lines.iter().find_map(|line| {
            let first_run = line.runs.first()?;
            let font = fonts.get(first_run.font_index)?;
            let offset = font.baseline_offset(first_run.font_size, line.rect.height);
            Some(line.rect.y + offset)
        }),
        LaidOutContent::Blocks(children) => children
            .iter()
            .find_map(|child| first_baseline_absolute_y(child, fonts)),
        // A nested table, flex, grid or replaced element provides no baseline
        // (a known simplification).
        LaidOutContent::Table(_)
        | LaidOutContent::Flex(_)
        | LaidOutContent::Grid(_)
        | LaidOutContent::Image(_) => None,
    }
}

/// A reference to one cell in the grid, carrying its row number plus its real start and end
/// (exclusive) columns. A simplified version of "table grid construction", CSS2.1 section 17.2.
struct GridCell<'a> {
    cell: &'a TableCell,
    row_index: usize,
    col_start: usize,
    col_end: usize,
}

/// From `rows`, work out the grid placement accounting for rowspan/colspan occupancy (later
/// rows skipping columns filled by a rowspan), and the resulting column count. The grid
/// returned is a list of `GridCell` per row (the outer `Vec` is the rows, the inner one the
/// cells belonging to that row). Where every rowspan is 1, it returns exactly the same result
/// as a simple walk advancing the column cursor by `col += cell.colspan`, so the existing
/// tests (which use no rowspan) stay backward-compatible.
///
/// The column count is worked out here rather than taken from the caller because a mismatch
/// between the placement that skips rowspan-filled columns and the way the count is derived
/// silently loses cells with nowhere to go ("row 1 is a single rowspan cell, row 2 fills the rest").
fn build_table_grid(rows: &[TableRow]) -> (Vec<Vec<GridCell<'_>>>, usize) {
    // occupied[col]: how many more rows a rowspan occupies that column for (0 means free).
    // It grows whenever a placement goes past the known column count, and its final length is the column count.
    let mut occupied: Vec<usize> = Vec::new();
    let mut grid = Vec::with_capacity(rows.len());

    for (row_index, row) in rows.iter().enumerate() {
        let mut row_cells = Vec::with_capacity(row.cells.len());
        let mut col = 0usize;
        for cell in &row.cells {
            while col < occupied.len() && occupied[col] > 0 {
                col += 1;
            }
            let col_start = col;
            let col_end = col_start + cell.colspan;
            if occupied.len() < col_end {
                occupied.resize(col_end, 0);
            }
            for slot in &mut occupied[col_start..col_end] {
                *slot = cell.rowspan;
            }
            row_cells.push(GridCell {
                cell,
                row_index,
                col_start,
                col_end,
            });
            col = col_end;
        }
        grid.push(row_cells);
        // This row is done, so decrement the remaining rowspan counts
        // (consuming this row; a column reaching 0 is free again from the next row).
        for slot in &mut occupied {
            *slot = slot.saturating_sub(1);
        }
    }

    let column_count = occupied.len();
    (grid, column_count)
}

/// Column width determination for `table-layout: fixed` (a simplified version of CSS2.1
/// section 17.5.2.1). The `<col>` hints (`column_hints`) win outright, then the explicit
/// `width` (px or %) on a first-row cell becomes the total width of the columns it occupies
/// (divided evenly across them when a colspan covers several), and columns with neither
/// share the remaining width evenly. Columns absent from the first row (when the first row's
/// colspan sum falls short of `column_count`) are included in that even share. No content is measured at all.
fn compute_fixed_column_widths(
    grid: &[Vec<GridCell<'_>>],
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    column_hints: &[Option<f32>],
    column_count: usize,
    containing_width: f32,
) -> Vec<f32> {
    let mut widths: Vec<Option<f32>> = vec![None; column_count];

    if let Some(first_row) = grid.first() {
        for gc in first_row {
            if gc.col_end > gc.col_start {
                let cell_style = box_style(&gc.cell.content, styles);
                if let Some(resolved) = fixed_cell_width(&cell_style, containing_width) {
                    let share = resolved / (gc.col_end - gc.col_start) as f32;
                    for w in &mut widths[gc.col_start..gc.col_end] {
                        *w = Some(share);
                    }
                }
            }
        }
    }

    // A `<col>` setting wins over a first-row cell.
    for (i, hint) in column_hints.iter().enumerate().take(column_count) {
        if let Some(hint) = hint {
            widths[i] = Some(*hint);
        }
    }

    let specified_sum: f32 = widths.iter().filter_map(|w| *w).sum();
    let auto_count = widths.iter().filter(|w| w.is_none()).count();
    let remaining = (containing_width - specified_sum).max(0.0);
    let auto_share = if auto_count > 0 {
        remaining / auto_count as f32
    } else {
        0.0
    };

    widths.iter().map(|w| w.unwrap_or(auto_share)).collect()
}

/// Find each column's used width. The maximum per column of the "natural width" derived
/// from the cells' content is scaled proportionally to fill the containing width exactly. When
/// the table has to shrink instead, the columns give up only their slack above min-content
/// (see [`fit_columns`]).
///
/// A column with a `<col>` hint (`column_hints`) is fixed at that width, and the remaining
/// width is distributed over the unhinted columns in proportion to their natural widths.
///
/// Otherwise a `width` on a cell is honoured as in CSS Tables 3 section 3.9.3 (see
/// [`distribute_with_cell_widths`]): a length makes the column's natural width that length,
/// and a percentage asks for that share of the table.
fn compute_column_widths(
    grid: &[Vec<GridCell<'_>>],
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    column_hints: &[Option<f32>],
    column_count: usize,
    containing_width: f32,
) -> Vec<f32> {
    let natural = column_widths_by(grid, column_count, |cell| {
        natural_cell_width(cell, styles, fonts)
    });
    // The min-content width of each column, found the same way. A column can never be
    // narrower than its widest unbreakable run (CSS2.1 17.5.2.2), whatever the table width.
    // It costs a second inline layout per cell and only matters when the table has to
    // shrink, so it is measured on demand.
    let min_content = || {
        clear_word_width_cache();
        let min_content = column_widths_by(grid, column_count, |cell| {
            min_cell_width(cell, styles, fonts)
        });
        clear_word_width_cache();
        min_content
            .iter()
            .zip(&natural)
            .map(|(min, natural)| min.min(*natural))
            .collect::<Vec<f32>>()
    };

    let has_hint = column_hints
        .iter()
        .take(column_count)
        .any(|hint| hint.is_some());
    if has_hint {
        return distribute_with_column_hints(
            &natural,
            min_content,
            column_hints,
            column_count,
            containing_width,
        );
    }

    let specified = column_specified_widths(grid, styles, column_count);
    if specified.iter().all(|s| *s == SpecifiedWidth::Auto) {
        return fit_columns(&natural, min_content, containing_width);
    }

    let min_content = min_content();
    // A column with a length `width` is constrained, as in Chrome: its natural width is the
    // largest length asked for in it (never below min-content), so a long text in a
    // `width: 100px` cell wraps there, and the content of its cells without a `width` only
    // counts through the column's min-content width.
    clear_word_width_cache();
    let lengths = column_length_widths(grid, styles, fonts, column_count);
    clear_word_width_cache();
    let natural: Vec<f32> = (0..column_count)
        .map(|i| match (specified[i], lengths[i]) {
            (SpecifiedWidth::Length, Some(length)) => length.max(min_content[i]),
            _ => natural[i].max(min_content[i]),
        })
        .collect();
    distribute_with_cell_widths(&min_content, &natural, &specified, containing_width)
}

/// Per column, the largest border-box width the length `width` of its single-column cells
/// asks for (each never below that cell's min-content width), or `None` if no cell has one.
fn column_length_widths(
    grid: &[Vec<GridCell<'_>>],
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    column_count: usize,
) -> Vec<Option<f32>> {
    let mut widths = vec![None; column_count];
    for gc in grid.iter().flatten() {
        if gc.col_end - gc.col_start != 1 {
            continue;
        }
        if let Some(width) = cell_length_width(gc.cell, styles) {
            let width = width.max(min_cell_width(gc.cell, styles, fonts));
            let column: &mut Option<f32> = &mut widths[gc.col_start];
            *column = Some(column.map_or(width, |w| w.max(width)));
        }
    }
    widths
}

/// How a column's width is specified by the `width` of its single-column cells.
#[derive(Debug, Clone, Copy, PartialEq)]
enum SpecifiedWidth {
    Auto,
    /// A length on at least one cell.
    Length,
    /// A percentage of the table on at least one cell (the largest wins, and a percentage
    /// wins over a length), as a ratio.
    Percentage(f32),
}

fn column_specified_widths(
    grid: &[Vec<GridCell<'_>>],
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    column_count: usize,
) -> Vec<SpecifiedWidth> {
    let mut specified = vec![SpecifiedWidth::Auto; column_count];
    for gc in grid.iter().flatten() {
        if gc.col_end - gc.col_start != 1 {
            continue;
        }
        let style = box_style(&gc.cell.content, styles);
        let cell = match style.width {
            LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Percentage(p))
                if p > 0.0 =>
            {
                SpecifiedWidth::Percentage(p)
            }
            LengthPercentageOrAuto::LengthPercentage(lp) if definite_px(lp).is_some() => {
                SpecifiedWidth::Length
            }
            _ => continue,
        };
        let column = &mut specified[gc.col_start];
        *column = match (*column, cell) {
            (SpecifiedWidth::Percentage(a), SpecifiedWidth::Percentage(b)) => {
                SpecifiedWidth::Percentage(a.max(b))
            }
            (SpecifiedWidth::Percentage(a), _) => SpecifiedWidth::Percentage(a),
            (_, cell) => cell,
        };
    }
    // The percentages may not add up to more than the whole table: the columns after the
    // first that crosses 100% get what is left (CSS Tables 3 section 3.9.2).
    let mut left = 1.0f32;
    for column in &mut specified {
        if let SpecifiedWidth::Percentage(p) = column {
            *p = p.min(left);
            left -= *p;
        }
    }
    specified
}

/// The border-box width a cell's length `width` asks for: `None` for `auto`, a percentage or a
/// `calc()` with a percentage in it. The basis for a percentage padding is unknown here, so it
/// resolves against 0, as in [`natural_cell_width`].
fn cell_length_width(cell: &TableCell, styles: &HashMap<NodeId, Rc<ComputedStyle>>) -> Option<f32> {
    let style = box_style(&cell.content, styles);
    let LengthPercentageOrAuto::LengthPercentage(lp) = style.width else {
        return None;
    };
    let width = definite_px(lp)?;
    let padding = resolve_padding(&style, 0.0);
    let border = resolve_border(&style);
    let pb_x = padding.left + padding.right + border.left + border.right;
    Some(to_content_box_width(&style, pb_x, width) + pb_x)
}

/// Distribute `target` over columns some of whose cells have a `width`, following CSS Tables 3
/// section 3.9.3. Four guesses are built, each at least as wide as the one before:
///
/// 1. every column at its min-content width,
/// 2. a percentage column at its share of `target` (never below min-content),
/// 3. a length column at its natural width as well,
/// 4. every other column at its natural width as well.
///
/// A `target` between two guesses is reached by moving every column the same fraction of the
/// way from the narrower guess to the wider one. Below the first guess the columns stay at
/// min-content and the table overflows (as in [`fit_columns`]). Above the last, the extra goes
/// to the columns with no `width` in proportion to their natural widths, or failing those to
/// the length columns, or failing those to the percentage columns in proportion to their
/// percentages.
fn distribute_with_cell_widths(
    min_content: &[f32],
    natural: &[f32],
    specified: &[SpecifiedWidth],
    target: f32,
) -> Vec<f32> {
    let percent_width = |i: usize| match specified[i] {
        SpecifiedWidth::Percentage(p) => Some((p * target).max(min_content[i])),
        _ => None,
    };
    let percentage_guess: Vec<f32> = (0..natural.len())
        .map(|i| percent_width(i).unwrap_or(min_content[i]))
        .collect();
    let length_guess: Vec<f32> = (0..natural.len())
        .map(|i| match specified[i] {
            SpecifiedWidth::Length => natural[i],
            _ => percentage_guess[i],
        })
        .collect();
    let natural_guess: Vec<f32> = (0..natural.len())
        .map(|i| percent_width(i).unwrap_or(natural[i]))
        .collect();

    let guesses = [
        min_content,
        &percentage_guess,
        &length_guess,
        &natural_guess,
    ];
    let sum = |guess: &[f32]| guess.iter().sum::<f32>();
    if target <= sum(min_content) {
        return min_content.to_vec();
    }
    for pair in guesses.windows(2) {
        let (narrow, wide) = (pair[0], pair[1]);
        let (narrow_sum, wide_sum) = (sum(narrow), sum(wide));
        if target <= wide_sum {
            let t = (target - narrow_sum) / (wide_sum - narrow_sum);
            return narrow
                .iter()
                .zip(wide)
                .map(|(n, w)| n + (w - n) * t)
                .collect();
        }
    }

    let extra = target - sum(&natural_guess);
    let auto: Vec<usize> = (0..natural.len())
        .filter(|&i| specified[i] == SpecifiedWidth::Auto)
        .collect();
    let length: Vec<usize> = (0..natural.len())
        .filter(|&i| specified[i] == SpecifiedWidth::Length)
        .collect();
    let (receivers, weight): (Vec<usize>, Box<dyn Fn(usize) -> f32>) = if !auto.is_empty() {
        (auto, Box::new(|i| natural_guess[i]))
    } else if !length.is_empty() {
        (length, Box::new(|i| natural_guess[i]))
    } else {
        (
            (0..natural.len()).collect(),
            Box::new(|i| match specified[i] {
                SpecifiedWidth::Percentage(p) => p,
                _ => 0.0,
            }),
        )
    };
    let total: f32 = receivers.iter().map(|&i| weight(i)).sum();
    let mut widths = natural_guess.clone();
    for &i in &receivers {
        widths[i] += if total > 0.0 {
            extra * weight(i) / total
        } else {
            extra / receivers.len() as f32
        };
    }
    widths
}

/// Per-column maximum of `cell_width` over the cells, colspan handled as for column widths
/// throughout: colspan=1 cells first, then a spanning cell's shortfall is spread evenly over
/// the columns it covers.
fn column_widths_by(
    grid: &[Vec<GridCell<'_>>],
    column_count: usize,
    cell_width: impl Fn(&TableCell) -> f32,
) -> Vec<f32> {
    let mut widths = vec![0.0f32; column_count];

    // Pass 1: find each column's maximum width using only the colspan=1 cells.
    for row_cells in grid {
        for gc in row_cells {
            if gc.col_end - gc.col_start == 1 {
                widths[gc.col_start] = widths[gc.col_start].max(cell_width(gc.cell));
            }
        }
    }

    // Pass 2: for cells spanning several columns via colspan, if the sum of the spanned
    // columns' widths falls short of the cell's own width, distribute the shortfall evenly over them.
    for row_cells in grid {
        for gc in row_cells {
            if gc.col_end - gc.col_start > 1 {
                let span_sum: f32 = widths[gc.col_start..gc.col_end].iter().sum();
                let cell = cell_width(gc.cell);
                if cell > span_sum {
                    let share = (cell - span_sum) / (gc.col_end - gc.col_start) as f32;
                    for w in &mut widths[gc.col_start..gc.col_end] {
                        *w += share;
                    }
                }
            }
        }
    }
    widths
}

/// Fit columns with the given natural (max-content) and min-content widths into `target`.
///
/// * The natural widths fit or fall short of `target`: they are scaled up proportionally
///   to fill it exactly (the table stretches to its width).
/// * They exceed `target`: the shrink is taken out of each column's (natural - min-content)
///   slack, in proportion to that slack, so no column goes below its min-content width.
/// * Even the min-content widths exceed `target`: every column stays at its min-content
///   width and the table overflows rather than the columns overlapping.
fn fit_columns(natural: &[f32], min_content: impl FnOnce() -> Vec<f32>, target: f32) -> Vec<f32> {
    let natural_sum: f32 = natural.iter().sum();
    if natural_sum <= 0.0 {
        return vec![target / natural.len().max(1) as f32; natural.len()];
    }
    if natural_sum <= target {
        let scale = target / natural_sum;
        return natural.iter().map(|w| w * scale).collect();
    }
    let min_content = min_content();
    let min_sum: f32 = min_content.iter().sum();
    if min_sum >= target {
        return min_content;
    }
    // `natural_sum > target > min_sum`, so the slack is positive.
    let keep = (target - min_sum) / (natural_sum - min_sum);
    natural
        .iter()
        .zip(&min_content)
        .map(|(n, m)| m + (n - m) * keep)
        .collect()
}

/// Under `table-layout: fixed`, the width a first-row cell contributes to its column.
///
/// * `width` given -> the value clamped by `min-width`/`max-width`
/// * `width: auto` with only `min-width` given -> `min-width` becomes the column's width
/// * neither (including a `max-width`-only setting) -> `None` (left to the even share of the remaining width)
fn fixed_cell_width(cell_style: &ComputedStyle, containing_width: f32) -> Option<f32> {
    match cell_style.width {
        LengthPercentageOrAuto::LengthPercentage(lp) => Some(clamp_used_width(
            cell_style,
            containing_width,
            0.0,
            0.0,
            resolve_lp(lp, containing_width),
        )),
        // The initial value of `min-width` is `0`. A 0 counts as "unspecified".
        LengthPercentageOrAuto::Auto => {
            let min = resolve_lp(cell_style.min_width, containing_width);
            (min > 0.0).then_some(min)
        }
    }
}

/// Fix the columns that have a `<col>` hint and distribute the rest over the unhinted
/// columns in proportion to their natural widths. When the hints add up to more than
/// `containing_width`, only the hinted columns are scaled down proportionally to fit.
fn distribute_with_column_hints(
    natural: &[f32],
    min_content: impl FnOnce() -> Vec<f32>,
    column_hints: &[Option<f32>],
    column_count: usize,
    containing_width: f32,
) -> Vec<f32> {
    let hint_of = |i: usize| column_hints.get(i).copied().flatten();
    let hint_sum: f32 = (0..column_count).filter_map(hint_of).sum();

    if hint_sum > containing_width && hint_sum > 0.0 {
        let scale = containing_width / hint_sum;
        return (0..column_count)
            .map(|i| hint_of(i).map(|w| w * scale).unwrap_or(0.0))
            .collect();
    }

    let auto_natural_sum: f32 = (0..column_count)
        .filter(|&i| hint_of(i).is_none())
        .map(|i| natural[i])
        .sum();
    let remaining = (containing_width - hint_sum).max(0.0);

    // When the unhinted columns have to shrink, they do so down to their min-content widths
    // and no further (the same rule as [`fit_columns`]).
    let auto_cols: Vec<usize> = (0..column_count)
        .filter(|&i| hint_of(i).is_none())
        .collect();
    let shrunk = (auto_natural_sum > remaining).then(|| {
        let n: Vec<f32> = auto_cols.iter().map(|&i| natural[i]).collect();
        fit_columns(
            &n,
            || {
                let all = min_content();
                auto_cols.iter().map(|&i| all[i]).collect()
            },
            remaining,
        )
    });

    (0..column_count)
        .map(|i| match hint_of(i) {
            Some(w) => w,
            None if shrunk.is_some() => {
                let pos = auto_cols.iter().position(|&c| c == i).unwrap_or(0);
                shrunk.as_ref().map_or(0.0, |v| v[pos])
            }
            None if auto_natural_sum > 0.0 => remaining * natural[i] / auto_natural_sum,
            None => {
                let auto_count = (0..column_count).filter(|&i| hint_of(i).is_none()).count();
                remaining / auto_count as f32
            }
        })
        .collect()
}

/// One cell's "natural width" (its content laid out without wrapping, plus padding and border).
///
/// The cell's own `min-width`/`max-width` are applied here as a clamp. A column's natural
/// width is the maximum of the clamped values, but the proportional scaling that follows
/// (fitting the table to the paper width) still happens, so the final column width does not guarantee `min-width`.
fn natural_cell_width(
    cell: &TableCell,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
) -> f32 {
    cell_content_width(cell, styles, fonts, Basis::Max)
}

/// One cell's min-content width (the same clamp and padding/border as [`natural_cell_width`],
/// around the content's min-content width).
fn min_cell_width(
    cell: &TableCell,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
) -> f32 {
    cell_content_width(cell, styles, fonts, Basis::Min)
}

fn cell_content_width(
    cell: &TableCell,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    basis: Basis,
) -> f32 {
    let style = box_style(&cell.content, styles);
    // A percentage padding cannot resolve here, before layout is settled, because the basis
    // width is unknown, so it resolves against 0 (a simplification).
    let padding = resolve_padding(&style, 0.0);
    let border = resolve_border(&style);
    // The clamp is applied to the content width (min/max are content-box based) and
    // padding/border are added afterwards. The percentage basis for min/max is also unknown
    // at this point, so it too resolves against 0 (the same simplification as padding).
    let content_natural = measure_content_width(&cell.content, styles, fonts, basis);
    let clamped = clamp_used_width(
        &style,
        0.0,
        padding.left + padding.right,
        border.left + border.right,
        content_natural,
    );
    clamped + padding.left + padding.right + border.left + border.right
}

/// One child box's natural or min-content outer width (per `basis`): its content width plus its
/// own padding, border and margins. A definite `width` in px replaces the measured content width
/// (an empty icon box with `width: 10px` still takes 10px), the result is clamped by a px
/// `min-width`/`max-width` (a pure-length `calc()` counts as px), and `box-sizing: border-box`
/// is honoured. A `width`, `min-width` or `max-width` with a percentage in it is ignored, the
/// basis width being unknown at this point, and a
/// percentage padding resolves against 0 (the same simplification as `natural_cell_width`).
fn outer_content_width(
    child: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    basis: Basis,
) -> f32 {
    let style = box_style(child, styles);
    let padding = resolve_padding(&style, 0.0);
    let border = resolve_border(&style);
    let pb_x = padding.left + padding.right + border.left + border.right;
    let content = match definite_lpa_px(style.width) {
        Some(px) => to_content_box_width(&style, pb_x, px),
        None => measure_content_width(child, styles, fonts, basis),
    };
    let content = clamp_by_definite_px(content, &style, pb_x);
    let margin_x =
        resolve_lpa_or_zero(style.margin_left, 0.0) + resolve_lpa_or_zero(style.margin_right, 0.0);
    content + pb_x + margin_x
}

/// Clamp a content width by `max-width` then `min-width` (so `min-width` wins, as in
/// `clamp_used_width`) while measuring. Only [`definite_px`] values count: a percentage has no
/// basis yet.
fn clamp_by_definite_px(content: f32, style: &ComputedStyle, pb_x: f32) -> f32 {
    let mut content = content;
    if let MaxSize::LengthPercentage(lp) = style.max_width {
        if let Some(px) = definite_px(lp) {
            content = content.min(to_content_box_width(style, pb_x, px));
        }
    }
    if let Some(px) = definite_px(style.min_width) {
        content = content.max(to_content_box_width(style, pb_x, px));
    }
    content
}

/// The px value of a length that needs no percentage basis: a plain length, or a `calc()` with
/// no percentage in it (`calc(100px - 1em)` resolves to `Calc` all the same).
fn definite_px(lp: LengthPercentage) -> Option<f32> {
    match lp {
        LengthPercentage::Length(px) => Some(px),
        LengthPercentage::Calc { px, percent: 0.0 } => Some(px),
        _ => None,
    }
}

/// [`definite_px`] for a value that may be `auto`.
fn definite_lpa_px(lpa: LengthPercentageOrAuto) -> Option<f32> {
    match lpa {
        LengthPercentageOrAuto::LengthPercentage(lp) => definite_px(lp),
        LengthPercentageOrAuto::Auto => None,
    }
}

/// The number of tracks `grid-template-columns` declares.
/// `repeat(auto-fill|auto-fit, ...)` counts as a single repetition under a min/max-content
/// constraint (as the CSS Grid spec prescribes).
fn declared_column_count(list: &TrackList) -> usize {
    list.components
        .iter()
        .map(|component| match component {
            TrackComponent::Single(_) => 1,
            TrackComponent::Repeat { count, tracks, .. } => match count {
                RepeatCount::Count(n) => *n as usize * tracks.len(),
                RepeatCount::AutoFill | RepeatCount::AutoFit => tracks.len(),
            },
        })
        .sum()
}

/// Measure a box's natural width (its max-content width): the width its content would take
/// laid out with no wrapping. Shared by the table's automatic column width algorithm, the
/// taffy measure bridge in `layout::flex`, and shrink-to-fit width (`width: auto` on a float, inline-block or absolutely positioned box).
///
/// A nested table, flex or grid is measured recursively according to the meaning of its own
/// axes. The breakdown is not the CSS specification itself but the following approximation,
/// all of it staying within "what can be found without actually solving item placement".
///
/// * flex: the sum of the items plus `column-gap` when the main axis is horizontal, the maximum when it is vertical
/// * grid: rows are cut at the number of tracks `grid-template-columns` declares, and the
///   maximum row sum is taken. `repeat(auto-fill|auto-fit, ...)` counts as one repetition, per the CSS spec.
///   Explicit placement (`grid-column`) and items spanning several tracks are not considered
/// * table: the sum of the column widths plus `border-spacing`, at least the caption's
///   minimum width (see [`table_content_width`])
///
/// The result is memoised on [`LayoutBox::natural_width`]. The same subtree is re-measured
/// from every ancestor level, and again from the throwaway layouts for each candidate width,
/// so without the memo the cost grows exponentially in the nesting depth.
pub(super) fn measure_natural_content_width(
    b: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
) -> f32 {
    if let Some(memo) = b.measured.natural_width() {
        return memo;
    }
    let width = compute_content_width(b, styles, fonts, Basis::Max);
    b.measured.set_natural_width(width);
    width
}

/// The min-content width of a box: the narrowest it can get without its content overflowing,
/// found by breaking every line at each opportunity (so the widest unbreakable run decides).
/// It is measured with the same breakdown as [`measure_natural_content_width`], with each
/// container taking the "min" reading of its own axes (a row flex container still sums its
/// items, since this engine does not shrink them below their own min-content, but a nested
/// table or grid row adds up the min-content of its cells).
pub(super) fn measure_min_content_width(
    b: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
) -> f32 {
    if let Some(memo) = b.measured.min_content_width() {
        return memo;
    }
    let width = compute_content_width(b, styles, fonts, Basis::Min);
    b.measured.set_min_content_width(width);
    width
}

/// Which intrinsic width is being measured.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Basis {
    /// Max-content: no line breaks except forced ones.
    Max,
    /// Min-content: a line break at every soft break opportunity.
    Min,
}

fn measure_content_width(
    b: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    basis: Basis,
) -> f32 {
    match basis {
        Basis::Max => measure_natural_content_width(b, styles, fonts),
        Basis::Min => measure_min_content_width(b, styles, fonts),
    }
}

fn compute_content_width(
    b: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    basis: Basis,
) -> f32 {
    match &b.content {
        BoxContent::Inline(spans) => {
            if basis == Basis::Min {
                if let Some(width) = plain_text_min_content_width(spans, styles, fonts, || {
                    measure_natural_content_width(b, styles, fonts)
                }) {
                    return width;
                }
            }
            // This is a measuring pass, so any `absolute` among an `inline-block`'s
            // descendants is discarded (the final layout pass walks the same descendants and collects them).
            let mut discarded = Vec::new();
            let mut pos = PosCtx::new(&mut discarded, (0.0, 0.0));
            let lines = layout_inline_content(
                spans.as_slice(),
                styles,
                fonts,
                // At min-content the line box is as narrow as it can get, so every soft
                // break opportunity is taken and the widest unbreakable run is what remains.
                if basis == Basis::Min {
                    0.0
                } else {
                    UNCONSTRAINED_WIDTH
                },
                0.0,
                0.0,
                None,
                // Not needed in a measuring pass: the width is unbounded, so `text-align` has no slack to distribute.
                None,
                &mut pos,
            );
            lines.iter().map(|l| l.rect.width).fold(0.0f32, f32::max)
        }
        BoxContent::Blocks(children) => children
            .iter()
            .map(|child| outer_content_width(child, styles, fonts, basis))
            .fold(0.0f32, f32::max),
        BoxContent::Flex(flex) => {
            let style = box_style(b, styles);
            let items: Vec<f32> = flex
                .items
                .iter()
                .map(|item| outer_content_width(item, styles, fonts, basis))
                .collect();
            match style.flex_direction {
                FlexDirection::Row | FlexDirection::RowReverse => {
                    let gaps =
                        resolve_lp(style.column_gap, 0.0) * (items.len().saturating_sub(1)) as f32;
                    items.iter().sum::<f32>() + gaps
                }
                // They stack vertically, so the widest item is the natural width outright.
                FlexDirection::Column | FlexDirection::ColumnReverse => {
                    items.into_iter().fold(0.0f32, f32::max)
                }
            }
        }
        BoxContent::Grid(grid) => {
            let style = box_style(b, styles);
            // With no declared tracks (`grid-template-columns: none`) there is one column.
            // Items flow along the row axis, so with one column each item takes a row.
            let columns = declared_column_count(&style.grid_template_columns).max(1);
            let gaps = resolve_lp(style.column_gap, 0.0) * (columns.saturating_sub(1)) as f32;
            grid.items
                .chunks(columns)
                .map(|row| {
                    row.iter()
                        .map(|item| outer_content_width(item, styles, fonts, basis))
                        .sum::<f32>()
                        + gaps
                })
                .fold(0.0f32, f32::max)
        }
        BoxContent::Table(table) => table_content_width(b, table, styles, fonts, basis),
        BoxContent::Image(image_content) => {
            replaced_natural_content_width(&box_style(b, styles), image_content)
        }
    }
}

/// Whether a `width: auto` table still fills its containing block instead of shrinking to its
/// content (see `resolve_box_geometry` in `block.rs`). That is the case when a `<col>` has a
/// percentage width: it is a share of the table's own width, which is not known while the
/// width is being found from the content, so the table keeps the width it had before the
/// shrink-to-fit was added.
pub(super) fn fills_containing_block(table: &TableBox) -> bool {
    table
        .column_widths
        .iter()
        .flatten()
        .any(|lp| definite_px(*lp).is_none())
}

/// A table's intrinsic content width (CSS2.1 17.5.2.2): the columns' widths plus the
/// `border-spacing` around and between them, but at least the caption's minimum width (CAPMIN).
///
/// The columns are measured as `layout_table` sizes them, one width per column (the widest
/// cell in it, colspan handled as in `column_widths_by`), not per row: the widest row alone
/// would be too narrow whenever the wide cells sit in different columns on different rows. At
/// max-content a `<col>` width in px fixes its column, as it does in the layout, and so does a
/// length `width` on a cell, as in [`compute_column_widths`]. At min-content they do not: the
/// layout scales such columns down when they do not fit, so the width is no floor. (A percentage `<col>` width cannot be resolved here; see
/// [`fills_containing_block`].)
fn table_content_width(
    b: &LayoutBox,
    table: &TableBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    basis: Basis,
) -> f32 {
    let (grid, column_count) = build_table_grid(&table.rows);
    let columns = if column_count == 0 {
        0.0
    } else {
        let style = box_style(b, styles);
        // `border-spacing` does not apply under `border-collapse: collapse`.
        let h_spacing = if style.border_collapse == BorderCollapse::Collapse {
            0.0
        } else {
            style.border_spacing_horizontal.0
        };
        let mut widths = column_widths_by(&grid, column_count, |cell| {
            cell_content_width(cell, styles, fonts, basis)
        });
        if basis == Basis::Max {
            let specified = column_specified_widths(&grid, styles, column_count);
            if specified.contains(&SpecifiedWidth::Length) {
                let lengths = column_length_widths(&grid, styles, fonts, column_count);
                let min_content = column_widths_by(&grid, column_count, |cell| {
                    min_cell_width(cell, styles, fonts)
                });
                for i in 0..column_count {
                    if let (SpecifiedWidth::Length, Some(length)) = (specified[i], lengths[i]) {
                        widths[i] = length.max(min_content[i]);
                    }
                }
            }
        }
        let sum: f32 = widths
            .iter()
            .enumerate()
            .map(|(i, content)| {
                let hint = table.column_widths.get(i).copied().flatten();
                match basis {
                    Basis::Max => hint.and_then(definite_px).unwrap_or(*content),
                    Basis::Min => *content,
                }
            })
            .sum();
        sum + h_spacing * (column_count + 1) as f32
    };
    let caption = table.caption.as_deref().map_or(0.0, |caption| {
        outer_content_width(caption, styles, fonts, Basis::Min)
    });
    columns.max(caption)
}

/// A block-level replaced element's (`<img>`) content-box contribution to an intrinsic size.
///
/// This is its used width, not the image's natural width: an explicit `width` (or one derived
/// from `height` and the aspect ratio) clamped by `min-width`/`max-width`, and otherwise the
/// natural size, as `apply_replaced_element_auto_size` resolves it for the final layout.
/// A percentage `width` cannot resolve while the container's size is still being
/// determined, so it is treated as `auto` (CSS Sizing 3 5.2.1: a cyclic
/// percentage on a replaced element's width contributes as `auto` to max-content). A percentage
/// `max-width` (Tailwind's `img { max-width: 100% }`) is treated as `none` for the same reason.
/// Browsers also let such a replaced element shrink to 0 for min-content; the measure shared
/// with the callers does not distinguish min-content from max-content (see `layout::flex`).
fn replaced_natural_content_width(style: &ComputedStyle, image: &ImageBoxContent) -> f32 {
    let mut style = style.clone();
    // Definite values (a pure-length `calc()` too) become plain lengths, the rest their initial value.
    let px = |px: f32| LengthPercentage::Length(px);
    style.width = definite_lpa_px(style.width).map_or(LengthPercentageOrAuto::Auto, |w| {
        LengthPercentageOrAuto::LengthPercentage(px(w))
    });
    if let MaxSize::LengthPercentage(lp) = style.max_width {
        style.max_width =
            definite_px(lp).map_or(MaxSize::None, |w| MaxSize::LengthPercentage(px(w)));
    }
    style.min_width = px(definite_px(style.min_width).unwrap_or(0.0));
    apply_replaced_element_auto_size(&mut style, image, 0.0);
    let padding = resolve_padding(&style, 0.0);
    let border = resolve_border(&style);
    let pb_x = padding.left + padding.right + border.left + border.right;
    let LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Length(width)) = style.width
    else {
        // A settled `height` with no intrinsic ratio (the decode failed) leaves the width
        // `auto`. The final layout then shrinks to this same measure, so keep the natural width.
        return image.image.as_ref().map_or(0.0, |img| img.width);
    };
    clamp_by_definite_px(to_content_box_width(&style, pb_x, width), &style, pb_x)
}

#[cfg(test)]
mod tests {
    use super::super::block::{layout_document, LaidOutBox};
    use super::super::box_tree::{build_box_tree, LayoutBox};
    use super::*;
    use crate::fonts::Font;
    use crate::html::{self, Dom, NodeData};
    use crate::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

    const TEST_FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

    fn test_fonts() -> FontCollection {
        FontCollection::new(vec![
            Font::load(TEST_FONT_PATH).expect("should load bundled test font")
        ])
    }

    fn find(dom: &Dom, id: NodeId, tag: &str) -> Option<NodeId> {
        if let NodeData::Element { name, .. } = &dom.node(id).data {
            if &*name.local == tag {
                return Some(id);
            }
        }
        dom.children(id).find_map(|child| find(dom, child, tag))
    }

    /// A test-only `find_laid_out` that also descends into a `Table` (the caption included).
    fn find_laid_out(b: &LaidOutBox, target: NodeId) -> Option<&LaidOutBox> {
        if b.node == Some(target) {
            return Some(b);
        }
        match &b.content {
            super::super::block::LaidOutContent::Blocks(children) => children
                .iter()
                .find_map(|child| find_laid_out(child, target)),
            super::super::block::LaidOutContent::Grid(grid) => grid
                .rows
                .iter()
                .flat_map(|row| &row.items)
                .find_map(|item| find_laid_out(item, target)),
            super::super::block::LaidOutContent::Table(table) => table
                .caption
                .as_deref()
                .and_then(|caption| find_laid_out(caption, target))
                .or_else(|| {
                    table
                        .rows
                        .iter()
                        .flat_map(|row| &row.cells)
                        .find_map(|cell| find_laid_out(cell, target))
                }),
            super::super::block::LaidOutContent::Flex(children) => children
                .iter()
                .find_map(|child| find_laid_out(child, target)),
            super::super::block::LaidOutContent::Inline(_)
            | super::super::block::LaidOutContent::Image(_) => None,
        }
    }

    fn layout_table_html(html_src: &str, css: &str, containing_width: f32) -> LaidOutBox {
        let dom = html::parse(html_src.as_bytes());
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(css);
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, containing_width);
        let table_node = find(&dom, dom.document(), "table").expect("table not found");
        find_laid_out(&laid, table_node)
            .expect("table box not found")
            .clone()
    }

    fn cell_widths(table: &LaidOutBox, row: usize) -> Vec<f32> {
        let super::super::block::LaidOutContent::Table(laid_table) = &table.content else {
            panic!("expected a laid-out table");
        };
        laid_table.rows[row]
            .cells
            .iter()
            .map(|c| c.layout.border_box().width)
            .collect()
    }

    fn cell_lefts(table: &LaidOutBox, row: usize) -> Vec<f32> {
        let super::super::block::LaidOutContent::Table(laid_table) = &table.content else {
            panic!("expected a laid-out table");
        };
        laid_table.rows[row]
            .cells
            .iter()
            .map(|c| c.layout.border_box().x)
            .collect()
    }

    fn row_tops(table: &LaidOutBox) -> Vec<f32> {
        let super::super::block::LaidOutContent::Table(laid_table) = &table.content else {
            panic!("expected a laid-out table");
        };
        laid_table
            .rows
            .iter()
            .map(|row| row.cells[0].layout.border_box().y)
            .collect()
    }

    fn row_cells(table: &LaidOutBox, row: usize) -> &[LaidOutBox] {
        let super::super::block::LaidOutContent::Table(laid_table) = &table.content else {
            panic!("expected a laid-out table");
        };
        &laid_table.rows[row].cells
    }

    fn first_line_y(cell: &LaidOutBox) -> f32 {
        let super::super::block::LaidOutContent::Inline(lines) = &cell.content else {
            panic!("expected inline content");
        };
        lines[0].rect.y
    }

    fn first_line_height(cell: &LaidOutBox) -> f32 {
        let super::super::block::LaidOutContent::Inline(lines) = &cell.content else {
            panic!("expected inline content");
        };
        lines[0].rect.height
    }

    /// Walk `b`'s content and return the `LaidOutTable` of the first nested table found.
    fn find_nested_table(b: &LaidOutBox) -> Option<&LaidOutTable> {
        match &b.content {
            super::super::block::LaidOutContent::Table(table) => Some(table),
            super::super::block::LaidOutContent::Blocks(children)
            | super::super::block::LaidOutContent::Flex(children) => {
                children.iter().find_map(find_nested_table)
            }
            super::super::block::LaidOutContent::Grid(grid) => grid
                .rows
                .iter()
                .flat_map(|row| &row.items)
                .find_map(find_nested_table),
            super::super::block::LaidOutContent::Inline(_)
            | super::super::block::LaidOutContent::Image(_) => None,
        }
    }

    /// The width of `text` laid out on one line, measured independently of the table code as
    /// the shrink-to-fit width of a float (CSS2.1 10.3.5), in the test font.
    fn text_width(text: &str) -> f32 {
        let src = format!("<div style=\"float: left\">{text}</div>");
        let dom = html::parse(src.as_bytes());
        let ua = user_agent_stylesheet();
        let styles = compute_styles(&dom, &ua, &parse_stylesheet("body { margin: 0; }"));
        let tree = build_box_tree(&dom, &styles);
        let laid = layout_document(&tree, &styles, &test_fonts(), 10_000.0);
        let div = find(&dom, dom.document(), "div").expect("div not found");
        find_laid_out(&laid, div)
            .expect("div box not found")
            .layout
            .border_box()
            .width
    }

    /// CSS2.1 17.5.2.2: for `width: auto`, "if either CAPMIN or the maximum width required by
    /// the columns plus cell spacing or borders (MAX) is less than that of the containing
    /// block, use max(MAX, CAPMIN)". Here MAX is the two cells' text plus their padding and
    /// borders (`border-spacing: 0`), far below the 700px containing block.
    #[test]
    fn auto_width_table_shrinks_to_its_content() {
        let table = layout_table_html(
            "<table><tr><td>Total:</td><td>10.00</td></tr></table>",
            "body { margin: 0; } table { border-spacing: 0; } \
             td { border: 1px solid black; padding: 4px; }",
            700.0,
        );
        let expected = text_width("Total:") + text_width("10.00") + 2.0 * (4.0 + 4.0 + 1.0 + 1.0);
        let width = table.layout.border_box().width;
        assert!(
            (width - expected).abs() < 0.5,
            "an auto-width table should be as wide as its content ({expected}), got {width}"
        );
        let cells = cell_widths(&table, 0);
        assert!(
            (cells.iter().sum::<f32>() - expected).abs() < 0.5,
            "the columns should fill the shrunk table exactly: {cells:?}"
        );
    }

    /// CSS2.1 17.6.1: in the separate borders model, `border-spacing` goes between the
    /// columns and between the outer columns and the table's edge, and is part of MAX.
    #[test]
    fn auto_width_table_includes_border_spacing() {
        let table = layout_table_html(
            "<table><tr><td>Total:</td><td>10.00</td></tr></table>",
            "body { margin: 0; } table { border-spacing: 10px; } td { padding: 0; }",
            700.0,
        );
        let expected = text_width("Total:") + text_width("10.00") + 3.0 * 10.0;
        let width = table.layout.border_box().width;
        assert!(
            (width - expected).abs() < 0.5,
            "an auto-width table should include its border-spacing ({expected}), got {width}"
        );
    }

    /// CSS2.1 10.3.3 with the used width found from the content: an auto `margin-left` takes
    /// all the free space, so the shrunk table sits against the right edge (the issue's case 2).
    #[test]
    fn auto_width_table_with_margin_left_auto_moves_to_the_right() {
        let table = layout_table_html(
            r#"<table style="margin-left: auto"><tr><td>Total:</td><td>10.00</td></tr></table>"#,
            "body { margin: 0; } table { border-spacing: 0; } td { padding: 4px; }",
            700.0,
        );
        let bb = table.layout.border_box();
        let expected = text_width("Total:") + text_width("10.00") + 2.0 * 8.0;
        assert!(
            (bb.width - expected).abs() < 0.5,
            "the table should be {expected} wide, got {}",
            bb.width
        );
        assert!(
            (bb.x + bb.width - 700.0).abs() < 0.5,
            "the table should end at the right edge of the containing block, got x={} width={}",
            bb.x,
            bb.width
        );
    }

    /// A px `<col>` width fixes its column, so an auto-width table is that width plus the
    /// other columns' content, not just its content.
    #[test]
    fn auto_width_table_counts_a_px_col_width_as_its_column() {
        let table = layout_table_html(
            r#"<table><colgroup><col style="width: 100px"><col></colgroup>
               <tr><td>a</td><td>10.00</td></tr></table>"#,
            "body { margin: 0; } table { border-spacing: 0; } td { padding: 0; }",
            700.0,
        );
        let expected = 100.0 + text_width("10.00");
        let width = table.layout.border_box().width;
        assert!(
            (width - expected).abs() < 0.5,
            "the table should be {expected} wide, got {width}"
        );
    }

    /// A percentage `<col>` width is a share of the table's width, which cannot be found
    /// from the content, so such a table keeps filling the containing block.
    #[test]
    fn auto_width_table_with_a_percentage_col_fills_the_containing_block() {
        let table = layout_table_html(
            r#"<table><colgroup><col style="width: 20%"><col></colgroup>
               <tr><td>a</td><td>b</td></tr></table>"#,
            "body { margin: 0; } table { border-spacing: 0; } td { padding: 0; }",
            500.0,
        );
        assert!((table.layout.border_box().width - 500.0).abs() < 0.5);
    }

    /// `table-layout: fixed` needs a `width` (CSS2.1 17.5.2.1); without one it keeps filling
    /// the containing block.
    #[test]
    fn auto_width_fixed_layout_table_still_fills_the_containing_block() {
        let table = layout_table_html(
            "<table><tr><td>a</td><td>b</td></tr></table>",
            "body { margin: 0; } table { table-layout: fixed; border-spacing: 0; } td { padding: 0; }",
            500.0,
        );
        assert!((table.layout.border_box().width - 500.0).abs() < 0.5);
    }

    #[test]
    fn auto_width_table_with_auto_side_margins_is_centered() {
        let table = layout_table_html(
            r#"<table style="margin: 0 auto"><tr><td>Total:</td><td>10.00</td></tr></table>"#,
            "body { margin: 0; } table { border-spacing: 0; } td { padding: 4px; }",
            700.0,
        );
        let bb = table.layout.border_box();
        let expected_x = (700.0 - bb.width) / 2.0;
        assert!(
            bb.width < 200.0,
            "the table should have shrunk: {}",
            bb.width
        );
        assert!(
            (bb.x - expected_x).abs() < 0.5,
            "the table should be centered (x={expected_x}), got x={}",
            bb.x
        );
    }

    /// The issue's case 3, which already matched Chrome: an explicit `width` is untouched.
    #[test]
    fn explicit_width_table_keeps_its_width() {
        let table = layout_table_html(
            r#"<table style="width: 150px; margin-left: auto"><tr><td>Total:</td><td>10.00</td></tr></table>"#,
            "body { margin: 0; } table { border-spacing: 0; } td { padding: 4px; }",
            700.0,
        );
        let bb = table.layout.border_box();
        assert!((bb.width - 150.0).abs() < 0.5, "got {}", bb.width);
        assert!((bb.x - 550.0).abs() < 0.5, "got x={}", bb.x);
    }

    /// The shrink never goes beyond the containing block: content wider than it still fills
    /// it and wraps (the "less than that of the containing block" half of 17.5.2.2).
    #[test]
    fn auto_width_table_with_wide_content_fills_the_containing_block() {
        let long = "word ".repeat(80);
        let table = layout_table_html(
            &format!("<table><tr><td>{long}</td></tr></table>"),
            "body { margin: 0; } table { border-spacing: 0; } td { padding: 0; }",
            700.0,
        );
        let width = table.layout.border_box().width;
        assert!(
            (width - 700.0).abs() < 0.5,
            "content wider than the containing block should fill it, got {width}"
        );
    }

    /// MAX is the sum of the per-column maxima, not the widest single row: with the wide
    /// cells in different columns on different rows, the table must be wide enough for both
    /// without wrapping either.
    #[test]
    fn auto_width_table_is_as_wide_as_the_sum_of_the_column_maxima() {
        let table = layout_table_html(
            "<table><tr><td>first row wide</td><td>x</td></tr>\
             <tr><td>y</td><td>second row wide</td></tr></table>",
            "body { margin: 0; } table { border-spacing: 0; } td { padding: 0; }",
            700.0,
        );
        let expected = text_width("first row wide") + text_width("second row wide");
        let width = table.layout.border_box().width;
        assert!(
            (width - expected).abs() < 0.5,
            "the table should be the sum of the column maxima ({expected}), got {width}"
        );
        for row in 0..2 {
            for cell in row_cells(&table, row) {
                let super::super::block::LaidOutContent::Inline(lines) = &cell.content else {
                    panic!("expected inline content");
                };
                assert_eq!(lines.len(), 1, "no cell should have wrapped");
            }
        }
    }

    /// CSS2.1 17.5.2.2: the table is at least CAPMIN wide, the caption's minimum width.
    #[test]
    fn auto_width_table_is_at_least_as_wide_as_its_caption() {
        let table = layout_table_html(
            "<table><caption>Unbreakable</caption><tr><td>a</td></tr></table>",
            "body { margin: 0; } table { border-spacing: 0; } td { padding: 0; }",
            700.0,
        );
        let expected = text_width("Unbreakable");
        let width = table.layout.border_box().width;
        assert!(
            (width - expected).abs() < 0.5,
            "the table should be as wide as its caption ({expected}), got {width}"
        );
    }

    /// A table nested in a cell shrinks to its own content, and the outer column is sized to
    /// fit it without wrapping its text (so the inner measure must include its border-spacing).
    #[test]
    fn nested_auto_width_table_fits_its_content_without_wrapping() {
        let table = layout_table_html(
            "<table><tr><td><table><tr><td>Total:</td><td>10.00</td></tr></table></td></tr></table>",
            "body { margin: 0; } table { border-spacing: 5px; } td { padding: 0; }",
            700.0,
        );
        let inner = find_nested_table(&row_cells(&table, 0)[0]).expect("nested table not found");
        let inner_width: f32 = inner.rows[0]
            .cells
            .iter()
            .map(|c| c.layout.border_box().width)
            .sum::<f32>()
            + 3.0 * 5.0;
        let expected = text_width("Total:") + text_width("10.00") + 3.0 * 5.0;
        assert!(
            (inner_width - expected).abs() < 0.5,
            "the nested table should be {expected} wide, got {inner_width}"
        );
        for cell in &inner.rows[0].cells {
            let super::super::block::LaidOutContent::Inline(lines) = &cell.content else {
                panic!("expected inline content");
            };
            assert_eq!(lines.len(), 1, "no inner cell should have wrapped");
        }
    }

    #[test]
    fn wider_content_gets_a_proportionally_wider_column() {
        let table = layout_table_html(
            "<table><tr><td>x</td><td>a much much much longer piece of text</td></tr></table>",
            "",
            700.0,
        );
        let widths = cell_widths(&table, 0);
        assert!(
            widths[1] > widths[0] * 3.0,
            "the column with much longer content should be proportionally wider: {widths:?}"
        );
    }

    #[test]
    fn equal_content_produces_roughly_equal_columns() {
        // The same number of characters can still give different glyph widths (the advance of
        // 'a' and 'b' need not be equal), so verifying that the natural widths really are
        // identical requires using the same text.
        let table = layout_table_html(
            "<table><tr><td>identical</td><td>identical</td></tr></table>",
            "",
            700.0,
        );
        let widths = cell_widths(&table, 0);
        assert!(
            (widths[0] - widths[1]).abs() < 0.5,
            "identical content should produce identical column widths: {widths:?}"
        );
    }

    #[test]
    fn colspan_cell_widens_the_columns_it_spans() {
        // A three-column table: row 1 is a wide heading spanning the first two columns plus a
        // narrow cell in column 3; row 2 has the same narrow content in all three ("x"/"y"/"w").
        // On their own content (x/y), columns 0 and 1 would be the same width as column 2 (w),
        // but they are widened to accommodate row 1's wide colspan cell and should end up
        // clearly wider than column 2.
        let table = layout_table_html(
            r#"<table>
                <tr><td colspan="2">a much much much longer heading spanning both columns nicely</td><td>z</td></tr>
                <tr><td>x</td><td>y</td><td>w</td></tr>
            </table>"#,
            "",
            700.0,
        );
        let row1_widths = cell_widths(&table, 1);
        assert!(
            row1_widths[0] + row1_widths[1] > row1_widths[2] * 3.0,
            "columns spanned by the wide header should be widened relative to the untouched column: {row1_widths:?}"
        );
    }

    #[test]
    fn row_height_is_the_tallest_cell_in_that_row() {
        let table = layout_table_html(
            r#"<table>
                <tr><td style="height: 10px;">a</td><td style="height: 80px;">b</td></tr>
            </table>"#,
            "td { padding: 0; }",
            700.0,
        );
        let super::super::block::LaidOutContent::Table(laid_table) = &table.content else {
            panic!("expected a laid-out table");
        };
        for cell in &laid_table.rows[0].cells {
            assert_eq!(
                cell.layout.margin_box_height(),
                80.0,
                "every cell in the row should occupy the tallest cell's height"
            );
        }
    }

    #[test]
    fn a_cell_height_smaller_than_its_content_is_a_minimum() {
        // CSS 2.1 section 17.5.3: a cell's `height` is a minimum. A 16px line with 8px of
        // padding above and below needs 32px, whatever smaller height the cell asks for.
        for height in ["height: 0", "box-sizing: border-box; height: 16px"] {
            let table = layout_table_html(
                "<table><tr><td>a</td></tr><tr><td>b</td></tr></table>",
                &format!(
                    "table {{ border-collapse: collapse; }} \
                     td {{ padding: 8px; line-height: 16px; }} \
                     tr:first-child td {{ {height}; }}"
                ),
                700.0,
            );
            let super::super::block::LaidOutContent::Table(laid_table) = &table.content else {
                panic!("expected a laid-out table");
            };
            let first = laid_table.rows[0].cells[0].layout.border_box();
            let second = laid_table.rows[1].cells[0].layout.border_box();
            assert_eq!(
                first.height, 32.0,
                "{height}: the cell should fit its content"
            );
            assert_eq!(
                second.y,
                first.y + 32.0,
                "{height}: the next row should start below the content"
            );
        }
    }

    #[test]
    fn cells_in_the_same_row_are_placed_side_by_side() {
        let table = layout_table_html(
            "<table><tr><td>a</td><td>b</td><td>c</td></tr></table>",
            "",
            700.0,
        );
        let super::super::block::LaidOutContent::Table(laid_table) = &table.content else {
            panic!("expected a laid-out table");
        };
        let cells = &laid_table.rows[0].cells;
        for pair in cells.windows(2) {
            assert_eq!(
                pair[1].layout.border_box().x,
                pair[0].layout.border_box().x + pair[0].layout.border_box().width,
                "adjacent cells should touch with no gap"
            );
        }
    }

    #[test]
    fn empty_table_has_no_rows_and_zero_height() {
        let table = layout_table_html("<table></table>", "", 700.0);
        let super::super::block::LaidOutContent::Table(laid_table) = &table.content else {
            panic!("expected a laid-out table");
        };
        assert!(laid_table.rows.is_empty());
        assert_eq!(table.layout.content.height, 0.0);
    }

    #[test]
    fn table_layout_fixed_uses_first_row_widths_and_ignores_content() {
        // The first row's width settings (200px, 500px) become the column widths outright,
        // with the content length ignored entirely (short content such as row 2's "x" must
        // not change the column widths).
        let table = layout_table_html(
            r#"<table style="table-layout: fixed;">
                <tr><td style="width: 200px;">a</td><td style="width: 500px;">a much much much longer piece of text</td></tr>
                <tr><td>x</td><td>x</td></tr>
            </table>"#,
            "",
            700.0,
        );
        let widths = cell_widths(&table, 0);
        assert!((widths[0] - 200.0).abs() < 0.5, "widths: {widths:?}");
        assert!((widths[1] - 500.0).abs() < 0.5, "widths: {widths:?}");
    }

    #[test]
    fn table_layout_fixed_distributes_remaining_width_to_auto_columns() {
        let table = layout_table_html(
            r#"<table style="table-layout: fixed;">
                <tr><td style="width: 100px;">a</td><td>b</td><td>c</td></tr>
            </table>"#,
            "body { margin: 0; }",
            700.0,
        );
        let widths = cell_widths(&table, 0);
        // The remaining 600px is split evenly between the two auto columns = 300px each.
        assert!((widths[0] - 100.0).abs() < 0.5, "widths: {widths:?}");
        assert!((widths[1] - 300.0).abs() < 0.5, "widths: {widths:?}");
        assert!((widths[2] - 300.0).abs() < 0.5, "widths: {widths:?}");
    }

    #[test]
    fn table_layout_fixed_splits_a_colspan_width_evenly_across_spanned_columns() {
        let table = layout_table_html(
            r#"<table style="table-layout: fixed;">
                <tr><td colspan="2" style="width: 400px;">a</td></tr>
            </table>"#,
            "",
            700.0,
        );
        let widths = cell_widths(&table, 0);
        // 400px split evenly over 2 columns = 200px each; the colspan cell itself is 400px wide.
        assert!((widths[0] - 400.0).abs() < 0.5, "widths: {widths:?}");
    }

    #[test]
    fn border_spacing_adds_horizontal_gaps_between_and_around_columns() {
        // Table width 700px (100% of the containing block), horizontal border-spacing 20px,
        // 2 columns (equal content).
        // Width available to the columns = 700 - 20*3 (column count + 1 gaps) = 640 -> 320px each.
        let table = layout_table_html(
            "<table><tr><td>identical</td><td>identical</td></tr></table>",
            "body { margin: 0; } table { width: 100%; border-spacing: 20px 0; }",
            700.0,
        );
        let widths = cell_widths(&table, 0);
        let lefts = cell_lefts(&table, 0);
        assert!((widths[0] - 320.0).abs() < 0.5, "widths: {widths:?}");
        assert!((widths[1] - 320.0).abs() < 0.5, "widths: {widths:?}");
        assert!(
            (lefts[0] - 20.0).abs() < 0.5,
            "the first column should be inset by one spacing unit: {lefts:?}"
        );
        assert!(
            (lefts[1] - 360.0).abs() < 0.5,
            "the second column should start after column0 + 2 spacing units: {lefts:?}"
        );
    }

    #[test]
    fn border_spacing_adds_vertical_gaps_between_and_around_rows() {
        let table = layout_table_html(
            r#"<table>
                <tr><td style="height: 30px;">a</td></tr>
                <tr><td style="height: 30px;">b</td></tr>
            </table>"#,
            "body { margin: 0; } table { border-spacing: 0 15px; } td { padding: 0; }",
            700.0,
        );
        let tops = row_tops(&table);
        assert!(
            (tops[0] - 15.0).abs() < 0.5,
            "the first row should be inset by one spacing unit: {tops:?}"
        );
        assert!(
            (tops[1] - 60.0).abs() < 0.5,
            "the second row should start after row0(30px) + 2 spacing units: {tops:?}"
        );
        // The overall height should include the `v_spacing` before and after: 15+30+15+30+15=105.
        assert!(
            (table.layout.content.height - 105.0).abs() < 0.5,
            "table height should include leading/trailing spacing: {}",
            table.layout.content.height
        );
    }

    #[test]
    fn collapsed_row_and_row_group_borders_take_space_between_the_rows() {
        // A browser gives a collapsed row or row-group border its width between the rows.
        let html_src = r#"<table>
            <tbody><tr class="b"><td>a</td></tr><tr><td>b</td></tr></tbody>
            <tbody class="g"><tr><td>c</td></tr></tbody>
        </table>"#;
        let base = "body { margin: 0; } table { border-collapse: collapse; } td { height: 20px; }";
        let plain = row_tops(&layout_table_html(html_src, base, 700.0));
        let bordered = row_tops(&layout_table_html(
            html_src,
            &format!(
                "{base} tr.b {{ border-bottom: 4px solid }} tbody.g {{ border-top: 3px solid }}"
            ),
            700.0,
        ));
        assert!(
            (bordered[0] - plain[0]).abs() < 0.01,
            "{plain:?} {bordered:?}"
        );
        assert!(
            (bordered[1] - plain[1] - 4.0).abs() < 0.01,
            "{plain:?} {bordered:?}"
        );
        assert!(
            (bordered[2] - plain[2] - 7.0).abs() < 0.01,
            "{plain:?} {bordered:?}"
        );
    }

    #[test]
    fn collapsed_row_border_takes_no_more_space_than_the_cells_borders_already_do() {
        let html_src = r#"<table><tr class="b"><td>a</td></tr><tr><td>b</td></tr></table>"#;
        let base = "body { margin: 0; } table { border-collapse: collapse; } td { height: 20px; }";
        let cells = row_tops(&layout_table_html(
            html_src,
            &format!("{base} td {{ border-bottom: 4px solid }}"),
            700.0,
        ));
        let both = row_tops(&layout_table_html(
            html_src,
            &format!(
                "{base} td {{ border-bottom: 4px solid }} tr.b {{ border-bottom: 3px solid }}"
            ),
            700.0,
        ));
        assert_eq!(cells, both);
    }

    #[test]
    fn separate_model_rows_ignore_row_borders_in_layout() {
        let html_src = r#"<table><tr class="b"><td>a</td></tr><tr><td>b</td></tr></table>"#;
        let base = "body { margin: 0; } table { border-spacing: 0; } td { height: 20px; }";
        let plain = row_tops(&layout_table_html(html_src, base, 700.0));
        let bordered = row_tops(&layout_table_html(
            html_src,
            &format!("{base} tr.b {{ border-bottom: 4px solid }}"),
            700.0,
        ));
        assert_eq!(plain, bordered);
    }

    #[test]
    fn border_collapse_forces_border_spacing_to_zero() {
        // Even with `border-spacing` given explicitly, `border-collapse: collapse` ignores it
        // and the cells should abut with no gap (the two are mutually exclusive).
        let table = layout_table_html(
            "<table><tr><td>a</td><td>b</td></tr></table>",
            "body { margin: 0; } table { border-spacing: 20px; border-collapse: collapse; }",
            700.0,
        );
        let lefts = cell_lefts(&table, 0);
        let widths = cell_widths(&table, 0);
        assert!(
            lefts[0].abs() < 0.5,
            "with collapse the first column should touch the table's edge: {lefts:?}"
        );
        assert!(
            (lefts[1] - (lefts[0] + widths[0])).abs() < 0.5,
            "with collapse adjacent cells should touch with no gap: lefts={lefts:?} widths={widths:?}"
        );
    }

    #[test]
    fn vertical_align_top_keeps_content_flush_with_the_row_top() {
        let table = layout_table_html(
            r#"<table>
                <tr><td style="height: 10px;">a</td><td style="height: 80px;">b</td></tr>
            </table>"#,
            "body { margin: 0; } td { vertical-align: top; padding: 0; }",
            700.0,
        );
        for cell in row_cells(&table, 0) {
            assert_eq!(
                first_line_y(cell),
                0.0,
                "top-aligned content should stay flush with the row top"
            );
        }
    }

    #[test]
    fn vertical_align_bottom_puts_the_content_of_every_cell_at_the_bottom() {
        let table = layout_table_html(
            r#"<table>
                <tr><td style="height: 10px;">a</td><td style="height: 80px;">b</td></tr>
            </table>"#,
            "body { margin: 0; } td { vertical-align: bottom; padding: 0; }",
            700.0,
        );
        let cells = row_cells(&table, 0);
        // The 10px cell is as tall as its line, since a cell's `height` is a minimum.
        let line_height = first_line_height(&cells[0]);
        let expected = 80.0 - line_height;
        for cell in cells {
            let top = first_line_y(cell);
            assert!((top - expected).abs() < 0.5, "{top} rather than {expected}");
        }
    }

    #[test]
    fn vertical_align_middle_centers_the_content_of_every_cell() {
        let table = layout_table_html(
            r#"<table>
                <tr><td style="height: 10px;">a</td><td style="height: 80px;">b</td></tr>
            </table>"#,
            "body { margin: 0; } td { vertical-align: middle; padding: 0; }",
            700.0,
        );
        let cells = row_cells(&table, 0);
        // The 10px cell is as tall as its line, since a cell's `height` is a minimum.
        let line_height = first_line_height(&cells[0]);
        let expected = (80.0 - line_height) / 2.0;
        for cell in cells {
            let top = first_line_y(cell);
            assert!((top - expected).abs() < 0.5, "{top} rather than {expected}");
        }
    }

    #[test]
    fn vertical_align_baseline_aligns_first_lines_of_cells_with_different_font_sizes() {
        // Even between cells with different font sizes (and so different line heights), the
        // text baselines themselves should line up at the same Y (CSS2.1 17.5.3 baseline alignment).
        let table = layout_table_html(
            r#"<table>
                <tr><td style="font-size: 12px;">Ay</td><td style="font-size: 36px;">Ay</td></tr>
            </table>"#,
            "body { margin: 0; } td { vertical-align: baseline; }",
            700.0,
        );
        let fonts = test_fonts();
        let cells = row_cells(&table, 0);
        let baseline_y = |cell: &LaidOutBox| {
            let super::super::block::LaidOutContent::Inline(lines) = &cell.content else {
                panic!("expected inline content");
            };
            let run = lines[0].runs.first().expect("cell should have text");
            let font = fonts.get(run.font_index).expect("font should be loaded");
            lines[0].rect.y + font.baseline_offset(run.font_size, lines[0].rect.height)
        };

        let small_baseline = baseline_y(&cells[0]);
        let large_baseline = baseline_y(&cells[1]);
        assert!(
            (small_baseline - large_baseline).abs() < 0.5,
            "baseline-aligned cells should share the same baseline Y: small={small_baseline} large={large_baseline}"
        );
    }

    #[test]
    fn vertical_align_baseline_counts_the_padding_of_the_cells() {
        let table = layout_table_html(
            r#"<table><tr><td style="padding-top: 20px;">a</td><td>b</td></tr></table>"#,
            "body { margin: 0; } td { vertical-align: baseline; padding: 0; }",
            700.0,
        );
        let cells = row_cells(&table, 0);
        assert!((first_line_y(&cells[0]) - 20.0).abs() < 0.5);
        assert!((first_line_y(&cells[1]) - 20.0).abs() < 0.5);
    }

    #[test]
    fn a_row_has_room_for_the_cells_moved_down_to_the_baseline() {
        let table = layout_table_html(
            r#"<table>
                <tr><td>a<br>b<br>c</td><td style="font-size: 40px;">d</td></tr>
            </table>"#,
            "body { margin: 0; } td { vertical-align: baseline; padding: 0; }",
            700.0,
        );
        let cells = row_cells(&table, 0);
        let LaidOutContent::Inline(lines) = &cells[0].content else {
            panic!("expected inline content");
        };
        assert!(lines[0].rect.y > 10.0);
        let bottom = lines[2].rect.y + lines[2].rect.height;
        let row_bottom = cells[0].layout.border_box().height;
        assert!(
            (bottom - row_bottom).abs() < 0.5,
            "the last line ends at {bottom} in a row {row_bottom} high"
        );
    }

    #[test]
    fn vertical_align_baseline_falls_back_to_bottom_for_content_without_a_baseline() {
        // A nested table has no baseline (a known simplification), so it should fall back to
        // the equivalent of `bottom`.
        let table = layout_table_html(
            r#"<table>
                <tr>
                    <td style="height: 80px;">a</td>
                    <td style="height: 10px;"><table><tr><td>nested</td></tr></table></td>
                </tr>
            </table>"#,
            "body { margin: 0; } td { vertical-align: baseline; padding: 0; }",
            700.0,
        );
        let cells = row_cells(&table, 0);
        let nested_cell = find_nested_table(&cells[1])
            .expect("expected the outer cell to contain a nested table")
            .rows[0]
            .cells[0]
            .layout
            .border_box();
        // The 10px cell is as tall as the nested table, since a cell's `height` is a minimum.
        let nested_bottom = nested_cell.y + nested_cell.height;
        assert!(
            (nested_bottom - 80.0).abs() < 0.5,
            "content without a baseline should fall back to bottom alignment (ending at 80px): {nested_bottom}"
        );
    }

    fn grid_cell(colspan: usize, rowspan: usize) -> TableCell {
        TableCell {
            node: Some(NodeId(0)),
            colspan,
            rowspan,
            content: LayoutBox::anonymous(BoxContent::Inline(Vec::new())),
        }
    }

    fn grid_row(cells: Vec<TableCell>) -> TableRow {
        TableRow {
            node: Some(NodeId(0)),
            cells,
            section: super::super::box_tree::TableSection::Body,
            group: None,
        }
    }

    /// Convert to a list of `(col_start, col_end)` to make the grid construction easy to check.
    fn grid_spans(grid: &[Vec<GridCell<'_>>]) -> Vec<Vec<(usize, usize)>> {
        grid.iter()
            .map(|row| row.iter().map(|gc| (gc.col_start, gc.col_end)).collect())
            .collect()
    }

    #[test]
    fn build_table_grid_matches_the_naive_colspan_walk_when_rowspan_is_always_one() {
        let rows = vec![
            grid_row(vec![grid_cell(2, 1), grid_cell(1, 1)]),
            grid_row(vec![grid_cell(1, 1), grid_cell(1, 1), grid_cell(1, 1)]),
        ];
        let (grid, column_count) = build_table_grid(&rows);
        assert_eq!(column_count, 3);
        assert_eq!(
            grid_spans(&grid),
            vec![vec![(0, 2), (2, 3)], vec![(0, 1), (1, 2), (2, 3)]]
        );
    }

    #[test]
    fn build_table_grid_skips_columns_occupied_by_a_rowspan_cell() {
        // Row 0: col0 is rowspan=2 and occupies two rows; col1 is an ordinary cell.
        // Row 1: only one cell, but col0 is still filled by the rowspan, so it should be
        // placed from col1.
        // Row 2: the rowspan has expired, so placement should start from col0 again.
        let rows = vec![
            grid_row(vec![grid_cell(1, 2), grid_cell(1, 1)]),
            grid_row(vec![grid_cell(1, 1)]),
            grid_row(vec![grid_cell(1, 1), grid_cell(1, 1)]),
        ];
        let (grid, column_count) = build_table_grid(&rows);
        assert_eq!(column_count, 2);
        assert_eq!(
            grid_spans(&grid),
            vec![vec![(0, 1), (1, 2)], vec![(1, 2)], vec![(0, 1), (1, 2)]]
        );
    }

    #[test]
    fn build_table_grid_handles_rowspan_and_colspan_combined() {
        // Row 0: a cell spanning col0..2 (colspan=2) with rowspan=2, occupying two rows.
        // Row 1: both col0 and col1 are filled, so the next cell is placed from col2.
        let rows = vec![
            grid_row(vec![grid_cell(2, 2), grid_cell(1, 1)]),
            grid_row(vec![grid_cell(1, 1)]),
        ];
        let (grid, column_count) = build_table_grid(&rows);
        assert_eq!(column_count, 3);
        assert_eq!(grid_spans(&grid), vec![vec![(0, 2), (2, 3)], vec![(2, 3)]]);
    }

    #[test]
    fn build_table_grid_counts_a_column_that_only_exists_after_a_rowspan_is_skipped() {
        // Row 0 is a single rowspan=2 cell. Its colspan sum is 1, but row 1's cell goes to
        // col1 because col0 is still filled, so the table has 2 columns.
        let rows = vec![
            grid_row(vec![grid_cell(1, 2)]),
            grid_row(vec![grid_cell(1, 1)]),
        ];
        let (grid, column_count) = build_table_grid(&rows);
        assert_eq!(
            column_count, 2,
            "the column opened up next to the rowspan cell must be counted"
        );
        assert_eq!(grid_spans(&grid), vec![vec![(0, 1)], vec![(1, 2)]]);
    }

    #[test]
    fn rowspan_cell_spans_the_full_height_of_the_rows_it_covers() {
        // "tall" (rowspan=2, an explicit 80px) exceeds the natural heights of rows 0 and 1
        // (which have only 10px cells), so both rows should expand to 40px each and "tall"
        // itself should end up exactly their sum (= 80px).
        let table = layout_table_html(
            r#"<table>
                <tr><td rowspan="2" style="height: 80px;">tall</td><td style="height: 10px;">a</td></tr>
                <tr><td style="height: 10px;">b</td></tr>
            </table>"#,
            "body { margin: 0; } td { padding: 0; }",
            700.0,
        );
        let row0 = row_cells(&table, 0);
        let row1 = row_cells(&table, 1);
        assert_eq!(row1.len(), 1, "row1 should only have its own single cell");

        assert!(
            (row0[0].layout.margin_box_height() - 80.0).abs() < 0.5,
            "the rowspan cell should span exactly the combined height of both rows: {}",
            row0[0].layout.margin_box_height()
        );
        assert!(
            (row0[1].layout.margin_box_height() - 40.0).abs() < 0.5,
            "row0's non-spanning cell should be stretched to row0's height(40px): {}",
            row0[1].layout.margin_box_height()
        );
        assert!(
            (row1[0].layout.border_box().y - 40.0).abs() < 0.5,
            "row1 should start after row0's height(40px): {}",
            row1[0].layout.border_box().y
        );
    }

    #[test]
    fn rowspan_cell_makes_the_following_row_skip_its_occupied_column() {
        // Row 1 has only one cell, but col0 is occupied by row 0's rowspan cell, so it
        // should be placed in col1 (the same column as row 0's second cell).
        let table = layout_table_html(
            r#"<table>
                <tr><td rowspan="2">tall</td><td>a</td></tr>
                <tr><td>b</td></tr>
            </table>"#,
            "body { margin: 0; }",
            700.0,
        );
        let row0_lefts = cell_lefts(&table, 0);
        let row1 = row_cells(&table, 1);
        assert!(
            (row1[0].layout.border_box().x - row0_lefts[1]).abs() < 0.5,
            "row1's single cell should land in column1 (same x as row0's second cell), not column0: row1_x={} row0_col1_x={}",
            row1[0].layout.border_box().x,
            row0_lefts[1]
        );
    }

    // ===== <colgroup>/<col> (column width settings) =====

    #[test]
    fn col_width_fixes_the_column_width_in_auto_layout() {
        // Set border-spacing to 0 so the column width and the cell's border-box width compare directly.
        let table = layout_table_html(
            r#"<table>
                 <colgroup><col style="width: 100px;"><col></colgroup>
                 <tr><td>a</td><td>bbbbbbbbbbbbbbbb</td></tr>
               </table>"#,
            "body { margin: 0; } table { width: 100%; border-spacing: 0; }",
            500.0,
        );
        let widths = cell_widths(&table, 0);
        assert!((widths[0] - 100.0).abs() < 0.5, "got {widths:?}");
        // The unspecified columns get all of the remaining width.
        assert!((widths[1] - 400.0).abs() < 0.5, "got {widths:?}");
    }

    #[test]
    fn col_percentage_width_resolves_against_the_table_width() {
        let table = layout_table_html(
            r#"<table>
                 <colgroup><col style="width: 20%;"><col></colgroup>
                 <tr><td>a</td><td>b</td></tr>
               </table>"#,
            "body { margin: 0; } table { border-spacing: 0; }",
            500.0,
        );
        let widths = cell_widths(&table, 0);
        assert!((widths[0] - 100.0).abs() < 0.5, "got {widths:?}");
    }

    #[test]
    fn col_span_applies_the_same_width_to_several_columns() {
        let table = layout_table_html(
            r#"<table>
                 <colgroup><col span="2" style="width: 50px;"><col></colgroup>
                 <tr><td>a</td><td>b</td><td>c</td></tr>
               </table>"#,
            "body { margin: 0; } table { width: 100%; border-spacing: 0; }",
            500.0,
        );
        let widths = cell_widths(&table, 0);
        assert!((widths[0] - 50.0).abs() < 0.5, "got {widths:?}");
        assert!((widths[1] - 50.0).abs() < 0.5, "got {widths:?}");
        assert!((widths[2] - 400.0).abs() < 0.5, "got {widths:?}");
    }

    #[test]
    fn colgroup_span_without_col_children_defines_the_columns_itself() {
        let table = layout_table_html(
            r#"<table>
                 <colgroup span="2" style="width: 60px;"></colgroup>
                 <tr><td>a</td><td>b</td><td>c</td></tr>
               </table>"#,
            "body { margin: 0; } table { width: 100%; border-spacing: 0; }",
            500.0,
        );
        let widths = cell_widths(&table, 0);
        assert!((widths[0] - 60.0).abs() < 0.5, "got {widths:?}");
        assert!((widths[1] - 60.0).abs() < 0.5, "got {widths:?}");
        assert!((widths[2] - 380.0).abs() < 0.5, "got {widths:?}");
    }

    #[test]
    fn columns_without_a_col_hint_share_the_rest_proportionally_to_their_content() {
        let table = layout_table_html(
            r#"<table>
                 <colgroup><col style="width: 100px;"><col><col></colgroup>
                 <tr><td>a</td><td>short</td><td>a much much much longer cell</td></tr>
               </table>"#,
            "body { margin: 0; } table { width: 100%; border-spacing: 0; }",
            500.0,
        );
        let widths = cell_widths(&table, 0);
        assert!((widths[0] - 100.0).abs() < 0.5, "got {widths:?}");
        assert!(
            widths[2] > widths[1],
            "the column with more content should get more of the remaining width: {widths:?}"
        );
        let total: f32 = widths.iter().sum();
        assert!((total - 500.0).abs() < 1.0, "got {widths:?}");
    }

    #[test]
    fn col_hints_wider_than_the_table_are_scaled_down_to_fit() {
        // When the settings add up to more than the available width, only the specified columns are scaled down.
        let table = layout_table_html(
            r#"<table>
                 <colgroup><col style="width: 600px;"><col style="width: 200px;"></colgroup>
                 <tr><td>a</td><td>b</td></tr>
               </table>"#,
            "body { margin: 0; } table { border-spacing: 0; }",
            400.0,
        );
        let widths = cell_widths(&table, 0);
        assert!((widths[0] - 300.0).abs() < 0.5, "got {widths:?}");
        assert!((widths[1] - 100.0).abs() < 0.5, "got {widths:?}");
    }

    #[test]
    fn col_width_takes_precedence_over_the_first_row_cell_in_fixed_layout() {
        let table = layout_table_html(
            r#"<table>
                 <colgroup><col style="width: 300px;"><col></colgroup>
                 <tr><td style="width: 100px;">a</td><td>b</td></tr>
               </table>"#,
            "body { margin: 0; } table { table-layout: fixed; border-spacing: 0; }",
            500.0,
        );
        let widths = cell_widths(&table, 0);
        assert!(
            (widths[0] - 300.0).abs() < 0.5,
            "the <col> width must win over the first row cell: {widths:?}"
        );
        assert!((widths[1] - 200.0).abs() < 0.5, "got {widths:?}");
    }

    #[test]
    fn a_table_without_colgroup_keeps_the_previous_behaviour() {
        // Regression check: with no hints at all, every column is scaled proportionally as before
        // (to the table's `width: 100%` here).
        let table = layout_table_html(
            r#"<table><tr><td>a</td><td>a much much much longer cell</td></tr></table>"#,
            "body { margin: 0; } table { width: 100%; border-spacing: 0; }",
            500.0,
        );
        let widths = cell_widths(&table, 0);
        let total: f32 = widths.iter().sum();
        assert!((total - 500.0).abs() < 1.0, "got {widths:?}");
        assert!(widths[1] > widths[0], "got {widths:?}");
    }

    /// The widest line laid out inside a box (descending through nested blocks).
    fn widest_line(b: &LaidOutBox) -> f32 {
        match &b.content {
            super::super::block::LaidOutContent::Inline(lines) => {
                lines.iter().map(|l| l.rect.width).fold(0.0, f32::max)
            }
            super::super::block::LaidOutContent::Blocks(children) => {
                children.iter().map(widest_line).fold(0.0, f32::max)
            }
            _ => 0.0,
        }
    }

    /// Assert that no cell's text runs past its content box (the content box is the cell's
    /// border box minus its horizontal padding, which these tests set to a known value).
    fn assert_no_cell_overflows(table: &LaidOutBox, padding: f32) {
        let super::super::block::LaidOutContent::Table(laid_table) = &table.content else {
            panic!("expected a laid-out table");
        };
        for row in &laid_table.rows {
            for cell in &row.cells {
                let content = cell.layout.border_box().width - 2.0 * padding;
                let line = widest_line(cell);
                assert!(
                    line <= content + 0.01,
                    "text of {line} overflows a cell content box of {content}"
                );
            }
        }
    }

    const SHRINK_HTML: &str = "<table><tr><th>ITEM</th><th>PRICE</th><th>TOTAL</th></tr>\
        <tr><td>Refund August overpayment caused by understated sibling deposit</td>\
        <td>$300.00</td><td>$3,480.00</td></tr></table>";
    const SHRINK_CSS: &str = "body { margin: 0; } td, th { padding: 4px; }";

    #[test]
    fn shrinking_takes_the_space_from_the_wrappable_column() {
        // The table's natural width is above 300, so it must shrink. The amounts cannot wrap,
        // so the long first column has to give up all of the space.
        let table = layout_table_html(SHRINK_HTML, SHRINK_CSS, 300.0);
        assert_no_cell_overflows(&table, 4.0);
        let widths = cell_widths(&table, 1);
        assert!(
            (widths.iter().sum::<f32>() - 300.0).abs() < 0.5,
            "got {widths:?}"
        );
    }

    #[test]
    fn a_column_of_unbreakable_text_keeps_its_min_content_width_at_any_table_width() {
        for containing in [260.0, 300.0, 400.0, 600.0] {
            let table = layout_table_html(SHRINK_HTML, SHRINK_CSS, containing);
            assert_no_cell_overflows(&table, 4.0);
        }
    }

    #[test]
    fn columns_overflow_instead_of_overlapping_when_min_content_exceeds_the_table() {
        // 60px cannot hold the two amounts side by side, so the table overflows its
        // container and the columns stay laid out one after another.
        let table = layout_table_html(SHRINK_HTML, SHRINK_CSS, 60.0);
        assert_no_cell_overflows(&table, 4.0);
        let lefts = cell_lefts(&table, 1);
        let widths = cell_widths(&table, 1);
        for i in 1..lefts.len() {
            assert!(
                lefts[i] >= lefts[i - 1] + widths[i - 1] - 0.01,
                "columns overlap: lefts {lefts:?}, widths {widths:?}"
            );
        }
    }

    #[test]
    fn fit_columns_shrinks_only_the_slack_above_min_content() {
        // natural 100 + 40, min 20 + 40: the whole 30 of shrinking comes out of column 0.
        let w = fit_columns(&[100.0, 40.0], || vec![20.0, 40.0], 110.0);
        assert!(
            (w[0] - 70.0).abs() < 0.01 && (w[1] - 40.0).abs() < 0.01,
            "{w:?}"
        );
        // The shrink is shared in proportion to the slack when both columns have some.
        let w = fit_columns(&[100.0, 50.0], || vec![40.0, 30.0], 120.0);
        assert!((w.iter().sum::<f32>() - 120.0).abs() < 0.01, "{w:?}");
        assert!(w[0] >= 40.0 && w[1] >= 30.0, "{w:?}");
    }

    #[test]
    fn fit_columns_stretches_proportionally_and_never_goes_below_min_content() {
        let w = fit_columns(&[10.0, 30.0], || vec![5.0, 30.0], 80.0);
        assert!(
            (w[0] - 20.0).abs() < 0.01 && (w[1] - 60.0).abs() < 0.01,
            "{w:?}"
        );
        // Even the min-content widths do not fit: they are kept (the table overflows).
        let w = fit_columns(&[100.0, 40.0], || vec![20.0, 40.0], 50.0);
        assert_eq!(w, vec![20.0, 40.0]);
    }

    #[test]
    fn unhinted_columns_keep_min_content_next_to_a_col_width_hint() {
        let table = layout_table_html(
            "<table><colgroup><col style=\"width: 130px\"><col><col></colgroup>\
             <tr><td>Refund August overpayment caused by understated sibling deposit</td>\
             <td>$300.00</td><td>$3,480.00</td></tr></table>",
            SHRINK_CSS,
            300.0,
        );
        assert_no_cell_overflows(&table, 4.0);
        let widths = cell_widths(&table, 0);
        assert!((widths[0] - 130.0).abs() < 0.5, "got {widths:?}");
    }

    /// The widest line from a full layout at width 0 (what min-content falls back to).
    fn slow_min_content(b: &LayoutBox, styles: &HashMap<NodeId, Rc<ComputedStyle>>) -> f32 {
        let BoxContent::Inline(spans) = &b.content else {
            panic!("expected inline content");
        };
        let mut discarded = Vec::new();
        let mut pos = PosCtx::new(&mut discarded, (0.0, 0.0));
        layout_inline_content(
            spans.as_slice(),
            styles,
            &test_fonts(),
            0.0,
            0.0,
            0.0,
            None,
            None,
            &mut pos,
        )
        .iter()
        .map(|l| l.rect.width)
        .fold(0.0f32, f32::max)
    }

    #[test]
    fn plain_text_min_content_matches_a_zero_width_line_layout() {
        clear_word_width_cache();
        let texts = [
            "$3,480.00",
            "Refund August overpayment caused by understated sibling deposit",
            "  leading and   trailing   ",
            "a-very-long-hyphenated-word is here",
            "W i i i",
        ];
        for css in [
            "",
            "td { letter-spacing: 2px; font-size: 20px; }",
            "td { letter-spacing: -1px; }",
            "td { hyphens: auto; }",
            "td { hyphens: none; }",
            "td { text-indent: 20px; }",
        ] {
            for text in texts {
                let dom =
                    html::parse(format!("<table><tr><td>{text}</td></tr></table>").as_bytes());
                let ua = user_agent_stylesheet();
                let styles = compute_styles(&dom, &ua, &parse_stylesheet(css));
                let tree = build_box_tree(&dom, &styles);
                fn first_cell(b: &LayoutBox) -> Option<&LayoutBox> {
                    match &b.content {
                        BoxContent::Table(t) => t.rows.first()?.cells.first().map(|c| &c.content),
                        BoxContent::Blocks(children) => children.iter().find_map(first_cell),
                        _ => None,
                    }
                }
                let cell = first_cell(&tree).expect("cell");
                let BoxContent::Inline(spans) = &cell.content else {
                    panic!("expected inline content");
                };
                let fast = plain_text_min_content_width(spans, &styles, &test_fonts(), || {
                    measure_natural_content_width(cell, &styles, &test_fonts())
                });
                let slow = slow_min_content(cell, &styles);
                match fast {
                    Some(fast) => assert!(
                        (fast - slow).abs() < 0.01,
                        "{text:?} with {css:?}: fast {fast} vs layout {slow}"
                    ),
                    // `text-indent` is left to the full layout.
                    None => assert!(css.contains("text-indent"), "{text:?} with {css:?}"),
                }
            }
        }
    }

    const NOWRAP_ROW: &str = r#"<table><tr><td class="item">Refund August overpayment caused by an understated sibling deposit, final</td><td>$3,480.00</td></tr></table>"#;

    #[test]
    fn nowrap_cell_keeps_its_line_and_the_table_box_grows_with_the_columns() {
        let css = "body { margin: 0; } table { width: 540px; border-spacing: 0; } .item { white-space: nowrap; }";
        let table = layout_table_html(NOWRAP_ROW, css, 800.0);
        let widths = cell_widths(&table, 0);
        let total: f32 = widths.iter().sum();
        assert!(total > 540.0, "columns must overflow 540px, got {widths:?}");
        assert!(
            (table.layout.content.width - total).abs() < 0.5,
            "the table box must grow with its columns: box {} vs columns {total}",
            table.layout.content.width
        );
    }

    #[test]
    fn table_box_keeps_its_specified_width_when_the_columns_fit() {
        let css = "body { margin: 0; } table { width: 800px; border-spacing: 0; } .item { white-space: nowrap; }";
        let table = layout_table_html(NOWRAP_ROW, css, 800.0);
        assert!((table.layout.content.width - 800.0).abs() < 0.5);
    }

    /// The border box width of the first element with this tag.
    fn laid_out_width_of(html_src: &str, css: &str, containing_width: f32, tag: &str) -> f32 {
        let dom = html::parse(html_src.as_bytes());
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(css);
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, containing_width);
        let node = find(&dom, dom.document(), tag).expect("element not found");
        find_laid_out(&laid, node)
            .expect("box not found")
            .layout
            .border_box()
            .width
    }

    #[test]
    fn float_with_nowrap_text_does_not_shrink_below_the_line() {
        let css = "body { margin: 0; } .w { width: 60px; } .f { float: left; }";
        let nowrap = laid_out_width_of(
            r#"<div class="w"><p class="f" style="white-space: nowrap">aaaa bbbb cccc dddd</p></div>"#,
            css,
            800.0,
            "p",
        );
        let wide = laid_out_width_of(
            r#"<div><p class="f" style="white-space: nowrap">aaaa bbbb cccc dddd</p></div>"#,
            css,
            800.0,
            "p",
        );
        assert!((nowrap - wide).abs() < 0.5, "{nowrap} vs {wide}");
        assert!(nowrap > 60.0);
    }

    #[test]
    fn float_with_wrappable_text_still_shrinks_to_the_available_width() {
        let css = "body { margin: 0; } .w { width: 100px; } .f { float: left; }";
        let w = laid_out_width_of(
            r#"<div class="w"><p class="f">aaaa bbbb cccc dddd eeee ffff</p></div>"#,
            css,
            800.0,
            "p",
        );
        assert!((w - 100.0).abs() < 0.5, "got {w}");
    }
}
