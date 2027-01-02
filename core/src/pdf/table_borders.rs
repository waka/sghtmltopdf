//! The borders of tables with `border-collapse: collapse`: which of the borders that meet at an
//! edge wins, and the parts drawn in the gaps between rows.

use std::collections::HashMap;
use std::rc::Rc;

use crate::html::NodeId;
use crate::layout::{
    resolve_border, EdgeSizes, LaidOutBox, LaidOutTable, LaidOutTableRow, PageSettings, Rect,
};
use crate::style::{BorderStyle, ComputedStyle, Length, RgbaColor};

use super::borders::{render_border_side, BorderSideCorners, BorderSideKind};
use super::document::{to_pdf_y, RenderTarget};

/// How one cell is drawn under `border-collapse: collapse`.
pub(super) struct CollapsedCell {
    /// The borders the cell draws, merged with its neighbours'.
    top: BorderEdge,
    right: BorderEdge,
    bottom: BorderEdge,
    left: BorderEdge,
    /// The padding that makes the box start where the borders its neighbours draw end.
    padding: EdgeSizes,
}

impl CollapsedCell {
    /// Give a copy of the cell and of its style these borders and this padding, to be drawn.
    ///
    /// The thickness actually drawn comes from `layout.border` (an `EdgeSizes` computed when
    /// layout settled) rather than `ComputedStyle` (see `borders::render_border`), so it is set in
    /// both.
    pub(super) fn apply_to(&self, cell: &mut LaidOutBox, style: &mut ComputedStyle) {
        set_top_edge(style, self.top);
        set_right_edge(style, self.right);
        set_bottom_edge(style, self.bottom);
        set_left_edge(style, self.left);
        cell.layout.border = resolve_border(style);
        cell.layout.padding = self.padding;
    }
}

/// Resolve every cell of a table (`all_cells`, in the order they are drawn).
///
/// The layout leaves every cell room for borders of its own, so that between two cells there is
/// room for both borders where only one is drawn, by the cell on the left or above. The cell on
/// the other side is made to start where that border ends: its background and its other borders
/// would otherwise leave a gap beside it.
pub(super) fn resolve_collapsed_cells(
    all_cells: &[&LaidOutBox],
    rows: &CollapsedRows<'_>,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
) -> Vec<CollapsedCell> {
    let mut resolved: Vec<CollapsedCell> = all_cells
        .iter()
        .map(|cell| {
            let own = cell.node.and_then(|n| styles.get(&n)).cloned();
            resolve_collapsed_cell(cell, &own.unwrap_or_default(), all_cells, rows, styles)
        })
        .collect();
    // A page can hold thousands of cells, so the neighbours are looked up by the edge they share
    // with a cell instead of comparing every pair.
    let by_right = CellsByEdge::new(all_cells, |b| b.x + b.width);
    let by_bottom = CellsByEdge::new(all_cells, |b| b.y + b.height);
    for (i, cell) in all_cells.iter().enumerate() {
        let rect = cell.layout.border_box();
        let row_above = rows.row_starting_at(rect.y).and_then(|r| r.checked_sub(1));
        // Where the borders drawn along the left and the top edge end. Of several with
        // different widths the widest counts, for the cell not to cover it.
        let left = by_right
            .at(rect.x)
            .filter(|&n| {
                let o = all_cells[n].layout.border_box();
                collapse_ranges_overlap(rect.y, rect.y + rect.height, o.y, o.y + o.height)
            })
            .map(|n| {
                let (content, padding) = (all_cells[n].layout.content, all_cells[n].layout.padding);
                content.x + content.width + padding.right + resolved[n].right.0
            })
            .reduce(f32::max);
        // The space for the row borders may lie between the cell and the ones above.
        let end_of_row_above = row_above.map(|r| rows.rows[r].cells_bottom);
        let mut top = by_bottom
            .at(rect.y)
            .chain(end_of_row_above.into_iter().flat_map(|y| by_bottom.at(y)))
            .filter(|&n| {
                let o = all_cells[n].layout.border_box();
                collapse_ranges_overlap(rect.x, rect.x + rect.width, o.x, o.x + o.width)
            })
            .map(|n| {
                let (content, padding) = (all_cells[n].layout.content, all_cells[n].layout.padding);
                content.y + content.height + padding.bottom + resolved[n].bottom.0
            })
            .reduce(f32::max);
        if let (None, Some(r)) = (top, row_above) {
            // No cell above: the row draws the border there (see [`render_collapsed_row_gaps`]).
            let style = cell.node.and_then(|n| styles.get(&n)).map(Rc::as_ref);
            let own = style
                .map(|s| border_edge(s.border_top_width.0, s.border_top_style, s.border_top_color));
            let edges = rows.bottom_edges(r).chain(own).chain(rows.top_edges(r + 1));
            top = Some(rows.rows[r].border_start() + merge_border_edges(edges).0);
        }
        let content = cell.layout.content;
        if let Some(x) = left {
            resolved[i].padding.left = (content.x - x).max(0.0);
        }
        if let Some(y) = top {
            resolved[i].padding.top = (content.y - y).max(0.0);
        }
    }
    resolved
}

