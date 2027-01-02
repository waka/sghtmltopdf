//! Drawing the borders of a table with `border-collapse: collapse`. The layout has decided
//! which border goes on each edge of the grid (see `layout::CollapsedBorders`).

use crate::layout::{CollapsedBorder, CollapsedRow, LaidOutBox, LaidOutTable, PageSettings};
use crate::style::BorderStyle;

use super::borders::{render_border_side, BorderSideCorners, BorderSideKind};
use super::document::{to_pdf_y, RenderTarget};

/// Draw the collapsed borders of `table`, the content of `b`, or of the part of it on a page.
///
/// Each border is centred on its edge of the grid. Equal borders in line with each other are
/// drawn as one.
pub(super) fn render_collapsed_borders(
    content: &mut RenderTarget<'_>,
    b: &LaidOutBox,
    table: &LaidOutTable,
    settings: &PageSettings,
) {
    let Some(grid) = Grid::new(b, table) else {
        return;
    };
    for line in 0..grid.lines.len() {
        let borders = &grid.lines[line].borders;
        let mut column = 0;
        while column < borders.len() {
            let start = column;
            column += 1;
            while column < borders.len()
                && borders[column] == borders[start]
                && grid.joint(line, column).lets_through(&borders[start], true)
            {
                column += 1;
            }
            let (x0, x1) = (
                grid.joint(line, start).right_starts,
                grid.joint(line, column).left_ends,
            );
            let Line {
                y, above, below, ..
            } = grid.lines[line];
            let width = borders[start].width;
            let band = Band {
                x0,
                x1,
                y0: y - width / 2.0,
                y1: y + width / 2.0,
            };
            let visible = Band {
                y0: y - width * above,
                y1: y + width * below,
                ..band
            };
            band.draw(
                content,
                settings,
                &borders[start],
                BorderSideKind::Top,
                visible,
            );
        }
    }
    for column in 0..grid.columns.len() {
        let mut row = 0;
        while row < grid.rows.len() {
            let start = row;
            let border = grid.side(row, column);
            row += 1;
            while row < grid.rows.len()
                && grid.side(row, column) == border
                && grid.joint(row, column).lets_through(&border, false)
            {
                row += 1;
            }
            // The lines of a `double` border cross those of another one it meets.
            let (top, bottom) = (grid.joint(start, column), grid.joint(row, column));
            let x = grid.columns[column];
            let band = Band {
                x0: x - border.width / 2.0,
                x1: x + border.width / 2.0,
                y0: if top.winner_looks_like(&border) {
                    top.top
                } else {
                    top.down_starts
                },
                y1: if bottom.winner_looks_like(&border) {
                    bottom.bottom
                } else {
                    bottom.up_ends
                },
            };
            band.draw(content, settings, &border, BorderSideKind::Left, band);
        }
    }
}

/// The rows of a table on one page, with the edges between them.
struct Grid<'a> {
    /// The X of the edges between the columns.
    columns: Vec<f32>,
    rows: Vec<&'a CollapsedRow>,
    /// The edges between the rows, one more than there are rows.
    lines: Vec<Line>,
}

/// An edge above or below a row, across the whole table.
struct Line {
    y: f32,
    borders: Vec<CollapsedBorder>,
    /// How much of the width of the borders is drawn above and below `y`: half, or nothing on
    /// the far side of a page break.
    above: f32,
    below: f32,
}

/// Where the borders that meet at one point of the grid end. The strongest one runs on to the
/// far side of the others.
struct Joint {
    left_ends: f32,
    right_starts: f32,
    up_ends: f32,
    down_starts: f32,
    /// The top and the bottom of the borders between the rows.
    top: f32,
    bottom: f32,
    winner: CollapsedBorder,
    winner_is_horizontal: bool,
}

impl<'a> Grid<'a> {
    /// `None` for a table with separate borders or no rows.
    fn new(b: &LaidOutBox, table: &'a LaidOutTable) -> Option<Self> {
        let rows: Vec<&CollapsedRow> = table
            .rows
            .iter()
            .map(|row| row.collapsed.as_deref())
            .collect::<Option<_>>()?;
        let (first, last) = (rows.first()?, rows.last()?);
        let left = b.layout.content.x;
        let columns = first.columns.iter().map(|x| left + x).collect();
        let column_count = first.columns.len() - 1;
        // No border at an edge that a page break inside a row made.
        let at = |borders: &[CollapsedBorder], column: usize| {
            borders
                .get(column)
                .copied()
                .unwrap_or(CollapsedBorder::NONE)
        };
        let mut lines = Vec::with_capacity(rows.len() + 1);
        for (i, row) in rows.iter().enumerate() {
            // Two rows that only meet on this page, as below a repeated `<thead>`, have
            // different borders at the edge between them.
            let borders = (0..column_count)
                .map(|column| match i.checked_sub(1) {
                    Some(previous) => at(&rows[previous].below, column).or(at(&row.above, column)),
                    None => at(&row.above, column),
                })
                .collect();
            lines.push(Line {
                y: match i.checked_sub(1) {
                    Some(previous) => table.rows[previous].bottom,
                    None => table.rows[i].top,
                },
                borders,
                above: if i > 0 || first.first { 0.5 } else { 0.0 },
                below: 0.5,
            });
        }
        lines.push(Line {
            y: table.rows.last()?.bottom,
            borders: (0..column_count)
                .map(|column| at(&last.below, column))
                .collect(),
            above: 0.5,
            below: if last.last { 0.5 } else { 0.0 },
        });
        Some(Self {
            columns,
            rows,
            lines,
        })
    }

