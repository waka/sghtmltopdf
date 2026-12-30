//! Streaming pagination: [`StreamingPaginator`] continues pagination across top-level items
//! added one at a time, and overlays their positioned boxes onto the pages they belong to.
use super::super::block::{
    shift_box_x, shift_box_y, FragmentationHints, LaidOutBox, LaidOutContent, PositionedBox,
    PositionedKind,
};
use super::{
    avoids_break_between, border_box_bottom, current_page_has_content,
    find_ancestor_padding_box_origin, force_page, margin_box_top, new_page, place_box, KeptChain,
    Page, PaginationBuffer, PaginationState,
};
use crate::html::NodeId;
use crate::style::BreakBetween;

/// A streaming paginator: several `LaidOutBox`es (normally one per top-level block element
/// of the document) are added in turn with [`Self::push_item`], and [`Self::finish`] flushes
/// the remaining pages.
///
/// [`paginate_streaming`](super::paginate_streaming) assumes "one complete `LaidOutBox` tree" processed at once, while
/// `StreamingPaginator` can continue ordinary top-to-bottom pagination (`cursor` and the
/// [`PaginationBuffer`] flush decision included) across several calls. The intended use, with
/// genuinely streaming input, is to lay out each top-level element directly under `<body>`
/// on its own with `layout::layout_document_from` as it becomes final, and `push_item` it.
///
/// The `on_page` callback is not held as a field: `push_item`/`finish` return the settled
/// pages as a `Vec<Page>` instead (giving the struct the callback's lifetime would cause
/// self-referential borrowing problems for a use case such as `Engine`, which wants to hold
/// the struct itself across several calls).
pub struct StreamingPaginator {
    buffer: PaginationBuffer,
    cursor: f32,
    /// How much to subtract from an item's absolute y (the coordinates layout produced) to get
    /// an in-page one, as [`place_split`](super::place_split) keeps it for the children of `<body>` in batch. It
    /// is derived again from where each item landed, so it follows along across page breaks.
    shift_reference: f32,
    page_height: f32,
    /// Whether the item placed last had `break-after: always`.
    /// It is consumed as a page break when the next item is placed.
    pending_break_after: bool,
    /// The items not placed yet, because the page may have to break before the first of them
    /// to keep it with what follows (see [`breaks_before_first`]).
    held: Vec<LaidOutBox>,
    /// The hints of the in-flow item placed last.
    last_in_flow: Option<FragmentationHints>,
    /// Whether the forced break before the first of `held`, if any, has been made.
    first_held_started: bool,
    /// How many items have been placed.
    placed: usize,
    /// See [`Self::ended_pages`].
    ended_pages: Vec<usize>,
    /// The positioned boxes ([`Self::place_positioned`]) for pages still held, in document
    /// order. They are added when the page is flushed, so they are drawn above the normal flow
    /// later items place on it too.
    overlays: Vec<(OverlayPages, LaidOutBox)>,
}

impl StreamingPaginator {
    pub fn new(page_height: f32) -> Self {
        Self {
            buffer: PaginationBuffer::new(),
            cursor: 0.0,
            shift_reference: 0.0,
            page_height,
            pending_break_after: false,
            held: Vec::new(),
            last_in_flow: None,
            first_held_started: false,
            placed: 0,
            ended_pages: Vec::new(),
            overlays: Vec::new(),
        }
    }

    /// Add one item, taking its contents. Returns the pages this call settled.
    ///
    /// The item's own `break-before`/`break-after` are handled here: `place_box` only looks
    /// at breaks within a child list, and the relationship between items (that is, siblings
    /// directly under `<body>`) exists only on the paginator's side. It matches the decision
    /// [`place_split`](super::place_split) makes for siblings in the batch version.
    ///
    /// An item that may have to move to the next page with the one after it (`break-after:
    /// avoid`, or `break-before: avoid` on that one) is held until that is known. What is held
    /// takes no more than a page, plus the item added last.
    pub fn push_item(&mut self, item: &mut LaidOutBox) -> Vec<Page> {
        self.held.push(LaidOutBox {
            content: std::mem::replace(&mut item.content, LaidOutContent::Blocks(Vec::new())),
            marker: item.marker.take(),
            link: item.link.take(),
            ..*item
        });
        self.ended_pages.clear();
        self.place_held(false)
    }

    /// Place the held items whose place is known: all of them when no other item follows
    /// (`at_end`). Returns the pages this settled.
    fn place_held(&mut self, at_end: bool) -> Vec<Page> {
        let mut settled = Vec::new();
        while !self.held.is_empty() {
            let (placed, mut flushed) = self.place_first_held(at_end);
            let first = self.buffer.flushed - flushed.len();
            if placed {
                self.resolve_overlays_of_item(self.placed, first, &flushed);
                self.placed += 1;
                self.ended_pages.push(self.current_page_index());
            }
            for (i, page) in flushed.iter_mut().enumerate() {
                attach_overlays(&mut self.overlays, first + i, page);
            }
            settled.append(&mut flushed);
            if !placed {
                break;
            }
        }
        settled
    }