/// The cells of a table sorted by where one of their edges is, to find those that end at a given
/// place.
struct CellsByEdge(Vec<(f32, usize)>);

impl CellsByEdge {
    fn new(all_cells: &[&LaidOutBox], edge: impl Fn(&Rect) -> f32) -> Self {
        let mut cells: Vec<(f32, usize)> = all_cells
            .iter()
            .enumerate()
            .map(|(i, cell)| (edge(&cell.layout.border_box()), i))
            .collect();
        cells.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        Self(cells)
    }

    /// The indices of the cells whose edge is at `position`.
    fn at(&self, position: f32) -> impl Iterator<Item = usize> + '_ {
        let start = self
            .0
            .partition_point(|&(edge, _)| edge <= position - COLLAPSE_EPSILON);
        self.0[start..]
            .iter()
            .take_while(move |&&(edge, _)| edge < position + COLLAPSE_EPSILON)
            .map(|&(_, i)| i)
    }
}

/// Under `border-collapse: collapse`, merge `cell`'s borders with its neighbours'. The padding is
/// left as in the layout.
///
/// Layout itself is identical to the separate model regardless of `border-collapse`, so
/// under collapse `h_spacing`/`v_spacing` become 0 and neighbouring cells' rectangles touch
/// at matching coordinates. That lets a neighbour be found purely by deciding geometrically
/// whether the rectangles touch, without keeping separate rowspan/colspan grid
/// information.
///
/// To keep the same boundary from being drawn twice, from both sides, the direction is
/// always "if a left neighbour is found, do not draw my left edge (the right-hand side draws
/// the merged border as its right edge)" (and likewise for top and bottom). The boundary
/// between a cell and the table itself is out of scope (the table's own borders are drawn as
/// a band outside the border box and do not overlap a cell's rectangle, so no double drawing
/// arises). Where several neighbours touch one edge (a rowspan, say), the first found is used.
fn resolve_collapsed_cell(
    cell: &LaidOutBox,
    cell_style: &ComputedStyle,
    all_cells: &[&LaidOutBox],
    rows: &CollapsedRows<'_>,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
) -> CollapsedCell {
    const EPSILON: f32 = COLLAPSE_EPSILON;
    let ranges_overlap = collapse_ranges_overlap;

    let rect = cell.layout.border_box();
    let own_top = border_edge(
        cell_style.border_top_width.0,
        cell_style.border_top_style,
        cell_style.border_top_color,
    );
    let own_right = border_edge(
        cell_style.border_right_width.0,
        cell_style.border_right_style,
        cell_style.border_right_color,
    );
    let own_bottom = border_edge(
        cell_style.border_bottom_width.0,
        cell_style.border_bottom_style,
        cell_style.border_bottom_color,
    );
    let own_left = border_edge(
        cell_style.border_left_width.0,
        cell_style.border_left_style,
        cell_style.border_left_color,
    );
    let mut resolved = CollapsedCell {
        top: own_top,
        right: own_right,
        bottom: own_bottom,
        left: own_left,
        padding: cell.layout.padding,
    };
    let start_row = rows.row_starting_at(rect.y);
    let end_row = rows.row_ending_at(rect.y + rect.height);

    let has_left_neighbor = all_cells.iter().any(|other| {
        let o = other.layout.border_box();
        (o.x + o.width - rect.x).abs() < EPSILON
            && ranges_overlap(rect.y, rect.y + rect.height, o.y, o.y + o.height)
    });
    if has_left_neighbor {
        resolved.left = border_edge(0.0, BorderStyle::None, own_left.2);
    } else if let Some(i) = start_row.filter(|_| (rect.x - rows.left).abs() < EPSILON) {
        let edges = std::iter::once(own_left).chain(rows.side_edges(i, Side::Left));
        resolved.left = merge_border_edges(edges);
    }

    let has_top_neighbor = all_cells.iter().any(|other| {
        let o = other.layout.border_box();
        (o.y + o.height - rect.y).abs() < EPSILON
            && ranges_overlap(rect.x, rect.x + rect.width, o.x, o.x + o.width)
    });
    // With a row above, the boundary belongs to the side above: either the cell there (which
    // merges in this cell's top) or, where the row above has no cell, that row's own segment
    // (see [`render_collapsed_row_gaps`]).
    if has_top_neighbor || start_row.is_some_and(|i| i > 0) {
        resolved.top = border_edge(0.0, BorderStyle::None, own_top.2);
    } else if start_row.is_some() {
        resolved.top = merge_border_edges([own_top, rows.first_top_edge()]);
    }

    if let Some(right_neighbor) = all_cells.iter().find(|other| {
        let o = other.layout.border_box();
        (o.x - (rect.x + rect.width)).abs() < EPSILON
            && ranges_overlap(rect.y, rect.y + rect.height, o.y, o.y + o.height)
    }) {
        let neighbor_style = right_neighbor
            .node
            .and_then(|n| styles.get(&n))
            .cloned()
            .unwrap_or_default();
        let theirs = border_edge(
            neighbor_style.border_left_width.0,
            neighbor_style.border_left_style,
            neighbor_style.border_left_color,
        );
        resolved.right = resolve_border_conflict(own_right, theirs);
    } else if let Some(i) = start_row.filter(|_| (rect.x + rect.width - rows.right).abs() < EPSILON)
    {
        let edges = std::iter::once(own_right).chain(rows.side_edges(i, Side::Right));
        resolved.right = merge_border_edges(edges);
    }

    let upper: Vec<BorderEdge> = match end_row {
        Some(i) if i + 1 == rows.rows.len() => vec![own_bottom, rows.last_bottom_edge()],
        Some(i) => std::iter::once(own_bottom)
            .chain(rows.bottom_edges(i))
            .collect(),
        None => vec![own_bottom],
    };
    let bottom_neighbor = all_cells.iter().find(|other| {
        let o = other.layout.border_box();
        (o.y - (rect.y + rect.height)).abs() < EPSILON
            && ranges_overlap(rect.x, rect.x + rect.width, o.x, o.x + o.width)
    });
    let lower: Vec<BorderEdge> = if let Some(bottom_neighbor) = bottom_neighbor {
        let neighbor_style = bottom_neighbor
            .node
            .and_then(|n| styles.get(&n))
            .cloned()
            .unwrap_or_default();
        let theirs = border_edge(
            neighbor_style.border_top_width.0,
            neighbor_style.border_top_style,
            neighbor_style.border_top_color,
        );
        let below = rows.row_starting_at(bottom_neighbor.layout.border_box().y);
        std::iter::once(theirs)
            .chain(below.into_iter().flat_map(|i| rows.top_edges(i)))
            .collect()
    } else {
        end_row
            .map(|i| i + 1)
            .filter(|&i| i < rows.rows.len())
            .map(|i| rows.top_edges(i).collect())
            .unwrap_or_default()
    };
    resolved.bottom = merge_border_edges(upper.into_iter().chain(lower));
    resolved
}

