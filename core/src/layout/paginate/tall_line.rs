//! Splitting a flex line with several items, or a grid row, that is taller than a page.
//!
//! The contents of each item are a fragmentation flow of their own, parallel to those beside it
//! (CSS Fragmentation 3 section 2.1): the line starts where it is, and every item goes on from
//! page to page by itself. Grid rows that an item spans cannot be parted, so they are split
//! together as one line.
//!
//! Positions here are counted down the pages laid one below another: `p * page_height` plus the
//! in-page Y on page `p`, with page 0 the one the line starts on.
use super::super::block::{FragmentationHints, LaidOutBox, LaidOutContent, UnitFragment};
use super::super::geometry::{Layout, Rect};
use super::flex::first_band;
use super::grid::grid_run_fit_bottom;
use super::overflow::paginate_in_row;
use super::{
    border_box_bottom, enclose_content, extent_of, first_piece_bottom, fragment_layout,
    keep_with_next_bottom, margin_box_top, new_page, visible_bottom, PaginationState,
    OVERFLOW_EPSILON,
};
use crate::style::BreakInside;

/// Whether a line `height` tall has to be split, as no page can hold it. A page is taken to be
/// at least 1px tall, as in CSS Fragmentation 3 section 4.4.
pub(super) fn is_taller_than_a_page(height: f32, page_height: f32) -> bool {
    page_height >= 1.0 && height > page_height + OVERFLOW_EPSILON
}

/// The absolute Y that has to be above the foot of the page for a line of `items`, taller than
/// a page and starting at `top`, to start on it: the lowest first piece of the items that start
/// with the line. One aligned further down goes to the page it lands on by itself.
pub(super) fn line_first_piece_bottom<'a>(
    items: impl Iterator<Item = &'a LaidOutBox>,
    top: f32,
    page_height: f32,
) -> f32 {
    items
        .filter(|item| margin_box_top(item) <= top + OVERFLOW_EPSILON)
        .map(|item| item_first_piece_bottom(item, page_height))
        .fold(top, f32::max)
}

/// [`first_piece_bottom`] for an item of such a line. The blank space of an item stretched to
/// the height of the line does not count, since the item is split there.
fn item_first_piece_bottom(item: &LaidOutBox, page_height: f32) -> f32 {
    if item.layout.margin_box_height() <= page_height {
        return first_piece_bottom(item, page_height);
    }
    let top = margin_box_top(item);
    let bottom = content_bottom(item);
    if item.fragmentation.break_inside == BreakInside::Avoid && bottom - top <= page_height {
        return bottom;
    }
    match &item.content {
        LaidOutContent::Blocks(children) => {
            match children.iter().position(|child| !child.is_float) {
                Some(first) => keep_with_next_bottom(children, first, page_height)
                    .unwrap_or_else(|| item_first_piece_bottom(&children[first], page_height)),
                None => item.layout.content.y,
            }
        }
        LaidOutContent::Inline(lines)
            if lines.len()
                < usize::from(item.fragmentation.orphans)
                    + usize::from(item.fragmentation.widows) =>
        {
            bottom
        }
        // One that fits a page is kept whole.
        LaidOutContent::Flex(_) if bottom - item.layout.content.y <= page_height => bottom,
        LaidOutContent::Flex(children) => match first_band(children) {
            Some(band) if is_taller_than_a_page(band.bottom - band.top, page_height) => {
                line_first_piece_bottom(band.items.iter().copied(), band.top, page_height)
            }
            Some(band) => band.bottom,
            None => item.layout.content.y,
        },
        LaidOutContent::Grid(grid) if !grid.rows.is_empty() => {
            grid_run_fit_bottom(&grid.rows, 0, page_height)
        }
        _ => first_piece_bottom(item, page_height),
    }
}

/// The absolute Y of the bottom of what `item` holds in the flow, whatever its own height.
fn content_bottom(item: &LaidOutBox) -> f32 {
    let margin_box_bottom = |b: &LaidOutBox| margin_box_top(b) + b.layout.margin_box_height();
    let layout = &item.layout;
    match &item.content {
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => children
            .iter()
            .filter(|child| !child.is_float)
            .map(margin_box_bottom)
            .fold(layout.content.y, f32::max),
        LaidOutContent::Inline(lines) => lines
            .iter()
            .map(|line| line.rect.y + line.rect.height)
            .fold(layout.content.y, f32::max),
        LaidOutContent::Grid(grid) => grid
            .rows
            .iter()
            .map(|row| row.bottom)
            .fold(layout.content.y, f32::max),
        LaidOutContent::Table(_) | LaidOutContent::Image(_) => {
            layout.content.y + layout.content.height
        }
    }
}

