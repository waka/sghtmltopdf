//! Splitting the `rowspan` cells of a table at the page breaks between the rows they span.
//!
//! A table is split row by row, so where the parts of a spanning cell end is only known as its
//! rows are placed. [`SpanningCells`] follows them: at every break inside a cell it notes the
//! part of the cell on that page, and once the last row of the cell is placed it paginates the
//! content over the parts, as if each were a page of its own.
//!
//! Content that fits in the first part is aligned within it (`vertical-align`), so that a short
//! label is seen on the page its group starts on (#234). Longer content starts at the top of the
//! cell and goes on from part to part. What the breaks move down in the cell may need more room
//! than its rows have, so `place_table` makes the last row taller by that much, as the layout
//! does for a spanning cell taller than its rows (see [`SpanningCells::needed_bottom`]).
use super::super::block::{
    shift_box_y_in_place, FragmentationHints, LaidOutBox, LaidOutContent, LaidOutTableRow, RowSpan,
};
use super::super::box_tree::TableSection;
use super::super::geometry::{Layout, Rect};
use super::overflow::{paginate_alone_on, Overflow};
use super::table::table_row_own_bottom;
use super::{
    can_be_split, enclose_content, fragment_layout, margin_box_top, visible_bottom, Page, PageTops,
    PaginationState, OVERFLOW_EPSILON,
};

/// The spanning cells whose last row has not been placed on a settled fragment yet.
#[derive(Default)]
pub(super) struct SpanningCells {
    /// Those that start in the fragment being put together.
    placed: Vec<PlacedCell>,
    /// Those a page break has already split.
    crossing: Vec<CrossingCell>,
}

struct PlacedCell {
    /// The index of the cell's row in the fragment.
    row: usize,
    span: RowSpan,
    /// Whether the content has already been split because it overflows the cell. Its part on
    /// this page then stays as it is.
    content_split: bool,
}

/// A cell split by a page break, with its whole content.
struct CrossingCell {
    cell: LaidOutBox,
    span: RowSpan,
    parts: Vec<CellPart>,
}

/// The part of a spanning cell on one page.
struct CellPart {
    /// Where the box standing for it is: the page, the table fragment there, and the row and the
    /// cell in that fragment.
    page: usize,
    fragment: usize,
    row: usize,
    cell: usize,
    /// The in-page top and bottom of the part.
    top: f32,
    foot: f32,
}

impl SpanningCells {
    /// Note the spanning cells of a row placed at `row` in the fragment being put together.
    /// `content_split` says for which cells the content is already split.
    pub(super) fn place(&mut self, row: usize, spans: &[RowSpan], content_split: &[usize]) {
        self.placed.extend(spans.iter().map(|&span| PlacedCell {
            row,
            span,
            content_split: content_split.contains(&span.cell),
        }));
    }

    /// Forget the cells of the rows taken back from the fragment, which keeps `keep` rows.
    pub(super) fn take_back(&mut self, keep: usize) {
        self.placed.retain(|placed| placed.row < keep);
    }

    /// Whether a cell from a row above reaches into row `index` of the table.
    pub(super) fn cover(&self, index: usize) -> bool {
        self.placed.iter().any(|c| c.span.end_row >= index)
            || self.crossing.iter().any(|c| c.span.end_row >= index)
    }

    /// Whether the content of a cell that reaches into row `index` can be split. `rows` are those
    /// of the fragment being put together.
    pub(super) fn can_be_split(
        &self,
        index: usize,
        rows: &[LaidOutTableRow],
        page_height: f32,
    ) -> bool {
        let placed = self
            .placed
            .iter()
            .filter(|c| c.span.end_row >= index)
            .map(|c| &rows[c.row].cells[c.span.cell]);
        let crossing = self
            .crossing
            .iter()
            .filter(|c| c.span.end_row >= index)
            .map(|c| &c.cell);
        placed
            .chain(crossing)
            .any(|cell| can_be_split(cell, page_height))
    }

    /// The in-page Y the cells ending with row `index` have to reach on the current page to hold
    /// what is left of their content. `None` when no split cell ends there.
    ///
    /// `top` is where the part on this page starts, and `later_top` where one on a page after it
    /// would. Content that needs those pages too is counted down them, one below another: the
    /// result is then below the foot of the page.
    pub(super) fn needed_bottom(
        &self,
        index: usize,
        top: f32,
        page_height: f32,
        later_top: f32,
    ) -> Option<f32> {
        self.crossing
            .iter()
            .filter(|c| c.span.end_row == index)
            .map(|c| {
                let layout = &c.cell.layout;
                let below = layout.padding.bottom + layout.border.bottom + layout.margin.bottom;
                let pages = paginate_content(
                    &mut c.cell.clone(),
                    c.span.shift,
                    &c.parts,
                    top,
                    page_height,
                    later_top,
                );
                let this_page = c.parts.len();
                let end = pages
                    .iter()
                    .enumerate()
                    .skip(this_page)
                    .filter_map(|(page, placed)| {
                        let pages_on = (page - this_page) as f32;
                        lowest(&placed.boxes)
                            .map(|bottom| bottom + pages_on * (page_height - later_top))
                    })
                    .fold(top, f32::max);
                end + below
            })
            .reduce(f32::max)
    }

