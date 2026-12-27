//! Content that overflows the boxes of a row laid side by side: the cells of a table row, the
//! items of a grid row or of a flex line. The row stays whole on its page, and what reaches
//! past the bottom of that page goes on to the next ones.
use super::super::block::{shift_box_y_in_place, LaidOutBox, LaidOutContent};
use super::{
    extent_of, first_piece_bottom, margin_box_top, new_page, place_box, visible_bottom, Page,
    PageTops, PaginationBuffer, PaginationState, SplitContainer, OVERFLOW_EPSILON,
};

/// The absolute Y that has to be above the bottom of the page for a row to be placed on it.
///
/// `top` and `bottom` are those of the row by its own height, and `boxes` are the boxes whose
/// content may overflow it. A row that fits a page together with its overflow is kept whole, so
/// the overflow counts in full. One that does not fit any page is split, so only the first
/// piece of what overflows has to share the page with the row.
pub(super) fn row_fit_bottom<'a>(
    boxes: impl Iterator<Item = &'a LaidOutBox> + Clone,
    top: f32,
    bottom: f32,
    page_height: f32,
) -> f32 {
    let visible = boxes.clone().map(visible_bottom).fold(bottom, f32::max);
    if visible <= bottom + OVERFLOW_EPSILON {
        return bottom;
    }
    if visible - top <= page_height {
        return visible;
    }
    boxes
        .filter(|b| visible_bottom(b) > bottom + OVERFLOW_EPSILON)
        .map(|b| first_piece_bottom(b, page_height))
        .fold(bottom, f32::max)
}

/// What the boxes of a row put on the pages after the row's own, the next page first. The
/// boxes are split independently of each other, and what they put on one page is gathered.
#[derive(Default)]
pub(super) struct Overflow {
    pages: Vec<Vec<LaidOutBox>>,
}

impl Overflow {
    pub(super) fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// Split `b`, whose margin box starts at `top` on the row's page, as if it stood there
    /// alone. Returns what stays on that page and keeps the rest for [`Self::place`], passing
    /// what goes on each page through `enclose`.
    pub(super) fn split(
        &mut self,
        b: &mut LaidOutBox,
        top: f32,
        page_height: f32,
        enclose: impl Fn(Vec<LaidOutBox>) -> Vec<LaidOutBox>,
    ) -> Vec<LaidOutBox> {
        let lift = first_leaf_lift(b, top, page_height);
        // The row has already moved to where it fits best, so its page counts as empty.
        let mut pages = paginate_alone(b, top - lift, page_height, false).into_iter();
        let mut first = pages.next().unwrap_or_default().boxes;
        for b in &mut first {
            shift_box_y_in_place(b, -lift);
        }
        self.extend(pages.map(|page| enclose(page.boxes)));
        first
    }

    /// Add what goes on the pages after the current one, the next page first.
    pub(super) fn extend(&mut self, pages: impl Iterator<Item = Vec<LaidOutBox>>) {
        for (i, placed) in pages.enumerate() {
            match self.pages.get_mut(i) {
                Some(boxes) => boxes.extend(placed),
                None => self.pages.push(placed),
            }
        }
    }

    /// [`Self::place`] for the table or grid whose fragment was just placed: what overflows it
    /// is still to come, so the fragment does not complete it even when it is the last one.
    /// `container` is that table or grid.
    pub(super) fn place_after_fragment(
        &mut self,
        container: &SplitContainer,
        state: &mut PaginationState<'_>,
        cursor: &mut f32,
    ) {
        if self.is_empty() {
            return;
        }
        if let Some(fragment) = state.active_mut().boxes.last_mut() {
            fragment.fragmentation.set_content_overflows(true);
        }
        for boxes in &mut self.pages {
            *boxes = container.enclose_content(std::mem::take(boxes));
        }
        self.place(state, cursor);
    }

    /// Place the overflow on the pages after the current one, leaving `cursor` below it.
    pub(super) fn place(&mut self, state: &mut PaginationState<'_>, cursor: &mut f32) {
        for boxes in self.pages.drain(..) {
            new_page(state, cursor);
            if !boxes.is_empty() {
                *cursor = extent_of(&boxes).1.max(state.current_page_top());
                state.active_mut().boxes.extend(boxes);
            }
        }
    }
}

/// How far to lift `b`, placed at `top`, so that its first leaf stays on the page.
///
/// The caller has already moved the row to where it fits best, so a first leaf that still does
/// not fit has only the borders, padding or repeated head above it to blame, and moving it on
/// would leave the row's page without any content. That is worth it to keep an image whole, but
/// not for a leaf taller than a page, nor for one that only has blank space below its line.
fn first_leaf_lift(b: &LaidOutBox, top: f32, page_height: f32) -> f32 {
    let mut leaf = b;
    while let LaidOutContent::Blocks(children) = &leaf.content {
        match children.iter().find(|child| !child.is_float) {
            Some(child) => leaf = child,
            None => break,
        }
    }
    let shift = margin_box_top(b) - top;
    let leaf_top = margin_box_top(leaf);
    let leaf_bottom = visible_bottom(leaf);
    let line_fits = match &leaf.content {
        LaidOutContent::Inline(lines) => match lines.as_slice() {
            [line] => line.rect.y + line.rect.height - shift <= page_height,
            _ => return 0.0,
        },
        LaidOutContent::Image(_) => false,
        _ => return 0.0,
    };
    let excess = leaf_bottom - shift - page_height;
    if excess <= 0.0 || !(line_fits || leaf_bottom - leaf_top > page_height) {
        return 0.0;
    }
    // Slightly more than needed, for the rounding not to leave the leaf a hair too low.
    excess.min(leaf_top - shift).max(0.0) + OVERFLOW_EPSILON
}

/// Paginate one box from `start`, as if it were laid down alone on pages `height` tall.
/// `starts_below_content` says whether the first page really holds other content above it (see
/// [`current_page_is_occupied`](super::current_page_is_occupied)).
pub(super) fn paginate_alone(
    b: &mut LaidOutBox,
    start: f32,
    height: f32,
    starts_below_content: bool,
) -> Vec<Page> {
    paginate_alone_on(b, start, height, starts_below_content, PageTops::default())
}

/// [`paginate_alone`] on pages where the flow starts at `page_tops`.
pub(super) fn paginate_alone_on(
    b: &mut LaidOutBox,
    start: f32,
    height: f32,
    starts_below_content: bool,
    page_tops: PageTops,
) -> Vec<Page> {
    let mut buffer = PaginationBuffer::new();
    buffer.starts_below_content = starts_below_content;
    buffer.page_tops = page_tops;
    let mut pages: Vec<Page> = Vec::new();
    let mut cursor = start;
    {
        let mut on_flush = |page: Page| pages.push(page);
        let mut state = PaginationState::new(&mut buffer, &mut on_flush);
        place_box(b, height, &mut state, &mut cursor);
    }
    pages.extend(buffer.buffer);
    pages
}