/// An edge with `style: none` counts as an effective width of 0 regardless of the width set
/// (the same normalisation as `layout::resolve_border`, to keep the width comparison in
/// `resolve_border_conflict` simple).
fn border_edge(width: f32, style: BorderStyle, color: RgbaColor) -> (f32, BorderStyle, RgbaColor) {
    if style == BorderStyle::None {
        (0.0, BorderStyle::None, color)
    } else {
        (width, style, color)
    }
}

/// The tolerance allowed when deciding whether collapsed table rectangles touch (guarding
/// against floating-point rounding).
const COLLAPSE_EPSILON: f32 = 0.5;

fn collapse_ranges_overlap(a_start: f32, a_end: f32, b_start: f32, b_end: f32) -> bool {
    a_start < b_end - COLLAPSE_EPSILON && b_start < a_end - COLLAPSE_EPSILON
}

/// One border edge as `(effective width, style, colour)` (see [`border_edge`]).
type BorderEdge = (f32, BorderStyle, RgbaColor);

#[derive(Debug, Clone, Copy)]
enum Side {
    Left,
    Right,
}

/// Merge every edge meeting at one boundary with [`resolve_border_conflict`]. On a full tie
/// the earlier edge wins, so callers list the cell's own edge before its row's and the row's
/// before its row group's (CSS2.1 17.6.2.1, rule 4).
fn merge_border_edges(edges: impl IntoIterator<Item = BorderEdge>) -> BorderEdge {
    edges
        .into_iter()
        .reduce(resolve_border_conflict)
        .unwrap_or((
            0.0,
            BorderStyle::None,
            RgbaColor {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 0.0,
            },
        ))
}