    /// The border at the edge `column` between the columns, beside `row`.
    fn side(&self, row: usize, column: usize) -> CollapsedBorder {
        self.rows[row].sides[column]
    }

    /// The point where the edge `line` between the rows meets the edge `column` between the
    /// columns.
    fn joint(&self, line: usize, column: usize) -> Joint {
        let Line {
            y,
            ref borders,
            above,
            below,
        } = self.lines[line];
        let x = self.columns[column];
        let before = |i: usize| i.checked_sub(1);
        let none = CollapsedBorder::NONE;
        let left = before(column).map_or(none, |i| borders[i]);
        let right = borders.get(column).copied().unwrap_or(none);
        let up = before(line).map_or(none, |row| self.side(row, column));
        let down = if line < self.rows.len() {
            self.side(line, column)
        } else {
            none
        };
        let horizontal = left.or(right);
        let vertical = up.or(down);
        let winner = horizontal.or(vertical);
        let winner_is_horizontal = winner == horizontal;
        let (top, bottom) = (y - horizontal.width * above, y + horizontal.width * below);
        if winner_is_horizontal {
            let far_side = if left == winner {
                x + vertical.width / 2.0
            } else {
                x - vertical.width / 2.0
            };
            Joint {
                left_ends: far_side,
                right_starts: far_side,
                up_ends: top,
                down_starts: bottom,
                top,
                bottom,
                winner,
                winner_is_horizontal,
            }
        } else {
            let far_side = if up == winner { bottom } else { top };
            Joint {
                left_ends: x - vertical.width / 2.0,
                right_starts: x + vertical.width / 2.0,
                up_ends: far_side,
                down_starts: far_side,
                top,
                bottom,
                winner,
                winner_is_horizontal,
            }
        }
    }
}

impl Joint {
    /// Whether `border` continues through the joint: no stronger border crosses it there, or
    /// the one that does looks the same.
    fn lets_through(&self, border: &CollapsedBorder, horizontal: bool) -> bool {
        self.winner_is_horizontal == horizontal || self.winner_looks_like(border)
    }

    /// Whether `border` and the strongest border here cross each other without a visible edge.
    fn winner_looks_like(&self, border: &CollapsedBorder) -> bool {
        matches!(border.style, BorderStyle::Solid | BorderStyle::Double)
            && self.winner.style == border.style
            && self.winner.color == border.color
    }
}

/// The area of a border, in the coordinates of the page's content area.
#[derive(Clone, Copy, PartialEq)]
struct Band {
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
}

impl Band {
    /// Draw `border` over the band, but only the part of it in `visible`.
    fn draw(
        self,
        content: &mut RenderTarget<'_>,
        settings: &PageSettings,
        border: &CollapsedBorder,
        side: BorderSideKind,
        visible: Band,
    ) {
        if border.width <= 0.0 || self.x1 <= self.x0 || self.y1 <= self.y0 {
            return;
        }
        // CSS2.1 17.6.2: where borders collapse, `inset` is drawn as `ridge` and `outset` as
        // `groove`. A border too thin for the two tones of these is solid, as in Chrome.
        let style = match border.style {
            BorderStyle::Inset | BorderStyle::Outset | BorderStyle::Ridge | BorderStyle::Groove
                if border.width <= 1.0 =>
            {
                BorderStyle::Solid
            }
            BorderStyle::Inset => BorderStyle::Ridge,
            BorderStyle::Outset => BorderStyle::Groove,
            style => style,
        };
        let band = if style == BorderStyle::Solid {
            visible
        } else {
            self
        };
        let corner = |x: f32, y: f32| (settings.margin.left + x, to_pdf_y(settings, y));
        let (top_left, top_right) = (corner(band.x0, band.y0), corner(band.x1, band.y0));
        let (bottom_left, bottom_right) = (corner(band.x0, band.y1), corner(band.x1, band.y1));
        let corners = match side {
            BorderSideKind::Left => {
                BorderSideCorners::new(bottom_left, top_left, top_right, bottom_right)
            }
            _ => BorderSideCorners::new(top_left, top_right, bottom_right, bottom_left),
        };
        let clipped = band != visible;
        if clipped {
            let (x, y) = corner(visible.x0, visible.y1);
            content.save_state();
            content.rect(x, y, visible.x1 - visible.x0, visible.y1 - visible.y0);
            content.clip_nonzero();
            content.end_path();
        }
        render_border_side(content, side, style, border.color, border.width, corners);
        if clipped {
            content.restore_state();
        }
    }
}