    /// Row `index` of the table became `extra` taller, and the cells that reach into it with it.
    /// `rows` are those of the fragment being put together.
    pub(super) fn grow(&self, index: usize, extra: f32, rows: &mut [LaidOutTableRow]) {
        for c in self.placed.iter().filter(|c| c.span.end_row >= index) {
            rows[c.row].cells[c.span.cell].layout.content.height += extra;
        }
    }

    /// The fragment put together so far was just placed on the current page as its last box, and
    /// its rows end at the in-page Y `foot`. `next_row` is the index in the table of the row that
    /// follows it: a cell spanning that row is split here, and the content of one that ended
    /// above it is distributed over its parts, the last of which ends with the cell's own last
    /// row.
    ///
    /// Content no part has room for goes to `overflow`. `later_top` is as in
    /// [`Self::needed_bottom`].
    pub(super) fn settle(
        &mut self,
        next_row: usize,
        foot: f32,
        page_height: f32,
        later_top: f32,
        state: &mut PaginationState<'_>,
        overflow: &mut Overflow,
    ) {
        if self.placed.is_empty() && self.crossing.is_empty() {
            return;
        }
        let page = state.current_index();
        let foot = foot.min(page_height);
        let boxes = &mut state.active_mut().boxes;
        let fragment = boxes.len().saturating_sub(1);
        let Some(LaidOutContent::Table(table)) = boxes.last_mut().map(|b| &mut b.content) else {
            return;
        };
        let held_pages = !self.crossing.is_empty();

        // The part of a cell from the pages before stands in the first row below the head.
        let first_row = table
            .rows
            .iter()
            .position(|row| row.section != TableSection::Head)
            .unwrap_or(0);
        // Where they end is looked up before they are added to that row, which may be the one a
        // cell ends with.
        let feet: Vec<f32> = self
            .crossing
            .iter()
            .map(|c| {
                // The rows of the fragment go down to the one above `next_row`.
                let rows_from_end = next_row.saturating_sub(c.span.end_row);
                let end_row = table.rows.len().checked_sub(rows_from_end);
                end_row
                    .and_then(|i| table.rows.get(i))
                    .map_or(foot, |row| table_row_own_bottom(row).min(foot))
            })
            .collect();
        if let Some(row) = table.rows.get_mut(first_row) {
            for (c, foot) in self.crossing.iter_mut().zip(feet) {
                c.parts.push(CellPart {
                    page,
                    fragment,
                    row: first_row,
                    cell: row.cells.len(),
                    top: row.top,
                    foot,
                });
                row.cells.push(without_content(&c.cell));
            }
        }
        for PlacedCell {
            row,
            span,
            content_split,
        } in self.placed.drain(..)
        {
            if span.end_row < next_row {
                continue;
            }
            let slot = &mut table.rows[row].cells[span.cell];
            let mut cell = without_content(slot);
            if !content_split {
                std::mem::swap(&mut cell.content, &mut slot.content);
            }
            self.crossing.push(CrossingCell {
                parts: vec![CellPart {
                    page,
                    fragment,
                    row,
                    cell: span.cell,
                    top: margin_box_top(&cell),
                    foot,
                }],
                cell,
                span,
            });
        }

        // The parts are filled in once the cell ends, so their pages are kept until then.
        if !held_pages && !self.crossing.is_empty() {
            state.enter_split();
        }
        let (ended, open): (Vec<_>, Vec<_>) = std::mem::take(&mut self.crossing)
            .into_iter()
            .partition(|c| c.span.end_row < next_row);
        self.crossing = open;
        for c in ended {
            c.distribute(page_height, later_top, state, overflow);
        }
        if held_pages && self.crossing.is_empty() {
            state.exit_split();
        }
    }
}

