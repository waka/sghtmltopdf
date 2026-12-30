//! `border-collapse: collapse` (CSS2.1 17.6.2): which of the borders that meet at each edge of
//! a table's grid wins, and how much room it takes.
//!
//! A border is centred on its edge of the grid, so each of the two cells beside it has half of
//! its width as a border of its own. At the outer edges of the table the other half is the
//! table's border. The table box is built with these widths, and the layout then needs nothing
//! special: the rows and columns touch, and a page break between two rows leaves each page the
//! half inside its own row.

use std::collections::HashMap;
use std::rc::Rc;

use crate::html::NodeId;
use crate::style::{BorderStyle, CaptionSide, ComputedStyle, RgbaColor};

use super::box_tree::{TableBox, TableRow};
use super::geometry::EdgeSizes;
use super::table::build_table_grid;

/// The border at one edge of the grid of a table with collapsed borders.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CollapsedBorder {
    /// The whole width, half of it on each side of the edge. 0 where there is no border.
    pub width: f32,
    pub style: BorderStyle,
    pub color: RgbaColor,
}

impl CollapsedBorder {
    pub const NONE: Self = Self {
        width: 0.0,
        style: BorderStyle::None,
        color: RgbaColor::BLACK,
    };

    fn new(width: f32, style: BorderStyle, color: RgbaColor) -> Self {
        if style == BorderStyle::None || width <= 0.0 {
            Self::NONE
        } else {
            Self {
                width,
                style,
                color,
            }
        }
    }

    fn top(s: &ComputedStyle) -> Self {
        Self::new(s.border_top_width.0, s.border_top_style, s.border_top_color)
    }

    fn right(s: &ComputedStyle) -> Self {
        Self::new(
            s.border_right_width.0,
            s.border_right_style,
            s.border_right_color,
        )
    }

    fn bottom(s: &ComputedStyle) -> Self {
        Self::new(
            s.border_bottom_width.0,
            s.border_bottom_style,
            s.border_bottom_color,
        )
    }

    fn left(s: &ComputedStyle) -> Self {
        Self::new(
            s.border_left_width.0,
            s.border_left_style,
            s.border_left_color,
        )
    }

    /// The winner of two borders that meet (CSS2.1 17.6.2.1): the wider one, or at equal widths
    /// the one with the stronger style. On a full tie it is `self`, so callers start with the
    /// border of a cell, then add those of its row, its row group and the table. `hidden` is
    /// absent from [`BorderStyle`] and is unsupported.
    pub fn or(self, other: Self) -> Self {
        let strength = |b: &Self| match b.style {
            BorderStyle::Double => 8,
            BorderStyle::Solid => 7,
            BorderStyle::Dashed => 6,
            BorderStyle::Dotted => 5,
            BorderStyle::Ridge => 4,
            BorderStyle::Outset => 3,
            BorderStyle::Groove => 2,
            BorderStyle::Inset => 1,
            BorderStyle::None => 0,
        };
        if other.width > self.width
            || (other.width == self.width && strength(&other) > strength(&self))
        {
            other
        } else {
            self
        }
    }
}

/// The borders of a whole table with `border-collapse: collapse`.
///
/// Rows with the same borders share them, so a long table costs little more than its first rows.
#[derive(Debug, Clone)]
pub struct CollapsedBorders {
    /// `horizontal[r]` holds the borders above row `r`, one per column. The last element holds
    /// those below the last row.
    pub(super) horizontal: Vec<Rc<[CollapsedBorder]>>,
    /// `vertical[r]` holds the borders beside the columns in row `r`, one more than there are
    /// columns.
    pub(super) vertical: Vec<Rc<[CollapsedBorder]>>,
}

impl CollapsedBorders {
    /// The part of the outer borders outside the grid: the table's own border.
    ///
    /// Each side takes its widest border, as in Chrome. CSS2.1 looks only at the first row for
    /// the left and the right, and lets a wider border further down stick out of the table.
    pub(super) fn outer(&self) -> EdgeSizes {
        let line = |line: Option<&Rc<[CollapsedBorder]>>| {
            widest_half(line.into_iter().flat_map(|line| line.iter()))
        };
        EdgeSizes {
            top: line(self.horizontal.first()),
            right: widest_half(self.vertical.iter().filter_map(|row| row.last())),
            bottom: line(self.horizontal.last()),
            left: widest_half(self.vertical.iter().filter_map(|row| row.first())),
        }
    }

    /// The borders around each row, for edges between the columns at `columns`. Rows with the
    /// same borders share them here too.
    pub(super) fn around_rows(&self, columns: &[f32]) -> Vec<Rc<CollapsedRow>> {
        let columns: Rc<[f32]> = columns.into();
        let mut rows: Vec<Rc<CollapsedRow>> = Vec::with_capacity(self.vertical.len());
        for (r, sides) in self.vertical.iter().enumerate() {
            let (above, below) = (&self.horizontal[r], &self.horizontal[r + 1]);
            let (first, last) = (r == 0, r + 1 == self.vertical.len());
            let same = rows.last().filter(|row| {
                Rc::ptr_eq(&row.above, above)
                    && Rc::ptr_eq(&row.below, below)
                    && Rc::ptr_eq(&row.sides, sides)
                    && (row.first, row.last) == (first, last)
            });
            rows.push(match same {
                Some(row) => Rc::clone(row),
                None => Rc::new(CollapsedRow {
                    columns: Rc::clone(&columns),
                    above: Rc::clone(above),
                    below: Rc::clone(below),
                    sides: Rc::clone(sides),
                    first,
                    last,
                }),
            });
        }
        rows
    }
}