fn set_left_edge(style: &mut ComputedStyle, (width, border_style, color): BorderEdge) {
    style.border_left_width = Length(width);
    style.border_left_style = border_style;
    style.border_left_color = color;
}

fn set_right_edge(style: &mut ComputedStyle, (width, border_style, color): BorderEdge) {
    style.border_right_width = Length(width);
    style.border_right_style = border_style;
    style.border_right_color = color;
}

fn set_bottom_edge(style: &mut ComputedStyle, (width, border_style, color): BorderEdge) {
    style.border_bottom_width = Length(width);
    style.border_bottom_style = border_style;
    style.border_bottom_color = color;
}

fn set_top_edge(style: &mut ComputedStyle, (width, border_style, color): BorderEdge) {
    style.border_top_width = Length(width);
    style.border_top_style = border_style;
    style.border_top_color = color;
}

/// One table row's band, with the styles of the row and of its row group, for merging row
/// and row-group borders into the collapsed cell borders.
///
/// A row's band runs from the top of its cells to the top of the next row (the bottom of its
/// tallest cell for the last row); `cells_bottom` is where its cells end, above the space the
/// layout keeps for the borders below the row. A row that holds no cell of its own (an empty
/// one, or one with every column taken by a `rowspan` from above) has no band and takes no
/// part.
#[derive(Debug)]
struct CollapsedRow<'a> {
    top: f32,
    bottom: f32,
    cells_bottom: f32,
    /// The room the row's cells have for borders of their own at their top and bottom.
    own_top: f32,
    own_bottom: f32,
    row: Option<&'a ComputedStyle>,
    group: Option<&'a ComputedStyle>,
    first_in_group: bool,
    last_in_group: bool,
}

impl CollapsedRow<'_> {
    /// Where the border below the row starts: within its cells, like the one they draw.
    fn border_start(&self) -> f32 {
        self.cells_bottom - self.own_bottom
    }
}