impl CrossingCell {
    /// Fill in the parts of the cell, the last of which was just placed.
    fn distribute(
        mut self,
        page_height: f32,
        later_top: f32,
        state: &mut PaginationState<'_>,
        overflow: &mut Overflow,
    ) {
        let Some((last_part, parts)) = self.parts.split_last() else {
            return;
        };
        let mut pages = paginate_content(
            &mut self.cell,
            self.span.shift,
            parts,
            last_part.top,
            page_height,
            later_top,
        );
        while pages.last().is_some_and(|page| page.boxes.is_empty()) {
            pages.pop();
        }
        let layout = self.cell.layout;

        // The content is all in the first part: align it there.
        let align_down = match pages.as_slice() {
            [only] => {
                let bottom = lowest(&only.boxes).unwrap_or(page_height);
                let spare = (page_height - bottom).max(0.0);
                match self.span.align {
                    Some(share) => spare * share,
                    None => spare.min(self.span.shift),
                }
            }
            _ => 0.0,
        };

        let last = self.parts.len() - 1;
        let mut pages = pages.into_iter();
        for (i, part) in self.parts.iter().enumerate() {
            let (is_first, is_last) = (i == 0, i == last);
            let mut boxes = pages.next().unwrap_or_default().boxes;
            // The last part was paginated down to the foot of its page, the others to their own.
            let mut shift = if is_last {
                0.0
            } else {
                page_height - part.foot
            };
            if is_first {
                shift -= align_down;
            }
            for b in &mut boxes {
                shift_box_y_in_place(b, shift);
            }
            let content_top = if is_first {
                part.top + layout.margin.top + layout.border.top + layout.padding.top
            } else {
                part.top
            };
            let content_bottom = if is_last {
                part.foot - layout.padding.bottom - layout.border.bottom - layout.margin.bottom
            } else {
                part.foot
            };
            let table = &mut state.get_mut(part.page).boxes[part.fragment].content;
            let LaidOutContent::Table(table) = table else {
                continue;
            };
            let cell = &mut table.rows[part.row].cells[part.cell];
            cell.layout = fragment_layout(&layout, content_top, content_bottom, is_first, is_last);
            if !boxes.is_empty() {
                cell.content = LaidOutContent::Blocks(boxes);
            }
        }
        let drawn_as_unit = self.cell.fragmentation.drawn_as_unit();
        overflow.extend(
            pages.map(|page| enclose_content(drawn_as_unit, self.cell.node, &layout, page.boxes)),
        );
    }
}

/// Paginate the content of `cell` over `parts`, the part starting at `last_top` on the page after
/// them, which goes down to the foot of that page, and whole pages below `later_top` after it.
/// `shift` is how far `vertical-align` moved the content down, which is undone.
///
/// The parts are laid with their feet at `page_height`, so that they differ only in where they
/// start.
fn paginate_content(
    cell: &mut LaidOutBox,
    shift: f32,
    parts: &[CellPart],
    last_top: f32,
    page_height: f32,
    later_top: f32,
) -> Vec<Page> {
    let Some((first, rest)) = parts.split_first() else {
        return Vec::new();
    };
    if matches!(&cell.content, LaidOutContent::Blocks(children) if children.is_empty()) {
        return Vec::new();
    }
    let layout = cell.layout;
    let content_top = layout.content.y + shift;
    let mut fragmentation = FragmentationHints::default();
    fragmentation.orphans = cell.fragmentation.orphans;
    fragmentation.widows = cell.fragmentation.widows;
    // The content on its own, as tall as it is: the cell is as tall as its rows, and its parts
    // are put together from where those are.
    let mut content = LaidOutBox {
        node: None,
        layout: Layout {
            content: Rect {
                y: content_top,
                height: 0.0,
                ..layout.content
            },
            ..Layout::default()
        },
        fragmentation,
        has_visible_decoration: false,
        is_float: false,
        content: std::mem::replace(&mut cell.content, LaidOutContent::Blocks(Vec::new())),
        marker: None,
        link: None,
    };
    content.layout.content.height = (visible_bottom(&content) - content_top).max(0.0);

    let top_on_page = |part: &CellPart| part.top + page_height - part.foot;
    let first_top = top_on_page(first);
    let start = first_top + layout.margin.top + layout.border.top + layout.padding.top;
    let page_tops = PageTops {
        listed: rest.iter().map(top_on_page).chain([last_top]).collect(),
        rest: later_top,
    };
    paginate_alone_on(
        &mut content,
        start,
        page_height,
        first_top > OVERFLOW_EPSILON,
        page_tops,
    )
}

/// The in-page Y of the lowest thing `boxes` put on their page.
fn lowest(boxes: &[LaidOutBox]) -> Option<f32> {
    boxes.iter().map(visible_bottom).reduce(f32::max)
}

/// A copy of `cell` without its content, to stand for a part of it.
fn without_content(cell: &LaidOutBox) -> LaidOutBox {
    LaidOutBox {
        node: cell.node,
        layout: cell.layout,
        fragmentation: cell.fragmentation,
        has_visible_decoration: cell.has_visible_decoration,
        is_float: false,
        content: LaidOutContent::Blocks(Vec::new()),
        marker: None,
        link: cell.link.clone(),
    }
}