/// The borders around one row of a laid-out table with `border-collapse: collapse`.
#[derive(Debug, Clone)]
pub struct CollapsedRow {
    /// The X of the edges between the columns, from the left edge of the table's content.
    pub columns: Rc<[f32]>,
    /// One border per column. Both are empty at an edge a page break inside the row made.
    pub above: Rc<[CollapsedBorder]>,
    pub below: Rc<[CollapsedBorder]>,
    /// One border per edge in `columns`.
    pub sides: Rc<[CollapsedBorder]>,
    /// Whether this is the first or the last row of the whole table. Only there is the border
    /// drawn in full: any other row that starts or ends a page draws the half inside the row.
    pub first: bool,
    pub last: bool,
}

impl CollapsedRow {
    /// The room above the row for the part of its border outside the grid.
    pub(super) fn outer_top(&self) -> f32 {
        if self.first {
            widest_half(self.above.iter())
        } else {
            0.0
        }
    }

    /// The room below the row for the part of its border outside the grid.
    pub(super) fn outer_bottom(&self) -> f32 {
        if self.last {
            widest_half(self.below.iter())
        } else {
            0.0
        }
    }

    /// The room `next` needs above it on a page where it follows this row, but not in the
    /// table. The border between them is then that of this row, and `next` may have less room
    /// for its half.
    pub(super) fn gap_before(&self, next: &Self) -> f32 {
        (widest_half(self.below.iter()) - widest_half(next.above.iter())).max(0.0)
    }
}

/// Half the width of the widest of `borders`.
fn widest_half<'a>(borders: impl Iterator<Item = &'a CollapsedBorder>) -> f32 {
    borders.map(|b| b.width).fold(0.0, f32::max) / 2.0
}

/// Resolve the borders of `table`, whose style is `style`. Gives each cell its share of the
/// borders around it and returns the table's own share.
///
/// The space the table's share takes on the side of the caption is not part of the border of
/// the table's box, which holds the caption too: `layout_table` keeps it between the two.
pub(super) fn collapse_borders(
    table: &mut TableBox,
    style: &ComputedStyle,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
) -> EdgeSizes {
    let borders = resolve(&table.rows, style, styles);
    let shares = cell_shares(&table.rows, &borders);
    let cells = table.rows.iter_mut().flat_map(|row| &mut row.cells);
    for (cell, share) in cells.zip(shares) {
        cell.content.collapsed_border = Some(Box::new(share));
    }
    let mut outer = borders.outer();
    if table.caption.is_some() {
        match table.caption_side {
            CaptionSide::Top => outer.top = 0.0,
            CaptionSide::Bottom => outer.bottom = 0.0,
        }
    }
    table.collapsed_borders = Some(Box::new(borders));
    outer
}

/// The half of the borders around it that each cell takes, in document order. A cell beside
/// several others takes half of the widest border there.
fn cell_shares(rows: &[TableRow], borders: &CollapsedBorders) -> Vec<EdgeSizes> {
    let (grid, _) = build_table_grid(rows);
    grid.iter()
        .flatten()
        .map(|gc| {
            let columns = gc.col_start..gc.col_end;
            let end = (gc.row_index + gc.cell.rowspan).min(rows.len());
            let rows = &borders.vertical[gc.row_index..end];
            let side = |column: usize| widest_half(rows.iter().map(|row| &row[column]));
            EdgeSizes {
                top: widest_half(borders.horizontal[gc.row_index][columns.clone()].iter()),
                right: side(gc.col_end),
                bottom: widest_half(borders.horizontal[end][columns].iter()),
                left: side(gc.col_start),
            }
        })
        .collect()
}