/// The page that `y` is the end of something on. What ends at the foot of a page does not reach
/// the next one.
fn page_ending_at(y: f32, page_height: f32) -> usize {
    (((y - 0.01) / page_height).ceil() as usize).saturating_sub(1)
}

/// Where something ends: at `end`, or at the foot of the page `needed` is on when only blank
/// space goes on past it (a margin, which a break truncates, or the rest of an image no page
/// can hold), rather than on a page of its own.
fn end_without_blank_page(end: f32, needed: f32, page_height: f32) -> f32 {
    let page = page_ending_at(needed, page_height);
    if page_ending_at(end, page_height) > page {
        (page + 1) as f32 * page_height
    } else {
        end
    }
}

/// An item of a tall line, with its content split.
struct SplitItem {
    /// What it puts on each page.
    pages: Vec<Vec<LaidOutBox>>,
    /// The item itself when it is taller than a page, without its content. Its background and
    /// borders are worked out once the end of the line is known. `None` for an item that was
    /// paginated with its own box.
    shell: Option<LaidOutBox>,
    /// The top of its margin box.
    start: f32,
    /// The bottom of its margin box in the layout, and after the breaks in its content.
    laid_out_end: f32,
    end: f32,
    /// The bottom of the last of its content that needs a page.
    content_needed: f32,
    margin_bottom: f32,
    /// Whether its height comes from its content, rather than from the line or `height`.
    sized_by_content: bool,
    /// Whether it ends where the line does.
    ends_line: bool,
}

impl SplitItem {
    /// Down to where the item needs pages. The last `blank` of an item that does not get its
    /// height from its content is left out.
    fn needed(&self, blank: f32) -> f32 {
        if self.sized_by_content {
            self.content_needed
        } else {
            self.content_needed
                .max(self.end - self.margin_bottom.max(blank))
        }
    }
}

/// A flex line, or grid rows, split by [`split_tall_line`].
pub(super) struct SplitLine {
    /// What goes on each page, the page the line starts on first. The pages after `end_page`
    /// hold what overflows the line.
    pub(super) pages: Vec<Vec<LaidOutBox>>,
    pub(super) end_page: usize,
    /// The in-page Y the line ends at on `end_page`.
    pub(super) end: f32,
}

impl SplitLine {
    /// Place the line from the current page on, leaving `cursor` below it.
    pub(super) fn place(self, state: &mut PaginationState<'_>, cursor: &mut f32) {
        for (i, boxes) in self.pages.into_iter().enumerate() {
            if i > 0 {
                new_page(state, cursor);
            }
            if i == self.end_page {
                *cursor = self.end;
            } else if i > self.end_page && !boxes.is_empty() {
                *cursor = extent_of(&boxes).1.max(0.0);
            }
            state.active_mut().boxes.extend(boxes);
        }
    }
}