    /// Place the first held item, unless its place depends on items still to come. Returns
    /// whether it was placed, and the pages this flushed.
    fn place_first_held(&mut self, at_end: bool) -> (bool, Vec<Page>) {
        let mut flushed = Vec::new();
        let mut on_flush = |page: Page| flushed.push(page);
        let mut state = PaginationState::new(&mut self.buffer, &mut on_flush);
        let first = &self.held[0];
        let top = margin_box_top(first);

        if !self.first_held_started {
            self.first_held_started = true;
            // `break-after` means "break the page before the next sibling", so it is only
            // recorded when its item is placed. The last item's is never consumed, so no empty
            // page is left at the end. With nothing placed on the current page, breaking would
            // only add an empty page too (a `break-before` on the first element, say).
            let forced = std::mem::take(&mut self.pending_break_after)
                || first.fragmentation.break_before == BreakBetween::Always;
            if forced && current_page_has_content(&state) {
                force_page(&mut state, &mut self.cursor);
                self.shift_reference = top - self.cursor;
            }
        }

        // On a page that holds nothing yet, a break would gain nothing. Nor would one that parts
        // the item from the one placed last (see `KeptChain::starting_at`).
        let goes_on_chain = self
            .last_in_flow
            .is_some_and(|last| avoids_break_between(&last, &first.fragmentation));
        let breaks_before = if current_page_has_content(&state) && !goes_on_chain {
            breaks_before_first(&self.held, self.shift_reference, self.page_height, at_end)
        } else {
            Some(false)
        };
        let Some(breaks_before) = breaks_before else {
            return (false, flushed);
        };
        if breaks_before {
            new_page(&mut state, &mut self.cursor);
            self.shift_reference = top - self.cursor;
        }

        let mut item = self.held.remove(0);
        self.first_held_started = false;
        self.pending_break_after = item.fragmentation.break_after == BreakBetween::Always;
        if !item.is_float {
            self.last_in_flow = Some(item.fragmentation);
        }
        flushed.append(&mut self.place(&mut item));
        (true, flushed)
    }

    /// Place `item` below what was placed last, without looking at the breaks around it: a whole
    /// document in one box has none. Returns the pages this flushed.
    pub(super) fn place(&mut self, item: &mut LaidOutBox) -> Vec<Page> {
        let mut flushed = Vec::new();
        let mut on_flush = |page: Page| flushed.push(page);
        let mut state = PaginationState::new(&mut self.buffer, &mut on_flush);
        let top = margin_box_top(item);
        let bottom = top + item.layout.margin_box_height();
        // Map the absolute coordinates straight into the page, as `place_split` does.
        // Stacking margin box heights instead would drop `<body>`'s own top margin and
        // count two collapsed sibling margins twice. Nothing above the top of the page is
        // painted, so stop at 0.
        self.cursor = (top - self.shift_reference).max(0.0);
        place_box(item, self.page_height, &mut state, &mut self.cursor);
        // `place_box` may have broken the page, so derive the factor again from the
        // in-page coordinate of the item's bottom.
        self.shift_reference = bottom - self.cursor;
        flushed
    }

    /// Settle the page of every overlay that belongs with a box in the item just placed, the
    /// `item`th. `flushed` are the pages placing it flushed, from the absolute index `first` on.
    fn resolve_overlays_of_item(&mut self, item: usize, first: usize, flushed: &[Page]) {
        let buffered = &self.buffer.buffer;
        self.overlays.retain_mut(|(pages, laid)| {
            let OverlayPages::WithAncestor {
                item: of_item,
                node,
                padding_box_origin,
            } = *pages
            else {
                return true;
            };
            if of_item != item {
                return true;
            }
            // Batch leaves out a box whose ancestor is on no page as well.
            let Some((i, (px, py))) =
                find_ancestor_padding_box_origin(flushed.iter().chain(buffered), node)
            else {
                return false;
            };
            // `shift_box_y`'s delta is an amount to subtract, so moving down means `-dy`.
            let (dx, dy) = (px - padding_box_origin.0, py - padding_box_origin.1);
            *laid = shift_box_x(&shift_box_y(laid, -dy), dx);
            *pages = OverlayPages::One(first + i);
            true
        });
    }

    /// Overlay the absolutely positioned boxes of the item about to be added with
    /// [`Self::push_item`] (or of one that is itself out of the flow, and is not added) onto
    /// the pages they belong to, by the same rules as [`apply_positioned_overlays`](super::apply_positioned_overlays).
    ///
    /// A `fixed` box is repeated on every page not handed out yet. Batch also puts it on
    /// the pages handed out before, which streaming cannot, and an `absolute` with no
    /// positioned ancestor belongs on the first page, which may be among them: both are
    /// reported in the result.
    pub(crate) fn place_positioned(
        &mut self,
        positioned: Vec<PositionedBox>,
    ) -> PositionedLeftovers {
        let mut leftovers = PositionedLeftovers::default();
        for pb in positioned {
            let pages = match pb.kind {
                PositionedKind::Fixed => {
                    leftovers.fixed_missed_pages |= self.buffer.flushed > 0;
                    OverlayPages::Every
                }
                PositionedKind::AbsoluteInitial if self.buffer.flushed > 0 => {
                    leftovers.dropped.push(pb);
                    continue;
                }
                PositionedKind::AbsoluteInitial => OverlayPages::One(0),
                PositionedKind::AbsoluteAncestor {
                    node,
                    padding_box_origin,
                } => OverlayPages::WithAncestor {
                    item: self.placed + self.held.len(),
                    node,
                    padding_box_origin,
                },
            };
            self.overlays.push((pages, pb.laid));
        }
        leftovers
    }