/// One row's top or bottom edges and, where its group starts or ends there, the group's.
fn row_edges<'a>(
    row: &LaidOutTableRow,
    styles: &'a HashMap<NodeId, Rc<ComputedStyle>>,
    top: bool,
) -> impl Iterator<Item = BorderEdge> + 'a {
    let style_of = |node: Option<NodeId>| node.and_then(|n| styles.get(&n)).map(Rc::as_ref);
    let group_ends = if top {
        row.first_in_group
    } else {
        row.last_in_group
    };
    let edge = move |s: &ComputedStyle| {
        if top {
            border_edge(s.border_top_width.0, s.border_top_style, s.border_top_color)
        } else {
            border_edge(
                s.border_bottom_width.0,
                s.border_bottom_style,
                s.border_bottom_color,
            )
        }
    };
    style_of(row.node)
        .map(edge)
        .into_iter()
        .chain(style_of(row.group).filter(|_| group_ends).map(edge))
}

/// `edge` with its width scaled by `share`, for a collapsed border split by a page break.
fn scale_edge((width, style, color): BorderEdge, share: f32) -> BorderEdge {
    (width * share, style, color)
}

/// The rows of one table (or of the part of it placed on a page) under
/// `border-collapse: collapse`, spanning `left..right` (the outer edges of the cells).
#[derive(Debug, Default)]
pub(super) struct CollapsedRows<'a> {
    rows: Vec<CollapsedRow<'a>>,
    left: f32,
    right: f32,
    /// At a page break above the first row or below the last, the edges of the row across it
    /// and the part of the border there that this fragment draws (see [`crate::layout::TableBreak`]).
    across_above: Option<(Vec<BorderEdge>, f32)>,
    across_below: Option<(Vec<BorderEdge>, f32)>,
}

impl<'a> CollapsedRows<'a> {
    pub(super) fn new(
        table: &LaidOutTable,
        all_cells: &[&LaidOutBox],
        styles: &'a HashMap<NodeId, Rc<ComputedStyle>>,
    ) -> Self {
        let rows = &table.rows;
        let style_of = |node: Option<NodeId>| node.and_then(|n| styles.get(&n)).map(Rc::as_ref);
        let mut bands: Vec<CollapsedRow<'a>> = Vec::new();
        for row in rows {
            let Some(top) = row
                .cells
                .iter()
                .map(|c| c.layout.border_box().y)
                .reduce(f32::min)
            else {
                continue;
            };
            let cell_bottoms = row
                .cells
                .iter()
                .map(|c| c.layout.border_box().y + c.layout.border_box().height);
            // A cell spanning rows below ends lower than the row; the others end with it.
            let cells_bottom = cell_bottoms.clone().fold(f32::MAX, f32::min);
            let bottom = cell_bottoms.fold(top, f32::max);
            let widest = |width: fn(&EdgeSizes) -> f32| {
                let widths = row.cells.iter().map(|c| width(&c.layout.border));
                widths.fold(0.0, f32::max)
            };
            bands.push(CollapsedRow {
                top,
                bottom,
                cells_bottom,
                own_top: widest(|border| border.top),
                own_bottom: widest(|border| border.bottom),
                row: style_of(row.node),
                group: style_of(row.group),
                first_in_group: row.first_in_group,
                last_in_group: row.last_in_group,
            });
        }
        for i in 1..bands.len() {
            let next_top = bands[i].top;
            bands[i - 1].bottom = next_top;
        }
        let left = all_cells
            .iter()
            .map(|c| c.layout.border_box().x)
            .fold(f32::MAX, f32::min);
        let right = all_cells
            .iter()
            .map(|c| c.layout.border_box().x + c.layout.border_box().width)
            .fold(f32::MIN, f32::max);
        Self {
            rows: bands,
            left,
            right,
            across_above: rows
                .first()
                .and_then(|r| r.break_above.as_ref())
                .map(|b| (row_edges(&b.row, styles, false).collect(), b.share)),
            across_below: rows
                .last()
                .and_then(|r| r.break_below.as_ref())
                .map(|b| (row_edges(&b.row, styles, true).collect(), b.share)),
        }
    }