/// The winner at each edge of the grid of `rows`.
fn resolve(
    rows: &[TableRow],
    table: &ComputedStyle,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
) -> CollapsedBorders {
    let (grid, column_count) = build_table_grid(rows);
    let row_count = rows.len();
    let style_of = |node: Option<NodeId>| node.and_then(|n| styles.get(&n)).map(Rc::as_ref);
    let mut horizontal = vec![vec![CollapsedBorder::NONE; column_count]; row_count + 1];
    let mut vertical = vec![vec![CollapsedBorder::NONE; column_count + 1]; row_count];
    // The edges between two rows that a `rowspan` cell covers have no border.
    let mut covered = vec![Vec::new(); row_count + 1];
    let meet = |edge: &mut CollapsedBorder, border: CollapsedBorder| *edge = edge.or(border);

    // On a full tie, the cell further to the left or the top wins, then the row, then the row
    // group, and then the table (CSS2.1 17.6.2.1, rule 4). So the right and bottom borders of
    // every cell come first.
    let cells = || grid.iter().flatten();
    for gc in cells() {
        let Some(style) = style_of(gc.cell.node) else {
            continue;
        };
        let end = (gc.row_index + gc.cell.rowspan).min(row_count);
        for row in &mut vertical[gc.row_index..end] {
            meet(&mut row[gc.col_end], CollapsedBorder::right(style));
        }
        for edge in &mut horizontal[end][gc.col_start..gc.col_end] {
            meet(edge, CollapsedBorder::bottom(style));
        }
    }
    for gc in cells() {
        let end = (gc.row_index + gc.cell.rowspan).min(row_count);
        for line in &mut covered[gc.row_index + 1..end] {
            line.push(gc.col_start..gc.col_end);
        }
        let Some(style) = style_of(gc.cell.node) else {
            continue;
        };
        for row in &mut vertical[gc.row_index..end] {
            meet(&mut row[gc.col_start], CollapsedBorder::left(style));
        }
        for edge in &mut horizontal[gc.row_index][gc.col_start..gc.col_end] {
            meet(edge, CollapsedBorder::top(style));
        }
    }

    for (b, line) in horizontal.iter_mut().enumerate() {
        let above = b.checked_sub(1).map(|r| &rows[r]);
        let below = rows.get(b);
        let group_ends = above.map(|row| row.group) != below.map(|row| row.group);
        let of_the_rows = [
            above
                .and_then(|row| style_of(row.node))
                .map(CollapsedBorder::bottom),
            below
                .and_then(|row| style_of(row.node))
                .map(CollapsedBorder::top),
            above
                .filter(|_| group_ends)
                .and_then(|row| style_of(row.group))
                .map(CollapsedBorder::bottom),
            below
                .filter(|_| group_ends)
                .and_then(|row| style_of(row.group))
                .map(CollapsedBorder::top),
            (b == 0).then(|| CollapsedBorder::top(table)),
            (b == row_count).then(|| CollapsedBorder::bottom(table)),
        ]
        .into_iter()
        .flatten()
        .fold(CollapsedBorder::NONE, CollapsedBorder::or);
        for (column, edge) in line.iter_mut().enumerate() {
            if !covered[b].iter().any(|columns| columns.contains(&column)) {
                meet(edge, of_the_rows);
            }
        }
    }
    for (row, line) in rows.iter().zip(&mut vertical) {
        let around = || {
            [style_of(row.node), style_of(row.group), Some(table)]
                .into_iter()
                .flatten()
        };
        for style in around() {
            meet(&mut line[0], CollapsedBorder::left(style));
            meet(&mut line[column_count], CollapsedBorder::right(style));
        }
    }

    CollapsedBorders {
        horizontal: share_equal(horizontal),
        vertical: share_equal(vertical),
    }
}

/// Keep one copy of the lines equal to the one before them.
fn share_equal(lines: Vec<Vec<CollapsedBorder>>) -> Vec<Rc<[CollapsedBorder]>> {
    let mut shared: Vec<Rc<[CollapsedBorder]>> = Vec::with_capacity(lines.len());
    for line in lines {
        match shared.last() {
            Some(last) if **last == *line => shared.push(Rc::clone(last)),
            _ => shared.push(line.into()),
        }
    }
    shared
}

#[cfg(test)]
mod tests {
    use super::*;

    fn border(width: f32, style: BorderStyle) -> CollapsedBorder {
        CollapsedBorder::new(width, style, RgbaColor::BLACK)
    }

    #[test]
    fn the_wider_border_wins() {
        let wide = border(3.0, BorderStyle::Dotted);
        let narrow = border(1.0, BorderStyle::Double);
        assert_eq!(wide.or(narrow), wide);
        assert_eq!(narrow.or(wide), wide);
    }

    #[test]
    fn the_stronger_style_wins_at_equal_widths() {
        use BorderStyle::*;
        let by_strength = [Double, Solid, Dashed, Dotted, Ridge, Outset, Groove, Inset];
        for pair in by_strength.map(|style| border(1.0, style)).windows(2) {
            assert_eq!(pair[0].or(pair[1]), pair[0]);
            assert_eq!(pair[1].or(pair[0]), pair[0]);
        }
    }

    #[test]
    fn the_first_border_wins_a_full_tie() {
        let first = border(1.0, BorderStyle::Solid);
        let second = CollapsedBorder {
            color: RgbaColor {
                red: 255,
                ..RgbaColor::BLACK
            },
            ..first
        };
        assert_eq!(first.or(second), first);
        assert_eq!(second.or(first), second);
    }

    #[test]
    fn a_wide_border_with_the_style_none_loses() {
        let none = border(10.0, BorderStyle::None);
        let thin = border(1.0, BorderStyle::Dotted);
        assert_eq!(none, CollapsedBorder::NONE);
        assert_eq!(none.or(thin), thin);
    }
}