/// Split `items`, between the absolute Ys `top` and `bottom` in the layout, over the pages from
/// the current one on, where they start at `start`. `below_content` says whether that page holds
/// other content above them.
///
/// An item as tall as the line (`align-self: stretch`) has a fragment on every page the line
/// reaches, and so has any other down to its own end. When breaks move the content of one item
/// down, the line grows with it.
pub(super) fn split_tall_line(
    items: Vec<LaidOutBox>,
    top: f32,
    bottom: f32,
    start: f32,
    page_height: f32,
    below_content: bool,
) -> SplitLine {
    // How far down the breaks moved the end of each item so far, by its bottom in the layout.
    // The rows below it, if any, follow.
    let mut moved: Vec<(f32, f32)> = Vec::new();
    let mut split: Vec<SplitItem> = Vec::with_capacity(items.len());
    for mut item in items {
        let item_top = margin_box_top(&item);
        let item_bottom = item_top + item.layout.margin_box_height();
        let pushed = moved
            .iter()
            .filter(|(above, _)| *above <= item_top + OVERFLOW_EPSILON)
            .map(|(_, by)| *by)
            .fold(0.0, f32::max);
        let item_start = start + (item_top - top) + pushed;
        let below_content = below_content || item_start > start + OVERFLOW_EPSILON;
        let mut item = split_item(&mut item, item_start, page_height, below_content);
        item.ends_line = (item_bottom - bottom).abs() < 0.5;
        let end = end_without_blank_page(item.end, item.needed(0.0), page_height);
        if end > item.laid_out_end + OVERFLOW_EPSILON {
            moved.push((item_bottom, end - item.laid_out_end));
        }
        split.push(item);
    }

    // The blank space at the end of the items that give the line its height is not needed in
    // the items stretched to it either.
    let blank = split
        .iter()
        .filter(|item| item.ends_line && item.sized_by_content)
        .map(|item| item.end - item.content_needed)
        .reduce(f32::min)
        .unwrap_or(0.0);
    let mut end = start;
    let mut needed = start;
    for item in &split {
        end = end.max(item.end);
        needed = needed.max(item.needed(if item.ends_line { blank } else { 0.0 }));
    }
    let end = end_without_blank_page(end, needed, page_height);
    let end_page = page_ending_at(end, page_height);

    let mut pages: Vec<Vec<LaidOutBox>> = vec![Vec::new(); end_page + 1];
    for item in split {
        for (page, boxes) in item
            .into_fragments(end, page_height)
            .into_iter()
            .enumerate()
        {
            if page >= pages.len() {
                if boxes.is_empty() {
                    continue;
                }
                pages.resize_with(page + 1, Vec::new);
            }
            pages[page].extend(boxes);
        }
    }
    SplitLine {
        pages,
        end_page,
        end: end - end_page as f32 * page_height,
    }
}

/// Split one item, whose margin box starts at `start`.
fn split_item(
    item: &mut LaidOutBox,
    start: f32,
    page_height: f32,
    below_content: bool,
) -> SplitItem {
    let layout = item.layout;
    let laid_out_end = start + layout.margin_box_height();
    // An image and a table draw their own box.
    let keeps_box = layout.margin_box_height() <= page_height
        || matches!(
            item.content,
            LaidOutContent::Image(_) | LaidOutContent::Table(_)
        );
    if keeps_box {
        let overflows = visible_bottom(item) > border_box_bottom(item) + OVERFLOW_EPSILON;
        let (pages, content_end, content_needed) =
            paginate_from(item, start, page_height, below_content);
        // What overflows the item does not make the line longer.
        let (end, content_needed) = if overflows {
            (laid_out_end, laid_out_end - layout.margin.bottom)
        } else {
            let border_box_end = content_end - layout.margin.bottom;
            (content_end, content_needed.min(border_box_end))
        };
        return SplitItem {
            pages,
            shell: None,
            start,
            laid_out_end,
            end,
            content_needed,
            margin_bottom: layout.margin.bottom,
            sized_by_content: true,
            ends_line: false,
        };
    }

    let above = layout.margin.top + layout.border.top + layout.padding.top;
    let below = layout.padding.bottom + layout.border.bottom;
    let content_height = content_bottom(item) - layout.content.y;
    let overflows = visible_bottom(item) > border_box_bottom(item) + OVERFLOW_EPSILON
        || content_height > layout.content.height + below + OVERFLOW_EPSILON;

    let shell = LaidOutBox {
        node: item.node,
        layout,
        fragmentation: item.fragmentation,
        has_visible_decoration: item.has_visible_decoration,
        is_float: false,
        content: LaidOutContent::Blocks(Vec::new()),
        marker: item.marker.take(),
        link: item.link.take(),
    };
    let mut fragmentation = FragmentationHints::default();
    fragmentation.break_inside = item.fragmentation.break_inside;
    fragmentation.orphans = item.fragmentation.orphans;
    fragmentation.widows = item.fragmentation.widows;
    // The content alone, as tall as it is by itself, so that a stretched item does not count as
    // something that fits no page.
    let mut content = LaidOutBox {
        node: None,
        layout: Layout {
            content: Rect {
                height: content_height,
                ..layout.content
            },
            ..Layout::default()
        },
        fragmentation,
        has_visible_decoration: false,
        is_float: false,
        content: std::mem::replace(&mut item.content, LaidOutContent::Blocks(Vec::new())),
        marker: None,
        link: None,
    };
    let is_empty =
        matches!(&content.content, LaidOutContent::Blocks(children) if children.is_empty());
    let (pages, content_end, content_needed) = if is_empty {
        (Vec::new(), start + above, start + above)
    } else {
        paginate_from(&mut content, start + above, page_height, below_content)
    };

    let sized_by_content = !overflows && (content_height - layout.content.height).abs() < 0.5;
    // What overflows the item does not make it longer.
    let (end, content_needed) = if overflows {
        (laid_out_end, start)
    } else {
        // The padding and the border need a page only where they are painted.
        let painted_below = if item.has_visible_decoration {
            below
        } else {
            0.0
        };
        (
            laid_out_end.max(content_end + below + layout.margin.bottom),
            content_needed + painted_below,
        )
    };
    SplitItem {
        pages,
        shell: Some(shell),
        start,
        laid_out_end,
        end,
        content_needed,
        margin_bottom: layout.margin.bottom,
        sized_by_content,
        ends_line: false,
    }
}