    /// The row and group edges along the top of the first row. Below a page break, Chrome
    /// draws the border of the boundary there split between the two pages, so the edges of
    /// the row above the break are merged in and this page's share of the width is drawn.
    fn first_top_edge(&self) -> BorderEdge {
        let own = self.top_edges(0);
        match &self.across_above {
            Some((across, share)) => scale_edge(
                merge_border_edges(across.iter().copied().chain(own)),
                *share,
            ),
            None => merge_border_edges(own),
        }
    }

    /// The row and group edges along the bottom of the last row, split above a page break
    /// (see [`Self::first_top_edge`]).
    fn last_bottom_edge(&self) -> BorderEdge {
        let own = self.bottom_edges(self.rows.len() - 1);
        match &self.across_below {
            Some((across, share)) => scale_edge(
                merge_border_edges(own.chain(across.iter().copied())),
                *share,
            ),
            None => merge_border_edges(own),
        }
    }

    fn row_starting_at(&self, y: f32) -> Option<usize> {
        self.rows
            .iter()
            .position(|r| (r.top - y).abs() < COLLAPSE_EPSILON)
    }

    fn row_ending_at(&self, y: f32) -> Option<usize> {
        self.rows
            .iter()
            .position(|r| (r.cells_bottom - y).abs() < COLLAPSE_EPSILON)
    }

    /// The top edges of row `i` and, for the first row of a group, of the group.
    fn top_edges(&self, i: usize) -> impl Iterator<Item = BorderEdge> + '_ {
        let r = &self.rows[i];
        let edge = |s: &ComputedStyle| {
            border_edge(s.border_top_width.0, s.border_top_style, s.border_top_color)
        };
        r.row
            .map(edge)
            .into_iter()
            .chain(r.group.filter(|_| r.first_in_group).map(edge))
    }

    /// The bottom edges of row `i` and, for the last row of a group, of the group.
    fn bottom_edges(&self, i: usize) -> impl Iterator<Item = BorderEdge> + '_ {
        let r = &self.rows[i];
        let edge = |s: &ComputedStyle| {
            border_edge(
                s.border_bottom_width.0,
                s.border_bottom_style,
                s.border_bottom_color,
            )
        };
        r.row
            .map(edge)
            .into_iter()
            .chain(r.group.filter(|_| r.last_in_group).map(edge))
    }

    /// The left or right edges of row `i` and of its group.
    fn side_edges(&self, i: usize, side: Side) -> impl Iterator<Item = BorderEdge> + '_ {
        let r = &self.rows[i];
        let edge = move |s: &ComputedStyle| match side {
            Side::Left => border_edge(
                s.border_left_width.0,
                s.border_left_style,
                s.border_left_color,
            ),
            Side::Right => border_edge(
                s.border_right_width.0,
                s.border_right_style,
                s.border_right_color,
            ),
        };
        r.row.map(edge).into_iter().chain(r.group.map(edge))
    }
}

/// The parts of `left..right` that no rectangle in `covers` (given as x ranges) reaches.
fn uncovered_ranges(left: f32, right: f32, mut covers: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    covers.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut gaps = Vec::new();
    let mut x = left;
    for (start, end) in covers {
        if start > x + COLLAPSE_EPSILON {
            gaps.push((x, start.min(right)));
        }
        x = x.max(end);
    }
    if right > x + COLLAPSE_EPSILON {
        gaps.push((x, right));
    }
    gaps
}

