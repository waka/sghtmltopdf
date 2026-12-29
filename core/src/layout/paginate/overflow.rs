//! Content that overflows the boxes of a row laid side by side: the cells of a table row, the
//! items of a grid row or of a flex line. The row stays whole on its page, and what reaches
//! past the bottom of that page goes on to the next ones.
use super::super::block::{shift_box_y_in_place, LaidOutBox, LaidOutContent};
use super::{
    extent_of, first_piece_bottom, margin_box_top, new_page, place_box, visible_bottom, Page,
    PaginationBuffer, PaginationState, SplitContainer, OVERFLOW_EPSILON,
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
    /// The overflow of a row whose `pages`, after its own, are already worked out.
    pub(super) fn from_pages(pages: Vec<Vec<LaidOutBox>>) -> Self {
        Self { pages }
    }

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
        // The row has already moved to where it fits best, so its page counts as empty.
        let mut pages = paginate_in_row(b, top, page_height, false)
            .pages
            .into_iter();
        let first = pages.next().unwrap_or_default();
        for (i, boxes) in pages.enumerate() {
            let placed = enclose(boxes);
            match self.pages.get_mut(i) {
                Some(boxes) => boxes.extend(placed),
                None => self.pages.push(placed),
            }
        }
        first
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
                *cursor = extent_of(&boxes).1.max(0.0);
                state.active_mut().boxes.extend(boxes);
            }
        }
    }
}

/// What a box paginated alone puts on each page, and where the flow in it ends.
pub(super) struct PlacedAlone {
    pub(super) pages: Vec<Vec<LaidOutBox>>,
    pub(super) end_page: usize,
    /// The in-page Y of the bottom of the box on `end_page`.
    pub(super) end: f32,
}

/// Paginate `b`, one of the boxes of a row, whose margin box starts at `top` on the row's page,
/// as if it stood there alone, keeping its first leaf on that page (see [`first_leaf_lift`]).
/// `below_content` says whether what does not fit there may move on and leave the page to the
/// content above.
pub(super) fn paginate_in_row(
    b: &mut LaidOutBox,
    top: f32,
    page_height: f32,
    below_content: bool,
) -> PlacedAlone {
    let lift = first_leaf_lift(b, top, page_height);
    let mut buffer = PaginationBuffer::new();
    buffer.first_page_has_content = below_content;
    let (pages, (end_page, mut end)) = paginate_into(buffer, b, top - lift, page_height);
    let mut pages: Vec<Vec<LaidOutBox>> = pages.into_iter().map(|page| page.boxes).collect();
    for b in pages.first_mut().into_iter().flatten() {
        shift_box_y_in_place(b, -lift);
    }
    if end_page == 0 {
        end += lift;
    }
    PlacedAlone {
        pages,
        end_page,
        end,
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
    let mut buffer = PaginationBuffer::new();
    buffer.starts_below_content = starts_below_content;
    paginate_into(buffer, b, start, height).0
}

/// Paginate `b` from `start` with a new `buffer`. Returns the pages, and the one the flow in `b`
/// ends on with its in-page Y there.
fn paginate_into(
    mut buffer: PaginationBuffer,
    b: &mut LaidOutBox,
    start: f32,
    height: f32,
) -> (Vec<Page>, (usize, f32)) {
    let mut pages: Vec<Page> = Vec::new();
    let mut cursor = start;
    {
        let mut on_flush = |page: Page| pages.push(page);
        let mut state = PaginationState::new(&mut buffer, &mut on_flush);
        place_box(b, height, &mut state, &mut cursor);
    }
    let end_page = buffer.active;
    pages.extend(buffer.buffer);
    (pages, (end_page, cursor))
}