    /// The absolute index of the page each item placed by the last [`Self::push_item`] ends
    /// on, in the order the items were added. An item is placed in a later call than the one
    /// that added it when it had to be held.
    pub(crate) fn ended_pages(&self) -> &[usize] {
        &self.ended_pages
    }

    /// The absolute index of the page the next item starts on (the last one still held).
    fn current_page_index(&self) -> usize {
        self.buffer.flushed + self.buffer.buffer.len() - 1
    }

    /// Signal that there are no more items and return every remaining page.
    pub fn finish(mut self) -> Vec<Page> {
        let mut pages = self.place_held(true);
        debug_assert!(
            self.buffer.active_min_page.is_empty(),
            "finish should be called after leaving every place_split call"
        );
        let first = self.buffer.flushed;
        for (i, page) in self.buffer.buffer.iter_mut().enumerate() {
            attach_overlays(&mut self.overlays, first + i, page);
        }
        pages.append(&mut self.buffer.buffer);
        pages
    }
}

/// Whether the page breaks before the first of `held` to keep it with the items after it, as
/// [`place_split`](super::place_split) decides it for siblings in batch: the item fits on the page, but what has
/// to share its page (see [`KeptChain`]) only fits on the next one. `None` while
/// that depends on items still to come, which there are none of `at_end`.
fn breaks_before_first(
    held: &[LaidOutBox],
    shift_reference: f32,
    page_height: f32,
    at_end: bool,
) -> Option<bool> {
    let first = &held[0];
    if first.is_float || border_box_bottom(first) - shift_reference > page_height {
        return Some(false);
    }
    let top = margin_box_top(first);
    let chain = KeptChain::starting_at(held, 0, page_height);
    let overflows = |bottom: f32| bottom - shift_reference > page_height;
    let breaks = chain.whole.or(chain.start).is_some_and(overflows);
    if at_end || !next_item_may_be_kept(held) {
        return Some(breaks);
    }
    // Whatever the next item adds goes below the ones held. Once those are taller than a page,
    // the chain with that item does not fit one, and then only its start counts.
    let last = held.iter().rfind(|item| !item.is_float)?;
    let too_tall = border_box_bottom(last) - top > page_height;
    (too_tall && chain.start.is_some_and(overflows) == breaks).then_some(breaks)
}

/// Whether the item still to come after `held` may have to share a page with the first of them:
/// no break is allowed between any two of them, nor forced after the last.
fn next_item_may_be_kept(held: &[LaidOutBox]) -> bool {
    let mut in_flow = held.iter().filter(|item| !item.is_float).peekable();
    while let Some(item) = in_flow.next() {
        let parted = match in_flow.peek() {
            Some(next) => !avoids_break_between(&item.fragmentation, &next.fragmentation),
            None => item.fragmentation.break_after == BreakBetween::Always,
        };
        if parted {
            return false;
        }
    }
    true
}

/// Which pages a held overlay ([`StreamingPaginator::place_positioned`]) goes on.
enum OverlayPages {
    /// The page at this absolute index (an `absolute` box).
    One(usize),
    /// The page `node` first appears on, once the `item`th item, which holds it, is placed (an
    /// `absolute` box with a positioned ancestor). `padding_box_origin` is where the ancestor
    /// was laid out.
    WithAncestor {
        item: usize,
        node: NodeId,
        padding_box_origin: (f32, f32),
    },
    /// Every page flushed from now on (a `fixed` box).
    Every,
}

/// What [`StreamingPaginator::place_positioned`] could not draw as batch draws it.
#[derive(Default)]
pub(crate) struct PositionedLeftovers {
    /// The boxes not drawn at all: an `absolute` with no positioned ancestor, once the first
    /// page has been handed out.
    pub(crate) dropped: Vec<PositionedBox>,
    /// Whether a `fixed` box arrived after some pages had been handed out, so they lack it.
    pub(crate) fixed_missed_pages: bool,
}

/// Add the overlays held for the page at absolute index `index` to `page`, in the order they
/// were placed. One for that page alone is used up; a `fixed` one stays for the next page.
fn attach_overlays(overlays: &mut Vec<(OverlayPages, LaidOutBox)>, index: usize, page: &mut Page) {
    let mut i = 0;
    while i < overlays.len() {
        match overlays[i].0 {
            OverlayPages::One(target) if target == index => {
                page.boxes.push(overlays.remove(i).1);
                continue;
            }
            OverlayPages::Every => page.boxes.push(overlays[i].1.clone()),
            OverlayPages::One(_) | OverlayPages::WithAncestor { .. } => {}
        }
        i += 1;
    }
}