/// Draw the row and row-group borders across the parts of a row that hold no cell, under
/// `border-collapse: collapse`. A row with fewer cells than the table has columns still
/// spans the whole table width, so its (and its group's) top and bottom borders run past the
/// last cell, as in browsers. Where a cell does sit, its own merged border carries the row's
/// and group's edges instead (see [`resolve_collapsed_cell_style`]).
///
/// The same direction rule as the cells keeps each boundary drawn once: a segment draws the
/// bottom boundary merged with what lies below (a cell's top, the next row's and group's top),
/// and draws its top boundary only for the first row.
pub(super) fn render_collapsed_row_gaps(
    content: &mut RenderTarget<'_>,
    rows: &CollapsedRows<'_>,
    all_cells: &[&LaidOutBox],
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    settings: &PageSettings,
) {
    let cells_in_band = |top: f32, bottom: f32| -> Vec<(f32, f32)> {
        all_cells
            .iter()
            .map(|c| c.layout.border_box())
            .filter(|b| collapse_ranges_overlap(top, bottom, b.y, b.y + b.height))
            .map(|b| (b.x, b.x + b.width))
            .collect()
    };
    for (i, row) in rows.rows.iter().enumerate() {
        for (x0, x1) in uncovered_ranges(rows.left, rows.right, cells_in_band(row.top, row.bottom))
        {
            if i == 0 {
                let edge = rows.first_top_edge();
                draw_horizontal_edge(
                    content,
                    settings,
                    x0,
                    x1,
                    row.top + row.own_top,
                    edge,
                    BorderSideKind::Top,
                );
            }
            let upper: Vec<BorderEdge> = rows.bottom_edges(i).collect();
            let Some(next) = rows.rows.get(i + 1) else {
                let edge = rows.last_bottom_edge();
                draw_horizontal_edge(
                    content,
                    settings,
                    x0,
                    x1,
                    row.border_start(),
                    edge,
                    BorderSideKind::Bottom,
                );
                continue;
            };
            // Split the segment where cells of the next row begin, so each piece merges with
            // the cell below it.
            let lower_row: Vec<BorderEdge> = rows.top_edges(i + 1).collect();
            let below: Vec<(f32, f32, BorderEdge)> = all_cells
                .iter()
                .filter(|c| (c.layout.border_box().y - next.top).abs() < COLLAPSE_EPSILON)
                .filter_map(|c| {
                    let b = c.layout.border_box();
                    let (a, e) = (b.x.max(x0), (b.x + b.width).min(x1));
                    let s = c.node.and_then(|n| styles.get(&n))?;
                    let top =
                        border_edge(s.border_top_width.0, s.border_top_style, s.border_top_color);
                    (e - a > COLLAPSE_EPSILON).then_some((a, e, top))
                })
                .collect();
            let mut pieces: Vec<(f32, f32, Option<BorderEdge>)> =
                below.iter().map(|&(a, e, top)| (a, e, Some(top))).collect();
            let covered = below.iter().map(|&(a, e, _)| (a, e)).collect();
            pieces.extend(
                uncovered_ranges(x0, x1, covered)
                    .into_iter()
                    .map(|(a, e)| (a, e, None)),
            );
            for (a, e, cell_top) in pieces {
                // The edges above come first and so win a full tie, as at a boundary between
                // two cells.
                let edges = upper
                    .iter()
                    .copied()
                    .chain(cell_top)
                    .chain(lower_row.iter().copied());
                let edge = merge_border_edges(edges);
                draw_horizontal_edge(
                    content,
                    settings,
                    a,
                    e,
                    row.border_start(),
                    edge,
                    BorderSideKind::Bottom,
                );
            }
        }
    }
}