/// Paginate `b` alone from `start`, on whatever page that is. Returns what goes on each page,
/// where `b` ends, and where the last thing in it that is seen ends: past the foot of the last
/// page there is only blank space, or a box no page can hold, which is cut there.
fn paginate_from(
    b: &mut LaidOutBox,
    start: f32,
    page_height: f32,
    below_content: bool,
) -> (Vec<Vec<LaidOutBox>>, f32, f32) {
    let first_page = (start.max(0.0) / page_height) as usize;
    let top = start - first_page as f32 * page_height;
    let below_content = top > 0.0 && (below_content || first_page > 0);
    let placed = paginate_in_row(b, top, page_height, below_content);

    let mut last = (placed.end_page, placed.end);
    // Floats may go on past the end of the flow.
    if let Some(page) = placed.pages.iter().rposition(|page| !page.is_empty()) {
        if page > placed.end_page {
            last = (page, extent_of(&placed.pages[page]).1);
        }
    }
    let page_top = (first_page + last.0) as f32 * page_height;
    let mut pages = vec![Vec::new(); first_page];
    pages.extend(placed.pages);
    (pages, page_top + last.1, page_top + last.1.min(page_height))
}

impl SplitItem {
    /// What the item puts on each page, given where the line ends.
    fn into_fragments(mut self, line_end: f32, page_height: f32) -> Vec<Vec<LaidOutBox>> {
        let Some(mut shell) = self.shell.take() else {
            return self.pages;
        };
        let layout = shell.layout;
        let end = if self.ends_line {
            line_end
        } else {
            end_without_blank_page(self.end, self.needed(0.0), page_height).min(line_end)
        };
        let border_box_start = self.start + layout.margin.top;
        let first = (border_box_start.max(0.0) / page_height) as usize;
        let last = page_ending_at(end - layout.margin.bottom, page_height).max(first);
        let content_start = border_box_start + layout.border.top + layout.padding.top;
        let content_end = end - layout.margin.bottom - layout.border.bottom - layout.padding.bottom;

        let mut pages = self.pages;
        let goes_on = pages.iter().skip(last + 1).any(|page| !page.is_empty());
        if pages.len() <= last {
            pages.resize_with(last + 1, Vec::new);
        }
        let drawn_as_unit = shell.fragmentation.drawn_as_unit();
        let clips = shell.fragmentation.clips;
        let mut marker = shell.marker.take();
        for (page, boxes) in pages.iter_mut().enumerate().skip(first) {
            let content = std::mem::take(boxes);
            if page > last {
                // What overflows the item goes on without its box, unless the box clips it.
                if !clips {
                    *boxes = enclose_content(drawn_as_unit, shell.node, &layout, content);
                }
                continue;
            }
            let page_top = page as f32 * page_height;
            let (is_first, is_last) = (page == first, page == last);
            let content_y = if is_first {
                content_start - page_top
            } else {
                0.0
            };
            let content_bottom = if is_last {
                content_end - page_top
            } else {
                page_height
            };
            let mut fragmentation = FragmentationHints::for_unit_fragment(UnitFragment::Box);
            fragmentation.clips = clips;
            fragmentation.set_content_overflows(goes_on);
            let marker = marker.take().map(|mut marker| {
                marker.rect.y -= layout.content.y - content_y;
                marker
            });
            boxes.push(LaidOutBox {
                node: shell.node,
                layout: fragment_layout(&layout, content_y, content_bottom, is_first, is_last),
                fragmentation,
                has_visible_decoration: shell.has_visible_decoration,
                is_float: false,
                content: LaidOutContent::Blocks(content),
                marker,
                link: shell.link.clone(),
            });
        }
        pages
    }
}