/// Draw one horizontal border band between `x0` and `x1` on the outer side of the edge at
/// `y`: above it for the top edge of a row ([`BorderSideKind::Top`]), below it for the bottom
/// edge ([`BorderSideKind::Bottom`]).
///
/// A collapsed cell draws its borders outwards from its padding in the same way, whatever width
/// they get from a neighbour, row or group, so a segment that starts where the borders of the
/// cells in its row do lines up with them.
fn draw_horizontal_edge(
    content: &mut RenderTarget<'_>,
    settings: &PageSettings,
    x0: f32,
    x1: f32,
    y: f32,
    (width, border_style, color): BorderEdge,
    side: BorderSideKind,
) {
    let x0 = settings.margin.left + x0;
    let x1 = settings.margin.left + x1;
    let y = to_pdf_y(settings, y);
    let corners = match side {
        BorderSideKind::Top => {
            BorderSideCorners::new((x0, y + width), (x1, y + width), (x1, y), (x0, y))
        }
        _ => BorderSideCorners::new((x1, y - width), (x0, y - width), (x0, y), (x1, y)),
    };
    render_border_side(content, side, border_style, color, width, corners);
}

/// A simplified version of CSS2.1 section 17.6.2's border conflict resolution: the thicker
/// width wins, and at equal widths the style priority decides (in the spec's order of
/// apparent strength: double > solid > dashed > dotted > ridge > outset > groove > inset >
/// none). `hidden` is absent from [`BorderStyle`] and is unsupported. On a tie in both width and style, `a` is taken
fn resolve_border_conflict(
    a: (f32, BorderStyle, RgbaColor),
    b: (f32, BorderStyle, RgbaColor),
) -> (f32, BorderStyle, RgbaColor) {
    if a.0 != b.0 {
        return if a.0 > b.0 { a } else { b };
    }
    fn style_priority(s: BorderStyle) -> u8 {
        match s {
            BorderStyle::Double => 8,
            BorderStyle::Solid => 7,
            BorderStyle::Dashed => 6,
            BorderStyle::Dotted => 5,
            BorderStyle::Ridge => 4,
            BorderStyle::Outset => 3,
            BorderStyle::Groove => 2,
            BorderStyle::Inset => 1,
            BorderStyle::None => 0,
        }
    }
    if style_priority(a.1) != style_priority(b.1) {
        return if style_priority(a.1) > style_priority(b.1) {
            a
        } else {
            b
        };
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_border_conflict_prefers_the_wider_border() {
        let wide = (
            3.0,
            BorderStyle::Solid,
            RgbaColor {
                red: 255,
                green: 0,
                blue: 0,
                alpha: 255.0,
            },
        );
        let narrow = (
            1.0,
            BorderStyle::Solid,
            RgbaColor {
                red: 0,
                green: 0,
                blue: 255,
                alpha: 255.0,
            },
        );
        assert_eq!(resolve_border_conflict(wide, narrow), wide);
        assert_eq!(resolve_border_conflict(narrow, wide), wide);
    }

    #[test]
    fn resolve_border_conflict_prefers_a_stronger_style_when_widths_tie() {
        let solid = (
            1.0,
            BorderStyle::Solid,
            RgbaColor {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 255.0,
            },
        );
        let dotted = (
            1.0,
            BorderStyle::Dotted,
            RgbaColor {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 255.0,
            },
        );
        let double = (
            1.0,
            BorderStyle::Double,
            RgbaColor {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 255.0,
            },
        );
        assert_eq!(resolve_border_conflict(solid, dotted), solid);
        assert_eq!(resolve_border_conflict(double, solid), double);
    }

    #[test]
    fn resolve_border_conflict_ignores_a_declared_width_when_style_is_none() {
        // An edge with `style: none` counts as an effective width of 0 regardless of the width
        // set, so it should lose even where the width alone would seem to "win".
        let none_but_wide = (
            10.0,
            BorderStyle::None,
            RgbaColor {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 255.0,
            },
        );
        let thin_solid = (
            1.0,
            BorderStyle::Solid,
            RgbaColor {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 255.0,
            },
        );
        let a = border_edge(none_but_wide.0, none_but_wide.1, none_but_wide.2);
        let b = border_edge(thin_solid.0, thin_solid.1, thin_solid.2);
        assert_eq!(resolve_border_conflict(a, b), b);
    }
}
